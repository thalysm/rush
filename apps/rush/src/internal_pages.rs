//! HTML das páginas internas da frente "navegador do dia a dia":
//! `about:history`, `about:bookmarks`, `about:downloads`, as páginas de
//! erro de rede e o aviso de certificado.
//!
//! As páginas são HTML/CSS/JS comuns, desenhadas pelo próprio motor, no
//! tema escuro da janela. Os dados iniciais vão embutidos (a página aparece
//! pronta, inclusive no modo `--shot`); mudanças passam por
//! `rushSettings.call` (canal de `privileged.rs`, ver `internal_api.rs`).

use crate::internal_api;
use crate::json::Json;

/// Estilo comum. As cores são variáveis: o padrão é o tema escuro, e o
/// script da página aplica o tema atual do navegador (ver `THEME_JS`).
const BASE_CSS: &str = r#"
:root { --top: #201d2b; --bottom: #141319; --text: #f1eff8; --dim: #a7a3b8; --hover: #2a2736;
  --active: #34304a; --accent: #a58cf6; --on-accent: #16131f; --field: #24212f; --outline: #3a364a;
  --popup: #23202e; --secure: #6dd5a0; --card: rgba(255, 255, 255, 0.035); --card-line: rgba(255, 255, 255, 0.07);
  --accent-soft: rgba(165, 140, 246, 0.16); --danger: #ff8fa3; --danger-bg: rgba(255, 120, 150, 0.12);
  --danger-line: rgba(255, 120, 150, 0.3); }
