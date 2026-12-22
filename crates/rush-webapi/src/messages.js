  // ===================================================================
  // Clone estruturado, MessageChannel e Web Workers. Colado no prelúdio na
  // marca `@dom:mensagens@` (ver lib.rs). Dentro da página os valores são
  // copiados direto (`clone`); entre threads viajam em texto (`serialize`,
  // de platform.js), e as portas transferidas ficam ligadas pelo canal do
  // worker (`Link`).
  // ===================================================================
  var tagOf = Object.prototype.toString;
  function notCloned(what) { return new DOMException(what + ' could not be cloned.', 'DataCloneError'); }
  function isBuffer(v) { return tagOf.call(v) === '[object ArrayBuffer]'; }

  // Copia `v`; `seen` guarda o que já foi copiado (ciclos, referências
  // repetidas e os transferidos, que entram antes).
  function clone(v, seen) {
    if (v === null || typeof v !== 'object') {
      if (typeof v === 'function' || typeof v === 'symbol') throw notCloned(String(v).slice(0, 60));
      return v;
    }
    if (seen.has(v)) return seen.get(v);
    var out, i, k;
    function keep(o) { seen.set(v, o); return o; }
    if (Array.isArray(v)) {
      out = keep(new Array(v.length));
      var keys = Object.keys(v);
      for (i = 0; i < keys.length; i++) out[keys[i]] = clone(v[keys[i]], seen);
      return out;
    }
    if (ArrayBuffer.isView(v)) {
      var buf = clone(v.buffer, seen), C = G[tagOf.call(v).slice(8, -1)];
      return keep(C === DataView ? new DataView(buf, v.byteOffset, v.byteLength) : new C(buf, v.byteOffset, v.length));
    }
    switch (tagOf.call(v)) {
      case '[object Date]': return keep(new Date(Number(v)));
      case '[object RegExp]': return keep(new RegExp(v.source, v.flags));
      case '[object Boolean]': case '[object Number]': case '[object String]': return keep(Object(v.valueOf()));
      case '[object BigInt]': return keep(Object(v.valueOf()));
      case '[object ArrayBuffer]':
        if (v.detached) throw notCloned('An ArrayBuffer is detached and');
        return keep(v.slice(0));
      case '[object Map]':
        out = keep(new Map());
        Array.from(v).forEach(function (p) { out.set(clone(p[0], seen), clone(p[1], seen)); });
        return out;
      case '[object Set]':
        out = keep(new Set());
        Array.from(v).forEach(function (x) { out.add(clone(x, seen)); });
        return out;
      case '[object Error]': return keep(cloneError_(v, seen));
    }
    if (v instanceof DOMException) return keep(new DOMException(v.message, v.name));
    if (v instanceof Error) return keep(cloneError_(v, seen));
    if (v instanceof G.File) return keep(new G.File([v], v.name, { type: v.type, lastModified: v.lastModified }));
    if (v instanceof G.Blob) return keep(new G.Blob([v], { type: v.type }));
    if (v instanceof G.FileList) return keep(listOf(G.FileList, itemsOf(v).slice()));
    if (v instanceof ImageData) return keep(new ImageData(new Uint8ClampedArray(v.data), v.width, v.height));
    if (v instanceof G.ImageBitmap) return keep(copyBitmap(v));
    if (G.CryptoKey && v instanceof G.CryptoKey) return keep(v);
    if (uncloneable(v)) throw notCloned(tagOf.call(v));
    out = keep({});
    var names = Object.keys(v);
    for (i = 0; i < names.length; i++) {
      k = names[i];
      Object.defineProperty(out, k, { value: clone(v[k], seen), writable: true, enumerable: true, configurable: true });
    }
    return out;
  }
  function uncloneable(v) {
    return v === G || v instanceof NodeC || v instanceof G.EventTarget || v instanceof WeakMap || v instanceof WeakSet || v instanceof WeakRef ||
      v instanceof Promise || v instanceof Event || v instanceof G.ReadableStream || v instanceof G.Response || v instanceof G.Request || v instanceof G.Headers;
  }
  var ERRORS = { EvalError: 1, RangeError: 1, ReferenceError: 1, SyntaxError: 1, TypeError: 1, URIError: 1 };
  function cloneError_(v, seen) {
    var name = String(v.name), E = ERRORS[name] ? G[name] : Error;
    var d = Object.getOwnPropertyDescriptor(v, 'message');
    var o = d && 'value' in d ? new E(String(d.value)) : new E();
    if (typeof v.stack === 'string') def(o, 'stack', v.stack);
    if (Object.prototype.hasOwnProperty.call(v, 'cause')) def(o, 'cause', clone(v.cause, seen));
    return o;
  }

  // Confere a lista de transferência (`postMessage(v, [a, b])` ou
  // `{ transfer: [...] }`).
  function transferList(t) {
    if (t == null) return [];
    if (typeof t === 'object' && typeof t[Symbol.iterator] !== 'function') t = t.transfer;
    if (t == null) return [];
    var l = Array.from(t);
    l.forEach(function (x, i) {
      if (l.indexOf(x) !== i) throw new DOMException('Transfer list contains duplicate objects.', 'DataCloneError');
      if (x instanceof MessagePort) {
        if (x._p.gone) throw new DOMException('Port at index ' + i + ' is already neutered.', 'DataCloneError');
      } else if (x && typeof x === 'object' && isBuffer(x)) {
        if (x.detached) throw new DOMException('ArrayBuffer at index ' + i + ' is already detached.', 'DataCloneError');
      } else if (!(x instanceof G.ImageBitmap)) {
        throw typeof x === 'object' && x ? new DOMException('Value at index ' + i + ' does not have a transferable type.', 'DataCloneError')
          : new TypeError('The transfer list contains a value that is not an object.');
      }
    });
    return l;
  }
  // O que sai de quem mandou depois da cópia.
  function detachAll(list) {
    list.forEach(function (x) {
      if (isBuffer(x)) x.transfer();
      else if (x instanceof G.ImageBitmap) x.close();
    });
  }
  // [cópia, portas] para o mesmo processo.
  function cloneMessage(v, transfer) {
    if ((v === null || typeof v !== 'object') && !transfer) return [clone(v), []];
    var list = transferList(transfer), seen = new Map(), ports = [];
    list.forEach(function (x) {
      if (x instanceof MessagePort) { var p = newPort(); ports.push([x, p]); seen.set(x, p); }
    });
    var out = clone(v, seen);
    ports.forEach(function (x) { movePort(x[0], x[1]); });
    detachAll(list);
    return [out, ports.map(function (x) { return x[1]; })];
  }
  def(G, 'structuredClone', function (v, opts) {
    if (!arguments.length) throw new TypeError("Failed to execute 'structuredClone' on 'Window': 1 argument required, but only 0 present.");
    return cloneMessage(v, opts)[0];
  });
  function messageEvent(m, extra) {
    var init = { data: m[0], ports: Object.freeze(m[1]) };
    if (extra) Object.assign(init, extra);
    return trusted(G.MessageEvent, 'message', init);
  }

  // ------------------------------------------------------ MessagePort
  // `_p`: { other: porta local do outro lado, ou link+id: outra thread;
  //         queue: mensagens até `start()`; gone: transferida }.
  function MessagePort() { illegal(); }
  MessagePort.prototype = Object.create(ETP);
  Object.setPrototypeOf(MessagePort, G.EventTarget);
  function newPort() {
    var p = Object.create(MessagePort.prototype);
    def(p, '_p', { other: null, link: null, id: null, queue: [], started: false, closed: false, gone: false, pipe: null });
    return p;
  }
  function portState(p) { return p && p._p || illegalInvocation(); }
  function pair(a, b) { a._p.other = b; b._p.other = a; }
  // Chegou uma mensagem ([dados, portas]) para a porta.
  function portReceive(port, m) {
    var p = port._p;
    if (p.closed) return;
    if (p.pipe) { portSend(p.pipe, m[0], m[1]); return; }
    if (!p.started) { p.queue.push(m); return; }
    dispatch(port, messageEvent(m));
  }
  function portStart(port) {
    var p = portState(port);
    if (p.started || p.closed) return;
    p.started = true;
    var q = p.queue;
    p.queue = [];
    if (q.length) N.postTask(function () { q.forEach(function (m) { portReceive(port, m); }); });
  }
  function portSend(port, data, transfer) {
    var p = portState(port);
    if (p.link) {
      p.link.send(p.id, data, transfer);
      return;
    }
    var m = cloneMessage(data, transfer);
    if (p.closed || !p.other) return;
    // O destino pode mudar de mãos até a tarefa rodar.
    var to = p.other;
    N.postTask(function () {
      while (to._p.moved) to = to._p.moved;
      portReceive(to, m);
    });
  }
  // `to` assume o lugar de `from` (transferência na mesma thread).
  function movePort(from, to) {
    var p = from._p, q = to._p;
    q.other = p.other; q.link = p.link; q.id = p.id; q.queue = p.queue; q.closed = p.closed;
    if (q.other) q.other._p.other = to;
    if (q.link) q.link.ports[q.id] = to;
    p.moved = to;
    p.gone = p.closed = true; p.other = p.link = null; p.queue = [];
  }
  methods(MessagePort.prototype, {
    constructor: MessagePort,
    postMessage: function (data, transfer) {
      if (!arguments.length) throw new TypeError("Failed to execute 'postMessage' on 'MessagePort': 1 argument required, but only 0 present.");
      portSend(this, data, transfer);
    },
    start: function () { portStart(this); },
    close: function () {
      var p = portState(this);
      if (p.closed) return;
      p.closed = true;
      if (p.link) { p.link.closePort(p.id); return; }
      var o = p.other;
      p.other = null;
      if (o) { o._p.other = null; N.postTask(function () { dispatch(o, trusted(Event, 'close', {})); }); }
    }
  });
  ['message', 'messageerror', 'close'].forEach(function (t) { defineHandler(MessagePort.prototype, t); });
  (function () {
    // Definir `onmessage` já começa a entrega.
    var d = Object.getOwnPropertyDescriptor(MessagePort.prototype, 'onmessage'), set = d.set;
    d.set = function (f) { portState(this); set.call(this, f); portStart(this); };
    Object.defineProperty(MessagePort.prototype, 'onmessage', d);
  })();
  function MessageChannel() {
    if (!new.target) throw new TypeError("Failed to construct 'MessageChannel': Please use the 'new' operator.");
    var a = newPort(), b = newPort();
    pair(a, b);
    def(this, '_v', { port1: a, port2: b });
  }
  slots(MessageChannel.prototype, 'port1 port2');
  G.MessagePort = MessagePort;
  G.MessageChannel = MessageChannel;

  // ------------------------------------------- canal com outra thread
  // `post(texto)` manda; `side` separa os ids das portas de cada lado. As
  // mensagens são `{p: porta|null, m: valor, t: portas}` ou `{c: porta}`.
  function Link(post, side) {
    this.post = post;
    this.side = side;
    this.next = 0;
    this.ports = Object.create(null);
  }
  // Manda `data` para o objeto principal (id `null`) ou para uma porta.
  Link.prototype.send = function (id, data, transfer) {
    var list = transferList(transfer), self = this, wire = new Map(), ids = [];
    list.forEach(function (x) {
      if (x instanceof MessagePort) { var i = self.side + self.next++; wire.set(x, ids.length); ids.push([x, i]); }
    });
    var tree = serializeTree(data, null, wire);
    ids.forEach(function (x) { self.adopt(x[0], x[1]); });
    this.post(JSON.stringify({ p: id, m: tree, t: ids.map(function (x) { return x[1]; }) }));
    // O que já esperava na porta vai junto.
    ids.forEach(function (x) {
      var p = x[0]._p, q = p.queue;
      p.gone = p.closed = true; p.queue = [];
      q.forEach(function (m) { self.send(x[1], m[0], m[1]); });
    });
    detachAll(list);
  };
  // A porta `port` passa a morar do outro lado, com o nome `id`: aqui fica
  // um par que repassa.
  Link.prototype.adopt = function (port, id) {
    var here = newPort(), p = port._p;
    here._p.link = this; here._p.id = id;
    this.ports[id] = here;
    var back = newPort();
    back._p.other = p.other; back._p.link = p.link; back._p.id = p.id; back._p.closed = p.closed;
    if (p.other) p.other._p.other = back;
    if (p.link) p.link.ports[p.id] = back;
    p.moved = back; p.other = p.link = null;
    here._p.pipe = back; back._p.pipe = here;
  };
  Link.prototype.closePort = function (id) {
    delete this.ports[id];
    this.post(JSON.stringify({ c: id }));
  };
  // Lê uma mensagem; devolve [dados, portas] se era do objeto principal.
  Link.prototype.receive = function (text) {
    var o = JSON.parse(text), self = this;
    if (o.c !== undefined) {
      var gone = this.ports[o.c];
      delete this.ports[o.c];
      if (gone) {
        var to = gone._p.pipe;
        gone._p.closed = true;
        if (to) to.close(); else dispatch(gone, trusted(Event, 'close', {}));
      }
      return null;
    }
    var ports = o.t.map(function (id) {
      var p = newPort();
      p._p.link = self; p._p.id = id;
      return (self.ports[id] = p);
    });
    var m = [deserializeTree(o.m, ports), ports];
    if (o.p === null) return m;
    var port = this.ports[o.p];
    if (port) portReceive(port, m);
    return null;
  };

  // ------------------------------------------------------ Web Workers
  var activeWorkers = Object.create(null);
  function Worker(url, opts) {
    if (!new.target) throw new TypeError("Failed to construct 'Worker': Please use the 'new' operator.");
    if (arguments.length < 1) throw new TypeError("Failed to construct 'Worker': 1 argument required, but only 0 present.");
    var u, type = opts && opts.type !== undefined ? String(opts.type) : 'classic';
    if (type !== 'classic' && type !== 'module') throw new TypeError("Failed to construct 'Worker': The provided value '" + type + "' is not a valid enum value of type WorkerType.");
    try { u = new URL(String(url), D.baseURI || G.location.href); } catch (e) {
      throw new DOMException("Failed to construct 'Worker': '" + url + "' is not a valid URL.", 'SyntaxError');
    }
    if (u.protocol !== 'data:' && u.origin !== G.location.origin) {
      throw new DOMException("Failed to construct 'Worker': Script at '" + u.href + "' cannot be accessed from origin '" + G.location.origin + "'.", 'SecurityError');
    }
    var id = N.workerSpawn(u.href, type === 'module', opts && opts.name !== undefined ? String(opts.name) : '');
    def(this, '_w', { id: id, link: new Link(function (m) { N.workerSend(id, m); }, 'p') });
    activeWorkers[id] = this;
  }
  Worker.prototype = Object.create(EventTarget.prototype);
  Object.setPrototypeOf(Worker, G.EventTarget);
  def(Worker.prototype, 'constructor', Worker);
  ['message', 'messageerror', 'error'].forEach(function (t) { defineHandler(Worker.prototype, t); });
  methods(Worker.prototype, {
    postMessage: function (data, transfer) {
      (this._w || illegalInvocation()).link.send(null, data, transfer);
    },
    terminate: function () {
      var id = (this._w || illegalInvocation()).id;
      N.workerTerminate(id);
      delete activeWorkers[id];
    }
  });
  G.Worker = Worker;
  // Do worker `id`: `message` (texto do Link) ou `error` ([mensagem,
  // arquivo, linha, coluna]; o script que não carregou não tem mensagem).
  function workerDispatch(id, kind, payload) {
    var w = activeWorkers[id];
    if (!w) return;
    if (kind === 'message') {
      var m;
      try { m = w._w.link.receive(payload); } catch (e) { fireSimple(w, 'messageerror'); return; }
      if (m) dispatch(w, messageEvent(m));
      return;
    }
    var d = JSON.parse(payload);
    if (d[0] === null) { dispatch(w, trusted(Event, 'error', {})); return; }
    var e = trusted(G.ErrorEvent, 'error', { cancelable: true, message: d[0], filename: d[1], lineno: d[2], colno: d[3] });
    if (dispatch(w, e)) N.error(d[0] + (d[1] ? ' (' + d[1] + ':' + d[2] + ':' + d[3] + ')' : ''));
  }

  // --------------------------------------------- escopo de um worker
  // Tira do objeto global o que só existe em janelas.
  function hideWindow() {
    var gone = ['document', 'window', 'localStorage', 'sessionStorage', 'history', 'alert', 'confirm', 'prompt', 'print', 'open', 'stop', 'focus', 'blur', 'find',
      'frames', 'parent', 'top', 'opener', 'frameElement', 'length', 'closed', 'status', 'screen', 'visualViewport', 'external', 'event', 'customElements',
      'innerWidth', 'innerHeight', 'outerWidth', 'outerHeight', 'screenX', 'screenY', 'screenLeft', 'screenTop', 'scrollX', 'scrollY', 'pageXOffset', 'pageYOffset',
      'devicePixelRatio', 'scroll', 'scrollTo', 'scrollBy', 'moveTo', 'moveBy', 'resizeTo', 'resizeBy', 'getComputedStyle', 'getSelection', 'matchMedia',
      'requestIdleCallback', 'cancelIdleCallback', 'Image', 'Audio', 'Option', 'Window', 'Document', 'XMLDocument', 'DocumentFragment', 'DocumentType', 'ShadowRoot',
      'Node', 'Element', 'Attr', 'CharacterData', 'Text', 'Comment', 'CDATASection', 'ProcessingInstruction', 'NodeList', 'RadioNodeList', 'NamedNodeMap', 'DOMTokenList',
      'NodeIterator', 'TreeWalker', 'NodeFilter', 'Range', 'StaticRange', 'AbstractRange', 'Selection', 'MutationObserver', 'MutationRecord', 'IntersectionObserver',
      'IntersectionObserverEntry', 'ResizeObserver', 'ResizeObserverEntry', 'ResizeObserverSize', 'DOMParser', 'XMLSerializer', 'XPathEvaluator', 'XPathExpression',
      'XPathResult', 'DOMImplementation', 'History', 'Screen', 'CustomElementRegistry', 'ElementInternals', 'CSSStyleDeclaration', 'CSSStyleSheet', 'StyleSheet',
      'StyleSheetList', 'MediaQueryList', 'UIEvent', 'MouseEvent', 'KeyboardEvent', 'PointerEvent', 'WheelEvent', 'TouchEvent', 'FocusEvent', 'InputEvent',
      'CompositionEvent', 'DragEvent', 'ClipboardEvent', 'DataTransfer', 'MediaSource', 'SourceBuffer', 'CanvasRenderingContext2D', 'Storage'];
    Object.getOwnPropertyNames(G).forEach(function (k) {
      if (/^(HTML|SVG)[A-Z]/.test(k) || (k.slice(0, 2) === 'on' && ['onmessage', 'onmessageerror', 'onerror', 'onunhandledrejection', 'onrejectionhandled', 'onlanguagechange', 'ononline', 'onoffline', 'onfetch', 'oninstall', 'onactivate', 'onnotificationclick', 'onnotificationclose', 'onpush', 'onsync'].indexOf(k) < 0)) gone.push(k);
    });
    gone.forEach(function (k) {
      try { delete G[k]; } catch (e) { /* não configurável */ }
      if (k in G) { try { Object.defineProperty(G, k, { value: undefined, configurable: true, writable: false }); } catch (e) { /* fica */ } }
    });
  }
  // O protótipo do objeto global vira o da interface `name`.
  function scopeInterfaces(name) {
    var proto = Object.create(ETP), base = Object.create(proto);
    [['WorkerGlobalScope', proto], [name, base]].forEach(function (x) {
      var C = function () { illegal(); };
      Object.defineProperty(C, 'name', { value: x[0], configurable: true });
      C.prototype = x[1];
      def(x[1], 'constructor', C);
      def(x[1], Symbol.toStringTag, x[0]);
      def(G, x[0], C);
    });
    Object.setPrototypeOf(G, base);
  }
  function importScripts() {
    var urls = Array.from(arguments, function (u) {
      try { return new URL(String(u), G.location.href).href; } catch (e) {
        throw new DOMException("Failed to execute 'importScripts' on 'WorkerGlobalScope': The URL '" + u + "' is invalid.", 'SyntaxError');
      }
    });
    urls.forEach(function (u) {
      var r;
      try { r = N.fetchSync(u); } catch (e) {
        throw new DOMException("Failed to execute 'importScripts' on 'WorkerGlobalScope': The script at '" + u + "' failed to load.", 'NetworkError');
      }
      N.evalGlobal(r[1], r[0]);
    });
  }
  // Mensagens e erros do lado do worker dedicado.
  var parentLink = null;
  function workerReceive(text) {
    var m;
    try { m = parentLink.receive(text); } catch (e) { fireSimple(G, 'messageerror'); return; }
    if (m) dispatch(G, messageEvent(m));
  }
  // Worker de módulo: as mensagens esperam ele terminar de rodar.
  function workerModule(url) {
    import(url).then(N.workerStarted, function (e) {
      N.workerStarted();
      if (e instanceof Error) reportException(e); else N.workerError('[null]');
    });
  }
  function enterDedicatedWorker(name) {
    parentLink = new Link(N.workerPost, 'w');
    hideWindow();
    scopeInterfaces('DedicatedWorkerGlobalScope');
    ['message', 'messageerror', 'error'].forEach(function (t) { defineHandler(G, t); });
    def(G, 'name', name);
    def(G, 'postMessage', function postMessage(data, transfer) {
      if (!arguments.length) throw new TypeError("Failed to execute 'postMessage' on 'DedicatedWorkerGlobalScope': 1 argument required, but only 0 present.");
      parentLink.send(null, data, transfer);
    });
    def(G, 'close', function close() { N.workerClose(); });
    def(G, 'importScripts', importScripts);
  }
