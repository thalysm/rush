// about:settings: monta as seções a partir do esquema abaixo e conversa com
// o navegador por `window.rushSettings` (só existe nas páginas internas).
(function () {
  'use strict';
  var R = window.rushSettings;
  var S = null;      // configurações atuais
  var T = null;      // cores do tema
  var M = null;      // opções e ambiente
  var rows = [];     // { el, section, text, update, show }
  var sections = [];

  // ------------------------------------------------------------ utilidades

  function h(tag, attrs, kids) {
    var el = document.createElement(tag);
    if (attrs) {
      for (var k in attrs) {
        if (k === 'class') el.className = attrs[k];
        else if (k === 'text') el.textContent = attrs[k];
        else if (k === 'style') el.setAttribute('style', attrs[k]);
        else if (k.slice(0, 2) === 'on') el.addEventListener(k.slice(2), attrs[k]);
        else el.setAttribute(k, attrs[k]);
      }
    }
    (kids || []).forEach(function (c) {
      if (c == null) return;
      el.appendChild(typeof c === 'string' ? document.createTextNode(c) : c);
    });
    return el;
  }

  // Um `div` que se aciona com o mouse também responde ao teclado.
  function press(el, role) {
    el.setAttribute('tabindex', '0');
    el.setAttribute('role', role || 'button');
    el.addEventListener('keydown', function (e) {
      if (e.target !== el || (e.key !== 'Enter' && e.key !== ' ')) return;
      e.preventDefault();
      el.click();
    });
    return el;
  }

  function get(key) {
    var v = S;
    key.split('.').forEach(function (p) { v = v == null ? v : v[p]; });
    return v;
  }

  var toastTimer = 0;
  function toast(msg, bad) {
    var t = document.getElementById('toast');
    t.textContent = msg;
    t.className = 'toast show' + (bad ? ' err' : '');
    clearTimeout(toastTimer);
    toastTimer = setTimeout(function () { t.className = 'toast' + (bad ? ' err' : ''); }, 2600);
  }

  function set(key, value) {
    return R.set(key, value).then(function (r) {
      if (!r.ok) toast(r.error || 'Valor inválido', true);
      return r;
    });
  }

  function hexToRgb(hex) {
    var n = parseInt(String(hex).slice(1), 16);
    return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
  }

  function rgba(hex, a) {
    var c = hexToRgb(hex);
    return 'rgba(' + c[0] + ',' + c[1] + ',' + c[2] + ',' + a + ')';
  }

  function hslHex(hue, s, l) {
    s /= 100; l /= 100;
    var k = function (n) { return (n + hue / 30) % 12; };
    var a = s * Math.min(l, 1 - l);
    var f = function (n) {
      var v = l - a * Math.max(-1, Math.min(k(n) - 3, Math.min(9 - k(n), 1)));
      var x = Math.round(v * 255).toString(16);
      return x.length < 2 ? '0' + x : x;
    };
    return '#' + f(0) + f(8) + f(4);
  }

  function hueOf(hex) {
    var c = hexToRgb(hex).map(function (x) { return x / 255; });
    var mx = Math.max(c[0], c[1], c[2]), mn = Math.min(c[0], c[1], c[2]), d = mx - mn;
    if (d === 0) return 0;
    var hh = mx === c[0] ? ((c[1] - c[2]) / d) % 6 : mx === c[1] ? (c[2] - c[0]) / d + 2 : (c[0] - c[1]) / d + 4;
    hh *= 60;
    return hh < 0 ? hh + 360 : hh;
  }

  // ------------------------------------------------------------ controles

  function sw(key) {
    var el = press(h('div', { class: 'sw' }, [h('i')]), 'switch');
    el.addEventListener('click', function () { set(key, !get(key)); });
    return { el: el, update: function () {
      el.className = 'sw' + (get(key) ? ' on' : '');
      el.setAttribute('aria-checked', get(key) ? 'true' : 'false');
    } };
  }

  function seg(key, options) {
    var el = h('div', { class: 'seg' });
    var items = options.map(function (o) {
      var d = press(h('div', { text: o[1] }));
      d.addEventListener('click', function () { set(key, o[0]); });
      el.appendChild(d);
      return d;
    });
    return {
      el: el,
      update: function () {
        var v = get(key);
        items.forEach(function (d, i) { d.className = options[i][0] == v ? 'on' : ''; });
      }
    };
  }

  // Deslizante: arrasta mostrando o valor e grava ao soltar.
  function slider(key, min, max, step, fmt, live) {
    var fill = h('div', { class: 'fill' });
    var knob = h('div', { class: 'knob' });
    var track = h('div', { class: 'track' }, [h('div', { class: 'rail' }), fill, knob]);
    var val = h('span', { class: 'val' });
    var el = h('div', { class: 'slider' }, [track, val]);
    var drag = null;
    track.setAttribute('tabindex', '0');
    track.setAttribute('role', 'slider');
    track.addEventListener('keydown', function (e) {
      var d = { ArrowRight: 1, ArrowUp: 1, ArrowLeft: -1, ArrowDown: -1 }[e.key];
      var v = d ? get(key) + d * step : e.key === 'Home' ? min : e.key === 'End' ? max : null;
      if (v === null) return;
      e.preventDefault();
      v = Math.max(min, Math.min(max, v));
      show(v);
      if (v !== get(key)) set(key, v);
    });
    function show(v) {
      var t = (v - min) / (max - min);
      fill.style.width = (t * 100) + '%';
      knob.style.left = (t * 100) + '%';
      val.textContent = fmt ? fmt(v) : String(v);
    }
    function at(x) {
      var r = track.getBoundingClientRect();
      var t = Math.max(0, Math.min(1, (x - r.left) / Math.max(1, r.width)));
      return Math.round((min + t * (max - min)) / step) * step;
    }
    track.addEventListener('mousedown', function (e) {
      drag = at(e.clientX);
      show(drag);
      if (live) live(drag);
      e.preventDefault();
    });
    document.addEventListener('mousemove', function (e) {
      if (drag === null) return;
      var v = at(e.clientX);
      if (v !== drag) {
        drag = v;
        show(v);
        if (live) live(v);
      }
    });
    document.addEventListener('mouseup', function () {
      if (drag === null) return;
      var v = drag;
      drag = null;
      if (v !== get(key)) set(key, v);
    });
    return { el: el, update: function () { if (drag === null) show(get(key)); } };
  }

  function textField(key, placeholder, width) {
    var el = h('input', { class: 'text', placeholder: placeholder || '', autocomplete: 'off' });
    if (width) el.style.width = width;
    function commit() {
      if (el.value === get(key)) return;
      set(key, el.value).then(function (r) { el.className = 'text' + (r.ok ? '' : ' bad'); });
    }
    el.addEventListener('change', commit);
    el.addEventListener('keydown', function (e) { if (e.key === 'Enter') commit(); });
    return {
      el: el,
      update: function () {
        if (document.activeElement !== el) { el.value = get(key) || ''; el.className = 'text'; }
      }
    };
  }

  function hexField(key) {
    var dot = h('div', { class: 'swatch', style: 'cursor:default' });
    var f = textField(key, '#rrggbb', '110px');
    var el = h('div', { class: 'inline' }, [dot, f.el]);
    return { el: el, update: function () { f.update(); dot.style.background = get(key); } };
  }

  function colorPicker(key) {
    var list = h('div', { class: 'swatches' });
    var sws = (M.accents || []).map(function (a) {
      var s = press(h('div', { class: 'swatch', title: a.name, style: 'background:' + a.color }));
      s.addEventListener('click', function () { set(key, a.color); });
      list.appendChild(s);
      return [s, a.color];
    });
    var knob = h('div', { class: 'knob' });
    var hue = h('div', { class: 'hue', title: 'Cor personalizada' }, [knob]);
    var dragging = false;
    function pick(x, commit) {
      var r = hue.getBoundingClientRect();
      var t = Math.max(0, Math.min(1, (x - r.left) / Math.max(1, r.width)));
      knob.style.left = (t * 100) + '%';
      var c = hslHex(Math.round(t * 360) % 360, 78, T && T.dark ? 70 : 52);
      if (commit) set(key, c);
      else document.documentElement.style.setProperty('--accent', c);
    }
    hue.addEventListener('mousedown', function (e) { dragging = true; pick(e.clientX, false); e.preventDefault(); });
    document.addEventListener('mousemove', function (e) { if (dragging) pick(e.clientX, false); });
    document.addEventListener('mouseup', function (e) { if (dragging) { dragging = false; pick(e.clientX, true); } });
    var hx = hexField(key);
    var el = h('div', {}, [list, h('div', { class: 'picker' }, [hue, hx.el])]);
    return {
      el: el,
      update: function () {
        var v = String(get(key)).toLowerCase();
        sws.forEach(function (p) { p[0].className = 'swatch' + (p[1] === v ? ' on' : ''); });
        if (!dragging) knob.style.left = (hueOf(v) / 360 * 100) + '%';
        hx.update();
      }
    };
  }

  function presets(key) {
    var el = h('div', { class: 'presets' });
    var cards = (M.presets || []).map(function (p) {
      var sw2 = h('div', { class: 'sw2' });
      var c = press(h('div', { class: 'preset' }, [sw2, h('span', { text: p.name })]));
      c.addEventListener('click', function () { set(key, p.key); });
      el.appendChild(c);
      return [c, sw2, p];
    });
    return {
      el: el,
      update: function () {
        cards.forEach(function (x) {
          var pair = T && T.dark ? x[2].dark : x[2].light;
          x[1].style.background = 'linear-gradient(160deg,' + pair[0] + ',' + pair[1] + ')';
          x[0].className = 'preset' + (x[2].key === get(key) ? ' on' : '');
        });
      }
    };
  }

  function engines(key) {
    var el = h('div', { class: 'engines' });
    var list = (M.engines || []).concat([{ key: 'custom', name: 'Personalizado', url: 'Seu próprio endereço com %s' }]);
    var cards = list.map(function (e) {
      var c = press(h('div', { class: 'engine' }, [h('b', { text: e.name }), h('span', { text: e.url })]));
      c.addEventListener('click', function () { set(key, e.key); });
      el.appendChild(c);
      return [c, e.key];
    });
    return {
      el: el,
      update: function () {
        cards.forEach(function (c) { c[0].className = 'engine' + (c[1] === get(key) ? ' on' : ''); });
      }
    };
  }

  // Atalhos de busca: o que se digita, o nome e o endereço com %s.
  function keywords(key) {
    var list = h('div', { class: 'words' });
    var field = function (hint, width) {
      return h('input', { class: 'text', placeholder: hint, 'aria-label': hint, autocomplete: 'off', spellcheck: 'false', style: 'width:' + width });
    };
    var word = field('Atalho', '90px'), name = field('Nome', '130px'), url = field('https://exemplo.com/busca?q=%s', '270px');
    var add = h('button', { type: 'button', class: 'btn small', text: 'Adicionar' });
    function push() {
      var item = { key: word.value.trim(), name: name.value.trim(), url: url.value.trim() };
      if (!item.key || !item.url) return toast('Faltam o atalho e o endereço.', true);
      if (!item.name) item.name = item.key;
      R.set(key, (get(key) || []).concat([item])).then(function (r) {
        if (!r.ok) return toast('O atalho não pode ter espaço, ponto ou barra, nem repetir outro; o endereço precisa de %s.', true);
        word.value = name.value = url.value = '';
        word.focus();
      });
    }
    add.addEventListener('click', push);
    [word, name, url].forEach(function (f) {
      f.addEventListener('keydown', function (e) { if (e.key === 'Enter') push(); });
    });
    var el = h('div', {}, [list, h('div', { class: 'inline', style: 'margin-top:12px' }, [word, name, url, add])]);
    return {
      el: el,
      update: function () {
        list.textContent = '';
        (get(key) || []).forEach(function (k, i) {
          var x = h('button', { type: 'button', class: 'x', text: '×', title: 'Remover', 'aria-label': 'Remover ' + k.key });
          x.addEventListener('click', function () {
            var next = get(key).slice();
            next.splice(i, 1);
            set(key, next);
          });
          list.appendChild(h('div', { class: 'word' }, [h('kbd', { text: k.key }), h('b', { text: k.name }), h('span', { text: k.url, title: k.url }), x]));
        });
      }
    };
  }

  function fontPicker(key) {
    var field = press(h('div', { class: 'field' }));
    var filter = h('input', { class: 'text', placeholder: 'Procurar fonte', autocomplete: 'off' });
    var opts = h('div');
    var menu = h('div', { class: 'menu' }, [filter, opts]);
    var el = h('div', { class: 'fontbox' }, [field, menu]);
    function fill() {
      opts.textContent = '';
      var q = filter.value.toLowerCase();
      var n = 0;
      (M.fonts || []).forEach(function (f) {
        if (n >= 10 || (q && f.toLowerCase().indexOf(q) < 0)) return;
        n++;
        var o = press(h('div', { class: 'opt' + (f === get(key) ? ' on' : ''), text: f, style: 'font-family:"' + f + '"' }));
        o.addEventListener('click', function () {
          el.className = 'fontbox';
          set(key, f);
        });
        opts.appendChild(o);
      });
      if (!n) opts.appendChild(h('div', { class: 'opt dim', text: 'Nenhuma fonte instalada com esse nome.' }));
    }
    field.addEventListener('click', function () {
      var open = el.className.indexOf('open') < 0;
      el.className = 'fontbox' + (open ? ' open' : '');
      if (open) { filter.value = ''; fill(); filter.focus(); }
    });
    filter.addEventListener('input', fill);
    return {
      el: el,
      update: function () {
        field.textContent = get(key);
        field.style.fontFamily = '"' + get(key) + '"';
      }
    };
  }

  // Lista de textos (endereços, idiomas) como fichas.
  function listField(key, placeholder) {
    var chips = h('div', { class: 'chips' });
    var input = h('input', { class: 'text', placeholder: placeholder, autocomplete: 'off' });
    var add = press(h('div', { class: 'btn small', text: 'Adicionar' }));
    function push() {
      var v = input.value.trim();
      if (!v) return;
      var next = (get(key) || []).concat([v]);
      set(key, next).then(function (r) {
        if (r.ok) input.value = '';
        input.className = 'text' + (r.ok ? '' : ' bad');
      });
    }
    add.addEventListener('click', push);
    input.addEventListener('keydown', function (e) { if (e.key === 'Enter') push(); });
    var el = h('div', {}, [chips, h('div', { class: 'inline', style: 'margin-top:10px' }, [input, add])]);
    return {
      el: el,
      update: function () {
        chips.textContent = '';
        var list = get(key) || [];
        if (!list.length) chips.appendChild(h('span', { class: 'dim', text: 'Nenhum.' }));
        list.forEach(function (v, i) {
          var x = press(h('span', { class: 'x', text: '×', title: 'Remover' }));
          x.addEventListener('click', function () {
            var next = list.slice();
            next.splice(i, 1);
            set(key, next);
          });
          chips.appendChild(h('span', { class: 'chip' }, [v, x]));
        });
      }
    };
  }

  function pathField(key, pickLabel, pick, after) {
    var path = h('div', { class: 'path' });
    var btn = press(h('div', { class: 'btn small', text: pickLabel }));
    var reset = press(h('div', { class: 'btn small', text: 'Padrão' }));
    btn.addEventListener('click', function () {
      pick().then(function (r) {
        if (r.ok && r.value) set(key, r.value).then(function (x) { if (x.ok && after) after(); });
      });
    });
    reset.addEventListener('click', function () { set(key, ''); });
    var el = h('div', { class: 'inline' }, [path, btn, reset]);
    return {
      el: el,
      update: function (def) {
        var v = get(key);
        path.textContent = v || def || 'Nenhuma';
        path.title = path.textContent;
        reset.style.display = v ? '' : 'none';
      }
    };
  }

  // Prévia do navegador com o tema atual.
  function preview() {
    var mock = h('div', { class: 'mock' });
    var side = h('div', { class: 'preview-side' }, [h('b', { text: 'Prévia ao vivo' }),
      h('span', { text: 'Tudo o que você muda aqui vale na hora, sem reiniciar.' })]);
    var el = h('div', { class: 'preview-wrap' }, [mock, side]);
    var liveR = null, liveW = null;
    function draw() {
      var a = S.appearance;
      var r = liveR != null ? liveR : a.card_radius;
      var w = Math.round((liveW != null ? liveW : a.sidebar_width) * 0.42);
      var right = a.sidebar_side === 'right';
      mock.textContent = '';
      mock.style.background = 'linear-gradient(180deg,' + T.top + ',' + T.bottom + ')';
      var bar = h('div', { class: 'bar', style: (right ? 'right:0;' : 'left:0;') + 'width:' + w + 'px' });
      var dots = h('div', { class: 'dots' }, [h('b', { style: 'background:' + T.accent }),
        h('b', { style: 'background:' + T.dim }), h('b', { style: 'background:' + T.dim })]);
      bar.appendChild(dots);
      bar.appendChild(h('div', { class: 'url', style: 'background:' + T.field }));
      for (var i = 0; i < 4; i++) {
        var on = i === 1;
        bar.appendChild(h('div', { class: 'tab', style: on ? 'background:' + T.active : '' }, [
          h('b', { style: 'background:' + (on ? T.accent : T.dim) }),
          h('s', { style: 'background:' + (on ? T.text : rgba(T.dim, 0.7)) })]));
      }
      mock.appendChild(bar);
      var page = h('div', { class: 'page', style: (right ? 'left:8px;right:' + w + 'px;' : 'left:' + w + 'px;right:8px;') +
        'border-radius:' + Math.round(r * 0.6) + 'px' }, [
        h('div', { class: 'h', style: 'background:' + T.accent }),
        h('div', { class: 'l', style: 'width:78%' }), h('div', { class: 'l', style: 'width:64%' }),
        h('div', { class: 'l', style: 'width:71%' })]);
      mock.appendChild(page);
    }
    return {
      el: el,
      update: function () { liveR = null; liveW = null; draw(); },
      radius: function (v) { liveR = v; draw(); },
      width: function (v) { liveW = v; draw(); }
    };
  }

  function shortcuts() {
    var el = h('div', { class: 'keys' });
    var lines = (M.actions || []).map(function (a) {
      var chips = h('div', { class: 'chips' });
      var err = h('div', { class: 'err' });
      var row = h('div', { class: 'row' }, [h('div', { class: 'label' }, [h('b', { text: a.label }), err]), chips]);
      el.appendChild(row);
      return { a: a, chips: chips, err: err, row: row };
    });
    var recording = null;
    function draw() {
      lines.forEach(function (l) {
        var key = 'shortcuts.' + l.a.key;
        var list = get(key) || [];
        l.chips.textContent = '';
        list.forEach(function (c, i) {
          var x = press(h('span', { class: 'x', text: '×', title: 'Remover' }));
          x.addEventListener('click', function () {
            var next = list.slice();
            next.splice(i, 1);
            set(key, next);
          });
          l.chips.appendChild(h('span', { class: 'chip' }, [h('kbd', { text: c.split('+').join(' + ') }), x]));
        });
        if (recording === l.a.key) {
          l.chips.appendChild(h('span', { class: 'chip rec', text: 'Pressione as teclas… (Esc cancela)' }));
        } else {
          var add = press(h('div', { class: 'btn small', text: '+ Atalho' }));
          add.addEventListener('click', function () { record(l); });
          l.chips.appendChild(add);
        }
        if (JSON.stringify(list) !== JSON.stringify(l.a.defaults)) {
          var def = press(h('div', { class: 'btn small', text: 'Padrão', title: l.a.defaults.join(', ') }));
          def.addEventListener('click', function () { set(key, l.a.defaults.slice()); l.err.textContent = ''; });
          l.chips.appendChild(def);
        }
      });
    }
    function record(l) {
      if (recording) R.cancelRecording();
      recording = l.a.key;
      l.err.textContent = '';
      draw();
      R.recordShortcut(l.a.key).then(function (r) {
        if (recording !== l.a.key) return;
        recording = null;
        if (!r.ok) {
          if (r.error) l.err.textContent = r.error;
          draw();
          return;
        }
        // O navegador já gravou (o estado novo chega em seguida).
        draw();
      });
    }
    return { el: el, update: draw, lines: lines };
  }

  // ---------------------------------------------------------------- esquema

  var bg = function (k) { return function () { return S.appearance.background === k; }; };
  var SCHEMA = [
    { id: 'aparencia', key: 'appearance', title: 'Aparência', lead: 'Tema, cores, fundo da janela e o jeito da barra lateral.', groups: [
      [{ type: 'preview' }],
      [{ key: 'appearance.theme', type: 'seg', label: 'Tema', desc: 'Escuro, claro ou o mesmo do Windows (muda junto).',
         options: [['dark', 'Escuro'], ['light', 'Claro'], ['system', 'Sistema']] },
       { key: 'appearance.site_theme', type: 'seg', label: 'Aparência dos sites', desc: 'Sites que têm versão clara e escura abrem na que você escolher aqui.',
         options: [['auto', 'Igual ao Rush'], ['light', 'Clara'], ['dark', 'Escura']] },
       { key: 'appearance.accent', type: 'color', col: true, label: 'Cor de destaque', desc: 'Botões, seleção, barra de carregamento e realces.' }],
      [{ key: 'appearance.background', type: 'seg', label: 'Fundo da janela', desc: 'O que aparece atrás das abas e em volta da página.',
         options: [['preset', 'Degradê'], ['solid', 'Cor sólida'], ['duo', 'Dois tons'], ['image', 'Imagem']] },
       { key: 'appearance.background_preset', type: 'presets', col: true, label: 'Degradês prontos', desc: 'Cada um tem versão clara e escura.',
         show: function () { return S.appearance.background === 'preset' || S.appearance.background === 'image'; } },
       { key: 'appearance.background_color', type: 'hex', label: 'Cor do fundo', show: bg('solid') },
       { key: 'appearance.background_from', type: 'hex', label: 'Tom de cima', show: bg('duo') },
       { key: 'appearance.background_to', type: 'hex', label: 'Tom de baixo', show: bg('duo') },
       { key: 'appearance.wallpaper', type: 'wallpaper', label: 'Imagem de fundo', desc: 'PNG, JPEG, WebP ou GIF do seu computador.', show: bg('image') },
       { key: 'appearance.wallpaper_dim', type: 'slider', min: 0, max: 90, step: 5, unit: '%', label: 'Véu sobre a imagem',
         desc: 'Escurece (ou clareia, no tema claro) para o texto continuar legível.', show: bg('image') }],
      [{ key: 'appearance.card_radius', type: 'slider', min: 0, max: 24, step: 1, unit: ' px', label: 'Cantos da página', desc: 'Arredondamento do cartão da página.', live: 'radius' },
       { key: 'appearance.density', type: 'seg', label: 'Densidade', desc: 'Altura das abas e da barra de endereço.',
         options: [['compact', 'Compacta'], ['normal', 'Normal'], ['spacious', 'Espaçosa']] },
       { key: 'appearance.top_bar', type: 'seg', label: 'Barra superior', desc: 'Escondida, ela aparece ao encostar o mouse no topo da janela e deixa o espaço todo para a página.',
         options: [['auto', 'Ao passar o mouse'], ['system', 'Sempre (do Windows)']] },
       { key: 'appearance.sidebar_side', type: 'seg', label: 'Lado da barra lateral', options: [['left', 'Esquerda'], ['right', 'Direita']] },
       { key: 'appearance.sidebar_width', type: 'slider', min: 200, max: 420, step: 4, unit: ' px', label: 'Largura da barra lateral', live: 'width' },
       { key: 'appearance.ui_font_size', type: 'slider', min: 11, max: 17, step: 1, unit: ' px', label: 'Tamanho do texto da interface' },
       { key: 'appearance.start_compact', type: 'switch', label: 'Abrir no modo compacto', desc: 'A barra lateral fica escondida e aparece ao encostar o mouse na borda.' }],
      [{ key: 'appearance.show_home_button', type: 'switch', label: 'Botão de página inicial' },
       { key: 'appearance.show_bookmark_button', type: 'switch', label: 'Estrela de favoritos na barra de endereço' },
       { key: 'appearance.show_downloads_button', type: 'switch', label: 'Botão de downloads' },
       { key: 'appearance.reduced_motion', type: 'switch', label: 'Reduzir animações', desc: 'Menos movimento na interface e rolagem sem suavização. As páginas também ficam sabendo (prefers-reduced-motion).' }]
    ] },
    { id: 'inicio', key: 'startup', title: 'Ao iniciar', lead: 'O que abre quando o Rush começa e nas abas novas.', groups: [
      [{ type: 'browser', label: 'Navegador padrão', desc: 'links padrão windows registrar html' }],
      [{ key: 'startup.mode', type: 'seg', label: 'Ao abrir o Rush', desc: 'Continuar de onde parou restaura as abas, a ordem e o histórico de cada uma.',
         options: [['home', 'Página inicial'], ['restore', 'Continuar de onde parei'], ['urls', 'Endereços específicos']] },
       { key: 'startup.urls', type: 'list', col: true, label: 'Endereços para abrir', placeholder: 'https://exemplo.com',
         show: function () { return S.startup.mode === 'urls'; } }],
      [{ key: 'startup.home_page', type: 'text', label: 'Página inicial', desc: 'Usada pelo botão de página inicial e por Alt+Home.', placeholder: 'about:home' },
       { key: 'startup.new_tab_page', type: 'text', label: 'Página de nova aba', placeholder: 'about:home' }],
      [{ key: 'newtab.shortcuts', type: 'switch', label: 'Atalhos na nova aba', desc: 'Os que você fixou e os sites mais visitados. Tudo sai deste computador.' },
       { key: 'newtab.resume', type: 'switch', label: 'Oferecer as abas da última vez', desc: 'Botão “Continuar de onde parei” na nova aba.' }]
    ] },
    { id: 'busca', key: 'search', title: 'Busca', lead: 'O que você digita na barra de endereço e não é um endereço vira uma busca.', groups: [
      [{ key: 'search.engine', type: 'engines', col: true, label: 'Buscador padrão' },
       { key: 'search.custom_url', type: 'text', label: 'Endereço do buscador personalizado', desc: 'Use %s no lugar dos termos.',
         placeholder: 'https://exemplo.com/busca?q=%s', width: '340px', show: function () { return S.search.engine === 'custom'; } }],
      [{ key: 'search.suggest', type: 'switch', label: 'Sugestões do buscador',
         desc: 'Enquanto você digita, na barra ou na nova aba, o texto vai para o buscador escolhido, sem cookies nem idioma. Endereços, caminhos de arquivo, texto colado e o que parece senha não vão. A janela privada nunca pergunta.' },
       { type: 'nosuggest', label: 'Este buscador ainda não sugere no Rush', desc: 'Nada do que você digita sai antes do Enter. DuckDuckGo, Bing e um buscador personalizado sugerem.',
         show: function () { return S.search.engine !== 'custom' && (M.engines || []).some(function (e) { return e.key === S.search.engine && !e.suggest; }); } },
       { key: 'search.custom_suggest_url', type: 'text', label: 'Endereço das sugestões', desc: 'Vazio, o buscador personalizado não sugere. A resposta precisa ser no formato OpenSearch.',
         placeholder: 'https://exemplo.com/sugestoes?q=%s', width: '340px', show: function () { return S.search.engine === 'custom'; } }],
      [{ key: 'search.keywords', type: 'keywords', col: true, label: 'Atalhos de busca',
         desc: 'Digite o atalho e um espaço para buscar direto no site. @favoritos, @historico e @abas procuram só no que é seu, sem sair do computador.' }]
    ] },
    { id: 'ortografia', key: 'spell', title: 'Ortografia', lead: 'O corretor é o do Windows e trabalha neste computador: o que você escreve não é enviado a ninguém.', groups: [
      [{ key: 'spell.on', type: 'switch', label: 'Sublinhar palavras erradas', desc: 'Nos campos de texto das páginas, com sugestões no botão direito. Senhas, e-mails, endereços e dados de cartão nunca são conferidos.' },
       { type: 'dictionaries', label: 'Idiomas conferidos', desc: 'dicionário corretor windows instalar' }],
      [{ key: 'spell.words', type: 'list', col: true, label: 'Seu dicionário', desc: 'Palavras aceitas em todos os sites. O botão direito sobre uma palavra sublinhada também as põe aqui.', placeholder: 'Uma palavra' }]
    ] },
    { id: 'conteudo', key: 'content', title: 'Conteúdo', lead: 'Como as páginas são mostradas e o que elas podem fazer.', groups: [
      [{ key: 'content.default_zoom', type: 'slider', min: 50, max: 250, step: 10, unit: '%', label: 'Zoom padrão', desc: 'Para os sites sem zoom próprio. Ctrl + e Ctrl −, ou Ctrl e a roda do mouse, mudam o do site aberto.' },
       { type: 'zooms', label: 'Zoom por site', desc: 'tamanho ampliar reduzir restaurar lista' },
       { key: 'content.min_font_size', type: 'slider', min: 0, max: 24, step: 1, unit: ' px', label: 'Tamanho mínimo de fonte',
         desc: 'Texto menor que isso cresce. 0 desliga.', fmt: function (v) { return v ? v + ' px' : 'Desligado'; } }],
      [{ key: 'content.font_sans', type: 'font', label: 'Fonte sem serifa', desc: 'Para sans-serif.' },
       { key: 'content.font_serif', type: 'font', label: 'Fonte com serifa', desc: 'Para serif.' },
       { key: 'content.font_mono', type: 'font', label: 'Fonte de largura fixa', desc: 'Para monospace (código).' }],
      [{ key: 'content.javascript', type: 'switch', label: 'JavaScript', desc: 'Desligado, as páginas ficam estáticas (as internas continuam funcionando).' },
       { key: 'content.images', type: 'switch', label: 'Imagens', desc: 'Desligadas, nenhuma imagem é baixada.' },
       { key: 'content.autoplay', type: 'seg', label: 'Reprodução automática', desc: 'Bloquear: áudio e vídeo com som só tocam depois de um clique ou tecla na página.',
         options: [['allow', 'Permitir'], ['block', 'Bloquear com som']] },
       { key: 'content.block_popups', type: 'switch', label: 'Bloquear pop-ups', desc: 'Janelas abertas sem um clique seu não abrem.' }]
    ] },
    { id: 'bloqueador', key: null, title: 'Bloqueador de anúncios', lead: 'Anúncios e rastreadores não são nem baixados: as páginas abrem mais rápido e gastam menos dados.', groups: [
      [{ key: 'privacy.adblock', type: 'seg', label: 'Nível', desc: 'Padrão: anúncios e rastreadores. Rigoroso: também avisos de cookies, botões sociais, sites perigosos e cookies de terceiros; pode quebrar alguns sites.',
         options: [['off', 'Desligado'], ['standard', 'Padrão'], ['strict', 'Rigoroso']] }],
      [{ type: 'filters', label: 'Listas de filtros', desc: 'easylist ublock atualizar',
         show: function () { return S.privacy.adblock !== 'off'; } }],
      [{ key: 'privacy.adblock_lists', type: 'list', col: true, label: 'Suas listas', desc: 'Endereço de uma lista no formato do Adblock Plus ou do uBlock Origin.', placeholder: 'https://exemplo.com/lista.txt' },
       { key: 'privacy.adblock_off_sites', type: 'list', col: true, label: 'Sites liberados', desc: 'O bloqueador não age neles. O botão no painel do cadeado põe e tira o site aberto.', placeholder: 'exemplo.com' }]
    ] },
    { id: 'privacidade', key: 'privacy', title: 'Privacidade e segurança', lead: 'O que os sites recebem e o que fica guardado.', groups: [
      [{ key: 'privacy.https_only', type: 'switch', label: 'Modo só HTTPS', desc: 'Tenta sempre a conexão segura; se o site não tiver, avisa antes de abrir sem criptografia.' },
       { key: 'privacy.block_third_party_cookies', type: 'switch', label: 'Bloquear cookies de terceiros', desc: 'Pedidos de um site para outro não levam nem guardam cookies.' },
       { key: 'privacy.isolate_third_party_cookies', type: 'switch', label: 'Isolar cookies de terceiros', desc: 'Cada site que você visita guarda os dele em separado: um rastreador não reconhece você de um site para outro. Entrar com a conta de outro site pode falhar. Sempre ligado na janela privada.',
         show: function () { return !S.privacy.block_third_party_cookies && S.privacy.adblock !== 'strict'; } },
       { key: 'privacy.strip_tracking', type: 'switch', label: 'Limpar links rastreados', desc: 'Tira utm_source, fbclid, gclid e parecidos dos endereços que você abre. Sempre ligado na janela privada e no bloqueador rigoroso.' },
       { key: 'privacy.send_gpc', type: 'switch', label: 'Enviar Global Privacy Control', desc: 'Cabeçalho Sec-GPC: pede aos sites que não vendam nem compartilhem seus dados.' },
       { key: 'privacy.send_dnt', type: 'switch', label: 'Enviar "Do Not Track"', desc: 'Cabeçalho DNT (antigo; poucos sites respeitam).' }],
      [{ key: 'privacy.doh', type: 'seg', label: 'DNS seguro', desc: 'As consultas de endereço vão cifradas (DNS sobre HTTPS), e a sua rede deixa de ver os nomes dos sites por elas. "Só seguro" não usa o DNS da rede nem se o servidor falhar.',
         options: [['off', 'Do sistema'], ['auto', 'Seguro'], ['strict', 'Só seguro']] },
       { key: 'privacy.doh_server', type: 'seg', label: 'Servidor de DNS', desc: 'Quem responde passa a ver os nomes dos sites que você abre.',
         options: [['cloudflare', 'Cloudflare'], ['quad9', 'Quad9'], ['google', 'Google'], ['custom', 'Outro']],
         show: function () { return S.privacy.doh !== 'off'; } },
       { key: 'privacy.doh_url', type: 'text', label: 'Endereço do servidor', desc: 'Sem um endereço, vale o DNS do sistema.', placeholder: 'https://dns.exemplo.com/dns-query', width: '340px',
         show: function () { return S.privacy.doh !== 'off' && S.privacy.doh_server === 'custom'; } }],
      [{ key: 'privacy.languages', type: 'list', col: true, label: 'Idiomas preferidos', desc: 'Em ordem de preferência; vão no cabeçalho Accept-Language.', placeholder: 'pt-BR' }],
      [{ key: 'privacy.clear_cookies_on_exit', type: 'switch', label: 'Apagar cookies e dados de sites ao fechar' },
       { key: 'privacy.clear_cache_on_exit', type: 'switch', label: 'Esvaziar o cache ao fechar' },
       { key: 'privacy.clear_history_on_exit', type: 'switch', label: 'Apagar o histórico ao fechar' },
       { type: 'clearnow', label: 'Apagar agora', desc: 'Não dá para desfazer.' }]
    ] },
    { id: 'senhas', key: 'autofill', title: 'Senhas e preenchimento', lead: 'Guardados cifrados neste computador. O Rush só preenche quando você escolhe no menu do campo.', groups: [
      [{ key: 'autofill.offer_save', type: 'switch', label: 'Oferecer para salvar senhas', desc: 'Pergunta depois de um login que deu certo.' },
       { key: 'autofill.passwords', type: 'switch', label: 'Preencher senhas', desc: 'Mostra as contas do site no campo de login e sugere senhas fortes no cadastro.' },
       { key: 'autofill.addresses', type: 'switch', label: 'Preencher endereços e contatos', desc: 'Nome, e-mail, telefone e endereço.' },
       { type: 'links', label: 'Gerenciar', desc: 'Ver, editar, apagar, exportar e importar CSV.', links: [['Senhas…', 'about:passwords'], ['Endereços…', 'about:passwords#enderecos']] }]
    ] },
    { id: 'importar', key: null, title: 'Importar de outro navegador', lead: 'Favoritos e histórico de quem você usava antes.', groups: [
      [{ type: 'import', label: 'Importar favoritos e histórico', desc: 'chrome edge brave opera vivaldi firefox trazer desfazer' }]
    ] },
    { id: 'permissoes', key: null, title: 'Permissões dos sites', lead: 'O que você permitiu ou bloqueou em cada site. Revogar faz o site perguntar de novo.', groups: [
      [{ type: 'permissions', label: 'Permissões dos sites', desc: 'notificações localização câmera microfone área de transferência armazenamento revogar' }]
    ] },
    { id: 'downloads', key: 'downloads', title: 'Downloads', lead: 'Onde os arquivos baixados vão parar.', groups: [
      [{ key: 'downloads.dir', type: 'folder', label: 'Pasta de downloads' },
       { key: 'downloads.ask', type: 'switch', label: 'Perguntar onde salvar cada arquivo' }]
    ] },
    { id: 'desempenho', key: 'performance', title: 'Desempenho', lead: 'Fluidez e memória.', groups: [
      [{ key: 'performance.frame_rate', type: 'seg', label: 'Taxa de quadros das páginas', desc: 'Animações e rolagem. Menos quadros gastam menos bateria.',
         options: [[60, '60 Hz'], [120, '120 Hz'], [0, 'Sem limite']] },
       { key: 'performance.max_bg_tabs', type: 'slider', min: 0, max: 30, step: 1, label: 'Abas vivas em segundo plano', fmt: function (v) { return v ? String(v) : 'Auto'; },
         desc: 'Acima disso, as usadas há mais tempo dormem e recarregam ao voltar. “Auto” segue a memória do computador.' },
       { key: 'performance.max_memory_mb', type: 'slider', min: 0, max: 8192, step: 256, label: 'Teto de memória', fmt: function (v) { return v ? v + ' MB' : 'Auto'; },
         desc: 'Somando todas as abas; acima dele as abas em segundo plano dormem.' },
       { key: 'performance.never_sleep', type: 'list', col: true, label: 'Sites que nunca dormem', placeholder: 'exemplo.com',
         desc: 'Abas com som, vídeo, texto digitado, envio em curso ou ferramentas abertas já ficam acordadas. As outras dormem depois de uma hora sem uso.' }],
      [{ key: 'performance.show_stats', type: 'switch', label: 'Medições no rodapé da barra', desc: 'Elementos, tempo de layout e de quadro, e memória da página aberta.' }]
    ] },
    { id: 'atalhos', key: 'shortcuts', title: 'Atalhos de teclado', lead: 'Clique em “+ Atalho” e pressione a combinação. Conflitos são avisados.', groups: [
      [{ type: 'shortcuts' }]
    ] },
    { id: 'sobre', key: null, title: 'Sobre o Rush', lead: 'Navegador leve com motor próprio, escrito do zero em Rust.', groups: [
      [{ type: 'about' }]
    ] }
  ];

  // ---------------------------------------------------------------- montagem

  var previewCtl = null;

  function control(item) {
    switch (item.type) {
      case 'switch': return sw(item.key);
      case 'seg': return seg(item.key, item.options);
      case 'slider': {
        var fmt = item.fmt || function (v) { return v + (item.unit || ''); };
        var live = item.live && function (v) { if (previewCtl) previewCtl[item.live](v); };
        return slider(item.key, item.min, item.max, item.step, fmt, live);
      }
      case 'text': return textField(item.key, item.placeholder, item.width);
      case 'hex': return hexField(item.key);
      case 'color': return colorPicker(item.key);
      case 'presets': return presets(item.key);
      case 'engines': return engines(item.key);
      case 'keywords': return keywords(item.key);
      case 'font': return fontPicker(item.key);
      case 'list': return listField(item.key, item.placeholder);
      case 'folder': {
        var f = pathField(item.key, 'Alterar…', R.pickFolder);
        return { el: f.el, update: function () { f.update(M.defaultDownloads); } };
      }
      case 'wallpaper': {
        var w = pathField(item.key, 'Escolher imagem…', R.pickWallpaper);
        return { el: w.el, update: function () { w.update('Nenhuma imagem escolhida'); } };
      }
      case 'clearnow': {
        var mk = function (label, what, done) {
          var b = press(h('div', { class: 'btn small danger', text: label }));
          b.addEventListener('click', function () {
            R.clearNow(what).then(function (r) { toast(r.ok ? done : r.error, !r.ok); });
          });
          return b;
        };
        return { el: h('div', { class: 'inline' }, [
          mk('Cookies e dados de sites', ['cookies'], 'Cookies e dados de sites apagados.'),
          mk('Cache', ['cache'], 'Cache esvaziado.'),
          mk('Histórico', ['history'], 'Histórico apagado.'),
          mk('Tudo', ['cookies', 'cache', 'history'], 'Cookies, dados de sites, cache e histórico apagados.')]), update: function () {} };
      }
      case 'links':
        return { el: h('div', { class: 'inline' }, item.links.map(function (l) {
          return h('button', { type: 'button', class: 'btn small', text: l[0], onclick: function () { R.open(l[1]); } });
        })), update: function () {} };
      default: return { el: h('span'), update: function () {} };
    }
  }

  function about() {
    var ver = h('b');
    var prof = h('div', { class: 'path' });
    var resetAll = press(h('div', { class: 'btn small danger', text: 'Restaurar tudo ao padrão' }));
    var armed = false;
    resetAll.addEventListener('click', function () {
      if (!armed) {
        armed = true;
        resetAll.textContent = 'Clique de novo para confirmar';
        setTimeout(function () { armed = false; resetAll.textContent = 'Restaurar tudo ao padrão'; }, 3500);
        return;
      }
      armed = false;
      resetAll.textContent = 'Restaurar tudo ao padrão';
      R.reset(null).then(function (r) { toast(r.ok ? 'Configurações restauradas.' : r.error, !r.ok); });
    });
    var wiz = press(h('div', { class: 'btn small', text: 'Abrir o assistente de boas-vindas' }));
    wiz.addEventListener('click', function () { R.open('about:welcome'); });
    var el = h('div', {}, [
      h('div', { class: 'row' }, [h('div', { class: 'label' }, [h('b', { text: 'Versão' }), h('span', { text: 'Motor de páginas, JavaScript e rede próprios.' })]), ver]),
      h('div', { class: 'row' }, [h('div', { class: 'label' }, [h('b', { text: 'Pasta do perfil' }), h('span', { text: 'Configurações, cookies, cache, histórico e favoritos.' })]), prof]),
      h('div', { class: 'row' }, [h('div', { class: 'label' }, [h('b', { text: 'Recomeçar' }), h('span', { text: 'Volta todas as configurações ao padrão (não apaga dados).' })]),
        h('div', { class: 'inline' }, [wiz, resetAll])])
    ]);
    return { el: el, update: function () { ver.textContent = 'Rush ' + M.version; prof.textContent = M.profile; prof.title = M.profile; } };
  }

  // Navegador padrão: o Rush se registra no clique, e a escolha é feita na
  // tela do Windows que abre em seguida.
  function defaultBrowser() {
    var note = h('span');
    var make = press(h('div', { class: 'btn small primary', text: 'Tornar padrão…' }));
    var drop = press(h('div', { class: 'btn small', text: 'Tirar da lista do Windows' }));
    var acts = h('div', { class: 'inline' }, [drop, make]);
    var el = h('div', { class: 'row' }, [h('div', { class: 'label' }, [h('b', { text: 'Navegador padrão' }), note]), acts]);
    function draw(s) {
      acts.style.display = s.supported ? '' : 'none';
      drop.style.display = s.registered && !s.installed ? '' : 'none';
      make.style.display = s.default ? 'none' : '';
      note.textContent = !s.supported ? 'Escolha pelo sistema: aqui o Rush não sabe se registrar.'
        : s.default ? 'Os links dos outros programas abrem no Rush.'
        : s.registered && !s.here ? 'O Windows conhece outra cópia do Rush: ' + s.exe
        : s.registered ? 'O Rush já está na lista do Windows. Falta escolher por lá.'
        : 'Põe o Rush na lista do Windows e abre a tela de aplicativos padrão, onde você escolhe.';
    }
    function run(p, done) {
      p.then(function (r) {
        if (r.ok && r.value) draw(r.value);
        toast(r.ok ? done : r.error, !r.ok);
      });
    }
    make.addEventListener('click', function () { run(R.makeDefault(), 'Escolha o Rush na tela do Windows que abriu.'); });
    drop.addEventListener('click', function () { run(R.unregisterBrowser(), 'O Rush saiu da lista do Windows.'); });
    function refresh() { R.browserStatus().then(function (r) { if (r.ok) draw(r.value); }); }
    refresh();
    // A pessoa volta da tela do Windows com a escolha feita.
    window.addEventListener('focus', refresh);
    document.addEventListener('visibilitychange', function () { if (!document.hidden) refresh(); });
    return { el: el, update: function () {} };
  }

  // Lista das decisões gravadas no perfil (permissions.json): uma linha por
  // site, cada permissão com Permitir/Bloquear e o × que revoga.
  function sitePermissions() {
    var el = h('div', {});
    var sites = [];
    function draw() {
      el.textContent = '';
      if (!sites.length) {
        el.appendChild(h('div', { class: 'row' }, [h('div', { class: 'label' }, [
          h('b', { text: 'Nenhuma permissão gravada' }),
          h('span', { text: 'Quando um site pedir notificações, localização ou outra permissão, a sua escolha aparece aqui.' })])]));
        return;
      }
      sites.forEach(function (site) {
        var chips = h('div', { class: 'chips perms' });
        site.permissions.forEach(function (p) {
          var allow = h('div', { class: p.state === 'granted' ? 'on' : '', text: 'Permitir' });
          var block = h('div', { class: p.state === 'denied' ? 'on' : '', text: 'Bloquear' });
          allow.addEventListener('click', function () { change(R.setPermission(site.origin, p.kind, 'granted')); });
          block.addEventListener('click', function () { change(R.setPermission(site.origin, p.kind, 'denied')); });
          var x = press(h('span', { class: 'x', text: '×', title: 'Revogar (perguntar de novo)' }));
          x.addEventListener('click', function () {
            change(R.setPermission(site.origin, p.kind, null), p.label + ': revogada.');
          });
          chips.appendChild(h('span', { class: 'chip perm' }, [h('b', { text: p.label }), h('span', { class: 'seg mini' }, [allow, block]), x]));
        });
        var all = press(h('div', { class: 'btn small danger', text: 'Revogar tudo' }));
        all.addEventListener('click', function () {
          change(R.clearPermissions(site.origin), 'Permissões de ' + site.origin + ' revogadas.');
        });
        el.appendChild(h('div', { class: 'row col site' }, [
          h('div', { class: 'label' }, [h('b', { class: 'origin', text: site.origin }),
            h('span', { text: site.permissions.length === 1 ? '1 permissão' : site.permissions.length + ' permissões' })]),
          h('div', { class: 'inline' }, [chips, all])]));
      });
    }
    function got(r) {
      if (r && r.ok && r.value) {
        sites = r.value;
        draw();
      }
      return r;
    }
    function change(p, done) {
      p.then(function (r) {
        got(r);
        if (!r.ok) toast(r.error, true);
        else if (done) toast(done);
      });
    }
    function refresh() { R.permissions().then(got); }
    draw();
    refresh();
    // Decisões novas (a barra de permissão de outra aba) ao voltar para cá.
    document.addEventListener('visibilitychange', function () { if (!document.hidden) refresh(); });
    return { el: el, update: function () {} };
  }

  // Sites com zoom próprio (zoom.json); o × volta o site ao padrão.
  function siteZooms() {
    var chips = h('div', { class: 'chips' });
    var note = h('span', {});
    var el = h('div', { class: 'row col' }, [
      h('div', { class: 'label' }, [h('b', { text: 'Zoom por site' }), note]), chips]);
    function got(r) {
      if (!r.ok) return;
      note.textContent = r.value.length ? 'Lembrado em cada site; o × volta ao zoom padrão.'
        : 'Nenhum: todos os sites estão no zoom padrão.';
      chips.textContent = '';
      r.value.forEach(function (z) {
        var x = press(h('span', { class: 'x', text: '×', title: 'Voltar ao zoom padrão' }));
        x.addEventListener('click', function () { R.forgetZoom(z.site).then(got); });
        chips.appendChild(h('span', { class: 'chip' }, [z.site + ' · ' + z.percent + '%', x]));
      });
    }
    function refresh() { R.zooms().then(got); }
    refresh();
    document.addEventListener('visibilitychange', function () { if (!document.hidden) refresh(); });
    return { el: el, update: function () {} };
  }

  // Corretor: em que idiomas confere neste computador.
  function dictionaries() {
    var note = h('span', { text: 'Procurando…' });
    var el = h('div', { class: 'row' }, [h('div', { class: 'label' }, [h('b', { text: 'Idiomas conferidos' }), note])]);
    var seen = null;
    return { el: el, update: function () {
      var langs = S.privacy.languages.join();
      if (langs === seen) return;
      seen = langs;
      R.dictionaries().then(function (r) {
        var list = r.ok ? r.value : [];
        note.textContent = list.length ? list.join(', ') + '. São os seus idiomas preferidos que têm dicionário neste Windows.'
          : 'Nenhum: este Windows não tem dicionário dos seus idiomas preferidos. Instale o idioma em Configurações do Windows, Hora e idioma.';
      });
    } };
  }

  // Listas do bloqueador: o que cada uma tem, quando foi baixada e o total
  // de regras. Enquanto baixa (ou monta), pergunta de novo a cada segundo.
  function filterLists() {
    var total = h('span');
    var btn = press(h('div', { class: 'btn small', text: 'Atualizar agora' }));
    var list = h('div');
    var el = h('div', {}, [h('div', { class: 'row' }, [
      h('div', { class: 'label' }, [h('b', { text: 'Listas de filtros' }), total]), btn]), list]);
    var timer = 0, level = null;
    function ago(t) {
      if (!t) return 'ainda não baixada';
      var s = Math.max(0, Date.now() / 1000 - t);
      if (s < 90) return 'atualizada agora';
      if (s < 5400) return 'atualizada há ' + Math.round(s / 60) + ' min';
      if (s < 129600) return 'atualizada há ' + Math.round(s / 3600) + ' h';
      return 'atualizada há ' + Math.round(s / 86400) + ' dias';
    }
    function draw(st) {
      total.textContent = st.downloading ? 'Baixando as listas…' : st.network
        ? (st.network + st.cosmetic).toLocaleString('pt-BR') + ' regras, ' + (st.bytes / 1048576).toFixed(1).replace('.', ',') + ' MB de memória'
        : 'Nenhuma lista carregada ainda.';
      list.textContent = '';
      st.lists.forEach(function (l) {
        list.appendChild(h('div', { class: 'row' }, [
          h('div', { class: 'label' }, [h('b', { text: l.name }), h('span', { text: l.what })]),
          h('span', { class: l.error ? 'err' : 'dim', style: 'font-size:12px', title: l.url, text: l.error ? 'Falhou: ' + l.error : ago(l.updated) })]));
      });
    }
    function refresh() {
      clearTimeout(timer);
      R.call('adblock.status').then(function (st) {
        draw(st);
        if (st.downloading || !st.ready) timer = setTimeout(refresh, 1000);
      });
    }
    btn.addEventListener('click', function () {
      R.call('adblock.refresh').then(function () { setTimeout(refresh, 250); });
    });
    return {
      el: el,
      update: function () {
        var now = S.privacy.adblock + ' ' + S.privacy.adblock_lists.join(' ');
        if (now === level) return;
        level = now;
        if (S.privacy.adblock !== 'off') setTimeout(refresh, 250);
      }
    };
  }

  // Traços de 24x24, no estilo dos ícones da janela.
  var ICONS = {
    aparencia: '<path d="M12 3a9 9 0 0 0 0 18c1.7 0 2.2-1.2 1.6-2.4-.8-1.6.3-3.1 2-3.1h2.2A3.2 3.2 0 0 0 21 12.200C21 7 17 3 12 3z"/><path d="M7.500 11.500v.1M10 7.500v.1M15 7.800v.1"/>',
    inicio: '<path d="M4 11.500 12 4l8 7.500V20h-5.500v-5.500h-5V20H4z"/>',
    busca: '<circle cx="10.500" cy="10.500" r="6.500"/><path d="M15.500 15.500 21 21"/>',
    ortografia: '<path d="M3 15 7 4l4 11M4.500 11.500h5M12 17l3 3 6-7"/>',
    conteudo: '<path d="M6 3h8l4 4v14H6z"/><path d="M9 12h6M9 16h6"/>',
    bloqueador: '<circle cx="12" cy="12" r="9"/><path d="M5.600 5.600l12.800 12.800"/>',
    privacidade: '<path d="M12 3l8 3v6c0 4.500-3.200 7.800-8 9-4.800-1.200-8-4.500-8-9V6z"/>',
    senhas: '<circle cx="8" cy="15" r="4.500"/><path d="M11.200 11.800 20 3M16 7l3 3"/>',
    importar: '<path d="M14 4h6v16h-6M3 12h11M10 8l4 4-4 4"/>',
    permissoes: '<path d="M4 7h9M17 7h3M4 17h3M11 17h9"/><circle cx="15" cy="7" r="2"/><circle cx="9" cy="17" r="2"/>',
    downloads: '<path d="M12 4v11M7.500 10.500 12 15l4.500-4.500M4 20h16"/>',
    desempenho: '<path d="M13 3 5 13.500h6L10 21l8-10.500h-6z"/>',
    atalhos: '<path d="M3 6h18v12H3zM7 10v.1M11 10v.1M15 10v.1M8 14h8"/>',
    sobre: '<circle cx="12" cy="12" r="9"/><path d="M12 11v5M12 7.800v.1"/>'
  };

  function icon(id) {
    var el = h('span', { class: 'ico' });
    el.innerHTML = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">' + ICONS[id] + '</svg>';
    return el;
  }

  function build() {
    var main = document.getElementById('main');
    var nav = document.getElementById('navitems');
    SCHEMA.forEach(function (sec) {
      var resetLink = null;
      if (sec.key) {
        resetLink = h('a', { href: '#', style: 'float:right;font-size:12px;margin-top:8px', text: 'Restaurar padrões da seção' });
        resetLink.addEventListener('click', function (e) {
          e.preventDefault();
          R.reset(sec.key).then(function (r) { toast(r.ok ? 'Seção restaurada.' : r.error, !r.ok); });
        });
      }
      var el = h('div', { class: 'section', id: sec.id }, [resetLink, h('h2', { text: sec.title }), h('p', { class: 'lead', text: sec.lead })]);
      var navItem = press(h('div', { class: 'item' }, [icon(sec.id), sec.title]));
      navItem.addEventListener('click', function () { jump(sec.id); });
      nav.appendChild(navItem);
      var entry = { sec: sec, el: el, nav: navItem, rows: [], groups: [] };
      sec.groups.forEach(function (items) {
        var g = h('div', { class: 'group' });
        var grow = [];
        items.forEach(function (item) {
          var ctl, row;
          if (item.type === 'preview') {
            ctl = previewCtl = preview();
            row = h('div', { class: 'row col' }, [ctl.el]);
          } else if (item.type === 'shortcuts') {
            ctl = shortcuts();
            row = ctl.el;
            ctl.lines.forEach(function (l) {
              var r = { el: l.row, entry: entry, text: (l.a.label + ' atalho tecla ' + sec.title).toLowerCase(), update: function () {}, show: null };
              rows.push(r); entry.rows.push(r); grow.push(r);
            });
          } else if (item.type === 'about') {
            ctl = about();
            row = ctl.el;
          } else if (item.type === 'browser') {
            ctl = defaultBrowser();
            row = ctl.el;
          } else if (item.type === 'import') {
            row = h('div', {});
            rushImport(row, toast);
            ctl = { el: row, update: function () {} };
          } else if (item.type === 'permissions') {
            ctl = sitePermissions();
            row = ctl.el;
          } else if (item.type === 'zooms') {
            ctl = siteZooms();
            row = ctl.el;
          } else if (item.type === 'dictionaries') {
            ctl = dictionaries();
            row = ctl.el;
          } else if (item.type === 'filters') {
            ctl = filterLists();
            row = ctl.el;
          } else {
            ctl = control(item);
            var label = h('div', { class: 'label' }, [h('b', { text: item.label }), item.desc ? h('span', { text: item.desc }) : null]);
            row = h('div', { class: 'row' + (item.col ? ' col' : '') }, [label, ctl.el]);
          }
          g.appendChild(row);
          if (item.type !== 'shortcuts') {
            var r = { el: row, entry: entry, text: ((item.label || '') + ' ' + (item.desc || '') + ' ' + sec.title).toLowerCase(),
                      update: ctl.update, show: item.show || null };
            rows.push(r); entry.rows.push(r); grow.push(r);
          } else {
            rows.push({ el: h('span'), entry: entry, text: '', update: ctl.update, show: null, hiddenAlways: true });
          }
        });
        entry.groups.push({ el: g, rows: grow });
        el.appendChild(g);
      });
      main.appendChild(el);
      sections.push(entry);
    });
  }

  function jump(id) {
    var el = document.getElementById(id);
    if (!el) return;
    window.scrollTo(0, Math.max(0, el.offsetTop - 18));
    mark(id);
  }

  function mark(id) {
    sections.forEach(function (s) { s.nav.className = 'item' + (s.sec.id === id ? ' on' : ''); });
  }

  function onScroll() {
    var y = window.scrollY || 0;
    var cur = sections[0] && sections[0].sec.id;
    sections.forEach(function (s) { if (s.el.offsetTop - 80 <= y) cur = s.sec.id; });
    mark(cur);
  }

  function filter() {
    var q = document.getElementById('q').value.trim().toLowerCase();
    var any = false;
    sections.forEach(function (s) {
      var secAny = false;
      s.groups.forEach(function (g) {
        var gAny = false;
        g.rows.forEach(function (r) {
          var visible = (!r.show || r.show()) && (!q || r.text.indexOf(q) >= 0);
          r.el.className = r.el.className.replace(/ hidden/g, '') + (visible ? '' : ' hidden');
          if (visible) gAny = true;
        });
        g.el.className = 'group' + (gAny || (!q && !g.rows.length) ? '' : ' hidden');
        if (gAny) secAny = true;
      });
      var showSec = secAny || (!q && s.sec.key === null);
      s.el.className = 'section' + (showSec ? '' : ' hidden');
      if (showSec) any = true;
    });
    document.getElementById('empty').style.display = any ? 'none' : 'block';
  }

  function applyTheme() {
    var st = document.documentElement.style;
    var dark = T.dark;
    st.setProperty('--top', T.top);
    st.setProperty('--bottom', T.bottom);
    st.setProperty('--text', T.text);
    st.setProperty('--dim', T.dim);
    st.setProperty('--hover', T.hover);
    st.setProperty('--active', T.active);
    st.setProperty('--accent', T.accent);
    st.setProperty('--on-accent', T.onAccent);
    st.setProperty('--danger', T.danger);
    st.setProperty('--field', T.field);
    st.setProperty('--field-focus', T.fieldFocus);
    st.setProperty('--outline', T.outline);
    st.setProperty('--popup', T.popup);
    st.setProperty('--card', dark ? 'rgba(255,255,255,0.035)' : 'rgba(255,255,255,0.6)');
    st.setProperty('--card-line', dark ? 'rgba(255,255,255,0.07)' : 'rgba(0,0,0,0.08)');
    st.setProperty('--soft', dark ? 'rgba(255,255,255,0.06)' : 'rgba(0,0,0,0.05)');
    st.setProperty('--radius', Math.max(6, S.appearance.card_radius + 2) + 'px');
    st.setProperty('--ui', '"Segoe UI", system-ui, sans-serif');
    document.body.style.fontSize = (S.appearance.ui_font_size + 1) + 'px';
  }

  function render(settings, theme, meta) {
    var first = !S;
    S = settings; T = theme; M = meta;
    if (first) {
      build();
      document.getElementById('ver').textContent = 'Rush ' + M.version;
    }
    applyTheme();
    rows.forEach(function (r) { r.update(); });
    filter();
    if (first) {
      mark(sections[0].sec.id);
      var hash = '';
      try { hash = (location.hash || '').slice(1); } catch (e) {}
      if (hash) {
        jump(hash);
        // A janela posiciona a página no primeiro quadro: repete depois dele.
        setTimeout(function () { jump(hash); }, 60);
      }
    }
  }

  document.getElementById('q').addEventListener('input', filter);
  window.addEventListener('scroll', onScroll);
  document.addEventListener('mousedown', function (e) {
    // Fecha os menus de fonte ao clicar fora.
    var boxes = document.querySelectorAll('.fontbox.open');
    for (var i = 0; i < boxes.length; i++) {
      if (!boxes[i].contains(e.target)) boxes[i].className = 'fontbox';
    }
  });
  R.subscribe(render);
})();
