//! Service Workers do lado do navegador.
//!
//! - Registro por (origem, escopo), persistido no perfil
//!   (`<perfil>/service-workers/registry.bin`, quadros com CRC).
//! - Cada versão roda num renderer próprio (mesma sandbox das páginas),
//!   criado sob demanda e encerrado depois de [`IDLE`] sem uso. O script é
//!   buscado aqui e entregue pronto (`StartServiceWorker`).
//! - Ciclo de vida da especificação: `installing` → `installed`
//!   (`waiting`) → `activating` → `activated`, com `skipWaiting`,
//!   `clients.claim`, atualização comparando o script byte a byte e
//!   `redundant` para versões substituídas.
//! - Interceptação: navegações (thread da navegação) e sub-recursos de
//!   documentos controlados (grupo de rede do host) viram `FetchEvent`. Um
//!   worker que não sobe, cai, não responde a tempo ou falha numa
//!   navegação nunca impede a página de carregar: a busca vai para a rede.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rush_engine::{
    origin_of, CacheMode, Credentials, Destination, RedirectMode, Request, RequestMode,
    ResourceLoader, Response, ResponseType,
};
use rush_ipc::PVal;

use crate::host::{Host, HostEvent, Isolation};
use crate::internal::AppLoader;
use crate::platform;

/// Resposta de uma chamada de plataforma.
type Reply = Box<dyn FnOnce(Result<PVal, String>) + Send>;

/// Worker parado depois deste tempo sem eventos.
const IDLE: Duration = Duration::from_secs(30);
/// Prazo para o script do worker ser avaliado.
const START_TIMEOUT: Duration = Duration::from_secs(10);
/// Prazo de `install`/`activate` (com `waitUntil`).
const LIFECYCLE_TIMEOUT: Duration = Duration::from_secs(60);
/// Prazo da resposta de um `fetch` de navegação; depois, rede.
const NAV_TIMEOUT: Duration = Duration::from_secs(15);
/// Prazo da resposta de um `fetch` de sub-recurso; depois, rede.
const SUB_TIMEOUT: Duration = Duration::from_secs(30);
/// Atualização automática (navegação) no máximo uma vez por dia.
const UPDATE_EVERY: u64 = 24 * 3600;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Installing,
    Installed,
    Activating,
    Activated,
    Redundant,
}

impl State {
    fn name(self) -> &'static str {
        match self {
            State::Installing => "installing",
            State::Installed => "installed",
            State::Activating => "activating",
            State::Activated => "activated",
            State::Redundant => "redundant",
        }
    }
}

#[derive(Clone)]
struct Version {
    id: u64,
    url: String,
    script: Arc<Vec<u8>>,
    state: State,
    skip_waiting: bool,
}

struct Reg {
    id: u64,
    origin: String,
    scope: String,
    uvc: String,
    installing: Option<Version>,
    waiting: Option<Version>,
    active: Option<Version>,
    last_check: u64,
}

impl Reg {
    fn newest(&self) -> Option<&Version> {
        self.installing
            .as_ref()
            .or(self.waiting.as_ref())
            .or(self.active.as_ref())
    }
    fn version_mut(&mut self, vid: u64) -> Option<&mut Version> {
        [&mut self.installing, &mut self.waiting, &mut self.active]
            .into_iter()
            .flatten()
            .find(|v| v.id == vid)
    }
}

struct Running {
    host: Host,
    version: u64,
    reg: u64,
    ready: Option<Result<(), String>>,
    last_use: Instant,
}

/// Resultado de uma espera (evento do worker).
enum Done {
    Value(PVal),
    /// O worker caiu ou foi parado.
    Gone,
}

struct Mgr {
    loaded: bool,
    regs: Vec<Reg>,
    /// Workers rodando, pelo id do host.
    running: HashMap<u64, Running>,
    /// Esperas em curso: id → (host, resultado).
    waits: HashMap<u64, (u64, Option<Done>)>,
}

struct Ctx {
    loader: Arc<AppLoader>,
    iso: Isolation,
}

static CTX: OnceLock<Ctx> = OnceLock::new();
static NEXT: AtomicU64 = AtomicU64::new(1);

fn next_id() -> u64 {
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn mgr() -> &'static (Mutex<Mgr>, Condvar) {
    static M: OnceLock<(Mutex<Mgr>, Condvar)> = OnceLock::new();
    M.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("rush-sw-idle".into())
            .spawn(janitor);
        (
            Mutex::new(Mgr {
                loaded: false,
                regs: Vec::new(),
                running: HashMap::new(),
                waits: HashMap::new(),
            }),
            Condvar::new(),
        )
    })
}

fn lock() -> MutexGuard<'static, Mgr> {
    let mut g = mgr().0.lock().unwrap_or_else(|p| p.into_inner());
    if !g.loaded {
        g.loaded = true;
        load(&mut g);
    }
    g
}

