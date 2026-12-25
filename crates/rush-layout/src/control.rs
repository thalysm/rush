//! Controles de formulário: o que cada um mostra, o tamanho que pede e o
//! desenho. As linhas de um campo de texto e as partes de uma data saem
//! daqui também para quem edita ([`field_geom`]): o clique cai no caractere
//! que a pessoa vê.

use crate::inline::break_options;
use crate::{tag_of, Lay, ScrollBox, TagProp};
use rush_dom::{Document, ElementData, NodeId};
use rush_forms::{color, number, Draft, Kind, Seg};
use rush_gfx::{Color, DisplayItem, Filter, FontSpec, Radii, Rect, TextMeasurer};
use rush_style::{
    fields, ComputedStyle, Display, Len, LineHeight, PseudoElement, Styles, TextAlign, BOTTOM,
    LEFT, RIGHT, TOP,
};
use rush_unicode::linebreak::{self, Break};

/// Barra de rolagem de uma `<textarea>` e coluna das setas de um número.
const BAR_W: f32 = 15.0;
/// Espaço da seta de um `<select>` e recuo do texto dele.
const SELECT_ARROW: f32 = 20.0;
const SELECT_PAD: f32 = 4.0;
const SELECTION: Color = crate::selection::COLOR;
/// Cor de um desenho nativo nos esquemas escuro e claro.
fn either(dark: bool, on: u32, off: u32) -> Color {
    Color::hex(if dark { on } else { off })
}

/// Papel e contorno dos controles que o Rush desenha.
fn paper_and_edge(dark: bool) -> (Color, Color) {
    match rush_css::forced_colors() {
        Some(c) => (Color::hex(c[0]), Color::hex(c[1])),
        None => (
            either(dark, 0x3b3b3b, 0xffffff),
            either(dark, 0x858585, 0x767676),
        ),
    }
}

/// O que um controle de formulário mostra.
pub(crate) struct Control {
    node: NodeId,
    label: String,
    placeholder: bool,
    pub content_w: f32,
    pub content_h: f32,
    pub kind: CtlKind,
}

/// Desenho nativo de um controle.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum CtlKind {
    /// Campo de uma linha (valor ou placeholder); com `spin`, as setas de um
    /// número à direita.
    Text {
        spin: bool,
    },
    /// `<textarea>`: várias linhas, com rolagem.
    Area,
    /// Data ou hora, por partes.
    Date(Box<Draft>),
    /// Botão: rótulo centralizado.
    Button,
    /// `select`: rótulo e seta.
    Select,
    Check {
        radio: bool,
        checked: bool,
    },
    /// `range`: trilho e polegar na fração do valor.
    Range {
        frac: f32,
    },
    /// `color`: amostra da cor.
    Swatch(Color),
    /// `type=file`: o botão (com o tamanho dele) e o nome do arquivo.
    File {
        button: &'static str,
        size: [f32; 2],
    },
    /// `<progress>` ou `<meter>`.
    Gauge(Gauge),
    /// `appearance: none`: só a caixa do CSS.
    Plain,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Gauge {
    meter: bool,
    /// `None`: `<progress>` sem valor, trabalhando.
    frac: Option<f32>,
    /// Quão longe do ideal um `<meter>` está: 0, 1 ou 2.
    level: u8,
}

/// `node` é desenhado como controle (sem caixas para os filhos)?
pub(crate) fn is_control(e: &ElementData) -> bool {
    match &*e.tag {
        "input" | "textarea" | "progress" | "meter" => true,
        "select" => !fields::is_list_box(e),
        _ => false,
    }
}

/// Barra de rolagem de um `<select>` em lista: o lugar é reservado.
pub(crate) const LIST_BAR: f32 = 15.0;

/// Altura do conteúdo de um `<select>` em lista: as linhas pedidas, com a
/// altura da primeira opção.
pub(crate) fn list_height(
    doc: &Document,
    styles: &Styles,
    m: &dyn TextMeasurer,
    node: NodeId,
    e: &ElementData,
    s: &ComputedStyle,
) -> f32 {
    let first = doc.children(node).find_map(|n| {
        let e = doc.element(n)?;
        let s = styles.get(n)?;
        let s = match &*e.tag {
            "option" => s,
            "optgroup" => s.pseudo(PseudoElement::Before)?,
            _ => return None,
        };
        (s.display != Display::None).then_some(s)
    });
    let row = first.map_or(s.font_size * 1.2, |o| {
        let min = o.min_height.or_zero(0.0);
        line_box(m, o).1.max(min) + o.padding[TOP].or_zero(0.0) + o.padding[BOTTOM].or_zero(0.0)
    });
    row * fields::list_rows(e) as f32
}

/// O valor de um `<progress>` ou `<meter>`.
fn gauge_of(e: &ElementData) -> Gauge {
    let num = |n: &str| {
        let v = e.attr(n)?.trim().parse::<f64>().ok()?;
        v.is_finite().then_some(v)
    };
    if &*e.tag == "progress" {
        let max = num("max").filter(|m| *m > 0.0).unwrap_or(1.0);
        return Gauge {
            meter: false,
            frac: num("value").map(|v| (v / max).clamp(0.0, 1.0) as f32),
            level: 0,
        };
    }
    // HTML § 4.10.14: cada limite é contido nos anteriores.
    let min = num("min").unwrap_or(0.0);
    let max = num("max").unwrap_or(1.0).max(min);
    let v = num("value").unwrap_or(0.0).clamp(min, max);
    let low = num("low").unwrap_or(min).clamp(min, max);
    let high = num("high").unwrap_or(max).clamp(low, max);
    let best = num("optimum").unwrap_or((min + max) / 2.0).clamp(min, max);
    let level = if best < low {
        u8::from(v > low) + u8::from(v > high)
    } else if best > high {
        u8::from(v < high) + u8::from(v < low)
    } else {
        u8::from(v < low || v > high)
    };
    Gauge {
        meter: true,
        frac: Some(if max > min {
            ((v - min) / (max - min)) as f32
        } else {
            0.0
        }),
        level,
    }
}

