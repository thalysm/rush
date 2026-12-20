//! Adaptador de mídia protegida: PlayReady e Media Engine do Windows.
//!
//! Fica na borda (ADR 0002). É o "caminho protegido" do EME no Rush: o
//! pipeline inteiro de mídia (demux, decifragem, decodificação e
//! apresentação) é do sistema; o Rush só repassa licenças e segmentos MSE,
//! e posiciona a imagem. Os quadros decifrados nunca chegam à memória do
//! processo.
//!
//! - [`probe`]: o que esta máquina toca e com qual robustez (SL2000/SL3000).
//! - [`request_access`] + [`Cdm`]: `requestMediaKeySystemAccess`,
//!   `MediaKeys` e `MediaKeySession` do PlayReady.
//! - [`ProtectedPlayer`]: `HTMLMediaElement` + `MediaSource` +
//!   `SourceBuffer` sobre o Media Engine com MSE nativo, numa thread
//!   própria.
//! - [`OverlayHost`]: a imagem do player num visual do DirectComposition
//!   por cima da janela, no retângulo do `<video>`.
//!
//! Fora do Windows não há caminho protegido: [`available`] é `false`.

#[cfg(windows)]
mod cdm;
#[cfg(windows)]
mod com;
#[cfg(windows)]
mod d3d;
#[cfg(windows)]
mod overlay;
#[cfg(windows)]
mod player;
#[cfg(windows)]
mod probe;

#[cfg(windows)]
pub use cdm::{
    base64_decode, default_store_dir, guid_bytes_to_uuid, is_playready, playready_challenge,
    request_access, Access, Cdm, CdmConfig, CdmError, CdmEvent, DomError, KeyStatus,
    KeyStatusEntry, MediaCapability, MessageType, PromiseId, Requirement, Robustness, SessionId,
    SessionType, PLAYREADY, PLAYREADY_HARDWARE,
};
#[cfg(windows)]
pub use overlay::{OverlayHost, OverlayId, Placement};
#[cfg(windows)]
pub use player::{
    mse_type_supported, BufferId, BufferState, MseError, PlayerConfig, PlayerControl, PlayerEvent,
    PlayerState, ProtectedPlayer, SurfaceHandle,
};
#[cfg(windows)]
pub use probe::{probe, CodecSupport, ProbeReport, PROBED};

/// Se há caminho protegido nesta plataforma (o PlayReady ainda pode faltar:
/// ver [`probe`]).
pub fn available() -> bool {
    cfg!(windows)
}
