//! Testes do marco 3: geradores, async/await, Promise e microtarefas,
//! RegExp, coleções, Proxy/Reflect, Date, BigInt, arrays tipados, Intl,
//! módulos e o resto da biblioteca padrão. Como em `vm.rs`, cada script roda
//! normalmente e de novo com o GC em modo de estresse; as saídas esperadas
//! são as do Node/Chrome.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use rush_js::Runtime;

fn new_rt(stress: bool, out: &Rc<RefCell<Vec<String>>>) -> Runtime {
    let mut rt = Runtime::new();
    rt.set_gc_stress(stress);
    rt.set_timezone_offset(0);
    let o = out.clone();
    rt.set_console(move |_, msg| o.borrow_mut().push(msg.to_string()));
    rt
}

fn run_with(src: &str, stress: bool) -> String {
    let out = Rc::new(RefCell::new(Vec::<String>::new()));
    let mut rt = new_rt(stress, &out);
    if let Err(e) = rt.eval_script(src, "test.js") {
        out.borrow_mut()
            .push(format!("Uncaught {}: {}", e.name, e.message));
    }
    rt.run_microtasks();
    rt.gc();
    let v = out.borrow().join("\n");
    v
}

/// Roda o script (normal e sob estresse do GC) e devolve as linhas do console.
fn run(src: &str) -> String {
    let normal = run_with(src, false);
    let stressed = run_with(src, true);
    assert_eq!(normal, stressed, "resultado muda sob estresse do GC");
    normal
}

fn eval(expr: &str) -> String {
    run(&format!("console.log({expr})"))
}

/// Confere uma lista de pares (expressão, saída esperada).
fn check(cases: &[(&str, &str)]) {
    for (e, want) in cases {
        assert_eq!(eval(e), *want, "expressão: {e}");
    }
}

// ------------------------------------------------------------- geradores

