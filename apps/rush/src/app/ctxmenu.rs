//! Menu do botão direito: na página (também dentro dos quadros), pela tecla
//! Menu e na barra de endereço.
//!
//! O processo da página só conta o que há no ponto (`rush_ipc::ctxmenu`), e
//! só é ouvido uma vez depois de cada clique direito, ou tecla, que esta
//! janela viu. Os rótulos, os endereços que abrem e a área de transferência
//! ficam deste lado.

use rush_ipc::{MediaOp, MenuAsk, MenuCmd, MenuData, MenuFile, MenuOrder};

use super::panels::{web_to_disk, MenuAction, MenuItem};
use super::sheet::clean;
use super::urledit::Step;
use super::*;
use crate::downloads;
use crate::shortcuts::Action;

/// Depois do gesto, o pedido de menu vale por este tempo (a página pode
/// estar ocupada).
const WAIT: Duration = Duration::from_secs(10);
/// O menu de uma palavra errada espera as sugestões até aqui.
const SPELL_WAIT: Duration = Duration::from_millis(400);
/// Trecho da seleção no rótulo "Buscar", em caracteres.
const LABEL: usize = 28;
/// Texto que vai para o buscador, em caracteres.
const QUERY: usize = 500;

/// De onde veio o menu aberto.
#[derive(Clone, Copy)]
struct From {
    tab: TabId,
    /// Processo que respondeu (o da página ou o de um quadro).
    host: u64,
    nav: u64,
    /// Ponto na página, em px CSS, para "Inspecionar".
    at: (f32, f32),
}

/// Imagem pedida ao processo da página.
struct Wanted {
    id: u32,
    host: u64,
    save: bool,
}

#[derive(Default)]
pub(super) struct Ctx {
    /// Gesto que espera o menu: a aba, quando, e se foi pelo teclado.
    due: Option<(TabId, Instant, bool)>,
    from: Option<From>,
    wanted: Option<Wanted>,
    seq: u32,
    held: Option<Held>,
}

/// Menu à espera das sugestões do corretor.
struct Held {
    id: u32,
    tab: TabId,
    host: u64,
    ask: MenuAsk,
    keyboard: bool,
    until: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Place {
    Tab,
    Window,
    Private,
}

/// Item do menu do botão direito.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum CtxAction {
    Open(String, Place),
    SaveUrl(String),
    CopyText(String),
    Search(String),
    /// Comando para o campo em foco, ou para a seleção da página.
    Edit(MenuCmd),
    /// Põe a palavra no dicionário da pessoa.
    Learn(String),
    /// Aceita a palavra até o Rush fechar.
    Ignore(String),
    Paste,
    /// Num texto com formatação, só as letras.
    PastePlain,
    CopyImage(u32),
    /// Imagem que só existe na página (`data:`, `blob:`).
    SaveImage(u32),
    Media(u32, MediaOp),
    Inspect,
    UrlCut,
    UrlCopy,
    UrlPaste,
    UrlPasteGo,
    UrlSelectAll,
}

impl CtxAction {
    pub fn icon(&self) -> Option<Icon> {
        Some(match self {
            CtxAction::Open(..) => Icon::NewWindow,
            CtxAction::SaveUrl(_) | CtxAction::SaveImage(_) => Icon::Download,
            CtxAction::CopyText(_) => Icon::Link,
            CtxAction::Search(_) => Icon::Search,
            CtxAction::Edit(MenuCmd::Copy) | CtxAction::CopyImage(_) | CtxAction::UrlCopy => {
                Icon::Copy
            }
            CtxAction::Media(_, MediaOp::Mute) => Icon::Speaker,
            CtxAction::Media(_, MediaOp::Loop) => Icon::Reload,
            CtxAction::Media(_, MediaOp::Pip) => Icon::NewWindow,
            _ => return None,
        })
    }

