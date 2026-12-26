//! Estado do lado Rust de uma página com JS: o documento (emprestado da
//! `Page` durante cada entrada), as tabelas de objetos JS, filas de tarefas,
//! timers, rede e scripts.
//!
//! As funções nativas do `rush-js` não recebem contexto (`fn(&mut Runtime,
//! this, args)`), então o estado fica num `thread_local` enquanto o
//! [`crate::WebRuntime`] está "dentro" (ver `WebRuntime::enter`). Cada nativa
//! pega o estado com [`with`] por um instante e o solta antes de chamar JS
//! de novo: um empréstimo nunca atravessa uma chamada ao JS.

use std::cell::RefCell;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use rush_css::{Selector, Stylesheet};
use rush_dom::{Document, NodeId};
use rush_engine::ResourceLoader;
use rush_js::{Root, Runtime, Value};

use crate::net::Net;
use crate::url::Url;

/// Pedido de abertura do seletor nativo de arquivos (`<input type="file">`).
#[derive(Clone, Debug)]
pub struct FilePickerRequest {
    pub id: u32,
    pub accept: String,
    pub multiple: bool,
}

/// Arquivo selecionado em `<input type="file">`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickedFileData {
    pub name: String,
    pub mime: String,
    pub bytes: Vec<u8>,
    pub last_modified: u64,
}

/// Comando enviado do `rush-webapi` para o motor de mídia do navegador.
#[derive(Clone, Debug, PartialEq)]
pub enum MediaCmd {
    Load(rush_ipc::MediaLoadMsg),
    Play,
    Pause,
    Seek(f64),
    SetVolume(f32, bool),
    Dispose,
    /// O elemento passou a tocar de um `MediaSource` (descarta o que havia).
    MseOpen,
    /// Segmento de inicialização: configuração das faixas.
    MseTracks(Vec<MseTrack>),
    /// Amostras codificadas (tempos já com o `timestampOffset`).
    MseSamples(Vec<MseSample>),
    /// `SourceBuffer.remove()`: tira as amostras de `[start, end)`.
    MseRemove {
        keys: Vec<u32>,
        start: f64,
        end: f64,
    },
    /// `MediaSource.duration`.
    MseDuration(f64),
    /// `endOfStream()` (`true`) ou reabertura (`false`).
    MseEnd(bool),
    /// Velocidade de reprodução (`playbackRate`).
    SetPlaybackRate(f64),
    /// `HTMLMediaElement.setMediaKeys`: o `MediaKeys` (EME) do elemento, ou
    /// `None` para soltar.
    SetMediaKeys(Option<u32>),
    /// O `MediaSource` do elemento passa ao pipeline do sistema (CDM de
    /// caminho protegido): daqui em diante os segmentos vão inteiros.
    ProtectedOpen,
    /// `addSourceBuffer(mime)` no pipeline do sistema (`sb`: número do
    /// `SourceBuffer` na página).
    ProtectedAddBuffer {
        sb: u32,
        mime: String,
    },
    /// `removeSourceBuffer`.
    ProtectedRemoveBuffer {
        sb: u32,
    },
    /// Um `appendBuffer` inteiro, sem demux.
    ProtectedAppend {
        sb: u32,
        data: Vec<u8>,
    },
    /// `SourceBuffer.remove(start, end)`.
    ProtectedRemove {
        sb: u32,
        start: f64,
        end: f64,
    },
    /// `SourceBuffer.abort()`.
    ProtectedAbort {
        sb: u32,
    },
    /// `SourceBuffer.timestampOffset`.
    ProtectedTimestampOffset {
        sb: u32,
        offset: f64,
    },
    /// `appendWindowStart`/`appendWindowEnd`.
    ProtectedAppendWindow {
        sb: u32,
        start: f64,
        end: f64,
    },
}

impl MediaCmd {
    /// Um comando do caminho protegido no formato do IPC, já conferido
    /// contra os tetos que o navegador impõe (um comando fora deles faria o
    /// navegador tratar o renderer como hostil): `None` para os outros
    /// comandos e para os que não passariam.
    pub fn into_protected_ipc(self) -> Option<rush_ipc::MediaCommandKind> {
        use rush_ipc::MediaCommandKind as K;
        let time_ok = |t: f64| t.is_finite() && t.abs() <= 1e9;
        let range_ok =
            |a: f64, z: f64| time_ok(a) && a >= 0.0 && z > a && (time_ok(z) || z == f64::INFINITY);
        Some(match self {
            MediaCmd::ProtectedOpen => K::ProtectedOpen,
            MediaCmd::ProtectedAddBuffer { sb, mime } => {
                if mime.is_empty()
                    || mime.len() > rush_ipc::MAX_MIME
                    || mime.chars().any(char::is_control)
                {
                    return None;
                }
                K::ProtectedAddBuffer { sb, mime }
            }
            MediaCmd::ProtectedRemoveBuffer { sb } => K::ProtectedRemoveBuffer { sb },
            MediaCmd::ProtectedAppend { sb, data } => {
                if data.is_empty() || data.len() > rush_ipc::MAX_PROTECTED_SEGMENT {
                    return None;
                }
                K::ProtectedAppend { sb, data }
            }
            MediaCmd::ProtectedRemove { sb, start, end } if range_ok(start, end) => {
                K::ProtectedRemove { sb, start, end }
            }
            MediaCmd::ProtectedAbort { sb } => K::ProtectedAbort { sb },
            MediaCmd::ProtectedTimestampOffset { sb, offset } if time_ok(offset) => {
                K::ProtectedTimestampOffset { sb, offset }
            }
            MediaCmd::ProtectedAppendWindow { sb, start, end } if range_ok(start, end) => {
                K::ProtectedAppendWindow { sb, start, end }
            }
            _ => return None,
        })
    }
}

/// Faixa de um `SourceBuffer` (do segmento de inicialização).
#[derive(Clone, Debug, PartialEq)]
pub struct MseTrack {
    /// Chave da faixa, única na página.
    pub key: u32,
    pub video: bool,
    /// Codec RFC 6381 (`avc1.64001f`, `mp4a.40.2`).
    pub codec: String,
    /// `avcC` (vídeo) ou `AudioSpecificConfig` (áudio).
    pub config: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub sample_rate: u32,
    pub channels: u16,
}

/// Amostra codificada (um quadro de vídeo ou de áudio), em segundos.
#[derive(Clone, Debug, PartialEq)]
pub struct MseSample {
    pub key: u32,
    pub pts: f64,
    pub dts: f64,
    pub duration: f64,
    pub keyframe: bool,
    pub data: Vec<u8>,
    /// Cifragem da amostra (Common Encryption): o CDM do navegador decifra.
    pub enc: Option<rush_media::cenc::SampleEncryption>,
}