#[test]
fn geradores() {
    assert_eq!(
        run("function* g() { const x = yield 1; yield x * 2; return 3 }
             const it = g();
             console.log(JSON.stringify([it.next(), it.next(5), it.next(), it.next()]))"),
        r#"[{"value":1,"done":false},{"value":10,"done":false},{"value":3,"done":true},{"done":true}]"#
    );
    assert_eq!(
        run("function* a() { yield 1; yield* [2, 3]; yield* b(); }
             function* b() { yield 4 }
             console.log([...a()].join())"),
        "1,2,3,4"
    );
    // return() roda o finally; throw() entra no catch.
    assert_eq!(
        run(
            "function* g() { try { yield 1; yield 2 } finally { console.log('fim') } }
             const it = g(); it.next(); console.log(JSON.stringify(it.return(9)));
             function* h() { try { yield 1 } catch (e) { yield 'pegou ' + e } }
             const j = h(); j.next(); console.log(j.throw('x').value)"
        ),
        "fim\n{\"value\":9,\"done\":true}\npegou x"
    );
    // Desestruturação fecha o iterador.
    assert_eq!(
        run(
            "function* g() { try { yield 1; yield 2 } finally { console.log('fechou') } }
             const [a] = g(); console.log(a)"
        ),
        "fechou\n1"
    );
    assert_eq!(
        eval("Object.prototype.toString.call((function*(){})())"),
        "[object Generator]"
    );
}

// ------------------------------------------------- async e microtarefas

#[test]
fn ordem_de_microtarefas() {
    // Mesma ordem do Node/Chrome.
    assert_eq!(
        run("console.log('s1');
             Promise.resolve().then(() => console.log('p1')).then(() => console.log('p2'));
             queueMicrotask(() => console.log('q'));
             (async () => { console.log('a1'); await null; console.log('a2'); await null; console.log('a3') })();
             console.log('s2')"),
        "s1\na1\ns2\np1\nq\na2\np2\na3"
    );
    // await de uma promise nativa leva 1 tique; um thenable leva 2.
    assert_eq!(
        run("const p = Promise.resolve();
             (async () => { await p; console.log('A') })();
             p.then(() => console.log('B')).then(() => console.log('C'));"),
        "A\nB\nC"
    );
    assert_eq!(
        run("async function f() { return 1 }
             f().then(v => console.log('f', v));
             Promise.resolve(2).then(v => console.log('r', v));"),
        "f 1\nr 2"
    );
}

#[test]
fn promises_combinadores() {
    assert_eq!(
        run("Promise.all([1, Promise.resolve(2), new Promise(r => r(3))]).then(v => console.log(v.join()));
             Promise.allSettled([Promise.reject(1), 2]).then(v => console.log(JSON.stringify(v)));
             Promise.any([Promise.reject(1), Promise.reject(2)]).catch(e => console.log(e.constructor.name, e.errors.join()));
             Promise.race([new Promise(() => {}), Promise.resolve('r')]).then(v => console.log(v));"),
        "1,2,3\n[{\"status\":\"rejected\",\"reason\":1},{\"status\":\"fulfilled\",\"value\":2}]\nAggregateError 1,2\nr"
    );
    assert_eq!(
        run("const { promise, resolve } = Promise.withResolvers();
             promise.then(v => console.log('ok', v)); resolve(7);
             Promise.reject(new Error('x')).finally(() => console.log('fin')).catch(e => console.log(e.message))"),
        "ok 7\nfin\nx"
    );
    // Rejeição sem tratamento vai para o console.
    assert!(run("Promise.reject(new TypeError('sem dono'))").contains("sem dono"));
}

#[test]
fn async_await_e_geradores_async() {
    assert_eq!(
        run(
            "async function f(x) { try { await Promise.reject(x) } catch (e) { return e + 1 } }
             f(1).then(v => console.log(v));"
        ),
        "2"
    );
    assert_eq!(
        run("async function* g() { yield 1; await null; yield 2; }
             (async () => { const r = []; for await (const x of g()) r.push(x);
               for await (const y of [Promise.resolve(3), 4]) r.push(y);
               console.log(r.join()) })()"),
        "1,2,3,4"
    );
    assert_eq!(
        run(
            "class A { async m() { return this.v } constructor() { this.v = 5 } }
             new A().m().then(v => console.log(v));
             const o = { async *[Symbol.asyncIterator]() { yield 'x' } };
             (async () => { for await (const v of o) console.log(v) })()"
        ),
        "5\nx"
    );
    assert_eq!(
        run("Array.fromAsync([Promise.resolve(1), 2], x => x * 10).then(a => console.log(a.join()))"),
        "10,20"
    );
}

// ------------------------------------------------------------------ RegExp

#[test]
fn regexp_basico() {
    check(&[
        ("/a(b+)c/.exec('xabbbc')[1]", "bbb"),
        ("/^\\d{3}-\\d{4}$/.test('555-1234')", "true"),
        ("'aBc'.replace(/b/i, '[$&]')", "a[B]c"),
        ("'a1b22c333'.match(/\\d+/g).join()", "1,22,333"),
        (
            "'2024-01-15'.replace(/(\\d+)-(\\d+)-(\\d+)/, '$3/$2/$1')",
            "15/01/2024",
        ),
        ("'x'.replace(/(?<n>x)/, '[$<n>]')", "[x]"),
        ("/(?<ano>\\d{4})/.exec('em 2024').groups.ano", "2024"),
        ("'a,b;c'.split(/[,;]/).join('|')", "a|b|c"),
        ("'abc'.split(/(b)/).join('|')", "a|b|c"),
        ("'aaa'.lastIndexOf('a')", "2"),
        ("/(?<=\\$)\\d+/.exec('custa $42')[0]", "42"),
        ("/(?<!\\$)\\b\\d+/.exec('$4 e 7')[0]", "7"),
        ("/\\p{L}+/u.exec('123 ação')[0]", "ação"),
        // A página de repositório do GitHub parava aqui.
        ("/[\\p{Script=Arabic}\\p{Script=Syriac}\\p{Script=Thaana}\\p{Script=Mandaic}]/u.test('ܐ')", "true"),
        ("/^\\p{sc=Grek}\\P{scx=Latn}\\p{Ideographic}$/u.test('αж漢')", "true"),
        ("/\\p{Default_Ignorable_Code_Point}|\\p{Case_Ignorable}/u.test('a')", "false"),
        ("/[\\u{1F600}-\\u{1F64F}]/u.test('😀')", "true"),
        ("/^.$/u.test('😀')", "true"),
        ("/^.$/.test('😀')", "false"),
        ("/a.c/s.test('a\\nc')", "true"),
        ("/^b/m.test('a\\nb')", "true"),
        ("String(/a/gimsuy.flags)", "gimsuy"),
        ("/(a)|(b)/.exec('b')[1]", "undefined"),
        ("/(a*)*b/.test('aaaaaaaaaaac')", "false"),
        (
            "[...'a1b2'.matchAll(/[a-z](\\d)/g)].map(m => m[1] + '@' + m.index).join()",
            "1@0,2@2",
        ),
        ("'aaa'.replaceAll('a', 'b')", "bbb"),
        ("'a.b.c'.replaceAll(/\\./g, (m, i) => i)", "a1b3c"),
        ("'Hello'.search(/l/)", "2"),
        ("/\\bfoo\\b/.test('a foo b')", "true"),
        ("/(\\w)\\1/.test('abba')", "true"),
        ("/[^]/.test('\\n')", "true"),
        (
            "JSON.stringify(/(a)(?<z>b)/d.exec('ab').indices)",
            "[[0,2],[0,1],[1,2]]",
        ),
        ("/[\\p{Lu}--[A-Z]]/v.test('É')", "true"),
        ("RegExp('a+', 'g').source", "a+"),
        ("String(new RegExp('/'))", "/\\//"),
        ("/x/y.sticky", "true"),
    ]);
    assert_eq!(
        run("const re = /o/g; re.lastIndex = 0; const r = [];
             let m; while ((m = re.exec('foo boo'))) r.push(m.index);
             console.log(r.join(), re.lastIndex)"),
        "1,2,5,6 0"
    );
    assert!(run("new RegExp('(')").contains("SyntaxError"));
}

#[test]
fn regexp_subclasse_e_simbolos() {
    assert_eq!(
        run(
            "class R extends RegExp { exec(s) { console.log('exec'); return super.exec(s) } }
             console.log(new R('b').test('abc'))"
        ),
        "exec\ntrue"
    );
    assert_eq!(
        eval("'abc'.replace({ [Symbol.replace](s, r) { return s + r } }, '!')"),
        "abc!"
    );
}

// ---------------------------------------------------------------- coleções

#[test]
fn map_set_weak() {
    assert_eq!(
        run("const m = new Map([['a', 1], [NaN, 2]]); m.set(-0, 3);
             console.log(m.get(NaN), m.get(0), m.size, [...m.keys()].join());
             m.delete('a'); m.set('a', 4); console.log([...m].join('|'));"),
        "2 3 3 a,NaN,0\nNaN,2|0,3|a,4"
    );
    // Iteração enxerga inserções durante o laço e pula as apagadas.
    assert_eq!(
        run("const s = new Set([1, 2, 3]); const r = [];
             for (const x of s) { r.push(x); if (x === 1) { s.delete(2); s.add(4) } }
             console.log(r.join())"),
        "1,3,4"
    );
    check(&[
        (
            "[...new Set([1, 2, 3]).union(new Set([3, 4]))].join()",
            "1,2,3,4",
        ),
        (
            "[...new Set([1, 2, 3]).intersection(new Set([2, 3, 9]))].join()",
            "2,3",
        ),
        ("new Set([1]).isSubsetOf(new Set([1, 2]))", "true"),
        (
            "JSON.stringify(Object.groupBy([1, 2, 3], x => x % 2 ? 'i' : 'p'))",
            r#"{"i":[1,3],"p":[2]}"#,
        ),
        ("Map.groupBy([1, 2, 3], x => x % 2).get(1).join()", "1,3"),
        ("new Map([[1, 2]])", "Map(1) { 1 => 2 }"),
        ("new Set(['a'])", "Set(1) { 'a' }"),
    ]);
    assert_eq!(
        run("const wm = new WeakMap(); const k = {}; wm.set(k, 1);
             console.log(wm.get(k), wm.has({}), new WeakSet([k]).has(k));
             try { wm.set(1, 2) } catch (e) { console.log(e.constructor.name) }
             const r = new WeakRef(k); console.log(r.deref() === k)"),
        "1 false true\nTypeError\ntrue"
    );
}

#[test]
fn weakmap_libera_chaves_mortas() {
    let out = Rc::new(RefCell::new(Vec::<String>::new()));
    let mut rt = new_rt(false, &out);
    rt.eval_script(
        "globalThis.wm = new WeakMap(); globalThis.reg = new FinalizationRegistry(v => console.log('final', v));
         (function () { for (let i = 0; i < 1000; i++) { const k = {}; wm.set(k, new Array(100)); } })();
         (function () { reg.register({}, 'x') })();",
        "t.js",
    )
    .unwrap();
    let before = rt.heap_bytes();
    rt.gc();
    rt.run_microtasks();
    let after = rt.heap_bytes();
    assert!(after < before / 2, "antes {before}, depois {after}");
    assert_eq!(out.borrow().join("\n"), "final x");
}

// ----------------------------------------------------------- Proxy/Reflect

#[test]
fn proxy_e_reflect() {
    assert_eq!(
        run("const log = [];
             const p = new Proxy({ a: 1 }, {
               get(t, k, r) { log.push('get ' + String(k)); return Reflect.get(t, k, r) },
               has(t, k) { log.push('has ' + k); return k in t },
               set(t, k, v, r) { log.push('set ' + k); return Reflect.set(t, k, v, r) },
               deleteProperty(t, k) { log.push('del ' + k); return delete t[k] },
               ownKeys(t) { log.push('keys'); return Reflect.ownKeys(t) },
             });
             p.a; 'a' in p; p.b = 2; delete p.a; Object.keys(p);
             console.log(log.join('; '))"),
        "get a; has a; set b; del a; keys"
    );
    check(&[
        ("typeof new Proxy(function () {}, {})", "function"),
        ("new Proxy(function () { return 1 }, { apply: () => 2 })()", "2"),
        ("new (new Proxy(class { constructor() { this.x = 1 } }, {}))().x", "1"),
        ("Reflect.ownKeys({ b: 1, a: 2, 1: 3, [Symbol.iterator]: 0 }).length", "4"),
        ("Reflect.has({ x: 1 }, 'x')", "true"),
        ("Reflect.apply(Math.max, null, [1, 3, 2])", "3"),
        ("Reflect.construct(Date, [0]).getTime()", "0"),
        ("Reflect.getPrototypeOf([]) === Array.prototype", "true"),
        ("Reflect.defineProperty(Object.freeze({}), 'x', { value: 1 })", "false"),
        ("Array.isArray(new Proxy([], {}))", "true"),
        ("JSON.stringify(new Proxy([1, { a: 2 }], {}))", r#"[1,{"a":2}]"#),
        ("Object.prototype.toString.call(new Proxy([], {}))", "[object Array]"),
        ("Object.prototype.toString.call(new Date(0))", "[object Date]"),
        ("Object.getPrototypeOf(new Proxy({}, { getPrototypeOf: () => Array.prototype })) === Array.prototype", "true"),
        ("new Proxy({}, { getPrototypeOf: () => Array.prototype }) instanceof Array", "true"),
    ]);
    assert_eq!(
        run(
            "const { proxy, revoke } = Proxy.revocable({}, {}); revoke();
             try { proxy.x } catch (e) { console.log(e.constructor.name) }"
        ),
        "TypeError"
    );
    // Invariantes são conferidas.
    assert!(
        run("const t = {}; Object.defineProperty(t, 'x', { value: 1 });
         new Proxy(t, { get: () => 2 }).x")
        .contains("TypeError")
    );
}

// ----------------------------------------------------------------- Symbol

#[test]
fn simbolos() {
    check(&[
        ("Symbol('d').description", "d"),
        ("Symbol.for('k') === Symbol.for('k')", "true"),
        ("Symbol.keyFor(Symbol.for('k'))", "k"),
        ("String(Symbol('x'))", "Symbol(x)"),
        (
            "Object.prototype.toString.call({ [Symbol.toStringTag]: 'T' })",
            "[object T]",
        ),
        (
            "1 instanceof { [Symbol.hasInstance]: v => v === 1 }",
            "true",
        ),
        ("`${{ [Symbol.toPrimitive]: h => h }}`", "string"),
        (
            "[].concat({ length: 1, 0: 'a', [Symbol.isConcatSpreadable]: true }).join()",
            "a",
        ),
    ]);
}

// ---------------------------------------------------------- Date e fusos

#[test]
fn datas() {
    check(&[
        ("new Date(0).toISOString()", "1970-01-01T00:00:00.000Z"),
        ("new Date(2024, 1, 29).getDate()", "29"),
        ("new Date(2023, 1, 29).getMonth()", "2"),
        ("Date.UTC(2000, 0, 1)", "946684800000"),
        ("Date.parse('2024-03-10T12:30:00Z')", "1710073800000"),
        ("Date.parse('2024-03-10')", "1710028800000"),
        (
            "Date.parse('Sun, 10 Mar 2024 12:30:00 GMT')",
            "1710073800000",
        ),
        ("Date.parse('March 10, 2024')", "1710028800000"),
        (
            "new Date(1710073800000).toString()",
            "Sun Mar 10 2024 12:30:00 GMT+0000 (Coordinated Universal Time)",
        ),
        (
            "new Date(1710073800000).toUTCString()",
            "Sun, 10 Mar 2024 12:30:00 GMT",
        ),
        ("new Date(8.64e15 + 1).getTime()", "NaN"),
        ("String(new Date(NaN))", "Invalid Date"),
        ("new Date(2020, 0, 31).setMonth(1)", "1583107200000"),
        (
            "JSON.stringify(new Date(0))",
            "\"1970-01-01T00:00:00.000Z\"",
        ),
        ("new Date(0).getDay()", "4"),
        ("typeof Date.now()", "number"),
        (
            "new Date(1710073800000).toLocaleDateString('pt-BR')",
            "10/03/2024",
        ),
        (
            "new Date(1710073800000).toLocaleDateString('en-US')",
            "3/10/2024",
        ),
        (
            "new Date(1710073800000).toLocaleTimeString('en-US')",
            "12:30:00\u{202f}PM",
        ),
    ]);
    // Fuso fixado pelo embutidor (Brasília).
    let out = Rc::new(RefCell::new(Vec::<String>::new()));
    let mut rt = new_rt(false, &out);
    rt.set_timezone_offset(-180);
    rt.eval_script(
        "const d = new Date(Date.UTC(2024, 2, 10, 1, 0));
         console.log(d.getDate(), d.getHours(), d.getTimezoneOffset());
         console.log(d.toString())",
        "t.js",
    )
    .unwrap();
    assert_eq!(
        out.borrow().join("\n"),
        "9 22 180\nSat Mar 09 2024 22:00:00 GMT-0300 (Brasilia Standard Time)"
    );
}

// ------------------------------------------------------------------ BigInt

#[test]
fn bigint() {
    check(&[
        ("2n ** 64n", "18446744073709551616n"),
        ("(2n ** 64n).toString()", "18446744073709551616"),
        ("-7n / 2n", "-3n"),
        ("-7n % 2n", "-1n"),
        ("BigInt('0x1f')", "31n"),
        ("BigInt(Number.MAX_SAFE_INTEGER) + 2n", "9007199254740993n"),
        ("1n < 2", "true"),
        ("2n == 2", "true"),
        ("2n === 2", "false"),
        ("typeof 1n", "bigint"),
        ("BigInt.asUintN(8, 257n)", "1n"),
        ("BigInt.asIntN(8, 255n)", "-1n"),
        ("(255n).toString(16)", "ff"),
        ("-(2n ** 100n) >> 90n", "-1024n"),
        ("1n << 70n", "1180591620717411303424n"),
        ("~5n", "-6n"),
        ("5n & 3n | 8n ^ 1n", "9n"),
        (
            "123456789012345678901234567890n * 987654321098765432109876543210n",
            "121932631137021795226185032733622923332237463801111263526900n",
        ),
        ("10n ** 30n / 7n", "142857142857142857142857142857n"),
        (
            "JSON.stringify({ toJSON() { return 1n.toString() } })",
            r#""1""#,
        ),
        ("Object(1n)", "[BigInt: 1n]"),
    ]);
    assert!(run("1n + 1").contains("TypeError"));
    assert!(run("JSON.stringify(1n)").contains("TypeError"));
    assert!(run("BigInt(1.5)").contains("RangeError"));
}

// ---------------------------------------------------------- arrays tipados

#[test]
fn arrays_tipados() {
    check(&[
        ("new Uint8Array([1, 2, 300])[2]", "44"),
        ("new Uint8ClampedArray([300, -5])", "Uint8ClampedArray(2) [ 255, 0 ]"),
        ("new Int16Array(new Uint8Array([1, 2]).buffer)[0]", "513"),
        ("new Float32Array([1.1])[0]", "1.100000023841858"),
        ("Array.from(new Int8Array([1, -1]).subarray(1))", "[ -1 ]"),
        ("new Uint8Array([3, 1, 2]).sort().join()", "1,2,3"),
        ("new Float64Array([3, 1, 2]).map(x => x * 2).join()", "6,2,4"),
        ("new BigInt64Array([-1n])[0]", "-1n"),
        ("new BigUint64Array([-1n])[0]", "18446744073709551615n"),
        ("new DataView(new ArrayBuffer(4)).getInt32(0)", "0"),
        ("(() => { const d = new DataView(new ArrayBuffer(4)); d.setUint16(0, 258); return d.getUint8(1) })()", "2"),
        ("(() => { const d = new DataView(new ArrayBuffer(4)); d.setUint16(0, 258, true); return d.getUint8(0) })()", "2"),
        ("new ArrayBuffer(8).slice(2).byteLength", "6"),
        ("ArrayBuffer.isView(new Uint8Array(1))", "true"),
        ("new Uint8Array(4).fill(7, 1, 3).join()", "0,7,7,0"),
        ("Object.keys(new Uint8Array(3)).join()", "0,1,2"),
        ("new Uint16Array([1, 2, 3]).indexOf(2)", "1"),
        ("new Uint8Array([1, 2, 3]).toReversed().join()", "3,2,1"),
        ("[...new Uint8Array([5, 6]).entries()].join('|')", "0,5|1,6"),
        ("new Uint8Array([1, 2]).with(0, 9).join()", "9,2"),
        ("(() => { const a = new Uint8Array(2); a[5] = 1; return a[5] })()", "undefined"),
        ("(() => { const b = new ArrayBuffer(2, { maxByteLength: 8 }); const a = new Uint8Array(b); b.resize(6); return a.length })()", "6"),
        ("(() => { const b = new ArrayBuffer(4); const c = b.transfer(); return [b.detached, b.byteLength, c.byteLength].join() })()", "true,0,4"),
    ]);
    assert!(run("new Uint8Array(-1)").contains("RangeError"));
}

// ---------------------------------------------------- biblioteca padrão

#[test]
fn objetos_e_arrays_es2024() {
    check(&[
        ("[3, 1, 2].toSorted().join()", "1,2,3"),
        ("[1, 2, 3].toReversed().join()", "3,2,1"),
        ("[1, 2, 3].toSpliced(1, 1, 'x', 'y').join()", "1,x,y,3"),
        ("[1, 2, 3].with(-1, 9).join()", "1,2,9"),
        ("[1, 2, 3].findLast(x => x < 3)", "2"),
        ("[1, 2, 3].findLastIndex(x => x > 5)", "-1"),
        ("[1, [2, [3, [4]]]].flat(Infinity).join()", "1,2,3,4"),
        ("[new Proxy([], {}), new Proxy([1, 2], {})].flat().length", "2"),
        ("[1, 2].flatMap(x => new Proxy([x, x], {})).join()", "1,1,2,2"),
        ("(() => { const r = Proxy.revocable([], {}); r.revoke(); try { [r.proxy].flat() } catch (e) { return e.name } })()", "TypeError"),
        ("[1, 2].flatMap(x => [x, x * 2]).join()", "1,2,2,4"),
        ("[1, 2, 3].at(-1)", "3"),
        ("Object.hasOwn({ a: 1 }, 'a')", "true"),
        ("JSON.stringify(Object.fromEntries([['a', 1], ['b', 2]]))", r#"{"a":1,"b":2}"#),
        ("Object.entries({ x: 1, y: 2 }).join('|')", "x,1|y,2"),
        ("structuredClone(new Map([[1, { a: [1, 2] }]])).get(1).a[1]", "2"),
        ("(() => { const o = { d: new Date(0) }; o.self = o; const c = structuredClone(o); return c.self === c && c.d.getTime() === 0 && c !== o })()", "true"),
        ("(() => { try { structuredClone(() => 1) } catch (e) { return e.name } })()", "DataCloneError"),
        ("new Error('x', { cause: 'y' }).cause", "y"),
        ("new AggregateError([1, 2], 'm').errors.length", "2"),
        ("new AggregateError([], 'm') instanceof Error", "true"),
        ("'abc'.at(-1)", "c"),
        ("'  x '.trimEnd() + '|'", "  x|"),
        ("'ab'.padStart(5, '12')", "121ab"),
        ("'\\uD800'.isWellFormed()", "false"),
        ("'a\\uD800'.toWellFormed().charCodeAt(1).toString(16)", "fffd"),
        ("'\\u0041\\u030A'.normalize('NFC') === '\\u00C5'", "true"),
        ("'\\u00C5'.normalize('NFD').length", "2"),
        ("'ﬁ'.normalize('NFKC')", "fi"),
        ("'İ'.toLowerCase().length", "2"),
        ("'ß'.toUpperCase()", "SS"),
        ("String.raw`a\\n${1}`", "a\\n1"),
        ("Number.parseFloat('1.5e3x')", "1500"),
        ("(1234.5678).toPrecision(6)", "1234.57"),
        ("(0.000001234).toExponential(2)", "1.23e-6"),
        ("Math.hypot(3, 4)", "5"),
        ("Math.clz32(1)", "31"),
        ("Math.fround(5.5)", "5.5"),
        ("Math.trunc(-4.7)", "-4"),
        ("globalThis === this", "true"),
    ]);
}

#[test]
fn intl_en_e_pt() {
    check(&[
        ("(1234567.891).toLocaleString('en-US')", "1,234,567.891"),
        ("(1234567.891).toLocaleString('pt-BR')", "1.234.567,891"),
        ("new Intl.NumberFormat('pt-BR', { style: 'currency', currency: 'BRL' }).format(1234.5)", "R$\u{a0}1.234,50"),
        ("new Intl.NumberFormat('en-US', { style: 'currency', currency: 'USD' }).format(-5)", "-$5.00"),
        ("new Intl.NumberFormat('en-US', { style: 'percent' }).format(0.256)", "26%"),
        ("new Intl.NumberFormat('en-US', { maximumFractionDigits: 1 }).format(2.25)", "2.3"),
        ("new Intl.NumberFormat('en-US', { notation: 'compact' }).format(1234567)", "1.2M"),
        ("new Intl.NumberFormat('pt-BR', { notation: 'compact' }).format(1500)", "1,5\u{a0}mil"),
        ("new Intl.NumberFormat('en-US', { minimumIntegerDigits: 2 }).format(5)", "05"),
        ("new Intl.DateTimeFormat('pt-BR', { dateStyle: 'long', timeZone: 'UTC' }).format(new Date(Date.UTC(2021, 2, 7)))", "7 de março de 2021"),
        ("new Intl.DateTimeFormat('en-US', { dateStyle: 'medium', timeZone: 'UTC' }).format(new Date(Date.UTC(2021, 2, 7)))", "Mar 7, 2021"),
        ("new Intl.DateTimeFormat('en-US', { weekday: 'long', timeZone: 'UTC' }).format(new Date(0))", "Thursday"),
        ("new Intl.DateTimeFormat('pt-BR', { month: 'long', timeZone: 'UTC' }).format(new Date(0))", "janeiro"),
        ("new Intl.PluralRules('en-US').select(1)", "one"),
        ("new Intl.PluralRules('en-US', { type: 'ordinal' }).select(22)", "two"),
        ("new Intl.PluralRules('pt-BR').select(0)", "one"),
        ("new Intl.RelativeTimeFormat('en', { numeric: 'auto' }).format(-1, 'day')", "yesterday"),
        ("new Intl.RelativeTimeFormat('pt-BR').format(3, 'hour')", "em 3 horas"),
        ("new Intl.ListFormat('en', { type: 'conjunction' }).format(['a', 'b', 'c'])", "a, b, and c"),
        ("new Intl.ListFormat('pt-BR').format(['a', 'b', 'c'])", "a, b e c"),
        ("['b', 'a', 'C'].sort(new Intl.Collator('en').compare).join()", "a,b,C"),
        ("['10', '9'].sort(new Intl.Collator('en', { numeric: true }).compare).join()", "9,10"),
        ("'á'.localeCompare('b', 'pt-BR')", "-1"),
        ("new Intl.NumberFormat('pt-BR').resolvedOptions().locale", "pt-BR"),
        ("Intl.getCanonicalLocales('PT-br')[0]", "pt-BR"),
    ]);
}

// ---------------------------------------------------------------- módulos

fn module_rt(files: &[(&str, &str)], out: &Rc<RefCell<Vec<String>>>, stress: bool) -> Runtime {
    let mut rt = new_rt(stress, out);
    let map: HashMap<String, String> = files
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    rt.set_module_loader(move |spec, referrer| {
        let url = rush_js::resolve_specifier(spec, referrer);
        map.get(&url)
            .map(|s| (url.clone(), s.clone()))
            .ok_or_else(|| format!("não achei {url}"))
    });
    rt
}

fn run_module(files: &[(&str, &str)], entry: &str) -> String {
    let mut res = Vec::new();
    for stress in [false, true] {
        let out = Rc::new(RefCell::new(Vec::<String>::new()));
        let mut rt = module_rt(files, &out, stress);
        let src = files.iter().find(|(k, _)| *k == entry).unwrap().1;
        match rt.eval_module(entry, src) {
            Ok(p) => {
                rt.run_microtasks();
                if let Some(Err(e)) = rt.promise_result(p) {
                    let d = rt.display(e);
                    out.borrow_mut().push(format!("rejeitada: {d}"));
                }
            }
            Err(e) => out
                .borrow_mut()
                .push(format!("Erro {}: {}", e.name, e.message)),
        }
        rt.gc();
        let v = out.borrow().join("\n");
        res.push(v);
    }
    assert_eq!(res[0], res[1], "resultado muda sob estresse do GC");
    res.remove(0)
}

#[test]
fn modulos_basico_e_ciclos() {
    let files = [
        ("https://x.test/main.js",
         "import def, { a, b as bb } from './lib/a.js';
          import * as ns from './lib/a.js';
          console.log(def(), a, bb, ns.a, Object.keys(ns).join());
          import { even } from './even.js'; console.log(even(10));"),
        ("https://x.test/lib/a.js",
         "export const a = 1; let b = 2; export { b }; export default function () { return 'def' }"),
        ("https://x.test/even.js",
         "import { odd } from './odd.js'; export function even(n) { return n === 0 || odd(n - 1) }"),
        ("https://x.test/odd.js",
         "import { even } from './even.js'; export function odd(n) { return n !== 0 && even(n - 1) }"),
    ];
    assert_eq!(
        run_module(&files, "https://x.test/main.js"),
        "def 1 2 1 a,b,default\ntrue"
    );

    // Ligações vivas e reexportação.
    let files = [
        (
            "https://x.test/m.js",
            "import { n, inc } from './c.js'; import { n as n2 } from './re.js';
          console.log(n, n2); inc(); console.log(n, n2);",
        ),
        (
            "https://x.test/c.js",
            "export let n = 0; export function inc() { n++ }",
        ),
        ("https://x.test/re.js", "export * from './c.js'"),
    ];
    assert_eq!(run_module(&files, "https://x.test/m.js"), "0 0\n1 1");
}

#[test]
fn modulos_tla_import_dinamico_e_erros() {
    let files = [
        ("https://x.test/main.js",
         "import { v } from './tla.js'; console.log('main', v);
          const m = await import('./dyn.js'); console.log(m.default, import.meta.url);"),
        ("https://x.test/tla.js",
         "console.log('tla start'); export const v = await Promise.resolve(42); console.log('tla end');"),
        ("https://x.test/dyn.js", "export default 'dinâmico'"),
    ];
    assert_eq!(
        run_module(&files, "https://x.test/main.js"),
        "tla start\ntla end\nmain 42\ndinâmico https://x.test/main.js"
    );
    // Importação que não existe é erro de ligação (SyntaxError).
    let files = [
        ("https://x.test/a.js", "import { nada } from './b.js';"),
        ("https://x.test/b.js", "export const x = 1;"),
    ];
    assert!(run_module(&files, "https://x.test/a.js").contains("SyntaxError"));
    // Erro na avaliação rejeita a promise do módulo.
    let files = [("https://x.test/a.js", "throw new Error('boom')")];
    assert!(run_module(&files, "https://x.test/a.js").contains("boom"));
    // Carregador que falha.
    let files = [("https://x.test/a.js", "import './nao-existe.js'")];
    assert!(run_module(&files, "https://x.test/a.js").contains("não achei"));
}

#[test]
fn console_exibe_tipos_novos() {
    check(&[
        ("Promise.resolve(1)", "Promise { 1 }"),
        ("new Promise(() => {})", "Promise { <pending> }"),
        ("/a/g", "/a/g"),
        ("new Date(0)", "1970-01-01T00:00:00.000Z"),
        ("new Uint8Array(2)", "Uint8Array(2) [ 0, 0 ]"),
        ("new WeakMap()", "WeakMap { <items unknown> }"),
        ("[new Map()]", "[ Map(0) {} ]"),
        ("(function* () {})()", "Object [Generator] {}"),
    ]);
}

/// Os métodos privados existem antes de qualquer campo da instância.
#[test]
fn campo_usa_metodo_privado_escrito_depois() {
    let src = r#"
        class A {
            #x = 1;
            #l = this.#c.bind(this);
            v = this.#g;
            #c() { return 'ok' + this.#x; }
            get #g() { return this.#x + 1; }
            go() { return this.#l() + this.v; }
        }
        console.log(new A().go());
        class B { f = this.#a; #a = 1; }
        try { new B(); } catch (e) { console.log(e.name); }
    "#;
    assert_eq!(run(src), "ok12\nTypeError");
}
