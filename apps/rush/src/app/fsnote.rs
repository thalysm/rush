//! Aviso ao entrar em tela cheia: qual site ocupou a tela e como sair. Sem
//! ele, uma página poderia desenhar um navegador ou um Windows de mentira.

use std::time::{Duration, Instant};

use rush_gfx::Rect;

use super::{App, FullscreenMode};
use crate::ui::Painter;

const SHOW: Duration = Duration::from_millis(4500);
const FADE: Duration = Duration::from_millis(350);

pub(super) struct FsNote {
    /// De quem é a tela; vazio: a pessoa apertou F11.
    site: String,
    at: Instant,
}

impl App {
    /// A janela entrou em tela cheia (ou saiu dela).
    pub(super) fn note_fullscreen(&mut self) {
        let site = match self.fullscreen {
            None => {
                self.x.fs_note = None;
                return;
            }
            Some(FullscreenMode::Browser) => String::new(),
            Some(FullscreenMode::Page(hid)) => {
                let tab = self.tab_of_host(hid).and_then(|id| self.tabs.get(id));
                let host = tab.map(|t| rush_core::display_host(t.url()).to_string());
                host.filter(|h| !h.is_empty())
                    .unwrap_or_else(|| "Esta página".into())
            }
        };
        self.x.fs_note = Some(FsNote {
            site,
            at: Instant::now(),
        });
    }

    pub(super) fn fs_note_shown(&self) -> bool {
        self.x.fs_note.is_some()
    }

    pub(super) fn fs_note_deadline(&mut self) -> Option<Instant> {
        let at = self.x.fs_note.as_ref()?.at;
        let age = at.elapsed();
        if age < SHOW - FADE {
            return Some(at + SHOW - FADE);
        }
        if age >= SHOW {
            self.x.fs_note = None;
        }
        self.redraw();
        self.x
            .fs_note
            .is_some()
            .then(|| Instant::now() + Duration::from_millis(16))
    }

    /// O lugar do aviso, sem medir o texto (ele encurta para caber).
    pub(super) fn fs_note_rect(&self) -> Option<Rect> {
        let n = self.x.fs_note.as_ref()?;
        let card = self.geom().card;
        let want = if n.site.is_empty() { 250.0 } else { 460.0 };
        let w = f32::min(want, card.w - 32.0);
        Some(Rect::new(
            card.x + (card.w - w) / 2.0,
            card.y + 28.0,
            w,
            42.0,
        ))
    }

    pub(super) fn paint_fs_note(&self, p: &mut Painter) {
        let (Some(n), Some(r)) = (&self.x.fs_note, self.fs_note_rect()) else {
            return;
        };
        let th = self.cfg.theme;
        let left = SHOW.saturating_sub(n.at.elapsed()).as_secs_f32();
        let a = (left / FADE.as_secs_f32()).clamp(0.0, 1.0);
        let fade = |c: rush_gfx::Color| c.with_alpha((c.a as f32 * a) as u8);
        let f = rush_gfx::FontSpec::new(13.5);
        let bold = f.bold();
        let (what, how) = if n.site.is_empty() {
            ("Tela cheia", "  ·  Esc para sair")
        } else {
            (" está em tela cheia", "  ·  Esc para sair")
        };
        // Do nome vale o fim: é onde está o domínio.
        let rest = p.measure(what, f) + p.measure(how, f);
        let mut site = n.site.clone();
        while p.measure(&site, bold) > r.w - 40.0 - rest && site.chars().count() > 4 {
            let skip = site.chars().take(2).map(char::len_utf8).sum::<usize>();
            site = format!("…{}", &site[skip..]);
        }
        let site_w = p.measure(&site, bold);
        let w = site_w + rest + 40.0;
        let r = Rect::new(r.x + (r.w - w) / 2.0, r.y, w, r.h);
        p.rrect(
            Rect::new(r.x - 1.0, r.y - 1.0, r.w + 2.0, r.h + 2.0),
            22.0,
            fade(th.outline),
        );
        p.rrect(r, 21.0, fade(th.popup));
        let x = r.x + 20.0;
        p.text_in(r, x, &site, bold, fade(th.text));
        p.text_in(r, x + site_w, what, f, fade(th.text));
        let x = x + site_w + p.measure(what, f);
        p.text_in(r, x, how, f, fade(th.dim));
    }
}