/// `text` com o meio trocado por reticências para caber em `w`.
fn middle_ellipsis(m: &dyn TextMeasurer, font: &FontSpec, text: &str, w: f32) -> String {
    if m.advance(text, font) <= w + 0.5 {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let cut = |keep: usize| -> String {
        let left = keep / 2;
        let tail = &chars[chars.len() - (keep - left)..];
        chars[..left].iter().chain(&['…']).chain(tail).collect()
    };
    let (mut lo, mut hi) = (0, chars.len().saturating_sub(1));
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if m.advance(&cut(mid), font) <= w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    cut(lo)
}

/// Métricas arredondadas, como no Chrome: ascendente, descendente e o espaço
/// extra de `line-height: normal`.
pub(crate) fn line_metrics(m: &dyn TextMeasurer, font: &FontSpec) -> [f32; 3] {
    let lm = m.line_metrics(font);
    [lm.ascent.round(), lm.descent.round(), lm.line_gap.round()]
}

/// Linha de base (a partir do topo) e altura de uma linha.
pub(crate) fn line_box(m: &dyn TextMeasurer, s: &ComputedStyle) -> (f32, f32) {
    let [asc, desc, gap] = line_metrics(m, &s.font());
    let lh = match s.line_height {
        LineHeight::Normal => asc + desc + gap,
        _ => s.line_height_px(),
    };
    ((lh - (asc + desc)) / 2.0 + asc, lh)
}

/// Como [`line_box`], para um campo de uma linha: nele `line-height` não
/// corta o texto.
fn field_line(m: &dyn TextMeasurer, s: &ComputedStyle) -> (f32, f32) {
    let [asc, desc, gap] = line_metrics(m, &s.font());
    let (base, lh) = line_box(m, s);
    let normal = asc + desc + gap;
    if lh < normal {
        (gap / 2.0 + asc, normal)
    } else {
        (base, lh)
    }
}

/// Largura de um caractere e a sobra do maior, na conta de `size` e `cols`.
fn char_box(m: &dyn TextMeasurer, font: &FontSpec) -> (f32, f32) {
    let (x, max) = m.char_widths(font);
    let c = x.max((x + 0.5).floor());
    (c, (max.round() - c).max(0.0))
}

fn count(e: &ElementData, name: &str, default: f32) -> f32 {
    e.attr(name)
        .and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|n| *n > 0)
        .map_or(default, |n| n as f32)
}

/// Um pseudo-elemento nativo que a página tirou (`display: none` ou
/// `appearance: none`).
fn removed(s: &ComputedStyle, p: PseudoElement) -> bool {
    s.pseudo(p)
        .is_some_and(|p| p.display == Display::None || p.ext().appearance_none)
}

