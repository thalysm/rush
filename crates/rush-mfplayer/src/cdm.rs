//! CDM PlayReady do sistema (EME pelo Media Engine).
//!
//! O caminho é o do próprio Media Engine: `IMFMediaEngineClassFactory3::
//! CreateMediaKeySystemAccess` → `IMFMediaKeySystemAccess::CreateMediaKeys`
//! → `IMFMediaKeys2` → `IMFMediaKeySession2`. As chaves criadas aqui são as
//! que o player entrega ao motor (`IMFMediaEngineEME::SetMediaKeys`): é o
//! único jeito de o MSE nativo do Media Engine decifrar, porque a fonte MSE
//! é interna ao motor e pega a autoridade de confiança (ITA) dessas chaves.
//! O CDM "solto" do `IMFMediaEngineClassFactory4` (`IMFContentDecryptionModule`)
//! não se liga ao MSE nativo (não responde por `IMFMediaKeys`); ele serve à
//! sondagem ([`crate::probe`]), que o usa para separar SL3000 de SL2000.
//!
//! Tudo roda numa thread própria: os métodos de [`Cdm`] só mandam mensagens
//! e voltam na hora; os resultados (promessas do EME, mensagens de licença,
//! status das chaves) chegam pelo `sink` de [`CdmEvent`], chamado nessa
//! thread. Nada aqui toca em chaves ou conteúdo: o PlayReady guarda as
//! chaves no próprio processo protegido do sistema.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;

use windows::core::{implement, Interface, BSTR, HRESULT};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Variant::{VT_BSTR, VT_LPWSTR, VT_UNKNOWN, VT_VARIANT, VT_VECTOR};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;

use crate::com::*;

/// Sistema de chaves PlayReady recomendado (SL2000 ou SL3000, conforme a
/// robustez pedida).
pub const PLAYREADY: &str = "com.microsoft.playready.recommendation";
/// Variante que só aceita SL3000 (decifragem e decodificação no hardware).
pub const PLAYREADY_HARDWARE: &str = "com.microsoft.playready.recommendation.3000";

/// Se `key_system` é um PlayReady servido por este adaptador.
pub fn is_playready(key_system: &str) -> bool {
    key_system == PLAYREADY || key_system == PLAYREADY_HARDWARE
}

/// Nível de segurança do PlayReady.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Robustness {
    /// SL2000: caminho protegido por software (processo protegido do sistema).
    Software2000,
    /// SL3000: chaves e quadros só no hardware (TEE da GPU).
    Hardware3000,
}

impl Robustness {
    /// Texto do EME (`"2000"`/`"3000"`).
    pub fn as_str(self) -> &'static str {
        match self {
            Robustness::Software2000 => "2000",
            Robustness::Hardware3000 => "3000",
        }
    }

    pub fn parse(s: &str) -> Option<Robustness> {
        match s {
            "2000" => Some(Robustness::Software2000),
            "3000" => Some(Robustness::Hardware3000),
            _ => None,
        }
    }
}

/// `MediaKeysRequirement` do EME.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Requirement {
    Required,
    #[default]
    Optional,
    NotAllowed,
}

impl Requirement {
    fn mf(self) -> u32 {
        match self {
            Requirement::Required => MF_MEDIAKEYS_REQUIREMENT_REQUIRED.0 as u32,
            Requirement::Optional => MF_MEDIAKEYS_REQUIREMENT_OPTIONAL.0 as u32,
            Requirement::NotAllowed => MF_MEDIAKEYS_REQUIREMENT_NOT_ALLOWED.0 as u32,
        }
    }
}

/// `MediaKeySessionType` do EME.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SessionType {
    #[default]
    Temporary,
    PersistentLicense,
}

impl SessionType {
    fn mf(self) -> MF_MEDIAKEYSESSION_TYPE {
        match self {
            SessionType::Temporary => MF_MEDIAKEYSESSION_TYPE_TEMPORARY,
            SessionType::PersistentLicense => MF_MEDIAKEYSESSION_TYPE_PERSISTENT_LICENSE,
        }
    }
}

/// `MediaKeySystemMediaCapability`: tipo com codecs e robustez (`""`,
/// `"2000"`, `"3000"`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MediaCapability {
    pub content_type: String,
    pub robustness: String,
}

impl MediaCapability {
    pub fn new(content_type: &str, robustness: &str) -> Self {
        MediaCapability {
            content_type: content_type.to_string(),
            robustness: robustness.to_string(),
        }
    }
}

/// `MediaKeySystemConfiguration` do EME.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CdmConfig {
    /// `initDataTypes` (`"cenc"`, `"keyids"`...). Vazio: não restringe.
    pub init_data_types: Vec<String>,
    pub audio: Vec<MediaCapability>,
    pub video: Vec<MediaCapability>,
    pub distinctive_identifier: Requirement,
    pub persistent_state: Requirement,
    pub session_types: Vec<SessionType>,
}

impl Default for CdmConfig {
    fn default() -> Self {
        CdmConfig {
            init_data_types: vec!["cenc".to_string()],
            audio: Vec::new(),
            video: Vec::new(),
            distinctive_identifier: Requirement::Optional,
            persistent_state: Requirement::Optional,
            session_types: vec![SessionType::Temporary],
        }
    }
}

