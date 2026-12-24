  // Web Animations: `element.animate()`, `Animation`, `KeyframeEffect`,
  // `document.timeline`, os objetos das animações e transições do CSS e os
  // eventos delas. Quem anima é o motor (anims.rs), que tem um relógio por
  // animação; aqui ficam as regras da especificação (Web Animations 1, seção
  // 4.4) sobre esse relógio. Colado no prelúdio na marca `@dom:animacoes@`.

  // As que ainda valem ou esperam algo, por número. As outras só existem
  // enquanto a página as segura.
  var ANIMS = new Map();
  eventClass('AnimationPlaybackEvent', Event, { currentTime: null, timelineTime: null });

  // ----------------------------------------------------------- linha do tempo
  var TimelineC = domIface('AnimationTimeline', null);
  getter(TimelineC.prototype, 'currentTime', function () { return timelineNow(this); });
  var DocumentTimelineC = domIface('DocumentTimeline', TimelineC, function (o) {
    if (!new.target) throw new TypeError("Failed to construct 'DocumentTimeline': Please use the 'new' operator.");
    def(this, '_origin', Number(o && o.originTime || 0));
  });
  function timelineNow(t) { return t ? N.animNow() - t._origin : null; }
  var DOC_TIMELINE = new DocumentTimelineC();
  getter(G.Document.prototype, 'timeline', function () { return DOC_TIMELINE; });

  // ------------------------------------------------------------------ efeito
  var FILLS = /^(none|forwards|backwards|both|auto)$/, DIRECTIONS = /^(normal|reverse|alternate|alternate-reverse)$/;
  var COMPOSITES = /^(replace|add|accumulate)$/;
  function oneOf(re, v, what) {
    v = String(v);
    if (!re.test(v)) throw new TypeError("The provided value '" + v + "' is not a valid enum value of type " + what + '.');
    return v;
  }
  function easingOf(v) {
    v = String(v).trim();
    if (N.animEasing(v, 0) === null) throw new TypeError("'" + v + "' is not a valid value for easing");
    return v;
  }
  function finite(v, what) {
    v = Number(v);
    if (!isFinite(v)) throw new TypeError(what + ' must be a finite number.');
    return v;
  }
  // Põe em `t` os tempos que `o` traz.
  function setTiming(t, o) {
    var n = Object.assign({}, t);
    if (o.delay !== undefined) n.delay = finite(o.delay, 'delay');
    if (o.endDelay !== undefined) n.endDelay = finite(o.endDelay, 'endDelay');
    if (o.fill !== undefined) n.fill = oneOf(FILLS, o.fill, 'FillMode');
    if (o.iterationStart !== undefined) {
      n.iterationStart = finite(o.iterationStart, 'iterationStart');
      if (n.iterationStart < 0) throw new TypeError('iterationStart must be non-negative.');
    }
    if (o.iterations !== undefined) {
      n.iterations = Number(o.iterations);
      if (!(n.iterations >= 0)) throw new TypeError('iterations must be non-negative.');
    }
    if (o.duration !== undefined) {
      n.duration = typeof o.duration === 'string' ? o.duration : Number(o.duration);
      if (n.duration !== 'auto' && !(typeof n.duration === 'number' && n.duration >= 0)) throw new TypeError("duration must be non-negative or auto.");
    }
    if (o.direction !== undefined) n.direction = oneOf(DIRECTIONS, o.direction, 'PlaybackDirection');
    if (o.easing !== undefined) n.easing = easingOf(o.easing);
    return n;
  }
  var NO_TIMING = { delay: 0, endDelay: 0, fill: 'auto', iterationStart: 0, iterations: 1, duration: 'auto', direction: 'normal', easing: 'linear' };

  function propName(k) {
    if (k.slice(0, 2) === '--') return k;
    if (k === 'cssFloat') return 'float';
    if (k === 'cssOffset') return 'offset';
    if (k === 'float' || k === 'offset' || k.indexOf('-') >= 0) return null;
    var p = k.replace(/[A-Z]/g, function (c) { return '-' + c.toLowerCase(); });
    return /^(webkit|moz|ms)-/.test(p) ? '-' + p : p;
  }
  function propsOf(o, each) {
    Object.keys(o).forEach(function (k) {
      if (k === 'offset' || k === 'easing' || k === 'composite') return;
      var p = propName(k);
      if (p) each(k, p, o[k]);
    });
  }
  // Os quadros-chave nas duas formas que a página pode dar.
  function readFrames(kf) {
    if (kf === null || kf === undefined) return [];
    if (typeof kf !== 'object' && typeof kf !== 'function') throw new TypeError('Keyframes must be an object or an array.');
    var out = [], given;
    if (typeof kf[Symbol.iterator] === 'function') {
      Array.from(kf).forEach(function (o) {
        if (o !== null && o !== undefined && typeof o !== 'object') throw new TypeError('Keyframes must be objects.');
        o = o || {};
        var f = { offset: o.offset === undefined || o.offset === null ? null : Number(o.offset), easing: o.easing === undefined ? 'linear' : o.easing, composite: o.composite === undefined ? 'auto' : o.composite, props: [] };
        propsOf(o, function (k, p, v) { f.props.push([k, p, String(v)]); });
        out.push(f);
      });
    } else {
      var at = new Map();
      propsOf(kf, function (k, p, v) {
        v = Array.isArray(v) ? v : [v];
        v.forEach(function (x, i) {
          var o = v.length === 1 ? 1 : i / (v.length - 1), f = at.get(o);
          if (!f) at.set(o, f = { offset: null, computed: o, easing: 'linear', composite: 'auto', props: [] });
          f.props.push([k, p, String(x)]);
        });
      });
      out = Array.from(at.values()).sort(function (a, b) { return a.computed - b.computed; });
      var asList = function (v) { return v === undefined ? [] : Array.isArray(v) ? v : [v]; };
      given = asList(kf.offset);
      out.forEach(function (f, i) { if (i < given.length && given[i] !== null) f.offset = Number(given[i]); });
      given = asList(kf.easing);
      if (given.length) out.forEach(function (f, i) { f.easing = given[i % given.length]; });
      given = asList(kf.composite);
      if (given.length) out.forEach(function (f, i) { f.composite = given[i % given.length]; });
    }
    var last = 0;
    out.forEach(function (f) {
      f.easing = easingOf(f.easing);
      if (f.composite !== 'auto') oneOf(COMPOSITES, f.composite, 'CompositeOperation');
      if (f.offset === null) return;
      if (!(f.offset >= 0 && f.offset <= 1)) throw new TypeError('Offsets must be null or in the range [0,1].');
      if (f.offset < last) throw new TypeError('Offsets must be monotonically non-decreasing.');
      last = f.offset;
    });
    // Quem não disse a posição se espalha entre os vizinhos que disseram.
    var n = out.length;
    if (n) {
      out.forEach(function (f) { f.computed = f.offset; });
      if (n > 1 && out[0].computed === null) out[0].computed = 0;
      if (out[n - 1].computed === null) out[n - 1].computed = 1;
      for (var i = 0; i < n; i++) {
        if (out[i].computed !== null) continue;
        var j = i;
        while (out[j].computed === null) j++;
        var a = i ? out[i - 1].computed : 0, step = (out[j].computed - a) / (j - i + 1);
        for (var k = i; k < j; k++) out[k].computed = a + step * (k - i + 1);
      }
    }
    return out;
  }

  var EffectC = domIface('AnimationEffect', null);
  var KeyframeEffectC = domIface('KeyframeEffect', EffectC, function (target, frames, o) {
    if (!new.target) throw new TypeError("Failed to construct 'KeyframeEffect': Please use the 'new' operator.");
    if (target instanceof KeyframeEffectC) {
      var s = target._e;
      def(this, '_e', { target: s.target, pseudo: s.pseudo, timing: Object.assign({}, s.timing), frames: s.frames, composite: s.composite, anim: null });
      return;
    }
    if (target !== null && !(target instanceof G.Element)) throw new TypeError("Failed to construct 'KeyframeEffect': parameter 1 is not of type 'Element'.");
    def(this, '_e', newEffect(target, frames, o));
  });
  // Os pseudo-elementos que têm caixa própria no motor.
  function pseudoOf(v) {
    if (v === null || v === undefined) return '';
    v = String(v).toLowerCase();
    if (/^:(before|after)$/.test(v)) v = ':' + v;
    if (/^::(before|after|backdrop)$/.test(v)) return v;
    if (!/^::[a-z-]+(\(.*\))?$/.test(v)) throw new DOMException("'" + v + "' is not a valid pseudo-element selector.", 'SyntaxError');
    throw new DOMException("Animating '" + v + "' is not supported.", 'NotSupportedError');
  }
  function newEffect(target, frames, o) {
    if (typeof o === 'number' || o === undefined || o === null) o = o ? { duration: o } : {};
    return {
      target: target, pseudo: pseudoOf(o.pseudoElement), timing: setTiming(NO_TIMING, o), frames: readFrames(frames),
      composite: o.composite === undefined ? 'replace' : oneOf(COMPOSITES, o.composite, 'CompositeOperation'), anim: null
    };
  }
  function activeOf(t) {
    var d = t.duration === 'auto' ? 0 : t.duration;
    return d === 0 || t.iterations === 0 ? 0 : d * t.iterations;
  }
  function endOf(t) { return Math.max(0, t.delay + activeOf(t) + t.endDelay); }
  function computedTiming(e) {
    var s = e.timing, t = Object.assign({}, s), a = e.anim && e.anim._a;
    if (t.fill === 'auto') t.fill = 'none';
    if (t.duration === 'auto') t.duration = 0;
    var active = activeOf(s), end = endOf(s), local = a ? currentOf(a) : null, back = !!a && rateOf(a) < 0;
    var from = Math.max(Math.min(t.delay, end), 0), to = Math.max(Math.min(t.delay + active, end), 0);
    var phase = local === null ? 'idle' : local < from || back && local === from ? 'before' : local > to || !back && local === to ? 'after' : 'active';
    var at = null;
    if (phase === 'active') at = local - t.delay;
    else if (phase === 'before' && (t.fill === 'backwards' || t.fill === 'both')) at = Math.max(local - t.delay, 0);
    else if (phase === 'after' && (t.fill === 'forwards' || t.fill === 'both')) at = Math.max(Math.min(local - t.delay, active), 0);
    t.activeDuration = active; t.endTime = end; t.localTime = local;
    t.progress = null; t.currentIteration = null;
    if (at === null) return t;
    var overall = t.iterationStart + (t.duration === 0 ? phase === 'before' ? 0 : t.iterations : at / t.duration);
    var p = overall === Infinity ? t.iterationStart % 1 : overall % 1;
    if (p === 0 && phase !== 'before' && at === active && t.iterations !== 0) p = 1;
    var it = phase === 'after' && t.iterations === Infinity ? Infinity : p === 1 ? Math.floor(overall) - 1 : Math.floor(overall);
    var odd = it !== Infinity && it % 2 === 1;
    if (t.direction === 'reverse' || t.direction === (odd ? 'alternate' : 'alternate-reverse')) p = 1 - p;
    t.currentIteration = it;
    t.progress = N.animEasing(t.easing, p);
    return t;
  }
  methods(EffectC.prototype, {
    getTiming: function () { return Object.assign({}, this._e.timing); },
    getComputedTiming: function () { return computedTiming(this._e); },
    updateTiming: function (o) { this._e.timing = setTiming(this._e.timing, o || {}); effectChanged(this._e); }
  });
  methods(KeyframeEffectC.prototype, {
    getKeyframes: function () {
      return this._e.frames.map(function (f) {
        var o = { offset: f.offset, computedOffset: f.computed, easing: f.easing, composite: f.composite };
        f.props.forEach(function (p) { o[p[0]] = p[2]; });
        return o;
      });
    },
    setKeyframes: function (k) { this._e.frames = readFrames(k); effectChanged(this._e); }
  });
  getter(KeyframeEffectC.prototype, 'target', function () { return this._e.target; }, function (v) {
    if (v !== null && !(v instanceof G.Element)) throw new TypeError("Failed to set the 'target' property on 'KeyframeEffect': The provided value is not of type 'Element'.");
    this._e.target = v;
    effectChanged(this._e);
  });
  getter(KeyframeEffectC.prototype, 'composite', function () { return this._e.composite; }, function (v) {
    if (!COMPOSITES.test(String(v))) return;
    this._e.composite = String(v);
    effectChanged(this._e);
  });
  getter(KeyframeEffectC.prototype, 'pseudoElement', function () { return this._e.pseudo || null; }, function (v) {
    this._e.pseudo = pseudoOf(v);
    effectChanged(this._e);
  });
  function effectChanged(e) {
    if (!e.anim) return;
    var a = e.anim._a;
    pull(a);
    // Uma animação do CSS mexida pelo script passa a ser dele.
    toScript(a);
    detach(a);
    update(a, false, false);
  }

  // --------------------------------------------------------------- Animation
  function promise() {
    var d = { done: false };
    d.p = new Promise(function (res, rej) { d.res = function (v) { d.done = true; res(v); }; d.rej = rej; });
    // Quem não pediu a promessa não recebe uma rejeição sem tratamento.
    d.p.catch(function () {});
    return d;
  }
  // `id`: o número no motor; `css`: a faixa é do CSS; `on`: está no motor.
  function setup(o, id, effect, timeline) {
    var a = { o: o, id: id, name: '', css: false, on: false, effect: null, timeline: timeline, start: null, hold: null, rate: 1, next: null, wait: '', ready: promise(), fin: promise(), state: 'active' };
    a.ready.res(o);
    def(o, '_a', a);
    if (effect) { a.effect = effect; effect._e.anim = o; }
    return a;
  }
  var AnimationC = domIface('Animation', EventTarget, function (effect, timeline) {
    if (!new.target) throw new TypeError("Failed to construct 'Animation': Please use the 'new' operator.");
    if (effect && !(effect instanceof EffectC)) throw new TypeError("Failed to construct 'Animation': parameter 1 is not of type 'AnimationEffect'.");
    if (effect && effect._e.anim) release(effect._e.anim._a);
    setup(this, N.animId(), effect || null, timeline === undefined ? DOC_TIMELINE : timeline);
    def(this, '_id', '');
  });
  var CSSAnimationC = domIface('CSSAnimation', AnimationC);
  var CSSTransitionC = domIface('CSSTransition', AnimationC);
  getter(CSSAnimationC.prototype, 'animationName', function () { return this._a.name; });
  getter(CSSTransitionC.prototype, 'transitionProperty', function () { return this._a.name; });
  getter(AnimationC.prototype, 'id', function () { return this._id; }, function (v) { def(this, '_id', String(v)); });
  ['finish', 'cancel', 'remove'].forEach(function (t) { defineHandler(AnimationC.prototype, t); });

  function rateOf(a) { return a.next === null ? a.rate : a.next; }
  function currentOf(a) {
    if (a.hold !== null) return a.hold;
    var now = timelineNow(a.timeline);
    return a.start === null || now === null ? null : (now - a.start) * rateOf(a);
  }
  function endTime(a) { return a.effect ? endOf(a.effect._e.timing) : 0; }
  function stateOf(a) {
    var t = currentOf(a), r = rateOf(a);
    if (t === null && !a.wait) return 'idle';
    if (a.wait === 'pause' || a.start === null && a.wait !== 'play') return 'paused';
    if (t !== null && (r > 0 && t >= endTime(a) || r < 0 && t <= 0)) return 'finished';
    return 'running';
  }
  // Lê o relógio do motor; sem ele, a faixa saiu do elemento.
  function pull(a) {
    if (!a.on) return;
    var c = N.animClock(a.id);
    if (!c) { a.on = false; return; }
    var o = a.timeline ? a.timeline._origin : 0;
    a.start = c[0] === null ? null : c[0] - o;
    a.hold = c[1];
    if (a.next === null) a.rate = c[2];
    a.begun = !c[3];
    // Parou no fim no motor, que não segura a hora; aqui, sim.
    if (a.hold === null && a.start !== null && !a.wait) settle(a, false);
  }
  // Leva o relógio ao motor e diz quando há o que rever.
  function push(a) {
    var pending = false, now = timelineNow(a.timeline);
    if (a.on) {
      var o = a.timeline ? a.timeline._origin : 0;
      pending = N.animClockSet(a.id, a.start === null ? null : a.start + o, a.hold, rateOf(a), a.wait === 'play' && a.start === null);
    }
    var at = Infinity, r = rateOf(a);
    if (now !== null) {
      if (a.wait) at = pending ? Infinity : now;
      else if (a.start !== null && a.hold === null && r) at = a.start + (r > 0 ? endTime(a) : 0) / r;
    }
    if (a.wait || stateOf(a) === 'running' || a.on) {
      ANIMS.set(a.id, a.o);
      N.animWatch(a.id, a.timeline ? at + a.timeline._origin : at);
    } else {
      ANIMS.delete(a.id);
      N.animForget(a.id);
    }
  }
  function attach(a) {
    if (a.on || !a.effect || a.state === 'removed') return;
    // Uma do CSS que já saiu do elemento volta como do script.
    a.css = false;
    var e = a.effect._e, t = e.timing;
    if (!e.target || !e.frames.length) return;
    N.animEffect(a.id, e.target, [
      t.delay, t.endDelay, t.duration === 'auto' ? 0 : t.duration, t.iterations, t.iterationStart, t.direction, t.fill, t.easing, e.composite
    ], e.frames.map(function (f) {
      var row = [f.computed, f.easing, f.composite === 'auto' ? 'replace' : f.composite];
      f.props.forEach(function (p) { row.push(p[1], p[2]); });
      return row;
    }), e.pseudo);
    a.on = true;
  }
  function detach(a) {
    if (a.on) N.animCancel(a.id);
    a.on = false;
  }
  function toScript(a) {
    if (!a.css) return;
    detach(a);
    a.css = false;
  }
  // Larga o efeito (ele passou para outra animação).
  function release(a) {
    toScript(a);
    detach(a);
    a.effect._e.anim = null;
    a.effect = null;
    update(a, false, false);
  }
  function applyRate(a) {
    if (a.next !== null) { a.rate = a.next; a.next = null; }
  }
  function settle(a, seeked) {
    var now = timelineNow(a.timeline), r = a.rate, end = endTime(a);
    if (now === null || a.start === null || a.wait) return;
    var t = seeked ? currentOf(a) : (now - a.start) * r;
    if (t === null) return;
    if (r > 0 && t >= end) a.hold = seeked ? t : a.hold === null ? end : Math.max(Math.min(a.hold, t), end);
    else if (r < 0 && t <= 0) a.hold = seeked ? t : 0;
    else if (r !== 0) {
      if (seeked && a.hold !== null) a.start = now - a.hold / r;
      a.hold = null;
    }
  }
  // "Update an animation's finished state" (seção 4.4.13).
  function update(a, seeked, sync) {
    settle(a, seeked);
    var over = stateOf(a) === 'finished';
    var active = a.state !== 'removed' && stateOf(a) !== 'idle';
    if (over && active && !a.css) active = !!a.effect && computedTiming(a.effect._e).progress !== null;
    if (!active) detach(a); else attach(a);
    push(a);
    if (!over) {
      if (a.fin.done) a.fin = promise();
      return;
    }
    if (a.fin.done) return;
    if (sync) finished(a);
    else Promise.resolve().then(function () { if (!a.fin.done && stateOf(a) === 'finished') finished(a); });
  }
  function finished(a) {
    a.fin.res(a.o);
    playbackEvent(a, 'finish');
    replaceOlder(a);
  }
  function playbackEvent(a, type) {
    var t = type === 'cancel' ? null : currentOf(a), now = timelineNow(a.timeline);
    N.postTask(function () { dispatch(a.o, trusted(G.AnimationPlaybackEvent, type, { currentTime: t, timelineTime: now })); });
  }
  // Uma animação que terminou e segura o valor (`fill`) sai quando outras
  // mais novas, também terminadas, cobrem tudo o que ela mostra (seção 5.5).
  function replaceOlder(a) {
    var target = a.effect && a.effect._e.target, pseudo = a.effect && a.effect._e.pseudo, covered = {};
    if (!target || a.css) return;
    var list = [];
    ANIMS.forEach(function (o) {
      var b = o._a;
      if (!b.css && b.on && b.effect && b.effect._e.target === target && b.effect._e.pseudo === pseudo && stateOf(b) === 'finished') list.push(b);
    });
    list.sort(function (x, y) { return y.id - x.id; }).forEach(function (b) {
      var props = [];
      b.effect._e.frames.forEach(function (f) { f.props.forEach(function (p) { props.push(p[1]); }); });
      if (b.state === 'active' && props.every(function (p) { return covered[p]; })) {
        b.state = 'removed';
        detach(b);
        push(b);
        playbackEvent(b, 'remove');
      }
      props.forEach(function (p) { covered[p] = true; });
    });
  }
  function readyNow(a) {
    a.wait = '';
    a.ready.res(a.o);
  }
  function invalid(what, why) {
    throw new DOMException("Failed to execute '" + what + "' on 'Animation': " + why, 'InvalidStateError');
  }
  // Com o relógio já lido (`pull`).
  function play(a, rewind) {
    var paused = a.wait === 'pause', waiting = !!a.wait, r = rateOf(a), end = endTime(a), t = currentOf(a), seek = null;
    if (rewind && r >= 0 && (t === null || t < 0 || t >= end)) seek = 0;
    else if (rewind && r < 0 && (t === null || t <= 0 || t > end)) {
      if (end === Infinity) invalid('play', 'Cannot play reversed Animation with infinite target effect end.');
      seek = end;
    } else if (r === 0 && t === null) seek = 0;
    if (seek === null && a.hold === null && !paused && a.next === null) return;
    a.hold = seek === null ? t : seek;
    a.start = null;
    if (!waiting) a.ready = promise();
    a.wait = 'play';
    update(a, false, false);
  }
  function seek(a, t) {
    if (a.hold !== null || a.start === null || a.timeline === null || a.rate === 0) a.hold = t;
    else a.start = timelineNow(a.timeline) - t / a.rate;
  }
  // O motor avisa: a hora chegou, o relógio mudou por fora ou a faixa sumiu.
  function animDue(id) {
    var o = ANIMS.get(id);
    if (!o) return;
    var a = o._a;
    pull(a);
    if (a.css && !a.on) {
      // O CSS a tirou: ou chegou ao fim, ou foi cancelada.
      a.css = false;
      var t = currentOf(a);
      if (t !== null && a.rate > 0 && t >= endTime(a) - 0.01) return update(a, false, false);
      return cancel(a);
    }
    if (a.wait === 'pause' || a.wait === 'play' && (!a.on || a.begun)) {
      var now = timelineNow(a.timeline);
      if (a.wait === 'play' && a.start === null && now !== null) {
        var r = rateOf(a);
        a.start = r ? now - a.hold / r : now;
        if (r) a.hold = null;
      }
      applyRate(a);
      readyNow(a);
    }
    update(a, false, false);
  }
  function cancel(a) {
    if (stateOf(a) !== 'idle') {
      if (a.wait) {
        a.wait = '';
        applyRate(a);
        a.ready.rej(new DOMException('The user aborted a request.', 'AbortError'));
        a.ready = promise();
        a.ready.res(a.o);
      }
      if (!a.fin.done) a.fin.rej(new DOMException('The user aborted a request.', 'AbortError'));
      a.fin = promise();
      playbackEvent(a, 'cancel');
    }
    a.start = a.hold = null;
    toScript(a);
    detach(a);
    push(a);
  }

  var AP = AnimationC.prototype;
  getter(AP, 'effect', function () { return this._a.effect; }, function (e) {
    var a = this._a;
    if (e === a.effect) return;
    if (e !== null && !(e instanceof EffectC)) throw new TypeError("Failed to set the 'effect' property on 'Animation': The provided value is not of type 'AnimationEffect'.");
    pull(a);
    if (a.effect) { toScript(a); detach(a); a.effect._e.anim = null; }
    if (e && e._e.anim) release(e._e.anim._a);
    a.effect = e;
    if (e) e._e.anim = this;
    update(a, false, false);
  });
  getter(AP, 'timeline', function () { return this._a.timeline; }, function (v) {
    var a = this._a;
    if (v !== null && !(v instanceof TimelineC)) throw new TypeError("Failed to set the 'timeline' property on 'Animation': The provided value is not of type 'AnimationTimeline'.");
    if (v === a.timeline) return;
    pull(a);
    var t = currentOf(a);
    a.timeline = v;
    if (a.start !== null && t !== null) { if (v) a.start = timelineNow(v) - t / (rateOf(a) || 1); else { a.start = null; a.hold = t; } }
    update(a, false, false);
  });
  getter(AP, 'startTime', function () { pull(this._a); return this._a.start; }, function (v) {
    var a = this._a;
    pull(a);
    v = v === null || v === undefined ? null : finite(v, 'startTime');
    var was = currentOf(a);
    applyRate(a);
    a.start = v;
    if (v === null) a.hold = was; else a.hold = a.rate ? null : was;
    if (a.wait) readyNow(a);
    update(a, true, false);
  });
  getter(AP, 'currentTime', function () { pull(this._a); return currentOf(this._a); }, function (v) {
    var a = this._a;
    pull(a);
    if (v === null || v === undefined) {
      if (currentOf(a) !== null) throw new TypeError("Failed to set the 'currentTime' property on 'Animation': currentTime may not be changed from resolved to unresolved");
      return;
    }
    v = finite(v, 'currentTime');
    if (a.wait === 'pause') {
      a.hold = v;
      applyRate(a);
      a.start = null;
      readyNow(a);
    } else seek(a, v);
    update(a, true, false);
  });
  getter(AP, 'playbackRate', function () { return this._a.rate; }, function (v) {
    var a = this._a;
    v = finite(v, 'playbackRate');
    pull(a);
    var t = currentOf(a);
    a.next = null;
    a.rate = v;
    if (t !== null) {
      if (a.wait) a.hold = t; else seek(a, t);
      update(a, true, false);
    }
  });
  getter(AP, 'playState', function () { pull(this._a); return stateOf(this._a); });
  getter(AP, 'replaceState', function () { return this._a.state; });
  getter(AP, 'pending', function () { return !!this._a.wait; });
  getter(AP, 'ready', function () { return this._a.ready.p; });
  getter(AP, 'finished', function () { return this._a.fin.p; });
  methods(AP, {
    play: function () { pull(this._a); play(this._a, true); },
    pause: function () {
      var a = this._a;
      pull(a);
      if (stateOf(a) === 'paused') return;
      var t = currentOf(a);
      if (t === null) {
        if (rateOf(a) < 0 && endTime(a) === Infinity) invalid('pause', 'Cannot play reversed Animation with infinite target effect end.');
        t = rateOf(a) < 0 ? endTime(a) : 0;
      }
      if (!a.wait) a.ready = promise();
      a.hold = t;
      a.start = null;
      a.wait = 'pause';
      update(a, false, false);
    },
    reverse: function () {
      var a = this._a, was = a.next;
      if (a.timeline === null) invalid('reverse', 'Cannot reverse an animation with no active timeline');
      pull(a);
      // A hora de agora vale nos dois sentidos.
      var t = currentOf(a);
      a.next = -rateOf(a);
      try {
        if (a.start !== null && a.hold === null) a.hold = t;
        play(a, true);
      } catch (e) { a.next = was; throw e; }
    },
    finish: function () {
      var a = this._a;
      pull(a);
      var r = rateOf(a), end = endTime(a);
      if (r === 0) invalid('finish', 'Cannot finish Animation with a playbackRate of 0.');
      if (r > 0 && end === Infinity) invalid('finish', 'Cannot finish Animation with an infinite target effect end.');
      applyRate(a);
      var t = r > 0 ? end : 0, now = timelineNow(a.timeline);
      seek(a, t);
      if (a.start === null && now !== null) a.start = now - t / r;
      if (a.wait) {
        if (a.wait === 'pause') a.hold = null;
        readyNow(a);
      }
      update(a, true, true);
    },
    cancel: function () { pull(this._a); cancel(this._a); },
    updatePlaybackRate: function (v) {
      var a = this._a;
      v = finite(v, 'playbackRate');
      pull(a);
      var state = stateOf(a), t = currentOf(a), now = timelineNow(a.timeline);
      a.next = v;
      if (a.wait) return push(a);
      if (state === 'running') {
        // Sem salto: a hora de agora fica onde está.
        a.start = v ? now - t / v : now;
        a.hold = v ? null : t;
        a.ready = promise();
        a.wait = 'play';
        return push(a);
      }
      if (state === 'finished') a.start = v ? now - t / v : now;
      applyRate(a);
      update(a, false, false);
    },
    persist: function () {
      var a = this._a;
      if (a.state === 'persisted') return;
      a.state = 'persisted';
      update(a, false, false);
    },
    commitStyles: function () {
      var a = this._a, e = a.effect && a.effect._e, el = e && e.target;
      if (!el) return;
      if (e.pseudo || !(el instanceof G.HTMLElement || el instanceof G.SVGElement)) throw new DOMException("Failed to execute 'commitStyles' on 'Animation': Target element does not support 'style' attribute.", 'NoModificationAllowedError');
      if (!el.isConnected || !N.rect(el)) invalid('commitStyles', 'Target element is not rendered.');
      pull(a);
      if (computedTiming(e).progress === null) return;
      // Uma que já saiu do elemento volta só para se saber o que mostra.
      var lent = !a.on, state = a.state;
      if (lent) { a.state = 'active'; attach(a); push(a); }
      var cs = G.getComputedStyle(el), out = {};
      e.frames.forEach(function (f) { f.props.forEach(function (p) { out[p[1]] = cs.getPropertyValue(p[1]); }); });
      if (lent) { a.state = state; detach(a); push(a); }
      Object.keys(out).forEach(function (p) { el.style.setProperty(p, out[p]); });
    }
  });

  def(G.Element.prototype, 'animate', function animate(frames, o) {
    var e = Object.create(KeyframeEffectC.prototype);
    def(e, '_e', newEffect(this, frames, o));
    var given = o && typeof o === 'object';
    var an = new AnimationC(e, given && o.timeline !== undefined ? o.timeline : DOC_TIMELINE);
    if (given && o.id !== undefined) an.id = o.id;
    play(an._a, true);
    return an;
  });

  // ---------------------------------------------------- animações do CSS
  function cssAnimation(r) {
    var o = ANIMS.get(r[0]);
    if (o) return o;
    var t = N.animTiming(r[0]);
    o = Object.create((r[2] ? CSSTransitionC : CSSAnimationC).prototype);
    def(o, '_id', '');
    var e = Object.create(KeyframeEffectC.prototype), at = new Map();
    N.animFrames(r[0]).forEach(function (x) {
      var f = at.get(x[0]);
      if (!f) at.set(x[0], f = { offset: x[0], computed: x[0], easing: x[3], composite: 'auto', props: [] });
      f.props.push([x[1].replace(/^-/, '').replace(/-([a-z])/g, function (_, c) { return c.toUpperCase(); }), x[1], x[2]]);
    });
    def(e, '_e', { target: r[1], pseudo: r[4], timing: { delay: t[0], endDelay: 0, fill: t[4], iterationStart: 0, iterations: t[2], duration: t[1], direction: t[3], easing: t[5] }, frames: Array.from(at.values()), composite: 'replace', anim: null });
    var a = setup(o, r[0], e, DOC_TIMELINE);
    a.name = r[3];
    a.css = a.on = true;
    pull(a);
    if (!a.begun) { a.ready = promise(); a.wait = 'play'; }
    ANIMS.set(a.id, o);
    update(a, false, false);
    return o;
  }
  // As que contam em `getAnimations()`: em curso, por vir ou ainda valendo.
  function relevant(o) {
    var a = o._a;
    pull(a);
    if (!a.on) return false;
    return stateOf(a) !== 'finished' || computedTiming(a.effect._e).progress !== null;
  }
  function animationsOf(test) {
    var out = N.cssAnims().filter(function (r) { return test(r[1], r[4]); }).map(cssAnimation), rest = [];
    ANIMS.forEach(function (o) { if (!o._a.css && o._a.effect && test(o._a.effect._e.target, o._a.effect._e.pseudo)) rest.push(o); });
    rest.sort(function (x, y) { return x._a.id - y._a.id; });
    return out.concat(rest).filter(relevant);
  }
  def(G.Element.prototype, 'getAnimations', function getAnimations(o) {
    var el = this, deep = !!(o && o.subtree);
    return animationsOf(function (e, pseudo) { return e === el && !pseudo || deep && el.contains(e); });
  });
  [SRP, G.Document.prototype].forEach(function (p) {
    def(p, 'getAnimations', function getAnimations() {
      var root = this;
      return animationsOf(function (e) { return e && (e.getRootNode() === root || root === D && e.isConnected); });
    });
  });

  function animEvent(el, type, name, elapsed, pseudo) {
    var tr = type.charCodeAt(0) === 116;
    var init = { bubbles: true, cancelable: type === 'transitionend', elapsedTime: elapsed, pseudoElement: pseudo };
    init[tr ? 'propertyName' : 'animationName'] = name;
    dispatch(el, trusted(tr ? G.TransitionEvent : G.AnimationEvent, type, init));
  }
