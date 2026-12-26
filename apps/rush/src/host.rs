//! Lado do navegador de cada processo de página (ADR 0005).
//!
//! [`Host`] cria o renderer (processo com sandbox, ou thread com
//! `--single-process`), fala com ele pelo protocolo do `rush-ipc` e presta
//! a ele o serviço de rede: todo pedido do renderer passa pelas regras
//! daqui antes de chegar ao `rush-net` (que aplica CORS, cookies e cache):
//!
//! - o processo fica travado na origem do documento que o navegador
//!   entregou (`Commit`): o renderer não escolhe a própria origem nem o
//!   referenciador; navegações e `file:` (fora de documentos `file:`) são
//!   recusadas, e `document.cookie` só vale para a origem travada;
//! - respostas de outra origem em modo `no-cors` com JSON, ou HTML/XML com
//!   `nosniff`, chegam vazias (uma versão pequena do ORB do Chrome), e
//!   respostas opacas de `fetch()` chegam sem corpo.
//!
//! Uma thread por renderer lê o cano; um grupo de threads atende a rede; um
//! vigia manda batimentos (`Ping`) e encerra quem não responde.

use std::collections::{HashMap, HashSet};
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use rush_engine::crew::Crew;
use rush_engine::{
    origin_of, BodySink, Destination, Request, RequestMode, Resource, ResourceLoader, Response,
    SocketEvent, SocketHandle, SocketRequest,
};
use rush_ipc::{
    read_message, write_message, Commit, FetchRequest, Frame, Surface, ToBrowser, ToRenderer,
    Viewport, WsEventMsg,
};
use rush_net::csp::Referrer;

use crate::convert;
use crate::internal::AppLoader;
use crate::platform::{self, Route};

mod code;
mod disposition;
mod flow;
mod page_fetch;
pub use disposition::percent;
use flow::Flow;
pub use page_fetch::police;
use page_fetch::{document_origin, same_document, token, MediaLoader};

/// Como isolar as páginas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Isolation {
    /// Um processo por renderer (`rush --renderer`), com ou sem sandbox.
    Process { sandbox: bool },
    /// Renderer numa thread do navegador (`--single-process`).
    Thread,
}

impl Isolation {
    /// Do ambiente: `RUSH_SINGLE_PROCESS=1` (ou `--single-process`) usa
    /// threads; `RUSH_NO_SANDBOX=1` cria processos sem sandbox.
    pub fn from_env(single_process_flag: bool) -> Isolation {
        let on = |k: &str| std::env::var_os(k).is_some_and(|v| v != "0");
        if single_process_flag || on("RUSH_SINGLE_PROCESS") {
            Isolation::Thread
        } else {
            Isolation::Process {
                sandbox: !on("RUSH_NO_SANDBOX"),
            }
        }
    }

    pub fn isolated(self) -> bool {
        matches!(self, Isolation::Process { .. })
    }
}

/// O que um renderer manda para quem o usa (janela ou modo sem janela).
pub enum HostEvent {
    Msg(ToBrowser),
    /// Quadro de vídeo decodificado neste processo (o navegador), para a
    /// janela compor direto, sem passar pelo renderer.
    VideoFrame {
        media: u32,
        image: Arc<rush_gfx::Image>,
    },
    /// O processo acabou (queda, travamento, mensagem inválida).
    Gone(String),
    /// Parou de responder (`true`), ou voltou. Só para quem pediu com
    /// [`Host::ask_when_hung`]; os outros são encerrados sozinhos.
    Hung(bool),
    /// Um recurso da página pediu login HTTP.
    Login(Box<crate::login::Wanted>),
    /// A página começou ou parou de tocar som (ícone na aba): ver
    /// [`Host::audio`].
    Audio,
    /// De um quadro da página (`<iframe>`), que tem processo próprio: o id
    /// do processo dele. Chega em nome do processo da aba.
    Frame(u64, Box<HostEvent>),
    /// Terminou a busca do documento de um quadro da página.
    FrameDoc(Box<crate::frames::Fetched>),
    /// Formulário enviado por `POST`: endereço, corpo e de onde veio
    /// (endereço e origem da trava, nunca da mensagem).
    Form {
        url: String,
        post: rush_ipc::PostBody,
        from: (String, Option<String>),
    },
    /// Campos de login e de endereço, com a origem da trava.
    Fill {
        origin: String,
        event: rush_ipc::FillEvent,
    },
}

/// O que o navegador impõe a um processo que mostra um `<iframe>`.
#[derive(Clone, Debug, Default)]
pub struct FrameLock {
    /// Origem do documento; `None`: opaca (`sandbox` sem
    /// `allow-same-origin`, `data:`), sem cookies nem armazenamento.
    pub origin: Option<String>,
    /// O documento de fora que decide o contexto (endereço dele): o topo da
    /// página ou, se o topo é do mesmo site do quadro, o ancestral de outro
    /// site que houver no caminho.
    pub context: String,
}

impl FrameLock {
    /// Chave do armazenamento: num contexto de terceiros, separada por site
    /// de fora (o mesmo anúncio em dois sites não se reconhece).
    pub fn storage_key(&self) -> Option<String> {
        let origin = self.origin.as_ref()?;
        let outer = site_of(&self.context);
        Some(if site_of(origin) == outer {
            origin.clone()
        } else {
            format!("{origin}^{outer}")
        })
    }
}

pub type Sink = Arc<dyn Fn(u64, HostEvent) + Send + Sync>;

struct Shared {
    id: u64,
    writer: Mutex<Option<Box<dyn Write + Send>>>,
    /// URL do documento entregue ao renderer (trava de origem).
    lock: Mutex<Option<String>>,
    /// Regras de quadro, se o processo mostra um `<iframe>`.
    frame: Mutex<Option<FrameLock>>,
    hello: AtomicBool,
    /// Batimento pendente: número e hora do envio.
    ping: Mutex<Option<(u64, Instant)>>,
    last_ping: Mutex<Instant>,
    ping_seq: AtomicU64,
    /// Travado: avisar em vez de encerrar.
    ask_hung: AtomicBool,
    /// O que o renderer disse ao cair.
    panic: Mutex<Option<String>>,
    hung: AtomicBool,
    dead: AtomicBool,
    child: Option<rush_sys::Child>,
    nav_gen: AtomicU64,
    /// Navegação do documento da trava (muda junto com ela).
    nav: AtomicU64,
    /// Diálogo da página à espera de resposta (o script dela está parado).
    dialog: Mutex<Option<u32>>,
    /// O diálogo está na tela: quem demora é a pessoa, não a página.
    dialog_shown: AtomicBool,
    /// Navegação cujo documento escuta `beforeunload` ([`NO_GUARD`]: nenhum).
    guard: AtomicU64,
    /// O documento está sendo recarregado sem usar o que está guardado:
    /// vale até ele terminar de carregar.
    fresh: AtomicBool,
    /// Documento (`nav_gen`) cujos recursos já pediram login: enquanto a
    /// pessoa responde, e depois de recusar, os outros recebem o 401.
    login: AtomicU64,
    login_open: AtomicBool,
    in_flight: AtomicUsize,
    /// Pedidos de rede em curso.
    flows: Mutex<HashMap<u32, Arc<Flow>>>,
    sockets: Mutex<HashMap<u32, Arc<dyn SocketHandle>>>,
    sink: Sink,
    gone_sent: AtomicBool,
    /// Som da aba (silenciar, quem toca, regra de reprodução automática).
    audio: Arc<crate::tab_audio::TabAudio>,
    /// Motivos para a aba não dormir (texto digitado, envio, conversa).
    busy: Arc<crate::sleep::Busy>,
    /// Pedidos de rede (aba "Rede" das ferramentas de desenvolvedor).
    netlog: Arc<crate::netlog::NetLog>,
    /// Vídeos de que a página espera o próximo quadro.
    frames_asked: Mutex<HashSet<u32>>,
}

impl Shared {
    fn frame(&self) -> Option<FrameLock> {
        self.frame.lock().ok()?.clone()
    }

    /// O processo mostra um `<iframe>`? (Na dúvida, sim: ele pode menos.)
    fn in_frame(&self) -> bool {
        self.frame.lock().map_or(true, |f| f.is_some())
    }

    /// Chave de armazenamento do documento `url` (`None`: sem acesso).
    fn storage_key(&self, url: &str) -> Option<String> {
        if !cookie_allowed(self, url) {
            return None;
        }
        match self.frame() {
            Some(f) => f.storage_key(),
            None => origin_of(url),
        }
    }

    /// `url` é um endereço do documento da trava?
    fn at_home(&self, url: &str) -> bool {
        let lock = self.lock.lock().ok().and_then(|l| l.clone());
        lock.is_some_and(|l| same_document(&l, url))
    }

    fn send(&self, m: &ToRenderer) -> bool {
        if self.dead.load(Ordering::Relaxed) {
            return false;
        }
        let frame = m.encode();
        let mut w = match self.writer.lock() {
            Ok(w) => w,
            Err(_) => return false,
        };
        match w.as_mut() {
            Some(w) => write_message(&mut **w, &frame).is_ok(),
            None => false,
        }
    }

    /// O documento saiu: os pedidos dele não seguram mais a rede.
    fn drop_flows(&self) {
        let gone: Vec<_> = match self.flows.lock() {
            Ok(mut f) => f.drain().collect(),
            Err(_) => return,
        };
        for (_, f) in gone {
            f.leave();
        }
    }

    fn flow(&self, id: u32) -> Option<Arc<Flow>> {
        self.flows.lock().ok()?.get(&id).cloned()
    }

    /// Um pedido acabou (ou nem começou).
    fn flow_done(&self, id: u32, flow: &Arc<Flow>) {
        if let Ok(mut f) = self.flows.lock() {
            if f.get(&id).is_some_and(|x| Arc::ptr_eq(x, flow)) {
                f.remove(&id);
            }
        }
        self.in_flight.fetch_sub(1, Ordering::Relaxed);
    }

    fn kill(&self) {
        self.drop_flows();
        if let Ok(mut ws) = self.sockets.lock() {
            for (_, h) in ws.drain() {
                h.close(1001, "renderer encerrado");
            }
        }
        if let Some(c) = &self.child {
            c.kill();
        }
    }

    /// Avisa o fim uma vez só.
    fn gone(&self, reason: String) {
        self.dead.store(true, Ordering::Relaxed);
        self.drop_flows();
        if !self.gone_sent.swap(true, Ordering::Relaxed) {
            (self.sink)(self.id, HostEvent::Gone(reason));
        }
    }

    /// A página pediu um diálogo. `false`: já foi recusado, porque o
    /// documento é outro ou porque há um aberto (o script de um documento
    /// está parado enquanto espera; dois ao mesmo tempo não existem).
    fn dialog_asked(&self, a: &rush_ipc::DialogAsk) -> bool {
        let fresh = a.nav == self.nav.load(Ordering::SeqCst)
            && self.dialog.lock().is_ok_and(|mut d| {
                let free = d.is_none();
                d.get_or_insert(a.id);
                free
            });
        if !fresh {
            self.send(&ToRenderer::DialogDone(rush_ipc::DialogAnswer {
                id: a.id,
                accept: false,
                text: None,
            }));
        }
        fresh
    }

    /// Responde o diálogo aberto, se ainda é o `id` (`None`: qualquer um).
    fn dialog_done(&self, id: Option<u32>, answer: Option<String>) {
        let Some(id) = self.dialog.lock().ok().and_then(|mut d| {
            d.is_some_and(|open| id.map_or(true, |id| id == open))
                .then(|| d.take())
                .flatten()
        }) else {
            return;
        };
        // O tempo da pessoa não conta contra a página.
        if self.dialog_shown.swap(false, Ordering::Relaxed) {
            self.more_time();
        }
        self.send(&ToRenderer::DialogDone(rush_ipc::DialogAnswer {
            id,
            accept: answer.is_some(),
            text: answer,
        }));
    }

    /// Um recurso da página pediu login? Só vale o que é da origem dela
    /// (outra não abre cartão, nem um quadro) e uma vez por documento.
    /// Espera a pessoa. `Some(true)`: entrou; `Some(false)`: cancelou. Nos
    /// dois casos peça de novo.
    fn login(
        &self,
        loader: &AppLoader,
        req: &Request,
        res: &Response,
        retry: bool,
    ) -> Option<bool> {
        /// Threads de rede paradas à espera de alguém, no navegador todo.
        static WAITING: AtomicUsize = AtomicUsize::new(0);
        const MAX_WAITING: usize = 4;
        let own = |u: &str| req.origin.is_some() && origin_of(u) == req.origin;
        if res.status != 401
            || self.frame().is_some()
            || req.credentials == rush_engine::Credentials::Omit
            || req.header("authorization").is_some()
            || !own(&req.url)
            || !own(&res.url)
        {
            return None;
        }
        let ask = loader
            .net
            .login_wanted(&res.url, res.status, &res.headers)
            .filter(|a| matches!(a.challenge, rush_net::Challenge::Basic(_)))?;
        let doc = self.nav_gen.load(Ordering::SeqCst);
        if self.login.swap(doc, Ordering::SeqCst) == doc && !retry {
            return None;
        }
        let given = WAITING.fetch_add(1, Ordering::SeqCst) < MAX_WAITING && {
            self.login_open.store(true, Ordering::Relaxed);
            let given = crate::login::ask(loader, &res.url, ask, retry, |w| {
                (self.sink)(self.id, HostEvent::Login(Box::new(w)))
            });
            self.login_open.store(false, Ordering::Relaxed);
            self.more_time();
            given
        };
        WAITING.fetch_sub(1, Ordering::SeqCst);
        if given {
            self.login.store(u64::MAX, Ordering::SeqCst);
        }
        Some(given)
    }

