//! Parser de XML 1.0 com espaços de nomes, para `DOMParser` e
//! `XMLHttpRequest.responseXML`.
//!
//! Ao contrário do HTML, um erro de boa formação para a leitura: quem chama
//! recebe a mensagem com linha e coluna e a árvore até ali (o navegador a
//! mostra num `<parsererror>`). DTD externa nunca é buscada; entidades
//! internas de texto são expandidas, com um teto contra a expansão
//! exponencial ("billion laughs").

use std::collections::HashMap;

use rush_dom::{
    doctype_data, svg_attr_case, svg_tag_case, Attr, Document, ElementData, NodeData, NodeId, Ns,
    Special,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XmlError {
    pub message: String,
    pub line: usize,
    pub column: usize,
}

/// Total de bytes que a expansão de entidades pode produzir.
const MAX_EXPANSION: usize = 1 << 20;
/// Níveis de elementos abertos (o mesmo teto do Chrome).
const MAX_DEPTH: usize = 5000;

struct Xml<'a> {
    s: &'a str,
    b: &'a [u8],
    pos: usize,
    doc: Document,
    /// Entidades internas (`<!ENTITY nome "texto">`).
    entities: HashMap<String, String>,
    /// Doctype de XHTML: valem os nomes de entidade do HTML.
    html_entities: bool,
    expanded: usize,
    stack: Vec<Open>,
}

struct Open {
    node: NodeId,
    name: String,
    /// Prefixo → URI declarados neste elemento.
    ns: Vec<(String, String)>,
}

fn is_ws(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r')
}

fn name_start(c: char) -> bool {
    c == ':'
        || c == '_'
        || c.is_ascii_alphabetic()
        || matches!(c, '\u{c0}'..='\u{d6}' | '\u{d8}'..='\u{f6}' | '\u{f8}'..='\u{2ff}'
            | '\u{370}'..='\u{37d}' | '\u{37f}'..='\u{1fff}' | '\u{200c}'..='\u{200d}'
            | '\u{2070}'..='\u{218f}' | '\u{2c00}'..='\u{2fef}' | '\u{3001}'..='\u{d7ff}'
            | '\u{f900}'..='\u{fdcf}' | '\u{fdf0}'..='\u{fffd}' | '\u{10000}'..='\u{effff}')
}

fn name_char(c: char) -> bool {
    name_start(c)
        || matches!(c, '-' | '.' | '0'..='9' | '\u{b7}' | '\u{300}'..='\u{36f}' | '\u{203f}'..='\u{2040}')
}

fn valid_char(c: u32) -> Option<char> {
    let ok = matches!(c, 9 | 10 | 13 | 0x20..=0xd7ff | 0xe000..=0xfffd | 0x10000..=0x10ffff);
    if ok {
        char::from_u32(c)
    } else {
        None
    }
}

/// Nome válido em XML (para `createElementNS`, `createProcessingInstruction`).
pub fn is_name(s: &str) -> bool {
    let mut it = s.chars();
    it.next().is_some_and(name_start) && it.all(name_char)
}

type Res<T> = Result<T, String>;

/// Analisa um documento XML. No erro, devolve também a árvore lida até ali.
pub fn parse(src: &str) -> (Document, Option<XmlError>) {
    let src = src.strip_prefix('\u{feff}').unwrap_or(src);
    let norm = crate::normalize(src);
    let mut x = Xml {
        s: &norm,
        b: norm.as_bytes(),
        pos: 0,
        doc: Document::new(),
        entities: HashMap::new(),
        html_entities: false,
        expanded: 0,
        stack: Vec::new(),
    };
    let err = x.document().err().map(|message| {
        let before = &x.s[..x.pos.min(x.s.len())];
        let line_start = before.rfind('\n').map_or(0, |i| i + 1);
        XmlError {
            message,
            line: before.matches('\n').count() + 1,
            column: before[line_start..].chars().count() + 1,
        }
    });
    (x.doc, err)
}

impl<'a> Xml<'a> {
    fn peek(&self) -> Option<u8> {
        self.b.get(self.pos).copied()
    }

    fn at(&self, pat: &str) -> bool {
        self.b[self.pos..].starts_with(pat.as_bytes())
    }

