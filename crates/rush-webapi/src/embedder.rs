//! Canal privilegiado com o embutidor (o navegador), para as páginas
//! internas (`about:settings` e afins). Não existe nas páginas da web: só
//! aparece quando o embutidor chama [`WebRuntime::install_embedder_channel`],
//! e o navegador ainda confere, do lado dele, de que documento vieram as
//! mensagens.
//!
//! O embutidor passa um script de instalação: uma expressão de função
//! `(function (send) { ... return recv; })`. Ela recebe a nativa `send`
//! (texto para o embutidor) só por parâmetro, sem nome global, e devolve a
//! função que recebe as respostas, guardada no `window` como propriedade
//! oculta.

use std::cell::RefCell;

use rush_engine::Page;
use rush_js::embed as E;
use rush_js::{Runtime, Value};

use crate::dom::{str_arg, R};
use crate::{checkpoint, scripts, WebRuntime};

/// Teto de uma mensagem e da fila (o embutidor lê a cada rodada).
const MAX_MESSAGE: usize = 1 << 20;
const MAX_QUEUE: usize = 256;

/// Nome da propriedade oculta com a função de recebimento.
const RECV: &str = "__rush_embedder_recv";

thread_local! {
    static OUT: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn send(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let msg = str_arg(rt, args, 0)?;
    if msg.len() > MAX_MESSAGE {
        return Err(rt.type_error("mensagem grande demais"));
    }
    OUT.with(|o| {
        let mut o = o.borrow_mut();
        if o.len() < MAX_QUEUE {
            o.push(msg);
        }
    });
    Ok(Value::Undefined)
}

impl WebRuntime {
    /// Instala o canal no `window` principal da página (iframes e workers
    /// não recebem). `bootstrap` é uma expressão de função que recebe
    /// `send` e devolve a função que trata as respostas.
    pub fn install_embedder_channel(
        &mut self,
        page: &mut Page,
        bootstrap: &str,
    ) -> Result<(), String> {
        OUT.with(|o| o.borrow_mut().clear());
        self.inside(page, |rt| {
            let holder = rt.new_object();
            rt.define_function(holder, "send", send, 1);
            let native = rt.get(holder, "send").map_err(|e| format!("{e}"))?;
            let f = rt
                .eval_script(bootstrap, "rush:embedder")
                .map_err(|e| format!("{e}"))?;
            let g = rt.global();
            let recv = rt.call(f, g, &[native]).map_err(|e| format!("{e}"))?;
            if matches!(recv, Value::Object(_)) {
                E::define_value(rt, g, RECV, recv, false);
            }
            checkpoint(rt);
            Ok(())
        })
    }

    /// Mensagens que a página mandou ao embutidor desde a última chamada.
    pub fn take_embedder_messages(&mut self) -> Vec<String> {
        OUT.with(|o| std::mem::take(&mut *o.borrow_mut()))
    }

    /// Entrega uma resposta do embutidor à página (texto, em geral JSON).
    /// Sem canal instalado, não faz nada.
    pub fn dispatch_embedder_message(&mut self, page: &mut Page, msg: &str) {
        self.inside(page, |rt| {
            let g = rt.global();
            if let Ok(f @ Value::Object(_)) = rt.get(g, RECV) {
                let m = rt.new_string(msg);
                let _ = rt.call(f, g, &[m]);
            }
            checkpoint(rt);
            scripts::pump(rt);
        });
    }
}
