// about:passwords. A lista chega sem senhas; ver, copiar e exportar passam
// pela confirmação do Windows, no navegador.
(function () {
  'use strict';
  var R = window.rushSettings;
  var D = { logins: [], never: [], addresses: [] };
  var tab = location.hash === '#enderecos' ? 'addresses' : 'logins';
  var query = '';
  var shown = {};   // id -> senha à vista (some sozinha)
  var timers = {};
  var SHOW_MS = 30000;

  function h(tag, attrs, kids) {
    var el = document.createElement(tag);
    for (var k in attrs || {}) {
      if (k === 'text') el.textContent = attrs[k];
      else if (k === 'class') el.className = attrs[k];
      else if (k.slice(0, 2) === 'on') el.addEventListener(k.slice(2), attrs[k]);
      else el.setAttribute(k, attrs[k]);
    }
    (kids || []).forEach(function (c) { if (c) el.appendChild(c); });
    return el;
  }
  function button(text, cls, fn) {
    return h('button', { type: 'button', class: 'btn small ' + cls, text: text, onclick: fn });
  }
  var toastTimer = 0;
  function toast(msg, bad) {
    var t = document.getElementById('toast');
    t.textContent = msg;
    t.className = 'toast show' + (bad ? ' err' : '');
    clearTimeout(toastTimer);
    toastTimer = setTimeout(function () { t.className = 'toast' + (bad ? ' err' : ''); }, 3200);
  }
  function fail(e) { toast(e.message || String(e), true); }
  function fold(s) { return String(s).toLowerCase().normalize('NFD').replace(/[\u0300-\u036f]/g, ''); }

  function load() {
    return R.call('vault.list').then(function (d) { D = d; draw(); }).catch(fail);
  }

  // ------------------------------------------------------------- janelinha

  var closeDialog = null;
  function dialog(title, kids, actions) {
    if (closeDialog) closeDialog();
    var back = document.activeElement;
    var box = h('div', { class: 'dialog', role: 'dialog', 'aria-modal': 'true', 'aria-label': title },
      [h('h2', { text: title })].concat(kids, [h('div', { class: 'actions' }, actions)]));
    var scrim = h('div', { class: 'scrim' }, [box]);
    closeDialog = function () {
      closeDialog = null;
      if (scrim.parentNode) scrim.parentNode.removeChild(scrim);
      if (back && back.isConnected) back.focus();
    };
    // Fecha no clique inteiro: fechar já ao apertar entregaria o clique ao
    // que está por baixo.
    var out = false;
    scrim.addEventListener('mousedown', function (e) { out = e.target === scrim; });
    scrim.addEventListener('click', function (e) { if (out && e.target === scrim && closeDialog) closeDialog(); });
    document.body.appendChild(scrim);
    var first = box.querySelector('input:not([disabled])') || box.querySelector('button');
    if (first) first.focus();
    return box;
  }
  document.addEventListener('keydown', function (e) {
    if (!closeDialog) return;
    if (e.key === 'Escape') { e.preventDefault(); closeDialog(); return; }
    if (e.key === 'Enter' && e.target.localName === 'input') {
      var ok = document.querySelector('.dialog .primary');
      if (ok) { e.preventDefault(); ok.click(); }
      return;
    }
    if (e.key === 'Tab') {
      // O foco não sai da janelinha.
      var all = [].slice.call(document.querySelectorAll('.dialog input:not([disabled]), .dialog button'));
      var i = all.indexOf(document.activeElement);
      if (i === (e.shiftKey ? 0 : all.length - 1)) {
        e.preventDefault();
        all[e.shiftKey ? all.length - 1 : 0].focus();
      }
    }
  });
  function field(label, value, attrs) {
    var a = { class: 'text', spellcheck: 'false', autocomplete: 'off' };
    for (var k in attrs || {}) a[k] = attrs[k];
    var i = h('input', a);
    i.value = value || '';
    return { el: h('div', { class: 'field' }, [h('label', { text: label }), i]), input: i };
  }
  function ask(title, text, yes, fn) {
    dialog(title, [h('p', { text: text })], [
      button('Cancelar', '', function () { closeDialog(); }),
      button(yes, 'danger', function () { closeDialog(); fn(); })
    ]);
  }

  // ---------------------------------------------------------------- senhas

  function hide(id) {
    clearTimeout(timers[id]);
    delete shown[id];
    draw();
  }
  function reveal(l) {
    if (shown[l.id] !== undefined) { hide(l.id); return; }
    R.call('logins.reveal', { id: l.id }).then(function (p) {
      shown[l.id] = p;
      timers[l.id] = setTimeout(function () { hide(l.id); }, SHOW_MS);
      draw();
    }).catch(fail);
  }
  function copy(l) {
    R.call('logins.copy', { id: l.id }).then(function (s) {
      toast('Senha copiada. Sai da área de transferência em ' + s + ' segundos.');
    }).catch(fail);
  }

  function editLogin(l) {
    var url = field('Site', l ? l.origin : '', { placeholder: 'exemplo.com.br' });
    if (l) url.input.disabled = true;
    var user = field('Usuário', l ? l.username : '', { maxlength: '512' });
    var pass = field(l ? 'Senha nova (vazio: fica a atual)' : 'Senha', '', { type: 'password', maxlength: '4096' });
    var eye = button('Ver', '', function () {
      var hid = pass.input.type === 'password';
      pass.input.type = hid ? 'text' : 'password';
      eye.textContent = hid ? 'Ocultar' : 'Ver';
    });
    var gen = button('Gerar', '', function () {
      R.call('logins.generate', { len: 20 }).then(function (p) {
        pass.input.value = p;
        pass.input.type = 'text';
        eye.textContent = 'Ocultar';
      }).catch(fail);
    });
    pass.el.appendChild(h('div', { class: 'with' }, [pass.input, eye, gen]));
    var note = field('Nota', l ? l.note : '', { maxlength: '4096' });
    dialog(l ? 'Editar conta' : 'Nova conta', [url.el, user.el, pass.el, note.el], [
      button('Cancelar', '', function () { closeDialog(); }),
      button('Salvar', 'primary', function () {
        var a = { username: user.input.value, password: pass.input.value, note: note.input.value };
        if (l) a.id = l.id; else a.url = url.input.value;
        R.call('logins.save', a).then(function () {
          if (l) { clearTimeout(timers[l.id]); delete shown[l.id]; }
          closeDialog();
          toast('Conta salva.');
          load();
        }).catch(fail);
      })
    ]);
  }

  function loginRow(l) {
    var on = shown[l.id] !== undefined;
    return h('div', { class: 'item' }, [
      h('div', { class: 'who' }, [
        h('b', { text: l.host, title: l.origin }),
        h('span', { class: 'sub', text: (l.username || 'Sem usuário') + (l.origin.indexOf('http:') === 0 ? '  ·  sem HTTPS' : '') + (l.note ? '  ·  ' + l.note : '') })
      ]),
      h('div', { class: 'pass', text: on ? shown[l.id] : '••••••••' }),
      h('div', { class: 'acts' }, [
        button(on ? 'Ocultar' : 'Ver', '', function () { reveal(l); }),
        button('Copiar', '', function () { copy(l); }),
        D.readOnly ? null : button('Editar', '', function () { editLogin(l); }),
        D.readOnly ? null : button('Apagar', 'danger', function () {
          ask('Apagar esta conta?', l.host + ', ' + (l.username || 'sem usuário') + '. Não dá para desfazer.', 'Apagar', function () {
            R.call('logins.remove', { id: l.id }).then(function () { toast('Conta apagada.'); load(); }).catch(fail);
          });
        })
      ])
    ]);
  }

  function importCsv() {
    R.call('csv.import').then(function (r) {
      if (!r) return;
      var t = r.added === 1 ? '1 senha entrou' : r.added + ' senhas entraram';
      if (r.same) t += '; ' + r.same + ' já estavam aqui';
      if (r.conflicts) t += '; ' + r.conflicts + ' com senha diferente da salva ficaram como estavam';
      if (r.invalid) t += '; ' + r.invalid + ' linhas ilegíveis';
      load();
      dialog('Importação concluída', [h('p', { text: t + '.' }),
        h('p', { text: 'O arquivo CSV tem as senhas sem proteção: apague-o quando não precisar mais.' })],
        [button('Entendi', 'primary', function () { closeDialog(); })]);
    }).catch(fail);
  }
  function exportCsv() {
    ask('Exportar todas as senhas?',
      'O arquivo CSV fica sem proteção nenhuma: qualquer pessoa ou programa que o abra lê todas as senhas. Guarde por pouco tempo e apague depois.',
      'Exportar mesmo assim', function () {
        R.call('csv.export').then(function (r) {
          if (r) toast((r.count === 1 ? '1 senha gravada' : r.count + ' senhas gravadas') + ' em ' + r.path);
        }).catch(fail);
      });
  }

  function logins(body) {
    var q = h('input', { class: 'text', placeholder: 'Buscar site ou usuário', 'aria-label': 'Buscar', autocomplete: 'off' });
    q.value = query;
    var list = h('div', {});
    var fill = function () {
      list.textContent = '';
      var f = fold(query.trim());
      var items = D.logins.filter(function (l) { return !f || fold(l.host + ' ' + l.username).indexOf(f) >= 0; });
      items.sort(function (a, b) { return a.host < b.host ? -1 : a.host > b.host ? 1 : a.username < b.username ? -1 : 1; });
      if (items.length) list.appendChild(h('div', { class: 'group' }, items.map(loginRow)));
      else {
        list.appendChild(h('div', { class: 'group empty' }, [
          h('b', { text: f ? 'Nada encontrado' : 'Nenhuma senha salva' }),
          h('div', { text: f ? 'Tente outra palavra.' : 'Ao entrar num site, o Rush pergunta se deve guardar a senha. Ela fica cifrada neste computador.' })]));
      }
      if (D.never.length && !f) {
        list.appendChild(h('h3', { text: 'Sites em que o Rush não pergunta' }));
        list.appendChild(h('div', { class: 'group' }, D.never.map(function (o) {
          return h('div', { class: 'item' }, [h('div', { class: 'who' }, [h('b', { text: o })]),
            D.readOnly ? null : button('Voltar a perguntar', '', function () {
              R.call('never.remove', { origin: o }).then(load).catch(fail);
            })]);
        })));
      }
    };
    q.addEventListener('input', function () { query = q.value; fill(); });
    body.appendChild(h('div', { class: 'tools' }, [q,
      D.readOnly ? null : button('Nova conta', 'primary', function () { editLogin(null); }),
      D.readOnly ? null : button('Importar CSV…', '', importCsv),
      D.logins.length ? button('Exportar…', '', exportCsv) : null]));
    body.appendChild(list);
    fill();
  }

  // ------------------------------------------------------------- endereços

  var FIELDS = [['name', 'Nome completo'], ['organization', 'Empresa'], ['email', 'E-mail'], ['tel', 'Telefone'],
    ['postal', 'CEP'], ['street', 'Rua ou avenida'], ['number', 'Número'], ['complement', 'Complemento'],
    ['district', 'Bairro'], ['city', 'Cidade'], ['state', 'Estado'], ['country', 'País']];

  function editAddress(a) {
    var f = {};
    FIELDS.forEach(function (d) { f[d[0]] = field(d[1], a ? a[d[0]] : d[0] === 'country' ? 'Brasil' : '', { maxlength: '256' }); });
    var two = function (x, y) { return h('div', { class: 'two' }, [f[x].el, f[y].el]); };
    dialog(a ? 'Editar endereço' : 'Novo endereço', [
      f.name.el, two('email', 'tel'), two('organization', 'postal'), two('street', 'number'),
      two('complement', 'district'), two('city', 'state'), f.country.el
    ], [
      button('Cancelar', '', function () { closeDialog(); }),
      button('Salvar', 'primary', function () {
        var o = { id: a ? a.id : 0 };
        for (var k in f) o[k] = f[k].input.value;
        R.call('addresses.save', o).then(function () { closeDialog(); toast('Endereço salvo.'); load(); }).catch(fail);
      })
    ]);
  }

  function addresses(body) {
    body.appendChild(h('div', { class: 'tools' }, [
      h('div', { class: 'dim', style: 'flex:1', text: 'O Rush só preenche quando você escolhe um endereço no menu do campo.' }),
      D.readOnly ? null : button('Novo endereço', 'primary', function () { editAddress(null); })]));
    if (!D.addresses.length) {
      body.appendChild(h('div', { class: 'group empty' }, [h('b', { text: 'Nenhum endereço salvo' }),
        h('div', { text: 'Guarde nome, e-mail, telefone e endereço para preencher formulários com um clique.' })]));
      return;
    }
    body.appendChild(h('div', { class: 'group' }, D.addresses.map(function (a) {
      return h('div', { class: 'item' }, [
        h('div', { class: 'who' }, [h('b', { text: a.name || a.email || a.summary }), h('span', { class: 'sub', text: a.summary })]),
        D.readOnly ? null : h('div', { class: 'acts' }, [
          button('Editar', '', function () { editAddress(a); }),
          button('Apagar', 'danger', function () {
            ask('Apagar este endereço?', a.summary + '. Não dá para desfazer.', 'Apagar', function () {
              R.call('addresses.remove', { id: a.id }).then(function () { toast('Endereço apagado.'); load(); }).catch(fail);
            });
          })])]);
    })));
  }

  // ---------------------------------------------------------------- página

  function draw() {
    var tabs = document.getElementById('tabs');
    tabs.textContent = '';
    [['logins', 'Senhas'], ['addresses', 'Endereços']].forEach(function (t) {
      var pick = function () { tab = t[0]; draw(); };
      tabs.appendChild(h('div', { class: tab === t[0] ? 'on' : '', text: t[1], tabindex: '0', role: 'tab',
        onclick: pick, onkeydown: function (e) { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); pick(); } } }));
    });
    var warn = document.getElementById('warn');
    var text = D.problem || (D.readOnly ? 'Janela privada: dá para usar o que está salvo, mas nada muda aqui.' : '');
    warn.textContent = text;
    warn.style.display = text ? 'block' : 'none';
    var body = document.getElementById('body');
    var typing = document.activeElement && document.activeElement.className === 'text' && body.contains(document.activeElement);
    body.textContent = '';
    (tab === 'logins' ? logins : addresses)(body);
    if (typing) { var q = body.querySelector('input'); if (q) q.focus(); }
  }

  R.subscribe(function (s, T) {
    var st = document.documentElement.style;
    var map = { top: '--top', bottom: '--bottom', text: '--text', dim: '--dim', hover: '--hover', active: '--active',
      accent: '--accent', onAccent: '--on-accent', danger: '--danger', field: '--field', fieldFocus: '--field-focus', outline: '--outline', popup: '--popup' };
    for (var k in map) if (T[k]) st.setProperty(map[k], T[k]);
    st.setProperty('--card', T.dark ? 'rgba(255,255,255,0.035)' : 'rgba(255,255,255,0.6)');
    st.setProperty('--card-line', T.dark ? 'rgba(255,255,255,0.08)' : 'rgba(0,0,0,0.08)');
    st.setProperty('--soft', T.dark ? 'rgba(255,255,255,0.06)' : 'rgba(0,0,0,0.05)');
  });
  // Uma senha salva em outra aba aparece ao voltar; as que estavam à vista
  // se escondem quando a aba sai da frente.
  document.addEventListener('visibilitychange', function () {
    if (document.hidden) {
      for (var k in timers) clearTimeout(timers[k]);
      shown = {};
      draw();
    } else if (!closeDialog) load();
  });
  load();
})();
