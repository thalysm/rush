//! Modo sem janela com o renderer isolado (ADR 0005): o mesmo caminho da
//! janela (processo de página com sandbox, rede pelo navegador, quadros em
//! memória compartilhada), dirigido por linha de comando.
//!
//! ```text
//! rush --shot <url> <saida.png> [largura] [altura] --isolated [--js] [--js-ms N]
//! rush --bench-scroll <url> [largura] [altura] [escala] --isolated
//! rush --selftest-crash <url>
//! rush --drive <url> <roteiro> [largura] [altura] --isolated [--js]
//! ```
//!
//! `--single-process` (ou `RUSH_SINGLE_PROCESS=1`) roda o mesmo renderer
//! numa thread, para comparar o custo do isolamento.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rush_ipc::{InputEvent, ToBrowser, ToRenderer, Viewport};

use crate::frames::{Effect, Env, Frames};
use crate::headless::{encode_png, split_flag, summary};
use crate::host::{self, Host, HostEvent, Isolation};
use crate::internal::AppLoader;

mod drive;
pub use drive::drive;

/// Um renderer dirigido sem janela.
struct Session {
    host: Host,
    rx: Receiver<(u64, HostEvent)>,
    /// Cópia do último quadro (px físicos), como a janela guarda.
    px: Vec<u32>,
    size: (u32, u32),
    frames: u64,
    /// Os `<iframe>` da página, como na aba.
    tree: Frames,
    iso: Isolation,
    loader: Arc<AppLoader>,
    sink: host::Sink,
    js: bool,
    /// Última captura de um quadro: processo, tamanho, pixels e relatório.
    captured: Option<(u64, u32, u32, Vec<u32>, String)>,
    /// Navegações da aba pedidas por um quadro (ou por formulário).
    top: Vec<String>,
    /// Resposta da página ao que foi solto nela, e o último ponteiro pedido.
    dropped: Option<rush_ipc::Verdict>,
    pointer: String,
    /// O que a página e os quadros deixaram para a janela.
    left: Vec<rush_ipc::Unhandled>,
}

impl Session {
    fn open(iso: Isolation, loader: Arc<AppLoader>, js: bool) -> Result<Session, String> {
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let sink: host::Sink = Arc::new(move |id, ev| {
            if let Ok(t) = tx.lock() {
                let _ = t.send((id, ev));
            }
        });
        crate::sw::init(loader.clone(), iso);
        let host = Host::spawn(iso, loader.clone(), sink.clone(), js)
            .map_err(|e| format!("não foi possível criar o renderer: {e}"))?;
        Ok(Session {
            host,
            rx,
            px: Vec::new(),
            size: (0, 0),
            frames: 0,
            tree: Frames::default(),
            iso,
            loader,
            sink,
            js,
            captured: None,
            top: Vec::new(),
            dropped: None,
            pointer: String::new(),
            left: Vec::new(),
        })
    }

    /// Num arrasto, o ponteiro não é o da página (como na janela).
    fn page_pointer(&mut self, c: &str) {
        if !self.tree.carrying() {
            self.pointer = c.into();
        }
    }

    /// Leva uma mensagem de quadros à árvore e aplica o que dá sem janela.
    fn with_frames(&mut self, f: impl FnOnce(&mut Frames, &Env, &Host) -> Vec<Effect>) {
        let (iso, loader, js) = (self.iso, self.loader.clone(), self.js);
        let spawn = move |sink: host::Sink, scripts: bool| {
            Host::spawn(iso, loader.clone(), sink, js && scripts).map_err(|e| e.to_string())
        };
        let env = Env {
            loader: &self.loader,
            sink: &self.sink,
            spawn: &spawn,
        };
        for e in f(&mut self.tree, &env, &self.host) {
            match e {
                Effect::Tab(ToBrowser::Unhandled(u)) => self.left.push(u),
                Effect::Pointer(c) => self.pointer = c.into(),
                Effect::Dropped(v) => self.dropped = Some(v),
                Effect::Tab(m) => {
                    note_ask(&m);
                    if let ToBrowser::Cursor(c) = &m {
                        self.page_pointer(c);
                    }
                }
                Effect::Ask(hid, m) => {
                    note_ask(&m);
                    if let Some(h) = self.tree.host(hid) {
                        answer(h, &m);
                    }
                }
                Effect::NavigateTop { url, post, .. } => {
                    let body = post.map(|p| String::from_utf8_lossy(&p.body).into_owned());
                    self.top.push(match body {
                        Some(b) => format!("{url} [{b}]"),
                        None => url,
                    });
                }
                _ => {}
            }
        }
    }

