//! Descarte, peso do texto e escolha do contêiner do artigo.

use rush_dom::{Document, ElementData, NodeData, NodeId};

/// Limite de profundidade: árvores hostis não estouram a pilha.
pub const MAX_DEPTH: usize = 400;

/// Palavras de classe/id que denunciam o que não é artigo. Comparadas por
/// palavra inteira (`share-bar` tem `share`; `shareholder` não).
const JUNK: &[&str] = &[
    "ad",
    "ads",
    "advert",
    "advertisement",
    "advertising",
    "adslot",
    "breadcrumb",
    "breadcrumbs",
    "comment",
    "comments",
    "comentarios",
    "consent",
    "cookie",
    "cookies",
    "disqus",
    "feedback",
    "gdpr",
    "navbox",
    "newsletter",
    "noprint",
    "outbrain",
    "paginacao",
    "pagination",
    "paywall",
    "popup",
    "publicidade",
    "recirc",
    "recirculation",
    "recommend",
    "recommendation",
    "recommendations",
    "recommended",
    "related",
    "relacionadas",
    "relacionados",
    "relacionado",
    "saibamais",
    "share",
    "shareline",
    "sharing",
    "shoutbox",
    "social",
    "sponsor",
    "sponsored",
    "taboola",
    "toc",
    "tooltip",
    "visuallyhidden",
    "screenreader",
    "editsection",
];

/// As que podem estar num bloco que é, ele mesmo, o conteúdo
/// (`content with-sidebar`): valem só sem uma palavra de [`GOOD`].
const MAYBE: &[&str] = &[
    "banner",
    "byline",
    "carousel",
    "combx",
    "community",
    "extra",
    "footer",
    "infobox",
    "masthead",
    "menu",
    "metadata",
    "modal",
    "nav",
    "navbar",
    "navigation",
    "overlay",
    "pager",
    "print",
    "promo",
    "promoted",
    "remark",
    "replies",
    "rss",
    "sidebar",
    "skip",
    "skyscraper",
    "sr",
    "subscribe",
    "subscription",
    "supplemental",
    "tags",
    "toolbar",
    "trending",
    "widget",
];

const GOOD: &[&str] = &[
    "article", "artigo", "body", "content", "conteudo", "entry", "main", "materia", "page", "post",
    "story", "text", "texto",
];

/// Elementos que nunca trazem texto do artigo.
fn dead_tag(tag: &str) -> bool {
    matches!(
        tag,
        "script"
            | "style"
            | "noscript"
            | "template"
            | "head"
            | "nav"
            | "form"
            | "button"
            | "input"
            | "select"
            | "textarea"
            | "dialog"
            | "menu"
            | "link"
            | "meta"
            | "object"
            | "embed"
            | "applet"
            | "iframe"
            | "canvas"
            | "progress"
            | "meter"
            | "datalist"
            | "fieldset"
            | "svg"
            | "audio"
            | "video"
    )
}

pub fn is_block(tag: &str) -> bool {
    matches!(
        tag,
        "address"
            | "article"
            | "aside"
            | "blockquote"
            | "body"
            | "center"
            | "dd"
            | "details"
            | "div"
            | "dl"
            | "dt"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "footer"
            | "form"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "header"
            | "hr"
            | "html"
            | "li"
            | "main"
            | "nav"
            | "ol"
            | "p"
            | "pre"
            | "section"
            | "summary"
            | "table"
            | "tbody"
            | "td"
            | "tfoot"
            | "th"
            | "thead"
            | "tr"
            | "ul"
    ) || tag.contains('-')
}

/// Palavras de uma classe ou id: corta em `-`, `_` e na troca de caixa.
fn words(s: &str, mut f: impl FnMut(&str) -> bool) -> bool {
    let mut w = String::new();
    let mut lower = false;
    for c in s.chars() {
        if !c.is_alphanumeric() || (c.is_uppercase() && lower) {
            if !w.is_empty() && f(&w) {
                return true;
            }
            w.clear();
        }
        if c.is_alphanumeric() {
            w.extend(c.to_lowercase());
        }
        lower = c.is_lowercase();
    }
    !w.is_empty() && f(&w)
}

fn has_word(e: &ElementData, list: &[&str]) -> bool {
    [
        e.attr("class"),
        e.attr("id"),
        e.attr("data-component"),
        e.attr("data-testid"),
    ]
    .into_iter()
    .flatten()
    .any(|v| {
        v.split_ascii_whitespace()
            .any(|t| list.contains(&t) || words(t, |w| list.contains(&w)))
    })
}

/// Escondido pelo próprio documento.
fn hidden(e: &ElementData) -> bool {
    e.attr("hidden").is_some()
        || (e.attr("aria-hidden") == Some("true")
            && &*e.tag != "img"
            && !e.has_class("mwe-math-element"))
        || e.attr("style").is_some_and(|s| {
            let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
            s.contains("display:none") || s.contains("visibility:hidden")
        })
}