/// Estado de um `<audio>` ou `<video>` no `rush-webapi`.
#[derive(Clone, Debug)]
pub struct MediaElementState {
    pub ready_state: u8,
    pub duration: f64,
    pub current_time: f64,
    pub paused: bool,
    pub ended: bool,
    pub volume: f32,
    pub muted: bool,
    /// `playbackRate`.
    pub rate: f64,
    pub src: String,
    /// O motor está tocando (`playing` já disparou).
    pub running: bool,
    /// O motor já disse que toca: só então um "pausado" dele vale.
    pub engine_plays: bool,
    /// Há promessas de `play()` à espera (`play.rs`).
    pub play_waits: bool,
    /// O motor externo já avisou que não consegue decodificar esta fonte.
    pub error: bool,
    /// `autoplay` só dispara uma vez por fonte carregada.
    pub autoplay_started: bool,
    /// Callback do `MediaSource` ligado (MSE).
    pub mse: Option<Root>,
    /// `SourceBuffer`s do `MediaSource` ligado.
    pub mse_sbs: Vec<u32>,
    /// `endOfStream()` foi chamado.
    pub mse_ended: bool,
    /// Busca em andamento (`seeking`).
    pub seeking: bool,
    /// Dimensão dos quadros (`videoWidth`/`videoHeight`).
    pub video_size: Option<(u32, u32)>,
    /// `MediaKeys` ligado (EME).
    pub media_keys: Option<u32>,
    /// O `MediaKeys` é de caminho protegido (PlayReady pela Media
    /// Foundation): o pipeline do sistema demuxa, decifra e decodifica, e o
    /// MSE deste elemento deve repassar os segmentos inteiros ao navegador
    /// em vez de demuxar aqui (encaixe do `rush-mfplayer`).
    pub media_keys_protected: bool,
    /// O `MediaSource` ligado já foi passado ao pipeline do sistema
    /// ([`MediaCmd::ProtectedOpen`]).
    pub protected_open: bool,
    /// O player está parado esperando uma chave (EME).
    pub waiting_for_key: bool,
    /// Dados de inicialização que já dispararam `encrypted`.
    pub eme_seen: Vec<(&'static str, Vec<u8>)>,
    /// Relógio da página (ms) do último estado do motor: o `currentTime`
    /// avança entre um aviso e outro.
    pub reported_at: Option<f64>,
    /// Número da carga em curso e buscas pedidas nela.
    pub load_no: u32,
    pub seeks: u32,
    /// O que o motor contou da carga do arquivo.
    pub file: Option<rush_ipc::MediaFileMsg>,
    /// Último `progress` (relógio da página, ms).
    pub progress_at: f64,
}

impl Default for MediaElementState {
    fn default() -> Self {
        Self {
            ready_state: 0,
            duration: f64::NAN,
            current_time: 0.0,
            paused: true,
            ended: false,
            volume: 1.0,
            muted: false,
            rate: 1.0,
            src: String::new(),
            running: false,
            engine_plays: false,
            play_waits: false,
            error: false,
            autoplay_started: false,
            mse: None,
            mse_sbs: Vec::new(),
            mse_ended: false,
            seeking: false,
            video_size: None,
            media_keys: None,
            media_keys_protected: false,
            protected_open: false,
            waiting_for_key: false,
            eme_seen: Vec::new(),
            reported_at: None,
            load_no: 0,
            seeks: 0,
            file: None,
            progress_at: f64::NEG_INFINITY,
        }
    }
}

thread_local! {
    static CUR: RefCell<Option<Box<State>>> = const { RefCell::new(None) };
}

/// Executa `f` com o estado da página em curso.
///
/// # Panics
/// Fora de `WebRuntime::enter` ou se já houver um empréstimo ativo (erro de
/// programação: uma nativa chamou JS segurando o estado).
pub(crate) fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    CUR.with(|c| {
        let mut b = c.borrow_mut();
        let s = b
            .as_mut()
            .expect("rush-webapi: estado acessado fora de WebRuntime::enter");
        f(s)
    })
}

/// Coloca o estado no `thread_local` (entrada).
pub(crate) fn install(s: Box<State>) {
    CUR.with(|c| {
        let mut b = c.borrow_mut();
        assert!(b.is_none(), "rush-webapi: entrada aninhada em WebRuntime");
        *b = Some(s);
    });
}

/// Tira o estado do `thread_local` (saída).
pub(crate) fn uninstall() -> Box<State> {
    CUR.with(|c| c.borrow_mut().take().expect("rush-webapi: estado ausente"))
}

/// Destino do log do JS (erros, avisos, tempos).
pub type LogFn = Box<dyn FnMut(&str)>;

/// Alvo de um evento disparado pelo lado Rust.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Window,
    Node(NodeId),
}

/// Tarefa da fila de tarefas (macrotarefa).
pub(crate) enum Task {
    /// Chama `f(...args)` com `this = undefined`.
    Call(Root, Vec<Root>),
    /// Chama `f(n)` sem soltar a raiz de `f` (callbacks de longa vida,
    /// como o do `MediaSource`).
    Notify(Root, f64),
    /// Esvazia a caixa de entrada da EME no gancho JS (`eme.rs`).
    Eme,
    /// Reavalia o `readyState` de um elemento MSE (depois de uma busca: o
    /// `seeking` fica `true` até aqui, como no navegador).
    /// Avisar a página do que a política barrou.
    Violations,
    MediaCheck(NodeId),
    /// Evento simples (sem dados extras).
    Event {
        target: Target,
        kind: &'static str,
        bubbles: bool,
    },
    /// Resultado de uma busca de `fetch`/XHR: chama o callback.
    Net(Root, Result<rush_engine::Response, String>),
    /// Parte de uma resposta em fluxo ou evento de WebSocket; `bool`: a
    /// última (solta a raiz do callback). Ver `net::run_feed`.
    Feed(Root, crate::net::Feed, bool),
    /// Script de um elemento `<script>` ficou pronto (ou falhou).
    Script(usize),
    /// Chegou uma dependência (URL) do módulo `usize`.
    ModuleCheck(usize, String),
    /// O módulo `usize` pode ser avaliado (ou falhou).
    Module(usize),
    /// Chegou uma dependência (URL) de um `import()` dinâmico.
    DynImportCheck(usize, String),
    /// Um `import()` dinâmico pode ser resolvido/rejeitado.
    DynImport(usize),
    /// Evento de animação ou transição do CSS.
    Anim(rush_engine::live::AnimEvent),
    /// Um objeto de `getAnimations()` terminou (ou foi cancelado).
    AnimDue(u64),
    /// Um `<iframe loading=lazy>` chegou perto da janela.
    Frame(NodeId),
    /// As legendas de uma mídia precisam ser conferidas (`tracks.rs`).
    Cues(NodeId),
    /// O vídeo da janela flutuante ainda pode ficar nela? (`pip.rs`)
    Pip,
    /// As promessas de `play()` de uma mídia têm resposta (`play.rs`).
    Played(NodeId, crate::play::Outcome),
}

