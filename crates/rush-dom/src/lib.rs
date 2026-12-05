//! DOM em arena.
//!
//! Todos os nós vivem num único `Vec<Node>` e se referenciam por `NodeId(u32)`.
//! Isso evita uma alocação por nó, contagem de referência e ciclos, mantém a
//! árvore contígua na memória (bom para cache) e torna o documento `Send`.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub u32);

impl NodeId {
    pub const ROOT: NodeId = NodeId(0);

    #[inline]
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attr {
    pub name: Box<str>,
    pub value: Box<str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ElementData {
    /// Nome da tag, sempre em minúsculas.
    pub tag: Box<str>,
    pub attrs: Vec<Attr>,
}

impl ElementData {
    pub fn new(tag: &str) -> Self {
        Self {
            tag: tag.into(),
            attrs: Vec::new(),
        }
    }

    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|a| &*a.name == name)
            .map(|a| &*a.value)
    }

    pub fn id(&self) -> Option<&str> {
        self.attr("id")
    }

    pub fn classes(&self) -> impl Iterator<Item = &str> {
        self.attr("class").unwrap_or("").split_ascii_whitespace()
    }

    pub fn has_class(&self, class: &str) -> bool {
        self.classes().any(|c| c == class)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NodeData {
    Document,
    Doctype(Box<str>),
    Element(ElementData),
    Text(String),
    Comment(Box<str>),
}

#[derive(Clone, Debug)]
pub struct Node {
    pub data: NodeData,
    pub parent: Option<NodeId>,
    pub first_child: Option<NodeId>,
    pub last_child: Option<NodeId>,
    pub prev_sibling: Option<NodeId>,
    pub next_sibling: Option<NodeId>,
}

#[derive(Clone, Debug)]
pub struct Document {
    nodes: Vec<Node>,
    /// Documento sem `<!DOCTYPE html>`: páginas antigas esperam o "modo de
    /// compatibilidade" (quirks), que muda alguns padrões de CSS.
    pub quirks: bool,
}

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

impl Document {
    pub fn new() -> Self {
        let root = Node {
            data: NodeData::Document,
            parent: None,
            first_child: None,
            last_child: None,
            prev_sibling: None,
            next_sibling: None,
        };
        Self {
            nodes: vec![root],
            quirks: false,
        }
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.len() <= 1
    }

    #[inline]
    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id.index()]
    }

    #[inline]
    pub fn data(&self, id: NodeId) -> &NodeData {
        &self.nodes[id.index()].data
    }

    pub fn element(&self, id: NodeId) -> Option<&ElementData> {
        match &self.nodes[id.index()].data {
            NodeData::Element(e) => Some(e),
            _ => None,
        }
    }

    pub fn element_mut(&mut self, id: NodeId) -> Option<&mut ElementData> {
        match &mut self.nodes[id.index()].data {
            NodeData::Element(e) => Some(e),
            _ => None,
        }
    }

    pub fn tag(&self, id: NodeId) -> Option<&str> {
        self.element(id).map(|e| &*e.tag)
    }

    pub fn is_tag(&self, id: NodeId, tag: &str) -> bool {
        self.tag(id) == Some(tag)
    }

    pub fn create(&mut self, data: NodeData) -> NodeId {
        let id = NodeId(u32::try_from(self.nodes.len()).expect("documento grande demais"));
        self.nodes.push(Node {
            data,
            parent: None,
            first_child: None,
            last_child: None,
            prev_sibling: None,
            next_sibling: None,
        });
        id
    }

    pub fn create_element(&mut self, tag: &str) -> NodeId {
        self.create(NodeData::Element(ElementData::new(tag)))
    }

    /// Anexa `child` (ainda sem pai) como último filho de `parent`.
    pub fn append(&mut self, parent: NodeId, child: NodeId) {
        debug_assert!(self.nodes[child.index()].parent.is_none());
        let last = self.nodes[parent.index()].last_child;
        {
            let c = &mut self.nodes[child.index()];
            c.parent = Some(parent);
            c.prev_sibling = last;
            c.next_sibling = None;
        }
        match last {
            Some(l) => self.nodes[l.index()].next_sibling = Some(child),
            None => self.nodes[parent.index()].first_child = Some(child),
        }
        self.nodes[parent.index()].last_child = Some(child);
    }