/// Liga os Service Workers ao serviço de rede do navegador. Sem isto, nada
/// é interceptado nem registrado (`sw.register` falha).
pub fn init(loader: Arc<AppLoader>, iso: Isolation) {
    let _ = CTX.set(Ctx { loader, iso });
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

// ------------------------------------------------------------- persistência

fn registry_path() -> Option<PathBuf> {
    if std::env::var_os("RUSH_NO_SITE_STORAGE").is_some() {
        return None;
    }
    crate::internal::profile_dir().map(|p| p.join("service-workers").join("registry.bin"))
}

fn load(g: &mut Mgr) {
    let Some(path) = registry_path() else { return };
    let Ok((frames, _)) = rush_storage::log::read_frames(&path) else {
        return;
    };
    for f in frames {
        let mut r = rush_storage::log::Rd::new(&f);
        let parsed = (|| {
            let scope = r.str()?;
            let url = r.str()?;
            let uvc = r.str()?;
            let last_check = r.u64()?;
            let script = r.bytes()?.to_vec();
            Some((scope, url, uvc, last_check, script))
        })();
        let Some((scope, url, uvc, last_check, script)) = parsed else {
            continue;
        };
        let Some(origin) = origin_of(&scope) else {
            continue;
        };
        g.regs.push(Reg {
            id: next_id(),
            origin,
            scope,
            uvc,
            installing: None,
            waiting: None,
            active: Some(Version {
                id: next_id(),
                url,
                script: Arc::new(script),
                state: State::Activated,
                skip_waiting: false,
            }),
            last_check,
        });
    }
}

/// Só registros com versão ativa sobrevivem ao reinício.
fn save(g: &Mgr) {
    let Some(path) = registry_path() else { return };
    let frames: Vec<Vec<u8>> = g
        .regs
        .iter()
        .filter_map(|r| {
            let v = r.active.as_ref()?;
            let mut w = rush_storage::log::W(Vec::new());
            w.str(&r.scope);
            w.str(&v.url);
            w.str(&r.uvc);
            w.u64(r.last_check);
            w.bytes(&v.script);
            Some(w.0)
        })
        .collect();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = rush_storage::log::rewrite(&path, &frames);
}

// ------------------------------------------------------------ informações

fn version_info(v: Option<&Version>) -> PVal {
    match v {
        Some(v) => PVal::list([
            (v.id as f64).into(),
            v.url.as_str().into(),
            v.state.name().into(),
        ]),
        None => PVal::Null,
    }
}

fn reg_info(r: &Reg) -> PVal {
    PVal::list([
        (r.id as f64).into(),
        r.scope.as_str().into(),
        r.uvc.as_str().into(),
        version_info(r.installing.as_ref()),
        version_info(r.waiting.as_ref()),
        version_info(r.active.as_ref()),
    ])
}

/// Avisa as páginas da origem (e os workers da registração) do estado novo.
fn broadcast(g: &Mgr, reg: u64) {
    let Some(r) = g.regs.iter().find(|r| r.id == reg) else {
        return;
    };
    let info = reg_info(r);
    for (id, _) in platform::clients_of(&r.origin) {
        platform::event(id, "sw.update", info.clone());
    }
    for (hid, run) in &g.running {
        if run.reg == reg {
            platform::event(*hid, "sw.update", info.clone());
        }
    }
}

fn in_scope(scope: &str, url: &str) -> bool {
    url.starts_with(scope)
}

/// Registração de escopo mais longo que cobre `url`.
fn match_reg<'a>(g: &'a Mgr, url: &str) -> Option<&'a Reg> {
    let origin = origin_of(url)?;
    g.regs
        .iter()
        .filter(|r| r.origin == origin && in_scope(&r.scope, url))
        .max_by_key(|r| r.scope.len())
}

/// Registração ativa que controla um documento novo em `url`.
/// Registros da origem, para as ferramentas de desenvolvedor: escopo,
/// script e estado de cada versão.
pub fn registrations_json(origin: &str) -> crate::json::Json {
    use crate::json::Json;
    let g = lock();
    Json::Arr(
        g.regs
            .iter()
            .filter(|r| r.origin == origin)
            .map(|r| {
                let mut j = Json::obj();
                j.put("scope", r.scope.as_str());
                let v = |v: &Option<Version>| {
                    v.as_ref().map_or(Json::Null, |v| {
                        Json::obj()
                            .with("url", v.url.as_str())
                            .with("state", v.state.name())
                    })
                };
                j.put("active", v(&r.active));
                j.put("waiting", v(&r.waiting));
                j.put("installing", v(&r.installing));
                j.put("running", g.running.values().any(|x| x.reg == r.id));
                j
            })
            .collect(),
    )
}

pub fn controller_for(url: &str) -> Option<u64> {
    if !url.starts_with("https://") && !url.starts_with("http://") {
        return None;
    }
    let g = lock();
    match_reg(&g, url)
        .filter(|r| r.active.is_some())
        .map(|r| r.id)
}

/// O `controller` (versão ativa) de uma registração, para a página ler de
/// forma síncrona (`sw.init`).
pub fn controller_info(reg: u64) -> PVal {
    let g = lock();
    g.regs
        .iter()
        .find(|r| r.id == reg)
        .map_or(PVal::Null, |r| version_info(r.active.as_ref()))
}

// --------------------------------------------------------------- workers

