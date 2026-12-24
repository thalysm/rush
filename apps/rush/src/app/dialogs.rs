//! `alert()`, `confirm()` e `prompt()` das páginas, e o "sair sem salvar?"
//! de quem escuta `beforeunload`.
//!
//! O script da página está parado no processo dela enquanto o cartão espera:
//! só a aba que perguntou fica presa, e o resto do navegador segue. O texto
//! é da página e o título é do Rush, com a origem que o navegador travou no
//! processo (nunca a que a página diz).

use std::collections::VecDeque;

use rush_ipc::{DialogAsk, DialogKind};

use super::sheet::{clean, tail, Choice, Input, Sheet};
use super::*;

/// Sem resposta ao `beforeunload` neste prazo, a pessoa sai assim mesmo.
const LEAVE_WAIT: Duration = Duration::from_secs(2);
/// Nome de site num título, em caracteres.
const MAX_HOST: usize = 60;

/// Um diálogo à espera de resposta.
struct Ask {
    /// Processo que perguntou (o da página ou o de um quadro).
    host: u64,
    id: u32,
    kind: DialogKind,
    sheet: Sheet,
}

/// O que a pessoa estava fazendo quando a página pediu para avisar.
#[derive(Clone)]
pub(super) enum Leave {
    Go {
        url: String,
        push: bool,
        /// No lugar da entrada atual do histórico.
        replace: bool,
        post: Option<Form>,
    },
    Traverse(i32),
    Close,
    Window,
    Quit,
}

impl Leave {
    /// Fechar vale mais que navegar: a página não troca o que a pessoa
    /// mandou fazer pedindo outro endereço.
    fn rank(&self) -> u8 {
        match self {
            Leave::Go { .. } | Leave::Traverse(_) => 0,
            Leave::Close => 1,
            Leave::Window => 2,
            Leave::Quit => 3,
        }
    }
}

struct Leaving {
    /// Número da pergunta.
    id: u64,
    then: Leave,
    since: Instant,
    /// Processos que ainda não responderam.
    waiting: Vec<u64>,
    /// Alguém pediu o aviso: o cartão está na tela.
    sheet: Option<Sheet>,
}

/// Perguntas de uma aba.
#[derive(Default)]
pub(super) struct Dialogs {
    asks: VecDeque<Ask>,
    /// Diálogos deste documento até agora.
    count: u32,
    /// "Não mostrar mais" marcado: os próximos são cancelados na hora.
    muted: bool,
    /// Pixels da página quando o diálogo abriu. O processo dela está parado
    /// e não pinta: é o que aparece ao voltar para a aba.
    behind: Option<((u32, u32), Vec<u32>)>,
    leaving: Option<Leaving>,
    /// Nome e senha de um 401 ou 407 (`login.rs`).
    pub login: Option<login::Login>,
    /// Link de outro programa (`links.rs`).
    pub outside: Option<links::Outside>,
    /// O gesto que já valeu um pedido desses.
    pub outside_used: Option<Instant>,
    /// Rodada (`Shared::leave_round`) em que a pessoa já disse que sai.
    pass: Option<u64>,
}

impl Dialogs {
    /// Há uma pergunta aberta: a aba não pode ser descartada.
    pub fn busy(&self) -> bool {
        !self.asks.is_empty()
            || self.leaving.is_some()
            || self.login.is_some()
            || self.outside.is_some()
    }

    fn sheet(&self) -> Option<&Sheet> {
        let leave = self.leaving.as_ref().and_then(|l| l.sheet.as_ref());
        leave
            .or_else(|| self.login.as_ref().map(|l| &l.sheet))
            .or_else(|| self.asks.front().map(|a| &a.sheet))
            .or_else(|| self.outside.as_ref().map(|o| &o.sheet))
    }

    fn sheet_mut(&mut self) -> Option<&mut Sheet> {
        let leave = self.leaving.as_mut().and_then(|l| l.sheet.as_mut());
        leave
            .or_else(|| self.login.as_mut().map(|l| &mut l.sheet))
            .or_else(|| self.asks.front_mut().map(|a| &mut a.sheet))
            .or_else(|| self.outside.as_mut().map(|o| &mut o.sheet))
    }
}

