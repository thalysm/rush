  // ---------------------------------------- Encrypted Media Extensions
  // As classes da EME (W3C). Quem casa a configuração, guarda as chaves e
  // decifra é o CDM do processo do navegador (`rush-cdm`): cada operação
  // vira um pedido `N.emeSend(...)` com um número, e a resposta chega pelo
  // gancho `N.emeHook` (que também traz o `encrypted` do demuxer do MSE).
  // Só key systems que funcionam de verdade são aceitos: o resto é
  // `NotSupportedError`.
  var emeNext = 0;
  var emePending = Object.create(null);
  var emeSessions = Object.create(null);
  var REQUIREMENTS = ['required', 'optional', 'not-allowed'];
  var SESSION_TYPES = ['temporary', 'persistent-license'];
  var HDCP = ['1.0', '1.1', '1.2', '1.3', '1.4', '2.0', '2.1', '2.2', '2.3'];

  function emeId() { return ++emeNext; }
  function emeError(name, msg) {
    return name === 'TypeError' ? new TypeError(msg) : new DOMException(msg, name);
  }
  // Um pedido ao CDM; `then(valor)` transforma o valor da resposta.
  function emeCall(kind, args, then) {
    return new Promise(function (res, rej) {
      var req = emeId();
      emePending[req] = { res: res, rej: rej, then: then };
      try {
        N.emeSend.apply(null, [kind, req].concat(args));
      } catch (e) {
        delete emePending[req];
        rej(e);
      }
    });
  }
  // Cópia dos bytes de um BufferSource (`ArrayBuffer` ou vista).
  function emeBytes(v, what) {
    if (v instanceof ArrayBuffer) return new Uint8Array(v.slice(0));
    if (v && ArrayBuffer.isView(v)) return new Uint8Array(v.buffer.slice(v.byteOffset, v.byteOffset + v.byteLength));
    throw new TypeError("Failed to execute '" + what + "': parameter is not of type 'ArrayBuffer' or 'ArrayBufferView'.");
  }
  function emeQueue(f) { N.postTask(f); }
  function emeFire(t, e) { dispatch(t, e); }
  function trusted(C, type, init) {
    trustedFlag = true;
    try { return new C(type, init); } finally { trustedFlag = false; }
  }

  // Eventos.
  var MediaKeyMessageEvent = eventClass('MediaKeyMessageEvent', Event, { messageType: 'license-request', message: null });
  var MediaEncryptedEvent = eventClass('MediaEncryptedEvent', Event, { initDataType: '', initData: null });

  // Conversão dos dicionários (WebIDL) para o JSON que o CDM lê.
  function emeEnum(v, list, what, dflt) {
    if (v === undefined) return dflt;
    v = String(v);
    if (list.indexOf(v) < 0) throw new TypeError("Failed to execute 'requestMediaKeySystemAccess' on 'Navigator': The provided value '" + v + "' is not a valid enum value of type " + what + '.');
    return v;
  }
  function emeStrings(v) {
    if (v === undefined || v === null) return [];
    if (typeof v !== 'object' || typeof v[Symbol.iterator] !== 'function') throw new TypeError("Failed to execute 'requestMediaKeySystemAccess' on 'Navigator': The provided value cannot be converted to a sequence.");
    return Array.from(v, String);
  }
  function emeCaps(v) {
    if (v === undefined || v === null) return [];
    if (typeof v !== 'object' || typeof v[Symbol.iterator] !== 'function') throw new TypeError("Failed to execute 'requestMediaKeySystemAccess' on 'Navigator': The provided value cannot be converted to a sequence.");
    return Array.from(v, function (c) {
      c = c || {};
      return {
        contentType: c.contentType === undefined ? '' : String(c.contentType),
        encryptionScheme: c.encryptionScheme === undefined || c.encryptionScheme === null ? null : String(c.encryptionScheme),
        robustness: c.robustness === undefined ? '' : String(c.robustness)
      };
    });
  }
  function emeConfig(c) {
    c = c || {};
    var o = {
      label: c.label === undefined ? '' : String(c.label),
      initDataTypes: emeStrings(c.initDataTypes),
      audioCapabilities: emeCaps(c.audioCapabilities),
      videoCapabilities: emeCaps(c.videoCapabilities),
      distinctiveIdentifier: emeEnum(c.distinctiveIdentifier, REQUIREMENTS, 'MediaKeysRequirement', 'optional'),
      persistentState: emeEnum(c.persistentState, REQUIREMENTS, 'MediaKeysRequirement', 'optional')
    };
    if (c.sessionTypes !== undefined) o.sessionTypes = emeStrings(c.sessionTypes);
    return o;
  }
  function emeCopy(c) { return JSON.parse(JSON.stringify(c)); }

  // MediaKeySystemAccess
  var MediaKeySystemAccess = iface('MediaKeySystemAccess');
  getter(MediaKeySystemAccess.prototype, 'keySystem', function () { return this._ks; });
  methods(MediaKeySystemAccess.prototype, {
    getConfiguration: function () { return emeCopy(this._cfg); },
    createMediaKeys: function () {
      var ks = this._ks, cfg = this._cfg;
      var keys = emeId();
      return emeCall('keys', [keys, ks, JSON.stringify(cfg)], function (path) {
        var mk = Object.create(MediaKeys.prototype);
        def(mk, '_id', keys);
        // 'decrypt' (o Rush decifra e decodifica) ou 'protected' (o
        // pipeline do sistema toca; o MSE do elemento repassa os segmentos).
        def(mk, '_path', path === 'protected' ? 'protected' : 'decrypt');
        def(mk, '_ks', ks);
        def(mk, '_cfg', cfg);
        def(mk, '_el', null);
        return mk;
      });
    }
  });

  // MediaKeys
  var MediaKeys = iface('MediaKeys');
  methods(MediaKeys.prototype, {
    createSession: function (type) {
      type = type === undefined ? 'temporary' : String(type);
      if (SESSION_TYPES.indexOf(type) < 0) throw new TypeError("Failed to execute 'createSession' on 'MediaKeys': The provided value '" + type + "' is not a valid enum value of type MediaKeySessionType.");
      var allowed = this._cfg.sessionTypes || ['temporary'];
      if (allowed.indexOf(type) < 0) throw new DOMException("Failed to execute 'createSession' on 'MediaKeys': Unsupported session type.", 'NotSupportedError');
      var s = Object.create(MediaKeySession.prototype);
      var id = emeId();
      def(s, '_id', id);
      def(s, '_type', type);
      def(s, '_sid', '');
      def(s, '_exp', NaN);
      def(s, '_state', 'new');
      def(s, '_callable', false);
      def(s, '_map', Object.create(MediaKeyStatusMap.prototype));
      def(s._map, '_e', []);
      var done;
      def(s, '_closed', new Promise(function (r) { done = r; }));
      def(s, '_done', done);
      emeSessions[id] = s;
      N.emeSend('session', this._id, id, type);
      return s;
    },
    setServerCertificate: function (cert) {
      var b;
      try { b = emeBytes(cert, 'setServerCertificate'); } catch (e) { return rejected(e); }
      if (!b.length) return rejected(new TypeError("Failed to execute 'setServerCertificate' on 'MediaKeys': The serverCertificate parameter is empty."));
      return emeCall('cert', [this._id, b], function (v) { return !!v; });
    },
    getStatusForPolicy: function (policy) {
      var v = policy && policy.minHdcpVersion;
      if (v !== undefined && v !== null) {
        v = String(v);
        if (HDCP.indexOf(v) < 0) return rejected(new TypeError("Failed to execute 'getStatusForPolicy' on 'MediaKeys': The provided value '" + v + "' is not a valid enum value of type HDCPVersion."));
      } else v = null;
      return emeCall('policy', [this._id, v], function (s) { return s; });
    }
  });

  // MediaKeyStatusMap: entradas ordenadas pelo KID (tamanho, depois bytes).
  var MediaKeyStatusMap = iface('MediaKeyStatusMap');
  function kidOf(v) {
    if (v instanceof ArrayBuffer) return new Uint8Array(v);
    if (v && ArrayBuffer.isView(v)) return new Uint8Array(v.buffer, v.byteOffset, v.byteLength);
    throw new TypeError("Failed to execute 'get' on 'MediaKeyStatusMap': parameter 1 is not of type 'ArrayBuffer' or 'ArrayBufferView'.");
  }
  function kidEq(a, b) {
    if (a.length !== b.length) return false;
    for (var i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
    return true;
  }
  function kidCmp(a, b) {
    if (a.length !== b.length) return a.length - b.length;
    for (var i = 0; i < a.length; i++) if (a[i] !== b[i]) return a[i] - b[i];
    return 0;
  }
  function mapFind(m, k) {
    var u = kidOf(k);
    for (var i = 0; i < m._e.length; i++) if (kidEq(m._e[i][0], u)) return m._e[i];
    return null;
  }
  function mapIter(m, f) {
    var a = m._e.map(function (e) { return f(e[0].slice().buffer, e[1]); });
    return a[Symbol.iterator]();
  }
  getter(MediaKeyStatusMap.prototype, 'size', function () { return this._e.length; });
  methods(MediaKeyStatusMap.prototype, {
    has: function (k) { return !!mapFind(this, k); },
    get: function (k) { var e = mapFind(this, k); return e ? e[1] : undefined; },
    forEach: function (cb, thisArg) {
      var self = this;
      this._e.slice().forEach(function (e) { cb.call(thisArg, e[1], e[0].slice().buffer, self); });
    },
    entries: function () { return mapIter(this, function (k, v) { return [k, v]; }); },
    keys: function () { return mapIter(this, function (k) { return k; }); },
    values: function () { return mapIter(this, function (k, v) { return v; }); }
  });
  def(MediaKeyStatusMap.prototype, Symbol.iterator, MediaKeyStatusMap.prototype.entries);

  // MediaKeySession
  var MediaKeySession = iface('MediaKeySession', Object.create(ETP));
  defineHandler(MediaKeySession.prototype, 'message');
  defineHandler(MediaKeySession.prototype, 'keystatuseschange');
  getter(MediaKeySession.prototype, 'sessionId', function () { return this._sid; });
  getter(MediaKeySession.prototype, 'expiration', function () { return this._exp; });
  getter(MediaKeySession.prototype, 'closed', function () { return this._closed; });
  getter(MediaKeySession.prototype, 'keyStatuses', function () { return this._map; });
  function sessionGone(s) { return s._state === 'closing' || s._state === 'closed'; }
  function sessionCall(s, what, kind, args, then) {
    if (sessionGone(s)) return rejected(new DOMException("Failed to execute '" + what + "' on 'MediaKeySession': The session is already closed.", 'InvalidStateError'));
    if (!s._callable) return rejected(new DOMException("Failed to execute '" + what + "' on 'MediaKeySession': The session is not yet initialized.", 'InvalidStateError'));
    return emeCall(kind, [s._id].concat(args), then);
  }
  methods(MediaKeySession.prototype, {
    generateRequest: function (initDataType, initData) {
      var s = this;
      if (sessionGone(s)) return rejected(new DOMException("Failed to execute 'generateRequest' on 'MediaKeySession': The session is already closed.", 'InvalidStateError'));
      if (s._state !== 'new') return rejected(new DOMException("Failed to execute 'generateRequest' on 'MediaKeySession': The session is already initialized.", 'InvalidStateError'));
      initDataType = String(initDataType);
      if (!initDataType) return rejected(new TypeError("Failed to execute 'generateRequest' on 'MediaKeySession': The initDataType parameter is empty."));
      var b;
      try { b = emeBytes(initData, 'generateRequest'); } catch (e) { return rejected(e); }
      if (!b.length) return rejected(new TypeError("Failed to execute 'generateRequest' on 'MediaKeySession': The initData parameter is empty."));
      s._state = 'pending';
      return emeCall('generate', [s._id, initDataType, b], function (sid) {
        s._sid = String(sid);
        s._callable = true;
        s._state = 'open';
      });
    },
    load: function (sessionId) {
      var s = this;
      if (sessionGone(s)) return rejected(new DOMException("Failed to execute 'load' on 'MediaKeySession': The session is already closed.", 'InvalidStateError'));
      if (s._state !== 'new') return rejected(new DOMException("Failed to execute 'load' on 'MediaKeySession': The session is already initialized.", 'InvalidStateError'));
      sessionId = String(sessionId);
      if (!sessionId) return rejected(new TypeError("Failed to execute 'load' on 'MediaKeySession': The sessionId parameter is empty."));
      if (s._type === 'temporary') return rejected(new TypeError("Failed to execute 'load' on 'MediaKeySession': The session type is not persistent."));
      s._state = 'pending';
      return emeCall('load', [s._id, sessionId], function (ok) {
        if (ok) { s._sid = sessionId; s._callable = true; s._state = 'open'; } else s._state = 'new';
        return !!ok;
      });
    },
    update: function (response) {
      var b;
      try { b = emeBytes(response, 'update'); } catch (e) { return rejected(e); }
      if (!b.length && this._callable && !sessionGone(this)) return rejected(new TypeError("Failed to execute 'update' on 'MediaKeySession': The response parameter is empty."));
      return sessionCall(this, 'update', 'update', [b]);
    },
    close: function () {
      var s = this;
      if (sessionGone(s)) return resolved(undefined);
      if (!s._callable) return rejected(new DOMException("Failed to execute 'close' on 'MediaKeySession': The session is not yet initialized.", 'InvalidStateError'));
      s._state = 'closing';
      return emeCall('close', [s._id], function () {});
    },
    remove: function () {
      return sessionCall(this, 'remove', 'remove', []);
    }
  });

  // HTMLMediaElement: `mediaKeys`, `setMediaKeys`.
  getter(MP, 'mediaKeys', function () { return this.__mk || null; });
  def(MP, 'setMediaKeys', function (mk) {
    var el = this;
    if (mk === undefined) mk = null;
    if (mk !== null && !(mk instanceof MediaKeys)) return rejected(new TypeError("Failed to execute 'setMediaKeys' on 'HTMLMediaElement': parameter 1 is not of type 'MediaKeys'."));
    if ((el.__mk || null) === mk) return resolved(undefined);
    if (el.__mkBusy) return rejected(new DOMException("Failed to execute 'setMediaKeys' on 'HTMLMediaElement': Another update is in progress.", 'InvalidStateError'));
    if (mk && mk._el && mk._el !== el) return rejected(new DOMException("Failed to execute 'setMediaKeys' on 'HTMLMediaElement': The MediaKeys object is already in use by another media element.", 'QuotaExceededError'));
    def(el, '__mkBusy', true);
    return new Promise(function (res) {
      emeQueue(function () {
        if (el.__mk) el.__mk._el = null;
        def(el, '__mk', mk);
        if (mk) mk._el = el;
        N.emeSetKeys(el, mk ? mk._id : -1, !!(mk && mk._path === 'protected'));
        def(el, '__mkBusy', false);
        res(undefined);
      });
    });
  });

  // O gancho: respostas e eventos do CDM, e `encrypted` do MSE.
  N.emeHook(function () {
    var items = N.emeTake();
    for (var i = 0; i < items.length; i++) {
      var it = items[i], p, s;
      switch (it[0]) {
        case 'done':
          p = emePending[it[1]];
          if (!p) break;
          delete emePending[it[1]];
          try { p.res(p.then ? p.then(it[2]) : it[2]); } catch (e) { p.rej(e); }
          break;
        case 'fail':
          p = emePending[it[1]];
          if (!p) break;
          delete emePending[it[1]];
          p.rej(emeError(it[2], it[3]));
          break;
        case 'message':
          s = emeSessions[it[1]];
          if (!s || sessionGone(s)) break;
          (function (s, type, data) {
            emeQueue(function () {
              emeFire(s, trusted(MediaKeyMessageEvent, 'message', { messageType: type, message: data }));
            });
          })(s, it[2], it[3]);
          break;
        case 'statuses':
          s = emeSessions[it[1]];
          if (!s) break;
          var e = [];
          for (var j = 0; j < it[2].length; j += 2) e.push([new Uint8Array(it[2][j]), it[2][j + 1]]);
          e.sort(function (a, b) { return kidCmp(a[0], b[0]); });
          s._map._e = e;
          s._exp = it[3];
          (function (s) {
            emeQueue(function () { emeFire(s, trusted(Event, 'keystatuseschange')); });
          })(s);
          break;
        case 'closed':
          s = emeSessions[it[1]];
          if (!s) break;
          delete emeSessions[it[1]];
          s._state = 'closed';
          s._callable = false;
          s._map._e = [];
          s._done(it[2]);
          break;
        case 'encrypted':
          (function (el, type, data) {
            emeFire(el, trusted(MediaEncryptedEvent, 'encrypted', { initDataType: type, initData: data }));
          })(it[1], it[2], it[3]);
          break;
      }
    }
  });

  // navigator.requestMediaKeySystemAccess
  Object.defineProperty(Navigator.prototype, 'requestMediaKeySystemAccess', {
    value: function requestMediaKeySystemAccess(keySystem, supportedConfigurations) {
      if (arguments.length < 2) return rejected(new TypeError("Failed to execute 'requestMediaKeySystemAccess' on 'Navigator': 2 arguments required, but only " + arguments.length + ' present.'));
      keySystem = String(keySystem);
      if (!keySystem) return rejected(new TypeError("Failed to execute 'requestMediaKeySystemAccess' on 'Navigator': The keySystem parameter is empty."));
      var cfgs;
      try {
        if (!supportedConfigurations || typeof supportedConfigurations[Symbol.iterator] !== 'function') throw new TypeError("Failed to execute 'requestMediaKeySystemAccess' on 'Navigator': The provided value cannot be converted to a sequence.");
        cfgs = Array.from(supportedConfigurations, emeConfig);
      } catch (e) { return rejected(e); }
      if (!cfgs.length) return rejected(new TypeError("Failed to execute 'requestMediaKeySystemAccess' on 'Navigator': The supportedConfigurations parameter is empty."));
      return emeCall('access', [keySystem, JSON.stringify(cfgs)], function (json) {
        var a = Object.create(MediaKeySystemAccess.prototype);
        def(a, '_ks', keySystem);
        def(a, '_cfg', JSON.parse(json));
        return a;
      });
    },
    writable: true, enumerable: true, configurable: true
  });
