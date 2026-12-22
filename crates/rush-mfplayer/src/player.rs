//! Player protegido: Media Engine com MSE nativo, numa thread própria.
//!
//! Desenho (o mesmo do renderizador Media Foundation do Chromium/Edge e do
//! Firefox): o Rush não demultiplexa, não decifra e não decodifica nada. Os
//! segmentos que a página anexa ao `SourceBuffer` vão inteiros para o
//! `IMFSourceBuffer` do sistema; as licenças vão para o CDM ([`crate::Cdm`])
//! cujas chaves o motor recebe por `IMFMediaEngineEME::SetMediaKeys`; e a
//! imagem sai num swap chain sem janela (`EnableWindowlessSwapchainMode`)
//! que só o compositor do sistema lê. O processo vê um `HANDLE` da
//! superfície, que entrega ao DirectComposition ([`crate::OverlayHost`]).
//!
//! A fonte MSE do sistema chega ao motor por uma extensão
//! (`IMFMediaEngineExtension`) que responde à URL interna do player com o
//! `IMFMediaSourceExtension` criado aqui.
//!
//! Threads: todos os objetos do motor moram na thread `rush-mfplayer`. Os
//! métodos de [`PlayerControl`] só mandam mensagens; o estado sai por
//! [`PlayerEvent`] (no `sink`, nessa thread) e por um retrato
//! ([`PlayerControl::state`]) que qualquer thread lê sem esperar.

use std::collections::VecDeque;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::core::{implement, IUnknown, Interface, Ref, BOOL, BSTR, HRESULT};
use windows::Win32::Foundation::{CloseHandle, CompareObjectHandles, HANDLE, RECT};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};

use crate::cdm::Cdm;
use crate::com::*;

/// URL interna que a extensão reconhece como "a fonte MSE deste player".
const MSE_URL: &str = "rush-mse:source";

/// Intervalo dos retratos de tempo enquanto toca.
const TICK: Duration = Duration::from_millis(50);

/// `SourceBuffer` do player (índice local).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BufferId(pub u32);

/// Erro de `endOfStream(error)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MseError {
    Network,
    Decode,
}

/// Configuração do player.
#[derive(Clone, Debug, Default)]
pub struct PlayerConfig {
    /// Janela do navegador (`HWND` como inteiro): o sistema a usa para a
    /// proteção da saída (HDCP/OPM) que algumas licenças exigem.
    pub hwnd: Option<isize>,
    /// Volume inicial (0..1) e mudo.
    pub volume: Option<f64>,
    pub muted: bool,
}

/// Superfície do swap chain do vídeo: um `HANDLE` nosso (fechado no Drop
/// do último clone). Só o DirectComposition a abre; o processo nunca
/// lê os pixels.
#[derive(Clone, Debug)]
pub struct SurfaceHandle(Arc<OwnedHandle>);

#[derive(Debug)]
struct OwnedHandle(isize);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: handle nosso (devolvido pelo motor), fechado uma vez.
        unsafe {
            let _ = CloseHandle(HANDLE(self.0 as *mut _));
        }
    }
}

impl SurfaceHandle {
    /// O valor cru do `HANDLE` (válido enquanto este objeto viver).
    pub fn raw(&self) -> isize {
        self.0 .0
    }

    /// Assume a posse de um handle (fechado no Drop do último clone).
    fn adopt(h: HANDLE) -> SurfaceHandle {
        SurfaceHandle(Arc::new(OwnedHandle(h.0 as isize)))
    }

    /// Os dois handles apontam o mesmo swap chain.
    fn same_object(&self, other: &SurfaceHandle) -> bool {
        // SAFETY: os dois handles são nossos e estão abertos.
        unsafe {
            CompareObjectHandles(HANDLE(self.raw() as *mut _), HANDLE(other.raw() as *mut _))
                .as_bool()
        }
    }

