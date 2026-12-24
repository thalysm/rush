# ADR 0004: Motor JavaScript próprio (`rush-js`)

- Status: aceito
- Data: 2026-12-05 (substitui a versão "adiado", da mesma data)

## Contexto

Os sites que o projeto usa como referência (atlastreino.com, em Next.js, e
tikritica.com, em Vite + React) só ficam completos com JavaScript. O plano
original recomendava integrar um motor pronto (QuickJS, SpiderMonkey). O dono
do projeto decidiu escrever o motor do zero, como o resto do motor.

## Decisão

O Rush terá um motor JavaScript próprio, em Rust e sem dependências externas:
o crate `rush-js`. A ligação com o navegador passa por uma porta no
`rush-engine`, para o DOM e o laço de eventos não dependerem dos detalhes da VM.

Opções avaliadas e recusadas: QuickJS-NG (C), Boa (Rust, mais lento) e
V8/SpiderMonkey (enormes, com muita memória).

## Desenho (metas: pouca memória, partida rápida)

| Parte | Escolha | Por quê |
|---|---|---|
| Léxico e parser | descida recursiva, ES2024 completo, ASI, gramática de cobertura para arrows e desestruturação | um único passe, sem gerador de parser |
| Funções internas | pré-análise rápida e compilação **sob demanda** na primeira chamada | bundles de 500 KB têm milhares de funções que nunca rodam (mesma ideia do V8) |
| Execução | bytecode compacto e VM de pilha | mais rápido e menor que interpretar a AST |
| Objetos | *shapes* (classes ocultas) compartilhadas e caches inline no acesso a propriedades | memória por objeto menor e acesso rápido |
| Arrays | vetor denso com caminho rápido; esparso só quando preciso | o caso comum dos frameworks |
| Strings | Latin-1 ou UTF-16 por string, compartilhadas | metade da memória para texto ASCII |
| Memória | heap em arena com índices e coletor *mark-sweep* preciso, sem `unsafe` | segurança do Rust e sem contagem de referências cíclicas |
| RegExp | motor próprio com backtracking compilado | necessário para a maioria dos bundles |
| JIT | não | custo de memória e superfície de ataque; reavaliar com medições |

## Marcos

1. Parser completo, validado com os bundles reais dos dois sites.
2. Bytecode e VM: funções, closures, objetos, arrays, exceções.
3. Biblioteca padrão: Object, Function, Array, String, Number, Math, JSON,
   Error, Symbol, Map, Set, WeakMap, Promise e microtarefas, iteradores,
   geradores, async/await, RegExp, Date, Proxy, Reflect, typed arrays.
4. DOM e Web APIs: `document`, nós e elementos, eventos, timers,
   `requestAnimationFrame`, `fetch`, `localStorage`, `history`, `location`,
   `console`, `MutationObserver`, `matchMedia` e o estilo via CSSOM.
   O layout passa a ser refeito por invalidação.
5. tikritica.com rodando (SPA em React), depois atlastreino.com (hidratação
   do Next.js).

A cada marco, a conformidade é medida com subconjuntos do test262.

## Consequências

- É o maior trabalho do projeto. Até o marco 5, sites dependentes de JS
  continuam incompletos.
- Executar código de sites exige o isolamento por processo do ADR 0005 antes
  de o JS ficar ligado por padrão.

## Situação do marco 3 (biblioteca padrão)

Feito em `crates/rush-js`, sem dependências externas e sem `unsafe`:

- **Funções suspensas**: geradores, `async`/`await`, geradores assíncronos e
  `for await`, todos como corrotinas da VM (o quadro é guardado no heap).
- **Promise** completa (`all`, `allSettled`, `any`, `race`,
  `withResolvers`, `try`) com fila de microtarefas na ordem do spec;
  rejeições sem tratamento vão para `set_rejection_handler`.
