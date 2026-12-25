//! JavaScript das páginas (ADR 0011).
//!
//! Na janela, o JS roda no processo de página (renderer) com sandbox
//! (ADR 0005) e fica **ligado por padrão**; `RUSH_JS=0` desliga. No modo de
//! um processo só (`--single-process`) ele fica desligado, a menos que
//! `RUSH_JS=1` peça: ali o código dos sites rodaria sem isolamento.
//!
//! Sem janela: `rush --shot <url> <saida.png> [w] [h] --js [--js-ms N]`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use rush_engine::{Live, Page, ResourceLoader, TextMeasurer};
use rush_webapi::{
    BoxRect, Button, DomMutation, MediaCmd, Modifiers, NavRequest, Options, PickedFileData,
    WebRuntime,
};

/// Documento da captura sem janela, para o serviço de plataforma.
const SHOT_CLIENT: u64 = u64::MAX - 1;

/// Porta de plataforma da captura sem janela (`--shot --js`): o
/// armazenamento do perfil e a política de permissões, direto. Sem janela
/// não há área de transferência, notificações nem Service Worker.
struct ShotPort {
    client: u64,
}

impl rush_webapi::PlatformPort for ShotPort {
    fn call(&self, method: &str, args: rush_ipc::PVal, reply: rush_webapi::PlatformReply) {
        use crate::platform::Route;
        match crate::platform::route_of(method) {
            Route::Storage => crate::platform::service().call(self.client, method, args, reply),
            _ if method == "storage.persist" => reply(Ok(false.into())),
            _ if method == "wakelock.set" || method == "media.session" => {
                reply(Ok(rush_ipc::PVal::Null))
            }
            _ => reply(Err(
                "NotSupportedError: indisponível na captura sem janela".into()
            )),
        }
    }

    fn permission(
        &self,
        kind: rush_ipc::PermissionKind,
        prompt: bool,
        gesture: bool,
        reply: Box<dyn FnOnce(rush_ipc::PermissionState) + Send>,
    ) {
        let origin =
            crate::platform::client(self.client).map_or_else(|| "null".into(), |c| c.origin);
        crate::platform::decide(
            crate::platform::PermissionRequest {
                client: self.client,
                origin,
                kind,
                prompt,
                gesture,
                visible: true,
            },
            reply,
        );
    }
}

/// Escolha explícita por ambiente: `RUSH_JS=1`/`true` liga, `RUSH_JS=0`/
/// `false` desliga, ausente fica com o padrão do modo.
pub fn env_choice() -> Option<bool> {
    let v = std::env::var("RUSH_JS").ok()?;
    if v == "1" || v.eq_ignore_ascii_case("true") {
        Some(true)
    } else if v == "0" || v.eq_ignore_ascii_case("false") {
        Some(false)
    } else {
        None
    }
}

/// JS ligado na janela: por padrão só com renderers isolados.
pub fn enabled(isolated: bool) -> bool {
    env_choice().unwrap_or(isolated)
}

/// Opções de `--shot` para o JS: `--js` e `--js-ms N`.
pub struct ShotOptions {
    pub on: bool,
    /// Teto de tempo real para o JS (ms).
    pub budget_ms: u64,
    /// Quanto de tempo virtual dá para pular esperando timers depois que a
    /// rede sossega (ms).
    pub settle_ms: f64,
}

impl ShotOptions {
    /// Tira `--js`/`--js-ms N` de `args` (o resto segue posicional).
    pub fn take(args: &mut Vec<String>) -> ShotOptions {
        let mut o = ShotOptions {
            on: false,
            budget_ms: 15_000,
            settle_ms: 3_000.0,
        };
        let mut i = 0;
        while i < args.len() {
            match args[i].as_str() {
                "--js" => {
                    o.on = true;
                    args.remove(i);
                }
                "--js-ms" => {
                    args.remove(i);
                    if i < args.len() {
                        if let Ok(v) = args.remove(i).parse() {
                            o.budget_ms = v;
                        }
                    }
                    o.on = true;
                }
                _ => i += 1,
            }
        }
        o
    }
}

/// Depuração: `RUSH_JS_INIT=<código>` roda antes dos scripts da página
/// (no `--shot` e no renderer), para instrumentar APIs que o site usa.
fn run_init_hook(web: &mut WebRuntime, page: &mut Page) {
    if let Ok(src) = std::env::var("RUSH_JS_INIT") {
        if let Err(e) = web.eval(page, &src) {
            eprintln!("[js] init falhou: {e}");
        }
    }
}

