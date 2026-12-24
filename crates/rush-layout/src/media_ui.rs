//! Controles próprios do `<video controls>` e do `<audio controls>`.
//!
//! O `rush-webapi` guarda aqui o que a pessoa vê ([`MediaUi`]) e usa a mesma
//! geometria ([`place`]) para saber em que parte ela clicou. Nada disto é
//! DOM: a página não enxerga os controles nem os confunde com os dela.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use rush_dom::{Document, NodeId, Ns};
use rush_gfx::{
    family, feature, Color, DisplayItem, FontSpec, Gradient, GradientKind, Image, Radii, Rect,
};

use super::{svg_raster, Lay};

/// Lado de um botão e o do desenho dentro dele.
const BTN: f32 = 32.0;
const ICON: f32 = 20.0;
const PAD: f32 = 8.0;
const VOLUME_W: f32 = 56.0;
/// Menor linha do tempo em que ainda dá para mirar.
const MIN_TRACK: f32 = 48.0;
/// Daqui para cima a linha do tempo do vídeo tem uma fileira só dela.
const TWO_ROWS: (f32, f32) = (140.0, 90.0);

/// O que um elemento de mídia mostra nos controles.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaUi {
    pub time: f64,
    /// 0 antes dos metadados; infinita numa transmissão ao vivo.
    pub duration: f64,
    pub paused: bool,
    pub ended: bool,
    pub muted: bool,
    pub volume: f32,
    /// Trechos já carregados, em segundos.
    pub buffered: Vec<(f64, f64)>,
    /// 0 escondido, 1 inteiro.
    pub alpha: f32,
    /// Parte sob o ponteiro.
    pub hover: Option<Part>,
    /// Ponto da linha do tempo sob o ponteiro, de 0 a 1.
    pub aim: Option<f32>,
    /// O volume acabou de mudar pelo teclado: mostra a barra dele.
    pub volume_open: bool,
    pub fullscreen: bool,
    /// Há legenda para escolher; `Some(true)` com uma ligada.
    pub captions: Option<bool>,
    /// Pode ir para a janela flutuante; `Some(true)` se já está nela.
    pub pip: Option<bool>,
}