body { margin: 0; background: var(--bottom); background-image: linear-gradient(180deg, var(--top) 0%, var(--bottom) 100%); background-attachment: fixed; color: var(--text); font-family: "Segoe UI", system-ui, sans-serif; font-size: 14px; }
a { color: var(--accent); text-decoration: none; }
.wrap { max-width: 900px; margin: 0 auto; padding: 34px 28px 80px; }
.head { display: flex; align-items: center; gap: 14px; margin-bottom: 22px; }
.head h1 { font-size: 26px; margin: 0; font-weight: 700; letter-spacing: -0.5px; }
.head .icon { width: 40px; height: 40px; border-radius: 12px; display: flex; align-items: center; justify-content: center;
  background: linear-gradient(135deg, #a58cf6, #6f5bd6); }
.head .icon svg { width: 22px; height: 22px; }
.head .grow { flex: 1; }
.tools { display: flex; align-items: center; gap: 10px; margin-bottom: 18px; }
.search { flex: 1; background: var(--field); border: 1px solid var(--outline); border-radius: 10px; padding: 9px 12px;
  color: var(--text); font-size: 14px; }
.btn { background: var(--field); color: var(--text); border: 1px solid var(--outline); border-radius: 9px; padding: 8px 14px;
  font-size: 13px; cursor: pointer; }
.btn:hover { background: var(--active); }
.btn.primary { background: var(--accent); color: var(--on-accent); border-color: var(--accent); font-weight: 700; }
.btn.primary:hover { filter: brightness(1.08); }
.btn.danger { background: var(--danger-bg); border-color: var(--danger-line); color: var(--danger); }
.btn.small { padding: 5px 10px; font-size: 12px; }
.muted { color: var(--dim); }
.card { background: var(--card); border: 1px solid var(--card-line); border-radius: 14px; padding: 6px; margin-bottom: 14px; }
.row { display: flex; align-items: center; gap: 12px; padding: 8px 10px; border-radius: 9px; }
.row:hover { background: var(--hover); }
.badge { width: 28px; height: 28px; border-radius: 8px; display: flex; align-items: center; justify-content: center;
  font-weight: 700; font-size: 13px; color: #16141d; flex-shrink: 0; }
.main { flex: 1; min-width: 0; }
.title { overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
.sub { color: var(--dim); font-size: 12px; overflow: hidden; white-space: nowrap; text-overflow: ellipsis; margin-top: 2px; }
.x { background: transparent; border: 0; color: var(--dim); font-size: 15px; padding: 4px 8px; border-radius: 7px; cursor: pointer; }
.x:hover { background: var(--active); color: var(--text); }
.empty { text-align: center; color: var(--dim); padding: 60px 0; }
.empty b { display: block; color: var(--text); font-size: 16px; margin-bottom: 6px; }
.scrim { position: fixed; left: 0; top: 0; right: 0; bottom: 0; background: rgba(8, 7, 12, 0.66);
  display: flex; align-items: center; justify-content: center; }
.dialog { width: 440px; background: var(--popup); border: 1px solid var(--outline); border-radius: 16px; padding: 22px 22px 18px; }
.dialog h2 { margin: 0 0 6px; font-size: 18px; }
.dialog p { margin: 0 0 16px; color: var(--dim); }
.label { font-size: 12px; color: var(--dim); margin: 14px 0 6px; }
.pills { display: flex; flex-wrap: wrap; gap: 6px; }
.pill { background: var(--field); border: 1px solid var(--outline); color: var(--text); border-radius: 99px; padding: 6px 12px; font-size: 12px; cursor: pointer; }
.pill.on { background: var(--accent); border-color: var(--accent); color: var(--on-accent); font-weight: 700; }
.check { display: flex; align-items: center; gap: 10px; padding: 8px 4px; cursor: pointer; }
.box { width: 18px; height: 18px; border-radius: 5px; border: 2px solid var(--dim); display: flex; align-items: center;
  justify-content: center; font-size: 12px; color: var(--on-accent); font-weight: 700; }
.check.on .box { background: var(--accent); border-color: var(--accent); }
.actions { display: flex; justify-content: flex-end; gap: 10px; margin-top: 20px; }
.field { width: 100%; box-sizing: border-box; background: var(--field); border: 1px solid var(--outline); border-radius: 9px;
  padding: 9px 11px; color: var(--text); font-size: 14px; }
.toast { position: fixed; left: 50%; bottom: 26px; margin-left: -170px; width: 340px; text-align: center; background: var(--popup);
  border: 1px solid var(--outline); color: var(--text); border-radius: 12px; padding: 11px 14px; font-size: 13px; }
"#;

/// Paleta das letras dos sites (estável por host).
const LETTER_JS: &str = r#"
var COLORS = ['#a58cf6', '#7cc7ff', '#7ee0b5', '#ffc46b', '#ff8fa3', '#c9a7ff', '#8fe3e0', '#ffb38a'];
function esc(s) { return String(s == null ? '' : s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;'); }
function badge(host, title) {
  var t = (host || title || '?').replace(/^www\./, '');
  var h = 0; for (var i = 0; i < t.length; i++) h = (h * 31 + t.charCodeAt(i)) >>> 0;
  return '<div class="badge" style="background:' + COLORS[h % COLORS.length] + '">' + esc(t.charAt(0).toUpperCase()) + '</div>';
}
function api(m, a) {
  if (!window.rushSettings) return Promise.reject(new Error('ponte indisponível'));
  return rushSettings.call(m, a || {});
}
var toastTimer = 0;
function toast(msg) {
  var t = document.getElementById('toast');
  if (!t) { t = document.createElement('div'); t.id = 'toast'; t.className = 'toast'; document.body.appendChild(t); }
  t.textContent = msg; t.style.display = 'block';
  clearTimeout(toastTimer);
  toastTimer = setTimeout(function () { t.style.display = 'none'; }, 2600);
}
function fail(e) { toast('Erro: ' + (e && e.message ? e.message : e)); }
// Tema do navegador (claro ou escuro): os dados iniciais trazem o atual e o
// canal avisa quando muda.
function applyTheme(T) {
  if (!T) return;
  var st = document.documentElement.style;
  var map = { top: '--top', bottom: '--bottom', text: '--text', dim: '--dim', hover: '--hover',
    active: '--active', accent: '--accent', onAccent: '--on-accent', field: '--field',
    outline: '--outline', popup: '--popup', secure: '--secure' };
  for (var k in map) if (T[k]) st.setProperty(map[k], T[k]);
  st.setProperty('--card', T.dark ? 'rgba(255, 255, 255, 0.035)' : T.popup);
  st.setProperty('--card-line', T.dark ? 'rgba(255, 255, 255, 0.07)' : T.outline);
  st.setProperty('--accent-soft', T.dark ? 'rgba(165, 140, 246, 0.16)' : 'rgba(111, 91, 214, 0.12)');
  st.setProperty('--danger', T.dark ? '#ff8fa3' : '#b3261e');
  st.setProperty('--danger-bg', T.dark ? 'rgba(255, 120, 150, 0.12)' : 'rgba(179, 38, 30, 0.08)');
  st.setProperty('--danger-line', T.dark ? 'rgba(255, 120, 150, 0.3)' : 'rgba(179, 38, 30, 0.3)');
}
applyTheme(DATA.theme);
if (window.rushSettings) rushSettings.subscribe(function (s, T) { applyTheme(T); });
"#;

const ICON_HISTORY: &str = r##"<svg viewBox="0 0 24 24" fill="none" stroke="#16141d" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/></svg>"##;
const ICON_STAR: &str = r##"<svg viewBox="0 0 24 24" fill="#16141d"><path d="M12 3.2l2.6 5.5 6 .7-4.5 4.1 1.2 5.9L12 16.4l-5.3 3 1.2-5.9-4.5-4.1 6-.7z"/></svg>"##;
const ICON_DOWNLOAD: &str = r##"<svg viewBox="0 0 24 24" fill="none" stroke="#16141d" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><path d="M12 4v11"/><path d="M7 10.5l5 5 5-5"/><path d="M5 20h14"/></svg>"##;

fn shell(
    title: &str,
    icon: &str,
    heading: &str,
    extra_css: &str,
    body: &str,
    data: &Json,
    script: &str,
) -> String {
    format!(
        "<!doctype html><html lang=\"pt-BR\"><head><meta charset=\"utf-8\"><title>{title}</title>\
         <style>{BASE_CSS}{extra_css}</style></head><body>\
         <div class=\"wrap\"><div class=\"head\"><div class=\"icon\">{icon}</div><h1>{heading}</h1><div class=\"grow\"></div></div>\
         {body}</div>\
         <script>var DATA = {};{LETTER_JS}{script}</script></body></html>",
        data.to_compact()
    )
}

// ------------------------------------------------------------ histórico

const HISTORY_CSS: &str = r#"
.day h2 { font-size: 13px; color: var(--dim); font-weight: 600; margin: 22px 6px 8px; display: flex; align-items: center; }
.day h2 span { flex: 1; }
.time { color: var(--dim); font-size: 12px; width: 42px; flex-shrink: 0; }
.more { text-align: center; margin-top: 10px; }
"#;

const HISTORY_JS: &str = r#"
var state = { q: '', data: DATA.history, range: 'hour', opts: { history: true, cookies: true, cache: true, downloads: false } };
function rowHtml(it) {
  return '<div class="row" data-url="' + esc(it.url) + '" data-ts="' + it.ts + '">' +
    '<div class="time">' + esc(it.time) + '</div>' + badge(it.host, it.title) +
    '<div class="main"><a class="title" href="' + esc(it.url) + '">' + esc(it.title || it.url) + '</a>' +
    '<div class="sub">' + esc(it.host + it.url.replace(/^[a-z]+:\/\/[^\/?#]*/, '').replace(/^\/$/, '')) + '</div></div>' +
    '<button class="x" title="Remover tudo deste site" data-host="' + esc(it.host) + '">⌫</button>' +
    '<button class="x" title="Remover do histórico" data-del="1">✕</button></div>';
}
function render() {
  var d = state.data || { days: [] };
  var list = document.getElementById('list');
  if (!d.days || !d.days.length) {
    list.innerHTML = '<div class="empty"><b>' + (state.q ? 'Nada encontrado' : 'Nenhuma página no histórico') +
      '</b>' + (state.q ? 'Tente outras palavras.' : 'As páginas que você visitar aparecem aqui, por dia.') + '</div>';
    return;
  }
  var html = '';
  d.days.forEach(function (day) {
    html += '<div class="day"><h2><span>' + esc(day.label) + '</span>' +
      '<button class="btn small" data-from="' + day.start + '" data-to="' + day.end + '">Apagar este dia</button></h2><div class="card">';
    day.items.forEach(function (it) { html += rowHtml(it); });
    html += '</div></div>';
  });
  if (d.more) html += '<div class="more"><button class="btn" id="more">Mostrar mais</button></div>';
  list.innerHTML = html;
}
function load(append) {
  var args = { q: state.q };
  if (append && state.data && state.data.next) args.before = state.data.next;
  return api('history.query', args).then(function (d) {
    if (append && state.data) { d.days = mergeDays(state.data.days, d.days); }
    state.data = d; render();
  }, fail);
}
function mergeDays(a, b) {
  var out = a.slice();
  b.forEach(function (day) {
    var last = out[out.length - 1];
    if (last && last.label === day.label) last.items = last.items.concat(day.items); else out.push(day);
  });
  return out;
}
document.getElementById('q').addEventListener('input', function (e) {
  state.q = e.target.value; clearTimeout(state.t);
  state.t = setTimeout(function () { load(false); }, 150);
});
document.getElementById('list').addEventListener('click', function (e) {
  var t = e.target;
  if (t.id === 'more') { load(true); return; }
  if (t.getAttribute('data-from')) {
    api('history.remove', { items: dayItems(t) }).then(function (n) { toast(n + ' visitas apagadas'); load(false); }, fail);
    return;
  }
  var row = t.closest ? t.closest('.row') : null;
  if (!row) return;
  if (t.getAttribute('data-del')) {
    api('history.remove', { items: [{ url: row.getAttribute('data-url'), ts: Number(row.getAttribute('data-ts')) }] })
      .then(function () { load(false); }, fail);
  } else if (t.getAttribute('data-host')) {
    var host = t.getAttribute('data-host');
    api('history.removeHost', { host: host }).then(function (n) { toast(n + ' visitas de ' + host + ' apagadas'); load(false); }, fail);
  }
});
function dayItems(btn) {
  var from = Number(btn.getAttribute('data-from')), to = Number(btn.getAttribute('data-to')), out = [];
  (state.data.days || []).forEach(function (d) {
    if (d.start === from) d.items.forEach(function (it) { if (it.ts >= from && it.ts < to) out.push({ url: it.url, ts: it.ts }); });
  });
  return out;
}
// "Limpar dados de navegação".
var RANGES = [['hour', 'Última hora'], ['day', 'Últimas 24 horas'], ['week', 'Últimos 7 dias'], ['month', 'Últimas 4 semanas'], ['all', 'Todo o período']];
var KINDS = [['history', 'Histórico de navegação', 'Páginas visitadas e sugestões da barra de endereço'],
  ['cookies', 'Cookies e dados de sites', 'Você sai da maioria dos sites'],
  ['cache', 'Imagens e arquivos em cache', 'Alguns sites carregam mais devagar na próxima visita'],
  ['downloads', 'Lista de downloads', 'Os arquivos baixados continuam na pasta']];
function dialog() {
  var h = '<div class="scrim" id="scrim"><div class="dialog"><h2>Limpar dados de navegação</h2>' +
    '<p>Escolha o período e o que apagar.</p><div class="label">Período</div><div class="pills">';
  RANGES.forEach(function (r) { h += '<button class="pill' + (state.range === r[0] ? ' on' : '') + '" data-range="' + r[0] + '">' + r[1] + '</button>'; });
  h += '</div><div class="label">Apagar</div>';
  KINDS.forEach(function (k) {
    h += '<div class="check' + (state.opts[k[0]] ? ' on' : '') + '" data-kind="' + k[0] + '"><div class="box">' +
      (state.opts[k[0]] ? '✓' : '') + '</div><div><div>' + k[1] + '</div><div class="sub">' + k[2] + '</div></div></div>';
  });
  h += '<div class="actions"><button class="btn" id="cancel">Cancelar</button><button class="btn primary" id="go">Limpar dados</button></div></div></div>';
  var old = document.getElementById('scrim');
  if (old) old.parentNode.removeChild(old);
  var wrap = document.createElement('div'); wrap.innerHTML = h; document.body.appendChild(wrap.firstChild);
  document.getElementById('scrim').addEventListener('click', onDialog);
}
function onDialog(e) {
  var t = e.target;
  var pill = t.closest ? t.closest('[data-range]') : null;
  var chk = t.closest ? t.closest('[data-kind]') : null;
  if (pill) { state.range = pill.getAttribute('data-range'); dialog(); return; }
  if (chk) { var k = chk.getAttribute('data-kind'); state.opts[k] = !state.opts[k]; dialog(); return; }
  if (t.id === 'cancel' || t.id === 'scrim') { closeDialog(); return; }
  if (t.id === 'go') {
    var a = { range: state.range, history: state.opts.history, cookies: state.opts.cookies, cache: state.opts.cache, downloads: state.opts.downloads };
    api('data.clear', a).then(function (r) {
      closeDialog();
      toast('Apagado: ' + r.history + ' visitas, ' + r.cookies + ' cookies, ' + r.cache + ' itens do cache, ' + r.downloads + ' downloads');
      load(false);
    }, fail);
  }
}
function closeDialog() { var s = document.getElementById('scrim'); if (s) s.parentNode.removeChild(s); }
document.getElementById('clear').addEventListener('click', dialog);
if (location.hash === '#limpar') dialog();
render();
"#;

pub fn history_page(data: &Json) -> String {
    shell(
        "Histórico",
        ICON_HISTORY,
        "Histórico",
        HISTORY_CSS,
        r#"<div class="tools"><input id="q" class="search" placeholder="Buscar no histórico" autocomplete="off">
<button class="btn" id="clear">Limpar dados de navegação…</button></div><div id="list"></div>"#,
        data,
        HISTORY_JS,
    )
}

// ------------------------------------------------------------ favoritos

const BOOKMARKS_CSS: &str = r#"
.cols { display: flex; gap: 16px; align-items: flex-start; }
.tree { width: 230px; flex-shrink: 0; }
.folder { display: flex; align-items: center; gap: 8px; padding: 7px 10px; border-radius: 9px; cursor: pointer; color: var(--text); }
.folder:hover { background: var(--hover); }
.folder.on { background: var(--active); color: var(--text); font-weight: 600; }
.folder .n { margin-left: auto; color: var(--dim); font-size: 12px; }
.list { flex: 1; min-width: 0; }
.fbadge { background: var(--active); color: var(--text); }
.path { color: var(--dim); font-size: 12px; margin: 2px 4px 10px; }
.picker { max-height: 180px; overflow: auto; border: 1px solid var(--outline); border-radius: 9px; padding: 4px; }
"#;

const BOOKMARKS_JS: &str = r##"
var B = { tree: DATA.bookmarks.tree, folders: DATA.bookmarks.folders, sel: 1, q: '', found: null, edit: null };
function find(nodes, id) {
  for (var i = 0; i < nodes.length; i++) {
    if (nodes[i].id === id) return nodes[i];
    if (nodes[i].children) { var f = find(nodes[i].children, id); if (f) return f; }
  }
  return null;
}
function count(n) { var c = 0; (n.children || []).forEach(function (k) { c += k.children ? count(k) : 1; }); return c; }
function renderTree() {
  var h = '';
  B.folders.forEach(function (f) {
    var node = find(B.tree, f.id);
    h += '<div class="folder' + (B.sel === f.id && !B.q ? ' on' : '') + '" data-folder="' + f.id + '" style="padding-left:' + (10 + f.depth * 16) + 'px">' +
      (f.id === 1 ? '★' : '▸') + ' <span>' + esc(f.title) + '</span><span class="n">' + (node ? count(node) : 0) + '</span></div>';
  });
  document.getElementById('tree').innerHTML = h;
}
function itemRow(n, i, len, folderPath) {
  if (n.children) {
    return '<div class="row" data-id="' + n.id + '"><div class="badge fbadge">▸</div><div class="main"><a class="title" href="#" data-open="' + n.id + '">' +
      esc(n.title) + '</a><div class="sub">' + count(n) + ' itens</div></div>' + tools(n, i, len) + '</div>';
  }
  var host = (n.url.split('//')[1] || n.url).split('/')[0];
  return '<div class="row" data-id="' + n.id + '">' + badge(host, n.title) + '<div class="main"><a class="title" href="' + esc(n.url) + '">' +
    esc(n.title) + '</a><div class="sub">' + esc(folderPath ? folderPath + ' · ' + n.url : n.url) + '</div></div>' + tools(n, i, len) + '</div>';
}
function tools(n, i, len) {
  var t = '';
  if (i > 0) t += '<button class="x" title="Mover para cima" data-up="' + n.id + '">↑</button>';
  if (i >= 0 && i < len - 1) t += '<button class="x" title="Mover para baixo" data-down="' + n.id + '">↓</button>';
  return t + '<button class="x" title="Editar" data-edit="' + n.id + '">✎</button><button class="x" title="Excluir" data-del="' + n.id + '">✕</button>';
}
function renderList() {
  var el = document.getElementById('items');
  if (B.q) {
    var f = B.found || [];
    document.getElementById('path').textContent = f.length + ' resultados para “' + B.q + '”';
    el.innerHTML = f.length ? '<div class="card">' + f.map(function (x) { return itemRow(x, -1, 0, x.folder); }).join('') + '</div>'
      : '<div class="empty"><b>Nada encontrado</b>Busque pelo nome, endereço ou pasta.</div>';
    return;
  }
  var folder = find(B.tree, B.sel) || B.tree[0];
  document.getElementById('path').textContent = folder.title;
  var kids = folder.children || [];
  el.innerHTML = kids.length ? '<div class="card">' + kids.map(function (k, i) { return itemRow(k, i, kids.length, ''); }).join('') + '</div>'
    : '<div class="empty"><b>Pasta vazia</b>Use a estrela da barra de endereço ou “Novo favorito”.</div>';
}
function render() { renderTree(); renderList(); }
function reload() {
  return api('bookmarks.tree').then(function (d) {
    B.tree = d.tree; B.folders = d.folders;
    if (!find(B.tree, B.sel)) B.sel = 1;
    if (B.q) return search();
    render();
  }, fail);
}
function search() {
  return api('bookmarks.search', { q: B.q }).then(function (r) { B.found = r; render(); }, fail);
}
function parentOf(id, nodes, parent) {
  for (var i = 0; i < nodes.length; i++) {
    if (nodes[i].id === id) return { parent: parent, index: i };
    if (nodes[i].children) { var r = parentOf(id, nodes[i].children, nodes[i].id); if (r) return r; }
  }
  return null;
}
function editor(node, isFolder) {
  B.edit = { id: node ? node.id : 0, folder: isFolder, parent: node ? (parentOf(node.id, B.tree, 0) || {}).parent : B.sel };
  var h = '<div class="scrim" id="scrim"><div class="dialog"><h2>' + (node ? (isFolder ? 'Editar pasta' : 'Editar favorito') : (isFolder ? 'Nova pasta' : 'Novo favorito')) + '</h2>' +
    '<div class="label">Nome</div><input class="field" id="f-title" value="' + esc(node ? node.title : '') + '">';
  if (!isFolder) h += '<div class="label">Endereço</div><input class="field" id="f-url" value="' + esc(node ? node.url : 'https://') + '">';
  h += '<div class="label">Pasta</div><div class="picker" id="f-picker"></div>' +
    '<div class="actions"><button class="btn" id="cancel">Cancelar</button><button class="btn primary" id="save">Salvar</button></div></div></div>';
  var w = document.createElement('div'); w.innerHTML = h; document.body.appendChild(w.firstChild);
  picker();
  document.getElementById('scrim').addEventListener('click', onEditor);
}
function picker() {
  var h = '';
  B.folders.forEach(function (f) {
    if (B.edit.folder && B.edit.id && (f.id === B.edit.id)) return;
    h += '<div class="folder' + (B.edit.parent === f.id ? ' on' : '') + '" data-pick="' + f.id + '" style="padding-left:' + (10 + f.depth * 16) + 'px">' + esc(f.title) + '</div>';
  });
  document.getElementById('f-picker').innerHTML = h;
}
function onEditor(e) {
  var t = e.target;
  var pk = t.closest ? t.closest('[data-pick]') : null;
  if (pk) { B.edit.parent = Number(pk.getAttribute('data-pick')); picker(); return; }
  if (t.id === 'cancel' || t.id === 'scrim') { closeEditor(); return; }
  if (t.id !== 'save') return;
  var title = document.getElementById('f-title').value;
  var urlEl = document.getElementById('f-url');
  var url = urlEl ? urlEl.value.trim() : null;
  var ed = B.edit, p;
  if (ed.id) {
    p = api('bookmarks.update', { id: ed.id, title: title, url: url === null ? undefined : url }).then(function () {
      var cur = parentOf(ed.id, B.tree, 0);
      if (cur && cur.parent !== ed.parent) return api('bookmarks.move', { id: ed.id, parent: ed.parent });
    });
  } else if (ed.folder) {
    p = api('bookmarks.addFolder', { parent: ed.parent, title: title || 'Nova pasta' });
  } else {
    p = api('bookmarks.add', { parent: ed.parent, title: title, url: url });
  }
  p.then(function () { closeEditor(); B.sel = ed.parent || B.sel; reload(); toast('Favoritos salvos'); }, fail);
}
function closeEditor() { var s = document.getElementById('scrim'); if (s) s.parentNode.removeChild(s); B.edit = null; }
document.getElementById('tree').addEventListener('click', function (e) {
  var f = e.target.closest ? e.target.closest('[data-folder]') : null;
  if (!f) return;
  B.sel = Number(f.getAttribute('data-folder')); B.q = ''; document.getElementById('q').value = ''; render();
});
document.getElementById('items').addEventListener('click', function (e) {
  var t = e.target, id;
  if ((id = t.getAttribute('data-open'))) { e.preventDefault(); B.sel = Number(id); render(); return; }
  if ((id = t.getAttribute('data-del'))) {
    api('bookmarks.remove', { id: Number(id) }).then(function () { toast('Excluído'); reload(); }, fail); return;
  }
  if ((id = t.getAttribute('data-edit'))) { var n = find(B.tree, Number(id)); if (n) editor(n, !!n.children); return; }
  var up = t.getAttribute('data-up'), down = t.getAttribute('data-down');
  if (up || down) {
    var nid = Number(up || down), pos = parentOf(nid, B.tree, 0);
    if (!pos) return;
    api('bookmarks.move', { id: nid, parent: pos.parent, index: pos.index + (up ? -1 : 1) }).then(reload, fail);
  }
});
document.getElementById('q').addEventListener('input', function (e) {
  B.q = e.target.value.trim(); clearTimeout(B.t);
  B.t = setTimeout(function () { if (B.q) search(); else render(); }, 120);
});
document.getElementById('add').addEventListener('click', function () { editor(null, false); });
document.getElementById('addf').addEventListener('click', function () { editor(null, true); });
document.getElementById('imp').addEventListener('click', function () {
  api('bookmarks.import').then(function (n) { if (n !== null) { toast(n + ' favoritos importados'); reload(); } }, fail);
});
document.getElementById('exp').addEventListener('click', function () {
  api('bookmarks.export').then(function (p) { if (p) toast('Exportado para ' + p); }, fail);
});
render();
"##;

pub fn bookmarks_page(data: &Json) -> String {
    shell(
        "Favoritos",
        ICON_STAR,
        "Favoritos",
        BOOKMARKS_CSS,
        r#"<div class="tools"><input id="q" class="search" placeholder="Buscar nos favoritos" autocomplete="off">
<button class="btn primary" id="add">Novo favorito</button><button class="btn" id="addf">Nova pasta</button>
<button class="btn" id="imp">Importar</button><button class="btn" id="exp">Exportar</button></div>
<div class="cols"><div class="tree card" id="tree"></div><div class="list"><div class="path" id="path"></div><div id="items"></div></div></div>"#,
        data,
        BOOKMARKS_JS,
    )
}

// ------------------------------------------------------------ downloads

const DOWNLOADS_CSS: &str = r#"
.dl { display: flex; align-items: center; gap: 14px; padding: 14px; }
.file { width: 44px; height: 52px; border-radius: 9px; background: var(--accent-soft); border: 1px solid var(--outline); display: flex;
  align-items: flex-end; justify-content: center; padding-bottom: 7px; box-sizing: border-box; font-size: 10px; font-weight: 700; color: var(--accent); flex-shrink: 0; }
.dl .main .title { font-size: 14px; }
.dl.gone .title { text-decoration: line-through; color: var(--dim); }
.track { height: 5px; border-radius: 3px; background: var(--field); margin-top: 8px; overflow: hidden; }
.fill { height: 5px; border-radius: 3px; background: var(--accent); }
.fill.paused { background: var(--dim); }
.err { color: var(--danger); }
.ok { color: var(--secure); }
.btns { display: flex; gap: 6px; flex-shrink: 0; }
"#;

const DOWNLOADS_JS: &str = r#"
var D = { items: DATA.downloads.items || [], dir: DATA.downloads.dir || '', q: '' };
function size(n) {
  if (n == null) return '?';
  var u = ['B', 'KB', 'MB', 'GB', 'TB'], i = 0;
  while (n >= 1024 && i < u.length - 1) { n /= 1024; i++; }
  return (i === 0 ? String(n) : (n < 10 ? n.toFixed(1) : n.toFixed(0))).replace('.', ',') + ' ' + u[i];
}
function eta(s) {
  if (s == null) return '';
  if (s < 60) return s + ' s restantes';
  if (s < 3600) return Math.round(s / 60) + ' min restantes';
  return Math.floor(s / 3600) + ' h ' + Math.round((s % 3600) / 60) + ' min restantes';
}
function ext(name) { var m = /\.([a-z0-9]{1,5})$/i.exec(name); return m ? m[1].toUpperCase() : 'ARQ'; }
function status(it) {
  switch (it.state) {
    case 'progress': return size(it.received) + (it.total ? ' de ' + size(it.total) : '') + (it.speed ? ' · ' + size(it.speed) + '/s' : '') + (it.eta != null ? ' · ' + eta(it.eta) : '');
    case 'paused': return 'Pausado · ' + size(it.received) + (it.total ? ' de ' + size(it.total) : '');
    case 'failed': return '<span class="err">Falhou' + (it.error ? ': ' + esc(it.error) : '') + '</span>';
    case 'canceled': return 'Cancelado';
    default: return it.exists ? '<span class="ok">Concluído</span> · ' + size(it.total) : 'Arquivo apagado ou movido';
  }
}
function btns(it) {
  var b = function (act, label, cls) { return '<button class="btn small' + (cls ? ' ' + cls : '') + '" data-act="' + act + '" data-id="' + it.id + '">' + label + '</button>'; };
  // Uma captura de tela não tem de onde baixar outra vez.
  var again = it.url === 'about:screenshot' ? '' : b('retry', 'Baixar de novo');
  switch (it.state) {
    case 'progress': return b('pause', 'Pausar') + b('cancel', 'Cancelar', 'danger');
    case 'paused': return b('resume', 'Retomar', 'primary') + b('cancel', 'Cancelar', 'danger');
    case 'failed': return b('resume', 'Tentar de novo', 'primary') + b('cancel', 'Cancelar', 'danger');
    case 'canceled': return again + b('remove', 'Remover');
    default: return (it.exists ? b('open', 'Abrir', 'primary') + b('reveal', 'Mostrar na pasta') : again) + b('remove', 'Remover');
  }
}
function render() {
  var list = D.items.filter(function (it) {
    if (!D.q) return true;
    var q = D.q.toLowerCase();
    return it.name.toLowerCase().indexOf(q) >= 0 || it.url.toLowerCase().indexOf(q) >= 0;
  });
  var el = document.getElementById('list');
  if (!list.length) {
    el.innerHTML = '<div class="empty"><b>' + (D.q ? 'Nada encontrado' : 'Nenhum download') + '</b>' +
      (D.q ? '' : 'Os arquivos baixados vão para ' + esc(D.dir)) + '</div>';
    return;
  }
  var h = '<div class="card">';
  list.forEach(function (it) {
    var frac = it.fraction == null ? (it.state === 'progress' ? 0.06 : 0) : it.fraction;
    var bar = (it.state === 'progress' || it.state === 'paused' || it.state === 'failed')
      ? '<div class="track"><div class="fill' + (it.state !== 'progress' ? ' paused' : '') + '" style="width:' + Math.max(2, Math.round(frac * 100)) + '%"></div></div>' : '';
    h += '<div class="dl' + (it.state === 'done' && !it.exists ? ' gone' : '') + '"><div class="file">' + esc(ext(it.name)) + '</div>' +
      '<div class="main"><div class="title">' + esc(it.name) + '</div><div class="sub">' + status(it) + ' · ' + esc(it.host) + '</div>' + bar + '</div>' +
      '<div class="btns">' + btns(it) + '</div></div>';
  });
  el.innerHTML = h + '</div>';
}
var timer = 0;
function refresh() {
  return api('downloads.list').then(function (d) { D.items = d.items; D.dir = d.dir; render(); schedule(); }, fail);
}
function schedule() {
  clearTimeout(timer);
  var active = D.items.some(function (it) { return it.state === 'progress'; });
  timer = setTimeout(refresh, active ? 500 : 2000);
}
document.getElementById('list').addEventListener('click', function (e) {
  var t = e.target, act = t.getAttribute('data-act');
  if (!act) return;
  api('downloads.' + act, { id: Number(t.getAttribute('data-id')) }).then(refresh, fail);
});
document.getElementById('q').addEventListener('input', function (e) { D.q = e.target.value.trim(); render(); });
document.getElementById('folder').addEventListener('click', function () { api('downloads.openFolder').then(null, fail); });
document.getElementById('clear').addEventListener('click', function () { api('downloads.clear').then(refresh, fail); });
render();
schedule();
"#;

pub fn downloads_page(data: &Json) -> String {
    shell(
        "Downloads",
        ICON_DOWNLOAD,
        "Downloads",
        DOWNLOADS_CSS,
        r#"<div class="tools"><input id="q" class="search" placeholder="Buscar nos downloads" autocomplete="off">
<button class="btn" id="folder">Abrir pasta</button><button class="btn" id="clear">Limpar lista</button></div><div id="list"></div>"#,
        data,
        DOWNLOADS_JS,
    )
}

/// HTML de uma página interna com ponte, se for uma delas.
pub fn page(url: &str) -> Option<String> {
    if !internal_api::is_internal(url) {
        return None;
    }
    let data = internal_api::initial_data(url);
    let base = url.split(['?', '#']).next().unwrap_or(url);
    Some(match base {
        "about:history" => history_page(&data),
        "about:bookmarks" => bookmarks_page(&data),
        _ => downloads_page(&data),
    })
}

// ------------------------------------------------------------ erros de rede

/// Tipo de falha de uma navegação, pela mensagem da rede.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetError {
    Cert,
    Offline,
    Dns,
    Timeout,
    Refused,
    Reset,
    /// O servidor respondeu com um erro e nada para mostrar.
    Http(u16),
    Other,
}

pub fn classify(msg: &str) -> NetError {
    let m = msg.to_ascii_lowercase();
    let has = |s: &str| m.contains(s);
    if let Some(code) = msg.strip_prefix("HTTP ").and_then(|c| c.parse().ok()) {
        NetError::Http(code)
    } else if rush_net::certs::is_cert_error(msg) {
        NetError::Cert
    } else if has("10050")
        || has("10051")
        || has("10065")
        || has("network is unreachable")
        || has("network is down")
        || has("rede inacess")
        || has("sem rede")
    {
        NetError::Offline
    } else if m.starts_with("dns")
        || has("dns:")
        || has("11001")
        || has("11004")
        || has("host desconhecido")
        || has("não é conhecido")
        || has("failed to lookup")
        || has("name or service not known")
    {
        NetError::Dns
    } else if has("tempo esgotado") || has("timed out") || has("10060") {
        NetError::Timeout
    } else if has("10061") || has("connection refused") || has("recusou") || has("recusada") {
        NetError::Refused
    } else if has("10054") || has("connection reset") || has("redefinida") {
        NetError::Reset
    } else {
        NetError::Other
    }
}

fn esc(s: &str) -> String {
    crate::bookmarks::escape_html(s)
}

fn host_of(url: &str) -> String {
    rush_core::display_host(url).to_string()
}

/// Percent-encoding para levar uma URL num parâmetro.
pub fn encode_param(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn decode_param(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() + 1 && i + 3 <= b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Endereço especial do "Continuar mesmo assim" (só vale na aba que está
/// mostrando o aviso daquele endereço).
pub const PROCEED: &str = "about:rush-proceed";
/// "Voltar" das páginas de erro.
pub const BACK: &str = "about:rush-back";

/// Claro por padrão, escuro com o tema escuro do navegador.
const ERROR_CSS: &str = r#"
body { margin: 0; background: #f7f5fb; color: #2a2737; font-family: "Segoe UI", system-ui, sans-serif; }
.box { max-width: 600px; margin: 0 auto; padding: 96px 30px 60px; }
.art { width: 64px; height: 64px; border-radius: 18px; display: flex; align-items: center; justify-content: center; margin-bottom: 24px; }
.art svg { width: 34px; height: 34px; }
h1 { font-size: 26px; margin: 0 0 12px; letter-spacing: -0.4px; }
p { color: #5d596f; line-height: 1.55; margin: 0 0 12px; }
.host { color: #16141d; font-weight: 700; }
ul { color: #6d687f; line-height: 1.8; padding-left: 20px; margin: 6px 0 22px; }
.btns { display: flex; gap: 10px; align-items: center; margin-top: 26px; }
.btn { display: inline-block; background: #6d5bd0; color: #ffffff; border-radius: 10px; padding: 10px 18px; font-weight: 700; font-size: 14px; text-decoration: none; }
.btn.ghost { background: #ffffff; color: #2a2737; border: 1px solid #d9d4e6; font-weight: 400; }
.code { font-family: monospace; font-size: 12px; color: #77738a; margin-top: 30px; overflow-wrap: anywhere; }
.adv { display: none; margin-top: 22px; padding: 16px 18px; background: #fdeef1; border: 1px solid #f0bcc8; border-radius: 12px; }
.adv p { color: #6d2b3c; }
.adv a { color: #b3264a; text-decoration: underline; }
.link { color: #6d687f; font-size: 13px; cursor: pointer; text-decoration: underline; background: none; border: 0; }
@media (prefers-color-scheme: dark) {
body { background: #16141d; color: #ebe8f4; }
p { color: #b5b0c7; }
.host { color: #ffffff; }
ul { color: #9d99ae; }
.btn { background: #a58cf6; color: #16141d; }
.btn.ghost { background: #27233a; color: #ebe8f4; border-color: #3a3450; }
.code { color: #7e7993; }
.adv { background: #24131b; border-color: #5c2b3d; }
.adv p { color: #e9c3ce; }
.adv a { color: #ff9fb3; }
.link { color: #9d99ae; }
}
"#;

const SVG_WIFI: &str = r##"<svg viewBox="0 0 24 24" fill="none" stroke="#16141d" stroke-width="2.3" stroke-linecap="round"><path d="M2.5 8.5a14 14 0 0 1 19 0"/><path d="M5.5 12a9.5 9.5 0 0 1 13 0"/><path d="M8.7 15.4a5 5 0 0 1 6.6 0"/><circle cx="12" cy="19" r="1.2" fill="#16141d"/><path d="M3 3l18 18"/></svg>"##;
const SVG_SEARCH: &str = r##"<svg viewBox="0 0 24 24" fill="none" stroke="#16141d" stroke-width="2.4" stroke-linecap="round"><circle cx="10.5" cy="10.5" r="6.5"/><path d="M15.5 15.5L21 21"/></svg>"##;
const SVG_CLOCK: &str = r##"<svg viewBox="0 0 24 24" fill="none" stroke="#16141d" stroke-width="2.4" stroke-linecap="round"><circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/></svg>"##;
const SVG_PLUG: &str = r##"<svg viewBox="0 0 24 24" fill="none" stroke="#16141d" stroke-width="2.4" stroke-linecap="round"><path d="M9 3v5M15 3v5M6 8h12v3a6 6 0 0 1-12 0zM12 17v4"/></svg>"##;
const SVG_SHIELD: &str = r##"<svg viewBox="0 0 24 24" fill="none" stroke="#2a0d16" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3l8 3v6c0 5-3.5 8-8 9-4.5-1-8-4-8-9V6z"/><path d="M12 8v5"/><circle cx="12" cy="16.5" r="0.9" fill="#2a0d16"/></svg>"##;

/// Página de erro de uma navegação (rede, DNS, certificado...).
type ErrorText = (
    String,
    &'static str,
    &'static str,
    String,
    &'static [&'static str],
);

/// O servidor respondeu só com o código. `h`: o site, já escapado.
fn http_error(code: u16, h: &str) -> ErrorText {
    let host = format!("<span class=\"host\">{h}</span>");
    let (title, text, tips): (&str, String, &[&str]) = match code {
        404 | 410 => (
            "Esta página não existe",
            format!("{host} respondeu que não há nada neste endereço."),
            &[
                "Confira se o endereço foi digitado corretamente",
                "Procure a página a partir do início do site",
            ],
        ),
        401 | 403 | 451 => (
            "O site não deixou abrir esta página",
            format!("{host} negou o acesso a este endereço."),
            &[
                "Entre na sua conta no site, se tiver uma",
                "Confira se o endereço está certo",
            ],
        ),
        429 => (
            "O site pediu para esperar",
            format!("{host} recebeu pedidos demais em pouco tempo."),
            &["Espere um pouco e tente de novo"],
        ),
        500.. => (
            "O site está com problemas",
            format!("{host} falhou ao montar esta página. O problema é no servidor do site."),
            &["Tente de novo daqui a pouco"],
        ),
        _ => (
            "O site não abriu esta página",
            format!("{host} recusou este pedido."),
            &["Confira se o endereço está certo", "Tente de novo"],
        ),
    };
    (title.into(), "#a58cf6", SVG_SEARCH, text, tips)
}

pub fn error_page(url: &str, message: &str) -> String {
    let host = host_of(url);
    let h = esc(&host);
    let kind = classify(message);
    let (title, color, svg, text, tips): ErrorText = match kind {
        NetError::Cert => return cert_page(url, message),
        NetError::Offline => (
            "Você está sem internet".into(),
            "#ffc46b",
            SVG_WIFI,
            "O computador não está conectado a nenhuma rede.".into(),
            &[
                "Confira os cabos de rede, o modem e o roteador",
                "Conecte-se de novo ao Wi-Fi",
            ],
        ),
        NetError::Dns => (
            "Não foi possível encontrar este site".into(),
            "#7cc7ff",
            SVG_SEARCH,
            format!("O endereço de <span class=\"host\">{h}</span> não foi encontrado."),
            &[
                "Confira se o endereço foi digitado corretamente",
                "Verifique a conexão com a internet",
                "Verifique o proxy, o firewall e a configuração de DNS",
            ],
        ),
        NetError::Timeout => (
            "O site demorou demais para responder".into(),
            "#ffb38a",
            SVG_CLOCK,
            format!("<span class=\"host\">{h}</span> não respondeu a tempo."),
            &[
                "Tente de novo daqui a pouco",
                "Verifique a conexão com a internet",
                "Verifique o proxy e o firewall",
            ],
        ),
        NetError::Refused => (
            "A conexão foi recusada".into(),
            "#ff8fa3",
            SVG_PLUG,
            format!("<span class=\"host\">{h}</span> recusou a conexão."),
            &[
                "Confira se o endereço e a porta estão certos",
                "Verifique o proxy e o firewall",
            ],
        ),
        NetError::Reset => (
            "A conexão foi interrompida".into(),
            "#ff8fa3",
            SVG_PLUG,
            format!("A conexão com <span class=\"host\">{h}</span> caiu no meio do caminho."),
            &["Tente de novo", "Verifique a conexão com a internet"],
        ),
        NetError::Http(code) => http_error(code, &h),
        NetError::Other => (
            "Não foi possível abrir a página".into(),
            "#a58cf6",
            SVG_PLUG,
            format!("Algo deu errado ao carregar <span class=\"host\">{h}</span>."),
            &["Verifique o endereço e a conexão", "Tente de novo"],
        ),
    };
    let tips: String = tips
        .iter()
        .map(|t| format!("<li>{}</li>", esc(t)))
        .collect();
    format!(
        "<!doctype html><html lang=\"pt-BR\"><head><meta charset=\"utf-8\"><title>{}</title><style>{ERROR_CSS}</style></head><body>\
         <div class=\"box\"><div class=\"art\" style=\"background:{color}\">{svg}</div><h1>{}</h1><p>{text}</p>\
         <p>Tente o seguinte:</p><ul>{tips}</ul>\
         <div class=\"btns\"><a class=\"btn\" href=\"{}\">Tentar de novo</a><a class=\"btn ghost\" href=\"{BACK}\">Voltar</a></div>\
         <div class=\"code\">{}</div></div></body></html>",
        esc(&host),
        esc(&title),
        esc(url),
        esc(message),
    )
}

/// Aviso de certificado inválido: "Voltar" em destaque, "continuar mesmo
/// assim" escondido em "Avançado".
pub fn cert_page(url: &str, message: &str) -> String {
    let host = host_of(url);
    let h = esc(&host);
    let why = message
        .split_once(rush_net::certs::CERT_ERROR_PREFIX)
        .map_or(message, |(_, r)| r.trim_start_matches(':').trim());
    let info = rush_net::certs::info_for(&host);
    let details = info
        .map(|c| {
            format!(
                "<p>Certificado emitido para <b>{}</b> por <b>{}</b>.</p>",
                esc(if c.subject.is_empty() {
                    "?"
                } else {
                    &c.subject
                }),
                esc(if c.issuer.is_empty() { "?" } else { &c.issuer })
            )
        })
        .unwrap_or_default();
    format!(
        "<!doctype html><html lang=\"pt-BR\"><head><meta charset=\"utf-8\"><title>Sua conexão não é particular</title><style>{ERROR_CSS}</style></head><body>\
         <div class=\"box\"><div class=\"art\" style=\"background:#ff8fa3\">{SVG_SHIELD}</div>\
         <h1>Sua conexão não é particular</h1>\
         <p>Alguém pode estar tentando roubar seus dados de <span class=\"host\">{h}</span> (senhas, mensagens ou cartões). \
         O certificado de segurança do site não é confiável.</p>\
         <div class=\"btns\"><a class=\"btn\" href=\"{BACK}\">Voltar para a segurança</a>\
         <button class=\"link\" id=\"adv-btn\">Avançado</button></div>\
         <div class=\"adv\" id=\"adv\"><p>O servidor não provou que é <b>{h}</b>: {}</p>{details}\
         <p><a href=\"{PROCEED}?{}\">Continuar para {h} (não seguro)</a></p></div>\
         <div class=\"code\">{}</div></div>\
         <script>document.getElementById('adv-btn').addEventListener('click', function () {{ var a = document.getElementById('adv'); a.style.display = a.style.display === 'block' ? 'none' : 'block'; }});</script>\
         </body></html>",
        esc(why),
        encode_param(url),
        esc(message),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_network_errors() {
        assert_eq!(
            classify("TLS: certificado inválido: cadeia não confiável"),
            NetError::Cert
        );
        assert_eq!(
            classify("DNS: exemplo.invalid: Este host não é conhecido. (os error 11001)"),
            NetError::Dns
        );
        assert_eq!(classify("conexão TCP: tempo esgotado"), NetError::Timeout);
        assert_eq!(
            classify("Nenhuma conexão pôde ser feita (os error 10061)"),
            NetError::Refused
        );
        assert_eq!(
            classify(
                "Uma operação de soquete foi tentada para uma rede inacessível. (os error 10051)"
            ),
            NetError::Offline
        );
        assert_eq!(classify("HTTP/2: protocolo"), NetError::Other);
    }

    #[test]
    fn an_empty_http_error_says_what_happened_and_the_code() {
        assert_eq!(classify("HTTP 404"), NetError::Http(404));
        assert_eq!(classify("HTTP 503"), NetError::Http(503));
        let p = error_page("https://a.test/x", "HTTP 404");
        assert!(p.contains("Esta página não existe") && p.contains("HTTP 404"));
        let p = error_page("https://a.test/x", "HTTP 500");
        assert!(p.contains("O site está com problemas") && p.contains("HTTP 500"));
    }

    #[test]
    fn params_roundtrip() {
        let u = "https://a.test/x?y=1&z=é#f";
        assert_eq!(decode_param(&encode_param(u)), u);
    }

    #[test]
    fn pages_escape_and_link_back() {
        let p = error_page("https://<x>.test/", "DNS: <x>.test: não é conhecido");
        assert!(p.contains("&lt;x&gt;.test"));
        assert!(!p.contains("<x>"));
        assert!(p.contains(BACK));
        let c = cert_page(
            "https://self.test/",
            "TLS: certificado inválido: raiz desconhecida",
        );
        assert!(c.contains("Continuar para self.test"));
        assert!(c.contains(&format!("{PROCEED}?https%3A%2F%2Fself.test%2F")));
    }

    #[test]
    fn data_is_embedded_safely() {
        let d = Json::obj().with("x", "</script><b>");
        let h = history_page(&d);
        assert!(!h.contains("</script><b>"));
    }
}
