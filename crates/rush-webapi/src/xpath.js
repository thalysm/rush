  // -------------------------------------------------------------- XPath 1.0
  // document.evaluate, XPathEvaluator, XPathExpression e XPathResult (DOM
  // Living Standard + XPath 1.0). Em documentos HTML, os nomes dos testes
  // casam sem diferenciar maiúsculas com os elementos HTML, como no Chrome e
  // no Firefox. Atributos entram como os objetos de `element.attributes`.
  var XPR = {
    ANY_TYPE: 0, NUMBER_TYPE: 1, STRING_TYPE: 2, BOOLEAN_TYPE: 3,
    UNORDERED_NODE_ITERATOR_TYPE: 4, ORDERED_NODE_ITERATOR_TYPE: 5,
    UNORDERED_NODE_SNAPSHOT_TYPE: 6, ORDERED_NODE_SNAPSHOT_TYPE: 7,
    ANY_UNORDERED_NODE_TYPE: 8, FIRST_ORDERED_NODE_TYPE: 9
  };
  function xpSyntax(src, why) {
    return new G.DOMException("Failed to execute 'evaluate' on 'Document': The string '" + src + "' is not a valid XPath expression." + (why ? ' (' + why + ')' : ''), 'SyntaxError');
  }
  function xpTypeErr(msg) { return new TypeError(msg); }

  // ---- léxico
  function xpLex(src) {
    var toks = [], i = 0, n = src.length;
    var nameStart = /[A-Za-z_À-￿]/, nameChar = /[A-Za-z0-9_.\-·À-￿]/;
    while (i < n) {
      var c = src[i];
      if (c === ' ' || c === '\t' || c === '\n' || c === '\r') { i++; continue; }
      var two = src.substr(i, 2);
      if (two === '//' || two === '::' || two === '..' || two === '!=' || two === '<=' || two === '>=') { toks.push({ t: two }); i += 2; continue; }
      if (c === '.' && /[0-9]/.test(src[i + 1] || '')) {
        var m = /^\.[0-9]+/.exec(src.slice(i)); toks.push({ t: 'num', v: Number(m[0]) }); i += m[0].length; continue;
      }
      if (/[0-9]/.test(c)) {
        var m2 = /^[0-9]+(\.[0-9]*)?/.exec(src.slice(i)); toks.push({ t: 'num', v: Number(m2[0]) }); i += m2[0].length; continue;
      }
      if (c === '"' || c === "'") {
        var j = src.indexOf(c, i + 1);
        if (j < 0) throw xpSyntax(src, 'literal sem fim');
        toks.push({ t: 'str', v: src.slice(i + 1, j) }); i = j + 1; continue;
      }
      if ('()[]@,/|+-=<>*$.'.indexOf(c) >= 0) { toks.push({ t: c }); i++; continue; }
      if (nameStart.test(c)) {
        var s = i;
        while (i < n && nameChar.test(src[i])) i++;
        // QName (prefixo:local) ou prefixo:*
        if (src[i] === ':' && src[i + 1] !== ':') {
          if (src[i + 1] === '*') { i += 2; }
          else if (nameStart.test(src[i + 1] || '')) { i++; while (i < n && nameChar.test(src[i])) i++; }
        }
        toks.push({ t: 'name', v: src.slice(s, i) }); continue;
      }
      throw xpSyntax(src, "caractere '" + c + "'");
    }
    return toks;
  }

  // ---- árvore: utilidades
  function xpIsAttr(x) { return x && x.nodeType === undefined && x.ownerElement !== undefined; }
  function xpType(x) { return xpIsAttr(x) ? 2 : x.nodeType; }
  function xpParent(x) { return xpIsAttr(x) ? x.ownerElement : x.parentNode; }
  function xpAttrs(el, cache) {
    var a = cache.get(el);
    if (!a) { a = el.attributes ? Array.prototype.slice.call(el.attributes) : []; cache.set(el, a); }
    return a;
  }
  function xpChildren(x) {
    var out = [];
    if (xpIsAttr(x)) return out;
    for (var c = x.firstChild; c; c = c.nextSibling) {
      // XPath vê texto adjacente como um nó; aqui cada Text conta (como os navegadores).
      if (c.nodeType === 10) continue;
      out.push(c);
    }
    return out;
  }
  function xpRoot(x) { var p = x; while (xpParent(p)) p = xpParent(p); return p; }
  function xpStringValue(x) {
    var t = xpType(x);
    if (t === 2) return String(x.value);
    if (t === 3 || t === 4 || t === 8 || t === 7) return String(x.nodeValue == null ? '' : x.nodeValue);
    var out = '';
    (function walk(p) { for (var c = p.firstChild; c; c = c.nextSibling) { if (c.nodeType === 3 || c.nodeType === 4) out += c.nodeValue; else if (c.nodeType === 1 || c.nodeType === 11) walk(c); } })(x);
    return out;
  }
  // Ordem do documento: caminho de índices (atributos antes dos filhos).
  function xpKey(x, keys, cache) {
    var k = keys.get(x);
    if (k) return k;
    if (xpIsAttr(x)) {
      var el = x.ownerElement, list = xpAttrs(el, cache), idx = list.indexOf(x);
      k = xpKey(el, keys, cache).concat([-1000 + (idx < 0 ? 999 : idx)]);
    } else {
      var p = x.parentNode;
      if (!p) k = [];
      else {
        var i = 0;
        for (var c = p.firstChild; c && c !== x; c = c.nextSibling) i++;
        k = xpKey(p, keys, cache).concat([i]);
      }
    }
    keys.set(x, k);
    return k;
  }
  function xpCmpKeys(a, b) {
    for (var i = 0; i < a.length && i < b.length; i++) if (a[i] !== b[i]) return a[i] - b[i];
    return a.length - b.length;
  }
  function xpSort(nodes, ctx) {
    var uniq = [], seen = new Set();
    for (var i = 0; i < nodes.length; i++) if (!seen.has(nodes[i])) { seen.add(nodes[i]); uniq.push(nodes[i]); }
    if (uniq.length < 2) return uniq;
    return uniq.sort(function (a, b) { return xpCmpKeys(xpKey(a, ctx.keys, ctx.attrs), xpKey(b, ctx.keys, ctx.attrs)); });
  }

  // ---- conversões
  function xpIsSet(v) { return Array.isArray(v); }
  function xpNumToStr(n) {
    if (n !== n) return 'NaN';
    if (n === Infinity) return 'Infinity';
    if (n === -Infinity) return '-Infinity';
    if (n === 0) return '0';
    var s = String(n);
    if (s.indexOf('e') < 0) return s;
    // Sem notação científica (XPath 1.0 §4.2).
    var neg = n < 0, a = Math.abs(n), m = /^(\d)(?:\.(\d+))?e([+-]\d+)$/.exec(a.toExponential());
    var digits = m[1] + (m[2] || ''), exp = Number(m[3]), out;
    if (exp >= 0) out = digits.length - 1 <= exp ? digits + new Array(exp - digits.length + 2).join('0') : digits.slice(0, exp + 1) + '.' + digits.slice(exp + 1);
    else out = '0.' + new Array(-exp).join('0') + digits;
    return (neg ? '-' : '') + out;
  }
  function xpStr(v) {
    if (xpIsSet(v)) return v.length ? xpStringValue(v[0]) : '';
    if (typeof v === 'number') return xpNumToStr(v);
    if (typeof v === 'boolean') return v ? 'true' : 'false';
    return String(v);
  }
  function xpNum(v) {
    if (typeof v === 'number') return v;
    if (typeof v === 'boolean') return v ? 1 : 0;
    var s = xpStr(v);
    return /^[\x20\x09\x0D\x0A]*-?([0-9]+(\.[0-9]*)?|\.[0-9]+)[\x20\x09\x0D\x0A]*$/.test(s) ? Number(s) : NaN;
  }
  function xpBool(v) {
    if (xpIsSet(v)) return v.length > 0;
    if (typeof v === 'number') return v !== 0 && v === v;
    if (typeof v === 'string') return v.length > 0;
    return !!v;
  }
  function xpCompare(op, a, b) {
    function prim(x, y) {
      if (op === '=' || op === '!=') {
        var eq;
        if (typeof x === 'boolean' || typeof y === 'boolean') eq = xpBool(x) === xpBool(y);
        else if (typeof x === 'number' || typeof y === 'number') eq = xpNum(x) === xpNum(y);
        else eq = xpStr(x) === xpStr(y);
        return op === '=' ? eq : !eq;
      }
      var p = xpNum(x), q = xpNum(y);
      return op === '<' ? p < q : op === '<=' ? p <= q : op === '>' ? p > q : p >= q;
    }
    var sa = xpIsSet(a), sb = xpIsSet(b), i, j;
    if (sa && sb) {
      for (i = 0; i < a.length; i++) for (j = 0; j < b.length; j++) if (prim(xpStringValue(a[i]), xpStringValue(b[j]))) return true;
      return false;
    }
    if (sa || sb) {
      var set = sa ? a : b, other = sa ? b : a;
      if (typeof other === 'boolean') return sa ? prim(xpBool(set), other) : prim(other, xpBool(set));
      for (i = 0; i < set.length; i++) {
        var sv = typeof other === 'number' ? xpNum(xpStringValue(set[i])) : xpStringValue(set[i]);
        if (sa ? prim(sv, other) : prim(other, sv)) return true;
      }
      return false;
    }
    return prim(a, b);
  }

  // ---- eixos e testes
  function xpAxis(axis, x, ctx) {
    var out = [], c, p;
    switch (axis) {
      case 'child': return xpChildren(x);
      case 'self': return [x];
      case 'parent': p = xpParent(x); return p ? [p] : [];
      case 'attribute': return xpType(x) === 1 ? xpAttrs(x, ctx.attrs).slice() : [];
      case 'namespace': return [];
      case 'descendant':
      case 'descendant-or-self':
        if (axis === 'descendant-or-self') out.push(x);
        (function walk(n) { var k = xpChildren(n); for (var i = 0; i < k.length; i++) { out.push(k[i]); walk(k[i]); } })(x);
        return out;
      case 'ancestor':
      case 'ancestor-or-self':
        if (axis === 'ancestor-or-self') out.push(x);
        for (p = xpParent(x); p; p = xpParent(p)) out.push(p);
        return out; // ordem reversa
      case 'following-sibling':
        if (xpIsAttr(x)) return [];
        for (c = x.nextSibling; c; c = c.nextSibling) if (c.nodeType !== 10) out.push(c);
        return out;
      case 'preceding-sibling':
        if (xpIsAttr(x)) return [];
        for (c = x.previousSibling; c; c = c.previousSibling) if (c.nodeType !== 10) out.push(c);
        return out; // reversa
      case 'following':
        var start = x;
        if (xpIsAttr(x)) { start = x.ownerElement; out.push.apply(out, xpAxis('descendant', start, ctx)); }
        for (p = start; p; p = xpParent(p)) {
          for (c = p.nextSibling; c; c = c.nextSibling) {
            if (c.nodeType === 10) continue;
            out.push(c);
            out.push.apply(out, xpAxis('descendant', c, ctx));
          }
        }
        return out;
      case 'preceding':
        var anc = new Set();
        for (p = xpParent(x); p; p = xpParent(p)) anc.add(p);
        var root = xpRoot(x), all = xpAxis('descendant', root, ctx), kx = xpKey(x, ctx.keys, ctx.attrs);
        for (var i = all.length - 1; i >= 0; i--) {
          var nd = all[i];
          if (anc.has(nd)) continue;
          if (xpCmpKeys(xpKey(nd, ctx.keys, ctx.attrs), kx) < 0) out.push(nd);
        }
        return out; // reversa
    }
    return out;
  }
  var XP_REVERSE = { ancestor: 1, 'ancestor-or-self': 1, preceding: 1, 'preceding-sibling': 1 };
  function xpMakeTest(kind, name, ctxNs) {
    if (kind === 'node') return function () { return true; };
    if (kind === 'text') return function (x) { var t = xpType(x); return t === 3 || t === 4; };
    if (kind === 'comment') return function (x) { return xpType(x) === 8; };
    if (kind === 'pi') return function (x) { return xpType(x) === 7 && (name == null || x.target === name); };
    // teste de nome: tipo principal do eixo (atributo ou elemento)
    var local = name, any = name === '*', prefAny = false;
    var colon = name.indexOf(':');
    if (colon > 0) { local = name.slice(colon + 1); prefAny = local === '*'; }
    var lower = local.toLowerCase();
    return function (x, principal) {
      var t = xpType(x);
      if (t !== principal) return false;
      if (any || prefAny) return true;
      var ln = t === 2 ? String(x.localName || x.name) : String(x.localName || '');
      if (ln === local) return true;
      // documento HTML: elementos HTML sem diferenciar maiúsculas
      return t === 1 && (x.namespaceURI === 'http://www.w3.org/1999/xhtml' || x.namespaceURI == null) && ln.toLowerCase() === lower;
    };
  }

  // ---- parser → funções (ctx: {node, pos, size, keys, attrs, vars})
  function xpCompile(src) {
    var toks = xpLex(src), p = 0;
    function peek(o) { return toks[p + (o || 0)]; }
    function is(t, v, o) { var k = peek(o); return !!k && k.t === t && (v === undefined || k.v === v); }
    function eat(t, v) { if (!is(t, v)) throw xpSyntax(src, 'esperava ' + (v || t)); return toks[p++]; }
    var NODE_TYPES = { comment: 1, text: 1, 'processing-instruction': 1, node: 1 };
    var AXES = { ancestor: 1, 'ancestor-or-self': 1, attribute: 1, child: 1, descendant: 1, 'descendant-or-self': 1, following: 1, 'following-sibling': 1, namespace: 1, parent: 1, preceding: 1, 'preceding-sibling': 1, self: 1 };

    function binary(next, ops) {
      return function () {
        var l = next();
        for (;;) {
          var k = peek(), op = null;
          if (!k) break;
          if (ops[k.t] && k.t !== 'name') op = k.t;
          else if (k.t === 'name' && ops[k.v]) op = k.v;
          else if (k.t === '*' && ops['*']) op = '*';
          if (!op) break;
          p++;
          l = mkBin(op, l, next());
        }
        return l;
      };
    }
    function mkBin(op, l, r) {
      switch (op) {
        case 'or': return function (c) { return xpBool(l(c)) || xpBool(r(c)); };
        case 'and': return function (c) { return xpBool(l(c)) && xpBool(r(c)); };
        case '=': case '!=': case '<': case '<=': case '>': case '>=':
          return function (c) { return xpCompare(op, l(c), r(c)); };
        case '+': return function (c) { return xpNum(l(c)) + xpNum(r(c)); };
        case '-': return function (c) { return xpNum(l(c)) - xpNum(r(c)); };
        case '*': return function (c) { return xpNum(l(c)) * xpNum(r(c)); };
        case 'div': return function (c) { return xpNum(l(c)) / xpNum(r(c)); };
        case 'mod': return function (c) { var a = xpNum(l(c)), b = xpNum(r(c)); return a % b; };
      }
    }
    var unary = function () {
      if (is('-')) { p++; var e = unary(); return function (c) { return -xpNum(e(c)); }; }
      return union();
    };
    var mult = binary(unary, { '*': 1, div: 1, mod: 1 });
    var add = binary(mult, { '+': 1, '-': 1 });
    var rel = binary(add, { '<': 1, '<=': 1, '>': 1, '>=': 1 });
    var eq = binary(rel, { '=': 1, '!=': 1 });
    var and = binary(eq, { and: 1 });
    var expr = binary(and, { or: 1 });

    function union() {
      var l = pathExpr();
      while (is('|')) {
        p++;
        var a = l, b = pathExpr();
        l = function (c) {
          var x = a(c), y = b(c);
          if (!xpIsSet(x) || !xpIsSet(y)) throw xpTypeErr('XPath: | precisa de conjuntos de nós');
          return xpSort(x.concat(y), c);
        };
      }
      return l;
    }
    function startsFilter() {
      var k = peek();
      if (!k) return false;
      if (k.t === '$' || k.t === '(' || k.t === 'str' || k.t === 'num') return true;
      return k.t === 'name' && is('(', undefined, 1) && !NODE_TYPES[k.v] && !is('::', undefined, 1);
    }
    function pathExpr() {
      if (startsFilter()) {
        var f = filterExpr();
        if (is('/') || is('//')) {
          var steps = relPath();
          return function (c) {
            var base = f(c);
            if (!xpIsSet(base)) throw xpTypeErr('XPath: caminho depois de algo que não é conjunto de nós');
            return applySteps(base, steps, c);
          };
        }
        return f;
      }
      return locationPath();
    }
    function filterExpr() {
      var e = primary(), preds = predicates();
      if (!preds.length) return e;
      return function (c) {
        var v = e(c);
        if (!xpIsSet(v)) throw xpTypeErr('XPath: predicado em algo que não é conjunto de nós');
        return applyPreds(v, preds, c, false);
      };
    }
    function primary() {
      var k = peek();
      if (k.t === '$') {
        p++; var nm = eat('name').v;
        return function (c) { if (!c.vars || !(nm in c.vars)) throw xpSyntax(src, 'variável $' + nm); return c.vars[nm]; };
      }
      if (k.t === '(') { p++; var e = expr(); eat(')'); return e; }
      if (k.t === 'str') { p++; var s = k.v; return function () { return s; }; }
      if (k.t === 'num') { p++; var n = k.v; return function () { return n; }; }
      return funcCall();
    }
    function funcCall() {
      var name = eat('name').v;
      eat('(');
      var args = [];
      if (!is(')')) { args.push(expr()); while (is(',')) { p++; args.push(expr()); } }
      eat(')');
      var f = XP_FUNCS[name];
      if (!f) throw xpSyntax(src, 'função ' + name + '()');
      if (f.min !== undefined && args.length < f.min || f.max !== undefined && args.length > f.max) throw xpSyntax(src, 'argumentos de ' + name + '()');
      return function (c) { return f.fn(c, args); };
    }
    function predicates() {
      var out = [];
      while (is('[')) { p++; out.push(expr()); eat(']'); }
      return out;
    }
    function locationPath() {
      if (is('/')) {
        p++;
        var k = peek();
        var more = k && (k.t === 'name' || k.t === '*' || k.t === '@' || k.t === '.' || k.t === '..');
        var steps = more ? relPath() : [];
        return function (c) { return applySteps([xpRoot(c.node)], steps, c); };
      }
      if (is('//')) {
        p++;
        var st = [dosStep()].concat(relPath());
        return function (c) { return applySteps([xpRoot(c.node)], st, c); };
      }
      var rs = relPath();
      return function (c) { return applySteps([c.node], rs, c); };
    }
    function dosStep() { return { axis: 'descendant-or-self', test: xpMakeTest('node'), principal: 1, preds: [] }; }
    function relPath() {
      var steps = [step()];
      for (;;) {
        if (is('/')) { p++; steps.push(step()); }
        else if (is('//')) { p++; steps.push(dosStep()); steps.push(step()); }
        else break;
      }
      return steps;
    }
    function step() {
      if (is('.')) { p++; return { axis: 'self', test: xpMakeTest('node'), principal: 1, preds: [] }; }
      if (is('..')) { p++; return { axis: 'parent', test: xpMakeTest('node'), principal: 1, preds: [] }; }
      var axis = 'child';
      if (is('@')) { p++; axis = 'attribute'; }
      else if (is('name') && is('::', undefined, 1)) {
        axis = peek().v;
        if (!AXES[axis]) throw xpSyntax(src, 'eixo ' + axis);
        p += 2;
      }
      var test;
      if (is('*')) { p++; test = xpMakeTest('name', '*'); }
      else {
        var nm = eat('name').v;
        if (NODE_TYPES[nm] && is('(')) {
          p++;
          var arg = null;
          if (nm === 'processing-instruction' && is('str')) arg = toks[p++].v;
          eat(')');
          test = xpMakeTest(nm === 'processing-instruction' ? 'pi' : nm, arg);
        } else test = xpMakeTest('name', nm);
      }
      return { axis: axis, test: test, principal: axis === 'attribute' ? 2 : 1, preds: predicates() };
    }
    function applyPreds(nodes, preds, c, reverse) {
      for (var i = 0; i < preds.length; i++) {
        var size = nodes.length, kept = [];
        for (var j = 0; j < size; j++) {
          var pos = reverse ? size - j : j + 1;
          var sub = { node: nodes[j], pos: pos, size: size, keys: c.keys, attrs: c.attrs, vars: c.vars };
          var r = preds[i](sub);
          if (typeof r === 'number' ? r === pos : xpBool(r)) kept.push(nodes[j]);
        }
        nodes = kept;
      }
      return nodes;
    }
    function applySteps(start, steps, c) {
      var cur = start;
      for (var s = 0; s < steps.length; s++) {
        var st = steps[s], next = [];
        var rev = !!XP_REVERSE[st.axis];
        for (var i = 0; i < cur.length; i++) {
          var cand = xpAxis(st.axis, cur[i], c), sel = [];
          for (var j = 0; j < cand.length; j++) if (st.test(cand[j], st.principal)) sel.push(cand[j]);
          // eixo reverso: as posições contam do mais próximo
          if (st.preds.length) {
            if (rev) { sel = applyPreds(sel.slice().reverse(), st.preds, c, true).reverse(); }
            else sel = applyPreds(sel, st.preds, c, false);
          }
          next.push.apply(next, sel);
        }
        cur = xpSort(next, c);
      }
      return cur;
    }

    var e = expr();
    if (p < toks.length) throw xpSyntax(src, "sobra '" + (toks[p].v || toks[p].t) + "'");
    return e;
  }

  function xpArgStr(c, a, i) { return xpStr(a[i](c)); }
  var XP_FUNCS = {
    last: { max: 0, fn: function (c) { return c.size; } },
    position: { max: 0, fn: function (c) { return c.pos; } },
    count: { min: 1, max: 1, fn: function (c, a) { var v = a[0](c); if (!xpIsSet(v)) throw xpTypeErr('count() precisa de conjunto de nós'); return v.length; } },
    id: { min: 1, max: 1, fn: function (c, a) {
      var v = a[0](c), ids = [];
      if (xpIsSet(v)) v.forEach(function (n) { ids = ids.concat(xpStringValue(n).split(/[\x20\x09\x0D\x0A]+/)); });
      else ids = xpStr(v).split(/[\x20\x09\x0D\x0A]+/);
      var root = xpRoot(c.node), out = [];
      ids.forEach(function (id) {
        if (!id) return;
        var el = root.getElementById ? root.getElementById(id) : (root.querySelector ? root.querySelector('[id="' + id.replace(/"/g, '\\"') + '"]') : null);
        if (el) out.push(el);
      });
      return xpSort(out, c);
    } },
    'local-name': { max: 1, fn: function (c, a) { var n = a.length ? a[0](c)[0] : c.node; if (!n) return ''; var t = xpType(n); return t === 1 || t === 2 ? String(n.localName || n.name || '') : t === 7 ? String(n.target) : ''; } },
    'namespace-uri': { max: 1, fn: function (c, a) { var n = a.length ? a[0](c)[0] : c.node; return n && n.namespaceURI ? String(n.namespaceURI) : ''; } },
    name: { max: 1, fn: function (c, a) { var n = a.length ? a[0](c)[0] : c.node; if (!n) return ''; var t = xpType(n); return t === 1 ? String(n.localName || n.nodeName) : t === 2 ? String(n.name) : t === 7 ? String(n.target) : ''; } },
    string: { max: 1, fn: function (c, a) { return a.length ? xpStr(a[0](c)) : xpStringValue(c.node); } },
    concat: { min: 2, fn: function (c, a) { var s = ''; for (var i = 0; i < a.length; i++) s += xpArgStr(c, a, i); return s; } },
    'starts-with': { min: 2, max: 2, fn: function (c, a) { return xpArgStr(c, a, 0).indexOf(xpArgStr(c, a, 1)) === 0; } },
    contains: { min: 2, max: 2, fn: function (c, a) { return xpArgStr(c, a, 0).indexOf(xpArgStr(c, a, 1)) >= 0; } },
    'substring-before': { min: 2, max: 2, fn: function (c, a) { var s = xpArgStr(c, a, 0), t = xpArgStr(c, a, 1), i = s.indexOf(t); return i < 0 ? '' : s.slice(0, i); } },
    'substring-after': { min: 2, max: 2, fn: function (c, a) { var s = xpArgStr(c, a, 0), t = xpArgStr(c, a, 1), i = s.indexOf(t); return i < 0 ? '' : s.slice(i + t.length); } },
    substring: { min: 2, max: 3, fn: function (c, a) {
      var s = xpArgStr(c, a, 0), st = Math.round(xpNum(a[1](c)));
      var len = a.length > 2 ? Math.round(xpNum(a[2](c))) : Infinity, out = '';
      var chars = Array.from(s);
      for (var i = 0; i < chars.length; i++) { var pos = i + 1; if (pos >= st && pos < st + len) out += chars[i]; }
      return out;
    } },
    'string-length': { max: 1, fn: function (c, a) { return Array.from(a.length ? xpArgStr(c, a, 0) : xpStringValue(c.node)).length; } },
    'normalize-space': { max: 1, fn: function (c, a) { return (a.length ? xpArgStr(c, a, 0) : xpStringValue(c.node)).replace(/[\x20\x09\x0D\x0A]+/g, ' ').replace(/^ | $/g, ''); } },
    translate: { min: 3, max: 3, fn: function (c, a) {
      var s = Array.from(xpArgStr(c, a, 0)), from = Array.from(xpArgStr(c, a, 1)), to = Array.from(xpArgStr(c, a, 2)), out = '';
      for (var i = 0; i < s.length; i++) { var k = from.indexOf(s[i]); out += k < 0 ? s[i] : (k < to.length ? to[k] : ''); }
      return out;
    } },
    boolean: { min: 1, max: 1, fn: function (c, a) { return xpBool(a[0](c)); } },
    not: { min: 1, max: 1, fn: function (c, a) { return !xpBool(a[0](c)); } },
    'true': { max: 0, fn: function () { return true; } },
    'false': { max: 0, fn: function () { return false; } },
    lang: { min: 1, max: 1, fn: function (c, a) {
      var want = xpArgStr(c, a, 0).toLowerCase();
      for (var n = c.node; n; n = xpParent(n)) {
        if (xpType(n) === 1 && n.hasAttribute && n.hasAttribute('lang')) {
          var l = String(n.getAttribute('lang')).toLowerCase();
          return l === want || l.indexOf(want + '-') === 0;
        }
      }
      return false;
    } },
    number: { max: 1, fn: function (c, a) { return xpNum(a.length ? a[0](c) : [c.node]); } },
    sum: { min: 1, max: 1, fn: function (c, a) { var v = a[0](c); if (!xpIsSet(v)) throw xpTypeErr('sum() precisa de conjunto de nós'); var s = 0; for (var i = 0; i < v.length; i++) s += xpNum(xpStringValue(v[i])); return s; } },
    floor: { min: 1, max: 1, fn: function (c, a) { return Math.floor(xpNum(a[0](c))); } },
    ceiling: { min: 1, max: 1, fn: function (c, a) { return Math.ceil(xpNum(a[0](c))); } },
    round: { min: 1, max: 1, fn: function (c, a) { var n = xpNum(a[0](c)); if (n !== n || !isFinite(n)) return n; if (n < 0 && n >= -0.5) return -0; return Math.floor(n + 0.5); } }
  };

  // ---- interfaces
  function XPathResult() { illegal(); }
  var XRP = XPathResult.prototype;
  Object.keys(XPR).forEach(function (k) {
    Object.defineProperty(XPathResult, k, { value: XPR[k], enumerable: true });
    Object.defineProperty(XRP, k, { value: XPR[k], enumerable: true });
  });
  function xpResult(v, type) {
    var r = Object.create(XRP);
    if (type === XPR.ANY_TYPE) type = xpIsSet(v) ? XPR.UNORDERED_NODE_ITERATOR_TYPE : typeof v === 'number' ? XPR.NUMBER_TYPE : typeof v === 'boolean' ? XPR.BOOLEAN_TYPE : XPR.STRING_TYPE;
    var st = { type: type, v: v, i: 0, nodes: null, valid: true };
    if (type >= 4) {
      if (!xpIsSet(v)) throw xpTypeErr("Failed to execute 'evaluate' on 'Document': The result is not a node set, and therefore cannot be converted to the desired type.");
      st.nodes = v;
    } else if (type === 1) st.v = xpNum(v);
    else if (type === 2) st.v = xpStr(v);
    else if (type === 3) st.v = xpBool(v);
    def(r, '_xp', st);
    return r;
  }
  function xpst(r) { var s = r && r._xp; if (!s) throw new TypeError('Illegal invocation'); return s; }
  function xpWrong(what) { return xpTypeErr("Failed to read the '" + what + "' property from 'XPathResult': The result type is not " + ({ numberValue: 'a number', stringValue: 'a string', booleanValue: 'a boolean', singleNodeValue: 'a single node', snapshotLength: 'a snapshot' })[what] + '.'); }
  getter(XRP, 'resultType', function () { return xpst(this).type; });
  getter(XRP, 'numberValue', function () { var s = xpst(this); if (s.type !== 1) throw xpWrong('numberValue'); return s.v; });
  getter(XRP, 'stringValue', function () { var s = xpst(this); if (s.type !== 2) throw xpWrong('stringValue'); return s.v; });
  getter(XRP, 'booleanValue', function () { var s = xpst(this); if (s.type !== 3) throw xpWrong('booleanValue'); return s.v; });
  getter(XRP, 'singleNodeValue', function () { var s = xpst(this); if (s.type !== 8 && s.type !== 9) throw xpWrong('singleNodeValue'); return s.nodes[0] || null; });
  getter(XRP, 'invalidIteratorState', function () { var s = xpst(this); return (s.type === 4 || s.type === 5) && !s.valid; });
  getter(XRP, 'snapshotLength', function () { var s = xpst(this); if (s.type !== 6 && s.type !== 7) throw xpWrong('snapshotLength'); return s.nodes.length; });
  methods(XRP, {
    iterateNext: function () {
      var s = xpst(this);
      if (s.type !== 4 && s.type !== 5) throw xpTypeErr("Failed to execute 'iterateNext' on 'XPathResult': The result type is not an iterator.");
      return s.i < s.nodes.length ? s.nodes[s.i++] : null;
    },
    snapshotItem: function (i) {
      var s = xpst(this);
      if (s.type !== 6 && s.type !== 7) throw xpTypeErr("Failed to execute 'snapshotItem' on 'XPathResult': The result type is not a snapshot.");
      i = Number(i);
      return i >= 0 && i < s.nodes.length ? s.nodes[i | 0] : null;
    }
  });
  def(XRP, Symbol.toStringTag, 'XPathResult');
  G.XPathResult = XPathResult;

  function XPathExpression() { illegal(); }
  var XEP = XPathExpression.prototype;
  function xpExpression(src) {
    var e = Object.create(XEP);
    def(e, '_fn', xpCompile(String(src)));
    return e;
  }
  function xpRun(fn, node, type) {
    if (node == null || typeof node !== 'object' || (node.nodeType === undefined && !xpIsAttr(node))) throw xpTypeErr("Failed to execute 'evaluate': parameter 2 is not of type 'Node'.");
    type = type === undefined ? 0 : Number(type) >>> 0 & 0xffff;
    if (type > 9) throw new G.DOMException("Failed to execute 'evaluate': The result type is not valid.", 'NotSupportedError');
    var ctx = { node: node, pos: 1, size: 1, keys: new Map(), attrs: new Map(), vars: null };
    return xpResult(fn(ctx), type);
  }
  methods(XEP, {
    evaluate: function (node, type) {
      if (!this || !this._fn) throw new TypeError('Illegal invocation');
      return xpRun(this._fn, node, type);
    }
  });
  def(XEP, Symbol.toStringTag, 'XPathExpression');
  G.XPathExpression = XPathExpression;

  var xpEvalMethods = {
    createExpression: function (src) { return xpExpression(src); },
    createNSResolver: function (node) { return node; },
    evaluate: function (src, node, resolver, type) { return xpRun(xpExpression(src)._fn, node, type); }
  };
  function XPathEvaluator() {
    if (!new.target) throw new TypeError("Failed to construct 'XPathEvaluator': Please use the 'new' operator, this DOM object constructor cannot be called as a function.");
  }
  methods(XPathEvaluator.prototype, xpEvalMethods);
  def(XPathEvaluator.prototype, Symbol.toStringTag, 'XPathEvaluator');
  G.XPathEvaluator = XPathEvaluator;
  methods(DP, xpEvalMethods);