impl CdmConfig {
    /// Monta o `IPropertyStore` que o Media Foundation espera.
    fn to_props(&self) -> Result<Props, String> {
        let p = Props::new()?;
        if !self.init_data_types.is_empty() {
            let v: Vec<&str> = self.init_data_types.iter().map(String::as_str).collect();
            p.set_bstrs(&MF_EME_INITDATATYPES, &v)?;
        }
        p.set_u32(&MF_EME_DISTINCTIVEID, self.distinctive_identifier.mf())?;
        p.set_u32(&MF_EME_PERSISTEDSTATE, self.persistent_state.mf())?;
        let types: Vec<u32> = self.session_types.iter().map(|t| t.mf().0 as u32).collect();
        if !types.is_empty() {
            p.set_u32s(&MF_EME_SESSIONTYPES, &types)?;
        }
        for (key, caps) in [
            (&MF_EME_AUDIOCAPABILITIES, &self.audio),
            (&MF_EME_VIDEOCAPABILITIES, &self.video),
        ] {
            if caps.is_empty() {
                continue;
            }
            let stores = caps
                .iter()
                .map(|c| {
                    let s = Props::new()?;
                    s.set_str(&MF_EME_CONTENTTYPE, &c.content_type)?;
                    if !c.robustness.is_empty() {
                        s.set_str(&MF_EME_ROBUSTNESS, &c.robustness)?;
                    }
                    Ok(s)
                })
                .collect::<Result<Vec<_>, String>>()?;
            let refs: Vec<&Props> = stores.iter().collect();
            p.set_stores(key, &refs)?;
        }
        Ok(p)
    }

    /// Robustez mais alta pedida nas capacidades de vídeo (ou de áudio, sem
    /// vídeo). `None`: nenhuma pedida (o PlayReady usa SL2000).
    pub fn robustness(&self) -> Option<Robustness> {
        let caps = if self.video.is_empty() {
            &self.audio
        } else {
            &self.video
        };
        caps.iter()
            .filter_map(|c| Robustness::parse(&c.robustness))
            .max()
    }
}

/// Nome de `DOMException` de um erro do EME.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DomError {
    NotSupported,
    InvalidState,
    InvalidAccess,
    QuotaExceeded,
    Type,
    /// Erro do sistema sem nome do DOM (`system_code` traz o HRESULT).
    Unknown,
}

impl DomError {
    /// Nome do DOM (`"NotSupportedError"`...).
    pub fn name(self) -> &'static str {
        match self {
            DomError::NotSupported => "NotSupportedError",
            DomError::InvalidState => "InvalidStateError",
            DomError::InvalidAccess => "InvalidAccessError",
            DomError::QuotaExceeded => "QuotaExceededError",
            DomError::Type => "TypeError",
            DomError::Unknown => "Error",
        }
    }

    /// Os `HRESULT`s do EME do Media Foundation (`MF_*_ERR`, 0x8070xxxx)
    /// trazem o código legado do DOM nos 16 bits de baixo.
    fn from_hresult(code: HRESULT) -> DomError {
        let v = code.0 as u32;
        if v & 0xFFFF_0000 != 0x8070_0000 {
            return DomError::Unknown;
        }
        match v & 0xFFFF {
            9 => DomError::NotSupported,
            11 => DomError::InvalidState,
            15 => DomError::InvalidAccess,
            22 => DomError::QuotaExceeded,
            0x4005 => DomError::Type,
            _ => DomError::Unknown,
        }
    }
}

/// Erro de uma operação do CDM (rejeição de promessa do EME).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CdmError {
    pub kind: DomError,
    /// `systemCode` do EME (o `HRESULT` do sistema).
    pub system_code: u32,
    pub message: String,
}

impl CdmError {
    fn new(kind: DomError, message: impl Into<String>) -> Self {
        CdmError {
            kind,
            system_code: 0,
            message: message.into(),
        }
    }

    fn from_win(what: &str, e: &windows::core::Error, keys: Option<&IMFMediaKeys2>) -> Self {
        // O próprio CDM sabe traduzir o erro dele para o DOM.
        let dom = keys
            // SAFETY: consulta sem efeitos sobre um objeto vivo.
            .and_then(|k| unsafe { k.GetDOMException(e.code()) }.ok())
            .unwrap_or(e.code());
        CdmError {
            kind: DomError::from_hresult(dom),
            system_code: e.code().0 as u32,
            message: format!("{what}: 0x{:08X} {}", e.code().0 as u32, e.message()),
        }
    }
}

impl std::fmt::Display for CdmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.kind.name(), self.message)
    }
}

/// Resultado de [`request_access`]: o sistema de chaves e a configuração
/// que o sistema aceitou (com a robustez obtida).
#[derive(Clone, Debug)]
pub struct Access {
    pub key_system: String,
    /// A configuração aceita, lida de volta do sistema
    /// (`getConfiguration()` do EME).
    pub config: CdmConfig,
    /// Índice, em `configs`, da configuração aceita.
    pub index: usize,
    /// Robustez efetiva: a pedida e aceita, ou SL2000 se nenhuma foi pedida.
    pub robustness: Robustness,
}

fn class_factory() -> Result<IMFMediaEngineClassFactory, String> {
    mf_startup()?;
    // SAFETY: CLSID constante, sem agregação.
    unsafe { CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER) }
        .map_err(|e| hr("CoCreateInstance(MFMediaEngineClassFactory)", e))
}

