# Plano Completo — Navegador Rush Funcional, Rápido e Leve em Rust

Este documento registra o plano de execução para tornar o navegador Rush funcional, rápido, interativo e com orçamento estrito de memória em Rust, além do acompanhamento em tempo real de cada fase.

---

## Painel de Progresso

| Fase | Escopo | Status | Observações / Resultados |
| --- | --- | --- | --- |
| **Fase 1** | Navegação confiável (fim do loading preso, cancelamento, `FONT_BUDGET`, CSS paralelo, `pushState`) | `[x] Concluída` | `nav_gen` em `Host`, cancelamento em `Renderer::commit`/`IpcLoader`, `FONT_BUDGET = 350ms`, `collect_stylesheets` paralelo, `ToRenderer::Stop`, `HistoryPush`; `rush` (9 unit + 3 isolation ok), `rush-engine` (16 ok), `rush-ipc` (9 ok), clippy 0 avisos |
| **Fase 2** | Interação completa (foco, teclado, formulários, `MouseDown`/`Up`, clipboard, caret) | `[x] Concluída` | `InputEvent::{MouseDown, MouseUp, KeyDown, KeyUp, TextInput, Paste, ScrollTo}`, `ToBrowser::Copy`, foco/Tab/caret/clipboard Win32, formulários GET/POST e scrollbar drag; `rush` (9 unit + 3 isolation ok), `rush-ipc` (9 ok), `rush-layout` (34 ok), `rush-paint` (23 ok), `rush-webapi` (20 unit + 26 integration + extra ok), clippy 0 avisos |
| **Fase 3** | Animações 60+ fps, coalescing de mouse/wheel, invalidação incremental, hover `box-shadow`, WAAPI, raster paralelo | `[x] Concluída` | Coalescing `MouseMove`/`Wheel`, invalidação granular (`DomMutation`), throttle `16ms`, patch `box-shadow` no hover, WAAPI no `rAF`, raster paralelo `std::thread::scope` (`>512x512`), gradiente cacheado; clippy 0 avisos e todos os testes de `rush-style`, `rush-layout`, `rush-engine`, `rush-paint`, `rush-webapi`, `rush-ipc` e `rush` ok |
| **Fase 4A** | Downscale rápido em `rush-image` + teto LRU de `16 MiB` em `rush-paint` | `[x] Concluída` | `decode_scaled` (`FilterType::Triangle`), `MAX_LAYER_PX = 4 Mi`, LRU `16 MiB`; `rush-image` (6 ok) e `rush-paint` (23 ok), clippy 0 avisos |
| **Fase 4B** | `ImageStore` LRU (`48 MiB`), eviction em segundo plano, descarte de fontes JS, GC e *tab discarding* | `[x] Concluída` | `ImageStore` LRU `48 MiB`, `decode_scaled` por `target_px`, eviction em `Visibility(false)` + lazy viewport, descarte de `script_cache` + GC JS, tab discarding LRU (máx 3 abas em 2º plano / `512 MB`); `--shot tikritica.com` renderer `12.7 MB` WS (`0.6 MB` em 2º plano), clippy 0 avisos, todos os testes ok |
| **Fase 5A** | CSS Grid (`justify-items`, `justify-self`, `grid-area` 1/1) + Shadow DOM `<slot>` | `[x] Concluída` | `justify-items`/`justify-self`/`place-items`/`grid-area` (1/1) + Shadow DOM `<slot>`; `rush-style` (38 ok), `rush-layout` (34 ok), clippy 0 avisos |
| **Fase 5B** | `elementFromPoint`, `IntersectionObserver` na rolagem, `target="_blank"` | `[x] Concluída` | `elementFromPoint`/`elementsFromPoint`, `IntersectionObserver` no scroll (50ms), `<a target="_blank">` / `window.open` abrindo nova aba; testes ok |
| **Fase 6** | UX diária (`Ctrl+F`, zoom, menu de contexto, favicons, histórico/autocomplete, downloads, teto de cache 256 MB) | `[x] Concluída` | `Ctrl+F` (`Find`/`FindResult` + overlay), zoom por aba (`Ctrl++`/`-`/`0`), menu de contexto (botão direito), favicons na barra de abas, seleção na barra de URL + `history.jsonl`/autocomplete, `Ctrl+Shift+T`, `Ctrl+1..9`, downloads em `Downloads` com deduplicação, cache HTTP 256 MB LRU; clippy 0 avisos, `rush` (15 unit + 3 isolation ok), `rush-ipc` (10 ok), `rush-net` (46 unit + 7 http ok) |

