//! Quadros vivos (`<iframe>` em outro processo) do lado da página.
//!
//! A página só sabe do elemento: diz ao navegador que endereço ele quer
//! ([`FrameOut::Open`]), recebe o `load`, e conversa com as janelas dos
//! outros quadros por `postMessage`. As janelas e o que uma origem pode ver
//! da outra estão em `frames.js`. Iframes vazios, `about:blank` e `srcdoc`
//! continuam aqui dentro (mesma origem, ver `prelude.js`), menos o `srcdoc`
//! com `sandbox` sem `allow-same-origin`, que é de outra origem, e o que tem
//! script para rodar: aqui dentro ele só teria o DOM.

use rush_csp::Referrer;
use rush_dom::{Document, NodeId};
use rush_engine::Page;
use rush_ipc::frames::{
    Allowed, FocusMove, FrameContext, FrameInfo, FrameMessage, FrameOut, FrameRef, FrameSource,
    PostBody, MAX_ATTR, MAX_NAME, ROOT_FRAME,
};
use rush_js::{Runtime, Value};

use crate::dom::{self, arg, js_str, num_arg, rt_bool, str_arg, R};
use crate::state::{with, NavRequest, State, Target, Task};
use crate::wrap::{node_of, wrap};
use crate::WebRuntime;

/// Quanto além da janela um quadro `loading=lazy` já carrega (px CSS).
const LAZY_MARGIN: f32 = 1250.0;

/// O que a página sabe de si como quadro.
#[derive(Clone, Debug)]
pub struct FrameSelf {
    pub ctx: FrameContext,
    pub tree: Vec<FrameInfo>,
}

impl FrameSelf {
    /// A página de cima da aba.
    pub fn root() -> FrameSelf {
        FrameSelf {
            ctx: FrameContext {
                id: ROOT_FRAME,
                name: String::new(),
                allowed: Allowed::ALL,
                opaque_origin: false,
                ancestors: Vec::new(),
                referrer: String::new(),
            },
            tree: Vec::new(),
        }
    }
}

/// Um `<iframe>` do documento que mora noutro processo.
struct Live {
    gen: u32,
    /// Muda a cada vez que o elemento entra no documento (janela nova).
    serial: u32,
    /// Ainda segura o `load` da página.
    blocks: bool,
    /// `loading=lazy` esperando chegar perto da janela.
    waiting: bool,
    /// O documento dele mora nesta página ([`FrameIn::Here`]).
    ///
    /// [`FrameIn::Here`]: rush_ipc::frames::FrameIn::Here
    here: bool,
}

#[derive(Default)]
pub(crate) struct FrameState {
    /// `None`: quem embute não tem quadros vivos.
    me: Option<FrameSelf>,
    live: rush_dom::NodeMap<Live>,
    out: Vec<FrameOut>,
    next: u32,
    /// Falta passar a `Page::frames` quem entrou ou saiu.
    stale: bool,
    /// O teclado está noutro quadro da aba.
    pub inactive: bool,
    /// O foco está entrando num quadro por `Tab` (de trás para a frente?).
    entering: Option<bool>,
}

impl FrameState {
    pub fn new(me: Option<FrameSelf>) -> FrameState {
        FrameState {
            me,
            ..Default::default()
        }
    }

    fn on(&self) -> bool {
        self.me.is_some()
    }

    /// O que o `sandbox` deixa esta página fazer.
    pub fn allowed(&self) -> Allowed {
        self.me.as_ref().map_or(Allowed::ALL, |m| m.ctx.allowed)
    }

    /// Documento de origem opaca (`sandbox`, `data:`).
    pub fn opaque_origin(&self) -> bool {
        self.me.as_ref().is_some_and(|m| m.ctx.opaque_origin)
    }

    /// Esta página é um quadro (não a de cima).
    fn inner(&self) -> bool {
        self.me.as_ref().is_some_and(|m| m.ctx.id != ROOT_FRAME)
    }

    /// Todos os documentos de fora são da origem `mine`? (Na página de cima
    /// não há nenhum.)
    pub fn same_origin_as_outer(&self, mine: &str) -> bool {
        let outer = self.me.as_ref().map(|m| &m.ctx.ancestors);
        !self.inner()
            || (!self.opaque_origin() && outer.is_some_and(|o| o.iter().all(|a| a == mine)))
    }

