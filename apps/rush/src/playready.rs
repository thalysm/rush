//! PlayReady como key system da EME: o adaptador entre o contrato do
//! `rush-cdm` ([`KeySystem`]/[`Cdm`]) e o CDM do sistema do `rush-mfplayer`.
//!
//! Fica no aplicativo (não no `rush-cdm`) porque só aqui os dois crates se
//! encontram: o `rush-cdm` não depende do `rush-mfplayer` (que só existe no
//! Windows) e o `rush-mfplayer` não conhece o contrato da EME do Rush.
//!
//! - `com.microsoft.playready.recommendation` e
//!   `com.microsoft.playready.recommendation.3000`, os dois de caminho
//!   protegido ([`MediaPath::Protected`]): o PlayReady guarda as chaves no
//!   processo protegido do sistema e o player entrega os segmentos inteiros
//!   ao Media Engine.
//! - `requestMediaKeySystemAccess` pergunta ao Media Foundation (que aplica
//!   o algoritmo da especificação com o que a máquina tem de verdade). Isso
//!   bloqueia, mais ainda na primeira individualização: o `MediaManager`
//!   chama fora da thread que lê o IPC, e o resultado fica guardado por
//!   configuração.
//! - Robustez: os nomes do PlayReady (`150`, `2000`, `3000`) e os do
//!   Widevine que alguns players mandam para todo key system
//!   (`HW_SECURE_ALL` → `3000`, `SW_SECURE_DECODE` → `2000`). Uma capacidade
//!   que pede `3000` numa máquina sem SL3000 cai fora e as outras da mesma
//!   configuração (`2000`, ou sem robustez) seguem: é o recuo que a
//!   especificação permite. Na `.3000`, só SL3000.
//! - Sessões da página (`u32`) ↔ [`mf::SessionId`], promessas `req` ↔
//!   [`mf::PromiseId`] (números nossos: os da página não são confiáveis),
//!   eventos do sistema → [`CdmEvent`], com aviso por [`Notify`].
//! - A mensagem de licença vai à página exatamente como o sistema a dá (o
//!   XML `PlayReadyKeyMessage` em UTF-16, o mesmo que o Edge entrega):
//!   Shaka, dash.js e os players dos serviços tiram dele o desafio e os
//!   cabeçalhos.

use std::any::Any;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use rush_cdm::{
    Answer, Capability, Cdm, CdmError, CdmEvent, CdmValue, CloseReason, Configuration,
    DecryptError, ErrorKind, InitDataType, KeyStatus, KeySystem, MediaPath, MessageType, Notify,
    Registry, Reply, Requirement, SampleEncryption, SessionType,
};
use rush_ipc::eme::CdmRequest;
use rush_mfplayer as mf;

/// Registra os dois key systems do PlayReady.
pub fn register(registry: &mut Registry) {
    for name in [mf::PLAYREADY, mf::PLAYREADY_HARDWARE] {
        registry.register(Arc::new(PlayReadySystem { name }));
    }
}

/// Se o pedido pode bloquear no Media Foundation (acesso ou criação de
/// `MediaKeys` do PlayReady): o `MediaManager` o atende numa thread.
pub fn is_slow(req: &CdmRequest) -> bool {
    match req {
        CdmRequest::Access { key_system, .. } | CdmRequest::CreateKeys { key_system, .. } => {
            mf::is_playready(key_system)
        }
        _ => false,
    }
}

/// O CDM do sistema por trás de um `MediaKeys` PlayReady (para o player
/// protegido entregar ao Media Engine), ou `None` se for outro CDM.
pub fn system_cdm(cdm: &mut dyn Cdm) -> Option<mf::Cdm> {
    cdm.as_any_mut()
        .downcast_mut::<PlayReadyCdm>()
        .map(|c| c.cdm.clone())
}

/// Pasta do estado do PlayReady (certificado do dispositivo, licenças
/// persistentes): dentro do perfil, ou na pasta temporária sem perfil.
fn store_dir() -> PathBuf {
    match crate::internal::profile_dir() {
        Some(p) => mf::default_store_dir(&p),
        None => std::env::temp_dir().join("rush-playready"),
    }
}

