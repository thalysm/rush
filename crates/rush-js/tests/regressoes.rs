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

/// uol: o JS chamado no meio de uma operação do motor (armadilha de Proxy,
/// getter) coleta as chaves e os valores que só o Rust segurava.
#[test]
fn chaves_e_valores_vivos_enquanto_o_js_roda_no_meio() {
    let head = "
        const lixo = () => { let s = ''; for (let i = 0; i < 6; i++) s = [s, i].join('-'); return s; };
        const nomes = n => Array.from({ length: n }, (_, i) => 'chave' + lixo().length + i);
        const guarda = new Proxy({}, {
            ownKeys: () => nomes(4),
            getOwnPropertyDescriptor: (t, k) => (lixo(), { value: k + lixo().length, enumerable: true, configurable: true, writable: true }),
            get: (t, k) => typeof k === 'symbol' ? undefined : (lixo(), String(k) + '!'),
            has: (t, k) => (lixo(), k.endsWith('1')),
            set: (t, k, v) => (lixo(), t[k] = v + lixo().length, true),
            deleteProperty: (t, k) => (lixo(), delete t[k]),
            defineProperty: (t, k, d) => (lixo(), Object.defineProperty(t, k, d), true),
            getPrototypeOf: () => (lixo(), { ['p' + lixo().length]: 1 }),
        });
        const some = {};
        nomes(4).forEach((n, i, l) => Object.defineProperty(some, n, {
            enumerable: true, configurable: true,
            get() { for (const x of l) if (x !== n) delete some[x]; return lixo() + n; },
        }));
        const copia = () => Object.defineProperties({}, Object.getOwnPropertyDescriptors(some));
        ";
    for (src, want) in [
        (
            "Object.keys(guarda).join()",
            "chave120,chave121,chave122,chave123",
        ),
        (
            "Object.values(guarda).join()",
            "chave120!,chave121!,chave122!,chave123!",
        ),
        ("Object.entries(guarda).flat().length", "8"),
        (
            "JSON.stringify(Object.getOwnPropertyDescriptors(guarda)).length > 200",
            "true",
        ),
        (
            "Object.getOwnPropertyNames({ ...guarda }).join()",
            "chave120,chave121,chave122,chave123",
        ),
        (
            "const { chave120, ...r } = guarda; chave120 + Object.keys(r).length",
            "chave120!3",
        ),
        (
            "Object.values(Object.assign({}, guarda)).join('')",
            "chave120!chave121!chave122!chave123!",
        ),
        (
            "const l = []; for (const k in guarda) l.push(k); l.join()",
            "chave120,chave121,chave122,chave123,p12",
        ),
        (
            "JSON.stringify(guarda, null, lixo().slice(0, 1)).length",
            "106",
        ),
        (
            "('k' + lixo() + '1' in guarda) + ',' + ('k' + lixo() in guarda)",
            "true,false",
        ),
        (
            "guarda['n' + lixo().length] = 'v' + lixo().length; delete guarda['n' + lixo().length]",
            "true",
        ),
        (
            "Reflect.ownKeys(guarda).concat(Reflect.getPrototypeOf(guarda).p12).length",
            "5",
        ),
        ("Object.keys({ ...some }).length", "1"),
        ("Object.keys(some).length", "4"),
        ("JSON.stringify(some).includes('chave120')", "true"),
        ("let n = 0; for (const k in some) { some[k]; n++; } n", "1"),
        ("Object.keys(structuredClone(some)).length > 0", "true"),
    ] {
        let code = format!("{head}\nconsole.log((() => {{ {} }})())", {
            // A última expressão é o resultado.
            let at = src.rfind("; ").map_or(0, |i| i + 2);
            let last = src[at..].trim_start_matches("} ");
            let at = src.len() - last.len();
            format!("{}return {last}", &src[..at])
        });
        assert_eq!(run(&code), want, "{src}");
    }
}

