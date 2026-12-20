//! Encrypted Media Extensions entre o renderer e o processo do navegador.
//!
//! O CDM mora no processo do navegador, ao lado do player (`rush-cdm`): o
//! Clear Key decifra as amostras antes do decodificador, e um CDM de
//! caminho protegido (PlayReady pelo Media Foundation) precisa estar no
//! mesmo processo que o pipeline do sistema. A página só fala por pedidos
//! ([`CdmRequest`], com número para casar a promessa) e recebe respostas e
//! eventos ([`CdmReply`]).
//!
//! As enumerações daqui são as da IDL da EME (W3C) e servem também de tipos
//! do `rush-cdm`.

use crate::wire::{Dec, DecodeError, Enc, Result};

/// Teto dos blocos da EME (dados de inicialização, licenças, certificados).
pub const MAX_EME_BLOB: usize = 1 << 20;
/// Teto de uma configuração em JSON (`requestMediaKeySystemAccess`).
pub const MAX_EME_CONFIG: usize = 256 << 10;
/// Teto de KIDs numa lista de estados de chave.
pub const MAX_KEY_STATUSES: usize = 4096;

macro_rules! idl_enum {
    ($(#[$m:meta])* $name:ident { $($(#[$vm:meta])* $v:ident = $s:literal),+ $(,)? }) => {
        $(#[$m])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum $name { $($(#[$vm])* $v),+ }

        impl $name {
            const ALL: &'static [$name] = &[$($name::$v),+];

            /// O nome na IDL.
            pub fn as_str(self) -> &'static str {
                match self { $($name::$v => $s),+ }
            }

            pub fn parse(s: &str) -> Option<$name> {
                match s { $($s => Some($name::$v),)+ _ => None }
            }

            fn code(self) -> u8 {
                Self::ALL.iter().position(|&x| x == self).unwrap_or(0) as u8
            }

            fn from_code(c: u8) -> Result<$name> {
                Self::ALL
                    .get(usize::from(c))
                    .copied()
                    .ok_or(DecodeError(concat!(stringify!($name), " desconhecido")))
            }
        }
    };
}

idl_enum!(
    /// `MediaKeySessionType`.
    SessionType {
        Temporary = "temporary",
        PersistentLicense = "persistent-license",
    }
);

idl_enum!(
    /// `MediaKeyMessageType`.
    MessageType {
        LicenseRequest = "license-request",
        LicenseRenewal = "license-renewal",
        LicenseRelease = "license-release",
        IndividualizationRequest = "individualization-request",
    }
);

idl_enum!(
    /// `MediaKeyStatus`.
    KeyStatus {
        Usable = "usable",
        Expired = "expired",
        Released = "released",
        OutputRestricted = "output-restricted",
        OutputDownscaled = "output-downscaled",
        UsableInFuture = "usable-in-future",
        StatusPending = "status-pending",
        InternalError = "internal-error",
    }
);

idl_enum!(
    /// `MediaKeySessionClosedReason`.
    CloseReason {
        InternalError = "internal-error",
        ClosedByApplication = "closed-by-application",
        ReleaseAcknowledged = "release-acknowledged",
        HardwareContextReset = "hardware-context-reset",
        ResourceEvicted = "resource-evicted",
    }
);

idl_enum!(
    /// Tipo do erro com que a promessa é rejeitada: o nome da
    /// `DOMException` (ou `TypeError`).
    ErrorKind {
        NotSupported = "NotSupportedError",
        InvalidState = "InvalidStateError",
        InvalidAccess = "InvalidAccessError",
        QuotaExceeded = "QuotaExceededError",
        Type = "TypeError",
    }
);

/// Erro de uma operação da EME (vira a rejeição da promessa).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CdmError {
    pub kind: ErrorKind,
    pub message: String,
}

impl CdmError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> CdmError {
        CdmError {
            kind,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for CdmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.kind.as_str(), self.message)
    }
}

impl std::error::Error for CdmError {}

