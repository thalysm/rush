//! Pseudo-elementos gerados (`::before`/`::after`): o layout trabalha sobre
//! nós do DOM, então os pseudo-elementos viram elementos de verdade numa
//! cópia do documento, com o texto de `content` já resolvido (contadores,
//! aspas e `attr()`).

use rush_dom::{Document, NodeId};

use crate::ext::{format_counter, ContentItem};
use crate::{ComputedStyle, Display, Styles, TAG_TEXT};

/// Tag dos elementos gerados para `::before`/`::after`.
pub const PSEUDO_TAG: &str = "rush-pseudo";

/// Instância de contador: nome, valor e o elemento cujo fim encerra o escopo.
struct Counter {
    name: Box<str>,
    value: i32,
    scope: Option<NodeId>,
}

struct Gen<'a> {
    doc: &'a Document,
    st: &'a Styles,
    out: Document,
    styles: Styles,
    counters: Vec<Counter>,
    quote_depth: usize,
}

impl Styles {
    /// Algum elemento tem `::before`/`::after` gerado?
    pub fn has_generated(&self) -> bool {
        self.table.iter().any(|s| {
            s.pseudo
                .as_ref()
                .is_some_and(|p| p.before.is_some() || p.after.is_some())
        })
    }

    /// Estilo novo para `id` (que pode estar além do fim do mapa).
    fn put(&mut self, id: NodeId, s: ComputedStyle) {
        if self.map.len() <= id.index() {
            self.map.resize(id.index() + 1, u32::MAX);
        }
        self.table.push(s);
        self.map[id.index()] = (self.table.len() - 1) as u32;
    }

    /// `id` usa a mesma entrada de `like`.
    fn share(&mut self, id: NodeId, like: NodeId) {
        if self.map.len() <= id.index() {
            self.map.resize(id.index() + 1, u32::MAX);
        }
        self.map[id.index()] = self.map.get(like.index()).copied().unwrap_or(u32::MAX);
    }
}

/// Cópia do documento e dos estilos com os `::before`/`::after` como
/// elementos ([`PSEUDO_TAG`]) primeiro e último filho do dono. `None`
/// quando nenhum elemento gera pseudo-elementos (o caso comum: nada é
/// copiado).
pub fn materialize_pseudos(doc: &Document, styles: &Styles) -> Option<(Document, Styles)> {
    if !styles.has_generated() && !doc.has_shadows() {
        return None;
    }
    let mut g = Gen {
        doc,
        st: styles,
        out: doc.clone(),
        styles: styles.clone(),
        counters: Vec::new(),
        quote_depth: 0,
    };
    g.walk(NodeId::ROOT);
    Some((g.out, g.styles))
}