    /// O batimento pendente ganha um prazo inteiro.
    fn more_time(&self) {
        if let Ok(mut p) = self.ping.lock() {
            if let Some((_, at)) = p.as_mut() {
                *at = Instant::now();
            }
        }
    }

    fn end_hung(&self) {
        self.hung.store(true, Ordering::Relaxed);
        match &self.child {
            Some(c) => c.kill(),
            // Thread: não há como matar; a aba é dada como perdida.
            None => self.gone("a página parou de responder".into()),
        }
        if let Ok(mut p) = self.ping.lock() {
            *p = None;
        }
    }

    /// Mensagem inválida ou fora do protocolo: o renderer é tratado como
    /// comprometido e encerrado.
    fn hostile(&self, why: &str) {
        eprintln!("rush: renderer {} encerrado: {why}", self.id);
        self.kill();
        self.gone(format!("o processo da página violou o protocolo ({why})"));
    }
}

/// Seção de quadros do lado do navegador.
struct Surf {
    shm: rush_sys::Shm,
    w: u32,
    h: u32,
}

/// Um renderer visto do navegador.
pub struct Host {
    pub id: u64,
    shared: Arc<Shared>,
    loader: Arc<AppLoader>,
    surface: Option<Surf>,
    /// Sem memória compartilhada (fora do Windows): pixels pela mensagem.
    inline: bool,
    view: Viewport,
    /// Tamanho (px físicos) da superfície pedida por último.
    size: (u32, u32),
    /// Site (esquema + domínio registrável) do documento atual.
    pub site: String,
    /// Descrição da sandbox aplicada.
    pub sandbox: String,
    /// Tempo para criar o processo (ms).
    pub spawn_ms: f64,
    /// Políticas do próximo documento ([`Host::protect`]): as CSP, o dono e
    /// a do `Referer`.
    protect: (Vec<(bool, String)>, String, u8),
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

const NO_GUARD: u64 = u64::MAX;

/// Teto de pedidos de rede em curso por renderer.
const MAX_IN_FLIGHT: usize = 512;

/// Prazo do batimento: sem `Pong` nesse tempo, o renderer é dado como
/// travado — a aba pergunta o que fazer; quem não tem a quem perguntar é
/// encerrado (`RUSH_HANG_MS` muda; padrão 10 s).
fn hang_timeout() -> Duration {
    let ms = std::env::var("RUSH_HANG_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(10_000u64);
    Duration::from_millis(ms.max(200))
}

/// Fuso da pessoa para o renderer (`--tz=America/Sao_Paulo`), lido uma vez.
fn zone_arg() -> Option<String> {
    static ZONE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    ZONE.get_or_init(|| rush_webapi::system_zone_name().map(|z| format!("--tz={z}")))
        .clone()
}

/// Manda ao processo de `shared` de outra thread, enquanto ele existir.
fn sender_of(shared: &Arc<Shared>) -> platform::Sender {
    let w = Arc::downgrade(shared);
    Arc::new(move |m: &ToRenderer| w.upgrade().is_some_and(|s| s.send(m)))
}

impl Host {
    /// Cria o renderer e manda o `Init`.
    pub fn spawn(iso: Isolation, loader: Arc<AppLoader>, sink: Sink, js: bool) -> io::Result<Host> {
        let t0 = Instant::now();
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let (child, to_child, from_child, sandbox) = match iso {
            Isolation::Process { sandbox } => {
                let exe = std::env::current_exe()?;
                let opts = rush_sys::SpawnOptions {
                    sandbox,
                    ..Default::default()
                };
                let mut args = vec!["--renderer".to_string()];
                args.extend(zone_arg());
                let (child, io) = rush_sys::Child::spawn(&exe, &args, &opts)?;
                let desc = format!("processo {} ({})", child.pid(), child.sandbox().describe());
                (Some(child), io.to_child, io.from_child, desc)
            }
            Isolation::Thread => {
                let (r_in, w_in) = rush_ipc::mem_pipe();
                let (r_out, w_out) = rush_ipc::mem_pipe();
                std::thread::Builder::new()
                    .name(format!("rush-renderer-{id}"))
                    .spawn(move || {
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            crate::renderer::run(Box::new(r_in), Box::new(w_out), true)
                        }));
                    })?;
                (
                    None,
                    Box::new(w_in) as Box<dyn Write + Send>,
                    Box::new(r_out) as Box<dyn io::Read + Send>,
                    "thread do navegador (sem isolamento)".to_string(),
                )
            }
        };
        let shared = Arc::new(Shared {
            netlog: Arc::default(),
            frames_asked: Mutex::default(),
            id,
            writer: Mutex::new(Some(to_child)),
            lock: Mutex::new(None),
            frame: Mutex::new(None),
            hello: AtomicBool::new(false),
            ping: Mutex::new(None),
            last_ping: Mutex::new(Instant::now()),
            ping_seq: AtomicU64::new(0),
            ask_hung: AtomicBool::new(false),
            panic: Mutex::new(None),
            hung: AtomicBool::new(false),
            dead: AtomicBool::new(false),
            child,
            nav_gen: AtomicU64::new(0),
            nav: AtomicU64::new(0),
            dialog: Mutex::new(None),
            dialog_shown: AtomicBool::new(false),
            guard: AtomicU64::new(NO_GUARD),
            fresh: AtomicBool::new(false),
            login: AtomicU64::new(u64::MAX),
            login_open: AtomicBool::new(false),
            in_flight: AtomicUsize::new(0),
            flows: Mutex::new(HashMap::new()),
            sockets: Mutex::new(HashMap::new()),
            sink,
            gone_sent: AtomicBool::new(false),
            audio: Arc::default(),
            busy: Arc::default(),
        });
        spawn_reader(shared.clone(), from_child, loader.clone())?;
        watchdog()
            .lock()
            .map_err(|_| io::ErrorKind::Other)?
            .push(Arc::downgrade(&shared));
        shared.send(&ToRenderer::Init {
            js,
            reduced_motion: rush_engine::prefers_reduced_motion(),
        });
        Ok(Host {
            id,
            shared,
            loader,
            surface: None,
            inline: !cfg!(windows),
            view: Viewport {
                width: 0.0,
                height: 0.0,
                scale: 1.0,
            },
            size: (0, 0),
            site: String::new(),
            sandbox,
            spawn_ms: t0.elapsed().as_secs_f64() * 1000.0,
            protect: Default::default(),
        })
    }

    pub fn send(&self, m: &ToRenderer) -> bool {
        self.shared.send(m)
    }

    /// Registro de rede deste processo.
    pub fn netlog(&self) -> &Arc<crate::netlog::NetLog> {
        &self.shared.netlog
    }

    /// Se travar, a janela pergunta à pessoa (esperar ou encerrar).
    pub fn ask_when_hung(&self) {
        self.shared.ask_hung.store(true, Ordering::Relaxed);
    }

    /// "Esperar": mais um prazo inteiro antes de perguntar de novo.
    pub fn keep_waiting(&self) {
        self.shared.more_time();
        self.shared.hung.store(false, Ordering::Relaxed);
    }

    /// O diálogo `id` está na tela, à espera da pessoa.
    pub fn dialog_shown(&self) {
        self.shared.dialog_shown.store(true, Ordering::Relaxed);
    }

    /// Resposta da pessoa a um diálogo da página (`None`: cancelou). O texto
    /// só importa num `prompt()`.
    pub fn answer_dialog(&self, id: u32, answer: Option<String>) {
        self.shared.dialog_done(Some(id), answer);
    }

    /// Origem do documento da navegação `nav`, da página ou de um quadro.
    /// `None`: outro documento, ou um sem origem.
    pub fn dialog_origin(&self, nav: u64) -> Option<String> {
        let lock = self.shared.lock.lock().ok()?;
        if self.shared.nav.load(Ordering::SeqCst) != nav {
            return None;
        }
        match self.shared.frame() {
            Some(f) => f.origin,
            None => origin_of(lock.as_deref()?),
        }
    }

    /// Origem do documento à vista. `None`: um sem origem.
    pub fn origin(&self) -> Option<String> {
        self.dialog_origin(self.shared.nav.load(Ordering::SeqCst))
    }

    /// O número do documento de agora.
    pub fn nav(&self) -> u64 {
        self.shared.nav.load(Ordering::SeqCst)
    }

    /// O documento escuta `beforeunload`.
    pub fn guarded(&self) -> bool {
        self.alive()
            && self.shared.guard.load(Ordering::SeqCst) == self.shared.nav.load(Ordering::SeqCst)
    }

    /// Vale perguntar à página antes de sair dela? Só se ela escuta
    /// `beforeunload` e a pessoa mexeu nela.
    pub fn guards_exit(&self) -> bool {
        self.guarded() && crate::policy::activated(self.id, None)
    }

    /// "Encerrar": derruba o processo travado; o aviso de fim chega como em
    /// qualquer queda.
    pub fn kill_hung(&self) {
        self.shared.end_hung();
    }

    /// Mensagem e pilha do panic que derrubou o processo, se houve.
    pub fn panic_text(&self) -> Option<String> {
        self.shared.panic.lock().ok()?.take()
    }

    pub fn alive(&self) -> bool {
        !self.shared.dead.load(Ordering::Relaxed)
    }

    /// Som da aba (silenciar, tocando agora, reprodução automática).
    pub fn audio(&self) -> &crate::tab_audio::TabAudio {
        &self.shared.audio
    }

    pub fn busy(&self) -> &crate::sleep::Busy {
        &self.shared.busy
    }

    pub fn pid(&self) -> Option<u32> {
        self.shared.child.as_ref().map(rush_sys::Child::pid)
    }

    pub fn memory(&self) -> Option<rush_sys::Memory> {
        self.shared.child.as_ref().and_then(rush_sys::Child::memory)
    }

    /// CPU gasta pelo renderer até agora (`None` na mesma thread).
    pub fn cpu_time(&self) -> Option<Duration> {
        self.shared
            .child
            .as_ref()
            .and_then(rush_sys::Child::cpu_time)
    }

    /// Os cabeçalhos do próximo [`commit`](Self::commit) que dizem o que o
    /// documento pode (CSP, `Referrer-Policy`), e o endereço que `'self'` quer
    /// dizer neles (vazio: o do documento).
    pub fn protect(&mut self, headers: &[(String, String)], owner: String) {
        let mut policy = rush_net::csp::Policy::from_headers(headers);
        policy.truncate(rush_ipc::MAX_POLICIES);
        for (_, p) in &mut policy {
            // Uma que não cabe na mensagem não pode sumir: fecha tudo.
            if p.len() > rush_ipc::MAX_TEXT {
                *p = "default-src 'none'".into();
            }
        }
        self.protect = (policy, owner, Referrer::code(referrer_of(headers)));
    }

    /// Entrega o documento buscado pelo navegador (ou o erro da busca) e
    /// trava o processo na origem dele.
    pub fn commit(&mut self, nav: u64, url: &str, res: Result<Resource, String>) {
        let (policy, owner, referrer) = std::mem::take(&mut self.protect);
        let (final_url, commit) = match res {
            Ok(r) => (
                r.url.clone(),
                Commit {
                    nav,
                    url: r.url,
                    status: r.status,
                    content_type: r.content_type,
                    body: r.body,
                    error: None,
                    policy,
                    owner,
                    referrer,
                },
            ),
            Err(e) => (
                url.to_string(),
                Commit {
                    nav,
                    url: url.to_string(),
                    status: 0,
                    content_type: String::new(),
                    body: Vec::new(),
                    error: Some(e.chars().take(4000).collect()),
                    policy: Vec::new(),
                    owner: String::new(),
                    referrer: 0,
                },
            ),
        };
        self.shared.nav_gen.fetch_add(1, Ordering::SeqCst);
        self.shared.drop_flows();
        // Um diálogo da página anterior seguraria o script dela, e com ele o
        // documento novo.
        self.shared.dialog_done(None, None);
        if let Ok(mut ws) = self.shared.sockets.lock() {
            for (_, h) in ws.drain() {
                h.close(1001, "nova navegação");
            }
        }
        self.site = site_of(&final_url);
        let frame = self.shared.frame();
        let key = match &frame {
            Some(f) => f.storage_key(),
            None => origin_of(&final_url),
        };
        let storage_entries = key
            .as_deref()
            .map(|k| crate::storage::shared_storage().load_origin(k))
            .unwrap_or_default();
        // Serviços de plataforma: o documento novo, a origem travada e o
        // Service Worker que o controla (lido de forma síncrona pela página).
        // Quadros não são controlados por Service Worker.
        let controller = match &frame {
            Some(_) => None,
            None => crate::sw::controller_for(&final_url),
        };
        let place = frame.map(|f| (f.origin.unwrap_or_else(|| "null".into()), key));
        platform::attach(self.id, &final_url, self.sender(), controller, false, place);
        self.send(&ToRenderer::PlatformEvent {
            name: "sw.init".into(),
            data: controller.map_or(rush_ipc::PVal::Null, crate::sw::controller_info),
        });
        if let Ok(mut l) = self.shared.lock.lock() {
            *l = Some(final_url);
            self.shared.nav.store(nav, Ordering::SeqCst);
            self.shared.guard.store(NO_GUARD, Ordering::SeqCst);
        }
        // Documento novo: a ativação do usuário e a contagem do bloqueador
        // recomeçam.
        crate::policy::clear_activation(self.id);
        crate::pip::forget(self.id);
        crate::adblock::page_started(self.id);
        self.send(&ToRenderer::StorageData {
            id: 0,
            entries: storage_entries,
        });
        self.send(&ToRenderer::Commit(commit));
    }

    /// Este processo passa a mostrar um `<iframe>` (antes do `commit`).
    pub fn set_frame(&self, lock: FrameLock) {
        if let Ok(mut f) = self.shared.frame.lock() {
            *f = Some(lock);
        }
    }

    /// Origem do documento, se ele ainda é o da navegação `nav`.
    pub fn fill_origin(&self, nav: u64) -> Option<String> {
        fill_origin(&self.shared, nav)
    }

    /// Os recursos do documento vêm da rede, e não do que está guardado.
    pub fn set_fresh(&self, on: bool) {
        self.shared.fresh.store(on, Ordering::Relaxed);
    }

    /// Como mandar mensagens a este renderer de outra thread (eventos de
    /// plataforma, respostas atrasadas).
    pub fn sender(&self) -> platform::Sender {
        sender_of(&self.shared)
    }

    /// Este renderer passa a rodar o Service Worker de `url` (a origem fica
    /// travada no script). `init`: registração e versão (`sw.init`).
    pub fn start_service_worker(&mut self, url: &str, script: &[u8], init: rush_ipc::PVal) {
        self.site = site_of(url);
        if let Ok(mut l) = self.shared.lock.lock() {
            *l = Some(url.to_string());
        }
        self.send(&ToRenderer::PlatformEvent {
            name: "sw.init".into(),
            data: init,
        });
        self.send(&ToRenderer::StartServiceWorker {
            url: url.to_string(),
            script: script.to_vec(),
        });
    }

    /// Viewport (px CSS) e superfície de `w`×`h` px físicos. A seção só é
    /// recriada quando não cabe (arredondada para cima, para o arraste da
    /// borda da janela não criar uma por quadro).
    pub fn resize(&mut self, view: Viewport, (w, h): (u32, u32)) {
        if self.surface.is_some() && view == self.view && (w, h) == self.size {
            return;
        }
        self.view = view;
        self.size = (w, h);
        let w = w.clamp(1, rush_ipc::MAX_SIDE);
        let h = h.clamp(1, rush_ipc::MAX_SIDE);
        let need = w as usize * h as usize * 4;
        if !self.inline {
            let fits = self.surface.as_ref().is_some_and(|s| s.shm.len() >= need);
            if !fits {
                let round = |v: u32| (v.div_ceil(256) * 256).min(rush_ipc::MAX_SIDE) as usize;
                let cap = (round(w) * round(h) * 4).max(need);
                match rush_sys::Shm::create(cap) {
                    Ok(shm) => self.surface = Some(Surf { shm, w, h }),
                    Err(_) => {
                        self.inline = true;
                        self.surface = None;
                    }
                }
            }
        }
        let surface = match self.surface.as_mut() {
            Some(s) if !self.inline => {
                s.w = w;
                s.h = h;
                let handle = match &self.shared.child {
                    Some(c) => c.share(&s.shm),
                    None => s.shm.share_with_self(),
                };
                match handle {
                    Ok(handle) => Surface {
                        width: w,
                        height: h,
                        handle,
                        bytes: s.shm.len() as u64,
                    },
                    Err(_) => Surface {
                        width: w,
                        height: h,
                        handle: 0,
                        bytes: 0,
                    },
                }
            }
            _ => Surface {
                width: w,
                height: h,
                handle: 0,
                bytes: 0,
            },
        };
        if surface.handle == 0 {
            self.inline = true;
        }
        self.send(&ToRenderer::Resize {
            view,
            surface: Some(surface),
        });
    }

    /// Aba em segundo plano: o renderer solta layout e raster, e a seção
    /// some dos dois lados.
    pub fn hide(&mut self) {
        platform::set_visible(self.id, false);
        self.set_front(false);
        self.send(&ToRenderer::Visibility(false));
        self.send(&ToRenderer::Resize {
            view: self.view,
            surface: None,
        });
        self.surface = None;
        self.size = (0, 0);
    }

    /// Visível mas sem nada a desenhar (um quadro fora da tela ou sem
    /// caixa): roda com o tamanho `view`, sem superfície.
    pub fn park(&mut self, view: Viewport) {
        if self.surface.is_none() && self.size == (0, 0) && self.view == view {
            return;
        }
        self.view = view;
        self.size = (0, 0);
        self.surface = None;
        self.send(&ToRenderer::Resize {
            view,
            surface: None,
        });
    }

    pub fn show(&mut self, view: Viewport, size: (u32, u32)) {
        self.resize(view, size);
        self.appear();
    }

    /// A aba à vista passa na frente dos outros programas.
    fn set_front(&self, front: bool) {
        if let Some(c) = &self.shared.child {
            c.set_front(front);
        }
    }

    /// À vista, com ou sem superfície.
    pub fn appear(&self) {
        platform::set_visible(self.id, true);
        self.set_front(true);
        self.send(&ToRenderer::Visibility(true));
    }

    /// Copia os retângulos do quadro para `dst` (`dw`×`dh` px) e libera a
    /// superfície (`FrameAck`). Devolve `false` se o quadro não serve (de um
    /// tamanho antigo); ele é confirmado mesmo assim.
    pub fn take_frame(&self, f: &Frame, dst: &mut [u32], dw: u32, dh: u32) -> bool {
        let ok = (f.width, f.height) == self.size
            && (f.width, f.height) == (dw, dh)
            && dst.len() >= dw as usize * dh as usize;
        if ok {
            match (&f.pixels, &self.surface) {
                (Some(px), _) => {
                    let mut at = 0usize;
                    for r in &f.rects {
                        for y in 0..r.h as usize {
                            let n = r.w as usize;
                            let d = (r.y as usize + y) * dw as usize + r.x as usize;
                            dst[d..d + n].copy_from_slice(&px[at..at + n]);
                            at += n;
                        }
                    }
                }
                (None, Some(s)) => {
                    for r in &f.rects {
                        s.shm.copy_rect_out(
                            f.width as usize,
                            (r.x as usize, r.y as usize, r.w as usize, r.h as usize),
                            dst,
                            dw as usize,
                            r.x as usize,
                            r.y as usize,
                        );
                    }
                }
                (None, None) => {}
            }
        }
        self.send(&ToRenderer::FrameAck);
        ok
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        platform::detach(self.id);
        crate::adblock::page_gone(self.id);
        self.loader.net.flush();
        self.shared.send(&ToRenderer::Shutdown);
        // Fechar o cano encerra a thread (`--single-process`); o processo
        // morre com o Job.
        if let Ok(mut w) = self.shared.writer.lock() {
            *w = None;
        }
        self.shared.dead.store(true, Ordering::Relaxed);
        self.shared.gone_sent.store(true, Ordering::Relaxed);
        self.shared.kill();
    }
}

