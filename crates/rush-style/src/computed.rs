//! Estilo computado: o resultado da cascata para um elemento.

use std::sync::Arc;

use rush_css::math::{finite, op_value, Op};
use rush_gfx::{feature, Color, FontFeatures, FontSpec, Line};
pub use rush_gfx::{Affine, Blend, Filter, Mat4, Radii, Shadow};

/// Propriedades de recursos de fonte (todas herdadas). Cada propriedade
/// guarda só a sua parte; [`FontVariants::features`] as combina na ordem do
/// CSS Fonts 4 §7.2: padrões → `font-kerning` e `font-variant-*` →
/// `font-feature-settings`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct FontVariants {
    /// `font-variant-ligatures`: [ligados, desligados] em bits de `feature`.
    pub ligatures: [u32; 2],
    /// `font-variant-numeric`: bits ligados.
    pub numeric: u32,
    /// `font-variant-caps`: bits ligados.
    pub caps: u32,
    /// `font-kerning`: 0 `auto`, 1 `normal`, 2 `none`.
    pub kerning: u8,
    /// `font-feature-settings`: [ligados, desligados] dos recursos conhecidos.
    pub settings: [u32; 2],
    /// `font-feature-settings`: id de `font_settings` dos demais (0 = nenhum).
    pub settings_extra: u16,
    /// `font-variation-settings`: id de `font_settings` (0 = `normal`).
    pub variations: u16,
    /// `font-stretch` em décimos de porcento (0 = `normal`, 100%).
    pub stretch: u16,
    /// `FontFeatures::NO_*` de `font-optical-sizing` e `font-synthesis`.
    pub flags: u8,
}

impl FontVariants {
    pub fn features(&self) -> FontFeatures {
        let mut m = feature::DEFAULT;
        if self.kerning == 2 {
            m &= !feature::KERN;
        }
        m = (m | self.ligatures[0]) & !self.ligatures[1];
        m |= self.numeric | self.caps;
        m = (m | self.settings[0]) & !self.settings[1];
        FontFeatures {
            mask: m,
            extra: self.settings_extra,
            variations: self.variations,
            stretch: self.stretch,
            flags: self.flags,
        }
    }
}

/// Comprimento ainda dependente do bloco contêiner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Len {
    Auto,
    Px(f32),
    Pct(f32),
    /// `calc()` linear: px + porcentagem.
    Calc(f32, f32),
    /// Medida tirada do conteúdo ou do espaço livre.
    Fit(Fit),
    /// `min()`/`max()`/`clamp()` que misturam px e porcentagem: só dá para
    /// resolver com o bloco contêiner em mãos.
    Expr(LenExprId),
}

/// Palavras-chave de tamanho.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fit {
    /// `fit-content`: o conteúdo, sem passar do espaço livre.
    Content,
    /// `min-content`: o maior trecho indivisível.
    Min,
    /// `max-content`: o conteúdo sem quebras, mesmo que vaze.
    Max,
    /// `stretch`: todo o espaço livre.
    Stretch,
}

/// Expressão de comprimento guardada na tabela global (assim `Len` continua
/// pequeno e `Copy`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LenExprId(u32);

/// Árvore de uma expressão de comprimento.
#[derive(Clone, Debug, PartialEq)]
pub enum LenExpr {
    /// px + porcentagem.
    Lin(f32, f32),
    /// Soma de termos com peso.
    Sum(Vec<(f32, LenExpr)>),
    /// As demais contas (`min()`, `round()`...).
    Op(Op, Vec<LenExpr>),
}

static EXPRS: std::sync::RwLock<Vec<LenExpr>> = std::sync::RwLock::new(Vec::new());

impl LenExpr {
    pub fn eval(&self, base: f32) -> f32 {
        match self {
            LenExpr::Lin(px, p) => px + base * p / 100.0,
            LenExpr::Sum(v) => v.iter().map(|(k, e)| k * e.eval(base)).sum(),
            LenExpr::Op(op, v) => {
                let v: Vec<f32> = v.iter().map(|e| e.eval(base)).collect();
                finite(op_value(*op, &v, false))
            }
        }
    }

    /// `self + k * other`.
    pub(crate) fn plus(&self, k: f32, other: &LenExpr) -> LenExpr {
        match (self, other) {
            (LenExpr::Lin(a, p), LenExpr::Lin(b, q)) => LenExpr::Lin(a + k * b, p + k * q),
            _ => LenExpr::Sum(vec![(1.0, self.clone()), (k, other.clone())]),
        }
    }

    pub(crate) fn times(&self, k: f32) -> LenExpr {
        match self {
            LenExpr::Lin(a, p) => LenExpr::Lin(a * k, p * k),
            _ => LenExpr::Sum(vec![(k, self.clone())]),
        }
    }

    /// Depende do bloco contêiner?
    pub(crate) fn has_pct(&self) -> bool {
        match self {
            LenExpr::Lin(_, p) => *p != 0.0,
            LenExpr::Sum(v) => v.iter().any(|(_, e)| e.has_pct()),
            LenExpr::Op(_, v) => v.iter().any(LenExpr::has_pct),
        }
    }

