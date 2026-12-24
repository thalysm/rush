//! CSS do Rush: tokenizador, parser de folhas de estilo, seletores, valores,
//! media queries e cores. Só sintaxe; a semântica (cascata) fica em `rush-style`.

mod color;
mod selector;
mod text;
mod tokenizer;

use std::sync::Arc;

pub use text::{absolute_urls, imports, with_media, Import};

pub use color::{named_color, parse_color, parse_hex, set_dark};
pub use selector::{
    parse_selector, parse_selector_list, AttrOp, AttrSelector, Combinator, Compound, Nth, Pseudo,
    PseudoElement, Selector,
};
pub use tokenizer::{tokenize, Token};

/// Valor de componente já sem espaços, com funções agrupadas.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Ident(Box<str>),
    Str(Box<str>),
    Hash(Box<str>),
    Url(Box<str>),
    Number(f32),
    Percent(f32),
    Dim(f32, Box<str>),
    Func(Box<str>, Vec<Value>),
    Comma,
    Slash,
    Delim(char),
}

impl Value {
    pub fn ident(&self) -> Option<&str> {
        match self {
            Value::Ident(s) => Some(s),
            _ => None,
        }
    }

    pub fn is_ident(&self, s: &str) -> bool {
        self.ident().is_some_and(|i| i.eq_ignore_ascii_case(s))
    }
}

