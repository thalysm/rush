  // ===================================================================
  // Quadros vivos: `<iframe>` noutro processo (frames.rs). Colado no
  // prelúdio na marca `@dom:quadros@`. Daqui uma página vê das janelas dos
  // outros quadros só o que o HTML deixa ver entre origens (§ 7.2.1.3):
  // `postMessage`, `parent`, `top`, `frames`, `length`, `closed`, os quadros
  // por nome ou número, e navegar por `location`. O resto dá SecurityError.
  // Quem entrega as mensagens, e com que origem, é o navegador.
  // ===================================================================
  // [id, origem opaca, nome, origens de fora, permitido, referrer] ou null.
  var FR = N.frameSelf();
  var frameTree = [];               // { id, parent, node, doc, name, url }
  var frameWins = Object.create(null);  // janelas dos outros, uma por quadro
  var frameLinks = Object.create(null); // canal com cada documento
  var frameHandles = new WeakMap();     // janela → quem é
  var CROSS_PROPS = ['window', 'self', 'location', 'close', 'closed', 'focus', 'blur', 'frames', 'length', 'top', 'opener', 'parent', 'postMessage'];

  function readTree() {
    frameTree = N.frameTree().map(function (r) { return { id: r[0], parent: r[1], node: r[2], doc: r[3], name: r[4], url: r[5] }; });
    // Canais com documentos que já se foram.
    Object.keys(frameLinks).forEach(function (k) {
      var p = k.split(':');
      if (!frameTree.some(function (t) { return t.id === +p[0] && t.doc === +p[1]; })) delete frameLinks[k];
    });
  }
  function frameInfo(id) { return frameTree.filter(function (t) { return t.id === id; })[0]; }
  function ownOrigin() { return FR && FR[1] ? 'null' : location.origin; }
  function crossDenied(what) {
    return new DOMException("Failed to read a named property '" + String(what) + "' from 'Window': Blocked a frame with origin \"" + ownOrigin() + '" from accessing a cross-origin frame.', 'SecurityError');
  }
  // `h`: { node, serial } (quadro desta página) ou { id }.
  function handleId(h) {
    if (h.id) return h.id;
    var t = frameTree.filter(function (t) { return t.parent === FR[0] && t.node === h.node; })[0];
    return t ? t.id : 0;
  }
  function handleGone(h) {
    if (h.id) return !frameInfo(h.id);
    var el = N.frameElement(h.node), l = el && N.frameLive(el);
    return !l || l[1] !== h.serial;
  }
  // Janela do quadro `id` da aba.
  function windowOf(id) {
    if (id === FR[0]) return G;
    var t = frameInfo(id);
    if (t && t.parent === FR[0] && t.node) {
      var el = N.frameElement(t.node);
      if (el) return el.contentWindow;
    }
    return frameWins['i' + id] || (frameWins['i' + id] = remoteWindow({ id: id }));
  }
  // O que `window.open(url, target)` devolve para um quadro da aba.
  function targetWindow(target) {
    if (!FR || target === '_self') return G;
    var t = frameInfo(FR[0]);
    if (target === '_top') return windowOf(1);
    if (target === '_parent') return windowOf(t && t.parent || 1);
    var hit = frameTree.filter(function (t) { return t.name === target; })[0];
    return hit ? windowOf(hit.id) : G;
  }
  function childrenOf(id) { return frameTree.filter(function (t) { return t.parent === id; }); }
  // Canal com o documento atual do quadro; `target`: a origem pedida.
  function frameLink(id, doc) {
    var k = id + ':' + doc, l = frameLinks[k];
    if (!l) {
      l = frameLinks[k] = new Link(function (text) {
        var m = l.main;
        l.main = null;
        if (m) N.framePost(m[0], m[1], m[2], text); else N.framePort(id, doc, text);
      }, FR[0] + '.');
    }
    return l;
  }
  function checkTarget(o) {
    if (o === '*' || o === '/') return o;
    var u;
    try { u = new URL(o); } catch (e) { throw new DOMException("Failed to execute 'postMessage' on 'Window': Invalid target origin '" + o + "' in a call to 'postMessage'.", 'SyntaxError'); }
    return u.origin === 'null' ? o : u.origin;
  }
  function postOptions(args) {
    if (!args.length) throw new TypeError("Failed to execute 'postMessage' on 'Window': 1 argument required, but only 0 present.");
    var target = args[1], transfer = args[2];
    if (target !== null && typeof target === 'object') { transfer = target.transfer; target = target.targetOrigin; }
    return [checkTarget(target === undefined ? '/' : String(target)), transfer];
  }
  function remotePost(h, args) {
    var o = postOptions(args), id = handleId(h), t = frameInfo(id);
    var l = frameLink(id, t ? t.doc : 0);
    l.main = h.id ? [false, h.id, o[0]] : [true, h.node, o[0]];
    try { l.send(null, args[0], o[1]); } finally { l.main = null; }
  }
  function remoteNavigate(h, url, replace) {
    if (!handleGone(h)) N.frameNavigate(!h.id, h.id || h.node, String(url), !!replace);
  }
  // O que se lê sem erro em qualquer objeto de outra origem.
  function crossSymbol(k) { return k === 'then' || k === Symbol.toStringTag || k === Symbol.hasInstance || k === Symbol.isConcatSpreadable; }
  // `local()`: a janela de verdade, se o documento mora nesta página.
  function sealed(get, set, keys, local) {
    var deny = function (t, k) { throw crossDenied(k); };
    var none = function () { return null; };
    var shut = {
      get: function (t, k) { return get(k); },
      set: function (t, k, v) { if (!set(k, v)) throw crossDenied(k); return true; },
      has: function (t, k) { if (keys().indexOf(k) >= 0 || crossSymbol(k)) return keys().indexOf(k) >= 0; throw crossDenied(k); },
      ownKeys: function () { return keys(); },
      getOwnPropertyDescriptor: function (t, k) {
        if (crossSymbol(k)) return undefined;
        if (keys().indexOf(k) < 0) throw crossDenied(k);
        return { value: get(k), writable: false, enumerable: false, configurable: true };
      },
      getPrototypeOf: function () { return null; },
      setPrototypeOf: function (t, p) { return p === null; },
      isExtensible: function () { return true; },
      preventExtensions: function () { return false; },
      defineProperty: deny,
      deleteProperty: deny
    };
    var open = {}, w = local || none;
    Object.keys(shut).forEach(function (trap) {
      open[trap] = function (t) {
        var real = w();
        if (!real) return shut[trap].apply(null, arguments);
        var args = Array.prototype.slice.call(arguments);
        args[0] = real;
        if (trap === 'get') args.length = 2;
        if (trap === 'set') args.length = 3;
        // O alvo do Proxy é outro objeto: nada pode dizer que é fixo.
        if (trap === 'isExtensible') return true;
        if (trap === 'preventExtensions') return false;
        if (trap === 'defineProperty') args[2] = Object.assign({}, args[2], { configurable: true });
        var out = Reflect[trap].apply(null, args);
        if (trap === 'getOwnPropertyDescriptor' && out) out.configurable = true;
        return out;
      };
    });
    return new Proxy(Object.create(null), open);
  }
  function remoteLocation(h) {
    var fns = { replace: function replace(u) { remoteNavigate(h, u, true); } };
    // De um documento da mesma origem, o endereço se lê.
    var part = function (k) {
      var i = URL_PARTS.indexOf(k), t = i >= 0 && frameInfo(handleId(h));
      if (t && t.url) return (N.urlParse(t.url) || [])[i];
      if (t && k === 'href' && t.doc === 0) return 'about:blank';
    };
    return sealed(function (k) {
      if (k === 'replace') return fns.replace;
      if (crossSymbol(k)) return undefined;
      var v = part(k);
      if (v !== undefined) return v;
      if ((k === 'toString' || k === Symbol.toPrimitive) && part('href') !== undefined) return function () { return part('href'); };
      if (k === 'assign' && part('href') !== undefined) return function assign(u) { remoteNavigate(h, u, false); };
      throw crossDenied(k);
    }, function (k, v) {
      if (k !== 'href') return false;
      remoteNavigate(h, v, false);
      return true;
    }, function () { return ['href', 'replace']; });
  }
  function remoteWindow(h) {
    var me, loc, fns = {
      postMessage: function postMessage() { remotePost(h, arguments); },
      focus: function focus() { if (h.node) { var el = N.frameElement(h.node); if (el) el.focus(); } },
      blur: function blur() {},
      close: function close() {}
    };
    function kids() { var id = handleId(h); return id ? childrenOf(id) : []; }
    me = sealed(function (k) {
      switch (k) {
        case 'window': case 'self': case 'frames': return me;
        case 'location': return loc || (loc = remoteLocation(h));
        case 'closed': return handleGone(h);
        case 'length': return kids().length;
        case 'top': return handleGone(h) ? null : windowOf(1);
        case 'opener': return null;
        case 'parent':
          if (handleGone(h)) return null;
          if (h.node) return G;
          var t = frameInfo(h.id);
          return t.parent ? windowOf(t.parent) : me;
      }
      if (fns[k]) return fns[k];
      if (crossSymbol(k)) return undefined;
      if (typeof k === 'string') {
        var list = kids(), hit = /^(0|[1-9]\d*)$/.test(k) ? list[k] : list.filter(function (t) { return t.name === k; })[0];
        if (hit) return windowOf(hit.id);
      }
      throw crossDenied(k);
    }, function (k, v) {
      if (k !== 'location') return false;
      remoteNavigate(h, v, false);
      return true;
    }, function () { return kids().map(function (t, i) { return String(i); }).concat(CROSS_PROPS); }, function () {
      var el = h.node && N.frameElement(h.node), l = el && N.frameLive(el);
      return l && l[2] && l[1] === h.serial ? el.contentWindow : null;
    });
    frameHandles.set(me, h);
    return me;
  }

  // Chegou uma mensagem do documento `doc` do quadro `from`.
  function frameMessage(from, doc, origin, text) {
    var m, source = windowOf(from);
    try { m = frameLink(from, doc).receive(text); } catch (e) {
      dispatch(G, trusted(G.MessageEvent, 'messageerror', { origin: origin, source: source }));
      return;
    }
    if (m) dispatch(G, messageEvent(m, { origin: origin, source: source }));
  }
  function framePort(from, doc, text) {
    try { frameLink(from, doc).receive(text); } catch (e) { N.error('porta entre quadros: ' + errText(e), e); }
  }

  if (FR) (function () {
    var IP = G.HTMLIFrameElement.prototype;
    var localWindow = Object.getOwnPropertyDescriptor(IP, 'contentWindow').get;
    var localDocument = Object.getOwnPropertyDescriptor(IP, 'contentDocument').get;
    getter(IP, 'contentWindow', function () {
      var l = N.frameLive(this);
      if (!l || l[2]) return localWindow.call(this);
      var k = 'n' + l[0] + ':' + l[1];
      return frameWins[k] || (frameWins[k] = remoteWindow({ node: l[0], serial: l[1] }));
    });
    getter(IP, 'contentDocument', function () { var l = N.frameLive(this); return l && !l[2] ? null : localDocument.call(this); });
    methods(IP, { getSVGDocument: function () { return null; } });

    // `[Replaceable]`: a página pode pôr outro valor por cima.
    function replaceable(name, get) {
      Object.defineProperty(G, name, { get: get, enumerable: true, configurable: true, set: function (v) {
        Object.defineProperty(G, name, { value: v, writable: true, enumerable: true, configurable: true });
      } });
    }
    replaceable('length', function () { return D.getElementsByTagName('iframe').length; });
    if (FR[0] !== 1) {
      replaceable('parent', function () { var t = frameInfo(FR[0]); return windowOf(t && t.parent || 1); });
      Object.defineProperty(G, 'top', { get: function () { return windowOf(1); }, enumerable: true, configurable: true });
      G.name = FR[2];
    }
    if (FR[1]) {
      // Origem opaca: sem armazenamento nem cookies (HTML § 12.2.2).
      ['localStorage', 'sessionStorage'].forEach(function (k) {
        Object.defineProperty(G, k, { enumerable: true, configurable: true, get: function () {
          throw new DOMException("Failed to read the '" + k + "' property from 'Window': The document is sandboxed and lacks the 'allow-same-origin' flag.", 'SecurityError');
        } });
      });
    }
    readTree();
  })();
