//- realms têm intrínsecos próprios
var other = $262.createRealm();
var G = other.global;
assert.notSameValue(G, this);
assert.notSameValue(G.Array, Array);
assert.notSameValue(G.Object, Object);
assert.notSameValue(G.Function, Function);
assert.notSameValue(G.Array.prototype, Array.prototype);
assert.notSameValue(G.String.prototype.slice, String.prototype.slice);
assert.sameValue(typeof G.String, 'function');
assert.sameValue(G.globalThis, G);
assert.sameValue(Object.getPrototypeOf(G.Object.prototype), null);

//- Array.isArray, instanceof e toString entre realms
var other = $262.createRealm();
var a = other.evalScript('[1, 2, 3]');
assert.sameValue(Array.isArray(a), true);
assert.sameValue(a instanceof Array, false);
assert.sameValue(a instanceof other.global.Array, true);
assert.sameValue(Object.getPrototypeOf(a), other.global.Array.prototype);
assert.sameValue(Object.prototype.toString.call(a), '[object Array]');
assert.sameValue(JSON.stringify(a), '[1,2,3]');

//- funções criam objetos no próprio realm, mesmo chamadas de fora
var other = $262.createRealm();
var G = other.global;
var mk = other.evalScript('(function () { return [{}, [], function () {}, /x/]; })');
var r = mk();
assert.sameValue(Object.getPrototypeOf(r), G.Array.prototype);
assert.sameValue(Object.getPrototypeOf(r[0]), G.Object.prototype);
assert.sameValue(Object.getPrototypeOf(r[1]), G.Array.prototype);
assert.sameValue(Object.getPrototypeOf(r[2]), G.Function.prototype);
assert.sameValue(Object.getPrototypeOf(r[3]), G.RegExp.prototype);
assert.sameValue(Object.getPrototypeOf(new G.Array(2)), G.Array.prototype);
assert.sameValue(Object.getPrototypeOf(G.Object()), G.Object.prototype);
assert.sameValue(Object.getPrototypeOf(G.Function('return []')()), G.Array.prototype);
// e o realm de volta: objetos daqui continuam daqui
assert.sameValue(Object.getPrototypeOf([]), Array.prototype);
assert.sameValue(Object.getPrototypeOf({}), Object.prototype);

//- erros dos nativos de outro realm são daquele realm
var other = $262.createRealm();
var G = other.global;
var e;
try { G.JSON.parse('{'); } catch (x) { e = x; }
assert.sameValue(e instanceof G.SyntaxError, true);
assert.sameValue(e instanceof SyntaxError, false);
try { G.Array.prototype.map.call([1], 5); } catch (x) { e = x; }
assert.sameValue(e instanceof G.TypeError, true);
var thrower = other.evalScript('(function () { null.x; })');
try { thrower(); } catch (x) { e = x; }
assert.sameValue(e instanceof G.TypeError, true);
// depois da exceção o realm atual voltou a ser este
assert.sameValue(Object.getPrototypeOf([]), Array.prototype);
try { null.x; } catch (x) { e = x; }
assert.sameValue(e instanceof TypeError, true);

//- variáveis globais isoladas por realm
var other = $262.createRealm();
other.evalScript('var gx = 1; let gy = 2; function gf() { return gy; }');
assert.sameValue(typeof gx, 'undefined');
assert.sameValue(other.global.gx, 1);
assert.sameValue(other.evalScript('gy'), 2);
assert.sameValue(other.global.gf(), 2);
assert.throws(ReferenceError, function () { gy; });
globalThis.gy = 'daqui';
assert.sameValue(gy, 'daqui');
assert.sameValue(other.global.gf(), 2);
assert.sameValue(other.evalScript('typeof $262'), 'undefined');

//- this padrão de função sloppy é o global do realm dela
var other = $262.createRealm();
var f = other.evalScript('(function () { return this; })');
assert.sameValue(f(), other.global);
assert.sameValue(f.call(undefined), other.global);

