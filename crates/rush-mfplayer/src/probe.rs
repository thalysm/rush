//! Sondagem: o que o PlayReady desta máquina consegue tocar, com qual
//! robustez.
//!
//! Para cada codec, pede acesso ao sistema de chaves com a robustez
//! exigida, como o EME faria:
//!
//! - SL3000: `com.microsoft.playready.recommendation.3000` com robustez
//!   `"3000"` (o sistema só aceita se a GPU decifra e decodifica aquele
//!   codec no hardware);
//! - SL2000: `com.microsoft.playready.recommendation` com robustez `"2000"`.
//!
//! O `IMFContentDecryptionModuleFactory::IsTypeSupported` não serve para
//! isso: nesta versão do Windows ele responde "sim" até para `text/plain`.
//! Também não serve perguntar ao D3D11 (`GetContentProtectionCaps`): numa
//! RTX 3050 que toca SL3000 ele não marca `HARDWARE` para AES-128 CTR. A
//! resposta que vale é a do próprio sistema de chaves. O relatório traz
//! ainda se o MSE do sistema aceita o tipo.

use windows::core::{Interface, HSTRING};
use windows::Win32::Media::MediaFoundation::*;

use crate::cdm::{
    request_access, CdmConfig, MediaCapability, Robustness, PLAYREADY, PLAYREADY_HARDWARE,
};
use crate::com::ensure_com;

/// Codecs sondados: (nome curto, tipo com codecs, é vídeo).
pub const PROBED: &[(&str, &str, bool)] = &[
    ("avc1", "video/mp4;codecs=\"avc1.640028\"", true),
    ("hev1", "video/mp4;codecs=\"hev1.1.6.L120.90\"", true),
    ("hvc1", "video/mp4;codecs=\"hvc1.2.4.L153.B0\"", true),
    ("vp09", "video/mp4;codecs=\"vp09.00.40.08\"", true),
    ("av01", "video/mp4;codecs=\"av01.0.08M.08\"", true),
    ("mp4a", "audio/mp4;codecs=\"mp4a.40.2\"", false),
    ("ec-3", "audio/mp4;codecs=\"ec-3\"", false),
];

/// Uma linha do relatório.
#[derive(Clone, Debug)]
pub struct CodecSupport {
    pub codec: &'static str,
    pub content_type: &'static str,
    pub video: bool,
    pub sl2000: bool,
    pub sl3000: bool,
    /// O MSE do Media Engine aceita o tipo (sem DRM).
    pub mse: bool,
}

impl CodecSupport {
    /// A melhor robustez para o codec.
    pub fn best(&self) -> Option<Robustness> {
        if self.sl3000 {
            Some(Robustness::Hardware3000)
        } else if self.sl2000 {
            Some(Robustness::Software2000)
        } else {
            None
        }
    }
}

/// Relatório da sondagem.
#[derive(Clone, Debug)]
pub struct ProbeReport {
    /// A fábrica de CDM do Media Engine existe (`IMFMediaEngineClassFactory4`).
    pub cdm_factory: bool,
    pub codecs: Vec<CodecSupport>,
}

impl ProbeReport {
    /// A melhor robustez para H.264 (a que importa na maioria dos serviços).
    pub fn best_avc(&self) -> Option<Robustness> {
        self.codecs
            .iter()
            .find(|c| c.codec == "avc1")
            .and_then(|c| c.best())
    }

    /// Algum codec com PlayReady.
    pub fn playready(&self) -> bool {
        self.codecs.iter().any(|c| c.sl2000 || c.sl3000)
    }
}

fn accepts(key_system: &str, content_type: &str, video: bool, robustness: Robustness) -> bool {
    let cap = MediaCapability::new(content_type, robustness.as_str());
    let config = CdmConfig {
        audio: if video { Vec::new() } else { vec![cap.clone()] },
        video: if video { vec![cap] } else { Vec::new() },
        ..CdmConfig::default()
    };
    request_access(key_system, &[config])
        .map(|a| a.robustness == robustness)
        .unwrap_or(false)
}

fn cdm_factory() -> bool {
    ensure_com();
    if crate::com::mf_startup().is_err() {
        return false;
    }
    // SAFETY: CLSID constante; saída local adotada só em sucesso.
    unsafe {
        let Ok(f) = windows::Win32::System::Com::CoCreateInstance::<_, IMFMediaEngineClassFactory>(
            &CLSID_MFMediaEngineClassFactory,
            None,
            windows::Win32::System::Com::CLSCTX_INPROC_SERVER,
        ) else {
            return false;
        };
        let Ok(f4) = f.cast::<IMFMediaEngineClassFactory4>() else {
            return false;
        };
        let mut p = std::ptr::null_mut();
        let ok = f4
            .CreateContentDecryptionModuleFactory(
                &HSTRING::from(PLAYREADY),
                &IMFContentDecryptionModuleFactory::IID,
                &mut p,
            )
            .is_ok()
            && !p.is_null();
        if ok {
            drop(IMFContentDecryptionModuleFactory::from_raw(p));
        }
        ok
    }
}

/// Sonda a máquina (bloqueia alguns décimos de segundo).
pub fn probe() -> ProbeReport {
    ensure_com();
    let codecs = PROBED
        .iter()
        .map(|&(codec, content_type, video)| CodecSupport {
            codec,
            content_type,
            video,
            sl3000: accepts(
                PLAYREADY_HARDWARE,
                content_type,
                video,
                Robustness::Hardware3000,
            ),
            sl2000: accepts(PLAYREADY, content_type, video, Robustness::Software2000),
            mse: crate::player::mse_type_supported(content_type),
        })
        .collect();
    ProbeReport {
        cdm_factory: cdm_factory(),
        codecs,
    }
}
