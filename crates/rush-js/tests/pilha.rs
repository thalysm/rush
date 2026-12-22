//! Recursão sem fim é um erro da página, nunca um estouro da pilha do
//! processo; e a que cabe na pilha da thread funciona.

use rush_js::{set_stack_budget, Runtime};

/// Roda `src` numa thread com `mb` de pilha, metade para o JavaScript.
fn run(mb: usize, src: &'static str) -> String {
    std::thread::Builder::new()
        .stack_size(mb << 20)
        .spawn(move || {
            set_stack_budget((mb << 20) / 2);
            let mut rt = Runtime::new();
            let v = rt.eval_script(src, "t.js").expect("sem exceção");
            rt.display(v).trim_matches(['\'', '"']).to_string()
        })
        .unwrap()
        .join()
        .unwrap()
}

#[test]
fn runaway_recursion_is_a_range_error() {
    for src in [
        "const g = { get x() { return this.x } }; try { g.x } catch (e) { e.name }",
        "function f() { return f.call(this) } try { f() } catch (e) { e.name }",
        "const a = []; a[0] = { toString() { return String(a[0]) } }; try { String(a) } catch (e) { e.name }",
        "const p = new Proxy({}, { get(t, k, r) { return r[k] } }); try { p.x } catch (e) { e.name }",
    ] {
        assert_eq!(run(8, src), "RangeError", "{src}");
    }
}

#[test]
fn deep_but_finite_recursion_works() {
    let src = "let k = 0; const o = { get y() { return ++k < 900 ? this.y : k } }; String(o.y)";
    assert_eq!(run(64, src), "900");
}

#[test]
fn code_nested_too_deep_is_a_syntax_error() {
    for (open, close) in [("(", ")"), ("[", "]"), ("{", "}"), ("!", ""), ("`${", "}`")] {
        let src: &'static str = Box::leak(
            format!(
                "try {{ eval('{open}'.repeat(1e5) + '1' + '{close}'.repeat(1e5)); 'ok' }} catch (e) {{ e.name }}"
            )
            .into_boxed_str(),
        );
        assert_eq!(run(8, src), "SyntaxError", "{open}");
    }
}
