  // ================================================== Service Worker
  // O registro, o ciclo de vida e a interceptação ficam no navegador
  // (apps/rush/src/sw.rs); cada Service Worker roda num processo de
  // renderer próprio, com este mesmo prelúdio em modo "worker". Aqui ficam
  // os objetos da API dos dois lados.
  if (HAS_PLATFORM && secureContext()) (function () {
    var IS_SW = !!N.isServiceWorker();
    var swObjs = Object.create(null);
    var regObjs = Object.create(null);
    var pendingState = [];
    var readyCheck = function () {};

    // ------------------------------------------------------ ServiceWorker
    var ServiceWorker = iface('ServiceWorker', Object.create(ETP));
    getter(ServiceWorker.prototype, 'scriptURL', function () { return privOf(this, 'sw').url; });
    getter(ServiceWorker.prototype, 'state', function () { return privOf(this, 'sw').state; });
    defineHandler(ServiceWorker.prototype, 'statechange');
    defineHandler(ServiceWorker.prototype, 'error');
    def(ServiceWorker.prototype, 'postMessage', function (message) {
      var p = privOf(this, 'sw');
      if (p.state === 'redundant') throw new DOMException("Failed to execute 'postMessage' on 'ServiceWorker': The ServiceWorker is in redundant state.", 'InvalidStateError');
      pcall('sw.post', [p.id, serialize(message)]);
    });
    // [versão, scriptURL, estado] → objeto único por versão.
    function workerOf(info) {
      if (!info) return null;
      var w = swObjs[info[0]];
      if (!w) {
        w = Object.create(ServiceWorker.prototype);
        priv.set(w, { kind: 'sw', id: info[0], url: info[1], state: info[2] });
        swObjs[info[0]] = w;
      } else {
        var p = priv.get(w);
        if (p.state !== info[2]) {
          p.state = info[2];
          pendingState.push(w);
        }
      }
      return w;
    }
    function flushState() {
      var l = pendingState;
      pendingState = [];
      l.forEach(function (w) { fireSimple(w, 'statechange'); });
    }

    // ------------------------------------------ ServiceWorkerRegistration
    var ServiceWorkerRegistration = iface('ServiceWorkerRegistration', Object.create(ETP));
    ['installing', 'waiting', 'active'].forEach(function (k) {
      getter(ServiceWorkerRegistration.prototype, k, function () { return privOf(this, 'swreg')[k]; });
    });
    getter(ServiceWorkerRegistration.prototype, 'scope', function () { return privOf(this, 'swreg').scope; });
    getter(ServiceWorkerRegistration.prototype, 'updateViaCache', function () { return privOf(this, 'swreg').uvc; });
    defineHandler(ServiceWorkerRegistration.prototype, 'updatefound');
    methods(ServiceWorkerRegistration.prototype, {
      update: function () {
        var p;
        try { p = privOf(this, 'swreg'); } catch (e) { return rejected(e); }
        return pcallP('sw.update', [p.id]).then(function (info) { return info ? regOf(info) : undefined; });
      },
      unregister: function () {
        var p;
        try { p = privOf(this, 'swreg'); } catch (e) { return rejected(e); }
        return pcallP('sw.unregister', [p.id]).then(function (v) { return !!v; });
      }
    });
    // [id, escopo, updateViaCache, instalando, esperando, ativo]
    function regOf(info) {
      if (!info) return null;
      var r = regObjs[info[0]];
      if (!r) {
        r = Object.create(ServiceWorkerRegistration.prototype);
        priv.set(r, { kind: 'swreg', id: info[0], scope: info[1], uvc: info[2], installing: null, waiting: null, active: null });
        regObjs[info[0]] = r;
      }
      var p = priv.get(r);
      var inst = workerOf(info[3]), wait = workerOf(info[4]), act = workerOf(info[5]);
      var found = inst && inst !== p.installing;
      p.uvc = info[2];
      p.installing = inst; p.waiting = wait; p.active = act;
      if (found) fireSimple(r, 'updatefound');
      flushState();
      return r;
    }
    onPlatform('sw.update', function (info) { regOf(info); readyCheck(); });
    onPlatform('sw.gone', function (id) {
      var r = regObjs[id];
      if (!r) return;
      var p = priv.get(r);
      ['installing', 'waiting', 'active'].forEach(function (k) {
        var w = p[k];
        if (w && priv.get(w).state !== 'redundant') { priv.get(w).state = 'redundant'; pendingState.push(w); }
        p[k] = null;
      });
      flushState();
    });

    // ------------------------------------------------- lado da página
    if (!IS_SW) {
      var init = N.platformSticky('sw.init');
      var controller = init ? workerOf(init) : null;
      var ServiceWorkerContainer = iface('ServiceWorkerContainer', Object.create(ETP));
      var container = Object.create(ServiceWorkerContainer.prototype);
      priv.set(container, { kind: 'swc' });
      var ready = null, readyResolve = null;
      readyCheck = function () {
        if (!readyResolve) return;
        pcall('sw.getreg', [G.location.href], function (e, info) {
          if (e == null && info && info[5] && readyResolve) {
            var f = readyResolve;
            readyResolve = null;
            f(regOf(info));
          }
        });
      };
      getter(ServiceWorkerContainer.prototype, 'controller', function () { privOf(this, 'swc'); return controller; });
      getter(ServiceWorkerContainer.prototype, 'ready', function () {
        privOf(this, 'swc');
        if (!ready) {
          ready = new Promise(function (res) { readyResolve = res; });
          readyCheck();
        }
        return ready;
      });
      ['controllerchange', 'message', 'messageerror'].forEach(function (t) { defineHandler(ServiceWorkerContainer.prototype, t); });
      methods(ServiceWorkerContainer.prototype, {
        register: function (scriptURL, options) {
          try { privOf(this, 'swc'); } catch (e) { return rejected(e); }
          options = options || {};
          var url, scope = null;
          try {
            url = new URL(String(scriptURL), D.baseURI || G.location.href).href;
            if (options.scope !== undefined) scope = new URL(String(options.scope), D.baseURI || G.location.href).href;
          } catch (e) {
            return rejected(new TypeError("Failed to execute 'register' on 'ServiceWorkerContainer': Invalid URL"));
          }
          var type = options.type === undefined ? 'classic' : String(options.type);
          if (type !== 'classic') return rejected(new TypeError("Failed to register a ServiceWorker: module service workers are not supported."));
          var uvc = options.updateViaCache === undefined ? 'imports' : String(options.updateViaCache);
          if (['imports', 'all', 'none'].indexOf(uvc) < 0) return rejected(new TypeError("Failed to execute 'register' on 'ServiceWorkerContainer': The provided value '" + uvc + "' is not a valid enum value of type ServiceWorkerUpdateViaCache."));
          return pcallP('sw.register', [url, scope, type, uvc]).then(regOf);
        },
        getRegistration: function (clientURL) {
          try { privOf(this, 'swc'); } catch (e) { return rejected(e); }
          var url;
          try { url = new URL(clientURL === undefined ? G.location.href : String(clientURL), G.location.href).href; } catch (e) { return rejected(new TypeError('Invalid URL')); }
          return pcallP('sw.getreg', [url]).then(function (info) { return info ? regOf(info) : undefined; });
        },
        getRegistrations: function () {
          try { privOf(this, 'swc'); } catch (e) { return rejected(e); }
          return pcallP('sw.getregs', []).then(function (l) { return l.map(regOf); });
        },
        startMessages: function () {}
      });
      Object.defineProperty(Navigator.prototype, 'serviceWorker', { get: function () { privOf(this, 'nav'); return container; }, enumerable: true, configurable: true });
      onPlatform('sw.controller', function (info) {
        controller = workerOf(info);
        flushState();
        fireSimple(container, 'controllerchange');
      });
      onPlatform('sw.message', function (d) {
        var v;
        try { v = deserialize(d[0]); } catch (e) { fireSimple(container, 'messageerror'); return; }
        dispatch(container, trusted(G.MessageEvent, 'message', { data: v, origin: G.location.origin, source: workerOf(d[1]) }));
      });
      return;
    }

    // ------------------------------------------------- lado do worker
    var initW = N.platformSticky('sw.init') || [null, null];
    // Escopo global: o objeto global faz o papel de ServiceWorkerGlobalScope.
    ['document', 'window', 'localStorage', 'sessionStorage', 'history', 'alert', 'confirm', 'prompt', 'open', 'frames', 'parent', 'top', 'opener'].forEach(function (k) {
      try { delete G[k]; } catch (e) {}
      if (k in G) { try { Object.defineProperty(G, k, { value: undefined, configurable: true, writable: false }); } catch (e) {} }
    });
    var globalProto = Object.getPrototypeOf(G);
    ['WorkerGlobalScope', 'ServiceWorkerGlobalScope'].forEach(function (n) {
      var C = function () { illegal(); };
      Object.defineProperty(C, 'name', { value: n });
      C.prototype = globalProto;
      G[n] = C;
    });
    var registration = regOf(initW[0]);
    var self_sw = workerOf(initW[1]);
    Object.defineProperty(G, 'registration', { get: function () { return registration; }, enumerable: true, configurable: true });
    Object.defineProperty(G, 'serviceWorker', { get: function () { return self_sw; }, enumerable: true, configurable: true });
    ['install', 'activate', 'fetch', 'message', 'messageerror', 'notificationclick', 'notificationclose', 'push', 'sync'].forEach(function (t) { defineHandler(G, t); });
    def(G, 'skipWaiting', function () { return pcallP('sw.skipwaiting', []).then(function () {}); });
    def(G, 'importScripts', function () {
      for (var i = 0; i < arguments.length; i++) {
        var u = new URL(String(arguments[i]), G.location.href).href;
        var r = N.fetchSync(u);
        N.evalGlobal(r[1], r[0]);
      }
    });

    // ExtendableEvent / FetchEvent / ExtendableMessageEvent
    var ExtendableEvent = eventClass('ExtendableEvent', Event, {});
    def(ExtendableEvent.prototype, 'waitUntil', function (p) {
      var l = this._wait;
      if (!l) throw new DOMException("Failed to execute 'waitUntil' on 'ExtendableEvent': The event handler is already finished.", 'InvalidStateError');
      if (!l.open && !l.pending) throw new DOMException("Failed to execute 'waitUntil' on 'ExtendableEvent': The event handler is already finished and no extend lifetime promises are outstanding.", 'InvalidStateError');
      l.pending++;
      var done = function () { l.pending--; };
      l.list.push(Promise.resolve(p).then(done, function (e) { done(); throw e; }));
    });
    var FetchEvent = eventClass('FetchEvent', ExtendableEvent, { request: null, clientId: '', resultingClientId: '', replacesClientId: '', preloadResponse: undefined, handled: undefined });
    var ExtendableMessageEvent = eventClass('ExtendableMessageEvent', ExtendableEvent, { data: null, origin: '', lastEventId: '', source: null, ports: [] });
    def(FetchEvent.prototype, 'respondWith', function (r) {
      var s = this._resp;
      if (!this.isTrusted || !s) throw new DOMException("Failed to execute 'respondWith' on 'FetchEvent': The event is not trusted.", 'InvalidStateError');
      if (!s.open) throw new DOMException("Failed to execute 'respondWith' on 'FetchEvent': The event handler is already finished.", 'InvalidStateError');
      if (s.called) throw new DOMException("Failed to execute 'respondWith' on 'FetchEvent': The event has already been responded to.", 'InvalidStateError');
      s.called = true;
      this.preventDefault();
      s.promise = Promise.resolve(r);
      this.waitUntil(s.promise);
    });
    function extendable(e) {
      var l = { open: true, pending: 0, list: [] };
      def(e, '_wait', l);
      return l;
    }
    function settle(l) {
      // As promessas podem acrescentar outras enquanto pendentes.
      var seen = 0;
      function loop() {
        if (seen === l.list.length) return Promise.resolve();
        var batch = l.list.slice(seen);
        seen = l.list.length;
        return Promise.all(batch).then(loop);
      }
      return loop();
    }
    onPlatform('sw.lifecycle', function (d) {
      var id = d[0], type = String(d[1]);
      var e = trusted(ExtendableEvent, type, {});
      var l = extendable(e);
      var before = listenerErrors;
      dispatch(G, e);
      l.open = false;
      var threw = listenerErrors !== before;
      settle(l).then(function () {
        pcall('sw.done', [id, !threw]);
      }, function () {
        pcall('sw.done', [id, false]);
      });
    });

    // ------------------------------------------------------------ Client
    var Client = iface('Client');
    var WindowClient = iface('WindowClient', Object.create(Client.prototype));
    var clientObjs = Object.create(null);
    // [id, url, tipo, frameType, visibilidade, foco]
    function clientOf(c) {
      if (!c) return undefined;
      var o = clientObjs[c[0]];
      if (!o) {
        o = Object.create((c[2] === 'window' ? WindowClient : Client).prototype);
        clientObjs[c[0]] = o;
      }
      priv.set(o, { kind: 'client', id: String(c[0]), url: c[1], type: c[2], frameType: c[3], visibility: c[4], focused: !!c[5] });
      return o;
    }
    getter(Client.prototype, 'id', function () { return privOf(this, 'client').id; });
    getter(Client.prototype, 'url', function () { return privOf(this, 'client').url; });
    getter(Client.prototype, 'type', function () { return privOf(this, 'client').type; });
    getter(Client.prototype, 'frameType', function () { return privOf(this, 'client').frameType; });
    getter(WindowClient.prototype, 'visibilityState', function () { return privOf(this, 'client').visibility; });
    getter(WindowClient.prototype, 'focused', function () { return privOf(this, 'client').focused; });
    def(Client.prototype, 'postMessage', function (message) {
      var p = privOf(this, 'client');
      pcall('sw.clientpost', [Number(p.id), serialize(message)]);
    });
    var Clients = iface('Clients');
    methods(Clients.prototype, {
      matchAll: function (options) {
        options = options || {};
        var type = options.type === undefined ? 'window' : String(options.type);
        return pcallP('sw.clients', [!!options.includeUncontrolled, type]).then(function (l) { return l.map(clientOf); });
      },
      get: function (id) {
        return pcallP('sw.clients', [true, 'all']).then(function (l) {
          for (var i = 0; i < l.length; i++) if (String(l[i][0]) === String(id)) return clientOf(l[i]);
          return undefined;
        });
      },
      claim: function () { return pcallP('sw.claim', []).then(function () {}); }
    });
    var clientsObj = Object.create(Clients.prototype);
    priv.set(clientsObj, { kind: 'clients' });
    Object.defineProperty(G, 'clients', { get: function () { return clientsObj; }, enumerable: true, configurable: true });

    onPlatform('sw.message', function (d) {
      var v;
      var src = clientOf(d[1]);
      try { v = deserialize(d[0]); } catch (x) {
        dispatch(G, trusted(ExtendableMessageEvent, 'messageerror', { source: src, origin: G.location.origin }));
        return;
      }
      var e = trusted(ExtendableMessageEvent, 'message', { data: v, source: src || null, origin: src ? new URL(src.url).origin : G.location.origin });
      var l = extendable(e);
      dispatch(G, e);
      l.open = false;
    });

    // ---------------------------------------------------------------- fetch
    // [id, url, método, cabeçalhos, corpo|null, modo, credenciais, destino,
    //  redirect, clientId, resultingClientId]
    onPlatform('sw.fetch', function (d) {
      var id = d[0];
      var answered = false;
      function answer(v) {
        if (answered) return;
        answered = true;
        pcall('sw.respond', [id, v]);
      }
      var req;
      try {
        var mode = String(d[5]);
        req = new G.Request(d[1], {
          method: d[2], headers: d[3], body: d[4] == null ? null : d[4],
          mode: mode === 'navigate' ? 'same-origin' : mode, credentials: d[6], redirect: d[8]
        });
        req._v.mode = mode;
        req._i.mode = mode;
        req._v.destination = String(d[7]);
      } catch (x) { answer(null); return; }
      var e = trusted(FetchEvent, 'fetch', {
        cancelable: true, request: req, clientId: d[9] || '', resultingClientId: d[10] || '',
        preloadResponse: Promise.resolve(undefined), handled: Promise.resolve(undefined)
      });
      var l = extendable(e);
      var s = { open: true, called: false, promise: null };
      def(e, '_resp', s);
      dispatch(G, e);
      s.open = false;
      l.open = false;
      if (!s.called) { answer(null); return; }
      s.promise.then(function (r) {
        if (!(r instanceof G.Response)) throw new TypeError('respondWith: o valor não é um Response');
        if (r.type === 'error') throw new TypeError('respondWith: Response.error()');
        if (r.bodyUsed) throw new TypeError('respondWith: o corpo já foi lido');
        var hs = [];
        r.headers.forEach(function (v, k) { hs.push([k, v]); });
        return r.arrayBuffer().then(function (buf) {
          answer([r.status, r.statusText, hs, new Uint8Array(buf), r.url || '', r.type === 'default' ? 'basic' : r.type, !!r.redirected]);
        });
      }).catch(function (err) {
        try { N.error('Service Worker: ' + errText(err)); } catch (x) {}
        answer('error');
      });
    });
  })();
