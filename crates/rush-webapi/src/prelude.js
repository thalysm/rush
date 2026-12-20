// Prelúdio das Web APIs do Rush: a parte escrita em JS (eventos, URL,
// fetch, observadores, location/history/navigator...). Roda uma vez, na
// criação da página, e devolve os ganchos que o lado Rust chama.
//
// N: nativas (crates/rush-webapi/src/window.rs e mo.rs);
// G: o objeto global (window);
// D: o objeto do documento.
(function (N, G, D) {
  'use strict';

  var hasU8 = typeof G.Uint8Array === 'function';
  // O Proxy parcial de builtins.js não serve para Storage/dataset.
  var hasProxy = typeof G.Proxy === 'function' && !G.Proxy.__rushPartial;
  var hasPromise = typeof G.Promise === 'function';
  var hasMap = typeof G.Map === 'function';

  function def(o, k, v) {
    Object.defineProperty(o, k, { value: v, writable: true, configurable: true, enumerable: false });
  }
  function getter(o, k, get, set) {
    Object.defineProperty(o, k, { get: get, set: set, configurable: true, enumerable: true });
  }
  function methods(o, m) {
    for (var k in m) def(o, k, m[k]);
  }
  function bytes(arr) {
    return hasU8 ? new G.Uint8Array(arr) : arr;
  }
  function resolved(v) {
    return hasPromise ? Promise.resolve(v) : { then: function (f) { if (f) f(v); return this; } };
  }
  function rejected(e) {
    return hasPromise ? Promise.reject(e) : { then: function (_, r) { if (r) r(e); return this; } };
  }
  function errText(e) {
    try {
      if (e && typeof e === 'object' && 'message' in e) {
        var s = (e.name || 'Error') + ': ' + e.message;
        if (e.stack) s += '\n' + String(e.stack).split('\n').filter(function (l) { return /^\s*at /.test(l); }).join('\n');
        return s;
      }
      return String(e);
    } catch (x) {
      return 'erro';
    }
  }
  function illegal() {
    throw new TypeError('Illegal constructor');
  }

  // --------------------------------------------------------- DOMException
  var DOM_CODES = {
    IndexSizeError: 1, HierarchyRequestError: 3, WrongDocumentError: 4, InvalidCharacterError: 5,
    NoModificationAllowedError: 7, NotFoundError: 8, NotSupportedError: 9, InvalidStateError: 11,
    SyntaxError: 12, InvalidModificationError: 13, NamespaceError: 14, InvalidAccessError: 15,
    TypeMismatchError: 17, SecurityError: 18, NetworkError: 19, AbortError: 20, URLMismatchError: 21,
    QuotaExceededError: 22, TimeoutError: 23, InvalidNodeTypeError: 24, DataCloneError: 25
  };
  function DOMException(message, name) {
    var e = new Error(message === undefined ? '' : String(message));
    Object.setPrototypeOf(e, new.target ? new.target.prototype : DOMException.prototype);
    def(e, 'name', name === undefined ? 'Error' : String(name));
    def(e, 'code', DOM_CODES[e.name] || 0);
    // A pilha foi capturada como "Error: ..."; a primeira linha leva o nome.
    if (typeof e.stack === 'string') {
      var nl = e.stack.indexOf('\n');
      def(e, 'stack', e.name + ': ' + e.message + (nl < 0 ? '' : e.stack.slice(nl)));
    }
    return e;
  }
  DOMException.prototype = Object.create(Error.prototype);
  def(DOMException.prototype, 'constructor', DOMException);
  // Constantes legadas (INDEX_SIZE_ERR...), sem RegExp.
  for (var dk in DOM_CODES) {
    var cname = '';
    for (var ci = 0; ci < dk.length; ci++) {
      var ch = dk[ci];
      if (ci > 0 && ch >= 'A' && ch <= 'Z') cname += '_';
      cname += ch.toUpperCase();
    }
    if (cname.slice(-6) === '_ERROR') cname = cname.slice(0, -6) + '_ERR';
    DOMException[cname] = DOM_CODES[dk];
  }
  G.DOMException = DOMException;

  // --------------------------------------------------------------- Event
  var NONE = 0, CAPTURING = 1, AT_TARGET = 2, BUBBLING = 3;
  var trustedFlag = false;

  function Event(type, init) {
    if (!new.target) throw new TypeError("Failed to construct 'Event': Please use the 'new' operator.");
    if (arguments.length < 1) throw new TypeError("Failed to construct 'Event': 1 argument required, but only 0 present.");
    init = init || {};
    def(this, '_e', {
      type: String(type), bubbles: !!init.bubbles, cancelable: !!init.cancelable,
      composed: !!init.composed, target: null, current: null, phase: NONE, stop: false,
      stopImm: false, canceled: false, passive: false, trusted: trustedFlag, ts: N.now(),
      path: [], dispatching: false, init: true
    });
  }
  var EP = Event.prototype;
  [['NONE', 0], ['CAPTURING_PHASE', 1], ['AT_TARGET', 2], ['BUBBLING_PHASE', 3]].forEach(function (c) {
    Object.defineProperty(Event, c[0], { value: c[1], enumerable: true });
    Object.defineProperty(EP, c[0], { value: c[1], enumerable: true });
  });
  function ev(e) {
    var s = e && e._e;
    if (!s) throw new TypeError('Illegal invocation');
    return s;
  }
  getter(EP, 'type', function () { return ev(this).type; });
  getter(EP, 'target', function () { return ev(this).target; });
  getter(EP, 'srcElement', function () { return ev(this).target; });
  getter(EP, 'currentTarget', function () { return ev(this).current; });
  getter(EP, 'eventPhase', function () { return ev(this).phase; });
  getter(EP, 'bubbles', function () { return ev(this).bubbles; });
  getter(EP, 'cancelable', function () { return ev(this).cancelable; });
  getter(EP, 'composed', function () { return ev(this).composed; });
  getter(EP, 'defaultPrevented', function () { return ev(this).canceled; });
  getter(EP, 'isTrusted', function () { return ev(this).trusted; });
  getter(EP, 'timeStamp', function () { return ev(this).ts; });
  getter(EP, 'returnValue', function () { return !ev(this).canceled; }, function (v) { if (!v) this.preventDefault(); });
  getter(EP, 'cancelBubble', function () { return ev(this).stop; }, function (v) { if (v) ev(this).stop = true; });
  methods(EP, {
    preventDefault: function () { var s = ev(this); if (s.cancelable && !s.passive) s.canceled = true; },
    stopPropagation: function () { ev(this).stop = true; },
    stopImmediatePropagation: function () { var s = ev(this); s.stop = s.stopImm = true; },
    composedPath: function () { var s = ev(this); return s.dispatching ? s.path.slice() : []; },
    initEvent: function (type, bubbles, cancelable) {
      var s = ev(this);
      if (s.dispatching) return;
      s.type = String(type); s.bubbles = !!bubbles; s.cancelable = !!cancelable;
      s.canceled = s.stop = s.stopImm = false;
    }
  });
  G.Event = Event;

  // Subclasses: nome, pai, campos do init (com o padrão).
  function eventClass(name, parent, fields) {
    var C = function (type, init) {
      if (!new.target) throw new TypeError("Failed to construct '" + name + "': Please use the 'new' operator.");
      var self = new parent(type, init);
      Object.setPrototypeOf(self, new.target.prototype);
      init = init || {};
      for (var k in fields) {
        var v = init[k];
        def(self, '_' + k, v === undefined ? fields[k] : v);
      }
      return self;
    };
    Object.defineProperty(C, 'name', { value: name });
    C.prototype = Object.create(parent.prototype);
    def(C.prototype, 'constructor', C);
    Object.setPrototypeOf(C, parent);
    Object.keys(fields).forEach(function (k) {
      getter(C.prototype, k, function () { return this['_' + k]; });
    });
    G[name] = C;
    return C;
  }
  var CustomEvent = eventClass('CustomEvent', Event, { detail: null });
  def(CustomEvent.prototype, 'initCustomEvent', function (t, b, c, d) { this.initEvent(t, b, c); def(this, '_detail', d); });
  var UIEvent = eventClass('UIEvent', Event, { view: null, detail: 0, which: 0 });
  var mods = { ctrlKey: false, shiftKey: false, altKey: false, metaKey: false };
  function withMods(o) { for (var k in mods) o[k] = mods[k]; return o; }
  var MouseEvent = eventClass('MouseEvent', UIEvent, withMods({
    screenX: 0, screenY: 0, clientX: 0, clientY: 0, button: 0, buttons: 0, relatedTarget: null,
    movementX: 0, movementY: 0
  }));
  var MEP = MouseEvent.prototype;
  getter(MEP, 'pageX', function () { return this._clientX + G.scrollX; });
  getter(MEP, 'pageY', function () { return this._clientY + G.scrollY; });
  getter(MEP, 'x', function () { return this._clientX; });
  getter(MEP, 'y', function () { return this._clientY; });
  getter(MEP, 'offsetX', function () { var r = this.target && this.target.getBoundingClientRect ? this.target.getBoundingClientRect() : { left: 0 }; return this._clientX - r.left; });
  getter(MEP, 'offsetY', function () { var r = this.target && this.target.getBoundingClientRect ? this.target.getBoundingClientRect() : { top: 0 }; return this._clientY - r.top; });
  def(MEP, 'getModifierState', function (k) { return k === 'Control' ? this._ctrlKey : k === 'Shift' ? this._shiftKey : k === 'Alt' ? this._altKey : k === 'Meta' ? this._metaKey : false; });
  eventClass('PointerEvent', MouseEvent, { pointerId: 1, width: 1, height: 1, pressure: 0, tangentialPressure: 0, tiltX: 0, tiltY: 0, twist: 0, pointerType: 'mouse', isPrimary: true });
  def(G.PointerEvent.prototype, 'getCoalescedEvents', function () { return []; });
  eventClass('WheelEvent', MouseEvent, { deltaX: 0, deltaY: 0, deltaZ: 0, deltaMode: 0 });
  eventClass('DragEvent', MouseEvent, { dataTransfer: null });
  var KeyboardEvent = eventClass('KeyboardEvent', UIEvent, withMods({ key: '', code: '', location: 0, repeat: false, isComposing: false, charCode: 0, keyCode: 0 }));
  def(KeyboardEvent.prototype, 'getModifierState', MEP.getModifierState);
  getter(KeyboardEvent.prototype, 'which', function () { return this._keyCode || this._charCode; });
  eventClass('FocusEvent', UIEvent, { relatedTarget: null });
  eventClass('InputEvent', UIEvent, { data: null, inputType: '', isComposing: false, dataTransfer: null });
  def(G.InputEvent.prototype, 'getTargetRanges', function () { return []; });
  eventClass('CompositionEvent', UIEvent, { data: '' });
  eventClass('TouchEvent', UIEvent, withMods({ touches: [], targetTouches: [], changedTouches: [] }));
  eventClass('ErrorEvent', Event, { message: '', filename: '', lineno: 0, colno: 0, error: null });
  eventClass('PromiseRejectionEvent', Event, { promise: null, reason: undefined });
  eventClass('PopStateEvent', Event, { state: null, hasUAVisualTransition: false });
  eventClass('HashChangeEvent', Event, { oldURL: '', newURL: '' });
  eventClass('PageTransitionEvent', Event, { persisted: false });
  eventClass('StorageEvent', Event, { key: null, oldValue: null, newValue: null, url: '', storageArea: null });
  eventClass('MessageEvent', Event, { data: null, origin: '', lastEventId: '', source: null, ports: [] });
  eventClass('ProgressEvent', Event, { lengthComputable: false, loaded: 0, total: 0 });
  eventClass('AnimationEvent', Event, { animationName: '', elapsedTime: 0, pseudoElement: '' });
  eventClass('TransitionEvent', Event, { propertyName: '', elapsedTime: 0, pseudoElement: '' });
  eventClass('SubmitEvent', Event, { submitter: null });
  eventClass('ToggleEvent', Event, { oldState: '', newState: '' });
  eventClass('SecurityPolicyViolationEvent', Event, { blockedURI: '', violatedDirective: '' });
  eventClass('ClipboardEvent', Event, { clipboardData: null });
  eventClass('MediaQueryListEvent', Event, { media: '', matches: false });

  // ---------------------------------------------------------- EventTarget
  var ETP = G.EventTarget.prototype;
  function EventTarget() {
    if (!new.target) throw new TypeError("Failed to construct 'EventTarget': Please use the 'new' operator.");
  }
  EventTarget.prototype = ETP;
  def(ETP, 'constructor', EventTarget);
  G.EventTarget = EventTarget;

  var PASSIVE_DEFAULT = { wheel: 1, mousewheel: 1, touchstart: 1, touchmove: 1 };
  function lsOf(t, make) {
    var m = t.__ls;
    if (!m && make) { m = Object.create(null); def(t, '__ls', m); }
    return m;
  }
  function isRootTarget(t) {
    return t === G || t === D || t === D.documentElement || t === D.body;
  }
  methods(ETP, {
    addEventListener: function (type, cb, opts) {
      var t = this == null ? G : this;
      if (cb == null) return;
      var capture = false, once = false, passive, signal = null;
      if (typeof opts === 'boolean') capture = opts;
      else if (opts && typeof opts === 'object') {
        capture = !!opts.capture; once = !!opts.once; passive = opts.passive; signal = opts.signal || null;
      }
      if (signal && signal.aborted) return;
      type = String(type);
      var m = lsOf(t, true);
      var list = m[type] || (m[type] = []);
      for (var i = 0; i < list.length; i++) if (list[i].cb === cb && list[i].capture === capture) return;
      var l = {
        cb: cb, capture: capture, once: once, removed: false,
        passive: passive === undefined ? !!(PASSIVE_DEFAULT[type] && isRootTarget(t)) : !!passive
      };
      list.push(l);
      if (signal) signal.addEventListener('abort', function () { t.removeEventListener(type, cb, { capture: capture }); });
    },
    removeEventListener: function (type, cb, opts) {
      var t = this == null ? G : this;
      var capture = typeof opts === 'boolean' ? opts : !!(opts && opts.capture);
      var m = lsOf(t, false);
      var list = m && m[String(type)];
      if (!list) return;
      for (var i = 0; i < list.length; i++) {
        if (list[i].cb === cb && list[i].capture === capture) {
          list[i].removed = true;
          list.splice(i, 1);
          return;
        }
      }
    },
    dispatchEvent: function (e) {
      var t = this == null ? G : this;
      var s = ev(e);
      if (s.dispatching) throw new DOMException("Failed to execute 'dispatchEvent' on 'EventTarget': The event is already being dispatched.", 'InvalidStateError');
      s.trusted = false;
      return dispatch(t, e);
    }
  });

  function parentFor(t, type) {
    if (t === G) return null;
    if (t && t._parentTarget) return t._parentTarget;
    if (!(t instanceof G.Node)) return null;
    var p = t.parentNode;
    if (p) return p;
    if (t === D) return type === 'load' ? null : G;
    return null;
  }

  function dispatch(target, e) {
    var s = ev(e);
    s.dispatching = true;
    s.target = target;
    var path = [target];
    for (var p = parentFor(target, s.type); p; p = parentFor(p, s.type)) path.push(p);
    s.path = path;
    for (var i = path.length - 1; i > 0 && !s.stop; i--) { s.phase = CAPTURING; invoke(path[i], e, s, 1); }
    if (!s.stop) { s.phase = AT_TARGET; invoke(target, e, s, 2); }
    if (s.bubbles) for (var j = 1; j < path.length && !s.stop; j++) { s.phase = BUBBLING; invoke(path[j], e, s, 3); }
    s.phase = NONE; s.current = null; s.dispatching = false; s.stop = s.stopImm = false;
    return !s.canceled;
  }

  // Manipulador `on<tipo>` (propriedade ou atributo HTML).
  function handlerOf(t, type) {
    var hs = t.__on;
    if (hs && type in hs) return hs[type];
    if (t.getAttribute && t.nodeType === 1) {
      var code = t.getAttribute('on' + type);
      if (code != null) {
        var f = null;
        try {
          f = type === 'error' && t === G ? new Function('event', 'source', 'lineno', 'colno', 'error', code) : new Function('event', code);
        } catch (err) { reportException(err); }
        if (!hs) { hs = Object.create(null); def(t, '__on', hs); }
        hs[type] = f;
        return f;
      }
    }
    return null;
  }

  function callListener(cb, t, e) {
    try {
      if (typeof cb === 'function') return cb.call(t, e);
      if (cb && typeof cb.handleEvent === 'function') return cb.handleEvent(e);
    } catch (err) {
      reportException(err);
    }
  }

  function invoke(t, e, s, phase) {
    s.current = t;
    var m = t.__ls;
    var list = m && m[s.type];
    if (phase !== 1) {
      var h = handlerOf(t, s.type);
      if (typeof h === 'function') {
        var r = callListener(h, t, e);
        if (r === false && s.type !== 'mouseover' && s.type !== 'error') e.preventDefault();
        else if (r === true && s.type === 'error' && t === G) e.preventDefault();
      }
    }
    if (!list || s.stopImm) return;
    var copy = list.slice();
    for (var pass = phase === 2 ? 0 : 1; pass < 2; pass++) {
      for (var i = 0; i < copy.length; i++) {
        var l = copy[i];
        if (l.removed) continue;
        if (phase === 2) { if (l.capture !== (pass === 0)) continue; }
        else if (phase === 1 && !l.capture) continue;
        else if (phase === 3 && l.capture) continue;
        if (l.once) t.removeEventListener(s.type, l.cb, { capture: l.capture });
        s.passive = l.passive;
        callListener(l.cb, t, e);
        s.passive = false;
        if (s.stopImm) return;
      }
      if (phase !== 2) break;
    }
  }

  // Propriedades `on*`.
  var HANDLERS = ('abort animationcancel animationend animationiteration animationstart auxclick beforeinput ' +
    'beforetoggle blur cancel canplay canplaythrough change click close contextmenu copy cut dblclick drag ' +
    'dragend dragenter dragleave dragover dragstart drop durationchange emptied ended error focus focusin ' +
    'focusout formdata input invalid keydown keypress keyup load loadeddata loadedmetadata loadstart ' +
    'mousedown mouseenter mouseleave mousemove mouseout mouseover mouseup paste pause play playing ' +
    'pointercancel pointerdown pointerenter pointerleave pointermove pointerout pointerover pointerup ' +
    'progress ratechange reset resize scroll scrollend securitypolicyviolation seeked seeking select ' +
    'selectionchange selectstart slotchange stalled submit suspend timeupdate toggle touchcancel touchend ' +
    'touchmove touchstart transitioncancel transitionend transitionrun transitionstart volumechange ' +
    'waiting wheel').split(' ');
  var WIN_HANDLERS = 'afterprint beforeprint beforeunload hashchange languagechange message messageerror offline online pagehide pageshow popstate rejectionhandled storage unhandledrejection unload'.split(' ');
  function defineHandler(o, type) {
    Object.defineProperty(o, 'on' + type, {
      configurable: true, enumerable: true,
      get: function () { var hs = this.__on; return hs && type in hs ? hs[type] : handlerOf(this, type); },
      set: function (f) {
        var hs = this.__on;
        if (!hs) { hs = Object.create(null); def(this, '__on', hs); }
        hs[type] = typeof f === 'function' ? f : null;
      }
    });
  }
  HANDLERS.forEach(function (t) {
    defineHandler(G.HTMLElement.prototype, t);
    defineHandler(G.SVGElement.prototype, t);
    defineHandler(G.Document.prototype, t);
    defineHandler(G, t);
  });
  WIN_HANDLERS.forEach(function (t) { defineHandler(G, t); });
  defineHandler(G.Document.prototype, 'readystatechange');
  defineHandler(G.Document.prototype, 'visibilitychange');
  defineHandler(G.Document.prototype, 'DOMContentLoaded');

  function reportException(err) {
    if (errorEvent(err)) N.error('Uncaught ' + errText(err));
  }
  // Dispara `error` na janela; `true` se ninguém cancelou.
  function errorEvent(err) {
    var e;
    trustedFlag = true;
    try {
      e = new G.ErrorEvent('error', {
        cancelable: true, message: err && err.message !== undefined ? String(err.message) : String(err),
        error: err, filename: '', lineno: 0, colno: 0
      });
    } finally { trustedFlag = false; }
    var go = true;
    var h = G.__on && G.__on.error;
    if (typeof h === 'function') {
      try { if (h.call(G, e.message, '', 0, 0, err) === true) go = false; } catch (x) { /* nada */ }
      var saved = G.__on.error;
      G.__on.error = null;
      if (!dispatch(G, e)) go = false;
      G.__on.error = saved;
    } else if (!dispatch(G, e)) go = false;
    return go;
  }
  G.reportError = function (e) { reportException(e); };

  // ------------------------------------------------------------- Window
  G.window = G;
  G.self = G;
  G.frames = G;
  G.parent = G;
  G.top = G;
  G.opener = null;
  G.frameElement = null;
  G.closed = false;
  G.name = '';
  G.length = 0;
  G.status = '';
  G.origin = '';
  G.isSecureContext = true;
  G.crossOriginIsolated = false;
  G.document = D;
  G.devicePixelRatio = 1;
  var vp = function (i) { return function () { return N.viewport()[i]; }; };
  getter(G, 'innerWidth', vp(0));
  getter(G, 'innerHeight', vp(1));
  getter(G, 'outerWidth', vp(0));
  getter(G, 'outerHeight', function () { return N.viewport()[1] + 85; });
  getter(G, 'scrollX', vp(2));
  getter(G, 'scrollY', vp(3));
  getter(G, 'pageXOffset', vp(2));
  getter(G, 'pageYOffset', vp(3));
  G.screenX = 0; G.screenY = 0; G.screenLeft = 0; G.screenTop = 0;
  G.screen = {
    width: 1920, height: 1080, availWidth: 1920, availHeight: 1032, availLeft: 0, availTop: 0,
    colorDepth: 24, pixelDepth: 24, isExtended: false,
    orientation: { type: 'landscape-primary', angle: 0, onchange: null, addEventListener: function () {}, removeEventListener: function () {} }
  };
  G.visualViewport = {
    get width() { return N.viewport()[0]; }, get height() { return N.viewport()[1]; },
    offsetLeft: 0, offsetTop: 0, get pageLeft() { return N.viewport()[2]; }, get pageTop() { return N.viewport()[3]; },
    scale: 1, onresize: null, onscroll: null,
    addEventListener: function () {}, removeEventListener: function () {}
  };
  methods(G, {
    alert: function (m) { N.log('[js] alert: ' + m); },
    confirm: function (m) { N.log('[js] confirm: ' + m); return false; },
    prompt: function (m) { N.log('[js] prompt: ' + m); return null; },
    print: function () {},
    stop: function () {},
    focus: function () {},
    blur: function () {},
    close: function () {},
    moveTo: function () {}, moveBy: function () {}, resizeTo: function () {}, resizeBy: function () {},
    open: function (url, target) {
      if (url && (target === '_self' || target === '_top')) {
        N.navigate(String(url), false);
        return G;
      }
      if (url) {
        N.openTab(String(url));
        return {
          closed: false,
          postMessage: function (data, targetOrigin) {
            var json = JSON.stringify(data === undefined ? null : data);
            N.postMessageChild(json, targetOrigin == null ? '*' : String(targetOrigin));
          }
        };
      }
      return null;
    },
    getComputedStyle: function (el) { return N.computedStyle(el); },
    getSelection: function () { return selection; },
    postMessage: function (data, targetOrigin) {
      var origin = location.origin || '';
      if (targetOrigin && targetOrigin !== '*' && targetOrigin !== origin) return;
      var cloned = clone(data, hasMap ? new Map() : null);
      setTimeout(function () {
        trustedFlag = true;
        var e;
        try { e = new G.MessageEvent('message', { data: cloned, origin: origin, source: G }); } finally { trustedFlag = false; }
        dispatch(G, e);
      }, 0);
    },
    matchMedia: function (q) { return new MediaQueryList(String(q)); },
    structuredClone: function (v) { return clone(v, hasMap ? new Map() : null); }
  });

  // --------------------------------------------------------- matchMedia
  var mqls = [];
  function MediaQueryList(q) {
    this.media = q;
    this._m = N.matchMedia(q);
    this.onchange = null;
    def(this, '_ls', []);
    mqls.push(this);
  }
  MediaQueryList.prototype = Object.create(ETP);
  getter(MediaQueryList.prototype, 'matches', function () { return N.matchMedia(this.media); });
  methods(MediaQueryList.prototype, {
    constructor: MediaQueryList,
    addListener: function (f) { this.addEventListener('change', f); },
    removeListener: function (f) { this.removeEventListener('change', f); }
  });
  G.MediaQueryList = MediaQueryList;

  function mediaChanged() {
    for (var i = 0; i < mqls.length; i++) {
      var m = mqls[i];
      var now = N.matchMedia(m.media);
      if (now !== m._m) {
        m._m = now;
        trustedFlag = true;
        var e;
        try { e = new G.MediaQueryListEvent('change', { media: m.media, matches: now }); } finally { trustedFlag = false; }
        if (typeof m.onchange === 'function') callListener(m.onchange, m, e);
        dispatch(m, e);
      }
    }
  }

  // ---------------------------------------------------- structuredClone
  function clone(v, seen) {
    if (v === null || typeof v !== 'object') {
      if (typeof v === 'function' || typeof v === 'symbol') throw new DOMException(String(v) + ' could not be cloned.', 'DataCloneError');
      return v;
    }
    if (seen && seen.has(v)) return seen.get(v);
    var out;
    if (Array.isArray(v)) {
      out = [];
      if (seen) seen.set(v, out);
      for (var i = 0; i < v.length; i++) out[i] = clone(v[i], seen);
      return out;
    }
    if (v instanceof Date) return new Date(v.getTime());
    if (G.RegExp && v instanceof RegExp) return new RegExp(v.source, v.flags);
    if (hasMap && v instanceof Map) {
      out = new Map(); seen.set(v, out);
      v.forEach(function (val, k) { out.set(clone(k, seen), clone(val, seen)); });
      return out;
    }
    if (typeof G.Set === 'function' && v instanceof Set) {
      out = new Set(); seen.set(v, out);
      v.forEach(function (val) { out.add(clone(val, seen)); });
      return out;
    }
    if (G.ArrayBuffer && ArrayBuffer.isView && ArrayBuffer.isView(v)) return v.slice();
    if (v instanceof Error) { out = new Error(v.message); out.name = v.name; return out; }
    if (v instanceof G.Node) throw new DOMException('Node could not be cloned.', 'DataCloneError');
    out = {};
    if (seen) seen.set(v, out);
    for (var k in v) if (Object.prototype.hasOwnProperty.call(v, k)) out[k] = clone(v[k], seen);
    return out;
  }

  // ------------------------------------------------------- URL / params
  var URL_PARTS = ['href', 'protocol', 'username', 'password', 'host', 'hostname', 'port', 'pathname', 'search', 'hash', 'origin'];
  function URLSearchParams(init) {
    if (!new.target) throw new TypeError("Failed to construct 'URLSearchParams': Please use the 'new' operator.");
    def(this, '_l', []);
    def(this, '_u', null);
    if (init == null) return;
    if (typeof init === 'object') {
      if (typeof init[G.Symbol.iterator] === 'function') {
        var it = init[G.Symbol.iterator](), r;
        while (!(r = it.next()).done) {
          var pair = Array.from(r.value);
          if (pair.length !== 2) throw new TypeError("Failed to construct 'URLSearchParams': Sequence initializer must only contain pair elements");
          this._l.push([String(pair[0]), String(pair[1])]);
        }
      } else {
        for (var k in init) if (Object.prototype.hasOwnProperty.call(init, k)) this._l.push([k, String(init[k])]);
      }
      return;
    }
    this._parse(String(init));
  }
  var USP = URLSearchParams.prototype;
  methods(USP, {
    _parse: function (s) {
      var a = N.formParse(s);
      this._l.length = 0;
      for (var i = 0; i < a.length; i += 2) this._l.push([a[i], a[i + 1]]);
    },
    _sync: function () {
      if (this._u) {
        var q = this.toString();
        this._u._setSearch(q ? '?' + q : '');
      }
    },
    append: function (k, v) { this._l.push([String(k), String(v)]); this._sync(); },
    delete: function (k, v) {
      k = String(k);
      this._l = this._l.filter(function (p) { return !(p[0] === k && (v === undefined || p[1] === String(v))); });
      def(this, '_l', this._l);
      this._sync();
    },
    get: function (k) { k = String(k); for (var i = 0; i < this._l.length; i++) if (this._l[i][0] === k) return this._l[i][1]; return null; },
    getAll: function (k) { k = String(k); return this._l.filter(function (p) { return p[0] === k; }).map(function (p) { return p[1]; }); },
    has: function (k, v) { k = String(k); return this._l.some(function (p) { return p[0] === k && (v === undefined || p[1] === String(v)); }); },
    set: function (k, v) {
      k = String(k); v = String(v);
      var found = false, out = [];
      for (var i = 0; i < this._l.length; i++) {
        var p = this._l[i];
        if (p[0] === k) { if (!found) { out.push([k, v]); found = true; } } else out.push(p);
      }
      if (!found) out.push([k, v]);
      def(this, '_l', out);
      this._sync();
    },
    sort: function () {
      var l = this._l.map(function (p, i) { return [p, i]; });
      l.sort(function (a, b) { return a[0][0] < b[0][0] ? -1 : a[0][0] > b[0][0] ? 1 : a[1] - b[1]; });
      def(this, '_l', l.map(function (x) { return x[0]; }));
      this._sync();
    },
    forEach: function (f, thisArg) { var l = this._l.slice(); for (var i = 0; i < l.length; i++) f.call(thisArg, l[i][1], l[i][0], this); },
    keys: function () { return this._l.map(function (p) { return p[0]; })[G.Symbol.iterator](); },
    values: function () { return this._l.map(function (p) { return p[1]; })[G.Symbol.iterator](); },
    entries: function () { return this._l.map(function (p) { return [p[0], p[1]]; })[G.Symbol.iterator](); },
    toString: function () { var a = []; this._l.forEach(function (p) { a.push(p[0], p[1]); }); return N.formSerialize(a); }
  });
  getter(USP, 'size', function () { return this._l.length; });
  def(USP, G.Symbol.iterator, USP.entries);
  G.URLSearchParams = URLSearchParams;

  function URL(url, base) {
    if (!new.target) throw new TypeError("Failed to construct 'URL': Please use the 'new' operator.");
    var p = N.urlParse(String(url), base === undefined ? undefined : String(base));
    if (!p) throw new TypeError("Failed to construct 'URL': Invalid URL");
    def(this, '_p', p);
    var sp = new URLSearchParams(p[8]);
    def(sp, '_u', this);
    def(this, '_sp', sp);
  }
  var UP = URL.prototype;
  URL_PARTS.forEach(function (name, i) {
    getter(UP, name, function () { return this._p[i]; }, name === 'origin' ? undefined : function (v) {
      var p = N.urlSet(this._p[0], name, String(v));
      if (p) {
        def(this, '_p', p);
        if (name === 'href' || name === 'search') this._sp._parse(p[8]);
      }
    });
  });
  getter(UP, 'searchParams', function () { return this._sp; });
  methods(UP, {
    _setSearch: function (q) { var p = N.urlSet(this._p[0], 'search', q); if (p) def(this, '_p', p); },
    toString: function () { return this._p[0]; },
    toJSON: function () { return this._p[0]; }
  });
  URL.canParse = function (u, b) { return !!N.urlParse(String(u), b === undefined ? undefined : String(b)); };
  URL.parse = function (u, b) { try { return new URL(u, b); } catch (e) { return null; } };
  var blobUrls = {};
  var blobSeq = 0;
  URL.createObjectURL = function (b) { var id = 'blob:' + location.origin + '/' + (++blobSeq); blobUrls[id] = b; return id; };
  URL.revokeObjectURL = function (u) { delete blobUrls[u]; };
  G.URL = URL;
  G.webkitURL = URL;

  // --------------------------------------------------- location/history
  function parts() { return N.urlParse(N.locHref()); }
  var location = Object.create(null);
  function Location() { illegal(); }
  Location.prototype = location;
  URL_PARTS.forEach(function (name, i) {
    getter(location, name, function () { return parts()[i]; }, name === 'origin' ? undefined : function (v) {
      if (name === 'href') { N.navigate(String(v), false); return; }
      var cur = parts();
      var p = N.urlSet(cur[0], name, String(v));
      if (!p) return;
      if (name === 'hash') { setHash(cur[0], p[0]); return; }
      N.navigate(p[0], false);
    });
  });
  function setHash(oldUrl, newUrl) {
    if (oldUrl === newUrl) return;
    N.setUrl(newUrl);
    hist.push(newUrl, null);
    setTimeout(function () {
      trustedFlag = true;
      var e;
      try { e = new G.HashChangeEvent('hashchange', { oldURL: oldUrl, newURL: newUrl }); } finally { trustedFlag = false; }
      dispatch(G, e);
    }, 0);
  }
  methods(location, {
    assign: function (u) { navTo(String(u), false); },
    replace: function (u) { navTo(String(u), true); },
    reload: function () { N.reload(); },
    toString: function () { return parts()[0]; },
    valueOf: function () { return location; }
  });
  function navTo(u, replace) {
    var cur = parts();
    var p = N.urlParse(u, cur[0]);
    if (p && p[9] && p[0].split('#')[0] === cur[0].split('#')[0]) { setHash(cur[0], p[0]); return; }
    N.navigate(u, replace);
  }
  location.ancestorOrigins = [];
  Object.defineProperty(G, 'location', {
    get: function () { return location; },
    set: function (v) { N.navigate(String(v), false); },
    configurable: false, enumerable: true
  });
  Object.defineProperty(D, 'location', {
    get: function () { return location; },
    set: function (v) { N.navigate(String(v), false); },
    configurable: true, enumerable: true
  });
  G.Location = Location;

  var hist = {
    entries: [{ url: N.locHref(), state: null }],
    index: 0,
    push: function (url, state) {
      this.entries.length = this.index + 1;
      this.entries.push({ url: url, state: state });
      this.index++;
    }
  };
  var history = {
    get length() { return hist.entries.length; },
    get state() { return hist.entries[hist.index].state; },
    scrollRestoration: 'auto',
    pushState: function (state, title, url) {
      var s = clone(state, hasMap ? new Map() : null);
      var u = url == null ? N.locHref() : N.setUrl(String(url));
      hist.push(u, s);
    },
    replaceState: function (state, title, url) {
      var s = clone(state, hasMap ? new Map() : null);
      var u = url == null ? N.locHref() : N.setUrl(String(url));
      hist.entries[hist.index] = { url: u, state: s };
    },
    go: function (n) {
      n = Number(n) || 0;
      if (n === 0) { N.reload(); return; }
      var to = hist.index + n;
      if (to < 0 || to >= hist.entries.length) { N.log('[js] history.go(' + n + ') sai da página'); return; }
      setTimeout(function () {
        var old = N.locHref();
        hist.index = to;
        var en = hist.entries[to];
        N.setUrl(en.url);
        trustedFlag = true;
        var e;
        try { e = new G.PopStateEvent('popstate', { state: en.state }); } finally { trustedFlag = false; }
        dispatch(G, e);
        if (old.split('#')[0] === en.url.split('#')[0] && old !== en.url) {
          trustedFlag = true;
          try { e = new G.HashChangeEvent('hashchange', { oldURL: old, newURL: en.url }); } finally { trustedFlag = false; }
          dispatch(G, e);
        }
      }, 0);
    },
    back: function () { this.go(-1); },
    forward: function () { this.go(1); }
  };
  def(G, '__rushHistoryGo', function (delta) {
    var to = hist.index + Number(delta);
    if (to < 0 || to >= hist.entries.length) return false;
    history.go(delta);
    return true;
  });
  G.history = history;
  function History() { illegal(); }
  History.prototype = Object.getPrototypeOf(history);
  G.History = History;

  // ---------------------------------------------------------- navigator
  // O mesmo de `rush_net::user_agent()`: Rush se apresenta como Rush.
  var UA = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Rush/0.1.0';
  var brands = [{ brand: 'Rush', version: '0' }, { brand: 'Not_A Brand', version: '24' }];
  // Estado interno das interfaces abaixo (fora do alcance dos scripts).
  var priv = new WeakMap();
  function privOf(o, what) {
    var v = o !== null && (typeof o === 'object' || typeof o === 'function') ? priv.get(o) : undefined;
    if (!v || v.kind !== what) throw new TypeError('Illegal invocation');
    return v;
  }
  function iface(name, proto) {
    var C = function () { illegal(); };
    Object.defineProperty(C, 'name', { value: name });
    C.prototype = proto || {};
    def(C.prototype, 'constructor', C);
    Object.defineProperty(C.prototype, Symbol.toStringTag, { value: name, configurable: true });
    G[name] = C;
    return C;
  }

  // Permissions API. Os recursos que pedem permissão ao usuário ficam em
  // 'prompt' (o Rush ainda não concede nenhum sozinho).
  var PermissionStatus = iface('PermissionStatus', Object.create(ETP));
  getter(PermissionStatus.prototype, 'state', function () { return privOf(this, 'perm').state; });
  getter(PermissionStatus.prototype, 'name', function () { return privOf(this, 'perm').name; });
  var PERMISSION_NAMES = ['accelerometer', 'background-fetch', 'background-sync', 'camera', 'clipboard-read',
    'clipboard-write', 'display-capture', 'geolocation', 'gyroscope', 'idle-detection', 'local-fonts',
    'magnetometer', 'microphone', 'midi', 'notifications', 'payment-handler', 'persistent-storage', 'push',
    'screen-wake-lock', 'storage-access', 'window-management'];
  var Permissions = iface('Permissions');
  methods(Permissions.prototype, {
    query: function (desc) {
      try { privOf(this, 'perms'); } catch (e) { return rejected(e); }
      var pre = "Failed to execute 'query' on 'Permissions': ";
      if (desc === null || typeof desc !== 'object') return rejected(new TypeError(pre + "parameter 1 is not of type 'object'."));
      if (desc.name === undefined) return rejected(new TypeError(pre + "Failed to read the 'name' property from 'PermissionDescriptor': Required member is undefined."));
      var name = String(desc.name);
      if (PERMISSION_NAMES.indexOf(name) < 0) return rejected(new TypeError(pre + "Failed to read the 'name' property from 'PermissionDescriptor': The provided value '" + name + "' is not a valid enum value of type PermissionName."));
      function status(state) {
        var st = Object.create(PermissionStatus.prototype);
        priv.set(st, { kind: 'perm', name: name, state: state });
        st.onchange = null;
        return st;
      }
      if (name === 'clipboard-write') return resolved(status('granted'));
      if (!ASKABLE[name]) return resolved(status('prompt'));
      return askPermission(name, false).then(function (state) {
        if (name === 'notifications') notifPermission = notifState(state);
        return status(state);
      });
    }
  });
  var permissionsObj = Object.create(Permissions.prototype);
  priv.set(permissionsObj, { kind: 'perms' });

  // Ponte com o navegador. Permissões (notificações, localização, câmera,
  // microfone, leitura da área de transferência) são decididas pela pessoa
  // num cartão do navegador; as respostas chegam por `permissionReply` e
  // `browserReply`. Só páginas internas (`about:`) ganham `rushInternal`,
  // e o navegador confere a origem de novo em cada chamada.
  var bridgePending = new Map();
  var bridgeNext = 1;
  function bridgeWait(resolve, reject) {
    var id = bridgeNext++;
    bridgePending.set(id, { resolve: resolve, reject: reject });
    return id;
  }
  function bridgeSettle(id, ok, value) {
    var p = bridgePending.get(id);
    if (!p) return;
    bridgePending.delete(id);
    if (ok) p.resolve(value); else p.reject(value);
  }
  var ASKABLE = { notifications: 1, geolocation: 1, camera: 1, microphone: 1, 'clipboard-read': 1 };
  function askPermission(name, prompt) {
    return new Promise(function (resolve, reject) {
      N.permissionRequest(bridgeWait(resolve, reject), name, !!prompt);
    });
  }
  if (/^about:/.test(N.locHref())) {
    def(G, 'rushInternal', Object.freeze({
      call: function (method, args) {
        return new Promise(function (resolve, reject) {
          var id = bridgeWait(function (json) { resolve(json ? JSON.parse(json) : null); }, function (msg) { reject(new Error(msg)); });
          N.internalCall(id, String(method), JSON.stringify(args === undefined ? {} : args));
        });
      }
    }));
  }

  // Notificações (Notifications API): com permissão, viram um aviso do
  // próprio navegador.
  var notifPermission = 'default';
  var notifAsked = false;
  function notifState(s) { return s === 'granted' ? 'granted' : s === 'denied' ? 'denied' : 'default'; }
  function Notification(title, options) {
    if (!new.target) throw new TypeError("Failed to construct 'Notification': Please use the 'new' operator, this DOM object constructor cannot be called as a function.");
    if (arguments.length < 1) throw new TypeError("Failed to construct 'Notification': 1 argument required, but only 0 present.");
    options = options || {};
    var self = this;
    var data = { kind: 'notif', title: String(title), body: options.body == null ? '' : String(options.body), tag: options.tag == null ? '' : String(options.tag), icon: options.icon == null ? '' : String(options.icon), data: options.data === undefined ? null : options.data };
    priv.set(this, data);
    this.onclick = null; this.onshow = null; this.onerror = null; this.onclose = null;
    setTimeout(function () {
      if (notifPermission === 'granted') {
        N.webNotify(data.title, data.body);
        fireSimple(self, 'show');
      } else {
        fireSimple(self, 'error');
      }
    }, 0);
  }
  Notification.prototype = Object.create(ETP);
  def(Notification.prototype, 'constructor', Notification);
  Object.defineProperty(Notification.prototype, Symbol.toStringTag, { value: 'Notification', configurable: true });
  ['title', 'body', 'tag', 'icon', 'data'].forEach(function (k) {
    getter(Notification.prototype, k, function () { return privOf(this, 'notif')[k]; });
  });
  methods(Notification.prototype, { close: function () { var self = this; privOf(this, 'notif'); setTimeout(function () { fireSimple(self, 'close'); }, 0); } });
  Object.defineProperty(Notification, 'permission', {
    get: function () {
      if (!notifAsked) {
        notifAsked = true;
        askPermission('notifications', false).then(function (s) { notifPermission = notifState(s); }, function () {});
      }
      return notifPermission;
    },
    enumerable: true, configurable: true
  });
  def(Notification, 'maxActions', 0);
  def(Notification, 'requestPermission', function (cb) {
    notifAsked = true;
    return askPermission('notifications', true).then(function (s) {
      notifPermission = notifState(s);
      if (typeof cb === 'function') { try { cb(notifPermission); } catch (e) { reportException(e); } }
      return notifPermission;
    });
  });
  G.Notification = Notification;

  // Geolocalização: o Rush ainda não tem fonte de posição. Com permissão,
  // a resposta honesta é POSITION_UNAVAILABLE; sem, PERMISSION_DENIED.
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
  function geoAsk(ok, fail) {
    if (typeof ok !== 'function') throw new TypeError("Failed to execute 'getCurrentPosition' on 'Geolocation': parameter 1 is not of type 'Function'.");
    askPermission('geolocation', true).then(function (s) {
      if (typeof fail !== 'function') return;
      if (s === 'granted') fail(geoError(2, 'Localização indisponível neste dispositivo.'));
      else fail(geoError(1, 'User denied Geolocation'));
    }, function () {});
  }
  methods(Geolocation.prototype, {
    getCurrentPosition: function (ok, fail) { privOf(this, 'geo'); geoAsk(ok, fail); },
    watchPosition: function (ok, fail) { privOf(this, 'geo'); geoAsk(ok, fail); return geoWatch++; },
    clearWatch: function () { privOf(this, 'geo'); }
  });
  var geolocationObj = Object.create(Geolocation.prototype);
  priv.set(geolocationObj, { kind: 'geo' });

  // Câmera e microfone: a permissão é pedida de verdade; sem dispositivo de
  // captura no Rush ainda, a concessão termina em NotFoundError.
  var MediaDevices = iface('MediaDevices', Object.create(ETP));
  methods(MediaDevices.prototype, {
    getUserMedia: function (c) {
      privOf(this, 'mdev');
      c = c || {};
      var kinds = [];
      if (c.video) kinds.push('camera');
      if (c.audio) kinds.push('microphone');
      if (!kinds.length) return rejected(new TypeError("Failed to execute 'getUserMedia' on 'MediaDevices': At least one of audio and video must be requested"));
      return Promise.all(kinds.map(function (k) { return askPermission(k, true); })).then(function (states) {
        if (states.some(function (s) { return s !== 'granted'; })) throw new DOMException('Permission denied', 'NotAllowedError');
        throw new DOMException('Requested device not found', 'NotFoundError');
      });
    },
    enumerateDevices: function () { privOf(this, 'mdev'); return resolved([]); },
    getSupportedConstraints: function () { return {}; }
  });
  var mediaDevicesObj = Object.create(MediaDevices.prototype);
  priv.set(mediaDevicesObj, { kind: 'mdev' });
  mediaDevicesObj.ondevicechange = null;

  // navigator.plugins / mimeTypes: sem visualizador de PDF embutido
  // (pdfViewerEnabled = false), as listas são vazias (HTML § 8.9.1.6).
  function listIface(name, kind) {
    var C = iface(name);
    var P = C.prototype;
    getter(P, 'length', function () { return privOf(this, kind).list.length; });
    methods(P, {
      item: function (i) { var l = privOf(this, kind).list; i = Number(i) >>> 0; return i < l.length ? l[i] : null; },
      namedItem: function (n) { var l = privOf(this, kind).list; n = String(n); for (var i = 0; i < l.length; i++) if (l[i].name === n || l[i].type === n) return l[i]; return null; }
    });
    def(P, Symbol.iterator, function () { return privOf(this, kind).list.slice()[Symbol.iterator](); });
    var o = Object.create(P);
    priv.set(o, { kind: kind, list: [] });
    return o;
  }
  var pluginArray = listIface('PluginArray', 'plugins');
  def(G.PluginArray.prototype, 'refresh', function () { privOf(this, 'plugins'); });
  var mimeTypeArray = listIface('MimeTypeArray', 'mimes');
  iface('Plugin');
  iface('MimeType');

  // Ativação do usuário (HTML § 6.4.3): teclas, cliques e toques de verdade.
  var lastActivation = -Infinity;
  var ACTIVATES = { keydown: 1, mousedown: 1, pointerdown: 1, pointerup: 1, touchend: 1 };
  var UserActivation = iface('UserActivation');
  getter(UserActivation.prototype, 'hasBeenActive', function () { privOf(this, 'ua'); return lastActivation > -Infinity; });
  getter(UserActivation.prototype, 'isActive', function () { privOf(this, 'ua'); return N.now() - lastActivation < 5000; });
  var userActivationObj = Object.create(UserActivation.prototype);
  priv.set(userActivationObj, { kind: 'ua' });

  var navInit = {
    userAgent: UA,
    appVersion: UA.slice(8),
    appName: 'Netscape',
    appCodeName: 'Mozilla',
    product: 'Gecko',
    productSub: '20030107',
    vendor: '',
    vendorSub: '',
    platform: 'Win32',
    language: 'pt-BR',
    languages: ['pt-BR', 'pt', 'en-US', 'en'],
    onLine: true,
    cookieEnabled: true,
    hardwareConcurrency: 4,
    deviceMemory: 8,
    maxTouchPoints: 0,
    doNotTrack: null,
    webdriver: false,
    pdfViewerEnabled: false,
    connection: { effectiveType: '4g', rtt: 50, downlink: 10, saveData: false, addEventListener: function () {}, removeEventListener: function () {} },
    userAgentData: {
      brands: brands, mobile: false, platform: 'Windows',
      getHighEntropyValues: function () { return resolved({ brands: brands, mobile: false, platform: 'Windows', platformVersion: '15.0.0', architecture: 'x86', bitness: '64', model: '', uaFullVersion: '0.1.0', fullVersionList: brands }); },
      toJSON: function () { return { brands: brands, mobile: false, platform: 'Windows' }; }
    },
    clipboard: {
      writeText: function () { return resolved(undefined); },
      // Ler a área de transferência pede permissão; concedida, o
      // navegador manda o texto.
      readText: function () {
        return new Promise(function (resolve, reject) {
          var id = bridgeWait(function (json) { resolve(json ? JSON.parse(json) : ''); }, function () { reject(new DOMException('Read permission denied.', 'NotAllowedError')); });
          N.permissionRequest(id, 'clipboard-read', true);
        });
      },
      write: function () { return resolved(undefined); },
      read: function () { return resolved([]); }
    },
    permissions: permissionsObj,
    geolocation: geolocationObj,
    mediaDevices: mediaDevicesObj,
    plugins: pluginArray,
    mimeTypes: mimeTypeArray,
    userActivation: userActivationObj,
    storage: { estimate: function () { return resolved({ quota: 1 << 30, usage: 0 }); }, persist: function () { return resolved(false); }, persisted: function () { return resolved(false); } },
    // POST `keepalive` com credenciais; tipos fora da lista segura vão em
    // modo cors (com pré-voo), como no Chrome.
    sendBeacon: function (url, data) {
      var t = data instanceof G.Blob ? data.type : '';
      var simple = !t || /^(text\/plain|application\/x-www-form-urlencoded|multipart\/form-data)\b/i.test(t);
      try {
        G.fetch(url, { method: 'POST', body: data == null ? null : data, keepalive: true, credentials: 'include', mode: simple ? 'no-cors' : 'cors' }).catch(function () {});
      } catch (e) { return false; }
      return true;
    },
    javaEnabled: function () { return false; },
    vibrate: function () { return false; },
    registerProtocolHandler: function () {},
    getGamepads: function () { return []; },
    mediaCapabilities: {
      // O que o motor decodifica (H.264/AAC em MP4). `smooth` só até 1080p30
      // ou 720p60: o YouTube escolhe a qualidade por aqui.
      decodingInfo: function (c) {
        c = c || {};
        var v = c.video, a = c.audio;
        var ok = !!(v || a) && (!v || N.mseSupported(String(v.contentType || ''))) && (!a || N.mseSupported(String(a.contentType || '')));
        var smooth = ok && (!v || ((v.height || 0) <= 1080 && (v.framerate || 30) <= 30) || ((v.height || 0) <= 720 && (v.framerate || 30) <= 60));
        return resolved({ supported: ok, smooth: smooth, powerEfficient: ok && smooth, keySystemAccess: null, configuration: c });
      },
      encodingInfo: function () { return resolved({ supported: false, smooth: false, powerEfficient: false }); }
    }
  };
  // Navigator: os atributos ficam no protótipo (o objeto não tem
  // propriedades próprias), como em todo navegador.
  var Navigator = iface('Navigator');
  var navObj = Object.create(Navigator.prototype);
  priv.set(navObj, { kind: 'nav' });
  Object.keys(navInit).forEach(function (k) {
    var v = navInit[k];
    if (typeof v === 'function') {
      Object.defineProperty(Navigator.prototype, k, { value: v, writable: true, enumerable: true, configurable: true });
    } else {
      Object.defineProperty(Navigator.prototype, k, {
        get: function () { privOf(this, 'nav'); return v; },
        enumerable: true, configurable: true
      });
    }
  });
  G.navigator = navObj;
  G.clientInformation = navObj;

  // BarProp (HTML § 7.2.1.4): janela normal, com as barras visíveis.
  var BarProp = iface('BarProp');
  getter(BarProp.prototype, 'visible', function () { privOf(this, 'bar'); return true; });
  ['locationbar', 'menubar', 'personalbar', 'scrollbars', 'statusbar', 'toolbar'].forEach(function (k) {
    var b = Object.create(BarProp.prototype);
    priv.set(b, { kind: 'bar' });
    G[k] = b;
  });

  // ------------------------------------------------------------ Storage
  function Storage(kind) { def(this, '_k', kind); }
  methods(Storage.prototype, {
    getItem: function (k) { return N.storageGet(this._k, String(k)); },
    setItem: function (k, v) { N.storageSet(this._k, String(k), String(v)); },
    removeItem: function (k) { N.storageRemove(this._k, String(k)); },
    clear: function () { N.storageClear(this._k); },
    key: function (i) { return N.storageKey(this._k, Number(i)); }
  });
  getter(Storage.prototype, 'length', function () { return N.storageLen(this._k); });
  function storageObject(kind) {
    var st = new Storage(kind);
    if (!hasProxy) return st;
    return new Proxy(st, {
      get: function (t, k) {
        if (typeof k !== 'string' || k in t) { var v = t[k]; return typeof v === 'function' ? v.bind(t) : v; }
        var r = t.getItem(k);
        return r === null ? undefined : r;
      },
      set: function (t, k, v) { if (typeof k === 'string' && !(k in Storage.prototype)) t.setItem(k, v); else t[k] = v; return true; },
      has: function (t, k) { return k in t || (typeof k === 'string' && t.getItem(k) !== null); },
      deleteProperty: function (t, k) { t.removeItem(k); return true; },
      ownKeys: function (t) { var o = []; for (var i = 0; i < t.length; i++) o.push(t.key(i)); return o; },
      getOwnPropertyDescriptor: function (t, k) {
        var v = typeof k === 'string' ? t.getItem(k) : null;
        return v === null ? undefined : { value: v, writable: true, enumerable: true, configurable: true };
      }
    });
  }
  G.Storage = Storage;
  G.localStorage = storageObject(0);
  G.sessionStorage = storageObject(1);

  // ----------------------------------------------------------- crypto
  G.crypto = {
    getRandomValues: function (a) {
      if (!a || typeof a.length !== 'number') throw new TypeError("Failed to execute 'getRandomValues' on 'Crypto': parameter 1 is not of type 'ArrayBufferView'.");
      var per = a.BYTES_PER_ELEMENT || 1;
      if (a.length * per > 65536) throw new DOMException("Failed to execute 'getRandomValues' on 'Crypto': The ArrayBufferView's byte length exceeds the number of bytes of entropy available via this API (65536).", 'QuotaExceededError');
      var b = N.randomBytes(a.length * per);
      for (var i = 0; i < a.length; i++) {
        var v = 0;
        for (var j = per - 1; j >= 0; j--) v = v * 256 + b[i * per + j];
        a[i] = v;
      }
      return a;
    },
    randomUUID: function () {
      var b = N.randomBytes(16);
      b[6] = (b[6] & 15) | 64;
      b[8] = (b[8] & 63) | 128;
      var h = b.map(function (x) { return (x + 256).toString(16).slice(1); }).join('');
      return h.slice(0, 8) + '-' + h.slice(8, 12) + '-' + h.slice(12, 16) + '-' + h.slice(16, 20) + '-' + h.slice(20);
    },
    subtle: (function () {
      function algName(a) {
        return typeof a === 'string' ? a : (a && a.name ? String(a.name) : '');
      }
      function bufBytes(v) {
        if (v instanceof ArrayBuffer) return new Uint8Array(v);
        if (v && v.buffer instanceof ArrayBuffer) return new Uint8Array(v.buffer, v.byteOffset || 0, v.byteLength);
        return new Uint8Array(v || 0);
      }
      function toBuf(arr) { return new Uint8Array(arr).buffer; }
      function CryptoKey(type, extractable, algorithm, usages, raw) {
        this.type = type;
        this.extractable = !!extractable;
        this.algorithm = algorithm;
        this.usages = Array.isArray(usages) ? usages.slice() : [];
        this._raw = raw;
      }
      G.CryptoKey = CryptoKey;
      function notSup(msg) { return rejected(new DOMException(msg || 'algoritmo não suportado', 'NotSupportedError')); }
      function opErr(msg) { return rejected(new DOMException(msg || 'operação inválida', 'OperationError')); }
      return {
        digest: function (alg, data) {
          var b = N.subtleDigest(algName(alg), bufBytes(data));
          return b === null ? notSup('digest não suportado') : Promise.resolve(toBuf(b));
        },
        importKey: function (format, keyData, alg, extractable, usages) {
          if (format !== 'raw') return notSup('formato não suportado: ' + format);
          var name = algName(alg).toUpperCase();
          var raw = bufBytes(keyData).slice();
          if (name === 'HMAC') {
            var hash = algName(alg && alg.hash);
            if (!hash) return notSup('HMAC exige hash');
            return Promise.resolve(new CryptoKey('secret', extractable, { name: 'HMAC', hash: { name: hash.toUpperCase() } }, usages, raw));
          }
          if (name === 'PBKDF2' || name === 'HKDF') {
            return Promise.resolve(new CryptoKey('secret', extractable, { name: name }, usages, raw));
          }
          return notSup('algoritmo não suportado: ' + name);
        },
        exportKey: function (format, key) {
          if (format !== 'raw') return notSup('formato não suportado');
          if (!key || !key.extractable) return rejected(new DOMException('chave não exportável', 'InvalidAccessError'));
          return Promise.resolve(key._raw.slice().buffer);
        },
        generateKey: function (alg, extractable, usages) {
          var name = algName(alg).toUpperCase();
          if (name === 'HMAC') {
            var hash = algName(alg && alg.hash).toUpperCase();
            var len = hash === 'SHA-1' ? 64 : (hash === 'SHA-384' || hash === 'SHA-512' ? 128 : (hash === 'SHA-256' ? 64 : 0));
            if (!len) return notSup('hash não suportado');
            var raw = new Uint8Array(N.randomBytes(len));
            return Promise.resolve(new CryptoKey('secret', extractable, { name: 'HMAC', hash: { name: hash } }, usages, raw));
          }
          return notSup('generateKey: ' + name);
        },
        sign: function (alg, key, data) {
          if (algName(alg).toUpperCase() !== 'HMAC' || !key || !key.algorithm || key.algorithm.name !== 'HMAC') return notSup();
          var b = N.subtleHmac(algName(key.algorithm.hash), key._raw, bufBytes(data));
          return b === null ? notSup() : Promise.resolve(toBuf(b));
        },
        verify: function (alg, key, sig, data) {
          if (algName(alg).toUpperCase() !== 'HMAC' || !key || !key.algorithm || key.algorithm.name !== 'HMAC') return notSup();
          var ok = N.subtleVerifyHmac(algName(key.algorithm.hash), key._raw, bufBytes(sig), bufBytes(data));
          return ok === null ? notSup() : Promise.resolve(Boolean(ok));
        },
        deriveBits: function (alg, baseKey, length) {
          var name = algName(alg).toUpperCase();
          if (typeof length !== 'number' || length < 0 || (length % 8) !== 0) return opErr('length inválido');
          var bytes = length / 8;
          if (!baseKey || !baseKey._raw) return opErr('chave inválida');
          if (name === 'PBKDF2') {
            var it = Number(alg.iterations || 0);
            if (!(it >= 1)) return opErr('iterations inválido');
            var out = N.subtlePbkdf2(algName(alg.hash), baseKey._raw, bufBytes(alg.salt), it, bytes);
            return out === null ? notSup() : Promise.resolve(toBuf(out));
          }
          if (name === 'HKDF') {
            var out = N.subtleHkdf(algName(alg.hash), baseKey._raw, bufBytes(alg.salt), bufBytes(alg.info), bytes);
            return out === null ? opErr('HKDF inválido') : Promise.resolve(toBuf(out));
          }
          return notSup();
        },
        deriveKey: function (alg, baseKey, derivedKeyType, extractable, usages) {
          var dl = derivedKeyType && derivedKeyType.length;
          var dname = algName(derivedKeyType).toUpperCase();
          if (!dl && dname === 'HMAC') {
            var hn = algName(derivedKeyType && derivedKeyType.hash).toUpperCase();
            dl = hn === 'SHA-1' ? 160 : (hn === 'SHA-384' ? 384 : (hn === 'SHA-512' ? 512 : 256));
          }
          var self = this;
          return this.deriveBits(alg, baseKey, dl || 256).then(function (bits) {
            return self.importKey('raw', bits, derivedKeyType, extractable, usages);
          });
        }
      };
    })()
  };

  // ------------------------------------------------------ performance
  // Navigation Timing (nível 2 e o legado `performance.timing`). Os marcos
  // do documento são medidos aqui; a fase de rede da navegação ainda não
  // chega à página, então fica igual a fetchStart (o que a spec usa quando
  // não há essa informação).
  var navMarks = { domInteractive: 0, domContentLoadedEventStart: 0, domContentLoadedEventEnd: 0, domComplete: 0, loadEventStart: 0, loadEventEnd: 0 };
  var NAV_ZERO = ['unloadEventStart', 'unloadEventEnd', 'redirectStart', 'redirectEnd', 'workerStart', 'activationStart'];
  var NAV_FETCH = ['fetchStart', 'domainLookupStart', 'domainLookupEnd', 'connectStart', 'connectEnd', 'secureConnectionStart', 'requestStart', 'responseStart', 'responseEnd'];
  var PerformanceEntry = iface('PerformanceEntry');
  var PerformanceResourceTiming = iface('PerformanceResourceTiming', Object.create(PerformanceEntry.prototype));
  var PerformanceNavigationTiming = iface('PerformanceNavigationTiming', Object.create(PerformanceResourceTiming.prototype));
  function navField(k) {
    if (k in navMarks) return navMarks[k];
    return 0;
  }
  var NAV_FIELDS = NAV_ZERO.concat(NAV_FETCH, ['domInteractive', 'domContentLoadedEventStart', 'domContentLoadedEventEnd', 'domComplete', 'loadEventStart', 'loadEventEnd']);
  NAV_FIELDS.forEach(function (k) {
    getter(PerformanceNavigationTiming.prototype, k, function () { privOf(this, 'navt'); return navField(k); });
  });
  var NAV_EXTRA = {
    name: function () { return N.locHref(); }, entryType: function () { return 'navigation'; },
    startTime: function () { return 0; }, duration: function () { return navMarks.loadEventEnd; },
    initiatorType: function () { return 'navigation'; }, nextHopProtocol: function () { return ''; },
    renderBlockingStatus: function () { return 'non-blocking'; }, deliveryType: function () { return ''; },
    transferSize: function () { return 0; }, encodedBodySize: function () { return 0; }, decodedBodySize: function () { return 0; },
    serverTiming: function () { return []; }, type: function () { return 'navigate'; }, redirectCount: function () { return 0; },
    responseStatus: function () { return 200; }
  };
  Object.keys(NAV_EXTRA).forEach(function (k) {
    getter(PerformanceNavigationTiming.prototype, k, function () { privOf(this, 'navt'); return NAV_EXTRA[k](); });
  });
  def(PerformanceNavigationTiming.prototype, 'toJSON', function () {
    privOf(this, 'navt');
    var o = {}, self = this;
    Object.keys(NAV_EXTRA).concat(NAV_FIELDS).forEach(function (k) { o[k] = self[k]; });
    return o;
  });
  var navEntry = Object.create(PerformanceNavigationTiming.prototype);
  priv.set(navEntry, { kind: 'navt' });
  var PerformanceTiming = iface('PerformanceTiming');
  ['navigationStart'].concat(NAV_ZERO.slice(0, 4), NAV_FETCH, ['domLoading', 'domInteractive', 'domContentLoadedEventStart', 'domContentLoadedEventEnd', 'domComplete', 'loadEventStart', 'loadEventEnd']).forEach(function (k) {
    getter(PerformanceTiming.prototype, k, function () {
      privOf(this, 'timing');
      if (k === 'navigationStart' || k === 'domLoading') return Math.round(N.timeOrigin);
      if (NAV_ZERO.indexOf(k) >= 0) return 0;
      var rel = navField(k);
      if (NAV_FETCH.indexOf(k) >= 0) return Math.round(N.timeOrigin + rel);
      return rel ? Math.round(N.timeOrigin + rel) : 0;
    });
  });
  def(PerformanceTiming.prototype, 'toJSON', function () {
    privOf(this, 'timing');
    var o = {}, self = this;
    for (var k in PerformanceTiming.prototype) if (typeof self[k] === 'number') o[k] = self[k];
    return o;
  });
  var timingObj = Object.create(PerformanceTiming.prototype);
  priv.set(timingObj, { kind: 'timing' });
  var PerformanceNavigation = iface('PerformanceNavigation');
  [['TYPE_NAVIGATE', 0], ['TYPE_RELOAD', 1], ['TYPE_BACK_FORWARD', 2], ['TYPE_RESERVED', 255]].forEach(function (c) {
    Object.defineProperty(PerformanceNavigation, c[0], { value: c[1], enumerable: true });
    Object.defineProperty(PerformanceNavigation.prototype, c[0], { value: c[1], enumerable: true });
  });
  getter(PerformanceNavigation.prototype, 'type', function () { privOf(this, 'pnav'); return 0; });
  getter(PerformanceNavigation.prototype, 'redirectCount', function () { privOf(this, 'pnav'); return 0; });
  var perfNavObj = Object.create(PerformanceNavigation.prototype);
  priv.set(perfNavObj, { kind: 'pnav' });

  var marks = [];
  G.performance = {
    timeOrigin: N.timeOrigin,
    now: function () { return N.now(); },
    mark: function (name, o) {
      var e = { name: String(name), entryType: 'mark', startTime: o && o.startTime !== undefined ? o.startTime : N.now(), duration: 0, detail: o && o.detail !== undefined ? o.detail : null };
      marks.push(e);
      if (marks.length > 500) marks.shift();
      return e;
    },
    measure: function (name, a, b) {
      var find = function (n) { for (var i = marks.length - 1; i >= 0; i--) if (marks[i].name === n) return marks[i].startTime; return 0; };
      var start = typeof a === 'string' ? find(a) : (a && a.start) || 0;
      var end = typeof b === 'string' ? find(b) : N.now();
      var e = { name: String(name), entryType: 'measure', startTime: start, duration: end - start, detail: null };
      marks.push(e);
      if (marks.length > 500) marks.shift();
      return e;
    },
    getEntries: function () { return [navEntry].concat(marks); },
    getEntriesByType: function (t) {
      if (t === 'navigation') return [navEntry];
      return marks.filter(function (m) { return m.entryType === t; });
    },
    getEntriesByName: function (n, t) {
      var out = (!t || t === 'navigation') && String(n) === N.locHref() ? [navEntry] : [];
      return out.concat(marks.filter(function (m) { return m.name === n && (!t || m.entryType === t); }));
    },
    clearMarks: function (n) { marks = marks.filter(function (m) { return m.entryType !== 'mark' || (n !== undefined && m.name !== n); }); },
    clearMeasures: function (n) { marks = marks.filter(function (m) { return m.entryType !== 'measure' || (n !== undefined && m.name !== n); }); },
    clearResourceTimings: function () {},
    setResourceTimingBufferSize: function () {},
    addEventListener: function () {},
    removeEventListener: function () {},
    timing: timingObj,
    navigation: perfNavObj,
    toJSON: function () { return { timeOrigin: N.timeOrigin }; }
  };
  function PerformanceObserver(cb) { this._cb = cb; }
  PerformanceObserver.prototype.observe = function () {};
  PerformanceObserver.prototype.disconnect = function () {};
  PerformanceObserver.prototype.takeRecords = function () { return []; };
  PerformanceObserver.supportedEntryTypes = ['mark', 'measure', 'navigation'];
  G.PerformanceObserver = PerformanceObserver;

  // ------------------------------------------------ TextEncoder/Decoder
  function TextEncoder() {}
  methods(TextEncoder.prototype, {
    encode: function (s) { return bytes(N.textEncode(s === undefined ? '' : String(s))); },
    encodeInto: function (s, dest) {
      var b = N.textEncode(String(s));
      var n = Math.min(b.length, dest.length);
      while (n > 0 && n < b.length && (b[n] & 0xc0) === 0x80) n--;
      for (var i = 0; i < n; i++) dest[i] = b[i];
      return { read: String(s).length, written: n };
    }
  });
  getter(TextEncoder.prototype, 'encoding', function () { return 'utf-8'; });
  G.TextEncoder = TextEncoder;
  function TextDecoder(label, opts) {
    var l = label === undefined ? 'utf-8' : String(label).trim().toLowerCase();
    if (l === 'utf8' || l === 'unicode-1-1-utf-8') l = 'utf-8';
    def(this, '_label', l);
    def(this, '_fatal', !!(opts && opts.fatal));
    def(this, '_ignoreBOM', !!(opts && opts.ignoreBOM));
    def(this, '_rest', []);
  }
  methods(TextDecoder.prototype, {
    decode: function (buf, opts) {
      var arr = [];
      if (buf != null) {
        var src = buf;
        if (src.byteLength !== undefined && src.length === undefined && hasU8) src = new G.Uint8Array(src);
        for (var i = 0; i < src.length; i++) arr.push(src[i]);
      }
      if (this._rest.length) { arr = this._rest.concat(arr); def(this, '_rest', []); }
      if (opts && opts.stream && this._label === 'utf-8') {
        var cut = N.utf8Tail(arr);
        if (cut) { def(this, '_rest', arr.slice(arr.length - cut)); arr = arr.slice(0, arr.length - cut); }
      }
      return N.textDecode(arr, this._label);
    }
  });
  getter(TextDecoder.prototype, 'encoding', function () { return this._label; });
  getter(TextDecoder.prototype, 'fatal', function () { return this._fatal; });
  getter(TextDecoder.prototype, 'ignoreBOM', function () { return this._ignoreBOM; });
  G.TextDecoder = TextDecoder;

  // ------------------------------------------------- AbortController
  function AbortSignal() { illegal(); }
  AbortSignal.prototype = Object.create(ETP);
  def(AbortSignal.prototype, 'constructor', AbortSignal);
  function newSignal() {
    var s = Object.create(AbortSignal.prototype);
    def(s, '_aborted', false);
    def(s, '_reason', undefined);
    s.onabort = null;
    return s;
  }
  function abortSignal(s, reason) {
    if (s._aborted) return;
    def(s, '_aborted', true);
    def(s, '_reason', reason === undefined ? new DOMException('signal is aborted without reason', 'AbortError') : reason);
    var e = new Event('abort');
    if (typeof s.onabort === 'function') callListener(s.onabort, s, e);
    dispatch(s, e);
  }
  getter(AbortSignal.prototype, 'aborted', function () { return this._aborted; });
  getter(AbortSignal.prototype, 'reason', function () { return this._reason; });
  def(AbortSignal.prototype, 'throwIfAborted', function () { if (this._aborted) throw this._reason; });
  AbortSignal.abort = function (r) { var s = newSignal(); abortSignal(s, r); return s; };
  AbortSignal.timeout = function (ms) {
    var s = newSignal();
    setTimeout(function () { abortSignal(s, new DOMException('signal timed out', 'TimeoutError')); }, ms);
    return s;
  };
  AbortSignal.any = function (list) {
    var s = newSignal();
    Array.from(list).forEach(function (o) {
      if (o.aborted) abortSignal(s, o.reason);
      else o.addEventListener('abort', function () { abortSignal(s, o.reason); });
    });
    return s;
  };
  function AbortController() { def(this, '_s', newSignal()); }
  getter(AbortController.prototype, 'signal', function () { return this._s; });
  def(AbortController.prototype, 'abort', function (r) { abortSignal(this._s, r); });
  G.AbortSignal = AbortSignal;
  G.AbortController = AbortController;

  // ----------------------------------------------------- MessageChannel
  function MessagePort() {
    def(this, '_other', null);
    def(this, '_closed', false);
    this.onmessage = null;
    this.onmessageerror = null;
  }
  MessagePort.prototype = Object.create(ETP);
  methods(MessagePort.prototype, {
    constructor: MessagePort,
    postMessage: function (data) {
      var to = this._other;
      if (!to || this._closed) return;
      N.postTask(function () {
        if (to._closed) return;
        trustedFlag = true;
        var e;
        try { e = new G.MessageEvent('message', { data: data }); } finally { trustedFlag = false; }
        if (typeof to.onmessage === 'function') callListener(to.onmessage, to, e);
        dispatch(to, e);
      });
    },
    start: function () {},
    close: function () { def(this, '_closed', true); }
  });
  function MessageChannel() {
    var a = new MessagePort(), b = new MessagePort();
    def(a, '_other', b);
    def(b, '_other', a);
    this.port1 = a;
    this.port2 = b;
  }
  G.MessagePort = MessagePort;
  G.MessageChannel = MessageChannel;
  function BroadcastChannel(name) { this.name = String(name); this.onmessage = null; }
  BroadcastChannel.prototype = Object.create(ETP);
  methods(BroadcastChannel.prototype, { postMessage: function () {}, close: function () {} });
  G.BroadcastChannel = BroadcastChannel;

  // @rede:fluxos@ (streams.js: Blob/File/FileReader e Streams; ver lib.rs)

  // ----------------------------------------------------------- Headers
  function Headers(init) {
    def(this, '_h', []);
    if (init == null) return;
    var self = this;
    if (init instanceof Headers) init._h.forEach(function (p) { self.append(p[0], p[1]); });
    else if (Array.isArray(init)) init.forEach(function (p) { self.append(p[0], p[1]); });
    else if (typeof init === 'object') Object.keys(init).forEach(function (k) { self.append(k, init[k]); });
  }
  methods(Headers.prototype, {
    append: function (k, v) { this._h.push([String(k).toLowerCase(), String(v).trim()]); },
    set: function (k, v) { k = String(k).toLowerCase(); this.delete(k); this._h.push([k, String(v).trim()]); },
    get: function (k) {
      k = String(k).toLowerCase();
      var v = this._h.filter(function (p) { return p[0] === k; }).map(function (p) { return p[1]; });
      return v.length ? v.join(', ') : null;
    },
    getSetCookie: function () { return []; },
    has: function (k) { k = String(k).toLowerCase(); return this._h.some(function (p) { return p[0] === k; }); },
    delete: function (k) { k = String(k).toLowerCase(); def(this, '_h', this._h.filter(function (p) { return p[0] !== k; })); },
    forEach: function (f, t) { var self = this; this._sorted().forEach(function (p) { f.call(t, p[1], p[0], self); }); },
    _sorted: function () {
      var names = [];
      this._h.forEach(function (p) { if (names.indexOf(p[0]) < 0) names.push(p[0]); });
      names.sort();
      var self = this;
      return names.map(function (n) { return [n, self.get(n)]; });
    },
    keys: function () { return this._sorted().map(function (p) { return p[0]; })[G.Symbol.iterator](); },
    values: function () { return this._sorted().map(function (p) { return p[1]; })[G.Symbol.iterator](); },
    entries: function () { return this._sorted()[G.Symbol.iterator](); }
  });
  def(Headers.prototype, G.Symbol.iterator, Headers.prototype.entries);
  G.Headers = Headers;

  function FormData(form) {
    def(this, '_l', []);
    if (form && form.elements) {
      var self = this;
      formFields(form).forEach(function (p) { self._l.push(p); });
    }
  }
  methods(FormData.prototype, {
    append: function (k, v) { this._l.push([String(k), v instanceof Blob ? v : String(v)]); },
    set: function (k, v) { this.delete(k); this.append(k, v); },
    get: function (k) { for (var i = 0; i < this._l.length; i++) if (this._l[i][0] === String(k)) return this._l[i][1]; return null; },
    getAll: function (k) { return this._l.filter(function (p) { return p[0] === String(k); }).map(function (p) { return p[1]; }); },
    has: function (k) { return this._l.some(function (p) { return p[0] === String(k); }); },
    delete: function (k) { def(this, '_l', this._l.filter(function (p) { return p[0] !== String(k); })); },
    forEach: function (f, t) { var self = this; this._l.forEach(function (p) { f.call(t, p[1], p[0], self); }); },
    entries: function () { return this._l.slice()[G.Symbol.iterator](); },
    keys: function () { return this._l.map(function (p) { return p[0]; })[G.Symbol.iterator](); },
    values: function () { return this._l.map(function (p) { return p[1]; })[G.Symbol.iterator](); }
  });
  def(FormData.prototype, G.Symbol.iterator, FormData.prototype.entries);
  G.FormData = FormData;

  function formFields(form) {
    var out = [];
    Array.from(form.elements).forEach(function (el) {
      var name = el.name;
      if (!name || el.disabled) return;
      var t = (el.type || '').toLowerCase();
      if ((t === 'checkbox' || t === 'radio') && !el.checked) return;
      if (t === 'submit' || t === 'button' || t === 'reset' || t === 'image') return;
      if (t === 'file') {
        var fs = el.files;
        if (fs) { for (var i = 0; i < fs.length; i++) out.push([name, fs[i]]); }
        return;
      }
      out.push([name, el.value]);
    });
    return out;
  }

  // ------------------------------------------------------ fetch & cia
  // Corpo de Request/Response. Três fontes possíveis: `_net` (NetBody: o
  // corpo chegando da rede, em pedaços guardados no lado Rust), `_stream`
  // (um ReadableStream; também o de `body` depois de acessado) ou `_bt`
  // (texto/bytes já em mãos).
  function bodyMixin(P) {
    methods(P, {
      _take: function (what) {
        if (this.bodyUsed) return rejected(new TypeError("Failed to execute '" + what + "' on '" + (this instanceof Request ? 'Request' : 'Response') + "': body stream already read"));
        if (this._stream && this._stream._reader) return rejected(new TypeError("Failed to execute '" + what + "': body stream is locked"));
        def(this, '_used', true);
        return null;
      },
      _allText: function () {
        if (this._nobody) return resolved('');
        if (this._stream) return readAll(this._stream).then(function (b) { return N.textDecode(b); });
        if (this._net) return this._net.take(N.chunksText);
        return resolved(this._text());
      },
      _allBytes: function () {
        if (this._nobody) return resolved(bytes([]));
        if (this._stream) return readAll(this._stream);
        if (this._net) return this._net.take(function (ids) { return bytes(N.chunksBytes(ids)); });
        return resolved(bytes(this._bytes()));
      },
      text: function () {
        return this._take('text') || this._allText();
      },
      json: function () {
        return this._take('json') || this._allText().then(function (t) { return JSON.parse(t); });
      },
      arrayBuffer: function () {
        return this._take('arrayBuffer') || this._allBytes().then(bufferOf);
      },
      bytes: function () {
        return this._take('bytes') || this._allBytes();
      },
      blob: function () {
        var t = this.headers.get('content-type') || '';
        return this._take('blob') || this._allBytes().then(function (u) { return new Blob([u], { type: t }); });
      },
      formData: function () { return rejected(new TypeError('formData() não suportado')); }
    });
    getter(P, 'bodyUsed', function () { return !!this._used || !!(this._stream && this._stream._disturbed); });
    getter(P, 'body', function () {
      if (this._nobody) return null;
      if (!this._stream) {
        if (this._net) def(this, '_stream', this._net.stream());
        else {
          var self = this;
          var used = !!this._used;
          def(this, '_stream', new ReadableStream({
            start: function (c) {
              if (!used) c.enqueue(bytes(self._bytes()));
              c.close();
            }
          }));
        }
      }
      return this._stream;
    });
  }
  // FormData → multipart/form-data (RFC 7578), como o navegador envia.
  function multipart(fd) {
    var bd = '----RushFormBoundary' + Math.random().toString(36).slice(2) + Math.random().toString(36).slice(2);
    function esc(s) { return String(s).replace(/\r/g, '%0D').replace(/\n/g, '%0A').replace(/"/g, '%22'); }
    var out = [];
    fd._l.forEach(function (p) {
      var head = '--' + bd + '\r\nContent-Disposition: form-data; name="' + esc(p[0]) + '"';
      if (p[1] instanceof Blob) {
        head += '; filename="' + esc(p[1] instanceof File ? p[1].name : 'blob') + '"\r\nContent-Type: ' + (p[1].type || 'application/octet-stream');
        out = out.concat(N.textEncode(head + '\r\n\r\n'), p[1]._b, N.textEncode('\r\n'));
      } else {
        out = out.concat(N.textEncode(head + '\r\n\r\n' + String(p[1]).replace(/\r?\n|\r/g, '\r\n') + '\r\n'));
      }
    });
    out = out.concat(N.textEncode('--' + bd + '--\r\n'));
    return { text: null, bytes: out, type: 'multipart/form-data; boundary=' + bd };
  }
  function bodyFrom(b) {
    if (b == null) return { text: '', bytes: null, type: null };
    if (typeof b === 'string') return { text: b, bytes: null, type: 'text/plain;charset=UTF-8' };
    if (b instanceof URLSearchParams) return { text: b.toString(), bytes: null, type: 'application/x-www-form-urlencoded;charset=UTF-8' };
    if (b instanceof Blob) return { text: null, bytes: b._b, type: b.type || null };
    if (b instanceof FormData) return multipart(b);
    if (b instanceof ReadableStream) return { text: null, bytes: null, type: null, stream: b };
    if (b.byteLength !== undefined || b.length !== undefined) return { text: null, bytes: toBytes([b]), type: null };
    return { text: String(b), bytes: null, type: 'text/plain;charset=UTF-8' };
  }

  function Request(input, init) {
    init = init || {};
    var base = input instanceof Request && input._i ? input : null;
    // Os campos internos (`_i`) são os "slots" da especificação: o `fetch`
    // e a cópia a partir de outro Request leem daqui, nunca das
    // propriedades públicas — que a página pode sobrescrever com
    // `Object.defineProperty` (o YouTube faz isso para testar se o `fetch`
    // é nativo).
    var bi = base ? base._i : null;
    var url = bi ? bi.url : String(input);
    var p = N.urlParse(url, N.locHref());
    if (!p) throw new TypeError("Failed to construct 'Request': Invalid URL");
    this.url = p[0];
    this.method = String(init.method || (bi && bi.method) || 'GET').toUpperCase();
    this.headers = new Headers(init.headers || (bi && bi.headers));
    this.signal = init.signal || (bi && bi.signal) || newSignal();
    this.credentials = init.credentials || (bi && bi.credentials) || 'same-origin';
    this.mode = init.mode || (bi && bi.mode) || 'cors';
    if (this.mode === 'navigate') throw new TypeError("Failed to construct 'Request': Cannot construct a Request with a RequestInit whose mode member is set as 'navigate'.");
    this.cache = init.cache || (bi && bi.cache) || 'default';
    this.redirect = init.redirect || (bi && bi.redirect) || 'follow';
    this.referrer = 'about:client';
    this.referrerPolicy = init.referrerPolicy || '';
    this.integrity = init.integrity || '';
    this.keepalive = !!init.keepalive;
    if (init.body != null && (this.method === 'GET' || this.method === 'HEAD')) throw new TypeError("Failed to construct 'Request': Request with GET/HEAD method cannot have body.");
    var raw = init.body !== undefined ? init.body : base && base._body;
    // De outro Request, o corpo já serializado (a fronteira do multipart
    // tem de bater com o content-type copiado).
    var b = init.body === undefined && base ? base._bt : bodyFrom(raw);
    if (b.stream && (b.stream._reader || b.stream._disturbed)) throw new TypeError("Failed to construct 'Request': Cannot construct a Request with a Request object that has already been used.");
    def(this, '_body', raw);
    def(this, '_bt', b);
    def(this, '_nobody', raw == null);
    if (b.stream) def(this, '_stream', b.stream);
    if (b.type && !this.headers.has('content-type')) this.headers.set('content-type', b.type);
    def(this, '_i', {
      url: this.url, method: this.method, headers: this.headers, signal: this.signal,
      credentials: this.credentials, mode: this.mode, cache: this.cache, redirect: this.redirect
    });
  }
  bodyMixin(Request.prototype);
  methods(Request.prototype, {
    _text: function () { return this._bt.text !== null ? this._bt.text : N.textDecode(this._bt.bytes); },
    _bytes: function () { return this._bt.bytes || N.textEncode(this._bt.text); },
    clone: function () {
      if (this.bodyUsed) throw new TypeError("Failed to execute 'clone' on 'Request': Request body is already used");
      if (!this._stream) return new Request(this);
      var t = this._stream.tee();
      def(this, '_stream', t[0]);
      def(this._bt, 'stream', t[0]);
      var r = new Request(this, { body: t[1] });
      return r;
    }
  });
  G.Request = Request;
  [[Request, 'Request'], [Headers, 'Headers']].forEach(function (c) {
    Object.defineProperty(c[0].prototype, Symbol.toStringTag, { value: c[1], configurable: true });
  });

  function Response(body, init) {
    init = init || {};
    var b = bodyFrom(body);
    if (b.stream && (b.stream._reader || b.stream._disturbed)) throw new TypeError("Failed to construct 'Response': Response body object should not be disturbed or locked");
    def(this, '_bt', b);
    def(this, '_nobody', body == null);
    if (b.stream) def(this, '_stream', b.stream);
    this.status = init.status === undefined ? 200 : init.status;
    this.statusText = init.statusText === undefined ? '' : String(init.statusText);
    this.headers = new Headers(init.headers);
    if (b.type && !this.headers.has('content-type')) this.headers.set('content-type', b.type);
    this.type = 'default';
    this.url = '';
    this.redirected = false;
  }
  bodyMixin(Response.prototype);
  getter(Response.prototype, 'ok', function () { return this.status >= 200 && this.status < 300; });
  methods(Response.prototype, {
    _text: function () { return this._bt.text !== null ? this._bt.text : N.textDecode(this._bt.bytes); },
    _bytes: function () { return this._bt.bytes || N.textEncode(this._bt.text); },
    clone: function () {
      if (this.bodyUsed || (this._stream && this._stream._reader)) throw new TypeError("Failed to execute 'clone' on 'Response': Response body is already used");
      var r = new Response(null, { status: this.status, statusText: this.statusText, headers: this.headers });
      def(r, '_bt', this._bt);
      def(r, '_nobody', this._nobody);
      if (!this._nobody && (this._net || this._stream)) {
        // Os dois lados leem do mesmo fluxo (`tee`).
        var t = this.body.tee();
        def(this, '_stream', t[0]);
        def(r, '_stream', t[1]);
      }
      r.url = this.url;
      r.type = this.type;
      r.redirected = this.redirected;
      return r;
    }
  });
  Response.json = function (data, init) {
    var r = new Response(JSON.stringify(data), init);
    r.headers.set('content-type', 'application/json');
    return r;
  };
  Response.error = function () { var r = new Response(null, { status: 0 }); r.type = 'error'; return r; };
  Response.redirect = function (u, s) { return new Response(null, { status: s || 302, headers: { location: String(u) } }); };
  G.Response = Response;
  Object.defineProperty(Response.prototype, Symbol.toStringTag, { value: "Response", configurable: true });

  // Cabeçalhos no formato de `getAllResponseHeaders` → Headers.
  function parseHeaders(text) {
    var h = new Headers();
    String(text || '').split('\r\n').forEach(function (line) {
      var i = line.indexOf(':');
      if (i > 0) h.append(line.slice(0, i), line.slice(i + 1));
    });
    return h;
  }
  var NULL_BODY = { 101: 1, 103: 1, 204: 1, 205: 1, 304: 1 };

  // Pedido à porta de rede. `o`: { url, method, headers: [[k, v]...], body
  // (de `bodyFrom`) ou null, mode, credentials, redirect, cache, sync }.
  // `cb(erro, status, statusText, url, cabeçalhos, idDoCorpo, redirecionado,
  // tipo, bytesLocais)`. Devolve o id do pedido (0 para `blob:`).
  function rawFetch(o, cb) {
    if (o.url.indexOf('blob:') === 0) {
      var blob = blobUrls[o.url];
      var deliver = function () {
        if (!blob) cb('blob inexistente');
        else cb(null, 200, 'OK', o.url, blob.type ? 'content-type: ' + blob.type + '\r\ncontent-length: ' + blob.size + '\r\n' : '', 0, false, 'basic', blob._b);
      };
      if (o.sync) deliver(); else setTimeout(deliver, 0);
      return 0;
    }
    var a = rawOpts(o, o.sync ? 'sync' : '');
    return N.fetch(o.url, o.method, a[0], a[1], a[2], cb);
  }
  function rawOpts(o, last) {
    var flat = [];
    o.headers.forEach(function (p) { flat.push(p[0], p[1]); });
    var body = null;
    if (o.body) body = o.body.bytes ? o.body.bytes : o.body.text;
    var opts = [o.mode || 'cors', o.credentials || 'same-origin', o.redirect || 'follow', o.cache || 'default', last].join(' ');
    return [flat, body, opts];
  }

  // Pedido em fluxo (mesmo `o` de `rawFetch`): `cb('head', status,
  // statusText, url, cabeçalhos, redirecionado, tipo)`, depois
  // `cb('data', idDoPedaço, n)` a cada pedaço (os bytes ficam no lado Rust
  // até `N.chunkBytes`/`chunksText`/`chunksFree`), `cb('raw', bytes)` (só
  // `blob:`) e por fim `cb('end')` ou `cb('error', msg)`. Devolve o id do
  // pedido (0 para `blob:`).
  function rawStream(o, cb) {
    if (o.url.indexOf('blob:') === 0) {
      var blob = blobUrls[o.url];
      setTimeout(function () {
        if (!blob) { cb('error', 'blob inexistente'); return; }
        cb('head', 200, 'OK', o.url, (blob.type ? 'content-type: ' + blob.type + '\r\n' : '') + 'content-length: ' + blob.size + '\r\n', false, 'basic');
        cb('raw', blob._b);
        cb('end');
      }, 0);
      return 0;
    }
    var a = rawOpts(o, 'stream');
    return N.fetch(o.url, o.method, a[0], a[1], a[2], cb);
  }

  function sendFetch(req) {
    return new Promise(function (resolve, reject) {
      var res = null;
      var body = null;
      var id = 0;
      var settled = false;
      function onAbort() {
        var e = req._i.signal.reason;
        if (id) N.fetchAbort(id);
        if (!settled) { settled = true; reject(e); }
        else if (body) body.end(e);
      }
      var ri = req._i;
      function cleanup() { ri.signal.removeEventListener('abort', onAbort); }
      ri.signal.addEventListener('abort', onAbort);
      try {
        id = rawStream({
          url: ri.url, method: ri.method, headers: ri.headers._h,
          body: req._nobody ? null : req._bt,
          mode: ri.mode, credentials: ri.credentials, redirect: ri.redirect, cache: ri.cache
        }, function (kind, a, b, c, d, e, f) {
          if (kind === 'head') {
            if (settled) return;
            settled = true;
            res = new Response(null, { status: a, statusText: b, headers: parseHeaders(d) });
            var nobody = ri.method === 'HEAD' || NULL_BODY[a] === 1;
            def(res, '_nobody', nobody);
            if (!nobody) { body = new NetBody(id); def(res, '_net', body); }
            res.url = c;
            res.type = f;
            res.redirected = !!e;
            resolve(res);
          } else if (kind === 'data') {
            if (body) body.push(a); else N.chunksFree([a]);
          } else if (kind === 'raw') {
            // `blob:`: o corpo já está aqui (chega antes de qualquer leitura).
            if (res && body) { def(res, '_net', null); def(res, '_bt', { text: null, bytes: a, type: null }); body = null; }
          } else if (kind === 'end') {
            cleanup();
            if (body) body.end(null);
          } else if (kind === 'error') {
            cleanup();
            if (!settled) { settled = true; reject(new TypeError('Failed to fetch')); }
            else if (body) body.end(new TypeError('network error'));
          }
        });
      } catch (x) {
        cleanup();
        settled = true;
        reject(x);
      }
    });
  }

  G.fetch = function (input, init) {
    var req;
    try { req = new Request(input, init); } catch (e) { return rejected(e); }
    if (req._i.signal.aborted) return rejected(req._i.signal.reason);
    if (req._stream) {
      // Corpo do pedido em fluxo: lido inteiro antes do envio (sem upload
      // em fluxo).
      if (req.bodyUsed || req._stream._reader) return rejected(new TypeError("Failed to execute 'fetch' on 'Window': Cannot construct a Request with a Request object that has already been used."));
      return readAll(req._stream).then(function (b) {
        def(req, '_bt', { text: null, bytes: b, type: null });
        return sendFetch(req);
      });
    }
    return sendFetch(req);
  };

  // --------------------------------------------------- XMLHttpRequest
  function XMLHttpRequest() {
    this.readyState = 0;
    this.status = 0;
    this.statusText = '';
    this.responseText = '';
    this.response = '';
    this.responseType = '';
    this.responseURL = '';
    this.responseXML = null;
    this.timeout = 0;
    this.withCredentials = false;
    this.upload = Object.create(ETP);
    def(this, '_h', []);
    def(this, '_rh', new Headers());
    def(this, '_id', 0);
    def(this, '_gen', 0);
  }
  XMLHttpRequest.prototype = Object.create(ETP);
  ['UNSENT', 'OPENED', 'HEADERS_RECEIVED', 'LOADING', 'DONE'].forEach(function (n, i) { XMLHttpRequest[n] = i; XMLHttpRequest.prototype[n] = i; });
  function xhrFire(x, type) {
    var e = type === 'readystatechange' ? new Event(type) : new G.ProgressEvent(type, { lengthComputable: false });
    if (typeof x['on' + type] === 'function') callListener(x['on' + type], x, e);
    dispatch(x, e);
  }
  function xhrState(x, n) { x.readyState = n; xhrFire(x, 'readystatechange'); }
  // Fim sem resposta (erro de rede, abort, tempo esgotado).
  function xhrFail(x, kind) {
    def(x, '_gen', x._gen + 1);
    if (x._id) { N.fetchAbort(x._id); def(x, '_id', 0); }
    x.status = 0;
    x.statusText = '';
    x.response = x.responseType === '' || x.responseType === 'text' ? '' : null;
    x.responseText = '';
    def(x, '_rh', new Headers());
    xhrState(x, 4);
    xhrFire(x, kind);
    xhrFire(x, 'loadend');
  }
  methods(XMLHttpRequest.prototype, {
    constructor: XMLHttpRequest,
    open: function (method, url, async) {
      var p = N.urlParse(String(url), N.locHref());
      if (!p) throw new DOMException("Failed to execute 'open' on 'XMLHttpRequest': Invalid URL", 'SyntaxError');
      var m = String(method);
      if (/^(delete|get|head|options|post|put|patch)$/i.test(m)) m = m.toUpperCase();
      def(this, '_gen', this._gen + 1);
      if (this._id) { N.fetchAbort(this._id); def(this, '_id', 0); }
      def(this, '_m', m);
      def(this, '_u', p[0]);
      def(this, '_sync', async === false);
      def(this, '_h', []);
      def(this, '_rh', new Headers());
      def(this, '_sent', false);
      this.status = 0;
      this.statusText = '';
      this.responseText = '';
      this.response = '';
      this.responseURL = '';
      xhrState(this, 1);
    },
    setRequestHeader: function (k, v) {
      if (this.readyState !== 1 || this._sent) throw new DOMException("Failed to execute 'setRequestHeader' on 'XMLHttpRequest': The object's state must be OPENED.", 'InvalidStateError');
      k = String(k).toLowerCase();
      v = String(v).trim();
      for (var i = 0; i < this._h.length; i++) {
        if (this._h[i][0] === k) { this._h[i][1] += ', ' + v; return; }
      }
      this._h.push([k, v]);
    },
    getResponseHeader: function (k) { return this._rh.get(k); },
    getAllResponseHeaders: function () {
      var s = '';
      this._rh.forEach(function (v, k) { s += k + ': ' + v + '\r\n'; });
      return s;
    },
    overrideMimeType: function () {},
    abort: function () {
      var busy = this._sent && this.readyState !== 4;
      if (busy) {
        def(this, '_sent', false);
        xhrFail(this, 'abort');
      } else {
        def(this, '_gen', this._gen + 1);
      }
      if (this.readyState === 4) this.readyState = 0;
    },
    send: function (data) {
      if (this.readyState !== 1 || this._sent) throw new DOMException("Failed to execute 'send' on 'XMLHttpRequest': The object's state must be OPENED.", 'InvalidStateError');
      var x = this;
      var bt = null;
      if (data != null && x._m !== 'GET' && x._m !== 'HEAD') {
        bt = data && data.nodeType === 9 && data.documentElement ? bodyFrom(data.documentElement.outerHTML) : bodyFrom(data);
        var has = x._h.some(function (p) { return p[0] === 'content-type'; });
        if (bt.type && !has) x._h.push(['content-type', bt.type]);
      }
      def(x, '_sent', true);
      var gen = x._gen;
      if (!x._sync) xhrFire(x, 'loadstart');
      var timer = 0;
      if (x.timeout > 0 && !x._sync) {
        timer = setTimeout(function () {
          if (x._gen !== gen) return;
          def(x, '_sent', false);
          xhrFail(x, 'timeout');
        }, x.timeout);
      }
      var id = rawFetch({
        url: x._u, method: x._m, headers: x._h, body: bt,
        mode: 'cors', credentials: x.withCredentials ? 'include' : 'same-origin',
        redirect: 'follow', cache: 'default', sync: x._sync
      }, function (err, status, statusText, url, hdrs, bid, redirected, type, raw) {
        if (timer) clearTimeout(timer);
        if (x._gen !== gen) { if (bid) N.bodyFree(bid); return; }
        def(x, '_id', 0);
        def(x, '_sent', false);
        if (err) {
          if (x._sync) { def(x, '_serr', true); x.readyState = 4; return; }
          xhrFail(x, 'error');
          return;
        }
        x.status = status;
        x.statusText = statusText;
        x.responseURL = url;
        def(x, '_rh', parseHeaders(hdrs));
        var ct = x._rh.get('content-type') || '';
        xhrState(x, 2);
        xhrState(x, 3);
        var rt = x.responseType;
        if (rt === 'arraybuffer' || rt === 'blob') {
          var u = bytes(raw || N.bodyBytes(bid));
          x.response = rt === 'blob' ? new Blob([u], { type: ct }) : (u.buffer || u);
        } else {
          var t = raw ? N.textDecode(raw) : N.bodyText(bid);
          x.responseText = t;
          if (rt === 'json') { try { x.response = JSON.parse(t); } catch (e) { x.response = null; } }
          else x.response = t;
        }
        if (bid) N.bodyFree(bid);
        if (!x._sync) xhrFire(x, 'progress');
        xhrState(x, 4);
        xhrFire(x, 'load');
        xhrFire(x, 'loadend');
      });
      if (x._gen === gen && x._sent) def(x, '_id', id);
      if (x._serr) {
        def(x, '_serr', false);
        throw new DOMException("Failed to execute 'send' on 'XMLHttpRequest': Failed to load '" + x._u + "'.", 'NetworkError');
      }
    }
  });
  G.XMLHttpRequest = XMLHttpRequest;
  // @rede:soquetes@ (sockets.js: EventSource e WebSocket; ver lib.rs)

  // ------------------------------------------------- MutationObserver
  var observers = Object.create(null);
  var moSeq = 0;
  function MutationObserver(cb) {
    if (typeof cb !== 'function') throw new TypeError("Failed to construct 'MutationObserver': parameter 1 is not of type 'Function'.");
    def(this, '_id', ++moSeq);
    def(this, '_cb', cb);
  }
  methods(MutationObserver.prototype, {
    observe: function (target, opts) { observers[this._id] = this; N.moObserve(this._id, target, opts || {}); },
    disconnect: function () { N.moDisconnect(this._id); delete observers[this._id]; },
    takeRecords: function () { return records(N.moTake(this._id)); }
  });
  function MutationRecord() { illegal(); }
  function records(list) {
    return list.map(function (r) {
      var o = Object.create(MutationRecord.prototype);
      o.type = r[0]; o.target = r[1]; o.addedNodes = r[2]; o.removedNodes = r[3];
      o.previousSibling = r[4]; o.nextSibling = r[5]; o.attributeName = r[6];
      o.attributeNamespace = null; o.oldValue = r[7];
      return o;
    });
  }
  G.MutationObserver = MutationObserver;
  G.WebKitMutationObserver = MutationObserver;
  G.MutationRecord = MutationRecord;

  // --------------------------------- IntersectionObserver/ResizeObserver
  var geoObservers = [];
  function rectObj(a) {
    var r = Object.create(G.DOMRectReadOnly.prototype);
    r.x = a[0]; r.y = a[1]; r.width = a[2]; r.height = a[3];
    r.top = a[1]; r.left = a[0]; r.right = a[0] + a[2]; r.bottom = a[1] + a[3];
    return r;
  }
  function DOMRectReadOnly(x, y, w, h) {
    this.x = x || 0; this.y = y || 0; this.width = w || 0; this.height = h || 0;
    this.top = this.y; this.left = this.x; this.right = this.x + this.width; this.bottom = this.y + this.height;
  }
  DOMRectReadOnly.prototype.toJSON = function () { return { x: this.x, y: this.y, width: this.width, height: this.height, top: this.top, left: this.left, right: this.right, bottom: this.bottom }; };
  DOMRectReadOnly.fromRect = function (r) { r = r || {}; return new DOMRectReadOnly(r.x, r.y, r.width, r.height); };
  function DOMRect(x, y, w, h) { DOMRectReadOnly.call(this, x, y, w, h); }
  DOMRect.prototype = Object.create(DOMRectReadOnly.prototype);
  DOMRect.fromRect = function (r) { r = r || {}; return new DOMRect(r.x, r.y, r.width, r.height); };
  G.DOMRectReadOnly = DOMRectReadOnly;
  G.DOMRect = DOMRect;
  G.DOMPoint = function DOMPoint(x, y, z, w) { this.x = x || 0; this.y = y || 0; this.z = z || 0; this.w = w === undefined ? 1 : w; };
  G.DOMMatrix = function DOMMatrix() { this.a = 1; this.b = 0; this.c = 0; this.d = 1; this.e = 0; this.f = 0; this.is2D = true; this.isIdentity = true; };
  // Geometry § 6: por legado, DOMMatrix também é exposto como WebKitCSSMatrix.
  G.WebKitCSSMatrix = G.DOMMatrix;

  function parseMargin(m) {
    var p = String(m || '0px').trim().split(/\s+/).map(function (x) { return x; });
    while (p.length < 4) p.push(p[p.length === 3 ? 1 : p.length === 2 ? 0 : 0]);
    return p;
  }
  function marginPx(v, size) { return /%$/.test(v) ? parseFloat(v) * size / 100 : parseFloat(v) || 0; }

  function IntersectionObserver(cb, opts) {
    if (typeof cb !== 'function') throw new TypeError("Failed to construct 'IntersectionObserver': parameter 1 is not of type 'Function'.");
    opts = opts || {};
    def(this, '_cb', cb);
    def(this, '_t', []);
    this.root = opts.root || null;
    this.rootMargin = opts.rootMargin || '0px 0px 0px 0px';
    var th = opts.threshold === undefined ? [0] : [].concat(opts.threshold);
    this.thresholds = th.sort();
    this.scrollMargin = '0px';
    this.delay = 0;
    this.trackVisibility = false;
  }
  methods(IntersectionObserver.prototype, {
    observe: function (el) {
      if (this._t.some(function (t) { return t.el === el; })) return;
      this._t.push({ el: el, last: null });
      if (geoObservers.indexOf(this) < 0) geoObservers.push(this);
      scheduleGeo();
    },
    unobserve: function (el) { def(this, '_t', this._t.filter(function (t) { return t.el !== el; })); },
    disconnect: function () { def(this, '_t', []); var i = geoObservers.indexOf(this); if (i >= 0) geoObservers.splice(i, 1); },
    takeRecords: function () { return []; },
    _check: function () {
      var v = N.viewport();
      var m = parseMargin(this.rootMargin);
      var root = [0, 0, v[0], v[1]];
      if (this.root && this.root.nodeType === 1) { var rr = N.rect(this.root); if (rr) root = rr; }
      var top = root[1] - marginPx(m[0], root[3]), right = root[0] + root[2] + marginPx(m[1], root[2]);
      var bottom = root[1] + root[3] + marginPx(m[2], root[3]), left = root[0] - marginPx(m[3], root[2]);
      var entries = [];
      var self = this;
      var ls = N.layoutState();
      this._t.forEach(function (t) {
        var r = N.rect(t.el);
        // Sem caixa num layout velho: o nó é novo; espera o próximo layout
        // (o `afterLayout` chama de novo). Contar como visível aqui faz
        // listas infinitas (YouTube) carregarem página atrás de página.
        if (!r && ls === 1) return;
        var rendered = !!r;
        // Sem layout nenhum ainda: conta como visível, para que conteúdo
        // preguiçoso apareça. Layout em dia e sem caixa: não renderizado
        // (display: none), não intersecta, como no Chrome.
        var known = rendered || ls === 2;
        if (!r) r = [0, 0, 0, 0];
        var ix = Math.max(left, r[0]), iy = Math.max(top, r[1]);
        var ax = Math.min(right, r[0] + r[2]), ay = Math.min(bottom, r[1] + r[3]);
        var iw = Math.max(0, ax - ix), ih = Math.max(0, ay - iy);
        var area = r[2] * r[3];
        var inter = known ? (rendered && ix <= ax && iy <= ay && t.el.isConnected) : true;
        var ratio = known ? (area > 0 ? (iw * ih) / area : (inter ? 1 : 0)) : 1;
        var crossed = 0;
        self.thresholds.forEach(function (th) { if (ratio >= th && (inter || th > 0)) crossed++; });
        var key = (inter ? 1 : 0) + ':' + crossed;
        if (t.last === key) return;
        t.last = key;
        var e = Object.create(IntersectionObserverEntry.prototype);
        e.target = t.el; e.time = N.now(); e.isIntersecting = inter; e.isVisible = inter;
        e.intersectionRatio = ratio; e.boundingClientRect = rectObj(r);
        e.intersectionRect = rectObj(inter ? [ix, iy, iw, ih] : [0, 0, 0, 0]);
        e.rootBounds = rectObj([left, top, right - left, bottom - top]);
        entries.push(e);
      });
      if (entries.length) callListener(function () { return self._cb.call(self, entries, self); }, self);
    }
  });
  function IntersectionObserverEntry() { illegal(); }
  G.IntersectionObserver = IntersectionObserver;
  G.IntersectionObserverEntry = IntersectionObserverEntry;

  function ResizeObserver(cb) {
    if (typeof cb !== 'function') throw new TypeError("Failed to construct 'ResizeObserver': parameter 1 is not of type 'Function'.");
    def(this, '_cb', cb);
    def(this, '_t', []);
  }
  methods(ResizeObserver.prototype, {
    observe: function (el) {
      if (this._t.some(function (t) { return t.el === el; })) return;
      this._t.push({ el: el, last: null });
      if (geoObservers.indexOf(this) < 0) geoObservers.push(this);
      scheduleGeo();
    },
    unobserve: function (el) { def(this, '_t', this._t.filter(function (t) { return t.el !== el; })); },
    disconnect: function () { def(this, '_t', []); var i = geoObservers.indexOf(this); if (i >= 0) geoObservers.splice(i, 1); },
    _check: function () {
      var entries = [];
      this._t.forEach(function (t) {
        var r = N.rect(t.el) || [0, 0, 0, 0];
        var key = r[2] + 'x' + r[3];
        if (t.last === key) return;
        t.last = key;
        var e = Object.create(ResizeObserverEntry.prototype);
        e.target = t.el;
        e.contentRect = rectObj([0, 0, r[2], r[3]]);
        var size = [{ inlineSize: r[2], blockSize: r[3] }];
        e.borderBoxSize = size; e.contentBoxSize = size; e.devicePixelContentBoxSize = size;
        entries.push(e);
      });
      var self = this;
      if (entries.length) callListener(function () { return self._cb.call(self, entries, self); }, self);
    }
  });
  function ResizeObserverEntry() { illegal(); }
  G.ResizeObserver = ResizeObserver;
  G.ResizeObserverEntry = ResizeObserverEntry;

  var geoScheduled = false;
  var lastGeoRun = -1000;
  function scheduleGeo() {
    if (geoScheduled) return;
    geoScheduled = true;
    // Depois do próximo layout; sem layout, no próximo quadro.
    requestAnimationFrame(function () { geoScheduled = false; runGeo(); });
  }
  function runGeo() {
    lastGeoRun = N.now();
    geoObservers.slice().forEach(function (o) { o._check(); });
  }
  function onScrollGeo() {
    if (!geoObservers.length) return;
    if (N.now() - lastGeoRun >= 50) runGeo();
    else scheduleGeo();
  }

  // -------------------------------------------- Image, Option, Text...
  function Image(w, h) {
    var img = D.createElement('img');
    if (w !== undefined) img.width = w;
    if (h !== undefined) img.height = h;
    return img;
  }
  Image.prototype = G.HTMLImageElement.prototype;
  G.Image = Image;
  function Audio(src) { var a = D.createElement('audio'); if (src !== undefined) a.src = src; return a; }
  Audio.prototype = G.HTMLAudioElement.prototype;
  G.Audio = Audio;
  function Option(text, value, defSel, sel) {
    var o = D.createElement('option');
    if (text !== undefined) o.textContent = String(text);
    if (value !== undefined) o.value = String(value);
    if (defSel) o.setAttribute('selected', '');
    if (sel) o.selected = true;
    return o;
  }
  Option.prototype = G.HTMLOptionElement.prototype;
  G.Option = Option;
  function replaceCtor(name, make) {
    var old = G[name];
    var C = function () { return make.apply(null, arguments); };
    C.prototype = old.prototype;
    def(old.prototype, 'constructor', C);
    Object.defineProperty(C, 'name', { value: name });
    G[name] = C;
  }
  replaceCtor('Text', function (t) { return D.createTextNode(t === undefined ? '' : String(t)); });
  replaceCtor('Comment', function (t) { return D.createComment(t === undefined ? '' : String(t)); });
  replaceCtor('DocumentFragment', function () { return D.createDocumentFragment(); });

  // ------------------------------------------------- customElements
  var registry = Object.create(null);
  var ceWaiters = Object.create(null);
  var pendingCeEl = null;
  replaceCtor('HTMLElement', function () {
    if (pendingCeEl) { var e = pendingCeEl; pendingCeEl = null; return e; }
    throw new TypeError('Illegal constructor');
  });
  function ceUpgrade(el) {
    if (!el || el.nodeType !== 1 || el.__ceDone) return;
    var ctor = registry[el.localName];
    if (!ctor) return;
    el.__ceDone = true;
    Object.setPrototypeOf(el, ctor.prototype);
    var obs = Array.isArray(ctor.observedAttributes) ? ctor.observedAttributes.map(function (a) { return String(a).toLowerCase(); }) : [];
    def(el, '__ceObs', obs);
    pendingCeEl = el;
    try { new ctor(); } finally { pendingCeEl = null; }
    if (typeof el.attributeChangedCallback === 'function') {
      for (var i = 0; i < obs.length; i++) {
        var v = el.getAttribute(obs[i]);
        if (v !== null) el.attributeChangedCallback(obs[i], null, v);
      }
    }
    if (el.isConnected && !el.__ceConn && typeof el.connectedCallback === 'function') {
      el.__ceConn = true;
      el.connectedCallback();
    }
  }
  function ceWalk(root, kind) {
    if (!root) return;
    if (root.nodeType === 1) {
      if (kind === 'up') ceUpgrade(root);
      else if (kind === 'conn' && root.__ceDone && !root.__ceConn && typeof root.connectedCallback === 'function') {
        root.__ceConn = true;
        root.connectedCallback();
      } else if (kind === 'disc' && root.__ceDone && root.__ceConn && typeof root.disconnectedCallback === 'function') {
        root.__ceConn = false;
        root.disconnectedCallback();
      }
    }
    if (root.__shadow) ceWalk(root.__shadow, kind);
    for (var c = root.firstChild; c; c = c.nextSibling) ceWalk(c, kind);
  }
  var origIsConn = Object.getOwnPropertyDescriptor(G.Node.prototype, 'isConnected').get;
  if (origIsConn) {
    getter(G.Node.prototype, 'isConnected', function () {
      var cur = this;
      // Um wrapper pode ter sido solto pelo coletor (`unroot`) ou vir de
      // outro contexto: o getter nativo lança `Illegal invocation` nesses
      // casos. React pergunta `isConnected` a cada inserção; um lançamento
      // aqui derruba a árvore inteira no error boundary. Nó inválido =>
      // desconectado, e nunca volta a cair no mesmo host.
      for (var guard = 0; cur && guard < 64; guard++) {
        try {
          if (origIsConn.call(cur)) return true;
        } catch (e) {
          return false;
        }
        var r = cur.getRootNode();
        if (!r || !r.host || r.host === cur) return false;
        cur = r.host;
      }
      return false;
    });
  }
  var origCreateEl = G.Document.prototype.createElement;
  def(G.Document.prototype, 'createElement', function (tag) {
    var el = origCreateEl.apply(this, arguments);
    if (registry[el.localName]) ceUpgrade(el);
    return el;
  });
  var origAppend = G.Node.prototype.appendChild;
  var origInsertBefore = G.Node.prototype.insertBefore;
  var origRemoveChild = G.Node.prototype.removeChild;
  var origReplaceChild = G.Node.prototype.replaceChild;
  function ceAfterInsert(parent, ch) {
    if (!parent || !parent.isConnected || !ch) return null;
    if (ch.nodeType === 11) {
      var list = [];
      for (var c = ch.firstChild; c; c = c.nextSibling) list.push(c);
      return function () {
        for (var i = 0; i < list.length; i++) { ceWalk(list[i], 'up'); ceWalk(list[i], 'conn'); }
      };
    }
    if (!ch.isConnected) {
      return function () { ceWalk(ch, 'up'); ceWalk(ch, 'conn'); };
    }
    return null;
  }
  def(G.Node.prototype, 'appendChild', function (ch) {
    var done = ceAfterInsert(this, ch);
    var res = origAppend.apply(this, arguments);
    if (done) done();
    return res;
  });
  def(G.Node.prototype, 'insertBefore', function (ch, ref) {
    var done = ceAfterInsert(this, ch);
    var res = origInsertBefore.apply(this, arguments);
    if (done) done();
    return res;
  });
  def(G.Node.prototype, 'removeChild', function (ch) {
    var wasConn = !!(ch && ch.isConnected);
    var res = origRemoveChild.apply(this, arguments);
    if (wasConn) ceWalk(ch, 'disc');
    return res;
  });
  def(G.Node.prototype, 'replaceChild', function (n, o) {
    var oldConn = !!(o && o.isConnected);
    var done = ceAfterInsert(this, n);
    var res = origReplaceChild.apply(this, arguments);
    if (oldConn) ceWalk(o, 'disc');
    if (done) done();
    return res;
  });
  var origSetAttr = G.Element.prototype.setAttribute;
  var origRemAttr = G.Element.prototype.removeAttribute;
  def(G.Element.prototype, 'setAttribute', function (k, v) {
    var lk = String(k).toLowerCase();
    var old = this.__ceObs && this.__ceObs.indexOf(lk) >= 0 ? this.getAttribute(lk) : undefined;
    origSetAttr.apply(this, arguments);
    if (old !== undefined && typeof this.attributeChangedCallback === 'function') {
      var nv = this.getAttribute(lk);
      if (old !== nv) this.attributeChangedCallback(lk, old, nv);
    }
  });
  def(G.Element.prototype, 'removeAttribute', function (k) {
    var lk = String(k).toLowerCase();
    var old = this.__ceObs && this.__ceObs.indexOf(lk) >= 0 ? this.getAttribute(lk) : undefined;
    origRemAttr.apply(this, arguments);
    if (old !== undefined && old !== null && typeof this.attributeChangedCallback === 'function') {
      this.attributeChangedCallback(lk, old, null);
    }
  });
  var ihDesc = Object.getOwnPropertyDescriptor(G.Element.prototype, 'innerHTML');
  if (ihDesc && ihDesc.set) {
    getter(G.Element.prototype, 'innerHTML', ihDesc.get, function (v) {
      ihDesc.set.call(this, v);
      if (this.isConnected) {
        for (var c = this.firstChild; c; c = c.nextSibling) {
          ceWalk(c, 'up');
          ceWalk(c, 'conn');
        }
      }
    });
  }
  // Envolve métodos modernos de inserção DOM (`append`, `prepend`, `replaceChildren`,
  // `insertAdjacentElement`, `insertAdjacentHTML`, `before`, `after`, `replaceWith`)
  // para garantir upgrade e `connectedCallback` de Custom Elements (Polymer/YouTube).
  (function () {
    var EP = G.Element.prototype;
    ['append', 'prepend', 'replaceChildren'].forEach(function (name) {
      var orig = EP[name];
      if (!orig) return;
      def(EP, name, function () {
        var conn = this && this.isConnected;
        var res = orig.apply(this, arguments);
        if (conn) {
          for (var i = 0; i < arguments.length; i++) {
            var a = arguments[i];
            if (a && typeof a === 'object' && a.nodeType) {
              ceWalk(a, 'up');
              ceWalk(a, 'conn');
            }
          }
        }
        return res;
      });
    });
    ['before', 'after', 'replaceWith'].forEach(function (name) {
      var orig = EP[name];
      if (!orig) return;
      def(EP, name, function () {
        var p = this && this.parentNode;
        var conn = !!(p && p.isConnected);
        var res = orig.apply(this, arguments);
        if (conn) {
          for (var i = 0; i < arguments.length; i++) {
            var a = arguments[i];
            if (a && typeof a === 'object' && a.nodeType) {
              ceWalk(a, 'up');
              ceWalk(a, 'conn');
            }
          }
        }
        return res;
      });
    });
    var origIAE = EP.insertAdjacentElement;
    if (origIAE) {
      def(EP, 'insertAdjacentElement', function (pos, el) {
        var res = origIAE.apply(this, arguments);
        if (res && res.isConnected) {
          ceWalk(res, 'up');
          ceWalk(res, 'conn');
        }
        return res;
      });
    }
    var origIAH = EP.insertAdjacentHTML;
    if (origIAH) {
      def(EP, 'insertAdjacentHTML', function (pos, html) {
        var res = origIAH.apply(this, arguments);
        var root = (pos === 'beforebegin' || pos === 'afterend') ? this.parentNode : this;
        if (root && root.isConnected) {
          for (var c = root.firstChild; c; c = c.nextSibling) {
            ceWalk(c, 'up');
            ceWalk(c, 'conn');
          }
        }
        return res;
      });
    }
  })();
  G.customElements = {
    define: function (name, ctor) {
      name = String(name);
      if (name.indexOf('-') < 0 || /[A-Z]/.test(name)) throw new DOMException("Failed to execute 'define' on 'CustomElementRegistry': \"" + name + "\" is not a valid custom element name", 'SyntaxError');
      if (registry[name]) throw new DOMException("Failed to execute 'define' on 'CustomElementRegistry': the name \"" + name + "\" has already been used with this registry", 'NotSupportedError');
      registry[name] = ctor;
      if (D.documentElement) ceWalk(D.documentElement, 'up');
      if (ceWaiters[name]) { ceWaiters[name].forEach(function (res) { res(ctor); }); delete ceWaiters[name]; }
    },
    get: function (name) { return registry[name]; },
    getName: function (c) { for (var k in registry) if (registry[k] === c) return k; return null; },
    whenDefined: function (name) {
      if (registry[name]) return resolved(registry[name]);
      return new Promise(function (res) { (ceWaiters[name] || (ceWaiters[name] = [])).push(res); });
    },
    upgrade: function (root) { ceWalk(root, 'up'); }
  };

  // ------------------------------------------------------ CSS e folhas
  var cssProps = Object.create(null);
  G.CSS = {
    supports: function (a, b) {
      if (b === undefined) {
        var m = /^\s*\(?\s*([-a-zA-Z]+)\s*:\s*(.+?)\s*\)?\s*$/.exec(String(a));
        if (!m) return false;
        a = m[1];
      }
      a = String(a).toLowerCase();
      if (a.indexOf('--') === 0) return true;
      if (!(a in cssProps)) cssProps[a] = a in D.documentElement.style || a.replace(/-([a-z])/g, function (_, c) { return c.toUpperCase(); }) in D.documentElement.style;
      return cssProps[a];
    },
    escape: function (s) {
      s = String(s);
      var out = '';
      for (var i = 0; i < s.length; i++) {
        var c = s.charCodeAt(i);
        if (c === 0) out += '�';
        else if ((c >= 1 && c <= 31) || c === 127 || (i === 0 && c >= 48 && c <= 57) || (i === 1 && c >= 48 && c <= 57 && s.charCodeAt(0) === 45)) out += '\\' + c.toString(16) + ' ';
        else if (i === 0 && c === 45 && s.length === 1) out += '\\' + s[i];
        else if (c >= 128 || c === 45 || c === 95 || (c >= 48 && c <= 57) || (c >= 65 && c <= 90) || (c >= 97 && c <= 122)) out += s[i];
        else out += '\\' + s[i];
      }
      return out;
    },
    registerProperty: function () {}
  };
  function CSSStyleSheet() {
    def(this, '_rules', []);
    def(this, '_owner', null);
    this.disabled = false;
    this.href = null;
    this.media = [];
  }
  getter(CSSStyleSheet.prototype, 'cssRules', function () { return this._rules.map(function (t) { return { cssText: t, type: 1 }; }); });
  getter(CSSStyleSheet.prototype, 'rules', function () { return this.cssRules; });
  getter(CSSStyleSheet.prototype, 'ownerNode', function () { return this._owner; });
  methods(CSSStyleSheet.prototype, {
    insertRule: function (rule, index) {
      index = index === undefined ? 0 : Number(index);
      if (index < 0 || index > this._rules.length) throw new DOMException("Failed to execute 'insertRule' on 'CSSStyleSheet': The index provided (" + index + ') is larger than the maximum index (' + this._rules.length + ').', 'IndexSizeError');
      this._rules.splice(index, 0, String(rule));
      this._flush();
      return index;
    },
    deleteRule: function (i) { this._rules.splice(Number(i), 1); this._flush(); },
    addRule: function (sel, style, i) { return this.insertRule(sel + '{' + style + '}', i === undefined ? this._rules.length : i); },
    removeRule: function (i) { this.deleteRule(i || 0); },
    replaceSync: function (text) { def(this, '_rules', [String(text)]); this._flush(); },
    replace: function (text) { this.replaceSync(text); return resolved(this); },
    _flush: function () {
      if (this._owner) N.setSheetText(this._owner, (this._owner.textContent || '') + '\n' + this._rules.join('\n'));
    }
  });
  G.CSSStyleSheet = CSSStyleSheet;
  function sheetOf(el) {
    if (!el.isConnected) return null;
    var s = el.__sheet;
    if (!s) {
      s = new CSSStyleSheet();
      def(s, '_owner', el);
      if (el.localName === 'link') s.href = el.href;
      def(el, '__sheet', s);
    }
    return s;
  }
  getter(G.HTMLStyleElement.prototype, 'sheet', function () { return sheetOf(this); });
  getter(G.HTMLLinkElement.prototype, 'sheet', function () { return /stylesheet/i.test(this.rel) ? sheetOf(this) : null; });
  getter(G.Document.prototype, 'styleSheets', function () {
    return Array.from(D.querySelectorAll('style, link[rel~="stylesheet"]')).map(sheetOf).filter(Boolean);
  });
  var adopted = [];
  getter(G.Document.prototype, 'adoptedStyleSheets', function () { return adopted; }, function (v) { adopted = Array.from(v); });

  // relList (o polyfill de modulepreload do Vite testa `supports`).
  function relList(el) {
    return {
      get value() { return el.getAttribute('rel') || ''; },
      get length() { return this.value.split(/\s+/).filter(Boolean).length; },
      contains: function (t) { return this.value.split(/\s+/).indexOf(t) >= 0; },
      supports: function (t) { return /^(modulepreload|preload|prefetch|preconnect|dns-prefetch|stylesheet|icon|manifest|noopener|noreferrer)$/.test(String(t).toLowerCase()); },
      add: function (t) { if (!this.contains(t)) el.setAttribute('rel', (this.value + ' ' + t).trim()); },
      remove: function (t) { el.setAttribute('rel', this.value.split(/\s+/).filter(function (x) { return x !== t; }).join(' ')); },
      toString: function () { return this.value; }
    };
  }
  ['HTMLLinkElement', 'HTMLAnchorElement', 'HTMLAreaElement'].forEach(function (n) {
    getter(G[n].prototype, 'relList', function () { return relList(this); });
  });

  // ------------------------------------------- attributes (NamedNodeMap)
  // Viva: `length` e o iterador releem os atributos do elemento (o React
  // faz `while (attrs.length) el.removeAttributeNode(attrs[0])`).
  var attrList = Object.getOwnPropertyDescriptor(G.Element.prototype, 'attributes').get;
  function NamedNodeMap() { throw new TypeError('Illegal constructor'); }
  function syncAttrs(m) {
    var list = attrList.call(m._el);
    for (var i = 0; i < list.length; i++) def(m, String(i), list[i]);
    for (var j = list.length; j < m._n; j++) delete m[j];
    m._n = list.length;
    return list;
  }
  methods(NamedNodeMap.prototype, {
    item: function (i) { var l = syncAttrs(this); return l[i] || null; },
    getNamedItem: function (n) {
      var l = syncAttrs(this), k = String(n).toLowerCase();
      for (var i = 0; i < l.length; i++) if (l[i].name === k) return l[i];
      return null;
    },
    getNamedItemNS: function (ns, n) { return this.getNamedItem(n); },
    setNamedItem: function (a) { var old = this.getNamedItem(a.name); this._el.setAttribute(a.name, a.value); return old; },
    removeNamedItem: function (n) {
      var old = this.getNamedItem(n);
      if (!old) throw new DOMException("Failed to execute 'removeNamedItem': No item with name '" + n + "' was found.", 'NotFoundError');
      this._el.removeAttribute(n);
      return old;
    }
  });
  getter(NamedNodeMap.prototype, 'length', function () { syncAttrs(this); return this._n; });
  if (typeof Symbol === 'function') {
    def(NamedNodeMap.prototype, Symbol.iterator, function () { return syncAttrs(this)[Symbol.iterator](); });
  }
  G.NamedNodeMap = NamedNodeMap;
  if (typeof G.DOMTokenList === 'function') {
    var TLP = G.DOMTokenList.prototype;
    methods(TLP, {
      values: function () { return this.__tokens()[Symbol.iterator](); },
      keys: function () { return this.__tokens().map(function (_, i) { return i; })[Symbol.iterator](); },
      entries: function () { return this.__tokens().map(function (v, i) { return [i, v]; })[Symbol.iterator](); },
      forEach: function (fn, thisArg) {
        var list = this.__tokens();
        for (var i = 0; i < list.length; i++) fn.call(thisArg, list[i], i, this);
      }
    });
    if (typeof Symbol === 'function') def(TLP, Symbol.iterator, TLP.values);
  }
  getter(G.Element.prototype, 'attributes', function () {
    var m = this.__attrs;
    if (!m) {
      m = Object.create(NamedNodeMap.prototype);
      def(m, '_el', this);
      def(m, '_n', 0);
      def(this, '__attrs', m);
    }
    syncAttrs(m);
    return m;
  });
  methods(G.Element.prototype, {
    getAttributeNode: function (n) { return this.attributes.getNamedItem(n); },
    getAttributeNodeNS: function (ns, n) { return this.attributes.getNamedItem(n); },
    setAttributeNode: function (a) { return this.attributes.setNamedItem(a); },
    setAttributeNodeNS: function (a) { return this.attributes.setNamedItem(a); },
    removeAttributeNode: function (a) {
      if (!a || this.getAttribute(a.name) === null) throw new DOMException("Failed to execute 'removeAttributeNode' on 'Element': The node provided is owned by another element.", 'NotFoundError');
      this.removeAttribute(a.name);
      return a;
    }
  });

  // ------------------------------------------------- Shadow DOM (mínimo)
  // A raiz sombra é um fragmento destacado: a API funciona (o anunciador de
  // rotas do Next.js, widgets que só guardam nós), mas o conteúdo dela não
  // é desenhado nem entra em seletores do documento.
  function ShadowRoot() { throw new TypeError('Illegal constructor'); }
  ShadowRoot.prototype = Object.create(G.DocumentFragment.prototype);
  def(ShadowRoot.prototype, 'constructor', ShadowRoot);
  getter(ShadowRoot.prototype, 'innerHTML', function () {
    var d = D.createElement('div');
    d.appendChild(this.cloneNode(true));
    return d.innerHTML;
  }, function (v) {
    var t = D.createElement('template');
    t.innerHTML = v;
    while (this.firstChild) this.removeChild(this.firstChild);
    this.appendChild(t.content);
  });
  getter(ShadowRoot.prototype, 'activeElement', function () { return null; });
  G.ShadowRoot = ShadowRoot;
  methods(G.Element.prototype, {
    attachShadow: function (init) {
      if (this.__shadow) throw new DOMException("Failed to execute 'attachShadow' on 'Element': Shadow root cannot be created on a host which already hosts a shadow tree.", 'NotSupportedError');
      var root = D.createDocumentFragment();
      Object.setPrototypeOf(root, ShadowRoot.prototype);
      def(root, 'host', this);
      def(root, 'mode', (init && init.mode) || 'open');
      def(root, 'delegatesFocus', !!(init && init.delegatesFocus));
      def(root, 'adoptedStyleSheets', []);
      def(this, '__shadow', root);
      N.attachShadow(this, root);
      return root;
    }
  });
  getter(G.Element.prototype, 'shadowRoot', function () {
    var r = this.__shadow;
    return r && r.mode === 'open' ? r : null;
  });

  // ------------------------------------------------------- dataset
  function kebab(k) { return 'data-' + k.replace(/[A-Z]/g, function (c) { return '-' + c.toLowerCase(); }); }
  function camel(a) { return a.slice(5).replace(/-([a-z])/g, function (_, c) { return c.toUpperCase(); }); }
  getter(G.HTMLElement.prototype, 'dataset', function () {
    var el = this;
    if (el.__ds) return el.__ds;
    var ds;
    if (hasProxy) {
      ds = new Proxy(Object.create(null), {
        get: function (t, k) { if (typeof k !== 'string') return undefined; var v = el.getAttribute(kebab(k)); return v === null ? undefined : v; },
        set: function (t, k, v) { el.setAttribute(kebab(String(k)), String(v)); return true; },
        has: function (t, k) { return typeof k === 'string' && el.hasAttribute(kebab(k)); },
        deleteProperty: function (t, k) { el.removeAttribute(kebab(String(k))); return true; },
        ownKeys: function () { return el.getAttributeNames().filter(function (a) { return a.indexOf('data-') === 0; }).map(camel); },
        getOwnPropertyDescriptor: function (t, k) {
          var v = typeof k === 'string' ? el.getAttribute(kebab(k)) : null;
          return v === null ? undefined : { value: v, writable: true, enumerable: true, configurable: true };
        }
      });
    } else {
      ds = {};
      el.getAttributeNames().forEach(function (a) { if (a.indexOf('data-') === 0) ds[camel(a)] = el.getAttribute(a); });
      return ds;
    }
    def(el, '__ds', ds);
    return ds;
  });
  G.SVGElement && getter(G.SVGElement.prototype, 'dataset', Object.getOwnPropertyDescriptor(G.HTMLElement.prototype, 'dataset').get);

  // ------------------------------------------- comportamento padrão
  function closestTag(el, tags) {
    for (var n = el; n && n.nodeType === 1; n = n.parentNode) if (tags.indexOf(n.localName) >= 0) return n;
    return null;
  }
  function submitForm(form, submitter) {
    trustedFlag = true;
    var e;
    try { e = new G.SubmitEvent('submit', { bubbles: true, cancelable: true, submitter: submitter || null }); } finally { trustedFlag = false; }
    if (!dispatch(form, e)) return;
    var method = (form.getAttribute('method') || 'get').toLowerCase();
    var action = form.getAttribute('action') || N.locHref();
    var fields = formFields(form);
    if (submitter && submitter.name) fields.push([submitter.name, submitter.value]);
    if (method !== 'get') { N.log('[js] envio de formulário ' + method.toUpperCase() + ' não suportado: ' + action); return; }
    var u = new URL(action, N.locHref());
    var a = [];
    fields.forEach(function (p) { a.push(p[0], p[1]); });
    u.search = N.formSerialize(a);
    N.navigate(u.href, false);
  }
  // `HTMLFormElement.submit` e `requestSubmit` são implementados em `dom.rs` (GET e POST).

  // Ativação (clique): checkbox/radio, envio de formulário, links.
  // `trusted`: veio da entrada real (o embutidor segue o link sozinho).
  function activate(target, e, trusted) {
    var t = target;
    var label = closestTag(t, ['label']);
    var input = closestTag(t, ['input', 'button', 'a', 'select', 'textarea']);
    if (!input && label) {
      var ctl = label.htmlFor ? D.getElementById(label.htmlFor) : label.querySelector('input,button,select,textarea');
      if (ctl && ctl !== t) { ctl.click(); return; }
    }
    if (!input) return;
    var type = (input.getAttribute('type') || '').toLowerCase();
    if (input.localName === 'button' || (input.localName === 'input' && (type === 'submit' || type === 'image'))) {
      var btype = input.localName === 'button' ? (type || 'submit') : type;
      var form = input.form;
      if (form && (btype === 'submit' || btype === 'image') && !input.disabled) submitForm(form, input);
      else if (form && btype === 'reset') form.reset();
    } else if (input.localName === 'a' && !trusted) {
      var href = input.getAttribute('href');
      if (href !== null && !input.hasAttribute('download')) {
        var tgt = input.getAttribute('target');
        if (!tgt || tgt === '_self' || tgt === '_top' || tgt === '_parent') navTo(input.href, false);
      }
    } else if (input.localName === 'input' && type === 'file' && !input.disabled) {
      N.pickFile(input);
    }
  }
  function preActivate(el) {
    var input = closestTag(el, ['input']);
    if (!input || input.disabled) return null;
    var type = (input.getAttribute('type') || '').toLowerCase();
    if (type === 'checkbox') { var old = input.checked; input.checked = !old; return function (ok) { if (!ok) input.checked = old; else changed(input); }; }
    if (type === 'radio') {
      if (input.checked) return null;
      var prev = input.form ? Array.from(input.form.elements) : Array.from(D.querySelectorAll('input[type=radio]'));
      prev = prev.filter(function (x) { return x !== input && x.type === 'radio' && x.name === input.name && x.checked; })[0];
      input.checked = true;
      return function (ok) { if (!ok) { input.checked = false; if (prev) prev.checked = true; } else changed(input); };
    }
    return null;
  }
  function changed(input) {
    trustedFlag = true;
    try {
      dispatch(input, new G.InputEvent('input', { bubbles: true, composed: true }));
      dispatch(input, new Event('change', { bubbles: true }));
    } finally { trustedFlag = false; }
  }
  def(G.HTMLElement.prototype, 'click', function () {
    if (this.disabled) return;
    var post = preActivate(this);
    var e = new MouseEvent('click', { bubbles: true, cancelable: true, composed: true, view: G, detail: 1 });
    var ok = dispatch(this, e);
    if (post) post(ok);
    if (ok) activate(this, e, false);
  });

  // --------------------------------------- outros stubs do documento
  function Range() {
    this.startContainer = D; this.startOffset = 0; this.endContainer = D; this.endOffset = 0; this.collapsed = true;
  }
  methods(Range.prototype, {
    setStart: function (n, o) { this.startContainer = n; this.startOffset = o; },
    setEnd: function (n, o) { this.endContainer = n; this.endOffset = o; this.collapsed = false; },
    setStartBefore: function (n) { this.startContainer = n.parentNode; }, setStartAfter: function (n) { this.startContainer = n.parentNode; },
    setEndBefore: function (n) { this.endContainer = n.parentNode; }, setEndAfter: function (n) { this.endContainer = n.parentNode; },
    selectNode: function (n) { this.startContainer = this.endContainer = n.parentNode; },
    selectNodeContents: function (n) { this.startContainer = this.endContainer = n; this.startOffset = 0; this.endOffset = n.childNodes ? n.childNodes.length : 0; },
    collapse: function () { this.collapsed = true; },
    cloneRange: function () { var r = new Range(); for (var k in this) if (Object.prototype.hasOwnProperty.call(this, k)) r[k] = this[k]; return r; },
    detach: function () {},
    deleteContents: function () {},
    getBoundingClientRect: function () { return new DOMRect(); },
    getClientRects: function () { return []; },
    createContextualFragment: function (html) {
      var t = D.createElement('template');
      t.innerHTML = html;
      var f = D.createDocumentFragment();
      while (t.firstChild) f.appendChild(t.firstChild);
      return f;
    },
    toString: function () { return ''; }
  });
  getter(Range.prototype, 'commonAncestorContainer', function () { return this.startContainer; });
  G.Range = Range;
  var selection = {
    anchorNode: null, focusNode: null, anchorOffset: 0, focusOffset: 0,
    removeAllRanges: function () { N.clearSelection(); }, addRange: function () {}, getRangeAt: function () { return new Range(); },
    collapse: function () { N.clearSelection(); }, collapseToEnd: function () { N.clearSelection(); }, collapseToStart: function () { N.clearSelection(); }, extend: function () {},
    selectAllChildren: function () {}, empty: function () { N.clearSelection(); }, containsNode: function () { return false; },
    toString: function () { return N.getSelectionText(); }
  };
  getter(selection, 'rangeCount', function () { return N.getSelectionText().length > 0 ? 1 : 0; });
  getter(selection, 'isCollapsed', function () { return N.getSelectionText().length === 0; });
  getter(selection, 'type', function () { return N.getSelectionText().length > 0 ? 'Range' : 'None'; });
  var NodeFilter = { FILTER_ACCEPT: 1, FILTER_REJECT: 2, FILTER_SKIP: 3, SHOW_ALL: 0xFFFFFFFF, SHOW_ELEMENT: 1, SHOW_ATTRIBUTE: 2, SHOW_TEXT: 4, SHOW_CDATA_SECTION: 8, SHOW_PROCESSING_INSTRUCTION: 64, SHOW_COMMENT: 128, SHOW_DOCUMENT: 256, SHOW_DOCUMENT_TYPE: 512, SHOW_DOCUMENT_FRAGMENT: 1024 };
  G.NodeFilter = NodeFilter;
  function walker(root, what, filter) {
    what = what === undefined ? 0xFFFFFFFF : what >>> 0;
    function accept(n) {
      if (!(what & (1 << (n.nodeType - 1)))) return 3;
      if (!filter) return 1;
      return typeof filter === 'function' ? filter(n) : filter.acceptNode(n);
    }
    function next(n, skipKids) {
      if (!skipKids && n.firstChild) return n.firstChild;
      while (n && n !== root) {
        if (n.nextSibling) return n.nextSibling;
        n = n.parentNode;
      }
      return null;
    }
    var w = {
      root: root, whatToShow: what, filter: filter || null, currentNode: root,
      nextNode: function () {
        var n = this.currentNode;
        for (;;) {
          n = next(n, false);
          if (!n) return null;
          var r = accept(n);
          if (r === 1) { this.currentNode = n; return n; }
          if (r === 2) { var s = next(n, true); if (!s) return null; n = s; var r2 = accept(n); if (r2 === 1) { this.currentNode = n; return n; } }
        }
      },
      previousNode: function () { return null; },
      parentNode: function () { var p = this.currentNode.parentNode; if (p && p !== root.parentNode) { this.currentNode = p; return p; } return null; },
      firstChild: function () { var c = this.currentNode.firstChild; while (c && accept(c) !== 1) c = c.nextSibling; if (c) this.currentNode = c; return c || null; },
      nextSibling: function () { var c = this.currentNode.nextSibling; while (c && accept(c) !== 1) c = c.nextSibling; if (c) this.currentNode = c; return c || null; },
      lastChild: function () { var c = this.currentNode.lastChild; while (c && accept(c) !== 1) c = c.previousSibling; if (c) this.currentNode = c; return c || null; },
      previousSibling: function () { var c = this.currentNode.previousSibling; while (c && accept(c) !== 1) c = c.previousSibling; if (c) this.currentNode = c; return c || null; },
      referenceNode: root, pointerBeforeReferenceNode: true, detach: function () {}
    };
    return w;
  }
  var fonts = {
    status: 'loaded', size: 0, onloading: null, onloadingdone: null, onloadingerror: null,
    check: function () { return true; },
    load: function () { return resolved([]); },
    add: function () {}, delete: function () { return false; }, clear: function () {}, has: function () { return false; },
    forEach: function () {}, values: function () { return [][G.Symbol.iterator](); },
    addEventListener: function () {}, removeEventListener: function () {}
  };
  fonts.keys = fonts.values;
  fonts.entries = function () { return [][G.Symbol.iterator](); };
  fonts[G.Symbol.iterator] = fonts.values;
  fonts.ready = resolved(fonts);
  function FontFace(family, src, desc) {
    this.family = family; this.status = 'loaded'; this.style = desc && desc.style || 'normal'; this.weight = desc && desc.weight || 'normal'; this.display = 'auto';
    this.loaded = resolved(this);
  }
  FontFace.prototype.load = function () { return resolved(this); };
  G.FontFace = FontFace;
  // Tipos de <script> que o Rush executa ou entende.
  if (G.HTMLScriptElement) methods(G.HTMLScriptElement, {
    supports: function (type) { var t = String(type); return t === 'classic' || t === 'module' || t === 'importmap'; }
  });
  var DP = G.Document.prototype;
  methods(DP, {
    createEvent: function (t) {
      var name = String(t).replace(/s$/, '');
      var C = G[name] || (name === 'HTMLEvent' ? Event : null) || (name === 'UIEvent' ? UIEvent : null);
      if (!C) throw new DOMException("Failed to execute 'createEvent' on 'Document': The provided event type ('" + t + "') is invalid.", 'NotSupportedError');
      var e = new C('');
      ev(e).init = false;
      return e;
    },
    createRange: function () { return new Range(); },
    createTreeWalker: walker,
    createNodeIterator: function (root, what, filter) { var w = walker(root, what, filter); var first = true; return { nextNode: function () { if (first) { first = false; if (root.nodeType === 1 || root.nodeType === 9) return root; } return w.nextNode(); }, previousNode: function () { return null; }, detach: function () {} }; },
    getSelection: function () { return selection; },
    elementFromPoint: function (x, y) {
      if (typeof x !== 'number' || typeof y !== 'number' || !isFinite(x) || !isFinite(y)) return null;
      if (x < 0 || y < 0 || x >= G.innerWidth || y >= G.innerHeight) return null;
      return N.hit(x, y);
    },
    elementsFromPoint: function (x, y) {
      if (typeof x !== 'number' || typeof y !== 'number' || !isFinite(x) || !isFinite(y)) return [];
      if (x < 0 || y < 0 || x >= G.innerWidth || y >= G.innerHeight) return [];
      return N.hits(x, y);
    },
    caretRangeFromPoint: function () { return null; },
    exitFullscreen: function () { return resolved(undefined); },
    exitPointerLock: function () {},
    hasStorageAccess: function () { return resolved(true); },
    requestStorageAccess: function () { return resolved(undefined); },
    getAnimations: function () { return []; },
    createAttribute: function (n) { return { name: String(n).toLowerCase(), value: '', specified: true }; },
    createProcessingInstruction: function () { return D.createComment(''); },
    createCDATASection: function (t) { return D.createTextNode(t); }
  });
  function subDocTagList(root, tag) {
    var list = Array.prototype.slice.call(root.getElementsByTagName(tag));
    var t = String(tag || '').toLowerCase();
    if (t === '*' || t === root.localName) list.unshift(root);
    return list;
  }
  function makeSubDocument(title, htmlSrc) {
    var doc = Object.create(D);
    var root = D.createElement('html');
    var head = D.createElement('head');
    var body = D.createElement('body');
    root.appendChild(head);
    root.appendChild(body);
    if (title !== undefined && title !== null) {
      var t = D.createElement('title');
      t.textContent = String(title);
      head.appendChild(t);
    }
    if (htmlSrc !== undefined && htmlSrc !== null) {
      var s = String(htmlSrc);
      var bm = /<body[^>]*>([\s\S]*?)<\/body>/i.exec(s);
      var hm = /<head[^>]*>([\s\S]*?)<\/head>/i.exec(s);
      if (hm) head.innerHTML = hm[1];
      if (bm) {
        body.innerHTML = bm[1];
      } else {
        body.innerHTML = s
          .replace(/<!doctype[^>]*>/i, '')
          .replace(/<\/?html[^>]*>/gi, '')
          .replace(/<head[^>]*>[\s\S]*?<\/head>/i, '');
      }
    }
    def(doc, '__subRoot', root);
    getter(doc, 'nodeType', function () { return 9; });
    getter(doc, 'documentElement', function () { return root; });
    getter(doc, 'head', function () { return root.querySelector('head') || head; });
    getter(doc, 'body', function () { return root.querySelector('body') || body; });
    getter(doc, 'title', function () {
      var h = root.querySelector('head') || head;
      var el = h.querySelector('title');
      return el ? el.textContent : '';
    }, function (v) {
      var h = root.querySelector('head') || head;
      var el = h.querySelector('title');
      if (!el) { el = D.createElement('title'); h.appendChild(el); }
      el.textContent = String(v);
    });
    def(doc, 'querySelector', function (sel) { return root.querySelector(sel); });
    def(doc, 'querySelectorAll', function (sel) { return root.querySelectorAll(sel); });
    def(doc, 'getElementsByTagName', function (t) { return subDocTagList(root, t); });
    def(doc, 'getElementsByClassName', function (c) { return root.getElementsByClassName(c); });
    def(doc, 'getElementById', function (id) {
      return root.querySelector('[id="' + String(id).replace(/"/g, '\\"') + '"]');
    });
    return doc;
  }
  // Permite `Document.prototype.<metodo>.call(subDoc, ...)` (DOMPurify, iframes, DOMParser)
  // sem lançar `Illegal invocation` nos métodos nativos.
  (function () {
    var origByTag = DP.getElementsByTagName;
    if (origByTag) def(DP, 'getElementsByTagName', function (t) {
      if (this && this.__subRoot) return subDocTagList(this.__subRoot, t);
      return origByTag.apply(this, arguments);
    });
    var origByClass = DP.getElementsByClassName;
    if (origByClass) def(DP, 'getElementsByClassName', function (c) {
      if (this && this.__subRoot) return this.__subRoot.getElementsByClassName(c);
      return origByClass.apply(this, arguments);
    });
    var origQS = DP.querySelector;
    if (origQS) def(DP, 'querySelector', function (s) {
      if (this && this.__subRoot) return this.__subRoot.querySelector(s);
      return origQS.apply(this, arguments);
    });
    var origQSA = DP.querySelectorAll;
    if (origQSA) def(DP, 'querySelectorAll', function (s) {
      if (this && this.__subRoot) return this.__subRoot.querySelectorAll(s);
      return origQSA.apply(this, arguments);
    });
    var origById = DP.getElementById;
    if (origById) def(DP, 'getElementById', function (id) {
      if (this && this.__subRoot) return this.__subRoot.querySelector('[id="' + String(id).replace(/"/g, '\\"') + '"]');
      return origById.apply(this, arguments);
    });
    ['createElement', 'createElementNS', 'createTextNode', 'createComment', 'createDocumentFragment', 'importNode', 'adoptNode'].forEach(function (name) {
      var orig = DP[name];
      if (!orig) return;
      def(DP, name, function () {
        var target = (this && this.__subRoot) ? D : this;
        return orig.apply(target, arguments);
      });
    });
  })();
  // Propriedades de tabela (HTMLTableElement / Section / Row) usadas por jQuery e Wikipédia.
  if (G.HTMLTableElement) {
    var TP = G.HTMLTableElement.prototype;
    function directChildrenByTag(el, tags) {
      var out = [];
      for (var c = el.firstElementChild; c; c = c.nextElementSibling) {
        if (tags.indexOf(c.localName) !== -1) out.push(c);
      }
      return out;
    }
    getter(TP, 'caption', function () { return directChildrenByTag(this, ['caption'])[0] || null; });
    getter(TP, 'tHead', function () { return directChildrenByTag(this, ['thead'])[0] || null; });
    getter(TP, 'tFoot', function () { return directChildrenByTag(this, ['tfoot'])[0] || null; });
    getter(TP, 'tBodies', function () { return directChildrenByTag(this, ['tbody']); });
    getter(TP, 'rows', function () {
      var out = [];
      var thead = directChildrenByTag(this, ['thead']);
      var bodies = directChildrenByTag(this, ['tbody', 'tr']);
      var tfoot = directChildrenByTag(this, ['tfoot']);
      thead.forEach(function (s) { out = out.concat(directChildrenByTag(s, ['tr'])); });
      bodies.forEach(function (s) {
        if (s.localName === 'tr') out.push(s);
        else out = out.concat(directChildrenByTag(s, ['tr']));
      });
      tfoot.forEach(function (s) { out = out.concat(directChildrenByTag(s, ['tr'])); });
      return out;
    });
  }
  if (G.HTMLTableSectionElement) {
    getter(G.HTMLTableSectionElement.prototype, 'rows', function () {
      var out = [];
      for (var c = this.firstElementChild; c; c = c.nextElementSibling) {
        if (c.localName === 'tr') out.push(c);
      }
      return out;
    });
  }
  if (G.HTMLTableRowElement) {
    var TRP = G.HTMLTableRowElement.prototype;
    getter(TRP, 'cells', function () {
      var out = [];
      for (var c = this.firstElementChild; c; c = c.nextElementSibling) {
        if (c.localName === 'td' || c.localName === 'th') out.push(c);
      }
      return out;
    });
    getter(TRP, 'sectionRowIndex', function () {
      var p = this.parentElement;
      if (!p) return -1;
      var i = 0;
      for (var c = p.firstElementChild; c; c = c.nextElementSibling) {
        if (c === this) return i;
        if (c.localName === 'tr') i++;
      }
      return -1;
    });
    getter(TRP, 'rowIndex', function () {
      var t = this.parentElement;
      if (t && t.localName !== 'table') t = t.parentElement;
      if (!t || t.localName !== 'table') return -1;
      return t.rows.indexOf(this);
    });
  }
  function DOMParser() {}
  methods(DOMParser.prototype, {
    parseFromString: function (str, type) {
      return makeSubDocument(undefined, str);
    }
  });
  G.DOMParser = DOMParser;
  var fullscreenEl = null;
  function setFullscreenEl(el) {
    fullscreenEl = el || null;
    N.setFullscreen(!!fullscreenEl);
    var ev = new Event('fullscreenchange', { bubbles: true });
    if (el) dispatch(el, ev);
    dispatch(D, new Event('fullscreenchange', { bubbles: false }));
    dispatch(D, new Event('webkitfullscreenchange', { bubbles: false }));
  }
  getter(DP, 'fullscreenElement', function () { return fullscreenEl; });
  getter(DP, 'webkitFullscreenElement', function () { return fullscreenEl; });
  getter(DP, 'fullscreenEnabled', function () { return true; });
  getter(DP, 'webkitFullscreenEnabled', function () { return true; });
  def(DP, 'exitFullscreen', function () {
    if (fullscreenEl) setFullscreenEl(null);
    return resolved(undefined);
  });
  def(DP, 'webkitExitFullscreen', function () { return D.exitFullscreen(); });
  var docProps = {
    defaultView: G, referrer: '', characterSet: 'UTF-8', charset: 'UTF-8', inputEncoding: 'UTF-8',
    contentType: 'text/html', designMode: 'off', hidden: false, visibilityState: 'visible',
    pointerLockElement: null, pictureInPictureElement: null,
    fonts: fonts, timeline: { currentTime: 0 }, wasDiscarded: false, prerendering: false, xmlVersion: null,
    implementation: {
      hasFeature: function () { return true; },
      createHTMLDocument: function (title) { return makeSubDocument(title, undefined); },
      createDocumentType: function (q, pub, sys) { return { nodeType: 10, name: String(q || ''), publicId: String(pub || ''), systemId: String(sys || '') }; },
      createDocument: function (ns, q) {
        var d = makeSubDocument(undefined, undefined);
        if (q) {
          while (d.documentElement.firstChild) d.documentElement.removeChild(d.documentElement.firstChild);
          d.documentElement.appendChild(D.createElement(String(q)));
        }
        return d;
      }
    }
  };
  Object.keys(docProps).forEach(function (k) { var v = docProps[k]; getter(DP, k, function () { return v; }); });
  getter(DP, 'domain', function () { return location.hostname; });
  getter(DP, 'lastModified', function () { return new Date().toLocaleString(); });
  getter(DP, 'scrollingElement', function () { return this.documentElement; });
  getter(DP, 'dir', function () { var h = this.documentElement; return h ? h.getAttribute('dir') || '' : ''; });
  getter(DP, 'embeds', function () { return []; });
  getter(DP, 'plugins', function () { return []; });
  // @dom:xpath@ (xpath.js: document.evaluate, XPathEvaluator; ver lib.rs)
  getter(DP, 'all', function () { return D.getElementsByTagName('*'); });

  // Web Animations API (WAAPI) dirigida por requestAnimationFrame.
  var waapiAnims = [];
  var waapiRaf = false;
  var WAAPI_COLORS = {
    transparent: [0, 0, 0, 0], black: [0, 0, 0, 1], white: [255, 255, 255, 1],
    red: [255, 0, 0, 1], green: [0, 128, 0, 1], blue: [0, 0, 255, 1],
    yellow: [255, 255, 0, 1], cyan: [0, 255, 255, 1], magenta: [255, 0, 255, 1],
    gray: [128, 128, 128, 1], grey: [128, 128, 128, 1], orange: [255, 165, 0, 1]
  };
  function parseColorStr(s) {
    s = String(s).trim().toLowerCase();
    if (WAAPI_COLORS[s]) return WAAPI_COLORS[s];
    var m = /^#([0-9a-f]{3,8})$/.exec(s);
    if (m) {
      var h = m[1];
      if (h.length === 3 || h.length === 4) {
        return [parseInt(h[0] + h[0], 16), parseInt(h[1] + h[1], 16), parseInt(h[2] + h[2], 16), h.length === 4 ? parseInt(h[3] + h[3], 16) / 255 : 1];
      }
      if (h.length === 6 || h.length === 8) {
        return [parseInt(h.slice(0, 2), 16), parseInt(h.slice(2, 4), 16), parseInt(h.slice(4, 6), 16), h.length === 8 ? parseInt(h.slice(6, 8), 16) / 255 : 1];
      }
    }
    m = /^rgba?\(\s*([^)]+)\)$/.exec(s);
    if (m) {
      var p = m[1].split(/[\s,/]+/).filter(Boolean).map(Number);
      if (p.length >= 3 && !isNaN(p[0]) && !isNaN(p[1]) && !isNaN(p[2])) {
        return [p[0], p[1], p[2], p.length >= 4 && !isNaN(p[3]) ? p[3] : 1];
      }
    }
    return null;
  }
  function parseNumUnit(v) {
    if (typeof v === 'number' && isFinite(v)) return [v, ''];
    var m = /^([+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?)([a-z%]*)$/i.exec(String(v).trim());
    return m ? [parseFloat(m[1]), m[2]] : null;
  }
  function parseTransformFns(s) {
    var out = [], re = /([a-zA-Z]+)\(([^)]*)\)/g, m;
    while ((m = re.exec(String(s))) !== null) {
      var args = m[2].split(',').map(function (x) { return parseNumUnit(x); });
      if (args.some(function (a) { return !a; })) return null;
      out.push({ fn: m[1], args: args });
    }
    return out.length ? out : null;
  }
  function lerpVal(a, b, t) {
    if (a === b) return t < 0.5 ? a : b;
    var na = parseNumUnit(a), nb = parseNumUnit(b);
    if (na && nb && (na[1] === nb[1] || na[0] === 0 || nb[0] === 0)) {
      var unit = na[1] || nb[1];
      var v = na[0] + (nb[0] - na[0]) * t;
      return unit ? (Math.round(v * 1000) / 1000) + unit : String(Math.round(v * 10000) / 10000);
    }
    var ca = parseColorStr(a), cb = parseColorStr(b);
    if (ca && cb) {
      var r = Math.round(ca[0] + (cb[0] - ca[0]) * t);
      var g = Math.round(ca[1] + (cb[1] - ca[1]) * t);
      var bl = Math.round(ca[2] + (cb[2] - ca[2]) * t);
      var al = Math.round((ca[3] + (cb[3] - ca[3]) * t) * 1000) / 1000;
      return 'rgba(' + r + ',' + g + ',' + bl + ',' + al + ')';
    }
    var ta = parseTransformFns(a), tb = parseTransformFns(b);
    if (ta && tb && ta.length === tb.length && ta.every(function (x, i) { return x.fn === tb[i].fn && x.args.length === tb[i].args.length; })) {
      return ta.map(function (x, i) {
        var vals = x.args.map(function (argA, j) {
          var argB = tb[i].args[j];
          var u = argA[1] || argB[1];
          var v = Math.round((argA[0] + (argB[0] - argA[0]) * t) * 1000) / 1000;
          return v + u;
        });
        return x.fn + '(' + vals.join(', ') + ')';
      }).join(' ');
    }
    return t < 0.5 ? a : b;
  }
  function cubicBezierAt(x1, y1, x2, y2, t) {
    if (t <= 0) return 0; if (t >= 1) return 1;
    var u = t;
    for (var i = 0; i < 6; i++) {
      var iu = 1 - u;
      var x = 3 * iu * iu * u * x1 + 3 * iu * u * u * x2 + u * u * u;
      var dx = 3 * iu * iu * x1 + 6 * iu * u * (x2 - x1) + 3 * u * u * (1 - x2);
      if (Math.abs(dx) < 1e-6) break;
      u = Math.max(0, Math.min(1, u - (x - t) / dx));
    }
    var iu = 1 - u;
    return 3 * iu * iu * u * y1 + 3 * iu * u * u * y2 + u * u * u;
  }
  function makeEasing(name) {
    var s = String(name || 'linear').trim().toLowerCase();
    if (s === 'linear') return function (t) { return t; };
    if (s === 'ease') return function (t) { return cubicBezierAt(0.25, 0.1, 0.25, 1, t); };
    if (s === 'ease-in') return function (t) { return cubicBezierAt(0.42, 0, 1, 1, t); };
    if (s === 'ease-out') return function (t) { return cubicBezierAt(0, 0, 0.58, 1, t); };
    if (s === 'ease-in-out') return function (t) { return cubicBezierAt(0.42, 0, 0.58, 1, t); };
    var m = /^cubic-bezier\(\s*([^)]+)\)$/.exec(s);
    if (m) {
      var p = m[1].split(',').map(Number);
      if (p.length === 4 && p.every(isFinite)) return function (t) { return cubicBezierAt(p[0], p[1], p[2], p[3], t); };
    }
    m = /^steps\(\s*(\d+)(?:\s*,\s*([^)]+))?\)$/.exec(s);
    if (m) {
      var n = Math.max(1, parseInt(m[1], 10));
      var start = m[2] && m[2].indexOf('start') >= 0;
      return function (t) { return Math.min(1, (Math.floor(t * n) + (start ? 1 : 0)) / n); };
    }
    return function (t) { return t; };
  }
  function normalizeKeyframes(kf) {
    var list = [];
    if (Array.isArray(kf)) {
      list = kf.map(function (o) { return Object.assign({}, o || {}); });
    } else if (kf && typeof kf === 'object') {
      var props = [], maxLen = 0;
      for (var k in kf) {
        if (k === 'offset' || k === 'easing' || k === 'composite') continue;
        var arr = Array.isArray(kf[k]) ? kf[k] : [kf[k]];
        props.push([k, arr]);
        if (arr.length > maxLen) maxLen = arr.length;
      }
      for (var i = 0; i < maxLen; i++) {
        var frame = {};
        props.forEach(function (p) { if (i < p[1].length) frame[p[0]] = p[1][i]; });
        list.push(frame);
      }
    }
    if (!list.length) return [];
    var n = list.length;
    for (var i = 0; i < n; i++) {
      if (list[i].offset === undefined || list[i].offset === null) {
        list[i].offset = n === 1 ? 1 : i / (n - 1);
      } else {
        list[i].offset = Number(list[i].offset);
      }
    }
    list.sort(function (a, b) { return a.offset - b.offset; });
    return list;
  }
  function sampleKeyframes(el, frames, progress) {
    if (!frames.length || !el.style) return;
    var props = Object.create(null);
    frames.forEach(function (f) {
      for (var k in f) if (k !== 'offset' && k !== 'easing' && k !== 'composite') props[k] = true;
    });
    for (var prop in props) {
      var pts = [];
      frames.forEach(function (f) { if (f[prop] !== undefined) pts.push({ offset: f.offset, val: f[prop] }); });
      if (!pts.length) continue;
      var val;
      if (progress <= pts[0].offset || pts.length === 1) val = pts[0].val;
      else if (progress >= pts[pts.length - 1].offset) val = pts[pts.length - 1].val;
      else {
        for (var i = 0; i < pts.length - 1; i++) {
          if (progress >= pts[i].offset && progress <= pts[i + 1].offset) {
            var span = pts[i + 1].offset - pts[i].offset;
            var localT = span > 0 ? (progress - pts[i].offset) / span : 1;
            val = lerpVal(pts[i].val, pts[i + 1].val, localT);
            break;
          }
        }
      }
      try { el.style[prop] = val; } catch (e) { /* nada */ }
    }
  }
  function tickWaapi(now) {
    waapiRaf = false;
    var next = [];
    for (var i = 0; i < waapiAnims.length; i++) {
      var a = waapiAnims[i];
      if (a.playState !== 'running') continue;
      if (a._start === null) a._start = now - a.currentTime / (a.playbackRate || 1);
      var elapsed = (now - a._start) * a.playbackRate;
      a.currentTime = elapsed;
      var activeDur = a._dur * a._iters;
      if (elapsed < a._delay) {
        if (a._fill === 'backwards' || a._fill === 'both') {
          var p0 = (a._dir === 'reverse' || a._dir === 'alternate-reverse') ? 1 : 0;
          sampleKeyframes(a._el, a._frames, a._ease(p0));
        }
        next.push(a);
        continue;
      }
      var activeTime = elapsed - a._delay;
      if (isFinite(activeDur) && activeTime >= activeDur) {
        var iterIdx = a._iters > 0 ? Math.max(0, Math.ceil(a._iters) - 1) : 0;
        var rev = a._dir === 'reverse' || (a._dir === 'alternate' && iterIdx % 2 === 1) || (a._dir === 'alternate-reverse' && iterIdx % 2 === 0);
        var endP = a._dur > 0 ? (rev ? 0 : 1) : 1;
        a.playState = 'finished';
        a.currentTime = a._delay + activeDur;
        if (a._fill === 'forwards' || a._fill === 'both') sampleKeyframes(a._el, a._frames, a._ease(endP));
        a._resolve(a);
        var ev = new Event('finish');
        if (typeof a.onfinish === 'function') callListener(a.onfinish, a, ev);
        dispatch(a, ev);
        continue;
      }
      var iter = a._dur > 0 ? Math.floor(activeTime / a._dur) : 0;
      var rawP = a._dur > 0 ? (activeTime % a._dur) / a._dur : 1;
      var rev = a._dir === 'reverse' || (a._dir === 'alternate' && iter % 2 === 1) || (a._dir === 'alternate-reverse' && iter % 2 === 0);
      var p = rev ? 1 - rawP : rawP;
      a._progress = a._ease(p);
      sampleKeyframes(a._el, a._frames, a._progress);
      next.push(a);
    }
    waapiAnims = next;
    if (waapiAnims.length && !waapiRaf) {
      waapiRaf = true;
      requestAnimationFrame(tickWaapi);
    }
  }
  function scheduleWaapi() {
    if (!waapiRaf && waapiAnims.length) {
      waapiRaf = true;
      requestAnimationFrame(tickWaapi);
    }
  }

  var ELP = G.Element.prototype;
  methods(ELP, {
    animate: function (keyframes, opts) {
      var el = this;
      var o = typeof opts === 'number' ? { duration: opts } : (opts && typeof opts === 'object' ? opts : {});
      var frames = normalizeKeyframes(keyframes);
      var dur = Math.max(0, Number(o.duration) || 0);
      var delay = Number(o.delay) || 0;
      var iters = o.iterations === undefined ? 1 : Math.max(0, Number(o.iterations));
      var dir = o.direction || 'normal';
      var fill = o.fill || 'none';
      var ease = makeEasing(o.easing);
      var a = Object.create(ETP);
      var resFn, rejFn, settled = false;
      a.finished = new Promise(function (res, rej) { resFn = res; rejFn = rej; });
      a.ready = resolved(a);
      a._el = el; a._frames = frames; a._dur = dur; a._delay = delay; a._iters = iters;
      a._dir = dir; a._fill = fill; a._ease = ease; a._start = N.now(); a._progress = 0;
      a._resolve = function (v) { if (!settled) { settled = true; resFn(v); } };
      a._reject = function (e) { if (!settled) { settled = true; rejFn(e); } };
      a.id = o.id ? String(o.id) : '';
      a.playState = 'running'; a.currentTime = 0; a.playbackRate = 1;
      a.onfinish = null; a.oncancel = null;
      a.effect = {
        getComputedTiming: function () { return { progress: a.playState === 'finished' ? 1 : a._progress, duration: dur, delay: delay, iterations: iters, fill: fill }; },
        getKeyframes: function () { return frames.slice(); },
        updateTiming: function (t) { if (t && t.duration !== undefined) a._dur = Math.max(0, Number(t.duration) || 0); }
      };
      a.cancel = function () {
        if (a.playState === 'idle') return;
        a.playState = 'idle';
        var idx = waapiAnims.indexOf(a);
        if (idx >= 0) waapiAnims.splice(idx, 1);
        a._reject(new DOMException('The user aborted a request.', 'AbortError'));
        setTimeout(function () {
          var e = new Event('cancel');
          if (typeof a.oncancel === 'function') callListener(a.oncancel, a, e);
          dispatch(a, e);
        }, 0);
      };
      a.finish = function () {
        if (a.playState === 'finished') return;
        a.playState = 'finished';
        var idx = waapiAnims.indexOf(a);
        if (idx >= 0) waapiAnims.splice(idx, 1);
        var activeDur = a._dur * a._iters;
        a.currentTime = isFinite(activeDur) ? a._delay + activeDur : a.currentTime;
        a._progress = 1;
        if (fill === 'forwards' || fill === 'both') sampleKeyframes(el, frames, 1);
        a._resolve(a);
        var e = new Event('finish');
        if (typeof a.onfinish === 'function') callListener(a.onfinish, a, e);
        dispatch(a, e);
      };
      a.pause = function () { if (a.playState === 'running') a.playState = 'paused'; };
      a.play = function () {
        if (a.playState === 'running') return;
        a.playState = 'running';
        a._start = N.now() - a.currentTime / (a.playbackRate || 1);
        if (waapiAnims.indexOf(a) < 0) waapiAnims.push(a);
        scheduleWaapi();
      };
      a.reverse = function () { a.playbackRate = -a.playbackRate; };
      a.commitStyles = function () { if (frames.length) sampleKeyframes(el, frames, a.playState === 'finished' ? 1 : a._progress); };
      a.persist = function () {};
      a.updatePlaybackRate = function (r) { a.playbackRate = Number(r) || 1; };
      if (dur === 0 && delay <= 0 && isFinite(iters)) {
        a.playState = 'finished';
        a._progress = 1;
        if (frames.length && (fill === 'forwards' || fill === 'both')) sampleKeyframes(el, frames, 1);
        a._resolve(a);
        setTimeout(function () { var e = new Event('finish'); if (typeof a.onfinish === 'function') callListener(a.onfinish, a, e); dispatch(a, e); }, 0);
      } else {
        if (delay <= 0 && frames.length) sampleKeyframes(el, frames, ease(0));
        waapiAnims.push(a);
        scheduleWaapi();
      }
      return a;
    },
    getAnimations: function () {
      var el = this;
      return waapiAnims.filter(function (a) { return a._el === el; });
    },
    attachInternals: function () { return { setFormValue: function () {}, setValidity: function () {}, states: { add: function () {}, delete: function () {}, has: function () { return false; } } }; },
    requestFullscreen: function () { setFullscreenEl(this); return resolved(undefined); },
    webkitRequestFullscreen: function () { return this.requestFullscreen(); },
    webkitRequestFullScreen: function () { return this.requestFullscreen(); },
    setPointerCapture: function (id) { (this.__pc || (this.__pc = {}))[id] = true; },
    releasePointerCapture: function (id) { if (this.__pc) delete this.__pc[id]; },
    hasPointerCapture: function (id) { return !!(this.__pc && this.__pc[id]); },
    requestPointerLock: function () {},
    checkVisibility: function () { return !!N.rect(this); },
    computedStyleMap: function () { return { get: function () { return null; } }; }
  });
  // @dom:canvas@
  function canvasDim(el, attr, defVal) {
    var v = el.getAttribute(attr);
    if (v === null) return defVal;
    var n = parseInt(v, 10);
    return isNaN(n) || n < 0 ? defVal : n;
  }
  getter(G.HTMLCanvasElement.prototype, 'width', function () {
    return canvasDim(this, 'width', 300);
  }, function (v) {
    var n = parseInt(v, 10);
    var w = isNaN(n) || n < 0 ? 300 : n;
    this.setAttribute('width', String(w));
    N.canvasResize(N.nodeId(this), w, canvasDim(this, 'height', 150));
  });
  getter(G.HTMLCanvasElement.prototype, 'height', function () {
    return canvasDim(this, 'height', 150);
  }, function (v) {
    var n = parseInt(v, 10);
    var h = isNaN(n) || n < 0 ? 150 : n;
    this.setAttribute('height', String(h));
    N.canvasResize(N.nodeId(this), canvasDim(this, 'width', 300), h);
  });
  methods(G.HTMLCanvasElement.prototype, {
    getContext: function (kind) {
      if (String(kind || '').toLowerCase() !== '2d') return null;
      if (!this.__ctx2d) {
        N.canvasInit(N.nodeId(this));
        def(this, '__ctx2d', new CanvasRenderingContext2D(this));
      }
      return this.__ctx2d;
    },
    toDataURL: function () { return N.canvasToDataUrl(N.nodeId(this)); },
    toBlob: function (cb, type) {
      var url = N.canvasToDataUrl(N.nodeId(this));
      var b64 = url.indexOf(',') >= 0 ? url.slice(url.indexOf(',') + 1) : '';
      var bin = atob(b64);
      var arr = new Uint8Array(bin.length);
      for (var i = 0; i < bin.length; i++) arr[i] = bin.charCodeAt(i);
      var blob = typeof Blob === 'function' ? new Blob([arr], { type: type || 'image/png' }) : null;
      setTimeout(function () { if (typeof cb === 'function') cb(blob); }, 0);
    },
    captureStream: function () { return null; },
    transferControlToOffscreen: function () { throw new DOMException('não suportado', 'NotSupportedError'); }
  });
  methods(G.HTMLMediaElement.prototype, {
    play: function () {
      N.mediaPlay(this);
      return resolved(undefined);
    }
  });
  // ------------------------------------------- Media Source Extensions
  // As classes ficam aqui (eventos, `updating`, validações); o demuxer, as
  // faixas armazenadas e o envio das amostras ao motor de mídia ficam no
  // lado nativo (`mse.rs`).
  function fireSimple(t, type) {
    var e = new Event(type);
    if (typeof t['on' + type] === 'function') callListener(t['on' + type], t, e);
    dispatch(t, e);
  }
  function TimeRanges(flat) { def(this, '_r', flat || []); }
  methods(TimeRanges.prototype, {
    start: function (i) {
      if (!(i >= 0 && i < this._r.length / 2)) throw new DOMException("Failed to execute 'start' on 'TimeRanges': The index provided (" + i + ") is greater than or equal to the maximum bound (" + this._r.length / 2 + ').', 'IndexSizeError');
      return this._r[2 * i];
    },
    end: function (i) {
      if (!(i >= 0 && i < this._r.length / 2)) throw new DOMException("Failed to execute 'end' on 'TimeRanges': The index provided (" + i + ") is greater than or equal to the maximum bound (" + this._r.length / 2 + ').', 'IndexSizeError');
      return this._r[2 * i + 1];
    }
  });
  getter(TimeRanges.prototype, 'length', function () { return this._r.length / 2; });
  Object.defineProperty(TimeRanges.prototype, Symbol.toStringTag, { value: 'TimeRanges', configurable: true });
  G.TimeRanges = TimeRanges;

  function SourceBufferList() { def(this, '_a', []); }
  SourceBufferList.prototype = Object.create(ETP);
  getter(SourceBufferList.prototype, 'length', function () { return this._a.length; });
  methods(SourceBufferList.prototype, {
    constructor: SourceBufferList,
    _sync: function () {
      for (var i = 0; i < this._a.length + 8; i++) {
        if (i < this._a.length) def(this, i, this._a[i]); else delete this[i];
      }
    },
    _add: function (sb) { this._a.push(sb); this._sync(); fireSimple(this, 'addsourcebuffer'); },
    _remove: function (sb) {
      var i = this._a.indexOf(sb);
      if (i < 0) return;
      this._a.splice(i, 1);
      this._sync();
      fireSimple(this, 'removesourcebuffer');
    }
  });
  SourceBufferList.prototype[Symbol.iterator] = function () { return this._a.slice()[Symbol.iterator](); };
  G.SourceBufferList = SourceBufferList;

  function SourceBuffer(ms, id, type) {
    def(this, '_ms', ms);
    def(this, '_id', id);
    def(this, '_type', type);
    def(this, '_removed', false);
    def(this, '_ts', 0);
    def(this, '_job', 0);
    this.mode = 'segments';
    this.updating = false;
    this.appendWindowStart = 0;
    this.appendWindowEnd = Infinity;
    this.onupdatestart = null;
    this.onupdate = null;
    this.onupdateend = null;
    this.onerror = null;
    this.onabort = null;
  }
  SourceBuffer.prototype = Object.create(ETP);
  getter(SourceBuffer.prototype, 'buffered', function () {
    if (this._removed) throw new DOMException("Failed to read the 'buffered' property from 'SourceBuffer': This SourceBuffer has been removed from the parent media source.", 'InvalidStateError');
    return new TimeRanges(N.sbBuffered(this._id));
  });
  getter(SourceBuffer.prototype, 'timestampOffset', function () { return this._ts; }, function (v) {
    v = Number(v);
    if (this._removed || this.updating) throw new DOMException("Failed to set the 'timestampOffset' property on 'SourceBuffer': This SourceBuffer is still processing an 'appendBuffer' or 'remove' operation.", 'InvalidStateError');
    this._ms._reopen();
    def(this, '_ts', v);
  });
  function sbCheck(sb, what) {
    if (sb._removed) throw new DOMException("Failed to execute '" + what + "' on 'SourceBuffer': This SourceBuffer has been removed from the parent media source.", 'InvalidStateError');
    if (sb.updating) throw new DOMException("Failed to execute '" + what + "' on 'SourceBuffer': This SourceBuffer is still processing an 'appendBuffer' or 'remove' operation.", 'InvalidStateError');
  }
  methods(SourceBuffer.prototype, {
    constructor: SourceBuffer,
    appendBuffer: function (data) {
      sbCheck(this, 'appendBuffer');
      if (!data || (data.byteLength === undefined)) throw new TypeError("Failed to execute 'appendBuffer' on 'SourceBuffer': The provided value is not of type '(ArrayBuffer or ArrayBufferView)'.");
      this._ms._reopen();
      // Os bytes são copiados (e analisados) agora; os eventos vêm numa
      // tarefa, como no navegador.
      var r = N.sbAppend(this._id, data, this._ts, this.appendWindowStart, this.appendWindowEnd);
      this.updating = true;
      var self = this;
      var job = this._job + 1;
      def(this, '_job', job);
      N.postTask(function () {
        if (self._job !== job || !self.updating) return;
        fireSimple(self, 'updatestart');
        self.updating = false;
        if (r[0] !== null) {
          fireSimple(self, 'error');
          fireSimple(self, 'updateend');
          if (self._ms.readyState === 'open') self._ms.endOfStream('decode');
          return;
        }
        fireSimple(self, 'update');
        fireSimple(self, 'updateend');
      });
    },
    remove: function (start, end) {
      sbCheck(this, 'remove');
      start = Number(start); end = Number(end);
      var dur = this._ms.duration;
      if (!(start >= 0) || (dur === dur && start > dur) || !(end > start)) throw new TypeError("Failed to execute 'remove' on 'SourceBuffer': The start provided (" + start + ') is outside the range (0, ' + dur + ').');
      this._ms._reopen();
      this.updating = true;
      var self = this;
      var job = this._job + 1;
      def(this, '_job', job);
      N.postTask(function () {
        if (self._job !== job || !self.updating) return;
        fireSimple(self, 'updatestart');
        N.sbRemove(self._id, start, end);
        self.updating = false;
        fireSimple(self, 'update');
        fireSimple(self, 'updateend');
      });
    },
    abort: function () {
      if (this._removed || this._ms.readyState !== 'open') throw new DOMException("Failed to execute 'abort' on 'SourceBuffer': The parent media source's readyState is not 'open'.", 'InvalidStateError');
      var was = this.updating;
      N.sbAbort(this._id);
      def(this, '_job', this._job + 1);
      this.updating = false;
      this.appendWindowStart = 0;
      this.appendWindowEnd = Infinity;
      if (was) { fireSimple(this, 'abort'); fireSimple(this, 'updateend'); }
    },
    changeType: function (type) {
      sbCheck(this, 'changeType');
      type = String(type);
      if (!type) throw new TypeError("Failed to execute 'changeType' on 'SourceBuffer': The type provided is empty.");
      if (!N.mseSupported(type)) throw new DOMException("Failed to execute 'changeType' on 'SourceBuffer': The type provided ('" + type + "') is not supported.", 'NotSupportedError');
      N.sbChangeType(this._id, type);
      def(this, '_type', type);
    }
  });
  Object.defineProperty(SourceBuffer.prototype, Symbol.toStringTag, { value: 'SourceBuffer', configurable: true });
  G.SourceBuffer = SourceBuffer;

  function MediaSource() {
    def(this, '_el', -1);
    def(this, '_st', 'closed');
    def(this, '_dur', NaN);
    def(this, '_url', null);
    def(this, 'sourceBuffers', new SourceBufferList());
    def(this, 'activeSourceBuffers', new SourceBufferList());
    this.onsourceopen = null;
    this.onsourceended = null;
    this.onsourceclose = null;
  }
  MediaSource.prototype = Object.create(ETP);
  getter(MediaSource.prototype, 'readyState', function () { return this._st; });
  getter(MediaSource.prototype, 'duration', function () { return this._st === 'closed' ? NaN : this._dur; }, function (v) {
    v = Number(v);
    if (v !== v || v < 0) throw new TypeError("Failed to set the 'duration' property on 'MediaSource': The value provided (" + v + ') is negative or NaN.');
    if (this._st !== 'open') throw new DOMException("Failed to set the 'duration' property on 'MediaSource': The MediaSource's readyState is not 'open'.", 'InvalidStateError');
    for (var i = 0; i < this.sourceBuffers._a.length; i++) {
      if (this.sourceBuffers._a[i].updating) throw new DOMException("Failed to set the 'duration' property on 'MediaSource': The 'updating' attribute is true on one or more of this MediaSource's SourceBuffers.", 'InvalidStateError');
    }
    def(this, '_dur', v);
    N.mseDuration(this._el, v);
  });
  getter(MediaSource.prototype, 'handle', function () { return null; });
  methods(MediaSource.prototype, {
    constructor: MediaSource,
    addSourceBuffer: function (type) {
      type = String(type === undefined ? '' : type);
      if (!type) throw new TypeError("Failed to execute 'addSourceBuffer' on 'MediaSource': The type provided is empty.");
      if (!N.mseSupported(type)) throw new DOMException("Failed to execute 'addSourceBuffer' on 'MediaSource': The type provided ('" + type + "') is unsupported.", 'NotSupportedError');
      if (this._st !== 'open') throw new DOMException("Failed to execute 'addSourceBuffer' on 'MediaSource': The MediaSource's readyState is not 'open'.", 'InvalidStateError');
      var sb = new SourceBuffer(this, N.sbCreate(this._el, type), type);
      this.sourceBuffers._add(sb);
      this.activeSourceBuffers._add(sb);
      return sb;
    },
    removeSourceBuffer: function (sb) {
      if (!(sb instanceof SourceBuffer) || this.sourceBuffers._a.indexOf(sb) < 0) throw new DOMException("Failed to execute 'removeSourceBuffer' on 'MediaSource': The SourceBuffer provided is not contained in this MediaSource.", 'NotFoundError');
      if (sb.updating) {
        def(sb, '_job', sb._job + 1);
        sb.updating = false;
        fireSimple(sb, 'abort');
        fireSimple(sb, 'updateend');
      }
      N.sbDelete(sb._id);
      def(sb, '_removed', true);
      this.activeSourceBuffers._remove(sb);
      this.sourceBuffers._remove(sb);
    },
    endOfStream: function (error) {
      if (this._st !== 'open') throw new DOMException("Failed to execute 'endOfStream' on 'MediaSource': The MediaSource's readyState is not 'open'.", 'InvalidStateError');
      for (var i = 0; i < this.sourceBuffers._a.length; i++) {
        if (this.sourceBuffers._a[i].updating) throw new DOMException("Failed to execute 'endOfStream' on 'MediaSource': The 'updating' attribute is true on one or more of this MediaSource's SourceBuffers.", 'InvalidStateError');
      }
      def(this, '_st', 'ended');
      N.mseEnd(this._el, true);
      var self = this;
      N.postTask(function () { fireSimple(self, 'sourceended'); });
    },
    setLiveSeekableRange: function () {
      if (this._st !== 'open') throw new DOMException("Failed to execute 'setLiveSeekableRange' on 'MediaSource': The MediaSource's readyState is not 'open'.", 'InvalidStateError');
    },
    clearLiveSeekableRange: function () {},
    // `appendBuffer`/`remove`/`timestampOffset` depois de `endOfStream()`
    // reabrem a fonte.
    _reopen: function () {
      if (this._st !== 'ended') return;
      def(this, '_st', 'open');
      N.mseEnd(this._el, false);
      var self = this;
      N.postTask(function () { fireSimple(self, 'sourceopen'); });
    },
    // Chamado pelo nativo: `el` ≥ 0 ao ligar a um elemento, -1 ao soltar.
    _attach: function (el) {
      var self = this;
      if (el >= 0) {
        def(this, '_el', el);
        def(this, '_st', 'open');
        fireSimple(self, 'sourceopen');
        return;
      }
      def(this, '_el', -1);
      def(this, '_st', 'closed');
      def(this, '_dur', NaN);
      var all = this.sourceBuffers._a.slice();
      for (var i = 0; i < all.length; i++) {
        def(all[i], '_removed', true);
        this.activeSourceBuffers._remove(all[i]);
        this.sourceBuffers._remove(all[i]);
      }
      fireSimple(self, 'sourceclose');
    }
  });
  MediaSource.isTypeSupported = function (type) { return N.mseSupported(String(type)); };
  MediaSource.canConstructInDedicatedWorker = false;
  Object.defineProperty(MediaSource.prototype, Symbol.toStringTag, { value: 'MediaSource', configurable: true });
  G.MediaSource = MediaSource;
  G.WebKitMediaSource = undefined;

  var urlCreate = URL.createObjectURL;
  var urlRevoke = URL.revokeObjectURL;
  URL.createObjectURL = function (b) {
    if (b instanceof MediaSource) {
      var id = 'blob:' + location.origin + '/' + G.crypto.randomUUID();
      N.mseRegister(id, function (el) { b._attach(el); });
      def(b, '_url', id);
      return id;
    }
    return urlCreate(b);
  };
  URL.revokeObjectURL = function (u) {
    N.mseRevoke(String(u));
    return urlRevoke(u);
  };

  // HTMLMediaElement: o que o MSE e os players (YouTube) consultam.
  var MP = G.HTMLMediaElement.prototype;
  [['NETWORK_EMPTY', 0], ['NETWORK_IDLE', 1], ['NETWORK_LOADING', 2], ['NETWORK_NO_SOURCE', 3],
    ['HAVE_NOTHING', 0], ['HAVE_METADATA', 1], ['HAVE_CURRENT_DATA', 2], ['HAVE_FUTURE_DATA', 3], ['HAVE_ENOUGH_DATA', 4]].forEach(function (c) {
    Object.defineProperty(G.HTMLMediaElement, c[0], { value: c[1] });
    Object.defineProperty(MP, c[0], { value: c[1] });
  });
  getter(MP, 'buffered', function () { return new TimeRanges(N.mediaBuffered(this)); });
  getter(MP, 'seekable', function () {
    var d = this.duration;
    if (d === Infinity) { var b = this.buffered; return new TimeRanges(b.length ? [b.start(0), b.end(b.length - 1)] : []); }
    return new TimeRanges(d === d && d > 0 ? [0, d] : []);
  });
  getter(MP, 'played', function () { return new TimeRanges(this.currentTime > 0 ? [0, this.currentTime] : []); });
  getter(MP, 'networkState', function () { return this.currentSrc ? (this.readyState >= 4 ? 1 : 2) : 0; });
  getter(MP, 'currentSrc', function () { var s = this.getAttribute('src'); return s ? this.src : ''; });
  getter(MP, 'error', function () { return this.__err || null; });
  getter(MP, 'playbackRate', function () { return this.__rate === undefined ? 1 : this.__rate; }, function (v) {
    v = Number(v);
    if (!isFinite(v) || v <= 0) return;
    if (v === this.playbackRate) return;
    this.__rate = v;
    try { N.mediaSetRate(this, v); } catch (e) {}
    var self = this;
    N.postTask(function () { self.dispatchEvent(new Event('ratechange')); });
  });
  getter(MP, 'defaultPlaybackRate', function () { return this.__drate === undefined ? 1 : this.__drate; }, function (v) { this.__drate = Number(v); });
  getter(MP, 'preservesPitch', function () { return this.__pitch !== false; }, function (v) { this.__pitch = !!v; });
  getter(MP, 'srcObject', function () { return this.__srcObj || null; }, function (v) {
    this.__srcObj = v || null;
    if (v instanceof MediaSource) { this.src = v._url || URL.createObjectURL(v); return; }
    if (!v) { this.removeAttribute('src'); this.load(); }
  });
  getter(MP, 'mediaKeys', function () { return null; });
  getter(MP, 'sinkId', function () { return ''; });
  getter(MP, 'disableRemotePlayback', function () { return !!this.__drp; }, function (v) { this.__drp = !!v; });
  getter(MP, 'remote', function () {
    return this.__remote || (this.__remote = Object.assign(Object.create(ETP), {
      state: 'disconnected',
      watchAvailability: function () { return rejected(new DOMException('Not supported', 'NotSupportedError')); },
      cancelWatchAvailability: function () { return resolved(undefined); },
      prompt: function () { return rejected(new DOMException('Not supported', 'NotSupportedError')); }
    }));
  });
  function trackList() {
    var l = Object.create(ETP);
    def(l, '_a', []);
    getter(l, 'length', function () { return l._a.length; });
    l.getTrackById = function (id) { for (var i = 0; i < l._a.length; i++) if (l._a[i].id === id) return l._a[i]; return null; };
    l.onaddtrack = null; l.onremovetrack = null; l.onchange = null;
    l[Symbol.iterator] = function () { return l._a.slice()[Symbol.iterator](); };
    return l;
  }
  function VTTCue(startTime, endTime, text) {
    this.id = '';
    this.startTime = Number(startTime) || 0;
    this.endTime = Number(endTime) || 0;
    this.text = String(text === undefined ? '' : text);
    this.pauseOnExit = false;
    this.vertical = '';
    this.snapToLines = true;
    this.line = 'auto';
    this.lineAlign = 'start';
    this.position = 'auto';
    this.positionAlign = 'auto';
    this.size = 100;
    this.align = 'center';
  }
  VTTCue.prototype.getCueAsHTML = function () {
    var f = D.createDocumentFragment();
    f.appendChild(D.createTextNode(this.text));
    return f;
  };
  G.VTTCue = VTTCue;
  getter(MP, 'textTracks', function () { return this.__tt || (this.__tt = trackList()); });
  methods(MP, {
    addTextTrack: function (kind, label, language) {
      var mediaEl = this;
      var t = Object.create(ETP);
      t.kind = String(kind || 'subtitles'); t.label = String(label || ''); t.language = String(language || '');
      t.id = ''; t.mode = 'hidden'; t.inBandMetadataTrackDispatchType = '';
      t.cues = []; t.oncuechange = null;
      getter(t, 'activeCues', function () {
        if (t.mode === 'disabled') return [];
        var now = Number(mediaEl.currentTime) || 0;
        return t.cues.filter(function (c) { return c && c.startTime <= now && now <= c.endTime; });
      });
      t.addCue = function (c) { t.cues.push(c); };
      t.removeCue = function (c) { var i = t.cues.indexOf(c); if (i >= 0) t.cues.splice(i, 1); };
      var l = this.textTracks;
      l._a.push(t); l[l._a.length - 1] = t;
      return t;
    },
    setMediaKeys: function () { return resolved(undefined); },
    setSinkId: function () { return resolved(undefined); },
    fastSeek: function (t) { this.currentTime = t; },
    captureStream: function () { return null; }
  });
  var VP = G.HTMLVideoElement.prototype;
  methods(VP, {
    getVideoPlaybackQuality: function () {
      var n = Math.floor((this.currentTime || 0) * 30);
      return { creationTime: performance.now(), totalVideoFrames: n, droppedVideoFrames: 0, corruptedVideoFrames: 0, totalFrameDelay: 0 };
    },
    requestVideoFrameCallback: function (cb) {
      var v = this;
      return requestAnimationFrame(function (now) {
        cb(now, { presentationTime: now, expectedDisplayTime: now, width: v.videoWidth, height: v.videoHeight, mediaTime: v.currentTime, presentedFrames: Math.floor(v.currentTime * 30), processingDuration: 0 });
      });
    },
    cancelVideoFrameCallback: function (id) { cancelAnimationFrame(id); },
    requestPictureInPicture: function () { return rejected(new DOMException('Not supported', 'NotSupportedError')); }
  });
  getter(VP, 'webkitDecodedFrameCount', function () { return Math.floor((this.currentTime || 0) * 30); });
  getter(VP, 'webkitDroppedFrameCount', function () { return 0; });
  getter(VP, 'disablePictureInPicture', function () { return !!this.__dpip; }, function (v) { this.__dpip = !!v; });

  getter(G.HTMLIFrameElement.prototype, 'srcdoc', function () { return this.getAttribute('srcdoc') || ''; }, function (v) {
    var html = String(v);
    this.setAttribute('srcdoc', html);
    this.__idoc = null;
    N.iframeSetHtml(this, html);
  });
  getter(G.HTMLIFrameElement.prototype, 'contentDocument', function () {
    if (!this.__idoc) {
      var html = this.getAttribute('srcdoc') || '<!doctype html><html><head></head><body></body></html>';
      this.__idoc = new G.DOMParser().parseFromString(html, 'text/html');
      var fr = this;
      try { Object.defineProperty(this.__idoc, 'defaultView', { get: function () { return fr.contentWindow; }, configurable: true }); } catch (e) {}
    }
    return this.__idoc;
  });
  // `window` de iframe. Mesma origem (about:blank, srcdoc, URL do próprio
  // site): um realm novo, com `Object`, `Array`, `Function`... próprios
  // (`iframe.contentWindow.Array !== Array`, como no Chrome e no Firefox), e
  // as APIs da web emprestadas do `window` de cima. Outra origem: só a
  // superfície que o navegador expõe entre origens (postMessage, parent...).
  var WEB_GLOBALS = null; // nomes do window ao fim do prelúdio
  var FRAME_OWN = { window: 1, self: 1, frames: 1, globalThis: 1, top: 1, parent: 1, opener: 1,
    frameElement: 1, document: 1, location: 1, length: 1, name: 1, closed: 1, onmessage: 1,
    postMessage: 1, addEventListener: 1, removeEventListener: 1, dispatchEvent: 1 };
  function framePostMessage(w) {
    return function (data, targetOrigin) {
      var origin = location.origin || '';
      if (targetOrigin && targetOrigin !== '*' && targetOrigin !== '/' && targetOrigin !== origin) return;
      var cloned = clone(data, hasMap ? new Map() : null);
      setTimeout(function () {
        trustedFlag = true;
        var e;
        try { e = new G.MessageEvent('message', { data: cloned, origin: origin, source: G }); } finally { trustedFlag = false; }
        if (typeof w.onmessage === 'function') callListener(w.onmessage, w, e);
        dispatch(w, e);
      }, 0);
    };
  }
  function frameSameOrigin(fr) {
    var src = fr.getAttribute('src');
    if (src == null || src === '' || fr.hasAttribute('srcdoc')) return true;
    src = String(src).trim();
    if (/^(about:|javascript:)/i.test(src)) return true;
    try { return new URL(src, location.href).origin === location.origin; } catch (e) { return true; }
  }
  function frameWindow(fr, same) {
    var w = same ? N.newRealm() : null;
    if (!w) {
      // Outra origem (ou sem realm livre): objeto opaco.
      w = Object.create(ETP);
      if (same) getter(w, 'document', function () { return fr.contentDocument; });
    } else {
      // APIs da web: as do `window` de cima, exceto as que são do próprio
      // frame e as que o realm novo já tem (os objetos da linguagem).
      // Só o que o prelúdio instalou (não as globais dos scripts da página).
      (WEB_GLOBALS || Object.getOwnPropertyNames(G)).forEach(function (k) {
        if (FRAME_OWN[k] || k.slice(0, 7) === '__rush_' || Object.prototype.hasOwnProperty.call(w, k)) return;
        var d = Object.getOwnPropertyDescriptor(G, k);
        if (!d) return;
        // Handlers de evento são do frame (não do window de cima).
        if (k.slice(0, 2) === 'on' && (d.get || d.set)) { w[k] = null; return; }
        d.configurable = true;
        try { Object.defineProperty(w, k, d); } catch (e) {}
      });
      ['addEventListener', 'removeEventListener', 'dispatchEvent'].forEach(function (k) { def(w, k, ETP[k]); });
      getter(w, 'document', function () { return fr.contentDocument; });
      var loc = { href: 'about:blank', origin: location.origin, protocol: 'about:', host: '', hostname: '',
        port: '', pathname: 'blank', search: '', hash: '',
        assign: function () {}, replace: function () {}, reload: function () {},
        toString: function () { return this.href; } };
      getter(w, 'location', function () { return loc; });
      def(w, 'name', fr.getAttribute('name') || '');
      def(w, 'length', 0);
      def(w, 'closed', false);
      def(w, 'opener', null);
    }
    w.onmessage = null;
    getter(w, 'self', function () { return w; });
    getter(w, 'window', function () { return w; });
    getter(w, 'frames', function () { return w; });
    getter(w, 'frameElement', function () { return same ? fr : null; });
    w.parent = G;
    w.top = G.top || G;
    w.postMessage = framePostMessage(w);
    return w;
  }
  getter(G.HTMLIFrameElement.prototype, 'contentWindow', function () {
    if (!this.isConnected) return null;
    var same = frameSameOrigin(this);
    if (!this.__iwin || this.__iwinSame !== same) {
      def(this, '__iwin', frameWindow(this, same));
      def(this, '__iwinSame', same);
    }
    return this.__iwin;
  });

  def(G, '__rush_make_file_list', function (items) {
    var list = {
      length: items.length,
      item: function (i) { return (i >= 0 && i < this.length) ? this[i] : null; }
    };
    for (var i = 0; i < items.length; i++) {
      var it = items[i];
      list[i] = new G.File([bytes(it[2])], it[0], { type: it[1], lastModified: it[3] });
    }
    if (G.Symbol && G.Symbol.iterator) {
      def(list, G.Symbol.iterator, function () {
        var idx = 0;
        return { next: function () { return idx < list.length ? { value: list[idx++], done: false } : { value: undefined, done: true }; } };
      });
    }
    return list;
  });

  def(G, '__rush_set_opener', function (has) {
    if (has) {
      G.opener = {
        closed: false,
        postMessage: function (data, targetOrigin) {
          var json = JSON.stringify(data === undefined ? null : data);
          N.postMessageOpener(json, targetOrigin == null ? '*' : String(targetOrigin));
        }
      };
    } else {
      G.opener = null;
    }
  });
  def(G, '__rush_dispatch_message', function (jsonData, origin, sourceIsOpener) {
    var data;
    try { data = JSON.parse(jsonData); } catch (_) { data = jsonData; }
    var src = sourceIsOpener ? G.opener : null;
    trustedFlag = true;
    var e;
    try { e = new G.MessageEvent('message', { data: data, origin: origin, source: src }); } finally { trustedFlag = false; }
    dispatch(G, e);
  });
  // ----------------------------------------------------------- Web Workers
  var activeWorkers = Object.create(null);
  function Worker(url) {
    if (arguments.length < 1) throw new TypeError("Failed to construct 'Worker': 1 argument required.");
    var u = String(url);
    var inline = null;
    if (blobUrls[u]) inline = N.textDecode(blobUrls[u]._b);
    var id = N.workerSpawn(u, inline);
    def(this, '_wid', id);
    this.onmessage = null;
    this.onerror = null;
    activeWorkers[id] = this;
  }
  Worker.prototype = Object.create(EventTarget.prototype);
  def(Worker.prototype, 'constructor', Worker);
  methods(Worker.prototype, {
    postMessage: function (data) { N.workerSend(this._wid, JSON.stringify(data === undefined ? null : data)); },
    terminate: function () { N.workerTerminate(this._wid); delete activeWorkers[this._wid]; }
  });
  G.Worker = Worker;
  methods(G.HTMLDialogElement.prototype, {
    show: function () { this.setAttribute('open', ''); },
    showModal: function () { this.setAttribute('open', ''); },
    close: function (v) { this.removeAttribute('open'); if (v !== undefined) this.returnValue = v; dispatch(this, new Event('close')); }
  });
  getter(G.HTMLDialogElement.prototype, 'open', function () { return this.hasAttribute('open'); }, function (v) { if (v) this.setAttribute('open', ''); else this.removeAttribute('open'); });
  function templateContent(tpl) {
    if (!tpl.__content) {
      var f = D.createDocumentFragment();
      while (tpl.firstChild) f.appendChild(tpl.firstChild);
      def(tpl, '__content', f);
    } else if (tpl.firstChild) {
      while (tpl.firstChild) tpl.__content.appendChild(tpl.firstChild);
    }
    return tpl.__content;
  }
  getter(G.HTMLTemplateElement.prototype, 'content', function () {
    return templateContent(this);
  });
  if (ihDesc && ihDesc.set) {
    getter(G.HTMLTemplateElement.prototype, 'innerHTML', function () {
      var d = D.createElement('div');
      d.appendChild(templateContent(this).cloneNode(true));
      return d.innerHTML;
    }, function (v) {
      var f = templateContent(this);
      while (f.firstChild) f.removeChild(f.firstChild);
      ihDesc.set.call(this, v);
      while (this.firstChild) f.appendChild(this.firstChild);
    });
  }
  function copyTemplateContents(src, dst) {
    if (!src || !dst) return;
    if (src.nodeType === 1 && src.localName === 'template' && src.__content) {
      var f = D.createDocumentFragment();
      for (var tc = src.__content.firstChild; tc; tc = tc.nextSibling) {
        f.appendChild(tc.cloneNode(true));
      }
      def(dst, '__content', f);
    }
    var sc = src.firstChild, dc = dst.firstChild;
    while (sc && dc) {
      copyTemplateContents(sc, dc);
      sc = sc.nextSibling;
      dc = dc.nextSibling;
    }
  }
  var origCloneNode = G.Node.prototype.cloneNode;
  if (origCloneNode) {
    def(G.Node.prototype, 'cloneNode', function (deep) {
      var out = origCloneNode.apply(this, arguments);
      if (deep) copyTemplateContents(this, out);
      return out;
    });
  }
  var origImportNodeTpl = DP.importNode;
  if (origImportNodeTpl) {
    def(DP, 'importNode', function (node, deep) {
      var out = origImportNodeTpl.apply(this, arguments);
      if (deep && node) copyTemplateContents(node, out);
      return out;
    });
  }
  methods(G.HTMLElement.prototype, {
    showPopover: function () {
      if (!this.hasAttribute('popover') || this.hasAttribute('data-rush-popover-open')) return;
      this.setAttribute('data-rush-popover-open', '');
      dispatch(this, new Event('toggle'));
    },
    hidePopover: function () {
      if (!this.hasAttribute('data-rush-popover-open')) return;
      this.removeAttribute('data-rush-popover-open');
      dispatch(this, new Event('toggle'));
    },
    togglePopover: function (force) {
      var open = this.hasAttribute('data-rush-popover-open');
      var want = force === undefined ? !open : !!force;
      if (want && !open) { this.showPopover(); return true; }
      if (!want && open) { this.hidePopover(); return false; }
      return open;
    }
  });

  // ---------------------------------------------------- IndexedDB (em memória)
  (function () {
    var dbs = Object.create(null);
    function idbReq(source, tx) {
      var r = Object.create(IDBRequest.prototype);
      r.result = undefined; r.error = null; r.source = source || null;
      r.transaction = tx || null; r.readyState = 'pending';
      r.onsuccess = null; r.onerror = null;
      return r;
    }
    function IDBRequest() { illegal(); }
    IDBRequest.prototype = Object.create(EventTarget.prototype);
    function IDBOpenDBRequest() { illegal(); }
    IDBOpenDBRequest.prototype = Object.create(IDBRequest.prototype);
    function IDBVersionChangeEvent(type, init) {
      init = init || {};
      var e = new Event(type, init);
      e.oldVersion = init.oldVersion || 0;
      e.newVersion = init.newVersion === undefined ? null : init.newVersion;
      return e;
    }
    function IDBKeyRange(lower, upper, lo, uo) {
      this.lower = lower; this.upper = upper;
      this.lowerOpen = !!lo; this.upperOpen = !!uo;
    }
    IDBKeyRange.only = function (v) { return new IDBKeyRange(v, v, false, false); };
    IDBKeyRange.lowerBound = function (v, o) { return new IDBKeyRange(v, undefined, o, false); };
    IDBKeyRange.upperBound = function (v, o) { return new IDBKeyRange(undefined, v, false, o); };
    IDBKeyRange.bound = function (l, u, lo, uo) { return new IDBKeyRange(l, u, lo, uo); };
    IDBKeyRange.prototype.includes = function (k) {
      if (this.lower !== undefined && (this.lowerOpen ? k <= this.lower : k < this.lower)) return false;
      if (this.upper !== undefined && (this.upperOpen ? k >= this.upper : k > this.upper)) return false;
      return true;
    };
    function fireReq(req, ok, val, evName) {
      queueMicrotask(function () {
        req.readyState = 'done';
        if (ok) { req.result = val; } else { req.error = val; }
        var nm = evName || (ok ? 'success' : 'error');
        var ev = new Event(nm, { bubbles: !ok });
        def(ev, 'target', req);
        var h = req['on' + nm];
        if (typeof h === 'function') callListener(function () { return h.call(req, ev); }, req);
        dispatch(req, ev);
      });
    }
    function makeStore(meta, tx) {
      var st = Object.create(IDBObjectStore.prototype);
      st.name = meta.name; st.keyPath = meta.keyPath; st.autoIncrement = meta.autoIncrement;
      st.transaction = tx; st.indexNames = Object.keys(meta.indexes);
      st._meta = meta;
      return st;
    }
    function keyOf(meta, val, key) {
      if (key !== undefined) return key;
      if (meta.keyPath && val && typeof val === 'object') return val[meta.keyPath];
      if (meta.autoIncrement) return ++meta.seq;
      return ++meta.seq;
    }
    function IDBObjectStore() { illegal(); }
    methods(IDBObjectStore.prototype, {
      put: function (val, key) {
        var k = keyOf(this._meta, val, key);
        this._meta.data.set(k, val);
        var r = idbReq(this, this.transaction);
        fireReq(r, true, k);
        return r;
      },
      add: function (val, key) { return this.put(val, key); },
      get: function (key) {
        var r = idbReq(this, this.transaction);
        var v = key instanceof IDBKeyRange ? undefined : this._meta.data.get(key);
        fireReq(r, true, v);
        return r;
      },
      getAll: function (query, count) {
        var r = idbReq(this, this.transaction);
        var out = [];
        this._meta.data.forEach(function (v, k) {
          if (query instanceof IDBKeyRange ? query.includes(k) : (query === undefined || query === null || k === query)) out.push(v);
        });
        if (count > 0) out = out.slice(0, count);
        fireReq(r, true, out);
        return r;
      },
      getAllKeys: function (query, count) {
        var r = idbReq(this, this.transaction);
        var out = [];
        this._meta.data.forEach(function (_, k) {
          if (query instanceof IDBKeyRange ? query.includes(k) : (query === undefined || query === null || k === query)) out.push(k);
        });
        if (count > 0) out = out.slice(0, count);
        fireReq(r, true, out);
        return r;
      },
      delete: function (key) {
        this._meta.data.delete(key);
        var r = idbReq(this, this.transaction);
        fireReq(r, true, undefined);
        return r;
      },
      clear: function () {
        this._meta.data.clear();
        var r = idbReq(this, this.transaction);
        fireReq(r, true, undefined);
        return r;
      },
      count: function () {
        var r = idbReq(this, this.transaction);
        fireReq(r, true, this._meta.data.size);
        return r;
      },
      createIndex: function (name, keyPath, opts) {
        var idx = { name: name, keyPath: keyPath, unique: !!(opts && opts.unique), multiEntry: !!(opts && opts.multiEntry), objectStore: this };
        this._meta.indexes[name] = idx;
        this.indexNames = Object.keys(this._meta.indexes);
        return idx;
      },
      index: function (name) {
        var store = this;
        return {
          name: name, objectStore: store,
          get: function (k) { return store.get(k); },
          getAll: function (q, c) { return store.getAll(q, c); },
          getAllKeys: function (q, c) { return store.getAllKeys(q, c); },
          count: function () { return store.count(); }
        };
      },
      openCursor: function (query) {
        var r = idbReq(this, this.transaction);
        var entries = [];
        this._meta.data.forEach(function (v, k) {
          if (query instanceof IDBKeyRange ? query.includes(k) : (query === undefined || query === null || k === query)) entries.push([k, v]);
        });
        var pos = 0;
        function step() {
          if (pos >= entries.length) { fireReq(r, true, null); return; }
          var pair = entries[pos];
          var cur = {
            key: pair[0], primaryKey: pair[0], value: pair[1], source: r.source,
            continue: function () { pos++; step(); },
            advance: function (n) { pos += (n || 1); step(); }
          };
          fireReq(r, true, cur);
        }
        step();
        return r;
      }
    });
    function IDBTransaction() { illegal(); }
    IDBTransaction.prototype = Object.create(EventTarget.prototype);
    methods(IDBTransaction.prototype, {
      objectStore: function (name) {
        var meta = this._db._meta.stores[name];
        if (!meta) throw new DOMException("No objectStore named '" + name + "'", 'NotFoundError');
        return makeStore(meta, this);
      },
      abort: function () {
        var ev = new Event('abort');
        if (typeof this.onabort === 'function') this.onabort(ev);
        dispatch(this, ev);
      },
      commit: function () {}
    });
    function IDBDatabase() { illegal(); }
    IDBDatabase.prototype = Object.create(EventTarget.prototype);
    methods(IDBDatabase.prototype, {
      createObjectStore: function (name, opts) {
        opts = opts || {};
        var meta = { name: name, keyPath: opts.keyPath || null, autoIncrement: !!opts.autoIncrement, seq: 0, data: new Map(), indexes: Object.create(null) };
        this._meta.stores[name] = meta;
        this.objectStoreNames = Object.keys(this._meta.stores);
        return makeStore(meta, null);
      },
      deleteObjectStore: function (name) {
        delete this._meta.stores[name];
        this.objectStoreNames = Object.keys(this._meta.stores);
      },
      transaction: function (names, mode) {
        var tx = Object.create(IDBTransaction.prototype);
        tx.db = this; tx._db = this; tx.mode = mode || 'readonly';
        tx.objectStoreNames = Array.isArray(names) ? names.slice() : [names];
        tx.oncomplete = null; tx.onerror = null; tx.onabort = null;
        queueMicrotask(function () {
          queueMicrotask(function () {
            var ev = new Event('complete');
            if (typeof tx.oncomplete === 'function') callListener(function () { return tx.oncomplete.call(tx, ev); }, tx);
            dispatch(tx, ev);
          });
        });
        return tx;
      },
      close: function () {}
    });
    function IDBFactory() {}
    methods(IDBFactory.prototype, {
      open: function (name, version) {
        var req = Object.create(IDBOpenDBRequest.prototype);
        req.result = undefined; req.error = null; req.readyState = 'pending';
        req.onsuccess = null; req.onerror = null; req.onupgradeneeded = null; req.onblocked = null;
        var key = String(name);
        var meta = dbs[key];
        var oldVer = meta ? meta.version : 0;
        var newVer = version !== undefined ? Number(version) : (meta ? meta.version : 1);
        if (!meta) { meta = dbs[key] = { name: key, version: newVer, stores: Object.create(null) }; }
        var db = Object.create(IDBDatabase.prototype);
        db.name = key; db.version = newVer; db._meta = meta;
        db.objectStoreNames = Object.keys(meta.stores);
        queueMicrotask(function () {
          req.result = db;
          if (newVer > oldVer) {
            meta.version = newVer;
            var up = new IDBVersionChangeEvent('upgradeneeded', { oldVersion: oldVer, newVersion: newVer });
            def(up, 'target', req);
            if (typeof req.onupgradeneeded === 'function') callListener(function () { return req.onupgradeneeded.call(req, up); }, req);
            dispatch(req, up);
          }
          fireReq(req, true, db, 'success');
        });
        return req;
      },
      deleteDatabase: function (name) {
        delete dbs[String(name)];
        var req = Object.create(IDBOpenDBRequest.prototype);
        req.readyState = 'pending';
        fireReq(req, true, undefined, 'success');
        return req;
      },
      databases: function () {
        return Promise.resolve(Object.keys(dbs).map(function (k) { return { name: k, version: dbs[k].version }; }));
      },
      cmp: function (a, b) { return a < b ? -1 : a > b ? 1 : 0; }
    });
    G.IDBRequest = IDBRequest; G.IDBOpenDBRequest = IDBOpenDBRequest;
    G.IDBDatabase = IDBDatabase; G.IDBTransaction = IDBTransaction;
    G.IDBObjectStore = IDBObjectStore; G.IDBKeyRange = IDBKeyRange;
    G.IDBFactory = IDBFactory; G.IDBVersionChangeEvent = IDBVersionChangeEvent;
    G.indexedDB = new IDBFactory();
  })();

  // ---------------------------------------------------- Intl (mínimo)
  if (typeof G.Intl !== 'object') {
    var group = function (s, sep) { return s.replace(/\B(?=(\d{3})+(?!\d))/g, sep); };
    var NumberFormat = function (loc, o) {
      o = o || {};
      this._o = o;
      this._pt = !loc || /^pt|^de|^es|^it|^fr/.test(String(Array.isArray(loc) ? loc[0] : loc));
    };
    NumberFormat.prototype.format = function (n) {
      var o = this._o;
      n = Number(n);
      if (!isFinite(n)) return String(n);
      var min = o.minimumFractionDigits, max = o.maximumFractionDigits;
      if (o.style === 'currency') { if (min === undefined) min = 2; if (max === undefined) max = Math.max(2, min); }
      if (o.style === 'percent') n = n * 100;
      if (max === undefined) max = Math.max(min || 0, 3);
      if (min === undefined) min = 0;
      var s = Math.abs(n).toFixed(max);
      var parts = s.split('.');
      var frac = (parts[1] || '').replace(/0+$/, '');
      while (frac.length < min) frac += '0';
      var dec = this._pt ? ',' : '.', sep = this._pt ? '.' : ',';
      var out = (o.useGrouping === false ? parts[0] : group(parts[0], sep)) + (frac ? dec + frac : '');
      if (o.style === 'currency') {
        var sym = { BRL: 'R$', USD: this._pt ? 'US$' : '$', EUR: '€', GBP: '£' }[o.currency] || o.currency;
        out = sym + ' ' + out;
      } else if (o.style === 'percent') out += this._pt ? '%' : '%';
      return (n < 0 ? '-' : '') + out;
    };
    NumberFormat.prototype.formatToParts = function (n) { return [{ type: 'literal', value: this.format(n) }]; };
    NumberFormat.prototype.resolvedOptions = function () { return { locale: this._pt ? 'pt-BR' : 'en-US', numberingSystem: 'latn', style: this._o.style || 'decimal' }; };
    var MONTHS = ['janeiro', 'fevereiro', 'março', 'abril', 'maio', 'junho', 'julho', 'agosto', 'setembro', 'outubro', 'novembro', 'dezembro'];
    var DAYS = ['domingo', 'segunda-feira', 'terça-feira', 'quarta-feira', 'quinta-feira', 'sexta-feira', 'sábado'];
    var two = function (x) { return (x < 10 ? '0' : '') + x; };
    var DateTimeFormat = function (loc, o) { this._o = o || {}; };
    DateTimeFormat.prototype.format = function (d) {
      d = d === undefined ? new Date() : new Date(d);
      var o = this._o;
      var p = [];
      if (o.weekday) p.push(o.weekday === 'long' ? DAYS[d.getDay()] : DAYS[d.getDay()].slice(0, 3) + '.');
      if (o.day || o.month || o.year || (!o.hour && !o.minute && !o.weekday)) {
        if (o.month === 'long' || o.month === 'short') {
          var m = o.month === 'long' ? MONTHS[d.getMonth()] : MONTHS[d.getMonth()].slice(0, 3) + '.';
          p.push([o.day ? (o.day === '2-digit' ? two(d.getDate()) : d.getDate()) : null, m, o.year ? d.getFullYear() : null].filter(function (x) { return x !== null; }).join(' de '));
        } else {
          p.push([two(d.getDate()), two(d.getMonth() + 1), d.getFullYear()].join('/'));
        }
      }
      if (o.hour || o.minute) p.push(two(d.getHours()) + ':' + two(d.getMinutes()) + (o.second ? ':' + two(d.getSeconds()) : ''));
      return p.join(', ');
    };
    DateTimeFormat.prototype.formatToParts = function (d) { return [{ type: 'literal', value: this.format(d) }]; };
    DateTimeFormat.prototype.resolvedOptions = function () { return { locale: 'pt-BR', timeZone: 'America/Sao_Paulo', calendar: 'gregory', numberingSystem: 'latn' }; };
    var PluralRules = function (loc, o) { this._o = o || {}; };
    PluralRules.prototype.select = function (n) { return this._o.type === 'ordinal' ? 'other' : (Math.abs(n) < 2 ? 'one' : 'other'); };
    PluralRules.prototype.resolvedOptions = function () { return { locale: 'pt-BR', pluralCategories: ['one', 'other'] }; };
    var RelativeTimeFormat = function () {};
    RelativeTimeFormat.prototype.format = function (v, u) {
      var n = Math.abs(v);
      var names = { second: 'segundo', minute: 'minuto', hour: 'hora', day: 'dia', week: 'semana', month: 'mês', year: 'ano' };
      var w = names[String(u).replace(/s$/, '')] || u;
      var pl = n === 1 ? w : (w === 'mês' ? 'meses' : w + 's');
      return v < 0 ? 'há ' + n + ' ' + pl : 'em ' + n + ' ' + pl;
    };
    var Collator = function () {};
    Collator.prototype.compare = function (a, b) { return String(a).localeCompare(String(b)); };
    G.Intl = {
      NumberFormat: NumberFormat, DateTimeFormat: DateTimeFormat, PluralRules: PluralRules,
      RelativeTimeFormat: RelativeTimeFormat, Collator: Collator,
      getCanonicalLocales: function (l) { return [].concat(l || []); }
    };
  }

  // ------------------------------------------- ganchos para o Rust
  var CLASS_OF = {
    focus: 'FocusEvent', blur: 'FocusEvent', focusin: 'FocusEvent', focusout: 'FocusEvent',
    load: 'Event', error: 'Event', pageshow: 'PageTransitionEvent', pagehide: 'PageTransitionEvent'
  };
  function trusted(C, type, init) {
    trustedFlag = true;
    try { return new C(type, init); } finally { trustedFlag = false; }
  }
  WEB_GLOBALS = Object.getOwnPropertyNames(G);
  return {
    fire: function (target, type, bubbles, cancelable) {
      var C = G[CLASS_OF[type]] || Event;
      var isDoc = target === D, isWin = target === G;
      if (isDoc && type === 'readystatechange') {
        var rs = D.readyState;
        if (rs === 'interactive' && !navMarks.domInteractive) navMarks.domInteractive = N.now();
        if (rs === 'complete' && !navMarks.domComplete) navMarks.domComplete = N.now();
      }
      if (isDoc && type === 'DOMContentLoaded') navMarks.domContentLoadedEventStart = N.now();
      if (isWin && type === 'load') navMarks.loadEventStart = N.now();
      var r = dispatch(target, trusted(C, type, { bubbles: bubbles, cancelable: cancelable }));
      if (isDoc && type === 'DOMContentLoaded') {
        navMarks.domContentLoadedEventEnd = N.now();
        if (!navMarks.domInteractive) navMarks.domInteractive = navMarks.domContentLoadedEventStart;
      }
      if (isWin && type === 'load') {
        navMarks.loadEventEnd = N.now();
        if (!navMarks.domComplete) navMarks.domComplete = navMarks.loadEventStart;
      }
      return r;
    },
    // Entrada real do usuário. `kind`: classe do evento; devolve `false` se
    // o padrão foi cancelado.
    input: function (kind, target, type, init) {
      init.view = G;
      if (ACTIVATES[type] && !(type === 'keydown' && init.key === 'Escape')) lastActivation = N.now();
      var C = G[kind] || Event;
      return dispatch(target, trusted(C, type, init));
    },
    moDeliver: function (id, list) {
      var o = observers[id];
      if (!o) return;
      var recs = records(list);
      callListener(function () { return o._cb.call(o, recs, o); }, o);
    },
    afterLayout: runGeo,
    workerDispatch: function (id, kind, payload) {
      var w = activeWorkers[id];
      if (!w) return;
      if (kind === 'message') {
        var ev = new Event('message');
        ev.data = JSON.parse(payload);
        if (typeof w.onmessage === 'function') w.onmessage.call(w, ev);
        w.dispatchEvent(ev);
      } else if (kind === 'error') {
        var ev = new Event('error');
        ev.message = payload;
        if (typeof w.onerror === 'function') w.onerror.call(w, ev);
        w.dispatchEvent(ev);
      }
    },
    mediaChanged: mediaChanged,
    resized: function () { mediaChanged(); dispatch(G, trusted(UIEvent, 'resize', {})); runGeo(); },
    scrolled: function () { dispatch(D, trusted(Event, 'scroll', { bubbles: true })); onScrollGeo(); },
    rejection: function (promise, reason) {
      var e = trusted(G.PromiseRejectionEvent, 'unhandledrejection', { cancelable: true, promise: promise, reason: reason });
      if (dispatch(G, e)) N.error('Uncaught (in promise) ' + errText(reason));
    },
    exception: reportException,
    errorEvent: errorEvent,
    storage: function (key, oldV, newV) { dispatch(G, trusted(G.StorageEvent, 'storage', { key: key, oldValue: oldV, newValue: newV, url: N.locHref(), storageArea: G.localStorage })); },
    browserReply: function (id, ok, json) { bridgeSettle(id, ok, json); },
    permissionReply: function (id, state) { bridgeSettle(id, true, state); }
  };

  function closestFocusable(el) {
    for (var n = el; n && n.nodeType === 1; n = n.parentNode) {
      var t = n.localName;
      if ((t === 'input' || t === 'textarea' || t === 'select' || t === 'button') && !n.disabled) return n;
      if (t === 'a' && n.hasAttribute('href')) return n;
      if (n.hasAttribute('tabindex') || n.isContentEditable) return n;
    }
    return null;
  }
  function keyDefault(init) {
    var el = D.activeElement;
    if (el && el.isContentEditable && el.localName !== 'input' && el.localName !== 'textarea') {
      var k = init.key;
      var txt = el.textContent || '';
      if (k === 'Backspace') {
        if (txt.length) { el.textContent = txt.slice(0, -1); inputEvent(el, null, 'deleteContentBackward'); }
      } else if (k === 'Enter') {
        el.textContent = txt + '\n'; inputEvent(el, '\n', 'insertParagraph');
      } else if (!init.ctrlKey && !init.metaKey && !init.altKey && k && k.length === 1) {
        el.textContent = txt + k; inputEvent(el, k, 'insertText');
      }
      return;
    }
    if (!el || (el.localName !== 'input' && el.localName !== 'textarea')) {
      if (init.key === 'Enter' && el && el.localName === 'a') el.click();
      return;
    }
    var key = init.key;
    var v = el.value;
    if (key === 'Enter') {
      if (el.localName === 'textarea') { el.value = v + '\n'; inputEvent(el, '\n', 'insertLineBreak'); }
      else if (el.form) submitForm(el.form, null);
      return;
    }
    if (key === 'Backspace') {
      if (!v) return;
      el.value = v.slice(0, -1);
      inputEvent(el, null, 'deleteContentBackward');
      return;
    }
    if (key && key.length === 1 && !init.ctrlKey && !init.metaKey) {
      el.value = v + key;
      inputEvent(el, key, 'insertText');
    }
  }
  function inputEvent(el, data, kind) {
    dispatch(el, trusted(G.InputEvent, 'input', { bubbles: true, composed: true, data: data, inputType: kind }));
  }
})