fn num_css(n: f32) -> String {
    if n.fract() == 0.0 && n.abs() < 1e9 {
        format!("{}", n as i64)
    } else {
        let s = format!("{n:.4}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// Texto CSS de um valor já analisado (para as ferramentas de
/// desenvolvedor; não precisa ser idêntico ao da folha original).
pub fn values_to_css(vals: &[Value]) -> String {
    let mut out = String::new();
    for (i, v) in vals.iter().enumerate() {
        let sep = i > 0
            && !matches!(v, Value::Comma)
            && !(i == 1 && matches!(vals[0], Value::Delim('-') | Value::Delim('+')))
            && !(matches!(v, Value::Delim(_))
                && !matches!(v, Value::Delim('-') | Value::Delim('+')));
        if sep {
            out.push(' ');
        }
        match v {
            Value::Ident(s) => out.push_str(s),
            Value::Str(s) => {
                out.push('"');
                out.push_str(&s.replace('\\', "\\\\").replace('"', "\\\""));
                out.push('"');
            }
            Value::Hash(s) => {
                out.push('#');
                out.push_str(s);
            }
            Value::Url(s) => {
                out.push_str("url(\"");
                out.push_str(s);
                out.push_str("\")");
            }
            Value::Number(n) => out.push_str(&num_css(*n)),
            Value::Percent(n) => {
                out.push_str(&num_css(*n));
                out.push('%');
            }
            Value::Dim(n, u) => {
                out.push_str(&num_css(*n));
                out.push_str(u);
            }
            Value::Func(name, args) => {
                out.push_str(name);
                out.push('(');
                out.push_str(&values_to_css(args));
                out.push(')');
            }
            Value::Comma => out.push(','),
            Value::Slash => out.push('/'),
            Value::Delim(c) => out.push(*c),
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct Declaration {
    /// Em minúsculas, exceto propriedades personalizadas (`--x`), que diferenciam caixa.
    pub name: Box<str>,
    pub value: Vec<Value>,
    pub important: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MediaCmp {
    Eq,
    Min,
    Max,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MediaFeature {
    pub name: Box<str>,
    pub cmp: MediaCmp,
    pub value: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct MediaQuery {
    pub not: bool,
    pub media_type: Option<Box<str>>,
    pub features: Vec<MediaFeature>,
}

/// Condição de mídia de uma regra: *todas* as listas precisam casar
/// (várias listas surgem de `@media` aninhados).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Media {
    pub lists: Vec<Vec<MediaQuery>>,
}

/// Ambiente avaliado pelas media queries.
#[derive(Clone, Copy, Debug)]
pub struct MediaEnv {
    pub width: f32,
    pub height: f32,
    pub dark: bool,
}

impl Media {
    pub fn matches(&self, env: &MediaEnv) -> bool {
        self.lists
            .iter()
            .all(|list| list.is_empty() || list.iter().any(|q| q.matches(env)))
    }
}

fn px_of(v: &Value) -> Option<f32> {
    match v {
        Value::Dim(n, u) => Some(match &**u {
            "px" => *n,
            "em" | "rem" => n * 16.0,
            "pt" => n * 4.0 / 3.0,
            "cm" => n * 96.0 / 2.54,
            "mm" => n * 96.0 / 25.4,
            "in" => n * 96.0,
            _ => return None,
        }),
        Value::Number(n) => Some(*n),
        _ => None,
    }
}

impl MediaQuery {
    pub fn matches(&self, env: &MediaEnv) -> bool {
        let print = print_media();
        let type_ok = match self.media_type.as_deref() {
            None | Some("all") => true,
            Some("screen") => !print,
            Some("print") => print,
            _ => false,
        };
        let r = type_ok && self.features.iter().all(|f| f.matches(env));
        r != self.not
    }
}

impl MediaFeature {
    fn matches(&self, env: &MediaEnv) -> bool {
        let num = |dim: f32| -> bool {
            let Some(v) = self.value.as_ref().and_then(px_of) else {
                return false;
            };
            match self.cmp {
                MediaCmp::Min => dim >= v,
                MediaCmp::Max => dim <= v,
                MediaCmp::Eq => (dim - v).abs() < 0.5,
            }
        };
        let kw = |s: &str| self.value.as_ref().is_some_and(|v| v.is_ident(s));
        match &*self.name {
            "width" => num(env.width),
            "height" => num(env.height),
            "orientation" => kw(if env.height >= env.width {
                "portrait"
            } else {
                "landscape"
            }),
            "prefers-color-scheme" => kw(if env.dark { "dark" } else { "light" }),
            "prefers-reduced-motion" => {
                if prefers_reduced_motion() {
                    self.value.is_none() || kw("reduce")
                } else {
                    kw("no-preference")
                }
            }
            "prefers-contrast" => kw("no-preference"),
            "hover" | "any-hover" => {
                if device().is_some_and(|d| d.touch) {
                    kw("none")
                } else {
                    self.value.is_none() || kw("hover")
                }
            }
            "pointer" | "any-pointer" => {
                self.value.is_none()
                    || kw(if device().is_some_and(|d| d.touch) {
                        "coarse"
                    } else {
                        "fine"
                    })
            }
            "color" => true,
            "monochrome" | "grid" | "scripting" => {
                kw("none")
                    || self
                        .value
                        .as_ref()
                        .is_some_and(|v| *v == Value::Number(0.0))
            }
            // `devicePixelRatio` é 1 fora do modo responsivo, e as consultas
            // dizem o mesmo.
            "resolution" | "-webkit-device-pixel-ratio" => {
                let dpr = device().map_or(1.0, |d| d.dpr);
                let Some(v) = self.value.as_ref() else {
                    return true;
                };
                let v = match v {
                    Value::Number(n) => *n,
                    Value::Dim(n, u) => match &**u {
                        "dppx" | "x" => *n,
                        "dpi" => n / 96.0,
                        "dpcm" => n * 2.54 / 96.0,
                        _ => return false,
                    },
                    _ => return false,
                };
                match self.cmp {
                    MediaCmp::Min => dpr >= v - 0.005,
                    MediaCmp::Max => dpr <= v + 0.005,
                    MediaCmp::Eq => (dpr - v).abs() < 0.005,
                }
            }
            _ => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct StyleRule {
    pub selectors: Vec<Selector>,
    pub declarations: Vec<Declaration>,
    pub media: Option<Arc<Media>>,
    /// Posição da camada (`@layer`) na cascata: camadas declaradas depois
    /// ganham das anteriores, e [`UNLAYERED`] ganha de todas.
    pub layer: u32,
    /// Condições de `@container` em volta da regra (todas valem).
    pub container: Option<Arc<Vec<ContainerQuery>>>,
    /// `@scope` em volta da regra, de fora para dentro.
    pub scope: Option<Arc<Vec<ScopeRule>>>,
    /// Linha (contada de 1) da regra na folha, para as ferramentas de
    /// desenvolvedor; 0 quando desconhecida.
    pub line: u32,
}

/// `@scope (início) to (fim)`: a regra só vale para descendentes de um
/// elemento que casa `start` (ele incluso; a raiz do documento, se vazio),
/// menos o que está sob um descendente dele que casa `end`.
#[derive(Clone, Debug, PartialEq)]
pub struct ScopeRule {
    pub start: Vec<Selector>,
    pub end: Vec<Selector>,
}

/// Uma condição `@container [nome] (largura...)`: avaliada contra o
/// contêiner mais próximo (com esse nome, se houver) do elemento.
#[derive(Clone, Debug, PartialEq)]
pub struct ContainerQuery {
    pub name: Option<Box<str>>,
    /// Consultas como as de mídia (`width`, `height`, `inline-size`,
    /// `block-size`, `orientation`, `aspect-ratio`), com `width`/`height`
    /// sendo as do contêiner.
    pub queries: Vec<MediaQuery>,
}

impl ContainerQuery {
    /// A condição vale para um contêiner de `w`×`h` px?
    pub fn matches(&self, w: f32, h: f32) -> bool {
        let env = MediaEnv {
            width: w,
            height: h,
            dark: false,
        };
        self.queries.is_empty() || self.queries.iter().any(|q| q.matches(&env))
    }
}

/// `@property --nome { syntax; inherits; initial-value }`.
#[derive(Clone, Debug, PartialEq)]
pub struct PropertyRule {
    pub name: Box<str>,
    pub inherits: bool,
    /// `initial-value` (sem ele, o valor inicial é "garantidamente inválido").
    pub initial: Option<Vec<Value>>,
}

/// Regras fora de qualquer `@layer`.
pub const UNLAYERED: u32 = u32::MAX;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stylesheet {
    /// Repartidas entre as cópias da folha: quem guarda uma sabe, pelo
    /// endereço, se as regras ainda são as mesmas.
    pub rules: Arc<Vec<StyleRule>>,
    /// Regras `@font-face`, na ordem da folha.
    pub font_faces: Vec<FontFace>,
    /// Regras `@keyframes` (com ou sem prefixo), na ordem da folha.
    pub keyframes: Vec<Keyframes>,
    /// Propriedades personalizadas registradas (`@property`).
    pub properties: Vec<PropertyRule>,
    /// Regras `@page`, na ordem da folha.
    pub pages: Vec<PageRule>,
    /// Nomes completos das camadas (`a.b`), na ordem em que apareceram:
    /// `StyleRule::layer` é a posição aqui mais um (ver [`layer_ranks`]).
    pub layers: Vec<Box<str>>,
    /// De onde a folha veio (URL de um `<link>`); `None` para `<style>` e
    /// folhas criadas pelo JS. Só informativo (ferramentas de desenvolvedor).
    pub href: Option<Box<str>>,
    /// Folha do usuário (bloqueador de anúncios): na cascata vale como as
    /// do navegador, então o `!important` dela vence o da página.
    pub user: bool,
}

/// Precedência das camadas de um conjunto de folhas: para cada folha, a
/// posição global de cada camada dela (na ordem de [`Stylesheet::layers`]).
/// A mesma camada pode aparecer em várias folhas, e vale a primeira
/// declaração; dentro de uma camada, o que está solto ganha das subcamadas.
pub fn layer_ranks(sheets: &[Stylesheet]) -> Vec<Vec<u32>> {
    #[derive(Default)]
    struct Node<'a> {
        kids: Vec<(&'a str, Node<'a>)>,
        rank: u32,
    }
    impl<'a> Node<'a> {
        fn at(&mut self, path: &'a str) -> &mut Node<'a> {
            let mut cur = self;
            for part in path.split('.') {
                let i = match cur.kids.iter().position(|(n, _)| *n == part) {
                    Some(i) => i,
                    None => {
                        cur.kids.push((part, Node::default()));
                        cur.kids.len() - 1
                    }
                };
                cur = &mut cur.kids[i].1;
            }
            cur
        }
        fn number(&mut self, next: &mut u32) {
            for (_, k) in &mut self.kids {
                k.number(next);
            }
            *next += 1;
            self.rank = *next;
        }
    }
    // Camadas sem nome são só da folha em que estão.
    let named: Vec<Vec<String>> = sheets
        .iter()
        .enumerate()
        .map(|(i, s)| {
            s.layers
                .iter()
                .map(|n| n.replace('\0', &format!("\0{i} ")))
                .collect()
        })
        .collect();
    let mut root = Node::default();
    for n in named.iter().flatten() {
        root.at(n);
    }
    root.number(&mut 0);
    named
        .iter()
        .map(|l| l.iter().map(|n| root.at(n).rank).collect())
        .collect()
}

/// A posição global da camada `local` de uma folha, dado o resultado de
/// [`layer_ranks`] para ela.
pub fn global_layer(ranks: &[u32], local: u32) -> u32 {
    match local {
        UNLAYERED => UNLAYERED,
        l => (l as usize)
            .checked_sub(1)
            .and_then(|i| ranks.get(i))
            .copied()
            .unwrap_or(l),
    }
}

/// Um bloco de `@keyframes`: as posições (`0%, 82%`, `from`, `to`) já como
/// frações de 0 a 1 e as declarações (sem `!important`, que é ignorado).
#[derive(Clone, Debug, PartialEq)]
pub struct Keyframe {
    pub offsets: Vec<f32>,
    pub declarations: Vec<Declaration>,
}

/// Uma regra `@keyframes nome { ... }`.
#[derive(Clone, Debug, PartialEq)]
pub struct Keyframes {
    pub name: Box<str>,
    pub frames: Vec<Keyframe>,
    /// `@media` em volta da regra, se houver.
    pub media: Option<Arc<Media>>,
    /// Camada (`@layer`): entre regras de mesmo nome, vence a de camada
    /// maior e, empatando, a última.
    pub layer: u32,
}

/// Preferência do usuário por menos movimento (`prefers-reduced-motion`).
/// É do processo inteiro, como no sistema operacional; desligada por padrão.
static REDUCED_MOTION: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Liga ou desliga `prefers-reduced-motion: reduce` nas media queries.
pub fn set_prefers_reduced_motion(on: bool) {
    REDUCED_MOTION.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn prefers_reduced_motion() -> bool {
    REDUCED_MOTION.load(std::sync::atomic::Ordering::Relaxed)
}

/// Preferência do usuário por cores escuras (`prefers-color-scheme`), também
/// do processo inteiro; clara por padrão.
static DARK_SITES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_prefers_dark(on: bool) {
    DARK_SITES.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn prefers_dark() -> bool {
    DARK_SITES.load(std::sync::atomic::Ordering::Relaxed)
}

/// Tela que o modo responsivo das ferramentas de desenvolvedor imita.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Device {
    /// Px físicos por px CSS (`resolution`, `devicePixelRatio`).
    pub dpr: f32,
    /// Tela de toque: `pointer: coarse`, `hover: none` e eventos de toque.
    pub touch: bool,
}

thread_local! {
    static DEVICE: std::cell::Cell<Option<Device>> = const { std::cell::Cell::new(None) };
}

/// Tela imitada pela página desta thread (`None`: a tela de verdade).
pub fn device() -> Option<Device> {
    DEVICE.with(|d| d.get())
}

/// Troca a tela imitada; as media queries passam a valer para ela.
pub fn set_device(d: Option<Device>) {
    DEVICE.with(|c| c.set(d));
}

thread_local! {
    /// Mídia `print` em vigor nesta thread (cascata da impressão).
    static PRINT_MEDIA: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A thread está calculando estilos para a impressão (`@media print`)?
pub fn print_media() -> bool {
    PRINT_MEDIA.with(|p| p.get())
}

/// Enquanto o valor devolvido viver, as media queries desta thread avaliam
/// o tipo de mídia `print` (e não `screen`): a cascata e o layout da
/// impressão rodam dentro dele, sem mexer nas assinaturas de quem avalia
/// media queries.
pub fn print_media_scope() -> PrintMediaScope {
    let prev = PRINT_MEDIA.with(|p| p.replace(true));
    PrintMediaScope { prev }
}

/// Guarda de [`print_media_scope`]: volta ao tipo anterior ao sair.
pub struct PrintMediaScope {
    prev: bool,
}

impl Drop for PrintMediaScope {
    fn drop(&mut self) {
        PRINT_MEDIA.with(|p| p.set(self.prev));
    }
}

/// Lê o atributo `media` de `<link>`/`<style>` (lista de media queries).
/// Vazio ou só espaços: `None` (vale para tudo).
pub fn parse_media_attr(src: &str) -> Option<Media> {
    if src.trim().is_empty() {
        return None;
    }
    let tokens = tokenize(src);
    Some(Media {
        lists: vec![parse_media_list(&tokens)],
    })
}

/// Uma regra `@page` (CSS Paged Media 3): seletor (`:first`, `:left`,
/// `:right`, `:blank` ou nome) e declarações (`size`, `margin*`). As caixas
/// de margem (`@top-center`...) não são lidas.
#[derive(Clone, Debug, PartialEq)]
pub struct PageRule {
    /// Pseudo-classe da página, em minúsculas e sem `:` (`first`...), ou
    /// `None` para todas as páginas.
    pub pseudo: Option<Box<str>>,
    /// Nome da página (`@page capa { }`), se houver.
    pub name: Option<Box<str>>,
    pub declarations: Vec<Declaration>,
    pub media: Option<Arc<Media>>,
}

/// Uma origem de `src` em `@font-face`.
#[derive(Clone, Debug, PartialEq)]
pub enum FontSrc {
    /// `url(...)` com o `format(...)` opcional (em minúsculas, sem aspas).
    Url {
        url: Box<str>,
        format: Option<Box<str>>,
    },
    /// `local(...)`: fonte instalada no sistema, pelo nome.
    Local(Box<str>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FontDisplay {
    #[default]
    Auto,
    Block,
    Swap,
    Fallback,
    Optional,
}

/// Uma regra `@font-face` já interpretada.
#[derive(Clone, Debug, PartialEq)]
pub struct FontFace {
    /// Nome da família, como escrito (sem aspas).
    pub family: Box<str>,
    pub src: Vec<FontSrc>,
    /// Faixa de pesos; `None` = `auto` (a faixa da própria fonte).
    pub weight: Option<(u16, u16)>,
    /// `italic` ou `oblique`.
    pub italic: bool,
    /// Faixas `unicode-range` (inclusivas); vazia = todos os caracteres.
    pub unicode_range: Vec<(u32, u32)>,
    pub display: FontDisplay,
    /// `size-adjust` como fator (1.0 = 100%).
    pub size_adjust: Option<f32>,
    /// `ascent-override`, `descent-override` e `line-gap-override` como
    /// frações do em.
    pub ascent_override: Option<f32>,
    pub descent_override: Option<f32>,
    pub line_gap_override: Option<f32>,
    /// `@media` em volta da regra, se houver.
    pub media: Option<Arc<Media>>,
}

/// Parênteses e blocos um dentro do outro, no máximo. Quem lê CSS desce uma
/// chamada por nível: sem teto, uma folha torta derruba a página.
pub(crate) const MAX_PARENS: usize = 64;
const MAX_BLOCKS: usize = 128;

/// Mais parênteses abertos ao mesmo tempo do que se lê?
pub(crate) fn too_deep(t: &[Token]) -> bool {
    let mut depth = 0usize;
    t.iter().any(|x| {
        match x {
            Token::Function(_) | Token::LParen => depth += 1,
            Token::RParen => depth = depth.saturating_sub(1),
            _ => {}
        }
        depth > MAX_PARENS
    })
}

/// Converte tokens em valores, agrupando funções e descartando espaços.
/// Funções aninhadas demais: valor inválido (vazio).
pub fn values_from_tokens(t: &[Token]) -> Vec<Value> {
    if too_deep(t) {
        return Vec::new();
    }
    let mut i = 0;
    convert(t, &mut i, false)
}

fn convert(t: &[Token], i: &mut usize, in_func: bool) -> Vec<Value> {
    let mut out = Vec::new();
    while *i < t.len() {
        let tok = &t[*i];
        *i += 1;
        match tok {
            Token::Whitespace => {}
            Token::RParen if in_func => return out,
            Token::Function(name) => {
                let args = convert(t, i, true);
                out.push(Value::Func(name.clone(), args));
            }
            Token::LParen => {
                let args = convert(t, i, true);
                out.push(Value::Func("".into(), args));
            }
            Token::Ident(s) => out.push(Value::Ident(s.clone())),
            Token::Str(s) => out.push(Value::Str(s.clone())),
            Token::Hash(s) => out.push(Value::Hash(s.clone())),
            Token::Url(s) => out.push(Value::Url(s.clone())),
            Token::Number(n) => out.push(Value::Number(*n)),
            Token::Percentage(n) => out.push(Value::Percent(*n)),
            Token::Dimension(n, u) => out.push(Value::Dim(*n, u.clone())),
            Token::Comma => out.push(Value::Comma),
            Token::Delim('/') => out.push(Value::Slash),
            Token::Delim(c) => out.push(Value::Delim(*c)),
            // Nomes de linha do grid: `[conteudo-start]`.
            Token::LBracket => out.push(Value::Delim('[')),
            Token::RBracket => out.push(Value::Delim(']')),
            _ => {}
        }
    }
    out
}

pub fn parse_value(src: &str) -> Vec<Value> {
    values_from_tokens(&tokenize(src))
}

/// Analisa o conteúdo de um atributo `style="..."`.
pub fn parse_declarations(src: &str) -> Vec<Declaration> {
    let t = tokenize(src);
    items(&t)
        .into_iter()
        .filter_map(|it| match it {
            Item::Decl(d) => declaration(d),
            Item::Block { .. } => None,
        })
        .collect()
}

pub fn parse_stylesheet(src: &str) -> Stylesheet {
    let (tokens, lines) = tokenizer::tokenize_with_lines(src);
    let mut sheet = Stylesheet::default();
    let mut p = Parser {
        t: &tokens,
        lines: &lines,
        i: 0,
        layers: Vec::new(),
        anon_layers: 0,
        depth: 0,
        room: tokens.len().saturating_mul(8).max(1 << 20),
    };
    let ctx = Ctx {
        media: None,
        layer: UNLAYERED,
        layer_name: String::new(),
        container: None,
        scope: None,
    };
    p.rules(&mut sheet, &ctx, false);
    sheet.layers = p.layers.into_iter().map(Into::into).collect();
    sheet
}

/// Contexto herdado por regras dentro de `@media` / `@layer`.
#[derive(Clone)]
struct Ctx {
    media: Option<Arc<Media>>,
    layer: u32,
    layer_name: String,
    container: Option<Arc<Vec<ContainerQuery>>>,
    scope: Option<Arc<Vec<ScopeRule>>>,
}

struct Parser<'a> {
    t: &'a [Token],
    /// Linha (de 0) de cada token de `t`.
    lines: &'a [u32],
    i: usize,
    /// Nomes de camada na ordem em que apareceram pela primeira vez.
    layers: Vec<String>,
    anon_layers: u32,
    /// Blocos abertos em volta do que se lê ([`MAX_BLOCKS`]).
    depth: usize,
    /// Tokens que os seletores aninhados ainda podem gerar: cada nível
    /// multiplica a lista do pai (`.a, .b { .a, .b { ...`).
    room: usize,
}

/// Item de um bloco: declaração (`a: b`) ou bloco aninhado (`x { ... }`).
enum Item<'a> {
    Decl(&'a [Token]),
    Block {
        prelude: &'a [Token],
        body: &'a [Token],
    },
}

/// Separa o conteúdo de um bloco em declarações e blocos aninhados.
fn items(t: &[Token]) -> Vec<Item<'_>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < t.len() {
        while i < t.len() && matches!(t[i], Token::Whitespace | Token::Semicolon) {
            i += 1;
        }
        if i >= t.len() {
            break;
        }
        let start = i;
        let mut depth = 0i32;
        let mut open: Option<usize> = None;
        while i < t.len() {
            match t[i] {
                Token::LBrace => {
                    if depth == 0 && open.is_none() {
                        open = Some(i);
                    }
                    depth += 1;
                }
                Token::RBrace => {
                    depth -= 1;
                    if depth <= 0 && open.is_some() {
                        break;
                    }
                }
                Token::Semicolon if depth == 0 && open.is_none() => break,
                _ => {}
            }
            i += 1;
        }
        match open {
            Some(o) => {
                let end = i.min(t.len());
                out.push(Item::Block {
                    prelude: &t[start..o],
                    body: &t[o + 1..end],
                });
                i = end + 1;
            }
            None => out.push(Item::Decl(&t[start..i.min(t.len())])),
        }
    }
    out
}

fn trim_ws(mut t: &[Token]) -> &[Token] {
    while t.first() == Some(&Token::Whitespace) {
        t = &t[1..];
    }
    while t.last() == Some(&Token::Whitespace) {
        t = &t[..t.len() - 1];
    }
    t
}

/// Divide uma lista de seletores nas vírgulas de nível 0.
fn split_commas(t: &[Token]) -> Vec<Vec<Token>> {
    let mut out = Vec::new();
    let mut cur = Vec::new();
    let mut depth = 0i32;
    for tok in t {
        match tok {
            Token::Function(_) | Token::LParen | Token::LBracket => depth += 1,
            Token::RParen | Token::RBracket => depth -= 1,
            Token::Comma if depth == 0 => {
                out.push(trim_ws(&cur).to_vec());
                cur.clear();
                continue;
            }
            _ => {}
        }
        cur.push(tok.clone());
    }
    out.push(trim_ws(&cur).to_vec());
    out.retain(|s| !s.is_empty());
    out
}

/// Dentro de `@scope`, `&` e o combinador inicial (`> p`) partem da raiz do
/// escopo.
fn scope_relative(sel: &mut Vec<Token>) {
    let scope = [Token::Colon, Token::Ident("scope".into())];
    if matches!(sel.first(), Some(Token::Delim('>' | '+' | '~'))) {
        sel.splice(0..0, scope.clone());
    }
    while let Some(i) = sel.iter().position(|t| *t == Token::Delim('&')) {
        sel.splice(i..=i, scope.clone());
    }
}

/// Seletor aninhado relativo ao pai (CSS Nesting): `&` vira o seletor do pai;
/// sem `&`, o aninhado é descendente (ou usa o combinador inicial).
fn nest(parent: &[Token], child: &[Token]) -> Vec<Token> {
    let mut child = trim_ws(child);
    // `:where(& > x)` / `:is(& x)` cobrindo o seletor inteiro: desembrulha,
    // pois `:is()` aqui só aceita seletores compostos.
    if let (Some(Token::Colon), Some(Token::Function(f)), Some(Token::RParen)) =
        (child.first(), child.get(1), child.last())
    {
        if matches!(&**f, "where" | "is") && closes_at_end(&child[1..]) {
            child = trim_ws(&child[2..child.len() - 1]);
        }
    }
    if child.contains(&Token::Delim('&')) {
        let mut out = Vec::new();
        for tok in child {
            if *tok == Token::Delim('&') {
                out.extend_from_slice(parent);
            } else {
                out.push(tok.clone());
            }
        }
        out
    } else {
        let mut out = parent.to_vec();
        if !matches!(child.first(), Some(Token::Delim('>' | '+' | '~'))) {
            out.push(Token::Whitespace);
        }
        out.extend_from_slice(child);
        out
    }
}

/// O parêntese que abre em `t[0]` fecha só no último token?
fn closes_at_end(t: &[Token]) -> bool {
    let mut depth = 0i32;
    for (i, tok) in t.iter().enumerate() {
        match tok {
            Token::Function(_) | Token::LParen => depth += 1,
            Token::RParen => {
                depth -= 1;
                if depth == 0 {
                    return i == t.len() - 1;
                }
            }
            _ => {}
        }
    }
    false
}

impl<'a> Parser<'a> {
    /// Avança até `{` ou `;` no nível 0, devolvendo os tokens do prelúdio.
    fn prelude(&mut self) -> (&[Token], Option<Token>) {
        let start = self.i;
        let mut depth = 0i32;
        while self.i < self.t.len() {
            match &self.t[self.i] {
                Token::Function(_) | Token::LParen | Token::LBracket => depth += 1,
                Token::RParen | Token::RBracket => depth -= 1,
                t @ (Token::LBrace | Token::Semicolon) if depth <= 0 => {
                    let end = self.i;
                    self.i += 1;
                    return (&self.t[start..end], Some(t.clone()));
                }
                Token::RBrace if depth <= 0 => {
                    // Fim inesperado do bloco pai: não consome.
                    return (&self.t[start..self.i], None);
                }
                _ => {}
            }
            self.i += 1;
        }
        (&self.t[start..], None)
    }

    /// Consome um bloco cujo `{` já foi lido; devolve os tokens internos.
    fn block(&mut self) -> &'a [Token] {
        let t: &'a [Token] = self.t;
        let start = self.i;
        let mut depth = 1;
        while self.i < self.t.len() {
            match self.t[self.i] {
                Token::LBrace => depth += 1,
                Token::RBrace => {
                    depth -= 1;
                    if depth == 0 {
                        let end = self.i;
                        self.i += 1;
                        return &t[start..end];
                    }
                }
                _ => {}
            }
            self.i += 1;
        }
        &t[start..]
    }

    /// Posição de uma camada pelo nome completo (`a.b`), criando se preciso.
    fn layer_rank(&mut self, full: &str) -> u32 {
        if let Some(i) = self.layers.iter().position(|l| l == full) {
            return i as u32 + 1;
        }
        self.layers.push(full.to_string());
        self.layers.len() as u32
    }

    fn layer_names(prelude: &[Token]) -> Vec<String> {
        split_commas(prelude)
            .into_iter()
            .map(|t| {
                t.iter()
                    .filter_map(|x| match x {
                        Token::Ident(s) => Some(s.to_string()),
                        Token::Delim('.') => Some(".".into()),
                        _ => None,
                    })
                    .collect::<String>()
            })
            .filter(|n| !n.is_empty())
            .collect()
    }

    fn child_layer(&mut self, ctx: &Ctx, prelude: &[Token]) -> Ctx {
        let name = Self::layer_names(prelude)
            .into_iter()
            .next()
            .unwrap_or_else(|| {
                self.anon_layers += 1;
                format!("\u{0}anon{}", self.anon_layers)
            });
        let full = if ctx.layer_name.is_empty() {
            name
        } else {
            format!("{}.{name}", ctx.layer_name)
        };
        Ctx {
            media: ctx.media.clone(),
            layer: self.layer_rank(&full),
            layer_name: full,
            container: ctx.container.clone(),
            scope: ctx.scope.clone(),
        }
    }

    /// Contexto com mais um `@scope (início) to (fim)`.
    fn with_scope(ctx: &Ctx, prelude: &[Token]) -> Ctx {
        let mut lists: [Vec<Selector>; 2] = Default::default();
        let mut which = 0;
        let mut i = 0;
        while i < prelude.len() {
            match &prelude[i] {
                Token::Ident(k) if k.eq_ignore_ascii_case("to") => which = 1,
                Token::LParen => {
                    let mut depth = 1;
                    let from = i + 1;
                    while i + 1 < prelude.len() && depth > 0 {
                        i += 1;
                        match prelude[i] {
                            Token::LParen | Token::Function(_) => depth += 1,
                            Token::RParen => depth -= 1,
                            _ => {}
                        }
                    }
                    lists[which] = parse_selector_list(&prelude[from..i]);
                }
                _ => {}
            }
            i += 1;
        }
        let [start, end] = lists;
        let mut list = ctx.scope.as_deref().cloned().unwrap_or_default();
        list.push(ScopeRule { start, end });
        Ctx {
            scope: Some(Arc::new(list)),
            ..ctx.clone()
        }
    }

    /// Contexto com mais uma condição de `@container`.
    fn with_container(ctx: &Ctx, prelude: &[Token]) -> Ctx {
        let prelude = trim_ws(prelude);
        let (name, rest) = match prelude.first() {
            Some(Token::Ident(n))
                if !n.eq_ignore_ascii_case("not") && !n.eq_ignore_ascii_case("style") =>
            {
                (Some(n.clone()), &prelude[1..])
            }
            _ => (None, prelude),
        };
        let mut list = ctx.container.as_deref().cloned().unwrap_or_default();
        list.push(ContainerQuery {
            name,
            queries: parse_media_list(rest),
        });
        Ctx {
            container: Some(Arc::new(list)),
            ..ctx.clone()
        }
    }

    fn with_media(ctx: &Ctx, prelude: &[Token]) -> Ctx {
        let mut m = ctx.media.as_deref().cloned().unwrap_or_default();
        m.lists.push(parse_media_list(prelude));
        Ctx {
            media: Some(Arc::new(m)),
            ..ctx.clone()
        }
    }

    fn rules(&mut self, sheet: &mut Stylesheet, ctx: &Ctx, nested: bool) {
        if self.depth >= MAX_BLOCKS {
            self.block();
            return;
        }
        self.depth += 1;
        self.rules_in(sheet, ctx, nested);
        self.depth -= 1;
    }

    fn rules_in(&mut self, sheet: &mut Stylesheet, ctx: &Ctx, nested: bool) {
        loop {
            while self.t.get(self.i) == Some(&Token::Whitespace) {
                self.i += 1;
            }
            let Some(tok) = self.t.get(self.i) else {
                return;
            };
            match tok {
                Token::RBrace => {
                    self.i += 1;
                    if nested {
                        return;
                    }
                }
                Token::AtKeyword(name) => {
                    let name = name.to_ascii_lowercase();
                    self.i += 1;
                    let (prelude, end) = self.prelude();
                    let prelude = prelude.to_vec();
                    match end {
                        Some(Token::Semicolon) => {
                            if name == "layer" {
                                // `@layer a, b;` só fixa a ordem das camadas.
                                for n in Self::layer_names(&prelude) {
                                    let full = if ctx.layer_name.is_empty() {
                                        n
                                    } else {
                                        format!("{}.{n}", ctx.layer_name)
                                    };
                                    self.layer_rank(&full);
                                }
                            }
                        }
                        Some(Token::LBrace) => match name.as_str() {
                            "media" => {
                                let c = Self::with_media(ctx, &prelude);
                                self.rules(sheet, &c, true);
                            }
                            "supports" => {
                                if supports(&prelude) {
                                    self.rules(sheet, ctx, true);
                                } else {
                                    self.block();
                                }
                            }
                            "layer" => {
                                let c = self.child_layer(ctx, &prelude);
                                self.rules(sheet, &c, true);
                            }
                            "container" => {
                                let c = Self::with_container(ctx, &prelude);
                                self.rules(sheet, &c, true);
                            }
                            "property" => {
                                let body = self.block();
                                if let Some(p) = property_rule(&prelude, body) {
                                    sheet.properties.push(p);
                                }
                            }
                            "scope" => {
                                let c = Self::with_scope(ctx, &prelude);
                                self.rules(sheet, &c, true);
                            }
                            "page" => {
                                let body = self.block();
                                sheet.pages.push(page_rule(&prelude, body, ctx));
                            }
                            "font-face" => {
                                let body = self.block();
                                if let Some(f) = font_face(body, ctx.media.clone()) {
                                    sheet.font_faces.push(f);
                                }
                            }
                            "keyframes" | "-webkit-keyframes" | "-moz-keyframes"
                            | "-o-keyframes" => {
                                let body = self.block();
                                if let Some(k) = keyframes(&prelude, body, ctx) {
                                    sheet.keyframes.push(k);
                                }
                            }
                            _ => {
                                self.block();
                            }
                        },
                        _ => return,
                    }
                }
                _ => {
                    let (prelude, end) = self.prelude();
                    match end {
                        Some(Token::LBrace) => {
                            let mut parents = split_commas(prelude);
                            if ctx.scope.is_some() {
                                parents.iter_mut().for_each(scope_relative);
                            }
                            let body = self.block();
                            self.style_body(sheet, &parents, body, ctx);
                        }
                        Some(_) => {}
                        None => {
                            if self.t.get(self.i) == Some(&Token::RBrace) {
                                continue;
                            }
                            return;
                        }
                    }
                }
            }
        }
    }

    /// Linha (de 1) do token logo antes de `body` (o `{` da regra), se
    /// `body` é um pedaço dos tokens da folha.
    fn line_before(&self, body: &[Token]) -> u32 {
        let base = self.t.as_ptr() as usize;
        let at = body.as_ptr() as usize;
        let size = std::mem::size_of::<Token>().max(1);
        if at < base || at > base + self.t.len() * size {
            return 0;
        }
        let idx = (at - base) / size;
        self.lines.get(idx.saturating_sub(1)).map_or(0, |l| l + 1)
    }

    /// Corpo de uma regra de estilo: declarações próprias primeiro, depois as
    /// regras aninhadas (`&:hover {}`, `@media {}` dentro da regra...).
    fn style_body(
        &mut self,
        sheet: &mut Stylesheet,
        parents: &[Vec<Token>],
        body: &[Token],
        ctx: &Ctx,
    ) {
        if self.depth >= MAX_BLOCKS {
            return;
        }
        self.depth += 1;
        self.style_body_in(sheet, parents, body, ctx);
        self.depth -= 1;
    }

    fn style_body_in(
        &mut self,
        sheet: &mut Stylesheet,
        parents: &[Vec<Token>],
        body: &[Token],
        ctx: &Ctx,
    ) {
        let its = items(body);
        let decls: Vec<Declaration> = its
            .iter()
            .filter_map(|it| match it {
                Item::Decl(d) => declaration(d),
                Item::Block { .. } => None,
            })
            .collect();
        if !decls.is_empty() {
            let selectors: Vec<Selector> = parents
                .iter()
                .flat_map(|p| parse_selector_list(p))
                .collect();
            if !selectors.is_empty() {
                let line = self.line_before(body);
                Arc::make_mut(&mut sheet.rules).push(StyleRule {
                    selectors,
                    declarations: decls,
                    media: ctx.media.clone(),
                    layer: ctx.layer,
                    container: ctx.container.clone(),
                    scope: ctx.scope.clone(),
                    line,
                });
            }
        }
        for it in its {
            let Item::Block { prelude, body } = it else {
                continue;
            };
            let prelude = trim_ws(prelude);
            if let Some(Token::AtKeyword(name)) = prelude.first() {
                let rest = &prelude[1..];
                match name.to_ascii_lowercase().as_str() {
                    "media" => {
                        let c = Self::with_media(ctx, rest);
                        self.style_body(sheet, parents, body, &c);
                    }
                    "supports" => {
                        if supports(rest) {
                            self.style_body(sheet, parents, body, ctx);
                        }
                    }
                    "layer" => {
                        let c = self.child_layer(ctx, rest);
                        self.style_body(sheet, parents, body, &c);
                    }
                    "container" => {
                        let c = Self::with_container(ctx, rest);
                        self.style_body(sheet, parents, body, &c);
                    }
                    "scope" => {
                        let c = Self::with_scope(ctx, rest);
                        self.style_body(sheet, parents, body, &c);
                    }
                    _ => {}
                }
                continue;
            }
            let children = split_commas(prelude);
            let size = |l: &[Vec<Token>]| l.iter().map(|x| x.len() + 1).sum::<usize>();
            let own = children.iter().flatten();
            let refs = own.filter(|t| **t == Token::Delim('&')).count();
            let grown = (size(parents).saturating_mul(refs + children.len()))
                .saturating_add(size(&children).saturating_mul(parents.len()));
            let Some(room) = self.room.checked_sub(grown) else {
                continue;
            };
            self.room = room;
            let combined: Vec<Vec<Token>> = parents
                .iter()
                .flat_map(|p| children.iter().map(move |c| nest(p, c)))
                .collect();
            self.style_body(sheet, &combined, body, ctx);
        }
    }
}

/// Interpreta uma regra `@page`: seletor e declarações (os blocos das
/// caixas de margem, como `@top-center { }`, ficam de fora).
fn page_rule(prelude: &[Token], body: &[Token], ctx: &Ctx) -> PageRule {
    let mut pseudo = None;
    let mut name = None;
    let mut i = 0;
    while i < prelude.len() {
        match &prelude[i] {
            Token::Colon => {
                if let Some(Token::Ident(p)) = prelude.get(i + 1) {
                    pseudo = Some(p.to_ascii_lowercase().into());
                    i += 1;
                }
            }
            Token::Ident(n) if name.is_none() => name = Some(n.clone()),
            _ => {}
        }
        i += 1;
    }
    let declarations = items(body)
        .iter()
        .filter_map(|it| match it {
            Item::Decl(d) => declaration(d),
            Item::Block { .. } => None,
        })
        .collect();
    PageRule {
        pseudo,
        name,
        declarations,
        media: ctx.media.clone(),
    }
}

/// Interpreta o corpo de um `@font-face`. Sem `font-family` ou sem `src`
/// utilizável, a regra é descartada (como nos navegadores).
fn font_face(body: &[Token], media: Option<Arc<Media>>) -> Option<FontFace> {
    let mut f = FontFace {
        family: "".into(),
        src: Vec::new(),
        weight: None,
        italic: false,
        unicode_range: Vec::new(),
        display: FontDisplay::Auto,
        size_adjust: None,
        ascent_override: None,
        descent_override: None,
        line_gap_override: None,
        media,
    };
    for it in items(body) {
        let Item::Decl(d) = it else { continue };
        let Some(d) = declaration(d) else { continue };
        let v = &d.value;
        match &*d.name {
            "font-family" => {
                f.family = family_name(v)?.into();
            }
            "src" => f.src = font_src(v),
            "font-weight" => f.weight = font_weight_range(v),
            "font-style" => {
                f.italic = v
                    .first()
                    .is_some_and(|x| x.is_ident("italic") || x.is_ident("oblique"));
            }
            "unicode-range" => f.unicode_range = unicode_ranges(v),
            "font-display" => {
                f.display = match v.first().and_then(Value::ident) {
                    Some(s) if s.eq_ignore_ascii_case("block") => FontDisplay::Block,
                    Some(s) if s.eq_ignore_ascii_case("swap") => FontDisplay::Swap,
                    Some(s) if s.eq_ignore_ascii_case("fallback") => FontDisplay::Fallback,
                    Some(s) if s.eq_ignore_ascii_case("optional") => FontDisplay::Optional,
                    _ => FontDisplay::Auto,
                }
            }
            "size-adjust" => f.size_adjust = percent(v).filter(|p| *p > 0.0),
            "ascent-override" => f.ascent_override = percent(v),
            "descent-override" => f.descent_override = percent(v),
            "line-gap-override" => f.line_gap_override = percent(v),
            _ => {}
        }
    }
    (!f.family.is_empty() && !f.src.is_empty()).then_some(f)
}

/// Interpreta `@keyframes nome { 0%, 50% { ... } to { ... } }`. Seletores de
/// quadro inválidos descartam só aquele quadro; sem nome, a regra inteira.
fn keyframes(prelude: &[Token], body: &[Token], ctx: &Ctx) -> Option<Keyframes> {
    let name: Box<str> = match trim_ws(prelude) {
        [Token::Ident(n)] | [Token::Str(n)] => n.clone(),
        _ => return None,
    };
    if name.is_empty() || name.eq_ignore_ascii_case("none") {
        return None;
    }
    let mut frames = Vec::new();
    for it in items(body) {
        let Item::Block { prelude, body } = it else {
            continue;
        };
        let mut offsets = Vec::new();
        let mut ok = true;
        for part in prelude.split(|t| *t == Token::Comma) {
            match trim_ws(part) {
                [Token::Percentage(p)] if (0.0..=100.0).contains(p) => offsets.push(p / 100.0),
                [Token::Ident(k)] if k.eq_ignore_ascii_case("from") => offsets.push(0.0),
                [Token::Ident(k)] if k.eq_ignore_ascii_case("to") => offsets.push(1.0),
                _ => ok = false,
            }
        }
        if !ok || offsets.is_empty() {
            continue;
        }
        let declarations: Vec<Declaration> = items(body)
            .into_iter()
            .filter_map(|d| match d {
                Item::Decl(d) => declaration(d).filter(|d| !d.important),
                Item::Block { .. } => None,
            })
            .collect();
        frames.push(Keyframe {
            offsets,
            declarations,
        });
    }
    Some(Keyframes {
        name,
        frames,
        media: ctx.media.clone(),
        layer: ctx.layer,
    })
}

/// Nome de família: uma string ou identificadores separados por espaço.
fn family_name(v: &[Value]) -> Option<String> {
    match v {
        [Value::Str(s)] => Some(s.trim().to_string()),
        _ => {
            let words: Vec<&str> = v.iter().map_while(Value::ident).collect();
            (!words.is_empty() && words.len() == v.len()).then(|| words.join(" "))
        }
    }
}

fn percent(v: &[Value]) -> Option<f32> {
    match v.first()? {
        Value::Percent(p) => Some(p / 100.0),
        _ => None,
    }
}

fn font_src(v: &[Value]) -> Vec<FontSrc> {
    let mut out = Vec::new();
    for part in v.split(|x| *x == Value::Comma) {
        let mut url: Option<Box<str>> = None;
        let mut format: Option<Box<str>> = None;
        let mut local: Option<Box<str>> = None;
        for x in part {
            match x {
                Value::Url(u) => url = Some(u.clone()),
                Value::Func(n, args) if &**n == "url" => {
                    if let Some(Value::Str(u)) = args.first() {
                        url = Some(u.clone());
                    }
                }
                Value::Func(n, args) if &**n == "format" => {
                    format = args.iter().find_map(|a| match a {
                        Value::Str(s) | Value::Ident(s) => Some(s.to_ascii_lowercase().into()),
                        _ => None,
                    });
                }
                Value::Func(n, args) if &**n == "local" => {
                    local = family_name(args).map(Into::into);
                }
                _ => {}
            }
        }
        if let Some(url) = url {
            out.push(FontSrc::Url { url, format });
        } else if let Some(name) = local {
            out.push(FontSrc::Local(name));
        }
    }
    out
}

fn weight_value(v: &Value) -> Option<u16> {
    match v {
        Value::Number(n) if (1.0..=1000.0).contains(n) => Some(n.round() as u16),
        Value::Ident(s) if s.eq_ignore_ascii_case("normal") => Some(400),
        Value::Ident(s) if s.eq_ignore_ascii_case("bold") => Some(700),
        _ => None,
    }
}

/// `font-weight` do `@font-face`: um valor, uma faixa (`100 900`) ou `auto`.
fn font_weight_range(v: &[Value]) -> Option<(u16, u16)> {
    let a = weight_value(v.first()?)?;
    let b = v.get(1).and_then(weight_value).unwrap_or(a);
    Some((a.min(b), a.max(b)))
}

/// Lista de `unicode-range` (os tokens `U+..` vêm crus do tokenizador).
fn unicode_ranges(v: &[Value]) -> Vec<(u32, u32)> {
    v.iter()
        .filter_map(|x| match x {
            Value::Ident(s) => parse_unicode_range(s),
            _ => None,
        })
        .collect()
}

/// `U+26`, `U+0-7F`, `U+4??`.
pub fn parse_unicode_range(s: &str) -> Option<(u32, u32)> {
    let s = s.strip_prefix("U+").or_else(|| s.strip_prefix("u+"))?;
    let (a, b) = match s.split_once('-') {
        Some((a, b)) => (
            u32::from_str_radix(a, 16).ok()?,
            u32::from_str_radix(b, 16).ok()?,
        ),
        None if s.contains('?') => (
            u32::from_str_radix(&s.replace('?', "0"), 16).ok()?,
            u32::from_str_radix(&s.replace('?', "F"), 16).ok()?,
        ),
        None => {
            let a = u32::from_str_radix(s, 16).ok()?;
            (a, a)
        }
    };
    (a <= b && b <= 0x10ffff).then_some((a, b))
}

/// `@property`: nome, `inherits` e `initial-value`.
fn property_rule(prelude: &[Token], body: &[Token]) -> Option<PropertyRule> {
    let name = trim_ws(prelude).iter().find_map(|t| match t {
        Token::Ident(n) if n.starts_with("--") => Some(n.clone()),
        _ => None,
    })?;
    let mut p = PropertyRule {
        name,
        inherits: true,
        initial: None,
    };
    for it in items(body) {
        let Item::Decl(d) = it else { continue };
        let Some(d) = declaration(d) else { continue };
        match &*d.name {
            "inherits" => p.inherits = !d.value.first().is_some_and(|v| v.is_ident("false")),
            "initial-value" => p.initial = Some(d.value),
            _ => {}
        }
    }
    Some(p)
}

/// Avaliação de `@supports`: `not`, `and`, `or`, parênteses,
/// `(propriedade: valor)` e `selector()`. Respondemos como o Chrome, menos
/// onde o motor não tem o recurso (assim a página usa o plano B dela).
fn supports(prelude: &[Token]) -> bool {
    if too_deep(prelude) {
        return false;
    }
    let t: Vec<&Token> = prelude
        .iter()
        .filter(|t| **t != Token::Whitespace)
        .collect();
    let mut i = 0;
    supports_cond(&t, &mut i).unwrap_or(false)
}

/// Condição: `not X`, ou `X (and|or X)*`.
fn supports_cond(t: &[&Token], i: &mut usize) -> Option<bool> {
    if matches!(t.get(*i), Some(Token::Ident(k)) if k.eq_ignore_ascii_case("not")) {
        *i += 1;
        return Some(!supports_in_parens(t, i)?);
    }
    let mut v = supports_in_parens(t, i)?;
    while let Some(Token::Ident(k)) = t.get(*i) {
        let and = k.eq_ignore_ascii_case("and");
        if !and && !k.eq_ignore_ascii_case("or") {
            break;
        }
        *i += 1;
        let r = supports_in_parens(t, i)?;
        v = if and { v && r } else { v || r };
    }
    Some(v)
}

/// `( condição )`, `( prop: valor )` ou função (`selector()`...).
fn supports_in_parens(t: &[&Token], i: &mut usize) -> Option<bool> {
    match t.get(*i)? {
        Token::LParen => {
            // Fim do parêntese.
            let mut depth = 0;
            let mut end = *i;
            for (k, tok) in t.iter().enumerate().skip(*i) {
                match tok {
                    Token::LParen | Token::Function(_) => depth += 1,
                    Token::RParen => {
                        depth -= 1;
                        if depth == 0 {
                            end = k;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let inner = &t[*i + 1..end];
            *i = end + 1;
            if matches!(inner.first(), Some(Token::LParen))
                || matches!(inner.first(), Some(Token::Ident(k)) if k.eq_ignore_ascii_case("not"))
            {
                let mut j = 0;
                return Some(supports_cond(inner, &mut j).unwrap_or(false));
            }
            // Declaração `prop: valor`.
            let Some(Token::Ident(name)) = inner.first() else {
                return Some(false);
            };
            if inner.get(1) != Some(&&Token::Colon) {
                return Some(false);
            }
            let value: Vec<Token> = inner[2..].iter().map(|t| (*t).clone()).collect();
            Some(supports_decl(&name.to_ascii_lowercase(), &value))
        }
        Token::Function(f) => {
            let f = f.to_ascii_lowercase();
            let mut depth = 1;
            let mut end = *i + 1;
            while end < t.len() {
                match t[end] {
                    Token::LParen | Token::Function(_) => depth += 1,
                    Token::RParen => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                end += 1;
            }
            let args: Vec<Token> = t[*i + 1..end.min(t.len())]
                .iter()
                .map(|t| (*t).clone())
                .collect();
            *i = end + 1;
            Some(match f.as_str() {
                "selector" => {
                    let list = parse_selector_list(&args);
                    !list.is_empty()
                        && !list.iter().any(|s| {
                            s.compounds
                                .iter()
                                .any(|c| c.pseudos.contains(&Pseudo::Never))
                        })
                }
                "font-format" | "font-tech" => true,
                "at-rule" => matches!(args.first(), Some(Token::AtKeyword(k)) if matches!(
                    &*k.to_ascii_lowercase(),
                    "scope" | "container" | "layer" | "media" | "supports" | "property"
                        | "font-face" | "keyframes" | "page" | "import"
                )),
                _ => false,
            })
        }
        _ => None,
    }
}

/// O motor entende `prop: valor`? Propriedades de outros motores e recursos
/// que ainda não temos respondem `false`.
fn supports_decl(name: &str, value: &[Token]) -> bool {
    if name.starts_with("--") {
        return true;
    }
    if name.starts_with("-moz-") || name.starts_with("-ms-") || name.starts_with("-o-") {
        return false;
    }
    const UNSUPPORTED: &[&str] = &[
        "margin-trim",
        "animation-timeline",
        "view-timeline",
        "view-timeline-name",
        "scroll-timeline",
        "scroll-timeline-name",
        "animation-range",
        "anchor-name",
        "position-anchor",
        "position-area",
        "position-try",
        "field-sizing",
        "interpolate-size",
        "text-box",
        "text-box-trim",
        "reading-flow",
        "corner-shape",
        "-webkit-hyphens",
        "-webkit-touch-callout",
        "-webkit-overflow-scrolling",
        "hanging-punctuation",
        "offset-path",
        "view-transition-name",
        "text-emphasis",
        "text-combine-upright",
        "initial-letter",
        "object-view-box",
        "font-palette",
        "-webkit-box-reflect",
    ];
    if UNSUPPORTED.contains(&name) {
        return false;
    }
    let vals = values_from_tokens(value);
    if vals.is_empty() {
        return false;
    }
    // Funções que ainda não temos: cor relativa (`rgb(from ...)`), `anchor()`.
    fn bad(v: &Value) -> bool {
        match v {
            Value::Func(f, args) => {
                matches!(&**f, "anchor" | "anchor-size" | "-apple-pay-button")
                    || args.first().is_some_and(|a| a.is_ident("from"))
                    || args.iter().any(bad)
            }
            Value::Ident(k) => k.starts_with("-apple-") || k.starts_with("-moz-"),
            _ => false,
        }
    }
    !vals.iter().any(bad)
}

fn declaration(t: &[Token]) -> Option<Declaration> {
    let t = trim_ws(t);
    let Token::Ident(name) = t.first()? else {
        return None;
    };
    let mut j = 1;
    while t.get(j) == Some(&Token::Whitespace) {
        j += 1;
    }
    if t.get(j) != Some(&Token::Colon) {
        return None;
    }
    let mut value = &t[j + 1..];
    while value.last() == Some(&Token::Whitespace) {
        value = &value[..value.len() - 1];
    }
    let mut important = false;
    if let Some(Token::Ident(last)) = value.last() {
        if last.eq_ignore_ascii_case("important") {
            let mut k = value.len() - 1;
            while k > 0 && value[k - 1] == Token::Whitespace {
                k -= 1;
            }
            if k > 0 && value[k - 1] == Token::Delim('!') {
                important = true;
                value = &value[..k - 1];
            }
        }
    }
    let name: Box<str> = if name.starts_with("--") {
        name.clone()
    } else {
        name.to_ascii_lowercase().into()
    };
    let value = values_from_tokens(value);
    if value.is_empty() && !name.starts_with("--") {
        return None;
    }
    Some(Declaration {
        name,
        value,
        important,
    })
}

fn parse_media_list(t: &[Token]) -> Vec<MediaQuery> {
    let mut out = Vec::new();
    for part in t.split(|x| *x == Token::Comma) {
        let mut q = MediaQuery::default();
        let mut i = 0;
        while i < part.len() {
            match &part[i] {
                Token::Ident(s) => {
                    let s = s.to_ascii_lowercase();
                    match s.as_str() {
                        "not" => q.not = true,
                        "only" | "and" | "or" => {}
                        _ => q.media_type = Some(s.into()),
                    }
                    i += 1;
                }
                Token::LParen => {
                    let end = part[i..]
                        .iter()
                        .position(|x| *x == Token::RParen)
                        .map_or(part.len(), |p| p + i);
                    if let Some(f) = parse_feature(&part[i + 1..end]) {
                        q.features.push(f);
                    } else {
                        // Recurso desconhecido: a consulta não casa.
                        q.features.push(MediaFeature {
                            name: "unknown".into(),
                            cmp: MediaCmp::Eq,
                            value: None,
                        });
                    }
                    i = end + 1;
                }
                _ => i += 1,
            }
        }
        out.push(q);
    }
    out
}

fn parse_feature(t: &[Token]) -> Option<MediaFeature> {
    let v = values_from_tokens(t);
    let name = v.first()?.ident()?.to_ascii_lowercase();
    match v.get(1) {
        None => Some(MediaFeature {
            name: name.into(),
            cmp: MediaCmp::Eq,
            value: None,
        }),
        Some(Value::Delim(op @ ('<' | '>'))) => {
            let (has_eq, val) = match v.get(2) {
                Some(Value::Delim('=')) => (true, v.get(3)?),
                Some(x) => (false, x),
                None => return None,
            };
            let _ = has_eq;
            let cmp = if *op == '>' {
                MediaCmp::Min
            } else {
                MediaCmp::Max
            };
            Some(MediaFeature {
                name: name.into(),
                cmp,
                value: Some(val.clone()),
            })
        }
        Some(_) => {
            // Forma `nome: valor` (os dois-pontos não viram Value).
            let value = v.get(1).cloned();
            let (cmp, base) = if let Some(b) = name.strip_prefix("min-") {
                (MediaCmp::Min, b.to_owned())
            } else if let Some(b) = name.strip_prefix("max-") {
                (MediaCmp::Max, b.to_owned())
            } else if name == "-webkit-min-device-pixel-ratio" {
                (MediaCmp::Min, "-webkit-device-pixel-ratio".to_owned())
            } else if name == "-webkit-max-device-pixel-ratio" {
                (MediaCmp::Max, "-webkit-device-pixel-ratio".to_owned())
            } else {
                (MediaCmp::Eq, name)
            };
            Some(MediaFeature {
                name: base.into(),
                cmp,
                value,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_drives_resolution_and_pointer() {
        let env = MediaEnv {
            width: 400.0,
            height: 800.0,
            dark: false,
        };
        let is = |q: &str| parse_media_attr(q).expect(q).matches(&env);
        assert!(!is("(min-resolution: 2dppx)"));
        assert!(!is("(-webkit-min-device-pixel-ratio: 1.5)"));
        assert!(is("(max-resolution: 96dpi)"));
        assert!(is("(hover: hover) and (pointer: fine)"));
        set_device(Some(Device {
            dpr: 2.625,
            touch: true,
        }));
        assert!(is("(min-resolution: 2dppx)"));
        assert!(is("(min-resolution: 192dpi)"));
        assert!(is("(-webkit-min-device-pixel-ratio: 1.5)"));
        assert!(!is("(min-resolution: 3x)"));
        assert!(is("(hover: none) and (pointer: coarse)"));
        assert!(!is("(hover)"));
        set_device(None);
        assert!(is("(hover)"));
    }

    #[test]
    fn stylesheet_basic() {
        let s =
            parse_stylesheet("p, .a { color: red; margin: 0 auto !important } @import url(x.css);");
        assert_eq!(s.rules.len(), 1);
        let r = &s.rules[0];
        assert_eq!(r.selectors.len(), 2);
        assert_eq!(r.declarations[0].name.as_ref(), "color");
        assert!(r.declarations[1].important);
        assert_eq!(
            r.declarations[1].value,
            vec![Value::Number(0.0), Value::Ident("auto".into())]
        );
    }

    #[test]
    fn media_rules() {
        let s = parse_stylesheet(
            "@media screen and (max-width: 600px) { a { color: red } } @media print { b { x: y } } @font-face { src: x } c { d: e }",
        );
        assert_eq!(s.rules.len(), 3);
        let narrow = MediaEnv {
            width: 500.0,
            height: 800.0,
            dark: false,
        };
        let wide = MediaEnv {
            width: 1200.0,
            height: 800.0,
            dark: false,
        };
        let m = s.rules[0].media.as_ref().unwrap();
        assert!(m.matches(&narrow));
        assert!(!m.matches(&wide));
        assert!(!s.rules[1].media.as_ref().unwrap().matches(&wide));
        assert!(s.rules[2].media.is_none());
    }

    #[test]
    fn range_media_and_nesting() {
        let s =
            parse_stylesheet("@media (width >= 800px) { a { color: red; & b { color: blue } } }");
        let env = MediaEnv {
            width: 900.0,
            height: 600.0,
            dark: false,
        };
        assert!(s.rules[0].media.as_ref().unwrap().matches(&env));
        assert_eq!(s.rules[0].declarations.len(), 1);
        assert_eq!(s.rules.len(), 2);
        assert_eq!(s.rules[1].selectors[0].compounds.len(), 2);
    }

    #[test]
    fn tailwind_v4_nesting() {
        let s = parse_stylesheet(
            ".md\\:flex{@media (width>=48rem){display:flex}} \
             .hover\\:x{&:hover{@media (hover:hover){color:red}}} \
             .space-y-4{:where(&>:not(:last-child)){margin-top:1rem}}",
        );
        assert_eq!(s.rules.len(), 3, "{:#?}", s.rules);
        assert_eq!(&*s.rules[0].selectors[0].subject().classes[0], "md:flex");
        assert!(s.rules[0].media.is_some());
        assert_eq!(s.rules[1].selectors[0].subject().pseudos.len(), 1);
        // `.space-y-4 > :not(:last-child)`
        assert_eq!(s.rules[2].selectors[0].compounds.len(), 2);
    }

    #[test]
    fn layers_are_ranked_across_sheets() {
        let a = parse_stylesheet(
            "@layer base, comp; @layer comp.x { a{top:0} } @layer comp { a{top:0} }",
        );
        let b = parse_stylesheet(
            "@layer comp { a{top:0} } @layer base { a{top:0} } @layer { a{top:0} } a{top:0}",
        );
        let ranks = layer_ranks(&[a.clone(), b.clone()]);
        let of = |s: &Stylesheet, i: usize, r: usize| global_layer(&ranks[i], s.rules[r].layer);
        assert_eq!(of(&a, 0, 1), of(&b, 1, 0), "a mesma camada nas duas folhas");
        assert!(of(&a, 0, 1) > of(&a, 0, 0), "solto ganha da subcamada");
        assert!(
            of(&b, 1, 0) > of(&b, 1, 1),
            "vale a ordem da primeira folha"
        );
        assert!(of(&b, 1, 2) > of(&b, 1, 0));
        assert_eq!(of(&b, 1, 3), UNLAYERED);
    }

    #[test]
    fn other_engines_blocks_are_ignored() {
        let s = parse_stylesheet(
            "@-moz-document url-prefix() { a { top: 0 } } \
             @supports (-webkit-touch-callout: none) { a { top: 0 } } b { top: 0 }",
        );
        assert_eq!(s.rules.len(), 1);
    }

    #[test]
    fn layers_are_ranked() {
        let s = parse_stylesheet(
            "@layer base, utilities; @layer utilities { .a { color: red } } \
             @layer base { a { color: blue } } b { color: green }",
        );
        assert_eq!(s.rules.len(), 3);
        assert!(s.rules[0].layer > s.rules[1].layer, "utilities > base");
        assert_eq!(s.rules[2].layer, UNLAYERED);
    }

    #[test]
    fn font_face_rules() {
        // Formato do next/font (Geist) e do Google Fonts (Poppins).
        let s = parse_stylesheet(
            "@font-face{font-family:Geist;font-style:normal;font-weight:100 900;font-display:swap;\
             src:url(../media/a.woff2)format(\"woff2\");unicode-range:U+??,U+131,U+152-153,U+2000-206F}\
             @font-face{font-family:Geist Fallback;src:local(Arial);ascent-override:95.94%;size-adjust:104.76%}\
             @font-face { font-family: 'Poppins'; font-style: italic; font-weight: bold;\
               src: local('Poppins Italic'), url(/p.woff) format('woff'), url(/p.ttf) format('truetype'); }\
             @font-face { src: url(x.woff2) } p { color: red }",
        );
        assert_eq!(s.rules.len(), 1);
        assert_eq!(s.font_faces.len(), 3, "sem font-family é descartada");
        let g = &s.font_faces[0];
        assert_eq!(&*g.family, "Geist");
        assert_eq!(g.weight, Some((100, 900)));
        assert!(!g.italic);
        assert_eq!(g.display, FontDisplay::Swap);
        assert_eq!(
            g.src,
            vec![FontSrc::Url {
                url: "../media/a.woff2".into(),
                format: Some("woff2".into())
            }]
        );
        assert_eq!(
            g.unicode_range,
            vec![(0, 0xff), (0x131, 0x131), (0x152, 0x153), (0x2000, 0x206f)]
        );
        let fb = &s.font_faces[1];
        assert_eq!(&*fb.family, "Geist Fallback");
        assert_eq!(fb.src, vec![FontSrc::Local("Arial".into())]);
        assert_eq!(fb.weight, None);
        assert!((fb.size_adjust.unwrap() - 1.0476).abs() < 1e-5);
        assert!((fb.ascent_override.unwrap() - 0.9594).abs() < 1e-5);
        let p = &s.font_faces[2];
        assert!(p.italic);
        assert_eq!(p.weight, Some((700, 700)));
        assert_eq!(p.src.len(), 3);
        assert_eq!(p.src[0], FontSrc::Local("Poppins Italic".into()));
    }

    #[test]
    fn keyframes_rules() {
        let s = parse_stylesheet(
            "@keyframes spin{to{transform:rotate(360deg)}}\
             @-webkit-keyframes 'fade' { from { opacity: 0 } 50%, 75% { opacity: .5 !important; color: red } TO { opacity: 1 } }\
             @media (max-width: 10px) { @keyframes pulse { 50% { opacity: .5 } } }\
             @layer utilities { @keyframes ping { 75%,to { opacity: 0; transform: scale(2) } bogus { x: y } } }\
             @keyframes { 0% { opacity: 0 } } p { color: red }",
        );
        assert_eq!(s.rules.len(), 1, "regras de estilo seguem depois");
        assert_eq!(s.keyframes.len(), 4, "sem nome é descartada");
        let spin = &s.keyframes[0];
        assert_eq!(&*spin.name, "spin");
        assert_eq!(spin.frames.len(), 1);
        assert_eq!(spin.frames[0].offsets, vec![1.0]);
        assert_eq!(&*spin.frames[0].declarations[0].name, "transform");
        let fade = &s.keyframes[1];
        assert_eq!(&*fade.name, "fade");
        assert_eq!(fade.frames.len(), 3);
        assert_eq!(fade.frames[1].offsets, vec![0.5, 0.75]);
        assert_eq!(
            fade.frames[1].declarations.len(),
            1,
            "!important é ignorado em quadros"
        );
        assert_eq!(fade.frames[2].offsets, vec![1.0]);
        assert!(s.keyframes[2].media.is_some());
        let ping = &s.keyframes[3];
        assert_ne!(ping.layer, UNLAYERED);
        assert_eq!(ping.frames.len(), 1, "quadro com seletor inválido some");
        assert_eq!(ping.frames[0].offsets, vec![0.75, 1.0]);
    }

    /// Aninhar sem fim é erro de sintaxe, não queda; o que vem depois vale.
    #[test]
    fn nesting_has_a_limit() {
        let deep =
            |open: &str, close: &str| format!("{}{}", open.repeat(20_000), close.repeat(20_000));
        for css in [
            deep("@media all{", "}"),
            deep("@supports (a:b){", "}"),
            deep("a{", "}"),
            deep("a{@media all{", "}}"),
            deep("@layer x{", "}"),
            format!("{}{{color:red}}", deep(":not(", ")")),
            format!("{}{{color:red}}", deep(":has(", ")")),
            format!("@supports {}{{a{{}}}}", deep("(", ")")),
            format!("@supports selector({}){{a{{}}}}", deep(":is(", ")")),
            format!("@scope ({}){{a{{}}}}", deep(":is(", ")")),
            format!("a{{width:{}}}", deep("calc(", ")")),
            format!("a{{--x:{}}}", deep("(", ")")),
            format!("@media {}{{a{{}}}}", deep("(", ")")),
        ] {
            let s = parse_stylesheet(&format!("{css}\nb{{color:red}}"));
            let last = s.rules.last().unwrap();
            assert_eq!(last.selectors[0].to_css(), "b", "{:.20}", css);
        }
        parse_declarations(&format!("width: {}", "calc(".repeat(50_000)));
        // Bem além do que uma folha de verdade usa.
        let v = parse_value(&format!("{}1px{}", "calc(".repeat(60), ")".repeat(60)));
        assert_eq!(v.len(), 1);
    }

    /// `:not(:not(...))` com combinador não dobra o trabalho por nível, nem
    /// listas aninhadas ocupam a memória toda.
    #[test]
    fn nested_lists_do_not_multiply_forever() {
        let s = format!("{}a b{}", ":not(".repeat(60), ")".repeat(60));
        assert!(parse_selector(&tokenize(&s)).is_some());
        let css = format!("{}{}", ".a,.b{color:red;".repeat(40), "}".repeat(40));
        let s = parse_stylesheet(&css);
        let n: usize = s.rules.iter().map(|r| r.selectors.len()).sum();
        assert!(n >= 1 << 10, "{n}");
        assert!(n <= 1 << 20, "{n}");
        // Dezenas de regras aninhadas comuns seguem todas.
        let many = (0..500).map(|i| format!("&:hover .i{i}, .j{i} {{ color: red }}"));
        let css = format!(".x, .y, .z {{ {} }}", many.collect::<String>());
        assert_eq!(parse_stylesheet(&css).rules.len(), 500);
    }

    #[test]
    fn reduced_motion_preference() {
        let s = parse_stylesheet(
            "@media (prefers-reduced-motion: reduce) { a { b: c } }\
             @media (prefers-reduced-motion: no-preference) { a { b: c } }",
        );
        let env = MediaEnv {
            width: 800.0,
            height: 600.0,
            dark: false,
        };
        let m = |i: usize| s.rules[i].media.as_ref().unwrap().matches(&env);
        assert!(!m(0) && m(1), "padrão: sem preferência");
        set_prefers_reduced_motion(true);
        let (a, b) = (m(0), m(1));
        set_prefers_reduced_motion(false);
        assert!(a && !b);
    }

    #[test]
    fn unicode_range_values() {
        assert_eq!(parse_unicode_range("U+26"), Some((0x26, 0x26)));
        assert_eq!(parse_unicode_range("U+0-7F"), Some((0, 0x7f)));
        assert_eq!(parse_unicode_range("U+4??"), Some((0x400, 0x4ff)));
        assert_eq!(parse_unicode_range("U+FF-10"), None);
    }

    #[test]
    fn functions_grouped() {
        let v = parse_value("calc(100% - 2px) var(--x, 4px)");
        assert!(matches!(&v[0], Value::Func(n, a) if &**n == "calc" && a.len() == 3));
        assert!(matches!(&v[1], Value::Func(n, _) if &**n == "var"));
    }

    #[test]
    fn inline_style() {
        let d = parse_declarations("color: blue; --Gap: 4px; font-weight:bold");
        assert_eq!(d.len(), 3);
        assert_eq!(&*d[1].name, "--Gap");
    }
}

#[cfg(test)]
mod values_css_tests {
    use super::*;

    #[test]
    fn values_round_trip_text() {
        for src in [
            "1px solid #fff",
            "rgba(0, 0, 0, 0.5)",
            "\"Inter\", sans-serif",
            "calc(100% - 2px)",
            "0 0 4px var(--x)",
        ] {
            let d = parse_declarations(&format!("x: {src}"));
            assert_eq!(values_to_css(&d[0].value), src);
        }
    }
}
