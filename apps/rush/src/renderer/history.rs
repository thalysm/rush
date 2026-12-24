//! Histórico e rolagem de chegada: o que a página pede ao histórico da aba
//! (`history.*`), os links para outro ponto do documento (`#âncora`) e onde
//! um documento que acabou de abrir deve aparecer.

use std::time::{Duration, Instant};

use rush_dom::{Document, NodeId};
use rush_ipc::{Disposition, ToBrowser};
use rush_webapi::url::percent_decode;
use rush_webapi::HistoryOp;

use super::{same_document, PageState, Renderer};

/// Depois de carregada, quanto a página ainda pode crescer (conteúdo posto
/// por scripts) até a rolagem de antes caber.
const GROW: Duration = Duration::from_secs(2);

/// Entrada do histórico em que o próximo documento vai (`ToRenderer::Entry`).
#[derive(Clone, Default)]
pub(super) struct Entry {
    pub before: u32,
    pub after: u32,
    pub scroll: f32,
    /// O que estava preenchido.
    pub form: rush_ipc::FormState,
}

/// Onde a página que abriu deve aparecer. Vale a cada layout até ela
/// terminar de carregar, porque o que chega depois empurra o resto; a pessoa
/// ou um script que role antes tem a palavra final.
pub(super) struct Aim {
    to: To,
    /// Já carregou: até quando insistir.
    until: Option<Instant>,
}

enum To {
    /// Voltou a uma página já vista.
    Y(f32),
    /// O `#fragmento` do endereço.
    Fragment,
}

impl Aim {
    pub(super) fn new(url: &str, scroll: f32) -> Option<Aim> {
        let to = if scroll > 0.0 {
            To::Y(scroll)
        } else if url.contains('#') {
            To::Fragment
        } else {
            return None;
        };
        Some(Aim { to, until: None })
    }

    /// Rolagem de uma entrada deste mesmo documento.
    fn back_to(y: f32) -> Aim {
        Aim {
            to: To::Y(y),
            until: Some(Instant::now() + GROW),
        }
    }

    /// A página terminou de carregar.
    pub(super) fn loaded(&mut self) {
        self.until.get_or_insert_with(|| Instant::now() + GROW);
    }
}

/// O elemento do `#fragmento` de `url`: o nome como está ou decodificado.
pub(super) fn target_of(doc: &Document, url: &str) -> Option<NodeId> {
    let (_, raw) = url.split_once('#')?;
    doc.find_target(raw)
        .or_else(|| doc.find_target(&percent_decode(raw)))
}

/// Posição do `#fragmento` de `url` sem JavaScript; marca o `:target`.
fn fragment_y(p: &mut PageState, url: &str) -> Option<f32> {
    let (_, raw) = url.split_once('#')?;
    let found = target_of(&p.page.doc, url);
    p.page.doc.set_target(found);
    match found {
        Some(id) => Some(p.live.as_ref()?.anchors().get(&id)?.rect.y),
        None => (raw.is_empty() || raw.eq_ignore_ascii_case("top")).then_some(0.0),
    }
}

/// Depois de um layout, leva a página aonde ela deve aparecer.
pub(super) fn settle(p: &mut PageState, vh: f32) {
    let Some(aim) = p.aim.as_ref() else { return };
    let Some(live) = p.live.as_ref() else { return };
    let end = (live.tree.height - vh).max(0.0);
    let (y, done) = match aim.to {
        To::Y(y) => {
            if p.js.as_mut().is_some_and(|j| j.web().scroll_manual()) {
                p.aim = None;
                return;
            }
            (Some(y), end >= y)
        }
        To::Fragment => {
            let y = match p.js.as_mut() {
                Some(js) => js.fragment_y(&mut p.page),
                None => {
                    let url = p.page.url.clone();
                    fragment_y(p, &url)
                }
            };
            // O que chega depois (fontes, avisos no topo) ainda empurra.
            (y, false)
        }
    };
    if let Some(y) = y {
        p.scroll.jump(y.min(end));
        p.scroll_y = p.scroll.pos();
    }
    let over = |a: &Aim| {
        a.until
            .is_some_and(|t| done || t.checked_duration_since(Instant::now()).is_none())
    };
    if p.aim.as_ref().is_some_and(over) {
        p.aim = None;
    }
}

/// `javascript:codigo`, com o que o analisador de endereços ignora.
pub(super) fn script_url(href: &str) -> bool {
    let mut c = href
        .trim_start_matches(|c: char| c <= ' ')
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'));
    "javascript:"
        .chars()
        .all(|k| c.next().is_some_and(|c| c.eq_ignore_ascii_case(&k)))
}

/// Sem JavaScript: rola até `y` e refaz o que o `:target` muda.
fn show(p: &mut PageState, y: Option<f32>, vh: f32) {
    if let Some(y) = y {
        let end = p.live.as_ref().map_or(0.0, |l| l.tree.height - vh);
        p.scroll.jump(y.min(end.max(0.0)));
        p.scroll_y = p.scroll.pos();
    }
    p.dom_dirty = true;
}