/// Título de um diálogo. `origin`: `None` quando o documento não tem uma.
fn dialog_title(origin: Option<&str>, frame: bool) -> String {
    let site = origin
        .and_then(|o| o.strip_prefix("https://").or(o.strip_prefix("http://")))
        .map(|h| tail(h, MAX_HOST));
    match (site, frame) {
        (Some(h), false) => format!("{h} diz"),
        (Some(h), true) => format!("Um quadro de {h}, dentro desta página, diz"),
        (None, false) => "Esta página diz".into(),
        (None, true) => "Um quadro sem endereço, dentro desta página, diz".into(),
    }
}

impl TabContent {
    /// A aba não pode ser descartada em segundo plano: há uma pergunta
    /// aberta, algo que a página não quer perder ou um vídeo dela na janela
    /// flutuante.
    pub(super) fn keeps(&self) -> bool {
        self.dialogs.busy()
            || self
                .host
                .iter()
                .chain(self.frames.hosts())
                .any(|h| h.guards_exit() || crate::pip::owns(h.id))
    }
}

impl App {
    fn dialogs(&self, id: TabId) -> Option<&Dialogs> {
        Some(&self.tabs.get(id)?.content.as_ref()?.dialogs)
    }

    pub(super) fn dialogs_mut(&mut self, id: TabId) -> Option<&mut Dialogs> {
        Some(&mut self.tabs.get_mut(id)?.content.as_mut()?.dialogs)
    }

    /// Processo `hid` da aba: o da página ou o de um quadro dela.
    pub(super) fn host_in_tab(&self, id: TabId, hid: u64) -> Option<&Host> {
        let c = self.tabs.get(id)?.content.as_ref()?;
        c.host
            .as_ref()
            .filter(|h| h.id == hid)
            .or_else(|| c.frames.host(hid))
    }

    // --------------------------------------------------------- diálogos

    /// Um documento da aba chamou `alert`, `confirm` ou `prompt`.
    pub(super) fn on_dialog(&mut self, id: TabId, hid: u64, a: DialogAsk) {
        let Some(h) = self.host_in_tab(id, hid) else {
            return;
        };
        let root = self.host_of_tab(id).is_some_and(|r| r.id == hid);
        let origin = h.dialog_origin(a.nav);
        let refuse = self
            .dialogs(id)
            .map_or(true, |d| d.muted || d.leaving.is_some());
        if refuse {
            h.answer_dialog(a.id, None);
            return;
        }
        h.dialog_shown();
        let mut sheet = Sheet::new(
            dialog_title(origin.as_deref(), !root),
            clean(&a.text),
            "OK",
            (a.kind != DialogKind::Alert).then_some("Cancelar"),
        );
        if a.kind == DialogKind::Prompt {
            sheet.ask(Input::new("", &clean(&a.default), false));
        }
        let active = self.is_active(id);
        let behind = (active && self.page_valid).then(|| (self.page_size, self.page_px.clone()));
        let Some(c) = self.tabs.get_mut(id).and_then(|t| t.content.as_mut()) else {
            return;
        };
        // Quem espera agora é a pessoa, não a página.
        c.hung = false;
        let d = &mut c.dialogs;
        d.count += 1;
        if d.count > 1 {
            sheet.check = Some(false);
        }
        if behind.is_some() {
            d.behind = behind;
        }
        d.asks.push_back(Ask {
            host: hid,
            id: a.id,
            kind: a.kind,
            sheet,
        });
        if active {
            self.sheet_opened();
        } else {
            let site = self.tabs.get(id).map(|t| display_host(t.url()).to_string());
            self.push_toast(
                "Uma página espera por você".into(),
                site.unwrap_or_default(),
                Some(id),
                false,
            );
        }
    }

    /// Um cartão apareceu na aba à vista: o que estava aberto sobre a página
    /// sai, e a tela cheia dela também (o título tem de ser visto).
    pub(super) fn sheet_opened(&mut self) {
        self.close_fill_menu();
        self.close_picker();
        self.x.menu = None;
        self.hover_link = None;
        if matches!(self.fullscreen, Some(FullscreenMode::Page(_))) {
            self.set_fullscreen(None);
        }
        self.redraw();
    }

