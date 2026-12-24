//! Captura de tela (`Ctrl+Shift+S`), do lado da janela.
//!
//! Fluxo: a página congela e escurece; o elemento sob o ponteiro fica
//! destacado e um clique o escolhe, ou um arrasto marca uma área livre. A
//! área escolhida tem alças, move com o mouse e as setas, e vai para a área
//! de transferência ou para os downloads. "Página inteira" e "Área visível"
//! passam por uma prévia.
//!
//! A seleção vive em px CSS do documento, então rolar não a desfaz. Os
//! pixels vêm do processo da página em faixas (`renderer/shot.rs`); o
//! recorte, a prévia, o PNG e a gravação rodam em threads próprias.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender};

use rush_ipc::{ShotCmd, ShotEvent};

use super::panels::panel_bg;
use super::*;
use crate::icons::IconState;

/// Arrasto menor que isto (px lógicos) é um clique.
const CLICK_SLOP: f32 = 4.0;
/// Distância da borda do cartão que liga a rolagem automática.
const EDGE: f32 = 28.0;
const TICK: Duration = Duration::from_millis(16);
/// Alcance do mouse em torno de uma alça.
const GRAB: f32 = 9.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Btn {
    Full,
    Visible,
    Cancel,
    Copy,
    Download,
}

/// O que fazer com a imagem quando ela chegar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum After {
    Preview,
    Copy,
    Download,
}

/// Bordas presas a uma alça.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Edges {
    l: bool,
    t: bool,
    r: bool,
    b: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Drag {
    /// Botão apertado sobre um elemento: ainda pode ser um clique.
    Press {
        at: (f32, f32),
        doc: (f32, f32),
    },
    /// Área nova a partir de um canto fixo.
    New {
        from: (f32, f32),
    },
    /// Seleção inteira; `grab` é a distância do canto ao ponteiro.
    Move {
        grab: (f32, f32),
    },
    Resize {
        edges: Edges,
        start: Rect,
    },
}

/// Imagem pronta (px físicos, opaca).
pub struct Captured {
    px: Vec<u32>,
    w: u32,
    h: u32,
    /// Altura que o documento pedia, se passou do teto.
    wanted: u32,
    /// Reduzida para a prévia.
    thumb: Option<Image>,
}

struct Job {
    id: u32,
    after: After,
    full: bool,
    to: Sender<ShotEvent>,
    /// Linhas recebidas e total.
    got: (u32, u32),
}

struct Preview {
    img: Arc<Captured>,
    full: bool,
    /// Rolagem da prévia (px lógicos).
    scroll: f32,
}

pub(super) struct Shot {
    host: u64,
    /// Elemento sob o ponteiro (px CSS do documento).
    hover: Option<Rect>,
    sel: Option<Rect>,
    drag: Option<Drag>,
    /// O ponteiro está sobre o cartão.
    inside: bool,
    btn: Option<Btn>,
    pick_seq: u32,
    pick_waiting: bool,
    pick_again: bool,
    job: Option<Job>,
    preview: Option<Preview>,
    /// Alvo e hora da última rolagem automática.
    auto_scroll: Option<(f32, Instant)>,
    /// Quadros de vídeo que chegaram com a página congelada.
    held: HashMap<u32, Arc<Image>>,
}

/// Resultado das threads da captura.
pub enum ShotDone {
    /// A imagem do pedido `id` está montada.
    Ready(u32, Result<Arc<Captured>, String>),
    /// Título e texto do aviso; `true` se é erro.
    Notice(String, String, bool),
}

/// Um botão desenhado: retângulo, ação, rótulo, ícone e se é o principal.
struct Button {
    r: Rect,
    id: Btn,
    label: &'static str,
    icon: Icon,
    primary: bool,
}

const BTN_FONT: FontSpec = FontSpec::new(12.5);
const BTN_H: f32 = 32.0;

impl App {
    fn shot_host(&self) -> Option<&Host> {
        let s = self.shot.as_ref()?;
        let h = self.tabs.active().content.as_ref()?.host.as_ref()?;
        (h.id == s.host).then_some(h)
    }

    fn shot_send(&self, c: ShotCmd) {
        if let Some(h) = self.shot_host() {
            h.send(&ToRenderer::Shot(c));
        }
    }

    /// Abre (ou fecha, se já aberta) a captura da aba da frente.
    /// Há uma página na tela para capturar.
    pub(super) fn can_shot(&self) -> bool {
        !self.tabs.is_empty() && self.page_valid && self.crashed().is_none() && self.print.is_none()
    }