- **RegExp** com motor próprio (backtracking compilado, flags `dgimsuyv`,
  grupos nomeados, lookbehind, classes Unicode e propriedades `\p{…}`),
  métodos de String com regex, `matchAll`, `replaceAll`, `Symbol.replace`
  e companhia.
- **Coleções**: Map, Set (com os métodos de conjunto do ES2025), WeakMap,
  WeakSet, WeakRef e FinalizationRegistry (limpeza como job, depois da
  coleta), Symbol com os símbolos bem conhecidos.
- **Resto da biblioteca**: Object, Array ES2024 (`toSorted`, `with`,
  `findLast`, `Array.fromAsync`, `groupBy`), String, Number, Math, Date
  (com `Date.parse` dos formatos comuns), BigInt (`Value::BigInt`), Proxy e
  Reflect (com as invariantes), typed arrays, ArrayBuffer (redimensionável),
  DataView, `structuredClone`, JSON, Error com `cause`, AggregateError,
  `escape`/`unescape`.
- **Intl**: `en-US` e `pt-BR` são do motor: NumberFormat (moeda,
  porcentagem, unidades, compacto), DateTimeFormat, RelativeTimeFormat,
  PluralRules, Collator, ListFormat e os `toLocale*`. Os outros idiomas, e as
  opções que esses dois não cobrem, passam pela porta `IntlHost`: no Windows,
  o ICU do sistema (ADR 0002). Sem porta, caem em `en-US`.
- **Fuso horário**: por data, com o histórico e o horário de verão. Vale a
  variável `TZ`, senão o fuso que a porta `IntlHost` informa (os dados IANA do
  Windows, lidos por `rush_js::tz`), senão UTC. O embutidor pode fixar um
  deslocamento (`set_timezone_offset`).
- **Módulos ES**: `set_module_loader` + `eval_module`, com ciclos, ligações
  vivas, `import()` dinâmico, `import.meta` e `await` no topo.

Adiado: `with` (lança SyntaxError ao executar) e `eval` direto (roda como
indireto, no escopo global). Nenhum dos dois aparece nos bundles medidos.

**Conformidade**: um subconjunto do test262 (221 casos, 12 áreas: geradores,
async, promise, regexp, coleções, proxy/reflect, date, bigint, typed arrays,
builtins, intl, linguagem) passa 100%, também com o GC em modo de estresse
(`RUSH_T262_STRESS=1`). São 72 testes de integração ao todo.

**Desempenho**: laços `while`/`for` agora têm o teste no fim (um salto a
menos por volta) e `cmp; JumpIfTrue` vira `JumpIfCmp`. A instrução continua
com 8 bytes. Laços e acesso a propriedades ficaram de 5% a 20% mais rápidos;
chamadas ficaram iguais dentro do ruído e `push` cerca de 5% mais lento (a
caixa dos elementos, abaixo).

**Memória por objeto**: `Object` caiu de 96 para 72 bytes (`ObjKind` com 16;
elementos numa caixa opcional, porque a maioria dos objetos não tem). A
coleta devolve a sobra de `slots` e elementos dos sobreviventes e a cauda
vazia das arenas, e reaproveita primeiro os índices baixos. `Env` guarda os
slots num `Box<[Value]>`, a string internada não guarda mais o hash e a
tabela de internação tem uma entrada por texto, sem `Vec` por balde. Numa
carga sintética no estilo do React (157 mil objetos vivos), o heap depois
do GC caiu de 95 MB para 44 MB, no mesmo tempo. As ~8,5 mil shapes do
tikritica não vêm de explosão de transições: a maior parte são prefixos de
literais grandes e únicos (dicionários de tradução), e só ~1,4 mil ficam em
objetos. `heap_breakdown()` mostra a memória por categoria.

**Bundles** (com o DOM de mentira de `examples/bundles.rs`): os 25 scripts
do atlastreino.com rodam; só a inicialização do Next para em
`ReadableStream`, que é Web API, não motor. O módulo de entrada do
tikritica.com roda e o React monta a árvore.