/// Valor com que uma promessa resolve.
#[derive(Clone, Debug, PartialEq)]
pub enum CdmValue {
    None,
    Bool(bool),
    /// Texto: id de sessão (`generateRequest`) ou configuração em JSON
    /// (`requestMediaKeySystemAccess`).
    Text(String),
    Status(KeyStatus),
}

/// Pedido da página ao CDM. `req` casa a resposta com a promessa; `keys`
/// (um `MediaKeys`) e `session` (uma `MediaKeySession`) são números da
/// página, únicos nela.
#[derive(Clone, Debug, PartialEq)]
pub enum CdmRequest {
    /// `navigator.requestMediaKeySystemAccess`: `configs` é a lista de
    /// `MediaKeySystemConfiguration` em JSON. Resolve com a configuração
    /// escolhida (JSON).
    Access {
        req: u32,
        key_system: String,
        configs: String,
    },
    /// `MediaKeySystemAccess.createMediaKeys`.
    CreateKeys {
        req: u32,
        keys: u32,
        key_system: String,
        config: String,
    },
    SetServerCertificate {
        req: u32,
        keys: u32,
        cert: Vec<u8>,
    },
    GetStatusForPolicy {
        req: u32,
        keys: u32,
        min_hdcp_version: Option<String>,
    },
    /// `MediaKeys.createSession` (síncrono na página: sem resposta).
    CreateSession {
        keys: u32,
        session: u32,
        session_type: SessionType,
    },
    GenerateRequest {
        req: u32,
        session: u32,
        init_data_type: String,
        init_data: Vec<u8>,
    },
    Load {
        req: u32,
        session: u32,
        session_id: String,
    },
    Update {
        req: u32,
        session: u32,
        response: Vec<u8>,
    },
    Close {
        req: u32,
        session: u32,
    },
    Remove {
        req: u32,
        session: u32,
    },
    /// O `MediaKeys` foi coletado ou a página fechou.
    DestroyKeys {
        keys: u32,
    },
}

/// Resposta ou evento do CDM para a página.
#[derive(Clone, Debug, PartialEq)]
pub enum CdmReply {
    Done {
        req: u32,
        value: CdmValue,
    },
    Failed {
        req: u32,
        error: CdmError,
    },
    /// Evento `message` da sessão.
    Message {
        session: u32,
        message_type: MessageType,
        data: Vec<u8>,
    },
    /// Novos estados das chaves (`keystatuseschange`) e a validade.
    KeyStatuses {
        session: u32,
        statuses: Vec<(Vec<u8>, KeyStatus)>,
        expiration: f64,
    },
    /// A sessão fechou (promessa `closed`).
    Closed {
        session: u32,
        reason: CloseReason,
    },
}

/// Como uma amostra MSE está cifrada (de `rush_media::cenc`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MseEncryptionMsg {
    /// `cenc`, `cens`, `cbc1` ou `cbcs`.
    pub scheme: [u8; 4],
    pub kid: [u8; 16],
    /// 8 ou 16 bytes.
    pub iv: Vec<u8>,
    /// (bytes em claro, bytes protegidos); vazio = amostra inteira.
    pub subsamples: Vec<(u32, u32)>,
    pub crypt: u8,
    pub skip: u8,
}

/// Subamostras por amostra.
const MAX_SUBSAMPLES: usize = 1 << 14;

pub(crate) fn put_encryption(e: &mut Enc, m: Option<&MseEncryptionMsg>) {
    let Some(m) = m else {
        e.bool(false);
        return;
    };
    e.bool(true);
    for b in m.scheme {
        e.u8(b);
    }
    for b in m.kid {
        e.u8(b);
    }
    e.bytes(&m.iv);
    e.len(m.subsamples.len());
    for &(c, p) in &m.subsamples {
        e.u32(c);
        e.u32(p);
    }
    e.u8(m.crypt);
    e.u8(m.skip);
}