    /// O atalho que faz o mesmo.
    pub fn hint(&self) -> Option<&'static str> {
        Some(match self {
            CtxAction::Edit(MenuCmd::Undo) => "Ctrl+Z",
            CtxAction::Edit(MenuCmd::Redo) => "Ctrl+Y",
            CtxAction::Edit(MenuCmd::Cut) | CtxAction::UrlCut => "Ctrl+X",
            CtxAction::Edit(MenuCmd::Copy) | CtxAction::UrlCopy => "Ctrl+C",
            CtxAction::Paste | CtxAction::UrlPaste => "Ctrl+V",
            CtxAction::PastePlain => "Ctrl+Shift+V",
            CtxAction::Edit(MenuCmd::Delete) => "Delete",
            CtxAction::Edit(MenuCmd::SelectAll) | CtxAction::UrlSelectAll => "Ctrl+A",
            _ => return None,
        })
    }
}

/// O que a janela sabe e a página não.
struct Around<'a> {
    /// Endereço da aba.
    url: &'a str,
    /// O pedido veio de um quadro.
    frame: bool,
    can_back: bool,
    can_forward: bool,
    can_shot: bool,
    search: &'a str,
    /// Há texto para colar.
    clip: bool,
    /// Sugestões para a palavra errada.
    fixes: &'a [String],
}

/// Junta os itens em grupos com uma linha entre eles.
#[derive(Default)]
struct Groups {
    items: Vec<MenuItem>,
    split: bool,
}

impl Groups {
    fn put(&mut self, label: impl Into<String>, action: Option<MenuAction>) {
        if std::mem::take(&mut self.split) && !self.items.is_empty() {
            self.items.push(MenuItem {
                label: String::new(),
                action: None,
            });
        }
        self.items.push(MenuItem {
            label: label.into(),
            action,
        });
    }

    fn add(&mut self, label: impl Into<String>, on: bool, a: CtxAction) {
        self.put(label, on.then_some(MenuAction::Ctx(a)));
    }

    fn act(&mut self, label: &str, on: bool, a: Action) {
        self.put(label, on.then_some(MenuAction::Act(a)));
    }

    fn next(&mut self) {
        self.split = true;
    }
}

fn is_web(url: &str) -> bool {
    let l = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    l.starts_with("http://") || l.starts_with("https://")
}

/// Um trecho da página numa linha só, sem marcas invisíveis.
fn one_line(text: &str, max: usize) -> String {
    let t = clean(text);
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    t.chars().take(max).collect()
}

/// O que se copia de um link: o endereço, ou só o destino de um `mailto:`
/// ou `tel:`.
fn link_text(link: &str) -> (&'static str, String) {
    let bare = |n: usize| {
        let to = link[n..].split('?').next().unwrap_or("");
        // Aqui o `+` é ele mesmo (`tel:+55`), não um espaço.
        rush_core::percent_decode(&to.replace('+', "%2B"))
    };
    let l = link.get(..7).unwrap_or(link).to_ascii_lowercase();
    if l == "mailto:" {
        ("Copiar endereço de e-mail", bare(7))
    } else if l.starts_with("tel:") {
        ("Copiar número de telefone", bare(4))
    } else {
        ("Copiar endereço do link", link.to_string())
    }
}