/// Site de uma URL: esquema + domínio registrável (`https://exemplo.com.br`).
/// Documentos do mesmo site dividem o processo; outro site, processo novo.
pub fn site_of(url: &str) -> String {
    // O modo leitura mostra texto de sites: não divide o processo com as
    // outras páginas internas.
    if crate::reader::is_reader(url) {
        return crate::reader::URL.to_string();
    }
    match origin_of(url) {
        Some(o) => {
            let (scheme, rest) = o.split_once("://").unwrap_or(("", &o));
            let host = rest.rsplit_once(':').map_or(rest, |(h, p)| {
                if p.bytes().all(|b| b.is_ascii_digit()) {
                    h
                } else {
                    rest
                }
            });
            format!("{scheme}://{}", rush_net::registrable_domain(host))
        }
        None => url.split(':').next().unwrap_or("").to_string() + ":",
    }
}

fn exit_reason(code: Option<i64>) -> String {
    match code {
        Some(0xC000_0409) => "o processo da página foi abortado".into(),
        Some(0xC000_0005) => "o processo da página fez um acesso inválido à memória".into(),
        Some(0xC000_0017) | Some(0xC000_012D) => "o processo da página ficou sem memória".into(),
        Some(0xC000_00FD) => "estouro de pilha no processo da página".into(),
        Some(0xE052_5553) => "o processo da página caiu (about:crash)".into(),
        Some(0xDEAD) => "o processo da página foi encerrado".into(),
        Some(c) => format!("o processo da página terminou (código {c:#x})"),
        None => "o processo da página terminou".into(),
    }
}