    /// Espera os quadros da página carregarem (até `limit`).
    fn settle_frames(&mut self, limit: Duration) {
        let end = Instant::now() + limit;
        while self.tree.busy() && Instant::now() < end {
            let _ = self.wait(Duration::from_millis(50), |_, _| None::<()>);
        }
    }

    /// Captura os quadros do documento `of` e os põe na imagem dele.
    fn capture_frames(&mut self, of: u32, px: &mut [u32], size: (u32, u32), report: &mut String) {
        for (id, hid, height) in self.tree.capture_plan(of) {
            let Some(h) = self.tree.host(hid) else {
                continue;
            };
            h.send(&ToRenderer::Capture {
                max_height: height,
                js_wait_ms: 0,
            });
            let end = Instant::now() + Duration::from_secs(20);
            self.captured = None;
            while self.captured.as_ref().map_or(true, |c| c.0 != hid) && Instant::now() < end {
                let _ = self.wait(Duration::from_millis(20), |_, _| None::<()>);
            }
            let Some((_, w, h, mut inner, text)) = self.captured.take() else {
                report.push_str(&format!("\n  quadro {id}: sem captura"));
                continue;
            };
            self.capture_frames(id, &mut inner, (w, h), report);
            self.tree.capture_blend(of, id, px, size, &inner, (w, h));
            report.push_str(&format!("\n— quadro {id} —\n{text}"));
        }
    }

    fn resize(&mut self, w: u32, h: u32, scale: f32) {
        let view = Viewport {
            width: w as f32 / scale,
            height: h as f32 / scale,
            scale,
        };
        self.px = vec![0; w as usize * h as usize];
        self.size = (w, h);
        self.host.show(view, (w, h));
        self.tree.set_scale(scale);
        self.tree.set_visible(true);
    }

    fn hide(&mut self) {
        self.host.hide();
        self.tree.set_visible(false);
    }

    /// Busca o documento no navegador e entrega ao renderer.
    /// `fresh`: sem usar o que está guardado, como no `Ctrl+F5`.
    fn navigate(&mut self, loader: &AppLoader, nav: u64, url: &str, fresh: bool) {
        // O mesmo caminho da janela (inclui o Service Worker da navegação).
        let (headers, res) = match host::fetch_document_or_download(loader, url, fresh, &mut |_| ())
        {
            Ok(n) => (n.headers, Ok(n.resource)),
            Err(e) => (Vec::new(), Err(e)),
        };
        let at = res.as_ref().map_or(url, |r| r.url.as_str()).to_string();
        self.tree.reset(&at, &headers);
        self.host.protect(&headers, String::new());
        self.host.set_fresh(fresh);
        if fresh {
            self.tree.load_fresh();
        }
        self.host.commit(nav, url, res);
    }

