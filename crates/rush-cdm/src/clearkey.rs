//! `org.w3.clearkey` (W3C EME § 9.1): chaves em claro, entregues pela
//! página numa licença JWK.
//!
//! - Pedido de licença: `{"kids":["<KID base64url>",...],"type":"temporary"}`
//!   (evento `message`, tipo `license-request`).
//! - Licença (`update`): `{"keys":[{"kty":"oct","k":"<chave>","kid":"<KID>"}]}`,
//!   chaves AES-128 em base64url.
//! - Dados de inicialização: `cenc` (`pssh` com o SystemID comum), `keyids`
//!   e `webm`.
//! - Decifragem `cenc` (AES-128-CTR) e `cbcs` (AES-128-CBC com padrão) pela
//!   CNG do Windows ([`crate::aes`]).
//!
//! Só sessões `temporary` (como o Clear Key do Chrome): o Clear Key não
//! guarda nada em disco, então `persistent-license` não é anunciado e
//! `persistentState: "required"` não casa.

use std::any::Any;
use std::collections::HashMap;

use rush_media::cenc::SampleEncryption;

use crate::aes::Key;
use crate::initdata::{key_ids, keyids_json, MAX_KID};
use crate::text::{b64url_decode, parse_json, Json};
use crate::{
    decrypt, Answer, Cdm, CdmError, CdmEvent, CloseReason, Configuration, DecryptError, ErrorKind,
    InitDataType, KeyStatus, KeySystem, MediaPath, MessageType, Reply, Requirement, SessionType,
};

pub const KEY_SYSTEM: &str = "org.w3.clearkey";

/// Versões de HDCP que a política da EME conhece.
const HDCP_VERSIONS: &[&str] = &[
    "1.0", "1.1", "1.2", "1.3", "1.4", "2.0", "2.1", "2.2", "2.3",
];

/// O key system Clear Key.
pub struct ClearKeySystem;

impl KeySystem for ClearKeySystem {
    fn name(&self) -> &str {
        KEY_SYSTEM
    }

    fn path(&self) -> MediaPath {
        MediaPath::Decrypt
    }

    fn init_data_types(&self) -> &[InitDataType] {
        &[InitDataType::Cenc, InitDataType::Keyids, InitDataType::Webm]
    }

    fn session_types(&self) -> &[SessionType] {
        &[SessionType::Temporary]
    }

    fn distinctive_identifier(&self) -> Requirement {
        Requirement::NotAllowed
    }

    fn persistent_state(&self) -> Requirement {
        Requirement::NotAllowed
    }

    fn is_type_supported(
        &self,
        content_type: &str,
        video: bool,
        robustness: &str,
        encryption_scheme: Option<&str>,
    ) -> bool {
        // Sem robustez nenhuma (é tudo em software) e só os esquemas que o
        // Clear Key decifra; o codec tem de ser um que o Rush toca.
        robustness.is_empty()
            && matches!(encryption_scheme, None | Some("cenc" | "cbcs" | "cbcs-1-9"))
            && rush_media::codecs::eme_supported(content_type, video)
    }

    fn create(&self, _config: &Configuration) -> Result<Box<dyn Cdm>, CdmError> {
        Ok(Box::new(ClearKeyCdm::default()))
    }
}

struct Session {
    session_type: SessionType,
    /// `sessionId`, depois do `generateRequest`.
    id: Option<String>,
    statuses: Vec<(Vec<u8>, KeyStatus)>,
    closed: bool,
}

struct KeyEntry {
    session: u32,
    kid: Vec<u8>,
    aes: Key,
}

/// Uma instância do Clear Key (um `MediaKeys`).
#[derive(Default)]
pub struct ClearKeyCdm {
    sessions: HashMap<u32, Session>,
    /// Chaves de todas as sessões; a mais nova vale.
    keys: Vec<KeyEntry>,
    next_id: u32,
    events: Vec<CdmEvent>,
}

fn invalid_state(m: &str) -> CdmError {
    CdmError::new(ErrorKind::InvalidState, m)
}

fn type_error(m: &str) -> CdmError {
    CdmError::new(ErrorKind::Type, m)
}

