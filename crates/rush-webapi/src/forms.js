  // O que um formulário envia: `new FormData(form, botão)`, o evento
  // `formdata` e o corpo da navegação (dom.rs, `submit_form`). Colado no
  // prelúdio na marca `@dom:formularios@`.
  var formsBuilding = [];
  // `null`: já está montando a lista deste formulário (um `formdata` que
  // pede outra). `charset` vai no campo escondido `_charset_`.
  function formEntries(form, submitter, charset) {
    if (formsBuilding.indexOf(form) >= 0) return null;
    formsBuilding.push(form);
    try {
      var fd = new FormData();
      def(fd, '_l', formFields(form, submitter || null, charset || 'UTF-8'));
      dispatch(form, trusted(G.FormDataEvent, 'formdata', { bubbles: true, formData: fd }));
      return fd;
    } finally { formsBuilding.splice(formsBuilding.indexOf(form), 1); }
  }
  function formFields(form, submitter, charset) {
    var out = [];
    Array.from(form.elements).forEach(function (el) {
      if (N.isDisabled(el) || closestTag(el.parentElement, ['datalist'])) return;
      var tag = el.localName, name = el.getAttribute('name') || '';
      if (tag.indexOf('-') > 0) {
        // Componente com `static formAssociated` e `internals.setFormValue()`.
        var own = el.constructor.formAssociated ? el.__formValue : null;
        if (own instanceof FormData) own._l.forEach(function (p) { out.push([p[0], p[1]]); });
        else if (own != null && name) out.push([name, own]);
        return;
      }
      if (!name || !/^(input|textarea|select|button)$/.test(tag)) return;
      if (tag === 'select') {
        Array.from(el.options).forEach(function (o) { if (o.selected && !N.isDisabled(o)) out.push([name, o.value]); });
        return;
      }
      var t = tag === 'textarea' ? tag : el.type;
      if ((t === 'checkbox' || t === 'radio') && !el.checked) return;
      if ((t === 'submit' || t === 'button' || t === 'reset') && el !== submitter) return;
      if (t === 'file') {
        var fs = Array.from(el.files || []);
        if (!fs.length) fs.push(new G.File([], '', { type: 'application/octet-stream' }));
        fs.forEach(function (f) { out.push([name, f]); });
        return;
      }
      out.push([name, t === 'hidden' && /^_charset_$/i.test(name) ? charset : el.value]);
    });
    // O botão de imagem não está em `elements`: manda onde foi clicado.
    if (submitter && submitter.type === 'image' && !N.isDisabled(submitter)) {
      var at = submitter.__clickAt || [0, 0], pre = submitter.getAttribute('name');
      pre = pre ? pre + '.' : '';
      out.push([pre + 'x', String(Math.round(at[0]))], [pre + 'y', String(Math.round(at[1]))]);
    }
    return out;
  }
  function formBody(form, submitter, multi) {
    var charset = N.formEncoding(form), fd = formEntries(form, submitter, charset);
    if (!fd) return null;
    if (multi) { var m = multipart(fd, charset === 'UTF-8' ? null : charset); return [m.bytes, m.type]; }
    var flat = [];
    function crlf(s) { return String(s).replace(/\r?\n|\r/g, '\r\n'); }
    fd._l.forEach(function (p) { flat.push(crlf(p[0]), crlf(p[1] instanceof Blob ? p[1].name : p[1])); });
    return N.formSerialize(flat, charset);
  }
