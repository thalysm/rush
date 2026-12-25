//! Propriedades raras, guardadas fora do caminho quente do `ComputedStyle`
//! (um `Arc` opcional, criado só quando a cascata declara alguma delas):
//! `content` e contadores, listas de `background-*` por camada,
//! `background-clip`/`-origin`/`-attachment`, `outline`, `appearance`,
//! `accent-color`, `caret-color`, `quotes`, `list-style-image`, contêineres
//! (`container-type`) e rolagem (`scroll-snap-*`, `overscroll-behavior`,
//! `scrollbar-width`). Também os estilos dos pseudo-elementos do elemento.

use std::sync::Arc;

use rush_css::{parse_color, Value};
use rush_gfx::{Color, Line};

use crate::apply::{
    auto_tracks, bg_image, bg_position, bg_repeat, bg_size, border_width_kw, length,
};
use crate::{BgImage, BgPos, BgSize, ComputedStyle, Len, LenCtx, ListStyle, TextAlign, Track};

/// Um pedaço de `content` (`::before`/`::after`).
#[derive(Clone, Debug, PartialEq)]
pub enum ContentItem {
    Text(Box<str>),
    /// `attr(nome)`.
    Attr(Box<str>),
    /// `counter(nome, estilo)`.
    Counter(Box<str>, ListStyle),
    /// `counters(nome, "separador", estilo)`.
    Counters(Box<str>, Box<str>, ListStyle),
    OpenQuote,
    CloseQuote,
    NoOpenQuote,
    NoCloseQuote,
    /// `url()`: imagem no lugar do texto.
    Url(Box<str>),
}

/// Caixa de referência de `background-clip` / `background-origin`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BgBox {
    #[default]
    Border,
    Padding,
    Content,
    /// `background-clip: text`: o fundo só aparece dentro dos glifos.
    Text,
}

/// `background-*` por camada (a lista mais curta se repete, como na spec).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BgLists {
    pub sizes: Vec<BgSize>,
    pub positions: Vec<[BgPos; 2]>,
    pub repeats: Vec<[bool; 2]>,
    pub clips: Vec<BgBox>,
    pub origins: Vec<BgBox>,
    /// `background-attachment: fixed` por camada.
    pub fixed: Vec<bool>,
}

fn cycle<T: Copy>(list: &[T], i: usize, or: T) -> T {
    if list.is_empty() {
        or
    } else {
        list[i % list.len()]
    }
}

impl BgLists {
    pub fn size(&self, i: usize, or: BgSize) -> BgSize {
        cycle(&self.sizes, i, or)
    }
    pub fn position(&self, i: usize, or: [BgPos; 2]) -> [BgPos; 2] {
        cycle(&self.positions, i, or)
    }
    pub fn repeat(&self, i: usize, or: [bool; 2]) -> [bool; 2] {
        cycle(&self.repeats, i, or)
    }
    pub fn clip(&self, i: usize) -> BgBox {
        cycle(&self.clips, i, BgBox::Border)
    }
    pub fn origin(&self, i: usize) -> BgBox {
        cycle(&self.origins, i, BgBox::Padding)
    }
    pub fn is_fixed(&self, i: usize) -> bool {
        cycle(&self.fixed, i, false)
    }
}

/// `outline`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Outline {
    pub width: f32,
    /// `outline-style` diferente de `none`/`hidden`.
    pub visible: bool,
    /// `outline-style: auto`: o anel de foco do navegador.
    pub auto: bool,
    pub line: Line,
    /// `None` = `currentColor` (ou a cor do anel de foco, com `auto`).
    pub color: Option<Color>,
    pub offset: f32,
}

impl Default for Outline {
    fn default() -> Self {
        Outline {
            width: 3.0,
            visible: false,
            auto: false,
            line: Line::Solid,
            color: None,
            offset: 0.0,
        }
    }
}

/// Cor do anel de foco do Chrome (`-webkit-focus-ring-color`).
pub const FOCUS_RING: Color = Color {
    r: 0x10,
    g: 0x10,
    b: 0x10,
    a: 255,
};

/// Eixos de `scroll-snap-type` e alinhamento de `scroll-snap-align`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Snap {
    #[default]
    None,
    Start,
    Center,
    End,
}

/// Propriedades de rolagem de um contêiner.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollProps {
    /// `scroll-snap-type`: (x, y) ligados e se é `mandatory`.
    pub snap_axes: [bool; 2],
    pub snap_mandatory: bool,
    /// `scroll-snap-align` (x, y) do filho.
    pub snap_align: [Snap; 2],
    /// `overscroll-behavior` (x, y): `contain`/`none` não propagam a rolagem.
    pub overscroll_contain: [bool; 2],
    /// `scrollbar-width`: 0 auto, 1 thin, 2 none.
    pub scrollbar_width: u8,
    /// `scrollbar-color`: (polegar, trilho).
    pub scrollbar_color: Option<(Color, Color)>,
    /// `scroll-margin` (topo, direita, base, esquerda) em px.
    pub margin: [f32; 4],
    /// `scroll-padding` (topo, direita, base, esquerda) em px.
    pub padding: [f32; 4],
}

/// Medida de um lado de `border-image-width` / `-outset`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BorderSide {
    /// Múltiplo da largura da borda.
    Times(f32),
    Len(Len),
}

/// `border-image`: a imagem cortada em nove partes sobre a borda.
#[derive(Clone, Debug, PartialEq)]
pub struct BorderImage {
    pub source: Option<BgImage>,
    /// Cortes (topo, direita, base, esquerda): px da imagem ou `%`.
    pub slice: [Len; 4],
    pub fill: bool,
    pub width: [BorderSide; 4],
    pub outset: [BorderSide; 4],
    /// Os lados se repetem (`repeat`, `round`, `space`) em vez de esticar.
    pub repeat: [bool; 2],
}

impl Default for BorderImage {
    fn default() -> Self {
        Self {
            source: None,
            slice: [Len::Pct(100.0); 4],
            fill: false,
            width: [BorderSide::Times(1.0); 4],
            outset: [BorderSide::Times(0.0); 4],
            repeat: [false; 2],
        }
    }
}

/// Um a quatro valores, na ordem de `margin`.
fn four_sides<T: Copy>(v: &[T]) -> Option<[T; 4]> {
    Some(match *v {
        [a] => [a; 4],
        [a, b] => [a, b, a, b],
        [a, b, c] => [a, b, c, b],
        [a, b, c, d] => [a, b, c, d],
        _ => return None,
    })
}

/// `border-image` e as propriedades longas.
fn border_image(
    name: &str,
    vals: &[Value],
    b: &mut BorderImage,
    s: &ComputedStyle,
    c: &LenCtx,
) -> bool {
    let sides = |vals: &[Value]| -> Option<[BorderSide; 4]> {
        let v: Option<Vec<BorderSide>> = vals
            .iter()
            .map(|v| match v {
                Value::Number(n) => Some(BorderSide::Times(*n)),
                v => length(v, c).map(BorderSide::Len),
            })
            .collect();
        four_sides(&v?)
    };
    let slice = |vals: &[Value], b: &mut BorderImage| -> bool {
        let nums: Vec<Len> = vals
            .iter()
            .filter_map(|v| match v {
                Value::Number(n) => Some(Len::Px(*n)),
                Value::Percent(p) => Some(Len::Pct(*p)),
                _ => None,
            })
            .collect();
        b.fill = vals.iter().any(|v| v.is_ident("fill"));
        match four_sides(&nums) {
            Some(v) if nums.len() + b.fill as usize == vals.len() => {
                b.slice = v;
                true
            }
            _ => false,
        }
    };
    let repeat = |vals: &[&Value]| -> Option<[bool; 2]> {
        let v: Option<Vec<bool>> = vals
            .iter()
            .map(|v| match v.ident()?.to_ascii_lowercase().as_str() {
                "stretch" => Some(false),
                "repeat" | "round" | "space" => Some(true),
                _ => None,
            })
            .collect();
        match v?[..] {
            [a] => Some([a; 2]),
            [a, b] => Some([a, b]),
            _ => None,
        }
    };
    let set = |to: &mut [BorderSide; 4], v: Option<[BorderSide; 4]>| {
        if let Some(v) = v {
            *to = v;
        }
        v.is_some()
    };
    match name {
        "border-image-source" => {
            b.source = vals.first().and_then(|v| bg_image(v, s, c));
            b.source.is_some() || vals.first().is_some_and(|v| v.is_ident("none"))
        }
        "border-image-slice" => slice(vals, b),
        "border-image-width" => set(&mut b.width, sides(vals)),
        "border-image-outset" => set(&mut b.outset, sides(vals)),
        "border-image-repeat" => match repeat(&vals.iter().collect::<Vec<_>>()) {
            Some(r) => {
                b.repeat = r;
                true
            }
            None => false,
        },
        "border-image" => {
            *b = BorderImage::default();
            let mut groups: [Vec<Value>; 3] = Default::default();
            let mut rep = Vec::new();
            let mut g = 0;
            for v in vals {
                if let Some(img) = bg_image(v, s, c) {
                    b.source = Some(img);
                } else if *v == Value::Slash {
                    g = (g + 1).min(2);
                } else if repeat(&[v]).is_some() {
                    rep.push(v);
                } else if !v.is_ident("none") {
                    groups[g].push(v.clone());
                }
            }
            if !rep.is_empty() {
                match repeat(&rep) {
                    Some(r) => b.repeat = r,
                    None => return false,
                }
            }
            (groups[0].is_empty() || slice(&groups[0], b))
                && (groups[1].is_empty() || set(&mut b.width, sides(&groups[1])))
                && (groups[2].is_empty() || set(&mut b.outset, sides(&groups[2])))
        }
        _ => false,
    }
}

