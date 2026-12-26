//! Folhas de estilo que mudam com o JS.
//!
//! As folhas do carregamento (`Page::sheets`) e as criadas pelo JS ficam
//! numa lista só, na ordem do documento, refeita quando algo muda
//! (`sheets_dirty`): `<style>` e `<link>` inseridos, movidos ou removidos,
//! o CSSOM (`insertRule`, `disabled`, `adoptedStyleSheets`) e o truque
//! `media=print` + `onload="this.media='all'"`.

use std::collections::HashMap;
use std::rc::Rc;

use rush_css::{FontSrc, Stylesheet, Value as Css};
use rush_dom::{Document, NodeId};
use rush_engine::ResourceLoader;
use rush_js::embed as E;
use rush_js::{Runtime, Value};

use crate::dom::{arg, js_str, opt_str, rt_bool, str_arg, R};
use crate::state::{with, DomMutation, Purpose, State, Target, Task};
use crate::wrap::{node_of, this_node};

/// `media` de `<link>`/`<style>` que vale para a tela (o mesmo critério
/// do motor no carregamento).
pub(crate) fn media_ok(m: Option<&str>) -> bool {
    m.map_or(true, |m| {
        let m = m.to_ascii_lowercase();
        !(m.contains("print") || m.contains("speech")) || m.contains("screen") || m.contains("all")
    })
}

/// Só vale na impressão (`media="print"`): entra nas folhas com a condição
/// de mídia nas regras, como no carregamento.
fn print_only(m: Option<&str>) -> Option<&str> {
    m.filter(|v| v.contains("print") && !media_ok(m) && rush_css::parse_media_attr(v).is_some())
}

fn is_stylesheet_link(doc: &Document, id: NodeId) -> bool {
    doc.element(id).is_some_and(|e| {
        let rel = e.attr("rel").unwrap_or("").to_ascii_lowercase();
        rel.split_ascii_whitespace().any(|r| r == "stylesheet")
            && !rel.split_ascii_whitespace().any(|r| r == "alternate")
    })
}

/// De onde vem cada folha de `State::sheets` (as duas listas andam juntas).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum SheetKey {
    /// Folha do carregamento, pela posição original.
    Base(u32),
    Text(Rc<str>),
    Url(Rc<str>),
    /// A folha restrita à mídia dada (`media="print"`).
    Only(Rc<str>, Box<SheetKey>),
}

/// CSSOM de uma página: o que o JS mudou por cima dos elementos.
#[derive(Default)]
pub(crate) struct Cssom {
    /// Regras (texto) das folhas que o JS leu ou mudou. Vale no lugar do
    /// texto do `<style>` ou do arquivo do `<link>` se `edited`.
    pub rules: rush_dom::NodeMap<Vec<Rc<str>>>,
    pub edited: rush_dom::NodeSet,
    pub disabled: rush_dom::NodeSet,
    /// `adoptedStyleSheets` por documento/shadow root: os `<style>`
    /// (destacados) que representam cada folha construída.
    pub adopted: rush_dom::NodeMap<Vec<NodeId>>,
    /// Elementos que fazem o papel de `rule.style` (ver `cssom.js`).
    pub rule_nodes: rush_dom::NodeSet,
    /// Entre eles, os de `@font-face`, `@page`...: guardam descritores, que
    /// não passam pela tabela de propriedades.
    pub raw_nodes: rush_dom::NodeSet,
    /// Quantas vezes o texto de cada `<style>` mudou.
    pub revs: rush_dom::NodeMap<u32>,
    /// `<link>` e `<style>` de shadow roots a conferir em [`rebuild`]: o que
    /// trazem de arquivos (ver [`sync_linked`]).
    pub check: Vec<NodeId>,
    /// `CSS.registerProperty()`: o nome e a regra `@property` equivalente.
    pub registered: Vec<(Box<str>, String)>,
}

impl Cssom {
    pub fn forget(&mut self, id: NodeId) {
        self.rules.remove(&id);
        self.edited.remove(&id);
        self.disabled.remove(&id);
        self.adopted.remove(&id);
        self.rule_nodes.remove(&id);
        self.raw_nodes.remove(&id);
        self.revs.remove(&id);
    }
}

