//! Escreve o artigo em HTML limpo, só com os elementos e atributos da lista.

use std::collections::HashSet;

use rush_dom::{Document, ElementData, NodeData, NodeId};

use crate::score::{is_block, is_cjk, kids, Scores, MAX_DEPTH};
use crate::Resolve;

/// Teto do HTML escrito.
const MAX_OUT: usize = 4 << 20;

#[derive(Default)]
pub struct Out {
    pub html: String,
    pub words: u32,
    pub cjk: u32,
    pub chars: u32,
    /// Começo do texto (para comparar com o resumo).
    pub head: String,
}

struct Writer<'a> {
    doc: &'a Document,
    scores: &'a Scores<'a>,
    title: String,
    resolve: Resolve<'a>,
    o: Out,
    /// Títulos já escritos e ainda sem conteúdo: (nível, onde começam).
    heads: Vec<(u8, usize)>,
    images: HashSet<String>,
    /// O último caractere escrito num trecho de texto foi espaço.
    space: bool,
    in_link: bool,
}

pub fn write(doc: &Document, scores: &Scores, root: NodeId, title: &str, resolve: Resolve) -> Out {
    let mut w = Writer {
        doc,
        scores,
        title: norm(title),
        resolve,
        o: Out::default(),
        heads: Vec::new(),
        images: HashSet::new(),
        space: true,
        in_link: false,
    };
    // A imagem de abertura costuma ficar fora do corpo, no cabeçalho do
    // `<article>`.
    if let Some(l) = w.lead(root) {
        w.figure(l, 0);
    }
    w.blocks(root, 0);
    w.drop_heads(0);
    w.o
}

/// Só letras e números, em minúsculas (compara títulos).
fn norm(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

pub fn esc(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\0' => {}
            c => out.push(c),
        }
    }
}

/// Elementos de texto que passam, com o nome que levam.
fn inline_tag(tag: &str) -> Option<&'static str> {
    Some(match tag {
        "b" | "strong" => "strong",
        "i" | "em" | "dfn" => "em",
        "u" => "u",
        "s" | "strike" | "del" => "del",
        "ins" => "ins",
        "sub" => "sub",
        "sup" => "sup",
        "code" | "tt" => "code",
        "kbd" => "kbd",
        "samp" => "samp",
        "var" => "var",
        "mark" => "mark",
        "q" => "q",
        "cite" => "cite",
        "small" => "small",
        "ruby" => "ruby",
        "rt" => "rt",
        "rp" => "rp",
        _ => return None,
    })
}

impl<'a> Writer<'a> {
    fn full(&self) -> bool {
        self.o.html.len() > MAX_OUT
    }

