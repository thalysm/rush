// Nova aba (`about:home`). Os dados chegam prontos em DATA; mudanças vão por
// `rushSettings.call('newtab.*')`, que devolve os dados já atualizados.
(function () {
  'use strict';
  var data = DATA;
  var prefs = DATA.prefs;
  var $ = function (id) { return document.getElementById(id); };
  var box = $('tiles');

  function el(tag, props, kids) {
    var e = document.createElement(tag);
    for (var k in props || {}) {
      if (k === 'text') e.textContent = props[k];
      else if (k === 'on') for (var n in props.on) e.addEventListener(n, props.on[n]);
      else e.setAttribute(k, props[k]);
    }
    (kids || []).forEach(function (c) { if (c) e.appendChild(c); });
    return e;
  }

  // Os atalhos vêm em HTML do navegador (`newtab.rs`), na mesma ordem de
  // `data.tiles`.
  function tiles() { return [].slice.call(box.querySelectorAll('a.tile')); }
  function render() {
    document.body.classList.toggle('still', prefs.still);
    $('q').placeholder = 'Pesquisar com ' + prefs.engine + ' ou digitar um endereço';
    box.hidden = !prefs.shortcuts;
    $('resume').hidden = !(data.resume && prefs.resume);
    $('resume-what').textContent = data.resume || '';
  }
  box.addEventListener('click', function (e) {
    var a = e.target.closest('.tile');
    if (!a) return;
    if (a.classList.contains('add')) return edit(null);
    if (!e.target.closest('.more')) return;
    e.preventDefault();
    tileMenu(data.tiles[tiles().indexOf(a)], a);
  });

  function send(method, args) {
    // "Desfazer" vale só para a última mudança.
    if (method !== 'data' && $('toast')) $('toast').remove();
    return rushSettings.call('newtab.' + method, args || {}).then(function (d) {
      data = d;
      box.innerHTML = d.html;
      render();
    });
  }
  function change(method, args, undo) {
    return send(method, args).then(function () {
      if (undo) toast(undo, 'Desfazer', function () { change('undo'); });
    }, function (e) { toast(e.message); });
  }

  // `list` é a ordem nova; `at`, o atalho mexido. Fica fixo tudo o que a
  // pessoa vê até ele, para a ordem não mudar sozinha depois.
  function reorder(list, at) {
    var last = at;
    list.forEach(function (t, i) { if (t.pinned) last = Math.max(last, i); });
    var items = list.slice(0, last + 1).map(function (t) { return { url: t.url, title: t.title }; });
    return change('order', { items: items });
  }
  function moved(from, to) {
    var list = data.tiles.slice();
    list.splice(to, 0, list.splice(from, 1)[0]);
    return list;
  }

  // -------------------------------------------------------- arrastar

  var drag = null;
  var dropped = 0;
  box.addEventListener('dragstart', function (e) { e.preventDefault(); });
  box.addEventListener('mousedown', function (e) {
    var a = e.button === 0 && !e.target.closest('.more') && e.target.closest('a.tile');
    if (!a) return;
    var all = tiles();
    drag = { a: a, tiles: all, from: all.indexOf(a), to: all.indexOf(a), x: e.clientX, y: e.clientY, on: false };
  });
  function dragTo(e) {
    if (!drag) return;
    var dx = e.clientX - drag.x, dy = e.clientY - drag.y;
    if (!drag.on) {
      if (Math.abs(dx) + Math.abs(dy) < 8) return;
      drag.on = true;
      closePop();
      drag.at = drag.tiles.map(function (t) { return { x: t.offsetLeft, y: t.offsetTop }; });
      drag.a.classList.add('held');
      box.classList.add('dragging');
    }
    e.preventDefault();
    drag.a.style.transform = 'translate(' + dx + 'px, ' + dy + 'px)';
    var me = drag.at[drag.from], best = drag.from, near = Infinity;
    drag.at.forEach(function (p, i) {
      var d = Math.pow(p.x - me.x - dx, 2) + Math.pow(p.y - me.y - dy, 2);
      if (d < near) { near = d; best = i; }
    });
    if (best === drag.to) return;
    drag.to = best;
    drag.tiles.forEach(function (t, i) {
      if (i === drag.from) return;
      var j = i;
      if (i > drag.from && i <= best) j = i - 1;
      if (i < drag.from && i >= best) j = i + 1;
      t.style.transform = j === i ? '' : 'translate(' + (drag.at[j].x - drag.at[i].x) + 'px, ' + (drag.at[j].y - drag.at[i].y) + 'px)';
    });
  }
  document.addEventListener('mousemove', dragTo);
  function endDrag(keep) {
    var d = drag;
    drag = null;
    if (!d || !d.on) return;
    dropped = Date.now();
    box.classList.remove('dragging');
    d.a.classList.remove('held');
    d.tiles.forEach(function (t) { t.style.transform = ''; });
    if (keep && d.to !== d.from) {
      // A tela já fica na ordem nova; a resposta só confirma.
      box.insertBefore(d.a, d.to > d.from ? d.tiles[d.to].nextSibling : d.tiles[d.to]);
      data.tiles = moved(d.from, d.to);
      reorder(data.tiles, d.to);
    }
  }
  // O ponto em que se soltou pode não ter vindo num `mousemove`.
  document.addEventListener('mouseup', function (e) { dragTo(e); endDrag(true); });
  window.addEventListener('blur', function () { endDrag(false); });
  // Soltar o atalho não abre o site.
  document.addEventListener('click', function (e) {
    if (Date.now() - dropped < 250) { e.preventDefault(); e.stopPropagation(); }
  }, true);

  // ------------------------------------------------- menu e painéis

  var pop = null;
  function closePop() {
    if (!pop) return;
    pop.el.remove();
    pop.owner.classList.remove(pop.mark);
    pop = null;
  }
  function openPop(node, owner, mark) {
    var again = pop && pop.owner === owner;
    closePop();
    if (again) return false;
    document.body.appendChild(node);
    owner.classList.add(mark);
    pop = { el: node, owner: owner, mark: mark };
    return true;
  }

  function tileMenu(t, a) {
    var i = data.tiles.indexOf(t), n = data.tiles.length;
    var item = function (text, fn, cls) {
      return el('button', { type: 'button', text: text, class: cls || '', on: { click: function () { closePop(); fn(); } } });
    };
    var menu = el('div', { class: 'pop', role: 'menu' }, [
      t.pinned
        ? item('Desafixar', function () { change('unpin', { url: t.url }, 'Atalho desafixado'); })
        : item('Fixar', function () {
          var pins = data.tiles.filter(function (x) { return x.pinned; }).length;
          reorder(moved(i, pins), pins);
        }),
      item('Editar', function () { edit(t); }),
      i > 0 && item('Mover para antes', function () { reorder(moved(i, i - 1), i - 1); }),
      i < n - 1 && item('Mover para depois', function () { reorder(moved(i, i + 1), i + 1); }),
      item('Remover', function () { change('remove', { url: t.url }, 'Atalho removido'); }, 'bad')
    ]);
    if (!openPop(menu, a, 'open')) return;
    var r = a.getBoundingClientRect();
    var x = Math.min(r.right - 38, window.innerWidth - menu.offsetWidth - 10);
    var y = r.top + 34;
    if (y + menu.offsetHeight > window.innerHeight - 8) y = Math.max(8, window.innerHeight - menu.offsetHeight - 8);
    menu.style.left = x + 'px';
    menu.style.top = y + window.scrollY + 'px';
    menu.querySelector('button').focus();
  }

  function panel() {
    var opt = function (key, text) {
      var sw = el('div', { class: 'sw' + (prefs[key] ? ' on' : '') }, [el('i')]);
      return el('button', {
        class: 'opt', type: 'button', role: 'switch', 'aria-checked': String(!!prefs[key]),
        on: {
          click: function (e) {
            prefs[key] = !prefs[key];
            sw.classList.toggle('on', prefs[key]);
            e.currentTarget.setAttribute('aria-checked', String(prefs[key]));
            rushSettings.set('newtab.' + key, prefs[key]);
            render();
          }
        }
      }, [el('span', { text: text }), sw]);
    };
    var n = data.hidden;
    openPop(el('div', { class: 'pop', id: 'panel' }, [
      el('h2', { text: 'Nova aba' }),
      opt('shortcuts', 'Atalhos'),
      opt('resume', 'Continuar de onde parei'),
      n > 0 && el('button', {
        class: 'link', type: 'button',
        text: n === 1 ? 'Trazer de volta o site removido' : 'Trazer de volta os ' + n + ' sites removidos',
        on: { click: function () { closePop(); change('restore', {}, 'Sites de volta'); } }
      })
    ]), $('gear'), 'on');
  }
  $('gear').addEventListener('click', panel);

  document.addEventListener('mousedown', function (e) {
    if (pop && !pop.el.contains(e.target) && !pop.owner.contains(e.target)) closePop();
  });

  // Atalho novo (`t` nulo) ou edição.
  function edit(t) {
    closePop();
    var name = el('input', { type: 'text', maxlength: '120', autocomplete: 'off' });
    var url = el('input', { type: 'text', autocomplete: 'off', spellcheck: 'false', placeholder: 'exemplo.com' });
    name.value = t ? t.title : '';
    url.value = t ? t.url : '';
    var err = el('div', { class: 'err', role: 'alert' });
    var scrim = el('div', { class: 'scrim' });
    var close = function () { scrim.remove(); };
    scrim.appendChild(el('form', {
      class: 'dialog', role: 'dialog', 'aria-label': 'Atalho',
      on: {
        submit: function (e) {
          e.preventDefault();
          send('save', { old: t ? t.url : '', url: url.value, title: name.value })
            .then(close, function (x) { err.textContent = x.message; });
        }
      }
    }, [
      el('h2', { text: t ? 'Editar atalho' : 'Novo atalho' }),
      el('label', { text: 'Nome' }, [name]),
      el('label', { text: 'Endereço' }, [url]),
      err,
      el('div', { class: 'row' }, [
        el('button', { class: 'btn', type: 'button', text: 'Cancelar', on: { click: close } }),
        el('button', { class: 'btn primary', type: 'submit', text: 'Salvar' })
      ])
    ]));
    scrim.addEventListener('mousedown', function (e) { if (e.target === scrim) close(); });
    scrim._close = close;
    document.body.appendChild(scrim);
    (t ? name : url).focus();
  }

  var toastTimer = 0;
  function toast(text, label, fn) {
    var old = $('toast');
    if (old) old.remove();
    var t = el('div', { class: 'note', id: 'toast', role: 'status' }, [
      el('span', { text: text }),
      label && el('button', { type: 'button', text: label, on: { click: function () { t.remove(); fn(); } } })
    ]);
    document.body.appendChild(t);
    clearTimeout(toastTimer);
    toastTimer = setTimeout(function () { t.remove(); }, 6000);
  }

  document.addEventListener('keydown', function (e) {
    if (e.key !== 'Escape') return;
    endDrag(false);
    closePop();
    var s = document.querySelector('.scrim');
    if (s) s._close();
  });

  // ------------------------------------------------ busca e retomada

  // As linhas vêm prontas do navegador, com as regras da barra de endereço;
  // aqui só se mostra e se escolhe.
  var q = $('q');
  var list = $('list');
  var found = { text: '', items: [], offer: false };
  var sel = -1;
  var pasted = false;
  var asked = 0;
  var LINE = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">';
  var ART = {
    search: '<circle cx="10.5" cy="10.5" r="6.5"/><path d="M15.5 15.5L21 21"/>',
    typed: '<circle cx="12" cy="12" r="8.5"/><path d="M3.5 12h17M12 3.500c5 5 5 12 0 17M12 3.500c-5 5-5 12 0 17"/>',
    tab: '<rect x="4" y="5" width="16" height="14" rx="2.500"/><path d="M4 9.500h16"/>',
    bookmark: '<path d="M12 4l2.500 5.200 5.500.8-4 3.900 1 5.600-5-2.700-5 2.700 1-5.600-4-3.900 5.500-.8z"/>',
    history: '<circle cx="12" cy="12" r="8.500"/><path d="M12 7.500V12l3 2"/>'
  };

  function art(s) {
    if (s.source === 'calc') return el('span', { class: 'eq', text: '=' });
    var kind = { '@favoritos': 'bookmark', '@historico': 'history', '@abas': 'tab' }[s.url] || s.source;
    var box = document.createElement('div');
    box.innerHTML = LINE + (ART[kind] || ART.search) + '</svg>';
    return box.firstChild;
  }
  function row(s, i) {
    var below = { calc: s.note, scope: 'Digite ' + s.url + ' e um espaço', search: '', typed: '', remote: '' }[s.source];
    if (below === undefined) below = s.shown;
    var title = s.source === 'typed' || !s.title ? s.shown : s.title;
    var tag = { tab: 'Ir para a aba', calc: 'Enter copia', scope: 'Tab' }[s.source];
    var node = el('div', {
      class: 'line', role: 'option', id: 'line' + i,
      on: {
        mousemove: function () { pick(i); },
        click: function (e) {
          if (e.target.closest('.x')) forget(i);
          else go(i, e.ctrlKey);
        }
      }
    }, [
      art(s),
      el('div', { class: 'what' }, [el('b', { text: title }), below && below !== title ? el('span', { text: below }) : null]),
      tag && el('span', { class: 'tag', text: tag }),
      s.source === 'history' && el('span', { class: 'x', text: '×', title: 'Remover do histórico' })
    ]);
    return node;
  }
  function draw() {
    list.textContent = '';
    found.items.forEach(function (s, i) { list.appendChild(row(s, i)); });
    if (found.offer) {
      var answer = function (yes) {
        return function () { rushSettings.omniAsk(yes, q.value).then(got(q.value)); q.focus(); };
      };
      list.appendChild(el('div', { class: 'offer' }, [
        el('span', { text: 'Mostrar sugestões do ' + prefs.engine + ' enquanto você digita?' }),
        el('p', { text: 'O que for digitado aqui e na barra de endereço vai para o ' + prefs.engine + ', sem cookies.' }),
        el('div', {}, [
          el('button', { class: 'btn small primary', type: 'button', text: 'Ativar', on: { click: answer(true) } }),
          el('button', { class: 'btn small', type: 'button', text: 'Agora não', on: { click: answer(false) } })
        ])
      ]));
    }
    list.hidden = !found.items.length && !found.offer;
    q.setAttribute('aria-expanded', String(!list.hidden));
    mark();
  }
  function mark() {
    [].forEach.call(list.querySelectorAll('.line'), function (n, i) {
      var on = i === Math.max(sel, 0);
      n.classList.toggle('on', on);
      n.setAttribute('aria-selected', String(on));
    });
    q.setAttribute('aria-activedescendant', list.hidden ? '' : 'line' + Math.max(sel, 0));
  }
  function pick(i) {
    if (i === sel) return;
    sel = i;
    mark();
  }
  function close() {
    asked++;
    found = { text: '', items: [], offer: false };
    sel = -1;
    draw();
  }
  function got(text, keep) {
    var n = ++asked;
    return function (r) {
      if (n !== asked || !r.ok || q.value !== text) return;
      found = { text: text, items: r.value.items, offer: r.value.offer };
      sel = keep === undefined ? -1 : Math.min(keep, found.items.length - 1);
      draw();
    };
  }
  function look() {
    if (!q.value.trim()) {
      pasted = false;
      rushSettings.omni('', false);
      return close();
    }
    rushSettings.omni(q.value, pasted).then(got(q.value));
  }
  function forget(i) {
    rushSettings.omniForget(found.items[i].url, q.value).then(got(q.value, i));
  }
  function go(i, newTab) {
    var s = found.items[i];
    if (s.source === 'calc') {
      return rushSettings.omniCopy(found.text).then(function (r) {
        var tag = r.ok && list.querySelectorAll('.line')[i].querySelector('.tag');
        if (tag) tag.textContent = 'Copiado';
      });
    }
    if (s.source === 'scope') {
      q.value = s.url + ' ';
      q.focus();
      return look();
    }
    rushSettings.omniGo(s, newTab);
    if (newTab || s.source === 'tab') close();
  }
  q.addEventListener('paste', function () { pasted = true; });
  q.addEventListener('input', look);
  q.addEventListener('keydown', function (e) {
    var n = found.items.length;
    var back = e.key === 'ArrowUp' || (e.key === 'Tab' && e.shiftKey);
    if (e.isComposing || !n) return;
    if (e.key === 'Tab' && !back) {
      var scopes = found.items.filter(function (s) { return s.source === 'scope'; });
      var s = sel < 0 ? scopes.length === 1 && scopes[0] : found.items[sel];
      if (s && s.source === 'scope') {
        e.preventDefault();
        return go(found.items.indexOf(s));
      }
    }
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      pick((Math.max(sel, 0) + (back ? n - 1 : 1)) % n);
    } else if (e.key === 'Escape') {
      close();
    } else if (e.key === 'Delete' && e.shiftKey && sel >= 0 && found.items[sel].source === 'history') {
      e.preventDefault();
      forget(sel);
    }
  });
  if (window.rushSettings) {
    // As sugestões do buscador entram no fim: nada muda de lugar.
    rushSettings.on('omni', function (d) {
      if (list.hidden || d.text !== q.value.trim() || d.text !== found.text.trim()) return;
      if (sel >= 0 && found.items[sel].source === 'remote') return;
      found.items = found.items.filter(function (s) { return s.source !== 'remote'; }).concat(d.items);
      draw();
    });
  }
  document.addEventListener('mousedown', function (e) {
    if (!list.hidden && !e.target.closest('.finder')) close();
  });

  $('search').addEventListener('submit', function (e) {
    e.preventDefault();
    var text = q.value;
    if (!text.trim()) return;
    if (found.items.length && found.text === text) go(Math.max(sel, 0));
    else rushSettings.search(text);
  });
  $('resume').addEventListener('click', function () { rushSettings.resume(); });

  if (window.rushSettings) {
    rushSettings.subscribe(function (s, theme, meta) {
      var css = ':root{' + meta.colors + '}';
      if ($('colors').textContent !== css) $('colors').textContent = css;
      if (JSON.stringify(prefs) === JSON.stringify(s.newtab)) return;
      prefs = s.newtab;
      render();
    });
  }
  // De volta à tela: visitas e ícones novos aparecem.
  document.addEventListener('visibilitychange', function () {
    if (!document.hidden && !drag && !pop && !document.querySelector('.scrim')) send('data');
  });
})();
