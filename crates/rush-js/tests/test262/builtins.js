//- Array copiando ES2023
var a = [3, 1, 2];
assert.compareArray(a.toSorted(), [1, 2, 3]);
assert.compareArray(a.toReversed(), [2, 1, 3]);
assert.compareArray(a.toSpliced(0, 1), [1, 2]);
assert.compareArray(a.with(1, 'x'), [3, 'x', 2]);
assert.compareArray(a, [3, 1, 2]);
assert.compareArray([, 1].toSorted(), [1, undefined]);

//- Array.prototype[Symbol.unscopables]
var u = Array.prototype[Symbol.unscopables];
assert.sameValue(Object.getPrototypeOf(u), null);
assert.sameValue(u.toSorted, true);
assert.sameValue(u.flat, true);

//- Array.from com iterável e array-like
assert.compareArray(Array.from('ab'), ['a', 'b']);
assert.compareArray(Array.from({ length: 2 }, function (_, i) { return i * 2; }), [0, 2]);
assert.compareArray(Array.from(new Map([[1, 2]]).keys()), [1]);

//- Array.prototype.sort estável
var a = [{ k: 1, v: 'a' }, { k: 0, v: 'b' }, { k: 1, v: 'c' }, { k: 0, v: 'd' }];
a.sort(function (x, y) { return x.k - y.k; });
assert.sameValue(a.map(function (x) { return x.v; }).join(''), 'bdac');

//- copyWithin, fill e lastIndexOf
assert.compareArray([1, 2, 3, 4, 5].copyWithin(0, 3), [4, 5, 3, 4, 5]);
assert.compareArray(new Array(3).fill(0), [0, 0, 0]);
assert.sameValue([1, 2, 1].lastIndexOf(1), 2);
assert.sameValue([NaN].includes(NaN), true);
assert.sameValue([NaN].indexOf(NaN), -1);

//- Object.fromEntries e entries
var o = Object.fromEntries(new Map([['a', 1]]));
assert.sameValue(o.a, 1);
assert.compareArray(Object.entries({ x: 1 })[0], ['x', 1]);
assert.compareArray(Object.values('ab'), ['a', 'b']);

//- Object.assign usa getters e setters
var log = [];
var src = { get a() { log.push('get'); return 1; } };
var dst = { set a(v) { log.push('set ' + v); } };
Object.assign(dst, src);
assert.compareArray(log, ['get', 'set 1']);

//- Object.defineProperties e getOwnPropertyDescriptors
var o = Object.defineProperties({}, { a: { value: 1, enumerable: true }, b: { get: function () { return 2; } } });
var d = Object.getOwnPropertyDescriptors(o);
assert.sameValue(d.a.writable, false);
assert.sameValue(typeof d.b.get, 'function');

//- Object.freeze, seal e isFrozen
var o = Object.freeze({ a: 1 });
assert(Object.isFrozen(o));
assert.throws(TypeError, function () { 'use strict'; o.a = 2; });
var s = Object.seal({ a: 1 });
s.a = 2;
assert.sameValue(s.a, 2);
assert(Object.isSealed(s));

//- Error.cause e AggregateError
var e = new Error('m', { cause: 0 });
assert.sameValue(e.cause, 0);
assert(e.hasOwnProperty('cause'));
assert.sameValue(new Error('m', {}).hasOwnProperty('cause'), false);
var ae = new AggregateError(new Set([1]), 'x', { cause: 'c' });
assert.compareArray(ae.errors, [1]);
assert.sameValue(ae.message, 'x');
assert.sameValue(ae.cause, 'c');
assert.sameValue(AggregateError.prototype.name, 'AggregateError');
assert.sameValue(Object.getPrototypeOf(AggregateError), Error);

//- structuredClone
var src = { a: [1, { b: 2 }], d: new Date(5), m: new Map([[1, new Set([2])]]), r: /x/gi };
src.self = src;
var c = structuredClone(src);
assert.notSameValue(c, src);
assert.sameValue(c.self, c);
assert.sameValue(c.a[1].b, 2);
assert.sameValue(c.d.getTime(), 5);
assert(c.m.get(1).has(2));
assert.sameValue(c.r.flags, 'gi');
assert.throws(Error, function () { try { structuredClone(Symbol()); } catch (e) { throw new Error(e.name); } });