fn spawn_reader(
    shared: Arc<Shared>,
    mut input: Box<dyn io::Read + Send>,
    loader: Arc<AppLoader>,
) -> io::Result<()> {
    std::thread::Builder::new()
        .name(format!("rush-host-{}", shared.id))
        .spawn(move || {
            let media = crate::media::MediaManager::with_audio(Arc::clone(&shared.audio));
            media.set_host(shared.id);
            {
                let sh = Arc::clone(&shared);
                media.set_cdm_notify(move |m| {
                    sh.send(&m);
                });
            }
            let mut autoplay = crate::policy::AutoplayGate::default();
            loop {
                let bytes = match read_message(&mut input) {
                    Ok(Some(b)) => b,
                    Ok(None) => break,
                    Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                        shared.hostile("tamanho de mensagem inválido");
                        break;
                    }
                    Err(_) => break,
                };
                let msg = match ToBrowser::decode(&bytes) {
                    Ok(m) => m,
                    Err(e) => {
                        shared.hostile(e.0);
                        break;
                    }
                };
                if !shared.hello.load(Ordering::Relaxed) {
                    match msg {
                        ToBrowser::Hello { version, .. } if version == rush_ipc::VERSION => {
                            shared.hello.store(true, Ordering::Relaxed);
                            continue;
                        }
                        _ => {
                            shared.hostile("sem Hello ou versão diferente");
                            break;
                        }
                    }
                }
                match msg {
                    ToBrowser::Hello { .. } => {
                        shared.hostile("Hello repetido");
                        break;
                    }
                    ToBrowser::Fetch { id, req } => submit(&shared, &loader, id, req, false),
                    ToBrowser::FetchStream { id, req } => submit(&shared, &loader, id, req, true),
                    ToBrowser::StreamCancel(id) => {
                        if let Some(f) = shared.flow(id) {
                            f.abort();
                            drop_waiting(&shared, id);
                        }
                    }
                    ToBrowser::StreamAck { id, bytes } => {
                        if let Some(f) = shared.flow(id) {
                            f.ack(bytes as usize);
                        }
                    }
                    ToBrowser::NextFrame(id) => {
                        if let Ok(mut asked) = shared.frames_asked.lock() {
                            if asked.len() < MAX_FRAMES_ASKED {
                                asked.insert(id);
                            }
                        }
                    }
                    ToBrowser::WsOpen { id, url, protocols } => {
                        open_ws(&shared, &loader, id, url, protocols);
                    }
                    ToBrowser::WsSend { id, binary, data } => {
                        shared.busy.note_socket();
                        let handle = shared.sockets.lock().ok().and_then(|s| s.get(&id).cloned());
                        if let Some(h) = handle {
                            if binary {
                                h.send_binary(&data);
                            } else if let Ok(text) = std::str::from_utf8(&data) {
                                h.send_text(text);
                            }
                        }
                    }
                    ToBrowser::WsClose { id, code, reason } => {
                        let handle = shared.sockets.lock().ok().and_then(|s| s.get(&id).cloned());
                        if let Some(h) = handle {
                            h.close(code, &reason);
                        }
                    }
                    ToBrowser::GetCode { id, key } => {
                        let code = code::get(&shared, &loader.net, &key);
                        shared.send(&ToRenderer::CodeValue { id, code });
                    }
                    ToBrowser::PutCode { nav, key, code } => {
                        code::put(&shared, &loader.net, nav, &key, code)
                    }
                    ToBrowser::GetCookie { id, url } => {
                        let value = if !cookie_allowed(&shared, &url) {
                            None
                        } else if let Some(f) = shared.frame() {
                            Some(loader.net.script_cookies(&url, Some(&f.context)))
                        } else {
                            loader.document_cookie(&url)
                        };
                        shared.send(&ToRenderer::CookieValue { id, value });
                    }
                    ToBrowser::SetCookie { url, cookie } => {
                        if !cookie_allowed(&shared, &url) {
                            // Origem de outro documento.
                        } else if let Some(f) = shared.frame() {
                            loader
                                .net
                                .set_script_cookie(&url, Some(&f.context), &cookie);
                        } else {
                            loader.set_document_cookie(&url, &cookie);
                        }
                    }
                    ToBrowser::GetStorage { id, url } => {
                        let entries = shared
                            .storage_key(&url)
                            .map(|k| crate::storage::shared_storage().load_origin(&k))
                            .unwrap_or_default();
                        shared.send(&ToRenderer::StorageData { id, entries });
                    }
                    ToBrowser::SetStorage { url, entries } => {
                        if let Some(k) = shared.storage_key(&url) {
                            crate::storage::shared_storage().save_origin(&k, entries);
                        }
                    }
                    ToBrowser::Dialog(a) => {
                        if shared.dialog_asked(&a) {
                            (shared.sink)(shared.id, HostEvent::Msg(ToBrowser::Dialog(a)));
                        }
                    }
                    ToBrowser::UnloadGuard { nav, on } => {
                        if nav == shared.nav.load(Ordering::SeqCst) {
                            let g = if on { nav } else { NO_GUARD };
                            shared.guard.store(g, Ordering::SeqCst);
                        }
                    }
                    ToBrowser::Committed { .. } => {
                        loader.net.flush();
                        (shared.sink)(shared.id, HostEvent::Msg(msg));
                    }
                    ToBrowser::Typed(on) => shared.busy.set_typed(on),
                    ToBrowser::Pong(n) => {
                        if let Ok(mut p) = shared.ping.lock() {
                            if p.is_some_and(|(s, _)| s == n) {
                                *p = None;
                            }
                        }
                        if shared.hung.swap(false, Ordering::Relaxed) {
                            (shared.sink)(shared.id, HostEvent::Hung(false));
                        }
                    }
                    ToBrowser::Panic(text) => {
                        if let Ok(mut p) = shared.panic.lock() {
                            *p = Some(text);
                        }
                    }
                    ToBrowser::Cdm(req) => {
                        // EME: o CDM fica aqui, ao lado dos players.
                        for r in media.handle_cdm(req) {
                            shared.send(&ToRenderer::Cdm(r));
                        }
                    }
                    ToBrowser::Spell(a) => crate::spell::check(a, sender_of(&shared)),
                    ToBrowser::Platform { id, method, args } => {
                        if platform::route_of(&method) == Route::Window {
                            (shared.sink)(
                                shared.id,
                                HostEvent::Msg(ToBrowser::Platform { id, method, args }),
                            );
                        } else {
                            let w = Arc::downgrade(&shared);
                            platform::call(
                                shared.id,
                                &method,
                                args,
                                Box::new(move |result| {
                                    if let Some(s) = w.upgrade() {
                                        s.send(&ToRenderer::PlatformReply { id, result });
                                    }
                                }),
                            );
                        }
                    }
                    ToBrowser::MediaCommand { id, cmd } => {
                        let asked = matches!(cmd, rush_ipc::MediaCommandKind::Play);
                        let mut cmd = autoplay.filter(shared.id, id, cmd);
                        let kept = matches!(cmd, rush_ipc::MediaCommandKind::Play);
                        crate::pip::note(shared.id, id, &cmd);
                        let mut rules = Default::default();
                        if let rush_ipc::MediaCommandKind::Load(load) = &mut cmd {
                            let lock = shared.lock.lock().ok().and_then(|l| l.clone());
                            let media = rush_filter::Kind::Media;
                            let url = &mut load.url;
                            if crate::adblock::check(shared.id, lock.as_deref(), url, media)
                                .is_err()
                            {
                                // Endereço que não abre: o elemento recebe o
                                // erro de sempre.
                                *url = "about:bloqueado".into();
                            }
                            rules = load.clone();
                        }
                        let sh = Arc::clone(&shared);
                        let l: Arc<dyn rush_engine::ResourceLoader> =
                            Arc::new(MediaLoader::new(&shared, &loader, rules));
                        let fwd = Arc::new(Mutex::new(FrameForward::default()));
                        let dispose = matches!(cmd, rush_ipc::MediaCommandKind::Dispose);
                        // Reprodução automática bloqueada para o site: sem
                        // gesto recente da pessoa, o `play()` volta a pausar.
                        let refuse = kept && !shared.audio.may_start();
                        let send = move |msg| match msg {
                            ToRenderer::MediaFrame { id, w, h, rgba } => {
                                forward_video_frame(&sh, &fwd, id, w, h, rgba);
                            }
                            m => {
                                if let ToRenderer::MediaState(st) = &m {
                                    let on = !st.paused && !st.ended && !st.error && st.audible;
                                    if sh.audio.update(st.id, on).is_some() {
                                        (sh.sink)(sh.id, HostEvent::Audio);
                                    }
                                }
                                sh.send(&m);
                            }
                        };
                        media.handle_command(id, cmd, &l, &send);
                        if refuse {
                            media.handle_command(id, rush_ipc::MediaCommandKind::Pause, &l, &send);
                        }
                        // O estado do motor não conta isto à página: durante
                        // a carga, ele está pausado de qualquer jeito.
                        if refuse || asked && !kept {
                            shared.send(&ToRenderer::MediaRefused(id));
                        }
                        if dispose && shared.audio.update(id, false).is_some() {
                            (shared.sink)(shared.id, HostEvent::Audio);
                        }
                    }
                    ToBrowser::NavigatePost { post, .. }
                    | ToBrowser::Frames(rush_ipc::frames::FrameOut::Navigate {
                        post: Some(post),
                        ..
                    }) if !form_type(&post.content_type) => {
                        shared.hostile("formulário com tipo que formulário não manda");
                        break;
                    }
                    ToBrowser::NavigatePost { url, post } => {
                        // Um quadro navega por `FrameOut`, que confere o que
                        // ele pode.
                        let at = shared.lock.lock().ok().and_then(|l| l.clone());
                        if let Some(at) = at.filter(|_| !shared.in_frame()) {
                            let origin = origin_of(&at);
                            (shared.sink)(
                                shared.id,
                                HostEvent::Form {
                                    url,
                                    post,
                                    from: (at, origin),
                                },
                            );
                        }
                    }
                    ToBrowser::Fill(event) => {
                        if let Some(origin) = fill_origin(&shared, event.nav) {
                            (shared.sink)(shared.id, HostEvent::Fill { origin, event });
                        }
                    }
                    // Canal das páginas internas: só de um processo travado
                    // numa delas (about:settings e afins).
                    ToBrowser::Privileged(_)
                        if shared.in_frame()
                            || !crate::privileged::allowed(
                                shared.lock.lock().ok().and_then(|l| l.clone()).as_deref(),
                            ) =>
                    {
                        shared.hostile("canal das páginas internas fora delas");
                        break;
                    }
                    // Histórico, favoritos e downloads: as chamadas aos dados
                    // rodam fora da janela (listas grandes, arquivos) e a
                    // resposta volta direto pelo canal.
                    ToBrowser::Privileged(text) if is_data_call(&shared, &text) => {
                        let sh = Arc::clone(&shared);
                        let l = Arc::clone(&loader);
                        let at = shared.lock.lock().ok().and_then(|l| l.clone());
                        let _ = std::thread::Builder::new()
                            .name("rush-internal".into())
                            .spawn(move || {
                                let at = at.unwrap_or_default();
                                if let Some(reply) =
                                    crate::internal_api::route(&l, sh.id, &at, &text)
                                {
                                    sh.send(&ToRenderer::Privileged(reply));
                                }
                            });
                    }
                    // O endereço que a página diz ter decide contexto, cookies
                    // e o que os quadros dela alcançam: só dentro do
                    // documento da trava.
                    ToBrowser::Url(u) | ToBrowser::HistoryPush(u) if !shared.at_home(&u) => {}
                    ToBrowser::PostMessage {
                        target_origin,
                        data,
                        source_url,
                        to_opener,
                    } => {
                        let at = shared.lock.lock().ok().and_then(|l| l.clone());
                        let source_url = match at {
                            Some(at) if !same_document(&at, &source_url) => at,
                            _ => source_url,
                        };
                        let m = ToBrowser::PostMessage {
                            target_origin,
                            data,
                            source_url,
                            to_opener,
                        };
                        (shared.sink)(shared.id, HostEvent::Msg(m));
                    }
                    m => (shared.sink)(shared.id, HostEvent::Msg(m)),
                }
            }
            if shared.dead.load(Ordering::Relaxed) && shared.gone_sent.load(Ordering::Relaxed) {
                return;
            }
            let code = shared
                .child
                .as_ref()
                .and_then(|c| c.wait_timeout(Duration::from_millis(1000)));
            let reason = if shared.hung.load(Ordering::Relaxed) {
                "a página parou de responder".to_string()
            } else {
                exit_reason(code)
            };
            shared.gone(reason);
        })
        .map(|_| ())
}

/// Pedido `call` do canal vindo de `about:history`, `about:bookmarks` ou
/// `about:downloads` (o processo já passou pela trava de origem).
fn is_data_call(shared: &Shared, text: &str) -> bool {
    let lock = shared.lock.lock().ok().and_then(|l| l.clone());
    lock.as_deref()
        .is_some_and(|l| crate::internal_api::may_call(l, text))
}

fn cookie_allowed(shared: &Shared, url: &str) -> bool {
    if shared.frame().is_some_and(|f| f.origin.is_none()) {
        return false;
    }
    let lock = shared.lock.lock().ok().and_then(|l| l.clone());
    match (lock.as_deref().and_then(origin_of), origin_of(url)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// A origem que vale para um aviso de preenchimento: a da trava, e só se
/// quem fala é o documento atual. O aviso de um documento que já saiu não
/// vai parar na conta do seguinte.
///
/// Um `<iframe>` não participa: a pessoa vê o endereço da página de fora, não
/// o do quadro, e não teria como saber a quem entrega a senha.
fn fill_origin(shared: &Shared, nav: u64) -> Option<String> {
    if shared.in_frame() {
        return None;
    }
    let lock = shared.lock.lock().ok()?;
    if shared.nav.load(Ordering::SeqCst) != nav {
        return None;
    }
    rush_vault::origin_of(lock.as_deref()?)
}

// --------------------------------------------------------- serviço de rede

/// ORB pequeno: o que um documento de outra origem não pode ler em modo
/// `no-cors` não chega ao processo da página.
pub fn orb_should_strip(req: &Request, res: &Response) -> bool {
    let cross = origin_of(&res.url) != req.origin;
    if !cross || req.mode != RequestMode::NoCors {
        return false;
    }
    let ct = res.content_type().to_ascii_lowercase();
    let mime = ct.split(';').next().unwrap_or("").trim().to_string();
    let nosniff = res
        .header("x-content-type-options")
        .is_some_and(|v| v.to_ascii_lowercase().contains("nosniff"));
    let json = mime == "application/json" || mime == "text/json" || mime.ends_with("+json");
    let html = mime == "text/html";
    let xml = (mime == "text/xml" || mime == "application/xml" || mime.ends_with("+xml"))
        && !mime.contains("svg");
    let opaque_fetch = matches!(
        req.destination,
        Destination::Fetch | Destination::EventSource
    ) && res.kind == rush_engine::ResponseType::Opaque;
    json || ((html || xml) && nosniff) || opaque_fetch
}

pub fn orb_filter(req: &Request, mut res: Response) -> Response {
    if orb_should_strip(req, &res) {
        res.body.clear();
        res.headers.retain(|(k, _)| k == "content-type");
    }
    res
}

struct Job {
    shared: Arc<Shared>,
    loader: Arc<AppLoader>,
    id: u32,
    nav_gen: u64,
    req: Request,
    streaming: bool,
    flow: Arc<Flow>,
}

/// Pedidos em curso ao mesmo tempo, de todas as abas. O limite que vale para
/// um servidor é o de conexões, no `rush-net`; este só existe para uma página
/// não criar threads sem fim. Nenhum processo de página fica com todas
/// ([`Crew`]).
const NET_WORKERS: usize = 256;

/// O grupo é o processo da página.
fn pool() -> &'static Arc<Crew<u64, Job>> {
    static POOL: OnceLock<Arc<Crew<u64, Job>>> = OnceLock::new();
    POOL.get_or_init(|| Crew::new("rush-net", NET_WORKERS, |_| usize::MAX, |_, j| net_job(j)))
}

/// Tira da fila o que ainda não saiu.
fn drop_waiting(shared: &Arc<Shared>, id: u32) {
    for j in pool().take_waiting(|j| j.id == id && Arc::ptr_eq(&j.shared, shared)) {
        shared.flow_done(id, &j.flow);
    }
}

fn submit(
    shared: &Arc<Shared>,
    loader: &Arc<AppLoader>,
    id: u32,
    req: FetchRequest,
    streaming: bool,
) {
    let nav_gen = shared.nav_gen.load(Ordering::Acquire);
    if shared.in_flight.fetch_add(1, Ordering::Relaxed) >= MAX_IN_FLIGHT {
        shared.in_flight.fetch_sub(1, Ordering::Relaxed);
        let msg = "pedidos demais em curso".to_string();
        if streaming {
            shared.send(&ToRenderer::StreamEnd {
                id,
                error: Some(msg),
            });
        } else {
            shared.send(&ToRenderer::FetchDone {
                id,
                result: Err(msg),
            });
        }
        return;
    }
    let req = convert::request_from_ipc(req);
    let flow = Flow::new(&req.method);
    if let Ok(mut f) = shared.flows.lock() {
        f.insert(id, flow.clone());
    }
    let prio = req.destination.priority();
    let job = Job {
        shared: shared.clone(),
        loader: loader.clone(),
        id,
        nav_gen,
        req,
        streaming,
        flow,
    };
    pool().push(shared.id, prio, job);
}

/// Um corpo guardado chega de uma vez: segue em pedaços deste tamanho.
const PIECE: usize = 256 << 10;

struct IpcStreamSink<'a> {
    shared: &'a Shared,
    id: u32,
    nav_gen: u64,
    req: &'a Request,
    flow: &'a Flow,
    orb_blocked: bool,
    /// Número do pedido no registro de rede.
    log: u64,
    /// Para perguntar o login de um 401 (`None`: não pergunta).
    loader: Option<&'a AppLoader>,
    /// A pessoa respondeu (`true`: entrou): peça de novo.
    login: Option<bool>,
}

