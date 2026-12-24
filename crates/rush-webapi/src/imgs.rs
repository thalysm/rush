//! `load`, `error`, `complete` e o tamanho natural de cada `<img>`.
//!
//! Quem busca a imagem de um elemento da página é o embutidor, depois do
//! layout (no tamanho em que ela vai aparecer), e conta aqui o que deu
//! ([`settled`]). O resto é buscado aqui, só para os eventos e o tamanho: as
//! fora do documento (`new Image()`) e as que o layout não pede
//! (`display: none`). Nada disso segura a thread da página.

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use rush_dom::{Document, NodeId, NodeMap, NodeSet};
use rush_engine::{Destination, Request, Response};
use rush_layout::{img_density, img_key};

use crate::net::PRIO_SPECULATIVE;
use crate::state::{Purpose, State, Target, Task};

/// Buscas daqui ao mesmo tempo: não podem ocupar toda a fila de rede.
const FLYING: usize = 5;
/// Teto dos arquivos guardados para `drawImage`.
const KEPT_BYTES: usize = 8 << 20;
/// Depois de tantas falhas, repor o mesmo `src` não tenta de novo
/// (`onerror="this.src='reserva.png'"` sem a reserva não teria fim).
const TRIES: u8 = 3;

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Loading,
    /// Tamanho em px da imagem.
    Done(f32, f32),
    Failed,
}

struct Img {
    /// Da chave da imagem; 0: ainda não escolhida (`srcset`, `<picture>`).
    hash: u64,
    phase: Phase,
    /// `loading=lazy`: só carrega quando o embutidor a pedir.
    lazy: bool,
}

/// O que já se sabe de um endereço.
enum Known {
    Size(f32, f32),
    Failed(u8),
}

#[derive(Default)]
pub(crate) struct Imgs {
    /// O embutidor busca as imagens do documento.
    pub embedder: bool,
    map: NodeMap<Img>,
    /// Os que ainda carregam.
    open: NodeSet,
    /// A escolher e pedir no fim da rodada ([`flush`]).
    fresh: Vec<NodeId>,
    known: HashMap<u64, Known>,
    /// Chaves pedidas aqui, sem resposta.
    asked: HashSet<u64>,
    queue: VecDeque<(u64, String)>,
    flying: usize,
    /// Chaves que falharam e que o embutidor deve pedir de novo.
    again: Vec<String>,
    /// Arquivos por URL, para `drawImage` não baixar de novo.
    bytes: HashMap<String, Arc<[u8]>>,
    bytes_len: usize,
}

impl Imgs {
    /// Alguma imagem ainda segura o `load` da janela?
    pub fn blocking(&self) -> bool {
        self.open.iter().any(|n| !self.map[n].lazy)
    }

    pub fn forget(&mut self, id: NodeId) {
        self.map.remove(&id);
        self.open.remove(&id);
    }

    pub fn bytes(&self, url: &str) -> Option<Arc<[u8]>> {
        self.bytes.get(url).cloned()
    }

    /// Imagens que o JS largou e cujo `load`/`error` ainda vai sair.
    pub fn busy(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.open.iter().copied().filter(|n| !self.map[n].lazy)
    }
}

fn hash(key: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut h);
    h.finish().max(1)
}

fn attr<'a>(doc: &'a Document, id: NodeId, name: &str) -> Option<&'a str> {
    doc.element(id)?.attr(name)
}

fn is_lazy(doc: &Document, id: NodeId) -> bool {
    attr(doc, id, "loading").is_some_and(|v| v.trim().eq_ignore_ascii_case("lazy"))
}

fn has_source(doc: &Document, id: NodeId) -> bool {
    attr(doc, id, "src").is_some() || attr(doc, id, "srcset").is_some()
}

/// Os `<img>` do HTML.
pub(crate) fn discover(s: &mut State, nodes: &[NodeId]) {
    for &n in nodes {
        if s.doc.is_tag(n, "img") {
            changed(s, n);
        }
    }
}

