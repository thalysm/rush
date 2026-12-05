//- get/set sem armadilha repassam ao alvo
var t = { a: 1 };
var p = new Proxy(t, {});
p.b = 2;
assert.sameValue(p.a, 1);
assert.sameValue(t.b, 2);

//- armadilha get recebe receiver
var recv;
var p = new Proxy({}, { get: function (t, k, r) { recv = r; return k; } });
assert.sameValue(p.foo, 'foo');
assert.sameValue(recv, p);
var child = Object.create(p);
child.bar;
assert.sameValue(recv, child);

//- has afeta in e with-less lookups
var p = new Proxy({}, { has: function (t, k) { return k === 'x'; } });
assert('x' in p);
assert.sameValue('y' in p, false);

//- ownKeys afeta Object.keys e for-in
var p = new Proxy({ a: 1, b: 2 }, {
  ownKeys: function () { return ['b', 'a']; },
});
assert.compareArray(Object.keys(p), ['b', 'a']);
var r = [];
for (var k in p) r.push(k);
assert.compareArray(r, ['b', 'a']);

//- ownKeys deve devolver lista válida
var p = new Proxy({}, { ownKeys: function () { return [1]; } });
assert.throws(TypeError, function () { Object.keys(p); });

//- defineProperty e getOwnPropertyDescriptor
var log = [];
var p = new Proxy({}, {
  defineProperty: function (t, k, d) { log.push(k); return Reflect.defineProperty(t, k, d); },
  getOwnPropertyDescriptor: function (t, k) { log.push('gopd ' + k); return Reflect.getOwnPropertyDescriptor(t, k); },
});
Object.defineProperty(p, 'x', { value: 1, configurable: true });
Object.getOwnPropertyDescriptor(p, 'x');
assert.compareArray(log, ['x', 'gopd x']);

//- apply e construct
var p = new Proxy(function () {}, {
  apply: function (t, self, args) { return args.length; },
  construct: function (t, args, nt) { return { n: args[0] }; },
});
assert.sameValue(p(1, 2, 3), 3);
assert.sameValue(new p(7).n, 7);

//- construct deve devolver objeto
var p = new Proxy(function () {}, { construct: function () { return 1; } });
assert.throws(TypeError, function () { new p(); });

//- proxy de não-construtor não é construtor
var p = new Proxy(() => 1, {});
assert.throws(TypeError, function () { new p(); });
assert.sameValue(p(), 1);

//- revogado lança em toda operação
var r = Proxy.revocable({}, {});
r.revoke();
assert.throws(TypeError, function () { r.proxy.x; });
assert.throws(TypeError, function () { r.proxy.x = 1; });
assert.throws(TypeError, function () { 'x' in r.proxy; });
assert.throws(TypeError, function () { Object.keys(r.proxy); });

//- invariante de get em propriedade fixa
var t = {};
Object.defineProperty(t, 'k', { value: 1 });
var p = new Proxy(t, { get: function () { return 2; } });
assert.throws(TypeError, function () { p.k; });

//- invariante de has em propriedade não configurável
var t = {};
Object.defineProperty(t, 'k', { value: 1 });
var p = new Proxy(t, { has: function () { return false; } });
assert.throws(TypeError, function () { 'k' in p; });

//- getPrototypeOf e instanceof
var p = new Proxy({}, { getPrototypeOf: function () { return Array.prototype; } });
assert.sameValue(Object.getPrototypeOf(p), Array.prototype);
assert(p instanceof Array);
assert(Array.prototype.isPrototypeOf(p));

//- setPrototypeOf falso lança em Object.setPrototypeOf
var p = new Proxy({}, { setPrototypeOf: function () { return false; } });
assert.throws(TypeError, function () { Object.setPrototypeOf(p, null); });
assert.sameValue(Reflect.setPrototypeOf(p, null), false);

//- preventExtensions e isExtensible
var p = new Proxy({}, { preventExtensions: function (t) { Object.preventExtensions(t); return true; } });
Object.preventExtensions(p);
assert.sameValue(Object.isExtensible(p), false);

//- Array.isArray atravessa proxy
assert(Array.isArray(new Proxy([], {})));
assert(Array.isArray(new Proxy(new Proxy([], {}), {})));

//- Reflect.ownKeys ordem
var o = { b: 1, 2: 1, a: 1, 1: 1 };
o[Symbol.iterator] = 1;
var k = Reflect.ownKeys(o);
assert.sameValue(k.length, 5);
assert.compareArray(k.slice(0, 4), ['1', '2', 'b', 'a']);
assert.sameValue(typeof k[4], 'symbol');

//- Reflect.get e set com receiver
var o = { get x() { return this.y; }, set x(v) { this.z = v; } };
var r = { y: 'R' };
assert.sameValue(Reflect.get(o, 'x', r), 'R');
Reflect.set(o, 'x', 5, r);
assert.sameValue(r.z, 5);

//- Reflect.construct com newTarget
function A() { this.nt = new.target; }
function B() {}
var o = Reflect.construct(A, [], B);
assert.sameValue(o.nt, B);
assert.sameValue(Object.getPrototypeOf(o), B.prototype);

//- Reflect exige objetos
assert.throws(TypeError, function () { Reflect.get(1, 'a'); });
assert.throws(TypeError, function () { Reflect.ownKeys('s'); });
assert.throws(TypeError, function () { Reflect.apply(1); });

//- Reflect.defineProperty devolve booleano
var o = Object.freeze({});
assert.sameValue(Reflect.defineProperty(o, 'x', { value: 1 }), false);
assert.sameValue(Reflect.defineProperty({}, 'x', { value: 1 }), true);

//- Reflect.deleteProperty e has
var o = { a: 1 };
assert.sameValue(Reflect.deleteProperty(o, 'a'), true);
assert.sameValue(Reflect.has(o, 'a'), false);
assert.sameValue(Reflect.has([], 'length'), true);

//- Reflect toStringTag
assert.sameValue(Reflect[Symbol.toStringTag], 'Reflect');
assert.sameValue(typeof Proxy.prototype, 'undefined');
