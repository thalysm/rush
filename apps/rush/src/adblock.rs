//! Bloqueador de anúncios e rastreadores: listas, estado e perguntas.
//!
//! O casamento das regras é do crate `rush-filter`; aqui ficam as listas
//! (baixadas do endereço oficial de cada uma quando a pessoa liga o
//! bloqueador, guardadas em `<perfil>/filters` e atualizadas conforme o
//! `Expires` delas), o nível escolhido, os sites liberados e a contagem por
//! aba. As listas têm licença própria e por isso não vêm no Rush.
//!
//! Tudo é decidido no processo do navegador, com a URL travada no host:
//! - rede: [`check`] antes de cada pedido de página, worker e Service
//!   Worker (`host.rs`), mídia, WebSocket, pop-up e redirecionamentos;
//! - aparência: a página manda as classes e ids que tem (só os hashes) e
//!   recebe a folha de usuário (`filter.*` em `platform.rs`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use rush_engine::{Credentials, Destination};
use rush_filter::{Builder, Engine, Kind, PageFlags, Verdict};
use rush_ipc::PVal;

use crate::internal::AppLoader;
use crate::json::{self, Json};
use crate::notify::{self, Notice};
use crate::settings::{AdblockLevel, Settings};

/// Começo do erro de um pedido bloqueado (o resto é a regra).
pub const BLOCKED: &str = "bloqueado pelo Rush: ";

/// Uma lista conhecida.
pub struct ListDef {
    pub key: &'static str,
    pub name: &'static str,
    pub what: &'static str,
    pub url: &'static str,
    /// Só no nível rigoroso.
    pub strict: bool,
}

pub const LISTS: &[ListDef] = &[
    ListDef {
        key: "easylist",
        name: "EasyList",
        what: "Anúncios",
        url: "https://easylist.to/easylist/easylist.txt",
        strict: false,
    },
    ListDef {
        key: "easyprivacy",
        name: "EasyPrivacy",
        what: "Rastreadores",
        url: "https://easylist.to/easylist/easyprivacy.txt",
        strict: false,
    },
    ListDef {
        key: "easylist-pt",
        name: "EasyList Portuguese",
        what: "Anúncios em sites em português",
        url: "https://easylist-downloads.adblockplus.org/easylistportuguese.txt",
        strict: false,
    },
    ListDef {
        key: "ublock-filters",
        name: "uBlock filters",
        what: "Anúncios (complemento)",
        url: "https://ublockorigin.github.io/uAssets/filters/filters.min.txt",
        strict: false,
    },
    ListDef {
        key: "ublock-privacy",
        name: "uBlock filters – Privacy",
        what: "Rastreadores (complemento)",
        url: "https://ublockorigin.github.io/uAssets/filters/privacy.min.txt",
        strict: false,
    },
    ListDef {
        key: "ublock-quick",
        name: "uBlock filters – Quick fixes",
        what: "Correções recentes",
        url: "https://ublockorigin.github.io/uAssets/filters/quick-fixes.min.txt",
        strict: false,
    },
    ListDef {
        key: "ublock-unbreak",
        name: "uBlock filters – Unbreak",
        what: "Exceções para sites que quebram",
        url: "https://ublockorigin.github.io/uAssets/filters/unbreak.min.txt",
        strict: false,
    },
    ListDef {
        key: "ublock-badware",
        name: "uBlock filters – Badware risks",
        what: "Sites perigosos",
        url: "https://ublockorigin.github.io/uAssets/filters/badware.min.txt",
        strict: true,
    },
    ListDef {
        key: "peter-lowe",
        name: "Peter Lowe’s list",
        what: "Servidores de anúncios e rastreamento",
        url: "https://pgl.yoyo.org/adservers/serverlist.php?hostformat=hosts&showintro=1&mimetype=plaintext",
        strict: true,
    },
    ListDef {
        key: "annoyances",
        name: "Fanboy’s Annoyances",
        what: "Avisos de cookies, redes sociais e incômodos",
        url: "https://easylist.to/easylist/fanboy-annoyance.txt",
        strict: true,
    },
];

/// Uma lista maior que isto não é aceita.
const MAX_LIST: usize = 32 << 20;
/// `!#include` seguidos por lista.
const MAX_INCLUDES: usize = 24;
/// Sem `Expires`: quatro dias. Nunca mais de uma vez a cada 6 horas.
const DEFAULT_EXPIRES_H: u64 = 96;
const MIN_EXPIRES_H: u64 = 6;
/// Depois de uma falha, a próxima tentativa.
const RETRY: Duration = Duration::from_secs(15 * 60);
/// Quanto os primeiros pedidos esperam pelas listas guardadas.
const FIRST_WAIT: Duration = Duration::from_secs(3);