/// Anota o que já está nas folhas base (chamado ao criar o runtime).
pub(crate) fn init(s: &mut State, base_count: usize) {
    s.sheet_keys = (0..base_count as u32).map(SheetKey::Base).collect();
    let hrefs: Vec<Option<String>> = s
        .sheets
        .iter()
        .map(|x| x.href.as_deref().map(str::to_string))
        .collect();
    // Cada elemento é dono das folhas até a dele (os `@import` vêm antes).
    let mut at = 0;
    let mut own = |want: Option<&str>| -> (u32, u32) {
        let hit = (at..hrefs.len()).find(|&i| hrefs[i].as_deref() == want);
        match hit {
            Some(i) => {
                let r = (at as u32, i as u32 + 1);
                at = i + 1;
                r
            }
            None => (0, 0),
        }
    };
    let mut links = Vec::new();
    // Os `<link>` com o que cada um deu, e os que o motor não buscou.
    let (mut done, mut rest) = (Vec::new(), Vec::new());
    let mut base = rush_dom::NodeMap::default();
    let mut print = rush_dom::NodeMap::default();
    for n in s.doc.descendants(NodeId::ROOT) {
        let Some(e) = s.doc.element(n) else { continue };
        let for_print = print_only(e.attr("media")).is_some();
        if in_noscript(&s.doc, n) {
            continue;
        }
        if !(for_print || media_ok(e.attr("media"))) {
            if &*e.tag == "link" {
                rest.push(n);
            }
            continue;
        }
        match &*e.tag {
            "style" if for_print => {
                print.insert(n, own(None));
            }
            "style" => {
                base.insert(n, own(None));
            }
            "link" if is_stylesheet_link(&s.doc, n) => {
                if let Some(u) = e
                    .attr("href")
                    .and_then(|h| crate::url::resolve(&s.base_url(), h))
                {
                    let range = own(Some(&u));
                    done.push((n, u.clone(), range.1 > range.0));
                    if for_print {
                        print.insert(n, range);
                        continue;
                    }
                    base.insert(n, range);
                    links.push((n, u));
                }
            }
            "link" => rest.push(n),
            _ => {}
        }
    }
    s.base_nodes = base;
    s.print_nodes = print;
    s.initial_links = links;
    for (n, url, ok) in done {
        s.link_loads.insert(n, (LinkKind::Sheet, url));
        link_event(s, n, ok);
    }
    for n in rest {
        link_changed(s, n, true);
    }
}

/// O que um `<link>` carrega.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LinkKind {
    Sheet,
    /// `modulepreload` e `preload as=script`.
    Script,
    /// `preload as=style`: a folha fica pronta para quando o `rel` virar
    /// `stylesheet`.
    Style,
    /// Os outros `preload`: vão para o cache da rede.
    Other(rush_engine::Destination),
}

/// `load`/`error` do `<link>`.
fn link_event(s: &mut State, id: NodeId, ok: bool) {
    s.tasks.push_back(Task::Event {
        target: Target::Node(id),
        kind: if ok { "load" } else { "error" },
        bubbles: false,
    });
}

/// Uma pré-carga terminou: avisa os `<link>` que a pediram.
pub(crate) fn preloaded(s: &mut State, url: &str, ok: bool) {
    let mut waiting = Vec::new();
    s.link_waiters.retain(|(n, u)| {
        let hit = u == url;
        if hit {
            waiting.push(*n);
        }
        !hit
    });
    for n in waiting {
        link_event(s, n, ok);
    }
}

/// Folhas dos shadow roots que vieram no HTML (`shadowrootmode`): o motor já
/// carregou os arquivos delas.
pub(crate) fn init_shadows(rt: &mut Runtime) {
    let links: Vec<NodeId> = with(|s| {
        if !s.doc.has_shadows() {
            return Vec::new();
        }
        let nodes = s.doc.deep_nodes();
        let links: Vec<NodeId> = nodes
            .into_iter()
            .filter(|&n| s.doc.is_tag(n, "link") && s.doc.in_shadow_tree(n))
            .collect();
        for &n in &links {
            let plain = s.doc.element(n).is_some_and(|e| e.attr("media").is_none());
            if let (true, Some(t), Some(u)) = (plain, s.doc.linked_css(n).cloned(), href(s, n)) {
                s.sheet_cache.entry(url_key(&u)).or_insert(t.css);
            }
        }
        links
    });
    for n in links {
        on_link_connected(rt, n);
    }
}

/// Endereço de um `<link>`.
fn href(s: &State, id: NodeId) -> Option<String> {
    let h = s.doc.element(id)?.attr("href")?.trim();
    (!h.is_empty())
        .then(|| crate::url::resolve(&s.base_url(), h))
        .flatten()
}

fn url_key(url: &str) -> String {
    format!("url:{url}")
}

/// Pede a folha `url` para `id`, se ninguém a pediu ainda.
fn request_sheet(s: &mut State, id: NodeId, url: &str) {
    let asked = s.pending_links.iter().any(|(_, u)| u == url);
    if !s.pending_links.iter().any(|(n, u)| *n == id && u == url) {
        s.pending_links.push((id, url.to_string()));
    }
    if !asked {
        s.pending_sheets += 1;
        s.request_link(url, id);
    }
}

/// O que o texto de um `<style>` importa, pronto para vir antes dele; pede
/// o que ainda não chegou.
fn imported(s: &mut State, id: NodeId, css: &str) -> String {
    let mut out = String::new();
    let list = rush_css::imports(css);
    if list.is_empty() {
        return out;
    }
    let base = s.base_url();
    for i in list {
        let Some(url) = crate::url::resolve(&base, &i.url) else {
            continue;
        };
        let text = s.sheet_cache.get(&url_key(&url)).cloned();
        if text.is_none() && !s.sheet_cache.contains_key(&format!("fail:{url}")) {
            request_sheet(s, id, &url);
        }
        out.push_str(&i.wrap(text.as_deref().unwrap_or("")));
    }
    out
}