impl BodySink for IpcStreamSink<'_> {
    fn head(&mut self, resp: &Response) -> bool {
        let retry = self.login.take() == Some(true);
        if self.shared.dead.load(Ordering::Relaxed)
            || !self.flow.wanted()
            || self.shared.nav_gen.load(Ordering::Relaxed) != self.nav_gen
        {
            return false;
        }
        if let Some(l) = self.loader {
            self.login = self.shared.login(l, self.req, resp, retry);
            if self.login.is_some() {
                return false;
            }
        }
        self.orb_blocked = orb_should_strip(self.req, resp);
        self.shared.netlog.head(self.log, resp, false);
        let mut r = resp.clone();
        r.body.clear();
        if self.orb_blocked {
            r.headers.retain(|(k, _)| k == "content-type");
        }
        self.shared.send(&ToRenderer::StreamHead {
            id: self.id,
            resp: convert::response_to_ipc(r),
        });
        !self.orb_blocked
    }

    fn data(&mut self, chunk: &[u8]) -> bool {
        if self.orb_blocked
            || self.shared.dead.load(Ordering::Relaxed)
            || !self.flow.wanted()
            || self.shared.nav_gen.load(Ordering::Relaxed) != self.nav_gen
        {
            return false;
        }
        self.shared.netlog.data(self.log, chunk);
        for piece in chunk.chunks(PIECE) {
            if !self.flow.room(piece.len()) {
                return false;
            }
            self.shared.send(&ToRenderer::StreamChunk {
                id: self.id,
                data: piece.to_vec(),
            });
        }
        true
    }
}

fn open_ws(
    shared: &Arc<Shared>,
    loader: &Arc<AppLoader>,
    id: u32,
    url: String,
    protocols: Vec<String>,
) {
    let lock = shared.lock.lock().ok().and_then(|l| l.clone());
    let Some(lock) = lock else {
        shared.send(&ToRenderer::WsEvent {
            id,
            event: WsEventMsg::Error("nenhum documento neste processo".into()),
        });
        return;
    };
    let scheme = url
        .split_once(':')
        .map(|(s, _)| s.to_ascii_lowercase())
        .unwrap_or_default();
    if !matches!(scheme.as_str(), "ws" | "wss") {
        shared.send(&ToRenderer::WsEvent {
            id,
            event: WsEventMsg::Error(format!("esquema recusado para WebSocket: {scheme}")),
        });
        return;
    }
    if !protocols.iter().all(|p| token(p)) {
        shared.send(&ToRenderer::WsEvent {
            id,
            event: WsEventMsg::Error("subprotocolo inválido".into()),
        });
        return;
    }
    let frame = shared.frame();
    if let Err(e) =
        crate::adblock::check(shared.id, Some(&lock), &url, rush_filter::Kind::Websocket)
    {
        shared.send(&ToRenderer::WsEvent {
            id,
            event: WsEventMsg::Error(e),
        });
        return;
    }
    let req = SocketRequest {
        url,
        protocols,
        origin: match &frame {
            Some(f) => Some(f.origin.clone().unwrap_or_else(|| "null".into())),
            None => Some(document_origin(&lock)),
        },
        top_site: frame.map(|f| f.context),
    };
    let s = shared.clone();
    let cb = Box::new(move |ev: SocketEvent| {
        s.busy.note_socket();
        let closed = matches!(ev, SocketEvent::Closed { .. });
        let msg = match ev {
            SocketEvent::Open {
                protocol,
                extensions,
            } => WsEventMsg::Open {
                protocol,
                extensions,
            },
            SocketEvent::Text(t) => WsEventMsg::Text(t),
            SocketEvent::Binary(b) => WsEventMsg::Binary(b),
            SocketEvent::Error(e) => WsEventMsg::Error(e),
            SocketEvent::Closed {
                code,
                reason,
                clean,
            } => WsEventMsg::Closed {
                code,
                reason,
                clean,
            },
        };
        s.send(&ToRenderer::WsEvent { id, event: msg });
        if closed {
            if let Ok(mut map) = s.sockets.lock() {
                map.remove(&id);
            }
        }
    });
    match loader.open_socket(&req, cb) {
        Ok(handle) => {
            if let Ok(mut map) = shared.sockets.lock() {
                map.insert(id, handle);
            }
        }
        Err(e) => {
            shared.send(&ToRenderer::WsEvent {
                id,
                event: WsEventMsg::Error(e),
            });
            shared.send(&ToRenderer::WsEvent {
                id,
                event: WsEventMsg::Closed {
                    code: 1006,
                    reason: String::new(),
                    clean: false,
                },
            });
        }
    }
}

/// Faz um pedido de página, do começo ao fim, numa thread da rede.
fn net_job(job: Job) {
    let (shared, id, flow) = (job.shared.clone(), job.id, job.flow.clone());
    let gone = shared.dead.load(Ordering::Relaxed)
        || !flow.wanted()
        || shared.nav_gen.load(Ordering::Acquire) != job.nav_gen;
    if gone {
        let error = "navegação cancelada".to_string();
        shared.send(&match job.streaming {
            true => ToRenderer::StreamEnd {
                id,
                error: Some(error),
            },
            false => ToRenderer::FetchDone {
                id,
                result: Err(error),
            },
        });
    } else {
        flow.cancel.scope(|| serve(job));
    }
    shared.flow_done(id, &flow);
}

fn serve(mut job: Job) {
    let shared = job.shared.clone();
    let lock = shared.lock.lock().ok().and_then(|l| l.clone());
    let fresh = shared.fresh.load(Ordering::Relaxed);
    let req = shared
        .police(std::mem::take(&mut job.req))
        .and_then(|r| {
            crate::adblock::check_request(shared.id, lock.as_deref(), r).map_err(|(r, e)| {
                // Aparece na aba Rede das ferramentas, como bloqueado.
                let id = shared.netlog.begin(&r, lock.as_deref());
                shared.netlog.finish(id, Some(&e));
                e
            })
        })
        .map(|mut r| {
            // "Desativar cache" das ferramentas de desenvolvedor.
            if shared.netlog.no_cache.load(Ordering::Relaxed) {
                r.cache = rush_engine::CacheMode::NoStore;
            } else if fresh && r.cache == rush_engine::CacheMode::Default {
                r.cache = rush_engine::CacheMode::Reload;
            }
            r
        });
    let log = match &req {
        Ok(r) => shared.netlog.begin(r, lock.as_deref()),
        Err(_) => 0,
    };
    // Dormir no meio cortaria o envio.
    let _upload = req
        .as_ref()
        .ok()
        .filter(|r| !matches!(r.method.as_str(), "GET" | "HEAD"))
        .map(|_| shared.busy.upload());
    // Documento controlado por Service Worker: o worker responde primeiro.
    if let Ok(r) = &req {
        let controller = platform::client(shared.id).and_then(|c| c.controller);
        if let Some(reg) = controller.filter(|_| !fresh) {
            let out = match crate::sw::intercept(reg, Some(shared.id), r) {
                crate::sw::Intercept::Response(resp) => Some(Ok(orb_filter(r, resp))),
                crate::sw::Intercept::Error(e) => Some(Err(e)),
                crate::sw::Intercept::Network => None,
            };
            if let Some(out) = out {
                match &out {
                    Ok(resp) => {
                        shared.netlog.head(log, resp, true);
                        shared.netlog.data(log, &resp.body);
                        shared.netlog.finish(log, None);
                    }
                    Err(e) => shared.netlog.finish(log, Some(e)),
                }
                deliver(&shared, &job, r, out);
                return;
            }
        }
    }
    if job.streaming {
        let error: Option<String> = match req {
            Ok(req) => {
                let mut sink = IpcStreamSink {
                    shared: &shared,
                    id: job.id,
                    nav_gen: job.nav_gen,
                    req: &req,
                    flow: &job.flow,
                    orb_blocked: false,
                    log,
                    loader: Some(&job.loader),
                    login: None,
                };
                let res = loop {
                    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        job.loader.request_streaming(&req, &mut sink)
                    }))
                    .unwrap_or_else(|_| Err("falha interna da rede".into()));
                    if res.is_err() || sink.login.is_none() {
                        break res;
                    }
                };
                if let Err(e) = &res {
                    count_redirect(&shared, &req.url, e);
                }
                res.err().map(|e| e.chars().take(4000).collect())
            }
            Err(e) => Some(e.chars().take(4000).collect()),
        };
        if log != 0 {
            shared.netlog.finish(log, error.as_deref());
        }
        shared.send(&ToRenderer::StreamEnd { id: job.id, error });
        return;
    }
    let result = req.and_then(|req| {
        let mut login = None;
        let res = loop {
            let res =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job.loader.request(&req)))
                    .unwrap_or_else(|_| Err("falha interna da rede".into()))
                    .inspect_err(|e| count_redirect(&shared, &req.url, e))?;
            login = shared.login(&job.loader, &req, &res, login == Some(true));
            if login.is_none() {
                break res;
            }
        };
        let mut res = orb_filter(&req, res);
        if res.body.len() > rush_ipc::MAX_BODY {
            res.body.truncate(rush_ipc::MAX_BODY);
        }
        shared.netlog.head(log, &res, false);
        shared.netlog.data(log, &res.body);
        Ok(convert::response_to_ipc(res))
    });
    if log != 0 {
        shared
            .netlog
            .finish(log, result.as_ref().err().map(String::as_str));
    }
    shared.send(&ToRenderer::FetchDone {
        id: job.id,
        result: result.map_err(|e| e.chars().take(4000).collect()),
    });
}

/// Conta na aba um redirecionamento que o bloqueador recusou no meio.
fn count_redirect(shared: &Shared, url: &str, error: &str) {
    if let Some(rule) = error.strip_prefix(crate::adblock::BLOCKED) {
        crate::adblock::count(shared.id, url, rule);
    }
}

/// Entrega uma resposta pronta (do Service Worker) pelo caminho do pedido.
fn deliver(shared: &Arc<Shared>, job: &Job, req: &Request, out: Result<Response, String>) {
    let id = job.id;
    if !job.streaming {
        let result = out.map(|mut res| {
            res.body.truncate(rush_ipc::MAX_BODY);
            convert::response_to_ipc(res)
        });
        shared.send(&ToRenderer::FetchDone { id, result });
        return;
    }
    let error = match out {
        Ok(res) => {
            let mut sink = IpcStreamSink {
                shared,
                id,
                nav_gen: job.nav_gen,
                req,
                flow: &job.flow,
                orb_blocked: false,
                // Já registrado pelo chamador.
                log: 0,
                loader: None,
                login: None,
            };
            if sink.head(&res) && !res.body.is_empty() {
                sink.data(&res.body);
            }
            None
        }
        Err(e) => Some(e),
    };
    shared.send(&ToRenderer::StreamEnd { id, error });
}

// ------------------------------------------------------------------ vigia

fn watchdog() -> &'static Mutex<Vec<Weak<Shared>>> {
    static LIST: OnceLock<Mutex<Vec<Weak<Shared>>>> = OnceLock::new();
    LIST.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("rush-watchdog".into())
            .spawn(watch);
        Mutex::new(Vec::new())
    })
}

