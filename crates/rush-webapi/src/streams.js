  // ===================================================================
  // Blob/File/FileReader e Streams (WHATWG Streams, o essencial). Este
  // trecho é colado no prelúdio (marca `@rede:fluxos@`, ver lib.rs) e usa
  // os auxiliares de lá (def, getter, methods, bytes, resolved, rejected,
  // ETP, dispatch, callListener...).
  // ===================================================================

  // ---------------------------------------------------------- Blob
  // Bytes de uma lista de partes (texto, Blob, buffers), num Uint8Array.
  function toBytes(parts) {
    var list = Array.from(parts || [], function (p) {
      if (p instanceof Blob) return p._b;
      if (p instanceof ArrayBuffer) return new Uint8Array(p);
      if (ArrayBuffer.isView(p)) return new Uint8Array(p.buffer, p.byteOffset, p.byteLength);
      return N.textEncode(String(p));
    });
    var n = 0;
    list.forEach(function (b) { n += b.length; });
    var out = new Uint8Array(n), at = 0;
    list.forEach(function (b) { out.set(b, at); at += b.length; });
    return out;
  }
  function byteString(b) {
    var s = '';
    for (var i = 0; i < b.length; i += 4096) s += String.fromCharCode.apply(null, b.subarray(i, i + 4096));
    return s;
  }
  function Blob(parts, opts) {
    if (!new.target) throw new TypeError("Failed to construct 'Blob': Please use the 'new' operator.");
    if (parts !== undefined && (parts === null || typeof parts !== 'object' || typeof parts[Symbol.iterator] !== 'function')) {
      throw new TypeError("Failed to construct 'Blob': The provided value cannot be converted to a sequence.");
    }
    def(this, '_b', toBytes(parts));
    var t = opts && opts.type ? String(opts.type) : '';
    def(this, '_t', /^[\x20-\x7e]*$/.test(t) ? t.toLowerCase() : '');
  }
  getter(Blob.prototype, 'size', function () { return this._b.length; });
  getter(Blob.prototype, 'type', function () { return this._t; });
  methods(Blob.prototype, {
    text: function () { return resolved(N.textDecode(this._b)); },
    arrayBuffer: function () { var u = bytes(this._b); return resolved(u.buffer || u); },
    bytes: function () { return resolved(bytes(this._b)); },
    slice: function (a, b, t) {
      var x = new Blob([], { type: t === undefined ? '' : t });
      def(x, '_b', this._b.slice(a === undefined ? 0 : a, b === undefined ? this._b.length : b));
      return x;
    },
    stream: function () {
      var b = this._b;
      var pos = 0;
      return new ReadableStream({
        pull: function (c) {
          if (pos >= b.length) { c.close(); return; }
          c.enqueue(bytes(b.slice(pos, pos + 65536)));
          pos += 65536;
        }
      });
    }
  });
  if (G.Symbol && G.Symbol.toStringTag) def(Blob.prototype, G.Symbol.toStringTag, 'Blob');
  G.Blob = Blob;
  function File(parts, name, opts) {
    if (arguments.length < 2) throw new TypeError("Failed to construct 'File': 2 arguments required, but only " + arguments.length + ' present.');
    var b = new Blob(parts, opts);
    Object.setPrototypeOf(b, (new.target || File).prototype);
    def(b, '_name', String(name));
    def(b, '_lm', opts && opts.lastModified !== undefined ? Number(opts.lastModified) : Date.now());
    return b;
  }
  File.prototype = Object.create(Blob.prototype);
  def(File.prototype, 'constructor', File);
  getter(File.prototype, 'name', function () { return this._name; });
  getter(File.prototype, 'lastModified', function () { return this._lm; });
  getter(File.prototype, 'webkitRelativePath', function () { return ''; });
  if (G.Symbol && G.Symbol.toStringTag) def(File.prototype, G.Symbol.toStringTag, 'File');
  G.File = File;

  function FileReader() {
    def(this, '_rs', 0);
    def(this, '_gen', 0);
    def(this, '_v', { result: null, error: null });
  }
  FileReader.prototype = Object.create(ETP);
  def(FileReader.prototype, 'constructor', FileReader);
  slots(FileReader.prototype, 'result error');
  ['loadstart', 'progress', 'load', 'abort', 'error', 'loadend'].forEach(function (t) { defineHandler(FileReader.prototype, t); });
  ['EMPTY', 'LOADING', 'DONE'].forEach(function (n, i) { FileReader[n] = i; def(FileReader.prototype, n, i); });
  getter(FileReader.prototype, 'readyState', function () { return this._rs; });
  function frFire(fr, type, loaded, total) {
    var e = new G.ProgressEvent(type, { lengthComputable: true, loaded: loaded, total: total });
    dispatch(fr, e);
  }
  function readAs(kind) {
    return function (blob, enc) {
      if (!(blob instanceof Blob)) throw new TypeError("Failed to execute 'readAs' on 'FileReader': parameter 1 is not of type 'Blob'.");
      if (this._rs === 1) throw new DOMException("Failed to execute 'read' on 'FileReader': The object is already busy reading Blobs.", 'InvalidStateError');
      var self = this;
      var gen = self._gen + 1;
      def(self, '_gen', gen);
      def(self, '_rs', 1);
      self._v.result = null;
      var n = blob.size;
      setTimeout(function () {
        if (self._gen !== gen) return;
        frFire(self, 'loadstart', 0, n);
        setTimeout(function () {
          if (self._gen !== gen) return;
          var b = blob._b;
          if (kind === 'text') self._v.result = N.textDecode(b, enc === undefined ? undefined : String(enc));
          else if (kind === 'url') self._v.result = 'data:' + (blob._t || 'application/octet-stream') + ';base64,' + btoa(byteString(b));
          else if (kind === 'bin') self._v.result = byteString(b);
          else { var u = bytes(b); self._v.result = u.buffer || u; }
          def(self, '_rs', 2);
          frFire(self, 'progress', n, n);
          frFire(self, 'load', n, n);
          if (self._rs === 2) frFire(self, 'loadend', n, n);
        }, 0);
      }, 0);
    };
  }
  methods(FileReader.prototype, {
    readAsText: readAs('text'),
    readAsDataURL: readAs('url'),
    readAsArrayBuffer: readAs('buf'),
    readAsBinaryString: readAs('bin'),
    abort: function () {
      if (this._rs !== 1) return;
      def(this, '_gen', this._gen + 1);
      def(this, '_rs', 2);
      this._v.result = null;
      frFire(this, 'abort', 0, 0);
      frFire(this, 'loadend', 0, 0);
    }
  });
  G.FileReader = FileReader;

  // ------------------------------------------------------ auxiliares
  function noop() {}
  function deferred() {
    var d = {};
    d.promise = new Promise(function (res, rej) { d.resolve = res; d.reject = rej; });
    return d;
  }
  function settled(v) { return Promise.resolve(v); }
  function strategyOf(st, dflt) {
    var hwm = st && st.highWaterMark !== undefined ? Number(st.highWaterMark) : dflt;
    if (hwm !== hwm || hwm < 0) throw new RangeError('Invalid highWaterMark');
    var size = st && typeof st.size === 'function' ? st.size : null;
    return { hwm: hwm, size: size };
  }
  function chunkSize(o, c) {
    if (!o._size) return 1;
    var n = Number(o._size(c));
    if (n !== n || n < 0 || n === Infinity) throw new RangeError('Invalid chunk size');
    return n;
  }
  // Concatena pedaços (Uint8Array, arrays ou texto) num Uint8Array.
  function concatBytes(parts, total) {
    if (parts.length === 1 && parts[0] && parts[0].byteLength !== undefined) return parts[0];
    var out = hasU8 ? new G.Uint8Array(total) : [];
    var o = 0;
    parts.forEach(function (p) {
      if (hasU8 && typeof out.set === 'function' && p.byteLength !== undefined) out.set(p, o);
      else for (var i = 0; i < p.length; i++) out[o + i] = p[i];
      o += p.length;
    });
    return out;
  }
  function asBytes(c) {
    if (typeof c === 'string') return bytes(N.textEncode(c));
    if (c && c.byteLength !== undefined && c.length === undefined && hasU8) return new G.Uint8Array(c);
    if (c && c.buffer && c.byteLength !== undefined && !(hasU8 && c instanceof G.Uint8Array) && hasU8) {
      return new G.Uint8Array(c.buffer, c.byteOffset || 0, c.byteLength);
    }
    return c;
  }
  // O ArrayBuffer só com os bytes da visão (copia se ela é parcial).
  function bufferOf(u) {
    if (!hasU8) return u;
    if (!(u instanceof G.Uint8Array)) u = new G.Uint8Array(u);
    return u.byteOffset === 0 && u.byteLength === u.buffer.byteLength ? u.buffer : new G.Uint8Array(u).buffer;
  }
  // Lê um ReadableStream inteiro; promessa dos bytes concatenados.
  function readAll(s) {
    var rd = s.getReader();
    var parts = [];
    var total = 0;
    return new Promise(function (res, rej) {
      function step() {
        rd.read().then(function (r) {
          if (r.done) { rd.releaseLock(); res(concatBytes(parts, total)); return; }
          var c = asBytes(r.value);
          if (c == null || c.length === undefined) { rej(new TypeError('Received non-Uint8Array chunk')); return; }
          parts.push(c);
          total += c.length;
          step();
        }, rej);
      }
      step();
    });
  }

  // ------------------------------------------------------ ReadableStream
  function ReadableStream(source, strategy) {
    if (!new.target) throw new TypeError("Failed to construct 'ReadableStream': Please use the 'new' operator.");
    source = source == null ? {} : source;
    var st = strategyOf(strategy, source.type === 'bytes' ? 0 : 1);
    var s = this;
    def(s, '_state', 'readable');
    def(s, '_q', []);
    def(s, '_qsize', 0);
    def(s, '_reader', null);
    def(s, '_err', undefined);
    def(s, '_disturbed', false);
    def(s, '_closeReq', false);
    def(s, '_started', false);
    def(s, '_pulling', false);
    def(s, '_pullAgain', false);
    def(s, '_src', source);
    def(s, '_hwm', st.hwm);
    def(s, '_size', st.size);
    var ctrl = Object.create(ReadableStreamDefaultController.prototype);
    def(ctrl, '_s', s);
    def(s, '_ctrl', ctrl);
    var r = typeof source.start === 'function' ? source.start.call(source, ctrl) : undefined;
    settled(r).then(function () { def(s, '_started', true); rsPull(s); }, function (e) { rsError(s, e); });
  }
  function ReadableStreamDefaultController() { illegal(); }
  methods(ReadableStreamDefaultController.prototype, {
    enqueue: function (c) {
      var s = this._s;
      if (s._closeReq || s._state !== 'readable') throw new TypeError("Failed to execute 'enqueue' on 'ReadableStreamDefaultController': Cannot enqueue a chunk into a readable stream that is closed or has been requested to be closed");
      rsEnqueue(s, c);
    },
    close: function () {
      var s = this._s;
      if (s._closeReq || s._state !== 'readable') throw new TypeError("Failed to execute 'close' on 'ReadableStreamDefaultController': Cannot close a readable stream that has already been requested to be closed");
      def(s, '_closeReq', true);
      if (!s._q.length) rsClose(s);
    },
    error: function (e) { rsError(this._s, e); }
  });
  getter(ReadableStreamDefaultController.prototype, 'desiredSize', function () {
    var s = this._s;
    if (s._state === 'errored') return null;
    if (s._state === 'closed') return 0;
    return s._hwm - s._qsize;
  });
  getter(ReadableStreamDefaultController.prototype, 'byobRequest', function () { return null; });
  G.ReadableStreamDefaultController = ReadableStreamDefaultController;
  G.ReadableByteStreamController = ReadableStreamDefaultController;

  function rsEnqueue(s, c) {
    var rd = s._reader;
    if (rd && rd._reqs.length) rd._reqs.shift().resolve({ value: c, done: false });
    else {
      var n;
      try { n = chunkSize(s, c); } catch (e) { rsError(s, e); throw e; }
      s._q.push({ v: c, n: n });
      def(s, '_qsize', s._qsize + n);
    }
    rsPull(s);
  }
  function rsClose(s) {
    if (s._state !== 'readable') return;
    def(s, '_state', 'closed');
    var rd = s._reader;
    if (rd) {
      rd._reqs.splice(0).forEach(function (r) { r.resolve({ value: undefined, done: true }); });
      rd._closed.resolve(undefined);
    }
  }
  function rsError(s, e) {
    if (s._state !== 'readable') return;
    def(s, '_state', 'errored');
    def(s, '_err', e);
    def(s, '_q', []);
    def(s, '_qsize', 0);
    var rd = s._reader;
    if (rd) {
      rd._reqs.splice(0).forEach(function (r) { r.reject(e); });
      rd._closed.reject(e);
      rd._closed.promise.catch(noop);
    }
  }
  function rsShouldPull(s) {
    if (s._state !== 'readable' || s._closeReq || !s._started) return false;
    if (s._reader && s._reader._reqs.length) return true;
    return s._hwm - s._qsize > 0;
  }
  function rsPull(s) {
    if (!rsShouldPull(s)) return;
    if (s._pulling) { def(s, '_pullAgain', true); return; }
    var src = s._src;
    if (typeof src.pull !== 'function') return;
    def(s, '_pulling', true);
    var r;
    try { r = src.pull.call(src, s._ctrl); } catch (e) { rsError(s, e); return; }
    settled(r).then(function () {
      def(s, '_pulling', false);
      if (s._pullAgain) { def(s, '_pullAgain', false); rsPull(s); }
    }, function (e) { rsError(s, e); });
  }
  function rsRead(s) {
    def(s, '_disturbed', true);
    if (s._state === 'errored') return rejected(s._err);
    if (s._q.length) {
      var it = s._q.shift();
      def(s, '_qsize', s._qsize - it.n);
      if (s._closeReq && !s._q.length) rsClose(s);
      else rsPull(s);
      return resolved({ value: it.v, done: false });
    }
    if (s._state === 'closed') return resolved({ value: undefined, done: true });
    var d = deferred();
    s._reader._reqs.push(d);
    rsPull(s);
    return d.promise;
  }
  function rsCancel(s, reason) {
    def(s, '_disturbed', true);
    if (s._state === 'closed') return resolved(undefined);
    if (s._state === 'errored') return rejected(s._err);
    def(s, '_q', []);
    def(s, '_qsize', 0);
    rsClose(s);
    var src = s._src;
    var r;
    try { r = typeof src.cancel === 'function' ? src.cancel.call(src, reason) : undefined; } catch (e) { return rejected(e); }
    return settled(r).then(function () { return undefined; });
  }

  function ReadableStreamDefaultReader(stream) {
    if (!(stream instanceof ReadableStream)) throw new TypeError("Failed to construct 'ReadableStreamDefaultReader': parameter 1 is not of type 'ReadableStream'.");
    if (stream._reader) throw new TypeError("Failed to construct 'ReadableStreamDefaultReader': ReadableStream is locked");
    def(this, '_s', stream);
    def(this, '_reqs', []);
    def(this, '_closed', deferred());
    def(stream, '_reader', this);
    if (stream._state === 'closed') this._closed.resolve(undefined);
    else if (stream._state === 'errored') { this._closed.reject(stream._err); this._closed.promise.catch(noop); }
  }
  methods(ReadableStreamDefaultReader.prototype, {
    read: function () {
      if (!this._s) return rejected(new TypeError("Failed to execute 'read' on 'ReadableStreamDefaultReader': This readable stream reader has been released and cannot be used to read from its previous owner stream"));
      return rsRead(this._s);
    },
    releaseLock: function () {
      var s = this._s;
      if (!s) return;
      var e = new TypeError('Releasing reader');
      this._reqs.splice(0).forEach(function (r) { r.reject(e); });
      if (s._state === 'readable') this._closed.reject(e);
      else { var d = deferred(); d.reject(e); def(this, '_closed', d); }
      this._closed.promise.catch(noop);
      def(s, '_reader', null);
      def(this, '_s', null);
    },
    cancel: function (r) {
      return this._s ? rsCancel(this._s, r) : rejected(new TypeError('This readable stream reader has been released'));
    }
  });
  getter(ReadableStreamDefaultReader.prototype, 'closed', function () { return this._closed.promise; });
  G.ReadableStreamDefaultReader = ReadableStreamDefaultReader;

  // Leitor BYOB simples: copia o próximo pedaço na visão dada (o resto
  // volta para a frente da fila).
  function ReadableStreamBYOBReader(stream) { ReadableStreamDefaultReader.call(this, stream); }
  ReadableStreamBYOBReader.prototype = Object.create(ReadableStreamDefaultReader.prototype);
  def(ReadableStreamBYOBReader.prototype, 'constructor', ReadableStreamBYOBReader);
  def(ReadableStreamBYOBReader.prototype, 'read', function (view) {
    if (!view || view.byteLength === undefined) return rejected(new TypeError("Failed to execute 'read' on 'ReadableStreamBYOBReader': parameter 1 is not of type 'ArrayBufferView'."));
    var self = this;
    var dst = hasU8 && view.buffer ? new G.Uint8Array(view.buffer, view.byteOffset || 0, view.byteLength) : view;
    return ReadableStreamDefaultReader.prototype.read.call(this).then(function (r) {
      if (r.done) return { value: dst.subarray ? dst.subarray(0, 0) : [], done: true };
      var src = asBytes(r.value);
      var n = Math.min(src.length, dst.length);
      for (var i = 0; i < n; i++) dst[i] = src[i];
      if (n < src.length) {
        var s = self._s;
        var rest = src.subarray ? src.subarray(n) : src.slice(n);
        s._q.unshift({ v: rest, n: 1 });
        def(s, '_qsize', s._qsize + 1);
        if (s._state === 'closed') { def(s, '_state', 'readable'); def(s, '_closeReq', true); }
      }
      return { value: dst.subarray ? dst.subarray(0, n) : dst.slice(0, n), done: false };
    });
  });
  G.ReadableStreamBYOBReader = ReadableStreamBYOBReader;

  function iterate(s, preventCancel) {
    var rd = s.getReader();
    var finished = false;
    var it = {
      next: function () {
        if (finished) return resolved({ value: undefined, done: true });
        return rd.read().then(function (r) {
          if (r.done) { finished = true; rd.releaseLock(); }
          return r;
        }, function (e) { finished = true; rd.releaseLock(); throw e; });
      },
      'return': function (v) {
        if (finished) return resolved({ value: v, done: true });
        finished = true;
        var p = preventCancel ? resolved(undefined) : rd.cancel(v);
        rd.releaseLock();
        return p.then(function () { return { value: v, done: true }; });
      }
    };
    if (G.Symbol && typeof G.Symbol.asyncIterator === 'symbol') it[G.Symbol.asyncIterator] = function () { return this; };
    return it;
  }

  function tee(s) {
    var rd = s.getReader();
    var reading = false;
    var canceled = [false, false];
    var reasons = [undefined, undefined];
    var ctrls = [];
    var cancelDone = deferred();
    function pull() {
      if (reading) return resolved(undefined);
      reading = true;
      rd.read().then(function (r) {
        reading = false;
        if (r.done) {
          ctrls.forEach(function (c, i) { if (!canceled[i]) { try { c.close(); } catch (e) { /* já fechado */ } } });
          cancelDone.resolve(undefined);
          return;
        }
        ctrls.forEach(function (c, i) { if (!canceled[i]) { try { c.enqueue(r.value); } catch (e) { /* ramo fechado */ } } });
      }, function (e) {
        reading = false;
        ctrls.forEach(function (c) { try { c.error(e); } catch (x) { /* já com erro */ } });
        cancelDone.resolve(undefined);
      });
      return resolved(undefined);
    }
    function cancel(i) {
      return function (reason) {
        canceled[i] = true;
        reasons[i] = reason;
        if (canceled[0] && canceled[1]) rd.cancel(reasons).then(cancelDone.resolve, cancelDone.resolve);
        return cancelDone.promise;
      };
    }
    return [0, 1].map(function (i) {
      return new ReadableStream({ start: function (c) { ctrls[i] = c; }, pull: pull, cancel: cancel(i) });
    });
  }

  function pipe(src, dest, o) {
    if (!(src instanceof ReadableStream)) return rejected(new TypeError("Failed to execute 'pipeTo' on 'ReadableStream': Illegal invocation"));
    if (!(dest instanceof WritableStream)) return rejected(new TypeError("Failed to execute 'pipeTo' on 'ReadableStream': parameter 1 is not of type 'WritableStream'."));
    if (src._reader) return rejected(new TypeError("Failed to execute 'pipeTo' on 'ReadableStream': Cannot pipe a locked stream"));
    if (dest._writer) return rejected(new TypeError("Failed to execute 'pipeTo' on 'ReadableStream': Cannot pipe to a locked stream"));
    var rd = src.getReader();
    var wr = dest.getWriter();
    var done = deferred();
    var finished = false;
    var last = resolved(undefined);
    var sig = o.signal;
    function finish(err, isErr) {
      if (finished) return;
      finished = true;
      if (sig) sig.removeEventListener('abort', onAbort);
      last.then(noop, noop).then(function () {
        rd.releaseLock();
        wr.releaseLock();
        if (isErr) done.reject(err); else done.resolve(undefined);
      });
    }
    function srcFailed(e) {
      if (!o.preventAbort) wr.abort(e).then(function () { finish(e, true); }, function () { finish(e, true); });
      else finish(e, true);
    }
    function destFailed(e) {
      if (!o.preventCancel) rd.cancel(e).then(function () { finish(e, true); }, function () { finish(e, true); });
      else finish(e, true);
    }
    function onAbort() {
      var e = sig.reason;
      var acts = [];
      if (!o.preventAbort) acts.push(wr.abort(e));
      if (!o.preventCancel) acts.push(rd.cancel(e));
      Promise.all(acts).then(function () { finish(e, true); }, function () { finish(e, true); });
    }
    function step() {
      if (finished) return;
      wr.ready.then(function () {
        if (finished) return;
        return rd.read().then(function (r) {
          if (finished) return;
          if (r.done) {
            if (o.preventClose) { finish(); return; }
            last.then(function () { return wr.close(); }).then(function () { finish(); }, function (e) { finish(e, true); });
            return;
          }
          last = wr.write(r.value);
          last.catch(noop);
          step();
        }, srcFailed);
      }, destFailed);
    }
    if (sig) {
      if (sig.aborted) { onAbort(); return done.promise; }
      sig.addEventListener('abort', onAbort);
    }
    wr.closed.then(null, function (e) { if (!finished) destFailed(e); });
    rd.closed.then(null, function (e) { if (!finished) srcFailed(e); });
    step();
    return done.promise;
  }

  methods(ReadableStream.prototype, {
    getReader: function (opts) {
      var mode = opts && opts.mode !== undefined ? String(opts.mode) : undefined;
      if (mode !== undefined && mode !== 'byob') throw new TypeError("Failed to execute 'getReader' on 'ReadableStream': The provided value '" + mode + "' is not a valid enum value of type ReadableStreamReaderMode.");
      return mode === 'byob' ? new ReadableStreamBYOBReader(this) : new ReadableStreamDefaultReader(this);
    },
    cancel: function (r) {
      if (this._reader) return rejected(new TypeError("Failed to execute 'cancel' on 'ReadableStream': Cannot cancel a locked stream"));
      return rsCancel(this, r);
    },
    pipeThrough: function (pair, opts) {
      if (this._reader) throw new TypeError("Failed to execute 'pipeThrough' on 'ReadableStream': Cannot pipe a locked stream");
      if (!pair || !pair.writable || !pair.readable) throw new TypeError("Failed to execute 'pipeThrough' on 'ReadableStream': Failed to read the 'readable' property");
      pipe(this, pair.writable, opts || {}).catch(noop);
      return pair.readable;
    },
    pipeTo: function (dest, opts) { return pipe(this, dest, opts || {}); },
    tee: function () { return tee(this); },
    values: function (opts) { return iterate(this, !!(opts && opts.preventCancel)); }
  });
  getter(ReadableStream.prototype, 'locked', function () { return !!this._reader; });
  if (G.Symbol && typeof G.Symbol.asyncIterator === 'symbol') def(ReadableStream.prototype, G.Symbol.asyncIterator, ReadableStream.prototype.values);
  ReadableStream.from = function (src) {
    if (src instanceof ReadableStream) return src;
    var it;
    if (G.Symbol && src && typeof src[G.Symbol.asyncIterator] === 'function') it = src[G.Symbol.asyncIterator]();
    else if (G.Symbol && src && typeof src[G.Symbol.iterator] === 'function') it = src[G.Symbol.iterator]();
    else throw new TypeError("Failed to execute 'from' on 'ReadableStream': The provided value is not iterable.");
    return new ReadableStream({
      pull: function (c) {
        return settled(it.next()).then(function (r) {
          if (r.done) c.close();
          else return settled(r.value).then(function (v) { c.enqueue(v); });
        });
      },
      cancel: function (r) { if (typeof it['return'] === 'function') return settled(it['return'](r)); }
    }, { highWaterMark: 0 });
  };
  G.ReadableStream = ReadableStream;

  // ------------------------------------------------------ WritableStream
  function WritableStream(sink, strategy) {
    if (!new.target) throw new TypeError("Failed to construct 'WritableStream': Please use the 'new' operator.");
    sink = sink == null ? {} : sink;
    var st = strategyOf(strategy, 1);
    var w = this;
    def(w, '_state', 'writable');
    def(w, '_sink', sink);
    def(w, '_hwm', st.hwm);
    def(w, '_size', st.size);
    def(w, '_q', []);
    def(w, '_qsize', 0);
    def(w, '_writer', null);
    def(w, '_err', undefined);
    def(w, '_busy', false);
    def(w, '_closing', false);
    def(w, '_started', false);
    var ctrl = Object.create(WritableStreamDefaultController.prototype);
    def(ctrl, '_w', w);
    def(ctrl, '_abort', G.AbortController ? new G.AbortController() : null);
    def(w, '_ctrl', ctrl);
    var r = typeof sink.start === 'function' ? sink.start.call(sink, ctrl) : undefined;
    settled(r).then(function () { def(w, '_started', true); wsAdvance(w); }, function (e) { wsError(w, e); });
  }
  function WritableStreamDefaultController() { illegal(); }
  methods(WritableStreamDefaultController.prototype, {
    error: function (e) { wsError(this._w, e); }
  });
  getter(WritableStreamDefaultController.prototype, 'signal', function () { return this._abort ? this._abort.signal : undefined; });
  G.WritableStreamDefaultController = WritableStreamDefaultController;

  function pendingReady() { var d = deferred(); d.pending = true; return d; }
  function wsUpdateReady(w) {
    var wr = w._writer;
    if (!wr || w._state !== 'writable') return;
    var bp = w._hwm - w._qsize <= 0;
    if (bp && !wr._ready.pending) def(wr, '_ready', pendingReady());
    else if (!bp && wr._ready.pending) { wr._ready.pending = false; wr._ready.resolve(undefined); }
  }
  function wsWrite(w, chunk) {
    if (w._state === 'errored') return rejected(w._err);
    if (w._state !== 'writable' || w._closing) return rejected(new TypeError('Cannot write to a closing or closed WritableStream'));
    var n;
    try { n = chunkSize(w, chunk); } catch (e) { wsError(w, e); return rejected(e); }
    var d = deferred();
    w._q.push({ chunk: chunk, n: n, d: d });
    def(w, '_qsize', w._qsize + n);
    wsUpdateReady(w);
    wsAdvance(w);
    return d.promise;
  }
  function wsClose(w) {
    if (w._state === 'errored') return rejected(w._err);
    if (w._state !== 'writable' || w._closing) return rejected(new TypeError('Cannot close a closing or closed WritableStream'));
    var d = deferred();
    def(w, '_closing', true);
    w._q.push({ close: true, d: d });
    if (w._writer && w._writer._ready.pending) { w._writer._ready.pending = false; w._writer._ready.resolve(undefined); }
    wsAdvance(w);
    return d.promise;
  }
  function wsAdvance(w) {
    if (!w._started || w._busy || !w._q.length || w._state !== 'writable') return;
    var it = w._q[0];
    var k = w._sink;
    def(w, '_busy', true);
    var r;
    try {
      if (it.close) r = typeof k.close === 'function' ? k.close.call(k) : undefined;
      else r = typeof k.write === 'function' ? k.write.call(k, it.chunk, w._ctrl) : undefined;
    } catch (e) { r = rejected(e); }
    settled(r).then(function () {
      def(w, '_busy', false);
      if (w._state !== 'writable') return;
      w._q.shift();
      if (it.close) {
        def(w, '_state', 'closed');
        it.d.resolve(undefined);
        if (w._writer) w._writer._closed.resolve(undefined);
        return;
      }
      def(w, '_qsize', w._qsize - it.n);
      it.d.resolve(undefined);
      wsUpdateReady(w);
      wsAdvance(w);
    }, function (e) {
      def(w, '_busy', false);
      if (w._q[0] === it) w._q.shift();
      it.d.reject(e);
      wsError(w, e);
    });
  }
  function wsError(w, e) {
    if (w._state === 'errored' || w._state === 'closed') return;
    def(w, '_state', 'errored');
    def(w, '_err', e);
    w._q.splice(0).forEach(function (it) { it.d.reject(e); it.d.promise.catch(noop); });
    var wr = w._writer;
    if (wr) {
      wr._closed.reject(e);
      wr._closed.promise.catch(noop);
      if (wr._ready.pending) { wr._ready.pending = false; wr._ready.reject(e); }
      else { var d = deferred(); d.reject(e); def(wr, '_ready', d); }
      wr._ready.promise.catch(noop);
    }
  }
  function wsAbort(w, reason) {
    if (w._state === 'closed' || w._state === 'errored') return resolved(undefined);
    if (w._ctrl._abort) w._ctrl._abort.abort(reason);
    var k = w._sink;
    wsError(w, reason);
    var r;
    try { r = typeof k.abort === 'function' ? k.abort.call(k, reason) : undefined; } catch (e) { return rejected(e); }
    return settled(r).then(function () { return undefined; });
  }

  function WritableStreamDefaultWriter(w) {
    if (!(w instanceof WritableStream)) throw new TypeError("Failed to construct 'WritableStreamDefaultWriter': parameter 1 is not of type 'WritableStream'.");
    if (w._writer) throw new TypeError("Failed to construct 'WritableStreamDefaultWriter': Cannot create writer when WritableStream is locked");
    def(this, '_w', w);
    def(w, '_writer', this);
    def(this, '_closed', deferred());
    def(this, '_ready', pendingReady());
    if (w._state === 'closed') {
      this._closed.resolve(undefined);
      this._ready.pending = false;
      this._ready.resolve(undefined);
    } else if (w._state === 'errored') {
      this._closed.reject(w._err);
      this._closed.promise.catch(noop);
      this._ready.pending = false;
      this._ready.reject(w._err);
      this._ready.promise.catch(noop);
    } else {
      wsUpdateReady(w);
      if (!(w._hwm - w._qsize <= 0) && this._ready.pending) { this._ready.pending = false; this._ready.resolve(undefined); }
    }
  }
  function released() { return rejected(new TypeError('This writable stream writer has been released and cannot be used')); }
  methods(WritableStreamDefaultWriter.prototype, {
    write: function (c) { return this._w ? wsWrite(this._w, c) : released(); },
    close: function () { return this._w ? wsClose(this._w) : released(); },
    abort: function (r) { return this._w ? wsAbort(this._w, r) : released(); },
    releaseLock: function () {
      var w = this._w;
      if (!w) return;
      var e = new TypeError('Writer was released');
      if (w._state === 'writable' && !w._closing) this._closed.reject(e);
      else { var d = deferred(); d.reject(e); def(this, '_closed', d); }
      this._closed.promise.catch(noop);
      if (this._ready.pending) { this._ready.pending = false; this._ready.reject(e); }
      else { var r = deferred(); r.reject(e); def(this, '_ready', r); }
      this._ready.promise.catch(noop);
      def(w, '_writer', null);
      def(this, '_w', null);
    }
  });
  getter(WritableStreamDefaultWriter.prototype, 'closed', function () { return this._closed.promise; });
  getter(WritableStreamDefaultWriter.prototype, 'ready', function () { return this._ready.promise; });
  getter(WritableStreamDefaultWriter.prototype, 'desiredSize', function () {
    var w = this._w;
    if (!w) throw new TypeError('Writer was released');
    if (w._state === 'errored') return null;
    if (w._state === 'closed') return 0;
    return w._hwm - w._qsize;
  });
  G.WritableStreamDefaultWriter = WritableStreamDefaultWriter;
  methods(WritableStream.prototype, {
    getWriter: function () { return new WritableStreamDefaultWriter(this); },
    abort: function (r) {
      if (this._writer) return rejected(new TypeError("Failed to execute 'abort' on 'WritableStream': Cannot abort a locked stream"));
      return wsAbort(this, r);
    },
    close: function () {
      if (this._writer) return rejected(new TypeError("Failed to execute 'close' on 'WritableStream': Cannot close a locked stream"));
      return wsClose(this);
    }
  });
  getter(WritableStream.prototype, 'locked', function () { return !!this._writer; });
  G.WritableStream = WritableStream;

  // ------------------------------------------------------ TransformStream
  function TransformStream(tr, wStrategy, rStrategy) {
    if (!new.target) throw new TypeError("Failed to construct 'TransformStream': Please use the 'new' operator.");
    tr = tr == null ? {} : tr;
    var rc = null;
    var backpressure = true;
    var bpWait = null;
    var writable = null;
    function setBackpressure(v) {
      backpressure = v;
      if (!v && bpWait) { var d = bpWait; bpWait = null; d.resolve(undefined); }
    }
    function fail(e) {
      try { rc.error(e); } catch (x) { /* já com erro */ }
      if (writable) wsError(writable, e);
      setBackpressure(false);
    }
    var readable = new ReadableStream({
      start: function (c) { rc = c; },
      pull: function () { setBackpressure(false); },
      cancel: function (r) {
        var p = typeof tr.cancel === 'function' ? settled(tr.cancel.call(tr, r)) : resolved(undefined);
        if (writable) wsError(writable, r);
        return p;
      }
    }, rStrategy || { highWaterMark: 0 });
    var ctrl = Object.create(TransformStreamDefaultController.prototype);
    def(ctrl, '_rc', rc);
    def(ctrl, '_rs', readable);
    def(ctrl, '_fail', fail);
    // `null`, ou a promessa de que alguém voltou a ler.
    def(ctrl, '_room', function () { return backpressure ? (bpWait = bpWait || deferred()).promise : null; });
    def(ctrl, '_after', function () { if (!rsShouldPull(readable)) backpressure = true; });
    def(ctrl, '_terminate', function () {
      try { rc.close(); } catch (x) { /* já fechado */ }
      if (writable) wsError(writable, new TypeError('The transform stream has been terminated'));
    });
    var startP = settled(typeof tr.start === 'function' ? tr.start.call(tr, ctrl) : undefined);
    writable = new WritableStream({
      start: function () { return startP; },
      write: function (chunk) {
        function go() {
          var r;
          try { r = typeof tr.transform === 'function' ? tr.transform.call(tr, chunk, ctrl) : ctrl.enqueue(chunk); } catch (e) { return rejected(e); }
          return settled(r);
        }
        var p = backpressure ? (bpWait = bpWait || deferred()).promise.then(go) : go();
        return p.then(null, function (e) { fail(e); throw e; });
      },
      close: function () {
        var r;
        try { r = typeof tr.flush === 'function' ? tr.flush.call(tr, ctrl) : undefined; } catch (e) { fail(e); return rejected(e); }
        return settled(r).then(function () { try { rc.close(); } catch (x) { /* já fechado */ } }, function (e) { fail(e); throw e; });
      },
      abort: function (r) { fail(r); }
    }, wStrategy);
    def(this, '_readable', readable);
    def(this, '_writable', writable);
  }
  getter(TransformStream.prototype, 'readable', function () { return this._readable; });
  getter(TransformStream.prototype, 'writable', function () { return this._writable; });
  G.TransformStream = TransformStream;
  function TransformStreamDefaultController() { illegal(); }
  methods(TransformStreamDefaultController.prototype, {
    enqueue: function (c) { this._rc.enqueue(c); this._after(); },
    error: function (e) { this._fail(e); },
    terminate: function () { this._terminate(); }
  });
  getter(TransformStreamDefaultController.prototype, 'desiredSize', function () { return this._rc.desiredSize; });
  G.TransformStreamDefaultController = TransformStreamDefaultController;

  // --------------------------------------------- estratégias de fila
  function ByteLengthQueuingStrategy(o) { def(this, '_hwm', Number(o && o.highWaterMark)); }
  getter(ByteLengthQueuingStrategy.prototype, 'highWaterMark', function () { return this._hwm; });
  def(ByteLengthQueuingStrategy.prototype, 'size', function (c) { return c.byteLength; });
  G.ByteLengthQueuingStrategy = ByteLengthQueuingStrategy;
  function CountQueuingStrategy(o) { def(this, '_hwm', Number(o && o.highWaterMark)); }
  getter(CountQueuingStrategy.prototype, 'highWaterMark', function () { return this._hwm; });
  def(CountQueuingStrategy.prototype, 'size', function () { return 1; });
  G.CountQueuingStrategy = CountQueuingStrategy;

  // ------------------------------------------- TextDecoder/EncoderStream
  function TextDecoderStream(label, opts) {
    var dec = new G.TextDecoder(label, opts);
    def(this, '_dec', dec);
    def(this, '_ts', new TransformStream({
      transform: function (chunk, c) { var t = dec.decode(asBytes(chunk), { stream: true }); if (t) c.enqueue(t); },
      flush: function (c) { var t = dec.decode(); if (t) c.enqueue(t); }
    }));
  }
  getter(TextDecoderStream.prototype, 'readable', function () { return this._ts.readable; });
  getter(TextDecoderStream.prototype, 'writable', function () { return this._ts.writable; });
  getter(TextDecoderStream.prototype, 'encoding', function () { return this._dec.encoding; });
  getter(TextDecoderStream.prototype, 'fatal', function () { return this._dec.fatal; });
  getter(TextDecoderStream.prototype, 'ignoreBOM', function () { return this._dec.ignoreBOM; });
  G.TextDecoderStream = TextDecoderStream;
  function TextEncoderStream() {
    var pending = '';
    def(this, '_ts', new TransformStream({
      transform: function (chunk, c) {
        var s = pending + String(chunk);
        pending = '';
        // Um par substituto partido entre pedaços espera o resto.
        var last = s.charCodeAt(s.length - 1);
        if (last >= 0xd800 && last <= 0xdbff) { pending = s.slice(-1); s = s.slice(0, -1); }
        if (s) c.enqueue(bytes(N.textEncode(s)));
      },
      flush: function (c) { if (pending) c.enqueue(bytes(N.textEncode('�'))); }
    }));
  }
  getter(TextEncoderStream.prototype, 'readable', function () { return this._ts.readable; });
  getter(TextEncoderStream.prototype, 'writable', function () { return this._ts.writable; });
  getter(TextEncoderStream.prototype, 'encoding', function () { return 'utf-8'; });
  G.TextEncoderStream = TextEncoderStream;

  // ------------------------------------- CompressionStream e o inverso
  // O trabalho é do lado nativo (flate.rs); daqui se puxa um pedaço por
  // vez, e só enquanto alguém lê o outro lado.
  function flateStream(self, name, args, compress) {
    var fail = "Failed to construct '" + name + "': ";
    if (!args.length) throw new TypeError(fail + '1 argument required, but only 0 present.');
    var format = String(args[0]);
    if (['gzip', 'deflate', 'deflate-raw'].indexOf(format) < 0) throw new TypeError(fail + "Unsupported compression format: '" + format + "'");
    var id = 0;
    function open() { if (!id) id = N.flateNew(format, compress); }
    function free() { if (id > 0) N.flateFree(id); id = -1; }
    function drain(c) {
      for (;;) {
        var out = id > 0 ? N.flatePull(id) : null;
        if (out === null) return undefined;
        if (typeof out === 'string') { free(); throw new TypeError(out); }
        c.enqueue(out);
        var room = c._room();
        if (room) return room.then(function () { return drain(c); });
      }
    }
    def(self, '_ts', new TransformStream({
      transform: function (chunk, c) {
        if (!G.ArrayBuffer.isView(chunk) && !(chunk instanceof G.ArrayBuffer)) { free(); throw new TypeError("The provided value is not of type '(ArrayBuffer or ArrayBufferView)'"); }
        open();
        if (id > 0) N.flatePush(id, asBytes(chunk));
        return drain(c);
      },
      flush: function (c) {
        open();
        if (id > 0) N.flatePush(id);
        return settled(drain(c)).then(free, function (e) { free(); throw e; });
      },
      cancel: free
    }));
  }
  function CompressionStream(format) {
    if (!new.target) throw new TypeError("Failed to construct 'CompressionStream': Please use the 'new' operator.");
    flateStream(this, 'CompressionStream', arguments, true);
  }
  function DecompressionStream(format) {
    if (!new.target) throw new TypeError("Failed to construct 'DecompressionStream': Please use the 'new' operator.");
    flateStream(this, 'DecompressionStream', arguments, false);
  }
  [CompressionStream, DecompressionStream].forEach(function (C) {
    getter(C.prototype, 'readable', function () { return this._ts.readable; });
    getter(C.prototype, 'writable', function () { return this._ts.writable; });
    G[C.name] = C;
  });

  // ------------------------------------------------- corpo vindo da rede
  // Os pedaços ficam no lado Rust (ids) até alguém pedir: `text()` junta e
  // decodifica tudo lá de uma vez; `body.getReader()` materializa um pedaço
  // como Uint8Array a cada leitura. O que ninguém lê segura a rede (ver
  // backlog.rs).
  //
  // Quem recebe da rede só guarda o `Inbox`: sem ninguém com o NetBody, os
  // pedaços já não servem e são soltos.
  function Inbox(reqId) {
    this.req = reqId;
    this.ids = [];
    this.done = false;
    this.err = null;
    this.ctrl = null;
    // Uma leitura espera o próximo pedaço.
    this.want = false;
    this.waiters = [];
    this.dropped = false;
  }
  methods(Inbox.prototype, {
    push: function (chunkId) {
      if (this.dropped || this.done) N.chunksFree([chunkId]);
      else {
        this.ids.push(chunkId);
        if (this.want) this.give();
      }
    },
    end: function (err) {
      if (this.done) return;
      this.done = true;
      this.err = err || null;
      if (err) this.free();
      if (this.ctrl && !this.ids.length) this.finish();
      this.waiters.splice(0).forEach(function (w) { w(); });
    },
    finish: function () {
      try { if (this.err) this.ctrl.error(this.err); else this.ctrl.close(); } catch (e) { /* cancelado */ }
    },
    // Entrega um pedaço à leitura que espera.
    give: function () {
      this.want = !this.ids.length;
      if (this.want) return;
      this.ctrl.enqueue(N.chunkBytes(this.ids.shift()));
      if (this.done && !this.ids.length) this.finish();
    },
    free: function () {
      N.chunksFree(this.ids);
      this.ids = [];
    },
    drop: function () {
      this.dropped = true;
      this.free();
    }
  });
  var lostBodies = new G.FinalizationRegistry(function (inbox) { inbox.drop(); });
  function NetBody(inbox) {
    this.inbox = inbox;
    lostBodies.register(this, inbox);
  }
  methods(NetBody.prototype, {
    take: function (native) {
      var self = this;
      var b = self.inbox;
      if (!b.done) N.bodyAll(b.req);
      return (b.done ? resolved(undefined) : new Promise(function (res) { b.waiters.push(res); })).then(function () {
        // `self` vive até aqui: enquanto se espera, o corpo tem dono.
        if (self.inbox.err) throw self.inbox.err;
        var ids = b.ids;
        b.ids = [];
        return native(ids);
      });
    },
    stream: function () {
      var self = this;
      return new ReadableStream({
        start: function (c) {
          self.inbox.ctrl = c;
          if (self.inbox.done && !self.inbox.ids.length) self.inbox.finish();
        },
        pull: function () { self.inbox.give(); },
        cancel: function () {
          self.inbox.drop();
          if (!self.inbox.done) N.fetchAbort(self.inbox.req);
        }
      }, { highWaterMark: 0 });
    }
  });
