//! Senhas e endereços na janela: o menu do campo em foco e a oferta de
//! salvar um login. Os dois são desenhados pelo navegador, por cima da
//! página; ela não os vê nem sabe o que há neles.
//!
//! O que a página diz (que campo está em foco, onde, o que foi enviado) é
//! só um pedido: o menu abre com um clique ou uma seta que a janela viu, a
//! origem vem da trava do processo e é conferida de novo na escolha.

use std::collections::HashMap;

use rush_gfx::Rect;
use rush_ipc::fill::{FieldInfo, FieldKind, FillCmd, FillEvent, FillWhat, Hidden};
use rush_vault::{Offer, Secret};

use super::panels::panel_bg;
use super::*;
use crate::{autofill, passwords};

/// Um clique logo que o menu aparece não escolhe nada: a página poderia ter
/// posto o campo sob um clique que a pessoa já estava dando.
const ARM: Duration = Duration::from_millis(400);
/// Entre o clique (ou a seta) e a página dizer que o campo ganhou o foco.
const ASK: Duration = Duration::from_millis(700);
/// Depois do envio, tempo para a página trocar o formulário por outra coisa.
const SETTLE: Duration = Duration::from_millis(1200);
/// Se o campo de senha continua lá depois disto, o login não deu certo.
const GIVE_UP: Duration = Duration::from_secs(10);
/// Entrada do menu e do cartão.
const SLIDE: f32 = 0.14;

const ROW: f32 = 46.0;
const MAX_ROWS: usize = 6;