    /// O comprimento equivalente; só o que não é linear vai para a tabela.
    pub fn into_len(self) -> Len {
        if !self.has_pct() {
            return Len::Px(finite(self.eval(0.0)));
        }
        if let LenExpr::Lin(px, p) = self {
            let (px, p) = (finite(px), finite(p));
            return if px == 0.0 {
                Len::Pct(p)
            } else {
                Len::Calc(px, p)
            };
        }
        let find = |v: &[LenExpr]| v.iter().position(|e| *e == self);
        if let Some(i) = EXPRS.read().ok().and_then(|v| find(&v)) {
            return Len::Expr(LenExprId(i as u32));
        }
        let Ok(mut v) = EXPRS.write() else {
            return Len::Auto;
        };
        let i = find(&v).unwrap_or_else(|| {
            v.push(self.clone());
            v.len() - 1
        });
        Len::Expr(LenExprId(i as u32))
    }
}

impl Len {
    pub fn resolve(self, base: f32) -> Option<f32> {
        match self {
            Len::Auto | Len::Fit(_) => None,
            Len::Px(v) => Some(v),
            Len::Pct(p) => Some(base * p / 100.0),
            Len::Calc(px, p) => Some(px + base * p / 100.0),
            Len::Expr(id) => EXPRS
                .read()
                .ok()
                .and_then(|v| v.get(id.0 as usize).map(|e| e.eval(base))),
        }
    }

    /// Depende do tamanho do bloco contêiner (`%`, `calc()` com `%`...)?
    pub fn is_relative(self) -> bool {
        matches!(self, Len::Pct(_) | Len::Calc(..) | Len::Expr(_))
    }

    pub fn or_zero(self, base: f32) -> f32 {
        self.resolve(base).unwrap_or(0.0)
    }

    pub fn is_auto(self) -> bool {
        matches!(self, Len::Auto)
    }

