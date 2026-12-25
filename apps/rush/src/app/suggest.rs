//! O que a barra de endereço e o campo da nova aba têm em comum: montar as
//! linhas (as regras ficam em [`crate::omnibox`]) e perguntar ao buscador,
//! se a pessoa ligou isso.

use std::time::Instant;

use rush_core::TabId;

use super::{App, UserEvent};
use crate::json::Json;
use crate::omnibox::keyword::{self, Keyword, Scope};
use crate::omnibox::{self, remote, Ask, OpenTab, Page, Source, Suggestion};
use crate::privileged::{self, Request};
use crate::settings;

/// Quem espera as sugestões do buscador.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum For {
    Bar,
    Home(TabId),
}

/// A pergunta da vez. Só a última vale: a resposta de outra é descartada.
#[derive(Default)]
pub(super) struct Waiting {
    id: u64,
    now: Option<(For, String)>,
    /// Quando perguntar, se a pessoa parar de digitar.
    due: Option<Instant>,
}

/// Resposta do buscador à pergunta `id`.
pub struct Answer {
    id: u64,
    lines: Vec<String>,
}

/// O que a pessoa tem que combina com um texto.
pub(super) struct Known {
    pub marks: Vec<Page>,
    pub past: Vec<Page>,
}

impl Known {
    /// `many`: a lista é só disto (`@historico`).
    pub fn of(q: &str, many: bool) -> Known {
        let max = if many { 60 } else { 8 };
        let marks = crate::bookmarks::lock().search(q);
        let past = match q.trim() {
            "" => crate::history::lock().recent(max),
            q => crate::history::lock().suggest(q, max),
        };
        Known {
            marks: marks
                .into_iter()
                .take(max)
                .map(|b| (b.url, b.title))
                .collect(),
            past: past.into_iter().map(|v| (v.url, v.title)).collect(),
        }
    }
}

/// O texto de um campo e o que já se decidiu sobre ele.
#[derive(Clone, Copy, Default)]
pub(super) struct Typed<'a> {
    pub text: &'a str,
    /// O atalho de busca já escolhido (a ficha na barra).
    pub scope: Option<&'a Scope>,
    /// `yt gatos` é para buscar assim mesmo.
    pub literal: bool,
    /// Endereço completado no campo.
    pub inline: Option<&'a str>,
    /// Veio da área de transferência: pode ser qualquer coisa, e não vai ao
    /// buscador antes do Enter.
    pub pasted: bool,
}

/// O que mostrar para um texto.
pub(super) struct Rows {
    pub items: Vec<Suggestion>,
    /// Vale perguntar ao buscador.
    pub ask: bool,
    /// Vale perguntar à pessoa se ela quer isso.
    pub offer: bool,
}

impl App {
    pub(super) fn omni_rows(&self, t: &Typed, known: &Known, old: &[Page]) -> Rows {
        let s = &self.cfg.s.search;
        let keywords: &[Keyword] = if t.literal { &[] } else { &s.keywords };
        let split = !t.literal && keyword::split(t.text, keywords).is_some();
        let target = match t.inline {
            Some(u) => u.to_string(),
            None => self.resolve_typed(t.text),
        };
        let is_search = t.inline.is_none() && self.is_search(t.text);
        let may = is_search
            && t.scope.is_none()
            && !split
            && !t.pasted
            && !crate::profile::is_private()
            && remote::template(s).is_some()
            && remote::may_ask(t.text)
            && omnibox::calc::solve(t.text).is_none();
        let ask = may && s.suggest;
        let mine = (!self.tabs.is_empty()).then(|| self.tabs.active().id);
        let tabs: Vec<OpenTab> = self
            .shared
            .list
            .borrow()
            .iter()
            .flat_map(|w| w.tabs.iter())
            .filter(|t| Some(t.id) != mine)
            .cloned()
            .collect();
        let engine = self.cfg.s.search_name();
        let a = Ask {
            text: t.text,
            target: &target,
            is_search,
            engine: &engine,
            keywords,
            literal: t.literal,
            tabs: &tabs,
            marks: &known.marks,
            past: &known.past,
            mixed: ask,
            remote: if ask { old } else { &[] },
        };
        Rows {
            items: match t.scope {
                Some(scope) => omnibox::suggest_in(scope, &a),
                None => omnibox::suggest(&a),
            },
            ask,
            offer: may && !s.suggest && !s.suggest_asked,
        }
    }

    /// A barra mudou: pergunta ao buscador daqui a pouco, ou desiste.
    pub(super) fn suggest_for_bar(&mut self, text: Option<&str>) {
        self.suggest_later(text.map(|t| (For::Bar, t.trim().to_string())));
    }

    fn suggest_later(&mut self, want: Option<(For, String)>) {
        if want.is_some() && want == self.sug.now {
            return;
        }
        self.sug.id += 1;
        self.sug.due = want.is_some().then(|| Instant::now() + remote::WAIT);
        self.sug.now = want;
    }

