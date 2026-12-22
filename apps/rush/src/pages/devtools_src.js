// Aba "Fontes": lista de scripts e folhas, visor de código (só as linhas à
// vista existem no documento) e o painel do depurador.
function DevSources(P) {
  'use strict';
  var $ = P.$, el = P.el, call = P.call, clear = P.clear, each = P.each;
  var LH = 17;
  // Linhas maiores que isto (arquivos minificados) são quebradas em trechos.
  var LONG = 600, PIECE = 160;

  var files = [];
  var cur = null;          // arquivo aberto: { key, name, kind, id|node, debug }
  var rows = [];           // [linha, início, fim] de cada linha mostrada
  var text = '';
  var starts = [];         // estado do realce no começo de cada linha mostrada
  var can = null;          // linhas em que dá para parar
  var points = {};         // nome do script -> { linha: condição }
  var pauseOn = 'never';
  var enabled = false;
  var stop = null;         // pausa atual (Debugger.paused)
  var goLine = 0;          // linha para onde a vista pulou
  var hits = [], hitAt = -1, query = '';
  var want = null;         // arquivo a abrir quando a lista chegar
  var shownOnce = false;
  var api = { frame: 0 };

  function fail(e) { note(String((e && e.message) || e)); }
  function note(msg, button, fn) {
    var n = $('src-note');
    clear(n);
    n.className = 'note src-note' + (msg ? ' on' : '');
    if (!msg) return;
    n.appendChild(document.createTextNode(msg));
    if (button) {
      var b = el('span', 'chip', button);
      b.addEventListener('click', fn);
      n.appendChild(b);
    }
  }

  // ------------------------------------------------------------ arquivos
  var pageUrl = '';
  function label(name) {
    if (name === pageUrl) return 'módulo da página';
    var m = /#(inline|style)-(\d+)$/.exec(name);
    if (m) return (m[1] === 'inline' ? 'script da página ' : 'estilo da página ') + m[2];
    return P.shortUrl(name.split('?')[0]);
  }
  function dir(name) {
    if (/^data:/.test(name)) return 'data:';
    var base = name.split(/[?#]/)[0];
    return base.slice(0, base.lastIndexOf('/') + 1) || base;
  }

  function refresh() {
    return call('Sources.list').then(function (r) {
      var by = {};
      var out = [];
      if (r.page) pageUrl = r.page;
      // O mesmo endereço carregado de novo: vale o último.
      each(r.scripts, function (s) {
        var f = { key: 'j' + s.name, name: s.name, kind: 'js', id: s.id, debug: s.debug, size: s.size };
        if (by[f.key]) { by[f.key].id = f.id; by[f.key].debug = f.debug; by[f.key].size = f.size; return; }
        by[f.key] = f;
        out.push(f);
      });
      if (r.sheets) {
        each(r.sheets, function (s) {
          var f = { key: 'c' + s.name, name: s.name, kind: 'css', node: s.node };
          if (!by[f.key]) { by[f.key] = f; out.push(f); }
        });
      } else {
        each(files, function (f) { if (f.kind === 'css') out.push(f); });
      }
      files = out;
      drawList();
      if (cur && by[cur.key]) {
        var changed = cur.kind === 'js' && by[cur.key].id !== cur.id;
        if (changed) load(by[cur.key], 0, true);
        else cur = by[cur.key];
      }
      if (want) {
        var w = want;
        want = null;
        api.open(w.name, w.line);
      }
      warn();
    }, fail);
  }

  function drawList() {
    var box = $('src-items');
    var q = $('src-filter').value.toLowerCase();
    clear(box);
    var groups = {}, order = [];
    each(files, function (f) {
      if (q && f.name.toLowerCase().indexOf(q) < 0) return;
      var d = dir(f.name);
      if (!groups[d]) { groups[d] = []; order.push(d); }
      groups[d].push(f);
    });
    each(order, function (d) {
      var h = el('div', 'dir', d);
      h.title = d;
      box.appendChild(h);
      each(groups[d], function (f) {
        var it = el('div', 'it' + (cur && cur.key === f.key ? ' on' : ''));
        it.appendChild(el('b', f.kind, f.kind === 'js' ? 'JS' : 'CSS'));
        it.appendChild(el('span', '', label(f.name)));
        it.title = f.name;
        it.addEventListener('click', function () {
          $('src-list').classList.remove('on');
          load(f, 0);
        });
        box.appendChild(it);
      });
    });
    if (!order.length) box.appendChild(el('div', 'empty', files.length ? 'Nada com esse nome.' : 'A página não tem scripts nem folhas.'));
  }

  function load(f, line, keep) {
    var same = cur && cur.key === f.key && !keep && text;
    cur = f;
    drawList();
    $('src-name').textContent = label(f.name);
    $('src-name').title = f.name;
    if (same) { if (line) jump(line); draw(true); return Promise.resolve(); }
    var top = keep ? $('src-scroll').scrollTop : 0;
    var p = f.kind === 'js' ? call('Sources.script', { id: f.id }) : call('Sources.sheet', { node: f.node });
    return p.then(function (t) {
      if (cur !== f) return;
      setText(t);
      $('src-scroll').scrollTop = top;
      if (line) jump(line);
      draw(true);
      lines();
      warn();
      if (query) search(query, false);
    }, function (e) {
      if (cur !== f) return;
      setText('');
      $('src-empty').style.display = '';
      $('src-empty').textContent = String(e.message || e);
      draw(true);
    });
  }

  function setText(t) {
    text = t;
    rows = [];
    starts = [0];
    can = null;
    hits = []; hitAt = -1;
    goLine = 0;
    var line = 1, i = 0, longest = 0;
    while (i <= text.length) {
      var e = text.indexOf('\n', i);
      if (e < 0) e = text.length;
      var end = e > i && text.charCodeAt(e - 1) === 13 ? e - 1 : e;
      if (end - i <= LONG) {
        rows.push([line, i, end]);
        longest = Math.max(longest, end - i);
      } else {
        var a = i;
        while (a < end) {
          var b = a + PIECE;
          if (b >= end) b = end;
          else {
            while (b < end && b < a + PIECE * 2 && ';{},'.indexOf(text[b - 1]) < 0) b++;
          }
          rows.push([line, a, b]);
          longest = Math.max(longest, b - a);
          a = b;
        }
      }
      i = e + 1;
      line++;
    }
    $('src-empty').style.display = 'none';
    $('src-pad').style.height = rows.length * LH + 'px';
    $('src-pad').style.width = Math.ceil(longest * 6.65 + 24) + 'px';
    var gut = Math.max(40, String(line).length * 7 + 18) + 'px';
    $('src-gut').style.width = gut;
    $('src-scroll').style.left = gut;
  }

  // Linhas que podem parar (o agente compila o arquivo uma vez para isso).
  function lines() {
    if (!enabled || !cur || cur.kind !== 'js') return;
    var f = cur;
    call('Debugger.lines', { script: f.name }).then(function (l) {
      if (cur !== f) return;
      can = {};
      can.list = l;
      each(l, function (n) { can[n] = true; });
      draw(true);
    }, function () {});
  }

  // ------------------------------------------------------------ realce
  var KW = {};
  each(('async await break case catch class const continue debugger default delete do else export extends false finally ' +
    'for from function get if import in instanceof let new null of return set static super switch this throw true try ' +
    'typeof undefined var void while with yield').split(' '), function (k) { KW[k] = true; });
  var JS = /\/\/.*|\/\*|`|"(?:[^"\\]|\\.)*"?|'(?:[^'\\]|\\.)*'?|(?:0[xob][\da-f_]+|\d[\d_]*(?:\.\d*)?(?:e[+-]?\d+)?)n?|[\w$#\u00c0-\uffff]+|[^\s]/gi;
  var CSS = /\/\*|"(?:[^"\\]|\\.)*"?|'(?:[^'\\]|\\.)*'?|#[\da-f]{3,8}\b|-?\d*\.?\d+(?:%|[a-z]+)?|@[\w-]+|--?[\w-]+|[\w-]+|[^\s]/gi;
  var REGEX = /\/(?:[^\/\\\[]|\\.|\[(?:[^\]\\]|\\.)*\])+\/[a-z]*/y;

  // Devolve [[classe, início, fim]] e deixa em `scan.end` o estado seguinte:
  // 0 código, 1 comentário, 2 modelo (`...`).
  function scan(s, st, css) {
    var out = [], i = 0, prev = '';
    while (i < s.length) {
      if (st === 1) {
        var e = s.indexOf('*/', i);
        var to = e < 0 ? s.length : e + 2;
        out.push(['k-com', i, to]);
        i = to;
        if (e >= 0) st = 0;
        continue;
      }
      if (st === 2) {
        var j = i;
        while (j < s.length && s[j] !== '`') j += s[j] === '\\' ? 2 : 1;
        j = Math.min(s.length, j + 1);
        out.push(['k-str', i, j]);
        if (s[j - 1] === '`' && j > i) st = 0;
        i = j;
        prev = 'x';
        continue;
      }
      var re = css ? CSS : JS;
      re.lastIndex = i;
      var m = re.exec(s);
      if (!m) break;
      var t = m[0], a = m.index, b = a + t.length, c = '';
      if (t === '/*') { st = 1; i = a; out.push(['k-com', a, b]); i = b; continue; }
      if (t === '`' && !css) { out.push(['k-str', a, b]); st = 2; i = b; continue; }
      if (t[0] === '"' || t[0] === "'") c = 'k-str';
      else if (css) {
        if (t[0] === '@') c = 'k-kw';
        else if (/^[#\d.-]/.test(t) && /\d/.test(t) && !/^--/.test(t)) c = 'k-num';
        else if (/^[\w-]/.test(t) && /^\s*:/.test(s.slice(b)) && !/^\s*:[\w-]*[^;]*\{/.test(s.slice(b))) c = 'k-prop';
      } else if (t.slice(0, 2) === '//') c = 'k-com';
      else if (/^\d/.test(t)) c = 'k-num';
      else if (/^[\w$#\u00c0-\uffff]/.test(t)) {
        if (KW.hasOwnProperty(t) && prev !== '.') c = 'k-kw';
        else if (s[b] === '(') c = 'k-fn';
      } else if (t === '/' && (!prev || /^[(,=:\[!&|?{};+\-*%<>~^]$/.test(prev) || prev === 'return' || prev === 'typeof')) {
        REGEX.lastIndex = a;
        var r = REGEX.exec(s);
        if (r) { b = a + r[0].length; c = 'k-re'; t = 'x'; }
      }
      if (c) out.push([c, a, b]);
      prev = t;
      i = b;
    }
    scan.end = st;
    return out;
  }

  function startOf(i) {
    // Salto grande num arquivo enorme: recomeça perto, sem ler tudo.
    if (i - starts.length > 4000) {
      var from = i - 300;
      for (var k = starts.length; k <= from; k++) starts[k] = 0;
    }
    while (starts.length <= i) {
      var n = starts.length - 1, r = rows[n];
      scan(text.slice(r[1], r[2]), starts[n], cur.kind === 'css');
      starts.push(scan.end);
    }
    return starts[i];
  }

  // ------------------------------------------------------------ visor
  var drawn = '';
  function draw(force) {
    var sc = $('src-scroll');
    var top = sc.scrollTop, h = sc.clientHeight || 400;
    var a = Math.max(0, Math.floor(top / LH) - 12);
    var b = Math.min(rows.length, Math.ceil((top + h) / LH) + 12);
    $('src-gut-in').style.top = -top + 'px';
    if (!force && drawn === a + ',' + b) return;
    drawn = a + ',' + b;
    var win = $('src-win'), gut = $('src-gut-in');
    clear(win);
    clear(gut);
    if (!cur || !rows.length) return;
    win.style.top = a * LH + 'px';
    var pad = el('div');
    pad.style.height = a * LH + 'px';
    gut.appendChild(pad);
    var bps = points[cur.name] || {};
    var at = stopRow();
    for (var i = a; i < b; i++) {
      var r = rows[i], first = i === 0 || rows[i - 1][0] !== r[0];
      var n = el('div', 'ln', first ? r[0] : '·');
      if (cur.kind === 'js') {
        if (!can || can[r[0]]) n.className += ' can';
        if (first && bps[r[0]] !== undefined) n.className += ' bp' + (bps[r[0]] ? ' cond' : '') + (enabled ? '' : ' off');
        if (bps[r[0]]) n.title = 'Para se: ' + bps[r[0]];
        n.setAttribute('data-l', String(r[0]));
      }
      gut.appendChild(n);
      win.appendChild(line(i, at));
    }
  }

  function line(i, at) {
    var r = rows[i];
    var s = text.slice(r[1], r[2]);
    var d = el('div', 'cl' + (i === at ? ' at' : r[0] === goLine ? ' go' : ''));
    var toks = scan(s, startOf(i), cur.kind === 'css');
    // Achados da busca cortam os trechos coloridos.
    var marks = [];
    for (var h = lower(r[1]); h < hits.length && hits[h] < r[2]; h++) {
      marks.push([hits[h] - r[1], hits[h] - r[1] + query.length, h === hitAt]);
    }
    var p = 0;
    function put(cls, a, b) {
      while (a < b) {
        var m = null;
        for (var k = 0; k < marks.length; k++) if (marks[k][1] > a && marks[k][0] < b) { m = marks[k]; break; }
        var to = m ? (m[0] > a ? m[0] : Math.min(b, m[1])) : b;
        var c = (cls || '') + (m && m[0] <= a ? ' hit' + (m[2] ? ' now' : '') : '');
        var t = s.slice(a, to);
        d.appendChild(c ? el('span', c, t) : document.createTextNode(t));
        a = to;
      }
    }
    each(toks, function (t) {
      if (t[1] > p) put('', p, t[1]);
      put(t[0], t[1], t[2]);
      p = t[2];
    });
    if (p < s.length) put('', p, s.length);
    return d;
  }

  function lower(pos) {
    var a = 0, b = hits.length;
    while (a < b) { var m = (a + b) >> 1; if (hits[m] < pos) a = m + 1; else b = m; }
    return a;
  }
  // Linha mostrada que contém uma posição do texto.
  function rowAt(pos) {
    var a = 0, b = rows.length - 1;
    while (a < b) { var m = (a + b + 1) >> 1; if (rows[m][1] <= pos) a = m; else b = m - 1; }
    return a;
  }
  function rowOfLine(n) {
    var a = 0, b = rows.length;
    while (a < b) { var m = (a + b) >> 1; if (rows[m][0] < n) a = m + 1; else b = m; }
    return Math.min(a, rows.length - 1);
  }
  function stopRow() {
    var f = stop && stop.frames[api.frame];
    if (!f || !cur || f.script !== cur.name || !rows.length) return -1;
    var r = rowOfLine(f.line);
    return rowAt(rows[r][1] + Math.max(0, f.col - 1));
  }
  function reveal(i) {
    var sc = $('src-scroll'), y = i * LH, h = sc.clientHeight;
    if (y < sc.scrollTop + LH || y > sc.scrollTop + h - LH * 3) sc.scrollTop = Math.max(0, y - Math.floor(h / 3));
  }
  function jump(n) {
    goLine = n;
    if (rows.length) reveal(rowOfLine(n));
  }

  // ------------------------------------------------------------ busca
  function search(q, go) {
    query = q;
    hits = [];
    hitAt = -1;
    var m = /^:(\d+)$/.exec(q);
    if (m) {
      query = '';
      if (go !== false) jump(+m[1]);
    } else if (q) {
      var hay = text.toLowerCase(), nd = q.toLowerCase(), i = -1;
      while ((i = hay.indexOf(nd, i + 1)) >= 0 && hits.length < 20000) hits.push(i);
      if (hits.length && go !== false) {
        hitAt = lower((rows[Math.floor($('src-scroll').scrollTop / LH)] || [0, 0])[1]) % hits.length;
        reveal(rowAt(hits[hitAt]));
      }
    }
    count();
    draw(true);
  }
  function step(d) {
    if (!hits.length) return;
    hitAt = (hitAt + d + hits.length) % hits.length;
    reveal(rowAt(hits[hitAt]));
    count();
    draw(true);
  }
  function count() {
    $('src-n').textContent = !query ? '' : hits.length ? (hitAt + 1) + ' de ' + hits.length : 'Nada';
  }
  function closeFind() {
    $('src-find').classList.remove('on');
    search('');
    $('src-scroll').focus();
  }

  // ------------------------------------------------------------ depurador
  function configure() {
    var list = [];
    for (var s in points) for (var l in points[s]) list.push({ script: s, line: +l, condition: points[s][l] });
    $('dbg-on').className = 'check' + (enabled ? ' on' : '');
    buttons();
    drawDbg();
    draw(true);
    return call('Debugger.configure', { on: enabled, pauseOn: pauseOn, breakpoints: list }).then(refresh, fail);
  }
  function enable(on) {
    if (enabled === on) return;
    enabled = on;
    configure().then(function () { if (on) lines(); });
  }
  // O que já rodou sem o depurador não para: é preciso recarregar.
  function warn() {
    var old = enabled && files.some(function (f) { return f.kind === 'js' && !f.debug; });
    if (old) {
      note('O depurador vale para scripts carregados depois de ligá-lo.', 'Recarregar', function () { call('Pane.reload'); });
    } else note('');
  }

  function toggle(n) {
    if (!cur || cur.kind !== 'js') return;
    var p = points[cur.name] || (points[cur.name] = {});
    if (p[n] !== undefined) delete p[n];
    else p[snap(n)] = '';
    changed();
  }
  // Numa linha sem código, o ponto vai para a próxima que tem.
  function snap(n) {
    if (!can) return n;
    for (var i = 0; i < can.list.length; i++) if (can.list[i] >= n) return can.list[i];
    return n;
  }
  function changed() {
    var had = enabled;
    enabled = true;
    configure().then(function () { if (!had) lines(); });
  }

  var condLine = 0;
  function askCond(n) {
    condLine = snap(n);
    $('src-cond').classList.add('on');
    var i = $('src-cond-in');
    i.value = (points[cur.name] || {})[condLine] || '';
    i.focus();
  }
  $('src-cond-in').addEventListener('keydown', function (e) {
    if (e.key === 'Enter') {
      (points[cur.name] || (points[cur.name] = {}))[condLine] = e.target.value.trim();
      changed();
    } else if (e.key !== 'Escape') return;
    e.stopPropagation();
    $('src-cond').classList.remove('on');
    $('src-scroll').focus();
  });

  var NS = 'http://www.w3.org/2000/svg';
  function icon(d) {
    var s = document.createElementNS(NS, 'svg');
    s.setAttribute('class', 'i');
    s.setAttribute('viewBox', '0 0 24 24');
    s.setAttribute('fill', 'none');
    s.setAttribute('stroke', 'currentColor');
    s.setAttribute('stroke-width', '1.7');
    s.setAttribute('stroke-linejoin', 'round');
    s.setAttribute('stroke-linecap', 'round');
    var p = document.createElementNS(NS, 'path');
    p.setAttribute('fill', 'none');
    p.setAttribute('d', d);
    s.appendChild(p);
    return s;
  }
  function buttons() {
    var b = $('dbg-run');
    clear(b);
    b.appendChild(icon(stop ? 'M8 5l11 7-11 7z' : 'M8.5 5v14M15.5 5v14'));
    b.title = stop ? 'Continuar (F8)' : 'Parar no próximo comando (F8)';
    b.className = 'ib' + (stop ? ' on' : enabled ? '' : ' off');
    each(['dbg-over', 'dbg-into', 'dbg-out'], function (id) { $(id).className = 'ib' + (stop ? '' : ' off'); });
  }
  function resume(how) { if (stop) call('Debugger.resume', { how: how }); }
  function runOrPause() {
    if (stop) resume('');
    else if (enabled) call('Debugger.pause').then(function () { note('Vai parar no próximo comando que a página rodar.'); }, fail);
    else enable(true);
  }

  var WHY = { breakpoint: 'Parada num ponto de parada', statement: 'Parada em debugger;', step: 'Passo a passo',
    exception: 'Parada numa exceção', request: 'Pausa pedida' };
  var KINDS = { local: 'Local', block: 'Bloco', closure: 'Função externa', module: 'Módulo', script: 'Script', global: 'Global' };
  var EXC = { never: 'nunca', uncaught: 'não tratadas', all: 'todas' };

  function drawDbg() {
    var box = $('src-dbg');
    clear(box);
    var any = enabled || stop;
    $('src-dbg').parentNode.className = 'src-dbg' + (any ? ' on' : '');
    if (!any) return;
    if (stop) {
      var w = el('div', 'why', WHY[stop.reason] || 'Parada');
      if (stop.value) { w.appendChild(document.createTextNode(': ')); w.appendChild(P.value(stop.value, true)); }
      box.appendChild(w);
      box.appendChild(el('div', 'h', 'Escopos'));
      var sc = el('div', 'mono');
      sc.id = 'src-scopes';
      box.appendChild(sc);
      box.appendChild(el('div', 'h', 'Pilha'));
      each(stop.frames, function (f, i) {
        // O miolo do navegador não interessa a quem depura a página.
        if (/^rush:/.test(f.script)) return;
        var r = el('div', 'fr mono' + (i === api.frame ? ' on' : ''));
        r.appendChild(el('span', '', f.fn === null ? '(topo do script)' : f.fn || '(anônima)'));
        r.appendChild(el('span', 'dim', label(f.script) + ':' + f.line));
        r.addEventListener('click', function () { select(i); });
        box.appendChild(r);
      });
    }
    var h = el('div', 'h', 'Parar em exceções: ');
    var c = el('span', 'chip', EXC[pauseOn]);
    c.addEventListener('click', function (e) {
      DevUi.menu(e.clientX, e.clientY, ['never', 'uncaught', 'all'].map(function (k) {
        return { label: EXC[k][0].toUpperCase() + EXC[k].slice(1), on: pauseOn === k, fn: function () { pauseOn = k; configure(); } };
      }));
    });
    h.appendChild(c);
    box.appendChild(h);
    box.appendChild(el('div', 'h', 'Pontos de parada'));
    var none = true;
    each(Object.keys(points), function (s) {
      each(Object.keys(points[s]), function (l) {
        none = false;
        var r = el('div', 'fr mono');
        r.appendChild(el('span', '', label(s) + ':' + l + (points[s][l] ? '  se ' + points[s][l] : '')));
        var x = el('span', 'dim', 'remover');
        x.addEventListener('click', function (e) { e.stopPropagation(); delete points[s][l]; configure(); });
        r.appendChild(x);
        r.addEventListener('click', function () { api.open(s, +l); });
        box.appendChild(r);
      });
    });
    if (none) box.appendChild(el('div', 'empty', 'Clique no número de uma linha para parar nela.'));
  }

  function select(i) {
    api.frame = i;
    var f = stop.frames[i];
    drawDbg();
    api.open(f.script, f.line);
    scopes();
  }

  var closed = { closure: true, module: true, script: true, global: true };
  function scopes() {
    var at = stop, i = api.frame;
    if (!at) return;
    call('Debugger.scopes', { frame: i }).then(function (list) {
      var box = $('src-scopes');
      if (stop !== at || api.frame !== i || !box || !list) return;
      clear(box);
      if (!at.frames[i].live) box.appendChild(el('div', 'empty', 'Função carregada antes do depurador: as variáveis não aparecem.'));
      each(list, function (s) {
        var body = el('div');
        if (s.kind !== 'this') {
          var h = el('div', 'sc', (closed[s.kind] ? '▶ ' : '▼ ') + KINDS[s.kind]);
          body.style.display = closed[s.kind] ? 'none' : '';
          h.addEventListener('click', function () {
            var open = body.style.display === 'none';
            body.style.display = open ? '' : 'none';
            closed[s.kind] = !open;
            h.textContent = (open ? '▼ ' : '▶ ') + KINDS[s.kind];
          });
          box.appendChild(h);
        }
        each(s.vars, function (v) { body.appendChild(variable(v[0], v[1], s.kind !== 'this' && s.kind !== 'global')); });
        box.appendChild(body);
      });
    }, fail);
  }

  // Dois cliques no valor o trocam (a expressão roda no quadro escolhido).
  function variable(name, v, edit) {
    var r = el('div', 'vr');
    r.appendChild(el('span', 'pn', name));
    r.appendChild(document.createTextNode(': '));
    var val = el('span', 'val');
    val.appendChild(v ? P.value(v, true) : el('span', 'v-null', '(ainda não inicializada)'));
    r.appendChild(val);
    if (edit && v) {
      val.title = 'Dois cliques para mudar';
      val.addEventListener('dblclick', function () {
        var i = el('input', 'edit');
        i.value = v.t === 'string' ? JSON.stringify(v.d) : /^(object|function)$/.test(v.t) && v.st !== 'null' ? '' : v.d;
        clear(val);
        val.appendChild(i);
        i.focus();
        i.select();
        i.addEventListener('keydown', function (e) {
          if (e.key === 'Escape') { e.stopPropagation(); scopes(); }
          if (e.key !== 'Enter' || !i.value.trim()) return;
          call('Runtime.evaluate', { frame: api.frame, expr: name + ' = (' + i.value + ')' }).then(function (x) {
            if (x.exception !== undefined) note(x.text); else warn();
            scopes();
          }, fail);
        });
        i.addEventListener('blur', function () { scopes(); });
      });
    }
    return r;
  }

  // ------------------------------------------------------------ ligações
  $('src-scroll').addEventListener('scroll', function () { draw(false); });
  window.addEventListener('resize', function () { if (cur) draw(true); });
  $('src-gut').addEventListener('click', function (e) {
    var n = +e.target.getAttribute('data-l');
    if (n) toggle(n);
  });
  $('src-gut').addEventListener('wheel', function (e) { $('src-scroll').scrollTop += e.deltaY; });
  $('src-gut').addEventListener('contextmenu', function (e) {
    e.preventDefault();
    var n = +e.target.getAttribute('data-l');
    if (!n) return;
    var p = points[cur.name] || {};
    var has = p[n] !== undefined;
    DevUi.menu(e.clientX, e.clientY, [
      { label: has ? 'Remover ponto de parada' : 'Parar aqui', fn: function () { toggle(n); } },
      { label: has && p[n] ? 'Mudar a condição…' : 'Parar só se…', fn: function () { askCond(n); } }
    ]);
  });
  $('src-files').addEventListener('click', function () { $('src-list').classList.toggle('on'); refresh(); });
  $('src-filter').addEventListener('input', drawList);
  $('dbg-on').addEventListener('click', function () { enable(!enabled); });
  $('dbg-run').addEventListener('click', runOrPause);
  $('dbg-over').addEventListener('click', function () { resume('over'); });
  $('dbg-into').addEventListener('click', function () { resume('into'); });
  $('dbg-out').addEventListener('click', function () { resume('out'); });
  $('src-q').addEventListener('input', function () { search($('src-q').value); });
  $('src-q').addEventListener('keydown', function (e) {
    if (e.key === 'Enter') { e.preventDefault(); step(e.shiftKey ? -1 : 1); }
    if (e.key === 'Escape') { e.stopPropagation(); closeFind(); }
  });
  $('src-prev').addEventListener('click', function () { step(-1); });
  $('src-next').addEventListener('click', function () { step(1); });
  $('src-x').addEventListener('click', closeFind);
  buttons();

  // ------------------------------------------------------------ para fora
  api.show = function () {
    refresh().then(function () {
      if (!cur && !shownOnce && !want) $('src-list').classList.add('on');
      shownOnce = true;
      draw(true);
    });
  };
  // Abre um arquivo pelo endereço (ligações do console e da pilha).
  api.open = function (name, line) {
    var f = null;
    each(files, function (x) { if (x.name === name && (!f || x.kind === 'js')) f = x; });
    if (!f) {
      if (want) return;
      want = { name: name, line: line };
      P.showPanel('src');
      return;
    }
    if (!$('p-src').classList.contains('on')) P.showPanel('src');
    $('src-list').classList.remove('on');
    load(f, line);
  };
  api.openFind = function () {
    $('src-find').classList.add('on');
    $('src-q').focus();
    $('src-q').select();
  };
  api.pageLoaded = function () {
    // A página nova não herda a pausa da anterior.
    if (stop) api.resumed();
    if ($('p-src').classList.contains('on')) {
      refresh().then(lines);
      // Módulos e scripts adiados entram depois do aviso.
      setTimeout(refresh, 1500);
    }
    else if (cur) { cur = null; setText(''); $('src-name').textContent = ''; $('src-empty').style.display = ''; }
  };
  api.paused = function (d) {
    stop = d;
    api.frame = 0;
    goLine = 0;
    buttons();
    drawDbg();
    note('');
    scopes();
    var f = d.frames[0];
    refresh().then(function () { if (stop === d && f) { api.open(f.script, f.line); goLine = 0; draw(true); } });
  };
  api.resumed = function () {
    stop = null;
    api.frame = 0;
    buttons();
    drawDbg();
    draw(true);
  };
  api.key = function (k, shift) {
    if (!stop && k !== 'F8') return false;
    if (k === 'F8') runOrPause();
    else resume(k === 'F10' ? 'over' : shift ? 'out' : 'into');
    return true;
  };
  return api;
}