/// Registra no stderr o caminho do PlayReady (`RUSH_MSE_LOG=1` ou
/// `RUSH_EME_LOG=1`).
pub fn log_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        ["RUSH_MSE_LOG", "RUSH_EME_LOG"]
            .iter()
            .any(|k| std::env::var_os(k).is_some_and(|v| v != "0"))
    })
}

// ------------------------------------------------------------ conversões

/// Robustez pedida pela página no nome que o PlayReady entende (`""` =
/// sem exigência); `None` se não é uma robustez que o PlayReady ofereça.
fn mf_robustness(r: &str) -> Option<&'static str> {
    Some(match r {
        "" => "",
        "150" => "150",
        "2000" | "SW_SECURE_CRYPTO" | "SW_SECURE_DECODE" => "2000",
        "3000" | "HW_SECURE_CRYPTO" | "HW_SECURE_DECODE" | "HW_SECURE_ALL" => "3000",
        _ => return None,
    })
}

/// Esquemas de cifra do PlayReady pelo Media Foundation.
fn scheme_ok(s: Option<&str>) -> bool {
    matches!(s, None | Some("cenc" | "cbcs" | "cbcs-1-9"))
}

fn mf_requirement(r: Requirement) -> mf::Requirement {
    match r {
        Requirement::Required => mf::Requirement::Required,
        Requirement::Optional => mf::Requirement::Optional,
        Requirement::NotAllowed => mf::Requirement::NotAllowed,
    }
}

fn mf_session_type(t: SessionType) -> mf::SessionType {
    match t {
        SessionType::Temporary => mf::SessionType::Temporary,
        SessionType::PersistentLicense => mf::SessionType::PersistentLicense,
    }
}

fn message_type(t: mf::MessageType) -> MessageType {
    match t {
        mf::MessageType::LicenseRequest => MessageType::LicenseRequest,
        mf::MessageType::LicenseRenewal => MessageType::LicenseRenewal,
        mf::MessageType::LicenseRelease => MessageType::LicenseRelease,
        mf::MessageType::IndividualizationRequest => MessageType::IndividualizationRequest,
    }
}

fn key_status(s: mf::KeyStatus) -> KeyStatus {
    match s {
        mf::KeyStatus::Usable => KeyStatus::Usable,
        mf::KeyStatus::Expired => KeyStatus::Expired,
        mf::KeyStatus::Released => KeyStatus::Released,
        mf::KeyStatus::OutputRestricted => KeyStatus::OutputRestricted,
        mf::KeyStatus::OutputDownscaled => KeyStatus::OutputDownscaled,
        mf::KeyStatus::StatusPending => KeyStatus::StatusPending,
        mf::KeyStatus::InternalError => KeyStatus::InternalError,
    }
}

fn cdm_error(e: &mf::CdmError) -> CdmError {
    let kind = match e.kind {
        mf::DomError::NotSupported => ErrorKind::NotSupported,
        mf::DomError::InvalidAccess => ErrorKind::InvalidAccess,
        mf::DomError::QuotaExceeded => ErrorKind::QuotaExceeded,
        mf::DomError::Type => ErrorKind::Type,
        // Erro do sistema sem nome do DOM: o mais próximo na EME.
        mf::DomError::InvalidState | mf::DomError::Unknown => ErrorKind::InvalidState,
    };
    let message = if e.system_code != 0 && !e.message.contains("0x") {
        format!("{} (0x{:08X})", e.message, e.system_code)
    } else {
        e.message.clone()
    };
    CdmError::new(kind, message)
}

/// A configuração candidata da página no formato do Media Foundation, ou
/// `None` se nada nela é possível para o PlayReady.
fn to_mf(c: &Configuration) -> Option<mf::CdmConfig> {
    let init_data_types: Vec<String> = c
        .init_data_types
        .iter()
        .filter(|t| {
            matches!(
                InitDataType::parse(t),
                Some(InitDataType::Cenc | InitDataType::Keyids)
            )
        })
        .cloned()
        .collect();
    if !c.init_data_types.is_empty() && init_data_types.is_empty() {
        return None;
    }
    let caps = |list: &[Capability]| -> Option<Vec<mf::MediaCapability>> {
        let mut out = Vec::new();
        for cap in list {
            // `contentType` vazio rejeita a configuração inteira (EME).
            if cap.content_type.is_empty() {
                return None;
            }
            let Some(rb) = mf_robustness(&cap.robustness) else {
                continue;
            };
            if !scheme_ok(cap.encryption_scheme.as_deref()) {
                continue;
            }
            out.push(mf::MediaCapability::new(&cap.content_type, rb));
        }
        (list.is_empty() || !out.is_empty()).then_some(out)
    };
    let video = caps(&c.video)?;
    let audio = caps(&c.audio)?;
    if video.is_empty() && audio.is_empty() {
        return None;
    }
    let session_types = match &c.session_types {
        None => vec![mf::SessionType::Temporary],
        Some(list) => list
            .iter()
            .map(|t| SessionType::parse(t).map(mf_session_type))
            .collect::<Option<Vec<_>>>()?,
    };
    Some(mf::CdmConfig {
        init_data_types,
        audio,
        video,
        distinctive_identifier: mf_requirement(c.distinctive_identifier),
        persistent_state: mf_requirement(c.persistent_state),
        session_types,
    })
}

