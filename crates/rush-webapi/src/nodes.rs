//! Partes do DOM que não cabem num nó só: documentos secundários
//! (`DOMParser`, `createHTMLDocument`), coleções vivas, reações de elementos
//! personalizados, slots e o caminho dos eventos entre shadow trees.

use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use rush_dom::{ElementData, NodeData, NodeId, Ns, ShadowInit, Special};
use rush_html::Options;
use rush_js::embed as E;
use rush_js::{Root, Runtime, Value};

use crate::dom::{arg, call_hook, dom_err, js_opt_str, js_str, opt_str, rt_bool, str_arg, R};
use crate::state::{with, State};
use crate::wrap::{node_of, this_node, wrap, wrap_opt};

pub const TAG_LIST: u32 = 10;
pub const TAG_ATTRS: u32 = 11;
pub const TAG_STATIC: u32 = 12;
/// `<form>`: também responde pelos controles (`form.campo`, `form[0]`).
pub const TAG_FORM: u32 = 13;
/// `<select>`: também responde pelas opções (`select[0]`).
pub const TAG_SELECT: u32 = 14;
/// Propriedades nomeadas da janela (`id` e `name` do documento).
pub const TAG_WINDOW_NAMES: u32 = 15;
/// Propriedades nomeadas do documento (`document.formulario`).
pub const TAG_DOC_NAMES: u32 = 16;

/// Um documento que não é o da página.
#[derive(Clone, Debug)]
pub(crate) struct DocInfo {
    pub html: bool,
    pub quirks: bool,
    pub content_type: String,
}

/// Reação de elemento personalizado à espera (ver [`flush_reactions`]).
pub(crate) enum Reaction {
    Connected(NodeId),
    Disconnected(NodeId),
    Upgrade(NodeId),
    /// O `style` de uma regra do CSSOM mudou.
    Rule(NodeId),
    Attr {
        node: NodeId,
        name: String,
        old: Option<String>,
        new: Option<String>,
    },
}

/// Memória de uma coleção viva: `(época em que foi calculada, nós)`.
type CachedList = (u64, Rc<Vec<NodeId>>);

#[derive(Default)]
pub(crate) struct Nodes {
    /// Documentos secundários (o da página é `NodeId::ROOT`).
    pub docs: rush_dom::NodeMap<DocInfo>,
    /// Documento dono das árvores destacadas que não são da página.
    pub owner: rush_dom::NodeMap<NodeId>,

    lists: HashMap<u64, CachedList>,
    /// Objeto JS de cada coleção viva (referência fraca).
    list_objs: HashMap<u64, u32>,
    /// Tamanho de `list_objs` que pede a próxima faxina (ver `keep_list`).
    list_limit: usize,
    params: Vec<String>,
    param_ids: HashMap<String, u32>,
    pub list_proto: Option<Root>,
    pub radio_proto: Option<Root>,
    pub collection_proto: Option<Root>,
    pub controls_proto: Option<Root>,
    pub options_proto: Option<Root>,
    pub attrs_proto: Option<Root>,

    /// Nome dos elementos personalizados definidos → atributos observados.
    pub ce_defs: HashMap<String, Vec<String>>,
    pub ce_queue: VecDeque<Reaction>,

    /// Hosts cujos slots podem ter mudado (conferidos na microtarefa).
    slot_dirty: Vec<NodeId>,
    slot_state: rush_dom::NodeMap<Vec<NodeId>>,

    /// Elementos por `id` no documento (candidatos; ver `element_by_id`).
    pub ids: Option<HashMap<String, Vec<NodeId>>>,
    /// Espaços de atributos que o prefixo não revela (`setAttributeNS`).
    pub attr_ns: rush_dom::fx::FxMap<(NodeId, String), String>,
}

impl Nodes {
    /// O documento da página é outro: o que foi calculado do anterior não
    /// vale (as épocas dos dois podem coincidir).
    pub fn forget_document(&mut self) {
        self.ids = None;
        self.lists.clear();
    }

    /// Esquece um nó que voltou para a lista livre do documento.
    pub fn forget(&mut self, id: NodeId) {
        self.docs.remove(&id);
        self.owner.remove(&id);
        self.slot_state.remove(&id);
        if !self.attr_ns.is_empty() {
            self.attr_ns.retain(|(n, _), _| *n != id);
        }
    }
}

// --------------------------------------------------------- documentos

pub(crate) fn is_document(s: &State, id: NodeId) -> bool {
    id == NodeId::ROOT || s.nodes.docs.contains_key(&id)
}

/// Documento de um nó (`ownerDocument`; o próprio, se `id` é um documento).
pub(crate) fn document_of(s: &State, id: NodeId) -> NodeId {
    if s.nodes.docs.is_empty() {
        return NodeId::ROOT;
    }
    let r = s.doc.owner_root(id);
    if s.nodes.docs.contains_key(&r) {
        return r;
    }
    s.nodes.owner.get(&r).copied().unwrap_or(NodeId::ROOT)
}

pub(crate) fn is_html_doc(s: &State, doc: NodeId) -> bool {
    s.nodes.docs.get(&doc).map_or(true, |d| d.html)
}

/// Documento em `this` (métodos de `Document.prototype`); a página, para
/// objetos que só herdam de `document`.
pub(crate) fn this_doc(rt: &Runtime, this: Value) -> NodeId {
    match node_of(rt, this) {
        Some(n) if with(|s| is_document(s, n)) => n,
        _ => NodeId::ROOT,
    }
}

/// Anota o documento dono de um nó recém-criado.
pub(crate) fn own(s: &mut State, node: NodeId, doc: NodeId) {
    if doc != NodeId::ROOT {
        s.nodes.owner.insert(node, doc);
    }
}

fn options(s: &State, id: NodeId) -> Options {
    Options {
        scripting: document_of(s, id) == NodeId::ROOT,
        declarative_shadow: false,
    }
}

/// Elemento de contexto para analisar HTML dentro de `id` (o host, num
/// shadow root; o `<template>`, no conteúdo dele).
pub(crate) fn context_of(s: &State, id: NodeId) -> ElementData {
    let el = s
        .doc
        .element(id)
        .or_else(|| s.doc.shadow_host(id).and_then(|h| s.doc.element(h)))
        .or_else(|| s.doc.template_of(id).and_then(|t| s.doc.element(t)));
    match el {
        Some(e) => ElementData {
            tag: e.tag.clone(),
            ns: e.ns.clone(),
            source: None,
            typed: None,
            attrs: e
                .attrs
                .iter()
                .filter(|a| &*a.name == "encoding")
                .cloned()
                .collect(),
        },
        None => ElementData::new("body"),
    }
}

/// Analisa HTML no contexto de `ctx` e devolve os nós, destacados. Os
/// `<script>` criados assim nunca executam (como no navegador), salvo com
/// `run_scripts` (`createContextualFragment`).
pub(crate) fn parse_in(html: &str, ctx: NodeId, run_scripts: bool) -> Vec<NodeId> {
    let (el, opts, quirks) = with(|s| {
        let doc = document_of(s, ctx);
        let q = s.nodes.docs.get(&doc).map_or(s.doc.quirks, |d| d.quirks);
        (context_of(s, ctx), options(s, ctx), q)
    });
    // Atalho: só texto (muito comum em `innerHTML`).
    if el.ns == Ns::Html
        && !html.contains(['<', '&', '\r', '\0'])
        && !matches!(
            &*el.tag,
            "table" | "tbody" | "thead" | "tfoot" | "tr" | "colgroup" | "frameset" | "html"
        )
    {
        if html.is_empty() {
            return Vec::new();
        }
        return vec![with(|s| s.doc.create(NodeData::Text(html.to_string())))];
    }
    let frag = rush_html::parse_fragment_in(html, &el, quirks, opts);
    with(|s| {
        let doc = document_of(s, ctx);
        let nodes = s.doc.import_children(&frag, NodeId::ROOT);
        for &n in &nodes {
            own(s, n, doc);
            if s.policy.any() {
                for d in s.doc.owned_nodes(n) {
                    let css = s.doc.element(d).and_then(|e| e.attr("style"));
                    if css.is_some_and(|c| !crate::csp::may_style(s, c)) {
                        s.doc.remove_attr(d, "style");
                    }
                }
            }
            if run_scripts {
                continue;
            }
            for d in s.doc.owned_nodes(n) {
                if s.doc.is_tag(d, "script") {
                    s.started_scripts.insert(d);
                }
            }
        }
        nodes
    })
}