/// O que vale agora (vem das configurações).
#[derive(Clone, Debug, Default, PartialEq)]
struct Config {
    level: Option<AdblockLevel>,
    custom: Vec<String>,
    /// Domínios registráveis onde o bloqueador não age.
    off: Vec<String>,
}

impl Config {
    fn on(&self) -> bool {
        self.level.is_some_and(|l| l != AdblockLevel::Off)
    }

    /// Listas do nível, na ordem: (chave, nome, endereço).
    fn wanted(&self) -> Vec<(String, String, String)> {
        if !self.on() {
            return Vec::new();
        }
        let strict = self.level == Some(AdblockLevel::Strict);
        LISTS
            .iter()
            .filter(|l| strict || !l.strict)
            .map(|l| (l.key.to_string(), l.name.to_string(), l.url.to_string()))
            .chain(
                self.custom
                    .iter()
                    .map(|u| (custom_key(u), u.clone(), u.clone())),
            )
            .collect()
    }
}

/// Nome do arquivo de uma lista por endereço.
fn custom_key(url: &str) -> String {
    let h = url.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    });
    format!("url-{h:016x}")
}

/// O que se sabe de uma lista guardada (`filters/index.json`).
#[derive(Clone, Debug, Default, PartialEq)]
struct Meta {
    fetched: u64,
    expires_h: u64,
    title: String,
    error: Option<String>,
}

#[derive(Default)]
struct Status {
    /// A primeira montagem depois de ligar (ou trocar de nível) terminou.
    ready: bool,
    downloading: bool,
    lists: HashMap<String, Meta>,
    build_ms: u32,
}

struct State {
    cfg: RwLock<Config>,
    engine: RwLock<Option<Arc<Engine>>>,
    /// Muda a cada motor novo ou configuração nova.
    generation: AtomicU64,
    status: Mutex<Status>,
    cv: Condvar,
    /// Pedido de atualização de todas as listas agora.
    refresh: AtomicBool,
    pages: Mutex<HashMap<u64, Tab>>,
    /// Processos de quadro (`<iframe>`): o da aba e o endereço da página.
    frames: Mutex<HashMap<u64, (u64, String)>>,
    started: OnceLock<()>,
}

/// O documento de um processo de página.
#[derive(Default)]
struct Tab {
    url: String,
    host: String,
    site: String,
    count: u32,
    /// Exceções de página e site liberado, da geração em que foram lidas.
    rules: Option<(u64, PageFlags, bool)>,
    /// Últimos pedidos bloqueados (host e regra), para o painel.
    last: Vec<(String, String)>,
}

fn st() -> &'static State {
    static S: OnceLock<State> = OnceLock::new();
    S.get_or_init(|| State {
        cfg: RwLock::default(),
        engine: RwLock::default(),
        generation: AtomicU64::new(1),
        status: Mutex::default(),
        cv: Condvar::new(),
        refresh: AtomicBool::new(false),
        pages: Mutex::default(),
        frames: Mutex::default(),
        started: OnceLock::new(),
    })
}

fn config() -> Config {
    st().cfg.read().map(|c| c.clone()).unwrap_or_default()
}

fn dir() -> Option<PathBuf> {
    crate::internal::profile_dir().map(|p| p.join("filters"))
}

// -------------------------------------------------------------- ligar

/// Configurações novas (ou o início do navegador).
pub fn apply(s: &Settings, loader: &AppLoader) {
    let p = &s.privacy;
    let new = Config {
        level: Some(p.adblock),
        custom: p.adblock_lists.clone(),
        off: p.adblock_off_sites.clone(),
    };
    let old = config();
    if new == old {
        return;
    }
    let same_lists = new.level == old.level && new.custom == old.custom;
    let on = new.on();
    if let Ok(mut c) = st().cfg.write() {
        *c = new;
    }
    st().generation.fetch_add(1, Ordering::Release);
    if same_lists {
        return;
    }
    if !on {
        if let Ok(mut e) = st().engine.write() {
            *e = None;
        }
    }
    if let Ok(mut s) = st().status.lock() {
        s.ready = !on;
        st().cv.notify_all();
    }
    if on {
        start(loader.clone());
    }
}

/// Busca as listas de novo, mesmo as que ainda valem.
pub fn refresh_now() {
    st().refresh.store(true, Ordering::Release);
    st().cv.notify_all();
}