impl ClearKeyCdm {
    fn open(&self, session: u32) -> Result<&Session, CdmError> {
        match self.sessions.get(&session) {
            Some(s) if !s.closed => Ok(s),
            Some(_) => Err(invalid_state("sessão fechada")),
            None => Err(invalid_state("sessão desconhecida")),
        }
    }

    fn callable(&self, session: u32) -> Result<(), CdmError> {
        if self.open(session)?.id.is_none() {
            return Err(invalid_state("sessão sem generateRequest"));
        }
        Ok(())
    }

    fn find(&self, kid: &[u8]) -> Option<&KeyEntry> {
        self.keys.iter().rev().find(|k| k.kid == kid)
    }
}

/// Par (KID, chave AES-128) de uma licença.
type LicenseKey = (Vec<u8>, [u8; 16]);

/// Lê a licença JWK.
fn parse_license(response: &[u8]) -> Result<Vec<LicenseKey>, CdmError> {
    let s = std::str::from_utf8(response).map_err(|_| type_error("licença não é UTF-8"))?;
    let j = parse_json(s).ok_or_else(|| type_error("licença não é JSON"))?;
    let list = j
        .get("keys")
        .and_then(Json::as_arr)
        .ok_or_else(|| type_error("licença sem a lista 'keys'"))?;
    if list.is_empty() {
        return Err(type_error("licença sem chaves"));
    }
    let mut out = Vec::with_capacity(list.len());
    for k in list {
        if k.get("kty").and_then(Json::as_str) != Some("oct") {
            return Err(type_error("chave JWK sem \"kty\":\"oct\""));
        }
        let key = k
            .get("k")
            .and_then(Json::as_str)
            .and_then(b64url_decode)
            .ok_or_else(|| type_error("chave JWK sem 'k' em base64url"))?;
        let key: [u8; 16] = key
            .try_into()
            .map_err(|_| type_error("a chave não tem 128 bits"))?;
        let kid = k
            .get("kid")
            .and_then(Json::as_str)
            .and_then(b64url_decode)
            .filter(|k| !k.is_empty() && k.len() <= MAX_KID)
            .ok_or_else(|| type_error("chave JWK sem 'kid' em base64url"))?;
        out.push((kid, key));
    }
    Ok(out)
}

/// As operações do Clear Key (todas resolvem na hora).
impl ClearKeyCdm {
    fn op_generate_request(
        &mut self,
        session: u32,
        init_data_type: InitDataType,
        init_data: &[u8],
    ) -> Result<String, CdmError> {
        if self.open(session)?.id.is_some() {
            return Err(invalid_state("generateRequest já foi chamado"));
        }
        let kids = key_ids(init_data_type, init_data)?;
        self.next_id += 1;
        let id = self.next_id.to_string();
        let Some(s) = self.sessions.get_mut(&session) else {
            return Err(invalid_state("sessão desconhecida"));
        };
        s.id = Some(id.clone());
        let message = keyids_json(&kids, Some(s.session_type.as_str()));
        self.events.push(CdmEvent::Message {
            session,
            message_type: MessageType::LicenseRequest,
            data: message,
        });
        Ok(id)
    }

    fn op_update(&mut self, session: u32, response: &[u8]) -> Result<(), CdmError> {
        self.callable(session)?;
        let license = parse_license(response)?;
        let mut fresh = Vec::with_capacity(license.len());
        for (kid, key) in license {
            let aes = Key::new(&key)
                .ok_or_else(|| CdmError::new(ErrorKind::InvalidState, "CNG indisponível"))?;
            fresh.push(KeyEntry { session, kid, aes });
        }
        let Some(s) = self.sessions.get_mut(&session) else {
            return Err(invalid_state("sessão desconhecida"));
        };
        for k in &fresh {
            match s.statuses.iter_mut().find(|(id, _)| *id == k.kid) {
                Some(e) => e.1 = KeyStatus::Usable,
                None => s.statuses.push((k.kid.clone(), KeyStatus::Usable)),
            }
        }
        self.keys
            .retain(|e| !(e.session == session && fresh.iter().any(|f| f.kid == e.kid)));
        self.keys.extend(fresh);
        self.events.push(CdmEvent::KeyStatusesChanged { session });
        Ok(())
    }