fn wait(id: u64, timeout: Duration) -> Option<Done> {
    let (m, cv) = mgr();
    let deadline = Instant::now() + timeout;
    let mut g = m.lock().unwrap_or_else(|p| p.into_inner());
    loop {
        match g.waits.get_mut(&id) {
            Some((_, r @ Some(_))) => {
                let out = r.take();
                g.waits.remove(&id);
                return out;
            }
            Some(_) => {}
            None => return None,
        }
        let now = Instant::now();
        if now >= deadline {
            g.waits.remove(&id);
            return None;
        }
        g = cv
            .wait_timeout(g, deadline - now)
            .unwrap_or_else(|p| p.into_inner())
            .0;
    }
}

fn complete(g: &mut Mgr, id: u64, v: Done) {
    if let Some((_, slot)) = g.waits.get_mut(&id) {
        *slot = Some(v);
        mgr().1.notify_all();
    }
}

/// Garante a versão `vid` rodando; devolve o id do host.
fn ensure_running(reg: u64, vid: u64) -> Result<u64, String> {
    let ctx = CTX.get().ok_or("Service Workers desligados")?;
    let hid = {
        let mut g = lock();
        if let Some((hid, run)) = g.running.iter_mut().find(|(_, r)| r.version == vid) {
            run.last_use = Instant::now();
            *hid
        } else {
            let r = g
                .regs
                .iter()
                .find(|r| r.id == reg)
                .ok_or("registração removida")?;
            let v = [&r.installing, &r.waiting, &r.active]
                .into_iter()
                .flatten()
                .find(|v| v.id == vid)
                .ok_or("versão removida")?
                .clone();
            let init = PVal::list([reg_info(r), version_info(Some(&v))]);
            let sink: crate::host::Sink = Arc::new(|id, ev| {
                if let HostEvent::Gone(_) = ev {
                    worker_gone(id);
                }
            });
            let mut host = Host::spawn(ctx.iso, ctx.loader.clone(), sink, true)
                .map_err(|e| format!("não foi possível criar o processo do worker: {e}"))?;
            let hid = host.id;
            platform::attach(hid, &v.url, host.sender(), None, true, None);
            host.start_service_worker(&v.url, &v.script, init);
            g.running.insert(
                hid,
                Running {
                    host,
                    version: vid,
                    reg,
                    ready: None,
                    last_use: Instant::now(),
                },
            );
            hid
        }
    };
    // Espera o script ser avaliado.
    let (m, cv) = mgr();
    let deadline = Instant::now() + START_TIMEOUT;
    let mut g = m.lock().unwrap_or_else(|p| p.into_inner());
    loop {
        match g.running.get(&hid).map(|r| r.ready.clone()) {
            None => return Err("o processo do worker terminou".into()),
            Some(Some(Ok(()))) => return Ok(hid),
            Some(Some(Err(e))) => {
                let e = e.clone();
                stop(&mut g, hid);
                return Err(e);
            }
            Some(None) => {}
        }
        let now = Instant::now();
        if now >= deadline {
            stop(&mut g, hid);
            return Err("o script do worker não terminou a tempo".into());
        }
        g = cv
            .wait_timeout(g, deadline - now)
            .unwrap_or_else(|p| p.into_inner())
            .0;
    }
}

fn stop(g: &mut Mgr, hid: u64) {
    if let Some(run) = g.running.remove(&hid) {
        drop(run.host);
        platform::detach(hid);
    }
    for (h, slot) in g.waits.values_mut() {
        if *h == hid && slot.is_none() {
            *slot = Some(Done::Gone);
        }
    }
    mgr().1.notify_all();
}

fn worker_gone(hid: u64) {
    let mut g = lock();
    stop(&mut g, hid);
}

/// Manda um evento ao worker e espera a resposta (`sw.done`/`sw.respond`).
fn dispatch(
    hid: u64,
    name: &str,
    data: impl FnOnce(u64) -> PVal,
    timeout: Duration,
) -> Option<Done> {
    let id = next_id();
    {
        let mut g = lock();
        if !g.running.contains_key(&hid) {
            return Some(Done::Gone);
        }
        g.waits.insert(id, (hid, None));
        if let Some(r) = g.running.get_mut(&hid) {
            r.last_use = Instant::now();
        }
    }
    if !platform::event(hid, name, data(id)) {
        let mut g = lock();
        g.waits.remove(&id);
        return Some(Done::Gone);
    }
    let r = wait(id, timeout);
    if let Some(run) = lock().running.get_mut(&hid) {
        run.last_use = Instant::now();
    }
    r
}

fn janitor() {
    loop {
        std::thread::sleep(Duration::from_secs(5));
        let Ok(mut g) = mgr().0.lock() else { return };
        let idle: Vec<u64> = g
            .running
            .iter()
            .filter(|(hid, r)| {
                r.last_use.elapsed() > IDLE
                    && !g.waits.values().any(|(h, s)| h == *hid && s.is_none())
            })
            .map(|(hid, _)| *hid)
            .collect();
        for hid in idle {
            stop(&mut g, hid);
        }
    }
}

// ------------------------------------------------------------ ciclo de vida