/// A thread que monta o motor e mantém as listas em dia.
fn start(loader: AppLoader) {
    st().started.get_or_init(|| {
        // Redirecionamentos passam pelas mesmas regras que o pedido.
        loader.net.set_redirect_check(|req| {
            let page = req.referrer.as_deref().or(req.origin.as_deref());
            // Num quadro, a primeira parte é a página de cima.
            let top = req.top_site.as_deref().filter(|t| t.starts_with("http"));
            match top.or(page) {
                Some(d) if req.destination != Destination::Document => {
                    match verdict(d, &req.url, kind_of(req.destination)) {
                        Some(rule) => Err(format!("{BLOCKED}{rule}")),
                        None => Ok(()),
                    }
                }
                _ => Ok(()),
            }
        });
        let _ = std::thread::Builder::new()
            .name("rush-filtros".into())
            .spawn(move || maintain(&loader));
    });
}

fn maintain(loader: &AppLoader) {
    let dir = dir();
    // Sem perfil, as listas ficam só na memória.
    let mut texts: HashMap<String, String> = HashMap::new();
    let mut built: Option<Vec<String>> = None;
    loop {
        let cfg = config();
        let wanted = cfg.wanted();
        let keys: Vec<String> = wanted.iter().map(|w| w.0.clone()).collect();
        if let (Some(d), Ok(mut s)) = (&dir, st().status.lock()) {
            if s.lists.is_empty() {
                s.lists = read_index(d);
            }
        }
        if cfg.on() && built.as_ref() != Some(&keys) {
            build(&keys, dir.as_deref(), &texts);
            built = Some(keys.clone());
        }
        if !cfg.on() {
            built = None;
        }
        // Só com o bloqueador ligado: desligado, nada é baixado.
        let forced = st().refresh.swap(false, Ordering::AcqRel);
        let now = json::now_secs();
        let mut new_text = false;
        let mut failed = false;
        for (key, _, url) in &wanted {
            let due = {
                let s = st().status.lock();
                let m = s.ok().and_then(|s| s.lists.get(key).cloned());
                let present = match &dir {
                    Some(d) => d.join(format!("{key}.txt")).is_file(),
                    None => texts.contains_key(key),
                };
                forced || !present || m.map_or(true, |m| stale(&m, now))
            };
            if !due || config().wanted().iter().all(|w| w.0 != *key) {
                continue;
            }
            set_downloading(true);
            match download(loader, url) {
                Ok(text) => {
                    let info = rush_filter::list_info(&text);
                    let meta = Meta {
                        fetched: now,
                        expires_h: info.expires_hours.map_or(DEFAULT_EXPIRES_H, u64::from),
                        title: info.title.unwrap_or_default(),
                        error: None,
                    };
                    let stored = match &dir {
                        Some(d) => write_list(d, key, &text),
                        None => {
                            texts.insert(key.clone(), text);
                            Ok(())
                        }
                    };
                    new_text |= stored.is_ok();
                    set_meta(key, meta);
                }
                Err(e) => {
                    failed = true;
                    if let Ok(mut s) = st().status.lock() {
                        s.lists.entry(key.clone()).or_default().error = Some(e);
                    }
                }
            }
            changed();
        }
        set_downloading(false);
        if new_text {
            if let (Some(d), Ok(s)) = (&dir, st().status.lock()) {
                write_index(d, &s.lists);
            }
            build(&keys, dir.as_deref(), &texts);
        }
        // Dorme até as configurações mudarem ou passar o prazo.
        let nap = if failed {
            RETRY
        } else {
            Duration::from_secs(3600)
        };
        let until = Instant::now() + nap;
        let Ok(mut s) = st().status.lock() else {
            return;
        };
        while Instant::now() < until
            && config().wanted() == wanted
            && !st().refresh.load(Ordering::Acquire)
        {
            let left = until.saturating_duration_since(Instant::now());
            s = match st().cv.wait_timeout(s, left.min(Duration::from_secs(600))) {
                Ok((s, _)) => s,
                Err(_) => return,
            };
        }
    }
}

fn stale(m: &Meta, now: u64) -> bool {
    let h = m.expires_h.clamp(MIN_EXPIRES_H, 24 * 30);
    m.fetched == 0 || now < m.fetched || now - m.fetched > h * 3600
}

fn set_downloading(on: bool) {
    if let Ok(mut s) = st().status.lock() {
        s.downloading = on;
    }
}

fn set_meta(key: &str, m: Meta) {
    if let Ok(mut s) = st().status.lock() {
        s.lists.insert(key.to_string(), m);
    }
}

