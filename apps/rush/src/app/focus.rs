//! A interface pelo teclado: `F6` e `Shift+F6` vão de área em área (barra
//! de endereço, abas, favoritos, espaços, rodapé, página) e, dentro delas,
//! setas e `Tab` andam, `Enter` aciona, `Menu` abre o menu do botão direito.
//!
//! O foco é um alvo do ponteiro ([`Hit`]) e acionar é clicar no meio dele:
//! a tecla faz sempre o mesmo que o mouse.

use rush_gfx::Rect;
use winit::event::MouseButton;
use winit::keyboard::{Key, NamedKey};

use super::sidebar::XHit;
use super::{App, Hit};
use crate::ui::{Geom, Painter};

/// Áreas na ordem do `F6`. O campo de endereço é da primeira.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Area {
    Bar,
    Tabs,
    Marks,
    Spaces,
    Footer,
}

const AREAS: [Area; 5] = [
    Area::Bar,
    Area::Tabs,
    Area::Marks,
    Area::Spaces,
    Area::Footer,
];

#[derive(Clone, Copy, Debug, PartialEq)]
struct Stop {
    area: Area,
    hit: Hit,
    rect: Rect,
}

/// Para onde uma tecla leva.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Go {
    To(Hit),
    Page,
}

/// `F6`: a próxima área com alguma parada; depois da última vem a página,
/// e dela se volta à primeira. `prefer` é a aba ativa.
fn next_area(stops: &[Stop], from: Option<Area>, back: bool, prefer: Hit) -> Go {
    let n = AREAS.len();
    // A posição `n` é a página.
    let mut at = from
        .and_then(|a| AREAS.iter().position(|b| *b == a))
        .unwrap_or(n);
    for _ in 0..=n {
        at = (at + if back { n } else { 1 }) % (n + 1);
        if at == n {
            return Go::Page;
        }
        let area = AREAS[at];
        if area == Area::Bar {
            return Go::To(Hit::Url);
        }
        let mut here = stops.iter().filter(|s| s.area == area);
        if let Some(first) = here.clone().next() {
            return Go::To(here.find(|s| s.hit == prefer).unwrap_or(first).hit);
        }
    }
    Go::Page
}

/// `Tab`: a parada seguinte, de uma área à outra; das pontas, a página.
fn next_stop(stops: &[Stop], from: Hit, back: bool) -> Go {
    let at = stops.iter().position(|s| s.hit == from);
    let to = match (at, back) {
        (Some(i), false) => Some(i + 1),
        (Some(i), true) => i.checked_sub(1),
        (None, _) => Some(0),
    };
    to.and_then(|i| stops.get(i))
        .map_or(Go::Page, |s| Go::To(s.hit))
}

/// Setas: anda dentro da área, sem sair dela nem dar a volta.
fn within(stops: &[Stop], from: Hit, delta: isize) -> Option<Hit> {
    let area = stops.iter().find(|s| s.hit == from)?.area;
    let here: Vec<Hit> = stops
        .iter()
        .filter(|s| s.area == area)
        .map(|s| s.hit)
        .collect();
    let at = here.iter().position(|h| *h == from)? as isize;
    let to = at.saturating_add(delta).clamp(0, here.len() as isize - 1);
    here.get(to as usize).copied()
}

