//! Roda um roteiro JS numa página em memória e imprime `window.__out`, para
//! comparar o DOM do Rush com o de outro navegador (que roda o mesmo
//! arquivo): `cargo run -p rush-webapi --example conferir -- roteiro.js`.

use std::sync::Arc;
use std::time::Duration;

use rush_engine::{Page, Resource, ResourceLoader};
use rush_webapi::{Options, WebRuntime};

struct Nada;

impl ResourceLoader for Nada {
    fn fetch(&self, url: &str) -> Result<Resource, String> {
        Err(format!("404 {url}"))
    }
    fn resolve(&self, base: &str, href: &str) -> Option<String> {
        rush_webapi::url::resolve(base, href)
    }
}

fn main() {
    let file = std::env::args().nth(1).expect("uso: conferir roteiro.js");
    let src = std::fs::read_to_string(&file).expect("roteiro");
    let loader: Arc<dyn ResourceLoader> = Arc::new(Nada);
    let html = format!("<!doctype html><html><head><title>t</title></head><body><script>{src}</script></body></html>");
    let mut page = Page::from_html("http://127.0.0.1/", &html, loader.as_ref());
    let mut web = WebRuntime::new(
        &mut page,
        loader,
        Options {
            log: Some(Box::new(|m| eprintln!("{m}"))),
            ..Options::default()
        },
    );
    let t0 = std::time::Instant::now();
    while t0.elapsed() < Duration::from_secs(20) {
        web.run_tasks(&mut page, Duration::from_secs(1));
        web.run_timers(&mut page);
        web.run_animation_frame(&mut page);
        if web.eval(&mut page, "'__out' in window").as_deref() == Ok("true") {
            break;
        }
        match web.next_wake_time() {
            Some(t) => {
                let now = web.now();
                web.advance_clock(t - now);
            }
            None => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    match web.eval(&mut page, "String(window.__out)") {
        Ok(v) => println!("{v}"),
        Err(e) => println!("erro: {e}"),
    }
}