pub(crate) fn get_encryption(d: &mut Dec) -> Result<Option<MseEncryptionMsg>> {
    if !d.bool()? {
        return Ok(None);
    }
    let mut scheme = [0u8; 4];
    for b in &mut scheme {
        *b = d.u8()?;
    }
    if !matches!(&scheme, b"cenc" | b"cens" | b"cbc1" | b"cbcs") {
        return Err(DecodeError("esquema de cifra desconhecido"));
    }
    let mut kid = [0u8; 16];
    for b in &mut kid {
        *b = d.u8()?;
    }
    let iv = d.bytes(16)?.to_vec();
    if iv.len() != 8 && iv.len() != 16 {
        return Err(DecodeError("IV de tamanho inválido"));
    }
    let n = d.count(MAX_SUBSAMPLES, 8)?;
    let mut subsamples = Vec::with_capacity(n);
    for _ in 0..n {
        subsamples.push((d.u32()?, d.u32()?));
    }
    let crypt = d.u8()?;
    let skip = d.u8()?;
    if crypt > 15 || skip > 15 {
        return Err(DecodeError("padrão de cifra inválido"));
    }
    Ok(Some(MseEncryptionMsg {
        scheme,
        kid,
        iv,
        subsamples,
        crypt,
        skip,
    }))
}

pub(crate) fn put_request(e: &mut Enc, r: &CdmRequest) {
    match r {
        CdmRequest::Access {
            req,
            key_system,
            configs,
        } => {
            e.u8(0);
            e.u32(*req);
            e.str(key_system);
            e.str(configs);
        }
        CdmRequest::CreateKeys {
            req,
            keys,
            key_system,
            config,
        } => {
            e.u8(1);
            e.u32(*req);
            e.u32(*keys);
            e.str(key_system);
            e.str(config);
        }
        CdmRequest::SetServerCertificate { req, keys, cert } => {
            e.u8(2);
            e.u32(*req);
            e.u32(*keys);
            e.bytes(cert);
        }
        CdmRequest::GetStatusForPolicy {
            req,
            keys,
            min_hdcp_version,
        } => {
            e.u8(3);
            e.u32(*req);
            e.u32(*keys);
            e.opt_str(min_hdcp_version.as_deref());
        }
        CdmRequest::CreateSession {
            keys,
            session,
            session_type,
        } => {
            e.u8(4);
            e.u32(*keys);
            e.u32(*session);
            e.u8(session_type.code());
        }
        CdmRequest::GenerateRequest {
            req,
            session,
            init_data_type,
            init_data,
        } => {
            e.u8(5);
            e.u32(*req);
            e.u32(*session);
            e.str(init_data_type);
            e.bytes(init_data);
        }
        CdmRequest::Load {
            req,
            session,
            session_id,
        } => {
            e.u8(6);
            e.u32(*req);
            e.u32(*session);
            e.str(session_id);
        }
        CdmRequest::Update {
            req,
            session,
            response,
        } => {
            e.u8(7);
            e.u32(*req);
            e.u32(*session);
            e.bytes(response);
        }
        CdmRequest::Close { req, session } => {
            e.u8(8);
            e.u32(*req);
            e.u32(*session);
        }
        CdmRequest::Remove { req, session } => {
            e.u8(9);
            e.u32(*req);
            e.u32(*session);
        }
        CdmRequest::DestroyKeys { keys } => {
            e.u8(10);
            e.u32(*keys);
        }
    }
}

pub(crate) fn get_request(d: &mut Dec) -> Result<CdmRequest> {
    Ok(match d.u8()? {
        0 => CdmRequest::Access {
            req: d.u32()?,
            key_system: d.str(256)?,
            configs: d.str(MAX_EME_CONFIG)?,
        },
        1 => CdmRequest::CreateKeys {
            req: d.u32()?,
            keys: d.u32()?,
            key_system: d.str(256)?,
            config: d.str(MAX_EME_CONFIG)?,
        },
        2 => CdmRequest::SetServerCertificate {
            req: d.u32()?,
            keys: d.u32()?,
            cert: d.bytes(MAX_EME_BLOB)?.to_vec(),
        },
        3 => CdmRequest::GetStatusForPolicy {
            req: d.u32()?,
            keys: d.u32()?,
            min_hdcp_version: d.opt_str(64)?,
        },
        4 => CdmRequest::CreateSession {
            keys: d.u32()?,
            session: d.u32()?,
            session_type: SessionType::from_code(d.u8()?)?,
        },
        5 => CdmRequest::GenerateRequest {
            req: d.u32()?,
            session: d.u32()?,
            init_data_type: d.str(64)?,
            init_data: d.bytes(MAX_EME_BLOB)?.to_vec(),
        },
        6 => CdmRequest::Load {
            req: d.u32()?,
            session: d.u32()?,
            session_id: d.str(1024)?,
        },
        7 => CdmRequest::Update {
            req: d.u32()?,
            session: d.u32()?,
            response: d.bytes(MAX_EME_BLOB)?.to_vec(),
        },
        8 => CdmRequest::Close {
            req: d.u32()?,
            session: d.u32()?,
        },
        9 => CdmRequest::Remove {
            req: d.u32()?,
            session: d.u32()?,
        },
        10 => CdmRequest::DestroyKeys { keys: d.u32()? },
        _ => return Err(DecodeError("pedido de CDM desconhecido")),
    })
}