/// Roda o JS da página até sossegar (rede parada, sem tarefas, timers só
/// além do tempo de espera) ou estourar o teto. Devolve o relatório.
pub fn run_for_shot(
    page: &mut Page,
    loader: Arc<dyn ResourceLoader>,
    w: f32,
    h: f32,
    m: std::rc::Rc<rush_text::Fonts>,
    opts: &ShotOptions,
) -> String {
    let t0 = Instant::now();
    let deadline = t0 + Duration::from_millis(opts.budget_ms);
    let fonts_from = loader.clone();
    let port = Arc::new(ShotPort {
        client: SHOT_CLIENT,
    });
    let mut web = WebRuntime::new(
        page,
        loader,
        Options {
            viewport: (w, h),
            log: Some(Box::new(|m| eprintln!("{m}"))),
            platform: Some(port as Arc<dyn rush_webapi::PlatformPort>),
            measurer: Some(m.clone()),
            ..Options::default()
        },
    );
    // Armazenamento e permissões do perfil, direto (sem renderer).
    let inbox = web.platform_inbox();
    crate::platform::attach(
        SHOT_CLIENT,
        &page.url,
        Arc::new(move |m: &rush_ipc::ToRenderer| {
            if let rush_ipc::ToRenderer::PlatformEvent { name, data } = m {
                inbox.push_event(name, data.clone());
            }
            true
        }),
        None,
        false,
        None,
    );
    web.set_image_decoder(Arc::new(rush_image::Decoder));
    run_init_hook(&mut web, page);
    let mut bridge = crate::privileged::ShotBridge::install(&mut web, page);
    let mut skipped = 0.0;
    let mut layouts = 0u32;
    let mut layout_ms = 0.0;
    // Relógio da página no último layout: com animação contínua (quadros
    // mexendo no DOM a cada 16 ms), o layout sai no máximo a cada 250 ms do
    // relógio da página, como um quadro "pintado" de vez em quando.
    let mut last_layout = f64::NEG_INFINITY;
    let mut navs: Vec<String> = Vec::new();
    // Depuração: `RUSH_JS_FASES=1` mostra as fases demoradas do laço.
    let phases = std::env::var_os("RUSH_JS_FASES").is_some();
    let mut mark = Instant::now();
    let mut phase = |name: &str| {
        let ms = mark.elapsed().as_secs_f64() * 1000.0;
        if phases && ms > 100.0 {
            eprintln!("[js] fase {name}: {ms:.0} ms");
        }
        mark = Instant::now();
    };
    loop {
        phase("volta");
        web.run_tasks(page, Duration::from_millis(250));
        phase("tarefas");
        if let Some(b) = bridge.as_mut() {
            b.pump(&mut web, page);
        }
        web.run_timers(page);
        phase("timers");
        web.run_animation_frame(page);
        phase("quadro");
        // As fontes que os scripts pedem chegam na hora: aqui não há tela
        // esperando.
        let work = web.take_font_work(page);
        if !work.loads.is_empty() {
            let owner = crate::webfonts::owner(0, 0);
            let got = rush_engine::fetch_fonts(&work.loads, &*fonts_from);
            let done = crate::webfonts::register(&m, owner, got);
            let failed: Vec<_> = work
                .loads
                .iter()
                .map(|r| (r.key(), false))
                .filter(|f| !done.iter().any(|d| d.0 == f.0))
                .collect();
            web.fonts_settled(done.into_iter().chain(failed));
        }
        for n in web.take_nav_requests() {
            navs.push(match n {
                NavRequest::Load { url, .. } => url,
                NavRequest::Post { url, .. } => url,
                NavRequest::Window { url, .. } => url,
                NavRequest::Download { url, .. } => url,
                NavRequest::WindowOp { op, .. } => format!("({op:?})"),
                NavRequest::Reload => "(reload)".into(),
            });
        }
        let quiet = web.is_quiet();
        // Layout quando o documento mudou: dá geometria aos scripts e roda
        // os observadores de interseção (conteúdo preguiçoso).
        let due = web.now() - last_layout >= 250.0;
        if web.is_dirty(page) && (due || (quiet && !web.wants_frame())) {
            let t = Instant::now();
            let _ = web.layout(page, w, h, &*m);
            phase("layout");
            layout_ms += t.elapsed().as_secs_f64() * 1000.0;
            layouts += 1;
            last_layout = web.now();
            continue;
        }
        if Instant::now() > deadline {
            eprintln!("[js] teto de tempo ({} ms) atingido", opts.budget_ms);
            for u in web.pending_urls() {
                eprintln!("[js]   ainda na rede: {u}");
            }
            break;
        }
        if !quiet {
            if web.network_pending() > 0 {
                let left = deadline.saturating_duration_since(Instant::now());
                let wait = match web.next_wake_time() {
                    Some(t) => {
                        Duration::from_secs_f64(((t - web.now()).max(1.0) / 1000.0).min(0.05))
                    }
                    None => Duration::from_millis(50),
                };
                web.wait_network(wait.min(left));
            }
            continue;
        }
        match web.next_wake_time() {
            Some(t) => {
                let gap = t - web.now();
                if gap <= 0.0 {
                    continue;
                }
                if skipped + gap > opts.settle_ms {
                    break;
                }
                skipped += gap;
                web.advance_clock(gap);
            }
            None => break,
        }
    }
    // Depuração: `RUSH_JS_EVAL=<expressão>` avalia no fim e imprime.
    if let Ok(src) = std::env::var("RUSH_JS_EVAL") {
        match web.eval(page, &src) {
            Ok(v) => eprintln!("[js] eval: {v}"),
            Err(e) => eprintln!("[js] eval falhou: {e}"),
        }
    }
    let total_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let st = web.stats().clone();
    let mut out = format!(
        "  js: {} scripts em {:.0} ms (total {:.0} ms, {} layouts em {:.0} ms) · tarefas: {} · timers: {} · quadros: {} · fetches: {} · tempo pulado: {:.0} ms\n{}",
        st.scripts_run,
        st.script_ms,
        total_ms,
        layouts,
        layout_ms,
        st.tasks,
        st.timers_fired,
        st.frames,
        st.fetches,
        skipped,
        memory_report(&mut web, page),
    );
    for n in navs {
        out.push_str(&format!("\n  navegação pedida pelo JS (ignorada): {n}"));
    }
    out
}

