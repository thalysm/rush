//! Aba "Fontes": scripts e folhas da página, e o depurador.
//!
//! Parada, a página fica no meio do JS dela: o gancho roda um laço próprio
//! sobre a mesma fila de eventos, responde ao painel (`Debugger.*`, avaliar,
//! expandir objetos) e aos batimentos, e guarda o resto para depois.
//! Navegar, fechar ou perder o navegador solta a página.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::mpsc::Receiver;
use std::sync::Arc;

use rush_engine::ResourceLoader;
use rush_ipc::{InputEvent, ToBrowser, ToRenderer};
use rush_webapi::debugger::{DebugConfig, DebugHook, Paused, Resume};

use super::devtools::esc;
use super::{Event, Out, Renderer};
use crate::json::Json;

/// Maior fonte mandado para o painel.
const MAX_SOURCE: usize = 8 << 20;

#[derive(Default)]
pub(super) struct Debug {
    /// Fila de eventos do laço principal, dividida com o gancho.
    pub rx: Option<Rc<Receiver<Event>>>,
    config: Rc<RefCell<DebugConfig>>,
    /// Chegaram durante uma pausa: o laço principal os trata primeiro.
    deferred: Rc<RefCell<Vec<Event>>>,
    /// A página vai embora: não para mais.
    leaving: Rc<Cell<bool>>,
}

fn parse_config(p: &Json) -> DebugConfig {
    DebugConfig {
        on: p.bool("on").unwrap_or(false),
        pause_on: p.get_str("pauseOn").unwrap_or("never").to_string(),
        breakpoints: p
            .arr("breakpoints")
            .iter()
            .filter_map(|b| {
                Some((
                    b.get_str("script")?.to_string(),
                    b.num("line")?.clamp(1.0, 1e9) as u32,
                    b.get_str("condition").unwrap_or("").to_string(),
                ))
            })
            .take(1000)
            .collect(),
    }
}

fn lines_json(v: &[u32]) -> String {
    let v: Vec<String> = v.iter().map(u32::to_string).collect();
    format!("[{}]", v.join(","))
}

fn source_json(text: Option<String>) -> Result<String, String> {
    let t = text.ok_or("o fonte não está mais na memória; recarregue a página")?;
    if t.len() > MAX_SOURCE {
        return Err("arquivo grande demais para mostrar".into());
    }
    Ok(esc(&t))
}

/// Uma mensagem do painel com a página parada: a resposta, ou como seguir.
fn answer(
    p: &mut Paused<'_>,
    config: &RefCell<DebugConfig>,
    method: &str,
    params: &Json,
) -> Result<Result<String, String>, Resume> {
    let frame = params.u64("frame").unwrap_or(0) as usize;
    Ok(match method {
        "Debugger.resume" => {
            return Err(match params.get_str("how").unwrap_or("") {
                "into" => Resume::Into,
                "over" => Resume::Over,
                "out" => Resume::Out,
                _ => Resume::Run,
            })
        }
        "Debugger.configure" => {
            let c = parse_config(params);
            let off = !c.on;
            p.configure(&c);
            *config.borrow_mut() = c;
            if off {
                return Err(Resume::Run);
            }
            Ok("true".into())
        }
        "Debugger.state" => Ok(p.json()),
        "Debugger.scopes" => Ok(p.scopes(frame)),
        "Debugger.lines" => Ok(lines_json(
            &p.breakable(params.get_str("script").unwrap_or("")),
        )),
        "Runtime.evaluate" => Ok(p.eval(frame, params.get_str("expr").unwrap_or(""))),
        "Runtime.getProperties" => p
            .props(params.u64("objectId").unwrap_or(0) as u32)
            .ok_or_else(|| "objeto não existe mais".into()),
        "Sources.list" => Ok(format!("{{\"scripts\":{},\"paused\":true}}", p.scripts())),
        "Sources.script" => source_json(p.script_source(params.u64("id").unwrap_or(0) as u32)),
        "Runtime.complete" => Ok("[]".into()),
        _ => Err("a página está parada no depurador".into()),
    })
}

impl Debug {
    /// Eventos guardados durante a última pausa.
    pub fn take_deferred(&self) -> Vec<Event> {
        self.leaving.set(false);
        std::mem::take(&mut *self.deferred.borrow_mut())
    }