    /// Espera mensagens até `f` devolver algo. Quadros são copiados e
    /// confirmados no caminho; o fim do renderer vira erro.
    fn wait<T>(
        &mut self,
        timeout: Duration,
        mut f: impl FnMut(&mut Session, &ToBrowser) -> Option<T>,
    ) -> Result<T, String> {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let (_, ev) = match self.rx.recv_timeout(left) {
                Ok(e) => e,
                Err(RecvTimeoutError::Timeout) => return Err("tempo esgotado".into()),
                Err(RecvTimeoutError::Disconnected) => return Err("renderer sumiu".into()),
            };
            let m = match ev {
                HostEvent::Gone(reason) => return Err(reason),
                HostEvent::Msg(m) => m,
                HostEvent::VideoFrame { .. }
                | HostEvent::Audio
                | HostEvent::Hung(_)
                // Sem janela não há a quem perguntar: fica o 401.
                | HostEvent::Login(_)
                | HostEvent::Form { .. }
                | HostEvent::Fill { .. } => continue,
                HostEvent::Frame(hid, ev) => {
                    if let HostEvent::Msg(ToBrowser::Captured {
                        width,
                        height,
                        pixels,
                        report,
                    }) = *ev
                    {
                        self.captured = Some((hid, width, height, pixels, report));
                    } else {
                        self.with_frames(|f, env, root| f.on_frame(env, root, hid, *ev));
                    }
                    continue;
                }
                HostEvent::FrameDoc(d) => {
                    self.with_frames(|f, env, root| f.on_fetched(env, root, *d));
                    continue;
                }
            };
            // Sem janela: serviços da janela respondem com erro honesto; as
            // permissões seguem a política padrão (sem pedido visual).
            answer(&self.host, &m);
            match &m {
                ToBrowser::Committed { .. } => self.tree.root_committed(),
                ToBrowser::Loaded { .. } => self.host.set_fresh(false),
                ToBrowser::Unhandled(u) => self.left.push(*u),
                ToBrowser::Url(u) | ToBrowser::HistoryPush(u) => {
                    self.tree.root_url(&self.host, u);
                }
                // Sem abas, o histórico é só o do documento.
                ToBrowser::HistoryGo(delta) => {
                    self.host.send(&ToRenderer::HistoryGo {
                        delta: *delta,
                        url: String::new(),
                        scroll: 0.0,
                    });
                }
                ToBrowser::Frames(m) => {
                    let m = m.clone();
                    self.with_frames(|f, env, root| f.on_root(env, root, m));
                }
                ToBrowser::Cursor(c) => self.page_pointer(c),
                ToBrowser::Drag(m) => {
                    let m = m.clone();
                    self.with_frames(|f, _, root| f.on_root_drag(root, m));
                }
                _ => {}
            }
            if let ToBrowser::Frame(fr) = &m {
                let (w, h) = self.size;
                if self.host.take_frame(fr, &mut self.px, w, h) {
                    self.frames += 1;
                }
            }
            if let Some(v) = f(self, &m) {
                return Ok(v);
            }
        }
    }
}

thread_local! {
    /// Diálogos num roteiro (`drive.rs`); fora dele, `None`.
    static DIALOGS: std::cell::RefCell<Option<Dialogs>> = const { std::cell::RefCell::new(None) };
}

/// Como responder aos diálogos da página, e o que já apareceu.
#[derive(Default)]
struct Dialogs {
    /// Texto com que se aceita; `None`: cancelar.
    accept: Option<String>,
    seen: Vec<String>,
}

/// Num roteiro, o que a janela mostraria: o menu do botão direito, ou o cartão de
/// um link de outro programa.
fn note_ask(m: &ToBrowser) {
    let line = match m {
        ToBrowser::Menu(a) => format!(
            "menu em {} {}: link {:?}, imagem {}, seleção {:?}, campo {}\n",
            a.x,
            a.y,
            a.link,
            a.image.is_some(),
            a.selection,
            a.edit.is_some_and(|e| e.write)
        ),
        ToBrowser::Open { url, .. } if crate::external::parse(url).is_some() => {
            format!("link de fora: {url}\n")
        }
        ToBrowser::KeyFree(_) => "tecla livre\n".into(),
        ToBrowser::Cursor(c) => format!("cursor {c}\n"),
        ToBrowser::Hint(t) => format!("dica [{}]\n", t.as_deref().unwrap_or("")),
        _ => return,
    };
    DIALOGS.with(|d| {
        if let Some(d) = d.borrow_mut().as_mut() {
            d.seen.push(line);
        }
    });
}

/// Sem ninguém para ler, um diálogo não segura a página: responde na hora.
fn answer_dialog(h: &Host, a: &rush_ipc::DialogAsk) {
    let line = format!("{:?} {:?}", a.kind, a.text);
    let reply = DIALOGS.with(|d| match d.borrow_mut().as_mut() {
        Some(d) => {
            let reply = d.accept.clone();
            let how = if reply.is_some() {
                "aceito"
            } else {
                "cancelado"
            };
            d.seen.push(format!("diálogo: {line} {how}\n"));
            reply
        }
        None => {
            eprintln!("rush: diálogo sem janela: {line}");
            None
        }
    });
    h.answer_dialog(a.id, reply);
}