/// Contêiner de consulta (`container-type`, `container-name`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ContainerSpec {
    /// 1 = `inline-size`, 2 = `size`.
    pub kind: u8,
    pub names: Vec<Box<str>>,
}

/// Forma CSS de `clip-path` (resolvida no layout usando a border box).
#[derive(Clone, Debug, PartialEq)]
pub enum ClipPath {
    Inset {
        top: Len,
        right: Len,
        bottom: Len,
        left: Len,
        radii: [(Len, Len); 4],
    },
    Circle {
        /// `None` = `closest-side`.
        r: Option<Len>,
        cx: BgPos,
        cy: BgPos,
    },
    Ellipse {
        rx: Option<Len>,
        ry: Option<Len>,
        cx: BgPos,
        cy: BgPos,
    },
    Polygon {
        pts: Vec<(Len, Len)>,
        evenodd: bool,
    },
    /// `path("M0 0…")`: em px, a partir do canto da caixa e sem o `zoom`.
    Path {
        d: Box<str>,
        evenodd: bool,
        zoom: f32,
    },
}

/// Colunas de texto (`columns`, `column-*`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Columns {
    pub count: Option<u16>,
    /// `column-width` em px.
    pub width: Option<f32>,
    /// `column-rule`: largura e cor (`None` = `currentColor`); 0 = nenhuma.
    pub rule_width: f32,
    pub rule_visible: bool,
    pub rule_color: Option<Color>,
    /// `column-fill: auto` (enche uma coluna de cada vez).
    pub fill_auto: bool,
}

/// `grid-auto-*`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GridAuto {
    pub cols: Vec<Track>,
    pub rows: Vec<Track>,
    /// `grid-auto-flow: column`.
    pub by_column: bool,
    pub dense: bool,
}

/// Espaço 3D que um elemento estabelece para os filhos.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Space {
    /// `perspective` em px.
    pub perspective: Option<f32>,
    pub origin: [Len; 2],
    /// `transform-style: preserve-3d`.
    pub preserve: bool,
}

impl Default for Space {
    fn default() -> Self {
        Space {
            perspective: None,
            origin: [Len::Pct(50.0); 2],
            preserve: false,
        }
    }
}

impl Ext {
    /// Estabelece um espaço 3D para os filhos?
    pub fn is_space(&self) -> bool {
        self.space
            .as_deref()
            .is_some_and(|s| s.preserve || s.perspective.is_some())
    }
}

/// Muda o [`Space`] do elemento; volta a `None` quando nada sobra.
fn set_space(s: &mut ComputedStyle, f: impl FnOnce(&mut Space)) {
    let mut sp = s.ext().space.as_deref().copied().unwrap_or_default();
    let had = s.ext().space.is_some();
    f(&mut sp);
    if had || sp != Space::default() {
        s.ext_mut().space = Some(Box::new(sp));
    }
}

/// Liga ou desliga bits de `hints`.
pub(crate) fn set_hints(s: &mut ComputedStyle, mask: u8, on: u8) {
    let v = s.ext().hints & !mask | on;
    if v != s.ext().hints {
        s.ext_mut().hints = v;
    }
}

/// Declarações de propriedades do SVG (`fill`, `stroke-width`...), cruas:
/// quem entende os valores é o rasterizador.
pub type SvgProps = Vec<(Box<str>, Box<[Value]>)>;

/// Propriedades do SVG aceitas em CSS.
const SVG_PROPS: &[&str] = &[
    "fill",
    "fill-opacity",
    "fill-rule",
    "stroke",
    "stroke-width",
    "stroke-opacity",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "stroke-dasharray",
    "stroke-dashoffset",
    "stop-color",
    "stop-opacity",
    "clip-rule",
    "paint-order",
    "vector-effect",
    "text-anchor",
    "dominant-baseline",
    "cx",
    "cy",
    "r",
    "rx",
    "ry",
    "x",
    "y",
    "d",
];

/// Propriedades raras não herdadas.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ext {
    /// O estilo de `@starting-style`, em quem tem transições.
    pub starting: Option<Arc<ComputedStyle>>,
    /// `None` = `normal`/`none` (sem caixa gerada em `::before`/`::after`).
    pub content: Option<Arc<[ContentItem]>>,
    pub counter_reset: Vec<(Box<str>, i32)>,
    pub counter_increment: Vec<(Box<str>, i32)>,
    pub counter_set: Vec<(Box<str>, i32)>,
    pub bg: Option<Arc<BgLists>>,
    pub outline: Outline,
    pub deco: Deco,
    /// `appearance: none`: controles de formulário sem o desenho nativo.
    pub appearance_none: bool,
    pub container: Option<ContainerSpec>,
    pub scroll: ScrollProps,
    /// `text-overflow: ellipsis`.
    pub text_overflow_ellipsis: bool,
    /// `-webkit-line-clamp` / `line-clamp` (número máximo de linhas).
    pub line_clamp: Option<u32>,
    /// `clip-path: inset(...) / circle(...) / ellipse(...) / polygon(...)`.
    pub clip_path: Option<Arc<ClipPath>>,
    /// `clip: rect(topo, direita, base, esquerda)` a partir do canto
    /// superior esquerdo; só vale para absolutos e `fixed`.
    pub clip: Option<Box<[Len; 4]>>,
    /// `border-image` (só com imagem de origem).
    pub border_image: Option<Arc<BorderImage>>,
    /// `object-position` (`None` = `50% 50%`).
    pub object_position: Option<[BgPos; 2]>,
    /// `table-layout: fixed`.
    pub table_layout_fixed: bool,
    /// `content-visibility`: `0` = visible, `1` = auto, `2` = hidden.
    pub content_visibility: u8,
    pub grid_auto: Option<Arc<GridAuto>>,
    pub columns: Columns,
    /// `column-span: all`.
    pub column_span_all: bool,
    pub svg: SvgProps,
    /// Quem pede contexto de empilhamento ou bloco contêiner sem mudar a
    /// pintura: bit 0 e 1 `will-change`, 2 `contain`, 3 `transform` neutro.
    pub hints: u8,
    /// `perspective`, `transform-style` e `backface-visibility`.
    pub space: Option<Box<Space>>,
    /// Terceiro valor de `transform-origin`.
    pub origin_z: f32,
    pub backface_hidden: bool,
    /// `clip-path: url(#id)` (só entre elementos SVG).
    pub clip_path_url: Option<Box<str>>,
    /// `break-before` (e `page-break-before`): ver [`BREAK_AVOID`] e
    /// [`BREAK_PAGE`]; `0` = `auto`.
    pub break_before: u8,
    /// `break-after` (e `page-break-after`), como `break_before`.
    pub break_after: u8,
    /// `break-inside: avoid` (e `avoid-page`, `avoid-column`,
    /// `page-break-inside: avoid`).
    pub break_inside_avoid: bool,
    /// Lugar na camada de cima (ver [`crate::top_layer`]): o `::backdrop`
    /// fica com `2n` e o elemento com `2n + 1`.
    pub top: Option<u32>,
}

/// `break-before`/`break-after: avoid` (`avoid-page`).
pub const BREAK_AVOID: u8 = 1;
/// Quebra de página forçada (`page`, `always`, `left`, `right`, `recto`,
/// `verso`).
pub const BREAK_PAGE: u8 = 2;

/// Par de strings para aspas tipográficas (`quotes`).
pub type QuotePairs = Arc<[(Box<str>, Box<str>)]>;

/// Propriedades raras herdadas.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Inh {
    pub accent_color: Option<Color>,
    /// `color-scheme`, já casado com a preferência da pessoa: cores escuras.
    pub dark: bool,
    /// `forced-color-adjust: none`: fora do alto contraste.
    pub own_colors: bool,
    pub caret_color: Option<Color>,
    /// `quotes` (`None` = `auto`: aspas do idioma, “ ” e ‘ ’).
    pub quotes: Option<QuotePairs>,
    /// `list-style-image: url()`.
    pub list_style_image: Option<Box<str>>,
    /// `list-style-position: inside`.
    pub list_inside: bool,
    /// `direction: rtl`.
    pub rtl: bool,
    /// `word-break`: 0 normal, 1 break-all, 2 keep-all.
    pub word_break: u8,
    /// `overflow-wrap` (`word-wrap`): 0 normal, 1 break-word, 2 anywhere.
    /// Sem ele, uma palavra maior que a linha transborda em vez de partir.
    pub overflow_wrap: u8,
    /// `line-break`: 0 normal/auto, 1 strict, 2 loose, 3 anywhere.
    pub line_break: u8,
    /// `-webkit-text-stroke-width`, em px.
    pub text_stroke_width: f32,
    /// `-webkit-text-stroke-color` (`None` = `currentcolor`).
    pub text_stroke_color: Option<Color>,
    /// `-webkit-text-fill-color` (`None` = `currentcolor`).
    pub text_fill_color: Option<Color>,
    /// `pointer-events: none`.
    pub pointer_events_none: bool,
    /// `text-indent` (`None` = `0px`).
    pub text_indent: Option<Len>,
    /// `word-spacing` em px.
    pub word_spacing: f32,
    /// `text-align-last` (`None` = `auto`).
    pub align_last: Option<TextAlign>,
    /// `text-underline-offset` (`None` = `auto`).
    pub underline_offset: Option<Len>,
    /// `user-select: none`.
    pub user_select_none: bool,
    /// `cursor` (`None` = `auto`).
    pub cursor: Option<&'static str>,
    /// `border-spacing` (x, y) em px.
    pub border_spacing: [f32; 2],
    /// `border-collapse: collapse`.
    pub border_collapse: bool,
    /// `caption-side: bottom`.
    pub caption_bottom: bool,
    /// `tab-size` em caracteres (`None` = 8).
    pub tab_size: Option<f32>,
    /// `orphans` (`0` = o padrão, 2).
    pub orphans: u8,
    /// `widows` (`0` = o padrão, 2).
    pub widows: u8,
    /// `print-color-adjust: exact` (`-webkit-print-color-adjust`): fundos
    /// e cores saem na impressão mesmo sem "imprimir fundos".
    pub print_exact: bool,
    /// Texto que a pessoa pode editar (`contenteditable`, que o Chrome
    /// traduz em `-webkit-user-modify`).
    pub editable: bool,
    /// `zoom`, multiplicado pelo dos ancestrais (`None` = 1).
    pub zoom: Option<f32>,
}

