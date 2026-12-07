//! Testes da VM: cada script roda normalmente e de novo com o GC em modo de
//! estresse (coleta em todo ponto seguro, sem reaproveitar alças), para
//! pegar valores sem raiz.

use std::cell::RefCell;
use std::rc::Rc;

use rush_js::{Runtime, Value};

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
    rt.gc();
    let v = out.borrow().join("\n");
    v
}

/// Roda o script e devolve as linhas do console (igual com e sem estresse).
fn run(src: &str) -> String {
    let normal = run_with(src, false);
    let stressed = run_with(src, true);
    assert_eq!(normal, stressed, "resultado muda sob estresse do GC");
    normal
}

/// Valor de uma expressão, como o `console.log` mostraria.
fn eval(expr: &str) -> String {
    run(&format!("console.log({expr})"))
}

#[test]
fn tamanhos() {
    assert_eq!(rush_js::VALUE_SIZE, 16);
}

#[test]
fn numeros_formatados() {
    assert_eq!(eval("0.1 + 0.2"), "0.30000000000000004");
    assert_eq!(eval("String(0.1 + 0.2)"), "0.30000000000000004");
    assert_eq!(eval("1e21"), "1e+21");
    assert_eq!(eval("String(1e21)"), "1e+21");
    assert_eq!(
        eval("String(123456789012345680000)"),
        "123456789012345680000"
    );
    assert_eq!(eval("-0"), "-0");
    assert_eq!(eval("String(-0)"), "0");
    assert_eq!(eval("Object.is(-0, 0)"), "false");
    assert_eq!(eval("NaN"), "NaN");
    assert_eq!(eval("0/0 === 0/0"), "false");
    assert_eq!(eval("1/0"), "Infinity");
    assert_eq!(eval("String(1e-7)"), "1e-7");
    assert_eq!(eval("String(0.000001)"), "0.000001");
    assert_eq!(eval("(255).toString(16)"), "ff");
    assert_eq!(eval("(255).toString(2)"), "11111111");
    assert_eq!(eval("(1.005).toFixed(2)"), "1.00");
    assert_eq!(eval("(2.5).toFixed(0)"), "3");
    assert_eq!(eval("(1234.5678).toFixed(2)"), "1234.57");
    assert_eq!(eval("(0).toFixed(2)"), "0.00");
    assert_eq!(eval("Number.isInteger(5.0)"), "true");
    assert_eq!(eval("parseInt('0x1F')"), "31");
    assert_eq!(eval("parseInt('42px')"), "42");
    assert_eq!(eval("parseFloat('3.14abc')"), "3.14");
    assert_eq!(eval("Number('  12  ')"), "12");
    assert_eq!(eval("Number('')"), "0");
    assert_eq!(eval("Number('abc')"), "NaN");
    assert_eq!(eval("2 ** 10"), "1024");
    assert_eq!(eval("7 % -3"), "1");
    assert_eq!(eval("-7 % 3"), "-1");
    assert_eq!(eval("1 << 31"), "-2147483648");
    assert_eq!(eval("-1 >>> 0"), "4294967295");
    assert_eq!(eval("~5"), "-6");
    assert_eq!(eval("Math.round(-0.5)"), "-0");
    assert_eq!(eval("Math.round(2.5)"), "3");
    assert_eq!(eval("Math.max()"), "-Infinity");
    assert_eq!(eval("(1234567.891).toLocaleString()"), "1,234,567.891");
}

#[test]
fn operadores_e_coercao() {
    assert_eq!(eval("'5' * '2'"), "10");
    assert_eq!(eval("'5' + 2"), "52");
    assert_eq!(eval("[] + {}"), "[object Object]");
    assert_eq!(eval("[1,2] + ''"), "1,2");
    assert_eq!(eval("null == undefined"), "true");
    assert_eq!(eval("null == 0"), "false");
    assert_eq!(eval("'1' == 1"), "true");
    assert_eq!(eval("NaN == NaN"), "false");
    assert_eq!(eval("'b' > 'a'"), "true");
    assert_eq!(eval("'10' < '9'"), "true");
    assert_eq!(eval("'10' < 9"), "false");
    assert_eq!(eval("typeof null"), "object");
    assert_eq!(eval("typeof function(){}"), "function");
    assert_eq!(eval("typeof Symbol()"), "symbol");
    assert_eq!(eval("typeof naoDeclarada"), "undefined");
    assert_eq!(eval("void 0"), "undefined");
    assert_eq!(eval("null ?? 'x'"), "x");
    assert_eq!(eval("0 || 'y'"), "y");
    assert_eq!(eval("1 && 2"), "2");
    assert_eq!(eval("({ valueOf() { return 7 } }) * 2"), "14");
    assert_eq!(eval("`${{ toString() { return 'T' } }}`"), "T");
    assert_eq!(eval("'abc'[1]"), "b");
    assert_eq!(eval("'x' in {x: 1}"), "true");
    assert_eq!(eval("delete {}.x"), "true");
}