/// Batimentos: um `Ping` por segundo para cada renderer vivo; sem resposta
/// dentro do prazo, a aba pergunta o que fazer ou o processo é encerrado.
fn watch() {
    let limit = hang_timeout();
    loop {
        std::thread::sleep(Duration::from_millis(250));
        let list: Vec<Arc<Shared>> = match watchdog().lock() {
            Ok(mut l) => {
                l.retain(|w| w.upgrade().is_some_and(|s| !s.dead.load(Ordering::Relaxed)));
                l.iter().filter_map(Weak::upgrade).collect()
            }
            Err(_) => return,
        };
        for s in list {
            if !s.hello.load(Ordering::Relaxed)
                || s.dialog_shown.load(Ordering::Relaxed)
                || s.login_open.load(Ordering::Relaxed)
            {
                continue;
            }
            let pending = s.ping.lock().ok().and_then(|p| *p);
            match pending {
                Some((_, at)) if at.elapsed() > limit => {
                    if !s.ask_hung.load(Ordering::Relaxed) {
                        eprintln!("rush: renderer {} não responde há {:?}", s.id, at.elapsed());
                        s.end_hung();
                    } else if !s.hung.swap(true, Ordering::Relaxed) {
                        eprintln!("rush: renderer {} não responde há {:?}", s.id, at.elapsed());
                        (s.sink)(s.id, HostEvent::Hung(true));
                    }
                }
                Some(_) => {}
                None => {
                    let due = s
                        .last_ping
                        .lock()
                        .map(|t| t.elapsed() >= Duration::from_secs(1))
                        .unwrap_or(false);
                    if due {
                        let n = s.ping_seq.fetch_add(1, Ordering::Relaxed) + 1;
                        if let Ok(mut p) = s.ping.lock() {
                            *p = Some((n, Instant::now()));
                        }
                        if let Ok(mut t) = s.last_ping.lock() {
                            *t = Instant::now();
                        }
                        s.send(&ToRenderer::Ping(n));
                    }
                }
            }
        }
    }
}

/// Resultado de uma busca de navegação: documento ou anexo para download.
pub struct NavFetch {
    pub resource: Resource,
    /// A resposta virou download (`Content-Disposition: attachment` ou um
    /// tipo que o navegador não mostra) e segue no gerenciador, pela mesma
    /// conexão.
    pub attachment: bool,
    /// Cabeçalhos da resposta (nomes em minúsculas).
    pub headers: Vec<(String, String)>,
}

/// Busca o documento de uma navegação (no navegador, nunca no renderer),
/// detectando respostas `Content-Disposition: attachment` para download.
/// `on_download`: avisada assim que se sabe que é um arquivo, antes de ele
/// chegar (ver [`fetch_navigation`]). `fresh`: nada do que está guardado
/// serve, nem um Service Worker.
pub fn fetch_document_or_download(
    loader: &AppLoader,
    url: &str,
    fresh: bool,
    on_download: &mut dyn FnMut(NavFetch),
) -> Result<NavFetch, String> {
    if let Some(target) = crate::view_source::target(url) {
        return fetch_document(loader, target).map(|r| NavFetch {
            resource: crate::view_source::page(&r),
            attachment: false,
            headers: Vec::new(),
        });
    }
    if url.starts_with("http://") || url.starts_with("https://") {
        let mut req = Request {
            mode: RequestMode::Navigate,
            ..Request::get(url)
        };
        if fresh {
            req.cache = rush_engine::CacheMode::Reload;
        }
        return fetch_navigation(loader, &req, !fresh, true, on_download);
    }
    fetch_document(loader, url).map(|resource| NavFetch {
        resource,
        attachment: false,
        headers: Vec::new(),
    })
}

/// `Referrer-Policy` de uma resposta.
pub fn referrer_of(headers: &[(String, String)]) -> Option<Referrer> {
    let told = headers
        .iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case("referrer-policy"));
    told.rev().find_map(|(_, v)| Referrer::header(v))
}

/// Um formulário enviado por `POST` pela aba. `from`: endereço e origem de
/// quem enviou.
pub fn fetch_form(
    loader: &AppLoader,
    url: &str,
    post: rush_ipc::PostBody,
    from: (String, Option<String>),
    on_download: &mut dyn FnMut(NavFetch),
) -> Result<NavFetch, String> {
    let mut req = Request::get(url);
    req.method = "POST".into();
    req.mode = RequestMode::Navigate;
    req.headers.push(("content-type".into(), post.content_type));
    req.body = Some(post.body);
    req.origin = Some(from.1.unwrap_or_else(|| "null".into()));
    req.referrer = from.0.starts_with("http").then_some(from.0);
    fetch_navigation(loader, &req, false, true, on_download)
}

/// Os tipos que um formulário manda. Outro qualquer (JSON, por exemplo)
/// passaria por cima do CORS.
fn form_type(t: &str) -> bool {
    let t = t.to_ascii_lowercase();
    !t.contains(['\r', '\n'])
        && (t == "application/x-www-form-urlencoded"
            || t == "text/plain"
            || t.starts_with("multipart/form-data; boundary="))
}

/// O pedido de uma navegação `http(s)`: o endereço de uma aba, um formulário
/// enviado por `POST` ou o documento de um `<iframe>`. `workers`: um Service
/// Worker do site pode responder.
///
/// `downloads`: um anexo pode virar download (`sandbox` sem
/// `allow-downloads` não deixa). Esta função só volta com o arquivo inteiro;
/// quem espera por um documento é avisado antes, por `on_download`.
pub fn fetch_navigation(
    loader: &AppLoader,
    req: &Request,
    workers: bool,
    downloads: bool,
    on_download: &mut dyn FnMut(NavFetch),
) -> Result<NavFetch, String> {
    let mut sink = NavSink {
        on_download: Some(on_download),
        no_downloads: !downloads,
        // Num quadro, a primeira parte dos pedidos é outra página.
        top: req.top_site.is_none(),
        // O que se adiantaria sai do que está guardado.
        no_preload: req.cache == rush_engine::CacheMode::Reload,
        ..NavSink::default()
    };
    // Service Worker ativo para a URL responde primeiro (quebrado ou
    // lento, a navegação segue pela rede); a resposta passa pelo mesmo
    // sink, então anexos viram download nos dois caminhos.
    let hit = (workers && req.method == "GET")
        .then(|| crate::sw::intercept_navigation(&req.url))
        .flatten();
    let r = match hit {
        Some(res) => {
            if sink.head(&res) {
                sink.data(&res.body);
            }
            Ok(())
        }
        None => std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            loader.request_streaming(req, &mut sink)
        }))
        .unwrap_or_else(|_| Err("falha interna da rede".into())),
    };
    if sink.canceled {
        // Como um download, mas sem arquivo: a aba fica onde estava.
        return Ok(file(&sink.head.unwrap_or_default()));
    }
    if let Some(dl) = sink.download.take() {
        // O corpo foi para o arquivo; o fim (ou a falha) fecha o download.
        dl.complete(r);
        return Ok(file(&sink.head.unwrap_or_default()));
    }
    r?;
    let head = sink.head.ok_or("resposta sem cabeçalho")?;
    let content_type = head.header("content-type").unwrap_or_default();
    Ok(NavFetch {
        resource: Resource {
            url: head.url,
            status: head.status,
            content_type,
            body: sink.body,
        },
        attachment: false,
        headers: head.headers,
    })
}

/// O que resta à aba de uma resposta que é um arquivo.
fn file(head: &Response) -> NavFetch {
    NavFetch {
        resource: Resource {
            url: head.url.clone(),
            status: head.status,
            content_type: String::new(),
            body: Vec::new(),
        },
        attachment: true,
        headers: Vec::new(),
    }
}

/// Recebe a resposta de uma navegação: o documento vai para a memória
/// (até `MAX_BODY`); um anexo, ou um tipo que o navegador não mostra, vira
/// download no meio do caminho, sem pedir de novo.
#[derive(Default)]
struct NavSink<'a> {
    head: Option<Response>,
    body: Vec<u8>,
    download: Option<crate::downloads::DownloadSink>,
    on_download: Option<&'a mut dyn FnMut(NavFetch)>,
    /// O usuário desistiu no "salvar como": nada a mostrar nem baixar.
    canceled: bool,
    no_downloads: bool,
    /// Documento de uma aba (não de um `<iframe>`).
    top: bool,
    no_preload: bool,
    /// Adianta as folhas do `<head>` enquanto o resto chega.
    preload: Option<crate::preload::Scanner>,
}

impl NavSink<'_> {
    fn begin(&mut self, resp: &Response, name: Option<&str>) {
        // Antes do "salvar como", que pode ficar aberto à vontade.
        if let Some(f) = self.on_download.take() {
            f(file(resp));
        }
        self.download = crate::downloads::begin_from_response(resp, name, None);
        self.canceled = self.download.is_none();
    }
}

impl BodySink for NavSink<'_> {
    fn head(&mut self, resp: &Response) -> bool {
        let mut head = resp.clone();
        head.body = Vec::new();
        let attachment = resp
            .header("content-disposition")
            .and_then(|v| disposition::attachment(&v));
        let ok = (200..300).contains(&resp.status);
        let renderable =
            crate::downloads::renderable_mime(&resp.header("content-type").unwrap_or_default());
        if ok && (attachment.is_some() || !renderable) {
            if self.no_downloads {
                self.canceled = true;
                self.head = Some(head);
                return false;
            }
            let name = attachment.flatten();
            self.begin(resp, name.as_deref());
            if self.canceled {
                self.head = Some(head);
                return false;
            }
        }
        if self.top && !self.no_preload && self.download.is_none() {
            self.preload = crate::preload::Scanner::new(&head);
        }
        self.head = Some(head);
        true
    }

    fn data(&mut self, chunk: &[u8]) -> bool {
        if let Some(d) = self.download.as_mut() {
            return d.data(chunk);
        }
        // PDF grande demais para o leitor: vira download, com o que já veio.
        if self.body.len() + chunk.len() > rush_ipc::MAX_BODY {
            let pdf = self.head.clone().filter(|h| {
                h.header("content-type")
                    .is_some_and(|t| t.trim().to_ascii_lowercase().starts_with("application/pdf"))
            });
            if let Some(h) = pdf {
                self.begin(&h, None);
                let Some(d) = self.download.as_mut() else {
                    return false;
                };
                return d.data(&std::mem::take(&mut self.body)) && d.data(chunk);
            }
        }
        let room = rush_ipc::MAX_BODY.saturating_sub(self.body.len());
        self.body.extend_from_slice(&chunk[..chunk.len().min(room)]);
        if let Some(p) = &mut self.preload {
            p.feed(&self.body);
        }
        // Documento sem fim: fica o que coube.
        chunk.len() <= room
    }
}

