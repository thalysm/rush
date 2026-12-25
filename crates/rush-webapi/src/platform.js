  // ================================================== plataforma
  // Serviços do navegador pela porta de plataforma (platform.rs): a página
  // chama N.platformCall(método, args, cb) e a resposta chega como tarefa.
  // Colado no prelúdio na marca @plataforma@ (vê os auxiliares de lá).
  // Sem porta (N.hasPlatform() falso), as APIs que dependem dela não são
  // instaladas: detecção de recurso honesta.
  var HAS_PLATFORM = !!N.hasPlatform();
  var listenerErrors = 0;
  var releaseAllLocks = function () {};

  // "Nome: mensagem" do navegador → DOMException (ou TypeError).
  function platformError(s) {
    s = String(s);
    var i = s.indexOf(': ');
    var name = i > 0 ? s.slice(0, i) : 'UnknownError';
    var msg = i > 0 ? s.slice(i + 2) : s;
    if (name === 'TypeError') return new TypeError(msg);
    return new DOMException(msg, name);
  }
  function pcall(method, args, cb) {
    return N.platformCall(method, args || [], cb || function () {});
  }
  function pcallP(method, args) {
    return new Promise(function (res, rej) {
      var ok = N.platformCall(method, args || [], function (e, v) {
        if (e != null) rej(platformError(e)); else res(v);
      });
      if (!ok) rej(new DOMException('Serviço indisponível', 'NotSupportedError'));
    });
  }
  function permissionP(name, prompt) {
    return new Promise(function (res) {
      if (!N.permission(name, !!prompt, hasActivation(), function (e, st) { res(st); })) res('denied');
    });
  }
  var platformListeners = Object.create(null);
  function onPlatform(name, fn) {
    (platformListeners[name] || (platformListeners[name] = [])).push(fn);
  }
  function platformDispatch(name, data) {
    var l = platformListeners[name];
    if (!l) return;
    for (var i = 0; i < l.length; i++) {
      try { l[i](data); } catch (e) { reportException(e); }
    }
  }
  // "Limpar dados" apagou o que este site guardou: a cópia da página também.
  onPlatform('storage.cleared', function () { N.storageClear(0); N.storageClear(1); });
  function hasActivation() { return N.now() - lastActivation < 5000; }
  function consumeActivation() { lastActivation = -Infinity; }
  function fireSimple(target, type, init) {
    return dispatch(target, trusted(Event, type, init || {}));
  }

  // ------------------------------------------- clone estruturado em texto
  // Serializa para guardar (IndexedDB) ou mandar a outro processo
  // (BroadcastChannel, Service Worker). Cada objeto vira {t: tipo, i: id}
  // (referências repetidas e ciclos viram {t:'r', i}); primitivos vão crus.
  function cloneError(what) {
    return new DOMException(what + ' could not be cloned.', 'DataCloneError');
  }
  // `wire`: portas que viajam junto (messages.js), com a posição delas.
  function serializeTree(v, onObject, wire) {
    var ids = hasMap ? new Map() : null;
    var next = 0;
    function enc(v) {
      switch (typeof v) {
        case 'undefined': return { t: 'u' };
        case 'boolean': case 'string': return v;
        case 'number':
          if (v !== v) return { t: 'n', v: 'NaN' };
          if (v === Infinity) return { t: 'n', v: 'Infinity' };
          if (v === -Infinity) return { t: 'n', v: '-Infinity' };
          if (v === 0 && 1 / v < 0) return { t: 'n', v: '-0' };
          return v;
        case 'bigint': return { t: 'bi', v: String(v) };
        case 'symbol': throw cloneError('Symbol');
        case 'function': throw cloneError(String(v).slice(0, 40));
      }
      if (v === null) return null;
      if (ids.has(v)) return { t: 'r', i: ids.get(v) };
      var id = next++;
      ids.set(v, id);
      if (onObject) onObject(v);
      var i;
      if (Array.isArray(v)) {
        var a = [];
        for (i = 0; i < v.length; i++) a.push(i in v ? enc(v[i]) : { t: 'h' });
        var extra = [];
        Object.keys(v).forEach(function (k) { if (!(String(k >>> 0) === k && (k >>> 0) < v.length)) extra.push([k, enc(v[k])]); });
        return { t: 'A', i: id, v: a, x: extra };
      }
      if (v instanceof Date) return { t: 'D', i: id, v: v.getTime() };
      if (G.RegExp && v instanceof RegExp) return { t: 'R', i: id, s: v.source, f: v.flags };
      if (G.File && v instanceof G.File) return { t: 'F', i: id, ty: v.type, n: v.name, lm: v.lastModified, v: N.b64enc(v._b) };
      if (G.Blob && v instanceof G.Blob) return { t: 'Bl', i: id, ty: v.type, v: N.b64enc(v._b) };
      if (G.ArrayBuffer && v instanceof ArrayBuffer) return { t: 'B', i: id, v: N.b64enc(new Uint8Array(v)) };
      if (G.ArrayBuffer && ArrayBuffer.isView(v)) {
        var cn = Object.prototype.toString.call(v).slice(8, -1);
        return { t: 'V', i: id, c: cn, v: N.b64enc(new Uint8Array(v.buffer, v.byteOffset, v.byteLength)) };
      }
      if (hasMap && v instanceof Map) {
        var m = [];
        v.forEach(function (val, k) { m.push([enc(k), enc(val)]); });
        return { t: 'M', i: id, v: m };
      }
      if (typeof G.Set === 'function' && v instanceof Set) {
        var st = [];
        v.forEach(function (val) { st.push(enc(val)); });
        return { t: 'S', i: id, v: st };
      }
      if (v instanceof CryptoKey) return { t: 'Ck', i: id, v: enc(packKey(v)) };
      if (wire && wire.has(v)) return { t: 'P', i: id, v: wire.get(v) };
      if (v instanceof DOMException) return { t: 'Dx', i: id, n: v.name, m: v.message };
      if (v instanceof ImageData) return { t: 'Id', i: id, w: v.width, h: v.height, v: N.b64enc(new Uint8Array(v.data.buffer, v.data.byteOffset, v.data.byteLength)) };
      if (v instanceof G.ImageBitmap) return { t: 'Im', i: id, v: enc(bitmapPixels(v)) };
      if (v instanceof Error) return { t: 'E', i: id, n: String(v.name), m: String(v.message), s: v.stack ? String(v.stack) : '' };
      if (v instanceof Boolean) return { t: 'Bo', i: id, v: v.valueOf() };
      if (v instanceof Number) return { t: 'No', i: id, v: enc(v.valueOf()) };
      if (v instanceof String) return { t: 'St', i: id, v: v.valueOf() };
      if (uncloneable(v)) {
        throw cloneError(Object.prototype.toString.call(v));
      }
      var o = [];
      var keys = Object.keys(v);
      for (i = 0; i < keys.length; i++) o.push([keys[i], enc(v[keys[i]])]);
      return { t: 'O', i: id, v: o };
    }
    return enc(v);
  }
  function serialize(v) { return JSON.stringify(serializeTree(v)); }
  var VIEWS = { Int8Array: 1, Uint8Array: 1, Uint8ClampedArray: 1, Int16Array: 2, Uint16Array: 2, Int32Array: 4, Uint32Array: 4,
    Float16Array: 2, Float32Array: 4, Float64Array: 8, BigInt64Array: 8, BigUint64Array: 8, DataView: 1 };
  function deserializeTree(tree, ports) {
    var refs = [];
    function dec(x) {
      if (x === null || typeof x !== 'object') return x;
      var o, i;
      switch (x.t) {
        case 'u': return undefined;
        case 'n': return x.v === '-0' ? -0 : Number(x.v);
        case 'bi': return typeof G.BigInt === 'function' ? G.BigInt(x.v) : Number(x.v);
        case 'r': return refs[x.i];
        case 'A':
          o = new Array(x.v.length); refs[x.i] = o;
          for (i = 0; i < x.v.length; i++) { var e = x.v[i]; if (!(e && typeof e === 'object' && e.t === 'h')) o[i] = dec(e); }
          (x.x || []).forEach(function (p) { o[p[0]] = dec(p[1]); });
          return o;
        case 'D': return (refs[x.i] = new Date(x.v));
        case 'R': return (refs[x.i] = new RegExp(x.s, x.f));
        case 'F': return (refs[x.i] = new G.File([N.b64dec(x.v)], x.n, { type: x.ty, lastModified: x.lm }));
        case 'Bl': return (refs[x.i] = new G.Blob([N.b64dec(x.v)], { type: x.ty }));
        case 'B': return (refs[x.i] = N.b64dec(x.v).buffer);
        case 'V': {
          var u = N.b64dec(x.v);
          var C = G[x.c] || Uint8Array;
          var per = VIEWS[x.c] || 1;
          return (refs[x.i] = x.c === 'DataView' ? new DataView(u.buffer) : new C(u.buffer, 0, u.byteLength / per));
        }
        case 'M': o = new Map(); refs[x.i] = o; x.v.forEach(function (p) { o.set(dec(p[0]), dec(p[1])); }); return o;
        case 'S': o = new Set(); refs[x.i] = o; x.v.forEach(function (p) { o.add(dec(p)); }); return o;
        case 'P': return (refs[x.i] = ports[x.v]);
        case 'Dx': return (refs[x.i] = new DOMException(x.m, x.n));
        case 'Id': return (refs[x.i] = new ImageData(new Uint8ClampedArray(N.b64dec(x.v).buffer), x.w, x.h));
        case 'Im': return (refs[x.i] = bitmapFromPixels(dec(x.v)));
        case 'E': {
          var EC = { EvalError: 1, RangeError: 1, ReferenceError: 1, SyntaxError: 1, TypeError: 1, URIError: 1 }[x.n] ? G[x.n] : Error;
          o = new EC(x.m); if (EC === Error && x.n !== 'Error') o.name = x.n; if (x.s) o.stack = x.s;
          return (refs[x.i] = o);
        }
        case 'Ck': return (refs[x.i] = unpackKey(dec(x.v)));
        case 'Bo': return (refs[x.i] = Object(x.v));
        case 'No': return (refs[x.i] = Object(dec(x.v)));
        case 'St': return (refs[x.i] = Object(x.v));
        case 'O':
          o = {}; refs[x.i] = o;
          for (i = 0; i < x.v.length; i++) {
            Object.defineProperty(o, x.v[i][0], { value: dec(x.v[i][1]), writable: true, enumerable: true, configurable: true });
          }
          return o;
      }
      return undefined;
    }
    return dec(tree);
  }
  function deserialize(s) { return deserializeTree(JSON.parse(s)); }

  // Página com porta: as APIs abaixo existem de verdade.
  if (HAS_PLATFORM) {
    // ------------------------------------------------ BroadcastChannel
    // Entre documentos da mesma origem (outras abas e processos pelo
    // navegador; objetos do mesmo documento aqui mesmo).
    var bcLocal = [];
    var BroadcastChannel = function BroadcastChannel(name) {
      if (!new.target) throw new TypeError("Failed to construct 'BroadcastChannel': Please use the 'new' operator.");
      if (arguments.length < 1) throw new TypeError("Failed to construct 'BroadcastChannel': 1 argument required, but only 0 present.");
      def(this, '_name', String(name));
      def(this, '_closed', false);
      bcLocal.push(this);
    };
    BroadcastChannel.prototype = Object.create(ETP);
    def(BroadcastChannel.prototype, 'constructor', BroadcastChannel);
    getter(BroadcastChannel.prototype, 'name', function () { return this._name; });
    defineHandler(BroadcastChannel.prototype, 'message');
    defineHandler(BroadcastChannel.prototype, 'messageerror');
    function bcDeliver(name, data, from) {
      var origin = G.location.origin;
      bcLocal.slice().forEach(function (c) {
        if (c === from || c._closed || c._name !== name) return;
        var v;
        try { v = deserialize(data); } catch (e) { fireSimple(c, 'messageerror'); return; }
        dispatch(c, trusted(G.MessageEvent, 'message', { data: v, origin: origin }));
      });
    }
    methods(BroadcastChannel.prototype, {
      postMessage: function (message) {
        if (this._closed) throw new DOMException("Failed to execute 'postMessage' on 'BroadcastChannel': Channel is closed", 'InvalidStateError');
        var data = serialize(message);
        var self = this, name = this._name;
        N.postTask(function () { bcDeliver(name, data, self); });
        pcall('bc.post', [name, data]);
      },
      close: function () {
        def(this, '_closed', true);
        var i = bcLocal.indexOf(this);
        if (i >= 0) bcLocal.splice(i, 1);
      }
    });
    if (G.Symbol && G.Symbol.toStringTag) def(BroadcastChannel.prototype, G.Symbol.toStringTag, 'BroadcastChannel');
    G.BroadcastChannel = BroadcastChannel;
    onPlatform('bc.message', function (d) { bcDeliver(String(d[0]), String(d[1]), null); });

    // ------------------------------------------------- Permissions API
    var permStatuses = [];
    def(G.Permissions.prototype, 'query', function (desc) {
      try { privOf(this, 'perms'); } catch (e) { return rejected(e); }
      var pre = "Failed to execute 'query' on 'Permissions': ";
      if (desc === null || typeof desc !== 'object') return rejected(new TypeError(pre + "parameter 1 is not of type 'object'."));
      if (desc.name === undefined) return rejected(new TypeError(pre + "Failed to read the 'name' property from 'PermissionDescriptor': Required member is undefined."));
      var name = String(desc.name);
      if (PERMISSION_NAMES.indexOf(name) < 0) return rejected(new TypeError(pre + "Failed to read the 'name' property from 'PermissionDescriptor': The provided value '" + name + "' is not a valid enum value of type PermissionName."));
      return permissionP(name, false).then(function (state) {
        var st = Object.create(PermissionStatus.prototype);
        priv.set(st, { kind: 'perm', name: name, state: state });
        permStatuses.push(st);
        return st;
      });
    });
    defineHandler(PermissionStatus.prototype, 'change');
    function permissionChanged(name, state) {
      if (name === 'notifications') notifPermission = state;
      permStatuses.forEach(function (st) {
        var p = priv.get(st);
        if (p.name === name && p.state !== state) { p.state = state; fireSimple(st, 'change'); }
      });
    }
    onPlatform('permission.changed', function (d) { permissionChanged(String(d[0]), String(d[1])); });

    // ------------------------------------------------- Notifications
    // Toasts nativos do sistema; só com permissão concedida.
    var notifPermission = 'prompt';
    N.permission('notifications', false, false, function (e, st) { notifPermission = st; });
    var notifs = Object.create(null);
    var nextNotif = 1;
    var Notification = function Notification(title, options) {
      if (!new.target) throw new TypeError("Failed to construct 'Notification': Please use the 'new' operator.");
      if (arguments.length < 1) throw new TypeError("Failed to construct 'Notification': 1 argument required, but only 0 present.");
      options = options || {};
      if (options.actions && options.actions.length) throw new TypeError("Failed to construct 'Notification': Actions are only supported for persistent notifications shown using ServiceWorkerRegistration.showNotification().");
      var self = this;
      var d = {
        id: nextNotif++, title: String(title), body: options.body === undefined ? '' : String(options.body),
        tag: options.tag === undefined ? '' : String(options.tag), icon: '', badge: '', image: '',
        lang: options.lang ? String(options.lang) : '', dir: options.dir || 'auto',
        silent: options.silent == null ? null : !!options.silent, requireInteraction: !!options.requireInteraction,
        renotify: !!options.renotify, data: options.data === undefined ? null : options.data, timestamp: options.timestamp || Date.now()
      };
      ['icon', 'badge', 'image'].forEach(function (k) {
        if (options[k] !== undefined && options[k] !== '') {
          try { d[k] = new URL(String(options[k]), G.location.href).href; } catch (e) { throw new TypeError("Failed to construct 'Notification': Invalid URL"); }
        }
      });
      def(this, '_n', d);
      N.postTask(function () {
        if (notifPermission !== 'granted') { fireSimple(self, 'error'); return; }
        notifs[d.id] = self;
        pcall('notify.show', [d.id, d.title, d.body, d.tag, d.icon, !!d.silent, d.requireInteraction], function (e) {
          if (e != null) { delete notifs[d.id]; fireSimple(self, 'error'); }
        });
      });
    };
    Notification.prototype = Object.create(ETP);
    def(Notification.prototype, 'constructor', Notification);
    ['title', 'body', 'tag', 'icon', 'badge', 'image', 'lang', 'dir', 'silent', 'requireInteraction', 'renotify', 'data', 'timestamp'].forEach(function (k) {
      getter(Notification.prototype, k, function () { return this._n[k]; });
    });
    getter(Notification.prototype, 'actions', function () { return []; });
    getter(Notification.prototype, 'vibrate', function () { return []; });
    ['show', 'click', 'close', 'error'].forEach(function (t) { defineHandler(Notification.prototype, t); });
    def(Notification.prototype, 'close', function () {
      var id = this._n.id;
      if (notifs[id]) pcall('notify.close', [id]);
    });
    Object.defineProperty(Notification, 'permission', {
      get: function () { return notifPermission === 'prompt' ? 'default' : notifPermission; }, enumerable: true, configurable: true
    });
    Object.defineProperty(Notification, 'maxActions', { get: function () { return 0; }, enumerable: true, configurable: true });
    Notification.requestPermission = function (cb) {
      var p = permissionP('notifications', true).then(function (st) {
        // Recusa sem perguntar ao usuário (sem gesto) não vira decisão:
        // `permission` continua com o estado guardado, que muda por
        // `permission.changed`.
        if (st === 'granted') notifPermission = st;
        var r = st === 'prompt' ? 'default' : st;
        if (typeof cb === 'function') { try { cb(r); } catch (e) { reportException(e); } }
        return r;
      });
      return p;
    };
    if (G.Symbol && G.Symbol.toStringTag) def(Notification.prototype, G.Symbol.toStringTag, 'Notification');
    G.Notification = Notification;
    onPlatform('notify.event', function (d) {
      var n = notifs[d[0]];
      if (!n) return;
      var kind = String(d[1]);
      if (kind === 'click') {
        // Clique no toast: a aba já foi trazida para frente pelo navegador.
        dispatch(n, trusted(Event, 'click', { cancelable: true }));
      } else if (kind === 'show') {
        fireSimple(n, 'show');
      } else if (kind === 'close' || kind === 'error') {
        delete notifs[d[0]];
        fireSimple(n, kind);
      }
    });

    // --------------------------------------------- Async Clipboard API
    function ClipboardItem(items, options) {
      if (!new.target) throw new TypeError("Failed to construct 'ClipboardItem': Please use the 'new' operator.");
      if (!items || typeof items !== 'object') throw new TypeError("Failed to construct 'ClipboardItem': parameter 1 is not of type 'object'.");
      var types = Object.keys(items);
      if (!types.length) throw new TypeError("Failed to construct 'ClipboardItem': Empty dictionary argument");
      def(this, '_items', items);
      def(this, '_types', types);
      def(this, '_style', options && options.presentationStyle || 'unspecified');
    }
    getter(ClipboardItem.prototype, 'types', function () { return this._types.slice(); });
    getter(ClipboardItem.prototype, 'presentationStyle', function () { return this._style; });
    def(ClipboardItem.prototype, 'getType', function (type) {
      var v = this._items[type];
      if (v === undefined) return rejected(new DOMException('The type was not found', 'NotFoundError'));
      return Promise.resolve(v).then(function (x) { return x instanceof G.Blob ? x : new G.Blob([String(x)], { type: type }); });
    });
    ClipboardItem.supports = function (t) { return t === 'text/plain'; };
    G.ClipboardItem = ClipboardItem;
    var Clipboard = iface('Clipboard', Object.create(ETP));
    var clipboardObj = Object.create(Clipboard.prototype);
    priv.set(clipboardObj, { kind: 'clipboard' });
    function clipboardAllowed(name) {
      if (D.visibilityState !== 'visible') return Promise.resolve(false);
      if (name === 'clipboard-write' && hasActivation()) return Promise.resolve(true);
      return permissionP(name, true).then(function (st) { return st === 'granted'; });
    }
    function notAllowed(what) { return new DOMException(what, 'NotAllowedError'); }
    methods(Clipboard.prototype, {
      writeText: function (text) {
        text = String(text);
        return clipboardAllowed('clipboard-write').then(function (ok) {
          if (!ok) throw notAllowed('Write permission denied.');
          return pcallP('clipboard.write', [text]).then(function () {});
        });
      },
      readText: function () {
        return clipboardAllowed('clipboard-read').then(function (ok) {
          if (!ok) throw notAllowed('Read permission denied.');
          return pcallP('clipboard.read', []).then(function (t) { return t == null ? '' : String(t); });
        });
      },
      read: function () {
        return this.readText().then(function (t) {
          return [new ClipboardItem({ 'text/plain': new G.Blob([t], { type: 'text/plain' }) })];
        });
      },
      write: function (items) {
        items = Array.from(items || []);
        var item = items[0];
        if (!item || !(item instanceof ClipboardItem)) return rejected(new TypeError("Failed to execute 'write' on 'Clipboard': parameter 1 is not of type 'ClipboardItem'."));
        if (item.types.indexOf('text/plain') < 0) return rejected(notAllowed('Type ' + item.types[0] + ' not supported on write.'));
        return item.getType('text/plain').then(function (b) { return b.text(); }).then(function (t) { return clipboardObj.writeText(t); });
      }
    });
    Object.defineProperty(Navigator.prototype, 'clipboard', { get: function () { privOf(this, 'nav'); return clipboardObj; }, enumerable: true, configurable: true });

    // -------------------------------------------------- StorageManager
    var StorageManager = iface('StorageManager');
    var storageObj = Object.create(StorageManager.prototype);
    priv.set(storageObj, { kind: 'storage' });
    methods(StorageManager.prototype, {
      estimate: function () {
        return pcallP('storage.estimate', []).then(function (r) {
          return { usage: r[0], quota: r[1], usageDetails: { indexedDB: r[2], caches: r[3] } };
        });
      },
      persisted: function () { return pcallP('storage.persisted', []).then(function (v) { return !!v; }); },
      persist: function () {
        return pcallP('storage.persist', [hasActivation()]).then(function (v) { return !!v; });
      }
    });
    Object.defineProperty(Navigator.prototype, 'storage', { get: function () { privOf(this, 'nav'); return storageObj; }, enumerable: true, configurable: true });

    // ---------------------------------------------------- Geolocalização
    // O Rush ainda não tem fonte de posição. A permissão é pedida de verdade
    // (cartão do navegador); concedida, a resposta honesta é
    // POSITION_UNAVAILABLE; negada, PERMISSION_DENIED.
    var GeolocationPositionError = iface('GeolocationPositionError');
    [['PERMISSION_DENIED', 1], ['POSITION_UNAVAILABLE', 2], ['TIMEOUT', 3]].forEach(function (c) {
      def(GeolocationPositionError, c[0], c[1]);
      def(GeolocationPositionError.prototype, c[0], c[1]);
    });
    function geoError(code, message) {
      var e = Object.create(GeolocationPositionError.prototype);
      def(e, 'code', code);
      def(e, 'message', message);
      return e;
    }
    var Geolocation = iface('Geolocation');
    var geoWatch = 1;
    function geoAsk(what, ok, fail) {
      if (typeof ok !== 'function') throw new TypeError("Failed to execute '" + what + "' on 'Geolocation': parameter 1 is not of type 'Function'.");
      permissionP('geolocation', true).then(function (st) {
        if (typeof fail !== 'function') return;
        if (st === 'granted') fail(geoError(2, 'Localização indisponível neste dispositivo.'));
        else fail(geoError(1, 'User denied Geolocation'));
      });
    }
    methods(Geolocation.prototype, {
      getCurrentPosition: function (ok, fail) { privOf(this, 'geo'); geoAsk('getCurrentPosition', ok, fail); },
      watchPosition: function (ok, fail) { privOf(this, 'geo'); geoAsk('watchPosition', ok, fail); return geoWatch++; },
      clearWatch: function () { privOf(this, 'geo'); }
    });
    var geolocationObj = Object.create(Geolocation.prototype);
    priv.set(geolocationObj, { kind: 'geo' });
    Object.defineProperty(Navigator.prototype, 'geolocation', { get: function () { privOf(this, 'nav'); return geolocationObj; }, enumerable: true, configurable: true });

    // ------------------------------------------------ Câmera e microfone
    // A permissão é pedida de verdade; sem dispositivo de captura no Rush
    // ainda, a concessão termina em NotFoundError.
    var MediaDevices = iface('MediaDevices', Object.create(ETP));
    methods(MediaDevices.prototype, {
      getUserMedia: function (c) {
        privOf(this, 'mdev');
        c = c || {};
        var kinds = [];
        if (c.video) kinds.push('camera');
        if (c.audio) kinds.push('microphone');
        if (!kinds.length) return rejected(new TypeError("Failed to execute 'getUserMedia' on 'MediaDevices': At least one of audio and video must be requested"));
        return Promise.all(kinds.map(function (k) { return permissionP(k, true); })).then(function (states) {
          if (states.some(function (st) { return st !== 'granted'; })) throw new DOMException('Permission denied', 'NotAllowedError');
          throw new DOMException('Requested device not found', 'NotFoundError');
        });
      },
      enumerateDevices: function () { privOf(this, 'mdev'); return resolved([]); },
      getSupportedConstraints: function () { privOf(this, 'mdev'); return {}; }
    });
    var mediaDevicesObj = Object.create(MediaDevices.prototype);
    priv.set(mediaDevicesObj, { kind: 'mdev' });
    mediaDevicesObj.ondevicechange = null;
    Object.defineProperty(Navigator.prototype, 'mediaDevices', { get: function () { privOf(this, 'nav'); return mediaDevicesObj; }, enumerable: true, configurable: true });

    // ----------------------------------------------- Screen Wake Lock
    var WakeLockSentinel = iface('WakeLockSentinel', Object.create(ETP));
    getter(WakeLockSentinel.prototype, 'released', function () { return privOf(this, 'wls').released; });
    getter(WakeLockSentinel.prototype, 'type', function () { privOf(this, 'wls'); return 'screen'; });
    defineHandler(WakeLockSentinel.prototype, 'release');
    var activeLocks = [];
    function releaseLock(s) {
      var p = priv.get(s);
      if (p.released) return;
      p.released = true;
      var i = activeLocks.indexOf(s);
      if (i >= 0) activeLocks.splice(i, 1);
      if (!activeLocks.length) pcall('wakelock.set', [false]);
      fireSimple(s, 'release');
    }
    releaseAllLocks = function () { activeLocks.slice().forEach(releaseLock); };
    def(WakeLockSentinel.prototype, 'release', function () { privOf(this, 'wls'); releaseLock(this); return resolved(undefined); });
    var WakeLock = iface('WakeLock');
    def(WakeLock.prototype, 'request', function (type) {
      type = type === undefined ? 'screen' : String(type);
      if (type !== 'screen') return rejected(new TypeError("Failed to execute 'request' on 'WakeLock': The provided value '" + type + "' is not a valid enum value of type WakeLockType."));
      if (D.visibilityState !== 'visible') return rejected(new DOMException('The requesting page is not visible', 'NotAllowedError'));
      return permissionP('screen-wake-lock', true).then(function (st) {
        if (st !== 'granted') throw new DOMException('Wake Lock permission request denied', 'NotAllowedError');
        if (D.visibilityState !== 'visible') throw new DOMException('The requesting page is not visible', 'NotAllowedError');
        return pcallP('wakelock.set', [true]).then(function () {
          var s = Object.create(WakeLockSentinel.prototype);
          priv.set(s, { kind: 'wls', released: false });
          activeLocks.push(s);
          return s;
        });
      });
    });
    var wakeLockObj = Object.create(WakeLock.prototype);
    priv.set(wakeLockObj, { kind: 'wl' });
    Object.defineProperty(Navigator.prototype, 'wakeLock', { get: function () { privOf(this, 'nav'); return wakeLockObj; }, enumerable: true, configurable: true });

    // ------------------------------------------------- Media Session
    // Controles de mídia do sistema (teclas, sobreposição de volume).
    var MediaMetadata = function MediaMetadata(init) {
      if (!new.target) throw new TypeError("Failed to construct 'MediaMetadata': Please use the 'new' operator.");
      init = init || {};
      def(this, '_m', { title: '', artist: '', album: '', artwork: [] });
      this.title = init.title === undefined ? '' : init.title;
      this.artist = init.artist === undefined ? '' : init.artist;
      this.album = init.album === undefined ? '' : init.album;
      this.artwork = init.artwork || [];
    };
    ['title', 'artist', 'album'].forEach(function (k) {
      getter(MediaMetadata.prototype, k, function () { return this._m[k]; }, function (v) { this._m[k] = String(v); sessionChanged(); });
    });
    getter(MediaMetadata.prototype, 'artwork', function () { return this._m.artwork; }, function (list) {
      this._m.artwork = Object.freeze(Array.from(list).map(function (a) {
        var src;
        try { src = new URL(String(a.src), G.location.href).href; } catch (e) { throw new TypeError("Failed to set the 'artwork' property on 'MediaMetadata': Invalid URL"); }
        return Object.freeze({ src: src, sizes: a.sizes ? String(a.sizes) : '', type: a.type ? String(a.type) : '' });
      }));
      sessionChanged();
    });
    G.MediaMetadata = MediaMetadata;
    var MEDIA_ACTIONS = ['play', 'pause', 'seekbackward', 'seekforward', 'previoustrack', 'nexttrack', 'skipad', 'stop', 'seekto',
      'togglemicrophone', 'togglecamera', 'hangup', 'previousslide', 'nextslide', 'enterpictureinpicture', 'voiceactivity'];
    var MediaSession = iface('MediaSession');
    var session = { metadata: null, state: 'none', handlers: Object.create(null), position: null, queued: false, mediaPlaying: false, last: null, told: 0 };
    function bestArtwork(list) {
      var best = null, bestSize = -1;
      (list || []).forEach(function (a) {
        var m = /(\d+)x(\d+)/.exec(a.sizes || '');
        var size = m ? Number(m[1]) * Number(m[2]) : 0;
        if (size > bestSize) { best = a; bestSize = size; }
      });
      return best ? best.src : '';
    }
    // Sem `setPositionState`, vale o tempo do elemento.
    function mediaPosition() {
      var el = session.last;
      if (!el || !(el.duration > 0) || el.duration === Infinity) return null;
      return { duration: el.duration, position: Math.min(el.currentTime, el.duration), playbackRate: el.playbackRate };
    }
    function sessionChanged() {
      if (session.queued) return;
      session.queued = true;
      Promise.resolve().then(function () {
        session.queued = false;
        var md = session.metadata;
        // Pausada, a mídia continua lá: a tecla de tocar a retoma.
        var state = session.state !== 'none' ? session.state : (session.mediaPlaying ? 'playing' : (md || session.last ? 'paused' : 'none'));
        var actions = Object.keys(session.handlers);
        var pos = session.position || mediaPosition();
        session.told = N.now();
        pcall('media.session', [
          md ? md.title : (session.mediaPlaying || session.last ? D.title : ''), md ? md.artist : '', md ? md.album : '',
          md ? bestArtwork(md.artwork) : '', state, actions,
          pos ? pos.duration : -1, pos ? pos.position : -1, pos ? pos.playbackRate : 1
        ]);
      });
    }
    getter(MediaSession.prototype, 'metadata', function () { return session.metadata; }, function (m) {
      if (m !== null && !(m instanceof MediaMetadata)) throw new TypeError("Failed to set the 'metadata' property on 'MediaSession': The provided value is not of type 'MediaMetadata'.");
      session.metadata = m;
      sessionChanged();
    });
    getter(MediaSession.prototype, 'playbackState', function () { return session.state; }, function (s) {
      if (['none', 'paused', 'playing'].indexOf(s) < 0) return;
      session.state = s;
      sessionChanged();
    });
    methods(MediaSession.prototype, {
      setActionHandler: function (action, handler) {
        action = String(action);
        if (MEDIA_ACTIONS.indexOf(action) < 0) throw new TypeError("Failed to execute 'setActionHandler' on 'MediaSession': The provided value '" + action + "' is not a valid enum value of type MediaSessionAction.");
        if (handler == null) delete session.handlers[action]; else session.handlers[action] = handler;
        sessionChanged();
      },
      setPositionState: function (st) {
        if (st === undefined || st === null) { session.position = null; sessionChanged(); return; }
        var dur = Number(st.duration), pos = st.position === undefined ? 0 : Number(st.position), rate = st.playbackRate === undefined ? 1 : Number(st.playbackRate);
        if (!(dur >= 0) || !(pos >= 0) || pos > dur || rate === 0 || rate !== rate) throw new TypeError("Failed to execute 'setPositionState' on 'MediaSession': The provided position is invalid.");
        session.position = { duration: dur, position: pos, playbackRate: rate };
        sessionChanged();
      },
      setMicrophoneActive: function () {},
      setCameraActive: function () {}
    });
    var mediaSessionObj = Object.create(MediaSession.prototype);
    priv.set(mediaSessionObj, { kind: 'ms' });
    Object.defineProperty(Navigator.prototype, 'mediaSession', { get: function () { privOf(this, 'nav'); return mediaSessionObj; }, enumerable: true, configurable: true });
    // Mídia tocando na página sem Media Session: o título da página aparece
    // nos controles e as teclas tocam/pausam o elemento.
    var playingMedia = [];
    function mediaEvent(e) {
      var el = e.target;
      if (!el || (el.localName !== 'video' && el.localName !== 'audio')) return;
      var i = playingMedia.indexOf(el);
      if (e.type === 'playing' || e.type === 'play') { if (i < 0) playingMedia.push(el); } else if (i >= 0) playingMedia.splice(i, 1);
      var was = session.last;
      if (playingMedia.length) session.last = playingMedia[playingMedia.length - 1];
      else if (e.type !== 'pause' && el === session.last) session.last = null;
      var now = playingMedia.length > 0;
      if (now !== session.mediaPlaying || e.type === 'pause' || was !== session.last) { session.mediaPlaying = now; sessionChanged(); }
    }
    ['play', 'playing', 'pause', 'ended', 'emptied'].forEach(function (t) { D.addEventListener(t, mediaEvent, true); });
    // O sistema não conta o tempo sozinho: de tantos em tantos segundos, e
    // quando ele pula.
    ['timeupdate', 'seeked', 'ratechange', 'durationchange'].forEach(function (t) {
      D.addEventListener(t, function (e) {
        if (e.target !== session.last || session.position) return;
        if (t !== 'timeupdate' || N.now() - session.told > 5000) sessionChanged();
      }, true);
    });
    onPlatform('media.action', function (d) {
      var action = String(d[0]);
      var h = session.handlers[action];
      if (typeof h === 'function') {
        var details = { action: action };
        if (action === 'seekto') details.seekTime = Number(d[1]);
        if (action === 'seekbackward' || action === 'seekforward') details.seekOffset = 10;
        try { h.call(mediaSessionObj, details); } catch (err) { reportException(err); }
        return;
      }
      // Comportamento padrão: o último elemento de mídia que tocou.
      var el = playingMedia[playingMedia.length - 1] || session.last || D.querySelector('video, audio');
      if (!el) return;
      if (action === 'play') el.play().catch(function () {});
      else if (action === 'pause') el.pause();
      else if (action === 'stop') { el.pause(); el.currentTime = 0; }
      else if (action === 'seekforward') el.currentTime = el.currentTime + 10;
      else if (action === 'seekbackward') el.currentTime = Math.max(0, el.currentTime - 10);
    });
  }

  // ----------------------------------------------- Page Visibility
  var pageVisible = true;
  getter(DP, 'hidden', function () { return !pageVisible; });
  getter(DP, 'visibilityState', function () { return pageVisible ? 'visible' : 'hidden'; });
  getter(DP, 'webkitHidden', function () { return !pageVisible; });
  getter(DP, 'webkitVisibilityState', function () { return pageVisible ? 'visible' : 'hidden'; });
  onPlatform('page.visibility', function (v) {
    v = !!v;
    if (v === pageVisible) return;
    pageVisible = v;
    dispatch(D, trusted(Event, 'visibilitychange', { bubbles: true }));
    if (!v) releaseAllLocks();
  });
  def(DP, 'hasFocus', function () { return pageVisible; });

  // ------------------------------------------------- Fullscreen API
  // Ligada à tela cheia de verdade da janela (o navegador esconde a barra
  // lateral e as bordas). `:fullscreen` casa pelo atributo interno.
  var fullscreenEl = null;
  function fullscreenChange(el, type) {
    if (el && el.isConnected) dispatch(el, trusted(Event, type, { bubbles: true, composed: true }));
    else dispatch(D, trusted(Event, type, { bubbles: true }));
  }
  function setFullscreenEl(el, notify) {
    var old = fullscreenEl;
    if (old === el) return;
    if (old) old.removeAttribute('data-rush-fullscreen');
    fullscreenEl = el || null;
    if (el) enterTop(el, 'data-rush-fullscreen');
    if (notify) N.setFullscreen(!!el);
    fullscreenChange(el || old, 'fullscreenchange');
  }
  getter(DP, 'fullscreenElement', function () { return fullscreenEl; });
  getter(DP, 'webkitFullscreenElement', function () { return fullscreenEl; });
  getter(DP, 'webkitCurrentFullScreenElement', function () { return fullscreenEl; });
  getter(DP, 'fullscreen', function () { return !!fullscreenEl; });
  getter(DP, 'webkitIsFullScreen', function () { return !!fullscreenEl; });
  getter(DP, 'fullscreenEnabled', function () { return G.top === G || D.defaultView === G; });
  getter(DP, 'webkitFullscreenEnabled', function () { return D.fullscreenEnabled; });
  defineHandler(DP, 'fullscreenchange');
  defineHandler(DP, 'fullscreenerror');
  def(DP, 'exitFullscreen', function () {
    if (!fullscreenEl) return rejected(new TypeError('Document not active'));
    setFullscreenEl(null, true);
    return resolved(undefined);
  });
  def(DP, 'webkitExitFullscreen', function () { if (fullscreenEl) setFullscreenEl(null, true); });
  def(DP, 'webkitCancelFullScreen', function () { if (fullscreenEl) setFullscreenEl(null, true); });
  function requestFullscreen() {
    var el = this;
    var why = null;
    if (!el.isConnected || el.ownerDocument !== D) why = 'Element is not connected';
    if (!why && !hasActivation() && !fullscreenEl) why = 'Permissions check failed';
    if (why) {
      N.postTask(function () { fullscreenChange(el, 'fullscreenerror'); });
      return rejected(new TypeError("Failed to execute 'requestFullscreen' on 'Element': " + why));
    }
    consumeActivation();
    setFullscreenEl(el, true);
    return resolved(undefined);
  }
  var ElP = G.Element.prototype;
  def(ElP, 'requestFullscreen', requestFullscreen);
  def(ElP, 'webkitRequestFullscreen', function () { requestFullscreen.call(this).catch(function () {}); });
  def(ElP, 'webkitRequestFullScreen', function () { requestFullscreen.call(this).catch(function () {}); });
  defineHandler(ElP, 'fullscreenchange');
  defineHandler(ElP, 'fullscreenerror');
  onPlatform('page.fullscreen', function (on) {
    // Saída pelo navegador (Esc, F11): o documento só acompanha.
    if (!on && fullscreenEl) setFullscreenEl(null, false);
  });

  // ------------------------------------------------------- impressão
  // window.print() abre a pré-visualização do navegador (só do documento
  // principal e com gesto do usuário, como o bloqueio de pop-ups);
  // beforeprint/afterprint chegam do navegador em volta da paginação.
  if (HAS_PLATFORM && G.top === G) {
    var printAsked = 0;
    def(G, 'print', function () {
      // Sem gesto: ignorado (o Chrome também bloqueia print() em laço).
      if (!hasActivation() || N.now() - printAsked < 1000) return;
      consumeActivation();
      printAsked = N.now();
      pcall('page.print', []);
    });
    onPlatform('page.print', function (before) {
      fireSimple(G, before ? 'beforeprint' : 'afterprint');
    });
  }

  // @plataforma:pip@
  // @plataforma:idb@
  // @plataforma:caches@
  // @plataforma:sw@