#[test]
fn closures_e_escopos() {
    let src = r#"
        function contador() { let n = 0; return { inc: () => ++n, get: () => n }; }
        const c = contador(); c.inc(); c.inc();
        console.log(c.get());
        const fs = [];
        for (let i = 0; i < 3; i++) fs.push(() => i);
        console.log(fs.map(f => f()).join(','));
        const gs = [];
        for (var j = 0; j < 3; j++) gs.push(() => j);
        console.log(gs.map(f => f()).join(','));
        { let x = 1; { let x = 2; console.log(x); } console.log(x); }
        console.log(typeof hoisted, hoisted());
        function hoisted() { return 'h'; }
        try { tdz; let tdz = 1; } catch (e) { console.log(e.name, e.message); }
        const k = 1;
        try { k = 2; } catch (e) { console.log(e.name, e.message); }
        var adder = function soma(a) { return a ? a + soma(0) : 10; };
        console.log(adder(5));
        console.log((function () { return typeof arguments; })(), (function (a, b) { return arguments.length; })(1, 2, 3));
        function padrao(a, b = a * 2, ...resto) { return [a, b, resto.length]; }
        console.log(padrao(1).join(), padrao(1, 5, 7, 8).join());
    "#;
    assert_eq!(
        run(src),
        "2\n0,1,2\n3,3,3\n2\n1\nfunction h\nReferenceError Cannot access 'tdz' before initialization\nTypeError Assignment to constant variable.\n15\nobject 3\n1,2,0 1,5,2"
    );
}

#[test]
fn fibonacci_recursivo() {
    assert_eq!(
        run(
            "function fib(n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); } console.log(fib(25));"
        ),
        "75025"
    );
}

#[test]
fn excecoes_entre_frames() {
    let src = r#"
        function a() { b(); }
        function b() { throw new RangeError('fundo'); }
        try { a(); } catch (e) { console.log(e instanceof RangeError, e instanceof Error, e.message); }
        function f() { try { return 'try'; } finally { console.log('finally'); } }
        console.log(f());
        function g() { try { throw 1; } catch (e) { return 'catch ' + e; } finally { return 'finally vence'; } }
        console.log(g());
        function h() { for (const x of [1, 2, 3]) { try { if (x == 2) break; } finally { console.log('fin', x); } } return 'h'; }
        console.log(h());
        try { try { throw new Error('dentro'); } finally { console.log('limpa'); } } catch (e) { console.log('fora', e.message); }
        try { undefined.foo; } catch ({ name, message }) { console.log(name + ': ' + message); }
        try { let u; u(); } catch (e) { console.log(e.message); }
        try { let o = {}; o.metodo(); } catch (e) { console.log(e.message); }
        try { naoExiste; } catch (e) { console.log(e.message); }
        try { throw { custom: 1 }; } catch (e) { console.log(e.custom); }
        function rec() { return rec(); }
        try { rec(); } catch (e) { console.log(e.name); }
    "#;
    assert_eq!(
        run(src),
        "true true fundo\nfinally\ntry\nfinally vence\nfin 1\nfin 2\nh\nlimpa\nfora dentro\nTypeError: Cannot read properties of undefined (reading 'foo')\nu is not a function\no.metodo is not a function\nnaoExiste is not defined\n1\nRangeError"
    );
}

#[test]
fn erro_nao_capturado_tem_pilha() {
    let mut rt = Runtime::new();
    let e = rt
        .eval_script("function f() {\n  null.x;\n}\nf();", "pilha.js")
        .unwrap_err();
    assert_eq!(e.name, "TypeError");
    assert!(e.stack.contains("at f (pilha.js:2:"), "{}", e.stack);
    assert!(e.stack.contains("pilha.js:4:"), "{}", e.stack);
}