/// `cloneNode`, levando junto o "já iniciado" dos `<script>`.
pub(crate) fn clone_tree(s: &mut State, id: NodeId, deep: bool) -> NodeId {
    let doc = document_of(s, id);
    let info = s.nodes.docs.get(&id).cloned();
    let copy = s.doc.clone_node(id, deep);
    if let Some(info) = info {
        s.nodes.docs.insert(copy, info);
        s.doc.mark_document(copy);
    } else {
        own(s, copy, doc);
    }
    if !s.started_scripts.is_empty() {
        let from = if deep {
            s.doc.owned_nodes(id)
        } else {
            vec![id]
        };
        if from
            .iter()
            .any(|n| s.doc.is_tag(*n, "script") && s.started_scripts.contains(n))
        {
            // Sem os shadow roots não clonáveis as duas listas divergem; os
            // scripts casam pela ordem.
            let started: Vec<bool> = from
                .iter()
                .filter(|n| s.doc.is_tag(**n, "script"))
                .map(|n| s.started_scripts.contains(n))
                .collect();
            let to: Vec<NodeId> = s
                .doc
                .owned_nodes(copy)
                .into_iter()
                .filter(|n| s.doc.is_tag(*n, "script"))
                .collect();
            for (n, st) in to.into_iter().zip(started) {
                if st {
                    s.started_scripts.insert(n);
                }
            }
        }
    }
    copy
}

fn new_document(s: &mut State, info: DocInfo) -> NodeId {
    let d = s.doc.create(NodeData::Document);
    s.doc.mark_document(d);
    s.nodes.docs.insert(d, info);
    d
}

/// `N.parseDocument(texto, tipo)`: um documento novo (`DOMParser`).
fn parse_document(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let src = str_arg(rt, args, 0)?;
    let kind = str_arg(rt, args, 1)?;
    let id = if kind == "text/html" {
        with(|s| {
            let d = new_document(
                s,
                DocInfo {
                    html: true,
                    quirks: false,
                    content_type: kind,
                },
            );
            fill_html(s, d, &src);
            d
        })
    } else {
        let (parsed, err) = rush_html::xml::parse(&src);
        with(|s| {
            let d = new_document(
                s,
                DocInfo {
                    html: false,
                    quirks: false,
                    content_type: kind,
                },
            );
            fill(s, d, &parsed);
            if let Some(e) = err {
                parser_error(s, d, &e);
            }
            d
        })
    };
    Ok(wrap(rt, id))
}

/// Analisa `src` como um documento HTML sem scripts e o põe em `d`.
pub(crate) fn fill_html(s: &mut State, d: NodeId, src: &str) {
    let parsed = rush_html::parse_with(
        src,
        Options {
            scripting: false,
            declarative_shadow: false,
        },
    );
    if let Some(i) = s.nodes.docs.get_mut(&d) {
        i.quirks = parsed.quirks;
    }
    fill(s, d, &parsed);
}

fn fill(s: &mut State, d: NodeId, src: &rush_dom::Document) {
    for n in s.doc.import_children(src, NodeId::ROOT) {
        s.doc.append(d, n);
        for x in s.doc.owned_nodes(n) {
            if s.doc.is_tag(x, "script") {
                s.started_scripts.insert(x);
            }
        }
    }
}

/// Um erro de XML vira um `<parsererror>` na raiz, como no Chrome.
fn parser_error(s: &mut State, d: NodeId, e: &rush_html::xml::XmlError) {
    let found = s.doc.element_children(d).next();
    let root = match found {
        Some(r) => r,
        None => {
            let html = s.doc.create_element("html");
            let body = s.doc.create_element("body");
            s.doc.append(html, body);
            s.doc.append(d, html);
            body
        }
    };
    let pe = s.doc.create_element("parsererror");
    s.doc.set_attr(
        pe,
        "style",
        "display: block; white-space: pre; border: 2px solid #c77; padding: 0 1em 0 1em; margin: 1em; background-color: #fdd; color: black",
    );
    let h3 = s.doc.create_element("h3");
    s.doc
        .append_text(h3, "This page contains the following errors:");
    let div = s.doc.create_element("div");
    s.doc
        .set_attr(div, "style", "font-family:monospace;font-size:12px");
    s.doc.append_text(
        div,
        &format!(
            "error on line {} at column {}: {}\n",
            e.line, e.column, e.message
        ),
    );
    let h3b = s.doc.create_element("h3");
    s.doc.append_text(
        h3b,
        "Below is a rendering of the page up to the first error.",
    );
    for c in [h3, div, h3b] {
        s.doc.append(pe, c);
    }
    let first = s.doc.first_child(root);
    s.doc.insert_before(root, pe, first);
}

/// `N.newDocument(html, tipo)`: documento vazio.
fn new_document_js(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let html = rt_bool(rt, arg(args, 0));
    let content_type = str_arg(rt, args, 1)?;
    let id = with(|s| {
        new_document(
            s,
            DocInfo {
                html,
                quirks: false,
                content_type,
            },
        )
    });
    Ok(wrap(rt, id))
}

/// `N.docInfo(doc)`: `[tipo de conteúdo, é HTML, modo quirks, é da página]`.
fn doc_info(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let d = this_doc(rt, arg(args, 0));
    let (ct, html, q) = with(|s| match s.nodes.docs.get(&d) {
        Some(i) => (i.content_type.clone(), i.html, i.quirks),
        None => ("text/html".to_string(), true, s.doc.quirks),
    });
    let ct = js_str(rt, &ct);
    Ok(rt.new_array(&[
        ct,
        Value::Bool(html),
        Value::Bool(q),
        Value::Bool(d == NodeId::ROOT),
    ]))
}

/// `N.newNode(doc, tipo, texto[, público, sistema])`: seção CDATA (4),
/// instrução de processamento (7) ou doctype (10).
fn new_node(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let doc = this_doc(rt, arg(args, 0));
    let kind = crate::dom::num_arg(rt, args, 1)? as u32;
    let text = str_arg(rt, args, 2)?;
    let (public, system) = if kind == 10 {
        (str_arg(rt, args, 3)?, str_arg(rt, args, 4)?)
    } else {
        Default::default()
    };
    let id = with(|s| {
        let n = match kind {
            4 => {
                let n = s.doc.create(NodeData::Text(text));
                s.doc.set_special(n, Special::CData);
                n
            }
            7 => {
                let n = s.doc.create(NodeData::Comment(text.into()));
                s.doc.set_special(n, Special::Pi);
                n
            }
            _ => s.doc.create(NodeData::Doctype(rush_dom::doctype_data(
                &text, &public, &system,
            ))),
        };
        own(s, n, doc);
        n
    });
    Ok(wrap(rt, id))
}

/// `N.doctypeIds(doctype)`: `[público, sistema]`.
fn doctype_ids(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = this_node(rt, arg(args, 0))?;
    let (p, y) = with(|s| match s.doc.data(id) {
        NodeData::Doctype(d) => {
            let (_, p, y) = rush_dom::doctype_parts(d);
            (p.to_string(), y.to_string())
        }
        _ => Default::default(),
    });
    let (p, y) = (js_str(rt, &p), js_str(rt, &y));
    Ok(rt.new_array(&[p, y]))
}

fn serialize_xml(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let Some(id) = node_of(rt, arg(args, 0)) else {
        return Err(rt.type_error(
            "Failed to execute 'serializeToString' on 'XMLSerializer': parameter 1 is not of type 'Node'.",
        ));
    };
    let t = with(|s| {
        if s.doc.element(id).is_some() || s.doc.parent(id).is_some() {
            return rush_html::xml::serialize(&s.doc, id);
        }
        rush_html::xml::serialize(&s.doc, id)
    });
    Ok(js_str(rt, &t))
}

