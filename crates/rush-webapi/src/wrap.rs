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

use rush_dom::{NodeData, NodeId, Ns, Special};
use rush_js::{Runtime, Value};

use crate::state::{with, State};

/// Etiquetas dos objetos do embutidor.
pub const TAG_NODE: u32 = 1;
pub const TAG_STYLE: u32 = 2;
pub const TAG_CLASSLIST: u32 = 3;
pub const TAG_COMPUTED: u32 = 5;

/// Interfaces: (nome, índice da mãe). A mãe sempre vem antes.
pub const IFACES: &[(&str, usize)] = &[
    ("EventTarget", usize::MAX),       // 0
    ("Node", 0),                       // 1
    ("Document", 1),                   // 2
    ("HTMLDocument", 2),               // 3
    ("DocumentFragment", 1),           // 4
    ("CharacterData", 1),              // 5
    ("Text", 5),                       // 6
    ("Comment", 5),                    // 7
    ("DocumentType", 1),               // 8
    ("Element", 1),                    // 9
    ("HTMLElement", 9),                // 10
    ("SVGElement", 9),                 // 11
    ("SVGGraphicsElement", 11),        // 12
    ("SVGSVGElement", 12),             // 13
    ("HTMLUnknownElement", 10),        // 14
    ("HTMLMediaElement", 10),          // 15
    ("ShadowRoot", 4),                 // 16
    ("Window", 0),                     // 17
    ("CDATASection", 6),               // 18
    ("ProcessingInstruction", 5),      // 19
    ("XMLDocument", 2),                // 20
    ("Attr", 1),                       // 21
    ("MathMLElement", 9),              // 22
    ("SVGGeometryElement", 12),        // 23
    ("SVGTextContentElement", 12),     // 24
    ("SVGTextPositioningElement", 24), // 25
    ("SVGGradientElement", 11),        // 26
    ("SVGAnimationElement", 11),       // 27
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
pub const I_UNKNOWN: usize = 14;
pub const I_SHADOW_ROOT: usize = 16;
pub const I_WINDOW: usize = 17;
pub const I_CDATA: usize = 18;
pub const I_PI: usize = 19;
pub const I_XML_DOCUMENT: usize = 20;
pub const I_MATHML: usize = 22;
const I_SVG_GEOMETRY: usize = 23;
const I_SVG_TEXT_CONTENT: usize = 24;
const I_SVG_TEXT_POS: usize = 25;
const I_SVG_GRADIENT: usize = 26;
const I_SVG_ANIMATION: usize = 27;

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
    ("HTMLDirectoryElement", &["dir"]),
    ("HTMLDivElement", &["div"]),
    ("HTMLEmbedElement", &["embed"]),
    ("HTMLFieldSetElement", &["fieldset"]),
    ("HTMLFontElement", &["font"]),
    ("HTMLFormElement", &["form"]),
    ("HTMLFrameElement", &["frame"]),
    ("HTMLFrameSetElement", &["frameset"]),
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
    ("HTMLMarqueeElement", &["marquee"]),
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
    ("HTMLParamElement", &["param"]),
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

/// Interfaces SVG específicas: nome, tag e mãe.
pub const SVG_IFACES: &[(&str, &str, usize)] = &[
    ("SVGAElement", "a", I_SVG_GRAPHICS),
    ("SVGPathElement", "path", I_SVG_GEOMETRY),
    ("SVGGElement", "g", I_SVG_GRAPHICS),
    ("SVGCircleElement", "circle", I_SVG_GEOMETRY),
    ("SVGRectElement", "rect", I_SVG_GEOMETRY),
    ("SVGLineElement", "line", I_SVG_GEOMETRY),
    ("SVGPolylineElement", "polyline", I_SVG_GEOMETRY),
    ("SVGPolygonElement", "polygon", I_SVG_GEOMETRY),
    ("SVGEllipseElement", "ellipse", I_SVG_GEOMETRY),
    ("SVGTextElement", "text", I_SVG_TEXT_POS),
    ("SVGTSpanElement", "tspan", I_SVG_TEXT_POS),
    ("SVGTextPathElement", "textpath", I_SVG_TEXT_CONTENT),
    ("SVGUseElement", "use", I_SVG_GRAPHICS),
    ("SVGImageElement", "image", I_SVG_GRAPHICS),
    ("SVGForeignObjectElement", "foreignobject", I_SVG_GRAPHICS),
    ("SVGDefsElement", "defs", I_SVG_GRAPHICS),
    ("SVGSwitchElement", "switch", I_SVG_GRAPHICS),
    ("SVGSymbolElement", "symbol", I_SVG_GRAPHICS),
    ("SVGLinearGradientElement", "lineargradient", I_SVG_GRADIENT),
    ("SVGRadialGradientElement", "radialgradient", I_SVG_GRADIENT),
    ("SVGStopElement", "stop", I_SVG_ELEMENT),
    ("SVGClipPathElement", "clippath", I_SVG_GRAPHICS),
    ("SVGMaskElement", "mask", I_SVG_ELEMENT),
    ("SVGPatternElement", "pattern", I_SVG_ELEMENT),
    ("SVGMarkerElement", "marker", I_SVG_ELEMENT),
    ("SVGTitleElement", "title", I_SVG_ELEMENT),
    ("SVGDescElement", "desc", I_SVG_ELEMENT),
    ("SVGMetadataElement", "metadata", I_SVG_ELEMENT),
    ("SVGStyleElement", "style", I_SVG_ELEMENT),
    ("SVGScriptElement", "script", I_SVG_ELEMENT),
    ("SVGViewElement", "view", I_SVG_ELEMENT),
    ("SVGFilterElement", "filter", I_SVG_ELEMENT),
    ("SVGAnimateElement", "animate", I_SVG_ANIMATION),
    ("SVGAnimateMotionElement", "animatemotion", I_SVG_ANIMATION),
    (
        "SVGAnimateTransformElement",
        "animatetransform",
        I_SVG_ANIMATION,
    ),
    ("SVGSetElement", "set", I_SVG_ANIMATION),
    ("SVGMPathElement", "mpath", I_SVG_ELEMENT),
    ("SVGFEBlendElement", "feblend", I_SVG_ELEMENT),
    ("SVGFEColorMatrixElement", "fecolormatrix", I_SVG_ELEMENT),
    (
        "SVGFEComponentTransferElement",
        "fecomponenttransfer",
        I_SVG_ELEMENT,
    ),
    ("SVGFECompositeElement", "fecomposite", I_SVG_ELEMENT),
    (
        "SVGFEConvolveMatrixElement",
        "feconvolvematrix",
        I_SVG_ELEMENT,
    ),
    (
        "SVGFEDiffuseLightingElement",
        "fediffuselighting",
        I_SVG_ELEMENT,
    ),
    (
        "SVGFEDisplacementMapElement",
        "fedisplacementmap",
        I_SVG_ELEMENT,
    ),
    ("SVGFEDistantLightElement", "fedistantlight", I_SVG_ELEMENT),
    ("SVGFEDropShadowElement", "fedropshadow", I_SVG_ELEMENT),
    ("SVGFEFloodElement", "feflood", I_SVG_ELEMENT),
    ("SVGFEFuncAElement", "fefunca", I_SVG_ELEMENT),
    ("SVGFEFuncBElement", "fefuncb", I_SVG_ELEMENT),
    ("SVGFEFuncGElement", "fefuncg", I_SVG_ELEMENT),
    ("SVGFEFuncRElement", "fefuncr", I_SVG_ELEMENT),
    ("SVGFEGaussianBlurElement", "fegaussianblur", I_SVG_ELEMENT),
    ("SVGFEImageElement", "feimage", I_SVG_ELEMENT),
    ("SVGFEMergeElement", "femerge", I_SVG_ELEMENT),
    ("SVGFEMergeNodeElement", "femergenode", I_SVG_ELEMENT),
    ("SVGFEMorphologyElement", "femorphology", I_SVG_ELEMENT),
    ("SVGFEOffsetElement", "feoffset", I_SVG_ELEMENT),
    ("SVGFEPointLightElement", "fepointlight", I_SVG_ELEMENT),
    (
        "SVGFESpecularLightingElement",
        "fespecularlighting",
        I_SVG_ELEMENT,
    ),
    ("SVGFESpotLightElement", "fespotlight", I_SVG_ELEMENT),
    ("SVGFETileElement", "fetile", I_SVG_ELEMENT),
    ("SVGFETurbulenceElement", "feturbulence", I_SVG_ELEMENT),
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
        for (name, _, parent) in SVG_IFACES {
            v.push((name, *parent));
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

/// Tags HTML conhecidas cuja interface é a própria `HTMLElement`.
const PLAIN: &[&str] = &[
    "abbr",
    "acronym",
    "address",
    "article",
    "aside",
    "b",
    "basefont",
    "bdi",
    "bdo",
    "big",
    "center",
    "cite",
    "code",
    "dd",
    "dfn",
    "dt",
    "em",
    "figcaption",
    "figure",
    "footer",
    "header",
    "hgroup",
    "i",
    "kbd",
    "main",
    "mark",
    "nav",
    "nobr",
    "noembed",
    "noframes",
    "noscript",
    "plaintext",
    "rb",
    "rp",
    "rt",
    "rtc",
    "ruby",
    "s",
    "samp",
    "search",
    "section",
    "small",
    "strike",
    "strong",
    "sub",
    "summary",
    "sup",
    "tt",
    "u",
    "var",
    "wbr",
];

/// Índice da interface de um nó.
fn iface_of(s: &State, id: NodeId) -> usize {
    let doc = &s.doc;
    match doc.data(id) {
        NodeData::Document => {
            if let Some(i) = s.nodes.docs.get(&id) {
                if i.html {
                    I_HTML_DOCUMENT
                } else {
                    I_XML_DOCUMENT
                }
            } else if id == NodeId::ROOT {
                I_HTML_DOCUMENT
            } else if doc.shadow_host(id).is_some() {
                I_SHADOW_ROOT
            } else {
                I_FRAGMENT
            }
        }
        NodeData::Doctype(_) => I_DOCTYPE,
        NodeData::Text(_) if doc.special(id) == Some(Special::CData) => I_CDATA,
        NodeData::Text(_) => I_TEXT,
        NodeData::Comment(_) if doc.special(id) == Some(Special::Pi) => I_PI,
        NodeData::Comment(_) => I_COMMENT,
        NodeData::Element(e) => {
            let maps = tag_maps();
            match e.ns {
                Ns::Html => match maps.html.get(&*e.tag) {
                    Some(i) => *i,
                    None if e.tag.contains('-') || PLAIN.contains(&&*e.tag) => I_HTML_ELEMENT,
                    None => I_UNKNOWN,
                },
                Ns::Svg if &*e.tag == "svg" => I_SVG_SVG,
                Ns::Svg => maps.svg.get(&*e.tag).copied().unwrap_or(I_SVG_ELEMENT),
                Ns::MathMl => I_MATHML,
                _ => I_ELEMENT,
            }
        }
    }
}

/// Nó de um objeto JS (`None` se não for nó).
#[inline]
pub fn node_of(rt: &Runtime, v: Value) -> Option<NodeId> {
    match rt.host_data(v) {
        Some((TAG_NODE | crate::nodes::TAG_FORM | crate::nodes::TAG_SELECT, id)) => {
            Some(NodeId(id as u32))
        }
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
    let (proto, connected, exotic) = with(|s| {
        let i = iface_of(s, id);
        let exotic = match s.doc.element(id) {
            Some(e) if e.ns == rush_dom::Ns::Html => match &*e.tag {
                "form" => Some(crate::nodes::TAG_FORM),
                "select" => Some(crate::nodes::TAG_SELECT),
                _ => None,
            },
            _ => None,
        };
        (rt.rooted(s.protos[i]), s.doc.is_connected(id), exotic)
    });
    let mut obj = rt.new_host_object(TAG_NODE, id.0 as u64, Some(proto));
    if let Some(tag) = exotic {
        obj = rt.new_exotic_object(tag, id.0 as u64, obj);
    }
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

/// `NodeList` parada com os objetos dos nós.
pub fn node_list(rt: &mut Runtime, ids: &[NodeId]) -> Value {
    crate::nodes::static_list(rt, ids)
}
