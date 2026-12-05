//- Map mantém ordem de inserção
var m = new Map();
m.set('b', 1).set('a', 2).set('b', 3);
assert.compareArray([...m.keys()], ['b', 'a']);
assert.sameValue(m.get('b'), 3);

//- Map usa SameValueZero
var m = new Map();
m.set(NaN, 1);
m.set(-0, 2);
assert.sameValue(m.get(NaN), 1);
assert.sameValue(m.get(0), 2);
assert(Object.is([...m.keys()][1], 0));

//- Map com chaves objeto
var k = {};
var m = new Map([[k, 'v']]);
assert.sameValue(m.get(k), 'v');
assert.sameValue(m.get({}), undefined);

//- Map forEach e entries
var m = new Map([[1, 'a'], [2, 'b']]);
var r = [];
m.forEach(function (v, k, map) { r.push(k + v); assert.sameValue(map, m); });
assert.compareArray(r, ['1a', '2b']);
assert.compareArray([...m.entries()][1], [2, 'b']);

//- delete durante iteração
var m = new Map([[1, 1], [2, 2], [3, 3]]);
var seen = [];
for (var [k] of m) { seen.push(k); m.delete(2); }
assert.compareArray(seen, [1, 3]);

//- clear durante iteração termina
var s = new Set([1, 2, 3]);
var seen = [];
for (var v of s) { seen.push(v); s.clear(); }
assert.compareArray(seen, [1]);

//- Map construtor usa set sobrescrito
var calls = 0;
class M extends Map { set(k, v) { calls++; return super.set(k, v); } }
new M([[1, 2], [3, 4]]);
assert.sameValue(calls, 2);

//- Map sem new é TypeError
assert.throws(TypeError, function () { Map(); });
assert.throws(TypeError, function () { Map.prototype.get.call({}, 1); });

//- size é getter
var d = Object.getOwnPropertyDescriptor(Map.prototype, 'size');
assert.sameValue(typeof d.get, 'function');
assert.sameValue(d.set, undefined);

//- Set básico
var s = new Set([1, 1, '1', NaN, NaN]);
assert.sameValue(s.size, 3);
assert(s.has(NaN));
assert.sameValue(s.add(2), s);
assert.compareArray([...s.entries()][0], [1, 1]);
assert.sameValue(Set.prototype.keys, Set.prototype.values);

//- métodos de conjunto ES2025
var a = new Set([1, 2, 3]), b = new Set([2, 3, 4]);
assert.compareArray([...a.union(b)], [1, 2, 3, 4]);
assert.compareArray([...a.intersection(b)], [2, 3]);
assert.compareArray([...a.difference(b)], [1]);
assert.compareArray([...a.symmetricDifference(b)], [1, 4]);
assert.sameValue(a.isSubsetOf(new Set([1, 2, 3, 4])), true);
assert.sameValue(a.isSupersetOf(new Set([1])), true);
assert.sameValue(a.isDisjointFrom(new Set([9])), true);

//- métodos de conjunto aceitam set-like
var like = { size: 1, has: function (v) { return v === 1; }, keys: function () { return [1][Symbol.iterator](); } };
assert.compareArray([...new Set([1, 2]).intersection(like)], [1]);

//- WeakMap
var wm = new WeakMap();
var k = {};
wm.set(k, 1);
assert.sameValue(wm.get(k), 1);
assert(wm.has(k));
assert(wm.delete(k));
assert.sameValue(wm.has(k), false);
assert.throws(TypeError, function () { wm.set('x', 1); });

//- WeakMap aceita símbolos não registrados
var wm = new WeakMap();
var s = Symbol('s');
wm.set(s, 1);
assert.sameValue(wm.get(s), 1);
assert.throws(TypeError, function () { wm.set(Symbol.for('r'), 1); });

//- WeakSet
var ws = new WeakSet();
var o = {};
ws.add(o);
assert(ws.has(o));
assert.throws(TypeError, function () { ws.add(1); });

//- WeakRef e FinalizationRegistry
var o = {};
var w = new WeakRef(o);
assert.sameValue(w.deref(), o);
assert.sameValue(WeakRef.prototype[Symbol.toStringTag], 'WeakRef');
var fr = new FinalizationRegistry(function () {});
var token = {};
fr.register({}, 'x', token);
assert.sameValue(fr.unregister(token), true);
assert.sameValue(fr.unregister(token), false);
assert.throws(TypeError, function () { fr.register(o, o); });

//- Map.groupBy e Object.groupBy
var g = Map.groupBy([1, 2, 3, 4], function (x) { return x % 2; });
assert.compareArray(g.get(0), [2, 4]);
var o = Object.groupBy(['aa', 'b'], function (s) { return s.length; });
assert.compareArray(o[2], ['aa']);
assert.sameValue(Object.getPrototypeOf(o), null);

//- iteradores de Map têm toStringTag
var it = new Map().entries();
assert.sameValue(it[Symbol.toStringTag], 'Map Iterator');
assert.sameValue(new Set().values()[Symbol.toStringTag], 'Set Iterator');
assert.sameValue(it[Symbol.iterator](), it);
