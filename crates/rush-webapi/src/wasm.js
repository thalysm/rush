// API JS do WebAssembly: as classes e as funções do namespace
// `WebAssembly`. O trabalho (compilar, instanciar, executar) é do
// rush-wasm, pelas nativas de crates/rush-webapi/src/wasm.rs.
//
// W: nativas; G: o objeto global (janela ou worker).
(function (W, G) {
  'use strict';

  function def(o, k, v) {
    Object.defineProperty(o, k, { value: v, writable: true, configurable: true, enumerable: false });
  }
  function tag(o, name) {
    if (typeof Symbol === 'function' && Symbol.toStringTag) {
      Object.defineProperty(o, Symbol.toStringTag, { value: name, configurable: true });
    }
  }
  function isObj(v) {
    return (typeof v === 'object' && v !== null) || typeof v === 'function';
  }
  function must(v, kind, what) {
    if (W.kind(v) !== kind) throw new TypeError('Receiver is not a WebAssembly.' + what);
  }

  // [EnforceRange] unsigned long.
  function u32(v, what) {
    var n = Number(v);
    if (n !== n || n === Infinity || n === -Infinity) throw new TypeError(what + ' must be convertible to a valid number');
    n = n < 0 ? Math.ceil(n) : Math.floor(n);
    if (n < 0 || n > 4294967295) throw new TypeError(what + ' must be in the unsigned long range');
    return n;
  }
  function descInitial(d, what) {
    var ini = d.initial;
    var min = d.minimum;
    if (ini !== undefined && min !== undefined) {
      throw new TypeError(what + "(): The properties 'initial' and 'minimum' are not allowed at the same time");
    }
    if (ini === undefined) ini = min;
    if (ini === undefined) throw new TypeError(what + "(): Property 'initial' is required");
    return u32(ini, what + "(): Property 'initial'");
  }

  var K_MODULE = 0, K_INSTANCE = 1, K_MEMORY = 2, K_TABLE = 3, K_GLOBAL = 4, K_TAG = 5, K_EXCEPTION = 6;

  // ------------------------------------------------------------ erros

  function errClass(name) {
    var C = class extends Error {
      constructor(message) {
        super(message);
      }
    };
    Object.defineProperty(C, 'name', { value: name, configurable: true });
    def(C.prototype, 'name', name);
    return C;
  }
  var CompileError = errClass('CompileError');
  var LinkError = errClass('LinkError');
  var RuntimeError = errClass('RuntimeError');

  // ------------------------------------------------------------ classes

  class Module {
    constructor(bytes) {
      if (new.target === undefined) throw new TypeError("WebAssembly.Module must be invoked with 'new'");
      return W.compile(bytes, new.target.prototype);
    }
    static imports(m) {
      if (W.kind(m) !== K_MODULE) throw new TypeError('WebAssembly.Module.imports(): Argument 0 must be a WebAssembly.Module');
      return W.imports(m);
    }
    static exports(m) {
      if (W.kind(m) !== K_MODULE) throw new TypeError('WebAssembly.Module.exports(): Argument 0 must be a WebAssembly.Module');
      return W.exports(m);
    }
    static customSections(m, name) {
      if (W.kind(m) !== K_MODULE) throw new TypeError('WebAssembly.Module.customSections(): Argument 0 must be a WebAssembly.Module');
      if (name === undefined) throw new TypeError('WebAssembly.Module.customSections(): Argument 1 is required');
      return W.customSections(m, String(name));
    }
  }
  tag(Module.prototype, 'WebAssembly.Module');

  // Lê do objeto de imports o valor de cada import do módulo.
  function readImports(module, importObject) {
    var ims = W.imports(module);
    if (importObject !== undefined && !isObj(importObject)) {
      throw new TypeError('WebAssembly.Instance(): Argument 1 must be an object');
    }
    if (ims.length > 0 && importObject === undefined) {
      throw new TypeError('WebAssembly.Instance(): Imports argument must be present and must be an object');
    }
    var vals = [];
    for (var i = 0; i < ims.length; i++) {
      var im = ims[i];
      var o = importObject[im.module];
      if (!isObj(o)) {
        throw new TypeError('WebAssembly.Instance(): Import #' + i + ' "' + im.module + '": module is not an object or function');
      }
      vals.push(o[im.name]);
    }
    return vals;
  }

  class Instance {
    constructor(module, importObject) {
      if (new.target === undefined) throw new TypeError("WebAssembly.Instance must be invoked with 'new'");
      if (W.kind(module) !== K_MODULE) throw new TypeError('WebAssembly.Instance(): Argument 0 must be a WebAssembly.Module');
      var vals = readImports(module, importObject);
      return W.instantiate(module, vals, new.target.prototype);
    }
    get exports() {
      must(this, K_INSTANCE, 'Instance');
      var e = W.instExports(this);
      if (!Object.isFrozen(e)) Object.freeze(e);
      return e;
    }
  }
  tag(Instance.prototype, 'WebAssembly.Instance');

  class Memory {
    constructor(desc) {
      if (new.target === undefined) throw new TypeError("WebAssembly.Memory must be invoked with 'new'");
      if (!isObj(desc)) throw new TypeError('WebAssembly.Memory(): Argument 0 must be a memory descriptor');
      var ini = descInitial(desc, 'WebAssembly.Memory');
      var max = desc.maximum;
      if (max !== undefined) max = u32(max, "WebAssembly.Memory(): Property 'maximum'");
      if (desc.shared) throw new TypeError('WebAssembly.Memory(): shared memory is not supported');
      return W.memNew(ini, max, new.target.prototype);
    }
    get buffer() {
      must(this, K_MEMORY, 'Memory');
      return W.memBuffer(this);
    }
    grow(delta) {
      must(this, K_MEMORY, 'Memory');
      return W.memGrow(this, u32(delta, 'WebAssembly.Memory.grow(): Argument 0'));
    }
  }
  tag(Memory.prototype, 'WebAssembly.Memory');

  class Table {
    constructor(desc, value) {
      if (new.target === undefined) throw new TypeError("WebAssembly.Table must be invoked with 'new'");
      if (!isObj(desc)) throw new TypeError('WebAssembly.Table(): Argument 0 must be a table descriptor');
      var el = String(desc.element);
      var ini = descInitial(desc, 'WebAssembly.Table');
      var max = desc.maximum;
      if (max !== undefined) max = u32(max, "WebAssembly.Table(): Property 'maximum'");
      return W.tableNew(el, ini, max, value, arguments.length > 1, new.target.prototype);
    }
    get length() {
      must(this, K_TABLE, 'Table');
      return W.tableLength(this);
    }
    get(i) {
      must(this, K_TABLE, 'Table');
      return W.tableGet(this, u32(i, 'WebAssembly.Table.get(): Argument 0'));
    }
    set(i, v) {
      must(this, K_TABLE, 'Table');
      W.tableSet(this, u32(i, 'WebAssembly.Table.set(): Argument 0'), v, arguments.length > 1);
    }
    grow(d, v) {
      must(this, K_TABLE, 'Table');
      return W.tableGrow(this, u32(d, 'WebAssembly.Table.grow(): Argument 0'), v, arguments.length > 1);
    }
  }
  tag(Table.prototype, 'WebAssembly.Table');

  class Global {
    constructor(desc, v) {
      if (new.target === undefined) throw new TypeError("WebAssembly.Global must be invoked with 'new'");
      if (!isObj(desc)) throw new TypeError('WebAssembly.Global(): Argument 0 must be a global descriptor');
      var mutable = !!desc.mutable;
      var ty = String(desc.value);
      return W.globalNew(ty, mutable, v, arguments.length > 1, new.target.prototype);
    }
    get value() {
      must(this, K_GLOBAL, 'Global');
      return W.globalGet(this);
    }
    set value(v) {
      must(this, K_GLOBAL, 'Global');
      if (arguments.length < 1) throw new TypeError('WebAssembly.Global.value setter: argument required');
      W.globalSet(this, v);
    }
    valueOf() {
      must(this, K_GLOBAL, 'Global');
      return W.globalGet(this);
    }
  }
  tag(Global.prototype, 'WebAssembly.Global');

  class Tag {
    constructor(type) {
      if (new.target === undefined) throw new TypeError("WebAssembly.Tag must be invoked with 'new'");
      if (!isObj(type)) throw new TypeError('WebAssembly.Tag(): Argument 0 must be a tag type');
      var ps = type.parameters;
      if (!isObj(ps)) throw new TypeError("WebAssembly.Tag(): Argument 0 must be a tag type with 'parameters'");
      return W.tagNew(Array.from(ps, String), new.target.prototype);
    }
  }
  tag(Tag.prototype, 'WebAssembly.Tag');

  class Exception {
    constructor(t, payload, options) {
      if (new.target === undefined) throw new TypeError("WebAssembly.Exception must be invoked with 'new'");
      if (W.kind(t) !== K_TAG) throw new TypeError('WebAssembly.Exception(): Argument 0 must be a WebAssembly tag');
      if (!isObj(payload)) throw new TypeError('WebAssembly.Exception(): Argument 1 must be an iterable object');
      var e = W.exnNew(t, Array.from(payload), new.target.prototype);
      if (isObj(options) && options.traceStack) {
        def(e, 'stack', String(new Error().stack || ''));
      }
      return e;
    }
    getArg(t, i) {
      must(this, K_EXCEPTION, 'Exception');
      return W.exnGetArg(this, t, i);
    }
    is(t) {
      must(this, K_EXCEPTION, 'Exception');
      return W.exnIs(this, t);
    }
  }
  tag(Exception.prototype, 'WebAssembly.Exception');

  W.setup(CompileError, LinkError, RuntimeError, [
    Module.prototype, Instance.prototype, Memory.prototype, Table.prototype,
    Global.prototype, Tag.prototype, Exception.prototype
  ]);

  // ------------------------------------------------------------ funções

  function compile(bytes) {
    // Os bytes são copiados já (mudanças depois da chamada não contam).
    var m;
    try {
      m = new Module(bytes);
    } catch (e) {
      return Promise.reject(e);
    }
    return Promise.resolve(m);
  }

  function instantiate(src, importObject) {
    if (W.kind(src) === K_MODULE) {
      return Promise.resolve().then(function () {
        return new Instance(src, importObject);
      });
    }
    return compile(src).then(function (m) {
      return { module: m, instance: new Instance(m, importObject) };
    });
  }

  // Bytes de uma `Response` de `fetch` com o tipo `application/wasm`.
  function responseBytes(source) {
    return Promise.resolve(source).then(function (r) {
      var isResp = typeof G.Response === 'function' ? r instanceof G.Response : isObj(r) && typeof r.arrayBuffer === 'function';
      if (!isResp) throw new TypeError('WebAssembly.compileStreaming(): Argument 0 must be a Response or a Promise of one');
      if (r.ok === false) throw new TypeError('WebAssembly.compileStreaming(): HTTP status code is not ok');
      var ct = r.headers && typeof r.headers.get === 'function' ? r.headers.get('Content-Type') : null;
      var mime = ct ? String(ct).split(';')[0].trim().toLowerCase() : '';
      if (mime !== 'application/wasm') {
        throw new TypeError("WebAssembly.compileStreaming(): Incorrect response MIME type. Expected 'application/wasm'.");
      }
      if (r.bodyUsed) throw new TypeError('WebAssembly.compileStreaming(): Response body has already been used');
      return r.arrayBuffer();
    });
  }

  var WA = {};
  def(WA, 'Module', Module);
  def(WA, 'Instance', Instance);
  def(WA, 'Memory', Memory);
  def(WA, 'Table', Table);
  def(WA, 'Global', Global);
  def(WA, 'Tag', Tag);
  def(WA, 'Exception', Exception);
  def(WA, 'CompileError', CompileError);
  def(WA, 'LinkError', LinkError);
  def(WA, 'RuntimeError', RuntimeError);
  def(WA, 'validate', function validate(bytes) {
    return W.validate(bytes);
  });
  def(WA, 'compile', function compile_(bytes) {
    return compile(bytes);
  });
  def(WA, 'instantiate', function instantiate_(src, importObject) {
    return instantiate(src, importObject);
  });
  def(WA, 'compileStreaming', function compileStreaming(source) {
    return responseBytes(source).then(compile);
  });
  def(WA, 'instantiateStreaming', function instantiateStreaming(source, importObject) {
    return responseBytes(source).then(function (b) {
      return instantiate(b, importObject);
    });
  });
  tag(WA, 'WebAssembly');
  def(G, 'WebAssembly', WA);
});