/// O embutidor guarda valores em variáveis do Rust durante uma visita.
#[test]
fn valores_do_embutidor_vivos_durante_a_visita() {
    let mut rt = Runtime::new();
    rt.set_gc_stress(true);
    let got = rt.host_scope(|rt| {
        let o = rt.new_object();
        let s = rt.new_string("solto");
        let f = rt
            .eval_script("(() => { let a = []; for (let i = 0; i < 9; i++) a.push('' + i); return a.join('') })", "a.js")
            .unwrap();
        let r = rt.call(f, rush_js::Value::Undefined, &[]).unwrap();
        rt.call(f, rush_js::Value::Undefined, &[]).unwrap();
        rt.set(o, "s", s).unwrap();
        rt.set(o, "r", r).unwrap();
        let (s, r) = (rt.get(o, "s").unwrap(), rt.get(o, "r").unwrap());
        rt.to_rust_string(s).unwrap() + &rt.to_rust_string(r).unwrap()
    });
    assert_eq!(got, "solto012345678");
}

fn check(cases: &[(&str, &str)]) {
    for (src, want) in cases {
        let code = format!("console.log(String((() => {{ {src} }})()))");
        assert_eq!(run(&code), *want, "{src}");
    }
}

#[test]
fn json_com_o_texto_original() {
    check(&[
        // Inteiro maior que o double aguenta, sem perder dígitos.
        ("const big = (k, v, { source }) => typeof v === 'number' ? BigInt(source) : v; return JSON.parse('{\"id\":12345678901234567890}', big).id", "12345678901234567890"),
        ("return JSON.stringify({ id: JSON.rawJSON('12345678901234567890') })", "{\"id\":12345678901234567890}"),
        ("return JSON.isRawJSON(JSON.rawJSON('1')) + ',' + JSON.isRawJSON({ rawJSON: '1' })", "true,false"),
        ("try { JSON.rawJSON('{}') } catch (e) { return e.name }", "SyntaxError"),
        ("try { JSON.rawJSON(' 1') } catch (e) { return e.name }", "SyntaxError"),
        // Só primitivos têm fonte, e ela some se o reviver trocar o valor.
        ("const l = []; JSON.parse('[1.0,{\"a\":\"x\"}]', function (k, v, c) { l.push(k + ':' + c.source); if (k === '0') this[1] = { a: 2 }; return v }); return l.join()", "0:1.0,a:undefined,1:undefined,:undefined"),
        ("return JSON.parse('{\"a\":1,\"a\":22}', (k, v, c) => k ? c.source : v).a", "22"),
        ("return JSON.stringify({ a: 1, b: 2 }, new Proxy(['b'], {}))", "{\"b\":2}"),
        ("return JSON.parse('\"a\\\\u00e9\\\\n\"').length + JSON.parse('\"ação ☃\"')", "3ação ☃"),
        ("return JSON.parse('[0,-0,10,1e3,123456789012345678]').join()", "0,0,10,1000,123456789012345680"),
        ("return ['01', '1.', '\"\\t\"', '[1,]', '{\"a\"}', ''].map(t => { try { return JSON.parse(t) } catch (e) { return e.name[0] } }).join('')", "SSSSSS"),
    ]);
}

#[test]
fn proxy_respeita_o_alvo() {
    check(&[
        ("const p = new Proxy(Object.freeze({ a: 1 }), { ownKeys: () => [] }); try { Object.keys(p) } catch (e) { return e.message }", "'ownKeys' on proxy: trap result did not include 'a'"),
        ("const p = new Proxy({}, { getOwnPropertyDescriptor: () => ({ value: 1, configurable: false }) }); try { Object.getOwnPropertyDescriptor(p, 'a') } catch (e) { return e.name }", "TypeError"),
        ("const p = new Proxy({}, { isExtensible: () => false }); try { Object.isExtensible(p) } catch (e) { return e.name }", "TypeError"),
        ("const t = { a: 1 }; Object.freeze(new Proxy(t, {})); return Object.isFrozen(t)", "true"),
        ("return Object.isFrozen(new Proxy(Object.freeze({ a: 1 }), {}))", "true"),
        ("return Object.getOwnPropertyNames(new Proxy({ a: 1 }, { ownKeys: () => ['a', 'b'] })).join()", "a,b"),
        // O valor vai para quem recebe, não para onde a propriedade foi achada.
        ("const t = { a: 1 }, r = {}; Reflect.set(t, 'a', 2, r); return t.a + ',' + r.a", "1,2"),
        ("class A {} A.prototype.x = 1; class B extends A { m() { super.x = 5 } } const b = new B(); b.m(); return b.x + ',' + A.prototype.x", "5,1"),
        ("const p = new Proxy([], { set: (t, k, v, r) => Reflect.set(t, k, v, r) }); p.push(7); p[0]++; return p.length + ':' + p[0]", "1:8"),
    ]);
}