/// Monta o motor com as listas presentes e o põe no lugar do anterior.
fn build(keys: &[String], dir: Option<&Path>, texts: &HashMap<String, String>) {
    let t = Instant::now();
    let mut b = Builder::new();
    let mut any = false;
    for k in keys {
        let disk;
        let text = match (texts.get(k), dir) {
            (Some(t), _) => t.as_str(),
            (None, Some(d)) => match std::fs::read(d.join(format!("{k}.txt"))) {
                Ok(bytes) if bytes.len() <= MAX_LIST => {
                    disk = String::from_utf8_lossy(&bytes).into_owned();
                    disk.as_str()
                }
                _ => continue,
            },
            _ => continue,
        };
        any = true;
        b.add_list(text);
    }
    let engine = any.then(|| Arc::new(b.build()));
    if !config().on() {
        return;
    }
    if let Ok(mut e) = st().engine.write() {
        *e = engine;
    }
    st().generation.fetch_add(1, Ordering::Release);
    if let Ok(mut s) = st().status.lock() {
        s.ready = true;
        s.build_ms = t.elapsed().as_millis() as u32;
        st().cv.notify_all();
    }
    changed();
}

// ------------------------------------------------------------- arquivos

fn read_index(dir: &Path) -> HashMap<String, Meta> {
    let mut out = HashMap::new();
    if let Some(Json::Obj(m)) = json::read_file(&dir.join("index.json")) {
        for (k, v) in m {
            out.insert(
                k,
                Meta {
                    fetched: v.u64("fetched").unwrap_or(0),
                    expires_h: v.u64("expires_h").unwrap_or(DEFAULT_EXPIRES_H),
                    title: v.get_str("title").unwrap_or("").to_string(),
                    error: None,
                },
            );
        }
    }
    out
}

fn write_index(dir: &Path, lists: &HashMap<String, Meta>) {
    let mut keys: Vec<&String> = lists.keys().collect();
    keys.sort();
    let mut o = Json::obj();
    for k in keys {
        let m = &lists[k];
        if m.fetched == 0 {
            continue;
        }
        o.set(
            k,
            Json::obj()
                .with("fetched", m.fetched)
                .with("expires_h", m.expires_h)
                .with("title", m.title.as_str()),
        );
    }
    if let Err(e) = json::write_atomic(&dir.join("index.json"), &o.to_pretty()) {
        eprintln!("rush: índice das listas de bloqueio: {e}");
    }
}

fn write_list(dir: &Path, key: &str, text: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    json::write_atomic(&dir.join(format!("{key}.txt")), text)
}

/// Baixa uma lista (e as partes que ela inclui). O texto é só dado: nada
/// dele é executado, e o que não parece uma lista é recusado.
fn download(loader: &AppLoader, url: &str) -> Result<String, String> {
    let mut text = fetch_text(loader, url)?;
    let mut queue = includes(&text, url, loader);
    let mut done = 0;
    while let Some(u) = queue.pop() {
        done += 1;
        if done > MAX_INCLUDES {
            break;
        }
        if let Ok(part) = fetch_text(loader, &u) {
            queue.extend(includes(&part, &u, loader));
            text.push('\n');
            text.push_str(&part);
        }
        if text.len() > MAX_LIST {
            return Err("lista grande demais".into());
        }
    }
    Ok(text)
}

/// Partes incluídas, só da mesma origem da lista.
fn includes(text: &str, base: &str, loader: &AppLoader) -> Vec<String> {
    use rush_engine::ResourceLoader;
    text.lines()
        .filter_map(|l| l.strip_prefix("!#include "))
        .filter_map(|f| loader.resolve(base, f.trim()))
        .filter(|u| rush_engine::same_origin(u, base))
        .collect()
}

fn fetch_text(loader: &AppLoader, url: &str) -> Result<String, String> {
    use rush_engine::ResourceLoader;
    let mut req = rush_engine::Request::get(url);
    req.destination = Destination::Other;
    req.credentials = Credentials::Omit;
    req.cache = rush_engine::CacheMode::NoCache;
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| loader.request(&req)))
        .unwrap_or_else(|_| Err("falha interna da rede".into()))?;
    if !(200..300).contains(&r.status) {
        return Err(format!("o servidor respondeu {}", r.status));
    }
    if r.body.len() > MAX_LIST {
        return Err("lista grande demais".into());
    }
    let text = String::from_utf8_lossy(&r.body).into_owned();
    if !rush_filter::list_info(&text).valid {
        return Err("o endereço não devolveu uma lista de filtros".into());
    }
    Ok(text)
}

// ------------------------------------------------------------ perguntas

