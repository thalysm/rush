//! Evento `wheel`: quem o ouve e a entrega dele.
//!
//! Quem pinta precisa saber, antes de rodar qualquer JS, se a roda pode
//! mover a página na hora: só um ouvinte não passivo no caminho do evento
//! pode cancelar a rolagem. Por isso o prelúdio avisa (`N.wheelListens`) cada
//! vez que um ouvinte de `wheel` entra ou sai.

use rush_dom::{Document, NodeId, NodeMap};
use rush_engine::Page;
use rush_js::{Runtime, Value};

use crate::state::with;
use crate::wrap::{node_of, wrap};
use crate::{checkpoint, dom, scripts, Modifiers, WebRuntime};

/// O que a roda encontra no caminho do evento.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum WheelListening {
    /// Ninguém ouve: nem é preciso criar o evento.
    #[default]
    Nobody,
    /// Só ouvintes passivos: a página rola sem esperar por eles.
    Passive,
    /// Algum pode cancelar.
    Active,
}

/// Quem ouve `wheel` (ou o antigo `mousewheel`).
#[derive(Default)]
pub(crate) struct Listeners {
    window: WheelListening,
    nodes: NodeMap<WheelListening>,
}

impl Listeners {
    /// Nós liberados: o número deles vai ser de outros.
    pub fn forget(&mut self, id: NodeId) {
        self.nodes.remove(&id);
    }

    /// O que o evento encontra, do alvo até a janela.
    fn on_path(&self, doc: &Document, target: NodeId) -> WheelListening {
        let mut best = self.window;
        let mut cur = Some(target);
        while let Some(n) = cur {
            best = best.max(self.at(doc, n));
            cur = doc
                .assigned_slot(n)
                .or_else(|| doc.parent(n))
                .or_else(|| doc.shadow_host(n));
        }
        best
    }

    fn at(&self, doc: &Document, n: NodeId) -> WheelListening {
        let own = self.nodes.get(&n).copied().unwrap_or_default();
        let attr = doc.element(n).is_some_and(|e| e.attr("onwheel").is_some());
        match attr {
            true if doc.is_tag(n, "html") || doc.is_tag(n, "body") => {
                own.max(WheelListening::Passive)
            }
            true => WheelListening::Active,
            false => own,
        }
    }
}

/// `N.wheelListens(nó ou null (janela), 0 | 1 | 2)`.
pub(crate) fn js_listens(rt: &mut Runtime, _: Value, args: &[Value]) -> Result<Value, Value> {
    let node = args.first().and_then(|&v| node_of(rt, v));
    let level = match args.get(1) {
        Some(Value::Number(n)) if *n >= 2.0 => WheelListening::Active,
        Some(Value::Number(n)) if *n >= 1.0 => WheelListening::Passive,
        _ => WheelListening::Nobody,
    };
    with(|s| match node {
        None => s.wheel.window = level,
        Some(n) if level == WheelListening::Nobody => s.wheel.forget(n),
        Some(n) => {
            s.wheel.nodes.insert(n, level);
        }
    });
    Ok(Value::Undefined)
}

impl WebRuntime {
    /// O mais que alguém ouve a roda em algum lugar da página, sem procurar
    /// o que está sob o ponteiro (nem os atributos `onwheel`).
    pub fn wheel_heard(&self) -> WheelListening {
        let w = &self.st().wheel;
        w.nodes.values().fold(w.window, |a, &b| a.max(b))
    }

    /// Quem ouve a roda no caminho do elemento sob o ponteiro (o último dito
    /// em [`WebRuntime::aim`]).
    pub fn wheel_listening(&self, page: &Page) -> WheelListening {
        let s = self.st();
        let target = s
            .pointer_target
            .filter(|n| n.index() < page.doc.len())
            .or_else(|| page.doc.document_element());
        target.map_or(s.wheel.window, |t| s.wheel.on_path(&page.doc, t))
    }

    /// Onde a roda pode ser cancelada, para decidir sem o documento (há um
    /// script rodando): `None` é a página toda.
    pub fn wheel_cancelers(&self, page: &Page) -> Option<Vec<NodeId>> {
        let w = &self.st().wheel;
        if w.window == WheelListening::Active {
            return None;
        }
        let mut out = Vec::new();
        for (&n, _) in w.nodes.iter().filter(|(_, &l)| l == WheelListening::Active) {
            if !page.doc.is_connected(n) {
                continue;
            }
            match page.doc.element(n) {
                Some(_) if !page.doc.is_tag(n, "html") && !page.doc.is_tag(n, "body") => {
                    out.push(n)
                }
                // Um shadow root conta como o elemento que o hospeda.
                None if page.doc.shadow_host(n).is_some() => out.extend(page.doc.shadow_host(n)),
                _ => return None,
            }
        }
        Some(out)
    }

    /// Entrega um `wheel` no ponto (coordenadas da janela). Devolve `false`
    /// se a página o cancelou: ela não quer a rolagem (ou o zoom).
    pub fn wheel(
        &mut self,
        page: &mut Page,
        (x, y): (f32, f32),
        (dx, dy): (f32, f32),
        mods: Modifiers,
        cancelable: bool,
    ) -> bool {
        let Some(target) = self.hit_test(page, x, y) else {
            return true;
        };
        self.inside(page, |rt| {
            let args = [
                wrap(rt, target),
                Value::Number(x as f64),
                Value::Number(y as f64),
                Value::Number(dx as f64),
                Value::Number(dy as f64),
                Value::Number(mods.bits() as f64),
                Value::Bool(cancelable),
            ];
            let r = dom::call_hook(rt, "wheel", &args);
            checkpoint(rt);
            scripts::pump(rt);
            !matches!(r, Value::Bool(false))
        })
    }
}
