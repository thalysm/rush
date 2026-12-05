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