impl Default for MediaUi {
    fn default() -> Self {
        MediaUi {
            time: 0.0,
            duration: 0.0,
            paused: true,
            ended: false,
            muted: false,
            volume: 1.0,
            buffered: Vec::new(),
            alpha: 1.0,
            hover: None,
            aim: None,
            volume_open: false,
            fullscreen: false,
            captions: None,
            pip: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Play,
    Mute,
    Volume,
    Track,
    Captions,
    /// Velocidade (e as legendas, quando o botão delas não cabe).
    Settings,
    Pip,
    Fullscreen,
}

thread_local! {
    static AWAY: Cell<Option<NodeId>> = const { Cell::new(None) };
    static SHOWN: RefCell<rush_dom::NodeMap<Rc<MediaUi>>> = RefCell::new(Default::default());
}

/// Troca (ou esquece, com `None`) o que os controles de `node` mostram.
/// Devolve se mudou.
pub fn show(node: NodeId, ui: Option<MediaUi>) -> bool {
    SHOWN.with(|m| {
        let mut m = m.borrow_mut();
        match ui {
            Some(ui) => {
                let same = m.get(&node).is_some_and(|old| **old == ui);
                if !same {
                    m.insert(node, Rc::new(ui));
                }
                !same
            }
            None => m.remove(&node).is_some(),
        }
    })
}

/// O que os controles de `node` mostram agora.
pub fn shown(node: NodeId) -> Rc<MediaUi> {
    SHOWN.with(|m| m.borrow().get(&node).cloned().unwrap_or_default())
}

/// O vídeo que está na janela flutuante: no lugar dele, um aviso.
pub fn set_away(node: Option<NodeId>) {
    AWAY.with(|a| a.set(node));
}

pub(crate) fn is_away(node: NodeId) -> bool {
    AWAY.with(|a| a.get() == Some(node))
}

/// Altura do pé do vídeo `node` coberta pelos controles à vista.
pub(crate) fn covered(node: NodeId, content: Rect) -> f32 {
    SHOWN.with(|m| {
        m.borrow()
            .get(&node)
            .map_or(0.0, |ui| place(content, true, ui).bar.h * ui.alpha)
    })
}

// --------------------------------------------------------------- geometria

/// Onde fica cada parte. O que não coube não está na lista.
#[derive(Clone, Debug, PartialEq)]
pub struct Controls {
    pub bar: Rect,
    pub parts: Vec<(Part, Rect)>,
    pub time: Option<Rect>,
}

impl Controls {
    pub fn rect(&self, p: Part) -> Option<Rect> {
        self.parts.iter().find(|(q, _)| *q == p).map(|(_, r)| *r)
    }

    /// A parte no ponto. A linha do tempo e a do volume são finas: valem
    /// também um pouco acima e abaixo.
    pub fn hit(&self, x: f32, y: f32) -> Option<Part> {
        self.parts
            .iter()
            .find(|(p, r)| match p {
                Part::Track | Part::Volume => {
                    let half = r.h / 2.0 + 7.0;
                    x >= r.x - 4.0 && x <= r.right() + 4.0 && (y - (r.y + r.h / 2.0)).abs() <= half
                }
                _ => r.contains(x, y),
            })
            .map(|(p, _)| *p)
    }

    /// Ponto `x` numa das barras, de 0 a 1.
    pub fn fraction(&self, p: Part, x: f32) -> Option<f32> {
        let r = self.rect(p).filter(|r| r.w >= 1.0)?;
        Some(((x - r.x) / r.w).clamp(0.0, 1.0))
    }
}

/// `1:05`, `1:02:05`. Sem número, `0:00`.
pub fn clock(secs: f64) -> String {
    let t = if secs.is_finite() { secs.max(0.0) } else { 0.0 } as u64;
    let (h, m, s) = (t / 3600, t / 60 % 60, t % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

fn time_label(ui: &MediaUi) -> String {
    if ui.duration == f64::INFINITY {
        return "Ao vivo".into();
    }
    // Na linha única não há onde pôr a dica: o tempo mirado entra no lugar.
    format!("{} / {}", clock(ui.time), clock(ui.duration))
}

/// Largura reservada para o tempo: a da duração duas vezes, para os botões
/// não andarem enquanto toca.
fn time_width(ui: &MediaUi) -> f32 {
    if ui.duration == f64::INFINITY {
        return 52.0;
    }
    let one = clock(ui.duration).len().max(clock(ui.time).len()) as f32 * 6.6;
    one * 2.0 + 18.0
}

fn mid(row: Rect, x: f32, w: f32, h: f32) -> Rect {
    Rect::new(x, row.y + (row.h - h) / 2.0, w, h)
}

/// Distribui os controles em `content`, do mais ao menos importante, até o
/// espaço acabar: tocar, tela cheia, som, tempo, legendas, ajustes,
/// janela flutuante, volume.
pub fn place(content: Rect, video: bool, ui: &MediaUi) -> Controls {
    let two = video && content.w >= TWO_ROWS.0 && content.h >= TWO_ROWS.1;
    let bar_h = match (video, two) {
        (true, true) => 58.0,
        (true, false) => 40.0f32.min(content.h),
        _ => content.h,
    };
    let bar = Rect::new(content.x, content.bottom() - bar_h, content.w, bar_h);
    let pad = if content.w < 120.0 { 2.0 } else { PAD };
    let row = if two {
        Rect::new(bar.x, bar.bottom() - 38.0, bar.w, 36.0)
    } else {
        bar
    };
    let btn = BTN.min(row.h);
    let live = ui.duration == f64::INFINITY;
    let track = !live && ui.duration.is_finite() && ui.duration > 0.0;
    let volume_wanted =
        ui.volume_open || matches!(ui.hover, Some(Part::Mute | Part::Volume)) && !ui.muted;

    let mut left = row.w - 2.0 * pad;
    let mut fits = |w: f32| {
        let ok = left >= w;
        if ok {
            left -= w;
        }
        ok
    };
    let play = fits(btn.min(row.w));
    let full = video && fits(btn);
    let mute = fits(btn);
    // Na linha única, a linha do tempo vem antes do texto e dos menus.
    let one_line = !two && fits(MIN_TRACK + 16.0);
    let time_w = time_width(ui);
    let time = fits(time_w);
    let captions = ui.captions.is_some() && fits(btn);
    let settings = fits(btn);
    let pip = ui.pip.is_some() && fits(btn);
    let volume_w = VOLUME_W + 14.0;
    let roomy = fits(volume_w + if two { 0.0 } else { 60.0 });
    // Sem lugar fixo, a barra do volume toma o do tempo enquanto é usada.
    let volume = mute && (roomy || volume_wanted && time && time_w >= volume_w);
    let time = time && (roomy || !volume);

    let mut out = Controls {
        bar,
        parts: Vec::new(),
        time: None,
    };
    let mut x = row.x + pad;
    let mut end = row.right() - pad;
    if play {
        out.parts.push((Part::Play, mid(row, x, btn, btn)));
        x += btn;
    }
    let mut from_end = |on: bool, p: Part, out: &mut Controls| {
        if on {
            end -= btn;
            out.parts.push((p, mid(row, end, btn, btn)));
        }
    };
    from_end(full, Part::Fullscreen, &mut out);
    from_end(pip, Part::Pip, &mut out);
    from_end(settings, Part::Settings, &mut out);
    from_end(captions, Part::Captions, &mut out);
    // No áudio e no vídeo baixo o som fica à direita da linha do tempo.
    if two {
        if mute {
            out.parts.push((Part::Mute, mid(row, x, btn, btn)));
            x += btn;
        }
        if volume {
            out.parts
                .push((Part::Volume, mid(row, x + 4.0, VOLUME_W, 4.0)));
            x += volume_w;
        }
        if time {
            out.time = Some(mid(row, x + 6.0, time_w - 6.0, 16.0));
        }
        if track {
            let w = bar.w - 2.0 * (pad + 4.0);
            out.parts.push((
                Part::Track,
                Rect::new(bar.x + pad + 4.0, bar.y + 8.0, w, 4.0),
            ));
        }
    } else {
        if volume {
            end -= volume_w;
            out.parts
                .push((Part::Volume, mid(row, end + 4.0, VOLUME_W, 4.0)));
        }
        from_end_mute(mute, &mut end, btn, row, &mut out);
        if time {
            out.time = Some(mid(row, x + 4.0, time_w - 6.0, 16.0));
            x += time_w;
        }
        let w = end - x - 16.0;
        if one_line && track && w >= MIN_TRACK - 1.0 {
            out.parts.push((Part::Track, mid(row, x + 8.0, w, 4.0)));
        }
    }
    out
}

fn from_end_mute(on: bool, end: &mut f32, btn: f32, row: Rect, out: &mut Controls) {
    if on {
        *end -= btn;
        out.parts.push((Part::Mute, mid(row, *end, btn, btn)));
    }
}

// ---------------------------------------------------------------- desenhos

/// Desenhos na grade de 24×24 dos ícones do navegador (`icons.rs`): traço de
/// 1,6 com pontas redondas e miolo no segundo tom.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u64)]
pub enum Glyph {
    Play = 1,
    Pause,
    Replay,
    Loud,
    Quiet,
    Muted,
    Captions,
    CaptionsOn,
    Settings,
    Fullscreen,
    ExitFullscreen,
    /// Sair para a janela flutuante; voltar dela para a aba.
    Pip,
    ExitPip,
    Back10,
    Close,
}

const SPEAKER: &str = "M4.6 9.2H7.4L11.4 5.6Q12.6 4.7 12.6 6.2V17.8Q12.6 19.3 11.4 18.4L7.4 14.8\
    H4.6Q3.4 14.8 3.4 13.6V10.4Q3.4 9.2 4.6 9.2Z";
const WAVE_1: &str = "M15.28 9.03A4 4 0 0 1 15.28 14.97";
const WAVE_2: &str = "M17.69 6.35A7.6 7.6 0 0 1 17.69 17.65";
const PIP_BOX: &str =
    "M15 13.4H19.4Q21 13.4 21 15V17.4Q21 19 19.4 19H15Q13.4 19 13.4 17.4V15Q13.4 13.4 15 13.4Z";
const CC_BOX: &str = "M6.6 5H17.4Q21 5 21 8.6V15.4Q21 19 17.4 19H6.6Q3 19 3 15.4V8.6Q3 5 6.6 5Z";
const CC_TEXT: &str = "M6.8 11H9M11.8 11H17.2M6.8 14.8H12.2M15 14.8H17.2";

impl Glyph {
    /// Caminhos: (traço, opacidade do miolo, com contorno).
    fn paths(self) -> Vec<(String, f32, bool)> {
        let line = |d: &str| (d.to_string(), 0.0, true);
        let body = |d: &str| (d.to_string(), 0.16, true);
        let solid = |d: &str| (d.to_string(), 1.0, true);
        match self {
            Glyph::Play => vec![solid(
                "M8 6.4Q8 4.8 9.4 5.6L18.2 10.9Q19.8 12 18.2 13.1L9.4 18.4Q8 19.2 8 17.6Z",
            )],
            Glyph::Pause => vec![
                solid("M7.6 5.8H9.2V18.2H7.6Z"),
                solid("M14.8 5.8H16.4V18.2H14.8Z"),
            ],
            Glyph::Replay => vec![
                line("M12 3.8A8.2 8.2 0 1 0 20.2 12"),
                line("M12 3.8Q15.6 3.8 18.2 6.5L20 8.4M20 3.8V8.4H15.4"),
            ],
            Glyph::Loud => vec![body(SPEAKER), line(WAVE_1), line(WAVE_2)],
            Glyph::Quiet => vec![body(SPEAKER), line(WAVE_1)],
            Glyph::Muted => vec![body(SPEAKER), line("M16.2 9.6L21 14.4M21 9.6L16.2 14.4")],
            Glyph::Captions => vec![line(CC_BOX), line(CC_TEXT)],
            Glyph::CaptionsOn => {
                vec![(CC_BOX.to_string(), 0.38, true), line(CC_TEXT)]
            }
            Glyph::Settings => {
                // A engrenagem de `icons.rs`: oito dentes numa curva só.
                let mut d = String::new();
                for i in 0..96 {
                    let a = (i as f32 * 3.75).to_radians();
                    let r = 8.3 + 1.35 * ((a * 8.0).cos() * 3.2 - 0.5).tanh();
                    let op = if i == 0 { 'M' } else { 'L' };
                    d.push_str(&format!(
                        "{op}{:.2} {:.2}",
                        12.0 + r * a.sin(),
                        12.0 - r * a.cos()
                    ));
                }
                d.push('Z');
                vec![
                    (d, 0.16, true),
                    line("M9 12A3 3 0 1 0 15 12A3 3 0 1 0 9 12Z"),
                ]
            }
            Glyph::Fullscreen => vec![line(
                "M4 9V6.2Q4 4 6.2 4H9M15 4H17.8Q20 4 20 6.2V9M20 15V17.8Q20 20 17.8 20H15\
                 M9 20H6.2Q4 20 4 17.8V15",
            )],
            Glyph::ExitFullscreen => vec![line(
                "M9 4V6.8Q9 9 6.8 9H4M20 9H17.2Q15 9 15 6.8V4M15 20V17.2Q15 15 17.2 15H20\
                 M4 15H6.8Q9 15 9 17.2V20",
            )],
            Glyph::Pip => vec![
                line("M21 11V8.2Q21 5 17.8 5H6.2Q3 5 3 8.2V15.8Q3 19 6.2 19H10"),
                body(PIP_BOX),
            ],
            Glyph::ExitPip => vec![
                line("M21 11V8.2Q21 5 17.8 5H6.2Q3 5 3 8.2V15.8Q3 19 6.2 19H10"),
                line(PIP_BOX),
                line("M12 11.6L7.4 8.4M7.2 11.8V8.2H11"),
            ],
            Glyph::Back10 => vec![
                line("M12 3.8A8.2 8.2 0 1 1 3.8 12"),
                line("M12 3.8Q8.4 3.8 5.8 6.5L4 8.4M4 3.8V8.4H8.6"),
                line("M8.6 10.4L10 9.6V14.6M14.2 9.6Q12.4 9.6 12.4 12.1Q12.4 14.6 14.2 14.6Q16 14.6 16 12.1Q16 9.6 14.2 9.6Z"),
            ],
            Glyph::Close => vec![line("M6.5 6.5L17.5 17.5M17.5 6.5L6.5 17.5")],
        }
    }

    /// O desenho pronto, também para a janela flutuante.
    pub fn image(self, c: Color) -> Arc<Image> {
        // Ao dobro do tamanho, como os `<svg>` da página.
        let px = (ICON * 2.0) as u32;
        let key = (
            0x6d69_6469_6100 + self as u64,
            px,
            px,
            u32::from_be_bytes([c.r, c.g, c.b, c.a]),
        );
        svg_raster(key, || {
            let mut doc = Document::new();
            let svg = doc.create_element_ns("svg", Ns::Svg);
            doc.append(NodeId::ROOT, svg);
            doc.set_attr(svg, "viewBox", "0 0 24 24");
            for (d, fill, stroke) in self.paths() {
                let p = doc.create_element_ns("path", Ns::Svg);
                doc.append(svg, p);
                doc.set_attr(p, "d", &d);
                if fill > 0.0 {
                    doc.set_attr(p, "fill", "currentColor");
                    doc.set_attr(p, "fill-opacity", &fill.to_string());
                } else {
                    doc.set_attr(p, "fill", "none");
                }
                if stroke {
                    doc.set_attr(p, "stroke", "currentColor");
                    doc.set_attr(p, "stroke-width", "1.6");
                    doc.set_attr(p, "stroke-linecap", "round");
                    doc.set_attr(p, "stroke-linejoin", "round");
                }
            }
            rush_svg::rasterize(&doc, svg, px, px, c)
        })
    }
}

fn font(size: f32) -> FontSpec {
    let mut f = FontSpec::new(size);
    f.families[0] = family::UI_SANS_SERIF;
    // Algarismos da mesma largura: o tempo não treme.
    f.features.mask |= feature::TNUM;
    f
}

/// Cores dos controles sobre `video` ou, no áudio, sobre a página.
struct Tints {
    ink: Color,
    rail: Color,
    loaded: Color,
    glow: Color,
    accent: Color,
}

impl Lay<'_> {
    pub(crate) fn paint_media_controls(
        &mut self,
        node: NodeId,
        content: Rect,
        radii: Radii,
        video: bool,
        dark: bool,
    ) {
        let ui = shown(node);
        if ui.alpha <= 0.0 || content.w < 8.0 || content.h < 8.0 {
            return;
        }
        let c = place(content, video, &ui);
        let outer = self.alpha;
        self.alpha *= ui.alpha;
        let over = video || dark;
        let t = Tints {
            ink: if over {
                Color::WHITE
            } else {
                Color::rgb(0x2a, 0x2d, 0x33)
            },
            rail: if over {
                Color::rgba(255, 255, 255, 70)
            } else {
                Color::rgba(0, 0, 0, 40)
            },
            loaded: if over {
                Color::rgba(255, 255, 255, 120)
            } else {
                Color::rgba(0, 0, 0, 60)
            },
            glow: if over {
                Color::rgba(255, 255, 255, 38)
            } else {
                Color::rgba(0, 0, 0, 20)
            },
            accent: if over {
                Color::rgb(0xa5, 0x8c, 0xf6)
            } else {
                Color::rgb(0x6b, 0x4c, 0xd6)
            },
        };
        self.paint_media_ground(content, &c, radii, video, dark);
        for &(p, r) in &c.parts {
            let hot = ui.hover == Some(p);
            match p {
                Part::Track => self.paint_media_track(r, &ui, &t, hot),
                Part::Volume => {
                    let v = if ui.muted { 0.0 } else { ui.volume };
                    self.paint_rail(r, &[], v, &t, hot || ui.volume_open);
                }
                _ => self.paint_media_button(p, r, &ui, &t, hot),
            }
        }
        if let Some(r) = c.time {
            let one_line = !video || c.rect(Part::Track).is_some_and(|k| k.y > r.y);
            let aim = ui.aim.filter(|_| one_line);
            let (text, color) = match aim {
                Some(a) => (clock(f64::from(a) * ui.duration), t.accent),
                None => (time_label(&ui), t.ink),
            };
            self.push(DisplayItem::Text {
                x: r.x,
                baseline: r.y + 12.4,
                text: text.into(),
                font: font(12.0),
                color,
            });
        }
        if let (true, Some(a), Some(r)) = (video, ui.aim, c.rect(Part::Track)) {
            self.paint_media_tip(content, r, f64::from(a) * ui.duration, a);
        }
        self.alpha = outer;
    }

    /// No lugar do vídeo que está na janela flutuante.
    pub(crate) fn paint_away(&mut self, content: Rect, radii: Radii) {
        self.push(DisplayItem::RoundRect {
            rect: content,
            radii,
            color: Color::rgb(0x17, 0x19, 0x1e),
        });
        let ink = Color::rgb(0xc9, 0xcc, 0xd4);
        let (cx, cy) = (content.x + content.w / 2.0, content.y + content.h / 2.0);
        let text = "Reproduzindo em picture-in-picture";
        let f = font(13.0);
        let w = self.m.advance(text, &f);
        let words = w + 16.0 <= content.w && content.h >= 150.0;
        let k = 32.0f32.min(content.w).min(content.h);
        let at = Rect::new(cx - k / 2.0, cy - k / if words { 1.0 } else { 2.0 }, k, k);
        self.push(DisplayItem::Image {
            rect: at,
            clip: at,
            radii: Radii::ZERO,
            image: Glyph::Pip.image(ink),
            alpha: 1.0,
        });
        if words {
            self.push(DisplayItem::Text {
                x: cx - w / 2.0,
                baseline: cy + 22.0,
                text: text.into(),
                font: f,
                color: ink,
            });
        }
    }

    /// Fundo: um degradê que deixa ver o vídeo ou a cápsula do áudio.
    fn paint_media_ground(
        &mut self,
        content: Rect,
        c: &Controls,
        radii: Radii,
        video: bool,
        dark: bool,
    ) {
        if !video {
            self.push(DisplayItem::RoundRect {
                rect: content,
                radii: if radii.is_zero() {
                    Radii::uniform((content.h / 2.0).min(20.0))
                } else {
                    radii
                },
                color: if dark {
                    Color::rgb(0x2b, 0x2e, 0x35)
                } else {
                    Color::rgb(0xee, 0xf0, 0xf3)
                },
            });
            return;
        }
        let h = (c.bar.h + 36.0).min(content.h);
        let rect = Rect::new(content.x, content.bottom() - h, content.w, h);
        self.push(DisplayItem::Gradient {
            rect,
            clip: rect,
            radii: Radii {
                x: [0.0, 0.0, radii.x[2], radii.x[3]],
                y: [0.0, 0.0, radii.y[2], radii.y[3]],
            },
            gradient: Arc::new(Gradient {
                kind: GradientKind::Linear { angle: 180.0 },
                stops: vec![
                    (Color::rgba(0, 0, 0, 0), 0.0),
                    (Color::rgba(0, 0, 0, 105), 0.45),
                    (Color::rgba(0, 0, 0, 190), 1.0),
                ],
                repeating: false,
            }),
            alpha: 1.0,
        });
    }

    fn paint_media_button(&mut self, p: Part, r: Rect, ui: &MediaUi, t: &Tints, hot: bool) {
        let g = match p {
            Part::Play if ui.ended => Glyph::Replay,
            Part::Play if ui.paused => Glyph::Play,
            Part::Play => Glyph::Pause,
            Part::Mute if ui.muted || ui.volume <= 0.0 => Glyph::Muted,
            Part::Mute if ui.volume < 0.5 => Glyph::Quiet,
            Part::Mute => Glyph::Loud,
            Part::Captions if ui.captions == Some(true) => Glyph::CaptionsOn,
            Part::Captions => Glyph::Captions,
            Part::Pip if ui.pip == Some(true) => Glyph::ExitPip,
            Part::Pip => Glyph::Pip,
            Part::Fullscreen if ui.fullscreen => Glyph::ExitFullscreen,
            Part::Fullscreen => Glyph::Fullscreen,
            Part::Settings | Part::Track | Part::Volume => Glyph::Settings,
        };
        if hot {
            self.push(DisplayItem::RoundRect {
                rect: r.inset(1.0),
                radii: Radii::uniform(9.0),
                color: t.glow,
            });
        }
        let k = ICON.min(r.h - 4.0);
        let at = Rect::new(r.x + (r.w - k) / 2.0, r.y + (r.h - k) / 2.0, k, k);
        self.push(DisplayItem::Image {
            rect: at,
            clip: at,
            radii: Radii::ZERO,
            image: g.image(t.ink),
            alpha: 1.0,
        });
    }

    fn paint_media_track(&mut self, r: Rect, ui: &MediaUi, t: &Tints, hot: bool) {
        let of = |s: f64| (s / ui.duration).clamp(0.0, 1.0) as f32;
        let loaded: Vec<(f32, f32)> = ui.buffered.iter().map(|b| (of(b.0), of(b.1))).collect();
        self.paint_rail(r, &loaded, of(ui.time), t, hot || ui.aim.is_some());
    }

    /// Trilho, trechos carregados, parte tocada e a bolinha.
    fn paint_rail(&mut self, r: Rect, loaded: &[(f32, f32)], at: f32, t: &Tints, hot: bool) {
        let r = if hot {
            Rect::new(r.x, r.y - 1.0, r.w, r.h + 2.0)
        } else {
            r
        };
        let mut span = |a: f32, b: f32, color: Color| {
            let rect = Rect::new(r.x + r.w * a, r.y, r.w * (b - a), r.h);
            if rect.w > 0.4 {
                self.push(DisplayItem::RoundRect {
                    rect,
                    radii: Radii::uniform(r.h / 2.0),
                    color,
                });
            }
        };
        span(0.0, 1.0, t.rail);
        for &(a, b) in loaded {
            span(a, b, t.loaded);
        }
        span(0.0, at, t.accent);
        let k = if hot { 6.5 } else { 5.0 };
        self.push(DisplayItem::RoundRect {
            rect: Rect::new(r.x + r.w * at - k, r.y + r.h / 2.0 - k, k * 2.0, k * 2.0),
            radii: Radii::uniform(k),
            color: if hot { t.ink } else { t.accent },
        });
    }

    /// Dica com o tempo do ponto mirado, acima da linha.
    fn paint_media_tip(&mut self, content: Rect, track: Rect, secs: f64, at: f32) {
        let text = clock(secs);
        let f = font(12.0);
        let tw = self.m.advance(&text, &f);
        let w = tw + 14.0;
        let y = track.y - 32.0;
        if y < content.y || w > content.w {
            return;
        }
        let x = (track.x + track.w * at - w / 2.0).clamp(
            content.x + 4.0,
            (content.right() - w - 4.0).max(content.x + 4.0),
        );
        self.push(DisplayItem::RoundRect {
            rect: Rect::new(x, y, w, 22.0),
            radii: Radii::uniform(7.0),
            color: Color::rgba(20, 22, 27, 235),
        });
        self.push(DisplayItem::Text {
            x: x + 7.0,
            baseline: y + 15.4,
            text: text.into(),
            font: f,
            color: Color::WHITE,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ui() -> MediaUi {
        MediaUi {
            duration: 65.0,
            captions: Some(false),
            pip: Some(false),
            ..MediaUi::default()
        }
    }

    fn has(c: &Controls) -> Vec<Part> {
        c.parts.iter().map(|p| p.0).collect()
    }

    #[test]
    fn wide_video_has_everything_and_nothing_overlaps() {
        let c = place(Rect::new(10.0, 20.0, 640.0, 360.0), true, &ui());
        for p in [
            Part::Play,
            Part::Mute,
            Part::Volume,
            Part::Track,
            Part::Captions,
            Part::Settings,
            Part::Pip,
            Part::Fullscreen,
        ] {
            assert!(c.rect(p).is_some(), "{p:?}");
        }
        assert!(c.time.is_some());
        overlaps(&c);
    }

    fn overlaps(c: &Controls) {
        let mut all: Vec<Rect> = c.parts.iter().map(|p| p.1).collect();
        all.extend(c.time);
        for (i, a) in all.iter().enumerate() {
            assert!(a.x >= c.bar.x && a.right() <= c.bar.right() + 0.5, "{a:?}");
            for b in &all[i + 1..] {
                assert!(a.intersect(b).is_empty(), "{a:?} sobre {b:?}");
            }
        }
    }

    #[test]
    fn narrow_video_drops_the_least_important_first() {
        let mut last = usize::MAX;
        for w in [640.0, 300.0, 220.0, 160.0, 110.0, 70.0, 36.0] {
            for video in [true, false] {
                let c = place(Rect::new(0.0, 0.0, w, 200.0), video, &ui());
                overlaps(&c);
                assert!(has(&c).contains(&Part::Play), "{w}");
                if video {
                    assert!(c.parts.len() <= last, "{w}");
                    last = c.parts.len();
                }
            }
        }
        let c = place(Rect::new(0.0, 0.0, 110.0, 200.0), true, &ui());
        assert!(c.rect(Part::Fullscreen).is_some());
        assert!(c.rect(Part::Settings).is_none());
    }

    #[test]
    fn volume_takes_the_place_of_the_time_when_short_of_room() {
        let mut u = ui();
        let r = Rect::new(0.0, 0.0, 260.0, 200.0);
        let c = place(r, true, &u);
        assert!(c.rect(Part::Volume).is_none() && c.time.is_some());
        u.hover = Some(Part::Mute);
        let c = place(r, true, &u);
        assert!(c.rect(Part::Volume).is_some() && c.time.is_none());
        overlaps(&c);
    }

    #[test]
    fn no_line_without_a_known_duration() {
        for d in [f64::INFINITY, 0.0] {
            let u = MediaUi {
                duration: d,
                ..MediaUi::default()
            };
            let c = place(Rect::new(0.0, 0.0, 640.0, 360.0), true, &u);
            assert!(c.rect(Part::Track).is_none());
        }
    }

    #[test]
    fn clock_grows_with_the_hours() {
        assert_eq!(clock(f64::NAN), "0:00");
        assert_eq!(clock(65.9), "1:05");
        assert_eq!(clock(3725.0), "1:02:05");
    }

    #[test]
    fn every_drawing_paints_something() {
        for g in [
            Glyph::Play,
            Glyph::Pause,
            Glyph::Replay,
            Glyph::Loud,
            Glyph::Quiet,
            Glyph::Muted,
            Glyph::Captions,
            Glyph::CaptionsOn,
            Glyph::Settings,
            Glyph::Fullscreen,
            Glyph::ExitFullscreen,
            Glyph::Pip,
            Glyph::ExitPip,
            Glyph::Back10,
            Glyph::Close,
        ] {
            let img = g.image(Color::WHITE);
            let on = img.px.iter().filter(|p| **p >> 24 > 128).count();
            assert!(on > 40, "{:?} vazio", g as u64);
        }
    }
}
