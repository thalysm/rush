  // CSSOM (colado no prelúdio por lib.rs). O texto das regras fica no Rust
  // (`Cssom` em sheets.rs); aqui, os objetos que o script vê.
  (function () {
    var StyleSheet = domIface('StyleSheet');
    var CSSRuleList = domIface('CSSRuleList');
    def(CSSRuleList.prototype, 'item', function (i) { return this[i >>> 0] || null; });
    def(CSSRuleList.prototype, Symbol.iterator, Array.prototype[Symbol.iterator]);
    var StyleSheetList = domIface('StyleSheetList');
    def(StyleSheetList.prototype, 'item', function (i) { return this[i >>> 0] || null; });
    def(StyleSheetList.prototype, Symbol.iterator, Array.prototype[Symbol.iterator]);
    def(CSSStyleDeclaration.prototype, Symbol.iterator, Array.prototype[Symbol.iterator]);
    var MediaList = domIface('MediaList');
    def(MediaList.prototype, Symbol.iterator, Array.prototype[Symbol.iterator]);
    // `(min-width:1px)` → `(min-width: 1px)`.
    function tidy(q) { return q.replace(/\s*:\s*/g, ': ').replace(/\(\s+/g, '(').replace(/\s+\)/g, ')').replace(/\s*,\s*/g, ', '); }
    function mediaList(get, set) {
      var m = Object.create(MediaList.prototype);
      function parts() { return get().split(',').map(function (x) { return x.trim(); }).filter(Boolean); }
      getter(m, 'mediaText', function () { return tidy(parts().join(', ')); }, function (v) { set(String(v)); });
      getter(m, 'length', function () { return parts().length; });
      methods(m, {
        item: function (i) { return parts()[i] || null; },
        appendMedium: function (x) { var p = parts(); if (p.indexOf(x) < 0) { p.push(x); set(p.join(', ')); } },
        deleteMedium: function (x) { set(parts().filter(function (y) { return y !== x; }).join(', ')); },
        toString: function () { return this.mediaText; }
      });
      return m;
    }

    // ---------------------------------------------------------- regras
    var CSSRule = domIface('CSSRule');
    var TYPES = { STYLE_RULE: 1, CHARSET_RULE: 2, IMPORT_RULE: 3, MEDIA_RULE: 4, FONT_FACE_RULE: 5, PAGE_RULE: 6, MARGIN_RULE: 9, NAMESPACE_RULE: 10, KEYFRAMES_RULE: 7, KEYFRAME_RULE: 8, COUNTER_STYLE_RULE: 11, SUPPORTS_RULE: 12, FONT_FEATURE_VALUES_RULE: 14 };
    for (var k in TYPES) { Object.defineProperty(CSSRule, k, { value: TYPES[k], enumerable: true }); Object.defineProperty(CSSRule.prototype, k, { value: TYPES[k], enumerable: true }); }
    var Grouping = domIface('CSSGroupingRule', CSSRule);
    var Condition = domIface('CSSConditionRule', Grouping);
    var C = {
      style: domIface('CSSStyleRule', Grouping), media: domIface('CSSMediaRule', Condition), supports: domIface('CSSSupportsRule', Condition),
      container: domIface('CSSContainerRule', Condition), layer: domIface('CSSLayerBlockRule', Grouping), layers: domIface('CSSLayerStatementRule', CSSRule),
      scope: domIface('CSSScopeRule', Grouping), 'starting-style': domIface('CSSStartingStyleRule', Grouping),
      'import': domIface('CSSImportRule', CSSRule), 'font-face': domIface('CSSFontFaceRule', CSSRule), keyframes: domIface('CSSKeyframesRule', CSSRule),
      keyframe: domIface('CSSKeyframeRule', CSSRule), namespace: domIface('CSSNamespaceRule', CSSRule), property: domIface('CSSPropertyRule', CSSRule),
      page: domIface('CSSPageRule', Grouping), 'counter-style': domIface('CSSCounterStyleRule', CSSRule)
    };
    var RULE_TYPE = { style: 1, 'import': 3, media: 4, 'font-face': 5, page: 6, keyframes: 7, keyframe: 8, namespace: 10, 'counter-style': 11, supports: 12 };
    var GROUPS = { media: 1, supports: 1, container: 1, layer: 1, scope: 1, 'starting-style': 1, keyframes: 1 };

    function makeRule(text, sheet, parent, frame) {
      var kind = 'style';
      if (frame) kind = 'keyframe';
      else if (text.charCodeAt(0) === 64) {
        kind = (/^@(-webkit-|-moz-|-o-)?([-\w]+)/.exec(text) || [0, 0, ''])[2].toLowerCase();
        if (kind === 'layer' && text.indexOf('{') < 0) kind = 'layers';
        if (!C[kind]) return null;
      }
      var r = Object.create(C[kind].prototype);
      def(r, '__c', { text: text, kind: kind, sheet: sheet, parent: parent || null, head: null, body: null, kids: null, el: null });
      return r;
    }
    function rs(r) { return r && r.__c || illegalInvocation(); }
    // Separa `cabeçalho { corpo }`.
    function open(s) {
      if (s.head !== null) return s;
      var i = 0, t = s.text, q = 0, depth = 0;
      for (; i < t.length; i++) {
        var c = t.charCodeAt(i);
        if (c === 92) i++;
        else if (q) { if (c === q) q = 0; }
        else if (c === 34 || c === 39) q = c;
        else if (c === 40 || c === 91) depth++;
        else if (c === 41 || c === 93) depth--;
        else if (c === 123 && depth <= 0) break;
      }
      s.head = t.slice(0, i).replace(/;\s*$/, '').trim().replace(/\s+/g, ' ');
      if (s.kind === 'media') s.head = '@media ' + tidy(s.head.replace(/^@media\s*/i, ''));
      else if (s.kind === 'layers') s.head = tidy(s.head);
      else if (s.kind === 'keyframe') s.head = s.head.replace(/\bfrom\b/gi, '0%').replace(/\bto\b/gi, '100%').replace(/\s*,\s*/g, ', ');
      else if (s.kind === 'import') s.head = s.head.replace(/^@import\s+(["'])(.*?)\1/i, '@import url("$2")').replace(/^@import\s+url\(\s*([^"'\s)]+)\s*\)/i, '@import url("$1")');
      s.body = t.slice(i + 1, t.lastIndexOf('}') > i ? t.lastIndexOf('}') : t.length);
      return s;
    }
    function after(s) { return open(s).head.replace(/^@[-\w]+\s*/, ''); }
    // O corpo de uma regra de estilo pode ter regras aninhadas.
    function split(s) {
      if (s.kids) return;
      open(s);
      s.decl = s.body; s.kids = [];
      if (GROUPS[s.kind]) { s.kids = N.cssSplit(s.body); s.decl = ''; }
      else if (s.kind === 'style' && s.body.indexOf('{') >= 0) {
        var d = [], b = s.body, at = 0, depth = 0;
        for (var i = 0; i < b.length; i++) {
          var c = b[i];
          if (c === '{') depth++;
          else if (c === '}') { if (--depth === 0) { s.kids.push(b.slice(at, i + 1).trim()); at = i + 1; } }
          else if (c === ';' && depth === 0) { d.push(b.slice(at, i)); at = i + 1; }
        }
        d.push(b.slice(at));
        s.decl = d.join(';');
      }
      s.kids = list(s.kids, s.sheet, s.self, s.kind === 'keyframes');
    }
    function list(texts, sheet, parent, frames) {
      var out = [];
      texts.forEach(function (t) { var r = makeRule(t, sheet, parent, frames); if (r) out.push(r); });
      Object.setPrototypeOf(out, CSSRuleList.prototype);
      return out;
    }
    function text(r) {
      var s = rs(r);
      open(s);
      if (s.body === '' && s.text.indexOf('{') < 0) return s.head + ';';
      s.self = r;
      split(s);
      var d = s.el ? s.el.style.cssText : declText(s.decl, s.kind);
      var kids = Array.prototype.map.call(s.kids, text);
      if (GROUPS[s.kind]) return s.head + ' {' + (kids.length ? '\n  ' + kids.join('\n  ') : '') + '\n}';
      if (kids.length) return s.head + ' {\n  ' + (d ? d + '\n  ' : '') + kids.join('\n  ') + '\n}';
      return s.head + ' { ' + (d ? d + ' ' : '') + '}';
    }
    // O elemento solto que guarda declarações de uma regra `kind`. Os
    // descritores de `@font-face`, `@page`... não são propriedades.
    function holder(kind) {
      var el = D.createElement('span');
      if (kind !== 'style' && kind !== 'keyframe') N.rawStyle(el);
      return el;
    }
    function declText(t, kind) {
      if (!t.trim()) return '';
      var el = holder(kind);
      el.style.cssText = t;
      return el.style.cssText;
    }
    // Uma regra mudou: refaz o texto dela e o das que a contêm.
    function touch(r) {
      var s = rs(r);
      s.text = text(r);
      if (s.parent) touch(s.parent);
      else if (s.sheet) s.sheet.__put(r, s.text);
    }
    getter(CSSRule.prototype, 'cssText', function () { return text(this); }, function () {});
    getter(CSSRule.prototype, 'type', function () { return RULE_TYPE[rs(this).kind] || 0; });
    getter(CSSRule.prototype, 'parentRule', function () { return rs(this).parent; });
    getter(CSSRule.prototype, 'parentStyleSheet', function () { return rs(this).sheet; });
    function kidsOf(r) { var s = rs(r); s.self = r; split(s); return s.kids; }
    [Grouping.prototype, C.keyframes.prototype].forEach(function (p) { getter(p, 'cssRules', function () { return kidsOf(this); }); });
    // `nested`: dentro de uma regra o seletor pode começar por `>`.
    function oneRule(t, where, nested) {
      var l = N.cssSplit(t);
      if (l.length !== 1 || (l[0][0] !== '@' && !(l[0].indexOf('{') > 0 && (nested || N.cssSelectors(l[0].slice(0, l[0].indexOf('{'))))))) throw new DOMException(where + "Failed to parse the rule '" + t + "'.", 'SyntaxError');
      return l[0];
    }
    methods(Grouping.prototype, {
      insertRule: function (t, i) {
        i = i === undefined ? 0 : i >>> 0;
        var l = kidsOf(this), where = "Failed to execute 'insertRule' on 'CSSGroupingRule': ";
        if (i > l.length) throw new DOMException(where + 'the index ' + i + ' must be less than or equal to the length of the rule list.', 'IndexSizeError');
        var r = makeRule(oneRule(String(t), where, rs(this).kind === 'style'), rs(this).sheet, this);
        if (!r) throw new DOMException(where + "Failed to parse the rule '" + t + "'.", 'SyntaxError');
        Array.prototype.splice.call(l, i, 0, r);
        touch(this);
        return i;
      },
      deleteRule: function (i) {
        var l = kidsOf(this); i = i >>> 0;
        if (i >= l.length) throw new DOMException("Failed to execute 'deleteRule' on 'CSSGroupingRule': the index " + i + ' is greated than the length of the rule list.', 'IndexSizeError');
        Array.prototype.splice.call(l, i, 1);
        touch(this);
      }
    });
    // `rule.style`: o estilo inline de um elemento solto (ver `watchStyle`).
    function styleOf() {
      var s = rs(this), r = this;
      if (!s.el) {
        s.self = r; split(s);
        var el = holder(s.kind);
        el.style.cssText = s.decl;
        def(el, '__rule', { __styled: function () { touch(r); } });
        N.watchStyle(el);
        s.el = el;
      }
      return s.el.style;
    }
    ['style', 'font-face', 'keyframe', 'page'].forEach(function (k) {
      getter(C[k].prototype, 'style', styleOf, function (v) { styleOf.call(this).cssText = v; });
    });
    getter(C.style.prototype, 'selectorText', function () { return open(rs(this)).head; }, function (v) { if (!N.cssSelectors(String(v))) return; open(rs(this)).head = String(v).trim(); touchHead(this); });
    function touchHead(r) { var s = rs(r); s.self = r; split(s); touch(r); }
    getter(C.keyframe.prototype, 'keyText', function () { return open(rs(this)).head; }, function (v) { open(rs(this)).head = String(v).trim(); touchHead(this); });
    getter(C.page.prototype, 'selectorText', function () { return after(rs(this)); });
    getter(Condition.prototype, 'conditionText', function () { return rs(this).kind === 'media' ? tidy(after(rs(this))) : after(rs(this)); });
    getter(C.media.prototype, 'media', function () {
      var r = this, s = rs(r);
      return s.media || (s.media = mediaList(function () { return after(s); }, function (v) { open(s); s.head = '@media ' + v; touchHead(r); }));
    });
    getter(C.container.prototype, 'containerName', function () { var m = /^([-\w]+)\s*(?=\(|not|$)/.exec(after(rs(this))); return m && m[1] !== 'not' ? m[1] : ''; });
    getter(C.container.prototype, 'containerQuery', function () { return after(rs(this)).slice(this.containerName.length).trim(); });
    getter(C.keyframes.prototype, 'name', function () { return after(rs(this)).replace(/^["']|["']$/g, ''); }, function (v) { open(rs(this)); rs(this).head = '@keyframes ' + v; touchHead(this); });
    getter(C.keyframes.prototype, 'length', function () { return kidsOf(this).length; });
    methods(C.keyframes.prototype, {
      appendRule: function (t) { Array.prototype.push.call(kidsOf(this), makeRule(String(t), rs(this).sheet, this, true)); touch(this); },
      findRule: function (key) { return Array.prototype.filter.call(kidsOf(this), function (r) { return r.keyText === key; })[0] || null; },
      deleteRule: function (key) { var l = kidsOf(this), i = Array.prototype.indexOf.call(l, this.findRule(key)); if (i >= 0) { Array.prototype.splice.call(l, i, 1); touch(this); } }
    });
    getter(C.layer.prototype, 'name', function () { return after(rs(this)); });
    getter(C.layers.prototype, 'nameList', function () { return after(rs(this)).split(',').map(function (x) { return x.trim(); }); });
    getter(C.property.prototype, 'name', function () { return after(rs(this)); });
    getter(C['counter-style'].prototype, 'name', function () { return after(rs(this)); });
    ['syntax', 'inherits', 'initial-value'].forEach(function (d) {
      getter(C.property.prototype, d === 'initial-value' ? 'initialValue' : d, function () {
        var m = new RegExp('(?:^|[;\\s])' + d + '\\s*:\\s*([^;]*)').exec(open(rs(this)).body), v = m ? m[1].trim() : null;
        return d === 'inherits' ? v === 'true' : v && d === 'syntax' ? v.replace(/^["']|["']$/g, '') : v;
      });
    });
    function importOf(r) { return /^@import\s+(?:url\(\s*)?["']?([^"')\s]*)["']?\s*\)?\s*(.*)$/i.exec(open(rs(r)).head) || [0, '', '']; }
    getter(C['import'].prototype, 'href', function () { return importOf(this)[1]; });
    getter(C['import'].prototype, 'media', function () { var r = this; return mediaList(function () { return importOf(r)[2].replace(/^(layer(\([^)]*\))?|supports\([^)]*\))\s*/g, ''); }, function () {}); });
    getter(C['import'].prototype, 'styleSheet', function () { return null; });
    getter(C.namespace.prototype, 'namespaceURI', function () { return (/["']?([^"'()\s]+)["']?\)?$/.exec(after(rs(this))) || [0, ''])[1]; });
    getter(C.namespace.prototype, 'prefix', function () { return (/^([-\w]+)\s/.exec(after(rs(this))) || [0, ''])[1]; });

    // ---------------------------------------------------------- folhas
    function CSSStyleSheet(o) {
      if (!new.target) throw new TypeError("Failed to construct 'CSSStyleSheet': Please use the 'new' operator.");
      // Uma folha construída é um `<style>` que nunca entra na página.
      var node = D.createElement('style');
      init(this, node, true);
      if (o && o.media !== undefined) node.setAttribute('media', typeof o.media === 'string' ? o.media : o.media.mediaText);
      if (o && o.disabled) this.disabled = true;
    }
    domIface('CSSStyleSheet', StyleSheet, CSSStyleSheet);
    var SP = CSSStyleSheet.prototype;
    function init(s, node, made) { def(s, '__s', { node: node, made: made, off: false, rules: null, media: null }); }
    function ss(s) { return s && s.__s || illegalInvocation(); }
    function rulesOf(sheet, where) {
      var s = ss(sheet);
      if (!s.made && N.sheetState(s.node) % 4 === 2) throw new DOMException("Failed to " + where + " 'CSSStyleSheet': Cannot access rules", 'SecurityError');
      if (!s.rules) s.rules = list(N.sheetRules(s.node), sheet, null);
      return s.rules;
    }
    getter(SP, 'cssRules', function () { return rulesOf(this, "read the 'cssRules' property from"); });
    getter(SP, 'rules', function () { return rulesOf(this, "read the 'rules' property from"); });
    getter(SP, 'ownerRule', function () { return null; });
    getter(StyleSheet.prototype, 'ownerNode', function () { var s = ss(this); return s.made || !s.node.isConnected ? null : s.node; });
    getter(StyleSheet.prototype, 'parentStyleSheet', function () { return null; });
    getter(StyleSheet.prototype, 'type', function () { return 'text/css'; });
    getter(StyleSheet.prototype, 'title', function () { return ss(this).node.getAttribute('title') || null; });
    getter(StyleSheet.prototype, 'href', function () { var n = ss(this).node; return n.localName === 'link' ? n.href : null; });
    getter(StyleSheet.prototype, 'disabled', function () { return ss(this).off; }, function (v) { ss(this).off = !!v; N.sheetDisable(ss(this).node, !!v); });
    getter(StyleSheet.prototype, 'media', function () {
      var s = ss(this);
      return s.media || (s.media = mediaList(function () { return s.node.getAttribute('media') || ''; }, function (v) { s.node.setAttribute('media', v); }));
    });
    function edit(sheet, i, out, t) { N.sheetEdit(ss(sheet).node, i, out, t); }
    methods(SP, {
      insertRule: function (t, i) {
        i = i === undefined ? 0 : i >>> 0;
        var where = "Failed to execute 'insertRule' on 'CSSStyleSheet': ";
        var l = rulesOf(this, "execute 'insertRule' on");
        if (i > l.length) throw new DOMException(where + 'The index provided (' + i + ') is larger than the maximum index (' + l.length + ').', 'IndexSizeError');
        t = oneRule(String(t), where);
        var r = makeRule(t, this, null);
        if (!r) throw new DOMException(where + "Failed to parse the rule '" + t + "'.", 'SyntaxError');
        if (rs(r).kind === 'import' && ss(this).made) throw new DOMException(where + "Can't insert @import rules into a constructed stylesheet.", 'SyntaxError');
        Array.prototype.splice.call(l, i, 0, r);
        edit(this, i, 0, t);
        return i;
      },
      deleteRule: function (i) {
        var l = rulesOf(this, "execute 'deleteRule' on"); i = i >>> 0;
        if (i >= l.length) throw new DOMException("Failed to execute 'deleteRule' on 'CSSStyleSheet': The index provided (" + i + ') is larger than the maximum index (' + (l.length - 1) + ').', 'IndexSizeError');
        Array.prototype.splice.call(l, i, 1);
        edit(this, i, 1, null);
      },
      addRule: function (sel, style, i) { this.insertRule(sel + '{' + (style || '') + '}', i === undefined ? this.cssRules.length : i); return -1; },
      removeRule: function (i) { this.deleteRule(i || 0); },
      replaceSync: function (t) {
        var s = ss(this);
        if (!s.made) throw new DOMException("Failed to execute 'replaceSync' on 'CSSStyleSheet': Can't call replaceSync on non-constructed CSSStyleSheets.", 'NotAllowedError');
        edit(this, -1, 0, String(t));
        s.rules = null;
      },
      replace: function (t) { try { this.replaceSync(t); } catch (e) { return Promise.reject(e); } return Promise.resolve(this); }
    });
    def(SP, '__put', function (r, t) { var i = Array.prototype.indexOf.call(ss(this).rules, r); if (i >= 0) edit(this, i, 1, t); });

    function sheetOf(el) {
      // Muda quando o texto do `<style>` muda (a folha é outra).
      var key = N.sheetState(el);
      if (!key) return null;
      if (el.localName === 'link') key = el.href;
      var s = el.__sheet;
      if (!s || s.__key !== key) {
        s = Object.create(SP);
        init(s, el, false);
        def(s, '__key', key);
        def(el, '__sheet', s);
      }
      return s;
    }
    [G.HTMLStyleElement, G.HTMLLinkElement, G.SVGStyleElement].forEach(function (E) {
      getter(E.prototype, 'sheet', function () { return sheetOf(this); });
    });
    getter(G.HTMLStyleElement.prototype, 'disabled', function () { var s = sheetOf(this); return !!s && s.disabled; }, function (v) { var s = sheetOf(this); if (s) s.disabled = v; });
    // Folhas em ordem; a lista só é refeita quando a árvore muda.
    function sheetsIn(root) {
      var l = Array.prototype.map.call(root.querySelectorAll('style, link[rel~="stylesheet" i]'), sheetOf).filter(Boolean);
      Object.setPrototypeOf(l, StyleSheetList.prototype);
      return l;
    }
    function adoptedOf(root) {
      var a = root.__adopted;
      if (a) return a;
      var list = [];
      function sync() { N.adoptSheets(root, list.map(function (s) { return ss(s).node; })); }
      function check(s) {
        if (!(s instanceof CSSStyleSheet)) throw new TypeError("Failed to set the 'adoptedStyleSheets' property: Failed to convert value to 'CSSStyleSheet'.");
        if (!ss(s).made) throw new DOMException("Failed to set the 'adoptedStyleSheets' property: Can't adopt non-constructed stylesheets.", 'NotAllowedError');
      }
      // `push`, `splice` e índices do script valem na hora.
      a = new Proxy(list, {
        set: function (t, k, v) {
          if (typeof k === 'string' && /^\d+$/.test(k)) check(v);
          t[k] = v;
          if (k === 'length' || t.length === t.filter(Boolean).length) sync();
          return true;
        },
        deleteProperty: function (t, k) { return delete t[k]; }
      });
      def(root, '__adopted', a);
      def(root, '__adopt', function (v) {
        v = Array.from(v); v.forEach(check);
        list.length = 0; Array.prototype.push.apply(list, v);
        sync();
      });
      return a;
    }
    [G.Document.prototype, G.ShadowRoot.prototype].forEach(function (p) {
      getter(p, 'styleSheets', function () { return sheetsIn(this); });
      getter(p, 'adoptedStyleSheets', function () { return adoptedOf(this); }, function (v) { adoptedOf(this); this.__adopt(v); });
    });
  })();