/// Fica fora do artigo? `names` liga o julgamento pelas classes e pelo id.
fn junk(e: &ElementData, names: bool) -> bool {
    let tag: &str = &e.tag;
    if dead_tag(tag) || hidden(e) {
        return true;
    }
    if matches!(tag, "footer" | "aside") {
        return true;
    }
    if let Some(r) = e.attr("role") {
        if matches!(
            r,
            "navigation"
                | "banner"
                | "complementary"
                | "contentinfo"
                | "search"
                | "menu"
                | "menubar"
                | "dialog"
                | "alertdialog"
                | "alert"
                | "toolbar"
                | "tablist"
                | "button"
                | "note"
                | "form"
        ) {
            return true;
        }
    }
    // Só blocos: classe de `<span>` ou `<a>` não diz nada sobre o lugar.
    if !is_block(tag) || matches!(tag, "body" | "html" | "article" | "main") {
        return e.has_class("mw-editsection") || e.has_class("sr-only");
    }
    // `article-footer`: o rodapé do artigo, não um artigo.
    if names
        && e.classes()
            .any(|c| c.ends_with("-footer") || c.ends_with("__footer"))
    {
        return true;
    }
    if !names || e.attr("itemprop") == Some("articleBody") {
        return false;
    }
    has_word(e, JUNK) || (has_word(e, MAYBE) && !has_word(e, GOOD))
}

/// Números de um nó: caracteres de texto, os que estão em links e o peso.
#[derive(Clone, Copy, Default, Debug)]
pub struct Weight {
    pub chars: u32,
    pub links: u32,
    pub value: f32,
    /// Parágrafos com cara de prosa.
    pub paras: u32,
    /// Sinais de pontuação.
    stops: u32,
    /// `<br>` fora de blocos filhos.
    pub brs: u32,
}

pub struct Scores<'a> {
    doc: &'a Document,
    w: Vec<Weight>,
    junk: Vec<bool>,
    /// Tem um bloco (ou uma tabela, uma figura...) dentro.
    blocks: Vec<bool>,
    names: bool,
}

pub struct Found {
    pub root: NodeId,
    /// Texto suficiente para oferecer o modo leitura sem a pessoa pedir.
    pub confident: bool,
}

