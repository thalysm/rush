//! Pseudo-elementos gerados (`::before`/`::after`): o layout trabalha sobre
//! nós do DOM, então os pseudo-elementos viram elementos de verdade numa
//! cópia do documento, com o texto de `content` já resolvido (contadores,
//! aspas e `attr()`).

use rush_dom::{Document, NodeData, NodeId};

use crate::ext::{format_counter, ContentItem};
use crate::{part, ComputedStyle, Display, Float, Styles, TAG_TEXT};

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
    /// Algum elemento tem um pseudo-elemento que vira caixa (`::before`,
    /// `::first-letter`...)?
    pub fn has_generated(&self) -> bool {
        self.table.iter().any(|s| {
            s.pseudo.as_ref().is_some_and(|p| {
                p.before.is_some()
                    || p.after.is_some()
                    || p.backdrop.is_some()
                    || p.first_letter.is_some()
            })
        })
    }

    /// Alguém está na camada de cima ([`crate::top_layer`])?
    pub fn has_top_layer(&self) -> bool {
        self.table
            .iter()
            .any(|s| s.ext.as_deref().is_some_and(|e| e.top.is_some()))
    }

    /// Estilo novo para `id` (que pode estar além do fim do mapa).
    fn put(&mut self, id: NodeId, s: ComputedStyle) {
        if self.map.len() <= id.index() {
            self.map.resize(id.index() + 1, u32::MAX);
        }
        self.table.push(std::sync::Arc::new(s));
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

/// Cópia do documento e dos estilos como a tela os vê: os shadow roots no
/// lugar do conteúdo dos hosts, os nós de cada `<slot>` dentro dele e os
/// `::before`/`::after` como elementos ([`PSEUDO_TAG`]) primeiro e último
/// filho do dono. `None` quando nada disso existe (o caso comum: nada é
/// copiado).
pub fn materialize_pseudos(doc: &Document, styles: &Styles) -> Option<(Document, Styles)> {
    let loose = has_loose_cells(doc, styles);
    if !loose && !styles.has_generated() && !doc.has_shadows() {
        return None;
    }
    let mut g = Gen {
        doc,
        st: styles,
        out: doc.sketch(),
        styles: styles.clone(),
        counters: Vec::new(),
        quote_depth: 0,
    };
    if doc.has_shadows() {
        flatten(doc, styles, &mut g.out);
    }
    g.walk(NodeId::ROOT);
    g.cut_letters();
    if loose {
        g.wrap_cells();
    }
    Some((g.out, g.styles))
}

/// Peça de tabela (linha, grupo ou célula).
fn table_part(s: Option<&ComputedStyle>) -> bool {
    s.is_some_and(|s| {
        matches!(
            s.display,
            Display::TableCell | Display::TableRow | Display::TableRowGroup
        ) && !s.is_out_of_flow()
            && s.float == Float::None
    })
}

/// O pai já é uma tabela, uma peça dela, ou dá outra caixa aos filhos.
fn holds_parts(s: &ComputedStyle) -> bool {
    matches!(
        s.display,
        Display::Table | Display::TableRow | Display::TableRowGroup | Display::Contents
    ) || s.display.is_flex()
        || s.display.is_grid()
}

/// Alguma peça de tabela está fora de uma tabela?
fn has_loose_cells(doc: &Document, st: &Styles) -> bool {
    st.table.iter().any(|s| table_part(Some(s)))
        && (0..st.map.len()).map(|i| NodeId(i as u32)).any(|n| {
            table_part(st.get(n))
                && doc
                    .parent(n)
                    .and_then(|p| st.get(p))
                    .is_some_and(|p| !holds_parts(p))
        })
}

/// Monta em `out` (cópia de `doc`) a árvore achatada. Quem vai para onde sai
/// de `doc`, então a ordem dos hosts não importa, nem um `<slot>` repassado
/// a outro componente.
fn flatten(doc: &Document, st: &Styles, out: &mut Document) {
    let mut slots = Vec::new();
    for (&host, &root) in doc.shadows() {
        if !st.get(host).is_some_and(|s| s.display != Display::None) {
            continue;
        }
        for c in doc.children(host) {
            // Um `<slot>` de fora pode já ter levado o nó.
            if out.parent(c) == Some(host) {
                out.detach(c);
            }
        }
        for c in doc.children(root) {
            out.detach(c);
            out.append(host, c);
        }
        for s in doc.descendants(root).filter(|&n| doc.is_tag(n, "slot")) {
            slots.push(s);
            let given = doc.assigned(s);
            if given.is_empty() {
                continue;
            }
            for c in doc.children(s) {
                if out.parent(c) == Some(s) {
                    out.detach(c);
                }
            }
            for n in given {
                out.detach(n);
                out.append(s, n);
            }
        }
    }
    // O `<slot>` não gera caixa (`display: contents`): some da árvore. Com
    // outro `display` (`slot { display: flex }`) ele fica, e oculto leva o
    // conteúdo junto.
    for s in slots {
        match st.get(s).map(|x| x.display) {
            Some(Display::None) => out.detach(s),
            None | Some(Display::Contents) => {
                if let Some(p) = out.parent(s) {
                    let kids: Vec<NodeId> = out.children(s).collect();
                    for k in kids {
                        out.detach(k);
                        out.insert_before(p, k, Some(s));
                    }
                }
                out.detach(s);
            }
            Some(_) => {}
        }
    }
}

/// Tamanho, em bytes, da primeira letra de `t`: com a pontuação em volta e
/// os acentos combinados dela.
fn first_letter_len(t: &str) -> usize {
    use rush_unicode::{general_category as cat, GeneralCategory as G};
    let punct = |c: char| matches!(cat(c), G::Ps | G::Pe | G::Pi | G::Pf | G::Po);
    let lead: usize = t
        .chars()
        .take_while(|&c| punct(c))
        .map(char::len_utf8)
        .sum();
    let mut rest = t[lead..].chars();
    let Some(ch) = rest.next().filter(|c| !c.is_whitespace()) else {
        return 0;
    };
    let tail: usize = rest
        .take_while(|&c| punct(c) || matches!(cat(c), G::Mn | G::Mc | G::Me))
        .map(char::len_utf8)
        .sum();
    lead + ch.len_utf8() + tail
}

impl Gen<'_> {
    /// Separa a primeira letra dos blocos com `::first-letter`.
    fn cut_letters(&mut self) {
        let of = |s: &ComputedStyle| s.pseudo.as_ref().and_then(|p| p.first_letter.clone());
        if !self.st.table.iter().any(|s| of(s).is_some()) {
            return;
        }
        // De dentro para fora: a letra do parágrafo ganha da da seção.
        let nodes: Vec<NodeId> = self.out.descendants(NodeId::ROOT).collect();
        for n in nodes.into_iter().rev() {
            let Some(style) = self.st.get(n).and_then(of) else {
                continue;
            };
            let Some(text) = self.first_text(n) else {
                continue;
            };
            self.cut_letter(text, style);
        }
    }

    /// O nó de texto que abre a primeira linha de `n`.
    fn first_text(&self, n: NodeId) -> Option<NodeId> {
        for c in self.out.children(n) {
            match self.out.data(c) {
                NodeData::Text(t) if t.trim().is_empty() => continue,
                NodeData::Text(_) => {
                    let used = self.styles.excerpts.contains_key(&c);
                    return (!used).then_some(c);
                }
                NodeData::Element(e) => {
                    let Some(s) = self.styles.get(c) else {
                        continue;
                    };
                    if s.display == Display::None || s.is_out_of_flow() || s.float != Float::None {
                        continue;
                    }
                    let opens = matches!(
                        s.display,
                        Display::Block | Display::ListItem | Display::Inline | Display::Contents
                    );
                    if !opens || matches!(&*e.tag, "img" | "br" | "svg" | "input" | "button") {
                        return None;
                    }
                    let mut kids = self.out.children(c);
                    let blank = kids.all(
                        |k| matches!(self.out.data(k), NodeData::Text(t) if t.trim().is_empty()),
                    );
                    if !blank {
                        return self.first_text(c);
                    }
                }
                _ => {}
            }
        }
        None
    }

    fn cut_letter(&mut self, node: NodeId, style: ComputedStyle) {
        let (Some(parent), NodeData::Text(t)) = (self.out.parent(node), self.out.data(node)) else {
            return;
        };
        let start = t.len() - t.trim_start().len();
        let len = first_letter_len(&t[start..]);
        if len == 0 {
            return;
        }
        let letter = t[start..start + len].to_string();
        let rest = t[start + len..].to_string();
        let el = self.out.create_element(PSEUDO_TAG);
        self.out.insert_before(parent, el, Some(node));
        self.styles.put(el, style);
        self.out.append_text(el, &letter);
        let from = self.styles.excerpts.get(&node).copied();
        let (source, base) = from.unwrap_or((node, 0));
        if let Some(l) = self.out.last_child(el) {
            self.styles.share(l, el);
            self.styles
                .excerpts
                .insert(l, (source, base + start as u32));
        }
        self.out.set_text(node, &rest);
        self.styles
            .excerpts
            .insert(node, (source, base + (start + len) as u32));
    }

    /// Peças de tabela soltas ganham uma tabela anônima em volta (CSS 2.1,
    /// 17.2.1): `<span>` e `<p>` com `display: table-cell` num `<div>` ficam
    /// lado a lado.
    fn wrap_cells(&mut self) {
        let nodes: Vec<NodeId> = self.out.descendants(NodeId::ROOT).collect();
        for p in nodes {
            let Some(ps) = self.styles.get(p).filter(|s| !holds_parts(s)) else {
                continue;
            };
            if self.out.element(p).is_none() {
                continue;
            }
            let kids: Vec<NodeId> = self.out.children(p).collect();
            if !kids.iter().any(|&k| self.is_part(k)) {
                continue;
            }
            let mut style = ComputedStyle::inherit_from(ps);
            // Sem `border-style`, a largura inicial (`medium`) não conta.
            style.border_width = [0.0; 4];
            style.display = Display::Table;
            let mut i = 0;
            while i < kids.len() {
                if !self.is_part(kids[i]) {
                    i += 1;
                    continue;
                }
                // Até a última peça do trecho; espaços entre elas não contam.
                let mut end = i + 1;
                for (j, &k) in kids.iter().enumerate().skip(i + 1) {
                    if self.is_part(k) {
                        end = j + 1;
                    } else {
                        let gap = match self.out.data(k) {
                            NodeData::Text(t) => t.trim().is_empty(),
                            NodeData::Element(_) => self
                                .styles
                                .get(k)
                                .is_some_and(|s| s.display == Display::None),
                            _ => true,
                        };
                        if !gap {
                            break;
                        }
                    }
                }
                let table = self.out.create_element(PSEUDO_TAG);
                self.out.insert_before(p, table, Some(kids[i]));
                for &k in &kids[i..end] {
                    self.out.detach(k);
                    self.out.append(table, k);
                }
                self.styles.put(table, style.clone());
                i = end;
            }
        }
    }

    fn is_part(&self, n: NodeId) -> bool {
        self.out.element(n).is_some() && table_part(self.styles.get(n))
    }

    fn walk(&mut self, n: NodeId) {
        let st = self.st;
        let first = self.out.first_child(n);
        let style = self.out.element(n).and_then(|_| st.get(n));
        if first.is_none() && style.is_none() {
            return;
        }
        let shown = style.is_some_and(|s| s.display != Display::None);
        let parent = self.out.parent(n);
        let before_pos = first;
        // Contadores e `::before` valem antes do conteúdo (`h2::before` usa o
        // que a seção em volta incrementou).
        if let Some(s) = style.filter(|_| shown) {
            self.counter_ops(s, parent);
            // Filho do dono: um clique no fundo é um clique no diálogo.
            if let Some(b) = s.pseudo.as_ref().and_then(|p| p.backdrop.as_ref()) {
                let el = self.out.create_element(PSEUDO_TAG);
                self.out.insert_before(n, el, before_pos);
                self.styles.put(el, b.clone());
                self.note(el, n, part::BACKDROP);
            }
            if let Some(b) = s.pseudo.as_ref().and_then(|p| p.before.as_ref()) {
                self.generate(n, s, (part::BEFORE, b), before_pos);
            }
        }
        if shown || style.is_none() {
            // O que é gerado entra antes do primeiro ou depois do último.
            let mut next = first;
            while let Some(c) = next {
                next = self.out.next_sibling(c);
                self.walk(c);
            }
        }
        if let Some(s) = style.filter(|_| shown) {
            if let Some(a) = s.pseudo.as_ref().and_then(|p| p.after.as_ref()) {
                self.generate(n, s, (part::AFTER, a), None);
            }
        }
        // Fim do escopo dos contadores criados pelos filhos de `n`.
        while self.counters.last().is_some_and(|c| c.scope == Some(n)) {
            self.counters.pop();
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

    /// `el` faz as vezes de um pseudo-elemento de `host` que o motor anima.
    fn note(&mut self, el: NodeId, host: NodeId, which: u32) {
        if self.styles.get(el).is_some_and(|s| s.anchor) {
            self.styles.parts.insert(el, part::of(host, which));
        }
    }

    /// Cria o elemento de um pseudo-elemento de `host` antes de `before`.
    fn generate(
        &mut self,
        host: NodeId,
        host_style: &ComputedStyle,
        (which, ps): (u32, &ComputedStyle),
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
        // Marcas do motor: o texto gerado segue a cor do dono, a não ser que
        // o pseudo-elemento tenha as dele.
        if style.paint_tag == 0
            && host_style.paint_tag & TAG_TEXT != 0
            && style.color == host_style.color
        {
            style.paint_tag = TAG_TEXT;
            style.tag_node = host_style.tag_node;
        }
        self.styles.put(el, style);
        self.note(el, host, which);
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