    /// Identidade (para saber se a superfície mudou).
    pub fn same(&self, other: &SurfaceHandle) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Eventos do player (na thread do player). Os nomes seguem os eventos do
/// `HTMLMediaElement`, do `MediaSource` e do `SourceBuffer`.
#[derive(Clone, Debug)]
pub enum PlayerEvent {
    /// `sourceopen`: já dá para criar `SourceBuffer`s.
    SourceOpen,
    SourceEnded,
    SourceClose,
    UpdateStart(BufferId),
    Update(BufferId),
    UpdateEnd(BufferId),
    /// Erro ao anexar (o `HRESULT` do sistema); `updateend` vem em seguida.
    BufferError(BufferId, u32),
    BufferAbort(BufferId),
    /// Evento do elemento de mídia (`"play"`, `"playing"`, `"timeupdate"`,
    /// `"waiting"`, `"seeked"`, `"ended"`, `"loadedmetadata"`...).
    Media(&'static str),
    /// `error` do elemento: código do `MediaError` (1..4) e o `HRESULT`.
    Error {
        code: u16,
        hresult: u32,
    },
    /// `encrypted`: dado de inicialização achado no conteúdo.
    Encrypted {
        init_data_type: String,
        init_data: Vec<u8>,
    },
    /// `waitingforkey`.
    WaitingForKey,
    /// Tamanho natural do vídeo mudou (`resize`).
    VideoSize {
        width: u32,
        height: u32,
    },
    /// Nova superfície do swap chain para a sobreposição.
    Surface(SurfaceHandle),
}

/// Retrato do estado, atualizado na thread do player.
#[derive(Clone, Debug, Default)]
pub struct PlayerState {
    pub source_open: bool,
    pub current_time: f64,
    pub duration: f64,
    pub paused: bool,
    pub ended: bool,
    pub seeking: bool,
    /// `HTMLMediaElement.readyState` (0..4).
    pub ready_state: u16,
    pub playback_rate: f64,
    pub volume: f64,
    pub muted: bool,
    pub video_size: (u32, u32),
    /// Tamanho em que o motor está apresentando (o pedido em
    /// [`PlayerControl::set_output_size`], ou o natural).
    pub output_size: (u32, u32),
    /// `buffered` de cada `SourceBuffer` e `updating`.
    pub buffers: Vec<BufferState>,
    /// `buffered` do elemento.
    pub buffered: Vec<(f64, f64)>,
    /// Código do `MediaError` e `HRESULT`, se houve erro.
    pub error: Option<(u16, u32)>,
    /// O motor diz que o conteúdo é protegido.
    pub protected: bool,
    pub surface: Option<SurfaceHandle>,
    /// Quadros apresentados e descartados (estatísticas do motor).
    pub frames_rendered: u64,
    pub frames_dropped: u64,
}

#[derive(Clone, Debug, Default)]
pub struct BufferState {
    pub id: Option<BufferId>,
    pub updating: bool,
    pub buffered: Vec<(f64, f64)>,
}

enum Cmd {
    AddBuffer(String, Sender<Result<BufferId, String>>),
    RemoveBuffer(BufferId),
    Append(BufferId, Vec<u8>),
    Remove(BufferId, f64, f64),
    Abort(BufferId),
    TimestampOffset(BufferId, f64),
    AppendWindow(BufferId, f64, f64),
    EndOfStream(Option<MseError>),
    Duration(f64),
    Play,
    Pause,
    Seek(f64),
    Volume(f64),
    Muted(bool),
    Rate(f64),
    OutputSize(u32, u32),
    MediaKeys(Option<Agile<IMFMediaKeys>>),
    IsTypeSupported(String, Sender<bool>),
    Shutdown,
    // Chamadas dos objetos COM do sistema (threads do Media Foundation).
    Engine(u32, usize, u32),
    Mse(&'static str),
    Buffer(BufferId, BufferNote),
    Encrypted(String, Vec<u8>),
    WaitingForKey,
}

#[derive(Clone, Copy)]
enum BufferNote {
    Start,
    Abort,
    Error(HRESULT),
    Update,
    End,
}

// ------------------------------------------------- objetos COM de retorno

#[implement(IMFMediaEngineNotify)]
struct EngineNotify {
    tx: Mutex<Sender<Cmd>>,
}

impl IMFMediaEngineNotify_Impl for EngineNotify_Impl {
    fn EventNotify(&self, event: u32, param1: usize, param2: u32) -> windows::core::Result<()> {
        if let Ok(tx) = self.tx.lock() {
            let _ = tx.send(Cmd::Engine(event, param1, param2));
        }
        Ok(())
    }
}

#[implement(IMFMediaEngineEMENotify)]
struct EmeNotify {
    tx: Mutex<Sender<Cmd>>,
}

impl IMFMediaEngineEMENotify_Impl for EmeNotify_Impl {
    fn Encrypted(&self, pbinitdata: *const u8, cb: u32, bstrinitdatatype: &BSTR) {
        let data = if pbinitdata.is_null() || cb == 0 {
            Vec::new()
        } else {
            // SAFETY: o sistema garante `cb` bytes durante a chamada.
            unsafe { std::slice::from_raw_parts(pbinitdata, cb as usize) }.to_vec()
        };
        if let Ok(tx) = self.tx.lock() {
            let _ = tx.send(Cmd::Encrypted(bstrinitdatatype.to_string(), data));
        }
    }

    fn WaitingForKey(&self) {
        if let Ok(tx) = self.tx.lock() {
            let _ = tx.send(Cmd::WaitingForKey);
        }
    }
}

#[implement(IMFMediaSourceExtensionNotify)]
struct MseNotify {
    tx: Mutex<Option<Sender<Cmd>>>,
}

impl MseNotify_Impl {
    fn note(&self, what: &'static str) {
        if let Ok(tx) = self.tx.lock() {
            if let Some(tx) = tx.as_ref() {
                let _ = tx.send(Cmd::Mse(what));
            }
        }
    }
}

impl IMFMediaSourceExtensionNotify_Impl for MseNotify_Impl {
    fn OnSourceOpen(&self) {
        self.note("open");
    }
    fn OnSourceEnded(&self) {
        self.note("ended");
    }
    fn OnSourceClose(&self) {
        self.note("close");
    }
}

#[implement(IMFSourceBufferNotify)]
struct BufferNotify {
    id: BufferId,
    tx: Mutex<Sender<Cmd>>,
}

impl BufferNotify_Impl {
    fn note(&self, n: BufferNote) {
        if let Ok(tx) = self.tx.lock() {
            let _ = tx.send(Cmd::Buffer(self.id, n));
        }
    }
}

impl IMFSourceBufferNotify_Impl for BufferNotify_Impl {
    fn OnUpdateStart(&self) {
        self.note(BufferNote::Start);
    }
    fn OnAbort(&self) {
        self.note(BufferNote::Abort);
    }
    fn OnError(&self, hr: HRESULT) {
        self.note(BufferNote::Error(hr));
    }
    fn OnUpdate(&self) {
        self.note(BufferNote::Update);
    }
    fn OnUpdateEnd(&self) {
        self.note(BufferNote::End);
    }
}

/// Entrega ao motor a fonte MSE quando ele pede a URL interna.
#[implement(IMFMediaEngineExtension)]
struct MseExtension {
    source: Mutex<Option<Agile<IUnknown>>>,
}

impl IMFMediaEngineExtension_Impl for MseExtension_Impl {
    fn CanPlayType(
        &self,
        _audioonly: BOOL,
        _mimetype: &BSTR,
    ) -> windows::core::Result<MF_MEDIA_ENGINE_CANPLAY> {
        // Quem decide o tipo é o MSE (`IsTypeSupported`).
        Ok(MF_MEDIA_ENGINE_CANPLAY_NOT_SUPPORTED)
    }

