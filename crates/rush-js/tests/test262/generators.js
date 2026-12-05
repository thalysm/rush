//- next passa valor para yield
function* g() { var a = yield 1; var b = yield a + 1; return a + b; }
var it = g();
assert.sameValue(it.next('x').value, 1);
assert.sameValue(it.next(10).value, 11);
var r = it.next(5);
assert.sameValue(r.value, 15);
assert.sameValue(r.done, true);

//- gerador terminado devolve done
function* g() {}
var it = g();
it.next();
var r = it.next();
assert.sameValue(r.done, true);
assert.sameValue(r.value, undefined);

//- return com finally que faz yield
function* g() { try { yield 1; } finally { yield 2; } }
var it = g();
it.next();
var r = it.return(9);
assert.sameValue(r.value, 2);
assert.sameValue(r.done, false);
r = it.next();
assert.sameValue(r.value, 9);
assert.sameValue(r.done, true);

//- throw em gerador não iniciado encerra
function* g() { yield 1; }
var it = g();
assert.throws(Test262Error, function () { it.throw(new Test262Error()); });
assert.sameValue(it.next().done, true);

//- reentrada é TypeError
var it;
function* g() { it.next(); }
it = g();
assert.throws(TypeError, function () { it.next(); });

//- yield* delega next, throw e return
var log = [];
var inner = {
  [Symbol.iterator]() { return this; },
  next(v) { log.push('next ' + v); return { value: 1, done: false }; },
  return(v) { log.push('return ' + v); return { value: v, done: true }; },
};
function* g() { yield* inner; }
var it = g();
it.next('a');
it.next('b');
it.return('c');
assert.compareArray(log, ['next undefined', 'next b', 'return c']);

//- yield* devolve o valor de retorno
function* a() { yield 1; return 'fim'; }
function* b() { var r = yield* a(); yield r; }
assert.compareArray([...b()], [1, 'fim']);

//- prototype dos geradores
function* g() {}
var GenProto = Object.getPrototypeOf(g);
assert.sameValue(Object.getPrototypeOf(g.prototype), GenProto.prototype);
assert.sameValue(typeof GenProto.prototype.next, 'function');
assert.sameValue(GenProto.prototype[Symbol.toStringTag], 'Generator');
assert.throws(TypeError, function () { new g(); });

//- métodos geradores em classe e objeto
class C { *m() { yield this.x; } constructor() { this.x = 3; } }
assert.sameValue(new C().m().next().value, 3);
var o = { *[Symbol.iterator]() { yield 1; yield 2; } };
assert.compareArray([...o], [1, 2]);

//- spread e desestruturação com geradores
function* g() { yield 1; yield 2; yield 3; }
var [a, , c] = g();
assert.sameValue(a, 1);
assert.sameValue(c, 3);
assert.sameValue(Math.max(...g()), 3);

//- for-of fecha o gerador no break
var closed = false;
function* g() { try { yield 1; yield 2; } finally { closed = true; } }
for (var x of g()) break;
assert.sameValue(closed, true);

//- gerador com argumentos e arguments
function* g(a, b) { yield arguments.length; yield a + b; }
assert.compareArray([...g(1, 2)], [2, 3]);

//- yield como expressão em operadores
function* g() { var x = (yield 1) + (yield 2); yield x; }
var it = g();
it.next();
it.next(10);
assert.sameValue(it.next(20).value, 30);

//- Iterator helpers básicos via gerador
function* nat() { var i = 0; while (true) yield i++; }
var r = [];
for (var v of nat()) { if (v > 3) break; r.push(v); }
assert.compareArray(r, [0, 1, 2, 3]);