#[test]
fn classes_e_heranca() {
    let src = r#"
        class Animal {
            #nome;
            static total = 0;
            tipo = 'animal';
            constructor(nome) { this.#nome = nome; Animal.total++; }
            get nome() { return this.#nome; }
            falar() { return `${this.#nome} faz barulho`; }
            static criar(n) { return new this(n); }
            #segredo() { return 's'; }
            revela() { return this.#segredo(); }
            static { this.iniciado = true; }
        }
        class Cao extends Animal {
            constructor(nome) { super(nome); this.tipo = 'cão'; }
            falar() { return super.falar() + ' (au)'; }
            toString() { return 'Cao ' + this.nome; }
        }
        const c = Cao.criar('Rex');
        console.log(c.falar(), c.tipo, c.nome, Animal.total, String(c));
        console.log(c instanceof Cao, c instanceof Animal, Object.getPrototypeOf(Cao) === Animal);
        console.log(c.revela(), Animal.iniciado, typeof Cao, Cao.name);
        try { Cao(); } catch (e) { console.log(e.message); }
        class Base { constructor() { this.x = 1; } }
        class Deriv extends Base { y = this.x + 1; }
        console.log(new Deriv().y);
        class E extends Error { constructor(m) { super(m); this.name = 'E'; } }
        const e = new E('oops');
        console.log(e instanceof E, e instanceof Error, e.message, String(e));
        class P { #p = 1; static tem(o) { return #p in o; } }
        console.log(P.tem(new P()), P.tem({}));
        const obj = { metodo() { return 'm'; }, get g() { return 'g'; }, ['comp' + 1]: 5 };
        console.log(obj.metodo(), obj.g, obj.comp1);
        class Acc { static #c = 0; static inc() { return ++Acc.#c; } }
        Acc.inc(); console.log(Acc.inc());
        class SupElem extends Animal { f() { const k = 'falar'; return super[k](); } }
        console.log(new SupElem('Z').f());
    "#;
    assert_eq!(
        run(src),
        "Rex faz barulho (au) cão Rex 1 Cao Rex\ntrue true true\ns true function Cao\nClass constructor Cao cannot be invoked without 'new'\n2\ntrue true oops E: oops\ntrue false\nm g 5\n2\nZ faz barulho"
    );
}

#[test]
fn desestruturacao_e_espalhamento() {
    let src = r#"
        const { a, b: { c = 3 } = {}, ...resto } = { a: 1, d: 4, e: 5 };
        console.log(a, c, JSON.stringify(resto));
        const [x, , y = 9, ...zs] = [1, 2, undefined, 4, 5];
        console.log(x, y, zs.join());
        let p, q;
        [p, q] = [q, p] = [1, 2];
        console.log(p, q);
        function f({ n = 1, m } = {}, [o] = [7]) { return n + (m || 0) + o; }
        console.log(f(), f({ n: 2, m: 3 }, [4]));
        console.log(Math.max(...[1, 5, 3]), [...'abc', ...[1, 2]].join(''));
        const o2 = { ...{ a: 1, b: 2 }, b: 3, ...null };
        console.log(JSON.stringify(o2));
        for (const [k, v] of Object.entries({ x: 1, y: 2 })) console.log(k, v);
        const { length } = 'hello';
        console.log(length);
    "#;
    assert_eq!(
        run(src),
        "1 3 {\"d\":4,\"e\":5}\n1 9 4,5\n1 2\n8 9\n5 abc12\n{\"a\":1,\"b\":3}\nx 1\ny 2\n5"
    );
}

#[test]
fn ordem_do_for_in_e_chaves() {
    let src = r#"
        const o = { b: 1, a: 2, 10: 'x', 2: 'y', [Symbol('s')]: 0 };
        const ks = []; for (const k in o) ks.push(k);
        console.log(ks.join(','));
        console.log(Object.keys(o).join(','));
        function F() { this.own = 1; } F.prototype.herdada = 2;
        const fk = []; for (const k in new F()) fk.push(k);
        console.log(fk.join(','));
        const arr = [5, 6]; arr.extra = 1;
        const ak = []; for (const k in arr) ak.push(k);
        console.log(ak.join(','));
        const del = { a: 1, b: 2, c: 3 }; const dk = [];
        for (const k in del) { dk.push(k); delete del.b; }
        console.log(dk.join(','));
    "#;
    assert_eq!(run(src), "2,10,b,a\n2,10,b,a\nown,herdada\n0,1,extra\na,c");
}

#[test]
fn getters_setters_e_descritores() {
    let src = r#"
        const o = { _v: 1, get v() { return this._v * 10; }, set v(x) { this._v = x; } };
        o.v = 5; console.log(o.v);
        const d = {};
        Object.defineProperty(d, 'fixo', { value: 42, writable: false, enumerable: false });
        d.fixo = 1;
        console.log(d.fixo, Object.keys(d).length, JSON.stringify(Object.getOwnPropertyDescriptor(d, 'fixo')));
        'use strict';
        const f = Object.freeze({ a: 1, n: { b: 2 } });
        f.a = 2; f.n.b = 3;
        console.log(f.a, f.n.b, Object.isFrozen(f));
        (function () { 'use strict'; try { f.a = 9; } catch (e) { console.log(e.name); } })();
        class C { get x() { return 'getter'; } }
        console.log(new C().x, Object.getOwnPropertyNames(C.prototype).join());
        const proto = { saud() { return 'oi ' + this.nome; } };
        const filho = Object.create(proto, { nome: { value: 'Ana', enumerable: true } });
        console.log(filho.saud(), Object.getPrototypeOf(filho) === proto);
        console.log(Object.assign({}, { a: 1 }, { b: 2 }).b);
    "#;
    assert_eq!(
        run(src),
        "50\n42 0 {\"value\":42,\"writable\":false,\"enumerable\":false,\"configurable\":false}\n1 3 true\nTypeError\ngetter constructor,x\noi Ana true\n2"
    );
}

#[test]
fn json_ida_e_volta() {
    let src = r#"
        const v = { s: 'a"b\n', n: -1.5, b: true, z: null, arr: [1, [2, {}]], u: undefined, f() {} };
        const t = JSON.stringify(v);
        console.log(t);
        console.log(JSON.stringify(JSON.parse(t)) === t);
        console.log(JSON.stringify([undefined, () => 1, NaN]));
        console.log(JSON.stringify({ a: [1, 2], b: { c: 1 } }, null, 2));
        function Date0() {} Date0.prototype.toJSON = function () { return 'DATA'; };
        console.log(JSON.stringify({ d: new Date0() }));
        console.log(JSON.parse('[1, "x", {"k": [true, null]}]', (k, v) => typeof v === 'number' ? v * 2 : v)[0]);
        try { JSON.parse('{bad'); } catch (e) { console.log(e.name); }
        const ciclo = {}; ciclo.self = ciclo;
        try { JSON.stringify(ciclo); } catch (e) { console.log(e.message); }
        console.log(JSON.stringify(' \ud800'), JSON.stringify({ k: 1 }, ['k']));
    "#;
    assert_eq!(
        run(src),
        "{\"s\":\"a\\\"b\\n\",\"n\":-1.5,\"b\":true,\"z\":null,\"arr\":[1,[2,{}]]}\ntrue\n[null,null,null]\n{\n  \"a\": [\n    1,\n    2\n  ],\n  \"b\": {\n    \"c\": 1\n  }\n}\n{\"d\":\"DATA\"}\n2\nSyntaxError\nConverting circular structure to JSON\n\"\u{2028}\\ud800\" {\"k\":1}"
    );
}

#[test]
fn arrays() {
    let src = r#"
        const a = [3, 1, 2];
        a.push(4); console.log(a.length, a.pop(), a.shift(), a.join('-'));
        a.unshift(0); console.log(a.join());
        console.log([1, 2, 3, 4, 5].slice(1, -1).join(), [1, 2, 3, 4].splice(1, 2).join());
        const s = [1, 2, 3, 4, 5]; s.splice(1, 2, 'a', 'b', 'c'); console.log(s.join());
        console.log([1, [2, [3, [4]]]].flat(Infinity).join(), [[1], [2]].concat([3], 4).length);
        console.log([1, 2, 3].map(x => x * 2).filter(x => x > 2).reduce((a, b) => a + b, 0));
        console.log([1, 2, 3].indexOf(2), [NaN].includes(NaN), [NaN].indexOf(NaN), [1, 2, 3].find(x => x > 1), [1, 2].findIndex(x => x > 5));
        console.log([1, 2].some(x => x > 1), [1, 2].every(x => x > 1));
        const est = [{ k: 1, v: 'a' }, { k: 0, v: 'b' }, { k: 1, v: 'c' }, { k: 0, v: 'd' }];
        console.log(est.sort((x, y) => x.k - y.k).map(x => x.v).join(''));
        console.log([10, 9, 1, 100].sort().join(), ['b', undefined, 'a'].sort().join());
        console.log([1, 2, 3].reverse().join(), new Array(3).fill(7).join(), Array.from({ length: 3 }, (_, i) => i * i).join());
        console.log(Array.isArray([]), Array.of(1, 2).length, [, 1].length, 0 in [, 1]);
        const l = [1, 2, 3]; l.length = 1; console.log(l.join(), l.length);
        const h = []; h[5] = 1; console.log(h.length, h);
        console.log([1, 2, 3].at(-1), [..."ab"].entries().next().value.join());
        let soma = 0; for (const x of [1, 2, 3]) soma += x; console.log(soma);
        console.log([3, 2, 1].toString(), String([1, [2, 3]]), [null, undefined, 1].join());
        const big = []; for (let i = 0; i < 10000; i++) big.push(i); console.log(big.length, big[9999]);
    "#;
    assert_eq!(
        run(src),
        "4 4 3 1-2\n0,1,2\n2,3,4 2,3\n1,a,b,c,4,5\n1,2,3,4 4\n10\n1 true -1 2 -1\ntrue false\nbdac\n1,10,100,9 a,b,\n3,2,1 7,7,7 0,1,4\ntrue 2 2 false\n1 1\n6 [ <5 empty items>, 1 ]\n3 0,a\n6\n3,2,1 1,2,3 ,,1\n10000 9999"
    );
}

#[test]
fn strings() {
    let src = r#"
        const s = 'Olá, Mundo';
        console.log(s.length, s.charAt(2), s.charCodeAt(0), s.indexOf('Mundo'), s.slice(-5), s.substring(5, 0));
        console.log(s.toUpperCase(), s.toLowerCase(), '  x  '.trim() + '|', 'abc'.startsWith('ab'), 'abc'.endsWith('bc'));
        console.log('a-b-c'.split('-').length, 'abc'.split('').join('|'), 'x'.repeat(3), '5'.padStart(3, '0'), 'ab'.padEnd(4, '.'));
        console.log('aXbX'.replace('X', '_'), 'aXbX'.replaceAll('X', '_'), 'abc'.replace('b', '[$&]'), 'abc'.replace('b', m => m.toUpperCase()));
        console.log('😀'.length, [...'😀'].length, '😀'.codePointAt(0), String.fromCodePoint(128512) === '😀');
        console.log('abc'.includes('d'), 'abcabc'.lastIndexOf('c'), 'abc'.at(-1), 'a,b'.concat('!', 1));
        console.log(String.raw`a\nb${1}`, `linha1
linha2`.split('\n').length);
        const tag = (strs, ...vals) => strs.raw.join('|') + vals.join(',');
        console.log(tag`x${1}y${2}z`);
        console.log(typeof String(1), typeof new String('a'), new String('ab').length);
    "#;
    assert_eq!(
        run(src),
        "10 á 79 5 Mundo Olá, \nOLÁ, MUNDO olá, mundo x| true true\n3 a|b|c xxx 005 ab..\na_bX a_b_ a[b]c aBc\n2 1 128512 true\nfalse 5 c a,b!1\na\\nb1 2\nx|y|z1,2\nstring object 2"
    );
}

#[test]
fn simbolos_e_iteradores() {
    let src = r#"
        const s = Symbol('d'); const o = { [s]: 1 };
        console.log(o[s], s.toString(), s.description, Symbol.for('k') === Symbol.for('k'));
        const it = { from: 1, to: 3, [Symbol.iterator]() { let c = this.from, t = this.to; return { next: () => c <= t ? { value: c++, done: false } : { value: undefined, done: true } }; } };
        console.log([...it].join(), Array.from(it).length);
        let fechou = false;
        const it2 = { [Symbol.iterator]() { return { next: () => ({ value: 1, done: false }), return() { fechou = true; return {}; } }; } };
        for (const x of it2) break;
        console.log(fechou);
        const [primeiro] = it2;
        console.log(primeiro);
        console.log(Object.prototype.toString.call([]), Object.prototype.toString.call(null), String(Symbol('x')));
    "#;
    assert_eq!(
        run(src),
        "1 Symbol(d) d true\n1,2,3 3\ntrue\n1\n[object Array] [object Null] Symbol(x)"
    );
}

#[test]
fn funcoes_call_apply_bind() {
    let src = r#"
        function quem(a, b) { return this.n + a + b; }
        console.log(quem.call({ n: 1 }, 2, 3), quem.apply({ n: 1 }, [2, 3]), quem.bind({ n: 10 }, 1)(1));
        const b = quem.bind(null); console.log(b.name, quem.length, b.length);
        function Pt(x) { this.x = x; }
        const BP = Pt.bind(null); console.log(new BP(5).x, new BP(1) instanceof Pt);
        console.log((function () { return this; }).call(5) instanceof Number);
        console.log((function () { 'use strict'; return this; }).call(5));
        const arrow = () => typeof this; console.log(arrow());
        const obj = { v: 1, m() { return [1].map(() => this.v)[0]; } }; console.log(obj.m());
        console.log(new Function('a', 'b', 'return a * b')(6, 7));
        function nt() { return new.target === nt; } console.log(new nt() instanceof nt, nt());
        console.log((function f() {}).name, (() => {}).name, ({ m() {} }).m.name);
        const anon = function () {}; console.log(anon.name);
        console.log(Math.max.apply(null, [1, 3, 2]));
    "#;
    assert_eq!(
        run(src),
        "6 6 12\nbound quem 2 2\n5 true\ntrue\n5\nobject\n1\n42\ntrue false\nf  m\nanon\n3"
    );
}

#[test]
fn rotulos_switch_e_lacos() {
    let src = r#"
        let r = '';
        externo: for (let i = 0; i < 3; i++) { for (let j = 0; j < 3; j++) { if (j == 1) continue externo; if (i == 2) break externo; r += i + '' + j + ' '; } }
        console.log(r);
        function sw(x) { switch (x) { case 1: return 'um'; case 'a': case 'b': return 'letra'; default: return 'outro'; case 3: return 'tres'; } }
        console.log(sw(1), sw('b'), sw(3), sw(9));
        let n = 0; do { n++; } while (n < 5); console.log(n);
        let w = 0; while (true) { if (++w > 3) break; } console.log(w);
        bloco: { console.log('antes'); break bloco; }
        let c = 0; for (let i = 0; i < 10; i++) { if (i % 2) continue; c++; } console.log(c);
        let cont = 0; for (const k in { a: 1, b: 2 }) cont++; console.log(cont);
        console.log(eval('1 + 2'), (0, eval)('typeof cont'));
    "#;
    assert_eq!(
        run(src),
        "00 10 \num letra tres outro\n5\n4\nantes\n5\n2\n3 number"
    );
}

#[test]
fn erros_nativos() {
    let src = r#"
        const e = new TypeError('m', { cause: 'c' });
        console.log(e.name, e.message, e.cause, e instanceof TypeError, e instanceof Error, Object.prototype.toString.call(e));
        console.log(String(new Error()), new Error('x').toString(), typeof e.stack, e.stack.split('\n')[0]);
        console.log(Error('sem new') instanceof Error, new RangeError() instanceof RangeError);
        try { [].reduce((a, b) => a); } catch (x) { console.log(x.name + ': ' + x.message); }
        try { null[Symbol.iterator]; } catch (x) { console.log(x.message); }
        try { new (class { constructor() { new.target.x(); } })(); } catch (x) { console.log(x.name); }
        try { ({}).x.y; } catch (x) { console.log(x.message); }
        try { let [a] = null; } catch (x) { console.log(x.name); }
        try { for (const z of 5) {} } catch (x) { console.log(x.message); }
        try { new Array(-1); } catch (x) { console.log(x.name, x.message); }
    "#;
    assert_eq!(
        run(src),
        "TypeError m c true true [object Error]\nError Error: x string TypeError: m\ntrue true\nTypeError: Reduce of empty array with no initial value\nCannot read properties of null (reading 'Symbol(Symbol.iterator)')\nTypeError\nCannot read properties of undefined (reading 'y')\nTypeError\n5 is not iterable\nRangeError Invalid array length"
    );
}

#[test]
fn console_exibe_valores() {
    let src = r#"
        console.log([1, 'a', null, undefined, true], { a: { b: { c: { d: 1 } } } });
        console.log(function nomeada() {}, class K {}, Symbol('q'), [[]], {});
        console.log('%s tem %d anos', 'Ana', 30, 'extra');
        const c = { x: 1 }; c.eu = c; console.log(c);
        console.log(new Map0());
        function Map0() { this.a = 1; }
        console.log([undefined, , 3], -0, [-0], 'str', ['str']);
    "#;
    assert_eq!(
        run(src),
        "[ 1, 'a', null, undefined, true ] { a: { b: { c: [Object] } } }\n[Function: nomeada] [class K] Symbol(q) [ [] ] {}\nAna tem 30 anos extra\n{ x: 1, eu: [Circular] }\nMap0 { a: 1 }\n[ undefined, <1 empty item>, 3 ] -0 [ -0 ] str [ 'str' ]"
    );
}

#[test]
fn api_do_embutidor() {
    fn dobro(rt: &mut Runtime, _this: Value, args: &[Value]) -> Result<Value, Value> {
        let n = rt
            .to_f64(args.first().copied().unwrap_or_default())
            .map_err(|e| e.value)?;
        Ok(Value::Number(n * 2.0))
    }
    fn falha(rt: &mut Runtime, _this: Value, _args: &[Value]) -> Result<Value, Value> {
        Err(rt.type_error("falhou no Rust"))
    }
    let mut rt = Runtime::new();
    let g = rt.global();
    rt.define_function(g, "dobro", dobro, 1);
    rt.define_function(g, "falha", falha, 0);
    let v = rt.eval_script("dobro(21)", "api.js").unwrap();
    assert_eq!(v.as_number(), Some(42.0));
    let v = rt
        .eval_script("try { falha() } catch (e) { e.message }", "api.js")
        .unwrap();
    assert_eq!(rt.string_value(v).as_deref(), Some("falhou no Rust"));
    let o = rt.new_object();
    let r = rt.root(o);
    let s = rt.new_string("valor");
    rt.set(o, "campo", s).unwrap();
    rt.set(g, "doRust", o).unwrap();
    rt.gc();
    let v = rt.eval_script("doRust.campo + '!'", "api.js").unwrap();
    assert_eq!(rt.display(v), "valor!");
    let f = rt
        .eval_script("(function (a, b) { return a + b; })", "api.js")
        .unwrap();
    let res = rt
        .call(
            f,
            Value::Undefined,
            &[Value::Number(1.0), Value::Number(2.0)],
        )
        .unwrap();
    assert_eq!(res.as_number(), Some(3.0));
    rt.unroot(r);
    rt.gc();
    let before = rt.heap_stats().objects;
    rt.eval_script(
        "var lixo = []; for (let i = 0; i < 1000; i++) lixo.push({ i }); lixo = null;",
        "api.js",
    )
    .unwrap();
    rt.gc();
    let after = rt.heap_stats().objects;
    assert!(after <= before + 10, "{after} > {before}");
    let e = rt
        .eval_script("throw new SyntaxError('x')", "api.js")
        .unwrap_err();
    assert_eq!(e.name, "SyntaxError");
    let e = rt.eval_script("if (", "api.js").unwrap_err();
    assert_eq!(e.name, "SyntaxError");
}

#[test]
fn lexicos_globais_entre_scripts() {
    let mut rt = Runtime::new();
    rt.eval_script(
        "let a = 1; const b = 2; var c = 3; function d() { return a + b; }",
        "1.js",
    )
    .unwrap();
    let v = rt
        .eval_script("a + b + c + d() + (typeof globalThis.a) .length", "2.js")
        .unwrap();
    assert_eq!(v.as_number(), Some(18.0));
    let v = rt.eval_script("globalThis.c", "3.js").unwrap();
    assert_eq!(v.as_number(), Some(3.0));
    assert!(rt.eval_script("let a = 5;", "4.js").is_err());
}

#[test]
fn gc_coleta_ciclos_e_mantem_vivos() {
    let mut rt = Runtime::new();
    rt.eval_script(
        "var vivo = { nome: 'x' }; (function () { for (let i = 0; i < 5000; i++) { const a = {}; const b = { a }; a.b = b; } })();",
        "gc.js",
    )
    .unwrap();
    let before = rt.heap_stats();
    rt.gc();
    let after = rt.heap_stats();
    assert!(after.objects < before.objects || before.collections > 0);
    let v = rt.eval_script("vivo.nome", "gc.js").unwrap();
    assert_eq!(rt.string_value(v).as_deref(), Some("x"));
    assert!(after.collections >= 1);
}

#[test]
fn estresse_de_gc_com_closures_e_strings() {
    let src = r#"
        function make(n) { const parts = []; for (let i = 0; i < n; i++) parts.push('p' + i); return () => parts.join(''); }
        const fs = []; for (let i = 0; i < 20; i++) fs.push(make(i));
        console.log(fs[19]().length, fs.map(f => f().length).reduce((a, b) => a + b));
        const m = {}; for (let i = 0; i < 100; i++) m['k' + i] = { v: [i, String(i)] };
        console.log(Object.keys(m).length, m.k99.v[1]);
        console.log(JSON.parse(JSON.stringify(m)).k50.v.join());
    "#;
    assert_eq!(run(src), "47 425\n100 99\n50,50");
}

#[test]
fn otimizacoes_preservam_semantica() {
    let src = r#"
        let a = 0, b = 5; const r = [];
        while (a < b) { a++; } r.push(a);
        let c = 0; c++; c--; ++c; r.push(c);
        let s = 'x'; s++; r.push(s);
        const o = { v: 1 }; o.v++; r.push(o.v);
        let x, y = 1; x = y ? (y = 2) : 3; r.push(x, y);
        if ('10' < '9' && 1 == '1' && null == undefined && 1 !== '1') r.push('cmp');
        for (let i = 0, j = 10; i < j; i++, j--) if (i == 3) { r.push(i + j); }
        let n = '5'; n++; r.push(n, typeof n);
        let k = 0; for (;;) { if (!(k < 3)) break; k += 1; } r.push(k);
        function f(p) { let q = p; q++; return q; } r.push(f(1), f('2'));
        console.log(r.join());
    "#;
    assert_eq!(run(src), "5,1,NaN,2,2,2,cmp,10,6,number,3,2,3");
}

#[test]
fn geracional_barreira_e_cordas() {
    // Objetos e ambientes velhos que passam a apontar para jovens (a
    // barreira de escrita precisa lembrá-los), Map/WeakMap velhos, e
    // cordas (concatenações longas) sob coleta em todo ponto seguro.
    let src = r#"
        const velho = { lista: [] }; const mapa = new Map(); const fraco = new WeakMap();
        let capturado = null; const ler = () => capturado;
        const chaves = [];
        for (let i = 0; i < 300; i++) {
            velho['k' + (i % 7)] = { i, s: 'v' + i };
            velho.lista.push({ i });
            mapa.set('m' + (i % 11), [i, { t: 'x' + i }]);
            const k = { i }; chaves.push(k); fraco.set(k, { valor: i * 2 });
            capturado = { ultimo: 'c' + i };
        }
        let s = '';
        for (let i = 0; i < 2000; i++) { s += 'ab' + (i & 7); }
        let t = 'início-';
        for (let i = 0; i < 300; i++) { t = t + 'é' + i; }
        const u = s + t;
        console.log(velho.k3.s, velho.lista.length, velho.lista[299].i, mapa.get('m5')[1].t);
        console.log(fraco.get(chaves[123]).valor, ler().ultimo);
        console.log(s.length, s.slice(0, 7), s.slice(-3), s.indexOf('ab7ab0'));
        console.log(t.length, t.slice(0, 9), t.charCodeAt(7), u.length, u === s + t);
        const o = {}; o[s.slice(0, 300) + 'z'] = 1; console.log(Object.keys(o)[0].length);
    "#;
    assert_eq!(
        run(src),
        "v297 300 299 x291\n246 c299\n6000 ab0ab1a ab7 21\n1097 início-é0 233 7097 true\n301"
    );
}

#[test]
fn with_e_eval_direto() {
    let src = r#"
        let x = 10;
        const obj = { a: 1, b: 2, [Symbol.unscopables]: { b: true } };
        let b = 99;
        with (obj) {
            a = a + x;
            console.log(a, b);
            const fn = () => a + b;
            console.log(fn());
        }
        console.log(obj.a);

        function testeEval(p) {
            let local = 5;
            const r1 = eval("p + local");
            const r2 = eval("'use strict'; var vazou = 1; local + 1");
            const r3 = (function () {
                const eval = (s) => "sombra:" + s;
                return eval("oi");
            })();
            console.log(r1, r2, typeof vazou, r3);
            try {
                eval("throw new Error('boom')");
            } catch (e) {
                console.log(e.message);
            }
        }
        testeEval(7);
        const indirect = eval;
        var gvar = 42;
        console.log(indirect("gvar + 1"));
    "#;
    assert_eq!(
        run(src),
        "11 99\n110\n11\n12 6 undefined sombra:oi\nboom\n43"
    );
}
