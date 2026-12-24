  // Interfaces que os scripts esperam encontrar e que não têm arquivo
  // próprio: listas de arquivos e transferência de dados, retângulos e
  // textos em lista, medição de desempenho, validação de formulários,
  // faixas de texto (WebVTT), imagens fora da tela... Colado no prelúdio na
  // marca @dom:interfaces@ (vê os auxiliares de lá).

  // ------------------------------------------------ listas indexadas
  // Troca os itens de uma lista com índices próprios, só de leitura.
  function setItems(list, items) {
    var old = list._l ? list._l.length : 0;
    def(list, '_l', items);
    for (var i = 0; i < items.length; i++) Object.defineProperty(list, i, { value: items[i], enumerable: true, configurable: true });
    for (; i < old; i++) delete list[i];
    return list;
  }
  function itemsOf(l) { return l && l._l || illegalInvocation(); }
  function itemsIface(name, parent) {
    var C = domIface(name, parent);
    getter(C.prototype, 'length', function () { return itemsOf(this).length; });
    def(C.prototype, 'item', function (i) {
      var l = itemsOf(this);
      if (!arguments.length) throw new TypeError("Failed to execute 'item' on '" + name + "': 1 argument required, but only 0 present.");
      i = i >>> 0;
      return i < l.length ? l[i] : null;
    });
    def(C.prototype, Symbol.iterator, Array.prototype[Symbol.iterator]);
    return C;
  }
  function listOf(C, items) { return setItems(Object.create(C.prototype), items); }

  var DOMRectList = itemsIface('DOMRectList');
  [G.Element.prototype, G.Range.prototype].forEach(function (P) {
    var rects = P.getClientRects;
    def(P, 'getClientRects', function () { return listOf(DOMRectList, rects.call(this)); });
  });
  var DOMStringList = itemsIface('DOMStringList');
  def(DOMStringList.prototype, 'contains', function (s) { return itemsOf(this).indexOf(String(s)) >= 0; });
  location.ancestorOrigins = listOf(DOMStringList, FR ? FR[3] : []);

  // ------------------------------------------- arquivos e transferência
  var FileList = itemsIface('FileList');
  function fileList(items) {
    return listOf(FileList, items.map(function (f) { return new G.File([bytes(f[2])], f[0], { type: f[1], lastModified: f[3] }); }));
  }
  getter(G.HTMLInputElement.prototype, 'files', function () {
    var seq = N.inputFilesSeq(this);
    if (seq === null) return null;
    var c = this.__files;
    if (!c || c[0] !== seq) { c = [seq, fileList(N.inputFiles(this))]; def(this, '__files', c); }
    return c[1];
  }, function (v) {
    if (N.inputFilesSeq(this) === null || v === null) return;
    if (!(v instanceof FileList)) throw new TypeError("Failed to set the 'files' property on 'HTMLInputElement': Failed to convert value to 'FileList'.");
    N.setInputFiles(this, itemsOf(v).map(function (f) { return [f.name, f.type, f._b, f.lastModified]; }));
    def(this, '__files', [N.inputFilesSeq(this), v]);
  });

  // `DataTransfer`: os dados de um arraste, de uma colagem ou montados pelo
  // próprio script (`new DataTransfer()`, para preencher `input.files`).
  var DataTransferItem = domIface('DataTransferItem');
  function dtItem(kind, type, data) { var i = Object.create(DataTransferItem.prototype); def(i, '_d', { kind: kind, type: type, data: data }); return i; }
  function dtOf(i) { return i && i._d || illegalInvocation(); }
  getter(DataTransferItem.prototype, 'kind', function () { return dtOf(this).kind; });
  getter(DataTransferItem.prototype, 'type', function () { return dtOf(this).type; });
  methods(DataTransferItem.prototype, {
    getAsString: function (cb) {
      var d = dtOf(this);
      if (d.kind === 'string' && typeof cb === 'function') setTimeout(function () { callListener(cb, undefined, d.data); }, 0);
    },
    getAsFile: function () { var d = dtOf(this); return d.kind === 'file' ? d.data : null; },
    webkitGetAsEntry: function () { dtOf(this); return null; }
  });
  var DataTransferItemList = itemsIface('DataTransferItemList');
  delete DataTransferItemList.prototype.item;
  function dtSync(dt, items) {
    setItems(dt._v.items, items);
    setItems(dt._v.files, items.filter(function (i) { return i._d.kind === 'file'; }).map(function (i) { return i._d.data; }));
  }
  methods(DataTransferItemList.prototype, {
    add: function (data, type) {
      var l = itemsOf(this).slice(), item;
      if (data instanceof G.File) item = dtItem('file', data.type, data);
      else {
        if (arguments.length < 2) throw new TypeError("Failed to execute 'add' on 'DataTransferItemList': parameter 1 is not of type 'File'.");
        type = String(type).toLowerCase();
        if (l.some(function (i) { return i._d.kind === 'string' && i._d.type === type; })) throw new DOMException("Failed to execute 'add' on 'DataTransferItemList': An item already exists for type '" + type + "'.", 'NotSupportedError');
        item = dtItem('string', type, String(data));
      }
      l.push(item);
      dtSync(this._dt, l);
      return item;
    },
    remove: function (i) { var l = itemsOf(this).slice(); i = i >>> 0; if (i < l.length) { l.splice(i, 1); dtSync(this._dt, l); } },
    clear: function () { itemsOf(this); dtSync(this._dt, []); }
  });
  var EFFECTS = ['none', 'copy', 'copyLink', 'copyMove', 'link', 'linkMove', 'move', 'all', 'uninitialized'];
  var DataTransfer = domIface('DataTransfer', null, function DataTransfer() {
    if (!new.target) throw new TypeError("Failed to construct 'DataTransfer': Please use the 'new' operator.");
    var items = listOf(DataTransferItemList, []);
    def(items, '_dt', this);
    def(this, '_v', { items: items, files: listOf(FileList, []), dropEffect: 'none', effectAllowed: 'none' });
  });
  slots(DataTransfer.prototype, 'items files');
  slots(DataTransfer.prototype, 'dropEffect effectAllowed', {
    dropEffect: function (v, old) { return ['none', 'copy', 'link', 'move'].indexOf(v) < 0 ? old : v; },
    effectAllowed: function (v, old) { return EFFECTS.indexOf(v) < 0 ? old : v; }
  });
  getter(DataTransfer.prototype, 'types', function () {
    var out = [], file = false;
    itemsOf(this.items).forEach(function (i) { if (i._d.kind === 'file') file = true; else out.push(i._d.type); });
    if (file) out.push('Files');
    return Object.freeze(out);
  });
  function dtFormat(f) { f = String(f).toLowerCase(); return f === 'text' ? 'text/plain' : f === 'url' ? 'text/uri-list' : f; }
  methods(DataTransfer.prototype, {
    getData: function (format) {
      if (!arguments.length) throw new TypeError("Failed to execute 'getData' on 'DataTransfer': 1 argument required, but only 0 present.");
      var type = dtFormat(format), one = String(format).toLowerCase() === 'url';
      var i = itemsOf(this.items).filter(function (x) { return x._d.kind === 'string' && x._d.type === type; })[0];
      if (!i) return '';
      if (!one) return i._d.data;
      return i._d.data.split(/\r?\n/).filter(function (l) { return l && l[0] !== '#'; })[0] || '';
    },
    setData: function (format, data) {
      if (arguments.length < 2) throw new TypeError("Failed to execute 'setData' on 'DataTransfer': 2 arguments required, but only " + arguments.length + ' present.');
      var type = dtFormat(format);
      var l = itemsOf(this.items).filter(function (x) { return x._d.kind !== 'string' || x._d.type !== type; });
      l.push(dtItem('string', type, String(data)));
      dtSync(this, l);
    },
    clearData: function (format) {
      var type = format === undefined ? null : dtFormat(format);
      dtSync(this, itemsOf(this.items).filter(function (x) { return x._d.kind === 'file' || type !== null && x._d.type !== type; }));
    },
    setDragImage: function () {}
  });

  var DOMStringMap = domIface('DOMStringMap');

  // ------------------------------------------------- objetos com classe
  // `window.screen` & cia. nascem como objetos simples; aqui ganham a
  // interface: métodos e atributos no protótipo, a instância sem nada.
  function promote(name, obj, parent, skip) {
    var C = domIface(name, parent), P = C.prototype;
    Object.getOwnPropertyNames(obj).forEach(function (k) {
      var d = Object.getOwnPropertyDescriptor(obj, k);
      if (!delete obj[k] || skip && skip.indexOf(k) >= 0) return;
      if (/^on/.test(k)) defineHandler(P, k.slice(2));
      else if (typeof d.value === 'function') def(P, k, d.value);
      else getter(P, k, function () {
        if (this !== obj) throw new TypeError('Illegal invocation');
        return d.get ? d.get.call(obj) : d.value;
      }, d.set);
    });
    Object.setPrototypeOf(obj, P);
    return C;
  }
  var ET = ['addEventListener', 'removeEventListener', 'dispatchEvent'];
  promote('ScreenOrientation', G.screen.orientation, G.EventTarget, ET);
  methods(G.ScreenOrientation.prototype, {
    lock: function () { return rejected(new DOMException('screen.orientation.lock() is not available on this device.', 'NotSupportedError')); },
    unlock: function () {}
  });
  promote('History', G.history, null);
  promote('Screen', G.screen, G.EventTarget, ET);
  promote('VisualViewport', G.visualViewport, G.EventTarget, ET);
  promote('Crypto', G.crypto, null);
  promote('SubtleCrypto', G.crypto.subtle, null);
  promote('Performance', G.performance, G.EventTarget, ET);
  slots(CryptoKey.prototype, 'type extractable algorithm usages');
  domIface('TextMetrics');
  fields(G.TextMetrics.prototype, 'width actualBoundingBoxLeft actualBoundingBoxRight fontBoundingBoxAscent fontBoundingBoxDescent actualBoundingBoxAscent actualBoundingBoxDescent emHeightAscent emHeightDescent hangingBaseline alphabeticBaseline ideographicBaseline');
  var FontFaceSet = domIface('FontFaceSet', G.EventTarget);
  (function (fonts) {
    Object.getOwnPropertyNames(fonts).concat(Symbol.iterator).forEach(function (k) {
      var d = Object.getOwnPropertyDescriptor(fonts, k);
      delete fonts[k];
      Object.defineProperty(FontFaceSet.prototype, k, d);
    });
    ['loading', 'loadingdone', 'loadingerror'].forEach(function (t) { defineHandler(FontFaceSet.prototype, t); });
    Object.setPrototypeOf(fonts, FontFaceSet.prototype);
  })(D.fonts);

  var IdleDeadline = domIface('IdleDeadline');
  getter(IdleDeadline.prototype, 'didTimeout', function () { this._end || illegalInvocation(); return false; });
  def(IdleDeadline.prototype, 'timeRemaining', function () { return Math.max(0, (this._end || illegalInvocation()) - N.now()); });
  // O ocioso dura até perto do próximo quadro: um laço
  // `while (prazo.timeRemaining() > 0)` tem de acabar.
  function idleDeadline() { var d = Object.create(IdleDeadline.prototype); def(d, '_end', N.now() + 12); return d; }

  // ------------------------------------------------------ desempenho
  slots(PerformanceEntry.prototype, 'name entryType startTime duration');
  def(PerformanceEntry.prototype, 'toJSON', function () {
    var o = { name: this.name, entryType: this.entryType, startTime: this.startTime, duration: this.duration };
    if ('detail' in this) o.detail = this.detail;
    return o;
  });
  var perfEntries = [];
  var perfObservers = [];
  function perfEntry(C, v) { var e = Object.create(C.prototype); def(e, '_v', v); return e; }
  function perfAdd(e) {
    perfEntries.push(e);
    if (perfEntries.length > 1000) perfEntries.shift();
    perfTell(e);
    return e;
  }
  function perfTell(e) { perfObservers.forEach(function (o) { if (o._types.indexOf(e.entryType) >= 0) perfQueue(o, e); }); }
  function perfQueue(o, e) {
    o._q.push(e);
    if (o._task) return;
    def(o, '_task', true);
    N.postTask(function () {
      def(o, '_task', false);
      var l = o._q;
      if (!l.length) return;
      def(o, '_q', []);
      callListener(function () { return o._cb.call(o, perfList(l), o); }, o);
    });
  }
  function perfDetail(o, what) {
    if (!o || o.detail == null) return null;
    try { return structuredClone(o.detail); } catch (e) { throw new DOMException("Failed to execute '" + what + "' on 'Performance': " + e.message, 'DataCloneError'); }
  }
  domIface('PerformanceMark', PerformanceEntry, function PerformanceMark(name, o) {
    if (!new.target) throw new TypeError("Failed to construct 'PerformanceMark': Please use the 'new' operator.");
    if (!arguments.length) throw new TypeError("Failed to construct 'PerformanceMark': 1 argument required, but only 0 present.");
    name = String(name);
    if (name in PerformanceTiming.prototype && name !== 'toJSON') throw new DOMException("Failed to construct 'PerformanceMark': '" + name + "' is part of the PerformanceTiming interface, and cannot be used as a mark name.", 'SyntaxError');
    var t = o && o.startTime !== undefined ? Number(o.startTime) : N.now();
    if (t < 0) throw new TypeError("Failed to construct 'PerformanceMark': '" + name + "' cannot have a negative start time.");
    def(this, '_v', { name: name, entryType: 'mark', startTime: t, duration: 0, detail: perfDetail(o, 'mark') });
  });
  domIface('PerformanceMeasure', PerformanceEntry);
  slots(G.PerformanceMark.prototype, 'detail');
  slots(G.PerformanceMeasure.prototype, 'detail');
  domIface('PerformancePaintTiming', PerformanceEntry);
  // Pedidos de rede da página. Sem a permissão do servidor
  // (`Timing-Allow-Origin`), os detalhes ficam em zero; os tempos de DNS e de
  // conexão não chegam aqui e valem `fetchStart`, como numa conexão já aberta.
  var RES_FIELDS = 'initiatorType nextHopProtocol renderBlockingStatus deliveryType workerStart redirectStart redirectEnd fetchStart domainLookupStart domainLookupEnd connectStart connectEnd secureConnectionStart requestStart responseStart responseEnd transferSize encodedBodySize decodedBodySize responseStatus serverTiming';
  slots(PerformanceResourceTiming.prototype, RES_FIELDS);
  def(PerformanceResourceTiming.prototype, 'toJSON', function () {
    var o = PerformanceEntry.prototype.toJSON.call(this), self = this;
    RES_FIELDS.split(' ').forEach(function (k) { o[k] = self[k]; });
    return o;
  });
  var resEntries = [], resWaiting = [], resLimit = 250;
  function resourceEntry(t) {
    var open = t[9], at = open ? t[2] : 0;
    return perfEntry(PerformanceResourceTiming, {
      name: t[0], entryType: 'resource', startTime: t[2], duration: t[4] - t[2],
      initiatorType: t[1], nextHopProtocol: '', renderBlockingStatus: 'non-blocking', deliveryType: open && t[8] ? 'cache' : '',
      workerStart: 0, redirectStart: 0, redirectEnd: 0, fetchStart: t[2],
      domainLookupStart: at, domainLookupEnd: at, connectStart: at, connectEnd: at, secureConnectionStart: /^https:/.test(t[0]) ? at : 0,
      requestStart: at, responseStart: open ? t[3] : 0, responseEnd: t[4],
      transferSize: open && !t[8] ? t[6] + 300 : 0, encodedBodySize: open ? t[6] : 0, decodedBodySize: open ? t[7] : 0,
      responseStatus: open ? t[5] : 0, serverTiming: []
    });
  }
  // O que terminou desde a última vez. Lista cheia: os novos esperam o
  // `resourcetimingbufferfull` dar a chance de a esvaziar.
  function perfPull() {
    N.takeTimings().forEach(function (t) {
      var e = resourceEntry(t);
      perfTell(e);
      if (resEntries.length < resLimit) { resEntries.push(e); return; }
      if (resWaiting.push(e) > 1) return;
      N.postTask(function () {
        while (resWaiting.length) {
          if (resEntries.length >= resLimit) dispatch(G.performance, trusted(Event, 'resourcetimingbufferfull', {}));
          var fit = resWaiting.splice(0, Math.max(0, resLimit - resEntries.length));
          resEntries = resEntries.concat(fit);
          if (!fit.length) resWaiting = [];
        }
      });
    });
  }
  defineHandler(G.Performance.prototype, 'resourcetimingbufferfull');
  function perfAll() { perfPull(); return [navEntry].concat(perfEntries, resEntries).sort(function (a, b) { return a.startTime - b.startTime; }); }
  function perfTime(m) {
    if (typeof m === 'number') return m;
    m = String(m);
    for (var i = perfEntries.length - 1; i >= 0; i--) if (perfEntries[i].entryType === 'mark' && perfEntries[i].name === m) return perfEntries[i].startTime;
    if (m in PerformanceTiming.prototype && m !== 'toJSON') {
      if (m === 'navigationStart') return 0;
      if (timingObj[m]) return timingObj[m] - timingObj.navigationStart;
      throw new DOMException("Failed to execute 'measure' on 'Performance': '" + m + "' is empty: either the event hasn't happened yet, or it would provide cross-origin timing information.", 'InvalidAccessError');
    }
    throw new DOMException("Failed to execute 'measure' on 'Performance': The mark '" + m + "' does not exist.", 'SyntaxError');
  }
  function perfDrop(type, n) {
    perfEntries = perfEntries.filter(function (m) { return m.entryType !== type || n !== undefined && m.name !== String(n); });
  }
  methods(G.Performance.prototype, {
    mark: function (name, o) {
      if (!arguments.length) throw new TypeError("Failed to execute 'mark' on 'Performance': 1 argument required, but only 0 present.");
      return perfAdd(new G.PerformanceMark(name, o));
    },
    measure: function (name, a, b) {
      if (!arguments.length) throw new TypeError("Failed to execute 'measure' on 'Performance': 1 argument required, but only 0 present.");
      var o = a !== null && typeof a === 'object' ? a : null;
      if (o && ['start', 'end', 'duration', 'detail'].some(function (k) { return o[k] !== undefined; })) {
        if (b !== undefined) throw new TypeError("Failed to execute 'measure' on 'Performance': If a non-empty PerformanceMeasureOptions object was passed, |end_mark| must not be passed.");
        if (o.start === undefined && o.end === undefined) throw new TypeError("Failed to execute 'measure' on 'Performance': If a non-empty PerformanceMeasureOptions object was passed, at least one of its 'start' or 'end' properties must be present.");
        if (o.start !== undefined && o.end !== undefined && o.duration !== undefined) throw new TypeError("Failed to execute 'measure' on 'Performance': If a non-empty PerformanceMeasureOptions object was passed, it must not have all of its 'start', 'duration', and 'end' properties defined");
      } else if (a !== undefined && a !== null) o = o || { start: a };
      o = o || {};
      if (b !== undefined && o.end === undefined) o = { start: o.start, end: b };
      var end = o.end !== undefined ? perfTime(o.end) : o.start !== undefined && o.duration !== undefined ? perfTime(o.start) + Number(o.duration) : N.now();
      var start = o.start !== undefined ? perfTime(o.start) : o.duration !== undefined ? end - Number(o.duration) : 0;
      return perfAdd(perfEntry(G.PerformanceMeasure, { name: String(name), entryType: 'measure', startTime: start, duration: end - start, detail: perfDetail(o, 'measure') }));
    },
    getEntries: perfAll,
    getEntriesByType: function (t) { t = String(t); return perfAll().filter(function (e) { return e.entryType === t; }); },
    getEntriesByName: function (n, t) { n = String(n); return perfAll().filter(function (e) { return e.name === n && (t === undefined || e.entryType === String(t)); }); },
    clearMarks: function (n) { perfDrop('mark', n); },
    clearMeasures: function (n) { perfDrop('measure', n); },
    clearResourceTimings: function () { perfPull(); resEntries = []; },
    setResourceTimingBufferSize: function (n) {
      if (!arguments.length) throw new TypeError("Failed to execute 'setResourceTimingBufferSize' on 'Performance': 1 argument required, but only 0 present.");
      resLimit = n >>> 0;
    }
  });
  var PerformanceObserverEntryList = domIface('PerformanceObserverEntryList');
  function perfList(l) { var o = Object.create(PerformanceObserverEntryList.prototype); def(o, '_l', l.sort(function (a, b) { return a.startTime - b.startTime; })); return o; }
  methods(PerformanceObserverEntryList.prototype, {
    getEntries: function () { return itemsOf(this).slice(); },
    getEntriesByType: function (t) { return itemsOf(this).filter(function (e) { return e.entryType === String(t); }); },
    getEntriesByName: function (n, t) { return itemsOf(this).filter(function (e) { return e.name === String(n) && (t === undefined || e.entryType === String(t)); }); }
  });
  var PERF_TYPES = Object.freeze(['mark', 'measure', 'navigation', 'paint', 'resource']);
  var PerformanceObserver = domIface('PerformanceObserver', null, function PerformanceObserver(cb) {
    if (!new.target) throw new TypeError("Failed to construct 'PerformanceObserver': Please use the 'new' operator.");
    if (typeof cb !== 'function') throw new TypeError("Failed to construct 'PerformanceObserver': parameter 1 is not of type 'Function'.");
    def(this, '_cb', cb); def(this, '_types', []); def(this, '_q', []); def(this, '_task', false);
  });
  getter(PerformanceObserver, 'supportedEntryTypes', function () { return PERF_TYPES; });
  methods(PerformanceObserver.prototype, {
    observe: function (o) {
      var self = this;
      o = o || {};
      if (o.entryTypes === undefined && o.type === undefined) throw new TypeError("Failed to execute 'observe' on 'PerformanceObserver': An observe() call must include either entryTypes or type arguments.");
      if (o.entryTypes !== undefined && (o.type !== undefined || o.buffered !== undefined)) throw new TypeError("Failed to execute 'observe' on 'PerformanceObserver': An observe() call must not include both entryTypes and type arguments.");
      var types = (o.type !== undefined ? [String(o.type)] : Array.from(o.entryTypes, String)).filter(function (t) { return PERF_TYPES.indexOf(t) >= 0; });
      if (!types.length) return;
      def(self, '_types', o.type !== undefined ? self._types.concat(types) : types);
      if (perfObservers.indexOf(self) < 0) perfObservers.push(self);
      if (o.buffered) perfAll().forEach(function (e) { if (e.entryType === types[0] && (e !== navEntry || navMarks.loadEventEnd)) perfQueue(self, e); });
    },
    disconnect: function () { var s = this; def(s, '_types', []); def(s, '_q', []); perfObservers = perfObservers.filter(function (o) { return o !== s; }); },
    takeRecords: function () { var l = this._q; def(this, '_q', []); return l; }
  });
  function perfNavigationDone() { perfObservers.forEach(function (o) { if (o._types.indexOf('navigation') >= 0) perfQueue(o, navEntry); }); }
  // `first-paint` no primeiro layout pronto (o quadro sai em seguida);
  // `first-contentful-paint` no primeiro que tem texto ou imagem.
  var painted = 0;
  function afterLayout() {
    if (painted < 2) {
      var t = N.now(), b = D.body;
      if (!painted) { painted = 1; perfAdd(perfEntry(G.PerformancePaintTiming, { name: 'first-paint', entryType: 'paint', startTime: t, duration: 0 })); }
      if (b && (b.querySelector('img,svg,canvas,video') || /\S/.test(b.innerText || ''))) {
        painted = 2;
        perfAdd(perfEntry(G.PerformancePaintTiming, { name: 'first-contentful-paint', entryType: 'paint', startTime: t, duration: 0 }));
      }
    }
    runGeo();
    fontsLaidOut();
  }

  // --------------------------------------------------------- eventos
  eventClass('BeforeUnloadEvent', Event, {});
  getter(G.BeforeUnloadEvent.prototype, 'returnValue', function () { return this._rv || ''; }, function (v) { def(this, '_rv', String(v)); });
  eventClass('FormDataEvent', Event, { formData: null });
  eventClass('TrackEvent', Event, { track: null });
  eventClass('FontFaceSetLoadEvent', Event, { fontfaces: [] });
  eventClass('CommandEvent', Event, { source: null, command: '' });
  eventClass('ContentVisibilityAutoStateChangeEvent', Event, { skipped: false });
  eventClass('DeviceMotionEvent', Event, { acceleration: null, accelerationIncludingGravity: null, rotationRate: null, interval: 0 });
  eventClass('DeviceOrientationEvent', Event, { alpha: null, beta: null, gamma: null, absolute: false });
  eventClass('TextEvent', UIEvent, { data: '' });
  ['BeforeUnloadEvent', 'FormDataEvent', 'TrackEvent', 'FontFaceSetLoadEvent', 'CommandEvent', 'ContentVisibilityAutoStateChangeEvent',
    'DeviceMotionEvent', 'DeviceOrientationEvent', 'TextEvent'].forEach(function (n) { tag(G[n].prototype, n); });
  function constants(name, list) {
    list.split(' ').forEach(function (c) {
      c = c.split('=');
      [G[name], G[name].prototype].forEach(function (o) { Object.defineProperty(o, c[0], { value: Number(c[1]), enumerable: true, configurable: true }); });
    });
  }
  constants('WheelEvent', 'DOM_DELTA_PIXEL=0 DOM_DELTA_LINE=1 DOM_DELTA_PAGE=2');
  constants('KeyboardEvent', 'DOM_KEY_LOCATION_STANDARD=0 DOM_KEY_LOCATION_LEFT=1 DOM_KEY_LOCATION_RIGHT=2 DOM_KEY_LOCATION_NUMPAD=3');
  constants('DOMException', 'INDEX_SIZE_ERR=1 DOMSTRING_SIZE_ERR=2 HIERARCHY_REQUEST_ERR=3 WRONG_DOCUMENT_ERR=4 INVALID_CHARACTER_ERR=5 NO_DATA_ALLOWED_ERR=6 ' +
    'NO_MODIFICATION_ALLOWED_ERR=7 NOT_FOUND_ERR=8 NOT_SUPPORTED_ERR=9 INUSE_ATTRIBUTE_ERR=10 INVALID_STATE_ERR=11 SYNTAX_ERR=12 INVALID_MODIFICATION_ERR=13 ' +
    'NAMESPACE_ERR=14 INVALID_ACCESS_ERR=15 VALIDATION_ERR=16 TYPE_MISMATCH_ERR=17 SECURITY_ERR=18 NETWORK_ERR=19 ABORT_ERR=20 URL_MISMATCH_ERR=21 ' +
    'QUOTA_EXCEEDED_ERR=22 TIMEOUT_ERR=23 INVALID_NODE_TYPE_ERR=24 DATA_CLONE_ERR=25');
  // `initXEvent` antigos: `(tipo, sobe, cancelável, ...campos)`.
  function initer(cls, method, names) {
    names = names.split(' ');
    def(G[cls].prototype, method, function (type, bubbles, cancelable) {
      if (ev(this).dispatching) return;
      this.initEvent(type, bubbles, cancelable);
      for (var i = 0; i < names.length; i++) if (names[i] !== '-' && arguments[i + 3] !== undefined) def(this, '_' + names[i], arguments[i + 3]);
    });
  }
  initer('UIEvent', 'initUIEvent', 'view detail');
  initer('MouseEvent', 'initMouseEvent', 'view detail screenX screenY clientX clientY ctrlKey altKey shiftKey metaKey button relatedTarget');
  initer('KeyboardEvent', 'initKeyboardEvent', 'view key location ctrlKey altKey shiftKey metaKey');
  initer('CompositionEvent', 'initCompositionEvent', 'view data');
  initer('TextEvent', 'initTextEvent', 'view data');
  initer('MessageEvent', 'initMessageEvent', 'data origin lastEventId source ports');
  initer('StorageEvent', 'initStorageEvent', 'key oldValue newValue url storageArea');
  getter(MEP, 'layerX', function () { return this.offsetX; });
  getter(MEP, 'layerY', function () { return this.offsetY; });
  getter(MEP, 'fromElement', function () { return /(over|enter)$/.test(this.type) ? this.relatedTarget : this.target; });
  getter(MEP, 'toElement', function () { return /(over|enter)$/.test(this.type) ? this.target : this.relatedTarget; });
  getter(UIEvent.prototype, 'sourceCapabilities', function () { return null; });
  getter(G.WheelEvent.prototype, 'wheelDeltaX', function () { return this._deltaX ? -this._deltaX * 1.2 : 0; });
  getter(G.WheelEvent.prototype, 'wheelDeltaY', function () { return this._deltaY ? -this._deltaY * 1.2 : 0; });
  getter(G.WheelEvent.prototype, 'wheelDelta', function () { return this.wheelDeltaY || this.wheelDeltaX; });
  getter(G.PointerEvent.prototype, 'altitudeAngle', function () { return Math.PI / 2; });
  getter(G.PointerEvent.prototype, 'azimuthAngle', function () { return 0; });
  def(G.PointerEvent.prototype, 'getPredictedEvents', function () { return []; });
  methods(G, {
    captureEvents: function () {}, releaseEvents: function () {},
    webkitRequestAnimationFrame: function (cb) { return requestAnimationFrame(cb); },
    webkitCancelAnimationFrame: function (id) { cancelAnimationFrame(id); }
  });
  methods(DP, { captureEvents: function () {}, releaseEvents: function () {}, clear: function () {} });

  // Captura do ponteiro: enquanto dura, os eventos vão para o elemento. A do
  // mouse (id 1) mora no Rust (pointer.rs); a do dedo (id 2), aqui.
  var touchDown = false, touchHeld = null, touchWanted = null;
  // Efetiva a captura pedida e diz quem segura o dedo.
  function touchCapture(init) {
    if (touchWanted && !touchWanted.isConnected) touchWanted = null;
    if (touchWanted !== touchHeld) {
      var old = touchHeld;
      touchHeld = touchWanted;
      if (old) dispatch(old.isConnected ? old : D, trusted(G.PointerEvent, 'lostpointercapture', init));
      if (touchHeld) dispatch(touchHeld, trusted(G.PointerEvent, 'gotpointercapture', init));
    }
    return touchHeld;
  }
  function pointerOf(id, method) {
    id = Number(id);
    if (id !== 1 && !(id === 2 && touchDown)) throw new DOMException("Failed to execute '" + method + "' on 'Element': No active pointer with the given id is found.", 'NotFoundError');
    return id;
  }
  ['gotpointercapture', 'lostpointercapture'].forEach(function (t) { defineHandler(G.HTMLElement.prototype, t); defineHandler(G.SVGElement.prototype, t); defineHandler(DP, t); defineHandler(G, t); });
  methods(G.Element.prototype, {
    setPointerCapture: function (id) {
      id = pointerOf(id, 'setPointerCapture');
      if (!this.isConnected) throw new DOMException("Failed to execute 'setPointerCapture' on 'Element': InvalidStateError", 'InvalidStateError');
      if (id === 2) touchWanted = this; else N.pointerCapture(this);
    },
    releasePointerCapture: function (id) {
      if (pointerOf(id, 'releasePointerCapture') === 1) N.pointerRelease(this);
      else if (touchWanted === this) touchWanted = null;
    },
    hasPointerCapture: function (id) {
      return Number(id) === 1 ? N.pointerHeld(this) : Number(id) === 2 && touchWanted === this;
    },
    scrollIntoViewIfNeeded: function (center) {
      var r = this.getBoundingClientRect();
      if (r.top < 0 || r.bottom > G.innerHeight || r.left < 0 || r.right > G.innerWidth) this.scrollIntoView({ block: center === false ? 'nearest' : 'center' });
    },
    getHTML: function () { return this.innerHTML; }
  });
  G.ShadowRoot && def(G.ShadowRoot.prototype, 'getHTML', function () { return this.innerHTML; });

  // ------------------------------------------------------- formulários
  var IP = G.HTMLInputElement.prototype;
  var CONTROLS = ['HTMLInputElement', 'HTMLButtonElement', 'HTMLSelectElement', 'HTMLTextAreaElement', 'HTMLOutputElement', 'HTMLFieldSetElement', 'HTMLObjectElement'];
  var DAY = 86400000;
  // `Date.UTC` lê os anos 0 a 99 como 19xx.
  function utcDay(y, m, d) { return new Date(0).setUTCFullYear(y, m, d); }
  function parseDate(s) {
    var m = /^(\d{4,})-(\d\d)-(\d\d)$/.exec(s);
    if (!m) return NaN;
    var t = utcDay(+m[1], +m[2] - 1, +m[3]), d = new Date(t);
    return d.getUTCMonth() === +m[2] - 1 && d.getUTCDate() === +m[3] ? t : NaN;
  }
  function parseTime(s) {
    var m = /^(\d\d):(\d\d)(?::(\d\d)(?:\.(\d{1,3}))?)?$/.exec(s);
    if (!m || +m[1] > 23 || +m[2] > 59 || +(m[3] || 0) > 59) return NaN;
    return ((+m[1] * 60 + +m[2]) * 60 + +(m[3] || 0)) * 1000 + +((m[4] || '') + '000').slice(0, 3);
  }
  function weekStart(y, w) {
    var j4 = utcDay(y, 0, 4), dow = (new Date(j4).getUTCDay() + 6) % 7;
    return j4 - dow * DAY + (w - 1) * 7 * DAY;
  }
  function two(n) { return (n < 10 ? '0' : '') + n; }
  function year4(y) { return ('000' + y).slice(-Math.max(4, String(y).length)); }
  function timeText(t) {
    var s = Math.floor(t / 1000), ms = t % 1000, x = two(Math.floor(s / 3600) % 24) + ':' + two(Math.floor(s / 60) % 60);
    return s % 60 || ms ? x + ':' + two(s % 60) + (ms ? '.' + ('00' + ms).slice(-3).replace(/0+$/, '') : '') : x;
  }
  // Conversão valor ↔ número, passo padrão (na unidade do número), base.
  var NUMERIC = {
    number: { to: function (s) { return /^-?(\d+(\.\d+)?|\.\d+)([eE][-+]?\d+)?$/.test(s) ? Number(s) : NaN; }, from: String, step: 1, scale: 1 },
    date: { to: parseDate, from: function (t) { var d = new Date(t); return year4(d.getUTCFullYear()) + '-' + two(d.getUTCMonth() + 1) + '-' + two(d.getUTCDate()); }, step: 1, scale: DAY, date: true },
    month: {
      to: function (s) { var m = /^(\d{4,})-(\d\d)$/.exec(s); return m && +m[2] >= 1 && +m[2] <= 12 ? (+m[1] - 1970) * 12 + +m[2] - 1 : NaN; },
      from: function (n) { return year4(1970 + Math.floor(n / 12)) + '-' + two((n % 12 + 12) % 12 + 1); }, step: 1, scale: 1, date: true
    },
    week: {
      to: function (s) { var m = /^(\d{4,})-W(\d\d)$/.exec(s); return m && +m[2] >= 1 && +m[2] <= 53 ? weekStart(+m[1], +m[2]) : NaN; },
      from: function (t) { var d = new Date(t + 3 * DAY), y = d.getUTCFullYear(); return year4(y) + '-W' + two(Math.round((t - weekStart(y, 1)) / (7 * DAY)) + 1); },
      step: 1, scale: 7 * DAY, base: -259200000, date: true
    },
    time: { to: parseTime, from: timeText, step: 60, scale: 1000, date: true },
    'datetime-local': {
      to: function (s) { var p = s.split(/[T ]/); return p.length === 2 ? parseDate(p[0]) + parseTime(p[1]) : NaN; },
      from: function (t) { var day = Math.floor(t / DAY) * DAY; return NUMERIC.date.from(day) + 'T' + timeText(t - day); }, step: 60, scale: 1000
    }
  };
  NUMERIC.range = NUMERIC.number;
  function numericOf(el) { return el.localName === 'input' ? NUMERIC[el.type] : undefined; }
  function limitOf(el, k, n) {
    var v = n.to(el.getAttribute(k) || '');
    return v === v || el.type !== 'range' ? v : k === 'min' ? 0 : Math.max(100, limitOf(el, 'min', n));
  }
  function stepOf(el, n) {
    var a = el.getAttribute('step');
    if (a !== null && a.trim().toLowerCase() === 'any') return null;
    var s = parseFloat(a);
    return (s > 0 ? s : n.step) * n.scale;
  }
  function stepBase(el, n) {
    var b = n.to(el.getAttribute('min') || '');
    if (b !== b) b = n.to(N.fieldDefault(el));
    return b !== b ? n.base || 0 : b;
  }
  function near(a, b) { return Math.abs(a - b) <= Math.max(1, Math.abs(a), Math.abs(b)) * 1e-10; }

  getter(IP, 'valueAsNumber', function () { var n = numericOf(this); return n ? n.to(this.value) : NaN; }, function (v) {
    var n = numericOf(this);
    if (!n) throw new DOMException("Failed to set the 'valueAsNumber' property on 'HTMLInputElement': This input element does not support Number values.", 'InvalidStateError');
    v = Number(v);
    if (v === Infinity || v === -Infinity) throw new TypeError("Failed to set the 'valueAsNumber' property on 'HTMLInputElement': The value provided is infinite.");
    this.value = v !== v ? '' : n.from(v);
  });
  getter(IP, 'valueAsDate', function () {
    var n = numericOf(this), v = n && n.date ? n.to(this.value) : NaN;
    return v !== v ? null : new Date(this.type === 'month' ? Date.UTC(1970, v) : v);
  }, function (d) {
    var n = numericOf(this);
    if (!n || !n.date) throw new DOMException("Failed to set the 'valueAsDate' property on 'HTMLInputElement': This input element does not support Date values.", 'InvalidStateError');
    if (d === null) { this.value = ''; return; }
    if (!(d instanceof Date)) throw new TypeError("Failed to set the 'valueAsDate' property on 'HTMLInputElement': The provided value is not a Date.");
    var t = d.getTime();
    this.value = t !== t ? '' : n.from(this.type === 'month' ? (d.getUTCFullYear() - 1970) * 12 + d.getUTCMonth() : this.type === 'time' ? ((t % DAY) + DAY) % DAY : this.type === 'week' ? t - (new Date(t).getUTCDay() + 6) % 7 * DAY - ((t % DAY) + DAY) % DAY : t);
  });
  // `byUser`: as setas andam de um passo comum mesmo com `step="any"`.
  function stepBy(el, k, dir, what, byUser) {
    var n = numericOf(el), s = n && stepOf(el, n);
    if (byUser && n && s === null) s = n.step * n.scale;
    if (!n || s === null) throw new DOMException("Failed to execute '" + what + "' on 'HTMLInputElement': This form element " + (n ? 'does not have an allowed value step.' : 'is not steppable.'), 'InvalidStateError');
    k = k === undefined ? 1 : Number(k) | 0;
    var min = limitOf(el, 'min', n), max = limitOf(el, 'max', n), base = stepBase(el, n), v = n.to(el.value), start;
    if (v !== v) v = 0;
    start = v;
    if (min > max || k === 0) return;
    var q = (v - base) / s;
    if (!near(q, Math.round(q))) { v = base + (dir > 0 ? Math.ceil(q) : Math.floor(q)) * s; k -= 1; }
    v += dir * k * s;
    if (v < min) v = base + Math.ceil((min - base) / s - 1e-9) * s;
    if (v > max) v = base + Math.floor((max - base) / s + 1e-9) * s;
    if (dir > 0 ? v < start : v > start) return;
    el.value = n.from(n.scale === 1 ? Number(v.toPrecision(12)) : v);
  }
  methods(IP, {
    stepUp: function (k) { stepBy(this, k, 1, 'stepUp'); },
    stepDown: function (k) { stepBy(this, k, -1, 'stepDown'); },
    showPicker: function () {
      var t = this.type, fail = "Failed to execute 'showPicker' on 'HTMLInputElement': ";
      if (disabledBy(this) || (this.readOnly && t !== 'color' && t !== 'file')) throw new DOMException(fail + 'This element is immutable.', 'InvalidStateError');
      if (t !== 'file' && t !== 'color' && G.top !== G && foreignTop()) throw new DOMException(fail + 'This control is in a cross-origin iframe.', 'SecurityError');
      if (!hasActivation()) throw new DOMException(fail + 'A user gesture is required.', 'NotAllowedError');
      if (t === 'file') N.pickFile(this); else N.openPicker(this);
    }
  });
  methods(G.HTMLSelectElement.prototype, {
    showPicker: function () {
      var fail = "Failed to execute 'showPicker' on 'HTMLSelectElement': ";
      if (disabledBy(this)) throw new DOMException(fail + 'This element is immutable.', 'InvalidStateError');
      if (G.top !== G && foreignTop()) throw new DOMException(fail + 'This control is in a cross-origin iframe.', 'SecurityError');
      if (!hasActivation()) throw new DOMException(fail + 'A user gesture is required.', 'NotAllowedError');
      N.openPicker(this);
    }
  });
  function foreignTop() { try { return !G.top.document; } catch (e) { return true; } }
  // Setas de um número, do teclado ou do mouse.
  function stepField(el, dir) {
    var before = el.value;
    stepBy(el, 1, dir, dir > 0 ? 'stepUp' : 'stepDown', true);
    if (el.value !== before) changed(el);
  }
  // O atributo `value` acompanha o valor; o de fábrica fica à parte.
  getter(IP, 'defaultValue', function () { return N.fieldDefault(this); }, function (v) { N.setFieldDefault(this, String(v)); });
  getter(IP, 'indeterminate', function () { return !!this.__ind; }, function (v) { def(this, '__ind', !!v); });
  getter(IP, 'list', function () {
    var id = this.getAttribute('list'), l = id && this.getRootNode().getElementById && this.getRootNode().getElementById(id);
    return l && l.localName === 'datalist' ? l : null;
  });

  var EMAIL = /^[a-zA-Z0-9.!#$%&'*+\/=?^_`{|}~-]+@[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?(?:\.[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?)*$/;
  var TEXTUAL = { text: 1, search: 1, url: 1, tel: 1, email: 1, password: 1 };
  function disabledBy(el) { return N.isDisabled(el); }
  function validatable(el) {
    var t = el.localName;
    if (t !== 'input' && t !== 'select' && t !== 'textarea' && t !== 'button') return false;
    if (disabledBy(el) || el.closest('datalist')) return false;
    if (t === 'button') return el.type === 'submit';
    if (t === 'input' && /^(hidden|reset|button)$/.test(el.type)) return false;
    return !(t !== 'select' && el.hasAttribute('readonly'));
  }
  // Tamanho mínimo e máximo só valem para o que a pessoa digitou.
  D.addEventListener('input', function (e) {
    if (!e.isTrusted) return;
    var el = e.composedPath()[0];
    if (el && el.nodeType === 1) def(el, '__typed', true);
  }, true);
  function validityFlags(el) {
    var f = {}, t = el.localName, type = t === 'input' ? el.type : t;
    if (el.__cv) f.customError = true;
    if (t !== 'input' && t !== 'select' && t !== 'textarea') return f;
    var v = el.value;
    if (el.hasAttribute('required') && validatable(el) && !/^(range|color|image|submit)$/.test(type)) {
      if (type === 'checkbox') f.valueMissing = !el.checked;
      else if (type === 'file') f.valueMissing = !el.files.length;
      else if (type !== 'radio') f.valueMissing = v === '';
    }
    if (type === 'radio') {
      var group = radioGroup(el);
      if (group.some(function (r) { return r.hasAttribute('required'); })) f.valueMissing = !group.some(function (r) { return r.checked; });
    }
    if (t === 'input' && N.fieldBadInput(el)) f.badInput = true;
    if (t === 'select' || v === '' || type === 'checkbox' || type === 'radio' || type === 'file') return f;
    if (type === 'email') f.typeMismatch = !(el.hasAttribute('multiple') ? v.split(',') : [v]).every(function (x) { return EMAIL.test(x.trim()); });
    else if (type === 'url') f.typeMismatch = !N.urlParse(v);
    var p = el.getAttribute('pattern');
    if (TEXTUAL[type] && p) {
      try {
        var re = new RegExp('^(?:' + p + ')$', 'v');
        f.patternMismatch = !(type === 'email' && el.hasAttribute('multiple') ? v.split(',').map(function (x) { return x.trim(); }) : [v]).every(function (x) { return re.test(x); });
      } catch (e) {}
    }
    if (el.__typed && (TEXTUAL[type] || t === 'textarea')) {
      f.tooLong = el.maxLength >= 0 && v.length > el.maxLength;
      f.tooShort = el.minLength > 0 && v.length < el.minLength;
    }
    var n = numericOf(el);
    if (n) {
      var x = n.to(v), min = limitOf(el, 'min', n), max = limitOf(el, 'max', n), s = stepOf(el, n);
      // Um horário pode passar da meia-noite (das 22:00 às 06:00).
      if (type === 'time' && min > max) f.rangeUnderflow = f.rangeOverflow = x < min && x > max;
      else { f.rangeUnderflow = x < min; f.rangeOverflow = x > max; }
      if (s !== null && x === x) { var q = (x - stepBase(el, n)) / s; f.stepMismatch = !near(q, Math.round(q)); }
    }
    return f;
  }
  function radioGroup(el) {
    if (!el.name) return [el];
    var form = el.form;
    return Array.from(form ? form.elements : el.getRootNode().querySelectorAll('input')).filter(function (r) { return r.localName === 'input' && r.type === 'radio' && r.name === el.name && r.form === form; });
  }
  // Data como a pessoa lê, para as mensagens.
  function dateText(type, v) {
    var p = v.split('T'), d = p[0].split('-');
    if (type === 'date') return d.reverse().join('/');
    if (type === 'datetime-local') return d.reverse().join('/') + ' ' + p[1];
    if (type === 'month') return d[1] + '/' + d[0];
    if (type === 'week') return 'semana ' + d[1].slice(1) + ' de ' + d[0];
    return v;
  }
  function validationText(el) {
    var f = validityFlags(el), pt = /^pt/i.test(G.navigator.language || ''), t = el.type;
    function m(a, b) { return pt ? a : b; }
    if (f.customError) return el.__cv;
    if (f.badInput) return t === 'number' ? m('Insira um número.', 'Please enter a number.')
      : m('Insira um valor válido. O campo está incompleto ou tem uma data inválida.', 'Please enter a valid value. The field is incomplete or has an invalid date.');
    if (f.valueMissing) {
      if (t === 'checkbox') return m('Marque esta caixa se deseja continuar.', 'Please check this box if you want to proceed.');
      if (t === 'radio') return m('Selecione uma destas opções.', 'Please select one of these options.');
      if (t === 'file') return m('Selecione um arquivo.', 'Please select a file.');
      if (el.localName === 'select') return m('Selecione um item da lista.', 'Please select an item in the list.');
      return m('Preencha este campo.', 'Please fill out this field.');
    }
    if (f.typeMismatch) return t === 'email' ? m('Insira um endereço de e-mail.', 'Please enter an email address.') : m('Insira uma URL.', 'Please enter a URL.');
    if (f.patternMismatch) return m('É preciso que o formato corresponda ao exigido.', 'Please match the requested format.');
    if (f.tooShort) return m('Aumente este texto para ' + el.minLength + ' caracteres ou mais.', 'Please lengthen this text to ' + el.minLength + ' characters or more.');
    if (f.tooLong) return m('Diminua este texto para ' + el.maxLength + ' caracteres ou menos.', 'Please shorten this text to ' + el.maxLength + ' characters or less.');
    var when = NUMERIC[t] && t !== 'number' && t !== 'range';
    if (when && f.rangeUnderflow) return m('O valor deve ser ' + dateText(t, el.min) + ' ou posterior.', 'Value must be ' + el.min + ' or later.');
    if (when && f.rangeOverflow) return m('O valor deve ser ' + dateText(t, el.max) + ' ou anterior.', 'Value must be ' + el.max + ' or earlier.');
    if (f.rangeUnderflow) return m('O valor deve ser maior ou igual a ' + el.min + '.', 'Value must be greater than or equal to ' + el.min + '.');
    if (f.rangeOverflow) return m('O valor deve ser menor ou igual a ' + el.max + '.', 'Value must be less than or equal to ' + el.max + '.');
    if (f.stepMismatch) return m('Insira um valor válido.', 'Please enter a valid value.');
    return '';
  }
  function checkOne(el) {
    if (!validatable(el)) return [true, false];
    var f = validityFlags(el);
    if (!VALIDITY.some(function (k) { return f[k]; })) return [true, false];
    return [false, dispatch(el, trusted(Event, 'invalid', { cancelable: true }))];
  }
  function checkForm(form) {
    var bad = [], ok = true;
    Array.from(form.elements).forEach(function (el) {
      if (el.localName.indexOf('-') > 0) {
        if (el.__internals && !el.__internals.checkValidity()) ok = false;
        return;
      }
      var r = checkOne(el);
      if (!r[0]) ok = false;
      if (r[1]) bad.push(el);
    });
    return [ok, bad];
  }
  // Mostra o primeiro problema: leva a pessoa até o campo.
  function showInvalid(el) {
    N.log('[js] formulário: ' + (el.name || el.id || el.localName) + ': ' + validationText(el));
    el.focus();
    if (el.scrollIntoViewIfNeeded) el.scrollIntoViewIfNeeded();
  }
  function reportForm(form) { var r = checkForm(form); if (r[1].length) showInvalid(r[1][0]); return r[0]; }
  CONTROLS.forEach(function (name) {
    var P = G[name].prototype;
    getter(P, 'willValidate', function () { return validatable(this); });
    getter(P, 'validity', function () {
      // Um objeto só por elemento, sempre atual.
      if (this.__val) return this.__val;
      var el = this, v = Object.create(ValidityState.prototype);
      Object.defineProperty(v, '__f', { get: function () { return validityFlags(el); } });
      def(this, '__val', v);
      return v;
    });
    getter(P, 'validationMessage', function () { return validatable(this) ? validationText(this) : ''; });
    methods(P, {
      checkValidity: function () { return checkOne(this)[0]; },
      reportValidity: function () { var r = checkOne(this); if (r[1]) showInvalid(this); return r[0]; },
      setCustomValidity: function (m) {
        if (!arguments.length) throw new TypeError("Failed to execute 'setCustomValidity' on '" + name + "': 1 argument required, but only 0 present.");
        def(this, '__cv', String(m));
      }
    });
  });
  methods(G.HTMLFormElement.prototype, {
    checkValidity: function () { return checkForm(this)[0]; },
    reportValidity: function () { return reportForm(this); },
    requestSubmit: function (btn) {
      if (btn !== undefined && btn !== null) {
        if (!(btn instanceof G.HTMLElement) || !/^(submit|image)$/.test(btn.type || '')) throw new TypeError("Failed to execute 'requestSubmit' on 'HTMLFormElement': The specified element is not a submit button.");
        if (btn.form !== this) throw new DOMException("Failed to execute 'requestSubmit' on 'HTMLFormElement': The specified element is not owned by this form element.", 'NotFoundError');
      }
      submitForm(this, btn || null);
    }
  });
  ['HTMLInputElement', 'HTMLTextAreaElement'].forEach(function (name) {
    var P = G[name].prototype, TYPES = { text: 1, search: 1, url: 1, tel: 1, password: 1, textarea: 1 };
    ['selectionStart', 'selectionEnd'].forEach(function (k) {
      var d = Object.getOwnPropertyDescriptor(P, k);
      getter(P, k, function () { return TYPES[this.type] ? d.get.call(this) : null; }, function (v) {
        if (!TYPES[this.type]) throw new DOMException("Failed to set the '" + k + "' property on '" + name + "': The input element's type ('" + this.type + "') does not support selection.", 'InvalidStateError');
        d.set.call(this, v);
      });
    });
    var range = P.setSelectionRange;
    def(P, 'setSelectionRange', function (a, b, dir) {
      if (!TYPES[this.type]) throw new DOMException("Failed to execute 'setSelectionRange' on '" + name + "': The input element's type ('" + this.type + "') does not support selection.", 'InvalidStateError');
      range.call(this, a, b);
      def(this, '__dir', dir === 'forward' || dir === 'backward' ? dir : 'none');
    });
    getter(P, 'selectionDirection', function () { return TYPES[this.type] ? this.__dir || 'none' : null; }, function (v) { this.setSelectionRange(this.selectionStart, this.selectionEnd, v); });
    def(P, 'setRangeText', function (text, start, end, mode) {
      if (!TYPES[this.type]) throw new DOMException("Failed to execute 'setRangeText' on '" + name + "': The input element's type ('" + this.type + "') does not support selection.", 'InvalidStateError');
      var v = this.value, ss = this.selectionStart, se = this.selectionEnd;
      if (arguments.length < 2) { start = ss; end = se; }
      start = start >>> 0; end = end >>> 0;
      if (start > end) throw new DOMException("Failed to execute 'setRangeText' on '" + name + "': The provided start value (" + start + ') is larger than the provided end value (' + end + ').', 'IndexSizeError');
      start = Math.min(start, v.length); end = Math.min(end, v.length);
      text = String(text);
      this.value = v.slice(0, start) + text + v.slice(end);
      var ne = start + text.length, delta = text.length - (end - start);
      if (mode === 'select') { ss = start; se = ne; }
      else if (mode === 'start') ss = se = start;
      else if (mode === 'end') ss = se = ne;
      else {
        ss = ss > end ? ss + delta : ss > start ? start : ss;
        se = se > end ? se + delta : se > start ? ne : se;
      }
      this.setSelectionRange(ss, se);
    });
  });
  getter(G.HTMLTextAreaElement.prototype, 'textLength', function () { return this.value.length; });
  getter(G.HTMLTextAreaElement.prototype, 'type', function () { return 'textarea'; });
  getter(G.HTMLFieldSetElement.prototype, 'type', function () { return 'fieldset'; });
  getter(G.HTMLOutputElement.prototype, 'type', function () { return 'output'; });
  function labelControl(l) {
    var id = l.getAttribute('for');
    var LABELABLE = 'button,input:not([type=hidden]),meter,output,progress,select,textarea';
    if (id === null) return l.querySelector(LABELABLE);
    var root = l.getRootNode(), c = root.getElementById && root.getElementById(id);
    return c && c.matches(LABELABLE) ? c : null;
  }
  getter(G.HTMLLabelElement.prototype, 'control', function () { return labelControl(this); });
  getter(G.HTMLLabelElement.prototype, 'form', function () { var c = labelControl(this); return c ? c.form || null : null; });
  getter(G.HTMLLegendElement.prototype, 'form', function () { var p = this.parentElement; return p && p.localName === 'fieldset' ? p.form : null; });
  getter(G.HTMLOptionElement.prototype, 'form', function () { var s = this.closest('select'); return s ? s.form : null; });
  getter(G.HTMLOptionElement.prototype, 'index', function () { var s = this.closest('select'); return s ? Array.prototype.indexOf.call(s.options, this) : 0; });
  ['HTMLFieldSetElement', 'HTMLObjectElement'].forEach(function (n) {
    var d = Object.getOwnPropertyDescriptor(G.HTMLInputElement.prototype, 'form');
    if (!('form' in G[n].prototype)) getter(G[n].prototype, 'form', d.get);
  });
  function numAttr(P, k, dflt) {
    getter(P, k, function () { var v = parseFloat(this.getAttribute(k)); return v === v ? v : typeof dflt === 'function' ? dflt(this) : dflt; }, function (v) {
      v = Number(v);
      if (!isFinite(v)) throw new TypeError("Failed to set the '" + k + "' property: The provided double value is non-finite.");
      this.setAttribute(k, String(v));
    });
  }
  numAttr(G.HTMLProgressElement.prototype, 'max', 1);
  numAttr(G.HTMLProgressElement.prototype, 'value', 0);
  getter(G.HTMLProgressElement.prototype, 'position', function () { return this.hasAttribute('value') ? Math.min(1, Math.max(0, this.value / this.max)) : -1; });
  var MTP = G.HTMLMeterElement.prototype;
  numAttr(MTP, 'min', 0); numAttr(MTP, 'max', function (e) { return Math.max(1, e.min); }); numAttr(MTP, 'value', 0);
  numAttr(MTP, 'low', function (e) { return e.min; }); numAttr(MTP, 'high', function (e) { return e.max; });
  numAttr(MTP, 'optimum', function (e) { return (e.min + e.max) / 2; });
  [G.HTMLProgressElement, MTP.constructor].forEach(function (C) { getter(C.prototype, 'labels', Object.getOwnPropertyDescriptor(IP, 'labels').get); });

  // ---------------------------------------------------------- diálogos
  getter(G.HTMLDialogElement.prototype, 'returnValue', function () { return this.__rv || ''; }, function (v) { def(this, '__rv', String(v)); });
  methods(G.HTMLDialogElement.prototype, {
    show: function () {
      if (this.open && this.__modal) throw new DOMException("Failed to execute 'show' on 'HTMLDialogElement': The dialog is already open as modal.", 'InvalidStateError');
      this.setAttribute('open', '');
    },
    showModal: function () {
      if (this.open && !this.__modal) throw new DOMException("Failed to execute 'showModal' on 'HTMLDialogElement': The dialog is already open as non-modal.", 'InvalidStateError');
      if (!this.isConnected) throw new DOMException("Failed to execute 'showModal' on 'HTMLDialogElement': The element is not in a Document.", 'InvalidStateError');
      if (this.open) return;
      def(this, '__modal', true);
      def(this, '__backTo', D.activeElement);
      enterTop(this, 'data-rush-modal');
      this.setAttribute('open', '');
      var f = this.querySelector('[autofocus]') || this.querySelector('button,input:not([type=hidden]),select,textarea,a[href],[tabindex]');
      if (f) f.focus();
    },
    close: function (v) {
      if (!this.open) return;
      var d = this, back = this.__modal && this.__backTo;
      this.removeAttribute('open');
      this.removeAttribute('data-rush-modal');
      def(this, '__modal', false);
      def(this, '__backTo', null);
      if (back && back !== D.body && back.isConnected) back.focus({ preventScroll: true });
      if (v !== undefined) this.returnValue = v;
      N.postTask(function () { dispatch(d, trusted(Event, 'close', {})); });
    },
    requestClose: function (v) {
      if (this.open && dispatch(this, trusted(Event, 'cancel', { cancelable: true }))) this.close(v);
    }
  });

  // ----------------------------------------------------------- imagens
  var IMP = G.HTMLImageElement.prototype;
  getter(IMP, 'x', function () { return Math.round(this.getBoundingClientRect().left + G.scrollX); });
  getter(IMP, 'y', function () { return Math.round(this.getBoundingClientRect().top + G.scrollY); });
  function imageReady(img) {
    return new Promise(function (res, rej) {
      function bad() { rej(new DOMException('The source image cannot be decoded.', 'EncodingError')); }
      var state = N.imgState(img);
      if (state !== 1) { if (state === 2) res(); else bad(); return; }
      img.addEventListener('load', function () { res(); }, { once: true });
      img.addEventListener('error', bad, { once: true });
    });
  }
  def(IMP, 'decode', function () { return imageReady(this); });

  // `ImageBitmap`: os pixels ficam num `<canvas>` fora da árvore.
  var ImageBitmap = domIface('ImageBitmap');
  getter(ImageBitmap.prototype, 'width', function () { return this._bmp ? this._bmp === 1 ? 0 : this._bmp.width : illegalInvocation(); });
  getter(ImageBitmap.prototype, 'height', function () { return this._bmp ? this._bmp === 1 ? 0 : this._bmp.height : illegalInvocation(); });
  def(ImageBitmap.prototype, 'close', function () { this._bmp || illegalInvocation(); def(this, '_bmp', 1); });
  function offCanvas(w, h) { var c = D.createElement('canvas'); c.width = w; c.height = h; return c; }
  function bitmapOf(canvas) { var b = Object.create(ImageBitmap.prototype); def(b, '_bmp', canvas); return b; }
  // Os pixels de um `ImageBitmap` (cópia estruturada e transferência).
  function bitmapPixels(b) {
    if (b._bmp === 1) throw notCloned('An ImageBitmap is detached and');
    return b._bmp.getContext('2d').getImageData(0, 0, b._bmp.width, b._bmp.height);
  }
  function bitmapFromPixels(d) {
    var c = offCanvas(d.width, d.height);
    c.getContext('2d').putImageData(d, 0, 0);
    return bitmapOf(c);
  }
  function copyBitmap(b) { return bitmapFromPixels(bitmapPixels(b)); }
  def(G, 'createImageBitmap', function (src, a, b, c, d) {
    var crop = arguments.length >= 5 ? [Number(a), Number(b), Number(c), Number(d)] : null;
    var opts = (crop ? arguments[5] : a) || {};
    function draw(x, w, h) {
      var r = crop || [0, 0, w, h];
      if (!r[2] || !r[3]) throw new RangeError("Failed to execute 'createImageBitmap' on 'Window': The crop rect " + (r[2] ? 'height' : 'width') + ' is 0.');
      if (r[2] < 0) { r[0] += r[2]; r[2] = -r[2]; }
      if (r[3] < 0) { r[1] += r[3]; r[3] = -r[3]; }
      var ow = opts.resizeWidth, oh = opts.resizeHeight;
      if (ow === undefined) ow = oh === undefined ? r[2] : Math.ceil(r[2] * oh / r[3]);
      if (oh === undefined) oh = opts.resizeWidth === undefined ? r[3] : Math.ceil(r[3] * ow / r[2]);
      var cv = offCanvas(ow, oh), g = cv.getContext('2d');
      if (opts.imageOrientation === 'flipY') { g.translate(0, oh); g.scale(1, -1); }
      g.drawImage(x, r[0], r[1], r[2], r[3], 0, 0, ow, oh);
      return bitmapOf(cv);
    }
    try {
      if (src instanceof ImageData) {
        var t = offCanvas(src.width, src.height);
        t.getContext('2d').putImageData(src, 0, 0);
        return resolved(draw(t, src.width, src.height));
      }
      if (src instanceof G.Blob) {
        var url = URL.createObjectURL(src), im = D.createElement('img');
        im.src = url;
        return imageReady(im).then(function () {
          try {
            var size = N.imageSize(texSrc(im));
            if (!size) throw new DOMException('The source image could not be decoded.', 'InvalidStateError');
            return draw(im, size[0], size[1]);
          } finally { URL.revokeObjectURL(url); }
        });
      }
      var from = imageSource(src, 'createImageBitmap');
      if (src.localName === 'img') return imageReady(src).then(function () {
        var s = N.imageSize(texSrc(src));
        if (!s) throw new DOMException('The image element contains an image without intrinsic dimensions.', 'InvalidStateError');
        return draw(src, s[0], s[1]);
      });
      var s = N.imageSize(from);
      if (!s || !s[0] || !s[1]) throw new DOMException("The source image is empty.", 'InvalidStateError');
      return resolved(draw(src, s[0], s[1]));
    } catch (e) { return rejected(e); }
  });

  // `OffscreenCanvas`, na página e nos workers.
  var OffscreenCanvas = domIface('OffscreenCanvas', G.EventTarget, function OffscreenCanvas(w, h) {
    if (!new.target) throw new TypeError("Failed to construct 'OffscreenCanvas': Please use the 'new' operator.");
    if (arguments.length < 2) throw new TypeError("Failed to construct 'OffscreenCanvas': 2 arguments required, but only " + arguments.length + ' present.');
    def(this, '_canvas', offCanvas(w >>> 0, h >>> 0));
  });
  ['width', 'height'].forEach(function (k) {
    getter(OffscreenCanvas.prototype, k, function () { return (this._canvas || illegalInvocation())[k]; }, function (v) { (this._canvas || illegalInvocation())[k] = v >>> 0; });
  });
  ['contextlost', 'contextrestored'].forEach(function (t) { defineHandler(OffscreenCanvas.prototype, t); });
  methods(OffscreenCanvas.prototype, {
    getContext: function (kind, attrs) {
      var x = (this._canvas || illegalInvocation()).getContext(kind, attrs), off = this;
      if (x && !x.__off) { def(x, '__off', true); if (x._off === undefined) def(x, '_off', off); }
      return x;
    },
    convertToBlob: function (o) {
      var c = this._canvas || illegalInvocation();
      return new Promise(function (res) { c.toBlob(res, o && o.type); });
    },
    transferToImageBitmap: function () {
      var c = this._canvas || illegalInvocation();
      if (!c.__ctx2d && !c.__ctxgl) throw new DOMException("Failed to execute 'transferToImageBitmap' on 'OffscreenCanvas': Cannot transfer an ImageBitmap from an OffscreenCanvas with no context", 'InvalidStateError');
      var copy = offCanvas(c.width, c.height);
      copy.getContext('2d').drawImage(c, 0, 0);
      if (c.__ctx2d) { c.__ctx2d.save(); c.__ctx2d.setTransform(1, 0, 0, 1, 0, 0); c.__ctx2d.clearRect(0, 0, c.width, c.height); c.__ctx2d.restore(); }
      return bitmapOf(copy);
    }
  });

  // --------------------------------------------------- faixas de texto
  var TextTrackCue = domIface('TextTrackCue', G.EventTarget);
  ['enter', 'exit'].forEach(function (t) { defineHandler(TextTrackCue.prototype, t); });
  fields(TextTrackCue.prototype, 'id startTime endTime pauseOnExit');
  getter(TextTrackCue.prototype, 'track', function () { return this._track || null; });
  Object.setPrototypeOf(G.VTTCue.prototype, TextTrackCue.prototype);
  Object.setPrototypeOf(G.VTTCue, TextTrackCue);
  tag(G.VTTCue.prototype, 'VTTCue');
  fields(G.VTTCue.prototype, 'text vertical snapToLines line lineAlign position positionAlign size align');
  var TextTrackCueList = itemsIface('TextTrackCueList');
  delete TextTrackCueList.prototype.item;
  def(TextTrackCueList.prototype, 'getCueById', function (id) { return itemsOf(this).filter(function (c) { return id !== '' && c.id === String(id); })[0] || null; });
  var TextTrack = domIface('TextTrack', G.EventTarget);
  defineHandler(TextTrack.prototype, 'cuechange');
  slots(TextTrack.prototype, 'kind label language id inBandMetadataTrackDispatchType');
  slots(TextTrack.prototype, 'mode', { mode: function (v, old) { return v === 'disabled' || v === 'hidden' || v === 'showing' ? v : old; } });
  (function (d) {
    getter(TextTrack.prototype, 'mode', d.get, function (v) {
      var old = this.mode;
      d.set.call(this, v);
      if (old === 'disabled' && this.mode !== 'disabled' && this._el) loadTrack(this._el);
    });
  })(Object.getOwnPropertyDescriptor(TextTrack.prototype, 'mode'));
  function newTrack(kind, label, language, mode, media, el) {
    var t = Object.create(TextTrack.prototype);
    def(t, '_v', { kind: kind, label: label, language: language, id: el && el.id || '', inBandMetadataTrackDispatchType: '', mode: mode });
    def(t, '_cues', listOf(TextTrackCueList, []));
    def(t, '_media', media); def(t, '_el', el || null);
    return t;
  }
  getter(TextTrack.prototype, 'cues', function () { return this.mode === 'disabled' ? null : this._cues; });
  getter(TextTrack.prototype, 'activeCues', function () {
    if (this.mode === 'disabled') return null;
    var m = this._media(), now = m ? Number(m.currentTime) || 0 : 0;
    return listOf(TextTrackCueList, itemsOf(this._cues).filter(function (c) { return c.startTime <= now && now < c.endTime; }));
  });
  methods(TextTrack.prototype, {
    addCue: function (c) {
      if (!(c instanceof TextTrackCue)) throw new TypeError("Failed to execute 'addCue' on 'TextTrack': parameter 1 is not of type 'TextTrackCue'.");
      if (c._track) c._track.removeCue(c);
      def(c, '_track', this);
      setItems(this._cues, itemsOf(this._cues).concat(c).sort(function (a, b) { return a.startTime - b.startTime || b.endTime - a.endTime; }));
    },
    removeCue: function (c) {
      var l = itemsOf(this._cues), i = l.indexOf(c);
      if (i < 0) throw new DOMException("Failed to execute 'removeCue' on 'TextTrack': The specified cue is not listed in the TextTrack's list of cues.", 'NotFoundError');
      def(c, '_track', null);
      setItems(this._cues, l.filter(function (x) { return x !== c; }));
    }
  });
  var TextTrackList = itemsIface('TextTrackList', G.EventTarget);
  delete TextTrackList.prototype.item;
  ['addtrack', 'removetrack', 'change'].forEach(function (t) { defineHandler(TextTrackList.prototype, t); });
  def(TextTrackList.prototype, 'getTrackById', function (id) { return itemsOf(this).filter(function (t) { return t.id === String(id); })[0] || null; });
  // Os `<track>` filhos vêm antes das faixas de `addTextTrack`.
  getter(MP, 'textTracks', function () {
    var l = this.__tt || (def(this, '__tt', listOf(TextTrackList, [])), this.__tt);
    var now = Array.from(this.querySelectorAll('track'), function (e) { return e.track; }).concat(this.__added || []);
    var old = itemsOf(l);
    if (now.length !== old.length || now.some(function (t, i) { return t !== old[i]; })) setItems(l, now);
    return l;
  });
  def(MP, 'addTextTrack', function (kind, label, language) {
    if (['subtitles', 'captions', 'descriptions', 'chapters', 'metadata'].indexOf(kind) < 0) throw new TypeError("Failed to execute 'addTextTrack' on 'HTMLMediaElement': The provided value '" + kind + "' is not a valid enum value of type TextTrackKind.");
    var m = this, t = newTrack(kind, label === undefined ? '' : String(label), language === undefined ? '' : String(language), 'hidden', function () { return m; });
    def(this, '__added', (this.__added || []).concat(t));
    var l = this.textTracks;
    N.postTask(function () { dispatch(l, trusted(G.TrackEvent, 'addtrack', { track: t })); });
    return t;
  });
  var TKP = G.HTMLTrackElement.prototype;
  constants('HTMLTrackElement', 'NONE=0 LOADING=1 LOADED=2 ERROR=3');
  getter(TKP, 'readyState', function () { return this.__trs || 0; });
  getter(TKP, 'track', function () {
    if (!this.__track) {
      var el = this, k = (this.getAttribute('kind') || 'subtitles').toLowerCase();
      if (['subtitles', 'captions', 'descriptions', 'chapters', 'metadata'].indexOf(k) < 0) k = 'metadata';
      def(this, '__track', newTrack(k, this.getAttribute('label') || '', this.getAttribute('srclang') || '', 'disabled', function () { return el.parentElement; }, this));
      if (this.hasAttribute('default')) N.postTask(function () { if (el.__track.mode === 'disabled') el.__track.mode = k === 'metadata' ? 'hidden' : 'showing'; });
    }
    return this.__track;
  });
  function loadTrack(el) {
    if (el.__trs || !el.getAttribute('src')) return;
    def(el, '__trs', 1);
    fetch(el.src).then(function (r) { if (!r.ok) throw r; return r.text(); }).then(function (text) {
      var cues = parseVtt(text);
      if (!cues) throw new Error('WebVTT');
      cues.forEach(function (c) { el.__track.addCue(c); });
      def(el, '__trs', 2);
      dispatch(el, trusted(Event, 'load', {}));
    }).catch(function () { def(el, '__trs', 3); dispatch(el, trusted(Event, 'error', {})); });
  }
  function vttTime(s) {
    var m = /^(?:(\d{2,}):)?([0-5]\d):([0-5]\d)\.(\d{3})$/.exec(s);
    return m ? (+(m[1] || 0) * 60 + +m[2]) * 60 + +m[3] + +m[4] / 1000 : NaN;
  }
  function parseVtt(text) {
    var lines = text.replace(/^\uFEFF/, '').replace(/\r\n?/g, '\n').split('\n'), out = [];
    if (!/^WEBVTT(?:[ \t]|$)/.test(lines[0])) return null;
    for (var i = 1; i < lines.length; i++) {
      if (lines[i].indexOf('-->') < 0) continue;
      var m = /^\s*(\S+)\s*-->\s*(\S+)(.*)$/.exec(lines[i]), a = m ? vttTime(m[1]) : NaN, b = m ? vttTime(m[2]) : NaN;
      var id = lines[i - 1] && i > 1 ? lines[i - 1] : '', body = [];
      for (i++; i < lines.length && lines[i] !== '' && lines[i].indexOf('-->') < 0; i++) body.push(lines[i]);
      if (lines[i] !== undefined && lines[i] !== '') i--;
      if (a !== a || b !== b) continue;
      var c = new G.VTTCue(a, b, body.join('\n'));
      c.id = id;
      m[3].trim().split(/\s+/).forEach(function (s) {
        var p = s.split(':'), v = (p[1] || '').split(',');
        if (p[0] === 'vertical' && /^(rl|lr)$/.test(v[0])) c.vertical = v[0];
        else if (p[0] === 'line' && v[0]) { c.snapToLines = !/%$/.test(v[0]); var n = parseFloat(v[0]); if (n === n) c.line = n; if (v[1]) c.lineAlign = v[1]; }
        else if (p[0] === 'position' && /%$/.test(v[0])) { c.position = parseFloat(v[0]); if (v[1]) c.positionAlign = v[1]; }
        else if (p[0] === 'size' && /%$/.test(v[0])) c.size = parseFloat(v[0]);
        else if (p[0] === 'align' && /^(start|center|end|left|right)$/.test(v[0])) c.align = v[0];
      });
      out.push(c);
    }
    return out;
  }
  domIface('MediaError');
  constants('MediaError', 'MEDIA_ERR_ABORTED=1 MEDIA_ERR_NETWORK=2 MEDIA_ERR_DECODE=3 MEDIA_ERR_SRC_NOT_SUPPORTED=4');
  fields(G.MediaError.prototype, 'code message');

  // ------------------------------------------------------- scheduler
  var TaskSignal = domIface('TaskSignal', G.AbortSignal);
  defineHandler(TaskSignal.prototype, 'prioritychange');
  getter(TaskSignal.prototype, 'priority', function () { return this._prio || 'user-visible'; });
  domIface('TaskController', G.AbortController, function TaskController(o) {
    if (!new.target) throw new TypeError("Failed to construct 'TaskController': Please use the 'new' operator.");
    var s = Object.setPrototypeOf(newSignal(), TaskSignal.prototype);
    def(s, '_prio', o && o.priority || 'user-visible');
    def(this, '_s', s);
  });
  def(G.TaskController.prototype, 'setPriority', function (p) {
    if (PRIORITIES[p] === undefined) throw new TypeError("Failed to execute 'setPriority' on 'TaskController': The provided value '" + p + "' is not a valid enum value of type TaskPriority.");
    if (this.signal.priority === p) return;
    def(this.signal, '_prio', String(p));
    dispatch(this.signal, trusted(Event, 'prioritychange', {}));
  });
  var PRIORITIES = { 'user-blocking': 0, 'user-visible': 1, background: 2 };
  var schedQueue = [], schedOn = false, schedSeq = 0;
  function schedPrio(t) { return PRIORITIES[t.prio || t.signal && t.signal._prio || 'user-visible']; }
  function schedPush(t) {
    t.seq = schedSeq++;
    schedQueue.push(t);
    if (schedOn) return;
    schedOn = true;
    N.postTask(schedRun);
  }
  function schedRun() {
    schedQueue.sort(function (a, b) { return schedPrio(a) - schedPrio(b) || (b.cont ? 1 : 0) - (a.cont ? 1 : 0) || a.seq - b.seq; });
    var t = schedQueue.shift();
    if (schedQueue.length) N.postTask(schedRun); else schedOn = false;
    if (t && !t.dead) t.run();
  }
  var Scheduler = domIface('Scheduler');
  methods(Scheduler.prototype, {
    postTask: function (cb, o) {
      o = o || {};
      if (typeof cb !== 'function') return rejected(new TypeError("Failed to execute 'postTask' on 'Scheduler': parameter 1 is not of type 'Function'."));
      if (o.priority !== undefined && PRIORITIES[o.priority] === undefined) return rejected(new TypeError("Failed to execute 'postTask' on 'Scheduler': Failed to read the 'priority' property from 'SchedulerPostTaskOptions': The provided value '" + o.priority + "' is not a valid enum value of type TaskPriority."));
      return new Promise(function (res, rej) {
        var sg = o.signal || null, t = { prio: o.priority, signal: sg };
        if (sg && sg.aborted) { rej(sg.reason); return; }
        function stop() { t.dead = true; rej(sg.reason); }
        t.run = function () {
          if (sg) sg.removeEventListener('abort', stop);
          try { res(cb()); } catch (e) { rej(e); }
        };
        if (sg) sg.addEventListener('abort', stop);
        if (o.delay > 0) setTimeout(function () { if (!t.dead) schedPush(t); }, Number(o.delay)); else schedPush(t);
      });
    },
    yield: function () { return new Promise(function (res) { schedPush({ cont: true, run: res }); }); }
  });
  var scheduler = Object.create(Scheduler.prototype);
  getter(G, 'scheduler', function () { return scheduler; });

  // Marca `[object X]` do que ainda não tinha.
  ['Location', 'Storage', 'MediaQueryList', 'MutationObserver', 'MutationRecord', 'IntersectionObserver', 'IntersectionObserverEntry',
    'ResizeObserver', 'ResizeObserverEntry', 'ResizeObserverSize', 'AbortSignal', 'AbortController', 'MessagePort', 'MessageChannel', 'Response', 'FormData',
    'URL', 'URLSearchParams', 'TextEncoder', 'TextDecoder', 'FileReader', 'Worker', 'DOMRect', 'DOMRectReadOnly', 'EventSource', 'WebSocket', 'CryptoKey',
    'FontFace', 'EventTarget', 'DOMException', 'SourceBufferList'].forEach(function (n) {
    var P = G[n] && G[n].prototype;
    if (P && !Object.prototype.hasOwnProperty.call(P, Symbol.toStringTag)) tag(P, n);
  });

  // Fora de um contexto seguro estas APIs não existem.
  if (!G.isSecureContext) {
    delete G.Crypto.prototype.subtle;
    delete G.Crypto.prototype.randomUUID;
    delete G.SubtleCrypto;
    delete G.CryptoKey;
  }
