//! Dados de inicialização (registro "EME Initialization Data Format"):
//! os KIDs de `cenc` (caixas `pssh`), `keyids` (JSON) e `webm` (um KID).

use rush_media::cenc::{parse_pssh_list, COMMON_SYSTEM_ID};

use crate::text::{b64url_decode, b64url_encode, parse_json, quote};
use crate::{CdmError, ErrorKind, InitDataType};

/// Maior KID aceito (bytes).
pub const MAX_KID: usize = 512;
/// Mais KIDs que um pedido de licença pode listar.
pub const MAX_KIDS: usize = 64;

fn type_error(m: &str) -> CdmError {
    CdmError::new(ErrorKind::Type, m)
}

/// KIDs dos dados de inicialização, sem repetição, na ordem em que vêm.
///
/// `cenc`: os KIDs dos `pssh` versão 1 com o SystemID comum
/// (`1077efec-c0b2-4d02-ace3-3c1e52e2fb4b`), como pede o Clear Key. Dados
/// malformados são `TypeError`; sem `pssh` comum é `NotSupportedError`.
pub fn key_ids(t: InitDataType, data: &[u8]) -> Result<Vec<Vec<u8>>, CdmError> {
    let mut kids: Vec<Vec<u8>> = Vec::new();
    let mut push = |k: Vec<u8>| -> Result<(), CdmError> {
        if k.is_empty() || k.len() > MAX_KID {
            return Err(type_error("KID de tamanho inválido"));
        }
        if !kids.contains(&k) {
            if kids.len() >= MAX_KIDS {
                return Err(type_error("KIDs demais"));
            }
            kids.push(k);
        }
        Ok(())
    };
    match t {
        InitDataType::Cenc => {
            let list = parse_pssh_list(data).map_err(|_| type_error("dados 'cenc' inválidos"))?;
            for p in list.iter().filter(|p| p.system_id == COMMON_SYSTEM_ID) {
                for k in &p.kids {
                    push(k.to_vec())?;
                }
            }
            if kids.is_empty() {
                return Err(CdmError::new(
                    ErrorKind::NotSupported,
                    "nenhum pssh com o SystemID comum e KIDs",
                ));
            }
        }
        InitDataType::Keyids => {
            let s = std::str::from_utf8(data)
                .map_err(|_| type_error("dados 'keyids' não são UTF-8"))?;
            let j = parse_json(s).ok_or_else(|| type_error("dados 'keyids' não são JSON"))?;
            let list = j
                .get("kids")
                .and_then(|k| k.as_arr())
                .ok_or_else(|| type_error("dados 'keyids' sem a lista 'kids'"))?;
            for k in list {
                let b = k
                    .as_str()
                    .and_then(b64url_decode)
                    .ok_or_else(|| type_error("KID em 'keyids' não é base64url"))?;
                push(b)?;
            }
            if kids.is_empty() {
                return Err(type_error("lista 'kids' vazia"));
            }
        }
        InitDataType::Webm => push(data.to_vec())?,
    }
    Ok(kids)
}

/// `{"kids":["..."]}`: os dados `keyids` (também a mensagem de liberação
/// do Clear Key, com o tipo da sessão quando `session_type` vem).
pub fn keyids_json(kids: &[Vec<u8>], session_type: Option<&str>) -> Vec<u8> {
    let list: Vec<String> = kids.iter().map(|k| quote(&b64url_encode(k))).collect();
    let mut s = format!("{{\"kids\":[{}]", list.join(","));
    if let Some(t) = session_type {
        s.push_str(",\"type\":");
        s.push_str(&quote(t));
    }
    s.push('}');
    s.into_bytes()
}
