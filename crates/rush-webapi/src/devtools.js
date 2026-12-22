// Ajudante do agente das ferramentas de desenvolvedor (devtools.rs).
// Avaliado antes de qualquer script da página: guarda os intrínsecos que
// usa (a página pode trocar `Object.keys` depois) e nunca fica num nome
// global — o embutidor segura o objeto devolvido por uma raiz do Rust.
// `reg(v)` registra um objeto e devolve o número dele; `nid(v)` é o número
// do nó do DOM (ou -1).
(function (reg, nid) {
  'use strict';
  var O = Object;
  var keys = O.keys;
  var names = O.getOwnPropertyNames;
  var desc = O.getOwnPropertyDescriptor;
  var proto = O.getPrototypeOf;
  var isArray = Array.isArray;
  var stringify = JSON.stringify;
  var toStr = O.prototype.toString;
  var hasOwn = O.prototype.hasOwnProperty;
  var fnToString = Function.prototype.toString;
  var call = Function.prototype.call;
  var NodeC = typeof Node === 'function' ? Node : null;
  var ErrorC = Error;
  var MapC = typeof Map === 'function' ? Map : null;
  var SetC = typeof Set === 'function' ? Set : null;
  var mapForEach = MapC && MapC.prototype.forEach;
  var setForEach = SetC && SetC.prototype.forEach;
  var mapSize = MapC && desc(MapC.prototype, 'size');
  var setSize = SetC && desc(SetC.prototype, 'size');
  var MAX_STR = 10000;
  var MAX_PREVIEW = 5;

  function safe(f, dflt) {
    try { return f(); } catch (e) { return dflt; }
  }

  function tag(v) {
    return safe(function () { return call.call(toStr, v).slice(8, -1); }, 'Object');
  }

  function ctorName(v) {
    return safe(function () {
      var p = proto(v);
      if (p === null) return 'Object';
      var d = desc(p, 'constructor');
      var c = d && d.value;
      var n = c && typeof c === 'function' ? c.name : '';
      return n || tag(v);
    }, 'Object');
  }

  function isNode(v) {
    return nid(v) >= 0;
  }

  function nodeLabel(v) {
    return safe(function () {
      var t = v.nodeType;
      if (t === 1) {
        var s = String(v.localName || v.nodeName || '').toLowerCase();
        var id = v.getAttribute && v.getAttribute('id');
        if (id) s += '#' + id;
        var c = v.getAttribute && v.getAttribute('class');
        if (c) {
          var parts = String(c).split(/\s+/);
          for (var i = 0; i < parts.length; i++) if (parts[i]) s += '.' + parts[i];
        }
        return s;
      }
      if (t === 3) return '#text "' + clip(String(v.data), 60) + '"';
      if (t === 8) return '<!--' + clip(String(v.data), 60) + '-->';
      if (t === 9) return '#document';
      if (t === 11) return '#document-fragment';
      if (t === 10) return '<!DOCTYPE ' + v.name + '>';
      return String(v.nodeName);
    }, 'Node');
  }

  function clip(s, n) {
    return s.length > n ? s.slice(0, n) + '…' : s;
  }

  function fnLabel(f) {
    var src = safe(function () { return call.call(fnToString, f); }, '');
    var name = safe(function () { return f.name; }, '') || '';
    var m = /^[^(]*\(([^)]*)\)/.exec(src);
    var params = m ? m[1].replace(/\s+/g, ' ').trim() : '';
    if (/^class\b/.test(src)) return 'class ' + name;
    if (/^(async\s+)?(\([^)]*\)|[\w$]+)\s*=>/.test(src)) return clip(src.replace(/\s+/g, ' '), 80);
    return 'ƒ ' + name + '(' + params + ')';
  }

  function errLabel(e) {
    var st = safe(function () { return e.stack; }, '');
    if (typeof st === 'string' && st) return st;
    return safe(function () { return String(e.name) + ': ' + String(e.message); }, 'Error');
  }

  // Descrição curta (uma linha) para dentro de pré-visualizações.
  function short(v) {
    var t = typeof v;
    if (v === null) return { t: 'object', st: 'null', d: 'null' };
    if (t === 'string') return { t: t, d: clip(v, 100) };
    if (t === 'number' || t === 'boolean' || t === 'undefined') return { t: t, d: String(v) };
    if (t === 'bigint') return { t: t, d: String(v) + 'n' };
    if (t === 'symbol') return { t: t, d: safe(function () { return v.toString(); }, 'Symbol()') };
    if (t === 'function') return { t: t, d: 'ƒ' };
    if (isNode(v)) return { t: 'object', st: 'node', d: nodeLabel(v) };
    if (isArray(v)) return { t: 'object', st: 'array', d: 'Array(' + v.length + ')' };
    if (v instanceof ErrorC) return { t: 'object', st: 'error', d: safe(function () { return String(v.name); }, 'Error') };
    return { t: 'object', d: ctorName(v) === 'Object' ? '{…}' : ctorName(v) };
  }

  function previewOf(v, sub) {
    var props = [];
    var overflow = false;
    if (sub === 'map' || sub === 'set') {
      var n = 0;
      safe(function () {
        var each = sub === 'map' ? mapForEach : setForEach;
        call.call(each, v, function (val, k) {
          if (n++ >= MAX_PREVIEW) { overflow = true; return; }
          if (sub === 'map') props.push({ n: short(k).d, k: short(k), v: short(val) });
          else props.push({ n: String(n - 1), v: short(val) });
        });
      });
      return { props: props, overflow: overflow };
    }
    var ks = safe(function () { return keys(v); }, []);
    for (var i = 0; i < ks.length; i++) {
      if (props.length >= MAX_PREVIEW) { overflow = true; break; }
      var d = safe(function () { return desc(v, ks[i]); }, null);
      if (!d) continue;
      if ('value' in d) props.push({ n: ks[i], v: short(d.value) });
      else props.push({ n: ks[i], v: { t: 'accessor', d: '(...)' } });
    }
    return { props: props, overflow: overflow };
  }

  // Descrição completa de um valor (com número de objeto para expandir).
  function describe(v) {
    var t = typeof v;
    if (v === null) return { t: 'object', st: 'null', d: 'null' };
    if (t === 'string') return { t: t, d: v.length > MAX_STR ? v.slice(0, MAX_STR) + '…' : v };
    if (t === 'number') return { t: t, d: (v === 0 && 1 / v < 0) ? '-0' : String(v) };
    if (t === 'boolean' || t === 'undefined') return { t: t, d: String(v) };
    if (t === 'bigint') return { t: t, d: String(v) + 'n' };
    if (t === 'symbol') return { t: t, d: safe(function () { return v.toString(); }, 'Symbol()') };
    var r = { t: t, id: reg(v) };
    if (t === 'function') {
      r.d = fnLabel(v);
      r.cn = 'Function';
      return r;
    }
    var n = nid(v);
    if (n >= 0) {
      r.st = 'node';
      r.d = nodeLabel(v);
      r.node = n;
      return r;
    }
    var cn = ctorName(v);
    r.cn = cn;
    if (isArray(v)) {
      r.st = 'array';
      r.d = (cn === 'Array' ? 'Array' : cn) + '(' + v.length + ')';
      var items = [];
      var over = false;
      for (var i = 0; i < v.length; i++) {
        if (i >= 100) { over = true; break; }
        items.push({ n: String(i), v: short(safe(function () { return v[i]; }, undefined)) });
      }
      r.p = { props: items, overflow: over };
      return r;
    }
    if (v instanceof ErrorC) {
      r.st = 'error';
      r.d = errLabel(v);
      return r;
    }
    var tg = tag(v);
    if (tg === 'Date') { r.st = 'date'; r.d = safe(function () { return String(v); }, 'Date'); return r; }
    if (tg === 'RegExp') { r.st = 'regexp'; r.d = safe(function () { return String(v); }, '/(?:)/'); return r; }
    if (tg === 'Promise') { r.st = 'promise'; r.d = 'Promise'; return r; }
    if (MapC && safe(function () { return v instanceof MapC; }, false)) {
      r.st = 'map';
      r.d = cn + '(' + safe(function () { return call.call(mapSize.get, v); }, 0) + ')';
      r.p = previewOf(v, 'map');
      return r;
    }
    if (SetC && safe(function () { return v instanceof SetC; }, false)) {
      r.st = 'set';
      r.d = cn + '(' + safe(function () { return call.call(setSize.get, v); }, 0) + ')';
      r.p = previewOf(v, 'set');
      return r;
    }
    r.d = cn;
    r.p = previewOf(v);
    return r;
  }

  // Propriedades próprias (todas, inclusive não enumeráveis), entradas de
  // Map/Set e o protótipo.
  function props(v) {
    var out = [];
    if (v === null || (typeof v !== 'object' && typeof v !== 'function')) return out;
    var sub = MapC && safe(function () { return v instanceof MapC; }, false) ? 'map'
      : SetC && safe(function () { return v instanceof SetC; }, false) ? 'set' : '';
    if (sub === 'map' || sub === 'set') {
      var i = 0;
      safe(function () {
        call.call(sub === 'map' ? mapForEach : setForEach, v, function (val, k) {
          if (i >= 1000) return;
          var e = { n: '[[Entries]][' + i + ']', v: describe(val), own: true, en: true };
          if (sub === 'map') e.k = describe(k);
          out.push(e);
          i++;
        });
      });
    }
    var ns = safe(function () { return names(v); }, []);
    var isArr = isArray(v);
    for (var j = 0; j < ns.length && j < 5000; j++) {
      var k = ns[j];
      var d = safe(function () { return desc(v, k); }, null);
      if (!d) continue;
      var e2 = { n: k, own: true, en: !!d.enumerable };
      if ('value' in d) e2.v = describe(d.value);
      else e2.v = { t: 'accessor', d: '(...)', get: !!d.get, set: !!d.set };
      if (isArr && k === 'length') e2.en = false;
      out.push(e2);
    }
    // Acessores dos protótipos de nós (`id`, `className`, `textContent`...)
    // aparecem com valor, como nos navegadores, quando ler não tem efeito.
    if (isNode(v)) {
      var list = ['nodeName', 'nodeType', 'id', 'className', 'tagName', 'textContent', 'innerHTML',
        'childElementCount', 'parentElement', 'children', 'childNodes', 'attributes', 'style',
        'offsetWidth', 'offsetHeight', 'isConnected'];
      for (var m = 0; m < list.length; m++) {
        (function (name) {
          var val = safe(function () { return v[name]; }, undefined);
          if (val === undefined) return;
          out.push({ n: name, v: describe(val), own: false, en: true });
        })(list[m]);
      }
    }
    var p = safe(function () { return proto(v); }, null);
    if (p !== null && p !== undefined) out.push({ n: '[[Prototype]]', v: describe(p), own: true, en: false });
    return out;
  }

  // Nomes para o autocompletar: próprios e da cadeia de protótipos.
  function completions(v) {
    var seen = {};
    var out = [];
    var o = v;
    if (o === null || o === undefined) return out;
    if (typeof o !== 'object' && typeof o !== 'function') o = O(o);
    for (var depth = 0; o && depth < 20; depth++) {
      var ns = safe(function () { return names(o); }, []);
      for (var i = 0; i < ns.length; i++) {
        var k = ns[i];
        if (call.call(hasOwn, seen, k)) continue;
        seen[k] = 1;
        if (/^[A-Za-z_$][\w$]*$/.test(k)) out.push(k);
      }
      o = safe(function () { return proto(o); }, null);
    }
    out.sort();
    return out;
  }

  function table(v) {
    // `console.table`: linhas (chaves) e colunas (propriedades das linhas).
    var rows = [];
    var cols = [];
    var seen = {};
    var ks = safe(function () { return keys(v); }, []);
    for (var i = 0; i < ks.length && i < 200; i++) {
      var row = safe(function () { return v[ks[i]]; }, undefined);
      var cells = {};
      if (row !== null && typeof row === 'object') {
        var rk = safe(function () { return keys(row); }, []);
        for (var j = 0; j < rk.length && j < 30; j++) {
          if (!call.call(hasOwn, seen, rk[j])) { seen[rk[j]] = 1; cols.push(rk[j]); }
          cells[rk[j]] = short(safe(function () { return row[rk[j]]; }, undefined));
        }
      } else {
        if (!call.call(hasOwn, seen, 'Valor')) { seen.Valor = 1; cols.push('Valor'); }
        cells.Valor = short(row);
      }
      rows.push({ k: ks[i], c: cells });
    }
    return { cols: cols, rows: rows };
  }

  var docAll = typeof Document === 'function' && Document.prototype.querySelectorAll;
  var docEval = typeof Document === 'function' && Document.prototype.evaluate;
  var StorageC = typeof Storage === 'function' ? Storage : null;
  var sGet = StorageC && StorageC.prototype.getItem;
  var sSet = StorageC && StorageC.prototype.setItem;
  var sDel = StorageC && StorageC.prototype.removeItem;
  var sClear = StorageC && StorageC.prototype.clear;
  var sKey = StorageC && StorageC.prototype.key;
  var sLen = StorageC && desc(StorageC.prototype, 'length');

  // Números dos nós achados por seletor CSS ou XPath (vazio se o texto não
  // é um dos dois).
  function find(q) {
    var out = [];
    function push(n) { var i = nid(n); if (i >= 0) out.push(i); }
    if (docAll) {
      safe(function () {
        var l = call.call(docAll, document, q);
        for (var i = 0; i < l.length && i < 2000; i++) push(l[i]);
      });
    }
    if (docEval && /^[(.]*\//.test(q)) {
      safe(function () {
        var r = call.call(docEval, document, q, document, null, 7, null);
        for (var i = 0; i < r.snapshotLength && i < 2000; i++) push(r.snapshotItem(i));
      });
    }
    return out;
  }

  // `area`: 'local' ou 'session'; `op`: 'list', 'set', 'remove', 'clear'.
  function storage(area, op, k, v) {
    var s = area === 'session' ? window.sessionStorage : window.localStorage;
    if (op === 'set') call.call(sSet, s, k, v);
    else if (op === 'remove') call.call(sDel, s, k);
    else if (op === 'clear') call.call(sClear, s);
    var out = [];
    var n = call.call(sLen.get, s);
    for (var i = 0; i < n; i++) {
      var key = call.call(sKey, s, i);
      out.push([key, call.call(sGet, s, key)]);
    }
    return stringify(out);
  }

  return {
    find: function (q) { return stringify(find(q)); },
    storage: storage,
    // `args` é um array de valores: devolve o JSON da lista de descrições.
    args: function (list, kind) {
      var out = [];
      for (var i = 0; i < list.length; i++) out.push(describe(list[i]));
      if (kind === 'table' && list.length && list[0] !== null && typeof list[0] === 'object') {
        out[0].table = table(list[0]);
      }
      return stringify(out);
    },
    describe: function (v) { return stringify(describe(v)); },
    props: function (v) { return stringify(props(v)); },
    complete: function (v) { return stringify(completions(v)); },
    // Funções da linha de comando do console (`$`, `$$`, `clear`).
    $: function (sel, root) { return (root || document).querySelector(sel); },
    $$: function (sel, root) {
      var l = (root || document).querySelectorAll(sel);
      var a = [];
      for (var i = 0; i < l.length; i++) a.push(l[i]);
      return a;
    },
    keys: function (o) { return keys(o); },
    values: function (o) { var k = keys(o); var a = []; for (var i = 0; i < k.length; i++) a.push(o[k[i]]); return a; }
  };
})