/// Memória viva do JS e do DOM (depois de uma coleta) e erros.
fn memory_report(web: &mut WebRuntime, page: &mut Page) -> String {
    let st = web.stats().clone();
    let heap_before = web.memory(page).js_heap;
    web.collect_garbage(page);
    let mem = web.memory(page);
    let mut out = format!(
        "  js memória: heap {:.1} MB (antes da coleta {:.1} MB; {} objetos, {} strings, {} ambientes, {} formas) · DOM {} nós ({:.1} MB) · wrappers {} · scripts em cache {:.1} MB · console: {} linhas · erros: {}",
        mem.js_heap as f64 / 1048576.0,
        heap_before as f64 / 1048576.0,
        mem.js_counts.0,
        mem.js_counts.1,
        mem.js_counts.2,
        mem.js_counts.3,
        mem.dom_nodes,
        mem.dom_bytes as f64 / 1048576.0,
        mem.wrappers,
        mem.script_cache as f64 / 1048576.0,
        st.console.len(),
        st.errors.len(),
    );
    for e in st.errors.iter().take(20) {
        out.push_str("\n  ! ");
        out.push_str(&e.replace('\n', "\n    "));
    }
    out
}

// ------------------------------------------------- página no renderer

/// O que o JS pede depois de rodar.
#[derive(Default)]
pub struct Pumped {
    /// O documento mudou: refazer o layout.
    pub dirty: bool,
    /// Mutações granulares acumuladas neste turno.
    pub mutations: Vec<DomMutation>,
    /// Navegação pedida (`location.href = ...`).
    pub navigate: Option<(String, bool)>,
    /// `navigate` é o envio de um formulário por `POST`: tipo e corpo.
    pub post: Option<rush_ipc::PostBody>,
    /// `window.open` e o que a página fez com as janelas dela, em ordem.
    pub windows: Vec<NavRequest>,
    pub reload: bool,
    /// O que o JS fez com o histórico (`history.pushState`...), em ordem.
    pub history: Vec<rush_webapi::HistoryOp>,
    /// Rolagem pedida (`scrollTo`), px CSS do documento.
    pub scroll: Option<(f32, f32)>,
    /// Caixas com rolagem própria que o JS rolou.
    pub box_scrolls: Vec<(rush_dom::NodeId, [f32; 2])>,
    /// `document.title` mudou.
    pub title: Option<String>,
    /// O ícone da página pode ser outro.
    pub icon: bool,
    /// Texto copiado/recortado para a área de transferência do navegador.
    pub clipboard: Option<String>,
    /// O JS chamou `getSelection().removeAllRanges()` / `empty()`.
    pub selection_cleared: bool,
    /// `localStorage` modificado pela página nesta rodada.
    pub local_storage: Option<Vec<(String, String)>>,
    /// Mensagens `postMessage` pendentes: `(target_origin, json_data, to_opener)`.
    pub post_messages: Vec<(String, String, bool)>,
    /// Pedidos de abertura do seletor nativo de arquivos (`id, accept, multiple`).
    pub file_picks: Vec<(u32, String, bool)>,
    /// Campo que pediu o calendário, as horas ou a cor.
    pub picker: Option<rush_webapi::PickerAsk>,
    /// Comandos de mídia para o processo do navegador.
    pub media_commands: Vec<(u32, MediaCmd)>,
    /// Mensagens das páginas internas ao navegador (`rushSettings`).
    pub embedder: Vec<String>,
}