/// Cria o acesso ao sistema de chaves (o objeto COM, para o worker).
fn create_access(
    key_system: &str,
    config: &CdmConfig,
) -> Result<IMFMediaKeySystemAccess, CdmError> {
    let factory = class_factory().map_err(|e| CdmError::new(DomError::NotSupported, e))?;
    let f3: IMFMediaEngineClassFactory3 = factory
        .cast()
        .map_err(|e| CdmError::from_win("IMFMediaEngineClassFactory3", &e, None))?;
    let props = config
        .to_props()
        .map_err(|e| CdmError::new(DomError::Type, e))?;
    // SAFETY: argumentos válidos; o array só é lido durante a chamada.
    unsafe { f3.CreateMediaKeySystemAccess(&BSTR::from(key_system), &[Some(props.store)]) }
        .map_err(|e| CdmError::from_win("CreateMediaKeySystemAccess", &e, None))
}

/// `navigator.requestMediaKeySystemAccess`: a primeira configuração de
/// `configs` que o sistema aceita. Bloqueia (dezenas de ms, mais na primeira
/// vez em que o PlayReady se individualiza): chame fora da thread da janela.
pub fn request_access(key_system: &str, configs: &[CdmConfig]) -> Result<Access, CdmError> {
    ensure_com();
    if !is_playready(key_system) {
        return Err(CdmError::new(
            DomError::NotSupported,
            format!("sistema de chaves não servido aqui: {key_system}"),
        ));
    }
    let mut last = CdmError::new(DomError::NotSupported, "nenhuma configuração aceita");
    for (index, config) in configs.iter().enumerate() {
        match create_access(key_system, config) {
            Ok(access) => {
                let accepted = read_back(&access, config);
                let robustness =
                    accepted
                        .robustness()
                        .unwrap_or(if key_system == PLAYREADY_HARDWARE {
                            Robustness::Hardware3000
                        } else {
                            Robustness::Software2000
                        });
                return Ok(Access {
                    key_system: key_system.to_string(),
                    config: accepted,
                    index,
                    robustness,
                });
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Lê a configuração aceita (`SupportedConfiguration`). O que não der para
/// ler fica como no pedido.
fn read_back(access: &IMFMediaKeySystemAccess, asked: &CdmConfig) -> CdmConfig {
    let mut out = asked.clone();
    // SAFETY: consulta sobre um objeto vivo.
    let Ok(store) = (unsafe { access.SupportedConfiguration() }) else {
        return out;
    };
    if let Some(v) = read_caps(&store, &MF_EME_VIDEOCAPABILITIES) {
        out.video = v;
    }
    if let Some(a) = read_caps(&store, &MF_EME_AUDIOCAPABILITIES) {
        out.audio = a;
    }
    out
}

fn read_caps(
    store: &IPropertyStore,
    key: &windows::Win32::Foundation::PROPERTYKEY,
) -> Option<Vec<MediaCapability>> {
    // SAFETY: GetValue devolve uma cópia nossa (solta pelo Drop).
    let v = unsafe { store.GetValue(key) }.ok()?;
    // SAFETY: leitura da união conforme o `vt` conferido.
    unsafe {
        let inner = &*v.Anonymous.Anonymous;
        if inner.vt != (VT_VECTOR | VT_VARIANT) {
            return None;
        }
        let ca = inner.Anonymous.capropvar;
        let mut out = Vec::new();
        for i in 0..ca.cElems as usize {
            let e = &*(*ca.pElems.add(i)).Anonymous.Anonymous;
            if e.vt != VT_UNKNOWN {
                continue;
            }
            let Some(unk) = &*e.Anonymous.punkVal else {
                continue;
            };
            let Ok(cap) = unk.cast::<IPropertyStore>() else {
                continue;
            };
            out.push(MediaCapability {
                content_type: read_string(&cap, &MF_EME_CONTENTTYPE),
                robustness: read_string(&cap, &MF_EME_ROBUSTNESS),
            });
        }
        Some(out)
    }
}

fn read_string(store: &IPropertyStore, key: &windows::Win32::Foundation::PROPERTYKEY) -> String {
    // SAFETY: cópia nossa; leitura da união conforme o `vt`.
    unsafe {
        let Ok(v) = store.GetValue(key) else {
            return String::new();
        };
        let inner = &*v.Anonymous.Anonymous;
        if inner.vt == VT_BSTR {
            inner.Anonymous.bstrVal.to_string()
        } else if inner.vt == VT_LPWSTR {
            inner.Anonymous.pwszVal.to_string().unwrap_or_default()
        } else {
            String::new()
        }
    }
}

/// Sessão de chaves (índice local; o `sessionId` do EME é o texto de
/// [`CdmEvent::Resolved::session_id`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SessionId(pub u32);

/// Promessa do EME a resolver: número escolhido por quem chama.
pub type PromiseId = u32;

/// `MediaKeyMessageType`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageType {
    LicenseRequest,
    LicenseRenewal,
    LicenseRelease,
    IndividualizationRequest,
}

impl MessageType {
    pub fn as_str(self) -> &'static str {
        match self {
            MessageType::LicenseRequest => "license-request",
            MessageType::LicenseRenewal => "license-renewal",
            MessageType::LicenseRelease => "license-release",
            MessageType::IndividualizationRequest => "individualization-request",
        }
    }

    fn from_mf(t: MF_MEDIAKEYSESSION_MESSAGETYPE) -> Self {
        match t {
            MF_MEDIAKEYSESSION_MESSAGETYPE_LICENSE_RENEWAL => MessageType::LicenseRenewal,
            MF_MEDIAKEYSESSION_MESSAGETYPE_LICENSE_RELEASE => MessageType::LicenseRelease,
            MF_MEDIAKEYSESSION_MESSAGETYPE_INDIVIDUALIZATION_REQUEST => {
                MessageType::IndividualizationRequest
            }
            _ => MessageType::LicenseRequest,
        }
    }
}

/// `MediaKeyStatus`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyStatus {
    Usable,
    Expired,
    Released,
    OutputRestricted,
    OutputDownscaled,
    StatusPending,
    InternalError,
}

impl KeyStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            KeyStatus::Usable => "usable",
            KeyStatus::Expired => "expired",
            KeyStatus::Released => "released",
            KeyStatus::OutputRestricted => "output-restricted",
            KeyStatus::OutputDownscaled => "output-downscaled",
            KeyStatus::StatusPending => "status-pending",
            KeyStatus::InternalError => "internal-error",
        }
    }

    fn from_mf(s: MF_MEDIAKEY_STATUS) -> Self {
        match s {
            MF_MEDIAKEY_STATUS_USABLE => KeyStatus::Usable,
            MF_MEDIAKEY_STATUS_EXPIRED => KeyStatus::Expired,
            MF_MEDIAKEY_STATUS_RELEASED => KeyStatus::Released,
            MF_MEDIAKEY_STATUS_OUTPUT_DOWNSCALED => KeyStatus::OutputDownscaled,
            // OUTPUT_NOT_ALLOWED é o nome antigo de output-restricted.
            MF_MEDIAKEY_STATUS_OUTPUT_NOT_ALLOWED | MF_MEDIAKEY_STATUS_OUTPUT_RESTRICTED => {
                KeyStatus::OutputRestricted
            }
            MF_MEDIAKEY_STATUS_STATUS_PENDING => KeyStatus::StatusPending,
            _ => KeyStatus::InternalError,
        }
    }
}