    pub fn holds(&self, n: NodeId) -> bool {
        self.live.contains_key(&n)
    }

    /// O documento do quadro mora noutro processo.
    pub fn remote(&self, n: NodeId) -> bool {
        self.live.get(&n).is_some_and(|l| !l.here)
    }

    /// Algum quadro do HTML ainda não carregou.
    pub fn blocking(&self) -> bool {
        self.live.values().any(|l| l.blocks)
    }
}

/// De onde vem o documento do `<iframe>` `n`; `None`: ele fica nesta página
/// (vazio, `about:blank`, `srcdoc` da mesma origem).
fn source_of(doc: &Document, n: NodeId, base: &str) -> Option<FrameSource> {
    let e = doc.element(n)?;
    if let Some(html) = e.attr("srcdoc") {
        let may = e.attr("sandbox").map_or(Allowed::ALL, Allowed::parse);
        let alive = may.has(Allowed::SCRIPTS) && has_script(html);
        if may.has(Allowed::SAME_ORIGIN) && !alive {
            return None;
        }
        let quoted = |s: &str| s.replace('&', "&amp;").replace('"', "&quot;");
        let mut body = String::from("<!doctype html>");
        // As políticas dos cabeçalhos vão pelo navegador; as dos `<meta>`,
        // junto.
        for p in rush_engine::meta_policies(doc) {
            let p = quoted(&p);
            body.push_str(&format!(
                "<meta http-equiv=\"Content-Security-Policy\" content=\"{p}\">"
            ));
        }
        body.push_str(&format!("<base href=\"{}\">{html}", quoted(base)));
        return Some(FrameSource::Inline {
            url: "about:srcdoc".into(),
            content_type: "text/html; charset=utf-8".into(),
            body: body.into_bytes(),
        });
    }
    let src = e.attr("src").map(str::trim).filter(|s| !s.is_empty())?;
    let url = crate::url::resolve(base, src)?;
    let scheme = url.split(':').next().unwrap_or("");
    match scheme {
        "http" | "https" | "data" | "file" => Some(FrameSource::Url(url)),
        "blob" => {
            let r = rush_engine::blob::resource(&url)?.ok()?;
            Some(FrameSource::Inline {
                url,
                content_type: r.content_type,
                body: r.body,
            })
        }
        _ => None,
    }
}

/// Há `<script` no HTML?
fn has_script(html: &str) -> bool {
    let b = html.as_bytes();
    b.windows(7).any(|w| w.eq_ignore_ascii_case(b"<script"))
}

/// `s` até `max` bytes, sem partir um caractere.
fn clipped(mut s: String, max: usize) -> String {
    if s.len() > max {
        let mut end = max;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
    }
    s
}

fn open_of(doc: &Document, n: NodeId, base: &str, gen: u32) -> Option<FrameOut> {
    let source = source_of(doc, n, base)?;
    let e = doc.element(n)?;
    let text = |k: &str| e.attr(k).unwrap_or("").to_string();
    let mut allow = text("allow");
    if e.attr("allowfullscreen").is_some() {
        allow.push_str("; fullscreen *");
    }
    Some(FrameOut::Open {
        node: n.0,
        gen,
        name: clipped(text("name"), MAX_NAME),
        source,
        // Os dois só liberam: cortados, restringem mais.
        sandbox: e.attr("sandbox").map(|s| clipped(s.to_string(), MAX_ATTR)),
        allow: clipped(allow, MAX_ATTR),
        referrer_policy: Referrer::code(Referrer::parse(&text("referrerpolicy"))),
    })
}

fn is_iframe(doc: &Document, n: NodeId) -> bool {
    doc.is_tag(n, "iframe")
}

/// Os quadros de uma página sem JS: os pedidos, já com as caixas em
/// `page.frames`.
pub fn open_static(page: &mut Page, base: &str) -> Vec<FrameOut> {
    let nodes: Vec<NodeId> = page
        .doc
        .descendants(NodeId::ROOT)
        .filter(|&n| is_iframe(&page.doc, n))
        .collect();
    let mut out = Vec::new();
    for n in nodes {
        if let Some(o) = open_of(&page.doc, n, base, 1) {
            page.frames.insert(n, rush_layout::FrameDoc::live(false));
            out.push(o);
        }
    }
    out
}

