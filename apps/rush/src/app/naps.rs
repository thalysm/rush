//! Abas que dormem: a janela junta o que sabe de cada uma, aplica a regra de
//! `crate::sleep` e atende os itens do menu da aba.

use std::time::Instant;

use rush_core::{Tab, TabId};

use super::windows::Browser;
use super::{App, TabContent};
use crate::host::Host;
use crate::settings;
use crate::sleep::{self, Keep, Limits};

/// Solta o processo da aba; ela recarrega (com a rolagem) ao ser ativada.
fn put_to_sleep(t: &mut Tab<TabContent>) {
    t.loading = false;
    if let Some(c) = t.content.as_mut() {
        c.host = None;
        c.next = None;
        c.frames.reset("", &[]);
        c.shown = false;
        c.discarded = true;
    }
}

/// Tetos em vigor: `RUSH_MAX_BG_TABS` e `RUSH_MAX_MB`, as configurações ou,
/// em zero, a memória do computador.
fn limits(p: &settings::Performance) -> Limits {
    let auto = sleep::auto_limits(rush_sys::total_memory());
    let env = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<usize>().ok());
    let pick = |k: &str, set: u32, auto: usize| {
        env(k).unwrap_or(if set == 0 { auto } else { set as usize })
    };
    Limits {
        tabs: pick("RUSH_MAX_BG_TABS", p.max_bg_tabs, auto.tabs),
        mb: pick("RUSH_MAX_MB", p.max_memory_mb, auto.mb),
    }
}

impl App {
    /// A aba tem processo e dá para soltá-lo sem mexer no que está na tela
    /// nem calar uma pergunta dela.
    pub(super) fn can_nap(&self, id: TabId) -> bool {
        let content = self.tabs.get(id).and_then(|t| t.content.as_ref());
        !self.is_active(id) && content.is_some_and(|c| c.host.is_some() && !c.keeps())
    }

    pub(super) fn nap(&mut self, id: TabId) {
        if self.can_nap(id) {
            if let Some(t) = self.tabs.get_mut(id) {
                put_to_sleep(t);
            }
            self.sync_tab_audio(id);
        }
    }

    /// Liga ou desliga "nunca adormecer" para o site da aba.
    pub(super) fn toggle_never_sleep(&mut self, id: TabId) {
        let Some(url) = self.tabs.get(id).map(|t| t.url().to_string()) else {
            return;
        };
        let site = sleep::site_of(&url).to_ascii_lowercase();
        if site.is_empty() {
            return;
        }
        settings::store().update(|s| {
            let list = &mut s.performance.never_sleep;
            if sleep::never(list, &url) {
                list.retain(|l| !sleep::never(std::slice::from_ref(l), &url));
            } else {
                list.push(site);
            }
        });
    }

    /// O que a aba perderia dormindo agora (sem contar quem a abriu).
    fn keep(&self, t: &Tab<TabContent>, never: &[String]) -> Keep {
        let Some(c) = t.content.as_ref() else {
            return Keep::No;
        };
        let hosts = || c.host.iter().chain(c.frames.hosts());
        let asking = |h: &Host| crate::permissions::lock().prompt_for(h.id).is_some();
        let printing = self.print.as_ref().is_some_and(|p| p.src == t.id);
        if c.keeps()
            || c.devtools.is_some()
            || printing
            || hosts().any(|h| h.audio().audible() || asking(h))
            || sleep::never(never, t.url())
        {
            return Keep::Hard;
        }
        // Recém-aberta: dormir antes de carregar a deixaria sem título.
        let opening = t.loading && c.used.elapsed() < sleep::OPENING;
        let least = if opening { Keep::Soft } else { Keep::No };
        hosts().map(|h| h.busy().keep()).fold(least, Keep::max)
    }
}

impl Browser {
    /// Descarta abas em segundo plano (de todas as janelas) enquanto a soma
    /// passar do teto de processos ou de memória, e as esquecidas há muito.
    pub(super) fn enforce_budget(&mut self) {
        let now = Instant::now();
        if self.nap_check.is_some_and(|at| at <= now) {
            self.ctx.shared.budget_dirty.set(true);
        }
        if !self.ctx.shared.budget_dirty.take() {
            return;
        }
        let perf = settings::store().get().performance.clone();
        let lim = limits(&perf);
        // A memória comprometida: a residente de uma aba escondida o sistema
        // já recolhe, e o teto nunca seria alcançado.
        let browser = rush_sys::self_memory().map_or(0, |m| m.private);
        // Quem abriu quem, entre abas com processo: os dois lados.
        let mut linked: Vec<(TabId, Instant)> = Vec::new();
        for t in self.wins.iter().flat_map(|w| w.tabs.iter()) {
            let Some(c) = t.content.as_ref().filter(|c| c.host.is_some()) else {
                continue;
            };
            let opener = c.opener.and_then(|o| {
                let w = self.wins.iter().find(|w| w.host_of_tab(o).is_some())?;
                Some((o, w.tabs.get(o)?.content.as_ref()?.used))
            });
            if let Some((o, used)) = opener {
                let last = used.max(c.used);
                linked.extend([(t.id, last), (o, last)]);
            }
        }
        let live = loop {
            let mut at = Vec::new();
            let mut bg = Vec::new();
            let mut total = browser;
            for (wi, w) in self.wins.iter().enumerate() {
                let active = w.tabs.active_index();
                for (ti, t) in w.tabs.iter().enumerate() {
                    let Some(c) = t.content.as_ref() else {
                        continue;
                    };
                    let Some(h) = c.host.as_ref() else { continue };
                    let mem = h.memory().map_or(0, |m| m.private) + c.frames.memory().1;
                    total += mem;
                    if ti == active {
                        continue;
                    }
                    let link = linked
                        .iter()
                        .filter(|(id, _)| *id == t.id)
                        .map(|(_, last)| {
                            if now.saturating_duration_since(*last) < sleep::OPENER_RECENT {
                                Keep::Hard
                            } else {
                                Keep::Soft
                            }
                        })
                        .max();
                    bg.push(sleep::Tab {
                        idle: now.saturating_duration_since(c.used),
                        seen: c.last_active,
                        mem,
                        keep: w.keep(t, &perf.never_sleep).max(link.unwrap_or(Keep::No)),
                    });
                    at.push((wi, ti));
                }
            }
            let Some(v) = sleep::victim(&bg, total, lim) else {
                break bg.len();
            };
            let (wi, ti) = at[v];
            let w = &mut self.wins[wi];
            if let Some(t) = w.tabs.iter_mut().nth(ti) {
                put_to_sleep(t);
            }
            w.redraw();
        };
        // Um som que para ou um texto enviado não avisam: confere de novo.
        self.nap_check = sleep::next_check(now, live);
    }
}