    /// Anexa texto, fundindo com um nó de texto anterior adjacente.
    pub fn append_text(&mut self, parent: NodeId, text: &str) {
        if text.is_empty() {
            return;
        }
        if let Some(last) = self.nodes[parent.index()].last_child {
            if let NodeData::Text(t) = &mut self.nodes[last.index()].data {
                t.push_str(text);
                return;
            }
        }
        let id = self.create(NodeData::Text(text.to_owned()));
        self.append(parent, id);
    }

    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.nodes[id.index()].parent
    }

    pub fn children(&self, id: NodeId) -> Children<'_> {
        Children {
            doc: self,
            next: self.nodes[id.index()].first_child,
        }
    }

    pub fn element_children(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        self.children(id)
            .filter(move |&c| self.element(c).is_some())
    }

    pub fn prev_element_sibling(&self, id: NodeId) -> Option<NodeId> {
        let mut cur = self.nodes[id.index()].prev_sibling;
        while let Some(c) = cur {
            if self.element(c).is_some() {
                return Some(c);
            }
            cur = self.nodes[c.index()].prev_sibling;
        }
        None
    }

    pub fn next_element_sibling(&self, id: NodeId) -> Option<NodeId> {
        let mut cur = self.nodes[id.index()].next_sibling;
        while let Some(c) = cur {
            if self.element(c).is_some() {
                return Some(c);
            }
            cur = self.nodes[c.index()].next_sibling;
        }
        None
    }

    /// Percorre os descendentes de `root` em pré-ordem (sem incluir `root`).
    pub fn descendants(&self, root: NodeId) -> Descendants<'_> {
        Descendants {
            doc: self,
            root,
            next: self.nodes[root.index()].first_child,
        }
    }

    pub fn text_content(&self, id: NodeId) -> String {
        let mut out = String::new();
        if let NodeData::Text(t) = self.data(id) {
            out.push_str(t);
        }
        for d in self.descendants(id) {
            if let NodeData::Text(t) = self.data(d) {
                out.push_str(t);
            }
        }
        out
    }

    pub fn find_element(&self, tag: &str) -> Option<NodeId> {
        self.descendants(NodeId::ROOT)
            .find(|&n| self.is_tag(n, tag))
    }

    pub fn document_element(&self) -> Option<NodeId> {
        self.element_children(NodeId::ROOT).next()
    }

    pub fn body(&self) -> Option<NodeId> {
        let html = self.document_element()?;
        self.element_children(html)
            .find(|&c| self.is_tag(c, "body"))
    }

    pub fn title(&self) -> Option<String> {
        let t = self.find_element("title")?;
        let s = self.text_content(t);
        let s = s.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
        (!s.is_empty()).then_some(s)
    }
}

pub struct Children<'a> {
    doc: &'a Document,
    next: Option<NodeId>,
}

impl Iterator for Children<'_> {
    type Item = NodeId;

    fn next(&mut self) -> Option<NodeId> {
        let cur = self.next?;
        self.next = self.doc.node(cur).next_sibling;
        Some(cur)
    }
}

pub struct Descendants<'a> {
    doc: &'a Document,
    root: NodeId,
    next: Option<NodeId>,
}

impl Iterator for Descendants<'_> {
    type Item = NodeId;

    fn next(&mut self) -> Option<NodeId> {
        let cur = self.next?;
        let n = self.doc.node(cur);
        self.next = if let Some(c) = n.first_child {
            Some(c)
        } else {
            let mut walk = cur;
            loop {
                if walk == self.root {
                    break None;
                }
                let w = self.doc.node(walk);
                if let Some(s) = w.next_sibling {
                    break Some(s);
                }
                match w.parent {
                    Some(p) if p != self.root => walk = p,
                    _ => break None,
                }
            }
        };
        Some(cur)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_and_traverse() {
        let mut d = Document::new();
        let html = d.create_element("html");
        d.append(NodeId::ROOT, html);
        let body = d.create_element("body");
        d.append(html, body);
        d.append_text(body, "olá ");
        d.append_text(body, "mundo");
        let p = d.create_element("p");
        d.append(body, p);
        d.append_text(p, "!");

        assert_eq!(d.body(), Some(body));
        assert_eq!(
            d.children(body).count(),
            2,
            "textos adjacentes são fundidos"
        );
        assert_eq!(d.text_content(html), "olá mundo!");
        assert_eq!(d.descendants(NodeId::ROOT).count(), 5);
        assert_eq!(d.prev_element_sibling(p), None);
    }

    #[test]
    fn classes() {
        let mut e = ElementData::new("div");
        e.attrs.push(Attr {
            name: "class".into(),
            value: " a  b ".into(),
        });
        assert!(e.has_class("a") && e.has_class("b") && !e.has_class("c"));
    }
}
