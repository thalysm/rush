// Harness mínimo no estilo do test262 (assert.js, sta.js, doneprintHandle.js,
// compareArray.js), reescrito para o subconjunto do rush-js.
function Test262Error(message) {
  this.message = message || '';
}
Test262Error.prototype.toString = function () {
  return 'Test262Error: ' + this.message;
};

function __show(v) {
  try {
    if (typeof v === 'string') return '"' + v + '"';
    if (typeof v === 'symbol') return v.toString();
    if (Object.is(v, -0)) return '-0';
    return String(v);
  } catch (e) {
    return '<valor>';
  }
}

function assert(cond, message) {
  if (cond !== true) throw new Test262Error(message || 'esperava true, veio ' + __show(cond));
}
assert.sameValue = function (actual, expected, message) {
  if (!Object.is(actual, expected)) {
    throw new Test262Error((message ? message + ': ' : '') + 'esperava ' + __show(expected) + ', veio ' + __show(actual));
  }
};
assert.notSameValue = function (actual, unexpected, message) {
  if (Object.is(actual, unexpected)) {
    throw new Test262Error((message ? message + ': ' : '') + 'não esperava ' + __show(actual));
  }
};
assert.throws = function (C, fn, message) {
  try {
    fn();
  } catch (e) {
    if (e === null || typeof e !== 'object' || e.constructor !== C) {
      throw new Test262Error((message ? message + ': ' : '') + 'esperava ' + C.name + ', veio ' + __show(e && e.constructor && e.constructor.name));
    }
    return;
  }
  throw new Test262Error((message ? message + ': ' : '') + 'esperava ' + C.name + ', nada lançado');
};
assert.compareArray = function (a, b, message) {
  var ok = a.length === b.length;
  for (var i = 0; ok && i < a.length; i++) ok = Object.is(a[i], b[i]);
  if (!ok) throw new Test262Error((message ? message + ': ' : '') + 'esperava [' + [].map.call(b, __show) + '], veio [' + [].map.call(a, __show) + ']');
};
assert.deepEqual = function (a, b, message) {
  var sa = JSON.stringify(a), sb = JSON.stringify(b);
  if (sa !== sb) throw new Test262Error((message ? message + ': ' : '') + 'esperava ' + sb + ', veio ' + sa);
};

function verifyProperty(obj, name, desc) {
  var d = Object.getOwnPropertyDescriptor(obj, name);
  assert(d !== undefined, 'propriedade ' + String(name) + ' ausente');
  for (var k of ['value', 'writable', 'enumerable', 'configurable']) {
    if (k in desc) assert.sameValue(d[k], desc[k], String(name) + '.' + k);
  }
}

var __done = undefined;
function $DONE(err) {
  __done = err === undefined ? 'ok' : 'erro: ' + __show(err && err.message !== undefined ? err.message : err);
}
function asyncTest(fn) {
  fn().then(function () { $DONE(); }, $DONE);
}

// Host do test262: `$262.createRealm()` → outro realm (global próprio).
var $262 = {
  createRealm: function () {
    var r = __createRealm();
    return { global: r[0], evalScript: r[1] };
  }
};
