# ADR 0011: DOM e Web APIs sobre o rush-js

- Status: aceito
- Data: 2026-12-05

## Contexto

O marco 4 do ADR 0004 liga o motor JavaScript próprio (`rush-js`) ao documento:
`document`, nós, eventos, timers, `fetch`, `history`, `localStorage`,
observadores e o estilo pelo CSSOM, para rodar o React do tikritica.com (Vite) e a
hidratação do Next.js do atlastreino.com. O motor continua o mesmo: `Page` com o
`Document` em arena (`rush-dom`), folhas (`rush-css`), estilo (`rush-style`) e layout
(`rush-layout`), sem dependências externas no núcleo (ADR 0002) e sem `unsafe`.

## Decisão

### Um crate novo, `rush-webapi`

Tudo o que liga o JS ao documento mora em `crates/rush-webapi`:

- `dom.rs`: `Node`, `Element`, `HTMLElement`, `Document`, `CharacterData`,
  `DOMTokenList`, estilo inline (`CSSStyleDeclaration`), atributos refletidos por
  tabela, formulários; toda mutação passa por `insert`/`remove`/`set_attr`, que gravam
  os `MutationRecord`s e cuidam dos efeitos de conectar elementos (scripts rodam,
  folhas mudam, `<img>` dispara `load`);
- `window.rs`: timers, `requestAnimationFrame`, base64, `TextEncoder`/`Decoder`,
  URL, `localStorage`, `matchMedia`, rede, `crypto`;
- `computed.rs`: `getComputedStyle` com serialização do Chrome (`rgb(...)`, `16px`);
  o que o `ComputedStyle` não modela (e as propriedades `--x`) sai da cascata;
- `geom.rs`: `getBoundingClientRect`, `offset*`, `client*`, `scroll*`;
- `scripts.rs` e `modules.rs`: execução de `<script>` e `type=module`;
- `sheets.rs`: folhas inseridas/alteradas por JS;
- `url.rs`: parser WHATWG de URL (com casos do WPT nos testes);
- `prelude.js`: a parte escrita em JS (eventos, `EventTarget`, `URL`,
  `fetch`/`Response`/`Headers`/XHR, `AbortController`, `MessageChannel`,
  observadores, `location`/`history`/`navigator`, `Storage`, `Intl` mínimo quando o
  motor ainda não tem).

O `prelude.js` e as partes dele (perto de 770 KB) são montados e compilados
para bytecode pelo `build.rs`, com o próprio `rush-js`, e vão prontos no
executável; cada função só é lida na primeira chamada. Criar o ambiente de uma
página caiu de 68 para 20 ms. Um erro de sintaxe ali quebra a compilação. O
bytecode só entra por `include_bytes!`: o motor confia nele, e nada vindo de
fora do executável pode passar por esse caminho.

O `rush-js` ganhou só `src/embed.rs` (acessores, construtores, protótipos,
`object_alive` para referências fracas, `js_running` para o ponto de
verificação de microtarefas) — a API de embutidor que faltava.

O antigo `builtins.js` (polyfills de `Date`, `Map`, `Proxy`...) saiu: o motor
tem todos nativos. O que resta de biblioteca padrão escrito em JavaScript mora
no próprio motor (`crates/rush-js/src/builtins/extras.js`, instalado por
`Runtime::install_extras`): auxiliares de iterador, `DisposableStack`,
`Atomics`, base64 de `Uint8Array`, `Intl.Locale`, `Intl.DisplayNames`.

### Threads: a página com JS mora numa thread só

O `Runtime` do `rush-js` não é `Send` (alças de heap sem `unsafe`), então o
`WebRuntime` vive na thread que tem a `Page`. Na janela, essa é a thread da
interface (o carregamento continua na thread de navegação; o JS começa quando a
`Page` chega). Escolhemos a thread da interface porque:

