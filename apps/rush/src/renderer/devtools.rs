//! Agente das ferramentas de desenvolvedor no renderer da página
//! inspecionada. Recebe comandos (`ToRenderer::Devtools`, JSON
//! `{id, method, params}`) que só o navegador manda, e só quando a página
//! `about:devtools` desta aba os pediu; responde com `ToBrowser::Devtools`
//! (`{id, result}` ou `{id, error}`) e manda eventos (`{event, data}`).
//!
//! O JS da página nunca vê este canal: os comandos chegam pelo cano do
//! processo, não pelo runtime. Sem o painel aberto o agente fica parado; o
//! console continua guardado no runtime (`rush_webapi::devtools`).

use std::time::{Duration, Instant};

use rush_css::{Declaration, Stylesheet};
use rush_dom::{NodeData, NodeId};
use rush_gfx::{Color, FontSpec, Rect, TextMeasurer};
use rush_ipc::ToBrowser;
use rush_paint::Canvas;
use rush_style::inspect::{matched_rules, RuleOrigin};
use rush_style::StyleContext;
use rush_text::Fonts;

use super::{inspect, PageState, Renderer};
use crate::json::Json;

/// Prefixo do nome de uma declaração desligada no painel: a cascata não
/// conhece a propriedade e a ignora; religar tira o prefixo.
const OFF: &str = "\u{1}off:";
/// Intervalo mínimo entre avisos de "o DOM mudou".
const DOM_DEBOUNCE: Duration = Duration::from_millis(300);
/// Filhos mandados de uma vez para a árvore.
const MAX_CHILDREN: usize = 2000;

#[derive(Default)]
pub(super) struct Agent {
    pub attached: bool,
    /// Modo "selecionar elemento": o ponteiro realça, o clique escolhe e
    /// nada chega à página.
    pub inspecting: bool,
    /// O clique que escolheu o elemento: o botão soltar também não vai à
    /// página.
    pub swallow: bool,
    /// Nó realçado (passando o mouse na árvore ou no modo de inspeção).
    pub highlight: Option<NodeId>,
    /// Nó escolhido no painel (`$0` do console).
    pub selected: Option<NodeId>,
    /// Contêineres grid e flex com as trilhas à mostra.
    pub overlays: Vec<NodeId>,
    /// Posição do diário do documento já avisada ao painel.
    journal: u64,
    last_dom_event: Option<Instant>,
}

fn num(params: &Json, key: &str) -> Option<f64> {
    params.get(key).and_then(Json::as_f64)
}

fn node_param(params: &Json) -> Option<NodeId> {
    num(params, "id")
        .filter(|n| *n >= 0.0)
        .map(|n| NodeId(n as u32))
}

pub(super) fn esc(s: &str) -> String {
    Json::Str(s.to_string()).to_compact()
}

/// Texto curto de um nó para a árvore (texto e comentários cortados).
fn clip(s: &str, n: usize) -> String {
    if s.chars().count() > n {
        let mut t: String = s.chars().take(n).collect();
        t.push('…');
        t
    } else {
        s.to_string()
    }
}

fn is_blank_text(p: &PageState, n: NodeId) -> bool {
    matches!(p.page.doc.data(n), NodeData::Text(t) if t.trim().is_empty())
}

fn visible_children(p: &PageState, n: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    p.page
        .doc
        .children(n)
        .filter(move |&c| !is_blank_text(p, c))
}

/// Um nó da árvore, com os filhos até `depth` níveis.
fn node_json(p: &PageState, n: NodeId, depth: u32, out: &mut String) {
    let doc = &p.page.doc;
    out.push_str(&format!("{{\"id\":{}", n.0));
    match doc.data(n) {
        NodeData::Document => out.push_str(",\"t\":9,\"name\":\"#document\""),
        NodeData::Doctype(name) => {
            out.push_str(&format!(",\"t\":10,\"name\":{}", esc(name)));
        }
        NodeData::Element(e) => {
            out.push_str(&format!(",\"t\":1,\"name\":{},\"attrs\":[", esc(&e.tag)));
            for (i, a) in e.attrs.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&format!("[{},{}]", esc(&a.name), esc(&clip(&a.value, 500))));
            }
            out.push(']');
            if let Some(kind) = inspect::container_kind(p, n) {
                out.push_str(&format!(",\"d\":\"{kind}\""));
            }
            if e.attr("style").is_some_and(is_hidden_inline) {
                out.push_str(",\"h\":true");
            }
            let forced = rush_style::state::forced(n);
            if forced != 0 {
                out.push_str(&format!(",\"f\":{forced}"));
            }
        }
        NodeData::Text(t) => {
            out.push_str(&format!(",\"t\":3,\"text\":{}", esc(&clip(t, 2000))));
        }
        NodeData::Comment(t) => {
            out.push_str(&format!(",\"t\":8,\"text\":{}", esc(&clip(t, 500))));
        }
    }
    let count = visible_children(p, n).count();
    out.push_str(&format!(",\"n\":{count}"));
    // Um texto curto sozinho já vem junto: aparece na linha do elemento.
    let only_text = count == 1
        && visible_children(p, n)
            .next()
            .is_some_and(|c| matches!(doc.data(c), NodeData::Text(t) if t.len() < 80));
    if (depth > 0 && count > 0) || only_text {
        out.push_str(",\"c\":");
        children_json(p, n, depth.saturating_sub(1), out);
    }
    out.push('}');
}

fn children_json(p: &PageState, n: NodeId, depth: u32, out: &mut String) {
    out.push('[');
    let kids: Vec<NodeId> = visible_children(p, n).take(MAX_CHILDREN).collect();
    for (i, c) in kids.into_iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        // `html` e `body` já vêm abertos, como nos outros navegadores.
        let open = p
            .page
            .doc
            .element(c)
            .is_some_and(|e| matches!(&*e.tag, "html" | "body"));
        node_json(p, c, if open { depth.max(1) } else { depth }, out);
    }
    out.push(']');
}

