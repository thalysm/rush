  // ----------------------------------------------------------- WebGL 1 e 2 (ADR 0013)
  // As chamadas sem retorno vão para uma fila de números (`[op, n, args...]`)
  // que atravessa para o Rust junto com a próxima chamada que precisa de
  // resposta, de dados ou que desenha. O estado e a validação ficam no
  // `rush-webgl`; aqui só a forma da API (sobrecargas, objetos, eventos).
  var GL = null;
  function glInit() {
    if (GL) return GL;
    var names = N.glOps(), op = {};
    for (var i = 0; i < names.length; i++) op[names[i]] = i;
    GL = { op: op };
    function put(target, list) {
      for (var j = 0; j < list.length; j += 2) {
        Object.defineProperty(target, list[j], { value: list[j + 1], enumerable: true });
      }
    }
    var k1 = N.glConstants(1), k2 = N.glConstants(2);
    put(WebGLRenderingContext.prototype, k1);
    put(WebGLRenderingContext, k1);
    put(WebGL2RenderingContext.prototype, k1);
    put(WebGL2RenderingContext.prototype, k2);
    put(WebGL2RenderingContext, k1);
    put(WebGL2RenderingContext, k2);
    return GL;
  }

  function illegal() { throw new TypeError('Illegal constructor'); }
  function glClass(name, base) {
    var C = function () { illegal(); };
    if (base) C.prototype = Object.create(base.prototype, { constructor: { value: C, writable: true, configurable: true } });
    Object.defineProperty(C, 'name', { value: name });
    G[name] = C;
    return C;
  }
  var WebGLObject = glClass('WebGLObject');
  getter(WebGLObject.prototype, 'label', function () { return this._label || ''; }, function (v) { def(this, '_label', String(v)); });
  var WebGLBuffer = glClass('WebGLBuffer', WebGLObject);
  var WebGLFramebuffer = glClass('WebGLFramebuffer', WebGLObject);
  var WebGLProgram = glClass('WebGLProgram', WebGLObject);
  var WebGLRenderbuffer = glClass('WebGLRenderbuffer', WebGLObject);
  var WebGLShader = glClass('WebGLShader', WebGLObject);
  var WebGLTexture = glClass('WebGLTexture', WebGLObject);
  var WebGLQuery = glClass('WebGLQuery', WebGLObject);
  var WebGLSampler = glClass('WebGLSampler', WebGLObject);
  var WebGLSync = glClass('WebGLSync', WebGLObject);
  var WebGLTransformFeedback = glClass('WebGLTransformFeedback', WebGLObject);
  var WebGLVertexArrayObject = glClass('WebGLVertexArrayObject', WebGLObject);
  var WebGLVertexArrayObjectOES = function () { illegal(); };
  WebGLVertexArrayObjectOES.prototype = Object.create(WebGLObject.prototype);
  var WebGLUniformLocation = glClass('WebGLUniformLocation');
  var WebGLActiveInfo = glClass('WebGLActiveInfo');
  var WebGLShaderPrecisionFormat = glClass('WebGLShaderPrecisionFormat');
  var WebGLRenderingContext = glClass('WebGLRenderingContext');
  var WebGL2RenderingContext = glClass('WebGL2RenderingContext');

  function WebGLContextEvent(type, init) {
    var e = new Event(type, init);
    def(e, 'statusMessage', init && init.statusMessage !== undefined ? String(init.statusMessage) : '');
    Object.setPrototypeOf(e, WebGLContextEvent.prototype);
    return e;
  }
  WebGLContextEvent.prototype = Object.create(Event.prototype, { constructor: { value: WebGLContextEvent, writable: true, configurable: true } });
  G.WebGLContextEvent = WebGLContextEvent;

  function mk(C, c, id) {
    var o = Object.create(C.prototype);
    def(o, '_c', c);
    def(o, '_i', id);
    c._objs[id] = o;
    return o;
  }
  // Objeto WebGL → id (0 para null; um id inexistente se for de outro contexto).
  function oid(c, x, C) {
    if (x === null || x === undefined) return 0;
    if (typeof x !== 'object' || !(x instanceof C)) throw new TypeError('argumento não é um ' + C.name);
    return x._c === c ? x._i : 4294967295;
  }
  function vk(v) {
    if (v instanceof Uint8Array) return 2;
    if (v instanceof Uint8ClampedArray) return 3;
    if (v instanceof Int8Array) return 1;
    if (v instanceof Int16Array) return 4;
    if (v instanceof Uint16Array) return 5;
    if (v instanceof Int32Array) return 6;
    if (v instanceof Uint32Array) return 7;
    if (v instanceof Float32Array) return 8;
    if (v instanceof Float64Array) return 9;
    return 0;
  }
  function jsErr(c, e) { if (c._e.indexOf(e) < 0) c._e.push(e); }

  // Fila sem retorno.
  function q(c, name) {
    if (c._lost) return;
    var a = c._q;
    a.push(GL.op[name], arguments.length - 2);
    for (var i = 2; i < arguments.length; i++) a.push(+arguments[i]);
    if (a.length > 16384) call(c, -1);
  }
  // Chamada com resposta (descarrega a fila antes).
  function call(c, name) {
    if (c._lost) return null;
    var args = [c._n, c._q, typeof name === 'number' ? name : GL.op[name]];
    for (var i = 2; i < arguments.length; i++) args.push(arguments[i]);
    c._q = [];
    return conv(c, N.gl.apply(null, args));
  }
  function conv(c, r) {
    if (!Array.isArray(r)) return r;
    var v = r.slice(1);
    switch (r[0]) {
      case 'f32': return new Float32Array(v);
      case 'i32': return new Int32Array(v);
      case 'u32': return new Uint32Array(v);
      case 'bool': case 'num': return v;
      case 'obj': return c._objs[v[0]] || null;
      case 'objs': return v.map(function (id) { return c._objs[id]; }).filter(Boolean);
      case 'info': {
        var ai = Object.create(WebGLActiveInfo.prototype);
        def(ai, 'name', v[0]); def(ai, 'size', v[1]); def(ai, 'type', v[2]);
        return ai;
      }
      case 'prec': {
        var pf = Object.create(WebGLShaderPrecisionFormat.prototype);
        def(pf, 'rangeMin', v[0]); def(pf, 'rangeMax', v[1]); def(pf, 'precision', v[2]);
        return pf;
      }
      default: return r;
    }
  }
  // Fonte de textura: vista, número (PBO), null ou objeto do DOM descrito.
  function texSrc(x, off) {
    if (x === null || x === undefined) return null;
    if (typeof x === 'number') return x;
    if (ArrayBuffer.isView(x)) return off ? x.subarray(off) : x;
    if (x instanceof ArrayBuffer) return new Uint8Array(x);
    if (x._bmp && x._bmp !== 1) return ['canvas', N.nodeId(x._bmp)];
    var tag = String(x.tagName || '').toUpperCase();
    if (tag === 'IMG') {
      var src = x.getAttribute('src') || '';
      if (src.indexOf('blob:') === 0 && blobUrls[src]) return ['bytes', blobUrls[src]._b];
      return ['img', N.nodeId(x)];
    }
    if (tag === 'CANVAS') return ['canvas', N.nodeId(x)];
    if (tag === 'VIDEO') return ['video', N.nodeId(x)];
    if (x._canvas && String(x._canvas.tagName || '').toUpperCase() === 'CANVAS') return ['canvas', N.nodeId(x._canvas)];
    if (x.data && typeof x.width === 'number') return ['data', x.width, x.height, x.data];
    throw new TypeError('fonte de textura não suportada');
  }
  function isDomSrc(x) {
    return x !== null && typeof x === 'object' && !ArrayBuffer.isView(x) && !(x instanceof ArrayBuffer);
  }

  function uni(c, loc, kind, cols, rows, isv, transpose, vals, off, len) {
    if (loc === null || loc === undefined || c._lost) return;
    if (!(loc instanceof WebGLUniformLocation)) throw new TypeError('argumento não é um WebGLUniformLocation');
    var pid = loc._p._c === c ? loc._p._i : 4294967295;
    var a = c._q;
    var n = cols * rows;
    if (isv) {
      if (vals === null || typeof vals !== 'object' || typeof vals.length !== 'number') throw new TypeError('valores de uniform inválidos');
      var start = off >>> 0, end = len ? start + (len >>> 0) : vals.length;
      if (end > vals.length || start > vals.length) { jsErr(c, 0x0501); return; }
      a.push(GL.op.uniform, 7 + (end - start), pid, loc._l, kind, cols, rows, 1, transpose ? 1 : 0);
      for (var i = start; i < end; i++) a.push(+vals[i]);
    } else {
      a.push(GL.op.uniform, 7 + n, pid, loc._l, kind, cols, rows, 0, 0);
      for (var j = 0; j < n; j++) a.push(+vals[j]);
    }
    if (a.length > 16384) call(c, -1);
  }

  function ctxAttrs(a) {
    a = a || {};
    function b(k, d) { return a[k] === undefined ? d : !!a[k]; }
    return {
      alpha: b('alpha', true), depth: b('depth', true), stencil: b('stencil', false),
      antialias: false, premultipliedAlpha: b('premultipliedAlpha', true),
      preserveDrawingBuffer: b('preserveDrawingBuffer', false),
      powerPreference: a.powerPreference === undefined ? 'default' : String(a.powerPreference),
      failIfMajorPerformanceCaveat: false, desynchronized: false, xrCompatible: false
    };
  }

  function webglContext(canvas, kind, attrs) {
    var v = kind === 'webgl2' ? 2 : 1;
    if (canvas.__ctxgl) return canvas.__ctxgl._v === v ? canvas.__ctxgl : null;
    // Rasterização por software é uma ressalva de desempenho (honesto).
    if (attrs && attrs.failIfMajorPerformanceCaveat) return null;
    glInit();
    var at = ctxAttrs(attrs);
    var c = Object.create((v === 2 ? WebGL2RenderingContext : WebGLRenderingContext).prototype);
    def(c, 'canvas', canvas);
    def(c, '_n', N.nodeId(canvas));
    def(c, '_v', v);
    def(c, '_a', at);
    c._q = [];
    c._e = [];
    c._objs = {};
    c._exts = {};
    c._lost = false;
    c._lostErr = false;
    c.drawingBufferColorSpace = 'srgb';
    c.unpackColorSpace = 'srgb';
    if (!N.glCreate(c._n, v, at.alpha, at.depth, at.stencil, at.antialias, at.premultipliedAlpha, at.preserveDrawingBuffer)) return null;
    def(canvas, '__ctxgl', c);
    return c;
  }

  var P = {};
  function copyProps(src, dst) {
    var ks = Object.getOwnPropertyNames(src);
    for (var i = 0; i < ks.length; i++) Object.defineProperty(dst, ks[i], Object.getOwnPropertyDescriptor(src, ks[i]));
  }
  // `conv` transforma 'obj' em objeto existente; para criar usa o id cru.
  function create(C, op) {
    return function () {
      if (this._lost) return null;
      var c = this, args = [c._n, c._q, GL.op[op]];
      for (var i = 0; i < arguments.length; i++) args.push(arguments[i]);
      c._q = [];
      var r = N.gl.apply(null, args);
      return Array.isArray(r) && r[0] === 'obj' ? mk(C, c, r[1]) : null;
    };
  }
  function del(C, op) { return function (x) { if (x === null || x === undefined) return; q(this, op, oid(this, x, C)); }; }
  function is(C, op) {
    return function (x) {
      if (this._lost || x === null || x === undefined) return false;
      if (!(x instanceof C) || x._c !== this) return false;
      return !!call(this, op, x._i);
    };
  }
  methods(P, {
    getContextAttributes: function () { if (this._lost) return null; var o = {}; for (var k in this._a) o[k] = this._a[k]; return o; },
    isContextLost: function () { return this._lost; },
    getSupportedExtensions: function () { return this._lost ? null : N.glExtensions(this._n).slice(); },
    getExtension: function (name) {
      if (this._lost) return null;
      name = String(name);
      var list = N.glExtensions(this._n), real = null;
      for (var i = 0; i < list.length; i++) if (list[i].toLowerCase() === name.toLowerCase()) real = list[i];
      if (!real) return null;
      if (this._exts[real]) return this._exts[real];
      call(this, 'enableExtension', real);
      return (this._exts[real] = makeExt(this, real));
    },
    activeTexture: function (t) { q(this, 'activeTexture', t); },
    attachShader: function (p, s) { q(this, 'attachShader', oid(this, p, WebGLProgram), oid(this, s, WebGLShader)); },
    bindAttribLocation: function (p, i, name) { call(this, 'bindAttribLocation', oid(this, p, WebGLProgram), +i, String(name)); },
    bindBuffer: function (t, b) { q(this, 'bindBuffer', t, oid(this, b, WebGLBuffer)); },
    bindFramebuffer: function (t, b) { q(this, 'bindFramebuffer', t, oid(this, b, WebGLFramebuffer)); },
    bindRenderbuffer: function (t, b) { q(this, 'bindRenderbuffer', t, oid(this, b, WebGLRenderbuffer)); },
    bindTexture: function (t, b) { q(this, 'bindTexture', t, oid(this, b, WebGLTexture)); },
    blendColor: function (r, g, b, a) { q(this, 'blendColor', r, g, b, a); },
    blendEquation: function (m) { q(this, 'blendEquation', m); },
    blendEquationSeparate: function (a, b) { q(this, 'blendEquationSeparate', a, b); },
    blendFunc: function (a, b) { q(this, 'blendFunc', a, b); },
    blendFuncSeparate: function (a, b, c, d) { q(this, 'blendFuncSeparate', a, b, c, d); },
    bufferData: function (t, data, usage, off, len) {
      if (typeof data === 'number') { call(this, 'bufferData', +t, data, +usage); return; }
      if (data !== null && data !== undefined && ArrayBuffer.isView(data) && (off || len)) {
        var o = off >>> 0;
        if (o > data.length || (len && o + (len >>> 0) > data.length)) { jsErr(this, 0x0501); return; }
        data = data.subarray(o, len ? o + (len >>> 0) : undefined);
      }
      call(this, 'bufferData', +t, data === undefined ? null : data, +usage);
    },
    bufferSubData: function (t, offset, data, off, len) {
      if (data === null || data === undefined) { jsErr(this, 0x0501); return; }
      if (ArrayBuffer.isView(data) && (off || len)) {
        var o = off >>> 0;
        if (o > data.length || (len && o + (len >>> 0) > data.length)) { jsErr(this, 0x0501); return; }
        data = data.subarray(o, len ? o + (len >>> 0) : undefined);
      }
      call(this, 'bufferSubData', +t, +offset, data);
    },
    checkFramebufferStatus: function (t) { return this._lost ? 0x8CDD : call(this, 'checkFramebufferStatus', +t); },
    clear: function (m) { call(this, 'clear', +m); },
    clearColor: function (r, g, b, a) { q(this, 'clearColor', r, g, b, a); },
    clearDepth: function (d) { q(this, 'clearDepth', d); },
    clearStencil: function (s) { q(this, 'clearStencil', s); },
    colorMask: function (r, g, b, a) { q(this, 'colorMask', !!r, !!g, !!b, !!a); },
    compileShader: function (s) { q(this, 'compileShader', oid(this, s, WebGLShader)); },
    compressedTexImage2D: function () { call(this, 'compressedTexImage'); },
    compressedTexSubImage2D: function () { call(this, 'compressedTexImage'); },
    copyTexImage2D: function (t, l, f, x, y, w, h, b) { q(this, 'copyTexImage2D', t, l, f, x, y, w, h, b); },
    copyTexSubImage2D: function (t, l, xo, yo, x, y, w, h) { q(this, 'copyTexSubImage2D', t, l, xo, yo, x, y, w, h); },
    createBuffer: create(WebGLBuffer, 'createBuffer'),
    createFramebuffer: create(WebGLFramebuffer, 'createFramebuffer'),
    createProgram: create(WebGLProgram, 'createProgram'),
    createRenderbuffer: create(WebGLRenderbuffer, 'createRenderbuffer'),
    createShader: function (t) { return create(WebGLShader, 'createShader').call(this, +t); },
    createTexture: create(WebGLTexture, 'createTexture'),
    cullFace: function (m) { q(this, 'cullFace', m); },
    deleteBuffer: del(WebGLBuffer, 'deleteBuffer'),
    deleteFramebuffer: del(WebGLFramebuffer, 'deleteFramebuffer'),
    deleteProgram: del(WebGLProgram, 'deleteProgram'),
    deleteRenderbuffer: del(WebGLRenderbuffer, 'deleteRenderbuffer'),
    deleteShader: del(WebGLShader, 'deleteShader'),
    deleteTexture: del(WebGLTexture, 'deleteTexture'),
    depthFunc: function (f) { q(this, 'depthFunc', f); },
    depthMask: function (m) { q(this, 'depthMask', !!m); },
    depthRange: function (n, f) { q(this, 'depthRange', n, f); },
    detachShader: function (p, s) { q(this, 'detachShader', oid(this, p, WebGLProgram), oid(this, s, WebGLShader)); },
    disable: function (c) { q(this, 'disable', c); },
    disableVertexAttribArray: function (i) { q(this, 'disableVertexAttribArray', i); },
    drawArrays: function (m, f, n) { call(this, 'drawArrays', +m, +f, +n); },
    drawElements: function (m, n, t, o) { call(this, 'drawElements', +m, +n, +t, +o); },
    enable: function (c) { q(this, 'enable', c); },
    enableVertexAttribArray: function (i) { q(this, 'enableVertexAttribArray', i); },
    finish: function () { call(this, 'finish'); },
    flush: function () { call(this, 'flush'); },
    framebufferRenderbuffer: function (t, a, rt, rb) { q(this, 'framebufferRenderbuffer', t, a, rt, oid(this, rb, WebGLRenderbuffer)); },
    framebufferTexture2D: function (t, a, tt, tex, l) { q(this, 'framebufferTexture2D', t, a, tt, oid(this, tex, WebGLTexture), l); },
    frontFace: function (m) { q(this, 'frontFace', m); },
    generateMipmap: function (t) { q(this, 'generateMipmap', t); },
    getActiveAttrib: function (p, i) { return call(this, 'getActiveAttrib', oid(this, p, WebGLProgram), +i); },
    getActiveUniform: function (p, i) { return call(this, 'getActiveUniform', oid(this, p, WebGLProgram), +i); },
    getAttachedShaders: function (p) { return call(this, 'getAttachedShaders', oid(this, p, WebGLProgram)); },
    getAttribLocation: function (p, n) { return this._lost ? -1 : call(this, 'getAttribLocation', oid(this, p, WebGLProgram), String(n)); },
    getBufferParameter: function (t, p) { return call(this, 'getBufferParameter', +t, +p); },
    getError: function () {
      if (this._lostErr) { this._lostErr = false; return 0x9242; }
      if (this._lost) return 0;
      if (this._e.length) return this._e.shift();
      return call(this, 'getError');
    },
    getFramebufferAttachmentParameter: function (t, a, p) { return call(this, 'getFramebufferAttachmentParameter', +t, +a, +p); },
    getParameter: function (p) { return call(this, 'getParameter', +p); },
    getProgramInfoLog: function (p) { return call(this, 'getProgramInfoLog', oid(this, p, WebGLProgram)); },
    getProgramParameter: function (p, n) { return call(this, 'getProgramParameter', oid(this, p, WebGLProgram), +n); },
    getRenderbufferParameter: function (t, p) { return call(this, 'getRenderbufferParameter', +t, +p); },
    getShaderInfoLog: function (s) { return call(this, 'getShaderInfoLog', oid(this, s, WebGLShader)); },
    getShaderParameter: function (s, p) { return call(this, 'getShaderParameter', oid(this, s, WebGLShader), +p); },
    getShaderPrecisionFormat: function (s, p) { return call(this, 'getShaderPrecisionFormat', +s, +p); },
    getShaderSource: function (s) { return call(this, 'getShaderSource', oid(this, s, WebGLShader)); },
    getTexParameter: function (t, p) { return call(this, 'getTexParameter', +t, +p); },
    getUniform: function (p, loc) {
      if (this._lost) return null;
      var pid = oid(this, p, WebGLProgram);
      if (!(loc instanceof WebGLUniformLocation)) throw new TypeError('argumento não é um WebGLUniformLocation');
      if (loc._p !== p) { jsErr(this, 0x0502); return null; }
      return call(this, 'getUniform', pid, loc._l);
    },
    getUniformLocation: function (p, name) {
      if (this._lost) return null;
      var r = call(this, 'getUniformLocation', oid(this, p, WebGLProgram), String(name));
      if (typeof r !== 'number') return null;
      var l = Object.create(WebGLUniformLocation.prototype);
      def(l, '_p', p);
      def(l, '_l', r);
      return l;
    },
    getVertexAttrib: function (i, p) { return call(this, 'getVertexAttrib', +i, +p); },
    getVertexAttribOffset: function (i, p) { return call(this, 'getVertexAttribOffset', +i, +p); },
    hint: function (t, m) { q(this, 'hint', t, m); },
    isBuffer: is(WebGLBuffer, 'isBuffer'),
    isEnabled: function (c) { return this._lost ? false : call(this, 'isEnabled', +c); },
    isFramebuffer: is(WebGLFramebuffer, 'isFramebuffer'),
    isProgram: is(WebGLProgram, 'isProgram'),
    isRenderbuffer: is(WebGLRenderbuffer, 'isRenderbuffer'),
    isShader: is(WebGLShader, 'isShader'),
    isTexture: is(WebGLTexture, 'isTexture'),
    lineWidth: function (w) { q(this, 'lineWidth', w); },
    linkProgram: function (p) { q(this, 'linkProgram', oid(this, p, WebGLProgram)); },
    pixelStorei: function (p, v) { q(this, 'pixelStorei', p, typeof v === 'boolean' ? (v ? 1 : 0) : v); },
    polygonOffset: function (f, u) { q(this, 'polygonOffset', f, u); },
    readPixels: function (x, y, w, h, f, t, dst, off) {
      if (this._lost) return;
      if (typeof dst === 'number') { call(this, 'readPixels', +x, +y, +w, +h, +f, +t, 0, -dst); return; }
      if (dst === null || dst === undefined) { jsErr(this, 0x0501); return; }
      if (!ArrayBuffer.isView(dst)) throw new TypeError('readPixels: destino inválido');
      var bpe = dst.BYTES_PER_ELEMENT || 1, start = (off >>> 0) * bpe;
      if (start > dst.byteLength) { jsErr(this, 0x0502); return; }
      var r = call(this, 'readPixels', +x, +y, +w, +h, +f, +t, vk(dst), dst.byteLength - start);
      var out = new Uint8Array(dst.buffer, dst.byteOffset + start, dst.byteLength - start);
      if (r instanceof Uint8Array) out.set(r);
      else if (Array.isArray(r) && r[0] === 'partial') {
        var d = r[1], m = r[2];
        for (var i = 0; i < d.length; i++) if (m[i]) out[i] = d[i];
      }
    },
    renderbufferStorage: function (t, f, w, h) { q(this, 'renderbufferStorage', t, f, w, h); },
    sampleCoverage: function (v, i) { q(this, 'sampleCoverage', v, !!i); },
    scissor: function (x, y, w, h) { q(this, 'scissor', x, y, w, h); },
    shaderSource: function (s, src) { call(this, 'shaderSource', oid(this, s, WebGLShader), String(src)); },
    stencilFunc: function (f, r, m) { q(this, 'stencilFunc', f, r, m); },
    stencilFuncSeparate: function (fc, f, r, m) { q(this, 'stencilFuncSeparate', fc, f, r, m); },
    stencilMask: function (m) { q(this, 'stencilMask', m); },
    stencilMaskSeparate: function (f, m) { q(this, 'stencilMaskSeparate', f, m); },
    stencilOp: function (a, b, c) { q(this, 'stencilOp', a, b, c); },
    stencilOpSeparate: function (f, a, b, c) { q(this, 'stencilOpSeparate', f, a, b, c); },
    texImage2D: function (t, l, ifmt, a, b, c, d, e, f, g) {
      var n = arguments.length;
      if (n === 6) {
        // (target, level, internalformat, format, type, fonte)
        call(this, 'texImage2D', +t, +l, +ifmt, 0, 0, 0, +a, +b, texSrc(c), 0);
      } else {
        var src = texSrc(f, isDomSrc(f) ? 0 : g);
        call(this, 'texImage2D', +t, +l, +ifmt, +a, +b, +c, +d, +e, src, ArrayBuffer.isView(f) ? vk(f) : 0);
      }
    },
    texParameterf: function (t, p, v) { q(this, 'texParameter', t, p, v); },
    texParameteri: function (t, p, v) { q(this, 'texParameter', t, p, v); },
    texSubImage2D: function (t, l, x, y, a, b, c, d, e, f) {
      var n = arguments.length;
      if (n === 7) {
        // (target, level, x, y, format, type, fonte)
        call(this, 'texSubImage2D', +t, +l, +x, +y, 0, 0, +a, +b, texSrc(c), 0);
      } else {
        var src = texSrc(e, isDomSrc(e) ? 0 : f);
        call(this, 'texSubImage2D', +t, +l, +x, +y, +a, +b, +c, +d, src, ArrayBuffer.isView(e) ? vk(e) : 0);
      }
    },
    uniform1f: function (l, x) { uni(this, l, 0, 1, 1, false, false, [x]); },
    uniform2f: function (l, x, y) { uni(this, l, 0, 1, 2, false, false, [x, y]); },
    uniform3f: function (l, x, y, z) { uni(this, l, 0, 1, 3, false, false, [x, y, z]); },
    uniform4f: function (l, x, y, z, w) { uni(this, l, 0, 1, 4, false, false, [x, y, z, w]); },
    uniform1i: function (l, x) { uni(this, l, 1, 1, 1, false, false, [x]); },
    uniform2i: function (l, x, y) { uni(this, l, 1, 1, 2, false, false, [x, y]); },
    uniform3i: function (l, x, y, z) { uni(this, l, 1, 1, 3, false, false, [x, y, z]); },
    uniform4i: function (l, x, y, z, w) { uni(this, l, 1, 1, 4, false, false, [x, y, z, w]); },
    uniform1fv: function (l, v, o, n) { uni(this, l, 0, 1, 1, true, false, v, o, n); },
    uniform2fv: function (l, v, o, n) { uni(this, l, 0, 1, 2, true, false, v, o, n); },
    uniform3fv: function (l, v, o, n) { uni(this, l, 0, 1, 3, true, false, v, o, n); },
    uniform4fv: function (l, v, o, n) { uni(this, l, 0, 1, 4, true, false, v, o, n); },
    uniform1iv: function (l, v, o, n) { uni(this, l, 1, 1, 1, true, false, v, o, n); },
    uniform2iv: function (l, v, o, n) { uni(this, l, 1, 1, 2, true, false, v, o, n); },
    uniform3iv: function (l, v, o, n) { uni(this, l, 1, 1, 3, true, false, v, o, n); },
    uniform4iv: function (l, v, o, n) { uni(this, l, 1, 1, 4, true, false, v, o, n); },
    uniformMatrix2fv: function (l, tr, v, o, n) { uni(this, l, 3, 2, 2, true, tr, v, o, n); },
    uniformMatrix3fv: function (l, tr, v, o, n) { uni(this, l, 3, 3, 3, true, tr, v, o, n); },
    uniformMatrix4fv: function (l, tr, v, o, n) { uni(this, l, 3, 4, 4, true, tr, v, o, n); },
    useProgram: function (p) { q(this, 'useProgram', oid(this, p, WebGLProgram)); },
    validateProgram: function (p) { q(this, 'validateProgram', oid(this, p, WebGLProgram)); },
    vertexAttrib1f: function (i, x) { q(this, 'vertexAttrib', i, 0, x); },
    vertexAttrib2f: function (i, x, y) { q(this, 'vertexAttrib', i, 0, x, y); },
    vertexAttrib3f: function (i, x, y, z) { q(this, 'vertexAttrib', i, 0, x, y, z); },
    vertexAttrib4f: function (i, x, y, z, w) { q(this, 'vertexAttrib', i, 0, x, y, z, w); },
    vertexAttrib1fv: function (i, v) { q(this, 'vertexAttrib', i, 0, v[0]); },
    vertexAttrib2fv: function (i, v) { q(this, 'vertexAttrib', i, 0, v[0], v[1]); },
    vertexAttrib3fv: function (i, v) { q(this, 'vertexAttrib', i, 0, v[0], v[1], v[2]); },
    vertexAttrib4fv: function (i, v) { q(this, 'vertexAttrib', i, 0, v[0], v[1], v[2], v[3]); },
    vertexAttribPointer: function (i, s, t, n, st, o) { q(this, 'vertexAttribPointer', i, s, t, !!n, st, o); },
    viewport: function (x, y, w, h) { q(this, 'viewport', x, y, w, h); }
  });
  getter(P, 'drawingBufferWidth', function () { return this._lost ? 0 : N.glSize(this._n)[0]; });
  getter(P, 'drawingBufferHeight', function () { return this._lost ? 0 : N.glSize(this._n)[1]; });
  copyProps(P, WebGLRenderingContext.prototype);

  // WebGL 2: tudo do 1 e mais.
  var P2 = {};
  methods(P2, {
    copyBufferSubData: function (r, w, ro, wo, n) { q(this, 'copyBufferSubData', r, w, ro, wo, n); },
    getBufferSubData: function (t, off, dst, doff, len) {
      if (!ArrayBuffer.isView(dst)) throw new TypeError('getBufferSubData: destino inválido');
      var bpe = dst.BYTES_PER_ELEMENT || 1, start = (doff >>> 0);
      var n = len ? (len >>> 0) : (dst.length - start);
      if (start + n > dst.length) { jsErr(this, 0x0501); return; }
      var r = call(this, 'getBufferSubData', +t, +off, n * bpe);
      if (r instanceof Uint8Array) new Uint8Array(dst.buffer, dst.byteOffset + start * bpe, n * bpe).set(r);
    },
    blitFramebuffer: function (a, b, c, d, e, f, g, h, m, fl) { call(this, 'blitFramebuffer', +a, +b, +c, +d, +e, +f, +g, +h, +m, +fl); },
    framebufferTextureLayer: function (t, a, tex, l, layer) { q(this, 'framebufferTextureLayer', t, a, oid(this, tex, WebGLTexture), l, layer); },
    invalidateFramebuffer: function (t) { call(this, 'invalidateFramebuffer', +t); },
    invalidateSubFramebuffer: function (t) { call(this, 'invalidateFramebuffer', +t); },
    readBuffer: function (b) { q(this, 'readBuffer', b); },
    getInternalformatParameter: function (t, f, p) { return call(this, 'getInternalformatParameter', +t, +f, +p); },
    renderbufferStorageMultisample: function (t, s, f, w, h) { q(this, 'renderbufferStorageMultisample', t, s, f, w, h); },
    texStorage2D: function (t, l, f, w, h) { q(this, 'texStorage2D', t, l, f, w, h); },
    texStorage3D: function (t, l, f, w, h, d) { q(this, 'texStorage3D', t, l, f, w, h, d); },
    texImage3D: function (t, l, ifmt, w, h, d, b, f, ty, src, off) {
      call(this, 'texImage3D', +t, +l, +ifmt, +w, +h, +d, +b, +f, +ty, texSrc(src, isDomSrc(src) ? 0 : off), ArrayBuffer.isView(src) ? vk(src) : 0);
    },
    texSubImage3D: function (t, l, x, y, z, w, h, d, f, ty, src, off) {
      call(this, 'texSubImage3D', +t, +l, +x, +y, +z, +w, +h, +d, +f, +ty, texSrc(src, isDomSrc(src) ? 0 : off), ArrayBuffer.isView(src) ? vk(src) : 0);
    },
    copyTexSubImage3D: function (t, l, xo, yo, zo, x, y, w, h) { q(this, 'copyTexSubImage3D', t, l, xo, yo, zo, x, y, w, h); },
    compressedTexImage3D: function () { call(this, 'compressedTexImage'); },
    compressedTexSubImage3D: function () { call(this, 'compressedTexImage'); },
    getFragDataLocation: function (p, n) { return this._lost ? -1 : call(this, 'getFragDataLocation', oid(this, p, WebGLProgram), String(n)); },
    uniform1ui: function (l, x) { uni(this, l, 2, 1, 1, false, false, [x]); },
    uniform2ui: function (l, x, y) { uni(this, l, 2, 1, 2, false, false, [x, y]); },
    uniform3ui: function (l, x, y, z) { uni(this, l, 2, 1, 3, false, false, [x, y, z]); },
    uniform4ui: function (l, x, y, z, w) { uni(this, l, 2, 1, 4, false, false, [x, y, z, w]); },
    uniform1uiv: function (l, v, o, n) { uni(this, l, 2, 1, 1, true, false, v, o, n); },
    uniform2uiv: function (l, v, o, n) { uni(this, l, 2, 1, 2, true, false, v, o, n); },
    uniform3uiv: function (l, v, o, n) { uni(this, l, 2, 1, 3, true, false, v, o, n); },
    uniform4uiv: function (l, v, o, n) { uni(this, l, 2, 1, 4, true, false, v, o, n); },
    uniformMatrix2x3fv: function (l, tr, v, o, n) { uni(this, l, 3, 2, 3, true, tr, v, o, n); },
    uniformMatrix3x2fv: function (l, tr, v, o, n) { uni(this, l, 3, 3, 2, true, tr, v, o, n); },
    uniformMatrix2x4fv: function (l, tr, v, o, n) { uni(this, l, 3, 2, 4, true, tr, v, o, n); },
    uniformMatrix4x2fv: function (l, tr, v, o, n) { uni(this, l, 3, 4, 2, true, tr, v, o, n); },
    uniformMatrix3x4fv: function (l, tr, v, o, n) { uni(this, l, 3, 3, 4, true, tr, v, o, n); },
    uniformMatrix4x3fv: function (l, tr, v, o, n) { uni(this, l, 3, 4, 3, true, tr, v, o, n); },
    vertexAttribI4i: function (i, x, y, z, w) { q(this, 'vertexAttrib', i, 1, x, y, z, w); },
    vertexAttribI4iv: function (i, v) { q(this, 'vertexAttrib', i, 1, v[0], v[1], v[2], v[3]); },
    vertexAttribI4ui: function (i, x, y, z, w) { q(this, 'vertexAttrib', i, 2, x, y, z, w); },
    vertexAttribI4uiv: function (i, v) { q(this, 'vertexAttrib', i, 2, v[0], v[1], v[2], v[3]); },
    vertexAttribIPointer: function (i, s, t, st, o) { q(this, 'vertexAttribIPointer', i, s, t, st, o); },
    vertexAttribDivisor: function (i, d) { q(this, 'vertexAttribDivisor', i, d); },
    drawArraysInstanced: function (m, f, n, k) { call(this, 'drawArraysInstanced', +m, +f, +n, +k); },
    drawElementsInstanced: function (m, n, t, o, k) { call(this, 'drawElementsInstanced', +m, +n, +t, +o, +k); },
    drawRangeElements: function (m, s, e, n, t, o) { call(this, 'drawRangeElements', +m, +s, +e, +n, +t, +o); },
    drawBuffers: function (bufs) {
      var args = [this, 'drawBuffers'];
      for (var i = 0; i < bufs.length; i++) args.push(+bufs[i]);
      call.apply(null, args);
    },
    clearBufferfv: function (b, d, v, o) { clearBuf(this, 'clearBufferfv', b, d, v, o); },
    clearBufferiv: function (b, d, v, o) { clearBuf(this, 'clearBufferiv', b, d, v, o); },
    clearBufferuiv: function (b, d, v, o) { clearBuf(this, 'clearBufferuiv', b, d, v, o); },
    clearBufferfi: function (b, d, depth, st) { call(this, 'clearBufferfi', +b, +d, +depth, +st); },
    createQuery: create(WebGLQuery, 'createQuery'),
    deleteQuery: del(WebGLQuery, 'deleteQuery'),
    isQuery: is(WebGLQuery, 'isQuery'),
    beginQuery: function (t, x) { q(this, 'beginQuery', t, oid(this, x, WebGLQuery)); },
    endQuery: function (t) {
      var cur = call(this, 'getQuery', +t, 0x8865);
      q(this, 'endQuery', t);
      if (cur) { cur._ready = false; setTimeout(function () { cur._ready = true; }, 0); }
    },
    getQuery: function (t, p) { return call(this, 'getQuery', +t, +p); },
    getQueryParameter: function (x, p) {
      if (this._lost) return null;
      var r = call(this, 'getQueryParameter', oid(this, x, WebGLQuery), +p);
      if (+p === 0x8867 && r === true && x._ready === false) return false;
      return r;
    },
    createSampler: create(WebGLSampler, 'createSampler'),
    deleteSampler: del(WebGLSampler, 'deleteSampler'),
    isSampler: is(WebGLSampler, 'isSampler'),
    bindSampler: function (u, s) { q(this, 'bindSampler', u, oid(this, s, WebGLSampler)); },
    samplerParameteri: function (s, p, v) { q(this, 'samplerParameter', oid(this, s, WebGLSampler), p, v); },
    samplerParameterf: function (s, p, v) { q(this, 'samplerParameter', oid(this, s, WebGLSampler), p, v); },
    getSamplerParameter: function (s, p) { return call(this, 'getSamplerParameter', oid(this, s, WebGLSampler), +p); },
    fenceSync: function (cond, flags) {
      var s = create(WebGLSync, 'fenceSync').call(this, +cond, +flags);
      if (s) { s._ready = false; setTimeout(function () { s._ready = true; }, 0); }
      return s;
    },
    deleteSync: del(WebGLSync, 'deleteSync'),
    isSync: is(WebGLSync, 'isSync'),
    clientWaitSync: function (s, f, t) {
      var r = call(this, 'clientWaitSync', oid(this, s, WebGLSync), +f, +t);
      return r === 0x911C && s._ready === false ? 0x911B : r;
    },
    waitSync: function () {},
    getSyncParameter: function (s, p) {
      var r = call(this, 'getSyncParameter', oid(this, s, WebGLSync), +p);
      return +p === 0x9114 && s._ready === false ? 0x9118 : r;
    },
    createTransformFeedback: create(WebGLTransformFeedback, 'createTransformFeedback'),
    deleteTransformFeedback: del(WebGLTransformFeedback, 'deleteTransformFeedback'),
    isTransformFeedback: is(WebGLTransformFeedback, 'isTransformFeedback'),
    bindTransformFeedback: function (t, x) { q(this, 'bindTransformFeedback', t, oid(this, x, WebGLTransformFeedback)); },
    beginTransformFeedback: function (m) { q(this, 'beginTransformFeedback', m); },
    endTransformFeedback: function () { q(this, 'endTransformFeedback'); },
    pauseTransformFeedback: function () { q(this, 'pauseTransformFeedback'); },
    resumeTransformFeedback: function () { q(this, 'resumeTransformFeedback'); },
    transformFeedbackVaryings: function (p, names, mode) {
      var args = [this, 'transformFeedbackVaryings', oid(this, p, WebGLProgram), +mode];
      for (var i = 0; i < names.length; i++) args.push(String(names[i]));
      call.apply(null, args);
    },
    getTransformFeedbackVarying: function (p, i) { return call(this, 'getTransformFeedbackVarying', oid(this, p, WebGLProgram), +i); },
    bindBufferBase: function (t, i, b) { q(this, 'bindBufferBase', t, i, oid(this, b, WebGLBuffer)); },
    bindBufferRange: function (t, i, b, o, s) { q(this, 'bindBufferRange', t, i, oid(this, b, WebGLBuffer), o, s); },
    getIndexedParameter: function (t, i) { return call(this, 'getIndexedParameter', +t, +i); },
    getUniformIndices: function (p, names) {
      var args = [this, 'getUniformIndices', oid(this, p, WebGLProgram)];
      for (var i = 0; i < names.length; i++) args.push(String(names[i]));
      var r = call.apply(null, args);
      return r ? Array.prototype.slice.call(r) : null;
    },
    getActiveUniforms: function (p, idx, pname) {
      var args = [this, 'getActiveUniforms', oid(this, p, WebGLProgram), +pname];
      for (var i = 0; i < idx.length; i++) args.push(+idx[i]);
      return call.apply(null, args);
    },
    getUniformBlockIndex: function (p, n) { return call(this, 'getUniformBlockIndex', oid(this, p, WebGLProgram), String(n)); },
    getActiveUniformBlockParameter: function (p, i, n) { return call(this, 'getActiveUniformBlockParameter', oid(this, p, WebGLProgram), +i, +n); },
    getActiveUniformBlockName: function (p, i) { return call(this, 'getActiveUniformBlockName', oid(this, p, WebGLProgram), +i); },
    uniformBlockBinding: function (p, i, b) { q(this, 'uniformBlockBinding', oid(this, p, WebGLProgram), i, b); },
    createVertexArray: create(WebGLVertexArrayObject, 'createVertexArray'),
    deleteVertexArray: del(WebGLVertexArrayObject, 'deleteVertexArray'),
    isVertexArray: is(WebGLVertexArrayObject, 'isVertexArray'),
    bindVertexArray: function (v) { q(this, 'bindVertexArray', oid(this, v, WebGLVertexArrayObject)); }
  });
  function clearBuf(c, op, b, d, v, o) {
    var s = o >>> 0, args = [c, op, +b, +d];
    if (!v || s + (op === 'clearBufferfv' && +b === 0x1801 ? 1 : (+b === 0x1802 ? 1 : 4)) > v.length) { jsErr(c, 0x0501); return; }
    for (var i = s; i < v.length && i < s + 4; i++) args.push(+v[i]);
    call.apply(null, args);
  }
  copyProps(P, WebGL2RenderingContext.prototype);
  copyProps(P2, WebGL2RenderingContext.prototype);

  function makeExt(c, name) {
    var e = {};
    function k(o) { for (var n in o) Object.defineProperty(e, n, { value: o[n], enumerable: true }); }
    switch (name) {
      case 'ANGLE_instanced_arrays':
        k({ VERTEX_ATTRIB_ARRAY_DIVISOR_ANGLE: 0x88FE });
        e.drawArraysInstancedANGLE = function (m, f, n, p) { call(c, 'drawArraysInstanced', +m, +f, +n, +p); };
        e.drawElementsInstancedANGLE = function (m, n, t, o, p) { call(c, 'drawElementsInstanced', +m, +n, +t, +o, +p); };
        e.vertexAttribDivisorANGLE = function (i, d) { q(c, 'vertexAttribDivisor', i, d); };
        break;
      case 'OES_vertex_array_object':
        k({ VERTEX_ARRAY_BINDING_OES: 0x85B5 });
        e.createVertexArrayOES = function () { return create(WebGLVertexArrayObjectOES, 'createVertexArray').call(c); };
        e.deleteVertexArrayOES = function (v) { if (v) q(c, 'deleteVertexArray', oid(c, v, WebGLVertexArrayObjectOES)); };
        e.isVertexArrayOES = function (v) { return is(WebGLVertexArrayObjectOES, 'isVertexArray').call(c, v); };
        e.bindVertexArrayOES = function (v) { q(c, 'bindVertexArray', oid(c, v, WebGLVertexArrayObjectOES)); };
        break;
      case 'OES_standard_derivatives': k({ FRAGMENT_SHADER_DERIVATIVE_HINT_OES: 0x8B8B }); break;
      case 'OES_texture_half_float': k({ HALF_FLOAT_OES: 0x8D61 }); break;
      case 'WEBGL_depth_texture': k({ UNSIGNED_INT_24_8_WEBGL: 0x84FA }); break;
      case 'EXT_blend_minmax': k({ MIN_EXT: 0x8007, MAX_EXT: 0x8008 }); break;
      case 'EXT_texture_filter_anisotropic': k({ TEXTURE_MAX_ANISOTROPY_EXT: 0x84FE, MAX_TEXTURE_MAX_ANISOTROPY_EXT: 0x84FF }); break;
      case 'WEBGL_debug_renderer_info': k({ UNMASKED_VENDOR_WEBGL: 0x9245, UNMASKED_RENDERER_WEBGL: 0x9246 }); break;
      case 'EXT_sRGB': k({ SRGB_EXT: 0x8C40, SRGB_ALPHA_EXT: 0x8C42, SRGB8_ALPHA8_EXT: 0x8C43, FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING_EXT: 0x8210 }); break;
      case 'WEBGL_color_buffer_float': k({ RGBA32F_EXT: 0x8814, FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE_EXT: 0x8211, UNSIGNED_NORMALIZED_EXT: 0x8C17 }); break;
      case 'EXT_color_buffer_half_float': k({ RGBA16F_EXT: 0x881A, RGB16F_EXT: 0x881B, FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE_EXT: 0x8211, UNSIGNED_NORMALIZED_EXT: 0x8C17 }); break;
      case 'WEBGL_draw_buffers': {
        var o = { MAX_COLOR_ATTACHMENTS_WEBGL: 0x8CDF, MAX_DRAW_BUFFERS_WEBGL: 0x8824 };
        for (var i = 0; i < 16; i++) { o['COLOR_ATTACHMENT' + i + '_WEBGL'] = 0x8CE0 + i; o['DRAW_BUFFER' + i + '_WEBGL'] = 0x8825 + i; }
        k(o);
        e.drawBuffersWEBGL = function (b) { P2.drawBuffers.call(c, b); };
        break;
      }
      case 'WEBGL_lose_context':
        e.loseContext = function () {
          if (c._lost) { jsErr(c, 0x0502); return; }
          c._q = [];
          N.glLose(c._n, 0);
          c._lost = true;
          c._lostErr = true;
          c._restorable = false;
          setTimeout(function () {
            var ev = new WebGLContextEvent('webglcontextlost', { cancelable: true });
            c.canvas.dispatchEvent(ev);
            c._restorable = ev.defaultPrevented;
          }, 0);
        };
        e.restoreContext = function () {
          if (!c._lost) { jsErr(c, 0x0502); return; }
          setTimeout(function () {
            if (!c._lost || !N.glLose(c._n, 1)) return;
            c._lost = false;
            c._objs = {};
            c._exts = {};
            c._e = [];
            c.canvas.dispatchEvent(new WebGLContextEvent('webglcontextrestored', {}));
          }, 0);
        };
        break;
    }
    return e;
  }