/// Busca o documento de uma navegação (no navegador, nunca no renderer).
pub fn fetch_document(loader: &AppLoader, url: &str) -> Result<Resource, String> {
    match url {
        // Páginas de teste do isolamento: o renderer as reconhece.
        "about:crash" | "about:hang" => Ok(Resource {
            url: url.to_string(),
            status: 200,
            content_type: "text/html".into(),
            body: Vec::new(),
        }),
        _ => std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| loader.fetch(url)))
            .unwrap_or_else(|_| Err("falha interna da rede".into())),
    }
    .map(|mut r| {
        r.body.truncate(rush_ipc::MAX_BODY);
        r
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_locked_to_the_document_origin() {
        let lock = Some("https://a.com/p");
        let mut r = Request::subresource("https://cdn.com/x.png", Destination::Image, None);
        r.origin = Some("https://evil.com".into());
        r.referrer = Some("https://evil.com/".into());
        let r = police(lock, r).unwrap();
        assert_eq!(r.origin.as_deref(), Some("https://a.com"));
        assert_eq!(r.referrer.as_deref(), Some("https://a.com/p"));
        // Navegação, file: e sem documento: recusados.
        assert!(police(lock, Request::get("https://b.com/")).is_err());
        let f = Request::subresource("file:///C:/x", Destination::Image, None);
        assert!(police(lock, f.clone()).is_err());
        assert!(police(Some("file:///C:/a.html"), f).is_ok());
        let x = Request::subresource("https://a.com/x", Destination::Image, None);
        assert!(police(None, x).is_err());
        // Páginas internas não são subrecursos de ninguém (nem delas mesmas).
        for lock in [Some("https://a.com/p"), Some("about:settings")] {
            for u in ["about:settings", "about:welcome", "about:https-only?u=x"] {
                for d in [Destination::Fetch, Destination::Other, Destination::Script] {
                    let r = Request::subresource(u, d, None);
                    assert!(police(lock, r).is_err(), "{u} de {lock:?}");
                }
            }
        }
    }

    /// Um renderer comprometido: escreve o que quiser no canal, do outro
    /// lado do leitor de verdade.
    struct Hostile {
        shared: Arc<Shared>,
        to_host: rush_ipc::MemWriter,
        from_host: rush_ipc::MemReader,
        got: std::sync::mpsc::Receiver<HostEvent>,
    }

    impl Hostile {
        fn at(lock: &str, nav: u64) -> Hostile {
            Hostile::with(lock, nav, AppLoader::shared())
        }

        fn with(lock: &str, nav: u64, loader: AppLoader) -> Hostile {
            let (r_in, w_in) = rush_ipc::mem_pipe();
            let (r_out, w_out) = rush_ipc::mem_pipe();
            let (tx, got) = std::sync::mpsc::channel();
            let tx = Mutex::new(tx);
            let shared = Arc::new(Shared {
                netlog: Arc::default(),
                frames_asked: Mutex::default(),
                id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
                writer: Mutex::new(Some(Box::new(w_in))),
                lock: Mutex::new(Some(lock.into())),
                hello: AtomicBool::new(true),
                ping: Mutex::new(None),
                last_ping: Mutex::new(Instant::now()),
                ping_seq: AtomicU64::new(0),
                ask_hung: AtomicBool::new(false),
                panic: Mutex::new(None),
                hung: AtomicBool::new(false),
                dead: AtomicBool::new(false),
                child: None,
                nav_gen: AtomicU64::new(0),
                nav: AtomicU64::new(nav),
                frame: Mutex::new(None),
                dialog: Mutex::new(None),
                dialog_shown: AtomicBool::new(false),
                guard: AtomicU64::new(NO_GUARD),
                fresh: AtomicBool::new(false),
                login: AtomicU64::new(u64::MAX),
                login_open: AtomicBool::new(false),
                in_flight: AtomicUsize::new(0),
                flows: Mutex::new(HashMap::new()),
                sockets: Mutex::new(HashMap::new()),
                sink: Arc::new(move |_, ev| {
                    let _ = tx.lock().unwrap().send(ev);
                }),
                gone_sent: AtomicBool::new(false),
                audio: Arc::default(),
                busy: Arc::default(),
            });
            spawn_reader(shared.clone(), Box::new(r_out), Arc::new(loader)).unwrap();
            Hostile {
                shared,
                to_host: w_out,
                from_host: r_in,
                got,
            }
        }

        fn say(&mut self, m: &ToBrowser) {
            write_message(&mut self.to_host, &m.encode()).unwrap();
        }

        fn next(&self) -> HostEvent {
            self.got.recv_timeout(Duration::from_secs(10)).unwrap()
        }
    }

    fn submitted(nav: u64, username: &str) -> ToBrowser {
        ToBrowser::Fill(rush_ipc::FillEvent {
            nav,
            what: rush_ipc::fill::FillWhat::Submitted {
                username: username.into(),
                password: rush_ipc::fill::Hidden("s".into()),
                new: false,
            },
        })
    }

    #[test]
    fn fill_events_get_their_origin_from_the_lock() {
        let mut r = Hostile::at("https://golpe.test:8443/entrar", 7);
        // De outro documento (já saiu, ou inventado): descartado.
        r.say(&submitted(6, "velho"));
        r.say(&submitted(0, "zero"));
        r.say(&submitted(7, "certo"));
        match r.next() {
            HostEvent::Fill { origin, event } => {
                assert_eq!(origin, "https://golpe.test:8443");
                assert!(matches!(event.what,
                    rush_ipc::fill::FillWhat::Submitted { ref username, .. } if username == "certo"));
            }
            _ => panic!("esperava o preenchimento"),
        }
        // A navegação trocou: o que era certo deixou de ser.
        assert_eq!(
            fill_origin(&r.shared, 7).as_deref(),
            Some("https://golpe.test:8443")
        );
        r.shared.nav.store(8, Ordering::SeqCst);
        assert_eq!(fill_origin(&r.shared, 7), None);
    }

    #[test]
    fn pages_without_an_origin_have_no_fill() {
        for lock in [
            "about:passwords",
            "about:blank",
            "file:///C:/a.html",
            "data:text/html,x",
        ] {
            let mut r = Hostile::at(lock, 1);
            r.say(&submitted(1, "x"));
            r.say(&ToBrowser::Reload);
            assert!(
                matches!(r.next(), HostEvent::Msg(ToBrowser::Reload)),
                "{lock}"
            );
        }
    }

    /// O processo de um `<iframe>` não alcança o cofre nem finge ser a
    /// página de cima ao enviar um formulário.
    #[test]
    fn a_frame_has_no_fill_and_no_top_form() {
        let mut r = Hostile::at("https://banco.test/entrar", 3);
        *r.shared.frame.lock().unwrap() = Some(FrameLock {
            origin: Some("https://banco.test".into()),
            context: "https://golpe.test/".into(),
        });
        r.say(&submitted(3, "ana"));
        r.say(&ToBrowser::NavigatePost {
            url: "https://banco.test/".into(),
            post: rush_ipc::PostBody {
                content_type: "text/plain".into(),
                body: Vec::new(),
            },
        });
        r.say(&ToBrowser::Reload);
        assert!(matches!(r.next(), HostEvent::Msg(ToBrowser::Reload)));
        assert_eq!(fill_origin(&r.shared, 3), None);
        // Um corpo que formulário não manda (passaria por cima do CORS).
        r.say(&ToBrowser::Frames(rush_ipc::frames::FrameOut::Navigate {
            to: rush_ipc::frames::FrameRef::Id(1),
            url: "https://api.test/".into(),
            replace: false,
            post: Some(rush_ipc::PostBody {
                content_type: "application/json".into(),
                body: b"{}".to_vec(),
            }),
            gesture: false,
        }));
        assert!(matches!(r.next(), HostEvent::Gone(_)));
    }

    #[test]
    fn a_frame_never_reaches_the_privileged_channel() {
        let ask = "{\"op\":\"call\",\"id\":1,\"method\":\"history.list\",\"args\":{}}";
        // Nem que o documento do quadro fosse uma página interna.
        for lock in ["https://golpe.test/", "about:history", "about:passwords"] {
            let mut r = Hostile::at(lock, 1);
            *r.shared.frame.lock().unwrap() = Some(FrameLock::default());
            r.say(&ToBrowser::Privileged(ask.into()));
            assert!(matches!(r.next(), HostEvent::Gone(_)), "{lock}");
        }
    }

    #[test]
    fn one_dialog_at_a_time_and_only_from_the_document_on_screen() {
        let ask = |id, nav| {
            ToBrowser::Dialog(rush_ipc::DialogAsk {
                id,
                nav,
                kind: rush_ipc::DialogKind::Confirm,
                text: "?".into(),
                default: String::new(),
            })
        };
        let mut r = Hostile::at("https://site.test/", 3);
        r.say(&ask(1, 2));
        r.say(&ask(2, 3));
        r.say(&ask(3, 3));
        assert!(matches!(r.next(), HostEvent::Msg(ToBrowser::Dialog(a)) if a.id == 2));
        let refused = |r: &mut Hostile| {
            let b = read_message(&mut r.from_host).unwrap().unwrap();
            match ToRenderer::decode(&b).unwrap() {
                ToRenderer::DialogDone(a) => (a.id, a.accept),
                _ => panic!("esperava a recusa"),
            }
        };
        assert_eq!(refused(&mut r), (1, false));
        assert_eq!(refused(&mut r), (3, false));
        // Só a resposta do que está aberto chega.
        r.shared.dialog_done(Some(3), Some(String::new()));
        r.shared.dialog_done(Some(2), Some(String::new()));
        assert_eq!(refused(&mut r), (2, true));
    }

    #[test]
    fn a_form_says_where_it_came_from_by_the_lock() {
        let post = |t: &str| ToBrowser::NavigatePost {
            url: "https://banco.test/".into(),
            post: rush_ipc::PostBody {
                content_type: t.into(),
                body: b"a=1".to_vec(),
            },
        };
        let mut r = Hostile::at("https://golpe.test/x", 1);
        r.say(&post("application/x-www-form-urlencoded"));
        match r.next() {
            HostEvent::Form { from, .. } => {
                assert_eq!(from.0, "https://golpe.test/x");
                assert_eq!(from.1.as_deref(), Some("https://golpe.test"));
            }
            _ => panic!("esperava o formulário"),
        }
        // JSON ou cabeçalho enfiado no tipo: nenhum formulário faz isso.
        for t in ["application/json", "text/plain\r\nx-admin: 1", ""] {
            let mut r = Hostile::at("https://golpe.test/x", 1);
            r.say(&post(t));
            assert!(matches!(r.next(), HostEvent::Gone(_)), "{t:?}");
        }
    }

    #[test]
    fn only_the_passwords_page_reaches_the_vault() {
        let call =
            |m: &str| format!("{{\"op\":\"call\",\"id\":1,\"method\":\"{m}\",\"args\":{{}}}}");
        let ask = |m: &str| ToBrowser::Privileged(call(m));
        // Um site: falar no canal interno já o derruba.
        let mut r = Hostile::at("https://golpe.test/", 1);
        r.say(&ask("vault.list"));
        assert!(matches!(r.next(), HostEvent::Gone(_)));
        // Outra página interna: a função não existe para ela.
        for lock in ["about:settings", "about:welcome"] {
            assert!(!crate::internal_api::may_call(lock, &call("vault.list")));
        }
        for lock in ["about:history", "about:bookmarks"] {
            let mut r = Hostile::at(lock, 1);
            for m in ["vault.list", "logins.reveal", "csv.export"] {
                r.say(&ask(m));
                let b = read_message(&mut r.from_host).unwrap().unwrap();
                match ToRenderer::decode(&b).unwrap() {
                    ToRenderer::Privileged(t) => {
                        assert!(t.contains("método desconhecido"), "{lock} {m}: {t}");
                    }
                    _ => panic!("esperava a recusa"),
                }
            }
        }
    }

    /// Um servidor que aceita e nunca responde (`/preso`) ou manda 64 MB.
    fn slow_server() -> u16 {
        use std::io::Read;
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for c in server.incoming() {
                let mut c = c.unwrap();
                std::thread::spawn(move || {
                    let mut b = [0u8; 4096];
                    let n = c.read(&mut b).unwrap_or(0);
                    if b[..n].starts_with(b"GET /preso") {
                        // Só acaba quando o navegador fecha a conexão.
                        while c.read(&mut b).is_ok_and(|n| n > 0) {}
                        return;
                    }
                    let head = "HTTP/1.1 200 OK\r\nContent-Length: 67108864\r\n\r\n";
                    let _ = c.write_all(head.as_bytes());
                    let _ = c.write_all(&vec![7; 64 << 20]);
                });
            }
        });
        port
    }

    fn stream(id: u32, url: String) -> ToBrowser {
        let mut req = Request::get(&url);
        req.destination = Destination::Fetch;
        let req = convert::request_to_ipc(&req);
        ToBrowser::FetchStream { id, req }
    }

    fn heard(h: &mut Hostile) -> ToRenderer {
        let m = read_message(&mut h.from_host).unwrap().unwrap();
        ToRenderer::decode(&m).unwrap()
    }

    /// Uma aba com centenas de pedidos presos não deixa outra sem rede, e
    /// cancelar um pedido o encerra sem esperar pelo servidor.
    #[test]
    fn stuck_requests_stay_in_their_tab() {
        let port = slow_server();
        let page = format!("http://127.0.0.1:{port}/");
        let net = AppLoader {
            net: rush_net::NetLoader::new(),
        };
        let mut stuck = Hostile::with(&page, 1, net.clone());
        for i in 0..400 {
            // Cada nome é um servidor: o limite por servidor não segura nada.
            let url = format!("http://127.0.{}.{}:{port}/preso", i / 200, i % 200 + 1);
            stuck.say(&stream(i, url));
        }
        let mut other = Hostile::with(&page, 1, net);
        other.say(&stream(1, format!("{page}corpo")));
        assert!(matches!(heard(&mut other), ToRenderer::StreamHead { .. }));
        stuck.say(&ToBrowser::StreamCancel(0));
        match heard(&mut stuck) {
            ToRenderer::StreamEnd { id: 0, error } => assert!(error.is_some()),
            _ => panic!("esperava o fim do pedido 0"),
        }
        // O processo da página acaba: ninguém fica esperando por ele.
        stuck.shared.kill();
        let t0 = Instant::now();
        while stuck.shared.in_flight.load(Ordering::Relaxed) > 0 {
            assert!(t0.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// O código pronto de um script só volta para a origem que o guardou.
    #[test]
    fn compiled_code_stays_with_its_origin() {
        let net = AppLoader {
            net: rush_net::NetLoader::new(),
        };
        let ask = |h: &mut Hostile| {
            h.say(&ToBrowser::GetCode {
                id: 5,
                key: "K-1".into(),
            });
            match heard(h) {
                ToRenderer::CodeValue { id: 5, code } => code,
                _ => panic!("esperava o código"),
            }
        };
        let put = |h: &mut Hostile, nav: u64, key: &str| {
            h.say(&ToBrowser::PutCode {
                nav,
                key: key.into(),
                code: vec![1, 2],
            });
        };
        let mut a = Hostile::with("https://a.test/x", 3, net.clone());
        assert_eq!(ask(&mut a), None);
        // De um documento que já saiu, e com uma chave inventada.
        put(&mut a, 2, "K-1");
        put(&mut a, 3, "K-1 https://b.test");
        assert_eq!(ask(&mut a), None);
        put(&mut a, 3, "K-1");
        let t0 = Instant::now();
        while ask(&mut a).is_none() {
            assert!(t0.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut again = Hostile::with("https://a.test/outra", 1, net.clone());
        assert_eq!(ask(&mut again), Some(vec![1, 2]));
        for lock in ["https://b.test/", "https://sub.a.test/", "about:blank"] {
            let mut other = Hostile::with(lock, 1, net.clone());
            assert_eq!(ask(&mut other), None, "{lock}");
        }
        // Um quadro da mesma origem em outro site também não.
        let frame = |origin: Option<&str>, context: &str| {
            let mut h = Hostile::with("https://a.test/quadro", 1, net.clone());
            *h.shared.frame.lock().unwrap() = Some(FrameLock {
                origin: origin.map(Into::into),
                context: context.into(),
            });
            ask(&mut h)
        };
        assert_eq!(frame(Some("https://a.test"), "https://b.test/"), None);
        assert_eq!(frame(None, "https://a.test/"), None);
        assert!(frame(Some("https://a.test"), "https://a.test/").is_some());
    }

    /// Um corpo que a página não consome para na janela; consumido, chega
    /// inteiro.
    #[test]
    fn an_unread_body_stops_at_the_window() {
        let page = format!("http://127.0.0.1:{}/", slow_server());
        let mut h = Hostile::at(&page, 1);
        h.say(&stream(1, format!("{page}corpo")));
        assert!(matches!(heard(&mut h), ToRenderer::StreamHead { .. }));
        let (tx, chunks) = std::sync::mpsc::channel();
        let mut from = h.from_host;
        std::thread::spawn(move || loop {
            let m = read_message(&mut from).unwrap().unwrap();
            let _ = tx.send(match ToRenderer::decode(&m).unwrap() {
                ToRenderer::StreamChunk { data, .. } => Some(data.len()),
                ToRenderer::StreamEnd { error: None, .. } => None,
                _ => panic!("esperava o corpo"),
            });
        });
        let long = Duration::from_secs(20);
        let mut got = 0;
        // Enquanto cabe mais um pedaço, ele vem (em máquina ocupada, demora).
        while got + PIECE <= flow::WINDOW {
            got += chunks.recv_timeout(long).unwrap().unwrap();
        }
        while let Ok(n) = chunks.recv_timeout(Duration::from_millis(500)) {
            got += n.unwrap();
        }
        assert!(got <= flow::WINDOW, "{got}");
        let mut ack = got;
        loop {
            let bytes = ack as u32;
            let m = ToBrowser::StreamAck { id: 1, bytes }.encode();
            write_message(&mut h.to_host, &m).unwrap();
            match chunks.recv_timeout(long).unwrap() {
                Some(n) => ack = n,
                None => break,
            }
            got += ack;
        }
        assert_eq!(got, 64 << 20);
    }

    /// O arquivo de um `<audio>`/`<video>` é um pedido da página: não lê o
    /// disco e leva só os cookies que outro site pode receber.
    #[test]
    fn media_follows_the_rules_of_the_page() {
        use std::io::{Read, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        let (tx, heads) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for c in server.incoming() {
                let mut c = c.unwrap();
                let mut head = Vec::new();
                let mut b = [0u8; 1024];
                while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                    match c.read(&mut b) {
                        Ok(n) if n > 0 => head.extend_from_slice(&b[..n]),
                        _ => break,
                    }
                }
                let _ = tx.send(String::from_utf8_lossy(&head).to_lowercase());
                let _ = c.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nConnection: close\r\n\r\nx",
                );
            }
        });
        let song = format!("http://127.0.0.1:{port}/a.wav");
        let net = AppLoader {
            net: rush_net::NetLoader::new(),
        };
        net.set_document_cookie(&song, "sessao=1; SameSite=Strict");
        let load = |lock: &str, url: &str| {
            let mut h = Hostile::with(lock, 1, net.clone());
            h.say(&ToBrowser::MediaCommand {
                id: 1,
                cmd: rush_ipc::MediaCommandKind::Load(rush_ipc::MediaLoadMsg {
                    url: url.into(),
                    ..Default::default()
                }),
            });
            loop {
                let m = read_message(&mut h.from_host).unwrap().unwrap();
                if let ToRenderer::MediaState(s) = ToRenderer::decode(&m).unwrap() {
                    if s.error || s.ready_state >= 1 {
                        return s.error;
                    }
                }
            }
        };
        let page = format!("http://127.0.0.1:{port}/");
        load(&page, &song);
        let head = heads.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(head.contains("cookie: sessao=1"), "{head}");
        load("http://outro.test/", &song);
        let head = heads.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(!head.contains("sessao"), "{head}");
        assert!(head.contains("referer: http://outro.test/"), "{head}");

        // Um arquivo que toca: da web é erro, de outra página local não.
        let wav = std::env::temp_dir().join(format!("rush-midia-{}.wav", std::process::id()));
        let mut b = b"RIFF\x34\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
        b.extend_from_slice(&8000u32.to_le_bytes());
        b.extend_from_slice(&16000u32.to_le_bytes());
        b.extend_from_slice(b"\x02\0\x10\0data\x10\0\0\0");
        b.extend_from_slice(&[0; 16]);
        std::fs::write(&wav, b).unwrap();
        let url = format!("file:///{}", wav.display().to_string().replace('\\', "/"));
        assert!(load(&page, &url));
        assert!(!load("file:///C:/pagina.html", &url));
        assert!(load(&page, "about:settings"));
        let _ = std::fs::remove_file(wav);
    }

    /// Cada faixa e cada redirecionamento da mídia seguem o `media-src`, a
    /// `Referrer-Policy` e os cookies do documento que pediu.
    #[test]
    fn every_media_range_and_redirect_follows_the_page() {
        use std::io::{Read, Write};
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        let (tx, heads) = std::sync::mpsc::channel();
        // `/vai` desvia para `/a.wav`, que corta a primeira resposta no meio.
        std::thread::spawn(move || {
            let mut b = b"RIFF\x24\xfa\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
            b.extend_from_slice(&8000u32.to_le_bytes());
            b.extend_from_slice(&16000u32.to_le_bytes());
            b.extend_from_slice(b"\x02\0\x10\0data");
            b.extend_from_slice(&64000u32.to_le_bytes());
            b.resize(64044, 0);
            for c in server.incoming() {
                let mut c = c.unwrap();
                let mut head = Vec::new();
                let mut buf = [0u8; 1024];
                while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                    match c.read(&mut buf) {
                        Ok(n) if n > 0 => head.extend_from_slice(&buf[..n]),
                        _ => break,
                    }
                }
                let head = String::from_utf8_lossy(&head).to_lowercase();
                let from = head
                    .split_once("range: bytes=")
                    .and_then(|r| r.1.split('-').next()?.parse::<usize>().ok());
                let reply = match (head.starts_with("get /vai"), from) {
                    (true, _) => "302 Found\r\nLocation: /a.wav\r\nContent-Length: 0".into(),
                    (_, Some(a)) => format!(
                        "206 Partial Content\r\nContent-Range: bytes {a}-64043/64044\r\n\
                         Content-Length: {}",
                        64044 - a
                    ),
                    _ => "400 Bad Request\r\nContent-Length: 0".into(),
                };
                let _ = tx.send(head.clone());
                let _ = write!(c, "HTTP/1.1 {reply}\r\nConnection: close\r\n\r\n");
                if let (false, Some(a)) = (head.starts_with("get /vai"), from) {
                    let to = if a == 0 { 30_000 } else { b.len() };
                    let _ = c.write_all(&b[a..to]);
                }
            }
        });
        let site = format!("http://127.0.0.1:{port}");
        let net = AppLoader {
            net: rush_net::NetLoader::new(),
        };
        net.set_document_cookie(&site, "sessao=1; SameSite=Strict");
        let load = |rules: rush_ipc::MediaLoadMsg| {
            let mut h = Hostile::with(&format!("{site}/p?q=1"), 1, net.clone());
            h.say(&ToBrowser::MediaCommand {
                id: 1,
                cmd: rush_ipc::MediaCommandKind::Load(rules),
            });
            loop {
                let m = read_message(&mut h.from_host).unwrap().unwrap();
                if let ToRenderer::MediaState(s) = ToRenderer::decode(&m).unwrap() {
                    let f = s.file.unwrap();
                    if s.error || f.buffered.iter().any(|r| r.1 > 3.9) {
                        return s.error;
                    }
                }
            }
        };
        let rules = |sources: &[&str], referrer| rush_ipc::MediaLoadMsg {
            url: format!("{site}/vai"),
            sources: sources.iter().map(|s| s.to_string()).collect(),
            page: format!("{site}/p"),
            referrer: Referrer::code(referrer),
            ..Default::default()
        };
        assert!(!load(rules(&["'self'"], Some(Referrer::Origin))));
        let seen: Vec<String> = heads.try_iter().collect();
        let of = |p: &str| seen.iter().filter(|h| h.starts_with(p)).count();
        // Uma vez do começo e outra de onde parou, as duas pelo desvio.
        assert_eq!((of("get /vai"), of("get /a.wav")), (2, 2), "{seen:#?}");
        assert!(seen[2].contains("range: bytes=30000-"), "{}", seen[2]);
        for h in &seen {
            assert!(h.contains("cookie: sessao=1"), "{h}");
            assert!(h.contains(&format!("referer: {site}/\r\n")), "{h}");
        }
        load(rules(&[], Some(Referrer::NoReferrer)));
        assert!(heads.try_iter().all(|h| !h.contains("referer:")));
        // O fim do desvio fora da lista: nada do corpo é lido.
        assert!(load(rules(&["https://cdn.test"], None)));
        assert!(load(rules(&["'none'"], None)));
    }

    /// O renderer diz em que endereço está; só vale dentro do documento.
    #[test]
    fn a_page_cannot_claim_another_address() {
        let mut h = Hostile::at("https://a.com/x", 1);
        h.say(&ToBrowser::Url("file:///C:/x".into()));
        h.say(&ToBrowser::HistoryPush("https://banco.test/".into()));
        h.say(&ToBrowser::PostMessage {
            target_origin: "*".into(),
            data: String::new(),
            source_url: "https://banco.test/".into(),
            to_opener: true,
        });
        match h.next() {
            HostEvent::Msg(ToBrowser::PostMessage { source_url, .. }) => {
                assert_eq!(source_url, "https://a.com/x");
            }
            _ => panic!("o endereço de fora passou"),
        }
        h.say(&ToBrowser::Url("https://a.com/y".into()));
        assert!(matches!(h.next(), HostEvent::Msg(ToBrowser::Url(u)) if u == "https://a.com/y"));
    }

    #[test]
    fn orb_blocks_cross_origin_json_in_no_cors() {
        let req = police(
            Some("https://a.com/"),
            Request::subresource("https://b.com/d.json", Destination::Script, None),
        )
        .unwrap();
        let res = Response {
            url: "https://b.com/d.json".into(),
            status: 200,
            headers: vec![("content-type".into(), "application/json".into())],
            body: b"{\"secret\":1}".to_vec(),
            ..Response::default()
        };
        assert!(orb_filter(&req, res.clone()).body.is_empty());
        // Fonte vai com CORS: quem decide é o servidor dela, não o tipo.
        let font = Request::font("https://cdn.outro/f.ttf", Some("https://a.test/"));
        assert!(!orb_should_strip(&font, &res));
        // Mesma origem passa.
        let same = police(
            Some("https://b.com/"),
            Request::subresource("https://b.com/d.json", Destination::Script, None),
        )
        .unwrap();
        assert!(!orb_filter(&same, res).body.is_empty());
        // Imagem de outra origem passa.
        let img = Response {
            url: "https://b.com/i.png".into(),
            headers: vec![("content-type".into(), "image/png".into())],
            body: vec![1, 2, 3],
            ..Response::default()
        };
        assert_eq!(orb_filter(&req, img).body, vec![1, 2, 3]);
    }

    #[test]
    fn sites() {
        assert_eq!(
            site_of("https://www.atlastreino.com/x"),
            "https://atlastreino.com"
        );
        assert_eq!(site_of("https://a.b.co.uk:8443/"), "https://b.co.uk");
        assert_eq!(site_of("http://127.0.0.1:8080/"), "http://127.0.0.1");
        assert_eq!(site_of("about:home"), "about:");
        assert_eq!(site_of("file:///C:/a.html"), "file:");
    }
}