/// Uma entrada de `MediaKeySession.keyStatuses`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyStatusEntry {
    /// KID de 16 bytes na ordem do `cenc`/EME (UUID big-endian, como no
    /// `default_KID` do MPD).
    pub key_id: Vec<u8>,
    pub status: KeyStatus,
}

/// Eventos do CDM, entregues na thread do CDM.
#[derive(Clone, Debug)]
pub enum CdmEvent {
    /// Promessa cumprida. `session_id`: o `sessionId` do EME (depois de
    /// `generateRequest`/`load`). `loaded`: o valor de `load()`.
    Resolved {
        promise: PromiseId,
        session_id: Option<String>,
        loaded: Option<bool>,
    },
    /// Promessa rejeitada.
    Rejected { promise: PromiseId, error: CdmError },
    /// Evento `message` da sessão: o corpo vai como está ao servidor de
    /// licenças (no PlayReady, o XML `PlayReadyKeyMessage` com o desafio e
    /// os cabeçalhos HTTP; ver [`playready_challenge`]).
    Message {
        session: SessionId,
        kind: MessageType,
        message: Vec<u8>,
        destination_url: String,
    },
    /// Evento `keystatuseschange` (com a expiração atual, ms desde 1970;
    /// `None` = sem expiração).
    KeyStatuses {
        session: SessionId,
        statuses: Vec<KeyStatusEntry>,
        expiration: Option<f64>,
    },
    /// Erro assíncrono do CDM numa sessão (sem promessa).
    SessionError { session: SessionId, error: CdmError },
    /// A sessão fechou (`closed` do EME).
    Closed { session: SessionId },
}

enum Cmd {
    CreateSession(SessionId, SessionType),
    GenerateRequest(SessionId, String, Vec<u8>, PromiseId),
    Load(SessionId, String, PromiseId),
    Update(SessionId, Vec<u8>, PromiseId),
    Close(SessionId, PromiseId),
    Remove(SessionId, PromiseId),
    SetServerCertificate(Vec<u8>, PromiseId),
    /// Chamadas dos objetos COM do CDM (outras threads).
    Notify(SessionId, Notify),
    /// O player pede as chaves para `SetMediaKeys`.
    Keys(Sender<Agile<IMFMediaKeys>>),
    Shutdown,
}

enum Notify {
    Message(MessageType, Vec<u8>, String),
    StatusChange,
    Error(u16, u32),
}

/// Recebe as chamadas da sessão no PlayReady (threads do Media Foundation)
/// e as passa ao worker.
#[implement(IMFMediaKeySessionNotify2)]
struct SessionNotify {
    session: SessionId,
    tx: Sender<Cmd>,
}

impl IMFMediaKeySessionNotify_Impl for SessionNotify_Impl {
    fn KeyMessage(&self, destinationurl: &BSTR, message: *const u8, cb: u32) {
        // SAFETY: o sistema garante `cb` bytes em `message` durante a chamada.
        let body = unsafe { copy_bytes(message, cb) };
        let _ = self.tx.send(Cmd::Notify(
            self.session,
            Notify::Message(
                MessageType::LicenseRequest,
                body,
                destinationurl.to_string(),
            ),
        ));
    }

