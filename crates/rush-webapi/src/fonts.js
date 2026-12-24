  // `document.fonts` e `FontFace`, colado no prelúdio na marca
  // `@dom:fontes@`. Os estados vêm do lado Rust (fontset.rs), por id; aqui
  // ficam os objetos, as promessas e os eventos.
  var FACE_STATUS = ['unloaded', 'loading', 'loaded', 'error'];
  var faceObjs = Object.create(null);
  function FontFace(family, src, desc) {
    if (!new.target) throw new TypeError("Failed to construct 'FontFace': Please use the 'new' operator.");
    if (arguments.length < 2) throw new TypeError("Failed to construct 'FontFace': 2 arguments required, but only " + arguments.length + ' present.');
    var isData = typeof src === 'object' && src !== null && (src instanceof ArrayBuffer || ArrayBuffer.isView(src));
    var d = desc || {}, css = '';
    [['style', 'font-style'], ['weight', 'font-weight'], ['unicodeRange', 'unicode-range'], ['display', 'font-display'], ['sizeAdjust', 'size-adjust'],
      ['ascentOverride', 'ascent-override'], ['descentOverride', 'descent-override'], ['lineGapOverride', 'line-gap-override']].forEach(function (p) {
      if (d[p[0]] !== undefined) css += p[1] + ':' + d[p[0]] + ';';
    });
    var id = N.fontNew(String(family), isData ? src : String(src), css);
    faceInit(this, id);
    this._d = Object.assign(this._d, { family: String(family) });
    if (d.stretch !== undefined) this._d.stretch = String(d.stretch);
    if (d.featureSettings !== undefined) this._d.featureSettings = String(d.featureSettings);
    if (id === null) {
      def(this, '_bad', true);
      this._rej(new DOMException("Failed to construct 'FontFace': The source provided ('" + String(src).slice(0, 100) + "') could not be parsed as a value list.", 'SyntaxError'));
    } else if (isData) this.load();
  }
  function faceInit(f, id) {
    var info = id === null ? ['', 'normal', 'normal', 'U+0-10FFFF', 'auto'] : N.fontInfo(id);
    def(f, '_id', id); def(f, '_bad', false); def(f, '_done', false);
    def(f, '_d', { family: info[0], style: info[1], weight: info[2], unicodeRange: info[3], display: info[4], stretch: 'normal', featureSettings: 'normal', variant: 'normal' });
    var p = new Promise(function (res, rej) { def(f, '_res', res); def(f, '_rej', rej); });
    // Ninguém é obrigado a olhar `loaded`: a falha não é "não tratada".
    p.catch(function () {});
    def(f, '_loaded', p);
    if (id !== null) { faceObjs[id] = f; faceSettle(f); }
    return f;
  }
  function faceOf(id) { return faceObjs[id] || faceInit(Object.create(FontFace.prototype), id); }
  function faceSettle(f) {
    var s = N.fontStatus(f._id);
    if (f._done || s < 2) return;
    def(f, '_done', true);
    if (s === 2) f._res(f); else f._rej(new DOMException('A network error occurred.', 'NetworkError'));
  }
  Object.defineProperty(FontFace.prototype, Symbol.toStringTag, { value: 'FontFace', configurable: true });
  ['family', 'style', 'weight', 'stretch', 'unicodeRange', 'variant', 'featureSettings', 'display'].forEach(function (k) {
    getter(FontFace.prototype, k, function () { return this._d[k]; });
  });
  getter(FontFace.prototype, 'status', function () { return this._bad ? 'error' : FACE_STATUS[N.fontStatus(this._id)]; });
  getter(FontFace.prototype, 'loaded', function () { return this._loaded; });
  def(FontFace.prototype, 'load', function () {
    if (!this._bad) { N.fontLoad(this._id); }
    return this._loaded;
  });
  G.FontFace = FontFace;

  var fonts = Object.create(ETP);
  var fontsBusy = false, fontsSeen = Object.create(null), readyDone = null, fontsReady;
  function newReady() { fontsReady = new Promise(function (r) { readyDone = r; }); }
  newReady();
  function fontIds() { return N.fontList().filter(function (_, i) { return i % 2 === 0; }); }
  function setFaces() { return fontIds().map(faceOf); }
  function idOfFace(f, what) {
    if (!(f instanceof FontFace)) throw new TypeError("Failed to execute '" + what + "' on 'FontFaceSet': parameter 1 is not of type 'FontFace'.");
    return f._bad ? -1 : f._id;
  }
  function matchFaces(font, text, what) {
    var ids = N.fontMatch(String(font), text === undefined ? ' ' : String(text));
    if (!ids) throw new DOMException("Failed to execute '" + what + "' on 'FontFaceSet': Could not resolve '" + font + "' as a font.", 'SyntaxError');
    return ids.map(faceOf);
  }
  getter(fonts, 'status', function () { return fontsBusy ? 'loading' : 'loaded'; });
  getter(fonts, 'size', function () { return fontIds().length; });
  getter(fonts, 'ready', function () { return fontsReady; });
  methods(fonts, {
    check: function (font, text) { return matchFaces(font, text, 'check').every(function (f) { return f.status === 'loaded'; }); },
    load: function (font, text) {
      try { return Promise.all(matchFaces(font, text, 'load').map(function (f) { return f.load(); })); } catch (e) { return rejected(e); }
    },
    add: function (f) {
      var id = idOfFace(f, 'add');
      if (id < 0 || fonts.has(f)) return this;
      N.fontAdd(id, true);
      return this;
    },
    delete: function (f) { var id = idOfFace(f, 'delete'); return id >= 0 && N.fontAdd(id, false); },
    clear: function () { fontIds().forEach(function (id) { N.fontAdd(id, false); }); },
    has: function (f) { return fontIds().indexOf(idOfFace(f, 'has')) >= 0; },
    forEach: function (fn, t) { setFaces().forEach(function (f) { fn.call(t, f, f, fonts); }); },
    values: function () { return setFaces().values(); },
    keys: function () { return setFaces().values(); },
    entries: function () { return setFaces().map(function (f) { return [f, f]; }).values(); }
  });
  def(fonts, Symbol.iterator, fonts.values);
  function fontEvent(type, list) { dispatch(fonts, trusted(G.FontFaceSetLoadEvent, type, { fontfaces: list })); }
  // Algum estado mudou: acerta as promessas e conta ao conjunto.
  function fontsChanged() {
    for (var id in faceObjs) faceSettle(faceObjs[id]);
    var list = N.fontList(), busy = false, ok = [], bad = [];
    for (var i = 0; i < list.length; i += 2) {
      var s = list[i + 1], old = fontsSeen[list[i]] || 0;
      if (s === 1) busy = true;
      else if (s !== old && s >= 2) (s === 2 ? ok : bad).push(faceOf(list[i]));
      if (s !== 1) fontsSeen[list[i]] = s;
    }
    if (busy || ok.length || bad.length) {
      if (!fontsBusy) {
        fontsBusy = true;
        if (!readyDone) newReady();
        fontEvent('loading', []);
      }
    }
    if (busy || !fontsBusy) return;
    fontsBusy = false;
    fontEvent('loadingdone', ok);
    if (bad.length) fontEvent('loadingerror', bad);
  }
  // Com o layout pronto e nada carregando, `ready` se cumpre.
  function fontsLaidOut() {
    if (fontsBusy || !readyDone) return;
    var done = readyDone;
    readyDone = null;
    done(fonts);
  }