fn decl_json(d: &Declaration, overridden: bool) -> String {
    let (name, off) = match d.name.strip_prefix(OFF) {
        Some(n) => (n, true),
        None => (&*d.name, false),
    };
    format!(
        "{{\"name\":{},\"value\":{},\"important\":{},\"overridden\":{},\"disabled\":{}}}",
        esc(name),
        esc(&rush_css::values_to_css(&d.value)),
        d.important,
        overridden,
        off
    )
}

/// Declarações do atributo `style`, inclusive as comentadas (desligadas
/// pelo painel, como o Chrome faz).
fn inline_decls(style: &str) -> Vec<(String, String, bool, bool)> {
    let mut out = Vec::new();
    let mut rest = style;
    let push_block = |text: &str, off: bool, out: &mut Vec<(String, String, bool, bool)>| {
        for part in text.split(';') {
            let Some((n, v)) = part.split_once(':') else {
                continue;
            };
            let n = n.trim();
            let mut v = v.trim().to_string();
            if n.is_empty() {
                continue;
            }
            let imp = v.to_ascii_lowercase().ends_with("!important");
            if imp {
                v.truncate(v.len() - "!important".len());
                v = v.trim().to_string();
            }
            let n = if n.starts_with("--") {
                n.to_string()
            } else {
                n.to_ascii_lowercase()
            };
            out.push((n, v, imp, off));
        }
    };
    while let Some(i) = rest.find("/*") {
        push_block(&rest[..i], false, &mut out);
        let after = &rest[i + 2..];
        match after.find("*/") {
            Some(j) => {
                push_block(&after[..j], true, &mut out);
                rest = &after[j + 2..];
            }
            None => {
                rest = "";
            }
        }
    }
    push_block(rest, false, &mut out);
    out
}

fn inline_text(decls: &[(String, String, bool, bool)]) -> String {
    let mut s = String::new();
    for (n, v, imp, off) in decls {
        if !s.is_empty() {
            s.push(' ');
        }
        let d = format!("{n}: {v}{};", if *imp { " !important" } else { "" });
        if *off {
            s.push_str(&format!("/* {d} */"));
        } else {
            s.push_str(&d);
        }
    }
    s
}

/// Uma propriedade CSS: nome válido e valor sem `;`, `{` ou `}`.
fn valid_decl(name: &str, value: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        && !value.contains([';', '{', '}'])
        && !value.contains("/*")
}

impl Renderer {
    fn devtools_send(&self, json: String) {
        self.out.send(&ToBrowser::Devtools(json));
    }

    pub(super) fn devtools_event(&self, event: &str, data: &str) {
        if self.devtools.attached {
            self.devtools_send(format!("{{\"event\":{},\"data\":{data}}}", esc(event)));
        }
    }

    /// Um comando do painel.
    pub(super) fn devtools_message(&mut self, msg: &str) {
        let Ok(req) = Json::parse(msg) else { return };
        let id = req.num("id").unwrap_or(0.0) as u64;
        let method = req.get_str("method").unwrap_or("").to_string();
        let params = req.get("params").cloned().unwrap_or_else(Json::obj);
        let reply = match self.devtools_call(&method, &params) {
            Ok(r) => format!("{{\"id\":{id},\"result\":{r}}}"),
            Err(e) => format!("{{\"id\":{id},\"error\":{}}}", esc(&e)),
        };
        if id != 0 {
            self.devtools_send(reply);
        }
    }

    fn devtools_call(&mut self, method: &str, params: &Json) -> Result<String, String> {
        match method {
            "Agent.attach" => {
                let on = params.bool("on").unwrap_or(true);
                self.devtools_attach(on);
                Ok(format!(
                    "{{\"url\":{}}}",
                    esc(self.page.as_ref().map_or("", |p| p.page.url.as_str()))
                ))
            }
            "Overlay.inspect" => {
                self.devtools.inspecting = params.bool("on").unwrap_or(false);
                if !self.devtools.inspecting {
                    self.devtools_highlight(None);
                }
                Ok("true".into())
            }
            "Overlay.pickAt" => {
                let (x, y) = (
                    num(params, "x").unwrap_or(-1.0) as f32,
                    num(params, "y").unwrap_or(-1.0) as f32,
                );
                let hit = self.node_at(x, y);
                self.devtools.selected = hit;
                self.devtools_highlight(hit);
                if let (Some(n), Some(p)) = (hit, self.page.as_ref()) {
                    let path = path_json(p, n);
                    self.devtools_event(
                        "Overlay.picked",
                        &format!("{{\"id\":{},\"path\":{path}}}", n.0),
                    );
                }
                Ok("true".into())
            }
            "DOM.getSelected" => {
                let sel = self.devtools.selected;
                Ok(match (sel, self.page.as_ref()) {
                    (Some(n), Some(p)) if p.page.doc.is_connected(n) => {
                        format!("{{\"id\":{},\"path\":{}}}", n.0, path_json(p, n))
                    }
                    _ => "null".into(),
                })
            }
            "DOM.highlight" => {
                let n = node_param(params);
                self.devtools_highlight(n);
                Ok("true".into())
            }
            "Overlay.container" => {
                let n = node_param(params).ok_or("nó ausente")?;
                let on = params.bool("on").unwrap_or(true);
                let had = self.devtools.overlays.contains(&n);
                self.devtools.overlays.retain(|&k| k != n);
                if on {
                    self.devtools.overlays.push(n);
                }
                if on != had {
                    self.full = true;
                }
                Ok(on.to_string())
            }
            "CSS.forceState" => {
                let n = node_param(params).ok_or("nó ausente")?;
                let flags = num(params, "flags").unwrap_or(0.0) as u8 & 7;
                if self
                    .page
                    .as_ref()
                    .map_or(true, |p| p.page.doc.element(n).is_none())
                {
                    return Err("não é elemento".into());
                }
                rush_style::state::set_forced(n, flags);
                if let Some(js) = self.page.as_mut().and_then(|p| p.js.as_mut()) {
                    js.web().devtools_sheets_edited();
                }
                self.states_changed(&[n], false);
                self.full = true;
                Ok(flags.to_string())
            }
            "Perf.get" => Ok(self.devtools_perf()),
            m if m.starts_with("Debugger.") || m.starts_with("Sources.") => {
                self.debug_call(method, params)
            }
            _ => {
                let p = self.page.as_mut().ok_or("sem página")?;
                let r = page_call(
                    &mut self.devtools,
                    p,
                    method,
                    params,
                    self.view.width,
                    self.view.height,
                )?;
                if method.starts_with("DOM.set")
                    || method == "DOM.toggleHidden"
                    || method == "Storage.edit"
                    || method.starts_with("DOM.remove")
                    || method.starts_with("CSS.set")
                    || method == "Runtime.evaluate"
                {
                    p.dom_dirty = true;
                    self.full = true;
                    let _ = self.tx.send(super::Event::Js);
                }
                Ok(r)
            }
        }
    }