/// `N.contextual(pai, html)`: os nós de `Range.createContextualFragment`.
fn contextual(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let ctx = this_node(rt, arg(args, 0))?;
    let html = str_arg(rt, args, 1)?;
    let ctx = with(|s| {
        let mut c = ctx;
        if s.doc.element(c).is_none() {
            c = s.doc.parent(c).unwrap_or(c);
        }
        c
    });
    let nodes = parse_in(&html, ctx, true);
    let f = with(|s| {
        let f = s.doc.create(NodeData::Document);
        let doc = document_of(s, ctx);
        own(s, f, doc);
        for n in nodes {
            s.doc.append(f, n);
        }
        f
    });
    Ok(wrap(rt, f))
}

/// `N.nsLookup(nó, prefixo|null)`: URI do prefixo (ou o espaço padrão).
fn ns_lookup(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = this_node(rt, arg(args, 0))?;
    let prefix = opt_str(rt, arg(args, 1))?.unwrap_or_default();
    let uri = with(|s| lookup_ns(s, id, &prefix));
    Ok(js_opt_str(rt, uri.as_deref()))
}

pub(crate) const XLINK: &str = "http://www.w3.org/1999/xlink";
pub(crate) const XMLNS: &str = "http://www.w3.org/2000/xmlns/";
pub(crate) const XML: &str = "http://www.w3.org/XML/1998/namespace";

fn lookup_ns(s: &State, id: NodeId, prefix: &str) -> Option<String> {
    match prefix {
        "xml" => return Some(XML.into()),
        "xmlns" => return Some(XMLNS.into()),
        _ => {}
    }
    let mut cur = Some(id);
    if is_document(s, id) {
        cur = s.doc.element_children(id).next();
    }
    let key = if prefix.is_empty() {
        "xmlns".to_string()
    } else {
        format!("xmlns:{prefix}")
    };
    while let Some(n) = cur {
        if let Some(e) = s.doc.element(n) {
            let own = e.tag.split_once(':').map_or("", |(p, _)| p);
            if own == prefix && e.ns != Ns::None {
                return e.ns.uri().map(str::to_string);
            }
            if let Some(v) = e.attr(&key) {
                return (!v.is_empty()).then(|| v.to_string());
            }
        }
        cur = s.doc.parent(n);
    }
    None
}

/// Espaço de nomes do atributo `name` de `id`.
pub(crate) fn attr_ns(s: &State, id: NodeId, name: &str) -> Option<String> {
    let (p, _) = name.split_once(':').unwrap_or(("", name));
    if !s.nodes.attr_ns.is_empty() {
        if let Some(ns) = s.nodes.attr_ns.get(&(id, name.to_string())) {
            return Some(ns.clone());
        }
    }
    match p {
        "" if name == "xmlns" => Some(XMLNS.into()),
        "" => None,
        "xlink" => Some(XLINK.into()),
        "xml" => Some(XML.into()),
        "xmlns" => Some(XMLNS.into()),
        p => {
            if s.doc.element(id).is_some_and(|e| e.ns == Ns::Html) {
                None
            } else {
                lookup_ns(s, id, p)
            }
        }
    }
}

fn attr_ns_js(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = this_node(rt, arg(args, 0))?;
    let name = str_arg(rt, args, 1)?;
    let ns = with(|s| attr_ns(s, id, &name));
    Ok(js_opt_str(rt, ns.as_deref()))
}

// ---------------------------------------------------- coleções vivas

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum List {
    ChildNodes,
    Children,
    Tag,
    TagNs,
    Class,
    Name,
    Forms,
    Images,
    Links,
    Scripts,
    Embeds,
    Anchors,
    Controls,
    Options,
    SelectedOptions,
    TableRows,
    TableBodies,
    SectionRows,
    Cells,
    DataOptions,
    Areas,
    Labels,
}

const LISTS: &[List] = &[
    List::ChildNodes,
    List::Children,
    List::Tag,
    List::TagNs,
    List::Class,
    List::Name,
    List::Forms,
    List::Images,
    List::Links,
    List::Scripts,
    List::Embeds,
    List::Anchors,
    List::Controls,
    List::Options,
    List::SelectedOptions,
    List::TableRows,
    List::TableBodies,
    List::SectionRows,
    List::Cells,
    List::DataOptions,
    List::Areas,
    List::Labels,
];

impl List {
    /// O resultado só depende da árvore (não de atributos).
    fn structural(self) -> bool {
        !matches!(
            self,
            List::Class
                | List::Name
                | List::Links
                | List::Anchors
                | List::Controls
                | List::SelectedOptions
                | List::Labels
        )
    }

    fn is_node_list(self) -> bool {
        matches!(self, List::ChildNodes | List::Name | List::Labels)
    }
}

fn list_parts(id: u64) -> (NodeId, List, u32) {
    (
        NodeId(id as u32),
        LISTS[(id >> 32) as usize & 63],
        (id >> 38) as u32,
    )
}

fn html_tag(s: &State, n: NodeId) -> Option<&str> {
    s.doc
        .element(n)
        .filter(|e| e.ns == Ns::Html)
        .map(|e| &*e.tag)
}

fn compute(s: &State, root: NodeId, kind: List, param: &str) -> Vec<NodeId> {
    let d = &s.doc;
    let by_tag = |t: &str| -> Vec<NodeId> {
        d.descendants(root)
            .filter(|&n| html_tag(s, n) == Some(t))
            .collect()
    };
    let kids = |t: &[&str], of: NodeId| -> Vec<NodeId> {
        d.element_children(of)
            .filter(|&n| html_tag(s, n).is_some_and(|x| t.contains(&x)))
            .collect()
    };
    match kind {
        List::ChildNodes => d.children(root).collect(),
        List::Children => d.element_children(root).collect(),
        List::Tag => {
            if param == "*" {
                return d
                    .descendants(root)
                    .filter(|&n| d.element(n).is_some())
                    .collect();
            }
            let html_doc = is_html_doc(s, document_of(s, root));
            let lower = param.to_ascii_lowercase();
            d.descendants(root)
                .filter(|&n| {
                    d.element(n).is_some_and(|e| {
                        if html_doc && e.ns == Ns::Html {
                            *e.tag == *lower
                        } else {
                            e.qualified_name() == param
                        }
                    })
                })
                .collect()
        }
        List::TagNs => {
            let (ns, local) = param.split_once('\0').unwrap_or(("*", param));
            d.descendants(root)
                .filter(|&n| {
                    d.element(n).is_some_and(|e| {
                        (ns == "*" || e.ns.uri().unwrap_or("") == ns)
                            && (local == "*" || e.local_name() == local)
                    })
                })
                .collect()
        }
        List::Class => {
            let want: Vec<&str> = param.split_ascii_whitespace().collect();
            if want.is_empty() {
                return Vec::new();
            }
            d.descendants(root)
                .filter(|&n| {
                    d.element(n)
                        .is_some_and(|e| want.iter().all(|w| e.has_class(w)))
                })
                .collect()
        }
        List::Name => d
            .descendants(root)
            .filter(|&n| {
                d.element(n)
                    .is_some_and(|e| e.ns == Ns::Html && e.attr("name") == Some(param))
            })
            .collect(),
        List::Forms => by_tag("form"),
        List::Images => by_tag("img"),
        List::Scripts => d
            .descendants(root)
            .filter(|&n| d.is_tag(n, "script"))
            .collect(),
        List::Embeds => by_tag("embed"),
        List::Links => d
            .descendants(root)
            .filter(|&n| {
                matches!(html_tag(s, n), Some("a" | "area"))
                    && d.element(n).is_some_and(|e| e.attr("href").is_some())
            })
            .collect(),
        List::Anchors => d
            .descendants(root)
            .filter(|&n| {
                html_tag(s, n) == Some("a")
                    && d.element(n).is_some_and(|e| e.attr("name").is_some())
            })
            .collect(),
        List::Controls => {
            let fieldset = html_tag(s, root) == Some("fieldset");
            // Um controle fora do formulário pode apontar para ele (`form=`).
            let from = if fieldset { root } else { d.root_of(root) };
            d.descendants(from)
                .filter(|&n| {
                    let Some(t) = html_tag(s, n) else {
                        return false;
                    };
                    let listed = match t {
                        "button" | "fieldset" | "object" | "output" | "select" | "textarea" => true,
                        "input" => !d.element(n).is_some_and(|e| {
                            e.attr("type")
                                .is_some_and(|t| t.eq_ignore_ascii_case("image"))
                        }),
                        t => t.contains('-'),
                    };
                    listed
                        && (fieldset || crate::dom::form_of_control(s, n) == Some(root))
                        && (!t.contains('-') || s.nodes.ce_defs.contains_key(t))
                })
                .collect()
        }
        List::Options | List::DataOptions => by_tag("option"),
        List::SelectedOptions => crate::dom::selected_options(s, root),
        List::TableRows => {
            let mut out = Vec::new();
            for sec in kids(&["thead"], root) {
                out.extend(kids(&["tr"], sec));
            }
            for x in kids(&["tbody", "tr"], root) {
                if html_tag(s, x) == Some("tr") {
                    out.push(x);
                } else {
                    out.extend(kids(&["tr"], x));
                }
            }
            for sec in kids(&["tfoot"], root) {
                out.extend(kids(&["tr"], sec));
            }
            out
        }
        List::TableBodies => kids(&["tbody"], root),
        List::SectionRows => kids(&["tr"], root),
        List::Cells => kids(&["td", "th"], root),
        List::Areas => by_tag("area"),
        List::Labels => {
            let my_id = d.element(root).and_then(|e| e.id());
            d.descendants(d.root_of(root))
                .filter(|&n| {
                    html_tag(s, n) == Some("label")
                        && match d.element(n).and_then(|e| e.attr("for")) {
                            Some(f) => my_id == Some(f),
                            None => d.contains(n, root),
                        }
                })
                .collect()
        }
    }
}

