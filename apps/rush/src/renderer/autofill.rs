//! Preenchimento no processo da página: dizer que campo está em foco,
//! notar o envio de um login e pôr no lugar o que a pessoa escolheu no menu
//! do navegador (`rush_ipc::fill`).

use super::*;
use rush_dom::{Document, NodeId};
use rush_engine::Live;
use rush_ipc::fill::{FieldInfo, FillCmd, FillEvent, FillWhat};

/// Entre duas descrições do mesmo campo quando a página muda sozinha.
const GAP: Duration = Duration::from_millis(200);

#[derive(Default)]
pub(super) struct Autofill {
    /// Documento a que o resto se refere.
    nav: u64,
    info: Option<FieldInfo>,
    /// Foco, versão do documento e rolagem da última descrição.
    key: Option<(NodeId, u64, (i32, i32))>,
    at: Option<Instant>,
    login_form: Option<bool>,
    /// A página pediu outra navegação nesta volta.
    pub(super) leaving: bool,
    /// Clique ou tecla: descrever já.
    pub(super) urgent: bool,
}

impl Autofill {
    /// Documento novo.
    pub(super) fn start(nav: u64) -> Autofill {
        Autofill {
            nav,
            ..Autofill::default()
        }
    }
}

/// Onde o elemento está na janela, se a pessoa consegue vê-lo: tem caixa,
/// não é transparente nem minúsculo, e nada em volta o corta por inteiro.
fn in_sight(live: &Live, (left, top): (f32, f32), doc: &Document, id: NodeId) -> Option<[f32; 4]> {
    let a = live.anchor(id)?;
    let r = a.rect;
    let small = |r: &Rect| r.w < 4.0 || r.h < 4.0;
    if small(&r)
        || r.x + r.w <= 0.0
        || r.y + r.h <= 0.0
        || r.x >= live.tree.scroll_width.max(live.width)
    {
        return None;
    }
    let styles = live.styles();
    if !styles.get(id).is_some_and(|s| s.visible) {
        return None;
    }
    let mut seen = r;
    let mut opacity = 1.0;
    let mut cur = Some(id);
    while let Some(n) = cur {
        if let Some(s) = styles.get(n) {
            opacity *= s.opacity;
            if opacity < 0.1 {
                return None;
            }
            if n != id && s.clips() && !matches!(doc.tag(n), Some("html" | "body")) {
                if let Some(c) = live.anchor(n) {
                    seen = seen.intersect(&c.rect);
                    if small(&seen) {
                        return None;
                    }
                }
            }
        }
        cur = doc.parent(n);
    }
    let (left, top) = if a.fixed { (0.0, 0.0) } else { (left, top) };
    Some([r.x - left, r.y - top, r.w, r.h])
}

impl Renderer {
    fn send_fill(&self, what: FillWhat) {
        self.out.send(&ToBrowser::Fill(FillEvent {
            nav: self.fill.nav,
            what,
        }));
    }

    /// Uma vez por volta do laço, depois do JS e do layout.
    pub(super) fn fill_tick(&mut self) {
        let leaving = std::mem::take(&mut self.fill.leaving);
        let urgent = std::mem::take(&mut self.fill.urgent);
        // Entre o `Commit` e o documento novo, o antigo já não fala.
        if self.fill.nav != self.nav {
            return;
        }
        // Um `<iframe>` não participa (o navegador também recusa).
        if self.frames.inner() {
            return;
        }
        let Some(p) = self.page.as_mut() else { return };
        let Some(js) = p.js.as_mut() else { return };
        // As páginas do próprio navegador não usam o cofre.
        if !(p.page.url.starts_with("http://") || p.page.url.starts_with("https://")) {
            return;
        }
        let scroll = (p.scroll_x, p.scroll_y);
        let sight = p
            .live
            .as_ref()
            .map(|l| move |d: &Document, id: NodeId| in_sight(l, scroll, d, id));
        let polled = js.web().autofill_poll(
            &mut p.page,
            sight.as_ref().map(|s| s as rush_webapi::Visible),
            leaving,
        );
        let mut say = Vec::new();
        if let Some((username, password, new)) = polled.submitted {
            say.push(FillWhat::Submitted {
                username,
                password,
                new,
            });
        }
        if let Some(sight) = &sight {
            if self.fill.login_form != Some(polled.login_form) {
                self.fill.login_form = Some(polled.login_form);
                say.push(FillWhat::LoginForm(polled.login_form));
            }
            let key = js
                .web()
                .focused_node()
                .map(|f| (f, p.page.doc.epoch(), (scroll.0 as i32, scroll.1 as i32)));
            let due = self.fill.at.map_or(true, |t| t.elapsed() >= GAP);
            let moved = key.map(|k| k.0) != self.fill.key.map(|k| k.0);
            if (key != self.fill.key && (due || moved)) || (urgent && key.is_some()) {
                self.fill.key = key;
                self.fill.at = Some(Instant::now());
                let info = js.web().autofill_focus(&mut p.page, sight);
                if info != self.fill.info {
                    self.fill.info = info.clone();
                    say.push(FillWhat::Focus(info));
                }
            }
        }
        for w in say {
            self.send_fill(w);
        }
    }

    pub(super) fn fill_command(&mut self, cmd: &FillCmd) {
        let nav = match cmd {
            FillCmd::Login { nav, .. }
            | FillCmd::NewPassword { nav, .. }
            | FillCmd::Address { nav, .. } => *nav,
        };
        // Escolha feita para um documento que já saiu.
        if nav != self.nav || self.fill.nav != self.nav {
            return;
        }
        let Some(p) = self.page.as_mut() else { return };
        let (Some(js), Some(live)) = (p.js.as_mut(), p.live.as_ref()) else {
            return;
        };
        let scroll = (p.scroll_x, p.scroll_y);
        let sight = move |d: &Document, id: NodeId| in_sight(live, scroll, d, id);
        js.web().autofill_fill(&mut p.page, cmd, &sight);
        self.fill.urgent = true;
        let _ = self.tx.send(Event::Js);
    }
}
