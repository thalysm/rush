// Embutidos da linguagem escritos na própria linguagem: os que não estão no
// caminho quente e ficam mais claros assim (auxiliares de iterador,
// `DisposableStack`, base64 de `Uint8Array`, `Atomics`, `Intl.Locale`,
// `Intl.DisplayNames`...). Instalado por `Runtime::install_extras`.
//
// G: o objeto global; N: nativas (`isError`, `brand`, `dados`, `fusos`).
(function (G, N) {
  'use strict';

  const { defineProperty, getOwnPropertyDescriptor, getPrototypeOf, setPrototypeOf, create } = Object;
  const { ownKeys, construct } = Reflect;

  // Copia métodos e acessores de `src`, não enumeráveis como os embutidos.
  function add(o, src) {
    for (const k of ownKeys(src)) {
      const d = getOwnPropertyDescriptor(src, k);
      d.enumerable = false;
      defineProperty(o, k, d);
    }
    return o;
  }
  function tag(o, name) {
    defineProperty(o, Symbol.toStringTag, { value: name, configurable: true });
  }
  function hidden(o, k, v) {
    defineProperty(o, k, { value: v, writable: true, configurable: true, enumerable: false });
  }
  // Construtor: protótipo fixo, `length` e nome certos.
  function ctor(C, name, length) {
    defineProperty(C, 'name', { value: name, configurable: true });
    defineProperty(C, 'length', { value: length, configurable: true });
    defineProperty(C, 'prototype', { writable: false });
    return C;
  }
  const isObject = (v) => (typeof v === 'object' && v !== null) || typeof v === 'function';
  function must(v, what) {
    if (!isObject(v)) throw new TypeError(what + ' called on non-object');
    return v;
  }
  function callable(f) {
    if (typeof f !== 'function') throw new TypeError(show(f) + ' is not a function');
    return f;
  }
  function show(v) {
    try { return typeof v === 'string' ? JSON.stringify(v) : String(v); } catch { return typeof v; }
  }

  // ----------------------------------------------------------- Iterator
  const IteratorPrototype = getPrototypeOf(getPrototypeOf([][Symbol.iterator]()));
  if (typeof G.Iterator !== 'function') {
    const Iterator = function Iterator() {
      if (new.target === undefined) throw new TypeError("Constructor Iterator requires 'new'");
      if (new.target === Iterator) throw new TypeError('Abstract class Iterator not directly constructable');
    };
    Iterator.prototype = IteratorPrototype;
    ctor(Iterator, 'Iterator', 0);
    hidden(G, 'Iterator', Iterator);

    // Acessores que ignoram a escrita no próprio protótipo (a web dependia
    // de `Iterator.prototype` não ter essas propriedades).
    const weird = (key, value) => {
      const get = { get() { return value; } };
      const set = {
        set(v) {
          if (!isObject(this)) throw new TypeError('Iterator.prototype setter called on non-object');
          if (this === IteratorPrototype) throw new TypeError('Cannot assign to this property on Iterator.prototype');
          const d = getOwnPropertyDescriptor(this, key);
          if (d === undefined) defineProperty(this, key, { value: v, writable: true, enumerable: true, configurable: true });
          else this[key] = v;
        }
      };
      const g = getOwnPropertyDescriptor(get, 'get').value;
      const s = getOwnPropertyDescriptor(set, 'set').value;
      const n = typeof key === 'symbol' ? '[Symbol.toStringTag]' : key;
      defineProperty(g, 'name', { value: 'get ' + n, configurable: true });
      defineProperty(s, 'name', { value: 'set ' + n, configurable: true });
      defineProperty(IteratorPrototype, key, { get: g, set: s, enumerable: false, configurable: true });
    };
    weird(Symbol.toStringTag, 'Iterator');
    weird('constructor', Iterator);

    // Fecha engolindo erros (já há um a caminho).
    const quietClose = (it) => {
      try {
        const r = it.return;
        if (r !== undefined && r !== null) r.call(it);
      } catch {}
    };
    const close = (it) => {
      const r = it.return;
      if (r === undefined || r === null) return;
      const v = r.call(it);
      if (!isObject(v)) throw new TypeError(show(v) + ' is not an object');
    };
    const step = (it, next) => {
      const r = next.call(it);
      if (!isObject(r)) throw new TypeError('Iterator result ' + show(r) + ' is not an object');
      return r;
    };
    // Valida um argumento fechando o iterador se ele não servir.
    const guard = (it, f) => {
      try { return f(); } catch (e) { quietClose(it); throw e; }
    };

    // `s`: { gen, it(s) a fechar se nunca começou }.
    const states = new WeakMap();
    const genNext = getPrototypeOf(function* () {}).prototype.next;
    const genReturn = getPrototypeOf(function* () {}).prototype.return;
    const HelperProto = create(IteratorPrototype);
    const stateOf = (h) => {
      const s = isObject(h) ? states.get(h) : undefined;
      if (!s) throw new TypeError('Iterator Helper method called on incompatible receiver ' + show(h));
      return s;
    };
    add(HelperProto, {
      next() {
        const s = stateOf(this);
        s.started = true;
        return genNext.call(s.gen);
      },
      return() {
        const s = stateOf(this);
        if (!s.started) {
          s.started = true;
          genReturn.call(s.gen);
          if (s.it) close(s.it);
          return { value: undefined, done: true };
        }
        return genReturn.call(s.gen);
      }
    });
    tag(HelperProto, 'Iterator Helper');
    const helper = (gen, it) => {
      const h = create(HelperProto);
      states.set(h, { gen, it, started: false });
      return h;
    };

    // Corpo comum: `live` diz se o de baixo ainda precisa ser fechado.
    // `each` recebe o valor e devolve um iterável do que emitir.
    function* mapped(it, next, fn) {
      let live = false;
      try {
        for (let i = 0; ; i++) {
          live = false;
          const r = step(it, next);
          if (r.done) return;
          const v = r.value;
          live = true;
          yield fn(v, i);
        }
      } catch (e) {
        if (live) { live = false; quietClose(it); }
        throw e;
      } finally {
        if (live) close(it);
      }
    }
    function* filtered(it, next, fn) {
      let live = false;
      try {
        for (let i = 0; ; i++) {
          live = false;
          const r = step(it, next);
          if (r.done) return;
          const v = r.value;
          live = true;
          if (fn(v, i)) yield v;
        }
      } catch (e) {
        if (live) { live = false; quietClose(it); }
        throw e;
      } finally {
        if (live) close(it);
      }
    }
    function* taken(it, next, n) {
      let live = false;
      try {
        for (; ;) {
          if (n === 0) { live = true; return; }
          if (n !== Infinity) n--;
          live = false;
          const r = step(it, next);
          if (r.done) return;
          const v = r.value;
          live = true;
          yield v;
        }
      } finally {
        if (live) close(it);
      }
    }
    function* dropped(it, next, n) {
      let live = false;
      try {
        for (; n > 0; n--) {
          if (n === Infinity) n = Infinity;
          if (step(it, next).done) return;
        }
        for (; ;) {
          live = false;
          const r = step(it, next);
          if (r.done) return;
          const v = r.value;
          live = true;
          yield v;
        }
      } finally {
        if (live) close(it);
      }
    }
    function* flat(it, next, fn) {
      let live = false, inner = null;
      try {
        for (let i = 0; ; i++) {
          live = false;
          const r = step(it, next);
          if (r.done) return;
          const v = r.value;
          live = true;
          const x = flattenable(fn(v, i), false), xnext = x.next;
          for (; ;) {
            inner = null;
            const y = step(x, xnext);
            if (y.done) break;
            const w = y.value;
            inner = x;
            yield w;
          }
        }
      } catch (e) {
        if (live) { live = false; quietClose(it); }
        throw e;
      } finally {
        if (live) {
          if (inner) { try { close(inner); } catch (e) { quietClose(it); throw e; } }
          close(it);
        }
      }
    }
    function flattenable(o, strings) {
      if (!isObject(o) && !(strings && typeof o === 'string')) throw new TypeError(show(o) + ' is not an object');
      const m = o[Symbol.iterator];
      const it = m === undefined || m === null ? o : callable(m).call(o);
      if (!isObject(it)) throw new TypeError(show(it) + ' is not an object');
      return it;
    }
    const limitArg = (it, v) => guard(it, () => {
      const n = +v;
      if (n !== n) throw new RangeError(show(v) + ' must be positive');
      const i = Math.trunc(n);
      if (i < 0) throw new RangeError(show(v) + ' must be positive');
      return i;
    });

    // Percorre tudo; `fn` devolve `true` para parar (e fechar).
    const walk = (it, fn) => {
      const next = it.next;
      for (let i = 0; ; i++) {
        const r = step(it, next);
        if (r.done) return;
        const v = r.value;
        let stop;
        try { stop = fn(v, i); } catch (e) { quietClose(it); throw e; }
        if (stop) { close(it); return; }
      }
    };
    add(IteratorPrototype, {
      map(mapper) {
        must(this, 'Iterator.prototype.map');
        guard(this, () => callable(mapper));
        return helper(mapped(this, this.next, mapper), this);
      },
      filter(predicate) {
        must(this, 'Iterator.prototype.filter');
        guard(this, () => callable(predicate));
        return helper(filtered(this, this.next, predicate), this);
      },
      take(limit) {
        must(this, 'Iterator.prototype.take');
        const n = limitArg(this, limit);
        return helper(taken(this, this.next, n), this);
      },
      drop(limit) {
        must(this, 'Iterator.prototype.drop');
        const n = limitArg(this, limit);
        return helper(dropped(this, this.next, n), this);
      },
      flatMap(mapper) {
        must(this, 'Iterator.prototype.flatMap');
        guard(this, () => callable(mapper));
        return helper(flat(this, this.next, mapper), this);
      },
      reduce(reducer /* , inicial */) {
        must(this, 'Iterator.prototype.reduce');
        guard(this, () => callable(reducer));
        const next = this.next;
        let acc, i = 0;
        if (arguments.length > 1) acc = arguments[1];
        else {
          const r = step(this, next);
          if (r.done) throw new TypeError('Reduce of a done iterator with no initial value');
          acc = r.value;
          i = 1;
        }
        for (; ; i++) {
          const r = step(this, next);
          if (r.done) return acc;
          const v = r.value;
          try { acc = reducer(acc, v, i); } catch (e) { quietClose(this); throw e; }
        }
      },
      toArray() {
        must(this, 'Iterator.prototype.toArray');
        const out = [];
        let n = 0;
        walk(this, (v) => { defineProperty(out, n++, { value: v, writable: true, enumerable: true, configurable: true }); });
        return out;
      },
      forEach(fn) {
        must(this, 'Iterator.prototype.forEach');
        guard(this, () => callable(fn));
        walk(this, (v, i) => { fn(v, i); });
      },
      some(predicate) {
        must(this, 'Iterator.prototype.some');
        guard(this, () => callable(predicate));
        let hit = false;
        walk(this, (v, i) => (hit = !!predicate(v, i)));
        return hit;
      },
      every(predicate) {
        must(this, 'Iterator.prototype.every');
        guard(this, () => callable(predicate));
        let all = true;
        walk(this, (v, i) => !(all = !!predicate(v, i)));
        return all;
      },
      find(predicate) {
        must(this, 'Iterator.prototype.find');
        guard(this, () => callable(predicate));
        let found;
        walk(this, (v, i) => { if (predicate(v, i)) { found = v; return true; } return false; });
        return found;
      },
      [Symbol.dispose]() {
        const r = this.return;
        if (r !== undefined && r !== null) r.call(this);
      }
    });
    defineProperty(IteratorPrototype[Symbol.dispose], 'name', { value: '[Symbol.dispose]', configurable: true });

    const wrapped = new WeakMap();
    const WrapProto = create(IteratorPrototype);
    const wrapOf = (w) => {
      const r = isObject(w) ? wrapped.get(w) : undefined;
      if (!r) throw new TypeError('Iterator.from wrapper method called on incompatible receiver');
      return r;
    };
    add(WrapProto, {
      next() { const r = wrapOf(this); return r.next.call(r.it); },
      return() {
        const { it } = wrapOf(this), r = it.return;
        if (r === undefined || r === null) return { value: undefined, done: true };
        return r.call(it);
      }
    });
    function* concatenated(list) {
      let inner = null;
      try {
        for (const { open, iterable } of list) {
          const it = open.call(iterable);
          if (!isObject(it)) throw new TypeError(show(it) + ' is not an object');
          const next = it.next;
          for (; ;) {
            inner = null;
            const r = step(it, next);
            if (r.done) break;
            const v = r.value;
            inner = it;
            yield v;
          }
        }
      } finally {
        if (inner) close(inner);
      }
    }
    add(Iterator, {
      from(value) {
        const it = flattenable(value, true), next = it.next;
        if (IteratorPrototype.isPrototypeOf(it)) return it;
        const w = create(WrapProto);
        wrapped.set(w, { it, next });
        return w;
      },
      concat(...items) {
        const list = [];
        for (let i = 0; i < items.length; i++) {
          const x = items[i];
          if (!isObject(x)) throw new TypeError(show(x) + ' is not an object');
          const open = x[Symbol.iterator];
          if (open === undefined || open === null) throw new TypeError(show(x) + ' is not iterable');
          list[i] = { open: callable(open), iterable: x };
        }
        return helper(concatenated(list), null);
      }
    });
  }

  // ------------------------------------------ descarte de recursos
  if (typeof G.SuppressedError !== 'function') {
    const SuppressedError = function SuppressedError(error, suppressed, message) {
      const e = construct(Error, message === undefined ? [] : [message], new.target || SuppressedError);
      hidden(e, 'error', error);
      hidden(e, 'suppressed', suppressed);
      return e;
    };
    SuppressedError.prototype = create(Error.prototype);
    hidden(SuppressedError.prototype, 'constructor', SuppressedError);
    hidden(SuppressedError.prototype, 'name', 'SuppressedError');
    hidden(SuppressedError.prototype, 'message', '');
    ctor(SuppressedError, 'SuppressedError', 3);
    setPrototypeOf(SuppressedError, Error);
    hidden(G, 'SuppressedError', SuppressedError);

    const stacks = new WeakMap();
    const stackOf = (o, kind, live) => {
      const s = isObject(o) ? stacks.get(o) : undefined;
      if (!s || s.async !== (kind === 'AsyncDisposableStack')) throw new TypeError('Method ' + kind + ' called on incompatible receiver ' + show(o));
      if (live && s.done) throw new ReferenceError('Cannot use a disposed ' + kind);
      return s;
    };
    const suppress = (state, e) => {
      state.error = state.has ? new SuppressedError(e, state.error) : e;
      state.has = true;
    };
    const install = (kind, async, sym) => {
      const C = function () {
        if (new.target === undefined) throw new TypeError('Constructor ' + kind + " requires 'new'");
        const o = construct(Object, [], new.target);
        stacks.set(o, { async, done: false, list: [] });
        return o;
      };
      C.prototype = {};
      hidden(C.prototype, 'constructor', C);
      ctor(C, kind, 0);
      const methods = {
        use(value) {
          const s = stackOf(this, kind, true);
          if (value === null || value === undefined) {
            if (async) s.list.push(null);
            return value;
          }
          if (!isObject(value)) throw new TypeError(show(value) + ' is not an object');
          let m = value[sym], sync = false;
          if (async && (m === undefined || m === null)) { m = value[Symbol.dispose]; sync = true; }
          if (typeof m !== 'function') throw new TypeError('Symbol.' + (async ? 'asyncDispose' : 'dispose') + ' is not a function');
          s.list.push(() => { const r = m.call(value); return sync ? undefined : r; });
          return value;
        },
        adopt(value, onDispose) {
          const s = stackOf(this, kind, true);
          callable(onDispose);
          s.list.push(() => onDispose(value));
          return value;
        },
        defer(onDispose) {
          const s = stackOf(this, kind, true);
          callable(onDispose);
          s.list.push(() => onDispose());
        },
        move() {
          const s = stackOf(this, kind, true);
          const o = create(C.prototype);
          stacks.set(o, { async, done: false, list: s.list });
          s.list = [];
          s.done = true;
          return o;
        }
      };
      add(C.prototype, methods);
      defineProperty(C.prototype, 'disposed', getOwnPropertyDescriptor(add({}, { get disposed() { return stackOf(this, kind).done; } }), 'disposed'));
      if (async) {
        add(C.prototype, {
          disposeAsync() {
            let s;
            try { s = stackOf(this, kind); } catch (e) { return Promise.reject(e); }
            if (s.done) return Promise.resolve(undefined);
            s.done = true;
            const list = s.list, st = { has: false, error: undefined };
            s.list = [];
            return (async () => {
              for (let i = list.length - 1; i >= 0; i--) {
                try { await (list[i] === null ? undefined : list[i]()); } catch (e) { suppress(st, e); }
              }
              if (st.has) throw st.error;
            })();
          }
        });
        hidden(C.prototype, sym, C.prototype.disposeAsync);
      } else {
        add(C.prototype, {
          dispose() {
            const s = stackOf(this, kind);
            if (s.done) return;
            s.done = true;
            const list = s.list, st = { has: false, error: undefined };
            s.list = [];
            for (let i = list.length - 1; i >= 0; i--) {
              try { list[i](); } catch (e) { suppress(st, e); }
            }
            if (st.has) throw st.error;
          }
        });
        hidden(C.prototype, sym, C.prototype.dispose);
      }
      tag(C.prototype, kind);
      hidden(G, kind, C);
    };
    install('DisposableStack', false, Symbol.dispose);
    install('AsyncDisposableStack', true, Symbol.asyncDispose);
    const AsyncIteratorPrototype = getPrototypeOf(getPrototypeOf((async function* () {}).prototype));
    add(AsyncIteratorPrototype, {
      [Symbol.asyncDispose]() {
        try {
          const r = this.return;
          if (r === undefined || r === null) return Promise.resolve(undefined);
          return Promise.resolve(r.call(this)).then(() => undefined);
        } catch (e) { return Promise.reject(e); }
      }
    });
  }

  if (!Error.isError) add(Error, { isError(value) { return N.isError(value); } });

  // --------------------------------------------------------------- Math
  if (!Math.sumPrecise) {
    add(Math, {
      // Soma exata: parciais que não se sobrepõem (Shewchuk), em duas
      // escalas para os valores perto do limite.
      sumPrecise(items) {
        if (items === null || items === undefined) throw new TypeError(show(items) + ' is not iterable');
        let nan = false, pos = false, neg = false, zero = true, big = 0n, any = false;
        for (const x of items) {
          if (typeof x !== 'number') throw new TypeError(show(x) + ' is not a number');
          if (x !== x) nan = true;
          else if (x === Infinity) pos = true;
          else if (x === -Infinity) neg = true;
          else if (x !== 0) { any = true; big += exact(x); } else if (!Object.is(x, -0)) zero = false;
        }
        if (nan || (pos && neg)) return NaN;
        if (pos) return Infinity;
        if (neg) return -Infinity;
        if (!any) return zero ? -0 : 0;
        return inexact(big);
      },
      f16round(x) { return half(+x); }
    });
  }
  // O valor inteiro de `x · 2^1074`.
  function exact(x) {
    const v = new DataView(new ArrayBuffer(8));
    v.setFloat64(0, x);
    const b = v.getBigUint64(0), e = (b >> 52n) & 0x7ffn, m = b & 0xfffffffffffffn;
    const n = e === 0n ? m : (m | 0x10000000000000n) << (e - 1n);
    return b >> 63n ? -n : n;
  }
  function inexact(n) {
    if (n === 0n) return 0;
    const neg = n < 0n;
    if (neg) n = -n;
    const len = n.toString(2).length;
    let e = Math.max(0, len - 53), m = n >> BigInt(e);
    const rest = n - (m << BigInt(e)), mid = e > 0 ? 1n << BigInt(e - 1) : 0n;
    if (e > 0 && (rest > mid || (rest === mid && m & 1n))) m++;
    if (m === 0x20000000000000n) { m >>= 1n; e++; }
    if (e + 1 > 2046) return neg ? -Infinity : Infinity;
    const v = new DataView(new ArrayBuffer(8));
    v.setBigUint64(0, (neg ? 1n << 63n : 0n) | (m >= 0x10000000000000n ? (BigInt(e + 1) << 52n) | (m & 0xfffffffffffffn) : m));
    return v.getFloat64(0);
  }
  function half(x) {
    if (x === 0 || x !== x || x === Infinity || x === -Infinity) return x;
    const a = Math.abs(x);
    if (a >= 65520) return x < 0 ? -Infinity : Infinity;
    // Passo do meio-precisão nessa grandeza.
    let q = 2 ** -24;
    for (let lim = 2 ** -13; a >= lim; lim *= 2) q *= 2;
    let k = Math.floor(a / q);
    const r = a / q - k;
    if (r > 0.5 || (r === 0.5 && k % 2 === 1)) k++;
    return x < 0 ? -k * q : k * q;
  }

  // ------------------------------------------------------- Map/WeakMap
  for (const C of [Map, WeakMap]) {
    if (C.prototype.getOrInsert) continue;
    const { has, get, set } = C.prototype;
    add(C.prototype, {
      getOrInsert(key, value) {
        if (has.call(this, key)) return get.call(this, key);
        set.call(this, key, value);
        return value;
      },
      getOrInsertComputed(key, callback) {
        const old = has.call(this, key);
        callable(callback);
        if (old) return get.call(this, key);
        if (C === WeakMap && !isObject(key) && (typeof key !== 'symbol' || Symbol.keyFor(key) !== undefined)) throw new TypeError('Invalid value used as weak map key');
        if (key === 0) key = 0;
        const value = callback(key);
        set.call(this, key, value);
        return value;
      }
    });
  }

  // ------------------------------------------ base64/hex de Uint8Array
  if (!Uint8Array.fromBase64) {
    const STD = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
    const URLSAFE = STD.slice(0, 62) + '-_';
    const tagGet = getOwnPropertyDescriptor(getPrototypeOf(Uint8Array.prototype), Symbol.toStringTag).get;
    const bufGet = getOwnPropertyDescriptor(getPrototypeOf(Uint8Array.prototype), 'buffer').get;
    const lenGet = getOwnPropertyDescriptor(getPrototypeOf(Uint8Array.prototype), 'length').get;
    const u8 = (v) => {
      if (!isObject(v) || tagGet.call(v) !== 'Uint8Array') throw new TypeError('this is not a Uint8Array');
      return v;
    };
    const alive = (v) => {
      if (bufGet.call(v).detached) throw new TypeError('Cannot perform operation on a detached ArrayBuffer');
      return lenGet.call(v);
    };
    const optionsOf = (o) => {
      if (o === undefined) return {};
      if (!isObject(o)) throw new TypeError('options is not an object');
      return o;
    };
    const alphabetOf = (o) => {
      const a = o.alphabet;
      if (a === undefined || a === 'base64') return STD;
      if (a === 'base64url') return URLSAFE;
      throw new TypeError('alphabet is not a valid option');
    };
    const decodeOptions = (o) => {
      o = optionsOf(o);
      const alphabet = alphabetOf(o), h = o.lastChunkHandling;
      if (h !== undefined && h !== 'loose' && h !== 'strict' && h !== 'stop-before-partial') throw new TypeError('lastChunkHandling is not a valid option');
      return { alphabet, handling: h === undefined ? 'loose' : h };
    };
    const bad = (m) => new SyntaxError(m || 'Invalid base64 string');
    // FromBase64: { read, bytes, error }.
    const decode = (s, { alphabet, handling }, max) => {
      const bytes = [];
      let read = 0, i = 0, chunk = 0, n = 0;
      if (max === 0) return { read: 0, bytes };
      const space = () => { while (i < s.length && ' \t\n\f\r'.includes(s[i])) i++; };
      const tail = (strict) => {
        if (n === 2) {
          if (strict && chunk & 15) return false;
          bytes.push(chunk >> 4);
        } else {
          if (strict && chunk & 3) return false;
          bytes.push(chunk >> 10, (chunk >> 2) & 255);
        }
        return true;
      };
      for (; ;) {
        space();
        if (i === s.length) {
          if (n > 0) {
            if (handling === 'stop-before-partial') return { read, bytes };
            if (handling === 'strict' || n === 1) return { read, bytes, error: bad() };
            tail(false);
          }
          return { read: s.length, bytes };
        }
        const c = s[i++];
        if (c === '=') {
          if (n < 2) return { read, bytes, error: bad() };
          space();
          if (n === 2) {
            if (i === s.length) {
              if (handling === 'stop-before-partial') return { read, bytes };
              return { read, bytes, error: bad() };
            }
            if (s[i] === '=') { i++; space(); }
            else return { read, bytes, error: bad() };
          }
          if (i < s.length) return { read, bytes, error: bad() };
          if (!tail(handling === 'strict')) return { read, bytes, error: bad() };
          return { read: s.length, bytes };
        }
        const v = alphabet.indexOf(c);
        if (v < 0) return { read, bytes, error: bad() };
        const left = max - bytes.length;
        if ((left === 1 && n === 2) || (left === 2 && n === 3)) return { read, bytes };
        chunk = (chunk << 6) | v;
        if (++n === 4) {
          bytes.push(chunk >> 16, (chunk >> 8) & 255, chunk & 255);
          chunk = n = 0;
          read = i;
          if (bytes.length === max) return { read, bytes };
        }
      }
    };
    const unhex = (s, max) => {
      const bytes = [];
      let read = 0;
      if (s.length % 2) return { read, bytes, error: bad('Invalid hex string') };
      while (read < s.length && bytes.length < max) {
        const h = s.slice(read, read + 2);
        if (!/^[0-9a-fA-F]{2}$/.test(h)) return { read, bytes, error: bad('Invalid hex string') };
        bytes.push(parseInt(h, 16));
        read += 2;
      }
      return { read, bytes };
    };
    const str = (s) => {
      if (typeof s !== 'string') throw new TypeError('input is not a string');
      return s;
    };
    const fill = (to, r) => {
      for (let i = 0; i < r.bytes.length; i++) to[i] = r.bytes[i];
      if (r.error) throw r.error;
      return { read: r.read, written: r.bytes.length };
    };
    add(Uint8Array, {
      fromBase64(string /* , opções */) {
        str(string);
        const r = decode(string, decodeOptions(arguments[1]), Infinity);
        if (r.error) throw r.error;
        return new Uint8Array(r.bytes);
      },
      fromHex(string) {
        const r = unhex(str(string), Infinity);
        if (r.error) throw r.error;
        return new Uint8Array(r.bytes);
      }
    });
    add(Uint8Array.prototype, {
      toBase64(/* opções */) {
        u8(this);
        const o = optionsOf(arguments[0]), a = alphabetOf(o), pad = !o.omitPadding, n = alive(this);
        let out = '', i = 0;
        for (; i + 2 < n; i += 3) {
          const v = (this[i] << 16) | (this[i + 1] << 8) | this[i + 2];
          out += a[v >> 18] + a[(v >> 12) & 63] + a[(v >> 6) & 63] + a[v & 63];
        }
        if (n - i === 1) out += a[this[i] >> 2] + a[(this[i] & 3) << 4] + (pad ? '==' : '');
        else if (n - i === 2) {
          const v = (this[i] << 8) | this[i + 1];
          out += a[v >> 10] + a[(v >> 4) & 63] + a[(v & 15) << 2] + (pad ? '=' : '');
        }
        return out;
      },
      toHex() {
        const n = alive(u8(this));
        let out = '';
        for (let i = 0; i < n; i++) out += (this[i] < 16 ? '0' : '') + this[i].toString(16);
        return out;
      },
      setFromBase64(string /* , opções */) {
        u8(this);
        str(string);
        const o = decodeOptions(arguments[1]);
        return fill(this, decode(string, o, alive(this)));
      },
      setFromHex(string) {
        u8(this);
        str(string);
        return fill(this, unhex(string, alive(this)));
      }
    });
  }

  // ------------------------------------------------------------ Atomics
  // Sem memória compartilhada entre agentes, toda operação já é atômica.
  if (typeof G.Atomics !== 'object') {
    const TA = getPrototypeOf(Uint8Array.prototype);
    const tagGet = getOwnPropertyDescriptor(TA, Symbol.toStringTag).get;
    const bufGet = getOwnPropertyDescriptor(TA, 'buffer').get;
    const lenGet = getOwnPropertyDescriptor(TA, 'length').get;
    const INTS = ['Int8Array', 'Uint8Array', 'Int16Array', 'Uint16Array', 'Int32Array', 'Uint32Array', 'BigInt64Array', 'BigUint64Array'];
    const check = (ta, wait) => {
      const k = isObject(ta) ? tagGet.call(ta) : undefined;
      if (wait ? k !== 'Int32Array' && k !== 'BigInt64Array' : !INTS.includes(k)) throw new TypeError('[object ' + (k || typeof ta) + '] is not an integer typed array.');
      live(ta);
      return k[0] === 'B';
    };
    const live = (ta) => { if (bufGet.call(ta).detached) throw new TypeError('Cannot perform Atomics operation on a detached ArrayBuffer'); };
    const at = (ta, i) => {
      const n = Math.trunc(+i) || 0;
      if (n < 0 || n >= lenGet.call(ta)) throw new RangeError('Invalid atomic access index');
      return n;
    };
    const toBig = (v) => BigInt.asIntN(64, typeof v === 'bigint' ? v : new BigInt64Array([v])[0]);
    const arg = (big, v) => (big ? toBig(v) : Math.trunc(+v) || 0);
    const op = (f) => (ta, i, v) => {
      const big = check(ta);
      i = at(ta, i);
      v = arg(big, v);
      live(ta);
      const old = ta[i];
      ta[i] = f(old, v);
      return old;
    };
    const ops = {
      add: op((a, b) => a + b), and: op((a, b) => a & b), exchange: op((a, b) => b),
      or: op((a, b) => a | b), sub: op((a, b) => a - b), xor: op((a, b) => a ^ b)
    };
    G.Atomics = undefined;
    const Atomics = {};
    hidden(G, 'Atomics', Atomics);
    add(Atomics, {
      add(typedArray, index, value) { return ops.add(typedArray, index, value); },
      and(typedArray, index, value) { return ops.and(typedArray, index, value); },
      compareExchange(typedArray, index, expected, replacement) {
        const big = check(typedArray), i = at(typedArray, index);
        let e = arg(big, expected);
        const r = arg(big, replacement);
        live(typedArray);
        const old = typedArray[i], c = new (typedArray.constructor && G[tagGet.call(typedArray)])(1);
        c[0] = e;
        e = c[0];
        if (old === e) typedArray[i] = r;
        return old;
      },
      exchange(typedArray, index, value) { return ops.exchange(typedArray, index, value); },
      isLockFree(size) { const n = Math.trunc(+size) || 0; return n === 1 || n === 2 || n === 4 || n === 8; },
      load(typedArray, index) { check(typedArray); const i = at(typedArray, index); live(typedArray); return typedArray[i]; },
      or(typedArray, index, value) { return ops.or(typedArray, index, value); },
      store(typedArray, index, value) {
        const big = check(typedArray), i = at(typedArray, index);
        const v = big ? (typeof value === 'bigint' ? value : toBig(value)) : Math.trunc(+value) || 0;
        live(typedArray);
        typedArray[i] = v;
        return v;
      },
      sub(typedArray, index, value) { return ops.sub(typedArray, index, value); },
      wait(typedArray, index, value, timeout) {
        check(typedArray, true);
        throw new TypeError('[object ' + tagGet.call(typedArray) + '] is not a shared typed array.');
      },
      notify(typedArray, index, count) {
        check(typedArray, true);
        at(typedArray, index);
        if (count !== undefined) +count;
        return 0;
      },
      xor(typedArray, index, value) { return ops.xor(typedArray, index, value); }
    });
    tag(Atomics, 'Atomics');
  }

  // --------------------------------------------------------------- Intl
  const Intl = G.Intl;
  if (!Intl || Intl.Locale) return;

  // Tabelas (dados.txt): lidas na primeira vez que alguém precisa delas.
  let tables = null;
  function data() {
    if (tables) return tables;
    const t = tables = { R: new Map(), L: new Map(), C: new Map(), S: new Map(), M: new Map(), W: new Map(), H: new Map(), K: new Map(), Z: new Map(), V: new Map() };
    for (const line of N.dados().split('\n')) {
      const k = line[0], rest = line.slice(2);
      if (k === 'R' || k === 'L' || k === 'C' || k === 'S') {
        const p = rest.split('|');
        t[k].set(p[0], [p[1], p[2] || p[1]]);
      } else if (k === 'M' || k === 'Z') {
        for (const x of rest.split(' ')) { const i = x.indexOf(':'); t[k].set(x.slice(0, i), x.slice(i + 1)); }
      } else if (k === 'V') {
        const p = rest.split(' ');
        t.V.set(p[0], p.slice(1));
      } else if (k) {
        const p = rest.split(' ');
        for (let i = 1; i < p.length; i++) t[k].set(p[i], p[0]);
      }
    }
    return t;
  }

  const badTag = (t) => new RangeError('Incorrect locale information provided: ' + t);
  const lower = (s) => s.toLowerCase();
  const title = (s) => s[0].toUpperCase() + s.slice(1).toLowerCase();
  // Separa uma tag BCP 47 (unicode_locale_id) nas partes.
  const OLD_LANG = { iw: 'he', in: 'id', ji: 'yi', jw: 'jv', mo: 'ro', tl: 'fil', no: 'no', aam: 'aas', sh: 'sr-Latn', scc: 'sr', scr: 'hr', eng: 'en', por: 'pt', spa: 'es', fra: 'fr', deu: 'de', cmn: 'zh' };
  const OLD_REGION = { UK: 'GB', BU: 'MM', DD: 'DE', FX: 'FR', TP: 'TL', YD: 'YE', ZR: 'CD', SU: 'RU', YU: 'RS', CS: 'RS' };
  function parseTag(text) {
    const parts = text.split('-');
    let i = 0;
    const p = { language: '', script: '', region: '', variants: [], u: null, other: [], x: '' };
    const l = parts[i++];
    if (!/^([a-z]{2,3}|[a-z]{5,8})$/i.test(l)) throw badTag(text);
    p.language = lower(l);
    if (/^[a-z]{4}$/i.test(parts[i] || '')) p.script = title(parts[i++]);
    if (/^([a-z]{2}|\d{3})$/i.test(parts[i] || '')) p.region = parts[i++].toUpperCase();
    while (/^([a-z0-9]{5,8}|\d[a-z0-9]{3})$/i.test(parts[i] || '')) {
      const v = lower(parts[i++]);
      if (p.variants.includes(v)) throw badTag(text);
      p.variants.push(v);
    }
    const seen = new Set();
    while (i < parts.length) {
      const s = lower(parts[i++]);
      if (s.length !== 1 || !/[a-z0-9]/.test(s) || seen.has(s)) throw badTag(text);
      seen.add(s);
      if (s === 'x') {
        const rest = parts.slice(i);
        if (!rest.length || !rest.every((r) => /^[a-z0-9]{1,8}$/i.test(r))) throw badTag(text);
        p.x = 'x-' + lower(rest.join('-'));
        break;
      }
      const start = i;
      while (i < parts.length && /^[a-z0-9]{2,8}$/i.test(parts[i])) i++;
      const sub = parts.slice(start, i).map(lower);
      if (!sub.length) throw badTag(text);
      if (s !== 'u') { p.other.push(s + '-' + sub.join('-')); continue; }
      p.u = { attrs: [], keys: new Map() };
      let k = 0;
      while (k < sub.length && sub[k].length > 2) p.u.attrs.push(sub[k++]);
      while (k < sub.length) {
        const key = sub[k++], val = [];
        if (!/^[a-z0-9][a-z]$/.test(key)) throw badTag(text);
        while (k < sub.length && sub[k].length > 2) val.push(sub[k++]);
        if (!p.u.keys.has(key)) p.u.keys.set(key, val.join('-'));
      }
      p.u.attrs.sort();
    }
    const old = OLD_LANG[p.language];
    if (old) { const [a, b] = old.split('-'); p.language = a; if (b && !p.script) p.script = b; }
    p.region = OLD_REGION[p.region] || p.region;
    p.variants.sort();
    return p;
  }
  const VALUE_ALIAS = { ca: { gregorian: 'gregory', 'ethiopic-amete-alem': 'ethioaa', islamicc: 'islamic-civil' }, ks: { primary: 'level1', tertiary: 'level3' } };
  function baseOf(p) {
    return [p.language, p.script, p.region].concat(p.variants).filter(Boolean).join('-');
  }
  function tagOf(p) {
    const ext = p.other.slice();
    if (p.u && (p.u.attrs.length || p.u.keys.size)) {
      let u = ['u'].concat(p.u.attrs);
      for (const k of [...p.u.keys.keys()].sort()) {
        let v = p.u.keys.get(k);
        v = (VALUE_ALIAS[k] && VALUE_ALIAS[k][v]) || v;
        u.push(k);
        if (v && v !== 'true') u.push(v);
      }
      ext.push(u.join('-'));
    }
    ext.sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0));
    return [baseOf(p)].concat(ext, p.x ? [p.x] : []).join('-');
  }

  // Subtags prováveis (UTS 35, "Add Likely Subtags").
  function likely(p) {
    const M = data().M, l = p.language, s = p.script, r = p.region;
    const full = (t, a) => {
      const q = t.split('-');
      return a ? { language: l, script: s || q[0], region: r || q[1] } : { language: l === 'und' ? q[0] : l, script: s || q[1], region: r || q[2] };
    };
    if (l !== 'und' && s && r) return { language: l, script: s, region: r };
    let m = r && M.get(l + '-' + r);
    if (m && !(s && m.split('-')[1] !== s)) return full(m);
    m = s && M.get(l + '-' + s);
    if (m) return full(m);
    m = M.get(l);
    if (m) return full(m, true);
    if (l === 'und' && !r && !s) return full('en-Latn-US');
    return null;
  }
  function maximize(p) {
    const m = likely(p);
    return m ? { ...p, ...m } : p;
  }
  function minimize(p) {
    const max = likely(p);
    if (!max) return p;
    const same = (q) => { const m = likely(q); return m && m.language === max.language && m.script === max.script && m.region === max.region; };
    for (const q of [{ script: '', region: '' }, { script: '', region: max.region }, { script: max.script, region: '' }]) {
      const c = { language: max.language, ...q };
      if (same(c)) return { ...p, ...c };
    }
    return { ...p, ...max };
  }

  function option(o, name, test) {
    let v = o[name];
    if (v === undefined) return undefined;
    v = String(v);
    if (!(typeof test === 'function' ? test(v) : test.test(v))) throw new RangeError('Invalid ' + name + ' : ' + v);
    return v;
  }
  const TYPE = /^[a-z0-9]{3,8}(-[a-z0-9]{3,8})*$/i;
  const one = (...l) => (v) => l.includes(v);
  const DAYS = ['sun', 'mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'];

  class Locale {
    #p;
    constructor(tag /* , opções */) {
      if (typeof tag !== 'string' && !isObject(tag)) throw new TypeError('First argument to Intl.Locale constructor can\'t be empty or missing');
      const p = parseTag(isObject(tag) && #p in tag ? tagOf(tag.#p) : String(tag));
      let o = arguments[1];
      if (o === undefined) o = create(null);
      else if (o === null) throw new TypeError('Cannot convert undefined or null to object');
      else o = Object(o);
      const language = option(o, 'language', /^([a-z]{2,3}|[a-z]{5,8})$/i);
      const script = option(o, 'script', /^[a-z]{4}$/i);
      const region = option(o, 'region', /^([a-z]{2}|\d{3})$/i);
      const variants = option(o, 'variants', (v) => {
        const l = lower(v).split('-');
        return new Set(l).size === l.length && l.every((x) => /^([a-z0-9]{5,8}|\d[a-z0-9]{3})$/.test(x));
      });
      if (language !== undefined) p.language = OLD_LANG[lower(language)] || lower(language);
      if (script !== undefined) p.script = title(script);
      if (region !== undefined) p.region = OLD_REGION[region.toUpperCase()] || region.toUpperCase();
      if (variants !== undefined) p.variants = lower(variants).split('-').sort();
      const set = (key, v) => {
        if (v === undefined) return;
        if (!p.u) p.u = { attrs: [], keys: new Map() };
        p.u.keys.set(key, lower(v));
      };
      set('ca', option(o, 'calendar', TYPE));
      set('co', option(o, 'collation', TYPE));
      let fw = o.firstDayOfWeek;
      if (fw !== undefined) {
        fw = String(fw);
        if (/^[0-7]$/.test(fw)) fw = DAYS[fw];
        if (!TYPE.test(fw)) throw new RangeError('Invalid firstDayOfWeek : ' + fw);
        set('fw', fw);
      }
      set('hc', option(o, 'hourCycle', one('h11', 'h12', 'h23', 'h24')));
      set('kf', option(o, 'caseFirst', one('upper', 'lower', 'false')));
      if (o.numeric !== undefined) set('kn', o.numeric ? 'true' : 'false');
      set('nu', option(o, 'numberingSystem', TYPE));
      this.#p = p;
      N.brand(this, tagOf(p));
    }
    static #make(p) { return new Locale(tagOf(p)); }
    static #u(l, k) {
      const u = l.#p.u;
      if (!u || !u.keys.has(k)) return undefined;
      const v = u.keys.get(k);
      return (VALUE_ALIAS[k] && VALUE_ALIAS[k][v]) || v;
    }
    toString() { return tagOf(this.#p); }
    maximize() { return Locale.#make(maximize(this.#p)); }
    minimize() { return Locale.#make(minimize(this.#p)); }
    get language() { return this.#p.language; }
    get script() { return this.#p.script || undefined; }
    get region() { return this.#p.region || undefined; }
    get variants() { return this.#p.variants.join('-') || undefined; }
    get baseName() { return baseOf(this.#p); }
    get calendar() { return Locale.#u(this, 'ca'); }
    get caseFirst() { return Locale.#u(this, 'kf'); }
    get collation() { return Locale.#u(this, 'co'); }
    get firstDayOfWeek() { return Locale.#u(this, 'fw'); }
    get hourCycle() { return Locale.#u(this, 'hc'); }
    get numeric() { const v = Locale.#u(this, 'kn'); return v === '' || v === 'true'; }
    get numberingSystem() { return Locale.#u(this, 'nu'); }
    static #region(l) { return l.#p.region || maximize(l.#p).region; }
    getCalendars() {
      const c = Locale.#u(this, 'ca');
      return c ? [c] : (data().K.get(Locale.#region(this)) || 'gregory').split(',');
    }
    getCollations() {
      const c = Locale.#u(this, 'co');
      if (c) return [c];
      return { zh: ['pinyin', 'emoji', 'eor', 'stroke', 'zhuyin'], de: ['emoji', 'eor', 'phonebk'], es: ['emoji', 'eor', 'trad'] }[this.#p.language] || ['emoji', 'eor'];
    }
    getHourCycles() {
      const c = Locale.#u(this, 'hc');
      return c ? [c] : (data().H.get(Locale.#region(this)) || 'h23').split(',');
    }
    getNumberingSystems() {
      const c = Locale.#u(this, 'nu'), l = this.#p.language, r = Locale.#region(this);
      if (c) return [c];
      if (l === 'ar') return [/^(AE|DZ|EH|LY|MA|TN)$/.test(r) ? 'latn' : 'arab'];
      return [{ fa: 'arabext', ps: 'arabext', bn: 'beng', mr: 'deva', ne: 'deva', my: 'mymr', dz: 'tibt', as: 'beng', ckb: 'arab' }[l] || 'latn'];
    }
    getTimeZones() {
      const r = this.#p.region;
      return r ? (data().Z.get(r) || '').split(',').filter(Boolean) : undefined;
    }
    getTextInfo() {
      const s = maximize(this.#p).script;
      return { direction: /^(Arab|Hebr|Thaa|Syrc|Nkoo|Adlm|Mand|Samr|Rohg)$/.test(s) ? 'rtl' : 'ltr' };
    }
    getWeekInfo() {
      const [first, weekend] = (data().W.get(Locale.#region(this)) || '1/67').split('/');
      const fw = Locale.#u(this, 'fw'), i = fw ? DAYS.lastIndexOf(fw) : -1;
      return { firstDay: i > 0 ? i : +first, weekend: weekend.split('').map(Number) };
    }
  }
  ctor(Locale, 'Locale', 1);
  tag(Locale.prototype, 'Intl.Locale');
  hidden(Intl, 'Locale', Locale);

  // Idioma dos textos: português ou inglês (os que o motor fala).
  const canonical = (l) => Intl.getCanonicalLocales(l);
  function textLocale(locales) {
    if (locales === undefined) locales = new Intl.NumberFormat().resolvedOptions().locale;
    for (const l of canonical(locales)) {
      const p = lower(l).split('-')[0];
      if (p === 'pt' || p === 'en') return [p === 'pt' ? 1 : 0, l === 'pt' ? 'pt-BR' : l === 'en' ? 'en-US' : l.replace(/-u-.*/, '')];
    }
    return [0, 'en-US'];
  }
  function choose(o, name, list, dflt) {
    const v = o[name];
    if (v === undefined) return dflt;
    const s = String(v);
    if (!list.includes(s)) throw new RangeError('Value ' + s + ' out of range for Intl options property ' + name);
    return s;
  }
  function supported(C) {
    add(C, { supportedLocalesOf(locales) { return Intl.NumberFormat.supportedLocalesOf(locales, arguments[1]); } });
  }

  const FIELDS = {
    era: ['era', 'era'], year: ['year', 'ano'], quarter: ['quarter', 'trimestre'], month: ['month', 'mês'], weekOfYear: ['week', 'semana'],
    weekday: ['day of the week', 'dia da semana'], day: ['day', 'dia'], dayPeriod: ['AM/PM', 'AM/PM'], hour: ['hour', 'hora'],
    minute: ['minute', 'minuto'], second: ['second', 'segundo'], timeZoneName: ['time zone', 'fuso horário']
  };
  const CALENDARS = {
    gregory: ['Gregorian Calendar', 'Calendário Gregoriano'], buddhist: ['Buddhist Calendar', 'Calendário Budista'], chinese: ['Chinese Calendar', 'Calendário Chinês'],
    coptic: ['Coptic Calendar', 'Calendário Copta'], hebrew: ['Hebrew Calendar', 'Calendário Hebraico'], indian: ['Indian National Calendar', 'Calendário Nacional Indiano'],
    japanese: ['Japanese Calendar', 'Calendário Japonês'], persian: ['Persian Calendar', 'Calendário Persa'], iso8601: ['Gregorian Calendar (Year First)', 'Calendário ISO-8601']
  };
  class DisplayNames {
    #o;
    #lang;
    constructor(locales, options) {
      const [lang, locale] = textLocale(locales);
      if (options === undefined) throw new TypeError('Cannot convert undefined or null to object');
      if (!isObject(options)) throw new TypeError(show(options) + ' is not an object');
      choose(options, 'localeMatcher', ['lookup', 'best fit']);
      const style = choose(options, 'style', ['narrow', 'short', 'long'], 'long');
      const type = choose(options, 'type', ['language', 'region', 'script', 'currency', 'calendar', 'dateTimeField']);
      if (type === undefined) throw new TypeError('Required option "type" must not be undefined');
      const fallback = choose(options, 'fallback', ['code', 'none'], 'code');
      const languageDisplay = choose(options, 'languageDisplay', ['dialect', 'standard'], 'dialect');
      this.#lang = lang;
      this.#o = { locale, style, type, fallback };
      if (type === 'language') this.#o.languageDisplay = languageDisplay;
    }
    of(code) {
      const { type, fallback, languageDisplay } = this.#o, i = this.#lang, t = data();
      code = String(code);
      const bad = () => new RangeError('Invalid argument to Intl.DisplayNames.prototype.of');
      let name;
      if (type === 'region') {
        if (!/^([a-z]{2}|\d{3})$/i.test(code)) throw bad();
        code = code.toUpperCase();
        name = t.R.get(code);
      } else if (type === 'script') {
        if (!/^[a-z]{4}$/i.test(code)) throw bad();
        code = title(code);
        name = t.S.get(code);
      } else if (type === 'currency') {
        if (!/^[a-z]{3}$/i.test(code)) throw bad();
        code = code.toUpperCase();
        name = t.C.get(code);
      } else if (type === 'calendar') {
        if (!TYPE.test(code)) throw bad();
        code = lower(code);
        name = CALENDARS[code];
      } else if (type === 'dateTimeField') {
        name = FIELDS[code];
        if (!name) throw bad();
      } else {
        let p;
        try { p = parseTag(code); } catch { throw bad(); }
        if (p.u || p.other.length || p.x) throw bad();
        code = baseOf(p);
        name = languageDisplay === 'dialect' && t.L.get(code);
        if (!name) {
          let base = t.L.get(p.language), rest = [p.region && (t.R.get(p.region) || [p.region, p.region])];
          const ls = languageDisplay === 'dialect' && p.script && t.L.get(p.language + '-' + p.script);
          if (ls) base = ls;
          else if (p.script) rest.unshift(t.S.get(p.script) || [p.script, p.script]);
          rest = rest.filter(Boolean).concat(p.variants.map((v) => [v.toUpperCase(), v.toUpperCase()]));
          if (base) name = [0, 1].map((k) => base[k] + (rest.length ? ' (' + rest.map((r) => r[k]).join(', ') + ')' : ''));
        }
      }
      return name ? name[i] : fallback === 'code' ? code : undefined;
    }
    resolvedOptions() { return { ...this.#o }; }
  }
  ctor(DisplayNames, 'DisplayNames', 2);
  tag(DisplayNames.prototype, 'Intl.DisplayNames');
  supported(DisplayNames);
  hidden(Intl, 'DisplayNames', DisplayNames);

  add(Intl, {
    supportedValuesOf(key) {
      const k = String(key), t = data();
      if (k === 'currency') return [...t.C.keys()].sort();
      if (!t.V.has(k)) throw new RangeError('Invalid key : ' + k);
      const list = t.V.get(k), known = k === 'timeZone' ? N.fusos() : undefined;
      if (!known) return list.slice();
      // Só os que `DateTimeFormat` aceita: a base do sistema pode ser mais
      // antiga que a lista.
      const has = new Set(known);
      return list.filter((z) => z === 'UTC' || has.has(z));
    }
  });

  // --------------------------------------------------- DurationFormat
  const UNITS = ['years', 'months', 'weeks', 'days', 'hours', 'minutes', 'seconds', 'milliseconds', 'microseconds', 'nanoseconds'];
  function durationOf(d) {
    if (typeof d === 'string') throw new RangeError('Invalid duration: ' + d);
    if (!isObject(d)) throw new TypeError(show(d) + ' is not an object');
    const out = {};
    let any = false, sign = 0;
    for (const u of UNITS.slice().sort()) {
      const v = d[u];
      if (v === undefined) { out[u] = 0; continue; }
      any = true;
      const n = +v;
      if (!Number.isInteger(n)) throw new RangeError('Invalid duration value ' + show(v));
      if (n && sign && Math.sign(n) !== sign) throw new RangeError('Invalid duration: mixed signs');
      sign = Math.sign(n) || sign;
      out[u] = n + 0;
    }
    if (!any) throw new TypeError('Invalid duration');
    return [out, sign];
  }
  class DurationFormat {
    #o;
    constructor(/* locales, opções */) {
      const [, locale] = textLocale(arguments[0]);
      const o = arguments[1] === undefined ? create(null) : arguments[1];
      if (!isObject(o)) throw new TypeError(show(o) + ' is not an object');
      const r = this.#o = { locale, numberingSystem: 'latn' };
      r.style = choose(o, 'style', ['long', 'short', 'narrow', 'digital'], 'short');
      let prev = '';
      for (const u of UNITS) {
        const i = UNITS.indexOf(u), clock = i >= 4 && i <= 6, sub = i > 6;
        const styles = i < 4 ? ['long', 'short', 'narrow'] : clock ? ['long', 'short', 'narrow', 'numeric', '2-digit'] : ['long', 'short', 'narrow', 'numeric'];
        let s = choose(o, u, styles), display = 'always';
        if (s === undefined) {
          if (r.style === 'digital') {
            if (i < 4) { s = 'short'; display = 'auto'; } else { s = 'numeric'; if (sub) display = 'auto'; }
          } else {
            display = 'auto';
            s = /^(numeric|2-digit|fractional)$/.test(prev) ? 'numeric' : r.style;
          }
        }
        if (/^(numeric|2-digit|fractional)$/.test(prev)) {
          if (!/^(numeric|2-digit)$/.test(s)) throw new RangeError('Invalid option ' + u + ': ' + s);
          if (u === 'minutes' || u === 'seconds') s = '2-digit';
        }
        r[u] = s;
        r[u + 'Display'] = choose(o, u + 'Display', ['auto', 'always'], sub && s === 'numeric' && r.style !== 'digital' ? 'auto' : display);
        prev = s;
      }
      const f = o.fractionalDigits;
      if (f !== undefined) {
        if (!(f >= 0 && f <= 9)) throw new RangeError('fractionalDigits value is out of range.');
        r.fractionalDigits = Math.floor(f);
      }
    }
    static #parts(o, d) {
      const [v, sign] = durationOf(d), groups = [];
      let neg = sign < 0, clock = null;
      for (let i = 0; i < UNITS.length; i++) {
        const u = UNITS[i], style = o[u], opts = {};
        let n = v[u], last = false;
        // Frações de segundo em forma numérica entram no segundo.
        if (i >= 6 && i < 9 && o[UNITS[i + 1]] === 'numeric') {
          for (let k = i + 1, div = 1000; k < 10; k++, div *= 1000) n += v[UNITS[k]] / div;
          opts.minimumFractionDigits = o.fractionalDigits === undefined ? 0 : o.fractionalDigits;
          opts.maximumFractionDigits = o.fractionalDigits === undefined ? 9 : o.fractionalDigits;
          opts.roundingMode = 'trunc';
          last = true;
        }
        const numeric = style === 'numeric' || style === '2-digit';
        const need = u === 'minutes' && clock && (o.secondsDisplay === 'always' || v.seconds || v.milliseconds || v.microseconds || v.nanoseconds);
        if (n || o[u + 'Display'] === 'always' || need) {
          if (neg) { n = n === 0 ? -0 : n; neg = false; } else opts.signDisplay = 'never';
          if (numeric) {
            if (style === '2-digit') opts.minimumIntegerDigits = 2;
            opts.useGrouping = false;
          } else Object.assign(opts, { style: 'unit', unit: u.slice(0, -1), unitDisplay: style });
          const p = new Intl.NumberFormat(o.locale, opts).formatToParts(n).map((x) => ({ type: x.type, value: x.value, unit: u.slice(0, -1) }));
          if (numeric && clock) clock.push({ type: 'literal', value: ':' }, ...p);
          else { groups.push(p); clock = numeric ? p : null; }
        }
        if (last) break;
      }
      const lf = new Intl.ListFormat(o.locale, { type: 'unit', style: o.style === 'digital' ? 'short' : o.style });
      const out = [];
      let k = 0;
      for (const p of lf.formatToParts(groups.map((g) => g.map((x) => x.value).join('')))) {
        if (p.type === 'element') out.push(...groups[k++]); else out.push({ type: 'literal', value: p.value });
      }
      return out;
    }
    format(duration) { return DurationFormat.#parts(this.#o, duration).map((p) => p.value).join(''); }
    formatToParts(duration) { return DurationFormat.#parts(this.#o, duration); }
    resolvedOptions() { return { ...this.#o }; }
  }
  ctor(DurationFormat, 'DurationFormat', 0);
  tag(DurationFormat.prototype, 'Intl.DurationFormat');
  supported(DurationFormat);

  // ------------------------------------------- intervalos e em partes
  const rangeArg = (v) => {
    if (v === undefined) throw new TypeError('start or end is undefined');
    if (typeof v !== 'bigint') { v = +v; if (v !== v) throw new RangeError('Invalid argument: NaN'); }
    return v;
  };
  const src = (l, source) => l.map((p) => ({ type: p.type, value: p.value, source }));
  const text = (l) => l.map((p) => p.value).join('');
  const nf = Intl.NumberFormat.prototype;
  function numberRange(f, a, b) {
    a = rangeArg(a);
    b = rangeArg(b);
    const x = f.formatToParts(a), y = f.formatToParts(b);
    if (text(x) === text(y)) return [{ type: 'approximatelySign', value: '~', source: 'shared' }].concat(src(x, 'shared'));
    // Símbolo comum no começo (`US$ 3 – 5`) ou no fim (`3–5 kg`).
    const pre = [], post = [];
    const loose = (p) => /^(currency|unit|percentSign|compact|literal)$/.test(p.type);
    while (x.length > 1 && y.length > 1 && loose(x[x.length - 1]) && x[x.length - 1].value === y[y.length - 1].value) { post.unshift(x.pop()); y.pop(); }
    if (!post.length) while (x.length > 1 && y.length > 1 && loose(x[0]) && x[0].value === y[0].value) { pre.push(x.shift()); y.shift(); }
    const spaced = !post.length && (pre.length > 0 || f.resolvedOptions().style === 'currency');
    const sep = spaced || a < 0 || b < 0 ? ' – ' : '–';
    return src(pre, 'shared').concat(src(x, 'startRange'), [{ type: 'literal', value: sep, source: 'shared' }], src(y, 'endRange'), src(post, 'shared'));
  }
  add(nf, {
    formatRange(start, end) { return text(numberRange(this, start, end)); },
    formatRangeToParts(start, end) { return numberRange(this, start, end); }
  });
  add(Intl.DateTimeFormat.prototype, {
    formatRangeToParts(startDate, endDate) {
      const all = this.formatRange(startDate, endDate), a = this.formatToParts(startDate), b = this.formatToParts(endDate);
      if (text(a) === text(b)) return src(a, 'shared');
      const ta = text(a), tb = text(b);
      if (all.startsWith(ta) && all.endsWith(tb)) return src(a, 'startRange').concat([{ type: 'literal', value: all.slice(ta.length, all.length - tb.length), source: 'shared' }], src(b, 'endRange'));
      return [{ type: 'literal', value: all, source: 'shared' }];
    }
  });
  add(Intl.ListFormat.prototype, {
    formatToParts(list) {
      const items = [...list];
      for (const x of items) if (typeof x !== 'string') throw new TypeError('Iterable yielded ' + show(x) + ' which is not a string');
      // Marcadores no lugar dos itens: o texto entre eles é literal.
      const parts = [];
      const t = this.format(items.map(() => '\u0001'));
      let i = 0;
      for (const s of t.split(/(\u0001)/)) {
        if (s === '\u0001') parts.push({ type: 'element', value: items[i++] });
        else if (s) parts.push({ type: 'literal', value: s });
      }
      return parts;
    }
  });
  add(Intl.PluralRules.prototype, {
    selectRange(start, end) {
      const a = rangeArg(start), b = rangeArg(end), y = this.select(b);
      this.select(a);
      return this.resolvedOptions().locale.startsWith('pt') && +a === 0 && +b === 1 ? 'one' : y;
    }
  });
  hidden(Intl, 'DurationFormat', DurationFormat);
})
