//! Depurador: pausa em pontos de parada, em `debugger;`, passo a passo e em
//! exceções, com pilha, escopos e avaliação no quadro escolhido.
//!
//! Custa zero desligado: só os scripts compilados com o depurador ligado
//! têm as instruções [`Op::Debug`] (uma por comando) e todas as variáveis em
//! ambientes, que é o que deixa ler e mudar cada uma pelo nome. Código
//! compilado antes de ligar não para (é preciso recarregar a página).

use std::rc::{Rc, Weak};

use super::Runtime;
use crate::bytecode::{Code, Op, ScriptInfo, StaticScope};
use crate::heap::ObjKind;
use crate::value::{EnvRef, Value};
use crate::JsError;

/// Por que a execução parou.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PauseReason {
    Breakpoint,
    /// `debugger;` no código.
    Statement,
    Step,
    Exception,
    /// Pedido de pausa do embutidor.
    Request,
}

/// Como seguir depois de uma pausa.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resume {
    Run,
    /// Próximo comando, entrando em funções.
    Into,
    /// Próximo comando deste quadro (ou de quem o chamou).
    Over,
    /// Próximo comando de quem chamou este quadro.
    Out,
}

/// Em que exceções parar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PauseOn {
    #[default]
    Never,
    Uncaught,
    All,
}

/// Chamada na pausa; só volta quando a execução deve seguir. O valor é o da
/// exceção, em [`PauseReason::Exception`].
pub type PauseHook = Rc<dyn Fn(&mut Runtime, PauseReason, Value) -> Resume>;

/// Um script da página, na ordem em que foi compilado.
#[derive(Clone, Debug)]
pub struct ScriptSource {
    pub id: u32,
    pub name: String,
    /// `None` se ele rodou e saiu da memória.
    pub source: Option<Rc<str>>,
    pub module: bool,
    /// Compilado com o depurador ligado: os pontos de parada valem nele.
    pub debug: bool,
}

/// Um quadro da pilha pausada (0 = o do topo).
#[derive(Clone, Debug)]
pub struct DebugFrame {
    /// Vazio em funções anônimas; `None` no topo de um script.
    pub function: Option<String>,
    pub script: String,
    pub line: u32,
    pub col: u32,
    /// Dá para ver os escopos e avaliar nele.
    pub live: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScopeKind {
    Local,
    Block,
    Closure,
    Module,
    /// `let`/`const`/`class` do topo dos scripts clássicos.
    Script,
}

/// Variáveis de um escopo; `None` = ainda não inicializada.
pub struct DebugScope {
    pub kind: ScopeKind,
    pub vars: Vec<(String, Option<Value>)>,
}

#[derive(Clone, Debug)]
struct Breakpoint {
    script: String,
    line: u32,
    /// Só para se a expressão for verdadeira.
    condition: String,
}

enum Step {
    None,
    Into,
    /// Para quando a pilha tiver no máximo tantos quadros.
    Depth(usize),
}

pub(crate) struct Debugger {
    hook: PauseHook,
    breakpoints: Vec<Breakpoint>,
    pause_on: PauseOn,
    step: Step,
    request: bool,
    /// Dentro do gancho: o que ele avaliar não para.
    paused: bool,
    /// Última exceção que parou (a mesma sobe por vários quadros).
    thrown: Value,
}

/// Scripts da página conhecidos pelas ferramentas de desenvolvedor.
#[derive(Default)]
pub(crate) struct Scripts {
    list: Vec<Known>,
    /// Scripts no próprio HTML: não dá para buscá-los de novo depois que
    /// saem da memória, então os primeiros [`MAX_INLINE`] bytes ficam.
    inline: Vec<Rc<ScriptInfo>>,
    inline_bytes: usize,
    /// Com as ferramentas abertas, os fontes ficam vivos.
    keep: Vec<Rc<ScriptInfo>>,
    keeping: bool,
    next: u32,
}

struct Known {
    id: u32,
    name: String,
    module: bool,
    debug: bool,
    script: Weak<ScriptInfo>,
}

const MAX_INLINE: usize = 512 << 10;
const MAX_KNOWN: usize = 2000;

/// Scripts com endereço: os da página (os internos têm nomes simples).
fn is_page_script(name: &str) -> bool {
    name.contains("://") || name.starts_with("about:") || name.starts_with("data:")
}

/// Ponto de parada de um comando ([`Op::Debug`]).
pub(crate) struct DebugSite {
    pub(crate) pos: u32,
    /// É um `debugger;`.
    pub(crate) statement: bool,
    pub(crate) scope: Option<std::sync::Arc<StaticScope>>,
}

fn chain_len(mut s: Option<&std::sync::Arc<StaticScope>>) -> usize {
    let mut n = 0;
    while let Some(x) = s {
        n += 1;
        s = x.parent.as_ref();
    }
    n
}

impl Runtime {
    // -------------------------------------------------------- scripts