/// O elemento entrou no documento.
pub(crate) fn connected(s: &mut State, id: NodeId) {
    match s.imgs.map.get(&id) {
        None => changed(s, id),
        // Agora é o embutidor que busca, ou o `<picture>` mudou.
        Some(i) if i.phase == Phase::Loading => s.imgs.fresh.push(id),
        Some(_) => {}
    }
}

/// `src` ou `srcset` mudou: a carga anterior não conta mais.
pub(crate) fn changed(s: &mut State, id: NodeId) {
    if crate::nodes::document_of(s, id) != NodeId::ROOT {
        return;
    }
    s.tasks.retain(|t| {
        !matches!(t, Task::Event { target: Target::Node(n), kind: "load" | "error", .. } if *n == id)
    });
    let kept = hold_blob(s, id);
    s.imgs.forget(id);
    if !has_source(&s.doc, id) {
        return;
    }
    let lazy = is_lazy(&s.doc, id);
    s.imgs.map.insert(
        id,
        Img {
            hash: 0,
            phase: Phase::Loading,
            lazy,
        },
    );
    s.imgs.open.insert(id);
    if !kept {
        finish(s, id, None);
        return;
    }
    // Só o `src`: uma imagem que já veio antes vale na hora, como a lista de
    // imagens disponíveis do HTML (`complete` logo depois do `src`).
    let doc = &s.doc;
    let simple = attr(doc, id, "srcset").is_none()
        && doc.parent(id).map_or(true, |p| !doc.is_tag(p, "picture"));
    let key = doc.element(id).filter(|_| simple).and_then(img_key);
    if let Some((h, size)) = key.and_then(|k| Some((hash(k), ready(s, k)?))) {
        if let Some(i) = s.imgs.map.get_mut(&id) {
            i.hash = h;
        }
        finish(s, id, Some(size));
        return;
    }
    s.imgs.fresh.push(id);
}

/// O mesmo `src` posto de novo: carrega outra vez.
pub(crate) fn repeated(s: &mut State, id: NodeId) {
    let gave_up = s.imgs.map.get(&id).is_some_and(
        |i| matches!(s.imgs.known.get(&i.hash), Some(Known::Failed(n)) if *n >= TRIES),
    );
    if !gave_up {
        let failed = s
            .imgs
            .map
            .get(&id)
            .is_some_and(|i| i.phase == Phase::Failed);
        changed(s, id);
        if failed && s.doc.is_connected(id) {
            // O embutidor só procura imagens quando algo muda.
            s.record_mutation(crate::state::DomMutation::Attr {
                node: id,
                name: "src".into(),
            });
        }
    }
}

/// `loading` mudou.
pub(crate) fn loading_changed(s: &mut State, id: NodeId) {
    let lazy = is_lazy(&s.doc, id);
    if let Some(i) = s.imgs.map.get_mut(&id) {
        if i.lazy && !lazy && i.phase == Phase::Loading {
            s.imgs.fresh.push(id);
        }
        i.lazy = lazy;
    }
}

/// O tamanho de uma imagem que já chegou.
fn ready(s: &State, key: &str) -> Option<(f32, f32)> {
    if let Some(p) = s.images.get(key) {
        return Some((p.width, p.height));
    }
    match s.imgs.known.get(&hash(key)) {
        Some(Known::Size(w, h)) => Some((*w, *h)),
        _ => None,
    }
}

/// Fim da rodada do JS: escolhe a imagem dos elementos novos e pede as que o
/// embutidor não vai pedir. `moved`: os que trocaram de imagem no `srcset`.
pub(crate) fn flush(s: &mut State, moved: &[NodeId]) {
    for &id in moved {
        let key = s.doc.element(id).and_then(img_key).map(hash);
        let Some(i) = s.imgs.map.get_mut(&id) else {
            continue;
        };
        if i.hash != 0 && Some(i.hash) != key {
            (i.hash, i.phase) = (0, Phase::Loading);
            s.imgs.open.insert(id);
            s.imgs.fresh.push(id);
        }
    }
    for id in std::mem::take(&mut s.imgs.fresh) {
        let Some(i) = s.imgs.map.get_mut(&id) else {
            continue;
        };
        if i.phase != Phase::Loading {
            continue;
        }
        let Some(key) = s.doc.element(id).and_then(img_key).map(str::to_string) else {
            finish(s, id, None);
            continue;
        };
        let (h, lazy) = (hash(&key), i.lazy);
        i.hash = h;
        if let Some(size) = ready(s, &key) {
            finish(s, id, Some(size));
            continue;
        }
        let theirs = s.imgs.embedder && s.doc.is_connected(id);
        if let Some(Known::Failed(n)) = s.imgs.known.get(&h) {
            if *n >= TRIES {
                finish(s, id, None);
                continue;
            }
            if theirs && !s.imgs.again.contains(&key) {
                s.imgs.again.push(key.clone());
            }
        }
        // Fora do documento, a preguiçosa espera entrar.
        if !theirs && !(lazy && s.imgs.embedder) {
            ask(s, h, &key);
        }
    }
}