    fn BeginCreateObject(
        &self,
        bstrurl: &BSTR,
        _pbytestream: Ref<IMFByteStream>,
        r#type: MF_OBJECT_TYPE,
        ppiunknowncancelcookie: windows::core::OutRef<IUnknown>,
        pcallback: Ref<IMFAsyncCallback>,
        punkstate: Ref<IUnknown>,
    ) -> windows::core::Result<()> {
        let _ = ppiunknowncancelcookie.write(None);
        if r#type != MF_OBJECT_MEDIASOURCE || *bstrurl != MSE_URL {
            return Err(MF_E_UNSUPPORTED_SCHEME.into());
        }
        let source = self
            .source
            .lock()
            .ok()
            .and_then(|s| s.as_ref().map(|a| a.0.clone()))
            .ok_or(windows::core::Error::from(MF_E_UNEXPECTED))?;
        // SAFETY: resultado assíncrono novo com o objeto e o callback que o
        // motor passou; MFInvokeCallback o entrega na fila do sistema.
        unsafe {
            let result = MFCreateAsyncResult(&source, pcallback.as_ref(), punkstate.as_ref())?;
            result.SetStatus(windows::Win32::Foundation::S_OK)?;
            MFInvokeCallback(&result)
        }
    }

    fn CancelObjectCreation(
        &self,
        _piunknowncancelcookie: Ref<IUnknown>,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn EndCreateObject(&self, presult: Ref<IMFAsyncResult>) -> windows::core::Result<IUnknown> {
        let result = presult.ok()?;
        // SAFETY: consultas sobre o resultado vivo que nós mesmos criamos.
        unsafe {
            result.GetStatus()?;
            result.GetObject()
        }
    }
}

// ------------------------------------------------------------- o controle

/// Controle do player: barato de clonar; todos os métodos só mandam
/// mensagens (não bloqueiam), exceto [`PlayerControl::add_source_buffer`]
/// e [`PlayerControl::is_type_supported`], que esperam a resposta da
/// thread do player (curta: nenhum trabalho pesado roda lá).
#[derive(Clone)]
pub struct PlayerControl {
    tx: Sender<Cmd>,
    state: Arc<Mutex<PlayerState>>,
}

impl PlayerControl {
    fn send(&self, c: Cmd) {
        let _ = self.tx.send(c);
    }

    /// Retrato do estado (sem esperar a thread do player).
    pub fn state(&self) -> PlayerState {
        self.state.lock().map(|s| s.clone()).unwrap_or_default()
    }

    /// `MediaSource.addSourceBuffer(type)`. Erro: tipo não suportado ou
    /// fonte fechada (o MSE lança `NotSupportedError`/`InvalidStateError`).
    pub fn add_source_buffer(&self, mime: &str) -> Result<BufferId, String> {
        let (tx, rx) = channel();
        self.send(Cmd::AddBuffer(mime.to_string(), tx));
        rx.recv().map_err(|_| "o player terminou".to_string())?
    }

    pub fn remove_source_buffer(&self, id: BufferId) {
        self.send(Cmd::RemoveBuffer(id));
    }

    /// `MediaSource.isTypeSupported(type)` do MSE do sistema.
    pub fn is_type_supported(&self, mime: &str) -> bool {
        let (tx, rx) = channel();
        self.send(Cmd::IsTypeSupported(mime.to_string(), tx));
        rx.recv().unwrap_or(false)
    }

    /// `SourceBuffer.appendBuffer(data)`: entra na fila do buffer (as
    /// operações de um buffer rodam em ordem, uma de cada vez); cada uma
    /// gera `UpdateStart`, `Update` (ou `BufferError`) e `UpdateEnd`.
    pub fn append(&self, id: BufferId, data: Vec<u8>) {
        self.send(Cmd::Append(id, data));
    }

    /// `SourceBuffer.remove(start, end)`.
    pub fn remove(&self, id: BufferId, start: f64, end: f64) {
        self.send(Cmd::Remove(id, start, end));
    }

    /// `SourceBuffer.abort()`: descarta a fila e o que estiver em curso.
    pub fn abort(&self, id: BufferId) {
        self.send(Cmd::Abort(id));
    }

    pub fn set_timestamp_offset(&self, id: BufferId, offset: f64) {
        self.send(Cmd::TimestampOffset(id, offset));
    }

    pub fn set_append_window(&self, id: BufferId, start: f64, end: f64) {
        self.send(Cmd::AppendWindow(id, start, end));
    }

    /// `MediaSource.endOfStream(error)`.
    pub fn end_of_stream(&self, error: Option<MseError>) {
        self.send(Cmd::EndOfStream(error));
    }

    /// `MediaSource.duration = d`.
    pub fn set_duration(&self, d: f64) {
        self.send(Cmd::Duration(d));
    }

    pub fn play(&self) {
        self.send(Cmd::Play);
    }

    pub fn pause(&self) {
        self.send(Cmd::Pause);
    }

    pub fn seek(&self, t: f64) {
        self.send(Cmd::Seek(t));
    }

    pub fn set_volume(&self, v: f64) {
        self.send(Cmd::Volume(v.clamp(0.0, 1.0)));
    }