    fn KeyAdded(&self) {
        let _ = self
            .tx
            .send(Cmd::Notify(self.session, Notify::StatusChange));
    }

    fn KeyError(&self, code: u16, systemcode: u32) {
        let _ = self
            .tx
            .send(Cmd::Notify(self.session, Notify::Error(code, systemcode)));
    }
}

impl IMFMediaKeySessionNotify2_Impl for SessionNotify_Impl {
    fn KeyMessage2(
        &self,
        emessagetype: MF_MEDIAKEYSESSION_MESSAGETYPE,
        destinationurl: &BSTR,
        pbmessage: *const u8,
        cbmessage: u32,
    ) {
        // SAFETY: o sistema garante `cbmessage` bytes durante a chamada.
        let body = unsafe { copy_bytes(pbmessage, cbmessage) };
        let _ = self.tx.send(Cmd::Notify(
            self.session,
            Notify::Message(
                MessageType::from_mf(emessagetype),
                body,
                destinationurl.to_string(),
            ),
        ));
    }

    fn KeyStatusChange(&self) {
        let _ = self
            .tx
            .send(Cmd::Notify(self.session, Notify::StatusChange));
    }
}

/// # Safety
/// `p` nulo ou com `n` bytes legíveis.
unsafe fn copy_bytes(p: *const u8, n: u32) -> Vec<u8> {
    if p.is_null() || n == 0 {
        return Vec::new();
    }
    // SAFETY: garantido pelo chamador.
    unsafe { std::slice::from_raw_parts(p, n as usize) }.to_vec()
}

/// CDM PlayReady (o `MediaKeys` do EME). Clonar é barato: os clones falam
/// com a mesma thread; ela termina quando o último é solto.
#[derive(Clone)]
pub struct Cdm {
    inner: Arc<CdmInner>,
}

struct CdmInner {
    tx: Sender<Cmd>,
    next_session: AtomicU32,
    robustness: Robustness,
    key_system: String,
    thread: std::sync::Mutex<Option<JoinHandle<()>>>,
}

impl Drop for CdmInner {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Shutdown);
        if let Some(t) = self.thread.lock().ok().and_then(|mut t| t.take()) {
            let _ = t.join();
        }
    }
}

