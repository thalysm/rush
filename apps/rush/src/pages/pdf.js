// Leitor de PDF: a página que o renderer mostra no lugar do arquivo
// (`renderer/pdf.rs`). `send` leva pedidos à thread do documento; a função
// devolvida recebe as respostas. Do PDF só entram aqui números e texto
// simples (`textContent`), nunca marcação.
(function (send) {
  'use strict';
  var PT = 96 / 72;
  var GAP = 12;
  var MAX_PIXELS = 16e6;
  var TW = 130;
  var STEPS = [0.25, 0.33, 0.5, 0.67, 0.75, 0.9, 1, 1.1, 1.25, 1.5, 1.75, 2, 2.5, 3, 4, 5, 6, 8];

  function $(id) { return document.getElementById(id); }
  function post(m) { send(JSON.stringify(m)); }
  function make(tag, cls, text) {
    var e = document.createElement(tag);
    if (cls) e.className = cls;
    if (text != null) e.textContent = text;
    return e;
  }

  var pages = [];      // [largura, altura] em pontos
  var labels = null;
  var info = null;
  var mode = 'auto';   // 'auto', 'width', 'page' ou o fator do tamanho real
  var k = PT;          // px CSS por ponto
  var rot = 0;
  var pan = 0;
  var tops = [];
  var width = 0;       // da página mais larga, em px
  var mounted = {};    // página -> { el, canvas, txt, scale, rot }
  var texts = {};      // 'página/rotação' -> { runs, links }
  var asked = {};
  var hits = {};       // página -> [[ [x, y, w, h], ... ], ...]
  var hit = null;
  var thumbs = {};
  var thumbTops = [];
  var side = false;
  var current = 0;
  var queued = false;
  var shown = false;
  var wanted = '';
  var name = '';
  var doc = $('doc');
  var list = $('thumbs').firstElementChild;

  function size(i) {
    var p = pages[i];
    return rot % 180 ? [p[1], p[0]] : p;
  }
  function barHeight() { return 46; }
  function viewWidth() { return window.innerWidth - (side ? 196 : 0); }
  function viewHeight() { return window.innerHeight - barHeight(); }

  // ------------------------------------------------------------- medidas

  function pickZoom() {
    var w = 0;
    for (var i = 0; i < pages.length; i++) w = Math.max(w, size(i)[0]);
    var fit = Math.max(0.05, (viewWidth() - 28) / w);
    if (mode === 'width') k = fit;
    else if (mode === 'auto') k = Math.min(fit, PT * 1.25);
    else if (mode === 'page') {
      var s = size(current);
      k = Math.min((viewWidth() - 28) / s[0], (viewHeight() - 2 * GAP) / s[1]);
    } else k = mode * PT;
    k = Math.max(0.05, k);
    width = w * k;
  }

  // Refaz as posições mantendo na tela o ponto do documento que estava no
  // alto dela.
  function layout() {
    if (!pages.length) return;
    var from = null;
    if (tops.length) {
      var y = window.scrollY;
      var i = pageAt(y);
      from = [i, (y - tops[i]) / (size0(i) || 1)];
    }
    pickZoom();
    tops = [];
    heights = [];
    var at = GAP;
    for (var p = 0; p < pages.length; p++) {
      tops.push(at);
      heights.push(size(p)[1] * k);
      at += heights[p] + GAP;
    }
    doc.style.height = at + 'px';
    doc.className = side ? 'side' : '';
    clampPan();
    Object.keys(mounted).forEach(function (p) { place(+p); fill(+p); });
    if (from) window.scrollTo(0, tops[from[0]] + from[1] * heights[from[0]]);
    $('pct').textContent = Math.round(k / PT * 100) + '%';
    $('b-width').className = mode === 'width' ? 'ib on' : 'ib';
    $('b-fit').className = mode === 'page' ? 'ib on' : 'ib';
    update();
  }
  var heights = [];
  function size0(i) { return heights[i]; }

  function pageAt(y) {
    var lo = 0, hi = tops.length - 1;
    while (lo < hi) {
      var m = (lo + hi + 1) >> 1;
      if (tops[m] <= y) lo = m; else hi = m - 1;
    }
    return lo;
  }

  function clampPan() {
    var extra = Math.max(0, width + 28 - viewWidth());
    pan = Math.max(0, Math.min(extra, pan));
    var bar = $('hbar');
    bar.style.display = extra > 0 ? 'block' : 'none';
    if (extra > 0) {
      var w = viewWidth() - 16;
      bar.style.left = (side ? 196 : 0) + 8 + 'px';
      bar.style.width = w + 'px';
      var knob = bar.firstElementChild;
      knob.style.width = w * viewWidth() / (width + 28) + 'px';
      knob.style.left = w * pan / (width + 28) + 'px';
    }
  }

  function left(p) {
    var w = size(p)[0] * k;
    var room = Math.max(viewWidth(), width + 28);
    return (room - w) / 2 - pan;
  }

  function place(p) {
    var s = size(p), e = mounted[p].el.style;
    e.left = left(p) + 'px';
    e.top = tops[p] + 'px';
    e.width = s[0] * k + 'px';
    e.height = s[1] * k + 'px';
  }

  // -------------------------------------------------------------- páginas

  function mount(p) {
    var el = make('div', 'pg');
    var m = { el: el, canvas: make('canvas'), hl: make('div'), txt: make('div', 'txt'), lk: make('div'), key: '' };
    m.canvas.id = 'c' + p;
    m.canvas.width = m.canvas.height = 1;
    el.appendChild(m.canvas);
    el.appendChild(m.hl);
    el.appendChild(m.txt);
    el.appendChild(m.lk);
    mounted[p] = m;
    // Em ordem: a seleção segue a ordem do documento.
    var next = null;
    Object.keys(mounted).forEach(function (q) {
      q = +q;
      if (q > p && (next === null || q < next)) next = q;
    });
    doc.insertBefore(el, next === null ? null : mounted[next].el);
    place(p);
    fill(p);
  }

  // Texto, links e marcas da busca na escala atual.
  function fill(p) {
    var m = mounted[p];
    if (!m) return;
    var t = texts[p + '/' + rot];
    var id = rot + '@' + k;
    if (!t) {
      m.txt.textContent = '';
      m.lk.textContent = '';
      if (!asked[p + '/' + rot]) {
        asked[p + '/' + rot] = true;
        post({ op: 'text', p: p, r: rot });
      }
    } else if (m.filled !== id) {
      m.filled = id;
      var f = document.createDocumentFragment();
      t.runs.forEach(function (r) {
        var s = make('span', '', r[4]);
        s.style.cssText = 'left:' + r[0] * k + 'px;top:' + r[1] * k + 'px;font-size:' + r[2] * k +
          'px;letter-spacing:' + r[3] * k + 'px';
        f.appendChild(s);
      });
      m.txt.textContent = '';
      m.txt.appendChild(f);
      m.lk.textContent = '';
      t.links.forEach(function (l) {
        var a = link(l[4]);
        if (!a) return;
        box(a, l);
        m.lk.appendChild(a);
      });
    }
    mark(p);
  }

  function box(e, r) {
    e.style.cssText = 'left:' + r[0] * k + 'px;top:' + r[1] * k + 'px;width:' + r[2] * k + 'px;height:' + r[3] * k + 'px';
  }

  function link(d) {
    var a = make('a');
    if (d.u != null) {
      var u = /^www\./i.test(d.u) ? 'http://' + d.u : d.u;
      if (!/^(https?|mailto):/i.test(u)) return null;
      a.href = u;
      a.title = u;
    } else {
      a.href = '#page=' + (d.p + 1);
      a.title = 'Página ' + label(d.p);
      a.addEventListener('click', function (e) {
        e.preventDefault();
        go(d.p, d.y);
      });
    }
    return a;
  }

  function mark(p) {
    var m = mounted[p];
    if (!m) return;
    m.hl.textContent = '';
    (hits[p] || []).forEach(function (h, i) {
      h.forEach(function (r) {
        var e = make('i', hit && hit[0] === p && hit[1] === i ? 'now' : '');
        box(e, r);
        m.hl.appendChild(e);
      });
    });
  }

  function label(p) { return labels ? labels[p] : String(p + 1); }

  function go(p, y) {
    p = Math.max(0, Math.min(pages.length - 1, p));
    // `y` vem na página sem rotação extra.
    var dy = y != null && rot === 0 ? Math.max(0, y * k - 8) : -GAP;
    window.scrollTo(0, Math.max(0, tops[p] + dy));
    update();
  }

  // Monta o que está perto da tela e pede os desenhos que faltam.
  function update() {
    queued = false;
    if (!pages.length) return;
    var y = window.scrollY, h = window.innerHeight;
    var first = pageAt(y), last = pageAt(y + h);
    var at = pageAt(y + h * 0.35);
    if (at !== current || !shown) {
      current = at;
      shown = true;
      if (document.activeElement !== $('page')) $('page').value = label(current);
      post({ op: 'at', p: current, r: rot });
      thumbNow();
    }
    var near = [];
    for (var p = first; p <= last; p++) near.push(p);
    if (last + 1 < pages.length) near.push(last + 1);
    if (first > 0) near.push(first - 1);
    near.forEach(function (p) { if (!mounted[p]) mount(p); });
    // Solta as distantes: primeiro os pixels, depois a página.
    var gone = [];
    Object.keys(mounted).forEach(function (p) {
      p = +p;
      var far = Math.min(Math.abs(p - first), Math.abs(p - last));
      if (far > 2 && mounted[p].key) {
        gone.push({ p: p });
        mounted[p].key = '';
      }
      if (far > 12) {
        doc.removeChild(mounted[p].el);
        delete mounted[p];
      }
    });
    var dpr = window.devicePixelRatio || 1;
    var want = [];
    near.forEach(function (p) {
      var s = size(p);
      var scale = Math.min(k * dpr, Math.sqrt(MAX_PIXELS / (s[0] * s[1])));
      if (mounted[p].key !== drawn(scale, rot)) want.push({ p: p, s: scale, r: rot });
    });
    if (side && !$('thumbs').hidden) thumbWants(want, gone, dpr);
    if (gone.length) post({ op: 'drop', list: gone });
    var w = JSON.stringify(want);
    if (w !== wanted) {
      wanted = w;
      post({ op: 'want', list: want });
    }
  }

  // Identidade de um desenho (a escala volta em precisão simples).
  function drawn(s, r) { return Math.round(s * 1000) + '/' + r; }

  function later() {
    if (queued) return;
    queued = true;
    requestAnimationFrame(update);
  }

  // ---------------------------------------------------------- miniaturas

  function thumbLayout() {
    thumbTops = [];
    var at = 6;
    for (var i = 0; i < pages.length; i++) {
      thumbTops.push(at);
      var s = size(i);
      at += Math.min(300, TW * s[1] / s[0]) + 30;
    }
    list.style.height = at + 'px';
    list.textContent = '';
    var gone = Object.keys(thumbs).map(function (p) { return { p: +p, t: true }; });
    if (gone.length) post({ op: 'drop', list: gone });
    thumbs = {};
  }

  function thumbWants(want, gone, dpr) {
    var box = $('thumbs'), y = box.scrollTop, h = viewHeight() - 46;
    for (var i = 0; i < pages.length; i++) {
      if (thumbTops[i] > y + h + 200) break;
      if (thumbTops[i] < y - 500) continue;
      if (!thumbs[i]) thumbs[i] = thumb(i);
      if (!thumbs[i].done) want.push({ p: i, s: TW / size(i)[0] * dpr, r: rot, t: true });
    }
    Object.keys(thumbs).forEach(function (p) {
      var d = thumbTops[p] - y;
      if (d < -3000 || d > h + 3000) {
        gone.push({ p: +p, t: true });
        list.removeChild(thumbs[p].el);
        delete thumbs[p];
      }
    });
  }

  function thumb(i) {
    var s = size(i);
    var el = make('div', i === current ? 'th on' : 'th');
    var c = make('canvas');
    c.id = 't' + i;
    c.width = c.height = 1;
    c.style.height = Math.min(300, TW * s[1] / s[0]) + 'px';
    el.style.top = thumbTops[i] + 'px';
    el.appendChild(c);
    el.appendChild(make('span', '', label(i)));
    el.addEventListener('click', function () { go(i); });
    list.appendChild(el);
    return { el: el, done: false };
  }

  function thumbNow() {
    if (!side || $('thumbs').hidden) return;
    Object.keys(thumbs).forEach(function (p) {
      thumbs[p].el.className = +p === current ? 'th on' : 'th';
    });
    var box = $('thumbs'), t = thumbTops[current];
    var h = viewHeight() - 46;
    if (t < box.scrollTop || t + 180 > box.scrollTop + h) box.scrollTop = Math.max(0, t - h / 2 + 90);
  }

  // ------------------------------------------------------------- controles

  function setSide(on) {
    side = on;
    $('side').className = on ? '' : 'off';
    $('b-side').className = on ? 'ib on' : 'ib';
    if (on && !thumbTops.length) thumbLayout();
    layout();
    thumbNow();
  }

  function zoom(m) {
    mode = m;
    layout();
  }

  function step(up) {
    var z = k / PT, i;
    if (up) {
      for (i = 0; i < STEPS.length; i++) if (STEPS[i] > z + 0.005) return zoom(STEPS[i]);
    } else {
      for (i = STEPS.length - 1; i >= 0; i--) if (STEPS[i] < z - 0.005) return zoom(STEPS[i]);
    }
  }

  function rotate() {
    rot = (rot + 90) % 360;
    Object.keys(mounted).forEach(function (p) { mounted[p].key = ''; mounted[p].filled = ''; });
    // As marcas da busca são da rotação anterior.
    hits = {};
    hit = null;
    if (thumbTops.length) thumbLayout();
    post({ op: 'at', p: current, r: rot });
    layout();
  }

  function gotoText(t) {
    t = t.trim();
    var i = labels ? labels.indexOf(t) : -1;
    if (i < 0) {
      var n = parseInt(t, 10);
      if (!(n >= 1 && n <= pages.length)) {
        $('page').value = label(current);
        return;
      }
      i = n - 1;
    }
    $('page').blur();
    go(i);
    $('page').value = label(i);
  }

  function fromHash() {
    var m = /[#&]page=(\d+)/.exec(location.hash);
    if (m) go(+m[1] - 1);
    else if (/^#./.test(location.hash) && pages.length) {
      var i = labels ? labels.indexOf(decodeURIComponent(location.hash.slice(1))) : -1;
      if (i >= 0) go(i);
    }
  }

  function showInfo() {
    var b = $('info');
    b.hidden = !b.hidden;
    if (b.hidden || !info) return;
    b.textContent = '';
    var date = /^D:(\d{4})(\d\d)?(\d\d)?/.exec(info.created) || [];
    var s = pages[current];
    [
      ['Título', info.title], ['Autor', info.author], ['Assunto', info.subject],
      ['Criado em', date[1] ? [date[3], date[2], date[1]].filter(Boolean).join('/') : ''],
      ['Produzido por', info.producer], ['Páginas', String(pages.length)],
      ['Tamanho', Math.round(s[0] * 25.4 / 72) + ' × ' + Math.round(s[1] * 25.4 / 72) + ' mm'],
      ['Versão do PDF', info.version],
      ['Proteção', info.encrypted ? 'Arquivo cifrado' : ''],
      ['Estado', info.recovered ? 'Estava danificado; as páginas foram recuperadas' : '']
    ].forEach(function (r) {
      if (!r[1]) return;
      var d = make('div');
      d.appendChild(make('b', '', r[0]));
      d.appendChild(make('span', '', r[1]));
      b.appendChild(d);
    });
  }

  function outline(items) {
    var box = $('outline');
    items.slice(0, 5000).forEach(function (o) {
      var a = make('a', '', o.t || '(sem título)');
      a.style.paddingLeft = 10 + Math.min(8, o.l) * 12 + 'px';
      var d = o.d;
      if (d && d.p != null) a.addEventListener('click', function () { go(d.p, d.y); });
      else if (d) {
        var l = link(d);
        if (l) a.href = l.href;
      }
      box.appendChild(a);
    });
  }

  function tab(which) {
    $('thumbs').hidden = which !== 'thumbs';
    $('outline').hidden = which !== 'outline';
    $('tab-thumbs').className = which === 'thumbs' ? 'on' : '';
    $('tab-outline').className = which === 'outline' ? 'on' : '';
    later();
  }

  function message(title, text) {
    var b = $('box');
    b.textContent = '';
    b.appendChild(make('h1', '', title));
    if (text) b.appendChild(make('p', '', text));
    $('msg').hidden = false;
    return b;
  }

  function askPassword(wrong) {
    var b = message('Este PDF está protegido', 'Digite a senha para abrir o documento.');
    if (wrong) b.appendChild(make('p', 'err', 'Senha incorreta. Tente de novo.'));
    var i = make('input', 'text');
    i.type = 'password';
    i.id = 'senha';
    i.style.width = '326px';
    var ok = make('div', 'btn primary', 'Abrir');
    function submit() {
      var v = i.value;
      i.value = '';
      message('Abrindo...', '');
      post({ op: 'password', value: v });
    }
    i.addEventListener('keydown', function (e) { if (e.key === 'Enter') submit(); });
    ok.addEventListener('click', submit);
    b.appendChild(i);
    b.appendChild(ok);
    i.focus();
  }

  function on(id, f) { $(id).addEventListener('click', f); }
  on('b-side', function () { setSide(!side); });
  on('b-prev', function () { go(current - 1); });
  on('b-next', function () { go(current + 1); });
  on('b-in', function () { step(true); });
  on('b-out', function () { step(false); });
  on('pct', function () { zoom(1); });
  on('b-width', function () { zoom(mode === 'width' ? 'auto' : 'width'); });
  on('b-fit', function () { zoom(mode === 'page' ? 'auto' : 'page'); });
  on('b-rot', rotate);
  on('b-print', function () { window.print(); });
  on('b-save', function () { post({ op: 'download' }); });
  on('b-info', showInfo);
  on('tab-thumbs', function () { tab('thumbs'); });
  on('tab-outline', function () { tab('outline'); });
  $('page').addEventListener('keydown', function (e) {
    if (e.key === 'Enter') gotoText($('page').value);
    if (e.key === 'Escape') { $('page').value = label(current); $('page').blur(); }
  });
  $('page').addEventListener('focus', function () {
    $('page').placeholder = label(current);
    $('page').value = '';
  });
  $('page').addEventListener('blur', function () { $('page').value = label(current); });
  $('thumbs').addEventListener('scroll', later);
  window.addEventListener('scroll', later);
  window.addEventListener('resize', layout);
  window.addEventListener('hashchange', fromHash);
  document.addEventListener('mousedown', function (e) {
    if (!$('info').hidden && !$('info').contains(e.target) && !$('b-info').contains(e.target)) $('info').hidden = true;
  });
  document.addEventListener('keydown', function (e) {
    if (e.ctrlKey || e.metaKey || e.altKey || !pages.length) return;
    if (e.target && e.target.tagName === 'INPUT') return;
    var wide = width + 28 > viewWidth();
    if (e.key === 'ArrowRight' || e.key === 'ArrowLeft') {
      var d = e.key === 'ArrowRight' ? 1 : -1;
      if (wide) { pan += 60 * d; panned(); } else go(current + d);
    } else if (e.key === '+' || e.key === '=') step(true);
    else if (e.key === '-') step(false);
    else if (e.key === 'r') rotate();
    else return;
    e.preventDefault();
  });

  function panned() {
    clampPan();
    Object.keys(mounted).forEach(function (p) { mounted[p].el.style.left = left(+p) + 'px'; });
  }
  var grab = null;
  $('hbar').addEventListener('mousedown', function (e) {
    grab = [e.clientX, pan];
    e.preventDefault();
  });
  document.addEventListener('mousemove', function (e) {
    if (!grab) return;
    pan = grab[1] + (e.clientX - grab[0]) * (width + 28) / (viewWidth() - 16);
    panned();
  });
  document.addEventListener('mouseup', function () { grab = null; });

  // ------------------------------------------------------------- respostas

  return function (text) {
    var m;
    try { m = JSON.parse(text); } catch (e) { return; }
    if (m.type === 'name') {
      name = m.name;
      document.title = name;
      $('name').textContent = name;
    } else if (m.type === 'open') {
      pages = m.pages;
      labels = m.labels;
      info = m.info;
      if (info.title) {
        document.title = info.title;
        $('name').textContent = info.title;
        $('name').title = name;
      }
      $('total').textContent = 'de ' + pages.length;
      $('msg').hidden = true;
      if (m.outline.length) {
        $('tab-outline').hidden = false;
        outline(m.outline);
      }
      if (window.innerWidth > 1000 && pages.length > 1) setSide(true);
      else layout();
      fromHash();
    } else if (m.type === 'password') askPassword(m.wrong);
    else if (m.type === 'failed') message('Não foi possível abrir o PDF', m.error);
    else if (m.type === 'painted') {
      wanted = '';
      if (m.t) {
        if (thumbs[m.p]) thumbs[m.p].done = m.r === rot;
      } else if (mounted[m.p]) mounted[m.p].key = drawn(m.s, m.r);
      later();
    } else if (m.type === 'text') {
      texts[m.p + '/' + m.r] = { runs: m.runs, links: m.links };
      if (m.r === rot) fill(m.p);
    } else if (m.type === 'clear') {
      hits = {};
      hit = null;
      Object.keys(mounted).forEach(function (p) { mark(+p); });
    } else if (m.type === 'found') {
      if (m.r === rot) {
        hits[m.p] = m.hits;
        mark(m.p);
      }
    } else if (m.type === 'hit') {
      var old = hit;
      hit = [m.p, m.i];
      if (old) mark(old[0]);
      mark(m.p);
      var h = (hits[m.p] || [])[m.i];
      var y = tops[m.p] + (h && h[0] ? h[0][1] * k : 0);
      if (y < window.scrollY + 20 || y > window.scrollY + viewHeight() - 60) {
        window.scrollTo(0, Math.max(0, y - viewHeight() * 0.35));
      }
      later();
    }
  };
})