/// Para onde vai uma navegação com `target`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dest {
    /// Este documento.
    Here,
    /// Uma aba nova.
    Tab,
    Frame(FrameRef),
}

/// `target` de um link, formulário ou `window.open` (HTML § 7.3.1.7), pelos
/// quadros da aba.
pub fn dest_of(target: &str, me: &FrameSelf) -> Dest {
    let mine = me.ctx.id;
    let to = |id: u32| {
        if id == mine {
            Dest::Here
        } else {
            Dest::Frame(FrameRef::Id(id))
        }
    };
    match target.to_ascii_lowercase().as_str() {
        "" | "_self" => Dest::Here,
        "_blank" => Dest::Tab,
        "_top" => to(ROOT_FRAME),
        "_parent" => {
            let parent = me
                .tree
                .iter()
                .find(|f| f.id == mine)
                .map_or(0, |f| f.parent);
            to(if parent == 0 { ROOT_FRAME } else { parent })
        }
        _ => {
            if target == me.ctx.name && mine != ROOT_FRAME {
                return Dest::Here;
            }
            // Primeiro os de dentro deste, depois o resto da aba.
            let named = || {
                me.tree
                    .iter()
                    .filter(|f| f.id != ROOT_FRAME && f.name == target)
            };
            match named()
                .find(|f| f.parent == mine)
                .or_else(|| named().next())
            {
                Some(f) => to(f.id),
                None => Dest::Tab,
            }
        }
    }
}

/// `target` do elemento, ou o do `<base>`.
pub fn target_of(doc: &Document, n: NodeId) -> String {
    let own = doc.element(n).and_then(|e| e.attr("target"));
    own.or_else(|| {
        let b = doc.find_element("base")?;
        doc.element(b)?.attr("target")
    })
    .unwrap_or("")
    .trim()
    .to_string()
}

// ------------------------------------------------------ ciclo de vida

fn queue_load(s: &mut State, n: NodeId) {
    s.tasks.push_back(Task::Event {
        target: Target::Node(n),
        kind: "load",
        bubbles: false,
    });
}

/// O `<iframe>` `n` entrou no documento (`entered`) ou mudou de endereço.
pub(crate) fn update(s: &mut State, n: NodeId, entered: bool) {
    if !s.frames.on() {
        if entered {
            queue_load(s, n);
        }
        return;
    }
    if !s.doc.is_connected(n) || crate::nodes::document_of(s, n) != NodeId::ROOT {
        return;
    }
    if entered {
        close(s, n);
    }
    let base = s.base_url();
    s.frames.next += 1;
    let gen = s.frames.next;
    let Some(mut open) = open_of(&s.doc, n, &base, gen) else {
        close(s, n);
        queue_load(s, n);
        return;
    };
    if let FrameOut::Open {
        referrer_policy: r @ 0,
        ..
    } = &mut open
    {
        *r = Referrer::code(s.policy.referrer());
    }
    if let FrameOut::Open {
        source: src @ (FrameSource::Url(_) | FrameSource::Inline { .. }),
        ..
    } = &mut open
    {
        let (FrameSource::Url(u) | FrameSource::Inline { url: u, .. }) = &*src;
        let by = rush_csp::Asker::default();
        if u != "about:srcdoc" && !s.policy.fetch(rush_csp::Kind::Frame, u, false, &by) {
            *src = FrameSource::Url("about:blank".into());
        }
    }
    let lazy = s
        .doc
        .element(n)
        .and_then(|e| e.attr("loading"))
        .is_some_and(|v| v.eq_ignore_ascii_case("lazy"));
    let blocks = !s.load_fired && !lazy;
    let old = s.frames.live.get(&n);
    let waiting = lazy && old.map_or(true, |l| l.waiting);
    let serial = old.map_or(gen, |l| l.serial);
    s.frames.stale |= old.map_or(true, |l| l.here);
    s.iframe_docs.remove(&n);
    s.frames.live.insert(
        n,
        Live {
            gen,
            serial,
            blocks,
            waiting,
            here: false,
        },
    );
    if !waiting {
        s.frames.out.push(open);
    }
}