    fn devtools_attach(&mut self, on: bool) {
        self.devtools.attached = on;
        self.debug_attach(on);
        if !on {
            self.devtools.inspecting = false;
            self.devtools_highlight(None);
            self.devtools.selected = None;
            self.devtools_clear_marks();
        }
        if let Some(p) = self.page.as_mut() {
            self.devtools.journal = p.page.doc.journal_pos();
            if let Some(js) = p.js.as_mut() {
                js.web().devtools_attach(&mut p.page, on);
            }
        }
    }

    /// Página nova nesta aba: o painel recomeça a árvore e o console.
    pub(super) fn devtools_page_loaded(&mut self) {
        if !self.devtools.attached {
            return;
        }
        self.devtools.highlight = None;
        self.devtools.selected = None;
        self.devtools_clear_marks();
        self.devtools_attach(true);
        let url = self
            .page
            .as_ref()
            .map_or(String::new(), |p| p.page.url.clone());
        self.devtools_event("Page.loaded", &format!("{{\"url\":{}}}", esc(&url)));
    }

    /// Solta os realces de contêiner e os estados forçados.
    fn devtools_clear_marks(&mut self) {
        if !self.devtools.overlays.is_empty() {
            self.devtools.overlays.clear();
            self.full = true;
        }
        if rush_style::state::clear_forced() {
            if let Some(l) = self.page.as_mut().and_then(|p| p.live.as_mut()) {
                l.invalidate_dom();
            }
            self.full = true;
        }
    }

    fn devtools_highlight(&mut self, n: Option<NodeId>) {
        if self.devtools.highlight != n {
            self.devtools.highlight = n;
            self.full = true;
        }
    }

    /// A cada volta do laço: entrega mensagens novas do console e avisa
    /// (com folga) que o DOM mudou.
    pub(super) fn devtools_tick(&mut self) {
        if !self.devtools.attached {
            return;
        }
        let Some(p) = self.page.as_mut() else { return };
        let msgs =
            p.js.as_mut()
                .and_then(|js| js.web().devtools_take_new(&mut p.page));
        let pos = p.page.doc.journal_pos();
        let dom_changed = pos != self.devtools.journal
            && self
                .devtools
                .last_dom_event
                .map_or(true, |t| t.elapsed() >= DOM_DEBOUNCE);
        if dom_changed {
            self.devtools.journal = pos;
            self.devtools.last_dom_event = Some(Instant::now());
            if self
                .devtools
                .highlight
                .is_some_and(|n| p.page.doc.element(n).is_none())
            {
                self.devtools.highlight = None;
                self.full = true;
            }
        }
        if let Some(m) = msgs {
            self.devtools_event("Console.messages", &m);
        }
        if dom_changed {
            self.devtools_event("DOM.changed", "{}");
        }
    }

    /// Quando a próxima volta precisa acontecer para avisar mudanças do DOM.
    pub(super) fn devtools_wake(&self) -> Option<Instant> {
        if !self.devtools.attached {
            return None;
        }
        let p = self.page.as_ref()?;
        (p.page.doc.journal_pos() != self.devtools.journal).then(|| {
            self.devtools
                .last_dom_event
                .map_or_else(Instant::now, |t| t + DOM_DEBOUNCE)
        })
    }

    fn devtools_perf(&self) -> String {
        let (js_ms, raster_ms, frames) = self.perf.totals();
        let live = self
            .page
            .as_ref()
            .and_then(|p| p.live.as_ref())
            .map(|l| l.stats);
        let jp = rush_webapi::js_perf::snapshot();
        let nodes = self.page.as_ref().map_or(0, |p| p.page.doc.live_nodes());
        let mut j = Json::obj();
        j.put("frames", frames);
        j.put("rasterMs", raster_ms);
        j.put("jsMs", js_ms);
        j.put("styleMs", live.map_or(0.0, |l| l.style_total_ms));
        j.put("layoutMs", live.map_or(0.0, |l| l.layout_total_ms));
        j.put("layouts", live.map_or(0u32, |l| l.layouts));
        j.put("restyles", live.map_or(0u32, |l| l.restyles));
        j.put("layers", live.map_or(0usize, |l| l.layers));
        j.put("gcMs", jp.gc_us as f64 / 1000.0);
        j.put("gcCount", jp.gc_count);
        j.put("nodes", nodes);
        j.put("firstFrame", self.perf.first_frame.unwrap_or(-1.0));
        j.put("loaded", self.perf.loaded.unwrap_or(-1.0));
        j.to_compact()
    }

