//! Impressão no navegador: a pré-visualização `about:print` num modal sobre
//! a aba, salvar como PDF e imprimir nas impressoras do sistema.
//!
//! Módulo filho de `app.rs` (vê os campos do `App`). O modal é uma página
//! interna privilegiada com processo próprio (um segundo [`Host`]): os
//! quadros dele são compostos sobre o cartão escurecido e, enquanto aberto,
//! a entrada da página vai para ele. O documento a imprimir continua no
//! renderer da aba: a pré-visualização pede paginação, miniaturas, o PDF e
//! as páginas rasterizadas por [`ToRenderer::Print`] e recebe
//! [`ToBrowser::Printed`](rush_ipc::ToBrowser::Printed).
//!
//! Impressora física: uma thread por trabalho abre o documento GDI
//! (`rush_sys::print`), recebe as páginas rasterizadas na resolução da
//! impressora, avisa o progresso e aceita cancelamento.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc;

use rush_core::TabId;
use rush_gfx::{Color, Rect};
use rush_ipc::{InputEvent, PrintJob, PrintOut, ToBrowser, ToRenderer, Viewport};
use rush_paint::Canvas;
use rush_sys::print::{PrintJob as PrinterJob, Printer};

use super::{App, UserEvent};
use crate::host::{Host, HostEvent};
use crate::json::Json;
use crate::privileged::{self, Request};

/// Endereço da pré-visualização.
pub const PRINT_URL: &str = "about:print";

/// Resolução usada na impressora (o raster cresce com o quadrado).
const PRINT_DPI: u32 = 300;

/// Respostas de threads (diálogo, impressoras, trabalho) para a janela.
pub enum PrintEvent {
    /// Impressoras instaladas, para `print.info`.
    Printers { req: f64, list: Vec<Printer> },
    /// Arquivo escolhido no "Salvar como" (`None`: cancelado).
    SavePath {
        req: f64,
        path: Option<PathBuf>,
        options: String,
        pages: String,
    },
    /// Trabalho aberto na impressora (pontos por polegada) ou recusado.
    Started(Result<u32, String>),
    /// Páginas já entregues ao spooler.
    Progress(usize),
    /// Fim do trabalho.
    Finished(Result<(), String>),
}

/// Ordem para a thread da impressora.
enum Cmd {
    Page(u32, u32, Vec<u32>),
    Finish,
    Cancel,
}

/// O que fazer com a resposta de um pedido ao renderer da aba.
enum Pending {
    Layout(f64),
    Thumb(f64),
    Pdf {
        req: f64,
        path: PathBuf,
    },
    /// Paginação antes de imprimir (decide as páginas e o papel).
    RunLayout,
    Raster,
}

/// Impressão física em andamento.
struct Run {
    req: f64,
    printer: String,
    copies: u16,
    options: String,
    range: String,
    tx: Option<mpsc::Sender<Cmd>>,
    pages: Vec<usize>,
    /// Próxima página a pedir ao renderer.
    next: usize,
    dpi: u32,
}

/// A pré-visualização aberta.
pub(super) struct Preview {
    /// Aba impressa.
    pub src: TabId,
    host: Host,
    px: Vec<u32>,
    size: (u32, u32),
    view: Viewport,
    /// Já chegou um quadro (antes disso, só o fundo do modal).
    ready: bool,
    title: String,
    pending: HashMap<u32, Pending>,
    seq: u32,
    run: Option<Run>,
}

impl App {
    /// Retângulo do modal (px lógicos) dentro do cartão `card`.
    fn print_rect_in(card: Rect) -> Rect {
        let w = (card.w - 48.0).clamp(200.0, 1180.0).min(card.w);
        let h = (card.h - 40.0).clamp(200.0, 860.0).min(card.h);
        Rect::new(
            (card.x + (card.w - w) / 2.0).round(),
            (card.y + (card.h - h) / 2.0).round(),
            w.round(),
            h.round(),
        )
    }

    /// Viewport e tamanho físico do modal.
    fn print_view(&self) -> (Viewport, (u32, u32)) {
        let r = Self::print_rect_in(self.geom().card);
        let s = self.scale;
        let (w, h) = ((r.w * s).round().max(1.0), (r.h * s).round().max(1.0));
        (
            Viewport {
                width: w / s,
                height: h / s,
                scale: s,
            },
            (w as u32, h as u32),
        )
    }