/// Traço de `text-decoration`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DecoLine {
    #[default]
    Solid,
    Double,
    Dotted,
    Dashed,
    Wavy,
}

/// `text-decoration-style`, `-color` (`None` = `currentcolor`) e
/// `-thickness` (`None` = `auto`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Deco {
    pub line: DecoLine,
    pub color: Option<Color>,
    pub thickness: Option<Len>,
}

impl Deco {
    /// Lê uma parte do atalho `text-decoration`; `false`: não é daqui.
    pub(crate) fn read(&mut self, v: &Value, c: &LenCtx) -> bool {
        let word = v.ident().map(str::to_ascii_lowercase);
        match word.as_deref() {
            Some("solid") => self.line = DecoLine::Solid,
            Some("double") => self.line = DecoLine::Double,
            Some("dotted") => self.line = DecoLine::Dotted,
            Some("dashed") => self.line = DecoLine::Dashed,
            Some("wavy") => self.line = DecoLine::Wavy,
            Some("auto" | "from-font") => self.thickness = None,
            Some("currentcolor") => self.color = None,
            _ => match (rush_css::parse_color(v), length(v, c)) {
                (Some(k), _) => self.color = Some(k),
                (_, Some(l @ (Len::Px(_) | Len::Pct(_)))) => self.thickness = Some(l),
                _ => return false,
            },
        }
        true
    }
}

/// Estilos dos pseudo-elementos de um elemento (só os que alguma regra
/// estiliza; `before`/`after` só com `content`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pseudos {
    pub before: Option<ComputedStyle>,
    pub first_letter: Option<ComputedStyle>,
    pub after: Option<ComputedStyle>,
    pub marker: Option<ComputedStyle>,
    pub placeholder: Option<ComputedStyle>,
    pub selection: Option<ComputedStyle>,
    pub spin_button: Option<ComputedStyle>,
    pub picker_indicator: Option<ComputedStyle>,
    /// `::file-selector-button`.
    pub file_button: Option<ComputedStyle>,
    /// O trilho e a parte cheia de um `<progress>` ou `<meter>`.
    pub gauge_bar: Option<ComputedStyle>,
    pub gauge_value: Option<ComputedStyle>,
    /// `::backdrop` (só de quem está na camada de cima).
    pub backdrop: Option<ComputedStyle>,
}

impl ComputedStyle {
    /// Propriedades raras não herdadas (padrões se nenhuma foi declarada).
    pub fn ext(&self) -> &Ext {
        static DEFAULT: std::sync::OnceLock<Ext> = std::sync::OnceLock::new();
        self.ext
            .as_deref()
            .unwrap_or_else(|| DEFAULT.get_or_init(Ext::default))
    }

    /// Propriedades raras herdadas (padrões se nenhuma foi declarada).
    pub fn inh(&self) -> &Inh {
        static DEFAULT: std::sync::OnceLock<Inh> = std::sync::OnceLock::new();
        self.inh
            .as_deref()
            .unwrap_or_else(|| DEFAULT.get_or_init(Inh::default))
    }

    pub fn ext_mut(&mut self) -> &mut Ext {
        Arc::make_mut(self.ext.get_or_insert_with(Default::default))
    }

    pub fn inh_mut(&mut self) -> &mut Inh {
        Arc::make_mut(self.inh.get_or_insert_with(Default::default))
    }

    /// Listas de `background-*` por camada, se declaradas.
    pub fn bg_lists(&self) -> Option<&BgLists> {
        self.ext.as_ref()?.bg.as_deref()
    }

    /// `background-clip: text` em alguma camada.
    pub fn bg_clip_text(&self) -> bool {
        self.bg_lists()
            .is_some_and(|b| b.clips.contains(&BgBox::Text))
    }

    /// Estilo de um pseudo-elemento, se alguma regra o estiliza.
    pub fn pseudo(&self, which: rush_css::PseudoElement) -> Option<&ComputedStyle> {
        use rush_css::PseudoElement as P;
        let p = self.pseudo.as_deref()?;
        match which {
            P::Before => p.before.as_ref(),
            P::After => p.after.as_ref(),
            P::Marker => p.marker.as_ref(),
            P::Placeholder => p.placeholder.as_ref(),
            P::Selection => p.selection.as_ref(),
            P::SpinButton => p.spin_button.as_ref(),
            P::PickerIndicator => p.picker_indicator.as_ref(),
            P::FileSelectorButton => p.file_button.as_ref(),
            P::ProgressBar | P::MeterBar => p.gauge_bar.as_ref(),
            P::ProgressValue | P::MeterValue => p.gauge_value.as_ref(),
            P::Backdrop => p.backdrop.as_ref(),
            _ => None,
        }
    }
}

fn bg_box(v: &Value) -> Option<BgBox> {
    Some(match v.ident()?.to_ascii_lowercase().as_str() {
        "border-box" => BgBox::Border,
        "padding-box" => BgBox::Padding,
        "content-box" => BgBox::Content,
        "text" => BgBox::Text,
        _ => return None,
    })
}

fn counter_style(v: Option<&Value>) -> ListStyle {
    let Some(k) = v.and_then(Value::ident) else {
        return ListStyle::Decimal;
    };
    match k.to_ascii_lowercase().as_str() {
        "none" => ListStyle::None,
        "disc" => ListStyle::Disc,
        "circle" => ListStyle::Circle,
        "square" => ListStyle::Square,
        "lower-alpha" | "lower-latin" => ListStyle::LowerAlpha,
        "upper-alpha" | "upper-latin" => ListStyle::UpperAlpha,
        "lower-roman" => ListStyle::LowerRoman,
        "upper-roman" => ListStyle::UpperRoman,
        "disclosure-open" => ListStyle::DisclosureOpen,
        "disclosure-closed" => ListStyle::DisclosureClosed,
        _ => ListStyle::Decimal,
    }
}

/// `content` como lista de itens (`None` = `normal`/`none`).
fn content(vals: &[Value]) -> Option<Option<Arc<[ContentItem]>>> {
    if let [v] = vals {
        if v.is_ident("none") || v.is_ident("normal") {
            return Some(None);
        }
    }
    let mut out = Vec::new();
    for v in vals {
        match v {
            // Texto alternativo (`content: "x" / "alt"`): ignorado.
            Value::Slash => break,
            Value::Str(s) => out.push(ContentItem::Text(s.clone())),
            Value::Url(u) => out.push(ContentItem::Url(u.clone())),
            Value::Ident(k) => out.push(match k.to_ascii_lowercase().as_str() {
                "open-quote" => ContentItem::OpenQuote,
                "close-quote" => ContentItem::CloseQuote,
                "no-open-quote" => ContentItem::NoOpenQuote,
                "no-close-quote" => ContentItem::NoCloseQuote,
                _ => return None,
            }),
            Value::Func(f, args) => {
                let parts: Vec<&[Value]> = args.split(|a| *a == Value::Comma).collect();
                let first = parts.first().and_then(|p| p.first());
                match &**f {
                    "attr" => out.push(ContentItem::Attr(first?.ident()?.into())),
                    "counter" => out.push(ContentItem::Counter(
                        first?.ident()?.into(),
                        counter_style(parts.get(1).and_then(|p| p.first())),
                    )),
                    "counters" => {
                        let sep = match parts.get(1).and_then(|p| p.first()) {
                            Some(Value::Str(s)) => s.clone(),
                            _ => return None,
                        };
                        out.push(ContentItem::Counters(
                            first?.ident()?.into(),
                            sep,
                            counter_style(parts.get(2).and_then(|p| p.first())),
                        ))
                    }
                    "url" => {
                        if let Some(Value::Str(u)) = first {
                            out.push(ContentItem::Url(u.clone()));
                        }
                    }
                    // Degradês e afins: sem imagem gerada.
                    _ => {}
                }
            }
            _ => return None,
        }
    }
    Some(Some(Arc::from(out)))
}

