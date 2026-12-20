//! Som de uma aba: silenciar de verdade e saber se ela está tocando.
//!
//! A mídia toca no processo do navegador (`media.rs`, `mse_player.rs`),
//! um player por elemento. Este estado é compartilhado entre os players de
//! um renderer e a janela: a janela liga `muted` (menu da aba, ícone de
//! alto-falante) e os players zeram o volume na hora; os players contam
//! quem está tocando e a janela mostra o ícone de som na aba.
//!
//! Também guarda a última entrada da pessoa na página, para a regra de
//! reprodução automática: com "reprodução automática" bloqueada para o
//! site, só toca o que começou logo depois de um clique ou tecla.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// Janela de "gesto da pessoa" para começar a tocar (ms).
pub const GESTURE_MS: u64 = 1500;

#[derive(Default)]
pub struct TabAudio {
    muted: AtomicBool,
    autoplay_blocked: AtomicBool,
    last_input_ms: AtomicU64,
    playing: Mutex<HashSet<u32>>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

impl TabAudio {
    pub fn muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }

    pub fn set_muted(&self, on: bool) {
        self.muted.store(on, Ordering::Relaxed);
    }

    pub fn set_autoplay_blocked(&self, on: bool) {
        self.autoplay_blocked.store(on, Ordering::Relaxed);
    }

    /// A pessoa clicou ou digitou na página.
    pub fn note_input(&self) {
        self.last_input_ms.store(now_ms(), Ordering::Relaxed);
    }

    /// Começar a tocar agora é permitido?
    pub fn may_start(&self) -> bool {
        !self.autoplay_blocked.load(Ordering::Relaxed)
            || now_ms().saturating_sub(self.last_input_ms.load(Ordering::Relaxed)) <= GESTURE_MS
    }

    /// Atualiza um elemento; devolve o novo "está tocando" da aba se mudou.
    pub fn update(&self, media: u32, playing: bool) -> Option<bool> {
        let mut set = self.playing.lock().unwrap_or_else(|e| e.into_inner());
        let before = !set.is_empty();
        if playing {
            set.insert(media);
        } else {
            set.remove(&media);
        }
        let after = !set.is_empty();
        (before != after).then_some(after)
    }

    #[cfg(test)]
    pub fn audible(&self) -> bool {
        !self
            .playing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audible_changes_only_on_edges() {
        let a = TabAudio::default();
        assert_eq!(a.update(1, true), Some(true));
        assert_eq!(a.update(2, true), None);
        assert_eq!(a.update(1, false), None);
        assert!(a.audible());
        assert_eq!(a.update(2, false), Some(false));
        assert_eq!(a.update(2, false), None);
    }

    #[test]
    fn autoplay_needs_recent_gesture_when_blocked() {
        let a = TabAudio::default();
        assert!(a.may_start());
        a.set_autoplay_blocked(true);
        assert!(!a.may_start());
        a.note_input();
        assert!(a.may_start());
        a.set_muted(true);
        assert!(a.muted());
    }
}
