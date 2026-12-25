  // --------------------------------------------------- faixas de texto
  // Colado no ifaces.js na marca @midia:faixas@. O arquivo WebVTT é lido em
  // webvtt.rs; aqui ficam os objetos, a carga do `<track>` e quais falas
  // valem em cada instante. Quem desenha é o rush-layout (cues.rs).
  var TextTrackCue = domIface('TextTrackCue', G.EventTarget);
  ['enter', 'exit'].forEach(function (t) { defineHandler(TextTrackCue.prototype, t); });
  // Acessores com conferência: um valor fora da lista é ignorado, e mexer
  // numa fala que está na tela a redesenha.
  function cueFields(P, rules) {
    Object.keys(rules).forEach(function (k) {
      getter(P, k, function () { return (this._c || illegalInvocation())[k]; }, function (v) {
        var ok = rules[k](v, (this._c || illegalInvocation())[k]);
        if (ok === undefined) return;
        this._c[k] = ok;
        if (this._track) { sortCues(this._track); later(this._track._media()); }
      });
    });
  }
  function among(list) { return function (v) { v = String(v); return list.indexOf(v) < 0 ? undefined : v; }; }
  function cueTime(v) {
    v = Number(v);
    if (v !== v || v === -Infinity) throw new TypeError('The provided double value is non-finite.');
    return v;
  }
  function cuePercent(v) {
    v = Number(v);
    if (v !== v) throw new TypeError('The provided double value is non-finite.');
    if (v < 0 || v > 100) throw new DOMException('The value provided (' + v + ') is outside the range [0, 100].', 'IndexSizeError');
    return v;
  }
  cueFields(TextTrackCue.prototype, { id: String, startTime: cueTime, endTime: cueTime, pauseOnExit: Boolean });
  getter(TextTrackCue.prototype, 'track', function () { return this._track || null; });
  Object.setPrototypeOf(G.VTTCue.prototype, TextTrackCue.prototype);
  Object.setPrototypeOf(G.VTTCue, TextTrackCue);
  tag(G.VTTCue.prototype, 'VTTCue');
  cueFields(G.VTTCue.prototype, {
    text: String, vertical: among(['', 'rl', 'lr']), snapToLines: Boolean,
    line: function (v) { return v === 'auto' ? v : cueTime(v); },
    lineAlign: among(['start', 'center', 'end']),
    position: function (v) { return v === 'auto' ? v : cuePercent(v); },
    positionAlign: among(['line-left', 'center', 'line-right', 'auto']),
    size: cuePercent, align: among(['start', 'center', 'end', 'left', 'right'])
  });
  def(G.VTTCue.prototype, 'getCueAsHTML', function () {
    var top = D.createDocumentFragment(), stack = [top];
    N.vttTokens(this.text).forEach(function (t) {
      var at = stack[stack.length - 1];
      if (t[0] === 'text') at.appendChild(D.createTextNode(t[1]));
      else if (t[0] === 'time') at.appendChild(D.createProcessingInstruction('timestamp', t[1]));
      else if (t[0] === 'close') stack.pop();
      else {
        var el = D.createElement({ c: 'span', v: 'span', lang: 'span' }[t[1]] || t[1]);
        if (t[2]) el.className = t[2];
        if (t[1] === 'v') el.title = t[3];
        if (t[1] === 'lang') el.lang = t[3];
        at.appendChild(el);
        stack.push(el);
      }
    });
    return top;
  });

  var TextTrackCueList = itemsIface('TextTrackCueList');
  delete TextTrackCueList.prototype.item;
  def(TextTrackCueList.prototype, 'getCueById', function (id) { return itemsOf(this).filter(function (c) { return id !== '' && c.id === String(id); })[0] || null; });
  var TextTrack = domIface('TextTrack', G.EventTarget);
  defineHandler(TextTrack.prototype, 'cuechange');
  slots(TextTrack.prototype, 'inBandMetadataTrackDispatchType');
  var TRACK_KINDS = ['subtitles', 'captions', 'descriptions', 'chapters', 'metadata'];
  function kindOf(el) {
    var k = el.getAttribute('kind');
    if (k === null) return 'subtitles';
    k = k.toLowerCase();
    return TRACK_KINDS.indexOf(k) < 0 ? 'metadata' : k;
  }
  // As do `<track>` seguem os atributos dele.
  [['kind', kindOf], ['label', 'label'], ['language', 'srclang'], ['id', 'id']].forEach(function (p) {
    getter(TextTrack.prototype, p[0], function () {
      var v = this._v || illegalInvocation();
      if (!this._el) return v[p[0]];
      return typeof p[1] === 'string' ? this._el.getAttribute(p[1]) || '' : p[1](this._el);
    });
  });
  getter(TextTrack.prototype, 'mode', function () { return (this._v || illegalInvocation()).mode; }, function (v) {
    var s = this._v || illegalInvocation();
    v = String(v);
    if (['disabled', 'hidden', 'showing'].indexOf(v) < 0 || v === s.mode) return;
    s.mode = v;
    if (this._el) def(this._el, '__auto', true);
    var m = this._media();
    if (!m) return;
    var l = m.textTracks;
    N.postTask(function () { dispatch(l, trusted(Event, 'change', {})); });
    later(m);
  });
  function newTrack(kind, label, language, mode, media, el) {
    var t = Object.create(TextTrack.prototype);
    def(t, '_v', { kind: kind, label: label, language: language, id: '', inBandMetadataTrackDispatchType: '', mode: mode });
    def(t, '_cues', listOf(TextTrackCueList, []));
    def(t, '_on', []);
    def(t, '_media', media); def(t, '_el', el || null);
    return t;
  }
  function sortCues(t) {
    setItems(t._cues, itemsOf(t._cues).slice().sort(function (a, b) { return a.startTime - b.startTime || b.endTime - a.endTime; }));
  }
  function cuesAt(t, now) {
    return itemsOf(t._cues).filter(function (c) { return c.startTime <= now && now < c.endTime; });
  }
  getter(TextTrack.prototype, 'cues', function () { return this.mode === 'disabled' ? null : this._cues; });
  getter(TextTrack.prototype, 'activeCues', function () {
    if (this.mode === 'disabled') return null;
    var m = this._media();
    return listOf(TextTrackCueList, cuesAt(this, m ? m.currentTime : 0));
  });
  methods(TextTrack.prototype, {
    addCue: function (c) {
      if (!(c instanceof TextTrackCue)) throw new TypeError("Failed to execute 'addCue' on 'TextTrack': parameter 1 is not of type 'TextTrackCue'.");
      if (c._track) c._track.removeCue(c);
      def(c, '_track', this);
      // Quase sempre em ordem: põe no lugar certo sem ordenar tudo de novo.
      var l = itemsOf(this._cues), i = l.length;
      while (i > 0 && (l[i - 1].startTime > c.startTime || l[i - 1].startTime === c.startTime && l[i - 1].endTime < c.endTime)) i--;
      if (i === l.length) { l.push(c); Object.defineProperty(this._cues, i, { value: c, enumerable: true, configurable: true }); }
      else setItems(this._cues, l.slice(0, i).concat(c, l.slice(i)));
      later(this._media());
    },
    removeCue: function (c) {
      var l = itemsOf(this._cues), i = l.indexOf(c);
      if (i < 0) throw new DOMException("Failed to execute 'removeCue' on 'TextTrack': The specified cue is not listed in the TextTrack's list of cues.", 'NotFoundError');
      def(c, '_track', null);
      setItems(this._cues, l.filter(function (x) { return x !== c; }));
      later(this._media());
    }
  });

  var TextTrackList = itemsIface('TextTrackList', G.EventTarget);
  delete TextTrackList.prototype.item;
  ['addtrack', 'removetrack', 'change'].forEach(function (t) { defineHandler(TextTrackList.prototype, t); });
  def(TextTrackList.prototype, 'getTrackById', function (id) { return itemsOf(this).filter(function (t) { return t.id === String(id); })[0] || null; });
  // Os `<track>` filhos vêm antes das faixas de `addTextTrack`.
  getter(MP, 'textTracks', function () {
    var l = this.__tt || (def(this, '__tt', listOf(TextTrackList, [])), this.__tt);
    var now = [];
    for (var c = this.firstElementChild; c; c = c.nextElementSibling) if (c.localName === 'track') now.push(c.track);
    now = now.concat(this.__added || []);
    var old = itemsOf(l);
    if (now.length !== old.length || now.some(function (t, i) { return t !== old[i]; })) {
      setItems(l, now);
      now.forEach(function (t) { if (old.indexOf(t) < 0) listEvent(l, 'addtrack', t); });
      old.forEach(function (t) { if (now.indexOf(t) < 0) listEvent(l, 'removetrack', t); });
      later(this);
    }
    return l;
  });
  function listEvent(l, type, t) {
    N.postTask(function () { dispatch(l, trusted(G.TrackEvent, type, { track: t })); });
  }
  def(MP, 'addTextTrack', function (kind, label, language) {
    if (TRACK_KINDS.indexOf(kind) < 0) throw new TypeError("Failed to execute 'addTextTrack' on 'HTMLMediaElement': The provided value '" + kind + "' is not a valid enum value of type TextTrackKind.");
    var m = this, t = newTrack(kind, label === undefined ? '' : String(label), language === undefined ? '' : String(language), 'hidden', function () { return m; });
    def(this, '__added', (this.__added || []).concat(t));
    this.textTracks;
    return t;
  });

  var TKP = G.HTMLTrackElement.prototype;
  constants('HTMLTrackElement', 'NONE=0 LOADING=1 LOADED=2 ERROR=3');
  getter(TKP, 'readyState', function () { return this.__trs || 0; });
  getter(TKP, 'track', function () {
    var el = this;
    if (!el.__track) {
      def(el, '__track', newTrack('', '', '', 'disabled', function () { var p = el.parentElement; return p instanceof G.HTMLMediaElement ? p : null; }, el));
    }
    return el.__track;
  });

  // Um `<track src>` ligado: busca o arquivo com as regras de CORS do
  // `crossorigin` da mídia. Sem o atributo, só vale a própria origem.
  function loadTrack(m, el) {
    var url = el.getAttribute('src') ? el.src : '';
    if (el.__turl === url) return;
    def(el, '__turl', url);
    var t = el.track, gen = (el.__tgen || 0) + 1;
    def(el, '__tgen', gen);
    itemsOf(t._cues).forEach(function (c) { def(c, '_track', null); });
    setItems(t._cues, []);
    function end(state, type) {
      def(el, '__trs', state);
      dispatch(el, trusted(Event, type, {}));
      later(m);
    }
    if (!url) {
      def(el, '__trs', 0);
      if (el.hasAttribute('src')) N.postTask(function () { end(3, 'error'); });
      return;
    }
    def(el, '__trs', 1);
    var cors = m.getAttribute('crossorigin');
    rawFetch({
      url: url, method: 'GET', headers: [],
      mode: cors === null && !/^(data|blob):/i.test(url) ? 'same-origin' : 'cors',
      credentials: cors !== null && cors.toLowerCase() === 'use-credentials' ? 'include' : 'same-origin'
    }, function (err, status, statusText, u, hdrs, body, redirected, type, raw) {
      var ok = !err && status >= 200 && status < 300;
      if (!ok || el.__tgen !== gen) {
        if (body) N.bodyFree(body);
        if (!ok && el.__tgen === gen) end(3, 'error');
        return;
      }
      var cues = N.vttParse(N.textDecode(raw || N.bodyBytes(body), 'utf-8'));
      if (!cues) { end(3, 'error'); return; }
      var made = cues.map(function (f) {
        var c = new G.VTTCue(f[1], f[2], f[3]);
        ['id', , , , 'vertical', 'snapToLines', 'line', 'lineAlign', 'position', 'positionAlign', 'size', 'align'].forEach(function (k, i) { c._c[k] = f[i]; });
        def(c, '_track', t);
        return c;
      });
      setItems(t._cues, itemsOf(t._cues).concat(made));
      sortCues(t);
      end(2, 'load');
    });
  }

  // `default`: a primeira legenda marcada aparece, se nenhuma apareceu.
  function pickDefault(l) {
    var shown = l.some(function (t) { return t.mode === 'showing' && isCaption(t); });
    l.forEach(function (t) {
      if (!t._el || t._el.__auto) return;
      def(t._el, '__auto', true);
      if (t.mode !== 'disabled' || !t._el.hasAttribute('default')) return;
      if (!isCaption(t)) t._v.mode = 'hidden';
      else if (!shown) { t._v.mode = 'showing'; shown = true; }
    });
  }
  function isCaption(t) { return t.kind === 'subtitles' || t.kind === 'captions'; }

  function later(m) { if (m) N.mediaSync(m); }
  var mediaNow = Object.getOwnPropertyDescriptor(MP, 'currentTime').get;

  // Tarefa pedida pelo `N.mediaSync` e pelo relógio da mídia (media_ui.rs):
  // acerta a lista, carrega o que foi ligado e troca as falas da vez.
  // `jumped`: o tempo não veio andando até aqui.
  function mediaTracks(m, jumped) {
    if (!m.__tt && !m.querySelector('track')) return;
    var l = itemsOf(m.textTracks), now = mediaNow.call(m), next = Infinity;
    pickDefault(l);
    var last = jumped || !(m.__march <= now) ? now : m.__march;
    def(m, '__march', now);
    var events = [], moved = [], pause = false, show = [];
    l.forEach(function (t) {
      if (t.mode === 'disabled') { t._on.length = 0; return; }
      if (t._el) loadTrack(m, t._el);
      var on = [], cues = itemsOf(t._cues), before = t._on, changed = false;
      function add(c, type, at) {
        changed = true;
        events.push([at, events.length, c, type]);
        if (type === 'exit' && c.pauseOnExit) pause = true;
      }
      for (var i = 0; i < cues.length; i++) {
        var c = cues[i], a = c.startTime, z = c.endTime;
        if (a > now) { next = Math.min(next, a); break; }
        if (now < z) { on.push(c); next = Math.min(next, z); if (before.indexOf(c) < 0) add(c, 'enter', a); }
        // Começou e acabou entre uma olhada e outra.
        else if (a > last && before.indexOf(c) < 0) { add(c, 'enter', a); add(c, 'exit', z); }
      }
      before.forEach(function (c) { if (on.indexOf(c) < 0) add(c, 'exit', c.endTime); });
      def(t, '_on', on);
      if (changed) moved.push(t);
      if (t.mode === 'showing' && isCaption(t)) on.forEach(function (c) { if (c instanceof G.VTTCue) show.push(c); });
    });
    var flat = [];
    show.forEach(function (c) {
      flat.push(c.text, c.snapToLines, c.line === 'auto' ? NaN : c.line, c.lineAlign, c.position === 'auto' ? NaN : c.position, c.positionAlign, c.size, c.align);
    });
    var caps = l.filter(function (t) { return isCaption(t) && !(t._el && t._el.__trs === 3); }), on = -1;
    caps.forEach(function (t, i) { if (on < 0 && t.mode === 'showing') on = i; });
    N.mediaCues(m, flat, next, caps.map(function (t, i) { return t.label || langName(t.language) || 'Legenda ' + (i + 1); }), on);
    def(m, '__caps', caps);
    if (pause) MP.pause.call(m);
    events.sort(function (a, b) { return a[0] - b[0] || a[1] - b[1]; });
    events.forEach(function (e) { dispatch(e[2], trusted(Event, e[3], {})); });
    moved.forEach(function (t) {
      dispatch(t, trusted(Event, 'cuechange', {}));
      if (t._el) dispatch(t._el, trusted(Event, 'cuechange', {}));
    });
  }
  function langName(code) {
    if (!code) return '';
    try { code = new Intl.DisplayNames(['pt-BR'], { type: 'language' }).of(code) || code; } catch (e) { /* código estranho: vai como está */ }
    return code.charAt(0).toUpperCase() + code.slice(1);
  }
  // Escolha no menu de legendas dos controles; -1 desliga.
  function mediaCaption(m, i) {
    (m.__caps || []).forEach(function (t, k) {
      if (k === i) t.mode = 'showing';
      else if (t.mode === 'showing') t.mode = 'disabled';
    });
  }
