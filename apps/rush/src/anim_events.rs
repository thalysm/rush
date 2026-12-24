//! Leva à página o que as animações do CSS estão fazendo: os eventos, os
//! objetos de `getAnimations()` e, na volta, os comandos deles.

use std::time::{Duration, Instant};

use rush_engine::live::{Live, Watch};
use rush_webapi::WebRuntime;

#[derive(Default)]
pub struct AnimEvents {
    watch: Watch,
    /// Quando há o próximo evento a dar.
    wake: Option<Instant>,
}

impl AnimEvents {
    /// Antes de cada rodada do JS (`now`: linha do tempo de `live`).
    pub fn step(&mut self, web: &mut WebRuntime, live: &mut Live, now: f64) {
        for (node, id, what) in web.take_anim_commands() {
            live.control(node, id, what, now);
        }
        let effects = live.effects();
        let next = match web.anim_interest(now) {
            Some(want) => {
                let events = self.watch.update(&effects, now, want);
                web.animation_events(events);
                self.watch.next(now)
            }
            None => None,
        };
        web.set_effects(effects, now);
        let next = [next, web.next_anim_end()].into_iter().flatten();
        self.wake = next.min_by(f64::total_cmp).map(|t| {
            // Fora da vista ninguém pede quadros: acorda só para o evento.
            Instant::now() + Duration::from_secs_f64((t - now).clamp(1.0, 1e6) / 1000.0)
        });
    }

    pub fn wake(&self) -> Option<Instant> {
        self.wake
    }
}
