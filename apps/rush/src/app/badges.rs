//! Ícones do campo de endereço que dependem da página: o escudo do
//! bloqueador (com a contagem da aba), o modo leitura e o zoom, se não é o
//! padrão. Ficam à esquerda da
//! estrela, da direita para a esquerda, e só aparecem quando servem.

use std::time::Instant;

use rush_core::TabId;
use rush_gfx::{FontSpec, Rect, TextMeasurer};

use super::App;
use crate::adblock;
use crate::hud::Target;
use crate::icons::{self, Icon};
use crate::ui::{Geom, Painter};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Badge {
    Shield,
    Reader,
    Zoom,
}

impl Badge {
    pub fn target(self) -> Target {
        match self {
            Badge::Shield => Target::Shield,
            Badge::Reader => Target::Reader,
            Badge::Zoom => Target::None,
        }
    }
}

/// Fonte da contagem ao lado do escudo.
const COUNT: FontSpec = FontSpec::new(10.5);
/// Do valor do zoom.
const ZOOM: FontSpec = FontSpec::new(11.0);

fn count_label(n: u32) -> String {
    match n {
        0 => String::new(),
        1..=999 => n.to_string(),
        _ => "999+".into(),
    }
}

impl App {
    /// Pedidos bloqueados na página da aba.
    pub(super) fn tab_blocked(&self, id: TabId) -> u32 {
        self.host_of_tab(id).map_or(0, |h| adblock::blocked(h.id))
    }

    /// Os ícones da página ativa e onde ficam.
    pub(super) fn badges(&self, g: &Geom) -> Vec<(Badge, Rect)> {
        let mut out = Vec::new();
        if self.url_focus || self.tabs.is_empty() {
            return out;
        }
        let t = self.tabs.active();
        let star = g.m.show_bookmark && !t.url().starts_with("about:");
        let mut right = if star {
            g.bookmark.x
        } else {
            g.url.right() - 4.0
        };
        if t.url().starts_with("http") && adblock::enabled() {
            let label = count_label(self.tab_blocked(t.id));
            let w = 22.0
                + if label.is_empty() {
                    0.0
                } else {
                    self.fonts.advance(&label, &COUNT) + 4.0
                };
            right -= w;
            out.push((
                Badge::Shield,
                Rect::new(right, g.bookmark.y, w, g.bookmark.h),
            ));
        }
        if self.reader_shown() {
            right -= 24.0;
            out.push((
                Badge::Reader,
                Rect::new(right, g.bookmark.y, 24.0, g.bookmark.h),
            ));
        }
        if self.zoomed() {
            let w = self.fonts.advance(&self.zoom_label(), &ZOOM) + 14.0;
            right -= w;
            let r = Rect::new(right, g.bookmark.y, w, g.bookmark.h);
            out.push((Badge::Zoom, r));
        }
        out
    }

    pub(super) fn badge_at(&self, g: &Geom, x: f32, y: f32) -> Option<Badge> {
        self.badges(g)
            .into_iter()
            .find(|(_, r)| r.contains(x, y))
            .map(|(b, _)| b)
    }

    pub(super) fn on_badge(&mut self, b: Badge) {
        match b {
            Badge::Shield => self.toggle_site_panel(),
            Badge::Reader => self.toggle_reader(),
            Badge::Zoom => self.show_zoom(),
        }
    }

    pub(super) fn paint_badges(&self, p: &mut Painter, g: &Geom, now: Instant) {
        let th = self.cfg.theme;
        for (b, r) in self.badges(g) {
            let icon = Rect::new(r.x, r.y, 22.0, r.h);
            match b {
                Badge::Zoom => {
                    let pill = Rect::new(r.x + 2.0, r.y + (r.h - 20.0) / 2.0, r.w - 4.0, 20.0);
                    p.rrect(pill, 6.0, th.active);
                    p.text_in(pill, pill.x + 5.0, &self.zoom_label(), ZOOM, th.text);
                }
                Badge::Reader => {
                    let st = self.ui_anim.reader.state(now);
                    let on = crate::reader::is_reader(self.tabs.active().url());
                    let color = if on { th.accent } else { th.dim };
                    icons::draw_button(p, Icon::Reader, r, 15.0, color, &st, now);
                }
                Badge::Shield => {
                    let st = self.ui_anim.shield.state(now);
                    let on = self.tabs.active();
                    let active = adblock::active_on(on.url());
                    let color = if active { th.accent } else { th.dim };
                    icons::draw_button(p, Icon::Shield, icon, 15.0, color, &st, now);
                    let label = count_label(self.tab_blocked(on.id));
                    if !label.is_empty() {
                        p.text_in(r, icon.right() - 1.0, &label, COUNT, th.dim);
                    }
                }
            }
        }
    }
}
