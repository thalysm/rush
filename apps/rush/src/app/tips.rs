//! Dicas: o `title` do que está sob o ponteiro na página, o nome dos botões
//! que só têm ícone e os títulos que não couberam. Aparecem com o ponteiro
//! parado e somem quando ele sai, clica, rola ou alguém digita.
//!
//! A da página nunca sai de cima da página: fora dela, passaria por texto do
//! Rush.

use rush_gfx::FontSpec;

use super::badges::Badge;
use super::panels::panel_bg;
use super::sheet::{clean, wrap};
use super::sidebar::XHit;
use super::topbar::TopHit;
use super::*;
use crate::shortcuts::Action;

/// Quanto o ponteiro fica parado até a dica aparecer.
const DELAY: Duration = Duration::from_millis(500);
const FONT: FontSpec = FontSpec::new(12.0);
const LINE: f32 = 17.0;
const PAD: (f32, f32) = (10.0, 7.0);
const MAX_W: f32 = 340.0;
const MAX_LINES: usize = 12;
/// Do que a página manda, em caracteres.
const MAX_TEXT: usize = 1024;
/// Distância da borda.
const EDGE: f32 = 6.0;

/// O que tem uma dica.
#[derive(Clone, PartialEq)]
enum Over {
    Page(String),
    Hit(Hit),
    Find(Target),
}

/// Uma dica na tela.
struct Shown {
    lines: Vec<String>,
    /// O atalho, ao lado, ou o endereço, embaixo.
    keys: String,
    site: String,
    r: Rect,
}

#[derive(Default)]
pub(super) struct Tips {
    /// O `title` sob o ponteiro e a página que o mandou.
    page: Option<(u64, String)>,
    over: Option<Over>,
    /// Desde quando o ponteiro está parado (`None`: não mostrar até ele ir
    /// para outra coisa).
    since: Option<Instant>,
    at: (f32, f32),
    shown: Option<Shown>,
}

/// O lugar de uma caixa `w`×`h` perto do ponteiro, dentro de `area`.
fn place(at: (f32, f32), (w, h): (f32, f32), area: Rect) -> Rect {
    let (left, right) = (area.x + EDGE, area.right() - EDGE);
    let (top, bottom) = (area.y + EDGE, area.bottom() - EDGE);
    let x = (at.0 + 2.0).min(right - w).max(left);
    // Embaixo da seta; sem espaço, em cima dela.
    let mut y = at.1 + 20.0;
    if y + h > bottom {
        y = at.1 - 8.0 - h;
    }
    Rect::new(x, y.min(bottom - h).max(top), w, h)
}

impl App {
    /// A página `host` disse a dica do que está sob o ponteiro.
    pub(super) fn on_hint(&mut self, host: u64, text: Option<String>) {
        let short = |t: String| t.chars().take(MAX_TEXT).collect::<String>();
        let text = text.map(|t| clean(&short(t)).trim().to_string());
        self.x.tips.page = text.filter(|t| !t.is_empty()).map(|t| (host, t));
    }

    /// Clique, tecla ou rolagem: a dica some e só volta noutra coisa.
    pub(super) fn dismiss_tip(&mut self) {
        self.x.tips.since = None;
        if self.x.tips.shown.take().is_some() {
            self.redraw();
        }
    }

    fn tip_over(&self) -> Option<Over> {
        let dragging = self.page_mouse_down
            || self.scroll_drag.is_some()
            || self.url_drag
            || self.autoscrolling()
            || self.x.drag.is_some();
        if dragging || self.x.menu.is_some() || self.sheet_shown() || self.shot.is_some() {
            return None;
        }
        let (x, y) = self.mouse;
        if let Some(fb) = self.find_bar_rect().filter(|r| r.contains(x, y)) {
            let t = self.find_target(fb, x, y);
            return (t != Target::None).then_some(Over::Find(t));
        }
        match self.hover {
            Hit::None | Hit::Url | Hit::Top(TopHit::Url | TopHit::Drag) => None,
            Hit::Page if self.mouse_in_page && !self.tabs.is_empty() => {
                let host = self.host_of_tab(self.tabs.active().id)?.id;
                let hint = self.x.tips.page.as_ref().filter(|p| p.0 == host)?;
                Some(Over::Page(hint.1.clone()))
            }
            Hit::Page => None,
            h => Some(Over::Hit(h)),
        }
    }