/// Serviços da janela, sem janela: erro honesto; as permissões seguem a
/// política padrão.
fn answer(h: &Host, m: &ToBrowser) {
    match m {
        ToBrowser::Platform { id, .. } => {
            h.send(&ToRenderer::PlatformReply {
                id: *id,
                result: Err("NotSupportedError: indisponível sem janela".into()),
            });
        }
        ToBrowser::Dialog(a) => answer_dialog(h, a),
        ToBrowser::RequestPermission {
            id,
            kind,
            prompt,
            gesture,
        } => {
            let (id, send) = (*id, h.sender());
            let origin = crate::platform::client(h.id).map_or_else(|| "null".into(), |c| c.origin);
            crate::platform::decide(
                crate::platform::PermissionRequest {
                    client: h.id,
                    origin,
                    kind: *kind,
                    prompt: *prompt,
                    gesture: *gesture,
                    visible: true,
                },
                Box::new(move |state| {
                    send(&ToRenderer::PermissionResult { id, state });
                }),
            );
        }
        _ => {}
    }
}

fn mb(b: u64) -> f64 {
    b as f64 / 1048576.0
}

/// Memória do navegador e do renderer, para os relatórios.
fn memory_line(s: &Session) -> String {
    let me = rush_sys::self_memory();
    let child = s.host.memory();
    let mut out = String::from("\n  memória:");
    if let Some(m) = me {
        out.push_str(&format!(
            " navegador {:.1} MB (privada {:.1})",
            mb(m.working_set),
            mb(m.private)
        ));
    }
    match child {
        Some(m) => out.push_str(&format!(
            " · renderer (pid {}) {:.1} MB (pico {:.1}, privada {:.1})",
            s.host.pid().unwrap_or(0),
            mb(m.working_set),
            mb(m.peak_working_set),
            mb(m.private)
        )),
        None => out.push_str(" · renderer na mesma thread/processo"),
    }
    out.push_str(&s.tree.report());
    out
}

fn args_iso(args: &mut Vec<String>) -> Isolation {
    let single = take_flag(args, "--single-process");
    take_flag(args, "--isolated");
    Isolation::from_env(single)
}

pub fn take_flag(args: &mut Vec<String>, name: &str) -> bool {
    let n = args.len();
    args.retain(|a| a != name);
    args.len() != n
}