    /// Deixa `ev` para o laço principal, na ordem.
    pub fn defer(&self, ev: Event) {
        self.deferred.borrow_mut().push(ev);
    }

    /// Tira da fila guardada os passos da roda, na ordem.
    pub fn take_wheels(&self) -> Vec<(u64, rush_ipc::Wheel)> {
        let mut wheels = Vec::new();
        self.deferred.borrow_mut().retain(|ev| match ev {
            Event::Msg(ToRenderer::Input {
                seq,
                event: InputEvent::Wheel(w),
            }) if !w.mods.ctrl => {
                wheels.push((*seq, *w));
                false
            }
            _ => true,
        });
        wheels
    }

    pub fn on(&self) -> bool {
        self.config.borrow().on
    }

    pub fn has_deferred(&self) -> bool {
        !self.deferred.borrow().is_empty()
    }

    fn hook(&self, out: Arc<Out>) -> Option<DebugHook> {
        let rx = self.rx.clone()?;
        let config = self.config.clone();
        let deferred = self.deferred.clone();
        let leaving = self.leaving.clone();
        Some(Rc::new(move |p: &mut Paused<'_>| {
            if leaving.get() {
                return Resume::Run;
            }
            let event = |name: &str, data: &str| {
                out.send(&ToBrowser::Devtools(format!(
                    "{{\"event\":\"{name}\",\"data\":{data}}}"
                )));
            };
            event("Debugger.paused", &p.json());
            let how = loop {
                let Ok(ev) = rx.recv() else {
                    leaving.set(true);
                    break Resume::Run;
                };
                match ev {
                    Event::Msg(ToRenderer::Ping(n)) => {
                        out.send(&ToBrowser::Pong(n));
                    }
                    // Quem mexe na página parada não mexe em nada; só o que
                    // solta um botão ou tecla já pressionados chega depois.
                    Event::Msg(ToRenderer::Input {
                        seq,
                        event: event @ (InputEvent::MouseUp { .. } | InputEvent::KeyUp { .. }),
                    }) => deferred
                        .borrow_mut()
                        .push(Event::Msg(ToRenderer::Input { seq, event })),
                    Event::Msg(ToRenderer::Input { .. }) => {}
                    Event::Msg(ToRenderer::Devtools(text)) => {
                        let Ok(req) = Json::parse(&text) else {
                            continue;
                        };
                        let id = req.u64("id").unwrap_or(0);
                        let method = req.get_str("method").unwrap_or("").to_string();
                        let params = req.get("params").cloned().unwrap_or_else(Json::obj);
                        if method == "Agent.attach" {
                            deferred
                                .borrow_mut()
                                .push(Event::Msg(ToRenderer::Devtools(text)));
                            // O painel fechou: a página segue.
                            if params.bool("on") == Some(false) {
                                config.borrow_mut().on = false;
                                leaving.set(true);
                                break Resume::Run;
                            }
                            continue;
                        }
                        let (reply, end) = match answer(p, &config, &method, &params) {
                            Ok(Ok(r)) => (format!("{{\"id\":{id},\"result\":{r}}}"), None),
                            Ok(Err(e)) => (format!("{{\"id\":{id},\"error\":{}}}", esc(&e)), None),
                            Err(how) => (format!("{{\"id\":{id},\"result\":true}}"), Some(how)),
                        };
                        if id != 0 {
                            out.send(&ToBrowser::Devtools(reply));
                        }
                        if let Some(how) = end {
                            break how;
                        }
                    }
                    ev => {
                        let go = matches!(
                            ev,
                            Event::Quit
                                | Event::Msg(
                                    ToRenderer::Commit(_) | ToRenderer::Shutdown | ToRenderer::Stop
                                )
                        );
                        deferred.borrow_mut().push(ev);
                        if go {
                            leaving.set(true);
                            break Resume::Run;
                        }
                    }
                }
            };
            event("Debugger.resumed", "{}");
            how
        }))
    }
}

impl Renderer {
    /// Página nova: o depurador e o registro de fontes valem desde o
    /// primeiro script.
    pub(super) fn debug_new_page(&self, js: &mut crate::js::PageJs) {
        let c = self.debug.config.borrow().clone();
        if self.devtools.attached || c.on {
            js.web().keep_sources(true);
        }
        if c.on {
            if let Some(h) = self.debug.hook(self.out.clone()) {
                js.web().set_debug(&c, h);
            }
        }
    }