/// Entrega ao documento o que um `<link>` ou `<style>` de shadow root traz
/// de arquivos (`Document::linked_css`).
fn sync_linked(s: &mut State, id: NodeId) {
    use rush_dom::LinkedCss;
    let style = s.doc.is_tag(id, "style");
    let media = s.doc.element(id).and_then(|e| e.attr("media"));
    let media = media.map(str::to_string).filter(|m| !m.trim().is_empty());
    let edited = s.cssom.edited.contains(&id);
    let whole = |css: std::sync::Arc<str>| LinkedCss { css, whole: true };
    let new: Option<LinkedCss> = if !s.doc.is_connected(id) || !s.doc.in_shadow_tree(id) {
        None
    } else if s.cssom.disabled.contains(&id) || (s.denied.contains(&id) && !edited) {
        style.then(|| whole("".into()))
    } else if edited {
        let css = rules_text(s, id);
        let css = imported(s, id, &css) + &css;
        Some(whole(rush_css::with_media(&css, media.as_deref()).into()))
    } else if style {
        let css = s.doc.text_content(id);
        let t = imported(s, id, &css);
        (!t.is_empty()).then(|| LinkedCss {
            css: t.into(),
            whole: false,
        })
    } else {
        let e = s.doc.element(id);
        let on = is_stylesheet_link(&s.doc, id) && e.is_some_and(|e| e.attr("disabled").is_none());
        let url = href(s, id).filter(|_| on);
        let text = url
            .as_ref()
            .and_then(|u| s.sheet_cache.get(&url_key(u)).cloned());
        match (text, media) {
            // O mesmo texto para todos os que usam a mídia.
            (Some(t), Some(m)) => {
                let key = format!("media:{m}:{}", url.unwrap_or_default());
                let make = || rush_css::with_media(&t, Some(&m)).into();
                let t = s.sheet_cache.entry(key).or_insert_with(make).clone();
                Some(whole(t))
            }
            (t, _) => t.map(whole),
        }
    };
    if s.doc.linked_css(id) != new.as_ref() {
        s.doc.set_linked_css(id, new);
        s.record_mutation(DomMutation::StyleSheets);
    }
}

fn in_noscript(doc: &Document, n: NodeId) -> bool {
    let mut cur = doc.parent(n);
    while let Some(p) = cur {
        if doc.is_tag(p, "noscript") {
            return true;
        }
        cur = doc.parent(p);
    }
    false
}

/// O texto de um `<style>` mudou: vale o texto novo, sem as regras do CSSOM.
pub(crate) fn text_changed(s: &mut State, style: NodeId) {
    s.base_nodes.remove(&style);
    s.print_nodes.remove(&style);
    s.cssom.rules.remove(&style);
    s.cssom.edited.remove(&style);
    *s.cssom.revs.entry(style).or_default() += 1;
    style_connected(s, style);
    s.sheets_dirty = true;
    s.record_mutation(DomMutation::StyleSheets);
}

/// Um `<style>` entrou no documento ou mudou.
pub(crate) fn style_connected(s: &mut State, id: NodeId) {
    crate::csp::screen_style(s, id);
    if s.doc.in_shadow_tree(id) {
        s.cssom.check.push(id);
    }
}

/// Um `<link>` entrou no documento.
pub(crate) fn on_link_connected(_rt: &mut Runtime, id: NodeId) {
    with(|s| link_changed(s, id, true));
}

/// O que o `<link>` carrega, se for o caso.
fn link_kind(s: &State, id: NodeId) -> Option<LinkKind> {
    use rush_engine::Destination as D;
    if is_stylesheet_link(&s.doc, id) {
        return Some(LinkKind::Sheet);
    }
    let e = s.doc.element(id)?;
    let rel = e.attr("rel").unwrap_or("").to_ascii_lowercase();
    let has = |r: &str| rel.split_ascii_whitespace().any(|x| x == r);
    if has("modulepreload") {
        return Some(LinkKind::Script);
    }
    if !has("preload") || !media_applies(s, e.attr("media")) {
        return None;
    }
    Some(match &*e.attr("as")?.trim().to_ascii_lowercase() {
        "script" => LinkKind::Script,
        "style" => LinkKind::Style,
        "font" => LinkKind::Other(D::Font),
        // Com `imagesrcset`, quem escolhe é o layout.
        "image" if e.attr("imagesrcset").is_none() => LinkKind::Other(D::Image),
        "fetch" => LinkKind::Other(D::Fetch),
        _ => return None,
    })
}

/// A janela atende o `media` de uma pré-carga?
fn media_applies(s: &State, media: Option<&str>) -> bool {
    let env = rush_css::MediaEnv {
        width: s.viewport.0,
        height: s.viewport.1,
        dark: s.dark,
    };
    media
        .and_then(rush_css::parse_media_attr)
        .map_or(true, |m| m.matches(&env))
}