    /// Acompanha o ponteiro; diz quando a dica aparece.
    pub(super) fn tip_deadline(&mut self) -> Option<Instant> {
        let now = Instant::now();
        let over = self.tip_over();
        let t = &mut self.x.tips;
        let moved = std::mem::replace(&mut t.at, self.mouse) != self.mouse;
        if over != t.over {
            t.over = over;
            t.since = t.over.is_some().then_some(now);
            if t.shown.take().is_some() {
                self.redraw();
            }
        } else if moved && t.since.is_some() {
            t.since = Some(now);
        }
        let t = &self.x.tips;
        if t.shown.is_some() {
            return None;
        }
        let due = t.since? + DELAY;
        if now < due {
            return Some(due);
        }
        // Só tenta uma vez: um título que coube não tem dica.
        let shown = t.over.as_ref().and_then(|o| self.tip_for(o));
        self.x.tips.since = None;
        if shown.is_some() {
            self.x.tips.shown = shown;
            self.redraw();
        }
        None
    }

    fn tip_for(&self, over: &Over) -> Option<Shown> {
        let (w, h) = self.logical_size();
        let mut area = Rect::new(0.0, 0.0, w, h);
        let (mut keys, mut site) = (String::new(), String::new());
        let hint = |a: Action| self.cfg.keymap.hint(a).unwrap_or_default();
        let text = match over {
            Over::Page(t) => {
                area = self.geom().card;
                t.clone()
            }
            Over::Find(t) => match t {
                Target::FindPrev => "Anterior".into(),
                Target::FindNext => "Próxima".into(),
                _ => "Fechar".into(),
            },
            Over::Hit(Hit::Tab(i)) => {
                let t = self.tabs.iter().nth(*i)?;
                let side = if t.audible || t.muted { 24.0 } else { 0.0 };
                let close = if *i == self.tabs.active_index() {
                    24.0
                } else {
                    0.0
                };
                let room = self.geom().tabs.get(*i)?.w - 44.0 - side - close;
                let f = self.cfg.metrics.font(13.0);
                if !t.pinned && self.fonts.advance(&t.title, &f) <= room {
                    return None;
                }
                site = display_host(t.url()).to_string();
                clean(&t.title)
            }
            Over::Hit(Hit::Extra(XHit::Bookmark(id))) => {
                let b = crate::bookmarks::lock();
                let n = b.get(*id)?;
                site = n.url().map(display_host).unwrap_or("").to_string();
                clean(&n.title)
            }
            Over::Hit(h) => {
                let (label, action) = self.button_name(*h)?;
                keys = action.map(hint).unwrap_or_default();
                label
            }
        };
        self.lay_tip(&text, keys, site, area)
    }

    /// O nome de um botão que só tem o ícone, e o que ele faz.
    fn button_name(&self, h: Hit) -> Option<(String, Option<Action>)> {
        let of = |a: Action| Some((a.label().to_string(), Some(a)));
        let own = |t: &str| Some((t.to_string(), None));
        let tab = (!self.tabs.is_empty()).then(|| self.tabs.active());
        let toggle = || {
            let t = if self.compact { "Mostrar" } else { "Esconder" };
            let t = format!("{t} a barra lateral");
            Some((t, Some(Action::ToggleCompact)))
        };
        match h {
            Hit::Back | Hit::Top(TopHit::Back) => of(Action::Back),
            Hit::Forward | Hit::Top(TopHit::Forward) => of(Action::Forward),
            Hit::Reload | Hit::Top(TopHit::Reload) if tab.is_some_and(|t| t.loading) => {
                own("Parar de carregar  Esc")
            }
            Hit::Reload | Hit::Top(TopHit::Reload) => of(Action::Reload),
            Hit::Compact | Hit::Top(TopHit::Sidebar) => toggle(),
            Hit::Bookmark if tab.is_some_and(|t| self.is_bookmarked(t.url())) => {
                Some(("Editar o favorito".into(), Some(Action::Bookmark)))
            }
            Hit::Bookmark => of(Action::Bookmark),
            Hit::Badge(Badge::Reader) => of(Action::Reader),
            Hit::Badge(Badge::Shield) => match self.tab_blocked(tab?.id) {
                0 => own("Bloqueador de anúncios"),
                1 => own("1 pedido bloqueado nesta página"),
                n => own(&format!("{n} pedidos bloqueados nesta página")),
            },
            Hit::TabClose(_) => own("Fechar a aba"),
            Hit::NewTab => of(Action::NewTab),
            Hit::Home => of(Action::Home),
            Hit::Settings => of(Action::Settings),
            Hit::Downloads => of(Action::Downloads),
            Hit::Top(TopHit::Minimize) => own("Minimizar"),
            Hit::Top(TopHit::Maximize) => {
                let max = self.win.as_ref().is_some_and(|w| w.window.is_maximized());
                own(if max { "Restaurar" } else { "Maximizar" })
            }
            Hit::Top(TopHit::Close) => own("Fechar a janela"),
            Hit::Extra(x) => match x {
                XHit::SiteInfo => own("Informações do site"),
                XHit::TabAudio(i) => {
                    let muted = self.tabs.iter().nth(i)?.muted;
                    own(if muted {
                        "Ligar o som da aba"
                    } else {
                        "Silenciar a aba"
                    })
                }
                XHit::BookmarksHeader | XHit::Shortcut(1) => of(Action::Bookmarks),
                XHit::Shortcut(0) => of(Action::History),
                XHit::Shortcut(_) => of(Action::Screenshot),
                XHit::MainMenu => of(Action::MainMenu),
                XHit::Workspace(id) => own(&self.x.ws.get(id)?.name),
                XHit::WorkspaceAdd => own("Novo espaço"),
                XHit::WorkspaceName | XHit::Bookmark(_) => None,
            },
            _ => None,
        }
    }