/// Os itens para o que a página contou.
fn page_items(a: &MenuAsk, around: &Around) -> Vec<MenuItem> {
    let mut g = Groups::default();
    let opens = |u: &str| {
        navigable(u) && !web_to_disk(around.url, u) && !(around.frame && u.starts_with("file:"))
    };
    let mut page = true;
    if let Some(w) = a.wrong.as_ref().filter(|_| a.edit.is_some()) {
        for f in around.fixes {
            let put = CtxAction::Edit(MenuCmd::Replace(f.clone()));
            g.add(one_line(f, QUERY), true, put);
        }
        if around.fixes.is_empty() {
            g.put("Sem sugestões", None);
        }
        g.next();
        if crate::spell::word_ok(&w.word) {
            let learn = CtxAction::Learn(w.word.clone());
            g.add("Adicionar ao dicionário", true, learn);
        }
        g.add("Ignorar", true, CtxAction::Ignore(w.word.clone()));
        g.next();
    }
    if let Some(link) = &a.link {
        page = false;
        if opens(link) {
            for (label, place) in [
                ("Abrir link em nova aba", Place::Tab),
                ("Abrir link em nova janela", Place::Window),
                ("Abrir link em janela privada", Place::Private),
            ] {
                g.add(label, true, CtxAction::Open(link.clone(), place));
            }
            g.next();
        }
        if is_web(link) {
            g.add("Salvar link como…", true, CtxAction::SaveUrl(link.clone()));
        }
        let (label, text) = link_text(link);
        g.add(label, true, CtxAction::CopyText(text));
        if let Some(plain) = rush_net::tracking::strip(link) {
            let label = "Copiar link sem rastreamento";
            g.add(label, true, CtxAction::CopyText(plain));
        }
        g.next();
    }
    if let Some(i) = &a.image {
        page = false;
        let web = is_web(&i.url);
        if web {
            let open = CtxAction::Open(i.url.clone(), Place::Tab);
            g.add("Abrir imagem em nova aba", true, open);
        }
        let save = if web {
            CtxAction::SaveUrl(i.url.clone())
        } else {
            CtxAction::SaveImage(i.node)
        };
        g.add("Salvar imagem como…", true, save);
        g.add("Copiar imagem", true, CtxAction::CopyImage(i.node));
        if web {
            let copy = CtxAction::CopyText(i.url.clone());
            g.add("Copiar endereço da imagem", true, copy);
        }
        g.next();
    }
    if let Some(m) = &a.media {
        page = false;
        let mut op = |on: bool, yes: &str, no: &str, op| {
            g.add(
                if on { yes } else { no },
                true,
                CtxAction::Media(m.node, op),
            );
        };
        op(m.paused, "Reproduzir", "Pausar", MediaOp::PlayPause);
        op(m.muted, "Ativar o som", "Desativar o som", MediaOp::Mute);
        op(m.looped, "Parar de repetir", "Repetir", MediaOp::Loop);
        op(
            m.controls,
            "Esconder os controles",
            "Mostrar os controles",
            MediaOp::Controls,
        );
        if m.pip || m.can_pip {
            op(
                m.pip,
                "Sair do picture-in-picture",
                "Abrir em picture-in-picture",
                MediaOp::Pip,
            );
        }
        g.next();
        if is_web(&m.url) {
            let [open, save, copy] = if m.video {
                [
                    "Abrir vídeo em nova aba",
                    "Salvar vídeo como…",
                    "Copiar endereço do vídeo",
                ]
            } else {
                [
                    "Abrir áudio em nova aba",
                    "Salvar áudio como…",
                    "Copiar endereço do áudio",
                ]
            };
            g.add(open, true, CtxAction::Open(m.url.clone(), Place::Tab));
            g.add(save, true, CtxAction::SaveUrl(m.url.clone()));
            g.add(copy, true, CtxAction::CopyText(m.url.clone()));
            g.next();
        }
    }
    let picked = a.selection.as_deref().map(|t| one_line(t, QUERY));
    let picked = picked.filter(|t| !t.is_empty());
    if let Some(e) = &a.edit {
        page = false;
        let edit = CtxAction::Edit;
        g.add("Desfazer", e.undo, edit(MenuCmd::Undo));
        g.add("Refazer", e.redo, edit(MenuCmd::Redo));
        g.next();
        g.add("Recortar", e.copy && e.write, edit(MenuCmd::Cut));
        g.add("Copiar", e.copy, edit(MenuCmd::Copy));
        g.add("Colar", e.write && around.clip, CtxAction::Paste);
        if e.rich {
            let label = "Colar sem formatação";
            g.add(label, e.write && around.clip, CtxAction::PastePlain);
        }
        g.add("Apagar", e.copy && e.write, edit(MenuCmd::Delete));
        g.add("Selecionar tudo", e.select_all, edit(MenuCmd::SelectAll));
        g.next();
    } else if picked.is_some() {
        page = false;
        g.add("Copiar", true, CtxAction::Edit(MenuCmd::Copy));
    }
    if let Some(text) = picked {
        let mut short: String = text.chars().take(LABEL).collect();
        if short.len() < text.len() {
            short = format!("{}…", short.trim_end());
        }
        let label = format!("Buscar “{short}” no {}", around.search);
        g.add(label, true, CtxAction::Search(text));
        g.next();
    }
    if page {
        g.act("Voltar", around.can_back, Action::Back);
        g.act("Avançar", around.can_forward, Action::Forward);
        g.act("Recarregar", true, Action::Reload);
        g.next();
        let source = crate::view_source::available(around.url);
        g.act("Salvar página…", source, Action::SavePage);
        g.act("Imprimir…", true, Action::Print);
        g.act("Capturar tela", around.can_shot, Action::Screenshot);
        let all = CtxAction::Edit(MenuCmd::SelectAll);
        g.add("Selecionar tudo", true, all);
        g.next();
        g.act("Ver código-fonte", source, Action::ViewSource);
    }
    g.add("Inspecionar", true, CtxAction::Inspect);
    g.items
}