    /// A pré-visualização da aba ativa está na tela?
    pub(super) fn print_shown(&self) -> bool {
        !self.tabs.is_empty()
            && self
                .print
                .as_ref()
                .is_some_and(|p| p.src == self.tabs.active().id)
    }

    /// `Ctrl+P` ou `window.print()`: abre a pré-visualização da aba ativa.
    pub(super) fn open_print(&mut self) {
        if self.tabs.is_empty() || self.print.is_some() {
            return;
        }
        if let Some(w) = self.shared.printing.get() {
            // Uma de cada vez: os avisos da impressora não dizem a janela.
            if Some(w) != self.window_id() {
                self.push_toast(
                    "Imprimir".into(),
                    "Já há uma impressão aberta em outra janela.".into(),
                    None,
                    false,
                );
                return;
            }
        }
        let tab = self.tabs.active();
        let src = tab.id;
        let title = tab.title.clone();
        if tab.content.as_ref().and_then(|c| c.host.as_ref()).is_none() {
            return;
        }
        let mut host = match self.spawn_host() {
            Ok(h) => h,
            Err(e) => {
                eprintln!("rush: pré-visualização de impressão: {e}");
                return;
            }
        };
        let (view, size) = self.print_view();
        host.show(view, size);
        let html = privileged::page_html(PRINT_URL).unwrap_or_default();
        host.commit(
            1,
            PRINT_URL,
            Ok(rush_engine::Resource {
                url: PRINT_URL.into(),
                status: 200,
                content_type: "text/html; charset=utf-8".into(),
                body: html.into_bytes(),
            }),
        );
        self.x.menu = None;
        if self.url_focus {
            self.blur_url();
        }
        if self.mouse_in_page {
            self.mouse_in_page = false;
            self.send_input(InputEvent::MouseLeave, false);
        }
        self.hover_link = None;
        self.print = Some(Preview {
            src,
            host,
            px: vec![0xff20_1d2b; size.0 as usize * size.1 as usize],
            size,
            view,
            ready: false,
            title,
            pending: HashMap::new(),
            seq: 0,
            run: None,
        });
        self.redraw();
    }

    pub(super) fn is_printing(&self) -> bool {
        self.print.is_some()
    }

    pub(super) fn print_owns(&self, hid: u64) -> bool {
        self.print.as_ref().is_some_and(|p| p.host.id == hid)
    }

    /// Fecha a pré-visualização (cancela a impressão em andamento) e avisa
    /// a página (`afterprint`).
    pub(super) fn close_print(&mut self) {
        let Some(mut p) = self.print.take() else {
            return;
        };
        if let Some(run) = p.run.take() {
            if let Some(tx) = run.tx {
                let _ = tx.send(Cmd::Cancel);
            }
        }
        if let Some(h) = self.host_of_tab(p.src) {
            h.send(&ToRenderer::PrintEnd);
        }
        drop(p);
        self.page_cursor = crate::cursors::Pointer::DEFAULT;
        self.update_cursor();
        self.redraw();
    }

    /// Janela redimensionada: o modal acompanha o cartão.
    pub(super) fn sync_print(&mut self) {
        let (view, size) = self.print_view();
        let Some(p) = self.print.as_mut() else {
            return;
        };
        if (view, size) != (p.view, p.size) {
            p.view = view;
            p.size = size;
            p.px = vec![0xff20_1d2b; size.0 as usize * size.1 as usize];
            p.ready = false;
            p.host.resize(view, size);
        }
    }

    /// Entrada da página com o modal aberto: vai para ele (coordenadas do
    /// cartão convertidas para as do modal). `None`: consumida.
    pub(super) fn route_print_input(&mut self, event: InputEvent) -> Option<InputEvent> {
        if !self.print_shown() {
            return Some(event);
        }
        let card = self.geom().card;
        let zoom = self.active_zoom();
        let r = Self::print_rect_in(card);
        let map = |x: f32, y: f32| (card.x + x * zoom - r.x, card.y + y * zoom - r.y);
        let inside = |x: f32, y: f32| x >= 0.0 && y >= 0.0 && x < r.w && y < r.h;
        let ev = match event {
            InputEvent::MouseMove { x, y } => {
                let (x, y) = map(x, y);
                if inside(x, y) {
                    InputEvent::MouseMove { x, y }
                } else {
                    InputEvent::MouseLeave
                }
            }
            InputEvent::Click { x, y, button, mods } => {
                let (x, y) = map(x, y);
                InputEvent::Click { x, y, button, mods }
            }
            InputEvent::MouseDown { x, y, button, mods } => {
                let (x, y) = map(x, y);
                InputEvent::MouseDown { x, y, button, mods }
            }
            InputEvent::MouseUp { x, y, button, mods } => {
                let (x, y) = map(x, y);
                InputEvent::MouseUp { x, y, button, mods }
            }
            // A barra de rolagem da página fica inerte sob o modal.
            InputEvent::ScrollTo(_) => return None,
            e => e,
        };
        if let Some(p) = self.print.as_ref() {
            self.input_seq += 1;
            p.host.send(&ToRenderer::Input {
                seq: self.input_seq,
                event: ev,
            });
        }
        None
    }

