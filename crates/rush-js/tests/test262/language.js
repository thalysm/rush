//- campos privados e estáticos
class C {
  #x = 1;
  static #count = 0;
  static inc() { return ++C.#count; }
  get x() { return this.#x; }
  has(o) { return #x in o; }
  #m() { return 'm'; }
  callM() { return this.#m(); }
}
var c = new C();
assert.sameValue(c.x, 1);
assert.sameValue(C.inc(), 1);
assert.sameValue(c.has(c), true);
assert.sameValue(c.has({}), false);
assert.sameValue(c.callM(), 'm');

//- bloco estático
var log = [];
class C { static { log.push('init'); } static y = log.length; }
assert.sameValue(C.y, 1);

//- encadeamento opcional e coalescência
var o = { a: { b: null } };
assert.sameValue(o?.a?.b?.c, undefined);
assert.sameValue(o.x?.(), undefined);
assert.sameValue(o.a.b ?? 'd', 'd');
assert.sameValue(0 ?? 1, 0);

//- atribuição lógica
var a = null, b = 0, c = 1;
a ??= 5; b ||= 6; c &&= 7;
assert.sameValue(a + b + c, 18);

//- desestruturação com padrões
var { a = 1, b: { c } = { c: 2 }, ...rest } = { x: 3, y: 4 };
assert.sameValue(a + c, 3);
assert.compareArray(Object.keys(rest), ['x', 'y']);

//- spread em objeto preserva ordem e getters
var o = { ...{ b: 1, a: 2 }, c: 3 };
assert.compareArray(Object.keys(o), ['b', 'a', 'c']);

//- template marcado e raw
function tag(s, ...v) { return s.raw.join('|') + v.join(','); }
assert.sameValue(tag`a${1}\n${2}`, 'a|\\n|1,2');

//- label, continue e TDZ
assert.throws(ReferenceError, function () { x; let x = 1; });
var n = 0;
outer: for (var i = 0; i < 3; i++) { for (var j = 0; j < 3; j++) { if (j === 1) continue outer; n++; } }
assert.sameValue(n, 3);

//- closures em laços com let
var fs = [];
for (let i = 0; i < 3; i++) fs.push(function () { return i; });
assert.compareArray(fs.map(function (f) { return f(); }), [0, 1, 2]);

//- getters e super em objetos
var base = { hi() { return 'base'; } };
var o = { __proto__: base, hi() { return super.hi() + '!'; } };
assert.sameValue(o.hi(), 'base!');

//- new.target e classes derivadas
class A { constructor() { this.t = new.target.name; } }
class B extends A {}
assert.sameValue(new B().t, 'B');
assert.throws(ReferenceError, function () { class D extends A { constructor() { this.x = 1; super(); } } new D(); });

//- exponenciação e precedência
assert.sameValue(2 ** 3 ** 2, 512);
assert.sameValue((-2) ** 2, 4);
assert.throws(SyntaxError, function () { new Function('-2 ** 2'); });

//- numeric separators e literais
assert.sameValue(1_000_000, 1e6);
assert.sameValue(0b1010, 10);
assert.sameValue(0o17, 15);
assert.sameValue(.5e1, 5);

//- Function.prototype.toString de classe e flecha
assert.sameValue((() => 1).toString(), '() => 1');
assert.sameValue((class X {}).toString(), 'class X {}');

//- typeof de não declarada e delete
assert.sameValue(typeof naoDeclarada, 'undefined');
var o = { a: 1 };
assert.sameValue(delete o.a, true);
assert.sameValue('a' in o, false);

//- getter de arguments em modo estrito
assert.throws(TypeError, function () { 'use strict'; return arguments.callee; });

//- hashbang e comentários HTML não quebram
assert.sameValue(eval('1 <!-- x\n'), 1);

//- eval indireto usa o escopo global
var gx = 'global';
(function () { var gx = 'local'; assert.sameValue((0, eval)('gx'), 'global'); })();

//- iteração de strings por code point
assert.compareArray([...'a😀b'], ['a', '😀', 'b']);