---

## Metas de Orçamento (Performance e Memória)

| Métrica | Estado Base (`tikritica.com`) | Meta |
| --- | --- | --- |
| Latência de hover / interação com mouse | 100–800 ms em mutações DOM; flood de `MouseMove` | **< 16 ms** (coalescing + patch sem layout) |
| Troca de página / navegação | Pode travar em *"Carregando…"* (até 30 s ou infinito) | **< 400 ms** até 1º quadro; cancelamento imediato da navegação anterior |
| Imagens decodificadas (`125` cards) | **141,2 MB** (decodificadas até `1600 px`) | **≤ 25–30 MB** (downscale para tamanho exibido + LRU) |
| Memória privada do renderer (aba ativa pesada) | **330–365 MB** | **≤ 100–130 MB** |
| Memória de aba em segundo plano | ~15–60 MB (Working Set) / ~250 MB privada | **< 60 MB** privada / **< 15 MB** após evict & GC (e descarte LRU) |
| Interação com formulários e página | Não digita em `<input>`, não foca no clique, sem arraste/seleção | Digitação completa, foco/caret, submit, checkbox/radio/select, clipboard |

---

## Fase 1 — Navegação Confiável (Fim do "Fica só no Loading")

### Tarefas
1. **[apps/rush/src/host.rs](file:///c:/Users/thaly/Documents/rush/apps/rush/src/host.rs)**: adicionar `nav_gen: AtomicU64` em `Shared` (incrementada em `Host::commit`); cancelar imediatamente pedidos `ToBrowser::Fetch` / `FetchStream` obsoletos e limpar `streams`/`sockets` da navegação anterior.
2. **[apps/rush/src/renderer.rs](file:///c:/Users/thaly/Documents/rush/apps/rush/src/renderer.rs)**: em `Renderer::commit`, descartar `self.page = None` imediatamente (parando `PageJs` antigo) e ignorar/cancelar respostas obsoletas do `IpcLoader` (`nav < self.nav`).
3. **[apps/rush/src/webfonts.rs](file:///c:/Users/thaly/Documents/rush/apps/rush/src/webfonts.rs)**: reduzir `FONT_BUDGET` de `2500 ms` para `350 ms` (fontes atrasadas entram via `Fetch::Late`).
4. **[crates/rush-engine/src/lib.rs](file:///c:/Users/thaly/Documents/rush/crates/rush-engine/src/lib.rs)**: paralelizar `collect_stylesheets` com `std::thread::scope` (máximo 6 threads).
5. **[apps/rush/src/app.rs](file:///c:/Users/thaly/Documents/rush/apps/rush/src/app.rs)**: em `on_fetched`, chamar `self.sync_visibility()` antes de `h.commit(...)` quando `swap == true`, e resetar `self.page_valid = false` na aba ativa quando trocar de host.
6. **[crates/rush-ipc/src/msg.rs](file:///c:/Users/thaly/Documents/rush/crates/rush-ipc/src/msg.rs)** & **[apps/rush/src/app.rs](file:///c:/Users/thaly/Documents/rush/apps/rush/src/app.rs)**: adicionar `ToRenderer::Stop` e `ToBrowser::HistoryPush(String)` (mantendo `ToBrowser::Url` como replace), conectar `Esc` / clique no reload durante `tab.loading` para parar carregamento, e empilhar `history.pushState` em `tab.history`.
7. **[apps/rush/tests/isolation.rs](file:///c:/Users/thaly/Documents/rush/apps/rush/tests/isolation.rs)**: adicionar teste de integração de navegação rápida `A -> B -> C -> Voltar` sem travar.

---

## Fase 2 — Interação Completa com a Página (Foco, Teclado, Formulários e Mouse)

### Tarefas
1. **[crates/rush-ipc/src/msg.rs](file:///c:/Users/thaly/Documents/rush/crates/rush-ipc/src/msg.rs)**, **[apps/rush/src/convert.rs](file:///c:/Users/thaly/Documents/rush/apps/rush/src/convert.rs)** & **[apps/rush/src/isolated.rs](file:///c:/Users/thaly/Documents/rush/apps/rush/src/isolated.rs)**: expandir `InputEvent` com `MouseDown`, `MouseUp`, `Wheel { dx, dy, smooth }`, `KeyDown { key, code, text, mods, repeat }`, `KeyUp`, `Paste(String)`, `ClipboardReq(ClipboardOp)` e `ToBrowser::ClipboardWrite(String)`.
2. **[crates/rush-webapi/src/lib.rs](file:///c:/Users/thaly/Documents/rush/crates/rush-webapi/src/lib.rs)** & **[crates/rush-webapi/src/dom.rs](file:///c:/Users/thaly/Documents/rush/crates/rush-webapi/src/dom.rs)**:
   - Atualizar `s.focused` no `mouse_down`, disparar `blur`/`focusout` e `focus`/`focusin`.
   - Edição de `<input>`/`<textarea>` com seleção `(sel_start, sel_end)`, inserção de texto, `Backspace`/`Delete`/`Arrow*`/`Home`/`End`, `Ctrl+A`/`C`/`V`/`X`, disparo de `input` compatível com React.
   - `Enter` -> `submit` em `<form>`; `Tab`/`Shift+Tab`; `checkbox`/`radio`; `<label>`; `<input type="range">`; `<select>`.
3. **[apps/rush/src/app.rs](file:///c:/Users/thaly/Documents/rush/apps/rush/src/app.rs)**, **[apps/rush/src/renderer.rs](file:///c:/Users/thaly/Documents/rush/apps/rush/src/renderer.rs)** & **[crates/rush-layout/src/lib.rs](file:///c:/Users/thaly/Documents/rush/crates/rush-layout/src/lib.rs)**:
   - Encaminhar `Pressed`/`Released`, `ev.text`, `dx`, clipboard nativo, arraste da barra de rolagem.
   - Bloquear rolagem padrão quando campo de texto estiver focado.
   - Renderizar `:focus`/`:focus-visible`/`:focus-within`, caret no campo focado e máscara `•` em `type="password"`.

---

## Fase 3 — Animações 60+ FPS, Hover Rápido e WAAPI

### Tarefas
1. Coalescing de `InputEvent::MouseMove` e acumulação de `InputEvent::Wheel` por turno em [apps/rush/src/renderer.rs](file:///c:/Users/thaly/Documents/rush/apps/rush/src/renderer.rs).
2. Log granular de mutações DOM em [crates/rush-webapi/src/state.rs](file:///c:/Users/thaly/Documents/rush/crates/rush-webapi/src/state.rs) (`StyleAttr`, `Attr`, `Subtree`, `Full` até 64 entradas) para `apply_dom_changes` usar `invalidate_attr`/`invalidate_subtree` (< 1 ms) e `rebuild_due()` de `16 ms` com interação recente (< 500 ms).
3. Compartilhar geometria (`boxes`) da `LayoutTree` do `Live` com `PageJs`/`WebRuntime` eliminando layout duplicado.
4. Preparar `box-shadow` / `--tw-shadow*` no `HoverIndex` ([crates/rush-style/src/anim.rs](file:///c:/Users/thaly/Documents/rush/crates/rush-style/src/anim.rs), [crates/rush-engine/src/live.rs](file:///c:/Users/thaly/Documents/rush/crates/rush-engine/src/live.rs)) para patch sem relayout.
5. Implementar WAAPI real via `requestAnimationFrame` em [crates/rush-webapi/src/prelude.js](file:///c:/Users/thaly/Documents/rush/crates/rush-webapi/src/prelude.js).
6. Cachear degradê de fundo da janela em [apps/rush/src/app.rs](file:///c:/Users/thaly/Documents/rush/apps/rush/src/app.rs) e paralelizar faixas de rasterização grande (`> 512×512`) em [crates/rush-paint/src/lib.rs](file:///c:/Users/thaly/Documents/rush/crates/rush-paint/src/lib.rs).

---

## Fase 4 — Gerenciamento Estrito de Memória

### Fase 4A (Imagens & Paint Cache)
1. `decode_scaled` com resize bilinear rápido (`FilterType::Triangle`) em [crates/rush-image/src/lib.rs](file:///c:/Users/thaly/Documents/rush/crates/rush-image/src/lib.rs).
2. Reduzir `MAX_LAYER_PX` para `4 << 20` e aplicar teto LRU de `16 MiB` em [crates/rush-paint/src/lib.rs](file:///c:/Users/thaly/Documents/rush/crates/rush-paint/src/lib.rs) e [crates/rush-paint/src/cache.rs](file:///c:/Users/thaly/Documents/rush/crates/rush-paint/src/cache.rs).

### Fase 4B (LRU de Imagens, JS GC & Tab Discarding)
1. `target_px` por caixa de layout (`256..=1024`), teto LRU de `48 MiB` em `Page::images`, eviction imediata ao ocultar aba (`Visibility(false)`) com re-decodificação ao reexibir, e lazy-loading por viewport em [crates/rush-engine/src/lib.rs](file:///c:/Users/thaly/Documents/rush/crates/rush-engine/src/lib.rs) e [apps/rush/src/renderer.rs](file:///c:/Users/thaly/Documents/rush/apps/rush/src/renderer.rs).
2. Descartar `String` de `script_cache` pós-compilação e rodar GC + `rush_sys::trim_memory()` em segundo plano/ociosidade.
3. *Tab discarding* automático em [apps/rush/src/app.rs](file:///c:/Users/thaly/Documents/rush/apps/rush/src/app.rs) (máximo 3 renderers em segundo plano / teto `RUSH_MAX_MB` padrão 512 MB).

---

## Fase 5 — Compatibilidade Web Moderna

### Fase 5A (Grid & Shadow DOM)
1. `justify-items`, `justify-self`, `place-items`/`place-self` (2 valores) e sobreposição explícita `grid-area` (`1/1`) em [crates/rush-style/src/apply.rs](file:///c:/Users/thaly/Documents/rush/crates/rush-style/src/apply.rs) e [crates/rush-layout/src/lib.rs](file:///c:/Users/thaly/Documents/rush/crates/rush-layout/src/lib.rs).
2. Renderização de `ShadowRoot` + `<slot>` com `<style>` com escopo em [crates/rush-style/src/lib.rs](file:///c:/Users/thaly/Documents/rush/crates/rush-style/src/lib.rs) e [crates/rush-layout/src/lib.rs](file:///c:/Users/thaly/Documents/rush/crates/rush-layout/src/lib.rs).

### Fase 5B (Web APIs Complementares)
1. `document.elementFromPoint` / `elementsFromPoint` usando `hit_test` real.
2. Reavaliação throttled de `IntersectionObserver` no `scrolled`.
3. Suporte a `<a target="_blank">` abrindo em nova aba.

---

## Fase 6 — UX Essencial de Navegador Diário

1. Barra de endereços com seleção (`Ctrl+A`/`C`/`V`, duplo clique), histórico local em `%LOCALAPPDATA%\Rush\history.jsonl` com autocomplete e busca direta.
2. Menu de contexto em links (*Abrir em nova aba*, *Copiar link*), `Ctrl+F`, zoom por aba (`Ctrl+Plus`/`Minus`/`0`), `Ctrl+Shift+T`, `Ctrl+1..9`.
3. Favicons (`<link rel="icon">` em 16–32 px), downloads (`Content-Disposition: attachment` na pasta `Downloads`) e teto LRU de `256 MB` no cache de disco em [crates/rush-net/src/cache.rs](file:///c:/Users/thaly/Documents/rush/crates/rush-net/src/cache.rs).


## Verificação Final (Workspace Completo)

- `cargo clippy --workspace --all-targets -- -D warnings`: **0 avisos** (código `0`)
- `cargo test --workspace --target-dir target\test-final`: **todos os testes unitários e de integração passaram** (código `0`)
- `cargo build -p rush`: **sucesso** (`target\debug\rush.exe`, código `0`)

### Capturas e Benchmark Isolados (`1280×800`, `--isolated`)

| Alvo | Primeiro Quadro | Layout | Memória Renderer (WS) | Memória em 2º Plano | Observação |
| --- | --- | --- | --- | --- | --- |
| `https://tikritica.com` | `428 ms` | `7 ms` | `12.9 MB` (pico `44.1 MB`) | `0.7 MB` | Captura OK (`0.0 MB` imagens retidas em 2º plano) |
| `https://tikritica.com/entrar` | `332 ms` | `3 ms` | `8.9 MB` (pico `27.6 MB`) | `0.7 MB` | Captura OK |
| `https://google.com` | `617 ms` | `3 ms` | `10.1 MB` (pico `29.8 MB`) | `0.7 MB` | Captura OK |
| `https://youtube.com` | `844 ms` | `20 ms` | `47.2 MB` (pico `84.9 MB`) | `0.7 MB` | Captura OK |
| `--bench-scroll https://tikritica.com 1280 800 1 --isolated` | — | — | `137.6 MB` (JS ligado) | — | `29.1 quadros/s`, custo de quadro p50 `2.99 ms` (média `14.68 ms`) |


## Expansão Pós-Plano (Logo, Desempenho 60Hz & 3 Tópicos Funcionais)

### Wave A + A.2 — Logo SVG, Rolagem 60Hz & Animações Rápidas `[x] Concluída`
- **Logo SVG (`rush-logo.svg`)**: rasterizado via `rush_svg` para o ícone da janela/barra de tarefas (`winit::window::Icon::from_rgba`), cabeçalho da barra lateral (`ui.rs`/`app.rs`) e `about:home` (`internal.rs`).
- **Otimizações de rolagem e animação**:
  - `opt-level = 3` em `[profile.dev.package.*]` para `rush-paint`, `rush-layout`, `rush-style`, `rush-gfx`, `rush-js`, `rush-svg`.
  - `sync_viewport_images()` com *gating* (`>= 160 px` ou `>= 120 ms` / carga inicial / `Visibility(true)`) e decodificação `image_store` movida para thread de fundo (`RestoreTask`).
  - `PageRaster::paint` usando `Canvas::draw_list_parallel` para áreas `> 256×256` e composição incremental em `App::compose()`/`paint_card()` sem re-mascarar cantos desnecessariamente.
  - `rush_sys::enable_high_res_timer()` (`timeBeginPeriod(1)` no Windows) + prioridade de quadro sobre `pump_js` durante a rolagem.
- **Resultado (`--release --bench-scroll https://tikritica.com 1280 800 1 --isolated`, JS ligado)**:
  - Intervalo entre quadros **p50: `17.01 ms` (~59 Hz)** (antes `28.79 ms`); custo de quadro **p50: `2.99 ms`**; média geral **`42.9 quadros/s`** (antes `29.1`).
  - `clippy`: **0 avisos**; `rush` (15 unit + 3 isolation), `rush-engine` (20), `rush-paint` (24): **62/62 ok**.

### Wave B (Tópico 1) — Cookies/localStorage Persistentes, `postMessage` & `<input type="file">` `[x] Concluída`
- **Cookies e `localStorage` persistentes**: flush imediato + debounced (`2s`) de cookies no `rush-net`/`Host`; `LocalStorageStore` por origem (`<perfil>/storage/<origin_hash>.json`) sincronizado via IPC (`StorageData`/`GetStorage`/`SetStorage`).
- **`postMessage` (`window.opener` e `iframe`/`parent`)**: rastreamento de `opener: Option<TabId>` em `TabContent`, `ToBrowser::PostMessage`/`ToRenderer::PostMessage`/`ToRenderer::SetOpener` e `MessageEvent` real entre abas e `iframe.contentWindow`/`window.parent`.
- **`<input type="file">`**: seletor nativo Win32 `GetOpenFileNameW` (`rush-sys`), `PickFile`/`FilePicked`, `FileList`/`File` + `C:\fakepath\<nome>`, `FileReader` e upload `multipart/form-data`.
- **Verificação**: `clippy` **0 avisos**; `rush` (17 unit + 3 isolation), `rush-ipc` (10), `rush-net` (46), `rush-sys` e `rush-webapi` (20 unit + 43 integração): **todos ok**.

### Wave 120fps — Desbloqueio de 120 Hz na Rolagem e Animações `[x] Concluída`
- **`FrameClock` & WebAPIs**: `FrameClock::new(120.0)`, remoção da penalidade `2.0 * cost` em `FrameClock::next()`, `FRAME_MS = 1000.0 / 120.0` (`8.33 ms`) para `requestAnimationFrame`/WAAPI.
- **Superfície incremental & pacing**: deslocamento in-place (`copy_within`) na superfície `shm` durante a rolagem (copiando apenas a faixa nova, `damage` e caixas `fixed`), adiamento de `Event::Images` `invalidate()` para fora da rolagem e spin-tail sub-ms em `main_loop()`.
- **Resultado (`--release --bench-scroll https://tikritica.com 1280 800 1 --isolated`, JS ligado)**:
  - Intervalo entre quadros **p50: `8.27 ms` (~121 Hz)** (antes `17.01 ms`); entrada→quadro **p50: `3.50 ms`** (média `8.16 ms`); custo do quadro **p50: `2.68 ms`**; **`83.1 quadros/s`** na rolagem completa.
  - `clippy`: **0 avisos**; `rush` (17 unit + 3 isolation), `rush-core` (7), `rush-webapi` (20 unit + 47 integração): **todos ok**.

### Wave C (Tópico 2) — Seleção de Texto na Página `[x] Concluída`
- **`rush-layout::selection`**: `collect_text_runs`, `hit_test_text`, `word_range_at`, `select_all_range`, `extract_selected_text` e `selection_rects` com precisão por caractere.
- **Renderer & JS**: arraste com mouse + duplo-clique em palavra, destaque translúcido em `Renderer::render()`, `Ctrl+C`/`Ctrl+A` fora de inputs, sincronização com `window.getSelection().toString()` / `removeAllRanges()`.
- **Verificação**: `clippy` **0 avisos**; `rush` (18 unit + 3 isolation), `rush-layout` (38) e `rush-webapi` (20 unit + 48 integração): **todos ok**.

### Wave D (Tópico 3) — Reprodução de `<audio>` e `<video>` em Rust Puro `[x] Concluída`
- **Decodificação & saída nativa**: `symphonia v0.5.5` (MP3, AAC, Vorbis, FLAC, WAV, MP4/ISOMP4, MKV/WebM, PCM — 100% Rust) em `apps/rush/src/media.rs` + `WaveOut` via `winmm` em `crates/rush-sys` (com fallback silencioso em headless/sem dispositivo).
- **DOM & controles nativos**: `HTMLMediaElement` (`play()`, `pause()`, `load()`, `currentTime`, `duration`, `volume`, `muted`, `paused`, `ended`, `readyState`, `canPlayType()`, eventos `loadedmetadata`/`canplay`/`play`/`pause`/`timeupdate`/`ended`/`volumechange`) + controles interativos nativos em `<audio controls>` e `<video controls>` (`rush-layout` / `rush-paint`).
- **Verificação**: `clippy` **0 avisos**; `rush` (20 unit + 3 isolation), `rush-sys` (2), `rush-layout` (39) e `rush-webapi` (20 unit + 50 integração): **todos ok**.
- **Ajustes posteriores**: faixa de áudio escolhida por codec suportado (em MP4/WebM com vídeo na primeira faixa, o áudio continua tocando), evento `error` propagado para a página, `autoplay`/`loop` respeitados com motor externo, `videoWidth`/`videoHeight` refletidos e `<video src>` do HTML inicial carregado.
- **Quadros de vídeo**: adaptador de borda com `ffmpeg`/`ffprobe` (`apps/rush/src/video.rs`, variáveis `RUSH_FFMPEG`/`RUSH_FFPROBE`) decodifica MP4/WebM locais ou baixados pelo `ResourceLoader` para RGBA8; `ToRenderer::MediaFrame` entrega os quadros ao renderer, que os registra como `__video:<id>` em `page.images` e o `rush-layout` pinta sob os controles. Lado maior limitado a 640 px, taxa limitada a 30 fps. **Limitação restante**: o YouTube usa MSE/DASH, que o adaptador não implementa — a aba de vídeo ainda cai na tela "seu navegador está atualizado". Sem `ffmpeg` instalado, segue funcionando apenas o áudio via symphonia.

### Correções de estabilidade (pós-plano)
- `isConnected`: o polyfill de custom elements não lança mais `Illegal invocation` para wrappers sem nó (React/atlastreino.com caía no error boundary ao inserir filhos).
- Rolagem: páginas com `sticky`/`fixed` passam a recompor o cartão inteiro em vez de confiar em deslocamento incremental da superfície; isso eliminou os "fantasmas" de cards no tikritica.com (`--bench-scroll` em `/autores`: ~80 quadros/s, p50 de custo ~5 ms).

## Verificação Final (Workspace Completo Pós-Expansão)

- `cargo clippy --workspace --all-targets -- -D warnings`: **0 avisos** (código `0`)
- `cargo test --workspace --target-dir target\test-final2`: **todos os testes unitários e de integração passaram** (código `0`)
- `cargo build --release -p rush`: **sucesso** (`target\release\rush.exe`, código `0`)
- `.\target\release\rush.exe --bench-scroll https://tikritica.com 1280 800 1 --isolated` (JS ligado, altura `6735px`): entrada→quadro **p50 `3.31 ms`** (média `15.59 ms`), intervalo entre quadros **p50 `10.79 ms`**, `150` quadros em `3.5 s` (`42.9 quadros/s` média com carregamento dinâmico até `5935px`).
