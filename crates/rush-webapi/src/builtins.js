// Embutidos da linguagem que o rush-js ainda não tem (Date, Map, Set,
// WeakMap, WeakSet, WeakRef, FinalizationRegistry, Reflect, AggregateError).
// Cada um só é instalado se faltar: quando o motor ganhar a versão nativa,
// ela vale e este arquivo não faz nada.
//
// G: o objeto global; N: nativas (só `now` e `timeOrigin`).
(function (G, N) {
  'use strict';

  function hide(o, k, v) {
    Object.defineProperty(o, k, { value: v, writable: true, configurable: true, enumerable: false });
  }
  function methods(o, m) {
    for (var k in m) hide(o, k, m[k]);
  }
  var hasSym = typeof Symbol === 'function';
  var ITER = hasSym ? Symbol.iterator : '@@iterator';
  var TAG = hasSym && Symbol.toStringTag;
  function tag(proto, name) {
    if (TAG) Object.defineProperty(proto, TAG, { value: name, configurable: true });
  }
  function iterator(next) {
    var it = { next: next };
    it[ITER] = function () { return this; };
    return it;
  }

  // ------------------------------------------------------------ Reflect
  if (typeof G.Reflect !== 'object') {
    var R = {
      apply: function (f, t, a) { return Function.prototype.apply.call(f, t, a); },
      construct: function (C, args, nt) {
        var o = new (Function.prototype.bind.apply(C, [null].concat(Array.prototype.slice.call(args))))();
        if (nt !== undefined && nt !== C) Object.setPrototypeOf(o, nt.prototype);
        return o;
      },
      defineProperty: function (o, k, d) {
        try { Object.defineProperty(o, k, d); return true; } catch (e) { return false; }
      },
      deleteProperty: function (o, k) { return delete o[k]; },
      get: function (o, k, recv) {
        if (recv === undefined || recv === o) return o[k];
        for (var p = o; p !== null; p = Object.getPrototypeOf(p)) {
          var d = Object.getOwnPropertyDescriptor(p, k);
          if (d) return d.get ? d.get.call(recv) : d.value;
        }
        return undefined;
      },
      getOwnPropertyDescriptor: function (o, k) { return Object.getOwnPropertyDescriptor(o, k); },
      getPrototypeOf: function (o) { return Object.getPrototypeOf(o); },
      has: function (o, k) { return k in o; },
      isExtensible: function (o) { return Object.isExtensible(o); },
      ownKeys: function (o) {
        var k = Object.getOwnPropertyNames(o);
        return Object.getOwnPropertySymbols ? k.concat(Object.getOwnPropertySymbols(o)) : k;
      },
      preventExtensions: function (o) { Object.preventExtensions(o); return true; },
      set: function (o, k, v, recv) {
        if (recv === undefined || recv === o) {
          try { o[k] = v; return true; } catch (e) { return false; }
        }
        for (var p = o; p !== null; p = Object.getPrototypeOf(p)) {
          var d = Object.getOwnPropertyDescriptor(p, k);
          if (d && d.set) { d.set.call(recv, v); return true; }
          if (d) break;
        }
        try { recv[k] = v; return true; } catch (e) { return false; }
      },
      setPrototypeOf: function (o, p) {
        try { Object.setPrototypeOf(o, p); return true; } catch (e) { return false; }
      }
    };
    G.Reflect = {};
    methods(G.Reflect, R);
    tag(G.Reflect, 'Reflect');
  }

  // ------------------------------------------------------------ Map / Set
  // Ordem de inserção num par de vetores; o índice por chave fica num
  // dicionário por tipo (strings, números...) e, para objetos, num id
  // escondido carimbado no próprio objeto (objetos congelados caem numa
  // busca linear).
  var idKey = hasSym ? Symbol('rush.id') : '__rush_id';
  var nextId = 1;
  var HOLE = {};
  function objId(o, make) {
    var id = Object.prototype.hasOwnProperty.call(o, idKey) ? o[idKey] : 0;
    if (id || !make) return id;
    if (!Object.isExtensible(o)) return 0;
    id = nextId++;
    Object.defineProperty(o, idKey, { value: id, configurable: false, enumerable: false, writable: false });
    return id;
  }
  function slotKey(k, make) {
    switch (typeof k) {
      case 'string': return 's' + k;
      case 'number': return k !== k ? 'NaN' : 'n' + (k === 0 ? 0 : k);
      case 'boolean': return k ? 'T' : 'F';
      case 'undefined': return 'U';
      case 'bigint': return 'b' + String(k);
      case 'symbol': return null;
      default:
        if (k === null) return 'N';
        var id = objId(k, make);
        return id ? 'o' + id : (make ? null : undefined);
    }
  }
  function Store() {
    this.keys = [];
    this.vals = [];
    this.idx = Object.create(null);
    this.slow = [];
    this.size = 0;
  }
  Store.prototype.find = function (k, make) {
    var s = slotKey(k, make);
    if (s === undefined) return -1;
    if (s !== null) { var i = this.idx[s]; return i === undefined ? -1 : i; }
    for (var j = 0; j < this.slow.length; j++) if (this.keys[this.slow[j]] === k) return this.slow[j];
    return -1;
  };
  Store.prototype.add = function (k, v) {
    var i = this.find(k, true);
    if (i >= 0) { this.vals[i] = v; return; }
    if (k === 0) k = 0;
    i = this.keys.length;
    this.keys.push(k);
    this.vals.push(v);
    var s = slotKey(k, true);
    if (s === null) this.slow.push(i); else this.idx[s] = i;
    this.size++;
  };
  Store.prototype.remove = function (k) {
    var i = this.find(k, false);
    if (i < 0) return false;
    var s = slotKey(k, false);
    if (s === null || s === undefined) this.slow.splice(this.slow.indexOf(i), 1); else delete this.idx[s];
    this.keys[i] = HOLE;
    this.vals[i] = undefined;
    this.size--;
    // Compacta quando metade virou buraco (iteradores em curso continuam
    // no vetor antigo).
    if (this.keys.length > 32 && this.size * 2 < this.keys.length) this.compact();
    return true;
  };
  Store.prototype.compact = function () {
    var ks = [], vs = [], idx = Object.create(null), slow = [];
    for (var i = 0; i < this.keys.length; i++) {
      var k = this.keys[i];
      if (k === HOLE) continue;
      var s = slotKey(k, false);
      if (s === null || s === undefined) slow.push(ks.length); else idx[s] = ks.length;
      ks.push(k);
      vs.push(this.vals[i]);
    }
    this.keys = ks; this.vals = vs; this.idx = idx; this.slow = slow;
  };
  Store.prototype.clear = function () {
    for (var i = 0; i < this.keys.length; i++) this.keys[i] = HOLE;
    this.keys = []; this.vals = []; this.idx = Object.create(null); this.slow = []; this.size = 0;
  };
  function storeIter(st, kind) {
    var i = 0, ks = st.keys, vs = st.vals, done = false;
    return iterator(function () {
      if (!done) {
        if (ks !== st.keys && i >= ks.length) { ks = st.keys; vs = st.vals; i = ks.length; }
        while (i < ks.length) {
          var k = ks[i], v = vs[i];
          i++;
          if (k === HOLE) continue;
          return { value: kind === 0 ? k : kind === 1 ? v : [k, v], done: false };
        }
        done = true;
      }
      return { value: undefined, done: true };
    });
  }
  function fill(self, it, adder) {
    if (it === null || it === undefined) return;
    var add = self[adder];
    if (Array.isArray(it)) {
      for (var i = 0; i < it.length; i++) add.call(self, it[i]);
      return;
    }
    var iter = it[ITER]();
    for (var r = iter.next(); !r.done; r = iter.next()) add.call(self, r.value);
  }
  function store(self, name) {
    var st = self && self.__st;
    if (!(st instanceof Store)) throw new TypeError('Method ' + name + ' called on incompatible receiver');
    return st;
  }

  if (typeof G.Map !== 'function') {
    var Map = function Map(it) {
      if (!(this instanceof Map)) throw new TypeError("Constructor Map requires 'new'");
      hide(this, '__st', new Store());
      fill(this, it, '__pair');
    };
    methods(Map.prototype, {
      __pair: function (e) {
        if (e === null || typeof e !== 'object') throw new TypeError('Iterator value ' + e + ' is not an entry object');
        this.set(e[0], e[1]);
      },
      get: function (k) { var st = store(this, 'Map.prototype.get'); var i = st.find(k, false); return i < 0 ? undefined : st.vals[i]; },
      set: function (k, v) { store(this, 'Map.prototype.set').add(k, v); return this; },
      has: function (k) { return store(this, 'Map.prototype.has').find(k, false) >= 0; },
      delete: function (k) { return store(this, 'Map.prototype.delete').remove(k); },
      clear: function () { store(this, 'Map.prototype.clear').clear(); },
      forEach: function (f, t) {
        var st = store(this, 'Map.prototype.forEach');
        for (var it = storeIter(st, 2), r = it.next(); !r.done; r = it.next()) f.call(t, r.value[1], r.value[0], this);
      },
      keys: function () { return storeIter(store(this, 'Map.prototype.keys'), 0); },
      values: function () { return storeIter(store(this, 'Map.prototype.values'), 1); },
      entries: function () { return storeIter(store(this, 'Map.prototype.entries'), 2); }
    });
    hide(Map.prototype, ITER, Map.prototype.entries);
    Object.defineProperty(Map.prototype, 'size', { get: function () { return store(this, 'get Map.prototype.size').size; }, configurable: true });
    tag(Map.prototype, 'Map');
    hide(Map, 'groupBy', function (items, f) {
      var m = new Map(), i = 0;
      fill({ __add: function (v) { var k = f(v, i++); var a = m.get(k); if (a) a.push(v); else m.set(k, [v]); } }, items, '__add');
      return m;
    });
    G.Map = Map;
  }

  if (typeof G.Set !== 'function') {
    var Set = function Set(it) {
      if (!(this instanceof Set)) throw new TypeError("Constructor Set requires 'new'");
      hide(this, '__st', new Store());
      fill(this, it, 'add');
    };
    methods(Set.prototype, {
      add: function (k) { store(this, 'Set.prototype.add').add(k, k); return this; },
      has: function (k) { return store(this, 'Set.prototype.has').find(k, false) >= 0; },
      delete: function (k) { return store(this, 'Set.prototype.delete').remove(k); },
      clear: function () { store(this, 'Set.prototype.clear').clear(); },
      forEach: function (f, t) {
        var st = store(this, 'Set.prototype.forEach');
        for (var it = storeIter(st, 0), r = it.next(); !r.done; r = it.next()) f.call(t, r.value, r.value, this);
      },
      values: function () { return storeIter(store(this, 'Set.prototype.values'), 0); },
      entries: function () {
        var it = storeIter(store(this, 'Set.prototype.entries'), 0);
        return iterator(function () { var r = it.next(); return r.done ? r : { value: [r.value, r.value], done: false }; });
      }
    });
    hide(Set.prototype, 'keys', Set.prototype.values);
    hide(Set.prototype, ITER, Set.prototype.values);
    Object.defineProperty(Set.prototype, 'size', { get: function () { return store(this, 'get Set.prototype.size').size; }, configurable: true });
    tag(Set.prototype, 'Set');
    G.Set = Set;
  }

  // ------------------------------------------------- WeakMap / WeakSet
  // O valor mora numa propriedade escondida da própria chave (morre com
  // ela); objetos não extensíveis caem numa lista (essa, forte).
  var weakSeq = 0;
  function weakKey(k, name) {
    if (k === null || (typeof k !== 'object' && typeof k !== 'function')) throw new TypeError('Invalid value used ' + name);
  }
  function isObj(k) { return k !== null && (typeof k === 'object' || typeof k === 'function'); }
  if (typeof G.WeakMap !== 'function') {
    var WeakMap = function WeakMap(it) {
      if (!(this instanceof WeakMap)) throw new TypeError("Constructor WeakMap requires 'new'");
      hide(this, '__wk', hasSym ? Symbol('rush.weak') : '__rush_weak' + (weakSeq++));
      hide(this, '__fk', []);
      hide(this, '__fv', []);
      if (it) fill(this, it, '__pair');
    };
    methods(WeakMap.prototype, {
      __pair: function (e) { this.set(e[0], e[1]); },
      get: function (k) {
        if (!isObj(k)) return undefined;
        if (Object.prototype.hasOwnProperty.call(k, this.__wk)) return k[this.__wk];
        var i = this.__fk.indexOf(k);
        return i < 0 ? undefined : this.__fv[i];
      },
      set: function (k, v) {
        weakKey(k, 'as weak map key');
        if (Object.prototype.hasOwnProperty.call(k, this.__wk)) k[this.__wk] = v;
        else if (Object.isExtensible(k)) Object.defineProperty(k, this.__wk, { value: v, writable: true, configurable: true, enumerable: false });
        else {
          var i = this.__fk.indexOf(k);
          if (i < 0) { this.__fk.push(k); this.__fv.push(v); } else this.__fv[i] = v;
        }
        return this;
      },
      has: function (k) {
        return isObj(k) && (Object.prototype.hasOwnProperty.call(k, this.__wk) || this.__fk.indexOf(k) >= 0);
      },
      delete: function (k) {
        if (!isObj(k)) return false;
        if (Object.prototype.hasOwnProperty.call(k, this.__wk)) return delete k[this.__wk];
        var i = this.__fk.indexOf(k);
        if (i < 0) return false;
        this.__fk.splice(i, 1);
        this.__fv.splice(i, 1);
        return true;
      }
    });
    tag(WeakMap.prototype, 'WeakMap');
    G.WeakMap = WeakMap;
  }
  if (typeof G.WeakSet !== 'function') {
    var WeakSet = function WeakSet(it) {
      if (!(this instanceof WeakSet)) throw new TypeError("Constructor WeakSet requires 'new'");
      hide(this, '__m', new G.WeakMap());
      if (it) fill(this, it, 'add');
    };
    methods(WeakSet.prototype, {
      add: function (k) { weakKey(k, 'in weak set'); this.__m.set(k, true); return this; },
      has: function (k) { return this.__m.has(k); },
      delete: function (k) { return this.__m.delete(k); }
    });
    tag(WeakSet.prototype, 'WeakSet');
    G.WeakSet = WeakSet;
  }
  if (typeof G.WeakRef !== 'function') {
    // Referência forte: sem acesso ao coletor, o alvo nunca some (o que a
    // especificação permite).
    var WeakRef = function WeakRef(t) {
      weakKey(t, 'as WeakRef target');
      hide(this, '__t', t);
    };
    methods(WeakRef.prototype, { deref: function () { return this.__t; } });
    tag(WeakRef.prototype, 'WeakRef');
    G.WeakRef = WeakRef;
  }
  if (typeof G.FinalizationRegistry !== 'function') {
    var FinalizationRegistry = function FinalizationRegistry(cb) {
      if (typeof cb !== 'function') throw new TypeError('FinalizationRegistry: cleanup must be callable');
    };
    methods(FinalizationRegistry.prototype, {
      register: function () {},
      unregister: function () { return false; }
    });
    tag(FinalizationRegistry.prototype, 'FinalizationRegistry');
    G.FinalizationRegistry = FinalizationRegistry;
  }
  // Proxy parcial: sem suporte do motor, o "proxy" é um objeto com o mesmo
  // protótipo e um acessor por chave que o alvo tinha na criação, ligado às
  // armadilhas `get`/`set` (o caso do react-query e afins). Chaves novas,
  // `has`, `deleteProperty` e `ownKeys` não passam pelo manipulador.
  if (typeof G.Proxy !== 'function') {
    var Proxy = function Proxy(target, handler) {
      if (!(this instanceof Proxy)) throw new TypeError("Constructor Proxy requires 'new'");
      if (!isObj(target) || !isObj(handler)) throw new TypeError('Cannot create proxy with a non-object as target or handler');
      var p;
      if (typeof target === 'function') {
        p = function () {
          var args = Array.prototype.slice.call(arguments);
          if (this instanceof p && handler.construct) return handler.construct(target, args, p);
          if (this instanceof p) return Reflect.construct(target, args);
          return handler.apply ? handler.apply(target, this, args) : target.apply(this, args);
        };
        Object.setPrototypeOf(p, Object.getPrototypeOf(target));
      } else {
        p = Array.isArray(target) ? [] : Object.create(Object.getPrototypeOf(target));
      }
      var seen = Object.create(null);
      var keys = Object.getOwnPropertyNames(target);
      for (var k in target) keys.push(k);
      keys.forEach(function (key) {
        if (seen[key] || key === 'prototype' && typeof target === 'function') return;
        seen[key] = true;
        var d = Object.getOwnPropertyDescriptor(target, key);
        if (d && !d.configurable && Object.getOwnPropertyDescriptor(p, key)) return;
        try {
          Object.defineProperty(p, key, {
            get: function () { return handler.get ? handler.get(target, key, p) : target[key]; },
            set: function (v) { if (handler.set) handler.set(target, key, v, p); else target[key] = v; },
            enumerable: d ? d.enumerable : true,
            configurable: true
          });
        } catch (e) { /* propriedade fixa (length de array...) */ }
      });
      return p;
    };
    hide(Proxy, '__rushPartial', true);
    hide(Proxy, 'revocable', function (t, h) { return { proxy: new Proxy(t, h), revoke: function () {} }; });
    G.Proxy = Proxy;
  }
  if (typeof G.AggregateError !== 'function') {
    var AggregateError = function AggregateError(errors, msg) {
      var e = new Error(msg);
      Object.setPrototypeOf(e, AggregateError.prototype);
      hide(e, 'errors', Array.from(errors || []));
      return e;
    };
    AggregateError.prototype = Object.create(Error.prototype);
    hide(AggregateError.prototype, 'constructor', AggregateError);
    hide(AggregateError.prototype, 'name', 'AggregateError');
    hide(AggregateError.prototype, 'message', '');
    G.AggregateError = AggregateError;
  }
  if (typeof G.Promise === 'function') {
    var P = G.Promise;
    if (typeof P.any !== 'function') {
      hide(P, 'any', function (it) {
        var list = Array.from(it);
        return new P(function (res, rej) {
          var left = list.length, errs = [];
          if (!left) rej(new G.AggregateError([], 'All promises were rejected'));
          list.forEach(function (p, i) {
            P.resolve(p).then(res, function (e) {
              errs[i] = e;
              if (--left === 0) rej(new G.AggregateError(errs, 'All promises were rejected'));
            });
          });
        });
      });
    }
    if (typeof P.withResolvers !== 'function') {
      hide(P, 'withResolvers', function () {
        var r = {};
        r.promise = new P(function (a, b) { r.resolve = a; r.reject = b; });
        return r;
      });
    }
  }
  if (typeof Object.groupBy !== 'function') {
    hide(Object, 'groupBy', function (items, f) {
      var o = Object.create(null), i = 0;
      fill({ __add: function (v) { var k = f(v, i++); (o[k] || (o[k] = [])).push(v); } }, items, '__add');
      return o;
    });
  }

  // ------------------------------------------------------------ Date
  // Algoritmos da especificação (ECMA-262 §21.4.1). Fuso: UTC (o motor
  // ainda não lê o fuso do sistema).
  if (typeof G.Date !== 'function') {
    var msPerDay = 86400000;
    var TZ = 0; // minutos a leste de UTC
    var floor = Math.floor;
    var dayFromYear = function (y) { return 365 * (y - 1970) + floor((y - 1969) / 4) - floor((y - 1901) / 100) + floor((y - 1601) / 400); };
    var inLeap = function (y) { return (y % 4 === 0 && y % 100 !== 0) || y % 400 === 0; };
    var CUM = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    var ymd = function (t) {
      var day = floor(t / msPerDay);
      var y = floor(day / 365.2425) + 1970;
      while (dayFromYear(y) > day) y--;
      while (dayFromYear(y + 1) <= day) y++;
      var d = day - dayFromYear(y);
      var leap = inLeap(y) ? 1 : 0;
      var m = 11;
      while (m > 0 && d < CUM[m] + (m >= 2 ? leap : 0)) m--;
      return [y, m, d - CUM[m] - (m >= 2 ? leap : 0) + 1];
    };
    var makeDay = function (y, m, d) {
      if (!isFinite(y) || !isFinite(m) || !isFinite(d)) return NaN;
      y = Math.trunc(y); m = Math.trunc(m); d = Math.trunc(d);
      var ym = y + floor(m / 12);
      var mn = ((m % 12) + 12) % 12;
      return dayFromYear(ym) + CUM[mn] + (mn >= 2 && inLeap(ym) ? 1 : 0) + d - 1;
    };
    var makeTime = function (h, mi, s, ms) {
      if (!isFinite(h) || !isFinite(mi) || !isFinite(s) || !isFinite(ms)) return NaN;
      return Math.trunc(h) * 3600000 + Math.trunc(mi) * 60000 + Math.trunc(s) * 1000 + Math.trunc(ms);
    };
    var timeClip = function (t) {
      if (!isFinite(t) || Math.abs(t) > 8.64e15) return NaN;
      return Math.trunc(t) + 0;
    };
    var toLocal = function (t) { return t + TZ * 60000; };
    var toUtc = function (t) { return t - TZ * 60000; };
    var fields = function (t) {
      var a = ymd(t);
      var w = ((t % msPerDay) + msPerDay) % msPerDay;
      return {
        y: a[0], m: a[1], d: a[2],
        wd: ((floor(t / msPerDay) + 4) % 7 + 7) % 7,
        h: floor(w / 3600000), mi: floor(w / 60000) % 60, s: floor(w / 1000) % 60, ms: w % 1000
      };
    };
    var MON = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
    var WD = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'];
    var pad = function (n, w) { var s = String(Math.abs(n)); while (s.length < w) s = '0' + s; return s; };
    var yearStr = function (y) { return y >= 0 && y <= 9999 ? pad(y, 4) : (y < 0 ? '-' : '+') + pad(y, 6); };
    var tzStr = function (sep) {
      var a = Math.abs(TZ);
      return (TZ < 0 ? '-' : '+') + pad(floor(a / 60), 2) + sep + pad(a % 60, 2);
    };

    var nowMs = function () {
      return floor(typeof N.now === 'function' ? N.timeOrigin + N.now() : 0);
    };

    // Formatos ISO (com e sem hora) e os textuais usuais ("Tue, 05 Dec 2026
    // 10:00:00 GMT", "Dec 5, 2026 10:00", "2026/12/05").
    var parseDate = function (str) {
      var s = String(str).trim();
      var i = 0;
      var num = function (min, max) {
        var st = i;
        while (i < s.length && i - st < max && s.charCodeAt(i) >= 48 && s.charCodeAt(i) <= 57) i++;
        if (i - st < min) return NaN;
        return Number(s.slice(st, i));
      };
      // ISO
      var sign = 1, y;
      if (s[0] === '+' || s[0] === '-') { sign = s[0] === '-' ? -1 : 1; i = 1; y = num(6, 6); }
      else y = num(4, 4);
      if (y === y && (i === s.length || s[i] === '-' || s[i] === 'T')) {
        y *= sign;
        var mo = 1, d = 1, h = 0, mi = 0, sec = 0, ms = 0, off = null, ok = true;
        if (s[i] === '-') { i++; mo = num(2, 2); if (s[i] === '-') { i++; d = num(2, 2); } }
        if (s[i] === 'T' || s[i] === 't' || s[i] === ' ') {
          i++;
          h = num(2, 2);
          if (s[i] !== ':') ok = false;
          i++; mi = num(2, 2);
          if (s[i] === ':') {
            i++; sec = num(2, 2);
            if (s[i] === '.' || s[i] === ',') {
              i++;
              var st = i;
              var f = num(1, 9);
              ms = floor(f / Math.pow(10, i - st - 3));
            }
          }
          off = TZ;
          if (s[i] === 'Z' || s[i] === 'z') { off = 0; i++; }
          else if (s[i] === '+' || s[i] === '-') {
            var sg = s[i] === '-' ? -1 : 1; i++;
            var oh = num(2, 2);
            if (s[i] === ':') i++;
            var om = num(2, 2);
            off = sg * (oh * 60 + om);
          }
        } else off = 0;
        if (ok && i === s.length && mo >= 1 && mo <= 12 && d >= 1 && d <= 31 && h <= 24 && mi < 60 && sec < 60 && !(h === 24 && (mi || sec || ms))) {
          var t = makeDay(y, mo - 1, d) * msPerDay + makeTime(h, mi, sec, ms) - off * 60000;
          return timeClip(t);
        }
      }
      // Textual: palavras e números em qualquer ordem razoável.
      var toks = s.replace(/,/g, ' ').split(/\s+/);
      var yy = NaN, mm = NaN, dd = NaN, hh = 0, mn = 0, ss = 0, mss = 0, tz = null, pm = null;
      var nums = [];
      for (var k = 0; k < toks.length; k++) {
        var w = toks[k];
        if (!w) continue;
        var lw = w.toLowerCase();
        if (/^\d{1,2}:\d{2}(:\d{2}(\.\d+)?)?$/.test(w)) {
          var p = w.split(':');
          hh = +p[0]; mn = +p[1]; ss = p[2] ? floor(+p[2]) : 0;
          mss = p[2] && p[2].indexOf('.') >= 0 ? Math.round((+p[2] % 1) * 1000) : 0;
          continue;
        }
        if (lw === 'am' || lw === 'pm') { pm = lw === 'pm'; continue; }
        if (lw === 'gmt' || lw === 'utc' || lw === 'z' || lw === 'ut') { tz = tz === null ? 0 : tz; continue; }
        var mz = /^(?:gmt|utc)?([+-])(\d{2}):?(\d{2})$/i.exec(w);
        if (mz) { tz = (mz[1] === '-' ? -1 : 1) * (+mz[2] * 60 + +mz[3]); continue; }
        if (/^\(.*\)?$/.test(w) || w[w.length - 1] === ')') continue;
        var mi2 = MON.map(function (x) { return x.toLowerCase(); }).indexOf(lw.slice(0, 3));
        if (mi2 >= 0 && /^[a-z]+\.?$/.test(lw)) { mm = mi2; continue; }
        if (WD.some(function (x) { return lw.slice(0, 3) === x.toLowerCase(); })) continue;
        var sl = /^(\d{1,4})[\/-](\d{1,2})[\/-](\d{1,4})$/.exec(w);
        if (sl) {
          if (sl[1].length === 4) { yy = +sl[1]; mm = +sl[2] - 1; dd = +sl[3]; }
          else { mm = +sl[1] - 1; dd = +sl[2]; yy = +sl[3]; }
          continue;
        }
        if (/^\d+$/.test(w)) { nums.push(+w); continue; }
        return NaN;
      }
      for (var q = 0; q < nums.length; q++) {
        var v = nums[q];
        if (dd !== dd && v <= 31 && (mm === mm || nums.length > 1)) dd = v;
        else if (yy !== yy) yy = v < 50 ? 2000 + v : v < 100 ? 1900 + v : v;
        else return NaN;
      }
      if (yy !== yy || mm !== mm) return NaN;
      if (dd !== dd) dd = 1;
      if (pm !== null) { if (hh === 12) hh = 0; if (pm) hh += 12; }
      var tt = makeDay(yy, mm, dd) * msPerDay + makeTime(hh, mn, ss, mss);
      return timeClip(tt - (tz === null ? TZ : tz) * 60000);
    };

    var tv = function (d, name) {
      if (!d || !Object.prototype.hasOwnProperty.call(d, '__tv')) throw new TypeError('this is not a Date object.');
      return d.__tv;
    };
    var setTv = function (d, t) { d.__tv = timeClip(t); return d.__tv; };

    var Date = function Date(a, b, c, d, e, f, g) {
      if (!(this instanceof Date)) return new Date().toString();
      var n = arguments.length, t;
      if (n === 0) t = nowMs();
      else if (n === 1) {
        var v = a;
        if (v && typeof v === 'object' && Object.prototype.hasOwnProperty.call(v, '__tv')) t = v.__tv;
        else {
          if (v && typeof v === 'object') v = v.valueOf();
          t = typeof v === 'string' ? parseDate(v) : Number(v);
        }
      } else {
        var y = Number(a);
        var yi = Math.trunc(y);
        if (y === y && yi >= 0 && yi <= 99) y = 1900 + yi;
        t = toUtc(makeDay(y, Number(b), n > 2 ? Number(c) : 1) * msPerDay +
          makeTime(n > 3 ? Number(d) : 0, n > 4 ? Number(e) : 0, n > 5 ? Number(f) : 0, n > 6 ? Number(g) : 0));
      }
      Object.defineProperty(this, '__tv', { value: timeClip(t), writable: true, configurable: false, enumerable: false });
    };
    methods(Date, {
      now: nowMs,
      parse: function (s) { return parseDate(s); },
      UTC: function (y, m, d, h, mi, s, ms) {
        var n = arguments.length;
        y = Number(y);
        var yi = Math.trunc(y);
        if (y === y && yi >= 0 && yi <= 99) y = 1900 + yi;
        return timeClip(makeDay(y, n > 1 ? Number(m) : 0, n > 2 ? Number(d) : 1) * msPerDay +
          makeTime(n > 3 ? Number(h) : 0, n > 4 ? Number(mi) : 0, n > 5 ? Number(s) : 0, n > 6 ? Number(ms) : 0));
      }
    });
    var P2 = Date.prototype;
    var get = function (local, k) {
      return function () {
        var t = tv(this);
        if (t !== t) return NaN;
        return fields(local ? toLocal(t) : t)[k];
      };
    };
    var KEYS = [['FullYear', 'y'], ['Month', 'm'], ['Date', 'd'], ['Day', 'wd'], ['Hours', 'h'], ['Minutes', 'mi'], ['Seconds', 's'], ['Milliseconds', 'ms']];
    KEYS.forEach(function (p) {
      hide(P2, 'get' + p[0], get(true, p[1]));
      hide(P2, 'getUTC' + p[0], get(false, p[1]));
    });
    // Setters: monta a data a partir dos campos, troca os dados e recalcula.
    var setter = function (local, first, count) {
      return function () {
        var t = tv(this);
        var order = ['y', 'm', 'd', 'h', 'mi', 's', 'ms'];
        if (t !== t) { if (first !== 'y') return NaN; t = 0; }
        var f = fields(local ? toLocal(t) : t);
        var start = order.indexOf(first);
        for (var i = 0; i < count && i < arguments.length; i++) f[order[start + i]] = Number(arguments[i]);
        if (arguments.length === 0) f[first] = NaN;
        var nt = makeDay(f.y, f.m, f.d) * msPerDay + makeTime(f.h, f.mi, f.s, f.ms);
        return setTv(this, local ? toUtc(nt) : nt);
      };
    };
    [['FullYear', 'y', 3], ['Month', 'm', 2], ['Date', 'd', 1], ['Hours', 'h', 4], ['Minutes', 'mi', 3], ['Seconds', 's', 2], ['Milliseconds', 'ms', 1]].forEach(function (p) {
      hide(P2, 'set' + p[0], setter(true, p[1], p[2]));
      hide(P2, 'setUTC' + p[0], setter(false, p[1], p[2]));
    });
    var dateStr = function (f) { return WD[f.wd] + ' ' + MON[f.m] + ' ' + pad(f.d, 2) + ' ' + (f.y < 0 ? '-' + pad(-f.y, 6) : pad(f.y, 4)); };
    var timeStr = function (f) { return pad(f.h, 2) + ':' + pad(f.mi, 2) + ':' + pad(f.s, 2); };
    var zoneStr = function () { return 'GMT' + tzStr('') + (TZ === 0 ? ' (Coordinated Universal Time)' : ''); };
    var loc = function (l) { return String(Array.isArray(l) ? l[0] : l || 'pt-BR'); };
    var two = function (n) { return pad(n, 2); };
    var locDate = function (f, l) {
      return /^en-US/.test(l) ? (f.m + 1) + '/' + f.d + '/' + f.y : /^en/.test(l) ? two(f.d) + '/' + two(f.m + 1) + '/' + f.y : /^(sv|fr-CA|ja|zh|ko)/.test(l) ? f.y + '-' + two(f.m + 1) + '-' + two(f.d) : two(f.d) + '/' + two(f.m + 1) + '/' + f.y;
    };
    var locTime = function (f, l) {
      if (/^en-US/.test(l)) { var h = f.h % 12 || 12; return h + ':' + two(f.mi) + ':' + two(f.s) + ' ' + (f.h < 12 ? 'AM' : 'PM'); }
      return timeStr(f);
    };
    var intlFmt = function (d, l, o, defs) {
      if (o && G.Intl && typeof G.Intl.DateTimeFormat === 'function') {
        var has = false;
        for (var k in o) if (/^(weekday|era|year|month|day|hour|minute|second|dateStyle|timeStyle)$/.test(k)) has = true;
        if (has) return new G.Intl.DateTimeFormat(l, o).format(d);
      }
      return defs();
    };
    methods(P2, {
      getTime: function () { return tv(this); },
      valueOf: function () { return tv(this); },
      setTime: function (t) { tv(this); return setTv(this, Number(t)); },
      getTimezoneOffset: function () { var t = tv(this); return t !== t ? NaN : -TZ; },
      getYear: function () { var t = tv(this); return t !== t ? NaN : fields(toLocal(t)).y - 1900; },
      toISOString: function () {
        var t = tv(this);
        if (t !== t) throw new RangeError('Invalid time value');
        var f = fields(t);
        return yearStr(f.y) + '-' + two(f.m + 1) + '-' + two(f.d) + 'T' + timeStr(f) + '.' + pad(f.ms, 3) + 'Z';
      },
      toJSON: function () {
        var t = this.valueOf();
        return typeof t === 'number' && !isFinite(t) ? null : this.toISOString();
      },
      toString: function () {
        var t = tv(this);
        if (t !== t) return 'Invalid Date';
        var f = fields(toLocal(t));
        return dateStr(f) + ' ' + timeStr(f) + ' ' + zoneStr();
      },
      toDateString: function () { var t = tv(this); return t !== t ? 'Invalid Date' : dateStr(fields(toLocal(t))); },
      toTimeString: function () { var t = tv(this); return t !== t ? 'Invalid Date' : timeStr(fields(toLocal(t))) + ' ' + zoneStr(); },
      toUTCString: function () {
        var t = tv(this);
        if (t !== t) return 'Invalid Date';
        var f = fields(t);
        return WD[f.wd] + ', ' + two(f.d) + ' ' + MON[f.m] + ' ' + (f.y < 0 ? '-' + pad(-f.y, 6) : pad(f.y, 4)) + ' ' + timeStr(f) + ' GMT';
      },
      toLocaleDateString: function (l, o) {
        var t = tv(this), self = this;
        if (t !== t) return 'Invalid Date';
        return intlFmt(self, loc(l), o, function () { return locDate(fields(toLocal(t)), loc(l)); });
      },
      toLocaleTimeString: function (l, o) {
        var t = tv(this), self = this;
        if (t !== t) return 'Invalid Date';
        return intlFmt(self, loc(l), o, function () { return locTime(fields(toLocal(t)), loc(l)); });
      },
      toLocaleString: function (l, o) {
        var t = tv(this), self = this;
        if (t !== t) return 'Invalid Date';
        return intlFmt(self, loc(l), o, function () {
          var f = fields(toLocal(t));
          return locDate(f, loc(l)) + (/^pt/.test(loc(l)) ? ' ' : ', ') + locTime(f, loc(l));
        });
      }
    });
    hide(P2, 'toGMTString', P2.toUTCString);
    if (hasSym && Symbol.toPrimitive) {
      Object.defineProperty(P2, Symbol.toPrimitive, {
        value: function (hint) {
          if (hint === 'number') return this.valueOf();
          if (hint === 'string' || hint === 'default') return this.toString();
          throw new TypeError('Invalid hint: ' + hint);
        },
        configurable: true
      });
    }
    G.Date = Date;
  }
});