    fn skip_ws(&mut self) -> bool {
        let start = self.pos;
        while self.peek().is_some_and(is_ws) {
            self.pos += 1;
        }
        self.pos > start
    }

    fn eat(&mut self, pat: &str) -> bool {
        let ok = self.at(pat);
        if ok {
            self.pos += pat.len();
        }
        ok
    }

    fn until(&mut self, pat: &str, what: &str) -> Res<&'a str> {
        let rest = &self.s[self.pos..];
        match rest.find(pat) {
            Some(i) => {
                self.pos += i + pat.len();
                Ok(&rest[..i])
            }
            None => {
                self.pos = self.b.len();
                Err(format!("{what} not terminated"))
            }
        }
    }

    fn name(&mut self) -> Res<&'a str> {
        let rest = &self.s[self.pos..];
        let end = rest
            .char_indices()
            .find(|(i, c)| {
                if *i == 0 {
                    !name_start(*c)
                } else {
                    !name_char(*c)
                }
            })
            .map_or(rest.len(), |(i, _)| i);
        if end == 0 {
            return Err("StartTag: invalid element name".into());
        }
        self.pos += end;
        Ok(&rest[..end])
    }

    fn cur(&self) -> NodeId {
        self.stack.last().map_or(NodeId::ROOT, |o| o.node)
    }

    fn document(&mut self) -> Res<()> {
        if self.at("<?xml") && self.b.get(self.pos + 5).copied().is_some_and(is_ws) {
            self.pos += 5;
            self.until("?>", "XML declaration")?;
        }
        let mut root = false;
        while self.pos < self.b.len() {
            if self.stack.is_empty() {
                self.skip_ws();
                if self.pos >= self.b.len() {
                    break;
                }
            }
            if self.peek() != Some(b'<') {
                if self.stack.is_empty() {
                    return Err(if root {
                        "Extra content at the end of the document".into()
                    } else {
                        "Start tag expected, '<' not found".into()
                    });
                }
                self.text()?;
            } else if self.eat("<!--") {
                let t = self.until("--", "Comment")?;
                if !self.eat(">") {
                    return Err("Double hyphen within comment".into());
                }
                let c = self.doc.create(NodeData::Comment(t.into()));
                self.doc.append(self.cur(), c);
            } else if self.at("<?") {
                self.pos += 2;
                let target = self.name()?;
                if target.eq_ignore_ascii_case("xml") {
                    return Err("XML declaration allowed only at the start of the document".into());
                }
                let data = self.until("?>", "Processing instruction")?;
                let c = self.doc.create(NodeData::Comment(
                    format!("{target} {}", data.trim_start_matches([' ', '\t', '\n'])).into(),
                ));
                self.doc.set_special(c, Special::Pi);
                self.doc.append(self.cur(), c);
            } else if self.at("<![CDATA[") {
                if self.stack.is_empty() {
                    return Err("Start tag expected, '<' not found".into());
                }
                self.pos += 9;
                let t = self.until("]]>", "CData section")?;
                let c = self.doc.create(NodeData::Text(t.to_string()));
                self.doc.set_special(c, Special::CData);
                self.doc.append(self.cur(), c);
            } else if self.at("<!DOCTYPE") {
                if root || !self.stack.is_empty() {
                    return Err("Misplaced DOCTYPE declaration".into());
                }
                self.doctype()?;
            } else if self.at("</") {
                self.close()?;
            } else {
                if self.stack.is_empty() && root {
                    return Err("Extra content at the end of the document".into());
                }
                root = true;
                self.open()?;
            }
        }
        if let Some(o) = self.stack.last() {
            return Err(format!("Premature end of data in tag {}", o.name));
        }
        if !root {
            return Err("Document is empty".into());
        }
        Ok(())
    }

    fn text(&mut self) -> Res<()> {
        let rest = &self.s[self.pos..];
        let end = rest.find('<').unwrap_or(rest.len());
        let raw = &rest[..end];
        if let Some(i) = raw.find("]]>") {
            self.pos += i;
            return Err("Sequence ']]>' not allowed in content".into());
        }
        let t = self.references(raw, 0)?;
        if let Some(c) = t.chars().find(|c| valid_char(*c as u32).is_none()) {
            return Err(format!("PCDATA invalid Char value {}", c as u32));
        }
        self.pos += end;
        // `append_text` juntaria com uma seção CDATA vizinha.
        let c = self.doc.create(NodeData::Text(t));
        self.doc.append(self.cur(), c);
        Ok(())
    }

    /// Expande `&...;` num trecho.
    fn references(&mut self, raw: &str, depth: u8) -> Res<String> {
        if !raw.contains('&') {
            return Ok(raw.to_string());
        }
        let mut out = String::with_capacity(raw.len());
        let mut rest = raw;
        while let Some(i) = rest.find('&') {
            out.push_str(&rest[..i]);
            rest = &rest[i + 1..];
            let Some(e) = rest.find(';').filter(|e| *e > 0) else {
                return Err("xmlParseEntityRef: no name".into());
            };
            let name = &rest[..e];
            rest = &rest[e + 1..];
            if let Some(num) = name.strip_prefix('#') {
                let code = match num.strip_prefix('x') {
                    Some(h) => u32::from_str_radix(h, 16),
                    None => num.parse(),
                };
                match code.ok().and_then(valid_char) {
                    Some(c) => out.push(c),
                    None => return Err("xmlParseCharRef: invalid xmlChar value".into()),
                }
                continue;
            }
            match name {
                "amp" => out.push('&'),
                "lt" => out.push('<'),
                "gt" => out.push('>'),
                "quot" => out.push('"'),
                "apos" => out.push('\''),
                _ => {
                    if !is_name(name) {
                        return Err("xmlParseEntityRef: no name".into());
                    }
                    if let Some(v) = self.entities.get(name).cloned() {
                        self.expanded += v.len();
                        if depth > 16 || self.expanded > MAX_EXPANSION {
                            return Err("Detected an entity reference loop".into());
                        }
                        let v = self.references(&v, depth + 1)?;
                        out.push_str(&v);
                    } else {
                        let full = format!("&{name};");
                        let v = crate::decode_entities(&full);
                        if !self.html_entities || v == full {
                            return Err(format!("Entity '{name}' not defined"));
                        }
                        out.push_str(&v);
                    }
                }
            }
        }
        out.push_str(rest);
        Ok(out)
    }

    fn quoted(&mut self) -> Res<&'a str> {
        self.skip_ws();
        match self.peek() {
            Some(q @ (b'"' | b'\'')) => {
                self.pos += 1;
                self.until(if q == b'"' { "\"" } else { "'" }, "Literal")
            }
            _ => Err("Literal expected".into()),
        }
    }

    fn doctype(&mut self) -> Res<()> {
        self.pos += 9;
        if !self.skip_ws() {
            return Err("Space required after '<!DOCTYPE'".into());
        }
        let name = self.name()?;
        self.skip_ws();
        let (mut public, mut system) = ("", "");
        if self.eat("PUBLIC") {
            public = self.quoted()?;
            system = self.quoted()?;
        } else if self.eat("SYSTEM") {
            system = self.quoted()?;
        }
        self.html_entities = public.starts_with("-//W3C//DTD XHTML")
            || public.starts_with("-//W3C//DTD MathML")
            || public.starts_with("-//WAPFORUM//DTD XHTML");
        self.skip_ws();
        if self.eat("[") {
            loop {
                self.skip_ws();
                if self.eat("]") {
                    break;
                }
                if self.eat("<!--") {
                    self.until("-->", "Comment")?;
                } else if self.eat("<!ENTITY") {
                    self.skip_ws();
                    let param = self.eat("%");
                    self.skip_ws();
                    let n = self.name()?.to_string();
                    self.skip_ws();
                    if self.at("\"") || self.at("'") {
                        let v = self.quoted()?.to_string();
                        if !param {
                            self.entities.entry(n).or_insert(v);
                        }
                    }
                    self.until(">", "Entity declaration")?;
                } else if self.eat("<?") {
                    self.until("?>", "Processing instruction")?;
                } else if self.eat("<!") {
                    self.until(">", "Markup declaration")?;
                } else if self.eat("%") {
                    self.until(";", "Parameter entity reference")?;
                } else {
                    return Err("DOCTYPE improperly terminated".into());
                }
            }
            self.skip_ws();
        }
        if !self.eat(">") {
            return Err("DOCTYPE improperly terminated".into());
        }
        let d = self
            .doc
            .create(NodeData::Doctype(doctype_data(name, public, system)));
        self.doc.append(NodeId::ROOT, d);
        Ok(())
    }

    fn lookup(&self, prefix: &str, own: &[(String, String)]) -> Option<String> {
        if prefix == "xml" {
            return Some("http://www.w3.org/XML/1998/namespace".into());
        }
        own.iter()
            .rev()
            .chain(self.stack.iter().rev().flat_map(|o| o.ns.iter().rev()))
            .find(|(p, _)| p == prefix)
            .map(|(_, u)| u.clone())
    }

    fn open(&mut self) -> Res<()> {
        self.pos += 1;
        let name = self.name()?.to_string();
        let mut attrs: Vec<(String, String)> = Vec::new();
        let mut own: Vec<(String, String)> = Vec::new();
        let empty = loop {
            let ws = self.skip_ws();
            if self.eat("/>") {
                break true;
            }
            if self.eat(">") {
                break false;
            }
            if self.pos >= self.b.len() {
                return Err(format!("Couldn't find end of Start Tag {name}"));
            }
            if !ws {
                return Err("attributes construct error".into());
            }
            let start = self.pos;
            let an = self
                .name()
                .map_err(|_| "xmlParseAttribute: no name".to_string())?
                .to_string();
            self.skip_ws();
            if !self.eat("=") {
                return Err(format!("Specification mandates value for attribute {an}"));
            }
            self.skip_ws();
            if !matches!(self.peek(), Some(b'"' | b'\'')) {
                return Err("AttValue: \" or ' expected".into());
            }
            let raw = self
                .quoted()
                .map_err(|_| "AttValue: ' expected".to_string())?;
            if raw.contains('<') {
                return Err("Unescaped '<' not allowed in attributes values".into());
            }
            let v = self.references(raw, 0)?;
            // Normalização: quebras de linha e tabulações literais viram
            // espaço (as que vieram de `&#10;` ficam).
            let v = if raw.contains(['\n', '\t']) && !raw.contains("&#") {
                v.replace(['\n', '\t'], " ")
            } else {
                v
            };
            if attrs.iter().any(|(n, _)| *n == an) {
                self.pos = start;
                return Err(format!("Attribute {an} redefined"));
            }
            if an == "xmlns" {
                own.push((String::new(), v.clone()));
            } else if let Some(p) = an.strip_prefix("xmlns:") {
                own.push((p.to_string(), v.clone()));
            }
            attrs.push((an, v));
        };
        for (an, _) in &attrs {
            if let Some((p, _)) = an.split_once(':') {
                if p != "xmlns" && self.lookup(p, &own).is_none() {
                    return Err(format!(
                        "Namespace prefix {p} for {} on {name} is not defined",
                        an.rsplit(':').next().unwrap_or("")
                    ));
                }
            }
        }
        let uri = match name.split_once(':') {
            Some((p, _)) => match self.lookup(p, &own) {
                Some(u) => Some(u),
                None => {
                    return Err(format!(
                        "Namespace prefix {p} on {} is not defined",
                        name.rsplit(':').next().unwrap_or("")
                    ))
                }
            },
            None => self.lookup("", &own),
        };
        let ns = Ns::from_uri(uri.as_deref());
        let el = self
            .doc
            .create(NodeData::Element(element_data(&name, attrs, ns)));
        self.doc.append(self.cur(), el);
        if !empty {
            if self.stack.len() >= MAX_DEPTH {
                return Err("Excessive depth in document".into());
            }
            self.stack.push(Open {
                node: el,
                name,
                ns: own,
            });
        }
        Ok(())
    }

    fn close(&mut self) -> Res<()> {
        let start = self.pos;
        self.pos += 2;
        let name = self.name()?;
        self.skip_ws();
        if !self.eat(">") {
            return Err("expected '>'".into());
        }
        match self.stack.last() {
            Some(o) if o.name == name => {
                self.stack.pop();
                Ok(())
            }
            Some(o) => {
                let e = format!(
                    "Opening and ending tag mismatch: {} line 0 and {name}",
                    o.name
                );
                self.pos = start;
                Err(e)
            }
            None => {
                self.pos = start;
                Err("Extra content at the end of the document".into())
            }
        }
    }
}