/// O menu da barra de endereço. `go`: o que "Colar e ir" faz com o texto da
/// área de transferência (`true`: busca; `None`: nada a colar).
fn url_items(selected: bool, empty: bool, go: Option<bool>) -> Vec<MenuItem> {
    let mut g = Groups::default();
    g.add("Recortar", selected, CtxAction::UrlCut);
    g.add("Copiar", selected, CtxAction::UrlCopy);
    g.add("Colar", go.is_some(), CtxAction::UrlPaste);
    let label = if go == Some(true) {
        "Colar e buscar"
    } else {
        "Colar e ir"
    };
    g.add(label, go.is_some(), CtxAction::UrlPasteGo);
    g.next();
    g.add("Selecionar tudo", !empty, CtxAction::UrlSelectAll);
    g.items
}

/// O texto da área de transferência como entra na barra de endereço.
fn url_clip(clip: &str) -> String {
    let t: String = clip.chars().filter(|c| !c.is_control()).collect();
    t.trim().to_string()
}

/// Põe a imagem na área de transferência: PNG com a transparência e, para o
/// resto do Windows, os pixels sobre branco.
fn copy_image(w: u32, h: u32, rgba: &[u8]) -> Result<(), String> {
    let png = rush_image::encode_png_rgba(rgba, w, h)?;
    rush_sys::clipboard_set_image(&png, &over_white(rgba), w, h).map_err(|e| e.to_string())
}

fn over_white(rgba: &[u8]) -> Vec<u32> {
    let mix = |c: u8, a: u8| (u32::from(c) * u32::from(a) + 255 * (255 - u32::from(a)) + 127) / 255;
    rgba.chunks_exact(4)
        .map(|p| 0xff00_0000 | mix(p[0], p[3]) << 16 | mix(p[1], p[3]) << 8 | mix(p[2], p[3]))
        .collect()
}

impl App {
    /// O botão direito foi solto na página, ou a tecla Menu foi apertada: o
    /// próximo pedido de menu da aba da frente vale.
    pub(super) fn expect_menu(&mut self, keyboard: bool) {
        self.ctx.due = (!self.tabs.is_empty() && !self.print_shown())
            .then(|| (self.tabs.active().id, Instant::now(), keyboard));
    }

    /// A página (ou um quadro dela) disse o que há no ponto. `host`: quem.
    pub(super) fn on_menu_ask(&mut self, tab: TabId, host: u64, a: &MenuAsk) {
        let Some((for_tab, at, keyboard)) = self.ctx.due.take() else {
            return;
        };
        if for_tab != tab || at.elapsed() > WAIT {
            return;
        }
        self.ctx.held = None;
        let Some(w) = a.wrong.clone().filter(|_| a.edit.is_some()) else {
            return self.show_page_menu(tab, host, a, keyboard, &[]);
        };
        self.ctx.seq = self.ctx.seq.wrapping_add(1);
        let id = self.ctx.seq;
        self.ctx.held = Some(Held {
            id,
            tab,
            host,
            ask: a.clone(),
            keyboard,
            until: Instant::now() + SPELL_WAIT,
        });
        let Some(win) = self.win.as_ref().map(|w| w.window.id()) else {
            return;
        };
        let proxy = self.proxy.clone();
        crate::spell::suggest(w, move |list| {
            let _ = proxy.send_event(UserEvent::Spelling(win, id, list));
        });
    }

    /// As sugestões do corretor chegaram: o menu já pode abrir.
    pub(super) fn on_spelling(&mut self, id: u32, list: Vec<String>) {
        if let Some(h) = self.ctx.held.take_if(|h| h.id == id) {
            self.show_page_menu(h.tab, h.host, &h.ask, h.keyboard, &list);
        }
    }