/// Um `<link>` entrou no documento (`entered`) ou mudou um atributo. O
/// `load` ou o `error` sai uma vez por carga: trocar só o `media` não repete.
pub(crate) fn link_changed(s: &mut State, id: NodeId, entered: bool) {
    if !s.doc.is_connected(id) {
        return;
    }
    if s.doc.in_shadow_tree(id) {
        s.cssom.check.push(id);
        s.sheets_dirty = true;
    }
    let Some(url) = href(s, id) else { return };
    let Some(e) = s.doc.element(id) else { return };
    let rel = e.attr("rel").unwrap_or("").to_ascii_lowercase();
    if rel.split_ascii_whitespace().any(|r| r == "icon") {
        s.icon_changed = true;
        return;
    }
    let disabled = e.attr("disabled").is_some();
    let Some(kind) = link_kind(s, id) else {
        s.link_loads.remove(&id);
        return;
    };
    if kind == LinkKind::Sheet {
        s.sheets_dirty = true;
        if disabled {
            return;
        }
    }
    let load = (kind, url);
    let again = !entered && s.link_loads.get(&id) == Some(&load);
    let (kind, url) = load.clone();
    s.link_loads.insert(id, load);
    match kind {
        LinkKind::Sheet | LinkKind::Style => {
            // As do HTML já vieram; a só de impressão veio presa ao `media`.
            let first = s.initial_links.iter().any(|(n, u)| *n == id && *u == url);
            let have = s.sheet_cache.contains_key(&url_key(&url));
            if first || have {
                if !again {
                    let ok = have || s.base_nodes.get(&id).is_some_and(|r| r.1 > r.0);
                    link_event(s, id, ok);
                }
            } else if !again {
                request_sheet(s, id, &url);
            } else if media_ok(s.doc.element(id).and_then(|e| e.attr("media")))
                && !s.pending_links.iter().any(|(_, u)| *u == url)
                && !s.sheet_cache.contains_key(&format!("fail:{url}"))
            {
                // Trocou o `media` da folha de impressão: falta o arquivo.
                s.pending_sheets += 1;
                s.request_link(&url, id);
            }
        }
        _ if again => {}
        LinkKind::Script => {
            let link = s.doc.element(id);
            let by = link.map(|e| rush_engine::asker_of(e, false));
            let classic = link.and_then(|e| e.attr("rel")).is_some_and(|r| {
                let mut rel = r.split_ascii_whitespace();
                !rel.any(|r| r.eq_ignore_ascii_case("modulepreload"))
            });
            crate::scripts::prefetch(s, &url, by.unwrap_or_default(), classic);
            match s.script_cache.get(&url) {
                Some(Some(r)) => {
                    let ok = r.is_ok();
                    link_event(s, id, ok);
                }
                Some(None) => s.link_waiters.push((id, url)),
                // A política da página não deixou nem pedir.
                None => link_event(s, id, false),
            }
        }
        LinkKind::Other(dest) => {
            let asked = s.link_waiters.iter().any(|(_, u)| *u == url);
            s.link_waiters.push((id, url.clone()));
            if !asked {
                let page = s.url.href();
                let mut req = rush_engine::Request::subresource(&url, dest, Some(&page));
                if let Some(e) = s.doc.element(id) {
                    req.asker = rush_engine::asker_of(e, false);
                }
                s.send(req, crate::net::PRIO_PRELOAD, Purpose::Preload(url));
            }
        }
    }
}

/// Resposta de uma folha pedida por [`request_sheet`] (com o que ela importa
/// no lugar e as `url()` absolutas: ver `net.rs`).
pub(crate) fn on_sheet_response(
    s: &mut State,
    url: &str,
    result: Result<rush_engine::Resource, String>,
) {
    s.pending_sheets = s.pending_sheets.saturating_sub(1);
    let (waiting, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut s.pending_links)
        .into_iter()
        .partition(|(_, u)| u == url);
    s.pending_links = rest;
    let ok = match result {
        Ok(res) if (200..300).contains(&res.status) => {
            let css = rush_engine::decode_text(&res.body, &res.content_type);
            s.sheet_cache.insert(url_key(url), css.into());
            s.sheets_dirty = true;
            true
        }
        Ok(res) => {
            s.log(&format!("[js] folha {url}: HTTP {}", res.status));
            false
        }
        Err(e) => {
            s.log(&format!("[js] folha {url}: {e}"));
            false
        }
    };
    if !ok {
        s.sheet_cache.insert(format!("fail:{url}"), "".into());
    }
    for (n, _) in waiting {
        // O documento pode estar com o motor agora: quem não é de shadow root
        // sai em `sync_linked`.
        s.cssom.check.push(n);
        link_event(s, n, ok);
    }
}

/// Recalcula as folhas dinâmicas se algo mudou.
pub(crate) fn ensure(s: &mut State) {
    if s.sheets_dirty {
        rebuild(s);
    }
}