/// `counter-reset` / `counter-increment` / `counter-set`.
fn counter_list(vals: &[Value], default: i32) -> Option<Vec<(Box<str>, i32)>> {
    if let [v] = vals {
        if v.is_ident("none") {
            return Some(Vec::new());
        }
    }
    let mut out: Vec<(Box<str>, i32)> = Vec::new();
    for v in vals {
        match v {
            Value::Ident(n) => out.push((n.clone(), default)),
            Value::Func(f, a) if &**f == "reversed" => {
                if let Some(n) = a.first().and_then(Value::ident) {
                    out.push((n.into(), default));
                }
            }
            Value::Number(k) => out.last_mut()?.1 = *k as i32,
            _ => return None,
        }
    }
    Some(out)
}

fn color_of(v: &Value, s: &ComputedStyle) -> Option<Color> {
    if v.is_ident("currentcolor") {
        Some(s.color)
    } else {
        parse_color(v)
    }
}

fn px(v: &Value, c: &LenCtx) -> Option<f32> {
    match length(v, c)? {
        Len::Px(p) => Some(p),
        _ => None,
    }
}

fn outline_style(o: &mut Outline, k: &str) -> bool {
    o.auto = k.eq_ignore_ascii_case("auto");
    let Some(line) = Line::parse(k).or(o.auto.then_some(Line::Solid)) else {
        return false;
    };
    o.visible = line.on();
    if o.visible {
        o.line = line;
    }
    true
}

/// Os lados (na ordem dos valores) de `scroll-margin*` (`true`) ou
/// `scroll-padding*`.
fn scroll_sides(name: &str) -> Option<(bool, &'static [usize])> {
    let margin = name.strip_prefix("scroll-margin");
    let rest = margin.or_else(|| name.strip_prefix("scroll-padding"))?;
    let sides: &[usize] = match rest {
        "" => &[0, 1, 2, 3],
        "-top" | "-block-start" => &[0],
        "-right" | "-inline-end" => &[1],
        "-bottom" | "-block-end" => &[2],
        "-left" | "-inline-start" => &[3],
        "-block" => &[0, 2],
        "-inline" => &[3, 1],
        _ => return None,
    };
    Some((margin.is_some(), sides))
}

fn snap(k: &str) -> Option<Snap> {
    Some(match k {
        "none" => Snap::None,
        "start" => Snap::Start,
        "center" => Snap::Center,
        "end" => Snap::End,
        _ => return None,
    })
}

fn grid_auto(s: &mut ComputedStyle) -> &mut GridAuto {
    Arc::make_mut(s.ext_mut().grid_auto.get_or_insert_with(Default::default))
}

/// Volta uma propriedade deste módulo ao valor de `src` (`inherit`,
/// `initial`, `unset`). `false`: não é daqui.
/// O esquema usado para uma lista `color-scheme`: o preferido, se a página
/// aceita; sem ele, o que ela aceita.
pub(crate) fn scheme_is_dark<'a>(words: impl Iterator<Item = &'a str>, prefers: bool) -> bool {
    let (mut light, mut dark) = (false, false);
    for w in words {
        light |= w.eq_ignore_ascii_case("light");
        dark |= w.eq_ignore_ascii_case("dark");
    }
    dark && (prefers || !light)
}

pub(crate) fn copy(s: &mut ComputedStyle, src: &ComputedStyle, name: &str) -> bool {
    macro_rules! inh {
        ($($f:ident),+) => {{
            if $(s.inh().$f != src.inh().$f)||+ {
                let from = src.inh().clone();
                let to = s.inh_mut();
                $(to.$f = from.$f;)+
            }
        }};
    }
    macro_rules! ext {
        ($($f:ident).+) => {{
            if s.ext().$($f).+ != src.ext().$($f).+ {
                s.ext_mut().$($f).+ = src.ext().$($f).+.clone();
            }
        }};
    }
    match name {
        "accent-color" => inh!(accent_color),
        "color-scheme" => inh!(dark),
        "forced-color-adjust" => inh!(own_colors),
        "caret-color" => inh!(caret_color),
        "quotes" => inh!(quotes),
        "list-style-image" => inh!(list_style_image),
        "list-style-position" => inh!(list_inside),
        "direction" => inh!(rtl),
        "word-break" => inh!(word_break),
        "overflow-wrap" | "word-wrap" => inh!(overflow_wrap),
        "line-break" => inh!(line_break),
        "-webkit-text-stroke" => inh!(text_stroke_width, text_stroke_color),
        "-webkit-text-stroke-width" => inh!(text_stroke_width),
        "-webkit-text-stroke-color" => inh!(text_stroke_color),
        "-webkit-text-fill-color" => inh!(text_fill_color),
        "pointer-events" => inh!(pointer_events_none),
        "text-indent" => inh!(text_indent),
        "word-spacing" => inh!(word_spacing),
        "text-align-last" => inh!(align_last),
        "text-underline-offset" => inh!(underline_offset),
        "text-decoration-style" | "text-decoration-color" | "text-decoration-thickness" => {
            if s.ext().deco != src.ext().deco {
                let (from, to) = (src.ext().deco, &mut s.ext_mut().deco);
                match name {
                    "text-decoration-style" => to.line = from.line,
                    "text-decoration-color" => to.color = from.color,
                    _ => to.thickness = from.thickness,
                }
            }
        }
        "cursor" => inh!(cursor),
        "user-select" | "-webkit-user-select" | "-moz-user-select" => inh!(user_select_none),
        "border-spacing" => inh!(border_spacing),
        "border-collapse" => inh!(border_collapse),
        "caption-side" => inh!(caption_bottom),
        "tab-size" | "-moz-tab-size" => inh!(tab_size),
        "content" => ext!(content),
        "counter-reset" => ext!(counter_reset),
        "counter-increment" => ext!(counter_increment),
        "counter-set" => ext!(counter_set),
        "outline" => ext!(outline),
        "outline-width" => ext!(outline.width),
        "outline-style" => {
            ext!(outline.visible);
            ext!(outline.auto);
            ext!(outline.line);
        }
        "outline-color" => ext!(outline.color),
        "outline-offset" => ext!(outline.offset),
        "appearance" | "-webkit-appearance" | "-moz-appearance" => ext!(appearance_none),
        "container" | "container-type" | "container-name" => ext!(container),
        "scroll-snap-type" => {
            ext!(scroll.snap_axes);
            ext!(scroll.snap_mandatory);
        }
        "scroll-snap-align" => ext!(scroll.snap_align),
        "perspective" | "perspective-origin" | "transform-style" => ext!(space),
        "backface-visibility" => ext!(backface_hidden),
        "will-change" => set_hints(s, 0b11, src.ext().hints & 0b11),
        "contain" => set_hints(s, 0b100, src.ext().hints & 0b100),
        "overscroll-behavior" => ext!(scroll.overscroll_contain),
        n if n.starts_with("scroll-margin") || n.starts_with("scroll-padding") => {
            let Some((margin, sides)) = scroll_sides(n) else {
                return false;
            };
            for &i in sides {
                let (from, old) = (&src.ext().scroll, &s.ext().scroll);
                if margin && from.margin[i] != old.margin[i] {
                    s.ext_mut().scroll.margin[i] = from.margin[i];
                } else if !margin && from.padding[i] != old.padding[i] {
                    s.ext_mut().scroll.padding[i] = from.padding[i];
                }
            }
        }
        "scrollbar-width" => ext!(scroll.scrollbar_width),
        "scrollbar-color" => ext!(scroll.scrollbar_color),
        "text-overflow" => ext!(text_overflow_ellipsis),
        "clip" => ext!(clip),
        "-webkit-line-clamp" | "line-clamp" => ext!(line_clamp),
        "clip-path" | "-webkit-clip-path" => {
            ext!(clip_path);
            ext!(clip_path_url);
        }
        "object-position" => ext!(object_position),
        "border-image" | "-webkit-border-image" => ext!(border_image),
        "table-layout" => ext!(table_layout_fixed),
        "content-visibility" => ext!(content_visibility),
        "grid-auto-columns" | "grid-auto-rows" | "grid-auto-flow" => ext!(grid_auto),
        "columns" | "column-count" | "column-width" | "column-rule" => ext!(columns),
        "column-span" => ext!(column_span_all),
        "break-inside" => ext!(break_inside_avoid),
        "background-clip"
        | "-webkit-background-clip"
        | "background-origin"
        | "background-attachment" => ext!(bg),
        n if SVG_PROPS.contains(&n) => {
            // Herdadas no próprio rasterizador: sem declaração, vale o pai.
            if s.ext().svg.iter().any(|(k, _)| **k == *n) {
                s.ext_mut().svg.retain(|(k, _)| **k != *n);
            }
        }
        _ => return false,
    }
    true
}

