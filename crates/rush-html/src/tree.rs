//! Construtor de árvore (especificação HTML § 13.2.6): os modos de inserção,
//! os elementos de formatação ativos com a "adoption agency", o conteúdo de
//! tabela fora do lugar, `<template>` e o conteúdo SVG/MathML.
//!
//! O DOM que sai daqui tem de ser o mesmo dos outros navegadores nó a nó: o
//! React compara a árvore do servidor com a que ele espera e descarta tudo
//! quando um nó de texto ou um elemento a mais aparece.

use rush_dom::{Attr, Document, ElementData, NodeData, NodeId, Ns, ShadowInit, Special};

use crate::tokenizer::{Doctype, Raw, Token, Tokenizer};

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
enum Mode {
    Initial,
    BeforeHtml,
    BeforeHead,
    InHead,
    InHeadNoscript,
    AfterHead,
    InBody,
    Text,
    InTable,
    InTableText,
    InCaption,
    InColumnGroup,
    InTableBody,
    InRow,
    InCell,
    InTemplate,
    AfterBody,
    InFrameset,
    AfterFrameset,
    AfterAfterBody,
    AfterAfterFrameset,
}

/// Entrada da lista de elementos de formatação ativos.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Fmt {
    Marker,
    El(NodeId),
}

/// Elementos abertos que ainda descem um nível na árvore (o mesmo do Chrome).
const MAX_DEPTH: usize = 512;

/// Onde inserir: último filho de `parent`, ou antes de `before`.
struct Place {
    parent: NodeId,
    before: Option<NodeId>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Default,
    ListItem,
    Button,
    Table,
}

/// Opções do parser.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// Com scripts ligados, `<noscript>` guarda só texto.
    pub scripting: bool,
    /// Aceita `<template shadowrootmode>` (documentos e `setHTMLUnsafe`,
    /// nunca `innerHTML`).
    pub declarative_shadow: bool,
}

pub(crate) struct Builder {
    pub doc: Document,
    opts: Options,
    stack: Vec<NodeId>,
    fmt: Vec<Fmt>,
    mode: Mode,
    orig: Mode,
    templates: Vec<Mode>,
    head: Option<NodeId>,
    form: Option<NodeId>,
    /// Elemento de contexto do parse de fragmento.
    context: Option<ElementData>,
    frameset_ok: bool,
    foster: bool,
    skip_lf: bool,
    table_text: String,
    raw: Option<(Raw, &'static str)>,
    /// O comentário em curso é uma instrução de processamento.
    pi: bool,
}

fn is_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')
}

fn is_special(tag: &str, ns: &Ns) -> bool {
    match ns {
        Ns::Html => matches!(
            tag,
            "address"
                | "applet"
                | "area"
                | "article"
                | "aside"
                | "base"
                | "basefont"
                | "bgsound"
                | "blockquote"
                | "body"
                | "br"
                | "button"
                | "caption"
                | "center"
                | "col"
                | "colgroup"
                | "dd"
                | "details"
                | "dir"
                | "div"
                | "dl"
                | "dt"
                | "embed"
                | "fieldset"
                | "figcaption"
                | "figure"
                | "footer"
                | "form"
                | "frame"
                | "frameset"
                | "h1"
                | "h2"
                | "h3"
                | "h4"
                | "h5"
                | "h6"
                | "head"
                | "header"
                | "hgroup"
                | "hr"
                | "html"
                | "iframe"
                | "img"
                | "input"
                | "keygen"
                | "li"
                | "link"
                | "listing"
                | "main"
                | "marquee"
                | "menu"
                | "meta"
                | "nav"
                | "noembed"
                | "noframes"
                | "noscript"
                | "object"
                | "ol"
                | "p"
                | "param"
                | "plaintext"
                | "pre"
                | "script"
                | "section"
                | "select"
                | "source"
                | "style"
                | "summary"
                | "table"
                | "tbody"
                | "td"
                | "template"
                | "textarea"
                | "tfoot"
                | "th"
                | "thead"
                | "title"
                | "tr"
                | "track"
                | "ul"
                | "wbr"
                | "xmp"
        ),
        Ns::MathMl => matches!(tag, "mi" | "mo" | "mn" | "ms" | "mtext" | "annotation-xml"),
        Ns::Svg => matches!(tag, "foreignobject" | "desc" | "title"),
        _ => false,
    }
}

fn is_heading(t: &str) -> bool {
    matches!(t, "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
}

/// Tags HTML que, dentro de SVG/MathML, voltam para o HTML.
fn breaks_out(name: &str, attrs: &[Attr]) -> bool {
    matches!(
        name,
        "b" | "big"
            | "blockquote"
            | "body"
            | "br"
            | "center"
            | "code"
            | "dd"
            | "div"
            | "dl"
            | "dt"
            | "em"
            | "embed"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "head"
            | "hr"
            | "i"
            | "img"
            | "li"
            | "listing"
            | "menu"
            | "meta"
            | "nobr"
            | "ol"
            | "p"
            | "pre"
            | "ruby"
            | "s"
            | "small"
            | "span"
            | "strong"
            | "strike"
            | "sub"
            | "sup"
            | "table"
            | "tt"
            | "u"
            | "ul"
            | "var"
    ) || (name == "font"
        && attrs
            .iter()
            .any(|a| matches!(&*a.name, "color" | "face" | "size")))
}

fn attr<'a>(attrs: &'a [Attr], name: &str) -> Option<&'a str> {
    attrs.iter().find(|a| &*a.name == name).map(|a| &*a.value)
}

/// `(quirks)` pelo doctype (§ 13.2.6.4.1).
fn is_quirks(d: &Doctype) -> bool {
    const PUBLIC_PREFIX: &[&str] = &[
        "+//silmaril//dtd html pro v0r11 19970101//",
        "-//as//dtd html 3.0 aswedit + extensions//",
        "-//advasoft ltd//dtd html 3.0 aswedit + extensions//",
        "-//ietf//dtd html",
        "-//metrius//dtd metrius presentational//",
        "-//microsoft//dtd internet explorer",
        "-//netscape comm. corp.//dtd",
        "-//o'reilly and associates//dtd html",
        "-//sq//dtd html 2.0 hotmetal + extensions//",
        "-//softquad",
        "-//spyglass//dtd html 2.0 extended//",
        "-//sun microsystems corp.//dtd hotjava",
        "-//w3c//dtd html 3",
        "-//w3c//dtd html 4.0 frameset//",
        "-//w3c//dtd html 4.0 transitional//",
        "-//w3c//dtd html experimental",
        "-//w3c//dtd w3 html",
        "-//w3o//dtd w3 html",
        "-//webtechs//dtd mozilla html",
    ];
    if d.force_quirks || d.name != "html" {
        return true;
    }
    let p = d.public.as_deref().unwrap_or("").to_ascii_lowercase();
    let s = d.system.as_deref().map(str::to_ascii_lowercase);
    matches!(
        p.as_str(),
        "-//w3o//dtd w3 html strict 3.0//en//" | "-/w3c/dtd html 4.0 transitional/en" | "html"
    ) || s.as_deref() == Some("http://www.ibm.com/data/dtd/v11/ibmxhtml1-transitional.dtd")
        || PUBLIC_PREFIX.iter().any(|x| p.starts_with(x))
        || (s.is_none()
            && (p.starts_with("-//w3c//dtd html 4.01 frameset//")
                || p.starts_with("-//w3c//dtd html 4.01 transitional//")))
}

impl Builder {
    pub fn document(opts: Options) -> Builder {
        Builder {
            doc: Document::new(),
            opts,
            stack: Vec::with_capacity(32),
            fmt: Vec::new(),
            mode: Mode::Initial,
            orig: Mode::Initial,
            templates: Vec::new(),
            head: None,
            form: None,
            context: None,
            frameset_ok: true,
            foster: false,
            skip_lf: false,
            table_text: String::new(),
            raw: None,
            pi: false,
        }
    }

    /// Parse de fragmento no contexto `ctx`: devolve o construtor e o estado
    /// inicial do tokenizador.
    pub fn fragment(ctx: ElementData, opts: Options) -> (Builder, Option<Raw>) {
        let mut b = Builder::document(opts);
        let raw = if ctx.ns == Ns::Html {
            match &*ctx.tag {
                "title" | "textarea" => Some(Raw::Rcdata),
                "style" | "xmp" | "iframe" | "noembed" | "noframes" => Some(Raw::Rawtext),
                "script" => Some(Raw::Script),
                "noscript" if opts.scripting => Some(Raw::Rawtext),
                "plaintext" => Some(Raw::Plaintext),
                _ => None,
            }
        } else {
            None
        };
        let html = b.doc.create_element("html");
        b.doc.append(NodeId::ROOT, html);
        b.stack.push(html);
        if &*ctx.tag == "template" && ctx.ns == Ns::Html {
            b.templates.push(Mode::InTemplate);
        }
        b.context = Some(ctx);
        b.reset_mode();
        (b, raw)
    }

