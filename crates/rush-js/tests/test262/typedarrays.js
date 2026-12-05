//- conversões por tipo
assert.sameValue(new Int8Array([200])[0], -56);
assert.sameValue(new Uint8Array([-1])[0], 255);
assert.sameValue(new Uint8ClampedArray([1.5, 2.5, -1, 300])[0], 2);
assert.compareArray(Array.from(new Uint8ClampedArray([1.5, 2.5, -1, 300])), [2, 2, 0, 255]);
assert.sameValue(new Int16Array([40000])[0], -25536);
assert.sameValue(new Uint32Array([-1])[0], 4294967295);
assert.sameValue(new Float32Array([0.1])[0], 0.10000000149011612);
assert(isNaN(new Float64Array([NaN])[0]));

//- BYTES_PER_ELEMENT
assert.sameValue(Int8Array.BYTES_PER_ELEMENT, 1);
assert.sameValue(Float64Array.BYTES_PER_ELEMENT, 8);
assert.sameValue(new Int32Array(1).BYTES_PER_ELEMENT, 4);

//- visões compartilham buffer
var buf = new ArrayBuffer(8);
var a = new Uint8Array(buf);
var b = new Uint32Array(buf, 4, 1);
b[0] = 0x01020304;
assert.sameValue(a[4], 4);
assert.sameValue(b.byteOffset, 4);
assert.sameValue(b.byteLength, 4);
assert.sameValue(b.buffer, buf);

//- offset desalinhado é RangeError
assert.throws(RangeError, function () { new Uint32Array(new ArrayBuffer(8), 1); });
assert.throws(RangeError, function () { new Uint32Array(new ArrayBuffer(7)); });

//- índices fora do intervalo são ignorados
var a = new Uint8Array(2);
a[2] = 5;
a[-1] = 5;
a['1.5'] = 5;
assert.sameValue(a[2], undefined);
assert.sameValue(a.length, 2);
assert.sameValue(Object.keys(a).length, 2);
assert.sameValue(a.hasOwnProperty('-1'), false);

//- set de array e de typed array
var a = new Uint8Array(5);
a.set([1, 2], 1);
a.set(new Uint8Array([9]), 4);
assert.compareArray(Array.from(a), [0, 1, 2, 0, 9]);
assert.throws(RangeError, function () { a.set([1, 2], 4); });

//- subarray compartilha, slice copia
var a = new Uint8Array([1, 2, 3, 4]);
var s = a.subarray(1, 3);
var c = a.slice(1, 3);
a[1] = 9;
assert.sameValue(s[0], 9);
assert.sameValue(c[0], 2);

//- métodos herdados de %TypedArray%
var a = new Int16Array([3, -1, 2]);
assert.sameValue(a.join('|'), '3|-1|2');
assert.sameValue(a.indexOf(2), 2);
assert.sameValue(a.includes(-1), true);
assert.sameValue(a.find(function (x) { return x < 0; }), -1);
assert.sameValue(a.reduce(function (s, x) { return s + x; }), 4);
assert.compareArray(Array.from(a.filter(function (x) { return x > 0; })), [3, 2]);
assert.compareArray(Array.from(a.sort()), [-1, 2, 3]);
assert.sameValue(a.at(-1), 3);

//- sort numérico, não lexicográfico
var a = new Float64Array([10, 9, 1, -0, 0, NaN]);
a.sort();
assert.sameValue(a[0], 1 / -Infinity * 0 === 0 ? a[0] : a[0]);
assert(Object.is(a[0], -0));
assert(isNaN(a[5]));
assert.sameValue(a[4], 10);

//- %TypedArray% abstrato
var TA = Object.getPrototypeOf(Int8Array);
assert.throws(TypeError, function () { new TA(); });
assert.sameValue(TA.prototype[Symbol.toStringTag], undefined);
assert.sameValue(new Int8Array(0)[Symbol.toStringTag], 'Int8Array');
assert.sameValue(Object.getPrototypeOf(Int8Array.prototype), TA.prototype);

//- from e of
assert.compareArray(Array.from(Uint8Array.from([1, 2], function (x) { return x * 2; })), [2, 4]);
assert.compareArray(Array.from(Int8Array.of(1, -1)), [1, -1]);
assert.compareArray(Array.from(Uint8Array.from(new Set([5]))), [5]);

//- iteração
var r = [];
for (var v of new Uint8Array([7, 8])) r.push(v);
assert.compareArray(r, [7, 8]);
assert.compareArray([...new Uint8Array([1, 2]).keys()], [0, 1]);

//- DataView endianness
var dv = new DataView(new ArrayBuffer(8));
dv.setFloat64(0, Math.PI);
assert.sameValue(dv.getFloat64(0), Math.PI);
dv.setInt16(0, -2, true);
assert.sameValue(dv.getUint8(0), 254);
assert.sameValue(dv.getUint8(1), 255);
dv.setBigInt64(0, -1n);
assert.sameValue(dv.getBigUint64(0), 18446744073709551615n);
assert.throws(RangeError, function () { dv.getInt32(6); });

//- ArrayBuffer slice e resize
var b = new ArrayBuffer(4, { maxByteLength: 16 });
assert.sameValue(b.resizable, true);
assert.sameValue(b.maxByteLength, 16);
b.resize(8);
assert.sameValue(b.byteLength, 8);
assert.throws(RangeError, function () { b.resize(17); });
assert.sameValue(new ArrayBuffer(10).slice(-4, -1).byteLength, 3);

//- buffer desanexado
var b = new ArrayBuffer(4);
var a = new Uint8Array(b);
var c = b.transfer(8);
assert.sameValue(b.detached, true);
assert.sameValue(a.length, 0);
assert.sameValue(c.byteLength, 8);
assert.throws(TypeError, function () { b.slice(0); });

//- BigInt64Array exige BigInt
var a = new BigInt64Array(1);
a[0] = 5n;
assert.sameValue(a[0], 5n);
assert.throws(TypeError, function () { a[0] = 1; });
assert.throws(TypeError, function () { new BigInt64Array([1]); });

//- construtores exigem new
assert.throws(TypeError, function () { Uint8Array(1); });
assert.throws(TypeError, function () { ArrayBuffer(1); });

//- length negativo
assert.throws(RangeError, function () { new Uint8Array(-1); });
assert.throws(RangeError, function () { new ArrayBuffer(-1); });

//- typed array de array-like e iterável
assert.compareArray(Array.from(new Uint8Array({ length: 2, 0: 1, 1: 2 })), [1, 2]);
assert.compareArray(Array.from(new Uint8Array(new Set([3, 4]))), [3, 4]);

//- toSorted, toReversed e with
var a = new Uint8Array([3, 1, 2]);
assert.compareArray(Array.from(a.toSorted()), [1, 2, 3]);
assert.compareArray(Array.from(a.toReversed()), [2, 1, 3]);
assert.compareArray(Array.from(a.with(0, 9)), [9, 1, 2]);
assert.throws(RangeError, function () { a.with(3, 0); });
assert.compareArray(Array.from(a), [3, 1, 2]);