    /// `debug` do [`ScriptInfo`] de um script a compilar agora.
    pub(crate) fn debug_new_script(&mut self, script: &Rc<ScriptInfo>) {
        if !is_page_script(&script.name) {
            return;
        }
        script.debug.set(self.debugger.is_some());
        self.debug_register(script);
    }

    pub(crate) fn debug_register(&mut self, script: &Rc<ScriptInfo>) {
        if !is_page_script(&script.name) {
            return;
        }
        let s = &mut self.scripts;
        s.next += 1;
        if s.list.len() >= MAX_KNOWN {
            s.list.retain(|k| k.script.strong_count() > 0);
        }
        s.list.push(Known {
            id: s.next,
            name: script.name.clone(),
            module: script.module_id.get() != u32::MAX,
            debug: script.debug.get(),
            script: Rc::downgrade(script),
        });
        let inline = script.name.contains("#inline-");
        if inline && s.inline_bytes + script.source.len() <= MAX_INLINE {
            s.inline_bytes += script.source.len();
            s.inline.push(script.clone());
        }
        if s.keeping {
            s.keep.push(script.clone());
        }
        if script.debug.get() {
            self.debug_arm(script);
        }
    }

    /// Segura os fontes dos scripts daqui em diante (e os ainda vivos).
    pub fn keep_scripts(&mut self, on: bool) {
        let s = &mut self.scripts;
        s.keeping = on;
        s.keep.clear();
        if on {
            s.keep = s.list.iter().filter_map(|k| k.script.upgrade()).collect();
        }
    }

    /// Scripts que a página já compilou.
    pub fn page_scripts(&self) -> Vec<ScriptSource> {
        self.scripts
            .list
            .iter()
            .map(|k| ScriptSource {
                id: k.id,
                name: k.name.clone(),
                source: k.script.upgrade().map(|s| Rc::from(&*s.source)),
                module: k.module,
                debug: k.debug,
            })
            .collect()
    }

    // ------------------------------------------------------ controle

    /// Liga (com o gancho de pausa) ou desliga o depurador.
    pub fn set_debugger(&mut self, hook: Option<PauseHook>) {
        self.debugger = hook.map(|hook| {
            Box::new(Debugger {
                hook,
                breakpoints: Vec::new(),
                pause_on: PauseOn::Never,
                step: Step::None,
                request: false,
                paused: false,
                thrown: Value::Undefined,
            })
        });
        self.debug_arm_all();
    }

    pub fn debugger_on(&self) -> bool {
        self.debugger.is_some()
    }

    pub fn set_pause_on(&mut self, on: PauseOn) {
        if let Some(d) = self.debugger.as_mut() {
            d.pause_on = on;
        }
    }

    /// Para no próximo comando que rodar.
    pub fn request_pause(&mut self) {
        if let Some(d) = self.debugger.as_mut() {
            d.request = true;
        }
    }

    /// Troca os pontos de parada: `(script, linha, condição)`.
    pub fn set_breakpoints(&mut self, list: &[(String, u32, String)]) {
        let Some(d) = self.debugger.as_mut() else {
            return;
        };
        d.breakpoints = list
            .iter()
            .map(|(s, l, c)| Breakpoint {
                script: s.clone(),
                line: *l,
                condition: c.clone(),
            })
            .collect();
        self.debug_arm_all();
    }

    /// A execução vinda do embutidor acabou: um passo que não achou onde
    /// parar não vale para o próximo evento.
    pub fn debug_end_turn(&mut self) {
        if self.frames.is_empty() {
            if let Some(d) = self.debugger.as_mut() {
                d.step = Step::None;
                d.thrown = Value::Undefined;
            }
        }
    }

