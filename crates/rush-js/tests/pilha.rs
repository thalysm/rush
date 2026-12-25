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

/// Tetos que evitam que a página derrube o processo: sempre uma exceção.
#[test]
fn values_out_of_reach_are_exceptions() {
    for (src, want) in [
        ("let x = []; for (let i = 0; i < 1e6; i++) x = [x]; x.flat(Infinity)", "RangeError"),
        ("let x = []; for (let i = 0; i < 1e6; i++) x = [x]; class A extends Array {} A.from(x).flat(1/0)", "RangeError"),
        ("[[1, [2, [3]]]].flat(Infinity).join()", "1,2,3"),
        ("let s = 'x'; for (;;) s += s", "RangeError"),
        ("let s = 'x'.repeat(2 ** 28); ''.concat(s, s, s)", "RangeError"),
        ("let s = 'x'.repeat(2 ** 20); Array(1000).fill(s).join('')", "RangeError"),
        ("let s = 'x'.repeat(2 ** 20); s.replaceAll('x', s)", "RangeError"),
        ("let s = 'x'.repeat(2 ** 20); s.replace(/x/g, s)", "RangeError"),
        ("let s = 'x'.repeat(2 ** 20); s.replace(s, '$&'.repeat(1000))", "RangeError"),
        ("'x'.repeat(2 ** 30)", "RangeError"),
        ("''.repeat(2 ** 50) + 'ok'", "ok"),
        ("new RegExp('('.repeat(1e5) + ')'.repeat(1e5))", "SyntaxError"),
        ("new RegExp('[a'.repeat(1e5) + ']'.repeat(1e5), 'v')", "SyntaxError"),
        ("new RegExp('('.repeat(500) + 'a' + ')'.repeat(500)).exec('a').length", "501"),
    ] {
        let src: &'static str =
            Box::leak(format!("try {{ eval({src:?}) }} catch (e) {{ e.name }}").into_boxed_str());
        assert_eq!(run(16, src), want, "{src}");
    }
}