    /// Sem resposta a tempo, o menu abre assim mesmo.
    pub(super) fn spelling_deadline(&mut self) -> Option<Instant> {
        let now = Instant::now();
        if let Some(h) = self.ctx.held.take_if(|h| h.until <= now) {
            self.show_page_menu(h.tab, h.host, &h.ask, h.keyboard, &[]);
        }
        self.ctx.held.as_ref().map(|h| h.until)
    }

    /// As páginas desta janela conferem de novo o que está escrito.
    pub(super) fn spell_again(&self) {
        let all = ToRenderer::Spelled(Default::default());
        for c in self.tabs.iter().filter_map(|t| t.content.as_ref()) {
            for h in c.host.iter().chain(c.frames.hosts()) {
                h.send(&all);
            }
        }
    }

    fn show_page_menu(
        &mut self,
        tab: TabId,
        host: u64,
        a: &MenuAsk,
        keyboard: bool,
        fixes: &[String],
    ) {
        if !self.is_active(tab) || self.sheet_shown() {
            return;
        }
        let t = self.tabs.active();
        let root = self.host_of_tab(tab).map(|h| h.id);
        let search = self.cfg.s.search_name();
        let around = Around {
            url: t.url(),
            frame: root != Some(host),
            can_back: t.history.can_back(),
            can_forward: t.history.can_forward(),
            can_shot: self.page_valid && self.crashed().is_none(),
            search: &search,
            clip: a.edit.is_some_and(|e| e.write) && rush_sys::clipboard_offers(),
            fixes,
        };
        let items = page_items(a, &around);
        let card = self.geom().card;
        let zoom = self.active_zoom();
        // Um ponto fora da página não leva o menu para longe dela.
        let x = (card.x + a.x * zoom).clamp(card.x, card.right());
        let y = (card.y + a.y * zoom).clamp(card.y, card.bottom());
        self.open_menu(x, y, items);
        self.ctx.from = Some(From {
            tab,
            host,
            nav: a.nav,
            at: (a.x, a.y),
        });
        if keyboard {
            self.menu_first();
        }
    }

    /// Botão direito na barra de endereço.
    pub(super) fn open_url_menu(&mut self) {
        if !self.url_focus {
            self.focus_url();
        }
        self.omni.clear();
        let clip = rush_sys::clipboard_get().map(|c| url_clip(&c));
        let go = clip.filter(|c| !c.is_empty()).map(|c| self.is_search(&c));
        let (x, y) = self.mouse;
        let items = url_items(self.url_sel_range().is_some(), self.url_text.is_empty(), go);
        self.open_menu(x, y, items);
    }

    /// Manda ao processo de onde veio o menu. É um gesto da pessoa: a
    /// página pode, por exemplo, escrever na área de transferência.
    pub(super) fn menu_send(&mut self, cmd: MenuCmd) {
        let Some(from) = self.ctx.from else { return };
        let order = ToRenderer::Menu(MenuOrder { nav: from.nav, cmd });
        let Some(c) = self.tabs.get(from.tab).and_then(|t| t.content.as_ref()) else {
            return;
        };
        let root = c.host.as_ref();
        let Some(h) = root
            .filter(|h| h.id == from.host)
            .or_else(|| c.frames.host(from.host))
        else {
            return;
        };
        for id in [Some(h.id), root.map(|r| r.id)].into_iter().flatten() {
            crate::policy::note_activation(id);
        }
        h.send(&order);
    }