fn stamp(s: &State, kind: List) -> u64 {
    if kind.structural() {
        s.doc.tree_epoch()
    } else {
        s.doc.epoch()
    }
}

/// Nós de uma coleção viva (da memória, se a árvore não mudou).
pub(crate) fn list_nodes(s: &mut State, id: u64) -> Rc<Vec<NodeId>> {
    let (root, kind, p) = list_parts(id);
    let now = stamp(s, kind);
    if let Some((e, v)) = s.nodes.lists.get(&id) {
        if *e == now {
            return v.clone();
        }
    }
    let param = s.nodes.params.get(p as usize).cloned().unwrap_or_default();
    let v = Rc::new(compute(s, root, kind, &param));
    if s.nodes.lists.len() >= 4096 {
        s.nodes.lists.clear();
    }
    s.nodes.lists.insert(id, (now, v.clone()));
    v
}

fn list_len(_: &mut Runtime, id: u64) -> u32 {
    with(|s| list_nodes(s, id).len() as u32)
}

fn list_index(rt: &mut Runtime, id: u64, i: u32) -> Option<Value> {
    let n = with(|s| {
        // `while (lista[0]) lista[0].remove()` não recalcula a lista toda.
        let (root, kind, _) = list_parts(id);
        if i == 0 {
            match kind {
                List::ChildNodes => return s.doc.first_child(root),
                List::Children => return s.doc.element_children(root).next(),
                _ => {}
            }
        }
        list_nodes(s, id).get(i as usize).copied()
    })?;
    Some(wrap(rt, n))
}

fn list_named(rt: &mut Runtime, id: u64, name: &str) -> Option<Value> {
    let (_, kind, _) = list_parts(id);
    if kind.is_node_list() || name.is_empty() {
        return None;
    }
    let hits: Vec<NodeId> = with(|s| {
        list_nodes(s, id)
            .iter()
            .copied()
            .filter(|&n| {
                s.doc.element(n).is_some_and(|e| {
                    e.attr("id") == Some(name) || (e.ns == Ns::Html && e.attr("name") == Some(name))
                })
            })
            .collect()
    });
    match hits.len() {
        0 => None,
        1 => Some(wrap(rt, hits[0])),
        // Vários controles com o mesmo nome: `RadioNodeList`.
        _ if kind == List::Controls => {
            let proto = with(|s| s.nodes.radio_proto);
            Some(static_list_as(rt, &hits, proto))
        }
        _ => Some(wrap(rt, hits[0])),
    }
}

fn list_names(_: &mut Runtime, id: u64) -> Vec<String> {
    let (_, kind, _) = list_parts(id);
    if kind.is_node_list() {
        return Vec::new();
    }
    with(|s| {
        let mut out: Vec<String> = Vec::new();
        for &n in list_nodes(s, id).iter() {
            if let Some(e) = s.doc.element(n) {
                for k in ["id", "name"] {
                    if let Some(v) = e.attr(k).filter(|v| !v.is_empty()) {
                        if !out.iter().any(|o| o == v) {
                            out.push(v.to_string());
                        }
                    }
                }
            }
        }
        out
    })
}

/// Marca, na chave de `list_objs`, o `NamedNodeMap` de um elemento.
const ATTRS_KEY: u64 = 1 << 63;

/// Guarda em `list_objs` o objeto de uma coleção. A faxina dos que o JS já
/// largou só volta quando o mapa dobra: numa página com milhares de coleções
/// vivas, varrer tudo a cada uma nova custaria o quadrado delas.
fn keep_list(rt: &mut Runtime, id: u64, v: Value) {
    let i = E::object_index(v).unwrap_or(0);
    let old: Vec<(u64, u32)> = with(|s| {
        let n = &mut s.nodes;
        n.list_objs.insert(id, i);
        if n.list_objs.len() <= n.list_limit.max(4096) {
            return Vec::new();
        }
        n.list_objs.drain().collect()
    });
    if old.is_empty() {
        return;
    }
    let mut alive = HashMap::with_capacity(old.len());
    for (k, o) in old {
        let data = match k & ATTRS_KEY {
            0 => (TAG_LIST, k),
            _ => (TAG_ATTRS, k & !ATTRS_KEY),
        };
        if E::object_from_index(rt, o).is_some_and(|v| rt.host_data(v) == Some(data)) {
            alive.insert(k, o);
        }
    }
    with(|s| {
        s.nodes.list_limit = alive.len() * 2;
        s.nodes.list_objs = alive;
    });
}

/// Objeto JS da coleção viva (o mesmo enquanto o JS guardar o anterior).
fn list_id(s: &mut State, root: NodeId, kind: List, param: &str) -> u64 {
    let p = match s.nodes.param_ids.get(param) {
        Some(p) => *p,
        None => {
            let p = s.nodes.params.len() as u32;
            s.nodes.params.push(param.to_string());
            s.nodes.param_ids.insert(param.to_string(), p);
            p
        }
    };
    root.0 as u64 | (kind as u64) << 32 | (p as u64) << 38
}

/// Lista por trás das propriedades de um `<form>` ou `<select>`.
fn controls_of(id: u64) -> u64 {
    with(|s| list_id(s, NodeId(id as u32), List::Controls, ""))
}

fn options_of(id: u64) -> u64 {
    with(|s| list_id(s, NodeId(id as u32), List::Options, ""))
}

/// `window[i]`: a janela do quadro de número `i`, na ordem do documento.
fn window_frame(rt: &mut Runtime, i: usize) -> Option<Value> {
    let n = with(|s| {
        let doc = &s.doc;
        doc.descendants(NodeId::ROOT)
            .filter(|n| doc.is_tag(*n, "iframe"))
            .nth(i)
    })?;
    let v = wrap(rt, n);
    rt.get(v, "contentWindow").ok().filter(|w| w.is_object())
}