    /// Responde o diálogo da frente.
    fn answer_dialog(&mut self, id: TabId, choice: Choice) {
        let Some(d) = self.dialogs_mut(id) else {
            return;
        };
        let Some(ask) = d.asks.pop_front() else {
            return;
        };
        let mute = ask.sheet.check == Some(true);
        d.muted |= mute;
        let answer = (choice == Choice::Ok).then(|| {
            let typed = ask.sheet.inputs.into_iter().next();
            typed.map(|i| i.field.text).unwrap_or_default()
        });
        let done = d.asks.is_empty();
        // Os que já esperavam na fila também não aparecem.
        let rest: Vec<Ask> = if mute {
            d.asks.drain(..).collect()
        } else {
            Vec::new()
        };
        if done || mute {
            d.behind = None;
        }
        debug_assert!(
            ask.kind == DialogKind::Prompt || answer.as_deref().map_or(true, str::is_empty)
        );
        if let Some(h) = self.host_in_tab(id, ask.host) {
            h.answer_dialog(ask.id, answer);
        }
        for a in rest {
            if let Some(h) = self.host_in_tab(id, a.host) {
                h.answer_dialog(a.id, None);
            }
        }
        self.redraw();
    }

    fn cancel_dialogs(&mut self, id: TabId) {
        let Some(d) = self.dialogs_mut(id) else {
            return;
        };
        let all: Vec<Ask> = d.asks.drain(..).collect();
        d.behind = None;
        for a in all {
            if let Some(h) = self.host_in_tab(id, a.host) {
                h.answer_dialog(a.id, None);
            }
        }
    }

    /// Outro documento na aba: perguntas e respostas do anterior acabaram.
    pub(super) fn dialogs_new_page(&mut self, id: TabId) {
        let Some(d) = self.dialogs_mut(id) else {
            return;
        };
        let mut old = std::mem::take(d);
        // O login de uma navegação em curso não é do documento que saiu.
        d.login = old.login.take().filter(|l| l.nav.is_some());
        let left = old.leaving;
        // Quem pediria para ficar já não existe.
        if let Some(l) = left {
            self.go_ahead(id, l.then);
        }
    }

    /// O processo da página caiu: não há a quem responder.
    pub(super) fn dialogs_gone(&mut self, id: TabId) {
        self.dialogs_new_page(id);
    }

    // ------------------------------------------------------------- sair

    /// Consulta a página antes de a pessoa sair dela. `true`: espere; o
    /// `then` acontece depois, se ela confirmar.
    pub(super) fn hold_leave(&mut self, id: TabId, then: Leave) -> bool {
        let round = self.shared.leave_round.get();
        let Some(c) = self.tabs.get_mut(id).and_then(|t| t.content.as_mut()) else {
            return false;
        };
        if c.dialogs.pass == Some(round) || c.hung || c.crashed.is_some() {
            return false;
        }
        if let Some(l) = c.dialogs.leaving.as_mut() {
            if then.rank() >= l.then.rank() {
                l.then = then;
            }
            return true;
        }
        // Só quem escuta e onde a pessoa mexeu; um gesto num quadro vale
        // para a página que o contém.
        let touched = c
            .frames
            .hosts()
            .any(|h| crate::policy::activated(h.id, None));
        let root = c
            .host
            .iter()
            .filter(|h| h.guards_exit() || (touched && h.guarded()));
        let ask: Vec<&Host> = root
            .chain(c.frames.hosts().filter(|h| h.guards_exit()))
            .collect();
        if ask.is_empty() {
            return false;
        }
        let waiting: Vec<u64> = ask.iter().map(|h| h.id).collect();
        self.cancel_dialogs(id);
        let ask = self.shared.tick();
        let mut sent = Vec::new();
        for hid in waiting {
            let h = self.host_in_tab(id, hid);
            if h.is_some_and(|h| h.send(&ToRenderer::BeforeUnload(ask))) {
                sent.push(hid);
            }
        }
        if sent.is_empty() {
            return false;
        }
        if let Some(d) = self.dialogs_mut(id) {
            d.leaving = Some(Leaving {
                id: ask,
                then,
                since: Instant::now(),
                waiting: sent,
                sheet: None,
            });
        }
        self.redraw();
        true
    }