fn close(s: &mut State, n: NodeId) {
    if let Some(l) = s.frames.live.remove(&n) {
        s.frames.stale = true;
        s.iframe_docs.remove(&n);
        if !l.waiting {
            s.frames.out.push(FrameOut::Close(n.0));
        }
    }
}

/// Uma subárvore saiu do documento.
pub(crate) fn left(s: &mut State) {
    if s.frames.live.is_empty() {
        return;
    }
    let gone: Vec<NodeId> = s
        .frames
        .live
        .keys()
        .copied()
        .filter(|&n| !s.doc.is_connected(n))
        .collect();
    for n in gone {
        close(s, n);
    }
}

pub(crate) fn attr(s: &mut State, n: NodeId, name: &str) {
    match name {
        "src" | "srcdoc" => update(s, n, false),
        // Deixou de ser `lazy` enquanto esperava: abre já.
        "loading" if s.frames.live.get(&n).is_some_and(|l| l.waiting) => update(s, n, false),
        "name" if s.frames.holds(n) => {
            let name = s
                .doc
                .element(n)
                .and_then(|e| e.attr("name"))
                .unwrap_or("")
                .to_string();
            let name = clipped(name, MAX_NAME);
            s.frames.out.push(FrameOut::Renamed { node: n.0, name });
        }
        _ => {}
    }
}

/// Os `<iframe>` que já vieram no HTML.
pub(crate) fn discover(s: &mut State) {
    if !s.frames.on() {
        return;
    }
    let nodes: Vec<NodeId> = s
        .doc
        .deep_nodes()
        .into_iter()
        .filter(|&n| is_iframe(&s.doc, n))
        .collect();
    for n in nodes {
        update(s, n, true);
    }
}

/// Passa a `Page::frames` quem entrou ou saiu.
pub(crate) fn sync(s: &mut State, page: &mut Page) {
    if !std::mem::take(&mut s.frames.stale) {
        return;
    }
    let live = &s.frames.live;
    page.frames
        .retain(|n, f| f.live.is_none() || live.get(n).is_some_and(|l| !l.here));
    for (&n, _) in live.iter().filter(|(_, l)| !l.here) {
        if page.frames.get(&n).map_or(true, |f| f.live.is_none()) {
            page.frames.insert(n, rush_layout::FrameDoc::live(false));
        }
    }
    s.canvas_dirty = true;
}

// ---------------------------------------------------------- navegação

fn navigate_here(s: &mut State, url: &str, post: Option<PostBody>) {
    s.nav_requests.push(match post {
        Some(p) => NavRequest::Post {
            url: url.into(),
            content_type: p.content_type,
            body: p.body,
        },
        None => NavRequest::Load {
            url: url.into(),
            replace: false,
        },
    });
}

/// Leva `target` a `url` (link, formulário ou `window.open`). `false`: é
/// para uma aba nova, e quem chamou cuida.
pub(crate) fn navigate(s: &mut State, target: &str, url: &str, post: Option<PostBody>) -> bool {
    let Some(me) = &s.frames.me else {
        // Sem quadros: só há esta página (e abas novas).
        if matches!(target, "" | "_self" | "_top" | "_parent") {
            navigate_here(s, url, post);
            return true;
        }
        return false;
    };
    let to = match dest_of(target, me) {
        Dest::Tab => return false,
        // Num quadro, o corpo vai pelo caminho que confere o `sandbox`.
        Dest::Here if post.is_none() || me.ctx.id == ROOT_FRAME => {
            navigate_here(s, url, post);
            return true;
        }
        Dest::Here => FrameRef::Id(me.ctx.id),
        Dest::Frame(r) => r,
    };
    s.frames.out.push(FrameOut::Navigate {
        to,
        url: url.into(),
        replace: false,
        post,
        gesture: false,
    });
    true
}

// --------------------------------------------------------------- foco