    /// Mensagem ou fim do processo da pré-visualização. `false`: o host não
    /// é o dela.
    pub(super) fn on_print_host(&mut self, hid: u64, ev: &mut Option<HostEvent>) -> bool {
        if !self.print.as_ref().is_some_and(|p| p.host.id == hid) {
            return false;
        }
        match ev.take() {
            Some(HostEvent::Gone(reason)) => {
                eprintln!("rush: pré-visualização de impressão: {reason}");
                self.close_print();
            }
            Some(HostEvent::Msg(m)) => self.on_print_message(m),
            _ => {}
        }
        true
    }

    fn on_print_message(&mut self, m: ToBrowser) {
        let shown = self.print_shown();
        let card = self.geom().card;
        let s = self.scale;
        match m {
            ToBrowser::Frame(f) => {
                let Some(p) = self.print.as_mut() else { return };
                let (w, h) = p.size;
                if !p.host.take_frame(&f, &mut p.px, w, h) {
                    return;
                }
                let first = !p.ready;
                p.ready = true;
                if !shown {
                    return;
                }
                if first {
                    self.redraw();
                    return;
                }
                // Dano em px do cartão: o modal fica no meio dele.
                let r = Self::print_rect_in(card);
                let (ox, oy) = (((r.x - card.x) * s).round(), ((r.y - card.y) * s).round());
                for d in &f.rects {
                    let d = Rect::new(d.x as f32 + ox, d.y as f32 + oy, d.w as f32, d.h as f32);
                    self.page_damage = Some(self.page_damage.map_or(d, |x| x.union(&d)));
                }
                self.request_frame();
            }
            ToBrowser::Cursor(c) => {
                if shown {
                    self.page_cursor = crate::cursors::Pointer::from_css(&c);
                    self.update_cursor();
                }
            }
            ToBrowser::Copy(text) => rush_sys::clipboard_set(&text),
            ToBrowser::Privileged(text) => self.on_print_privileged(&text),
            // O papel não conversa.
            ToBrowser::Dialog(a) => {
                if let Some(p) = &self.print {
                    p.host.answer_dialog(a.id, None);
                }
            }
            // O resto (título, links, histórico) não vale para o modal.
            _ => {}
        }
    }

    fn print_send_page(&self, msg: String) {
        if let Some(p) = self.print.as_ref() {
            p.host.send(&ToRenderer::Privileged(msg));
        }
    }

    /// Pedido ao renderer da aba impressa.
    fn print_ask(&mut self, options: &str, job: PrintJob, then: Pending) -> bool {
        let Some(p) = self.print.as_mut() else {
            return false;
        };
        p.seq = p.seq.wrapping_add(1);
        let id = p.seq;
        let src = p.src;
        let sent = self
            .tabs
            .iter()
            .find(|t| t.id == src)
            .and_then(|t| t.content.as_ref())
            .and_then(|c| c.host.as_ref())
            .is_some_and(|h| {
                h.send(&ToRenderer::Print {
                    id,
                    options: options.to_string(),
                    job,
                })
            });
        if sent {
            if let Some(p) = self.print.as_mut() {
                p.pending.insert(id, then);
            }
        }
        sent
    }

