  // `DataTransfer` e o arrastar e soltar do lado da página: quem conduz é o
  // navegador (drag.rs), e aqui ficam os eventos, os dados e o que acontece
  // quando a página não trata nada. Colado em ifaces.js (vê os auxiliares
  // de lá).
  //
  // Os dados moram num armazém com um modo: `rw` (o `dragstart`, o `copy` e
  // os montados pelo script), `r` (o `drop` e o `paste`), `p` (os outros: só
  // os tipos aparecem) e `off` (o evento acabou: nada aparece).
  var DataTransferItem = domIface('DataTransferItem');
  function dtItem(kind, type, data) { var i = Object.create(DataTransferItem.prototype); def(i, '_d', { kind: kind, type: type, data: data }); return i; }
  function dtOf(i) { return i && i._d || illegalInvocation(); }
  function dtReads(i) { var s = i._d.store; return !s || s.mode === 'rw' || s.mode === 'r'; }
  getter(DataTransferItem.prototype, 'kind', function () { var d = dtOf(this); return d.store && d.store.mode === 'off' ? '' : d.kind; });
  getter(DataTransferItem.prototype, 'type', function () { var d = dtOf(this); return d.store && d.store.mode === 'off' ? '' : d.type; });
  methods(DataTransferItem.prototype, {
    getAsString: function (cb) {
      var d = dtOf(this);
      if (d.kind === 'string' && typeof cb === 'function' && dtReads(this)) setTimeout(function () { callListener(cb, undefined, d.data); }, 0);
    },
    getAsFile: function () { var d = dtOf(this); return d.kind === 'file' && dtReads(this) ? d.data : null; },
    // Sem o sistema de arquivos: quem chama cai no `getAsFile`.
    webkitGetAsEntry: function () { dtOf(this); return null; }
  });
  var DataTransferItemList = itemsIface('DataTransferItemList');
  delete DataTransferItemList.prototype.item;
  function dtSync(dt, items) {
    items.forEach(function (i) { i._d.store = dt._s; });
    setItems(dt._v.items, items);
    setItems(dt._v.files, dt._s.mode === 'p' ? [] : items.filter(function (i) { return i._d.kind === 'file'; }).map(function (i) { return i._d.data; }));
  }
  function dtWrites(dt) { return dt._s.mode === 'rw'; }
  methods(DataTransferItemList.prototype, {
    add: function (data, type) {
      var l = itemsOf(this).slice(), item;
      if (data instanceof G.File) item = dtItem('file', data.type, data);
      else {
        if (arguments.length < 2) throw new TypeError("Failed to execute 'add' on 'DataTransferItemList': parameter 1 is not of type 'File'.");
        type = String(type).toLowerCase();
        if (dtWrites(this._dt) && l.some(function (i) { return i._d.kind === 'string' && i._d.type === type; })) throw new DOMException("Failed to execute 'add' on 'DataTransferItemList': An item already exists for type '" + type + "'.", 'NotSupportedError');
        item = dtItem('string', type, String(data));
      }
      if (!dtWrites(this._dt)) return null;
      l.push(item);
      dtSync(this._dt, l);
      return item;
    },
    remove: function (i) {
      var l = itemsOf(this).slice();
      if (!dtWrites(this._dt)) throw new DOMException("Failed to execute 'remove' on 'DataTransferItemList': The list is not writable.", 'InvalidStateError');
      i = i >>> 0;
      if (i < l.length) { l.splice(i, 1); dtSync(this._dt, l); }
    },
    clear: function () { itemsOf(this); if (dtWrites(this._dt)) dtSync(this._dt, []); }
  });
  // Na ordem dos bits do navegador: copiar 1, ligar 2, mover 4.
  var EFFECTS = ['none', 'copy', 'link', 'copyLink', 'move', 'copyMove', 'linkMove', 'all'], ONE = { none: 0, copy: 1, link: 2, move: 4 };
  function effectBits(name) { return name === 'uninitialized' ? 15 : EFFECTS.indexOf(name); }
  function effectName(bits) { return bits === 15 ? 'uninitialized' : EFFECTS[bits & 7]; }
  function dtNew(dt, mode, items) {
    var list = listOf(DataTransferItemList, []);
    def(list, '_dt', dt);
    def(dt, '_s', { mode: mode, image: null });
    def(dt, '_v', { items: list, files: listOf(FileList, []), dropEffect: 'none', effectAllowed: 'none' });
    dtSync(dt, items);
    return dt;
  }
  var DataTransfer = domIface('DataTransfer', null, function DataTransfer() {
    if (!new.target) throw new TypeError("Failed to construct 'DataTransfer': Please use the 'new' operator.");
    dtNew(this, 'rw', []);
  });
  function dtMake(mode, items) { return dtNew(Object.create(DataTransfer.prototype), mode, items); }
  // O evento acabou: quem guardou o objeto não lê mais nada.
  function dtOff(dt) { dt._s.mode = 'off'; setItems(dt._v.items, []); setItems(dt._v.files, []); }
  slots(DataTransfer.prototype, 'items files');
  slots(DataTransfer.prototype, 'dropEffect effectAllowed', {
    dropEffect: function (v, old) { return Object.prototype.hasOwnProperty.call(ONE, v) ? v : old; },
    effectAllowed: function (v, old) { return effectBits(v) < 0 ? old : v; }
  });
  var setAllowed = Object.getOwnPropertyDescriptor(DataTransfer.prototype, 'effectAllowed');
  getter(DataTransfer.prototype, 'effectAllowed', setAllowed.get, function (v) {
    if (this && this._s && dtWrites(this)) setAllowed.set.call(this, v);
  });
  getter(DataTransfer.prototype, 'types', function () {
    var out = [], file = false;
    itemsOf(this.items).forEach(function (i) { if (i._d.kind === 'file') file = true; else out.push(i._d.type); });
    if (file) out.push('Files');
    return Object.freeze(out);
  });
  function dtFormat(f) { f = String(f).toLowerCase(); return f === 'text' ? 'text/plain' : f === 'url' ? 'text/uri-list' : f; }
  function firstUrl(list) { return list.split(/\r?\n/).filter(function (l) { return l && l[0] !== '#'; })[0] || ''; }
  function dtRead(dt, type) {
    var i = itemsOf(dt.items).filter(function (x) { return x._d.kind === 'string' && x._d.type === type; })[0];
    return i ? i._d.data : '';
  }
  function dtPut(dt, type, data) {
    var l = itemsOf(dt.items).filter(function (x) { return x._d.kind !== 'string' || x._d.type !== type; });
    l.push(dtItem('string', type, String(data)));
    dtSync(dt, l);
  }
  methods(DataTransfer.prototype, {
    getData: function (format) {
      if (!arguments.length) throw new TypeError("Failed to execute 'getData' on 'DataTransfer': 1 argument required, but only 0 present.");
      if (this._s.mode === 'p' || this._s.mode === 'off') return '';
      var text = dtRead(this, dtFormat(format));
      return String(format).toLowerCase() === 'url' ? firstUrl(text) : text;
    },
    setData: function (format, data) {
      if (arguments.length < 2) throw new TypeError("Failed to execute 'setData' on 'DataTransfer': 2 arguments required, but only " + arguments.length + ' present.');
      data = String(data); format = dtFormat(format);
      if (dtWrites(this)) dtPut(this, format, data);
    },
    clearData: function (format) {
      var type = format === undefined ? null : dtFormat(format);
      if (dtWrites(this)) dtSync(this, itemsOf(this.items).filter(function (x) { return x._d.kind === 'file' || type !== null && x._d.type !== type; }));
    },
    setDragImage: function (image, x, y) {
      if (arguments.length < 3) throw new TypeError("Failed to execute 'setDragImage' on 'DataTransfer': 3 arguments required, but only " + arguments.length + ' present.');
      if (!(image instanceof G.Element)) throw new TypeError("Failed to execute 'setDragImage' on 'DataTransfer': parameter 1 is not of type 'Element'.");
      if (dtWrites(this)) this._s.image = [image, x | 0, y | 0];
    }
  });

  // ---------------------------------------------------- arrastar e soltar
  // `src`: de onde saiu o arrasto desta página. `over`: o elemento embaixo do
  // ponteiro e o último efeito combinado.
  var dragSrc = null, dragOn = null;
  function dragEvent(type, target, dt, p, more) {
    var e = trusted(G.DragEvent, type, Object.assign({
      bubbles: true, cancelable: type !== 'dragend' && type !== 'dragleave', composed: true, view: G, dataTransfer: dt,
      clientX: p.x, clientY: p.y, screenX: p.x, screenY: p.y + 85, buttons: type === 'drop' || type === 'dragend' ? 0 : 1,
      ctrlKey: !!(p.m & 1), shiftKey: !!(p.m & 2), altKey: !!(p.m & 4), metaKey: !!(p.m & 8)
    }, more || {}));
    return dispatch(target, e);
  }
  function absolute(node) {
    if (!node.querySelectorAll) return;
    [['a[href]', 'href'], ['img[src]', 'src']].forEach(function (k) {
      Array.from(node.querySelectorAll(k[0])).forEach(function (el) { try { el.setAttribute(k[1], new G.URL(el.getAttribute(k[1]), D.baseURI).href); } catch (e) {} });
    });
  }
  // O html de um pedaço da página, num documento à parte (nada carrega).
  function htmlOf(nodes) {
    var box = D.implementation.createHTMLDocument('').body;
    nodes.forEach(function (n) { box.appendChild(box.ownerDocument.importNode(n, true)); });
    absolute(box);
    return box.innerHTML;
  }
  function isField(el) { return el && (el.localName === 'textarea' || el.localName === 'input' && /^(text|search|tel|url|email|password|number)$/.test(el.type)); }
  function usable(el) { return !el.disabled && !el.readOnly && !el.matches(':disabled'); }
  function isFileInput(el) { return el.localName === 'input' && el.type === 'file' && !el.disabled; }
  // O padrão de cada coisa que se arrasta: o endereço e o texto do link, a
  // imagem, ou o que está selecionado.
  function fillDrag(dt, src, isText) {
    if (isText) {
      var f = N.focusedNode(), text = Editing.selected();
      if (!text) return false;
      dtPut(dt, 'text/plain', text);
      if (!isField(f) && selNow()) dtPut(dt, 'text/html', htmlOf([selNow().cloneContents()]));
      return true;
    }
    var link = src.closest('a[href]'), img = src.localName === 'img' ? src : null;
    if (src.getAttribute('draggable') === 'true' && !(img || src === link)) return true;
    var url = link ? link.href : img && (img.currentSrc || img.src);
    if (!url) return true;
    dtPut(dt, 'text/uri-list', url);
    if (link) dtPut(dt, 'text/plain', url);
    dtPut(dt, 'text/html', htmlOf([img || link]));
    return true;
  }
  // `[itens, efeitos, imagem ou null, x, y]`, ou `null` se não é para arrastar.
  function dragStart(src, isText, x, y, m) {
    dragSrc = null;
    var dt = dtMake('rw', []), f = N.focusedNode(), r = isText && !isField(f) ? selNow() : null;
    dt._v.effectAllowed = 'uninitialized';
    if (!fillDrag(dt, src, isText)) return null;
    var ok = dragEvent('dragstart', src, dt, { x: x, y: y, m: m });
    var items = itemsOf(dt.items).filter(function (i) { return i._d.kind === 'string'; }).map(function (i) { return [i._d.type, i._d.data]; });
    var bits = effectBits(dt._v.effectAllowed), image = dt._s.image;
    dtOff(dt);
    if (!ok) return null;
    dragSrc = { el: src, allowed: dt._v.effectAllowed, text: isText, field: isText && isField(f) ? f : null, range: r && r.cloneRange(), root: r && N.editHost(r.startContainer) };
    return [items, bits, image && image[0], image ? image[1] : 0, image ? image[2] : 0];
  }
  // Como o Chrome escolhe quando a página não diz: com tudo permitido, copiar.
  function defaultEffect(allowed, m) {
    if (m) {
      var want = (m & 3) === 3 || m & 4 ? 2 : m & 1 ? 1 : m & 2 ? 4 : 0;
      if (want && allowed & want) return want;
    }
    var a = allowed & 7;
    return a === 7 ? 1 : a & 4 || a & 1 || a & 2;
  }
  function mayMove() { return !!dragSrc && dragSrc.text && !!(dragSrc.field ? usable(dragSrc.field) : dragSrc.root); }
  // O que soltar faz se a página não tratar: 0, nada.
  function plainDrop(target, kinds, allowed, m) {
    if (isFileInput(target)) return kinds.some(function (k) { return k[0]; }) && allowed & 1;
    var has = kinds.some(function (k) { return !k[0] && /^text\/(plain|uri-list)$/.test(k[1]); });
    if (!has || !(isField(target) ? usable(target) : N.editHost(target))) return 0;
    return allowed & 4 && !(m & 1) && mayMove() ? 4 : allowed & 1 || allowed & 4;
  }
  function dragKinds(kinds) {
    return kinds.map(function (k) { return dtItem(k[0] ? 'file' : 'string', k[1], null); });
  }
  function leaveDrag(p, to) {
    var old = dragOn;
    dragOn = null;
    if (!old || !old.el.isConnected) return;
    var dt = dtMake('p', dragKinds(old.kinds));
    dt._v.effectAllowed = effectName(old.allowed);
    dragEvent('dragleave', old.el, dt, p || old.p, { relatedTarget: to || null });
    dtOff(dt);
  }
  // 1, 2 ou 4: aceita com este efeito; 0: ninguém quis; -1: recusou.
  function dragOver(target, x, y, m, kinds, allowed) {
    var p = { x: x, y: y, m: m }, old = dragOn && dragOn.el;
    function ask(type, more) {
      var dt = dtMake('p', dragKinds(kinds));
      dt._v.effectAllowed = effectName(allowed);
      dt._v.dropEffect = effectName(defaultEffect(allowed, m));
      var ok = dragEvent(type, target, dt, p, more), effect = ONE[dt._v.dropEffect] & allowed;
      dtOff(dt);
      return ok ? 0 : effect || -1;
    }
    if (old !== target) {
      ask('dragenter', { relatedTarget: old || null });
      leaveDrag(p, target);
    }
    dragOn = { el: target, p: p, kinds: kinds, allowed: allowed };
    if (!target.isConnected) return 0;
    var r = ask('dragover');
    return r || (target.isConnected ? plainDrop(target, kinds, allowed, m) : 0);
  }
  // `true` se alguém ficou com os dados.
  function dragDrop(target, x, y, m, effect, allowed, texts, files) {
    var p = { x: x, y: y, m: m };
    dragOn = null;
    var items = texts.map(function (t) { return dtItem('string', t[0], t[1]); });
    files.forEach(function (f) { var file = new G.File([bytes(f[2])], f[0], { type: f[1], lastModified: f[3] }); items.push(dtItem('file', f[1], file)); });
    var dt = dtMake('r', items);
    dt._v.effectAllowed = effectName(allowed);
    dt._v.dropEffect = effectName(effect);
    try {
      if (!dragEvent('drop', target, dt, p)) return true;
      if (!target.isConnected) return false;
      if (isFileInput(target)) {
        if (!files.length || target.webkitdirectory) return false;
        N.setInputFiles(target, target.multiple ? files : files.slice(0, 1));
        dispatch(target, trusted(Event, 'input', { bubbles: true, composed: true }));
        dispatch(target, trusted(Event, 'change', { bubbles: true }));
        return true;
      }
      var text = dtRead(dt, 'text/plain') || firstUrl(dtRead(dt, 'text/uri-list'));
      return !!text && dropText(target, p, text, dt, effect === 4 && mayMove());
    } finally { dtOff(dt); }
  }
  function dropText(target, p, text, dt, move) {
    var from = move ? dragSrc : null;
    if (isField(target)) {
      if (!usable(target)) return false;
      if (from && from.field === target) return N.dropInField(target, p.x, p.y, text, true);
      if (from) takeAway(from);
      return target.isConnected && N.dropInField(target, p.x, p.y, text, false);
    }
    var root = N.editHost(target), at = root && N.caretFromPoint(p.x, p.y);
    if (!at || !root.contains(at[0])) return false;
    var r = new Range();
    r.setStart(at[0], at[1]); r.collapse(true);
    if (from) {
      // Soltar dentro do que está sendo levado não muda nada.
      if (from.range && from.range.comparePoint(at[0], at[1]) === 0) return false;
      takeAway(from);
      if (!root.contains(r.startContainer)) return false;
    }
    root.focus({ preventScroll: true });
    selNew(r.startContainer, r.startOffset, r.startContainer, r.startOffset);
    Editing.insert(root, 'insertFromDrop', text, dtRead(dt, 'text/html'), dt);
    return true;
  }
  // Mover: o texto sai de onde estava.
  function takeAway(from) {
    if (from.field) { if (from.field.isConnected) N.eraseDragged(from.field); return; }
    var r = from.range;
    if (from.root.isConnected && from.root.contains(r.startContainer) && from.root.contains(r.endContainer)) Editing.edit(from.root, 'deleteByDrag', null, r.startContainer, r.startOffset, r.endContainer, r.endOffset);
  }
  function dragTell(type, x, y, m, effect) {
    if (!dragSrc || !dragSrc.el.isConnected) return;
    var dt = dtMake('p', []);
    dt._v.effectAllowed = dragSrc.allowed;
    dt._v.dropEffect = effectName(effect || 0);
    dragEvent(type, dragSrc.el, dt, { x: x, y: y, m: m });
    dtOff(dt);
  }
  function dragEnd(x, y, m, effect) { leaveDrag(null, null); dragTell('dragend', x, y, m, effect); dragSrc = null; }