    /// Fechar a janela (ou o navegador) passa por todas as abas dela, uma de
    /// cada vez.
    pub(super) fn hold_window(&mut self, then: Leave) -> bool {
        let ids: Vec<TabId> = self.tabs.iter().map(|t| t.id).collect();
        ids.into_iter().any(|id| self.hold_leave(id, then.clone()))
    }

    /// Resposta de um processo ao `beforeunload`.
    pub(super) fn on_unload_done(&mut self, id: TabId, hid: u64, ask: u64, block: bool) {
        let Some(l) = self.dialogs_mut(id).and_then(|d| d.leaving.as_mut()) else {
            return;
        };
        let known = l.waiting.iter().position(|w| *w == hid);
        let (Some(at), true) = (known, l.id == ask && l.sheet.is_none()) else {
            return;
        };
        l.waiting.swap_remove(at);
        if !block {
            if l.waiting.is_empty() {
                self.leave_now(id);
            }
            return;
        }
        let closing = l.then.rank() > 0;
        let reload = matches!(
            &l.then,
            Leave::Go {
                push: false,
                replace: false,
                ..
            }
        );
        let (title, ok) = if reload {
            ("Recarregar sem salvar?", "Recarregar")
        } else {
            ("Sair sem salvar?", "Sair")
        };
        let mut sheet = Sheet::new(
            title.into(),
            "O que você mudou nesta página pode não ter sido salvo.".into(),
            ok,
            Some("Continuar aqui"),
        );
        sheet.icon = Icon::Warning;
        l.sheet = Some(sheet);
        // A pergunta é sobre a página: ela tem de estar à vista.
        if closing && !self.is_active(id) {
            if let Some(i) = self.tabs.index_of(id) {
                self.tabs.activate(i);
                self.after_switch();
            }
        }
        if closing {
            self.bring_to_front();
        }
        if self.is_active(id) {
            self.sheet_opened();
        }
    }

    /// Ninguém pediu para ficar, ou a pessoa confirmou.
    fn leave_now(&mut self, id: TabId) {
        let left = self.dialogs_mut(id).and_then(|d| d.leaving.take());
        if let Some(l) = left {
            self.go_ahead(id, l.then);
        }
    }

    fn go_ahead(&mut self, id: TabId, then: Leave) {
        let round = self.shared.leave_round.get();
        if let Some(d) = self.dialogs_mut(id) {
            d.pass = Some(round);
        }
        let stays = then.rank() == 0;
        match then {
            Leave::Go {
                url,
                push,
                replace,
                post,
            } => {
                if replace {
                    self.navigate_replacing(id, url, post);
                } else {
                    self.navigate_with(id, url, push, post);
                }
            }
            Leave::Traverse(delta) => self.traverse(id, delta),
            Leave::Close => {
                if let Some(i) = self.tabs.index_of(id) {
                    self.close_tab(i);
                }
            }
            Leave::Window => self.request_close_window(),
            Leave::Quit => self.shared.ask(windows::Request::Quit),
        }
        if let (true, Some(d)) = (stays, self.dialogs_mut(id)) {
            d.pass = None;
        }
        self.redraw();
    }

    /// "Continuar aqui".
    fn stay(&mut self, id: TabId) {
        if let Some(d) = self.dialogs_mut(id) {
            d.leaving = None;
        }
        // O que outras abas já tinham autorizado também não vale mais.
        let r = &self.shared.leave_round;
        r.set(r.get() + 1);
        if self.is_active(id) {
            self.sync_url_text();
        }
        self.redraw();
    }