/// Monta um elemento a partir de nomes com a grafia original, guardando SVG
/// em minúsculas como o resto do motor espera.
pub fn element_data(name: &str, attrs: Vec<(String, String)>, ns: Ns) -> ElementData {
    let svg = ns == Ns::Svg;
    let fold = |n: String, f: fn(&str) -> &str| -> Box<str> {
        if svg && n.bytes().any(|b| b.is_ascii_uppercase()) {
            let low = n.to_ascii_lowercase();
            if f(&low) == n {
                return low.into();
            }
        }
        n.into()
    };
    ElementData {
        tag: fold(name.to_string(), svg_tag_case),
        attrs: attrs
            .into_iter()
            .map(|(n, v)| Attr {
                name: fold(n, svg_attr_case),
                value: v.into(),
            })
            .collect(),
        ns,
        source: None,
        typed: None,
    }
}

/// Serializa como XML (`XMLSerializer`).
pub fn serialize(doc: &Document, id: NodeId) -> String {
    let mut out = String::new();
    write(doc, id, None, &mut out);
    out
}

fn escape(s: &str, attr: bool, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attr => out.push_str("&quot;"),
            '\t' if attr => out.push_str("&#9;"),
            '\n' if attr => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            c => out.push(c),
        }
    }
}

fn write(doc: &Document, id: NodeId, inherited: Option<&str>, out: &mut String) {
    match doc.data(id) {
        NodeData::Text(t) => {
            if doc.special(id) == Some(Special::CData) {
                out.push_str("<![CDATA[");
                out.push_str(t);
                out.push_str("]]>");
            } else {
                escape(t, false, out);
            }
        }
        NodeData::Comment(c) => {
            let (a, b) = if doc.special(id) == Some(Special::Pi) {
                ("<?", "?>")
            } else {
                ("<!--", "-->")
            };
            out.push_str(a);
            out.push_str(c);
            out.push_str(b);
        }
        NodeData::Doctype(d) => {
            let (n, p, s) = rush_dom::doctype_parts(d);
            out.push_str("<!DOCTYPE ");
            out.push_str(n);
            if !p.is_empty() {
                out.push_str(&format!(" PUBLIC \"{p}\""));
            } else if !s.is_empty() {
                out.push_str(" SYSTEM");
            }
            if !s.is_empty() {
                out.push_str(&format!(" \"{s}\""));
            }
            out.push('>');
        }
        NodeData::Document => {
            for c in doc.children(id) {
                write(doc, c, None, out);
            }
        }
        NodeData::Element(e) => {
            let name = e.qualified_name();
            out.push('<');
            out.push_str(name);
            let uri = e.ns.uri();
            let prefix = name.split_once(':').map(|(p, _)| p);
            let mut default = inherited;
            let decl = |n: &str| e.attr(n).is_some();
            match prefix {
                None => {
                    if uri != inherited {
                        // O `xmlns` do próprio elemento só vale se bate com o
                        // espaço de nomes dele.
                        out.push_str(" xmlns=\"");
                        escape(uri.unwrap_or(""), true, out);
                        out.push('"');
                        default = uri;
                    }
                }
                Some(p) => {
                    let key = format!("xmlns:{p}");
                    let known = doc
                        .parent(id)
                        .and_then(|q| lookup_prefix(doc, q, p))
                        .is_some_and(|u| Some(u) == uri);
                    if !decl(&key) && !known {
                        out.push_str(&format!(" {key}=\""));
                        escape(uri.unwrap_or(""), true, out);
                        out.push('"');
                    }
                }
            }
            for a in &e.attrs {
                if &*a.name == "xmlns" && prefix.is_none() {
                    continue;
                }
                out.push(' ');
                out.push_str(if e.ns == Ns::Svg {
                    svg_attr_case(&a.name)
                } else {
                    &a.name
                });
                out.push_str("=\"");
                escape(&a.value, true, out);
                out.push('"');
            }
            let from = doc.template_content(id).unwrap_or(id);
            if doc.first_child(from).is_none() {
                if e.ns == Ns::Html && !crate::VOID.contains(&&*e.tag) {
                    out.push_str("></");
                    out.push_str(name);
                    out.push('>');
                } else if e.ns == Ns::Html {
                    out.push_str(" />");
                } else {
                    out.push_str("/>");
                }
                return;
            }
            out.push('>');
            for c in doc.children(from) {
                write(doc, c, default, out);
            }
            out.push_str("</");
            out.push_str(name);
            out.push('>');
        }
    }
}