/// Marca na fila de tarefas: um timer só passa na frente do que chegou
/// depois do prazo dele. Sem isso, numa página ocupada, o `setTimeout` que
/// aborta um pedido demorado rodava com a resposta já na fila.
///
/// A chegada é anotada a cada volta. Contar a fila inteira como um bloco só
/// prendia o timer também atrás do que tinha chegado depois do prazo.
#[derive(Default)]
pub(crate) struct Served {
    /// Quantas tarefas chegaram em cada volta e desde quando podem ter chegado.
    waves: VecDeque<(usize, f64)>,
    /// A última vez em que a fila foi contada.
    seen: f64,
}

impl Served {
    /// Agora (`now`) a fila tem `len` tarefas: as que ainda não tinham sido
    /// contadas chegaram depois da contagem anterior.
    pub fn count(&mut self, len: usize, now: f64) {
        let mut known: usize = self.waves.iter().map(|w| w.0).sum();
        if len > known {
            self.waves.push_back((len - known, self.seen));
        }
        // Alguém tirou tarefas da fila sem rodar.
        while known > len {
            let last = self.waves.back_mut().expect("há tarefas contadas");
            let cut = last.0.min(known - len);
            last.0 -= cut;
            known -= cut;
            if last.0 == 0 {
                self.waves.pop_back();
            }
        }
        self.seen = now;
    }

    /// Uma tarefa saiu da fila e rodou.
    pub fn ran(&mut self) {
        if let Some(first) = self.waves.front_mut() {
            first.0 -= 1;
            if first.0 == 0 {
                self.waves.pop_front();
            }
        }
    }

    /// Tudo o que chegou antes disto já rodou.
    pub fn until(&self) -> f64 {
        self.waves.front().map_or(self.seen, |w| w.1)
    }
}