    /// Páginas que não respondem não seguram ninguém; quadros que sumiram
    /// levam o diálogo junto.
    pub(super) fn dialogs_deadline(&mut self) -> Option<Instant> {
        let busy: Vec<TabId> = self
            .tabs
            .iter()
            .filter(|t| t.content.as_ref().is_some_and(|c| c.dialogs.busy()))
            .map(|t| t.id)
            .collect();
        let mut next: Option<Instant> = None;
        for id in busy {
            let gone: Vec<u64> = self
                .dialogs(id)
                .into_iter()
                .flat_map(|d| d.asks.iter().map(|a| a.host))
                .filter(|h| self.host_in_tab(id, *h).map_or(true, |h| !h.alive()))
                .collect();
            // Outra navegação (ou o botão de parar) tomou o lugar da que
            // pedia login.
            let seq = self.tabs.get(id).map(|t| t.nav_seq);
            let Some(d) = self.dialogs_mut(id) else {
                continue;
            };
            let past = d
                .login
                .as_ref()
                .is_some_and(|l| l.nav.is_some() && l.nav != seq);
            if past {
                d.login = None;
                self.redraw();
            }
            let Some(d) = self.dialogs_mut(id) else {
                continue;
            };
            if !gone.is_empty() {
                d.asks.retain(|a| !gone.contains(&a.host));
                self.redraw();
            }
            let due = self
                .dialogs(id)
                .and_then(|d| d.leaving.as_ref())
                .filter(|l| l.sheet.is_none())
                .map(|l| l.since + LEAVE_WAIT);
            match due {
                Some(at) if at <= Instant::now() => self.leave_now(id),
                Some(at) => next = Some(next.map_or(at, |n| n.min(at))),
                None => {}
            }
        }
        next
    }

    // ------------------------------------------------- o cartão à vista

    fn front_sheet(&self) -> Option<&Sheet> {
        if self.tabs.is_empty() {
            return None;
        }
        self.tabs.active().content.as_ref()?.dialogs.sheet()
    }

    fn front_sheet_mut(&mut self) -> Option<&mut Sheet> {
        if self.tabs.is_empty() {
            return None;
        }
        let c = self.tabs.active_mut().content.as_mut()?;
        c.dialogs.sheet_mut()
    }

    /// Há uma pergunta sobre a página à vista: ela não recebe entrada.
    pub(super) fn sheet_shown(&self) -> bool {
        self.front_sheet().is_some()
    }

    /// O cartão tem um campo com o foco (texto do IME).
    pub(super) fn sheet_typing(&self) -> bool {
        !self.typing_elsewhere() && self.front_sheet().is_some_and(Sheet::typing)
    }

    pub(super) fn sheet_insert(&mut self, s: &str) -> bool {
        !self.typing_elsewhere() && self.front_sheet_mut().is_some_and(|c| c.insert(s))
    }

    /// O teclado é do endereço ou da busca: um cartão que aparece não toma
    /// o que a pessoa está digitando.
    fn typing_elsewhere(&self) -> bool {
        self.url_focus || self.find.typing()
    }

    fn sheet_choice(&mut self, choice: Choice) {
        if self.tabs.is_empty() {
            return;
        }
        let id = self.tabs.active().id;
        let leaving = self
            .dialogs(id)
            .is_some_and(|d| d.leaving.as_ref().is_some_and(|l| l.sheet.is_some()));
        match (leaving, choice) {
            (true, Choice::Ok) => return self.leave_now(id),
            (true, Choice::Cancel) => return self.stay(id),
            _ => {}
        }
        let ok = choice == Choice::Ok;
        let Some(d) = self.dialogs_mut(id) else {
            return;
        };
        if let Some(l) = d.login.take() {
            self.answer_login(l, ok);
        } else if d.asks.is_empty() {
            if let Some(o) = d.outside.take() {
                self.answer_outside(o, ok);
            }
        } else {
            self.answer_dialog(id, choice);
        }
    }

    pub(super) fn sheet_key(&mut self, ev: &KeyEvent) -> bool {
        if self.typing_elsewhere() {
            return false;
        }
        let mods = self.mods;
        let Some(done) = self.front_sheet_mut().and_then(|c| c.key(ev, mods)) else {
            return false;
        };
        if let Some(choice) = done {
            self.sheet_choice(choice);
        }
        self.redraw();
        true
    }