/// As capacidades que o sistema aceitou, com os textos que a página mandou
/// (`getConfiguration()` devolve o que foi pedido, não a tradução).
fn accepted_caps(asked: &[Capability], got: &[mf::MediaCapability]) -> Vec<Capability> {
    let mut out: Vec<Capability> = Vec::new();
    for g in got {
        let orig = asked.iter().find(|a| {
            a.content_type == g.content_type
                && (g.robustness.is_empty()
                    || mf_robustness(&a.robustness) == Some(g.robustness.as_str()))
                && !out.contains(a)
        });
        out.push(match orig {
            Some(a) => a.clone(),
            None => Capability {
                content_type: g.content_type.clone(),
                encryption_scheme: None,
                robustness: g.robustness.clone(),
            },
        });
    }
    out
}

/// A configuração escolhida, no formato da EME.
fn from_mf(asked: &Configuration, access: &mf::Access) -> Configuration {
    let types = asked
        .session_types
        .clone()
        .unwrap_or_else(|| vec![SessionType::Temporary.as_str().to_owned()]);
    let persistent = types
        .iter()
        .any(|t| t == SessionType::PersistentLicense.as_str());
    let resolve = |r: Requirement| match r {
        Requirement::Optional => Requirement::NotAllowed,
        r => r,
    };
    Configuration {
        label: asked.label.clone(),
        init_data_types: asked
            .init_data_types
            .iter()
            .filter(|t| {
                matches!(
                    InitDataType::parse(t),
                    Some(InitDataType::Cenc | InitDataType::Keyids)
                )
            })
            .cloned()
            .collect(),
        video: if asked.video.is_empty() {
            Vec::new()
        } else {
            accepted_caps(&asked.video, &access.config.video)
        },
        audio: if asked.audio.is_empty() {
            Vec::new()
        } else {
            accepted_caps(&asked.audio, &access.config.audio)
        },
        distinctive_identifier: resolve(asked.distinctive_identifier),
        persistent_state: if persistent {
            Requirement::Required
        } else {
            resolve(asked.persistent_state)
        },
        session_types: Some(types),
    }
}

// --------------------------------------------------------- key system

/// Respostas do sistema por (key system, configuração candidata): o
/// Media Foundation demora, e os players perguntam a mesma coisa várias
/// vezes (Shaka sonda cada tipo).
type AccessCache = HashMap<String, Option<(Configuration, mf::Access)>>;

/// Entradas guardadas, no máximo.
const MAX_CACHED: usize = 256;

fn cache() -> MutexGuard<'static, AccessCache> {
    static CACHE: OnceLock<Mutex<AccessCache>> = OnceLock::new();
    CACHE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

struct PlayReadySystem {
    name: &'static str,
}

impl PlayReadySystem {
    /// Pergunta ao sistema (ou ao que já foi perguntado).
    fn access(&self, candidate: &Configuration) -> Option<(Configuration, mf::Access)> {
        let key = format!("{}\n{}", self.name, candidate.to_json());
        if let Some(hit) = cache().get(&key) {
            return hit.clone();
        }
        let result = to_mf(candidate).and_then(|cfg| {
            match mf::request_access(self.name, std::slice::from_ref(&cfg)) {
                Ok(access) => {
                    if log_on() {
                        eprintln!(
                            "[playready] requestMediaKeySystemAccess({}): aceito, robustez {}",
                            self.name,
                            access.robustness.as_str()
                        );
                    }
                    Some((from_mf(candidate, &access), access))
                }
                Err(e) => {
                    if log_on() {
                        eprintln!(
                            "[playready] requestMediaKeySystemAccess({}): {e}",
                            self.name
                        );
                    }
                    None
                }
            }
        });
        let mut c = cache();
        if c.len() >= MAX_CACHED {
            c.clear();
        }
        c.insert(key, result.clone());
        result
    }
}