impl Renderer {
    /// O endereço do documento, com o que o `pushState` mudou.
    pub(super) fn current_url(&mut self) -> String {
        self.page.as_mut().map_or_else(String::new, |p| {
            p.js.as_mut()
                .map_or_else(|| p.page.url.clone(), |j| j.web().url())
        })
    }

    /// Se `url` é outro ponto deste documento, vai até ele. `false`: é uma
    /// navegação.
    pub(super) fn go_fragment(&mut self, url: &str) -> bool {
        if !same_document(url, &self.current_url()) {
            return false;
        }
        let vh = self.view.height;
        let Some(p) = self.page.as_mut() else {
            return false;
        };
        p.aim = None;
        if let Some(js) = p.js.as_mut() {
            js.web().go_fragment(&mut p.page, url);
            let _ = self.tx.send(super::Event::Js);
            return true;
        }
        let moved = p.page.url != url;
        p.page.url = url.to_string();
        let y = fragment_y(p, url);
        show(p, y, vh);
        if moved {
            self.out.send(&ToBrowser::HistoryPush(url.to_string()));
        }
        true
    }

    /// Clique num link `javascript:`.
    pub(super) fn run_link_script(&mut self, href: &str) {
        let Some(p) = self.page.as_mut() else { return };
        if let Some(js) = p.js.as_mut() {
            js.web().go_fragment(&mut p.page, href);
            let _ = self.tx.send(super::Event::Js);
        }
    }

    /// O navegador andou entre as entradas deste documento.
    pub(super) fn history_go(&mut self, delta: i32, url: &str, scroll: f32) {
        let vh = self.view.height;
        let Some(p) = self.page.as_mut() else { return };
        p.aim = None;
        if let Some(js) = p.js.as_mut() {
            js.history_go(&mut p.page, delta);
            let _ = self.tx.send(super::Event::Js);
            return;
        }
        p.page.url = url.to_string();
        let target = target_of(&p.page.doc, url);
        p.page.doc.set_target(target);
        show(p, Some(scroll), vh);
    }

    /// Repassa ao navegador o que o JS fez com o histórico.
    pub(super) fn history_ops(&mut self, ops: Vec<HistoryOp>) {
        for op in ops {
            self.out.send(&match op {
                HistoryOp::Push(u) => ToBrowser::HistoryPush(u),
                HistoryOp::Replace(u) => ToBrowser::Url(u),
                HistoryOp::Go(n) => ToBrowser::HistoryGo(n),
                HistoryOp::Scroll(y) => {
                    let vh = self.view.height;
                    if let Some(p) = self.page.as_mut() {
                        p.aim = Some(Aim::back_to(y));
                        settle(p, vh);
                    }
                    continue;
                }
            });
        }
    }

    /// Uma navegação que o script pede com a página ainda carregando, sem a
    /// pessoa ter feito nada, é um redirecionamento: não deixa entrada no
    /// histórico (senão "voltar" cai nela e volta para cá).
    pub(super) fn redirecting(&self) -> bool {
        let acted = self
            .last_gesture
            .is_some_and(|t| t.elapsed() < Duration::from_secs(5));
        self.loaded_nav != self.nav && !acted
    }