fn set_state(g: &mut Mgr, reg: u64, vid: u64, st: State) {
    if let Some(v) = g
        .regs
        .iter_mut()
        .find(|r| r.id == reg)
        .and_then(|r| r.version_mut(vid))
    {
        v.state = st;
    }
}

fn retire(g: &mut Mgr, v: Option<Version>) {
    if let Some(v) = v {
        let hids: Vec<u64> = g
            .running
            .iter()
            .filter(|(_, r)| r.version == v.id)
            .map(|(h, _)| *h)
            .collect();
        for h in hids {
            stop(g, h);
        }
    }
}

fn job_lock() -> MutexGuard<'static, ()> {
    static J: Mutex<()> = Mutex::new(());
    J.lock().unwrap_or_else(|p| p.into_inner())
}

/// Busca o script e, se mudou, instala a versão nova. `reply` recebe a
/// registração (ou o erro) assim que a instalação começa.
fn update_job(
    origin: String,
    scope: String,
    script_url: String,
    uvc: String,
    force_network: bool,
    reply: Option<Reply>,
) {
    let _job = job_lock();
    let mut reply = reply;
    let mut answer = |r: Result<PVal, String>| {
        if let Some(f) = reply.take() {
            f(r);
        }
    };
    let Some(ctx) = CTX.get() else {
        return answer(Err("NotSupportedError: Service Workers desligados".into()));
    };
    // 1. O script, sempre da rede (com `Service-Worker: script`).
    let mut req = Request::get(&script_url);
    req.headers.push(("service-worker".into(), "script".into()));
    req.mode = RequestMode::SameOrigin;
    req.credentials = Credentials::SameOrigin;
    req.redirect = RedirectMode::Error;
    req.destination = Destination::Script;
    req.origin = Some(origin.clone());
    req.referrer = Some(scope.clone());
    if force_network || uvc != "all" {
        req.cache = CacheMode::NoCache;
    }
    let res =
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| ctx.loader.request(&req)))
            .unwrap_or_else(|_| Err("falha interna da rede".into()))
        {
            Ok(r) => r,
            Err(e) => return answer(Err(format!("TypeError: falha ao buscar o script ({e})"))),
        };
    if !(200..300).contains(&res.status) {
        return answer(Err(format!(
            "TypeError: o script respondeu {} ({script_url})",
            res.status
        )));
    }
    let mime = res.content_type().to_ascii_lowercase();
    let mime = mime.split(';').next().unwrap_or("").trim().to_string();
    if !(mime.ends_with("javascript") || mime.ends_with("ecmascript")) {
        return answer(Err(format!(
            "SecurityError: o script tem tipo MIME não suportado ('{mime}')"
        )));
    }
    // Escopo máximo: a pasta do script, ou `Service-Worker-Allowed`.
    let max = match res.header("service-worker-allowed") {
        Some(a) => match ctx.loader.resolve(&script_url, &a) {
            Some(u) if origin_of(&u).as_deref() == Some(origin.as_str()) => u,
            _ => return answer(Err("SecurityError: Service-Worker-Allowed inválido".into())),
        },
        None => dir_of(&script_url),
    };
    if !scope.starts_with(max.as_str()) {
        return answer(Err(format!(
            "SecurityError: o escopo ('{scope}') não está dentro do permitido ('{max}'). Ajuste o escopo, mova o script ou use o cabeçalho Service-Worker-Allowed."
        )));
    }
    // 2. Mesma versão (byte a byte): nada a instalar.
    let (reg, vid) = {
        let mut g = lock();
        let pos = g
            .regs
            .iter()
            .position(|r| r.origin == origin && r.scope == scope);
        let pos = match pos {
            Some(p) => p,
            None => {
                g.regs.push(Reg {
                    id: next_id(),
                    origin: origin.clone(),
                    scope: scope.clone(),
                    uvc: uvc.clone(),
                    installing: None,
                    waiting: None,
                    active: None,
                    last_check: 0,
                });
                g.regs.len() - 1
            }
        };
        let r = &mut g.regs[pos];
        r.uvc = uvc.clone();
        r.last_check = now_secs();
        if let Some(v) = r.newest() {
            if v.url == script_url && v.script.as_slice() == res.body.as_slice() {
                let info = reg_info(r);
                save(&g);
                drop(g);
                return answer(Ok(info));
            }
        }
        let v = Version {
            id: next_id(),
            url: script_url.clone(),
            script: Arc::new(res.body),
            state: State::Installing,
            skip_waiting: false,
        };
        let vid = v.id;
        let old = r.installing.replace(v);
        let reg = r.id;
        retire(&mut g, old);
        (reg, vid)
    };
    // 3. Avalia o script.
    let hid = match ensure_running(reg, vid) {
        Ok(h) => h,
        Err(e) => {
            let mut g = lock();
            if let Some(r) = g.regs.iter_mut().find(|r| r.id == reg) {
                if r.installing.as_ref().is_some_and(|v| v.id == vid) {
                    r.installing = None;
                }
            }
            drop_empty(&mut g, reg);
            drop(g);
            return answer(Err(format!(
                "TypeError: o script do Service Worker falhou: {e}"
            )));
        }
    };
    {
        let g = lock();
        let info = g.regs.iter().find(|r| r.id == reg).map(reg_info);
        broadcast(&g, reg);
        drop(g);
        answer(info.ok_or_else(|| "InvalidStateError: registração removida".to_string()));
    }
    // 4. install
    let ok = matches!(
        dispatch(
            hid,
            "sw.lifecycle",
            |id| PVal::list([(id as f64).into(), "install".into()]),
            LIFECYCLE_TIMEOUT
        ),
        Some(Done::Value(PVal::Bool(true)))
    );
    let mut g = lock();
    let Some(r) = g.regs.iter_mut().find(|r| r.id == reg) else {
        return;
    };
    if !r.installing.as_ref().is_some_and(|v| v.id == vid) {
        return;
    }
    if !ok {
        let mut v = r.installing.take();
        if let Some(v) = v.as_mut() {
            v.state = State::Redundant;
        }
        broadcast(&g, reg);
        retire(&mut g, v);
        drop_empty(&mut g, reg);
        return;
    }
    let mut v = r.installing.take().expect("instalando");
    v.state = State::Installed;
    let old = r.waiting.replace(v);
    retire(&mut g, old);
    broadcast(&g, reg);
    drop(g);
    try_activate(reg);
}