/// O motor, esperando a primeira montagem se as listas estão no disco.
fn engine() -> Option<Arc<Engine>> {
    {
        let mut s = st().status.lock().ok()?;
        let until = Instant::now() + FIRST_WAIT;
        while !s.ready && config().on() && Instant::now() < until {
            let left = until.saturating_duration_since(Instant::now());
            s = st().cv.wait_timeout(s, left).ok()?.0;
        }
    }
    st().engine.read().ok()?.clone()
}

/// Uma decisão agora não espera pelas listas?
pub fn ready() -> bool {
    !enabled() || st().status.lock().is_ok_and(|s| s.ready)
}

/// Ligado (sem esperar nada)?
pub fn enabled() -> bool {
    config().on()
}

/// Host de uma URL, sem porta nem credenciais, em minúsculas.
pub fn host_of(url: &str) -> String {
    let rest = url.split_once("://").map_or("", |p| p.1);
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let auth = rest[..end].rsplit_once('@').map_or(&rest[..end], |p| p.1);
    let host = if auth.starts_with('[') {
        auth.split_inclusive(']').next().unwrap_or(auth)
    } else {
        auth.split(':').next().unwrap_or(auth)
    };
    host.to_ascii_lowercase()
}

/// Domínio registrável de uma URL: a unidade do "desligar neste site".
pub fn site_of(url: &str) -> String {
    rush_net::registrable_domain(&host_of(url))
}

/// O bloqueador age neste site?
pub fn active_on(url: &str) -> bool {
    let c = config();
    c.on() && url.starts_with("http") && !c.off.contains(&site_of(url))
}

fn kind_of(d: Destination) -> Kind {
    match d {
        Destination::Document => Kind::Document,
        Destination::Iframe => Kind::Frame,
        Destination::Style => Kind::Style,
        Destination::Script => Kind::Script,
        Destination::Font => Kind::Font,
        Destination::Image => Kind::Image,
        Destination::Fetch | Destination::EventSource => Kind::Xhr,
        Destination::Other => Kind::Other,
    }
}

/// Exceções da página e site liberado, para a geração atual.
fn page_rules(e: &Engine, url: &str, host: &str, site: &str) -> (PageFlags, bool) {
    let off = !url.starts_with("http") || config().off.iter().any(|s| s == site);
    (e.page_flags(url, host, site), off)
}

fn decide(
    e: &Engine,
    (flags, off): (PageFlags, bool),
    doc: (&str, &str),
    url: &str,
    kind: Kind,
) -> Option<String> {
    if off || flags.allow_all {
        return None;
    }
    let host = host_of(url);
    let site = rush_net::registrable_domain(&host);
    match e.check(&rush_filter::Request {
        url,
        host: &host,
        site: &site,
        kind,
        source_host: doc.0,
        source_site: doc.1,
        no_generic: flags.no_generic_block,
    }) {
        Verdict::Block(n) => Some(e.rule_text(n)),
        _ => None,
    }
}

/// O processo `id` mostra um quadro da página `top`, da aba do processo
/// `tab`: a primeira parte dos pedidos é a página (com o que se decidiu para
/// ela: site liberado, exceções), e o que for bloqueado conta nela.
pub fn frame_of(id: u64, tab: u64, top: &str) {
    if let Ok(mut f) = st().frames.lock() {
        f.insert(id, (tab, top.to_string()));
    }
}

fn outer(id: u64) -> Option<(u64, String)> {
    st().frames.lock().ok()?.get(&id).cloned()
}

/// O bloqueador age no documento `url` do processo `id`?
pub fn applies(id: u64, url: &str) -> bool {
    active_on(url) && outer(id).map_or(true, |(_, top)| page_allows(&top))
}

/// Nem o usuário nem uma exceção de documento liberou a página `top`. (Uma
/// página local, como `file:`, não libera os quadros dela.)
fn page_allows(top: &str) -> bool {
    if !top.starts_with("http") {
        return true;
    }
    let host = host_of(top);
    let site = rush_net::registrable_domain(&host);
    !config().off.contains(&site)
        && !engine().is_some_and(|e| e.page_flags(top, &host, &site).allow_all)
}

/// A regra que bloqueia `url` pedida por `document`, sem contar.
fn verdict(document: &str, url: &str, kind: Kind) -> Option<String> {
    if !enabled() || !document.starts_with("http") {
        return None;
    }
    let e = engine()?;
    let host = host_of(document);
    let site = rush_net::registrable_domain(&host);
    let rules = page_rules(&e, document, &host, &site);
    decide(&e, rules, (&host, &site), url, kind)
}