    pub fn run(&mut self, src: &str, raw: Option<Raw>) {
        let mut tk = Tokenizer::new(src);
        if let Some(r) = raw {
            // Sem tag de abertura não há fechamento que case: vale até o fim.
            tk.set_raw(r, "");
        }
        loop {
            let cdata = self
                .adjusted()
                .is_some_and(|(_, ns)| !matches!(ns, Ns::Html));
            let Some(tok) = tk.next_token(cdata) else {
                break;
            };
            match tok {
                Token::Pi(t) => {
                    self.pi = true;
                    self.dispatch(Token::Comment(t));
                    self.pi = false;
                }
                t => self.dispatch(t),
            }
            if let Some((r, tag)) = self.raw.take() {
                tk.set_raw(r, tag);
            }
        }
        self.eof();
    }

    // ------------------------------------------------------- consultas

    fn cur(&self) -> NodeId {
        *self.stack.last().unwrap_or(&NodeId::ROOT)
    }

    fn el(&self, n: NodeId) -> (&str, &Ns) {
        match self.doc.element(n) {
            Some(e) => (&e.tag, &e.ns),
            None => ("", &Ns::None),
        }
    }

    fn is(&self, n: NodeId, tag: &str) -> bool {
        self.doc
            .element(n)
            .is_some_and(|e| e.ns == Ns::Html && &*e.tag == tag)
    }

    fn cur_is(&self, tag: &str) -> bool {
        self.stack.last().is_some_and(|&n| self.is(n, tag))
    }

    fn cur_in(&self, tags: &[&str]) -> bool {
        self.stack.last().is_some_and(|&n| {
            let (t, ns) = self.el(n);
            *ns == Ns::Html && tags.contains(&t)
        })
    }

    /// Nó atual ajustado: o contexto, quando só a raiz do fragmento sobrou.
    fn adjusted(&self) -> Option<(&str, &Ns)> {
        if self.stack.len() == 1 {
            if let Some(c) = &self.context {
                return Some((&c.tag, &c.ns));
            }
        }
        self.stack.last().map(|&n| self.el(n))
    }

    fn on_stack(&self, tag: &str) -> bool {
        self.stack.iter().any(|&n| self.is(n, tag))
    }

    fn in_scope_by(&self, scope: Scope, hit: impl Fn(NodeId) -> bool) -> bool {
        for &n in self.stack.iter().rev() {
            if hit(n) {
                return true;
            }
            let (t, ns) = self.el(n);
            let stop = match (scope, ns) {
                (Scope::Table, Ns::Html) => matches!(t, "html" | "table" | "template"),
                (Scope::Table, _) => false,
                (_, Ns::Html) => {
                    matches!(
                        t,
                        "applet"
                            | "caption"
                            | "html"
                            | "table"
                            | "td"
                            | "th"
                            | "marquee"
                            | "object"
                            | "select"
                            | "template"
                    ) || (scope == Scope::ListItem && matches!(t, "ol" | "ul"))
                        || (scope == Scope::Button && t == "button")
                }
                (_, Ns::MathMl) => {
                    matches!(t, "mi" | "mo" | "mn" | "ms" | "mtext" | "annotation-xml")
                }
                (_, Ns::Svg) => matches!(t, "foreignobject" | "desc" | "title"),
                _ => false,
            };
            if stop {
                return false;
            }
        }
        false
    }

    fn in_scope(&self, scope: Scope, tag: &str) -> bool {
        self.in_scope_by(scope, |n| self.is(n, tag))
    }

    // ------------------------------------------------------- inserção

    /// Lugar para o próximo nó, com o desvio das tabelas (§ 13.2.6.1).
    fn place(&mut self, over: Option<NodeId>) -> Place {
        let target = over.unwrap_or_else(|| self.cur());
        let (t, ns) = self.el(target);
        let misplaced = self.foster
            && *ns == Ns::Html
            && matches!(t, "table" | "tbody" | "tfoot" | "thead" | "tr");
        if misplaced {
            let tpl = self.stack.iter().rposition(|&n| self.is(n, "template"));
            let table = self.stack.iter().rposition(|&n| self.is(n, "table"));
            match (tpl, table) {
                (Some(t), tb) if tb.map_or(true, |x| t > x) => {
                    let c = self.doc.ensure_template_content(self.stack[t]);
                    return Place {
                        parent: c,
                        before: None,
                    };
                }
                (_, Some(tb)) => {
                    let table = self.stack[tb];
                    if let Some(p) = self.doc.parent(table) {
                        return Place {
                            parent: p,
                            before: Some(table),
                        };
                    }
                    return Place {
                        parent: self.stack[tb.saturating_sub(1)],
                        before: None,
                    };
                }
                _ => {
                    return Place {
                        parent: self.stack[0],
                        before: None,
                    }
                }
            }
        }
        let parent = if self.is(target, "template") {
            self.doc.ensure_template_content(target)
        } else {
            target
        };
        Place {
            parent,
            before: None,
        }
    }

    fn put(&mut self, at: &Place, node: NodeId) {
        self.doc.insert_before(at.parent, node, at.before);
    }

    /// Elemento que a pilha aberta pôs fundo demais: fica ao lado do pai em
    /// vez de dentro dele, como no Chrome. Estilo, layout e pintura descem a
    /// árvore, e 20.000 `<div>` abertos derrubavam a página.
    fn put_element(&mut self, mut at: Place, el: NodeId) {
        if self.stack.len() > MAX_DEPTH && at.before.is_none() {
            if let Some(up) = self.doc.parent(at.parent) {
                at.parent = up;
            }
        }
        self.put(&at, el);
    }

