//! Media queries e consultas de contêiner (Media Queries 5, Conditional
//! Rules 5): a mesma gramática de condições (`and`, `or`, `not`,
//! parênteses, faixas) e a mesma lógica de três valores. O que o Rush não
//! conhece vale "desconhecido", que nem `not` transforma em verdadeiro.

use crate::math::{self, Kind};
use crate::{device, print_media, values_from_tokens, Token, Value};

/// Lógica de três valores (Media Queries 5 § 3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tri {
    True,
    False,
    Unknown,
}

impl From<bool> for Tri {
    fn from(b: bool) -> Tri {
        if b {
            Tri::True
        } else {
            Tri::False
        }
    }
}

impl std::ops::Not for Tri {
    type Output = Tri;
    fn not(self) -> Tri {
        match self {
            Tri::True => Tri::False,
            Tri::False => Tri::True,
            Tri::Unknown => Tri::Unknown,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Cmp {
    Eq,
    Lt,
    Le,
    Gt,
    Ge,
}

impl Cmp {
    /// `400px < width` lido a partir do recurso: `width > 400px`.
    fn flip(self) -> Cmp {
        match self {
            Cmp::Eq => Cmp::Eq,
            Cmp::Lt => Cmp::Gt,
            Cmp::Le => Cmp::Ge,
            Cmp::Gt => Cmp::Lt,
            Cmp::Ge => Cmp::Le,
        }
    }

    fn test(self, have: f32, want: f32) -> bool {
        // Contas em ponto flutuante (`40em`, `calc()`) não podem errar o
        // limite por um fio.
        let eps = 0.003 * want.abs().clamp(1.0, 2.0);
        let d = have - want;
        match self {
            Cmp::Eq => d.abs() < eps,
            Cmp::Lt => d <= -eps,
            Cmp::Le => d < eps,
            Cmp::Gt => d >= eps,
            Cmp::Ge => d > -eps,
        }
    }
}

/// Valor de um recurso.
#[derive(Clone, Debug, PartialEq)]
enum Operand {
    One(Value),
    Ratio(Value, Value),
}

#[derive(Clone, Debug, PartialEq)]
enum Cond {
    Not(Box<Cond>),
    And(Vec<Cond>),
    Or(Vec<Cond>),
    /// `(nome)`, `(nome: valor)`, `(nome >= valor)`; duas comparações para
    /// `(a <= nome <= b)`.
    Feature(Box<str>, Vec<(Cmp, Operand)>),
    /// `style(--nome)` e `style(--nome: valor)`.
    Style(Box<str>, Option<Vec<Value>>),
    Unknown,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MediaQuery {
    not: bool,
    media_type: Option<Box<str>>,
    cond: Option<Cond>,
}

impl MediaQuery {
    /// Consulta com erro de sintaxe: `not all`.
    fn never() -> MediaQuery {
        MediaQuery {
            not: true,
            media_type: None,
            cond: None,
        }
    }

    pub fn matches(&self, env: &MediaEnv) -> bool {
        let print = print_media();
        let type_ok = match self.media_type.as_deref() {
            None | Some("all") => true,
            Some("screen") => !print,
            Some("print") => print,
            _ => false,
        };
        let r = match &self.cond {
            // Tipo errado: falso, mesmo com condição desconhecida.
            _ if !type_ok => Tri::False,
            Some(c) => c.eval(&|n, tests| media_feature(n, tests, env), &|_, _| {
                Tri::Unknown
            }),
            None => Tri::True,
        };
        (if self.not { !r } else { r }) == Tri::True
    }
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

/// Um contêiner diante de uma consulta: content box e o tamanho das fontes
/// dele e da raiz (`em`, `rem`).
#[derive(Clone, Copy, Debug)]
pub struct ContainerEnv {
    pub width: f32,
    pub height: f32,
    pub font_size: f32,
    pub root_font: f32,
    /// Janela (`vw`, `vh`).
    pub viewport: (f32, f32),
}

/// O que uma consulta exige do contêiner (`container-type`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContainerNeeds {
    /// Alguma consulta de tamanho no eixo inline (`inline-size` ou `size`).
    pub inline: bool,
    /// Alguma no eixo de bloco (só `size`).
    pub block: bool,
    /// `style(--x)`: olha as propriedades personalizadas do contêiner.
    pub style: bool,
}

/// Uma condição `@container [nome] (largura...)`: avaliada contra o
/// contêiner mais próximo (com esse nome, se houver) do elemento.
#[derive(Clone, Debug, PartialEq)]
pub struct ContainerQuery {
    pub name: Option<Box<str>>,
    pub needs: ContainerNeeds,
    /// `None`: só o nome (`@container barra`).
    cond: Option<Cond>,
}

impl ContainerQuery {
    /// Lê o que vem depois de `@container`; `None` se a sintaxe não vale (a
    /// regra inteira cai).
    pub fn parse(t: &[Token]) -> Option<ContainerQuery> {
        if crate::too_deep(t) {
            return None;
        }
        let t = trim(t);
        let (name, rest) = match t.first()? {
            Token::Ident(n) if !n.eq_ignore_ascii_case("not") => {
                let bad = ["and", "or", "none"];
                if bad.iter().any(|b| n.eq_ignore_ascii_case(b)) {
                    return None;
                }
                (Some(n.clone()), trim(&t[1..]))
            }
            _ => (None, t),
        };
        let cond = if rest.is_empty() {
            None
        } else {
            Some(condition(rest, true)?)
        };
        let mut needs = ContainerNeeds::default();
        if let Some(c) = &cond {
            c.needs(&mut needs);
        }
        Some(ContainerQuery { name, needs, cond })
    }

    /// A condição vale para o contêiner? `var` compara uma propriedade
    /// personalizada dele: com o valor dado ou, sem valor, se está definida
    /// (`None`: não dá para saber).
    pub fn matches(&self, env: &ContainerEnv, var: &StyleTest<Option<bool>>) -> bool {
        let Some(c) = &self.cond else {
            return true;
        };
        c.eval(&|n, tests| container_feature(n, tests, env), &|n, v| {
            var(n, v).map_or(Tri::Unknown, Tri::from)
        }) == Tri::True
    }
}

type Tests<'a> = &'a [(Cmp, Operand)];

/// Teste de `style(--nome: valor)`; sem valor, se a propriedade existe.
type StyleTest<'a, R> = dyn Fn(&str, Option<&[Value]>) -> R + 'a;

impl Cond {
    fn eval(&self, feature: &dyn Fn(&str, Tests) -> Tri, style: &StyleTest<Tri>) -> Tri {
        match self {
            Cond::Not(c) => !c.eval(feature, style),
            Cond::And(l) => {
                let mut r = Tri::True;
                for c in l {
                    match c.eval(feature, style) {
                        Tri::False => return Tri::False,
                        Tri::Unknown => r = Tri::Unknown,
                        Tri::True => {}
                    }
                }
                r
            }
            Cond::Or(l) => {
                let mut r = Tri::False;
                for c in l {
                    match c.eval(feature, style) {
                        Tri::True => return Tri::True,
                        Tri::Unknown => r = Tri::Unknown,
                        Tri::False => {}
                    }
                }
                r
            }
            Cond::Feature(n, tests) => feature(n, tests),
            Cond::Style(n, v) => style(n, v.as_deref()),
            Cond::Unknown => Tri::Unknown,
        }
    }

    fn needs(&self, out: &mut ContainerNeeds) {
        match self {
            Cond::Not(c) => c.needs(out),
            Cond::And(l) | Cond::Or(l) => l.iter().for_each(|c| c.needs(out)),
            Cond::Feature(n, _) => match &**n {
                "width" | "inline-size" => out.inline = true,
                "height" | "block-size" => out.block = true,
                "aspect-ratio" | "orientation" => {
                    out.inline = true;
                    out.block = true;
                }
                _ => {}
            },
            Cond::Style(..) => out.style = true,
            Cond::Unknown => {}
        }
    }
}

// ------------------------------------------------------------ recursos

/// Resultado de um recurso de faixa com valor `have`; `want` lê o operando.
fn range(have: f32, tests: Tests, want: impl Fn(&Operand) -> Option<f32>) -> Tri {
    if tests.is_empty() {
        return (have != 0.0).into();
    }
    let mut r = Tri::True;
    for (cmp, v) in tests {
        match want(v) {
            None => return Tri::Unknown,
            Some(w) if !cmp.test(have, w) => r = Tri::False,
            Some(_) => {}
        }
    }
    r
}

/// Fontes e janela para as unidades relativas de uma consulta.
#[derive(Clone, Copy)]
struct Units {
    em: f32,
    rem: f32,
    view: (f32, f32),
}

/// Comprimento em px. Nas media queries `em` e `rem` são o tamanho inicial
/// da fonte, não o da página.
fn length(o: &Operand, u: Units) -> Option<f32> {
    let Operand::One(v) = o else { return None };
    match v {
        Value::Dim(n, unit) if &**unit == "px" => return Some(*n),
        Value::Number(n) => return (*n == 0.0).then_some(0.0),
        _ => {}
    }
    let leaf = |v: &Value| {
        let Value::Dim(n, unit) = v else { return None };
        let k = match &**unit {
            "px" => 1.0,
            "em" => u.em,
            "rem" => u.rem,
            "ex" | "ch" => u.em * 0.5,
            "lh" => u.em * 1.2,
            "rlh" => u.rem * 1.2,
            "pt" => 4.0 / 3.0,
            "pc" => 16.0,
            "in" => 96.0,
            "cm" => 96.0 / 2.54,
            "mm" => 96.0 / 25.4,
            "q" => 96.0 / 101.6,
            "vw" | "vi" | "dvw" | "svw" | "lvw" => u.view.0 / 100.0,
            "vh" | "vb" | "dvh" | "svh" | "lvh" => u.view.1 / 100.0,
            "vmin" => u.view.0.min(u.view.1) / 100.0,
            "vmax" => u.view.0.max(u.view.1) / 100.0,
            _ => return None,
        };
        Some((n * k, Kind::Length))
    };
    math::eval(v, &leaf)
        .filter(|r| r.1 == Kind::Length)
        .map(|r| r.0)
}

fn number(o: &Operand) -> Option<f32> {
    match o {
        Operand::One(v) => math::eval_as(v, Kind::Number),
        Operand::Ratio(..) => None,
    }
}

fn ratio(o: &Operand) -> Option<f32> {
    let (a, b) = match o {
        Operand::One(v) => (math::eval_as(v, Kind::Number)?, 1.0),
        Operand::Ratio(a, b) => (
            math::eval_as(a, Kind::Number)?,
            math::eval_as(b, Kind::Number)?,
        ),
    };
    (a >= 0.0 && b >= 0.0).then(|| if b == 0.0 { f32::INFINITY } else { a / b })
}

/// Recurso de palavras: `all` são os valores que existem; `hits`, os que
/// valem agora; `on`, o resultado sem valor (`(hover)`).
fn words(tests: Tests, all: &[&str], hits: &[&str], on: bool) -> Tri {
    match tests {
        [] => on.into(),
        [(Cmp::Eq, Operand::One(Value::Ident(k)))] => {
            let k = k.to_ascii_lowercase();
            if all.contains(&&*k) {
                hits.contains(&&*k).into()
            } else {
                Tri::Unknown
            }
        }
        _ => Tri::Unknown,
    }
}

/// A tela que as páginas veem em `screen.width`/`height`.
const SCREEN: (f32, f32) = (1920.0, 1080.0);

fn media_feature(name: &str, tests: Tests, env: &MediaEnv) -> Tri {
    let view = (env.width, env.height);
    let units = Units {
        em: 16.0,
        rem: 16.0,
        view,
    };
    let len = |have: f32| range(have, tests, |o| length(o, units));
    let touch = device().is_some_and(|d| d.touch);
    let print = print_media();
    let screen = if device().is_some() { view } else { SCREEN };
    // Preferências do sistema que o Rush não lê: sempre "nenhuma".
    let none = |all: &[&str]| words(tests, all, &["none", "no-preference"], false);
    match name {
        "width" => len(env.width),
        "height" => len(env.height),
        "device-width" => len(screen.0),
        "device-height" => len(screen.1),
        "aspect-ratio" => range(env.width / env.height.max(1.0), tests, ratio),
        "device-aspect-ratio" => range(screen.0 / screen.1, tests, ratio),
        "orientation" => {
            let now = if env.height >= env.width {
                "portrait"
            } else {
                "landscape"
            };
            words(tests, &["portrait", "landscape"], &[now], true)
        }
        "prefers-color-scheme" => {
            let now = if env.dark { "dark" } else { "light" };
            words(tests, &["light", "dark"], &[now], true)
        }
        "prefers-reduced-motion" => {
            let on = crate::prefers_reduced_motion();
            let now = if on { "reduce" } else { "no-preference" };
            words(tests, &["reduce", "no-preference"], &[now], on)
        }
        "prefers-contrast" => {
            let now = crate::forced_colors().map(|c| crate::forced::preference(&c));
            let all = ["no-preference", "more", "less", "custom"];
            words(
                tests,
                &all,
                &[now.unwrap_or("no-preference")],
                now.is_some(),
            )
        }
        "prefers-reduced-transparency" | "prefers-reduced-data" => {
            none(&["no-preference", "reduce"])
        }
        "forced-colors" => {
            let on = crate::forced_colors().is_some();
            let now = if on { "active" } else { "none" };
            words(tests, &["none", "active"], &[now], on)
        }
        "inverted-colors" => none(&["none", "inverted"]),
        "hover" | "any-hover" => {
            let now = if touch || print { "none" } else { "hover" };
            words(tests, &["none", "hover"], &[now], now != "none")
        }
        "pointer" | "any-pointer" => {
            let now = match (print, touch) {
                (true, _) => "none",
                (_, true) => "coarse",
                _ => "fine",
            };
            words(tests, &["none", "coarse", "fine"], &[now], now != "none")
        }
        "display-mode" => {
            let all = [
                "browser",
                "fullscreen",
                "standalone",
                "minimal-ui",
                "window-controls-overlay",
                "picture-in-picture",
            ];
            words(tests, &all, &["browser"], true)
        }
        "scripting" => {
            let on = crate::scripting();
            let now = if on { "enabled" } else { "none" };
            words(tests, &["none", "initial-only", "enabled"], &[now], on)
        }
        "update" => {
            let now = if print { "none" } else { "fast" };
            words(tests, &["none", "slow", "fast"], &[now], !print)
        }
        "overflow-block" => {
            let now = if print { "paged" } else { "scroll" };
            words(tests, &["none", "scroll", "paged"], &[now], true)
        }
        "overflow-inline" => {
            let now = if print { "none" } else { "scroll" };
            words(tests, &["none", "scroll"], &[now], !print)
        }
        "color-gamut" | "video-color-gamut" => {
            words(tests, &["srgb", "p3", "rec2020"], &["srgb"], true)
        }
        "dynamic-range" | "video-dynamic-range" => {
            words(tests, &["standard", "high"], &["standard"], true)
        }
        // Bits por canal; a tela não é monocromática nem usa paleta.
        "color" => range(8.0, tests, number),
        "monochrome" | "color-index" | "grid" => range(0.0, tests, number),
        // `devicePixelRatio` é 1 fora do modo responsivo, e as consultas
        // dizem o mesmo.
        "resolution" => {
            let dpr = device().map_or(1.0, |d| d.dpr);
            range(dpr, tests, |o| match o {
                Operand::One(Value::Ident(k)) if k.eq_ignore_ascii_case("infinite") => {
                    Some(f32::INFINITY)
                }
                Operand::One(v) => math::eval_as(v, Kind::Resolution),
                Operand::Ratio(..) => None,
            })
        }
        "-webkit-device-pixel-ratio" => range(device().map_or(1.0, |d| d.dpr), tests, number),
        // O WebKit criou, os outros copiaram: há `transform` 3D.
        "-webkit-transform-3d" => range(1.0, tests, number),
        _ => Tri::Unknown,
    }
}

fn container_feature(name: &str, tests: Tests, env: &ContainerEnv) -> Tri {
    let units = Units {
        em: env.font_size,
        rem: env.root_font,
        view: env.viewport,
    };
    let len = |have: f32| range(have, tests, |o| length(o, units));
    match name {
        "width" | "inline-size" => len(env.width),
        "height" | "block-size" => len(env.height),
        "aspect-ratio" => range(env.width / env.height.max(1e-3), tests, ratio),
        "orientation" => {
            let now = if env.height >= env.width {
                "portrait"
            } else {
                "landscape"
            };
            words(tests, &["portrait", "landscape"], &[now], true)
        }
        _ => Tri::Unknown,
    }
}

// ------------------------------------------------------------- análise

fn trim(mut t: &[Token]) -> &[Token] {
    while let [Token::Whitespace, r @ ..] = t {
        t = r;
    }
    while let [r @ .., Token::Whitespace] = t {
        t = r;
    }
    t
}

/// Lista separada por vírgulas; uma consulta com erro nunca casa e não
/// derruba as outras. Vazia: vale para tudo.
pub(crate) fn parse_list(t: &[Token]) -> Vec<MediaQuery> {
    if trim(t).is_empty() {
        return Vec::new();
    }
    split(t, |x| *x == Token::Comma)
        .into_iter()
        .map(|q| query(trim(q)).unwrap_or_else(MediaQuery::never))
        .collect()
}

/// Texto normalizado de uma lista de media queries (CSSOM): minúsculas,
/// espaços no lugar e `not all` no lugar das que têm erro de sintaxe.
pub fn media_text(src: &str) -> String {
    let t = crate::tokenize(src);
    if trim(&t).is_empty() {
        return String::new();
    }
    let one = |q: &[Token]| match query(trim(q)) {
        Some(_) => tokens_text(trim(q)),
        None => "not all".into(),
    };
    let list: Vec<String> = split(&t, |x| *x == Token::Comma)
        .into_iter()
        .map(one)
        .collect();
    list.join(", ")
}

fn tokens_text(t: &[Token]) -> String {
    let mut out = String::new();
    for (i, x) in t.iter().enumerate() {
        let next = t.get(i + 1);
        match x {
            Token::Whitespace => {
                let tight = matches!(next, None | Some(Token::RParen | Token::Colon));
                if !tight && !out.ends_with([' ', '(']) {
                    out.push(' ');
                }
            }
            Token::Colon => out.push_str(": "),
            Token::LParen => out.push('('),
            Token::RParen => out.push(')'),
            Token::Function(f) => {
                out.push_str(f);
                out.push('(');
            }
            Token::Ident(s) if !s.starts_with("--") => out.push_str(&s.to_ascii_lowercase()),
            Token::Delim(c @ ('<' | '>' | '=')) => {
                if !out.ends_with([' ', '<', '>']) {
                    out.push(' ');
                }
                out.push(*c);
                if next != Some(&Token::Delim('=')) {
                    out.push(' ');
                }
            }
            Token::Delim('/') => {
                let gap = if out.ends_with(' ') { "/ " } else { " / " };
                out.push_str(gap);
            }
            x => out.push_str(&crate::values_to_css(&values_from_tokens(
                std::slice::from_ref(x),
            ))),
        }
    }
    out
}

/// Divide nos separadores fora de parênteses.
fn split(t: &[Token], sep: impl Fn(&Token) -> bool) -> Vec<&[Token]> {
    let mut out = Vec::new();
    let (mut depth, mut from) = (0i32, 0);
    for (i, x) in t.iter().enumerate() {
        match x {
            Token::Function(_) | Token::LParen | Token::LBracket | Token::LBrace => depth += 1,
            Token::RParen | Token::RBracket | Token::RBrace => depth -= 1,
            x if depth == 0 && sep(x) => {
                out.push(&t[from..i]);
                from = i + 1;
            }
            _ => {}
        }
    }
    out.push(&t[from..]);
    out
}

fn is_word(t: Option<&Token>, w: &str) -> bool {
    matches!(t, Some(Token::Ident(k)) if k.eq_ignore_ascii_case(w))
}

fn query(t: &[Token]) -> Option<MediaQuery> {
    if crate::too_deep(t) {
        return None;
    }
    let mut rest = t;
    let (mut not, mut only) = (false, false);
    if let Some(Token::Ident(k)) = rest.first() {
        let after = trim(&rest[1..]);
        // `not (…)` é uma condição; `not tela`, um tipo negado.
        if matches!(after.first(), Some(Token::Ident(_))) {
            not = k.eq_ignore_ascii_case("not");
            only = k.eq_ignore_ascii_case("only");
            if not || only {
                rest = after;
            }
        }
    }
    let Some(Token::Ident(k)) = rest.first() else {
        return Some(MediaQuery {
            not: false,
            media_type: None,
            cond: Some(condition(rest, false)?),
        });
    };
    let k = k.to_ascii_lowercase();
    if !(not || only) && k == "not" {
        return Some(MediaQuery {
            not: false,
            media_type: None,
            cond: Some(condition(rest, false)?),
        });
    }
    if matches!(&*k, "not" | "only" | "and" | "or" | "layer") {
        return None;
    }
    let after = trim(&rest[1..]);
    let cond = if after.is_empty() {
        None
    } else if is_word(after.first(), "and") {
        let c = condition(trim(&after[1..]), false)?;
        // Depois de um tipo não cabe `or` solto.
        if matches!(c, Cond::Or(_)) {
            return None;
        }
        Some(c)
    } else {
        return None;
    };
    Some(MediaQuery {
        not,
        media_type: Some(k.into()),
        cond,
    })
}

/// `not X`, `X and Y…` ou `X or Y…` (sem misturar os dois).
fn condition(t: &[Token], container: bool) -> Option<Cond> {
    let t = trim(t);
    if is_word(t.first(), "not") {
        let (c, rest) = in_parens(trim(&t[1..]), container)?;
        return trim(rest).is_empty().then(|| Cond::Not(Box::new(c)));
    }
    let (first, mut rest) = in_parens(t, container)?;
    let mut list = vec![first];
    let mut or = None;
    loop {
        rest = trim(rest);
        if rest.is_empty() {
            break;
        }
        let this = is_word(rest.first(), "or");
        if !this && !is_word(rest.first(), "and") || or.is_some_and(|o| o != this) {
            return None;
        }
        or = Some(this);
        let (c, r) = in_parens(trim(&rest[1..]), container)?;
        list.push(c);
        rest = r;
    }
    Some(match or {
        None => list.pop()?,
        Some(true) => Cond::Or(list),
        Some(false) => Cond::And(list),
    })
}

/// Um item entre parênteses (ou função) e o que sobra.
fn in_parens(t: &[Token], container: bool) -> Option<(Cond, &[Token])> {
    let func = match t.first()? {
        Token::LParen => None,
        Token::Function(f) => Some(f),
        _ => return None,
    };
    let mut depth = 0;
    let mut end = t.len();
    for (i, x) in t.iter().enumerate() {
        match x {
            Token::LParen | Token::Function(_) | Token::LBracket => depth += 1,
            Token::RParen | Token::RBracket => {
                depth -= 1;
                if depth == 0 {
                    end = i;
                    break;
                }
            }
            _ => {}
        }
    }
    let inner = trim(&t[1..end]);
    // O fim do texto fecha o que ficou aberto.
    let rest = t.get(end + 1..).unwrap_or(&[]);
    let c = match func {
        Some(f) if container && f.eq_ignore_ascii_case("style") => {
            style_condition(inner).unwrap_or(Cond::Unknown)
        }
        Some(_) => Cond::Unknown,
        None => {
            // `(` seguido de condição ou de recurso; outra coisa é válida
            // (gramática do futuro), mas desconhecida.
            let nested = is_word(inner.first(), "not")
                || matches!(inner.first(), Some(Token::LParen | Token::Function(_)))
                    && !matches!(inner.first(), Some(Token::Function(f)) if math::is_math(f));
            let c = if nested {
                condition(inner, container)
            } else {
                None
            };
            c.or_else(|| feature(inner)).unwrap_or(Cond::Unknown)
        }
    };
    Some((c, rest))
}

/// Dentro de `style()`: uma declaração ou uma condição entre parênteses.
fn style_condition(t: &[Token]) -> Option<Cond> {
    if matches!(t.first(), Some(Token::LParen)) || is_word(t.first(), "not") {
        return style_logic(t);
    }
    let Some(Token::Ident(name)) = t.first() else {
        return None;
    };
    // Só propriedades personalizadas, como nos outros navegadores.
    if !name.starts_with("--") {
        return None;
    }
    let rest = trim(&t[1..]);
    match rest.first() {
        None => Some(Cond::Style(name.clone(), None)),
        Some(Token::Colon) => Some(Cond::Style(
            name.clone(),
            Some(values_from_tokens(&rest[1..])),
        )),
        _ => None,
    }
}

fn style_logic(t: &[Token]) -> Option<Cond> {
    // Troca cada `( … )` por `style( … )` e usa a gramática comum.
    let mut out = Vec::with_capacity(t.len());
    let mut depth = 0;
    for x in t {
        match x {
            Token::LParen if depth == 0 => {
                depth += 1;
                out.push(Token::Function("style".into()));
                continue;
            }
            Token::LParen | Token::Function(_) => depth += 1,
            Token::RParen => depth -= 1,
            _ => {}
        }
        out.push(x.clone());
    }
    condition(&out, true)
}

/// Dois-pontos ou comparação no nível de fora de um recurso.
fn operator(t: &[Token], i: usize) -> Option<(Cmp, usize)> {
    let eq = t.get(i + 1) == Some(&Token::Delim('='));
    Some(match t.get(i)? {
        Token::Delim('<') if eq => (Cmp::Le, 2),
        Token::Delim('<') => (Cmp::Lt, 1),
        Token::Delim('>') if eq => (Cmp::Ge, 2),
        Token::Delim('>') => (Cmp::Gt, 1),
        Token::Delim('=') => (Cmp::Eq, 1),
        _ => return None,
    })
}

fn operand(t: &[Token]) -> Option<Operand> {
    let mut v = values_from_tokens(t);
    match v.len() {
        1 => Some(Operand::One(v.remove(0))),
        3 if v[1] == Value::Slash => {
            let b = v.pop()?;
            Some(Operand::Ratio(v.remove(0), b))
        }
        _ => None,
    }
}

fn feature_name(t: &[Token]) -> Option<String> {
    match trim(t) {
        [Token::Ident(n)] => Some(n.to_ascii_lowercase()),
        _ => None,
    }
}

/// Recursos que aceitam comparações (e os prefixos `min-`/`max-`).
fn is_range(name: &str) -> bool {
    matches!(
        name,
        "width"
            | "height"
            | "inline-size"
            | "block-size"
            | "aspect-ratio"
            | "device-width"
            | "device-height"
            | "device-aspect-ratio"
            | "color"
            | "color-index"
            | "monochrome"
            | "resolution"
            | "-webkit-device-pixel-ratio"
    )
}

fn feature(t: &[Token]) -> Option<Cond> {
    let t = trim(t);
    if let Some(n) = feature_name(t) {
        return Some(Cond::Feature(n.into(), Vec::new()));
    }
    let parts = split(t, |x| *x == Token::Colon);
    if let [name, value] = parts[..] {
        let name = feature_name(name)?;
        let value = operand(value)?;
        let (webkit, bare) = match name.strip_prefix("-webkit-") {
            Some(b) => ("-webkit-", b),
            None => ("", &*name),
        };
        let bound = [("min-", Cmp::Ge), ("max-", Cmp::Le)]
            .into_iter()
            .find_map(|(p, c)| Some((format!("{webkit}{}", bare.strip_prefix(p)?), c)));
        return Some(match bound {
            Some((n, c)) if is_range(&n) => Cond::Feature(n.into(), vec![(c, value)]),
            Some(_) => Cond::Unknown,
            None => Cond::Feature(name.into(), vec![(Cmp::Eq, value)]),
        });
    }
    // Faixas: `nome op valor`, `valor op nome`, `valor op nome op valor`.
    let mut pieces = Vec::new();
    let mut ops = Vec::new();
    let (mut depth, mut from, mut i) = (0, 0, 0);
    while i < t.len() {
        match &t[i] {
            Token::LParen | Token::Function(_) => depth += 1,
            Token::RParen => depth -= 1,
            _ if depth == 0 => {
                if let Some((op, n)) = operator(t, i) {
                    pieces.push(&t[from..i]);
                    ops.push(op);
                    i += n;
                    from = i;
                    continue;
                }
            }
            _ => {}
        }
        i += 1;
    }
    pieces.push(&t[from..]);
    let named = |t: &[Token]| feature_name(t).filter(|n| is_range(n));
    match (&pieces[..], &ops[..]) {
        ([a, b], [op]) => {
            if let Some(n) = named(a) {
                return Some(Cond::Feature(n.into(), vec![(*op, operand(b)?)]));
            }
            let n = named(b)?;
            Some(Cond::Feature(n.into(), vec![(op.flip(), operand(a)?)]))
        }
        ([a, n, b], [x, y]) => {
            let up = |c: &Cmp| matches!(c, Cmp::Lt | Cmp::Le);
            let down = |c: &Cmp| matches!(c, Cmp::Gt | Cmp::Ge);
            if !(up(x) && up(y) || down(x) && down(y)) {
                return None;
            }
            Some(Cond::Feature(
                named(n)?.into(),
                vec![(x.flip(), operand(a)?), (*y, operand(b)?)],
            ))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{parse_media_attr, tokenize};

    const ENV: MediaEnv = MediaEnv {
        width: 1280.0,
        height: 800.0,
        dark: false,
    };

    #[test]
    fn media_conditions() {
        for (q, want) in [
            ("(min-width:600px) or (min-width:9000px)", true),
            ("(min-width:9000px) or (min-width:600px)", true),
            ("not (min-width:9000px)", true),
            ("not (min-width:600px)", false),
            ("(width > 1280px)", false),
            ("(width < 1280px)", false),
            ("(width >= 1280px)", true),
            ("(width <= 1280px)", true),
            ("(400px <= width <= 2000px)", true),
            ("(400px < width < 1280px)", false),
            ("(2000px > width > 400px)", true),
            ("(400px < width)", true),
            ("(1280px = width)", true),
            ("(width = 1280px)", true),
            ("((min-width:600px) and (max-width:2000px))", true),
            ("(min-width:600px) and (not (min-width:9000px))", true),
            (
                "((min-width:9000px) or (height > 10px)) and (width > 1px)",
                true,
            ),
            ("(min-aspect-ratio:1/1)", true),
            ("(max-aspect-ratio:16/9)", true),
            ("(aspect-ratio > 1)", true),
            ("(aspect-ratio: 8/5)", true),
            ("(orientation:landscape)", true),
            ("(prefers-contrast:more)", false),
            ("(prefers-contrast:no-preference)", true),
            ("(prefers-contrast)", false),
            ("(forced-colors:none)", true),
            ("(forced-colors:active)", false),
            ("(color)", true),
            ("(min-color:8)", true),
            ("(monochrome)", false),
            ("(display-mode:browser)", true),
            ("(display-mode:standalone)", false),
            ("(any-hover:hover)", true),
            ("(any-pointer:coarse)", false),
            ("(color-gamut:srgb)", true),
            ("(color-gamut:p3)", false),
            ("(update:fast)", true),
            ("(dynamic-range:standard)", true),
            ("(dynamic-range:high)", false),
            ("(inverted-colors:none)", true),
            ("(prefers-reduced-transparency:no-preference)", true),
            ("(min-resolution:.001dpcm)", true),
            ("(resolution:1x)", true),
            ("(min-width:calc(600px + 1em))", true),
            ("(calc(10px * 128) = width)", true),
            ("(max-width:79.99rem)", false),
            ("(min-width:80em)", true),
            ("(max-width: 1279.98px)", false),
            ("print", false),
            ("screen and (min-width:1px)", true),
            ("ONLY Screen AND (Min-Width:1PX)", true),
            ("not print", true),
            ("not screen", false),
            ("tty", false),
            ("not tty", true),
            ("(device-width:1px)", false),
            ("(-webkit-min-device-pixel-ratio:0)", true),
            ("(-webkit-max-device-pixel-ratio:1)", true),
            ("(grid:0)", true),
            ("(overflow-block:scroll)", true),
            ("(min-width: 0)", true),
            ("(min-width: 1)", false),
        ] {
            let m = parse_media_attr(q).expect(q);
            assert_eq!(m.matches(&ENV), want, "{q}");
        }
    }

    #[test]
    fn normalized_text() {
        for (src, want) in [
            ("(min-width:600px)", "(min-width: 600px)"),
            (
                " SCREEN  and ( Min-Width :1px ),print",
                "screen and (min-width: 1px), print",
            ),
            ("(400px<=width<900px)", "(400px <= width < 900px)"),
            ("(400px <= width)", "(400px <= width)"),
            ("(aspect-ratio:16/9)", "(aspect-ratio: 16 / 9)"),
            ("(width<calc(10px + 1em))", "(width < calc(10px + 1em))"),
            ("screen and", "not all"),
            ("and, print", "not all, print"),
            ("", ""),
        ] {
            assert_eq!(media_text(src), want, "{src}");
        }
    }

    #[test]
    fn unknown_is_never_true() {
        for q in [
            "(foo:bar)",
            "not (foo:bar)",
            "not all and (foo:bar)",
            "all and (foo:bar)",
            "(hover: foo)",
            "not (hover: foo)",
            "not (min-hover: 1)",
            "foo(bar)",
            "not foo(bar)",
            "(min-width:1px) and (foo)",
            // Sintaxe inválida: `not all`.
            "(width > 1px) and (height > 1px) or (color)",
            "screen and (color) or (hover)",
            "and",
            "not",
            "(100px < width > 10px)",
            "(100px = width < 200px)",
            "screen (color)",
            "(min-width:1px) (color)",
            "or (color)",
        ] {
            let m = parse_media_attr(q).expect(q);
            assert!(!m.matches(&ENV), "{q}");
        }
        for q in [
            "(foo:bar) or (color)",
            "foo bar, screen",
            "(color), (",
            "not ((foo) and (min-width: 9000px))",
        ] {
            assert!(parse_media_attr(q).expect(q).matches(&ENV), "{q}");
        }
    }

    #[test]
    fn container_conditions() {
        let env = ContainerEnv {
            width: 200.0,
            height: 100.0,
            font_size: 20.0,
            root_font: 16.0,
            viewport: (1000.0, 500.0),
        };
        let var = |n: &str, v: Option<&[Value]>| {
            Some(n == "--t" && v.map_or(true, |v| *v == [Value::Ident("x".into())]))
        };
        let q = |s: &str| ContainerQuery::parse(&tokenize(s));
        for (s, want) in [
            ("(min-width:300px)", false),
            ("lado (min-width:150px)", true),
            ("(max-width:100px) or (min-width:200px)", true),
            ("not (min-width:300px)", true),
            ("(width < 200px)", false),
            ("(100px < inline-size <= 200px)", true),
            ("((min-width:100px) and (max-width:300px))", true),
            ("(min-width: 10em)", true),
            ("(width = 20vw)", true),
            ("(orientation: landscape)", true),
            ("(aspect-ratio = 2)", true),
            ("style(--t: x)", true),
            ("style(--t: y)", false),
            ("style(--t)", true),
            ("not style(--u)", true),
            ("style((--t: x) and (not (--u)))", true),
            ("style(color: red)", false),
            ("not style(color: red)", false),
            ("not (hover)", false),
            ("scroll-state(stuck: top)", false),
            ("barra", true),
        ] {
            assert_eq!(q(s).expect(s).matches(&env, &var), want, "{s}");
        }
        assert!(q("(min-width:1px) and").is_none());
        assert!(q("none (min-width:1px)").is_none());
        let n = q("(min-height: 1px) and style(--x)").unwrap().needs;
        assert!(n.block && n.style && !n.inline);
    }
}
