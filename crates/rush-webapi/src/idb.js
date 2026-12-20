  // ================================================== IndexedDB 3.0
  // O motor (rush-storage) vive no processo do navegador: guarda os
  // registros por origem no perfil, agenda as transações entre abas e
  // persiste com registro de escrita atômico. Aqui ficam os objetos da API,
  // as chaves (codificadas em bytes com a ordem da especificação), os
  // caminhos de chave e o clone estruturado dos valores.
  if (HAS_PLATFORM) (function () {
    var hasDV = typeof G.DataView === 'function';
    // ------------------------------------------------------------ chaves
    function isBufferSource(v) {
      return typeof G.ArrayBuffer === 'function' && (v instanceof ArrayBuffer || ArrayBuffer.isView(v));
    }
    function bufferBytes(v) {
      if (v instanceof ArrayBuffer) return new Uint8Array(v);
      return new Uint8Array(v.buffer, v.byteOffset, v.byteLength);
    }
    // "Convert a value to a key" (§ 7.1). `undefined` = inválido.
    function valueToKey(v, seen) {
      if (typeof v === 'number') return v !== v ? undefined : v;
      if (typeof v === 'string') return v;
      if (v instanceof Date) {
        var t = v.getTime();
        return t !== t ? undefined : new Date(t);
      }
      if (isBufferSource(v)) {
        var b = bufferBytes(v);
        var c = new Uint8Array(b.length);
        c.set(b);
        return c.buffer;
      }
      if (Array.isArray(v)) {
        seen = seen || [];
        if (seen.indexOf(v) >= 0) return undefined;
        seen.push(v);
        var len = v.length, out = [];
        for (var i = 0; i < len; i++) {
          if (!Object.prototype.hasOwnProperty.call(v, i)) { seen.pop(); return undefined; }
          var k = valueToKey(v[i], seen);
          if (k === undefined) { seen.pop(); return undefined; }
          out.push(k);
        }
        seen.pop();
        return out;
      }
      return undefined;
    }
    function dataErr(msg) { return new DOMException(msg, 'DataError'); }
    function keyOrThrow(v, what) {
      var k = valueToKey(v);
      if (k === undefined) throw dataErr("Failed to execute '" + what + "': The parameter is not a valid key.");
      return k;
    }
    var numBuf = hasDV ? new DataView(new ArrayBuffer(8)) : null;
    function pushNumber(out, tag, n) {
      if (n === 0) n = 0;
      numBuf.setFloat64(0, n);
      out.push(tag);
      var neg = numBuf.getUint8(0) & 0x80;
      for (var i = 0; i < 8; i++) {
        var b = numBuf.getUint8(i);
        out.push(neg ? (~b) & 0xff : (i === 0 ? b | 0x80 : b));
      }
    }
    function pushEsc(out, b) {
      out.push(b);
      if (b === 0) out.push(0xff);
    }
    function encodeInto(out, k) {
      if (typeof k === 'number') { pushNumber(out, 0x10, k); return; }
      if (k instanceof Date) { pushNumber(out, 0x20, k.getTime()); return; }
      if (typeof k === 'string') {
        out.push(0x30);
        for (var i = 0; i < k.length; i++) {
          var u = k.charCodeAt(i);
          pushEsc(out, u >> 8);
          pushEsc(out, u & 0xff);
        }
        out.push(0);
        return;
      }
      if (k instanceof ArrayBuffer) {
        var b = new Uint8Array(k);
        out.push(0x40);
        for (var j = 0; j < b.length; j++) pushEsc(out, b[j]);
        out.push(0);
        return;
      }
      out.push(0x50);
      for (var a = 0; a < k.length; a++) encodeInto(out, k[a]);
      out.push(0);
    }
    function encodeKey(k) {
      var out = [];
      encodeInto(out, k);
      return new Uint8Array(out);
    }
    function decodeKey(bytes) {
      var pos = 0;
      function num() {
        var neg = !(bytes[pos] & 0x80);
        for (var i = 0; i < 8; i++) {
          var b = bytes[pos + i];
          numBuf.setUint8(i, neg ? (~b) & 0xff : (i === 0 ? b & 0x7f : b));
        }
        pos += 8;
        return numBuf.getFloat64(0);
      }
      function escaped() {
        var out = [];
        for (;;) {
          var b = bytes[pos++];
          if (b === 0) {
            if (bytes[pos] === 0xff) { pos++; out.push(0); continue; }
            return out;
          }
          if (b === undefined) return out;
          out.push(b);
        }
      }
      function one() {
        var tag = bytes[pos++];
        if (tag === 0x10) return num();
        if (tag === 0x20) return new Date(num());
        if (tag === 0x30) {
          var e = escaped(), s = '';
          for (var i = 0; i + 1 < e.length; i += 2) s += String.fromCharCode((e[i] << 8) | e[i + 1]);
          return s;
        }
        if (tag === 0x40) return new Uint8Array(escaped()).buffer;
        var arr = [];
        while (pos < bytes.length && bytes[pos] !== 0) arr.push(one());
        pos++;
        return arr;
      }
      return one();
    }
    function cmpBytes(a, b) {
      var n = Math.min(a.length, b.length);
      for (var i = 0; i < n; i++) if (a[i] !== b[i]) return a[i] < b[i] ? -1 : 1;
      return a.length === b.length ? 0 : (a.length < b.length ? -1 : 1);
    }
    function cmpKeys(a, b) { return cmpBytes(encodeKey(a), encodeKey(b)); }

    // ------------------------------------------------------- IDBKeyRange
    var IDBKeyRange = iface('IDBKeyRange');
    function makeRange(lower, upper, lo, uo) {
      var r = Object.create(IDBKeyRange.prototype);
      priv.set(r, { kind: 'range', lower: lower, upper: upper, lowerOpen: !!lo, upperOpen: !!uo });
      return r;
    }
    ['lower', 'upper', 'lowerOpen', 'upperOpen'].forEach(function (k) {
      getter(IDBKeyRange.prototype, k, function () { return privOf(this, 'range')[k]; });
    });
    def(IDBKeyRange.prototype, 'includes', function (key) {
      var r = privOf(this, 'range');
      if (arguments.length < 1) throw new TypeError("Failed to execute 'includes' on 'IDBKeyRange': 1 argument required, but only 0 present.");
      var k = keyOrThrow(key, 'includes');
      if (r.lower !== undefined) {
        var c = cmpKeys(r.lower, k);
        if (c > 0 || (c === 0 && r.lowerOpen)) return false;
      }
      if (r.upper !== undefined) {
        var d = cmpKeys(r.upper, k);
        if (d < 0 || (d === 0 && r.upperOpen)) return false;
      }
      return true;
    });
    IDBKeyRange.only = function (v) { var k = keyOrThrow(v, 'only'); return makeRange(k, k, false, false); };
    IDBKeyRange.lowerBound = function (v, open) { return makeRange(keyOrThrow(v, 'lowerBound'), undefined, open, true); };
    IDBKeyRange.upperBound = function (v, open) { return makeRange(undefined, keyOrThrow(v, 'upperBound'), true, open); };
    IDBKeyRange.bound = function (a, b, lo, uo) {
      var l = keyOrThrow(a, 'bound'), u = keyOrThrow(b, 'bound');
      var c = cmpKeys(l, u);
      if (c > 0 || (c === 0 && (lo || uo))) throw dataErr("Failed to execute 'bound' on 'IDBKeyRange': The lower key is greater than the upper key.");
      return makeRange(l, u, lo, uo);
    };
    function isRange(v) { var p = v && typeof v === 'object' ? priv.get(v) : null; return !!p && p.kind === 'range'; }
    // "Convert a value to a key range" → PVal [lower, upper, lo, uo].
    function rangeArg(v, nullDisallowed, what) {
      if (isRange(v)) {
        var r = priv.get(v);
        return [r.lower === undefined ? null : encodeKey(r.lower), r.upper === undefined ? null : encodeKey(r.upper), r.lowerOpen, r.upperOpen];
      }
      if (v === undefined || v === null) {
        if (nullDisallowed) throw dataErr("Failed to execute '" + what + "': No key or key range specified.");
        return [null, null, false, false];
      }
      var k = encodeKey(keyOrThrow(v, what));
      return [k, k, false, false];
    }

    // ---------------------------------------------------- caminhos de chave
    var IDENT = /^[A-Za-z_$\u00aa-\uffff][\w$\u00aa-\uffff]*$/;
    function validPathString(p) {
      if (p === '') return true;
      var parts = p.split('.');
      for (var i = 0; i < parts.length; i++) if (!IDENT.test(parts[i])) return false;
      return true;
    }
    function normalizePath(kp) {
      if (kp === null || kp === undefined) return null;
      if (Array.isArray(kp)) {
        if (!kp.length) return undefined;
        var out = [];
        for (var i = 0; i < kp.length; i++) {
          var s = String(kp[i]);
          if (!validPathString(s)) return undefined;
          out.push(s);
        }
        return out;
      }
      kp = String(kp);
      return validPathString(kp) ? kp : undefined;
    }
    var FAIL = {};
    function evalPathString(v, p) {
      if (p === '') return v;
      var parts = p.split('.');
      for (var i = 0; i < parts.length; i++) {
        var id = parts[i];
        if (typeof v === 'string' && id === 'length') v = v.length;
        else if (Array.isArray(v) && id === 'length') v = v.length;
        else if (G.Blob && v instanceof G.Blob && (id === 'size' || id === 'type')) v = v[id];
        else if (G.File && v instanceof G.File && (id === 'name' || id === 'lastModified')) v = v[id];
        else if (v !== null && typeof v === 'object') {
          if (!(id in v)) return FAIL;
          v = v[id];
        } else return FAIL;
        if (v === undefined) return FAIL;
      }
      return v;
    }
    function evalPath(v, kp) {
      if (Array.isArray(kp)) {
        var out = [];
        for (var i = 0; i < kp.length; i++) {
          var r = evalPathString(v, kp[i]);
          if (r === FAIL) return FAIL;
          out.push(r);
        }
        return out;
      }
      return evalPathString(v, kp);
    }
    function keyFromValue(v, kp, multi) {
      var r = evalPath(v, kp);
      if (r === FAIL) return FAIL;
      if (multi && Array.isArray(r)) {
        var enc = [];
        for (var i = 0; i < r.length; i++) {
          var k = valueToKey(r[i]);
          if (k === undefined) continue;
          var e = encodeKey(k), dup = false;
          for (var j = 0; j < enc.length && !dup; j++) dup = cmpBytes(enc[j], e) === 0;
          if (!dup) enc.push(e);
        }
        return enc;
      }
      var key = valueToKey(r);
      return key === undefined ? FAIL : [encodeKey(key)];
    }
    // Um valor clonado aceita a chave gerada no caminho?
    function canInject(v, kp) {
      var parts = kp.split('.');
      for (var i = 0; i < parts.length - 1; i++) {
        if (v === null || typeof v !== 'object') return false;
        if (!(parts[i] in v)) return true;
        v = v[parts[i]];
      }
      return v !== null && typeof v === 'object';
    }
    function inject(v, kp, key) {
      var parts = kp.split('.');
      for (var i = 0; i < parts.length - 1; i++) {
        if (!(parts[i] in v)) def2(v, parts[i], {});
        v = v[parts[i]];
      }
      def2(v, parts[parts.length - 1], key);
    }
    function def2(o, k, v) { Object.defineProperty(o, k, { value: v, writable: true, enumerable: true, configurable: true }); }
    function packValue(v) { return N.packText(JSON.stringify(v)); }
    function unpackValue(bytes) { return bytes == null ? undefined : deserialize(N.unpackText(bytes)); }

    // ------------------------------------------------------- DOMStringList
    var DOMStringList = G.DOMStringList;
    if (!DOMStringList) {
      DOMStringList = iface('DOMStringList');
      methods(DOMStringList.prototype, {
        item: function (i) { var l = privOf(this, 'dsl').list; i = i >>> 0; return i < l.length ? l[i] : null; },
        contains: function (s) { return privOf(this, 'dsl').list.indexOf(String(s)) >= 0; }
      });
      getter(DOMStringList.prototype, 'length', function () { return privOf(this, 'dsl').list.length; });
      if (G.Symbol && Symbol.iterator) def(DOMStringList.prototype, Symbol.iterator, function () { return privOf(this, 'dsl').list.slice()[Symbol.iterator](); });
    }
    function stringList(arr) {
      var l = Object.create(DOMStringList.prototype);
      arr = arr.slice().sort(function (a, b) { return a < b ? -1 : a > b ? 1 : 0; });
      priv.set(l, { kind: 'dsl', list: arr });
      for (var i = 0; i < arr.length; i++) Object.defineProperty(l, i, { value: arr[i], enumerable: true });
      return l;
    }

    // ------------------------------------------------------------ eventos
    var IDBVersionChangeEvent = eventClass('IDBVersionChangeEvent', Event, { oldVersion: 0, newVersion: null, dataLoss: 'none' });
    function fire(target, type, bubbles, cancelable) {
      return dispatch(target, trusted(Event, type, { bubbles: !!bubbles, cancelable: !!cancelable }));
    }
    function fireVC(target, type, oldV, newV) {
      return dispatch(target, trusted(IDBVersionChangeEvent, type, { oldVersion: oldV, newVersion: newV }));
    }
    function err(name, msg) { return new DOMException(msg, name); }
    function inactiveErr(what) {
      return err('TransactionInactiveError', "Failed to execute '" + what + "': The transaction is not active.");
    }

    // ------------------------------------------------------------ IDBRequest
    var IDBRequest = iface('IDBRequest', Object.create(ETP));
    var IDBOpenDBRequest = iface('IDBOpenDBRequest', Object.create(IDBRequest.prototype));
    function newRequest(C, source, tx) {
      var r = Object.create(C.prototype);
      priv.set(r, { kind: 'req', done: false, result: undefined, error: null, source: source, tx: tx });
      def(r, '_parentTarget', tx || null);
      return r;
    }
    function reqState(r) { return privOf(r, 'req'); }
    getter(IDBRequest.prototype, 'result', function () {
      var p = reqState(this);
      if (!p.done) throw err('InvalidStateError', "Failed to read the 'result' property from 'IDBRequest': The request has not finished.");
      return p.result;
    });
    getter(IDBRequest.prototype, 'error', function () {
      var p = reqState(this);
      if (!p.done) throw err('InvalidStateError', "Failed to read the 'error' property from 'IDBRequest': The request has not finished.");
      return p.error;
    });
    getter(IDBRequest.prototype, 'source', function () { return reqState(this).source; });
    getter(IDBRequest.prototype, 'transaction', function () { return reqState(this).tx; });
    getter(IDBRequest.prototype, 'readyState', function () { return reqState(this).done ? 'done' : 'pending'; });
    defineHandler(IDBRequest.prototype, 'success');
    defineHandler(IDBRequest.prototype, 'error');
    defineHandler(IDBOpenDBRequest.prototype, 'blocked');
    defineHandler(IDBOpenDBRequest.prototype, 'upgradeneeded');

    // --------------------------------------------------------- transações
    var IDBTransaction = iface('IDBTransaction', Object.create(ETP));
    var nextTx = 1;
    function txState(t) { return privOf(t, 'tx'); }
    function newTx(db, names, mode, durability) {
      var t = Object.create(IDBTransaction.prototype);
      var s = {
        kind: 'tx', id: nextTx++, db: db, names: names, mode: mode, durability: durability,
        state: 'active', pending: 0, requests: [], stores: Object.create(null), error: null,
        commitSent: false, upgrade: null
      };
      priv.set(t, s);
      def(t, '_parentTarget', db);
      priv.get(db).txs.push(t);
      deactivateLater(t);
      return t;
    }
    // A transação fica ativa até o fim da tarefa (e das microtarefas)
    // que a criou ou que recebeu o evento de um pedido.
    function deactivateLater(t) {
      N.postTask(function () {
        var s = priv.get(t);
        if (s.state === 'active') s.state = 'inactive';
        maybeCommit(t);
      });
    }
    function maybeCommit(t) {
      var s = priv.get(t);
      if (s.state !== 'inactive' || s.pending > 0 || s.commitSent) return;
      commitTx(t);
    }
    function commitTx(t) {
      var s = priv.get(t);
      s.commitSent = true;
      s.state = 'committing';
      pcall('idb.commit', [s.id], function (e) {
        if (s.state === 'finished') return;
        if (e != null) { abortTx(t, platformError(e), true); return; }
        finishTx(t);
        fire(t, 'complete', false, false);
        if (s.upgrade) s.upgrade.done(null);
      });
    }
    function finishTx(t) {
      var s = priv.get(t);
      s.state = 'finished';
      var txs = priv.get(s.db).txs;
      var i = txs.indexOf(t);
      if (i >= 0) txs.splice(i, 1);
      maybeClose(s.db);
    }
    function abortTx(t, error, remoteDone) {
      var s = priv.get(t);
      if (s.state === 'finished') return;
      var wasUpgrade = s.upgrade;
      if (!remoteDone) pcall('idb.abort', [s.id]);
      s.error = error || null;
      var reqs = s.requests;
      s.requests = [];
      finishTx(t);
      if (wasUpgrade) {
        // O esquema volta ao de antes da atualização.
        var d = priv.get(s.db);
        d.version = wasUpgrade.oldVersion;
        d.schema = wasUpgrade.oldSchema;
        Object.keys(s.stores).forEach(function (n) {
          var st = priv.get(s.stores[n]);
          if (st && st.created) st.deleted = true;
        });
      }
      reqs.forEach(function (r) {
        var p = priv.get(r);
        if (p.done) return;
        p.done = true; p.result = undefined; p.error = err('AbortError', 'The transaction was aborted, so the request cannot be fulfilled.');
        fire(r, 'error', true, true);
      });
      fire(t, 'abort', true, false);
      if (wasUpgrade) wasUpgrade.done(err('AbortError', 'Version change transaction was aborted in upgradeneeded event handler.'));
    }
    // Manda um pedido do motor e cuida do ciclo de vida do IDBRequest.
    function submit(t, source, op, args, map, request) {
      var s = priv.get(t);
      var r = request || newRequest(IDBRequest, source, t);
      var p = priv.get(r);
      p.done = false;
      s.requests.push(r);
      s.pending++;
      pcall('idb.req', [s.id, op].concat(args), function (e, v) {
        s.pending--;
        var i = s.requests.indexOf(r);
        if (i >= 0) s.requests.splice(i, 1);
        if (s.state === 'finished') return;
        var error = null, result;
        if (e != null) error = platformError(e);
        else {
          try { result = map ? map(v) : v; } catch (x) { error = x; }
        }
        p.done = true;
        if (!s.commitSent) s.state = 'active';
        if (error) {
          p.result = undefined; p.error = error;
          var before = listenerErrors;
          var ok = fire(r, 'error', true, true);
          if (s.state !== 'finished') {
            if (ok || listenerErrors !== before) abortTx(t, error);
          }
        } else {
          p.result = result; p.error = null;
          var b2 = listenerErrors;
          fire(r, 'success', false, false);
          if (s.state !== 'finished' && listenerErrors !== b2) abortTx(t, err('AbortError', 'Uncaught exception in event handler.'));
        }
        if (s.state === 'active') deactivateLater(t);
      });
      return r;
    }
    getter(IDBTransaction.prototype, 'objectStoreNames', function () {
      var s = txState(this);
      if (s.mode === 'versionchange') return stringList(Object.keys(priv.get(s.db).schema));
      return stringList(s.names);
    });
    getter(IDBTransaction.prototype, 'mode', function () { return txState(this).mode; });
    getter(IDBTransaction.prototype, 'durability', function () { return txState(this).durability; });
    getter(IDBTransaction.prototype, 'db', function () { return txState(this).db; });
    getter(IDBTransaction.prototype, 'error', function () { return txState(this).error; });
    ['abort', 'complete', 'error'].forEach(function (t) { defineHandler(IDBTransaction.prototype, t); });
    methods(IDBTransaction.prototype, {
      objectStore: function (name) {
        var s = txState(this);
        if (arguments.length < 1) throw new TypeError("Failed to execute 'objectStore' on 'IDBTransaction': 1 argument required, but only 0 present.");
        name = String(name);
        if (s.state === 'finished') throw err('InvalidStateError', "Failed to execute 'objectStore' on 'IDBTransaction': The transaction has finished.");
        var schema = priv.get(s.db).schema;
        if ((s.mode !== 'versionchange' && s.names.indexOf(name) < 0) || !schema[name]) {
          throw err('NotFoundError', "Failed to execute 'objectStore' on 'IDBTransaction': The specified object store was not found.");
        }
        var st = s.stores[name];
        if (!st || priv.get(st).deleted) st = s.stores[name] = newStore(this, name);
        return st;
      },
      abort: function () {
        var s = txState(this);
        if (s.state === 'finished' || s.state === 'committing') throw err('InvalidStateError', "Failed to execute 'abort' on 'IDBTransaction': The transaction has finished.");
        abortTx(this, null);
      },
      commit: function () {
        var s = txState(this);
        if (s.state !== 'active') throw err('InvalidStateError', "Failed to execute 'commit' on 'IDBTransaction': The transaction is not active.");
        commitTx(this);
      }
    });

    // ------------------------------------------------------- IDBObjectStore
    var IDBObjectStore = iface('IDBObjectStore');
    function newStore(t, name) {
      var o = Object.create(IDBObjectStore.prototype);
      priv.set(o, { kind: 'store', tx: t, name: name, deleted: false, created: false, indexes: Object.create(null) });
      return o;
    }
    function storeOf(o, what) {
      var p = privOf(o, 'store');
      var tx = priv.get(p.tx);
      var schema = priv.get(tx.db).schema[p.name];
      if (p.deleted || !schema) throw err('InvalidStateError', "Failed to execute '" + what + "' on 'IDBObjectStore': The object store has been deleted.");
      return { p: p, tx: tx, t: p.tx, schema: schema };
    }
    function needActive(tx, what) {
      if (tx.state !== 'active') throw inactiveErr(what);
    }
    function needWrite(tx, what) {
      if (tx.mode === 'readonly') throw err('ReadOnlyError', "Failed to execute '" + what + "': The transaction is read-only.");
    }
    getter(IDBObjectStore.prototype, 'name', function () { return privOf(this, 'store').name; }, function (v) {
      var c = storeOf(this, 'name');
      v = String(v);
      if (c.tx.mode !== 'versionchange') throw err('InvalidStateError', "Failed to set the 'name' property on 'IDBObjectStore': The database is not running a version change transaction.");
      needActive(c.tx, 'name');
      if (v === c.p.name) return;
      var schema = priv.get(c.tx.db).schema;
      if (schema[v]) throw err('ConstraintError', "Failed to set the 'name' property on 'IDBObjectStore': An object store with the specified name already exists.");
      schema[v] = schema[c.p.name];
      delete schema[c.p.name];
      delete c.tx.stores[c.p.name];
      c.tx.stores[v] = this;
      submit(c.t, this, 'renameStore', [c.p.name, v]);
      c.p.name = v;
    });
    getter(IDBObjectStore.prototype, 'keyPath', function () {
      var kp = storeOf(this, 'keyPath').schema.keyPath;
      return Array.isArray(kp) ? kp.slice() : kp;
    });
    getter(IDBObjectStore.prototype, 'autoIncrement', function () { return storeOf(this, 'autoIncrement').schema.autoInc; });
    getter(IDBObjectStore.prototype, 'transaction', function () { return privOf(this, 'store').tx; });
    getter(IDBObjectStore.prototype, 'indexNames', function () {
      return stringList(Object.keys(storeOf(this, 'indexNames').schema.indexes));
    });
    function indexKeysFor(schema, value) {
      var out = [];
      Object.keys(schema.indexes).forEach(function (n) {
        var ix = schema.indexes[n];
        var ks = keyFromValue(value, ix.keyPath, ix.multi);
        out.push([n, ks === FAIL ? [] : ks]);
      });
      return out;
    }
    var tokenSeq = 0;
    function storePut(self, value, key, noOverwrite, what, request) {
      var c = storeOf(self, what);
      needActive(c.tx, what);
      needWrite(c.tx, what);
      var schema = c.schema, kp = schema.keyPath, k = null;
      if (kp !== null && key !== undefined) throw dataErr("Failed to execute '" + what + "' on 'IDBObjectStore': The object store uses in-line keys and the key parameter was provided.");
      if (kp === null && key === undefined && !schema.autoInc) throw dataErr("Failed to execute '" + what + "' on 'IDBObjectStore': The object store uses out-of-line keys and has no key generator and the key parameter was not provided.");
      if (key !== undefined) k = keyOrThrow(key, what);
      var tree = serializeTree(value);
      var clone = deserializeTree(tree);
      var token = null;
      if (kp !== null) {
        var r = evalPath(clone, kp);
        if (r !== FAIL) {
          k = valueToKey(r);
          if (k === undefined) throw dataErr("Failed to execute '" + what + "' on 'IDBObjectStore': Evaluating the object store's key path yielded a value that is not a valid key.");
        } else if (!schema.autoInc) {
          throw dataErr("Failed to execute '" + what + "' on 'IDBObjectStore': Evaluating the object store's key path did not yield a value.");
        } else if (!canInject(clone, kp)) {
          throw dataErr("Failed to execute '" + what + "' on 'IDBObjectStore': A generated key could not be inserted into the value.");
        } else {
          token = '\u0001rush-idb-key-' + (++tokenSeq) + '-' + Math.random().toString(36).slice(2) + '\u0001';
          inject(clone, kp, token);
          tree = serializeTree(clone);
        }
      }
      var ikeys = indexKeysFor(schema, clone);
      var bytes = N.packText(JSON.stringify(tree));
      return submit(c.t, self, 'put', [c.p.name, k === null ? null : encodeKey(k), bytes, ikeys, !!noOverwrite,
        token === null ? null : JSON.stringify(token)], decodeKey, request);
    }
    function sourceArgs(c, ix) { return [c.p.name, ix === undefined ? null : ix]; }
    function readOp(self, c, ix, op, range, map) {
      return submit(c.t, self, op, sourceArgs(c, ix).concat([range, null]), map);
    }
    function countArg(v, what) {
      if (v === undefined) return undefined;
      var n = Number(v);
      if (!(n >= 0) || n > 4294967295 || n !== Math.floor(n)) throw new TypeError("Failed to execute '" + what + "': Value is outside the 'unsigned long' value range.");
      return n === 0 ? undefined : n;
    }
    function getAllArgs(query, count, what) {
      // IndexedDB 3.0: getAll(options) com query/count/direction.
      if (query !== null && typeof query === 'object' && !isRange(query) && !Array.isArray(query) && !(query instanceof Date) && !isBufferSource(query) &&
          ('query' in query || 'count' in query || 'direction' in query)) {
        return { range: rangeArg(query.query, false, what), count: countArg(query.count, what), dir: query.direction === undefined ? 'next' : String(query.direction) };
      }
      return { range: rangeArg(query, false, what), count: countArg(count, what), dir: 'next' };
    }
    function valuesOf(list) { return list.map(unpackValue); }
    function keysOf(list) { return list.map(decodeKey); }
    function storeRead(self, op, ix, args, what) {
      var c = ix === undefined ? storeOf(self, what) : indexOf(self, what);
      needActive(c.tx, what);
      var name = ix === undefined ? undefined : c.ix;
      var store = ix === undefined ? c : c.store;
      switch (op) {
        case 'get': return readOp(self, store, name, 'get', rangeArg(args[0], true, what), unpackValue);
        case 'getKey': return readOp(self, store, name, 'getKey', rangeArg(args[0], true, what), function (v) { return v == null ? undefined : decodeKey(v); });
        case 'count': return readOp(self, store, name, 'count', rangeArg(args[0], false, what));
        case 'getAll':
        case 'getAllKeys': {
          var a = getAllArgs(args[0], args[1], what);
          if (DIRS.indexOf(a.dir) < 0) throw new TypeError("Failed to execute '" + what + "': The provided value '" + a.dir + "' is not a valid enum value of type IDBCursorDirection.");
          return submit(store.t, self, op, sourceArgs(store, name).concat([a.range, a.count === undefined ? null : a.count, a.dir]),
            op === 'getAll' ? valuesOf : keysOf);
        }
      }
    }
    methods(IDBObjectStore.prototype, {
      put: function (value, key) {
        if (arguments.length < 1) throw new TypeError("Failed to execute 'put' on 'IDBObjectStore': 1 argument required, but only 0 present.");
        return storePut(this, value, key, false, 'put');
      },
      add: function (value, key) {
        if (arguments.length < 1) throw new TypeError("Failed to execute 'add' on 'IDBObjectStore': 1 argument required, but only 0 present.");
        return storePut(this, value, key, true, 'add');
      },
      delete: function (query) {
        var c = storeOf(this, 'delete');
        needActive(c.tx, 'delete');
        needWrite(c.tx, 'delete');
        return submit(c.t, this, 'delete', [c.p.name, rangeArg(query, true, 'delete')], function () { return undefined; });
      },
      clear: function () {
        var c = storeOf(this, 'clear');
        needActive(c.tx, 'clear');
        needWrite(c.tx, 'clear');
        return submit(c.t, this, 'clear', [c.p.name], function () { return undefined; });
      },
      get: function (q) { return storeRead(this, 'get', undefined, [q], 'get'); },
      getKey: function (q) { return storeRead(this, 'getKey', undefined, [q], 'getKey'); },
      getAll: function (q, n) { return storeRead(this, 'getAll', undefined, [q, n], 'getAll'); },
      getAllKeys: function (q, n) { return storeRead(this, 'getAllKeys', undefined, [q, n], 'getAllKeys'); },
      count: function (q) { return storeRead(this, 'count', undefined, [q], 'count'); },
      openCursor: function (q, dir) { return openCursor(this, undefined, q, dir, false); },
      openKeyCursor: function (q, dir) { return openCursor(this, undefined, q, dir, true); },
      index: function (name) {
        var c = storeOf(this, 'index');
        if (c.tx.state === 'finished') throw err('InvalidStateError', "Failed to execute 'index' on 'IDBObjectStore': The transaction has finished.");
        name = String(name);
        if (!c.schema.indexes[name]) throw err('NotFoundError', "Failed to execute 'index' on 'IDBObjectStore': The specified index was not found.");
        var ix = c.p.indexes[name];
        if (!ix || priv.get(ix).deleted) ix = c.p.indexes[name] = newIndex(this, name);
        return ix;
      },
      createIndex: function (name, keyPath, options) {
        var c = storeOf(this, 'createIndex');
        if (arguments.length < 2) throw new TypeError("Failed to execute 'createIndex' on 'IDBObjectStore': 2 arguments required, but only " + arguments.length + ' present.');
        if (c.tx.mode !== 'versionchange') throw err('InvalidStateError', "Failed to execute 'createIndex' on 'IDBObjectStore': The database is not running a version change transaction.");
        needActive(c.tx, 'createIndex');
        name = String(name);
        if (c.schema.indexes[name]) throw err('ConstraintError', "Failed to execute 'createIndex' on 'IDBObjectStore': An index with the specified name already exists.");
        var kp = normalizePath(keyPath);
        if (kp === undefined || kp === null) throw err('SyntaxError', "Failed to execute 'createIndex' on 'IDBObjectStore': The keyPath argument contains an invalid key path.");
        options = options || {};
        var unique = !!options.unique, multi = !!options.multiEntry;
        if (multi && Array.isArray(kp)) throw err('InvalidAccessError', "Failed to execute 'createIndex' on 'IDBObjectStore': The keyPath argument was an array and the multiEntry option is true.");
        c.schema.indexes[name] = { keyPath: kp, unique: unique, multi: multi };
        var self = this, t = c.t, store = c.p.name;
        submit(t, this, 'createIndex', [store, name, kp, unique, multi]);
        // Índice novo sobre dados existentes: a página calcula as chaves.
        var spec = c.schema.indexes[name];
        populate(t, self, store, name, spec, null);
        var ix = newIndex(this, name);
        priv.get(ix).created = true;
        c.p.indexes[name] = ix;
        return ix;
      },
      deleteIndex: function (name) {
        var c = storeOf(this, 'deleteIndex');
        if (c.tx.mode !== 'versionchange') throw err('InvalidStateError', "Failed to execute 'deleteIndex' on 'IDBObjectStore': The database is not running a version change transaction.");
        needActive(c.tx, 'deleteIndex');
        name = String(name);
        if (!c.schema.indexes[name]) throw err('NotFoundError', "Failed to execute 'deleteIndex' on 'IDBObjectStore': The specified index was not found.");
        delete c.schema.indexes[name];
        var ix = c.p.indexes[name];
        if (ix) { priv.get(ix).deleted = true; delete c.p.indexes[name]; }
        submit(c.t, this, 'deleteIndex', [c.p.name, name]);
      }
    });
    // Lê os registros em lotes e manda as chaves do índice novo.
    function populate(t, self, store, name, spec, after) {
      var s = priv.get(t);
      s.pending++;
      var range = after ? [after, null, true, false] : [null, null, false, false];
      pcall('idb.req', [s.id, 'getAll', store, null, range, 500], function (e, values) {
        if (e != null || s.state === 'finished') { s.pending--; return; }
        pcall('idb.req', [s.id, 'getAllKeys', store, null, range, 500], function (e2, keys) {
          if (e2 != null || s.state === 'finished') { s.pending--; return; }
          var entries = [];
          for (var i = 0; i < keys.length; i++) {
            var v;
            try { v = unpackValue(values[i]); } catch (x) { continue; }
            var ks = keyFromValue(v, spec.keyPath, spec.multi);
            if (ks !== FAIL && ks.length) entries.push([keys[i], ks]);
          }
          pcall('idb.req', [s.id, 'populate', store, name, entries], function (e3) {
            s.pending--;
            if (s.state === 'finished') return;
            if (e3 != null) { abortTx(t, platformError(e3)); return; }
            if (keys.length === 500) populate(t, self, store, name, spec, keys[keys.length - 1]);
            else maybeCommit(t);
          });
        });
      });
    }

    // ------------------------------------------------------------ IDBIndex
    var IDBIndex = iface('IDBIndex');
    function newIndex(store, name) {
      var o = Object.create(IDBIndex.prototype);
      priv.set(o, { kind: 'index', store: store, name: name, deleted: false });
      return o;
    }
    function indexOf(o, what) {
      var p = privOf(o, 'index');
      var c = storeOf(p.store, what);
      var spec = c.schema.indexes[p.name];
      if (p.deleted || !spec) throw err('InvalidStateError', "Failed to execute '" + what + "' on 'IDBIndex': The index or its object store has been deleted.");
      return { p: p, store: c, tx: c.tx, t: c.t, spec: spec, ix: p.name };
    }
    getter(IDBIndex.prototype, 'name', function () { return privOf(this, 'index').name; }, function (v) {
      var c = indexOf(this, 'name');
      v = String(v);
      if (c.tx.mode !== 'versionchange') throw err('InvalidStateError', "Failed to set the 'name' property on 'IDBIndex': The database is not running a version change transaction.");
      needActive(c.tx, 'name');
      if (v === c.p.name) return;
      var ixs = c.store.schema.indexes;
      if (ixs[v]) throw err('ConstraintError', "Failed to set the 'name' property on 'IDBIndex': An index with the specified name already exists.");
      ixs[v] = ixs[c.p.name];
      delete ixs[c.p.name];
      delete c.store.p.indexes[c.p.name];
      c.store.p.indexes[v] = this;
      submit(c.t, this, 'renameIndex', [c.store.p.name, c.p.name, v]);
      c.p.name = v;
    });
    getter(IDBIndex.prototype, 'objectStore', function () { return privOf(this, 'index').store; });
    getter(IDBIndex.prototype, 'keyPath', function () { var kp = indexOf(this, 'keyPath').spec.keyPath; return Array.isArray(kp) ? kp.slice() : kp; });
    getter(IDBIndex.prototype, 'multiEntry', function () { return indexOf(this, 'multiEntry').spec.multi; });
    getter(IDBIndex.prototype, 'unique', function () { return indexOf(this, 'unique').spec.unique; });
    methods(IDBIndex.prototype, {
      get: function (q) { return storeRead(this, 'get', 1, [q], 'get'); },
      getKey: function (q) { return storeRead(this, 'getKey', 1, [q], 'getKey'); },
      getAll: function (q, n) { return storeRead(this, 'getAll', 1, [q, n], 'getAll'); },
      getAllKeys: function (q, n) { return storeRead(this, 'getAllKeys', 1, [q, n], 'getAllKeys'); },
      count: function (q) { return storeRead(this, 'count', 1, [q], 'count'); },
      openCursor: function (q, dir) { return openCursor(this, 1, q, dir, false); },
      openKeyCursor: function (q, dir) { return openCursor(this, 1, q, dir, true); }
    });

    // ----------------------------------------------------------- cursores
    var IDBCursor = iface('IDBCursor');
    var IDBCursorWithValue = iface('IDBCursorWithValue', Object.create(IDBCursor.prototype));
    var DIRS = ['next', 'nextunique', 'prev', 'prevunique'];
    function openCursor(self, isIndex, q, dir, keysOnly) {
      var what = keysOnly ? 'openKeyCursor' : 'openCursor';
      var c = isIndex ? indexOf(self, what) : storeOf(self, what);
      needActive(c.tx, what);
      dir = dir === undefined ? 'next' : String(dir);
      if (DIRS.indexOf(dir) < 0) throw new TypeError("Failed to execute '" + what + "': The provided value '" + dir + "' is not a valid enum value of type IDBCursorDirection.");
      var range = rangeArg(q, false, what);
      var store = isIndex ? c.store : c;
      var cur = Object.create((keysOnly ? IDBCursor : IDBCursorWithValue).prototype);
      var r = newRequest(IDBRequest, self, c.t);
      priv.set(cur, {
        kind: 'cursor', source: self, store: store, ix: isIndex ? c.ix : null, isIndex: !!isIndex, dir: dir, range: range,
        keysOnly: keysOnly, key: undefined, pk: undefined, keyBytes: null, pkBytes: null, value: undefined,
        gotValue: false, request: r, t: c.t
      });
      cursorStep(cur, null, null, 1);
      return r;
    }
    function cursorStep(cur, target, targetPk, count) {
      var p = priv.get(cur);
      p.gotValue = false;
      submit(p.t, p.source, 'cursor', [p.store.p.name, p.ix, p.range, p.dir, p.keysOnly,
        p.keyBytes, p.pkBytes, target, targetPk, count], function (v) {
        if (!v) { p.key = p.pk = undefined; p.keyBytes = p.pkBytes = null; return null; }
        p.keyBytes = v[0]; p.pkBytes = v[1];
        p.key = decodeKey(v[0]); p.pk = decodeKey(v[1]);
        p.value = p.keysOnly ? undefined : unpackValue(v[2]);
        p.gotValue = true;
        return cur;
      }, p.request);
    }
    function cursorOf(o, what) {
      var p = privOf(o, 'cursor');
      var tx = priv.get(p.t);
      var schema = priv.get(tx.db).schema[p.store.p.name];
      if (p.store.p.deleted || !schema || (p.isIndex && !schema.indexes[p.ix])) {
        throw err('InvalidStateError', "Failed to execute '" + what + "' on 'IDBCursor': The cursor's source or effective object store has been deleted.");
      }
      return { p: p, tx: tx };
    }
    getter(IDBCursor.prototype, 'source', function () { return privOf(this, 'cursor').source; });
    getter(IDBCursor.prototype, 'direction', function () { return privOf(this, 'cursor').dir; });
    getter(IDBCursor.prototype, 'key', function () { return privOf(this, 'cursor').key; });
    getter(IDBCursor.prototype, 'primaryKey', function () { return privOf(this, 'cursor').pk; });
    getter(IDBCursor.prototype, 'request', function () { return privOf(this, 'cursor').request; });
    getter(IDBCursorWithValue.prototype, 'value', function () { return privOf(this, 'cursor').value; });
    function cursorReady(c, what) {
      needActive(c.tx, what);
      if (!c.p.gotValue) throw err('InvalidStateError', "Failed to execute '" + what + "' on 'IDBCursor': The cursor is being iterated or has iterated past its end.");
    }
    methods(IDBCursor.prototype, {
      advance: function (count) {
        var c = cursorOf(this, 'advance');
        var n = Number(count);
        if (!(n >= 1) || n > 4294967295 || n !== Math.floor(n)) throw new TypeError("Failed to execute 'advance' on 'IDBCursor': A count argument with value 0 (zero) was supplied, must be greater than 0.");
        cursorReady(c, 'advance');
        cursorStep(this, null, null, n);
      },
      continue: function (key) {
        var c = cursorOf(this, 'continue');
        cursorReady(c, 'continue');
        var target = null;
        if (key !== undefined) {
          var k = keyOrThrow(key, 'continue');
          target = encodeKey(k);
          var cmp = cmpBytes(target, c.p.keyBytes);
          var fwd = c.p.dir === 'next' || c.p.dir === 'nextunique';
          if ((fwd && cmp <= 0) || (!fwd && cmp >= 0)) throw dataErr("Failed to execute 'continue' on 'IDBCursor': The parameter is less than or equal to this cursor's position.");
        }
        cursorStep(this, target, null, 1);
      },
      continuePrimaryKey: function (key, pk) {
        var c = cursorOf(this, 'continuePrimaryKey');
        needActive(c.tx, 'continuePrimaryKey');
        if (!c.p.isIndex) throw err('InvalidAccessError', "Failed to execute 'continuePrimaryKey' on 'IDBCursor': The cursor's source is not an index.");
        if (c.p.dir !== 'next' && c.p.dir !== 'prev') throw err('InvalidAccessError', "Failed to execute 'continuePrimaryKey' on 'IDBCursor': The cursor's direction is not 'next' or 'prev'.");
        if (!c.p.gotValue) throw err('InvalidStateError', "Failed to execute 'continuePrimaryKey' on 'IDBCursor': The cursor is being iterated or has iterated past its end.");
        var k = encodeKey(keyOrThrow(key, 'continuePrimaryKey'));
        var pkb = encodeKey(keyOrThrow(pk, 'continuePrimaryKey'));
        var cmp = cmpBytes(k, c.p.keyBytes);
        var fwd = c.p.dir === 'next';
        if ((fwd && cmp < 0) || (!fwd && cmp > 0)) throw dataErr("Failed to execute 'continuePrimaryKey' on 'IDBCursor': The parameter is less than this cursor's position.");
        if (cmp === 0) {
          var c2 = cmpBytes(pkb, c.p.pkBytes);
          if ((fwd && c2 <= 0) || (!fwd && c2 >= 0)) throw dataErr("Failed to execute 'continuePrimaryKey' on 'IDBCursor': The parameter is less than or equal to this cursor's position.");
        }
        cursorStep(this, k, pkb, 1);
      },
      update: function (value) {
        var c = cursorOf(this, 'update');
        needActive(c.tx, 'update');
        needWrite(c.tx, 'update');
        if (!c.p.gotValue || c.p.keysOnly) throw err('InvalidStateError', "Failed to execute 'update' on 'IDBCursor': The cursor is being iterated or has iterated past its end.");
        var schema = c.p.store.schema;
        if (schema.keyPath !== null) {
          var clone = deserializeTree(serializeTree(value));
          var r = evalPath(clone, schema.keyPath);
          var k = r === FAIL ? undefined : valueToKey(r);
          if (k === undefined || cmpBytes(encodeKey(k), c.p.pkBytes) !== 0) throw dataErr("Failed to execute 'update' on 'IDBCursor': The effective object store of this cursor uses in-line keys and evaluating the key path of the value parameter results in a different value than the cursor's effective key.");
          return storePut(storeObj(c.p), value, undefined, false, 'update');
        }
        return storePut(storeObj(c.p), value, c.p.pk, false, 'update');
      },
      delete: function () {
        var c = cursorOf(this, 'delete');
        needActive(c.tx, 'delete');
        needWrite(c.tx, 'delete');
        if (!c.p.gotValue || c.p.keysOnly) throw err('InvalidStateError', "Failed to execute 'delete' on 'IDBCursor': The cursor is being iterated or has iterated past its end.");
        var pk = c.p.pkBytes;
        return submit(c.p.t, this, 'delete', [c.p.store.p.name, [pk, pk, false, false]], function () { return undefined; });
      }
    });
    function storeObj(p) { return p.isIndex ? priv.get(p.source).store : p.source; }

    // ---------------------------------------------------------- IDBDatabase
    var IDBDatabase = iface('IDBDatabase', Object.create(ETP));
    var conns = Object.create(null);
    function schemaFrom(meta) {
      var schema = Object.create(null);
      (meta || []).forEach(function (s) {
        var ixs = Object.create(null);
        (s[3] || []).forEach(function (ix) { ixs[ix[0]] = { keyPath: ix[1], unique: !!ix[2], multi: !!ix[3] }; });
        schema[s[0]] = { keyPath: s[1], autoInc: !!s[2], indexes: ixs };
      });
      return schema;
    }
    function cloneSchema(schema) {
      var out = Object.create(null);
      Object.keys(schema).forEach(function (n) {
        var s = schema[n], ixs = Object.create(null);
        Object.keys(s.indexes).forEach(function (i) { var x = s.indexes[i]; ixs[i] = { keyPath: x.keyPath, unique: x.unique, multi: x.multi }; });
        out[n] = { keyPath: s.keyPath, autoInc: s.autoInc, indexes: ixs };
      });
      return out;
    }
    function newDb(conn, name, version, meta) {
      var d = Object.create(IDBDatabase.prototype);
      priv.set(d, { kind: 'db', conn: conn, name: name, version: version, schema: schemaFrom(meta), txs: [], closePending: false, closed: false, upgradeTx: null });
      conns[conn] = d;
      return d;
    }
    function dbState(d) { return privOf(d, 'db'); }
    function maybeClose(d) {
      var p = priv.get(d);
      if (p.closePending && !p.closed && !p.txs.length) {
        p.closed = true;
        delete conns[p.conn];
        pcall('idb.close', [p.conn]);
      }
    }
    getter(IDBDatabase.prototype, 'name', function () { return dbState(this).name; });
    getter(IDBDatabase.prototype, 'version', function () { return dbState(this).version; });
    getter(IDBDatabase.prototype, 'objectStoreNames', function () { return stringList(Object.keys(dbState(this).schema)); });
    ['abort', 'close', 'error', 'versionchange'].forEach(function (t) { defineHandler(IDBDatabase.prototype, t); });
    methods(IDBDatabase.prototype, {
      transaction: function (names, mode, options) {
        var d = dbState(this);
        if (arguments.length < 1) throw new TypeError("Failed to execute 'transaction' on 'IDBDatabase': 1 argument required, but only 0 present.");
        if (d.upgradeTx && priv.get(d.upgradeTx).state !== 'finished') throw err('InvalidStateError', "Failed to execute 'transaction' on 'IDBDatabase': A version change transaction is running.");
        if (d.closePending) throw err('InvalidStateError', "Failed to execute 'transaction' on 'IDBDatabase': The database connection is closing.");
        var list = typeof names === 'string' ? [names] : Array.from(names, String);
        var uniq = [];
        list.forEach(function (n) { if (uniq.indexOf(n) < 0) uniq.push(n); });
        uniq.forEach(function (n) {
          if (!d.schema[n]) throw err('NotFoundError', "Failed to execute 'transaction' on 'IDBDatabase': One of the specified object stores was not found.");
        });
        if (!uniq.length) throw err('InvalidAccessError', "Failed to execute 'transaction' on 'IDBDatabase': The storeNames parameter was empty.");
        mode = mode === undefined ? 'readonly' : String(mode);
        if (mode !== 'readonly' && mode !== 'readwrite') throw new TypeError("Failed to execute 'transaction' on 'IDBDatabase': The provided value '" + mode + "' is not a valid enum value of type IDBTransactionMode.");
        var dur = options && options.durability ? String(options.durability) : 'default';
        if (['default', 'strict', 'relaxed'].indexOf(dur) < 0) throw new TypeError("Failed to execute 'transaction' on 'IDBDatabase': The provided value '" + dur + "' is not a valid enum value of type IDBTransactionDurability.");
        var t = newTx(this, uniq, mode, dur);
        var s = priv.get(t);
        pcall('idb.begin', [d.conn, s.id, mode, uniq, dur], function (e) {
          if (e != null && s.state !== 'finished') abortTx(t, platformError(e), true);
        });
        return t;
      },
      close: function () {
        var d = dbState(this);
        d.closePending = true;
        maybeClose(this);
      },
      createObjectStore: function (name, options) {
        var d = dbState(this);
        if (arguments.length < 1) throw new TypeError("Failed to execute 'createObjectStore' on 'IDBDatabase': 1 argument required, but only 0 present.");
        var t = d.upgradeTx;
        if (!t || priv.get(t).state === 'finished') throw err('InvalidStateError', "Failed to execute 'createObjectStore' on 'IDBDatabase': The database is not running a version change transaction.");
        var ts = priv.get(t);
        needActive(ts, 'createObjectStore');
        name = String(name);
        options = options || {};
        var kp = normalizePath(options.keyPath === undefined ? null : options.keyPath);
        if (kp === undefined) throw err('SyntaxError', "Failed to execute 'createObjectStore' on 'IDBDatabase': The keyPath option is not a valid key path.");
        if (d.schema[name]) throw err('ConstraintError', "Failed to execute 'createObjectStore' on 'IDBDatabase': An object store with the specified name already exists.");
        var auto = !!options.autoIncrement;
        if (auto && (kp === '' || Array.isArray(kp))) throw err('InvalidAccessError', "Failed to execute 'createObjectStore' on 'IDBDatabase': The autoIncrement option was set but the keyPath option was empty or an array.");
        d.schema[name] = { keyPath: kp, autoInc: auto, indexes: Object.create(null) };
        submit(t, this, 'createStore', [name, kp, auto]);
        var st = newStore(t, name);
        priv.get(st).created = true;
        ts.stores[name] = st;
        return st;
      },
      deleteObjectStore: function (name) {
        var d = dbState(this);
        var t = d.upgradeTx;
        if (!t || priv.get(t).state === 'finished') throw err('InvalidStateError', "Failed to execute 'deleteObjectStore' on 'IDBDatabase': The database is not running a version change transaction.");
        var ts = priv.get(t);
        needActive(ts, 'deleteObjectStore');
        name = String(name);
        if (!d.schema[name]) throw err('NotFoundError', "Failed to execute 'deleteObjectStore' on 'IDBDatabase': The specified object store was not found.");
        delete d.schema[name];
        var st = ts.stores[name];
        if (st) {
          var sp = priv.get(st);
          sp.deleted = true;
          Object.keys(sp.indexes).forEach(function (i) { priv.get(sp.indexes[i]).deleted = true; });
          delete ts.stores[name];
        }
        submit(t, this, 'deleteStore', [name]);
      }
    });

    // ----------------------------------------------------------- IDBFactory
    var IDBFactory = iface('IDBFactory');
    var openReqs = Object.create(null);
    function versionArg(v) {
      var n = Number(v);
      if (!(n >= 1) || n > 9007199254740991 || n !== n) throw new TypeError("Failed to execute 'open' on 'IDBFactory': Value is outside the 'unsigned long long' value range.");
      return Math.floor(n);
    }
    function finishOpen(r, d, error) {
      var p = priv.get(r);
      p.done = true;
      p.tx = null;
      if (error) {
        p.result = undefined; p.error = error;
        fire(r, 'error', true, true);
      } else {
        p.result = d; p.error = null;
        fire(r, 'success', false, false);
      }
    }
    methods(IDBFactory.prototype, {
      open: function (name, version) {
        privOf(this, 'idbf');
        if (arguments.length < 1) throw new TypeError("Failed to execute 'open' on 'IDBFactory': 1 argument required, but only 0 present.");
        name = String(name);
        var v = version === undefined ? null : versionArg(version);
        var r = newRequest(IDBOpenDBRequest, null, null);
        var reqId = nextTx++;
        openReqs[reqId] = r;
        var ok = pcall('idb.open', [name, v, reqId], function (e, res) {
          delete openReqs[reqId];
          if (e != null) { finishOpen(r, null, platformError(e)); return; }
          var d = newDb(res[0], name, res[1], res[4]);
          if (!res[2]) { finishOpen(r, d, null); return; }
          // upgradeneeded: transação versionchange com o id do pedido.
          var dp = priv.get(d);
          var t = Object.create(IDBTransaction.prototype);
          var oldVersion = res[3];
          var s = {
            kind: 'tx', id: reqId, db: d, names: [], mode: 'versionchange', durability: 'default',
            state: 'active', pending: 0, requests: [], stores: Object.create(null), error: null, commitSent: false,
            upgrade: {
              oldVersion: oldVersion, oldSchema: cloneSchema(dp.schema),
              done: function (error) {
                dp.upgradeTx = null;
                if (error) {
                  dp.closePending = true;
                  maybeClose(d);
                  dp.version = oldVersion;
                  finishOpen(r, null, error);
                } else if (dp.closePending) {
                  finishOpen(r, null, err('AbortError', 'The connection was closed.'));
                } else finishOpen(r, d, null);
              }
            }
          };
          priv.set(t, s);
          def(t, '_parentTarget', d);
          dp.txs.push(t);
          dp.upgradeTx = t;
          var rp = priv.get(r);
          rp.done = true; rp.result = d; rp.tx = t;
          var before = listenerErrors;
          fireVC(r, 'upgradeneeded', oldVersion, res[1]);
          if (s.state !== 'finished' && listenerErrors !== before) abortTx(t, err('AbortError', 'Uncaught exception in upgradeneeded handler.'));
          if (s.state === 'active') deactivateLater(t);
        });
        if (!ok) throw err('UnknownError', 'IndexedDB indisponível.');
        return r;
      },
      deleteDatabase: function (name) {
        privOf(this, 'idbf');
        if (arguments.length < 1) throw new TypeError("Failed to execute 'deleteDatabase' on 'IDBFactory': 1 argument required, but only 0 present.");
        name = String(name);
        var r = newRequest(IDBOpenDBRequest, null, null);
        var reqId = nextTx++;
        openReqs[reqId] = r;
        pcall('idb.delete', [name, reqId], function (e, oldVersion) {
          delete openReqs[reqId];
          var p = priv.get(r);
          p.done = true;
          if (e != null) { p.error = platformError(e); fire(r, 'error', true, true); return; }
          p.result = undefined;
          fireVC(r, 'success', oldVersion, null);
        });
        return r;
      },
      databases: function () {
        try { privOf(this, 'idbf'); } catch (e) { return rejected(e); }
        return pcallP('idb.databases', []).then(function (l) {
          return l.map(function (x) { return { name: x[0], version: x[1] }; });
        });
      },
      cmp: function (a, b) {
        privOf(this, 'idbf');
        if (arguments.length < 2) throw new TypeError("Failed to execute 'cmp' on 'IDBFactory': 2 arguments required, but only " + arguments.length + ' present.');
        return cmpKeys(keyOrThrow(a, 'cmp'), keyOrThrow(b, 'cmp'));
      }
    });
    var idbFactory = Object.create(IDBFactory.prototype);
    priv.set(idbFactory, { kind: 'idbf' });
    Object.defineProperty(G, 'indexedDB', { get: function () { return idbFactory; }, enumerable: true, configurable: true });

    // Outra conexão quer mudar a versão: avisa e confirma ao motor.
    onPlatform('idb.versionchange', function (d) {
      var db = conns[d[0]];
      if (db) {
        var p = priv.get(db);
        if (!p.closePending) fireVC(db, 'versionchange', d[1], d[2]);
      }
      pcall('idb.vcack', [d[0]]);
    });
    onPlatform('idb.blocked', function (d) {
      var r = openReqs[d[0]];
      if (r) fireVC(r, 'blocked', d[1], d[2]);
    });
  })();
