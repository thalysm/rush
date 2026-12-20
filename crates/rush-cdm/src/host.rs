//! O lado do processo do navegador: atende os pedidos de EME de uma página
//! ([`CdmRequest`]) e devolve respostas e eventos ([`CdmReply`]).
//!
//! Cada `MediaKeys` da página vira uma instância de [`Cdm`] compartilhada
//! ([`SharedCdm`]): o player de um elemento com `setMediaKeys` pega a mesma
//! instância por [`CdmHost::instance`] para decifrar (ou, no caminho
//! protegido, para entregar ao pipeline do sistema).
//!
//! Os números de `MediaKeys` e de sessão vêm da página (não confiável):
//! tudo é conferido, e há teto de instâncias e de sessões.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use rush_ipc::eme::{CdmReply, CdmRequest, CdmValue};

use crate::access::Configuration;
use crate::{
    Answer, Cdm, CdmError, CdmEvent, ErrorKind, InitDataType, MediaPath, Notify, Registry, Reply,
};

/// Uma instância de CDM usada pelo host e pelos players.
pub type SharedCdm = Arc<Mutex<Box<dyn Cdm>>>;

/// `MediaKeys` por página.
const MAX_KEYS: usize = 64;
/// Sessões por página.
const MAX_SESSIONS: usize = 1024;

/// Os CDMs de uma página.
pub struct CdmHost {
    registry: Registry,
    keys: HashMap<u32, SharedCdm>,
    /// Sessão → `MediaKeys` dela.
    sessions: HashMap<u32, u32>,
    /// Passado a cada CDM novo ([`Cdm::set_notify`]).
    notify: Option<Notify>,
}

fn failed(req: u32, error: CdmError) -> CdmReply {
    CdmReply::Failed { req, error }
}

fn invalid_access(m: &str) -> CdmError {
    CdmError::new(ErrorKind::InvalidAccess, m)
}

impl CdmHost {
    pub fn new(registry: Registry) -> CdmHost {
        CdmHost {
            registry,
            keys: HashMap::new(),
            sessions: HashMap::new(),
            notify: None,
        }
    }

    /// Quem avisar quando um CDM tiver eventos fora de um pedido (o dono
    /// então chama [`CdmHost::poll`] e manda as respostas à página). Vale
    /// para os `MediaKeys` criados depois.
    pub fn set_notify(&mut self, notify: Notify) {
        self.notify = Some(notify);
    }

    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    /// A instância de um `MediaKeys` (para o player).
    pub fn instance(&self, keys: u32) -> Option<SharedCdm> {
        self.keys.get(&keys).cloned()
    }

    fn session_cdm(&self, session: u32) -> Result<SharedCdm, CdmError> {
        self.sessions
            .get(&session)
            .and_then(|k| self.keys.get(k))
            .cloned()
            .ok_or_else(|| CdmError::new(ErrorKind::InvalidState, "sessão desconhecida"))
    }

    fn keys_cdm(&self, keys: u32) -> Result<SharedCdm, CdmError> {
        self.keys
            .get(&keys)
            .cloned()
            .ok_or_else(|| invalid_access("MediaKeys desconhecido"))
    }

