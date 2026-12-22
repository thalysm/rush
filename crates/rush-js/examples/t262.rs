//! Executor do test262 oficial (tc39/test262) para o rush-js.
//!
//! Uso: `t262 <raiz do test262>`; lê caminhos de teste (relativos à raiz) do
//! stdin, um por linha, e escreve uma linha por teste:
//! `PASS <caminho>` ou `FAIL <caminho> :: <motivo>`. O driver
//! (`tools/t262.py`) roda vários em paralelo e reinicia o processo se um
//! teste travar ou derrubar o executor.

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use rush_js::{RealmId, Runtime, Value};

struct Meta {
    includes: Vec<String>,
    flags: Vec<String>,
    negative: Option<(String, String)>,
}

fn list(v: &str) -> Vec<String> {
    v.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn parse_meta(src: &str) -> Meta {
    let mut m = Meta {
        includes: Vec::new(),
        flags: Vec::new(),
        negative: None,
    };
    let Some(a) = src.find("/*---") else { return m };
    let Some(b) = src[a..].find("---*/") else {
        return m;
    };
    let yaml = &src[a + 5..a + b];
    let mut key = String::new();
    let (mut phase, mut ty) = (String::new(), String::new());
    for line in yaml.lines() {
        let t = line.trim();
        let indented = line.starts_with(' ') || line.starts_with('\t');
        if !indented {
            if let Some((k, v)) = t.split_once(':') {
                key = k.trim().to_string();
                let v = v.trim();
                match key.as_str() {
                    "includes" if !v.is_empty() => m.includes = list(v),
                    "flags" if !v.is_empty() => m.flags = list(v),
                    _ => {}
                }
            }
            continue;
        }
        match key.as_str() {
            "includes" => {
                if let Some(x) = t.strip_prefix("- ") {
                    m.includes.push(x.trim().to_string());
                }
            }
            "flags" => {
                if let Some(x) = t.strip_prefix("- ") {
                    m.flags.push(x.trim().to_string());
                }
            }
            "negative" => {
                if let Some((k, v)) = t.split_once(':') {
                    match k.trim() {
                        "phase" => phase = v.trim().to_string(),
                        "type" => ty = v.trim().to_string(),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    if !ty.is_empty() {
        m.negative = Some((phase, ty));
    }
    m
}

thread_local! {
    static PRINTED: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn print_fn(rt: &mut Runtime, _: Value, args: &[Value]) -> Result<Value, Value> {
    let s = match args.first() {
        Some(v) => rt.display(*v),
        None => String::new(),
    };
    PRINTED.with(|p| p.borrow_mut().push(s));
    Ok(Value::Undefined)
}

fn create_realm(rt: &mut Runtime, _: Value, _: &[Value]) -> Result<Value, Value> {
    let Some((id, _)) = rt.create_realm() else {
        return Err(rt.range_error("realms demais"));
    };
    Ok(rt.with_realm(id, |rt| {
        let _ = rt.install_extras();
        install_262(rt, id)
    }))
}

fn eval_script(rt: &mut Runtime, _: Value, args: &[Value]) -> Result<Value, Value> {
    let id = match rt.callee_data() {
        Value::Number(n) => n as RealmId,
        _ => rt.current_realm(),
    };
    let src = match args.first() {
        Some(v) => rt.to_rust_string(*v).map_err(|e| e.value)?,
        None => String::new(),
    };
    rt.with_realm(id, |rt| rt.eval_script(&src, "evalScript"))
        .map_err(|e| e.value)
}

fn gc_fn(rt: &mut Runtime, _: Value, _: &[Value]) -> Result<Value, Value> {
    rt.gc();
    Ok(Value::Undefined)
}

/// `$262` do realm atual.
fn install_262(rt: &mut Runtime, id: RealmId) -> Value {
    let g = rt.global();
    let o = rt.new_object();
    let f = rt.new_function("createRealm", create_realm, 0);
    let _ = rt.set(o, "createRealm", f);
    let f = rt.new_function_with_data("evalScript", eval_script, 1, Value::Number(id as f64));
    let _ = rt.set(o, "evalScript", f);
    let f = rt.new_function("gc", gc_fn, 0);
    let _ = rt.set(o, "gc", f);
    let _ = rt.set(o, "global", g);
    let p = rt.new_function("print", print_fn, 1);
    let _ = rt.set(g, "print", p);
    let _ = rt.set(g, "$262", o);
    let _ = rt.eval_script(
        "$262.detachArrayBuffer = function (b) { b.transfer(); }; $262.agent = {};",
        "host",
    );
    o
}

fn run_one(root: &Path, rel: &str, cache: &mut HashMap<String, String>) -> Result<(), String> {
    let path = root.join(rel);
    let src = std::fs::read_to_string(&path).map_err(|e| format!("ler: {e}"))?;
    let meta = parse_meta(&src);
    let has = |f: &str| meta.flags.iter().any(|x| x == f);
    let module = has("module");
    let raw = has("raw");
    let is_async = has("async");
    let mut harness = String::new();
    if !raw {
        let mut inc = vec!["assert.js".to_string(), "sta.js".to_string()];
        if is_async {
            inc.push("doneprintHandle.js".to_string());
        }
        inc.extend(meta.includes.iter().cloned());
        for i in inc {
            let s = match cache.get(&i) {
                Some(s) => s.clone(),
                None => {
                    let s = std::fs::read_to_string(root.join("harness").join(&i))
                        .map_err(|e| format!("harness {i}: {e}"))?;
                    cache.insert(i.clone(), s.clone());
                    s
                }
            };
            harness.push_str(&s);
            harness.push('\n');
        }
    }
    let modes: Vec<bool> = if module || raw || has("noStrict") {
        vec![false]
    } else if has("onlyStrict") {
        vec![true]
    } else {
        vec![false, true]
    };
    for strict in modes {
        run_mode(&path, &src, &harness, &meta, strict, module, is_async)
            .map_err(|e| format!("{}{e}", if strict { "[strict] " } else { "" }))?;
    }
    Ok(())
}

fn run_mode(
    path: &Path,
    src: &str,
    harness: &str,
    meta: &Meta,
    strict: bool,
    module: bool,
    is_async: bool,
) -> Result<(), String> {
    PRINTED.with(|p| p.borrow_mut().clear());
    let mut rt = Runtime::new();
    rt.set_console(|_, _| {});
    rt.set_timezone_offset(0);
    rt.install_extras()
        .map_err(|e| format!("embutidos: {}: {}", e.name, e.message))?;
    install_262(&mut rt, 0);
    if !harness.is_empty() {
        rt.eval_script(harness, "harness")
            .map_err(|e| format!("harness: {}: {}", e.name, e.message))?;
    }
    let r = if module {
        let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        rt.set_module_loader(Box::new(move |spec: &str, referrer: &str| {
            let base = Path::new(referrer)
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| dir.clone());
            let p: PathBuf = base.join(spec);
            let p = p.canonicalize().unwrap_or(p);
            let s = std::fs::read_to_string(&p).map_err(|e| format!("{spec}: {e}"))?;
            Ok((p.to_string_lossy().into_owned(), s))
        }));
        let url = path.canonicalize().unwrap_or(path.to_path_buf());
        rt.eval_module(&url.to_string_lossy(), src)
            .map(|_| Value::Undefined)
    } else {
        let code = if strict {
            format!("\"use strict\";\n{src}")
        } else {
            src.to_string()
        };
        rt.eval_script(&code, &path.to_string_lossy())
    };
    rt.run_microtasks();
    match (&meta.negative, r) {
        (Some((_, ty)), Err(e)) => {
            if &e.name == ty {
                Ok(())
            } else {
                Err(format!("esperava {ty}, veio {}: {}", e.name, e.message))
            }
        }
        (Some((phase, ty)), Ok(_)) => Err(format!("esperava {ty} ({phase}), nada lançado")),
        (None, Err(e)) => Err(format!("{}: {}", e.name, e.message)),
        (None, Ok(_)) => {
            if is_async {
                let out = PRINTED.with(|p| p.borrow().clone());
                if out.iter().any(|l| l == "Test262:AsyncTestComplete") {
                    Ok(())
                } else if let Some(f) = out
                    .iter()
                    .find(|l| l.starts_with("Test262:AsyncTestFailure"))
                {
                    Err(f.clone())
                } else {
                    Err("async: $DONE não foi chamado".into())
                }
            } else {
                Ok(())
            }
        }
    }
}

fn main() {
    let child = std::thread::Builder::new()
        .stack_size(512 << 20)
        .spawn(real_main)
        .expect("thread");
    let _ = child.join();
}

fn real_main() {
    let root = PathBuf::from(std::env::args().nth(1).expect("uso: t262 <raiz>"));
    let mut cache = HashMap::new();
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(rel) = line else { break };
        let rel = rel.trim().to_string();
        if rel.is_empty() {
            continue;
        }
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_one(&root, &rel, &mut cache)
        }));
        let msg = match r {
            Ok(Ok(())) => format!("PASS {rel}"),
            Ok(Err(e)) => format!("FAIL {rel} :: {}", e.replace('\n', " ")),
            Err(_) => format!("FAIL {rel} :: PANIC"),
        };
        let _ = writeln!(out, "{msg}");
        let _ = out.flush();
    }
}