/// Elemento de nome `name` visível na janela (HTML § 7.2.2.3) ou no
/// documento (§ 3.1.7).
fn named_item(rt: &mut Runtime, name: &str, window: bool) -> Option<Value> {
    if name.is_empty() {
        return None;
    }
    let (n, frame) = with(|s| {
        let hit = |s: &mut State, key: &str, tags: &[&str]| {
            element_by_id(s, key)
                .filter(|&n| tags.is_empty() || html_tag(s, n).is_some_and(|t| tags.contains(&t)))
        };
        let key = format!("{NAME_KEY}{name}");
        // Pelo `name`, um `<iframe>` é a janela dele; pelo `id`, o elemento.
        if let Some(n) = hit(s, &key, &[]) {
            return Some((n, html_tag(s, n) == Some("iframe")));
        }
        let n = if window {
            hit(s, name, &[])
        } else {
            hit(s, name, &["object", "img", "embed"])
        };
        n.map(|n| (n, false))
    })?;
    let v = wrap(rt, n);
    if frame {
        return rt.get(v, "contentWindow").ok().filter(|w| w.is_object());
    }
    Some(v)
}

pub(crate) fn live_list(rt: &mut Runtime, root: NodeId, kind: List, param: &str) -> Value {
    let id = with(|s| list_id(s, root, kind, param));
    if let Some(i) = with(|s| s.nodes.list_objs.get(&id).copied()) {
        if let Some(v) = E::object_from_index(rt, i) {
            if rt.host_data(v) == Some((TAG_LIST, id)) {
                return rt.temp_root(v);
            }
        }
    }
    let proto = with(|s| {
        let n = &s.nodes;
        let p = match kind {
            k if k.is_node_list() => n.list_proto,
            List::Controls => n.controls_proto,
            List::Options => n.options_proto,
            _ => n.collection_proto,
        };
        p.map(|r| rt.rooted(r))
    })
    .unwrap_or(Value::Null);
    let target = E::new_object_with_proto(rt, proto);
    // A coleção segura o nó de que saiu.
    let owner = wrap(rt, root);
    E::define_value(rt, target, "__root", owner, false);
    let v = rt.new_exotic_object(TAG_LIST, id, target);
    keep_list(rt, id, v);
    v
}

/// `N.liveList(nó, tipo)`: coleções sem parâmetro pedidas pelo prelúdio.
fn live_list_js(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = this_node(rt, arg(args, 0))?;
    let kind = crate::dom::num_arg(rt, args, 1)? as usize;
    let Some(k) = LISTS.get(kind).copied() else {
        return Ok(Value::Undefined);
    };
    Ok(live_list(rt, id, k, ""))
}

fn attrs_len(_: &mut Runtime, id: u64) -> u32 {
    with(|s| {
        s.doc
            .element(NodeId(id as u32))
            .map_or(0, |e| e.attrs.len() as u32)
    })
}

fn attr_object(rt: &mut Runtime, node: NodeId, name: &str) -> Value {
    let el = wrap(rt, node);
    let n = js_str(rt, name);
    call_hook(rt, "attrNode", &[el, n])
}

/// Nome de um atributo como o DOM o mostra.
pub(crate) fn attr_out<'a>(e: &ElementData, name: &'a str) -> &'a str {
    if e.ns == Ns::Svg {
        rush_dom::svg_attr_case(name)
    } else {
        name
    }
}

/// Nome de atributo na forma guardada no elemento.
pub(crate) fn attr_in(e: &ElementData, html_doc: bool, name: &str) -> String {
    match e.ns {
        Ns::Html if html_doc => name.to_ascii_lowercase(),
        Ns::Svg => {
            let low = name.to_ascii_lowercase();
            if rush_dom::svg_attr_case(&low) == name {
                low
            } else {
                name.to_string()
            }
        }
        _ => name.to_string(),
    }
}

fn attrs_index(rt: &mut Runtime, id: u64, i: u32) -> Option<Value> {
    let node = NodeId(id as u32);
    let name = with(|s| {
        let e = s.doc.element(node)?;
        e.attrs
            .get(i as usize)
            .map(|a| attr_out(e, &a.name).to_string())
    })?;
    Some(attr_object(rt, node, &name))
}

fn attrs_named(rt: &mut Runtime, id: u64, name: &str) -> Option<Value> {
    let node = NodeId(id as u32);
    let has = with(|s| {
        let e = s.doc.element(node)?;
        let k = attr_in(e, true, name);
        e.attr(&k).map(|_| attr_out(e, &k).to_string())
    })?;
    Some(attr_object(rt, node, &has))
}

fn attrs_names(_: &mut Runtime, id: u64) -> Vec<String> {
    with(|s| {
        s.doc
            .element(NodeId(id as u32))
            .map(|e| {
                e.attrs
                    .iter()
                    .map(|a| attr_out(e, &a.name).to_string())
                    .collect()
            })
            .unwrap_or_default()
    })
}

/// `Element.attributes`.
pub(crate) fn get_attributes(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let key = ATTRS_KEY | id.0 as u64;
    if let Some(i) = with(|s| s.nodes.list_objs.get(&key).copied()) {
        if let Some(v) = E::object_from_index(rt, i) {
            if rt.host_data(v) == Some((TAG_ATTRS, id.0 as u64)) {
                return Ok(rt.temp_root(v));
            }
        }
    }
    let proto = with(|s| s.nodes.attrs_proto.map(|r| rt.rooted(r))).unwrap_or(Value::Null);
    let target = E::new_object_with_proto(rt, proto);
    E::define_value(rt, target, "__root", this, false);
    let v = rt.new_exotic_object(TAG_ATTRS, id.0 as u64, target);
    keep_list(rt, key, v);
    Ok(v)
}

/// `length` de coleções e de `NamedNodeMap`.
fn list_length(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    match rt.host_data(this) {
        Some((TAG_LIST, id)) => Ok(Value::Number(list_len(rt, id) as f64)),
        Some((TAG_ATTRS, id)) => Ok(Value::Number(attrs_len(rt, id) as f64)),
        Some((TAG_STATIC, id)) => Ok(Value::Number(id as f64)),
        _ => Err(rt.type_error("Illegal invocation")),
    }
}

/// Lista parada (`querySelectorAll`, `MutationRecord.addedNodes`).
pub(crate) fn static_list(rt: &mut Runtime, ids: &[NodeId]) -> Value {
    let proto = with(|s| s.nodes.list_proto);
    static_list_as(rt, ids, proto)
}

fn static_list_as(rt: &mut Runtime, ids: &[NodeId], proto: Option<Root>) -> Value {
    let vals: Vec<Value> = ids.iter().map(|&n| wrap(rt, n)).collect();
    let arr = rt.new_array(&vals);
    // `--lista.length` não encurta a lista.
    E::lock_length(rt, arr);
    if let Some(p) = proto.map(|r| rt.rooted(r)) {
        E::set_prototype(rt, arr, p);
    }
    rt.new_exotic_object(TAG_STATIC, vals.len() as u64, arr)
}

// ---------------------------------------- elementos personalizados

/// Elemento de um componente definido (candidato a reações).
fn is_custom(s: &State, id: NodeId) -> bool {
    s.doc.element(id).is_some_and(|e| {
        e.ns == Ns::Html
            && (s.nodes.ce_defs.contains_key(&*e.tag)
                || e.attr("is")
                    .is_some_and(|v| s.nodes.ce_defs.contains_key(v)))
    })
}

/// Anota a reação de cada componente de `node` (com os shadow trees dele).
pub(crate) fn react_tree(s: &mut State, node: NodeId, make: fn(NodeId) -> Reaction) {
    if s.nodes.ce_defs.is_empty() {
        return;
    }
    let mut stack = vec![node];
    let mut found = Vec::new();
    while let Some(top) = stack.pop() {
        for n in std::iter::once(top).chain(s.doc.descendants(top)) {
            if is_custom(s, n) {
                found.push(n);
            }
            if s.doc.has_shadows() {
                stack.extend(s.doc.shadow_root(n));
            }
        }
    }
    s.nodes.ce_queue.extend(found.into_iter().map(make));
}

pub(crate) fn react_attr(
    s: &mut State,
    id: NodeId,
    name: &str,
    old: Option<String>,
    new: Option<String>,
) {
    if s.nodes.ce_defs.is_empty() {
        return;
    }
    let Some(e) = s.doc.element(id) else { return };
    let def = s
        .nodes
        .ce_defs
        .get(&*e.tag)
        .or_else(|| e.attr("is").and_then(|i| s.nodes.ce_defs.get(i)));
    if def.is_some_and(|o| o.iter().any(|x| x == name)) {
        s.nodes.ce_queue.push_back(Reaction::Attr {
            node: id,
            name: name.to_string(),
            old,
            new,
        });
    }
}