    /// Modo de inspeção: o ponteiro realça o elemento debaixo dele.
    /// `true` quando o evento foi consumido (não vai à página).
    pub(super) fn devtools_pointer(&mut self, x: f32, y: f32, click: bool) -> bool {
        if !self.devtools.inspecting {
            return false;
        }
        let hit = self.node_at(x, y);
        self.devtools_highlight(hit);
        if click {
            self.devtools.inspecting = false;
            if let Some(n) = hit {
                self.devtools.selected = Some(n);
                let path = self
                    .page
                    .as_ref()
                    .map(|p| path_json(p, n))
                    .unwrap_or_else(|| "[]".into());
                self.devtools_event(
                    "Overlay.picked",
                    &format!("{{\"id\":{},\"path\":{path}}}", n.0),
                );
            } else {
                self.devtools_event("Overlay.picked", "{\"id\":-1,\"path\":[]}");
            }
        }
        true
    }
}

/// Pinta o realce (margem, borda, preenchimento e conteúdo, com a
/// etiqueta de medidas) por cima da página, em px de dispositivo.
pub(super) fn paint(
    agent: &Agent,
    p: &PageState,
    fonts: &Fonts,
    (s, vw, vh): (f32, f32, f32),
    c: &mut Canvas,
    scroll: (f32, f32),
) {
    inspect::paint_containers(&agent.overlays, p, fonts, s, c, scroll);
    let Some(n) = agent.highlight else { return };
    let Some(b) = box_model(p, n) else { return };
    let (dx, dy) = if b.fixed { (0.0, 0.0) } else { scroll };
    let dev = |r: Rect| Rect::new(r.x * s - dx, r.y * s - dy, r.w * s, r.h * s);
    let ring = |c: &mut Canvas, outer: Rect, inner: Rect, col: Color| {
        let (o, i) = (dev(outer), dev(inner));
        // Quatro faixas entre o retângulo de fora e o de dentro.
        c.fill_rect(Rect::new(o.x, o.y, o.w, (i.y - o.y).max(0.0)), col);
        c.fill_rect(
            Rect::new(o.x, i.y + i.h, o.w, (o.y + o.h - i.y - i.h).max(0.0)),
            col,
        );
        c.fill_rect(Rect::new(o.x, i.y, (i.x - o.x).max(0.0), i.h), col);
        c.fill_rect(
            Rect::new(i.x + i.w, i.y, (o.x + o.w - i.x - i.w).max(0.0), i.h),
            col,
        );
    };
    ring(
        c,
        b.margin_box,
        b.border_box,
        Color::rgba(246, 178, 107, 150),
    );
    ring(
        c,
        b.border_box,
        b.padding_box,
        Color::rgba(255, 229, 153, 160),
    );
    ring(
        c,
        b.padding_box,
        b.content_box,
        Color::rgba(147, 196, 125, 140),
    );
    c.fill_rect(dev(b.content_box), Color::rgba(111, 168, 220, 150));
    // Etiqueta: `tag#id.classe  L × A`.
    let label = node_label(p, n);
    let dims = format!("{} × {}", fmt_px(b.border_box.w), fmt_px(b.border_box.h));
    let font = FontSpec::new(12.0 * s);
    let bold = FontSpec {
        weight: 600,
        bold: true,
        ..FontSpec::new(12.0 * s)
    };
    let w1 = fonts.advance(&label, &bold);
    let w2 = fonts.advance(&dims, &font);
    let pad = 6.0 * s;
    let gap = 8.0 * s;
    let lw = w1 + gap + w2 + pad * 2.0;
    let lh = 22.0 * s;
    let bb = dev(b.border_box);
    let (vw, vh) = (vw * s, vh * s);
    let mut lx = bb.x.max(4.0 * s).min((vw - lw - 4.0 * s).max(0.0));
    let mut ly = bb.y + bb.h + 6.0 * s;
    if ly + lh > vh - 4.0 * s {
        ly = bb.y - lh - 6.0 * s;
    }
    if ly < 4.0 * s {
        ly = 4.0 * s;
        lx = lx.max(0.0);
    }
    let r = Rect::new(lx, ly, lw, lh);
    c.fill_round_rect(r, 5.0 * s, Color::rgba(32, 33, 36, 235));
    let base = ly + lh / 2.0 + 4.0 * s;
    c.draw_text(
        fonts,
        lx + pad,
        base,
        &label,
        &bold,
        Color::rgb(139, 196, 255),
    );
    c.draw_text(
        fonts,
        lx + pad + w1 + gap,
        base,
        &dims,
        &font,
        Color::rgb(230, 230, 230),
    );
}

fn fmt_px(v: f32) -> String {
    let r = (v * 100.0).round() / 100.0;
    if r.fract() == 0.0 {
        format!("{}", r as i64)
    } else {
        format!("{r}")
    }
}

fn node_label(p: &PageState, n: NodeId) -> String {
    let Some(e) = p.page.doc.element(n) else {
        return String::new();
    };
    let mut s = e.tag.to_string();
    if let Some(id) = e.attr("id").filter(|v| !v.is_empty()) {
        s.push('#');
        s.push_str(id);
    }
    if let Some(cls) = e.attr("class") {
        for c in cls.split_ascii_whitespace().take(3) {
            s.push('.');
            s.push_str(c);
        }
    }
    clip(&s, 60)
}

pub(super) struct BoxModel {
    pub fixed: bool,
    pub margin_box: Rect,
    pub border_box: Rect,
    pub padding_box: Rect,
    pub content_box: Rect,
    pub margin: [f32; 4],
    pub border: [f32; 4],
    pub padding: [f32; 4],
}