impl App {
    /// As paradas à mostra, na ordem da tela.
    fn stops(&self, g: &Geom) -> Vec<Stop> {
        let mut out = Vec::new();
        if g.panel.is_none() {
            return out;
        }
        let mut add = |area, hit, rect: Rect| {
            if rect.w > 0.0 && rect.h > 0.0 {
                out.push(Stop { area, hit, rect });
            }
        };
        add(Area::Bar, Hit::Back, g.back);
        add(Area::Bar, Hit::Forward, g.forward);
        add(Area::Bar, Hit::Reload, g.reload);
        if let Some(r) = g.home {
            add(Area::Bar, Hit::Home, r);
        }
        add(Area::Bar, Hit::Compact, g.compact);
        let lock = self.lock_rect(g);
        if let Some(r) = lock {
            add(Area::Bar, Hit::Extra(XHit::SiteInfo), r);
        }
        add(Area::Bar, Hit::Url, g.url);
        if lock.is_some() && g.m.show_bookmark {
            add(Area::Bar, Hit::Bookmark, g.bookmark);
        }
        // As fixadas vêm antes na lista e na tela. As que a rolagem esconde
        // também param: ao receber o foco, entram na vista.
        for (i, r) in g.tabs.iter().enumerate() {
            add(Area::Tabs, Hit::Tab(i), *r);
        }
        add(Area::Tabs, Hit::NewTab, g.new_tab);
        let side = self.side(g);
        if let Some(m) = &side.bm {
            add(Area::Marks, Hit::Extra(XHit::BookmarksHeader), m.header);
        }
        for (r, id) in &side.bm_items {
            add(Area::Marks, Hit::Extra(XHit::Bookmark(*id)), *r);
        }
        for (r, id) in &side.ws {
            add(Area::Spaces, Hit::Extra(XHit::Workspace(*id)), *r);
        }
        add(Area::Spaces, Hit::Extra(XHit::WorkspaceName), side.ws_label);
        add(Area::Spaces, Hit::Extra(XHit::WorkspaceAdd), side.ws_add);
        add(Area::Footer, Hit::Settings, g.settings);
        if let Some(r) = g.downloads {
            add(Area::Footer, Hit::Downloads, r);
        }
        for (i, r) in side.shortcuts.iter().enumerate() {
            add(Area::Footer, Hit::Extra(XHit::Shortcut(i as u8)), *r);
        }
        add(Area::Footer, Hit::Extra(XHit::MainMenu), side.menu);
        out
    }

    fn focused_stop(&self) -> Option<Hit> {
        if self.url_focus {
            Some(Hit::Url)
        } else {
            self.x.ring
        }
    }

    /// `F6` e `Shift+F6`.
    pub(super) fn cycle_area(&mut self, back: bool) {
        if self.fullscreen.is_some() {
            return;
        }
        let from = self.focused_stop();
        // No modo compacto a barra só tem lugar enquanto está aberta.
        let probe = self.x.ring.get_or_insert(Hit::Url);
        let prefer = *probe;
        let stops = self.stops(&self.geom());
        let area = from.and_then(|h| stops.iter().find(|s| s.hit == h).map(|s| s.area));
        let active = if self.tabs.is_empty() {
            prefer
        } else {
            Hit::Tab(self.tabs.active_index())
        };
        self.go_focus(next_area(&stops, area, back, active));
    }

    fn go_focus(&mut self, go: Go) {
        self.x.ring = None;
        match go {
            Go::To(Hit::Url) => self.focus_url(),
            Go::To(hit) => {
                if self.url_focus {
                    self.blur_url();
                }
                self.devtools_blur();
                self.x.ring = Some(hit);
                if let Hit::Tab(i) = hit {
                    self.reveal_tab(i);
                }
            }
            Go::Page => {
                if self.url_focus {
                    self.blur_url();
                }
            }
        }
        self.redraw();
    }

    /// Tecla com o foco num botão da interface. `true`: era daqui.
    pub(super) fn ring_key(&mut self, key: &Key) -> bool {
        let Some(hit) = self.x.ring else {
            return false;
        };
        let stops = self.stops(&self.geom());
        let Some(stop) = stops.iter().find(|s| s.hit == hit).copied() else {
            // A aba fechou, o favorito saiu: o teclado volta à página.
            self.go_focus(Go::Page);
            return false;
        };
        let shift = self.mods.shift_key();
        let by = |d: isize| within(&stops, hit, d).map(Go::To);
        let go = match key {
            Key::Named(NamedKey::Tab) => Some(next_stop(&stops, hit, shift)),
            Key::Named(NamedKey::ArrowDown | NamedKey::ArrowRight) => by(1),
            Key::Named(NamedKey::ArrowUp | NamedKey::ArrowLeft) => by(-1),
            Key::Named(NamedKey::Home) => by(isize::MIN),
            Key::Named(NamedKey::End) => by(isize::MAX),
            Key::Named(NamedKey::Escape) => Some(Go::Page),
            Key::Named(NamedKey::Enter | NamedKey::Space) => {
                self.press_stop(stop, MouseButton::Left);
                None
            }
            Key::Named(NamedKey::ContextMenu) => {
                self.press_stop(stop, MouseButton::Right);
                None
            }
            Key::Named(NamedKey::F10) if shift => {
                self.press_stop(stop, MouseButton::Right);
                None
            }
            Key::Named(NamedKey::Delete) => {
                if let Hit::Tab(i) = hit {
                    self.close_tab(i);
                    if !self.tabs.is_empty() {
                        self.x.ring = Some(Hit::Tab(self.tabs.active_index()));
                    }
                }
                None
            }
            _ => None,
        };
        if let Some(go) = go {
            self.go_focus(go);
        }
        true
    }