impl Cdm {
    /// `MediaKeySystemAccess.createMediaKeys()`. `store_dir` é a pasta do
    /// estado do PlayReady para este perfil (licenças persistentes,
    /// certificado do dispositivo); precisa existir e ser gravável. Espera
    /// o sistema criar as chaves (bloqueia como [`request_access`]).
    pub fn new(
        access: &Access,
        store_dir: &Path,
        sink: impl FnMut(CdmEvent) + Send + 'static,
    ) -> Result<Cdm, CdmError> {
        let (tx, rx) = channel();
        let (ready_tx, ready_rx) = channel();
        let key_system = access.key_system.clone();
        let config = access.config.clone();
        let store = store_dir.to_path_buf();
        let worker_tx = tx.clone();
        let thread = std::thread::Builder::new()
            .name("rush-cdm".into())
            .spawn(move || {
                ensure_com();
                let keys = match create_keys(&key_system, &config, &store) {
                    Ok(k) => {
                        let _ = ready_tx.send(Ok(()));
                        k
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                Worker {
                    keys,
                    sessions: HashMap::new(),
                    tx: worker_tx,
                    sink: Box::new(sink),
                }
                .run(rx);
            })
            .map_err(|e| CdmError::new(DomError::Unknown, format!("thread do CDM: {e}")))?;
        match ready_rx.recv() {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                let _ = thread.join();
                return Err(e);
            }
            Err(_) => {
                let _ = thread.join();
                return Err(CdmError::new(DomError::Unknown, "a thread do CDM caiu"));
            }
        }
        Ok(Cdm {
            inner: Arc::new(CdmInner {
                tx,
                next_session: AtomicU32::new(1),
                robustness: access.robustness,
                key_system: access.key_system.clone(),
                thread: std::sync::Mutex::new(Some(thread)),
            }),
        })
    }

    /// Robustez obtida (SL2000 ou SL3000).
    pub fn robustness(&self) -> Robustness {
        self.inner.robustness
    }

    pub fn key_system(&self) -> &str {
        &self.inner.key_system
    }

    fn send(&self, c: Cmd) {
        let _ = self.inner.tx.send(c);
    }

    /// `createSession(type)`: a sessão existe na hora (o objeto do sistema
    /// é criado na thread do CDM; erros aparecem na primeira operação).
    pub fn create_session(&self, kind: SessionType) -> SessionId {
        let id = SessionId(self.inner.next_session.fetch_add(1, Ordering::Relaxed));
        self.send(Cmd::CreateSession(id, kind));
        id
    }

    /// `generateRequest(initDataType, initData)`. Para PlayReady,
    /// `init_data_type` é `"cenc"` (caixas `pssh`, como no MPD ou no
    /// `moov`) ou `"keyids"`.
    pub fn generate_request(
        &self,
        session: SessionId,
        init_data_type: &str,
        init_data: Vec<u8>,
        promise: PromiseId,
    ) {
        self.send(Cmd::GenerateRequest(
            session,
            init_data_type.to_string(),
            init_data,
            promise,
        ));
    }

    /// `load(sessionId)` de uma sessão persistente.
    pub fn load(&self, session: SessionId, session_id: &str, promise: PromiseId) {
        self.send(Cmd::Load(session, session_id.to_string(), promise));
    }

    /// `update(response)`: a resposta do servidor de licenças, como veio.
    pub fn update(&self, session: SessionId, response: Vec<u8>, promise: PromiseId) {
        self.send(Cmd::Update(session, response, promise));
    }

    pub fn close(&self, session: SessionId, promise: PromiseId) {
        self.send(Cmd::Close(session, promise));
    }

    pub fn remove(&self, session: SessionId, promise: PromiseId) {
        self.send(Cmd::Remove(session, promise));
    }

    /// `setServerCertificate(cert)`.
    pub fn set_server_certificate(&self, certificate: Vec<u8>, promise: PromiseId) {
        self.send(Cmd::SetServerCertificate(certificate, promise));
    }

    /// As chaves do sistema, para o player (`SetMediaKeys`).
    pub(crate) fn media_keys(&self) -> Option<IMFMediaKeys> {
        let (tx, rx) = channel();
        self.send(Cmd::Keys(tx));
        rx.recv().ok().map(|a| a.0)
    }
}

fn create_keys(
    key_system: &str,
    config: &CdmConfig,
    store: &Path,
) -> Result<IMFMediaKeys2, CdmError> {
    let access = create_access(key_system, config)?;
    std::fs::create_dir_all(store)
        .map_err(|e| CdmError::new(DomError::InvalidState, format!("pasta do CDM: {e}")))?;
    let props = Props::new().map_err(|e| CdmError::new(DomError::Unknown, e))?;
    props
        .set_str(&MF_EME_CDM_STOREPATH, &store.to_string_lossy())
        .map_err(|e| CdmError::new(DomError::Unknown, e))?;
    // SAFETY: argumentos válidos; o store é copiado pelo sistema.
    unsafe { access.CreateMediaKeys(&props.store) }
        .map_err(|e| CdmError::from_win("CreateMediaKeys", &e, None))
}

struct Session {
    obj: Option<IMFMediaKeySession2>,
    kind: SessionType,
    closed: bool,
    /// Últimos status e expiração avisados (o PlayReady avisa a mesma
    /// mudança mais de uma vez; o EME só dispara quando muda).
    last: Option<(Vec<KeyStatusEntry>, Option<f64>)>,
}

struct Worker {
    keys: IMFMediaKeys2,
    sessions: HashMap<SessionId, Session>,
    tx: Sender<Cmd>,
    sink: Box<dyn FnMut(CdmEvent) + Send>,
}

impl Worker {
    fn run(mut self, rx: Receiver<Cmd>) {
        while let Ok(cmd) = rx.recv() {
            match cmd {
                Cmd::Shutdown => break,
                Cmd::CreateSession(id, kind) => {
                    self.sessions.insert(
                        id,
                        Session {
                            obj: None,
                            kind,
                            closed: false,
                            last: None,
                        },
                    );
                }
                Cmd::GenerateRequest(id, ty, data, p) => {
                    let r = self.session(id).and_then(|s| {
                        // SAFETY: chamada sobre uma sessão viva; os bytes
                        // só são lidos durante a chamada.
                        unsafe { s.GenerateRequest(&BSTR::from(ty.as_str()), &data) }
                            .map_err(|e| self.err("GenerateRequest", &e))?;
                        Ok(session_id(&s))
                    });
                    self.settle(p, r.map(|sid| (Some(sid), None)));
                }
                Cmd::Load(id, sid, p) => {
                    let r = self.session(id).and_then(|s| {
                        // SAFETY: idem.
                        let ok = unsafe { s.Load(&BSTR::from(sid.as_str())) }
                            .map_err(|e| self.err("Load", &e))?;
                        Ok((Some(session_id(&s)), Some(ok.as_bool())))
                    });
                    self.settle(p, r);
                }
                Cmd::Update(id, resp, p) => {
                    let r = self.session(id).and_then(|s| {
                        // SAFETY: idem.
                        unsafe { s.Update(&resp) }.map_err(|e| self.err("Update", &e))
                    });
                    let ok = r.is_ok();
                    self.settle(p, r.map(|_| (None, None)));
                    if ok {
                        self.emit_statuses(id);
                    }
                }
                Cmd::Close(id, p) => {
                    let r = self.close(id);
                    self.settle(p, r.map(|_| (None, None)));
                }
                Cmd::Remove(id, p) => {
                    let r = self.session(id).and_then(|s| {
                        // SAFETY: idem.
                        unsafe { s.Remove() }.map_err(|e| self.err("Remove", &e))
                    });
                    self.settle(p, r.map(|_| (None, None)));
                }
                Cmd::SetServerCertificate(cert, p) => {
                    let cert = (!cert.is_empty()).then_some(&cert[..]);
                    // SAFETY: chamada sobre as chaves vivas.
                    let r = unsafe { self.keys.SetServerCertificate(cert) }
                        .map_err(|e| self.err("SetServerCertificate", &e));
                    self.settle(p, r.map(|_| (None, None)));
                }
                Cmd::Keys(reply) => {
                    if let Ok(k) = self.keys.cast::<IMFMediaKeys>() {
                        let _ = reply.send(Agile(k));
                    }
                }
                Cmd::Notify(id, n) => self.on_notify(id, n),
            }
        }
        for (_, s) in self.sessions.drain() {
            if let Some(obj) = s.obj {
                // SAFETY: encerramento de sessões vivas.
                unsafe {
                    let _ = obj.Close();
                    let _ = obj.Shutdown();
                }
            }
        }
        // SAFETY: encerramento das chaves vivas.
        let _ = unsafe { self.keys.Shutdown() };
    }