/// O que o controle mostra e o tamanho que pede. `None`: não aparece.
pub(crate) fn control_info(
    doc: &Document,
    m: &dyn TextMeasurer,
    node: NodeId,
    e: &ElementData,
    s: &ComputedStyle,
) -> Option<Control> {
    let ty = e.attr("type").unwrap_or("text").to_ascii_lowercase();
    let font = s.font();
    let native = !s.ext().appearance_none;
    let or_plain = |k: CtlKind| if native { k } else { CtlKind::Plain };
    let mut c = Control {
        node,
        label: String::new(),
        placeholder: false,
        content_w: 0.0,
        content_h: field_line(m, s).1,
        kind: CtlKind::Text { spin: false },
    };
    if let Some(kind) = fields::date_kind(e) {
        let draft = fields::draft_of(node, e, kind);
        let (_, w) = date_parts(m, &font, &draft);
        let icon = icon_size(s, kind);
        c.content_w = w.ceil() + icon[0];
        c.content_h = (c.content_h + 2.0).max(icon[1]);
        c.kind = CtlKind::Date(Box::new(draft));
        return Some(c);
    }
    match &*e.tag {
        "input" => match ty.as_str() {
            "hidden" | "image" => return None,
            "file" => {
                let many = e.attr("multiple").is_some();
                let button = if many {
                    "Escolher Arquivos"
                } else {
                    "Escolher Arquivo"
                };
                let name = e.value().filter(|v| !v.is_empty());
                c.label = match (fields::files_of(node), name) {
                    (Some(n), Some(_)) => format!("{n} arquivos"),
                    (_, Some(v)) => v.rsplit('\\').next().unwrap_or(v).to_string(),
                    _ => "Nenhum arquivo escolhido".into(),
                };
                let mut size = [0.0; 2];
                let mut around = [0.0; 2];
                if let Some(b) = s
                    .pseudo(PseudoElement::FileSelectorButton)
                    .filter(|b| b.display != Display::None)
                {
                    let edge = |a: usize, z: usize| {
                        b.border_width[a]
                            + b.border_width[z]
                            + b.padding[a].or_zero(0.0)
                            + b.padding[z].or_zero(0.0)
                    };
                    size = [
                        m.advance(button, &b.font()) + edge(LEFT, RIGHT),
                        line_box(m, b).1 + edge(TOP, BOTTOM),
                    ];
                    let own = |l: Len, bp: f32| match l {
                        Len::Px(v) if b.border_box => Some(v.max(bp)),
                        Len::Px(v) => Some(v + bp),
                        _ => None,
                    };
                    size[0] = own(b.width, edge(LEFT, RIGHT)).unwrap_or(size[0]);
                    size[1] = own(b.height, edge(TOP, BOTTOM)).unwrap_or(size[1]);
                    around = [
                        b.margin[LEFT].or_zero(0.0) + b.margin[RIGHT].or_zero(0.0),
                        b.margin[TOP].or_zero(0.0) + b.margin[BOTTOM].or_zero(0.0),
                    ];
                }
                c.content_w = (size[0] + around[0] + m.advance(&c.label, &font)).floor();
                c.content_h = line_box(m, s).1.max(size[1] + around[1]);
                c.kind = CtlKind::File { button, size };
            }
            "checkbox" | "radio" => {
                c.kind = or_plain(CtlKind::Check {
                    radio: ty == "radio",
                    checked: doc.is_on(node),
                });
                let side = if native { 13.0 } else { 0.0 };
                (c.content_w, c.content_h) = (side, side);
            }
            "range" => {
                let num = |n: &str, d: f32| {
                    e.attr(n)
                        .and_then(|v| v.trim().parse::<f32>().ok())
                        .unwrap_or(d)
                };
                let (lo, hi) = (num("min", 0.0), num("max", 100.0));
                let v = e.value().and_then(|v| v.trim().parse::<f32>().ok());
                let v = v.unwrap_or((lo + hi) / 2.0);
                let frac = if hi > lo {
                    ((v - lo) / (hi - lo)).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                c.kind = or_plain(CtlKind::Range { frac });
                (c.content_w, c.content_h) = (129.0, if native { 16.0 } else { 0.0 });
            }
            "color" => {
                let [r, g, b] = color::parse(e.value().unwrap_or("").trim()).unwrap_or([0; 3]);
                c.kind = CtlKind::Swatch(Color::rgb(r, g, b));
                c.content_w = 44.0;
            }
            "submit" | "button" | "reset" => {
                let default = match ty.as_str() {
                    "submit" => "Enviar",
                    "reset" => "Redefinir",
                    _ => "",
                };
                c.label = e.value().unwrap_or(default).to_string();
                c.content_w = m.advance(&c.label, &font);
                c.kind = CtlKind::Button;
            }
            _ => {
                match e.value().filter(|v| !v.is_empty()) {
                    Some(v) if ty == "password" => c.label = "•".repeat(v.chars().count()),
                    // O valor usa ponto; a pessoa lê e digita vírgula.
                    Some(v) if ty == "number" => c.label = v.replace('.', ","),
                    Some(v) => c.label = v.to_string(),
                    None => {
                        c.placeholder = true;
                        c.label = e
                            .attr("placeholder")
                            .unwrap_or("")
                            .replace(['\n', '\r'], "");
                    }
                }
                let spin = ty == "number" && native && !removed(s, PseudoElement::SpinButton);
                // Um número com limites pede só o espaço deles.
                let own = (ty == "number")
                    .then(|| number::columns(e.attr("min"), e.attr("max"), e.attr("step")))
                    .flatten();
                let (ch, extra) = char_box(m, &font);
                let size = match own {
                    Some(n) => n as f32,
                    // `size` não vale num número.
                    None if ty == "number" => 20.0,
                    None => count(e, "size", 20.0),
                };
                c.content_w = (size * ch + extra).ceil();
                if own.is_some() && spin {
                    c.content_w += BAR_W;
                }
                c.kind = CtlKind::Text { spin };
            }
        },
        "textarea" => {
            c.label = e
                .value()
                .map_or_else(|| doc.text_content(node), str::to_string);
            if c.label.is_empty() {
                c.placeholder = true;
                c.label = e.attr("placeholder").unwrap_or("").to_string();
            }
            c.content_w = (count(e, "cols", 20.0) * char_box(m, &font).0).ceil() + BAR_W;
            c.content_h = count(e, "rows", 2.0) * line_box(m, s).1;
            c.kind = CtlKind::Area;
        }
        _ => {
            if &*e.tag != "select" {
                let g = gauge_of(e);
                (c.content_w, c.content_h) = (0.0, 0.0);
                c.kind = CtlKind::Gauge(g);
                return Some(c);
            }
            // select: opção marcada ou a primeira.
            let opts: Vec<NodeId> = doc
                .descendants(node)
                .filter(|&n| doc.is_tag(n, "option"))
                .collect();
            let marked = |&o: &NodeId| doc.is_on(o);
            let last = opts.iter().rev().copied().find(marked);
            let chosen = last.or(opts.first().copied());
            let text = |o: NodeId| fields::option_label(doc, o);
            c.label = chosen.map(text).unwrap_or_default();
            let widest = opts
                .iter()
                .map(|&o| m.advance(&text(o), &font))
                .fold(0.0f32, f32::max);
            c.content_w = widest.ceil() + if native { SELECT_ARROW } else { 0.0 };
            // Aqui `line-height: normal` não leva o espaço extra da fonte.
            let [asc, desc, _] = line_metrics(m, &font);
            c.content_h = asc + desc + if native { 2.0 } else { 0.0 };
            c.kind = if native {
                CtlKind::Select
            } else {
                CtlKind::Text { spin: false }
            };
        }
    }
    Some(c)
}

// ------------------------------------------------------------------- texto

/// Linha de um campo de texto, em índices de `char` do valor.
#[derive(Clone, Debug, PartialEq)]
pub struct FieldRow {
    pub start: usize,
    /// Fim, sem a quebra que a pessoa digitou.
    pub end: usize,
    /// Quebrada pela largura: o texto continua na próxima.
    pub soft: bool,
    text: String,
    /// Recuo do alinhamento.
    x: f32,
}

/// As linhas de um campo de texto como aparecem na tela.
#[derive(Clone, Debug)]
pub struct FieldText {
    /// Onde o texto começa, sem rolagem.
    pub area: Rect,
    /// A parte visível.
    pub view: Rect,
    pub rows: Vec<FieldRow>,
    pub line_h: f32,
    pub scroll: [f32; 2],
    pub max: [f32; 2],
    /// Setas de um número.
    pub spin: Option<Rect>,
    base: f32,
    font: FontSpec,
    tab: f32,
}

/// Onde o texto de largura `w` termina quando começa em `from` (as
/// tabulações param de 8 em 8 espaços).
fn advance_from(m: &dyn TextMeasurer, font: &FontSpec, tab: f32, from: f32, text: &str) -> f32 {
    let mut x = from;
    for (i, piece) in text.split('\t').enumerate() {
        if i > 0 && tab > 0.0 {
            x = ((x / tab).floor() + 1.0) * tab;
        }
        if !piece.is_empty() {
            x += m.advance(piece, font);
        }
    }
    x
}

/// Quebra um parágrafo em linhas de até `width`, em índices de `chars`. Os
/// espaços do fim da linha passam da borda, e a palavra que não cabe
/// inteira quebra no meio.
fn wrap(
    chars: &[char],
    width: f32,
    opts: &linebreak::Options,
    measure: &dyn Fn(f32, &[char]) -> f32,
) -> Vec<(usize, usize)> {
    let br = linebreak::breaks(chars, opts);
    let mut out = Vec::new();
    let (mut start, mut from, mut x) = (0, 0, 0.0);
    for to in (1..=chars.len()).filter(|i| br[*i] != Break::None) {
        loop {
            let word = &chars[from..to];
            let ink = word.len() - word.iter().rev().take_while(|c| **c == ' ').count();
            if measure(x, &word[..ink]) <= width {
                (x, from) = (measure(x, word), to);
                break;
            }
            let mut cut = from;
            if from == start {
                // Maior que a linha inteira: o que couber, ao menos um.
                let (mut lo, mut hi) = (1, ink.max(1));
                while lo < hi {
                    let mid = (lo + hi).div_ceil(2);
                    if measure(0.0, &word[..mid]) <= width {
                        lo = mid;
                    } else {
                        hi = mid - 1;
                    }
                }
                if lo >= ink {
                    (x, from) = (measure(x, word), to);
                    break;
                }
                cut += lo;
            }
            out.push((start, cut));
            (start, from, x) = (cut, cut, 0.0);
        }
    }
    out.push((start, chars.len()));
    out
}

impl FieldText {
    fn new(
        m: &dyn TextMeasurer,
        s: &ComputedStyle,
        c: &Control,
        content: Rect,
        scroll: [f32; 2],
    ) -> FieldText {
        let area_field = c.kind == CtlKind::Area;
        let spin_col = matches!(c.kind, CtlKind::Text { spin: true });
        // O texto de exemplo tem a letra, a linha e o alinhamento de
        // `::placeholder`.
        let hint = s
            .pseudo(PseudoElement::Placeholder)
            .filter(|_| c.placeholder);
        let t = hint.unwrap_or(s);
        let font = t.font();
        let (base, line_h) = if area_field {
            line_box(m, t)
        } else {
            field_line(m, t)
        };
        let mut area = content;
        let mut view = content;
        let mut spin = None;
        if spin_col {
            let w = BAR_W.min(content.w);
            spin = Some(Rect::new(content.right() - w, content.y, w, content.h));
            area.w -= w;
            view.w -= w;
        }
        let side = |i: usize| s.padding[i].or_zero(content.w);
        if area_field {
            view = Rect::new(
                content.x - side(LEFT),
                content.y - side(TOP),
                content.w + side(LEFT) + side(RIGHT),
                content.h + side(TOP) + side(BOTTOM),
            );
        } else {
            area.y += (content.h - line_h) / 2.0;
            area.h = line_h;
            // Para cima e para baixo o texto pode entrar no `padding`.
            view.y -= side(TOP);
            view.h += side(TOP) + side(BOTTOM);
        }
        let mut f = FieldText {
            area,
            view,
            rows: Vec::new(),
            line_h,
            scroll: [0.0; 2],
            max: [0.0; 2],
            spin,
            base,
            font,
            tab: 8.0 * m.advance(" ", &font),
        };
        if !area_field {
            f.rows = vec![FieldRow {
                start: 0,
                end: c.label.chars().count(),
                soft: false,
                text: c.label.clone(),
                x: 0.0,
            }];
        } else {
            let wraps = s.white_space.wraps();
            f.break_rows(m, s, &c.label, wraps.then_some(content.w));
            // Com barra de rolagem, o texto perde a coluna dela.
            if f.rows.len() as f32 * line_h > content.h + 0.5 && s.overflow_scroll[1] {
                f.area.w = (content.w - BAR_W).max(0.0);
                if wraps {
                    f.break_rows(m, s, &c.label, Some(f.area.w));
                }
            }
        }
        let mut widest = 0.0f32;
        for i in 0..f.rows.len() {
            let r = &f.rows[i];
            let w = f.width(m, r.text.trim_end_matches(' '));
            let free = (f.area.w - w).max(0.0);
            widest = widest.max(if area_field { w } else { f.width(m, &r.text) });
            f.rows[i].x = match t.text_align {
                TextAlign::Center => free / 2.0,
                TextAlign::Right => free,
                TextAlign::Start if s.inh().rtl => free,
                TextAlign::End if !s.inh().rtl => free,
                _ => 0.0,
            };
        }
        // Um campo de uma linha rola para o cursor aparecer no fim do texto.
        let caret = if area_field { 0.0 } else { 1.0 };
        f.max = [
            if s.white_space.wraps() && area_field {
                0.0
            } else {
                (widest + caret - f.area.w).max(0.0)
            },
            if area_field {
                (f.rows.len() as f32 * line_h + side(TOP) + side(BOTTOM) - f.view.h).max(0.0)
            } else {
                0.0
            },
        ];
        if f.max[0] <= caret {
            f.max[0] = 0.0;
        }
        f.scroll = [
            scroll[0].clamp(0.0, f.max[0]),
            scroll[1].clamp(0.0, f.max[1]),
        ];
        f
    }

    fn break_rows(&mut self, m: &dyn TextMeasurer, s: &ComputedStyle, text: &str, w: Option<f32>) {
        self.rows.clear();
        let opts = break_options(s);
        let (font, tab) = (self.font, self.tab);
        let measure = |from: f32, t: &[char]| {
            advance_from(m, &font, tab, from, &t.iter().collect::<String>())
        };
        let mut at = 0;
        for para in text.split('\n') {
            let chars: Vec<char> = para.chars().collect();
            let parts = match w {
                Some(w) if !chars.is_empty() => wrap(&chars, w, &opts, &measure),
                _ => vec![(0, chars.len())],
            };
            let last = parts.len() - 1;
            for (i, (a, b)) in parts.into_iter().enumerate() {
                self.rows.push(FieldRow {
                    start: at + a,
                    end: at + b,
                    soft: i < last,
                    text: chars[a..b].iter().collect(),
                    x: 0.0,
                });
            }
            at += chars.len() + 1;
        }
    }

    fn width(&self, m: &dyn TextMeasurer, text: &str) -> f32 {
        advance_from(m, &self.font, self.tab, 0.0, text)
    }

    /// A linha do caractere `pos` (na quebra automática, a de baixo).
    pub fn row_of(&self, pos: usize) -> usize {
        self.rows
            .iter()
            .rposition(|r| r.start <= pos)
            .unwrap_or_default()
    }

    /// Última posição do cursor ainda nesta linha.
    pub fn row_end(&self, row: usize) -> usize {
        let r = &self.rows[row];
        r.end - usize::from(r.soft && r.end > r.start)
    }

    /// Distância da borda do texto até antes de `pos`.
    fn x_in_row(&self, m: &dyn TextMeasurer, row: usize, pos: usize) -> f32 {
        let r = &self.rows[row];
        let n = pos.clamp(r.start, r.end) - r.start;
        let head: String = r.text.chars().take(n).collect();
        r.x + self.width(m, &head)
    }

    /// Topo do cursor em `pos`, já com a rolagem.
    pub fn caret_at(&self, m: &dyn TextMeasurer, pos: usize) -> (f32, f32) {
        let row = self.row_of(pos);
        (
            self.area.x + self.x_in_row(m, row, pos) - self.scroll[0],
            self.area.y + row as f32 * self.line_h - self.scroll[1],
        )
    }

    /// O caractere mais perto do ponto.
    pub fn pos_at(&self, m: &dyn TextMeasurer, x: f32, y: f32) -> usize {
        let row = ((y - self.area.y + self.scroll[1]) / self.line_h.max(1.0)).floor();
        let row = (row.max(0.0) as usize).min(self.rows.len() - 1);
        self.pos_in_row(m, row, x)
    }

    pub fn pos_in_row(&self, m: &dyn TextMeasurer, row: usize, x: f32) -> usize {
        let x = x - self.area.x + self.scroll[0];
        let (mut lo, mut hi) = (self.rows[row].start, self.row_end(row));
        while lo < hi {
            let mid = (lo + hi) / 2;
            let half = (self.x_in_row(m, row, mid) + self.x_in_row(m, row, mid + 1)) / 2.0;
            if x > half {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    }

    /// Rolagem que deixa o cursor em `pos` à vista.
    pub fn reveal(&self, m: &dyn TextMeasurer, pos: usize) -> [f32; 2] {
        let (x, y) = self.caret_at(m, pos);
        let nudge = |lo: f32, hi: f32, a: f32, b: f32| (lo - a).max(0.0) + (hi - b).min(0.0);
        // Escreve sempre com um pouco do texto à frente, como no Chrome.
        let dx = nudge(self.area.x, self.area.right(), x, x + 1.0);
        let pad = self.area.y - self.view.y;
        let dy = nudge(self.area.y, self.view.bottom() - pad, y, y + self.line_h);
        [
            (self.scroll[0] - dx).clamp(0.0, self.max[0]),
            (self.scroll[1] - dy).clamp(0.0, self.max[1]),
        ]
    }

    /// Fundo do trecho `lo..hi`, uma faixa por linha.
    pub fn selection(&self, m: &dyn TextMeasurer, lo: usize, hi: usize) -> Vec<Rect> {
        let mut out = Vec::new();
        for (i, r) in self.rows.iter().enumerate() {
            if r.start >= hi || r.end < lo {
                continue;
            }
            let a = self.x_in_row(m, i, lo);
            let mut b = self.x_in_row(m, i, hi);
            // A quebra de linha selecionada aparece como um espaço.
            if hi > r.end && !r.soft {
                b += self.tab / 8.0;
            }
            let y = self.area.y + i as f32 * self.line_h - self.scroll[1];
            out.push(Rect::new(
                self.area.x + a - self.scroll[0],
                y,
                b - a,
                self.line_h,
            ));
        }
        out
    }
}

// ------------------------------------------------------------------- datas

/// Pedaço de uma data na tela.
struct DatePart {
    seg: Seg,
    x: f32,
    /// Largura do texto com um respiro de 1px de cada lado.
    w: f32,
    text_w: f32,
}

/// Os pedaços de uma data, a partir de zero, e a largura total.
fn date_parts(m: &dyn TextMeasurer, font: &FontSpec, d: &Draft) -> (Vec<DatePart>, f32) {
    let mut x = 0.0;
    let mut out = Vec::new();
    let mut room = 0.0;
    for seg in d.segs() {
        let text_w = m.advance(&seg.text, font);
        let (mut w, mut widest) = (text_w, text_w);
        if let Some(i) = seg.part {
            // As partes ficam juntas; a sobra vai para o fim do campo.
            let texts = d.widest(i);
            let all = texts.iter().map(|t| m.advance(t, font));
            widest = all.fold(0.0, f32::max) + 2.0;
            w += 2.0;
        }
        out.push(DatePart { seg, x, w, text_w });
        x += w;
        room += widest;
    }
    (out, room)
}

/// Largura (com a folga) e altura do botão que abre o calendário.
fn icon_size(s: &ComputedStyle, kind: Kind) -> [f32; 2] {
    if s.pseudo(PseudoElement::PickerIndicator)
        .is_some_and(|p| p.display == Display::None)
    {
        return [0.0; 2];
    }
    let em = s.font_size;
    if kind == Kind::Time {
        [1.2 * em + 12.0, 1.2 * em + 4.0]
    } else {
        [em + 4.0, em + 4.0]
    }
}

fn icon_rect(s: &ComputedStyle, kind: Kind, content: Rect) -> Option<Rect> {
    let [w, h] = icon_size(s, kind);
    let w = if kind == Kind::Time { w - 8.0 } else { w };
    (w > 0.0).then(|| Rect::new(content.right() - w, content.y + (content.h - h) / 2.0, w, h))
}

/// Onde estão as partes editáveis de um campo de data.
#[derive(Clone, Debug)]
pub struct FieldDate {
    /// Caixa de cada parte, na ordem de `Draft::parts`.
    pub parts: Vec<Rect>,
    /// O botão que abre o seletor.
    pub button: Option<Rect>,
}

/// O que há dentro da caixa de um campo editável, em coordenadas da página.
pub enum FieldGeom {
    Text(FieldText),
    Date(FieldDate),
}

/// Geometria do campo `node`, com a border box e a rolagem dadas. `None`:
/// não é um campo em que se digita.
pub fn field_geom(
    doc: &Document,
    styles: &Styles,
    m: &dyn TextMeasurer,
    node: NodeId,
    border: Rect,
    scroll: [f32; 2],
) -> Option<FieldGeom> {
    let e = doc.element(node)?;
    let s = styles.get(node)?;
    if !matches!(&*e.tag, "input" | "textarea") {
        return None;
    }
    let mut c = control_info(doc, m, node, e, s)?;
    if c.placeholder {
        c.label.clear();
    }
    let edge = |i: usize| s.border_width[i] + s.padding[i].or_zero(border.w);
    let content = Rect::new(
        border.x + edge(LEFT),
        border.y + edge(TOP),
        (border.w - edge(LEFT) - edge(RIGHT)).max(0.0),
        (border.h - edge(TOP) - edge(BOTTOM)).max(0.0),
    );
    match &c.kind {
        CtlKind::Text { .. } | CtlKind::Area => {
            Some(FieldGeom::Text(FieldText::new(m, s, &c, content, scroll)))
        }
        CtlKind::Date(d) => {
            let (parts, _) = date_parts(m, &s.font(), d);
            let rect = |p: &DatePart| Rect::new(content.x + p.x, content.y, p.w, content.h);
            Some(FieldGeom::Date(FieldDate {
                parts: parts
                    .iter()
                    .filter(|p| p.seg.part.is_some())
                    .map(rect)
                    .collect(),
                button: icon_rect(s, d.kind, content),
            }))
        }
        _ => None,
    }
}

// ----------------------------------------------------------------- desenho

impl Lay<'_> {
    /// Linha de base do controle, a partir do topo do conteúdo de altura `h`.
    /// `None`: a que rola alinha pela margem de baixo.
    pub(crate) fn control_base(&self, c: &Control, s: &ComputedStyle, h: f32) -> Option<f32> {
        let text = |(base, lh): (f32, f32)| (h - lh) / 2.0 + base;
        Some(match c.kind {
            CtlKind::Area => return None,
            // Sem texto: o pé do desenho.
            CtlKind::Check { .. } | CtlKind::Range { .. } | CtlKind::Gauge(_) => h,
            CtlKind::File { size, .. } => {
                let text = text(line_box(self.m, s));
                match s.pseudo(PseudoElement::FileSelectorButton) {
                    Some(b) if size[1] > 0.0 => (h - size[1]) / 2.0 + self.file_text(b, size[1]),
                    _ => text,
                }
            }
            CtlKind::Swatch(_) => h - 4.0,
            CtlKind::Date(_) | CtlKind::Text { .. } => text(field_line(self.m, s)),
            _ => text(line_box(self.m, s)),
        })
    }

    /// Desenha o conteúdo de um controle (texto, marca, trilho...) na
    /// content box `content`.
    pub(crate) fn control_paint(&mut self, c: &Control, s: &ComputedStyle, content: Rect) {
        let dark = s.inh().dark;
        let forced = rush_css::forced_colors();
        let accent = s.inh().accent_color.unwrap_or(if let Some(c) = forced {
            Color::hex(c[5])
        } else if dark {
            Color::rgb(0x99, 0xc8, 0xff)
        } else {
            Color::rgb(0x00, 0x75, 0xff)
        });
        match &c.kind {
            CtlKind::Check { radio, checked } => {
                self.paint_check(content, *radio, *checked, accent, dark);
            }
            CtlKind::Range { frac } => {
                let th = 16.0f32.min(content.h);
                let cy = content.y + content.h / 2.0;
                let track = Rect::new(content.x, cy - 2.0, content.w, 4.0);
                self.push(DisplayItem::RoundRect {
                    rect: track,
                    radii: Radii::uniform(2.0),
                    color: forced.map_or(either(dark, 0x858585, 0xb2b2b2), |c| Color::hex(c[1])),
                });
                self.push(DisplayItem::RoundRect {
                    rect: track.inset(1.0),
                    radii: Radii::uniform(1.0),
                    color: forced.map_or(either(dark, 0x3b3b3b, 0xefefef), |c| Color::hex(c[0])),
                });
                let tx = content.x + (content.w - th) * frac;
                self.push(DisplayItem::RoundRect {
                    rect: Rect::new(content.x, cy - 2.0, tx - content.x + th / 2.0, 4.0),
                    radii: Radii::uniform(2.0),
                    color: accent,
                });
                self.push(DisplayItem::RoundRect {
                    rect: Rect::new(tx, cy - th / 2.0, th, th),
                    radii: Radii::uniform(th / 2.0),
                    color: accent,
                });
            }
            CtlKind::Swatch(col) => {
                let r = Rect::new(
                    content.x + 2.0,
                    content.y + 4.0,
                    (content.w - 4.0).max(0.0),
                    (content.h - 8.0).max(0.0),
                );
                self.push(DisplayItem::Rect {
                    rect: r,
                    color: Color::rgb(0x77, 0x77, 0x77),
                });
                self.push(DisplayItem::Rect {
                    rect: r.inset(1.0),
                    color: *col,
                });
            }
            CtlKind::Plain => {}
            CtlKind::File { button, size } => self.paint_file(c, button, *size, s, content),
            CtlKind::Gauge(g) => self.paint_gauge(*g, s, content, accent),
            CtlKind::Text { .. } | CtlKind::Area => self.paint_text(c, s, content),
            CtlKind::Date(d) => self.paint_date(c, d, s, content),
            CtlKind::Button | CtlKind::Select => self.paint_label(c, s, content),
        }
    }

    /// Linha de base do texto do botão, a partir do topo dele.
    fn file_text(&self, b: &ComputedStyle, h: f32) -> f32 {
        let (base, lh) = line_box(self.m, b);
        let top = b.border_width[TOP] + b.padding[TOP].or_zero(0.0);
        let bottom = b.border_width[BOTTOM] + b.padding[BOTTOM].or_zero(0.0);
        top + (h - top - bottom - lh) / 2.0 + base
    }

    fn paint_file(
        &mut self,
        c: &Control,
        button: &str,
        [bw, bh]: [f32; 2],
        s: &ComputedStyle,
        content: Rect,
    ) {
        let mark = self.mark();
        let baseline = content.y + self.control_base(c, s, content.h).unwrap_or(0.0);
        let rtl = s.inh().rtl;
        let mut taken = 0.0;
        let styled = s.pseudo(PseudoElement::FileSelectorButton);
        if let Some(b) = styled.filter(|_| bw > 0.0) {
            let (ml, mr) = (b.margin[LEFT].or_zero(0.0), b.margin[RIGHT].or_zero(0.0));
            taken = bw + ml + mr;
            let x = if rtl {
                content.right() - ml.max(mr).min(0.0) - bw
            } else {
                content.x + ml
            };
            let r = Rect::new(x, content.y + (content.h - bh) / 2.0, bw, bh);
            let items = self.box_items(b, r, self.key);
            self.items.extend(items);
            if b.visible {
                let font = b.font();
                self.push(DisplayItem::Text {
                    x: r.x + (bw - self.m.advance(button, &font)) / 2.0,
                    baseline,
                    text: button.into(),
                    font,
                    color: b.color,
                });
            }
        }
        let room = (content.w - taken).max(0.0);
        let font = s.font();
        let label = middle_ellipsis(self.m, &font, &c.label, room);
        let w = self.m.advance(&label, &font);
        self.push_tagged(
            DisplayItem::Text {
                x: if rtl {
                    content.x + room - w
                } else {
                    content.x + taken
                },
                baseline,
                text: label.into(),
                font,
                color: s.color,
            },
            tag_of(s, TagProp::Color),
        );
        if taken + w > content.w + 0.5 {
            self.clip_since(mark, content);
        }
    }

    /// `<progress>` e `<meter>`: a barra fina do Chrome, ou as partes que a
    /// página estilizou.
    fn paint_gauge(&mut self, g: Gauge, s: &ComputedStyle, content: Rect, accent: Color) {
        const LEVELS: [Color; 6] = [
            Color::rgb(0x10, 0x7c, 0x10),
            Color::rgb(0xff, 0xb9, 0x00),
            Color::rgb(0xd8, 0x3b, 0x01),
            Color::rgb(0x74, 0xb3, 0x74),
            Color::rgb(0xf2, 0xc8, 0x12),
            Color::rgb(0xe9, 0x83, 0x5e),
        ];
        let dark = s.inh().dark;
        let forced = rush_css::forced_colors();
        // Sem valor, um pedaço cheio.
        let w = content.w * g.frac.unwrap_or(0.2);
        let part = |r: Rect| {
            let x = if s.inh().rtl { r.right() - w } else { r.x };
            Rect::new(x, r.y, w, r.h)
        };
        let fill = if g.meter {
            LEVELS[usize::from(g.level) + if dark { 3 } else { 0 }]
        } else {
            accent
        };
        if s.native_border && !s.ext().appearance_none {
            let h = (content.h / 2.0).round().max(1.0);
            let bar = Rect::new(
                content.x,
                (content.y + (content.h - h) / 2.0).round(),
                content.w,
                h,
            );
            let radii = Radii::uniform(h / 2.0);
            self.push(DisplayItem::RoundRect {
                rect: bar,
                radii,
                color: forced.map_or(either(dark, 0x3b3b3b, 0xefefef), |c| Color::hex(c[0])),
            });
            let mark = self.mark();
            if w > 0.0 {
                self.push(DisplayItem::RoundRect {
                    rect: bar,
                    radii,
                    color: fill,
                });
                self.clip_since(mark, part(bar));
            }
            let edge = match (dark, g.meter) {
                (true, _) => 0x85,
                (_, true) => 0xcb,
                _ => 0xb2,
            };
            self.push(DisplayItem::RoundBorder {
                rect: bar,
                radii,
                width: 1.0,
                color: match forced {
                    Some(c) => Color::hex(c[1]),
                    None => Color::rgba(edge, edge, edge, if h > 2.0 { 255 } else { 0 }),
                },
            });
            return;
        }
        let (bar, value) = if g.meter {
            (PseudoElement::MeterBar, PseudoElement::MeterValue)
        } else {
            (PseudoElement::ProgressBar, PseudoElement::ProgressValue)
        };
        if let Some(b) = s.pseudo(bar) {
            let items = self.box_items(b, content, self.key);
            self.items.extend(items);
        }
        match s.pseudo(value) {
            Some(v) => {
                let items = self.box_items(v, part(content), self.key);
                self.items.extend(items);
            }
            None => self.push(DisplayItem::Rect {
                rect: part(content),
                color: fill,
            }),
        }
    }

    fn paint_check(
        &mut self,
        content: Rect,
        radio: bool,
        checked: bool,
        accent: Color,
        dark: bool,
    ) {
        let (paper, edge) = paper_and_edge(dark);
        let size = content.w.min(content.h).max(0.0);
        let r = Rect::new(
            content.x + (content.w - size) / 2.0,
            content.y + (content.h - size) / 2.0,
            size,
            size,
        );
        let radius = if radio { size / 2.0 } else { 2.0 };
        self.push(DisplayItem::RoundRect {
            rect: r,
            radii: Radii::uniform(radius),
            color: if checked { accent } else { edge },
        });
        self.push(DisplayItem::RoundRect {
            rect: r.inset(1.0),
            radii: Radii::uniform((radius - 1.0).max(0.0)),
            color: if checked && !radio { accent } else { paper },
        });
        if checked && radio {
            let k = size * 0.27;
            self.push(DisplayItem::RoundRect {
                rect: r.inset(size / 2.0 - k),
                radii: Radii::uniform(k),
                color: accent,
            });
        } else if checked {
            // Marca de seleção: dois traços.
            let u = size / 13.0;
            let at = |x: f32, y: f32| (r.x + x * u, r.y + y * u);
            self.stroke(at(3.0, 6.5), at(5.5, 9.0), 1.8 * u, paper);
            self.stroke(at(5.5, 9.0), at(10.0, 4.0), 1.8 * u, paper);
        }
    }

    /// Traço de pontas redondas, feito de discos.
    fn stroke(&mut self, a: (f32, f32), b: (f32, f32), w: f32, color: Color) {
        let len = (b.0 - a.0).hypot(b.1 - a.1);
        let steps = (len / (w * 0.35).max(0.2)).ceil().clamp(1.0, 64.0) as usize;
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let (x, y) = (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
            self.push(DisplayItem::RoundRect {
                rect: Rect::new(x - w / 2.0, y - w / 2.0, w, w),
                radii: Radii::uniform(w / 2.0),
                color,
            });
        }
    }

    /// Rótulo de um botão ou a opção de um `<select>`.
    fn paint_label(&mut self, c: &Control, s: &ComputedStyle, content: Rect) {
        let (base, lh) = line_box(self.m, s);
        let font = s.font();
        let w = self.m.advance(&c.label, &font);
        let mut area = content;
        if c.kind == CtlKind::Select {
            // Seta do Chrome: um "v" fino a 4px da borda do fim, onde quer
            // que o `padding` ponha o texto.
            let rtl = s.inh().rtl;
            let ax = if rtl {
                content.x - s.padding[LEFT].or_zero(0.0) + 4.0
            } else {
                content.right() + s.padding[RIGHT].or_zero(0.0) - 12.0
            };
            let ay = content.y + content.h / 2.0 - 1.8;
            let tip = (ax + 4.0, ay + 4.0);
            self.stroke((ax, ay), tip, 1.7, s.color);
            self.stroke(tip, (ax + 8.0, ay), 1.7, s.color);
            area.x += if rtl {
                SELECT_ARROW - SELECT_PAD
            } else {
                SELECT_PAD
            };
            area.w = (area.w - SELECT_ARROW).max(0.0);
        }
        if c.label.is_empty() {
            return;
        }
        let free = area.w - w;
        let x = area.x
            + match (&c.kind, s.text_align) {
                (CtlKind::Button, _) | (_, TextAlign::Center) => free / 2.0,
                (_, TextAlign::Right) => free,
                (_, TextAlign::Start) if s.inh().rtl => free,
                (_, TextAlign::End) if !s.inh().rtl => free,
                _ => 0.0,
            };
        let mark = self.mark();
        self.push_tagged(
            DisplayItem::Text {
                x,
                baseline: content.y + (content.h - lh) / 2.0 + base,
                text: c.label.clone().into(),
                font,
                color: s.color,
            },
            tag_of(s, TagProp::Color),
        );
        // Opção maior que a caixa: não invade a seta nem o vizinho.
        if c.kind == CtlKind::Select && free < -0.5 {
            self.clip_since(mark, area);
        }
    }

    fn paint_text(&mut self, c: &Control, s: &ComputedStyle, content: Rect) {
        let scroll = self.box_scrolls.get(&c.node).copied().unwrap_or_default();
        let f = FieldText::new(self.m, s, c, content, scroll);
        let mark = self.mark();
        let caret = fields::caret().filter(|k| k.node == c.node);
        if let Some(k) = caret.filter(|k| k.anchor != k.pos && !c.placeholder) {
            let color = s
                .pseudo(PseudoElement::Selection)
                .map(|p| p.background)
                .filter(|c| !c.is_transparent())
                .unwrap_or(SELECTION);
            for rect in f.selection(self.m, k.anchor.min(k.pos), k.anchor.max(k.pos)) {
                self.push(DisplayItem::Rect { rect, color });
            }
        }
        let color = if c.placeholder {
            s.pseudo(PseudoElement::Placeholder).map_or_else(
                || match rush_css::forced_colors() {
                    Some(c) => Color::hex(c[7]),
                    None => either(s.inh().dark, 0x8a8a8a, 0x757575),
                },
                |p| p.color.fade(p.opacity.clamp(0.0, 1.0)),
            )
        } else {
            s.color
        };
        let tag = tag_of(s, TagProp::Color).filter(|_| !c.placeholder);
        let rows = f.rows.iter().enumerate();
        for (i, r) in rows.filter(|_| color.a > 0) {
            let top = f.area.y + i as f32 * f.line_h - f.scroll[1];
            if top > f.view.bottom() || top + f.line_h < f.view.y {
                continue;
            }
            let left = f.area.x + r.x - f.scroll[0];
            let mut x = 0.0;
            for (k, piece) in r.text.split('\t').enumerate() {
                if k > 0 {
                    x = advance_from(self.m, &f.font, f.tab, x, "\t");
                }
                if piece.is_empty() {
                    continue;
                }
                self.push_tagged(
                    DisplayItem::Text {
                        x: left + x,
                        baseline: top + f.base,
                        text: piece.into(),
                        font: f.font,
                        color,
                    },
                    tag,
                );
                x += self.m.advance(piece, &f.font);
            }
        }
        let bad = fields::misspelled().filter(|_| !c.placeholder);
        for &(lo, hi) in bad.iter().filter_map(|b| b.get(&c.node)).flatten() {
            for r in f.selection(self.m, lo as usize, hi as usize) {
                if r.y <= f.view.bottom() && r.bottom() >= f.view.y {
                    self.push(crate::spell::under(r.x, r.y + f.base, r.w, r.bottom()));
                }
            }
        }
        if let Some(k) = caret {
            let pos = if c.placeholder { 0 } else { k.pos };
            // O cursor é do campo, mesmo com o texto de exemplo de outro
            // tamanho.
            let mut h = f.line_h;
            let (x, y) = if c.placeholder {
                let mut y = f.area.y;
                if c.kind == CtlKind::Area {
                    h = line_box(self.m, s).1;
                } else {
                    h = field_line(self.m, s).1;
                    y += (f.line_h - h) / 2.0;
                }
                (f.area.x + f.rows[0].x, y)
            } else {
                f.caret_at(self.m, pos)
            };
            // No fim de um campo cheio, o cursor fica do lado de dentro.
            let x = x.min((f.area.right() - 1.0).max(f.area.x));
            self.push(DisplayItem::Rect {
                rect: Rect::new(x.round(), y, 1.0, h),
                color: s.inh().caret_color.unwrap_or(s.color),
            });
        }
        // Fora de uma `<textarea>`, o texto só precisa de recorte se passar.
        if c.kind == CtlKind::Area || f.max[0] > 0.0 || f.view.h < f.line_h {
            self.clip_since(mark, f.view);
        }
        if let Some(spin) = f.spin.filter(|_| self.spin_shown(c.node)) {
            self.paint_spin(spin, s);
        }
        if c.kind == CtlKind::Area && (f.max[0] > 0.5 || f.max[1] > 0.5) {
            self.scrolls_out.push(ScrollBox {
                node: c.node,
                rect: f.view,
                max: f.max,
                scroll: f.scroll,
                overscroll_contain: s.ext().scroll.overscroll_contain,
                fixed: false,
            });
            let bar = [0, 1].map(|i| if s.overflow_scroll[i] { f.max[i] } else { 0.0 });
            self.paint_scrollbar(
                s,
                f.view,
                f.view.w + f.max[0],
                f.view.h + f.max[1],
                f.scroll[0],
                f.scroll[1],
                bar[0],
                bar[1],
            );
        }
    }

    /// As setas de um número aparecem com o ponteiro em cima ou o foco.
    fn spin_shown(&self, node: NodeId) -> bool {
        let read_only = |e: &ElementData| e.attr("readonly").is_some();
        let locked =
            fields::disabled(self.doc, node) || self.doc.element(node).is_some_and(read_only);
        !locked && (rush_style::focused() == Some(node) || fields::spin_hover() == Some(node))
    }

    fn paint_spin(&mut self, r: Rect, s: &ComputedStyle) {
        if s.pseudo(PseudoElement::SpinButton)
            .is_some_and(|p| p.opacity <= 0.0)
        {
            return;
        }
        let cx = r.x + r.w / 2.0;
        let cy = r.y + r.h / 2.0;
        let color = icon_color(s, PseudoElement::SpinButton).with_alpha(130);
        for i in 0..4 {
            let w = 1.0 + 2.0 * i as f32;
            for y in [cy - 6.0 + i as f32, cy + 5.0 - i as f32] {
                self.push(DisplayItem::Rect {
                    rect: Rect::new((cx - w / 2.0).round(), y.round(), w, 1.0),
                    color,
                });
            }
        }
    }

    fn paint_date(&mut self, c: &Control, d: &Draft, s: &ComputedStyle, content: Rect) {
        let mark = self.mark();
        let font = s.font();
        let (_, lh) = field_line(self.m, s);
        let baseline = content.y + self.control_base(c, s, content.h).unwrap_or(0.0);
        let (parts, _) = date_parts(self.m, &font, d);
        let active = fields::part_of(c.node);
        let top = content.y + (content.h - lh) / 2.0;
        for p in &parts {
            // Os números encostam à direita da largura reservada.
            let named = d.kind == Kind::Month && p.seg.part == Some(0);
            let x = content.x
                + match p.seg.part {
                    Some(_) if named => p.x + 1.0,
                    Some(_) => p.x + p.w - 1.0 - p.text_w,
                    None => p.x,
                };
            let on = p.seg.part.is_some() && p.seg.part == active;
            if on {
                self.push(DisplayItem::RoundRect {
                    rect: Rect::new(x - 1.0, top - 1.0, p.text_w + 2.0, lh + 2.0),
                    radii: Radii::uniform(2.0),
                    color: Color::rgb(0x00, 0x78, 0xd7),
                });
            }
            let color = if on { Color::WHITE } else { s.color };
            self.push_tagged(
                DisplayItem::Text {
                    x,
                    baseline,
                    text: p.seg.text.clone().into(),
                    font,
                    color,
                },
                tag_of(s, TagProp::Color).filter(|_| !on),
            );
        }
        let locked = fields::disabled(self.doc, c.node);
        let icon = icon_rect(s, d.kind, content);
        if let Some(r) = icon.filter(|_| !locked) {
            let alpha = s
                .pseudo(PseudoElement::PickerIndicator)
                .map_or(1.0, |p| p.opacity);
            if alpha > 0.0 {
                let color = icon_color(s, PseudoElement::PickerIndicator)
                    .with_alpha((255.0 * alpha.min(1.0)) as u8);
                if d.kind == Kind::Time {
                    self.paint_clock(r, color);
                } else {
                    self.paint_calendar(r, color);
                }
            }
        }
        self.clip_since(mark, content.inset(-2.0));
    }

    fn paint_calendar(&mut self, r: Rect, color: Color) {
        let u = (r.w.min(r.h) - 4.0) / 16.0;
        let at = |x: f32, y: f32, w: f32, h: f32| {
            Rect::new(r.x + 2.0 + x * u, r.y + 2.0 + y * u, w * u, h * u)
        };
        self.push(DisplayItem::RoundBorder {
            rect: at(1.0, 1.0, 14.0, 14.0),
            radii: Radii::uniform(2.5 * u),
            width: 1.2 * u,
            color,
        });
        self.push(DisplayItem::Rect {
            rect: at(1.6, 4.6, 12.8, 1.2),
            color,
        });
        for (x, y) in [
            (4.0, 7.6),
            (7.1, 7.6),
            (10.2, 7.6),
            (4.0, 10.7),
            (7.1, 10.7),
        ] {
            self.push(DisplayItem::RoundRect {
                rect: at(x, y, 1.8, 1.8),
                radii: Radii::uniform(0.9 * u),
                color,
            });
        }
    }

    fn paint_clock(&mut self, r: Rect, color: Color) {
        let side = r.w.min(r.h) - 4.0;
        let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let u = side / 16.0;
        self.push(DisplayItem::RoundBorder {
            rect: Rect::new(cx - 7.5 * u, cy - 7.5 * u, 15.0 * u, 15.0 * u),
            radii: Radii::uniform(7.5 * u),
            width: 1.2 * u,
            color,
        });
        for rect in [
            Rect::new(cx - 0.6 * u, cy - 4.8 * u, 1.2 * u, 5.4 * u),
            Rect::new(cx - 0.6 * u, cy - 0.6 * u, 4.4 * u, 1.2 * u),
        ] {
            self.push(DisplayItem::Rect { rect, color });
        }
    }
}

/// Cor dos desenhos nativos: preta, ou clara se o texto do campo é claro
/// (tema escuro) ou a página inverteu o ícone.
fn icon_color(s: &ComputedStyle, p: PseudoElement) -> Color {
    let inverted = s.pseudo(p).is_some_and(|p| {
        p.filter
            .as_ref()
            .is_some_and(|f| f.iter().any(|f| matches!(f, Filter::Invert(v) if *v > 0.5)))
    });
    let c = s.color;
    let light = u32::from(c.r) * 3 + u32::from(c.g) * 6 + u32::from(c.b) > 1500;
    if inverted || light {
        Color::WHITE
    } else {
        Color::BLACK
    }
}
