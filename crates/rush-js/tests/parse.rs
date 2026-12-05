//! Testes do parser: construções que aparecem em código real (bundles de
//! webpack, Vite, Next.js) e erros que precisam ser recusados.

use rush_js::ast::*;
use rush_js::{parse_module, parse_script};

fn ok(src: &str) -> Program {
    parse_script(src).unwrap_or_else(|e| panic!("{src:?}: {e}"))
}

fn ok_mod(src: &str) -> Program {
    parse_module(src).unwrap_or_else(|e| panic!("{src:?}: {e}"))
}

fn bad(src: &str) {
    assert!(parse_script(src).is_err(), "deveria falhar: {src:?}");
}

fn first_expr(p: &Program) -> &Expr {
    match &p.body[0].kind {
        StmtKind::Expr(e) => e,
        k => panic!("esperava expressão, veio {k:?}"),
    }
}

#[test]
fn statements() {
    for src in [
        "var a = 1, b; let c = 2; const d = 3;",
        "if (a) b(); else if (c) d(); else { e() }",
        "for (;;) {} for (var i = 0; i < 10; i++) x(i);",
        "for (const k in o) {} for (let [a, b] of m) {} for (x.y of z);",
        "async function f() { for await (const x of y) {} }",
        "while (a) { if (b) break; else continue; }",
        "do x(); while (y) z()",
        "outer: for (;;) { inner: while (1) { break outer; continue inner; } }",
        "switch (x) { case 1: case 2: a(); break; default: b() }",
        "try { a() } catch (e) { b(e) } finally { c() }",
        "try { a() } catch { b() }",
        "try {} catch ({ message }) {}",
        "throw new Error('x')",
        "function f(a, b = 1, ...c) { return a + b }",
        "function* g() { yield 1; yield* h(); const x = yield; }",
        "debugger;",
        "with (o) { x }",
        "label: function f() {}",
        "if (a) function f() {}",
        ";;;",
        "#!/usr/bin/env node\nx()",
        "<!-- comentário html\nx()\n--> fim de linha é comentário",
    ] {
        ok(src);
    }
}

#[test]
fn asi() {
    let p = ok("a = 1\nb = 2\n++c\nd\n(function(){})");
    assert_eq!(p.body.len(), 4, "a=1; b=2; ++c; d(function)");
    let p = ok("function f() { return\n1 }");
    let StmtKind::Func(f) = &p.body[0].kind else {
        panic!()
    };
    let FnBody::Block(b) = &f.body else { panic!() };
    assert!(matches!(b[0].kind, StmtKind::Return(None)));
    ok("x\n++\ny");
    ok("var a = b\n/hi/g.exec(c)");
    bad("a b");
    bad("throw\nx");
}

#[test]
fn expressions_and_precedence() {
    let p = ok("a + b * c ** d ** e - f");
    let ExprKind::Binary(BinOp::Sub, l, _) = &first_expr(&p).kind else {
        panic!()
    };
    assert!(matches!(l.kind, ExprKind::Binary(BinOp::Add, ..)));
    for src in [
        "a ? b : c ? d : e",
        "a ?? b",
        "(a || b) ?? c",
        "a?.b?.[c]?.(d)",
        "a?.b.c()",
        "new a.b.C(1)(2).d",
        "new new X()()",
        "new.target",
        "x = y = z",
        "a ||= b; c &&= d; e ??= f; g **= 2; h >>>= 1",
        "typeof a === 'string' && !b instanceof C",
        "void 0, delete a[b], -(-x), +y, ~z",
        "`a${b}c${`d${e}`}f`",
        "tag`x${y}z`",
        "String.raw`\\unicode`",
        "/[/]+/g.test(s) ? 1 : /x/",
        "a / b / c",
        "x = { a, b: 1, [c]: 2, 'd': 3, 4: 5, get e() {}, set e(v) {}, f() {}, async g() {}, *h() {}, async *i() {}, ...j }",
        "x = { get: 1, set: 2, async: 3, static: 4, new: 5, class: 6 }",
        "x = { get() {}, set() {}, async() {} }",
        "[1, , 2, ...a, ]",
        "1n + 0xffn",
        "import.meta.url",
        "import('./m.js').then(m => m.default)",
        "(-x) ** 2",
        "a in b",
        "a\n?.b",
    ] {
        ok(src);
    }
    bad("-x ** 2");
    bad("a?.b`c`");
}