    /// Painel aberto ou fechado.
    pub(super) fn debug_attach(&mut self, on: bool) {
        if !on {
            *self.debug.config.borrow_mut() = DebugConfig::default();
            self.debug_apply();
        }
        if let Some(js) = self.page.as_mut().and_then(|p| p.js.as_mut()) {
            js.web().keep_sources(on);
        }
    }

    fn debug_apply(&mut self) {
        let c = self.debug.config.borrow().clone();
        let hook = self.debug.hook(self.out.clone());
        if let (Some(js), Some(h)) = (self.page.as_mut().and_then(|p| p.js.as_mut()), hook) {
            js.web().set_debug(&c, h);
        }
    }

    pub(super) fn debug_call(&mut self, method: &str, params: &Json) -> Result<String, String> {
        if method == "Debugger.configure" {
            *self.debug.config.borrow_mut() = parse_config(params);
            self.debug_apply();
            return Ok("true".into());
        }
        // Resposta atrasada a uma pausa que já acabou.
        if matches!(
            method,
            "Debugger.resume" | "Debugger.state" | "Debugger.scopes"
        ) {
            return Ok("null".into());
        }
        let p = self.page.as_mut().ok_or("sem página")?;
        match method {
            "Debugger.pause" => {
                let js = p.js.as_mut().ok_or("sem JavaScript")?;
                js.web().debug_pause_soon();
                Ok("true".into())
            }
            "Debugger.lines" => {
                let js = p.js.as_mut().ok_or("sem JavaScript")?;
                let name = params.get_str("script").unwrap_or("");
                Ok(lines_json(&js.web().debug_breakable(&mut p.page, name)))
            }
            "Sources.list" => {
                let scripts = match p.js.as_mut() {
                    Some(js) => js.web().debug_scripts(),
                    None => "[]".into(),
                };
                let doc = &p.page.doc;
                let mut sheets: Vec<String> = Vec::new();
                let mut inline = 0;
                for n in doc.descendants(rush_dom::NodeId::ROOT) {
                    let Some(e) = doc.element(n) else { continue };
                    let css = |a: &str| {
                        a.split_ascii_whitespace()
                            .any(|r| r.eq_ignore_ascii_case("stylesheet"))
                    };
                    let name = match &*e.tag {
                        "style" => {
                            inline += 1;
                            format!("{}#style-{inline}", p.page.url)
                        }
                        "link" if e.attr("rel").is_some_and(css) => {
                            let href = e.attr("href").unwrap_or("");
                            match self.loader.resolve(&p.page.url, href) {
                                Some(u) => u,
                                None => continue,
                            }
                        }
                        _ => continue,
                    };
                    sheets.push(format!("{{\"node\":{},\"name\":{}}}", n.0, esc(&name)));
                }
                Ok(format!(
                    "{{\"scripts\":{scripts},\"page\":{},\"sheets\":[{}]}}",
                    esc(&p.page.url),
                    sheets.join(",")
                ))
            }
            "Sources.script" => {
                let js = p.js.as_mut().ok_or("sem JavaScript")?;
                let id = params.u64("id").unwrap_or(0) as u32;
                let web = js.web();
                let text = web.debug_source(id).or_else(|| {
                    let r = self.loader.fetch_subresource(&web.debug_script_url(id)?);
                    Some(String::from_utf8_lossy(&r.ok()?.body).into_owned())
                });
                source_json(text)
            }
            "Sources.sheet" => {
                let n = rush_dom::NodeId(params.u64("node").ok_or("nó ausente")? as u32);
                let doc = &p.page.doc;
                let e = doc.element(n).ok_or("a folha não está mais na página")?;
                if &*e.tag == "style" {
                    return source_json(Some(doc.text_content(n)));
                }
                let url = self
                    .loader
                    .resolve(&p.page.url, e.attr("href").unwrap_or(""))
                    .ok_or("endereço inválido")?;
                // Sai do cache HTTP do navegador quando ele tem.
                let r = self.loader.fetch_subresource(&url)?;
                source_json(Some(String::from_utf8_lossy(&r.body).into_owned()))
            }
            _ => Err(format!("método desconhecido: {method}")),
        }
    }
}