    pub(super) fn run_ctx_action(&mut self, a: CtxAction) {
        match a {
            CtxAction::Open(url, place) => match place {
                Place::Tab => self.new_background_tab(url),
                Place::Window => self.shared.ask(windows::Request::NewWindow(vec![url])),
                Place::Private => self.shared.ask(windows::Request::Private(vec![url])),
            },
            CtxAction::SaveUrl(url) => {
                let from = self.ctx.from.map(|f| f.tab);
                let page = from
                    .and_then(|id| self.tabs.get(id))
                    .map(|t| t.url().to_string())
                    .filter(|u| is_web(u));
                self.save_job(move || {
                    downloads::start_as(&url, page);
                });
            }
            CtxAction::CopyText(t) => rush_sys::clipboard_set(&t),
            CtxAction::Search(t) => {
                let url = self.cfg.s.search_url(&t);
                self.new_tab(&url, false);
            }
            CtxAction::Edit(cmd) => self.menu_send(cmd),
            CtxAction::Paste => self.paste_from_menu(false),
            CtxAction::PastePlain => self.paste_from_menu(true),
            CtxAction::Learn(w) => {
                // As outras janelas ficam sabendo pelas configurações.
                crate::settings::store().update(|s| {
                    let words = &mut s.spell.words;
                    if words.len() < crate::settings::MAX_WORDS && !words.contains(&w) {
                        words.push(w);
                    }
                });
            }
            CtxAction::Ignore(w) => {
                crate::spell::ignore(&w);
                self.spell_again();
            }
            CtxAction::CopyImage(node) => self.want_image(node, false),
            CtxAction::SaveImage(node) => self.want_image(node, true),
            CtxAction::Media(node, op) => self.menu_send(MenuCmd::Media { node, op }),
            CtxAction::Inspect => {
                if let Some(f) = self.ctx.from {
                    self.devtools_inspect_at(f.at.0, f.at.1);
                }
            }
            CtxAction::UrlCut => self.url_copy(true),
            CtxAction::UrlCopy => self.url_copy(false),
            CtxAction::UrlPaste => {
                self.url_paste();
                self.redraw();
            }
            CtxAction::UrlPasteGo => {
                let clip = rush_sys::clipboard_get().map(|c| url_clip(&c));
                if let Some(clip) = clip.filter(|c| !c.is_empty()) {
                    let url = self.resolve_typed(&clip);
                    self.url_open(url, false);
                }
            }
            CtxAction::UrlSelectAll => {
                self.url_select_all();
                self.redraw();
            }
        }
    }

    /// Copia (ou recorta) o que está selecionado na barra de endereço.
    pub(super) fn url_copy(&mut self, cut: bool) {
        let Some(t) = self.url_selected_text().map(str::to_string) else {
            return;
        };
        rush_sys::clipboard_set(&t);
        if cut {
            self.url_note(Step::Other);
            self.url_delete_selection();
            self.update_autocomplete(false);
            self.redraw();
        }
    }

    /// Cola na barra de endereço.
    pub(super) fn url_paste(&mut self) {
        let Some(clip) = rush_sys::clipboard_get() else {
            return;
        };
        let clip = url_clip(&clip);
        self.url_note(Step::Other);
        self.url_ed.pasted = true;
        self.url_delete_selection();
        self.url_text.insert_str(self.url_cursor, &clip);
        self.url_cursor += clip.len();
        self.url_anchor = self.url_cursor;
        self.update_autocomplete(true);
    }

    /// Fora da thread da janela: o "salvar como" espera a pessoa.
    pub(super) fn save_job(&mut self, f: impl FnOnce() + Send + 'static) {
        let _ = std::thread::Builder::new()
            .name("rush-download-start".into())
            .spawn(f);
        self.redraw();
    }

    fn want_image(&mut self, node: u32, save: bool) {
        let Some(from) = self.ctx.from else { return };
        self.ctx.seq = self.ctx.seq.wrapping_add(1);
        let id = self.ctx.seq;
        self.ctx.wanted = Some(Wanted {
            id,
            host: from.host,
            save,
        });
        self.menu_send(MenuCmd::Image {
            id,
            node,
            pixels: !save,
        });
    }