/// O foco do documento passou de `prev` a `next`.
pub(crate) fn focus_moved(s: &mut State, prev: Option<NodeId>, next: Option<NodeId>) {
    let enter = s.frames.entering.take();
    let holds = |n: Option<NodeId>| n.filter(|n| s.frames.holds(*n));
    if let Some(n) = holds(next) {
        s.frames.out.push(FrameOut::Focus { node: n.0, enter });
    } else if holds(prev).is_some() {
        s.frames.out.push(FrameOut::Focus {
            node: 0,
            enter: None,
        });
    }
}

/// `Tab` vai entrar no elemento escolhido.
pub(crate) fn entering(s: &mut State, back: bool) {
    s.frames.entering = Some(back);
}

/// `Tab` passou da ponta: num quadro, o foco volta à página de fora.
pub(crate) fn tab_out(rt: &mut Runtime, back: bool) -> bool {
    if !with(|s| s.frames.inner()) {
        return false;
    }
    dom::set_focus_node(rt, None, false);
    with(|s| s.frames.out.push(FrameOut::TabOut { back }));
    true
}

// ---------------------------------------------------- nativas (`N.*`)

fn ref_arg(rt: &mut Runtime, args: &[Value], at: usize) -> Result<FrameRef, Value> {
    let node = rt_bool(rt, arg(args, at));
    let id = num_arg(rt, args, at + 1)? as u32;
    Ok(if node {
        FrameRef::Node(id)
    } else {
        FrameRef::Id(id)
    })
}

/// `N.frameSelf()`: `[id, origem opaca, nome, origens de fora, permitido,
/// referrer]`, ou `null` sem quadros vivos.
fn frame_self(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    let Some(c) = with(|s| s.frames.me.as_ref().map(|m| m.ctx.clone())) else {
        return Ok(Value::Null);
    };
    let name = rt.new_string(&c.name);
    let outer: Vec<Value> = c.ancestors.iter().map(|a| js_str(rt, a)).collect();
    let outer = rt.new_array(&outer);
    let referrer = rt.new_string(&c.referrer);
    Ok(rt.new_array(&[
        Value::Number(c.id as f64),
        Value::Bool(c.opaque_origin),
        name,
        outer,
        Value::Number(c.allowed.0 as f64),
        referrer,
    ]))
}

/// `N.frameTree()`: lista de `[id, pai, nó, documento, nome, url|null]`.
fn frame_tree(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    let tree = with(|s| s.frames.me.as_ref().map(|m| m.tree.clone())).unwrap_or_default();
    let mut rows = Vec::with_capacity(tree.len());
    for f in tree {
        let name = rt.new_string(&f.name);
        let url = match &f.url {
            Some(u) => rt.new_string(u),
            None => Value::Null,
        };
        rows.push(rt.new_array(&[
            Value::Number(f.id as f64),
            Value::Number(f.parent as f64),
            Value::Number(f.node as f64),
            Value::Number(f.doc as f64),
            name,
            url,
        ]));
    }
    Ok(rt.new_array(&rows))
}

/// `N.frameLive(iframe)`: `[nó, janela, mora aqui]` de um quadro com endereço,
/// ou `null`.
fn frame_live(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let Some(n) = node_of(rt, arg(args, 0)) else {
        return Ok(Value::Null);
    };
    Ok(
        match with(|s| s.frames.live.get(&n).map(|l| (l.serial, l.here))) {
            Some((serial, here)) => rt.new_array(&[
                Value::Number(n.0 as f64),
                Value::Number(serial as f64),
                Value::Bool(here),
            ]),
            None => Value::Null,
        },
    )
}

/// `N.frameElement(nó)`.
fn frame_element(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let n = NodeId(num_arg(rt, args, 0)? as u32);
    if with(|s| s.frames.holds(n)) {
        Ok(wrap(rt, n))
    } else {
        Ok(Value::Null)
    }
}

/// `N.framePost(éNó, quem, origem, texto)`.
fn frame_post(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let to = ref_arg(rt, args, 0)?;
    let target_origin = str_arg(rt, args, 2)?;
    let data = str_arg(rt, args, 3)?;
    if data.len() > rush_ipc::frames::MAX_POST {
        return Err(dom::dom_err(rt, "DataCloneError", "mensagem grande demais"));
    }
    with(|s| {
        s.frames.out.push(FrameOut::Post {
            to,
            target_origin,
            data,
        })
    });
    Ok(Value::Undefined)
}

