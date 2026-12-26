//! Primitivas compartilhadas por todas as camadas do motor.
//!
//! Este crate não tem dependências. Ele define a "linguagem comum" entre
//! estilo, layout e pintura: cores, retângulos, especificação de fonte,
//! display list e as *portas* de texto (`TextMeasurer`, `GlyphSource`) que
//! os adaptadores de fonte implementam.

pub mod line;
mod mat4;

pub use line::Line;
pub use mat4::Mat4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const TRANSPARENT: Color = Color::rgba(0, 0, 0, 0);
    pub const BLACK: Color = Color::rgb(0, 0, 0);
    pub const WHITE: Color = Color::rgb(255, 255, 255);

    /// Esta cor pintada sobre `under`, que é opaca.
    pub fn over(self, under: Color) -> Color {
        let a = self.a as u32;
        let mix = |c: u8, u: u8| ((c as u32 * a + u as u32 * (255 - a) + 127) / 255) as u8;
        Color::rgb(
            mix(self.r, under.r),
            mix(self.g, under.g),
            mix(self.b, under.b),
        )
    }

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn hex(v: u32) -> Self {
        Self::rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
    }

    pub const fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }

    pub const fn is_transparent(self) -> bool {
        self.a == 0
    }

    /// Multiplica o alfa por `k` (0..1): usado por `opacity`.
    pub fn fade(self, k: f32) -> Self {
        if k >= 1.0 {
            return self;
        }
        Self {
            a: (self.a as f32 * k.max(0.0)).round() as u8,
            ..self
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }

    pub fn translate(&self, dx: f32, dy: f32) -> Rect {
        Rect::new(self.x + dx, self.y + dy, self.w, self.h)
    }

    pub fn intersect(&self, o: &Rect) -> Rect {
        let x = self.x.max(o.x);
        let y = self.y.max(o.y);
        let r = self.right().min(o.right());
        let b = self.bottom().min(o.bottom());
        Rect::new(x, y, (r - x).max(0.0), (b - y).max(0.0))
    }

    pub fn inset(&self, d: f32) -> Rect {
        Rect::new(
            self.x + d,
            self.y + d,
            (self.w - 2.0 * d).max(0.0),
            (self.h - 2.0 * d).max(0.0),
        )
    }

    /// Cresce `d` para todos os lados (o contrário de [`Rect::inset`]).
    pub fn outset(&self, d: f32) -> Rect {
        Rect::new(self.x - d, self.y - d, self.w + 2.0 * d, self.h + 2.0 * d)
    }

    pub fn is_empty(&self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }

    /// Menor retângulo que contém os dois (retângulos vazios não contam).
    pub fn union(&self, o: &Rect) -> Rect {
        if o.is_empty() {
            return *self;
        }
        if self.is_empty() {
            return *o;
        }
        let x = self.x.min(o.x);
        let y = self.y.min(o.y);
        let r = self.right().max(o.right());
        let b = self.bottom().max(o.bottom());
        Rect::new(x, y, r - x, b - y)
    }
}

/// Raios dos cantos de uma caixa (`border-radius`), em px CSS. Cada canto
/// tem raio horizontal (`x`) e vertical (`y`), diferentes nos cantos
/// elípticos (`10px / 20px`). Ordem: topo-esquerdo, topo-direito,
/// base-direito, base-esquerdo (a do CSS).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Radii {
    pub x: [f32; 4],
    pub y: [f32; 4],
}

impl Radii {
    pub const ZERO: Radii = Radii {
        x: [0.0; 4],
        y: [0.0; 4],
    };

    pub const fn uniform(r: f32) -> Self {
        Radii {
            x: [r; 4],
            y: [r; 4],
        }
    }

    /// Sem cantos arredondados?
    pub fn is_zero(&self) -> bool {
        self.x.iter().chain(&self.y).all(|&r| r <= 0.0)
    }

    /// O raio comum, se os oito forem iguais (caminho rápido da pintura).
    pub fn as_uniform(&self) -> Option<f32> {
        let r = self.x[0];
        (self.x == [r; 4] && self.y == [r; 4]).then_some(r)
    }

    /// Maior raio (horizontal ou vertical).
    pub fn max(&self) -> f32 {
        self.x.iter().chain(&self.y).fold(0.0f32, |a, &b| a.max(b))
    }

    pub fn scale(&self, k: f32) -> Radii {
        Radii {
            x: self.x.map(|v| v * k),
            y: self.y.map(|v| v * k),
        }
    }

    /// Regra de sobreposição do CSS (Backgrounds 3, §5.5): se a soma dos
    /// raios num lado passa do lado, todos os raios encolhem na mesma
    /// proporção. Raios negativos viram zero.
    pub fn fit(&self, w: f32, h: f32) -> Radii {
        // Teto antes de somar: `rounded-full` do Tailwind v4 é 3.4e38px, e
        // a soma de dois estoura para infinito em f32.
        let cap = |v: f32| if v > 0.0 { v.min(1e9) } else { 0.0 };
        let x = self.x.map(cap);
        let y = self.y.map(cap);
        let ratio = |len: f32, a: f32, b: f32| {
            if a + b > len {
                len.max(0.0) / (a + b)
            } else {
                1.0
            }
        };
        let f = ratio(w, x[0], x[1])
            .min(ratio(w, x[3], x[2]))
            .min(ratio(h, y[0], y[3]))
            .min(ratio(h, y[1], y[2]));
        Radii { x, y }.scale(f.min(1.0))
    }

    /// Raios da curva interna depois de recuar `d` = [topo, direita, base,
    /// esquerda] (borda da padding box a partir da border box).
    pub fn shrink(&self, d: [f32; 4]) -> Radii {
        let [t, r, b, l] = d;
        Radii {
            x: [
                (self.x[0] - l).max(0.0),
                (self.x[1] - r).max(0.0),
                (self.x[2] - r).max(0.0),
                (self.x[3] - l).max(0.0),
            ],
            y: [
                (self.y[0] - t).max(0.0),
                (self.y[1] - t).max(0.0),
                (self.y[2] - b).max(0.0),
                (self.y[3] - b).max(0.0),
            ],
        }
    }

    /// Raios de uma forma expandida em `d` (negativo encolhe), como o
    /// `spread` de `box-shadow`: cantos retos continuam retos.
    pub fn grow(&self, d: f32) -> Radii {
        let g = |v: f32| if v > 0.0 { (v + d).max(0.0) } else { 0.0 };
        Radii {
            x: self.x.map(g),
            y: self.y.map(g),
        }
    }
}

/// `mix-blend-mode` / `background-blend-mode`: como a cor de cima se combina
/// com a de baixo (Compositing and Blending 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
pub enum Blend {
    #[default]
    Normal,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
}