impl KeySystem for PlayReadySystem {
    fn name(&self) -> &str {
        self.name
    }

    fn path(&self) -> MediaPath {
        MediaPath::Protected
    }

    fn init_data_types(&self) -> &[InitDataType] {
        &[InitDataType::Cenc, InitDataType::Keyids]
    }

    fn session_types(&self) -> &[SessionType] {
        &[SessionType::Temporary, SessionType::PersistentLicense]
    }

    fn distinctive_identifier(&self) -> Requirement {
        Requirement::Optional
    }

    fn persistent_state(&self) -> Requirement {
        Requirement::Optional
    }

    fn is_type_supported(
        &self,
        content_type: &str,
        _video: bool,
        robustness: &str,
        encryption_scheme: Option<&str>,
    ) -> bool {
        mf_robustness(robustness).is_some()
            && scheme_ok(encryption_scheme)
            && mf::mse_type_supported(content_type)
    }

    fn supported_configuration(&self, candidate: &Configuration) -> Option<Configuration> {
        self.access(candidate).map(|(c, _)| c)
    }

    fn create(&self, config: &Configuration) -> Result<Box<dyn Cdm>, CdmError> {
        // A configuração vem da página: a que este key system escolheu
        // (achada no que foi guardado) ou, se não, perguntada de novo.
        let access = cache()
            .values()
            .flatten()
            .find(|(c, a)| c == config && a.key_system == self.name)
            .map(|(_, a)| a.clone());
        let access = match access {
            Some(a) => a,
            None => self.access(config).map(|(_, a)| a).ok_or_else(|| {
                CdmError::new(
                    ErrorKind::NotSupported,
                    "configuração recusada pelo PlayReady",
                )
            })?,
        };
        let shared = Arc::new(Shared::default());
        let sink = {
            let shared = Arc::clone(&shared);
            move |e: mf::CdmEvent| shared.on_event(e)
        };
        let cdm = mf::Cdm::new(&access, &store_dir(), sink).map_err(|e| {
            if log_on() {
                eprintln!(
                    "[playready] createMediaKeys({}) falhou: {e} (configuração {:?})",
                    self.name, access.config
                );
            }
            cdm_error(&e)
        })?;
        if log_on() {
            eprintln!(
                "[playready] MediaKeys criadas ({}, robustez {})",
                self.name,
                cdm.robustness().as_str()
            );
        }
        Ok(Box::new(PlayReadyCdm {
            name: self.name,
            cdm,
            shared,
            next_promise: AtomicU32::new(1),
        }))
    }
}

// ------------------------------------------------------------------- CDM

/// O que a promessa resolve.
#[derive(Clone, Copy, Debug)]
enum Kind {
    /// `generateRequest`: o `sessionId`.
    SessionId,
    /// `load`: se a sessão existia.
    Loaded,
    /// `setServerCertificate`: `true`.
    Certificate,
    /// `update`, `close`, `remove`.
    Unit,
}

/// Estado dividido com a thread do CDM do sistema (o `sink`).
#[derive(Default)]
struct Shared {
    events: Mutex<Vec<CdmEvent>>,
    notify: Mutex<Option<Notify>>,
    /// Promessa nossa → (`req` da página, o que resolve).
    promises: Mutex<HashMap<mf::PromiseId, (u32, Kind)>>,
    sessions: Mutex<Sessions>,
}

/// Estados das chaves de uma sessão e a validade (ms desde 1970; `NaN`:
/// sem prazo).
type Statuses = (Vec<(Vec<u8>, KeyStatus)>, f64);

#[derive(Default)]
struct Sessions {
    /// Sessão da página → sessão do sistema.
    to_mf: HashMap<u32, mf::SessionId>,
    from_mf: HashMap<mf::SessionId, u32>,
    /// Estados das chaves e validade, por sessão da página.
    statuses: HashMap<u32, Statuses>,
}