impl Gen<'_> {
    fn walk(&mut self, n: NodeId) {
        let (doc, st) = (self.doc, self.st);
        let children: Vec<NodeId> = doc.children(n).collect();
        let style = doc.element(n).and_then(|_| st.get(n));
        let shown = style.is_some_and(|s| s.display != Display::None);
        let shadow = if shown { self.doc.shadow_root(n) } else { None };
        let before_pos = self.out.first_child(n);
        // Contadores e `::before` valem antes do conteúdo (`h2::before` usa o
        // que a seção em volta incrementou).
        if let Some(s) = style.filter(|_| shown && shadow.is_none()) {
            self.counter_ops(s, self.doc.parent(n));
            if let Some(b) = s.pseudo.as_ref().and_then(|p| p.before.as_ref()) {
                self.generate(n, s, b, before_pos);
            }
        }
        if shadow.is_none() && shown || shadow.is_none() && style.is_none() {
            for c in &children {
                self.walk(*c);
            }
        }
        if let Some(frag) = shadow {
            let light_raw: Vec<NodeId> = self.out.children(n).collect();
            for &lc in &light_raw {
                self.out.detach(lc);
            }
            let mut light: Vec<Option<NodeId>> = light_raw.into_iter().map(Some).collect();
            let sch: Vec<NodeId> = self.out.children(frag).collect();
            for sc in sch {
                self.out.detach(sc);
                self.out.append(n, sc);
            }
            self.expand_shadow(n, &mut light);
        }
        if let Some(s) = style.filter(|_| shown) {
            if shadow.is_some() {
                self.counter_ops(s, self.doc.parent(n));
                if let Some(b) = s.pseudo.as_ref().and_then(|p| p.before.as_ref()) {
                    let first = self.out.first_child(n);
                    self.generate(n, s, b, first);
                }
            }
            if let Some(a) = s.pseudo.as_ref().and_then(|p| p.after.as_ref()) {
                self.generate(n, s, a, None);
            }
        }
        // Fim do escopo dos contadores criados pelos filhos de `n`.
        while self.counters.last().is_some_and(|c| c.scope == Some(n)) {
            self.counters.pop();
        }
    }

    fn expand_shadow(&mut self, cur: NodeId, light: &mut [Option<NodeId>]) {
        let kids: Vec<NodeId> = self.out.children(cur).collect();
        for c in kids {
            if self.out.is_tag(c, "slot") {
                let name = self
                    .out
                    .element(c)
                    .and_then(|e| e.attr("name"))
                    .unwrap_or("")
                    .to_string();
                let mut matched = Vec::new();
                for slot in light.iter_mut() {
                    let Some(ln) = *slot else { continue };
                    let target = self
                        .out
                        .element(ln)
                        .and_then(|e| e.attr("slot"))
                        .unwrap_or("");
                    if target == name {
                        matched.push(ln);
                        *slot = None;
                    }
                }
                if !matched.is_empty() {
                    for ln in matched {
                        self.out.insert_before(cur, ln, Some(c));
                        self.walk(ln);
                    }
                    self.out.detach(c);
                } else {
                    let fb: Vec<NodeId> = self.out.children(c).collect();
                    for f in fb {
                        self.out.detach(f);
                        self.out.insert_before(cur, f, Some(c));
                        self.expand_shadow(f, light);
                        if self.out.element(f).is_some() {
                            self.walk_shadow_node(f);
                        }
                    }
                    self.out.detach(c);
                }
            } else if self.out.element(c).is_some() {
                self.expand_shadow(c, light);
                self.walk_shadow_node(c);
            }
        }
    }

    fn walk_shadow_node(&mut self, n: NodeId) {
        if self.doc.shadow_root(n).is_some() {
            self.walk(n);
            return;
        }
        if let Some(s) = self.st.get(n) {
            if s.display != Display::None {
                if let Some(b) = s.pseudo.as_ref().and_then(|p| p.before.as_ref()) {
                    let first = self.out.first_child(n);
                    self.generate(n, s, b, first);
                }
                if let Some(a) = s.pseudo.as_ref().and_then(|p| p.after.as_ref()) {
                    self.generate(n, s, a, None);
                }
            }
        }
    }

    /// `counter-reset`, `counter-set` e `counter-increment` de um elemento
    /// cujo pai é `parent` (o escopo de um `reset` vai até o fim do pai).
    fn counter_ops(&mut self, s: &ComputedStyle, parent: Option<NodeId>) {
        let Some(e) = s.ext.as_deref() else {
            return;
        };
        for (name, v) in &e.counter_reset {
            self.counters.push(Counter {
                name: name.clone(),
                value: *v,
                scope: parent,
            });
        }
        for (name, v) in &e.counter_set {
            *self.counter(name, parent) = *v;
        }
        for (name, v) in &e.counter_increment {
            *self.counter(name, parent) += *v;
        }
    }

    /// Valor do contador `name` mais interno (criado em `scope` se não há).
    fn counter(&mut self, name: &str, scope: Option<NodeId>) -> &mut i32 {
        let i = match self.counters.iter().rposition(|c| &*c.name == name) {
            Some(i) => i,
            None => {
                self.counters.push(Counter {
                    name: name.into(),
                    value: 0,
                    scope,
                });
                self.counters.len() - 1
            }
        };
        &mut self.counters[i].value
    }

    fn quote(&self, open: bool, depth: usize, host: &ComputedStyle) -> String {
        let pairs: Vec<(String, String)> = match host.inh().quotes.as_deref() {
            Some(p) => p
                .iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect(),
            None => vec![("“".into(), "”".into()), ("‘".into(), "’".into())],
        };
        if pairs.is_empty() {
            return String::new();
        }
        let (o, c) = &pairs[depth.min(pairs.len() - 1)];
        if open {
            o.clone()
        } else {
            c.clone()
        }
    }

    /// Cria o elemento de um pseudo-elemento de `host` antes de `before`.
    fn generate(
        &mut self,
        host: NodeId,
        host_style: &ComputedStyle,
        ps: &ComputedStyle,
        before: Option<NodeId>,
    ) {
        self.counter_ops(ps, Some(host));
        let mut text = String::new();
        // Imagens, com o texto que veio antes de cada uma.
        let mut images: Vec<(String, Box<str>)> = Vec::new();
        for item in ps.ext().content.as_deref().unwrap_or(&[]) {
            match item {
                ContentItem::Text(t) => text.push_str(t),
                ContentItem::Attr(a) => {
                    if let Some(v) = self.doc.element(host).and_then(|e| e.attr(a)) {
                        text.push_str(v);
                    }
                }
                ContentItem::Counter(name, style) => {
                    let v = self
                        .counters
                        .iter()
                        .rev()
                        .find(|c| *c.name == **name)
                        .map_or(0, |c| c.value);
                    text.push_str(&format_counter(v, *style));
                }
                ContentItem::Counters(name, sep, style) => {
                    let all: Vec<String> = self
                        .counters
                        .iter()
                        .filter(|c| *c.name == **name)
                        .map(|c| format_counter(c.value, *style))
                        .collect();
                    text.push_str(&if all.is_empty() {
                        format_counter(0, *style)
                    } else {
                        all.join(sep)
                    });
                }
                ContentItem::OpenQuote => {
                    text.push_str(&self.quote(true, self.quote_depth, ps));
                    self.quote_depth += 1;
                }
                ContentItem::CloseQuote => {
                    self.quote_depth = self.quote_depth.saturating_sub(1);
                    text.push_str(&self.quote(false, self.quote_depth, ps));
                }
                ContentItem::NoOpenQuote => self.quote_depth += 1,
                ContentItem::NoCloseQuote => self.quote_depth = self.quote_depth.saturating_sub(1),
                ContentItem::Url(u) => images.push((std::mem::take(&mut text), u.clone())),
            }
        }
        let el = self.out.create_element(PSEUDO_TAG);
        self.out.insert_before(host, el, before);
        let mut style = ps.clone();
        style.pseudo = None;
        // Marcas do motor: o texto gerado segue a cor do dono.
        if host_style.paint_tag & TAG_TEXT != 0 && style.color == host_style.color {
            style.paint_tag = TAG_TEXT;
            style.tag_node = host_style.tag_node;
        }
        self.styles.put(el, style);
        let put_text = |g: &mut Self, text: &str| {
            if !text.is_empty() {
                g.out.append_text(el, text);
                if let Some(t) = g.out.last_child(el) {
                    g.styles.share(t, el);
                }
            }
        };
        for (text, url) in images {
            put_text(self, &text);
            let img = self.out.create_element("img");
            self.out.set_attr(img, "src", &url);
            self.out.append(el, img);
            let mut s = ComputedStyle::inherit_from(ps);
            // Sem `border-style`, a largura inicial (`medium`) não conta.
            s.border_width = [0.0; 4];
            self.styles.put(img, s);
        }
        put_text(self, &text);
    }
}
