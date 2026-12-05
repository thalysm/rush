//! Objetos JS dos nós (wrappers) e a tabela de interfaces.
//!
//! Cada nó ganha no máximo um objeto JS (`host object` com etiqueta
//! [`TAG_NODE`] e o `NodeId` como identificador), criado na primeira vez que
//! o JS o vê e guardado numa tabela indexada pelo `NodeId`: assim `a === a`
//! vale sempre e propriedades extras que o React grava nos nós
//! (`__reactFiber$...`) sobrevivem. O protótipo vem da interface do nó
//! (`HTMLDivElement` → `HTMLElement` → `Element` → `Node` → `EventTarget`).

use std::collections::HashMap;
use std::sync::OnceLock;

use rush_dom::{Document, NodeData, NodeId};
use rush_js::{Runtime, Value};

use crate::state::with;

/// Etiquetas dos objetos do embutidor.
pub const TAG_NODE: u32 = 1;
pub const TAG_STYLE: u32 = 2;
pub const TAG_CLASSLIST: u32 = 3;
pub const TAG_COMPUTED: u32 = 5;

/// Interfaces: (nome, índice da mãe). A mãe sempre vem antes.
pub const IFACES: &[(&str, usize)] = &[
    ("EventTarget", usize::MAX), // 0
    ("Node", 0),                 // 1
    ("Document", 1),             // 2
    ("HTMLDocument", 2),         // 3
    ("DocumentFragment", 1),     // 4
    ("CharacterData", 1),        // 5
    ("Text", 5),                 // 6
    ("Comment", 5),              // 7
    ("DocumentType", 1),         // 8
    ("Element", 1),              // 9
    ("HTMLElement", 9),          // 10
    ("SVGElement", 9),           // 11
    ("SVGGraphicsElement", 11),  // 12
    ("SVGSVGElement", 12),       // 13
    ("HTMLUnknownElement", 10),  // 14
    ("HTMLMediaElement", 10),    // 15
    ("ShadowRoot", 4),           // 16
    ("Window", 0),               // 17
    ("CDATASection", 6),         // 18
    ("ProcessingInstruction", 5),
];

pub const I_EVENT_TARGET: usize = 0;
pub const I_NODE: usize = 1;
pub const I_DOCUMENT: usize = 2;
pub const I_HTML_DOCUMENT: usize = 3;
pub const I_FRAGMENT: usize = 4;
pub const I_CHARACTER_DATA: usize = 5;
pub const I_TEXT: usize = 6;
pub const I_COMMENT: usize = 7;
pub const I_DOCTYPE: usize = 8;
pub const I_ELEMENT: usize = 9;
pub const I_HTML_ELEMENT: usize = 10;
pub const I_SVG_ELEMENT: usize = 11;
pub const I_SVG_GRAPHICS: usize = 12;
pub const I_SVG_SVG: usize = 13;
pub const I_MEDIA: usize = 15;
pub const I_WINDOW: usize = 17;