    /// A pessoa parou de digitar: pergunta. Devolve quando olhar de novo.
    pub(super) fn suggest_deadline(&mut self) -> Option<Instant> {
        let due = self.sug.due?;
        if Instant::now() < due {
            return Some(due);
        }
        self.sug.due = None;
        let s = &self.cfg.s.search;
        let (who, text) = self.sug.now.clone()?;
        let open = match who {
            For::Bar => self.url_focus,
            For::Home(id) => {
                let tab = self.tabs.get(id);
                tab.is_some_and(|t| crate::newtab::is_home(t.url()))
            }
        };
        // Conferido de novo aqui, onde o texto sai: pode ter sido desligado.
        let on = s.suggest && !crate::profile::is_private();
        if !open || !on || !remote::may_ask(&text) {
            return None;
        }
        let template = remote::template(s)?.to_string();
        let (id, win) = (self.sug.id, self.win.as_ref()?.window.id());
        let (loader, proxy) = (self.loader.clone(), self.proxy.clone());
        let _ = std::thread::Builder::new()
            .name("rush-sugestoes".into())
            .spawn(move || {
                // Sem resposta, a lista fica só com o que é daqui.
                if let Ok(lines) = remote::fetch(&loader.net, &template, &text) {
                    let a = Answer { id, lines };
                    let _ = proxy.send_event(UserEvent::Suggest(win, a));
                }
            });
        None
    }

    pub(super) fn on_suggest(&mut self, a: Answer) {
        if a.id != self.sug.id {
            return;
        }
        let Some((who, text)) = &self.sug.now else {
            return;
        };
        let pages: Vec<Page> = a
            .lines
            .into_iter()
            .map(|l| (self.cfg.s.search_url(&l), l))
            .collect();
        match who {
            For::Bar => self.omni_late(pages),
            For::Home(tab) => {
                let rows = pages.iter().map(|(u, t)| omnibox::remote_row(u, t));
                let data = Json::obj()
                    .with("text", text.as_str())
                    .with("items", self.rows_json(rows));
                let msg = privileged::event("omni", data);
                self.send_privileged(*tab, msg);
            }
        }
    }

    /// A resposta à pergunta "mostrar sugestões do buscador?".
    pub(super) fn suggest_choose(&mut self, yes: bool) {
        settings::store().update(|s| {
            s.search.suggest = yes;
            s.search.suggest_asked = true;
        });
        self.poll_settings();
    }

    // ---------------------------------------------------------- nova aba

    fn rows_json(&self, rows: impl Iterator<Item = Suggestion>) -> Json {
        let row = |s: Suggestion| {
            let shown = match s.source {
                Source::Calc | Source::Scope => String::new(),
                _ => self.readable(&s.url),
            };
            let mut o = Json::obj()
                .with("source", s.source.name())
                .with("url", s.url)
                .with("title", s.title)
                .with("note", s.note)
                .with("shown", shown);
            if let Source::Tab(id) = s.source {
                o = o.with("tab", id.0 as f64);
            }
            o
        };
        Json::Arr(rows.map(row).collect())
    }

    /// Pedidos do campo da nova aba. A página só manda texto e escolhas:
    /// o que abrir, copiar ou apagar é conferido aqui.
    pub(super) fn home_omni(&mut self, tab: TabId, req: &Request) {
        let text: String = req.str("text").unwrap_or("").chars().take(2000).collect();
        let value = match req.op.as_str() {
            "omni" => self.home_rows(tab, &text, req.body.bool("pasted") == Some(true)),
            "omniGo" => {
                let to = req.body.u64("tab").map(TabId);
                let open = |w: &super::windows::WinInfo| w.tabs.iter().any(|t| Some(t.id) == to);
                let known = self.shared.list.borrow().iter().any(open);
                let url = req.str("url").unwrap_or("").to_string();
                match to {
                    Some(id) if known => self.go_to_tab(id),
                    None if super::navigable(&url) => {
                        if req.body.bool("newTab") == Some(true) {
                            self.new_tab(&url, false);
                        } else {
                            self.navigate_tab(tab, url, true);
                        }
                    }
                    _ => return self.send_privileged(tab, refused(req.id)),
                }
                return;
            }
            "omniCopy" => {
                // O resultado é refeito: a página não escolhe o que copiar.
                let Some(c) = omnibox::calc::solve(&text) else {
                    return self.send_privileged(tab, refused(req.id));
                };
                rush_sys::clipboard_set(&c.copy);
                Json::Bool(true)
            }
            "omniForget" => {
                forget(req.str("url").unwrap_or(""));
                self.home_rows(tab, &text, true)
            }
            _ => {
                self.suggest_choose(req.body.bool("yes") == Some(true));
                self.home_rows(tab, &text, false)
            }
        };
        self.send_privileged(tab, privileged::reply(req.id, Ok(value)));
    }

    fn home_rows(&mut self, tab: TabId, text: &str, pasted: bool) -> Json {
        let q = keyword::split(text, &self.cfg.s.search.keywords);
        let known = Known::of(q.as_ref().map_or(text, |q| q.1), q.is_some());
        let t = Typed {
            text,
            pasted,
            ..Typed::default()
        };
        let rows = self.omni_rows(&t, &known, &[]);
        let want = rows.ask.then(|| (For::Home(tab), text.trim().to_string()));
        self.suggest_later(want);
        Json::obj()
            .with("items", self.rows_json(rows.items.into_iter()))
            .with("offer", Json::Bool(rows.offer))
    }
}

fn refused(id: f64) -> String {
    privileged::reply(id, Err("não permitido".into()))
}

/// Tira um endereço do histórico, em todas as janelas.
pub(super) fn forget(url: &str) {
    crate::history::lock().remove_url(url);
    crate::notify::send(crate::notify::Notice::History);
}