fn drop_empty(g: &mut Mgr, reg: u64) {
    if let Some(p) = g
        .regs
        .iter()
        .position(|r| r.id == reg && r.newest().is_none())
    {
        g.regs.remove(p);
        save(g);
    }
}

/// Tira a registração da posição `p` e para os workers dela.
fn remove(g: &mut Mgr, p: usize) -> (u64, String) {
    let r = g.regs.remove(p);
    for v in [r.installing, r.waiting, r.active] {
        retire(g, v);
    }
    (r.id, r.origin)
}

fn tell_gone((id, origin): (u64, String)) {
    for (cid, _) in platform::clients_of(&origin) {
        platform::event(cid, "sw.gone", (id as f64).into());
    }
}

/// Esquece os Service Workers das origens escolhidas, registrados ou
/// conferidos desde `since` (segundos Unix; `None`: todos).
pub fn forget(of: &dyn Fn(&str) -> bool, since: Option<u64>) {
    let mut g = lock();
    let mut gone = Vec::new();
    let wanted = |r: &Reg| of(&r.origin) && since.map_or(true, |t| r.last_check >= t);
    while let Some(p) = g.regs.iter().position(wanted) {
        gone.push(remove(&mut g, p));
    }
    if gone.is_empty() {
        return;
    }
    save(&g);
    drop(g);
    gone.into_iter().for_each(tell_gone);
}

fn dir_of(url: &str) -> String {
    let base = url.split(['?', '#']).next().unwrap_or(url);
    match base.rfind('/') {
        Some(i) => base[..=i].to_string(),
        None => base.to_string(),
    }
}

/// Documentos controlados pela registração.
fn controlled(reg: u64, origin: &str) -> Vec<u64> {
    platform::clients_of(origin)
        .into_iter()
        .filter(|(_, c)| c.controller == Some(reg))
        .map(|(id, _)| id)
        .collect()
}

/// Ativa a versão em espera se puder (sem documentos controlados pela
/// ativa, ou com `skipWaiting`).
fn try_activate(reg: u64) {
    let (vid, origin) = {
        let mut g = lock();
        let Some(r) = g.regs.iter_mut().find(|r| r.id == reg) else {
            return;
        };
        let Some(w) = r.waiting.as_ref() else { return };
        let origin = r.origin.clone();
        let busy = r.active.is_some() && !w.skip_waiting && !controlled(reg, &origin).is_empty();
        if busy {
            return;
        }
        let mut v = r.waiting.take().expect("esperando");
        v.state = State::Activating;
        let vid = v.id;
        let mut old = r.active.replace(v);
        if let Some(o) = old.as_mut() {
            o.state = State::Redundant;
        }
        retire(&mut g, old);
        broadcast(&g, reg);
        (vid, origin)
    };
    // Documentos já controlados passam à versão nova (controllerchange).
    let info = controller_info(reg);
    for id in controlled(reg, &origin) {
        platform::event(id, "sw.controller", info.clone());
    }
    if let Ok(hid) = ensure_running(reg, vid) {
        let _ = dispatch(
            hid,
            "sw.lifecycle",
            |id| PVal::list([(id as f64).into(), "activate".into()]),
            LIFECYCLE_TIMEOUT,
        );
    }
    let mut g = lock();
    set_state(&mut g, reg, vid, State::Activated);
    broadcast(&g, reg);
    save(&g);
    drop(g);
    let info = controller_info(reg);
    for id in controlled(reg, &origin) {
        platform::event(id, "sw.controller", info.clone());
    }
}

/// Um documento foi embora: talvez a versão em espera possa ativar.
pub fn client_gone(_id: u64) {
    let pending: Vec<u64> = {
        let Ok(g) = mgr().0.lock() else { return };
        g.regs
            .iter()
            .filter(|r| r.waiting.is_some())
            .map(|r| r.id)
            .collect()
    };
    for reg in pending {
        std::thread::spawn(move || try_activate(reg));
    }
}