/// Interfaces HTML específicas e as tags de cada uma (mãe: `HTMLElement`,
/// exceto áudio e vídeo, filhas de `HTMLMediaElement`).
pub const HTML_IFACES: &[(&str, &[&str])] = &[
    ("HTMLAnchorElement", &["a"]),
    ("HTMLAreaElement", &["area"]),
    ("HTMLAudioElement", &["audio"]),
    ("HTMLBRElement", &["br"]),
    ("HTMLBaseElement", &["base"]),
    ("HTMLBodyElement", &["body"]),
    ("HTMLButtonElement", &["button"]),
    ("HTMLCanvasElement", &["canvas"]),
    ("HTMLDListElement", &["dl"]),
    ("HTMLDataElement", &["data"]),
    ("HTMLDataListElement", &["datalist"]),
    ("HTMLDetailsElement", &["details"]),
    ("HTMLDialogElement", &["dialog"]),
    ("HTMLDivElement", &["div"]),
    ("HTMLEmbedElement", &["embed"]),
    ("HTMLFieldSetElement", &["fieldset"]),
    ("HTMLFormElement", &["form"]),
    ("HTMLHRElement", &["hr"]),
    ("HTMLHeadElement", &["head"]),
    ("HTMLHeadingElement", &["h1", "h2", "h3", "h4", "h5", "h6"]),
    ("HTMLHtmlElement", &["html"]),
    ("HTMLIFrameElement", &["iframe"]),
    ("HTMLImageElement", &["img"]),
    ("HTMLInputElement", &["input"]),
    ("HTMLLIElement", &["li"]),
    ("HTMLLabelElement", &["label"]),
    ("HTMLLegendElement", &["legend"]),
    ("HTMLLinkElement", &["link"]),
    ("HTMLMapElement", &["map"]),
    ("HTMLMenuElement", &["menu"]),
    ("HTMLMetaElement", &["meta"]),
    ("HTMLMeterElement", &["meter"]),
    ("HTMLModElement", &["ins", "del"]),
    ("HTMLOListElement", &["ol"]),
    ("HTMLObjectElement", &["object"]),
    ("HTMLOptGroupElement", &["optgroup"]),
    ("HTMLOptionElement", &["option"]),
    ("HTMLOutputElement", &["output"]),
    ("HTMLParagraphElement", &["p"]),
    ("HTMLPictureElement", &["picture"]),
    ("HTMLPreElement", &["pre", "listing", "xmp"]),
    ("HTMLProgressElement", &["progress"]),
    ("HTMLQuoteElement", &["q", "blockquote"]),
    ("HTMLScriptElement", &["script"]),
    ("HTMLSelectElement", &["select"]),
    ("HTMLSlotElement", &["slot"]),
    ("HTMLSourceElement", &["source"]),
    ("HTMLSpanElement", &["span"]),
    ("HTMLStyleElement", &["style"]),
    ("HTMLTableCaptionElement", &["caption"]),
    ("HTMLTableCellElement", &["td", "th"]),
    ("HTMLTableColElement", &["col", "colgroup"]),
    ("HTMLTableElement", &["table"]),
    ("HTMLTableRowElement", &["tr"]),
    ("HTMLTableSectionElement", &["thead", "tbody", "tfoot"]),
    ("HTMLTemplateElement", &["template"]),
    ("HTMLTextAreaElement", &["textarea"]),
    ("HTMLTimeElement", &["time"]),
    ("HTMLTitleElement", &["title"]),
    ("HTMLTrackElement", &["track"]),
    ("HTMLUListElement", &["ul"]),
    ("HTMLVideoElement", &["video"]),
];

/// Interfaces SVG específicas (mãe: `SVGGraphicsElement`, exceto as de
/// definição, filhas de `SVGElement`).
pub const SVG_IFACES: &[(&str, &str, bool)] = &[
    ("SVGPathElement", "path", true),
    ("SVGGElement", "g", true),
    ("SVGCircleElement", "circle", true),
    ("SVGRectElement", "rect", true),
    ("SVGLineElement", "line", true),
    ("SVGPolylineElement", "polyline", true),
    ("SVGPolygonElement", "polygon", true),
    ("SVGEllipseElement", "ellipse", true),
    ("SVGTextElement", "text", true),
    ("SVGTSpanElement", "tspan", true),
    ("SVGUseElement", "use", true),
    ("SVGImageElement", "image", true),
    ("SVGForeignObjectElement", "foreignobject", true),
    ("SVGDefsElement", "defs", true),
    ("SVGSymbolElement", "symbol", false),
    ("SVGLinearGradientElement", "lineargradient", false),
    ("SVGRadialGradientElement", "radialgradient", false),
    ("SVGStopElement", "stop", false),
    ("SVGClipPathElement", "clippath", false),
    ("SVGMaskElement", "mask", false),
    ("SVGPatternElement", "pattern", false),
    ("SVGTitleElement", "title", false),
    ("SVGFilterElement", "filter", false),
];

/// Lista completa de interfaces: base + HTML + SVG, com a mãe de cada uma.
pub fn all_ifaces() -> &'static [(&'static str, usize)] {
    static ALL: OnceLock<Vec<(&'static str, usize)>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut v: Vec<(&'static str, usize)> = IFACES.to_vec();
        for (name, _) in HTML_IFACES {
            let parent = if *name == "HTMLAudioElement" || *name == "HTMLVideoElement" {
                I_MEDIA
            } else {
                I_HTML_ELEMENT
            };
            v.push((name, parent));
        }
        for (name, _, graphics) in SVG_IFACES {
            v.push((
                name,
                if *graphics {
                    I_SVG_GRAPHICS
                } else {
                    I_SVG_ELEMENT
                },
            ));
        }
        v
    })
}

struct TagMaps {
    html: HashMap<&'static str, usize>,
    svg: HashMap<&'static str, usize>,
}