    /// Clica no meio do alvo, com o ponteiro da pessoa onde estava.
    fn press_stop(&mut self, stop: Stop, button: MouseButton) {
        // Recolhida, a barra só recebe o clique se continuar aberta.
        let peek = std::mem::replace(&mut self.peek, true);
        let old = self.mouse;
        let r = stop.rect;
        self.mouse = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        self.on_click(button);
        self.on_mouse_release(button);
        self.mouse = old;
        self.peek = peek;
        // Quem abriu uma página ou trocou de aba quer usá-la; o resto
        // (silenciar, menu, painel) mantém o foco onde estava.
        let leaves = button == MouseButton::Left
            && matches!(
                stop.hit,
                Hit::Tab(_)
                    | Hit::NewTab
                    | Hit::Home
                    | Hit::Settings
                    | Hit::Extra(XHit::BookmarksHeader | XHit::Shortcut(_) | XHit::WorkspaceAdd)
            );
        let folder = self.x.menu.is_some();
        let opened = matches!(stop.hit, Hit::Extra(XHit::Bookmark(_))) && !folder;
        self.x.ring = (!leaves && !(opened && button == MouseButton::Left)).then_some(stop.hit);
        self.redraw();
    }

    /// O anel do foco, por cima da barra.
    pub(super) fn paint_ring(&self, p: &mut Painter, g: &Geom) {
        let Some(hit) = self.x.ring else { return };
        let Some(s) = self.stops(g).into_iter().find(|s| s.hit == hit) else {
            return;
        };
        let th = self.cfg.theme;
        let r = s.rect.inset(-1.0);
        // Duas linhas: sobre papel de parede, uma das duas contrasta.
        p.stroke_rrect(r.inset(-1.5), 9.5, 1.0, th.popup);
        p.stroke_rrect(r, 8.0, 2.0, th.accent);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stops() -> Vec<Stop> {
        let r = Rect::new(0.0, 0.0, 10.0, 10.0);
        [
            (Area::Bar, Hit::Back),
            (Area::Bar, Hit::Url),
            (Area::Tabs, Hit::Tab(0)),
            (Area::Tabs, Hit::Tab(1)),
            (Area::Tabs, Hit::NewTab),
            (Area::Footer, Hit::Settings),
        ]
        .map(|(area, hit)| Stop { area, hit, rect: r })
        .to_vec()
    }

    #[test]
    fn f6_goes_round_and_skips_empty_areas() {
        let s = stops();
        let go = |from, back| next_area(&s, from, back, Hit::Tab(1));
        assert_eq!(go(None, false), Go::To(Hit::Url), "da página, o endereço");
        assert_eq!(go(Some(Area::Bar), false), Go::To(Hit::Tab(1)), "a ativa");
        assert_eq!(go(Some(Area::Tabs), false), Go::To(Hit::Settings));
        assert_eq!(go(Some(Area::Footer), false), Go::Page);
        assert_eq!(go(None, true), Go::To(Hit::Settings));
        assert_eq!(go(Some(Area::Bar), true), Go::Page);
    }

    #[test]
    fn tab_crosses_areas_and_arrows_do_not() {
        let s = stops();
        assert_eq!(next_stop(&s, Hit::NewTab, false), Go::To(Hit::Settings));
        assert_eq!(next_stop(&s, Hit::Settings, false), Go::Page);
        assert_eq!(next_stop(&s, Hit::Back, true), Go::Page);
        assert_eq!(within(&s, Hit::Tab(0), 1), Some(Hit::Tab(1)));
        assert_eq!(within(&s, Hit::NewTab, 1), Some(Hit::NewTab));
        assert_eq!(within(&s, Hit::NewTab, isize::MIN), Some(Hit::Tab(0)));
        assert_eq!(within(&s, Hit::Tab(0), isize::MAX), Some(Hit::NewTab));
        assert_eq!(within(&s, Hit::Tab(9), 1), None);
    }
}