/// Roda as reações anotadas (`connectedCallback`...). Cada operação do DOM
/// chamada pelo JS termina com isto, antes de voltar para o script.
pub(crate) fn flush_reactions(rt: &mut Runtime) {
    // As anotadas por um callback rodam no fim da operação que as criou.
    let batch = with(|s| std::mem::take(&mut s.nodes.ce_queue));
    for r in batch {
        let (kind, node, extra) = match r {
            Reaction::Connected(n) => (1.0, n, None),
            Reaction::Disconnected(n) => (2.0, n, None),
            Reaction::Upgrade(n) => (3.0, n, None),
            Reaction::Rule(n) => (5.0, n, None),
            Reaction::Attr {
                node,
                name,
                old,
                new,
            } => (4.0, node, Some((name, old, new))),
        };
        let el = wrap(rt, node);
        let mut args = vec![Value::Number(kind), el];
        if let Some((name, old, new)) = extra {
            args.push(js_str(rt, &name));
            args.push(js_opt_str(rt, old.as_deref()));
            args.push(js_opt_str(rt, new.as_deref()));
        }
        call_hook(rt, "ce", &args);
    }
}

/// `N.ceDefine(nome, observados)`: devolve os elementos do documento a
/// promover, na ordem da árvore.
fn ce_define(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let name = str_arg(rt, args, 0)?;
    let mut observed = Vec::new();
    for v in E::array_values(rt, arg(args, 1)) {
        observed.push(crate::dom::to_str(rt, v)?);
    }
    let found = with(|s| {
        s.nodes.ce_defs.insert(name.clone(), observed);
        s.doc.define(&name);
        let mut out = Vec::new();
        shadow_walk(s, NodeId::ROOT, &mut |n| {
            if s.doc.element(n).is_some_and(|e| {
                e.ns == Ns::Html && (*e.tag == *name || e.attr("is") == Some(name.as_str()))
            }) {
                out.push(n);
            }
        });
        out
    });
    let vals: Vec<Value> = found.iter().map(|&n| wrap(rt, n)).collect();
    Ok(rt.new_array(&vals))
}

/// `N.ceFind(raiz)`: componentes definidos dentro de `raiz` (inclusive).
fn ce_find(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let root = this_node(rt, arg(args, 0))?;
    let found = with(|s| {
        let mut out = Vec::new();
        shadow_walk(s, root, &mut |n| {
            if is_custom(s, n) {
                out.push(n);
            }
        });
        out
    });
    let vals: Vec<Value> = found.iter().map(|&n| wrap(rt, n)).collect();
    Ok(rt.new_array(&vals))
}

/// Pré-ordem que entra no shadow tree de cada host antes dos filhos.
fn shadow_walk(s: &State, n: NodeId, f: &mut dyn FnMut(NodeId)) {
    let mut stack = vec![n];
    while let Some(n) = stack.pop() {
        f(n);
        let at = stack.len();
        stack.extend(s.doc.children(n));
        stack[at..].reverse();
        if let Some(r) = s.doc.shadow_root(n) {
            stack.push(r);
        }
    }
}

// -------------------------------------------------- shadow DOM e slots

/// `N.attachShadow(host, fechado, delega, clonável, serializável)`.
fn attach_shadow(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let host = this_node(rt, arg(args, 0))?;
    let init = ShadowInit {
        closed: rt_bool(rt, arg(args, 1)),
        delegates_focus: rt_bool(rt, arg(args, 2)),
        clonable: rt_bool(rt, arg(args, 3)),
        serializable: rt_bool(rt, arg(args, 4)),
        declarative: false,
    };
    let r = with(|s| {
        let ok = s
            .doc
            .element(host)
            .is_some_and(|e| e.ns == Ns::Html && rush_html::can_host_shadow(&e.tag));
        if !ok {
            return Err("This element does not support attachShadow");
        }
        if let Some(root) = s.doc.shadow_root(host) {
            let old = s.doc.shadow_init(host);
            if !old.declarative || old.closed != init.closed {
                return Err(
                    "Shadow root cannot be created on a host which already hosts a shadow tree.",
                );
            }
            // O do parser (`shadowrootmode`) é reaproveitado, vazio.
            s.doc.take_children(root);
            s.doc.set_shadow_init(host, init);
            return Ok(root);
        }
        let root = s.doc.create(NodeData::Document);
        s.doc.set_shadow_root(host, root);
        s.doc.set_shadow_init(host, init);
        s.record_mutation(crate::state::DomMutation::Subtree(host));
        Ok(root)
    });
    match r {
        Ok(root) => Ok(wrap(rt, root)),
        Err(m) => Err(dom_err(
            rt,
            "NotSupportedError",
            &format!("Failed to execute 'attachShadow' on 'Element': {m}"),
        )),
    }
}

/// `Element.shadowRoot` (`null` se fechado).
pub(crate) fn get_shadow_root(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let r = with(|s| {
        s.doc
            .shadow_root(id)
            .filter(|_| !s.doc.shadow_init(id).closed)
    });
    Ok(wrap_opt(rt, r))
}

/// `N.closedShadow(el)`: o shadow root, mesmo fechado (`ElementInternals`).
fn closed_shadow(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = this_node(rt, arg(args, 0))?;
    let r = with(|s| s.doc.shadow_root(id));
    Ok(wrap_opt(rt, r))
}

/// `N.shadowInfo(raiz)`: `[host, fechado, delega, clonável, serializável]`.
fn shadow_info(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = this_node(rt, arg(args, 0))?;
    let Some((h, i)) = with(|s| {
        let h = s.doc.shadow_host(id)?;
        Some((h, s.doc.shadow_init(h)))
    }) else {
        return Err(rt.type_error("Illegal invocation"));
    };
    let h = wrap(rt, h);
    Ok(rt.new_array(&[
        h,
        Value::Bool(i.closed),
        Value::Bool(i.delegates_focus),
        Value::Bool(i.clonable),
        Value::Bool(i.serializable),
    ]))
}

fn slot_name(s: &State, id: NodeId) -> &str {
    s.doc.element(id).and_then(|e| e.attr("name")).unwrap_or("")
}

/// Slot em que o filho `id` de um host cai.
pub(crate) fn assigned_slot(s: &State, id: NodeId) -> Option<NodeId> {
    if !s.doc.has_shadows() {
        return None;
    }
    let root = s.doc.shadow_root(s.doc.parent(id)?)?;
    let name = match s.doc.data(id) {
        NodeData::Element(e) => e.attr("slot").unwrap_or(""),
        NodeData::Text(_) => "",
        _ => return None,
    };
    s.doc
        .descendants(root)
        .find(|&n| s.doc.is_tag(n, "slot") && slot_name(s, n) == name)
}

fn assigned_nodes(s: &State, slot: NodeId) -> Vec<NodeId> {
    let root = s.doc.root_of(slot);
    let Some(host) = s.doc.shadow_host(root) else {
        return Vec::new();
    };
    let name = slot_name(s, slot);
    // Só o primeiro slot de cada nome recebe filhos.
    let first = s
        .doc
        .descendants(root)
        .find(|&n| s.doc.is_tag(n, "slot") && slot_name(s, n) == name);
    if first != Some(slot) {
        return Vec::new();
    }
    s.doc
        .children(host)
        .filter(|&c| match s.doc.data(c) {
            NodeData::Element(e) => e.attr("slot").unwrap_or("") == name,
            NodeData::Text(_) => name.is_empty(),
            _ => false,
        })
        .collect()
}