/// `N.framePort(quadro, documento, texto)`.
fn frame_port(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let to = num_arg(rt, args, 0)? as u32;
    let doc = num_arg(rt, args, 1)? as u32;
    let data = str_arg(rt, args, 2)?;
    if data.len() > rush_ipc::frames::MAX_POST {
        return Err(dom::dom_err(rt, "DataCloneError", "mensagem grande demais"));
    }
    with(|s| s.frames.out.push(FrameOut::Port { to, doc, data }));
    Ok(Value::Undefined)
}

/// `N.frameNavigate(éNó, quem, url, substitui)`.
fn frame_navigate(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let to = ref_arg(rt, args, 0)?;
    let url = str_arg(rt, args, 2)?;
    let replace = rt_bool(rt, arg(args, 3));
    let Some(url) = with(|s| crate::url::resolve(&s.base_url(), &url)) else {
        let m = format!("'{url}' is not a valid URL.");
        return Err(dom::dom_err(rt, "SyntaxError", &m));
    };
    with(|s| {
        s.frames.out.push(FrameOut::Navigate {
            to,
            url,
            replace,
            post: None,
            gesture: false,
        })
    });
    Ok(Value::Undefined)
}

/// `N.targetNavigate(url, target)`: `false` se é para uma aba nova.
fn target_navigate(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let url = str_arg(rt, args, 0)?;
    let target = str_arg(rt, args, 1)?;
    Ok(Value::Bool(with(|s| {
        match crate::url::resolve(&s.base_url(), &url) {
            Some(u) => navigate(s, &target, &u, None),
            None => true,
        }
    })))
}

pub(crate) fn install(rt: &mut Runtime, n: Value) {
    for (name, f, len) in [
        ("frameSelf", frame_self as rush_js::NativeFn, 0),
        ("frameTree", frame_tree, 0),
        ("frameLive", frame_live, 1),
        ("frameElement", frame_element, 1),
        ("framePost", frame_post, 4),
        ("framePort", frame_port, 3),
        ("frameNavigate", frame_navigate, 4),
        ("targetNavigate", target_navigate, 2),
    ] {
        rt.define_function(n, name, f, len);
    }
}

// ------------------------------------------------------- quem embute

impl WebRuntime {
    /// Pedidos dos quadros para o navegador, em ordem.
    pub fn take_frame_out(&mut self) -> Vec<FrameOut> {
        std::mem::take(&mut self.st_mut().frames.out)
    }

    /// O `load` da janela já disparou.
    pub fn load_fired(&self) -> bool {
        self.st().load_fired
    }

    pub fn holds_frame(&self, n: NodeId) -> bool {
        self.st().frames.holds(n)
    }

    /// Para onde vai um link com `target`.
    pub fn frame_dest(&self, target: &str) -> Option<Dest> {
        self.st().frames.me.as_ref().map(|m| dest_of(target, m))
    }

    /// A árvore de quadros da aba mudou.
    pub fn set_frame_tree(&mut self, page: &mut Page, tree: Vec<FrameInfo>) {
        if let Some(m) = self.st_mut().frames.me.as_mut() {
            m.tree = tree;
        }
        self.inside(page, |rt| {
            dom::call_hook(rt, "frameTree", &[]);
        });
    }

    /// O quadro do elemento `node` carregou (ou desistiu): `load` nele.
    pub fn frame_loaded(&mut self, page: &mut Page, node: u32, gen: u32) {
        let n = NodeId(node);
        if self.st().frames.live.get(&n).map(|l| l.gen) != Some(gen) {
            return;
        }
        self.inside(page, |rt| {
            dom::fire(rt, Target::Node(n), "load", false);
            crate::checkpoint(rt);
            with(|s| {
                if let Some(l) = s.frames.live.get_mut(&n) {
                    l.blocks = false;
                }
            });
            crate::scripts::pump(rt);
        });
    }

