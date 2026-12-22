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

/// mdn: `#aoMudar = this.#mudou.bind(this)` antes do método no corpo.
#[test]
fn metodos_privados_antes_dos_campos() {
    let src = r#"
class V {
  #f = this.#m.bind(this);
  g = this.#v + 1;
  constructor(n) { this.n = n; }
  #m() { return this.n; }
  get #v() { return 41; }
  ler() { return this.#f(); }
}
const v = new V(7);
console.log(v.ler(), v.g);
"#;
    assert_eq!(run(src), "7 42");
}

/// wikipedia (Wikiminiatlas): `RegExp.$1` depois de `exec`.
#[test]
fn estaticas_herdadas_do_regexp() {
    let src = r#"
/(\d+)-(\w)?(x)?/.exec("ab 12-c!");
console.log(RegExp.$1, RegExp.$2, JSON.stringify(RegExp.$3), RegExp.$9 === "", RegExp.lastMatch, RegExp["$`"] + "|" + RegExp["$'"]);
console.log(JSON.stringify(RegExp.lastParen), RegExp.input);
/nada/.test("zz");
console.log(RegExp.$1);
"a1b2".replace(/([a-z])(\d)/g, "");
console.log(RegExp.$1 + RegExp.$2);
RegExp.input = 5; console.log(RegExp.$_ === "5"); /b/.test("abc"); console.log(RegExp.$_);
class R extends RegExp {}
try { R.$1 } catch (e) { console.log(e.name) }
console.log(RegExp.escape("a.b-c\n é/"), new RegExp("^" + RegExp.escape("1+1=(2)") + "$").test("1+1=(2)"));
"#;
    assert_eq!(
        run(src),
        "12 c \"\" true 12-c ab |!\n\"\" ab 12-c!\n12\nb2\ntrue\nabc\nTypeError\n\\x61\\.b\\x2dc\\n\\x20é\\/ true"
    );
}

/// Avalia com os embutidos escritos em JavaScript instalados.
fn extras(src: &str) -> String {
    let mut rt = rush_js::Runtime::new();
    rt.install_extras()
        .unwrap_or_else(|e| panic!("embutidos: {e}\n{}", e.stack));
    let v = rt
        .eval_script(src, "t.js")
        .unwrap_or_else(|e| panic!("`{src}`: {e}"));
    rt.display(v)
}

#[test]
fn auxiliares_de_iterador() {
    for (src, want) in [
        ("[1,2,3,4].values().filter(x => x % 2).map(x => x * 10).toArray().join()", "10,30"),
        ("Iterator.from({ next() { return { done: this.n > 3, value: this.n++ }; }, n: 1 }).drop(1).take(2).toArray().join()", "2,3"),
        ("[1,2].values().flatMap(x => [x, x]).reduce((a, b) => a + b)", "6"),
        ("let c = 0; const it = { next: () => ({ done: false, value: 1 }), return() { c++; return {}; }, __proto__: Iterator.prototype }; it.map(x => x).return(); it.some(x => true); c", "2"),
        ("String([].values().map(x => x))", "[object Iterator Helper]"),
        ("try { new Iterator() } catch (e) { e.name }", "TypeError"),
        ("[...Iterator.concat([1], new Set([2, 3]))].join()", "1,2,3"),
        ("String(Iterator.prototype.map)", "function map() { [native code] }"),
    ] {
        assert_eq!(extras(src), want, "{src}");
    }
}

#[test]
fn intl_locale_e_nomes() {
    // O Spotify parava em `Intl.Locale is not a constructor`.
    for (src, want) in [
        ("const l = new Intl.Locale('pt-br'); [l, l.language, l.region, l.script, l.baseName].join()", "pt-BR,pt,BR,,pt-BR"),
        ("String(new Intl.Locale('en', { region: 'gb', hourCycle: 'h12', numeric: true }))", "en-GB-u-hc-h12-kn"),
        ("String(new Intl.Locale('zh-TW').maximize()) + ' ' + new Intl.Locale('en-Latn-US').minimize()", "zh-Hant-TW en"),
        ("new Intl.Locale('ar').getTextInfo().direction + new Intl.Locale('pt').getTextInfo().direction", "rtlltr"),
        ("new Intl.Locale('pt-BR').getWeekInfo().firstDay", "7"),
        ("try { new Intl.Locale('x_y') } catch (e) { e.name }", "RangeError"),
        ("new Intl.NumberFormat(new Intl.Locale('pt-BR')).format(1234.5)", "1.234,5"),
        ("new Intl.DisplayNames('pt', { type: 'region' }).of('US')", "Estados Unidos"),
        ("new Intl.DisplayNames(['en'], { type: 'language' }).of('pt-BR')", "Portuguese (Brazil)"),
        ("new Intl.DisplayNames('pt-BR', { type: 'currency' }).of('BRL')", "Real brasileiro"),
        ("Intl.supportedValuesOf('currency').includes('BRL')", "true"),
    ] {
        assert_eq!(extras(src), want, "{src}");
    }
}

#[test]
fn outros_embutidos_em_javascript() {
    for (src, want) in [
        ("const s = new DisposableStack(), o = []; s.defer(() => o.push(1)); s.adopt(2, v => o.push(v)); s.dispose(); o.join() + s.disposed", "2,1true"),
        ("Math.sumPrecise([1e20, 0.1, -1e20])", "0.1"),
        ("Math.f16round(1.1)", "1.099609375"),
        ("try { new WeakMap().getOrInsertComputed(Symbol.for('x'), () => { throw 1 }) } catch (e) { e.name }", "TypeError"),
        ("Object.getOwnPropertyDescriptor(RegExp, '$&').get + '' + Object.getOwnPropertyDescriptor(RegExp, 'input').get", "function () { [native code] }function get input() { [native code] }"),
        ("try { [].slice.call(new Proxy([], { get: (t, k) => k === 'length' ? 2 ** 32 : t[k] })) } catch (e) { e.name }", "RangeError"),
        ("new Uint8Array([104, 105, 33, 255]).toBase64() + Uint8Array.fromBase64('aGk=').join()", "aGkh/w==104,105"),
        ("Uint8Array.fromHex('ff00').toHex()", "ff00"),
        ("const m = new Map([['a', 1]]); m.getOrInsert('a', 2) + m.getOrInsertComputed('b', k => k + '!')", "1b!"),
        ("Atomics.add(new Int32Array([5]), 0, 2)", "5"),
        ("Error.isError(new TypeError()) + ',' + Error.isError({ __proto__: Error.prototype })", "true,false"),
    ] {
        assert_eq!(extras(src), want, "{src}");
    }
}