/// Propriedades deste módulo. `None`: não é daqui (segue para o resto da
/// cascata); `Some(ok)`: aplicada (ou inválida).
pub(crate) fn apply(s: &mut ComputedStyle, name: &str, vals: &[Value], c: &LenCtx) -> Option<bool> {
    let v0 = vals.first()?;
    let kw = v0.ident().map(str::to_ascii_lowercase).unwrap_or_default();
    let ok = match name {
        "content" => match content(vals) {
            Some(v) => {
                if v.is_some() || s.ext.is_some() {
                    s.ext_mut().content = v;
                }
                true
            }
            None => false,
        },
        "counter-reset" | "counter-increment" | "counter-set" => {
            let default = i32::from(name == "counter-increment");
            match counter_list(vals, default) {
                Some(list) => {
                    if !list.is_empty() || s.ext.is_some() {
                        let e = s.ext_mut();
                        match name {
                            "counter-reset" => e.counter_reset = list,
                            "counter-increment" => e.counter_increment = list,
                            _ => e.counter_set = list,
                        }
                    }
                    true
                }
                None => false,
            }
        }
        "quotes" => {
            if kw == "auto" {
                if s.inh.is_some() {
                    s.inh_mut().quotes = None;
                }
                true
            } else if kw == "none" {
                s.inh_mut().quotes = Some(Arc::from(Vec::new()));
                true
            } else {
                let strs: Vec<Box<str>> = vals
                    .iter()
                    .filter_map(|v| match v {
                        Value::Str(x) => Some(x.clone()),
                        _ => None,
                    })
                    .collect();
                if strs.len() < 2 || strs.len() % 2 != 0 {
                    return Some(false);
                }
                let pairs: Vec<(Box<str>, Box<str>)> = strs
                    .chunks(2)
                    .map(|p| (p[0].clone(), p[1].clone()))
                    .collect();
                s.inh_mut().quotes = Some(Arc::from(pairs));
                true
            }
        }
        "color-scheme" => {
            let words = || vals.iter().filter_map(|v| v.ident());
            if words().count() != vals.len() || vals.is_empty() {
                return Some(false);
            }
            let dark = scheme_is_dark(words(), c.dark);
            if dark || s.inh.is_some() {
                s.inh_mut().dark = dark;
            }
            true
        }
        "forced-color-adjust" => {
            if !matches!(&*kw, "auto" | "none" | "preserve-parent-color") {
                return Some(false);
            }
            s.inh_mut().own_colors = kw != "auto";
            true
        }
        "accent-color" => {
            let c = if kw == "auto" { None } else { color_of(v0, s) };
            if c.is_none() && kw != "auto" {
                return Some(false);
            }
            if c.is_some() || s.inh.is_some() {
                s.inh_mut().accent_color = c;
            }
            true
        }
        "caret-color" => {
            let c = if kw == "auto" { None } else { color_of(v0, s) };
            if c.is_none() && kw != "auto" {
                return Some(false);
            }
            if c.is_some() || s.inh.is_some() {
                s.inh_mut().caret_color = c;
            }
            true
        }
        "-webkit-text-fill-color" | "-webkit-text-stroke-color" => {
            let c = if kw == "currentcolor" {
                None
            } else {
                parse_color(v0)
            };
            if c.is_none() && kw != "currentcolor" {
                return Some(false);
            }
            if c.is_some() || s.inh.is_some() {
                let i = s.inh_mut();
                if name == "-webkit-text-fill-color" {
                    i.text_fill_color = c;
                } else {
                    i.text_stroke_color = c;
                }
            }
            true
        }
        "-webkit-text-stroke-width" => match border_width_kw(v0, c) {
            Some(w) => {
                if w > 0.0 || s.inh.is_some() {
                    s.inh_mut().text_stroke_width = w;
                }
                true
            }
            None => false,
        },
        "-webkit-text-stroke" => {
            // `<largura> || <cor>`; o que faltar volta ao inicial.
            let (mut w, mut col, mut ok) = (None, None, vals.len() <= 2);
            for v in vals {
                if w.is_none() {
                    if let Some(x) = border_width_kw(v, c) {
                        w = Some(x);
                        continue;
                    }
                }
                if col.is_none() && (v.is_ident("currentcolor") || parse_color(v).is_some()) {
                    col = Some(parse_color(v));
                    continue;
                }
                ok = false;
            }
            if !ok {
                return Some(false);
            }
            let (w, col) = (w.unwrap_or(0.0), col.flatten());
            if w > 0.0 || col.is_some() || s.inh.is_some() {
                let i = s.inh_mut();
                i.text_stroke_width = w;
                i.text_stroke_color = col;
            }
            true
        }
        "list-style-image" => {
            let url = match v0 {
                Value::Url(u) => Some(u.clone()),
                Value::Func(f, a) if &**f == "url" => match a.first() {
                    Some(Value::Str(u)) => Some(u.clone()),
                    _ => None,
                },
                _ => None,
            };
            if url.is_some() || s.inh.is_some() {
                s.inh_mut().list_style_image = url;
            }
            true
        }
        "list-style-position" => {
            let inside = kw == "inside";
            if inside || s.inh.is_some() {
                s.inh_mut().list_inside = inside;
            }
            true
        }
        "direction" => {
            let rtl = match kw.as_str() {
                "rtl" => true,
                "ltr" => false,
                _ => return Some(false),
            };
            if rtl || s.inh.is_some() {
                s.inh_mut().rtl = rtl;
            }
            true
        }
        "word-break" => {
            let wb = match kw.as_str() {
                "normal" => 0,
                "break-all" => 1,
                "keep-all" => 2,
                "break-word" => 0,
                _ => return Some(false),
            };
            if wb != 0 || s.inh.is_some() {
                s.inh_mut().word_break = wb;
            }
            // `word-break: break-word` (legado) = `overflow-wrap: anywhere`.
            if kw == "break-word" {
                s.inh_mut().overflow_wrap = 2;
            }
            true
        }
        "overflow-wrap" | "word-wrap" => {
            let ow = match kw.as_str() {
                "normal" => 0,
                "break-word" => 1,
                "anywhere" => 2,
                _ => return Some(false),
            };
            if ow != 0 || s.inh.is_some() {
                s.inh_mut().overflow_wrap = ow;
            }
            true
        }
        "line-break" => {
            let lb = match kw.as_str() {
                "auto" | "normal" => 0,
                "strict" => 1,
                "loose" => 2,
                "anywhere" => 3,
                _ => return Some(false),
            };
            if lb != 0 || s.inh.is_some() {
                s.inh_mut().line_break = lb;
            }
            true
        }
        "appearance" | "-webkit-appearance" | "-moz-appearance" => {
            let none = kw == "none";
            if none || s.ext.is_some() {
                s.ext_mut().appearance_none = none;
            }
            true
        }
        "outline" => {
            let mut o = Outline::default();
            for v in vals {
                if let Some(k) = v.ident() {
                    if outline_style(&mut o, k) {
                        continue;
                    }
                    if k.eq_ignore_ascii_case("-webkit-focus-ring-color") {
                        o.color = Some(FOCUS_RING);
                        continue;
                    }
                    if k.eq_ignore_ascii_case("invert") || k.eq_ignore_ascii_case("currentcolor") {
                        o.color = None;
                        continue;
                    }
                }
                if let Some(w) = border_width_kw(v, c) {
                    o.width = w;
                } else if let Some(col) = color_of(v, s) {
                    o.color = Some(col);
                } else {
                    return Some(false);
                }
            }
            let offset = s.ext().outline.offset;
            if o.visible || s.ext.is_some() {
                s.ext_mut().outline = Outline { offset, ..o };
            }
            true
        }
        "outline-style" => {
            let mut o = s.ext().outline;
            if !outline_style(&mut o, &kw) {
                return Some(false);
            }
            if o != s.ext().outline {
                s.ext_mut().outline = o;
            }
            true
        }
        "outline-width" => match border_width_kw(v0, c) {
            Some(w) => {
                if w != s.ext().outline.width {
                    s.ext_mut().outline.width = w;
                }
                true
            }
            None => false,
        },
        "outline-color" => {
            let col = if kw == "-webkit-focus-ring-color" {
                Some(FOCUS_RING)
            } else if kw == "currentcolor" || kw == "invert" || kw == "auto" {
                None
            } else {
                match color_of(v0, s) {
                    Some(x) => Some(x),
                    None => return Some(false),
                }
            };
            if col != s.ext().outline.color {
                s.ext_mut().outline.color = col;
            }
            true
        }
        "outline-offset" => match px(v0, c) {
            Some(o) => {
                if o != s.ext().outline.offset {
                    s.ext_mut().outline.offset = o;
                }
                true
            }
            None => false,
        },
        "background-clip" | "-webkit-background-clip" | "background-origin" => {
            let boxes: Option<Vec<BgBox>> = vals
                .split(|v| *v == Value::Comma)
                .map(|l| l.first().and_then(bg_box))
                .collect();
            let Some(boxes) = boxes else {
                return Some(false);
            };
            let clip = name != "background-origin";
            let default = if clip { BgBox::Border } else { BgBox::Padding };
            if boxes.iter().all(|b| *b == default) && s.bg_lists().is_none() {
                return Some(true);
            }
            let lists = bg_lists_mut(s);
            if clip {
                lists.clips = boxes;
            } else {
                lists.origins = boxes;
            }
            true
        }
        "background-attachment" => {
            let fixed: Vec<bool> = vals
                .split(|v| *v == Value::Comma)
                .map(|l| l.first().is_some_and(|v| v.is_ident("fixed")))
                .collect();
            if fixed.iter().any(|f| *f) || s.bg_lists().is_some() {
                bg_lists_mut(s).fixed = fixed;
            }
            true
        }
        "container-type" => {
            let kind = match kw.as_str() {
                "inline-size" => 1,
                "size" => 2,
                "normal" => 0,
                _ => return Some(false),
            };
            if kind != 0 || s.ext.is_some() {
                let e = s.ext_mut();
                e.container.get_or_insert_with(Default::default).kind = kind;
            }
            true
        }
        "container-name" => {
            let names: Vec<Box<str>> = vals
                .iter()
                .filter_map(|v| {
                    v.ident()
                        .filter(|k| !k.eq_ignore_ascii_case("none"))
                        .map(Into::into)
                })
                .collect();
            if !names.is_empty() || s.ext.is_some() {
                s.ext_mut()
                    .container
                    .get_or_insert_with(Default::default)
                    .names = names;
            }
            true
        }
        "container" => {
            // `container: nome / inline-size`.
            let mut parts = vals.split(|v| *v == Value::Slash);
            let names: Vec<Box<str>> = parts
                .next()
                .unwrap_or(&[])
                .iter()
                .filter_map(|v| {
                    v.ident()
                        .filter(|k| !k.eq_ignore_ascii_case("none"))
                        .map(Into::into)
                })
                .collect();
            let kind = match parts.next().and_then(|p| p.first()).and_then(Value::ident) {
                Some(k) if k.eq_ignore_ascii_case("inline-size") => 1,
                Some(k) if k.eq_ignore_ascii_case("size") => 2,
                _ => 0,
            };
            if kind != 0 || !names.is_empty() || s.ext.is_some() {
                s.ext_mut().container = Some(ContainerSpec { kind, names });
            }
            true
        }
        "perspective" | "-webkit-perspective" => {
            let v = match kw.as_str() {
                "none" => None,
                _ => match length(v0, c) {
                    Some(Len::Px(d)) if d >= 0.0 => Some(d),
                    _ => return Some(false),
                },
            };
            set_space(s, |sp| sp.perspective = v);
            true
        }
        "perspective-origin" | "-webkit-perspective-origin" => {
            let Some(o) = crate::apply::transform_origin(vals, c) else {
                return Some(false);
            };
            set_space(s, |sp| sp.origin = o);
            true
        }
        "transform-style" | "-webkit-transform-style" => {
            let on = match kw.as_str() {
                "preserve-3d" => true,
                "flat" => false,
                _ => return Some(false),
            };
            set_space(s, |sp| sp.preserve = on);
            true
        }
        "backface-visibility" | "-webkit-backface-visibility" => {
            let on = match kw.as_str() {
                "hidden" => true,
                "visible" => false,
                _ => return Some(false),
            };
            if on || s.ext.is_some() {
                s.ext_mut().backface_hidden = on;
            }
            true
        }
        "will-change" => {
            let mut on = 0;
            for v in vals {
                on |= match v.ident().map(str::to_ascii_lowercase).as_deref() {
                    Some(
                        "transform" | "translate" | "scale" | "rotate" | "filter"
                        | "backdrop-filter" | "perspective",
                    ) => 0b11,
                    Some(
                        "opacity" | "z-index" | "position" | "isolation" | "mix-blend-mode"
                        | "mask" | "clip-path",
                    ) => 0b01,
                    _ => 0,
                };
            }
            set_hints(s, 0b11, on);
            true
        }
        "contain" => {
            let on = vals.iter().any(|v| {
                ["paint", "layout", "strict", "content"]
                    .iter()
                    .any(|k| v.is_ident(k))
            });
            set_hints(s, 0b100, if on { 0b100 } else { 0 });
            true
        }
        "scroll-snap-type" => {
            let axes = match kw.as_str() {
                "none" => [false, false],
                "x" | "inline" => [true, false],
                "y" | "block" => [false, true],
                "both" => [true, true],
                _ => return Some(false),
            };
            let mandatory = vals.iter().any(|v| v.is_ident("mandatory"));
            if axes != [false, false] || s.ext.is_some() {
                let sc = &mut s.ext_mut().scroll;
                sc.snap_axes = axes;
                sc.snap_mandatory = mandatory;
            }
            true
        }
        "scroll-snap-align" => {
            let a: Option<Vec<Snap>> = vals
                .iter()
                .map(|v| v.ident().and_then(|k| snap(&k.to_ascii_lowercase())))
                .collect();
            let Some(a) = a else { return Some(false) };
            let (y, x) = match a.as_slice() {
                [one] => (*one, *one),
                [b, i] => (*b, *i),
                _ => return Some(false),
            };
            if (x, y) != (Snap::None, Snap::None) || s.ext.is_some() {
                s.ext_mut().scroll.snap_align = [x, y];
            }
            true
        }
        "overscroll-behavior" | "overscroll-behavior-x" | "overscroll-behavior-y" => {
            let contain: Vec<bool> = vals.iter().map(|v| !v.is_ident("auto")).collect();
            let pair = match (name, contain.as_slice()) {
                ("overscroll-behavior", [one]) => [*one, *one],
                ("overscroll-behavior", [x, y]) => [*x, *y],
                ("overscroll-behavior-x", [one]) => [*one, s.ext().scroll.overscroll_contain[1]],
                ("overscroll-behavior-y", [one]) => [s.ext().scroll.overscroll_contain[0], *one],
                _ => return Some(false),
            };
            if pair != s.ext().scroll.overscroll_contain {
                s.ext_mut().scroll.overscroll_contain = pair;
            }
            true
        }
        "scrollbar-width" => {
            let w = match kw.as_str() {
                "auto" => 0,
                "thin" => 1,
                "none" => 2,
                _ => return Some(false),
            };
            if w != s.ext().scroll.scrollbar_width {
                s.ext_mut().scroll.scrollbar_width = w;
            }
            true
        }
        "scrollbar-color" => {
            let pair = match vals {
                [a, b] => match (color_of(a, s), color_of(b, s)) {
                    (Some(a), Some(b)) => Some((a, b)),
                    _ => return Some(false),
                },
                _ => None,
            };
            if pair != s.ext().scroll.scrollbar_color {
                s.ext_mut().scroll.scrollbar_color = pair;
            }
            true
        }
        n if n.starts_with("scroll-margin") || n.starts_with("scroll-padding") => {
            let (margin, sides) = scroll_sides(n)?;
            let read = |v: &Value| {
                if v.is_ident("auto") {
                    Some(0.0)
                } else {
                    px(v, c)
                }
            };
            let given: Option<Vec<f32>> = vals.iter().map(read).collect();
            let Some(given) = given.filter(|g| !g.is_empty() && g.len() <= sides.len()) else {
                return Some(false);
            };
            let old = &s.ext().scroll;
            let mut to = if margin { old.margin } else { old.padding };
            for (i, &side) in sides.iter().enumerate() {
                // O lado sem valor repete o oposto, e o segundo, o primeiro.
                let v = given.get(i).or_else(|| given.get(i.wrapping_sub(2)));
                to[side] = *v.unwrap_or(&given[0]);
            }
            if to != (if margin { old.margin } else { old.padding }) {
                let sc = &mut s.ext_mut().scroll;
                *(if margin {
                    &mut sc.margin
                } else {
                    &mut sc.padding
                }) = to;
            }
            true
        }
        "text-overflow" => {
            let ell = match kw.as_str() {
                "ellipsis" => true,
                "clip" => false,
                _ => return Some(false),
            };
            if ell || s.ext.is_some() {
                s.ext_mut().text_overflow_ellipsis = ell;
            }
            true
        }
        "pointer-events" => {
            let none = match kw.as_str() {
                "none" => true,
                "auto" | "all" | "visible" | "visiblepainted" | "visiblefill" | "visiblestroke"
                | "painted" | "fill" | "stroke" | "bounding-box" => false,
                _ => return Some(false),
            };
            if none || s.inh.is_some() {
                s.inh_mut().pointer_events_none = none;
            }
            true
        }
        "-webkit-line-clamp" | "line-clamp" => {
            let clamp = if kw == "none" {
                None
            } else if let Value::Number(n) = v0 {
                let n = *n as i32;
                if n > 0 {
                    Some(n as u32)
                } else {
                    return Some(false);
                }
            } else {
                return Some(false);
            };
            if clamp.is_some() || s.ext.is_some() {
                s.ext_mut().line_clamp = clamp;
            }
            true
        }
        "grid-auto-columns" | "grid-auto-rows" => {
            let Some(list) = auto_tracks(vals, c) else {
                return Some(false);
            };
            let g = grid_auto(s);
            if name.ends_with("columns") {
                g.cols = list;
            } else {
                g.rows = list;
            }
            true
        }
        "grid-auto-flow" => {
            let mut by_column = false;
            let mut dense = false;
            for v in vals {
                match v.ident().map(str::to_ascii_lowercase).as_deref() {
                    Some("row") => {}
                    Some("column") => by_column = true,
                    Some("dense") => dense = true,
                    _ => return Some(false),
                }
            }
            if by_column || dense || s.ext.is_some() {
                let g = grid_auto(s);
                g.by_column = by_column;
                g.dense = dense;
            }
            true
        }
        "columns"
        | "column-count"
        | "column-width"
        | "-webkit-columns"
        | "-webkit-column-count"
        | "-webkit-column-width" => {
            let (mut count, mut width) = (None, None);
            for v in vals {
                match v {
                    Value::Number(n) if *n >= 1.0 => count = Some(n.min(1000.0) as u16),
                    v if v.is_ident("auto") => {}
                    v => match length(v, c) {
                        Some(Len::Px(w)) if w > 0.0 => width = Some(w),
                        _ => return Some(false),
                    },
                }
            }
            if count.is_some() || width.is_some() || s.ext.is_some() {
                let e = &mut s.ext_mut().columns;
                if !name.ends_with("width") {
                    e.count = count;
                }
                if !name.ends_with("count") {
                    e.width = width;
                }
            }
            true
        }
        "column-rule" | "column-rule-width" | "column-rule-style" | "column-rule-color" => {
            let mut r = s.ext().columns;
            if name == "column-rule" {
                r.rule_width = 3.0;
                r.rule_visible = false;
                r.rule_color = None;
            }
            for v in vals {
                match v.ident().map(str::to_ascii_lowercase).as_deref() {
                    Some("none" | "hidden") => r.rule_visible = false,
                    Some(
                        "solid" | "dotted" | "dashed" | "double" | "groove" | "ridge" | "inset"
                        | "outset",
                    ) => r.rule_visible = true,
                    Some("currentcolor") => r.rule_color = None,
                    _ => {
                        if let Some(w) = border_width_kw(v, c) {
                            r.rule_width = w;
                        } else if let Some(col) = parse_color(v) {
                            r.rule_color = Some(col);
                        } else {
                            return Some(false);
                        }
                    }
                }
            }
            s.ext_mut().columns = r;
            true
        }
        "column-fill" => {
            if kw == "auto" || s.ext.is_some() {
                s.ext_mut().columns.fill_auto = kw == "auto";
            }
            true
        }
        "column-span" => {
            if kw == "all" || s.ext.is_some() {
                s.ext_mut().column_span_all = kw == "all";
            }
            true
        }
        "border-spacing" => {
            let v: Option<Vec<f32>> = vals
                .iter()
                .map(|v| match length(v, c) {
                    Some(Len::Px(p)) if p >= 0.0 => Some(p),
                    _ => None,
                })
                .collect();
            let v = match v.as_deref() {
                Some([a]) => [*a, *a],
                Some([a, b]) => [*a, *b],
                _ => return Some(false),
            };
            if v != s.inh().border_spacing {
                s.inh_mut().border_spacing = v;
            }
            true
        }
        "caption-side" => {
            let on = match kw.as_str() {
                "top" | "block-start" => false,
                "bottom" | "block-end" => true,
                _ => return Some(false),
            };
            if on != s.inh().caption_bottom {
                s.inh_mut().caption_bottom = on;
            }
            true
        }
        "border-collapse" => {
            let on = match kw.as_str() {
                "collapse" => true,
                "separate" => false,
                _ => return Some(false),
            };
            if on != s.inh().border_collapse {
                s.inh_mut().border_collapse = on;
            }
            true
        }
        "tab-size" | "-moz-tab-size" => {
            let n = match v0 {
                Value::Number(n) if *n >= 0.0 => *n,
                _ => return Some(false),
            };
            if s.inh().tab_size.unwrap_or(8.0) != n {
                s.inh_mut().tab_size = Some(n);
            }
            true
        }
        n if SVG_PROPS.contains(&n) => {
            let list = &mut s.ext_mut().svg;
            list.retain(|(k, _)| **k != *n);
            list.push((n.into(), vals.into()));
            true
        }
        "-webkit-box-orient" => true,
        n if n.trim_start_matches("-webkit-").starts_with("border-image") => {
            let mut b = s.ext().border_image.as_deref().cloned();
            let part = n.trim_start_matches("-webkit-");
            if !border_image(part, vals, b.get_or_insert_with(Default::default), s, c) {
                return Some(false);
            }
            if b != s.ext().border_image.as_deref().cloned() {
                s.ext_mut().border_image = b.map(Arc::new);
            }
            true
        }
        "clip" => {
            if kw == "auto" {
                if s.ext.is_some() {
                    s.ext_mut().clip = None;
                }
                return Some(true);
            }
            let Value::Func(f, args) = v0 else {
                return Some(false);
            };
            // Vírgulas ou espaços; só comprimentos absolutos e `auto`.
            let sides: Vec<Len> = args
                .iter()
                .filter_map(|a| length(a, c))
                .filter(|l| matches!(l, Len::Auto | Len::Px(_)))
                .collect();
            let Ok(sides) = <[Len; 4]>::try_from(sides) else {
                return Some(false);
            };
            if !f.eq_ignore_ascii_case("rect") {
                return Some(false);
            }
            s.ext_mut().clip = Some(Box::new(sides));
            true
        }
        "clip-path" | "-webkit-clip-path" => {
            if kw == "none" {
                if s.ext.is_some() {
                    s.ext_mut().clip_path = None;
                    s.ext_mut().clip_path_url = None;
                }
                return Some(true);
            }
            if let Value::Url(u) = v0 {
                s.ext_mut().clip_path = None;
                s.ext_mut().clip_path_url = Some(u.clone());
                return Some(true);
            }
            let Some(cp) = parse_clip_path(v0, c) else {
                return Some(false);
            };
            s.ext_mut().clip_path_url = None;
            s.ext_mut().clip_path = Some(Arc::new(cp));
            true
        }
        "object-position" => {
            let Some(pos) = bg_position(vals, c) else {
                return Some(false);
            };
            s.ext_mut().object_position = Some(pos);
            true
        }
        "cursor" => {
            let Some(word) = crate::cursor::parse(vals) else {
                return Some(false);
            };
            if s.inh().cursor != word {
                s.inh_mut().cursor = word;
            }
            true
        }
        "text-indent" => {
            let Some(len) = length(v0, c) else {
                return Some(false);
            };
            if len != Len::Px(0.0) || s.inh.is_some() {
                s.inh_mut().text_indent = Some(len);
            }
            true
        }
        "word-spacing" => {
            let v = match length(v0, c) {
                _ if kw == "normal" => 0.0,
                Some(Len::Px(v)) => v,
                // `%` da largura do espaço.
                Some(Len::Pct(p)) => s.font_size * 0.25 * p / 100.0,
                _ => return Some(false),
            };
            if v != 0.0 || s.inh.is_some() {
                s.inh_mut().word_spacing = v;
            }
            true
        }
        "text-align-last" => {
            let v = match kw.as_str() {
                "auto" => None,
                "start" => Some(TextAlign::Start),
                "end" => Some(TextAlign::End),
                "left" => Some(TextAlign::Left),
                "right" => Some(TextAlign::Right),
                "center" => Some(TextAlign::Center),
                "justify" => Some(TextAlign::Justify),
                _ => return Some(false),
            };
            if v.is_some() || s.inh.is_some() {
                s.inh_mut().align_last = v;
            }
            true
        }
        "text-underline-offset" => {
            let v = match length(v0, c) {
                _ if kw == "auto" => None,
                Some(Len::Auto | Len::Fit(_)) | None => return Some(false),
                v => v,
            };
            if v.is_some() || s.inh.is_some() {
                s.inh_mut().underline_offset = v;
            }
            true
        }
        "user-select" | "-webkit-user-select" | "-moz-user-select" => {
            let none = match kw.as_str() {
                "none" => true,
                "auto" | "text" | "all" | "contain" => false,
                _ => return Some(false),
            };
            if none || s.inh.is_some() {
                s.inh_mut().user_select_none = none;
            }
            true
        }
        "table-layout" => {
            let fixed = match kw.as_str() {
                "fixed" => true,
                "auto" => false,
                _ => return Some(false),
            };
            if fixed || s.ext.is_some() {
                s.ext_mut().table_layout_fixed = fixed;
            }
            true
        }
        "break-before" | "break-after" | "page-break-before" | "page-break-after" => {
            let v = match kw.as_str() {
                "auto" => 0,
                "avoid" | "avoid-page" => BREAK_AVOID,
                "page" | "always" | "left" | "right" | "recto" | "verso" => BREAK_PAGE,
                // Colunas e regiões: sem efeito na paginação.
                "avoid-column" | "column" | "avoid-region" | "region" => 0,
                _ => return Some(false),
            };
            if v != 0 || s.ext.is_some() {
                let e = s.ext_mut();
                if name.ends_with("before") {
                    e.break_before = v;
                } else {
                    e.break_after = v;
                }
            }
            true
        }
        "break-inside" | "page-break-inside" | "-webkit-column-break-inside" => {
            let avoid = match kw.as_str() {
                "avoid" | "avoid-page" | "avoid-column" => true,
                "auto" | "avoid-region" => false,
                _ => return Some(false),
            };
            if avoid || s.ext.is_some() {
                s.ext_mut().break_inside_avoid = avoid;
            }
            true
        }
        "orphans" | "widows" => {
            let Value::Number(n) = v0 else {
                return Some(false);
            };
            if *n < 1.0 {
                return Some(false);
            }
            let n = n.min(255.0) as u8;
            let i = s.inh_mut();
            if name == "orphans" {
                i.orphans = n;
            } else {
                i.widows = n;
            }
            true
        }
        "print-color-adjust" | "-webkit-print-color-adjust" | "color-adjust" => {
            let exact = match kw.as_str() {
                "exact" => true,
                "economy" => false,
                _ => return Some(false),
            };
            if exact || s.inh.is_some() {
                s.inh_mut().print_exact = exact;
            }
            true
        }
        "-webkit-user-modify" => {
            let on = match kw.as_str() {
                "read-write" | "read-write-plaintext-only" => true,
                "read-only" => false,
                _ => return Some(false),
            };
            if on || s.inh.is_some() {
                s.inh_mut().editable = on;
            }
            true
        }
        "content-visibility" => {
            let cv = match kw.as_str() {
                "visible" => 0,
                "auto" => 1,
                "hidden" => 2,
                _ => return Some(false),
            };
            if cv != 0 || s.ext.is_some() {
                s.ext_mut().content_visibility = cv;
            }
            true
        }
        _ => return None,
    };
    Some(ok)
}