/// O `WebRuntime` da página do renderer.
pub struct PageJs {
    web: WebRuntime,
    title: String,
    scroll: (f32, f32),
    last_layout: Option<Instant>,
    /// Um layout feito fora do `pump` deu por pintadas mudanças do documento
    /// que o motor ainda não viu (feitas por um ouvinte nesta mesma volta do
    /// laço): o próximo `pump` avisa.
    unseen: bool,
    /// O alvo do ponteiro veio de quem embute ([`PageJs::aim`]).
    aimed: bool,
    /// O último `pump` encontrou o layout do motor pronto.
    live_boxes: bool,
    layout_cost: Duration,
    /// `RUSH_PROFILE_RENDERER`: pumps lentos no stderr.
    profile: bool,
    anims: crate::anim_events::AnimEvents,
}

/// Ambiente JS de um documento que ainda está sendo lido.
pub struct WarmJs {
    web: rush_webapi::WarmRuntime,
    waker: Arc<dyn Fn() + Send + Sync>,
}

impl WarmJs {
    /// `waker` é chamado (de outra thread) quando chega trabalho da rede.
    pub fn new(
        url: &str,
        loader: Arc<dyn ResourceLoader>,
        viewport: (f32, f32),
        waker: Arc<dyn Fn() + Send + Sync>,
        platform: Option<Arc<dyn rush_webapi::PlatformPort>>,
        frame: Option<rush_webapi::frames::FrameSelf>,
        measurer: std::rc::Rc<dyn TextMeasurer>,
    ) -> WarmJs {
        let opts = Options {
            viewport,
            log: Some(Box::new(|m| eprintln!("{m}"))),
            platform,
            frame,
            measurer: Some(measurer),
            page_images: true,
            ..Options::default()
        };
        WarmJs {
            web: rush_webapi::WarmRuntime::new(url, loader, opts),
            waker,
        }
    }

    pub fn set_viewport(&mut self, (w, h): (f32, f32)) {
        self.web.set_viewport(w, h);
    }

    /// `waker` da criação, para a porta de plataforma.
    pub fn waker(&self) -> Arc<dyn Fn() + Send + Sync> {
        self.waker.clone()
    }

    pub fn set_local_storage(&mut self, entries: Vec<(String, String)>) {
        self.web.set_local_storage(entries);
    }

    /// Caixa de entrada da porta de plataforma deste documento.
    pub fn platform_inbox(&self) -> Arc<rush_webapi::Inbox> {
        self.web.platform_inbox()
    }
}

/// A caixa que o motor mediu, como o runtime JS a guarda.
fn box_of(a: &rush_engine::live::Anchor) -> BoxRect {
    BoxRect {
        x: a.rect.x,
        y: a.rect.y,
        w: a.rect.w,
        h: a.rect.h,
        fixed: a.fixed,
    }
}

impl PageJs {
    /// Começa a rodar os scripts da página no ambiente `warm`.
    pub fn attach(warm: WarmJs, page: &mut Page) -> PageJs {
        let mut web = warm.web.adopt(page);
        web.set_waker(warm.waker);
        web.set_image_decoder(Arc::new(rush_image::Decoder));
        run_init_hook(&mut web, page);
        PageJs {
            web,
            title: page.title.clone(),
            scroll: (0.0, 0.0),
            last_layout: None,
            unseen: false,
            aimed: false,
            live_boxes: false,
            layout_cost: Duration::ZERO,
            profile: std::env::var_os("RUSH_PROFILE_RENDERER").is_some(),
            anims: Default::default(),
        }
    }

    pub fn seed_styles(&mut self, page: &mut Page, seed: rush_engine::live::StyleSeed) {
        self.web.seed_styles(page, seed);
    }