    pub(super) fn toggle_shot(&mut self) {
        if self.shot.is_some() {
            self.close_shot();
            return;
        }
        if !self.can_shot() {
            return;
        }
        let Some(c) = self.tabs.active().content.as_ref() else {
            return;
        };
        let Some(h) = c.host.as_ref() else { return };
        // A página só recebe parte dos quadros de vídeo: o que está na tela
        // vai agora, para a captura ser o que se vê.
        for v in &c.videos {
            #[cfg(windows)]
            if crate::overlay::is_protected(h.id, v.id) {
                continue;
            }
            if let Some(f) = &v.frame {
                let rgba =
                    f.px.iter()
                        .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, 255])
                        .collect();
                h.send(&ToRenderer::MediaFrame {
                    id: v.id,
                    w: f.width,
                    h: f.height,
                    rgba,
                });
            }
        }
        h.send(&ToRenderer::Shot(ShotCmd::Freeze));
        let host = h.id;
        if let Some(c) = self.tabs.active_mut().content.as_mut() {
            c.frames.paint_all(true);
        }
        self.top.open = false;
        self.shot = Some(Box::new(Shot {
            host,
            hover: None,
            sel: None,
            drag: None,
            inside: false,
            btn: None,
            pick_seq: 0,
            pick_waiting: false,
            pick_again: false,
            job: None,
            preview: None,
            auto_scroll: None,
            held: HashMap::new(),
        }));
        self.ctx_menu = None;
        self.close_panels();
        self.blur_url();
        self.hover_link = None;
        self.scroll_drag = None;
        self.page_mouse_down = false;
        let (x, y) = self.mouse;
        self.shot_mouse_move(x, y);
        self.redraw();
    }

    /// Fecha a captura e descongela a página.
    pub(super) fn close_shot(&mut self) {
        let Some(s) = self.shot.take() else { return };
        let tab = self.tab_of_host(s.host);
        if let Some(c) = tab
            .and_then(|t| self.tabs.get_mut(t))
            .and_then(|t| t.content.as_mut())
        {
            c.frames.paint_all(false);
            for v in &mut c.videos {
                if let Some(f) = s.held.get(&v.id) {
                    v.frame = Some(f.clone());
                }
            }
            if let Some(h) = &c.host {
                h.send(&ToRenderer::Shot(ShotCmd::Release));
            }
        }
        self.update_cursor();
        self.redraw();
    }

    /// Quadro de vídeo com a página congelada: fica para depois.
    pub(super) fn shot_hold_frame(&mut self, host: u64, media: u32, image: &Arc<Image>) -> bool {
        match self.shot.as_mut() {
            Some(s) if s.host == host => {
                s.held.insert(media, image.clone());
                true
            }
            _ => false,
        }
    }

    // -------------------------------------------------------- coordenadas

    /// `(cartão, zoom, rolagem, largura e altura do documento)`.
    fn shot_space(&self) -> (Rect, f32, f32, (f32, f32)) {
        let card = self.geom().card;
        let zoom = self.active_zoom();
        let t = self.tabs.active();
        let page_h = t.content.as_ref().map_or(0.0, |c| c.page_h);
        (
            card,
            zoom,
            t.scroll_y,
            (card.w / zoom, page_h.max(card.h / zoom)),
        )
    }

    fn shot_to_doc(&self, x: f32, y: f32) -> (f32, f32) {
        let (card, zoom, scroll, (w, h)) = self.shot_space();
        (
            ((x - card.x) / zoom).clamp(0.0, w),
            ((y - card.y) / zoom + scroll).clamp(0.0, h),
        )
    }

    fn shot_to_window(&self, r: Rect) -> Rect {
        let (card, zoom, scroll, _) = self.shot_space();
        Rect::new(
            card.x + r.x * zoom,
            card.y + (r.y - scroll) * zoom,
            r.w * zoom,
            r.h * zoom,
        )
    }

    // ------------------------------------------------------------- botões

    fn shot_btn_w(&self, label: &str) -> f32 {
        (self.fonts.advance(label, &BTN_FONT) + 44.0).ceil()
    }

    /// Fileira de botões que termina em `right`.
    fn shot_row(&self, right: f32, y: f32, set: &[(Btn, &'static str, Icon, bool)]) -> Vec<Button> {
        let mut x = right;
        let mut out: Vec<Button> = set
            .iter()
            .rev()
            .map(|&(id, label, icon, primary)| {
                let w = self.shot_btn_w(label);
                x -= w;
                let r = Rect::new(x, y, w, BTN_H);
                x -= 6.0;
                Button {
                    r,
                    id,
                    label,
                    icon,
                    primary,
                }
            })
            .collect();
        out.reverse();
        out
    }

    const ACTIONS: [(Btn, &'static str, Icon, bool); 3] = [
        (Btn::Cancel, "Cancelar", Icon::Close, false),
        (Btn::Copy, "Copiar", Icon::Copy, false),
        (Btn::Download, "Baixar", Icon::Download, true),
    ];

    /// Painel (fundo) e botões do estado atual.
    fn shot_buttons(&self) -> (Option<Rect>, Vec<Button>) {
        let Some(s) = self.shot.as_deref() else {
            return (None, Vec::new());
        };
        let (card, ..) = self.shot_space();
        let width = |b: &[Button]| b.last().map_or(0.0, |l| l.r.right() - b[0].r.x);
        // Prévia: os botões ficam no rodapé do painel.
        if s.preview.is_some() {
            let r = self.shot_preview_rect();
            let b = self.shot_row(r.right() - 14.0, r.bottom() - 14.0 - BTN_H, &Self::ACTIONS);
            return (Some(r), b);
        }
        if s.job.is_some() {
            let w = 300.0f32.min(card.w - 16.0);
            let r = Rect::new(card.x + (card.w - w) / 2.0, card.y + 14.0, w, 64.0);
            let set = [(Btn::Cancel, "Cancelar", Icon::Close, false)];
            let b = self.shot_row(r.right() - 8.0, r.y + 16.0, &set);
            return (Some(r), b);
        }
        if let Some(sel) = s.sel {
            if matches!(s.drag, Some(Drag::New { .. } | Drag::Resize { .. })) {
                return (None, Vec::new());
            }
            let v = self.shot_to_window(sel);
            let probe = self.shot_row(0.0, 0.0, &Self::ACTIONS);
            let (w, h) = (width(&probe) + 12.0, BTN_H + 12.0);
            // Embaixo da seleção; se não couber, em cima; senão, dentro.
            let y = if v.bottom() + 12.0 + h <= card.bottom() {
                v.bottom() + 12.0
            } else if v.y - 12.0 - h >= card.y {
                v.y - 12.0 - h
            } else {
                (v.bottom().min(card.bottom()) - h - 12.0).max(card.y + 8.0)
            };
            let x = (v.right() - w).clamp(card.x + 8.0, (card.right() - w - 8.0).max(card.x + 8.0));
            let r = Rect::new(x, y.clamp(card.y + 8.0, card.bottom() - h - 8.0), w, h);
            let b = self.shot_row(r.right() - 6.0, r.y + 6.0, &Self::ACTIONS);
            return (Some(r), b);
        }
        if matches!(s.drag, Some(Drag::New { .. })) {
            return (None, Vec::new());
        }
        let set = [
            (Btn::Visible, "Área visível", Icon::Fullscreen, false),
            (Btn::Full, "Página inteira", Icon::Reader, false),
            (Btn::Cancel, "Cancelar", Icon::Close, false),
        ];
        let probe = self.shot_row(0.0, 0.0, &set);
        let w = width(&probe) + 12.0;
        let r = Rect::new(card.x + (card.w - w) / 2.0, card.y + 14.0, w, BTN_H + 12.0);
        let b = self.shot_row(r.right() - 6.0, r.y + 6.0, &set);
        (Some(r), b)
    }

    fn shot_preview_rect(&self) -> Rect {
        let (card, ..) = self.shot_space();
        let w = (card.w * 0.82).clamp(300.0f32.min(card.w), 940.0);
        let h = (card.h * 0.88).max(220.0f32.min(card.h));
        Rect::new(
            card.x + (card.w - w) / 2.0,
            card.y + (card.h - h) / 2.0,
            w,
            h,
        )
    }

    /// Moldura da imagem dentro da prévia, e o tamanho dela ali.
    fn shot_preview_image(&self, img: &Captured) -> (Rect, f32, f32) {
        let r = self.shot_preview_rect();
        let frame = Rect::new(r.x + 14.0, r.y + 48.0, r.w - 28.0, r.h - 48.0 - 60.0);
        let natural = img.w as f32 / self.scale;
        let w = natural.min(frame.w);
        let h = w * img.h as f32 / img.w as f32;
        // Área visível: cabe inteira. Página inteira: ocupa a largura e rola.
        let full = self
            .shot
            .as_ref()
            .and_then(|s| s.preview.as_ref())
            .is_some_and(|p| p.full);
        if !full && h > frame.h {
            let k = frame.h / h;
            return (frame, w * k, frame.h);
        }
        (frame, w, h)
    }

    // -------------------------------------------------------------- mouse

    /// Move o ponteiro; `false` se ele está fora do alcance da captura.
    pub(super) fn shot_mouse_move(&mut self, x: f32, y: f32) -> bool {
        if self.shot.is_none() {
            return false;
        }
        let card = self.geom().card;
        let (area, buttons) = self.shot_buttons();
        let btn = buttons.iter().find(|b| b.r.contains(x, y)).map(|b| b.id);
        let on_panel = area.is_some_and(|a| a.contains(x, y));
        let doc = self.shot_to_doc(x, y);
        let (_, _, _, (dw, dh)) = self.shot_space();
        let Some(s) = self.shot.as_deref_mut() else {
            return false;
        };
        let inside = card.contains(x, y);
        let dragging = s.drag.is_some();
        let was = (s.btn, s.inside, s.hover);
        s.inside = inside && !on_panel;
        s.btn = btn;
        if !inside && !dragging {
            s.hover = None;
            if was != (s.btn, s.inside, s.hover) {
                self.update_cursor();
                self.redraw();
            }
            return false;
        }
        if let Some(Drag::Press { at, doc: from }) = s.drag {
            if (x - at.0).hypot(y - at.1) >= CLICK_SLOP {
                s.drag = Some(Drag::New { from });
                s.hover = None;
            }
        }
        match s.drag {
            Some(d) => {
                if let Some(r) = dragged(d, s.sel, doc, (dw, dh)) {
                    s.sel = Some(r);
                }
            }
            None if s.sel.is_none() && s.job.is_none() && s.preview.is_none() => {
                if s.inside {
                    self.shot_pick(x, y);
                } else {
                    s.hover = None;
                }
            }
            None => {}
        }
        if self.hover != Hit::None {
            self.hover = Hit::None;
        }
        self.mouse_in_page = false;
        self.update_cursor();
        self.redraw();
        true
    }

    /// Pergunta o elemento sob o ponteiro (um pedido de cada vez).
    fn shot_pick(&mut self, x: f32, y: f32) {
        let (card, zoom, ..) = self.shot_space();
        let Some(s) = self.shot.as_deref_mut() else {
            return;
        };
        if s.pick_waiting {
            s.pick_again = true;
            return;
        }
        s.pick_waiting = true;
        s.pick_seq = s.pick_seq.wrapping_add(1);
        let c = ShotCmd::Pick {
            seq: s.pick_seq,
            x: (x - card.x) / zoom,
            y: (y - card.y) / zoom,
        };
        self.shot_send(c);
    }

    pub(super) fn shot_click(&mut self, button: MouseButton) -> bool {
        let (x, y) = self.mouse;
        if self.shot.is_none() || !self.geom().card.contains(x, y) {
            return false;
        }
        if button != MouseButton::Left {
            return true;
        }
        let (area, buttons) = self.shot_buttons();
        if let Some(b) = buttons.iter().find(|b| b.r.contains(x, y)) {
            self.shot_button(b.id);
            return true;
        }
        if area.is_some_and(|a| a.contains(x, y)) {
            return true;
        }
        let doc = self.shot_to_doc(x, y);
        let edges = self.shot_edges_at(x, y);
        let view = self
            .shot
            .as_ref()
            .and_then(|s| s.sel)
            .map(|r| self.shot_to_window(r));
        let Some(s) = self.shot.as_deref_mut() else {
            return true;
        };
        if s.job.is_some() || s.preview.is_some() {
            return true;
        }
        s.drag = Some(match (s.sel, edges) {
            (Some(start), Some(edges)) => Drag::Resize { edges, start },
            (Some(r), None) if view.is_some_and(|v| v.contains(x, y)) => Drag::Move {
                grab: (doc.0 - r.x, doc.1 - r.y),
            },
            _ => {
                // Fora da seleção: volta a escolher.
                s.sel = None;
                Drag::Press { at: (x, y), doc }
            }
        });
        self.update_cursor();
        self.redraw();
        true
    }

    pub(super) fn shot_release(&mut self, button: MouseButton) -> bool {
        let (x, y) = self.mouse;
        let inside = self.geom().card.contains(x, y);
        let Some(s) = self.shot.as_deref_mut() else {
            return false;
        };
        if button != MouseButton::Left {
            return inside;
        }
        s.auto_scroll = None;
        let Some(d) = s.drag.take() else {
            return inside;
        };
        match d {
            Drag::Press { .. } => {
                s.sel = s.hover.take();
                if s.sel.is_none() {
                    self.shot_pick(x, y);
                }
            }
            Drag::New { .. } | Drag::Resize { .. } => {
                // Uma linha não é uma área.
                if s.sel.is_some_and(|r| r.w < 1.0 || r.h < 1.0) {
                    s.sel = None;
                }
            }
            Drag::Move { .. } => {}
        }
        self.update_cursor();
        self.redraw();
        true
    }

    /// Alça sob o ponto da janela.
    fn shot_edges_at(&self, x: f32, y: f32) -> Option<Edges> {
        let v = self.shot_to_window(self.shot.as_ref()?.sel?);
        handles(v)
            .into_iter()
            .find(|((hx, hy), _)| (x - hx).abs() <= GRAB && (y - hy).abs() <= GRAB)
            .map(|(_, e)| e)
            .or_else(|| {
                // As bordas inteiras também puxam.
                let near = |a: f32, b: f32| (a - b).abs() <= 4.0;
                let inx = x >= v.x - 4.0 && x <= v.right() + 4.0;
                let iny = y >= v.y - 4.0 && y <= v.bottom() + 4.0;
                let e = Edges {
                    l: iny && near(x, v.x),
                    r: iny && near(x, v.right()),
                    t: inx && near(y, v.y),
                    b: inx && near(y, v.bottom()),
                };
                (e != Edges::default()).then_some(e)
            })
    }

    /// Cursor do mouse enquanto a captura está aberta.
    pub(super) fn shot_cursor(&self) -> Option<CursorIcon> {
        let s = self.shot.as_deref()?;
        let (x, y) = self.mouse;
        if s.drag.is_none() && !self.geom().card.contains(x, y) {
            return None;
        }
        if s.btn.is_some() {
            return Some(CursorIcon::Pointer);
        }
        if s.job.is_some() || s.preview.is_some() || (!s.inside && s.drag.is_none()) {
            return Some(CursorIcon::Default);
        }
        let by_edges = |e: Edges| match (e.l, e.t, e.r, e.b) {
            (true, true, ..) | (_, _, true, true) => CursorIcon::NwseResize,
            (_, true, true, _) | (true, _, _, true) => CursorIcon::NeswResize,
            (true, ..) | (_, _, true, _) => CursorIcon::EwResize,
            _ => CursorIcon::NsResize,
        };
        Some(match s.drag {
            Some(Drag::Resize { edges, .. }) => by_edges(edges),
            Some(Drag::Move { .. }) => CursorIcon::Grabbing,
            Some(_) => CursorIcon::Crosshair,
            None => match (self.shot_edges_at(x, y), s.sel) {
                (Some(e), _) => by_edges(e),
                (None, Some(r)) if self.shot_to_window(r).contains(x, y) => CursorIcon::Grab,
                _ => CursorIcon::Crosshair,
            },
        })
    }

    /// Roda do mouse: rola a prévia ou a página congelada.
    pub(super) fn shot_wheel(&mut self, dy: f32) -> bool {
        if self.shot.is_none() || !self.geom().card.contains(self.mouse.0, self.mouse.1) {
            return false;
        }
        let max = self
            .shot
            .as_ref()
            .and_then(|s| s.preview.as_ref())
            .map(|p| {
                let (frame, _, h) = self.shot_preview_image(&p.img);
                (h - frame.h).max(0.0)
            });
        if let (Some(max), Some(p)) = (max, self.shot.as_mut().and_then(|s| s.preview.as_mut())) {
            p.scroll = (p.scroll + dy).clamp(0.0, max);
            self.redraw();
        } else if self.shot.as_ref().is_some_and(|s| s.job.is_none()) {
            self.send_input(InputEvent::Wheel(rush_ipc::Wheel::silent(dy)), true);
        }
        true
    }

    /// Prazo da rolagem automática (arrasto encostado na borda) e, na hora,
    /// o passo dela.
    pub(super) fn shot_deadline(&mut self) -> Option<Instant> {
        let (card, zoom, scroll, (_, dh)) = {
            let s = self.shot.as_deref()?;
            if !matches!(
                s.drag,
                Some(Drag::New { .. } | Drag::Move { .. } | Drag::Resize { .. })
            ) {
                return None;
            }
            self.shot_space()
        };
        let y = self.mouse.1;
        let speed = edge_speed(y, card);
        let max = (dh - card.h / zoom).max(0.0);
        let s = self.shot.as_deref_mut()?;
        if speed == 0.0 || (speed < 0.0 && scroll <= 0.0) || (speed > 0.0 && scroll >= max - 0.5) {
            s.auto_scroll = None;
            return None;
        }
        let now = Instant::now();
        let (from, last) = s.auto_scroll.unwrap_or((scroll, now - TICK));
        if now.duration_since(last) < TICK {
            return Some(last + TICK);
        }
        // O alvo anda sozinho, mas nunca muito à frente do que a tela mostra.
        let reach = card.h / zoom / 2.0;
        let to = (from.clamp(scroll - reach, scroll + reach) + speed / zoom).clamp(0.0, max);
        s.auto_scroll = Some((to, now));
        self.send_input(InputEvent::ScrollTo(to), true);
        Some(now + TICK)
    }

    /// Chegou um quadro: com a página rolada, o ponteiro aponta para outro
    /// lugar do documento.
    pub(super) fn shot_after_frame(&mut self) {
        if self.shot.is_some() {
            let (x, y) = self.mouse;
            self.shot_mouse_move(x, y);
            self.full = true;
        }
    }

    // ------------------------------------------------------------- teclas

    /// Tecla com a captura aberta. `false`: segue para os atalhos.
    pub(super) fn shot_key(&mut self, key: &Key) -> bool {
        if self.shot.is_none() {
            return false;
        }
        let ctrl = self.mods.control_key() || self.mods.super_key();
        let shift = self.mods.shift_key();
        if ctrl {
            if let Key::Character(c) = key {
                if c.eq_ignore_ascii_case("c") && !shift {
                    self.shot_button(Btn::Copy);
                    return true;
                }
                if c.eq_ignore_ascii_case("s") && !shift {
                    self.shot_button(Btn::Download);
                    return true;
                }
            }
        }
        let step = match key {
            Key::Named(NamedKey::ArrowLeft) => (-1.0, 0.0),
            Key::Named(NamedKey::ArrowRight) => (1.0, 0.0),
            Key::Named(NamedKey::ArrowUp) => (0.0, -1.0),
            Key::Named(NamedKey::ArrowDown) => (0.0, 1.0),
            Key::Named(NamedKey::Escape) => {
                self.shot_button(Btn::Cancel);
                return true;
            }
            Key::Named(NamedKey::Enter) => {
                let choose = self
                    .shot
                    .as_deref_mut()
                    .filter(|s| s.sel.is_none() && s.preview.is_none() && s.job.is_none());
                if let Some(s) = choose {
                    s.sel = s.hover.take();
                    self.redraw();
                } else {
                    self.shot_button(Btn::Copy);
                }
                return true;
            }
            // Os atalhos do navegador continuam (e fecham a captura, se
            // trocarem de aba); o resto não chega à página congelada.
            _ => {
                return crate::shortcuts::chord_of(key, self.mods)
                    .and_then(|c| self.cfg.keymap.lookup(&c))
                    .is_none()
            }
        };
        let k = if shift { 10.0 } else { 1.0 };
        let (_, zoom, scroll, (dw, dh)) = self.shot_space();
        // 1 px da imagem final.
        let px = 1.0 / (self.scale * zoom);
        let view_h = self.geom().card.h / zoom;
        let Some(s) = self.shot.as_deref_mut() else {
            return true;
        };
        if let (Some(r), true) = (s.sel, s.job.is_none() && s.preview.is_none()) {
            let n = nudge(r, (step.0 * k * px, step.1 * k * px), ctrl, px, (dw, dh));
            s.sel = Some(n);
            // A borda que anda não some da tela.
            let edge = if ctrl || step.1 > 0.0 {
                n.bottom()
            } else {
                n.y
            };
            let to = if step.1 != 0.0 && edge > scroll + view_h {
                Some(edge - view_h)
            } else if step.1 != 0.0 && edge < scroll {
                Some(edge)
            } else {
                None
            };
            if let Some(y) = to {
                self.send_input(
                    InputEvent::ScrollTo(y.clamp(0.0, (dh - view_h).max(0.0))),
                    true,
                );
            }
            self.redraw();
        } else if s.preview.is_some() {
            self.shot_wheel_keys(step.1 * 60.0);
        }
        true
    }

    fn shot_wheel_keys(&mut self, dy: f32) {
        let r = self.shot_preview_rect();
        let mouse = std::mem::replace(&mut self.mouse, (r.x + 1.0, r.y + 1.0));
        self.shot_wheel(dy);
        self.mouse = mouse;
    }

    // ------------------------------------------------------------- captura

    pub(super) fn shot_button(&mut self, b: Btn) {
        let Some(s) = self.shot.as_deref_mut() else {
            return;
        };
        match b {
            Btn::Full => self.shot_capture(true, After::Preview),
            Btn::Visible => self.shot_capture(false, After::Preview),
            Btn::Cancel => match s.job.take() {
                // Desiste só da captura em andamento.
                Some(j) => {
                    self.shot_send(ShotCmd::Cancel(j.id));
                    self.redraw();
                }
                None => self.close_shot(),
            },
            Btn::Copy | Btn::Download => {
                let after = if b == Btn::Copy {
                    After::Copy
                } else {
                    After::Download
                };
                if let Some(p) = s.preview.take() {
                    self.shot_deliver(p.img, after);
                    self.close_shot();
                } else if s.sel.is_some() && s.job.is_none() {
                    self.shot_capture(false, after);
                }
            }
        }
    }

    /// Pede a imagem: a seleção, o que está na tela ou o documento inteiro.
    fn shot_capture(&mut self, full: bool, after: After) {
        let (card, zoom, scroll, (dw, _)) = self.shot_space();
        let s = self.scale * zoom;
        let max_thumb = (self.shot_preview_rect().w * self.scale) as u32;
        let id = SHOT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let Some(win) = self.window_id() else { return };
        let Some(shot) = self.shot.as_deref_mut() else {
            return;
        };
        if shot.job.is_some() {
            return;
        }
        let area = match (shot.sel, after) {
            (Some(r), After::Copy | After::Download) => r,
            _ => Rect::new(0.0, scroll, dw, card.h / zoom),
        };
        let x0 = (area.x * s).round().max(0.0) as u32;
        let x1 = ((area.x + area.w) * s).round() as u32;
        let columns = (!full).then_some((x0, x1.max(x0 + 1)));
        let (to, rx) = std::sync::mpsc::channel();
        let proxy = self.proxy.clone();
        let thumb = (after == After::Preview).then_some(max_thumb);
        let started = std::thread::Builder::new()
            .name("rush-shot".into())
            .spawn(move || {
                if let Some(r) = assemble(&rx, columns, thumb) {
                    let _ = proxy
                        .send_event(UserEvent::Shot(win, ShotDone::Ready(id, r.map(Arc::new))));
                }
            });
        if started.is_err() {
            return;
        }
        shot.job = Some(Job {
            id,
            after,
            full,
            to,
            got: (0, 0),
        });
        self.shot_send(ShotCmd::Capture {
            id,
            full,
            y: area.y.max(0.0),
            h: area.h,
        });
        self.redraw();
    }

    /// Mensagem do processo da página.
    pub(super) fn on_shot_event(&mut self, tab: TabId, ev: ShotEvent) {
        let host = self.host_of_tab(tab).map(|h| h.id);
        let Some(s) = self.shot.as_deref_mut() else {
            return;
        };
        if host != Some(s.host) {
            return;
        }
        match ev {
            ShotEvent::Picked { seq, rect } => {
                if seq != s.pick_seq {
                    return;
                }
                s.pick_waiting = false;
                let again = std::mem::take(&mut s.pick_again);
                if s.sel.is_none() && s.inside && !matches!(s.drag, Some(Drag::New { .. })) {
                    let r = rect.map(|r| Rect::new(r[0], r[1], r[2], r[3]));
                    if s.hover != r {
                        s.hover = r;
                        self.redraw();
                    }
                }
                if again
                    && self
                        .shot
                        .as_ref()
                        .is_some_and(|s| s.sel.is_none() && s.inside)
                {
                    let (x, y) = self.mouse;
                    self.shot_pick(x, y);
                }
            }
            mut ev => {
                let Some(j) = s.job.as_mut() else { return };
                match &ev {
                    ShotEvent::Begin { id, height, .. } if *id == j.id => j.got.1 = *height,
                    ShotEvent::Band {
                        id, width, pixels, ..
                    } if *id == j.id => j.got.0 += pixels.len() as u32 / width.max(&1),
                    ShotEvent::Done { id, .. } if *id == j.id => {}
                    _ => return,
                }
                if let ShotEvent::Band {
                    width, y, pixels, ..
                } = &mut ev
                {
                    let t = self.tabs.get_mut(tab);
                    if let Some(c) = t.and_then(|t| t.content.as_mut()) {
                        c.frames.compose_band(pixels, *width, *y);
                    }
                }
                let _ = j.to.send(ev);
                self.redraw();
            }
        }
    }

    /// Resultado de uma thread da captura.
    pub(super) fn on_shot_done(&mut self, d: ShotDone) {
        match d {
            ShotDone::Notice(title, body, error) => self.push_toast(title, body, None, error),
            ShotDone::Ready(id, r) => {
                let Some(s) = self.shot.as_deref_mut() else {
                    return;
                };
                if s.job.as_ref().map(|j| j.id) != Some(id) {
                    return;
                }
                let Some(j) = s.job.take() else { return };
                match (r, j.after) {
                    (Err(e), _) => {
                        self.push_toast("Não foi possível capturar".into(), e, None, true);
                    }
                    (Ok(img), After::Preview) => {
                        s.preview = Some(Preview {
                            img,
                            full: j.full,
                            scroll: 0.0,
                        });
                    }
                    (Ok(img), after) => {
                        self.shot_deliver(img, after);
                        self.close_shot();
                    }
                }
                self.update_cursor();
                self.redraw();
            }
        }
    }

    /// Copia ou baixa a imagem, fora da thread da janela.
    fn shot_deliver(&self, img: Arc<Captured>, after: After) {
        let t = self.tabs.active();
        let page = t.url().to_string();
        let name = file_name(&t.title, crate::json::now_secs());
        let proxy = self.proxy.clone();
        let Some(win) = self.window_id() else { return };
        let _ = std::thread::Builder::new()
            .name("rush-shot-save".into())
            .spawn(move || {
                let r = deliver(&img, after, &name, &page);
                let note = match r {
                    Ok(None) => return,
                    Ok(Some((t, b))) => ShotDone::Notice(t, b, false),
                    Err(e) => ShotDone::Notice("A captura não foi salva".into(), e, true),
                };
                let _ = proxy.send_event(UserEvent::Shot(win, note));
            });
    }

    // ------------------------------------------------------------- pintura

    /// Escurece a página, menos o destaque ou a seleção.
    pub(super) fn shot_paint_dim(&self, p: &mut Painter, card: Rect) {
        let Some(s) = self.shot.as_deref() else {
            return;
        };
        let strong = s.preview.is_some();
        let dim = Color::rgba(12, 10, 18, if strong { 178 } else { 128 });
        let hole = (!strong)
            .then(|| s.sel.or(s.hover))
            .flatten()
            .map(|r| self.shot_to_window(r).intersect(&card))
            .filter(|r| r.w > 0.0 && r.h > 0.0);
        let Some(h) = hole else {
            p.rect(card, dim);
            return;
        };
        // Bordas em px inteiros: as faixas não se sobrepõem nem deixam fresta.
        let k = p.s;
        let snap = |v: f32| (v * k).round() / k;
        let (x0, y0, x1, y1) = (snap(h.x), snap(h.y), snap(h.right()), snap(h.bottom()));
        for r in [
            Rect::new(card.x, card.y, card.w, y0 - card.y),
            Rect::new(card.x, y0, x0 - card.x, y1 - y0),
            Rect::new(x1, y0, card.right() - x1, y1 - y0),
            Rect::new(card.x, y1, card.w, card.bottom() - y1),
        ] {
            if r.w > 0.0 && r.h > 0.0 {
                p.rect(r, dim);
            }
        }
    }

    /// Contornos, alças, barra e prévia, por cima do cartão.
    pub(super) fn shot_paint(&self, p: &mut Painter, card: Rect) {
        let Some(s) = self.shot.as_deref() else {
            return;
        };
        let th = self.cfg.theme;
        let k = p.s;
        p.c.set_clip(card_px(card, k));
        if s.preview.is_none() {
            if let Some(r) = s.sel {
                self.shot_paint_selection(p, card, r, s.job.is_none());
            } else if let Some(r) = s.hover {
                let v = self.shot_to_window(r);
                stroke_box(p, v, 2.0, th.accent);
            }
        }
        let (area, buttons) = self.shot_buttons();
        if let Some(a) = area {
            panel_bg(p, a, 10.0);
        }
        if let Some(pv) = &s.preview {
            self.shot_paint_preview(p, pv);
        }
        if let (Some(j), Some(a)) = (&s.job, area) {
            let f = FontSpec::new(12.5);
            let label = if j.got.1 == 0 {
                "Preparando as imagens…"
            } else {
                "Capturando a página…"
            };
            let w = a.w - self.shot_btn_w("Cancelar") - 34.0;
            let t = p.ellipsize(label, f, w);
            p.text(a.x + 14.0, a.y + 28.0, &t, f, th.text);
            let bar = Rect::new(a.x + 14.0, a.y + 40.0, w, 5.0);
            p.rrect(bar, 2.5, th.field);
            let frac = j.got.0 as f32 / j.got.1.max(1) as f32;
            if frac > 0.0 {
                p.rrect(
                    Rect::new(bar.x, bar.y, bar.w * frac.min(1.0), bar.h),
                    2.5,
                    th.accent,
                );
            }
        }
        for b in &buttons {
            let hot = s.btn == Some(b.id);
            let (bg, ink) = if b.primary {
                (
                    ui::lerp_color(th.accent, th.text, if hot { 0.15 } else { 0.0 }),
                    th.on_accent,
                )
            } else {
                (if hot { th.active } else { th.popup }, th.text)
            };
            p.rrect(b.r, 7.0, bg);
            let ir = Rect::new(b.r.x + 11.0, b.r.y + (b.r.h - 15.0) / 2.0, 15.0, 15.0);
            icons::draw(p, b.icon, ir, ink, &IconState::IDLE, Instant::now());
            p.text_in(b.r, b.r.x + 32.0, b.label, BTN_FONT, ink);
        }
        // Dica, enquanto nada foi escolhido.
        if let (None, None, None, None, Some(a)) = (s.sel, s.drag, &s.job, &s.preview, area) {
            let f = FontSpec::new(12.0);
            let t = "Clique num elemento ou arraste para marcar uma área";
            let tw = p.measure(t, f);
            if tw + 40.0 < card.w {
                let r = Rect::new(
                    card.x + (card.w - tw) / 2.0 - 12.0,
                    a.bottom() + 8.0,
                    tw + 24.0,
                    26.0,
                );
                p.rrect(r, 13.0, Color::rgba(20, 17, 28, 225));
                p.text_in(r, r.x + 12.0, t, f, Color::rgb(0xf2, 0xf0, 0xf8));
            }
        }
        p.c.reset_clip();
    }

    fn shot_paint_selection(&self, p: &mut Painter, card: Rect, sel: Rect, handles_on: bool) {
        let th = self.cfg.theme;
        let v = self.shot_to_window(sel);
        stroke_box(p, v, 2.0, th.accent);
        if handles_on {
            for ((x, y), _) in handles(v) {
                p.circle(x, y, 6.0, Color::WHITE);
                p.circle(x, y, 4.5, th.accent);
            }
        }
        // Tamanho da imagem que vai sair.
        let (w, h) = self.shot_pixels(sel);
        let f = FontSpec::new(12.0).bold();
        let t = format!("{w} × {h} px");
        let tw = p.measure(&t, f);
        let y = if v.y - 34.0 >= card.y + 4.0 {
            v.y - 34.0
        } else {
            v.y.max(card.y) + 10.0
        };
        let x =
            v.x.clamp(card.x + 6.0, (card.right() - tw - 26.0).max(card.x + 6.0));
        let r = Rect::new(x, y, tw + 20.0, 24.0);
        p.rrect(r, 7.0, Color::rgba(20, 17, 28, 230));
        p.text_in(r, r.x + 10.0, &t, f, Color::rgb(0xf6, 0xf4, 0xfb));
    }

    /// Tamanho em px físicos de uma área em px CSS.
    fn shot_pixels(&self, r: Rect) -> (u32, u32) {
        let s = self.scale * self.active_zoom();
        let span = |a: f32, b: f32| ((b * s).round() - (a * s).round()).max(1.0) as u32;
        (span(r.x, r.right()), span(r.y, r.bottom()))
    }

    fn shot_paint_preview(&self, p: &mut Painter, pv: &Preview) {
        let th = self.cfg.theme;
        let r = self.shot_preview_rect();
        let img = &pv.img;
        let title = if pv.full {
            "Página inteira"
        } else {
            "Área visível"
        };
        let f = FontSpec::new(14.0).bold();
        p.text(r.x + 16.0, r.y + 30.0, title, f, th.text);
        let tw = p.measure(title, f);
        let small = FontSpec::new(12.0);
        let mut info = format!("{} × {} px", img.w, img.h);
        if img.wanted > img.h {
            info = format!(
                "{info} · a página tem {} px de altura e passa do limite; o fim ficou de fora",
                img.wanted
            );
        }
        let info = p.ellipsize(&info, small, r.w - tw - 46.0);
        p.text(r.x + 28.0 + tw, r.y + 30.0, &info, small, th.dim);

        let (frame, w, h) = self.shot_preview_image(img);
        p.rrect(frame, 6.0, th.field);
        let s = p.s;
        let phys = card_px(frame, s);
        let Some(t) = &img.thumb else { return };
        let x = frame.x + (frame.w - w) / 2.0;
        let y = if h < frame.h {
            frame.y + (frame.h - h) / 2.0
        } else {
            frame.y - pv.scroll
        };
        let dst = card_px(Rect::new(x, y, w, h), s);
        p.c.draw_image(t, dst, phys, &Radii::default(), 1.0);
        if h > frame.h + 0.5 {
            // Barra de rolagem da prévia.
            let th_h = (frame.h * frame.h / h).max(24.0);
            let ty = frame.y + (frame.h - th_h) * (pv.scroll / (h - frame.h)).clamp(0.0, 1.0);
            p.rrect(
                Rect::new(frame.right() - 7.0, ty + 2.0, 4.0, th_h - 4.0),
                2.0,
                Color::rgba(0, 0, 0, 110),
            );
        }
    }
}

static SHOT_ID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

/// Contorno por fora de `r` (as arestas não cobrem o conteúdo).
fn stroke_box(p: &mut Painter, r: Rect, w: f32, c: Color) {
    for q in [
        Rect::new(r.x - w, r.y - w, r.w + 2.0 * w, w),
        Rect::new(r.x - w, r.bottom(), r.w + 2.0 * w, w),
        Rect::new(r.x - w, r.y, w, r.h),
        Rect::new(r.right(), r.y, w, r.h),
    ] {
        p.rect(q, c);
    }
}

/// As oito alças de um retângulo.
fn handles(r: Rect) -> [((f32, f32), Edges); 8] {
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let e = |l, t, r, b| Edges { l, t, r, b };
    [
        ((r.x, r.y), e(true, true, false, false)),
        ((r.right(), r.y), e(false, true, true, false)),
        ((r.right(), r.bottom()), e(false, false, true, true)),
        ((r.x, r.bottom()), e(true, false, false, true)),
        ((cx, r.y), e(false, true, false, false)),
        ((r.right(), cy), e(false, false, true, false)),
        ((cx, r.bottom()), e(false, false, false, true)),
        ((r.x, cy), e(true, false, false, false)),
    ]
}

/// Retângulo entre dois cantos quaisquer.
fn span(a: (f32, f32), b: (f32, f32)) -> Rect {
    let (x, y) = (a.0.min(b.0), a.1.min(b.1));
    Rect::new(x, y, (a.0 - b.0).abs(), (a.1 - b.1).abs())
}

/// A seleção depois de arrastar até `at` (px CSS do documento `w`×`h`).
fn dragged(d: Drag, sel: Option<Rect>, at: (f32, f32), (w, h): (f32, f32)) -> Option<Rect> {
    match d {
        Drag::Press { .. } => None,
        Drag::New { from } => Some(span(from, at)),
        Drag::Move { grab } => {
            let r = sel?;
            Some(Rect::new(
                (at.0 - grab.0).clamp(0.0, (w - r.w).max(0.0)),
                (at.1 - grab.1).clamp(0.0, (h - r.h).max(0.0)),
                r.w,
                r.h,
            ))
        }
        Drag::Resize { edges, start: s } => {
            // Passar da borda oposta vira o retângulo do avesso, sem travar.
            let (ax, bx) = match (edges.l, edges.r) {
                (true, _) => (s.right(), at.0),
                (_, true) => (s.x, at.0),
                _ => (s.x, s.right()),
            };
            let (ay, by) = match (edges.t, edges.b) {
                (true, _) => (s.bottom(), at.1),
                (_, true) => (s.y, at.1),
                _ => (s.y, s.bottom()),
            };
            Some(span((ax, ay), (bx, by)))
        }
    }
}

/// Setas: move a seleção ou, com `resize`, o canto de baixo à direita.
fn nudge(r: Rect, (dx, dy): (f32, f32), resize: bool, min: f32, (w, h): (f32, f32)) -> Rect {
    if resize {
        Rect::new(
            r.x,
            r.y,
            (r.w + dx).clamp(min, (w - r.x).max(min)),
            (r.h + dy).clamp(min, (h - r.y).max(min)),
        )
    } else {
        Rect::new(
            (r.x + dx).clamp(0.0, (w - r.w).max(0.0)),
            (r.y + dy).clamp(0.0, (h - r.h).max(0.0)),
            r.w,
            r.h,
        )
    }
}

/// Px lógicos por passo da rolagem automática: mais rápido quanto mais o
/// ponteiro passa da borda.
fn edge_speed(y: f32, card: Rect) -> f32 {
    let over = if y > card.bottom() - EDGE {
        y - (card.bottom() - EDGE)
    } else if y < card.y + EDGE {
        y - (card.y + EDGE)
    } else {
        return 0.0;
    };
    (over * 0.6).clamp(-36.0, 36.0)
}

/// Junta as faixas recortando as colunas pedidas. `None` se a captura foi
/// abandonada.
fn assemble(
    rx: &Receiver<ShotEvent>,
    columns: Option<(u32, u32)>,
    thumb: Option<u32>,
) -> Option<Result<Captured, String>> {
    let mut img: Option<(Captured, u32, u32)> = None;
    loop {
        match rx.recv().ok()? {
            ShotEvent::Begin {
                width,
                height,
                wanted,
                ..
            } => {
                let (x0, x1) = columns.unwrap_or((0, width));
                let x1 = x1.min(width);
                let x0 = x0.min(x1.saturating_sub(1));
                let w = x1 - x0;
                img = Some((
                    Captured {
                        px: vec![0xffff_ffff; w as usize * height as usize],
                        w,
                        h: height,
                        wanted,
                        thumb: None,
                    },
                    width,
                    x0,
                ));
            }
            ShotEvent::Band {
                width, y, pixels, ..
            } => {
                let Some((c, full, x0)) = img.as_mut() else {
                    return Some(Err("a página mandou uma imagem fora de ordem".into()));
                };
                if width != *full {
                    return Some(Err("a página mudou de largura durante a captura".into()));
                }
                let w = c.w as usize;
                for (i, row) in pixels.chunks_exact(width as usize).enumerate() {
                    let at = (y as usize + i) * w;
                    let Some(dst) = c.px.get_mut(at..at + w) else {
                        break;
                    };
                    let from = *x0 as usize;
                    for (d, s) in dst.iter_mut().zip(&row[from..from + w]) {
                        *d = s | 0xff00_0000;
                    }
                }
            }
            ShotEvent::Done { ok, .. } => {
                let Some((mut c, ..)) = img.filter(|_| ok) else {
                    return Some(Err("a página não pôde ser desenhada".into()));
                };
                if let Some(max) = thumb {
                    c.thumb = Some(thumbnail(&c, max));
                }
                return Some(Ok(c));
            }
            ShotEvent::Picked { .. } => {}
        }
    }
}

/// Reduz pela média até a largura `max`.
fn thumbnail(c: &Captured, max: u32) -> Image {
    let w = c.w.min(max.max(1));
    let h = ((c.h as u64 * w as u64).div_ceil(c.w as u64) as u32).max(1);
    let full = Image {
        width: c.w,
        height: c.h,
        px: c.px.clone(),
    };
    if w == c.w {
        return full;
    }
    full.downscale(w, h)
}

/// Copia ou grava. Devolve o aviso para a pessoa, se houver.
fn deliver(
    c: &Captured,
    after: After,
    name: &str,
    page: &str,
) -> Result<Option<(String, String)>, String> {
    let png = rush_image::encode_png(&c.px, c.w, c.h)?;
    if after == After::Copy {
        rush_sys::clipboard_set_image(&png, &c.px, c.w, c.h).map_err(|e| e.to_string())?;
        return Ok(Some((
            "Captura copiada".into(),
            format!("{} × {} px, pronta para colar", c.w, c.h),
        )));
    }
    // O aviso de conclusão é o dos downloads.
    crate::downloads::save_generated(name, "image/png", page, &png).map(|_| None)
}

/// `Título da página 2026-12-21 22.10.05.png`.
fn file_name(title: &str, now: u64) -> String {
    let clean: String = title
        .chars()
        .map(|c| if matches!(c, '/' | '\\') { '-' } else { c })
        .take(100)
        .collect();
    let clean = clean.trim();
    let title = if clean.is_empty() { "Captura" } else { clean };
    let local = crate::history::local_secs(now);
    let (y, m, d) = crate::history::civil(local.div_euclid(86_400));
    let t = local.rem_euclid(86_400);
    let name = format!(
        "{title} {y:04}-{m:02}-{d:02} {:02}.{:02}.{:02}.png",
        t / 3600,
        t / 60 % 60,
        t % 60
    );
    crate::downloads::sanitize_filename(&name)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: (f32, f32) = (1000.0, 5000.0);

    #[test]
    fn resize_flips_past_the_opposite_edge() {
        let start = Rect::new(100.0, 100.0, 50.0, 40.0);
        let e = Edges {
            l: true,
            t: true,
            ..Edges::default()
        };
        let d = Drag::Resize { edges: e, start };
        assert_eq!(
            dragged(d, Some(start), (90.0, 80.0), DOC),
            Some(Rect::new(90.0, 80.0, 60.0, 60.0))
        );
        assert_eq!(
            dragged(d, Some(start), (170.0, 160.0), DOC),
            Some(Rect::new(150.0, 140.0, 20.0, 20.0))
        );
        // Só a borda direita: a altura fica.
        let e = Edges {
            r: true,
            ..Edges::default()
        };
        assert_eq!(
            dragged(Drag::Resize { edges: e, start }, None, (300.0, 0.0), DOC),
            Some(Rect::new(100.0, 100.0, 200.0, 40.0))
        );
    }

    #[test]
    fn move_and_nudge_stay_inside_the_document() {
        let r = Rect::new(10.0, 10.0, 100.0, 100.0);
        let d = Drag::Move { grab: (5.0, 5.0) };
        assert_eq!(
            dragged(d, Some(r), (2000.0, -50.0), DOC),
            Some(Rect::new(900.0, 0.0, 100.0, 100.0))
        );
        assert_eq!(
            nudge(r, (-50.0, 1.0), false, 1.0, DOC),
            Rect::new(0.0, 11.0, 100.0, 100.0)
        );
        assert_eq!(
            nudge(r, (-500.0, 10.0), true, 1.0, DOC),
            Rect::new(10.0, 10.0, 1.0, 110.0)
        );
    }

    #[test]
    fn auto_scroll_only_near_the_edges() {
        let card = Rect::new(0.0, 100.0, 800.0, 600.0);
        assert_eq!(edge_speed(400.0, card), 0.0);
        assert!(edge_speed(110.0, card) < 0.0);
        assert!(edge_speed(690.0, card) > 0.0);
        assert_eq!(edge_speed(5000.0, card), 36.0);
    }

    #[test]
    fn bands_are_cropped_and_joined() {
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(ShotEvent::Begin {
            id: 1,
            width: 4,
            height: 3,
            top: 0,
            wanted: 9,
        })
        .unwrap();
        let row = |y: u32| (0..4).map(|x| y * 16 + x).collect::<Vec<u32>>();
        tx.send(ShotEvent::Band {
            id: 1,
            width: 4,
            y: 0,
            pixels: [row(0), row(1)].concat(),
        })
        .unwrap();
        tx.send(ShotEvent::Band {
            id: 1,
            width: 4,
            y: 2,
            pixels: row(2),
        })
        .unwrap();
        tx.send(ShotEvent::Done { id: 1, ok: true }).unwrap();
        let c = assemble(&rx, Some((1, 3)), Some(1)).unwrap().unwrap();
        assert_eq!((c.w, c.h, c.wanted), (2, 3, 9));
        let low: Vec<u32> = c.px.iter().map(|p| p & 0xff_ffff).collect();
        assert_eq!(low, [1, 2, 17, 18, 33, 34]);
        assert!(c.px.iter().all(|p| p >> 24 == 255));
        assert_eq!(c.thumb.map(|t| t.width), Some(1));
        // Canal fechado: abandonada.
        drop(tx);
        assert!(assemble(&rx, None, None).is_none());
    }

    #[test]
    fn file_names_are_safe_and_dated() {
        let n = file_name("Notícias: hoje / agora?", 1_700_000_000);
        assert!(n.starts_with("Notícias hoje - agora "), "{n}");
        assert!(n.ends_with(".png"));
        assert!(file_name("  ", 0).starts_with("Captura "));
        assert!(file_name(&"x".repeat(500), 0).chars().count() < 140);
    }
}