impl<'a> Scores<'a> {
    pub fn new(doc: &'a Document) -> Scores<'a> {
        let n = doc.len();
        let mut s = Scores {
            doc,
            w: vec![Weight::default(); n],
            junk: vec![false; n],
            blocks: vec![false; n],
            names: true,
        };
        let Some(b) = doc.body() else { return s };
        if s.visit(b, false, 0).value < 200.0 {
            // O site chama o próprio conteúdo de "widget" ou "comment":
            // de novo, sem olhar os nomes.
            s.w.fill(Weight::default());
            s.junk.fill(false);
            s.names = false;
            s.visit(b, false, 0);
        }
        s
    }

    pub fn of(&self, id: NodeId) -> Weight {
        self.w.get(id.index()).copied().unwrap_or_default()
    }

    pub fn is_junk(&self, id: NodeId) -> bool {
        self.junk.get(id.index()).copied().unwrap_or(true)
    }

    pub fn has_blocks(&self, id: NodeId) -> bool {
        self.blocks.get(id.index()).copied().unwrap_or(false)
    }

    fn visit(&mut self, id: NodeId, link: bool, depth: usize) -> Weight {
        let doc = self.doc;
        let mut t = Weight::default();
        if depth > MAX_DEPTH {
            self.junk[id.index()] = true;
            return t;
        }
        let e = match doc.data(id) {
            NodeData::Text(s) => {
                t.chars = visible_chars(s);
                t.stops = punctuation(s);
                if link {
                    t.links = t.chars;
                }
                self.w[id.index()] = t;
                return t;
            }
            NodeData::Element(e) => e,
            _ => return t,
        };
        if junk(e, self.names) {
            self.junk[id.index()] = true;
            return t;
        }
        t.brs = u32::from(&*e.tag == "br");
        let link = link || (&*e.tag == "a" && e.attr("href").is_some_and(|h| !h.starts_with('#')));
        // Texto direto (fora de blocos filhos), para julgar como parágrafo.
        let (mut own, mut own_links, mut stops) = (0, 0, 0);
        for c in kids(doc, id) {
            let cw = self.visit(c, link, depth + 1);
            t.chars += cw.chars;
            t.links += cw.links;
            t.value += cw.value;
            t.paras += cw.paras;
            t.stops += cw.stops;
            let block = !self.junk[c.index()]
                && doc
                    .element(c)
                    .is_some_and(|ce| is_block(&ce.tag) || self.blocks[c.index()]);
            self.blocks[id.index()] |= block;
            if !block {
                stops += cw.stops;
                own += cw.chars;
                own_links += cw.links;
                t.brs += cw.brs;
            }
        }
        let tag: &str = &e.tag;
        let prose = own.saturating_sub(own_links * 2);
        // Páginas antigas: o texto todo numa célula, partido com `<br><br>`.
        let old = tag == "td" && prose >= 600 && t.brs >= 4;
        let text = is_block(tag) || self.blocks[id.index()];
        let label = matches!(tag, "td" | "th" | "figcaption" | "h1" | "h2" | "h3");
        if prose >= 40 && (old || (text && !label)) {
            let cap = 1200.0 * (1 + t.brs / 2) as f32;
            let mut v = (prose as f32).min(cap) * (1.0 + (stops as f32 * 0.05).min(0.5));
            if matches!(tag, "li" | "dd" | "dt") {
                v *= 0.5;
            }
            if matches!(tag, "p" | "pre" | "blockquote") {
                v *= 1.25;
            }
            t.value += v;
            t.paras += 1 + (t.brs / 2).min(prose / 200);
        }
        self.w[id.index()] = t;
        t
    }

    /// O contêiner do artigo. `hint`: a página se declara um artigo (tipo
    /// ou data no endereço), e basta menos texto para acreditar.
    pub fn article(&self, hint: bool) -> Option<Found> {
        let doc = self.doc;
        let body = doc.body()?;
        let total = self.of(body).value;
        if total < 200.0 {
            return None;
        }
        let mut at = self.marked(body, total).unwrap_or(body);
        // Desce enquanto um filho sozinho guarda quase tudo.
        loop {
            let here = self.of(at).value;
            let best = doc
                .element_children(at)
                .filter(|c| !self.is_junk(*c))
                .max_by(|a, b| self.of(*a).value.total_cmp(&self.of(*b).value));
            match best {
                Some(c)
                    if self.of(c).value >= here * 0.72
                        && self.of(c).paras >= 2
                        && !doc.is_tag(c, "table")
                        && !doc.is_tag(c, "ul")
                        && !doc.is_tag(c, "ol") =>
                {
                    at = c;
                }
                _ => break,
            }
        }
        // `<div><p>..</p></div>` repetidos: o artigo é o conjunto.
        let w = self.of(at);
        let density = w.links as f32 / w.chars.max(1) as f32;
        let mean = w.value / w.paras.max(1) as f32;
        Some(Found {
            root: at,
            confident: if hint {
                w.value >= 600.0 && w.paras >= 3 && density < 0.6 && mean >= 60.0
            } else {
                w.value >= 900.0 && w.paras >= 3 && density < 0.45 && mean >= 110.0
            },
        })
    }

    /// Contêiner que o próprio site marca: `itemprop="articleBody"` ou o
    /// `<article>` que concentra o texto da página.
    fn marked(&self, body: NodeId, total: f32) -> Option<NodeId> {
        let doc = self.doc;
        let mut best: Option<(NodeId, f32)> = None;
        for id in doc.descendants(body) {
            let Some(e) = doc.element(id) else { continue };
            let need = if e.attr("itemprop") == Some("articleBody") {
                0.3
            } else if &*e.tag == "article" || e.attr("role") == Some("article") {
                0.45
            } else {
                continue;
            };
            let v = self.of(id).value;
            if v >= total * need && best.map_or(true, |b| v > b.1) {
                best = Some((id, v));
            }
        }
        best.map(|b| b.0)
    }
}

pub fn visible_chars(s: &str) -> u32 {
    let mut n = 0;
    let mut space = true;
    for c in s.chars() {
        let sp = c.is_whitespace();
        if !(sp && space) {
            // Um ideograma diz tanto quanto umas duas letras.
            n += if is_cjk(c) { 2 } else { 1 };
        }
        space = sp;
    }
    n - u32::from(space && n > 0)
}

pub fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x3040..=0x30ff | 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xac00..=0xd7af | 0xf900..=0xfaff)
}

fn punctuation(s: &str) -> u32 {
    s.chars()
        .filter(|c| {
            matches!(
                c,
                ',' | '.' | ';' | ':' | '!' | '?' | '،' | '。' | '、' | '，'
            )
        })
        .count() as u32
}

/// Filhos como aparecem na tela: os da árvore de sombra, com os `<slot>`
/// trocados pelo conteúdo de fora.
pub fn kids(doc: &Document, id: NodeId) -> Vec<NodeId> {
    if !doc.has_shadows() {
        return doc.children(id).collect();
    }
    if let Some(root) = doc.shadow_root(id) {
        return doc.children(root).collect();
    }
    let put = doc.assigned(id);
    if !put.is_empty() {
        return put;
    }
    doc.children(id).collect()
}
