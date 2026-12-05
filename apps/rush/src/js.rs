//! JavaScript das páginas (ADR 0011), ligado só por pedido:
//!
//! - modo sem janela: `rush --shot <url> <saida.png> [w] [h] --js [--js-ms N]`;
//! - janela: variável de ambiente `RUSH_JS=1`.
//!
//! Ficar desligado por padrão é deliberado: rodar código de sites exige o
//! isolamento por processo do ADR 0005 antes.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rush_core::TabId;
use rush_engine::{Page, TextMeasurer};
use rush_webapi::{Button, Modifiers, NavRequest, Options, WebRuntime};
use winit::event_loop::EventLoopProxy;

use crate::app::UserEvent;

/// JS ligado na janela (`RUSH_JS=1`).
pub fn enabled() -> bool {
    std::env::var("RUSH_JS").is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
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

/// Roda o JS da página até sossegar (rede parada, sem tarefas, timers só
/// além do tempo de espera) ou estourar o teto. Devolve o relatório.
pub fn run_for_shot(
    page: &mut Page,
    w: f32,
    h: f32,
    m: &dyn TextMeasurer,
    opts: &ShotOptions,
) -> String {
    let loader = Arc::new(crate::internal::AppLoader::shared());
    let t0 = Instant::now();
    let deadline = t0 + Duration::from_millis(opts.budget_ms);
    let mut web = WebRuntime::new(
        page,
        loader,
        Options {
            viewport: (w, h),
            log: Some(Box::new(|m| eprintln!("{m}"))),
            ..Options::default()
        },
    );
    let mut skipped = 0.0;
    let mut layouts = 0u32;
    let mut layout_ms = 0.0;
    // Relógio da página no último layout: com animação contínua (quadros
    // mexendo no DOM a cada 16 ms), o layout sai no máximo a cada 250 ms do
    // relógio da página, como um quadro "pintado" de vez em quando.
    let mut last_layout = f64::NEG_INFINITY;
    let mut navs: Vec<String> = Vec::new();
    loop {
        web.run_tasks(page, Duration::from_millis(250));
        web.run_timers(page);
        web.run_animation_frame(page);
        for n in web.take_nav_requests() {
            navs.push(match n {
                NavRequest::Load { url, .. } => url,
                NavRequest::Reload => "(reload)".into(),
            });
        }
        let quiet = web.is_quiet();
        // Layout quando o documento mudou: dá geometria aos scripts e roda
        // os observadores de interseção (conteúdo preguiçoso).
        let due = web.now() - last_layout >= 250.0;
        if web.is_dirty(page) && (due || (quiet && !web.wants_frame())) {
            let t = Instant::now();
            let _ = web.layout(page, w, h, m);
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
    let heap_before = web.memory(page).js_heap;
    // Memória viva (depois de uma coleta), não o lixo acumulado.
    web.collect_garbage(page);
    let mem = web.memory(page);
    let mut out = format!(
        "  js: {} scripts em {:.0} ms (total {:.0} ms, {} layouts em {:.0} ms) · tarefas: {} · timers: {} · quadros: {} · fetches: {} · tempo pulado: {:.0} ms\n  \
         js memória: heap {:.1} MB (antes da coleta {:.1} MB; {} objetos, {} strings, {} ambientes, {} formas) · DOM {} nós ({:.1} MB) · wrappers {} · scripts em cache {:.1} MB · console: {} linhas · erros: {}",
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
    for n in navs {
        out.push_str(&format!("\n  navegação pedida pelo JS (ignorada): {n}"));
    }
    out
}

// ------------------------------------------------------------- janela

/// O que o JS de uma aba pede à janela depois de rodar.
#[derive(Default)]
pub struct Pumped {
    /// O documento mudou: refazer o layout.
    pub dirty: bool,
    /// Navegação pedida (`location.href = ...`).
    pub navigate: Option<String>,
    pub reload: bool,
    /// URL nova sem navegação (`history.pushState`).
    pub url: Option<String>,
    /// Rolagem pedida (`scrollTo`), px CSS do documento.
    pub scroll_y: Option<f32>,
    /// `document.title` mudou.
    pub title: Option<String>,
}

struct TabJs {
    web: WebRuntime,
    title: String,
    scroll_y: f32,
    last_layout: Option<Instant>,
}

/// Os `WebRuntime` das abas com JS (`RUSH_JS=1`), na thread da interface.
pub struct Pages {
    on: bool,
    tabs: HashMap<TabId, TabJs>,
    proxy: Arc<Mutex<EventLoopProxy<UserEvent>>>,
}

impl Pages {
    pub fn new(proxy: EventLoopProxy<UserEvent>) -> Pages {
        Pages {
            on: enabled(),
            tabs: HashMap::new(),
            proxy: Arc::new(Mutex::new(proxy)),
        }
    }

    /// Página nova na aba: começa a rodar os scripts dela (se o JS está
    /// ligado). Substitui o runtime da página anterior.
    pub fn attach(&mut self, tab: TabId, page: &mut Page, viewport: (f32, f32)) {
        self.tabs.remove(&tab);
        if !self.on || page.url.starts_with("rush:") {
            return;
        }
        let loader = Arc::new(crate::internal::AppLoader::shared());
        let mut web = WebRuntime::new(
            page,
            loader,
            Options {
                viewport,
                log: Some(Box::new(|m| eprintln!("{m}"))),
                ..Options::default()
            },
        );
        let proxy = self.proxy.clone();
        web.set_waker(Arc::new(move || {
            if let Ok(p) = proxy.lock() {
                let _ = p.send_event(UserEvent::Js);
            }
        }));
        self.tabs.insert(
            tab,
            TabJs {
                web,
                title: page.title.clone(),
                scroll_y: 0.0,
                last_layout: None,
            },
        );
    }

    /// Esquece abas que não existem mais.
    pub fn retain(&mut self, alive: impl Fn(TabId) -> bool) {
        self.tabs.retain(|id, _| alive(*id));
    }

    /// Roda tarefas, timers e o quadro de animação da aba (até ~8 ms de
    /// tarefas, para a janela seguir respondendo).
    pub fn pump(
        &mut self,
        tab: TabId,
        page: &mut Page,
        viewport: (f32, f32),
        scroll_y: f32,
        m: &dyn TextMeasurer,
    ) -> Pumped {
        let mut out = Pumped::default();
        let Some(t) = self.tabs.get_mut(&tab) else {
            return out;
        };
        let web = &mut t.web;
        web.resize(page, viewport.0, viewport.1);
        if (scroll_y - t.scroll_y).abs() > 0.5 {
            t.scroll_y = scroll_y;
            web.scrolled(page, 0.0, scroll_y);
        }
        web.run_tasks(page, Duration::from_millis(8));
        web.run_timers(page);
        web.run_animation_frame(page);
        for n in web.take_nav_requests() {
            match n {
                NavRequest::Load { url, .. } => out.navigate = Some(url),
                NavRequest::Reload => out.reload = true,
            }
        }
        out.url = web.take_url_change();
        if let Some((_, y)) = web.take_scroll_request() {
            t.scroll_y = y;
            out.scroll_y = Some(y);
        }
        if web.is_dirty(page) {
            out.dirty = true;
            // Geometria para os scripts (e observadores de interseção), no
            // máximo a cada 100 ms enquanto a página muda.
            let due = t
                .last_layout
                .map_or(true, |l| l.elapsed() > Duration::from_millis(100));
            if web.geometry_used() && due {
                let _ = web.layout(page, viewport.0, viewport.1, m);
                t.last_layout = Some(Instant::now());
            } else {
                web.mark_rendered(page);
            }
        }
        let title = page.doc.title().unwrap_or_default();
        if !title.is_empty() && title != t.title {
            t.title = title.clone();
            out.title = Some(title);
        }
        out
    }

    /// Quando a aba precisa rodar de novo (timers, quadro de animação).
    pub fn next_wake(&self, tab: TabId) -> Option<Instant> {
        let t = self.tabs.get(&tab)?;
        let at = t.web.next_wake_time()?;
        let wait = (at - t.web.now()).max(0.0);
        Some(Instant::now() + Duration::from_secs_f64(wait / 1000.0))
    }

    /// Clique na página (px CSS da janela da página): eventos do DOM antes
    /// do padrão. Devolve `false` se o JS cancelou (não seguir o link).
    #[allow(clippy::too_many_arguments)]
    pub fn click(
        &mut self,
        tab: TabId,
        page: &mut Page,
        x: f32,
        y: f32,
        middle: bool,
        mods: Modifiers,
        viewport: (f32, f32),
        m: &dyn TextMeasurer,
    ) -> bool {
        let Some(t) = self.tabs.get_mut(&tab) else {
            return true;
        };
        if !t.web.boxes_current(page) {
            let _ = t.web.layout(page, viewport.0, viewport.1, m);
            t.last_layout = Some(Instant::now());
        }
        let b = if middle { Button::Middle } else { Button::Left };
        t.web.click(page, x, y, b, mods)
    }

    /// Ponteiro sobre a página (só com as caixas em dia: nada de layout
    /// extra a cada movimento).
    pub fn mouse_move(&mut self, tab: TabId, page: &mut Page, x: f32, y: f32) {
        if let Some(t) = self.tabs.get_mut(&tab) {
            if t.web.boxes_current(page) {
                t.web.mouse_move(page, x, y);
            }
        }
    }

    /// Tecla para a página. Devolve `false` se o JS cancelou o padrão.
    pub fn key(&mut self, tab: TabId, page: &mut Page, key: &str, mods: Modifiers) -> bool {
        match self.tabs.get_mut(&tab) {
            Some(t) => {
                let ok = t.web.key(page, key, "", true, mods);
                t.web.key(page, key, "", false, mods);
                ok
            }
            None => true,
        }
    }
}

/// Modificadores do winit para os eventos do DOM.
pub fn mods(m: winit::keyboard::ModifiersState) -> Modifiers {
    Modifiers {
        ctrl: m.control_key(),
        shift: m.shift_key(),
        alt: m.alt_key(),
        meta: m.super_key(),
    }
}

/// `KeyboardEvent.key` de uma tecla do winit.
pub fn key_name(k: &winit::keyboard::Key) -> Option<String> {
    use winit::keyboard::{Key, NamedKey};
    let named = match k {
        Key::Character(c) => return Some(c.to_string()),
        Key::Named(n) => n,
        _ => return None,
    };
    Some(
        match named {
            NamedKey::Enter => "Enter",
            NamedKey::Tab => "Tab",
            NamedKey::Space => " ",
            NamedKey::Backspace => "Backspace",
            NamedKey::Delete => "Delete",
            NamedKey::Escape => "Escape",
            NamedKey::ArrowDown => "ArrowDown",
            NamedKey::ArrowUp => "ArrowUp",
            NamedKey::ArrowLeft => "ArrowLeft",
            NamedKey::ArrowRight => "ArrowRight",
            NamedKey::Home => "Home",
            NamedKey::End => "End",
            NamedKey::PageUp => "PageUp",
            NamedKey::PageDown => "PageDown",
            _ => return None,
        }
        .to_string(),
    )
}
