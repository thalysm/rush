//! `requestMediaKeySystemAccess`: a escolha da configuração (W3C EME
//! § 3.1.1, "Get Supported Configuration" e "Get Supported Capabilities for
//! Audio/Video Type"), sem pedido de consentimento (o Rush não usa
//! identificador distintivo nem estado persistente sem a página pedir).
//!
//! A página manda as `MediaKeySystemConfiguration` em JSON, já com os
//! padrões da WebIDL aplicados; a escolhida volta em JSON.

use crate::text::{parse_json, quote, Json};
use crate::{CdmError, ErrorKind, InitDataType, KeySystem, Registry, SessionType};

/// `MediaKeysRequirement`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Requirement {
    Required,
    Optional,
    NotAllowed,
}

impl Requirement {
    pub fn parse(s: &str) -> Option<Requirement> {
        match s {
            "required" => Some(Requirement::Required),
            "optional" => Some(Requirement::Optional),
            "not-allowed" => Some(Requirement::NotAllowed),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Requirement::Required => "required",
            Requirement::Optional => "optional",
            Requirement::NotAllowed => "not-allowed",
        }
    }
}

/// `MediaKeySystemMediaCapability`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Capability {
    pub content_type: String,
    pub encryption_scheme: Option<String>,
    pub robustness: String,
}

/// `MediaKeySystemConfiguration`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Configuration {
    pub label: String,
    pub init_data_types: Vec<String>,
    pub audio: Vec<Capability>,
    pub video: Vec<Capability>,
    pub distinctive_identifier: Requirement,
    pub persistent_state: Requirement,
    /// `None`: o membro não veio (vale `["temporary"]`).
    pub session_types: Option<Vec<String>>,
}

impl Default for Configuration {
    fn default() -> Self {
        Configuration {
            label: String::new(),
            init_data_types: Vec::new(),
            audio: Vec::new(),
            video: Vec::new(),
            distinctive_identifier: Requirement::Optional,
            persistent_state: Requirement::Optional,
            session_types: None,
        }
    }
}

fn type_error(m: &str) -> CdmError {
    CdmError::new(ErrorKind::Type, m)
}

fn strings(v: Option<&Json>) -> Result<Vec<String>, CdmError> {
    let Some(v) = v else { return Ok(Vec::new()) };
    let a = v.as_arr().ok_or_else(|| type_error("lista esperada"))?;
    a.iter()
        .map(|x| {
            x.as_str()
                .map(str::to_owned)
                .ok_or_else(|| type_error("texto esperado"))
        })
        .collect()
}

fn capabilities(v: Option<&Json>) -> Result<Vec<Capability>, CdmError> {
    let Some(v) = v else { return Ok(Vec::new()) };
    let a = v
        .as_arr()
        .ok_or_else(|| type_error("lista de capacidades esperada"))?;
    a.iter()
        .map(|c| {
            Ok(Capability {
                content_type: c
                    .get("contentType")
                    .and_then(Json::as_str)
                    .unwrap_or("")
                    .to_owned(),
                encryption_scheme: c
                    .get("encryptionScheme")
                    .and_then(Json::as_str)
                    .map(str::to_owned),
                robustness: c
                    .get("robustness")
                    .and_then(Json::as_str)
                    .unwrap_or("")
                    .to_owned(),
            })
        })
        .collect()
}

fn requirement(v: Option<&Json>) -> Result<Requirement, CdmError> {
    match v {
        None => Ok(Requirement::Optional),
        Some(j) => j
            .as_str()
            .and_then(Requirement::parse)
            .ok_or_else(|| type_error("MediaKeysRequirement inválido")),
    }
}

impl Configuration {
    fn from_json(j: &Json) -> Result<Configuration, CdmError> {
        if !matches!(j, Json::Obj(_)) {
            return Err(type_error("configuração não é objeto"));
        }
        Ok(Configuration {
            label: j
                .get("label")
                .and_then(Json::as_str)
                .unwrap_or("")
                .to_owned(),
            init_data_types: strings(j.get("initDataTypes"))?,
            audio: capabilities(j.get("audioCapabilities"))?,
            video: capabilities(j.get("videoCapabilities"))?,
            distinctive_identifier: requirement(j.get("distinctiveIdentifier"))?,
            persistent_state: requirement(j.get("persistentState"))?,
            session_types: match j.get("sessionTypes") {
                None | Some(Json::Null) => None,
                v => Some(strings(v)?),
            },
        })
    }

    /// Uma configuração em JSON.
    pub fn parse(s: &str) -> Result<Configuration, CdmError> {
        Configuration::from_json(&parse_json(s).ok_or_else(|| type_error("JSON inválido"))?)
    }

    /// Lista de configurações em JSON.
    pub fn parse_list(s: &str) -> Result<Vec<Configuration>, CdmError> {
        let j = parse_json(s).ok_or_else(|| type_error("JSON inválido"))?;
        let a = j
            .as_arr()
            .ok_or_else(|| type_error("lista de configurações esperada"))?;
        a.iter().map(Configuration::from_json).collect()
    }

