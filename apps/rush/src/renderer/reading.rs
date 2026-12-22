//! Modo leitura no renderer: avisa quando a página é um artigo e extrai o
//! texto quando o navegador pede (`rush-reader`, sobre o documento vivo).

use std::time::{Duration, Instant};

use rush_ipc::ToBrowser;

use super::Renderer;
use crate::json::Json;

/// Conferências depois da carga: o texto pode chegar por JS.
const CHECKS: [Duration; 3] = [
    Duration::from_millis(500),
    Duration::from_millis(2000),
    Duration::from_millis(6000),
];

/// Quando conferir de novo se a página atual é um artigo.
#[derive(Default)]
pub(super) struct Watch {
    from: Option<Instant>,
    done: usize,
    ready: bool,
}

impl Watch {
    pub fn new(url: &str, error: bool) -> Watch {
        let page = !error && url.starts_with("http");
        Watch {
            from: page.then(Instant::now),
            ..Watch::default()
        }
    }

    pub fn wake(&self) -> Option<Instant> {
        Some(self.from? + *CHECKS.get(self.done)?)
    }
}

impl Renderer {
    pub(super) fn reader_tick(&mut self) {
        if !self.reading.wake().is_some_and(|t| t <= Instant::now()) {
            return;
        }
        self.reading.done += 1;
        let Some(p) = self.page.as_ref() else { return };
        let ready = rush_reader::readable(&p.page.doc, &p.page.url);
        if ready != self.reading.ready {
            self.reading.ready = ready;
            let msg = Json::obj().with("ready", Json::Bool(ready)).to_compact();
            self.out.send(&ToBrowser::Reader(msg));
        }
    }

    pub(super) fn reader_message(&mut self, msg: &str) {
        if msg != "extract" {
            return;
        }
        let art = self.page.as_ref().and_then(|p| {
            let resolve = |h: &str| p.page.resolve(h, &*self.loader);
            rush_reader::extract(&p.page.doc, &resolve)
        });
        let v = art.map_or(Json::Null, |a| crate::reader::article_json(&a));
        let mut o = Json::obj();
        o.set("article", v);
        let text = o.to_compact();
        let fits = text.len() <= rush_ipc::MAX_READER;
        self.out.send(&ToBrowser::Reader(if fits {
            text
        } else {
            r#"{"article":null}"#.into()
        }));
    }
}
