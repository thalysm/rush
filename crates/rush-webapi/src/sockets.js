  // ===================================================================
  // EventSource (SSE) e WebSocket. Colado no prelúdio na marca
  // `@rede:soquetes@` (ver lib.rs); usa os auxiliares de lá e de
  // streams.js (asBytes, rawStream...).
  // ===================================================================

  function originOf(u) {
    var m = /^([a-z][a-z0-9+.-]*:\/\/[^/?#]*)/i.exec(u);
    return m ? m[1].toLowerCase() : 'null';
  }

  // Eventos vindos da rede são confiáveis (isTrusted).
  function netEvent(C, type, init) {
    trustedFlag = true;
    try { return new C(type, init); } finally { trustedFlag = false; }
  }

  // ------------------------------------------------------- EventSource
  function EventSource(url, init) {
    if (!new.target) throw new TypeError("Failed to construct 'EventSource': Please use the 'new' operator.");
    if (arguments.length < 1) throw new TypeError("Failed to construct 'EventSource': 1 argument required, but only 0 present.");
    var p = N.urlParse(String(url), N.locHref());
    if (!p) throw new DOMException("Failed to construct 'EventSource': Cannot open an EventSource to '" + url + "'. The URL is invalid.", 'SyntaxError');
    def(this, '_url', p[0]);
    def(this, '_cred', !!(init && init.withCredentials));
    def(this, '_rs', 0);
    def(this, '_req', 0);
    def(this, '_last', '');
    def(this, '_retry', 3000);
    def(this, '_timer', 0);
    this.onopen = this.onmessage = this.onerror = null;
    var self = this;
    setTimeout(function () { esConnect(self); }, 0);
  }
  EventSource.prototype = Object.create(ETP);
  def(EventSource.prototype, 'constructor', EventSource);
  ['CONNECTING', 'OPEN', 'CLOSED'].forEach(function (n, i) { EventSource[n] = i; def(EventSource.prototype, n, i); });
  getter(EventSource.prototype, 'url', function () { return this._url; });
  getter(EventSource.prototype, 'withCredentials', function () { return this._cred; });
  getter(EventSource.prototype, 'readyState', function () { return this._rs; });
  function esFire(es, e) {
    var h = es['on' + e.type];
    if (typeof h === 'function') callListener(h, es, e);
    dispatch(es, e);
  }
  function esFail(es) {
    if (es._rs === 2) return;
    def(es, '_rs', 2);
    esFire(es, netEvent(Event, 'error'));
  }
  function esReconnect(es) {
    if (es._rs === 2) return;
    def(es, '_rs', 0);
    esFire(es, netEvent(Event, 'error'));
    if (es._rs !== 0) return;
    def(es, '_timer', setTimeout(function () { def(es, '_timer', 0); if (es._rs === 0) esConnect(es); }, es._retry));
  }
  function esConnect(es) {
    if (es._rs === 2) return;
    var headers = [['accept', 'text/event-stream'], ['cache-control', 'no-cache']];
    if (es._last) headers.push(['last-event-id', es._last]);
    var dec = new G.TextDecoder();
    var buf = '';
    var first = true;
    var data = '';
    var type = '';
    var lastId = es._last;
    var gotData = false;
    function dispatchEvent() {
      def(es, '_last', lastId);
      if (!gotData) { type = ''; return; }
      gotData = false;
      if (data.charAt(data.length - 1) === '\n') data = data.slice(0, -1);
      var e = netEvent(G.MessageEvent, type || 'message', { data: data, origin: originOf(es._url), lastEventId: lastId });
      data = '';
      type = '';
      if (es._rs === 1) esFire(es, e);
    }
    function line(l) {
      if (l === '') { dispatchEvent(); return; }
      if (l.charAt(0) === ':') return;
      var i = l.indexOf(':');
      var field = i < 0 ? l : l.slice(0, i);
      var value = i < 0 ? '' : l.slice(i + 1);
      if (value.charAt(0) === ' ') value = value.slice(1);
      if (field === 'data') { data += value + '\n'; gotData = true; }
      else if (field === 'event') type = value;
      else if (field === 'id') { if (value.indexOf('\0') < 0) lastId = value; }
      else if (field === 'retry') { if (/^[0-9]+$/.test(value)) def(es, '_retry', parseInt(value, 10)); }
    }
    function feed(text) {
      if (first) { first = false; if (text.charCodeAt(0) === 0xfeff) text = text.slice(1); }
      buf += text;
      var start = 0;
      for (var k = 0; k < buf.length; k++) {
        var c = buf.charCodeAt(k);
        if (c === 13 || c === 10) {
          // CR LF conta como um fim de linha só; um CR no fim do buffer
          // espera o próximo pedaço para saber.
          if (c === 13 && k + 1 === buf.length) break;
          line(buf.slice(start, k));
          if (c === 13 && buf.charCodeAt(k + 1) === 10) k++;
          start = k + 1;
          if (es._rs === 2) return;
        }
      }
      buf = buf.slice(start);
    }
    def(es, '_req', rawStream({
      url: es._url, method: 'GET', headers: headers, body: null,
      mode: 'cors', credentials: es._cred ? 'include' : 'same-origin', redirect: 'follow', cache: 'no-store'
    }, function (kind, a, b, c, d) {
      if (es._rs === 2) { if (kind === 'data') N.chunksFree([a]); return; }
      if (kind === 'head') {
        var ct = (/(?:^|\r\n)content-type:\s*([^\r;]*)/i.exec(d) || [])[1] || '';
        if (a !== 200 || ct.trim().toLowerCase() !== 'text/event-stream') {
          if (es._req) N.fetchAbort(es._req);
          esFail(es);
          return;
        }
        def(es, '_rs', 1);
        esFire(es, netEvent(Event, 'open'));
      } else if (kind === 'data') {
        feed(dec.decode(bytes(N.chunkBytes(a)), { stream: true }));
      } else if (kind === 'raw') {
        feed(dec.decode(bytes(a), { stream: true }));
      } else if (kind === 'end' || kind === 'error') {
        // Fim ou queda da conexão: reconecta depois de `retry` ms.
        def(es, '_req', 0);
        esReconnect(es);
      }
      void b; void c;
    }));
  }
  methods(EventSource.prototype, {
    close: function () {
      if (this._rs === 2) return;
      def(this, '_rs', 2);
      if (this._timer) { clearTimeout(this._timer); def(this, '_timer', 0); }
      if (this._req) { N.fetchAbort(this._req); def(this, '_req', 0); }
    }
  });
  G.EventSource = EventSource;

  // --------------------------------------------------------- WebSocket
  eventClass('CloseEvent', Event, { wasClean: false, code: 0, reason: '' });
  function WebSocket(url, protocols) {
    if (!new.target) throw new TypeError("Failed to construct 'WebSocket': Please use the 'new' operator.");
    if (arguments.length < 1) throw new TypeError("Failed to construct 'WebSocket': 1 argument required, but only 0 present.");
    var p = N.urlParse(String(url), N.locHref());
    if (!p) throw new DOMException("Failed to construct 'WebSocket': The URL '" + url + "' is invalid.", 'SyntaxError');
    var u = p[0];
    if (/^http:/i.test(u)) u = 'ws:' + u.slice(5);
    else if (/^https:/i.test(u)) u = 'wss:' + u.slice(6);
    if (!/^wss?:/i.test(u)) throw new DOMException("Failed to construct 'WebSocket': The URL's scheme must be either 'http', 'https', 'ws', or 'wss'. '" + u.split(':')[0] + ":' is not allowed.", 'SyntaxError');
    var hash = u.indexOf('#');
    if (hash >= 0) throw new DOMException("Failed to construct 'WebSocket': The URL contains a fragment identifier ('" + u.slice(hash + 1) + "'). Fragment identifiers are not allowed in WebSocket URLs.", 'SyntaxError');
    if (/^ws:/i.test(u) && /^https:/i.test(N.locHref()) && !/^ws:\/\/(localhost|127\.0\.0\.1|\[::1\])(:|\/)/i.test(u)) {
      throw new DOMException("Failed to construct 'WebSocket': An insecure WebSocket connection may not be initiated from a page loaded over HTTPS.", 'SecurityError');
    }
    var list = protocols === undefined ? [] : typeof protocols === 'string' ? [protocols] : Array.from(protocols, String);
    var seen = {};
    list.forEach(function (s) {
      if (!/^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/.test(s) || seen['$' + s]) {
        throw new DOMException("Failed to construct 'WebSocket': The subprotocol '" + s + "' is invalid.", 'SyntaxError');
      }
      seen['$' + s] = 1;
    });
    var self = this;
    def(self, '_url', u);
    def(self, '_rs', 0);
    def(self, '_proto', '');
    def(self, '_ext', '');
    def(self, '_bt', 'blob');
    def(self, '_errFired', false);
    self.onopen = self.onmessage = self.onerror = self.onclose = null;
    def(self, '_id', N.wsOpen(u, list, function (kind, a, b, c) { wsEvent(self, kind, a, b, c); }));
  }
  WebSocket.prototype = Object.create(ETP);
  def(WebSocket.prototype, 'constructor', WebSocket);
  ['CONNECTING', 'OPEN', 'CLOSING', 'CLOSED'].forEach(function (n, i) { WebSocket[n] = i; def(WebSocket.prototype, n, i); });
  getter(WebSocket.prototype, 'url', function () { return this._url; });
  getter(WebSocket.prototype, 'readyState', function () { return this._rs; });
  getter(WebSocket.prototype, 'protocol', function () { return this._proto; });
  getter(WebSocket.prototype, 'extensions', function () { return this._ext; });
  getter(WebSocket.prototype, 'bufferedAmount', function () { return this._rs === 3 ? 0 : N.wsBuffered(this._id); });
  getter(WebSocket.prototype, 'binaryType', function () { return this._bt; }, function (v) {
    v = String(v);
    if (v === 'blob' || v === 'arraybuffer') def(this, '_bt', v);
  });
  function wsFire(ws, e) {
    var h = ws['on' + e.type];
    if (typeof h === 'function') callListener(h, ws, e);
    dispatch(ws, e);
  }
  function wsEvent(ws, kind, a, b, c) {
    if (kind === 'open') {
      if (ws._rs !== 0) return;
      def(ws, '_rs', 1);
      def(ws, '_proto', a || '');
      def(ws, '_ext', b || '');
      wsFire(ws, netEvent(Event, 'open'));
    } else if (kind === 'text' || kind === 'binary') {
      if (ws._rs !== 1) return;
      var data = a;
      if (kind === 'binary') {
        var u = bytes(a);
        data = ws._bt === 'arraybuffer' ? (u.buffer || u) : new Blob([u]);
      }
      wsFire(ws, netEvent(G.MessageEvent, 'message', { data: data, origin: originOf(ws._url) }));
    } else if (kind === 'error') {
      if (ws._errFired || ws._rs === 3) return;
      def(ws, '_errFired', true);
      wsFire(ws, netEvent(Event, 'error'));
    } else if (kind === 'close') {
      if (ws._rs === 3) return;
      def(ws, '_rs', 3);
      if (!c && !ws._errFired) { def(ws, '_errFired', true); wsFire(ws, netEvent(Event, 'error')); }
      wsFire(ws, netEvent(G.CloseEvent, 'close', { wasClean: !!c, code: a, reason: b || '' }));
    }
  }
  methods(WebSocket.prototype, {
    send: function (data) {
      if (arguments.length < 1) throw new TypeError("Failed to execute 'send' on 'WebSocket': 1 argument required, but only 0 present.");
      if (this._rs === 0) throw new DOMException("Failed to execute 'send' on 'WebSocket': Still in CONNECTING state.", 'InvalidStateError');
      if (this._rs !== 1) return;
      if (data instanceof Blob) N.wsSend(this._id, bytes(data._b));
      else if (data && typeof data === 'object' && data.byteLength !== undefined) N.wsSend(this._id, asBytes(data));
      else N.wsSend(this._id, String(data));
    },
    close: function (code, reason) {
      if (code !== undefined) {
        code = Number(code) & 0xffff;
        if (code !== 1000 && (code < 3000 || code > 4999)) {
          throw new DOMException("Failed to execute 'close' on 'WebSocket': The close code must be either 1000, or between 3000 and 4999. " + code + ' is neither.', 'InvalidAccessError');
        }
      }
      if (reason !== undefined) {
        reason = String(reason);
        if (N.textEncode(reason).length > 123) throw new DOMException("Failed to execute 'close' on 'WebSocket': The close reason must not be greater than 123 UTF-8 bytes.", 'SyntaxError');
      }
      if (this._rs >= 2) return;
      def(this, '_rs', 2);
      N.wsClose(this._id, code, reason);
    }
  });
  G.WebSocket = WebSocket;