fn parse_clip_path(v: &Value, c: &LenCtx) -> Option<ClipPath> {
    let Value::Func(name, args) = v else {
        return None;
    };
    let name = name.to_ascii_lowercase();
    match name.as_str() {
        "inset" => {
            let round_pos = args.iter().position(|a| a.is_ident("round"));
            let (ins_args, rad_args) = match round_pos {
                Some(i) => (&args[..i], Some(&args[i + 1..])),
                None => (args.as_slice(), None),
            };
            let lens: Vec<Len> = ins_args.iter().filter_map(|a| length(a, c)).collect();
            let (top, right, bottom, left) = match lens.as_slice() {
                [a] => (*a, *a, *a, *a),
                [v, h] => (*v, *h, *v, *h),
                [t, h, b] => (*t, *h, *b, *h),
                [t, r, b, l] => (*t, *r, *b, *l),
                _ => return None,
            };
            let mut radii = [(Len::Px(0.0), Len::Px(0.0)); 4];
            if let Some(ra) = rad_args {
                let rl: Vec<Len> = ra.iter().filter_map(|a| length(a, c)).collect();
                let r4 = match rl.as_slice() {
                    [a] => [*a, *a, *a, *a],
                    [a, b] => [*a, *b, *a, *b],
                    [a, b, d] => [*a, *b, *d, *b],
                    [a, b, d, e] => [*a, *b, *d, *e],
                    _ => [Len::Px(0.0); 4],
                };
                for i in 0..4 {
                    radii[i] = (r4[i], r4[i]);
                }
            }
            Some(ClipPath::Inset {
                top,
                right,
                bottom,
                left,
                radii,
            })
        }
        "circle" => {
            let at_pos = args.iter().position(|a| a.is_ident("at"));
            let (r_args, pos_args) = match at_pos {
                Some(i) => (&args[..i], Some(&args[i + 1..])),
                None => (args.as_slice(), None),
            };
            let r = r_args.first().and_then(|a| length(a, c));
            let pos = pos_args
                .and_then(|p| bg_position(p, c))
                .unwrap_or([BgPos::CENTER, BgPos::CENTER]);
            Some(ClipPath::Circle {
                r,
                cx: pos[0],
                cy: pos[1],
            })
        }
        "ellipse" => {
            let at_pos = args.iter().position(|a| a.is_ident("at"));
            let (r_args, pos_args) = match at_pos {
                Some(i) => (&args[..i], Some(&args[i + 1..])),
                None => (args.as_slice(), None),
            };
            let rx = r_args.first().and_then(|a| length(a, c));
            let ry = r_args.get(1).and_then(|a| length(a, c));
            let pos = pos_args
                .and_then(|p| bg_position(p, c))
                .unwrap_or([BgPos::CENTER, BgPos::CENTER]);
            Some(ClipPath::Ellipse {
                rx,
                ry,
                cx: pos[0],
                cy: pos[1],
            })
        }
        "polygon" => {
            let mut pts = Vec::new();
            for group in args.split(|a| *a == Value::Comma) {
                let lens: Vec<Len> = group.iter().filter_map(|a| length(a, c)).collect();
                if lens.len() >= 2 {
                    pts.push((lens[0], lens[1]));
                }
            }
            if pts.len() < 3 {
                return None;
            }
            let evenodd = args[0].is_ident("evenodd");
            Some(ClipPath::Polygon { pts, evenodd })
        }
        "path" => {
            let (evenodd, d) = match args.as_slice() {
                [Value::Str(d)] => (false, d),
                [rule, Value::Comma, Value::Str(d)] => (rule.is_ident("evenodd"), d),
                _ => return None,
            };
            Some(ClipPath::Path {
                d: d.clone(),
                evenodd,
                zoom: c.zoom,
            })
        }
        _ => None,
    }
}