    fn op_close(&mut self, session: u32) -> Result<(), CdmError> {
        let Some(s) = self.sessions.get_mut(&session) else {
            return Err(invalid_state("sessão desconhecida"));
        };
        if s.closed {
            return Ok(());
        }
        s.closed = true;
        let had = !s.statuses.is_empty();
        s.statuses.clear();
        self.keys.retain(|k| k.session != session);
        if had {
            self.events.push(CdmEvent::KeyStatusesChanged { session });
        }
        self.events.push(CdmEvent::Closed {
            session,
            reason: CloseReason::ClosedByApplication,
        });
        Ok(())
    }

    fn op_remove(&mut self, session: u32) -> Result<(), CdmError> {
        self.callable(session)?;
        self.keys.retain(|k| k.session != session);
        if let Some(s) = self.sessions.get_mut(&session) {
            for st in &mut s.statuses {
                st.1 = KeyStatus::Released;
            }
        }
        self.events.push(CdmEvent::KeyStatusesChanged { session });
        Ok(())
    }
}

impl Cdm for ClearKeyCdm {
    fn key_system(&self) -> &str {
        KEY_SYSTEM
    }

    fn path(&self) -> MediaPath {
        MediaPath::Decrypt
    }

    fn set_server_certificate(&mut self, _cert: &[u8], _req: u32) -> Reply<bool> {
        Ok(Answer::Now(false))
    }

    fn get_status_for_policy(&self, min_hdcp_version: Option<&str>) -> Result<KeyStatus, CdmError> {
        match min_hdcp_version {
            None | Some("") => Ok(KeyStatus::Usable),
            // A saída do Clear Key não tem proteção nenhuma: qualquer HDCP
            // exigido não é garantido.
            Some(v) if HDCP_VERSIONS.contains(&v) => Ok(KeyStatus::OutputRestricted),
            Some(_) => Err(type_error("minHdcpVersion desconhecida")),
        }
    }

    fn create_session(&mut self, session: u32, session_type: SessionType) -> Result<(), CdmError> {
        if session_type != SessionType::Temporary {
            return Err(CdmError::new(
                ErrorKind::NotSupported,
                "o Clear Key só cria sessões temporárias",
            ));
        }
        if self.sessions.contains_key(&session) {
            return Err(invalid_state("sessão já existe"));
        }
        self.sessions.insert(
            session,
            Session {
                session_type,
                id: None,
                statuses: Vec::new(),
                closed: false,
            },
        );
        Ok(())
    }

    fn generate_request(
        &mut self,
        session: u32,
        init_data_type: InitDataType,
        init_data: &[u8],
        _req: u32,
    ) -> Reply<String> {
        self.op_generate_request(session, init_data_type, init_data)
            .map(Answer::Now)
    }

    fn load(&mut self, _session: u32, _session_id: &str, _req: u32) -> Reply<bool> {
        Err(CdmError::new(
            ErrorKind::NotSupported,
            "o Clear Key não tem sessões persistentes",
        ))
    }

    fn update(&mut self, session: u32, response: &[u8], _req: u32) -> Reply<()> {
        self.op_update(session, response).map(Answer::Now)
    }

    fn close(&mut self, session: u32, _req: u32) -> Reply<()> {
        self.op_close(session).map(Answer::Now)
    }

    fn remove(&mut self, session: u32, _req: u32) -> Reply<()> {
        self.op_remove(session).map(Answer::Now)
    }

    fn key_statuses(&self, session: u32) -> Vec<(Vec<u8>, KeyStatus)> {
        self.sessions
            .get(&session)
            .map(|s| s.statuses.clone())
            .unwrap_or_default()
    }

    fn take_events(&mut self) -> Vec<CdmEvent> {
        std::mem::take(&mut self.events)
    }

    fn has_key(&self, kid: &[u8; 16]) -> bool {
        self.find(kid).is_some()
    }

    fn decrypt(&self, enc: &SampleEncryption, data: &mut [u8]) -> Result<(), DecryptError> {
        let k = self.find(&enc.kid).ok_or(DecryptError::NoKey)?;
        decrypt::decrypt_sample(&k.aes, enc, data)
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}