fn tag_maps() -> &'static TagMaps {
    static MAPS: OnceLock<TagMaps> = OnceLock::new();
    MAPS.get_or_init(|| {
        let base = IFACES.len();
        let mut html = HashMap::new();
        for (i, (_, tags)) in HTML_IFACES.iter().enumerate() {
            for t in *tags {
                html.insert(*t, base + i);
            }
        }
        let base = base + HTML_IFACES.len();
        let mut svg = HashMap::new();
        for (i, (_, tag, _)) in SVG_IFACES.iter().enumerate() {
            svg.insert(*tag, base + i);
        }
        TagMaps { html, svg }
    })
}

/// O elemento está no espaço de nomes SVG (é `<svg>` ou está dentro de um,
/// fora de `<foreignObject>`).
pub fn is_svg(doc: &Document, id: NodeId) -> bool {
    let mut cur = Some(id);
    while let Some(c) = cur {
        match doc.tag(c) {
            Some("svg") => return true,
            Some("foreignobject") if c != id => return false,
            None => return false,
            _ => {}
        }
        cur = doc.parent(c);
    }
    false
}

/// Índice da interface de um nó.
pub fn iface_of(doc: &Document, id: NodeId) -> usize {
    match doc.data(id) {
        NodeData::Document => {
            if id == NodeId::ROOT {
                I_HTML_DOCUMENT
            } else {
                I_FRAGMENT
            }
        }
        NodeData::Doctype(_) => I_DOCTYPE,
        NodeData::Text(_) => I_TEXT,
        NodeData::Comment(_) => I_COMMENT,
        NodeData::Element(e) => {
            let maps = tag_maps();
            // Tags só de SVG valem mesmo antes de entrar num `<svg>` (o
            // React cria os filhos com `createElementNS` e só depois anexa).
            let svg_only = maps.svg.contains_key(&*e.tag) && &*e.tag != "title";
            if svg_only || is_svg(doc, id) {
                if &*e.tag == "svg" {
                    return I_SVG_SVG;
                }
                return maps.svg.get(&*e.tag).copied().unwrap_or(I_SVG_GRAPHICS);
            }
            maps.html.get(&*e.tag).copied().unwrap_or(I_HTML_ELEMENT)
        }
    }
}

/// Nó de um objeto JS (`None` se não for nó).
#[inline]
pub fn node_of(rt: &Runtime, v: Value) -> Option<NodeId> {
    match rt.host_data(v) {
        Some((TAG_NODE, id)) => Some(NodeId(id as u32)),
        _ => None,
    }
}

/// Nó de `this` ou TypeError.
pub fn this_node(rt: &mut Runtime, this: Value) -> Result<NodeId, Value> {
    node_of(rt, this).ok_or_else(|| rt.type_error("Illegal invocation"))
}

/// Objeto JS do nó (cria e guarda na primeira vez).
pub fn wrap(rt: &mut Runtime, id: NodeId) -> Value {
    if let Some(v) = with(|s| s.wrapper(rt, id)) {
        return v;
    }
    let (proto, connected) = with(|s| {
        let i = iface_of(&s.doc, id);
        (rt.rooted(s.protos[i]), s.doc.is_connected(id))
    });
    let obj = rt.new_host_object(TAG_NODE, id.0 as u64, Some(proto));
    let root = rt.root(obj);
    with(|s| {
        if s.wrappers.len() <= id.index() {
            s.wrappers.resize(s.doc.len().max(id.index() + 1), None);
        }
        s.wrappers[id.index()] = Some(root);
        if !connected {
            s.detached_wrapped += 1;
        }
    });
    obj
}

/// `wrap`, ou `null` para `None`.
pub fn wrap_opt(rt: &mut Runtime, id: Option<NodeId>) -> Value {
    match id {
        Some(n) => wrap(rt, n),
        None => Value::Null,
    }
}

/// Array JS (com protótipo de `NodeList`) com os objetos dos nós.
pub fn node_list(rt: &mut Runtime, ids: &[NodeId]) -> Value {
    let vals: Vec<Value> = ids.iter().map(|&n| wrap(rt, n)).collect();
    let arr = rt.new_array(&vals);
    if let Some(p) = with(|s| s.nodelist_proto.map(|r| rt.rooted(r))) {
        rush_js::embed::set_prototype(rt, arr, p);
    }
    arr
}