#[test]
fn iteradores_infinitos_param_no_primeiro_erro() {
    let head = "let fim = 0; const it = v => ({ [Symbol.iterator]: () => ({ next: () => ({ value: v, done: false }), return: () => (fim++, {}) }) });";
    for src in [
        "new Map(it(1))",
        "new WeakMap(it(1))",
        "new WeakSet(it(1))",
        "Object.fromEntries(it(1))",
        "Object.groupBy(it(1), () => { throw new TypeError() })",
    ] {
        let code = format!("{head} try {{ {src} }} catch (e) {{ console.log(e.name + fim) }}");
        assert_eq!(run(&code), "TypeError1", "{src}");
    }
    check(&[
        ("const g = Object.groupBy(new Set([1, 2, 3].map(n => 'n' + n)), v => v === 'n2' ? 'par' : 'impar'); return JSON.stringify(g)", "{\"impar\":[\"n1\",\"n3\"],\"par\":[\"n2\"]}"),
        // O array cresce enquanto é lido.
        ("const a = [1]; class S extends Set { add(v) { if (v < 4) a.push(v + 1); return super.add(v) } } return new S(a).size", "4"),
    ]);
}

#[test]
fn nomes_com_letras_especiais() {
    check(&[
        ("class C { #℘ = 1; #\\u{6F}k = 2; get v() { return this.#℘ + this.#ok } } return new C().v", "3"),
        ("var ℮ = 1, ação = 2, 变量 = 3, \\u{2118}x = 4; return ℮ + ação + 变量 + ℘x", "10"),
    ]);
}

#[test]
fn meia_precisao() {
    check(&[
        ("return new Float16Array([1.1, 65504, 65520, 2 ** -24, 2 ** -26, -0.5, NaN]).join()", "1.099609375,65504,Infinity,5.960464477539063e-8,0,-0.5,NaN"),
        ("const d = new DataView(new ArrayBuffer(4)); d.setFloat16(0, 1.5); d.setFloat16(2, -2, true); return [d.getUint16(0), d.getUint16(2), d.getFloat16(0), d.getFloat16(2, true)].join()", "15872,192,1.5,-2"),
        ("const d = new DataView(new ArrayBuffer(2)); let n = 0; for (let i = 0; i < 0x7c00; i += 7) { d.setUint16(0, i); const v = d.getFloat16(0); d.setFloat16(0, v); if (d.getUint16(0) !== i) n++ } return n", "0"),
    ]);
}

/// Inteiros guardados como double têm os bits baixos zerados: sem misturar,
/// todos caem no mesmo lugar da tabela e o `Map` vira uma lista.
#[test]
fn map_com_chaves_numericas_nao_degrada() {
    let t = std::time::Instant::now();
    let src = "const m = new Map(); for (let i = 0; i < 60000; i++) m.set(i, i); let n = 0; for (let i = 0; i < 60000; i++) n += m.get(i); console.log(n)";
    assert_eq!(run_with(src, false), "1799970000");
    let s = t.elapsed().as_secs_f64();
    assert!(s < 1.0, "{s} s");
}

