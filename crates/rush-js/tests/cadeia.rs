//! Buscas de propriedade guardadas (shapes e protótipos) dão a mesma resposta
//! que subir a cadeia a cada vez.

use rush_js::Runtime;

fn eval(src: &str) -> String {
    let mut rt = Runtime::new();
    match rt.eval_script(src, "t.js") {
        Ok(v) => rt.to_rust_string(v).unwrap_or_default(),
        Err(e) => panic!("{}: {}", e.name, e.message),
    }
}

/// Mudanças sorteadas em qualquer ponto de uma hierarquia: leitura e escrita
/// pelo caminho rápido contra a subida feita à mão.
#[test]
fn remembered_lookups_follow_every_change() {
    let out = eval(
        r#"
        let seed = 11;
        const rnd = n => (seed = (seed * 1103515245 + 12345) & 0x7fffffff, (seed >> 12) % n);
        const keys = 'a b c d e f g h length'.split(' ');
        const read = [o => o.a, o => o.b, o => o.c, o => o.d, o => o.e, o => o.f,
            o => o.g, o => o.h, o => o.length];
        const write = [(o, v) => { o.a = v }, (o, v) => { o.b = v }, (o, v) => { o.c = v },
            (o, v) => { o.d = v }, (o, v) => { o.e = v }, (o, v) => { o.f = v },
            (o, v) => { o.g = v }, (o, v) => { o.h = v }, (o, v) => { o.length = v }];
        const find = (o, k) => {
            for (; o; o = Object.getPrototypeOf(o)) {
                const d = Object.getOwnPropertyDescriptor(o, k);
                if (d) return d;
            }
        };
        const make = () => {
            const top = [Object.prototype, null, [], new Uint8Array(2)][rnd(9) % 4];
            const chain = [Object.create(top)];
            for (let i = 0; i < 4; i++) chain.push(Object.create(chain[i]));
            for (const o of chain) for (let i = 0; i < rnd(9); i++) o['x' + rnd(30)] = i;
            return chain;
        };
        let chain = make(), n = 0, hits = 0, sets = 0;
        for (let step = 0; step < 60000; step++) {
            const o = chain[rnd(chain.length)], i = rnd(keys.length), k = keys[i];
            switch (rnd(40)) {
                case 0: chain = make(); break;
                case 1: delete o[k]; break;
                case 2: Object.defineProperty(o, k, { value: ++n, writable: rnd(2) == 0,
                    configurable: true }); break;
                case 3: { const v = ++n;
                    Object.defineProperty(o, k, { get: () => v,
                        set: rnd(2) ? function (x) { this.y = x } : undefined,
                        configurable: true }); break; }
                case 4: { const at = rnd(chain.length);
                    Object.setPrototypeOf(chain[chain.length - 1], chain[at] ===
                        chain[chain.length - 1] ? Object.prototype : chain[at]); break; }
                case 5: for (let j = 0; j < 40; j++) o['z' + j] = j; break;
                case 6: for (let j = 0; j < 40; j++) delete o['z' + j]; break;
                case 7: case 8: case 9: {
                    const d = find(o, k), v = ++n;
                    if (o instanceof Uint8Array || k === 'length') break;
                    write[i](o, v);
                    const can = !d || (d.set ? false : 'value' in d && d.writable);
                    const own = Object.getOwnPropertyDescriptor(o, k);
                    if (can !== !!(own && own.value === v)) throw Error(`escrita ${k} passo ${step}`);
                    if (d && d.set && o.y !== v) throw Error(`setter ${k} passo ${step}`);
                    sets++;
                    break;
                }
                default: {
                    const d = find(o, k);
                    const tried = f => { try { return f() } catch (e) { return e.name } };
                    const want = tried(() => d && ('value' in d ? d.value : d.get.call(o)));
                    const got = tried(() => read[i](o));
                    if (got !== want) throw Error(`leitura ${k} passo ${step}: ${got} e não ${want}`);
                    if (got !== undefined) hits++;
                }
            }
        }
        hits > 5000 && sets > 2000 ? 'ok' : `pouco: ${hits} ${sets}`
        "#,
    );
    assert_eq!(out, "ok");
}

/// Métodos de classe trocados depois de chamados.
#[test]
fn deep_methods_can_be_replaced() {
    let out = eval(
        "class A { m() { return 1 } get g() { return this.k } } class B extends A {} \
         class C extends B {} class D extends C { constructor() { super(); this.k = 7 } } \
         const d = new D, f = () => d.m() + ',' + d.g + ',' + d.nada; const r = [f(), f()]; \
         B.prototype.m = () => 2; r.push(f()); C.prototype.nada = 3; r.push(f()); \
         delete B.prototype.m; r.push(f()); Object.setPrototypeOf(B.prototype, { m: () => 9 }); \
         r.push(f()); r.join(' ')",
    );
    assert_eq!(
        out,
        "1,7,undefined 1,7,undefined 2,7,undefined 2,7,3 1,7,3 9,undefined,3"
    );
}

/// O protótipo muda pelos atalhos: o sítio que já sabe criar a propriedade e
/// a troca de atributos num objeto que já é dicionário.
#[test]
fn shortcuts_that_change_a_prototype_are_seen() {
    let out = eval(
        "class K { constructor(p) { return p } } class F extends K { q = 1 } \
         const add = p => new F(p), get = o => o.q, r = []; \
         for (let i = 0; i < 4; i++) { const p = {}, o = Object.create(Object.create(p)); \
           r.push(get(o), get(o)); add(p); r.push(get(o)); } \
         const p = { a: 1, b: 2 }, o = Object.create(Object.create(p)); delete p.b; \
         const a = o => o.a, w = (o, v) => { o.a = v }; r.push(a(o), a(o)); \
         Object.defineProperty(p, 'a', { writable: false }); w(o, 9); r.push(a(o)); \
         Object.defineProperty(p, 'a', { get: () => 5 }); r.push(a(o), a(o)); r.join()",
    );
    assert_eq!(out, ",,1,,,1,,,1,,,1,1,1,1,5,5");
}
