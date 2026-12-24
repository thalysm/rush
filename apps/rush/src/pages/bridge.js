// Canal das páginas internas com o navegador (`window.rushSettings`).
// Instalado pelo renderer só no documento principal de about:settings,
// about:welcome, about:https-only, about:history, about:bookmarks,
// about:downloads, about:home e about:devtools. Recebe `send` (texto para o navegador)
// por parâmetro e devolve a função que recebe as respostas.
(function (send) {
  'use strict';
  var state = null;
  var meta = null;
  var theme = null;
  var subs = [];
  var waiting = [];
  var pending = {};
  var seq = 0;
  var events = {};
  // Ferramentas de desenvolvedor (só no painel encaixado).
  var dtPending = {};
  var dtSubs = [];

  function post(op, args) {
    var m = args || {};
    m.op = op;
    m.id = ++seq;
    return new Promise(function (resolve) {
      pending[m.id] = resolve;
      send(JSON.stringify(m));
    });
  }

  function each(list, fn) {
    for (var i = 0; i < list.length; i++) {
      try {
        fn(list[i]);
      } catch (e) {
        console.error(e);
      }
    }
  }

  function recv(text) {
    var m;
    try {
      m = JSON.parse(text);
    } catch (e) {
      return;
    }
    if (m.type === 'state') {
      state = m.settings;
      meta = m.meta || meta;
      theme = m.theme || theme;
      var ready = waiting;
      waiting = [];
      each(ready, function (f) { f(api); });
      each(subs.slice(), function (f) { f(state, theme, meta); });
    } else if (m.type === 'event' && typeof m.name === 'string') {
      each((events[m.name] || []).slice(), function (f) { f(m.data); });
    } else if (m.type === 'reply') {
      var d = dtPending[m.id];
      if (d) {
        delete dtPending[m.id];
        d[1](new Error(m.error || 'erro'));
        return;
      }
      var r = pending[m.id];
      delete pending[m.id];
      if (r) r(m);
    } else if (m.type === 'devtools' && m.msg) {
      var x = m.msg;
      if (typeof x.event === 'string') {
        each(dtSubs.slice(), function (f) { f(x.event, x.data); });
      } else if (x.id != null) {
        var p = dtPending[x.id];
        delete dtPending[x.id];
        if (p) {
          if (x.error !== undefined) p[1](new Error(String(x.error)));
          else p[0](x.result);
        }
      }
    }
  }

  function get(key) {
    if (!state || !key) return state;
    var parts = String(key).split('.');
    var v = state;
    for (var i = 0; i < parts.length && v != null; i++) v = v[parts[i]];
    return v;
  }

  var api = {
    // Valor atual (`"appearance.theme"`), ou tudo sem chave.
    get: get,
    meta: function () { return meta; },
    theme: function () { return theme; },
    // Promessa com `{ ok, error }`.
    set: function (key, value) { return post('set', { key: key, value: value }); },
    reset: function (key) { return post('reset', { key: key || null }); },
    // `cb(settings, theme, meta)` agora (se já chegou) e a cada mudança.
    subscribe: function (cb) {
      subs.push(cb);
      if (state) cb(state, theme, meta);
      return function () {
        var i = subs.indexOf(cb);
        if (i >= 0) subs.splice(i, 1);
      };
    },
    // Avisos do navegador sem pedido (`print.progress` e afins).
    on: function (name, cb) {
      (events[name] || (events[name] = [])).push(cb);
    },
    ready: function (cb) {
      if (state) cb(api);
      else waiting.push(cb);
    },
    // O navegador grava a próxima combinação de teclas (Esc cancela).
    recordShortcut: function (action) { return post('recordShortcut', { action: action }); },
    cancelRecording: function () { return post('cancelRecording'); },
    pickFolder: function () { return post('pickFolder'); },
    pickWallpaper: function () { return post('pickWallpaper'); },
    // Idiomas da pessoa que têm dicionário neste Windows (lista).
    dictionaries: function () { return post('dictionaries'); },
    // Navegador padrão: `value` é `{ supported, registered, here, exe,
    // default, installed }`.
    browserStatus: function () { return post('browserStatus'); },
    // Registra o Rush e abre a tela do Windows onde a pessoa escolhe.
    makeDefault: function () { return post('makeDefault'); },
    unregisterBrowser: function () { return post('unregisterBrowser'); },
    // `['cookies', 'cache', 'history']`.
    clearNow: function (what) { return post('clearNow', { what: what }); },
    finishWelcome: function () { return post('finishWelcome'); },
    allowHttp: function (url) { return post('allowHttp', { url: url }); },
    back: function () { return post('back'); },
    open: function (url) { return post('open', { url: url }); },
    // Nova aba: o texto vale como na barra de endereço; e a sessão anterior.
    search: function (text) { return post('search', { text: text }); },
    resume: function () { return post('resume'); },
    // Sugestões do campo da nova aba, com as regras da barra de endereço:
    // `value` é `{ items, offer }`; as do buscador vêm em `on('omni')`.
    omni: function (text, pasted) { return post('omni', { text: text, pasted: !!pasted }); },
    omniGo: function (item, newTab) {
      return post('omniGo', { tab: item.tab, url: item.url, newTab: !!newTab });
    },
    omniCopy: function (text) { return post('omniCopy', { text: text }); },
    omniForget: function (url, text) { return post('omniForget', { url: url, text: text }); },
    omniAsk: function (yes, text) { return post('omniAsk', { yes: yes, text: text }); },
    // Funções de dados de about:history, about:bookmarks e about:downloads:
    // promessa com o resultado (ou rejeitada com o erro).
    call: function (method, args) {
      return post('call', { method: String(method), args: args === undefined ? {} : args })
        .then(function (m) {
          if (!m.ok) throw new Error(m.error || 'erro');
          return m.value;
        });
    },
    // Permissões dos sites: `value` é `[{ origin, permissions: [{ kind,
    // label, state }] }]` (também na resposta de mudar e revogar).
    permissions: function () { return post('permissions'); },
    // `state`: 'granted', 'denied' ou null (revogar: volta a perguntar).
    setPermission: function (origin, kind, state) {
      return post('setPermission', { origin: origin, kind: kind, state: state == null ? null : state });
    },
    clearPermissions: function (origin) { return post('clearPermissions', { origin: origin }); },
    // Zoom por site: `value` é `[{ site, percent }]` (também ao esquecer um).
    zooms: function () { return post('zooms'); },
    forgetZoom: function (site) { return post('forgetZoom', { site: site }); },
    // Ferramentas de desenvolvedor: promessa com o resultado do método
    // (do navegador ou do agente da página inspecionada).
    devtools: function (method, params) {
      var m = { op: 'devtools', method: String(method), params: params || {}, id: ++seq };
      return new Promise(function (resolve, reject) {
        dtPending[m.id] = [resolve, reject];
        send(JSON.stringify(m));
      });
    },
    // `cb(evento, dados)` a cada evento das ferramentas.
    onDevtools: function (cb) {
      dtSubs.push(cb);
    }
  };
  if (Object.freeze) Object.freeze(api);
  Object.defineProperty(window, 'rushSettings', {
    value: api,
    enumerable: false,
    configurable: false,
    writable: false
  });
  send(JSON.stringify({ op: 'hello', id: 0 }));
  return recv;
})