/// `--shot ... --isolated`: a captura feita pelo processo de página.
pub fn shot(args: &[String]) -> Result<String, String> {
    let mut args = args.to_vec();
    let iso = args_iso(&mut args);
    let explicit_ms = args.iter().any(|a| a == "--js-ms");
    let js = crate::js::ShotOptions::take(&mut args);
    let (args, _) = split_flag(&args, "--at-ms");
    // `--idle-ms N`: mede a CPU do renderer parado por N ms (em primeiro e
    // em segundo plano) depois que a página assenta.
    let (args, idle_ms) = split_flag(&args, "--idle-ms");
    let idle_ms: u64 = idle_ms.and_then(|v| v.parse().ok()).unwrap_or(0);
    let url = args
        .first()
        .ok_or("uso: rush --shot <url> <saida.png> [largura] [altura] --isolated [--js]")?;
    let url = rush_core::resolve_input(url);
    let out = args.get(1).ok_or("falta o arquivo de saída")?;
    let w: u32 = args.get(2).and_then(|v| v.parse().ok()).unwrap_or(1280);
    let vh: u32 = args.get(3).and_then(|v| v.parse().ok()).unwrap_or(800);
    let js_on = js.on || crate::js::env_choice().unwrap_or(false);

    let t0 = Instant::now();
    let loader = Arc::new(AppLoader::shared());
    crate::adblock::apply(&crate::settings::store().get(), &loader);
    let mut s = Session::open(iso, loader.clone(), js_on)?;
    let spawn_ms = s.host.spawn_ms;
    s.resize(w, vh, 1.0);
    // A busca do documento (no navegador) corre em paralelo com a
    // inicialização do processo.
    s.navigate(&loader, 1, &url, false);
    let doc_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let mut first_frame = None;
    let mut committed = None;
    s.wait(Duration::from_secs(60), |s, m| {
        match m {
            ToBrowser::Committed { .. } => committed = Some(t0.elapsed()),
            ToBrowser::Frame(_) if first_frame.is_none() && s.frames > 0 => {
                first_frame = Some(t0.elapsed())
            }
            ToBrowser::Loaded { .. } => return Some(()),
            _ => {}
        }
        None
    })?;
    if first_frame.is_none() {
        // O quadro sai logo depois do `Loaded`.
        let _ = s.wait(Duration::from_secs(5), |s, _| {
            (s.frames > 0).then(|| first_frame = Some(t0.elapsed()))
        });
    }
    // Memória com a página assentada (a captura em si aloca a página
    // inteira e infla o número). Páginas com timers eternos nunca ficam
    // quietas: sem `--js-ms`, o JS tem 3 s.
    let settle = if js_on { 3000 } else { 500 };
    let _ = s.wait(Duration::from_millis(settle), |_, _| None::<()>);
    s.settle_frames(Duration::from_secs(15));
    let settled = memory_line(&s);
    let idle_fg = (idle_ms > 0).then(|| idle_cpu(&mut s, idle_ms));
    // Aba em segundo plano: o renderer solta layout, raster e camadas.
    s.hide();
    let _ = s.wait(Duration::from_millis(1500), |_, _| None::<()>);
    let hidden = memory_line(&s);
    let idle_bg = (idle_ms > 0).then(|| idle_cpu(&mut s, idle_ms));
    let idle = match (idle_fg, idle_bg) {
        (Some(f), Some(b)) => {
            format!("\n  CPU parada: em primeiro plano {f} · em segundo plano {b}")
        }
        _ => String::new(),
    };
    // De volta à frente antes da captura: em segundo plano as imagens
    // decodificadas foram soltas; o renderer as decodifica de novo.
    s.resize(w, vh, 1.0);
    let _ = s.wait(Duration::from_millis(1500), |_, _| None::<()>);
    s.settle_frames(Duration::from_secs(10));
    let js_wait = if explicit_ms { js.budget_ms } else { 0 };
    s.host.send(&ToRenderer::Capture {
        max_height: 6000,
        js_wait_ms: if js_on {
            js_wait.min(u32::MAX as u64) as u32
        } else {
            0
        },
    });
    let (cw, ch, mut px, mut report): (u32, u32, Vec<u32>, String) =
        s.wait(Duration::from_secs(120), |_, m| match m {
            ToBrowser::Captured {
                width,
                height,
                pixels,
                report,
            } => Some((*width, *height, pixels.clone(), report.clone())),
            _ => None,
        })?;
    s.capture_frames(rush_ipc::frames::ROOT_FRAME, &mut px, (cw, ch), &mut report);
    let total_ms = t0.elapsed().as_secs_f64() * 1000.0;
    std::fs::write(out, encode_png(&px, cw, ch)).map_err(|e| format!("{out}: {e}"))?;
    let ms = |d: Option<Duration>| {
        d.map_or("—".to_string(), |d| {
            format!("{:.0} ms", d.as_secs_f64() * 1000.0)
        })
    };
    Ok(format!(
        "{url} (isolado)\n  renderer: {} · criar: {spawn_ms:.1} ms · documento (navegador): {doc_ms:.0} ms · \
         Committed: {} · primeiro quadro: {} · captura: {total_ms:.0} ms · JS: {}\n{report}\n  \
         assentada ({settle} ms depois da carga):{}\n  em segundo plano:{}\n  depois da captura:{}{idle}\n  → {out} ({cw}×{ch})",
        s.host.sandbox,
        ms(committed),
        ms(first_frame),
        if js_on { "ligado" } else { "desligado" },
        settled.trim_start_matches("\n  memória:"),
        hidden.trim_start_matches("\n  memória:"),
        memory_line(&s).trim_start_matches("\n  memória:"),
    ))
}