fn guard<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Shared {
    /// Um evento do CDM do sistema (na thread dele).
    fn on_event(&self, e: mf::CdmEvent) {
        let page = |s: mf::SessionId| guard(&self.sessions).from_mf.get(&s).copied();
        let ev = match e {
            mf::CdmEvent::Resolved {
                promise,
                session_id,
                loaded,
            } => {
                let Some((req, kind)) = guard(&self.promises).remove(&promise) else {
                    return;
                };
                let value = match kind {
                    Kind::SessionId => CdmValue::Text(session_id.unwrap_or_default()),
                    Kind::Loaded => CdmValue::Bool(loaded.unwrap_or(false)),
                    Kind::Certificate => CdmValue::Bool(true),
                    Kind::Unit => CdmValue::None,
                };
                CdmEvent::Settled {
                    req,
                    result: Ok(value),
                }
            }
            mf::CdmEvent::Rejected { promise, error } => {
                let Some((req, _)) = guard(&self.promises).remove(&promise) else {
                    return;
                };
                if log_on() {
                    eprintln!("[playready] promessa rejeitada: {error}");
                }
                CdmEvent::Settled {
                    req,
                    result: Err(cdm_error(&error)),
                }
            }
            mf::CdmEvent::Message {
                session,
                kind,
                message,
                ..
            } => {
                let Some(session) = page(session) else { return };
                if log_on() {
                    eprintln!(
                        "[playready] message ({}) de {} bytes na sessão {session}",
                        kind.as_str(),
                        message.len()
                    );
                }
                // Como o sistema deu (o `PlayReadyKeyMessage` em UTF-16).
                CdmEvent::Message {
                    session,
                    message_type: message_type(kind),
                    data: message,
                }
            }
            mf::CdmEvent::KeyStatuses {
                session,
                statuses,
                expiration,
            } => {
                let Some(session) = page(session) else { return };
                let list: Vec<(Vec<u8>, KeyStatus)> = statuses
                    .into_iter()
                    .take(rush_ipc::eme::MAX_KEY_STATUSES)
                    .map(|s| (s.key_id, key_status(s.status)))
                    .collect();
                if log_on() {
                    for (kid, st) in &list {
                        let hex: String = kid.iter().map(|b| format!("{b:02x}")).collect();
                        eprintln!("[playready] keystatus {hex}: {}", st.as_str());
                    }
                }
                guard(&self.sessions)
                    .statuses
                    .insert(session, (list, expiration.unwrap_or(f64::NAN)));
                CdmEvent::KeyStatusesChanged { session }
            }
            mf::CdmEvent::SessionError { session, error } => {
                // Sem evento na EME para isso: as chaves da sessão passam a
                // `internal-error` (como o Chrome faz com erros do CDM).
                let Some(session) = page(session) else { return };
                eprintln!("[playready] erro do CDM na sessão {session}: {error}");
                let mut s = guard(&self.sessions);
                let Some((list, _)) = s.statuses.get_mut(&session) else {
                    return;
                };
                for (_, st) in list.iter_mut() {
                    *st = KeyStatus::InternalError;
                }
                CdmEvent::KeyStatusesChanged { session }
            }
            mf::CdmEvent::Closed { session } => {
                let Some(session) = page(session) else { return };
                CdmEvent::Closed {
                    session,
                    reason: CloseReason::ClosedByApplication,
                }
            }
        };
        guard(&self.events).push(ev);
        let notify = guard(&self.notify).clone();
        if let Some(n) = notify {
            n();
        }
    }
}

/// Um `MediaKeys` PlayReady.
pub struct PlayReadyCdm {
    name: &'static str,
    cdm: mf::Cdm,
    shared: Arc<Shared>,
    next_promise: AtomicU32,
}

impl PlayReadyCdm {
    /// Uma promessa nossa para o `req` da página.
    fn promise(&self, req: u32, kind: Kind) -> mf::PromiseId {
        let p = self.next_promise.fetch_add(1, Ordering::Relaxed);
        guard(&self.shared.promises).insert(p, (req, kind));
        p
    }

    fn session(&self, session: u32) -> Result<mf::SessionId, CdmError> {
        guard(&self.shared.sessions)
            .to_mf
            .get(&session)
            .copied()
            .ok_or_else(|| CdmError::new(ErrorKind::InvalidState, "sessão desconhecida"))
    }
}

impl Cdm for PlayReadyCdm {
    fn key_system(&self) -> &str {
        self.name
    }

