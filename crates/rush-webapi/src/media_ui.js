  // --------------------------------------------- controles da mídia
  // Colado no prelúdio na marca @midia:controles@. O que os controles do
  // navegador (media_ui.rs) mudam por aqui dispara os eventos de sempre.
  var mediaRateSet = Object.getOwnPropertyDescriptor(MP, 'playbackRate').set;
  function mediaRate(el, rate) { mediaRateSet.call(el, rate); }
  function mediaFullscreen(el) {
    if (D.fullscreenElement === el) D.exitFullscreen();
    else el.requestFullscreen().catch(function () {});
  }