// ---------------------------------------------------------- chamadas (IPC)

fn err(name: &str, msg: &str) -> String {
    format!("{name}: {msg}")
}

fn secure_origin(origin: &str) -> bool {
    origin.starts_with("https://")
        || origin == "http://localhost"
        || origin.starts_with("http://localhost:")
        || origin.starts_with("http://127.0.0.1")
        || origin.starts_with("http://[::1]")
}

/// Métodos `sw.*` da porta de plataforma (thread do leitor do host).
pub fn call(client: u64, method: &str, args: PVal, reply: Reply) {
    let Some(c) = platform::client(client) else {
        return reply(Err(err("SecurityError", "documento desconhecido")));
    };
    if !secure_origin(&c.origin) {
        return reply(Err(err(
            "SecurityError",
            "Service Workers exigem contexto seguro",
        )));
    }
    if c.worker {
        return worker_call(client, &c, method, args, reply);
    }
    match method {
        "sw.register" => {
            let script = args.at(0).as_str().unwrap_or("").to_string();
            let scope = match args.at(1).as_str() {
                Some(s) => s.to_string(),
                None => dir_of(&script),
            };
            let uvc = args.at(3).as_str().unwrap_or("imports").to_string();
            let ok_url = |u: &str| {
                (u.starts_with("https://") || u.starts_with("http://"))
                    && origin_of(u).as_deref() == Some(c.origin.as_str())
            };
            if !ok_url(&script) {
                return reply(Err(err(
                    "SecurityError",
                    "o script precisa ser da mesma origem",
                )));
            }
            if !ok_url(&scope) {
                return reply(Err(err(
                    "SecurityError",
                    "o escopo precisa ser da mesma origem",
                )));
            }
            let scope = scope.split(['?', '#']).next().unwrap_or("").to_string();
            let origin = c.origin.clone();
            std::thread::spawn(move || update_job(origin, scope, script, uvc, false, Some(reply)));
        }
        "sw.update" => {
            let id = args.at(0).as_num().unwrap_or(0.0) as u64;
            let found = {
                let g = lock();
                g.regs
                    .iter()
                    .find(|r| r.id == id && r.origin == c.origin)
                    .map(|r| {
                        (
                            r.scope.clone(),
                            r.newest().map(|v| v.url.clone()),
                            r.uvc.clone(),
                        )
                    })
            };
            match found {
                Some((scope, Some(url), uvc)) => {
                    let origin = c.origin.clone();
                    std::thread::spawn(move || {
                        update_job(origin, scope, url, uvc, true, Some(reply))
                    });
                }
                _ => reply(Err(err("InvalidStateError", "registração removida"))),
            }
        }
        "sw.unregister" => {
            let id = args.at(0).as_num().unwrap_or(0.0) as u64;
            let mut g = lock();
            let Some(p) = g
                .regs
                .iter()
                .position(|r| r.id == id && r.origin == c.origin)
            else {
                drop(g);
                return reply(Ok(false.into()));
            };
            let gone = remove(&mut g, p);
            save(&g);
            drop(g);
            tell_gone(gone);
            reply(Ok(true.into()));
        }
        "sw.getreg" => {
            let url = args.at(0).as_str().unwrap_or("").to_string();
            if origin_of(&url).as_deref() != Some(c.origin.as_str()) {
                return reply(Err(err("SecurityError", "URL de outra origem")));
            }
            let g = lock();
            let info = match_reg(&g, &url).map_or(PVal::Null, reg_info);
            drop(g);
            reply(Ok(info));
        }
        "sw.getregs" => {
            let g = lock();
            let l = PVal::list(g.regs.iter().filter(|r| r.origin == c.origin).map(reg_info));
            drop(g);
            reply(Ok(l));
        }
        "sw.post" => {
            let vid = args.at(0).as_num().unwrap_or(0.0) as u64;
            let data = args.at(1).clone();
            let reg = {
                let g = lock();
                g.regs
                    .iter()
                    .find(|r| {
                        r.origin == c.origin
                            && [&r.installing, &r.waiting, &r.active]
                                .into_iter()
                                .flatten()
                                .any(|v| v.id == vid)
                    })
                    .map(|r| r.id)
            };
            reply(Ok(PVal::Null));
            if let Some(reg) = reg {
                let info = client_info(client, &c);
                std::thread::spawn(move || {
                    if let Ok(hid) = ensure_running(reg, vid) {
                        platform::event(hid, "sw.message", PVal::list([data, info]));
                    }
                });
            }
        }
        _ => reply(Err(err(
            "NotSupportedError",
            "método de Service Worker desconhecido",
        ))),
    }
}

fn client_info(id: u64, c: &platform::Client) -> PVal {
    PVal::list([
        (id as f64).into(),
        c.url.as_str().into(),
        "window".into(),
        "top-level".into(),
        if c.visible { "visible" } else { "hidden" }.into(),
        c.visible.into(),
    ])
}

