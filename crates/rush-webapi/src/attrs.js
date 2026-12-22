  // ===================================================================
  // Atributos com regra própria, listas de tokens, popovers e botões de
  // comando. Colado no prelúdio na marca `@dom:atributos@` (ver lib.rs). Os
  // que só refletem o texto ficam na tabela de reflect.rs.
  // ===================================================================

  // `DOMTokenList` de um atributo que não é `class` (`rel`, `sizes`,
  // `sandbox`...). `ok`: tokens aceitos por `supports`.
  var AttrTokens = Object.create(G.DOMTokenList.prototype);
  function badToken(t) {
    t = String(t);
    if (!t) throw new DOMException("Failed to execute 'add' on 'DOMTokenList': The token provided must not be empty.", 'SyntaxError');
    if (/\s/.test(t)) throw new DOMException("The token provided ('" + t + "') contains HTML space characters, which are not valid in tokens.", 'InvalidCharacterError');
    return t;
  }
  function tokens(l) {
    var seen = Object.create(null);
    return (l._el.getAttribute(l._attr) || '').split(/[\t\n\f\r ]+/).filter(function (t) { return t && !seen[t] && (seen[t] = true); });
  }
  function putTokens(l, list) {
    if (list.length || l._el.hasAttribute(l._attr)) l._el.setAttribute(l._attr, list.join(' '));
  }
  getter(AttrTokens, 'length', function () { return tokens(this).length; });
  getter(AttrTokens, 'value', function () { return this._el.getAttribute(this._attr) || ''; }, function (v) { this._el.setAttribute(this._attr, String(v)); });
  methods(AttrTokens, {
    __tokens: function () { return tokens(this); },
    item: function (i) { var t = tokens(this)[i >>> 0]; return t === undefined ? null : t; },
    contains: function (t) { return tokens(this).indexOf(String(t)) >= 0; },
    add: function () {
      var l = tokens(this);
      Array.from(arguments, badToken).forEach(function (t) { if (l.indexOf(t) < 0) l.push(t); });
      putTokens(this, l);
    },
    remove: function () {
      var gone = Array.from(arguments, badToken);
      putTokens(this, tokens(this).filter(function (t) { return gone.indexOf(t) < 0; }));
    },
    toggle: function (t, force) {
      t = badToken(t);
      var has = this.contains(t);
      if (has ? force === undefined || !force : force === undefined || force) { if (has) this.remove(t); else this.add(t); return !has; }
      return has;
    },
    replace: function (a, b) {
      a = badToken(a); b = badToken(b);
      var l = tokens(this), i = l.indexOf(a);
      if (i < 0) return false;
      l[i] = b;
      putTokens(this, l.filter(function (t, k) { return l.indexOf(t) === k; }));
      return true;
    },
    supports: function (t) {
      if (!this._ok) throw new TypeError("Failed to execute 'supports' on 'DOMTokenList': DOMTokenList has no supported tokens.");
      return this._ok.indexOf(String(t).toLowerCase()) >= 0;
    },
    toString: function () { return this.value; }
  });
  function tokenAttr(iface, prop, attr, ok) {
    ok = ok && ok.split(' ');
    getter(G[iface].prototype, prop, function () {
      var c = this.__toks || (def(this, '__toks', {}), this.__toks);
      if (!c[prop]) {
        var l = Object.create(AttrTokens);
        def(l, '_el', this); def(l, '_attr', attr); def(l, '_ok', ok);
        // Índices (`relList[0]`) são raros: o Proxy só responde por eles.
        c[prop] = new Proxy(l, {
          get: function (o, k) { return typeof k === 'string' && /^\d+$/.test(k) ? tokens(o)[k] : o[k]; },
          has: function (o, k) { return typeof k === 'string' && /^\d+$/.test(k) ? k < tokens(o).length : k in o; }
        });
      }
      return c[prop];
    }, function (v) { this.setAttribute(attr, String(v)); });
  }
  tokenAttr('HTMLLinkElement', 'relList', 'rel', 'modulepreload preload prefetch preconnect dns-prefetch stylesheet icon manifest alternate canonical');
  ['HTMLAnchorElement', 'HTMLAreaElement', 'HTMLFormElement'].forEach(function (n) { tokenAttr(n, 'relList', 'rel', 'noopener noreferrer opener'); });
  tokenAttr('SVGAElement', 'relList', 'rel', 'noopener noreferrer opener');
  tokenAttr('HTMLLinkElement', 'sizes', 'sizes');
  tokenAttr('HTMLOutputElement', 'htmlFor', 'for');
  tokenAttr('HTMLIFrameElement', 'sandbox', 'sandbox', 'allow-downloads allow-forms allow-modals allow-orientation-lock allow-pointer-lock allow-popups allow-popups-to-escape-sandbox allow-presentation allow-same-origin allow-scripts allow-top-navigation allow-top-navigation-by-user-activation');
  tokenAttr('Element', 'part', 'part');

  // Partes da URL de `<a>` e `<area>`: escrever muda o `href`.
  [G.HTMLAnchorElement.prototype, G.HTMLAreaElement.prototype].forEach(function (P) {
    ['protocol', 'username', 'password', 'host', 'hostname', 'port', 'pathname', 'search', 'hash'].forEach(function (k) {
      var get = Object.getOwnPropertyDescriptor(P, k).get;
      getter(P, k, k !== 'protocol' ? get : function () { return get.call(this) || ':'; }, function (v) {
        var u;
        try { u = new URL(this.href); } catch (e) { return; }
        u[k] = v;
        this.setAttribute('href', u.href);
      });
    });
  });

  var HEP = G.HTMLElement.prototype;
  // `yes`/`no` e `true`/`false` herdados do pai.
  function inherited(attr, yes, no) {
    return function () {
      for (var n = this; n && n.nodeType === 1; n = n.parentNode) {
        var v = n.getAttribute(attr);
        if (v === null) continue;
        v = v.toLowerCase();
        if (v === '' || v === yes) return true;
        if (v === no) return false;
      }
      return true;
    };
  }
  getter(HEP, 'translate', inherited('translate', 'yes', 'no'), function (v) { this.setAttribute('translate', v ? 'yes' : 'no'); });
  getter(HEP, 'spellcheck', inherited('spellcheck', 'true', 'false'), function (v) { this.setAttribute('spellcheck', v ? 'true' : 'false'); });
  getter(HEP, 'draggable', function () {
    var v = (this.getAttribute('draggable') || '').toLowerCase();
    return v === 'true' || v !== 'false' && (this.localName === 'img' || this.localName === 'a' && this.hasAttribute('href'));
  }, function (v) { this.setAttribute('draggable', v ? 'true' : 'false'); });
  getter(HEP, 'contentEditable', function () {
    var v = this.getAttribute('contenteditable');
    if (v === null) return 'inherit';
    v = v.toLowerCase();
    return v === '' ? 'true' : v === 'true' || v === 'false' || v === 'plaintext-only' ? v : 'inherit';
  }, function (v) {
    v = String(v).toLowerCase();
    if (v === 'inherit') this.removeAttribute('contenteditable');
    else if (v === 'true' || v === 'false' || v === 'plaintext-only') this.setAttribute('contenteditable', v);
    else throw new DOMException("Failed to set the 'contentEditable' property on 'HTMLElement': The value provided ('" + v + "') is not one of 'true', 'false', 'plaintext-only', or 'inherit'.", 'SyntaxError');
  });

  // Propriedade que aponta outro elemento pelo `id` no atributo; o objeto
  // dado por script vale mesmo sem `id`.
  function elementRef(P, prop, attr) {
    var slot = '__' + prop;
    getter(P, prop, function () {
      var v = this.getAttribute(attr);
      if (v === null) return null;
      if (v === '' && this[slot]) return this[slot].getRootNode() === this.getRootNode() ? this[slot] : null;
      return v ? this.getRootNode().querySelector('#' + CSS.escape(v)) : null;
    }, function (el) {
      if (el === null || el === undefined) { this.removeAttribute(attr); return; }
      if (!(el instanceof G.Element)) throw new TypeError("Failed to set the '" + prop + "' property: Failed to convert value to 'Element'.");
      this.setAttribute(attr, '');
      def(this, slot, el);
    });
  }
  [G.HTMLButtonElement.prototype, G.HTMLInputElement.prototype].forEach(function (P) { elementRef(P, 'popoverTargetElement', 'popovertarget'); });
  elementRef(G.HTMLButtonElement.prototype, 'commandForElement', 'commandfor');
  getter(G.HTMLButtonElement.prototype, 'command', function () {
    var v = this.getAttribute('command') || '', l = v.toLowerCase();
    return v.slice(0, 2) === '--' ? v : COMMANDS.indexOf(l) >= 0 ? l : '';
  }, function (v) { this.setAttribute('command', String(v)); });
  var COMMANDS = ['show-popover', 'hide-popover', 'toggle-popover', 'show-modal', 'close', 'request-close'];

  // ---------------------------------------------------------- popovers
  // O aberto leva `data-rush-popover-open` (o `:popover-open` do CSS).
  var OPEN = 'data-rush-popover-open';
  var autoStack = []; // popovers `auto` abertos, do primeiro ao último
  function popoverOpen(el) { return el.hasAttribute(OPEN); }
  function checkPopover(el, op) {
    if (el.popover === null) throw new DOMException("Failed to execute '" + op + "' on 'HTMLElement': Not supported on elements that do not have a valid value for the 'popover' attribute.", 'NotSupportedError');
    if (!el.isConnected) throw new DOMException("Failed to execute '" + op + "' on 'HTMLElement': Invalid on disconnected popover elements.", 'InvalidStateError');
  }
  function toggleEvent(el, type, from, to, cancelable) {
    return trusted(G.ToggleEvent, type, { oldState: from, newState: to, cancelable: !!cancelable });
  }
  // Dois `toggle` seguidos viram um só, com o estado de antes do primeiro.
  function queueToggle(el, from, to) {
    var p = el.__toggle;
    if (p) { p.to = to; return; }
    p = { from: from, to: to };
    def(el, '__toggle', p);
    N.postTask(function () { def(el, '__toggle', null); dispatch(el, toggleEvent(el, 'toggle', p.from, p.to)); });
  }
  function showPopover(el, source) {
    checkPopover(el, 'showPopover');
    if (popoverOpen(el)) return;
    if (!dispatch(el, toggleEvent(el, 'beforetoggle', 'closed', 'open', true)) || !el.isConnected || popoverOpen(el) || el.popover === null) return;
    if (el.popover !== 'manual') {
      // Fecha os outros, menos os que contêm este ou quem o abriu.
      hideUntil(function (o) { return o.contains(el) || !!source && o.contains(source); });
      autoStack.push(el);
    }
    def(el, '__opener', source || null);
    def(el, '__backTo', D.activeElement);
    el.setAttribute(OPEN, '');
    queueToggle(el, 'closed', 'open');
    var f = el.hasAttribute('autofocus') ? el : el.querySelector('[autofocus]');
    if (f) f.focus();
  }
  function hidePopover(el, refocus) {
    if (!popoverOpen(el)) return;
    var i = autoStack.indexOf(el);
    if (i >= 0) {
      while (autoStack.length > i + 1) hidePopover(autoStack[autoStack.length - 1]);
      autoStack.splice(i, 1);
    }
    dispatch(el, toggleEvent(el, 'beforetoggle', 'open', 'closed'));
    el.removeAttribute(OPEN);
    queueToggle(el, 'open', 'closed');
    if (refocus && el.__backTo && el.contains(D.activeElement)) el.__backTo.focus();
  }
  // Fecha os `auto` de cima até achar um que `keep` segura.
  function hideUntil(keep) {
    autoStack = autoStack.filter(popoverOpen);
    while (autoStack.length && !keep(autoStack[autoStack.length - 1])) hidePopover(autoStack[autoStack.length - 1]);
  }
  methods(HEP, {
    showPopover: function (o) { showPopover(this, o && o.source); },
    hidePopover: function () { checkPopover(this, 'hidePopover'); hidePopover(this, true); },
    togglePopover: function (o) {
      var force = o && typeof o === 'object' ? o.force : o, open = popoverOpen(this);
      checkPopover(this, 'togglePopover');
      if (open && !force) hidePopover(this, true);
      else if (!open && (force === undefined || force)) showPopover(this, o && o.source);
      return popoverOpen(this);
    }
  });
  // Aperto do ponteiro fora de um popover `auto` o fecha. O botão que o
  // controla fica de fora: é o clique dele que alterna.
  function lightDismiss(target) {
    if (!autoStack.length) return;
    var btn = target && target.closest ? target.closest('button,input') : null;
    var owned = btn && (btn.popoverTargetElement || btn.commandForElement);
    hideUntil(function (o) { return o.contains(target) || o === owned || o.contains(btn); });
  }
  // Esc: fecha o popover ou o diálogo modal de cima. `true` se fechou.
  function escapeCloses() {
    autoStack = autoStack.filter(popoverOpen);
    if (autoStack.length) { hidePopover(autoStack[autoStack.length - 1], true); return true; }
    var ds = Array.from(D.querySelectorAll('dialog[open]')).filter(function (d) { return d.__modal; });
    var top = ds[ds.length - 1];
    if (!top || top.getAttribute('closedby') === 'none') return false;
    top.requestClose();
    return true;
  }
  eventClass('CommandEvent', Event, { command: '', source: null });
  // Botão com `popovertarget` ou `commandfor`. `true` se tratou o clique.
  function runCommand(btn) {
    if (btn.disabled) return false;
    var to = btn.commandForElement;
    if (to && btn.command) {
      var cmd = btn.command;
      if (!dispatch(to, trusted(G.CommandEvent, 'command', { command: cmd, source: btn, cancelable: true }))) return true;
      if (cmd.slice(-8) === '-popover' && to.popover !== null) {
        if (popoverOpen(to)) { if (cmd !== 'show-popover') hidePopover(to, true); } else if (cmd !== 'hide-popover') showPopover(to, btn);
      } else if (to.localName === 'dialog') {
        if (cmd === 'show-modal' && !to.open) to.showModal();
        else if (cmd === 'close' && to.open) to.close(btn.hasAttribute('value') ? btn.value : undefined);
        else if (cmd === 'request-close' && to.open) to.requestClose(btn.hasAttribute('value') ? btn.value : undefined);
      }
      return true;
    }
    to = btn.popoverTargetElement;
    if (!to || to.popover === null) return false;
    var how = btn.popoverTargetAction;
    if (popoverOpen(to)) { if (how !== 'show') hidePopover(to, true); } else if (how !== 'hide') showPopover(to, btn);
    return true;
  }

  // -------------------------------------------- propriedades da janela
  // As que o HTML define como acessores do próprio objeto: umas fixas
  // (`document`, `window`, `location`, `top`), outras substituíveis.
  function windowProps() {
    ['document', 'window', 'top'].forEach(function (k) {
      var v = G[k];
      Object.defineProperty(G, k, { get: N.constant('get ' + k, v), set: undefined, enumerable: true, configurable: false });
    });
    ['history', 'navigator', 'crypto', 'customElements', 'closed', 'frameElement', 'isSecureContext', 'crossOriginIsolated'].forEach(function (k) {
      var v = G[k];
      getter(G, k, N.constant('get ' + k, v));
    });
    ['self', 'frames', 'parent', 'screen', 'performance', 'visualViewport', 'locationbar', 'menubar', 'personalbar', 'scrollbars', 'statusbar', 'toolbar', 'clientInformation'].forEach(function (k) {
      if (!(k in G)) return;
      var v = G[k];
      getter(G, k, N.constant('get ' + k, v), named('set ' + k, function (x) {
        Object.defineProperty(G, k, { value: x, writable: true, enumerable: true, configurable: true });
      }));
    });
  }
  function named(n, f) { return Object.defineProperty(f, 'name', { value: n, configurable: true }); }