    /// Canal de `about:print` (o host conferiu a trava de origem).
    fn on_print_privileged(&mut self, text: &str) {
        let Some(req) = Request::parse(text) else {
            return;
        };
        let id = req.id;
        if req.op == "hello" {
            let st = self.state_for(&crate::settings::store().get());
            self.print_send_page(st);
            return;
        }
        if req.op != "call" {
            self.print_send_page(privileged::reply(id, Err("operação desconhecida".into())));
            return;
        }
        let method = req.str("method").unwrap_or("").to_string();
        let empty = Json::obj();
        let args = req.body.get("args").unwrap_or(&empty);
        let options = args
            .get("options")
            .map(Json::to_compact)
            .unwrap_or_else(|| "{}".into());
        if options.len() > rush_ipc::MAX_PRINT_OPTIONS {
            self.print_send_page(privileged::reply(id, Err("opções grandes demais".into())));
            return;
        }
        let pages: String = args
            .get_str("pages")
            .unwrap_or("")
            .chars()
            .take(512)
            .collect();
        let fail = |a: &Self, e: &str| a.print_send_page(privileged::reply(id, Err(e.into())));
        match method.as_str() {
            "print.info" => {
                let proxy = self.proxy.clone();
                let _ = std::thread::Builder::new()
                    .name("rush-impressoras".into())
                    .spawn(move || {
                        let list = rush_sys::print::printers();
                        let _ = proxy
                            .send_event(UserEvent::Print(PrintEvent::Printers { req: id, list }));
                    });
            }
            "print.layout" => {
                if !self.print_ask(&options, PrintJob::Layout, Pending::Layout(id)) {
                    fail(self, "a página não está disponível");
                }
            }
            "print.thumb" => {
                let page = args.num("page").unwrap_or(0.0).max(0.0) as u32;
                let width = args.num("width").unwrap_or(128.0).clamp(16.0, 4096.0) as u32;
                if !self.print_ask(
                    &options,
                    PrintJob::Thumb { page, width },
                    Pending::Thumb(id),
                ) {
                    fail(self, "a página não está disponível");
                }
            }
            "print.save" => {
                let name = crate::printing::file_name(
                    &self
                        .print
                        .as_ref()
                        .map(|p| p.title.clone())
                        .unwrap_or_default(),
                );
                let proxy = self.proxy.clone();
                let _ = std::thread::Builder::new()
                    .name("rush-dialogo".into())
                    .spawn(move || {
                        let path = rush_sys::save_file_dialog_filtered(
                            &name,
                            &[("Documento PDF (*.pdf)", "*.pdf")],
                        );
                        let _ = proxy.send_event(UserEvent::Print(PrintEvent::SavePath {
                            req: id,
                            path,
                            options,
                            pages,
                        }));
                    });
            }
            "print.print" => {
                if self.print.as_ref().is_some_and(|p| p.run.is_some()) {
                    return fail(self, "já há uma impressão em andamento");
                }
                let printer = args.get_str("printer").unwrap_or("").to_string();
                if printer.is_empty() {
                    return fail(self, "escolha uma impressora");
                }
                let copies = args.num("copies").unwrap_or(1.0).clamp(1.0, 99.0) as u16;
                if let Some(p) = self.print.as_mut() {
                    p.run = Some(Run {
                        req: id,
                        printer,
                        copies,
                        options: options.clone(),
                        range: pages,
                        tx: None,
                        pages: Vec::new(),
                        next: 0,
                        dpi: PRINT_DPI,
                    });
                }
                if !self.print_ask(&options, PrintJob::Layout, Pending::RunLayout) {
                    if let Some(p) = self.print.as_mut() {
                        p.run = None;
                    }
                    fail(self, "a página não está disponível");
                }
            }
            "print.cancel" => {
                self.print_cancel_run("impressão cancelada");
                self.print_send_page(privileged::reply(id, Ok(Json::Bool(true))));
            }
            "print.close" => {
                self.print_send_page(privileged::reply(id, Ok(Json::Bool(true))));
                self.close_print();
            }
            _ => fail(self, "método desconhecido"),
        }
    }

    fn print_cancel_run(&mut self, why: &str) {
        let Some(run) = self.print.as_mut().and_then(|p| p.run.take()) else {
            return;
        };
        if let Some(tx) = run.tx {
            let _ = tx.send(Cmd::Cancel);
        }
        self.print_send_page(privileged::reply(run.req, Err(why.into())));
    }