    /// Fecha os players de mídia antes de descartar a página.
    pub fn dispose_media(&mut self) -> Vec<(u32, MediaCmd)> {
        self.web.dispose_all_media();
        self.web.take_media_commands()
    }

    /// A aba foi para o segundo plano ou voltou (Page Visibility).
    pub fn set_visible(&mut self, page: &mut Page, visible: bool) {
        self.web.set_visible(page, visible);
    }

    /// A janela saiu da tela cheia por fora da página (`Esc`, `F11`).
    pub fn fullscreen_changed(&mut self, page: &mut Page, on: bool) {
        self.web.fullscreen_changed(page, on);
    }

    /// `beforeprint` (`true`) ou `afterprint` na página.
    pub fn print_event(&mut self, page: &mut Page, before: bool) {
        self.web.print_event(page, before);
    }

    pub fn take_fullscreen_request(&mut self) -> Option<bool> {
        self.web.take_fullscreen_request()
    }

    pub fn history_go(&mut self, page: &mut Page, delta: i32) -> bool {
        self.web.history_go(page, delta)
    }

    /// Canal das páginas internas (só `about:settings` e afins; ver
    /// `privileged.rs`). Antes dos scripts da página.
    pub fn install_embedder(&mut self, page: &mut Page, bootstrap: &str) -> Result<(), String> {
        self.web.install_embedder_channel(page, bootstrap)
    }

    /// Intervalo mínimo entre quadros de `requestAnimationFrame` (ms): o
    /// mesmo do relógio de quadros da janela.
    pub fn set_frame_interval(&mut self, ms: f64) {
        self.web.set_frame_interval(ms);
    }

    pub fn take_embedder(&mut self) -> Vec<String> {
        self.web.take_embedder_messages()
    }

    /// Resposta do navegador para a página interna.
    /// O runtime, para o agente das ferramentas de desenvolvedor.
    pub fn web(&mut self) -> &mut WebRuntime {
        &mut self.web
    }

    pub fn dispatch_embedder(&mut self, page: &mut Page, msg: &str) {
        self.web.dispatch_embedder_message(page, msg);
    }