    fn err(&self, what: &str, e: &windows::core::Error) -> CdmError {
        CdmError::from_win(what, e, Some(&self.keys))
    }

    /// O objeto do sistema da sessão, criado na primeira operação.
    fn session(&mut self, id: SessionId) -> Result<IMFMediaKeySession2, CdmError> {
        let s = self
            .sessions
            .get_mut(&id)
            .ok_or_else(|| CdmError::new(DomError::InvalidState, "sessão desconhecida"))?;
        if s.closed {
            return Err(CdmError::new(DomError::InvalidState, "sessão fechada"));
        }
        if let Some(obj) = &s.obj {
            return Ok(obj.clone());
        }
        let notify: IMFMediaKeySessionNotify2 = SessionNotify {
            session: id,
            tx: self.tx.clone(),
        }
        .into();
        // SAFETY: chamada sobre as chaves vivas; o sistema guarda a sua
        // referência do notificador.
        let obj = unsafe { self.keys.CreateSession2(s.kind.mf(), &notify) }
            .map_err(|e| CdmError::from_win("CreateSession2", &e, Some(&self.keys)))?;
        s.obj = Some(obj.clone());
        Ok(obj)
    }

    fn close(&mut self, id: SessionId) -> Result<(), CdmError> {
        let s = self
            .sessions
            .get_mut(&id)
            .ok_or_else(|| CdmError::new(DomError::InvalidState, "sessão desconhecida"))?;
        if s.closed {
            return Ok(());
        }
        s.closed = true;
        if let Some(obj) = s.obj.take() {
            // SAFETY: encerramento de uma sessão viva.
            unsafe {
                obj.Close()
                    .map_err(|e| CdmError::from_win("Close", &e, Some(&self.keys)))?;
                let _ = obj.Shutdown();
            }
        }
        (self.sink)(CdmEvent::Closed { session: id });
        Ok(())
    }

    fn settle(&mut self, promise: PromiseId, r: Result<(Option<String>, Option<bool>), CdmError>) {
        let ev = match r {
            Ok((session_id, loaded)) => CdmEvent::Resolved {
                promise,
                session_id,
                loaded,
            },
            Err(error) => CdmEvent::Rejected { promise, error },
        };
        (self.sink)(ev);
    }

    fn on_notify(&mut self, id: SessionId, n: Notify) {
        match n {
            Notify::Message(kind, message, destination_url) => (self.sink)(CdmEvent::Message {
                session: id,
                kind,
                message,
                destination_url,
            }),
            Notify::StatusChange => self.emit_statuses(id),
            Notify::Error(code, system) => {
                let error = CdmError {
                    kind: DomError::Unknown,
                    system_code: system,
                    message: format!("erro do CDM (código {code}, sistema 0x{system:08X})"),
                };
                (self.sink)(CdmEvent::SessionError { session: id, error });
            }
        }
    }