    /// Eventos das threads da impressão.
    pub(super) fn on_print_event(&mut self, ev: PrintEvent) {
        if self.print.is_none() {
            return;
        }
        match ev {
            PrintEvent::Printers { req, list } => {
                let title = self
                    .print
                    .as_ref()
                    .map(|p| p.title.clone())
                    .unwrap_or_default();
                let mut info = Json::obj();
                info.set("title", Json::str(title));
                info.set(
                    "printers",
                    Json::Arr(
                        list.into_iter()
                            .map(|p| {
                                let mut o = Json::obj();
                                o.set("name", Json::str(p.name));
                                o.set("default", Json::Bool(p.default));
                                o
                            })
                            .collect(),
                    ),
                );
                self.print_send_page(privileged::reply(req, Ok(info)));
            }
            PrintEvent::SavePath {
                req,
                path,
                options,
                pages,
            } => match path {
                None => {
                    let mut o = Json::obj();
                    o.set("saved", Json::Bool(false));
                    self.print_send_page(privileged::reply(req, Ok(o)));
                }
                Some(mut path) => {
                    if path.extension().is_none() {
                        path.set_extension("pdf");
                    }
                    if !self.print_ask(
                        &options,
                        PrintJob::Pdf { pages },
                        Pending::Pdf { req, path },
                    ) {
                        self.print_send_page(privileged::reply(
                            req,
                            Err("a página não está disponível".into()),
                        ));
                    }
                }
            },
            PrintEvent::Started(Err(e)) => self.print_cancel_run(&e),
            PrintEvent::Started(Ok(dpi)) => {
                if let Some(run) = self.print.as_mut().and_then(|p| p.run.as_mut()) {
                    run.dpi = dpi.clamp(72, PRINT_DPI);
                }
                self.print_next_page();
            }
            PrintEvent::Progress(done) => {
                let total = self
                    .print
                    .as_ref()
                    .and_then(|p| p.run.as_ref())
                    .map_or(0, |r| r.pages.len());
                let mut d = Json::obj();
                d.set("done", Json::Num(done as f64));
                d.set("total", Json::Num(total as f64));
                self.print_send_page(event_message("print.progress", d));
            }
            PrintEvent::Finished(r) => {
                let Some(run) = self.print.as_mut().and_then(|p| p.run.take()) else {
                    return;
                };
                self.print_send_page(privileged::reply(run.req, r.map(|_| Json::Bool(true))));
            }
        }
    }

    /// Pede ao renderer a próxima página da impressão (ou encerra).
    fn print_next_page(&mut self) {
        let Some(run) = self.print.as_mut().and_then(|p| p.run.as_mut()) else {
            return;
        };
        let Some(&page) = run.pages.get(run.next) else {
            if let Some(tx) = run.tx.as_ref() {
                let _ = tx.send(Cmd::Finish);
            }
            return;
        };
        run.next += 1;
        let (options, dpi) = (run.options.clone(), run.dpi);
        if !self.print_ask(
            &options,
            PrintJob::Raster {
                page: page as u32,
                dpi,
            },
            Pending::Raster,
        ) {
            self.print_cancel_run("a página não está disponível");
        }
    }

    /// Resposta do renderer da aba (`id` de [`ToRenderer::Print`]).
    pub(super) fn on_printed(&mut self, tab: TabId, id: u32, result: Result<PrintOut, String>) {
        let Some(p) = self.print.as_mut().filter(|p| p.src == tab) else {
            return;
        };
        let Some(then) = p.pending.remove(&id) else {
            return;
        };
        match (then, result) {
            (Pending::Layout(req), Ok(o)) => {
                let mut v = Json::obj();
                v.set("pages", Json::Num(o.pages as f64));
                v.set(
                    "pageMm",
                    Json::Arr(vec![
                        Json::Num(o.page_mm.0 as f64),
                        Json::Num(o.page_mm.1 as f64),
                    ]),
                );
                self.print_send_page(privileged::reply(req, Ok(v)));
            }
            (Pending::Thumb(req), Ok(o)) => {
                let px: Vec<u32> = o
                    .data
                    .chunks_exact(4)
                    .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                    .collect();
                let png = crate::headless::encode_png(&px, o.width, o.height);
                let url = format!("data:image/png;base64,{}", base64(&png));
                self.print_send_page(privileged::reply(req, Ok(Json::str(url))));
            }
            (Pending::Pdf { req, path }, Ok(o)) => {
                let r = std::fs::write(&path, &o.data)
                    .map(|_| {
                        let mut v = Json::obj();
                        v.set("saved", Json::Bool(true));
                        v.set("path", Json::str(path.display().to_string()));
                        v
                    })
                    .map_err(|e| format!("não foi possível gravar o PDF: {e}"));
                self.print_send_page(privileged::reply(req, r));
            }
            (Pending::RunLayout, Ok(o)) => {
                let title = p.title.clone();
                let proxy = self.proxy.clone();
                let Some(run) = p.run.as_mut() else { return };
                run.pages = rush_engine::print::parse_ranges(&run.range, o.pages as usize);
                if run.pages.is_empty() {
                    return self.print_cancel_run("nenhuma página para imprimir");
                }
                let (tx, rx) = mpsc::channel();
                run.tx = Some(tx);
                spawn_printer(proxy, run.printer.clone(), title, o.page_mm, run.copies, rx);
            }
            (Pending::Raster, Ok(o)) => {
                let px: Vec<u32> = o
                    .data
                    .chunks_exact(4)
                    .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                    .collect();
                let Some(run) = p.run.as_mut() else { return };
                if let Some(tx) = run.tx.as_ref() {
                    let _ = tx.send(Cmd::Page(o.width, o.height, px));
                }
                self.print_next_page();
            }
            (Pending::Layout(req) | Pending::Thumb(req) | Pending::Pdf { req, .. }, Err(e)) => {
                self.print_send_page(privileged::reply(req, Err(e)));
            }
            (Pending::RunLayout | Pending::Raster, Err(e)) => self.print_cancel_run(&e),
        }
    }