/// Há algo a fazer em [`flush`]?
pub(crate) fn flushes(s: &State, moved: &[NodeId]) -> bool {
    !s.imgs.fresh.is_empty() || (!moved.is_empty() && !s.imgs.map.is_empty())
}

/// Pede a imagem `key` à rede.
fn ask(s: &mut State, h: u64, key: &str) {
    if !s.imgs.asked.insert(h) {
        return;
    }
    // Estes não passam pela rede, onde a política da página é conferida.
    let local = key.starts_with("data:") || key.starts_with("blob:");
    if local
        && !s
            .policy
            .allows(rush_csp::Kind::Image, key, &Default::default())
    {
        settle(s, h, None);
        return;
    }
    if key.starts_with("data:") {
        let size = rush_engine::decode_data_uri(key).and_then(|(b, ct)| measure(s, &b, &ct));
        settle(s, h, size);
        return;
    }
    let Some(url) = s.loader.resolve(&s.base_url(), key) else {
        settle(s, h, None);
        return;
    };
    if let Some(r) = rush_engine::blob::resource(&url) {
        let size = r.ok().and_then(|r| {
            let size = measure(s, &r.body, &r.content_type)?;
            keep(s, url, r.body);
            Some(size)
        });
        settle(s, h, size);
        return;
    }
    s.imgs.queue.push_back((h, url));
    next(s);
}

fn next(s: &mut State) {
    while s.imgs.flying < FLYING {
        let Some((h, url)) = s.imgs.queue.pop_front() else {
            return;
        };
        let page = s.url.href();
        let req = Request::subresource(&url, Destination::Image, Some(&page));
        s.imgs.flying += 1;
        s.send(req, PRIO_SPECULATIVE, Purpose::Image(h, url));
    }
}

fn measure(s: &State, bytes: &[u8], ct: &str) -> Option<(f32, f32)> {
    rush_engine::image_size(bytes, ct, s.webgl.decoder.as_deref())
}

fn keep(s: &mut State, url: String, body: Vec<u8>) {
    if body.len() > KEPT_BYTES {
        return;
    }
    if s.imgs.bytes_len + body.len() > KEPT_BYTES {
        s.imgs.bytes.clear();
        s.imgs.bytes_len = 0;
    }
    s.imgs.bytes_len += body.len();
    s.imgs.bytes.insert(url, body.into());
}

/// Resposta de um pedido daqui.
pub(crate) fn on_response(s: &mut State, h: u64, url: String, r: Result<Response, String>) {
    s.imgs.flying = s.imgs.flying.saturating_sub(1);
    let size = r.ok().filter(Response::ok).and_then(|r| {
        let size = measure(s, &r.body, &r.content_type())?;
        keep(s, url, r.body);
        Some(size)
    });
    settle(s, h, size);
    next(s);
}

fn settle(s: &mut State, h: u64, size: Option<(f32, f32)>) {
    s.imgs.asked.remove(&h);
    let known = match (size, s.imgs.known.get(&h)) {
        (Some((w, h)), _) => Known::Size(w, h),
        // Já veio uma vez: uma falha depois não desfaz.
        (None, Some(Known::Size(..))) => return,
        (None, Some(Known::Failed(n))) => Known::Failed(n.saturating_add(1)),
        (None, None) => Known::Failed(1),
    };
    s.imgs.known.insert(h, known);
    let mut done: Vec<NodeId> = s.imgs.open.iter().copied().collect();
    done.retain(|n| s.imgs.map[n].hash == h);
    done.sort_unstable();
    for id in done {
        finish(s, id, size);
    }
}