    fn emit_statuses(&mut self, id: SessionId) {
        let Some(obj) = self.sessions.get(&id).and_then(|s| s.obj.clone()) else {
            return;
        };
        let statuses = key_statuses(&obj);
        // SAFETY: consulta sobre uma sessão viva.
        let expiration = unsafe { obj.Expiration() }
            .ok()
            .filter(|e| e.is_finite() && *e > 0.0);
        let now = Some((statuses.clone(), expiration));
        if let Some(s) = self.sessions.get_mut(&id) {
            if s.last == now {
                return;
            }
            s.last = now;
        }
        (self.sink)(CdmEvent::KeyStatuses {
            session: id,
            statuses,
            expiration,
        });
    }
}

fn session_id(s: &IMFMediaKeySession2) -> String {
    // SAFETY: consulta sobre uma sessão viva.
    unsafe { s.SessionId() }
        .map(|b| b.to_string())
        .unwrap_or_default()
}

/// `keyStatuses` da sessão, com os KIDs na ordem do EME.
fn key_statuses(s: &IMFMediaKeySession2) -> Vec<KeyStatusEntry> {
    let mut arr: *mut MFMediaKeyStatus = std::ptr::null_mut();
    let mut n = 0u32;
    // SAFETY: saídas locais; o array e cada `pbKeyId` são do CoTaskMemAlloc
    // e são soltos abaixo, uma vez.
    if unsafe { s.get_KeyStatuses(&mut arr, &mut n) }.is_err() || arr.is_null() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(n as usize);
    for i in 0..n as usize {
        // SAFETY: `n` entradas válidas.
        let st = unsafe { &*arr.add(i) };
        // SAFETY: `cbKeyId` bytes do COM, liberados aqui.
        let kid = unsafe { take_com_bytes(st.pbKeyId, st.cbKeyId) };
        out.push(KeyStatusEntry {
            key_id: guid_bytes_to_uuid(&kid),
            status: KeyStatus::from_mf(st.eMediaKeyStatus),
        });
    }
    // SAFETY: o array do COM, liberado uma vez.
    unsafe { windows::Win32::System::Com::CoTaskMemFree(Some(arr as *const _)) };
    out
}

/// O PlayReady devolve os KIDs como `GUID` na memória (os três primeiros
/// campos em little-endian); o EME e o `cenc` usam o UUID em big-endian.
pub fn guid_bytes_to_uuid(b: &[u8]) -> Vec<u8> {
    if b.len() != 16 {
        return b.to_vec();
    }
    let mut o = b.to_vec();
    o[0..4].reverse();
    o[4..6].reverse();
    o[6..8].reverse();
    o
}

/// Extrai do `PlayReadyKeyMessage` (o corpo de [`CdmEvent::Message`]) o
/// desafio SOAP e os cabeçalhos HTTP a mandar ao servidor de licenças. Se a
/// mensagem não vier embrulhada, devolve-a inteira, sem cabeçalhos.
pub fn playready_challenge(message: &[u8]) -> (Vec<u8>, Vec<(String, String)>) {
    // A mensagem é XML em UTF-16LE (com ou sem BOM) ou UTF-8.
    let text = if message.len() >= 2 && message.len() % 2 == 0 && message[1] == 0
        || message.starts_with(&[0xFF, 0xFE])
    {
        let units: Vec<u16> = message
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(message).into_owned()
    };
    if !text.contains("<PlayReadyKeyMessage") {
        return (message.to_vec(), Vec::new());
    }
    let challenge = between(&text, "<Challenge", "</Challenge>")
        .and_then(|c| c.split_once('>').map(|(_, b)| b.trim().to_string()))
        .and_then(|b64| base64_decode(&b64))
        .unwrap_or_default();
    let mut headers = Vec::new();
    let mut rest = text.as_str();
    while let Some(start) = rest.find("<HttpHeader>") {
        rest = &rest[start + "<HttpHeader>".len()..];
        let Some(end) = rest.find("</HttpHeader>") else {
            break;
        };
        let block = &rest[..end];
        if let (Some(n), Some(v)) = (
            between(block, "<name>", "</name>"),
            between(block, "<value>", "</value>"),
        ) {
            headers.push((n.trim().to_string(), v.trim().to_string()));
        }
        rest = &rest[end..];
    }
    (challenge, headers)
}

fn between<'a>(s: &'a str, a: &str, b: &str) -> Option<&'a str> {
    let i = s.find(a)? + a.len();
    let j = s[i..].find(b)? + i;
    Some(&s[i..j])
}

/// Base64 padrão (o desafio do PlayReady), ignorando espaços.
pub fn base64_decode(s: &str) -> Option<Vec<u8>> {
    fn val(c: u8) -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => (c - b'A') as u32,
            b'a'..=b'z' => (c - b'a' + 26) as u32,
            b'0'..=b'9' => (c - b'0' + 52) as u32,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        })
    }
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut acc = 0u32;
    let mut bits = 0;
    for &c in s.as_bytes() {
        if c.is_ascii_whitespace() || c == b'=' {
            continue;
        }
        acc = (acc << 6) | val(c)?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// Pasta padrão do estado do PlayReady dentro de um perfil.
pub fn default_store_dir(profile: &Path) -> PathBuf {
    profile.join("PlayReady")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kid_byte_order() {
        // 6F651AE1-DBE4-4434-BCB4-690D1564C41C como GUID na memória.
        let le = [
            0xE1, 0x1A, 0x65, 0x6F, 0xE4, 0xDB, 0x34, 0x44, 0xBC, 0xB4, 0x69, 0x0D, 0x15, 0x64,
            0xC4, 0x1C,
        ];
        assert_eq!(
            guid_bytes_to_uuid(&le),
            vec![
                0x6F, 0x65, 0x1A, 0xE1, 0xDB, 0xE4, 0x44, 0x34, 0xBC, 0xB4, 0x69, 0x0D, 0x15, 0x64,
                0xC4, 0x1C
            ]
        );
    }

    #[test]
    fn unwraps_key_message() {
        let xml = "<PlayReadyKeyMessage type=\"LicenseAcquisition\"><LicenseAcquisition Version=\"1\">\
            <Challenge encoding=\"base64encoded\">aGVsbG8=</Challenge><HttpHeaders>\
            <HttpHeader><name>Content-Type</name><value>text/xml; charset=utf-8</value></HttpHeader>\
            <HttpHeader><name>SOAPAction</name><value>\"http://schemas.microsoft.com/DRM/2007/03/protocols/AcquireLicense\"</value></HttpHeader>\
            </HttpHeaders></LicenseAcquisition></PlayReadyKeyMessage>";
        let utf16: Vec<u8> = xml.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        let (body, headers) = playready_challenge(&utf16);
        assert_eq!(body, b"hello");
        assert_eq!(headers.len(), 2);
        assert_eq!(headers[0].0, "Content-Type");
        assert!(headers[1].1.contains("AcquireLicense"));
        let (raw, h) = playready_challenge(b"<soap/>");
        assert_eq!(raw, b"<soap/>");
        assert!(h.is_empty());
    }

    #[test]
    fn dom_error_names() {
        assert_eq!(
            DomError::from_hresult(HRESULT(0x80700009u32 as i32)),
            DomError::NotSupported
        );
        assert_eq!(
            DomError::from_hresult(HRESULT(0x80704005u32 as i32)),
            DomError::Type
        );
        assert_eq!(
            DomError::from_hresult(HRESULT(0x80004005u32 as i32)),
            DomError::Unknown
        );
    }
}
