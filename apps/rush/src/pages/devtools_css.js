// Peças da interface das ferramentas de desenvolvedor que não dependem do
// resto do painel: menu suspenso, lista de sugestões, valores de CSS e o
// seletor de cor.
var DevUi = (function () {
  'use strict';

  function el(tag, cls, text) {
    var e = document.createElement(tag);
    if (cls) e.className = cls;
    if (text != null) e.textContent = String(text);
    return e;
  }

  // ------------------------------------------------------------ camada
  // Uma camada aberta por vez (menu ou seletor de cor): clique fora ou Esc
  // fecha.
  var layer = null;
  function closeLayer(ok) {
    if (!layer) return;
    var l = layer;
    layer = null;
    if (l.node.parentNode) l.node.parentNode.removeChild(l.node);
    if (l.done) l.done(ok !== false);
  }
  // `above`: topo de quem abriu (sem espaço embaixo, a camada termina nele).
  function openLayer(node, x, y, done, above) {
    closeLayer();
    document.body.appendChild(node);
    var w = node.offsetWidth, h = node.offsetHeight;
    var W = window.innerWidth, H = window.innerHeight;
    node.style.left = Math.max(4, Math.min(x, W - w - 4)) + 'px';
    // Sem espaço embaixo, abre para cima do ponto.
    node.style.top = Math.max(4, y + h + 4 > H ? Math.min((above == null ? y : above - 4) - h, H - h - 4) : y) + 'px';
    layer = { node: node, done: done };
  }
  document.addEventListener('mousedown', function (e) {
    if (layer && !layer.node.contains(e.target)) closeLayer();
  }, true);
  document.addEventListener('keydown', function (e) {
    if (!layer) return;
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      closeLayer(false);
    } else if (layer.node.className === 'menu') {
      menuKey(e);
    }
  }, true);

  // ------------------------------------------------------------ menu
  // `items`: { label, hint, on, off, fn } ou null (separador).
  function menu(x, y, items) {
    var m = el('div', 'menu');
    items.forEach(function (it) {
      if (!it) { m.appendChild(el('div', 'line')); return; }
      var r = el('div', 'mi' + (it.off ? ' off' : ''));
      r.appendChild(el('span', 'ck', it.on ? '✓' : ''));
      r.appendChild(el('span', 'lb', it.label));
      if (it.hint) r.appendChild(el('span', 'hint', it.hint));
      if (!it.off) {
        r.addEventListener('mouseenter', function () { mark(m, r); });
        r.addEventListener('click', function () { closeLayer(); it.fn(); });
      }
      m.appendChild(r);
    });
    openLayer(m, x, y);
  }
  function mark(m, r) {
    var all = m.querySelectorAll('.mi');
    for (var i = 0; i < all.length; i++) all[i].classList.toggle('at', all[i] === r);
  }
  function menuKey(e) {
    var rows = [].slice.call(layer.node.querySelectorAll('.mi')).filter(function (r) {
      return !r.classList.contains('off');
    });
    var at = rows.findIndex(function (r) { return r.classList.contains('at'); });
    if (e.key === 'ArrowDown') at = (at + 1) % rows.length;
    else if (e.key === 'ArrowUp') at = (at <= 0 ? rows.length : at) - 1;
    else if (e.key === 'Enter' && at >= 0) {
      e.preventDefault();
      e.stopPropagation();
      rows[at].click();
      return;
    } else return;
    e.preventDefault();
    e.stopPropagation();
    mark(layer.node, rows[at]);
  }

  // ------------------------------------------------------------ sugestões
  // `source(texto antes do cursor)` devolve { from, items } ou null.
  function suggest(inp, source) {
    var box = null, items = [], at = -1, from = 0, after = '';
    function hide() {
      if (box && box.parentNode) box.parentNode.removeChild(box);
      box = null;
      items = [];
      at = -1;
    }
    function paint() {
      if (!box) { box = el('div', 'sug'); document.body.appendChild(box); }
      while (box.firstChild) box.removeChild(box.firstChild);
      items.forEach(function (name, i) {
        var d = el('div', i === at ? 'on' : '', name);
        d.addEventListener('mousedown', function (e) {
          e.preventDefault();
          e.stopPropagation();
          at = i;
          accept();
        });
        box.appendChild(d);
        if (i === at && d.scrollIntoView) d.scrollIntoView({ block: 'nearest' });
      });
      var r = inp.getBoundingClientRect();
      var h = box.offsetHeight, w = box.offsetWidth;
      box.style.left = Math.max(4, Math.min(r.left, window.innerWidth - w - 4)) + 'px';
      box.style.top = (r.bottom + h + 4 > window.innerHeight ? Math.max(4, r.top - h - 2) : r.bottom + 2) + 'px';
    }
    function update() {
      var pos = inp.selectionStart == null ? inp.value.length : inp.selectionStart;
      var s = source(inp.value.slice(0, pos));
      if (!s || !s.items.length) { hide(); return; }
      from = s.from;
      after = s.after || '';
      items = s.items.slice(0, 80);
      at = -1;
      paint();
    }
    function accept() {
      if (at < 0) at = 0;
      var pos = inp.selectionStart == null ? inp.value.length : inp.selectionStart;
      var tail = inp.value.slice(pos);
      var word = items[at] + after, more = !!after;
      inp.value = inp.value.slice(0, from) + word + tail;
      var c = from + word.length;
      if (inp.setSelectionRange) inp.setSelectionRange(c, c);
      hide();
      inp.dispatchEvent(new Event('input'));
      // Depois do nome vêm as sugestões de valor.
      if (!more) hide();
    }
    inp.addEventListener('input', update);
    inp.addEventListener('blur', hide);
    inp.addEventListener('keydown', function (e) {
      if (!box) {
        if (e.key === 'ArrowDown') { e.preventDefault(); update(); }
        return;
      }
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        e.preventDefault();
        e.stopImmediatePropagation();
        at = e.key === 'ArrowDown' ? (at + 1) % items.length : (at <= 0 ? items.length : at) - 1;
        paint();
      } else if (e.key === 'Tab' || (e.key === 'Enter' && at >= 0)) {
        e.preventDefault();
        e.stopImmediatePropagation();
        accept();
      } else if (e.key === 'Escape') {
        e.preventDefault();
        e.stopImmediatePropagation();
        hide();
      }
    });
    return { update: update, hide: hide };
  }

  // ------------------------------------------------------------ CSS
  var NAMED = ('aliceblue antiquewhite aqua aquamarine azure beige bisque black blanchedalmond blue blueviolet brown ' +
    'burlywood cadetblue chartreuse chocolate coral cornflowerblue cornsilk crimson cyan darkblue darkcyan ' +
    'darkgoldenrod darkgray darkgreen darkgrey darkkhaki darkmagenta darkolivegreen darkorange darkorchid darkred ' +
    'darksalmon darkseagreen darkslateblue darkslategray darkslategrey darkturquoise darkviolet deeppink deepskyblue ' +
    'dimgray dimgrey dodgerblue firebrick floralwhite forestgreen fuchsia gainsboro ghostwhite gold goldenrod gray ' +
    'green greenyellow grey honeydew hotpink indianred indigo ivory khaki lavender lavenderblush lawngreen ' +
    'lemonchiffon lightblue lightcoral lightcyan lightgoldenrodyellow lightgray lightgreen lightgrey lightpink ' +
    'lightsalmon lightseagreen lightskyblue lightslategray lightslategrey lightsteelblue lightyellow lime limegreen ' +
    'linen magenta maroon mediumaquamarine mediumblue mediumorchid mediumpurple mediumseagreen mediumslateblue ' +
    'mediumspringgreen mediumturquoise mediumvioletred midnightblue mintcream mistyrose moccasin navajowhite navy ' +
    'oldlace olive olivedrab orange orangered orchid palegoldenrod palegreen paleturquoise palevioletred papayawhip ' +
    'peachpuff peru pink plum powderblue purple rebeccapurple red rosybrown royalblue saddlebrown salmon sandybrown ' +
    'seagreen seashell sienna silver skyblue slateblue slategray slategrey snow springgreen steelblue tan teal ' +
    'thistle tomato turquoise violet wheat white whitesmoke yellow yellowgreen').split(' ');
  var isNamed = {};
  NAMED.forEach(function (n) { isNamed[n] = 1; });
  var COLOR_RE = /#[0-9a-f]{3,8}\b|\b(?:rgb|hsl|hwb|lab|lch|oklab|oklch)a?\([^()]*\)|[a-z]+(?![\w(-])/gi;

  // Pedaços de `text` que são cores: [{ at, text }].
  function colorsIn(text) {
    var out = [], m;
    if (/url\(|^["']/i.test(text)) return out;
    COLOR_RE.lastIndex = 0;
    while ((m = COLOR_RE.exec(text))) {
      var t = m[0], before = text.charAt(m.index - 1);
      if (before === '-' || before === '_' || /\w/.test(before)) continue;
      if (/^[a-z]+$/i.test(t) && !isNamed[t.toLowerCase()] && t.toLowerCase() !== 'transparent') continue;
      out.push({ at: m.index, text: t });
    }
    return out;
  }

  // O motor resolve a cor; aqui só se lê o `rgb()` calculado.
  var probe = null;
  function parseColor(text) {
    if (!probe) {
      probe = el('i');
      probe.style.position = 'fixed';
      probe.style.left = '-99px';
      document.body.appendChild(probe);
    }
    probe.style.color = '';
    probe.style.color = text;
    if (!probe.style.color) return null;
    var m = /rgba?\(\s*([\d.]+)[,\s]+([\d.]+)[,\s]+([\d.]+)(?:\s*[,/]\s*([\d.]+)(%?))?/.exec(getComputedStyle(probe).color);
    if (!m) return null;
    return { r: +m[1], g: +m[2], b: +m[3], a: m[4] == null ? 1 : m[5] ? m[4] / 100 : +m[4] };
  }

  function toHsv(c) {
    var r = c.r / 255, g = c.g / 255, b = c.b / 255;
    var max = Math.max(r, g, b), min = Math.min(r, g, b), d = max - min, h = 0;
    if (d) {
      if (max === r) h = ((g - b) / d + 6) % 6;
      else if (max === g) h = (b - r) / d + 2;
      else h = (r - g) / d + 4;
    }
    return { h: h * 60, s: max ? d / max : 0, v: max, a: c.a };
  }
  function toRgb(c) {
    function f(n) {
      var k = (n + c.h / 60) % 6;
      return Math.round(255 * (c.v - c.v * c.s * Math.max(0, Math.min(k, 4 - k, 1))));
    }
    return { r: f(5), g: f(3), b: f(1), a: c.a };
  }
  function hex2(n) { return (n < 16 ? '0' : '') + n.toString(16); }
  function round(n, k) { return Math.round(n * k) / k; }
  var FORMATS = ['hex', 'rgb', 'hsl'];
  function format(c, how) {
    var k = toRgb(c), a = round(c.a, 100);
    if (how === 'rgb') {
      return a < 1 ? 'rgba(' + k.r + ', ' + k.g + ', ' + k.b + ', ' + a + ')' : 'rgb(' + k.r + ', ' + k.g + ', ' + k.b + ')';
    }
    if (how === 'hsl') {
      var l = c.v * (1 - c.s / 2);
      var s = l === 0 || l === 1 ? 0 : (c.v - l) / Math.min(l, 1 - l);
      var t = Math.round(c.h) % 360 + ', ' + Math.round(s * 100) + '%, ' + Math.round(l * 100) + '%';
      return a < 1 ? 'hsla(' + t + ', ' + a + ')' : 'hsl(' + t + ')';
    }
    return '#' + hex2(k.r) + hex2(k.g) + hex2(k.b) + (a < 1 ? hex2(Math.round(c.a * 255)) : '');
  }

  // Seletor de cor junto de `anchor`. `live(texto)` a cada mudança;
  // `done(texto ou null)` ao fechar (null = Esc, volta ao que era).
  function picker(anchor, text, live, done) {
    var start = parseColor(text) || { r: 0, g: 0, b: 0, a: 1 };
    var c = toHsv(start);
    var how = /^rgb/i.test(text) ? 'rgb' : /^hsl/i.test(text) ? 'hsl' : 'hex';
    var moved = false;
    var box = el('div', 'picker');
    var sv = el('div', 'sv'), white = el('div', 'w'), black = el('div', 'b'), dot = el('i', 'knob');
    sv.appendChild(white);
    white.appendChild(black);
    sv.appendChild(dot);
    var hue = el('div', 'bar1 hue'), hk = el('i', 'knob');
    hue.appendChild(hk);
    var alpha = el('div', 'bar1 alpha'), af = el('div', 'fill1'), ak = el('i', 'knob');
    alpha.appendChild(af);
    alpha.appendChild(ak);
    var foot = el('div', 'foot1');
    var now = el('span', 'now'), was = el('span', 'now');
    was.style.background = text;
    was.title = 'Cor de antes';
    var inp = el('input', 'field mono');
    inp.spellcheck = false;
    var fmt = el('div', 'chip', how.toUpperCase());
    fmt.title = 'Trocar o formato';
    foot.appendChild(was);
    foot.appendChild(now);
    foot.appendChild(inp);
    foot.appendChild(fmt);
    [sv, hue, alpha, foot].forEach(function (n) { box.appendChild(n); });

    function paint(typing) {
      var pure = format({ h: c.h, s: 1, v: 1, a: 1 }, 'hex');
      var opaque = format({ h: c.h, s: c.s, v: c.v, a: 1 }, 'hex');
      sv.style.backgroundColor = pure;
      dot.style.left = c.s * 100 + '%';
      dot.style.top = (1 - c.v) * 100 + '%';
      dot.style.background = opaque;
      hk.style.left = c.h / 3.6 + '%';
      hk.style.background = pure;
      ak.style.left = c.a * 100 + '%';
      ak.style.background = opaque;
      af.style.background = 'linear-gradient(to right, transparent, ' + opaque + ')';
      now.style.background = format(c, 'rgb');
      if (!typing) inp.value = format(c, how);
    }
    function changed(typing) {
      moved = true;
      paint(typing);
      live(typing ? inp.value.trim() : format(c, how));
    }
    function drag(node, fn) {
      node.addEventListener('mousedown', function (e) {
        e.preventDefault();
        var r = node.getBoundingClientRect();
        function at(ev) {
          fn(Math.max(0, Math.min(1, (ev.clientX - r.left) / r.width)),
            Math.max(0, Math.min(1, (ev.clientY - r.top) / r.height)));
          changed();
        }
        function up() {
          document.removeEventListener('mousemove', at);
          document.removeEventListener('mouseup', up);
        }
        document.addEventListener('mousemove', at);
        document.addEventListener('mouseup', up);
        at(e);
      });
    }
    drag(sv, function (x, y) { c.s = x; c.v = 1 - y; });
    drag(hue, function (x) { c.h = Math.min(359.9, x * 360); });
    drag(alpha, function (x) { c.a = round(x, 100); });
    was.addEventListener('click', function () { c = toHsv(start); changed(); });
    fmt.addEventListener('click', function () {
      how = FORMATS[(FORMATS.indexOf(how) + 1) % FORMATS.length];
      fmt.textContent = how.toUpperCase();
      changed();
    });
    inp.addEventListener('input', function () {
      var p = parseColor(inp.value.trim());
      if (!p) return;
      c = toHsv(p);
      changed(true);
    });
    inp.addEventListener('keydown', function (e) {
      if (e.key === 'Enter') { e.preventDefault(); closeLayer(); }
    });
    paint();
    var r = anchor.getBoundingClientRect();
    openLayer(box, r.left, r.bottom + 4, function (ok) {
      done(!moved ? undefined : ok ? inp.value.trim() || format(c, how) : null);
    }, r.top);
  }

  // Palavras-chave por propriedade (o que se digita com mais frequência).
  var WIDE = 'inherit initial unset revert';
  var SIZES = 'auto min-content max-content fit-content';
  var LINES = 'none solid dashed dotted double groove ridge inset outset hidden';
  var ALIGN = 'normal start end center flex-start flex-end stretch space-between space-around space-evenly';
  var ITEMS = 'normal start end center flex-start flex-end stretch baseline';
  var BLENDS = 'normal multiply screen overlay darken lighten color-dodge color-burn hard-light soft-light difference ' +
    'exclusion hue saturation color luminosity';
  var FLOWS = 'visible hidden clip scroll auto';
  var IMAGES = 'none linear-gradient() radial-gradient() conic-gradient() repeating-linear-gradient() url()';
  var VALUES = {
    'display': 'block inline inline-block flex inline-flex grid inline-grid none contents flow-root table table-cell ' +
      'table-row list-item',
    'position': 'static relative absolute fixed sticky',
    'float': 'none left right', 'clear': 'none left right both',
    'visibility': 'visible hidden collapse',
    'overflow': FLOWS, 'overflow-x': FLOWS, 'overflow-y': FLOWS,
    'flex-direction': 'row row-reverse column column-reverse', 'flex-wrap': 'nowrap wrap wrap-reverse',
    'justify-content': ALIGN, 'align-content': ALIGN, 'place-content': ALIGN,
    'align-items': ITEMS, 'align-self': 'auto ' + ITEMS, 'justify-items': ITEMS, 'justify-self': 'auto ' + ITEMS,
    'place-items': ITEMS, 'place-self': 'auto ' + ITEMS,
    'grid-auto-flow': 'row column dense', 'grid-template-columns': 'none repeat() minmax() auto min-content max-content',
    'grid-template-rows': 'none repeat() minmax() auto min-content max-content',
    'box-sizing': 'border-box content-box',
    'width': SIZES, 'height': SIZES, 'min-width': SIZES, 'min-height': SIZES,
    'max-width': 'none ' + SIZES, 'max-height': 'none ' + SIZES,
    'margin': 'auto', 'margin-left': 'auto', 'margin-right': 'auto', 'margin-top': 'auto', 'margin-bottom': 'auto',
    'top': 'auto', 'right': 'auto', 'bottom': 'auto', 'left': 'auto', 'inset': 'auto', 'z-index': 'auto',
    'text-align': 'left right center justify start end', 'text-transform': 'none uppercase lowercase capitalize',
    'text-decoration': 'none underline overline line-through', 'text-decoration-line': 'none underline overline line-through',
    'text-decoration-style': 'solid double dotted dashed wavy', 'text-overflow': 'clip ellipsis',
    'white-space': 'normal nowrap pre pre-wrap pre-line break-spaces', 'word-break': 'normal break-all keep-all break-word',
    'overflow-wrap': 'normal break-word anywhere', 'hyphens': 'none manual auto',
    'vertical-align': 'baseline top middle bottom sub super text-top text-bottom',
    'font-weight': 'normal bold lighter bolder 100 200 300 400 500 600 700 800 900',
    'font-style': 'normal italic oblique', 'font-variant': 'normal small-caps',
    'font-family': 'sans-serif serif monospace cursive system-ui',
    'font-size': 'small medium large x-large xx-large smaller larger', 'line-height': 'normal',
    'list-style': 'none disc circle square decimal', 'list-style-type': 'none disc circle square decimal lower-alpha upper-alpha lower-roman upper-roman',
    'list-style-position': 'inside outside',
    'cursor': 'auto default pointer text move grab grabbing not-allowed wait progress help crosshair zoom-in zoom-out ' +
      'col-resize row-resize ew-resize ns-resize none',
    'pointer-events': 'auto none', 'user-select': 'auto none text all', 'resize': 'none both horizontal vertical',
    'object-fit': 'fill contain cover none scale-down', 'object-position': 'center top bottom left right',
    'background-size': 'auto cover contain', 'background-repeat': 'repeat no-repeat repeat-x repeat-y space round',
    'background-position': 'center top bottom left right', 'background-attachment': 'scroll fixed local',
    'background-clip': 'border-box padding-box content-box text', 'background-origin': 'border-box padding-box content-box',
    'background-image': IMAGES, 'background': IMAGES,
    'border-style': LINES, 'border': LINES, 'border-top': LINES, 'border-right': LINES, 'border-bottom': LINES,
    'border-left': LINES, 'outline': LINES, 'outline-style': LINES, 'border-collapse': 'collapse separate',
    'mix-blend-mode': BLENDS, 'background-blend-mode': BLENDS, 'isolation': 'auto isolate',
    'transform': 'none translate() translateX() translateY() scale() rotate() skew() matrix()',
    'transform-origin': 'center top bottom left right', 'transform-style': 'flat preserve-3d',
    'backface-visibility': 'visible hidden',
    'filter': 'none blur() brightness() contrast() drop-shadow() grayscale() hue-rotate() invert() opacity() saturate() sepia()',
    'backdrop-filter': 'none blur() brightness() contrast() grayscale() saturate()',
    'transition': 'none all ease linear ease-in ease-out ease-in-out cubic-bezier()',
    'transition-timing-function': 'ease linear ease-in ease-out ease-in-out cubic-bezier() steps()',
    'animation-timing-function': 'ease linear ease-in ease-out ease-in-out cubic-bezier() steps()',
    'animation-direction': 'normal reverse alternate alternate-reverse', 'animation-fill-mode': 'none forwards backwards both',
    'animation-play-state': 'running paused', 'animation-iteration-count': 'infinite',
    'scroll-behavior': 'auto smooth', 'scroll-snap-type': 'none x y both mandatory proximity',
    'scroll-snap-align': 'none start end center', 'touch-action': 'auto none pan-x pan-y manipulation',
    'table-layout': 'auto fixed', 'direction': 'ltr rtl', 'writing-mode': 'horizontal-tb vertical-rl vertical-lr',
    'color-scheme': 'normal light dark', 'appearance': 'none auto', 'content': 'none normal attr() counter()',
    'aspect-ratio': 'auto', 'contain': 'none strict content size layout style paint', 'will-change': 'auto transform opacity',
    'clip-path': 'none circle() ellipse() inset() polygon()', 'box-shadow': 'none inset', 'text-shadow': 'none'
  };
  // Começo primeiro, depois quem só contém o texto.
  function rank(list, q) {
    q = q.toLowerCase();
    var a = [], b = [];
    list.forEach(function (n) {
      var i = n.indexOf(q);
      if (n === q) return;
      if (i === 0) a.push(n);
      else if (i > 0 && q.length > 1) b.push(n);
    });
    return a.concat(b);
  }
  function valuesOf(prop) {
    var list = (VALUES[prop] || '').split(' ').filter(Boolean);
    if (/color|^background$|^border|shadow|^outline|^fill$|^stroke$/.test(prop) && !/(style|width|radius|collapse|spacing)$/.test(prop)) {
      list = list.concat(['transparent', 'currentcolor'], NAMED);
    }
    return list.concat(WIDE.split(' '), ['var()', 'calc()']);
  }
  function valueSource(prop) {
    return function (before) {
      var m = /[-\w]*$/.exec(before);
      var word = m[0];
      if (!word && before.trim()) return null;
      return { from: before.length - word.length, items: rank(valuesOf(prop), word) };
    };
  }
  // `nome: valor` num campo só.
  function declSource(names) {
    return function (before) {
      var i = before.indexOf(':');
      if (i < 0) {
        var w = before.replace(/^\s+/, '');
        return w ? { from: before.length - w.length, items: rank(names, w), after: ': ' } : null;
      }
      var s = valueSource(before.slice(0, i).trim().toLowerCase())(before.slice(i + 1).replace(/^\s+/, ' '));
      if (!s) return null;
      var word = /[-\w]*$/.exec(before)[0];
      s.from = before.length - word.length;
      return s;
    };
  }

  return {
    menu: menu, close: closeLayer, suggest: suggest, picker: picker, colorsIn: colorsIn,
    valueSource: valueSource, declSource: declSource
  };
})();