/// Caixas do elemento no último layout (px CSS do documento).
pub(super) fn box_model(p: &PageState, n: NodeId) -> Option<BoxModel> {
    let live = p.live.as_ref()?;
    let a = live.anchor(n)?;
    let st = live.styles().get(n)?;
    let r = a.rect;
    // Porcentagens de margem e preenchimento são da largura do bloco pai;
    // a largura do próprio elemento é a melhor aproximação aqui.
    let base = p
        .page
        .doc
        .parent(n)
        .and_then(|par| live.anchor(par))
        .map_or(r.w, |pa| pa.rect.w);
    let m = st.margin.map(|l| l.or_zero(base));
    let pd = st.padding.map(|l| l.or_zero(base));
    let bw = st.border_width;
    let shrink = |r: Rect, e: [f32; 4]| {
        Rect::new(
            r.x + e[3],
            r.y + e[0],
            (r.w - e[1] - e[3]).max(0.0),
            (r.h - e[0] - e[2]).max(0.0),
        )
    };
    let padding_box = shrink(r, bw);
    Some(BoxModel {
        fixed: a.fixed,
        margin_box: Rect::new(r.x - m[3], r.y - m[0], r.w + m[1] + m[3], r.h + m[0] + m[2]),
        border_box: r,
        padding_box,
        content_box: shrink(padding_box, pd),
        margin: m,
        border: bw,
        padding: pd,
    })
}

impl Renderer {
    /// O elemento pintado por cima no ponto (px CSS da janela), como o
    /// `document.elementFromPoint` da página.
    pub(super) fn node_at(&self, x: f32, y: f32) -> Option<NodeId> {
        element_at(self.page.as_ref()?, self.now(), x, y)
    }
}

/// Ver [`Renderer::node_at`]; `now` diz onde as animações estão.
pub(super) fn element_at(p: &PageState, now: f64, x: f32, y: f32) -> Option<NodeId> {
    use rush_style::hit::{hits_at, HitBox};
    let live = p.live.as_ref()?;
    let seen = live.seen(&p.page.doc, now);
    let to_box = |a: &rush_engine::Anchor| HitBox {
        rect: a.rect,
        fixed: a.fixed,
    };
    hits_at(
        &p.page.doc,
        Some(live.styles()),
        &mut live.anchors().iter().filter_map(|(&n, a)| {
            let at = if a.fixed { (x, y) } else { p.on_page((x, y)) };
            Some((n, to_box(&seen.part_at(n, at)?)))
        }),
        &|n| seen.anchor(n).map(|a| to_box(&a)),
        (x, y),
        (p.scroll_x, p.scroll_y),
    )
    .into_iter()
    .next()
}

/// O que está desenhado no ponto já saiu do documento: a página trocou o
/// conteúdo e o layout ainda não acompanhou.
pub(super) fn stale_at(p: &PageState, now: f64, x: f32, y: f32) -> bool {
    let Some(live) = p.live.as_ref() else {
        return false;
    };
    let doc = &p.page.doc;
    let gone = |n: NodeId| n.index() >= doc.len() || !doc.is_connected(n);
    let mut gone = live.anchors().iter().filter(|(&n, _)| gone(n)).peekable();
    if gone.peek().is_none() {
        return false;
    }
    let seen = live.seen(doc, now);
    gone.any(|(&n, a)| {
        let at = if a.fixed { (x, y) } else { p.on_page((x, y)) };
        seen.anchor(n).is_some_and(|a| a.rect.contains(at.0, at.1))
    })
}

fn path_json(p: &PageState, n: NodeId) -> String {
    let mut path = vec![n.0];
    let mut cur = p.page.doc.parent(n);
    while let Some(c) = cur {
        path.push(c.0);
        cur = p.page.doc.parent(c);
    }
    path.reverse();
    format!(
        "[{}]",
        path.iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",")
    )
}

fn ids_json(ids: &[NodeId]) -> String {
    let list: Vec<String> = ids.iter().map(|n| n.0.to_string()).collect();
    format!("[{}]", list.join(","))
}