/// Quadros de vídeo que vão ao renderer: o primeiro, os de tamanho novo, os
/// que ele pede (`ToBrowser::NextFrame`) e um a cada
/// [`RENDERER_FRAME_EVERY`] (capturas). A janela recebe todos.
#[derive(Default)]
struct FrameForward {
    last: Option<(u32, u32, Instant)>,
}

const RENDERER_FRAME_EVERY: Duration = Duration::from_millis(500);
/// Pedidos de quadro guardados por página, no máximo.
const MAX_FRAMES_ASKED: usize = 64;

fn forward_video_frame(
    sh: &Shared,
    fwd: &Mutex<FrameForward>,
    id: u32,
    w: u32,
    h: u32,
    rgba: Vec<u8>,
) {
    if rgba.len() < w as usize * h as usize * 4 {
        return;
    }
    // Quadros de vídeo são opacos: empacota direto.
    let px: Vec<u32> = rgba
        .chunks_exact(4)
        .map(|c| 0xff00_0000 | (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32)
        .collect();
    (sh.sink)(
        sh.id,
        HostEvent::VideoFrame {
            media: id,
            image: Arc::new(rush_gfx::Image {
                width: w,
                height: h,
                px,
            }),
        },
    );
    let now = Instant::now();
    let asked = sh.frames_asked.lock().is_ok_and(|mut a| a.remove(&id));
    let send = {
        let mut f = fwd.lock().unwrap_or_else(|e| e.into_inner());
        let due = match f.last {
            _ if asked => true,
            None => true,
            Some((lw, lh, t)) => {
                (lw, lh) != (w, h) || now.duration_since(t) >= RENDERER_FRAME_EVERY
            }
        };
        if due {
            f.last = Some((w, h, now));
        }
        due
    };
    if send {
        sh.send(&ToRenderer::MediaFrame { id, w, h, rgba });
    }
}