    fn debug_arm_all(&mut self) {
        let all: Vec<Rc<ScriptInfo>> = self
            .scripts
            .list
            .iter()
            .filter_map(|k| k.script.upgrade())
            .collect();
        for s in all {
            self.debug_arm(&s);
        }
    }

    /// Resolve os pontos de parada de um script: cada linha vira o primeiro
    /// comando nela ou depois dela.
    fn debug_arm(&mut self, script: &Rc<ScriptInfo>) {
        let mut out: Vec<(u32, Rc<str>)> = Vec::new();
        let wanted: Vec<(u32, String)> = self
            .debugger
            .iter()
            .flat_map(|d| &d.breakpoints)
            .filter(|b| b.script == script.name)
            .map(|b| (b.line, b.condition.clone()))
            .collect();
        if !wanted.is_empty() && script.debug.get() {
            let stops = self.debug_stops(script);
            for (line, cond) in wanted {
                if let Some(&(_, pos)) = stops.iter().find(|(l, _)| *l >= line) {
                    out.push((pos, Rc::from(cond.as_str())));
                }
            }
        }
        *script.breaks.borrow_mut() = out;
    }

    /// Linhas em que dá para parar num script.
    pub fn breakable_lines(&mut self, name: &str) -> Vec<u32> {
        let found = self
            .scripts
            .list
            .iter()
            .rev()
            .filter_map(|k| k.script.upgrade())
            .find(|s| s.name == name);
        let Some(s) = found else { return Vec::new() };
        let mut v: Vec<u32> = self.debug_stops(&s).iter().map(|x| x.0).collect();
        v.dedup();
        v
    }

    /// `(linha, posição)` de cada comando do script, em ordem. Compila uma
    /// cópia só para isso: as funções da página são preguiçosas.
    fn debug_stops(&mut self, script: &Rc<ScriptInfo>) -> Rc<Vec<(u32, u32)>> {
        if let Some(s) = script.stops.get() {
            return s.clone();
        }
        let prog = if script.module_id.get() != u32::MAX {
            crate::parser::parse_module(&script.source)
        } else {
            crate::parser::parse_script(&script.source)
        };
        let copy = Rc::new(ScriptInfo::new(&script.name, script.source.clone()));
        copy.debug.set(true);
        let mut v = Vec::new();
        if let Ok(prog) = prog {
            let mut work = Vec::new();
            if let Ok(c) = crate::compiler::compile_program(&mut self.heap, &prog, copy.clone()) {
                work.push(c);
            }
            while let Some(c) = work.pop() {
                v.extend(c.debug.iter().map(|d| (copy.line_col(d.pos).0, d.pos)));
                for f in &c.funcs {
                    if let Ok(c) = crate::compiler::compile_function(&mut self.heap, f) {
                        work.push(c);
                    }
                }
            }
        }
        v.sort_unstable();
        v.dedup();
        let v = Rc::new(v);
        let _ = script.stops.set(v.clone());
        v
    }

    // --------------------------------------------------------- pausa

    /// [`Op::Debug`]: decide se a execução para aqui.
    pub(crate) fn debug_stop(&mut self, code: &Rc<Code>, i: u32) {
        let depth = self.frames.len();
        let Some(d) = self.debugger.as_mut() else {
            return;
        };
        if d.paused {
            return;
        }
        let site = &code.debug[i as usize];
        let stepping = match d.step {
            Step::None => false,
            Step::Into => true,
            Step::Depth(n) => depth <= n,
        };
        let reason = if site.statement {
            Some(PauseReason::Statement)
        } else if stepping {
            Some(PauseReason::Step)
        } else if d.request {
            Some(PauseReason::Request)
        } else {
            None
        };
        let cond = {
            let b = code.script.breaks.borrow();
            b.iter().find(|b| b.0 == site.pos).map(|b| b.1.clone())
        };
        let hit = match cond {
            Some(c) if c.trim().is_empty() => true,
            Some(c) => self.debug_condition(&c),
            None => false,
        };
        let reason = match reason {
            _ if hit => PauseReason::Breakpoint,
            Some(r) => r,
            None => return,
        };
        self.debug_pause(reason, Value::Undefined);
    }

