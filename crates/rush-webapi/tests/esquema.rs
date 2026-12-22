//! Tema escuro nas páginas: `prefers-color-scheme`, `matchMedia` e
//! `color-scheme`. Fica num binário só dele: a preferência vale para o
//! processo inteiro.

use rush_engine::{Page, Resource, ResourceLoader};
use rush_webapi::{Options, WebRuntime};
use std::sync::Arc;

struct NoNet;
impl ResourceLoader for NoNet {
    fn fetch(&self, url: &str) -> Result<Resource, String> {
        Err(format!("sem rede: {url}"))
    }
    fn resolve(&self, base: &str, href: &str) -> Option<String> {
        rush_webapi::url::resolve(base, href)
    }
}

#[test]
fn page_follows_the_scheme_while_open() {
    let net = Arc::new(NoNet);
    let html = "<!doctype html><style>:root{color-scheme:light dark} p{color:rgb(1,1,1)}\
                @media (prefers-color-scheme:dark){p{color:rgb(2,2,2)}}</style>\
                <p id=p>x</p><input id=i>";
    let mut page = Page::from_html("https://site.test/", html, net.as_ref());
    let mut web = WebRuntime::new(&mut page, net, Options::default());
    let see = |web: &mut WebRuntime, page: &mut Page, code: &str| {
        web.eval(page, code)
            .unwrap_or_else(|e| panic!("{code}: {e}"))
    };
    let now = "[getComputedStyle(p).color, getComputedStyle(i).backgroundColor, m.matches, log].join('|')";
    see(
        &mut web,
        &mut page,
        "window.log = []; window.m = matchMedia('(prefers-color-scheme: dark)');\
         m.addEventListener('change', e => log.push(e.matches)); ''",
    );
    assert_eq!(
        see(&mut web, &mut page, now),
        "rgb(1, 1, 1)|rgb(255, 255, 255)|false|"
    );
    rush_css::set_prefers_dark(true);
    web.scheme_changed(&mut page);
    assert_eq!(
        see(&mut web, &mut page, now),
        "rgb(2, 2, 2)|rgb(59, 59, 59)|true|true"
    );
    rush_css::set_prefers_dark(false);
    web.scheme_changed(&mut page);
    assert_eq!(
        see(&mut web, &mut page, now),
        "rgb(1, 1, 1)|rgb(255, 255, 255)|false|true,false"
    );
}
