// Prelúdio das Web APIs do Rush: a parte escrita em JS (eventos, URL,
// fetch, observadores, location/history/navigator...). Roda uma vez, na
// criação da página, e devolve os ganchos que o lado Rust chama.
//
// N: nativas (crates/rush-webapi/src/window.rs e mo.rs);
// G: o objeto global (window);
// D: o objeto do documento.
(function (N, G, D) {
  'use strict';

  var NodeC = G.Node; // nos workers `Node` sai do objeto global

  var hasU8 = typeof G.Uint8Array === 'function';
  var hasProxy = typeof G.Proxy === 'function';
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
  // Atributos com o valor num campo interno (`_v`): existem no protótipo, e
  // chamá-los fora de uma instância é erro, como manda a Web IDL.
  function slots(P, names, writable) {
    names.split(' ').forEach(function (k) {
      getter(P, k, function () {
        var v = this == null ? undefined : this._v;
        if (!v) throw new TypeError('Illegal invocation');
        return v[k];
      }, writable && function (x) {
        if (!this || !this._v) throw new TypeError('Illegal invocation');
        this._v[k] = writable[k] ? writable[k](x, this._v[k]) : x;
      });
    });
  }
  // Atributos guardados na própria instância, mas visíveis no protótipo
  // (`'x' in DOMRect.prototype`).
  function fields(P, names) {
    names.split(' ').forEach(function (k) {
      if (Object.prototype.hasOwnProperty.call(P, k)) return;
      getter(P, k, function () {
        var d = this == null || this === P ? undefined : Object.getOwnPropertyDescriptor(this, k);
        return d && d.value;
      }, function (v) {
        Object.defineProperty(this, k, { value: v, writable: true, enumerable: true, configurable: true });
      });
    });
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
    composedPath: function () {
      var s = ev(this);
      if (!s.dispatching) return [];
      if (!s.targets) return s.path.slice();
      // Nós de shadow trees fechadas só aparecem para quem está dentro.
      var cur = s.current;
      return s.path.filter(function (p) {
        if (p === G || cur === p) return true;
        for (var r = p.getRootNode(); isShadow(r); r = r.host.getRootNode()) {
          if (r.mode === 'closed' && (cur === G || !shadowContains(r, cur))) return false;
        }
        return true;
      });
    },
    initEvent: function (type, bubbles, cancelable) {
      var s = ev(this);
      if (s.dispatching) return;
      s.type = String(type); s.bubbles = !!bubbles; s.cancelable = !!cancelable;
      s.canceled = s.stop = s.stopImm = false;
    }
  });
  G.Event = Event;
  function shadowContains(root, n) {
    for (var r = n.getRootNode(); ; r = r.host.getRootNode()) {
      if (r === root) return true;
      if (!isShadow(r)) return false;
    }
  }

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
      getter(C.prototype, k, k === 'relatedTarget' ? function () {
        var s = ev(this);
        return s.related === undefined ? this._relatedTarget : s.related;
      } : function () { return this['_' + k]; });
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
  // O botão contado a partir de 1; num movimento, só se houver um apertado.
  getter(MEP, 'which', function () { return /move$/.test(this.type) && !this._buttons ? 0 : this._button + 1; });
  getter(MEP, 'pageX', function () { return this._clientX + G.scrollX; });
  getter(MEP, 'pageY', function () { return this._clientY + G.scrollY; });
  getter(MEP, 'x', function () { return this._clientX; });
  getter(MEP, 'y', function () { return this._clientY; });
  getter(MEP, 'offsetX', function () { var r = this.target && this.target.getBoundingClientRect ? this.target.getBoundingClientRect() : { left: 0 }; return this._clientX - r.left; });
  getter(MEP, 'offsetY', function () { var r = this.target && this.target.getBoundingClientRect ? this.target.getBoundingClientRect() : { top: 0 }; return this._clientY - r.top; });
  def(MEP, 'getModifierState', function (k) { return k === 'Control' ? this._ctrlKey : k === 'Shift' ? this._shiftKey : k === 'Alt' ? this._altKey : k === 'Meta' ? this._metaKey : false; });
  eventClass('PointerEvent', MouseEvent, { pointerId: 0, width: 1, height: 1, pressure: 0, tangentialPressure: 0, tiltX: 0, tiltY: 0, twist: 0, pointerType: '', isPrimary: false });
  // Cada movimento sai no seu evento: o único agrupado é ele mesmo.
  def(G.PointerEvent.prototype, 'getCoalescedEvents', function () { return this.isTrusted && this.type === 'pointermove' ? [this] : []; });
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
  G.Touch = function Touch(init) {
    if (!new.target) throw new TypeError("Failed to construct 'Touch': Please use the 'new' operator.");
    var self = this;
    ['identifier', 'target', 'clientX', 'clientY', 'screenX', 'screenY', 'pageX', 'pageY', 'radiusX', 'radiusY', 'rotationAngle', 'force'].forEach(function (k) {
      self[k] = init && init[k] !== undefined ? init[k] : k === 'target' ? null : 0;
    });
  };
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
  eventClass('SecurityPolicyViolationEvent', Event, {
    documentURI: '', referrer: '', blockedURI: '', effectiveDirective: '', violatedDirective: '', originalPolicy: '',
    sourceFile: '', sample: '', disposition: 'enforce', statusCode: 0, lineNumber: 0, columnNumber: 0
  });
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

  // Eventos de animação que só saem se alguém ouvir (anims.rs): 1 para os das
  // transições, 2 para os das animações. Os `webkit*` são os nomes antigos.
  var ANIM_BITS = Object.create(null), OLD_ANIM_NAMES = Object.create(null);
  ['run', 'start', 'end', 'cancel'].forEach(function (k) { ANIM_BITS['transition' + k] = 1; });
  ['start', 'iteration', 'end', 'cancel'].forEach(function (k) { ANIM_BITS['animation' + k] = 2; });
  [['transitionend', 'webkitTransitionEnd'], ['animationstart', 'webkitAnimationStart'], ['animationiteration', 'webkitAnimationIteration'], ['animationend', 'webkitAnimationEnd']].forEach(function (p) {
    OLD_ANIM_NAMES[p[0]] = p[1];
    ANIM_BITS[p[1]] = ANIM_BITS[p[0]];
  });
  var PASSIVE_DEFAULT = { wheel: 1, mousewheel: 1, touchstart: 1, touchmove: 1 };
  function lsOf(t, make) {
    var m = t.__ls;
    if (!m && make) { m = Object.create(null); def(t, '__ls', m); }
    return m;
  }
  function isRootTarget(t) {
    return t === G || t === D || t === D.documentElement || t === D.body;
  }
  // Quem pinta pergunta quem ouve a roda antes de rodar JS (wheel.rs): 0
  // ninguém, 1 só passivos, 2 alguém pode cancelar.
  function noteWheel(t) {
    var node = t === G ? null : t;
    if (node && !(node instanceof NodeC)) return;
    var level = 0, m = t.__ls, h = t.__on && t.__on.wheel;
    if (h) level = isRootTarget(t) ? 1 : 2;
    [m && m.wheel, m && m.mousewheel].forEach(function (list) {
      if (list) list.forEach(function (l) { level = Math.max(level, l.passive ? 1 : 2); });
    });
    N.wheelListens(node, level);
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
      if (ANIM_BITS[type]) N.watchAnim(ANIM_BITS[type]);
      var m = lsOf(t, true);
      var list = m[type] || (m[type] = []);
      for (var i = 0; i < list.length; i++) if (list[i].cb === cb && list[i].capture === capture) return;
      var l = {
        cb: cb, capture: capture, once: once, removed: false,
        passive: passive === undefined ? !!(PASSIVE_DEFAULT[type] && isRootTarget(t)) : !!passive
      };
      list.push(l);
      if (type === 'wheel' || type === 'mousewheel') noteWheel(t);
      if (t === G && type === 'beforeunload') unloadGuard();
      if (signal) signal.addEventListener('abort', function () { t.removeEventListener(type, cb, { capture: capture }); });
    },
    removeEventListener: function (type, cb, opts) {
      var t = this == null ? G : this;
      var capture = typeof opts === 'boolean' ? opts : !!(opts && opts.capture);
      var m = lsOf(t, false);
      type = String(type);
      var list = m && m[type];
      if (!list) return;
      for (var i = 0; i < list.length; i++) {
        if (list[i].cb === cb && list[i].capture === capture) {
          list[i].removed = true;
          list.splice(i, 1);
          if (type === 'wheel' || type === 'mousewheel') noteWheel(t);
          if (t === G && type === 'beforeunload') unloadGuard();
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

  function dispatch(target, e) {
    var s = ev(e);
    s.dispatching = true;
    var path, targets = null, related = null;
    if (target !== G && target instanceof NodeC) {
      var info = N.eventPath(target, s.composed, e._relatedTarget || null);
      path = info[0]; targets = info[1]; related = info[2];
      if (path[path.length - 1] === D && s.type !== 'load') {
        path.push(G);
        if (targets) targets.push(targets[targets.length - 1]);
        if (related) related.push(related[related.length - 1]);
      }
    } else {
      path = [target];
      for (var p = target && target._parentTarget; p; p = p._parentTarget) path.push(p);
    }
    s.path = path; s.targets = targets; s.target = target;
    function at(i, capture) {
      var t = path[i], own = i === 0;
      if (targets) {
        s.target = targets[i];
        own = t === targets[i];
        if (related) s.related = related[i];
      }
      if (own) s.phase = AT_TARGET;
      else if (capture) s.phase = CAPTURING;
      else if (s.bubbles) s.phase = BUBBLING;
      else return;
      invoke(t, e, s, capture);
    }
    for (var i = path.length - 1; i >= 0 && !s.stop; i--) at(i, true);
    for (var j = 0; j < path.length && !s.stop; j++) at(j, false);
    // Quem ouviu de fora não alcança o interior do componente depois.
    if (targets) s.target = targets[targets.length - 1];
    s.phase = NONE; s.current = null; s.dispatching = false; s.stop = s.stopImm = false;
    return !s.canceled;
  }

  // Manipulador `on<tipo>` (propriedade ou atributo HTML).
  function handlerOf(t, type) {
    var hs = t.__on;
    if (hs && type in hs) return hs[type];
    // Alguns do `<body>` são da janela (`<body onload>`).
    var own = t === G;
    if (own ? BODY_HANDLERS[type] && D.body : t.getAttribute && t.nodeType === 1) {
      var code = (own ? D.body : t).getAttribute('on' + type);
      if (code != null && !(!own && BODY_HANDLERS[type] && t === D.body)) {
        var f = null;
        try {
          f = N.handler(code, own);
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
      listenerErrors++;
      reportException(err);
    }
  }

  function invoke(t, e, s, capture) {
    s.current = t;
    var m = t.__ls;
    // Páginas antigas só ouvem `mousewheel`: recebem o mesmo evento com o
    // nome antigo, onde ninguém ouve o novo.
    if (s.type === 'wheel' && s.trusted && m && m.mousewheel && !(m.wheel && m.wheel.length) && !handlerOf(t, 'wheel')) {
      s.type = 'mousewheel';
      invoke(t, e, s, capture);
      s.type = 'wheel';
      return;
    }
    var list = m && m[s.type];
    if (!capture) {
      var h = handlerOf(t, s.type);
      if (typeof h === 'function') {
        s.passive = !!(PASSIVE_DEFAULT[s.type] && isRootTarget(t));
        var r = callListener(h, t, e);
        if (s.type === 'beforeunload' && e instanceof G.BeforeUnloadEvent) {
          if (r != null) { e.preventDefault(); if (!e.returnValue) e.returnValue = r; }
        } else if (r === false && s.type !== 'mouseover' && s.type !== 'error') e.preventDefault();
        else if (r === true && s.type === 'error' && t === G) e.preventDefault();
        s.passive = false;
      }
    }
    if (!list && s.trusted && m && OLD_ANIM_NAMES[s.type]) {
      // Quem só ouve o nome antigo recebe o evento com ele.
      var name = s.type;
      if (!m[s.type = OLD_ANIM_NAMES[name]] || typeof h === 'function') { s.type = name; return; }
      invoke(t, e, s, capture);
      s.type = name;
      return;
    }
    if (!list || s.stopImm) return;
    var copy = list.slice();
    for (var i = 0; i < copy.length; i++) {
      var l = copy[i];
      if (l.removed || l.capture !== capture) continue;
      if (l.once) t.removeEventListener(s.type, l.cb, { capture: capture });
      s.passive = l.passive;
      callListener(l.cb, t, e);
      s.passive = false;
      if (s.stopImm) return;
    }
  }

  // Propriedades `on*`.
  var HANDLERS = ('abort animationcancel animationend animationiteration animationstart auxclick beforeinput ' +
    'beforetoggle blur cancel canplay canplaythrough change click close contextmenu copy cut dblclick drag ' +
    'dragend dragenter dragleave dragover dragstart drop durationchange emptied encrypted ended error focus focusin ' +
    'focusout formdata input invalid keydown keypress keyup load loadeddata loadedmetadata loadstart ' +
    'mousedown mouseenter mouseleave mousemove mouseout mouseover mouseup paste pause play playing ' +
    'pointercancel pointerdown pointerenter pointerleave pointermove pointerout pointerover pointerup ' +
    'progress ratechange reset resize scroll scrollend securitypolicyviolation seeked seeking select ' +
    'selectionchange selectstart slotchange stalled submit suspend timeupdate toggle ' +
    'transitioncancel transitionend transitionrun transitionstart volumechange ' +
    'waiting waitingforkey wheel').split(' ');
  var WIN_HANDLERS = 'afterprint beforeprint beforeunload hashchange languagechange message messageerror offline online pagehide pageshow popstate rejectionhandled storage unhandledrejection unload'.split(' ');
  function defineHandler(o, type) {
    Object.defineProperty(o, 'on' + type, {
      configurable: true, enumerable: true,
      get: function () { var hs = this.__on; return hs && type in hs ? hs[type] : handlerOf(this, type); },
      set: function (f) {
        var hs = this.__on;
        if (!hs) { hs = Object.create(null); def(this, '__on', hs); }
        hs[type] = typeof f === 'function' ? f : null;
        if (ANIM_BITS[type]) N.watchAnim(ANIM_BITS[type]);
        if (type === 'wheel') noteWheel(this);
        if (type === 'beforeunload') unloadGuard();
      }
    });
  }
  // Avisa o Rust se a janela tem quem escute `beforeunload`.
  function unloadGuard() {
    var m = G.__ls && G.__ls.beforeunload;
    N.unloadGuard(!!(m && m.length) || !!(G.__on && G.__on.beforeunload));
  }
  var HANDLER_OWNERS = [G.HTMLElement.prototype, G.SVGElement.prototype, G.Document.prototype, G];
  HANDLERS.forEach(function (t) {
    HANDLER_OWNERS.forEach(function (o) { defineHandler(o, t); });
  });
  // `ontouchstart in window` é o teste usual de tela de toque: os atributos
  // de toque só existem quando há uma (no modo responsivo).
  var TOUCH_HANDLERS = ['touchstart', 'touchmove', 'touchend', 'touchcancel'];
  function touchHandlers(on) {
    TOUCH_HANDLERS.forEach(function (t) {
      HANDLER_OWNERS.forEach(function (o) {
        if (on) defineHandler(o, t); else delete o['on' + t];
      });
    });
  }
  WIN_HANDLERS.forEach(function (t) { defineHandler(G, t); });
  // Manipuladores da janela que o `<body>` também oferece.
  var BODY_HANDLERS = Object.create(null);
  WIN_HANDLERS.concat(['blur', 'error', 'focus', 'load', 'resize', 'scroll']).forEach(function (t) {
    BODY_HANDLERS[t] = true;
    [G.HTMLBodyElement, G.HTMLFrameSetElement].forEach(function (C) {
      if (C) getter(C.prototype, 'on' + t, function () { return G['on' + t]; }, function (f) { G['on' + t] = f; });
    });
  });
  if (N.device()[2]) touchHandlers(true);
  defineHandler(G.Document.prototype, 'readystatechange');
  defineHandler(G.Document.prototype, 'visibilitychange');
  defineHandler(G.Document.prototype, 'DOMContentLoaded');

  function reportException(err) {
    if (errorEvent(err)) N.error('Uncaught ' + errText(err), err);
  }
  // Dispara `error` na janela; `true` se ninguém cancelou. O erro de quem
  // trata um erro só vai para o console (HTML, "in error reporting mode").
  var reporting = false;
  function errorEvent(err) {
    if (reporting) return true;
    reporting = true;
    try { return fireError(err); } finally { reporting = false; }
  }
  function fireError(err) {
    var e, at = null;
    // Onde o erro nasceu: a primeira linha da pilha.
    try { at = err && typeof err.stack === 'string' ? /\(?(\S+?):(\d+):(\d+)\)?$/m.exec(err.stack) : null; } catch (x) { /* `stack` da página */ }
    trustedFlag = true;
    try {
      e = new G.ErrorEvent('error', {
        cancelable: true, message: 'Uncaught ' + (err instanceof Error || err instanceof DOMException ? err.name + (err.message ? ': ' + err.message : '') : errText(err)),
        error: err, filename: at ? at[1] : '', lineno: at ? Number(at[2]) : 0, colno: at ? Number(at[3]) : 0
      });
    } finally { trustedFlag = false; }
    var go = true;
    var h = handlerOf(G, 'error');
    if (typeof h === 'function') {
      try { if (h.call(G, e.message, e.filename, e.lineno, e.colno, err) === true) go = false; } catch (x) { /* nada */ }
      var saved = G.__on.error;
      G.__on.error = null;
      if (!dispatch(G, e)) go = false;
      G.__on.error = saved;
    } else if (!dispatch(G, e)) go = false;
    if (go && parentLink) N.workerError(JSON.stringify([e.message, e.filename, e.lineno, e.colno]));
    return go;
  }
  G.reportError = function (e) { reportException(e); };

  function showDialog(kind, text, value) {
    text = String(text); value = String(value);
    // `sandbox` sem `allow-modals`.
    if (FR && !(FR[4] & 64)) {
      N.log('[js] ' + kind + ' bloqueado: quadro com sandbox sem allow-modals');
      return kind === 'alert' ? undefined : kind === 'confirm' ? false : null;
    }
    return N.dialog(kind, text, value);
  }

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
  Object.defineProperty(G, 'origin', { get: function () { return ownOrigin(); }, enumerable: true, configurable: true, set: function (v) {
    Object.defineProperty(G, 'origin', { value: v, writable: true, enumerable: true, configurable: true });
  } });
  // Contexto seguro: HTTPS, a própria máquina e páginas do navegador.
  G.isSecureContext = !/^http:/i.test(N.locHref()) || /^http:\/\/(localhost|[^/:?#]+\.localhost|127(\.\d+){3}|\[::1\])(?=[/:?#]|$)/i.test(N.locHref());
  G.crossOriginIsolated = false;
  G.document = D;
  // Tela imitada pelo modo responsivo: [ligado, px físicos por px, toque].
  var device = N.device();
  G.devicePixelRatio = device[1];
  var vp = function (i) { return function () { return N.viewport()[i]; }; };
  // Inteiros (`long`), mesmo com zoom.
  var size = function (i) { return function () { return Math.floor(N.viewport()[i] + 0.01); }; };
  getter(G, 'innerWidth', size(0));
  getter(G, 'innerHeight', size(1));
  getter(G, 'outerWidth', size(0));
  getter(G, 'outerHeight', function () { return Math.floor(N.viewport()[1]) + 85; });
  getter(G, 'scrollX', vp(2));
  getter(G, 'scrollY', vp(3));
  getter(G, 'pageXOffset', vp(2));
  getter(G, 'pageYOffset', vp(3));
  G.screenX = 0; G.screenY = 0; G.screenLeft = 0; G.screenTop = 0;
  G.screen = {
    get width() { return device[0] ? N.viewport()[0] : 1920; },
    get height() { return device[0] ? N.viewport()[1] : 1080; },
    get availWidth() { return device[0] ? N.viewport()[0] : 1920; },
    get availHeight() { return device[0] ? N.viewport()[1] : 1032; },
    availLeft: 0, availTop: 0,
    colorDepth: 24, pixelDepth: 24, isExtended: false,
    orientation: { get type() { var v = N.viewport(); return device[0] && v[1] > v[0] ? 'portrait-primary' : 'landscape-primary'; }, angle: 0, onchange: null, addEventListener: function () {}, removeEventListener: function () {} }
  };
  G.visualViewport = {
    get width() { return N.viewport()[0]; }, get height() { return N.viewport()[1]; },
    offsetLeft: 0, offsetTop: 0, get pageLeft() { return N.viewport()[2]; }, get pageTop() { return N.viewport()[3]; },
    scale: 1, onresize: null, onscroll: null,
    addEventListener: function () {}, removeEventListener: function () {}
  };
  methods(G, {
    alert: function (m) { showDialog('alert', arguments.length ? m : '', ''); },
    confirm: function (m) { return showDialog('confirm', m === undefined ? '' : m, ''); },
    prompt: function (m, v) { return showDialog('prompt', m === undefined ? '' : m, v === undefined ? '' : v); },
    print: function () {},
    stop: function () {},
    focus: function () {},
    blur: function () {},
    close: function () { N.windowOp(0, 'close'); },
    moveTo: function () {}, moveBy: function () {}, resizeTo: function () {}, resizeBy: function () {},
    open: function (url, target, features) {
      url = url === undefined ? '' : String(url);
      features = features == null ? '' : String(features);
      target = target == null ? '' : String(target);
      // Um quadro da aba (ou esta janela).
      if (target && url && !childNames[target] && N.targetNavigate(url, target)) return targetWindow(target);
      if (FR && !(FR[4] & 8)) return null;
      // Uma janela com este nome continua aberta: navega nela.
      var named = target && target.charAt(0) !== '_' ? childNames[target] : 0;
      if (named && childWins[named]) {
        if (url) N.windowOp(named, 'navigate', url);
        N.windowOp(named, 'focus');
        return childWins[named];
      }
      var id = ++childSeq;
      if (!N.openTab(url, id, features)) return null;
      if (/(^|[\s,;])(noopener|noreferrer)(?!\s*=\s*(0|no|false))/i.test(features)) return null;
      if (target && target.charAt(0) !== '_') childNames[target] = id;
      return (childWins[id] = childWindow(id));
    },
    getComputedStyle: function (el, pseudo) { return N.computedStyle(el, pseudo); },
    getSelection: function () { return selection; },
    postMessage: function (data, targetOrigin, transfer) {
      var origin = ownOrigin() || '';
      if (targetOrigin && typeof targetOrigin === 'object') { transfer = targetOrigin.transfer; targetOrigin = targetOrigin.targetOrigin; }
      var m = cloneMessage(data, transfer);
      if (targetOrigin !== undefined) targetOrigin = checkTarget(String(targetOrigin));
      if (targetOrigin && targetOrigin !== '*' && targetOrigin !== '/' && targetOrigin !== origin) return;
      N.postTask(function () { dispatch(G, messageEvent(m, { origin: origin, source: G })); });
    },
    matchMedia: function (q) { return new MediaQueryList(String(q)); }
  });

  // --------------------------------------------------------- matchMedia
  var mqls = [];
  function MediaQueryList(q) {
    def(this, '_v', { media: N.mediaText(q) });
    def(this, '_m', N.matchMedia(q));
    mqls.push(this);
  }
  MediaQueryList.prototype = Object.create(ETP);
  slots(MediaQueryList.prototype, 'media');
  defineHandler(MediaQueryList.prototype, 'change');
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
        dispatch(m, e);
      }
    }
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
  URL.createObjectURL = function (b) { 
    if (!(b instanceof G.Blob)) throw new TypeError("Failed to execute 'createObjectURL' on 'URL': Overload resolution failed.");
    var id = 'blob:' + location.origin + '/' + G.crypto.randomUUID();
    blobUrls[id] = b;
    // Também para quem busca fora do JS: imagens, scripts, folhas, mídia.
    N.blobPut(id, b._b, b.type);
    return id;
  };
  URL.revokeObjectURL = function (u) { u = String(u); if (blobUrls[u]) { delete blobUrls[u]; N.blobDrop(u); } };
  G.URL = URL;
  G.webkitURL = URL;

  // --------------------------------------------------- location/history
  function parts() { return N.urlParse(N.locHref()); }
  var location = Object.create(null);
  function Location() { illegal(); }
  URL_PARTS.forEach(function (name, i) {
    getter(location, name, function () { return parts()[i]; }, name === 'origin' ? undefined : function (v) {
      if (name === 'href') { navTo(String(v), false); return; }
      var cur = parts();
      var p = N.urlSet(cur[0], name, String(v));
      if (!p) return;
      if (name === 'hash') { if (cur[0] !== p[0]) setHash(cur[0], p[0]); return; }
      N.navigate(p[0], false);
    });
  });
  // Navegação para outro ponto deste documento. Para o mesmo endereço, só
  // rola de novo.
  function setHash(oldUrl, newUrl, replace) {
    var moved = oldUrl !== newUrl;
    if (moved) {
      if (!replace) hist.push(newUrl, null);
      else hist.entries[hist.index] = { url: newUrl, state: null };
      N.setUrl(newUrl, !replace);
    }
    N.toFragment();
    if (moved) setTimeout(function () { fireTraverse(null, oldUrl, newUrl); }, 0);
  }
  function fireTraverse(state, oldUrl, newUrl) {
    var e;
    trustedFlag = true;
    try { e = new G.PopStateEvent('popstate', { state: state }); } finally { trustedFlag = false; }
    dispatch(G, e);
    if (oldUrl !== newUrl && oldUrl.split('#')[0] === newUrl.split('#')[0]) {
      trustedFlag = true;
      try { e = new G.HashChangeEvent('hashchange', { oldURL: oldUrl, newURL: newUrl }); } finally { trustedFlag = false; }
      dispatch(G, e);
    }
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
    if (p && /^javascript:/.test(p[0])) {
      // Roda como um script da página; o valor não vira documento.
      var code = p[0].slice(11);
      try { code = decodeURIComponent(code.replace(/%(?![0-9a-f]{2})/gi, '%25')); } catch (e) { /* fica como está */ }
      setTimeout(function () { N.runUrl(code); }, 0);
      return;
    }
    if (p && p[9] && p[0].split('#')[0] === cur[0].split('#')[0]) { setHash(cur[0], p[0], replace); return; }
    N.navigate(u, replace);
  }
  location.ancestorOrigins = [];
  Object.defineProperty(G, 'location', {
    get: function () { return location; },
    set: function (v) { navTo(String(v), false); },
    configurable: false, enumerable: true
  });
  Object.defineProperty(D, 'location', {
    get: function () { return location; },
    set: function (v) { navTo(String(v), false); },
    configurable: true, enumerable: true
  });
  Object.setPrototypeOf(location, Location.prototype);
  G.Location = Location;

  var hist = {
    entries: [{ url: N.locHref(), state: null }],
    index: 0,
    // Guarda a rolagem da entrada de onde se sai.
    leave: function () { this.entries[this.index].y = N.viewport()[3]; },
    push: function (url, state) {
      this.leave();
      this.entries.length = this.index + 1;
      this.entries.push({ url: url, state: state });
      this.index++;
    }
  };
  var scrollRestoration = 'auto';
  var history = {
    get length() { return N.historyOthers() + hist.entries.length; },
    get state() { return hist.entries[hist.index].state; },
    get scrollRestoration() { return scrollRestoration; },
    set scrollRestoration(v) { v = String(v); if (v === 'auto' || v === 'manual') { scrollRestoration = v; N.scrollManual(v === 'manual'); } },
    pushState: function (state, title, url) {
      var s = clone(state, hasMap ? new Map() : null);
      var u = N.setUrl(url == null ? N.locHref() : String(url), true);
      hist.push(u, s);
    },
    replaceState: function (state, title, url) {
      var s = clone(state, hasMap ? new Map() : null);
      var u = N.setUrl(url == null ? N.locHref() : String(url), false);
      hist.entries[hist.index] = { url: u, state: s };
    },
    go: function (n) {
      n = Number(n) || 0;
      if (n === 0) { N.reload(); return; }
      // As entradas dos outros documentos são da aba: o navegador decide, e
      // volta por `__rushHistoryGo` se o destino é deste.
      if (!N.historyGo(n)) traverse(n);
    },
    back: function () { this.go(-1); },
    forward: function () { this.go(1); }
  };
  // Anda dentro deste documento.
  function traverse(n) {
    setTimeout(function () {
      var to = hist.index + Number(n), en = hist.entries[to];
      if (!en) return;
      var old = N.locHref();
      hist.leave();
      hist.index = to;
      N.setUrl(en.url, false);
      N.toFragment(true);
      fireTraverse(en.state, old, en.url);
      if (scrollRestoration === 'auto') N.historyScroll(en.y || 0);
    }, 0);
  }
  def(G, '__rushHistoryGo', traverse);
  G.history = history;

  // ---------------------------------------------------------- navigator
  // O mesmo de `rush_net::user_agent()`: Rush se apresenta como Rush.
  var UA = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Rush/@versao@';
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

  // Permissions API. Sem porta de plataforma tudo fica em 'prompt'; com
  // ela, `query` reflete o estado de verdade (platform.js).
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
      var st = Object.create(PermissionStatus.prototype);
      priv.set(st, { kind: 'perm', name: name, state: 'prompt' });
      st.onchange = null;
      return resolved(st);
    }
  });
  var permissionsObj = Object.create(Permissions.prototype);
  priv.set(permissionsObj, { kind: 'perms' });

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
    doNotTrack: null,
    webdriver: false,
    pdfViewerEnabled: false,
    connection: { effectiveType: '4g', rtt: 50, downlink: 10, saveData: false, addEventListener: function () {}, removeEventListener: function () {} },
    userAgentData: {
      brands: brands, mobile: false, platform: 'Windows',
      getHighEntropyValues: function () { return resolved({ brands: brands, mobile: false, platform: 'Windows', platformVersion: '15.0.0', architecture: 'x86', bitness: '64', model: '', uaFullVersion: '@versao@', fullVersionList: brands }); },
      toJSON: function () { return { brands: brands, mobile: false, platform: 'Windows' }; }
    },
    permissions: permissionsObj,
    plugins: pluginArray,
    mimeTypes: mimeTypeArray,
    userActivation: userActivationObj,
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
  getter(Navigator.prototype, 'maxTouchPoints', function () { privOf(this, 'nav'); return device[2] ? 5 : 0; });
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

  // @dom:cripto@ (crypto.js: crypto.subtle e CryptoKey; ver lib.rs)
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
      var h = Array.from(b, function (x) { return (x + 256).toString(16).slice(1); }).join('');
      return h.slice(0, 8) + '-' + h.slice(8, 12) + '-' + h.slice(12, 16) + '-' + h.slice(16, 20) + '-' + h.slice(20);
    },
    subtle: subtleCrypto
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

  G.performance = {
    timeOrigin: N.timeOrigin,
    now: function () { return N.now(); },
    addEventListener: function () {},
    removeEventListener: function () {},
    timing: timingObj,
    navigation: perfNavObj,
    toJSON: function () { return { timeOrigin: N.timeOrigin, timing: timingObj.toJSON(), navigation: { type: perfNavObj.type, redirectCount: perfNavObj.redirectCount } }; }
  };
  // mark, measure, getEntries e PerformanceObserver: ifaces.js.
  // ------------------------------------------------ TextEncoder/Decoder
  function TextEncoder() {}
  methods(TextEncoder.prototype, {
    encode: function (s) { return bytes(N.textEncode(s === undefined ? '' : String(s))); },
    encodeInto: function (s, dest) {
      s = String(s);
      if (!(dest instanceof G.Uint8Array)) throw new TypeError("Failed to execute 'encodeInto' on 'TextEncoder': parameter 2 is not of type 'Uint8Array'.");
      var b = N.textEncode(s), n = b.length;
      if (n > dest.length) {
        for (n = dest.length; n > 0 && (b[n] & 0xc0) === 0x80;) n--;
        b = b.subarray(0, n);
      }
      dest.set(b);
      return { read: n === 0 ? 0 : N.decodeStep(b, 'utf-8', 0)[0].length, written: n };
    }
  });
  getter(TextEncoder.prototype, 'encoding', function () { return 'utf-8'; });
  G.TextEncoder = TextEncoder;
  // `_rest`: bytes de um caractere que o próximo pedaço completa; `_open`:
  // no meio de uma sequência de `decode(…, {stream: true})`.
  function TextDecoder(label, opts) {
    var l = label === undefined ? 'utf-8' : N.encodingName(String(label));
    if (!l) throw new RangeError("Failed to construct 'TextDecoder': The encoding label provided ('" + label + "') is invalid.");
    def(this, '_label', l);
    def(this, '_fatal', !!(opts && opts.fatal));
    def(this, '_ignoreBOM', !!(opts && opts.ignoreBOM));
    def(this, '_rest', null);
    def(this, '_open', false);
  }
  methods(TextDecoder.prototype, {
    decode: function (buf, opts) {
      if (buf !== undefined && !(buf instanceof ArrayBuffer) && !ArrayBuffer.isView(buf) && !(G.SharedArrayBuffer && buf instanceof G.SharedArrayBuffer) && Object.prototype.toString.call(buf) !== '[object ArrayBuffer]') {
        throw new TypeError("Failed to execute 'decode' on 'TextDecoder': parameter 1 is not of type 'ArrayBuffer'.");
      }
      var stream = !!(opts && opts.stream), u = buf;
      if (this._rest) {
        var more = buf === undefined ? new Uint8Array(0) : ArrayBuffer.isView(buf) ? new Uint8Array(buf.buffer, buf.byteOffset, buf.byteLength) : new Uint8Array(buf);
        u = new Uint8Array(this._rest.length + more.length);
        u.set(this._rest);
        u.set(more, this._rest.length);
      } else if (u === undefined) u = new Uint8Array(0);
      var r = N.decodeStep(u, this._label, (this._fatal ? 1 : 0) + (stream ? 2 : 0) + (this._open || this._ignoreBOM ? 0 : 4));
      def(this, '_rest', null);
      if (!r) { def(this, '_open', false); throw new TypeError("Failed to execute 'decode' on 'TextDecoder': The encoded data was not valid."); }
      if (r[1]) def(this, '_rest', new Uint8Array(r[1]));
      def(this, '_open', stream && (this._open || r[0] !== ''));
      return r[0];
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
    return s;
  }
  function abortSignal(s, reason) {
    if (s._aborted) return;
    def(s, '_aborted', true);
    def(s, '_reason', reason === undefined ? new DOMException('signal is aborted without reason', 'AbortError') : reason);
    var e = new Event('abort');
    dispatch(s, e);
  }
  defineHandler(AbortSignal.prototype, 'abort');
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

  // @dom:mensagens@ (messages.js: clone estruturado, MessageChannel e
  // Web Workers; ver lib.rs)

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

  function FormData(form, submitter) {
    def(this, '_l', []);
    if (form === undefined) return;
    var F = "Failed to construct 'FormData': ";
    if (!(form instanceof G.HTMLFormElement)) throw new TypeError(F + "parameter 1 is not of type 'HTMLFormElement'.");
    if (submitter != null) {
      if (!(submitter instanceof G.HTMLElement) || !/^(submit|image)$/.test(submitter.type || '')) throw new TypeError(F + 'The specified element is not a submit button.');
      if (submitter.form !== form) throw new DOMException(F + 'The specified element is not owned by this form element.', 'NotFoundError');
    }
    var made = formEntries(form, submitter);
    if (!made) throw new DOMException(F + 'The form is constructing entry list.', 'InvalidStateError');
    def(this, '_l', made._l);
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

  // @dom:formularios@ (forms.js: o que um formulário envia)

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
  // `charset`: a codificação do formulário, se não for UTF-8.
  function multipart(fd, charset) {
    var bd = '----RushFormBoundary' + Math.random().toString(36).slice(2) + Math.random().toString(36).slice(2);
    function esc(s) { return String(s).replace(/\r/g, '%0D').replace(/\n/g, '%0A').replace(/"/g, '%22'); }
    var parts = [];
    fd._l.forEach(function (p) {
      var head = '--' + bd + '\r\nContent-Disposition: form-data; name="' + esc(p[0]) + '"';
      if (p[1] instanceof Blob) {
        head += '; filename="' + esc(p[1] instanceof File ? p[1].name : 'blob') + '"\r\nContent-Type: ' + (p[1].type || 'application/octet-stream');
        parts.push(head + '\r\n\r\n', p[1], '\r\n');
      } else {
        parts.push(head + '\r\n\r\n' + String(p[1]).replace(/\r?\n|\r/g, '\r\n') + '\r\n');
      }
    });
    parts.push('--' + bd + '--\r\n');
    if (charset) parts = parts.map(function (p) { return typeof p === 'string' ? N.encodeAs(p, charset) : p; });
    return { text: null, bytes: toBytes(parts), type: 'multipart/form-data; boundary=' + bd };
  }
  function bodyFrom(b) {
    if (b == null) return { text: '', bytes: null, type: null };
    if (typeof b === 'string') return { text: b, bytes: null, type: 'text/plain;charset=UTF-8' };
    if (b instanceof URLSearchParams) return { text: b.toString(), bytes: null, type: 'application/x-www-form-urlencoded;charset=UTF-8' };
    if (b instanceof Blob) return { text: null, bytes: b._b, type: b.type || null };
    if (b instanceof FormData) return multipart(b);
    if (b instanceof ReadableStream) return { text: null, bytes: null, type: null, stream: b };
    if (b instanceof ArrayBuffer || ArrayBuffer.isView(b)) return { text: null, bytes: toBytes([b]), type: null };
    return { text: String(b), bytes: null, type: 'text/plain;charset=UTF-8' };
  }

  function Request(input, init) {
    if (!new.target) throw new TypeError("Failed to construct 'Request': Please use the 'new' operator.");
    def(this, '_v', { destination: '', duplex: 'half', isHistoryNavigation: false });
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
    this._v.url = p[0];
    this._v.method = String(init.method || (bi && bi.method) || 'GET').toUpperCase();
    this._v.headers = new Headers(init.headers || (bi && bi.headers));
    this._v.signal = init.signal || (bi && bi.signal) || newSignal();
    this._v.credentials = init.credentials || (bi && bi.credentials) || 'same-origin';
    this._v.mode = init.mode || (bi && bi.mode) || 'cors';
    if (this.mode === 'navigate') throw new TypeError("Failed to construct 'Request': Cannot construct a Request with a RequestInit whose mode member is set as 'navigate'.");
    this._v.cache = init.cache || (bi && bi.cache) || 'default';
    this._v.redirect = init.redirect || (bi && bi.redirect) || 'follow';
    // Vazio é "sem Referer"; o endereço que a página escolher não muda nada.
    this._v.referrer = (init.referrer === undefined ? bi && bi.referrer : init.referrer) === '' ? '' : 'about:client';
    this._v.referrerPolicy = init.referrerPolicy || (bi && bi.referrerPolicy) || '';
    this._v.integrity = String(init.integrity || (bi && bi.integrity) || '');
    this._v.keepalive = !!init.keepalive;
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
      credentials: this.credentials, mode: this.mode, cache: this.cache, redirect: this.redirect,
      referrer: this.referrer, referrerPolicy: this.referrerPolicy,
      integrity: this.integrity
    });
  }
  slots(Request.prototype, 'url method headers signal credentials mode cache redirect referrer referrerPolicy integrity keepalive destination duplex isHistoryNavigation');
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
    if (!new.target) throw new TypeError("Failed to construct 'Response': Please use the 'new' operator.");
    def(this, '_v', {});
    init = init || {};
    var b = bodyFrom(body);
    if (b.stream && (b.stream._reader || b.stream._disturbed)) throw new TypeError("Failed to construct 'Response': Response body object should not be disturbed or locked");
    def(this, '_bt', b);
    def(this, '_nobody', body == null);
    if (b.stream) def(this, '_stream', b.stream);
    this._v.status = init.status === undefined ? 200 : init.status;
    this._v.statusText = init.statusText === undefined ? '' : String(init.statusText);
    this._v.headers = new Headers(init.headers);
    if (b.type && !this.headers.has('content-type')) this.headers.set('content-type', b.type);
    this._v.type = 'default';
    this._v.url = '';
    this._v.redirected = false;
  }
  slots(Response.prototype, 'status statusText headers type url redirected');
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
      r._v.url = this.url;
      r._v.type = this.type;
      r._v.redirected = this.redirected;
      return r;
    }
  });
  Response.json = function (data, init) {
    var r = new Response(JSON.stringify(data), init);
    r.headers.set('content-type', 'application/json');
    return r;
  };
  Response.error = function () { var r = new Response(null, { status: 0 }); r._v.type = 'error'; return r; };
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
      var blob = N.mayConnect(o.url) && blobUrls[o.url];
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
    var opts = [o.mode || 'cors', o.credentials || 'same-origin', o.redirect || 'follow', o.cache || 'default', last, o.by || 'fetch', o.referrerPolicy || '-', o.integrity || ''].join(' ');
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
      var blob = N.mayConnect(o.url) && blobUrls[o.url];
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
          mode: ri.mode, credentials: ri.credentials, redirect: ri.redirect, cache: ri.cache,
          referrerPolicy: ri.referrer === '' ? 'no-referrer' : ri.referrerPolicy,
          integrity: ri.integrity
        }, function (kind, a, b, c, d, e, f) {
          if (kind === 'head') {
            if (settled) return;
            settled = true;
            res = new Response(null, { status: a, statusText: b, headers: parseHeaders(d) });
            var nobody = ri.method === 'HEAD' || NULL_BODY[a] === 1;
            def(res, '_nobody', nobody);
            if (!nobody) { body = new NetBody(id); def(res, '_net', body); }
            res._v.url = c;
            res._v.type = f;
            res._v.redirected = !!e;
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
  var CHARSET = /charset\s*=\s*"?([^\s;"]+)/i;
  function XMLHttpRequest() {
    if (!new.target) throw new TypeError("Failed to construct 'XMLHttpRequest': Please use the 'new' operator.");
    def(this, '_v', {});
    this._v.readyState = 0;
    this._v.status = 0;
    this._v.statusText = '';
    this._v.responseText = '';
    this._v.response = '';
    this._v.responseType = '';
    this._v.responseURL = '';
    this._v.responseXML = null;
    this._v.timeout = 0;
    this._v.withCredentials = false;
    this._v.upload = Object.create(XMLHttpRequestUpload.prototype);
    def(this, '_h', []);
    def(this, '_rh', new Headers());
    def(this, '_id', 0);
    def(this, '_gen', 0);
  }
  var XMLHttpRequestEventTarget = domIface('XMLHttpRequestEventTarget', G.EventTarget);
  ['loadstart', 'progress', 'abort', 'error', 'load', 'timeout', 'loadend'].forEach(function (t) { defineHandler(XMLHttpRequestEventTarget.prototype, t); });
  var XMLHttpRequestUpload = domIface('XMLHttpRequestUpload', XMLHttpRequestEventTarget);
  XMLHttpRequest.prototype = Object.create(XMLHttpRequestEventTarget.prototype);
  Object.setPrototypeOf(XMLHttpRequest, XMLHttpRequestEventTarget);
  Object.defineProperty(XMLHttpRequest.prototype, Symbol.toStringTag, { value: 'XMLHttpRequest', configurable: true });
  defineHandler(XMLHttpRequest.prototype, 'readystatechange');
  slots(XMLHttpRequest.prototype, 'readyState status statusText responseURL response upload');
  slots(XMLHttpRequest.prototype, 'responseType timeout withCredentials', {
    responseType: function (v, old) { v = String(v); return ['', 'arraybuffer', 'blob', 'document', 'json', 'text'].indexOf(v) < 0 ? old : v; },
    timeout: function (v) { return v >>> 0; },
    withCredentials: Boolean
  });
  function xhrText(x, prop) {
    var v = x == null ? undefined : x._v;
    if (!v) throw new TypeError('Illegal invocation');
    if (v.responseType !== '' && v.responseType !== (prop === 'responseText' ? 'text' : 'document')) {
      throw new DOMException("Failed to read the '" + prop + "' property from 'XMLHttpRequest': The value is only accessible if the object's 'responseType' is '' or '" + (prop === 'responseText' ? 'text' : 'document') + "' (was '" + v.responseType + "').", 'InvalidStateError');
    }
    return v;
  }
  getter(XMLHttpRequest.prototype, 'responseText', function () { return xhrText(this, 'responseText').responseText; });
  getter(XMLHttpRequest.prototype, 'responseXML', function () {
    var v = xhrText(this, 'responseXML');
    if (v.readyState !== 4) return null;
    if (v.responseType === 'document') return v.response;
    if (v.responseXML === undefined) {
      var ct = this._mime || this._rh.get('content-type') || 'text/xml';
      v.responseXML = /xml/i.test(ct) ? xhrDocument(v.responseText, ct) : null;
    }
    return v.responseXML;
  });
  function xhrDocument(text, ct) {
    var type = /^\s*text\/html/i.test(ct) ? 'text/html' : 'application/xml';
    var d = new G.DOMParser().parseFromString(text, type);
    return type !== 'text/html' && d.getElementsByTagName('parsererror').length ? null : d;
  }
  ['UNSENT', 'OPENED', 'HEADERS_RECEIVED', 'LOADING', 'DONE'].forEach(function (n, i) { XMLHttpRequest[n] = i; XMLHttpRequest.prototype[n] = i; });
  function xhrFire(x, type) {
    var e = type === 'readystatechange' ? new Event(type) : new G.ProgressEvent(type, { lengthComputable: false });
    dispatch(x, e);
  }
  // Eventos de `upload`: o corpo vai de uma vez, então só há o fim.
  function xhrUpload(x, type, n) { if (x._up) dispatch(x._v.upload, new G.ProgressEvent(type, { lengthComputable: n > 0, loaded: n, total: n })); }
  function xhrState(x, n) { x._v.readyState = n; xhrFire(x, 'readystatechange'); }
  // Fim sem resposta (erro de rede, abort, tempo esgotado).
  function xhrFail(x, kind) {
    def(x, '_gen', x._gen + 1);
    if (x._id) { N.fetchAbort(x._id); def(x, '_id', 0); }
    x._v.status = 0;
    x._v.statusText = '';
    x._v.response = x.responseType === '' || x.responseType === 'text' ? '' : null;
    x._v.responseText = '';
    def(x, '_rh', new Headers());
    xhrState(x, 4);
    if (x._up) { xhrUpload(x, kind, 0); xhrUpload(x, 'loadend', 0); def(x, '_up', false); }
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
      this._v.status = 0;
      this._v.statusText = '';
      this._v.responseText = '';
      this._v.response = '';
      this._v.responseURL = '';
      this._v.responseXML = undefined;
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
    overrideMimeType: function (m) { def(this, '_mime', String(m)); },
    abort: function () {
      var busy = this._sent && this.readyState !== 4;
      if (busy) {
        def(this, '_sent', false);
        xhrFail(this, 'abort');
      } else {
        def(this, '_gen', this._gen + 1);
      }
      if (this.readyState === 4) this._v.readyState = 0;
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
      def(x, '_up', false);
      if (!x._sync) xhrFire(x, 'loadstart');
      if (bt && !x._sync && (x._v.upload.__ls || x._v.upload.__on)) { def(x, '_up', true); xhrUpload(x, 'loadstart', 0); }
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
        redirect: 'follow', cache: 'default', sync: x._sync, by: 'xhr'
      }, function (err, status, statusText, url, hdrs, bid, redirected, type, raw) {
        if (timer) clearTimeout(timer);
        if (x._gen !== gen) { if (bid) N.bodyFree(bid); return; }
        def(x, '_id', 0);
        def(x, '_sent', false);
        if (err) {
          if (x._sync) { def(x, '_serr', true); x._v.readyState = 4; return; }
          xhrFail(x, 'error');
          return;
        }
        x._v.status = status;
        x._v.statusText = statusText;
        x._v.responseURL = url;
        if (x._up) {
          var sent = bt.bytes ? bt.bytes.length : N.textEncode(bt.text || '').length;
          xhrUpload(x, 'progress', sent); xhrUpload(x, 'load', sent); xhrUpload(x, 'loadend', sent);
          def(x, '_up', false);
        }
        def(x, '_rh', parseHeaders(hdrs));
        var ct = x._mime || x._rh.get('content-type') || '';
        xhrState(x, 2);
        xhrState(x, 3);
        var rt = x.responseType;
        if (rt === 'arraybuffer' || rt === 'blob') {
          var u = bytes(raw || N.bodyBytes(bid));
          x._v.response = rt === 'blob' ? new Blob([u], { type: ct }) : (u.buffer || u);
        } else {
          // Texto em `x-user-defined` é o jeito antigo de ler binário. JSON é
          // sempre UTF-8.
          var cs = rt !== 'json' && (CHARSET.exec(x._mime || '') || CHARSET.exec(x._rh.get('content-type') || ''));
          var t = N.textDecode(raw || N.bodyBytes(bid), cs ? cs[1] : undefined);
          x._v.responseText = t;
          if (rt === 'document') x._v.response = xhrDocument(t, ct);
          else if (rt === 'json') { try { x._v.response = JSON.parse(t); } catch (e) { x._v.response = null; } }
          else x._v.response = t;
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
      return entry(MutationRecord, {
        type: r[0], target: r[1], addedNodes: r[2], removedNodes: r[3], previousSibling: r[4],
        nextSibling: r[5], attributeName: r[6], attributeNamespace: null, oldValue: r[7]
      });
    });
  }
  slots(MutationRecord.prototype, 'type target addedNodes removedNodes previousSibling nextSibling attributeName attributeNamespace oldValue');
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
  fields(DOMRectReadOnly.prototype, 'x y width height top right bottom left');
  fields(DOMRect.prototype, 'x y width height');
  G.DOMRectReadOnly = DOMRectReadOnly;
  G.DOMRect = DOMRect;

  function parseMargin(m, name) {
    var p = m === undefined ? [] : String(m).trim().split(/\s+/).filter(Boolean);
    if (!p.length) p = ['0px'];
    if (p.length > 4 || !p.every(function (x) { return /^[+-]?(\d+\.?\d*|\.\d+)(e[+-]?\d+)?(px|%)$/i.test(x) || +x === 0; })) {
      throw new DOMException("Failed to construct 'IntersectionObserver': " + name + ' must be specified in pixels or percent.', 'SyntaxError');
    }
    p = p.map(function (x) { return parseFloat(x) + (/%$/.test(x) ? '%' : 'px'); });
    while (p.length < 4) p.push(p[p.length === 3 ? 1 : 0]);
    return p.join(' ');
  }
  function entry(C, v) { var e = Object.create(C.prototype); def(e, '_v', v); return e; }

  function IntersectionObserver(cb, opts) {
    if (typeof cb !== 'function') throw new TypeError("Failed to construct 'IntersectionObserver': parameter 1 is not of type 'Function'.");
    opts = opts || {};
    if (opts.root && opts.root.nodeType !== 1 && opts.root.nodeType !== 9) throw new TypeError("Failed to construct 'IntersectionObserver': Failed to read the 'root' property from 'IntersectionObserverInit': The provided value is not of type '(Document or Element)'.");
    def(this, '_cb', cb);
    def(this, '_t', []);
    def(this, '_q', []);
    var th = opts.threshold === undefined ? [0] : [].concat(opts.threshold).map(Number);
    if (!th.length) th = [0];
    if (th.some(function (x) { return x !== x; })) throw new TypeError("Failed to construct 'IntersectionObserver': Failed to read the 'threshold' property from 'IntersectionObserverInit': The provided double value is non-finite.");
    if (th.some(function (x) { return x < 0 || x > 1; })) throw new RangeError("Failed to construct 'IntersectionObserver': Threshold values must be numbers between 0 and 1");
    def(this, '_v', {
      root: opts.root || null, rootMargin: parseMargin(opts.rootMargin, 'rootMargin'), scrollMargin: parseMargin(opts.scrollMargin, 'scrollMargin'),
      thresholds: Object.freeze(th.sort(function (a, b) { return a - b; })), delay: Number(opts.delay) || 0, trackVisibility: !!opts.trackVisibility
    });
  }
  slots(IntersectionObserver.prototype, 'root rootMargin scrollMargin thresholds delay trackVisibility');
  methods(IntersectionObserver.prototype, {
    observe: function (el) {
      if (!el || el.nodeType !== 1) throw new TypeError("Failed to execute 'observe' on 'IntersectionObserver': parameter 1 is not of type 'Element'.");
      if (this._t.some(function (t) { return t.el === el; })) return;
      this._t.push({ el: el, last: null });
      if (geoObservers.indexOf(this) < 0) geoObservers.push(this);
      scheduleGeo();
    },
    unobserve: function (el) { def(this, '_t', this._t.filter(function (t) { return t.el !== el; })); },
    disconnect: function () { def(this, '_t', []); var i = geoObservers.indexOf(this); if (i >= 0) geoObservers.splice(i, 1); },
    takeRecords: function () { var q = this._q; def(this, '_q', []); return q; },
    _check: function () {
      var self = this, th = this.thresholds;
      var root = this.root && this.root.nodeType === 1 ? this.root : null;
      this._t.forEach(function (t) {
        var g = N.intersect(t.el, root, self.rootMargin, self.scrollMargin);
        // Ainda sem layout: a resposta (e a primeira notícia) espera por
        // ele. Dar tudo como visível carregava de uma vez as imagens
        // preguiçosas da página inteira.
        if (g === null) return;
        var r = g ? g.slice(0, 4) : [0, 0, 0, 0], p = g && g.length > 8 ? g.slice(8) : null;
        var area = r[2] * r[3], ratio = !p ? 0 : area > 0 ? Math.min(1, p[2] * p[3] / area) : 1;
        var step = p ? th.filter(function (x) { return x <= ratio; }).length : 0;
        // Como no Chrome e no Firefox: abaixo do primeiro limite ainda não
        // conta como interseção.
        if (t.last === step) return;
        t.last = step;
        self._q.push(entry(IntersectionObserverEntry, {
          target: t.el, time: N.now(), isIntersecting: step > 0, isVisible: false,
          intersectionRatio: ratio, boundingClientRect: rectObj(r),
          intersectionRect: rectObj(p || [0, 0, 0, 0]),
          rootBounds: rectObj(g ? g.slice(4, 8) : [0, 0, 0, 0])
        }));
      });
    },
    _deliver: function () {
      var self = this, list = this.takeRecords();
      if (list.length) callListener(function () { return self._cb.call(self, list, self); }, self);
    }
  });
  function IntersectionObserverEntry() { illegal(); }
  slots(IntersectionObserverEntry.prototype, 'time rootBounds boundingClientRect intersectionRect isIntersecting isVisible intersectionRatio target');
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
      var fresh = N.layoutState() === 2;
      this._t.forEach(function (t) {
        var r = N.rect(t.el);
        // Sem caixa num layout velho: o elemento é novo. O `afterLayout`
        // chama de novo, já com a medida.
        if (!r && !fresh) return;
        r = r || [0, 0, 0, 0];
        var key = r[2] + 'x' + r[3];
        if (t.last === key) return;
        t.last = key;
        // Caixa de conteúdo: sem as bordas, a barra de rolagem e o `padding`.
        var c = t.el.nodeType === 1 && !(t.el instanceof G.SVGElement) ? N.contentBox(t.el) : null;
        var cr = c || [0, 0, r[2], r[3]], dpr = G.devicePixelRatio || 1;
        var size = function (w, h) { return Object.freeze([entry(ResizeObserverSize, { inlineSize: w, blockSize: h })]); };
        entries.push(entry(ResizeObserverEntry, {
          target: t.el, contentRect: rectObj(cr), borderBoxSize: size(r[2], r[3]), contentBoxSize: size(cr[2], cr[3]),
          devicePixelContentBoxSize: size(Math.round(cr[2] * dpr), Math.round(cr[3] * dpr))
        }));
      });
      var self = this;
      if (entries.length) callListener(function () { return self._cb.call(self, entries, self); }, self);
    }
  });
  function ResizeObserverEntry() { illegal(); }
  slots(ResizeObserverEntry.prototype, 'target contentRect borderBoxSize contentBoxSize devicePixelContentBoxSize');
  function ResizeObserverSize() { illegal(); }
  slots(ResizeObserverSize.prototype, 'inlineSize blockSize');
  G.ResizeObserverSize = ResizeObserverSize;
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
    var list = geoObservers.slice();
    list.forEach(function (o) { o._check(); });
    list.forEach(function (o) { if (o._deliver) o._deliver(); });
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
  // @dom:nos@ (dom.js: elementos personalizados, atributos, shadow DOM,
  // travessias, Range, tabelas, DOMParser...; ver lib.rs)

  // ------------------------------------------------------ CSS e folhas
  G.CSS = {
    supports: function (a, b) { return b === undefined ? N.cssSupports(String(a)) : N.cssSupports(String(a), String(b)); },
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
    registerProperty: function (def) {
      var fail = "Failed to execute 'registerProperty' on 'CSS': ";
      if (Object(def) !== def) throw new TypeError(fail + "The provided value is not of type 'PropertyDefinition'.");
      ['inherits', 'name'].forEach(function (k) {
        if (def[k] === undefined) throw new TypeError(fail + "Failed to read the '" + k + "' property from 'PropertyDefinition': Required member is undefined.");
      });
      var name = String(def.name);
      var bad = N.registerProperty(name, def.syntax === undefined ? '*' : String(def.syntax), !!def.inherits,
        def.initialValue === undefined ? undefined : String(def.initialValue));
      if (bad === 1) throw new DOMException(fail + 'The definition of ' + name + ' is not valid.', 'SyntaxError');
      if (bad === 2) throw new DOMException(fail + 'The name provided has already been registered.', 'InvalidModificationError');
    }
  };
  // @dom:cssom@ (cssom.js: folhas e regras; ver lib.rs)

  // @dom:svg@ (svg.js: geometria e interfaces do SVG; ver lib.rs)
  // @dom:atributos@ (attrs.js: tokens, popovers, comandos; ver lib.rs)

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
    for (var n = el; n && n.nodeType === 1; n = n.assignedSlot || n.parentElement || n.getRootNode().host) if (tags.indexOf(n.localName) >= 0) return n;
    return null;
  }
  function submitForm(form, submitter, checked) {
    var novalidate = form.hasAttribute('novalidate') || !!submitter && submitter.hasAttribute('formnovalidate');
    // Quem tentou enviar já pode ver os erros (`:user-invalid`).
    Array.from(form.elements).forEach(function (el) { N.setControl(el, 4, true); });
    if (!checked && !novalidate && !reportForm(form)) return;
    N.formSubmitting(form);
    trustedFlag = true;
    var e;
    try { e = new G.SubmitEvent('submit', { bubbles: true, cancelable: true, submitter: submitter || null }); } finally { trustedFlag = false; }
    if (!dispatch(form, e)) return;
    var how = String(submitter && submitter.getAttribute('formmethod') || form.getAttribute('method') || '').toLowerCase();
    var dlg = how === 'dialog' && closestTag(form, ['dialog']);
    if (dlg) { if (dlg.open) dlg.close(submitter ? submitter.value : undefined); return; }
    // Os campos e a navegação (GET, POST, multipart) são do `dom.rs`.
    N.formSubmit(form, submitter || null);
  }

  // Clique: pré-ativação (caixas marcam antes do evento), `click` e, se
  // ninguém cancelou, a ação do elemento. `byUser`: veio da entrada real (o
  // embutidor segue o link e abre o `<select>` sozinho).
  var ACTIVE = ['a', 'area', 'button', 'input', 'select', 'textarea', 'label', 'summary'];
  function activeAt(t) {
    var n = closestTag(t, ACTIVE);
    while (n && (n.localName === 'a' || n.localName === 'area') && !n.hasAttribute('href')) n = closestTag(n.parentElement, ACTIVE);
    return n;
  }
  function clickOn(target, make, byUser) {
    var el = activeAt(target);
    if (el && N.isDisabled(el)) return true;
    var post = el && preActivate(el);
    var e = make(), ok = dispatch(target, e);
    if (post) {
      if (ok && make !== makeClick) N.typed(el);
      post(ok);
    }
    if (ok && el) activate(el, target, byUser, e.isTrusted && e.screenX | e.screenY ? [e.offsetX, e.offsetY] : null);
    return ok;
  }
  function makeClick() { return new MouseEvent('click', { bubbles: true, cancelable: true, composed: true, view: G, detail: 1 }); }
  function trustedClick() { return trusted(G.PointerEvent, 'click', { bubbles: true, cancelable: true, composed: true, view: G, detail: 1 }); }
  function activate(el, target, byUser, at) {
    var type = (el.getAttribute('type') || '').toLowerCase();
    switch (el.localName) {
      case 'label':
        var ctl = labelControl(el);
        if (!ctl || ctl === target || ctl.contains(target)) return;
        if (byUser) ctl.focus();
        clickOn(ctl, byUser ? trustedClick : makeClick, false);
        return;
      case 'summary':
        var d = el.parentElement;
        if (d && d.localName === 'details' && Array.from(d.children).filter(function (c) { return c.localName === 'summary'; })[0] === el) d.open = !d.open;
        return;
      case 'button':
        type = type || 'submit';
        // falls through
      case 'input':
        var form = el.form;
        if (type === 'file' && el.localName === 'input') { N.pickFile(el); return; }
        if (type === 'color' && el.localName === 'input') { if (hasActivation()) N.openPicker(el); return; }
        if (form && (type === 'submit' || type === 'image')) {
          if (type === 'image') def(el, '__clickAt', at || null);
          if (form.isConnected) submitForm(form, el);
        }
        else if (form && type === 'reset') form.reset();
        else runCommand(el);
        return;
      case 'a':
      case 'area':
        if (byUser) return;
        if (el.hasAttribute('download')) { if (el.href) N.download(el.href, el.getAttribute('download')); return; }
        var to = el.getAttribute('target') || '';
        if (!to || to.toLowerCase() === '_self') navTo(el.href, false);
        else if (N.targetNavigate(el.href, to)) return;
        else if (/^_(top|parent)$/i.test(to)) navTo(el.href, false);
        else G.open(el.href, to, el.relList.contains('opener') ? '' : 'noopener');
    }
  }
  function preActivate(input) {
    if (input.localName !== 'input') return null;
    var type = (input.getAttribute('type') || '').toLowerCase();
    if (type === 'checkbox') {
      var old = input.checked, half = input.indeterminate;
      input.checked = !old;
      input.indeterminate = false;
      return function (ok) { if (!ok) { input.checked = old; input.indeterminate = half; } else changed(input); };
    }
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
    dispatch(input, trusted(Event, 'input', { bubbles: true, composed: true }));
    dispatch(input, trusted(Event, 'change', { bubbles: true }));
  }
  def(G.HTMLElement.prototype, 'click', function () { if (!N.isDisabled(this)) clickOn(this, makeClick, false); });
  // Enter num campo de texto: clica no botão padrão do formulário ou, sem
  // botão, envia se for o único campo.
  function implicitSubmit(el) {
    var form = el.form;
    if (!form) return;
    var all = Array.from(form.elements);
    var btn = all.filter(function (c) { return (c.localName === 'button' || c.localName === 'input') && (c.type === 'submit' || c.type === 'image'); })[0];
    if (btn) { if (!N.isDisabled(btn)) clickOn(btn, trustedClick, false); return; }
    var texts = all.filter(function (c) { return c.localName === 'input' && /^(text|search|tel|url|email|password|date|month|week|time|datetime-local|number)$/.test(c.type); });
    if (texts.length < 2) submitForm(form, null);
  }

  // Fullscreen API: platform.js (@plataforma@).
  // @dom:xpath@ (xpath.js: document.evaluate, XPathEvaluator; ver lib.rs)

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
    // Cópia: os `finish` da página cancelam e criam animações no meio.
    var list = waapiAnims.slice();
    for (var i = 0; i < list.length; i++) {
      var a = list[i];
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
    }
    waapiAnims = waapiAnims.filter(function (a) { return a.playState === 'running'; });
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
    requestPointerLock: function () {},
    checkVisibility: function () { return !!N.rect(this); },
    computedStyleMap: function () { return { get: function () { return null; } }; }
  });
  // @dom:animacoes@ (anims.js: eventos e objetos das animações do CSS)
  // @dom:canvas@
  // @dom:webgl@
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
    getContext: function (kind, attrs) {
      var k = String(kind);
      if (k === 'webgl' || k === 'experimental-webgl' || k === 'webgl2') return this.__ctx2d ? null : webglContext(this, k, attrs);
      if (String(kind || '').toLowerCase() !== '2d' || this.__ctxgl) return null;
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
  'addsourcebuffer removesourcebuffer'.split(' ').forEach(function (t) { defineHandler(SourceBufferList.prototype, t); });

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
  'updatestart update updateend error abort'.split(' ').forEach(function (t) { defineHandler(SourceBuffer.prototype, t); });

  function MediaSource() {
    def(this, '_el', -1);
    def(this, '_st', 'closed');
    def(this, '_dur', NaN);
    def(this, '_url', null);
    def(this, 'sourceBuffers', new SourceBufferList());
    def(this, 'activeSourceBuffers', new SourceBufferList());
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
  'sourceopen sourceended sourceclose'.split(' ').forEach(function (t) { defineHandler(MediaSource.prototype, t); });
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
    setSinkId: function () { return resolved(undefined); },
    fastSeek: function (t) { this.currentTime = t; },
    captureStream: function () { return null; }
  });
  // @midia:eme@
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
  // As ligações internas chamam estas funções, não `contentDocument` e
  // `contentWindow`: filtros de anúncio trocam as propriedades por versões que
  // leem `contentWindow.document`, e as duas se chamariam sem fim.
  function frameDocument(fr) {
    if (!fr.__idoc) {
      var html = fr.getAttribute('srcdoc') || '<!doctype html><html><head></head><body></body></html>';
      fr.__idoc = new G.DOMParser().parseFromString(html, 'text/html');
      def(fr.__idoc, '__frame', fr);
      try { Object.defineProperty(fr.__idoc, 'defaultView', { get: function () { return frameWindowOf(fr); }, configurable: true }); } catch (e) {}
    }
    return fr.__idoc;
  }
  getter(G.HTMLIFrameElement.prototype, 'contentDocument', function () { return frameDocument(this); });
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
    return function (data, targetOrigin, transfer) {
      var origin = location.origin || '';
      if (targetOrigin && typeof targetOrigin === 'object') { transfer = targetOrigin.transfer; targetOrigin = targetOrigin.targetOrigin; }
      var m = cloneMessage(data, transfer);
      if (targetOrigin && targetOrigin !== '*' && targetOrigin !== '/' && targetOrigin !== origin) return;
      N.postTask(function () {
        var e = messageEvent(m, { origin: origin, source: G });
        if (typeof w.onmessage === 'function') callListener(w.onmessage, w, e);
        dispatch(w, e);
      });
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
      if (same) getter(w, 'document', function () { return frameDocument(fr); });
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
      getter(w, 'document', function () { return frameDocument(fr); });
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
  function frameWindowOf(fr) {
    if (!fr.isConnected) return null;
    var same = frameSameOrigin(fr);
    if (!fr.__iwin || fr.__iwinSame !== same) {
      def(fr, '__iwin', frameWindow(fr, same));
      def(fr, '__iwinSame', same);
    }
    return fr.__iwin;
  }
  getter(G.HTMLIFrameElement.prototype, 'contentWindow', function () { return frameWindowOf(this); });

  // @dom:quadros@ (frames.js: janelas de quadros noutro processo; ver
  // lib.rs)

  // @dom:interfaces@ (ifaces.js: listas de arquivos, validação de
  // formulários, desempenho, faixas de texto...; ver lib.rs)

  // Janelas abertas por esta página: o que ela pode fazer com cada uma.
  // Outro processo, então `document` fica de fora, como entre origens.
  var childSeq = 0, childWins = Object.create(null), childNames = Object.create(null);
  function childWindow(id) {
    var w = { closed: false, opener: G };
    var go = function (u) { if (!w.closed) N.windowOp(id, 'navigate', String(u)); };
    var loc = { assign: go, replace: go, reload: function () {}, toString: function () { return ''; } };
    getter(loc, 'href', function () { return ''; }, go);
    getter(w, 'location', function () { return loc; }, go);
    w.window = w.self = w;
    w.close = function () { if (!w.closed) N.windowOp(id, 'close'); };
    w.focus = function () { if (!w.closed) N.windowOp(id, 'focus'); };
    w.blur = function () {};
    w.postMessage = function (data, targetOrigin) {
      if (targetOrigin && typeof targetOrigin === 'object') targetOrigin = targetOrigin.targetOrigin;
      var json = JSON.stringify(data === undefined ? null : data);
      N.postMessageChild(json, targetOrigin == null ? '*' : String(targetOrigin));
    };
    return w;
  }
  def(G, '__rush_window_closed', function (id) {
    var w = childWins[id];
    if (w) { w.closed = true; delete childWins[id]; }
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
  getter(G.HTMLDialogElement.prototype, 'open', function () { return this.hasAttribute('open'); }, function (v) { if (v) this.setAttribute('open', ''); else this.removeAttribute('open'); });

  // @plataforma@ (platform.js: armazenamento, permissões, notificações,
  // área de transferência, tela cheia, Media Session...; ver lib.rs)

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
  // Num worker, o objeto global perde agora o que é de janela.
  if (N.workerName() !== null) enterDedicatedWorker(N.workerName());
  else if (HAS_PLATFORM && N.isServiceWorker()) { hideWindow(); scopeInterfaces('ServiceWorkerGlobalScope'); }
  else windowProps();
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
    // Clique real (ou do teclado, sem `init`) em `target`.
    click: function (target, init, byUser) {
      if (init) init.view = G;
      lastActivation = N.now();
      return clickOn(target, init ? function () { return trusted(G.PointerEvent, 'click', init); } : trustedClick, byUser);
    },
    implicitSubmit: implicitSubmit,
    stepField: stepField,
    escape: escapeCloses,
    detailsToggle: function (el, open) {
      if (open && el.name) {
        el.getRootNode().querySelectorAll('details[open]').forEach(function (o) { if (o !== el && o.name === el.name) o.open = false; });
      }
      queueToggle(el, open ? 'closed' : 'open', open ? 'open' : 'closed');
    },
    // Entrada real do usuário. `kind`: classe do evento; devolve `false` se
    // o padrão foi cancelado.
    input: function (kind, target, type, init) {
      init.view = G;
      if (ACTIVATES[type] && !(type === 'keydown' && init.key === 'Escape')) lastActivation = N.now();
      var C = G[kind] || Event;
      if (type === 'pointerdown') lightDismiss(target);
      return dispatch(target, trusted(C, type, init));
    },
    // Edição (edit.js) e seleção.
    dragStart: dragStart, dragOver: dragOver, dragLeave: function () { leaveDrag(null, null); }, dragDrop: dragDrop, dragTell: dragTell, dragEnd: dragEnd,
    edit: Editing.edit, copy: Editing.copy, paste: Editing.paste, composeRich: Editing.compose,
    selectAll: Editing.selectAll, fieldInput: Editing.field, editSteps: Editing.steps, selectedText: Editing.selected,
    select: function (a, ao, b, bo) { if (a) selNew(a, ao, b, bo); else selSet(null); },
    pageSelected: function () { selText(); selChanged(); },
    ce: ceReact,
    attrNode: attrNode,
    // Formulário com `target=_blank`.
    openTab: function (url) { G.open(url, '_blank', 'noopener'); },
    // `true`: a página pediu para avisar a pessoa antes de sair.
    beforeUnload: function () {
      var e = trusted(G.BeforeUnloadEvent, 'beforeunload', { cancelable: true });
      return (!dispatch(G, e) || e.returnValue !== '') && !(FR && !(FR[4] & 64));
    },
    goFragment: function (url) { navTo(url, false); },
    frameTree: readTree,
    frameMessage: frameMessage,
    framePort: framePort,
    // O modo responsivo mudou a tela imitada.
    deviceChanged: function () {
      device = N.device();
      G.devicePixelRatio = device[1];
      touchHandlers(device[2]);
      mediaChanged();
    },
    // Um dedo na tela (modo responsivo). `phase`: start, move, end, cancel
    // ou take (a rolagem assumiu o gesto). Devolve `false` se a página
    // cancelou o evento de toque.
    touch: function (phase, target, x, y, mods, free) {
      var at = { bubbles: true, cancelable: true, composed: true, view: G, clientX: x, clientY: y, screenX: x, screenY: y,
        ctrlKey: !!(mods & 1), shiftKey: !!(mods & 2), altKey: !!(mods & 4), metaKey: !!(mods & 8) };
      function pointer(type, bubbles) {
        var i = Object.assign({}, at, { bubbles: bubbles, cancelable: bubbles && type !== 'pointercancel', pointerId: 2, pointerType: 'touch', isPrimary: true,
          width: 23, height: 23, pressure: phase === 'end' || phase === 'cancel' ? 0 : 0.5,
          button: type === 'pointermove' ? -1 : 0, buttons: phase === 'start' || phase === 'move' ? 1 : 0 });
        if (type === 'pointerdown' || type === 'pointerup') lastActivation = N.now();
        dispatch(touchCapture(Object.assign({}, i, { cancelable: false })) || target, trusted(G.PointerEvent, type, i));
        if (type === 'pointerup' || type === 'pointercancel') { touchDown = false; touchWanted = null; touchCapture(i); }
      }
      if (phase === 'take') { pointer('pointercancel', true); pointer('pointerout', true); pointer('pointerleave', false); return true; }
      if (phase === 'start') { touchDown = true; pointer('pointerover', true); pointer('pointerenter', false); pointer('pointerdown', true); }
      else if (!free) {
        pointer(phase === 'move' ? 'pointermove' : phase === 'end' ? 'pointerup' : 'pointercancel', true);
        if (phase !== 'move') { pointer('pointerout', true); pointer('pointerleave', false); }
      }
      var s = N.viewport();
      var t = new G.Touch({ identifier: 0, target: target, clientX: x, clientY: y, screenX: x, screenY: y, pageX: x + s[2], pageY: y + s[3], radiusX: 11.5, radiusY: 11.5, force: 1 });
      function list(a) { def(a, 'item', function (i) { return this[i] || null; }); return a; }
      var down = phase === 'start' || phase === 'move';
      if (phase === 'end') lastActivation = N.now();
      return dispatch(target, trusted(G.TouchEvent, 'touch' + phase, Object.assign({}, at, {
        cancelable: phase !== 'cancel' && !free, touches: list(down ? [t] : []), targetTouches: list(down ? [t] : []), changedTouches: list([t])
      })));
    },
    // Um passo da roda. Devolve `false` se a página o cancelou.
    wheel: function (target, x, y, dx, dy, mods, cancelable) {
      return dispatch(target, trusted(G.WheelEvent, 'wheel', { bubbles: true, cancelable: cancelable, composed: true, view: G,
        clientX: x, clientY: y, screenX: x, screenY: y + 85, deltaX: dx, deltaY: dy, deltaMode: 0,
        ctrlKey: !!(mods & 1), shiftKey: !!(mods & 2), altKey: !!(mods & 4), metaKey: !!(mods & 8) }));
    },
    moDeliver: function (id, list) {
      var o = observers[id];
      if (!o) return;
      var recs = records(list);
      callListener(function () { return o._cb.call(o, recs, o); }, o);
    },
    afterLayout: afterLayout,
    fontsChanged: fontsChanged,
    resourceTimings: perfPull,
    formBody: formBody,
    animEvent: animEvent,
    animDone: animDone,
    idleDeadline: idleDeadline,
    workerDispatch: workerDispatch,
    workerReceive: workerReceive,
    workerModule: workerModule,
    mediaChanged: mediaChanged,
    // Texto do IME: `kind` é o evento de composição, ou o `inputType`.
    compose: function (target, kind, data, composing) {
      if (kind.slice(0, 11) === 'composition') {
        dispatch(target, trusted(G.CompositionEvent, kind, { bubbles: true, composed: true, cancelable: kind === 'compositionstart', data: data }));
      } else {
        dispatch(target, trusted(G.InputEvent, 'input', { bubbles: true, composed: true, data: data, inputType: kind, isComposing: composing }));
      }
    },
    resized: function () { mediaChanged(); dispatch(G, trusted(UIEvent, 'resize', {})); dispatch(G.visualViewport, trusted(Event, 'resize', {})); runGeo(); },
    scrolled: function () { dispatch(D, trusted(Event, 'scroll', { bubbles: true })); onScrollGeo(); },
    // Uma caixa com rolagem própria: o evento não sobe.
    boxScrolled: function (el) { dispatch(el, trusted(Event, 'scroll', {})); onScrollGeo(); },
    // A rolagem parou (`null`: a da janela).
    scrollEnded: function (el) { dispatch(el || D, trusted(Event, 'scrollend', { bubbles: !el })); },
    rejection: function (promise, reason) {
      var e = trusted(G.PromiseRejectionEvent, 'unhandledrejection', { cancelable: true, promise: promise, reason: reason });
      if (dispatch(G, e)) N.error('Uncaught (in promise) ' + errText(reason), reason);
    },
    violation: function (doc, blocked, directive, policy, sample, how) {
      dispatch(D, trusted(G.SecurityPolicyViolationEvent, 'securitypolicyviolation', {
        bubbles: true, composed: true, documentURI: doc, referrer: D.referrer || '', blockedURI: blocked,
        effectiveDirective: directive, violatedDirective: directive, originalPolicy: policy, sample: sample, disposition: how
      }));
    },
    exception: reportException,
    errorEvent: errorEvent,
    platform: function (name, data) { platformDispatch(name, data); },
    storage: function (key, oldV, newV) { dispatch(G, trusted(G.StorageEvent, 'storage', { key: key, oldValue: oldV, newValue: newV, url: N.locHref(), storageArea: G.localStorage })); }
  };
})
