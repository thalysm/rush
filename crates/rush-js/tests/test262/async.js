//- await valor simples
asyncTest(async function () {
  assert.sameValue(await 5, 5);
  assert.sameValue(await Promise.resolve(6), 6);
});

//- exceção vira rejeição
async function f() { throw new Test262Error('x'); }
var p = f();
assert(p instanceof Promise);
p.then(function () { $DONE('não devia cumprir'); }, function (e) {
  assert.sameValue(e.message, 'x');
  $DONE();
}).catch($DONE);

//- await em try/catch/finally
asyncTest(async function () {
  var log = [];
  try {
    log.push(1);
    await Promise.reject(2);
  } catch (e) {
    log.push(e);
    await null;
  } finally {
    log.push(3);
  }
  assert.compareArray(log, [1, 2, 3]);
});

//- ordem: await antes de then encadeado
var log = [];
async function f() { log.push('a'); await undefined; log.push('c'); }
f();
log.push('b');
Promise.resolve().then(function () {
  log.push('d');
}).then(function () {
  assert.compareArray(log, ['a', 'b', 'c', 'd']);
  $DONE();
}).catch($DONE);

//- funções async: flechas, métodos e classes
asyncTest(async function () {
  var a = async (x) => x * 2;
  var o = { async m() { return this.v; }, v: 4 };
  class C { static async s() { return 'S'; } }
  assert.sameValue(await a(2), 4);
  assert.sameValue(await o.m(), 4);
  assert.sameValue(await C.s(), 'S');
});

//- await de thenable
asyncTest(async function () {
  var t = { then(res) { res(42); } };
  assert.sameValue(await t, 42);
});

//- gerador async: next devolve promises
async function* g() { yield 1; yield 2; }
var it = g();
var p = it.next();
assert(p instanceof Promise);
p.then(function (r) {
  assert.sameValue(r.value, 1);
  assert.sameValue(r.done, false);
  $DONE();
}).catch($DONE);

//- gerador async: yield aguarda promise
asyncTest(async function () {
  async function* g() { yield Promise.resolve('v'); }
  var r = await g().next();
  assert.sameValue(r.value, 'v');
});

//- for await com iterável síncrono de promises
asyncTest(async function () {
  var r = [];
  for await (var x of [Promise.resolve(1), 2, Promise.resolve(3)]) r.push(x);
  assert.compareArray(r, [1, 2, 3]);
});

//- for await com break chama return
asyncTest(async function () {
  var closed = false;
  async function* g() { try { yield 1; yield 2; } finally { closed = true; } }
  for await (var x of g()) break;
  assert.sameValue(closed, true);
});

//- gerador async: yield* de outro gerador async
asyncTest(async function () {
  async function* a() { yield 1; yield 2; return 'r'; }
  async function* b() { var v = yield* a(); yield v; }
  var out = [];
  for await (var x of b()) out.push(x);
  assert.compareArray(out, [1, 2, 'r']);
});

//- gerador async: return aguarda o valor
asyncTest(async function () {
  async function* g() { yield 1; }
  var it = g();
  var r = await it.return(Promise.resolve(7));
  assert.sameValue(r.value, 7);
  assert.sameValue(r.done, true);
});

//- protótipo de AsyncGenerator
async function* g() {}
assert.sameValue(Object.getPrototypeOf(g.prototype)[Symbol.toStringTag], 'AsyncGenerator');
assert.sameValue(typeof g.prototype[Symbol.asyncIterator], 'function');

//- await em parâmetros padrão não é permitido
assert.throws(SyntaxError, function () { new Function('async function f(a = await 1) {}'); });

//- Symbol.toStringTag de AsyncFunction
async function f() {}
assert.sameValue(Object.getOwnPropertySymbols(f).length, 0);
assert.sameValue(Object.getPrototypeOf(f)[Symbol.toStringTag], 'AsyncFunction');
