  // ----------------------------------------------------------- Canvas 2D
  // Acima do maior canvas não há o que ler; pedir a memória derrubaria a página.
  function checkArea(w, h) {
    if (w * h > 16384 * 16384) throw new RangeError('Out of memory at ImageData creation');
  }
  function ImageData(a, b, c) {
    if (typeof a === 'number') {
      var w = a | 0, h = b | 0;
      if (!(w > 0 && h > 0)) throw new DOMException('tamanho inválido', 'IndexSizeError');
      checkArea(w, h);
      this.width = w;
      this.height = h;
      this.data = new Uint8ClampedArray(w * h * 4);
    } else if (a && typeof a.length === 'number') {
      var w = b | 0;
      if (!(w > 0)) throw new DOMException('largura inválida', 'IndexSizeError');
      if (a.length === 0 || (a.length % (w * 4)) !== 0) throw new DOMException('comprimento inválido', 'IndexSizeError');
      var h = c !== undefined ? (c | 0) : (a.length / (w * 4));
      this.width = w;
      this.height = h;
      this.data = a instanceof Uint8ClampedArray ? a : new Uint8ClampedArray(a);
    } else {
      throw new TypeError('ImageData inválido');
    }
  }
  G.ImageData = ImageData;

  // Os três guardam o desenho no lado Rust: sem o objeto, ele sai de lá.
  var lostDrawings = new G.FinalizationRegistry(N.canvasFree);
  function CanvasGradient(id) { this._id = id; lostDrawings.register(this, id); }
  CanvasGradient.prototype.addColorStop = function (offset, color) {
    var o = Number(offset);
    if (!(o >= 0 && o <= 1)) throw new DOMException('offset fora de [0, 1]', 'IndexSizeError');
    if (!N.canvasGradStop(this._id, o, String(color))) throw new DOMException('cor inválida', 'SyntaxError');
  };
  G.CanvasGradient = CanvasGradient;

  function CanvasPattern(id) { this._id = id; lostDrawings.register(this, id); }
  CanvasPattern.prototype.setTransform = function (m) {
    if (!m) return;
    N.canvasPatTransform(this._id, Number(m.a || 1), Number(m.b || 0), Number(m.c || 0), Number(m.d || 1), Number(m.e || 0), Number(m.f || 0));
  };
  G.CanvasPattern = CanvasPattern;

  function normRadii(r) {
    var list = Array.isArray(r) ? r : [r];
    if (!list.length) return [0, 0, 0, 0, 0, 0, 0, 0];
    function pair(v) {
      if (typeof v === 'number') return [v, v];
      return [Number(v && v.x || 0), Number(v && v.y || 0)];
    }
    var a = pair(list[0]), b = list[1] !== undefined ? pair(list[1]) : a;
    var c = list[2] !== undefined ? pair(list[2]) : a;
    var d = list[3] !== undefined ? pair(list[3]) : b;
    return [a[0], a[1], b[0], b[1], c[0], c[1], d[0], d[1]];
  }

  function installPathMethods(proto, isPath) {
    function target(self) { return isPath ? self._id : N.nodeId(self.canvas); }
    proto.closePath = function () { N.canvasPathOp(isPath, target(this), 'close'); };
    proto.moveTo = function (x, y) { N.canvasPathOp(isPath, target(this), 'moveTo', Number(x), Number(y)); };
    proto.lineTo = function (x, y) { N.canvasPathOp(isPath, target(this), 'lineTo', Number(x), Number(y)); };
    proto.quadraticCurveTo = function (cx, cy, x, y) { N.canvasPathOp(isPath, target(this), 'quadTo', Number(cx), Number(cy), Number(x), Number(y)); };
    proto.bezierCurveTo = function (c1x, c1y, c2x, c2y, x, y) { N.canvasPathOp(isPath, target(this), 'bezierTo', Number(c1x), Number(c1y), Number(c2x), Number(c2y), Number(x), Number(y)); };
    proto.arc = function (x, y, r, a0, a1, ccw) {
      if (!N.canvasPathOp(isPath, target(this), 'arc', Number(x), Number(y), Number(r), Number(a0), Number(a1), !!ccw)) throw new DOMException('raio negativo', 'IndexSizeError');
    };
    proto.arcTo = function (x1, y1, x2, y2, r) {
      if (!N.canvasPathOp(isPath, target(this), 'arcTo', Number(x1), Number(y1), Number(x2), Number(y2), Number(r))) throw new DOMException('raio negativo', 'IndexSizeError');
    };
    proto.ellipse = function (x, y, rx, ry, rot, a0, a1, ccw) {
      if (!N.canvasPathOp(isPath, target(this), 'ellipse', Number(x), Number(y), Number(rx), Number(ry), Number(rot), Number(a0), Number(a1), !!ccw)) throw new DOMException('raio negativo', 'IndexSizeError');
    };
    proto.rect = function (x, y, w, h) { N.canvasPathOp(isPath, target(this), 'rect', Number(x), Number(y), Number(w), Number(h)); };
    proto.roundRect = function (x, y, w, h, radii) {
      if (!N.canvasPathOp(isPath, target(this), 'roundRect', Number(x), Number(y), Number(w), Number(h), normRadii(radii === undefined ? 0 : radii))) throw new DOMException('raio negativo', 'RangeError');
    };
  }

  function Path2D(arg0) {
    if (!new.target) throw new TypeError("Failed to construct 'Path2D': Please use the 'new' operator.");
    if (arg0 !== undefined && !(arg0 instanceof Path2D)) this._id = N.canvasSvgPath(String(arg0));
    else this._id = N.canvasNewPath(arg0 ? arg0._id : null);
    lostDrawings.register(this, this._id);
  }
  installPathMethods(Path2D.prototype, true);
  Path2D.prototype.addPath = function (other, m) {
    if (!(other instanceof Path2D)) throw new TypeError('Path2D esperado');
    if (m) N.canvasPathAdd(this._id, other._id, true, Number(m.a || 1), Number(m.b || 0), Number(m.c || 0), Number(m.d || 1), Number(m.e || 0), Number(m.f || 0));
    else N.canvasPathAdd(this._id, other._id, false);
  };
  G.Path2D = Path2D;

  // `CanvasImageSource` para o lado nativo: o próprio `<canvas>` ou a
  // descrição que o WebGL também usa (`['img', nó]`, `['bytes', ...]`).
  function imageSource(x, what) {
    if (x && x._bmp) { if (x._bmp === 1) throw new DOMException("Failed to execute '" + what + "' on 'CanvasRenderingContext2D': The image source is detached.", 'InvalidStateError'); return x._bmp; }
    if (x && x._canvas) return x._canvas;
    var t = x && x.nodeType === 1 ? x.localName : '';
    if (t === 'canvas') return x;
    if (t === 'img' || t === 'video') return texSrc(x);
    if (t === 'image') {
      var i = new Image();
      i.src = x.href.baseVal;
      return texSrc(i);
    }
    throw new TypeError("Failed to execute '" + what + "' on 'CanvasRenderingContext2D': The provided value is not of type '(CSSImageValue or HTMLCanvasElement or HTMLImageElement or HTMLVideoElement or ImageBitmap or OffscreenCanvas or SVGImageElement or VideoFrame)'.");
  }
  function CanvasRenderingContext2D(canvas) {
    this.canvas = canvas;
    this._fill = '#000000';
    this._stroke = '#000000';
    this._saved = [];
  }
  G.CanvasRenderingContext2D = CanvasRenderingContext2D;
  installPathMethods(CanvasRenderingContext2D.prototype, false);

  ['globalAlpha', 'globalCompositeOperation', 'lineWidth', 'lineCap', 'lineJoin', 'miterLimit',
   'lineDashOffset', 'shadowBlur', 'shadowOffsetX', 'shadowOffsetY', 'shadowColor',
   'imageSmoothingEnabled', 'font', 'textAlign', 'textBaseline'].forEach(function (k) {
    Object.defineProperty(CanvasRenderingContext2D.prototype, k, {
      configurable: true, enumerable: true,
      get: function () { return N.canvasGetProp(N.nodeId(this.canvas), k); },
      set: function (v) { N.canvasSetAttrProp(N.nodeId(this.canvas), k, v); }
    });
  });

  function setStyleProp(self, isStroke, field, v) {
    var nid = N.nodeId(self.canvas);
    if (v instanceof CanvasGradient) { N.canvasSetProp(nid, isStroke, 1, v._id); self[field] = v; }
    else if (v instanceof CanvasPattern) { N.canvasSetProp(nid, isStroke, 2, v._id); self[field] = v; }
    else N.canvasSetProp(nid, isStroke, 0, String(v));
  }
  Object.defineProperty(CanvasRenderingContext2D.prototype, 'fillStyle', {
    configurable: true, enumerable: true,
    get: function () { var c = N.canvasGetProp(N.nodeId(this.canvas), 'fillStyle'); return c === undefined ? this._fill : c; },
    set: function (v) { setStyleProp(this, false, '_fill', v); }
  });
  Object.defineProperty(CanvasRenderingContext2D.prototype, 'strokeStyle', {
    configurable: true, enumerable: true,
    get: function () { var c = N.canvasGetProp(N.nodeId(this.canvas), 'strokeStyle'); return c === undefined ? this._stroke : c; },
    set: function (v) { setStyleProp(this, true, '_stroke', v); }
  });

  methods(CanvasRenderingContext2D.prototype, {
    // Degradês e padrões são objetos daqui: a pilha os acompanha.
    save: function () { N.canvasStack(N.nodeId(this.canvas), 0); this._saved.push([this._fill, this._stroke]); },
    restore: function () { N.canvasStack(N.nodeId(this.canvas), 1); var s = this._saved.pop(); if (s) { this._fill = s[0]; this._stroke = s[1]; } },
    reset: function () { N.canvasStack(N.nodeId(this.canvas), 2); this._saved = []; },
    getTransform: function () {
      var a = N.canvasGetTransform(N.nodeId(this.canvas));
      return typeof DOMMatrix === 'function' ? new DOMMatrix(a) : { a: a[0], b: a[1], c: a[2], d: a[3], e: a[4], f: a[5] };
    },
    setTransform: function (a, b, c, d, e, f) {
      var nid = N.nodeId(this.canvas);
      if (a && typeof a === 'object') N.canvasSetTransform(nid, false, Number(a.a || 1), Number(a.b || 0), Number(a.c || 0), Number(a.d || 1), Number(a.e || 0), Number(a.f || 0));
      else if (arguments.length === 0) N.canvasSetTransform(nid, false, 1, 0, 0, 1, 0, 0);
      else N.canvasSetTransform(nid, false, Number(a), Number(b), Number(c), Number(d), Number(e), Number(f));
    },
    resetTransform: function () { N.canvasSetTransform(N.nodeId(this.canvas), false, 1, 0, 0, 1, 0, 0); },
    transform: function (a, b, c, d, e, f) { N.canvasSetTransform(N.nodeId(this.canvas), true, Number(a), Number(b), Number(c), Number(d), Number(e), Number(f)); },
    translate: function (x, y) { N.canvasSetTransform(N.nodeId(this.canvas), true, 1, 0, 0, 1, Number(x), Number(y)); },
    scale: function (x, y) { N.canvasSetTransform(N.nodeId(this.canvas), true, Number(x), 0, 0, Number(y), 0, 0); },
    rotate: function (rad) { var s = Math.sin(rad), c = Math.cos(rad); N.canvasSetTransform(N.nodeId(this.canvas), true, c, s, -s, c, 0, 0); },
    setLineDash: function (d) { N.canvasSetDash(N.nodeId(this.canvas), Array.from(d || [], Number)); },
    getLineDash: function () { return N.canvasGetDash(N.nodeId(this.canvas)); },
    beginPath: function () { N.canvasPathOp(false, N.nodeId(this.canvas), 'begin'); },
    createLinearGradient: function (x0, y0, x1, y1) { return new CanvasGradient(N.canvasNewGrad(0, Number(x0), Number(y0), Number(x1), Number(y1))); },
    createRadialGradient: function (x0, y0, r0, x1, y1, r1) { return new CanvasGradient(N.canvasNewGrad(1, Number(x0), Number(y0), Number(r0), Number(x1), Number(y1), Number(r1))); },
    createConicGradient: function (a, x, y) { return new CanvasGradient(N.canvasNewGrad(2, Number(a), Number(x), Number(y))); },
    createPattern: function (src, rep) {
      var kinds = { '': 'repeat', repeat: 'repeat', 'repeat-x': 'repeat-x', 'repeat-y': 'repeat-y', 'no-repeat': 'no-repeat' };
      var from = imageSource(src, 'createPattern');
      if (!from || !N.imageSize(from)) return null;
      var pid = N.canvasNewPat(from, kinds[rep == null ? '' : String(rep)] || 'x');
      if (pid === null) throw new DOMException('repetição inválida', 'SyntaxError');
      return new CanvasPattern(pid);
    },
    fill: function (a, b) {
      var pid = a instanceof Path2D ? a._id : null;
      var rule = typeof a === 'string' ? a : (typeof b === 'string' ? b : 'nonzero');
      N.canvasDrawPath(N.nodeId(this.canvas), 0, pid, rule);
    },
    stroke: function (p) {
      var pid = p instanceof Path2D ? p._id : null;
      N.canvasDrawPath(N.nodeId(this.canvas), 1, pid, 'nonzero');
    },
    clip: function (a, b) {
      var pid = a instanceof Path2D ? a._id : null;
      var rule = typeof a === 'string' ? a : (typeof b === 'string' ? b : 'nonzero');
      N.canvasDrawPath(N.nodeId(this.canvas), 2, pid, rule);
    },
    isPointInPath: function (a, b, c, d) {
      if (a instanceof Path2D) return N.canvasIsPoint(N.nodeId(this.canvas), false, a._id, Number(b), Number(c), d || 'nonzero');
      return N.canvasIsPoint(N.nodeId(this.canvas), false, null, Number(a), Number(b), c || 'nonzero');
    },
    isPointInStroke: function (a, b, c) {
      if (a instanceof Path2D) return N.canvasIsPoint(N.nodeId(this.canvas), true, a._id, Number(b), Number(c), 'nonzero');
      return N.canvasIsPoint(N.nodeId(this.canvas), true, null, Number(a), Number(b), 'nonzero');
    },
    fillRect: function (x, y, w, h) { N.canvasDrawRect(N.nodeId(this.canvas), 0, Number(x), Number(y), Number(w), Number(h)); },
    strokeRect: function (x, y, w, h) { N.canvasDrawRect(N.nodeId(this.canvas), 1, Number(x), Number(y), Number(w), Number(h)); },
    clearRect: function (x, y, w, h) { N.canvasDrawRect(N.nodeId(this.canvas), 2, Number(x), Number(y), Number(w), Number(h)); },
    fillText: function (t, x, y, mw) { N.canvasDrawText(N.nodeId(this.canvas), false, String(t), Number(x), Number(y), mw === undefined ? null : Number(mw)); },
    strokeText: function (t, x, y, mw) { N.canvasDrawText(N.nodeId(this.canvas), true, String(t), Number(x), Number(y), mw === undefined ? null : Number(mw)); },
    measureText: function (t) {
      var m = N.canvasMeasureText(N.nodeId(this.canvas), String(t));
      return Object.setPrototypeOf({
        width: m[0], actualBoundingBoxLeft: m[1], actualBoundingBoxRight: m[2],
        actualBoundingBoxAscent: m[3], actualBoundingBoxDescent: m[4],
        fontBoundingBoxAscent: m[5], fontBoundingBoxDescent: m[6],
        emHeightAscent: m[7], emHeightDescent: m[8],
        alphabeticBaseline: m[9], hangingBaseline: m[10], ideographicBaseline: m[11]
      }, G.TextMetrics.prototype);
    },
    drawImage: function (img, a, b, c, d, e, f, g, h) {
      var sid = imageSource(img, 'drawImage'), nid = N.nodeId(this.canvas);
      var size = sid && (sid === img ? [img.width, img.height] : N.imageSize(sid));
      if (!size || !size[0] || !size[1]) return;
      var iw = size[0], ih = size[1];
      if (arguments.length === 3) N.canvasDrawImage(nid, sid, 0, 0, iw, ih, Number(a), Number(b), iw, ih);
      else if (arguments.length === 5) N.canvasDrawImage(nid, sid, 0, 0, iw, ih, Number(a), Number(b), Number(c), Number(d));
      else N.canvasDrawImage(nid, sid, Number(a), Number(b), Number(c), Number(d), Number(e), Number(f), Number(g), Number(h));
    },
    createImageData: function (w, h) {
      if (w instanceof ImageData) return new ImageData(w.width, w.height);
      return new ImageData(w, h);
    },
    getImageData: function (x, y, w, h) {
      x |= 0; y |= 0; w |= 0; h |= 0;
      if (!w || !h) throw new DOMException("Failed to execute 'getImageData' on 'CanvasRenderingContext2D': The source " + (w ? 'height' : 'width') + ' is 0.', 'IndexSizeError');
      // Medida negativa: o retângulo para o outro lado.
      if (w < 0) { x += w; w = -w; }
      if (h < 0) { y += h; h = -h; }
      checkArea(w, h);
      var b = N.canvasGetImageData(N.nodeId(this.canvas), x, y, w, h);
      return new ImageData(new Uint8ClampedArray(b), w, h);
    },
    putImageData: function (im, dx, dy, ox, oy, ow, oh) {
      if (!im || !im.data) return;
      var nid = N.nodeId(this.canvas);
      if (arguments.length >= 7) N.canvasPutImageData(nid, im.data, im.width, im.height, Number(dx), Number(dy), true, Number(ox), Number(oy), Number(ow), Number(oh));
      else N.canvasPutImageData(nid, im.data, im.width, im.height, Number(dx), Number(dy), false);
    }
  });