//- símbolos bem conhecidos e Symbol.for são compartilhados
var other = $262.createRealm();
var G = other.global;
assert.sameValue(G.Symbol.iterator, Symbol.iterator);
assert.sameValue(G.Symbol.for('rush'), Symbol.for('rush'));
var it = other.evalScript('[7, 8]')[Symbol.iterator]();
assert.sameValue(it.next().value, 7);

//- geradores de outro realm, iterados daqui
var other = $262.createRealm();
var G = other.global;
var gen = other.evalScript('(function* () { yield []; yield {}; })');
var g = gen();
var s1 = g.next();
assert.sameValue(Object.getPrototypeOf(s1), G.Object.prototype);
assert.sameValue(Object.getPrototypeOf(s1.value), G.Array.prototype);
assert.sameValue(Object.getPrototypeOf([]), Array.prototype);
var s2 = g.next();
assert.sameValue(Object.getPrototypeOf(s2.value), G.Object.prototype);
assert.sameValue(Object.getPrototypeOf({}), Object.prototype);
var n = 0;
for (var v of gen()) n++;
assert.sameValue(n, 2);

//- callbacks de outro realm em nativos daqui
var other = $262.createRealm();
var G = other.global;
var cb = other.evalScript('(function (x) { return { v: x }; })');
var out = [1, 2].map(cb);
assert.sameValue(Object.getPrototypeOf(out), Array.prototype);
assert.sameValue(Object.getPrototypeOf(out[0]), G.Object.prototype);
assert.sameValue(out[1].v, 2);
var sorted = other.evalScript('[3, 1, 2]').sort(function (a, b) { return a - b; });
assert.sameValue(sorted.join(), '1,2,3');

//- eval direto em outro realm
var other = $262.createRealm();
var G = other.global;
var f = other.evalScript('(function () { var loc = 5; return [eval("[]"), eval("loc")]; })');
var r = f();
assert.sameValue(Object.getPrototypeOf(r[0]), G.Array.prototype);
assert.sameValue(r[1], 5);
assert.sameValue(Object.getPrototypeOf(G.eval('({})')), G.Object.prototype);

//- classes entre realms
var other = $262.createRealm();
var G = other.global;
var C = other.evalScript('(class { constructor() { this.a = []; } m() { return {}; } })');
var c = new C();
assert.sameValue(Object.getPrototypeOf(c.a), G.Array.prototype);
assert.sameValue(Object.getPrototypeOf(c.m()), G.Object.prototype);
class D extends C { n() { return []; } }
var d = new D();
assert.sameValue(Object.getPrototypeOf(d.n()), Array.prototype);
assert.sameValue(d instanceof C, true);

//- async de outro realm
var other = $262.createRealm();
var G = other.global;
var af = other.evalScript('(async function (p) { var v = await p; return [v]; })');
var p = af(Promise.resolve(4));
assert.sameValue(p instanceof G.Promise, true);
p.then(function (r) {
  assert.sameValue(Object.getPrototypeOf(r), G.Array.prototype);
  assert.sameValue(r[0], 4);
  assert.sameValue(Object.getPrototypeOf([]), Array.prototype);
}).then($DONE, $DONE);

//- vários realms independentes
var a = $262.createRealm(), b = $262.createRealm();
assert.notSameValue(a.global.Array, b.global.Array);
a.evalScript('var q = "a"');
b.evalScript('var q = "b"');
assert.sameValue(a.global.q, 'a');
assert.sameValue(b.global.q, 'b');
var fa = a.evalScript('(function (f) { return [f(), []]; })');
var fb = b.evalScript('(function () { return []; })');
var r = fa(fb);
assert.sameValue(Object.getPrototypeOf(r), a.global.Array.prototype);
assert.sameValue(Object.getPrototypeOf(r[0]), b.global.Array.prototype);
assert.sameValue(Object.getPrototypeOf(r[1]), a.global.Array.prototype);