    fn insert_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let at = self.place(None);
        if at.parent == NodeId::ROOT {
            return;
        }
        let prev = match at.before {
            Some(b) => self.doc.prev_sibling(b),
            None => self.doc.last_child(at.parent),
        };
        if let Some(p) = prev {
            if let NodeData::Text(_) = self.doc.data(p) {
                self.doc.append_to_text(p, text);
                return;
            }
        }
        let t = self.doc.create(NodeData::Text(text.to_owned()));
        self.put(&at, t);
    }

    fn insert_comment(&mut self, text: String) {
        let at = self.place(None);
        let c = self.comment(text);
        self.put(&at, c);
    }

    fn comment(&mut self, text: String) -> NodeId {
        let c = self.doc.create(NodeData::Comment(text.into()));
        if self.pi {
            self.doc.set_special(c, Special::Pi);
        }
        c
    }

    fn comment_in(&mut self, parent: NodeId, text: String) {
        let c = self.comment(text);
        self.doc.append(parent, c);
    }

    fn insert_ns(&mut self, name: &str, attrs: Vec<Attr>, ns: Ns) -> NodeId {
        let at = self.place(None);
        let el = self.doc.create(NodeData::Element(ElementData {
            tag: name.into(),
            attrs,
            ns,
            source: None,
            typed: None,
        }));
        self.put_element(at, el);
        self.stack.push(el);
        el
    }

    fn insert(&mut self, name: &str, attrs: Vec<Attr>) -> NodeId {
        self.insert_ns(name, attrs, Ns::Html)
    }

    fn insert_void(&mut self, name: &str, attrs: Vec<Attr>) {
        self.insert(name, attrs);
        self.stack.pop();
    }

    fn merge_attrs(&mut self, n: NodeId, attrs: Vec<Attr>) {
        if let Some(e) = self.doc.element_mut(n) {
            for a in attrs {
                if e.attr(&a.name).is_none() {
                    e.attrs.push(a);
                }
            }
        }
    }

    fn raw_element(&mut self, name: &str, attrs: Vec<Attr>, raw: Raw) {
        self.insert(name, attrs);
        self.raw = Some((raw, crate::raw_name(name)));
        self.orig = self.mode;
        self.mode = Mode::Text;
    }

    // ---------------------------------------------------- pilha e afins

    fn pop_until(&mut self, tag: &str) {
        while let Some(n) = self.stack.pop() {
            if self.is(n, tag) {
                break;
            }
        }
    }

    fn implied_end(&mut self, except: &str) {
        while self.stack.last().is_some_and(|&n| {
            let (t, ns) = self.el(n);
            *ns == Ns::Html
                && t != except
                && matches!(
                    t,
                    "dd" | "dt" | "li" | "optgroup" | "option" | "p" | "rb" | "rp" | "rt" | "rtc"
                )
        }) {
            self.stack.pop();
        }
    }

    fn implied_end_all(&mut self) {
        while self.cur_in(&[
            "caption", "colgroup", "dd", "dt", "li", "optgroup", "option", "p", "rb", "rp", "rt",
            "rtc", "tbody", "td", "tfoot", "th", "thead", "tr",
        ]) {
            self.stack.pop();
        }
    }

    fn close_p(&mut self) {
        if self.in_scope(Scope::Button, "p") {
            self.implied_end("p");
            self.pop_until("p");
        }
    }

    fn clear_to(&mut self, tags: &[&str]) {
        while self.stack.len() > 1 && !self.cur_in(tags) && !self.cur_in(&["template", "html"]) {
            self.stack.pop();
        }
    }

    fn push_fmt(&mut self, el: NodeId) {
        // "Noah's Ark": no máximo três iguais desde o último marcador.
        let same = |a: NodeId| {
            let (x, y) = (self.doc.element(a), self.doc.element(el));
            match (x, y) {
                (Some(x), Some(y)) => {
                    x.tag == y.tag
                        && x.ns == y.ns
                        && x.attrs.len() == y.attrs.len()
                        && x.attrs.iter().all(|a| y.attrs.contains(a))
                }
                _ => false,
            }
        };
        let mut hits = Vec::new();
        for (i, f) in self.fmt.iter().enumerate().rev() {
            match f {
                Fmt::Marker => break,
                Fmt::El(n) if same(*n) => hits.push(i),
                _ => {}
            }
        }
        if hits.len() >= 3 {
            self.fmt.remove(*hits.last().unwrap());
        }
        self.fmt.push(Fmt::El(el));
    }

    fn clear_fmt(&mut self) {
        while let Some(f) = self.fmt.pop() {
            if f == Fmt::Marker {
                break;
            }
        }
    }

    fn reconstruct(&mut self) {
        let open = |b: &Builder, f: &Fmt| match f {
            Fmt::Marker => true,
            Fmt::El(n) => b.stack.contains(n),
        };
        let Some(last) = self.fmt.last() else { return };
        if open(self, last) {
            return;
        }
        let mut i = self.fmt.len() - 1;
        while i > 0 && !open(self, &self.fmt[i - 1]) {
            i -= 1;
        }
        while i < self.fmt.len() {
            if let Fmt::El(n) = self.fmt[i] {
                if let Some(e) = self.doc.element(n).cloned() {
                    let new = self.insert(&e.tag, e.attrs);
                    self.fmt[i] = Fmt::El(new);
                }
            }
            i += 1;
        }
    }

    fn fmt_since_marker(&self, tag: &str) -> Option<NodeId> {
        for f in self.fmt.iter().rev() {
            match f {
                Fmt::Marker => return None,
                Fmt::El(n) if self.is(*n, tag) => return Some(*n),
                _ => {}
            }
        }
        None
    }

    fn drop_fmt(&mut self, n: NodeId) {
        self.fmt.retain(|f| *f != Fmt::El(n));
    }

    /// "Adoption agency": fecha uma formatação aberta fora de ordem.
    fn adoption(&mut self, tag: &str) {
        if let Some(&c) = self.stack.last() {
            if self.is(c, tag) && !self.fmt.contains(&Fmt::El(c)) {
                self.stack.pop();
                return;
            }
        }
        for _ in 0..8 {
            let Some(fe) = self.fmt_since_marker(tag) else {
                self.any_other_end(tag);
                return;
            };
            let Some(fi) = self.stack.iter().rposition(|&n| n == fe) else {
                self.drop_fmt(fe);
                return;
            };
            if !self.in_scope_by(Scope::Default, |n| n == fe) {
                return;
            }
            let furthest = self.stack[fi + 1..].iter().copied().find(|&n| {
                let (t, ns) = self.el(n);
                is_special(t, ns)
            });
            let Some(fb) = furthest else {
                self.stack.truncate(fi);
                self.drop_fmt(fe);
                return;
            };
            let ancestor = self.stack[fi - 1];
            let mut bookmark = self.fmt.iter().position(|f| *f == Fmt::El(fe)).unwrap();
            let mut node_i = self.stack.iter().rposition(|&n| n == fb).unwrap();
            let mut last = fb;
            let mut inner = 0;
            loop {
                inner += 1;
                node_i -= 1;
                let node = self.stack[node_i];
                if node == fe {
                    break;
                }
                let mut pos = self.fmt.iter().position(|f| *f == Fmt::El(node));
                if inner > 3 {
                    if let Some(p) = pos.take() {
                        self.fmt.remove(p);
                        if p < bookmark {
                            bookmark -= 1;
                        }
                    }
                }
                let Some(p) = pos else {
                    self.stack.remove(node_i);
                    continue;
                };
                let data = self.doc.element(node).cloned().unwrap();
                let new = self.doc.create(NodeData::Element(data));
                self.fmt[p] = Fmt::El(new);
                self.stack[node_i] = new;
                if last == fb {
                    bookmark = p + 1;
                }
                self.doc.insert_before(new, last, None);
                last = new;
            }
            self.doc.detach(last);
            let saved = self.foster;
            self.foster = true;
            let at = self.place(Some(ancestor));
            self.foster = saved;
            self.put(&at, last);
            let data = self.doc.element(fe).cloned().unwrap();
            let new = self.doc.create(NodeData::Element(data));
            for c in self.doc.take_children(fb) {
                self.doc.append(new, c);
            }
            self.doc.append(fb, new);
            let old = self.fmt.iter().position(|f| *f == Fmt::El(fe)).unwrap();
            self.fmt.remove(old);
            if old < bookmark {
                bookmark -= 1;
            }
            self.fmt.insert(bookmark.min(self.fmt.len()), Fmt::El(new));
            self.stack.retain(|&n| n != fe);
            let fbi = self.stack.iter().rposition(|&n| n == fb).unwrap();
            self.stack.insert(fbi + 1, new);
        }
    }

    fn any_other_end(&mut self, name: &str) {
        for i in (0..self.stack.len()).rev() {
            let n = self.stack[i];
            if self.is(n, name) {
                self.implied_end(name);
                self.stack.truncate(i);
                return;
            }
            let (t, ns) = self.el(n);
            if is_special(t, ns) {
                return;
            }
        }
    }

    fn reset_mode(&mut self) {
        for i in (0..self.stack.len()).rev() {
            let last = i == 0;
            let (tag, ns) = match (&self.context, last) {
                (Some(c), true) => (c.tag.to_string(), c.ns.clone()),
                _ => {
                    let (t, ns) = self.el(self.stack[i]);
                    (t.to_string(), ns.clone())
                }
            };
            if ns != Ns::Html {
                if last {
                    break;
                }
                continue;
            }
            self.mode = match tag.as_str() {
                "td" | "th" if !last => Mode::InCell,
                "tr" => Mode::InRow,
                "tbody" | "thead" | "tfoot" => Mode::InTableBody,
                "caption" => Mode::InCaption,
                "colgroup" => Mode::InColumnGroup,
                "table" => Mode::InTable,
                "template" => self.templates.last().copied().unwrap_or(Mode::InTemplate),
                "head" if !last => Mode::InHead,
                "body" => Mode::InBody,
                "frameset" => Mode::InFrameset,
                "html" => {
                    if self.head.is_some() {
                        Mode::AfterHead
                    } else {
                        Mode::BeforeHead
                    }
                }
                _ if last => Mode::InBody,
                _ => continue,
            };
            return;
        }
        self.mode = Mode::InBody;
    }

    // ------------------------------------------------------- despacho

    fn dispatch(&mut self, tok: Token) {
        if self.skip_lf {
            self.skip_lf = false;
            if let Token::Text(t) = &tok {
                if let Some(rest) = t.strip_prefix('\n') {
                    if !rest.is_empty() {
                        let rest = rest.to_string();
                        self.dispatch(Token::Text(rest));
                    }
                    return;
                }
            }
        }
        let foreign = match self.adjusted() {
            None | Some((_, Ns::Html)) => false,
            Some((tag, ns)) => match &tok {
                Token::Start { name, .. } => {
                    let math_text =
                        *ns == Ns::MathMl && matches!(tag, "mi" | "mo" | "mn" | "ms" | "mtext");
                    !((math_text && name != "mglyph" && name != "malignmark")
                        || (*ns == Ns::MathMl && tag == "annotation-xml" && name == "svg")
                        || self.html_integration())
                }
                Token::Text(_) => {
                    !((*ns == Ns::MathMl && matches!(tag, "mi" | "mo" | "mn" | "ms" | "mtext"))
                        || self.html_integration())
                }
                _ => true,
            },
        };
        if foreign {
            self.foreign(tok);
        } else {
            self.process(self.mode, tok);
        }
    }

    fn html_integration(&self) -> bool {
        let data = if self.stack.len() == 1 && self.context.is_some() {
            self.context.as_ref()
        } else {
            self.doc.element(self.cur())
        };
        let Some(e) = data else { return false };
        match e.ns {
            Ns::Svg => matches!(&*e.tag, "foreignobject" | "desc" | "title"),
            Ns::MathMl => {
                &*e.tag == "annotation-xml"
                    && e.attr("encoding").is_some_and(|v| {
                        v.eq_ignore_ascii_case("text/html")
                            || v.eq_ignore_ascii_case("application/xhtml+xml")
                    })
            }
            _ => false,
        }
    }

    fn foreign(&mut self, tok: Token) {
        match tok {
            Token::Text(t) => {
                if t.chars().any(|c| !is_ws(c) && c != '\0') {
                    self.frameset_ok = false;
                }
                let t = t.replace('\0', "\u{fffd}");
                self.insert_text(&t);
            }
            Token::Comment(c) => self.insert_comment(c),
            Token::Doctype(_) | Token::Pi(_) => {}
            Token::Start {
                name,
                attrs,
                self_closing,
            } => {
                if breaks_out(&name, &attrs) {
                    self.leave_foreign();
                    self.process(
                        self.mode,
                        Token::Start {
                            name,
                            attrs,
                            self_closing,
                        },
                    );
                    return;
                }
                let ns = self.adjusted().map_or(Ns::Svg, |(_, ns)| ns.clone());
                self.insert_ns(&name, attrs, ns);
                if self_closing {
                    self.stack.pop();
                }
            }
            Token::End(name) => {
                if name == "br" || name == "p" {
                    self.leave_foreign();
                    self.process(self.mode, Token::End(name));
                    return;
                }
                for i in (1..self.stack.len()).rev() {
                    let (t, ns) = self.el(self.stack[i]);
                    if *ns == Ns::Html {
                        self.process(self.mode, Token::End(name));
                        return;
                    }
                    if t.eq_ignore_ascii_case(&name) {
                        self.stack.truncate(i);
                        return;
                    }
                }
            }
        }
    }

    fn leave_foreign(&mut self) {
        while self.stack.len() > 1 {
            let (t, ns) = self.el(self.cur());
            if *ns == Ns::Html
                || (*ns == Ns::MathMl && matches!(t, "mi" | "mo" | "mn" | "ms" | "mtext"))
                || self.html_integration()
            {
                break;
            }
            self.stack.pop();
        }
    }

    /// Reprocessa o token no modo atual.
    fn again(&mut self, tok: Token) {
        self.process(self.mode, tok);
    }

    fn process(&mut self, mode: Mode, tok: Token) {
        match mode {
            Mode::Initial => self.initial(tok),
            Mode::BeforeHtml => self.before_html(tok),
            Mode::BeforeHead => self.before_head(tok),
            Mode::InHead => self.in_head(tok),
            Mode::InHeadNoscript => self.in_head_noscript(tok),
            Mode::AfterHead => self.after_head(tok),
            Mode::InBody => self.in_body(tok),
            Mode::Text => self.in_text(tok),
            Mode::InTable => self.in_table(tok),
            Mode::InTableText => self.in_table_text(tok),
            Mode::InCaption => self.in_caption(tok),
            Mode::InColumnGroup => self.in_colgroup(tok),
            Mode::InTableBody => self.in_table_body(tok),
            Mode::InRow => self.in_row(tok),
            Mode::InCell => self.in_cell(tok),
            Mode::InTemplate => self.in_template(tok),
            Mode::AfterBody => self.after_body(tok),
            Mode::InFrameset => self.in_frameset(tok),
            Mode::AfterFrameset => self.after_frameset(tok),
            Mode::AfterAfterBody => self.after_after_body(tok),
            Mode::AfterAfterFrameset => self.after_after_frameset(tok),
        }
    }

    /// Tira os espaços do começo de um token de texto. `None` se só havia
    /// espaços.
    fn trim_start(tok: Token) -> Option<Token> {
        match tok {
            Token::Text(t) => {
                let r = t.trim_start_matches(is_ws);
                if r.is_empty() {
                    None
                } else if r.len() == t.len() {
                    Some(Token::Text(t))
                } else {
                    Some(Token::Text(r.to_string()))
                }
            }
            t => Some(t),
        }
    }

    /// Insere os espaços do começo e devolve o resto.
    fn keep_ws(&mut self, tok: Token) -> Option<Token> {
        match tok {
            Token::Text(t) => {
                let r = t.trim_start_matches(is_ws);
                let lead = t.len() - r.len();
                if lead > 0 {
                    self.insert_text(&t[..lead]);
                }
                if r.is_empty() {
                    None
                } else {
                    Some(Token::Text(t[lead..].to_string()))
                }
            }
            t => Some(t),
        }
    }

    fn initial(&mut self, tok: Token) {
        let Some(tok) = Self::trim_start(tok) else {
            return;
        };
        match tok {
            Token::Comment(c) => self.comment_in(NodeId::ROOT, c),
            Token::Doctype(d) => {
                self.doc.quirks = is_quirks(&d);
                let n = self.doc.create(NodeData::Doctype(rush_dom::doctype_data(
                    &d.name,
                    d.public.as_deref().unwrap_or(""),
                    d.system.as_deref().unwrap_or(""),
                )));
                self.doc.append(NodeId::ROOT, n);
                self.mode = Mode::BeforeHtml;
            }
            t => {
                self.doc.quirks = true;
                self.mode = Mode::BeforeHtml;
                self.again(t);
            }
        }
    }

    fn before_html(&mut self, tok: Token) {
        let Some(tok) = Self::trim_start(tok) else {
            return;
        };
        match tok {
            Token::Doctype(_) | Token::Pi(_) => {}
            Token::Comment(c) => self.comment_in(NodeId::ROOT, c),
            Token::Start { name, attrs, .. } if name == "html" => {
                self.root_html(attrs);
            }
            Token::End(n) if !matches!(n.as_str(), "head" | "body" | "html" | "br") => {}
            t => {
                self.root_html(Vec::new());
                self.again(t);
            }
        }
    }

    fn root_html(&mut self, attrs: Vec<Attr>) {
        let h = self.doc.create(NodeData::Element(ElementData {
            tag: "html".into(),
            attrs,
            ns: Ns::Html,
            source: None,
            typed: None,
        }));
        self.doc.append(NodeId::ROOT, h);
        self.stack.push(h);
        self.mode = Mode::BeforeHead;
    }

    fn before_head(&mut self, tok: Token) {
        let Some(tok) = Self::trim_start(tok) else {
            return;
        };
        match tok {
            Token::Comment(c) => self.insert_comment(c),
            Token::Doctype(_) | Token::Pi(_) => {}
            Token::Start { ref name, .. } if name == "html" => self.in_body(tok),
            Token::Start { name, attrs, .. } if name == "head" => {
                self.head = Some(self.insert("head", attrs));
                self.mode = Mode::InHead;
            }
            Token::End(n) if !matches!(n.as_str(), "head" | "body" | "html" | "br") => {}
            t => {
                self.head = Some(self.insert("head", Vec::new()));
                self.mode = Mode::InHead;
                self.again(t);
            }
        }
    }

    fn in_head(&mut self, tok: Token) {
        let Some(tok) = self.keep_ws(tok) else { return };
        match tok {
            Token::Comment(c) => self.insert_comment(c),
            Token::Doctype(_) | Token::Pi(_) => {}
            Token::Start {
                name,
                attrs,
                self_closing,
            } => match name.as_str() {
                "html" => self.in_body(Token::Start {
                    name,
                    attrs,
                    self_closing,
                }),
                "base" | "basefont" | "bgsound" | "link" | "meta" => self.insert_void(&name, attrs),
                "title" => self.raw_element("title", attrs, Raw::Rcdata),
                "noscript" if self.opts.scripting => {
                    self.raw_element("noscript", attrs, Raw::Rawtext)
                }
                "noframes" | "style" => self.raw_element(&name, attrs, Raw::Rawtext),
                "noscript" => {
                    self.insert("noscript", attrs);
                    self.mode = Mode::InHeadNoscript;
                }
                "script" => self.raw_element("script", attrs, Raw::Script),
                "template" => self.start_template(attrs),
                "head" => {}
                _ => {
                    self.stack.pop();
                    self.mode = Mode::AfterHead;
                    self.again(Token::Start {
                        name,
                        attrs,
                        self_closing,
                    });
                }
            },
            Token::End(name) => match name.as_str() {
                "head" => {
                    self.stack.pop();
                    self.mode = Mode::AfterHead;
                }
                "template" => self.end_template(),
                "body" | "html" | "br" => {
                    self.stack.pop();
                    self.mode = Mode::AfterHead;
                    self.again(Token::End(name));
                }
                _ => {}
            },
            t => {
                self.stack.pop();
                self.mode = Mode::AfterHead;
                self.again(t);
            }
        }
    }

    fn start_template(&mut self, attrs: Vec<Attr>) {
        self.fmt.push(Fmt::Marker);
        self.frameset_ok = false;
        self.mode = Mode::InTemplate;
        self.templates.push(Mode::InTemplate);
        let mode = attr(&attrs, "shadowrootmode").map(str::to_ascii_lowercase);
        let valid = matches!(mode.as_deref(), Some("open") | Some("closed"));
        if valid && self.opts.declarative_shadow {
            let host = self.place(None).parent;
            let ok = self.stack.len() > 1
                && self.stack.last() == Some(&host)
                && self
                    .doc
                    .element(host)
                    .is_some_and(|e| e.ns == Ns::Html && can_host_shadow(&e.tag))
                && self.doc.shadow_root(host).is_none();
            if ok {
                // O `<template>` não entra na árvore: o conteúdo dele vai
                // direto para o shadow root do pai.
                let has = |n: &str| attr(&attrs, n).is_some();
                let init = ShadowInit {
                    closed: mode.as_deref() == Some("closed"),
                    delegates_focus: has("shadowrootdelegatesfocus"),
                    serializable: has("shadowrootserializable"),
                    clonable: has("shadowrootclonable"),
                    declarative: true,
                };
                let root = self.doc.create(NodeData::Document);
                self.doc.set_shadow_root(host, root);
                self.doc.set_shadow_init(host, init);
                let tpl = self.doc.create(NodeData::Element(ElementData {
                    tag: "template".into(),
                    attrs,
                    ns: Ns::Html,
                    source: None,
                    typed: None,
                }));
                self.doc.set_template_content(tpl, root);
                self.stack.push(tpl);
                return;
            }
        }
        let t = self.insert("template", attrs);
        self.doc.ensure_template_content(t);
    }

    fn end_template(&mut self) {
        if !self.on_stack("template") {
            return;
        }
        self.implied_end_all();
        let tpl = self
            .stack
            .iter()
            .rev()
            .copied()
            .find(|&n| self.is(n, "template"));
        self.pop_until("template");
        if let Some(t) = tpl {
            let shadow = self
                .doc
                .template_content(t)
                .is_some_and(|c| self.doc.shadow_host(c).is_some());
            if shadow {
                self.doc.drop_template(t);
            }
        }
        self.clear_fmt();
        self.templates.pop();
        self.reset_mode();
    }

    fn in_head_noscript(&mut self, tok: Token) {
        let leave = |b: &mut Self, t: Token| {
            b.stack.pop();
            b.mode = Mode::InHead;
            b.again(t);
        };
        match tok {
            Token::Doctype(_) | Token::Pi(_) => {}
            Token::End(n) if n == "noscript" => {
                self.stack.pop();
                self.mode = Mode::InHead;
            }
            Token::Text(t) => {
                if let Some(rest) = self.keep_ws(Token::Text(t)) {
                    leave(self, rest);
                }
            }
            Token::Comment(c) => self.insert_comment(c),
            Token::Start { ref name, .. }
                if matches!(
                    name.as_str(),
                    "basefont" | "bgsound" | "link" | "meta" | "noframes" | "style"
                ) =>
            {
                self.in_head(tok)
            }
            Token::Start { ref name, .. } if name == "html" => self.in_body(tok),
            Token::Start { ref name, .. } if matches!(name.as_str(), "head" | "noscript") => {}
            Token::End(n) if n != "br" => {}
            t => leave(self, t),
        }
    }

    fn after_head(&mut self, tok: Token) {
        let Some(tok) = self.keep_ws(tok) else { return };
        match tok {
            Token::Comment(c) => self.insert_comment(c),
            Token::Doctype(_) | Token::Pi(_) => {}
            Token::Start {
                name,
                attrs,
                self_closing,
            } => match name.as_str() {
                "html" => self.in_body(Token::Start {
                    name,
                    attrs,
                    self_closing,
                }),
                "body" => {
                    self.insert("body", attrs);
                    self.frameset_ok = false;
                    self.mode = Mode::InBody;
                }
                "frameset" => {
                    self.insert("frameset", attrs);
                    self.mode = Mode::InFrameset;
                }
                "base" | "basefont" | "bgsound" | "link" | "meta" | "noframes" | "script"
                | "style" | "template" | "title" => {
                    let Some(head) = self.head else { return };
                    self.stack.push(head);
                    self.in_head(Token::Start {
                        name,
                        attrs,
                        self_closing,
                    });
                    self.stack.retain(|&n| n != head);
                }
                "head" => {}
                _ => {
                    self.insert("body", Vec::new());
                    self.mode = Mode::InBody;
                    self.again(Token::Start {
                        name,
                        attrs,
                        self_closing,
                    });
                }
            },
            Token::End(name) => match name.as_str() {
                "template" => self.end_template(),
                "body" | "html" | "br" => {
                    self.insert("body", Vec::new());
                    self.mode = Mode::InBody;
                    self.again(Token::End(name));
                }
                _ => {}
            },
            t => {
                self.insert("body", Vec::new());
                self.mode = Mode::InBody;
                self.again(t);
            }
        }
    }

    fn in_body(&mut self, tok: Token) {
        match tok {
            Token::Text(t) => {
                let t = if t.contains('\0') {
                    t.replace('\0', "")
                } else {
                    t
                };
                if t.is_empty() {
                    return;
                }
                self.reconstruct();
                if self.frameset_ok && t.chars().any(|c| !is_ws(c)) {
                    self.frameset_ok = false;
                }
                self.insert_text(&t);
            }
            Token::Comment(c) => self.insert_comment(c),
            Token::Doctype(_) | Token::Pi(_) => {}
            Token::Start {
                name,
                attrs,
                self_closing,
            } => self.body_start(name, attrs, self_closing),
            Token::End(name) => self.body_end(name),
        }
    }

    fn body_start(&mut self, name: String, attrs: Vec<Attr>, self_closing: bool) {
        match name.as_str() {
            "html" => {
                if !self.on_stack("template") {
                    let h = self.stack[0];
                    self.merge_attrs(h, attrs);
                }
            }
            "base" | "basefont" | "bgsound" | "link" | "meta" | "noframes" | "script" | "style"
            | "template" | "title" => self.in_head(Token::Start {
                name,
                attrs,
                self_closing,
            }),
            "body" => {
                if self.stack.len() > 1
                    && self.is(self.stack[1], "body")
                    && !self.on_stack("template")
                {
                    self.frameset_ok = false;
                    let b = self.stack[1];
                    self.merge_attrs(b, attrs);
                }
            }
            "frameset" => {
                if self.stack.len() > 1 && self.is(self.stack[1], "body") && self.frameset_ok {
                    let b = self.stack[1];
                    self.doc.detach(b);
                    self.stack.truncate(1);
                    self.insert("frameset", attrs);
                    self.mode = Mode::InFrameset;
                }
            }
            "address" | "article" | "aside" | "blockquote" | "center" | "details" | "dialog"
            | "dir" | "div" | "dl" | "fieldset" | "figcaption" | "figure" | "footer" | "header"
            | "hgroup" | "main" | "menu" | "nav" | "ol" | "p" | "search" | "section"
            | "summary" | "ul" => {
                self.close_p();
                self.insert(&name, attrs);
            }
            n if is_heading(n) => {
                self.close_p();
                if self.cur_in(&["h1", "h2", "h3", "h4", "h5", "h6"]) {
                    self.stack.pop();
                }
                self.insert(&name, attrs);
            }
            "pre" | "listing" => {
                self.close_p();
                self.insert(&name, attrs);
                self.skip_lf = true;
                self.frameset_ok = false;
            }
            "form" => {
                let in_template = self.on_stack("template");
                if self.form.is_some() && !in_template {
                    return;
                }
                self.close_p();
                let f = self.insert("form", attrs);
                if !in_template {
                    self.form = Some(f);
                }
            }
            "li" => {
                self.frameset_ok = false;
                self.close_items(&["li"]);
                self.close_p();
                self.insert("li", attrs);
            }
            "dd" | "dt" => {
                self.frameset_ok = false;
                self.close_items(&["dd", "dt"]);
                self.close_p();
                self.insert(&name, attrs);
            }
            "plaintext" => {
                self.close_p();
                self.insert("plaintext", attrs);
                self.raw = Some((Raw::Plaintext, "plaintext"));
            }
            "button" => {
                if self.in_scope(Scope::Default, "button") {
                    self.implied_end("");
                    self.pop_until("button");
                }
                self.reconstruct();
                self.insert("button", attrs);
                self.frameset_ok = false;
            }
            "a" => {
                if let Some(a) = self.fmt_since_marker("a") {
                    self.adoption("a");
                    self.drop_fmt(a);
                    self.stack.retain(|&n| n != a);
                }
                self.reconstruct();
                let el = self.insert("a", attrs);
                self.push_fmt(el);
            }
            "b" | "big" | "code" | "em" | "font" | "i" | "s" | "small" | "strike" | "strong"
            | "tt" | "u" => {
                self.reconstruct();
                let el = self.insert(&name, attrs);
                self.push_fmt(el);
            }
            "nobr" => {
                self.reconstruct();
                if self.in_scope(Scope::Default, "nobr") {
                    self.adoption("nobr");
                    self.reconstruct();
                }
                let el = self.insert("nobr", attrs);
                self.push_fmt(el);
            }
            "applet" | "marquee" | "object" => {
                self.reconstruct();
                self.insert(&name, attrs);
                self.fmt.push(Fmt::Marker);
                self.frameset_ok = false;
            }
            "table" => {
                if !self.doc.quirks {
                    self.close_p();
                }
                self.insert("table", attrs);
                self.frameset_ok = false;
                self.mode = Mode::InTable;
            }
            "area" | "br" | "embed" | "img" | "keygen" | "wbr" => {
                self.reconstruct();
                self.insert_void(&name, attrs);
                self.frameset_ok = false;
            }
            "input" => {
                if self.in_select() {
                    self.pop_until("select");
                }
                self.reconstruct();
                let hidden = attr(&attrs, "type").is_some_and(|t| t.eq_ignore_ascii_case("hidden"));
                self.insert_void("input", attrs);
                if !hidden {
                    self.frameset_ok = false;
                }
            }
            "param" | "source" | "track" => self.insert_void(&name, attrs),
            "hr" => {
                self.close_p();
                if self.in_select() {
                    self.implied_end("");
                }
                self.insert_void("hr", attrs);
                self.frameset_ok = false;
            }
            "image" => self.body_start("img".into(), attrs, self_closing),
            "textarea" => {
                self.raw_element("textarea", attrs, Raw::Rcdata);
                self.skip_lf = true;
                self.frameset_ok = false;
            }
            "xmp" => {
                self.close_p();
                self.reconstruct();
                self.frameset_ok = false;
                self.raw_element("xmp", attrs, Raw::Rawtext);
            }
            "iframe" => {
                self.frameset_ok = false;
                self.raw_element("iframe", attrs, Raw::Rawtext);
            }
            "noembed" => self.raw_element("noembed", attrs, Raw::Rawtext),
            "noscript" if self.opts.scripting => self.raw_element("noscript", attrs, Raw::Rawtext),
            "select" => {
                if self.context_is("select") {
                    return;
                }
                if self.in_select() {
                    self.pop_until("select");
                    return;
                }
                self.reconstruct();
                self.insert("select", attrs);
                self.frameset_ok = false;
            }
            "optgroup" | "option" => {
                if self.in_select() {
                    self.implied_end(if name == "option" { "optgroup" } else { "" });
                } else if self.cur_is("option") {
                    self.stack.pop();
                }
                self.reconstruct();
                self.insert(&name, attrs);
            }
            "rb" | "rtc" => {
                if self.in_scope(Scope::Default, "ruby") {
                    self.implied_end("");
                }
                self.insert(&name, attrs);
            }
            "rp" | "rt" => {
                if self.in_scope(Scope::Default, "ruby") {
                    self.implied_end("rtc");
                }
                self.insert(&name, attrs);
            }
            "math" | "svg" => {
                self.reconstruct();
                let ns = if name == "svg" { Ns::Svg } else { Ns::MathMl };
                self.insert_ns(&name, attrs, ns);
                if self_closing {
                    self.stack.pop();
                }
            }
            "caption" | "col" | "colgroup" | "frame" | "head" | "tbody" | "td" | "tfoot" | "th"
            | "thead" | "tr" => {}
            _ => {
                self.reconstruct();
                self.insert(&name, attrs);
            }
        }
    }

    /// Dentro de um `<select>` (que hoje aceita qualquer conteúdo e só limita
    /// o escopo).
    fn in_select(&self) -> bool {
        self.in_scope(Scope::Default, "select")
    }

    fn context_is(&self, tag: &str) -> bool {
        self.context
            .as_ref()
            .is_some_and(|c| c.ns == Ns::Html && &*c.tag == tag)
    }

    fn close_items(&mut self, tags: &[&str]) {
        for i in (0..self.stack.len()).rev() {
            let n = self.stack[i];
            let (t, ns) = self.el(n);
            if *ns == Ns::Html && tags.contains(&t) {
                let t = t.to_string();
                self.implied_end(&t);
                self.pop_until(&t);
                return;
            }
            if is_special(t, ns) && !(*ns == Ns::Html && matches!(t, "address" | "div" | "p")) {
                return;
            }
        }
    }

    fn body_end(&mut self, name: String) {
        match name.as_str() {
            "template" => self.end_template(),
            "body" => {
                if self.in_scope(Scope::Default, "body") {
                    self.mode = Mode::AfterBody;
                }
            }
            "html" => {
                if self.in_scope(Scope::Default, "body") {
                    self.mode = Mode::AfterBody;
                    self.again(Token::End(name));
                }
            }
            "address" | "article" | "aside" | "blockquote" | "button" | "center" | "details"
            | "dialog" | "dir" | "div" | "dl" | "fieldset" | "figcaption" | "figure" | "footer"
            | "header" | "hgroup" | "listing" | "main" | "menu" | "nav" | "ol" | "pre"
            | "search" | "section" | "select" | "summary" | "ul" => {
                if self.in_scope(Scope::Default, &name) {
                    self.implied_end("");
                    self.pop_until(&name);
                }
            }
            "form" => {
                if self.on_stack("template") {
                    if self.in_scope(Scope::Default, "form") {
                        self.implied_end("");
                        self.pop_until("form");
                    }
                    return;
                }
                let Some(f) = self.form.take() else { return };
                if self.in_scope_by(Scope::Default, |n| n == f) {
                    self.implied_end("");
                    self.stack.retain(|&n| n != f);
                }
            }
            "p" => {
                if !self.in_scope(Scope::Button, "p") {
                    self.insert("p", Vec::new());
                }
                self.close_p();
            }
            "li" => {
                if self.in_scope(Scope::ListItem, "li") {
                    self.implied_end("li");
                    self.pop_until("li");
                }
            }
            "dd" | "dt" => {
                if self.in_scope(Scope::Default, &name) {
                    self.implied_end(&name);
                    self.pop_until(&name);
                }
            }
            n if is_heading(n) => {
                let hit = |b: &Self, n: NodeId| {
                    let (t, ns) = b.el(n);
                    *ns == Ns::Html && is_heading(t)
                };
                if self.in_scope_by(Scope::Default, |n| hit(self, n)) {
                    self.implied_end("");
                    while let Some(n) = self.stack.pop() {
                        if hit(self, n) {
                            break;
                        }
                    }
                }
            }
            "a" | "b" | "big" | "code" | "em" | "font" | "i" | "nobr" | "s" | "small"
            | "strike" | "strong" | "tt" | "u" => self.adoption(&name),
            "applet" | "marquee" | "object" => {
                if self.in_scope(Scope::Default, &name) {
                    self.implied_end("");
                    self.pop_until(&name);
                    self.clear_fmt();
                }
            }
            "br" => self.body_start("br".into(), Vec::new(), false),
            _ => self.any_other_end(&name),
        }
    }

    fn in_text(&mut self, tok: Token) {
        match tok {
            Token::Text(t) => self.insert_text(&t),
            _ => {
                self.stack.pop();
                self.mode = self.orig;
                if !matches!(tok, Token::End(_)) {
                    self.again(tok);
                }
            }
        }
    }

    // -------------------------------------------------------- tabelas

    fn in_table(&mut self, tok: Token) {
        match tok {
            Token::Text(t) => {
                if self.cur_in(&["table", "tbody", "template", "tfoot", "thead", "tr"]) {
                    self.table_text.clear();
                    self.orig = self.mode;
                    self.mode = Mode::InTableText;
                    self.in_table_text(Token::Text(t));
                } else {
                    self.fostered(Token::Text(t));
                }
            }
            Token::Comment(c) => self.insert_comment(c),
            Token::Doctype(_) | Token::Pi(_) => {}
            Token::Start {
                name,
                attrs,
                self_closing,
            } => match name.as_str() {
                "caption" => {
                    self.clear_to(&["table"]);
                    self.fmt.push(Fmt::Marker);
                    self.insert("caption", attrs);
                    self.mode = Mode::InCaption;
                }
                "colgroup" => {
                    self.clear_to(&["table"]);
                    self.insert("colgroup", attrs);
                    self.mode = Mode::InColumnGroup;
                }
                "col" => {
                    self.clear_to(&["table"]);
                    self.insert("colgroup", Vec::new());
                    self.mode = Mode::InColumnGroup;
                    self.again(Token::Start {
                        name,
                        attrs,
                        self_closing,
                    });
                }
                "tbody" | "tfoot" | "thead" => {
                    self.clear_to(&["table"]);
                    self.insert(&name, attrs);
                    self.mode = Mode::InTableBody;
                }
                "td" | "th" | "tr" => {
                    self.clear_to(&["table"]);
                    self.insert("tbody", Vec::new());
                    self.mode = Mode::InTableBody;
                    self.again(Token::Start {
                        name,
                        attrs,
                        self_closing,
                    });
                }
                "table" => {
                    if self.in_scope(Scope::Table, "table") {
                        self.pop_until("table");
                        self.reset_mode();
                        self.again(Token::Start {
                            name,
                            attrs,
                            self_closing,
                        });
                    }
                }
                "style" | "script" | "template" => self.in_head(Token::Start {
                    name,
                    attrs,
                    self_closing,
                }),
                "input"
                    if attr(&attrs, "type").is_some_and(|t| t.eq_ignore_ascii_case("hidden")) =>
                {
                    self.insert_void("input", attrs)
                }
                "form" => {
                    // Como o Chrome: dentro de `<template>` o formulário
                    // aberto fora não conta.
                    if self.form.is_none() || self.on_stack("template") {
                        let f = self.insert("form", attrs);
                        if !self.on_stack("template") {
                            self.form = Some(f);
                        }
                        self.stack.pop();
                    }
                }
                _ => self.fostered(Token::Start {
                    name,
                    attrs,
                    self_closing,
                }),
            },
            Token::End(name) => match name.as_str() {
                "table" => {
                    if self.in_scope(Scope::Table, "table") {
                        self.pop_until("table");
                        self.reset_mode();
                    }
                }
                "body" | "caption" | "col" | "colgroup" | "html" | "tbody" | "td" | "tfoot"
                | "th" | "thead" | "tr" => {}
                "template" => self.end_template(),
                _ => self.fostered(Token::End(name)),
            },
        }
    }

    fn fostered(&mut self, tok: Token) {
        self.foster = true;
        self.in_body(tok);
        self.foster = false;
    }

    fn in_table_text(&mut self, tok: Token) {
        if let Token::Text(t) = &tok {
            self.table_text.extend(t.chars().filter(|c| *c != '\0'));
            return;
        }
        self.flush_table_text();
        self.again(tok);
    }

    fn flush_table_text(&mut self) {
        let t = std::mem::take(&mut self.table_text);
        self.mode = self.orig;
        if t.chars().all(is_ws) {
            self.insert_text(&t);
        } else {
            self.fostered(Token::Text(t));
        }
    }

    fn in_caption(&mut self, tok: Token) {
        let close = |b: &mut Self| -> bool {
            if !b.in_scope(Scope::Table, "caption") {
                return false;
            }
            b.implied_end("");
            b.pop_until("caption");
            b.clear_fmt();
            b.mode = Mode::InTable;
            true
        };
        match &tok {
            Token::End(n) if n == "caption" => {
                close(self);
            }
            Token::Start { name, .. }
                if matches!(
                    name.as_str(),
                    "caption"
                        | "col"
                        | "colgroup"
                        | "tbody"
                        | "td"
                        | "tfoot"
                        | "th"
                        | "thead"
                        | "tr"
                ) =>
            {
                if close(self) {
                    self.again(tok);
                }
            }
            Token::End(n) if n == "table" => {
                if close(self) {
                    self.again(tok);
                }
            }
            Token::End(n)
                if matches!(
                    n.as_str(),
                    "body"
                        | "col"
                        | "colgroup"
                        | "html"
                        | "tbody"
                        | "td"
                        | "tfoot"
                        | "th"
                        | "thead"
                        | "tr"
                ) => {}
            _ => self.in_body(tok),
        }
    }

    fn in_colgroup(&mut self, tok: Token) {
        let Some(tok) = self.keep_ws(tok) else { return };
        match tok {
            Token::Comment(c) => self.insert_comment(c),
            Token::Doctype(_) | Token::Pi(_) => {}
            Token::Start { ref name, .. } if name == "html" => self.in_body(tok),
            Token::Start { name, attrs, .. } if name == "col" => self.insert_void("col", attrs),
            Token::Start { ref name, .. } if name == "template" => self.in_head(tok),
            Token::End(n) if n == "template" => self.end_template(),
            Token::End(n) if n == "col" => {}
            Token::End(n) if n == "colgroup" => {
                if self.cur_is("colgroup") {
                    self.stack.pop();
                    self.mode = Mode::InTable;
                }
            }
            t => {
                if self.cur_is("colgroup") {
                    self.stack.pop();
                    self.mode = Mode::InTable;
                    self.again(t);
                } else if let Token::Text(t) = t {
                    // Só os espaços sobrevivem.
                    let t = Self::only_ws(&t);
                    self.insert_text(&t);
                }
            }
        }
    }

    fn in_table_body(&mut self, tok: Token) {
        const BODIES: &[&str] = &["tbody", "tfoot", "thead"];
        match &tok {
            Token::Start { name, attrs, .. } if name == "tr" => {
                self.clear_to(BODIES);
                self.insert("tr", attrs.clone());
                self.mode = Mode::InRow;
            }
            Token::Start { name, .. } if name == "th" || name == "td" => {
                self.clear_to(BODIES);
                self.insert("tr", Vec::new());
                self.mode = Mode::InRow;
                self.again(tok);
            }
            Token::End(n) if BODIES.contains(&n.as_str()) => {
                if self.in_scope(Scope::Table, n) {
                    self.clear_to(BODIES);
                    self.stack.pop();
                    self.mode = Mode::InTable;
                }
            }
            Token::Start { name, .. }
                if matches!(
                    name.as_str(),
                    "caption" | "col" | "colgroup" | "tbody" | "tfoot" | "thead"
                ) =>
            {
                self.leave_table_body(tok)
            }
            Token::End(n) if n == "table" => self.leave_table_body(tok),
            Token::End(n)
                if matches!(
                    n.as_str(),
                    "body" | "caption" | "col" | "colgroup" | "html" | "td" | "th" | "tr"
                ) => {}
            _ => self.in_table(tok),
        }
    }

    fn leave_table_body(&mut self, tok: Token) {
        if ["tbody", "tfoot", "thead"]
            .iter()
            .any(|t| self.in_scope(Scope::Table, t))
        {
            self.clear_to(&["tbody", "tfoot", "thead"]);
            self.stack.pop();
            self.mode = Mode::InTable;
            self.again(tok);
        }
    }

    fn close_row(&mut self) -> bool {
        if !self.in_scope(Scope::Table, "tr") {
            return false;
        }
        self.clear_to(&["tr"]);
        self.stack.pop();
        self.mode = Mode::InTableBody;
        true
    }

    fn in_row(&mut self, tok: Token) {
        match &tok {
            Token::Start { name, attrs, .. } if name == "th" || name == "td" => {
                self.clear_to(&["tr"]);
                self.insert(name, attrs.clone());
                self.mode = Mode::InCell;
                self.fmt.push(Fmt::Marker);
            }
            Token::End(n) if n == "tr" => {
                self.close_row();
            }
            Token::Start { name, .. }
                if matches!(
                    name.as_str(),
                    "caption" | "col" | "colgroup" | "tbody" | "tfoot" | "thead" | "tr"
                ) =>
            {
                if self.close_row() {
                    self.again(tok);
                }
            }
            Token::End(n) if n == "table" => {
                if self.close_row() {
                    self.again(tok);
                }
            }
            Token::End(n) if matches!(n.as_str(), "tbody" | "tfoot" | "thead") => {
                if self.in_scope(Scope::Table, n) && self.close_row() {
                    self.again(tok);
                }
            }
            Token::End(n)
                if matches!(
                    n.as_str(),
                    "body" | "caption" | "col" | "colgroup" | "html" | "td" | "th"
                ) => {}
            _ => self.in_table(tok),
        }
    }

    fn close_cell(&mut self) {
        self.implied_end("");
        while let Some(n) = self.stack.pop() {
            if self.is(n, "td") || self.is(n, "th") {
                break;
            }
        }
        self.clear_fmt();
        self.mode = Mode::InRow;
    }

    fn in_cell(&mut self, tok: Token) {
        match &tok {
            Token::End(n) if n == "td" || n == "th" => {
                if self.in_scope(Scope::Table, n) {
                    self.implied_end("");
                    let n = n.clone();
                    self.pop_until(&n);
                    self.clear_fmt();
                    self.mode = Mode::InRow;
                }
            }
            Token::Start { name, .. }
                if matches!(
                    name.as_str(),
                    "caption"
                        | "col"
                        | "colgroup"
                        | "tbody"
                        | "td"
                        | "tfoot"
                        | "th"
                        | "thead"
                        | "tr"
                ) =>
            {
                if self.in_scope(Scope::Table, "td") || self.in_scope(Scope::Table, "th") {
                    self.close_cell();
                    self.again(tok);
                }
            }
            Token::End(n)
                if matches!(n.as_str(), "body" | "caption" | "col" | "colgroup" | "html") => {}
            Token::End(n) if matches!(n.as_str(), "table" | "tbody" | "tfoot" | "thead" | "tr") => {
                if self.in_scope(Scope::Table, n) {
                    self.close_cell();
                    self.again(tok);
                }
            }
            _ => self.in_body(tok),
        }
    }

    // ------------------------------------------------------- template

    fn in_template(&mut self, tok: Token) {
        match &tok {
            Token::Text(_) | Token::Comment(_) | Token::Pi(_) | Token::Doctype(_) => {
                self.in_body(tok)
            }
            Token::Start { name, .. } => {
                let next = match name.as_str() {
                    "base" | "basefont" | "bgsound" | "link" | "meta" | "noframes" | "script"
                    | "style" | "template" | "title" => {
                        self.in_head(tok);
                        return;
                    }
                    "caption" | "colgroup" | "tbody" | "tfoot" | "thead" => Mode::InTable,
                    "col" => Mode::InColumnGroup,
                    "tr" => Mode::InTableBody,
                    "td" | "th" => Mode::InRow,
                    _ => Mode::InBody,
                };
                self.templates.pop();
                self.templates.push(next);
                self.mode = next;
                self.again(tok);
            }
            Token::End(n) if n == "template" => self.end_template(),
            Token::End(_) => {}
        }
    }

    // ------------------------------------------------- fim e framesets

    fn after_body(&mut self, tok: Token) {
        match tok {
            Token::Text(t) if t.chars().all(is_ws) => self.in_body(Token::Text(t)),
            Token::Comment(c) => {
                let h = self.stack[0];
                self.comment_in(h, c);
            }
            Token::Doctype(_) | Token::Pi(_) => {}
            Token::Start { ref name, .. } if name == "html" => self.in_body(tok),
            Token::End(n) if n == "html" => {
                if self.context.is_none() {
                    self.mode = Mode::AfterAfterBody;
                }
            }
            t => {
                self.mode = Mode::InBody;
                self.again(t);
            }
        }
    }

    fn only_ws(t: &str) -> String {
        t.chars().filter(|c| is_ws(*c)).collect()
    }

    fn in_frameset(&mut self, tok: Token) {
        match tok {
            Token::Text(t) => {
                let t = Self::only_ws(&t);
                self.insert_text(&t);
            }
            Token::Comment(c) => self.insert_comment(c),
            Token::Start {
                name,
                attrs,
                self_closing,
            } => match name.as_str() {
                "html" => self.body_start(name, attrs, self_closing),
                "frameset" => {
                    self.insert("frameset", attrs);
                }
                "frame" => self.insert_void("frame", attrs),
                "noframes" => self.raw_element("noframes", attrs, Raw::Rawtext),
                _ => {}
            },
            Token::End(n) if n == "frameset" && self.stack.len() > 1 => {
                self.stack.pop();
                if self.context.is_none() && !self.cur_is("frameset") {
                    self.mode = Mode::AfterFrameset;
                }
            }
            _ => {}
        }
    }

    fn after_frameset(&mut self, tok: Token) {
        match tok {
            Token::Text(t) => {
                let t = Self::only_ws(&t);
                self.insert_text(&t);
            }
            Token::Comment(c) => self.insert_comment(c),
            Token::Start { ref name, .. } if name == "html" => self.in_body(tok),
            Token::Start { ref name, .. } if name == "noframes" => self.in_head(tok),
            Token::End(n) if n == "html" => self.mode = Mode::AfterAfterFrameset,
            _ => {}
        }
    }

    fn after_after_body(&mut self, tok: Token) {
        match tok {
            Token::Comment(c) => self.comment_in(NodeId::ROOT, c),
            Token::Doctype(_) | Token::Pi(_) => {}
            Token::Text(t) if t.chars().all(is_ws) => self.in_body(Token::Text(t)),
            Token::Start { ref name, .. } if name == "html" => self.in_body(tok),
            t => {
                self.mode = Mode::InBody;
                self.again(t);
            }
        }
    }

    fn after_after_frameset(&mut self, tok: Token) {
        match tok {
            Token::Comment(c) => self.comment_in(NodeId::ROOT, c),
            Token::Text(t) if t.chars().all(is_ws) => self.in_body(Token::Text(t)),
            Token::Start { ref name, .. } if name == "html" => self.in_body(tok),
            Token::Start { ref name, .. } if name == "noframes" => self.in_head(tok),
            _ => {}
        }
    }

    /// Fim da entrada: fecha o que falta e garante `html`, `head` e `body`.
    fn eof(&mut self) {
        if self.mode == Mode::Text {
            self.stack.pop();
            self.mode = self.orig;
        }
        if self.mode == Mode::InTableText {
            self.flush_table_text();
        }
        if self.context.is_some() && !self.context_is("html") {
            return;
        }
        if self.mode == Mode::Initial {
            self.doc.quirks = true;
            self.mode = Mode::BeforeHtml;
        }
        if self.mode == Mode::BeforeHtml {
            self.root_html(Vec::new());
        }
        if self.mode == Mode::BeforeHead {
            self.head = Some(self.insert("head", Vec::new()));
            self.stack.pop();
            self.mode = Mode::AfterHead;
        }
        let html = self.stack[0];
        let has = self
            .doc
            .element_children(html)
            .any(|c| self.doc.is_tag(c, "body") || self.doc.is_tag(c, "frameset"));
        if !has {
            self.stack.truncate(1);
            self.insert("body", Vec::new());
        }
    }

    /// Fragmento pronto: os filhos da raiz `html` passam para a raiz do
    /// documento devolvido.
    pub fn finish_fragment(mut self) -> Document {
        let html = self.stack.first().copied().unwrap_or(NodeId(1));
        let html = if self.doc.is_tag(html, "html") {
            html
        } else {
            NodeId(1)
        };
        for c in self.doc.take_children(html) {
            self.doc.append(NodeId::ROOT, c);
        }
        self.doc.free_subtree(html);
        self.doc
    }
}

/// Elementos que aceitam `attachShadow`.
pub fn can_host_shadow(tag: &str) -> bool {
    tag.contains('-')
        || matches!(
            tag,
            "article"
                | "aside"
                | "blockquote"
                | "body"
                | "div"
                | "footer"
                | "h1"
                | "h2"
                | "h3"
                | "h4"
                | "h5"
                | "h6"
                | "header"
                | "main"
                | "nav"
                | "p"
                | "section"
                | "span"
        )
}
