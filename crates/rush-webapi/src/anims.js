  // Eventos das animações e transições do CSS e os objetos delas em
  // `getAnimations()`. Quem anima é o motor (anims.rs); aqui ficam só os
  // objetos da página. Colado no prelúdio na marca `@dom:animacoes@`.
  var CSS_ANIMS = new Map();
  var CSSAnimationC = domIface('CSSAnimation', EventTarget);
  var CSSTransitionC = domIface('CSSTransition', EventTarget);
  getter(CSSAnimationC.prototype, 'animationName', function () { return this._a.name; });
  getter(CSSTransitionC.prototype, 'transitionProperty', function () { return this._a.name; });

  function animRow(a) { return N.cssAnims(a.id)[0]; }
  function animPromise(a) {
    a.finished = new Promise(function (res, rej) { a.res = res; a.rej = rej; });
    // Quem não pediu a promessa não recebe uma rejeição sem tratamento.
    a.finished.catch(function () {});
  }
  function cssAnimation(r) {
    var o = CSS_ANIMS.get(r[0]);
    if (o) return o;
    if (CSS_ANIMS.size > 200) CSS_ANIMS.forEach(function (v, k) { if (v._a.state && !N.cssAnims(k).length) CSS_ANIMS.delete(k); });
    o = Object.create((r[2] ? CSSTransitionC : CSSAnimationC).prototype);
    var a = { id: r[0], el: r[1], name: r[3], end: r[11], state: '' };
    def(o, '_a', a);
    animPromise(a);
    o.id = ''; o.onfinish = null; o.oncancel = null;
    CSS_ANIMS.set(a.id, o);
    N.animObject(a.id);
    return o;
  }
  function animNotify(o, type) {
    var e = trusted(Event, type, {}), h = o['on' + type];
    if (typeof h === 'function') callListener(h, o, e);
    dispatch(o, e);
  }
  function unsupported(what) {
    return function () { throw new DOMException(what + ' is not supported on CSS animations.', 'NotSupportedError'); };
  }
  [CSSAnimationC, CSSTransitionC].forEach(function (C) {
    var P = C.prototype;
    getter(P, 'playState', function () {
      var a = this._a, r = !a.state && animRow(a);
      if (!r) return a.state || 'finished';
      return r[9] ? 'paused' : r[10] >= r[11] ? 'finished' : 'running';
    });
    getter(P, 'currentTime', function () {
      var a = this._a, r = a.state !== 'idle' && animRow(a);
      return r ? Math.min(r[10], r[11]) : a.state === 'idle' ? null : a.end;
    }, function (v) { N.animControl(this._a.id, 'seek', Number(v)); });
    getter(P, 'playbackRate', function () { return 1; });
    getter(P, 'pending', function () { return false; });
    getter(P, 'finished', function () { return this._a.finished; });
    getter(P, 'ready', function () { return Promise.resolve(this); });
    getter(P, 'effect', function () {
      var a = this._a;
      if (a.effect) return a.effect;
      function timing() {
        var r = animRow(a) || a.last;
        a.last = r;
        return { delay: r[4], endDelay: 0, fill: r[8], iterationStart: 0, iterations: r[6], duration: r[5], direction: r[7] };
      }
      timing();
      return a.effect = {
        target: a.el, pseudoElement: null, composite: 'replace',
        getTiming: timing,
        getComputedTiming: function () {
          var t = timing(), r = animRow(a), local = r ? r[10] - t.delay : null, active = t.duration * t.iterations;
          t.activeDuration = active; t.endTime = a.last[11]; t.localTime = r ? r[10] : null;
          var on = local !== null && local >= 0 && local < active;
          t.currentIteration = on ? Math.floor(local / t.duration) : null;
          var p = on ? local / t.duration - t.currentIteration : null, odd = t.currentIteration % 2 === 1;
          if (on && (t.direction === 'reverse' || t.direction === (odd ? 'alternate' : 'alternate-reverse'))) p = 1 - p;
          t.progress = p;
          return t;
        }
      };
    });
    methods(P, {
      pause: function () { N.animControl(this._a.id, 'pause'); },
      play: function () {
        var a = this._a;
        if (a.state === 'idle') unsupported('play() after cancel()')();
        if (a.state) { a.state = ''; animPromise(a); }
        N.animControl(a.id, 'play');
        N.animObject(a.id);
      },
      finish: function () {
        if (!isFinite(this._a.end)) throw new DOMException("Failed to execute 'finish' on 'Animation': Cannot finish Animation with an infinite target effect end.", 'InvalidStateError');
        N.animControl(this._a.id, 'finish');
      },
      cancel: function () { N.animControl(this._a.id, 'cancel'); animDone(this._a.id, false); },
      reverse: unsupported('reverse()'),
      updatePlaybackRate: unsupported('updatePlaybackRate()')
    });
  });
  function animDone(id, finished) {
    var o = CSS_ANIMS.get(id);
    if (!o || o._a.state) return;
    var a = o._a;
    a.state = finished ? 'finished' : 'idle';
    if (finished) a.res(o); else a.rej(new DOMException('The user aborted a request.', 'AbortError'));
    if (!N.cssAnims(id).length) CSS_ANIMS.delete(id);
    // O evento sai depois de quem espera a promessa.
    Promise.resolve().then(function () { animNotify(o, finished ? 'finish' : 'cancel'); });
  }
  // As do CSS que contam em `getAnimations()`: em curso, ou já no fim mas
  // ainda valendo (`animation-fill-mode`).
  function cssAnimations(test) {
    return N.cssAnims().filter(function (r) {
      return (r[10] < r[11] || !r[2] && (r[8] === 'forwards' || r[8] === 'both')) && test(r[1]);
    }).map(cssAnimation);
  }
  function animationsOf(test) {
    return cssAnimations(test).concat(waapiAnims.filter(function (a) { return test(a._el); }));
  }
  def(G.Element.prototype, 'getAnimations', function (o) {
    var el = this, deep = !!(o && o.subtree);
    return animationsOf(function (e) { return e === el || deep && el.contains(e); });
  });
  [SRP, G.Document.prototype].forEach(function (p) {
    def(p, 'getAnimations', function () {
      var root = this;
      return animationsOf(function (e) { return e.getRootNode() === root || root === D && e.isConnected; });
    });
  });

  function animEvent(el, type, name, elapsed) {
    var tr = type.charCodeAt(0) === 116;
    var init = { bubbles: true, cancelable: type === 'transitionend', elapsedTime: elapsed };
    init[tr ? 'propertyName' : 'animationName'] = name;
    dispatch(el, trusted(tr ? G.TransitionEvent : G.AnimationEvent, type, init));
  }