fn rebuild(s: &mut State) {
    s.sheets_dirty = false;
    s.sheets_gen += 1;
    let mut check = std::mem::take(&mut s.cssom.check);
    check.sort_unstable();
    check.dedup();
    for n in check {
        sync_linked(s, n);
    }
    let mut want: Vec<SheetKey> = Vec::new();
    let base = s.base_url();
    let nodes: Vec<NodeId> = s
        .doc
        .descendants(NodeId::ROOT)
        .filter(|&n| matches!(s.doc.tag(n), Some("style" | "link")))
        .collect();
    for n in nodes {
        if in_noscript(&s.doc, n) || s.cssom.disabled.contains(&n) {
            continue;
        }
        let Some(e) = s.doc.element(n) else { continue };
        let only: Option<Rc<str>> = match e.attr("media") {
            m if media_ok(m) => None,
            m => match print_only(m) {
                Some(m) => Some(m.into()),
                None => continue,
            },
        };
        let key = |k: SheetKey| match &only {
            Some(m) => SheetKey::Only(m.clone(), Box::new(k)),
            None => k,
        };
        let is_style = &*e.tag == "style";
        let url = if is_style {
            None
        } else {
            if !is_stylesheet_link(&s.doc, n) || e.attr("disabled").is_some() {
                continue;
            }
            match e.attr("href").and_then(|h| crate::url::resolve(&base, h)) {
                Some(u) => Some(u),
                None => continue,
            }
        };
        if s.cssom.edited.contains(&n) {
            let text = rules_text(s, n);
            let first = imported(s, n, &text);
            let text = if first.is_empty() {
                text
            } else {
                (first + &text).into()
            };
            want.push(key(SheetKey::Text(text)));
            continue;
        }
        if only.is_some() {
            if let Some(&(a, b)) = s.print_nodes.get(&n) {
                want.extend((a..b).map(SheetKey::Base));
                continue;
            }
        } else if let Some(&(a, b)) = s.base_nodes.get(&n) {
            let same = url.is_none()
                || s.initial_links
                    .iter()
                    .any(|(i, u)| *i == n && Some(u) == url.as_ref());
            if same {
                want.extend((a..b).map(SheetKey::Base));
                continue;
            }
        }
        match url {
            None if s.denied.contains(&n) => {}
            None => {
                let text = s.doc.text_content(n);
                if !text.trim().is_empty() {
                    let text = imported(s, n, &text) + &text;
                    want.push(key(SheetKey::Text(text.into())));
                }
            }
            Some(u) => {
                if s.sheet_cache.contains_key(&url_key(&u)) {
                    want.push(key(SheetKey::Url(u.into())));
                }
            }
        }
    }
    for n in s
        .cssom
        .adopted
        .get(&NodeId::ROOT)
        .cloned()
        .unwrap_or_default()
    {
        if !s.cssom.disabled.contains(&n) {
            want.push(SheetKey::Text(rules_text(s, n)));
        }
    }
    if !s.cssom.registered.is_empty() {
        // Por último: valem mais que as `@property` das folhas.
        let rules: String = s.cssom.registered.iter().map(|r| &*r.1).collect();
        want.push(SheetKey::Text(rules.into()));
    }
    // As folhas que continuam só mudam de lugar; copiar folhas grandes a
    // cada `<style>` novo custaria caro.
    let mut have: HashMap<SheetKey, Vec<Stylesheet>> = HashMap::new();
    let keys = std::mem::take(&mut s.sheet_keys);
    for (k, sh) in keys.into_iter().zip(std::mem::take(&mut s.sheets)) {
        have.entry(k).or_default().push(sh);
    }
    for (k, sh) in s.sheet_store.drain() {
        have.entry(k).or_default().push(sh);
    }
    for k in &want {
        let old = have.get_mut(k).and_then(Vec::pop);
        let sh = match old {
            Some(sh) => sh,
            None => make_sheet(s, k, &base),
        };
        s.sheets.push(sh);
    }
    s.sheet_keys = want;
    // Folhas do carregamento fora de uso (elemento removido ou desativado)
    // ficam guardadas: podem voltar.
    for (k, mut v) in have {
        if matches!(k, SheetKey::Base(_)) {
            if let Some(sh) = v.pop() {
                s.sheet_store.insert(k, sh);
            }
        }
    }
}

/// `N.registerProperty(nome, sintaxe, herda, valor inicial)`: 0 certo, 1
/// definição inválida, 2 já registrada.
pub(crate) fn js_register_property(
    rt: &mut Runtime,
    _: Value,
    args: &[Value],
) -> Result<Value, Value> {
    let name = str_arg(rt, args, 0)?;
    let syntax = str_arg(rt, args, 1)?;
    let inherits = matches!(args.get(2), Some(Value::Bool(true)));
    let initial = match args.get(3) {
        Some(Value::String(_)) => Some(rush_css::parse_value(&str_arg(rt, args, 3)?)),
        _ => None,
    };
    let Some(rule) = rush_css::PropertyRule::new(&name, &syntax, inherits, initial) else {
        return Ok(Value::Number(1.0));
    };
    Ok(Value::Number(with(|s| {
        if s.cssom.registered.iter().any(|r| *r.0 == *name) {
            return 2.0;
        }
        let first = match &rule.initial {
            Some(v) => format!(";initial-value:{}", rush_css::values_to_css(v)),
            None => String::new(),
        };
        let text = format!("@property {name}{{syntax:\"{syntax}\";inherits:{inherits}{first}}}");
        s.cssom.registered.push((name.into(), text));
        s.sheets_dirty = true;
        0.0
    })))
}