/// CPU gasta pelo renderer em `ms` ms sem entrada nenhuma, e quantos
/// quadros ele mandou nesse tempo.
fn idle_cpu(s: &mut Session, ms: u64) -> String {
    let cpu0 = s.host.cpu_time();
    let frames0 = s.frames;
    let t = Instant::now();
    let _ = s.wait(Duration::from_millis(ms), |_, _| None::<()>);
    let wall = t.elapsed().as_secs_f64() * 1000.0;
    match (cpu0, s.host.cpu_time()) {
        (Some(a), Some(b)) => {
            let used = (b - a).as_secs_f64() * 1000.0;
            format!(
                "{used:.0} ms de CPU em {wall:.0} ms ({:.2}%) · {} quadros",
                100.0 * used / wall,
                s.frames - frames0
            )
        }
        _ => "sem medida".into(),
    }
}

/// `--bench-scroll ... --isolated`: rolagem pelo caminho da janela. Um
/// "dente" de roda (100 px, animado) a cada 50 ms; mede o tempo entre
/// quadros, o custo de cada quadro no renderer e entrada → quadro (até o
/// quadro estar copiado no navegador).
pub fn bench_scroll(args: &[String]) -> Result<String, String> {
    let mut args = args.to_vec();
    let iso = args_iso(&mut args);
    let url = args
        .first()
        .ok_or("uso: rush --bench-scroll <url> [largura] [altura] [escala] --isolated")?;
    let url = rush_core::resolve_input(url);
    let w: f32 = args.get(1).and_then(|v| v.parse().ok()).unwrap_or(1280.0);
    let vh: f32 = args.get(2).and_then(|v| v.parse().ok()).unwrap_or(900.0);
    let scale: f32 = args.get(3).and_then(|v| v.parse().ok()).unwrap_or(1.0);
    let js = crate::js::enabled(iso.isolated());

    let loader = Arc::new(AppLoader::shared());
    crate::adblock::apply(&crate::settings::store().get(), &loader);
    let mut s = Session::open(iso, loader.clone(), js)?;
    let (pw, ph) = ((w * scale).round() as u32, (vh * scale).round() as u32);
    s.resize(pw, ph, scale);
    s.navigate(&loader, 1, &url, false);
    s.wait(Duration::from_secs(60), |_, m| {
        matches!(m, ToBrowser::Loaded { .. }).then_some(())
    })?;
    // Página assentada: espera os quadros pararem.
    let _ = s.wait(Duration::from_millis(1500), |_, _| None::<()>);

    // Entrada isolada: uma tecla de rolagem direta, quadro a quadro.
    let mut latency = Vec::new();
    let mut seq = 0u64;
    for i in 0..40 {
        seq += 1;
        let dy = if i % 2 == 0 { 60.0 } else { -60.0 };
        let t = Instant::now();
        s.host.send(&ToRenderer::Input {
            seq,
            event: InputEvent::Wheel(rush_ipc::Wheel::silent(dy)),
        });
        let r = s.wait(Duration::from_secs(5), |_, m| match m {
            ToBrowser::Frame(f) if f.input >= seq => Some(()),
            _ => None,
        });
        if r.is_ok() {
            latency.push(t.elapsed().as_secs_f64() * 1000.0);
        }
    }

    // Rolagem suave contínua até o fim da página.
    let mut gaps = Vec::new();
    let mut paint = Vec::new();
    let mut page_h = 0.0f32;
    let mut last_y = -1.0f32;
    let mut last_frame: Option<Instant> = None;
    let mut next_wheel = Instant::now();
    let start = Instant::now();
    let mut stalled = Instant::now();
    loop {
        if Instant::now() >= next_wheel {
            seq += 1;
            s.host.send(&ToRenderer::Input {
                seq,
                event: InputEvent::Wheel(rush_ipc::Wheel {
                    dy: 100.0,
                    smooth: true,
                    ..Default::default()
                }),
            });
            next_wheel += Duration::from_millis(50);
        }
        let wait = next_wheel.saturating_duration_since(Instant::now());
        let got = s.wait(wait.max(Duration::from_millis(1)), |_, m| match m {
            ToBrowser::Frame(f) => Some((f.paint_us, f.scroll_y, f.page_height)),
            _ => None,
        });
        match got {
            Ok((us, y, h)) => {
                let now = Instant::now();
                if let Some(prev) = last_frame {
                    gaps.push((now - prev).as_secs_f64() * 1000.0);
                }
                last_frame = Some(now);
                paint.push(us as f64 / 1000.0);
                page_h = h;
                if y != last_y {
                    stalled = now;
                }
                last_y = y;
            }
            Err(e) if e != "tempo esgotado" => return Err(e),
            Err(_) => {}
        }
        let at_end = page_h > 0.0 && last_y >= page_h - vh - 1.0;
        if at_end
            || stalled.elapsed() > Duration::from_secs(2)
            || start.elapsed() > Duration::from_secs(30)
        {
            break;
        }
    }
    let secs = start.elapsed().as_secs_f64();
    Ok(format!(
        "{url} (rolagem, {})\n  viewport {w}×{vh} × {scale} · altura {page_h:.0}px · JS {}\n  \
         entrada → quadro copiado no navegador: {}\n  \
         rolagem suave até {last_y:.0}px em {secs:.1} s · {:.1} quadros/s\n  \
         intervalo entre quadros: {}\n  \
         custo do quadro no renderer: {}{}",
        s.host.sandbox,
        if js { "ligado" } else { "desligado" },
        summary(&latency),
        gaps.len() as f64 / secs,
        summary(&gaps),
        summary(&paint),
        memory_line(&s),
    ))
}

