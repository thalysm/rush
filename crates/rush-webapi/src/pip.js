  // ------------------------------------------------ picture-in-picture
  // Colado no platform.js na marca @plataforma:pip@. A janela é do
  // navegador (apps/rush/src/app/pip.rs), que confere o gesto e recusa
  // vídeo protegido; aqui fica o que a página vê.
  var pipEl = null, pipWin = null;
  var listen = ETP.addEventListener, unlisten = ETP.removeEventListener;
  var PipWindow = iface('PictureInPictureWindow', Object.create(ETP));
  getter(PipWindow.prototype, 'width', function () { return privOf(this, 'pipw').width; });
  getter(PipWindow.prototype, 'height', function () { return privOf(this, 'pipw').height; });
  defineHandler(PipWindow.prototype, 'resize');
  tag(eventClass('PictureInPictureEvent', Event, { pictureInPictureWindow: null }).prototype, 'PictureInPictureEvent');
  function pipFire(el, type, win) {
    dispatch(el, trusted(G.PictureInPictureEvent, type, { bubbles: true, pictureInPictureWindow: win }));
  }
  function pipState() { pcall('pip.state', [pipEl.paused, pipEl.muted, pipEl.ended]); }
  var PIP_STATE = ['play', 'pause', 'ended', 'volumechange', 'seeked', 'emptied'];
  function pipLeave() {
    var el = pipEl, win = pipWin, size = priv.get(win);
    if (!el) return;
    PIP_STATE.forEach(function (t) { unlisten.call(el, t, pipState); });
    pipEl = pipWin = null;
    size.width = size.height = 0;
    N.pipSet(null);
    pipFire(el, 'leavepictureinpicture', win);
  }
  function pipClose() {
    if (!pipEl) return;
    pcall('pip.close');
    pipLeave();
  }
  // `own`: pedido pelos controles ou pelo menu do navegador.
  function pipRequest(el, own) {
    if (!HAS_PLATFORM) return rejected(new DOMException('Picture-in-Picture is not available', 'NotSupportedError'));
    var id = N.pipAsk(el);
    if (typeof id === 'string') return rejected(platformError(id));
    if (el === pipEl) return resolved(pipWin);
    if (!own && !pipEl && !hasActivation()) {
      return rejected(new DOMException('Must be handling a user gesture if there isn\'t already an element in Picture-in-Picture.', 'NotAllowedError'));
    }
    return pcallP('pip.open', [id, el.paused, el.muted, el.ended]).then(function (size) {
      // A janela nova já tomou o lugar da anterior.
      pipLeave();
      pipEl = el;
      pipWin = Object.create(PipWindow.prototype);
      priv.set(pipWin, { kind: 'pipw', width: size[0], height: size[1] });
      PIP_STATE.forEach(function (t) { listen.call(el, t, pipState); });
      N.pipSet(el);
      pipState();
      pipFire(el, 'enterpictureinpicture', pipWin);
      return pipWin;
    });
  }
  methods(VP, { requestPictureInPicture: function () { return pipRequest(this, false); } });
  defineHandler(VP, 'enterpictureinpicture');
  defineHandler(VP, 'leavepictureinpicture');
  getter(DP, 'pictureInPictureEnabled', function () { return HAS_PLATFORM; });
  // O elemento, ou quem o hospeda, na árvore de quem pergunta.
  function pipSeen(root) {
    for (var el = pipEl; el; el = el.host) {
      var r = el.getRootNode();
      if (r === root) return el;
      el = r;
    }
    return null;
  }
  getter(DP, 'pictureInPictureElement', function () { return pipSeen(this); });
  getter(SRP, 'pictureInPictureElement', function () { return pipSeen(this); });
  def(DP, 'exitPictureInPicture', function () {
    if (!pipEl) return rejected(new DOMException('There is no Picture-in-Picture element in this document.', 'InvalidStateError'));
    return pcallP('pip.close').then(pipLeave);
  });
  function mediaPip(el) {
    if (el === pipEl) pipClose();
    else pipRequest(el, true).catch(function (e) { console.warn('Picture-in-picture: ' + e.message); });
  }
  onPlatform('pip.event', function (d) {
    if (!pipEl) return;
    switch (d[0]) {
      case 'toggle': if (pipEl.paused) pipEl.play().catch(function () {}); else pipEl.pause(); break;
      case 'back': pipEl.currentTime = Math.max(0, pipEl.currentTime - 10); break;
      case 'mute': pipEl.muted = !pipEl.muted; break;
      case 'size':
        var size = priv.get(pipWin);
        size.width = d[1];
        size.height = d[2];
        fireSimple(pipWin, 'resize');
        break;
      // Fechada no X, o vídeo para; na volta à aba, segue.
      case 'closed': if (d[1]) pipEl.pause(); pipLeave(); break;
    }
  });