/// Decide um pedido do processo `id` (documento em `lock`): `Err` com a
/// regra se ele não deve sair para a rede. Conta na aba.
pub fn check(id: u64, lock: Option<&str>, url: &str, kind: Kind) -> Result<(), String> {
    let top = outer(id).map(|(_, top)| top);
    let web = |d: &&str| d.starts_with("http");
    let Some(doc) = top.as_deref().filter(web).or(lock.filter(web)) else {
        return Ok(());
    };
    if !enabled() || !(url.starts_with("http") || url.starts_with("ws")) {
        return Ok(());
    }
    let Some(e) = engine() else { return Ok(()) };
    let gen = st().generation.load(Ordering::Acquire);
    // As exceções da página ficam guardadas: uma consulta por documento.
    let (rules, host, site) = {
        let Ok(mut pages) = st().pages.lock() else {
            return Ok(());
        };
        let t = pages.entry(id).or_default();
        if t.url != doc {
            t.host = host_of(doc);
            t.site = rush_net::registrable_domain(&t.host);
            t.url = doc.to_string();
            t.rules = None;
        }
        let rules = match t.rules {
            Some((g, f, off)) if g == gen => (f, off),
            _ => {
                let r = page_rules(&e, doc, &t.host, &t.site);
                t.rules = Some((gen, r.0, r.1));
                r
            }
        };
        (rules, t.host.clone(), t.site.clone())
    };
    match decide(&e, rules, (&host, &site), url, kind) {
        Some(rule) => {
            count(id, url, &rule);
            Err(format!("{BLOCKED}{rule}"))
        }
        None => Ok(()),
    }
}

/// [`check`] de um pedido de rede da página.
pub fn check_request(
    id: u64,
    lock: Option<&str>,
    req: rush_engine::Request,
) -> Result<rush_engine::Request, (Box<rush_engine::Request>, String)> {
    match check(id, lock, &req.url, kind_of(req.destination)) {
        Ok(()) => Ok(req),
        Err(e) => Err((Box::new(req), e)),
    }
}

/// O bloqueador recusaria este pedido da página `doc`? Só consulta: nada é
/// contado.
pub fn would_block(doc: &str, url: &str, dest: rush_engine::Destination) -> bool {
    if !enabled() {
        return false;
    }
    let Some(e) = engine() else { return false };
    let host = host_of(doc);
    let site = rush_net::registrable_domain(&host);
    let rules = page_rules(&e, doc, &host, &site);
    decide(&e, rules, (&host, &site), url, kind_of(dest)).is_some()
}

/// Mais um bloqueado na aba (também para os redirecionamentos, que a rede
/// recusa por conta própria).
pub fn count(id: u64, url: &str, rule: &str) {
    let id = outer(id).map_or(id, |(tab, _)| tab);
    if let Ok(mut p) = st().pages.lock() {
        let t = p.entry(id).or_default();
        t.count = t.count.saturating_add(1);
        if t.last.len() < 200 {
            t.last.push((host_of(url), rule.to_string()));
        }
    }
    changed();
}

/// Documento novo no processo `id`: a contagem recomeça.
pub fn page_started(id: u64) {
    if let Ok(mut p) = st().pages.lock() {
        p.remove(&id);
    }
}

/// O processo acabou.
pub fn page_gone(id: u64) {
    page_started(id);
    if let Ok(mut f) = st().frames.lock() {
        f.remove(&id);
    }
}

/// Pedidos bloqueados no documento do processo `id`.
pub fn blocked(id: u64) -> u32 {
    st().pages
        .lock()
        .ok()
        .and_then(|p| p.get(&id).map(|t| t.count))
        .unwrap_or(0)
}

/// Os servidores bloqueados na página e quantas vezes, do mais repetido.
pub fn blocked_hosts(id: u64) -> Vec<(String, u32)> {
    let mut m: HashMap<String, u32> = HashMap::new();
    if let Ok(p) = st().pages.lock() {
        for (h, _) in p.get(&id).map_or(&[][..], |t| &t.last) {
            *m.entry(h.clone()).or_default() += 1;
        }
    }
    let mut v: Vec<(String, u32)> = m.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    v
}