    fn el(&self, id: NodeId) -> Option<&'a ElementData> {
        self.doc.element(id)
    }

    /// Abre `<tag>`, com o id do original (alvo de links internos).
    fn open(&mut self, tag: &str, id: NodeId) {
        self.o.html.push('<');
        self.o.html.push_str(tag);
        if let Some(i) = self.el(id).and_then(|e| e.attr("id")) {
            if !i.is_empty() && i.len() < 200 {
                self.o.html.push_str(" id=\"r-");
                esc(i, &mut self.o.html);
                self.o.html.push('"');
            }
        }
        self.o.html.push('>');
    }

    fn close(&mut self, tag: &str) {
        self.o.html.push_str("</");
        self.o.html.push_str(tag);
        self.o.html.push('>');
    }

    fn count(&mut self, s: &str) {
        let mut word = false;
        for c in s.chars() {
            if is_cjk(c) {
                self.o.cjk += 1;
                word = false;
            } else if c.is_alphanumeric() {
                self.o.words += u32::from(!word);
                word = true;
            } else if c.is_whitespace() {
                word = false;
            }
            self.o.chars += u32::from(!c.is_whitespace());
        }
        if self.o.head.len() < 1200 {
            self.o.head.push_str(s);
        }
    }

    /// Chegou conteúdo: os títulos pendentes ficam.
    fn content(&mut self) {
        self.heads.clear();
    }

    /// Apaga os títulos pendentes de nível `>= level` (a seção deles saiu).
    fn drop_heads(&mut self, level: u8) {
        while let Some(&(l, at)) = self.heads.last() {
            if l < level {
                break;
            }
            self.o.html.truncate(at);
            self.heads.pop();
        }
    }

    fn blocks(&mut self, id: NodeId, depth: usize) {
        if depth > MAX_DEPTH || self.full() {
            return;
        }
        let mut run: Vec<NodeId> = Vec::new();
        for c in kids(self.doc, id) {
            let Some(e) = self.el(c) else {
                if matches!(self.doc.data(c), NodeData::Text(_)) {
                    run.push(c);
                }
                continue;
            };
            let embed = matches!(&*e.tag, "iframe" | "video");
            if !embed && self.scores.is_junk(c) {
                continue;
            }
            if embed || is_block(&e.tag) || self.scores.has_blocks(c) {
                self.flush(&mut run, depth);
                self.block(c, e, depth + 1);
            } else {
                self.spread(c, e, &mut run, 0);
            }
        }
        self.flush(&mut run, depth);
    }

    /// `<font>` ou `<span>` com vários `<br>` dentro: os filhos entram no
    /// lugar dele, para as quebras duplas separarem parágrafos.
    fn spread(&self, id: NodeId, e: &ElementData, run: &mut Vec<NodeId>, depth: usize) {
        let wraps = matches!(&*e.tag, "font" | "span" | "big" | "small" | "b" | "i");
        if depth > 8 || !wraps || self.scores.of(id).brs < 4 {
            run.push(id);
            return;
        }
        for c in kids(self.doc, id) {
            match self.el(c) {
                Some(e) => self.spread(c, e, run, depth + 1),
                None => run.push(c),
            }
        }
    }

    /// Texto solto entre blocos vira parágrafo; uma imagem sozinha, figura.
    fn flush(&mut self, run: &mut Vec<NodeId>, depth: usize) {
        let ids = std::mem::take(run);
        self.paragraph("p", None, &ids, depth);
    }

    fn paragraph(&mut self, tag: &str, own: Option<NodeId>, ids: &[NodeId], depth: usize) {
        let chars: u32 = ids.iter().map(|i| self.scores.of(*i).chars).sum();
        if chars == 0 {
            for i in ids {
                self.figure(*i, depth);
            }
            return;
        }
        // `<br><br>` separa parágrafos em páginas antigas.
        let mut parts: Vec<&[NodeId]> = Vec::new();
        let is_br = |i: NodeId| self.doc.is_tag(i, "br");
        let blank =
            |i: NodeId| matches!(self.doc.data(i), NodeData::Text(t) if t.trim().is_empty());
        let (mut from, mut k) = (0, 0);
        while tag == "p" && k < ids.len() {
            if is_br(ids[k]) {
                let mut e = k + 1;
                let mut n = 1;
                while e < ids.len() && (is_br(ids[e]) || blank(ids[e])) {
                    n += usize::from(is_br(ids[e]));
                    e += 1;
                }
                if n >= 2 {
                    parts.push(&ids[from..k]);
                    from = e;
                }
                k = e;
            } else {
                k += 1;
            }
        }
        parts.push(&ids[from..]);
        for part in parts {
            let start = self.o.html.len();
            match own {
                Some(i) => self.open(tag, i),
                None => {
                    self.o.html.push('<');
                    self.o.html.push_str(tag);
                    self.o.html.push('>');
                }
            }
            let inner = self.o.html.len();
            let chars = self.o.chars;
            self.space = true;
            for i in part {
                self.inline(*i, depth + 1);
            }
            let empty = self.o.chars == chars && !self.o.html[inner..].contains("<img");
            if empty {
                self.o.html.truncate(start);
            } else {
                let keep = self.o.html.trim_end().len();
                self.o.html.truncate(keep);
                self.close(tag);
                self.o.html.push('\n');
                self.content();
            }
        }
    }

    fn block(&mut self, id: NodeId, e: &'a ElementData, depth: usize) {
        if depth > MAX_DEPTH || self.full() {
            return;
        }
        let tag: &str = &e.tag;
        let kids = kids(self.doc, id);
        match tag {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => self.heading(id, tag, &kids, depth),
            // Legenda solta, sem a imagem dela.
            "p" if self.scores.of(id).chars < 200
                && self.doc.text_content(id).contains("— Foto:") => {}
            "p" | "address" if !self.scores.has_blocks(id) => {
                self.paragraph("p", Some(id), &kids, depth)
            }
            "pre" => self.pre(id),
            "hr" => {
                if self.heads.is_empty() && !self.o.html.is_empty() {
                    self.o.html.push_str("<hr>\n");
                }
            }
            "ul" | "ol" => self.list(id, tag, e, depth),
            "li" | "dt" | "dd" => self.item(tag, id, depth),
            "dl" | "blockquote" => self.wrap(tag, id, depth),
            "figure" => self.figure_block(id, depth),
            "table" => self.table(id, e, depth),
            "summary" => self.paragraph("p", None, &kids, depth),
            "iframe" | "video" => self.embed(e),
            _ => {
                let w = self.scores.of(id);
                // Bloco só de links ("leia mais", botões, etiquetas).
                if w.value == 0.0 && w.chars > 0 && w.links * 10 > w.chars * 7 {
                    return;
                }
                self.blocks(id, depth);
            }
        }
    }

    /// Um bloco com blocos dentro, descartado se ficar vazio.
    fn wrap(&mut self, tag: &str, id: NodeId, depth: usize) {
        let start = self.o.html.len();
        self.open(tag, id);
        let inner = self.o.html.len();
        let heads = std::mem::take(&mut self.heads);
        self.blocks(id, depth);
        self.drop_heads(0);
        if self.o.html.len() == inner {
            self.o.html.truncate(start);
            self.heads = heads;
        } else {
            self.close(tag);
            self.o.html.push('\n');
        }
    }

    fn item(&mut self, tag: &str, id: NodeId, depth: usize) {
        if self.scores.has_blocks(id) {
            self.wrap(tag, id, depth);
        } else {
            let kids = kids(self.doc, id);
            self.paragraph(tag, Some(id), &kids, depth);
        }
    }

    fn heading(&mut self, id: NodeId, tag: &str, kids: &[NodeId], depth: usize) {
        let text = self.doc.text_content(id);
        let n = norm(&text);
        // O título da página já aparece no topo.
        if n.is_empty() || (n == self.title && self.o.chars < 600) {
            return;
        }
        let level = tag.as_bytes()[1] - b'0';
        self.drop_heads(level);
        let at = self.o.html.len();
        let level = level.max(2);
        let name = ["h2", "h3", "h4", "h5", "h6"][(level - 2) as usize];
        let mut heads = std::mem::take(&mut self.heads);
        self.paragraph(name, Some(id), kids, depth);
        if self.o.html.len() > at {
            heads.push((level, at));
        }
        self.heads = heads;
    }

    fn list(&mut self, id: NodeId, tag: &str, e: &ElementData, depth: usize) {
        let w = self.scores.of(id);
        let refs = e
            .classes()
            .any(|c| c.contains("reference") || c.contains("footnote"));
        let items = self
            .doc
            .element_children(id)
            .filter(|c| self.doc.is_tag(*c, "li"))
            .count() as u32;
        // Lista de links curtos: menu, etiquetas, "leia também".
        if !refs && w.links * 100 > w.chars * 75 && w.value < 40.0 * items.max(1) as f32 {
            return;
        }
        self.wrap(tag, id, depth);
    }

    // ------------------------------------------------------------ tabelas

    fn table(&mut self, id: NodeId, e: &ElementData, depth: usize) {
        let mut rows: Vec<NodeId> = Vec::new();
        let mut caption = None;
        for c in self.doc.element_children(id) {
            match self.doc.tag(c).unwrap_or("") {
                "tr" => rows.push(c),
                "caption" => caption = Some(c),
                "thead" | "tbody" | "tfoot" => rows.extend(
                    self.doc
                        .element_children(c)
                        .filter(|r| self.doc.is_tag(*r, "tr")),
                ),
                _ => {}
            }
        }
        let cells = |r: NodeId| {
            self.doc
                .element_children(r)
                .filter(|c| matches!(self.doc.tag(*c), Some("td" | "th")))
                .collect::<Vec<_>>()
        };
        let cols = rows.iter().map(|r| cells(*r).len()).max().unwrap_or(0);
        let nested = self
            .doc
            .descendants(id)
            .any(|d| d != id && self.doc.is_tag(d, "table"));
        let layout = matches!(e.attr("role"), Some("presentation" | "none")) || nested;
        if layout || cols < 2 || rows.len() < 2 {
            // Tabela de diagramação: só o conteúdo.
            for r in rows {
                for c in cells(r) {
                    let w = self.scores.of(c);
                    if w.value == 0.0 && w.links * 10 > w.chars * 7 {
                        continue;
                    }
                    self.blocks(c, depth + 1);
                }
            }
            return;
        }
        let start = self.o.html.len();
        let chars = self.o.chars;
        self.o.html.push_str("<div class=\"rt\"><table>");
        if let Some(c) = caption {
            let kids = kids(self.doc, c);
            self.paragraph("caption", None, &kids, depth);
        }
        for r in rows {
            self.o.html.push_str("<tr>");
            for c in cells(r) {
                let Some(ce) = self.el(c) else { continue };
                let tag = if &*ce.tag == "th" { "th" } else { "td" };
                self.o.html.push('<');
                self.o.html.push_str(tag);
                for a in ["colspan", "rowspan"] {
                    if let Some(n) = ce.attr(a).and_then(|v| v.trim().parse::<u16>().ok()) {
                        if (2..=100).contains(&n) {
                            self.o.html.push_str(&format!(" {a}=\"{n}\""));
                        }
                    }
                }
                self.o.html.push('>');
                if self.scores.has_blocks(c) {
                    self.blocks(c, depth + 1);
                } else {
                    self.space = true;
                    for k in kids(self.doc, c) {
                        self.inline(k, depth + 1);
                    }
                }
                self.close(tag);
            }
            self.o.html.push_str("</tr>");
        }
        self.o.html.push_str("</table></div>\n");
        if self.o.chars == chars {
            self.o.html.truncate(start);
        } else {
            self.content();
        }
    }

    // ------------------------------------------------------------- código

    fn pre(&mut self, id: NodeId) {
        let mut s = String::new();
        self.pre_text(id, &mut s, 0);
        let t = s.trim_end().trim_start_matches(['\n', '\r']);
        if t.trim().is_empty() {
            return;
        }
        // Etiqueta da linguagem logo acima do código (`js`, `rust`).
        if let Some((_, tail)) = self.o.html.rsplit_once("<p>") {
            let word = tail.strip_suffix("</p>\n").unwrap_or("");
            if (1..=12).contains(&word.len())
                && word
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'#'))
            {
                let keep = self.o.html.len() - tail.len() - 3;
                self.o.html.truncate(keep);
            }
        }
        self.o.html.push_str("<pre><code>");
        esc(t, &mut self.o.html);
        self.o.html.push_str("</code></pre>\n");
        self.o.chars += t.chars().filter(|c| !c.is_whitespace()).count() as u32;
        self.content();
    }

    fn pre_text(&self, id: NodeId, s: &mut String, depth: usize) {
        if depth > MAX_DEPTH || s.len() > MAX_OUT / 4 {
            return;
        }
        for c in kids(self.doc, id) {
            match self.doc.data(c) {
                NodeData::Text(t) => s.push_str(t),
                NodeData::Element(e) => {
                    let gutter = e.classes().any(|k| {
                        matches!(
                            k,
                            "line-numbers-rows" | "lineno" | "linenos" | "gutter" | "line-number"
                        )
                    });
                    if gutter || matches!(&*e.tag, "button" | "script" | "style" | "svg") {
                        continue;
                    }
                    if &*e.tag == "br" {
                        s.push('\n');
                        continue;
                    }
                    let block = is_block(&e.tag);
                    if block && !s.is_empty() && !s.ends_with('\n') {
                        s.push('\n');
                    }
                    self.pre_text(c, s, depth + 1);
                    if block && !s.ends_with('\n') {
                        s.push('\n');
                    }
                }
                _ => {}
            }
        }
    }

    // ------------------------------------------------------------ imagens

    /// Imagem de abertura: uma `<figure>`/`<picture>` antes do corpo, dentro
    /// do mesmo `<article>` ou `<main>`.
    fn lead(&self, root: NodeId) -> Option<NodeId> {
        let mut top = self.doc.parent(root)?;
        loop {
            let t = self.doc.tag(top)?;
            if matches!(t, "article" | "main") {
                break;
            }
            if t == "body" || t == "html" {
                return None;
            }
            top = self.doc.parent(top)?;
        }
        for d in self.doc.descendants(top) {
            if d == root {
                return None;
            }
            let Some(e) = self.el(d) else { continue };
            if self.scores.is_junk(d) {
                continue;
            }
            if matches!(&*e.tag, "figure" | "picture" | "img") {
                let big = self
                    .first_image(d)
                    .and_then(|i| self.el(i))
                    .is_some_and(|i| dim(i, "width").map_or(true, |w| w >= 300));
                let mut p = Some(d);
                let mut dead = false;
                while let Some(x) = p.filter(|x| *x != top) {
                    dead |= self.scores.is_junk(x);
                    p = self.doc.parent(x);
                }
                if big && !dead {
                    return Some(d);
                }
            }
        }
        None
    }

    fn first_image(&self, id: NodeId) -> Option<NodeId> {
        if self.doc.is_tag(id, "img") {
            return Some(id);
        }
        self.doc
            .descendants(id)
            .find(|d| self.doc.is_tag(*d, "img"))
    }

    fn figure_block(&mut self, id: NodeId, depth: usize) {
        let rich = self.doc.descendants(id).any(|d| {
            matches!(
                self.doc.tag(d),
                Some("pre" | "table" | "blockquote" | "iframe")
            )
        });
        if rich {
            self.blocks(id, depth);
        } else {
            self.figure(id, depth);
        }
    }

    /// Todas as imagens de `id` numa figura, com a legenda.
    fn figure(&mut self, id: NodeId, depth: usize) {
        if self.scores.is_junk(id) {
            return;
        }
        let mut imgs = Vec::new();
        let mut caption = None;
        for d in std::iter::once(id).chain(self.doc.descendants(id)) {
            match self.doc.tag(d) {
                Some("img") => imgs.push(d),
                Some("figcaption") => caption = caption.or(Some(d)),
                _ => {}
            }
        }
        let start = self.o.html.len();
        self.o.html.push_str("<figure>");
        let mut n = 0;
        for i in imgs {
            n += usize::from(self.image(i, true));
        }
        if n == 0 {
            self.o.html.truncate(start);
            return;
        }
        if let Some(c) = caption {
            let heads = std::mem::take(&mut self.heads);
            let words = self.o.words;
            self.o.html.push_str("<figcaption>");
            self.space = true;
            self.caption(c, depth + 1);
            self.o.html.push_str("</figcaption>");
            self.o.words = words;
            self.heads = heads;
        }
        self.o.html.push_str("</figure>\n");
        self.content();
    }

    fn caption(&mut self, id: NodeId, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        for c in kids(self.doc, id) {
            if self.el(c).is_some() && self.scores.has_blocks(c) {
                self.caption(c, depth + 1);
            } else {
                self.inline(c, depth + 1);
            }
            if self.el(c).is_some_and(|e| is_block(&e.tag)) && !self.space {
                self.o.html.push(' ');
                self.space = true;
            }
        }
    }

    /// Escreve a imagem (uma vez só por endereço). `alone`: numa figura.
    fn image(&mut self, id: NodeId, alone: bool) -> bool {
        let Some(e) = self.el(id) else { return false };
        let (w, h) = (dim(e, "width"), dim(e, "height"));
        let small = w.is_some_and(|w| w <= 64) || h.is_some_and(|h| h <= 48);
        let inline = small
            || e.classes()
                .any(|c| c.contains("math") || c.contains("emoji") || c.contains("latex"));
        if alone && (small || w.is_some_and(|w| w <= 100)) {
            return false;
        }
        let Some(src) = self.source(id, e) else {
            return false;
        };
        if !inline && !self.images.insert(src.clone()) {
            return false;
        }
        let o = &mut self.o.html;
        o.push_str("<img src=\"");
        esc(&src, o);
        o.push('"');
        if inline {
            o.push_str(" class=\"ri\"");
        }
        if let Some(a) = e.attr("alt").map(str::trim).filter(|a| !a.is_empty()) {
            o.push_str(" alt=\"");
            esc(a, o);
            o.push('"');
        }
        if let (Some(w), Some(h)) = (w, h) {
            o.push_str(&format!(" width=\"{w}\" height=\"{h}\""));
        }
        o.push('>');
        self.space = false;
        true
    }

    /// O melhor endereço da imagem, contando os de carregamento preguiçoso.
    fn source(&self, id: NodeId, e: &ElementData) -> Option<String> {
        let mut sets: Vec<&str> = Vec::new();
        for a in ["data-srcset", "data-lazy-srcset", "srcset"] {
            sets.extend(e.attr(a));
        }
        // `<picture>`: os `<source>` do mesmo grupo, se o Rush os decodifica.
        let pic = self
            .doc
            .parent(id)
            .filter(|p| self.doc.is_tag(*p, "picture"));
        let mut from_pic: Vec<&str> = Vec::new();
        for s in pic.into_iter().flat_map(|p| self.doc.element_children(p)) {
            if let Some(s) = self.el(s).filter(|s| &*s.tag == "source") {
                let known = s.attr("type").map_or(true, |t| {
                    matches!(t, "image/jpeg" | "image/png" | "image/webp" | "image/gif")
                });
                if known {
                    from_pic.extend(s.attr("srcset").or_else(|| s.attr("data-srcset")));
                }
            }
        }
        let best = |sets: &[&str]| {
            sets.iter()
                .filter_map(|s| from_srcset(s))
                .find_map(|u| self.http(&u))
        };
        if let Some(u) = best(&sets) {
            return Some(u);
        }
        for a in [
            "data-src",
            "data-original",
            "data-lazy-src",
            "data-url",
            "src",
        ] {
            let Some(v) = e.attr(a).map(str::trim) else {
                continue;
            };
            let l = v.to_ascii_lowercase();
            let fake = v.is_empty()
                || l.starts_with("data:")
                || [
                    "placeholder",
                    "spacer.",
                    "blank.",
                    "/pixel",
                    "1x1",
                    "transparent.",
                ]
                .iter()
                .any(|p| l.contains(p));
            if !fake {
                if let Some(u) = self.http(v) {
                    return Some(u);
                }
            }
        }
        best(&from_pic)
    }

    fn http(&self, u: &str) -> Option<String> {
        (self.resolve)(u.trim()).filter(|u| u.starts_with("https://") || u.starts_with("http://"))
    }

    /// Vídeo incorporado: o link para vê-lo no site de origem.
    fn embed(&mut self, e: &ElementData) {
        let Some(src) = e
            .attr("src")
            .or_else(|| e.attr("data-src"))
            .and_then(|s| self.http(s))
        else {
            return;
        };
        let (url, label) = if &*e.tag == "video" {
            (src, "Vídeo")
        } else if let Some(id) = ["youtube.com/embed/", "youtube-nocookie.com/embed/"]
            .iter()
            .find_map(|p| src.split_once(p))
            .map(|p| p.1.split(['?', '&', '/', '#']).next().unwrap_or(""))
            .filter(|i| !i.is_empty() && *i != "videoseries")
        {
            (
                format!("https://www.youtube.com/watch?v={id}"),
                "Vídeo no YouTube",
            )
        } else if src.contains("player.vimeo.com/video/") {
            (
                src.replacen("player.vimeo.com/video/", "vimeo.com/", 1),
                "Vídeo no Vimeo",
            )
        } else {
            return;
        };
        self.o.html.push_str("<p class=\"rv\"><a href=\"");
        esc(&url, &mut self.o.html);
        self.o.html.push_str("\">");
        self.o.html.push_str(label);
        self.o.html.push_str("</a></p>\n");
        self.content();
    }

    // -------------------------------------------------------------- texto

    fn text(&mut self, s: &str) {
        self.count(s);
        for c in s.chars() {
            if c.is_whitespace() && c != '\u{a0}' && c != '\u{202f}' {
                if !self.space {
                    self.o.html.push(' ');
                }
                self.space = true;
            } else {
                let mut b = [0; 4];
                esc(c.encode_utf8(&mut b), &mut self.o.html);
                self.space = false;
            }
        }
    }

    fn inline(&mut self, id: NodeId, depth: usize) {
        if depth > MAX_DEPTH || self.full() {
            return;
        }
        let e = match self.doc.data(id) {
            NodeData::Text(t) => return self.text(t),
            NodeData::Element(e) => e,
            _ => return,
        };
        let tag: &str = &e.tag;
        if self.scores.is_junk(id) {
            return;
        }
        match tag {
            "br" => {
                self.o.html.push_str("<br>");
                self.space = true;
                return;
            }
            "wbr" => {
                self.o.html.push_str("<wbr>");
                return;
            }
            "img" => {
                self.image(id, false);
                return;
            }
            "a" if !self.in_link => {
                if let Some(href) = e.attr("href").and_then(|h| self.href(h)) {
                    let start = self.o.html.len();
                    self.o.html.push_str("<a href=\"");
                    esc(&href, &mut self.o.html);
                    self.o.html.push_str("\">");
                    let inner = self.o.html.len();
                    self.in_link = true;
                    self.inlines(id, depth);
                    self.in_link = false;
                    if self.o.html.len() == inner {
                        self.o.html.truncate(start);
                    } else {
                        self.o.html.push_str("</a>");
                    }
                    return;
                }
            }
            _ => {}
        }
        match inline_tag(tag) {
            Some(t) => {
                let start = self.o.html.len();
                // Os alvos das notas de rodapé costumam ser `<sup id>`.
                self.open(t, id);
                let inner = self.o.html.len();
                self.inlines(id, depth);
                if self.o.html.len() == inner {
                    self.o.html.truncate(start);
                } else {
                    self.close(t);
                }
            }
            None => self.inlines(id, depth),
        }
    }

    fn inlines(&mut self, id: NodeId, depth: usize) {
        for c in kids(self.doc, id) {
            self.inline(c, depth + 1);
        }
    }

    fn href(&self, h: &str) -> Option<String> {
        let h = h.trim();
        if let Some(f) = h.strip_prefix('#') {
            return (!f.is_empty()).then(|| format!("#r-{f}"));
        }
        if h.len() > 7 && h[..7].eq_ignore_ascii_case("mailto:") {
            return Some(h.to_string());
        }
        self.http(h)
    }
}