- o layout e a pintura já rodam lá e precisam do mesmo `Document`: dividir a `Page`
  entre duas threads exigiria cópias ou travas a cada quadro;
- a entrada (clique, tecla) precisa ir ao DOM antes de decidir seguir um link;
- o custo é previsível: scripts longos travam a janela, como uma aba do Chrome
  trava a si mesma — e o ADR 0005 já prevê o processo de conteúdo por site, que é
  onde o `WebRuntime` vai morar (a interface passa a só compor).

A rede de `fetch`/XHR/scripts usa threads divididas entre as origens, com fila por
prioridade (`net.rs`; ver ADR 0012) que chama a
porta `ResourceLoader` do motor e devolve por canal; um *waker* acorda o laço da
janela (`EventLoopProxy`). Timers não usam threads: o embutidor pergunta
`next_wake_time()` e dorme com `ControlFlow::WaitUntil`.

### O documento continua na `Page`

As nativas do `rush-js` são `fn(&mut Runtime, this, args)`, sem contexto. Cada entrada
no JS (`run_tasks`, `run_timers`, `click`...) empresta o `Document` e as folhas da
`Page` para um estado num `thread_local` e devolve na saída. Uma nativa pega o
estado por um instante (`with`) e nunca o segura ao chamar JS de volta — assim
não há empréstimo duplo, e o motor diagrama e pinta a `Page` normalmente entre
entradas.

### Identidade e vida dos objetos dos nós

- Cada nó tem no máximo um objeto JS (`new_host_object` com o `NodeId`), guardado
  num vetor indexado pelo `NodeId` e enraizado: `a.firstChild === a.firstChild`, e
  propriedades e ouvintes postos no objeto sobrevivem.
- Os protótipos seguem a cadeia do navegador, com uma tabela compacta tag →
  interface (`HTMLDivElement`, `HTMLAnchorElement`, `SVGPathElement`...).
- Ouvintes de eventos moram no próprio objeto (propriedade oculta), não num mapa
  global: morrem com ele.
- Nós destacados: `collect_garbage` tira a raiz dos objetos de árvores destacadas,
  roda o coletor e reenraíza os que sobreviveram (`embed::object_alive`); árvores
  sem nenhum objeto vivo voltam para a lista livre.

### Mutação no `rush-dom`: lista livre sem geração

`Document` ganhou inserção/remoção/troca, clonagem, importação entre documentos,
contador de mutações (`epoch`, para caches de estilo e seletores) e uma lista livre:
`free_subtree` devolve os slots, e `create` os reaproveita. Não há número de
geração no `NodeId`: os outros crates (estilo, layout) indexam vetores pelo
`NodeId` e uma geração mudaria o tipo em todo o motor. A regra que torna isso
seguro é de quem libera: só o `rush-webapi` libera nós, e só os que nenhum objeto
JS alcança (o único lugar que guardaria um `NodeId` por muito tempo); o Rust que
guarda nós (foco, observadores) é consultado antes. `NodeData` não ganhou
variantes novas (os `match` dos outros crates seguem válidos): um
`DocumentFragment` é um nó `Document` que não é a raiz.

### Laço de eventos dirigido pelo embutidor

`WebRuntime` expõe os passos: `run_tasks` (scripts, respostas de rede, eventos),
`run_timers`, `run_animation_frame`, `layout` (layout com caixas e observadores),
`click`/`mouse_move`/`key`, `next_wake_time`, `is_dirty`, `take_nav_requests`,
`stats` e `memory`. Microtarefas: a fila do `rush-js` (promises,
`queueMicrotask`, entrega dos `MutationObserver`), com o ponto de verificação
automático desligado e feito pelo embutidor depois de cada tarefa/callback, como
manda o HTML — inclusive o "clean up after running script": as microtarefas
de um script rodam ainda com `document.currentScript` apontando para ele (o
Turbopack do Next.js lê o prefixo dos assets assim). Timers aninhados a partir
do 5º nível têm mínimo de 4 ms; `MessageChannel` (de que o agendador do React
depende) vira tarefa sem esse atraso. Quadros de animação saem a no máximo
60 Hz do relógio da página (`FRAME_MS`): uma animação contínua não monopoliza
o laço nem o modo sem janela, que pula o tempo virtual quadro a quadro.

