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
| **Fase 4B** | `ImageStore` LRU (`48 MiB`), eviction em segundo plano, descarte de fontes JS, GC e *tab discarding* | `[x] Concluída` | `ImageStore` LRU `48 MiB`, `decode_scaled` por `target_px`, eviction em `Visibility(false)` + lazy viewport, descarte de `script_cache` + GC JS, tab discarding LRU (na época, máx 3 abas em 2º plano / `512 MB`); `--shot tikritica.com` renderer `12.7 MB` WS (`0.6 MB` em 2º plano), clippy 0 avisos, todos os testes ok |
| **Fase 5A** | CSS Grid (`justify-items`, `justify-self`, `grid-area` 1/1) + Shadow DOM `<slot>` | `[x] Concluída` | `justify-items`/`justify-self`/`place-items`/`grid-area` (1/1) + Shadow DOM `<slot>`; `rush-style` (38 ok), `rush-layout` (34 ok), clippy 0 avisos |
| **Fase 5B** | `elementFromPoint`, `IntersectionObserver` na rolagem, `target="_blank"` | `[x] Concluída` | `elementFromPoint`/`elementsFromPoint`, `IntersectionObserver` no scroll (50ms), `<a target="_blank">` / `window.open` abrindo nova aba; testes ok |
| **Fase 6** | UX diária (`Ctrl+F`, zoom, menu de contexto, favicons, histórico/autocomplete, downloads, teto de cache 256 MB) | `[x] Concluída` | `Ctrl+F` (`Find` nos dois sentidos + overlay), zoom por aba (`Ctrl++`/`-`/`0`), menu de contexto (botão direito), favicons na barra de abas, seleção na barra de URL + `history.jsonl`/autocomplete, `Ctrl+Shift+T`, `Ctrl+1..9`, downloads em `Downloads` com deduplicação, cache HTTP 256 MB LRU; clippy 0 avisos, `rush` (15 unit + 3 isolation ok), `rush-ipc` (10 ok), `rush-net` (46 unit + 7 http ok) |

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
3. *Tab discarding* automático em [apps/rush/src/app.rs](file:///c:/Users/thaly/Documents/rush/apps/rush/src/app.rs) (tetos conforme a memória do computador; ver "Abas que dormem" no ADR 0005).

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
- **Logo SVG (`rush-logo.svg`)**: rasterizado via `rush_svg` para o ícone da janela/barra de tarefas (`winit::window::Icon::from_rgba`), cabeçalho da barra lateral (`ui.rs`/`app.rs`) e `about:home` (`newtab.rs`).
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
- **Eventos de carga**: `loadedmetadata` só sai com a duração que o motor leu (antes havia uma provisória de 10 s). Legendas em `tracks.rs`/`webvtt.rs`, picture-in-picture em `pip.rs`/`pip.js` (página) e `apps/rush/src/app/pip.rs` (janela).
- **Quadros de vídeo**: adaptador de borda com `ffmpeg`/`ffprobe` (`apps/rush/src/video.rs`, variáveis `RUSH_FFMPEG`/`RUSH_FFPROBE`) decodifica MP4/WebM locais ou baixados pelo `ResourceLoader` para RGBA8; `ToRenderer::MediaFrame` entrega os quadros ao renderer, que os registra como `__video:<id>` em `page.images` e o `rush-layout` pinta sob os controles. Lado maior limitado a 640 px, taxa limitada a 30 fps. **Limitação restante**: o YouTube usa MSE/DASH, que o adaptador não implementa — a aba de vídeo ainda cai na tela "seu navegador está atualizado". Sem `ffmpeg` instalado, segue funcionando apenas o áudio via symphonia.
- **Arquivo único tocando enquanto baixa**: `apps/rush/src/file_player.rs` toca `<video src>`/`<audio src>` com o que já chegou (`media_net.rs` pede faixas ao `MediaLoader`; `file_mp4.rs` lê o índice do MP4 com H.264 e usa a Media Foundation; `file_stream.rs` cuida de MP3, WAV, FLAC e WebM, este com o vídeo pelo `ffmpeg`). Ogg e MP4 em outro codec ainda baixam inteiros antes de tocar.

### Correções de estabilidade (pós-plano)
- `isConnected`: o polyfill de custom elements não lança mais `Illegal invocation` para wrappers sem nó (React/atlastreino.com caía no error boundary ao inserir filhos).
- Rolagem: páginas com `sticky`/`fixed` passam a recompor o cartão inteiro em vez de confiar em deslocamento incremental da superfície; isso eliminou os "fantasmas" de cards no tikritica.com (`--bench-scroll` em `/autores`: ~80 quadros/s, p50 de custo ~5 ms).

## Verificação Final (Workspace Completo Pós-Expansão)

- `cargo clippy --workspace --all-targets -- -D warnings`: **0 avisos** (código `0`)
- `cargo test --workspace --target-dir target\test-final2`: **todos os testes unitários e de integração passaram** (código `0`)
- `cargo build --release -p rush`: **sucesso** (`target\release\rush.exe`, código `0`)
- `.\target\release\rush.exe --bench-scroll https://tikritica.com 1280 800 1 --isolated` (JS ligado, altura `6735px`): entrada→quadro **p50 `3.31 ms`** (média `15.59 ms`), intervalo entre quadros **p50 `10.79 ms`**, `150` quadros em `3.5 s` (`42.9 quadros/s` média com carregamento dinâmico até `5935px`).

## Desempenho — Linha de Base, Perfil e Otimizações `[x] Concluída`

Meta: igualar Chrome/Firefox em atlastreino.com e tikritica.com com menos memória e CPU zero parada. Esta rodada mediu antes de mexer, achou onde o tempo vai e atacou os maiores gargalos sem trocar os motores próprios.

### Ferramentas novas
- **`tools/perf_baseline.py`**: roda `--shot ... --isolated --js --idle-ms N` (com `RUSH_PERF=1 RUSH_NET_LOG=1`) e `--bench-scroll` em tikritica.com, tikritica.com/autores, atlastreino.com e wikipedia.org; imprime a mediana de N execuções em tabela e guarda `bench/results/perf-<rótulo>.json` (com `--compare` mostra "antes → depois").
- **Linha `desempenho:` no relatório do `--shot`** (`apps/rush/src/perf.rs`): primeiro quadro, carregada e ociosa (rede e JS assentados por 500 ms) desde o commit; JS total com parser (ms e MB), compilação (topo + sob demanda), cache de bytecode e coletor (total, pausas, maior); estilo, layout e raster acumulados. Contadores do motor JS em `rush_js::perf` (por thread, sem custo fora das medidas); estilo/layout em `LiveStats::{style_total_ms, layout_total_ms}`.
- **`--idle-ms N`** no `--shot --isolated`: CPU do renderer parado (via `GetProcessTimes`) em primeiro e em segundo plano, e quantos quadros ele mandou.
- **Amostrador sem privilégio de administrador** (`crates/rush-sys/examples/sampler.rs`): suspende as threads de toda a árvore de processos, percorre a pilha (`StackWalk64` + `dbghelp`) e pesa cada amostra pelos ciclos da thread. Sem ETW/WPR (que pedem elevação). Uso: `cargo build --release -p rush-sys --example sampler` e `sampler --top 60 --after 5000 --until 9500 [--collapsed pilhas.txt] -- rush.exe --shot URL out.png 1280 800 --isolated --js --idle-ms 6000`. Precisa do `.pdb` (`CARGO_PROFILE_RELEASE_DEBUG=line-tables-only CARGO_PROFILE_RELEASE_STRIP=false`).

### O que o perfil mostrou e o que mudou
- **Aba em segundo plano recalculava a cascata inteira** a cada rodada do JS (`queue_dynamic_images` → `image_requests_unseen` → `default_styles`, ~45% da CPU da aba escondida no tikritica): sem `live` e sem captura, as imagens novas esperam a aba voltar. **CPU em segundo plano no tikritica: 18,4% → 7,8%.**
- **`Live` refazia a cascata inteira a cada troca de slide de um carrossel React**: a lista de mutações do `rush-webapi` desiste em 64 e vira `Full`. O `rush_dom::Document` agora tem um **diário de mudanças** (`changes_since`, até 4096 entradas, inclui mudanças feitas fora do JS); o renderer invalida o `live` por ele e só cai na cascata inteira se o diário foi descartado ou se houve `touch()`.
- **Layout síncrono do JS** (`getBoundingClientRect`/`clientWidth` sem caixa): guarda estilos e memória da cascata entre leituras e recalcula só os nós que o diário aponta (mesmas regras do `Live`: atributo → nó, descendentes e irmãos seguintes; `style` → só o nó; filhos → subárvore). Na carga do tikritica o 2º layout síncrono caiu de ~170–260 ms (cascata inteira) para ~100–140 ms (≈2000 nós), os pequenos de ~7 ms para <1 ms.
- **Cascata**: ~150 dos ~165 candidatos por elemento vinham da lista universal; seletores que nunca contribuem (pseudo-classe desconhecida, `::-webkit-scrollbar`, `::backdrop`, `::file-selector-button`) saem do índice (`never_applies`). Mapas quentes (índice por classe/id/tag, escopos de variáveis, memória por nó) usam FxHash no lugar do SipHash (~7–9% do recálculo). O recálculo parcial (`restyle`) passou a usar o filtro de Bloom dos ancestrais, que só o cálculo completo usava. `ElementData::has_class` virou um laço direto sobre os bytes.
- **Pintura**: a tabela de cores (1024 entradas) de cada degradê era refeita a cada ladrilho; um fundo `background-size: 64px` com dois degradês e `mask-image` (herói do atlastreino) refazia ~400 tabelas por repintura. Agora há um cache por thread (32 tabelas, chave = paradas).

### Antes → depois (mediana de 5 execuções, `1280×800`, `--isolated --js`, build release sem LTO)

| métrica | tikritica | tikritica/autores | atlastreino | wikipedia |
|---|---|---|---|---|
| primeiro quadro (navegador, ms) | 414 → 407 | 425 → 382 | 576 → 538 | 598 → 683¹ |
| ociosa: rede e JS assentados (ms) | 6852 → 5332 | 1902 → 1563 | 2887 → 3203¹ | 864 → 818 |
| JS até ociosa (ms) | 4045 → 3891 | 903 → 687 | 1029 → 1087 | 26 → 29 |
| parser JS (ms) | 106 → 104 | 122 → 98 | 105 → 124 | 17 → 21 |
| compilação JS, topo + sob demanda (ms) | 126 → 114 | 139 → 102 | 34 → 40 | 4,9 → 5,5 |
| coletor JS (ms) | 195 → 213 | 20 → 16 | 13 → 11 | 0 → 0 |
| estilo até ociosa (ms) | — ² | 77 → 50 | 498 → 595 ³ | 24 → 23 |
| layout até ociosa (ms) | — ² | 95 → 82 | 148 → 186 ³ | 176 → 207¹ |
| raster até ociosa (ms) | 1430 → 1218 | 400 → 284 | 738 → 736 | 121 → 134 |
| heap JS (MB) | 45,1 → 45,2 | 9,8 → 9,9 | 10,2 → 9,8 | 1,9 → 1,9 |
| memória privada do renderer, assentada (MB) | 167,1 → 167,2 | 100,0 → 99,4 | 122,9 → 126,6 | 85,8 → 87,6 |
| memória privada em segundo plano (MB) | 178,6 → 180,0 | 89,8 → 89,9 | 103,6 → 99,5 | 73,1 → 74,1 |
| CPU parada, primeiro plano (%) | 93,7 → 93,7 ⁴ | 0 → 0 | 83,2 → 76,5 ⁴ | 0 → 0 |
| CPU parada, segundo plano (%) | **18,4 → 7,8** | 0 → 0 | 3,1 → 1,9 | 0 → 0 |
| rolagem: custo do quadro p50 (ms) | 2,6 → 1,9 | 12 → 13 | 1,9 → 2,0 | 0,7 → 0,8 |
| rolagem: custo do quadro p95 (ms) | 34 → 30 | 39 → 44 | 2,9 → 2,9 | 1,0 → 1,2 |
| rolagem: quadros/s | 86 → 94 | 55 → 60 | 126 → 125 | 102 → 102 |

¹ Dominado pela rede (wikipedia.org e o atlastreino buscados ao vivo); em 3 execuções alternadas na mesma hora o primeiro quadro da wikipedia desde o commit ficou igual (234–265 ms antes, 227–274 ms depois). ² O tikritica raramente assenta em 10 s (timers de 7 s e 25 s). ³ Acumulados até a página assentar: com quadros mais baratos o atlastreino desenha mais quadros das animações contínuas no mesmo tempo. ⁴ As duas páginas animam sem parar (carrossel React a cada 7 s, `requestAnimationFrame` e animações CSS infinitas): a CPU parada mede o custo por quadro, não ociosidade. **CPU por quadro na janela parada**: tikritica **17 → 13 ms** (mediana de 3, `idle_cpu_per_frame_ms`); atlastreino **~9,8 → ~8,2 ms** (`RUSH_PROFILE_RENDERER=1`, 6 segundos de cada lado), dominado pelo raster de áreas grandes (~7 Mpx/s de dano).

### Ociosidade
- Páginas paradas (tikritica/autores, wikipedia): **0% de CPU** em primeiro e em segundo plano, 0 quadros.
- Aba em segundo plano: timers e `requestAnimationFrame` ficam a no máximo 1 Hz (`pump_js` só bombeia tarefas de rede entre as rodadas de 1 s; `wait_time` não acorda antes) e o renderer solta layout, raster e bitmaps. Com a correção acima, o tikritica escondido caiu para 7,8% (o restante é o próprio React rodando 1×/s nos timers) e o atlastreino para 1,9%.

### Medido e não atacado (próximos passos)
- **Raster de áreas grandes em animações** (atlastreino: o brilho radial de 1300×900 com opacidade animada repinta o herói inteiro, ~35–60 ms por repintura, e a camada com `mask-image` é remascarada a cada vez): pede camadas compostas para animações de opacidade/transformação com conteúdo por baixo (ou um cache por camada com máscara).
- **`Cascade::one` ainda custa ~40–65 µs por elemento** com Tailwind (`cascade_decls`, `apply`, substituição de `var()`, alocações); falta um cache de estilos entre irmãos (*style sharing*) e menos `Vec` por elemento.
- **JS do tikritica parado**: ~60% da CPU em primeiro plano é o React (tarefas, microtarefas, `Set.forEach`); `Runtime::run`, `setup_call`, `get_prop_ic`, `Heap::find_own`/`add_prop` são os pontos quentes. `HoverIndex::paint_subjects` (~9%) refaz `static_match` em todo layout.
- **Cache de bytecode para módulos**: 0 acertos nos dois sites (os módulos ES não passam por `code_cache`); o parser custa ~100 ms por carga.
- **Memória**: o tikritica assenta em ~167 MB privados no renderer, dos quais ~45 MB são heap JS e ~15 MB o cache de camadas.

### Verificação
- **test262** (tc39/test262 `2d7b22ad`, `crates/rush-js/tools/t262.py --jobs 4`): **36313/49069 (74,0%) → 36316/49069 (74,0%)**; as mudanças no `rush-js` são só contadores (`perf.rs` e medições em `vm/mod.rs`, `vm/module.rs`, `vm/call.rs`).
- `cargo test` em `rush-dom`, `rush-style`, `rush-paint`, `rush-engine`, `rush-layout`, `rush-webapi`, `rush-js`, `rush-sys` e `rush`: todos ok (novos: `journal_records_where`, `has_class_matches_whole_tokens`, `sync_layout_restyles_only_what_changed`); `cargo clippy --all-targets -- -D warnings` nesses crates: 0 avisos.

### Como reproduzir
```bash
# build de medida (sem LTO gordo; com símbolos para o amostrador)
CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 \
CARGO_PROFILE_RELEASE_DEBUG=line-tables-only CARGO_PROFILE_RELEASE_STRIP=false \
  cargo build --release -p rush -j 4
python -I tools/perf_baseline.py --runs 5 --label depois --compare bench/results/perf-base.json
# uma página só, com a linha de desempenho na saída de erro
RUSH_PERF=1 target/release/rush.exe --shot https://atlastreino.com at.png 1280 800 --isolated --js --idle-ms 4000
# perfil por segundo do renderer (JS, tick, raster, composição, dano)
RUSH_PROFILE_RENDERER=1 target/release/rush.exe --shot https://atlastreino.com at.png 1280 800 --isolated --js --idle-ms 4000
```

## Desempenho, rodada 2 — CPU com a página parada `[~] Em andamento`

Meta: aba parada em primeiro plano perto do Chrome no tikritica.com (carrossel React a cada 7 s, `requestAnimationFrame`, animações CSS infinitas, Ken Burns) e no atlastreino.com (brilho radial de 1300×900 com opacidade animada sobre uma grade com `mask-image`, framer-motion).

### O que o perfil mostrou e o que mudou
- **Recálculos do documento inteiro por mudanças pequenas.** (1) `same_scope` comparava a base das variáveis pelo ponteiro, e a base é recriada a cada `Cascade`: todo recálculo parcial que passava pela raiz virava "mudou" e descia o documento inteiro (17 pedidos → 3714 nós, ~160 ms no tikritica). Agora a base é comparada pelo conteúdo. (2) **Conjuntos de invalidação** (`rush_style::Invalidation`, à moda do `RuleFeatureSet` do Blink): classe/id/atributo que só aparecem no sujeito recalculam só o nó; à esquerda de um combinador, a subárvore ou os irmãos seguintes; `:has()` fora do sujeito só refaz tudo quando os filhos de quem casa o composto mudam (antes, qualquer mudança de filhos). (3) O diário do `rush_dom::Document` não registra mudanças em subárvores destacadas (o React monta o slide seguinte fora do documento) e guarda os tokens de classe que mudaram.
- **Layout síncrono de elemento em `display: none`**: `getBoundingClientRect` num slide escondido fazia um layout da página inteira (~200 ms). Agora devolve a caixa vazia sem layout; os outros reaproveitam estilos e o `LayoutCache`.
- **Laço do renderer girando sem dormir**: quando o tick não mudava nada visível, `render` voltava antes de marcar o quadro no `FrameClock` e o relógio pedia o mesmo quadro de novo na hora (~9000 voltas/s no tikritica parado). O quadro passa a contar logo depois do tick. Também saiu o `yield_now` dos últimos 2 ms antes de cada quadro (o timer de 1 ms já está ligado).
- **Recomposição do cartão inteiro com `fixed`/`sticky`**: só quando rolou.
- **Pintura**: cache de bitmaps de 16 → 64 MiB (a troca de slide, com duas camadas de ~4,5 MiB num degrau acima da tela, expulsava tudo a cada quadro); camada viva com `blur()` animado guarda o conteúdo sem filtro e só refaz o filtro; camada parada com máscara/filtro (a grade do atlastreino) guarda o bitmap final.
- **Elemento animado pelo JS** (framer-motion mudando `opacity`/`transform` no `style` a cada quadro) ganha camada viva na segunda mudança (um layout por elemento, no máximo 512); a varredura de imagens novas não roda por mudança de `style` sem `url(`.
- **Saída do JS** não percorre mais o documento atrás de `<iframe srcdoc>` se nada mudou.
- **Aba escondida**: sem `Live`, cada rodada de 1 s refazia cascata e layout do zero para dar geometria aos scripts; documento escondido não atualiza a renderização (como nos outros navegadores).
- **`requestAnimationFrame` segue a taxa de quadros das configurações** (`desempenho`: 60/120/sem limite), não mais 60 Hz fixo.
- Depuração nova: `RUSH_DEBUG_STYLE` (recálculos parciais grandes), `RUSH_DEBUG_GEOMETRY` (layouts síncronos), `RUSH_PAINT_TREE` (árvore das pinturas lentas).

### Antes → depois
Medidas com build release sem LTO, `1280×800`, `--isolated --js`. **Atenção**: na parte final da rodada a máquina ficou o tempo todo a 100% de CPU com outros agentes compilando (o `perf_baseline` de 5 execuções depois do merge deu primeiro quadro 3–5× maior que o normal e foi descartado). Os números abaixo vêm de execuções com a máquina livre, exceto onde marcado.

| métrica | tikritica | atlastreino |
|---|---|---|
| CPU parada, 1º plano (mediana de 5, `perf_baseline`, antes) | 70,3% | 72,6% |
| CPU parada, 1º plano, depois (execuções avulsas) | **35–48%** | 56%¹ (antes do merge: 56–89%, a página varia muito por execução) |
| CPU parada, 1º plano, A/B intercalado com a máquina a 100% (base → novo) | inconclusivo² | **76,8 → 53,9%, 80,3 → 46,3%** |
| CPU parada, 2º plano | 5,5% → **0,5%** | 1,2% → **0,8%** |
| quadros por segundo parada (1º plano) | ~22 | ~20–50 |
| tempo até assentar (ms, mediana de 5, antes da correção do laço) | 4904 → 4517 | 2609 → 2602 |
| memória privada do renderer assentada (MB, mediana de 5) | 227 → 289 | 125 → 178 |
| memória privada em 2º plano (MB) | 175 → 181 | 104 → 104 |

¹ Sob carga. ² Com a máquina saturada a carga do tikritica (React) invade a janela parada e as execuções variam de 13% a 88% nos dois binários.

### O que NÃO melhorou (próximos passos)
- **Memória assentada subiu ~50–60 MB** com o cache de 64 MiB (cai em 3 s parado e na aba escondida). Trocar por um orçamento por área visível ou guardar as camadas grandes num degrau menor.
- **Custo por quadro ainda alto**: no atlastreino ~5 ms de tick (`Live::frame`) e ~9 ms de raster/composição por quadro (dano de ~140 kpx por quadro); no tikritica o Ken Burns compõe ~750 kpx por quadro com bilinear na CPU. O Chrome faz isso na GPU; aqui falta composição em GPU ou SIMD na composição.
- **`Cascade::one` ~330 µs por elemento** em mudanças só de `style` inline: falta reaproveitar as declarações casadas (só reaplicar o inline) e *style sharing* entre irmãos.
- **JS do React no tikritica**: ~400–500 ms por segundo durante as trocas de slide (tarefas, MutationObserver do gravador de sessão do atlastreino com `JSON.stringify`).
- **Cache de bytecode para módulos ES**, GC ao esconder a aba (~1 s uma vez) e tempo até assentar: sem mudança.
- Comparação direta com o Edge/Chrome na mesma máquina não foi feita nesta rodada (máquina saturada).

### Verificação
- `cargo test` em `rush-dom`, `rush-style`, `rush-paint`, `rush-engine`, `rush-webapi` e `rush`: ok (novos: `deep_has_flips_only_near_its_compound`, `hidden_element_geometry_skips_layout`, `live_layer_with_animated_blur_matches_cold_paint`, `still_filtered_layer_reuses_bitmap`); `cargo clippy --all-targets -- -D warnings`: 0 avisos.
- Capturas: tikritica.com idêntica pixel a pixel; atlastreino.com igual exceto os cartões animados do herói (fase da animação do framer-motion no instante da captura).
- `rush-js` não mudou nesta rodada (igual à `main`). test262 (`--jobs 4`, máquina a 100%): 36313/49069 (74,0%) contra 36316 da rodada anterior; os 27 que estouraram o tempo de 10 s são os testes pesados de sempre (`decodeURIComponent`, comprimentos gigantes) e variam com a carga (um deles passou ao rodar de novo).