/// URI que `prefix` declara em `id` ou nos ancestrais.
pub fn lookup_prefix<'d>(doc: &'d Document, id: NodeId, prefix: &str) -> Option<&'d str> {
    let key = format!("xmlns:{prefix}");
    let mut cur = Some(id);
    while let Some(n) = cur {
        if let Some(e) = doc.element(n) {
            if let Some(v) = e.attr(&key) {
                return Some(v);
            }
            if e.tag.split_once(':').is_some_and(|(p, _)| p == prefix) {
                return e.ns.uri();
            }
        }
        cur = doc.parent(n);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(s: &str) -> Document {
        let (d, e) = parse(s);
        assert_eq!(e, None, "{s}");
        d
    }

    fn err(s: &str) -> String {
        parse(s).1.expect(s).message
    }

    #[test]
    fn names_and_case() {
        let d = ok("<?xml version=\"1.0\"?><Feed xmlns=\"u:a\" xmlns:m=\"u:m\">\n<m:Item Id='1'/><Link>a&amp;b</Link></Feed>");
        let root = d.document_element().unwrap();
        let e = d.element(root).unwrap();
        assert_eq!((&*e.tag, e.ns.uri()), ("Feed", Some("u:a")));
        let item = d.element_children(root).next().unwrap();
        let e = d.element(item).unwrap();
        assert_eq!((&*e.tag, e.ns.uri()), ("m:Item", Some("u:m")));
        assert_eq!(e.attr("Id"), Some("1"));
        let link = d.element_children(root).nth(1).unwrap();
        assert_eq!(d.text_content(link), "a&b");
        assert_eq!(d.parent(link), Some(root));
    }

    #[test]
    fn svg_keeps_engine_case() {
        let src = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 1 1\"><linearGradient id=\"a\"/></svg>";
        let d = ok(src);
        let root = d.document_element().unwrap();
        assert_eq!(d.element(root).unwrap().attr("viewbox"), Some("0 0 1 1"));
        assert!(d.is_tag(d.first_child(root).unwrap(), "lineargradient"));
        assert_eq!(serialize(&d, NodeId::ROOT), src);
    }

    #[test]
    fn cdata_pi_entities() {
        let src = "<!DOCTYPE r [<!ENTITY eu \"oi &#33;\">]><r><?php a b?><![CDATA[<x>]]>&eu;</r>";
        let d = ok(src);
        let r = d.document_element().unwrap();
        let k: Vec<_> = d.children(r).collect();
        assert_eq!(d.special(k[0]), Some(Special::Pi));
        assert_eq!(d.special(k[1]), Some(Special::CData));
        assert_eq!(d.text_content(r), "<x>oi !");
        assert_eq!(serialize(&d, r), "<r><?php a b?><![CDATA[<x>]]>oi !</r>");
    }

    #[test]
    fn errors() {
        assert!(err("<a><b></a>").contains("mismatch"));
        assert!(err("<a>").contains("Premature"));
        assert!(err("<a b=1/>").contains("AttValue"));
        assert!(err("<a/><b/>").contains("Extra content"));
        assert!(err("<a>&nbsp;</a>").contains("nbsp"));
        assert!(err("<x:a/>").contains("prefix"));
        assert!(err("").contains("empty"));
        assert!(err("{\"a\":1}").contains("Start tag"));
        let bomb = "<!DOCTYPE a [<!ENTITY a \"xxxxxxxxxx\"><!ENTITY b \"&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;\"><!ENTITY c \"&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;\"><!ENTITY d \"&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;\"><!ENTITY e \"&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;\"><!ENTITY f \"&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;\"><!ENTITY g \"&f;&f;&f;&f;&f;&f;&f;&f;&f;&f;\">]><a>&g;</a>";
        assert!(err(bomb).contains("loop"));
        let (_, e) = parse("<a>\n  <b></c></a>");
        let e = e.unwrap();
        assert_eq!((e.line, e.column), (2, 6));
    }
}
