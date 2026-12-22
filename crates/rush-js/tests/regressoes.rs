//! Regressões achadas em sites reais (varredura de compatibilidade). Cada
//! teste roda normalmente e com o GC em modo de estresse.

use std::cell::RefCell;
use std::rc::Rc;

use rush_js::Runtime;

fn run_with(src: &str, stress: bool) -> String {
    let out = Rc::new(RefCell::new(Vec::<String>::new()));
    let mut rt = Runtime::new();
    rt.set_gc_stress(stress);
    let o = out.clone();
    rt.set_console(move |_, msg| o.borrow_mut().push(msg.to_string()));
    if let Err(e) = rt.eval_script(src, "test.js") {
        out.borrow_mut()
            .push(format!("Uncaught {}: {}", e.name, e.message));
    }
    rt.run_microtasks();
    let v = out.borrow().join("\n");
    v
}

fn run(src: &str) -> String {
    let normal = run_with(src, false);
    assert_eq!(normal, run_with(src, true), "muda sob estresse do GC");
    normal
}

/// twitch, maps, gitlab: `super(x => ... this ...)` e `() => super()`.
#[test]
fn this_vivo_em_construtor_derivado() {
    let src = r#"
class A { constructor(f) { this.f = f; } }
const p = (...a) => console.log(...a);
class B extends A { constructor() { super(() => this.x); this.x = 5; } }
p(new B().f());
class C extends A { y = 1; constructor() { const s = (...a) => super(...a); s(3); p(this.y, this.f); } }
new C();
class D extends A { constructor() { const s = () => super(4); return void s(); } }
p(new D().f, new D() instanceof D);
class E extends A { constructor() { eval("super(7)"); p(this.f); } }
new E();
class F extends A { constructor() { const g = () => eval("this"); try { g() } catch (e) { p(e.name) } super(1); p(g() === this); } }
new F();
class G extends A { constructor() { super(1); try { (() => super(2))() } catch (e) { p(e.message) } } }
new G();
class H extends A { constructor() { } }
try { new H() } catch (e) { p(e.name) }
class I extends A { constructor() { const o = { m() { return (() => this === o)() } }; super(o.m()); (() => () => p(this.f))()(); } }
new I();
class J extends A { constructor() { super(async () => { await 0; return this === self; }); var self = this; } }
new J().f().then(v => p('async', v));
class L extends A { constructor(a = () => this) { super(a); } }
const l = new L(); p(l.f() === l);
class M extends A { constructor() { super(1); class N extends A { constructor() { super(() => this) } }
  const n = new N(); p(n.f() === n, (() => this)() === this) } }
new M();
class O extends A { constructor() { try { return } finally { (() => super(9))() } } }
p(new O().f);
class P extends A { #p = 3; q = () => this.#p; constructor() { (() => { super(2) })(); p((() => this.q())()) } }
new P();
p(Reflect.construct(B, [], Array) instanceof Array);
"#;
    let want = "5\n1 3\n4 true\n7\nReferenceError\ntrue\n\
Super constructor may only be called once\nReferenceError\ntrue\ntrue\ntrue true\n9\n3\ntrue\nasync true";
    assert_eq!(run(src), want);
}

/// spotify: `let of = {...}` num bundle minificado.
#[test]
fn let_com_nome_of() {
    let src = r#"
function f() { let of = 1, x = of + 1; return x }
console.log(f());
for (let of of [7]) console.log(of);
for (let of = 0; of < 1; of++) console.log("volta", of);
try { eval("for (let of [1]) ;"); } catch (e) { console.log(e.name) }
"#;
    assert_eq!(run(src), "2\n7\nvolta 0\nSyntaxError");
}

/// github: `\p{Script=Syriac}`; e o resto das propriedades da especificação.
#[test]
fn propriedades_unicode_do_regexp() {
    let src = r#"
console.log(/[\p{Script=Arabic}\p{Script=Syriac}\p{Script=Thaana}\p{Script=Mandaic}]/u.test("\u0710"));
console.log(/^\p{XID_Start}\p{XIDC}+$/u.test("a1é"), /^\p{scx=Deva}$/u.test("\u1CD0"), /\p{sc=Deva}/u.test("\u1CD0"));
console.log(/\P{Lu}/iu.test("A"), /[^\p{Lu}]/iu.test("a"), /\p{Lu}/iu.test("a"));
for (const p of ["Script=Foo", "emoji", "RGI_Emoji", "gc=Latin", "Script"]) {
  try { new RegExp(`\\p{${p}}`, "u"); console.log("passou", p) } catch (e) { console.log(e.name) }
}
"#;
    assert_eq!(
        run(src),
        "true\ntrue true false\ntrue false true\nSyntaxError\nSyntaxError\nSyntaxError\nSyntaxError\nSyntaxError"
    );
}

/// Strings em classes do modo `v`.
#[test]
fn regexp_v_com_strings() {
    let src = r#"
const m = (r, s) => JSON.stringify(s.match(r));
console.log(m(/^[\q{abc|a|xy}z]/v, "abcd"), m(/^[\q{abc|a}]+$/v, "aabca"));
console.log(m(/\p{RGI_Emoji}/v, "x👩‍🚀!"), m(/^\p{Emoji_Keycap_Sequence}$/v, "1\uFE0F\u20E3"));
console.log(m(/[\p{L}--[a-z]]/v, "abC"), m(/[\w&&\d]/v, "a1"), m(/[\q{ab|c}--\q{ab}]/v, "abc"));
console.log(m(/(?<=[\q{abc|bc}])d/v, "abcd"), m(/^[\q{KM}]$/vi, "km"));
for (const s of ["[^\\q{ab}]", "\\P{RGI_Emoji}", "[a--b&&c]", "[(]", "[a-z&&b]"]) {
  try { new RegExp(s, "v"); console.log("passou", s) } catch (e) { console.log(e.name) }
}
"#;
    assert_eq!(
        run(src),
        "[\"abc\"] [\"aabca\"]\n[\"👩‍🚀\"] [\"1\u{FE0F}\u{20E3}\"]\n[\"C\"] [\"1\"] [\"c\"]\n[\"d\"] [\"km\"]\nSyntaxError\nSyntaxError\nSyntaxError\nSyntaxError\nSyntaxError"
    );
}