    pub fn set_muted(&self, m: bool) {
        self.send(Cmd::Muted(m));
    }

    pub fn set_playback_rate(&self, r: f64) {
        self.send(Cmd::Rate(r));
    }

    /// Tamanho, em pixels físicos, do retângulo do `<video>` na tela: o
    /// motor redimensiona o swap chain e encaixa o vídeo nele com faixas
    /// pretas (como `object-fit: contain`). Chamado pela sobreposição
    /// quando o retângulo muda de tamanho.
    pub fn set_output_size(&self, width: u32, height: u32) {
        self.send(Cmd::OutputSize(width.max(1), height.max(1)));
    }

    /// `HTMLMediaElement.setMediaKeys(keys)`; `None` desliga.
    pub fn set_media_keys(&self, cdm: Option<&Cdm>) {
        let keys = cdm.and_then(|c| c.media_keys()).map(Agile);
        self.send(Cmd::MediaKeys(keys));
    }
}

/// O player (dono da thread). Encerra o motor no Drop.
pub struct ProtectedPlayer {
    control: PlayerControl,
    thread: Option<JoinHandle<()>>,
}

impl std::ops::Deref for ProtectedPlayer {
    type Target = PlayerControl;
    fn deref(&self) -> &PlayerControl {
        &self.control
    }
}

impl Drop for ProtectedPlayer {
    fn drop(&mut self) {
        self.control.send(Cmd::Shutdown);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl ProtectedPlayer {
    /// Cria o motor e abre a fonte MSE (o `sourceopen` chega como evento).
    /// Espera só a criação do motor (poucos ms).
    pub fn new(
        config: PlayerConfig,
        sink: impl FnMut(PlayerEvent) + Send + 'static,
    ) -> Result<ProtectedPlayer, String> {
        let (tx, rx) = channel();
        let state = Arc::new(Mutex::new(PlayerState {
            paused: true,
            playback_rate: 1.0,
            volume: config.volume.unwrap_or(1.0),
            muted: config.muted,
            ..PlayerState::default()
        }));
        let (ready_tx, ready_rx) = channel();
        let worker_tx = tx.clone();
        let worker_state = state.clone();
        let thread = std::thread::Builder::new()
            .name("rush-mfplayer".into())
            .spawn(move || {
                ensure_com();
                match Engine::create(&config, worker_tx) {
                    Ok(engine) => {
                        let _ = ready_tx.send(Ok(()));
                        Worker {
                            engine,
                            state: worker_state,
                            sink: Box::new(sink),
                            buffers: Vec::new(),
                            next_buffer: 1,
                            requested_size: None,
                            surface: None,
                            last_tick: Instant::now(),
                        }
                        .run(rx);
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                    }
                }
            })
            .map_err(|e| format!("thread do player: {e}"))?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(ProtectedPlayer {
                control: PlayerControl { tx, state },
                thread: Some(thread),
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                let _ = thread.join();
                Err("a thread do player caiu".to_string())
            }
        }
    }

    /// Um clone do controle (para a sobreposição ou outra thread).
    pub fn control(&self) -> PlayerControl {
        self.control.clone()
    }
}

/// `MediaSource.isTypeSupported(type)` sem player (cria um MSE de
/// consulta).
pub fn mse_type_supported(mime: &str) -> bool {
    ensure_com();
    let Ok(factory) = class_factory() else {
        return false;
    };
    let Ok(fx) = factory.cast::<IMFMediaEngineClassFactoryEx>() else {
        return false;
    };
    let notify: IMFMediaSourceExtensionNotify = MseNotify {
        tx: Mutex::new(None),
    }
    .into();
    let Ok(mse) = create_mse(&fx, &notify) else {
        return false;
    };
    // SAFETY: consulta sobre um objeto vivo.
    let ok = unsafe { mse.IsTypeSupported(&BSTR::from(mime)) }.as_bool();
    // SAFETY: encerra a fonte de consulta.
    if let Ok(src) = mse.cast::<IMFMediaSource>() {
        let _ = unsafe { src.Shutdown() };
    }
    ok
}

fn class_factory() -> Result<IMFMediaEngineClassFactory, String> {
    mf_startup()?;
    // SAFETY: CLSID constante, sem agregação.
    unsafe { CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER) }
        .map_err(|e| hr("CoCreateInstance(MFMediaEngineClassFactory)", e))
}

fn create_mse(
    fx: &IMFMediaEngineClassFactoryEx,
    notify: &IMFMediaSourceExtensionNotify,
) -> Result<IMFMediaSourceExtension, String> {
    let mut attrs = None;
    // SAFETY: saída local.
    unsafe { MFCreateAttributes(&mut attrs, 1) }.map_err(|e| hr("MFCreateAttributes", e))?;
    let attrs = attrs.ok_or("MFCreateAttributes")?;
    // SAFETY: o atributo guarda a sua referência do notificador.
    unsafe {
        attrs
            .SetUnknown(&MF_MSE_CALLBACK, notify)
            .map_err(|e| hr("MF_MSE_CALLBACK", e))?;
        fx.CreateMediaSourceExtension(0, &attrs)
            .map_err(|e| hr("CreateMediaSourceExtension", e))
    }
}

/// Os objetos do motor de um player.
struct Engine {
    engine: IMFMediaEngine,
    ex: IMFMediaEngineEx,
    mse: IMFMediaSourceExtension,
    _extension: IMFMediaEngineExtension,
    _device: windows::Win32::Graphics::Direct3D11::ID3D11Device,
    tx: Sender<Cmd>,
}

impl Engine {
    fn create(config: &PlayerConfig, tx: Sender<Cmd>) -> Result<Engine, String> {
        let factory = class_factory()?;
        let fx: IMFMediaEngineClassFactoryEx = factory
            .cast()
            .map_err(|e| hr("IMFMediaEngineClassFactoryEx", e))?;
        let device = crate::d3d::create_device()?;
        let manager = crate::d3d::device_manager(&device)?;
        let notify: IMFMediaEngineNotify = EngineNotify {
            tx: Mutex::new(tx.clone()),
        }
        .into();
        let eme: IMFMediaEngineEMENotify = EmeNotify {
            tx: Mutex::new(tx.clone()),
        }
        .into();
        let mse_notify: IMFMediaSourceExtensionNotify = MseNotify {
            tx: Mutex::new(Some(tx.clone())),
        }
        .into();
        let mse = create_mse(&fx, &mse_notify)?;
        let source: IUnknown = mse.cast().map_err(|e| hr("MSE como IUnknown", e))?;
        let extension: IMFMediaEngineExtension = MseExtension {
            source: Mutex::new(Some(Agile(source))),
        }
        .into();

        let mut attrs = None;
        // SAFETY: saída local.
        unsafe { MFCreateAttributes(&mut attrs, 8) }.map_err(|e| hr("MFCreateAttributes", e))?;
        let attrs = attrs.ok_or("MFCreateAttributes")?;
        // SAFETY: os atributos guardam as suas referências.
        unsafe {
            attrs
                .SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &notify)
                .and_then(|_| attrs.SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, &manager))
                .and_then(|_| {
                    attrs.SetUINT32(
                        &MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT,
                        DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32,
                    )
                })
                .and_then(|_| attrs.SetUnknown(&MF_MEDIA_ENGINE_EME_CALLBACK, &eme))
                .and_then(|_| attrs.SetUnknown(&MF_MEDIA_ENGINE_EXTENSION, &extension))
                .and_then(|_| {
                    attrs.SetUINT32(
                        &MF_MEDIA_ENGINE_CONTENT_PROTECTION_FLAGS,
                        MF_MEDIA_ENGINE_ENABLE_PROTECTED_CONTENT.0 as u32,
                    )
                })
                .map_err(|e| hr("atributos do Media Engine", e))?;
            if let Some(hwnd) = config.hwnd {
                let _ = attrs.SetUINT64(&MF_MEDIA_ENGINE_OPM_HWND, hwnd as u64);
            }
        }
        // SAFETY: criação com atributos válidos.
        let engine = unsafe { factory.CreateInstance(0, &attrs) }
            .map_err(|e| hr("IMFMediaEngineClassFactory::CreateInstance", e))?;
        let ex: IMFMediaEngineEx = engine.cast().map_err(|e| hr("IMFMediaEngineEx", e))?;
        // SAFETY: chamadas de configuração sobre o motor vivo, antes da
        // fonte.
        unsafe {
            ex.EnableWindowlessSwapchainMode(true)
                .map_err(|e| hr("EnableWindowlessSwapchainMode", e))?;
            let _ = engine.SetVolume(config.volume.unwrap_or(1.0));
            let _ = engine.SetMuted(config.muted);
            engine
                .SetSource(&BSTR::from(MSE_URL))
                .map_err(|e| hr("SetSource", e))?;
            engine.Load().map_err(|e| hr("Load", e))?;
        }
        Ok(Engine {
            engine,
            ex,
            mse,
            _extension: extension,
            _device: device,
            tx,
        })
    }
}

enum Op {
    Append(Vec<u8>),
    Remove(f64, f64),
}

struct Buffer {
    id: BufferId,
    sb: IMFSourceBuffer,
    queue: VecDeque<Op>,
    updating: bool,
    /// Houve erro na operação em curso (o `Update` não sai).
    failed: bool,
}

struct Worker {
    engine: Engine,
    state: Arc<Mutex<PlayerState>>,
    sink: Box<dyn FnMut(PlayerEvent) + Send>,
    buffers: Vec<Buffer>,
    next_buffer: u32,
    requested_size: Option<(u32, u32)>,
    surface: Option<SurfaceHandle>,
    last_tick: Instant,
}

impl Worker {
    fn run(mut self, rx: Receiver<Cmd>) {
        loop {
            let cmd = match rx.recv_timeout(TICK) {
                Ok(c) => c,
                Err(RecvTimeoutError::Timeout) => {
                    self.tick();
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => break,
            };
            if matches!(cmd, Cmd::Shutdown) {
                break;
            }
            self.handle(cmd);
            if self.last_tick.elapsed() >= TICK {
                self.tick();
            }
        }
        self.shutdown();
    }

    fn emit(&mut self, e: PlayerEvent) {
        (self.sink)(e);
    }

    fn handle(&mut self, cmd: Cmd) {
        let e = &self.engine;
        match cmd {
            Cmd::Shutdown => {}
            Cmd::AddBuffer(mime, reply) => {
                let r = self.add_buffer(&mime);
                let _ = reply.send(r);
            }
            Cmd::RemoveBuffer(id) => {
                if let Some(i) = self.buffers.iter().position(|b| b.id == id) {
                    let b = self.buffers.remove(i);
                    // SAFETY: chamadas sobre objetos vivos.
                    unsafe {
                        let _ = b.sb.Abort();
                        let _ = e.mse.RemoveSourceBuffer(&b.sb);
                    }
                }
                self.refresh();
            }
            Cmd::Append(id, data) => self.enqueue(id, Op::Append(data)),
            Cmd::Remove(id, a, b) => self.enqueue(id, Op::Remove(a, b)),
            Cmd::Abort(id) => {
                if let Some(b) = self.buffers.iter_mut().find(|b| b.id == id) {
                    b.queue.clear();
                    // SAFETY: chamada sobre um buffer vivo.
                    let _ = unsafe { b.sb.Abort() };
                }
            }
            Cmd::TimestampOffset(id, t) => {
                if let Some(b) = self.buffers.iter().find(|b| b.id == id) {
                    // SAFETY: idem.
                    let _ = unsafe { b.sb.SetTimeStampOffset(t) };
                }
            }
            Cmd::AppendWindow(id, a, z) => {
                if let Some(b) = self.buffers.iter().find(|b| b.id == id) {
                    // SAFETY: idem.
                    unsafe {
                        let _ = b.sb.SetAppendWindowStart(a);
                        let _ = b.sb.SetAppendWindowEnd(z);
                    }
                }
            }
            Cmd::EndOfStream(err) => {
                let code = match err {
                    None => MF_MSE_ERROR_NOERROR,
                    Some(MseError::Network) => MF_MSE_ERROR_NETWORK,
                    Some(MseError::Decode) => MF_MSE_ERROR_DECODE,
                };
                // SAFETY: chamada sobre o MSE vivo.
                let _ = unsafe { e.mse.SetEndOfStream(code) };
                self.refresh();
            }
            Cmd::Duration(d) => {
                // SAFETY: idem.
                let _ = unsafe { e.mse.SetDuration(d) };
                self.refresh();
            }
            Cmd::Play => {
                // SAFETY: chamadas sobre o motor vivo.
                let _ = unsafe { e.engine.Play() };
            }
            Cmd::Pause => {
                // SAFETY: idem.
                let _ = unsafe { e.engine.Pause() };
            }
            Cmd::Seek(t) => {
                // SAFETY: idem.
                let _ = unsafe { e.engine.SetCurrentTime(t) };
            }
            Cmd::Volume(v) => {
                // SAFETY: idem.
                let _ = unsafe { e.engine.SetVolume(v) };
            }
            Cmd::Muted(m) => {
                // SAFETY: idem.
                let _ = unsafe { e.engine.SetMuted(m) };
            }
            Cmd::Rate(r) => {
                // SAFETY: idem.
                let _ = unsafe { e.engine.SetPlaybackRate(r) };
            }
            Cmd::OutputSize(w, h) => {
                self.requested_size = Some((w, h));
                self.apply_output_size();
            }
            Cmd::MediaKeys(keys) => {
                if let Ok(eme) = e.engine.cast::<IMFMediaEngineEME>() {
                    let keys = keys.map(|k| k.0);
                    // SAFETY: o motor guarda a sua referência das chaves.
                    if let Err(err) = unsafe { eme.SetMediaKeys(keys.as_ref()) } {
                        self.emit(PlayerEvent::Error {
                            code: 4,
                            hresult: err.code().0 as u32,
                        });
                    }
                }
            }
            Cmd::IsTypeSupported(mime, reply) => {
                // SAFETY: consulta sobre o MSE vivo.
                let ok = unsafe { e.mse.IsTypeSupported(&BSTR::from(mime.as_str())) }.as_bool();
                let _ = reply.send(ok);
            }
            Cmd::Engine(ev, p1, p2) => self.on_engine(ev, p1, p2),
            Cmd::Mse(what) => {
                let ev = match what {
                    "open" => {
                        if let Ok(mut s) = self.state.lock() {
                            s.source_open = true;
                        }
                        PlayerEvent::SourceOpen
                    }
                    "ended" => PlayerEvent::SourceEnded,
                    _ => {
                        if let Ok(mut s) = self.state.lock() {
                            s.source_open = false;
                        }
                        PlayerEvent::SourceClose
                    }
                };
                self.emit(ev);
            }
            Cmd::Buffer(id, note) => self.on_buffer(id, note),
            Cmd::Encrypted(init_data_type, init_data) => self.emit(PlayerEvent::Encrypted {
                init_data_type,
                init_data,
            }),
            Cmd::WaitingForKey => self.emit(PlayerEvent::WaitingForKey),
        }
    }

    fn add_buffer(&mut self, mime: &str) -> Result<BufferId, String> {
        let id = BufferId(self.next_buffer);
        self.next_buffer += 1;
        let mime_b = BSTR::from(mime);
        // SAFETY: consulta sobre o MSE vivo.
        if !unsafe { self.engine.mse.IsTypeSupported(&mime_b) }.as_bool() {
            return Err(format!("NotSupportedError: tipo não suportado: {mime}"));
        }
        let notify: IMFSourceBufferNotify = BufferNotify {
            id,
            tx: Mutex::new(self.engine.tx.clone()),
        }
        .into();
        // SAFETY: o buffer guarda a sua referência do notificador.
        let sb = unsafe { self.engine.mse.AddSourceBuffer(&mime_b, &notify) }.map_err(|e| {
            format!(
                "InvalidStateError: AddSourceBuffer: 0x{:08X}",
                e.code().0 as u32
            )
        })?;
        self.buffers.push(Buffer {
            id,
            sb,
            queue: VecDeque::new(),
            updating: false,
            failed: false,
        });
        self.refresh();
        Ok(id)
    }

    fn enqueue(&mut self, id: BufferId, op: Op) {
        let Some(b) = self.buffers.iter_mut().find(|b| b.id == id) else {
            self.emit(PlayerEvent::BufferError(id, MF_E_INVALIDREQUEST.0 as u32));
            self.emit(PlayerEvent::UpdateEnd(id));
            return;
        };
        b.queue.push_back(op);
        self.pump(id);
    }

    /// Começa a próxima operação da fila do buffer, se ele estiver livre.
    fn pump(&mut self, id: BufferId) {
        loop {
            let Some(b) = self.buffers.iter_mut().find(|b| b.id == id) else {
                return;
            };
            if b.updating {
                return;
            }
            let Some(op) = b.queue.pop_front() else {
                return;
            };
            b.updating = true;
            b.failed = false;
            // SAFETY: chamadas sobre um buffer vivo; o sistema copia os
            // bytes antes de voltar.
            let r = unsafe {
                match &op {
                    Op::Append(data) => b.sb.Append(data),
                    Op::Remove(a, z) => b.sb.Remove(*a, *z),
                }
            };
            if let Err(e) = r {
                // Falhou antes de começar: o sistema não vai chamar os
                // notificadores. Erro e fim, como o MSE manda.
                b.updating = false;
                let code = e.code().0 as u32;
                self.emit(PlayerEvent::BufferError(id, code));
                self.emit(PlayerEvent::UpdateEnd(id));
                continue;
            }
            self.set_updating(id, true);
            return;
        }
    }

    fn on_buffer(&mut self, id: BufferId, note: BufferNote) {
        match note {
            BufferNote::Start => self.emit(PlayerEvent::UpdateStart(id)),
            BufferNote::Abort => self.emit(PlayerEvent::BufferAbort(id)),
            BufferNote::Error(h) => {
                if let Some(b) = self.buffers.iter_mut().find(|b| b.id == id) {
                    b.failed = true;
                }
                self.emit(PlayerEvent::BufferError(id, h.0 as u32));
            }
            BufferNote::Update => self.emit(PlayerEvent::Update(id)),
            BufferNote::End => {
                if let Some(b) = self.buffers.iter_mut().find(|b| b.id == id) {
                    b.updating = false;
                }
                self.set_updating(id, false);
                self.refresh();
                self.emit(PlayerEvent::UpdateEnd(id));
                self.pump(id);
            }
        }
    }

    fn set_updating(&mut self, id: BufferId, on: bool) {
        if let Ok(mut s) = self.state.lock() {
            if let Some(b) = s.buffers.iter_mut().find(|b| b.id == Some(id)) {
                b.updating = on;
            }
        }
    }

    fn on_engine(&mut self, ev: u32, p1: usize, p2: u32) {
        let ev = MF_MEDIA_ENGINE_EVENT(ev as i32);
        let name = match ev {
            MF_MEDIA_ENGINE_EVENT_LOADSTART => Some("loadstart"),
            MF_MEDIA_ENGINE_EVENT_PROGRESS => Some("progress"),
            MF_MEDIA_ENGINE_EVENT_SUSPEND => Some("suspend"),
            MF_MEDIA_ENGINE_EVENT_ABORT => Some("abort"),
            MF_MEDIA_ENGINE_EVENT_EMPTIED => Some("emptied"),
            MF_MEDIA_ENGINE_EVENT_STALLED => Some("stalled"),
            MF_MEDIA_ENGINE_EVENT_PLAY => Some("play"),
            MF_MEDIA_ENGINE_EVENT_PAUSE => Some("pause"),
            MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA => Some("loadedmetadata"),
            MF_MEDIA_ENGINE_EVENT_LOADEDDATA => Some("loadeddata"),
            MF_MEDIA_ENGINE_EVENT_WAITING => Some("waiting"),
            MF_MEDIA_ENGINE_EVENT_PLAYING => Some("playing"),
            MF_MEDIA_ENGINE_EVENT_CANPLAY => Some("canplay"),
            MF_MEDIA_ENGINE_EVENT_CANPLAYTHROUGH => Some("canplaythrough"),
            MF_MEDIA_ENGINE_EVENT_SEEKING => Some("seeking"),
            MF_MEDIA_ENGINE_EVENT_SEEKED => Some("seeked"),
            MF_MEDIA_ENGINE_EVENT_TIMEUPDATE => Some("timeupdate"),
            MF_MEDIA_ENGINE_EVENT_ENDED => Some("ended"),
            MF_MEDIA_ENGINE_EVENT_RATECHANGE => Some("ratechange"),
            MF_MEDIA_ENGINE_EVENT_DURATIONCHANGE => Some("durationchange"),
            MF_MEDIA_ENGINE_EVENT_VOLUMECHANGE => Some("volumechange"),
            _ => None,
        };
        match ev {
            MF_MEDIA_ENGINE_EVENT_ERROR => {
                let code = p1 as u16;
                if let Ok(mut s) = self.state.lock() {
                    s.error = Some((code, p2));
                }
                self.emit(PlayerEvent::Error { code, hresult: p2 });
            }
            MF_MEDIA_ENGINE_EVENT_FORMATCHANGE
            | MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA
            | MF_MEDIA_ENGINE_EVENT_FIRSTFRAMEREADY => self.on_format(),
            _ => {}
        }
        self.refresh();
        if let Some(n) = name {
            self.emit(PlayerEvent::Media(n));
        }
    }

    /// Tamanho natural, tamanho de saída e a superfície do swap chain.
    fn on_format(&mut self) {
        let (mut w, mut h) = (0u32, 0u32);
        // SAFETY: consultas sobre o motor vivo, com saídas locais.
        let has_video = unsafe {
            self.engine.engine.HasVideo().as_bool()
                && self
                    .engine
                    .engine
                    .GetNativeVideoSize(Some(&mut w), Some(&mut h))
                    .is_ok()
        };
        if !has_video || w == 0 || h == 0 {
            return;
        }
        let changed = self
            .state
            .lock()
            .map(|s| s.video_size != (w, h))
            .unwrap_or(false);
        if changed {
            if let Ok(mut s) = self.state.lock() {
                s.video_size = (w, h);
            }
            self.emit(PlayerEvent::VideoSize {
                width: w,
                height: h,
            });
            self.emit(PlayerEvent::Media("resize"));
        }
        self.apply_output_size();
        self.update_surface();
    }

    fn apply_output_size(&mut self) {
        let natural = self.state.lock().map(|s| s.video_size).unwrap_or_default();
        let (w, h) = self.requested_size.unwrap_or(natural);
        if w == 0 || h == 0 {
            return;
        }
        let dst = RECT {
            left: 0,
            top: 0,
            right: w as i32,
            bottom: h as i32,
        };
        let black = MFARGB {
            rgbBlue: 0,
            rgbGreen: 0,
            rgbRed: 0,
            rgbAlpha: 255,
        };
        // SAFETY: retângulos locais válidos durante a chamada.
        if unsafe {
            self.engine
                .ex
                .UpdateVideoStream(None, Some(&dst), Some(&black))
        }
        .is_ok()
        {
            if let Ok(mut s) = self.state.lock() {
                s.output_size = (w, h);
            }
        }
        self.update_surface();
    }

    fn update_surface(&mut self) {
        // SAFETY: consulta sobre o motor vivo. Cada chamada devolve um
        // handle novo (do mesmo objeto enquanto o swap chain não muda) que
        // passa a ser nosso: ou vira a superfície atual, ou é fechado.
        let Ok(h) = (unsafe { self.engine.ex.GetVideoSwapchainHandle() }) else {
            return;
        };
        if h.is_invalid() || h.0.is_null() {
            return;
        }
        let fresh = SurfaceHandle::adopt(h);
        if self
            .surface
            .as_ref()
            .is_some_and(|cur| cur.same_object(&fresh))
        {
            return;
        }
        self.surface = Some(fresh.clone());
        if let Ok(mut s) = self.state.lock() {
            s.surface = Some(fresh.clone());
        }
        self.emit(PlayerEvent::Surface(fresh));
    }

    fn tick(&mut self) {
        self.last_tick = Instant::now();
        self.refresh();
    }

    /// Atualiza o retrato a partir do motor.
    fn refresh(&mut self) {
        let e = &self.engine;
        // SAFETY: consultas sobre objetos vivos.
        let (t, d, paused, ended, seeking, rs, rate, vol, muted, protected) = unsafe {
            (
                e.engine.GetCurrentTime(),
                e.engine.GetDuration(),
                e.engine.IsPaused().as_bool(),
                e.engine.IsEnded().as_bool(),
                e.engine.IsSeeking().as_bool(),
                e.engine.GetReadyState(),
                e.engine.GetPlaybackRate(),
                e.engine.GetVolume(),
                e.engine.GetMuted().as_bool(),
                e.ex.IsProtected().map(|b| b.as_bool()).unwrap_or(false),
            )
        };
        // SAFETY: idem.
        let buffered = unsafe { e.engine.GetBuffered() }
            .map(|r| ranges(&r))
            .unwrap_or_default();
        let buffers: Vec<BufferState> = self
            .buffers
            .iter()
            .map(|b| BufferState {
                id: Some(b.id),
                updating: b.updating,
                // SAFETY: idem.
                buffered: unsafe { b.sb.GetBuffered() }
                    .map(|r| ranges(&r))
                    .unwrap_or_default(),
            })
            .collect();
        let (rendered, dropped) = stats(&e.ex);
        if let Ok(mut s) = self.state.lock() {
            s.current_time = t;
            s.duration = d;
            s.paused = paused;
            s.ended = ended;
            s.seeking = seeking;
            s.ready_state = rs;
            s.playback_rate = rate;
            s.volume = vol;
            s.muted = muted;
            s.protected = protected;
            s.buffered = buffered;
            s.buffers = buffers;
            s.frames_rendered = rendered;
            s.frames_dropped = dropped;
        }
    }

    fn shutdown(&mut self) {
        for b in self.buffers.drain(..) {
            // SAFETY: encerramento de objetos vivos.
            unsafe {
                let _ = b.sb.Abort();
            }
        }
        // SAFETY: encerra o motor (solta a fonte e o swap chain).
        unsafe {
            let _ = self.engine.engine.Shutdown();
        }
    }
}

fn ranges(r: &IMFMediaTimeRange) -> Vec<(f64, f64)> {
    // SAFETY: consultas sobre um objeto vivo.
    unsafe {
        (0..r.GetLength())
            .filter_map(|i| Some((r.GetStart(i).ok()?, r.GetEnd(i).ok()?)))
            .collect()
    }
}

/// Quadros apresentados e descartados (`MF_MEDIA_ENGINE_STATISTIC_*`).
fn stats(ex: &IMFMediaEngineEx) -> (u64, u64) {
    let read = |id: MF_MEDIA_ENGINE_STATISTIC| -> u64 {
        // SAFETY: consulta sobre o motor vivo; o PROPVARIANT é solto no Drop.
        unsafe { ex.GetStatistics(id) }
            .ok()
            .and_then(|v| {
                u64::try_from(&v)
                    .ok()
                    .or_else(|| u32::try_from(&v).ok().map(u64::from))
            })
            .unwrap_or(0)
    };
    (
        read(MF_MEDIA_ENGINE_STATISTIC_FRAMES_RENDERED),
        read(MF_MEDIA_ENGINE_STATISTIC_FRAMES_DROPPED),
    )
}