fn flattened(s: &State, slot: NodeId, out: &mut Vec<NodeId>, depth: u32) {
    if s.doc.shadow_host(s.doc.root_of(slot)).is_none() {
        return;
    }
    let mut list = assigned_nodes(s, slot);
    if list.is_empty() {
        list = s
            .doc
            .children(slot)
            .filter(|&c| s.doc.element(c).is_some() || matches!(s.doc.data(c), NodeData::Text(_)))
            .collect();
    }
    for n in list {
        let nested =
            s.doc.is_tag(n, "slot") && s.doc.shadow_host(s.doc.root_of(n)).is_some() && depth < 64;
        if nested {
            flattened(s, n, out, depth + 1);
        } else {
            out.push(n);
        }
    }
}

/// `N.assignedNodes(slot, achatado)`.
fn assigned_nodes_js(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let slot = this_node(rt, arg(args, 0))?;
    let flat = rt_bool(rt, arg(args, 1));
    let v = with(|s| {
        if flat {
            let mut out = Vec::new();
            flattened(s, slot, &mut out, 0);
            out
        } else {
            assigned_nodes(s, slot)
        }
    });
    let vals: Vec<Value> = v.iter().map(|&n| wrap(rt, n)).collect();
    Ok(rt.new_array(&vals))
}

/// `assignedSlot` (só de shadow roots abertos).
pub(crate) fn get_assigned_slot(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let r = with(|s| {
        let slot = assigned_slot(s, id)?;
        let host = s.doc.parent(id)?;
        (!s.doc.shadow_init(host).closed).then_some(slot)
    });
    Ok(wrap_opt(rt, r))
}

/// `node` entrou ou saiu de `parent`: os slots do host podem mudar.
pub(crate) fn note_slots(s: &mut State, parent: NodeId, node: Option<NodeId>) {
    if !s.doc.has_shadows() {
        return;
    }
    let host = if s.doc.shadow_root(parent).is_some() {
        Some(parent)
    } else {
        s.doc.shadow_host(s.doc.root_of(parent)).filter(|_| {
            node.map_or(true, |n| {
                std::iter::once(n)
                    .chain(s.doc.descendants(n))
                    .any(|x| s.doc.is_tag(x, "slot"))
            })
        })
    };
    if let Some(h) = host {
        if !s.nodes.slot_dirty.contains(&h) {
            s.nodes.slot_dirty.push(h);
        }
        if !s.mutation_notify_pending {
            s.mutation_notify_pending = true;
            s.mutation_queue_needed = true;
        }
    }
}

/// Dispara `slotchange` nos slots cuja lista mudou desde a última vez.
pub(crate) fn signal_slots(rt: &mut Runtime) {
    let changed: Vec<NodeId> = with(|s| {
        let mut changed = Vec::new();
        for host in std::mem::take(&mut s.nodes.slot_dirty) {
            let Some(root) = s.doc.shadow_root(host) else {
                continue;
            };
            let slots: Vec<NodeId> = s
                .doc
                .descendants(root)
                .filter(|&n| s.doc.is_tag(n, "slot"))
                .collect();
            for slot in slots {
                let now = assigned_nodes(s, slot);
                let old = s.nodes.slot_state.get(&slot);
                if old.map_or(!now.is_empty(), |o| *o != now) {
                    s.nodes.slot_state.insert(slot, now);
                    changed.push(slot);
                }
            }
        }
        changed
    });
    for slot in changed {
        crate::dom::fire(rt, crate::state::Target::Node(slot), "slotchange", true);
    }
}

// ------------------------------------------------ caminho dos eventos

/// `a` visto de `b`: sobe para o host enquanto `a` estiver num shadow tree
/// que não contém `b`.
fn retarget(s: &State, a: NodeId, b: NodeId) -> NodeId {
    let mut a = a;
    loop {
        let root = s.doc.root_of(a);
        let Some(host) = s.doc.shadow_host(root) else {
            return a;
        };
        // `root` é ancestral (atravessando shadows) de `b`?
        let mut r = s.doc.root_of(b);
        loop {
            if r == root {
                return a;
            }
            match s.doc.shadow_host(r) {
                Some(h) => r = s.doc.root_of(h),
                None => break,
            }
        }
        a = host;
    }
}

/// `N.eventPath(alvo, composto, relacionado)`: `[caminho, alvos,
/// relacionados]`; os dois últimos são `null` sem shadow DOM no caminho.
fn event_path(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let target = this_node(rt, arg(args, 0))?;
    let composed = rt_bool(rt, arg(args, 1));
    let related = node_of(rt, arg(args, 2));
    let (path, targets, rel) = with(|s| {
        let mut path = vec![target];
        let mut cur = target;
        let shadows = s.doc.has_shadows();
        if !shadows {
            while let Some(p) = s.doc.parent(cur) {
                path.push(p);
                cur = p;
            }
            return (path, None, None);
        }
        let own_root = s.doc.root_of(target);
        loop {
            let next = assigned_slot(s, cur)
                .or_else(|| s.doc.parent(cur))
                .or_else(|| {
                    s.doc
                        .shadow_host(cur)
                        .filter(|_| composed || cur != own_root)
                });
            match next {
                Some(n) => {
                    path.push(n);
                    cur = n;
                }
                None => break,
            }
        }
        let crosses = path.iter().any(|&n| s.doc.shadow_host(n).is_some())
            || related.is_some_and(|r| s.doc.in_shadow_tree(r));
        if !crosses {
            return (path, None, None);
        }
        let targets: Vec<NodeId> = path.iter().map(|&n| retarget(s, target, n)).collect();
        let rel = related.map(|r| path.iter().map(|&n| retarget(s, r, n)).collect::<Vec<_>>());
        // O evento não sai do shadow tree em que alvo e relacionado viram o
        // mesmo host (`mouseover` entre filhos do mesmo componente).
        if let Some(rel) = &rel {
            if let Some(i) = (0..path.len()).find(|&i| targets[i] == rel[i] && target != rel[0]) {
                if i > 0 {
                    return (
                        path[..i].to_vec(),
                        Some(targets[..i].to_vec()),
                        Some(rel[..i].to_vec()),
                    );
                }
            }
        }
        (path, Some(targets), rel)
    });
    let mut arr = |v: Option<Vec<NodeId>>| match v {
        Some(v) => {
            let vals: Vec<Value> = v.iter().map(|&n| wrap(rt, n)).collect();
            rt.new_array(&vals)
        }
        None => Value::Null,
    };
    let p = arr(Some(path));
    let t = arr(targets);
    let r = arr(rel);
    Ok(rt.new_array(&[p, t, r]))
}

/// `N.retarget(a, b)`.
fn retarget_js(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let a = this_node(rt, arg(args, 0))?;
    let b = this_node(rt, arg(args, 1))?;
    let r = with(|s| retarget(s, a, b));
    Ok(wrap(rt, r))
}

/// `N.focusedIn(raiz)`: `activeElement` do documento ou de um shadow root.
fn focused_in(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let root = this_node(rt, arg(args, 0))?;
    let r = with(|s| {
        let f = s.focused.filter(|&f| s.doc.is_connected(f))?;
        let t = retarget(s, f, root);
        (s.doc.root_of(t) == root).then_some(t)
    });
    Ok(wrap_opt(rt, r))
}

// ------------------------------------------------- índice de `id`

/// Atualiza o índice de `id` com uma subárvore que entrou ou saiu.
pub(crate) fn index_ids(s: &mut State, node: NodeId, add: bool) {
    // Num shadow tree os `id` são dele, não do documento.
    if s.nodes.ids.is_none() || s.doc.root_of(node) != NodeId::ROOT {
        return;
    }
    let Some(mut map) = s.nodes.ids.take() else {
        return;
    };
    for n in std::iter::once(node).chain(s.doc.descendants(node)) {
        if let Some(v) = s.doc.element(n).and_then(|e| e.id()) {
            index_id(&mut map, v, n, add);
        }
        if let Some(v) = global_name(s, n) {
            index_id(&mut map, &v, n, add);
        }
    }
    s.nodes.ids = Some(map);
}

/// No índice de `id`, os `name` que viram propriedade da janela e do
/// documento levam este prefixo.
const NAME_KEY: char = '\u{1}';