    pub(super) fn open_here(&mut self, url: String, replace: bool) {
        self.forms_flush();
        self.out.send(&ToBrowser::Open {
            url,
            disposition: if replace {
                Disposition::Replace
            } else {
                Disposition::Current
            },
        });
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{decode_sent, test_renderer};
    use super::*;
    use rush_ipc::{Button, Mods};

    /// O que a página mandou ao navegador para abrir ou mudar de endereço.
    fn moves(sent: &std::sync::Arc<std::sync::Mutex<Vec<u8>>>) -> Vec<String> {
        let buf = std::mem::take(&mut *sent.lock().unwrap());
        decode_sent(&buf)
            .into_iter()
            .filter_map(|m| match m {
                ToBrowser::Open { url, disposition } => Some(format!("{disposition:?} {url}")),
                ToBrowser::HistoryPush(u) => Some(format!("push {u}")),
                ToBrowser::Title(t) => Some(format!("título {t}")),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn clicks_follow_the_link_that_is_seen() {
        for js in [false, true] {
            let (mut r, sent) = test_renderer(
                "<style>body{margin:0;font:20px/20px Arial} #f{position:fixed;top:0;left:0;width:200px;
                 height:40px} #c{position:absolute;top:100px;left:0;width:300px;height:40px}
                 p{margin:0;position:absolute;top:200px;width:200px}</style>
                 <a id=f href=/fixo>fixo</a><div style='height:100px'></div>
                 <a href=/coberto style='display:block;height:40px'>coberto</a><div id=c></div>
                 <p>xxxxxxxxxxxxx <a href=/linhas>aaa aaa aaa aaa aaa aaa aaa</a> fim fim</p>
                 <div style='height:3000px'></div>",
                js,
            );
            let m = Mods::default();
            r.click(20.0, 20.0, Button::Left, m);
            assert_eq!(
                moves(&sent),
                ["Current https://exemplo.test/fixo"],
                "js {js}"
            );
            r.click(20.0, 120.0, Button::Left, m);
            assert!(
                moves(&sent).is_empty(),
                "o que cobre o link recebe o clique"
            );
            // Um link em duas linhas não é o retângulo que as junta.
            r.click(10.0, 210.0, Button::Left, m);
            assert!(moves(&sent).is_empty());
            r.click(10.0, 230.0, Button::Left, m);
            assert_eq!(moves(&sent), ["Current https://exemplo.test/linhas"]);
            r.scroll_to(1000.0);
            r.click(20.0, 20.0, Button::Left, m);
            assert_eq!(moves(&sent), ["Current https://exemplo.test/fixo"]);
            // Apertou no link e soltou fora, ou o contrário: não é clique.
            r.mouse_down(20.0, 20.0, Button::Middle, m);
            r.mouse_up(20.0, 300.0, Button::Middle, m);
            r.mouse_down(20.0, 300.0, Button::Middle, m);
            r.mouse_up(20.0, 20.0, Button::Middle, m);
            assert!(moves(&sent).is_empty());
        }
    }

    /// O "Entrar" da Netflix e os menus de muitos sites.
    #[test]
    fn links_that_refuse_selection_and_shaky_hands_still_click() {
        let (mut r, sent) = test_renderer(
            "<style>body{margin:0} a{display:block;height:40px}</style>
             <a href=/a onmousedown='event.preventDefault()'>a</a>
             <a href=/b style='user-select:none'>b</a>
             <a href=/c><button style='pointer-events:none'>c</button></a>
             <a href=/d onclick='event.preventDefault()'>d</a>",
            true,
        );
        let m = Mods::default();
        for (y, want) in [(20.0, "a"), (60.0, "b"), (100.0, "c")] {
            r.mouse_down(20.0, y, Button::Left, m);
            r.mouse_move(34.0, y + 8.0);
            r.mouse_up(34.0, y + 8.0, Button::Left, m);
            assert_eq!(
                moves(&sent),
                [format!("Current https://exemplo.test/{want}")]
            );
        }
        r.click(20.0, 140.0, Button::Left, m);
        assert!(moves(&sent).is_empty(), "a página cancelou o clique");
    }

    /// O menu do UOL: refeito por inteiro quando o mouse passa por ele.
    #[test]
    fn a_menu_rebuilt_under_the_pointer_still_opens() {
        let (mut r, sent) = test_renderer(
            "<style>body{margin:0} a{display:block;height:40px}</style><nav><a href=/a>a</a></nav>
             <script>var n=document.querySelector('nav'),h=n.innerHTML,ja;
             n.addEventListener('mouseover',function(){if(!ja){ja=1;n.innerHTML=h}})</script>",
            true,
        );
        r.mouse_move(20.0, 20.0);
        r.mouse_down(20.0, 20.0, Button::Left, Mods::default());
        r.mouse_up(20.0, 20.0, Button::Left, Mods::default());
        assert_eq!(moves(&sent), ["Current https://exemplo.test/a"]);
    }

    #[test]
    fn anchors_scroll_without_leaving_the_page() {
        for js in [false, true] {
            let (mut r, sent) = test_renderer(
                "<style>body{margin:0} a{display:block;height:40px}</style><a href='#b'>b</a>
                 <a href='javascript:void(document.title=%22oi%22)'>js</a>
                 <div style='height:3000px'></div><div id=b style='height:3000px'></div>",
                js,
            );
            r.click(20.0, 20.0, Button::Left, Mods::default());
            r.pump_js();
            assert_eq!(moves(&sent), ["push https://exemplo.test/#b"], "js {js}");
            let p = r.page.as_ref().unwrap();
            assert_eq!(p.scroll_y, 3080.0);
            let b = target_of(&p.page.doc, "https://exemplo.test/#b");
            assert!(b.is_some() && p.page.doc.target() == b);
            r.history_go(-1, "https://exemplo.test/", 0.0);
            std::thread::sleep(Duration::from_millis(20));
            r.pump_js();
            assert_eq!(r.page.as_ref().unwrap().scroll_y, 0.0, "js {js}");
            sent.lock().unwrap().clear();
            r.click(20.0, 60.0, Button::Left, Mods::default());
            std::thread::sleep(Duration::from_millis(20));
            r.pump_js();
            let want: &[&str] = if js { &["título oi"] } else { &[] };
            assert_eq!(moves(&sent), want);
        }
    }

    #[test]
    fn script_urls() {
        assert!(script_url("javascript:void(0)") && script_url(" Java\nScript:x"));
        assert!(!script_url("/javascript:") && !script_url("javascrip"));
    }
}