/// O campo em foco numa aba, com o que a janela sabe por conta própria.
#[derive(Clone)]
struct Field {
    host: u64,
    nav: u64,
    /// Da trava do processo.
    origin: String,
    info: FieldInfo,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Pick {
    Login(u64),
    Generated,
    Address(u64),
    Manage(&'static str),
}

struct Row {
    icon: Icon,
    title: String,
    sub: String,
    /// De quem é o endereço (terceira linha).
    who: String,
    pick: Pick,
}

struct FillMenu {
    field: Field,
    rows: Vec<Row>,
    /// Senha sugerida, se há um campo para ela.
    generated: Option<Secret>,
    /// O site é HTTP: a senha vai sem cifra.
    plain: bool,
    sel: Option<usize>,
    first: usize,
    at: Instant,
}

/// Login enviado, à espera de sinal de que deu certo.
struct Pending {
    origin: String,
    username: String,
    password: Secret,
    at: Instant,
}

struct SaveOffer {
    what: Offer,
    login: Pending,
    hover: Option<usize>,
    /// Botão com o foco do teclado (`F6`).
    focus: Option<usize>,
}

#[derive(Default)]
pub(super) struct FillUi {
    fields: HashMap<TabId, Field>,
    /// Clique ou seta à espera do foco: quando e onde (px da página).
    asked: Option<(Instant, Option<(f32, f32)>)>,
    menu: Option<FillMenu>,
    /// O clique que fechou o menu não o reabre.
    closed: Option<Instant>,
    pending: HashMap<TabId, Pending>,
    offers: HashMap<TabId, SaveOffer>,
    /// A aba mostra um campo de senha? (`None`: ainda não disse)
    login_form: HashMap<TabId, bool>,
}

/// Texto que veio da página ou do cofre, numa linha e sem controles nem
/// marcas de direção (que embaralhariam o que está em volta).
fn clean(s: &str) -> String {
    s.chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(*c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(200)
        .collect()
}

fn is_plain(origin: &str) -> bool {
    let host = origin.strip_prefix("http://").unwrap_or("");
    let bare = super::panels::bare_host(origin);
    !host.is_empty()
        && !(bare == "localhost" || bare.ends_with(".localhost") || bare == "::1")
        && !bare.starts_with("127.")
}

fn user_or_none(u: &str) -> String {
    let u = clean(u);
    if u.is_empty() {
        "Sem usuário".into()
    } else {
        u
    }
}

/// O que oferecer num campo.
fn rows_for(
    f: &Field,
    s: &crate::settings::Autofill,
    v: &rush_vault::Vault,
    generated: &mut Option<Secret>,
) -> Vec<Row> {
    let g = &f.info.group;
    let kind = f.info.kind;
    let has_pass = g.contains(&FieldKind::CurrentPassword);
    let mut rows = Vec::new();
    // Um e-mail no meio de um endereço é do endereço, não do login.
    let contact = g.iter().any(|k| !k.is_login() && *k != FieldKind::Email);
    let login_field = matches!(kind, FieldKind::Username | FieldKind::CurrentPassword)
        || (kind == FieldKind::Email
            && !g.contains(&FieldKind::NewPassword)
            && (has_pass || !contact));
    if s.passwords && login_field {
        for l in v.logins_for(&f.origin) {
            // Só o que o formulário tem lugar para receber.
            if l.username.is_empty() && !has_pass {
                continue;
            }
            rows.push(Row {
                icon: Icon::Key,
                title: user_or_none(&l.username),
                sub: match (has_pass, l.username.is_empty() || kind_is_alone(g)) {
                    (true, false) => "Preenche usuário e senha".into(),
                    (true, true) => "Preenche a senha".into(),
                    (false, _) => "Preenche o usuário".into(),
                },
                who: String::new(),
                pick: Pick::Login(l.id),
            });
        }
        if !rows.is_empty() {
            rows.push(Row {
                icon: Icon::Settings,
                title: "Gerenciar senhas".into(),
                sub: String::new(),
                who: String::new(),
                pick: Pick::Manage(passwords::page::PAGE),
            });
            return rows;
        }
    }
    if s.passwords && kind == FieldKind::NewPassword {
        let max = if f.info.max_len == 0 {
            20
        } else {
            usize::from(f.info.max_len).min(20)
        };
        // Campo curto demais para uma senha forte: nada a sugerir.
        if let Some(p) = (max >= 8).then(|| rush_vault::generate(max).ok()).flatten() {
            rows.push(Row {
                icon: Icon::Key,
                title: "Usar senha forte".into(),
                sub: p.reveal().into(),
                who: String::new(),
                pick: Pick::Generated,
            });
            *generated = Some(p);
        }
        return rows;
    }
    if s.addresses && !kind.is_password() {
        for a in v.addresses() {
            let values = autofill::address_values(a, g);
            // O próprio campo precisa de um valor; senão a oferta não faz
            // sentido ali.
            let Some((_, first)) = values.iter().find(|(k, _)| *k == kind) else {
                continue;
            };
            let what = autofill::describe(values.iter().map(|v| v.0));
            let who = clean(&a.summary());
            rows.push(Row {
                icon: Icon::Person,
                title: clean(first),
                sub: what,
                who,
                pick: Pick::Address(a.id),
            });
        }
        if !rows.is_empty() {
            rows.push(Row {
                icon: Icon::Settings,
                title: "Gerenciar endereços".into(),
                sub: String::new(),
                who: String::new(),
                pick: Pick::Manage("about:passwords#enderecos"),
            });
        }
    }
    rows
}

/// Só senhas no formulário (sem campo de usuário).
fn kind_is_alone(g: &[FieldKind]) -> bool {
    !g.iter()
        .any(|k| matches!(k, FieldKind::Username | FieldKind::Email))
}

impl FillMenu {
    /// Endereços: três linhas, e largura para dizer tudo o que preenchem.
    fn wide(&self) -> bool {
        self.rows.iter().any(|r| !r.who.is_empty())
    }

    fn row_h(&self) -> f32 {
        if self.wide() {
            ROW + 14.0
        } else {
            ROW
        }
    }

    fn visible(&self) -> usize {
        self.rows.len().min(MAX_ROWS)
    }

    fn top(&self) -> f32 {
        if self.plain {
            30.0
        } else {
            0.0
        }
    }

    fn select(&mut self, i: usize) {
        self.sel = Some(i);
        self.first = self
            .first
            .clamp((i + 1).saturating_sub(MAX_ROWS), i)
            .min(self.rows.len() - self.visible());
    }

    fn row_at(&self, r: Rect, x: f32, y: f32) -> Option<usize> {
        let from = r.y + 6.0 + self.top();
        if !r.contains(x, y) || y < from {
            return None;
        }
        let k = ((y - from) / self.row_h()) as usize;
        (k < self.visible()).then_some(self.first + k)
    }
}

impl App {
    // ----------------------------------------------------- o que a página diz

    pub(super) fn on_fill(&mut self, id: TabId, host: u64, origin: String, ev: FillEvent) {
        let active = self.is_active(id);
        match ev.what {
            FillWhat::Focus(None) => {
                self.x.fill.fields.remove(&id);
                if active {
                    self.close_fill_menu();
                }
            }
            FillWhat::Focus(Some(info)) => {
                let field = Field {
                    host,
                    nav: ev.nav,
                    origin,
                    info,
                };
                self.x.fill.fields.insert(id, field.clone());
                if !active {
                    return;
                }
                let Some(m) = &self.x.fill.menu else {
                    self.answer_ask();
                    return;
                };
                // Aberto, o menu não segue o campo: outro lugar, outro
                // pedido.
                let same = m.field.info.form == field.info.form
                    && m.field.nav == field.nav
                    && m.field.info.rect == field.info.rect
                    && m.field.info.group == field.info.group;
                if !same {
                    self.close_fill_menu();
                    self.answer_ask();
                }
            }
            FillWhat::LoginForm(on) => {
                self.x.fill.login_form.insert(id, on);
            }
            FillWhat::Submitted {
                username, password, ..
            } => self.on_login_sent(id, origin, username, password),
        }
    }

    fn on_login_sent(&mut self, id: TabId, origin: String, username: String, password: Hidden) {
        let password = Secret::new(password.0);
        if crate::profile::is_private() || !self.cfg.s.autofill.offer_save {
            return;
        }
        if passwords::lock()
            .offer(&origin, &username, password.reveal())
            .is_none()
        {
            return;
        }
        self.x.fill.offers.remove(&id);
        self.x.fill.pending.insert(
            id,
            Pending {
                origin,
                username,
                password,
                at: Instant::now(),
            },
        );
        self.redraw();
    }

    /// Documento novo na aba.
    pub(super) fn fill_committed(&mut self, id: TabId) {
        self.x.fill.login_form.remove(&id);
        self.x.fill.fields.remove(&id);
        if self.is_active(id) {
            self.close_fill_menu();
        }
        // A oferta vive enquanto a pessoa ainda está no que se seguiu ao
        // login.
        let old = |o: &SaveOffer| o.login.at.elapsed() > Duration::from_secs(20);
        if self.x.fill.offers.get(&id).is_some_and(old) {
            self.x.fill.offers.remove(&id);
        }
    }

    pub(super) fn fill_forget_tab(&mut self, id: TabId) {
        let f = &mut self.x.fill;
        f.fields.remove(&id);
        f.login_form.remove(&id);
        f.pending.remove(&id);
        f.offers.remove(&id);
    }

    /// Logins à espera e entradas animadas. Devolve quando olhar de novo.
    pub(super) fn fill_deadline(&mut self) -> Option<Instant> {
        let now = Instant::now();
        let mut shown = false;
        let ids: Vec<TabId> = self.x.fill.pending.keys().copied().collect();
        for id in ids {
            let Some(t) = self.tabs.get(id) else {
                self.fill_forget_tab(id);
                continue;
            };
            let loading = t.loading;
            let form = self.x.fill.login_form.get(&id).copied();
            let Some(age) = self.x.fill.pending.get(&id).map(|p| p.at.elapsed()) else {
                continue;
            };
            if age < SETTLE || (loading && age < GIVE_UP * 3) {
                continue;
            }
            match form {
                Some(false) => {
                    let Some(login) = self.x.fill.pending.remove(&id) else {
                        continue;
                    };
                    let what = passwords::lock().offer(
                        &login.origin,
                        &login.username,
                        login.password.reveal(),
                    );
                    if let Some(what) = what {
                        let login = Pending { at: now, ..login };
                        self.x.fill.offers.insert(
                            id,
                            SaveOffer {
                                what,
                                login,
                                hover: None,
                                focus: None,
                            },
                        );
                        shown = true;
                    }
                }
                // O formulário de login continua na tela: a senha estava
                // errada, ou a pessoa ainda está nele.
                _ if age >= GIVE_UP => {
                    self.x.fill.pending.remove(&id);
                }
                _ => {}
            }
        }
        let sliding = |at: Instant| at.elapsed().as_secs_f32() < SLIDE + 0.05;
        let anim = self.x.fill.menu.as_ref().is_some_and(|m| sliding(m.at))
            || self.active_offer().is_some_and(|o| sliding(o.login.at));
        if shown || anim {
            self.full = true;
            if let Some(w) = &self.win {
                w.window.request_redraw();
            }
        }
        if anim {
            return Some(now + Duration::from_millis(16));
        }
        (!self.x.fill.pending.is_empty()).then(|| now + Duration::from_millis(200))
    }

    // ----------------------------------------------------------------- menu

    /// A pessoa clicou na página (px dela).
    pub(super) fn fill_clicked(&mut self, x: f32, y: f32) {
        let just_closed = |t: Instant| t.elapsed() < Duration::from_millis(60);
        if self.x.fill.closed.take().is_some_and(just_closed) {
            return;
        }
        self.x.fill.asked = Some((Instant::now(), Some((x, y))));
        self.answer_ask();
    }

    /// A página disse que o último clique caiu num `<iframe>`.
    pub(super) fn fill_click_was_elsewhere(&mut self) {
        self.x.fill.asked = None;
        self.close_fill_menu();
    }

    /// Abre o menu se o campo em foco é o que a pessoa pediu.
    fn answer_ask(&mut self) {
        let Some((at, point)) = self.x.fill.asked else {
            return;
        };
        if at.elapsed() > ASK {
            self.x.fill.asked = None;
            return;
        }
        if self.tabs.is_empty() || self.url_focus || self.find.typing() {
            return;
        }
        let Some(f) = self.x.fill.fields.get(&self.tabs.active().id) else {
            return;
        };
        // O gesto foi num `<iframe>`, mesmo que por cima do campo.
        let frame = self
            .tabs
            .active()
            .content
            .as_ref()
            .is_some_and(|c| match point {
                Some(_) => c.frames.hovered(),
                None => c.frames.focused(),
            });
        if frame {
            self.x.fill.asked = None;
            return;
        }
        let [fx, fy, fw, fh] = f.info.rect;
        if point.is_some_and(|(x, y)| !Rect::new(fx, fy, fw, fh).contains(x, y)) {
            return;
        }
        self.x.fill.asked = None;
        let f = f.clone();
        self.open_fill_menu(f, point.is_none());
    }

    fn open_fill_menu(&mut self, field: Field, keyboard: bool) -> bool {
        // Um pedido do navegador (permissão, menu) já está na frente.
        if self.x.menu.is_some() || self.ctx_menu.is_some() || self.x.finder.is_some() {
            return false;
        }
        passwords::refresh();
        let mut generated = None;
        let rows = rows_for(
            &field,
            &self.cfg.s.autofill,
            &passwords::lock(),
            &mut generated,
        );
        if rows.is_empty() {
            return false;
        }
        let plain = is_plain(&field.origin) && field.info.group.iter().any(|k| k.is_password());
        self.x.fill.menu = Some(FillMenu {
            field,
            rows,
            generated,
            plain,
            sel: keyboard.then_some(0),
            first: 0,
            at: Instant::now(),
        });
        self.redraw();
        true
    }

    pub(super) fn close_fill_menu(&mut self) {
        if self.x.fill.menu.take().is_some() {
            self.redraw();
        }
    }

    /// Onde o menu está: sob o campo, ou acima dele se não couber.
    fn fill_menu_rect(&self) -> Option<Rect> {
        let m = self.x.fill.menu.as_ref()?;
        let card = self.geom().card;
        let z = self.active_zoom();
        let [fx, fy, fw, fh] = m.field.info.rect.map(|v| v * z);
        let min = if m.wide() { 470.0 } else { 280.0 };
        let w = fw.clamp(min, min.max(420.0)).min(card.w - 16.0);
        let h = m.visible() as f32 * m.row_h() + 12.0 + m.top();
        let x = (card.x + fx).clamp(card.x + 8.0, (card.right() - w - 8.0).max(card.x + 8.0));
        let below = card.y + fy + fh + 4.0;
        let above = card.y + fy - h - 4.0;
        let y = if below + h <= card.bottom() - 8.0 || above < card.y + 8.0 {
            below.min(card.bottom() - h - 8.0)
        } else {
            above
        };
        Some(Rect::new(x, y.max(card.y + 8.0), w, h))
    }

    fn fill_pick(&mut self, i: usize) {
        let Some(m) = self.x.fill.menu.as_ref() else {
            return;
        };
        if m.at.elapsed() < ARM {
            return;
        }
        let Some(m) = self.x.fill.menu.take() else {
            return;
        };
        self.redraw();
        let Some(pick) = m.rows.get(i).map(|r| r.pick) else {
            return;
        };
        if let Pick::Manage(url) = pick {
            self.new_tab(url, false);
            self.blur_url();
            return;
        }
        let (nav, form) = (m.field.nav, m.field.info.form);
        // O documento que recebe é o mesmo que pediu, pela trava de agora.
        let id = self.tabs.active().id;
        let Some(h) = self.host_of_tab(id).filter(|h| {
            h.id == m.field.host && h.fill_origin(nav).as_deref() == Some(m.field.origin.as_str())
        }) else {
            return;
        };
        let now = crate::json::now_secs();
        let cmd = match pick {
            Pick::Login(id) => {
                let mut v = passwords::lock();
                let Some(l) = v.login(id).filter(|l| l.origin == m.field.origin) else {
                    return;
                };
                // A senha só vai se há onde pôr.
                let wants = m.field.info.group.contains(&FieldKind::CurrentPassword);
                let cmd = FillCmd::Login {
                    nav,
                    form,
                    username: l.username.clone(),
                    password: Hidden(if wants {
                        l.password.reveal().into()
                    } else {
                        String::new()
                    }),
                };
                let _ = v.touch(id, now);
                cmd
            }
            Pick::Generated => match m.generated {
                Some(p) => FillCmd::NewPassword {
                    nav,
                    form,
                    password: Hidden(p.reveal().into()),
                },
                None => return,
            },
            Pick::Address(id) => {
                let v = passwords::lock();
                let Some(a) = v.addresses().iter().find(|a| a.id == id) else {
                    return;
                };
                FillCmd::Address {
                    nav,
                    form,
                    values: autofill::address_values(a, &m.field.info.group),
                }
            }
            Pick::Manage(_) => return,
        };
        h.send(&ToRenderer::Fill(cmd));
    }

    // ------------------------------------------------------ oferta de salvar

    fn active_offer(&self) -> Option<&SaveOffer> {
        if self.tabs.is_empty() {
            return None;
        }
        self.x.fill.offers.get(&self.tabs.active().id)
    }

    fn active_offer_mut(&mut self) -> Option<&mut SaveOffer> {
        if self.tabs.is_empty() {
            return None;
        }
        let id = self.tabs.active().id;
        self.x.fill.offers.get_mut(&id)
    }

    /// O cartão e os botões: salvar, nunca, agora não.
    fn offer_rects(&self) -> Option<(Rect, [Rect; 3])> {
        self.active_offer()?;
        let c = self.geom().card;
        let w = 372.0f32.min(c.w - 24.0);
        // Abaixo do aviso de pop-up, que fica no mesmo canto.
        let popup = self.x.popups.contains_key(&self.tabs.active().id);
        let y = c.y + if popup { 98.0 } else { 12.0 };
        let r = Rect::new(c.right() - w - 12.0, y, w, 156.0);
        let by = r.bottom() - 44.0;
        let save = Rect::new(r.right() - 14.0 - 92.0, by, 92.0, 30.0);
        let later = Rect::new(save.x - 8.0 - 92.0, by, 92.0, 30.0);
        let never = Rect::new(r.x + 14.0, by, 126.0, 30.0);
        Some((r, [save, never, later]))
    }

    fn answer_offer(&mut self, button: usize) {
        let id = self.tabs.active().id;
        let Some(o) = self.x.fill.offers.remove(&id) else {
            return;
        };
        self.redraw();
        let l = &o.login;
        let r = match button {
            0 => passwords::lock()
                .save(
                    &l.origin,
                    &l.username,
                    l.password.reveal(),
                    crate::json::now_secs(),
                )
                .map(|_| "Senha salva"),
            1 => passwords::lock()
                .set_never(&l.origin, true)
                .map(|()| "O Rush não pergunta mais neste site"),
            _ => return,
        };
        let host = clean(rush_vault::display_origin(&l.origin));
        match r {
            Ok(done) => self.push_toast(done.into(), host, None, false),
            Err(e) => self.push_toast("Não foi possível salvar".into(), e, None, true),
        }
    }

    // -------------------------------------------------------------- entrada

    pub(super) fn fill_shown(&self) -> bool {
        self.x.fill.menu.is_some() || self.active_offer().is_some()
    }

    pub(super) fn fill_move(&mut self, x: f32, y: f32) -> bool {
        let mut over = false;
        let mut changed = false;
        if let Some(r) = self.fill_menu_rect() {
            over = r.contains(x, y);
            if let Some(m) = self.x.fill.menu.as_mut() {
                if let Some(i) = m.row_at(r, x, y).filter(|i| m.sel != Some(*i)) {
                    m.sel = Some(i);
                    changed = true;
                }
            }
        }
        if let Some((r, buttons)) = self.offer_rects() {
            let hover = buttons.iter().position(|b| b.contains(x, y) && !over);
            over |= r.contains(x, y);
            if let Some(o) = self.active_offer_mut().filter(|o| o.hover != hover) {
                o.hover = hover;
                changed = true;
            }
        }
        if changed {
            self.redraw();
        }
        over
    }

    pub(super) fn fill_click(&mut self, button: MouseButton) -> bool {
        let (x, y) = self.mouse;
        if let Some(r) = self.fill_menu_rect() {
            if r.contains(x, y) {
                let row = self.x.fill.menu.as_ref().and_then(|m| m.row_at(r, x, y));
                if let (MouseButton::Left, Some(i)) = (button, row) {
                    self.fill_pick(i);
                }
                return true;
            }
            self.close_fill_menu();
            self.x.fill.closed = Some(Instant::now());
        }
        if let Some((r, buttons)) = self.offer_rects().filter(|o| o.0.contains(x, y)) {
            let _ = r;
            let hit = buttons.iter().position(|b| b.contains(x, y));
            let armed = self
                .active_offer()
                .is_some_and(|o| o.login.at.elapsed() >= ARM);
            if let (MouseButton::Left, Some(i), true) = (button, hit, armed) {
                self.answer_offer(i);
            }
            return true;
        }
        false
    }

    pub(super) fn fill_wheel(&mut self, dy: f32) -> bool {
        let (x, y) = self.mouse;
        let over = self.fill_menu_rect().is_some_and(|r| r.contains(x, y));
        if !over {
            // A página vai rolar: o campo sai de baixo do menu.
            self.close_fill_menu();
            return false;
        }
        if let Some(m) = self.x.fill.menu.as_mut() {
            let max = m.rows.len() - m.visible();
            m.first = if dy > 0.0 {
                (m.first + 1).min(max)
            } else {
                m.first.saturating_sub(1)
            };
            self.redraw();
        }
        true
    }

    /// Teclas do menu e do cartão. `true`: usada aqui.
    pub(super) fn fill_key(&mut self, key: &Key) -> bool {
        let Key::Named(k) = key else {
            // Digitou: a escolha agora é da pessoa.
            self.close_fill_menu();
            return false;
        };
        let plain = !self.mods.control_key() && !self.mods.alt_key() && !self.mods.super_key();
        if let Some(m) = self.x.fill.menu.as_mut() {
            let n = m.rows.len();
            match k {
                NamedKey::ArrowDown => m.select(m.sel.map_or(0, |i| (i + 1) % n)),
                NamedKey::ArrowUp => m.select(m.sel.map_or(n - 1, |i| (i + n - 1) % n)),
                NamedKey::Home => m.select(0),
                NamedKey::End => m.select(n - 1),
                NamedKey::Enter => {
                    let Some(i) = m.sel else {
                        self.close_fill_menu();
                        return false;
                    };
                    self.fill_pick(i);
                }
                NamedKey::Escape => {
                    self.close_fill_menu();
                    return true;
                }
                // Só modificador: espera a tecla.
                NamedKey::Shift | NamedKey::Control | NamedKey::Alt | NamedKey::Super => {
                    return false
                }
                _ => {
                    self.close_fill_menu();
                    return false;
                }
            }
            self.redraw();
            return true;
        }
        if let Some(o) = self.active_offer_mut() {
            match (k, o.focus) {
                (NamedKey::F6, f) if plain => {
                    o.focus = if f.is_some() { None } else { Some(0) };
                }
                (NamedKey::Tab | NamedKey::ArrowRight | NamedKey::ArrowDown, Some(i)) => {
                    // Na ordem da tela: nunca, agora não, salvar.
                    o.focus = Some([1, 2, 0][i]);
                }
                (NamedKey::ArrowLeft | NamedKey::ArrowUp, Some(i)) => {
                    o.focus = Some([2, 0, 1][i]);
                }
                (NamedKey::Enter | NamedKey::Space, Some(i)) => self.answer_offer(i),
                (NamedKey::Escape, Some(_)) => self.answer_offer(2),
                _ => return false,
            }
            self.redraw();
            return true;
        }
        // Seta para baixo num campo em foco abre o menu.
        if *k == NamedKey::ArrowDown && plain && !self.url_focus && !self.find.typing() {
            if self.tabs.is_empty() || self.x_has_field() {
                return false;
            }
            let id = self.tabs.active().id;
            if let Some(f) = self.x.fill.fields.get(&id).cloned() {
                return self.open_fill_menu(f, true);
            }
        }
        false
    }

    // -------------------------------------------------------------- desenho

    fn slide(&self, at: Instant) -> f32 {
        if self.ui_anim.reduced_motion {
            return 0.0;
        }
        let t = (at.elapsed().as_secs_f32() / SLIDE).min(1.0);
        (1.0 - t).powi(3) * -8.0
    }

    pub(super) fn paint_fill(&self, p: &mut Painter) {
        self.paint_offer(p);
        let (Some(r), Some(m)) = (self.fill_menu_rect(), self.x.fill.menu.as_ref()) else {
            return;
        };
        let th = self.cfg.theme;
        let r = Rect::new(r.x, r.y + self.slide(m.at), r.w, r.h);
        let now = Instant::now();
        panel_bg(p, r, 12.0);
        let (f, small) = (FontSpec::new(13.0), FontSpec::new(11.5));
        if m.plain {
            let ir = Rect::new(r.x + 14.0, r.y + 12.0, 15.0, 15.0);
            icons::draw(
                p,
                Icon::Warning,
                ir,
                th.warning(),
                &icons::IconState::IDLE,
                now,
            );
            let t = p.ellipsize("Site sem HTTPS: a senha vai sem cifra", small, r.w - 50.0);
            p.text(r.x + 36.0, r.y + 24.0, &t, small, th.dim);
        }
        let step = m.row_h();
        for (k, row) in m.rows.iter().enumerate().skip(m.first).take(m.visible()) {
            let y = r.y + 6.0 + m.top() + (k - m.first) as f32 * step;
            let rr = Rect::new(r.x + 6.0, y, r.w - 12.0, step);
            if m.sel == Some(k) {
                p.rrect(rr, 8.0, th.active);
            }
            let ir = Rect::new(rr.x + 9.0, y + (step - 18.0) / 2.0, 18.0, 18.0);
            let ink = if matches!(row.pick, Pick::Manage(_)) {
                th.dim
            } else {
                th.accent
            };
            icons::draw(p, row.icon, ir, ink, &icons::IconState::IDLE, now);
            let w = rr.w - 50.0;
            if row.sub.is_empty() {
                let t = p.ellipsize(&row.title, f, w);
                p.text(rr.x + 38.0, y + step / 2.0 + 5.0, &t, f, th.dim);
            } else {
                let t = p.ellipsize(&row.title, f, w);
                p.text(rr.x + 38.0, y + 20.0, &t, f, th.text);
                let t = p.ellipsize(&row.sub, small, w);
                p.text(rr.x + 38.0, y + 36.0, &t, small, th.dim);
                if !row.who.is_empty() {
                    let t = p.ellipsize(&row.who, small, w);
                    p.text(rr.x + 38.0, y + 51.0, &t, small, th.dim);
                }
            }
        }
        if m.rows.len() > m.visible() {
            // Trilho fino: há mais do que cabe.
            let h = m.visible() as f32 * step;
            let k = h / m.rows.len() as f32;
            let y = r.y + 6.0 + m.top() + m.first as f32 * k;
            p.rrect(
                Rect::new(r.right() - 5.0, y, 3.0, k * m.visible() as f32),
                1.5,
                th.outline,
            );
        }
    }

    fn paint_offer(&self, p: &mut Painter) {
        let (Some((r, buttons)), Some(o)) = (self.offer_rects(), self.active_offer()) else {
            return;
        };
        let dy = self.slide(o.login.at);
        let mv = |r: Rect| Rect::new(r.x, r.y + dy, r.w, r.h);
        let r = mv(r);
        let th = self.cfg.theme;
        panel_bg(p, r, 14.0);
        let badge = Rect::new(r.x + 14.0, r.y + 14.0, 34.0, 34.0);
        p.rrect(badge, 10.0, th.accent.fade(0.2));
        let ir = Rect::new(badge.x + 8.0, badge.y + 8.0, 18.0, 18.0);
        icons::draw(
            p,
            Icon::Key,
            ir,
            th.accent,
            &icons::IconState::IDLE,
            Instant::now(),
        );
        let update = matches!(o.what, Offer::Update(_));
        let title = if update {
            "Atualizar a senha salva?"
        } else {
            "Salvar a senha?"
        };
        let bold = FontSpec::new(14.0).bold();
        let (f, small) = (FontSpec::new(13.0), FontSpec::new(12.0));
        p.text(r.x + 60.0, r.y + 28.0, title, bold, th.text);
        let host = clean(rush_vault::display_origin(&o.login.origin));
        let host = p.ellipsize(&host, small, r.w - 76.0);
        p.text(r.x + 60.0, r.y + 46.0, &host, small, th.dim);
        let line = Rect::new(r.x + 14.0, r.y + 60.0, r.w - 28.0, 36.0);
        p.rrect(line, 8.0, th.field);
        let user = p.ellipsize(&user_or_none(&o.login.username), f, line.w - 120.0);
        p.text_in(line, line.x + 12.0, &user, f, th.text);
        // Sempre o mesmo tanto de pontos: o tamanho também é segredo.
        for i in 0..8 {
            let x = line.right() - 12.0 - 8.0 * i as f32 - 4.0;
            p.rrect(Rect::new(x, line.y + 16.0, 4.0, 4.0), 2.0, th.dim);
        }
        let main = if update { "Atualizar" } else { "Salvar" };
        for (i, (b, label)) in buttons
            .iter()
            .zip([main, "Nunca neste site", "Agora não"])
            .enumerate()
        {
            let b = mv(*b);
            let hot = o.hover == Some(i);
            let (bg, ink, bf) = match i {
                0 if hot => (
                    ui::lerp_color(th.accent, th.tint, 0.18),
                    th.on_accent,
                    FontSpec::new(12.5).bold(),
                ),
                0 => (th.accent, th.on_accent, FontSpec::new(12.5).bold()),
                _ => (
                    if hot { th.active } else { th.field },
                    th.text,
                    FontSpec::new(12.5),
                ),
            };
            if o.focus == Some(i) {
                let ring = Rect::new(b.x - 3.0, b.y - 3.0, b.w + 6.0, b.h + 6.0);
                p.stroke_rrect(ring, 11.0, 2.0, th.accent);
            }
            p.rrect(b, 8.0, bg);
            let w = p.measure(label, bf);
            p.text_in(b, b.x + (b.w - w) / 2.0, label, bf, ink);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rush_vault::{Address, Vault};

    fn field(origin: &str, kind: FieldKind, group: &[FieldKind]) -> Field {
        Field {
            host: 1,
            nav: 1,
            origin: origin.into(),
            info: FieldInfo {
                form: 3,
                kind,
                rect: [0.0, 0.0, 200.0, 30.0],
                empty: true,
                group: group.to_vec(),
                max_len: 0,
            },
        }
    }

    const ON: crate::settings::Autofill = crate::settings::Autofill {
        offer_save: true,
        passwords: true,
        addresses: true,
    };

    fn vault() -> Vault {
        let mut v = Vault::open(None, false);
        v.save("https://loja.exemplo", "ana", "segredo-1", 1)
            .unwrap();
        v.save("https://loja.exemplo:8443", "bia", "segredo-2", 1)
            .unwrap();
        v.put_address(Address {
            name: "Ana Souza".into(),
            email: "ana@exemplo.com".into(),
            ..Address::default()
        })
        .unwrap();
        v
    }

    fn titles(f: &Field, s: &crate::settings::Autofill) -> Vec<String> {
        let mut g = None;
        rows_for(f, s, &vault(), &mut g)
            .into_iter()
            .map(|r| r.title)
            .collect()
    }

    const LOGIN: [FieldKind; 2] = [FieldKind::Username, FieldKind::CurrentPassword];

    #[test]
    fn only_the_exact_origin_sees_its_accounts() {
        let at = |o: &str| titles(&field(o, FieldKind::Username, &LOGIN), &ON);
        assert_eq!(at("https://loja.exemplo"), ["ana", "Gerenciar senhas"]);
        assert_eq!(at("https://loja.exemplo:8443"), ["bia", "Gerenciar senhas"]);
        for o in [
            "http://loja.exemplo",
            "https://www.loja.exemplo",
            "https://loja.exemplo.mau.com",
            "https://malloja.exemplo",
        ] {
            assert!(at(o).is_empty(), "{o}");
        }
    }

    #[test]
    fn rows_never_carry_a_password() {
        let mut g = None;
        let f = field("https://loja.exemplo", FieldKind::CurrentPassword, &LOGIN);
        for r in rows_for(&f, &ON, &vault(), &mut g) {
            assert!(!r.title.contains("segredo") && !r.sub.contains("segredo"));
        }
    }

    #[test]
    fn the_email_of_an_address_form_is_not_a_login() {
        let at = |g: &[FieldKind]| {
            let t = titles(&field("https://loja.exemplo", FieldKind::Email, g), &ON);
            t.last().cloned().unwrap_or_default()
        };
        use FieldKind as K;
        assert_eq!(at(&[K::Email]), "Gerenciar senhas");
        assert_eq!(at(&[K::Email, K::CurrentPassword]), "Gerenciar senhas");
        assert_eq!(at(&[K::Name, K::Email, K::Tel]), "Gerenciar endereços");
    }

    #[test]
    fn switches_turn_each_part_off() {
        let off = crate::settings::Autofill {
            passwords: false,
            ..ON
        };
        let f = field("https://loja.exemplo", FieldKind::CurrentPassword, &LOGIN);
        assert!(titles(&f, &off).is_empty());
        let mail = field("https://x.exemplo", FieldKind::Email, &[FieldKind::Email]);
        assert_eq!(titles(&mail, &ON)[0], "ana@exemplo.com");
        let off = crate::settings::Autofill {
            addresses: false,
            ..ON
        };
        assert!(titles(&mail, &off).is_empty());
    }

    #[test]
    fn suggests_a_password_that_fits_the_field() {
        let mut f = field(
            "https://x.exemplo",
            FieldKind::NewPassword,
            &[FieldKind::NewPassword],
        );
        f.info.max_len = 12;
        let mut g = None;
        assert_eq!(rows_for(&f, &ON, &vault(), &mut g).len(), 1);
        assert_eq!(g.unwrap().reveal().len(), 12);
        f.info.max_len = 6;
        assert!(rows_for(&f, &ON, &vault(), &mut None).is_empty());
    }

    #[test]
    fn page_text_cannot_disturb_the_panel() {
        assert_eq!(clean("ana\u{202e}moc\n\t"), "anamoc");
        assert_eq!(user_or_none("\u{200e}"), "Sem usuário");
        assert!(is_plain("http://loja.exemplo"));
        assert!(!is_plain("https://loja.exemplo"));
        assert!(!is_plain("http://127.0.0.1:8000"));
        assert!(!is_plain("http://localhost:8000"));
        assert!(is_plain("http://localhost.mau.com"));
    }
}
