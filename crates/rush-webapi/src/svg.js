  // Geometria (DOMPoint, DOMQuad, DOMMatrix) e as interfaces do SVG que dão
  // acesso aos atributos (colado no prelúdio por lib.rs).

  function DOMPointReadOnly(x, y, z, w) {
    this.x = x === undefined ? 0 : Number(x); this.y = y === undefined ? 0 : Number(y);
    this.z = z === undefined ? 0 : Number(z); this.w = w === undefined ? 1 : Number(w);
  }
  domIface('DOMPointReadOnly', null, DOMPointReadOnly);
  methods(DOMPointReadOnly.prototype, {
    matrixTransform: function (m) {
      m = DOMMatrixReadOnly.fromMatrix(m);
      var a = m.__m, x = this.x, y = this.y, z = this.z, w = this.w;
      return new DOMPoint(a[0] * x + a[4] * y + a[8] * z + a[12] * w, a[1] * x + a[5] * y + a[9] * z + a[13] * w,
        a[2] * x + a[6] * y + a[10] * z + a[14] * w, a[3] * x + a[7] * y + a[11] * z + a[15] * w);
    },
    toJSON: function () { return { x: this.x, y: this.y, z: this.z, w: this.w }; }
  });
  function DOMPoint(x, y, z, w) { DOMPointReadOnly.call(this, x, y, z, w); }
  domIface('DOMPoint', DOMPointReadOnly, DOMPoint);
  [DOMPointReadOnly, DOMPoint].forEach(function (C) { def(C, 'fromPoint', function (p) { p = p || {}; return new C(p.x, p.y, p.z, p.w); }); });

  function DOMQuad(a, b, c, d) { this.p1 = DOMPoint.fromPoint(a); this.p2 = DOMPoint.fromPoint(b); this.p3 = DOMPoint.fromPoint(c); this.p4 = DOMPoint.fromPoint(d); }
  domIface('DOMQuad', null, DOMQuad);
  def(DOMQuad, 'fromRect', function (r) { r = DOMRect.fromRect(r); return new DOMQuad({ x: r.x, y: r.y }, { x: r.x + r.width, y: r.y }, { x: r.x + r.width, y: r.y + r.height }, { x: r.x, y: r.y + r.height }); });
  def(DOMQuad, 'fromQuad', function (q) { return new DOMQuad(q.p1, q.p2, q.p3, q.p4); });
  methods(DOMQuad.prototype, {
    getBounds: function () {
      var xs = [this.p1.x, this.p2.x, this.p3.x, this.p4.x], ys = [this.p1.y, this.p2.y, this.p3.y, this.p4.y];
      var x = Math.min.apply(null, xs), y = Math.min.apply(null, ys);
      return new DOMRect(x, y, Math.max.apply(null, xs) - x, Math.max.apply(null, ys) - y);
    },
    toJSON: function () { return { p1: this.p1, p2: this.p2, p3: this.p3, p4: this.p4 }; }
  });

  // Matriz 4x4 por colunas (m11, m12, ... m44).
  var ID4 = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
  var RAD = Math.PI / 180;
  function mul4(a, b) {
    var o = new Array(16);
    for (var c = 0; c < 4; c++) for (var r = 0; r < 4; r++) {
      o[c * 4 + r] = a[r] * b[c * 4] + a[4 + r] * b[c * 4 + 1] + a[8 + r] * b[c * 4 + 2] + a[12 + r] * b[c * 4 + 3];
    }
    return o;
  }
  function from6(v) { return [v[0], v[1], 0, 0, v[2], v[3], 0, 0, 0, 0, 1, 0, v[4], v[5], 0, 1]; }
  function axisAngle(x, y, z, deg) {
    var l = Math.sqrt(x * x + y * y + z * z);
    if (!l) return ID4.slice();
    x /= l; y /= l; z /= l;
    var a = deg * RAD, s = Math.sin(a), c = Math.cos(a), t = 1 - c;
    return [t * x * x + c, t * x * y + s * z, t * x * z - s * y, 0, t * x * y - s * z, t * y * y + c, t * y * z + s * x, 0,
      t * x * z + s * y, t * y * z - s * x, t * z * z + c, 0, 0, 0, 0, 1];
  }
  function parseTransform(str) {
    var m = ID4, two = true, text = String(str).trim();
    if (!text || text === 'none') return { m: ID4.slice(), two: true };
    var re = /\s*([a-zA-Z0-9]+)\(([^)]*)\)\s*,?/g, x, end = 0;
    function bad() { return new DOMException("Failed to construct 'DOMMatrix': Failed to parse '" + str + "'.", 'SyntaxError'); }
    function px(v) {
      var n = parseFloat(v), u = String(v).replace(/^[-+.\deE]+/, '').trim();
      if (isNaN(n) || (u && u !== 'px')) throw bad();
      return n;
    }
    function ang(v) {
      var n = parseFloat(v);
      if (isNaN(n)) throw bad();
      return /grad$/.test(v) ? n * 0.9 : /rad$/.test(v) ? n / RAD : /turn$/.test(v) ? n * 360 : n;
    }
    while ((x = re.exec(text)) && x.index === end) {
      end = re.lastIndex;
      var f = x[1], a = x[2].split(/[\s,]+/).filter(Boolean), n = a.map(Number), t = null;
      if (f === 'matrix') t = from6(n);
      else if (f === 'matrix3d') { t = n; two = false; }
      else if (f === 'translate') t = from6([1, 0, 0, 1, px(a[0]), a[1] === undefined ? 0 : px(a[1])]);
      else if (f === 'translateX') t = from6([1, 0, 0, 1, px(a[0]), 0]);
      else if (f === 'translateY') t = from6([1, 0, 0, 1, 0, px(a[0])]);
      else if (f === 'translateZ' || f === 'translate3d') {
        two = false; t = ID4.slice();
        if (f === 'translateZ') t[14] = px(a[0]); else { t[12] = px(a[0]); t[13] = px(a[1]); t[14] = px(a[2]); }
      } else if (f === 'scale') t = from6([n[0], 0, 0, n[1] === undefined ? n[0] : n[1], 0, 0]);
      else if (f === 'scaleX') t = from6([n[0], 0, 0, 1, 0, 0]);
      else if (f === 'scaleY') t = from6([1, 0, 0, n[0], 0, 0]);
      else if (f === 'scaleZ' || f === 'scale3d') {
        two = false; t = ID4.slice();
        if (f === 'scaleZ') t[10] = n[0]; else { t[0] = n[0]; t[5] = n[1]; t[10] = n[2]; }
      } else if (f === 'rotate' || f === 'rotateZ') { t = axisAngle(0, 0, 1, ang(a[0])); if (f === 'rotateZ') two = false; }
      else if (f === 'rotateX') { two = false; t = axisAngle(1, 0, 0, ang(a[0])); }
      else if (f === 'rotateY') { two = false; t = axisAngle(0, 1, 0, ang(a[0])); }
      else if (f === 'rotate3d') { two = false; t = axisAngle(n[0], n[1], n[2], ang(a[3])); }
      else if (f === 'skew') t = from6([1, Math.tan((a[1] === undefined ? 0 : ang(a[1])) * RAD), Math.tan(ang(a[0]) * RAD), 1, 0, 0]);
      else if (f === 'skewX') t = from6([1, 0, Math.tan(ang(a[0]) * RAD), 1, 0, 0]);
      else if (f === 'skewY') t = from6([1, Math.tan(ang(a[0]) * RAD), 0, 1, 0, 0]);
      else if (f === 'perspective') { two = false; t = ID4.slice(); if (a[0] !== 'none') t[11] = -1 / px(a[0]); }
      if (!t || t.length !== 16 || t.some(function (q) { return typeof q !== 'number' || isNaN(q); })) throw bad();
      m = mul4(m, t);
    }
    if (end !== text.length) throw bad();
    return { m: m.slice(), two: two };
  }
  function DOMMatrixReadOnly(init) {
    if (!new.target) throw new TypeError("Failed to construct 'DOMMatrix': Please use the 'new' operator.");
    var m = ID4.slice(), two = true;
    if (typeof init === 'string') { var p = parseTransform(init); m = p.m; two = p.two; }
    else if (init !== undefined && init !== null) {
      var v = Array.from(init, Number);
      if (v.length === 6) m = from6(v);
      else if (v.length === 16) { m = v; two = false; }
      else throw new TypeError("Failed to construct 'DOMMatrix': The sequence must contain 6 elements for a 2D matrix or 16 elements for a 3D matrix.");
    }
    def(this, '__m', m); def(this, '__2d', two);
  }
  domIface('DOMMatrixReadOnly', null, DOMMatrixReadOnly);
  function DOMMatrix(init) { return Reflect.construct(DOMMatrixReadOnly, init === undefined ? [] : [init], new.target || DOMMatrix); }
  domIface('DOMMatrix', DOMMatrixReadOnly, DOMMatrix);
  var MP = DOMMatrixReadOnly.prototype;
  (function () {
    var FLAT = [0, 1, 4, 5, 12, 13];
    function field(k, i) {
      getter(MP, k, function () { return this.__m[i]; });
      getter(DOMMatrix.prototype, k, function () { return this.__m[i]; }, function (v) {
        v = Number(v); this.__m[i] = v;
        if (v !== ID4[i] && FLAT.indexOf(i) < 0) def(this, '__2d', false);
      });
    }
    for (var c = 0; c < 4; c++) for (var r = 0; r < 4; r++) field('m' + (c + 1) + (r + 1), c * 4 + r);
    ['a', 'b', 'c', 'd', 'e', 'f'].forEach(function (k, i) { field(k, FLAT[i]); });
  })();
  getter(MP, 'is2D', function () { return this.__2d; });
  getter(MP, 'isIdentity', function () { return this.__m.every(function (v, i) { return v === ID4[i]; }); });
  function mkMatrix(m, two) { var o = new DOMMatrix(); def(o, '__m', m); def(o, '__2d', two); return o; }
  function asMatrix(o) { return o instanceof DOMMatrixReadOnly ? o : DOMMatrixReadOnly.fromMatrix(o); }
  // Eliminação de Gauss-Jordan com pivô.
  function inv4(m) {
    var a = [], n = 4, i, j, k;
    for (i = 0; i < n; i++) {
      a.push([]);
      for (j = 0; j < n; j++) a[i].push(m[j * 4 + i]);
      for (j = 0; j < n; j++) a[i].push(i === j ? 1 : 0);
    }
    for (i = 0; i < n; i++) {
      var p = i;
      for (k = i + 1; k < n; k++) if (Math.abs(a[k][i]) > Math.abs(a[p][i])) p = k;
      if (!a[p][i]) return null;
      var t = a[i]; a[i] = a[p]; a[p] = t;
      var d = a[i][i];
      for (j = 0; j < 8; j++) a[i][j] /= d;
      for (k = 0; k < n; k++) if (k !== i && a[k][i]) { var f = a[k][i]; for (j = 0; j < 8; j++) a[k][j] -= f * a[i][j]; }
    }
    var o = new Array(16);
    for (i = 0; i < n; i++) for (j = 0; j < n; j++) o[j * 4 + i] = a[i][j + 4] + 0;
    return o;
  }
  function num(v, d) { return v === undefined ? d : Number(v); }
  var MOPS = {
    multiply: function (o) { o = asMatrix(o === undefined ? {} : o); return [mul4(this.__m, o.__m), this.__2d && o.__2d]; },
    translate: function (x, y, z) { z = num(z, 0); var t = ID4.slice(); t[12] = num(x, 0); t[13] = num(y, 0); t[14] = z; return [mul4(this.__m, t), this.__2d && !z]; },
    scale: function (sx, sy, sz, ox, oy, oz) {
      sx = num(sx, 1); sy = num(sy, sx); sz = num(sz, 1); ox = num(ox, 0); oy = num(oy, 0); oz = num(oz, 0);
      var t = ID4.slice(); t[0] = sx; t[5] = sy; t[10] = sz; t[12] = ox - sx * ox; t[13] = oy - sy * oy; t[14] = oz - sz * oz;
      return [mul4(this.__m, t), this.__2d && sz === 1 && !oz];
    },
    scale3d: function (s, ox, oy, oz) { s = num(s, 1); return MOPS.scale.call(this, s, s, s, ox, oy, oz); },
    rotate: function (x, y, z) {
      if (y === undefined && z === undefined) { z = num(x, 0); x = y = 0; } else { x = num(x, 0); y = num(y, 0); z = num(z, 0); }
      var m = mul4(mul4(axisAngle(0, 0, 1, z), axisAngle(0, 1, 0, y)), axisAngle(1, 0, 0, x));
      return [mul4(this.__m, m), this.__2d && !x && !y];
    },
    rotateFromVector: function (x, y) { return [mul4(this.__m, axisAngle(0, 0, 1, Math.atan2(num(y, 0), num(x, 0)) / RAD)), this.__2d]; },
    rotateAxisAngle: function (x, y, z, a) { x = num(x, 0); y = num(y, 0); return [mul4(this.__m, axisAngle(x, y, num(z, 0), num(a, 0))), this.__2d && !x && !y]; },
    skewX: function (a) { return [mul4(this.__m, from6([1, 0, Math.tan(num(a, 0) * RAD), 1, 0, 0])), this.__2d]; },
    skewY: function (a) { return [mul4(this.__m, from6([1, Math.tan(num(a, 0) * RAD), 0, 1, 0, 0])), this.__2d]; }
  };
  Object.keys(MOPS).forEach(function (k) {
    def(MP, k, function () { var r = MOPS[k].apply(this, arguments); return mkMatrix(r[0], r[1]); });
    def(DOMMatrix.prototype, k + 'Self', function () { var r = MOPS[k].apply(this, arguments); def(this, '__m', r[0]); def(this, '__2d', r[1]); return this; });
  });
  methods(MP, {
    scaleNonUniform: function (x, y) { return this.scale(num(x, 1), num(y, 1)); },
    flipX: function () { return this.multiply(new DOMMatrix([-1, 0, 0, 1, 0, 0])); },
    flipY: function () { return this.multiply(new DOMMatrix([1, 0, 0, -1, 0, 0])); },
    inverse: function () { return mkMatrix(this.__m.slice(), this.__2d).invertSelf(); },
    transformPoint: function (p) { return DOMPoint.fromPoint(p).matrixTransform(this); },
    toFloat32Array: function () { return new Float32Array(this.__m); },
    toFloat64Array: function () { return new Float64Array(this.__m); },
    toJSON: function () {
      var o = {}, t = this;
      'a b c d e f m11 m12 m13 m14 m21 m22 m23 m24 m31 m32 m33 m34 m41 m42 m43 m44 is2D isIdentity'.split(' ').forEach(function (k) { o[k] = t[k]; });
      return o;
    },
    toString: function () {
      var m = this.__m;
      if (!m.every(isFinite)) throw new DOMException("Failed to execute 'toString' on 'DOMMatrixReadOnly': Matrix cannot be serialized with NaN or Infinity values.", 'InvalidStateError');
      return this.__2d ? 'matrix(' + [m[0], m[1], m[4], m[5], m[12], m[13]].join(', ') + ')' : 'matrix3d(' + m.join(', ') + ')';
    }
  });
  methods(DOMMatrix.prototype, {
    preMultiplySelf: function (o) { o = asMatrix(o); def(this, '__2d', this.__2d && o.__2d); def(this, '__m', mul4(o.__m, this.__m)); return this; },
    invertSelf: function () {
      var i = inv4(this.__m);
      if (!i) { i = ID4.map(function () { return NaN; }); def(this, '__2d', false); }
      def(this, '__m', i);
      return this;
    },
    setMatrixValue: function (s) { var p = parseTransform(s); def(this, '__m', p.m); def(this, '__2d', p.two); return this; }
  });
  [DOMMatrixReadOnly, DOMMatrix].forEach(function (C) {
    def(C, 'fromMatrix', function (o) {
      var r = new C();
      if (o instanceof DOMMatrixReadOnly) { def(r, '__m', o.__m.slice()); def(r, '__2d', o.__2d); return r; }
      o = o || {};
      function g(a, m, d) { return o[m] !== undefined ? Number(o[m]) : a && o[a] !== undefined ? Number(o[a]) : d; }
      var v = [g('a', 'm11', 1), g('b', 'm12', 0), g(0, 'm13', 0), g(0, 'm14', 0), g('c', 'm21', 0), g('d', 'm22', 1), g(0, 'm23', 0), g(0, 'm24', 0),
        g(0, 'm31', 0), g(0, 'm32', 0), g(0, 'm33', 1), g(0, 'm34', 0), g('e', 'm41', 0), g('f', 'm42', 0), g(0, 'm43', 0), g(0, 'm44', 1)];
      var two = o.is2D !== undefined ? !!o.is2D : [2, 3, 6, 7, 8, 9, 10, 11, 14, 15].every(function (i) { return v[i] === ID4[i]; });
      def(r, '__m', v); def(r, '__2d', two);
      return r;
    });
    def(C, 'fromFloat32Array', function (a) { return new C(Array.from(a)); });
    def(C, 'fromFloat64Array', function (a) { return new C(Array.from(a)); });
  });
  // Geometry § 6: por legado, DOMMatrix também é exposto como WebKitCSSMatrix.
  def(G, 'WebKitCSSMatrix', DOMMatrix);

  // ------------------------------------------------- SVG
  (function () {
    // Só leitura/escrita dos atributos: sem SMIL, `animVal` é o `baseVal`.
    function animated(name, base) {
      var C = domIface(name);
      getter(C.prototype, 'baseVal', function () { return base.get(this.__v); }, base.set && function (v) { base.set(this.__v, v); });
      getter(C.prototype, 'animVal', function () { return base.get(this.__v); });
      return function (proto, prop, spec) {
        getter(proto, prop, function () {
          if (!this.__anim) def(this, '__anim', {});
          var c = this.__anim, o = c[prop];
          if (!o) { o = Object.create(C.prototype); def(o, '__v', { el: this, spec: spec, obj: null }); c[prop] = o; }
          return o;
        });
      };
    }
    function attrOfSpec(v) { return v.el.getAttribute(v.spec.attr); }
    var str = animated('SVGAnimatedString', {
      get: function (v) {
        if (v.spec.href) { var h = v.el.getAttribute('href'); return h !== null ? h : v.el.getAttribute('xlink:href') || ''; }
        return attrOfSpec(v) || '';
      },
      set: function (v, x) {
        if (v.spec.href && !v.el.hasAttribute('href') && v.el.hasAttribute('xlink:href')) v.el.setAttributeNS('http://www.w3.org/1999/xlink', 'xlink:href', x);
        else v.el.setAttribute(v.spec.attr, x);
      }
    });
    var number = animated('SVGAnimatedNumber', { get: function (v) { return parseFloat(attrOfSpec(v)) || 0; }, set: function (v, x) { v.el.setAttribute(v.spec.attr, Number(x)); } });
    var enumeration = animated('SVGAnimatedEnumeration', {
      get: function (v) { var i = v.spec.values.indexOf(attrOfSpec(v)); return i < 0 ? v.spec.def : i + 1; },
      set: function (v, x) { var s = v.spec.values[x - 1]; if (s) v.el.setAttribute(v.spec.attr, s); }
    });

    // Comprimentos.
    var UNITS = ['', '', '%', 'em', 'ex', 'px', 'cm', 'mm', 'in', 'pt', 'pc'];
    var PX = { 1: 1, 5: 1, 6: 96 / 2.54, 7: 96 / 25.4, 8: 96, 9: 96 / 72, 10: 16 };
    var SVGLength = domIface('SVGLength');
    function constants(C, prefix, names) {
      names.split(' ').forEach(function (k, i) {
        Object.defineProperty(C, prefix + k, { value: i, enumerable: true });
        Object.defineProperty(C.prototype, prefix + k, { value: i, enumerable: true });
      });
    }
    constants(SVGLength, 'SVG_LENGTHTYPE_', 'UNKNOWN NUMBER PERCENTAGE EMS EXS PX CM MM IN PT PC');
    function newLength(text, el, dir, put) { var l = Object.create(SVGLength.prototype); def(l, '__l', { text: text, el: el, dir: dir, put: put }); return l; }
    function readLen(l) {
      var t = String(l.__l.text() || '0').trim(), m = /^([-+]?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?)\s*(%|[a-zA-Z]*)$/.exec(t);
      if (!m) return [0, 1];
      var i = m[2] ? UNITS.indexOf(m[2].toLowerCase()) : 1;
      return [Number(m[1]), i < 0 ? 1 : i];
    }
    function viewSize(el, dir) {
      var s = el && (el.ownerSVGElement || (el.localName === 'svg' ? el : null)), w = 0, h = 0;
      if (s) {
        var vb = (s.getAttribute('viewBox') || '').trim().split(/[\s,]+/).map(Number);
        if (vb.length === 4 && !vb.some(isNaN)) { w = vb[2]; h = vb[3]; }
        else { var r = s.getBoundingClientRect(); w = r.width; h = r.height; }
      }
      return dir === 'x' ? w : dir === 'y' ? h : Math.sqrt((w * w + h * h) / 2);
    }
    function unitPx(l, u) {
      if (u === 2) return viewSize(l.__l.el, l.__l.dir) / 100;
      if (u === 3 || u === 4) return (l.__l.el && parseFloat(getComputedStyle(l.__l.el).fontSize) || 16) * (u === 4 ? 0.5 : 1);
      return PX[u] || 1;
    }
    getter(SVGLength.prototype, 'unitType', function () { return readLen(this)[1]; });
    getter(SVGLength.prototype, 'valueInSpecifiedUnits', function () { return readLen(this)[0]; }, function (v) { this.__l.put(Number(v) + UNITS[readLen(this)[1]]); });
    getter(SVGLength.prototype, 'value', function () { var r = readLen(this); return r[0] * unitPx(this, r[1]); }, function (v) { var u = readLen(this)[1]; this.__l.put(Number(v) / unitPx(this, u) + UNITS[u]); });
    getter(SVGLength.prototype, 'valueAsString', function () { var r = readLen(this); return r[0] + UNITS[r[1]]; }, function (v) { this.__l.put(String(v)); });
    methods(SVGLength.prototype, {
      newValueSpecifiedUnits: function (u, v) { this.__l.put(Number(v) + UNITS[u]); },
      convertToSpecifiedUnits: function (u) { var v = this.value; this.__l.put(v / unitPx(this, u) + UNITS[u]); }
    });
    var length = animated('SVGAnimatedLength', {
      get: function (v) {
        if (!v.obj) v.obj = newLength(function () { var a = attrOfSpec(v); return a === null ? v.spec.def || '0' : a; }, v.el, v.spec.dir, function (t) { v.el.setAttribute(v.spec.attr, t); });
        return v.obj;
      }
    });

    // Retângulos, pontos e transformações.
    var SVGRect = domIface('SVGRect'), SVGPoint = domIface('SVGPoint'), SVGMatrix = domIface('SVGMatrix'), SVGNumber = domIface('SVGNumber');
    function fields(o, vals, put) {
      Object.keys(vals).forEach(function (k) { getter(o, k, function () { return vals[k]; }, function (v) { vals[k] = Number(v); if (put) put(vals); }); });
      return o;
    }
    function newRect(x, y, w, h, put) { return fields(Object.create(SVGRect.prototype), { x: x, y: y, width: w, height: h }, put); }
    function newPoint(x, y, put) { return fields(Object.create(SVGPoint.prototype), { x: x, y: y }, put); }
    def(SVGPoint.prototype, 'matrixTransform', function (m) { return newPoint(m.a * this.x + m.c * this.y + m.e, m.b * this.x + m.d * this.y + m.f); });
    function newMatrix(v, put) { return fields(Object.create(SVGMatrix.prototype), { a: v[0], b: v[1], c: v[2], d: v[3], e: v[4], f: v[5] }, put); }
    function m6(m) { return [m.a, m.b, m.c, m.d, m.e, m.f]; }
    function dm(m) { return new DOMMatrix(m6(m)); }
    ['multiply', 'inverse', 'translate', 'scale', 'scaleNonUniform', 'rotate', 'rotateFromVector', 'flipX', 'flipY', 'skewX', 'skewY'].forEach(function (k) {
      def(SVGMatrix.prototype, k, function (a, b) {
        var m = dm(this), r = k === 'multiply' ? m.multiply(dm(a)) : k === 'scale' ? m.scale(Number(a)) : arguments.length > 1 ? m[k](a, b) : arguments.length ? m[k](a) : m[k]();
        if (k === 'inverse' && isNaN(r.a)) throw new DOMException("Failed to execute 'inverse' on 'SVGMatrix': The matrix is not invertible.", 'InvalidStateError');
        return newMatrix(m6(r));
      });
    });
    var rect = animated('SVGAnimatedRect', {
      get: function (v) {
        var a = (attrOfSpec(v) || '').trim().split(/[\s,]+/).map(Number);
        if (a.length !== 4 || a.some(isNaN)) a = [0, 0, 0, 0];
        return newRect(a[0], a[1], a[2], a[3], function (r) { v.el.setAttribute('viewBox', r.x + ' ' + r.y + ' ' + r.width + ' ' + r.height); });
      }
    });
    var SVGPreserveAspectRatio = domIface('SVGPreserveAspectRatio');
    var ALIGN = ['', 'none', 'xMinYMin', 'xMidYMin', 'xMaxYMin', 'xMinYMid', 'xMidYMid', 'xMaxYMid', 'xMinYMax', 'xMidYMax', 'xMaxYMax'];
    var aspect = animated('SVGAnimatedPreserveAspectRatio', {
      get: function (v) {
        if (v.obj) return v.obj;
        var o = Object.create(SVGPreserveAspectRatio.prototype);
        function parts() { return (attrOfSpec(v) || 'xMidYMid meet').trim().split(/\s+/); }
        getter(o, 'align', function () { return Math.max(ALIGN.indexOf(parts()[0]), 0) || 6; }, function (x) { v.el.setAttribute(v.spec.attr, ALIGN[x] + ' ' + (parts()[1] || 'meet')); });
        getter(o, 'meetOrSlice', function () { return parts()[1] === 'slice' ? 2 : 1; }, function (x) { v.el.setAttribute(v.spec.attr, parts()[0] + ' ' + (x === 2 ? 'slice' : 'meet')); });
        return (v.obj = o);
      }
    });

    // Listas: refeitas do atributo a cada leitura; as mudanças o reescrevem.
    function listIface(name, parse, format, adopt) {
      var C = domIface(name);
      function items(l) {
        var t = l.__t(), s = l.__s;
        if (s.text !== t) { s.text = t; s.items = parse(t || '', function () { save(l); }); }
        return s.items;
      }
      function save(l) { var t = l.__s.items.map(format).join(' '); l.__s.text = t; l.__put(t); }
      function at(l, i) {
        var a = items(l);
        if (i >= a.length) throw new DOMException('The index provided (' + i + ') is greater than or equal to the maximum bound (' + a.length + ').', 'IndexSizeError');
        return a;
      }
      function enter(l, x) { return adopt(x, function () { save(l); }); }
      getter(C.prototype, 'numberOfItems', function () { return items(this).length; });
      getter(C.prototype, 'length', function () { return items(this).length; });
      methods(C.prototype, {
        clear: function () { items(this).length = 0; save(this); },
        initialize: function (x) { this.clear(); return this.appendItem(x); },
        getItem: function (i) { return at(this, i)[i]; },
        appendItem: function (x) { var a = items(this); x = enter(this, x); a.push(x); save(this); return x; },
        insertItemBefore: function (x, i) { var a = items(this); x = enter(this, x); a.splice(i, 0, x); save(this); return x; },
        replaceItem: function (x, i) { var a = at(this, i); x = enter(this, x); a[i] = x; save(this); return x; },
        removeItem: function (i) { var a = at(this, i), x = a[i]; a.splice(i, 1); save(this); return x; }
      });
      def(C.prototype, Symbol.iterator, function () { return items(this).slice()[Symbol.iterator](); });
      return function (get, put) {
        var l = Object.create(C.prototype);
        def(l, '__t', get); def(l, '__put', put); def(l, '__s', { text: null, items: [] });
        return new Proxy(l, {
          get: function (t, k) { return typeof k === 'string' && /^\d+$/.test(k) ? items(t)[k] : Reflect.get(t, k, t); },
          has: function (t, k) { return typeof k === 'string' && /^\d+$/.test(k) ? k < items(t).length : k in t; }
        });
      };
    }
    function numbers(t) { return (String(t).match(/[-+]?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?/g) || []).map(Number); }
    var pointList = listIface('SVGPointList', function (t, put) {
      var n = numbers(t), o = [];
      for (var i = 0; i + 1 < n.length; i += 2) o.push(newPoint(n[i], n[i + 1], put));
      return o;
    }, function (p) { return p.x + ',' + p.y; }, function (p, put) { return newPoint(p.x, p.y, put); });
    var SVGTransform = domIface('SVGTransform');
    var TT = ['unknown', 'matrix', 'translate', 'scale', 'rotate', 'skewX', 'skewY'];
    constants(SVGTransform, 'SVG_TRANSFORM_', 'UNKNOWN MATRIX TRANSLATE SCALE ROTATE SKEWX SKEWY');
    function transformMatrix(ty, a) {
      var m = new DOMMatrix();
      if (ty === 1) return new DOMMatrix(a.length === 6 ? a : [1, 0, 0, 1, 0, 0]);
      if (ty === 2) return m.translate(a[0] || 0, a[1] || 0);
      if (ty === 3) return m.scale(num(a[0], 1), a[1] === undefined ? num(a[0], 1) : a[1]);
      if (ty === 4) return m.translate(a[1] || 0, a[2] || 0).rotate(a[0] || 0).translate(-(a[1] || 0), -(a[2] || 0));
      if (ty === 5) return m.skewX(a[0] || 0);
      return ty === 6 ? m.skewY(a[0] || 0) : m;
    }
    function newTransform(ty, a, put) { var t = Object.create(SVGTransform.prototype); def(t, '__f', { ty: ty, a: a, put: put || function () {} }); return t; }
    getter(SVGTransform.prototype, 'type', function () { return this.__f.ty; });
    getter(SVGTransform.prototype, 'angle', function () { return this.__f.ty >= 4 ? this.__f.a[0] || 0 : 0; });
    getter(SVGTransform.prototype, 'matrix', function () { var f = this.__f; return newMatrix(m6(transformMatrix(f.ty, f.a)), function (v) { f.ty = 1; f.a = m6(v); f.put(); }); });
    function setT(t, ty, a) { t.__f.ty = ty; t.__f.a = a.map(Number); t.__f.put(); }
    methods(SVGTransform.prototype, {
      setMatrix: function (m) { setT(this, 1, m6(m)); },
      setTranslate: function (x, y) { setT(this, 2, [x, y]); },
      setScale: function (x, y) { setT(this, 3, [x, y]); },
      setRotate: function (a, x, y) { setT(this, 4, [a, x, y]); },
      setSkewX: function (a) { setT(this, 5, [a]); },
      setSkewY: function (a) { setT(this, 6, [a]); }
    });
    function product(l) {
      var m = new DOMMatrix();
      for (var i = 0; i < l.numberOfItems; i++) { var f = l.getItem(i).__f; m.multiplySelf(transformMatrix(f.ty, f.a)); }
      return m;
    }
    var transformList = listIface('SVGTransformList', function (t, put) {
      var o = [], re = /(matrix|translate|scale|rotate|skewX|skewY)\s*\(([^)]*)\)/g, m;
      while ((m = re.exec(t))) o.push(newTransform(TT.indexOf(m[1]), numbers(m[2]), put));
      return o;
    }, function (t) { return TT[t.__f.ty] + '(' + t.__f.a.join(' ') + ')'; }, function (t, put) { t.__f.put = put; return t; });
    methods(G.SVGTransformList.prototype, {
      consolidate: function () { return this.numberOfItems ? this.initialize(newTransform(1, m6(product(this)))) : null; },
      createSVGTransformFromMatrix: function (m) { return newTransform(1, m6(m)); }
    });
    function looseLength(t, put) { return newLength(function () { return t; }, null, 'x', function (v) { t = v; if (put) put(); }); }
    var lengthList = listIface('SVGLengthList', function (t, put) { return String(t).trim().split(/[\s,]+/).filter(Boolean).map(function (x) { return looseLength(x, put); }); },
      function (l) { return l.valueAsString; }, function (l, put) { return looseLength(l.valueAsString, put); });
    var stringList = listIface('SVGStringList', function (t) { return String(t).trim().split(/[\s,]+/).filter(Boolean); }, String, function (s) { return String(s); });
    function animatedList(name, make) {
      return animated(name, { get: function (v) { return v.obj || (v.obj = make(function () { return attrOfSpec(v); }, function (t) { v.el.setAttribute(v.spec.attr, t); })); } });
    }
    var transforms = animatedList('SVGAnimatedTransformList', transformList);
    var lengths = animatedList('SVGAnimatedLengthList', lengthList);

    function P(n) { return G['SVG' + n + 'Element'].prototype; }
    var EP = P('');
    str(EP, 'className', { attr: 'class' });
    getter(EP, 'ownerSVGElement', function () {
      for (var p = this.parentElement; p && p.namespaceURI === this.namespaceURI; p = p.parentElement) if (p.localName === 'svg') return p;
      return null;
    });
    getter(EP, 'viewportElement', function () { return this.ownerSVGElement; });
    getter(EP, 'tabIndex', function () {
      var t = parseInt(this.getAttribute('tabindex'), 10);
      return isNaN(t) ? (this.localName === 'a' && this.hasAttribute('href') ? 0 : -1) : t;
    }, function (v) { this.setAttribute('tabindex', v | 0); });
    ['focus', 'blur'].forEach(function (k) { if (!EP[k]) def(EP, k, G.HTMLElement.prototype[k]); });
    ['A', 'Use', 'Image', 'Script', 'TextPath', 'Pattern', 'Gradient', 'FEImage', 'MPath'].forEach(function (n) { str(P(n), 'href', { attr: 'href', href: true }); });
    str(P('A'), 'target', { attr: 'target' });
    ['download', 'ping', 'rel', 'hreflang', 'type', 'referrerPolicy'].forEach(function (k) { getter(P('A'), k, function () { return this.getAttribute(k.toLowerCase()) || ''; }, function (v) { this.setAttribute(k.toLowerCase(), v); }); });
    getter(P('A'), 'relList', function () { return relList(this); });
    // `atributo[=padrão]:direção`.
    function L(n, list) { list.split(' ').forEach(function (s) { var p = s.split(':'), q = p[0].split('='); length(P(n), q[0], { attr: q[0], dir: p[1], def: q[1] }); }); }
    var BOX = 'x:x y:y width:x height:y', AREA = 'x=-10%:x y=-10%:y width=120%:x height=120%:y';
    L('SVG', 'x:x y:y width=100%:x height=100%:y'); L('Rect', BOX + ' rx:x ry:y'); L('Circle', 'cx:x cy:y r:d'); L('Ellipse', 'cx:x cy:y rx:x ry:y');
    L('Line', 'x1:x y1:y x2:x y2:y'); L('Use', BOX); L('Image', BOX); L('ForeignObject', BOX); L('Pattern', BOX); L('Mask', AREA); L('Filter', AREA);
    L('LinearGradient', 'x1:x y1:y x2=100%:x y2:y'); L('RadialGradient', 'cx=50%:x cy=50%:y r=50%:d fx=50%:x fy=50%:y fr:d');
    L('Marker', 'refX:x refY:y markerWidth=3:x markerHeight=3:y'); L('TextPath', 'startOffset:x'); L('TextContent', 'textLength:x');
    ['x', 'y', 'dx', 'dy'].forEach(function (k) { lengths(P('TextPositioning'), k, { attr: k }); });
    number(P('Stop'), 'offset', { attr: 'offset' });
    number(P('Geometry'), 'pathLength', { attr: 'pathLength' });
    var UNIT = ['userSpaceOnUse', 'objectBoundingBox'];
    [['Gradient', 'gradientUnits', UNIT, 2], ['Gradient', 'spreadMethod', ['pad', 'reflect', 'repeat'], 1], ['ClipPath', 'clipPathUnits', UNIT, 1], ['Mask', 'maskUnits', UNIT, 2],
      ['Mask', 'maskContentUnits', UNIT, 1], ['Pattern', 'patternUnits', UNIT, 2], ['Pattern', 'patternContentUnits', UNIT, 1], ['Filter', 'filterUnits', UNIT, 2],
      ['Filter', 'primitiveUnits', UNIT, 1], ['Marker', 'markerUnits', ['userSpaceOnUse', 'strokeWidth'], 2], ['TextContent', 'lengthAdjust', ['spacing', 'spacingAndGlyphs'], 1]
    ].forEach(function (e) { enumeration(P(e[0]), e[1], { attr: e[1], values: e[2], def: e[3] }); });
    transforms(P('Gradient'), 'gradientTransform', { attr: 'gradientTransform' });
    transforms(P('Pattern'), 'patternTransform', { attr: 'patternTransform' });
    transforms(P('Graphics'), 'transform', { attr: 'transform' });
    ['SVG', 'Symbol', 'Marker', 'Pattern', 'View'].forEach(function (n) { rect(P(n), 'viewBox', { attr: 'viewBox' }); aspect(P(n), 'preserveAspectRatio', { attr: 'preserveAspectRatio' }); });
    aspect(P('Image'), 'preserveAspectRatio', { attr: 'preserveAspectRatio' });
    ['requiredExtensions', 'systemLanguage'].forEach(function (k) {
      getter(P('Graphics'), k, function () { var el = this; return stringList(function () { return el.getAttribute(k); }, function (t) { el.setAttribute(k, t); }); });
    });
    ['Polyline', 'Polygon'].forEach(function (n) {
      ['points', 'animatedPoints'].forEach(function (k) {
        getter(P(n), k, function () {
          var el = this;
          if (!el.__points) def(el, '__points', pointList(function () { return el.getAttribute('points'); }, function (t) { el.setAttribute('points', t); }));
          return el.__points;
        });
      });
    });
    ['type', 'media', 'title'].forEach(function (k) { getter(P('Style'), k, function () { return this.getAttribute(k) || ''; }, function (v) { this.setAttribute(k, v); }); });
    getter(P('Style'), 'disabled', function () { var s = this.sheet; return !!s && s.disabled; }, function (v) { var s = this.sheet; if (s) s.disabled = v; });

    // ------------------------------------------- geometria das formas
    function ellipsePath(cx, cy, rx, ry) {
      if (!(rx > 0) || !(ry > 0)) return 'M' + cx + ' ' + cy;
      function arc(x, y) { return 'A' + [rx, ry, 0, 0, 1, x, y].join(' '); }
      return 'M' + (cx + rx) + ' ' + cy + arc(cx, cy + ry) + arc(cx - rx, cy) + arc(cx, cy - ry) + arc(cx + rx, cy) + 'Z';
    }
    function rectPath(x, y, w, h, a, b) {
      a = Math.min(a, w / 2); b = Math.min(b, h / 2);
      if (!(a > 0 && b > 0)) return 'M' + x + ' ' + y + 'H' + (x + w) + 'V' + (y + h) + 'H' + x + 'Z';
      function arc(px, py) { return 'A' + [a, b, 0, 0, 1, px, py].join(' '); }
      return 'M' + (x + a) + ' ' + y + 'H' + (x + w - a) + arc(x + w, y + b) + 'V' + (y + h - b) + arc(x + w - a, y + h) + 'H' + (x + a) + arc(x, y + h - b) + 'V' + (y + b) + arc(x + a, y) + 'Z';
    }
    function shape(el) {
      function v(n) { return el[n].baseVal.value; }
      // Um raio ausente (`auto`) copia o outro.
      function radii() { var a = v('rx'), b = v('ry'); return [el.hasAttribute('rx') ? a : b, el.hasAttribute('ry') ? b : a]; }
      var r;
      switch (el.localName) {
        case 'path': return el.getAttribute('d') || '';
        case 'line': return 'M' + v('x1') + ' ' + v('y1') + 'L' + v('x2') + ' ' + v('y2');
        case 'circle': return ellipsePath(v('cx'), v('cy'), v('r'), v('r'));
        case 'ellipse': r = radii(); return ellipsePath(v('cx'), v('cy'), r[0], r[1]);
        case 'rect': r = radii(); return rectPath(v('x'), v('y'), v('width'), v('height'), r[0], r[1]);
        case 'polyline': case 'polygon':
          var n = numbers(el.getAttribute('points') || '');
          if (n.length % 2) n.pop();
          if (!n.length) return '';
          return 'M' + n.slice(0, 2).join(' ') + (n.length > 2 ? 'L' + n.slice(2).join(' ') : '') + (el.localName === 'polygon' ? 'Z' : '');
      }
      return '';
    }
    function ownT(el) { return el.transform ? product(el.transform.baseVal) : new DOMMatrix(); }
    // Da caixa do `<svg>` para as unidades do `viewBox`.
    function viewT(svg) {
      var m = new DOMMatrix(), vb = svg.viewBox.baseVal, r = svg.getBoundingClientRect();
      if (svg.ownerSVGElement) { m.translateSelf(svg.x.baseVal.value, svg.y.baseVal.value); r = { width: svg.width.baseVal.value, height: svg.height.baseVal.value }; }
      if (!(vb.width > 0 && vb.height > 0) || !r.width || !r.height) return m;
      var sx = r.width / vb.width, sy = r.height / vb.height, pa = svg.preserveAspectRatio.baseVal, al = pa.align;
      if (al !== 1) {
        var s = pa.meetOrSlice === 2 ? Math.max(sx, sy) : Math.min(sx, sy);
        m.translateSelf((r.width - vb.width * s) * ((al - 2) % 3) / 2, (r.height - vb.height * s) * Math.floor((al - 2) / 3) / 2);
        sx = sy = s;
      }
      return m.scaleSelf(sx, sy).translateSelf(-vb.x, -vb.y);
    }
    function stepT(el) { return el.localName === 'svg' ? viewT(el) : ownT(el); }
    // Até o `<svg>` mais próximo (inclusive a transformação dele).
    function ctm(el) {
      var m = stepT(el);
      if (el.localName === 'svg' && !el.ownerSVGElement) return m;
      for (var p = el.parentElement; p && p.namespaceURI === el.namespaceURI; p = p.parentElement) {
        m = stepT(p).multiply(m);
        if (p.localName === 'svg') break;
      }
      return m;
    }
    var ruler = null;
    function textWidth(el, t) {
      t = t === undefined ? el.textContent.trim().replace(/\s+/g, ' ') : t;
      if (!ruler) ruler = D.createElement('canvas').getContext('2d');
      var cs = getComputedStyle(el);
      ruler.font = cs.fontStyle + ' ' + cs.fontWeight + ' ' + cs.fontSize + ' ' + cs.fontFamily;
      return ruler.measureText(t).width;
    }
    function boxOf(el, depth) {
      depth = depth || 0;
      if (depth > 32) return null;
      if (el instanceof G.SVGGeometryElement) return N.pathBox(shape(el));
      var n = el.localName;
      if (n === 'image' || n === 'foreignObject') return [el.x.baseVal.value, el.y.baseVal.value, el.width.baseVal.value, el.height.baseVal.value];
      if (n === 'text' || n === 'tspan' || n === 'textPath') {
        // Pela largura da fonte, numa linha só: o desenho das letras não
        // está disponível aqui.
        if (!el.textContent.trim()) return null;
        var fs = parseFloat(getComputedStyle(el).fontSize) || 16, w = textWidth(el), an = el.getAttribute('text-anchor');
        function first(l) { l = l && l.baseVal; return l && l.numberOfItems ? l.getItem(0).value : 0; }
        return [first(el.x) - (an === 'middle' ? w / 2 : an === 'end' ? w : 0), first(el.y) - fs * 0.93, w, fs * 1.17];
      }
      if (n === 'use') {
        var ref = D.getElementById(el.href.baseVal.slice(1)), b = ref && !ref.contains(el) && boxOf(ref, depth + 1);
        return b ? [b[0] + el.x.baseVal.value, b[1] + el.y.baseVal.value, b[2], b[3]] : null;
      }
      if (n === 'defs' || n === 'clipPath') return null;
      var out = null;
      for (var c = el.firstElementChild; c; c = c.nextElementSibling) {
        if (!(c instanceof G.SVGGraphicsElement) || c.localName === 'symbol' || getComputedStyle(c).display === 'none') continue;
        var k = boxOf(c, depth + 1);
        if (!k) continue;
        var q = DOMQuad.fromRect({ x: k[0], y: k[1], width: k[2], height: k[3] }), m = stepT(c);
        k = new DOMQuad(m.transformPoint(q.p1), m.transformPoint(q.p2), m.transformPoint(q.p3), m.transformPoint(q.p4)).getBounds();
        if (!out) out = [k.left, k.top, k.right, k.bottom];
        else out = [Math.min(out[0], k.left), Math.min(out[1], k.top), Math.max(out[2], k.right), Math.max(out[3], k.bottom)];
      }
      return out && [out[0], out[1], out[2] - out[0], out[3] - out[1]];
    }
    methods(P('Graphics'), {
      getBBox: function () { var b = boxOf(this) || [0, 0, 0, 0]; return newRect(b[0], b[1], b[2], b[3]); },
      getCTM: function () { return this.isConnected && (this.ownerSVGElement || this.localName === 'svg') ? newMatrix(m6(ctm(this))) : null; },
      getScreenCTM: function () {
        if (!this.isConnected) return null;
        var m = ctm(this), s = this.ownerSVGElement || this;
        while (s.ownerSVGElement) { s = s.ownerSVGElement; m = ctm(s).multiply(m); }
        var r = s.getBoundingClientRect();
        return newMatrix(m6(new DOMMatrix().translate(r.left, r.top).multiply(m)));
      }
    });
    methods(P('Geometry'), {
      getTotalLength: function () { return N.pathLength(shape(this)); },
      getPointAtLength: function (l) { var p = N.pathPoint(shape(this), Number(l)); return newPoint(p[0], p[1]); },
      isPointInFill: function (p) { return N.pathHit(shape(this), Number(p && p.x || 0), Number(p && p.y || 0), this.getAttribute('fill-rule') === 'evenodd'); }
    });
    methods(P('TextContent'), {
      getComputedTextLength: function () { return textWidth(this); },
      getNumberOfChars: function () { return this.textContent.length; },
      getSubStringLength: function (i, n) { return textWidth(this, this.textContent.substr(i, n)); }
    });
    methods(P('SVG'), {
      createSVGPoint: function () { return newPoint(0, 0); },
      createSVGMatrix: function () { return newMatrix([1, 0, 0, 1, 0, 0]); },
      createSVGRect: function () { return newRect(0, 0, 0, 0); },
      createSVGNumber: function () { return fields(Object.create(SVGNumber.prototype), { value: 0 }); },
      createSVGLength: function () { return looseLength('0'); },
      createSVGTransform: function () { return newTransform(1, [1, 0, 0, 1, 0, 0]); },
      createSVGTransformFromMatrix: function (m) { return newTransform(1, m6(m)); },
      getElementById: function (id) { return this.querySelector('#' + CSS.escape(String(id))); }
    });
  })();