#[test]
fn arrows_and_destructuring() {
    for src in [
        "x => x * 2",
        "() => {}",
        "(a, b) => a + b",
        "(a = 1, { b, c: [d] }, ...e) => {}",
        "([a, b] = [1, 2]) => a",
        "(a,) => a",
        "async x => await x",
        "async (a, b) => { await a }",
        "async () => {}",
        "f(async function () {}, async () => 1)",
        "a ? (b) => c : (d) => e",
        "x = (a) => (b) => c",
        "({ a, b = 2, ...rest } = obj)",
        "[a, [b, c], ...d] = arr",
        "[a = 1, { b } = {}] = x",
        "({ a: { b: [c] } } = x)",
        "for ({ a, b } of list);",
        "(a) = 1",
        "async\n(x)",
    ] {
        ok(src);
    }
    let p = ok("async (a, b) => a");
    let ExprKind::Arrow(f) = &first_expr(&p).kind else {
        panic!()
    };
    assert!(f.flags.is_async && f.params.len() == 2);
    let p = ok("async(a, b)");
    assert!(matches!(first_expr(&p).kind, ExprKind::Call { .. }));
    bad("(a, b,) + 1");
    ok("(a, b) + 1");
    bad("(...a)");
    bad("({ a() {} } = x)");
    bad("a\n=> 1");
    bad("x = { a = 1 } + 1;\n({ m() {} }) = 1");
}

#[test]
fn classes() {
    for src in [
        "class A {}",
        "class A extends B { constructor() { super(); super.x(); } }",
        "class A { static x = 1; #y = 2; z; static #w; get #v() { return this.#y } }",
        "class A { static { this.x = 1 } }",
        "class A { async *gen() {} static async m() {} get [k]() {} set 'x'(v) {} }",
        "class A { #p() {} has(o) { return #p in o } }",
        "class A { static = 1; get = 2; set = 3; async = 4 }",
        "class A { 'constructor'() {} }",
        "x = class extends (a, b) {}",
        "class A { accessor x = 1 }",
        "class A { a = 1\n b = 2\n ['c'] = 3 }",
    ] {
        ok(src);
    }
    let p = ok("class A extends B { constructor() {} m() {} static s = 1 }");
    let StmtKind::Class(c) = &p.body[0].kind else {
        panic!()
    };
    assert!(c.constructor.as_ref().unwrap().flags.is_derived_constructor);
    assert_eq!(c.members.len(), 2);
}

#[test]
fn modules() {
    for src in [
        "import a from 'a'; import * as b from 'b'; import { c, d as e } from 'c';",
        "import f, { g } from 'g'; import h, * as i from 'h'; import 'side-effect';",
        "import { default as j, 'string name' as k } from 'k';",
        "import json from './x.json' with { type: 'json' };",
        "export const a = 1; export function b() {} export class C {}",
        "export { a, b as c, d as default }; export * from 'm'; export * as ns from 'n';",
        "export { x } from 'y';",
        "export default function () {}",
        "export default class {}",
        "export default async function named() {}",
        "export default a + b;",
        "const x = await fetch(u);",
    ] {
        ok_mod(src);
    }
    assert!(parse_module("with (a) {}").is_err(), "módulo é estrito");
    assert!(parse_script("import a from 'a'").is_err());
}

#[test]
fn strict_mode_and_contextual_keywords() {
    let p = ok("'use strict'; x");
    assert!(p.strict);
    assert!(parse_script("'use strict'; var let = 1").is_err());
    ok("var let = 1, yield = 2, async = 3, of = 4, get = 5, static = 6");
    ok("let\nx = 1");
    ok("var await; await = 1");
    assert!(parse_script("async function f() { var await }").is_err());
    assert!(parse_script("function* g() { var yield }").is_err());
    assert!(parse_script("'use strict'; '\\07'").is_err());
}

#[test]
fn spans() {
    let src = "x = function foo(a) { return a }; y";
    let p = ok(src);
    let ExprKind::Assign { value, .. } = &first_expr(&p).kind else {
        panic!()
    };
    let ExprKind::Function(f) = &value.kind else {
        panic!()
    };
    assert_eq!(
        &src[f.start as usize..f.end as usize],
        "function foo(a) { return a }"
    );
    let src = "z = (a, b) => a + b;";
    let p = ok(src);
    let ExprKind::Assign { value, .. } = &first_expr(&p).kind else {
        panic!()
    };
    let ExprKind::Arrow(f) = &value.kind else {
        panic!()
    };
    assert_eq!(&src[f.start as usize..f.end as usize], "(a, b) => a + b");
}

#[test]
fn error_position() {
    let e = parse_script("let a = 1;\nlet b = ;").unwrap_err();
    assert_eq!((e.line, e.col), (2, 9));
}