/// Comandos que mexem só na página (DOM, CSS, console).
fn page_call(
    agent: &mut Agent,
    p: &mut PageState,
    method: &str,
    params: &Json,
    vw: f32,
    vh: f32,
) -> Result<String, String> {
    let node = node_param(params);
    let need_node = |n: Option<NodeId>, p: &PageState| -> Result<NodeId, String> {
        let n = n.ok_or("nó ausente")?;
        if (n.0 as usize) >= p.page.doc.len() || !p.page.doc.is_connected(n) {
            return Err("nó não existe mais".into());
        }
        Ok(n)
    };
    match method {
        "DOM.getDocument" => {
            let mut out = String::new();
            node_json(p, NodeId::ROOT, 1, &mut out);
            Ok(format!("{{\"url\":{},\"root\":{out}}}", esc(&p.page.url)))
        }
        "DOM.getChildren" => {
            let n = need_node(node, p)?;
            let mut out = String::new();
            children_json(p, n, 0, &mut out);
            Ok(out)
        }
        "DOM.pathTo" => {
            let n = need_node(node, p)?;
            Ok(path_json(p, n))
        }
        "DOM.search" => {
            let q = params.get_str("query").unwrap_or("");
            let extra = match p.js.as_mut() {
                Some(js) => js.web().devtools_find(&mut p.page, q),
                None => Vec::new(),
            };
            Ok(ids_json(&inspect::search(&p.page.doc, q, &extra)))
        }
        "DOM.describe" => {
            let n = need_node(node, p)?;
            let doc = &p.page.doc;
            let text = match params.get_str("as").unwrap_or("") {
                "selector" => inspect::css_path(doc, n),
                "xpath" => inspect::xpath(doc, n, true),
                "fullXpath" => inspect::xpath(doc, n, false),
                "innerHTML" => rush_html::serialize_children(doc, n),
                _ => rush_html::serialize_node(doc, n),
            };
            Ok(esc(&text))
        }
        "DOM.setOuterHTML" => {
            let n = need_node(node, p)?;
            if p.page.doc.element(n).is_none() || p.page.doc.parent(n) == Some(NodeId::ROOT) {
                return Err("este nó não pode ser trocado por HTML".into());
            }
            let html = params.get_str("html").unwrap_or("").to_string();
            // Quem entra no lugar: o irmão depois do anterior.
            let (parent, prev) = (p.page.doc.parent(n), p.page.doc.prev_sibling(n));
            let js = p.js.as_mut().ok_or("sem JavaScript")?;
            js.web().devtools_set_outer_html(&mut p.page, n, &html)?;
            let doc = &p.page.doc;
            let new = match prev {
                Some(k) => doc.next_sibling(k),
                None => parent.and_then(|k| doc.children(k).next()),
            };
            Ok(new.map_or("null".into(), |k| path_json(p, k)))
        }
        "DOM.scrollIntoView" => {
            let n = need_node(node, p)?;
            let b = box_model(p, n).ok_or("o elemento não tem caixa")?;
            let y = b.border_box.y - 80.0;
            let max = p.live.as_ref().map_or(0.0, |l| l.tree.height);
            p.scroll.jump(y.clamp(0.0, max));
            p.scroll_y = p.scroll.pos();
            Ok("true".into())
        }
        "DOM.toggleHidden" => {
            let n = need_node(node, p)?;
            let style = p.page.doc.element(n).ok_or("não é elemento")?;
            let mut decls = inline_decls(style.attr("style").unwrap_or(""));
            let had = decls.len();
            decls.retain(|d| !is_hide(d));
            let hide = decls.len() == had;
            if hide {
                decls.push(("visibility".into(), "hidden".into(), true, false));
            }
            write_inline(p, n, &decls);
            Ok(hide.to_string())
        }
        "CSS.properties" => {
            let names: Vec<String> = rush_webapi::css_properties()
                .iter()
                .map(|n| esc(n))
                .collect();
            Ok(format!("[{}]", names.join(",")))
        }
        "DOM.select" => {
            agent.selected = node.filter(|&n| p.page.doc.element(n).is_some());
            Ok("true".into())
        }
        "DOM.setAttribute" | "DOM.removeAttribute" => {
            let n = need_node(node, p)?;
            if p.page.doc.element(n).is_none() {
                return Err("não é elemento".into());
            }
            let name = params
                .get_str("name")
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if name.is_empty() || name.contains(|c: char| c.is_whitespace() || "\"'>/=".contains(c))
            {
                return Err("nome de atributo inválido".into());
            }
            let value = (method == "DOM.setAttribute")
                .then(|| params.get_str("value").unwrap_or("").to_string());
            match p.js.as_mut() {
                Some(js) => js
                    .web()
                    .devtools_set_attr(&mut p.page, n, &name, value.as_deref()),
                None => match value {
                    Some(v) => p.page.doc.set_attr(n, &name, &v),
                    None => {
                        p.page.doc.remove_attr(n, &name);
                    }
                },
            }
            Ok("true".into())
        }
        "DOM.setText" => {
            let n = need_node(node, p)?;
            let text = params.get_str("text").unwrap_or("").to_string();
            match p.js.as_mut() {
                Some(js) => js.web().devtools_set_text(&mut p.page, n, &text),
                None => p.page.doc.set_text(n, &text),
            }
            Ok("true".into())
        }
        "DOM.remove" => {
            let n = need_node(node, p)?;
            if n == NodeId::ROOT || p.page.doc.parent(n) == Some(NodeId::ROOT) {
                return Err("não dá para remover a raiz".into());
            }
            match p.js.as_mut() {
                Some(js) => js.web().devtools_remove(&mut p.page, n),
                None => p.page.doc.detach(n),
            }
            if agent.selected == Some(n) {
                agent.selected = None;
            }
            if agent.highlight == Some(n) {
                agent.highlight = None;
            }
            Ok("true".into())
        }
        "CSS.getMatched" => {
            let n = need_node(node, p)?;
            Ok(matched_json(p, n, vw, vh))
        }
        "CSS.getComputed" => {
            let n = need_node(node, p)?;
            Ok(match p.js.as_mut() {
                Some(js) => js.web().devtools_computed(&mut p.page, n),
                None => "[]".into(),
            })
        }
        "CSS.getBoxModel" => {
            let n = need_node(node, p)?;
            let Some(b) = box_model(p, n) else {
                return Ok("null".into());
            };
            let arr = |a: [f32; 4]| {
                format!(
                    "[{},{},{},{}]",
                    fmt_px(a[0]),
                    fmt_px(a[1]),
                    fmt_px(a[2]),
                    fmt_px(a[3])
                )
            };
            let st = p.live.as_ref().and_then(|l| l.styles().get(n));
            let position = st.map_or("static".to_string(), |s| {
                format!("{:?}", s.position).to_ascii_lowercase()
            });
            Ok(format!(
                "{{\"x\":{},\"y\":{},\"width\":{},\"height\":{},\"contentWidth\":{},\"contentHeight\":{},\"margin\":{},\"border\":{},\"padding\":{},\"position\":{}}}",
                fmt_px(b.border_box.x),
                fmt_px(b.border_box.y),
                fmt_px(b.border_box.w),
                fmt_px(b.border_box.h),
                fmt_px(b.content_box.w),
                fmt_px(b.content_box.h),
                arr(b.margin),
                arr(b.border),
                arr(b.padding),
                esc(&position)
            ))
        }
        "CSS.setProperty" => {
            let n = need_node(node, p)?;
            set_property(p, n, params)?;
            Ok("true".into())
        }
        "Runtime.evaluate" => {
            let expr = params.get_str("expr").unwrap_or("");
            let sel = agent.selected.filter(|&n| p.page.doc.element(n).is_some());
            Ok(match p.js.as_mut() {
                Some(js) => js.web().devtools_eval(&mut p.page, expr, sel),
                None => {
                    "{\"exception\":null,\"text\":\"JavaScript desligado nesta página\"}".into()
                }
            })
        }
        "Runtime.getProperties" => {
            let id = num(params, "objectId").unwrap_or(0.0) as u32;
            let js = p.js.as_mut().ok_or("sem JavaScript")?;
            js.web()
                .devtools_props(&mut p.page, id)
                .ok_or_else(|| "objeto não existe mais".into())
        }
        "Runtime.complete" => {
            let base = params.get_str("base").unwrap_or("");
            Ok(match p.js.as_mut() {
                Some(js) => js.web().devtools_complete(&mut p.page, base),
                None => "[]".into(),
            })
        }
        "Runtime.nodeObject" => {
            let n = need_node(node, p)?;
            let js = p.js.as_mut().ok_or("sem JavaScript")?;
            Ok(js.web().devtools_node_object(&mut p.page, n))
        }
        "Console.getMessages" => Ok(match p.js.as_mut() {
            Some(js) => js.web().devtools_messages(&mut p.page, 0),
            None => "[]".into(),
        }),
        "Console.clear" => {
            if let Some(js) = p.js.as_mut() {
                js.web().devtools_clear(&mut p.page);
            }
            Ok("true".into())
        }
        "Storage.local" | "Storage.session" | "Storage.edit" => {
            let area = match method {
                "Storage.local" => "local",
                "Storage.session" => "session",
                _ => params.get_str("area").unwrap_or("local"),
            };
            let op = if method == "Storage.edit" {
                params.get_str("op").unwrap_or("list")
            } else {
                "list"
            };
            let js = p.js.as_mut().ok_or("JavaScript desligado nesta página")?;
            js.web().devtools_storage(
                &mut p.page,
                area,
                op,
                params.get_str("key").unwrap_or(""),
                params.get_str("value").unwrap_or(""),
            )
        }
        _ => Err(format!("método desconhecido: {method}")),
    }
}