/// O laço curto (`vm/fast.rs`) resolve o caso comum e devolve o resto ao
/// completo: cada caso cruza essa fronteira depois de o cache aquecer.
#[test]
fn laco_curto_devolve_o_que_nao_e_comum() {
    check(&[
        // Chamadas: argumentos a menos e a mais, `this`, retorno em construtor.
        ("function f(a, b) { return [a, b, arguments.length].join() } let r; for (let i = 0; i < 50; i++) r = f(i) + '|' + f(i, 1, 2); return r", "49,,1|49,1,3"),
        ("const o = { v: 2, m() { return this.v } }, m = o.m; let n = 0; for (let i = 0; i < 50; i++) n += o.m(); try { m() } catch (e) { return n + (e instanceof TypeError ? '' : ' ok') }", "undefined"),
        ("function P(x) { this.x = x; if (x > 40) return { x: -1 } } let n = 0; for (let i = 0; i < 50; i++) n += new P(i).x; return n", "811"),
        ("function* g() { for (let i = 0; i < 3; i++) yield i } let s = ''; for (let k = 0; k < 20; k++) s = [...g()].join(); return s", "0,1,2"),
        ("let n = 0; const f = d => d ? 1 + f(d - 1) : 0; for (let i = 0; i < 20; i++) n += f(30); return n", "600"),
        // Exceção que atravessa quadros simples.
        ("const t = i => { if (i === 30) throw i; return i }, u = i => t(i) + 1; let n = 0; for (let i = 0; i < 50; i++) try { n += u(i) } catch (e) { n += 1000 * e } finally { n++ } return n", "31294"),
        // Literais com o cache de forma, e a forma que muda no meio.
        ("const f = i => i === 30 ? { b: i, a: 0 } : { a: i, b: 1 }; const s = []; for (let i = 28; i < 32; i++) s.push(JSON.stringify(f(i))); return s.join('')", "{\"a\":28,\"b\":1}{\"a\":29,\"b\":1}{\"b\":30,\"a\":0}{\"a\":31,\"b\":1}"),
        ("let r; for (let i = 0; i < 40; i++) r = { a: 1, __proto__: { z: i }, a: 2, get g() { return 3 } }; return [r.a, r.z, r.g, Object.keys(r)].join()", "2,39,3,a,g"),
        // Índices: buraco, fora do fim, negativo, texto e par substituto.
        ("const a = [1, , 3]; Array.prototype[1] = 'p'; let s; for (let i = 0; i < 40; i++) s = [a[0], a[1], a[3], a[-1], a['2']].join(); delete Array.prototype[1]; return s", "1,p,,,3"),
        ("const t = 'aç😀'; let s; for (let i = 0; i < 40; i++) s = [t[0], t[1], t[2] + t[3], t[4], t['length'], t.charCodeAt(9)].join(); return s", "a,ç,😀,,4,NaN"),
        // `for…in` com protótipo que ganha propriedade enumerável no meio.
        ("const k = o => { let s = ''; for (const n in o) s += n; return s }; let a; for (let i = 0; i < 40; i++) a = k({ x: 1, y: 2 }); Object.prototype.w = 1; const b = k({ x: 1 }); delete Object.prototype.w; return a + ' ' + b + ' ' + k(Object.create({ q: 1 }))", "xy xw q"),
        // Nativas trocadas e argumentos que não são números.
        ("let n = 0; for (let i = 0; i < 40; i++) n = Math.max(i, 3, { valueOf: () => 70 }); const m = Math.max; Math.max = () => 'x'; const x = Math.max(1, 2); Math.max = m; return [n, x, Math.max(), Math.max(1, NaN), Object.is(Math.max(-0, 0), 0), Object.is(Math.min(0, -0), -0), Math.round(-0.4) === 0, Math.round(2.5), Math.imul(-5, 0xffffffff)].join()", "70,x,-Infinity,NaN,true,true,true,3,5"),
        ("let r; for (let i = 0; i < 40; i++) r = [2147483647 + 1, -2147483648 - 1, 65536 * 65536, 1 << 31, 1 >>> 0, -1 >>> 0, 5 % 0, -4 % 2, 1e10 | 0].map(v => Object.is(v, -0) ? '-0' : v).join(); return r", "2147483648,-2147483649,4294967296,-2147483648,1,4294967295,NaN,-0,1410065408"),
    ]);
}

/// Cópias entre arrays tipados vão em bloco quando os bytes são os mesmos, e
/// convertem quando não são.
#[test]
fn arrays_tipados_copiam_em_bloco() {
    check(&[
        ("const a = new Uint8Array(200000).map((_, i) => i % 251), b = new Uint8Array(a), c = new Uint8Array(200010); c.set(a, 7); const s = a.slice(5, -5); return [b.every((v, i) => v === i % 251), c[6], c[7 + 199999], s.length, s[0], s[199989], b.buffer !== a.buffer].join()", "true,0,203,199990,5,198,true"),
        // Faixas que se cruzam no mesmo buffer.
        ("const a = Uint8Array.of(1, 2, 3, 4, 5), b = Uint8Array.of(1, 2, 3, 4, 5); a.set(a.subarray(0, 4), 1); b.set(b.subarray(1), 0); return a + ' ' + b", "1,1,2,3,4 2,3,4,5,5"),
        // Sinal, corte e tipos de tamanhos diferentes.
        ("const n = Int8Array.of(-1, 127, -128); return [new Uint8Array(n), new Uint8ClampedArray(n), new Int16Array(n), new Uint16Array(Int16Array.of(-2)), new Float32Array(Int32Array.of(-3)), new Int32Array(Float32Array.of(2.9, NaN))].join(' ')", "255,127,128 0,127,0 -1,127,-128 65534 -3 2,0"),
        ("return new BigInt64Array(BigUint64Array.of(2n ** 64n - 1n)) + ' ' + Float64Array.of(1.5, -0).slice(1).at(0)", "-1 0"),
        ("const a = new Uint16Array(70000).fill(0x1234, 1, -1), b = new Float64Array(5).fill(2.5, 1, 3); return [a[0], a[1], a[69998], a[69999], b, new Uint8Array(3).fill(-1), new Uint8Array(0).fill(9).length].join(' ')", "0 4660 4660 0 0,2.5,2.5,0,0 255,255,255 0"),
        // `species` que devolve menos, e uma visão deslocada.
        ("class T extends Uint8Array { static get [Symbol.species]() { return function (n) { return new Uint8Array(n + 2) } } } return [new T([1, 2, 3]).slice(1), new Uint8Array(Uint8Array.of(9, 8, 7, 6).buffer, 1, 2).slice()].join(' ')", "2,3,0,0 8,7"),
    ]);
}