    fn debug_condition(&mut self, src: &str) -> bool {
        if let Some(d) = self.debugger.as_mut() {
            d.paused = true;
        }
        let pc = self.pc;
        // Condição com erro também para: quem depura precisa ver.
        let r = self.debug_eval(0, src).map_or(true, |v| self.to_boolean(v));
        self.pc = pc;
        if let Some(d) = self.debugger.as_mut() {
            d.paused = false;
        }
        r
    }

    /// Exceção começando a subir pela pilha.
    pub(crate) fn debug_throw(&mut self, exc: Value) {
        let caught = !self.handlers.is_empty();
        let Some(d) = self.debugger.as_mut() else {
            return;
        };
        let wanted = match d.pause_on {
            PauseOn::Never => false,
            PauseOn::Uncaught => !caught,
            PauseOn::All => true,
        };
        if d.paused || !wanted || same(d.thrown, exc) {
            return;
        }
        let page = self
            .frames
            .last()
            .is_some_and(|f| f.code.script.debug.get());
        if page {
            d.thrown = exc;
            self.debug_pause(PauseReason::Exception, exc);
        }
    }

    fn debug_pause(&mut self, reason: PauseReason, value: Value) {
        let depth = self.frames.len();
        let Some(d) = self.debugger.as_mut() else {
            return;
        };
        d.paused = true;
        d.request = false;
        d.step = Step::None;
        let hook = d.hook.clone();
        let pc = self.pc;
        if let Some(f) = self.frames.last_mut() {
            f.pc = pc;
        }
        let root = self.root(value);
        let mark = self.temp_roots.len();
        let saved = std::mem::replace(&mut self.in_native, true);
        let mode = self.resume_mode;
        let r = hook(self, reason, value);
        self.resume_mode = mode;
        self.in_native = saved;
        self.temp_roots.truncate(mark);
        self.unroot(root);
        self.pc = pc;
        if let Some(d) = self.debugger.as_mut() {
            d.paused = false;
            d.step = match r {
                Resume::Run => Step::None,
                Resume::Into => Step::Into,
                Resume::Over => Step::Depth(depth),
                Resume::Out => Step::Depth(depth.saturating_sub(1)),
            };
        }
    }

    // -------------------------------------------------------- inspeção

    /// Pilha atual, do topo para baixo.
    pub fn debug_frames(&self) -> Vec<DebugFrame> {
        let top = self.frames.len();
        self.frames
            .iter()
            .enumerate()
            .rev()
            .map(|(i, f)| {
                let pc = if i + 1 == top { self.pc } else { f.pc };
                let pos = match self.debug_site(i, pc) {
                    // No topo a posição é a do comando, não a da última
                    // expressão avaliada.
                    Some(s)
                        if i + 1 == top
                            && matches!(f.code.ops.get(pc.wrapping_sub(1)), Some(Op::Debug(_))) =>
                    {
                        s.pos
                    }
                    _ => f.code.pos_at(pc.saturating_sub(1)),
                };
                let (line, col) = f.code.script.line_col(pos);
                DebugFrame {
                    function: f.callee.map(|_| f.code.name.to_string()),
                    script: f.code.script.name.clone(),
                    line,
                    col,
                    live: !f.code.debug.is_empty(),
                }
            })
            .collect()
    }

    /// Comando em execução num quadro: a instrução de parada mais próxima
    /// antes de `pc`.
    fn debug_site(&self, frame: usize, pc: usize) -> Option<&DebugSite> {
        let code = &self.frames[frame].code;
        code.ops[..pc.min(code.ops.len())]
            .iter()
            .rev()
            .find_map(|op| match op {
                Op::Debug(i) => code.debug.get(*i as usize),
                _ => None,
            })
    }

    /// Ambientes do quadro com os nomes de cada um, do mais interno para
    /// fora.
    fn debug_chain(&self, frame: usize) -> Option<Vec<(std::sync::Arc<StaticScope>, EnvRef)>> {
        let i = self.frames.len().checked_sub(frame + 1)?;
        let f = &self.frames[i];
        let pc = if frame == 0 { self.pc } else { f.pc };
        let mut scope = self.debug_site(i, pc)?.scope.clone();
        let mut envs = Vec::new();
        let mut e = f.env;
        while let Some(x) = e {
            envs.push(x);
            e = self.heap.env(x).parent();
        }
        // O comando mais próximo pode ser de um bloco que já acabou.
        while chain_len(scope.as_ref()) > envs.len() {
            scope = scope.and_then(|s| s.parent.clone());
        }
        let skip = envs.len() - chain_len(scope.as_ref());
        let mut out = Vec::new();
        for e in envs.into_iter().skip(skip) {
            let s = scope?;
            scope = s.parent.clone();
            out.push((s, e));
        }
        Some(out)
    }

