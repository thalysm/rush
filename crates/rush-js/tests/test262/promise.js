//- executor roda síncrono
var ran = false;
new Promise(function () { ran = true; });
assert.sameValue(ran, true);

//- resolve só vale uma vez
var p = new Promise(function (res, rej) { res(1); res(2); rej(3); });
p.then(function (v) { assert.sameValue(v, 1); $DONE(); }).catch($DONE);

//- then é assíncrono
var log = [];
Promise.resolve().then(function () { log.push(2); });
log.push(1);
Promise.resolve().then(function () { assert.compareArray(log, [1, 2]); $DONE(); }).catch($DONE);

//- resolver com a própria promise é TypeError
var res;
var p = new Promise(function (r) { res = r; });
res(p);
p.then(function () { $DONE('não'); }, function (e) {
  assert.sameValue(e.constructor, TypeError);
  $DONE();
}).catch($DONE);

//- Promise.resolve devolve a mesma promise
var p = Promise.resolve(1);
assert.sameValue(Promise.resolve(p), p);

//- Promise.all em ordem e rejeição rápida
Promise.all([Promise.resolve(1), 2, new Promise(function (r) { r(3); })]).then(function (v) {
  assert.compareArray(v, [1, 2, 3]);
  return Promise.all([Promise.reject('e'), new Promise(function () {})]);
}).then(function () { $DONE('não'); }, function (e) {
  assert.sameValue(e, 'e');
  $DONE();
}).catch($DONE);

//- Promise.allSettled
Promise.allSettled([Promise.reject(1), 2]).then(function (v) {
  assert.sameValue(v[0].status, 'rejected');
  assert.sameValue(v[0].reason, 1);
  assert.sameValue(v[1].status, 'fulfilled');
  assert.sameValue(v[1].value, 2);
  $DONE();
}).catch($DONE);

//- Promise.any com AggregateError
Promise.any([Promise.reject(1), Promise.reject(2)]).then(function () { $DONE('não'); }, function (e) {
  assert(e instanceof AggregateError);
  assert.compareArray(e.errors, [1, 2]);
  $DONE();
}).catch($DONE);

//- Promise.any vazio rejeita
Promise.any([]).then(function () { $DONE('não'); }, function (e) {
  assert(e instanceof AggregateError);
  $DONE();
}).catch($DONE);

//- Promise.race
Promise.race([new Promise(function () {}), Promise.resolve('r')]).then(function (v) {
  assert.sameValue(v, 'r');
  $DONE();
}).catch($DONE);

//- finally repassa valor e motivo
Promise.resolve(1).finally(function () { return 2; }).then(function (v) {
  assert.sameValue(v, 1);
  return Promise.reject(3).finally(function () {});
}).then(function () { $DONE('não'); }, function (e) {
  assert.sameValue(e, 3);
  $DONE();
}).catch($DONE);

//- withResolvers
var r = Promise.withResolvers();
assert(r.promise instanceof Promise);
r.promise.then(function (v) { assert.sameValue(v, 'ok'); $DONE(); }).catch($DONE);
r.resolve('ok');

//- subclasse de Promise
class P extends Promise {}
var p = P.resolve(1);
assert(p instanceof P);
assert(p.then(function () {}) instanceof P);

//- then com thenable adota o estado
var thenable = { then: function (res) { res('t'); } };
Promise.resolve(thenable).then(function (v) { assert.sameValue(v, 't'); $DONE(); }).catch($DONE);

//- exceção no executor rejeita
new Promise(function () { throw 'x'; }).catch(function (e) {
  assert.sameValue(e, 'x');
  $DONE();
}).catch($DONE);

//- Promise sem new é TypeError
assert.throws(TypeError, function () { Promise(function () {}); });
assert.throws(TypeError, function () { new Promise(1); });

//- ordem de reações registradas
var log = [];
var p = Promise.resolve();
p.then(function () { log.push(1); });
p.then(function () { log.push(2); });
p.then(function () { log.push(3); }).then(function () {
  assert.compareArray(log, [1, 2, 3]);
  $DONE();
}).catch($DONE);

//- queueMicrotask
var log = [];
queueMicrotask(function () { log.push('m'); });
Promise.resolve().then(function () {
  log.push('p');
  assert.compareArray(log, ['m', 'p']);
  $DONE();
}).catch($DONE);
