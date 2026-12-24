  // DOM em JS (colado no prelúdio por lib.rs): elementos personalizados,
  // atributos como nós, shadow DOM e slots, travessias, intervalos, tabelas,
  // documentos secundários. As partes que dependem da árvore são nativas
  // (nodes.rs, ranges.rs).

  function illegalInvocation() { throw new TypeError('Illegal invocation'); }
  function domIface(name, parent, ctor) {
    var C = ctor || function () { throw new TypeError("Illegal constructor"); };
    Object.defineProperty(C, 'name', { value: name, configurable: true });
    C.prototype = Object.create(parent ? parent.prototype : Object.prototype);
    def(C.prototype, 'constructor', C);
    if (parent) Object.setPrototypeOf(C, parent);
    tag(C.prototype, name);
    def(G, name, C);
    return C;
  }
  function tag(p, name) { Object.defineProperty(p, Symbol.toStringTag, { value: name, configurable: true }); }
  // `[object HTMLDivElement]`, `[object NodeList]`...
  Object.getOwnPropertyNames(G).forEach(function (k) {
    if (!/^(HTML|SVG|MathML|XML|CSS|DOM)?[A-Z]\w*$/.test(k)) return;
    var d = Object.getOwnPropertyDescriptor(G, k);
    var p = d && typeof d.value === 'function' && d.value.prototype;
    if (p && (p instanceof G.Node || /^(Node|EventTarget|NodeList|RadioNodeList|HTMLCollection|HTMLFormControlsCollection|HTMLOptionsCollection|NamedNodeMap|DOMTokenList|CSSStyleDeclaration|Window|Event|\w+Event)$/.test(k)) && !Object.prototype.hasOwnProperty.call(p, Symbol.toStringTag)) tag(p, k);
  });
  [G.NodeList, G.HTMLCollection, G.NamedNodeMap].forEach(function (C) {
    def(C.prototype, Symbol.iterator, Array.prototype[Symbol.iterator]);
  });

  // ------------------------------------------------- customElements
  var ceDefs = Object.create(null);
  var ceByCtor = new Map();
  var ceWaiters = Object.create(null);
  var ceQuiet = false;
  function htmlCtor(name) {
    var old = G[name];
    var C = function () {
      var nt = new.target;
      var d = nt && nt !== C && ceByCtor.get(nt);
      if (!d) throw new TypeError("Failed to construct '" + name + "': Illegal constructor");
      var proto = nt.prototype;
      if (d.stack.length) {
        var el = d.stack[d.stack.length - 1];
        if (el === null) throw new DOMException("Failed to construct '" + name + "': This instance is already constructed", 'InvalidStateError');
        Object.setPrototypeOf(el, proto);
        d.stack[d.stack.length - 1] = null;
        return el;
      }
      var made;
      ceQuiet = true;
      try { made = D.createElement(d.local); } finally { ceQuiet = false; }
      if (d.local !== d.name) made.setAttribute('is', d.name);
      Object.setPrototypeOf(made, proto);
      def(made, '__ce', d);
      return made;
    };
    C.prototype = old.prototype;
    def(old.prototype, 'constructor', C);
    Object.defineProperty(C, 'name', { value: name, configurable: true });
    Object.setPrototypeOf(C, name === 'HTMLElement' ? G.Element : Object.getPrototypeOf(old.prototype).constructor);
    def(G, name, C);
  }
  htmlCtor('HTMLElement');
  htmlCtor('HTMLMediaElement');
  Object.getOwnPropertyNames(G).forEach(function (k) {
    if (/^HTML\w+Element$/.test(k) && k !== 'HTMLMediaElement') htmlCtor(k);
  });
  function ceDefOf(el) {
    var d = ceDefs[el.localName];
    if (d && d.local === d.name) return d;
    var is = el.getAttribute('is');
    d = is && ceDefs[is];
    return d && d.local === el.localName ? d : null;
  }
  function ceCall(el, f, args) {
    try { f.apply(el, args); } catch (err) { reportException(err); }
  }
  function ceUpgrade(el) {
    if (el.__ce || el.__ceFail) return;
    var d = ceDefOf(el);
    if (!d) return;
    var names = d.attr ? el.getAttributeNames().filter(function (n) { return d.obs.indexOf(n) >= 0; }) : [];
    d.stack.push(el);
    try {
      var r = new d.ctor();
      if (r !== el) throw new TypeError('The custom element constructor did not produce the element being upgraded.');
      def(el, '__ce', d);
    } catch (err) {
      def(el, '__ceFail', true);
      reportException(err);
      return;
    } finally { d.stack.pop(); }
    names.forEach(function (n) {
      var v = el.getAttribute(n);
      if (v !== null) ceCall(el, d.attr, [n, null, v, null]);
    });
    if (el.isConnected) ceConnected(el);
  }
  function ceConnected(el) {
    if (el.__ceConn) return;
    def(el, '__ceConn', true);
    if (el.__ce.connected) ceCall(el, el.__ce.connected, []);
  }
  // Reações vindas do Rust (ver `flush_reactions` em nodes.rs).
  function ceReact(kind, el, name, old, val) {
    if (kind === 5) { if (el.__rule) el.__rule.__styled(); return; }
    if (!el.__ce) {
      if ((kind === 3 && !ceQuiet) || (kind === 1 && el.isConnected)) ceUpgrade(el);
      return;
    }
    var d = el.__ce;
    if (kind === 1) ceConnected(el);
    else if (kind === 2 && el.__ceConn) {
      def(el, '__ceConn', false);
      if (d.disconnected) ceCall(el, d.disconnected, []);
    } else if (kind === 4 && d.attr) ceCall(el, d.attr, [name, old, val, null]);
  }
  var CustomElementRegistry = domIface('CustomElementRegistry');
  var RESERVED = ['annotation-xml', 'color-profile', 'font-face', 'font-face-src', 'font-face-uri', 'font-face-format', 'font-face-name', 'missing-glyph'];
  methods(CustomElementRegistry.prototype, {
    define: function (name, ctor, options) {
      var where = "Failed to execute 'define' on 'CustomElementRegistry': ";
      name = String(name);
      if (typeof ctor !== 'function') throw new TypeError(where + "parameter 2 is not of type 'Function'.");
      if (!/^[a-z][^A-Z\0\t\n\f\r \/>]*-[^A-Z\0\t\n\f\r \/>]*$/.test(name) || RESERVED.indexOf(name) >= 0) throw new DOMException(where + '"' + name + '" is not a valid custom element name', 'SyntaxError');
      if (ceDefs[name]) throw new DOMException(where + 'the name "' + name + '" has already been used with this registry', 'NotSupportedError');
      if (ceByCtor.has(ctor)) throw new DOMException(where + 'this constructor has already been used with this registry', 'NotSupportedError');
      var local = name;
      if (options && options.extends !== undefined && options.extends !== null) {
        local = String(options.extends);
        if (local.indexOf('-') >= 0) throw new DOMException(where + '"' + local + '" is a valid custom element name', 'NotSupportedError');
      }
      var p = ctor.prototype;
      if (p === null || typeof p !== 'object') throw new TypeError(where + "constructor prototype is not an object");
      function cb(k) {
        var f = p[k];
        if (f === undefined) return null;
        if (typeof f !== 'function') throw new TypeError(where + "The \"" + k + '" callback is not callable.');
        return f;
      }
      var d = { name: name, local: local, ctor: ctor, stack: [], connected: cb('connectedCallback'),
        disconnected: cb('disconnectedCallback'), adopted: cb('adoptedCallback'), attr: cb('attributeChangedCallback'),
        obs: [], form: false };
      if (d.attr) {
        var o = ctor.observedAttributes;
        if (o !== undefined && o !== null) d.obs = Array.from(o, String);
      }
      d.form = !!ctor.formAssociated;
      ceDefs[name] = d;
      ceByCtor.set(ctor, d);
      N.ceDefine(name, d.obs).forEach(ceUpgrade);
      var w = ceWaiters[name];
      if (w) { delete ceWaiters[name]; w.res(ctor); }
    },
    get: function (name) { var d = ceDefs[String(name)]; return d && d.ctor; },
    getName: function (c) { var d = ceByCtor.get(c); return d ? d.name : null; },
    whenDefined: function (name) {
      name = String(name);
      if (ceDefs[name]) return Promise.resolve(ceDefs[name].ctor);
      if (name.indexOf('-') < 0) return Promise.reject(new DOMException('"' + name + '" is not a valid custom element name', 'SyntaxError'));
      var w = ceWaiters[name];
      if (!w) { w = ceWaiters[name] = {}; w.p = new Promise(function (res) { w.res = res; }); }
      return w.p;
    },
    upgrade: function (root) { N.ceFind(root).forEach(ceUpgrade); }
  });
  var ceRegistry = Object.create(CustomElementRegistry.prototype);
  getter(G, 'customElements', function () { return ceRegistry; });

  // ElementInternals: estado e formulário de um componente.
  var ElementInternals = domIface('ElementInternals');
  var VALIDITY = ['valueMissing', 'typeMismatch', 'patternMismatch', 'tooLong', 'tooShort', 'rangeUnderflow', 'rangeOverflow', 'stepMismatch', 'badInput', 'customError'];
  var ValidityState = domIface('ValidityState');
  VALIDITY.forEach(function (k) { getter(ValidityState.prototype, k, function () { return !!this.__f[k]; }); });
  getter(ValidityState.prototype, 'valid', function () { var f = this.__f; return !VALIDITY.some(function (k) { return f[k]; }); });
  function validityOf(flags) { var v = Object.create(ValidityState.prototype); def(v, '__f', flags); return v; }
  function internalsOf(i) { return i && i.__i || illegalInvocation(); }
  getter(ElementInternals.prototype, 'shadowRoot', function () { return N.closedShadow(internalsOf(this).el); });
  getter(ElementInternals.prototype, 'form', function () { return internalsOf(this).el.closest('form'); });
  getter(ElementInternals.prototype, 'validity', function () { var s = internalsOf(this); return s.validity || (s.validity = validityOf(s.flags)); });
  getter(ElementInternals.prototype, 'validationMessage', function () { return internalsOf(this).msg; });
  getter(ElementInternals.prototype, 'willValidate', function () { return !internalsOf(this).el.hasAttribute('disabled'); });
  getter(ElementInternals.prototype, 'states', function () { return internalsOf(this).states; });
  getter(ElementInternals.prototype, 'labels', function () { return N.liveList(internalsOf(this).el, 21); });
  methods(ElementInternals.prototype, {
    setFormValue: function (v) {
      var el = internalsOf(this).el, copy = v == null ? null : v;
      if (!el.constructor.formAssociated) throw new DOMException("Failed to execute 'setFormValue' on 'ElementInternals': The target element is not a form-associated custom element.", 'NotSupportedError');
      if (copy instanceof FormData) { copy = new FormData(); def(copy, '_l', v._l.slice()); }
      else if (copy !== null && !(copy instanceof G.File)) copy = String(copy);
      def(el, '__formValue', copy);
    },
    setValidity: function (flags, msg) {
      var s = internalsOf(this);
      s.flags = Object.assign({}, flags); s.validity = null;
      s.msg = msg === undefined ? '' : String(msg);
    },
    checkValidity: function () {
      var ok = this.validity.valid;
      if (!ok) dispatch(internalsOf(this).el, trusted(Event, 'invalid', { cancelable: true }));
      return ok;
    },
    reportValidity: function () { return this.checkValidity(); }
  });
  // ARIA por propriedade: nos componentes, guardada nos `internals`.
  var ARIA = ('atomic autocomplete brailleLabel brailleRoleDescription busy checked colCount colIndex colIndexText colSpan current description disabled ' +
    'expanded hasPopup hidden invalid keyShortcuts label level live modal multiLine multiSelectable orientation placeholder posInSet ' +
    'pressed readOnly relevant required roleDescription rowCount rowIndex rowIndexText rowSpan selected setSize sort valueMax valueMin valueNow valueText').split(' ');
  ARIA.forEach(function (k) {
    var prop = 'aria' + k[0].toUpperCase() + k.slice(1), attr = 'aria-' + k.toLowerCase();
    getter(G.Element.prototype, prop, function () { return this.getAttribute(attr); }, function (v) {
      if (v == null) this.removeAttribute(attr); else this.setAttribute(attr, v);
    });
    getter(ElementInternals.prototype, prop, function () { var a = internalsOf(this).aria; return prop in a ? a[prop] : null; }, function (v) { internalsOf(this).aria[prop] = v == null ? null : String(v); });
  });
  getter(G.Element.prototype, 'role', function () { return this.getAttribute('role'); }, function (v) { if (v == null) this.removeAttribute('role'); else this.setAttribute('role', v); });
  getter(ElementInternals.prototype, 'role', function () { return internalsOf(this).aria.role || null; }, function (v) { internalsOf(this).aria.role = v == null ? null : String(v); });
  def(G.HTMLElement.prototype, 'attachInternals', function () {
    var bad = !this.localName || this.localName.indexOf('-') < 0 ? 'Unable to attach ElementInternals to non-custom elements.' :
      this.__internals ? 'ElementInternals for the specified element was already attached.' : null;
    if (bad) throw new DOMException("Failed to execute 'attachInternals' on 'HTMLElement': " + bad, 'NotSupportedError');
    var i = Object.create(ElementInternals.prototype);
    def(i, '__i', { el: this, flags: {}, msg: '', states: new Set(), aria: {}, validity: null, value: null });
    def(this, '__internals', true);
    return i;
  });

  // ------------------------------------------------- atributos como nós
  var AttrP = G.Attr.prototype;
  function attrOf(a) { return a && a.__a || illegalInvocation(); }
  function makeAttr(owner, name, value, ns) {
    var a = Object.create(AttrP);
    def(a, '__a', { owner: owner, name: name, value: value, ns: ns });
    return a;
  }
  function attrNode(el, name) {
    var m = el.__attrs;
    if (!m) { m = new Map(); def(el, '__attrs', m); }
    var a = m.get(name);
    if (!a || a.__a.owner !== el) {
      a = makeAttr(el, name, el.getAttribute(name), N.attrNs(el, name));
      m.set(name, a);
    }
    return a;
  }
  function attrValue(a) {
    var s = attrOf(a);
    if (s.owner) { var v = s.owner.getAttribute(s.name); if (v !== null) s.value = v; }
    return s.value === null ? '' : s.value;
  }
  function setAttrValue(a, v) {
    var s = attrOf(a);
    s.value = String(v);
    if (s.owner) s.owner.setAttribute(s.name, s.value);
  }
  getter(AttrP, 'name', function () { return attrOf(this).name; });
  getter(AttrP, 'nodeName', function () { return attrOf(this).name; });
  getter(AttrP, 'localName', function () { return attrOf(this).name.split(':').pop(); });
  getter(AttrP, 'prefix', function () { var n = attrOf(this).name, i = n.indexOf(':'); return i < 0 ? null : n.slice(0, i); });
  getter(AttrP, 'namespaceURI', function () { return attrOf(this).ns; });
  getter(AttrP, 'nodeType', function () { return 2; });
  getter(AttrP, 'specified', function () { return true; });
  getter(AttrP, 'ownerElement', function () { var s = attrOf(this); return s.owner && s.owner.hasAttribute(s.name) ? s.owner : null; });
  getter(AttrP, 'ownerDocument', function () { var o = attrOf(this).owner; return o ? o.ownerDocument : D; });
  ['value', 'nodeValue', 'textContent'].forEach(function (k) { getter(AttrP, k, function () { return attrValue(this); }, function (v) { setAttrValue(this, v == null ? '' : v); }); });
  ['parentNode', 'parentElement', 'firstChild', 'lastChild', 'previousSibling', 'nextSibling'].forEach(function (k) { getter(AttrP, k, function () { return null; }); });
  getter(AttrP, 'childNodes', function () { return D.createDocumentFragment().childNodes; });
  getter(AttrP, 'isConnected', function () { var o = this.ownerElement; return !!o && o.isConnected; });
  methods(AttrP, {
    cloneNode: function () { var s = attrOf(this); return makeAttr(null, s.name, attrValue(this), s.ns); },
    getRootNode: function () { return this; },
    hasChildNodes: function () { return false; },
    contains: function (o) { return o === this; },
    isSameNode: function (o) { return o === this; },
    isEqualNode: function (o) { return !!o && !!o.__a && o.name === this.name && o.value === this.value; },
    compareDocumentPosition: function (o) { return o === this ? 0 : 35; }
  });
  function detachAttr(a) { var s = attrOf(a); attrValue(a); s.owner = null; return a; }
  function putAttr(el, a, where) {
    var s = attrOf(a);
    if (s.owner && s.owner !== el && s.owner.hasAttribute(s.name)) throw new DOMException("Failed to execute '" + where + "': The node provided is an attribute node that is already an attribute of another Element; attribute nodes must be explicitly cloned.", 'InUseAttributeError');
    if (s.owner === el) return a;
    var old = el.hasAttribute(s.name) ? detachAttr(attrNode(el, s.name)) : null;
    if (s.ns) el.setAttributeNS(s.ns, s.name, s.value === null ? '' : s.value);
    else el.setAttribute(s.name, s.value === null ? '' : s.value);
    s.owner = el;
    if (!el.__attrs) def(el, '__attrs', new Map());
    el.__attrs.set(s.name, a);
    return old;
  }
  function takeAttr(el, name, where) {
    if (!el.hasAttribute(name)) throw new DOMException("Failed to execute '" + where + "': No item with name '" + name + "' was found.", 'NotFoundError');
    var a = detachAttr(attrNode(el, attrKey(el, name)));
    el.removeAttribute(name);
    return a;
  }
  // Nome como guardado (minúsculas em HTML), para achar o mesmo `Attr`.
  function attrKey(el, name) {
    var names = el.getAttributeNames(), low = name.toLowerCase();
    return names.indexOf(name) >= 0 ? name : names.indexOf(low) >= 0 ? low : name;
  }
  function nsName(el, ns, local) {
    ns = ns || null; local = String(local);
    var l = el.getAttributeNames();
    for (var i = 0; i < l.length; i++) if (l[i].split(':').pop() === local && N.attrNs(el, l[i]) === ns) return l[i];
    return null;
  }
  methods(G.NamedNodeMap.prototype, {
    getNamedItem: function (n) { var el = this.__root; n = String(n); return el.hasAttribute(n) ? attrNode(el, attrKey(el, n)) : null; },
    getNamedItemNS: function (ns, l) { var el = this.__root, n = nsName(el, ns, l); return n === null ? null : attrNode(el, n); },
    setNamedItem: function (a) { return putAttr(this.__root, a, "setNamedItem' on 'NamedNodeMap"); },
    setNamedItemNS: function (a) { return putAttr(this.__root, a, "setNamedItemNS' on 'NamedNodeMap"); },
    removeNamedItem: function (n) { return takeAttr(this.__root, String(n), "removeNamedItem' on 'NamedNodeMap"); },
    removeNamedItemNS: function (ns, l) { return takeAttr(this.__root, nsName(this.__root, ns, l) || String(l), "removeNamedItemNS' on 'NamedNodeMap"); }
  });
  methods(G.Element.prototype, {
    getAttributeNode: function (n) { return this.attributes.getNamedItem(n); },
    getAttributeNodeNS: function (ns, n) { return this.attributes.getNamedItemNS(ns, n); },
    setAttributeNode: function (a) { return putAttr(this, a, "setAttributeNode' on 'Element"); },
    setAttributeNodeNS: function (a) { return putAttr(this, a, "setAttributeNodeNS' on 'Element"); },
    removeAttributeNode: function (a) {
      var s = attrOf(a);
      if (s.owner !== this || !this.hasAttribute(s.name)) throw new DOMException("Failed to execute 'removeAttributeNode' on 'Element': The node provided is owned by another element.", 'NotFoundError');
      return takeAttr(this, s.name, "removeAttributeNode' on 'Element");
    }
  });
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
    def(TLP, Symbol.iterator, TLP.values);
  }

  // ------------------------------------------------- shadow DOM e slots
  function isShadow(n) { return !!n && n.nodeType === 11 && n instanceof G.ShadowRoot; }
  def(G.Element.prototype, 'attachShadow', function (init) {
    var mode = init && init.mode;
    if (mode !== 'open' && mode !== 'closed') throw new TypeError("Failed to execute 'attachShadow' on 'Element': Failed to read the 'mode' property from 'ShadowRootInit': " + (mode === undefined ? 'Required member is undefined.' : "The provided value '" + mode + "' is not a valid enum value of type ShadowRootMode."));
    return N.attachShadow(this, mode === 'closed', !!init.delegatesFocus, !!init.clonable, !!init.serializable);
  });
  var SRP = G.ShadowRoot.prototype;
  getter(SRP, 'host', function () { return N.shadowInfo(this)[0]; });
  getter(SRP, 'mode', function () { return N.shadowInfo(this)[1] ? 'closed' : 'open'; });
  getter(SRP, 'delegatesFocus', function () { return N.shadowInfo(this)[2]; });
  getter(SRP, 'clonable', function () { return N.shadowInfo(this)[3]; });
  getter(SRP, 'serializable', function () { return N.shadowInfo(this)[4]; });
  getter(SRP, 'slotAssignment', function () { return 'named'; });
  getter(SRP, 'activeElement', function () { return N.focusedIn(this); });
  getter(SRP, 'fullscreenElement', function () { var f = D.fullscreenElement; return f && f.getRootNode() === this ? f : null; });
  getter(SRP, 'pointerLockElement', function () { return null; });
  getter(SRP, 'pictureInPictureElement', function () { return null; });
  function hitIn(root, x, y) {
    x = Number(x); y = Number(y);
    if (!isFinite(x) || !isFinite(y) || x < 0 || y < 0 || x >= G.innerWidth || y >= G.innerHeight) return null;
    var h = N.hit(x, y);
    return h && N.retarget(h, root);
  }
  function hitsIn(root, x, y) {
    x = Number(x); y = Number(y);
    if (!isFinite(x) || !isFinite(y) || x < 0 || y < 0 || x >= G.innerWidth || y >= G.innerHeight) return [];
    var out = [];
    N.hits(x, y).forEach(function (h) { h = N.retarget(h, root); if (out.indexOf(h) < 0) out.push(h); });
    return out;
  }
  [SRP, G.Document.prototype].forEach(function (p) {
    methods(p, {
      elementFromPoint: function (x, y) { return this !== D && !isShadow(this) ? null : hitIn(this, x, y); },
      elementsFromPoint: function (x, y) { return this !== D && !isShadow(this) ? [] : hitsIn(this, x, y); }
    });
  });
  def(SRP, 'getSelection', function () { return D.getSelection(); });
  HANDLERS.forEach(function (t) { defineHandler(SRP, t); });
  methods(G.HTMLSlotElement.prototype, {
    assignedNodes: function (o) { return N.assignedNodes(this, !!(o && o.flatten)); },
    assignedElements: function (o) { return N.assignedNodes(this, !!(o && o.flatten)).filter(function (n) { return n.nodeType === 1; }); }
  });

  // ------------------------------------------------- travessias
  var NodeFilter = function NodeFilter() { throw new TypeError('Illegal constructor'); };
  var NF = { FILTER_ACCEPT: 1, FILTER_REJECT: 2, FILTER_SKIP: 3, SHOW_ALL: 0xFFFFFFFF, SHOW_ELEMENT: 1, SHOW_ATTRIBUTE: 2, SHOW_TEXT: 4, SHOW_CDATA_SECTION: 8, SHOW_ENTITY_REFERENCE: 16, SHOW_ENTITY: 32, SHOW_PROCESSING_INSTRUCTION: 64, SHOW_COMMENT: 128, SHOW_DOCUMENT: 256, SHOW_DOCUMENT_TYPE: 512, SHOW_DOCUMENT_FRAGMENT: 1024, SHOW_NOTATION: 2048 };
  for (var nfk in NF) Object.defineProperty(NodeFilter, nfk, { value: NF[nfk], enumerable: true });
  def(G, 'NodeFilter', NodeFilter);
  function trav(t) { return t && t.__t || illegalInvocation(); }
  function filterNode(s, n) {
    if (s.active) throw new DOMException('Filter is active', 'InvalidStateError');
    if (!(s.what & (1 << (n.nodeType - 1)))) return 3;
    var f = s.filter;
    if (!f) return 1;
    s.active = true;
    try { return Number(typeof f === 'function' ? f(n) : f.acceptNode(n)); } finally { s.active = false; }
  }
  function traversal(C, root, what, filter, where) {
    if (!(root instanceof G.Node)) throw new TypeError("Failed to execute '" + where + "' on 'Document': parameter 1 is not of type 'Node'.");
    var t = Object.create(C.prototype);
    def(t, '__t', { root: root, what: what === undefined ? 0xFFFFFFFF : what >>> 0, filter: filter == null ? null : filter, cur: root, before: true, active: false });
    return t;
  }
  var TreeWalker = domIface('TreeWalker');
  var NodeIterator = domIface('NodeIterator');
  [TreeWalker.prototype, NodeIterator.prototype].forEach(function (p) {
    getter(p, 'root', function () { return trav(this).root; });
    getter(p, 'whatToShow', function () { return trav(this).what; });
    getter(p, 'filter', function () { return trav(this).filter; });
  });
  getter(TreeWalker.prototype, 'currentNode', function () { return trav(this).cur; }, function (n) {
    if (!(n instanceof G.Node)) throw new TypeError("Failed to set the 'currentNode' property on 'TreeWalker': Failed to convert value to 'Node'.");
    trav(this).cur = n;
  });
  function twChildren(s, first) {
    var n = first ? s.cur.firstChild : s.cur.lastChild;
    while (n) {
      var r = filterNode(s, n);
      if (r === 1) return (s.cur = n);
      if (r === 3) {
        var c = first ? n.firstChild : n.lastChild;
        if (c) { n = c; continue; }
      }
      while (n) {
        var sib = first ? n.nextSibling : n.previousSibling;
        if (sib) { n = sib; break; }
        var p = n.parentNode;
        if (!p || p === s.root || p === s.cur) return null;
        n = p;
      }
    }
    return null;
  }
  function twSiblings(s, next) {
    var n = s.cur;
    if (n === s.root) return null;
    for (;;) {
      var sib = next ? n.nextSibling : n.previousSibling;
      while (sib) {
        n = sib;
        var r = filterNode(s, n);
        if (r === 1) return (s.cur = n);
        sib = next ? n.firstChild : n.lastChild;
        if (r === 2 || !sib) sib = next ? n.nextSibling : n.previousSibling;
      }
      n = n.parentNode;
      if (!n || n === s.root) return null;
      if (filterNode(s, n) === 1) return null;
    }
  }
  methods(TreeWalker.prototype, {
    parentNode: function () {
      var s = trav(this), n = s.cur;
      while (n && n !== s.root) {
        n = n.parentNode;
        if (n && filterNode(s, n) === 1) return (s.cur = n);
      }
      return null;
    },
    firstChild: function () { return twChildren(trav(this), true); },
    lastChild: function () { return twChildren(trav(this), false); },
    nextSibling: function () { return twSiblings(trav(this), true); },
    previousSibling: function () { return twSiblings(trav(this), false); },
    previousNode: function () {
      var s = trav(this), n = s.cur;
      while (n !== s.root) {
        var sib = n.previousSibling;
        while (sib) {
          n = sib;
          var r = filterNode(s, n);
          while (r !== 2 && n.lastChild) { n = n.lastChild; r = filterNode(s, n); }
          if (r === 1) return (s.cur = n);
          sib = n.previousSibling;
        }
        if (n === s.root || !n.parentNode) return null;
        n = n.parentNode;
        if (filterNode(s, n) === 1) return (s.cur = n);
      }
      return null;
    },
    nextNode: function () {
      var s = trav(this), n = s.cur, r = 1;
      for (;;) {
        while (r !== 2 && n.firstChild) {
          n = n.firstChild;
          r = filterNode(s, n);
          if (r === 1) return (s.cur = n);
        }
        var t = n, sib = null;
        while (t) {
          if (t === s.root) return null;
          sib = t.nextSibling;
          if (sib) break;
          t = t.parentNode;
        }
        if (!sib) return null;
        n = sib;
        r = filterNode(s, n);
        if (r === 1) return (s.cur = n);
      }
    }
  });
  function follow(n, root, back) {
    if (back) {
      if (n === root) return null;
      var p = n.previousSibling;
      if (!p) return n.parentNode;
      while (p.lastChild) p = p.lastChild;
      return p;
    }
    if (n.firstChild) return n.firstChild;
    while (n && n !== root) {
      if (n.nextSibling) return n.nextSibling;
      n = n.parentNode;
    }
    return null;
  }
  // O nó de referência saiu da árvore: volta para o ponto mais próximo
  // que ficou (o pai anotado enquanto ele estava dentro).
  function niAnchor(s) {
    if (s.cur !== s.root && !s.root.contains(s.cur)) {
      var a = s.trail;
      while (a.length && !s.root.contains(a[a.length - 1])) a.pop();
      s.cur = a.length ? a[a.length - 1] : s.root;
      s.before = false;
    }
  }
  function niStep(s, back) {
    niAnchor(s);
    var n = s.cur, before = s.before;
    for (;;) {
      if (back ? !before : before) before = !before;
      else {
        n = follow(n, s.root, back);
        if (!n) return null;
      }
      if (filterNode(s, n) === 1) break;
    }
    s.cur = n; s.before = before;
    var t = [];
    for (var p = n; p && p !== s.root; p = p.parentNode) t.push(p.previousSibling || p.parentNode);
    s.trail = t.reverse();
    return n;
  }
  methods(NodeIterator.prototype, {
    nextNode: function () { return niStep(trav(this), false); },
    previousNode: function () { return niStep(trav(this), true); },
    detach: function () {}
  });
  getter(NodeIterator.prototype, 'referenceNode', function () { var s = trav(this); niAnchor(s); return s.cur; });
  getter(NodeIterator.prototype, 'pointerBeforeReferenceNode', function () { return trav(this).before; });

  // ------------------------------------------------- Range
  // Os limites ficam no Rust (ranges.rs), que os ajusta a cada mutação.
  function AbstractRange() { throw new TypeError('Illegal constructor'); }
  domIface('AbstractRange', null, AbstractRange);
  function rid(r) { var i = r && r.__r; return i === undefined ? illegalInvocation() : i; }
  function Range() {
    if (!new.target) throw new TypeError("Failed to construct 'Range': Please use the 'new' operator.");
    def(this, '__r', N.rangeNew(this, D));
  }
  domIface('Range', AbstractRange, Range);
  var RP = Range.prototype;
  ['startContainer', 'startOffset', 'endContainer', 'endOffset'].forEach(function (k, i) {
    getter(AbstractRange.prototype, k, function () { return this.__s ? this.__s[i] : N.rangeGet(rid(this))[i]; });
  });
  getter(AbstractRange.prototype, 'collapsed', function () { return this.startContainer === this.endContainer && this.startOffset === this.endOffset; });
  function StaticRange(o) {
    if (!o || !o.startContainer || !o.endContainer) throw new TypeError("Failed to construct 'StaticRange': required member is undefined.");
    def(this, '__s', [o.startContainer, o.startOffset >>> 0, o.endContainer, o.endOffset >>> 0]);
  }
  domIface('StaticRange', AbstractRange, StaticRange);
  getter(RP, 'commonAncestorContainer', function () {
    var g = N.rangeGet(rid(this)), a = g[0];
    while (!a.contains(g[2])) a = a.parentNode;
    return a;
  });
  [['START_TO_START', 0], ['START_TO_END', 1], ['END_TO_END', 2], ['END_TO_START', 3]].forEach(function (c) {
    Object.defineProperty(Range, c[0], { value: c[1], enumerable: true });
    Object.defineProperty(RP, c[0], { value: c[1], enumerable: true });
  });
  function lenOf(n) { return n.nodeType === 3 || n.nodeType === 4 || n.nodeType === 8 || n.nodeType === 7 ? n.data.length : n.nodeType === 10 ? 0 : n.childNodes.length; }
  function indexOf(n) { return N.nodeIndex(n); }
  function isText(n) { return n.nodeType === 3 || n.nodeType === 4; }
  function isData(n) { return isText(n) || n.nodeType === 8 || n.nodeType === 7; }
  function rangeEnd(r, start, n, o, where) {
    if (!(n instanceof G.Node)) throw new TypeError("Failed to execute '" + where + "' on 'Range': parameter 1 is not of type 'Node'.");
    if (n.nodeType === 10) throw new DOMException("Failed to execute '" + where + "' on 'Range': the node provided is of type 'DocumentType'.", 'InvalidNodeTypeError');
    o = o >>> 0;
    if (o > lenOf(n)) throw new DOMException("Failed to execute '" + where + "' on 'Range': The offset " + o + " is larger than the node's length (" + lenOf(n) + ').', 'IndexSizeError');
    var g = N.rangeGet(rid(r));
    if (start) {
      var c = N.cmpPoints(n, o, g[2], g[3]);
      if (c === null || c > 0) N.rangeSet(rid(r), n, o, n, o); else N.rangeSet(rid(r), n, o, g[2], g[3]);
    } else {
      var d = N.cmpPoints(n, o, g[0], g[1]);
      if (d === null || d < 0) N.rangeSet(rid(r), n, o, n, o); else N.rangeSet(rid(r), g[0], g[1], n, o);
    }
  }
  function parentOf(n, where) {
    var p = n && n.parentNode;
    if (!p) throw new DOMException("Failed to execute '" + where + "' on 'Range': the given Node has no parent.", 'InvalidNodeTypeError');
    return p;
  }
  // Troca o conteúdo: `mode` 0 apaga, 1 extrai, 2 copia.
  function rangeCut(r, mode) {
    var g = N.rangeGet(rid(r)), sn = g[0], so = g[1], en = g[2], eo = g[3];
    var frag = mode ? (sn.ownerDocument || sn).createDocumentFragment() : null;
    if (sn === en && so === eo) return frag;
    function piece(n, a, b) {
      if (mode) { var c = n.cloneNode(false); c.data = n.data.slice(a, b); frag.appendChild(c); }
      if (mode !== 2) n.replaceData(a, b - a, '');
    }
    if (sn === en && isData(sn)) { piece(sn, so, eo); return frag; }
    var ca = sn;
    while (!ca.contains(en)) ca = ca.parentNode;
    var first = null, last = null, n;
    if (sn !== ca) { first = sn; while (first.parentNode !== ca) first = first.parentNode; }
    if (en !== ca) { last = en; while (last.parentNode !== ca) last = last.parentNode; }
    var mid = [];
    for (n = first ? first.nextSibling : ca.childNodes[so] || null; n && n !== last; n = n.nextSibling) {
      if (!last && indexOf(n) >= eo) break;
      mid.push(n);
    }
    // Onde o intervalo fecha depois de extrair.
    var nn = sn, no = so;
    if (!sn.contains(en)) { nn = first.parentNode; no = indexOf(first) + 1; }
    function side(top, a, ao, b, bo) {
      if (isData(top)) { piece(top, top === a ? ao : 0, top === b ? bo : lenOf(top)); return; }
      var c = mode ? top.cloneNode(false) : null;
      if (c) frag.appendChild(c);
      var sub = new Range();
      N.rangeSet(rid(sub), a, ao, b, bo);
      var f = rangeCut(sub, mode);
      if (c) c.appendChild(f);
    }
    if (first) side(first, sn, so, first, lenOf(first));
    mid.forEach(function (m) {
      if (mode === 2) frag.appendChild(m.cloneNode(true));
      else if (mode === 1) frag.appendChild(m);
      else m.remove();
    });
    if (last) side(last, last, 0, en, eo);
    if (mode !== 2) N.rangeSet(rid(r), nn, no, nn, no);
    return frag;
  }
  // Retângulos do intervalo: os elementos inteiros dentro dele (menos os de
  // dentro de outro) e cada linha de texto.
  function rangeRects(r) {
    var g = N.rangeGet(rid(r)), out = [], ca = r.commonAncestorContainer;
    if (!isText(ca)) for (var n = isText(g[0]) ? follow(g[0], ca) : g[0].childNodes[g[1]] || follow(g[0], ca); n; ) {
      var c = N.cmpPoints(n.parentNode, indexOf(n), g[2], g[3]);
      if (c === null || c >= 0) break;
      if (n.nodeType === 1 && r.isPointInRange(n.parentNode, indexOf(n) + 1)) {
        Array.prototype.push.apply(out, Array.from(n.getClientRects()));
        var k = n;
        while (k && !k.nextSibling && k !== ca) k = k.parentNode;
        n = k && k !== ca ? k.nextSibling : null;
        continue;
      }
      n = follow(n, ca);
    }
    var b = N.rangeBoxes(rid(r));
    for (var i = 0; i < b.length; i += 4) out.push(new DOMRect(b[i], b[i + 1], b[i + 2], b[i + 3]));
    return out;
  }
  methods(RP, {
    setStart: function (n, o) { rangeEnd(this, true, n, o, 'setStart'); },
    setEnd: function (n, o) { rangeEnd(this, false, n, o, 'setEnd'); },
    setStartBefore: function (n) { rangeEnd(this, true, parentOf(n, 'setStartBefore'), indexOf(n), 'setStartBefore'); },
    setStartAfter: function (n) { rangeEnd(this, true, parentOf(n, 'setStartAfter'), indexOf(n) + 1, 'setStartAfter'); },
    setEndBefore: function (n) { rangeEnd(this, false, parentOf(n, 'setEndBefore'), indexOf(n), 'setEndBefore'); },
    setEndAfter: function (n) { rangeEnd(this, false, parentOf(n, 'setEndAfter'), indexOf(n) + 1, 'setEndAfter'); },
    selectNode: function (n) { var p = parentOf(n, 'selectNode'), i = indexOf(n); N.rangeSet(rid(this), p, i, p, i + 1); },
    selectNodeContents: function (n) {
      if (n.nodeType === 10) throw new DOMException("Failed to execute 'selectNodeContents' on 'Range': the node provided is of type 'DocumentType'.", 'InvalidNodeTypeError');
      N.rangeSet(rid(this), n, 0, n, lenOf(n));
    },
    collapse: function (toStart) { var g = N.rangeGet(rid(this)); if (toStart) N.rangeSet(rid(this), g[0], g[1], g[0], g[1]); else N.rangeSet(rid(this), g[2], g[3], g[2], g[3]); },
    cloneRange: function () { var g = N.rangeGet(rid(this)), r = new Range(); N.rangeSet(rid(r), g[0], g[1], g[2], g[3]); return r; },
    detach: function () {},
    compareBoundaryPoints: function (how, o) {
      how = how >>> 0;
      if (how > 3) throw new DOMException("Failed to execute 'compareBoundaryPoints' on 'Range': The comparison method provided must be one of 'START_TO_START', 'START_TO_END', 'END_TO_END', or 'END_TO_START'.", 'NotSupportedError');
      var a = N.rangeGet(rid(this)), b = N.rangeGet(rid(o));
      var x = how === 0 || how === 3 ? 0 : 2, y = how === 0 || how === 1 ? 0 : 2;
      var c = N.cmpPoints(a[x], a[x + 1], b[y], b[y + 1]);
      if (c === null) throw new DOMException("Failed to execute 'compareBoundaryPoints' on 'Range': The two Ranges are not in the same tree.", 'WrongDocumentError');
      return c;
    },
    comparePoint: function (n, o) {
      var g = N.rangeGet(rid(this)), a = N.cmpPoints(n, o, g[0], g[1]);
      if (a === null) throw new DOMException("Failed to execute 'comparePoint' on 'Range': The node provided and the Range are not in the same tree.", 'WrongDocumentError');
      if (o > lenOf(n)) throw new DOMException("Failed to execute 'comparePoint' on 'Range': The offset is larger than the node's length.", 'IndexSizeError');
      return a < 0 ? -1 : N.cmpPoints(n, o, g[2], g[3]) > 0 ? 1 : 0;
    },
    isPointInRange: function (n, o) {
      var g = N.rangeGet(rid(this)), a = N.cmpPoints(n, o, g[0], g[1]);
      return a !== null && a >= 0 && N.cmpPoints(n, o, g[2], g[3]) <= 0;
    },
    intersectsNode: function (n) {
      var g = N.rangeGet(rid(this)), p = n.parentNode;
      if (n.getRootNode() !== g[0].getRootNode()) return false;
      if (!p) return true;
      var i = indexOf(n);
      return N.cmpPoints(p, i, g[2], g[3]) < 0 && N.cmpPoints(p, i + 1, g[0], g[1]) > 0;
    },
    deleteContents: function () { rangeCut(this, 0); },
    extractContents: function () { return rangeCut(this, 1); },
    cloneContents: function () { return rangeCut(this, 2); },
    insertNode: function (n) {
      var g = N.rangeGet(rid(this)), sn = g[0], so = g[1];
      if (sn.nodeType === 8 || sn.nodeType === 7 || (isText(sn) && !sn.parentNode) || n === sn) throw new DOMException("Failed to execute 'insertNode' on 'Range': Nodes of this type cannot be inserted here.", 'HierarchyRequestError');
      var ref = isText(sn) ? sn : sn.childNodes[so] || null;
      if (isText(sn)) ref = sn.splitText(so);
      if (n === ref) ref = n.nextSibling;
      var p = ref ? ref.parentNode : isText(sn) ? sn.parentNode : sn;
      var was = g[0] === g[2] && g[1] === g[3];
      p.insertBefore(n, ref);
      if (was) { var at = N.rangeGet(rid(this)); N.rangeSet(rid(this), at[0], at[1], p, ref ? indexOf(ref) : p.childNodes.length); }
    },
    surroundContents: function (el) {
      var g = N.rangeGet(rid(this)), a = isText(g[0]) ? g[0].parentNode : g[0], b = isText(g[2]) ? g[2].parentNode : g[2];
      if (a !== b) throw new DOMException("Failed to execute 'surroundContents' on 'Range': The Range has partially selected a non-Text node.", 'InvalidStateError');
      var f = this.extractContents();
      while (el.firstChild) el.removeChild(el.firstChild);
      this.insertNode(el);
      el.appendChild(f);
      this.selectNode(el);
    },
    createContextualFragment: function (html) { return N.contextual(this.startContainer, String(html)); },
    getClientRects: function () { return rangeRects(this); },
    getBoundingClientRect: function () {
      var l = rangeRects(this);
      if (!l.length) return new DOMRect();
      var x0 = 1 / 0, y0 = 1 / 0, x1 = -1 / 0, y1 = -1 / 0;
      l.forEach(function (r) { x0 = Math.min(x0, r.left); y0 = Math.min(y0, r.top); x1 = Math.max(x1, r.right); y1 = Math.max(y1, r.bottom); });
      return new DOMRect(x0, y0, x1 - x0, y1 - y0);
    },
    toString: function () {
      var g = N.rangeGet(rid(this)), sn = g[0], en = g[2];
      if (sn === en && isText(sn)) return sn.data.slice(g[1], g[3]);
      var out = isText(sn) ? sn.data.slice(g[1]) : '';
      var ca = this.commonAncestorContainer;
      for (var n = isText(sn) ? follow(sn, ca) : sn.childNodes[g[1]] || (function () { var k = sn; while (k && k !== ca && !k.nextSibling) k = k.parentNode; return k && k !== ca ? k.nextSibling : null; })(); n; n = follow(n, ca)) {
        if (n === en) { if (isText(n)) return out + n.data.slice(0, g[3]); }
        if (N.cmpPoints(n.parentNode, indexOf(n), en, g[3]) >= 0) break;
        if (isText(n)) out += n.data;
      }
      return out;
    }
  });

  // ------------------------------------------------- Selection
  // Um Range, com o sentido à parte. A feita com o mouse no texto da página
  // vem do navegador (`N.pageSelection`) e vira um Range quando alguém olha.
  // O Rust espelha a de script (`N.selMirror`), para pintar e editar.
  var Selection = domIface('Selection');
  var selection = Object.create(Selection.prototype);
  var selRange = null, selBack = false, selQueued = false;
  function selChanged() {
    if (selQueued) return;
    selQueued = true;
    setTimeout(function () { selQueued = false; dispatch(D, trusted(Event, 'selectionchange', {})); }, 0);
  }
  function selSet(r, back) {
    if (r && r.startContainer.getRootNode({ composed: true }) !== D) return;
    selText(); selCache = null;
    N.clearSelection();
    if (r !== selRange || !!back !== selBack) selChanged();
    selRange = r; selBack = !!back;
    N.selMirror(r ? rid(r) : 0, selBack);
  }
  var selSeq = 0, selCache = null;
  function selFromPage() {
    var p = N.pageSelection();
    if (!p) return null;
    var c = N.cmpPoints(p[0], p[1], p[2], p[3]), r = new Range();
    selBack = c !== null && c > 0;
    if (selBack) { r.setStart(p[2], p[3]); r.setEnd(p[0], p[1]); } else { r.setStart(p[0], p[1]); r.setEnd(p[2], p[3]); }
    return r;
  }
  function selText() {
    var v = N.getSelectionText();
    if (v[0] !== selSeq) { selSeq = v[0]; selRange = selCache = null; selBack = false; }
    return v[1];
  }
  // O Range atual, venha ele do script ou do mouse.
  function selNow() {
    var t = selText();
    if (selRange) return selRange;
    if (!t) return null;
    if (!selCache) selCache = selFromPage();
    return selCache;
  }
  function selAt(start) {
    var r = selNow();
    if (!r) return [null, 0];
    return start !== selBack ? [r.startContainer, r.startOffset] : [r.endContainer, r.endOffset];
  }
  ['anchor', 'base'].forEach(function (k) {
    getter(Selection.prototype, k + 'Node', function () { return selAt(true)[0]; });
    getter(Selection.prototype, k + 'Offset', function () { return selAt(true)[1]; });
  });
  ['focus', 'extent'].forEach(function (k) {
    getter(Selection.prototype, k + 'Node', function () { return selAt(false)[0]; });
    getter(Selection.prototype, k + 'Offset', function () { return selAt(false)[1]; });
  });
  getter(Selection.prototype, 'rangeCount', function () { return selNow() ? 1 : 0; });
  getter(Selection.prototype, 'isCollapsed', function () { var r = selNow(); return r ? r.collapsed : selText().length === 0; });
  getter(Selection.prototype, 'type', function () { var r = selNow(); return r ? (r.collapsed ? 'Caret' : 'Range') : selText().length ? 'Range' : 'None'; });
  getter(Selection.prototype, 'direction', function () { var r = selNow(); return !r || r.collapsed ? 'none' : selBack ? 'backward' : 'forward'; });
  function selNew(a, ao, b, bo) {
    var c = N.cmpPoints(a, ao, b, bo), r = new Range(), back = c !== null && c > 0;
    if (back) { r.setStart(b, bo); r.setEnd(a, ao); } else { r.setStart(a, ao); r.setEnd(b, bo); }
    selSet(r, back);
  }
  methods(Selection.prototype, {
    getRangeAt: function (i) {
      var r = selNow();
      if (i !== 0 || !r) throw new DOMException("Failed to execute 'getRangeAt' on 'Selection': " + i + ' is not a valid index.', 'IndexSizeError');
      return r;
    },
    addRange: function (r) { rid(r); if (!selNow()) selSet(r, false); },
    removeRange: function (r) {
      if (r !== selNow()) throw new DOMException("Failed to execute 'removeRange' on 'Selection': The given range isn't in document.", 'NotFoundError');
      selSet(null);
    },
    removeAllRanges: function () { selSet(null); },
    empty: function () { selSet(null); },
    collapse: function (n, o) { if (n == null) { selSet(null); return; } var r = new Range(); r.setStart(n, o || 0); r.collapse(true); selSet(r, false); },
    setPosition: function (n, o) { this.collapse(n, o); },
    collapseToStart: function () { var r = selNow(); if (!r) throw new DOMException("Failed to execute 'collapseToStart' on 'Selection': there is no selection.", 'InvalidStateError'); this.collapse(r.startContainer, r.startOffset); },
    collapseToEnd: function () { var r = selNow(); if (!r) throw new DOMException("Failed to execute 'collapseToEnd' on 'Selection': there is no selection.", 'InvalidStateError'); this.collapse(r.endContainer, r.endOffset); },
    extend: function (n, o) {
      if (!selNow()) throw new DOMException("Failed to execute 'extend' on 'Selection': This Selection object doesn't have any Ranges.", 'InvalidStateError');
      var a = selAt(true); selNew(a[0], a[1], n, o || 0);
    },
    setBaseAndExtent: function (a, ao, b, bo) { if (a == null || b == null) { selSet(null); return; } selNew(a, ao, b, bo); },
    selectAllChildren: function (n) { var r = new Range(); r.selectNodeContents(n); selSet(r, false); },
    containsNode: function (n, partial) {
      var r = selNow();
      if (!r) return false;
      if (partial) return r.intersectsNode(n);
      var p = n.parentNode, i = p && indexOf(n);
      return !!p && r.isPointInRange(p, i) && r.isPointInRange(p, i + 1);
    },
    deleteFromDocument: function () { var r = selNow(); if (r) r.deleteContents(); },
    getComposedRanges: function () { var r = selNow(); return r ? [new StaticRange(r)] : []; },
    modify: function (alter, dir, unit) {
      if (!selNow() || !selRange && !selCache) return;
      if (!selRange) { var p = selAt(true), q = selAt(false); selNew(p[0], p[1], q[0], q[1]); }
      dir = String(dir).toLowerCase(); unit = String(unit).toLowerCase();
      var fwd = dir === 'forward' || dir === 'right', key = null, ctrl = false;
      if (unit === 'character') key = fwd ? 'ArrowRight' : 'ArrowLeft';
      else if (unit === 'word') { key = fwd ? 'ArrowRight' : 'ArrowLeft'; ctrl = true; }
      else if (unit === 'line') key = fwd ? 'ArrowDown' : 'ArrowUp';
      else if (unit === 'lineboundary' || unit === 'sentenceboundary' || unit === 'paragraphboundary') key = fwd ? 'End' : 'Home';
      else if (unit === 'documentboundary') { key = fwd ? 'End' : 'Home'; ctrl = true; }
      var to = key && N.selModify(key, ctrl);
      if (!to) return;
      if (String(alter).toLowerCase() === 'extend') { var a = selAt(true); selNew(a[0], a[1], to[0], to[1]); } else selNew(to[0], to[1], to[0], to[1]);
    },
    toString: function () { var t = selText(); return selRange ? selRange.toString() : t; }
  });

  // ------------------------------------------------- métodos do documento
  var DP = G.Document.prototype;
  var EVENT_ALIAS = { htmlevents: 'Event', events: 'Event', svgevents: 'Event', mouseevents: 'MouseEvent', uievents: 'UIEvent', keyevents: 'KeyboardEvent', textevent: 'CompositionEvent' };
  var CREATABLE = ['BeforeUnloadEvent', 'CompositionEvent', 'CustomEvent', 'DeviceMotionEvent', 'DeviceOrientationEvent', 'DragEvent', 'Event', 'FocusEvent', 'HashChangeEvent', 'KeyboardEvent', 'MessageEvent', 'MouseEvent', 'StorageEvent', 'TouchEvent', 'UIEvent'];
  function subDoc(d) { return d !== D && d instanceof G.Document && N.docInfo(d)[3] === false; }
  methods(DP, {
    createEvent: function (t) {
      var low = String(t).toLowerCase();
      var name = EVENT_ALIAS[low] || CREATABLE.filter(function (n) { return n.toLowerCase() === low; })[0];
      var C = name && G[name];
      if (!C) throw new DOMException("Failed to execute 'createEvent' on 'Document': The provided event type ('" + t + "') is invalid.", 'NotSupportedError');
      var e = new C('');
      ev(e).init = false;
      return e;
    },
    createRange: function () { var r = new Range(); if (this !== D) N.rangeSet(rid(r), this, 0, this, 0); return r; },
    createTreeWalker: function (root, what, filter) { return traversal(TreeWalker, root, what, filter, 'createTreeWalker'); },
    createNodeIterator: function (root, what, filter) { var t = traversal(NodeIterator, root, what, filter, 'createNodeIterator'); t.__t.trail = []; return t; },
    getSelection: function () { return this === D ? selection : null; },
    caretRangeFromPoint: function () { return null; },
    caretPositionFromPoint: function () { return null; },
    exitFullscreen: function () { return resolved(undefined); },
    exitPointerLock: function () {},
    hasStorageAccess: function () { return resolved(true); },
    requestStorageAccess: function () { return resolved(undefined); },
    createAttribute: function (n) {
      n = String(n);
      if (!n || /[\s\/>=\0]/.test(n)) throw new DOMException("Failed to execute 'createAttribute' on 'Document': The localName provided ('" + n + "') contains an invalid character.", 'InvalidCharacterError');
      return makeAttr(null, N.docInfo(this)[1] ? n.toLowerCase() : n, '', null);
    },
    createAttributeNS: function (ns, q) { return makeAttr(null, String(q), '', ns ? String(ns) : null); },
    createProcessingInstruction: function (target, data) {
      target = String(target); data = String(data);
      if (!/^[A-Za-z_:\u0080-\uffff][-\w.:\u0080-\uffff]*$/.test(target) || data.indexOf('?>') >= 0) throw new DOMException("Failed to execute 'createProcessingInstruction' on 'Document': The data provided ('" + data + "') contains '?>'.", 'InvalidCharacterError');
      return N.newNode(this, 7, target + ' ' + data);
    },
    createCDATASection: function (t) {
      if (N.docInfo(this)[1]) throw new DOMException("Failed to execute 'createCDATASection' on 'Document': This operation is not supported for HTML documents.", 'NotSupportedError');
      return N.newNode(this, 4, String(t));
    }
  });
  getter(DP, 'location', function () { return null; });
  getter(G.ProcessingInstruction.prototype, 'target', function () { return this.nodeName; });
  getter(G.DocumentType.prototype, 'name', function () { return this.nodeName; });
  getter(G.DocumentType.prototype, 'publicId', function () { return N.doctypeIds(this)[0]; });
  getter(G.DocumentType.prototype, 'systemId', function () { return N.doctypeIds(this)[1]; });
  methods(G.Node.prototype, {
    lookupNamespaceURI: function (p) { return N.nsLookup(this, p == null || p === '' ? null : String(p)); },
    isDefaultNamespace: function (ns) { return (N.nsLookup(this, null) || '') === (ns == null ? '' : String(ns)); },
    lookupPrefix: function (ns) {
      if (ns == null || ns === '') return null;
      ns = String(ns);
      for (var e = this.nodeType === 1 ? this : this.nodeType === 9 ? this.documentElement : this.parentElement; e; e = e.parentElement) {
        if (e.namespaceURI === ns && e.prefix) return e.prefix;
        var l = e.getAttributeNames();
        for (var i = 0; i < l.length; i++) if (l[i].slice(0, 6) === 'xmlns:' && e.getAttribute(l[i]) === ns) return l[i].slice(6);
      }
      return null;
    }
  });
  function replaceCtor(name, make) {
    var old = G[name];
    var C = function () { if (!new.target) throw new TypeError("Failed to construct '" + name + "': Please use the 'new' operator."); var o = make.apply(null, arguments); if (new.target !== C) Object.setPrototypeOf(o, new.target.prototype); return o; };
    C.prototype = old.prototype;
    def(old.prototype, 'constructor', C);
    Object.defineProperty(C, 'name', { value: name, configurable: true });
    Object.setPrototypeOf(C, Object.getPrototypeOf(old.prototype).constructor);
    def(G, name, C);
  }
  replaceCtor('Text', function (t) { return D.createTextNode(t === undefined ? '' : String(t)); });
  replaceCtor('Comment', function (t) { return D.createComment(t === undefined ? '' : String(t)); });
  replaceCtor('DocumentFragment', function () { return D.createDocumentFragment(); });
  replaceCtor('Document', function () { return N.newDocument(false, 'application/xml'); });
  Object.setPrototypeOf(G.HTMLDocument, G.Document);
  Object.setPrototypeOf(G.XMLDocument, G.Document);

  // ------------------------------------------------- tabelas
  (function () {
    function kid(el, t) { for (var c = el.firstElementChild; c; c = c.nextElementSibling) if (c.localName === t) return c; return null; }
    function make(el, t) { return el.ownerDocument.createElement(t); }
    function badIndex(m, i, n) { return new DOMException("Failed to execute '" + m + "': The index provided (" + i + ') is outside the range [-1, ' + n + '].', 'IndexSizeError'); }
    function wrongType(m) { return new DOMException("Failed to set the '" + m + "' property on 'HTMLTableElement': Not a <" + m.toLowerCase() + '> element.', 'HierarchyRequestError'); }
    var T = G.HTMLTableElement.prototype, S = G.HTMLTableSectionElement.prototype, R = G.HTMLTableRowElement.prototype;
    getter(T, 'caption', function () { return kid(this, 'caption'); }, function (v) {
      var o = kid(this, 'caption'); if (o) o.remove();
      if (v) this.insertBefore(v, this.firstChild);
    });
    function firstBody(t) { for (var c = t.firstElementChild; c; c = c.nextElementSibling) if (c.localName !== 'caption' && c.localName !== 'colgroup') return c; return null; }
    getter(T, 'tHead', function () { return kid(this, 'thead'); }, function (v) {
      if (v && v.localName !== 'thead') throw wrongType('tHead');
      var o = kid(this, 'thead'); if (o) o.remove();
      if (v) this.insertBefore(v, firstBody(this));
    });
    getter(T, 'tFoot', function () { return kid(this, 'tfoot'); }, function (v) {
      if (v && v.localName !== 'tfoot') throw wrongType('tFoot');
      var o = kid(this, 'tfoot'); if (o) o.remove();
      if (v) this.appendChild(v);
    });
    getter(T, 'tBodies', function () { return N.liveList(this, 16); });
    getter(T, 'rows', function () { return N.liveList(this, 15); });
    getter(S, 'rows', function () { return N.liveList(this, 17); });
    getter(R, 'cells', function () { return N.liveList(this, 18); });
    function insertIn(list, el, i, t, m) {
      i = i === undefined ? -1 : i | 0;
      if (i < -1 || i > list.length) throw badIndex(m, i, list.length);
      var n = make(el, t);
      el.insertBefore(n, i === -1 || i === list.length ? null : list[i]);
      return n;
    }
    function deleteIn(list, i, m) {
      i = i | 0;
      if (i < -1 || i >= list.length) throw badIndex(m, i, list.length);
      if (i === -1) i = list.length - 1;
      if (i >= 0) list[i].remove();
    }
    methods(T, {
      createCaption: function () { return this.caption || this.insertBefore(make(this, 'caption'), this.firstChild); },
      deleteCaption: function () { this.caption = null; },
      createTHead: function () { var h = this.tHead; if (!h) { h = make(this, 'thead'); this.tHead = h; } return h; },
      deleteTHead: function () { this.tHead = null; },
      createTFoot: function () { var f = this.tFoot; if (!f) { f = make(this, 'tfoot'); this.appendChild(f); } return f; },
      deleteTFoot: function () { this.tFoot = null; },
      createTBody: function () {
        var b = this.tBodies, n = make(this, 'tbody');
        this.insertBefore(n, b.length ? b[b.length - 1].nextSibling : null);
        return n;
      },
      insertRow: function (i) {
        var l = this.rows, m = "insertRow' on 'HTMLTableElement";
        i = i === undefined ? -1 : i | 0;
        if (i < -1 || i > l.length) throw badIndex(m, i, l.length);
        var r = make(this, 'tr');
        if (!l.length) {
          var b = this.tBodies;
          (b.length ? b[b.length - 1] : this.appendChild(make(this, 'tbody'))).appendChild(r);
        } else if (i === -1 || i === l.length) l[l.length - 1].parentNode.appendChild(r);
        else l[i].parentNode.insertBefore(r, l[i]);
        return r;
      },
      deleteRow: function (i) { deleteIn(this.rows, i, "deleteRow' on 'HTMLTableElement"); }
    });
    methods(S, {
      insertRow: function (i) { return insertIn(this.rows, this, i, 'tr', "insertRow' on 'HTMLTableSectionElement"); },
      deleteRow: function (i) { deleteIn(this.rows, i, "deleteRow' on 'HTMLTableSectionElement"); }
    });
    methods(R, {
      insertCell: function (i) { return insertIn(this.cells, this, i, 'td', "insertCell' on 'HTMLTableRowElement"); },
      deleteCell: function (i) { deleteIn(this.cells, i, "deleteCell' on 'HTMLTableRowElement"); }
    });
    function at(list, el) { return Array.prototype.indexOf.call(list, el); }
    getter(R, 'sectionRowIndex', function () { var p = this.parentElement; return p && p.rows ? at(p.localName === 'table' ? p.rows : p.rows, this) : -1; });
    getter(R, 'rowIndex', function () {
      var t = this.parentElement;
      if (t && t.localName !== 'table') t = t.parentElement;
      return t && t.localName === 'table' ? at(t.rows, this) : -1;
    });
    getter(G.HTMLTableCellElement.prototype, 'cellIndex', function () { var p = this.parentElement; return p && p.localName === 'tr' ? at(p.cells, this) : -1; });
  })();
  getter(G.HTMLDataListElement.prototype, 'options', function () { return N.liveList(this, 19); });
  getter(G.HTMLMapElement.prototype, 'areas', function () { return N.liveList(this, 20); });
  getter(G.HTMLFieldSetElement.prototype, 'elements', function () { return N.liveList(this, 12); });
  // `<form>` e `<select>` como coleções (os índices e nomes são do Rust).
  getter(G.HTMLFormElement.prototype, 'length', function () { return this.elements.length; });
  def(G.HTMLFormElement.prototype, Symbol.iterator, Array.prototype[Symbol.iterator]);
  (function (S) {
    getter(S, 'length', function () { return this.options.length; }, function (n) { this.options.length = n; });
    def(S, Symbol.iterator, Array.prototype[Symbol.iterator]);
    var elRemove = G.Element.prototype.remove;
    methods(S, {
      item: function (i) { return this.options[i >>> 0] || null; },
      namedItem: function (n) { return this.options.namedItem(String(n)); },
      add: function (el, before) {
        if (!(el instanceof G.HTMLOptionElement || el instanceof G.HTMLOptGroupElement)) throw new TypeError("Failed to execute 'add' on 'HTMLSelectElement': The provided value is not of type '(HTMLOptGroupElement or HTMLOptionElement)'.");
        var ref = before === undefined || before === null ? null : typeof before === 'object' ? before : this.options[before | 0] || null;
        (ref ? ref.parentNode : this).insertBefore(el, ref);
      },
      remove: function (i) {
        if (!arguments.length) { elRemove.call(this); return; }
        var o = this.options[i | 0];
        if (o) elRemove.call(o);
      }
    });
  })(G.HTMLSelectElement.prototype);
  // `select.options` é também um editor da lista.
  (function () {
    var OP = G.HTMLOptionsCollection.prototype, elRemove = G.Element.prototype.remove;
    methods(OP, {
      add: function (el, before) { this.__root.add(el, before); },
      remove: function (i) { this.__root.remove(i); }
    });
    getter(OP, 'selectedIndex', function () { return this.__root.selectedIndex; }, function (v) { this.__root.selectedIndex = v; });
    getter(OP, 'length', Object.getOwnPropertyDescriptor(G.HTMLCollection.prototype, 'length').get, function (n) {
      n = n >>> 0;
      var s = this.__root, have = this.length;
      if (n < have) { Array.prototype.slice.call(this, n).forEach(function (o) { elRemove.call(o); }); return; }
      // O mesmo teto do Chrome; de uma vez, porque cada inserção refaz a lista.
      if (n > 100000) return;
      var d = s.ownerDocument, f = d.createDocumentFragment();
      for (; have < n; have++) f.appendChild(d.createElement('option'));
      s.appendChild(f);
    });
    getter(G.RadioNodeList.prototype, 'value', function () {
      for (var i = 0; i < this.length; i++) if (this[i].type === 'radio' && this[i].checked) return this[i].value;
      return '';
    }, function (v) { for (var i = 0; i < this.length; i++) if (this[i].type === 'radio' && this[i].value === String(v)) { this[i].checked = true; return; } });
  })();

  // ------------------------------------------------- documentos
  function makeHtmlDocument(title) {
    var d = N.newDocument(true, 'text/html');
    d.appendChild(N.newNode(d, 10, 'html', '', ''));
    var h = d.createElement('html');
    d.appendChild(h);
    var head = h.appendChild(d.createElement('head'));
    if (title !== undefined) head.appendChild(d.createElement('title')).appendChild(d.createTextNode(String(title)));
    h.appendChild(d.createElement('body'));
    return d;
  }
  function DOMParser() { if (!new.target) throw new TypeError("Failed to construct 'DOMParser': Please use the 'new' operator."); }
  domIface('DOMParser', null, DOMParser);
  var PARSE_TYPES = ['text/html', 'text/xml', 'application/xml', 'application/xhtml+xml', 'image/svg+xml'];
  def(DOMParser.prototype, 'parseFromString', function (str, type) {
    type = String(type);
    if (PARSE_TYPES.indexOf(type) < 0) throw new TypeError("Failed to execute 'parseFromString' on 'DOMParser': The provided value '" + type + "' is not a valid enum value of type SupportedType.");
    return N.parseDocument(String(str), type);
  });
  function XMLSerializer() { if (!new.target) throw new TypeError("Failed to construct 'XMLSerializer': Please use the 'new' operator."); }
  domIface('XMLSerializer', null, XMLSerializer);
  def(XMLSerializer.prototype, 'serializeToString', function (n) { return N.serializeXml(n); });
  def(G.Document, 'parseHTMLUnsafe', function (html) { return N.parseDocument(String(html), 'text/html'); });
  var DOMImplementation = domIface('DOMImplementation');
  var XMLNS_TYPES = { 'http://www.w3.org/1999/xhtml': 'application/xhtml+xml', 'http://www.w3.org/2000/svg': 'image/svg+xml' };
  methods(DOMImplementation.prototype, {
    hasFeature: function () { return true; },
    createHTMLDocument: function (title) { return makeHtmlDocument(title); },
    createDocumentType: function (q, pub, sys) { return N.newNode(D, 10, String(q), String(pub), String(sys)); },
    createDocument: function (ns, q, doctype) {
      var d = N.newDocument(false, XMLNS_TYPES[ns] || 'application/xml');
      if (doctype) d.appendChild(doctype);
      if (q !== null && q !== undefined && q !== '') d.appendChild(d.createElementNS(ns, q));
      return d;
    }
  });
  var implementation = Object.create(DOMImplementation.prototype);

  // Conjunto de fontes: as carregadas por @font-face são do navegador; as
  // criadas com `FontFace` ainda não são desenhadas.
  var fonts = Object.create(ETP);
  var fontSet = new Set();
  getter(fonts, 'status', function () { return 'loaded'; });
  getter(fonts, 'size', function () { return fontSet.size; });
  methods(fonts, {
    check: function () { return true; },
    load: function () { return resolved([]); },
    add: function (f) { fontSet.add(f); return this; },
    delete: function (f) { return fontSet.delete(f); },
    clear: function () { fontSet.clear(); },
    has: function (f) { return fontSet.has(f); },
    forEach: function (fn, t) { fontSet.forEach(function (f) { fn.call(t, f, f, fonts); }); },
    values: function () { return fontSet.values(); },
    keys: function () { return fontSet.values(); },
    entries: function () { return fontSet.entries(); }
  });
  def(fonts, Symbol.iterator, fonts.values);
  def(fonts, 'ready', resolved(fonts));
  function FontFace(family, src, desc) {
    this.family = String(family); this.status = 'unloaded';
    var d = desc || {};
    this.style = d.style || 'normal'; this.weight = d.weight || 'normal'; this.stretch = d.stretch || 'normal';
    this.unicodeRange = d.unicodeRange || 'U+0-10FFFF'; this.display = d.display || 'auto';
    this.featureSettings = d.featureSettings || 'normal';
    var self = this;
    def(this, 'loaded', new Promise(function (res) { def(self, '__res', res); }));
    if (typeof src !== 'string') this.load();
  }
  def(FontFace.prototype, 'load', function () { this.status = 'loaded'; this.__res(this); return this.loaded; });
  G.FontFace = FontFace;
  if (G.HTMLScriptElement) methods(G.HTMLScriptElement, {
    supports: function (type) { var t = String(type); return t === 'classic' || t === 'module' || t === 'importmap'; }
  });

  // Propriedades do documento: `[da página, dos outros]`.
  var docProps = {
    defaultView: [G, null], designMode: ['off', 'off'], pictureInPictureElement: [null, null],
    pointerLockElement: [null, null], wasDiscarded: [false, false], prerendering: [false, false], xmlStandalone: [false, false]
  };
  Object.keys(docProps).forEach(function (k) { var v = docProps[k]; getter(DP, k, function () { return subDoc(this) ? v[1] : v[0]; }); });
  getter(DP, 'referrer', function () { return FR && !subDoc(this) ? FR[5] : ''; });
  ['characterSet', 'charset', 'inputEncoding'].forEach(function (k) { getter(DP, k, function () { return 'UTF-8'; }); });
  getter(DP, 'contentType', function () { return N.docInfo(this)[0]; });
  getter(DP, 'xmlVersion', function () { return N.docInfo(this)[1] ? null : '1.0'; });
  getter(DP, 'xmlEncoding', function () { return null; });
  getter(DP, 'fonts', function () { return fonts; });
  getter(DP, 'timeline', function () { return docTimeline; });
  getter(DP, 'implementation', function () { return implementation; });
  var docTimeline = {};
  getter(docTimeline, 'currentTime', function () { return N.now(); });
  getter(DP, 'domain', function () { return location.hostname; }, function () {});
  getter(DP, 'lastModified', function () {
    var d = new Date();
    function two(n) { return (n < 10 ? '0' : '') + n; }
    return two(d.getMonth() + 1) + '/' + two(d.getDate()) + '/' + d.getFullYear() + ' ' + two(d.getHours()) + ':' + two(d.getMinutes()) + ':' + two(d.getSeconds());
  });
  getter(DP, 'scrollingElement', function () { return this.compatMode === 'BackCompat' ? this.body : this.documentElement; });
  getter(DP, 'dir', function () { var h = this.documentElement; return h ? h.getAttribute('dir') || '' : ''; }, function (v) { var h = this.documentElement; if (h) h.setAttribute('dir', v); });
  getter(DP, 'embeds', function () { return N.liveList(this, 10); });
  getter(DP, 'plugins', function () { return N.liveList(this, 10); });
  getter(DP, 'anchors', function () { return N.liveList(this, 11); });
  getter(DP, 'all', function () { return this.getElementsByTagName('*'); });
  // `write` num documento que não é o da página (iframe vazio, popup de
  // impressão): cada chamada refaz a árvore com o texto acumulado.
  (function () {
    var mainWrite = DP.write, mainOpen = DP.open, mainClose = DP.close;
    function write(d, text) {
      def(d, '__w', (d.__w || '') + text);
      N.fillDocument(d, d.__w);
      if (d.__frame) N.iframeSetHtml(d.__frame, d.__w);
    }
    methods(DP, {
      write: function () { if (subDoc(this)) write(this, Array.prototype.join.call(arguments, '')); else return mainWrite.apply(this, arguments); },
      writeln: function () { if (subDoc(this)) write(this, Array.prototype.join.call(arguments, '') + '\n'); else return mainWrite.call(this, Array.prototype.join.call(arguments, '') + '\n'); },
      open: function () { if (subDoc(this)) { def(this, '__w', ''); N.fillDocument(this, ''); return this; } mainOpen.call(this); return this; },
      close: function () { if (!subDoc(this)) mainClose.call(this); }
    });
  })();