/// A carga de um elemento acabou.
fn finish(s: &mut State, id: NodeId, size: Option<(f32, f32)>) {
    s.imgs.open.remove(&id);
    if let Some(i) = s.imgs.map.get_mut(&id) {
        i.phase = size.map_or(Phase::Failed, |(w, h)| Phase::Done(w, h));
    }
    s.tasks.push_back(Task::Event {
        target: Target::Node(id),
        kind: if size.is_some() { "load" } else { "error" },
        bubbles: false,
    });
}

/// O embutidor terminou de buscar estas (chave e tamanho; `None`: falhou).
pub(crate) fn settled(s: &mut State, got: &[(String, Option<(f32, f32)>)]) {
    for (key, size) in got {
        settle(s, hash(key), *size);
    }
}

/// O embutidor pediu as imagens que o layout usa; `requested` são todas as
/// chaves que ele já pediu. Busca aqui as que ficaram de fora.
pub(crate) fn wanted(s: &mut State, requested: &HashSet<String>) {
    let waiting: Vec<NodeId> = s.imgs.open.iter().copied().collect();
    for id in waiting {
        let Some(key) = s.doc.element(id).and_then(img_key) else {
            continue;
        };
        let i = &s.imgs.map[&id];
        if i.hash == 0 || i.lazy || s.imgs.asked.contains(&i.hash) || requested.contains(key) {
            continue;
        }
        let (h, key) = (i.hash, key.to_string());
        ask(s, h, &key);
    }
}

/// Chaves que o embutidor deve esquecer que já pediu.
pub(crate) fn take_again(s: &mut State) -> Vec<String> {
    std::mem::take(&mut s.imgs.again)
}

/// O elemento de um HTML que ainda não entrou no documento não passou por
/// [`changed`]: a carga começa quando perguntam.
fn ensure(s: &mut State, id: NodeId) {
    if !s.imgs.map.contains_key(&id) && has_source(&s.doc, id) {
        changed(s, id);
    }
}

/// 0: sem imagem; 1: carregando; 2: pronta; 3: falhou.
pub(crate) fn state_of(s: &mut State, id: NodeId) -> u8 {
    ensure(s, id);
    match s.imgs.map.get(&id).map(|i| i.phase) {
        None => 0,
        Some(Phase::Loading) => 1,
        Some(Phase::Done(..)) => 2,
        Some(Phase::Failed) => 3,
    }
}

/// `naturalWidth` × `naturalHeight`.
pub(crate) fn natural(s: &mut State, id: NodeId) -> Option<(u32, u32)> {
    ensure(s, id);
    let e = s.doc.element(id)?;
    let known = img_key(e).and_then(|k| s.images.get(k));
    let (w, h) = match (known, s.imgs.map.get(&id).map(|i| i.phase)) {
        (Some(p), _) => (p.width, p.height),
        (None, Some(Phase::Done(w, h))) => (w, h),
        _ => return None,
    };
    let d = img_density(e);
    Some(((w / d).round() as u32, (h / d).round() as u32))
}

/// O `<img>` aponta para uma `blob:`: segura os bytes enquanto ela for o
/// `src` dele. `false`: a URL já foi revogada ou o blob está vazio.
fn hold_blob(s: &mut State, id: NodeId) -> bool {
    let url = attr(&s.doc, id, "src")
        .map(str::trim)
        .filter(|u| u.starts_with("blob:"))
        .map(|u| u.split('#').next().unwrap_or(u).to_string());
    let Some(url) = url else {
        s.img_blobs.remove(&id);
        return true;
    };
    if s.img_blobs.get(&id).is_some_and(|h| h.url() == url) {
        return true;
    }
    let full = rush_engine::blob::get(&url).is_some_and(|b| !b.bytes.is_empty());
    match rush_engine::blob::hold(&url).filter(|_| full) {
        Some(h) => {
            s.img_blobs.insert(id, h);
            true
        }
        None => {
            s.img_blobs.remove(&id);
            false
        }
    }
}