    /// Atende um pedido; devolve a resposta (se houver) seguida dos eventos
    /// que ele gerou.
    pub fn handle(&mut self, req: CdmRequest) -> Vec<CdmReply> {
        let mut out = Vec::new();
        let touched = match req {
            CdmRequest::Access {
                req,
                key_system,
                configs,
            } => {
                out.push(
                    match Configuration::parse_list(&configs)
                        .and_then(|c| self.registry.request_access(&key_system, &c))
                    {
                        Ok(c) => CdmReply::Done {
                            req,
                            value: CdmValue::Text(c.to_json()),
                        },
                        Err(e) => failed(req, e),
                    },
                );
                None
            }
            CdmRequest::CreateKeys {
                req,
                keys,
                key_system,
                config,
            } => {
                let r = (|| {
                    if self.keys.len() >= MAX_KEYS || self.keys.contains_key(&keys) {
                        return Err(CdmError::new(ErrorKind::QuotaExceeded, "MediaKeys demais"));
                    }
                    let ks = self.registry.get(&key_system).ok_or_else(|| {
                        CdmError::new(ErrorKind::NotSupported, "key system indisponível")
                    })?;
                    let mut cdm = ks.create(&Configuration::parse(&config)?)?;
                    if let Some(n) = &self.notify {
                        cdm.set_notify(Arc::clone(n));
                    }
                    let path = cdm.path();
                    self.keys.insert(keys, Arc::new(Mutex::new(cdm)));
                    Ok(path)
                })();
                out.push(match r {
                    // A página fica sabendo do caminho: com `protected`, o
                    // MSE do elemento manda os segmentos inteiros para o
                    // pipeline do sistema em vez de demuxar aqui.
                    Ok(path) => CdmReply::Done {
                        req,
                        value: CdmValue::Text(
                            match path {
                                MediaPath::Decrypt => "decrypt",
                                MediaPath::Protected => "protected",
                            }
                            .into(),
                        ),
                    },
                    Err(e) => failed(req, e),
                });
                None
            }
            CdmRequest::SetServerCertificate { req, keys, cert } => {
                let r = self
                    .keys_cdm(keys)
                    .and_then(|c| lock(&c).set_server_certificate(&cert, req));
                out.extend(settle(req, r, CdmValue::Bool));
                Some(keys)
            }
            CdmRequest::GetStatusForPolicy {
                req,
                keys,
                min_hdcp_version,
            } => {
                let r = self
                    .keys_cdm(keys)
                    .and_then(|c| lock(&c).get_status_for_policy(min_hdcp_version.as_deref()));
                out.push(match r {
                    Ok(s) => CdmReply::Done {
                        req,
                        value: CdmValue::Status(s),
                    },
                    Err(e) => failed(req, e),
                });
                None
            }
            CdmRequest::CreateSession {
                keys,
                session,
                session_type,
            } => {
                // Sem promessa: um erro aqui aparece no generateRequest.
                if self.sessions.len() < MAX_SESSIONS && !self.sessions.contains_key(&session) {
                    if let Ok(c) = self.keys_cdm(keys) {
                        if lock(&c).create_session(session, session_type).is_ok() {
                            self.sessions.insert(session, keys);
                        }
                    }
                }
                None
            }
            CdmRequest::GenerateRequest {
                req,
                session,
                init_data_type,
                init_data,
            } => {
                let r = self.session_cdm(session).and_then(|c| {
                    let t = InitDataType::parse(&init_data_type).ok_or_else(|| {
                        CdmError::new(
                            ErrorKind::NotSupported,
                            "tipo de dados de inicialização não suportado",
                        )
                    })?;
                    lock(&c).generate_request(session, t, &init_data, req)
                });
                out.extend(settle(req, r, CdmValue::Text));
                self.sessions.get(&session).copied()
            }
            CdmRequest::Load {
                req,
                session,
                session_id,
            } => {
                let r = self
                    .session_cdm(session)
                    .and_then(|c| lock(&c).load(session, &session_id, req));
                out.extend(settle(req, r, CdmValue::Bool));
                self.sessions.get(&session).copied()
            }
            CdmRequest::Update {
                req,
                session,
                response,
            } => {
                let r = self
                    .session_cdm(session)
                    .and_then(|c| lock(&c).update(session, &response, req));
                out.extend(settle(req, r, |()| CdmValue::None));
                self.sessions.get(&session).copied()
            }
            CdmRequest::Close { req, session } => {
                let r = self
                    .session_cdm(session)
                    .and_then(|c| lock(&c).close(session, req));
                out.extend(settle(req, r, |()| CdmValue::None));
                self.sessions.get(&session).copied()
            }
            CdmRequest::Remove { req, session } => {
                let r = self
                    .session_cdm(session)
                    .and_then(|c| lock(&c).remove(session, req));
                out.extend(settle(req, r, |()| CdmValue::None));
                self.sessions.get(&session).copied()
            }
            CdmRequest::DestroyKeys { keys } => {
                self.keys.remove(&keys);
                self.sessions.retain(|_, k| *k != keys);
                None
            }
        };
        if let Some(keys) = touched {
            if let Some(c) = self.keys.get(&keys) {
                out.extend(replies(&mut **lock(c)));
            }
        }
        out
    }

    /// Eventos que os CDMs produziram por conta própria (fora de um
    /// pedido): renovações, expiração, mensagens assíncronas do sistema.
    pub fn poll(&mut self) -> Vec<CdmReply> {
        let mut out = Vec::new();
        for c in self.keys.values() {
            out.extend(replies(&mut **lock(c)));
        }
        out
    }
}

/// A resposta de uma operação com promessa: já resolvida, rejeitada, ou
/// nada por enquanto ([`Answer::Later`]: vem um [`CdmEvent::Settled`]).
fn settle<T>(req: u32, r: Reply<T>, value: impl FnOnce(T) -> CdmValue) -> Option<CdmReply> {
    match r {
        Ok(Answer::Now(v)) => Some(CdmReply::Done {
            req,
            value: value(v),
        }),
        Ok(Answer::Later) => None,
        Err(e) => Some(failed(req, e)),
    }
}

/// Trava a instância mesmo que um player tenha entrado em pânico com ela.
pub fn lock(c: &SharedCdm) -> std::sync::MutexGuard<'_, Box<dyn Cdm>> {
    c.lock().unwrap_or_else(|e| e.into_inner())
}

/// Os eventos pendentes de um CDM, como respostas para a página.
fn replies(cdm: &mut dyn Cdm) -> Vec<CdmReply> {
    cdm.take_events()
        .into_iter()
        .map(|e| match e {
            CdmEvent::Message {
                session,
                message_type,
                data,
            } => CdmReply::Message {
                session,
                message_type,
                data,
            },
            CdmEvent::KeyStatusesChanged { session } => CdmReply::KeyStatuses {
                session,
                statuses: cdm.key_statuses(session),
                expiration: cdm.expiration(session),
            },
            CdmEvent::Closed { session, reason } => CdmReply::Closed { session, reason },
            CdmEvent::Settled { req, result } => match result {
                Ok(value) => CdmReply::Done { req, value },
                Err(error) => CdmReply::Failed { req, error },
            },
        })
        .collect()
}