/// Chamadas vindas do próprio worker.
fn worker_call(hid: u64, _c: &platform::Client, method: &str, args: PVal, reply: Reply) {
    let mut g = lock();
    let Some((reg, vid)) = g.running.get(&hid).map(|r| (r.reg, r.version)) else {
        drop(g);
        return reply(Err(err("InvalidStateError", "worker parado")));
    };
    if let Some(r) = g.running.get_mut(&hid) {
        r.last_use = Instant::now();
    }
    match method {
        "sw.ready" => {
            let ok = args.at(0).as_bool().unwrap_or(false);
            let msg = args.at(1).as_str().unwrap_or("erro no script").to_string();
            if let Some(r) = g.running.get_mut(&hid) {
                r.ready = Some(if ok { Ok(()) } else { Err(msg) });
            }
            mgr().1.notify_all();
            drop(g);
            reply(Ok(PVal::Null));
        }
        "sw.done" | "sw.respond" => {
            let id = args.at(0).as_num().unwrap_or(0.0) as u64;
            if g.waits.get(&id).is_some_and(|(h, _)| *h == hid) {
                complete(&mut g, id, Done::Value(args.at(1).clone()));
            }
            drop(g);
            reply(Ok(PVal::Null));
        }
        "sw.skipwaiting" => {
            let mut waiting = false;
            if let Some(r) = g.regs.iter_mut().find(|r| r.id == reg) {
                if let Some(v) = r.version_mut(vid) {
                    v.skip_waiting = true;
                }
                waiting = r.waiting.as_ref().is_some_and(|v| v.id == vid);
            }
            drop(g);
            reply(Ok(PVal::Null));
            if waiting {
                std::thread::spawn(move || try_activate(reg));
            }
        }
        "sw.claim" => {
            let Some(r) = g.regs.iter().find(|r| r.id == reg) else {
                drop(g);
                return reply(Err(err("InvalidStateError", "registração removida")));
            };
            if !r.active.as_ref().is_some_and(|v| v.id == vid) {
                drop(g);
                return reply(Err(err(
                    "InvalidStateError",
                    "só o worker ativo pode chamar claim()",
                )));
            }
            let origin = r.origin.clone();
            let info = version_info(r.active.as_ref());
            let targets: Vec<u64> = platform::clients_of(&origin)
                .into_iter()
                .filter(|(_, cl)| {
                    cl.controller != Some(reg)
                        && match_reg(&g, &cl.url).is_some_and(|m| m.id == reg)
                })
                .map(|(id, _)| id)
                .collect();
            drop(g);
            for id in targets {
                platform::set_controller(id, Some(reg));
                platform::event(id, "sw.controller", info.clone());
            }
            reply(Ok(PVal::Null));
        }
        "sw.clients" => {
            let all = args.at(0).as_bool().unwrap_or(false);
            let ty = args.at(1).as_str().unwrap_or("window");
            let origin = g
                .regs
                .iter()
                .find(|r| r.id == reg)
                .map(|r| r.origin.clone());
            drop(g);
            let list = match origin {
                Some(o) if ty == "window" || ty == "all" => PVal::list(
                    platform::clients_of(&o)
                        .into_iter()
                        .filter(|(_, cl)| all || cl.controller == Some(reg))
                        .map(|(id, cl)| client_info(id, &cl)),
                ),
                _ => PVal::List(Vec::new()),
            };
            reply(Ok(list));
        }
        "sw.clientpost" => {
            let target = args.at(0).as_num().unwrap_or(0.0) as u64;
            let data = args.at(1).clone();
            let r = g.regs.iter().find(|r| r.id == reg);
            let origin = r.map(|r| r.origin.clone());
            let info = r
                .and_then(|r| {
                    [&r.installing, &r.waiting, &r.active]
                        .into_iter()
                        .flatten()
                        .find(|v| v.id == vid)
                })
                .map_or(PVal::Null, |v| version_info(Some(v)));
            drop(g);
            if let (Some(o), Some(cl)) = (origin, platform::client(target)) {
                if cl.origin == o && !cl.worker {
                    platform::event(target, "sw.message", PVal::list([data, info]));
                }
            }
            reply(Ok(PVal::Null));
        }
        _ => {
            drop(g);
            reply(Err(err(
                "NotSupportedError",
                "método de Service Worker desconhecido",
            )));
        }
    }
}

// ------------------------------------------------------------ interceptação

/// O que fazer com uma busca de documento controlado.
pub enum Intercept {
    /// O worker respondeu.
    Response(Response),
    /// Sem `respondWith`, ou worker quebrado: rede normal.
    Network,
    /// `respondWith` com erro (sub-recursos: erro de rede, como na spec).
    Error(String),
}

fn mode_name(m: RequestMode) -> &'static str {
    match m {
        RequestMode::Navigate => "navigate",
        RequestMode::SameOrigin => "same-origin",
        RequestMode::NoCors => "no-cors",
        RequestMode::Cors => "cors",
    }
}

fn dest_name(d: Destination) -> &'static str {
    match d {
        Destination::Document => "document",
        Destination::Iframe => "iframe",
        Destination::Style => "style",
        Destination::Script => "script",
        Destination::Font => "font",
        Destination::Image => "image",
        Destination::Fetch | Destination::EventSource | Destination::Other => "",
    }
}