fn global_name(s: &State, n: NodeId) -> Option<String> {
    let e = s.doc.element(n)?;
    if e.ns != Ns::Html || !matches!(&*e.tag, "form" | "img" | "iframe" | "embed" | "object") {
        return None;
    }
    e.attr("name")
        .filter(|v| !v.is_empty())
        .map(|v| format!("{NAME_KEY}{v}"))
}

/// O `name` de um elemento mudou.
pub(crate) fn index_name_change(s: &mut State, n: NodeId, old: Option<&str>, new: Option<&str>) {
    let named =
        html_tag(s, n).is_some_and(|t| matches!(t, "form" | "img" | "iframe" | "embed" | "object"));
    if named {
        let key = |v: Option<&str>| {
            v.filter(|v| !v.is_empty())
                .map(|v| format!("{NAME_KEY}{v}"))
        };
        index_id_change(s, n, key(old).as_deref(), key(new).as_deref());
    }
}

fn index_id(map: &mut HashMap<String, Vec<NodeId>>, v: &str, n: NodeId, add: bool) {
    if add {
        let l = map.entry(v.to_string()).or_default();
        if !l.contains(&n) {
            l.push(n);
        }
    } else if let Some(l) = map.get_mut(v) {
        l.retain(|x| *x != n);
        if l.is_empty() {
            map.remove(v);
        }
    }
}

/// O atributo `id` de um nó do documento mudou.
pub(crate) fn index_id_change(s: &mut State, n: NodeId, old: Option<&str>, new: Option<&str>) {
    if s.nodes.ids.is_none() || s.doc.root_of(n) != NodeId::ROOT {
        return;
    }
    if let Some(map) = &mut s.nodes.ids {
        if let Some(o) = old {
            index_id(map, o, n, false);
        }
        if let Some(v) = new {
            index_id(map, v, n, true);
        }
    }
}

/// `document.getElementById`: o primeiro na ordem da árvore.
pub(crate) fn element_by_id(s: &mut State, id: &str) -> Option<NodeId> {
    if s.nodes.ids.is_none() {
        let mut map = HashMap::new();
        for n in s.doc.descendants(NodeId::ROOT) {
            if let Some(v) = s.doc.element(n).and_then(|e| e.id()) {
                index_id(&mut map, v, n, true);
            }
            if let Some(v) = global_name(s, n) {
                index_id(&mut map, &v, n, true);
            }
        }
        s.nodes.ids = Some(map);
    }
    let l = s.nodes.ids.as_ref()?.get(id)?;
    if l.len() == 1 {
        return Some(l[0]);
    }
    let set: rush_dom::NodeSet = l.iter().copied().collect();
    s.doc.descendants(NodeId::ROOT).find(|n| set.contains(n))
}

pub(crate) fn install(rt: &mut Runtime, n: Value) {
    for (name, f, len) in [
        ("parseDocument", parse_document as rush_js::NativeFn, 2),
        ("newDocument", new_document_js, 2),
        ("fillDocument", crate::dom::fill_document, 2),
        ("docInfo", doc_info, 1),
        ("newNode", new_node, 5),
        ("doctypeIds", doctype_ids, 1),
        ("serializeXml", serialize_xml, 1),
        ("contextual", contextual, 2),
        ("nsLookup", ns_lookup, 2),
        ("attrNs", attr_ns_js, 2),
        ("liveList", live_list_js, 2),
        ("ceDefine", ce_define, 2),
        ("ceFind", ce_find, 1),
        ("attachShadow", attach_shadow, 5),
        ("closedShadow", closed_shadow, 1),
        ("shadowInfo", shadow_info, 1),
        ("assignedNodes", assigned_nodes_js, 2),
        ("eventPath", event_path, 3),
        ("retarget", retarget_js, 2),
        ("focusedIn", focused_in, 1),
    ] {
        rt.define_function(n, name, f, len);
    }
    let list = E::ExoticOps {
        len: list_len,
        index: list_index,
        named: Some(list_named),
        names: Some(list_names),
    };
    rt.set_exotic_ops(TAG_LIST, list);
    rt.set_exotic_ops(crate::wrap::TAG_CLASSLIST, crate::dom::TOKEN_OPS);
    rt.set_exotic_ops(crate::wrap::TAG_STYLE, crate::dom::STYLE_POSITIONS);
    rt.set_exotic_ops(crate::wrap::TAG_COMPUTED, crate::computed::POSITIONS);
    rt.set_exotic_ops(
        TAG_FORM,
        E::ExoticOps {
            len: |rt, id| list_len(rt, controls_of(id)),
            index: |rt, id, i| list_index(rt, controls_of(id), i),
            named: Some(|rt, id, name| list_named(rt, controls_of(id), name)),
            names: None,
        },
    );
    rt.set_exotic_ops(
        TAG_SELECT,
        E::ExoticOps {
            len: |rt, id| list_len(rt, options_of(id)),
            index: |rt, id, i| list_index(rt, options_of(id), i),
            named: None,
            names: None,
        },
    );
    rt.set_exotic_ops(
        TAG_WINDOW_NAMES,
        E::ExoticOps {
            len: |_, _| 0,
            index: |rt, _, i| window_frame(rt, i as usize),
            named: Some(|rt, _, name| named_item(rt, name, true)),
            names: None,
        },
    );
    rt.set_exotic_ops(
        TAG_DOC_NAMES,
        E::ExoticOps {
            len: |_, _| 0,
            index: |_, _, _| None,
            named: Some(|rt, _, name| named_item(rt, name, false)),
            names: None,
        },
    );
    rt.set_exotic_ops(
        TAG_ATTRS,
        E::ExoticOps {
            len: attrs_len,
            index: attrs_index,
            named: Some(attrs_named),
            names: Some(attrs_names),
        },
    );
}

/// Protótipos das coleções; roda antes do prelúdio.
pub(crate) fn install_protos(rt: &mut Runtime, g: Value, array_proto: Value) {
    let object_proto = {
        let o = rt.new_object();
        E::get_prototype(rt, o)
    };
    let mut made: Vec<(&str, Value)> = Vec::new();
    for (name, parent) in [
        ("NodeList", ""),
        ("RadioNodeList", "NodeList"),
        ("HTMLCollection", ""),
        ("HTMLAllCollection", "HTMLCollection"),
        ("HTMLFormControlsCollection", "HTMLCollection"),
        ("HTMLOptionsCollection", "HTMLCollection"),
        ("NamedNodeMap", ""),
    ] {
        let pp = made
            .iter()
            .find(|(n, _)| *n == parent)
            .map_or(object_proto, |(_, p)| *p);
        let p = E::new_object_with_proto(rt, pp);
        let c = E::new_constructor(rt, name, crate::illegal_ctor, 0, p);
        E::define_value(rt, g, name, c, false);
        made.push((name, p));
        if parent.is_empty() {
            E::define_accessor(rt, p, "length", Some(list_length), None);
            rt.define_function(p, "item", crate::nodelist_item, 1);
            // `forEach`, `values`... são os mesmos genéricos de `Array`.
            let copy: &[&str] = if name == "NodeList" {
                &["forEach", "entries", "keys", "values"]
            } else {
                &[]
            };
            for k in copy {
                if let Ok(f) = rt.get(array_proto, k) {
                    E::define_value(rt, p, k, f, true);
                }
            }
        }
        if name == "HTMLCollection" {
            rt.define_function(p, "namedItem", crate::nodelist_named, 1);
        }
    }
    let root = |rt: &mut Runtime, n: &str| {
        let p = made.iter().find(|(x, _)| *x == n).unwrap().1;
        Some(rt.root(p))
    };
    let (a, b, c, d, e) = (
        root(rt, "NodeList"),
        root(rt, "HTMLCollection"),
        root(rt, "HTMLFormControlsCollection"),
        root(rt, "HTMLOptionsCollection"),
        root(rt, "NamedNodeMap"),
    );
    let radio = root(rt, "RadioNodeList");
    with(|s| {
        s.nodes.radio_proto = radio;
        s.nodes.list_proto = a;
        s.nodes.collection_proto = b;
        s.nodes.controls_proto = c;
        s.nodes.options_proto = d;
        s.nodes.attrs_proto = e;
    });
}