//- String ES2022+
assert.sameValue('abc'.at(-1), 'c');
assert.sameValue('a-b-c'.replaceAll('-', '+'), 'a+b+c');
assert.sameValue('x'.padEnd(3, 'ab'), 'xab');
assert.sameValue('\ud800'.isWellFormed(), false);
assert.sameValue('ab'.isWellFormed(), true);
assert.sameValue('\ud800x'.toWellFormed(), '�x');

//- String.prototype.normalize
assert.sameValue('ẛ̣'.normalize('NFC'), 'ẛ̣');
assert.sameValue('ẛ̣'.normalize('NFD'), 'ẛ̣');
assert.sameValue('ẛ̣'.normalize('NFKC'), 'ṩ');
assert.sameValue('ẛ̣'.normalize('NFKD'), 'ṩ');
assert.sameValue('한'.normalize('NFD').length, 3);
assert.sameValue('한'.normalize('NFD').normalize('NFC'), '한');
assert.throws(RangeError, function () { 'a'.normalize('x'); });

//- case mapping especial
assert.sameValue('ǅ'.toLowerCase(), 'ǆ');
assert.sameValue('ﬀ'.toUpperCase(), 'FF');
assert.sameValue('ΑΣ'.toLowerCase(), 'ας');
assert.sameValue('Σ'.toLowerCase(), 'σ');

//- métodos HTML (Annex B)
assert.sameValue('x'.bold(), '<b>x</b>');
assert.sameValue('x'.link('"u"'), '<a href="&quot;u&quot;">x</a>');

//- Number
assert.sameValue((25).toString(36), 'p');
assert.sameValue((0.5).toString(2), '0.1');
assert.sameValue((123.456).toFixed(1), '123.5');
assert.sameValue((1e21).toFixed(2), '1e+21');
assert.sameValue(Number.EPSILON, Math.pow(2, -52));
assert.sameValue(Number('0b101'), 5);
assert.sameValue(Number('  0x1F  '), 31);
assert(isNaN(Number('1_000')));

//- Math
assert.sameValue(Math.sign(-3), -1);
assert.sameValue(Math.cbrt(27), 3);
assert.sameValue(Math.log2(8), 3);
assert.sameValue(Math.expm1(0), 0);
assert.sameValue(Math.imul(0xffffffff, 5), -5);
assert(Object.is(Math.round(-0.4), -0));
assert.sameValue(Math.max(), -Infinity);

//- JSON
assert.sameValue(JSON.stringify({ a: [1, { b: undefined }] }), '{"a":[1,{}]}');
assert.sameValue(JSON.stringify(' \ud800'), '" \\ud800"');
assert.sameValue(JSON.stringify({ a: 1, b: 2 }, ['b']), '{"b":2}');
assert.sameValue(JSON.stringify([1], null, 2), '[\n  1\n]');
assert.sameValue(JSON.parse('[1, {"a": null}]', function (k, v) { return v === null ? 'n' : v; })[1].a, 'n');
assert.throws(SyntaxError, function () { JSON.parse('{a:1}'); });
assert.throws(TypeError, function () { JSON.stringify(1n); });

//- globalThis e funções globais
assert.sameValue(globalThis.Array, Array);
assert.sameValue(encodeURIComponent('ã b'), '%C3%A3%20b');
assert.sameValue(decodeURIComponent('%C3%A3'), 'ã');
assert.throws(URIError, function () { decodeURIComponent('%'); });
assert.sameValue(escape('ã'), '%E3');
assert.sameValue(parseFloat('.5e1'), 5);

//- Symbol
var s = Symbol('d');
assert.sameValue(s.description, 'd');
assert.sameValue(Symbol().description, undefined);
assert.sameValue(Symbol.for('a'), Symbol.for('a'));
assert.sameValue(Symbol.keyFor(s), undefined);
assert.throws(TypeError, function () { new Symbol(); });
assert.throws(TypeError, function () { s + ''; });
assert.sameValue(Object(s) == s, true);
assert.sameValue(typeof Symbol.asyncIterator, 'symbol');

//- Function.prototype.toString de nativas
assert(/\[native code\]/.test(Math.max.toString()));
assert.sameValue((function f(a) { return a; }).toString(), 'function f(a) { return a; }');

//- getters de acessores intrínsecos
verifyProperty(Map.prototype, Symbol.toStringTag, { value: 'Map', writable: false, enumerable: false, configurable: true });
verifyProperty(Promise, 'length', { value: 1, writable: false, enumerable: false, configurable: true });
verifyProperty(Array.prototype, 'toSorted', { writable: true, enumerable: false, configurable: true });