/// Entrega `req` ao worker ativo da registração `reg`. `client`: o
/// documento que pediu (sub-recursos); `None` em navegações.
pub fn intercept(reg: u64, client: Option<u64>, req: &Request) -> Intercept {
    let nav = req.mode == RequestMode::Navigate;
    if !req.url.starts_with("http://") && !req.url.starts_with("https://") {
        return Intercept::Network;
    }
    let (vid, soft_update) = {
        let g = lock();
        let Some(r) = g.regs.iter().find(|r| r.id == reg) else {
            return Intercept::Network;
        };
        let Some(v) = r.active.as_ref() else {
            return Intercept::Network;
        };
        let soft = nav && now_secs().saturating_sub(r.last_check) > UPDATE_EVERY;
        let su = soft.then(|| {
            (
                r.origin.clone(),
                r.scope.clone(),
                v.url.clone(),
                r.uvc.clone(),
            )
        });
        (v.id, su)
    };
    if let Some((o, s, u, c)) = soft_update {
        std::thread::spawn(move || update_job(o, s, u, c, false, None));
    }
    let hid = match ensure_running(reg, vid) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("rush: Service Worker não subiu ({e}); usando a rede");
            return Intercept::Network;
        }
    };
    let creds = match req.credentials {
        Credentials::Omit => "omit",
        Credentials::SameOrigin => "same-origin",
        Credentials::Include => "include",
    };
    let redirect = match req.redirect {
        RedirectMode::Follow => "follow",
        RedirectMode::Error => "error",
        RedirectMode::Manual => "manual",
    };
    let headers = PVal::list(
        req.headers
            .iter()
            .map(|(k, v)| PVal::list([k.as_str().into(), v.as_str().into()])),
    );
    let body = req.body.clone().map_or(PVal::Null, PVal::Bytes);
    let client_id = client.map_or(String::new(), |c| c.to_string());
    let data = |id: u64| {
        PVal::list([
            (id as f64).into(),
            req.url.as_str().into(),
            req.method.as_str().into(),
            headers,
            body,
            mode_name(req.mode).into(),
            creds.into(),
            dest_name(req.destination).into(),
            redirect.into(),
            client_id.as_str().into(),
            "".into(),
        ])
    };
    let r = dispatch(
        hid,
        "sw.fetch",
        data,
        if nav { NAV_TIMEOUT } else { SUB_TIMEOUT },
    );
    match r {
        Some(Done::Value(PVal::List(l))) => {
            let v = PVal::List(l);
            let headers: Vec<(String, String)> = v
                .at(2)
                .as_list()
                .unwrap_or(&[])
                .iter()
                .filter_map(|h| {
                    Some((
                        h.at(0).as_str()?.to_ascii_lowercase(),
                        h.at(1).as_str()?.to_string(),
                    ))
                })
                .collect();
            let kind = match v.at(5).as_str() {
                Some("cors") => ResponseType::Cors,
                Some("opaque") => ResponseType::Opaque,
                Some("opaqueredirect") => ResponseType::OpaqueRedirect,
                _ => ResponseType::Basic,
            };
            let url = v
                .at(4)
                .as_str()
                .filter(|u| !u.is_empty())
                .unwrap_or(&req.url)
                .to_string();
            Intercept::Response(Response {
                url,
                status: v.at(0).as_num().unwrap_or(200.0).clamp(0.0, 999.0) as u16,
                status_text: v.at(1).as_str().unwrap_or("").to_string(),
                headers,
                body: v.at(3).as_bytes().map(<[u8]>::to_vec).unwrap_or_default(),
                redirected: v.at(6).as_bool().unwrap_or(false),
                kind,
                from_cache: false,
            })
        }
        Some(Done::Value(PVal::Str(e))) if !nav => Intercept::Error(format!("Service Worker: {e}")),
        Some(Done::Value(_)) => Intercept::Network,
        Some(Done::Gone) | None => {
            if r.is_none() {
                eprintln!(
                    "rush: Service Worker não respondeu a tempo ({}); usando a rede",
                    req.url
                );
            }
            Intercept::Network
        }
    }
}

/// Navegação: pergunta ao worker que controla a URL. `None`: rede.
pub fn intercept_navigation(url: &str) -> Option<Response> {
    let reg = controller_for(url)?;
    let mut req = Request::get(url);
    req.mode = RequestMode::Navigate;
    req.destination = Destination::Document;
    req.credentials = Credentials::Include;
    req.redirect = RedirectMode::Manual;
    match intercept(reg, None, &req) {
        Intercept::Response(r) => Some(r),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_helpers() {
        assert_eq!(
            dir_of("https://a.test/app/sw.js?v=1"),
            "https://a.test/app/"
        );
        assert!(in_scope("https://a.test/app/", "https://a.test/app/x.html"));
        assert!(!in_scope("https://a.test/app/", "https://a.test/other"));
        assert!(secure_origin("https://a.test"));
        assert!(secure_origin("http://localhost:8080"));
        assert!(!secure_origin("http://a.test"));
    }
}