    /// Mede a dica e a põe perto do ponteiro.
    fn lay_tip(&self, text: &str, keys: String, site: String, area: Rect) -> Option<Shown> {
        let measure = |s: &str| self.fonts.advance(s, &FONT);
        let room = MAX_W.min(area.w - 2.0 * (EDGE + PAD.0));
        let fits = ((area.h - 2.0 * (EDGE + PAD.1)) / LINE) as usize;
        let extra = usize::from(!site.is_empty());
        if text.is_empty() || room < 60.0 || fits <= extra {
            return None;
        }
        let mut lines = wrap(text, room, &measure);
        if lines.len() > MAX_LINES.min(fits - extra) {
            lines.truncate(MAX_LINES.min(fits - extra));
            lines.last_mut()?.push('…');
        }
        let mut w = lines
            .iter()
            .map(|l| measure(l))
            .fold(measure(&site), f32::max);
        if !keys.is_empty() {
            w += measure(&keys) + 12.0;
        }
        let h = (lines.len() + extra) as f32 * LINE;
        let size = (w.min(room + 60.0) + 2.0 * PAD.0, h + 2.0 * PAD.1);
        let r = place(self.mouse, size, area);
        Some(Shown {
            lines,
            keys,
            site,
            r,
        })
    }

    pub(super) fn tip_rect(&self) -> Option<Rect> {
        self.x.tips.shown.as_ref().map(|t| t.r)
    }

    pub(super) fn paint_tip(&self, p: &mut Painter) {
        let Some(t) = &self.x.tips.shown else { return };
        let th = self.cfg.theme;
        panel_bg(p, t.r, 8.0);
        let mut line = Rect::new(t.r.x + PAD.0, t.r.y + PAD.1, t.r.w - 2.0 * PAD.0, LINE);
        for l in &t.lines {
            p.text_in(line, line.x, l, FONT, th.text);
            line.y += LINE;
        }
        if !t.keys.is_empty() {
            line.y -= LINE;
            let x = line.right() - p.measure(&t.keys, FONT);
            p.text_in(line, x, &t.keys, FONT, th.dim);
        }
        if !t.site.is_empty() {
            let site = p.ellipsize(&t.site, FONT, line.w);
            p.text_in(line, line.x, &site, FONT, th.dim);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tip_stays_inside_its_area() {
        let area = Rect::new(240.0, 8.0, 800.0, 600.0);
        let size = (300.0, 50.0);
        let r = place((400.0, 100.0), size, area);
        assert_eq!((r.x, r.y), (402.0, 120.0));
        for at in [(241.0, 9.0), (1039.0, 9.0), (241.0, 607.0), (1039.0, 607.0)] {
            let r = place(at, size, area);
            assert!(r.x >= area.x && r.right() <= area.right(), "{at:?} {r:?}");
            assert!(r.y >= area.y && r.bottom() <= area.bottom(), "{at:?} {r:?}");
        }
        // Embaixo não cabe: vai para cima da seta, sem cobri-la.
        assert!(place((500.0, 590.0), size, area).bottom() < 590.0);
    }
}