    pub fn to_json(&self) -> String {
        let list = |v: &[String]| v.iter().map(|s| quote(s)).collect::<Vec<_>>().join(",");
        let caps = |v: &[Capability]| {
            v.iter()
                .map(|c| {
                    format!(
                        "{{\"contentType\":{},\"encryptionScheme\":{},\"robustness\":{}}}",
                        quote(&c.content_type),
                        c.encryption_scheme.as_deref().map_or("null".into(), quote),
                        quote(&c.robustness)
                    )
                })
                .collect::<Vec<_>>()
                .join(",")
        };
        let mut s = format!(
            "{{\"label\":{},\"initDataTypes\":[{}],\"audioCapabilities\":[{}],\"videoCapabilities\":[{}],\"distinctiveIdentifier\":{},\"persistentState\":{}",
            quote(&self.label),
            list(&self.init_data_types),
            caps(&self.audio),
            caps(&self.video),
            quote(self.distinctive_identifier.as_str()),
            quote(self.persistent_state.as_str()),
        );
        if let Some(t) = &self.session_types {
            s.push_str(&format!(",\"sessionTypes\":[{}]", list(t)));
        }
        s.push('}');
        s
    }

    /// Tipos de sessão permitidos (o padrão é só `temporary`).
    pub fn allows_session(&self, t: SessionType) -> bool {
        match &self.session_types {
            None => t == SessionType::Temporary,
            Some(v) => v.iter().any(|s| s == t.as_str()),
        }
    }
}

/// "Get Supported Capabilities for Audio/Video Type".
fn supported_capabilities<K: KeySystem + ?Sized>(
    ks: &K,
    caps: &[Capability],
    video: bool,
) -> Option<Vec<Capability>> {
    let mut out = Vec::new();
    for c in caps {
        // `contentType` vazio rejeita a configuração inteira.
        if c.content_type.is_empty() {
            return None;
        }
        if ks.is_type_supported(
            &c.content_type,
            video,
            &c.robustness,
            c.encryption_scheme.as_deref(),
        ) {
            out.push(c.clone());
        }
    }
    (!out.is_empty()).then_some(out)
}

fn requirement_ok(asked: Requirement, has: Requirement) -> bool {
    !matches!(
        (asked, has),
        (Requirement::Required, Requirement::NotAllowed)
            | (Requirement::NotAllowed, Requirement::Required)
    )
}

fn resolve(asked: Requirement, has: Requirement) -> Requirement {
    match asked {
        Requirement::Optional if has == Requirement::Required => Requirement::Required,
        Requirement::Optional => Requirement::NotAllowed,
        r => r,
    }
}

/// "Get Supported Configuration": a configuração acumulada, ou `None`.
pub fn supported_configuration<K: KeySystem + ?Sized>(
    ks: &K,
    cand: &Configuration,
) -> Option<Configuration> {
    let mut acc = Configuration {
        label: cand.label.clone(),
        ..Configuration::default()
    };
    if !cand.init_data_types.is_empty() {
        acc.init_data_types = cand
            .init_data_types
            .iter()
            .filter(|t| InitDataType::parse(t).is_some_and(|t| ks.init_data_types().contains(&t)))
            .cloned()
            .collect();
        if acc.init_data_types.is_empty() {
            return None;
        }
    }
    if !requirement_ok(cand.distinctive_identifier, ks.distinctive_identifier())
        || !requirement_ok(cand.persistent_state, ks.persistent_state())
    {
        return None;
    }
    acc.distinctive_identifier = cand.distinctive_identifier;
    acc.persistent_state = cand.persistent_state;
    let types = cand
        .session_types
        .clone()
        .unwrap_or_else(|| vec![SessionType::Temporary.as_str().to_owned()]);
    for t in &types {
        let st = SessionType::parse(t)?;
        if !ks.session_types().contains(&st) {
            return None;
        }
        if st == SessionType::PersistentLicense {
            if acc.persistent_state == Requirement::NotAllowed {
                return None;
            }
            acc.persistent_state = Requirement::Required;
        }
    }
    acc.session_types = Some(types);
    if cand.video.is_empty() && cand.audio.is_empty() {
        return None;
    }
    if !cand.video.is_empty() {
        acc.video = supported_capabilities(ks, &cand.video, true)?;
    }
    if !cand.audio.is_empty() {
        acc.audio = supported_capabilities(ks, &cand.audio, false)?;
    }
    acc.distinctive_identifier = resolve(acc.distinctive_identifier, ks.distinctive_identifier());
    acc.persistent_state = resolve(acc.persistent_state, ks.persistent_state());
    Some(acc)
}

fn not_supported() -> CdmError {
    CdmError::new(
        ErrorKind::NotSupported,
        "Unsupported keySystem or supportedConfigurations.",
    )
}

impl Registry {
    /// `requestMediaKeySystemAccess`: a primeira configuração suportada.
    /// Key system desconhecido ou nenhuma configuração: `NotSupportedError`.
    pub fn request_access(
        &self,
        key_system: &str,
        configs: &[Configuration],
    ) -> Result<Configuration, CdmError> {
        let ks = self.get(key_system).ok_or_else(not_supported)?;
        configs
            .iter()
            .find_map(|c| ks.supported_configuration(c))
            .ok_or_else(not_supported)
    }
}