    /// O documento do quadro `node` passa a morar nesta página.
    pub fn frame_here(&mut self, page: &mut Page, node: u32, gen: u32, url: &str, html: &str) {
        let n = NodeId(node);
        self.inside(page, |rt| {
            let mine = with(|s| {
                let l = s.frames.live.get_mut(&n).filter(|l| l.gen == gen);
                let mine = l.map(|l| l.here = true).is_some();
                s.frames.stale |= mine;
                mine
            });
            if mine {
                let args = [wrap(rt, n), js_str(rt, url), js_str(rt, html)];
                dom::call_hook(rt, "frameHere", &args);
            }
        });
    }

    pub fn frame_message(&mut self, page: &mut Page, m: &FrameMessage) {
        self.inside(page, |rt| {
            let (origin, data) = (js_str(rt, &m.origin), js_str(rt, &m.data));
            let args = [
                Value::Number(m.from as f64),
                Value::Number(m.doc as f64),
                origin,
                data,
            ];
            dom::call_hook(rt, "frameMessage", &args);
            crate::checkpoint(rt);
            crate::scripts::pump(rt);
        });
    }

    pub fn frame_port_message(&mut self, page: &mut Page, from: u32, doc: u32, data: &str) {
        self.inside(page, |rt| {
            let data = js_str(rt, data);
            let args = [Value::Number(from as f64), Value::Number(doc as f64), data];
            dom::call_hook(rt, "framePort", &args);
            crate::checkpoint(rt);
            crate::scripts::pump(rt);
        });
    }

    /// O foco do teclado andou entre os quadros da aba.
    pub fn frame_focus(&mut self, page: &mut Page, m: FocusMove) {
        self.inside(page, |rt| {
            match m {
                FocusMove::Active(on) => {
                    let changed = with(|s| {
                        let was = std::mem::replace(&mut s.frames.inactive, !on);
                        // A parte da data em foco só aparece no quadro ativo.
                        if let Some(id) = s.focused.filter(|_| was == on) {
                            s.doc.touch_node(id);
                        }
                        dom::sync_caret(s);
                        was == on
                    });
                    if changed {
                        dom::fire(rt, Target::Window, if on { "focus" } else { "blur" }, false);
                    }
                }
                FocusMove::Enter { back } => {
                    with(|s| s.focused = None);
                    crate::cycle_tab_focus_from(rt, back, crate::TabFrom::Outside);
                }
                FocusMove::After { node, back } => {
                    with(|s| s.focused = Some(NodeId(node)));
                    crate::cycle_tab_focus_from(rt, back, crate::TabFrom::Frame);
                }
            }
            crate::checkpoint(rt);
            crate::scripts::pump(rt);
        });
    }

    /// A pessoa clicou no quadro `n`: ele é o `document.activeElement`.
    pub fn focus_frame(&mut self, page: &mut Page, n: NodeId) {
        self.inside(page, |rt| {
            dom::set_focus_node(rt, Some(n), false);
            crate::checkpoint(rt);
            crate::scripts::pump(rt);
        });
    }

    /// Pede os quadros `loading=lazy` que chegaram perto da janela.
    pub fn open_lazy_frames(&mut self) {
        let s = self.st_mut();
        if !s.frames.live.values().any(|l| l.waiting) {
            return;
        }
        let Some((_, boxes)) = &s.boxes else { return };
        let (top, bottom) = (
            s.scroll.1 - LAZY_MARGIN,
            s.scroll.1 + s.viewport.1 + LAZY_MARGIN,
        );
        let near: Vec<NodeId> = s
            .frames
            .live
            .iter()
            .filter(|(_, l)| l.waiting)
            .filter(|(n, _)| {
                boxes
                    .get(n)
                    .is_some_and(|b| b.fixed || (b.y < bottom && b.y + b.h > top))
            })
            .map(|(n, _)| *n)
            .collect();
        for n in near {
            if let Some(l) = s.frames.live.get_mut(&n) {
                l.waiting = false;
            }
            // O documento está com a página (fora do JS): abre na próxima
            // entrada.
            s.frames.next += 1;
            s.tasks.push_back(Task::Frame(n));
        }
    }
}

/// Tarefa de [`WebRuntime::open_lazy_frames`].
pub(crate) fn open_now(s: &mut State, n: NodeId) {
    if s.frames.holds(n) {
        update(s, n, false);
    }
}
