//! Leva à página o que as animações estão fazendo (os eventos, os objetos de
//! `getAnimations()`) e, na volta, ao motor o que o script fez com elas.

use std::time::{Duration, Instant};

use rush_engine::live::{Live, Watch};
use rush_webapi::WebRuntime;

/// De quanto em quanto os observadores de geometria olham as camadas que
/// andam sem layout (ms).
const GEOMETRY_GAP: f64 = 50.0;

#[derive(Default)]
pub struct AnimEvents {
    watch: Watch,
    /// Quando há o próximo evento a dar.
    wake: Option<Instant>,
    /// Há eventos ainda por comparar.
    busy: bool,
}

impl AnimEvents {
    /// Antes de cada rodada do JS (`now`: linha do tempo de `live`, que não
    /// existe com a aba escondida).
    pub fn step(&mut self, web: &mut WebRuntime, live: Option<&mut Live>, now: f64) {
        let mut look = None;
        match live {
            Some(live) => {
                web.sync_tracks(live, now);
                if web.watches_geometry() && live.drifting(now) {
                    look = Some(now + GEOMETRY_GAP);
                }
            }
            None => web.engine_gone(),
        }
        let next = match web.anim_interest(now) {
            Some(want) if self.busy || web.has_tracks() => {
                let effects = web.anim_effects();
                self.busy = !effects.is_empty();
                let events = self.watch.update(&effects, now, want);
                web.animation_events(events);
                self.watch.next(now)
            }
            _ => None,
        };
        let next = [next, web.next_anim_due(), look].into_iter().flatten();
        self.wake = next.min_by(f64::total_cmp).map(|t| {
            // Fora da vista ninguém pede quadros: acorda só para o evento.
            Instant::now() + Duration::from_secs_f64((t - now).clamp(1.0, 1e6) / 1000.0)
        });
    }

    /// Depois da rodada.
    pub fn give(&mut self, web: &mut WebRuntime, live: Option<&mut Live>, now: f64) {
        if live.is_some_and(|l| web.give_tracks(l, now)) {
            // O que começou agora já tem o que avisar.
            self.wake = Some(Instant::now());
        }
    }

    pub fn wake(&self) -> Option<Instant> {
        self.wake
    }
}