fn sheet_href(sheet: &Stylesheet, page_url: &str) -> String {
    sheet
        .href
        .as_deref()
        .map_or_else(|| page_url.to_string(), str::to_string)
}

/// Regras que casam o elemento, da mais para a menos prioritária, com as
/// declarações vencidas riscadas.
fn matched_json(p: &PageState, n: NodeId, vw: f32, vh: f32) -> String {
    let ctx = StyleContext {
        viewport_w: vw,
        viewport_h: vh,
        dark: rush_css::prefers_dark(),
    };
    let rules = matched_rules(&p.page.doc, &p.page.sheets, n, &ctx);
    let style_attr = p
        .page
        .doc
        .element(n)
        .and_then(|e| e.attr("style"))
        .unwrap_or("")
        .to_string();
    let inline = inline_decls(&style_attr);
    // Vencedor de cada propriedade: `!important` primeiro, depois a ordem
    // da cascata (atributo `style` por último). Chave: (importante, rank).
    type Winners = std::collections::HashMap<String, (bool, usize)>;
    fn consider(w: &mut Winners, name: &str, imp: bool, rank: usize) {
        let e = w.entry(name.to_string()).or_insert((imp, rank));
        if (imp, rank) > *e {
            *e = (imp, rank);
        }
    }
    let mut w = Winners::default();
    let mut rank = 0usize;
    let mut ranks = Vec::new();
    for r in &rules {
        let mut rr = Vec::new();
        for d in &r.rule.declarations {
            rank += 1;
            rr.push(rank);
            if !d.name.starts_with(OFF) {
                // `!important` do navegador ganha do da página (ordem inversa).
                let ua_imp = d.important && matches!(r.origin, RuleOrigin::UserAgent);
                consider(
                    &mut w,
                    &d.name,
                    d.important,
                    if ua_imp { usize::MAX - rank } else { rank },
                );
            }
        }
        ranks.push(rr);
    }
    let mut inline_ranks = Vec::new();
    for (name, _, imp, off) in &inline {
        rank += 1;
        inline_ranks.push(rank);
        if !off {
            consider(&mut w, name, *imp, rank);
        }
    }
    let wins = |name: &str, imp: bool, rank: usize, ua_imp: bool| {
        let key = if ua_imp { usize::MAX - rank } else { rank };
        w.get(name).is_some_and(|&(wi, wr)| wi == imp && wr == key)
    };
    let mut out = String::from("{\"rules\":[");
    // Atributo `style` primeiro (o mais prioritário entre os normais).
    out.push_str("{\"origin\":\"inline\",\"selector\":\"element.style\",\"props\":[");
    for (i, (name, value, imp, off)) in inline.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let over = !off && !wins(name, *imp, inline_ranks[i], false);
        out.push_str(&format!(
            "{{\"name\":{},\"value\":{},\"important\":{imp},\"overridden\":{over},\"disabled\":{off}}}",
            esc(name),
            esc(value)
        ));
    }
    out.push_str("]}");
    for (ri, r) in rules.iter().enumerate().rev() {
        out.push(',');
        let (origin, sheet_i, href) = match r.origin {
            RuleOrigin::UserAgent => ("ua", -1i64, String::new()),
            RuleOrigin::Author(i) => (
                "author",
                i as i64,
                p.page
                    .sheets
                    .get(i)
                    .map_or(String::new(), |s| sheet_href(s, &p.page.url)),
            ),
        };
        let media = r.rule.media.as_ref().map(|_| "@media").unwrap_or("");
        out.push_str(&format!(
            "{{\"origin\":\"{origin}\",\"sheet\":{sheet_i},\"index\":{},\"selector\":{},\"href\":{},\"line\":{},\"media\":{},\"props\":[",
            r.index,
            esc(&r.selector.to_css()),
            esc(&href),
            r.rule.line,
            esc(media)
        ));
        for (di, d) in r.rule.declarations.iter().enumerate() {
            if di > 0 {
                out.push(',');
            }
            let off = d.name.starts_with(OFF);
            let ua_imp = d.important && matches!(r.origin, RuleOrigin::UserAgent);
            let over = !off && !wins(&d.name, d.important, ranks[ri][di], ua_imp);
            out.push_str(&decl_json(d, over));
        }
        out.push_str("]}");
    }
    out.push_str("]}");
    out
}

