//! Subconjunto no estilo do test262, escrito à mão (sem rede para baixar o
//! test262 oficial): `tests/test262/<área>.js`, com casos separados por
//! linhas `//- nome`. Cada caso roda num `Runtime` novo, depois do
//! `harness.js` (assert, assert.sameValue, assert.throws, $DONE...). Casos
//! que usam `$DONE`/`asyncTest` são assíncronos: passam se `$DONE()` for
//! chamado sem erro depois de esvaziar as microtarefas.
//!
//! `cargo test -p rush-js --test test262 -- --nocapture` mostra a taxa de
//! aprovação por área. `RUSH_T262_STRESS=1` liga o estresse do GC.

use std::fs;
use std::path::Path;

use rush_js::{Runtime, Value};

/// Falhas conhecidas (`área/caso`): lacunas documentadas do motor.
const KNOWN_FAILURES: &[&str] = &[];

struct Case {
    area: String,
    name: String,
    src: String,
}

fn load_cases(dir: &Path) -> Vec<Case> {
    let mut files: Vec<_> = fs::read_dir(dir)
        .expect("tests/test262")
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "js"))
        .filter(|p| p.file_stem().is_some_and(|s| s != "harness"))
        .collect();
    files.sort();
    let mut out = Vec::new();
    for f in files {
        let area = f.file_stem().unwrap().to_string_lossy().into_owned();
        let text = fs::read_to_string(&f).unwrap();
        let mut cur: Option<Case> = None;
        for line in text.lines() {
            if let Some(name) = line.strip_prefix("//- ") {
                out.extend(cur.take());
                cur = Some(Case {
                    area: area.clone(),
                    name: name.trim().to_string(),
                    src: String::new(),
                });
            } else if let Some(c) = cur.as_mut() {
                c.src.push_str(line);
                c.src.push('\n');
            }
        }
        out.extend(cur);
    }
    out
}

/// `$262.createRealm()` (do host do test262): `[global, evalScript]`.
fn create_realm(rt: &mut Runtime, _: Value, _: &[Value]) -> Result<Value, Value> {
    let Some((id, g)) = rt.create_realm() else {
        return Err(rt.range_error("realms demais"));
    };
    let eval = rt.new_function_with_data("evalScript", eval_in_realm, 1, Value::Number(id as f64));
    Ok(rt.new_array(&[Value::Object(g), eval]))
}

fn eval_in_realm(rt: &mut Runtime, _: Value, args: &[Value]) -> Result<Value, Value> {
    let id = match rt.callee_data() {
        Value::Number(n) => n as rush_js::RealmId,
        _ => return Err(rt.type_error("evalScript sem realm")),
    };
    let src = match args.first() {
        Some(v) => rt.to_rust_string(*v).map_err(|e| e.value)?,
        None => String::new(),
    };
    rt.with_realm(id, |rt| rt.eval_script(&src, "evalScript"))
        .map_err(|e| e.value)
}

fn run_case(harness: &str, c: &Case, stress: bool) -> Result<(), String> {
    let mut rt = Runtime::new();
    rt.set_gc_stress(stress);
    rt.set_timezone_offset(0);
    rt.set_console(|_, _| {});
    let g = rt.global();
    let f = rt.new_function("__createRealm", create_realm, 0);
    rt.set(g, "__createRealm", f).map_err(|e| e.message)?;
    rt.eval_script(harness, "harness.js")
        .map_err(|e| format!("harness: {}: {}", e.name, e.message))?;
    let r = rt.eval_script(&c.src, &format!("{}/{}", c.area, c.name));
    rt.run_microtasks();
    if let Err(e) = r {
        return Err(format!("{}: {}", e.name, e.message));
    }
    if c.src.contains("$DONE") || c.src.contains("asyncTest") {
        let g = rt.global();
        let d = rt.get(g, "__done").map_err(|e| e.message)?;
        return match d {
            Value::Undefined => Err("$DONE não foi chamado".into()),
            _ => {
                let s = rt.display(d);
                if s == "ok" {
                    Ok(())
                } else {
                    Err(s)
                }
            }
        };
    }
    Ok(())
}

#[test]
fn test262_subconjunto() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/test262");
    let harness = fs::read_to_string(dir.join("harness.js")).unwrap();
    let cases = load_cases(&dir);
    assert!(cases.len() > 100, "poucos casos: {}", cases.len());
    let stress = std::env::var("RUSH_T262_STRESS").is_ok();

    let mut areas: Vec<(String, usize, usize)> = Vec::new();
    let mut unexpected = Vec::new();
    for c in &cases {
        let r = run_case(&harness, c, stress);
        let id = format!("{}/{}", c.area, c.name);
        if areas.last().map_or(true, |a| a.0 != c.area) {
            areas.push((c.area.clone(), 0, 0));
        }
        let a = areas.last_mut().unwrap();
        a.2 += 1;
        match r {
            Ok(()) => a.1 += 1,
            Err(e) => {
                println!("FALHOU {id}: {e}");
                if !KNOWN_FAILURES.contains(&id.as_str()) {
                    unexpected.push(format!("{id}: {e}"));
                }
            }
        }
    }
    let (mut pass, mut total) = (0, 0);
    println!(
        "{:<16} {:>6} {:>6} {:>7}",
        "área", "passou", "total", "taxa"
    );
    for (area, p, t) in &areas {
        pass += p;
        total += t;
        println!(
            "{area:<16} {p:>6} {t:>6} {:>6.1}%",
            100.0 * *p as f64 / *t as f64
        );
    }
    println!(
        "{:<16} {pass:>6} {total:>6} {:>6.1}%",
        "total",
        100.0 * pass as f64 / total as f64
    );
    assert!(
        unexpected.is_empty(),
        "falhas inesperadas:\n{}",
        unexpected.join("\n")
    );
}