### Scripts e módulos

O documento chega inteiro (o motor não analisa HTML aos poucos), então a ordem do
navegador é reproduzida: clássicos do parser em ordem (os externos pedidos todos de
uma vez, como o *preload scanner*), `defer` e módulos, `DOMContentLoaded`, `async`
quando chegam, `load` quando não há mais scripts nem folhas pendentes. JSON,
`importmap` e tipos desconhecidos não rodam; `nomodule` é pulado.

O carregador de módulos do `rush-js` é síncrono. Para não travar a página na rede,
o grafo estático é buscado antes, em paralelo: lemos os `import`/`export ... from`
do topo de cada módulo (os empacotadores põem todos lá) e só avaliamos com o grafo
inteiro no cache. `<link rel=modulepreload>` pré-carrega. Cada script que chega
tem também os `import("...")` literais varridos e buscados em segundo plano
(até 96 por página): as rotas preguiçosas do Vite ficam no cache antes de o
`import()` pedir. Um `import()` que ainda assim não estava no cache espera a
resposta na thread da página (registrado no log).

### Geometria

O layout produz só a display list. Para ter caixas por elemento sem mudar o
`rush-layout`, `WebRuntime::layout` liga a marca `anchor` (a mesma que o ADR 0010
usa para `:hover`) em todo elemento visível; o layout registra a border box de
cada um e nós a tiramos da lista de links. As caixas servem a
`getBoundingClientRect`/`offset*`, a `IntersectionObserver`/`ResizeObserver` (que
rodam depois de cada layout) e ao alvo dos cliques. Entre layouts, a geometria é a
do último (como um navegador que ainda não refez o layout); o embutidor só precisa
do layout com caixas quando o JS usou geometria (`geometry_used`).

### Ligado por pedido

- Sem janela: `rush --shot <url> <saida.png> [w] [h] --js [--js-ms N]` roda o laço
  até a rede sossegar e não haver tarefas (pulando até 3 s de tempo virtual de
  timers) ou estourar o teto, e imprime scripts, tempos, heap e erros com pilha.
- Janela: `RUSH_JS=1`. Desligado por padrão até o isolamento por processo do
  ADR 0005: rodar código de sites na mesma memória da interface não é aceitável
  como padrão.

## Limitações conhecidas

- Rede (ADR 0012): `fetch`/XHR completos sobre `ResourceLoader::request`
  (métodos, cabeçalhos, corpos, CORS, cookies, abort), mas sem corpo em fluxo:
  a resposta chega inteira (`body` é um `ReadableStream` de um pedaço só) e
  não há progresso de envio (`xhr.upload`).
- `crypto.getRandomValues`/`randomUUID` usam um gerador pseudoaleatório
  (xorshift), **não criptográfico**; `crypto.subtle` não existe.
- URL sem IDNA/punycode (hosts não ASCII ficam como estão).
- Shadow DOM mínimo: `attachShadow` devolve uma raiz (fragmento destacado) que
  funciona como árvore, mas não é desenhada nem distribui `<slot>`.
- `Proxy` parcial (só armadilhas `get`/`set` das chaves existentes) e `Date`
  em UTC até o motor ter os nativos.
- Sem `<canvas>` (contexto `null`), mídia (`play()` rejeita),
  WebSocket/EventSource, workers, `document.implementation.createHTMLDocument`.
- `innerText` aproximado (sem layout); seletores com estado (`:hover`, `:focus`)
  não casam em `querySelector`.
- `elementFromPoint` devolve o `<body>`; o alvo dos cliques usa as caixas do
  último layout.