/// `--selftest-crash <url>`: derruba um renderer (`about:crash`) e trava
/// outro (`about:hang`, com `RUSH_HANG_MS`), confere que o navegador
/// percebe e que um renderer novo carrega `url` em seguida.
pub fn selftest_crash(args: &[String]) -> Result<String, String> {
    let mut args = args.to_vec();
    let iso = args_iso(&mut args);
    let url = rush_core::resolve_input(args.first().map_or("about:home", String::as_str));
    let loader = Arc::new(AppLoader::shared());
    let mut out = String::new();

    let mut s = Session::open(iso, loader.clone(), false)?;
    s.resize(640, 480, 1.0);
    let t = Instant::now();
    s.navigate(&loader, 1, "about:crash", false);
    let reason = match s.wait(Duration::from_secs(10), |_, _| None::<()>) {
        Err(e) if e != "tempo esgotado" => e,
        _ => return Err("o renderer não caiu com about:crash".into()),
    };
    out.push_str(&format!(
        "queda: \"{reason}\" percebida em {:.0} ms\n",
        t.elapsed().as_secs_f64() * 1000.0
    ));
    // O navegador segue: renderer novo, como a aba faz no "Recarregar".
    drop(s);

    let mut s = Session::open(iso, loader.clone(), false)?;
    s.resize(640, 480, 1.0);
    let t = Instant::now();
    s.navigate(&loader, 2, "about:hang", false);
    let limit = std::env::var("RUSH_HANG_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(10_000u64);
    let reason = match s.wait(Duration::from_millis(limit + 5000), |_, _| None::<()>) {
        Err(e) if e != "tempo esgotado" => e,
        _ => return Err("o travamento não foi percebido".into()),
    };
    out.push_str(&format!(
        "travamento: \"{reason}\" percebido em {:.0} ms (prazo {limit} ms)\n",
        t.elapsed().as_secs_f64() * 1000.0
    ));
    drop(s);

    let mut s = Session::open(iso, loader.clone(), false)?;
    s.resize(640, 480, 1.0);
    s.navigate(&loader, 3, &url, false);
    let title = s.wait(Duration::from_secs(60), |_, m| match m {
        ToBrowser::Committed { title, .. } => Some(title.clone()),
        _ => None,
    })?;
    s.wait(Duration::from_secs(30), |s, _| (s.frames > 0).then_some(()))?;
    out.push_str(&format!(
        "recuperado: renderer novo carregou {url} (título \"{title}\", {} quadro(s))",
        s.frames
    ));
    Ok(out)
}