    /// Roda tarefas (enquanto `share` deixar), timers e (se `frame`) o quadro
    /// de animação. Com `live_boxes`, o
    /// embutidor (`Live`) entrega as caixas depois de cada layout dele
    /// ([`PageJs::sync_boxes`]): o JS não refaz o layout do zero sozinho.
    #[allow(clippy::too_many_arguments)]
    pub fn pump(
        &mut self,
        page: &mut Page,
        viewport: (f32, f32),
        scroll: (f32, f32),
        frame: bool,
        live_boxes: bool,
        share: &crate::renderer::share::Slice,
        m: &dyn TextMeasurer,
    ) -> Pumped {
        let mut out = Pumped::default();
        let web = &mut self.web;
        let t0 = Instant::now();
        web.resize(page, viewport.0, viewport.1);
        let moved = (scroll.0 - self.scroll.0)
            .abs()
            .max((scroll.1 - self.scroll.1).abs());
        if moved > 0.5 {
            self.scroll = scroll;
            web.scrolled(page, scroll.0, scroll.1);
        }
        web.fire_box_scrolls(page);
        web.open_lazy_frames();
        let t1 = Instant::now();
        web.run_tasks_while(page, || share.more(t1.elapsed()));
        let t2 = Instant::now();
        web.run_timers(page);
        let t3 = Instant::now();
        if frame {
            web.run_animation_frame(page);
            web.flush_autofocus(page);
        }
        let t4 = Instant::now();
        for n in web.take_nav_requests() {
            match n {
                NavRequest::Load { url, replace } => {
                    out.navigate = Some((url, replace));
                    out.post = None;
                }
                NavRequest::Post {
                    url,
                    content_type,
                    body,
                } => {
                    out.navigate = Some((url, false));
                    out.post = Some(rush_ipc::PostBody { content_type, body });
                }
                w @ (NavRequest::Window { .. }
                | NavRequest::WindowOp { .. }
                | NavRequest::Download { .. }) => out.windows.push(w),
                NavRequest::Reload => out.reload = true,
            }
        }
        out.mutations = web.take_mutations();
        out.clipboard = web.take_clipboard();
        out.icon = web.take_icon_changed();
        out.selection_cleared = web.take_selection_cleared();
        out.local_storage = web.take_local_storage();
        out.post_messages = web.take_post_messages();
        out.file_picks = web.take_file_picks();
        out.picker = web.take_picker();
        out.media_commands = web.take_media_commands();
        out.embedder = web.take_embedder_messages();
        out.history = web.take_history();
        if let Some(to) = web.take_scroll_request() {
            self.scroll = to;
            out.scroll = Some(to);
        }
        // Sem layout do motor, o pedido espera por ele.
        if live_boxes {
            out.box_scrolls = web.take_box_scroll_requests();
        }
        self.live_boxes = live_boxes;
        if web.is_dirty(page) || std::mem::take(&mut self.unseen) {
            out.dirty = true;
            // Geometria para os scripts (e observadores de interseção), no
            // máximo a cada max(100 ms, 4 × o custo do último layout)
            // enquanto a página muda: um layout do zero custa dezenas de ms
            // numa página grande. Aba escondida (`frame` falso) não atualiza
            // a renderização, como nos outros navegadores: nada de layout do
            // zero a cada rodada de 1 s (quem mede ainda tem o layout
            // síncrono; ao voltar, o `Live` refaz tudo).
            let gap = (self.layout_cost * 4).max(Duration::from_millis(100));
            let due = self.last_layout.map_or(true, |l| l.elapsed() > gap);
            if frame && !live_boxes && web.geometry_used() && !web.boxes_current(page) && due {
                let t0 = Instant::now();
                let _ = web.layout(page, viewport.0, viewport.1, m);
                self.layout_cost = t0.elapsed();
                self.last_layout = Some(Instant::now());
            } else {
                web.mark_rendered(page);
            }
        }
        if self.profile && t0.elapsed() > Duration::from_millis(30) {
            let ms = |a: Instant, b: Instant| (b - a).as_secs_f64() * 1000.0;
            eprintln!(
                "rush --renderer: JS {:.0} ms: rolagem/tamanho {:.0} · tarefas {:.0} · timers {:.0} · quadro {:.0} · layout {:.0}",
                t0.elapsed().as_secs_f64() * 1000.0,
                ms(t0, t1),
                ms(t1, t2),
                ms(t2, t3),
                ms(t3, t4),
                t4.elapsed().as_secs_f64() * 1000.0,
            );
        }
        let title = page.doc.title().unwrap_or_default();
        if !title.is_empty() && title != self.title {
            self.title = title.clone();
            out.title = Some(title);
        }
        out
    }

    /// Quando a página precisa rodar de novo (timers, quadro de animação).
    pub fn next_wake(&self) -> Option<Instant> {
        if self.live_boxes && self.web.has_box_scroll_requests() {
            return Some(Instant::now());
        }
        let timers = self.web.next_wake_time().map(|at| {
            let wait = (at - self.web.now()).max(0.0);
            Instant::now() + Duration::from_secs_f64(wait / 1000.0)
        });
        [timers, self.anims.wake()].into_iter().flatten().min()
    }

    /// Uma janela que esta página abriu fechou.
    pub fn window_closed(&mut self, page: &mut Page, id: u32) {
        self.web.window_closed(page, id);
    }

    /// Informa se esta aba possui `window.opener`.
    pub fn set_has_opener(&mut self, page: &mut Page, has_opener: bool) {
        self.web.set_has_opener(page, has_opener);
    }

    /// Entrega um `MessageEvent` vindo de outra aba.
    pub fn dispatch_post_message(
        &mut self,
        page: &mut Page,
        data: &str,
        origin: &str,
        source_is_opener: bool,
    ) {
        self.web
            .dispatch_post_message(page, data, origin, source_is_opener);
    }

    /// Aplica os arquivos selecionados no seletor nativo para `<input type="file">`.
    pub fn apply_picked_files(&mut self, page: &mut Page, id: u32, files: Vec<PickedFileData>) {
        self.web.apply_picked_files(page, id, files);
    }

    /// A parte do estado que é da carga do arquivo (ver
    /// [`WebRuntime::apply_media_file`]).
    pub fn apply_media_file(&mut self, id: u32, f: rush_ipc::MediaFileMsg) -> bool {
        self.web.apply_media_file(id, f)
    }