fn bg_lists_mut(s: &mut ComputedStyle) -> &mut BgLists {
    let e = s.ext_mut();
    Arc::make_mut(e.bg.get_or_insert_with(Default::default))
}

/// Listas por camada de `background`, `background-size`,
/// `background-position` e `background-repeat` (os campos de uma camada só
/// do `ComputedStyle` continuam com a primeira).
pub(crate) fn bg_lists(s: &mut ComputedStyle, name: &str, vals: &[Value], c: &LenCtx) {
    let layers: Vec<&[Value]> = vals.split(|v| *v == Value::Comma).collect();
    match name {
        "background" => {
            // Cada camada: tamanho depois da barra, posição antes, repetição,
            // caixas (a primeira vale para origin e clip; a segunda, clip).
            let mut l = BgLists::default();
            let mut any = false;
            for layer in &layers {
                let (mut pos, mut size, mut rep, mut boxes) =
                    (Vec::new(), Vec::new(), Vec::new(), Vec::new());
                let mut fixed = false;
                let mut after_slash = false;
                for v in layer.iter() {
                    match v {
                        Value::Slash => after_slash = true,
                        Value::Ident(k) => {
                            let k = k.to_ascii_lowercase();
                            if let Some(b) = bg_box(v) {
                                boxes.push(b);
                            } else if k == "fixed" {
                                fixed = true;
                            } else if matches!(
                                k.as_str(),
                                "repeat"
                                    | "no-repeat"
                                    | "repeat-x"
                                    | "repeat-y"
                                    | "space"
                                    | "round"
                            ) {
                                rep.push(v.clone());
                            } else if after_slash
                                && matches!(k.as_str(), "auto" | "cover" | "contain")
                            {
                                size.push(v.clone());
                            } else if !after_slash
                                && matches!(
                                    k.as_str(),
                                    "left" | "right" | "top" | "bottom" | "center"
                                )
                            {
                                pos.push(v.clone());
                            }
                        }
                        Value::Number(_) | Value::Percent(_) | Value::Dim(..) => {
                            if after_slash {
                                size.push(v.clone());
                            } else {
                                pos.push(v.clone());
                            }
                        }
                        _ => {}
                    }
                }
                l.sizes.push(bg_size(&size, c).unwrap_or(BgSize::Auto));
                l.positions.push(bg_position(&pos, c).unwrap_or_default());
                l.repeats.push(bg_repeat(&rep).unwrap_or([true, true]));
                let (o, cl) = match boxes.as_slice() {
                    [] => (BgBox::Padding, BgBox::Border),
                    [one] => (*one, *one),
                    [a, b, ..] => (*a, *b),
                };
                l.origins
                    .push(if o == BgBox::Text { BgBox::Padding } else { o });
                l.clips.push(cl);
                l.fixed.push(fixed);
                any |= layers.len() > 1 || cl != BgBox::Border || o != BgBox::Padding || fixed;
            }
            if any {
                s.ext_mut().bg = Some(Arc::new(l));
            } else if s.bg_lists().is_some() {
                s.ext_mut().bg = None;
            }
        }
        "background-size" | "background-position" | "background-repeat" => {
            if layers.len() < 2 && s.bg_lists().is_none() {
                return;
            }
            let l = bg_lists_mut(s);
            match name {
                "background-size" => {
                    l.sizes = layers
                        .iter()
                        .map(|v| bg_size(v, c).unwrap_or(BgSize::Auto))
                        .collect()
                }
                "background-position" => {
                    l.positions = layers
                        .iter()
                        .map(|v| bg_position(v, c).unwrap_or_default())
                        .collect()
                }
                _ => {
                    l.repeats = layers
                        .iter()
                        .map(|v| bg_repeat(v).unwrap_or([true, true]))
                        .collect()
                }
            }
        }
        _ => {}
    }
}