    /// Escopos visíveis num quadro (0 = topo), do mais interno para fora. Os
    /// valores ficam enraizados até a pausa acabar.
    pub fn debug_scopes(&mut self, frame: usize) -> Vec<DebugScope> {
        let Some(chain) = self.debug_chain(frame) else {
            return Vec::new();
        };
        let f = &self.frames[self.frames.len() - 1 - frame];
        let module = f.code.script.module_id.get() != u32::MAX;
        let outer = match f.callee.map(|c| &self.heap.obj(c).kind) {
            Some(ObjKind::Function(c)) => chain_len(c.info.scope.as_ref()),
            _ => 0,
        };
        let own = chain.len().saturating_sub(outer);
        let total = chain.len();
        let mut out = Vec::new();
        for (k, (scope, env)) in chain.into_iter().enumerate() {
            if scope.is_with {
                continue;
            }
            let mut vars: Vec<(String, Option<Value>)> = Vec::new();
            for b in &scope.names {
                let v = self
                    .heap
                    .env(env)
                    .get_opt(b.slot as usize)
                    .filter(|v| !matches!(v, Value::Empty));
                // Nomes internos do compilador não são da página.
                if b.name
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
                {
                    vars.push((b.name.to_string(), v));
                }
            }
            if vars.is_empty() {
                continue;
            }
            let kind = if module && k + 1 == total {
                ScopeKind::Module
            } else if k + 1 == own {
                ScopeKind::Local
            } else if k < own {
                ScopeKind::Block
            } else {
                ScopeKind::Closure
            };
            out.push(DebugScope { kind, vars });
        }
        let mut lex: Vec<(String, Option<Value>)> = Vec::new();
        let names: Vec<_> = self.global_lex.iter().map(|(k, v)| (*k, v.0)).collect();
        for (k, v) in names {
            if let crate::value::Key::Str(s) = k {
                let v = (!matches!(v, Value::Empty)).then_some(v);
                lex.push((self.heap.str(s).to_rust(), v));
            }
        }
        if !lex.is_empty() {
            lex.sort_by(|a, b| a.0.cmp(&b.0));
            out.push(DebugScope {
                kind: ScopeKind::Script,
                vars: lex,
            });
        }
        for s in &out {
            for (_, v) in &s.vars {
                self.temp_roots.extend(*v);
            }
        }
        out
    }

    /// `this` de um quadro.
    pub fn debug_this(&self, frame: usize) -> Value {
        match self.frames.iter().rev().nth(frame).map(|f| f.this) {
            None | Some(Value::Empty) => Value::Undefined,
            Some(v) => v,
        }
    }

    /// Avalia `src` com as variáveis de um quadro (como um `eval` direto
    /// naquele ponto).
    pub fn debug_eval(&mut self, frame: usize, src: &str) -> Result<Value, JsError> {
        let r = self.debug_eval_in(frame, src);
        r.map_err(|e| self.to_js_error(e))
    }

    fn debug_eval_in(&mut self, frame: usize, src: &str) -> Result<Value, Value> {
        let chain = self.debug_chain(frame);
        let Some(i) = self.frames.len().checked_sub(frame + 1) else {
            return Err(self.reference_error("sem esse quadro na pilha"));
        };
        let f = &self.frames[i];
        let (this, callee, nt, strict) = (f.this, f.callee, f.new_target, f.code.strict);
        let (scope, env) = match chain.and_then(|c| c.into_iter().next()) {
            Some((s, e)) => (Some(s), Some(e)),
            None => (None, None),
        };
        let code = self.compile_eval_src(src, strict, scope, false, false)?;
        self.run_eval_code(code, env, this, callee, nt)
    }
}

fn same(a: Value, b: Value) -> bool {
    match (a, b) {
        (Value::Object(a), Value::Object(b)) => a == b,
        _ => false,
    }
}