/// `filter.page` e `filter.more` da porta de plataforma: a folha de usuário
/// de um documento. `args[0]` são os hashes das classes e ids (`u32` LE).
/// Devolve o texto CSS, ou nulo se o bloqueador não age na página.
pub fn cosmetics(url: &str, method: &str, args: &PVal) -> PVal {
    if !enabled() || !url.starts_with("http") {
        return PVal::Null;
    }
    let Some(e) = engine() else {
        return PVal::Null;
    };
    let host = host_of(url);
    let site = rush_net::registrable_domain(&host);
    let (flags, off) = page_rules(&e, url, &host, &site);
    if off || flags.allow_all || flags.no_cosmetic {
        return PVal::Null;
    }
    let keys: Vec<u32> = args
        .at(0)
        .as_bytes()
        .unwrap_or(&[])
        .chunks_exact(4)
        .take(100_000)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    let mut css = if method == "filter.page" {
        e.specific_css(&host, &site, flags)
    } else {
        String::new()
    };
    css.push_str(&e.generic_css(&host, &site, flags, &keys));
    PVal::Str(css)
}

// ------------------------------------------------------------- interface

/// Já há um aviso a caminho da janela: uma página bloqueia dezenas de
/// pedidos de uma vez e um redesenho mostra todos.
static NOTIFIED: AtomicBool = AtomicBool::new(false);

fn changed() {
    if !NOTIFIED.swap(true, Ordering::AcqRel) {
        notify::send(Notice::Adblock);
    }
}

/// A janela recebeu o aviso.
pub fn notice_seen() {
    NOTIFIED.store(false, Ordering::Release);
}

/// Estado das listas para `about:settings` e o painel.
pub fn status_json() -> Json {
    let cfg = config();
    let stats = st()
        .engine
        .read()
        .ok()
        .and_then(|e| e.as_ref().map(|e| e.stats()));
    let mut o = Json::obj();
    let mut lists = Vec::new();
    if let Ok(s) = st().status.lock() {
        o.set("downloading", Json::Bool(s.downloading));
        o.set("ready", Json::Bool(s.ready));
        o.set("buildMs", Json::from(u64::from(s.build_ms)));
        for (key, name, url) in cfg.wanted() {
            let def = LISTS.iter().find(|l| l.key == key);
            let m = s.lists.get(&key).cloned().unwrap_or_default();
            let mut l = Json::obj()
                .with(
                    "name",
                    if def.is_some() || m.title.is_empty() {
                        name
                    } else {
                        m.title
                    },
                )
                .with("what", def.map_or("Lista adicionada por você", |d| d.what))
                .with("url", url)
                .with("updated", m.fetched);
            if let Some(e) = m.error {
                l.put("error", e);
            }
            lists.push(l);
        }
    }
    o.set("lists", Json::Arr(lists));
    if let Some(s) = stats {
        o.put("network", s.network as u64);
        o.put("cosmetic", s.cosmetic as u64);
        o.put("skipped", s.skipped as u64);
        o.put("bytes", s.bytes as u64);
    }
    o
}