/// Escondido por "Esconder elemento".
fn is_hidden_inline(style: &str) -> bool {
    style.contains("visibility") && inline_decls(style).iter().any(is_hide)
}

fn is_hide(d: &(String, String, bool, bool)) -> bool {
    d.0 == "visibility" && d.1 == "hidden" && d.2 && !d.3
}

/// Grava o atributo `style` a partir das declarações.
fn write_inline(p: &mut PageState, n: NodeId, decls: &[(String, String, bool, bool)]) {
    let text = inline_text(decls);
    let value = (!text.is_empty()).then_some(text.as_str());
    match (p.js.as_mut(), value) {
        (Some(js), v) => js.web().devtools_set_attr(&mut p.page, n, "style", v),
        (None, Some(v)) => p.page.doc.set_attr(n, "style", v),
        (None, None) => {
            p.page.doc.remove_attr(n, "style");
        }
    }
}

/// Liga, desliga, edita, cria ou apaga uma declaração (de uma regra da
/// página ou do atributo `style`).
fn set_property(p: &mut PageState, n: NodeId, params: &Json) -> Result<(), String> {
    let name = params.get_str("name").unwrap_or("").trim().to_string();
    let value = params.get_str("value").map(|v| v.trim().to_string());
    let enabled = params.bool("enabled");
    let index = num(params, "decl").map(|d| d as usize);
    let sheet = num(params, "sheet").unwrap_or(-2.0);
    if let Some(v) = value.as_deref() {
        if !valid_decl(&name, v) {
            return Err("declaração inválida".into());
        }
    }
    if sheet <= -1.5 {
        // Atributo `style` do elemento.
        let style = p
            .page
            .doc
            .element(n)
            .ok_or("não é elemento")?
            .attr("style")
            .unwrap_or("")
            .to_string();
        let mut decls = inline_decls(&style);
        match index {
            Some(i) if i < decls.len() => {
                if let Some(v) = &value {
                    if v.is_empty() {
                        decls.remove(i);
                    } else {
                        decls[i].1 = v.clone();
                        if !name.is_empty() {
                            decls[i].0 = name.clone();
                        }
                    }
                }
                if let Some(on) = enabled {
                    if let Some(d) = decls.get_mut(i) {
                        d.3 = !on;
                    }
                }
            }
            _ => {
                let v = value.ok_or("valor ausente")?;
                if !v.is_empty() {
                    decls.push((name.to_ascii_lowercase(), v, false, false));
                }
            }
        }
        write_inline(p, n, &decls);
        return Ok(());
    }
    if sheet < 0.0 {
        return Err("regras do navegador não são editáveis".into());
    }
    let rule_i = num(params, "index").ok_or("regra ausente")? as usize;
    let sh = p
        .page
        .sheets
        .get_mut(sheet as usize)
        .ok_or("folha não existe mais")?;
    let rule = std::sync::Arc::make_mut(&mut sh.rules)
        .get_mut(rule_i)
        .ok_or("regra não existe mais")?;
    match index {
        Some(i) if i < rule.declarations.len() => {
            if let Some(v) = &value {
                if v.is_empty() {
                    rule.declarations.remove(i);
                } else {
                    let parsed = rush_css::parse_declarations(&format!("{name}: {v}"));
                    let d = parsed.into_iter().next().ok_or("valor inválido")?;
                    rule.declarations[i] = d;
                }
            }
            if let Some(on) = enabled {
                if let Some(d) = rule.declarations.get_mut(i) {
                    let bare = d.name.strip_prefix(OFF).unwrap_or(&d.name).to_string();
                    d.name = if on {
                        bare.into()
                    } else {
                        format!("{OFF}{bare}").into()
                    };
                }
            }
        }
        _ => {
            let v = value.ok_or("valor ausente")?;
            let parsed = rush_css::parse_declarations(&format!("{name}: {v}"));
            let d = parsed.into_iter().next().ok_or("valor inválido")?;
            rule.declarations.push(d);
        }
    }
    if let Some(l) = p.live.as_mut() {
        l.invalidate_style_sheets();
    }
    if let Some(js) = p.js.as_mut() {
        js.web().devtools_sheets_edited();
    }
    p.generation = p.generation.wrapping_add(1);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_style_round_trip_with_disabled() {
        let d = inline_decls("color: red; /* margin: 0; */ padding: 2px !important");
        assert_eq!(d.len(), 3);
        assert!(d[1].3 && d[1].0 == "margin");
        assert!(d[2].2);
        assert_eq!(
            inline_text(&d),
            "color: red; /* margin: 0; */ padding: 2px !important;"
        );
    }

    #[test]
    fn declarations_are_validated() {
        assert!(valid_decl("color", "red"));
        assert!(!valid_decl("color", "red; } body { x: y"));
        assert!(!valid_decl("co lor", "red"));
    }
}
