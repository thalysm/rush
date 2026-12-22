//! Folha de usuário do bloqueador de anúncios na página.
//!
//! O processo da página não conhece as listas: manda os hashes das classes
//! e ids que o documento tem e recebe a folha pronta (`filter.page`, antes
//! do primeiro layout). O que o JS acrescenta depois é conferido junto com
//! as outras mudanças do documento, só com as chaves novas (`filter.more`).

use std::collections::HashSet;
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;
use std::time::Duration;

use rush_css::Stylesheet;
use rush_dom::{Document, NodeId};
use rush_engine::Page;
use rush_ipc::PVal;
use rush_webapi::PlatformPort;

use super::Event;
use crate::platform_ipc::IpcPlatform;

/// Quanto o primeiro layout espera pela folha (na prática, menos de 5 ms;
/// só a primeira página depois de abrir o navegador espera as listas).
const WAIT: Duration = Duration::from_millis(3500);

/// O bloqueador numa página em que ele age.
pub struct Cosmetics {
    /// Chaves já perguntadas.
    seen: HashSet<u32>,
    /// Posição da folha de usuário em `Page::sheets`.
    sheet: usize,
}

/// Classes e id de um elemento.
fn keys_of(doc: &Document, n: NodeId, out: &mut impl FnMut(u32)) {
    let Some(e) = doc.element(n) else { return };
    for c in e.classes() {
        out(rush_filter::class_key(c));
    }
    if let Some(id) = e.attr("id").filter(|i| !i.is_empty()) {
        out(rush_filter::id_key(id));
    }
}

fn args(keys: &[u32]) -> PVal {
    PVal::list([PVal::Bytes(
        keys.iter().flat_map(|k| k.to_le_bytes()).collect(),
    )])
}

fn parse(css: &str) -> Stylesheet {
    let mut s = rush_css::parse_stylesheet(css);
    s.user = true;
    s.href = Some("bloqueador de anúncios".into());
    s
}

/// Pede a folha da página e a acrescenta (thread de carga). `None`: o
/// bloqueador está desligado ou não age aqui.
pub fn first(page: &mut Page, platform: &Arc<IpcPlatform>) -> Option<Cosmetics> {
    if !page.url.starts_with("http") {
        return None;
    }
    let mut seen = HashSet::new();
    let mut keys = Vec::new();
    let mut add = |k| {
        if seen.insert(k) {
            keys.push(k);
        }
    };
    for n in page.doc.deep_nodes() {
        keys_of(&page.doc, n, &mut add);
    }
    let (tx, rx) = channel();
    platform.call(
        "filter.page",
        args(&keys),
        Box::new(move |r| {
            let _ = tx.send(r);
        }),
    );
    let css = match rx.recv_timeout(WAIT) {
        Ok(Ok(PVal::Str(css))) => css,
        _ => return None,
    };
    // Mesmo vazia: as próximas regras entram nela sem mudar a ordem das
    // folhas da página.
    page.sheets.push(parse(&css));
    Some(Cosmetics {
        seen,
        sheet: page.sheets.len() - 1,
    })
}

impl Cosmetics {
    /// O documento mudou nos nós `roots` (com os descendentes). As chaves
    /// novas vão para o navegador e a resposta volta como evento.
    pub fn changed(
        &mut self,
        doc: &Document,
        roots: impl Iterator<Item = (NodeId, bool)>,
        nav: u64,
        platform: &Arc<IpcPlatform>,
        tx: &Sender<Event>,
    ) {
        let mut keys = Vec::new();
        let mut add = |k| {
            if self.seen.insert(k) {
                keys.push(k);
            }
        };
        for (n, deep) in roots {
            keys_of(doc, n, &mut add);
            if deep {
                for d in doc.descendants(n) {
                    keys_of(doc, d, &mut add);
                }
            }
        }
        if keys.is_empty() {
            return;
        }
        let tx = tx.clone();
        platform.call(
            "filter.more",
            args(&keys),
            Box::new(move |r| {
                if let Ok(PVal::Str(css)) = r {
                    if !css.is_empty() {
                        let _ = tx.send(Event::Cosmetics { nav, css });
                    }
                }
            }),
        );
    }

    /// Regras que chegaram depois. `true` se a página precisa de estilo novo.
    pub fn add(&self, page: &mut Page, css: &str) -> bool {
        let Some(s) = page.sheets.get_mut(self.sheet).filter(|s| s.user) else {
            return false;
        };
        let rules = parse(css).rules;
        let any = !rules.is_empty();
        std::sync::Arc::make_mut(&mut s.rules).extend(rules.iter().cloned());
        any
    }
}