impl Blend {
    pub fn from_keyword(k: &str) -> Option<Blend> {
        Some(match k {
            "normal" => Blend::Normal,
            "multiply" => Blend::Multiply,
            "screen" => Blend::Screen,
            "overlay" => Blend::Overlay,
            "darken" => Blend::Darken,
            "lighten" => Blend::Lighten,
            "color-dodge" => Blend::ColorDodge,
            "color-burn" => Blend::ColorBurn,
            "hard-light" => Blend::HardLight,
            "soft-light" => Blend::SoftLight,
            "difference" => Blend::Difference,
            "exclusion" => Blend::Exclusion,
            "hue" => Blend::Hue,
            "saturation" => Blend::Saturation,
            "color" => Blend::Color,
            "luminosity" => Blend::Luminosity,
            // `plus-lighter` e afins: sem equivalente aqui.
            _ => return None,
        })
    }
}

/// Transformação afim 2D: `x' = a·x + c·y + e`, `y' = b·x + d·y + f`
/// (a mesma convenção de `matrix(a, b, c, d, e, f)` do CSS).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Affine {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub e: f32,
    pub f: f32,
}

impl Default for Affine {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Affine {
    pub const IDENTITY: Affine = Affine::new(1.0, 0.0, 0.0, 1.0, 0.0, 0.0);

    pub const fn new(a: f32, b: f32, c: f32, d: f32, e: f32, f: f32) -> Self {
        Self { a, b, c, d, e, f }
    }

    pub const fn translate(x: f32, y: f32) -> Self {
        Self::new(1.0, 0.0, 0.0, 1.0, x, y)
    }

    pub const fn scale(sx: f32, sy: f32) -> Self {
        Self::new(sx, 0.0, 0.0, sy, 0.0, 0.0)
    }

    /// Rotação em graus, no sentido horário (eixo y para baixo, como no CSS).
    pub fn rotate(deg: f32) -> Self {
        let (s, c) = deg.to_radians().sin_cos();
        Self::new(c, s, -s, c, 0.0, 0.0)
    }

    /// `skew(ax, ay)` em graus.
    pub fn skew(ax: f32, ay: f32) -> Self {
        Self::new(
            1.0,
            ay.to_radians().tan(),
            ax.to_radians().tan(),
            1.0,
            0.0,
            0.0,
        )
    }

    /// Composição `self × o`: aplica `o` primeiro e depois `self` (a ordem
    /// em que as funções de `transform` se acumulam da esquerda para a direita).
    pub fn then(&self, o: &Affine) -> Affine {
        Affine {
            a: self.a * o.a + self.c * o.b,
            b: self.b * o.a + self.d * o.b,
            c: self.a * o.c + self.c * o.d,
            d: self.b * o.c + self.d * o.d,
            e: self.a * o.e + self.c * o.f + self.e,
            f: self.b * o.e + self.d * o.f + self.f,
        }
    }

    pub fn apply(&self, x: f32, y: f32) -> (f32, f32) {
        (
            self.a * x + self.c * y + self.e,
            self.b * x + self.d * y + self.f,
        )
    }

    pub fn det(&self) -> f32 {
        self.a * self.d - self.b * self.c
    }

    pub fn invert(&self) -> Option<Affine> {
        let det = self.det();
        if det.abs() < 1e-9 || !det.is_finite() {
            return None;
        }
        let k = 1.0 / det;
        Some(Affine {
            a: self.d * k,
            b: -self.b * k,
            c: -self.c * k,
            d: self.a * k,
            e: (self.c * self.f - self.d * self.e) * k,
            f: (self.b * self.e - self.a * self.f) * k,
        })
    }

    /// Só translação (sem escala, rotação nem inclinação)?
    pub fn is_translation(&self) -> bool {
        (self.a - 1.0).abs() < 1e-6
            && self.b.abs() < 1e-6
            && self.c.abs() < 1e-6
            && (self.d - 1.0).abs() < 1e-6
    }

    /// Maior fator de escala linear (para rasterizar camadas ampliadas nítidas).
    pub fn max_scale(&self) -> f32 {
        let sx = (self.a * self.a + self.b * self.b).sqrt();
        let sy = (self.c * self.c + self.d * self.d).sqrt();
        sx.max(sy)
    }

    /// Caixa envolvente do retângulo transformado.
    pub fn map_rect(&self, r: &Rect) -> Rect {
        let pts = [
            self.apply(r.x, r.y),
            self.apply(r.right(), r.y),
            self.apply(r.x, r.bottom()),
            self.apply(r.right(), r.bottom()),
        ];
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for (x, y) in pts {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        Rect::new(x0, y0, x1 - x0, y1 - y0)
    }

    /// A mesma transformação depois de deslocar o conteúdo e o resultado por
    /// (dx, dy): `T(d) · M · T(-d)`.
    pub fn shifted(&self, dx: f32, dy: f32) -> Affine {
        let (ex, ey) = (self.a * dx + self.c * dy, self.b * dx + self.d * dy);
        Affine {
            e: self.e + dx - ex,
            f: self.f + dy - ey,
            ..*self
        }
    }
}

/// Sombra de `box-shadow` / `text-shadow` / `drop-shadow()`, em px CSS.
/// `blur` é o raio de desfoque do CSS (desvio padrão = `blur / 2`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    pub x: f32,
    pub y: f32,
    pub blur: f32,
    pub spread: f32,
    pub color: Color,
    pub inset: bool,
}

impl Shadow {
    /// Quanto a sombra pode passar da forma que a projeta, para cada lado.
    pub fn reach(&self) -> f32 {
        self.x.abs().max(self.y.abs()) + self.spread.max(0.0) + self.blur * 1.5 + 1.0
    }
}

/// Funções de `filter` / `backdrop-filter`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Filter {
    /// Desvio padrão em px CSS.
    Blur(f32),
    DropShadow(Shadow),
    Brightness(f32),
    Contrast(f32),
    Grayscale(f32),
    Saturate(f32),
    Opacity(f32),
    Invert(f32),
    Sepia(f32),
    /// Graus.
    HueRotate(f32),
    /// Contorno do alfa da camada (`-webkit-text-stroke`): um anel de
    /// `width` px CSS centrado na borda, pintado em `color`. Interno; não
    /// vem de `filter`.
    Stroke {
        width: f32,
        color: Color,
    },
}

impl Filter {
    /// Quanto o filtro espalha tinta para fora da área original (px CSS).
    pub fn margin(&self) -> f32 {
        match self {
            Filter::Blur(s) => (s * 3.0).ceil(),
            Filter::DropShadow(s) => s.x.abs().max(s.y.abs()) + (s.blur * 1.5).ceil(),
            Filter::Stroke { width, .. } => (width / 2.0).ceil() + 1.0,
            _ => 0.0,
        }
    }
}

/// Grupo de itens desenhado num buffer à parte e depois composto no destino
/// com opacidade, filtros e transformação (`opacity` de grupo, `filter`,
/// `backdrop-filter`, `transform`). Coordenadas em px CSS.
/// Forma geométrica de `clip-path` já resolvida em coordenadas CSS da página.
#[derive(Clone, Debug, PartialEq)]
pub enum ClipShape {
    /// `inset(t r b l round radii)`: retângulo interno com cantos arredondados.
    Inset(Rect, Radii),
    /// `circle(r at cx cy)`.
    Circle { cx: f32, cy: f32, r: f32 },
    /// `ellipse(rx ry at cx cy)`.
    Ellipse { cx: f32, cy: f32, rx: f32, ry: f32 },
    /// `polygon(...)` e `path(...)`: contornos fechados.
    Path {
        polys: Vec<Vec<(f32, f32)>>,
        evenodd: bool,
    },
}