    pub(super) fn sheet_move(&mut self, x: f32, y: f32) -> bool {
        let (card, fonts) = (self.geom().card, self.fonts.clone());
        let Some(c) = self.front_sheet_mut() else {
            return false;
        };
        let over = c.contains(card, &fonts, x, y);
        if c.point(card, &fonts, x, y) {
            self.redraw();
        }
        over
    }

    /// Clique no cartão, ou na página atrás dele (que não o recebe).
    pub(super) fn sheet_click(&mut self, button: MouseButton) -> bool {
        let (x, y) = self.mouse;
        let (card, fonts) = (self.geom().card, self.fonts.clone());
        let on_page = self.hit(x, y) == Hit::Page;
        let shift = self.mods.shift_key();
        let Some(c) = self.front_sheet_mut() else {
            return false;
        };
        let inside = c.contains(card, &fonts, x, y);
        let choice = (inside && button == MouseButton::Left)
            .then(|| c.click(card, &fonts, x, y, shift))
            .flatten();
        // A barra de busca continua usável ao lado do cartão.
        let on_find = self.find_bar_rect().is_some_and(|r| r.contains(x, y));
        if !inside && (!on_page || on_find) {
            return false;
        }
        if self.url_focus {
            self.blur_url();
        }
        self.find.focus = false;
        if let Some(choice) = choice {
            self.sheet_choice(choice);
        }
        self.redraw();
        true
    }

    pub(super) fn sheet_wheel(&mut self, dy: f32) -> bool {
        let (x, y) = self.mouse;
        let (card, fonts) = (self.geom().card, self.fonts.clone());
        let Some(c) = self.front_sheet_mut() else {
            return false;
        };
        let over = c.contains(card, &fonts, x, y);
        if over {
            c.wheel(card, &fonts, dy);
            self.redraw();
        }
        over
    }

    pub(super) fn paint_sheet(&self, p: &mut Painter) {
        if let Some(c) = self.front_sheet() {
            c.paint(p, self.geom().card);
        }
    }

    /// Voltando a uma aba parada num diálogo: a página não pinta, então
    /// aparece como estava quando ele abriu.
    pub(super) fn restore_behind(&mut self) {
        if self.page_valid || self.tabs.is_empty() {
            return;
        }
        let Some(((ow, oh), px)) = self
            .tabs
            .active()
            .content
            .as_ref()
            .and_then(|c| c.dialogs.behind.as_ref())
        else {
            return;
        };
        let (w, h) = self.page_size;
        let cw = w.min(*ow) as usize;
        for y in 0..h.min(*oh) as usize {
            let (src, dst) = (y * *ow as usize, y * w as usize);
            self.page_px[dst..dst + cw].copy_from_slice(&px[src..src + cw]);
        }
        self.page_valid = true;
        self.full = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_say_who_is_talking() {
        let t = |o, f| dialog_title(o, f);
        assert_eq!(t(Some("https://exemplo.com"), false), "exemplo.com diz");
        assert_eq!(
            t(Some("http://127.0.0.1:8000"), false),
            "127.0.0.1:8000 diz"
        );
        assert_eq!(
            t(Some("https://anuncio.net"), true),
            "Um quadro de anuncio.net, dentro desta página, diz"
        );
        for o in [None, Some("file://"), Some("null")] {
            assert_eq!(t(o, false), "Esta página diz");
            assert!(t(o, true).starts_with("Um quadro sem endereço"));
        }
        let long = format!("https://banco.com.br.{}.golpe.net", "x".repeat(200));
        assert!(t(Some(&long), false).ends_with(".golpe.net diz"));
    }

    #[test]
    fn closing_beats_navigating() {
        let go = Leave::Go {
            url: "https://a.test/".into(),
            push: true,
            replace: false,
            post: None,
        };
        assert!(go.rank() < Leave::Close.rank());
        assert_eq!(go.rank(), Leave::Traverse(-1).rank());
        assert!(Leave::Close.rank() < Leave::Window.rank());
        assert!(Leave::Window.rank() < Leave::Quit.rank());
    }
}