/// `Array.from`/`Array.of` seguem o construtor de quem chama e fecham o
/// iterador quando a função falha: é o que as bibliotecas de compatibilidade
/// conferem antes de trocar as nativas por versões lentas.
#[test]
fn as_nativas_passam_no_teste_das_bibliotecas() {
    check(&[
        ("let fim = 0; const it = { next: () => ({ value: 1, done: false }), return() { fim++; return {} }, [Symbol.iterator]() { return this } }; try { Array.from(it, () => { throw 2 }) } catch (e) { return e + ' ' + fim }", "2 1"),
        ("function F(n) { this.n = n } const a = Array.of.call(F, 7, 8), b = Array.from.call(F, [5]), c = Array.from.call(F, { length: 1, 0: 'x' }); return [a instanceof F, a.n, a.length, a[1], b instanceof F, b.n, b[0], c.n, c[0]].join()", "true,2,2,8,true,,5,1,x"),
        ("class A extends Array {} return [A.from('ab', (x, i) => x + i) instanceof A, A.of(3).length, A.from('ab', (x, i) => x + i).join(), Array.from({ length: 3 }, (_, i) => i * 2).join()].join('|')", "true|1|a0,b1|0,2,4"),
        // Item a item: a função roda antes de o próximo ser pedido.
        ("const s = []; function* g() { s.push('g1'); yield 1; s.push('g2'); yield 2 } Array.from(g(), x => s.push('f' + x)); return s.join()", "g1,f1,g2,f2"),
        ("const r = []; for (const m of ['push', 'unshift', 'pop', 'shift']) try { Object.defineProperty([], 'length', { writable: false })[m](); r.push('não') } catch (e) { r.push(e.name) } return r.join()", "TypeError,TypeError,TypeError,TypeError"),
        ("const a = Object.defineProperty([1], 'length', { writable: false }); return [Reflect.defineProperty(a, 'length', { value: 1 }), Reflect.defineProperty(a, 'length', { value: 0 }), Reflect.defineProperty(a, 'length', { writable: true }), Reflect.set(a, 'length', 1), a.length].join()", "true,false,false,false,1"),
        ("return [''.trimLeft === ''.trimStart, ''.trimRight.name, ' a '.trimLeft() + '|'].join()", "true,trimEnd,a |"),
        ("try { Reflect.construct(function () {}) } catch (e) { return e.name }", "TypeError"),
        // Busca de texto em cada par de codificações, com começos falsos.
        ("return ['aaab'.indexOf('ab'), 'aab'.indexOf('ab', 2), 'ab'.indexOf('ab', 9), 'x😀aab'.indexOf('ab'), 'x😀😀!'.indexOf('😀!'), 'çé'.indexOf('é'), 'abc'.indexOf('😀'), 'abc'.indexOf('', 7), 'aa'.indexOf('aaa')].join()", "2,-1,-1,4,3,1,-1,3,-1"),
        ("return ['a,b,,c'.split(',').join('|'), 'a, b,c'.split(', ').join('|'), '😀,é'.split(',').join('|'), 'a'.split('ab').length, 'a,b'.split(',', 1).join('|'), ','.split(',').length, ''.split(',').length, 'a1b'.split(1).join('|')].join(' ')", "a|b||c a|b,c 😀|é 1 a 2 1 a|b"),
    ]);
}