/// Texto de um contador no estilo de lista dado (`counter()`, marcadores).
pub fn format_counter(n: i32, style: ListStyle) -> String {
    match style {
        ListStyle::None => String::new(),
        ListStyle::Disc => "•".into(),
        ListStyle::Circle => "◦".into(),
        ListStyle::Square => "▪".into(),
        ListStyle::DisclosureOpen => "▾".into(),
        ListStyle::DisclosureClosed => "▸".into(),
        ListStyle::Decimal => n.to_string(),
        ListStyle::LowerAlpha | ListStyle::UpperAlpha => {
            if n <= 0 {
                return n.to_string();
            }
            let mut k = n as u32;
            let mut out = Vec::new();
            while k > 0 {
                k -= 1;
                out.push(b'a' + (k % 26) as u8);
                k /= 26;
            }
            out.reverse();
            let s = String::from_utf8(out).unwrap_or_default();
            if style == ListStyle::UpperAlpha {
                s.to_ascii_uppercase()
            } else {
                s
            }
        }
        ListStyle::LowerRoman | ListStyle::UpperRoman => {
            if !(1..4000).contains(&n) {
                return n.to_string();
            }
            let table = [
                (1000, "m"),
                (900, "cm"),
                (500, "d"),
                (400, "cd"),
                (100, "c"),
                (90, "xc"),
                (50, "l"),
                (40, "xl"),
                (10, "x"),
                (9, "ix"),
                (5, "v"),
                (4, "iv"),
                (1, "i"),
            ];
            let mut k = n;
            let mut s = String::new();
            for (v, r) in table {
                while k >= v {
                    s.push_str(r);
                    k -= v;
                }
            }
            if style == ListStyle::UpperRoman {
                s.to_ascii_uppercase()
            } else {
                s
            }
        }
    }
}