fn make_sheet(s: &State, k: &SheetKey, base: &str) -> Stylesheet {
    match k {
        SheetKey::Text(t) => {
            let key = rush_engine::sheets::base_key(t, base);
            rush_engine::sheets::parsed(t, &format!("js {key}"), || {
                let mut sh = rush_css::parse_stylesheet(t);
                absolutize_urls(&mut sh, base, s.loader.as_ref());
                sh
            })
        }
        SheetKey::Url(u) => match s.sheet_cache.get(&url_key(u)) {
            Some(t) => rush_engine::sheets::parsed(t, &format!("import {u}"), || {
                let mut sh = rush_css::parse_stylesheet(t);
                sh.href = Some((**u).into());
                sh
            }),
            None => Stylesheet::default(),
        },
        SheetKey::Only(m, k) => {
            let mut sh = make_sheet(s, k, base);
            if let Some(m) = rush_css::parse_media_attr(m) {
                rush_engine::restrict_media(&mut sh, &m);
            }
            sh
        }
        SheetKey::Base(_) => Stylesheet::default(),
    }
}

// ------------------------------------------------------------- CSSOM

/// Separa um texto CSS em regras de primeiro nível, sem os comentários.
pub(crate) fn split_rules(css: &str) -> Vec<String> {
    let b = css.as_bytes();
    let mut out = Vec::new();
    let mut cur = String::new();
    let (mut i, mut start, mut depth) = (0, 0, 0i32);
    let mut push = |cur: &mut String| {
        let t = cur.trim();
        if !t.is_empty() && t != ";" {
            out.push(t.to_string());
        }
        cur.clear();
    };
    while i < b.len() {
        match b[i] {
            b'/' if b.get(i + 1) == Some(&b'*') => {
                cur.push_str(&css[start..i]);
                i = css[i + 2..].find("*/").map_or(b.len(), |e| i + 2 + e + 2);
                start = i;
                continue;
            }
            b'<' if depth == 0 && css[i..].starts_with("<!--") => {
                cur.push_str(&css[start..i]);
                i += 4;
                start = i;
                continue;
            }
            b'-' if depth == 0 && css[i..].starts_with("-->") => {
                cur.push_str(&css[start..i]);
                i += 3;
                start = i;
                continue;
            }
            b'\\' => i += 1,
            q @ (b'"' | b'\'') => {
                i += 1;
                while i < b.len() && b[i] != q && b[i] != b'\n' {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' => depth = (depth - 1).max(0),
            b'}' => {
                depth -= 1;
                if depth <= 0 {
                    depth = 0;
                    cur.push_str(&css[start..=i]);
                    start = i + 1;
                    push(&mut cur);
                }
            }
            b';' if depth == 0 => {
                // `@import ...;`; um `;` solto entre regras é ignorado.
                cur.push_str(&css[start..=i]);
                start = i + 1;
                push(&mut cur);
            }
            _ => {}
        }
        i += 1;
    }
    if start < b.len() {
        cur.push_str(&css[start..]);
    }
    // Bloco aberto até o fim do texto: fecha como o parser fecharia.
    if depth > 0 {
        for _ in 0..depth {
            cur.push('}');
        }
        push(&mut cur);
    } else if cur.trim_start().starts_with('@') {
        push(&mut cur);
    }
    out
}

fn rules_text(s: &State, id: NodeId) -> Rc<str> {
    let Some(v) = s.cssom.rules.get(&id) else {
        return s.doc.text_content(id).into();
    };
    let mut t = String::with_capacity(v.iter().map(|r| r.len() + 1).sum());
    for r in v {
        t.push_str(r);
        t.push('\n');
    }
    t.into()
}

/// O que os scripts mudaram nas folhas, para quem guarda uma cópia do
/// documento: o DOM sozinho não conta isso.
#[derive(Clone, Debug, Default)]
pub struct SheetTexts {
    /// `<style>` ou `<link>` com regras mudadas, e o texto que vale.
    pub edited: Vec<(NodeId, String)>,
    /// Desligadas (`sheet.disabled`).
    pub disabled: Vec<NodeId>,
    /// `document.adoptedStyleSheets`, juntas. As dos shadow roots já estão no
    /// documento ([`Document::adopted_css`]).
    pub adopted: String,
}

pub(crate) fn texts(s: &State) -> SheetTexts {
    let on = |n: &NodeId| !s.cssom.disabled.contains(n);
    let mut edited: Vec<(NodeId, String)> = s
        .cssom
        .edited
        .iter()
        .filter(|n| on(n) && s.doc.is_connected(**n))
        .map(|n| (*n, rules_text(s, *n).to_string()))
        .collect();
    edited.sort_by_key(|(n, _)| n.index());
    let adopted = s.cssom.adopted.get(&NodeId::ROOT);
    SheetTexts {
        edited,
        disabled: s.cssom.disabled.iter().copied().collect(),
        adopted: adopted
            .into_iter()
            .flatten()
            .filter(|n| on(n))
            .map(|n| format!("{}\n", rules_text(s, *n)))
            .collect(),
    }
}

/// As regras de uma folha mudaram.
fn rules_changed(s: &mut State, id: NodeId) {
    s.cssom.edited.insert(id);
    let connected = s.doc.root_of(id) == NodeId::ROOT;
    let mut roots: Vec<NodeId> = s
        .cssom
        .adopted
        .iter()
        .filter(|(_, v)| v.contains(&id))
        .map(|(r, _)| *r)
        .collect();
    if s.doc.in_shadow_tree(id) {
        roots.push(s.doc.root_of(id));
        s.cssom.check.push(id);
        s.sheets_dirty = true;
    }
    if connected || roots.contains(&NodeId::ROOT) {
        s.sheets_dirty = true;
        s.record_mutation(DomMutation::StyleSheets);
    }
    for r in roots {
        if r != NodeId::ROOT {
            sync_shadow(s, r);
        }
    }
}

/// Entrega ao estilo as folhas adotadas por um shadow root
/// (`Document::adopted_css`).
pub(crate) fn sync_shadow(s: &mut State, root: NodeId) {
    let mut css = String::new();
    let adopted = s.cssom.adopted.get(&root).cloned().unwrap_or_default();
    for n in adopted {
        if !s.cssom.disabled.contains(&n) {
            css.push_str(&rules_text(s, n));
            css.push('\n');
        }
    }
    let css = (!css.is_empty()).then(|| std::sync::Arc::<str>::from(css));
    if s.doc.adopted_css(root) != css.as_ref() {
        s.doc.set_adopted_css(root, css);
        if s.doc.is_connected(root) {
            s.record_mutation(DomMutation::StyleSheets);
        }
    }
}

/// Texto da folha de um `<style>`/`<link>` como carregada.
fn source_text(id: NodeId) -> Option<String> {
    let (req, loader) = with(|s| {
        let link = s.doc.element(id).filter(|e| &*e.tag == "link");
        let req = link.and_then(|e| {
            let base = s.base_url();
            let url = crate::url::resolve(&base, e.attr("href")?)?;
            let dest = rush_engine::Destination::Style;
            let mut req = rush_engine::Request::subresource(&url, dest, Some(&base));
            req.asker = rush_engine::asker_of(e, false);
            Some(req)
        });
        (req, s.loader.clone())
    });
    match req {
        // A folha já veio uma vez: sai do cache HTTP.
        Some(req) => {
            let res = loader.request(&req).ok()?;
            res.ok()
                .then(|| rush_engine::decode_text(&res.body, &res.content_type()))
        }
        None => with(|s| (!s.denied.contains(&id)).then(|| s.doc.text_content(id))),
    }
}

fn load_rules(id: NodeId) {
    if with(|s| s.cssom.rules.contains_key(&id)) {
        return;
    }
    let text = source_text(id).unwrap_or_default();
    let rules: Vec<Rc<str>> = split_rules(&text).into_iter().map(Rc::from).collect();
    with(|s| s.cssom.rules.insert(id, rules));
}

/// `N.sheetRules(el)`: textos das regras.
fn sheet_rules(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = this_node(rt, arg(args, 0))?;
    load_rules(id);
    let v = with(|s| s.cssom.rules.get(&id).cloned().unwrap_or_default());
    let vals: Vec<Value> = v.iter().map(|t| js_str(rt, t)).collect();
    Ok(rt.new_array(&vals))
}

/// `N.sheetEdit(el, índice, quantas saem, texto|null)`; índice -1 troca
/// a folha inteira pelo texto.
fn sheet_edit(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = this_node(rt, arg(args, 0))?;
    let at = crate::dom::num_arg(rt, args, 1)?;
    let out = crate::dom::num_arg(rt, args, 2)? as usize;
    let text = opt_str(rt, arg(args, 3))?;
    if at < 0.0 {
        let rules: Vec<Rc<str>> = split_rules(&text.unwrap_or_default())
            .into_iter()
            .filter(|r| !r.starts_with("@import"))
            .map(Rc::from)
            .collect();
        with(|s| s.cssom.rules.insert(id, rules));
    } else {
        load_rules(id);
        with(|s| {
            let v = s.cssom.rules.entry(id).or_default();
            let at = (at as usize).min(v.len());
            let end = (at + out).min(v.len());
            v.splice(at..end, text.map(Rc::from));
        });
    }
    with(|s| rules_changed(s, id));
    Ok(Value::Undefined)
}

fn split_js(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let t = str_arg(rt, args, 0)?;
    let vals: Vec<Value> = split_rules(&t).iter().map(|t| js_str(rt, t)).collect();
    Ok(rt.new_array(&vals))
}

/// `N.sheetState(el)`: 0 sem folha, 1 pronta, 2 de outra origem (mais 4
/// vezes o número da versão do texto).
fn sheet_state(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = this_node(rt, arg(args, 0))?;
    let v = with(|s| {
        let root = s.doc.shadow_including_root(id);
        if !crate::nodes::is_document(s, root) {
            return 0;
        }
        let Some(e) = s.doc.element(id) else { return 0 };
        if &*e.tag == "style" {
            let t = e.attr("type").unwrap_or("").trim();
            let ok = t.is_empty() || t.eq_ignore_ascii_case("text/css");
            let rev = s.cssom.revs.get(&id).copied().unwrap_or(0);
            return if ok { 1 + 4 * rev } else { 0 };
        }
        if !is_stylesheet_link(&s.doc, id) || e.attr("disabled").is_some() {
            return 0;
        }
        let Some(u) = e
            .attr("href")
            .and_then(|h| crate::url::resolve(&s.base_url(), h))
        else {
            return 0;
        };
        let base = s.initial_links.iter().any(|(n, x)| *n == id && *x == u)
            && s.base_nodes.get(&id).map_or(true, |r| r.1 > r.0);
        if !base && !s.sheet_cache.contains_key(&url_key(&u)) {
            return 0;
        }
        let same = rush_engine::same_origin(&u, &s.url.href());
        let cors = e.attr("crossorigin").is_some();
        if same || cors {
            1
        } else {
            2
        }
    });
    Ok(Value::Number(v as f64))
}

fn sheet_disable(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = this_node(rt, arg(args, 0))?;
    let on = rt_bool(rt, arg(args, 1));
    with(|s| {
        let changed = if on {
            s.cssom.disabled.insert(id)
        } else {
            s.cssom.disabled.remove(&id)
        };
        if changed {
            let was = s.cssom.edited.contains(&id);
            rules_changed(s, id);
            if !was {
                s.cssom.edited.remove(&id);
            }
        }
    });
    Ok(Value::Undefined)
}

/// `N.adoptSheets(raiz, [style...])`.
fn adopt_sheets(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let root = this_node(rt, arg(args, 0))?;
    let nodes: Vec<NodeId> = E::array_values(rt, arg(args, 1))
        .into_iter()
        .filter_map(|v| node_of(rt, v))
        .collect();
    with(|s| {
        s.cssom.adopted.insert(root, nodes);
        if root == NodeId::ROOT {
            s.sheets_dirty = true;
            s.record_mutation(DomMutation::StyleSheets);
        } else {
            sync_shadow(s, root);
        }
    });
    Ok(Value::Undefined)
}

/// `N.watchStyle(el)`: mudanças no `style` de `el` chamam o gancho
/// `ruleStyle` (o `style` de uma regra é o de um elemento destacado).
fn watch_style(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = this_node(rt, arg(args, 0))?;
    with(|s| s.cssom.rule_nodes.insert(id));
    Ok(Value::Undefined)
}

/// `N.rawStyle(el)`: o `style` de `el` guarda descritores, sem conferir.
fn raw_style(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = this_node(rt, arg(args, 0))?;
    with(|s| s.cssom.raw_nodes.insert(id));
    Ok(Value::Undefined)
}

pub(crate) fn install(rt: &mut Runtime, n: Value) {
    for (name, f, len) in [
        ("sheetRules", sheet_rules as rush_js::NativeFn, 1),
        ("sheetEdit", sheet_edit, 4),
        ("cssSplit", split_js, 1),
        ("sheetState", sheet_state, 1),
        ("sheetDisable", sheet_disable, 2),
        ("adoptSheets", adopt_sheets, 2),
        ("watchStyle", watch_style, 1),
        ("rawStyle", raw_style, 1),
    ] {
        rt.define_function(n, name, f, len);
    }
}

/// Torna absolutas as `url()` de uma folha (como o motor faz no
/// carregamento), para que as imagens tenham a mesma chave no layout e na
/// busca.
pub(crate) fn absolutize_urls(sheet: &mut Stylesheet, base: &str, loader: &dyn ResourceLoader) {
    fn walk(vals: &mut [Css], base: &str, loader: &dyn ResourceLoader) {
        for v in vals.iter_mut() {
            let url = match v {
                Css::Url(u) => Some(u.to_string()),
                Css::Func(f, args) if f.eq_ignore_ascii_case("url") => match args.first() {
                    Some(Css::Str(u)) => Some(u.to_string()),
                    _ => None,
                },
                Css::Func(_, args) => {
                    walk(args, base, loader);
                    None
                }
                _ => None,
            };
            if let Some(u) = url {
                if !u.starts_with("data:") {
                    if let Some(abs) = loader.resolve(base, &u) {
                        *v = Css::Url(abs.into());
                    }
                }
            }
        }
    }
    for rule in std::sync::Arc::make_mut(&mut sheet.rules) {
        for d in &mut rule.declarations {
            if d.name.contains("background") || d.name.contains("image") || d.name.starts_with("--")
            {
                walk(&mut d.value, base, loader);
            }
        }
    }
    for ff in &mut sheet.font_faces {
        for s in &mut ff.src {
            if let FontSrc::Url { url, .. } = s {
                if !url.starts_with("data:") {
                    if let Some(abs) = loader.resolve(base, url) {
                        *url = abs.into();
                    }
                }
            }
        }
    }
}
