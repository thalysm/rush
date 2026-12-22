// Assistente de importação, em about:settings e no fim de about:welcome.
// `rushImport(onde, aviso)`: monta em `onde`; `aviso(texto, erro)` mostra
// uma mensagem curta. Nada é procurado nem lido antes do primeiro clique.
function rushImport(root, say) {
  'use strict';
  var R = window.rushSettings;

  function h(tag, cls, text, kids) {
    var el = document.createElement(tag);
    if (cls) el.className = cls;
    if (text != null) el.textContent = text;
    (kids || []).forEach(function (k) { if (k) el.appendChild(k); });
    return el;
  }
  function button(text, cls, fn) {
    var b = h('button', 'btn small' + (cls ? ' ' + cls : ''), text);
    b.type = 'button';
    b.addEventListener('click', fn);
    return b;
  }
  function row(title, sub, right) {
    return h('div', 'imp-row', null, [
      h('div', 'imp-label', null, [h('b', null, title), sub ? h('span', null, sub) : null]),
      right
    ]);
  }
  function show(kids) {
    root.textContent = '';
    kids.forEach(function (k) { if (k) root.appendChild(k); });
    var first = root.querySelector('button');
    if (first && kids.focus !== false) first.focus();
  }
  function n(v, one, many) { return v === 1 ? '1 ' + one : v.toLocaleString('pt-BR') + ' ' + many; }
  function fail(e) { say(e.message || String(e), true); start(); }
  function day(ts) { return new Date(ts * 1000).toLocaleDateString('pt-BR'); }

  function start(quiet) {
    var kids = [row('Trazer favoritos e histórico',
      'Chrome, Edge, Brave, Opera, Vivaldi ou Firefox. Você vê o que entra antes de confirmar. Senhas, só pelo arquivo CSV exportado (em Senhas).',
      button('Escolher navegador…', 'primary', list))];
    kids.focus = !quiet;
    show(kids);
  }

  function undoRow(last) {
    if (!last) return null;
    return row('Última importação: ' + last.name,
      n(last.bookmarks, 'favorito ou pasta', 'favoritos e pastas') + ' e ' + n(last.visits, 'visita', 'visitas'),
      button('Desfazer', 'danger', function () {
        R.call('import.undo').then(function (r) {
          say('Desfeito: saíram ' + n(r.bookmarks, 'favorito', 'favoritos') + ' e ' + n(r.visits, 'visita', 'visitas') + '.');
          start();
        }).catch(fail);
      }));
  }

  function list() {
    R.call('import.sources').then(function (r) {
      var kids = r.sources.map(function (s) {
        return row(s.name, s.label, button('Ver o que há', '', function () { preview(s); }));
      });
      if (!kids.length) {
        kids.push(row('Nenhum navegador encontrado',
          'Se os favoritos estão em um arquivo HTML, importe em Favoritos.', button('Abrir favoritos', '', function () { R.open('about:bookmarks'); })));
      }
      kids.push(undoRow(r.last));
      kids.push(h('div', 'imp-foot', null, [button('Voltar', '', function () { start(); })]));
      show(kids);
    }).catch(fail);
  }

  function check(text, sub, on, enabled) {
    var c = h('input');
    c.type = 'checkbox';
    c.checked = on && enabled;
    c.disabled = !enabled;
    var l = h('label', 'imp-check', null, [c, h('div', null, null, [h('b', null, text), h('span', null, sub)])]);
    return { el: l, on: function () { return c.checked; } };
  }

  function preview(s) {
    show([row('Lendo ' + s.name + '…', 'Uma cópia temporária é lida e apagada em seguida.')]);
    R.call('import.preview', { browser: s.browser, profile: s.profile }).then(function (p) {
      var names = p.sample.map(function (x) { return x.count === undefined ? x.title : x.title + ' (' + x.count + ')'; });
      var b = check(n(p.bookmarks, 'favorito', 'favoritos'), names.length ? names.join(' · ') : 'Nenhum neste perfil.', true, p.bookmarks > 0);
      var v = check(n(p.visits, 'visita do histórico', 'visitas do histórico'),
        p.visits ? 'De ' + day(p.from) + ' a ' + day(p.to) + '.' : 'Nenhuma neste perfil.', true, p.visits > 0);
      var go = button('Importar', 'primary', function () {
        if (!b.on() && !v.on()) { say('Escolha o que importar.', true); return; }
        go.disabled = true;
        R.call('import.run', { token: p.token, bookmarks: b.on(), history: v.on() }).then(done).catch(fail);
      });
      show([
        h('div', 'imp-title', p.name + ' · ' + p.label), b.el, v.el,
        h('div', 'imp-note', 'O que se repete ou você já tem não entra de novo. Dá para desfazer depois.'),
        h('div', 'imp-foot', null, [button('Cancelar', '', function () { R.call('import.cancel'); start(); }), go])
      ]);
      go.focus();
    }).catch(fail);
  }

  function done(r) {
    say('Importação concluída.');
    var none = !r.bookmarks && !r.visits;
    show([row(none ? 'Nada novo para trazer' : 'Pronto',
      none ? 'Tudo o que havia lá já estava aqui.'
        : 'Entraram ' + n(r.bookmarks, 'favorito', 'favoritos') + ' e ' + n(r.visits, 'visita', 'visitas') + '.',
      h('div', 'imp-foot', null, [
        none ? null : button('Desfazer', 'danger', function () {
          R.call('import.undo').then(function () { say('Importação desfeita.'); start(); }).catch(fail);
        }),
        button('Outro navegador', '', list)
      ]))]);
  }

  start(true);
}
