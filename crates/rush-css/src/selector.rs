//! Representação e parsing de seletores. O *matching* contra o DOM fica no
//! crate de estilo, que conhece as duas pontas.

use crate::tokenizer::Token;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Combinator {
    Descendant,
    Child,
    NextSibling,
    SubsequentSibling,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttrOp {
    Exists,
    Equals,
    Includes,
    DashMatch,
    Prefix,
    Suffix,
    Substring,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AttrSelector {
    pub name: Box<str>,
    pub op: AttrOp,
    pub value: Box<str>,
    pub case_insensitive: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Pseudo {
    FirstChild,
    LastChild,
    OnlyChild,
    FirstOfType,
    LastOfType,
    NthChild {
        a: i32,
        b: i32,
    },
    Link,
    Root,
    Empty,
    Not(Vec<Compound>),
    Is(Vec<Compound>),
    /// `:hover`: o elemento ou um descendente está sob o ponteiro. Quem
    /// calcula os estilos informa o estado (ver `rush-style`).
    Hover,
    /// `:active`: o botão do mouse está apertado no elemento ou num
    /// descendente (estado informado por quem calcula os estilos).
    Active,
    /// `:is()` / `:matches()` com seletores complexos (`:is(.group:hover *)`,
    /// a forma do `group-hover:` do Tailwind v4).
    Matches(Vec<Selector>),
    /// `:scope`: a raiz do `@scope` em volta (fora dele, qualquer elemento).
    Scope,
    /// `:host` e `:host(x)`: o host do shadow root em que a folha está.
    Host(Option<Vec<Compound>>),
    /// `:host-context(x)`: o host, se ele ou um ancestral casa `x`.
    HostContext(Vec<Compound>),
    /// `:where()`: como `Matches`, sem especificidade.
    Where(Vec<Selector>),
    /// `:not()` com seletores complexos.
    NotMatches(Vec<Selector>),
    /// `:nth-child(An+B of S)`, `:nth-last-child()`, `:nth-of-type()`,
    /// `:nth-last-of-type()`.
    Nth(Box<Nth>),
    /// `:has()`: algum elemento na relação indicada (descendente, filho,
    /// irmão seguinte, irmãos seguintes) casa o seletor.
    Has(Vec<(Combinator, Selector)>),
    /// `:focus`: o elemento tem o foco (estado informado por quem calcula os
    /// estilos, como o do hover).
    Focus,
    /// `:focus-visible`: foco que deve ser mostrado (teclado, campos de texto).
    FocusVisible,
    /// `:focus-within`: o elemento ou um descendente tem o foco.
    FocusWithin,
    /// `:checked` (atributo `checked` de checkbox/radio, `selected` de option).
    Checked,
    /// `:disabled` / `:enabled` (o booleano é "desabilitado").
    Disabled(bool),
    /// `:placeholder-shown`: campo vazio com `placeholder`.
    PlaceholderShown,
    /// `:required` / `:optional` (o booleano é "obrigatório").
    Required(bool),
    /// `:read-only` / `:read-write` (o booleano é "só leitura").
    ReadOnly(bool),
    /// `:in-range` / `:out-of-range` (o booleano é "dentro dos limites").
    InRange(bool),
    /// `:popover-open`: popover aberto por `showPopover()`.
    PopoverOpen,
    /// `:modal`: diálogo aberto por `showModal()` ou elemento em tela cheia.
    Modal,
    /// `:fullscreen`: elemento em tela cheia (`requestFullscreen()`).
    Fullscreen,
    /// `:target`: o elemento do `#fragmento` do endereço.
    Target,
    /// `:defined`: o componente já foi registrado (o que não é componente
    /// sempre está).
    Defined,
    /// `:valid` / `:invalid` (o booleano é "válido").
    Valid(bool),
    /// `:user-valid` / `:user-invalid`: só depois que a pessoa mexeu.
    UserValid(bool),
    /// `:indeterminate`.
    Indeterminate,
    /// `:default`.
    Default,
    /// `:lang()`: faixas de idioma.
    Lang(Vec<Box<str>>),
    /// `:dir()`: `ltr`, `rtl` ou um nome futuro, que não casa.
    Dir(Box<str>),
    /// Válido, mas nunca casa: o que o Rush ainda não tem (`:autofill`) ou
    /// não revela (`:visited`). Com o nome, sem os dois-pontos.
    Never(Box<str>),
}

impl Pseudo {
    /// Depende da posição entre os irmãos ou dos filhos.
    pub fn structural(&self) -> bool {
        matches!(
            self,
            Pseudo::FirstChild
                | Pseudo::LastChild
                | Pseudo::OnlyChild
                | Pseudo::FirstOfType
                | Pseudo::LastOfType
                | Pseudo::NthChild { .. }
                | Pseudo::Nth(_)
                | Pseudo::Empty
        )
    }
}

/// O que `::part()` pede de quem está dentro do shadow root.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    /// Todas elas, em qualquer ordem.
    pub names: Vec<Box<str>>,
    /// As pseudo-classes e o pseudo-elemento que vêm depois.
    pub state: Compound,
}

fn langs_css(l: &[Box<str>]) -> String {
    let one = |l: &str| {
        let plain = l.starts_with(|c: char| c.is_ascii_alphabetic())
            && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
        match plain {
            true => l.to_string(),
            false => format!("\"{l}\""),
        }
    };
    l.iter().map(|l| one(l)).collect::<Vec<_>>().join(", ")
}

/// Argumentos das pseudo-classes `:nth-*`.
#[derive(Clone, Debug, PartialEq)]
pub struct Nth {
    pub a: i32,
    pub b: i32,
    /// Conta a partir do fim (`nth-last-*`).
    pub last: bool,
    /// Conta só irmãos da mesma tag (`*-of-type`).
    pub of_type: bool,
    /// `of S`: conta só irmãos que casam um destes seletores.
    pub of: Vec<Selector>,
}

impl Nth {
    /// A posição `n` (a partir de 1) satisfaz An+B?
    pub fn hits(&self, n: i32) -> bool {
        if self.a == 0 {
            n == self.b
        } else {
            let d = n - self.b;
            d % self.a == 0 && d / self.a >= 0
        }
    }
}

/// Pseudo-elemento no fim de um seletor (`::before`, `::marker`...).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PseudoElement {
    Before,
    After,
    Marker,
    Placeholder,
    Selection,
    FirstLine,
    FirstLetter,
    Backdrop,
    FileSelectorButton,
    /// `::-webkit-scrollbar`: só decide se a barra aparece.
    Scrollbar,
    /// `::-webkit-inner-spin-button`: as setas de `<input type="number">`.
    SpinButton,
    /// `::-webkit-calendar-picker-indicator`: o ícone dos campos de data.
    PickerIndicator,
    /// `::-webkit-progress-bar` e `::-webkit-progress-value`.
    ProgressBar,
    ProgressValue,
    /// `::-webkit-meter-bar` e `::-webkit-meter-optimum-value`.
    MeterBar,
    MeterValue,
    /// `::slotted(x)`: os nós que o `<slot>` recebeu e casam
    /// [`Compound::slotted`].
    Slotted,
    /// `::part(x)`: elementos do shadow root do host que têm a parte `x`
    /// ([`Compound::part`]).
    Part,
    /// Outros (`::-webkit-scrollbar-thumb`...): reconhecidos, nunca gerados.
    Other,
}

impl PseudoElement {
    /// `None`: não existe, e o seletor é inválido.
    fn parse(name: &str) -> Option<PseudoElement> {
        Some(match name.to_ascii_lowercase().as_str() {
            "before" => PseudoElement::Before,
            "after" => PseudoElement::After,
            "marker" => PseudoElement::Marker,
            "placeholder" | "-webkit-input-placeholder" => PseudoElement::Placeholder,
            "selection" => PseudoElement::Selection,
            "first-line" => PseudoElement::FirstLine,
            "first-letter" => PseudoElement::FirstLetter,
            "backdrop" => PseudoElement::Backdrop,
            "file-selector-button" | "-webkit-file-upload-button" => {
                PseudoElement::FileSelectorButton
            }
            "-webkit-scrollbar" => PseudoElement::Scrollbar,
            "-webkit-inner-spin-button" => PseudoElement::SpinButton,
            "-webkit-calendar-picker-indicator" => PseudoElement::PickerIndicator,
            "-webkit-progress-bar" => PseudoElement::ProgressBar,
            "-webkit-progress-value" => PseudoElement::ProgressValue,
            "-webkit-meter-bar" => PseudoElement::MeterBar,
            "-webkit-meter-optimum-value" => PseudoElement::MeterValue,
            // Os `-webkit-` desconhecidos também valem (Selectors 4 § 3.6.4).
            n if n.starts_with("-webkit-") => PseudoElement::Other,
            "cue"
            | "grammar-error"
            | "spelling-error"
            | "target-text"
            | "search-text"
            | "details-content"
            | "view-transition"
            | "scroll-marker"
            | "scroll-marker-group"
            | "column"
            | "checkmark"
            | "picker-icon" => PseudoElement::Other,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Compound {
    pub tag: Option<Box<str>>,
    pub id: Option<Box<str>>,
    pub classes: Vec<Box<str>>,
    pub attrs: Vec<AttrSelector>,
    pub pseudos: Vec<Pseudo>,
    /// Pseudo-elemento (só no último composto de um seletor).
    pub pseudo_element: Option<PseudoElement>,
    /// Argumento de `::slotted()`.
    pub slotted: Vec<Compound>,
    pub part: Option<Box<Part>>,
}

impl Compound {
    fn honored(&self) -> bool {
        self.pseudo_element != Some(PseudoElement::Other)
            && self.slotted.iter().all(Compound::honored)
            && self.part.iter().all(|p| p.state.honored())
            && self.pseudos.iter().all(|p| match p {
                Pseudo::Never(name) => &**name == "visited",
                Pseudo::Not(l) | Pseudo::Is(l) | Pseudo::HostContext(l) => {
                    l.iter().all(Compound::honored)
                }
                Pseudo::Host(l) => l.iter().flatten().all(Compound::honored),
                Pseudo::Matches(l) | Pseudo::Where(l) | Pseudo::NotMatches(l) => {
                    !l.is_empty() && l.iter().all(Selector::honored)
                }
                Pseudo::Has(l) => l.iter().all(|(_, s)| s.honored()),
                Pseudo::Nth(n) => n.of.iter().all(Selector::honored),
                _ => true,
            })
    }

    /// Fala do host do shadow root (`:host`): o único jeito de um seletor de
    /// dentro casar o host.
    pub fn wants_host(&self) -> bool {
        self.pseudos.iter().any(|p| match p {
            Pseudo::Host(_) | Pseudo::HostContext(_) => true,
            Pseudo::Is(l) => l.iter().any(Compound::wants_host),
            Pseudo::Matches(l) | Pseudo::Where(l) => l
                .iter()
                .any(|s| s.compounds.len() == 1 && s.subject().wants_host()),
            _ => false,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Selector {
    /// Da esquerda para a direita. `combinators[i]` liga `compounds[i]` a `compounds[i + 1]`.
    pub compounds: Vec<Compound>,
    pub combinators: Vec<Combinator>,
    pub specificity: u32,
}

impl Selector {
    /// O Rush faz tudo o que o seletor pede (`@supports selector()`)?
    pub(crate) fn honored(&self) -> bool {
        self.compounds.iter().all(Compound::honored)
    }

    pub fn subject(&self) -> &Compound {
        self.compounds.last().expect("seletor vazio")
    }

    /// O pseudo-elemento que o seletor estiliza (`None`: o próprio elemento).
    pub fn pseudo_element(&self) -> Option<PseudoElement> {
        self.subject().pseudo_element
    }

    /// Texto do seletor (para exibição: ferramentas de desenvolvedor).
    pub fn to_css(&self) -> String {
        let mut out = String::new();
        for (i, c) in self.compounds.iter().enumerate() {
            if i > 0 {
                out.push_str(match self.combinators.get(i - 1) {
                    Some(Combinator::Child) => " > ",
                    Some(Combinator::NextSibling) => " + ",
                    Some(Combinator::SubsequentSibling) => " ~ ",
                    _ => " ",
                });
            }
            c.write_css(&mut out);
        }
        out
    }
}

/// Identificador CSS com escapes (classes do Tailwind: `md\:flex`).
fn ident_css(s: &str, out: &mut String) {
    for (i, ch) in s.chars().enumerate() {
        let ok = ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || !ch.is_ascii();
        if !ok || (i == 0 && ch.is_ascii_digit()) {
            out.push('\\');
        }
        out.push(ch);
    }
}

fn list_css(list: &[Selector]) -> String {
    list.iter()
        .map(Selector::to_css)
        .collect::<Vec<_>>()
        .join(", ")
}

fn compounds_css(list: &[Compound]) -> String {
    let mut inner = Vec::new();
    for c in list {
        let mut t = String::new();
        c.write_css(&mut t);
        inner.push(t);
    }
    inner.join(", ")
}

fn nth_css(a: i32, b: i32) -> String {
    match (a, b) {
        (0, b) => b.to_string(),
        (2, 0) => "even".into(),
        (2, 1) => "odd".into(),
        (a, 0) => format!("{a}n"),
        (a, b) if b < 0 => format!("{a}n{b}"),
        (a, b) => format!("{a}n+{b}"),
    }
}

impl Compound {
    fn write_css(&self, out: &mut String) {
        let start = out.len();
        if let Some(t) = &self.tag {
            out.push_str(t);
        }
        if let Some(id) = &self.id {
            out.push('#');
            ident_css(id, out);
        }
        for c in &self.classes {
            out.push('.');
            ident_css(c, out);
        }
        for a in &self.attrs {
            out.push('[');
            out.push_str(&a.name);
            let op = match a.op {
                AttrOp::Exists => "",
                AttrOp::Equals => "=",
                AttrOp::Includes => "~=",
                AttrOp::DashMatch => "|=",
                AttrOp::Prefix => "^=",
                AttrOp::Suffix => "$=",
                AttrOp::Substring => "*=",
            };
            if !op.is_empty() {
                out.push_str(op);
                out.push('"');
                out.push_str(&a.value.replace('"', "\\\""));
                out.push('"');
                if a.case_insensitive {
                    out.push_str(" i");
                }
            }
            out.push(']');
        }
        for p in &self.pseudos {
            let s = match p {
                Pseudo::FirstChild => ":first-child".to_string(),
                Pseudo::LastChild => ":last-child".into(),
                Pseudo::OnlyChild => ":only-child".into(),
                Pseudo::FirstOfType => ":first-of-type".into(),
                Pseudo::LastOfType => ":last-of-type".into(),
                Pseudo::NthChild { a, b } => format!(":nth-child({})", nth_css(*a, *b)),
                Pseudo::Link => ":link".into(),
                Pseudo::Root => ":root".into(),
                Pseudo::Empty => ":empty".into(),
                Pseudo::Not(list) => {
                    let mut inner = Vec::new();
                    for c in list {
                        let mut t = String::new();
                        c.write_css(&mut t);
                        inner.push(t);
                    }
                    format!(":not({})", inner.join(", "))
                }
                Pseudo::Is(list) => {
                    let mut inner = Vec::new();
                    for c in list {
                        let mut t = String::new();
                        c.write_css(&mut t);
                        inner.push(t);
                    }
                    format!(":is({})", inner.join(", "))
                }
                Pseudo::Hover => ":hover".into(),
                Pseudo::Active => ":active".into(),
                Pseudo::Matches(l) => format!(":is({})", list_css(l)),
                Pseudo::Where(l) => format!(":where({})", list_css(l)),
                Pseudo::NotMatches(l) => format!(":not({})", list_css(l)),
                Pseudo::Nth(n) => {
                    let name = match (n.last, n.of_type) {
                        (false, false) => "nth-child",
                        (true, false) => "nth-last-child",
                        (false, true) => "nth-of-type",
                        (true, true) => "nth-last-of-type",
                    };
                    let of = if n.of.is_empty() {
                        String::new()
                    } else {
                        format!(" of {}", list_css(&n.of))
                    };
                    format!(":{name}({}{of})", nth_css(n.a, n.b))
                }
                Pseudo::Has(list) => {
                    let inner: Vec<String> = list
                        .iter()
                        .map(|(c, s)| {
                            let comb = match c {
                                Combinator::Child => "> ",
                                Combinator::NextSibling => "+ ",
                                Combinator::SubsequentSibling => "~ ",
                                Combinator::Descendant => "",
                            };
                            format!("{comb}{}", s.to_css())
                        })
                        .collect();
                    format!(":has({})", inner.join(", "))
                }
                Pseudo::Focus => ":focus".into(),
                Pseudo::FocusVisible => ":focus-visible".into(),
                Pseudo::FocusWithin => ":focus-within".into(),
                Pseudo::Checked => ":checked".into(),
                Pseudo::Disabled(true) => ":disabled".into(),
                Pseudo::Disabled(false) => ":enabled".into(),
                Pseudo::PlaceholderShown => ":placeholder-shown".into(),
                Pseudo::Required(true) => ":required".into(),
                Pseudo::Required(false) => ":optional".into(),
                Pseudo::ReadOnly(true) => ":read-only".into(),
                Pseudo::ReadOnly(false) => ":read-write".into(),
                Pseudo::InRange(true) => ":in-range".into(),
                Pseudo::InRange(false) => ":out-of-range".into(),
                Pseudo::PopoverOpen => ":popover-open".into(),
                Pseudo::Modal => ":modal".into(),
                Pseudo::Fullscreen => ":fullscreen".into(),
                Pseudo::Defined => ":defined".into(),
                Pseudo::Valid(true) => ":valid".into(),
                Pseudo::Valid(false) => ":invalid".into(),
                Pseudo::UserValid(true) => ":user-valid".into(),
                Pseudo::UserValid(false) => ":user-invalid".into(),
                Pseudo::Indeterminate => ":indeterminate".into(),
                Pseudo::Default => ":default".into(),
                Pseudo::Lang(l) => format!(":lang({})", langs_css(l)),
                Pseudo::Dir(d) => format!(":dir({d})"),
                Pseudo::Scope => ":scope".into(),
                Pseudo::Host(None) => ":host".into(),
                Pseudo::Host(Some(l)) => format!(":host({})", compounds_css(l)),
                Pseudo::HostContext(l) => format!(":host-context({})", compounds_css(l)),
                Pseudo::Target => ":target".into(),
                Pseudo::Never(name) => format!(":{name}"),
            };
            out.push_str(&s);
        }
        if let Some(pe) = self.pseudo_element {
            out.push_str(match pe {
                PseudoElement::Before => "::before",
                PseudoElement::After => "::after",
                PseudoElement::Marker => "::marker",
                PseudoElement::Placeholder => "::placeholder",
                PseudoElement::Selection => "::selection",
                PseudoElement::FirstLine => "::first-line",
                PseudoElement::FirstLetter => "::first-letter",
                PseudoElement::Backdrop => "::backdrop",
                PseudoElement::FileSelectorButton => "::file-selector-button",
                PseudoElement::Scrollbar => "::-webkit-scrollbar",
                PseudoElement::SpinButton => "::-webkit-inner-spin-button",
                PseudoElement::PickerIndicator => "::-webkit-calendar-picker-indicator",
                PseudoElement::ProgressBar => "::-webkit-progress-bar",
                PseudoElement::ProgressValue => "::-webkit-progress-value",
                PseudoElement::MeterBar => "::-webkit-meter-bar",
                PseudoElement::MeterValue => "::-webkit-meter-optimum-value",
                PseudoElement::Slotted => "::slotted",
                PseudoElement::Part => "::part",
                PseudoElement::Other => "::-pseudo",
            });
            if pe == PseudoElement::Slotted {
                out.push_str(&format!("({})", compounds_css(&self.slotted)));
            }
            if let Some(p) = &self.part {
                out.push_str(&format!("({})", p.names.join(" ")));
                if p.state != Compound::default() {
                    p.state.write_css(out);
                }
            }
        }
        if out.len() == start {
            out.push('*');
        }
    }
}

fn spec_of(c: &Compound) -> (u32, u32, u32) {
    let mut a = c.id.is_some() as u32;
    let mut b = (c.classes.len() + c.attrs.len()) as u32;
    let mut t = c.tag.is_some() as u32 + c.pseudo_element.is_some() as u32;
    if let Some(best) = c.slotted.iter().map(spec_of).max() {
        a += best.0;
        b += best.1;
        t += best.2;
    }
    if let Some(p) = &c.part {
        let inner = spec_of(&p.state);
        a += inner.0;
        b += inner.1;
        t += inner.2;
    }
    for p in &c.pseudos {
        match p {
            Pseudo::Not(list) | Pseudo::Is(list) => {
                let best = list.iter().map(spec_of).max().unwrap_or((0, 0, 0));
                a += best.0;
                b += best.1;
                t += best.2;
            }
            Pseudo::Where(_) => {}
            Pseudo::Matches(list) | Pseudo::NotMatches(list) => {
                let best = list.iter().map(|s| s.specificity).max().unwrap_or(0);
                a += best >> 20;
                b += (best >> 10) & 1023;
                t += best & 1023;
            }
            Pseudo::Has(list) => {
                let best = list.iter().map(|s| s.1.specificity).max().unwrap_or(0);
                a += best >> 20;
                b += (best >> 10) & 1023;
                t += best & 1023;
            }
            Pseudo::Nth(n) => {
                let best = n.of.iter().map(|s| s.specificity).max().unwrap_or(0);
                a += best >> 20;
                b += 1 + ((best >> 10) & 1023);
                t += best & 1023;
            }
            Pseudo::Host(Some(list)) | Pseudo::HostContext(list) => {
                let best = list.iter().map(spec_of).max().unwrap_or((0, 0, 0));
                a += best.0;
                b += 1 + best.1;
                t += best.2;
            }
            _ => b += 1,
        }
    }
    (a, b, t)
}

/// Analisa uma lista de seletores separados por vírgula. Um inválido
/// invalida a lista: `None`.
pub fn parse_selector_list(tokens: &[Token]) -> Option<Vec<Selector>> {
    if crate::too_deep(tokens) {
        return None;
    }
    split_commas(tokens).map(read_selector).collect()
}

pub(crate) fn split_commas(tokens: &[Token]) -> impl Iterator<Item = &[Token]> {
    let mut depth = 0i32;
    let mut parts = Vec::new();
    let mut start = 0;
    for (i, t) in tokens.iter().enumerate() {
        match t {
            Token::Function(_) | Token::LParen | Token::LBracket => depth += 1,
            Token::RParen | Token::RBracket => depth -= 1,
            Token::Comma if depth == 0 => {
                parts.push(&tokens[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&tokens[start..]);
    parts.into_iter()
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

/// Analisa um seletor. Aninhado demais é inválido.
pub fn parse_selector(tokens: &[Token]) -> Option<Selector> {
    (!crate::too_deep(tokens)).then(|| read_selector(tokens))?
}

/// O mesmo sem conferir a fundura, para quem já conferiu.
fn read_selector(tokens: &[Token]) -> Option<Selector> {
    let tokens = trim_ws(tokens);
    if tokens.is_empty() {
        return None;
    }
    let mut compounds = Vec::new();
    let mut combinators = Vec::new();
    let mut i = 0;
    let mut pending: Option<Combinator> = None;
    while i < tokens.len() {
        match &tokens[i] {
            Token::Whitespace => {
                if pending.is_none() && !compounds.is_empty() {
                    pending = Some(Combinator::Descendant);
                }
                i += 1;
            }
            Token::Delim(c @ ('>' | '+' | '~')) => {
                if compounds.is_empty() || pending.is_some_and(|p| p != Combinator::Descendant) {
                    return None;
                }
                pending = Some(match *c {
                    '>' => Combinator::Child,
                    '+' => Combinator::NextSibling,
                    _ => Combinator::SubsequentSibling,
                });
                i += 1;
            }
            _ => {
                let (comp, used) = parse_compound(&tokens[i..])?;
                if used == 0 {
                    return None;
                }
                if !compounds.is_empty() {
                    combinators.push(pending.take()?);
                }
                pending = None;
                compounds.push(comp);
                i += used;
            }
        }
    }
    if compounds.is_empty() || pending.is_some_and(|p| p != Combinator::Descendant) {
        return None;
    }
    // Pseudo-elemento só no sujeito.
    if compounds[..compounds.len() - 1]
        .iter()
        .any(|c: &Compound| c.pseudo_element.is_some())
    {
        return None;
    }
    let (a, b, c) = compounds
        .iter()
        .map(spec_of)
        .fold((0, 0, 0), |acc, s| (acc.0 + s.0, acc.1 + s.1, acc.2 + s.2));
    let specificity = (a.min(1023) << 20) | (b.min(1023) << 10) | c.min(1023);
    Some(Selector {
        compounds,
        combinators,
        specificity,
    })
}

/// Quantos tokens tem o prefixo de namespace que dispensa `@namespace`:
/// `*|a` (qualquer um) e `|a` (nenhum).
fn any_namespace(t: &[Token]) -> usize {
    match t {
        [Token::Delim('*'), Token::Delim('|'), Token::Delim('=') | Token::Whitespace, ..] => 0,
        [Token::Delim('*'), Token::Delim('|'), ..] => 2,
        [Token::Delim('|'), ..] => 1,
        _ => 0,
    }
}

/// Analisa um seletor composto; retorna quantos tokens consumiu.
fn parse_compound(t: &[Token]) -> Option<(Compound, usize)> {
    let mut c = Compound::default();
    let mut i = any_namespace(t);
    match t.get(i) {
        Some(Token::Ident(n)) => {
            c.tag = Some(n.to_ascii_lowercase().into());
            i += 1;
        }
        Some(Token::Delim('*')) => i += 1,
        // `*|` sozinho não é nada.
        _ if i > 0 => return None,
        _ => {}
    }
    while i < t.len() {
        match &t[i] {
            Token::Hash(h) => {
                c.id = Some(h.clone());
                i += 1;
            }
            Token::Delim('.') => match t.get(i + 1) {
                Some(Token::Ident(n)) => {
                    c.classes.push(n.clone());
                    i += 2;
                }
                _ => return None,
            },
            Token::LBracket => {
                // O fim do texto fecha o que ficou aberto.
                let end = t[i..].iter().position(|x| *x == Token::RBracket);
                let end = end.map_or(t.len(), |k| k + i);
                c.attrs.push(parse_attr(&t[i + 1..end])?);
                i = end + 1;
            }
            Token::Colon => {
                let element = t.get(i + 1) == Some(&Token::Colon);
                let j = if element { i + 2 } else { i + 1 };
                match t.get(j) {
                    Some(Token::Ident(n)) => {
                        // Formas antigas com um só `:` (`:before`).
                        let legacy = !element
                            && matches!(
                                n.to_ascii_lowercase().as_str(),
                                "before" | "after" | "first-line" | "first-letter"
                            );
                        if element || legacy {
                            let pe = PseudoElement::parse(n)?;
                            if c.pseudo_element.is_some() {
                                // `::before::marker`: existe, mas o Rush não gera.
                                c.pseudos.push(Pseudo::Never(format!(":{n}").into()));
                            } else {
                                c.pseudo_element = Some(pe);
                            }
                        } else if c.pseudo_element.is_some() {
                            // Depois do pseudo-elemento só estados (`::before:hover`).
                            match simple_pseudo(n)? {
                                p @ (Pseudo::Hover
                                | Pseudo::Active
                                | Pseudo::Focus
                                | Pseudo::FocusVisible) => c.pseudos.push(p),
                                _ => c.pseudos.push(Pseudo::Never(n.to_ascii_lowercase().into())),
                            }
                        } else {
                            c.pseudos.push(simple_pseudo(n)?);
                        }
                        i = j + 1;
                    }
                    Some(Token::Function(f)) => {
                        let close = matching_paren(t, j + 1).unwrap_or(t.len());
                        let args = &t[j + 1..close];
                        if element && f.eq_ignore_ascii_case("slotted") {
                            c.slotted = compound_list(args)?;
                            c.pseudo_element = Some(PseudoElement::Slotted);
                        } else if element && &**f == "part" {
                            if c.pseudo_element.is_some() {
                                return None;
                            }
                            let (part, used) = parse_part(args, &t[t.len().min(close + 1)..])?;
                            c.part = Some(Box::new(part));
                            c.pseudo_element = Some(PseudoElement::Part);
                            i = t.len().min(close + 1) + used;
                            break;
                        } else if element {
                            if !ELEMENT_FUNCTIONS.contains(&&**f) {
                                return None;
                            }
                            c.pseudo_element = Some(PseudoElement::Other);
                        } else {
                            c.pseudos.push(func_pseudo(f, args)?);
                        }
                        i = close + 1;
                    }
                    _ => return None,
                }
            }
            _ => break,
        }
    }
    Some((c, i))
}

/// `::part(a b)` e o que vem colado depois (`:hover`, `::before`).
fn parse_part(args: &[Token], after: &[Token]) -> Option<(Part, usize)> {
    let mut names = Vec::new();
    for t in args {
        match t {
            Token::Ident(n) => names.push(n.clone()),
            Token::Whitespace => {}
            _ => return None,
        }
    }
    let (state, used) = match after.first() {
        Some(Token::Colon) => parse_compound(after)?,
        _ => (Compound::default(), 0),
    };
    // Só estados: a parte não mostra a estrutura de onde está.
    let shape = !state.classes.is_empty()
        || !state.attrs.is_empty()
        || state.id.is_some()
        || matches!(
            state.pseudo_element,
            Some(PseudoElement::Part | PseudoElement::Slotted)
        )
        || state.pseudos.iter().any(Pseudo::structural);
    (!names.is_empty() && !shape).then_some((Part { names, state }, used))
}

/// Onde fecha o parêntese aberto logo antes de `from`.
pub(crate) fn matching_paren(t: &[Token], from: usize) -> Option<usize> {
    let mut depth = 1;
    for (k, tok) in t.iter().enumerate().skip(from) {
        match tok {
            Token::Function(_) | Token::LParen => depth += 1,
            Token::RParen => {
                depth -= 1;
                if depth == 0 {
                    return Some(k);
                }
            }
            _ => {}
        }
    }
    None
}

/// Pseudo-elementos com argumento que o Rush reconhece e não gera.
const ELEMENT_FUNCTIONS: &[&str] = &[
    "highlight",
    "cue",
    "picker",
    "scroll-button",
    "view-transition-group",
    "view-transition-image-pair",
    "view-transition-old",
    "view-transition-new",
];

/// Pseudo-classes que existem e aqui nunca casam: estados que o Rush não
/// tem, os das partes da barra de rolagem e os das legendas de vídeo.
const NEVER: &[&str] = &[
    "visited",
    "autofill",
    "-webkit-autofill",
    "open",
    "playing",
    "paused",
    "seeking",
    "stalled",
    "buffering",
    "muted",
    "volume-locked",
    "picture-in-picture",
    "active-view-transition",
    "target-current",
    "has-slotted",
    "past",
    "future",
    "window-inactive",
    "horizontal",
    "vertical",
    "start",
    "end",
    "increment",
    "decrement",
    "single-button",
    "double-button",
    "no-button",
    "corner-present",
    "-webkit-full-screen-ancestor",
    "-webkit-full-page-media",
    "-webkit-drag",
];

/// `None`: a pseudo-classe não existe, e o seletor é inválido.
fn simple_pseudo(name: &str) -> Option<Pseudo> {
    let name = name.to_ascii_lowercase();
    Some(match name.as_str() {
        "first-child" => Pseudo::FirstChild,
        "last-child" => Pseudo::LastChild,
        "only-child" => Pseudo::OnlyChild,
        "first-of-type" => Pseudo::FirstOfType,
        "last-of-type" => Pseudo::LastOfType,
        "link" | "any-link" | "-webkit-any-link" => Pseudo::Link,
        "root" => Pseudo::Root,
        "empty" => Pseudo::Empty,
        "hover" => Pseudo::Hover,
        "active" => Pseudo::Active,
        "focus" => Pseudo::Focus,
        "focus-visible" => Pseudo::FocusVisible,
        "focus-within" => Pseudo::FocusWithin,
        "checked" => Pseudo::Checked,
        "target" => Pseudo::Target,
        "disabled" => Pseudo::Disabled(true),
        "enabled" => Pseudo::Disabled(false),
        "placeholder-shown" => Pseudo::PlaceholderShown,
        "required" => Pseudo::Required(true),
        "optional" => Pseudo::Required(false),
        "read-only" => Pseudo::ReadOnly(true),
        "read-write" => Pseudo::ReadOnly(false),
        "in-range" => Pseudo::InRange(true),
        "out-of-range" => Pseudo::InRange(false),
        "popover-open" => Pseudo::PopoverOpen,
        "modal" => Pseudo::Modal,
        "fullscreen" | "-webkit-full-screen" => Pseudo::Fullscreen,
        "defined" => Pseudo::Defined,
        "valid" => Pseudo::Valid(true),
        "invalid" => Pseudo::Valid(false),
        "user-valid" => Pseudo::UserValid(true),
        "user-invalid" => Pseudo::UserValid(false),
        "indeterminate" => Pseudo::Indeterminate,
        "default" => Pseudo::Default,
        "scope" => Pseudo::Scope,
        "host" => Pseudo::Host(None),
        "only-of-type" => Pseudo::Nth(Box::new(Nth {
            a: 0,
            b: 0,
            last: false,
            of_type: true,
            of: Vec::new(),
        })),
        n if NEVER.contains(&n) => Pseudo::Never(name.into()),
        _ => return None,
    })
}

/// Lista de compostos simples (`a, .b[c]`); `None` se algum tem combinador
/// ou pseudo-elemento.
fn compound_list(args: &[Token]) -> Option<Vec<Compound>> {
    let mut out = Vec::new();
    for part in split_commas(args) {
        let part = trim_ws(part);
        let (c, used) = parse_compound(part)?;
        if used != part.len() || used == 0 || c.pseudo_element.is_some() {
            return None;
        }
        out.push(c);
    }
    Some(out)
}

/// A lista só com compostos, se nenhum seletor tem combinador (casar é mais
/// barato). Quem chama lê os argumentos uma vez só: ler de novo a cada nível
/// dobraria o trabalho de `:not(:not(...))`.
fn simple(list: Vec<Selector>) -> Result<Vec<Compound>, Vec<Selector>> {
    if list.iter().any(|s| s.compounds.len() != 1) {
        return Err(list);
    }
    Ok(list.into_iter().flat_map(|s| s.compounds).collect())
}

fn func_pseudo(name: &str, args: &[Token]) -> Option<Pseudo> {
    let compounds = compound_list;
    // Pseudo-elementos não valem dentro de pseudo-classes.
    let plain = |p: &[Token]| read_selector(p).filter(|s| s.pseudo_element().is_none());
    let complex = |args: &[Token]| -> Option<Vec<Selector>> {
        let parts: Vec<&[Token]> = split_commas(args).collect();
        let list: Vec<Selector> = parts.iter().filter_map(|p| plain(p)).collect();
        (!list.is_empty() && list.len() == parts.len()).then_some(list)
    };
    // `:is()` e `:where()` ignoram só os seletores inválidos da lista.
    let forgiving =
        |args: &[Token]| -> Vec<Selector> { split_commas(args).filter_map(plain).collect() };
    Some(match name {
        "not" => match simple(complex(args)?) {
            Ok(c) => Pseudo::Not(c),
            Err(l) => Pseudo::NotMatches(l),
        },
        "host" => Pseudo::Host(Some(compounds(args)?)),
        "host-context" => Pseudo::HostContext(compounds(args)?),
        "where" => Pseudo::Where(forgiving(args)),
        "is" | "matches" | "-webkit-any" => {
            let l = forgiving(args);
            if l.len() < split_commas(args).count() {
                return Some(Pseudo::Matches(l));
            }
            match simple(l) {
                Ok(c) => Pseudo::Is(c),
                Err(l) => Pseudo::Matches(l),
            }
        }
        "nth-child" | "nth-last-child" | "nth-of-type" | "nth-last-of-type" => {
            let args = trim_ws(args);
            // `An+B of S` (só nos `nth-*-child`).
            let of_at = args
                .iter()
                .position(|t| matches!(t, Token::Ident(w) if w.eq_ignore_ascii_case("of")));
            let (nth, of) = match of_at {
                Some(k) if !name.ends_with("of-type") => (&args[..k], complex(&args[k + 1..])?),
                _ => (args, Vec::new()),
            };
            let (a, b) = parse_nth(trim_ws(nth))?;
            if name == "nth-child" && of.is_empty() {
                Pseudo::NthChild { a, b }
            } else {
                Pseudo::Nth(Box::new(Nth {
                    a,
                    b,
                    last: name.starts_with("nth-last"),
                    of_type: name.ends_with("of-type"),
                    of,
                }))
            }
        }
        "has" => {
            let mut list = Vec::new();
            for part in split_commas(args) {
                let part = trim_ws(part);
                let (comb, rest) = match part.first() {
                    Some(Token::Delim('>')) => (Combinator::Child, &part[1..]),
                    Some(Token::Delim('+')) => (Combinator::NextSibling, &part[1..]),
                    Some(Token::Delim('~')) => (Combinator::SubsequentSibling, &part[1..]),
                    _ => (Combinator::Descendant, part),
                };
                let s = read_selector(rest).filter(|s| s.pseudo_element().is_none())?;
                list.push((comb, s));
            }
            Pseudo::Has(list)
        }
        "lang" => {
            let one = |p: &[Token]| match trim_ws(p) {
                [Token::Ident(l) | Token::Str(l)] => Some(l.clone()),
                // `*-CH` sem aspas.
                [Token::Delim('*')] => Some("*".into()),
                [Token::Delim('*'), Token::Ident(l)] if l.starts_with('-') => {
                    Some(format!("*{l}").into())
                }
                _ => None,
            };
            Pseudo::Lang(split_commas(args).map(one).collect::<Option<_>>()?)
        }
        "dir" => match trim_ws(args) {
            [Token::Ident(d)] => Pseudo::Dir(d.to_ascii_lowercase().into()),
            _ => return None,
        },
        "state" | "active-view-transition-type" => Pseudo::Never(format!("{name}()").into()),
        _ => return None,
    })
}

/// `odd`, `even`, `3`, `2n+1`, `-n+3`, `n`.
fn parse_nth(t: &[Token]) -> Option<(i32, i32)> {
    let text: String = t
        .iter()
        .map(|tok| match tok {
            Token::Ident(s) => s.to_string(),
            Token::Number(n) => format!("{:+}", *n as i32),
            Token::Dimension(n, u) => format!("{:+}{}", *n as i32, u),
            Token::Delim(c) => c.to_string(),
            _ => String::new(),
        })
        .collect::<String>()
        .to_ascii_lowercase();
    let s = text.trim_start_matches('+');
    match s {
        "odd" => return Some((2, 1)),
        "even" => return Some((2, 0)),
        _ => {}
    }
    if let Some(np) = s.find('n') {
        let a = match &s[..np] {
            "" => 1,
            "-" => -1,
            x => x.trim_start_matches('+').parse().ok()?,
        };
        let rest = s[np + 1..].replace("+", "");
        let b = if rest.is_empty() {
            0
        } else {
            rest.parse().ok()?
        };
        Some((a, b))
    } else {
        Some((0, s.parse().ok()?))
    }
}

fn parse_attr(t: &[Token]) -> Option<AttrSelector> {
    let t = trim_ws(t);
    let t = &t[any_namespace(t)..];
    let name = match t.first()? {
        Token::Ident(n) => n.to_ascii_lowercase(),
        _ => return None,
    };
    let rest = trim_ws(&t[1..]);
    if rest.is_empty() {
        return Some(AttrSelector {
            name: name.into(),
            op: AttrOp::Exists,
            value: "".into(),
            case_insensitive: false,
        });
    }
    let (op, rest) = match rest {
        [Token::Delim('='), r @ ..] => (AttrOp::Equals, r),
        [Token::Delim('~'), Token::Delim('='), r @ ..] => (AttrOp::Includes, r),
        [Token::Delim('|'), Token::Delim('='), r @ ..] => (AttrOp::DashMatch, r),
        [Token::Delim('^'), Token::Delim('='), r @ ..] => (AttrOp::Prefix, r),
        [Token::Delim('$'), Token::Delim('='), r @ ..] => (AttrOp::Suffix, r),
        [Token::Delim('*'), Token::Delim('='), r @ ..] => (AttrOp::Substring, r),
        _ => return None,
    };
    let rest = trim_ws(rest);
    let value: Box<str> = match rest.first()? {
        Token::Ident(v) | Token::Str(v) => v.clone(),
        _ => return None,
    };
    let case_insensitive = match trim_ws(&rest[1..]) {
        [] => false,
        [Token::Ident(f)] if f.eq_ignore_ascii_case("i") => true,
        [Token::Ident(f)] if f.eq_ignore_ascii_case("s") => false,
        _ => return None,
    };
    Some(AttrSelector {
        name: name.into(),
        op,
        value,
        case_insensitive,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokenizer::tokenize;

    fn sel(s: &str) -> Selector {
        parse_selector(&tokenize(s)).unwrap()
    }

    #[test]
    fn compound_and_combinators() {
        let s = sel("ul > li.item + li ~ a#x[href^=\"http\"]:first-child");
        assert_eq!(s.compounds.len(), 4);
        assert_eq!(
            s.combinators,
            [
                Combinator::Child,
                Combinator::NextSibling,
                Combinator::SubsequentSibling
            ]
        );
        let last = s.subject();
        assert_eq!(last.id.as_deref(), Some("x"));
        assert_eq!(last.attrs[0].op, AttrOp::Prefix);
        assert_eq!(last.pseudos, [Pseudo::FirstChild]);
    }

    #[test]
    fn the_end_of_the_text_closes_what_is_open() {
        for (open, whole) in [("a[href=\"x\"", "a[href=\"x\"]"), ("p:not(.a", "p:not(.a)")] {
            assert_eq!(sel(open), sel(whole), "{open}");
        }
        assert!(parse_selector(&tokenize("a[")).is_none());
        assert!(parse_selector(&tokenize("a:not(")).is_none());
    }

    #[test]
    fn selector_text_round_trip() {
        for src in [
            "div.a > p#b",
            "ul li:first-child + li",
            "a[href^=\"http\"]:hover",
            ".md\\:flex",
            "p::before",
            ":nth-child(3n+1)",
        ] {
            let sel = parse_selector(&crate::tokenize(src)).expect(src);
            assert_eq!(sel.to_css(), src);
        }
    }

    #[test]
    fn specificity() {
        assert_eq!(sel("p").specificity, 1);
        assert_eq!(sel(".a.b").specificity, 2 << 10);
        assert_eq!(sel("#i p.a").specificity, (1 << 20) | (1 << 10) | 1);
        assert_eq!(sel("a:not(.x)").specificity, (1 << 10) | 1);
    }

    #[test]
    fn descendant_and_list() {
        let list = parse_selector_list(&tokenize("div p, .a  .b , h1::before")).unwrap();
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].combinators, [Combinator::Descendant]);
        assert_eq!(list[2].pseudo_element(), Some(PseudoElement::Before));
        assert_eq!(list[2].specificity, 2, "tag + pseudo-elemento");
    }

    #[test]
    fn pseudo_elements_and_new_pseudo_classes() {
        assert_eq!(sel("p:after").pseudo_element(), Some(PseudoElement::After));
        assert_eq!(
            sel("::placeholder").pseudo_element(),
            Some(PseudoElement::Placeholder)
        );
        assert_eq!(
            sel("li::marker").pseudo_element(),
            Some(PseudoElement::Marker)
        );
        assert_eq!(
            sel("*::selection").pseudo_element(),
            Some(PseudoElement::Selection)
        );
        assert_eq!(
            sel("::-webkit-scrollbar").pseudo_element(),
            Some(PseudoElement::Scrollbar)
        );
        assert_eq!(
            sel("::-webkit-scrollbar-thumb").pseudo_element(),
            Some(PseudoElement::Other)
        );
        // Pseudo-elemento fora do sujeito: inválido.
        assert!(parse_selector(&tokenize("p::before span")).is_none());
        let s = sel("a::before:hover");
        assert_eq!(s.subject().pseudos, [Pseudo::Hover]);
        assert_eq!(
            sel("input:focus-visible").subject().pseudos,
            [Pseudo::FocusVisible]
        );
        let s = sel("div:has(> img, + p)");
        let Pseudo::Has(list) = &s.subject().pseudos[0] else {
            panic!("{s:?}");
        };
        assert_eq!(list[0].0, Combinator::Child);
        assert_eq!(list[1].0, Combinator::NextSibling);
        assert_eq!(s.specificity, 2, "div + o mais específico (img/p)");
        let s = sel("li:nth-child(2n+1 of .x)");
        let Pseudo::Nth(n) = &s.subject().pseudos[0] else {
            panic!("{s:?}");
        };
        assert_eq!(
            (n.a, n.b, n.last, n.of_type, n.of.len()),
            (2, 1, false, false, 1)
        );
        let s = sel("p:nth-last-of-type(2)");
        let Pseudo::Nth(n) = &s.subject().pseudos[0] else {
            panic!("{s:?}");
        };
        assert!(n.last && n.of_type && n.hits(2) && !n.hits(1));
    }

    #[test]
    fn hover_and_complex_is() {
        let s = sel("a:hover");
        assert_eq!(s.subject().pseudos, [Pseudo::Hover]);
        // `group-hover:` do Tailwind v4.
        let s = sel(".group-hover\\:x:is(:where(.group):hover *)");
        let Pseudo::Matches(list) = &s.subject().pseudos[0] else {
            panic!("{s:?}");
        };
        assert_eq!(list[0].compounds.len(), 2);
        assert_eq!(list[0].compounds[0].pseudos[1], Pseudo::Hover);
        assert_eq!(
            s.specificity,
            2 << 10,
            "classe + `:hover`; `:where()` não conta"
        );
        let s = sel("p:not(.a .b)");
        assert!(matches!(s.subject().pseudos[0], Pseudo::NotMatches(_)));
        assert_eq!(s.specificity, (2 << 10) | 1);
    }

    #[test]
    fn where_has_no_specificity_and_lists_are_forgiving() {
        assert_eq!(sel(":where([type=button])").specificity, 0);
        assert_eq!(sel(":where(.a, #b) p").specificity, 1);
        let s = sel(":where(a::before, .x)");
        assert!(matches!(&s.subject().pseudos[0], Pseudo::Where(l) if l.len() == 1));
        let s = sel(":is(a::before, .x .y)");
        assert!(matches!(&s.subject().pseudos[0], Pseudo::Matches(l) if l.len() == 1));
    }

    #[test]
    fn invalid_selectors() {
        for src in [
            "a, ",
            "a, :nada",
            "::nada",
            "a:hover()",
            "a > > b",
            "> a",
            "a >",
            "[a=1]",
            "[a=b c]",
            "[a=\"b\" x]",
            ":not()",
            ":has()",
            ":has(:nada)",
            "::-moz-selection",
            "a:-ms-input-placeholder",
            "#1a",
            ".1a",
            "a!",
            "svg|a",
        ] {
            assert_eq!(parse_selector_list(&tokenize(src)), None, "{src}");
        }
        for src in [
            "*|a, |b, [*|href], *|*",
            "[a|=b], [a=\"b\" s], [a = b i]",
            ":is(), :is(:nada, a), :where(::before)",
            "::-webkit-qualquer-coisa, a::before:hover, ::-webkit-scrollbar-thumb:horizontal",
            ":visited, :autofill, ::part(x), ::cue, p::first-line",
        ] {
            assert!(parse_selector_list(&tokenize(src)).is_some(), "{src}");
        }
    }

    #[test]
    fn nth() {
        assert_eq!(parse_nth(&tokenize("2n+1")), Some((2, 1)));
        assert_eq!(parse_nth(&tokenize("odd")), Some((2, 1)));
        assert_eq!(parse_nth(&tokenize("3")), Some((0, 3)));
        assert_eq!(parse_nth(&tokenize("-n+3")), Some((-1, 3)));
    }
}