    /// Aplica o estado atualizado de um `<audio>`/`<video>` vindo do navegador.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_media_state(
        &mut self,
        page: &mut Page,
        id: u32,
        ready_state: u8,
        duration: f64,
        current_time: f64,
        paused: bool,
        ended: bool,
        error: bool,
    ) {
        self.web.apply_media_state(
            page,
            id,
            ready_state,
            duration,
            current_time,
            paused,
            ended,
            error,
        );
    }

    /// O navegador não deixou `play()` começar.
    pub fn refuse_play(&mut self, id: u32) {
        self.web.refuse_play(id);
    }

    /// O player parou (ou voltou) esperando chave da EME.
    pub fn apply_waiting_for_key(&mut self, id: u32, waiting: bool) {
        self.web.apply_waiting_for_key(id, waiting);
    }

    /// Resposta ou evento do CDM (EME) do processo do navegador.
    pub fn apply_cdm_reply(&mut self, reply: rush_ipc::CdmReply) {
        self.web.apply_cdm_reply(reply);
    }

    /// Pedidos de EME para o CDM do processo do navegador.
    pub fn take_cdm_requests(&mut self) -> Vec<rush_ipc::CdmRequest> {
        self.web.take_cdm_requests()
    }

    /// Dimensão dos quadros de um `<video>` (o primeiro quadro decodificado).
    pub fn set_video_size(&mut self, page: &mut Page, id: u32, w: u32, h: u32) {
        self.web.set_video_size(page, id, w, h);
    }

    /// Contadores do runtime (tarefas, timers, quadros, layouts síncronos).
    pub fn stats(&self) -> &rush_webapi::Stats {
        self.web.stats()
    }

    /// Há texto digitado que se perderia com a página.
    pub fn has_typed(&self) -> bool {
        self.web.has_typed()
    }

    /// Sem tarefas nem rede pendentes (para a captura sem janela).
    pub fn quiet(&self) -> bool {
        self.web.is_quiet() && self.web.network_pending() == 0
    }

    /// Um passo da roda no ponto (ver [`WebRuntime::wheel`]).
    pub fn wheel(
        &mut self,
        page: &mut Page,
        at: (f32, f32),
        delta: (f32, f32),
        mods: Modifiers,
        cancelable: bool,
    ) -> bool {
        self.web.wheel(page, at, delta, mods, cancelable)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn mouse_down(
        &mut self,
        page: &mut Page,
        x: f32,
        y: f32,
        button: Button,
        mods: Modifiers,
        viewport: (f32, f32),
        m: &dyn TextMeasurer,
    ) -> bool {
        self.boxes_for_click(page, viewport, m);
        self.web.mouse_down(page, x, y, button, mods)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn mouse_up(
        &mut self,
        page: &mut Page,
        x: f32,
        y: f32,
        button: Button,
        mods: Modifiers,
        viewport: (f32, f32),
        m: &dyn TextMeasurer,
    ) -> bool {
        self.boxes_for_click(page, viewport, m);
        self.web.mouse_up(page, x, y, button, mods)
    }

    /// O modo responsivo trocou a tela imitada.
    pub fn device_changed(&mut self, page: &mut Page) {
        self.web.device_changed(page);
    }

    /// A preferência por cores escuras mudou.
    pub fn scheme_changed(&mut self, page: &mut Page) {
        self.web.scheme_changed(page);
    }

    /// Gesto de toque (ver [`WebRuntime::touch`]).
    #[allow(clippy::too_many_arguments)]
    pub fn touch(
        &mut self,
        page: &mut Page,
        phase: rush_webapi::TouchPhase,
        x: f32,
        y: f32,
        mods: Modifiers,
        scrolling: bool,
        viewport: (f32, f32),
        m: &dyn TextMeasurer,
    ) -> bool {
        self.boxes_for_click(page, viewport, m);
        self.web.touch(page, phase, x, y, mods, scrolling)
    }

    pub fn set_tapping(&mut self, on: bool) {
        self.web.set_tapping(on);
    }

    /// Ponteiro sobre a página (só com as caixas em dia: nada de layout
    /// extra a cada movimento).
    pub fn mouse_move(&mut self, page: &mut Page, x: f32, y: f32) {
        if self.web.boxes_current(page) {
            self.web.mouse_move(page, x, y);
        }
    }

    /// O ponteiro saiu da página.
    pub fn mouse_leave(&mut self, page: &mut Page) {
        self.web.mouse_leave(page);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn key_event(
        &mut self,
        page: &mut Page,
        key: &str,
        code: &str,
        text: &str,
        down: bool,
        repeat: bool,
        mods: Modifiers,
    ) -> bool {
        self.web
            .key_with_text(page, key, code, text, down, repeat, mods)
    }

    pub fn text_input(&mut self, page: &mut Page, text: &str) {
        self.web.text_input(page, text);
    }

    pub fn paste(&mut self, page: &mut Page, text: &str) {
        self.web.paste(page, text);
    }

    /// Texto do IME (`commit`: o definitivo).
    pub fn compose(&mut self, page: &mut Page, text: &str, commit: bool) {
        self.web.compose(page, text, commit);
    }

    /// O campo em que se compõe, em px CSS da janela.
    pub fn compose_area(&self) -> Option<(f32, f32, f32, f32)> {
        self.web.compose_area()
    }

    pub fn has_text_focus(&self, page: &Page) -> bool {
        self.web.has_text_focus(page)
    }

    pub fn take_clipboard(&mut self) -> Option<String> {
        self.web.take_clipboard()
    }

    pub fn select_text(
        &mut self,
        page: &mut Page,
        text: String,
        at: Option<((rush_dom::NodeId, u32), (rush_dom::NodeId, u32))>,
    ) {
        self.web.select_text(page, text, at);
    }

    /// Ver [`WebRuntime::drag_armed`].
    pub fn drag_armed(&self) -> Option<bool> {
        self.web.drag_armed()
    }

    pub fn click_keeps_selection(&self) -> bool {
        self.web.click_keeps_selection()
    }

    /// Elemento pintado sob o ponteiro (alvo do próximo evento de mouse).
    pub fn aim(&mut self, target: Option<rush_dom::NodeId>) {
        self.aimed = target.is_some();
        self.web.aim(target);
    }

    /// Caixas em dia para achar o alvo do clique, se quem embute não o disse.
    fn boxes_for_click(&mut self, page: &mut Page, viewport: (f32, f32), m: &dyn TextMeasurer) {
        if !self.aimed && !self.web.boxes_current(page) {
            self.unseen |= self.web.is_dirty(page);
            let _ = self.web.layout(page, viewport.0, viewport.1, m);
            self.last_layout = Some(Instant::now());
        }
    }

    pub fn take_selection_cleared(&mut self) -> bool {
        self.web.take_selection_cleared()
    }

    /// `Live` aplicou as mudanças do DOM só remendando (sem layout): as
    /// caixas dadas por [`PageJs::sync_boxes`] continuam valendo.
    pub fn boxes_unchanged(&mut self, page: &Page, live: &Live) {
        let slid = live.slid().map(|(n, a, out)| (n, box_of(&a), out));
        if !self.web.boxes_unchanged(page, slid) {
            self.sync_boxes(page, live);
        }
    }

    /// Antes de rodar scripts: o que as animações mostram em `now` e os
    /// eventos delas.
    pub fn sync_animated(&mut self, live: Option<&mut Live>, now: f64) {
        self.anims.step(&mut self.web, live, now);
    }

    /// Depois: o que os scripts fizeram com elas.
    pub fn give_animated(&mut self, live: Option<&mut Live>, now: f64) {
        self.anims.give(&mut self.web, live, now);
    }

    /// Compartilha as caixas de `Live` com o runtime JS para evitar layouts duplicados.
    pub fn sync_boxes(&mut self, page: &Page, live: &Live) {
        self.unseen |= self.web.is_dirty(page);
        let boxes = live
            .anchors()
            .iter()
            .map(|(&id, a)| (id, box_of(a)))
            .collect();
        let size = (live.tree.scroll_width, live.tree.height);
        self.web.set_boxes(page, size, boxes, &live.tree.scrolls);
        self.web.set_stuck(live.stuck().clone());
        self.web.set_texts(page, &live.tree);
    }

    /// Onde está o `#fragmento` do endereço; `None` se ainda não existe.
    pub fn fragment_y(&mut self, page: &mut Page) -> Option<f32> {
        if !self.web.to_fragment(page) {
            return None;
        }
        let y = self.web.take_scroll_request().map(|(_, y)| y);
        Some(y.unwrap_or(self.scroll.1))
    }

    /// O motor refez o layout do zero: as caixas voltam para onde estavam.
    pub fn restore_box_scrolls(&mut self, live: &mut Live) {
        for (n, to) in self.web.restore_box_scrolls() {
            live.set_box_scroll(n, to);
        }
    }

    /// Roda o coletor do JS e limpa fontes de scripts em cache (chamado ao
    /// ir para segundo plano ou quando ocioso).
    pub fn gc(&mut self, page: &mut Page) {
        self.web.collect_garbage(page);
    }

    /// Relatório de memória do JS (captura sem janela).
    pub fn report(&mut self, page: &mut Page) -> String {
        memory_report(&mut self.web, page)
    }
}
