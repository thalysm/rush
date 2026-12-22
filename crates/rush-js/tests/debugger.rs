//! Depurador: pontos de parada, passos, escopos e avaliação no quadro.

use std::cell::RefCell;
use std::rc::Rc;

use rush_js::{PauseOn, PauseReason, Resume, Runtime, ScopeKind, Value};

const URL: &str = "https://t.test/a.js";

const SRC: &str = "\
let total = 0;
function soma(a, b) {
  const r = a + b;
  return r;
}
function laco(n) {
  for (let i = 0; i < n; i++) {
    let dobro = i * 2;
    total = soma(total, dobro);
  }
  return total;
}
laco(3);
";

/// Roda `src` com pausa nas linhas dadas; cada pausa chama `on` e segue como
/// ele mandar.
fn run(
    src: &str,
    lines: &[(u32, &str)],
    pause_on: PauseOn,
    on: impl Fn(&mut Runtime, PauseReason, Value) -> (String, Resume) + 'static,
) -> (Vec<String>, String) {
    let mut rt = Runtime::new();
    let log = Rc::new(RefCell::new(Vec::new()));
    let l = log.clone();
    rt.set_debugger(Some(Rc::new(move |rt, why, v| {
        let (s, r) = on(rt, why, v);
        l.borrow_mut().push(s);
        r
    })));
    let b: Vec<_> = lines
        .iter()
        .map(|(n, c)| (URL.to_string(), *n, c.to_string()))
        .collect();
    rt.set_breakpoints(&b);
    rt.set_pause_on(pause_on);
    let out = match rt.eval_script(src, URL) {
        Ok(v) => rt.display(v),
        Err(e) => format!("erro: {}", e.message),
    };
    let log = log.borrow().clone();
    (log, out)
}

fn show(rt: &mut Runtime, frame: usize, src: &str) -> String {
    match rt.debug_eval(frame, src) {
        Ok(v) => rt.display(v),
        Err(e) => format!("{}: {}", e.name, e.message),
    }
}

#[test]
fn breakpoint_reads_and_changes_locals() {
    let (log, out) = run(SRC, &[(3, "")], PauseOn::Never, |rt, why, _| {
        assert_eq!(why, PauseReason::Breakpoint);
        let f = rt.debug_frames();
        let s = format!(
            "{}@{} < {}@{}: a={} b={} i={} r={}",
            f[0].function.as_deref().unwrap(),
            f[0].line,
            f[1].function.as_deref().unwrap(),
            f[1].line,
            show(rt, 0, "a"),
            show(rt, 0, "b"),
            show(rt, 1, "i"),
            show(rt, 0, "r"),
        );
        let _ = rt.debug_eval(0, "b = b + 10");
        (s, Resume::Run)
    });
    assert_eq!(
        log,
        [
            "soma@3 < laco@9: a=0 b=0 i=0 r=ReferenceError: Cannot access 'r' before initialization",
            "soma@3 < laco@9: a=10 b=2 i=1 r=ReferenceError: Cannot access 'r' before initialization",
            "soma@3 < laco@9: a=22 b=4 i=2 r=ReferenceError: Cannot access 'r' before initialization",
        ]
    );
    assert_eq!(out, "36");
}

#[test]
fn stepping_into_over_and_out() {
    let steps = RefCell::new(
        vec![
            Resume::Over, // 8 -> 9
            Resume::Into, // 9 -> 3
            Resume::Over, // 3 -> 4
            Resume::Out,  // 4 -> 7 (o `i++` de quem chamou)
            Resume::Run,
        ]
        .into_iter(),
    );
    let (log, out) = run(SRC, &[(8, "i == 1")], PauseOn::Never, move |rt, why, _| {
        let f = &rt.debug_frames()[0];
        (
            format!("{why:?} {}", f.line),
            steps.borrow_mut().next().unwrap(),
        )
    });
    assert_eq!(
        log,
        ["Breakpoint 8", "Step 9", "Step 3", "Step 4", "Step 7"]
    );
    assert_eq!(out, "6");
}

#[test]
fn scopes_are_listed_from_the_inside_out() {
    let (log, _) = run(
        "const topo = 'x';
         function fora(p) {
           let q = 1;
           return function () { let s = p + q; { let bloco = s; debugger; } return s; };
         }
         fora(4)();",
        &[],
        PauseOn::Never,
        |rt, why, _| {
            assert_eq!(why, PauseReason::Statement);
            let mut out = String::new();
            for s in rt.debug_scopes(0) {
                out.push_str(&format!("{:?}(", s.kind));
                for (n, v) in s.vars {
                    let t = v.map_or("?".into(), |v| rt.display(v));
                    out.push_str(&format!("{n}={t} "));
                }
                out.push(')');
            }
            (out, Resume::Run)
        },
    );
    assert_eq!(
        log,
        ["Block(bloco=5 )Local(s=5 )Closure(p=4 q=1 )Script(topo=x )"]
    );
    let _ = ScopeKind::Local;
}

#[test]
fn exceptions_pause_where_they_are_thrown() {
    let src = "function f() {\n  null.x;\n}\ntry { f(); } catch (e) {}\nf();";
    let go = |on| {
        run(src, &[], on, |rt, why, v| {
            assert_eq!(why, PauseReason::Exception);
            let f = rt.debug_frames();
            (
                format!("{} {} {}", f.len(), f[0].line, rt.display(v)),
                Resume::Run,
            )
        })
    };
    let (all, out) = go(PauseOn::All);
    assert_eq!(all.len(), 2, "{all:?}");
    assert!(all[0].starts_with("2 2 TypeError"), "{all:?}");
    assert!(out.starts_with("erro: "));
    assert_eq!(go(PauseOn::Uncaught).0.len(), 1);
    assert_eq!(go(PauseOn::Never).0.len(), 0);
}

#[test]
fn lines_that_can_stop_include_lazy_functions() {
    let mut rt = Runtime::new();
    rt.set_debugger(Some(Rc::new(|_, _, _| Resume::Run)));
    rt.eval_script(SRC, URL).unwrap();
    assert_eq!(rt.breakable_lines(URL), [1, 3, 4, 7, 8, 9, 11, 13]);
}

#[test]
fn generators_async_and_classes_run_the_same_with_the_debugger_on() {
    let src = "
      class A { #p = 1; static s = 2; get v() { return this.#p + A.s; } m(...r) { return r.length + arguments.length; } }
      function* g(n) { try { for (const x of [1, 2, n]) yield x * 2; } finally { fim.push('f'); } }
      var fim = [];
      async function h() { for await (const x of g(5)) fim.push(x); return 'ok'; }
      h().then(v => fim.push(v));
      label: for (var i = 0; i < 3; i++) { switch (i) { case 1: continue label; default: fim.push(i); } }
      do { var k = (k || 0) + 1; } while (k < 3);
      const { a, ...o } = { a: 1, b: 2 };
      const fs = []; for (let j = 0; j < 2; j++) fs.push(() => j);
      fim.push(new A().v, new A().m(1, 2), k, a, o.b, fs[0]() + fs[1](), typeof naoexiste);
    ";
    let show = "fim.join()";
    let mut off = Runtime::new();
    off.eval_script(src, URL).unwrap();
    let mut on = Runtime::new();
    on.set_debugger(Some(Rc::new(|_, _, _| Resume::Into)));
    on.request_pause();
    on.eval_script(src, URL).unwrap();
    let a = off.eval_script(show, "x").unwrap();
    let b = on.eval_script(show, "x").unwrap();
    assert_eq!(off.display(a), on.display(b));
    assert!(off.display(a).contains("ok"));
}
