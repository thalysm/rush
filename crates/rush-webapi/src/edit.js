  // Edição de texto rico (`contenteditable`), área de transferência e
  // `execCommand`. Colado depois de `dom.js`: usa a seleção e o `Range` de
  // lá. A posição na tela (cursor, setas, o que Backspace apaga) é de
  // edit.rs; aqui só a árvore muda.
  var Editing = (function () {
  var BLOCK = /^(ADDRESS|ARTICLE|ASIDE|BLOCKQUOTE|CENTER|DD|DETAILS|DIALOG|DIV|DL|DT|FIELDSET|FIGCAPTION|FIGURE|FOOTER|FORM|H[1-6]|HEADER|HR|LI|MAIN|NAV|OL|P|PRE|SECTION|SUMMARY|TABLE|TBODY|TD|TFOOT|TH|THEAD|TR|UL)$/;
  var CELL = /^(TD|TH|LI|DD|DT|CAPTION|TABLE|TBODY|TR|THEAD|TFOOT|UL|OL|DL)$/;
  var ATOM = /^(BR|IMG|VIDEO|AUDIO|CANVAS|IFRAME|OBJECT|EMBED|SVG|INPUT|TEXTAREA|SELECT|BUTTON|HR)$/i;
  var NBSP = '\u00a0';
  function isEl(n) { return !!n && n.nodeType === 1; }
  function isText(n) { return !!n && (n.nodeType === 3 || n.nodeType === 4); }
  function isBr(n) { return isEl(n) && n.localName === 'br'; }
  function isAtom(n) { return isEl(n) && (ATOM.test(n.nodeName) || n.getAttribute('contenteditable') === 'false'); }
  function isBlock(n) { return isEl(n) && (BLOCK.test(n.nodeName) || !/^(B|I|U|S|EM|STRONG|FONT|BR|IMG|CODE|SUB|SUP|STRIKE|MARK|SMALL)$/.test(n.nodeName) && n.isConnected && N.editStyle(n)[0]); }
  function keepsSpaces(n) { n = isEl(n) ? n : n.parentNode; return isEl(n) && n.isConnected && N.editStyle(n)[1]; }
  function plainOnly(root) { return (root.getAttribute('contenteditable') || '').toLowerCase() === 'plaintext-only'; }
  function blockOf(n, root) {
    while (n && n !== root && !isBlock(n)) n = n.parentNode;
    return n || root;
  }
  function unwrapEl(el) { var p = el.parentNode; while (el.firstChild) p.insertBefore(el.firstChild, el); p.removeChild(el); }
  function clearIds(el) { el.removeAttribute('id'); return el; }

  // Algo dentro de `n` aparece?
  function shows(n) {
    if (isText(n)) return keepsSpaces(n) ? n.data.length > 0 : /[^ \t\n\r\f]/.test(n.data);
    if (!isEl(n) && (!n || n.nodeType !== 11)) return false;
    if (isAtom(n)) return true;
    for (var c = n.firstChild; c; c = c.nextSibling) if (shows(c)) return true;
    return false;
  }
  // Folha visível antes (ou depois) de `n` no mesmo bloco, ou `null`.
  function neighbour(n, back, block) {
    for (;;) {
      var s = back ? n.previousSibling : n.nextSibling;
      if (!s) { n = n.parentNode; if (!n || n === block || isBlock(n)) return null; continue; }
      n = s;
      if (isBlock(n)) return null;
      while (!isAtom(n) && (back ? n.lastChild : n.firstChild)) { n = back ? n.lastChild : n.firstChild; if (isBlock(n)) return null; }
      if (isAtom(n) || isText(n) && n.data.length) return n;
    }
  }

  // --------------------------------------------------------- desfazer
  // Cada comando guarda as mudanças que fez na árvore, vistas por um
  // MutationObserver próprio, e a seleção antes e depois.
  var histories = new WeakMap();
  var EditMO = G.MutationObserver, moObserve = EditMO.prototype.observe, moTake = EditMO.prototype.takeRecords, moStop = EditMO.prototype.disconnect;
  function historyOf(root) {
    var h = histories.get(root);
    if (!h) { h = { undo: [], redo: [], open: false }; histories.set(root, h); }
    return h;
  }
  function selPoints() { var a = selAt(true), f = selAt(false); return a[0] && [a[0], a[1], f[0], f[1]]; }
  function setSel(p) { if (p && p[0].isConnected && p[2].isConnected) selNew(p[0], Math.min(p[1], lenOf(p[0])), p[2], Math.min(p[3], lenOf(p[2]))); }
  function caretTo(n, o) { selNew(n, o, n, o); }
  function changesOf(recs) {
    var last = new Map(), out = [];
    for (var i = recs.length - 1; i >= 0; i--) {
      var r = recs[i], t = r.target;
      if (r.type === 'childList') { out.push({ t: t, add: Array.from(r.addedNodes), cut: Array.from(r.removedNodes), next: r.nextSibling, prev: r.previousSibling }); continue; }
      var by = last.get(t), k = r.type === 'attributes' ? '@' + (r.attributeNamespace || '') + ' ' + r.attributeName : '#';
      if (!by) { by = Object.create(null); last.set(t, by); }
      var now = k in by ? by[k] : k === '#' ? t.data : t.getAttributeNS(r.attributeNamespace, r.attributeName);
      by[k] = r.oldValue;
      out.push({ t: t, attr: k === '#' ? null : [r.attributeNamespace, r.attributeName], was: r.oldValue, now: now });
    }
    return out.reverse();
  }
  function applyChange(c, back) {
    if (c.add) {
      var gone = back ? c.add : c.cut, born = back ? c.cut : c.add;
      gone.forEach(function (n) { if (n.parentNode === c.t) c.t.removeChild(n); });
      var ref = c.next && c.next.parentNode === c.t ? c.next : c.prev && c.prev.parentNode === c.t ? c.prev.nextSibling : null;
      born.forEach(function (n) { c.t.insertBefore(n, ref); });
      return;
    }
    var v = back ? c.was : c.now;
    if (!c.attr) c.t.data = v;
    else if (v === null) c.t.removeAttributeNS(c.attr[0], c.attr[1]);
    else c.t.setAttributeNS(c.attr[0], c.attr[1], v);
  }
  function recorded(root, kind, fn) {
    var mo = new EditMO(function () {}), before = selPoints(), h = historyOf(root);
    moObserve.call(mo, root, { subtree: true, childList: true, characterData: true, characterDataOldValue: true, attributes: true, attributeOldValue: true });
    try { fn(); } finally { var recs = moTake.call(mo); moStop.call(mo); }
    if (!recs.length) return;
    var list = changesOf(recs), after = selPoints(), top = h.undo[h.undo.length - 1];
    h.redo.length = 0;
    // Letras seguidas voltam juntas, uma palavra por vez.
    var same = top && h.open && top.kind === kind && /^(insertText|deleteContent\w+|insertCompositionText)$/.test(kind) &&
      before && top.after && before[0] === top.after[0] && before[1] === top.after[1] && before[2] === top.after[2] && before[3] === top.after[3];
    if (same && !(kind === 'insertText' && after && isText(after[2]) && /\s\S$/.test(after[2].data.slice(0, after[3])))) {
      top.list = top.list.concat(list); top.after = after;
    } else {
      h.undo.push({ kind: kind, list: list, before: before, after: after });
      if (h.undo.length > 200) h.undo.shift();
    }
    h.open = true;
  }
  function timeTravel(root, back) {
    var h = historyOf(root), e = (back ? h.undo : h.redo).pop();
    if (!e) return;
    h.open = false;
    try {
      (back ? e.list.slice().reverse() : e.list).forEach(function (c) { applyChange(c, back); });
      (back ? h.redo : h.undo).push(e);
      setSel(back ? e.before : e.after);
    } catch (_) { h.undo.length = h.redo.length = 0; }
  }

  // --------------------------------------------------------- espaços
  // Num texto que junta espaços, o que a pessoa digita só aparece se um
  // vizinho não partir: as mesmas trocas por U+00A0 do Chrome.
  function rebalance(t, at) {
    if (!isText(t) || keepsSpaces(t)) return;
    var d = t.data, a = at, b = at;
    while (a > 0 && /[ \u00a0\t\n]/.test(d[a - 1])) a--;
    while (b < d.length && /[ \u00a0\t\n]/.test(d[b])) b++;
    if (a === b) return;
    var block = null, p = a === 0 && neighbour(t, true, block), n = b === d.length && neighbour(t, false, block);
    var first = a === 0 && (!p || isBr(p) || isText(p) && /[ \t\n]$/.test(p.data)), last = b === d.length && (!n || isBr(n));
    var out = '', space = false;
    for (var i = a; i < b; i++) {
      if (space || i === a && first || i === b - 1 && last) { out += NBSP; space = false; } else { out += ' '; space = true; }
    }
    if (out !== d.slice(a, b)) t.replaceData(a, b - a, out);
  }

  // --------------------------------------------------------- texto
  function placeholder(block) {
    if (!shows(block) && !(isEl(block) && block.querySelector('br'))) {
      while (block.lastChild && !isEl(block.lastChild)) block.removeChild(block.lastChild);
      var n = block;
      while (isEl(n.lastChild) && !isAtom(n.lastChild)) n = n.lastChild;
      n.appendChild(D.createElement('br'));
      return n;
    }
    return null;
  }
  // O `<br>` que só segura a linha de um bloco vazio.
  function dropHolder(block) {
    var brs = block.querySelectorAll ? block.querySelectorAll('br') : [];
    if (brs.length === 1 && !shownBesides(block, brs[0])) { brs[0].parentNode.removeChild(brs[0]); return true; }
    return false;
  }
  function shownBesides(n, skip) {
    if (n === skip) return false;
    if (!isEl(n) || isAtom(n)) return shows(n);
    for (var c = n.firstChild; c; c = c.nextSibling) if (shownBesides(c, skip)) return true;
    return false;
  }
  // Só tem, no máximo, o `<br>` que segura a linha.
  function hollow(n) {
    var brs = n.querySelectorAll('br');
    return brs.length < 2 && !shownBesides(n, brs[0] || null);
  }
  // O nó de texto e a posição em que se digita no ponto.
  function textSpot(n, o) {
    if (isText(n)) return [n, o];
    var p = n.childNodes[o - 1], x = n.childNodes[o];
    while (p && isEl(p) && !isAtom(p) && !isBlock(p) && p.localName !== 'a' && p.lastChild) p = p.lastChild;
    if (p && isText(p)) return [p, p.length];
    if (x && isText(x)) return [x, 0];
    return null;
  }
  var typing = null;
  function typingNow() {
    if (!typing) return null;
    var f = selAt(false);
    if (f[0] !== typing.at[0] || f[1] !== typing.at[1]) typing = null;
    return typing;
  }
  function putText(root, text, raw) {
    var p = selAt(false), n = p[0], o = p[1], style = typingNow();
    if (isEl(n) && !isAtom(n)) {
      // Entre dois blocos se escreve dentro de um deles.
      var up = n.childNodes[o - 1], down = n.childNodes[o];
      if (isLooseBlock(down) && !isAtom(down) && !(up && !isBlock(up) && shows(up))) { p = deepen(n, o, false); n = p[0]; o = p[1]; }
      else if (!down && isLooseBlock(up) && !isAtom(up)) { p = deepen(n, o, true); n = p[0]; o = p[1]; }
    }
    var spot = textSpot(n, o), t, block = blockOf(n, root);
    if (spot && !style) {
      t = spot[0]; o = spot[1];
      // Espaços do código no fim da linha, que não aparecem, dão lugar.
      if (o < t.length && !/[^ \t\n]/.test(t.data.slice(o)) && !keepsSpaces(t) && !neighbour(t, false, block)) t.deleteData(o, t.length - o);
      if (o === t.length && /[ \t\n]$/.test(t.data) && !keepsSpaces(t) && (function (x) { return !x || isBr(x); })(neighbour(t, false, block))) {
        o = t.data.replace(/[ \t\n]+$/, '').length;
        t.deleteData(o, t.length - o);
      } else if (o && !/[^ \t\n]/.test(t.data.slice(0, o)) && !keepsSpaces(t) && (function (x) { return !x || isBr(x); })(neighbour(t, true, block))) {
        t.deleteData(0, o); o = 0;
      }
      // No fim de um link, o texto novo fica fora dele.
      var link = o === t.length && t.parentNode.closest('a[href]');
      if (link && root.contains(link) && link !== root && endLeaf(link) === t) {
        t = D.createTextNode('');
        link.parentNode.insertBefore(t, link.nextSibling);
        if (isText(t.nextSibling)) { var nx = t.nextSibling; t.parentNode.removeChild(t); t = nx; }
        o = 0;
      }
      t.insertData(o, text);
    } else {
      t = D.createTextNode(text);
      if (spot) { n = spot[0]; o = spot[1]; }
      if (isText(n)) {
        var ref = o === 0 ? n : o === n.length ? n.nextSibling : n.splitText(o);
        n.parentNode.insertBefore(t, ref);
      } else {
        while (isAtom(n)) { o = indexOf(n); n = n.parentNode; }
        n.insertBefore(t, n.childNodes[o] || null);
      }
      o = 0;
      var holder = isBr(t.nextSibling) && !neighbour(t.nextSibling, false, block) && t.nextSibling;
      if (holder) holder.parentNode.removeChild(holder);
      if (style) {
        typing = null;
        // Os elementos que a exclusão esvaziou voltam em volta do texto.
        (style.shells || []).forEach(function (el) { wrapText(t, el.cloneNode(false)); }); for (var k in style.set) styleText(root, t, k, style.set[k]); }
    }
    var end = o + text.length;
    if (!raw) { rebalance(t, o); if (text.length > 1) rebalance(t, end); }
    caretTo(t, end);
    return t;
  }
  function insertText(root, text) {
    removeSel(root);
    var lines = text.split(/\r\n?|\n/);
    if (lines.length > 1 && plainOnly(root)) { putText(root, lines.join('\n'), true); return; }
    lines.forEach(function (l, i) {
      if (i) insertParagraph(root);
      if (l) {
        // Tabulações e espaços colados aparecem como foram copiados.
        if (!keepsSpaces(selAt(false)[0]) && l.length > 1) l = l.replace(/\t/g, '    ').replace(/ {2,}/g, function (s) { return s.replace(/ (?= )/g, NBSP); });
        putText(root, l);
      }
    });
  }
  function removeSel(root) { var r = selNow(); if (r && !r.collapsed) removeRange(root, r.cloneRange()); }

  // Tira do lugar elementos que a exclusão esvaziou, de `n` para cima.
  function prune(n, stop) {
    while (n && n !== stop && !isBlock(n) && n.parentNode && !(isText(n) ? n.length : shows(n) || n.querySelector && n.querySelector('br'))) {
      var p = n.parentNode, i = indexOf(n);
      p.removeChild(n);
      n = p;
      if (n === stop || isBlock(n)) return [p, i];
      if (shows(n)) return [p, i];
    }
    return null;
  }
  // Desce o ponto até a folha: `(raiz, 0)` é o começo do primeiro texto.
  function deepen(n, o, end) {
    if (isText(n) || isAtom(n)) return [n, o];
    var c = n.childNodes[end ? o - 1 : o];
    if (!c || isAtom(c)) return [n, o];
    while (!isAtom(c) && (end ? c.lastChild : c.firstChild)) c = end ? c.lastChild : c.firstChild;
    if (isAtom(c)) return [c.parentNode, indexOf(c) + (end ? 1 : 0)];
    return [c, end ? lenOf(c) : 0];
  }
  function cellOf(n, root) { while (n && n !== root && !/^(TD|TH)$/.test(n.nodeName)) n = n.parentNode; return n && n !== root ? n : null; }
  function removeRange(root, r) {
    var a = deepen(r.startContainer, r.startOffset, false), b = deepen(r.endContainer, r.endOffset, true);
    if (N.cmpPoints(a[0], a[1], b[0], b[1]) > 0) { a = [r.startContainer, r.startOffset]; b = [r.endContainer, r.endOffset]; }
    r.setStart(a[0], a[1]); r.setEnd(b[0], b[1]);
    var sn = a[0], so = a[1], en = b[0], shells = [];
    for (var w = isText(sn) ? sn.parentNode : sn; isEl(w) && w !== root && !isBlock(w); w = w.parentNode) shells.push(w);
    var sc = cellOf(sn, root), ec = cellOf(en, root);
    if (sc !== ec && (sc || ec)) {
      // A tabela fica: cada célula só perde o que tem dentro.
      var table = (sc || ec).closest('table');
      if (sc && ec && table === ec.closest('table')) {
        Array.from(table.querySelectorAll('td,th')).forEach(function (cell) {
          if (!r.intersectsNode(cell)) return;
          var k = new Range();
          k.selectNodeContents(cell);
          if (cell === sc) k.setStart(sn, so);
          if (cell === ec) k.setEnd(b[0], b[1]);
          k.deleteContents();
          placeholder(cell);
        });
        caretTo(sn.isConnected ? sn : sc, sn.isConnected ? Math.min(so, lenOf(sn)) : 0);
        return;
      }
    }
    var sb = blockOf(sn, root), eb = blockOf(en, root), sameBlock = sb === eb;
    r.deleteContents();
    var at = sn.isConnected ? [sn, Math.min(so, lenOf(sn))] : [r.startContainer, r.startOffset];
    if (!sameBlock && eb.isConnected && sb.isConnected && !(sc !== ec)) at = joinBlocks(root, sb, eb, at);
    if (isText(at[0]) && !at[0].length || isEl(at[0]) && at[0] !== root && !isBlock(at[0]) && !shows(at[0])) {
      var pr = prune(at[0], root);
      if (pr) at = pr;
    }
    shells = shells.filter(function (el) { return !el.isConnected; });
    var block = blockOf(at[0], root);
    var own = placeholder(block);
    if (own) at = [own, 0];
    else {
      var tx = isText(at[0]) ? at : textSpot(at[0], at[1]);
      if (tx) {
        at = tx;
        var t = at[0], o = at[1];
        if (o > 0 && t.data[o - 1] === ' ' && t.data[o] === ' ' && !keepsSpaces(t)) t.replaceData(o - 1, 1, NBSP);
        else rebalance(t, o);
      }
    }
    at[1] = Math.min(at[1], lenOf(at[0]));
    // A linha depois de um `<br>` só existe com algo nela.
    if (!own && !isAtom(at[0])) {
      var prev = isText(at[0]) ? (at[1] ? null : neighbour(at[0], true, block)) : at[1] ? at[0].childNodes[at[1] - 1] : null;
      var rest = isText(at[0]) ? at[1] < at[0].length || neighbour(at[0], false, block) : at[0].childNodes[at[1]] || at[1] && neighbour(at[0].childNodes[at[1] - 1], false, block);
      if (isBr(prev) && !rest) { if (isText(at[0])) at = [at[0].parentNode, indexOf(at[0]) + 1]; at[0].insertBefore(D.createElement('br'), at[0].childNodes[at[1]] || null); }
    }
    caretTo(at[0], at[1]);
    if (shells.length) typing = { set: {}, shells: shells, at: selAt(false) };
  }
  // Os nós da primeira linha de `block` a partir de `from`.
  function lineFrom(from) {
    var out = [];
    for (var n = from; n && !isBlock(n); n = n.nextSibling) { out.push(n); if (isBr(n)) break; }
    return out;
  }
  function joinBlocks(root, sb, eb, at) {
    // O que sobrou do último bloco continua a linha do primeiro.
    var first;
    if (eb.contains(sb)) {
      var k = sb;
      while (k.parentNode !== eb) k = k.parentNode;
      first = k.nextSibling;
    } else first = eb.firstChild;
    while (isBlock(first) && !isAtom(first) && !/^(TABLE|HR)$/.test(first.nodeName) && first.firstChild) first = first.firstChild;
    var from = first && first.parentNode, move = lineFrom(first);
    if (move.length && isBr(move[move.length - 1])) { var br = move.pop(); br.parentNode.removeChild(br); }
    dropHolder(sb);
    if (isEl(at[0]) && at[1] > lenOf(at[0])) at[1] = lenOf(at[0]);
    if (sb.contains(eb)) {
      var ref = eb;
      while (ref.parentNode !== sb) ref = ref.parentNode;
      move.forEach(function (n) { sb.insertBefore(n, ref); });
    } else {
      // Depois do texto do primeiro bloco e antes de blocos dentro dele.
      var last = sb.lastChild;
      while (last && isBlock(last)) last = last.previousSibling;
      var before = last ? last.nextSibling : sb.firstChild;
      move.forEach(function (n) { sb.insertBefore(n, before); });
    }
    for (var e = from; e && e !== root && !e.contains(sb) && !shows(e) && !e.querySelector('br'); ) { var p = e.parentNode; p.removeChild(e); e = p; }
    if (!at[0].isConnected) return [sb, lenOf(sb)];
    return at;
  }

  // --------------------------------------------------------- parágrafos
  var separator = 'div';
  function splitTo(block, n, o) {
    // Parte o bloco no ponto e devolve a segunda metade, já no lugar.
    var r = new Range();
    r.setStart(n, o); r.setEnd(block, lenOf(block));
    var rest = r.extractContents(), twin = clearIds(block.cloneNode(false));
    twin.appendChild(rest);
    block.parentNode.insertBefore(twin, block.nextSibling);
    return twin;
  }
  function dropEmptyText(n) {
    for (var c = n.firstChild; c; ) { var x = c.nextSibling; if (isText(c) && !c.length) n.removeChild(c); else if (isEl(c)) dropEmptyText(c); c = x; }
  }
  function startOf(n) { while (!isAtom(n) && n.firstChild) n = n.firstChild; return isText(n) ? [n, 0] : isAtom(n) ? [n.parentNode, indexOf(n)] : [n, 0]; }
  function rename(el, name) {
    var x = D.createElement(name);
    while (el.firstChild) x.appendChild(el.firstChild);
    el.parentNode.replaceChild(x, el);
    return x;
  }
  function insertParagraph(root) {
    removeSel(root);
    if (plainOnly(root)) { lineBreak(root, true); return; }
    var p = selAt(false), n = p[0], o = p[1], block = blockOf(n, root);
    typing = null;
    if (/^(TD|TH|CAPTION|TABLE|TR|TBODY|PRE)$/.test(block.nodeName) && block !== root) { lineBreak(root, false); return; }
    if (block === root) {
      // Texto solto: a linha de baixo ganha um bloco (a de cima fica).
      if (!root.firstChild) root.appendChild(D.createElement('br'));
      if (lineStart(root, n, o)) {
        var up = D.createElement(separator), k = n;
        up.appendChild(D.createElement('br'));
        if (k === root) k = root.childNodes[o] || null; else while (k.parentNode !== root) k = k.parentNode;
        root.insertBefore(up, k);
        if (n === root) caretTo(root, o + 1);
        return;
      }
      block = wrapLine(root, n, o, true);
      if (!block) return;
      p = selAt(false); n = p[0]; o = p[1];
    }
    if (block.nodeName === 'LI' && hollow(block)) { leaveList(root, block); return; }
    var after = new Range();
    after.setStart(n, o); after.setEnd(block, lenOf(block));
    var atEnd = !shows(after.cloneContents());
    var twin = splitTo(block, n, o);
    dropEmptyText(twin); dropEmptyText(block);
    // Depois de um título vem texto comum.
    if (atEnd && /^H[1-6]$/.test(twin.nodeName)) twin = rename(twin, separator);
    placeholder(block); placeholder(twin);
    if (isBlock(twin.firstChild) && !isAtom(twin.firstChild)) twin.insertBefore(D.createElement('br'), twin.firstChild);
    trimEdges(block); 
    var s = startOf(twin);
    if (isText(s[0])) rebalance(s[0], 0);
    caretTo(s[0], s[1]);
  }
  // O ponto é o começo de uma linha com algo escrito?
  function lineStart(root, n, o) {
    if (isText(n)) { if (/[^ \t\n]/.test(n.data.slice(0, o)) || !shows(n)) return false; }
    else {
      var x = n.childNodes[o];
      if (!x || isBr(x) || isBlock(x)) return false;
      if (o === 0 && n === root) return true;
      n = x;
    }
    var p = neighbour(n, true, root);
    return !p || isBr(p);
  }
  // O espaço que ficou no fim da linha não pode sumir.
  function trimEdges(block) { var l = block; while (!isAtom(l) && l.lastChild) l = l.lastChild; if (isText(l)) rebalance(l, l.length); }
  // A linha solta em que o ponto está, embrulhada num bloco. Com `split`, só
  // o que vem depois do ponto: devolve `null` com o cursor já no lugar.
  function wrapLine(box, n, o, split) {
    var k = n === box ? box.childNodes[o] || box.lastChild : n;
    if (k) while (k.parentNode !== box) k = k.parentNode;
    if (k && isBlock(k)) k = n === box && o > 0 ? box.childNodes[o - 1] : k;
    var a = k, b = k;
    while (a && a.previousSibling && !isBlock(a.previousSibling) && !isBr(a.previousSibling)) a = a.previousSibling;
    while (b && b.nextSibling && !isBlock(b.nextSibling) && !isBr(b)) b = b.nextSibling;
    if (split) {
      var r = new Range(), el = D.createElement(separator);
      r.setStart(n, o);
      if (b && isBr(b) && !(n === box && box.childNodes[o] === b && a === b)) r.setEndBefore(b); else if (b) r.setEndAfter(b); else r.setEnd(box, lenOf(box));
      if (r.collapsed && b && isBr(b)) r.setEndAfter(b);
      var alone = a === b && isBr(b);
      var frag = r.extractContents();
      el.appendChild(frag);
      dropEmptyText(el);
      var next = r.startContainer === box ? box.childNodes[r.startOffset] || null : (function () { var x = r.startContainer; while (x.parentNode !== box) x = x.parentNode; return x.nextSibling; })();
      if (next && isBr(next) && !alone) box.removeChild(next), next = r.startContainer === box ? box.childNodes[r.startOffset] || null : next && null;
      if (alone) {
        // Lugar vazio: duas linhas, cada uma no seu bloco.
        var up = D.createElement(separator);
        up.appendChild(D.createElement('br'));
        box.insertBefore(up, next);
      }
      box.insertBefore(el, next);
      placeholder(el);
      var prev = el.previousSibling;
      if (isText(prev)) rebalance(prev, prev.length);
      var s = startOf(el);
      if (isText(s[0])) rebalance(s[0], 0);
      caretTo(s[0], s[1]);
      return null;
    }
    var w = D.createElement(separator), ps = selPoints();
    box.insertBefore(w, a || null);
    while (a) { var nx = a === b ? null : a.nextSibling; w.appendChild(a); a = nx; }
    setSel(ps);
    return w;
  }
  function lineBreak(root, asText) {
    removeSel(root);
    var p = selAt(false), n = p[0], o = p[1], block = blockOf(n, root);
    if (asText) {
      var t = putText(root, '\n', true), f = selAt(false);
      if (f[1] === t.length && !neighbour(t, false, block)) { t.appendData('\n'); caretTo(t, f[1]); }
      return;
    }
    var br = D.createElement('br'), r = new Range();
    r.setStart(n, o); r.collapse(true);
    if (isText(n) && o === n.length) r.setStartAfter(n), r.collapse(true);
    else if (isText(n) && o === 0) r.setStartBefore(n), r.collapse(true);
    r.insertNode(br);
    if (isText(br.previousSibling) && !br.previousSibling.length) br.parentNode.removeChild(br.previousSibling);
    if (isText(br.previousSibling)) rebalance(br.previousSibling, br.previousSibling.length);
    // No fim do bloco, a linha nova precisa de outro `<br>` para existir.
    if (!neighbour(br, false, block)) br.parentNode.insertBefore(D.createElement('br'), br.nextSibling);
    var x = br.nextSibling;
    if (isText(x)) { rebalance(x, 0); caretTo(x, 0); } else caretTo(br.parentNode, indexOf(br) + 1);
  }

  // --------------------------------------------------------- blocos
  // As linhas que a seleção toca: um bloco inteiro ou nós soltos seguidos.
  function units(root) {
    var r = selNow(), out = [];
    if (!r) return out;
    var a = r.startContainer, b = r.endContainer;
    function seen(n) { return r.intersectsNode(n) || n.contains(a) || n.contains(b); }
    (function walk(box) {
      var run = null;
      Array.from(box.childNodes).forEach(function (c) {
        if (isBlock(c) && c.nodeName !== 'HR') {
          run = null;
          if (!seen(c)) return;
          if (Array.from(c.childNodes).some(isBlock)) walk(c); else out.push({ el: c });
          return;
        }
        if (!run) { run = { box: box, nodes: [], hit: false }; }
        run.nodes.push(c);
        if (seen(c) && (isBr(c) || shows(c) || c.contains(a))) { if (!run.hit) { run.hit = true; out.push(run); } }
        if (isBr(c)) run = null;
      });
    })(root);
    if (!out.length) {
      if (!root.firstChild) root.appendChild(D.createElement('br'));
      out.push({ box: root, nodes: Array.from(root.childNodes) });
    }
    return out;
  }
  function wrapUnit(u, name) {
    var w = D.createElement(name);
    u.box.insertBefore(w, u.nodes[0]);
    u.nodes.forEach(function (n) { w.appendChild(n); });
    var last = w.lastChild;
    if (isBr(last) && w.childNodes.length > 1) w.removeChild(last);
    return w;
  }
  function keepSel(fn) { var p = selPoints(); fn(); setSel(p); }
  function formatBlock(root, name) {
    name = String(name).replace(/[<>\s]/g, '').toLowerCase();
    if (!/^(p|div|h[1-6]|pre|blockquote|address|article|aside|section|header|footer|main|nav|dd|dt|dl|figure|figcaption|details|summary)$/.test(name)) return false;
    keepSel(function () {
      var last = null;
      units(root).forEach(function (u) {
        var el;
        if (!u.el) el = wrapUnit(u, name);
        else if (CELL.test(u.el.nodeName)) el = wrapUnit({ box: u.el, nodes: Array.from(u.el.childNodes) }, name);
        else el = u.el.localName !== name ? rename(u.el, name) : u.el;
        // Linhas seguidas formam um bloco só, como no Chrome.
        if (last && last.nextSibling === el) {
          if (!isBr(last.lastChild)) last.appendChild(D.createElement('br'));
          while (el.firstChild) last.appendChild(el.firstChild);
          el.parentNode.removeChild(el);
        } else last = el;
      });
    });
    return true;
  }
  function align(root, how) {
    keepSel(function () {
      units(root).forEach(function (u) { (u.el || wrapUnit(u, 'div')).style.textAlign = how; });
    });
  }
  function listOf_(n, root) { while (n && n !== root && !/^(UL|OL)$/.test(n.nodeName)) n = n.parentNode; return n && n !== root ? n : null; }
  function itemOf(n, root) { while (n && n !== root && n.nodeName !== 'LI') n = n.parentNode; return n && n !== root ? n : null; }
  function toggleList(root, name) {
    var tagName = name.toUpperCase();
    keepSel(function () {
      var us = units(root), items = [], loose = [];
      us.forEach(function (u) { var li = itemOf(u.el || u.nodes[0], root); if (li) { if (items.indexOf(li) < 0) items.push(li); } else loose.push(u); });
      if (!loose.length && items.every(function (li) { return li.parentNode.nodeName === tagName; })) { items.forEach(function (li) { liftItem(root, li); }); return; }
      items.forEach(function (li) { if (li.parentNode.nodeName !== tagName && /^(UL|OL)$/.test(li.parentNode.nodeName)) rename(li.parentNode, name); });
      var list = null;
      loose.forEach(function (u) {
        var el = u.el, li;
        if (el && CELL.test(el.nodeName)) { li = wrapUnit({ box: el, nodes: Array.from(el.childNodes) }, 'li'); }
        else if (el) li = rename(el, 'li');
        else li = wrapUnit(u, 'li');
        placeholder(li);
        if (list && list.nextSibling === li) { list.appendChild(li); return; }
        var p = li.previousSibling;
        if (p && p.nodeName === tagName) { list = p; list.appendChild(li); }
        else { list = D.createElement(name); li.parentNode.insertBefore(list, li); list.appendChild(li); }
        var x = list.nextSibling;
        if (x && x.nodeName === tagName) { while (x.firstChild) list.appendChild(x.firstChild); x.parentNode.removeChild(x); }
      });
    });
  }
  // Tira o item da lista, partindo-a em volta dele.
  function liftItem(root, li) {
    var list = li.parentNode;
    if (!/^(UL|OL)$/.test(list.nodeName)) return li;
    if (li.nextSibling) {
      var rest = clearIds(list.cloneNode(false));
      while (li.nextSibling) rest.appendChild(li.nextSibling);
      if (shows(rest) || rest.querySelector('li')) list.parentNode.insertBefore(rest, list.nextSibling);
    }
    var outer = list.parentNode, host = outer.nodeName === 'LI' ? outer : null, made = null;
    if (host) {
      // Lista dentro de um item: sobe um nível.
      var sub = list.nextSibling;
      outer.parentNode.insertBefore(li, outer.nextSibling);
      if (sub) li.appendChild(sub);
      made = li;
    } else if (/^(UL|OL)$/.test(outer.nodeName)) { outer.insertBefore(li, list.nextSibling); made = li; }
    else {
      outer.insertBefore(li, list.nextSibling);
      if (Array.from(li.childNodes).some(isBlock)) { made = li.firstChild; unwrapEl(li); } else made = rename(li, separator);
    }
    if (!list.querySelector('li')) list.parentNode.removeChild(list);
    return made;
  }
  function leaveList(root, li) {
    var el = liftItem(root, li);
    if (el) { placeholder(el); var s = startOf(el); caretTo(s[0], s[1]); }
  }
  function indent(root) {
    keepSel(function () {
      var box = null;
      units(root).forEach(function (u) {
        var li = itemOf(u.el || u.nodes[0], root);
        if (li) {
          var list = li.parentNode, prev = li.previousElementSibling, to = prev && prev.nodeName === list.nodeName ? prev : null;
          if (!to) { to = list.cloneNode(false); clearIds(to); list.insertBefore(to, li); }
          to.appendChild(li);
          return;
        }
        var el = u.el || wrapUnit(u, 'div');
        if (box && box.nextSibling === el) { box.appendChild(el); }
        else {
          box = D.createElement('blockquote');
          box.setAttribute('style', 'margin: 0 0 0 40px; border: none; padding: 0px;');
          el.parentNode.insertBefore(box, el); box.appendChild(el);
        }
        if (!u.el) unwrapEl(el);
      });
    });
  }
  function outdent(root) {
    keepSel(function () {
      units(root).forEach(function (u) {
        var n = u.el || u.nodes[0], li = itemOf(n, root);
        if (li) { liftItem(root, li); return; }
        while (n && n !== root && n.nodeName !== 'BLOCKQUOTE') n = n.parentNode;
        if (n && n !== root) unwrapEl(n);
      });
    });
  }

  // --------------------------------------------------------- letras
  function css(n, k) { n = isEl(n) ? n : n.parentNode; return isEl(n) ? G.getComputedStyle(n)[k] : ''; }
  function decorated(n, root, what) {
    for (n = isEl(n) ? n : n.parentNode; isEl(n); n = n.parentNode) { if (css(n, 'textDecorationLine').indexOf(what) >= 0) return true; if (n === root) break; }
    return false;
  }
  function aligned(n, root, what) {
    for (n = isEl(n) ? n : n.parentNode; isEl(n) && n !== root; n = n.parentNode) if (css(n, 'verticalAlign') === what) return true;
    return false;
  }
  var TOGGLES = {
    bold: { tag: 'b', also: /^(B|STRONG)$/, css: ['fontWeight', 'bold', 'normal'], on: function (n) { var w = css(n, 'fontWeight'); return w === 'bold' || +w >= 600; } },
    italic: { tag: 'i', also: /^(I|EM)$/, css: ['fontStyle', 'italic', 'normal'], on: function (n) { return /italic|oblique/.test(css(n, 'fontStyle')); } },
    underline: { tag: 'u', also: /^(U|INS)$/, css: ['textDecorationLine', 'underline', ''], on: function (n, root) { return decorated(n, root, 'underline'); } },
    strikethrough: { tag: 'strike', also: /^(S|STRIKE|DEL)$/, css: ['textDecorationLine', 'line-through', ''], on: function (n, root) { return decorated(n, root, 'line-through'); } },
    subscript: { tag: 'sub', also: /^SUB$/, css: ['verticalAlign', 'sub', ''], on: function (n, root) { return aligned(n, root, 'sub'); } },
    superscript: { tag: 'sup', also: /^SUP$/, css: ['verticalAlign', 'super', ''], on: function (n, root) { return aligned(n, root, 'super'); } }
  };
  var VALUES = {
    forecolor: { attr: 'color', css: 'color' }, fontname: { attr: 'face', css: 'fontFamily' },
    fontsize: { attr: 'size', css: 'fontSize' }, backcolor: { css: 'backgroundColor' }, hilitecolor: { css: 'backgroundColor' }
  };
  var styleWithCSS = false;
  // Os nós de texto da seleção, partidos nas pontas dela.
  function pickText(root) {
    var r = selNow();
    if (!r || r.collapsed) return [];
    var a = [r.startContainer, r.startOffset], b = [r.endContainer, r.endOffset];
    if (isText(b[0]) && b[1] > 0 && b[1] < b[0].length) b[0].splitText(b[1]);
    if (isText(a[0]) && a[1] > 0 && a[1] < a[0].length) {
      a[0].splitText(a[1]);
    }
    // As divisões mexeram nas pontas; o Range as acompanhou.
    a = [r.startContainer, r.startOffset]; b = [r.endContainer, r.endOffset];
    var w = D.createTreeWalker(root, NodeFilter.SHOW_TEXT), n, out = [];
    while ((n = w.nextNode())) {
      if (!n.length || !shows(n) && isBlock(n.parentNode) && Array.from(n.parentNode.childNodes).some(isBlock)) continue;
      var p = n.parentNode, i = indexOf(n);
      if (isText(a[0]) && n === a[0] && a[1] === n.length) continue;
      if (isText(b[0]) && n === b[0] && b[1] === 0) continue;
      var from = isText(a[0]) ? N.cmpPoints(n, n.length, a[0], a[1]) > 0 : N.cmpPoints(p, i, a[0], a[1]) >= 0;
      var to = isText(b[0]) ? N.cmpPoints(n, 0, b[0], b[1]) < 0 : N.cmpPoints(p, i + 1, b[0], b[1]) <= 0;
      if (from && to) out.push(n);
    }
    return out;
  }
  function reselect(list) { if (list.length) { var z = list[list.length - 1]; selNew(list[0], 0, z, z.length); } }
  // Isola `n` dentro de `el`: o que há em volta vai para cópias dele.
  function isolate(el, n) {
    while (n !== el) {
      var p = n.parentNode, k;
      if (n.previousSibling) { k = clearIds(p.cloneNode(false)); while (p.firstChild !== n) k.appendChild(p.firstChild); p.parentNode.insertBefore(k, p); }
      if (n.nextSibling) { k = clearIds(p.cloneNode(false)); while (n.nextSibling) k.appendChild(n.nextSibling); p.parentNode.insertBefore(k, p.nextSibling); }
      n = p;
    }
  }
  function wrapText(t, el) { t.parentNode.insertBefore(el, t); el.appendChild(t); return el; }
  // Liga, desliga ou dá valor a um estilo num nó de texto.
  function styleText(root, t, name, v) {
    var g = TOGGLES[name], el, n;
    if (g) {
      if (v && g.on(t, root)) return;
      if (v) {
        if (styleWithCSS && g.css[2] !== '') { el = D.createElement('span'); el.style[g.css[0]] = g.css[1]; } else el = D.createElement(g.tag);
        wrapText(t, el);
        return;
      }
      for (n = t.parentNode; n !== root && !isBlock(n); n = el) {
        el = n.parentNode;
        var styled = n.style && n.style[g.css[0]] && n.style[g.css[0]] !== g.css[2];
        if (!g.also.test(n.nodeName) && !styled) continue;
        isolate(n, t);
        if (styled) { n.style[g.css[0]] = ''; if (!n.getAttribute('style')) n.removeAttribute('style'); }
        if (g.also.test(n.nodeName) || n.localName === 'span' && !n.attributes.length) { el = n.parentNode; unwrapEl(n); }
      }
      if (g.on(t, root) && g.css[2]) { el = D.createElement('span'); el.style[g.css[0]] = g.css[2]; wrapText(t, el); }
      return;
    }
    g = VALUES[name];
    if (name === 'createlink') { el = D.createElement('a'); el.setAttribute('href', v); wrapText(t, el); return; }
    if (alike(t, g.css, name, v)) return;
    var attr = g.attr && !styleWithCSS ? g.attr : null;
    for (n = t.parentNode; n !== root && !isBlock(n); n = el) {
      el = n.parentNode;
      var has = attr && n.nodeName === 'FONT' && n.hasAttribute(attr), inl = n.style && n.style[g.css];
      if (!has && !inl) continue;
      isolate(n, t);
      if (has) n.removeAttribute(attr);
      if (inl) { n.style[g.css] = ''; if (!n.getAttribute('style')) n.removeAttribute('style'); }
      if (/^(FONT|SPAN)$/.test(n.nodeName) && !n.attributes.length) { el = n.parentNode; unwrapEl(n); }
    }
    if (attr && t.parentNode.nodeName === 'FONT' && t.parentNode.childNodes.length === 1) { t.parentNode.setAttribute(attr, v); return; }
    if (attr) { el = D.createElement('font'); el.setAttribute(attr, v); }
    else { el = D.createElement('span'); el.style[g.css] = name === 'fontsize' ? ['x-small', 'small', 'medium', 'large', 'x-large', 'xx-large', 'xxx-large'][v - 1] : v; }
    wrapText(t, el);
  }
  // O texto já aparece com o valor pedido?
  function alike(t, k, name, v) {
    if (name === 'fontsize') return false;
    var s = D.createElement('span');
    s.style[k] = v;
    t.parentNode.insertBefore(s, t);
    var now = name === 'backcolor' ? css(s.parentNode, k) : css(t, k), want = css(s, k);
    s.parentNode.removeChild(s);
    return want === now;
  }
  function sameShell(a, b) {
    return isEl(a) && isEl(b) && a.nodeName === b.nodeName && /^(A|B|STRONG|I|EM|U|S|STRIKE|DEL|SUB|SUP|FONT|SPAN)$/.test(a.nodeName) && a.cloneNode(false).isEqualNode(b.cloneNode(false));
  }
  function mergeAround(list, root) {
    list.forEach(function (t) {
      for (var n = t.parentNode; n && n !== root && n.isConnected && !isBlock(n); n = n.parentNode) {
        var p = n.previousSibling, x = n.nextSibling;
        if (sameShell(p, n)) { while (n.firstChild) p.appendChild(n.firstChild); n.parentNode.removeChild(n); n = p; }
        if (sameShell(n, x)) { while (x.firstChild) n.appendChild(x.firstChild); x.parentNode.removeChild(x); }
      }
    });
  }
  function applyStyle(root, name, v) {
    var r = selNow();
    if (r && r.collapsed) {
      var s = typingNow() || (typing = { set: {}, at: selAt(false) });
      s.set[name] = v;
      return;
    }
    var list = pickText(root);
    list.forEach(function (t) { styleText(root, t, name, v); });
    mergeAround(list, root);
    reselect(list);
  }
  function stateOf(root, name) {
    var g = TOGGLES[name], s = typingNow(), r = selNow();
    if (!g || !r) return false;
    if (s && name in s.set) return s.set[name];
    if (r.collapsed) return g.on(textSpot(r.startContainer, r.startOffset)?.[0] || r.startContainer, root);
    var w = D.createTreeWalker(root, NodeFilter.SHOW_TEXT), n, any = false;
    while ((n = w.nextNode())) {
      if (!r.intersectsNode(n) || !shows(n)) continue;
      if (n === r.startContainer && r.startOffset === n.length || n === r.endContainer && r.endOffset === 0) continue;
      any = true;
      if (!g.on(n, root)) return false;
    }
    return any;
  }
  function eachLink(root, fn) {
    var r = selNow();
    Array.from(root.querySelectorAll('a[href]')).forEach(function (a) { if (r.intersectsNode(a)) fn(a); });
  }
  function removeFormat(root) {
    var list = pickText(root);
    list.forEach(function (t) {
      for (var n = t.parentNode, up; n !== root && !isBlock(n); n = up) {
        up = n.parentNode;
        if (!/^(B|STRONG|I|EM|U|S|STRIKE|DEL|INS|SUB|SUP|FONT|SPAN|BIG|SMALL|CODE|TT|MARK|KBD|SAMP|VAR|CITE|DFN|Q)$/.test(n.nodeName)) continue;
        isolate(n, t); up = n.parentNode; unwrapEl(n);
      }
    });
    reselect(list);
  }

  // --------------------------------------------------------- HTML
  function insertHTML(root, html) {
    removeSel(root);
    var p = selAt(false), frag = N.contextual(root, String(html));
    Array.from(frag.querySelectorAll('script')).forEach(function (s) { s.parentNode.removeChild(s); });
    insertFrag(root, frag, p);
  }
  function insertFrag(root, frag, p) {
    var kids = Array.from(frag.childNodes), n = p[0], o = p[1];
    if (!kids.length) return;
    var last = kids[kids.length - 1], block = blockOf(n, root), r = new Range();
    r.setStart(n, o); r.collapse(true);
    if (kids.some(isLooseBlock) && block !== root && !CELL.test(block.nodeName)) {
      // Blocos não cabem num parágrafo: ele se parte em volta deles, e o
      // primeiro e o último continuam as metades.
      var was = !hollow(block), twin = splitTo(block, n, o);
      kids.forEach(function (k) { twin.parentNode.insertBefore(k, twin); });
      dropEmptyText(block); dropEmptyText(twin);
      var rest = !hollow(twin), joins = function (k) { return isEl(k) && /^(P|DIV|H[1-6]|PRE)$/.test(k.nodeName) && !Array.from(k.childNodes).some(isBlock); };
      if (!rest) twin.parentNode.removeChild(twin);
      if (was && shows(block) && joins(kids[0])) {
        var one = kids[0] === last;
        if (one && rest) last = endLeaf(last);
        while (kids[0].firstChild) block.appendChild(kids[0].firstChild);
        kids[0].parentNode.removeChild(kids[0]);
        if (one) { last = last.isConnected ? last : block; if (rest) while (twin.firstChild) block.appendChild(twin.firstChild); if (rest) twin.parentNode.removeChild(twin); rest = false; }
      } else if (!was || !shows(block)) block.parentNode.removeChild(block);
      if (rest && joins(last)) {
        var el = last;
        last = endLeaf(el);
        while (twin.firstChild) el.appendChild(twin.firstChild);
        twin.parentNode.removeChild(twin);
      }
    } else {
      if (dropHolder(block)) { r.setStart(block, 0); r.collapse(true); }
      // Um bloco só, no meio de uma linha solta, continua a linha.
      if (kids.length === 1 && isEl(last) && /^(P|DIV)$/.test(last.nodeName) && !Array.from(last.childNodes).some(isBlock) && last.firstChild && shows(block) && !CELL.test(block.nodeName)) {
        var only = last;
        kids = Array.from(only.childNodes); last = kids[kids.length - 1];
        unwrapEl(only);
      }
      r.insertNode(frag);
      [kids[0].previousSibling, last.nextSibling].forEach(function (t) { if (isText(t) && !t.length) t.parentNode.removeChild(t); });
    }
    var e = endLeaf(last);
    if (isText(e)) caretTo(e, e.length); else caretTo(e.parentNode, indexOf(e) + 1);
  }
  function endLeaf(e) { while (!isAtom(e) && e.lastChild) e = e.lastChild; return e; }
  function isLooseBlock(n) { return isEl(n) && BLOCK.test(n.nodeName); }

  // --------------------------------------------------------- comandos
  function inputEvent(type, target, kind, data, more) {
    return trusted(G.InputEvent, type, Object.assign({ bubbles: true, composed: true, cancelable: type === 'beforeinput', view: G, inputType: kind, data: data === undefined ? null : data }, more || {}));
  }
  def(G.InputEvent.prototype, 'getTargetRanges', function () { return this.__ranges ? this.__ranges.slice() : []; });
  var FORMATS = { formatBold: 'bold', formatItalic: 'italic', formatUnderline: 'underline', formatStrikeThrough: 'strikethrough', formatSubscript: 'subscript', formatSuperscript: 'superscript' };
  function perform(root, kind, data, range) {
    if (range) selNew(range.startContainer, range.startOffset, range.endContainer, range.endOffset);
    if (kind === 'historyUndo' || kind === 'historyRedo') { timeTravel(root, kind === 'historyUndo'); return; }
    recorded(root, kind, function () {
      if (/^delete/.test(kind)) { typing = null; if (!range && selNow().collapsed) { if (kind === 'deleteContentBackward') atStart(root); } else removeSel(root); }
      else if (kind === 'insertParagraph') insertParagraph(root);
      else if (kind === 'insertLineBreak') lineBreak(root, plainOnly(root));
      else if (FORMATS[kind]) { if (!plainOnly(root)) applyStyle(root, FORMATS[kind], !stateOf(root, FORMATS[kind])); }
      else insertText(root, data || '');
    });
  }
  // Backspace no começo de tudo: um item vazio sai da lista, e um lugar
  // vazio perde o que restava de formato.
  function atStart(root) {
    var n = selAt(false)[0], li = itemOf(n, root);
    if (li && hollow(li)) { leaveList(root, li); return; }
    if (!hollow(root) || root.childNodes.length === 1 && isBr(root.firstChild)) return;
    while (root.firstChild) root.removeChild(root.firstChild);
    root.appendChild(D.createElement('br'));
    caretTo(root, 0);
  }
  // Uma mudança pedida pela pessoa: `beforeinput`, a árvore, `input`.
  function edit(root, kind, data, an, ao, bn, bo) {
    var range = null, r = selNow();
    if (!r || !root.contains(r.startContainer)) { caretTo(root, 0); r = selNow(); }
    if (an) { range = new Range(); range.setStart(an, ao); range.setEnd(bn, bo); }
    var e = inputEvent('beforeinput', root, kind, data);
    def(e, '__ranges', /^history/.test(kind) ? [] : [new StaticRange(range || r)]);
    if (!dispatch(root, e)) return false;
    if (!root.isConnected) return true;
    // A página pode ter mexido na árvore e parado por aí.
    if (range && (!root.contains(range.startContainer) || !root.contains(range.endContainer))) range = null;
    perform(root, kind, data, range);
    dispatch(root, inputEvent('input', root, kind, data));
    return true;
  }
  function selText_() {
    var f = N.focusedNode();
    if (f && /^(input|textarea)$/.test(f.localName) && (f.localName === 'textarea' || !/^(button|checkbox|radio|submit|reset|image|file|range|color)$/.test(f.type))) return N.fieldText();
    var r = selNow();
    if (!r) return '';
    if (selRange) return r.collapsed ? '' : N.shownText() || r.toString();
    return selText();
  }
  // `copy` ou `cut`: o evento e, se a página não tratar, o padrão.
  function copy(kind) {
    var f = N.focusedNode(), r = selNow(), field = f && /^(input|textarea)$/.test(f.localName);
    var at = field ? f : r ? (isEl(r.startContainer) ? r.startContainer : r.startContainer.parentElement) : f;
    if (at === D || !at) at = D.body || D.documentElement;
    var dt = new G.DataTransfer(), text = selText_();
    var ok = dispatch(at, trusted(G.ClipboardEvent, kind, { bubbles: true, cancelable: true, composed: true, clipboardData: dt }));
    if (!ok) { var t = dt.getData('text/plain'); if (t || dt.types.length) N.setClipboard(t); return true; }
    if (!text) return false;
    N.setClipboard(text);
    if (kind === 'cut') {
      if (field) return N.fieldCommand('cut', '');
      var root = r && N.editHost(r.startContainer);
      if (root) edit(root, 'deleteByCut', null);
    }
    return true;
  }
  // Html de fora (colado ou solto) sem o que roda, carrega ou mexe na página.
  // Os nós vêm de um documento à parte e entram como estão: nada é lido de
  // novo como texto.
  // Tab e quebra de linha somem do endereço (URL § 4.4): `java<tab>script:` roda.
  function cleanFrag(html) {
    var box = new DOMParser().parseFromString(html, 'text/html'), frag = D.createDocumentFragment();
    box.querySelectorAll('script,style,link,meta,base,title,object,embed,iframe,frame,frameset,noscript,template,svg,math').forEach(function (n) { n.remove(); });
    box.querySelectorAll('*').forEach(function (el) {
      Array.from(el.attributes).forEach(function (a) {
        if (/^on/i.test(a.name) || /^(href|src|action|formaction|xlink:href|background|poster|data)$/i.test(a.name) && /^[\0-\x20]*(javascript|vbscript|data:(?!image\/))/i.test(a.value.replace(/[\t\n\r]/g, '')) || /^(srcdoc|ping|nonce)$/i.test(a.name)) el.removeAttribute(a.name);
      });
    });
    Array.from(box.body.childNodes).forEach(function (n) { if (n.nodeType !== 8) frag.appendChild(D.importNode(n, true)); });
    return frag;
  }
  // Texto ou html de fora num lugar editável, com os eventos.
  function insertOutside(root, kind, text, html, dt) {
    var plain = plainOnly(root), e = inputEvent('beforeinput', root, kind, plain ? text : null, { dataTransfer: plain ? null : dt }), r = selNow();
    def(e, '__ranges', r ? [new StaticRange(r)] : []);
    if (!dispatch(root, e) || !root.isConnected) return;
    var frag = html && !plain ? cleanFrag(html) : null;
    if (frag && frag.childNodes.length) recorded(root, kind, function () { removeSel(root); insertFrag(root, frag, selAt(false)); });
    else if (text) perform(root, kind, text);
    else return;
    dispatch(root, inputEvent('input', root, kind, null));
  }
  function dataUrl(b, type) {
    var s = '';
    for (var i = 0; i < b.length; i += 8192) s += String.fromCharCode.apply(null, b.subarray(i, i + 8192));
    return 'data:' + type + ';base64,' + btoa(s);
  }
  // `paste`: devolve `true` se o texto ainda deve entrar no campo em foco.
  // `image`: os bytes de um PNG.
  function paste(text, html, image) {
    var f = N.focusedNode(), r = selNow(), root = r && f && !/^(input|textarea)$/.test(f.localName) ? N.editHost(r.startContainer) : null;
    var at = root ? (isEl(r.startContainer) ? r.startContainer : r.startContainer.parentElement) : f || D.body;
    var dt = new G.DataTransfer();
    if (text) dt.setData('text/plain', text);
    if (html) dt.setData('text/html', html);
    if (image) dt.items.add(new G.File([image], 'image.png', { type: 'image/png', lastModified: Date.now() }));
    dt._s.mode = 'r';
    try {
      if (!dispatch(at, trusted(G.ClipboardEvent, 'paste', { bubbles: true, cancelable: true, composed: true, clipboardData: dt }))) return false;
      if (!root) return true;
      if (root.isConnected) insertOutside(root, 'insertFromPaste', text, html || (image && !text ? '<img src="' + dataUrl(image, 'image/png') + '">' : ''), dt);
      return false;
    } finally { dtOff(dt); }
  }
  // Texto do IME: o provisório troca de lugar com o anterior.
  var composing = null;
  function composeRich(root, text, commit) {
    var c = composing && composing.root === root && composing.r.startContainer.isConnected ? composing : null;
    composing = null;
    if (!c) {
      if (!text) return;
      if (commit) { edit(root, 'insertText', text); return; }
      dispatch(root, trusted(G.CompositionEvent, 'compositionstart', { bubbles: true, composed: true, cancelable: true, data: '' }));
    }
    var e = inputEvent('beforeinput', root, 'insertCompositionText', text, { cancelable: false, isComposing: true });
    def(e, '__ranges', [new StaticRange(c ? c.r : selNow())]);
    dispatch(root, e);
    if (!commit) dispatch(root, trusted(G.CompositionEvent, 'compositionupdate', { bubbles: true, composed: true, data: text }));
    if (!root.isConnected) return;
    recorded(root, 'insertCompositionText', function () {
      if (c) selNew(c.r.startContainer, c.r.startOffset, c.r.endContainer, c.r.endOffset);
      if (text) { insertText(root, text); var f = selAt(false); if (!commit) { var r = new Range(); r.setStart(f[0], Math.max(0, f[1] - text.length)); r.setEnd(f[0], f[1]); composing = { root: root, r: r }; } }
      else removeSel(root);
    });
    dispatch(root, inputEvent('input', root, 'insertCompositionText', text, { isComposing: !commit }));
    if (commit || !text) dispatch(root, trusted(G.CompositionEvent, 'compositionend', { bubbles: true, composed: true, data: text }));
  }
  function selectAllIn(root) { selNew(root, 0, root, lenOf(root)); }

  var KINDS = { inserttext: 'insertText', insertparagraph: 'insertParagraph', insertlinebreak: 'insertLineBreak', delete: 'deleteContentBackward', forwarddelete: 'deleteContentForward', undo: 'historyUndo', redo: 'historyRedo',
    bold: 'formatBold', italic: 'formatItalic', underline: 'formatUnderline', strikethrough: 'formatStrikeThrough', subscript: 'formatSubscript', superscript: 'formatSuperscript', inserthtml: 'insertFromPaste',
    forecolor: 'formatFontColor', backcolor: 'formatBackColor', hilitecolor: 'formatBackColor', fontname: 'formatFontName', createlink: 'insertLink', insertorderedlist: 'insertOrderedList', insertunorderedlist: 'insertUnorderedList',
    inserthorizontalrule: 'insertHorizontalRule', indent: 'formatIndent', outdent: 'formatOutdent', removeformat: 'formatRemove', justifyleft: 'formatJustifyLeft', justifyright: 'formatJustifyRight', justifycenter: 'formatJustifyCenter', justifyfull: 'formatJustifyFull' };
  var DO = {
    formatblock: function (root, v) { return formatBlock(root, v); },
    insertunorderedlist: function (root) { toggleList(root, 'ul'); }, insertorderedlist: function (root) { toggleList(root, 'ol'); },
    indent: indent, outdent: outdent, removeformat: removeFormat,
    justifyleft: function (root) { align(root, 'left'); }, justifyright: function (root) { align(root, 'right'); },
    justifycenter: function (root) { align(root, 'center'); }, justifyfull: function (root) { align(root, 'justify'); },
    inserthtml: insertHTML,
    inserthorizontalrule: function (root, v) { var h = D.createElement('hr'); if (v) h.id = v; var f = D.createDocumentFragment(); f.appendChild(h); removeSel(root); insertFrag(root, f, selAt(false)); },
    insertimage: function (root, v) { if (!v) return false; var i = D.createElement('img'); i.setAttribute('src', v); var f = D.createDocumentFragment(); f.appendChild(i); removeSel(root); insertFrag(root, f, selAt(false)); },
    createlink: function (root, v) {
      if (!v) return false;
      eachLink(root, function (a) { a.setAttribute('href', v); });
      var list = pickText(root).filter(function (t) { return !t.parentNode.closest('a[href]'); });
      list.forEach(function (t) { styleText(root, t, 'createlink', v); });
      mergeAround(list, root);
      reselect(list);
    },
    unlink: function (root) { keepSel(function () { eachLink(root, unwrapEl); }); },
    forecolor: function (root, v) { applyStyle(root, 'forecolor', styleWithCSS ? v : hexColor(v)); },
    backcolor: function (root, v) { applyStyle(root, 'backcolor', v); }, hilitecolor: function (root, v) { applyStyle(root, 'backcolor', v); },
    fontname: function (root, v) { applyStyle(root, 'fontname', v); },
    fontsize: function (root, v) { v = parseInt(v, 10); if (!(v >= 1)) return false; applyStyle(root, 'fontsize', String(Math.min(v, 7))); }
  };
  function hexColor(v) {
    var c = D.createElement('canvas').getContext('2d');
    c.fillStyle = '#000'; c.fillStyle = v;
    return c.fillStyle;
  }
  var EVERYWHERE = /^(copy|cut|paste|selectall|stylewithcss|usecss|defaultparagraphseparator)$/;
  function supported(cmd) { cmd = String(cmd).toLowerCase(); return cmd in DO || cmd in KINDS || EVERYWHERE.test(cmd) || cmd === 'unselect'; }
  function commandRoot() { var r = selNow(); return r ? N.editHost(r.startContainer) : null; }
  function fieldNow() { var f = N.focusedNode(); return f && (f.localName === 'textarea' || f.localName === 'input') ? f : null; }
  methods(DP, {
    execCommand: function (cmd, ui, v) {
      cmd = String(cmd).toLowerCase(); v = v === undefined || v === null ? '' : String(v);
      if (cmd === 'copy' || cmd === 'cut') return copy(cmd);
      if (!supported(cmd) || cmd === 'paste') return false;
      if (cmd === 'stylewithcss') { styleWithCSS = v.toLowerCase() !== 'false'; return true; }
      if (cmd === 'usecss') { styleWithCSS = v.toLowerCase() === 'false'; return true; }
      if (cmd === 'defaultparagraphseparator') { if (!/^(div|p)$/i.test(v)) return false; separator = v.toLowerCase(); return true; }
      var f = fieldNow();
      if (f) return N.fieldCommand(cmd, v);
      var root = commandRoot();
      if (cmd === 'selectall') { selectAllIn(root || D.body); return true; }
      if (cmd === 'unselect') { selSet(null); return true; }
      if (!root) return false;
      if (plainOnly(root) && !/^(insert(text|paragraph|linebreak)|delete|forwarddelete|undo|redo)$/.test(cmd)) return false;
      var kind = KINDS[cmd] || '', ok = true;
      if (DO[cmd]) recorded(root, cmd, function () { ok = DO[cmd](root, v) !== false; });
      else {
        var range = null, r = selNow();
        if ((cmd === 'delete' || cmd === 'forwarddelete') && r.collapsed) {
          var q = N.selErase(cmd === 'delete');
          if (q) { range = new Range(); range.setStart(q[0], q[1]); range.setEnd(q[2], q[3]); } else if (cmd === 'forwarddelete') return true;
        }
        perform(root, kind, v, range);
      }
      if (ok) dispatch(root, inputEvent('input', root, kind, cmd === 'inserttext' ? v : null));
      return ok;
    },
    queryCommandSupported: function (cmd) { return supported(cmd) && !/^paste$/i.test(cmd); },
    queryCommandEnabled: function (cmd) {
      cmd = String(cmd).toLowerCase();
      if (!supported(cmd) || cmd === 'paste') return false;
      if (cmd === 'copy' || cmd === 'cut') return selText_() !== '' && (cmd === 'copy' || !!(fieldNow() || commandRoot()));
      if (EVERYWHERE.test(cmd)) return true;
      if (fieldNow()) return /^(inserttext|delete|forwarddelete|undo|redo)$/.test(cmd);
      var root = commandRoot();
      if (!root) return false;
      if (cmd === 'undo') return historyOf(root).undo.length > 0;
      if (cmd === 'redo') return historyOf(root).redo.length > 0;
      if (cmd === 'createlink') return !selNow().collapsed;
      return true;
    },
    queryCommandState: function (cmd) {
      cmd = String(cmd).toLowerCase();
      var root = commandRoot();
      if (!root) return false;
      if (TOGGLES[cmd]) return stateOf(root, cmd);
      var n = selNow().startContainer;
      if (cmd === 'insertorderedlist' || cmd === 'insertunorderedlist') { var l = listOf_(n, root); return !!l && l.nodeName === (cmd === 'insertorderedlist' ? 'OL' : 'UL'); }
      var a = /^justify(left|right|center|full)$/.exec(cmd);
      if (a) { var t = css(blockOf(n, root), 'textAlign'); return a[1] === 'full' ? t === 'justify' : t === a[1] || a[1] === 'left' && t === 'start'; }
      return cmd === 'stylewithcss' && styleWithCSS;
    },
    queryCommandIndeterm: function () { return false; },
    queryCommandValue: function (cmd) {
      cmd = String(cmd).toLowerCase();
      if (cmd === 'defaultparagraphseparator') return separator;
      var root = commandRoot();
      if (!root) return '';
      var n = selNow().startContainer;
      if (TOGGLES[cmd]) return String(stateOf(root, cmd));
      if (cmd === 'formatblock') { var b = blockOf(n, root); return b === root || CELL.test(b.nodeName) ? '' : b.localName; }
      if (cmd === 'fontsize') { var px = parseFloat(css(n, 'fontSize')), i = 0; [10, 13, 16, 18, 24, 32, 48].forEach(function (s, k) { if (px >= s) i = k; }); return String(i + 1); }
      if (cmd === 'backcolor' || cmd === 'hilitecolor') { for (n = isEl(n) ? n : n.parentNode; isEl(n); n = n.parentNode) { var c = css(n, 'backgroundColor'); if (c !== 'rgba(0, 0, 0, 0)') return c; } return 'rgba(0, 0, 0, 0)'; }
      return VALUES[cmd] ? css(n, VALUES[cmd].css) : '';
    },
    caretRangeFromPoint: function (x, y) {
      var p = this === D && N.caretFromPoint(+x || 0, +y || 0);
      if (!p) return null;
      var r = new Range(); r.setStart(p[0], p[1]); r.collapse(true);
      return r;
    },
    caretPositionFromPoint: function (x, y) {
      var r = this.caretRangeFromPoint(x, y);
      if (!r) return null;
      var c = Object.create(G.CaretPosition.prototype);
      def(c, '_r', r);
      return c;
    }
  });
  domIface('CaretPosition');
  getter(G.CaretPosition.prototype, 'offsetNode', function () { return this._r.startContainer; });
  getter(G.CaretPosition.prototype, 'offset', function () { return this._r.startOffset; });
  def(G.CaretPosition.prototype, 'getClientRect', function () { return this._r.getClientRects()[0] || null; });

  // Campos de formulário: só os eventos, o texto é de fields.rs.
  function fieldInput(target, type, kind, data) { return dispatch(target, inputEvent(type, target, kind, data)); }
  // Para o menu de contexto: 1, há o que desfazer; 2, o que refazer.
  function steps(root) { var h = historyOf(root); return (h.undo.length ? 1 : 0) | (h.redo.length ? 2 : 0); }
  return { steps: steps, selected: selText_, edit: edit, insert: insertOutside, copy: copy, paste: paste, compose: composeRich, selectAll: selectAllIn, field: fieldInput };
  })();