impl ClipShape {
    pub fn translate(&mut self, dx: f32, dy: f32) {
        match self {
            ClipShape::Inset(r, _) => *r = r.translate(dx, dy),
            ClipShape::Circle { cx, cy, .. } | ClipShape::Ellipse { cx, cy, .. } => {
                *cx += dx;
                *cy += dy;
            }
            ClipShape::Path { polys, .. } => {
                for (x, y) in polys.iter_mut().flatten() {
                    *x += dx;
                    *y += dy;
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    /// Área ocupada pelo conteúdo, no espaço local (antes da transformação).
    pub bounds: Rect,
    pub opacity: f32,
    /// Do espaço local para o do pai. `None` = identidade.
    pub transform: Option<Affine>,
    pub filters: Vec<Filter>,
    /// `backdrop-filter`: filtros aplicados ao que já está desenhado sob
    /// `backdrop_rect` (com cantos `backdrop_radii`) antes do conteúdo.
    pub backdrop: Vec<Filter>,
    pub backdrop_rect: Rect,
    pub backdrop_radii: Radii,
    /// Recorte aplicado ao compor, no espaço do pai.
    pub clip: Option<Rect>,
    /// Recorte de cantos arredondados (`overflow: hidden` + `border-radius`),
    /// no espaço do pai, além de `clip`.
    pub round_clip: Option<(Rect, Radii)>,
    /// `mix-blend-mode`: como a camada se combina com o que está abaixo.
    pub blend: Blend,
    /// `mask-image`: o alfa do conteúdo é multiplicado pela máscara.
    pub mask: Option<Box<Mask>>,
    /// `clip-path`: recorte geométrico no espaço local da camada.
    pub clip_path: Option<Box<ClipShape>>,
    /// Elemento dono (`NodeId` + 1; 0 = camada anônima). Camadas com dono
    /// são abertas para o motor animar opacidade, transformação e filtros
    /// sem layout: nunca são desfeitas nem dobradas no layout, e o motor as
    /// acha na display list por este número.
    pub owner: u32,
    /// Só opacidade/transformação/filtros mudam entre quadros (animação em
    /// curso): a pintura guarda o bitmap do conteúdo e o reaproveita
    /// enquanto os itens não mudarem (ADR 0010).
    pub live: bool,
}

impl Layer {
    pub fn new(bounds: Rect) -> Self {
        Layer {
            bounds,
            opacity: 1.0,
            transform: None,
            filters: Vec::new(),
            backdrop: Vec::new(),
            backdrop_rect: Rect::default(),
            backdrop_radii: Radii::ZERO,
            clip: None,
            round_clip: None,
            blend: Blend::Normal,
            mask: None,
            clip_path: None,
            owner: 0,
            live: false,
        }
    }

    /// Camada que só agrupa (opacidade 1, sem efeitos): compor o grupo dá o
    /// mesmo que desenhar os itens direto no pai.
    pub fn is_plain(&self) -> bool {
        self.opacity >= 1.0
            && self.transform.is_none()
            && self.filters.is_empty()
            && self.backdrop.is_empty()
            && self.round_clip.is_none()
            && self.blend == Blend::Normal
            && self.mask.is_none()
            && self.clip_path.is_none()
            && self.owner == 0
    }

    /// A composição depende do que já está desenhado embaixo
    /// (`backdrop-filter` ou modo de mistura): não dá para pintar a camada à
    /// parte e compor depois.
    pub fn reads_backdrop(&self) -> bool {
        !self.backdrop.is_empty() || self.blend != Blend::Normal
    }

    /// Margem dos filtros (desfoque, sombra) em px CSS locais.
    pub fn filter_margin(&self) -> f32 {
        self.filters.iter().map(Filter::margin).sum()
    }

    /// Área que a camada pode pintar no espaço do pai.
    pub fn outer_bounds(&self) -> Rect {
        let mut r = self.bounds.outset(self.filter_margin());
        if let Some(t) = &self.transform {
            r = t.map_rect(&r);
        }
        if !self.backdrop.is_empty() {
            r = r.union(&self.backdrop_rect);
        }
        if let Some((c, _)) = &self.round_clip {
            r = r.intersect(c);
        }
        match &self.clip {
            Some(c) => r.intersect(c),
            None => r,
        }
    }

    pub fn translate(&mut self, dx: f32, dy: f32) {
        self.bounds = self.bounds.translate(dx, dy);
        self.backdrop_rect = self.backdrop_rect.translate(dx, dy);
        if let Some(c) = &mut self.clip {
            *c = c.translate(dx, dy);
        }
        if let Some((c, _)) = &mut self.round_clip {
            *c = c.translate(dx, dy);
        }
        if let Some(t) = &mut self.transform {
            *t = t.shifted(dx, dy);
        }
        if let Some(m) = &mut self.mask {
            m.translate(dx, dy);
        }
        if let Some(cp) = &mut self.clip_path {
            cp.translate(dx, dy);
        }
    }
}

/// Uma camada de `mask-image` já resolvida para a caixa do elemento: um
/// degradê ou uma imagem repetidos em ladrilhos dentro de `clip`.
#[derive(Clone, Debug, PartialEq)]
pub enum MaskImage {
    Gradient(std::sync::Arc<Gradient>),
    Image(std::sync::Arc<Image>),
    /// Itens desenhados como máscara (o alfa deles): `background-clip:
    /// text` usa os glifos do texto do elemento. Os ladrilhos não contam.
    Items(Vec<DisplayItem>),
}

/// `mask-composite` entre uma camada de máscara e as de baixo.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
pub enum MaskComposite {
    #[default]
    Add,
    Subtract,
    Intersect,
    Exclude,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MaskLayer {
    pub image: MaskImage,
    /// Ladrilhos (onde a imagem inteira cai), em px CSS do documento.
    pub tiles: Vec<Rect>,
    /// Área pintada pela camada (`mask-clip`, a border box).
    pub clip: Rect,
    pub composite: MaskComposite,
    /// `mask-mode: luminance` (o padrão de `mask` é o alfa).
    pub luminance: bool,
}

/// `mask-image` (e `-webkit-mask-image`): camadas na ordem de pintura (a
/// primeira da lista do CSS fica por último, por cima).
#[derive(Clone, Debug, PartialEq)]
pub struct Mask {
    pub layers: Vec<MaskLayer>,
}

impl Mask {
    pub fn translate(&mut self, dx: f32, dy: f32) {
        for l in &mut self.layers {
            l.clip = l.clip.translate(dx, dy);
            for t in &mut l.tiles {
                *t = t.translate(dx, dy);
            }
            if let MaskImage::Items(items) = &mut l.image {
                for it in items {
                    it.translate(dx, dy);
                }
            }
        }
    }
}

/// Famílias genéricas do CSS (ids reservados abaixo de 16).
pub mod family {
    pub const NONE: u32 = 0;
    pub const SERIF: u32 = 1;
    pub const SANS_SERIF: u32 = 2;
    pub const MONOSPACE: u32 = 3;
    pub const CURSIVE: u32 = 4;
    pub const FANTASY: u32 = 5;
    pub const SYSTEM_UI: u32 = 6;
    pub const EMOJI: u32 = 7;
    pub const MATH: u32 = 8;
    /// `ui-sans-serif`: a fonte da interface do sistema (Segoe UI no
    /// Windows), separada de `sans-serif` (Arial no Chrome do Windows).
    pub const UI_SANS_SERIF: u32 = 9;

    /// Id de uma família pelo nome (sem aspas). Genéricas têm id fixo; as
    /// demais, um hash FNV-1a do nome em minúsculas, sempre >= 16.
    pub fn id(name: &str) -> u32 {
        let name = name.trim();
        let generic = match name.to_ascii_lowercase().as_str() {
            "serif" | "ui-serif" => SERIF,
            "sans-serif" => SANS_SERIF,
            "ui-sans-serif" => UI_SANS_SERIF,
            "monospace" | "ui-monospace" => MONOSPACE,
            "cursive" => CURSIVE,
            "fantasy" => FANTASY,
            "system-ui" | "-apple-system" | "blinkmacsystemfont" => SYSTEM_UI,
            "emoji" | "apple color emoji" | "segoe ui emoji" | "noto color emoji" => EMOJI,
            "math" => MATH,
            _ => NONE,
        };
        if generic != NONE {
            return generic;
        }
        let mut h: u32 = 0x811c_9dc5;
        for b in name.bytes() {
            h ^= b.to_ascii_lowercase() as u32;
            h = h.wrapping_mul(0x0100_0193);
        }
        if h < 16 {
            h + 16
        } else {
            h
        }
    }
}

/// Especificação lógica de fonte. O adaptador de fontes escolhe a face real.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontSpec {
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    pub mono: bool,
    /// Peso CSS (100..=900).
    pub weight: u16,
    /// Lista de `font-family` em ordem de preferência, como ids de
    /// [`family::id`]; `0` marca o fim da lista.
    pub families: [u32; 4],
    /// `letter-spacing` em px, somado depois de cada caractere.
    pub letter_spacing: f32,
    /// `word-spacing` em px, somado a cada espaço.
    pub word_spacing: f32,
    /// Recursos OpenType, variações e síntese (`font-feature-settings`,
    /// `font-variant-*`, `font-kerning`, `font-variation-settings`,
    /// `font-optical-sizing`, `font-synthesis`), já combinados.
    pub features: FontFeatures,
}

/// Recursos tipográficos OpenType conhecidos, um bit cada em
/// [`FontFeatures::mask`]. Os que não estão aqui (ou com valor > 1, como
/// `"salt" 2`) vão para a tabela de [`font_settings`].
pub mod feature {
    pub const LIGA: u32 = 1 << 0;
    pub const CLIG: u32 = 1 << 1;
    pub const CALT: u32 = 1 << 2;
    pub const DLIG: u32 = 1 << 3;
    pub const HLIG: u32 = 1 << 4;
    pub const KERN: u32 = 1 << 5;
    pub const TNUM: u32 = 1 << 6;
    pub const PNUM: u32 = 1 << 7;
    pub const LNUM: u32 = 1 << 8;
    pub const ONUM: u32 = 1 << 9;
    pub const ZERO: u32 = 1 << 10;
    pub const FRAC: u32 = 1 << 11;
    pub const AFRC: u32 = 1 << 12;
    pub const ORDN: u32 = 1 << 13;
    pub const SUPS: u32 = 1 << 14;
    pub const SUBS: u32 = 1 << 15;
    pub const SMCP: u32 = 1 << 16;
    pub const C2SC: u32 = 1 << 17;
    pub const CASE: u32 = 1 << 18;
    pub const SALT: u32 = 1 << 19;
    pub const SWSH: u32 = 1 << 20;
    pub const CPSP: u32 = 1 << 21;
    pub const SS01: u32 = 1 << 22;
    // ss02..ss08 seguem em sequência (bits 23..29).
    pub const SS08: u32 = 1 << 29;
    pub const CV01: u32 = 1 << 30;
    pub const CV02: u32 = 1 << 31;

    /// Tag de cada bit, na ordem.
    pub const TAGS: [[u8; 4]; 32] = [
        *b"liga", *b"clig", *b"calt", *b"dlig", *b"hlig", *b"kern", *b"tnum", *b"pnum", *b"lnum",
        *b"onum", *b"zero", *b"frac", *b"afrc", *b"ordn", *b"sups", *b"subs", *b"smcp", *b"c2sc",
        *b"case", *b"salt", *b"swsh", *b"cpsp", *b"ss01", *b"ss02", *b"ss03", *b"ss04", *b"ss05",
        *b"ss06", *b"ss07", *b"ss08", *b"cv01", *b"cv02",
    ];

    /// Ligados por padrão, como no Chrome para texto latino (além dos
    /// obrigatórios `ccmp`, `locl`, `rlig`, que não se desligam).
    pub const DEFAULT: u32 = LIGA | CLIG | CALT | KERN;

    /// Ligaduras opcionais, desligadas quando `letter-spacing` ≠ 0.
    pub const OPTIONAL_LIGATURES: u32 = LIGA | CLIG | DLIG | HLIG;

    /// Bit de uma tag conhecida.
    pub fn bit(tag: &[u8; 4]) -> Option<u32> {
        TAGS.iter().position(|t| t == tag).map(|i| 1 << i)
    }
}

/// Recursos de fonte computados, compactos (12 bytes, `Copy`): o comum fica
/// num conjunto de bits; o raro, num id da tabela de [`font_settings`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FontFeatures {
    /// Bits de [`feature`] ligados (já com padrões e propriedades aplicados).
    pub mask: u32,
    /// Lista `(tag, valor)` de recursos fora de [`feature::TAGS`] ou com
    /// valor > 1, aplicados depois da máscara (0 = nenhuma).
    pub extra: u16,
    /// `font-variation-settings`: lista `(eixo, valor)` (0 = `normal`).
    pub variations: u16,
    /// `font-stretch` em décimos de porcento (0 = `normal`, 100%).
    pub stretch: u16,
    /// Bits `NO_*` abaixo.
    pub flags: u8,
}

impl FontFeatures {
    /// `font-optical-sizing: none`.
    pub const NO_OPTICAL_SIZING: u8 = 1;
    /// `font-synthesis` sem `weight`: nada de negrito sintético.
    pub const NO_SYNTH_WEIGHT: u8 = 2;
    /// `font-synthesis` sem `style`: nada de itálico sintético.
    pub const NO_SYNTH_STYLE: u8 = 4;

    pub const DEFAULT: FontFeatures = FontFeatures {
        mask: feature::DEFAULT,
        extra: 0,
        variations: 0,
        stretch: 0,
        flags: 0,
    };

    pub fn has(&self, bit: u32) -> bool {
        self.mask & bit != 0
    }
}

impl Default for FontFeatures {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Tabela global (de todas as threads) das listas raras de
/// `font-feature-settings` e `font-variation-settings`, com ids estáveis e
/// sem repetição. Limitada: cheia, novas listas viram 0 (ignoradas).
pub mod font_settings {
    use std::sync::{Arc, Mutex, OnceLock};

    /// `(tag, valor)` em ordem; para recursos, o valor é inteiro.
    pub type List = Arc<[([u8; 4], f32)]>;

    const MAX: usize = 4096;

    fn table() -> &'static Mutex<Vec<List>> {
        static T: OnceLock<Mutex<Vec<List>>> = OnceLock::new();
        T.get_or_init(|| Mutex::new(Vec::new()))
    }

    /// Id da lista (1..); 0 para lista vazia ou tabela cheia.
    pub fn intern(list: &[([u8; 4], f32)]) -> u16 {
        if list.is_empty() {
            return 0;
        }
        let mut t = table().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = t.iter().position(|l| &l[..] == list) {
            return i as u16 + 1;
        }
        if t.len() >= MAX {
            return 0;
        }
        t.push(Arc::from(list));
        t.len() as u16
    }

    pub fn get(id: u16) -> Option<List> {
        if id == 0 {
            return None;
        }
        let t = table().lock().unwrap_or_else(|e| e.into_inner());
        t.get(id as usize - 1).cloned()
    }
}

impl FontSpec {
    pub const fn new(size: f32) -> Self {
        Self {
            size,
            bold: false,
            italic: false,
            mono: false,
            weight: 400,
            families: [0; 4],
            letter_spacing: 0.0,
            word_spacing: 0.0,
            features: FontFeatures::DEFAULT,
        }
    }

    pub const fn bold(mut self) -> Self {
        self.bold = true;
        self.weight = 700;
        self
    }

    /// Índice compacto da face (0..=4), útil como chave de cache.
    pub fn face(&self) -> u8 {
        if self.mono {
            4
        } else {
            (self.bold as u8) | ((self.italic as u8) << 1)
        }
    }

    pub fn scaled(&self, s: f32) -> FontSpec {
        FontSpec {
            size: self.size * s,
            letter_spacing: self.letter_spacing * s,
            word_spacing: self.word_spacing * s,
            ..*self
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LineMetrics {
    pub ascent: f32,
    pub descent: f32,
    /// Espaço extra entre linhas recomendado pela fonte (`line-height:
    /// normal` = ascent + descent + line_gap, como no Chrome).
    pub line_gap: f32,
}

/// Segmento do contorno de um glifo, em px, com o `y` para baixo.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OutlineSeg {
    Move([f32; 2]),
    Line([f32; 2]),
    /// Controle e fim.
    Quad([f32; 2], [f32; 2]),
    Cubic([f32; 2], [f32; 2], [f32; 2]),
    Close,
}

/// Contorno de um glifo de um texto moldado, com a origem na caneta.
#[derive(Clone, Debug, PartialEq)]
pub struct GlyphOutline {
    /// Posição da caneta desde o início do texto.
    pub x: f32,
    pub y: f32,
    /// Primeiro caractere do texto que ele representa.
    pub char: u32,
    /// Cor própria (camada de um emoji); `None`: a do texto.
    pub color: Option<Color>,
    pub segs: Vec<OutlineSeg>,
}

/// Porta usada pelo layout para medir texto (em px CSS).
pub trait TextMeasurer {
    fn advance(&self, text: &str, font: &FontSpec) -> f32;
    fn line_metrics(&self, font: &FontSpec) -> LineMetrics;
    /// Altura-x da fonte primária em px (unidade `ex`). Sem a métrica da
    /// fonte (`OS/2.sxHeight`), metade do tamanho, como a reserva do CSS.
    fn x_height(&self, font: &FontSpec) -> f32 {
        font.size * 0.5
    }
    /// Altura das maiúsculas em px (unidade `cap`, `OS/2.sCapHeight`).
    fn cap_height(&self, font: &FontSpec) -> f32 {
        font.size * 0.7
    }
    /// Contornos dos glifos de `text` (texto dentro de SVG). Vazio: a fonte
    /// não os tem ou o adaptador não os oferece.
    fn outlines(&self, _text: &str, _font: &FontSpec) -> Vec<GlyphOutline> {
        Vec::new()
    }
    /// Largura do "x" e a do maior desenho da fonte primária, em px: delas
    /// sai o tamanho dos campos de texto (`size`, `cols`).
    fn char_widths(&self, font: &FontSpec) -> (f32, f32) {
        let w = self.advance("x", font);
        (w, w)
    }
}

impl<T: TextMeasurer + ?Sized> TextMeasurer for std::rc::Rc<T> {
    fn advance(&self, text: &str, font: &FontSpec) -> f32 {
        (**self).advance(text, font)
    }
    fn line_metrics(&self, font: &FontSpec) -> LineMetrics {
        (**self).line_metrics(font)
    }
    fn x_height(&self, font: &FontSpec) -> f32 {
        (**self).x_height(font)
    }
    fn cap_height(&self, font: &FontSpec) -> f32 {
        (**self).cap_height(font)
    }
    fn char_widths(&self, font: &FontSpec) -> (f32, f32) {
        (**self).char_widths(font)
    }
    fn outlines(&self, text: &str, font: &FontSpec) -> Vec<GlyphOutline> {
        (**self).outlines(text, font)
    }
}

/// Bitmap de cobertura (alpha) de um glifo já rasterizado.
/// Quando `rgba` não está vazio, o glifo é colorido (emoji `COLR`/`CPAL`,
/// pixels `0xAARRGGBB` com alfa pré-multiplicado; `0` usa a cor do texto).
#[derive(Clone, Debug, Default)]
pub struct GlyphBitmap {
    pub width: u32,
    pub height: u32,
    /// Deslocamento horizontal a partir da caneta.
    pub left: i32,
    /// Deslocamento vertical a partir da linha de base (negativo = acima).
    pub top: i32,
    pub coverage: Vec<u8>,
    pub rgba: Vec<u32>,
}

/// Porta usada pela pintura para obter glifos rasterizados (em px de dispositivo).
pub trait GlyphSource {
    /// Chama `f(caneta_x, glifo)` para cada glifo de `text`, já com avanço aplicado.
    fn for_each_glyph(&self, text: &str, font: &FontSpec, f: &mut dyn FnMut(f32, &GlyphBitmap));
    /// Como [`GlyphSource::for_each_glyph`], entregando também `dy` (deslocamento
    /// vertical do `GPOS`, positivo para baixo em px de dispositivo).
    fn for_each_glyph_xy(
        &self,
        text: &str,
        font: &FontSpec,
        f: &mut dyn FnMut(f32, f32, &GlyphBitmap),
    ) {
        self.for_each_glyph(text, font, &mut |x, g| f(x, 0.0, g));
    }
    /// Muda quando o mesmo pedido pode dar outros glifos (a fonte da página
    /// acabou de chegar): um desenho guardado com outra versão não vale.
    fn version(&self) -> u64 {
        0
    }
}

/// Um glifo de um trecho de texto já moldado, com a face e o id reais (para
/// quem desenha texto como texto, como o escritor de PDF).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RunGlyph {
    /// Face no registro do adaptador (ver [`GlyphRuns::face_program`]).
    pub face: u32,
    pub gid: u16,
    /// Posição da caneta desde a origem do texto, em px CSS (com
    /// `letter-spacing`).
    pub x: f32,
    /// Deslocamento vertical (`GPOS`), positivo para baixo, em px CSS.
    pub y: f32,
    /// Tamanho da fonte em px CSS (com `size-adjust`).
    pub size: f32,
    /// bit 0: negrito sintético; bit 1: itálico sintético.
    pub synth: u8,
    /// Glifo colorido (camadas `COLR`): não dá para desenhar só o contorno.
    pub color: bool,
    /// Caracteres do texto que o glifo representa (índices de `char`,
    /// `[início, fim)`; ligaduras cobrem mais de um, marcas podem não cobrir
    /// nenhum).
    pub chars: (u32, u32),
}

/// Programa de uma face: os bytes sfnt (TrueType ou OpenType/CFF) de uma
/// fonte avulsa, como foram lidos para desenhar (instância já gerada, se a
/// fonte é variável).
#[derive(Clone, Debug, PartialEq)]
pub struct FaceProgram {
    pub sfnt: Vec<u8>,
}

/// Porta usada por quem precisa dos glifos reais de um texto e das fontes
/// que os desenham (o escritor de PDF incorpora as fontes como subconjunto).
pub trait GlyphRuns {
    /// Glifos de `text` (com os espaços) na mesma moldagem do desenho.
    fn glyph_run(&self, text: &str, font: &FontSpec) -> Vec<RunGlyph>;
    /// Bytes da face `face`, se ainda estiver carregada.
    fn face_program(&self, face: u32) -> Option<FaceProgram>;
}

/// Imagem decodificada: pixels 0xAARRGGBB com alfa pré-multiplicado.
#[derive(Clone, Debug, Default)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub px: Vec<u32>,
}

impl PartialEq for Image {
    fn eq(&self, o: &Image) -> bool {
        // Quase sempre é a mesma imagem atrás de um `Arc`: não vale comparar
        // milhões de pixels com eles mesmos.
        std::ptr::eq(self, o) || (self.width, self.height) == (o.width, o.height) && self.px == o.px
    }
}

impl Image {
    /// Converte RGBA de 8 bits (não pré-multiplicado) para o formato interno.
    pub fn from_rgba8(width: u32, height: u32, rgba: &[u8]) -> Image {
        let px = rgba
            .chunks_exact(4)
            .map(|p| {
                let a = p[3] as u32;
                let pm = |c: u8| (c as u32 * a + 127) / 255;
                (a << 24) | (pm(p[0]) << 16) | (pm(p[1]) << 8) | pm(p[2])
            })
            .collect();
        Image { width, height, px }
    }

    /// O inverso de [`Image::from_rgba8`].
    pub fn to_rgba8(&self) -> Vec<u8> {
        let un = |c: u32, a: u32| match a {
            0 => 0,
            _ => ((c * 255 + a / 2) / a).min(255) as u8,
        };
        self.px
            .iter()
            .flat_map(|&p| {
                let a = p >> 24;
                let c = |s: u32| un((p >> s) & 0xff, a);
                [c(16), c(8), c(0), a as u8]
            })
            .collect()
    }

    pub fn bytes(&self) -> usize {
        self.px.len() * 4
    }

    /// Reduz para caber em `max_w` × `max_h` (média de área, sem serrilhado).
    /// Devolve a própria imagem se já couber.
    pub fn downscale(self, max_w: u32, max_h: u32) -> Image {
        let (w, h) = (self.width, self.height);
        if w <= max_w && h <= max_h || w == 0 || h == 0 {
            return self;
        }
        let k = (max_w as f32 / w as f32).min(max_h as f32 / h as f32);
        let nw = ((w as f32 * k).round() as u32).max(1);
        let nh = ((h as f32 * k).round() as u32).max(1);
        let mut px = Vec::with_capacity((nw * nh) as usize);
        for y in 0..nh {
            let y0 = y * h / nh;
            let y1 = ((y + 1) * h / nh).max(y0 + 1);
            for x in 0..nw {
                let x0 = x * w / nw;
                let x1 = ((x + 1) * w / nw).max(x0 + 1);
                let mut acc = [0u32; 4];
                for sy in y0..y1 {
                    for &p in &self.px[(sy * w + x0) as usize..(sy * w + x1) as usize] {
                        acc[0] += p >> 24;
                        acc[1] += (p >> 16) & 0xff;
                        acc[2] += (p >> 8) & 0xff;
                        acc[3] += p & 0xff;
                    }
                }
                let n = (y1 - y0) * (x1 - x0);
                let c = |v: u32| (v + n / 2) / n;
                px.push((c(acc[0]) << 24) | (c(acc[1]) << 16) | (c(acc[2]) << 8) | c(acc[3]));
            }
        }
        Image {
            width: nw,
            height: nh,
            px,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum GradientKind {
    /// Ângulo CSS em graus (0 = para cima, 90 = para a direita).
    Linear { angle: f32 },
    /// Centro e raios em px, relativos ao canto do retângulo pintado.
    Radial { cx: f32, cy: f32, rx: f32, ry: f32 },
    /// Degradê cônico: centro em px e ângulo inicial em graus (0 = topo, sentido horário).
    Conic { cx: f32, cy: f32, from_deg: f32 },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Gradient {
    pub kind: GradientKind,
    /// Paradas com posição 0..1, em ordem crescente. Com `repeating` podem
    /// ficar em qualquer lugar: o trecho entre elas se repete nos dois lados.
    pub stops: Vec<(Color, f32)>,
    pub repeating: bool,
}

impl Gradient {
    /// Primeira parada e comprimento do trecho das paradas.
    pub fn period(&self) -> (f32, f32) {
        let first = self.stops.first().map_or(0.0, |s| s.1);
        let last = self.stops.last().map_or(0.0, |s| s.1);
        (first, last - first)
    }

    /// Cor no ponto `t` (0..1) da linha do degradê.
    pub fn at(&self, t: f32) -> Color {
        let s = &self.stops;
        let Some(first) = s.first() else {
            return Color::TRANSPARENT;
        };
        if t <= first.1 {
            return first.0;
        }
        for w in s.windows(2) {
            let ((c0, p0), (c1, p1)) = (w[0], w[1]);
            if t <= p1 {
                let k = if p1 > p0 { (t - p0) / (p1 - p0) } else { 1.0 };
                // Interpolação pré-multiplicada (evita halos escuros com transparente).
                let (a0, a1) = (c0.a as f32, c1.a as f32);
                let a = a0 + (a1 - a0) * k;
                let ch = |x0: u8, x1: u8| {
                    if a <= 0.0 {
                        0
                    } else {
                        ((x0 as f32 * a0 * (1.0 - k) + x1 as f32 * a1 * k) / a).round() as u8
                    }
                };
                return Color::rgba(
                    ch(c0.r, c1.r),
                    ch(c0.g, c1.g),
                    ch(c0.b, c1.b),
                    a.round() as u8,
                );
            }
        }
        s[s.len() - 1].0
    }
}

/// Um degradê ou uma imagem repetidos numa grade (fundo em ladrilhos).
#[derive(Clone, Debug, PartialEq)]
pub struct Tiles {
    /// O ladrilho do canto, um [`DisplayItem::Gradient`] ou
    /// [`DisplayItem::Image`]. O `clip` e os `radii` dele valem para todos.
    pub first: DisplayItem,
    /// Quantas colunas e linhas.
    pub count: (u32, u32),
}

impl Tiles {
    /// O ladrilho da coluna `i` e da linha `j`.
    pub fn tile(&self, i: i32, j: i32) -> DisplayItem {
        let mut d = self.first.clone();
        if let DisplayItem::Gradient { rect, .. } | DisplayItem::Image { rect, .. } = &mut d {
            *rect = rect.translate(i as f32 * rect.w, j as f32 * rect.h);
        }
        d
    }

    /// A grade inteira e a parte que aparece dela.
    pub fn area(&self) -> (Rect, Rect) {
        let (DisplayItem::Gradient { rect: r, clip, .. }
        | DisplayItem::Image { rect: r, clip, .. }) = &self.first
        else {
            return Default::default();
        };
        let (nx, ny) = (self.count.0 as f32, self.count.1 as f32);
        (Rect::new(r.x, r.y, r.w * nx, r.h * ny), *clip)
    }
}

/// Um comando de desenho. Coordenadas em px CSS, relativas ao documento.
#[derive(Clone, Debug, PartialEq)]
pub enum DisplayItem {
    Rect {
        rect: Rect,
        color: Color,
    },
    /// Retângulo de cantos arredondados (`radii` já cabem na caixa).
    RoundRect {
        rect: Rect,
        radii: Radii,
        color: Color,
    },
    /// Larguras e cores na ordem topo, direita, base, esquerda. Com `radii`
    /// não nulos, o anel entre `rect` (cantos `radii`) e o retângulo recuado
    /// pelas larguras; nos cantos a troca de cor é na diagonal.
    Border {
        rect: Rect,
        widths: [f32; 4],
        colors: [Color; 4],
        radii: Radii,
        lines: [Line; 4],
    },
    Text {
        x: f32,
        baseline: f32,
        text: Box<str>,
        font: FontSpec,
        color: Color,
    },
    /// `rect` é a geometria do degradê (a caixa, ou um ladrilho de
    /// `background-size`); `clip` é a parte visível, com cantos `radii`.
    Gradient {
        rect: Rect,
        clip: Rect,
        radii: Radii,
        gradient: std::sync::Arc<Gradient>,
        alpha: f32,
    },
    /// `rect` é onde a imagem inteira cairia (pode passar da caixa, como em
    /// `object-fit: cover`); `clip` é a parte visível, com cantos `radii`.
    Image {
        rect: Rect,
        clip: Rect,
        radii: Radii,
        image: std::sync::Arc<Image>,
        alpha: f32,
    },
    /// Borda arredondada de largura e cor iguais nos quatro lados (o caso
    /// comum; lados diferentes vão em [`DisplayItem::Border`] com `radii`).
    RoundBorder {
        rect: Rect,
        radii: Radii,
        width: f32,
        color: Color,
    },
    /// Muda o recorte dos itens seguintes (`overflow: hidden`). `None` = sem recorte.
    Clip(Option<Rect>),
    /// Sombra de caixa. `rect`/`radii` são a border box (sombra externa) ou
    /// a padding box (sombra `inset`) do elemento.
    BoxShadow {
        rect: Rect,
        radii: Radii,
        shadow: Shadow,
    },
    /// Caixa de um `<iframe>` vivo (outro processo): a página pinta um
    /// buraco e quem compõe a janela põe ali o quadro `id` (o nó do
    /// elemento). `opaque`: o documento de dentro tem fundo opaco, então o
    /// que está atrás dele não aparece; senão a página segue pintada ali e o
    /// quadro vai por cima.
    Frame {
        rect: Rect,
        radii: Radii,
        id: u32,
        opaque: bool,
        alpha: f32,
    },
    /// Abre um grupo: os itens até o `PopLayer` correspondente são
    /// desenhados à parte e compostos conforme a [`Layer`]. Dentro do grupo
    /// o recorte começa vazio.
    PushLayer(Box<Layer>),
    PopLayer,
    /// Muitos ladrilhos iguais num item só: um padrão de poucos pixels cobre
    /// a página com dezenas de milhares.
    Tiles(Box<Tiles>),
}

impl DisplayItem {
    /// O degradê ou a imagem do item: ele mesmo ou o ladrilho que se repete.
    pub fn picture(&self) -> &DisplayItem {
        match self {
            DisplayItem::Tiles(t) => &t.first,
            d => d,
        }
    }

    pub fn picture_mut(&mut self) -> &mut DisplayItem {
        match self {
            DisplayItem::Tiles(t) => &mut t.first,
            d => d,
        }
    }

    pub fn translate(&mut self, dx: f32, dy: f32) {
        match self {
            DisplayItem::Rect { rect, .. }
            | DisplayItem::RoundRect { rect, .. }
            | DisplayItem::RoundBorder { rect, .. }
            | DisplayItem::BoxShadow { rect, .. }
            | DisplayItem::Frame { rect, .. }
            | DisplayItem::Border { rect, .. } => *rect = rect.translate(dx, dy),
            DisplayItem::PushLayer(l) => l.translate(dx, dy),
            DisplayItem::PopLayer => {}
            DisplayItem::Tiles(t) => t.first.translate(dx, dy),
            DisplayItem::Image { rect, clip, .. } | DisplayItem::Gradient { rect, clip, .. } => {
                *rect = rect.translate(dx, dy);
                *clip = clip.translate(dx, dy);
            }
            DisplayItem::Text { x, baseline, .. } => {
                *x += dx;
                *baseline += dy;
            }
            DisplayItem::Clip(Some(r)) => *r = r.translate(dx, dy),
            DisplayItem::Clip(None) => {}
        }
    }

    /// Aplica `opacity` (multiplica o alfa).
    pub fn fade(&mut self, k: f32) {
        if k >= 1.0 {
            return;
        }
        match self {
            DisplayItem::Rect { color, .. }
            | DisplayItem::RoundRect { color, .. }
            | DisplayItem::RoundBorder { color, .. }
            | DisplayItem::Text { color, .. } => *color = color.fade(k),
            DisplayItem::Border { colors, .. } => *colors = colors.map(|c| c.fade(k)),
            DisplayItem::Gradient { alpha, .. }
            | DisplayItem::Image { alpha, .. }
            | DisplayItem::Frame { alpha, .. } => *alpha *= k,
            DisplayItem::BoxShadow { shadow, .. } => shadow.color = shadow.color.fade(k),
            DisplayItem::PushLayer(l) => l.opacity *= k,
            DisplayItem::Tiles(t) => t.first.fade(k),
            DisplayItem::Clip(_) | DisplayItem::PopLayer => {}
        }
    }

    /// Área aproximada que o item pode pintar (para descarte e para medir
    /// camadas). Texto usa uma estimativa larga (1em por caractere).
    pub fn bounds(&self) -> Rect {
        match self {
            DisplayItem::Rect { rect, .. }
            | DisplayItem::RoundRect { rect, .. }
            | DisplayItem::RoundBorder { rect, .. }
            | DisplayItem::Frame { rect, .. }
            | DisplayItem::Border { rect, .. } => *rect,
            DisplayItem::Image { rect, clip, .. } | DisplayItem::Gradient { rect, clip, .. } => {
                rect.intersect(clip)
            }
            DisplayItem::Text {
                x,
                baseline,
                text,
                font,
                ..
            } => {
                let n = text.chars().count() as f32;
                Rect::new(
                    x - font.size * 0.25,
                    baseline - font.size * 1.2,
                    (n + 0.5) * font.size,
                    font.size * 1.7,
                )
            }
            DisplayItem::BoxShadow { rect, shadow, .. } => {
                if shadow.inset {
                    *rect
                } else {
                    rect.outset(shadow.reach())
                }
            }
            DisplayItem::PushLayer(l) => l.outer_bounds(),
            DisplayItem::Tiles(t) => {
                let (all, clip) = t.area();
                all.intersect(&clip)
            }
            DisplayItem::Clip(_) | DisplayItem::PopLayer => Rect::new(-1e9, -1e9, 2e9, 2e9),
        }
    }

    /// Faixa vertical aproximada ocupada pelo item (para descarte fora da tela).
    pub fn y_range(&self) -> (f32, f32) {
        match self {
            DisplayItem::Text { baseline, font, .. } => {
                (baseline - font.size * 1.2, baseline + font.size * 0.5)
            }
            DisplayItem::Clip(_) | DisplayItem::PopLayer => (f32::NEG_INFINITY, f32::INFINITY),
            other => {
                let b = other.bounds();
                (b.y, b.bottom())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_contains_and_translate() {
        let r = Rect::new(10.0, 10.0, 5.0, 5.0);
        assert!(r.contains(10.0, 14.9));
        assert!(!r.contains(15.0, 10.0));
        assert_eq!(r.translate(1.0, 2.0), Rect::new(11.0, 12.0, 5.0, 5.0));
    }

    fn close(a: (f32, f32), b: (f32, f32)) -> bool {
        (a.0 - b.0).abs() < 1e-4 && (a.1 - b.1).abs() < 1e-4
    }

    #[test]
    fn affine_compose_and_invert() {
        // translate(10, 0) rotate(90deg): gira primeiro, depois desloca.
        let m = Affine::translate(10.0, 0.0).then(&Affine::rotate(90.0));
        assert!(close(m.apply(1.0, 0.0), (10.0, 1.0)));
        let inv = m.invert().unwrap();
        assert!(close(inv.apply(10.0, 1.0), (1.0, 0.0)));
        assert!(Affine::scale(0.0, 1.0).invert().is_none());
        // Origem: rotação de 180° em torno de (5, 5) leva (0, 0) a (10, 10).
        let o = Affine::translate(5.0, 5.0)
            .then(&Affine::rotate(180.0))
            .then(&Affine::translate(-5.0, -5.0));
        assert!(close(o.apply(0.0, 0.0), (10.0, 10.0)));
        assert!(close(o.apply(5.0, 5.0), (5.0, 5.0)));
        // Deslocar o conteúdo e o resultado mantém o centro fixo deslocado.
        let s = o.shifted(3.0, 4.0);
        assert!(close(s.apply(8.0, 9.0), (8.0, 9.0)));
        assert!(Affine::translate(3.0, 1.0).is_translation());
        assert!(!Affine::skew(10.0, 0.0).is_translation());
        let b = Affine::rotate(90.0).map_rect(&Rect::new(0.0, 0.0, 10.0, 20.0));
        assert!((b.w - 20.0).abs() < 1e-4 && (b.h - 10.0).abs() < 1e-4);
    }

    #[test]
    fn layer_bounds_and_translate() {
        let mut l = Layer::new(Rect::new(0.0, 0.0, 10.0, 10.0));
        l.filters.push(Filter::Blur(2.0));
        assert_eq!(l.outer_bounds(), Rect::new(-6.0, -6.0, 22.0, 22.0));
        l.transform = Some(Affine::scale(2.0, 2.0));
        l.translate(5.0, 0.0);
        let mut item = DisplayItem::PushLayer(Box::new(l));
        item.fade(0.5);
        let DisplayItem::PushLayer(l) = item else {
            unreachable!()
        };
        assert_eq!(l.opacity, 0.5);
        // Ponto (5, 0) do conteúdo deslocado vai para onde (0, 0) ia, + 5.
        assert!(close(l.transform.unwrap().apply(5.0, 0.0), (5.0, 0.0)));
    }

    #[test]
    fn radii_fit_and_shrink() {
        // `rounded-full` (raio enorme) vira pílula: metade do lado menor.
        let r = Radii::uniform(1e6).fit(100.0, 40.0);
        assert_eq!(r.as_uniform(), Some(20.0));
        // Regra de sobreposição: 60 + 60 no topo de 100 → tudo × 100/120.
        let mut r = Radii::ZERO;
        r.x[0] = 60.0;
        r.x[1] = 60.0;
        r.y[0] = 10.0;
        r.y[1] = 10.0;
        let f = r.fit(100.0, 100.0);
        assert!((f.x[0] - 50.0).abs() < 1e-4 && (f.y[0] - 100.0 / 12.0).abs() < 1e-4);
        assert_eq!(f.x[2], 0.0);
        assert!(f.as_uniform().is_none());
        // Curva interna: recua pela borda de cada lado.
        let s = Radii::uniform(8.0).shrink([2.0, 0.0, 0.0, 5.0]);
        assert_eq!((s.x[0], s.y[0], s.x[1], s.y[2]), (3.0, 6.0, 8.0, 8.0));
        assert!(Radii::ZERO.grow(4.0).is_zero(), "canto reto continua reto");
        assert_eq!(Blend::from_keyword("color-dodge"), Some(Blend::ColorDodge));
        let mut l = Layer::new(Rect::default());
        assert!(l.is_plain());
        l.blend = Blend::Multiply;
        assert!(!l.is_plain());
        // `rounded-full` (3.4e38px) vira pílula, sem estourar a soma.
        let pill = Radii::uniform(3.402_82e38).fit(120.0, 40.0);
        let r = pill.as_uniform().expect("uniforme");
        assert!((r - 20.0).abs() < 1e-3, "{r}");
    }

    #[test]
    fn font_face_index() {
        assert_eq!(FontSpec::new(16.0).face(), 0);
        assert_eq!(FontSpec::new(16.0).bold().face(), 1);
        let mut m = FontSpec::new(16.0);
        m.mono = true;
        assert_eq!(m.face(), 4);
    }
}