fn dim(e: &ElementData, name: &str) -> Option<u32> {
    let v = e.attr(name)?.trim();
    let v = v.strip_suffix("px").unwrap_or(v);
    v.parse::<f32>()
        .ok()
        .filter(|n| *n > 0.0 && *n < 20000.0)
        .map(|n| n as u32)
}

/// O maior candidato até 1600 px de um `srcset` (ou o de maior densidade).
fn from_srcset(s: &str) -> Option<String> {
    let mut best: Option<(f32, &str)> = None;
    let mut rest = s.trim();
    while !rest.is_empty() {
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let (mut url, tail) = rest.split_at(end);
        let mut desc = "";
        let mut next = tail;
        if let Some(u) = url.strip_suffix(',') {
            url = u;
        } else {
            let c = tail.find(',').unwrap_or(tail.len());
            desc = tail[..c].trim();
            next = tail.get(c + 1..).unwrap_or("");
        }
        let n: f32 = desc
            .trim_end_matches(['w', 'x', 'h'])
            .trim()
            .parse()
            .unwrap_or(1.0);
        let score = if desc.ends_with('w') && n > 1600.0 {
            1600.0 / n
        } else {
            n
        };
        if !url.is_empty() && !url.starts_with("data:") && best.map_or(true, |b| score > b.0) {
            best = Some((score, url));
        }
        rest = next.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
    }
    best.map(|b| b.1.to_string())
}

#[cfg(test)]
pub fn srcset(s: &str) -> Option<String> {
    from_srcset(s)
}