    /// Segue o tamanho do conteúdo (`fit-content`, `min-content`,
    /// `max-content`).
    pub fn is_content(self) -> bool {
        matches!(self, Len::Fit(k) if k != Fit::Stretch)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Display {
    None,
    Inline,
    Block,
    InlineBlock,
    ListItem,
    Table,
    TableRowGroup,
    TableRow,
    TableCell,
    Flex,
    InlineFlex,
    Grid,
    InlineGrid,
    /// A caixa some; os filhos participam do layout do pai.
    Contents,
}

impl Display {
    pub fn is_block_level(self) -> bool {
        matches!(
            self,
            Display::Block
                | Display::ListItem
                | Display::Table
                | Display::TableRowGroup
                | Display::TableRow
                | Display::TableCell
                | Display::Flex
                | Display::Grid
        )
    }

    pub fn is_flex(self) -> bool {
        matches!(self, Display::Flex | Display::InlineFlex)
    }

    pub fn is_grid(self) -> bool {
        matches!(self, Display::Grid | Display::InlineGrid)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Float {
    None,
    Left,
    Right,
}

/// `clear`: de que lado os floats anteriores empurram a caixa para baixo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clear {
    None,
    Left,
    Right,
    Both,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Position {
    Static,
    Relative,
    Absolute,
    Fixed,
    Sticky,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAlign {
    /// O lado onde a escrita começa: à esquerda, ou à direita com
    /// `direction: rtl`.
    Start,
    End,
    Left,
    Right,
    Center,
    /// `justify`: estica os espaços de todas as linhas menos a última.
    Justify,
    /// `-webkit-center` (de `<center>` e `align=center`): centraliza o texto
    /// e também os blocos filhos de largura definida, como uma tabela.
    BlockCenter,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhiteSpace {
    Normal,
    NoWrap,
    Pre,
    PreWrap,
    PreLine,
}

impl WhiteSpace {
    pub fn collapses_spaces(self) -> bool {
        matches!(
            self,
            WhiteSpace::Normal | WhiteSpace::NoWrap | WhiteSpace::PreLine
        )
    }

    pub fn keeps_newlines(self) -> bool {
        matches!(
            self,
            WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::PreLine
        )
    }

    pub fn wraps(self) -> bool {
        !matches!(self, WhiteSpace::NoWrap | WhiteSpace::Pre)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextTransform {
    None,
    Upper,
    Lower,
    Capitalize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListStyle {
    None,
    Disc,
    Circle,
    Square,
    Decimal,
    LowerAlpha,
    UpperAlpha,
    LowerRoman,
    UpperRoman,
    DisclosureOpen,
    DisclosureClosed,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LineHeight {
    Normal,
    Factor(f32),
    Px(f32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Justify {
    /// `normal`/`stretch`: no começo, com as trilhas `auto` esticadas.
    Stretch,
    /// Começo do texto, mesmo num eixo invertido (`*-reverse`).
    Start,
    End,
    /// Começo do eixo flexível, que o `*-reverse` inverte.
    FlexStart,
    FlexEnd,
    Left,
    Right,
    Center,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

/// `align-items` / `align-self`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Stretch,
    Start,
    End,
    Center,
    Baseline,
}

/// `vertical-align` de caixas inline e células de tabela.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum VAlign {
    #[default]
    Baseline,
    Sub,
    Super,
    TextTop,
    TextBottom,
    Middle,
    Top,
    Bottom,
    /// Comprimento acima da linha de base (`%` da altura de linha).
    Len(Len),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectFit {
    Fill,
    Cover,
    Contain,
    None,
    ScaleDown,
}

/// `background-size` / `mask-size`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BgSize {
    Auto,
    Cover,
    Contain,
    /// Largura e altura (`Len::Auto` = proporcional / tamanho natural).
    Explicit(Len, Len),
}

/// Posição de uma camada de fundo ou máscara num eixo:
/// `frac` × (caixa − ladrilho) + `px` (`right 10px` = 1 e −10).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct BgPos {
    pub frac: f32,
    pub px: f32,
}

impl BgPos {
    pub const CENTER: BgPos = BgPos { frac: 0.5, px: 0.0 };

    /// Deslocamento do ladrilho de tamanho `tile` numa caixa de tamanho `size`.
    pub fn offset(self, size: f32, tile: f32) -> f32 {
        self.frac * (size - tile) + self.px
    }
}

pub use rush_gfx::MaskComposite;

/// `mask-*` de um elemento: uma lista por propriedade. A de `mask-image`
/// dá o número de camadas; as outras se repetem (como no CSS).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct MaskSpec {
    /// `None` = `none` naquela camada.
    pub images: Vec<Option<BgImage>>,
    pub sizes: Vec<BgSize>,
    pub positions: Vec<[BgPos; 2]>,
    pub repeats: Vec<[bool; 2]>,
    pub composites: Vec<MaskComposite>,
    /// `mask-mode: luminance` (o padrão `match-source` é alfa para
    /// degradês e imagens).
    pub luminance: Vec<bool>,
    /// `mask-clip` e `mask-origin`.
    pub clips: Vec<crate::BgBox>,
    pub origins: Vec<crate::BgBox>,
}

impl MaskSpec {
    /// Alguma camada pinta algo?
    pub fn is_active(&self) -> bool {
        self.images.iter().any(Option::is_some)
    }
}

/// Degradê como declarado; o layout resolve contra o tamanho da caixa.
#[derive(Clone, Debug, PartialEq)]
pub struct GradSpec {
    pub radial: bool,
    pub conic: bool,
    /// Graus (linear ou `from <angle>` do cônico). `to right` = 90.
    pub angle: f32,
    /// Para `to <canto>`: (dx, dy) em -1/1; o ângulo depende da caixa.
    pub corner: Option<(f32, f32)>,
    pub circle: bool,
    /// Tamanho do radial: palavra-chave ou raios explícitos.
    pub extent: RadialExtent,
    /// Centro do radial, em frações da caixa.
    pub at: (f32, f32),
    /// Cor e posição (`%` ou comprimento na linha do degradê), se dada.
    pub stops: Vec<(Color, Option<Len>)>,
    pub repeating: bool,
}

/// `closest-side`, `farthest-corner`... ou raios dados (`50% 40%`, `200px`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RadialExtent {
    ClosestSide,
    ClosestCorner,
    FarthestSide,
    FarthestCorner,
    Explicit(Len, Len),
}

#[derive(Clone, Debug, PartialEq)]
pub enum BgImage {
    Gradient(Arc<GradSpec>),
    Url(Arc<str>),
}

/// Tamanho mínimo ou máximo de uma trilha de grid.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TrackSize {
    /// Comprimento fixo ou relativo ao contêiner.
    Len(Len),
    /// Só como máximo.
    Fr(f32),
    Auto,
    MinContent,
    MaxContent,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Track {
    pub min: TrackSize,
    pub max: TrackSize,
    /// `fit-content(limite)`.
    pub fit: Option<Len>,
}

impl Track {
    pub const AUTO: Track = Track {
        min: TrackSize::Auto,
        max: TrackSize::Auto,
        fit: None,
    };
}

/// `repeat(auto-fill | auto-fit, ...)` dentro de uma lista de trilhas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutoRepeat {
    /// Primeira trilha repetida e quantas são.
    pub at: u16,
    pub len: u16,
    /// `auto-fit`: trilhas repetidas sem itens somem.
    pub fit: bool,
}

/// `grid-template-columns`/`-rows`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GridTracks {
    /// Trilhas na ordem; as de [`AutoRepeat`] aparecem uma vez.
    pub tracks: Vec<Track>,
    pub auto_repeat: Option<AutoRepeat>,
    /// Nomes de linha: (linha 0-based em `tracks`, nome).
    pub names: Vec<(u16, Arc<str>)>,
    /// `subgrid`: usa as trilhas do grid pai.
    pub subgrid: bool,
}

/// `grid-template-areas`: retângulos nomeados, com linhas e colunas
/// 0-based (fim exclusivo).
#[derive(Clone, Debug, PartialEq)]
pub struct GridAreas {
    pub rows: u16,
    pub cols: u16,
    pub areas: Vec<GridArea>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GridArea {
    pub name: Arc<str>,
    pub rows: (u16, u16),
    pub cols: (u16, u16),
}

impl GridAreas {
    /// Linha de grade (0-based) de um nome: `area` vale a linha de início
    /// ou de fim da área (conforme `end`); `area-start`/`area-end` também.
    pub fn line(&self, name: &str, rows: bool, end: bool) -> Option<u16> {
        let (base, end) = if let Some(b) = name.strip_suffix("-start") {
            (b, false)
        } else if let Some(b) = name.strip_suffix("-end") {
            (b, true)
        } else {
            (name, end)
        };
        let a = self.areas.iter().find(|a| &*a.name == base)?;
        let (s, e) = if rows { a.rows } else { a.cols };
        Some(if end { e } else { s })
    }
}

/// Nomes usados em `grid-area`/`grid-row`/`grid-column`: [início, fim].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GridNames {
    pub row: [Option<Arc<str>>; 2],
    pub col: [Option<Arc<str>>; 2],
}

/// `grid-column`: início (1-based, negativo conta do fim, 0 = auto) e span.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GridPlace {
    pub start: i16,
    pub end: i16,
    pub span: u16,
}

/// Uma função de `transform`. Translações podem ser em % da própria caixa;
/// funções 3D já chegam achatadas para 2D.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TransformFn {
    Translate(Len, Len),
    Scale(f32, f32),
    /// Graus.
    Rotate(f32),
    /// Graus (x, y).
    Skew(f32, f32),
    Matrix(Affine),
    /// Funções fora do plano (`translateZ`, `rotateX`, `perspective`...).
    Space(Mat4),
    /// Eixo e graus de `rotateX`, `rotateY` e `rotate3d`.
    Turn([f32; 3], f32),
}

impl TransformFn {
    pub fn to_affine(self, w: f32, h: f32) -> Affine {
        match self {
            TransformFn::Translate(x, y) => Affine::translate(x.or_zero(w), y.or_zero(h)),
            TransformFn::Scale(x, y) => Affine::scale(x, y),
            TransformFn::Rotate(a) => Affine::rotate(a),
            TransformFn::Skew(x, y) => Affine::skew(x, y),
            TransformFn::Matrix(m) => m,
            TransformFn::Space(_) | TransformFn::Turn(..) => {
                self.to_mat4(w, h).flatten(0.0, 0.0).unwrap_or_default()
            }
        }
    }

    pub fn to_mat4(self, w: f32, h: f32) -> Mat4 {
        match self {
            TransformFn::Space(m) => m,
            TransformFn::Turn([x, y, z], a) => Mat4::rotate(x, y, z, a),
            _ => self.to_affine(w, h).into(),
        }
    }

    pub fn is_3d(&self) -> bool {
        matches!(self, TransformFn::Space(_) | TransformFn::Turn(..))
    }
}

/// Bits de [`crate::Ext::hints`]: contexto de empilhamento.
pub const HINT_STACK: u8 = 1;
/// Contexto de empilhamento e bloco contêiner até de `fixed`.
pub const HINT_CONTAIN: u8 = 0b1110;
/// `overflow-x: clip` e `overflow-y: clip`: recortam sem criar um contêiner
/// de rolagem.
pub const HINT_CLIP: [u8; 2] = [1 << 4, 1 << 5];

pub const UNDERLINE: u8 = 1;
pub const LINE_THROUGH: u8 = 2;
pub const OVERLINE: u8 = 4;
/// Algum ancestral tem uma linha de [`DECO_LINES`], que também passa por
/// baixo do texto de dentro dele.
pub const DECORATED: u8 = 128;
pub const DECO_LINES: u8 = UNDERLINE | LINE_THROUGH | OVERLINE;

/// Índices dos lados em arrays de 4 posições.
pub const TOP: usize = 0;
pub const RIGHT: usize = 1;
pub const BOTTOM: usize = 2;
pub const LEFT: usize = 3;

#[derive(Clone, Debug, PartialEq)]
pub struct ComputedStyle {
    pub display: Display,
    pub position: Position,
    /// top, right, bottom, left.
    pub inset: [Len; 4],
    pub z_index: Option<i32>,
    /// `isolation: isolate`: cria contexto de empilhamento.
    pub isolate: bool,
    pub opacity: f32,
    /// Recorte por eixo (x, y): `overflow` diferente de `visible`.
    pub overflow: [bool; 2],
    /// Rolagem por eixo (x, y): `overflow` é `auto`, `scroll` ou `overlay`.
    pub overflow_scroll: [bool; 2],
    /// Propriedade `translate`.
    pub translate: [Len; 2],
    /// Funções de `transform` (`None` = identidade).
    pub transform: Option<Arc<[TransformFn]>>,
    /// `transform-origin` (x, y).
    pub transform_origin: [Len; 2],
    /// Propriedade `scale` (x, y).
    pub scale: [f32; 2],
    /// Propriedade `rotate`, em graus.
    pub rotate: f32,
    /// `box-shadow`, já sem as sombras transparentes.
    pub box_shadow: Option<Arc<[Shadow]>>,
    /// `text-shadow` (herdada).
    pub text_shadow: Option<Arc<[Shadow]>>,
    pub filter: Option<Arc<[Filter]>>,
    pub backdrop_filter: Option<Arc<[Filter]>>,
    pub color: Color,
    pub background: Color,
    pub bg_layers: Option<Arc<[BgImage]>>,
    pub bg_size: BgSize,
    /// `background-position` (x, y), igual para todas as camadas.
    pub bg_position: [BgPos; 2],
    /// `background-repeat` (x, y): repete no eixo?
    pub bg_repeat: [bool; 2],
    /// `mask-*` (e `-webkit-mask-*`).
    pub mask: Option<Arc<MaskSpec>>,
    pub object_fit: ObjectFit,
    pub aspect_ratio: Option<f32>,
    pub font_size: f32,
    pub font_weight: u16,
    pub italic: bool,
    pub mono: bool,
    /// `font-family` como ids de `rush_gfx::family::id` (0 = fim).
    pub families: [u32; 4],
    /// `letter-spacing` em px (`normal` = 0).
    pub letter_spacing: f32,
    /// `font-feature-settings`, `font-variant-*`, `font-kerning`,
    /// `font-variation-settings`, `font-optical-sizing`, `font-synthesis`.
    pub font_variants: FontVariants,
    /// `text-wrap: balance`.
    pub text_balance: bool,
    pub line_height: LineHeight,
    pub text_align: TextAlign,
    /// `vertical-align`.
    pub valign: VAlign,
    pub decoration: u8,
    pub white_space: WhiteSpace,
    pub text_transform: TextTransform,
    pub margin: [Len; 4],
    pub padding: [Len; 4],
    pub border_width: [f32; 4],
    pub border_style: [Line; 4],
    pub border_color: [Option<Color>; 4],
    /// Borda de controle da folha do navegador, que a página não mudou: vale
    /// 2px na conta e é desenhada como uma linha de 1px.
    pub native_border: bool,
    /// `border-*-radius`: (horizontal, vertical) de cada canto, na ordem
    /// topo-esquerdo, topo-direito, base-direito, base-esquerdo.
    pub radius: [(Len, Len); 4],
    /// `float`.
    pub float: Float,
    /// `clear`.
    pub clear: Clear,
    /// `display: flow-root`: bloco que cria contexto de formatação próprio.
    pub flow_root: bool,
    /// `display: table-caption` (`display` guarda `Block`).
    pub table_caption: bool,
    /// `mix-blend-mode`.
    pub blend: Blend,
    /// `background-blend-mode` (o primeiro valor da lista).
    pub bg_blend: Blend,
    pub width: Len,
    pub height: Len,
    pub min_width: Len,
    pub max_width: Len,
    pub min_height: Len,
    pub max_height: Len,
    pub border_box: bool,
    pub list_style: ListStyle,
    pub visible: bool,
    pub flex_column: bool,
    pub flex_reverse: bool,
    pub flex_wrap: bool,
    /// `flex-wrap: wrap-reverse`: linhas de baixo para cima.
    pub wrap_reverse: bool,
    pub justify: Justify,
    pub align_content: Justify,
    pub align_items: Align,
    pub align_self: Option<Align>,
    pub justify_items: Align,
    pub justify_self: Option<Align>,
    pub row_gap: f32,
    pub col_gap: f32,
    /// `column-gap: normal` (0 em flex/grid, 1em entre colunas de texto).
    pub col_gap_normal: bool,
    /// Idem, `row-gap`.
    pub row_gap_normal: bool,
    pub flex_grow: f32,
    pub flex_shrink: f32,
    pub flex_basis: Len,
    pub order: i32,
    pub grid_cols: Option<Arc<GridTracks>>,
    pub grid_rows: Option<Arc<GridTracks>>,
    pub grid_areas: Option<Arc<GridAreas>>,
    pub grid_col: GridPlace,
    pub grid_row: GridPlace,
    /// Nomes de área/linha no lugar dos números de `grid_col`/`grid_row`.
    pub grid_names: Option<Arc<GridNames>>,
    /// `animation-*` com os `@keyframes` já resolvidos (ver `anim`).
    pub animation: Option<Arc<crate::anim::Animations>>,
    /// `transition-*` (ver `anim`).
    pub transition: Option<Arc<crate::anim::TransitionLists>>,
    /// O motor precisa da border box deste elemento (hover, animações): o
    /// layout a registra em `LayoutTree::links` com o nó. Nunca
    /// vem da cascata.
    pub anchor: bool,
    /// Era inline antes de virar bloco por `position` ou `float`: decide a
    /// posição estática de um absoluto.
    pub was_inline: bool,
    /// O motor vai animar opacidade/transformação/filtro do elemento (como
    /// `will-change`): o layout abre uma camada própria marcada com o
    /// elemento (`Layer::owner`). Nunca vem da cascata.
    pub will_animate: bool,
    /// O elemento de `will_animate` tem (ou anima) transformação ou filtro:
    /// contém os absolutos e `fixed` descendentes. Só opacidade não contém.
    pub anim_contains: bool,
    /// O elemento de `will_animate` tem (ou anima) opacidade, transformação
    /// ou filtro agora: cria contexto de empilhamento. Uma camada só de
    /// prontidão (um `:hover` que ainda não aconteceu) não cria.
    pub anim_stacks: bool,
    /// A camada de `will_animate` está só de prontidão e há um posicionado
    /// antes do elemento: ele pinta no fluxo, por baixo.
    pub anim_waits: bool,
    /// O motor vai trocar cores dos itens deste elemento sem layout
    /// ([`TAG_TEXT`]: texto e decorações; [`TAG_BOX`]: fundo e borda, com o
    /// fundo emitido mesmo transparente; [`TAG_BG`]: ladrilhos de fundo): o
    /// layout registra esses itens em
    /// `LayoutTree::tags` com o elemento [`ComputedStyle::tag_node`]. Nunca
    /// vem da cascata.
    pub paint_tag: u8,
    /// Elemento dono dos itens marcados por [`ComputedStyle::paint_tag`]
    /// (`NodeId` + 1).
    pub tag_node: u32,
    /// Propriedades raras não herdadas ([`crate::Ext`]; ver
    /// [`ComputedStyle::ext`]).
    pub ext: Option<Arc<crate::Ext>>,
    /// Propriedades raras herdadas ([`crate::Inh`]; ver
    /// [`ComputedStyle::inh`]).
    pub inh: Option<Arc<crate::Inh>>,
    /// Estilos dos pseudo-elementos (`::before`, `::after`, `::marker`,
    /// `::placeholder`, `::selection`).
    pub pseudo: Option<Arc<crate::Pseudos>>,
}

/// [`ComputedStyle::paint_tag`]: itens pintados com `color`.
pub const TAG_TEXT: u8 = 1;
/// [`ComputedStyle::paint_tag`]: fundo e borda da caixa.
pub const TAG_BOX: u8 = 2;
/// [`ComputedStyle::paint_tag`]: ladrilhos das imagens de fundo, que o motor
/// desloca com `background-position` (o layout emite um ladrilho a mais
/// antes de cada eixo repetido, e o ladrilho de eixos sem repetição mesmo
/// fora da caixa).
pub const TAG_BG: u8 = 4;

impl ComputedStyle {
    pub fn initial() -> Self {
        Self {
            display: Display::Inline,
            position: Position::Static,
            inset: [Len::Auto; 4],
            z_index: None,
            isolate: false,
            opacity: 1.0,
            overflow: [false; 2],
            overflow_scroll: [false; 2],
            translate: [Len::Px(0.0); 2],
            transform: None,
            transform_origin: [Len::Pct(50.0); 2],
            scale: [1.0; 2],
            rotate: 0.0,
            box_shadow: None,
            text_shadow: None,
            filter: None,
            backdrop_filter: None,
            color: Color::BLACK,
            background: Color::TRANSPARENT,
            bg_layers: None,
            bg_size: BgSize::Auto,
            bg_position: [BgPos::default(); 2],
            bg_repeat: [true; 2],
            mask: None,
            object_fit: ObjectFit::Fill,
            aspect_ratio: None,
            font_size: 16.0,
            font_weight: 400,
            italic: false,
            mono: false,
            families: [0; 4],
            letter_spacing: 0.0,
            font_variants: FontVariants::default(),
            text_balance: false,
            line_height: LineHeight::Normal,
            text_align: TextAlign::Start,
            valign: VAlign::Baseline,
            decoration: 0,
            white_space: WhiteSpace::Normal,
            text_transform: TextTransform::None,
            margin: [Len::Px(0.0); 4],
            padding: [Len::Px(0.0); 4],
            border_width: [3.0; 4],
            border_style: [Line::None; 4],
            native_border: false,
            border_color: [None; 4],
            radius: [(Len::Px(0.0), Len::Px(0.0)); 4],
            float: Float::None,
            clear: Clear::None,
            flow_root: false,
            table_caption: false,
            blend: Blend::Normal,
            bg_blend: Blend::Normal,
            width: Len::Auto,
            height: Len::Auto,
            min_width: Len::Auto,
            max_width: Len::Auto,
            min_height: Len::Auto,
            max_height: Len::Auto,
            border_box: false,
            list_style: ListStyle::Disc,
            visible: true,
            flex_column: false,
            flex_reverse: false,
            flex_wrap: false,
            wrap_reverse: false,
            justify: Justify::Stretch,
            align_content: Justify::Stretch,
            align_items: Align::Stretch,
            align_self: None,
            justify_items: Align::Stretch,
            justify_self: None,
            row_gap: 0.0,
            col_gap: 0.0,
            col_gap_normal: true,
            row_gap_normal: true,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: Len::Auto,
            order: 0,
            grid_cols: None,
            grid_rows: None,
            grid_areas: None,
            grid_names: None,
            grid_col: GridPlace::default(),
            grid_row: GridPlace::default(),
            animation: None,
            transition: None,
            anchor: false,
            was_inline: false,
            will_animate: false,
            anim_contains: false,
            anim_stacks: false,
            anim_waits: false,
            paint_tag: 0,
            tag_node: 0,
            ext: None,
            inh: None,
            pseudo: None,
        }
    }

    /// Estilo inicial com as propriedades herdadas copiadas do pai.
    pub fn inherit_from(p: &ComputedStyle) -> Self {
        Self {
            color: p.color,
            font_size: p.font_size,
            font_weight: p.font_weight,
            italic: p.italic,
            mono: p.mono,
            families: p.families,
            letter_spacing: p.letter_spacing,
            font_variants: p.font_variants,
            text_balance: p.text_balance,
            line_height: p.line_height,
            text_align: p.text_align,
            decoration: if p.decoration == 0 { 0 } else { DECORATED },
            white_space: p.white_space,
            text_transform: p.text_transform,
            list_style: p.list_style,
            visible: p.visible,
            inh: p.inh.clone(),
            ..Self::initial()
        }
    }

    /// O `zoom` do elemento multiplicado pelo dos ancestrais.
    pub fn zoom(&self) -> f32 {
        self.inh.as_ref().and_then(|i| i.zoom).unwrap_or(1.0)
    }

    /// Aplica o `zoom` do próprio elemento às medidas herdadas do pai.
    pub(crate) fn zoom_by(&mut self, z: f32) {
        let total = self.zoom() * z;
        self.font_size *= z;
        self.letter_spacing *= z;
        if let LineHeight::Px(px) = &mut self.line_height {
            *px *= z;
        }
        let i = self.inh_mut();
        i.zoom = Some(total);
        i.text_stroke_width *= z;
        i.border_spacing = i.border_spacing.map(|v| v * z);
        i.word_spacing *= z;
        for l in [&mut i.text_indent, &mut i.underline_offset] {
            if let Some(Len::Px(px)) = l {
                *px *= z;
            }
        }
    }

    pub fn font(&self) -> FontSpec {
        FontSpec {
            size: self.font_size,
            bold: self.font_weight >= 600,
            italic: self.italic,
            mono: self.mono,
            weight: self.font_weight,
            families: self.families,
            letter_spacing: self.letter_spacing,
            word_spacing: self.inh.as_ref().map_or(0.0, |i| i.word_spacing),
            features: self.font_variants.features(),
        }
    }

    /// Altura de linha em px; `normal` usa 1.2 × tamanho da fonte (o layout
    /// troca pelas métricas reais da fonte quando as tem).
    pub fn line_height_px(&self) -> f32 {
        match self.line_height {
            LineHeight::Normal => self.font_size * 1.2,
            LineHeight::Factor(f) => self.font_size * f,
            LineHeight::Px(px) => px,
        }
    }

    pub fn border_colors(&self) -> [Color; 4] {
        self.border_color.map(|c| c.unwrap_or(self.color))
    }

    pub fn has_border(&self) -> bool {
        self.border_width.iter().any(|&w| w > 0.0)
    }

    pub fn is_out_of_flow(&self) -> bool {
        matches!(self.position, Position::Absolute | Position::Fixed)
    }

    /// Cria bloco contêiner para descendentes `absolute`.
    pub fn is_positioned(&self) -> bool {
        self.position != Position::Static
    }

    /// Tem algum canto arredondado?
    pub fn has_radius(&self) -> bool {
        self.radius.iter().any(|(h, v)| {
            !matches!(h, Len::Px(x) if *x <= 0.0) && !matches!(v, Len::Px(y) if *y <= 0.0)
        })
    }

    /// Raios em px para uma border box `w` × `h`: porcentagens do lado
    /// correspondente (largura para o raio horizontal, altura para o
    /// vertical) e a regra de sobreposição do CSS aplicada.
    pub fn radii(&self, w: f32, h: f32) -> Radii {
        if !self.has_radius() {
            return Radii::ZERO;
        }
        let mut r = Radii::ZERO;
        for (i, (rh, rv)) in self.radius.iter().enumerate() {
            let (x, y) = (rh.or_zero(w).max(0.0), rv.or_zero(h).max(0.0));
            // Um canto só arredonda se os dois raios forem positivos.
            if x > 0.0 && y > 0.0 {
                r.x[i] = x;
                r.y[i] = y;
            }
        }
        r.fit(w, h)
    }

    /// Cria contexto de formatação de bloco: os floats de fora não entram e
    /// os de dentro ficam contidos (`overflow` ≠ `visible`, `flow-root`,
    /// `inline-block`, células, flex/grid, floats e absolutos).
    pub fn is_bfc_root(&self) -> bool {
        self.clips()
            || self.flow_root
            || self.float != Float::None
            || self.is_out_of_flow()
            || matches!(
                self.display,
                Display::InlineBlock
                    | Display::TableCell
                    | Display::Table
                    | Display::Flex
                    | Display::InlineFlex
                    | Display::Grid
                    | Display::InlineGrid
            )
    }

    /// Tem alguma transformação (`transform`, `translate`, `scale`, `rotate`)?
    pub fn has_transform(&self) -> bool {
        self.translate != [Len::Px(0.0); 2]
            || self.transform.is_some()
            || self.scale != [1.0; 2]
            || self.rotate != 0.0
    }

    /// Matriz completa para uma border box `w` × `h`, relativa ao canto da
    /// caixa: `T(origem) · translate · rotate · scale · transform · T(-origem)`.
    ///
    /// Com funções 3D, o plano já achatado (atrás de quem olha: some).
    pub fn transform_matrix(&self, w: f32, h: f32) -> Affine {
        if self.is_3d() {
            return self
                .transform_mat4(w, h)
                .flatten(w / 2.0, h / 2.0)
                .unwrap_or(Affine::scale(0.0, 0.0));
        }
        let (ox, oy) = (
            self.transform_origin[0].or_zero(w),
            self.transform_origin[1].or_zero(h),
        );
        let mut m = Affine::translate(
            ox + self.translate[0].or_zero(w),
            oy + self.translate[1].or_zero(h),
        );
        if self.rotate != 0.0 {
            m = m.then(&Affine::rotate(self.rotate));
        }
        if self.scale != [1.0; 2] {
            m = m.then(&Affine::scale(self.scale[0], self.scale[1]));
        }
        for f in self.transform.iter().flat_map(|t| t.iter()) {
            m = m.then(&f.to_affine(w, h));
        }
        m.then(&Affine::translate(-ox, -oy))
    }

    /// `transform` usa alguma função 3D?
    pub fn is_3d(&self) -> bool {
        self.transform
            .as_ref()
            .is_some_and(|t| t.iter().any(TransformFn::is_3d))
    }

    /// [`Self::transform_matrix`] sem achatar.
    pub fn transform_mat4(&self, w: f32, h: f32) -> Mat4 {
        let (ox, oy) = (
            self.transform_origin[0].or_zero(w),
            self.transform_origin[1].or_zero(h),
        );
        let oz = self.ext().origin_z;
        let mut m = Mat4::translate(
            ox + self.translate[0].or_zero(w),
            oy + self.translate[1].or_zero(h),
            oz,
        );
        m = m.then(&Affine::rotate(self.rotate).into());
        m = m.then(&Mat4::scale(self.scale[0], self.scale[1], 1.0));
        for f in self.transform.iter().flat_map(|t| t.iter()) {
            m = m.then(&f.to_mat4(w, h));
        }
        m.then(&Mat4::translate(-ox, -oy, -oz))
    }

    /// Cria contexto de empilhamento sem pintar nada diferente
    /// (`will-change`, `contain`, `perspective`, transformação neutra).
    pub fn stacks(&self) -> bool {
        self.isolate
            || self
                .ext
                .as_deref()
                .is_some_and(|e| e.hints & (HINT_STACK | HINT_CONTAIN) != 0 || e.is_space())
    }

    /// `filter` ou `backdrop-filter` ativos.
    pub fn has_filter(&self) -> bool {
        self.filter.is_some() || self.backdrop_filter.is_some()
    }

    /// Transformações e filtros viram bloco contêiner até de `fixed`.
    pub fn contains_fixed(&self) -> bool {
        self.has_transform()
            || self.filter.is_some()
            || self.backdrop_filter.is_some()
            || self.anim_contains
            || self
                .ext
                .as_deref()
                .is_some_and(|e| e.hints & HINT_CONTAIN != 0 || e.is_space())
    }

    pub fn clips(&self) -> bool {
        self.overflow[0] || self.overflow[1]
    }

    /// Contêiner de rolagem (`overflow` que não é `visible` nem `clip`).
    pub fn scroll_container(&self) -> bool {
        let clip = self.ext.as_deref().map_or(0, |e| e.hints);
        (0..2).any(|i| self.overflow[i] && clip & HINT_CLIP[i] == 0)
    }

    /// O que `clip: rect(...)` deixa ver da border box `b`.
    pub fn clip_rect(&self, b: rush_gfx::Rect) -> Option<rush_gfx::Rect> {
        if !matches!(self.position, Position::Absolute | Position::Fixed) {
            return None;
        }
        let [t, r, bt, l] = **self.ext.as_ref()?.clip.as_ref()?;
        let px = |v: Len, auto: f32| if let Len::Px(v) = v { v } else { auto };
        let (t, l) = (px(t, 0.0), px(l, 0.0));
        let (r, bt) = (px(r, b.w), px(bt, b.h));
        Some(rush_gfx::Rect::new(
            b.x + l,
            b.y + t,
            (r - l).max(0.0),
            (bt - t).max(0.0),
        ))
    }

    /// Ajustes finais após aplicar todas as declarações.
    pub(crate) fn finalize(&mut self) {
        for i in 0..4 {
            if !self.border_style[i].on() {
                self.border_width[i] = 0.0;
            }
        }
        if self.is_out_of_flow() {
            // Absolutos não flutuam.
            self.float = Float::None;
        }
        if self.is_out_of_flow() || self.float != Float::None {
            self.was_inline = !self.display.is_block_level();
            self.display = match self.display {
                Display::Inline | Display::InlineBlock => Display::Block,
                Display::InlineFlex => Display::Flex,
                Display::InlineGrid => Display::Grid,
                d => d,
            };
        }
    }
}
