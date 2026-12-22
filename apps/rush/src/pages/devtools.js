// Ferramentas de desenvolvedor (about:devtools, encaixada no cartão da
// página). Fala com o navegador por `rushSettings.devtools(método,
// parâmetros)`; os eventos chegam por `rushSettings.onDevtools`. Tudo que
// vem da página inspecionada é dado: entra no documento só como texto.
(function () {
  'use strict';
  var R = window.rushSettings;
  if (!R || !R.devtools) return;

  // ------------------------------------------------------------ utilidades
  function $(id) { return document.getElementById(id); }
  function el(tag, cls, text) {
    var e = document.createElement(tag);
    if (cls) e.className = cls;
    if (text != null) e.textContent = String(text);
    return e;
  }
  function call(method, params) { return R.devtools(method, params || {}); }
  function clear(node) { while (node.firstChild) node.removeChild(node.firstChild); }
  function each(list, fn) { for (var i = 0; i < list.length; i++) fn(list[i], i); }
  function fmtBytes(n) {
    if (n == null) return '';
    if (n < 1024) return n + ' B';
    if (n < 1024 * 1024) return (n / 1024).toFixed(1) + ' kB';
    return (n / 1048576).toFixed(1) + ' MB';
  }
  function fmtMs(n) {
    if (n == null || n < 0) return '—';
    if (n < 1000) return Math.round(n) + ' ms';
    return (n / 1000).toFixed(2) + ' s';
  }
  function shortUrl(u) {
    var s = String(u || '');
    var q = s.split('#')[0];
    var parts = q.split('/');
    var last = parts[parts.length - 1] || parts[parts.length - 2] || q;
    return last.length > 80 ? last.slice(0, 80) + '…' : last;
  }
  // Grade feita de linhas flex (colunas com pesos), para listas longas.
  function grid(cols) {
    var g = el('div', 'grid');
    var h = el('div', 'gh');
    each(cols, function (c) {
      var d = el('div', '', c[0]);
      d.style.flexGrow = String(c[1]);
      h.appendChild(d);
    });
    g.appendChild(h);
    g.row = function (cells, cls) {
      var r = el('div', 'gr' + (cls ? ' ' + cls : ''));
      each(cells, function (c, i) {
        var d = typeof c === 'object' && c ? c : el('div', '', c);
        if (d.tagName !== 'DIV') { var w = el('div'); w.appendChild(d); d = w; }
        d.style.flexGrow = String(cols[i][1]);
        if (!d.title && typeof c === 'string') d.title = c;
        r.appendChild(d);
      });
      g.appendChild(r);
      return r;
    };
    return g;
  }
  var S = null, T = null;
  var state = { panel: 'el', side: 'styles', dock: 'right' };

  // ------------------------------------------------------------ tema
  function applyTheme(settings, theme) {
    S = settings; T = theme;
    var st = document.documentElement.style;
    var dark = T.dark;
    var keys = { '--top': 'top', '--bottom': 'bottom', '--text': 'text', '--dim': 'dim', '--hover': 'hover',
      '--active': 'active', '--accent': 'accent', '--on-accent': 'onAccent', '--field': 'field',
      '--field-focus': 'fieldFocus', '--outline': 'outline', '--popup': 'popup' };
    for (var k in keys) if (T[keys[k]]) st.setProperty(k, T[keys[k]]);
    st.setProperty('--card', dark ? 'rgba(255,255,255,0.035)' : 'rgba(255,255,255,0.6)');
    st.setProperty('--card-line', dark ? 'rgba(255,255,255,0.07)' : 'rgba(0,0,0,0.09)');
    st.setProperty('--soft', dark ? 'rgba(255,255,255,0.06)' : 'rgba(0,0,0,0.05)');
    document.body.className = (dark ? '' : 'light') + (state.dock === 'bottom' ? ' side' : '');
    if (S && S.devtools) setDock(S.devtools.dock);
  }

  function setDock(d) {
    state.dock = d === 'bottom' ? 'bottom' : 'right';
    var light = T && !T.dark;
    document.body.className = (light ? 'light' : '') + (state.dock === 'bottom' ? ' side' : '');
    $('dock').title = state.dock === 'bottom' ? 'Encaixar à direita' : 'Encaixar embaixo';
    var ico = $('dock-ico');
    clear(ico);
    var ns = 'http://www.w3.org/2000/svg';
    var r = document.createElementNS(ns, 'rect');
    r.setAttribute('x', '3'); r.setAttribute('y', '4'); r.setAttribute('width', '18');
    r.setAttribute('height', '16'); r.setAttribute('rx', '2.5');
    var p = document.createElementNS(ns, 'path');
    p.setAttribute('d', state.dock === 'bottom' ? 'M15 4v16' : 'M3 14h18');
    r.setAttribute('fill', 'none');
    p.setAttribute('fill', 'none');
    ico.appendChild(r); ico.appendChild(p);
  }

  // ------------------------------------------------------------ abas
  function showPanel(name) {
    state.panel = name;
    each(document.querySelectorAll('.top .tab'), function (t) {
      t.className = 'tab' + (t.getAttribute('data-p') === name ? ' on' : '');
    });
    each(document.querySelectorAll('.panel'), function (p) {
      p.className = 'panel' + (p.id === 'p-' + name ? ' on' : '');
    });
    if (name === 'net') Net.refresh();
    if (name === 'app') App.refresh();
    if (name === 'perf') Perf.tick();
    if (name === 'src') Src.show();
    if (name === 'con') { Con.scrollEnd(); $('con-in').focus(); }
    layoutTabs();
  }

  // As abas que não cabem vão para o menu "»"; a aba aberta fica sempre à
  // vista.
  var hiddenTabs = [];
  function layoutTabs() {
    var box = document.querySelector('.top .tabs');
    var tabs = [].slice.call(box.querySelectorAll('.tab'));
    each(tabs, function (t) { t.style.display = ''; });
    $('more').style.display = 'none';
    hiddenTabs = [];
    var widths = tabs.map(function (t) { return t.offsetWidth + 1; });
    var total = widths.reduce(function (a, b) { return a + b; }, 0);
    var room = box.clientWidth;
    if (!room || total <= room) return;
    $('more').style.display = '';
    room -= 28;
    for (var i = tabs.length - 1; i >= 0 && total > room; i--) {
      if (tabs[i].getAttribute('data-p') === state.panel) continue;
      total -= widths[i];
      tabs[i].style.display = 'none';
      hiddenTabs.unshift(tabs[i]);
    }
  }
  $('more').addEventListener('click', function () {
    var r = $('more').getBoundingClientRect();
    DevUi.menu(r.left, r.bottom + 4, hiddenTabs.map(function (t) {
      var name = t.getAttribute('data-p');
      return { label: t.getAttribute('data-n'), fn: function () { showPanel(name); } };
    }));
  });
  window.addEventListener('resize', layoutTabs);
  each(document.querySelectorAll('.top .tab'), function (t) {
    t.addEventListener('click', function () { showPanel(t.getAttribute('data-p')); });
  });
  $('close').addEventListener('click', function () { call('Pane.close'); });
  $('dock').addEventListener('click', function () {
    var next = state.dock === 'bottom' ? 'right' : 'bottom';
    setDock(next);
    call('Pane.dock', { dock: next });
  });

  // ------------------------------------------------------------ Elementos
  var STATES = [[':hover', 1], [':active', 2], [':focus', 4]];
  var CSS_NAMES = [];
  var Dom = {
    nodes: {},
    open: {},
    root: null,
    selected: null,
    picking: false,
    refreshing: false,

    // Uma leitura por vez: pedidos durante a leitura viram mais uma no fim.
    loading: null,
    again: false,
    load: function () {
      if (Dom.loading) { Dom.again = true; return Dom.loading; }
      Dom.loading = call('DOM.getDocument').then(function (r) {
        Dom.nodes = {};
        Dom.root = Dom.adopt(r.root);
        var opens = [];
        for (var id in Dom.open) if (Dom.open[id] && Dom.nodes[id] && !Dom.nodes[id].c) opens.push(+id);
        return Dom.fetchOpen(opens);
      }).then(function () {
        Dom.loading = null;
        if (Dom.again) { Dom.again = false; return Dom.load(); }
        if (Dom.selected != null && !Dom.nodes[Dom.selected]) Dom.selected = null;
        Dom.render();
        if (Dom.scrollTo != null) {
          var id = Dom.scrollTo;
          Dom.scrollTo = null;
          if (Dom.nodes[id]) Dom.select(id, true);
        }
      }, function (e) {
        Dom.loading = null;
        throw e;
      });
      return Dom.loading;
    },

    adopt: function (n) {
      Dom.nodes[n.id] = n;
      if (n.c) {
        if (Dom.open[n.id] === undefined) Dom.open[n.id] = true;
        each(n.c, function (k) { k.parent = n.id; Dom.adopt(k); });
      }
      return n;
    },

    fetchOpen: function (ids) {
      if (!ids.length) return Promise.resolve();
      var id = ids.shift();
      return Dom.children(id).then(function (kids) {
        each(kids || [], function (k) {
          if (Dom.open[k.id] && !k.c) ids.push(k.id);
        });
        return Dom.fetchOpen(ids);
      }, function () { return Dom.fetchOpen(ids); });
    },

    children: function (id) {
      return call('DOM.getChildren', { id: id }).then(function (kids) {
        var n = Dom.nodes[id];
        if (!n) return [];
        n.c = kids;
        each(kids, function (k) { k.parent = id; Dom.adopt(k); });
        return kids;
      });
    },

    toggle: function (id) {
      var n = Dom.nodes[id];
      if (!n || !n.n) return;
      Dom.open[id] = !Dom.open[id];
      if (Dom.open[id] && !n.c) Dom.children(id).then(Dom.render);
      else Dom.render();
    },

    // Abre o caminho até o último id (vindo do modo de inspeção ou do
    // console) e o escolhe quando a árvore terminar de chegar.
    reveal: function (path) {
      if (!path || !path.length) return Promise.resolve();
      each(path.slice(0, -1), function (id) { Dom.open[id] = true; });
      Dom.scrollTo = path[path.length - 1];
      return Dom.load();
    },
    scrollTo: null,

    render: function () {
      var box = $('tree');
      var top = box.scrollTop;
      clear(box);
      if (!Dom.root) return;
      var frag = document.createDocumentFragment();
      each(Dom.root.c || [], function (k) { Dom.row(frag, k, 0); });
      box.appendChild(frag);
      box.scrollTop = top;
      Dom.crumbs();
    },

    row: function (frag, n, depth) {
      var marks = null;
      var r = el('div', 'row' + (Dom.selected === n.id ? ' sel' : ''));
      r.style.paddingLeft = (depth * 14 + 4) + 'px';
      r.setAttribute('data-id', n.id);
      var tw = el('span', 'tw', n.n && n.t === 1 ? (Dom.open[n.id] ? '▼' : '▶') : '');
      tw.addEventListener('click', function (e) { e.stopPropagation(); Dom.toggle(n.id); });
      r.appendChild(tw);
      var line = el('span', '');
      if (n.t === 1) {
        line.appendChild(el('span', 'tg', '<' + n.name));
        each(n.attrs || [], function (a) {
          line.appendChild(document.createTextNode(' '));
          var an = el('span', 'an', a[0]);
          an.addEventListener('dblclick', function (e) { e.stopPropagation(); Dom.editAttr(n, a[0], an); });
          line.appendChild(an);
          if (a[1] !== '') {
            line.appendChild(el('span', 'dt', '="'));
            var av = el('span', 'av', a[1].length > 200 ? a[1].slice(0, 200) + '…' : a[1]);
            av.addEventListener('dblclick', function (e) { e.stopPropagation(); Dom.editAttr(n, a[0], av); });
            line.appendChild(av);
            line.appendChild(el('span', 'dt', '"'));
          }
        });
        line.appendChild(el('span', 'tg', '>'));
        marks = Dom.marks(n);
        var tagEl = line.firstChild;
        tagEl.addEventListener('dblclick', function (e) { e.stopPropagation(); Dom.addAttr(n, tagEl); });
        // Filho único de texto curto: na mesma linha, como nos outros navegadores.
        var only = n.c && n.c.length === 1 && n.c[0].t === 3 && n.c[0].text.length < 80 ? n.c[0] : null;
        if (!n.n || (only && !Dom.open[n.id]) || (only && Dom.open[n.id])) {
          if (only) {
            var tx = el('span', 'tx', only.text);
            tx.addEventListener('dblclick', function (e) { e.stopPropagation(); Dom.editText(only, tx); });
            line.appendChild(tx);
          } else if (n.n) {
            line.appendChild(el('span', 'dt', '…'));
          }
          if (!/^(area|base|br|col|embed|hr|img|input|link|meta|source|track|wbr)$/.test(n.name)) {
            line.appendChild(el('span', 'tg', '</' + n.name + '>'));
          }
          if (only) {
            r.firstChild.textContent = '';
          }
          r.appendChild(line);
          if (marks) r.appendChild(marks);
          Dom.hook(r, n);
          frag.appendChild(r);
          return;
        }
        if (!Dom.open[n.id]) {
          line.appendChild(el('span', 'dt', '…'));
          line.appendChild(el('span', 'tg', '</' + n.name + '>'));
        }
      } else if (n.t === 3) {
        var t = el('span', 'tx', '"' + n.text + '"');
        t.addEventListener('dblclick', function (e) { e.stopPropagation(); Dom.editText(n, t); });
        line.appendChild(t);
      } else if (n.t === 8) {
        line.appendChild(el('span', 'cm', '<!--' + n.text + '-->'));
      } else if (n.t === 10) {
        line.appendChild(el('span', 'dt', '<!DOCTYPE ' + n.name + '>'));
      }
      r.appendChild(line);
      if (n.t === 1 && marks) r.appendChild(marks);
      Dom.hook(r, n);
      frag.appendChild(r);
      if (n.t === 1 && Dom.open[n.id] && n.c) {
        each(n.c, function (k) { Dom.row(frag, k, depth + 1); });
        var close = el('div', 'row');
        close.style.paddingLeft = (depth * 14 + 18) + 'px';
        close.appendChild(el('span', 'tg', '</' + n.name + '>'));
        Dom.hook(close, n);
        frag.appendChild(close);
      }
    },

    // Etiqueta de grade/flex (liga o realce das trilhas) e estados forçados.
    marks: function (n) {
      if (!n.d && !n.f) return null;
      var m = el('div', 'marks');
      if (n.d) {
        var b = el('span', 'bdg' + (Dom.laid[n.id] ? ' on' : ''), n.d);
        b.title = n.d === 'grid' ? 'Mostrar as linhas da grade na página' : 'Mostrar os itens flexíveis na página';
        b.addEventListener('click', function (e) { e.stopPropagation(); Dom.showLayout(n); });
        m.appendChild(b);
      }
      if (n.f) {
        var d = el('span', 'forced');
        d.title = 'Estado forçado: ' + STATES.filter(function (s) { return n.f & s[1]; }).map(function (s) { return s[0]; }).join(' ');
        m.appendChild(d);
      }
      return m;
    },
    laid: {},
    showLayout: function (n) {
      var on = !Dom.laid[n.id];
      call('Overlay.container', { id: n.id, on: on }).then(function () {
        if (on) Dom.laid[n.id] = true; else delete Dom.laid[n.id];
        Dom.render();
      }, Dom.fail);
    },
    fail: function (e) { Con.note('error', String((e && e.message) || e)); },

    force: function (n, flag) {
      var flags = (n.f || 0) ^ flag;
      call('CSS.forceState', { id: n.id, flags: flags }).then(function () {
        n.f = flags;
        Dom.render();
        Dom.states();
        Side.load();
      }, Dom.fail);
    },
    // Caixinhas `:hover :active :focus` do elemento escolhido.
    states: function () {
      var n = Dom.nodes[Dom.selected];
      each(document.querySelectorAll('#states .check'), function (c) {
        c.classList.toggle('on', !!(n && (n.f || 0) & +c.getAttribute('data-f')));
      });
      $('hov').classList.toggle('on', $('states').classList.contains('on') || !!(n && n.f));
    },

    copy: function (n, as) {
      call('DOM.describe', { id: n.id, as: as }).then(function (text) {
        return call('Pane.copy', { text: text });
      }).then(null, Dom.fail);
    },

    toggleHidden: function (n) {
      call('DOM.toggleHidden', { id: n.id }).then(Dom.reloadSoon, Dom.fail);
    },

    // Troca a linha por uma caixa com o HTML do nó: Ctrl+Enter ou clicar
    // fora aplica, Esc desiste.
    editHtml: function (n) {
      call('DOM.describe', { id: n.id, as: 'outerHTML' }).then(function (html) {
        var r = document.querySelector('#tree .row[data-id="' + n.id + '"]');
        if (!r) return;
        var ta = el('textarea', 'html');
        ta.spellcheck = false;
        ta.value = html;
        ta.style.height = Math.min(360, html.split('\n').length * 16 + 32) + 'px';
        clear(r);
        r.appendChild(ta);
        ta.focus();
        var over = false;
        function end(ok) {
          if (over) return;
          over = true;
          if (!ok || ta.value === html) { Dom.render(); return; }
          call('DOM.setOuterHTML', { id: n.id, html: ta.value }).then(function (path) {
            Dom.selected = null;
            if (path) Dom.reveal(path); else Dom.reloadSoon();
          }, function (e) { Dom.fail(e); Dom.render(); });
        }
        ta.addEventListener('keydown', function (e) {
          e.stopPropagation();
          if (e.key === 'Escape') { e.preventDefault(); end(false); }
          else if (e.key === 'Enter' && e.ctrlKey) { e.preventDefault(); end(true); }
        });
        ta.addEventListener('mousedown', function (e) { e.stopPropagation(); });
        ta.addEventListener('blur', function () { end(true); });
      }, Dom.fail);
    },

    // Abre (ou fecha) o nó e tudo o que está dentro dele.
    openAll: function (n, on) {
      if (!on) {
        (function shut(k) { Dom.open[k.id] = false; each(k.c || [], shut); })(n);
        Dom.render();
        return;
      }
      var left = 3000;
      (function next(list) {
        if (!list.length || left <= 0) { Dom.render(); return; }
        var k = list.shift();
        left--;
        if (!k.n) { next(list); return; }
        Dom.open[k.id] = true;
        (k.c ? Promise.resolve(k.c) : Dom.children(k.id)).then(function (kids) {
          each(kids, function (x) { if (x.t === 1) list.push(x); });
          next(list);
        }, function () { next(list); });
      })([n]);
    },

    menu: function (n, x, y) {
      var isEl = n.t === 1;
      var top = isEl && (n.name === 'html' || n.name === 'head' || n.name === 'body');
      var items = [];
      if (isEl) {
        items.push({ label: 'Adicionar atributo', fn: function () {
          var t = document.querySelector('#tree .row[data-id="' + n.id + '"] .tg');
          if (t) Dom.addAttr(n, t);
        } });
        items.push({ label: 'Editar como HTML', off: n.name === 'html', fn: function () { Dom.editHtml(n); } });
      } else if (n.t === 3) {
        items.push({ label: 'Editar texto', fn: function () {
          var t = document.querySelector('#tree .row[data-id="' + n.id + '"] .tx');
          if (t) Dom.editText(n, t);
        } });
      }
      if (items.length) items.push(null);
      if (n.t !== 10) {
        if (isEl) {
          items.push({ label: 'Copiar elemento', hint: 'Ctrl+C', fn: function () { Dom.copy(n, 'outerHTML'); } });
          items.push({ label: 'Copiar seletor CSS', fn: function () { Dom.copy(n, 'selector'); } });
        } else {
          items.push({ label: 'Copiar', hint: 'Ctrl+C', fn: function () { Dom.copy(n, 'outerHTML'); } });
        }
        items.push({ label: 'Copiar XPath', fn: function () { Dom.copy(n, 'xpath'); } });
        items.push({ label: 'Copiar XPath completo', fn: function () { Dom.copy(n, 'fullXpath'); } });
        items.push(null);
      }
      if (isEl) {
        items.push({ label: 'Esconder elemento', on: n.h, hint: 'H', fn: function () { Dom.toggleHidden(n); } });
      }
      items.push({ label: 'Apagar', hint: 'Del', off: top, fn: function () { Dom.selected = n.id; Dom.remove(); } });
      if (isEl) {
        items.push(null);
        each(STATES, function (s) {
          items.push({ label: 'Forçar ' + s[0], on: (n.f || 0) & s[1], fn: function () { Dom.force(n, s[1]); } });
        });
        items.push(null);
        if (n.d) {
          items.push({ label: n.d === 'grid' ? 'Mostrar as linhas da grade' : 'Mostrar os itens flexíveis',
            on: Dom.laid[n.id], fn: function () { Dom.showLayout(n); } });
        }
        items.push({ label: 'Rolar até o elemento', fn: function () { call('DOM.scrollIntoView', { id: n.id }).then(null, Dom.fail); } });
        if (n.n) {
          items.push({ label: 'Expandir tudo', fn: function () { Dom.openAll(n, true); } });
          items.push({ label: 'Recolher tudo', fn: function () { Dom.openAll(n, false); } });
        }
      }
      DevUi.menu(x, y, items);
    },

    // ------------------------------------------------ busca na árvore
    find: { q: '', ids: [], at: -1, set: {} },
    openFind: function () {
      $('dom-find').classList.add('on');
      $('dom-q').focus();
      $('dom-q').select();
    },
    closeFind: function () {
      $('dom-find').classList.remove('on');
      Dom.find = { q: '', ids: [], at: -1, set: {} };
      $('dom-n').textContent = '';
      Dom.render();
      $('tree').focus();
    },
    search: function () {
      var q = $('dom-q').value;
      if (!q.trim()) {
        Dom.find = { q: '', ids: [], at: -1, set: {} };
        $('dom-n').textContent = '';
        Dom.render();
        return Promise.resolve();
      }
      return call('DOM.search', { query: q }).then(function (ids) {
        if ($('dom-q').value !== q) return;
        var set = {};
        each(ids, function (i) { set[i] = 1; });
        // Continua de onde a seleção está, em vez de voltar ao começo.
        var keep = ids.indexOf(Dom.selected);
        Dom.find = { q: q, ids: ids, at: -1, set: set };
        if (ids.length) return Dom.found(keep >= 0 ? keep : 0);
        $('dom-n').textContent = 'nenhum';
        Dom.render();
      }, Dom.fail);
    },
    found: function (i) {
      var f = Dom.find;
      if (!f.ids.length) return Promise.resolve();
      f.at = (i + f.ids.length) % f.ids.length;
      $('dom-n').textContent = (f.at + 1) + ' de ' + f.ids.length + (f.ids.length === 2000 ? '+' : '');
      return call('DOM.pathTo', { id: f.ids[f.at] }).then(function (path) {
        // O texto único de um elemento aparece na linha do pai.
        return Dom.reveal(path);
      }, function () { return Dom.search(); });
    },

    hook: function (r, n) {
      if (Dom.find.set[n.id]) r.classList.add('hit');
      r.addEventListener('contextmenu', function (e) {
        e.preventDefault();
        Dom.select(n.id);
        Dom.menu(n, e.clientX, e.clientY);
      });
      r.addEventListener('click', function () { Dom.select(n.id); });
      r.addEventListener('mouseenter', function () { if (n.t === 1) call('DOM.highlight', { id: n.id }); });
      r.addEventListener('mouseleave', function () {
        call('DOM.highlight', { id: Dom.selected != null ? Dom.selected : -1 });
      });
    },

    select: function (id, scroll) {
      Dom.selected = id;
      each(document.querySelectorAll('#tree .row'), function (r) {
        var on = +r.getAttribute('data-id') === id;
        r.classList.toggle('sel', on);
        if (on && scroll && r.scrollIntoView) r.scrollIntoView({ block: 'center' });
      });
      Dom.states();
      if (id == null) { clear($('side')); Dom.crumbs(); return; }
      call('DOM.select', { id: id });
      call('DOM.highlight', { id: id });
      Dom.crumbs();
      Side.load();
    },

    crumbs: function () {
      var c = $('crumbs');
      clear(c);
      var path = [];
      var n = Dom.nodes[Dom.selected];
      while (n && n.t === 1) { path.unshift(n); n = Dom.nodes[n.parent]; }
      each(path, function (p) {
        var lbl = p.name;
        each(p.attrs || [], function (a) {
          if (a[0] === 'id' && a[1]) lbl += '#' + a[1];
          if (a[0] === 'class' && a[1]) lbl += '.' + a[1].trim().split(/\s+/).slice(0, 2).join('.');
        });
        var s = el('span', p.id === Dom.selected ? 'on' : '', lbl);
        s.addEventListener('click', function () { Dom.select(p.id, true); });
        c.appendChild(s);
      });
      c.scrollLeft = c.scrollWidth;
    },

    // `source`: sugestões enquanto digita (devtools_css.js). `more`: o que
    // acrescentar quando o Enter chega cedo (`cor` vira `cor: `).
    inline: function (target, value, done, source, more) {
      var inp = el('input', 'edit');
      inp.spellcheck = false;
      if (source) DevUi.suggest(inp, source);
      inp.value = value;
      var fit = function () { inp.style.width = Math.max(60, inp.value.length * 7 + 20) + 'px'; };
      fit();
      inp.addEventListener('input', fit);
      var parent = target.parentNode;
      parent.replaceChild(inp, target);
      inp.focus();
      if (inp.select) inp.select();
      var finished = false;
      function finish(ok) {
        if (finished) return;
        finished = true;
        if (ok) done(inp.value); else done(null);
      }
      inp.addEventListener('keydown', function (e) {
        var add = e.key === 'Enter' && more ? more(inp.value) : '';
        if (add) {
          e.preventDefault();
          inp.value += add;
          inp.setSelectionRange(inp.value.length, inp.value.length);
          inp.dispatchEvent(new Event('input'));
        } else if (e.key === 'Enter') { e.preventDefault(); finish(true); }
        else if (e.key === 'Escape') { e.preventDefault(); finish(false); }
        e.stopPropagation();
      });
      inp.addEventListener('blur', function () { finish(true); });
    },

    editAttr: function (n, name, target) {
      var cur = '';
      each(n.attrs, function (a) { if (a[0] === name) cur = a[1]; });
      Dom.inline(target, name + '="' + cur + '"', function (text) {
        if (text == null) { Dom.render(); return; }
        var m = /^\s*([^\s="']+)\s*(?:=\s*"([\s\S]*)"|=\s*'([\s\S]*)'|=\s*(\S*))?\s*$/.exec(text);
        var ops = [];
        if (!m || !text.trim()) {
          ops.push(call('DOM.removeAttribute', { id: n.id, name: name }));
        } else {
          var nn = m[1];
          var val = m[2] != null ? m[2] : m[3] != null ? m[3] : m[4] != null ? m[4] : '';
          if (nn.toLowerCase() !== name) ops.push(call('DOM.removeAttribute', { id: n.id, name: name }));
          ops.push(call('DOM.setAttribute', { id: n.id, name: nn, value: val }));
        }
        Promise.all(ops).then(Dom.reloadSoon, Dom.reloadSoon);
      });
    },

    addAttr: function (n, target) {
      var holder = el('span', '');
      target.parentNode.insertBefore(holder, target.nextSibling);
      Dom.inline(holder, '', function (text) {
        if (text == null) { Dom.render(); return; }
        var m = /^\s*([^\s="']+)\s*(?:=\s*"([\s\S]*)"|=\s*'([\s\S]*)'|=\s*(\S*))?\s*$/.exec(text);
        if (!m) { Dom.render(); return; }
        var val = m[2] != null ? m[2] : m[3] != null ? m[3] : m[4] != null ? m[4] : '';
        call('DOM.setAttribute', { id: n.id, name: m[1], value: val }).then(Dom.reloadSoon, Dom.reloadSoon);
      });
    },

    editText: function (n, target) {
      Dom.inline(target, n.text, function (text) {
        if (text == null) { Dom.render(); return; }
        call('DOM.setText', { id: n.id, text: text }).then(Dom.reloadSoon, Dom.reloadSoon);
      });
    },

    remove: function () {
      var id = Dom.selected;
      if (id == null) return;
      var n = Dom.nodes[id];
      var next = n && Dom.nodes[n.parent] ? n.parent : null;
      call('DOM.remove', { id: id }).then(function () {
        Dom.selected = next;
        Dom.reloadSoon();
      }, function (e) { Con.note('error', String(e.message || e)); });
    },

    timer: 0,
    reloadSoon: function () {
      clearTimeout(Dom.timer);
      Dom.timer = setTimeout(function () {
        Dom.load().then(function () {
          if (Dom.selected != null) Side.load();
        });
      }, 60);
    }
  };

  $('tree').addEventListener('keydown', function (e) {
    var id = Dom.selected;
    if (id == null) return;
    var n = Dom.nodes[id];
    if (e.ctrlKey || e.altKey) {
      if (e.key === 'c' && n) { e.preventDefault(); Dom.copy(n, 'outerHTML'); }
      return;
    }
    if (e.key === 'Delete' || e.key === 'Backspace') { e.preventDefault(); Dom.remove(); }
    else if (e.key === 'h' && n && n.t === 1) { e.preventDefault(); Dom.toggleHidden(n); }
    else if (e.key === 'F2' && n && n.t === 1) { e.preventDefault(); Dom.editHtml(n); }
    else if (e.key === 'ArrowRight' && n && n.n && !Dom.open[id]) { e.preventDefault(); Dom.toggle(id); }
    else if (e.key === 'ArrowLeft' && n && Dom.open[id]) { e.preventDefault(); Dom.toggle(id); }
    else if (e.key === 'ArrowUp' || e.key === 'ArrowDown') {
      e.preventDefault();
      var rows = document.querySelectorAll('#tree .row');
      var ids = [];
      each(rows, function (r) {
        var v = +r.getAttribute('data-id');
        if (r.firstChild && ids[ids.length - 1] !== v) ids.push(v);
      });
      var i = ids.indexOf(id);
      var j = e.key === 'ArrowUp' ? i - 1 : i + 1;
      if (j >= 0 && j < ids.length) Dom.select(ids[j], true);
    }
  });

  var findTimer = 0;
  $('dom-q').addEventListener('input', function () {
    clearTimeout(findTimer);
    findTimer = setTimeout(Dom.search, 160);
  });
  $('dom-q').addEventListener('keydown', function (e) {
    if (e.key === 'Enter') {
      e.preventDefault();
      clearTimeout(findTimer);
      if ($('dom-q').value !== Dom.find.q) Dom.search();
      else Dom.found(Dom.find.at + (e.shiftKey ? -1 : 1));
    } else if (e.key === 'Escape') {
      e.preventDefault();
      Dom.closeFind();
    }
  });
  $('dom-prev').addEventListener('click', function () { Dom.found(Dom.find.at - 1); });
  $('dom-next').addEventListener('click', function () { Dom.found(Dom.find.at + 1); });
  $('dom-x').addEventListener('click', function () { Dom.closeFind(); });
  $('hov').addEventListener('click', function () {
    $('states').classList.toggle('on');
    Dom.states();
  });
  each(document.querySelectorAll('#states .check'), function (c) {
    c.addEventListener('click', function () {
      var n = Dom.nodes[Dom.selected];
      if (n && n.t === 1) Dom.force(n, +c.getAttribute('data-f'));
    });
  });

  // Modo de inspeção (clique na página escolhe o elemento).
  function setPicking(on) {
    Dom.picking = on;
    $('pick').className = 'ib' + (on ? ' on' : '');
    call('Overlay.inspect', { on: on });
  }
  $('pick').addEventListener('click', function () { setPicking(!Dom.picking); });

  // ------------------------------------------------------------ tela responsiva
  // O navegador desenha a página no tamanho pedido; aqui ficam os números.
  var SCREENS = [
    ['Celular pequeno', 320, 568, 2, true],
    ['Celular Android', 360, 800, 3, true],
    ['iPhone', 393, 852, 3, true],
    ['Celular grande', 430, 932, 3, true],
    null,
    ['Tablet', 768, 1024, 2, true],
    ['Tablet grande', 1024, 1366, 2, true],
    null,
    ['Notebook', 1280, 800, 1, false],
    ['Monitor Full HD', 1920, 1080, 1, false]
  ];
  var Screen = {
    now: { on: false },
    last: { w: 393, h: 852, dpr: 3, touch: true },
    set: function (d) {
      call('Device.set', d || {}).then(Screen.show, function () {});
    },
    toggle: function () { Screen.set(Screen.now.on ? null : Screen.last); },
    change: function (part) {
      if (!Screen.now.on) return;
      Screen.set(Object.assign({}, Screen.last, part));
    },
    show: function (d) {
      Screen.now = d;
      $('device').style.display = d.on ? '' : 'none';
      $('dev-on').className = 'ib' + (d.on ? ' on' : '');
      if (!d.on) return;
      Screen.last = { w: d.w, h: d.h, dpr: d.dpr, touch: d.touch };
      if (document.activeElement !== $('dev-w')) $('dev-w').value = d.w;
      if (document.activeElement !== $('dev-h')) $('dev-h').value = d.h;
      var name = 'Livre';
      each(SCREENS, function (s) {
        if (s && Math.min(s[1], s[2]) === Math.min(d.w, d.h) && Math.max(s[1], s[2]) === Math.max(d.w, d.h)) name = s[0];
      });
      $('dev-name').textContent = name + ' ▾';
      $('dev-dpr').textContent = String(d.dpr).replace('.', ',') + 'x ▾';
      $('dev-touch').className = 'chip' + (d.touch ? ' on' : '');
      $('dev-fit').textContent = Math.round(d.fit * 100) + '%';
    },
    menu: function (at, items) {
      var r = at.getBoundingClientRect();
      DevUi.menu(r.left, r.bottom + 4, items);
    }
  };
  $('dev-on').addEventListener('click', Screen.toggle);
  $('dev-turn').addEventListener('click', function () { Screen.change({ w: Screen.last.h, h: Screen.last.w }); });
  $('dev-touch').addEventListener('click', function () { Screen.change({ touch: !Screen.last.touch }); });
  $('dev-name').addEventListener('click', function () {
    Screen.menu($('dev-name'), SCREENS.map(function (s) {
      return s && {
        label: s[0], hint: s[1] + ' × ' + s[2] + ' · ' + s[3] + 'x',
        on: Screen.now.w === s[1] && Screen.now.h === s[2],
        fn: function () { Screen.set({ w: s[1], h: s[2], dpr: s[3], touch: s[4] }); }
      };
    }));
  });
  $('dev-dpr').addEventListener('click', function () {
    Screen.menu($('dev-dpr'), [1, 1.5, 2, 2.625, 3, 4].map(function (n) {
      return { label: String(n).replace('.', ',') + 'x', on: Screen.last.dpr === n, fn: function () { Screen.change({ dpr: n }); } };
    }));
  });
  each([['dev-w', 'w'], ['dev-h', 'h']], function (p) {
    var inp = $(p[0]);
    function commit() {
      var v = parseInt(inp.value, 10), part = {};
      if (v >= 50 && v <= 4096) { part[p[1]] = v; Screen.change(part); }
      else inp.value = Screen.last[p[1]];
    }
    inp.addEventListener('change', commit);
    inp.addEventListener('keydown', function (e) {
      if (e.key === 'Enter') { e.preventDefault(); commit(); inp.select(); }
      if (e.key === 'ArrowUp' || e.key === 'ArrowDown') {
        e.preventDefault();
        inp.value = (parseInt(inp.value, 10) || 0) + (e.key === 'ArrowUp' ? 1 : -1) * (e.shiftKey ? 10 : 1);
        commit();
      }
    });
  });

  // ------------------------------------------------------------ Estilos
  var Side = {
    load: function () {
      var id = Dom.selected;
      var box = $('side');
      if (id == null || !Dom.nodes[id] || Dom.nodes[id].t !== 1) { clear(box); return; }
      if (state.side === 'styles') {
        call('CSS.getMatched', { id: id }).then(function (r) { if (Dom.selected === id) Side.styles(r); }, Side.fail);
      } else if (state.side === 'computed') {
        call('CSS.getComputed', { id: id }).then(function (r) { if (Dom.selected === id) Side.computed(r); }, Side.fail);
      } else {
        call('CSS.getBoxModel', { id: id }).then(function (r) { if (Dom.selected === id) Side.box(r); }, Side.fail);
      }
    },

    fail: function (e) {
      var box = $('side');
      clear(box);
      box.appendChild(el('div', 'empty', String((e && e.message) || e)));
    },

    // Texto de um valor com uma amostra antes de cada cor. Com `edit`, a
    // amostra abre o seletor: `edit(novoValor, fim)`.
    paintValue: function (box, v, edit) {
      var last = 0;
      each(DevUi.colorsIn(v), function (c) {
        box.appendChild(document.createTextNode(v.slice(last, c.at)));
        var s = el('span', 'swatch' + (edit ? ' pick' : ''));
        s.style.background = c.text;
        if (edit) {
          s.title = 'Escolher a cor';
          s.addEventListener('click', function (e) {
            e.stopPropagation();
            var join = function (t) { return v.slice(0, c.at) + t + v.slice(c.at + c.text.length); };
            DevUi.picker(s, c.text, function (t) {
              s.style.background = t;
              edit(join(t), false);
            }, function (t) {
              if (t !== undefined) edit(t == null ? v : join(t), true);
            });
          });
        }
        box.appendChild(s);
        last = c.at;
      });
      box.appendChild(document.createTextNode(v.slice(last)));
    },

    styles: function (r) {
      var box = $('side');
      var top = box.scrollTop;
      clear(box);
      var q = $('cfilter').value.trim().toLowerCase();
      each(r.rules, function (rule) {
        var props = rule.props.filter(function (p) {
          return !q || p.name.indexOf(q) >= 0 || p.value.toLowerCase().indexOf(q) >= 0;
        });
        if (q && !props.length) return;
        var d = el('div', 'rule');
        var h = el('div', 'head');
        h.appendChild(el('span', 'sel', rule.selector + ' {'));
        var src = rule.origin === 'ua' ? 'folha do navegador'
          : rule.origin === 'inline' ? '' : shortUrl(rule.href) + (rule.line ? ':' + rule.line : '');
        if (src) {
          var s = el('span', 'src' + (rule.origin === 'ua' ? ' ua' : ''), src);
          if (rule.href) s.title = rule.href + (rule.line ? ':' + rule.line : '');
          h.appendChild(s);
        }
        d.appendChild(h);
        each(props, function (p) {
          var idx = rule.props.indexOf(p);
          var line = el('div', 'prop' + (p.overridden ? ' over' : '') + (p.disabled ? ' off' : ''));
          var cb = el('span', 'cb' + (p.disabled ? '' : ' on'));
          var editable = rule.origin !== 'ua';
          if (editable) {
            cb.title = p.disabled ? 'Ligar' : 'Desligar';
            cb.addEventListener('click', function () {
              Side.set(rule, idx, { name: p.name, enabled: !!p.disabled });
            });
          } else {
            cb.style.visibility = 'hidden';
          }
          line.appendChild(cb);
          line.appendChild(el('span', 'pn', p.name));
          line.appendChild(el('span', 'dt', ': '));
          var pv = el('span', 'pv');
          Side.paintValue(pv, p.value, editable && function (v, end) {
            Side.live(rule, idx, { name: p.name, value: v }, end);
          });
          if (p.important) pv.appendChild(document.createTextNode(' !important'));
          if (editable) {
            pv.addEventListener('click', function () {
              Dom.inline(pv, p.value, function (v) {
                if (v == null) Side.load();
                else Side.set(rule, idx, { name: p.name, value: v.trim() });
              }, DevUi.valueSource(p.name));
            });
          }
          line.appendChild(pv);
          line.appendChild(el('span', 'dt', ';'));
          d.appendChild(line);
        });
        if (rule.origin !== 'ua') {
          var add = el('div', 'add', '+ propriedade');
          add.addEventListener('click', function () {
            Dom.inline(add, '', function (v) {
              var m = /^\s*([-\w]+)\s*:\s*([\s\S]*?)\s*;?\s*$/.exec(v || '');
              if (m && m[2]) Side.set(rule, null, { name: m[1].toLowerCase(), value: m[2] });
              else Side.load();
            }, DevUi.declSource(CSS_NAMES), function (v) { return /^\s*[-\w]+\s*$/.test(v) ? ': ' : ''; });
          });
          d.appendChild(add);
        }
        d.appendChild(el('div', 'dt', '}'));
        box.appendChild(d);
      });
      box.scrollTop = top;
    },

    // Mudanças seguidas (arrastando no seletor de cor): uma por vez, e o
    // painel só se refaz no fim.
    busy: false,
    next: null,
    live: function (rule, decl, extra, end) {
      if (end) {
        Side.next = null;
        if (Side.busy) { Side.next = [rule, decl, extra, true]; return; }
        Side.set(rule, decl, extra);
        return;
      }
      if (Side.busy) { Side.next = [rule, decl, extra, false]; return; }
      Side.busy = true;
      var go = function () {
        Side.busy = false;
        var n = Side.next;
        Side.next = null;
        if (n) Side.live(n[0], n[1], n[2], n[3]);
      };
      call('CSS.setProperty', Side.target(rule, decl, extra)).then(go, go);
    },
    target: function (rule, decl, extra) {
      var p = { id: Dom.selected, sheet: rule.origin === 'inline' ? -2 : rule.sheet, index: rule.index };
      if (decl != null) p.decl = decl;
      for (var k in extra) p[k] = extra[k];
      return p;
    },

    set: function (rule, decl, extra) {
      call('CSS.setProperty', Side.target(rule, decl, extra)).then(function () {
        setTimeout(Side.load, 50);
        if (rule.origin === 'inline') Dom.reloadSoon();
      }, function (e) { Side.load(); Con.note('error', 'CSS: ' + (e.message || e)); });
    },

    computed: function (list) {
      var box = $('side');
      clear(box);
      var q = $('cfilter').value.trim().toLowerCase();
      var shown = 0;
      each(list, function (kv) {
        if (q && kv[0].indexOf(q) < 0 && kv[1].toLowerCase().indexOf(q) < 0) return;
        if (!q && (kv[1] === '' || kv[1] === 'none' || kv[1] === 'normal' || kv[1] === 'auto' || kv[1] === '0px')) return;
        var d = el('div', 'comp');
        d.appendChild(el('span', 'pn', kv[0]));
        var v = el('span', 'pv');
        Side.paintValue(v, kv[1]);
        d.appendChild(v);
        box.appendChild(d);
        shown++;
      });
      if (!shown) box.appendChild(el('div', 'empty', 'Nada com esse filtro.'));
      else if (!q) box.appendChild(el('div', 'empty', 'Valores iniciais (none, auto, normal, 0) ocultos; filtre para ver todos.'));
    },

    box: function (b) {
      var box = $('side');
      clear(box);
      if (!b) { box.appendChild(el('div', 'empty', 'O elemento não gera caixa (display: none ou fora do layout).')); return; }
      function layer(cls, label, vals, inner) {
        var d = el('div', 'bm ' + cls);
        d.appendChild(el('div', 'lb', label));
        d.appendChild(el('div', '', vals[0] || '–'));
        var row = el('div', 'row2');
        row.appendChild(el('span', '', vals[3] || '–'));
        row.appendChild(inner);
        row.appendChild(el('span', '', vals[1] || '–'));
        d.appendChild(row);
        d.appendChild(el('div', '', vals[2] || '–'));
        return d;
      }
      var content = el('div', 'bm b-c', b.contentWidth + ' × ' + b.contentHeight);
      var pad = layer('b-p', 'preenchimento', b.padding, content);
      var bor = layer('b-b', 'borda', b.border, pad);
      var mar = layer('b-m', 'margem', b.margin, bor);
      var wrap = el('div', 'box');
      wrap.appendChild(mar);
      box.appendChild(wrap);
      var info = el('div', 'card2');
      info.appendChild(el('div', 'kv')).appendChild(el('span', 'k', 'Posição'));
      info.lastChild.appendChild(el('span', 'v', b.x + ', ' + b.y + '  (' + b.position + ')'));
      info.appendChild(el('div', 'kv')).appendChild(el('span', 'k', 'Caixa da borda'));
      info.lastChild.appendChild(el('span', 'v', b.width + ' × ' + b.height));
      box.appendChild(info);
    }
  };
  each(document.querySelectorAll('.side-wrap .chip[data-s]'), function (c) {
    c.addEventListener('click', function () {
      state.side = c.getAttribute('data-s');
      each(document.querySelectorAll('.side-wrap .chip[data-s]'), function (x) {
        x.className = 'chip' + (x === c ? ' on' : '');
      });
      Side.load();
    });
  });
  $('cfilter').addEventListener('input', function () { Side.load(); });

  // ------------------------------------------------------------ Console
  var Con = {
    list: [],
    level: 'all',
    hist: [],
    histAt: 0,
    errors: 0,
    warns: 0,

    add: function (msgs) {
      var box = $('con');
      var atEnd = box.scrollTop + box.clientHeight >= box.scrollHeight - 8;
      each(msgs, function (m) {
        if (m.kind === 'clear') { Con.clear(true); }
        Con.list.push(m);
        if (Con.list.length > 2000) Con.list.shift();
        if (m.level === 'error') Con.errors++;
        if (m.level === 'warn') Con.warns++;
        var node = Con.row(m);
        if (node) box.appendChild(node);
      });
      while (box.childNodes.length > 2000) box.removeChild(box.firstChild);
      Con.badges();
      if (atEnd) Con.scrollEnd();
    },

    badges: function () {
      var e = $('errs'), w = $('warns');
      e.style.display = Con.errors ? 'inline-block' : 'none';
      e.textContent = Con.errors > 99 ? '99+' : String(Con.errors);
      w.style.display = Con.warns ? 'inline-block' : 'none';
      w.textContent = Con.warns > 99 ? '99+' : String(Con.warns);
    },

    clear: function (keepNote) {
      Con.list = [];
      Con.errors = Con.warns = 0;
      clear($('con'));
      Con.badges();
      if (!keepNote) call('Console.clear');
    },

    visible: function (m) {
      if (Con.level !== 'all' && m.level !== Con.level && !(m.kind === 'input' || m.kind === 'result')) return false;
      var q = $('con-filter').value.trim().toLowerCase();
      if (q && (m.text || '').toLowerCase().indexOf(q) < 0) return false;
      return true;
    },

    rerender: function () {
      var box = $('con');
      clear(box);
      each(Con.list, function (m) { var n = Con.row(m); if (n) box.appendChild(n); });
      Con.scrollEnd();
    },

    scrollEnd: function () { var b = $('con'); b.scrollTop = b.scrollHeight; },

    icon: function (level) {
      var ns = 'http://www.w3.org/2000/svg';
      var s = document.createElementNS(ns, 'svg');
      s.setAttribute('class', 'i lv');
      s.setAttribute('viewBox', '0 0 24 24');
      s.setAttribute('fill', 'none');
      s.setAttribute('stroke', 'currentColor');
      s.setAttribute('stroke-width', '1.8');
      s.setAttribute('stroke-linecap', 'round');
      s.setAttribute('stroke-linejoin', 'round');
      var p = document.createElementNS(ns, 'path');
      p.setAttribute('fill', 'none');
      var d = {
        error: 'M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18zM9 9l6 6M15 9l-6 6',
        warn: 'M12 4 2.5 20h19zM12 10v4.5M12 17.5v.01',
        info: 'M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18zM12 11v6M12 7.5v.01',
        input: 'M9 6l6 6-6 6',
        result: 'M15 6l-6 6 6 6'
      }[level];
      if (!d) return el('span', 'lv');
      p.setAttribute('d', d);
      s.appendChild(p);
      return s;
    },

    row: function (m) {
      if (!Con.visible(m)) return null;
      var cls = m.kind === 'input' ? 'input' : m.kind === 'result' ? 'result' : m.level;
      var r = el('div', 'msg ' + cls);
      r.appendChild(Con.icon(m.kind === 'input' ? 'input' : m.kind === 'result' ? 'result' : m.level));
      var body = el('div', 'body');
      if (m.depth) body.style.paddingLeft = (m.depth * 14) + 'px';
      if (m.kind === 'input') {
        body.textContent = m.text;
      } else if (m.kind === 'clear') {
        body.appendChild(el('span', 'dim', 'O console foi limpo'));
      } else if (m.args && m.args.length && (m.kind !== 'exception' && m.kind !== 'rejection')) {
        Con.formatArgs(body, m.args, m.kind);
      } else if (m.kind === 'exception' || m.kind === 'rejection') {
        body.appendChild(document.createTextNode(m.text.split('\n')[0]));
        var a = m.args && m.args[0];
        if (a && a.t === 'object' && a.st !== 'error' && a.id) {
          body.appendChild(document.createTextNode(' '));
          body.appendChild(Con.value(a, true));
        }
      } else {
        body.textContent = m.text;
      }
      if (m.stack && (m.level === 'error' || m.kind === 'trace' || m.level === 'warn')) {
        var lines = m.stack.split('\n').filter(function (l) { return /^\s*at /.test(l); });
        if (lines.length) {
          var st = el('div', 'stack');
          var open = m.kind === 'trace' || (m.level === 'error' && lines.length <= 3);
          var toggle = el('span', 'sum dim', (open ? '▼ ' : '▶ ') + 'pilha (' + lines.length + ')');
          var holder = el('div', '', lines.map(function (l) { return '  ' + l.trim(); }).join('\n'));
          if (!open) holder.style.display = 'none';
          toggle.style.cursor = 'pointer';
          toggle.addEventListener('click', function () {
            var hid = holder.style.display === 'none';
            holder.style.display = hid ? 'block' : 'none';
            toggle.textContent = (hid ? '▼ ' : '▶ ') + 'pilha (' + lines.length + ')';
          });
          st.appendChild(toggle);
          st.appendChild(holder);
          body.appendChild(st);
        }
      }
      r.appendChild(body);
      if (m.url) {
        var loc = el('span', 'loc', shortUrl(m.url) + (m.line ? ':' + m.line : ''));
        loc.title = m.url + (m.line ? ':' + m.line + ':' + m.col : '');
        loc.style.cursor = 'pointer';
        loc.addEventListener('click', function () { Src.open(m.url, m.line); });
        r.appendChild(loc);
      }
      return r;
    },

    // `console.log('%s %o', ...)`: substituições simples e o resto em seguida.
    formatArgs: function (body, args, kind) {
      var rest = args.slice();
      var first = rest[0];
      if (first && first.t === 'string' && /%[sdifoOc%]/.test(first.d)) {
        rest.shift();
        var fmt = first.d;
        var out = el('span', '');
        var css = null;
        var i = 0;
        var buf = '';
        function flush() {
          if (!buf) return;
          var s = el('span', '', buf);
          if (css) s.style.cssText = css;
          out.appendChild(s);
          buf = '';
        }
        while (i < fmt.length) {
          var c = fmt[i];
          if (c === '%' && i + 1 < fmt.length) {
            var f = fmt[i + 1];
            if (f === '%') { buf += '%'; i += 2; continue; }
            if ('sdifoOc'.indexOf(f) >= 0) {
              var a = rest.shift();
              i += 2;
              if (f === 'c') { flush(); css = a ? String(a.d).replace(/url\(/gi, '') : null; continue; }
              if (!a) { buf += '%' + f; continue; }
              if (f === 's') buf += a.t === 'string' ? a.d : a.d;
              else if (f === 'd' || f === 'i') buf += a.t === 'number' ? String(parseInt(a.d, 10)) : 'NaN';
              else if (f === 'f') buf += a.t === 'number' ? a.d : 'NaN';
              else { flush(); out.appendChild(Con.value(a, true)); }
              continue;
            }
          }
          buf += c;
          i++;
        }
        flush();
        body.appendChild(out);
      }
      each(rest, function (a) {
        if (body.childNodes.length) body.appendChild(document.createTextNode(' '));
        if (a.t === 'string') body.appendChild(document.createTextNode(a.d));
        else body.appendChild(Con.value(a, true));
      });
      if (kind === 'table' && args[0] && args[0].table) Con.table(body, args[0].table);
    },

    table: function (body, t) {
      var wrap = el('div', 'table');
      var tb = el('table');
      var hr = el('tr');
      hr.appendChild(el('th', '', '(índice)'));
      each(t.cols, function (c) { hr.appendChild(el('th', '', c)); });
      tb.appendChild(hr);
      each(t.rows, function (r) {
        var tr = el('tr');
        tr.appendChild(el('td', '', r.k));
        each(t.cols, function (c) {
          var v = r.c[c];
          tr.appendChild(el('td', v ? Con.cls(v) : '', v ? (v.t === 'string' ? v.d : v.d) : ''));
        });
        tb.appendChild(tr);
      });
      wrap.appendChild(tb);
      body.appendChild(wrap);
    },

    cls: function (v) {
      if (v.t === 'number' || v.t === 'bigint') return 'v-num';
      if (v.t === 'boolean') return 'v-bool';
      if (v.t === 'string') return 'v-str';
      if (v.t === 'undefined' || v.st === 'null') return 'v-null';
      if (v.t === 'function') return 'v-fn';
      if (v.st === 'node') return 'v-node';
      return '';
    },

    // Valor (já descrito pelo agente). Objetos expandem sob demanda.
    value: function (v, top) {
      if (!v) return el('span', 'v-null', 'undefined');
      if (v.t === 'string') return el('span', 'v-str', top ? '"' + v.d + '"' : '"' + v.d + '"');
      if (v.t !== 'object' && v.t !== 'function') return el('span', Con.cls(v), v.d);
      if (v.st === 'null') return el('span', 'v-null', 'null');
      if (v.st === 'node' && v.node != null) {
        var n = el('span', 'v-node', v.d);
        n.title = 'Mostrar em Elementos';
        n.addEventListener('click', function () {
          call('DOM.pathTo', { id: v.node }).then(function (path) {
            showPanel('el');
            Dom.reveal(path);
          });
        });
        n.addEventListener('mouseenter', function () { call('DOM.highlight', { id: v.node }); });
        n.addEventListener('mouseleave', function () { call('DOM.highlight', { id: -1 }); });
        if (!v.id) return n;
        var w = el('span', 'obj');
        var t = el('span', 'sum', '▶ ');
        w.appendChild(t);
        w.appendChild(n);
        Con.expander(w, t, v);
        return w;
      }
      var wrap = el('span', 'obj');
      var sum = el('span', 'sum');
      sum.appendChild(el('span', 'dt', '▶ '));
      if (v.t === 'function') sum.appendChild(el('span', 'v-fn', v.d));
      else if (v.st === 'error') sum.appendChild(el('span', '', v.d.split('\n')[0]));
      else {
        sum.appendChild(document.createTextNode(Con.preview(v)));
      }
      wrap.appendChild(sum);
      if (v.id) Con.expander(wrap, sum, v);
      return wrap;
    },

    preview: function (v) {
      var p = v.p;
      if (!p) return v.d;
      var parts = p.props.map(function (x) {
        var d = x.v.t === 'string' ? '"' + x.v.d + '"' : x.v.d;
        return v.st === 'array' || v.st === 'set' ? d : (x.k ? x.k.d + ' => ' : x.n + ': ') + d;
      });
      if (p.overflow) parts.push('…');
      var open = v.st === 'array' ? '[' : '{';
      var close = v.st === 'array' ? ']' : '}';
      var name = v.st === 'array' ? v.d + ' ' : v.cn && v.cn !== 'Object' ? v.d + ' ' : '';
      return name + open + parts.join(', ') + close;
    },

    expander: function (wrap, sum, v) {
      var kids = null;
      sum.addEventListener('click', function (e) {
        e.stopPropagation();
        var arrow = sum.firstChild.nodeType === 1 && sum.firstChild.className === 'dt' ? sum.firstChild : sum;
        if (kids) {
          var hid = kids.style.display === 'none';
          kids.style.display = hid ? 'block' : 'none';
          Con.arrow(arrow, hid);
          return;
        }
        kids = el('div', 'kids');
        kids.appendChild(el('span', 'dim', 'carregando…'));
        wrap.appendChild(kids);
        Con.arrow(arrow, true);
        call('Runtime.getProperties', { objectId: v.id }).then(function (props) {
          clear(kids);
          if (!props.length) kids.appendChild(el('span', 'dim', '(sem propriedades)'));
          each(props, function (p) {
            var line = el('div', 'kid');
            line.appendChild(el('span', 'k' + (p.en ? '' : ' dim'), p.n));
            line.appendChild(el('span', 'dt', ': '));
            if (p.k) { line.appendChild(Con.value(p.k)); line.appendChild(el('span', 'dt', ' => ')); }
            if (p.v.t === 'accessor') line.appendChild(el('span', 'dim', '(...)'));
            else line.appendChild(Con.value(p.v));
            kids.appendChild(line);
          });
        }, function (e) {
          clear(kids);
          kids.appendChild(el('span', 'dim', String(e.message || e)));
        });
      });
    },

    arrow: function (a, open) {
      var t = a.textContent;
      if (t.charAt(0) === '▶' || t.charAt(0) === '▼') a.textContent = (open ? '▼' : '▶') + t.slice(1);
    },

    note: function (level, text) {
      Con.add([{ level: level, kind: 'note', text: text, args: [{ t: 'string', d: text }] }]);
    },

    run: function (src) {
      if (!src.trim()) return Promise.resolve();
      Con.hist.push(src);
      if (Con.hist.length > 100) Con.hist.shift();
      Con.histAt = Con.hist.length;
      try { localStorage.setItem('rush-devtools-hist', JSON.stringify(Con.hist)); } catch (e) {}
      Con.add([{ level: 'log', kind: 'input', text: src }]);
      return call('Runtime.evaluate', { expr: src, frame: Src.frame }).then(function (r) {
        if (r.exception !== undefined) {
          Con.add([{ level: 'error', kind: 'exception', text: r.text || 'Erro', args: r.exception ? [r.exception] : [], stack: r.text }]);
        } else {
          var row = { level: 'log', kind: 'result', text: '', args: [r.result] };
          var box = $('con');
          Con.list.push(row);
          var node = el('div', 'msg result');
          node.appendChild(Con.icon('result'));
          var body = el('div', 'body');
          body.appendChild(Con.value(r.result, true));
          node.appendChild(body);
          box.appendChild(node);
          Con.scrollEnd();
        }
        Dom.reloadSoon();
      }, function (e) { Con.note('error', String(e.message || e)); });
    }
  };

  // Linha de comando: histórico e autocompletar.
  var AC = { items: [], at: 0, base: '', prefix: '', seq: 0 };
  function acHide() { $('ac').style.display = 'none'; AC.items = []; }
  function acShow() {
    var box = $('ac');
    clear(box);
    if (!AC.items.length) { acHide(); return; }
    each(AC.items.slice(0, 50), function (name, i) {
      var d = el('div', i === AC.at ? 'on' : '', name);
      d.addEventListener('mousedown', function (e) { e.preventDefault(); AC.at = i; acAccept(); });
      box.appendChild(d);
    });
    box.style.display = 'block';
  }
  function acAccept() {
    var name = AC.items[AC.at];
    if (!name) return;
    var inp = $('con-in');
    var v = inp.value;
    inp.value = v.slice(0, v.length - AC.prefix.length) + name;
    acHide();
  }
  function acUpdate() {
    var v = $('con-in').value;
    var m = /((?:[A-Za-z_$][\w$]*\.)*)([A-Za-z_$][\w$]*)?$/.exec(v);
    if (!m || (!m[1] && !m[2])) { acHide(); return; }
    var base = m[1] ? m[1].slice(0, -1) : '';
    var prefix = m[2] || '';
    if (!base && !prefix) { acHide(); return; }
    AC.prefix = prefix;
    var seq = ++AC.seq;
    var go = function (names) {
      if (seq !== AC.seq) return;
      AC.base = base;
      AC.all = names;
      AC.items = names.filter(function (n) { return n.indexOf(prefix) === 0 && n !== prefix; });
      AC.at = 0;
      acShow();
    };
    if (AC.all && AC.base === base) go(AC.all);
    else call('Runtime.complete', { base: base }).then(go, acHide);
  }
  $('con-in').addEventListener('input', acUpdate);
  $('con-in').addEventListener('keydown', function (e) {
    var inp = $('con-in');
    var acOpen = $('ac').style.display === 'block' && AC.items.length;
    if (acOpen && (e.key === 'ArrowDown' || e.key === 'ArrowUp')) {
      e.preventDefault();
      AC.at = (AC.at + (e.key === 'ArrowDown' ? 1 : AC.items.length - 1)) % Math.min(AC.items.length, 50);
      acShow();
      return;
    }
    if (acOpen && (e.key === 'Tab' || (e.key === 'ArrowRight'))) { e.preventDefault(); acAccept(); return; }
    if (e.key === 'Escape') { acHide(); return; }
    if (e.key === 'Enter') {
      e.preventDefault();
      if (acOpen && AC.at > 0) { acAccept(); return; }
      acHide();
      var src = inp.value;
      inp.value = '';
      AC.all = null;
      Con.run(src);
      return;
    }
    if (e.key === 'ArrowUp' && Con.histAt > 0) {
      e.preventDefault();
      Con.histAt--;
      inp.value = Con.hist[Con.histAt] || '';
    } else if (e.key === 'ArrowDown') {
      e.preventDefault();
      if (Con.histAt < Con.hist.length) Con.histAt++;
      inp.value = Con.hist[Con.histAt] || '';
    } else if (e.key === 'l' && e.ctrlKey) {
      e.preventDefault();
      Con.clear();
    }
  });
  $('con-in').addEventListener('blur', function () { setTimeout(acHide, 100); });
  $('con-clear').addEventListener('click', function () { Con.clear(); });
  $('con-filter').addEventListener('input', Con.rerender);
  each(document.querySelectorAll('#p-con .chip'), function (c) {
    c.addEventListener('click', function () {
      Con.level = c.getAttribute('data-l');
      each(document.querySelectorAll('#p-con .chip'), function (x) { x.className = 'chip' + (x === c ? ' on' : ''); });
      Con.rerender();
    });
  });
  try { Con.hist = JSON.parse(localStorage.getItem('rush-devtools-hist') || '[]') || []; } catch (e) { Con.hist = []; }
  Con.histAt = Con.hist.length;

  // ------------------------------------------------------------ Rede
  var Net = {
    entries: [],
    type: 'all',
    selected: null,
    tab: 'h',
    timer: 0,

    refresh: function () {
      return call('Network.list').then(function (r) {
        Net.entries = r.entries;
        $('net-preserve').className = 'check' + (r.preserve ? ' on' : '');
        $('net-cache').className = 'check' + (r.cacheDisabled ? ' on' : '');
        Net.render();
      }, function () {});
    },

    match: function (e) {
      var t = Net.type;
      if (t !== 'all') {
        var k = e.type;
        if (t === 'other' ? ['fetch', 'doc', 'css', 'js', 'font', 'img', 'media'].indexOf(k) >= 0 : k !== t) return false;
      }
      var q = $('net-filter').value.trim().toLowerCase();
      return !q || e.url.toLowerCase().indexOf(q) >= 0;
    },

    render: function () {
      var box = $('net-list');
      var top = box.scrollTop;
      clear(box);
      var list = Net.entries.filter(Net.match);
      if (!Net.entries.length) {
        box.appendChild(el('div', 'empty', 'Nenhum pedido ainda. Recarregue a página para ver tudo desde o começo.'));
      }
      var t0 = Infinity, t1 = 0;
      each(list, function (e) {
        t0 = Math.min(t0, e.start);
        t1 = Math.max(t1, e.start + (e.time || e.ttfb || 0));
      });
      var span = Math.max(1, t1 - t0);
      var narrow = box.clientWidth < 520;
      var g = grid(narrow
        ? [['Nome', 46], ['Estado', 14], ['Tamanho', 18], ['Tempo', 16]]
        : [['Nome', 30], ['Estado', 8], ['Tipo', 8], ['Iniciador', 14], ['Tamanho', 10], ['Tempo', 8], ['Cascata', 22]]);
      var total = 0, size = 0;
      each(list, function (e) {
        total++;
        size += e.size || 0;
        var bad = e.error || e.status >= 400;
        var cells = [];
        var name = el('div', '', shortUrl(e.url) || e.url);
        name.title = e.method + ' ' + e.url;
        cells.push(name);
        cells.push(e.error ? '(falhou)' : e.status ? String(e.status) : '(pendente)');
        if (!narrow) {
          cells.push(e.type);
          var ini = el('div', 'dim', e.initiator ? shortUrl(e.initiator) || e.initiator : '—');
          ini.title = e.initiator || '';
          cells.push(ini);
        }
        var sz = el('div', e.cache || e.sw ? 'dim' : '', e.sw ? 'service worker' : fmtBytes(e.size));
        sz.title = e.sw ? 'Respondido pelo Service Worker' : e.cache ? 'Do cache: ' + fmtBytes(e.size) : fmtBytes(e.size);
        if (e.cache && !narrow) sz.textContent = '(cache) ' + fmtBytes(e.size);
        cells.push(sz);
        cells.push(fmtMs(e.time));
        if (!narrow) {
          var wf = el('div');
          var bar = el('div', 'wf');
          var left = ((e.start - t0) / span) * 100;
          var wait = el('b');
          wait.style.left = left + '%';
          wait.style.width = Math.max(0.3, ((e.ttfb || 0) / span) * 100) + '%';
          var dl = el('i');
          dl.style.left = (left + ((e.ttfb || 0) / span) * 100) + '%';
          dl.style.width = Math.max(0.3, (((e.time || e.ttfb || 0) - (e.ttfb || 0)) / span) * 100) + '%';
          bar.appendChild(wait);
          bar.appendChild(dl);
          wf.appendChild(bar);
          cells.push(wf);
        }
        var r = g.row(cells, (Net.selected === e.id ? 'sel' : '') + (bad ? ' bad' : '') + (e.old ? ' old' : ''));
        r.addEventListener('click', function () { Net.open(e.id); });
      });
      var tb = g;
      box.appendChild(tb);
      box.scrollTop = top;
      $('net-foot').textContent = total + ' pedidos · ' + fmtBytes(size) + ' transferidos' +
        (isFinite(t0) ? ' · ' + fmtMs(span) : '');
    },

    open: function (id) {
      Net.selected = id;
      $('det').className = 'det on';
      $('net-main').className = 'fill net-main with-det';
      Net.render();
      call('Network.detail', { id: id }).then(function (d) { Net.detail = d; Net.showDetail(); }, function (e) {
        Net.detail = null;
        var b = $('det-body');
        clear(b);
        b.appendChild(el('div', 'empty', String(e.message || e)));
      });
    },

    showDetail: function () {
      var d = Net.detail;
      var b = $('det-body');
      clear(b);
      if (!d) return;
      function kv(k, v) {
        var r = el('div', 'kv');
        r.appendChild(el('span', 'k', k));
        r.appendChild(el('span', 'v mono', v));
        b.appendChild(r);
      }
      if (Net.tab === 'h') {
        b.appendChild(el('div', 'sec', 'Geral'));
        kv('URL', d.url);
        kv('Método', d.method);
        kv('Estado', d.status ? d.status + ' ' + (d.statusText || '') : '—');
        b.appendChild(el('div', 'sec', 'Cabeçalhos da resposta'));
        each(d.responseHeaders, function (h) { kv(h[0], h[1]); });
        if (!d.responseHeaders.length) b.appendChild(el('div', 'dim kv', '(nenhum)'));
        b.appendChild(el('div', 'sec', 'Cabeçalhos do pedido'));
        each(d.requestHeaders, function (h) { kv(h[0], h[1]); });
        if (!d.requestHeaders.length) b.appendChild(el('div', 'dim kv', '(definidos pela rede: user-agent, accept, cookies)'));
      } else if (Net.tab === 'r') {
        if (d.bodyBase64) {
          var img = el('img');
          img.src = 'data:' + (d.mime || 'image/png').split(';')[0] + ';base64,' + d.bodyBase64;
          img.style.maxWidth = '100%';
          img.style.margin = '12px';
          b.appendChild(img);
        } else if (d.body != null) {
          var text = d.body;
          if (/json/.test(d.mime)) {
            try { text = JSON.stringify(JSON.parse(text), null, 2); } catch (e) {}
          }
          b.appendChild(el('pre', 'body', text.length > 400000 ? text.slice(0, 400000) + '\n…' : text));
          if (d.bodyCut) b.appendChild(el('div', 'empty', 'Resposta cortada (grande demais para guardar).'));
        } else {
          b.appendChild(el('div', 'empty', 'O corpo não foi guardado (a resposta chegou antes de o painel abrir, ou ainda está chegando).'));
        }
      } else {
        kv('Até a resposta', fmtMs(d.ttfb));
        kv('Total', fmtMs(d.time));
      }
    },

    loop: function () {
      clearTimeout(Net.timer);
      Net.timer = setTimeout(function () {
        if (state.panel === 'net') Net.refresh().then(Net.loop, Net.loop);
        else Net.loop();
      }, 1000);
    }
  };
  $('net-filter').addEventListener('input', Net.render);
  $('net-clear').addEventListener('click', function () { call('Network.clear').then(Net.refresh); });
  $('net-preserve').addEventListener('click', function () {
    var on = $('net-preserve').className.indexOf(' on') < 0;
    call('Network.setPreserve', { on: on }).then(Net.refresh);
  });
  $('net-cache').addEventListener('click', function () {
    var on = $('net-cache').className.indexOf(' on') < 0;
    call('Network.setCacheDisabled', { on: on }).then(Net.refresh);
  });
  each(document.querySelectorAll('#net-types .chip'), function (c) {
    c.addEventListener('click', function () {
      Net.type = c.getAttribute('data-t');
      each(document.querySelectorAll('#net-types .chip'), function (x) { x.className = 'chip' + (x === c ? ' on' : ''); });
      Net.render();
    });
  });
  each(document.querySelectorAll('#det .tab'), function (t) {
    t.addEventListener('click', function () {
      Net.tab = t.getAttribute('data-d');
      each(document.querySelectorAll('#det .tab'), function (x) { x.className = 'tab' + (x === t ? ' on' : ''); });
      Net.showDetail();
    });
  });
  $('det-close').addEventListener('click', function () {
    $('det').className = 'det';
    $('net-main').className = 'fill net-main';
    Net.selected = null;
    Net.render();
  });

  // ------------------------------------------------------------ Aplicação
  var App = {
    view: 'cookies',
    sel: null,      // linha escolhida (objeto da lista)
    editing: false, // há um campo aberto: não refaz a tabela por baixo
    note: function (text) {
      $('app-note').textContent = text || '';
      $('app-note').className = 'note' + (text ? ' on' : '');
    },
    refresh: function () {
      App.editing = false;
      App.sel = null;
      App.note('');
      var kv = App.view === 'cookies' || App.view === 'local' || App.view === 'session';
      each(['app-add', 'app-del', 'app-clear', 'app-q'], function (i) { $(i).style.display = kv ? '' : 'none'; });
      var b = $('app-body');
      var v = App.view;
      var done = function (fn) { return function (r) { if (App.view === v) { clear(b); fn(b, r); } }; };
      var fail = function (e) { clear(b); b.appendChild(el('div', 'empty', String(e.message || e))); };
      if (v === 'cookies') call('Storage.cookies').then(done(App.cookies), fail);
      else if (v === 'local') call('Storage.local').then(done(App.kv), fail);
      else if (v === 'session') call('Storage.session').then(done(App.kv), fail);
      else call('Storage.inspect').then(done(App[v]), fail);
      call('Pane.info').then(function (i) { $('app-origin').textContent = i.url; });
    },
    table: function (b, heads, rows) {
      if (!rows.length) { b.appendChild(el('div', 'empty', 'Nada guardado.')); return; }
      var g = grid(heads.map(function (h) { return typeof h === 'string' ? [h, 1] : h; }));
      g.className = 'grid mono';
      each(rows, function (r) { g.row(r); });
      b.appendChild(g);
    },
    // Tabela com células editáveis. `cols`: { name, w, get, edit, tick, title }.
    // `commit(item, coluna, texto)` grava; `item` null = linha nova.
    edit: function (b, cols, list, commit) {
      var q = $('app-q').value.trim().toLowerCase();
      var g = grid(cols.map(function (c) { return [c.name, c.w]; }));
      g.className = 'grid mono';
      var shown = 0;
      each(list, function (it) {
        if (q && !cols.some(function (c) { return String(c.get(it)).toLowerCase().indexOf(q) >= 0; })) return;
        shown++;
        var cells = cols.map(function (c) {
          var v = c.get(it);
          var d = el('div', c.tick ? 'tick' : 'ed', c.tick ? (v ? '✓' : '–') : v);
          d.title = c.tick ? 'Clique para trocar' : String(v);
          if (c.tick) {
            d.addEventListener('click', function (e) { e.stopPropagation(); commit(it, c, !v); });
          } else {
            d.addEventListener('dblclick', function () { App.cell(d, String(v), function (t) { commit(it, c, t); }, c.source); });
          }
          return d;
        });
        var r = g.row(cells, '');
        r.addEventListener('click', function () {
          App.sel = it;
          each(g.querySelectorAll('.gr'), function (x) { x.classList.toggle('sel', x === r); });
        });
      });
      b.appendChild(g);
      if (!shown) b.appendChild(el('div', 'empty', list.length ? 'Nada com esse filtro.' : 'Nada guardado.'));
      else b.appendChild(el('div', 'empty', 'Dois cliques editam uma célula.'));
      return g;
    },
    cell: function (d, value, done, source) {
      var hold = el('span', '');
      clear(d);
      d.appendChild(hold);
      App.editing = true;
      Dom.inline(hold, value, function (v) {
        App.editing = false;
        if (v == null || v === value) App.refresh();
        else done(v);
      }, source);
    },
    // Depois de gravar: refaz a lista e, se deu errado, diz por quê.
    after: function (p) {
      return p.then(function () { App.refresh(); }, function (e) {
        App.refresh();
        App.note(String((e && e.message) || e));
      });
    },

    cookies: function (b, list) {
      App.list = list;
      var words = function (t) { return function () { return { from: 0, items: t }; }; };
      App.edit(b, [
        { name: 'Nome', k: 'name', w: 3, get: function (c) { return c.name; } },
        { name: 'Valor', k: 'value', w: 4, get: function (c) { return c.value; } },
        { name: 'Domínio', k: 'domain', w: 3, get: function (c) { return (c.hostOnly ? '' : '.') + c.domain; } },
        { name: 'Caminho', k: 'path', w: 2, get: function (c) { return c.path; } },
        { name: 'Expira', k: 'expires', w: 3, get: App.expires, source: words(['Sessão']) },
        { name: 'HttpOnly', k: 'httpOnly', w: 1, tick: true, get: function (c) { return c.httpOnly; } },
        { name: 'Secure', k: 'secure', w: 1, tick: true, get: function (c) { return c.secure; } },
        { name: 'SameSite', k: 'sameSite', w: 2, get: function (c) { return c.sameSite; }, source: words(['Lax', 'Strict', 'None']) }
      ], list, App.setCookie);
    },
    expires: function (c) {
      return c.expires ? new Date(c.expires * 1000).toISOString().replace('.000Z', 'Z') : 'Sessão';
    },
    setCookie: function (c, col, v) {
      var n = {};
      for (var k in c) n[k] = c[k];
      if (col.k === 'domain') {
        n.hostOnly = v.trim().charAt(0) !== '.';
        n.domain = v.trim().replace(/^\.+/, '');
      } else if (col.k === 'expires') {
        if (/^\s*(sess.*)?$/i.test(v)) n.expires = null;
        else {
          var t = Date.parse(v);
          if (isNaN(t)) { App.refresh(); App.note('Data inválida. Use 2027-01-31T12:00:00Z ou "Sessão".'); return; }
          n.expires = Math.floor(t / 1000);
        }
      } else n[col.k] = v;
      n.old = { name: c.name, domain: c.domain, path: c.path };
      App.after(call('Storage.setCookie', n));
    },

    kv: function (b, list) {
      App.list = list;
      App.edit(b, [
        { name: 'Chave', w: 2, k: 0, get: function (p) { return p[0]; } },
        { name: 'Valor', w: 5, k: 1, get: function (p) { return p[1]; } }
      ], list, function (p, col, v) {
        var area = App.view;
        var set = col.k === 0 ? { area: area, op: 'set', key: v, value: p[1] } : { area: area, op: 'set', key: p[0], value: v };
        App.after(call('Storage.edit', set).then(function () {
          if (col.k === 0) return call('Storage.edit', { area: area, op: 'remove', key: p[0] });
        }));
      });
    },

    // Linha nova: um campo em cima da lista ("nome=valor").
    add: function () {
      var b = $('app-body');
      var line = el('div', 'kv');
      line.style.padding = '6px 8px';
      var hold = el('span', '');
      line.appendChild(hold);
      b.insertBefore(line, b.firstChild);
      App.editing = true;
      Dom.inline(hold, '', function (v) {
        App.editing = false;
        var i = v == null ? -1 : v.indexOf('=');
        var k = (i < 0 ? v || '' : v.slice(0, i)).trim();
        if (!k) { App.refresh(); return; }
        var val = i < 0 ? '' : v.slice(i + 1);
        App.after(App.view === 'cookies'
          ? call('Storage.setCookie', { name: k, value: val.trim(), path: '/', hostOnly: true })
          : call('Storage.edit', { area: App.view, op: 'set', key: k, value: val }));
      });
      var inp = line.querySelector('input');
      inp.placeholder = App.view === 'cookies' ? 'nome=valor' : 'chave=valor';
      inp.style.width = '280px';
    },
    remove: function () {
      var s = App.sel;
      if (!s) return;
      App.after(App.view === 'cookies'
        ? call('Storage.deleteCookie', { name: s.name, domain: s.domain, path: s.path })
        : call('Storage.edit', { area: App.view, op: 'remove', key: s[0] }));
    },
    clear: function () {
      if (!App.list || !App.list.length) return;
      var r = $('app-clear').getBoundingClientRect();
      var what = App.view === 'cookies' ? 'Apagar os cookies deste site' : 'Apagar todas as chaves';
      DevUi.menu(r.left, r.bottom + 4, [{ label: what + ' (' + App.list.length + ')', fn: function () {
        App.after(App.view === 'cookies' ? call('Storage.clearCookies') : call('Storage.edit', { area: App.view, op: 'clear' }));
      } }]);
    },
    idb: function (b, r) {
      var dbs = r.indexedDB || [];
      if (!dbs.length) { b.appendChild(el('div', 'empty', 'Nenhum banco IndexedDB nesta origem.')); return; }
      each(dbs, function (db) {
        var c = el('div', 'card2');
        c.appendChild(el('h3', '', db.name + '  ·  versão ' + db.version));
        each(db.stores, function (s) {
          c.appendChild(el('div', 'sec', s.name + ' (' + s.count + ' registros' + (s.indexes.length ? ', índices: ' + s.indexes.join(', ') : '') + ')'));
          App.table(c, [['Chave', 3], ['Tamanho do valor', 1]], s.records.map(function (x) { return [x[0], fmtBytes(x[1])]; }));
        });
        b.appendChild(c);
      });
      b.appendChild(el('div', 'empty', 'Só leitura. Os valores estão serializados pela página e aparecem pelo tamanho.'));
    },
    cache: function (b, r) {
      var cs = r.caches || [];
      if (!cs.length) { b.appendChild(el('div', 'empty', 'Nenhum cache (Cache Storage) nesta origem.')); return; }
      each(cs, function (c) {
        var card = el('div', 'card2');
        card.appendChild(el('h3', '', c.name + ' (' + c.entries.length + ')'));
        App.table(card, [['URL', 6], ['Método', 1], ['Estado', 1], ['Tipo', 2], ['Tamanho', 1]], c.entries.map(function (e) {
          return [e.url, e.method, String(e.status), e.mime || e.type, fmtBytes(e.size)];
        }));
        b.appendChild(card);
      });
    },
    sw: function (b, r) {
      var list = r.serviceWorkers || [];
      if (!list.length) { b.appendChild(el('div', 'empty', 'Nenhum Service Worker registrado nesta origem.')); return; }
      each(list, function (s) {
        var c = el('div', 'card2');
        c.appendChild(el('h3', '', s.scope));
        each(['active', 'waiting', 'installing'], function (k) {
          var v = s[k];
          if (!v) return;
          var row = el('div', 'kv');
          row.appendChild(el('span', 'k', { active: 'Ativo', waiting: 'Esperando', installing: 'Instalando' }[k]));
          row.appendChild(el('span', 'v mono', v.url + '  (' + v.state + ')'));
          c.appendChild(row);
        });
        var run = el('div', 'kv');
        run.appendChild(el('span', 'k', 'Rodando'));
        run.appendChild(el('span', 'v', s.running ? 'sim' : 'não'));
        c.appendChild(run);
        b.appendChild(c);
      });
    }
  };
  each(document.querySelectorAll('#app-nav .it'), function (it) {
    it.addEventListener('click', function () {
      App.view = it.getAttribute('data-a');
      each(document.querySelectorAll('#app-nav .it'), function (x) { x.className = 'it' + (x === it ? ' on' : ''); });
      App.refresh();
    });
  });
  $('app-refresh').addEventListener('click', App.refresh);
  $('app-add').addEventListener('click', App.add);
  $('app-del').addEventListener('click', App.remove);
  $('app-clear').addEventListener('click', App.clear);
  $('app-q').addEventListener('input', App.refresh);

  // ------------------------------------------------------------ Desempenho
  var Perf = {
    last: null,
    hist: [],
    timer: 0,
    tick: function () {
      call('Perf.get').then(function (p) {
        var now = Date.now();
        if (Perf.last) {
          var dt = Math.max(0.2, (now - Perf.last.at) / 1000);
          var d = function (k) { return Math.max(0, (p[k] - Perf.last.p[k]) / dt); };
          Perf.hist.push({ fps: d('frames'), js: d('jsMs'), style: d('styleMs'), layout: d('layoutMs'), paint: d('rasterMs') });
          if (Perf.hist.length > 60) Perf.hist.shift();
        }
        Perf.last = { p: p, at: now };
        Perf.render(p);
      }, function () {});
    },
    render: function (p) {
      var h = Perf.hist;
      var cur = h[h.length - 1] || { fps: 0, js: 0, style: 0, layout: 0, paint: 0 };
      var box = $('stats');
      clear(box);
      function stat(label, value, unit, key, color) {
        var s = el('div', 'stat');
        var l = el('div', 'lbl');
        var dot = el('i', 'dot');
        dot.style.background = color;
        l.appendChild(dot);
        l.appendChild(document.createTextNode(label));
        s.appendChild(l);
        var n = el('div', 'num', value);
        n.appendChild(el('small', '', unit));
        s.appendChild(n);
        if (key) {
          var sp = el('div', 'spark');
          var max = 1;
          each(h, function (x) { max = Math.max(max, x[key]); });
          each(h, function (x) {
            var bar = el('i');
            bar.style.height = Math.max(1, (x[key] / max) * 30) + 'px';
            bar.style.background = color;
            sp.appendChild(bar);
          });
          s.appendChild(sp);
        }
        box.appendChild(s);
      }
      stat('Quadros', Math.round(cur.fps), '/s', 'fps', '#5fb3b3');
      stat('JavaScript', Math.round(cur.js), 'ms/s', 'js', '#e9c46a');
      stat('Estilo', Math.round(cur.style), 'ms/s', 'style', '#a58cf6');
      stat('Layout', Math.round(cur.layout), 'ms/s', 'layout', '#6fa8dc');
      stat('Pintura', Math.round(cur.paint), 'ms/s', 'paint', '#93c47d');
      stat('Nós do DOM', p.nodes, '', null, '#c586c0');
      stat('Layouts', p.layouts, 'total', null, '#6fa8dc');
      stat('Coleta de lixo', Math.round(p.gcMs), 'ms · ' + p.gcCount + '×', null, '#e5534b');
      stat('Primeiro quadro', p.firstFrame >= 0 ? Math.round(p.firstFrame) : '—', 'ms', null, '#9ad0f5');
      stat('Carregada', p.loaded >= 0 ? Math.round(p.loaded) : '—', 'ms', null, '#9ad0f5');
      var bars = $('bars');
      clear(bars);
      var max = 50;
      each(h, function (x) { max = Math.max(max, x.js + x.style + x.layout + x.paint); });
      each(h, function (x) {
        var col = el('div', 'col');
        each([['js', '#e9c46a'], ['style', '#a58cf6'], ['layout', '#6fa8dc'], ['paint', '#93c47d']], function (k) {
          var seg = el('i');
          seg.style.height = (x[k[0]] / max) * 120 + 'px';
          seg.style.background = k[1];
          col.appendChild(seg);
        });
        bars.appendChild(col);
      });
    },
    loop: function () {
      clearTimeout(Perf.timer);
      Perf.timer = setTimeout(function () {
        Perf.tick();
        Perf.loop();
      }, 1000);
    }
  };

  // ------------------------------------------------------------ Fontes
  var Src = DevSources({ $: $, el: el, call: call, clear: clear, each: each, shortUrl: shortUrl,
    value: Con.value, showPanel: showPanel });

  // ------------------------------------------------------------ eventos
  R.onDevtools(function (event, data) {
    if (event === 'Console.messages') Con.add(data);
    else if (event === 'DOM.changed') Dom.reloadSoon();
    else if (event === 'Device.changed') Screen.show(data);
    else if (event === 'Debugger.paused') Src.paused(data);
    else if (event === 'Debugger.resumed') Src.resumed();
    else if (event === 'Overlay.picked') {
      setPicking(false);
      Dom.picking = false;
      $('pick').className = 'ib';
      if (data && data.id >= 0) {
        showPanel('el');
        Dom.reveal(data.path);
      }
    } else if (event === 'Page.loaded') {
      Dom.laid = {};
      Dom.open = {};
      Dom.selected = null;
      Con.clear(true);
      Con.add([{ level: 'info', kind: 'note', text: 'Navegou para ' + data.url, args: [{ t: 'string', d: 'Navegou para ' + data.url }] }]);
      call('Console.getMessages').then(function (list) { Con.add(list); });
      Dom.load();
      Src.pageLoaded();
      if (state.panel === 'net') Net.refresh();
      if (state.panel === 'app') App.refresh();
    }
  });

  document.addEventListener('keydown', function (e) {
    if (e.key === 'C' && e.ctrlKey && e.shiftKey) { e.preventDefault(); setPicking(!Dom.picking); }
    if (e.key === 'Escape' && Dom.picking) setPicking(false);
    if (e.key === 'M' && e.ctrlKey && e.shiftKey) { e.preventDefault(); Screen.toggle(); }
    if (e.key.toLowerCase() === 'f' && e.ctrlKey && !e.shiftKey) {
      e.preventDefault();
      if (state.panel === 'el') Dom.openFind();
      else if (state.panel === 'src') Src.openFind();
      else {
        var q = { con: 'con-filter', net: 'net-filter', app: 'app-q' }[state.panel];
        if (q) $(q).focus();
      }
    }
    if (/^F(8|10|11)$/.test(e.key) && Src.key(e.key, e.shiftKey)) e.preventDefault();
    if (e.key === 'Delete' && state.panel === 'app' && !App.editing && document.activeElement !== $('app-q')) App.remove();
  });

  R.subscribe(function (settings, theme) { applyTheme(settings, theme); });

  // Começo: estado, documento, console guardado e o elemento já escolhido
  // ("Inspecionar" do menu de contexto).
  R.ready(function () {
    call('CSS.properties').then(function (list) { CSS_NAMES = list; }, function () {});
    layoutTabs();
    call('Device.get').then(Screen.show, function () {});
    Dom.load().then(function () {
      return call('DOM.getSelected');
    }).then(function (sel) {
      if (sel && sel.path) Dom.reveal(sel.path);
    }, function (e) {
      var box = $('tree');
      clear(box);
      box.appendChild(el('div', 'empty', String(e.message || e)));
    });
    call('Console.getMessages').then(function (list) { Con.add(list); }, function () {});
    Net.loop();
    Perf.loop();
    // `about:devtools#con` abre no console; `#el@x,y` escolhe o elemento no
    // ponto; `#con!expr` avalia uma expressão (capturas e testes).
    var h = location.hash.slice(1).replace(/(%[0-9a-fA-F]{2})+/g, function (m) {
      try { return decodeURIComponent(m); } catch (e) { return m; }
    });
    if (h) {
      var bang = h.indexOf('!');
      var at = h.indexOf('@');
      var head = h.split(/[!@]/)[0].split(':');
      var name = head[0], sub = head[1];
      if (sub && name === 'app') {
        each(document.querySelectorAll('#app-nav .it'), function (it) {
          if (it.getAttribute('data-a') === sub) it.click();
        });
      }
      if (sub && name === 'el') {
        each(document.querySelectorAll('.side-wrap .chip[data-s]'), function (c) {
          if (c.getAttribute('data-s') === sub) c.click();
        });
      }
      if (/^(el|con|src|net|app|perf)$/.test(name)) showPanel(name);
      if (at > 0) {
        var xy = h.slice(at + 1).split(/[!,]/);
        setTimeout(function () { call('Overlay.pickAt', { x: +xy[0], y: +xy[1] }); }, 1500);
      }
      if (bang > 0) {
        var exprs = h.slice(bang + 1).split(';;');
        setTimeout(function next() {
          if (exprs.length) Con.run(exprs.shift()).then(function () { setTimeout(next, 150); });
          else if (state.panel === 'app') setTimeout(App.refresh, 600);
        }, 1500);
      }
    }
  });
})();
