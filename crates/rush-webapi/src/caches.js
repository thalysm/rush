  // ================================================== Cache API
  // CacheStorage/Cache persistidos por origem no perfil (rush-storage,
  // índice + corpos endereçados por conteúdo). Só em contexto seguro, como
  // nos outros navegadores.
  function secureContext() {
    var l = G.location;
    if (!l) return false;
    var p = l.protocol, h = l.hostname;
    return p === 'https:' || p === 'wss:' || h === 'localhost' || h === '127.0.0.1' || h === '[::1]' || /\.localhost$/.test(h);
  }
  if (HAS_PLATFORM && secureContext()) (function () {
    function headerPairs(h) {
      var out = [];
      if (h) h.forEach(function (v, k) { out.push([k, v]); });
      return out;
    }
    function toRequest(input, what) {
      if (input instanceof G.Request) return input;
      try { return new G.Request(input); } catch (e) { throw new TypeError("Failed to execute '" + what + "' on 'Cache': " + e.message); }
    }
    function queryArgs(req, opts) {
      opts = opts || {};
      return [req.url, req.method, headerPairs(req.headers), !!opts.ignoreSearch, !!opts.ignoreMethod, !!opts.ignoreVary];
    }
    function toResponse(e) {
      var status = e[1];
      var nobody = NULL_BODY[status] || e[4] === 'opaque' || e[4] === 'opaqueredirect';
      var r = new G.Response(nobody ? null : e[5], { status: status === 0 ? 200 : status, statusText: e[2], headers: e[3] });
      r._v.status = status;
      r._v.url = e[0];
      r._v.type = e[4] || 'basic';
      return r;
    }
    function httpOnly(req, what) {
      if (!/^https?:/i.test(req.url)) throw new TypeError("Failed to execute '" + what + "' on 'Cache': Request scheme '" + req.url.split(':')[0] + "' is unsupported");
    }
    // Pares [pedido, resposta] → itens do motor (lê os corpos).
    function putItems(name, pairs, what) {
      return Promise.all(pairs.map(function (p) {
        var req = p[0], resp = p[1];
        return resp.arrayBuffer().then(function (buf) {
          return [req.url, req.method, headerPairs(req.headers), resp.url || req.url, resp.status, resp.statusText,
            headerPairs(resp.headers), resp.type === 'default' ? 'basic' : resp.type, new Uint8Array(buf)];
        });
      })).then(function (items) {
        return pcallP('cache.put', [name, items]).then(function () { return undefined; });
      });
    }
    function checkPair(req, resp, what) {
      httpOnly(req, what);
      if (req.method !== 'GET') throw new TypeError("Failed to execute '" + what + "' on 'Cache': Request method '" + req.method + "' is unsupported");
      if (!(resp instanceof G.Response)) throw new TypeError("Failed to execute '" + what + "' on 'Cache': parameter 2 is not of type 'Response'.");
      if (resp.status === 206) throw new TypeError("Failed to execute '" + what + "' on 'Cache': Partial response (status code 206) is unsupported");
      var vary = resp.headers.get('vary');
      if (vary && vary.split(',').some(function (v) { return v.trim() === '*'; })) throw new TypeError("Failed to execute '" + what + "' on 'Cache': Vary header contains *");
      if (resp.bodyUsed) throw new TypeError("Failed to execute '" + what + "' on 'Cache': Response body is already used");
    }
    function attempt(f) {
      try { return f(); } catch (e) { return rejected(e); }
    }

    var Cache = iface('Cache');
    function newCache(name) {
      var c = Object.create(Cache.prototype);
      priv.set(c, { kind: 'cache', name: name });
      return c;
    }
    methods(Cache.prototype, {
      match: function (request, options) {
        var self = this;
        return attempt(function () {
          var p = privOf(self, 'cache');
          var req = toRequest(request, 'match');
          if (req.method !== 'GET' && !(options && options.ignoreMethod)) return resolved(undefined);
          return pcallP('cache.match', [p.name].concat(queryArgs(req, options), [false])).then(function (l) {
            return l.length ? toResponse(l[0]) : undefined;
          });
        });
      },
      matchAll: function (request, options) {
        var self = this;
        return attempt(function () {
          var p = privOf(self, 'cache');
          var args;
          if (request === undefined || request === null) args = [p.name, null, 'GET', [], false, false, false, true];
          else {
            var req = toRequest(request, 'matchAll');
            if (req.method !== 'GET' && !(options && options.ignoreMethod)) return resolved([]);
            args = [p.name].concat(queryArgs(req, options), [true]);
          }
          return pcallP('cache.match', args).then(function (l) { return l.map(toResponse); });
        });
      },
      add: function (request) {
        return this.addAll([request]);
      },
      addAll: function (requests) {
        var self = this;
        return attempt(function () {
          var p = privOf(self, 'cache');
          var reqs = Array.from(requests || [], function (r) { var q = toRequest(r, 'addAll'); httpOnly(q, 'addAll'); return q; });
          reqs.forEach(function (q) {
            if (q.method !== 'GET') throw new TypeError("Failed to execute 'addAll' on 'Cache': Add/AddAll only supports the GET request method.");
          });
          return Promise.all(reqs.map(function (q) {
            return G.fetch(q).then(function (resp) {
              if (resp.type === 'error' || !resp.ok) throw new TypeError("Failed to execute 'addAll' on 'Cache': Request failed");
              checkPair(q, resp, 'addAll');
              return [q, resp];
            });
          })).then(function (pairs) { return putItems(p.name, pairs, 'addAll'); });
        });
      },
      put: function (request, response) {
        var self = this;
        return attempt(function () {
          var p = privOf(self, 'cache');
          var req = toRequest(request, 'put');
          checkPair(req, response, 'put');
          return putItems(p.name, [[req, response]], 'put');
        });
      },
      delete: function (request, options) {
        var self = this;
        return attempt(function () {
          var p = privOf(self, 'cache');
          var req = toRequest(request, 'delete');
          if (req.method !== 'GET' && !(options && options.ignoreMethod)) return resolved(false);
          return pcallP('cache.remove', [p.name].concat(queryArgs(req, options))).then(function (v) { return !!v; });
        });
      },
      keys: function (request, options) {
        var self = this;
        return attempt(function () {
          var p = privOf(self, 'cache');
          var args = [p.name, null];
          if (request !== undefined && request !== null) {
            var req = toRequest(request, 'keys');
            if (req.method !== 'GET' && !(options && options.ignoreMethod)) return resolved([]);
            args = [p.name].concat(queryArgs(req, options));
          }
          return pcallP('cache.requests', args).then(function (l) {
            return l.map(function (e) { return new G.Request(e[0], { method: e[1], headers: e[2] }); });
          });
        });
      }
    });

    var CacheStorage = iface('CacheStorage');
    methods(CacheStorage.prototype, {
      open: function (name) {
        try { privOf(this, 'caches'); } catch (e) { return rejected(e); }
        name = String(name);
        return pcallP('cache.open', [name]).then(function () { return newCache(name); });
      },
      has: function (name) {
        try { privOf(this, 'caches'); } catch (e) { return rejected(e); }
        return pcallP('cache.has', [String(name)]).then(function (v) { return !!v; });
      },
      delete: function (name) {
        try { privOf(this, 'caches'); } catch (e) { return rejected(e); }
        return pcallP('cache.drop', [String(name)]).then(function (v) { return !!v; });
      },
      keys: function () {
        try { privOf(this, 'caches'); } catch (e) { return rejected(e); }
        return pcallP('cache.keys', []);
      },
      match: function (request, options) {
        var self = this;
        return attempt(function () {
          privOf(self, 'caches');
          var req = toRequest(request, 'match');
          var name = options && options.cacheName !== undefined ? String(options.cacheName) : null;
          if (req.method !== 'GET' && !(options && options.ignoreMethod)) return resolved(undefined);
          var go = function () {
            return pcallP('cache.match', [name].concat(queryArgs(req, options), [false])).then(function (l) {
              return l.length ? toResponse(l[0]) : undefined;
            });
          };
          if (name === null) return go();
          return pcallP('cache.has', [name]).then(function (has) { return has ? go() : undefined; });
        });
      }
    });
    var cachesObj = Object.create(CacheStorage.prototype);
    priv.set(cachesObj, { kind: 'caches' });
    Object.defineProperty(G, 'caches', { get: function () { return cachesObj; }, enumerable: true, configurable: true });
  })();