/// Liga ou desliga o bloqueador no site de `url` (fica nas configurações).
pub fn toggle_site(url: &str) {
    let site = site_of(url);
    if site.is_empty() {
        return;
    }
    crate::settings::store().update(|s| {
        let l = &mut s.privacy.adblock_off_sites;
        if let Some(i) = l.iter().position(|x| *x == site) {
            l.remove(i);
        } else {
            l.push(site);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_and_sites() {
        assert_eq!(
            host_of("https://u:p@Ads.Exemplo.com.br:8443/x?y"),
            "ads.exemplo.com.br"
        );
        assert_eq!(host_of("https://[::1]:80/"), "[::1]");
        assert_eq!(host_of("wss://a.b/c"), "a.b");
        assert_eq!(host_of("about:home"), "");
        assert_eq!(site_of("https://ads.exemplo.com.br/x"), "exemplo.com.br");
    }

    #[test]
    fn levels_choose_lists() {
        let mut c = Config {
            level: Some(AdblockLevel::Off),
            custom: vec!["https://a.test/l.txt".into()],
            off: Vec::new(),
        };
        assert!(c.wanted().is_empty());
        c.level = Some(AdblockLevel::Standard);
        let std = c.wanted().len();
        assert!(c.wanted().iter().any(|l| l.0 == "easylist"));
        assert!(c.wanted().iter().all(|l| l.0 != "annoyances"));
        assert_eq!(c.wanted().last().unwrap().2, "https://a.test/l.txt");
        c.level = Some(AdblockLevel::Strict);
        assert!(c.wanted().len() > std);
        // Chave de arquivo sem nada do endereço (nem barras).
        assert!(custom_key("../../x")
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-'));
    }

    #[test]
    fn staleness_follows_expires() {
        let m = |fetched, expires_h| Meta {
            fetched,
            expires_h,
            ..Meta::default()
        };
        assert!(stale(&m(0, 96), 1_000_000));
        assert!(!stale(&m(1_000_000, 96), 1_000_000 + 95 * 3600));
        assert!(stale(&m(1_000_000, 96), 1_000_000 + 97 * 3600));
        // `Expires: 1 hour` não vira um pedido por hora.
        assert!(!stale(&m(1_000_000, 1), 1_000_000 + 2 * 3600));
        // Relógio que andou para trás.
        assert!(stale(&m(2_000_000, 96), 1_000_000));
    }

    #[test]
    fn index_round_trips() {
        let d = std::env::temp_dir().join(format!("rush-filtros-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        write_list(&d, "x", "||a.com^").unwrap();
        let mut m = HashMap::new();
        m.insert(
            "x".to_string(),
            Meta {
                fetched: 7,
                expires_h: 24,
                title: "T \"q\"".into(),
                error: None,
            },
        );
        write_index(&d, &m);
        assert_eq!(read_index(&d), m);
        assert_eq!(
            std::fs::read_to_string(d.join("x.txt")).unwrap(),
            "||a.com^"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Do pedido à folha, com um motor montado à mão.
    #[test]
    fn requests_exceptions_and_cosmetics() {
        let mut b = Builder::new();
        b.add_list(
            "||ads.test^\n@@||ok.test^$document\n##.banner\nsite.test##.promo\n@@||semcss.test^$elemhide\n||wid.test^$subdocument\n",
        );
        {
            *st().cfg.write().unwrap() = Config {
                level: Some(AdblockLevel::Standard),
                custom: Vec::new(),
                off: vec!["livre.test".into()],
            };
            *st().engine.write().unwrap() = Some(Arc::new(b.build()));
            st().status.lock().unwrap().ready = true;
            st().generation.fetch_add(1, Ordering::Release);
        }
        let id = 0xAD;
        page_started(id);
        let ad = "https://x.ads.test/a.js";
        let go = |doc: &str| check(id, Some(doc), ad, Kind::Script);
        let e = go("https://site.test/").unwrap_err();
        assert!(e.starts_with(BLOCKED) && e.contains("ads.test"), "{e}");
        assert_eq!(blocked(id), 1);
        assert_eq!(blocked_hosts(id), [("x.ads.test".to_string(), 1)]);
        assert!(go("https://ok.test/").is_ok(), "exceção de documento");
        assert!(go("https://www.livre.test/").is_ok(), "site liberado");
        assert!(go("about:home").is_ok());
        assert!(check(
            id,
            Some("https://site.test/"),
            "https://bom.test/a.js",
            Kind::Script
        )
        .is_ok());
        page_started(id);
        assert_eq!(blocked(id), 0);

        // Um quadro: a primeira parte é a página de cima, e a conta é dela.
        let frame = 0xAE;
        let inner = |top: &str| {
            frame_of(frame, id, top);
            check(frame, Some("https://quadro.test/"), ad, Kind::Script)
        };
        assert!(inner("https://site.test/").is_err());
        assert_eq!((blocked(frame), blocked(id)), (0, 1));
        assert!(inner("https://ok.test/").is_ok(), "exceção da página");
        assert!(inner("https://livre.test/").is_ok(), "página liberada");
        assert!(!applies(frame, "https://quadro.test/"));
        assert!(
            inner("file:///c:/a.html").is_err(),
            "página local: vale o quadro"
        );
        let doc = |k| check(id, Some("https://site.test/"), "https://wid.test/", k);
        assert!(doc(Kind::Frame).is_err() && doc(Kind::Script).is_ok());
        page_gone(frame);
        page_started(id);

        let keys = |k: &[u32]| {
            PVal::list([PVal::Bytes(
                k.iter().flat_map(|k| k.to_le_bytes()).collect(),
            )])
        };
        let b = rush_filter::class_key("banner");
        let css = |url: &str, m: &str, k: &[u32]| {
            cosmetics(url, m, &keys(k)).as_str().map(str::to_string)
        };
        let page = css("https://site.test/", "filter.page", &[]).unwrap();
        assert!(
            page.contains(".promo") && !page.contains(".banner"),
            "{page}"
        );
        let more = css("https://site.test/", "filter.more", &[b]).unwrap();
        assert!(
            more.contains(".banner") && !more.contains(".promo"),
            "{more}"
        );
        assert_eq!(css("https://livre.test/", "filter.page", &[b]), None);
        assert_eq!(css("https://semcss.test/", "filter.page", &[b]), None);
        *st().cfg.write().unwrap() = Config::default();
        assert_eq!(css("https://site.test/", "filter.page", &[b]), None);
        assert!(go("https://site.test/").is_ok());
    }
}