    /// Escurece o cartão e desenha o modal por cima (px físicos, `clip`).
    pub(super) fn paint_print(&self, px: &mut [u32], card: Rect, clip: Rect) {
        let Some(p) = self.print.as_ref().filter(|_| self.print_shown()) else {
            return;
        };
        let (fw, fh) = self.frame_size;
        let s = self.scale;
        let phys = super::card_px(card, s);
        let r = Self::print_rect_in(card);
        let m = Rect::new(
            (r.x * s).round(),
            (r.y * s).round(),
            p.size.0 as f32,
            p.size.1 as f32,
        );
        {
            let mut c = Canvas::new(px, fw, fh);
            c.set_clip(clip.intersect(&phys));
            c.fill_rect(phys, Color::rgba(12, 10, 18, 150));
            // Contorno discreto em volta do modal.
            let o = Rect::new(m.x - 1.0, m.y - 1.0, m.w + 2.0, m.h + 2.0);
            c.fill_rect(o, Color::rgba(255, 255, 255, 40));
        }
        let hit = clip.intersect(&m);
        if hit.w > 0.0 && hit.h > 0.0 {
            crate::raster::blit(
                &p.px,
                p.size.0,
                hit.translate(-m.x, -m.y),
                px,
                fw,
                fh,
                m.x as i32,
                m.y as i32,
            );
        }
    }
}

/// Aviso sem pedido para a página (`rushSettings.on(name, cb)`).
fn event_message(name: &str, data: Json) -> String {
    let mut o = Json::obj();
    o.set("type", Json::str("event"));
    o.set("name", Json::str(name));
    o.set("data", data);
    o.to_compact()
}

/// Trabalho na impressora numa thread: recebe as páginas prontas e avisa o
/// andamento à janela.
fn spawn_printer(
    proxy: winit::event_loop::EventLoopProxy<UserEvent>,
    printer: String,
    title: String,
    paper_mm: (f32, f32),
    copies: u16,
    rx: mpsc::Receiver<Cmd>,
) {
    let send = move |e: PrintEvent| {
        let _ = proxy.send_event(UserEvent::Print(e));
    };
    let _ = std::thread::Builder::new()
        .name("rush-impressora".into())
        .spawn(move || {
            let mut job = match PrinterJob::start(&printer, &title, paper_mm, copies, None) {
                Ok(j) => j,
                Err(e) => return send(PrintEvent::Started(Err(e))),
            };
            send(PrintEvent::Started(Ok(job.dpi())));
            let mut done = 0usize;
            loop {
                match rx.recv() {
                    Ok(Cmd::Page(w, h, px)) => {
                        if let Err(e) = job.page(w, h, &px) {
                            job.abort();
                            return send(PrintEvent::Finished(Err(e)));
                        }
                        done += 1;
                        send(PrintEvent::Progress(done));
                    }
                    Ok(Cmd::Finish) => return send(PrintEvent::Finished(job.finish())),
                    Ok(Cmd::Cancel) | Err(_) => return job.abort(),
                }
            }
        });
}

/// Base64 padrão (miniaturas como `data:` URL).
fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_rfc4648() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn modal_fits_inside_the_card() {
        for card in [
            Rect::new(10.0, 50.0, 1600.0, 1000.0),
            Rect::new(0.0, 0.0, 500.0, 300.0),
        ] {
            let r = App::print_rect_in(card);
            assert!(r.x >= card.x && r.y >= card.y);
            assert!(r.right() <= card.right() + 0.5 && r.bottom() <= card.bottom() + 0.5);
        }
    }
}