impl Task {
    /// `load` ou `error` de um elemento.
    pub fn is_load(&self) -> bool {
        matches!(
            self,
            Task::Event {
                target: Target::Node(_),
                kind: "load" | "error",
                ..
            }
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadyState {
    Loading,
    Interactive,
    Complete,
}

impl ReadyState {
    pub fn as_str(self) -> &'static str {
        match self {
            ReadyState::Loading => "loading",
            ReadyState::Interactive => "interactive",
            ReadyState::Complete => "complete",
        }
    }
}

/// Um timer (`setTimeout`/`setInterval`).
pub(crate) struct Timer {
    pub callback: Root,
    pub args: Vec<Root>,
    pub interval: Option<f64>,
    /// Aninhamento (o navegador força 4 ms a partir do 5º nível).
    pub nesting: u32,
}

/// Entrada do heap de timers: (vencimento em µs, sequência, id).
pub(crate) type TimerKey = std::cmp::Reverse<(u64, u64, u32)>;

#[derive(Default)]
pub(crate) struct Timers {
    pub heap: BinaryHeap<TimerKey>,
    pub map: HashMap<u32, Timer>,
    pub next_id: u32,
    pub seq: u64,
    /// Nível de aninhamento do timer em execução.
    pub nesting: u32,
}

/// O que fazer com a resposta de um pedido de rede.
pub(crate) enum Purpose {
    /// `fetch`/XHR: chama o callback JS com a resposta.
    Callback(Root),
    /// `fetch` em fluxo: o callback recebe cabeçalho, pedaços e o fim.
    Stream(Root),
    /// WebSocket: o callback recebe os eventos.
    Socket(Root),
    /// Folha de estilo de um `<link>` ou de um `@import` (pela URL).
    Sheet(String),
    /// Script ou módulo (pela URL): vai para o cache de scripts.
    Prefetch(String),
    /// Imagem de um `<img>` que o embutidor não busca (`imgs.rs`): o hash da
    /// chave e a URL.
    Image(u64, String),
    /// `<link rel=preload>` do que o motor busca depois (fonte, imagem...).
    Preload(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScriptMode {
    /// Do parser, sem `defer`/`async`: roda na ordem do documento.
    Sync,
    /// `defer` ou módulo do parser: depois do parse, em ordem.
    Defer,
    /// `async` (ou inserido por JS): quando chegar.
    Async,
    /// Inserido por JS com `async = false`: na ordem em que entrou.
    Ordered,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScriptStatus {
    Fetching,
    Ready,
    Failed,
    Done,
}

pub(crate) struct ScriptRec {
    /// `integrity` do elemento.
    pub integrity: String,
    pub node: NodeId,
    pub module: bool,
    pub mode: ScriptMode,
    pub url: Option<String>,
    pub text: Option<String>,
    pub status: ScriptStatus,
}

/// Registro de mutação para `MutationObserver`.
#[derive(Clone, Debug)]
pub(crate) struct MutationRec {
    pub kind: &'static str,
    pub target: NodeId,
    pub added: Vec<NodeId>,
    pub removed: Vec<NodeId>,
    pub prev: Option<NodeId>,
    pub next: Option<NodeId>,
    pub attr: Option<String>,
    pub old: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ObserveOpts {
    pub child_list: bool,
    pub attributes: bool,
    pub character_data: bool,
    pub subtree: bool,
    pub attr_old: bool,
    pub cdata_old: bool,
    pub filter: Option<Vec<String>>,
}

pub(crate) struct ObserverReg {
    pub observer: u32,
    pub target: NodeId,
    pub opts: ObserveOpts,
}

/// O que o JS fez com o histórico, para o navegador acompanhar.
#[derive(Clone, Debug, PartialEq)]
pub enum HistoryOp {
    /// Entrada nova deste documento (`pushState`, `#âncora`).
    Push(String),
    /// Só o endereço da entrada atual mudou.
    Replace(String),
    /// `history.go`: quem conhece as outras entradas é o navegador.
    Go(i32),
    /// Voltou a uma entrada deste documento: a rolagem dela.
    Scroll(f32),
}

/// Navegação pedida pelo JS (`location.href = ...`), para o embutidor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NavRequest {
    Load {
        url: String,
        replace: bool,
    },
    Post {
        url: String,
        content_type: String,
        body: Vec<u8>,
    },
    /// `click()` num link com `download`. `made`: os bytes de um `blob:`,
    /// guardados já, porque a página costuma revogar a URL logo depois.
    Download {
        url: String,
        name: Option<String>,
        made: Option<(std::sync::Arc<[u8]>, String)>,
    },
    /// `window.open` (`id`: como a página chama a janela nova).
    Window {
        id: u32,
        url: String,
        features: String,
    },
    /// Numa janela aberta por ela (`id`) ou nela mesma (0).
    WindowOp {
        id: u32,
        op: WindowOp,
    },
    Reload,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowOp {
    Close,
    Focus,
    Navigate(String),
}

/// Mutação granular do DOM para invalidação incremental no motor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DomMutation {
    Attr { node: NodeId, name: String },
    Subtree(NodeId),
    StyleSheets,
    Full,
}

#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub scripts_run: u32,
    pub script_ms: f64,
    pub errors: Vec<String>,
    pub console: Vec<String>,
    pub tasks: u64,
    pub timers_fired: u64,
    pub frames: u64,
    pub fetches: u32,
    /// Layouts síncronos pedidos por leituras de geometria (e o tempo deles).
    pub sync_layouts: u64,
    pub sync_layout_ms: f64,
}

/// Caixa de um nó no último layout (px CSS, coordenadas do documento).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BoxRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// `position: fixed` (ou dentro de um): coordenadas da janela.
    pub fixed: bool,
}

/// [`rush_layout::LayoutTree::spills`], por elemento.
pub(crate) type Spills = rush_dom::NodeMap<rush_gfx::Rect>;

/// Rolagem própria de uma caixa (`overflow: auto/scroll`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct BoxScroll {
    /// Posição que o JS enxerga (já conta o pedido ainda não aplicado).
    pub pos: [f32; 2],
    /// Posição do último layout: se ela muda, a página recebe `scroll`.
    pub laid: [f32; 2],
    /// Posição com que as caixas de `State::boxes` foram medidas.
    pub boxed: [f32; 2],
    /// Limite da rolagem.
    pub max: [f32; 2],
    /// Área visível (sem a borda).
    pub size: [f32; 2],
}

pub(crate) struct State {
    /// Contexto do WebAssembly da página (a loja some com a página).
    pub wasm: Option<crate::wasm::CtxGuard>,
    pub doc: Document,
    pub sheets: Vec<Stylesheet>,
    pub url: Url,
    pub loader: Arc<dyn ResourceLoader>,
    /// Política de segurança (CSP) do documento.
    pub policy: Arc<rush_csp::Policy>,
    /// `<script>` e `<style>` que ela barrou.
    pub denied: HashSet<NodeId>,
    /// Relatórios já mandados.
    pub reported: HashSet<String>,
    /// Nonce de um script aceito: vale para os módulos que ele importa.
    pub script_nonce: String,
    /// `document.write` em curso: o que entra conta como vindo do HTML.
    pub writing: bool,
    pub(crate) fonts: crate::fontset::FontSet,
    /// Pedidos terminados que o JS ainda não viu (`performance`).
    pub(crate) timings: Vec<rush_engine::FetchTiming>,
    /// Objeto JS de cada nó (identidade: o mesmo objeto sempre).
    pub wrappers: Vec<Option<Root>>,
    /// Nós com objeto JS que estão destacados (candidatos a coleta).
    pub detached_wrapped: usize,
    /// Protótipos das interfaces (índice = `wrap::IFACES`).
    pub protos: Vec<Root>,
    /// Outros objetos fixos: `window.location`, ganchos do prelúdio...
    pub hooks: Option<Root>,
    pub style_proto: Option<Root>,
    pub computed_proto: Option<Root>,
    pub token_list_proto: Option<Root>,
    /// Documentos secundários, coleções vivas, componentes e slots.
    pub nodes: crate::nodes::Nodes,
    pub(crate) ranges: crate::ranges::Ranges,
    /// Mutações em andamento que registram um só `MutationRecord` no fim.
    pub mute_records: bool,
    /// `el.style`, `el.classList`, `el.dataset` (um por nó, criados sob demanda).
    pub style_objs: rush_dom::NodeMap<Root>,
    pub classlist_objs: rush_dom::NodeMap<Vec<(u8, Root)>>,
    pub dataset_objs: rush_dom::NodeMap<Root>,

    /// `<script>` já iniciados (do parser, de `innerHTML` ou já executados).
    pub started_scripts: rush_dom::NodeSet,
    /// Nós removidos desde a última coleta de nós destacados.
    pub removed_since_gc: usize,
    /// Fim e duração da última coleta de nós destacados com a página em uso:
    /// a próxima espera um múltiplo da pausa dela.
    pub(crate) detached_gc: Option<(Instant, std::time::Duration)>,
    pub tasks: VecDeque<Task>,
    /// Até que hora (do `performance`) a fila já foi atendida.
    pub(crate) served: Served,
    pub timers: Timers,
    pub raf: Vec<(u32, Root)>,
    pub raf_next: u32,
    pub idle: Vec<(u32, Root)>,

    pub net: Net,
    pub requests: HashMap<u32, Purpose>,

    pub scripts: Vec<ScriptRec>,
    /// Próximo script do parser a rodar (índices em `scripts`).
    pub parser_queue: VecDeque<usize>,
    pub defer_queue: VecDeque<usize>,
    /// Scripts `async` que chegaram antes de o parser alcançá-los.
    pub early_async: Vec<usize>,
    /// Os inseridos por JS com `async = false`, na ordem.
    pub ordered_queue: VecDeque<usize>,
    /// `<script>` em que a página já mexeu no `async` (deixam de ser `async`
    /// por padrão).
    pub async_unforced: rush_dom::NodeSet,
    pub current_script: Option<NodeId>,
    pub(crate) writes: crate::write::Writes,
    pub ready_state: ReadyState,
    pub dcl_fired: bool,
    pub load_fired: bool,
    /// Folhas de `<link>` pedidas e ainda não chegadas.
    pub pending_sheets: usize,

    pub mutation_regs: Vec<ObserverReg>,
    pub mutation_queues: HashMap<u32, Vec<MutationRec>>,
    pub mutation_notify_pending: bool,
    /// Falta pôr a entrega dos registros na fila de microtarefas do JS.
    pub mutation_queue_needed: bool,
    /// Próximo id de `MutationObserver`.

    /// `localStorage` e `sessionStorage` (em memória por enquanto).
    pub local_storage: Vec<(String, String)>,
    pub session_storage: Vec<(String, String)>,
    pub cookies: Vec<(String, String)>,

    pub nav_requests: Vec<NavRequest>,
    pub mutations: Vec<DomMutation>,
    /// URL mudou por `history.pushState` (o embutidor atualiza a barra).
    pub history_ops: Vec<HistoryOp>,
    /// Entradas da aba antes e depois das deste documento. `None`: não há
    /// aba (quadros, testes), e o `history` anda só no documento.
    pub history_around: Option<(u32, u32)>,
    /// `history.scrollRestoration` é `manual`.
    pub scroll_manual: bool,

    pub viewport: (f32, f32),
    pub scroll: (f32, f32),
    pub scroll_request: Option<(f32, f32)>,
    /// Caixas com rolagem própria (`overflow: auto/scroll`), do último layout.
    pub box_scrolls: rush_dom::NodeMap<BoxScroll>,
    /// Os elementos `sticky` do layout das caixas.
    pub stuck: std::cell::RefCell<crate::geom::StuckAt>,
    pub spills: Spills,
    pub grids: rush_layout::Grids,
    pub motion: crate::motion::Motion,
    /// Controles do navegador nas mídias.
    pub media_ui: crate::media_ui::Ctl,
    pub tracks: crate::tracks::Tracks,
    /// Quem está na janela flutuante, e se estava no documento ao entrar.
    pub pip: Option<(NodeId, bool)>,
    /// Rolagens de caixas pedidas pelo JS que o motor ainda não aplicou.
    pub box_scroll_requests: rush_dom::NodeMap<[f32; 2]>,
    /// Caixas que rolaram e ainda não receberam o evento `scroll`.
    pub box_scrolled: Vec<NodeId>,
    pub dark: bool,
    pub time_origin: Instant,
    /// Adiantamento do relógio virtual (o modo sem janela pula esperas).
    pub skew_ms: f64,
    /// Relógio parado neste instante (ver `WebRuntime::hold_clock`).
    pub held_ms: Option<f64>,
    /// Relógio do último quadro de animação (ms; quadros a ~60 Hz).
    pub last_frame: f64,
    /// Intervalo mínimo entre quadros de animação (ver
    /// `WebRuntime::set_frame_interval`).
    pub frame_ms: f64,

    /// Origem de cada folha de `sheets` (ver `sheets.rs`).
    pub(crate) sheet_keys: Vec<crate::sheets::SheetKey>,
    /// Folhas do carregamento fora de uso (elemento removido).
    pub(crate) sheet_store: HashMap<crate::sheets::SheetKey, Stylesheet>,
    pub(crate) cssom: crate::sheets::Cssom,
    /// Elementos do HTML → intervalo das folhas deles em `Base(n)`.
    pub base_nodes: rush_dom::NodeMap<(u32, u32)>,
    /// O mesmo para os `media="print"` do carregamento (já restritos).
    pub print_nodes: rush_dom::NodeMap<(u32, u32)>,
    pub sheet_cache: HashMap<String, Arc<str>>,
    pub sheets_dirty: bool,
    /// Muda a cada recálculo das folhas (chave de caches).
    pub sheets_gen: u64,
    /// `<link>` cujas folhas já estão na base (nó, URL).
    pub initial_links: Vec<(NodeId, String)>,
    /// `<link>` inseridos por JS esperando a folha (nó, URL).
    pub pending_links: Vec<(NodeId, String)>,
    /// O que cada `<link>` carregou por último (ver [`crate::sheets`]).
    pub(crate) link_loads: rush_dom::NodeMap<(crate::sheets::LinkKind, String)>,
    /// `<link>` à espera de uma pré-carga (pela URL).
    pub(crate) link_waiters: Vec<(NodeId, String)>,

    /// `<script type="importmap">` do documento.
    pub import_map: crate::importmap::ImportMap,
    /// Scripts por URL: `None` em busca; `Some(Ok(texto))` ou erro.
    pub script_cache: HashMap<String, Option<Result<String, String>>>,
    /// Módulos buscados de antemão (`modules::warm`).
    pub warmed: usize,
    /// Scripts esperando uma URL do cache (URL, índice em `scripts`).
    pub script_waiters: Vec<(String, usize)>,
    /// Scripts `async` do parser ainda não executados (seguram o `load`).
    pub async_pending: usize,
    pub async_counted: std::collections::HashSet<usize>,
    /// Quantos scripts vieram do parser (os primeiros de `scripts`).
    pub parser_script_count: usize,
    pub module_jobs: Vec<crate::modules::ModuleJob>,
    pub dyn_imports: Vec<crate::modules::DynamicImportJob>,
    pub modules_pending: usize,
    pub module_defer_block: bool,

    pub selector_cache: HashMap<String, Rc<Vec<Selector>>>,
    /// Caixas do último layout (por nó) e a época do documento delas.
    pub boxes: Option<(u64, rush_dom::NodeMap<BoxRect>)>,
    /// `boxes` veio do layout que a própria página pediu: já conta as
    /// transformações das animações. As do motor não contam (`moves`).
    pub(crate) boxes_own: bool,
    /// A transformação de cada camada do motor, neste instante.
    pub(crate) moves: rush_dom::NodeMap<rush_gfx::Affine>,
    /// O script mexeu numa animação que muda o layout.
    pub(crate) anim_boxes: bool,
    /// `moves` mudou: os observadores de geometria têm o que rever.
    pub(crate) moved_pending: bool,
    /// Há observadores de geometria (`IntersectionObserver`...).
    pub(crate) geo_watch: bool,
    /// Geração das folhas usada na última atualização de `boxes`.
    pub(crate) sync_layout_sheets_gen: u64,
    /// Tempo gasto em layouts síncronos na janela atual (início, ms).
    pub(crate) sync_spent: (Option<Instant>, f64),
    /// Medidas de texto do motor, para o layout síncrono dar o mesmo que o
    /// da tela.
    pub(crate) measurer: Option<Rc<dyn rush_gfx::TextMeasurer>>,
    /// Estilos do último layout síncrono: o próximo recalcula só os nós
    /// que o diário do documento diz que mudaram.
    pub(crate) sync_styles: Option<Box<crate::geom::SyncStyles>>,
    /// Regras por propriedade, para `getComputedStyle`.
    pub(crate) decl_index: Option<crate::resolved::DeclIndex>,
    /// Caixas novas vindas do embutidor (`set_boxes`): os observadores de
    /// geometria rodam na próxima vez que o runtime entrar.
    pub(crate) after_layout_pending: bool,
    /// Uma caixa andou sem layout e pode ter mudado até onde o contêiner dela
    /// rola: `scrollWidth` e `scrollHeight` pedem um layout.
    pub(crate) extents_old: bool,
    pub doc_height: f32,
    /// Até onde a página rola para a direita.
    pub doc_width: f32,
    /// Quem ouve a roda do mouse.
    pub(crate) wheel: crate::wheel::Listeners,
    pub focused: Option<NodeId>,
    pub focus_visible: bool,
    pub(crate) autofocus: crate::autofocus::Autofocus,
    /// Posição do cursor / seleção por nó de texto: `(âncora, cursor)` em índices de `char`.
    pub carets: rush_dom::NodeMap<(usize, usize)>,
    /// Rolagem horizontal dos campos de uma linha (o cursor sempre à vista).
    pub(crate) field_scroll: rush_dom::NodeMap<[f32; 2]>,
    /// Coluna de partida das setas para cima e para baixo.
    pub(crate) goal_x: Option<f32>,
    /// Edição de texto rico e seleção do documento.
    pub(crate) edit: crate::edit::Edit,
    /// O que desfazer em cada campo de formulário.
    pub(crate) field_logs: rush_dom::NodeMap<crate::fields::Log>,
    /// Campo em que a pessoa arrasta uma seleção.
    pub(crate) drag_field: Option<NodeId>,
    /// Datas digitadas pela metade.
    pub(crate) drafts: Rc<rush_style::fields::Drafts>,
    /// Parte em foco do campo de data em foco.
    pub(crate) date_part: usize,
    /// Seletor pedido à janela.
    pub(crate) picker_ask: Option<crate::fields::PickerAsk>,
    pub(crate) select: crate::select::SelectState,
    /// Campos de login e de endereço.
    pub(crate) autofill: crate::autofill::Track,
    /// Corretor ortográfico.
    pub(crate) spell: crate::spell::Spell,
    /// Texto provisório do IME.
    pub composing: Option<crate::compose::Composing>,
    /// Nó editável cujo valor mudou desde que recebeu foco (dispara `change` no `blur`).
    pub dirty_value: Option<NodeId>,
    /// Onde a pessoa digitou (ver [`crate::typed`]).
    pub(crate) typed: crate::typed::Typed,
    /// Texto copiado/recortado para a área de transferência do navegador.
    pub clipboard_out: Option<String>,
    /// Texto atualmente selecionado na página (para `window.getSelection()`).
    pub selection_text: String,
    /// Conta as seleções feitas pela pessoa (o JS descarta a dele).
    pub selection_seq: u32,
    /// `true` quando o JS chamou `getSelection().removeAllRanges()` / `empty()`.
    pub selection_cleared: bool,
    /// Controle `<input type="range">` sendo arrastado.
    pub active_range: Option<NodeId>,
    /// Elemento pintado sob o ponteiro, dito pelo embutidor (`aim`).
    pub pointer_target: Option<NodeId>,
    /// Scripts clássicos inline já executados.
    pub inline_scripts: u32,
    /// Elemento onde o dedo desceu (modo responsivo): recebe o gesto todo.
    pub touch_target: Option<NodeId>,
    /// Os eventos de mouse em curso são os que seguem um toque: os de
    /// ponteiro já saíram.
    pub tapping: bool,
    /// Estado de cada `<audio>`/`<video>` por `NodeId`.
    pub media: rush_dom::NodeMap<MediaElementState>,
    /// Comandos pendentes para o motor de mídia externo (`NodeId.0, MediaCmd`).
    pub media_cmds: Vec<(u32, MediaCmd)>,
    pub fullscreen_req: Option<bool>,
    /// URL de objeto → callback do `MediaSource` (MSE).
    pub mse_urls: HashMap<String, Root>,
    /// Callbacks de `MediaSource` com `Task::Notify` na fila (um por aviso):
    /// a raiz só é solta depois que o aviso roda.
    pub(crate) mse_pending: Vec<Root>,
    pub(crate) source_buffers: HashMap<u32, crate::mse::SourceBufferState>,
    pub next_sb: u32,
    pub next_track_key: u32,
    /// `CompressionStream`/`DecompressionStream` em andamento.
    pub(crate) flates: HashMap<u32, crate::flate::Flate>,
    pub next_flate: u32,
    /// Pedidos de EME para o CDM do navegador.
    pub cdm_requests: Vec<rush_ipc::eme::CdmRequest>,
    /// Respostas do CDM e `encrypted` do MSE esperando o gancho JS.
    pub(crate) eme_inbox: VecDeque<crate::eme::Inbox>,
    pub(crate) eme_hook: Option<Root>,
    /// Já há um [`Task::Eme`] na fila.
    pub(crate) eme_task: bool,
    /// `MediaKeys` criados pela página (soltos com a página).
    pub(crate) eme_keys: Vec<u32>,
    pub(crate) pointer: crate::pointer::Pointer,
    pub(crate) drag: crate::drag::Drag,
    pub rendered_epoch: u64,
    /// `<canvas>` com `Context2D` aberto por JS e objetos de apoio.
    pub canvases: rush_dom::NodeMap<crate::canvas::CanvasRec>,
    pub canvas_paths: HashMap<u32, rush_canvas::Path>,
    pub canvas_gradients: HashMap<u32, rush_canvas::Gradient>,
    pub canvas_patterns: HashMap<u32, rush_canvas::Pattern>,
    pub loose_bitmaps: crate::canvas::LooseBitmaps,
    pub next_canvas_obj: u32,
    pub canvas_dirty: bool,
    /// Um `<link rel="icon">` entrou ou mudou.
    pub icon_changed: bool,
    /// Propriedades personalizadas com valor de animação: passam pela cascata.
    pub animated_vars: std::sync::Arc<rush_style::registered::Animated>,
    /// Contextos WebGL (vazio até a página pedir um).
    pub(crate) webgl: crate::webgl::GlState,
    pub workers: HashMap<u32, crate::worker::WorkerHost>,
    /// `<iframe>` em outros processos (`frames.rs`).
    pub(crate) frames: crate::frames::FrameState,
    pub next_worker: u32,
    /// Este runtime é o de um Web Worker.
    pub(crate) dialogs: crate::dialogs::Dialogs,
    pub(crate) worker_side: Option<crate::worker::Side>,
    /// Porta de plataforma e respostas pendentes (`platform.rs`).
    pub platform: crate::platform::PlatformState,
    pub waker: Option<Arc<dyn Fn() + Send + Sync>>,
    /// HTML editado em `<iframe>` (`srcdoc` / `contentDocument`) a sincronizar em `Page::frames`.
    pub iframe_pending: rush_dom::NodeMap<String>,
    /// `contentDocument` que um script pegou, por `<iframe>`: a raiz dele e o
    /// resumo do que já foi para `Page::frames`.
    pub iframe_docs: rush_dom::NodeMap<(NodeId, u64)>,
    pub iframe_srcdoc_cache: rush_dom::NodeMap<String>,
    /// `(serial, epoch)` do documento na última varredura de `srcdoc`: sem
    /// mutação desde então, a saída do JS não percorre a árvore de novo.
    pub iframe_scanned: (u64, u64),

    /// `localStorage` mudou desde a última persistência.
    pub storage_dirty: bool,
    /// A aba foi aberta por outra (`window.opener`).
    pub has_opener: bool,
    /// Mensagens `postMessage` pendentes para envio via IPC: `(target_origin, json_data, to_opener)`.
    pub post_messages: Vec<(String, String, bool)>,
    /// Arquivos selecionados por nó `<input type="file">`.
    pub input_files: rush_dom::NodeMap<Vec<PickedFileData>>,
    /// Muda a cada troca de arquivos (o JS guarda a `FileList` pronta).
    pub files_seq: u32,
    /// URLs `blob:` criadas pela página.
    pub blobs: rush_engine::blob::Owned,
    /// `blob:` que cada `<img>` segura: a página pode revogar a URL no
    /// `load`, e a imagem só é lida depois (no layout ou no `drawImage`).
    pub(crate) anims: crate::anims::Anims,
    pub(crate) imgs: crate::imgs::Imgs,
    pub(crate) img_blobs: rush_dom::NodeMap<rush_engine::blob::Hold>,
    /// Imagens da página, emprestadas enquanto o JS roda.
    pub images: rush_layout::Images,
    /// Pedidos pendentes de seletor nativo de arquivos.
    pub pending_file_picks: Vec<FilePickerRequest>,
    pub next_file_pick_id: u32,
    /// Mapeia `id` do pedido de arquivo → nó `<input>`.
    pub file_pick_nodes: HashMap<u32, NodeId>,
    /// Corpos de respostas de `fetch` ainda não lidos: (id, tipo, bytes).
    pub bodies: VecDeque<(u32, String, Vec<u8>)>,
    /// `performance.timeOrigin` (ms desde a época Unix).
    pub time_origin_epoch_ms: f64,

    /// Próximo id de corpo de resposta.
    pub next_body: u32,
    /// Algum script pediu geometria (o embutidor refaz o layout com caixas).
    pub geometry_used: bool,
    /// Elemento sob o ponteiro (para `mouseover`/`mouseout`).
    pub hover: Option<NodeId>,
    /// Folhas já entregues ao último layout.
    pub rendered_sheets_gen: u64,

    pub stats: Stats,
    pub log: Option<LogFn>,
    /// Ferramentas de desenvolvedor: console guardado e objetos registrados.
    pub devtools: crate::devtools::Agent,
}

impl State {
    pub fn new(url: Url, loader: Arc<dyn ResourceLoader>) -> State {
        let policy = loader
            .policy()
            .unwrap_or_else(|| Arc::new(rush_csp::Policy::new(&url.href())));
        State {
            wasm: None,
            doc: Document::new(),
            sheets: Vec::new(),
            url,
            loader,
            policy,
            denied: HashSet::new(),
            reported: HashSet::new(),
            script_nonce: String::new(),
            writing: false,
            timings: Vec::new(),
            fonts: Default::default(),
            wrappers: Vec::new(),
            detached_wrapped: 0,
            protos: Vec::new(),
            hooks: None,
            style_proto: None,
            computed_proto: None,
            token_list_proto: None,
            nodes: crate::nodes::Nodes::default(),
            ranges: Default::default(),
            mute_records: false,
            style_objs: rush_dom::NodeMap::default(),
            classlist_objs: rush_dom::NodeMap::default(),
            dataset_objs: rush_dom::NodeMap::default(),
            started_scripts: rush_dom::NodeSet::default(),
            removed_since_gc: 0,
            detached_gc: None,
            tasks: VecDeque::new(),
            served: Served::default(),
            timers: Timers::default(),
            raf: Vec::new(),
            raf_next: 1,
            idle: Vec::new(),
            net: Net::new(),
            requests: HashMap::new(),
            scripts: Vec::new(),
            parser_queue: VecDeque::new(),
            defer_queue: VecDeque::new(),
            early_async: Vec::new(),
            ordered_queue: VecDeque::new(),
            async_unforced: rush_dom::NodeSet::default(),
            current_script: None,
            writes: Default::default(),
            ready_state: ReadyState::Loading,
            dcl_fired: false,
            load_fired: false,
            pending_sheets: 0,
            mutation_regs: Vec::new(),
            mutation_queues: HashMap::new(),
            mutation_notify_pending: false,
            mutation_queue_needed: false,
            local_storage: Vec::new(),
            session_storage: Vec::new(),
            cookies: Vec::new(),
            nav_requests: Vec::new(),
            mutations: Vec::new(),
            history_ops: Vec::new(),
            history_around: None,
            scroll_manual: false,
            viewport: (1280.0, 800.0),
            scroll: (0.0, 0.0),
            scroll_request: None,
            box_scrolls: rush_dom::NodeMap::default(),
            stuck: Default::default(),
            spills: Default::default(),
            grids: Default::default(),
            motion: Default::default(),
            media_ui: Default::default(),
            tracks: Default::default(),
            pip: None,
            box_scroll_requests: rush_dom::NodeMap::default(),
            box_scrolled: Vec::new(),
            dark: false,
            time_origin: Instant::now(),
            skew_ms: 0.0,
            held_ms: None,
            last_frame: f64::NEG_INFINITY,
            sheet_keys: Vec::new(),
            sheet_store: HashMap::new(),
            cssom: Default::default(),
            base_nodes: rush_dom::NodeMap::default(),
            print_nodes: rush_dom::NodeMap::default(),
            frame_ms: crate::FRAME_MS,
            sheet_cache: HashMap::new(),
            sheets_dirty: false,
            sheets_gen: 0,
            initial_links: Vec::new(),
            pending_links: Vec::new(),
            link_loads: Default::default(),
            link_waiters: Vec::new(),
            import_map: Default::default(),
            script_cache: HashMap::new(),
            warmed: 0,
            script_waiters: Vec::new(),
            async_pending: 0,
            async_counted: std::collections::HashSet::new(),
            parser_script_count: 0,
            module_jobs: Vec::new(),
            dyn_imports: Vec::new(),
            modules_pending: 0,
            module_defer_block: true,
            selector_cache: HashMap::new(),
            boxes: None,
            sync_layout_sheets_gen: u64::MAX,
            sync_spent: (None, 0.0),
            measurer: None,
            sync_styles: None,
            decl_index: None,
            after_layout_pending: false,
            extents_old: false,
            doc_height: 0.0,
            doc_width: 0.0,
            wheel: Default::default(),
            focused: None,
            focus_visible: false,
            autofocus: Default::default(),
            carets: rush_dom::NodeMap::default(),
            field_scroll: rush_dom::NodeMap::default(),
            goal_x: None,
            edit: Default::default(),
            field_logs: rush_dom::NodeMap::default(),
            drag_field: None,
            drafts: Default::default(),
            date_part: 0,
            picker_ask: None,
            select: Default::default(),
            composing: None,
            dirty_value: None,
            typed: Default::default(),
            autofill: Default::default(),
            spell: Default::default(),
            clipboard_out: None,
            selection_text: String::new(),
            selection_seq: 0,
            selection_cleared: false,
            active_range: None,
            pointer_target: None,
            inline_scripts: 0,
            touch_target: None,
            tapping: false,
            media: rush_dom::NodeMap::default(),
            media_cmds: Vec::new(),
            fullscreen_req: None,
            mse_urls: HashMap::new(),
            mse_pending: Vec::new(),
            source_buffers: HashMap::new(),
            next_sb: 0,
            next_track_key: 0,
            flates: HashMap::new(),
            next_flate: 0,
            cdm_requests: Vec::new(),
            eme_inbox: VecDeque::new(),
            eme_hook: None,
            eme_task: false,
            eme_keys: Vec::new(),
            pointer: Default::default(),
            drag: Default::default(),
            rendered_epoch: u64::MAX,
            canvases: rush_dom::NodeMap::default(),
            webgl: Default::default(),
            canvas_paths: HashMap::new(),
            canvas_gradients: HashMap::new(),
            canvas_patterns: HashMap::new(),
            loose_bitmaps: Default::default(),
            next_canvas_obj: 1,
            canvas_dirty: false,
            icon_changed: false,
            moves: Default::default(),
            boxes_own: false,
            anim_boxes: false,
            moved_pending: false,
            geo_watch: false,
            animated_vars: Default::default(),
            workers: HashMap::new(),
            next_worker: 0,
            dialogs: Default::default(),
            worker_side: None,
            frames: Default::default(),
            platform: Default::default(),
            waker: None,
            iframe_pending: rush_dom::NodeMap::default(),
            iframe_docs: rush_dom::NodeMap::default(),
            iframe_srcdoc_cache: rush_dom::NodeMap::default(),
            iframe_scanned: (u64::MAX, u64::MAX),
            storage_dirty: false,
            has_opener: false,
            post_messages: Vec::new(),
            input_files: rush_dom::NodeMap::default(),
            files_seq: 0,
            blobs: Default::default(),
            anims: Default::default(),
            imgs: Default::default(),
            img_blobs: rush_dom::NodeMap::default(),
            images: Default::default(),
            pending_file_picks: Vec::new(),
            next_file_pick_id: 1,
            file_pick_nodes: HashMap::new(),
            bodies: VecDeque::new(),
            time_origin_epoch_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0.0, |d| d.as_secs_f64() * 1000.0),
            next_body: 1,
            geometry_used: false,
            hover: None,
            rendered_sheets_gen: 0,
            stats: Stats::default(),
            log: None,
            devtools: Default::default(),
        }
    }

    /// Milissegundos desde a origem do tempo (`performance.now()`).
    pub fn now(&self) -> f64 {
        let real = || self.time_origin.elapsed().as_secs_f64() * 1000.0;
        self.held_ms.unwrap_or_else(real) + self.skew_ms
    }

    pub fn log(&mut self, msg: &str) {
        match &mut self.log {
            Some(f) => f(msg),
            None => eprintln!("{msg}"),
        }
    }

    /// Agenda a abertura do seletor nativo de arquivos para um `<input type="file">`.
    pub fn queue_file_pick(&mut self, node: NodeId) {
        let Some(el) = self.doc.element(node) else {
            return;
        };
        if &*el.tag != "input" || rush_style::fields::disabled(&self.doc, node) {
            return;
        }
        let ty = el.attr("type").unwrap_or("text").to_ascii_lowercase();
        if ty != "file" {
            return;
        }
        let accept = el.attr("accept").unwrap_or("").to_string();
        let multiple = el.attr("multiple").is_some();
        let id = self.next_file_pick_id;
        self.next_file_pick_id = self.next_file_pick_id.wrapping_add(1).max(1);
        self.file_pick_nodes.insert(id, node);
        self.pending_file_picks.push(FilePickerRequest {
            id,
            accept,
            multiple,
        });
    }

    /// Objeto JS já criado para o nó (sem criar).
    pub fn wrapper(&self, rt: &Runtime, id: NodeId) -> Option<Value> {
        self.wrappers
            .get(id.index())
            .copied()
            .flatten()
            .map(|r| rt.rooted(r))
    }

    /// URL base do documento (`<base href>` ou a própria URL).
    pub fn base_url(&self) -> String {
        let href = self.url.href();
        self.doc
            .find_element("base")
            .and_then(|b| self.doc.element(b))
            .and_then(|e| e.attr("href"))
            .and_then(|h| crate::url::resolve(&href, h))
            .filter(|u| self.policy.allows_base(u))
            .unwrap_or(href)
    }

    /// O endereço de um atributo da página, como a navegação o lê. Procura o
    /// `<base>` só no `<head>`: roteadores leem `a.href` de cada link.
    pub fn link(&self, href: &str) -> Option<Url> {
        let head = self.doc.find_element("head");
        let base = head
            .into_iter()
            .flat_map(|h| self.doc.children(h))
            .filter(|&n| self.doc.is_tag(n, "base"))
            .find_map(|n| self.doc.element(n)?.attr("href"))
            .and_then(|h| self.url.join(h));
        let href = self.net.encoding.encode_query(href);
        base.as_ref().unwrap_or(&self.url).join(&href)
    }

    /// Pede um recurso do documento (script, folha) à rede; a resposta volta
    /// por `route_done`.
    pub fn request(&mut self, url: &str, purpose: Purpose) -> u32 {
        self.request_prio(url, purpose, crate::net::PRIO_HIGH)
    }

    /// Quem pede um módulo ou uma pré-carga, para a política da página.
    pub fn module_asker(&self) -> rush_csp::Asker {
        rush_csp::Asker {
            nonce: self.script_nonce.clone(),
            ..Default::default()
        }
    }

    /// Pede um script para o elemento descrito por `asker`.
    pub fn request_script(
        &mut self,
        url: &str,
        asker: rush_csp::Asker,
        prio: u8,
        classic: bool,
    ) -> u32 {
        let doc = self.url.href();
        let dest = rush_engine::Destination::Script;
        let mut req = rush_engine::Request::subresource(url, dest, Some(&doc));
        req.asker = asker;
        if !classic {
            return self.send(req, prio, Purpose::Prefetch(url.to_string()));
        }
        let id = self.net.start_script(req, prio, self.loader.clone());
        self.requests.insert(id, Purpose::Prefetch(url.to_string()));
        id
    }

    /// Pede uma folha para o `<link>` `id`.
    pub fn request_link(&mut self, url: &str, id: NodeId) -> u32 {
        let doc = self.url.href();
        let dest = rush_engine::Destination::Style;
        let mut req = rush_engine::Request::subresource(url, dest, Some(&doc));
        if let Some(e) = self.doc.element(id) {
            req.asker = rush_engine::asker_of(e, false);
        }
        let purpose = Purpose::Sheet(url.to_string());
        self.send(req, crate::net::PRIO_HIGH, purpose)
    }

    /// [`State::request`] com prioridade na fila de rede.
    pub fn request_prio(&mut self, url: &str, purpose: Purpose, prio: u8) -> u32 {
        let dest = match purpose {
            Purpose::Sheet(_) => rush_engine::Destination::Style,
            Purpose::Prefetch(_) => rush_engine::Destination::Script,
            Purpose::Image(..) | Purpose::Preload(_) => rush_engine::Destination::Image,
            Purpose::Callback(_) | Purpose::Stream(_) | Purpose::Socket(_) => {
                rush_engine::Destination::Fetch
            }
        };
        let doc = self.url.href();
        let mut req = rush_engine::Request::subresource(url, dest, Some(&doc));
        if dest == rush_engine::Destination::Script {
            req.asker = self.module_asker();
        }
        self.send(req, prio, purpose)
    }

    /// Envia um pedido completo (`fetch`/XHR).
    pub fn send(&mut self, req: rush_engine::Request, prio: u8, purpose: Purpose) -> u32 {
        let id = self.net.start(req, prio, self.loader.clone());
        self.requests.insert(id, purpose);
        id
    }

    /// Estilos calculados mais recentes (ver [`crate::computed::ensure_styles`]).
    pub fn styles(&self) -> Option<&rush_style::Styles> {
        self.sync_styles.as_ref().map(|c| &c.styles)
    }

    /// Registra uma mutação granular do DOM para invalidação incremental.
    pub fn record_mutation(&mut self, m: DomMutation) {
        if matches!(self.mutations.first(), Some(DomMutation::Full)) {
            return;
        }
        if matches!(m, DomMutation::Full) || self.mutations.len() >= 64 {
            self.mutations.clear();
            self.mutations.push(DomMutation::Full);
            return;
        }
        self.mutations.push(m);
    }
}