    fn path(&self) -> MediaPath {
        MediaPath::Protected
    }

    fn set_server_certificate(&mut self, cert: &[u8], req: u32) -> Reply<bool> {
        let p = self.promise(req, Kind::Certificate);
        self.cdm.set_server_certificate(cert.to_vec(), p);
        Ok(Answer::Later)
    }

    fn get_status_for_policy(&self, min_hdcp_version: Option<&str>) -> Result<KeyStatus, CdmError> {
        // A proteção da saída é do sistema (OPM/HDCP); sem como perguntar
        // a versão do HDCP antes de tocar, responde como o Edge responde
        // sem monitor externo: até 1.4 passa, acima fica restrito (o player
        // escolhe uma qualidade que não exige HDCP 2.x).
        Ok(match min_hdcp_version {
            None | Some("" | "1.0" | "1.1" | "1.2" | "1.3" | "1.4") => KeyStatus::Usable,
            Some(_) => KeyStatus::OutputRestricted,
        })
    }

    fn create_session(&mut self, session: u32, session_type: SessionType) -> Result<(), CdmError> {
        let mut s = guard(&self.shared.sessions);
        if s.to_mf.contains_key(&session) {
            return Err(CdmError::new(ErrorKind::InvalidState, "sessão repetida"));
        }
        let id = self.cdm.create_session(mf_session_type(session_type));
        s.to_mf.insert(session, id);
        s.from_mf.insert(id, session);
        Ok(())
    }

    fn generate_request(
        &mut self,
        session: u32,
        init_data_type: InitDataType,
        init_data: &[u8],
        req: u32,
    ) -> Reply<String> {
        if !matches!(init_data_type, InitDataType::Cenc | InitDataType::Keyids) {
            return Err(CdmError::new(
                ErrorKind::NotSupported,
                "tipo de dados de inicialização não suportado pelo PlayReady",
            ));
        }
        let id = self.session(session)?;
        let p = self.promise(req, Kind::SessionId);
        self.cdm
            .generate_request(id, init_data_type.as_str(), init_data.to_vec(), p);
        Ok(Answer::Later)
    }

    fn load(&mut self, session: u32, session_id: &str, req: u32) -> Reply<bool> {
        let id = self.session(session)?;
        let p = self.promise(req, Kind::Loaded);
        self.cdm.load(id, session_id, p);
        Ok(Answer::Later)
    }

    fn update(&mut self, session: u32, response: &[u8], req: u32) -> Reply<()> {
        let id = self.session(session)?;
        let p = self.promise(req, Kind::Unit);
        if log_on() {
            eprintln!("[playready] update: licença de {} bytes", response.len());
        }
        self.cdm.update(id, response.to_vec(), p);
        Ok(Answer::Later)
    }

    fn close(&mut self, session: u32, req: u32) -> Reply<()> {
        let id = self.session(session)?;
        let p = self.promise(req, Kind::Unit);
        self.cdm.close(id, p);
        Ok(Answer::Later)
    }

    fn remove(&mut self, session: u32, req: u32) -> Reply<()> {
        let id = self.session(session)?;
        let p = self.promise(req, Kind::Unit);
        self.cdm.remove(id, p);
        Ok(Answer::Later)
    }

    fn key_statuses(&self, session: u32) -> Vec<(Vec<u8>, KeyStatus)> {
        guard(&self.shared.sessions)
            .statuses
            .get(&session)
            .map(|(l, _)| l.clone())
            .unwrap_or_default()
    }

    fn expiration(&self, session: u32) -> f64 {
        guard(&self.shared.sessions)
            .statuses
            .get(&session)
            .map_or(f64::NAN, |(_, e)| *e)
    }

    fn take_events(&mut self) -> Vec<CdmEvent> {
        std::mem::take(&mut *guard(&self.shared.events))
    }

    fn set_notify(&mut self, notify: Notify) {
        *guard(&self.shared.notify) = Some(notify);
    }

    fn has_key(&self, kid: &[u8; 16]) -> bool {
        guard(&self.shared.sessions)
            .statuses
            .values()
            .any(|(l, _)| {
                l.iter()
                    .any(|(k, s)| k.as_slice() == kid && *s == KeyStatus::Usable)
            })
    }

