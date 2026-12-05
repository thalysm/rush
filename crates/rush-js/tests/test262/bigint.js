//- literais em bases
assert.sameValue(0x10n, 16n);
assert.sameValue(0o10n, 8n);
assert.sameValue(0b10n, 2n);
assert.sameValue(1_000n, 1000n);

//- aritmética
assert.sameValue(7n / 2n, 3n);
assert.sameValue(-7n / 2n, -3n);
assert.sameValue(7n % -2n, 1n);
assert.sameValue(-7n % 2n, -1n);
assert.sameValue(2n ** 10n, 1024n);
assert.sameValue(-(-3n), 3n);

//- divisão por zero
assert.throws(RangeError, function () { 1n / 0n; });
assert.throws(RangeError, function () { 1n % 0n; });
assert.throws(RangeError, function () { 2n ** -1n; });

//- misturar com Number
assert.throws(TypeError, function () { 1n + 1; });
assert.throws(TypeError, function () { 1n * 1.5; });
assert.throws(TypeError, function () { +1n; });
assert.sameValue(1n + '', '1');

//- comparações
assert(1n < 2);
assert(2 > 1n);
assert(1n == 1);
assert(1n == '1');
assert.sameValue(1n === 1, false);
assert(0n < 0.5);
assert.sameValue(1n < NaN, false);
assert(10n ** 30n > 1e29);

//- bits
assert.sameValue(5n & 3n, 1n);
assert.sameValue(5n | 3n, 7n);
assert.sameValue(5n ^ 3n, 6n);
assert.sameValue(~0n, -1n);
assert.sameValue(-5n & 0xffn, 251n);
assert.sameValue(1n << 100n >> 99n, 2n);
assert.sameValue(-1n >> 10n, -1n);
assert.throws(TypeError, function () { 1n >>> 0n; });

//- conversões
assert.sameValue(BigInt('  12  '), 12n);
assert.throws(SyntaxError, function () { BigInt('1.5'); });
assert.throws(SyntaxError, function () { BigInt('12n'); });
assert.sameValue(BigInt(true), 1n);
assert.throws(TypeError, function () { BigInt(undefined); });
assert.throws(TypeError, function () { BigInt(Symbol()); });
assert.throws(RangeError, function () { BigInt(0.5); });
assert.sameValue(BigInt(Number.MAX_SAFE_INTEGER), 9007199254740991n);
assert.sameValue(Number(2n ** 64n), 18446744073709552000);
assert.sameValue(parseInt('12n'), 12);

//- asIntN e asUintN
assert.sameValue(BigInt.asIntN(8, 128n), -128n);
assert.sameValue(BigInt.asIntN(8, 127n), 127n);
assert.sameValue(BigInt.asUintN(8, -1n), 255n);
assert.sameValue(BigInt.asUintN(64, -1n), 18446744073709551615n);
assert.sameValue(BigInt.asIntN(0, 5n), 0n);

//- toString em bases
assert.sameValue((255n).toString(16), 'ff');
assert.sameValue((-255n).toString(2), '-11111111');
assert.sameValue((2n ** 70n).toString(36), '6x5kxtvuwilukg');
assert.throws(RangeError, function () { 1n.toString(1); });

//- typeof, Object e chaves
assert.sameValue(typeof Object(1n), 'object');
assert.sameValue(Object(1n).valueOf(), 1n);
var o = {};
o[1n] = 'a';
assert.sameValue(o['1'], 'a');
assert.throws(TypeError, function () { new BigInt(1); });

//- BigInt em Map e Set
var s = new Set([1n, 1n, 1]);
assert.sameValue(s.size, 2);
var m = new Map([[2n ** 80n, 'x']]);
assert.sameValue(m.get(2n ** 80n), 'x');

//- truthiness e operadores lógicos
assert.sameValue(!0n, true);
assert.sameValue(!!1n, true);
assert.sameValue(0n || 'x', 'x');

//- incremento e atribuição composta
var x = 1n;
x++;
x += 2n;
x *= 3n;
assert.sameValue(x, 12n);

//- multiplicação grande
var a = 2n ** 128n - 1n;
assert.sameValue(a * a, 115792089237316195423570985008687907852589419931798687112530834793049593217025n);
assert.sameValue((a * a) / a, a);