pub(crate) fn put_reply(e: &mut Enc, r: &CdmReply) {
    match r {
        CdmReply::Done { req, value } => {
            e.u8(0);
            e.u32(*req);
            match value {
                CdmValue::None => e.u8(0),
                CdmValue::Bool(b) => {
                    e.u8(1);
                    e.bool(*b);
                }
                CdmValue::Text(s) => {
                    e.u8(2);
                    e.str(s);
                }
                CdmValue::Status(s) => {
                    e.u8(3);
                    e.u8(s.code());
                }
            }
        }
        CdmReply::Failed { req, error } => {
            e.u8(1);
            e.u32(*req);
            e.u8(error.kind.code());
            e.str(&error.message);
        }
        CdmReply::Message {
            session,
            message_type,
            data,
        } => {
            e.u8(2);
            e.u32(*session);
            e.u8(message_type.code());
            e.bytes(data);
        }
        CdmReply::KeyStatuses {
            session,
            statuses,
            expiration,
        } => {
            e.u8(3);
            e.u32(*session);
            e.len(statuses.len());
            for (kid, st) in statuses {
                e.bytes(kid);
                e.u8(st.code());
            }
            e.u64(expiration.to_bits());
        }
        CdmReply::Closed { session, reason } => {
            e.u8(4);
            e.u32(*session);
            e.u8(reason.code());
        }
    }
}

pub(crate) fn get_reply(d: &mut Dec) -> Result<CdmReply> {
    Ok(match d.u8()? {
        0 => {
            let req = d.u32()?;
            let value = match d.u8()? {
                0 => CdmValue::None,
                1 => CdmValue::Bool(d.bool()?),
                2 => CdmValue::Text(d.str(MAX_EME_CONFIG)?),
                3 => CdmValue::Status(KeyStatus::from_code(d.u8()?)?),
                _ => return Err(DecodeError("valor de CDM desconhecido")),
            };
            CdmReply::Done { req, value }
        }
        1 => CdmReply::Failed {
            req: d.u32()?,
            error: CdmError {
                kind: ErrorKind::from_code(d.u8()?)?,
                message: d.str(4096)?,
            },
        },
        2 => CdmReply::Message {
            session: d.u32()?,
            message_type: MessageType::from_code(d.u8()?)?,
            data: d.bytes(MAX_EME_BLOB)?.to_vec(),
        },
        3 => {
            let session = d.u32()?;
            let n = d.count(MAX_KEY_STATUSES, 5)?;
            let mut statuses = Vec::with_capacity(n);
            for _ in 0..n {
                let kid = d.bytes(512)?.to_vec();
                statuses.push((kid, KeyStatus::from_code(d.u8()?)?));
            }
            let expiration = f64::from_bits(d.u64()?);
            CdmReply::KeyStatuses {
                session,
                statuses,
                expiration: if expiration.is_finite() {
                    expiration
                } else {
                    f64::NAN
                },
            }
        }
        4 => CdmReply::Closed {
            session: d.u32()?,
            reason: CloseReason::from_code(d.u8()?)?,
        },
        _ => return Err(DecodeError("resposta de CDM desconhecida")),
    })
}