    /// A imagem pedida chegou. Só a que a pessoa acabou de pedir, uma vez.
    pub(super) fn on_menu_file(&mut self, host: u64, f: MenuFile) {
        let fits = |w: &Wanted| w.id == f.id && w.host == host;
        if !self.ctx.wanted.as_ref().is_some_and(fits) {
            return;
        }
        let Some(want) = self.ctx.wanted.take() else {
            return;
        };
        let failed = match (want.save, f.data) {
            (
                false,
                MenuData::Pixels {
                    width,
                    height,
                    rgba,
                },
            ) => {
                let _ = std::thread::Builder::new()
                    .name("rush-copy-image".into())
                    .spawn(move || copy_image(width, height, &rgba));
                false
            }
            (true, MenuData::File(bytes)) => match crate::savepage::image_kind(&bytes) {
                Some((ext, mime)) => {
                    self.save_job(move || {
                        // Uma falha ao gravar aparece na lista de downloads.
                        let _ = downloads::save_as(&format!("imagem.{ext}"), mime, &bytes);
                    });
                    false
                }
                None => true,
            },
            _ => true,
        };
        if failed {
            let title = if want.save {
                "A imagem não foi salva"
            } else {
                "A imagem não foi copiada"
            };
            let body = "Não deu para ler a imagem da página.";
            self.push_toast(title.into(), body.into(), None, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rush_ipc::{MenuEdit, MenuImage, MenuMedia};

    fn around() -> Around<'static> {
        Around {
            url: "https://site.test/p",
            frame: false,
            can_back: false,
            can_forward: true,
            can_shot: true,
            search: "DuckDuckGo",
            clip: true,
            fixes: &[],
        }
    }

    /// Os rótulos; os desligados entre parênteses, as linhas como `-`.
    fn labels(items: &[MenuItem]) -> Vec<String> {
        items
            .iter()
            .map(|i| match &i.action {
                _ if i.label.is_empty() => "-".into(),
                Some(_) => i.label.clone(),
                None => format!("({})", i.label),
            })
            .collect()
    }

    fn has(items: &[MenuItem], a: CtxAction) -> bool {
        items
            .iter()
            .any(|i| i.action == Some(MenuAction::Ctx(a.clone())))
    }

    #[test]
    fn an_empty_spot_has_the_page_items() {
        let items = page_items(&MenuAsk::default(), &around());
        let want = [
            "(Voltar)",
            "Avançar",
            "Recarregar",
            "-",
            "Salvar página…",
            "Imprimir…",
            "Capturar tela",
            "Selecionar tudo",
            "-",
            "Ver código-fonte",
            "Inspecionar",
        ];
        assert_eq!(labels(&items), want);
    }

    #[test]
    fn a_linked_image_has_both_groups() {
        let a = MenuAsk {
            link: Some("https://outro.test/x?utm_source=a".into()),
            image: Some(MenuImage {
                node: 4,
                url: "https://site.test/i.png".into(),
            }),
            ..MenuAsk::default()
        };
        let items = page_items(&a, &around());
        let want = [
            "Abrir link em nova aba",
            "Abrir link em nova janela",
            "Abrir link em janela privada",
            "-",
            "Salvar link como…",
            "Copiar endereço do link",
            "Copiar link sem rastreamento",
            "-",
            "Abrir imagem em nova aba",
            "Salvar imagem como…",
            "Copiar imagem",
            "Copiar endereço da imagem",
            "-",
            "Inspecionar",
        ];
        assert_eq!(labels(&items), want);
        assert!(has(
            &items,
            CtxAction::CopyText("https://outro.test/x".into())
        ));
    }

    #[test]
    fn what_cannot_open_from_a_page_is_not_offered() {
        let of = |url: &str, w: &Around| {
            let a = MenuAsk {
                link: Some(url.into()),
                ..MenuAsk::default()
            };
            labels(&page_items(&a, w))
        };
        let copy_only = ["Copiar endereço do link", "-", "Inspecionar"];
        for bad in [
            "javascript:alert(1)",
            "file:///C:/Windows/win.ini",
            "data:text/html,x",
            "about:settings",
            "ms-msdt:x",
        ] {
            assert_eq!(of(bad, &around()), copy_only, "{bad}");
        }
        // Um arquivo aberto do disco leva a outro; um quadro dentro dele, não.
        let mut disk = around();
        disk.url = "file:///C:/a.html";
        assert_eq!(of("file:///C:/b.html", &disk)[0], "Abrir link em nova aba");
        disk.frame = true;
        assert_eq!(of("file:///C:/b.html", &disk), copy_only);
        assert_eq!(
            link_text("mailto:ana%40x.test?subject=oi"),
            ("Copiar endereço de e-mail", "ana@x.test".into())
        );
        assert_eq!(link_text("TEL:+5511").1, "+5511");
        // Uma imagem embutida se salva pelos bytes da página.
        let a = MenuAsk {
            image: Some(MenuImage {
                node: 9,
                url: "data:image/png;base64,AA".into(),
            }),
            ..MenuAsk::default()
        };
        let items = page_items(&a, &around());
        assert!(has(&items, CtxAction::SaveImage(9)));
        assert!(!labels(&items).contains(&"Abrir imagem em nova aba".to_string()));
    }

    #[test]
    fn editing_items_follow_the_field() {
        let mut a = MenuAsk {
            edit: Some(MenuEdit {
                undo: true,
                copy: true,
                write: true,
                select_all: true,
                ..MenuEdit::default()
            }),
            selection: Some("olá \u{202e}mundo\ncruel".into()),
            ..MenuAsk::default()
        };
        let want = [
            "Desfazer",
            "(Refazer)",
            "-",
            "Recortar",
            "Copiar",
            "Colar",
            "Apagar",
            "Selecionar tudo",
            "-",
            "Buscar “olá mundo cruel” no DuckDuckGo",
            "-",
            "Inspecionar",
        ];
        let items = page_items(&a, &around());
        assert_eq!(labels(&items), want);
        assert!(has(&items, CtxAction::Search("olá mundo cruel".into())));
        // Só para leitura, sem nada para colar.
        a.edit = Some(MenuEdit {
            copy: true,
            ..MenuEdit::default()
        });
        let got = labels(&page_items(&a, &around()));
        assert_eq!(got[3..7], ["(Recortar)", "Copiar", "(Colar)", "(Apagar)"]);
        let mut w = around();
        w.clip = false;
        a.edit = Some(MenuEdit {
            write: true,
            ..MenuEdit::default()
        });
        assert_eq!(labels(&page_items(&a, &w))[5], "(Colar)");
        a.edit.as_mut().unwrap().rich = true;
        assert_eq!(
            labels(&page_items(&a, &around()))[6],
            "Colar sem formatação"
        );
    }

    #[test]
    fn a_long_selection_is_cut_in_the_label_only() {
        let text = "palavra ".repeat(200);
        let a = MenuAsk {
            selection: Some(text),
            ..MenuAsk::default()
        };
        let items = page_items(&a, &around());
        let l = labels(&items);
        assert_eq!(l[0], "Copiar");
        assert_eq!(l[1], "Buscar “palavra palavra palavra pala…” no DuckDuckGo");
        let Some(MenuAction::Ctx(CtxAction::Search(q))) = &items[1].action else {
            panic!("sem busca");
        };
        assert_eq!(q.chars().count(), QUERY);
    }

    #[test]
    fn media_items_say_what_will_happen() {
        let a = MenuAsk {
            media: Some(MenuMedia {
                node: 3,
                video: true,
                url: String::new(),
                paused: true,
                muted: true,
                looped: false,
                controls: true,
                pip: false,
                can_pip: true,
            }),
            ..MenuAsk::default()
        };
        let l = labels(&page_items(&a, &around()));
        let want = [
            "Reproduzir",
            "Ativar o som",
            "Repetir",
            "Esconder os controles",
            "Abrir em picture-in-picture",
            "-",
            "Inspecionar",
        ];
        assert_eq!(l, want);
    }

    #[test]
    fn the_address_bar_menu_and_its_clipboard() {
        let l = |s, e, g| labels(&url_items(s, e, g));
        assert_eq!(
            l(true, false, Some(false)),
            [
                "Recortar",
                "Copiar",
                "Colar",
                "Colar e ir",
                "-",
                "Selecionar tudo"
            ]
        );
        assert_eq!(l(true, false, Some(true))[3], "Colar e buscar");
        assert_eq!(
            l(false, true, None),
            [
                "(Recortar)",
                "(Copiar)",
                "(Colar)",
                "(Colar e ir)",
                "-",
                "(Selecionar tudo)"
            ]
        );
        assert_eq!(url_clip(" https://a.test/x\r\n y\t"), "https://a.test/x y");
    }

    #[test]
    fn a_copied_image_has_a_white_background_for_the_others() {
        // Transparente vira branco; opaco fica igual.
        assert_eq!(
            over_white(&[9, 9, 9, 0, 1, 2, 3, 255]),
            [0xffff_ffff, 0xff01_0203]
        );
    }
}