    fn decrypt(&self, _enc: &SampleEncryption, _data: &mut [u8]) -> Result<(), DecryptError> {
        Err(DecryptError::ProtectedPath)
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cap(t: &str, r: &str) -> Capability {
        Capability {
            content_type: t.into(),
            encryption_scheme: None,
            robustness: r.into(),
        }
    }

    #[test]
    fn robustness_names() {
        assert_eq!(mf_robustness("3000"), Some("3000"));
        assert_eq!(mf_robustness("HW_SECURE_ALL"), Some("3000"));
        assert_eq!(mf_robustness("SW_SECURE_DECODE"), Some("2000"));
        assert_eq!(mf_robustness(""), Some(""));
        assert_eq!(mf_robustness("bogus"), None);
    }

    #[test]
    fn candidate_translation() {
        let c = Configuration {
            init_data_types: vec!["cenc".into(), "webm".into()],
            video: vec![
                cap("video/mp4; codecs=\"avc1.640028\"", "HW_SECURE_ALL"),
                cap("video/mp4; codecs=\"avc1.640028\"", "2000"),
                cap("video/mp4; codecs=\"avc1.640028\"", "nada"),
            ],
            audio: vec![cap("audio/mp4; codecs=\"mp4a.40.2\"", "")],
            ..Configuration::default()
        };
        let m = to_mf(&c).expect("traduzível");
        assert_eq!(m.init_data_types, vec!["cenc".to_string()]);
        assert_eq!(
            m.video
                .iter()
                .map(|c| c.robustness.as_str())
                .collect::<Vec<_>>(),
            ["3000", "2000"]
        );
        assert_eq!(m.audio.len(), 1);
        assert_eq!(m.session_types, vec![mf::SessionType::Temporary]);
        // Só robustez desconhecida: nada a pedir.
        let c = Configuration {
            video: vec![cap("video/mp4", "nada")],
            ..Configuration::default()
        };
        assert!(to_mf(&c).is_none());
        // `contentType` vazio rejeita tudo.
        let c = Configuration {
            video: vec![cap("", "")],
            ..Configuration::default()
        };
        assert!(to_mf(&c).is_none());
        // Só tipos de dados de inicialização que o PlayReady não lê.
        let c = Configuration {
            init_data_types: vec!["webm".into()],
            video: vec![cap("video/mp4", "")],
            ..Configuration::default()
        };
        assert!(to_mf(&c).is_none());
    }

    #[test]
    fn accepted_keeps_page_names() {
        let asked = vec![
            cap("video/mp4; codecs=\"avc1.640028\"", "HW_SECURE_ALL"),
            cap("video/mp4; codecs=\"avc1.640028\"", "2000"),
        ];
        // O sistema recusou a SL3000 e aceitou a SL2000.
        let got = vec![mf::MediaCapability::new(
            "video/mp4; codecs=\"avc1.640028\"",
            "2000",
        )];
        assert_eq!(accepted_caps(&asked, &got), vec![asked[1].clone()]);
        let got = vec![mf::MediaCapability::new(
            "video/mp4; codecs=\"avc1.640028\"",
            "3000",
        )];
        assert_eq!(accepted_caps(&asked, &got), vec![asked[0].clone()]);
    }

    /// Com o PlayReady de verdade (precisa do Media Foundation com
    /// PlayReady; `cargo test -p rush -- --ignored playready_system`).
    #[test]
    #[ignore]
    fn playready_system_access_and_session() {
        let ks = PlayReadySystem {
            name: mf::PLAYREADY,
        };
        let c = Configuration {
            init_data_types: vec!["cenc".into()],
            video: vec![
                cap("video/mp4; codecs=\"avc1.640028\"", "3000"),
                cap("video/mp4; codecs=\"avc1.640028\"", "2000"),
            ],
            audio: vec![cap("audio/mp4; codecs=\"mp4a.40.2\"", "")],
            ..Configuration::default()
        };
        let got = ks
            .supported_configuration(&c)
            .expect("PlayReady disponível");
        assert!(!got.video.is_empty());
        let mut cdm = ks.create(&got).expect("MediaKeys");
        assert_eq!(cdm.path(), MediaPath::Protected);
        assert!(system_cdm(&mut *cdm).is_some());
        cdm.create_session(1, SessionType::Temporary).unwrap();
        assert!(cdm.create_session(1, SessionType::Temporary).is_err());
    }
}
