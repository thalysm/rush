//! Impressão: cascata com `@media print`, `@page` e paginação.
//!
//! O documento é diagramado uma vez, como uma faixa contínua da largura da
//! área útil da página (com a mídia `print` em vigor), e depois cortado em
//! páginas. Cada página mostra uma faixa `[y0, y1)` da diagramação; o fim
//! da faixa é escolhido para não cortar:
//!
//! - quebras forçadas (`break-before/after: page`, `page-break-*`);
//! - linhas de texto (nenhuma linha fica dividida entre duas páginas);
//! - imagens, `<svg>`, `<canvas>`, `<video>`, `<iframe>`, linhas de tabela
//!   e elementos com `break-inside: avoid`, quando cabem numa página;
//! - títulos sozinhos no pé da página (`break-after: avoid`);
//! - parágrafos com menos de `orphans` linhas no pé ou `widows` linhas no
//!   topo da página seguinte.
//!
//! Tabelas que continuam na página seguinte repetem o `<thead>`. Elementos
//! `position: fixed` aparecem em todas as páginas (como no Chrome).
//!
//! Sem "imprimir fundos", cores e imagens de fundo somem (salvo
//! `print-color-adjust: exact`) e textos claros escurecem, como no Blink.

use rush_css::{Stylesheet, Value};
use rush_dom::{Document, NodeId};
use rush_gfx::{Color, DisplayItem, FontSpec, Rect, TextMeasurer};
use rush_layout::{Frames, Images, LayoutTree};
use rush_style::{compute_styles, Display, StyleContext, Styles, BREAK_AVOID, BREAK_PAGE};

/// px CSS por milímetro.
pub const PX_PER_MM: f32 = 96.0 / 25.4;

/// Tamanhos de papel conhecidos (largura × altura em mm, retrato).
pub const PAPERS: [(&str, f32, f32); 11] = [
    ("A3", 297.0, 420.0),
    ("A4", 210.0, 297.0),
    ("A5", 148.0, 210.0),
    ("B4", 250.0, 353.0),
    ("B5", 176.0, 250.0),
    ("JIS-B4", 257.0, 364.0),
    ("JIS-B5", 182.0, 257.0),
    ("Letter", 215.9, 279.4),
    ("Legal", 215.9, 355.6),
    ("Ledger", 279.4, 431.8),
    ("Tabloid", 279.4, 431.8),
];

/// Tamanho de um papel pelo nome (sem diferenciar caixa).
pub fn paper_size(name: &str) -> Option<(f32, f32)> {
    PAPERS
        .iter()
        .find(|p| p.0.eq_ignore_ascii_case(name))
        .map(|p| (p.1, p.2))
}

/// Margens escolhidas na pré-visualização.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Margins {
    /// As do `@page` da página, senão 10 mm (como o Chrome).
    Default,
    None,
    /// O mínimo que impressoras costumam aceitar (≈ 4,2 mm).
    Minimum,
    /// Topo, direita, base, esquerda em mm.
    Custom([f32; 4]),
}

/// Opções de uma impressão.
#[derive(Clone, Debug)]
pub struct PrintOptions {
    /// Papel em mm, sempre em retrato (largura ≤ altura).
    pub paper_mm: (f32, f32),
    pub landscape: bool,
    pub margins: Margins,
    /// Escala do conteúdo (1 = 100%).
    pub scale: f32,
    /// Imprimir cores e imagens de fundo.
    pub backgrounds: bool,
    /// Cabeçalho (data, título) e rodapé (endereço, número da página).
    pub header_footer: bool,
    /// O `size` do `@page` vale mais que o papel escolhido.
    pub css_page_size: bool,
    pub title: String,
    pub url: String,
    /// Data já formatada para o cabeçalho.
    pub date: String,
}

impl Default for PrintOptions {
    fn default() -> Self {
        PrintOptions {
            paper_mm: (210.0, 297.0),
            landscape: false,
            margins: Margins::Default,
            scale: 1.0,
            backgrounds: false,
            header_footer: false,
            css_page_size: true,
            title: String::new(),
            url: String::new(),
            date: String::new(),
        }
    }
}

/// Um pedaço da página: itens da diagramação desenhados em
/// `origem + p · escala` (px CSS da página), recortados em `clip`.
#[derive(Clone, Debug, Default)]
pub struct Band {
    pub items: Vec<DisplayItem>,
    pub clip: Rect,
    pub origin: (f32, f32),
    pub scale: f32,
}

/// Área de link na página (px CSS da página), com o endereço absoluto.
#[derive(Clone, Debug, PartialEq)]
pub struct PageLink {
    pub rect: Rect,
    pub href: String,
}

/// Uma página pronta: tamanho em px CSS, fundo, faixas e o que vai nas
/// margens (cabeçalho e rodapé, já em coordenadas da página).
#[derive(Clone, Debug, Default)]
pub struct PrintPage {
    pub width: f32,
    pub height: f32,
    /// Fundo da página inteira (o do canvas, com "imprimir fundos").
    pub background: Option<Color>,
    pub bands: Vec<Band>,
    pub overlay: Vec<DisplayItem>,
    pub links: Vec<PageLink>,
}

/// Entrada do sumário (títulos `h1`–`h3`).
#[derive(Clone, Debug, PartialEq)]
pub struct OutlineEntry {
    pub level: u8,
    pub title: String,
    pub page: usize,
    /// Posição vertical na página (px CSS da página).
    pub y: f32,
}

/// Documento paginado.
#[derive(Clone, Debug, Default)]
pub struct PrintDoc {
    pub title: String,
    pub pages: Vec<PrintPage>,
    pub outline: Vec<OutlineEntry>,
    /// Tamanho da página em mm (já com orientação e `@page size`).
    pub page_mm: (f32, f32),
}

/// O que a cascata de impressão diz do `@page`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PageStyle {
    /// `size` em mm (largura, altura).
    pub size: Option<(f32, f32)>,
    /// `size: landscape`/`portrait` sem tamanho.
    pub orientation: Option<bool>,
    /// Margens em mm (topo, direita, base, esquerda), as declaradas.
    pub margins: [Option<f32>; 4],
}

/// Comprimento de `@page` em mm (`%` relativo a `base_mm`).
fn len_mm(v: &Value, base_mm: f32) -> Option<f32> {
    Some(match v {
        Value::Dim(n, u) => match &*u.to_ascii_lowercase() {
            "mm" => *n,
            "cm" => n * 10.0,
            "in" => n * 25.4,
            "pt" => n * 25.4 / 72.0,
            "pc" => n * 25.4 / 6.0,
            "px" => n / PX_PER_MM,
            "q" => n / 4.0,
            "em" | "rem" => 16.0 * n / PX_PER_MM,
            _ => return None,
        },
        Value::Number(n) if *n == 0.0 => 0.0,
        Value::Percent(p) => base_mm * p / 100.0,
        _ => return None,
    })
}

/// Lê as regras `@page` (sem seletor ou `:first`) que valem na mídia de
/// impressão, na ordem das folhas (a última declaração vence).
pub fn page_style(sheets: &[Stylesheet], paper_mm: (f32, f32)) -> PageStyle {
    let _print = rush_css::print_media_scope();
    let env = rush_css::MediaEnv {
        width: paper_mm.0 * PX_PER_MM,
        height: paper_mm.1 * PX_PER_MM,
        dark: false,
    };
    let mut out = PageStyle::default();
    for rule in sheets.iter().flat_map(|s| &s.pages) {
        if rule.name.is_some() || !matches!(rule.pseudo.as_deref(), None | Some("first")) {
            continue;
        }
        if rule.media.as_ref().is_some_and(|m| !m.matches(&env)) {
            continue;
        }
        for d in &rule.declarations {
            let vals: Vec<&Value> = d.value.iter().filter(|v| **v != Value::Comma).collect();
            match &*d.name {
                "size" => {
                    let mut dims = Vec::new();
                    let mut named = None;
                    let mut orient = None;
                    for v in &vals {
                        if let Some(k) = v.ident() {
                            match k.to_ascii_lowercase().as_str() {
                                "landscape" => orient = Some(true),
                                "portrait" => orient = Some(false),
                                "auto" => {}
                                other => named = paper_size(other),
                            }
                        } else if let Some(mm) = len_mm(v, 0.0) {
                            dims.push(mm);
                        }
                    }
                    let mut size = match dims.as_slice() {
                        [a] => Some((*a, *a)),
                        [a, b, ..] => Some((*a, *b)),
                        _ => named,
                    };
                    if let (Some((w, h)), Some(land)) = (size, orient) {
                        size = Some(if land == (w < h) { (h, w) } else { (w, h) });
                    }
                    out.size = size.filter(|s| s.0 > 1.0 && s.1 > 1.0);
                    out.orientation = if out.size.is_none() { orient } else { None };
                }
                "margin" => {
                    let m: Vec<Option<f32>> = vals.iter().map(|v| len_mm(v, paper_mm.0)).collect();
                    let pick = |i: usize| -> Option<f32> {
                        match m.len() {
                            1 => m[0],
                            2 => m[i % 2],
                            3 => m[[0, 1, 2, 1][i]],
                            n if n >= 4 => m[i],
                            _ => None,
                        }
                    };
                    for (i, slot) in out.margins.iter_mut().enumerate() {
                        if let Some(v) = pick(i) {
                            *slot = Some(v.max(0.0));
                        }
                    }
                }
                "margin-top" | "margin-right" | "margin-bottom" | "margin-left" => {
                    let i = match &*d.name {
                        "margin-top" => 0,
                        "margin-right" => 1,
                        "margin-bottom" => 2,
                        _ => 3,
                    };
                    if let Some(v) = vals.first().and_then(|v| len_mm(v, paper_mm.0)) {
                        out.margins[i] = Some(v.max(0.0));
                    }
                }
                _ => {}
            }
        }
    }
    out
}

/// Geometria resolvida da página (mm).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageGeometry {
    pub size_mm: (f32, f32),
    /// Topo, direita, base, esquerda.
    pub margins_mm: [f32; 4],
}

impl PageGeometry {
    pub fn size_px(&self) -> (f32, f32) {
        (self.size_mm.0 * PX_PER_MM, self.size_mm.1 * PX_PER_MM)
    }

    /// Área útil em px CSS da página.
    pub fn content_px(&self) -> Rect {
        let [t, r, b, l] = self.margins_mm.map(|m| m * PX_PER_MM);
        let (w, h) = self.size_px();
        Rect::new(l, t, (w - l - r).max(1.0), (h - t - b).max(1.0))
    }
}

/// Junta o papel e as margens escolhidos com o `@page` da página.
pub fn page_geometry(sheets: &[Stylesheet], o: &PrintOptions) -> PageGeometry {
    let (pw, ph) = (
        o.paper_mm.0.min(o.paper_mm.1),
        o.paper_mm.0.max(o.paper_mm.1),
    );
    let mut size = if o.landscape { (ph, pw) } else { (pw, ph) };
    let ps = page_style(sheets, size);
    if o.css_page_size {
        if let Some(s) = ps.size {
            size = s;
        } else if let Some(land) = ps.orientation {
            size = if land { (ph, pw) } else { (pw, ph) };
        }
    }
    let margins = match o.margins {
        Margins::Default => ps.margins.map(|m| m.unwrap_or(10.0)),
        Margins::None => [0.0; 4],
        Margins::Minimum => [4.2; 4],
        Margins::Custom(m) => m.map(|v| v.max(0.0)),
    };
    // Margens que não deixam área útil viram as mínimas.
    let fits = margins[1] + margins[3] < size.0 - 10.0 && margins[0] + margins[2] < size.1 - 10.0;
    PageGeometry {
        size_mm: size,
        margins_mm: if fits { margins } else { [4.2; 4] },
    }
}

/// Escurece um texto claro para papel branco (`TextColorForWhiteBackground`
/// do Blink): cores a menos de 255 de distância (ao quadrado) do branco
/// ficam mais escuras.
pub fn darken_for_white(c: Color) -> Color {
    let d = |v: u8| (255 - v as i32).pow(2);
    if d(c.r) + d(c.g) + d(c.b) > 65025 {
        return c;
    }
    let (r, g, b) = (c.r as f32 / 255.0, c.g as f32 / 255.0, c.b as f32 / 255.0);
    let v = r.max(g).max(b);
    if v <= 0.0 {
        return Color::rgba(0x54, 0x54, 0x54, c.a);
    }
    let k = ((v - 0.33) / v).max(0.0) * 255.996;
    Color::rgba((r * k) as u8, (g * k) as u8, (b * k) as u8, c.a)
}

/// Marcas de paginação lidas da cascata e do layout.
#[derive(Default, Debug)]
struct Hints {
    /// Posições de quebra forçada.
    forced: Vec<f32>,
    /// Faixas que não devem ser cortadas (imagens, linhas de tabela,
    /// `break-inside: avoid`).
    keep: Vec<(f32, f32)>,
    /// Faixas de linhas de texto.
    lines: Vec<(f32, f32)>,
    /// Elementos com `break-after: avoid` (topo, base).
    keep_with_next: Vec<(f32, f32)>,
    /// Elementos com `break-before: avoid` (topo da caixa).
    no_break_before: Vec<f32>,
    /// Parágrafos: caixa e `orphans`/`widows`.
    paras: Vec<(f32, f32, u8, u8)>,
    /// Tabelas com `<thead>`: (topo da tabela, base, faixa do thead).
    theads: Vec<(f32, f32, Rect)>,
    /// Títulos para o sumário: (nível, texto, topo).
    headings: Vec<(u8, String, f32)>,
}

const MONOLITHIC: [&str; 9] = [
    "img", "svg", "video", "canvas", "iframe", "object", "embed", "tr", "picture",
];
const PARAGRAPHS: [&str; 8] = [
    "p",
    "li",
    "dd",
    "dt",
    "blockquote",
    "figcaption",
    "pre",
    "address",
];

/// O que fazer com cada elemento na cascata da impressão.
#[derive(Clone, Copy, PartialEq)]
enum Role {
    Plain,
    Keep,
    Para,
    Thead,
    Table,
    Heading(u8),
}

fn role_of(doc: &Document, n: NodeId) -> Role {
    let Some(tag) = doc.tag(n) else {
        return Role::Plain;
    };
    match tag {
        "h1" => Role::Heading(1),
        "h2" => Role::Heading(2),
        "h3" => Role::Heading(3),
        "thead" => Role::Thead,
        "table" => Role::Table,
        t if MONOLITHIC.contains(&t) => Role::Keep,
        t if PARAGRAPHS.contains(&t) => Role::Para,
        _ => Role::Plain,
    }
}

/// Mede os contêineres de consulta em `tree`. `true`: mudaram, e a cascata
/// tem de ser refeita com as medidas novas.
fn containers_moved(doc: &Document, styles: &Styles, tree: &rush_layout::LayoutTree) -> bool {
    if !rush_style::uses_containers() {
        return false;
    }
    let old = rush_style::containers();
    let found = rush_style::measure_containers(doc, styles, |n| {
        let r = tree.links.iter().find(|l| l.node == Some(n))?.rect;
        Some(crate::live::content_size(styles.get(n)?, r.w, r.h))
    });
    let moved = !found.is_empty() && old != found;
    rush_style::set_containers(found);
    moved
}

/// Estilos da impressão: `@media print`, fundos e caixas que a paginação
/// precisa conhecer (marcadas como `anchor`).
fn print_styles(
    doc: &Document,
    sheets: &[Stylesheet],
    ctx: &StyleContext,
    backgrounds: bool,
) -> (Styles, rush_dom::NodeMap<Role>) {
    let mut styles = compute_styles(doc, sheets, ctx);
    let mut roles = rush_dom::NodeMap::default();
    for n in doc.descendants(NodeId::ROOT) {
        if doc.element(n).is_none() {
            continue;
        }
        let Some(s) = styles.get(n) else { continue };
        if s.display == Display::None {
            continue;
        }
        let ext = s.ext();
        let breaks = ext.break_before != 0 || ext.break_after != 0 || ext.break_inside_avoid;
        let exact = s.inh().print_exact;
        let role = role_of(doc, n);
        let strip_bg =
            !backgrounds && !exact && (!s.background.is_transparent() || s.bg_layers.is_some());
        let dark = if backgrounds || exact {
            s.color
        } else {
            darken_for_white(s.color)
        };
        let fill = s.inh().text_fill_color;
        let dark_fill = fill
            .filter(|_| !backgrounds && !exact)
            .map(darken_for_white);
        let want_anchor = breaks || role != Role::Plain;
        if !want_anchor && !strip_bg && dark == s.color && dark_fill == fill {
            continue;
        }
        let Some(s) = styles.get_mut(n) else { continue };
        if want_anchor {
            s.anchor = true;
            roles.insert(n, role);
        }
        if strip_bg {
            s.background = Color::TRANSPARENT;
            s.bg_layers = None;
        }
        s.color = dark;
        if dark_fill != fill {
            s.inh_mut().text_fill_color = dark_fill;
        }
    }
    (styles, roles)
}

/// Faixa vertical de um item de texto, pela métrica da fonte.
fn text_span(m: &dyn TextMeasurer, baseline: f32, font: &FontSpec) -> (f32, f32) {
    let lm = m.line_metrics(font);
    (baseline - lm.ascent, baseline + lm.descent)
}

/// Linhas de texto da display list (desce em camadas só com translação).
fn collect_lines(items: &[DisplayItem], m: &dyn TextMeasurer, dy: f32, out: &mut Vec<(f32, f32)>) {
    let mut i = 0;
    while i < items.len() {
        match &items[i] {
            DisplayItem::Text { baseline, font, .. } => {
                let (a, b) = text_span(m, *baseline + dy, font);
                out.push((a, b));
            }
            DisplayItem::PushLayer(l) => {
                let end = matching_pop(items, i + 1);
                match l.transform {
                    None => collect_lines(&items[i + 1..end], m, dy, out),
                    Some(t) if t.is_translation() => {
                        collect_lines(&items[i + 1..end], m, dy + t.f, out)
                    }
                    Some(_) => {}
                }
                i = end;
            }
            _ => {}
        }
        i += 1;
    }
}

/// Índice do `PopLayer` que fecha o grupo aberto antes de `start`.
pub fn matching_pop(items: &[DisplayItem], start: usize) -> usize {
    let mut depth = 1;
    for (k, it) in items.iter().enumerate().skip(start) {
        match it {
            DisplayItem::PushLayer(_) => depth += 1,
            DisplayItem::PopLayer => {
                depth -= 1;
                if depth == 0 {
                    return k;
                }
            }
            _ => {}
        }
    }
    items.len()
}

/// Junta faixas que se sobrepõem na vertical (linhas de colunas vizinhas
/// na mesma altura viram uma só).
fn merge_spans(mut v: Vec<(f32, f32)>) -> Vec<(f32, f32)> {
    v.retain(|s| s.1 > s.0);
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<(f32, f32)> = Vec::with_capacity(v.len());
    for (a, b) in v {
        match out.last_mut() {
            // Sobreposição real (mais que 1 px): mesma linha.
            Some(last) if a < last.1 - 1.0 => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

fn hints(
    doc: &Document,
    styles: &Styles,
    roles: &rush_dom::NodeMap<Role>,
    tree: &LayoutTree,
    m: &dyn TextMeasurer,
) -> Hints {
    let mut h = Hints::default();
    let mut raw = Vec::new();
    collect_lines(&tree.items, m, 0.0, &mut raw);
    h.lines = raw;
    // Caixas dos elementos marcados (a união, se o elemento se partiu).
    let mut boxes: rush_dom::NodeMap<Rect> = rush_dom::NodeMap::default();
    for l in &tree.links {
        if let Some(n) = l.node {
            boxes
                .entry(n)
                .and_modify(|r| *r = r.union(&l.rect))
                .or_insert(l.rect);
        }
    }
    let mut thead_of: rush_dom::NodeMap<Rect> = rush_dom::NodeMap::default();
    for (&n, &r) in &boxes {
        let Some(s) = styles.get(n) else { continue };
        let ext = s.ext();
        let (top, bottom) = (r.y, r.bottom());
        if ext.break_before == BREAK_PAGE {
            h.forced.push(top);
        } else if ext.break_before == BREAK_AVOID {
            h.no_break_before.push(top);
        }
        if ext.break_after == BREAK_PAGE {
            h.forced.push(bottom);
        } else if ext.break_after == BREAK_AVOID {
            h.keep_with_next.push((top, bottom));
        }
        if ext.break_inside_avoid {
            h.keep.push((top, bottom));
        }
        match roles.get(&n).copied().unwrap_or(Role::Plain) {
            Role::Keep => h.keep.push((top, bottom)),
            Role::Para => {
                let inh = s.inh();
                let o = if inh.orphans == 0 { 2 } else { inh.orphans };
                let w = if inh.widows == 0 { 2 } else { inh.widows };
                h.paras.push((top, bottom, o, w));
            }
            Role::Thead => {
                // O thead pertence à tabela ancestral mais próxima.
                let mut p = doc.parent(n);
                while let Some(t) = p {
                    if doc.is_tag(t, "table") {
                        thead_of.insert(t, r);
                        break;
                    }
                    p = doc.parent(t);
                }
            }
            Role::Heading(level) => {
                let text: String = doc
                    .text_content(n)
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                if !text.is_empty() {
                    h.headings
                        .push((level, text.chars().take(200).collect(), top));
                }
            }
            Role::Table | Role::Plain => {}
        }
    }
    for (t, head) in thead_of {
        if let Some(tb) = boxes.get(&t) {
            if head.h > 0.0 && head.y >= tb.y - 0.5 {
                h.theads.push((tb.y, tb.bottom(), head));
            }
        }
    }
    h.forced.retain(|&y| y > 0.5);
    h.forced.sort_by(f32::total_cmp);
    h.headings.sort_by(|a, b| a.2.total_cmp(&b.2));
    h
}

/// Escolhe onde termina a página que começa em `y0` (altura útil `ph`).
fn page_end(h: &Hints, lines: &[(f32, f32)], y0: f32, ph: f32, doc_h: f32) -> f32 {
    const EPS: f32 = 0.5;
    let limit = y0 + ph;
    if let Some(&f) = h.forced.iter().find(|&&f| f > y0 + EPS && f <= limit) {
        return f;
    }
    if limit >= doc_h {
        return doc_h.max(y0 + 1.0);
    }
    let mut cut = limit;
    // Recuos até nada ser cortado (cada passo só sobe o corte).
    for _ in 0..64 {
        let before = cut;
        for &(a, b) in h.keep.iter().chain(lines.iter()) {
            if a > y0 + EPS && a < cut - EPS && b > cut + EPS && b - a <= ph {
                cut = a;
            }
        }
        // Título no pé da página: vai junto com o que vem depois.
        for &(a, b) in &h.keep_with_next {
            if a > y0 + EPS && b <= cut + EPS && b >= cut - 40.0 && !starts_between(lines, b, cut) {
                cut = cut.min(a);
            }
        }
        for &t in &h.no_break_before {
            if (t - cut).abs() <= EPS && t > y0 + EPS {
                // A caixa não quer quebra antes dela: sobe até a linha anterior.
                if let Some(&(a, _)) = lines
                    .iter()
                    .rev()
                    .find(|l| l.1 <= t + EPS && l.0 > y0 + EPS)
                {
                    cut = cut.min(a);
                }
            }
        }
        // Órfãs e viúvas.
        for &(top, bottom, orphans, widows) in &h.paras {
            if !(top < cut - EPS && bottom > cut + EPS) {
                continue;
            }
            let inside: Vec<(f32, f32)> = lines
                .iter()
                .copied()
                .filter(|l| l.0 >= top - EPS && l.1 <= bottom + EPS)
                .collect();
            let before_n = inside.iter().filter(|l| l.1 <= cut + EPS).count();
            let after_n = inside.len() - before_n;
            if before_n == 0 || after_n == 0 {
                continue;
            }
            if before_n < orphans as usize {
                if top > y0 + EPS {
                    cut = cut.min(top);
                }
            } else if after_n < widows as usize {
                let need = widows as usize - after_n;
                let k = before_n.saturating_sub(need);
                if k >= orphans as usize {
                    let a = inside[k].0;
                    if a > y0 + EPS {
                        cut = cut.min(a);
                    }
                } else if top > y0 + EPS {
                    cut = cut.min(top);
                }
            }
        }
        if (cut - before).abs() < 1e-3 {
            break;
        }
    }
    // Recuou demais (colunas desencontradas, tudo "inquebrável"): corta no
    // limite, como último recurso.
    if cut - y0 < ph * 0.25 {
        limit
    } else {
        cut
    }
}

/// Alguma linha começa entre `a` e `b`?
fn starts_between(lines: &[(f32, f32)], a: f32, b: f32) -> bool {
    lines.iter().any(|l| l.0 > a + 0.5 && l.0 < b - 0.5)
}

/// Itens que alcançam a faixa `[y0, y1)` (os grupos entram inteiros).
fn cull(items: &[DisplayItem], y0: f32, y1: f32) -> Vec<DisplayItem> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < items.len() {
        let it = &items[i];
        if let DisplayItem::PushLayer(l) = it {
            let end = matching_pop(items, i + 1);
            let b = l.outer_bounds();
            if b.bottom() >= y0 && b.y <= y1 {
                out.extend_from_slice(&items[i..(end + 1).min(items.len())]);
            }
            i = end + 1;
            continue;
        }
        let (a, b) = it.y_range();
        if matches!(it, DisplayItem::Clip(_)) || (b >= y0 && a <= y1) {
            out.push(it.clone());
        }
        i += 1;
    }
    out
}

/// Itens do `<thead>` (contidos na faixa `head`), para repetir.
fn thead_items(items: &[DisplayItem], head: Rect) -> Vec<DisplayItem> {
    items
        .iter()
        .filter(|it| match it {
            DisplayItem::PushLayer(_) | DisplayItem::PopLayer | DisplayItem::Clip(_) => false,
            DisplayItem::Text { baseline, .. } => {
                *baseline >= head.y && *baseline <= head.bottom() + 0.5
            }
            other => {
                let b = other.bounds();
                b.y >= head.y - 0.5
                    && b.bottom() <= head.bottom() + 0.5
                    && b.x < head.right()
                    && b.right() > head.x
            }
        })
        .cloned()
        .collect()
}

/// Corta `s` em `max` px de largura com reticências.
fn ellipsize(m: &dyn TextMeasurer, s: &str, font: &FontSpec, max: f32) -> String {
    if m.advance(s, font) <= max {
        return s.to_string();
    }
    let mut out: String = s.to_string();
    while !out.is_empty() {
        out.pop();
        let t = format!("{out}…");
        if m.advance(&t, font) <= max {
            return t;
        }
    }
    String::new()
}

fn margin_text(
    m: &dyn TextMeasurer,
    text: &str,
    x: f32,
    baseline: f32,
    max_w: f32,
    align: f32,
) -> Option<DisplayItem> {
    let mut font = FontSpec::new(10.67);
    font.families[0] = rush_gfx::family::SANS_SERIF;
    let t = ellipsize(m, text, &font, max_w);
    if t.is_empty() {
        return None;
    }
    let w = m.advance(&t, &font);
    Some(DisplayItem::Text {
        x: x - w * align,
        baseline,
        text: t.into(),
        font,
        color: Color::BLACK,
    })
}

/// Diagrama e pagina um documento para impressão.
///
/// `resolve` torna absolutos os `href` dos links.
#[allow(clippy::too_many_arguments)]
pub fn paginate(
    doc: &Document,
    sheets: &[Stylesheet],
    images: &Images,
    frames: Option<&Frames>,
    m: &dyn TextMeasurer,
    o: &PrintOptions,
    resolve: &dyn Fn(&str) -> Option<String>,
) -> PrintDoc {
    let geo = page_geometry(sheets, o);
    let (pw, ph) = geo.size_px();
    let content = geo.content_px();
    let scale = o.scale.clamp(0.1, 4.0);
    let (cw, ch) = (content.w / scale, content.h / scale);

    let _print = rush_css::print_media_scope();
    let ctx = StyleContext {
        viewport_w: cw,
        viewport_h: ch,
        dark: false,
    };
    // Os contêineres da tela têm outro tamanho no papel.
    let screen = rush_style::containers();
    rush_style::set_containers(Vec::new());
    let mut passes = 0;
    let (styles, roles, tree) = loop {
        let (mut styles, roles) = print_styles(doc, sheets, &ctx, o.backgrounds);
        for c in rush_style::containers() {
            if let Some(s) = styles.get_mut(c.node) {
                s.anchor = true;
            }
        }
        let tree = rush_layout::layout_with_frames(
            doc,
            &styles,
            cw,
            ch,
            m,
            images,
            frames,
            [0.0, 0.0],
            &rush_dom::NodeMap::default(),
        );
        passes += 1;
        if passes > crate::live::CONTAINER_PASSES || !containers_moved(doc, &styles, &tree) {
            break (styles, roles, tree);
        }
    };
    rush_style::set_containers(screen);
    let h = hints(doc, &styles, &roles, &tree, m);
    let lines = merge_spans(h.lines.clone());
    let doc_h = tree.height.max(1.0);

    // Faixas de cada página.
    let mut slices: Vec<(f32, f32, Option<Rect>)> = Vec::new();
    let mut y0 = 0.0f32;
    while y0 < doc_h - 0.5 && slices.len() < 2000 {
        // Tabela que continua desta página: repete o thead.
        let head = h
            .theads
            .iter()
            .find(|(top, bottom, head)| *top < y0 && y0 < *bottom && y0 >= head.bottom() - 0.5)
            .map(|t| t.2)
            .filter(|hd| hd.h < ch * 0.5);
        let avail = ch - head.map_or(0.0, |r| r.h);
        let mut y1 = page_end(&h, &lines, y0, avail, doc_h);
        if y1 <= y0 + 0.5 {
            y1 = (y0 + avail).min(doc_h.max(y0 + 1.0));
        }
        slices.push((y0, y1, head));
        y0 = y1;
    }
    if slices.is_empty() {
        slices.push((0.0, ch, None));
    }

    let canvas_bg = (o.backgrounds && tree.background != Color::WHITE).then_some(tree.background);
    let real_links: Vec<(Rect, String)> = tree
        .links
        .iter()
        .filter(|l| l.node.is_none())
        .filter_map(|l| {
            let href = resolve(&l.href)?;
            Some((l.rect, href))
        })
        .collect();
    let total = slices.len();
    let mut pages = Vec::with_capacity(total);
    let mut outline = Vec::new();
    for (i, &(y0, y1, head)) in slices.iter().enumerate() {
        let hh = head.map_or(0.0, |r| r.h);
        let mut bands = Vec::new();
        if let Some(head) = head {
            let mut items = thead_items(&tree.items, head);
            let dy = y0 - hh - head.y;
            for it in &mut items {
                it.translate(0.0, dy);
            }
            bands.push(Band {
                items,
                clip: Rect::new(content.x, content.y, content.w, hh * scale),
                origin: (content.x, content.y - (y0 - hh) * scale),
                scale,
            });
        }
        let body_top = content.y + hh * scale;
        bands.push(Band {
            items: cull(&tree.items, y0, y1),
            clip: Rect::new(content.x, body_top, content.w, (y1 - y0) * scale),
            origin: (content.x, body_top - y0 * scale),
            scale,
        });
        if !tree.fixed.is_empty() {
            bands.push(Band {
                items: tree.fixed.clone(),
                clip: content,
                origin: (content.x, content.y),
                scale,
            });
        }
        let mut links = Vec::new();
        for (r, href) in &real_links {
            if r.bottom() <= y0 || r.y >= y1 {
                continue;
            }
            let top = r.y.max(y0);
            let bottom = r.bottom().min(y1);
            links.push(PageLink {
                rect: Rect::new(
                    content.x + r.x * scale,
                    body_top + (top - y0) * scale,
                    r.w * scale,
                    (bottom - top) * scale,
                ),
                href: href.clone(),
            });
        }
        for (level, title, top) in &h.headings {
            if *top >= y0 - 0.5 && *top < y1 - 0.5 {
                outline.push(OutlineEntry {
                    level: *level,
                    title: title.clone(),
                    page: i,
                    y: body_top + (top - y0) * scale,
                });
            }
        }
        let mut overlay = Vec::new();
        if o.header_footer {
            let mt = geo.margins_mm[0] * PX_PER_MM;
            let mb = geo.margins_mm[2] * PX_PER_MM;
            // Como o Chrome: só quando as margens comportam o texto.
            let (x0, x1) = (content.x.max(24.0), content.right().min(pw - 24.0));
            let w = (x1 - x0).max(10.0);
            if mt >= 22.0 {
                let base = (mt * 0.5 + 4.0).min(mt - 4.0);
                overlay.extend(margin_text(m, &o.date, x0, base, w * 0.3, 0.0));
                overlay.extend(margin_text(m, &o.title, x0 + w * 0.5, base, w * 0.6, 0.5));
            }
            if mb >= 22.0 {
                let base = ph - mb * 0.5 + 4.0;
                overlay.extend(margin_text(m, &o.url, x0, base, w * 0.75, 0.0));
                let num = format!("{}/{}", i + 1, total);
                overlay.extend(margin_text(m, &num, x1, base, w * 0.2, 1.0));
            }
        }
        pages.push(PrintPage {
            width: pw,
            height: ph,
            background: canvas_bg,
            bands,
            overlay,
            links,
        });
    }
    PrintDoc {
        title: o.title.clone(),
        pages,
        outline,
        page_mm: geo.size_mm,
    }
}

/// Páginas escolhidas por um intervalo como `"1-3, 5, 8-"` (1 = primeira).
/// Vazio ou inválido: todas.
pub fn parse_ranges(s: &str, total: usize) -> Vec<usize> {
    let mut out = Vec::new();
    for part in s.split([',', ';']) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let (a, b) = match part.split_once('-') {
            Some((a, b)) => (a.trim(), b.trim()),
            None => (part, part),
        };
        let a: usize = if a.is_empty() {
            1
        } else {
            a.parse().unwrap_or(0)
        };
        let b: usize = if b.is_empty() {
            total
        } else {
            b.parse().unwrap_or(0)
        };
        if a == 0 || b < a {
            return (0..total).collect();
        }
        for p in a..=b.min(total) {
            if !out.contains(&(p - 1)) {
                out.push(p - 1);
            }
        }
    }
    if out.is_empty() {
        (0..total).collect()
    } else {
        out.sort_unstable();
        out
    }
}

/// Gera o PDF das páginas `which` (índices; vazio = todas) do documento.
/// `jpeg` devolve os bytes originais de uma imagem que veio de um JPEG;
/// `created` é a data de criação (segundos Unix).
pub fn write_pdf(
    doc: &PrintDoc,
    which: &[usize],
    runs: &dyn rush_gfx::GlyphRuns,
    glyphs: &dyn rush_gfx::GlyphSource,
    jpeg: &rush_pdf::JpegSource<'_>,
    created: Option<i64>,
) -> Vec<u8> {
    let all: Vec<usize> = (0..doc.pages.len()).collect();
    let which = if which.is_empty() { &all[..] } else { which };
    let mut pages = Vec::with_capacity(which.len());
    for &i in which {
        let Some(p) = doc.pages.get(i) else { continue };
        let mut bands: Vec<rush_pdf::Band> = p
            .bands
            .iter()
            .map(|b| rush_pdf::Band {
                items: &b.items,
                clip: b.clip,
                origin: b.origin,
                scale: b.scale,
            })
            .collect();
        if !p.overlay.is_empty() {
            bands.push(rush_pdf::Band {
                items: &p.overlay,
                clip: Rect::new(0.0, 0.0, p.width, p.height),
                origin: (0.0, 0.0),
                scale: 1.0,
            });
        }
        pages.push(rush_pdf::Page {
            width: p.width,
            height: p.height,
            background: p.background,
            bands,
            links: p
                .links
                .iter()
                .map(|l| rush_pdf::Link {
                    rect: l.rect,
                    href: &l.href,
                })
                .collect(),
        });
    }
    let outline = doc
        .outline
        .iter()
        .filter_map(|e| {
            let page = which.iter().position(|&w| w == e.page)?;
            Some(rush_pdf::OutlineItem {
                level: e.level,
                title: &e.title,
                page,
                y: e.y,
            })
        })
        .collect();
    let d = rush_pdf::Document {
        title: &doc.title,
        pages,
        outline,
        created,
    };
    rush_pdf::write(&d, &rush_pdf::Env { runs, glyphs, jpeg })
}

/// Desenha uma página num buffer de pixels (`escala` px de dispositivo por
/// px CSS): fundo branco, faixas recortadas e margens.
pub fn rasterize_page(
    page: &PrintPage,
    scale: f32,
    glyphs: &dyn rush_gfx::GlyphSource,
) -> (u32, u32, Vec<u32>) {
    let w = (page.width * scale).round().max(1.0) as u32;
    let h = (page.height * scale).round().max(1.0) as u32;
    let mut px = vec![0u32; w as usize * h as usize];
    {
        let mut c = rush_paint::Canvas::new(&mut px, w, h);
        c.clear(page.background.unwrap_or(Color::WHITE));
        for b in &page.bands {
            let clip = Rect::new(
                b.clip.x * scale,
                b.clip.y * scale,
                b.clip.w * scale,
                b.clip.h * scale,
            );
            c.set_clip(clip);
            c.draw_list(
                &b.items,
                b.origin.0 * scale,
                b.origin.1 * scale,
                b.scale * scale,
                glyphs,
            );
        }
        c.reset_clip();
        c.draw_list(&page.overlay, 0.0, 0.0, scale, glyphs);
    }
    (w, h, px)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges() {
        assert_eq!(parse_ranges("", 4), vec![0, 1, 2, 3]);
        assert_eq!(parse_ranges("2-3", 4), vec![1, 2]);
        assert_eq!(parse_ranges("1, 3-", 5), vec![0, 2, 3, 4]);
        assert_eq!(
            parse_ranges("9", 3),
            Vec::<usize>::new()
                .into_iter()
                .chain(0..3)
                .collect::<Vec<_>>()
        );
        assert_eq!(parse_ranges("x", 2), vec![0, 1]);
    }

    #[test]
    fn darken_light_text() {
        assert_eq!(darken_for_white(Color::BLACK), Color::BLACK);
        let w = darken_for_white(Color::WHITE);
        assert!(w.r < 200, "{w:?}");
        let mid = Color::rgb(0x33, 0x66, 0x99);
        assert_eq!(darken_for_white(mid), mid);
    }

    #[test]
    fn page_rules() {
        let css = "@page { size: A5 landscape; margin: 2cm 1cm; } @media print { @page :first { margin-top: 30mm } }";
        let sheets = vec![rush_css::parse_stylesheet(css)];
        let ps = page_style(&sheets, (210.0, 297.0));
        assert_eq!(ps.size, Some((210.0, 148.0)));
        assert_eq!(ps.margins[0], Some(30.0));
        assert_eq!(ps.margins[1], Some(10.0));
        assert_eq!(ps.margins[2], Some(20.0));
        let g = page_geometry(&sheets, &PrintOptions::default());
        assert_eq!(g.size_mm, (210.0, 148.0));
        let mut o = PrintOptions {
            css_page_size: false,
            landscape: true,
            ..PrintOptions::default()
        };
        o.margins = Margins::None;
        let g = page_geometry(&sheets, &o);
        assert_eq!(g.size_mm, (297.0, 210.0));
        assert_eq!(g.margins_mm, [0.0; 4]);
        let ps = page_style(
            &[rush_css::parse_stylesheet("@page { size: 100mm 50mm }")],
            (210.0, 297.0),
        );
        assert_eq!(ps.size, Some((100.0, 50.0)));
    }

    // ------------------------------------------------------ paginação

    struct NoLoader;
    impl crate::ResourceLoader for NoLoader {
        fn fetch(&self, url: &str) -> Result<crate::Resource, String> {
            Err(format!("sem rede: {url}"))
        }
        fn resolve(&self, _: &str, h: &str) -> Option<String> {
            Some(h.into())
        }
    }

    /// Medidor de texto fixo: meio corpo por caractere.
    struct Mono;
    impl TextMeasurer for Mono {
        fn advance(&self, text: &str, font: &rush_gfx::FontSpec) -> f32 {
            text.chars().count() as f32 * font.size * 0.5
        }
        fn line_metrics(&self, font: &rush_gfx::FontSpec) -> rush_gfx::LineMetrics {
            rush_gfx::LineMetrics {
                ascent: font.size * 0.8,
                descent: font.size * 0.2,
                line_gap: 0.0,
            }
        }
    }

    fn print(html: &str, o: &PrintOptions) -> PrintDoc {
        let p = crate::Page::from_html("https://ex.test/", html, &NoLoader);
        p.print(&Mono, o, &NoLoader)
    }

    /// Textos visíveis de uma página com o topo de cada linha (px da página).
    fn texts(page: &PrintPage) -> Vec<(String, f32, f32)> {
        let mut out = Vec::new();
        for b in &page.bands {
            for it in &b.items {
                if let DisplayItem::Text {
                    text,
                    baseline,
                    font,
                    ..
                } = it
                {
                    let top = b.origin.1 + (baseline - font.size * 0.8) * b.scale;
                    let bottom = b.origin.1 + (baseline + font.size * 0.2) * b.scale;
                    if bottom > b.clip.y + 0.5 && top < b.clip.bottom() - 0.5 {
                        out.push((text.to_string(), top, bottom));
                    }
                }
            }
        }
        out
    }

    fn page_text(page: &PrintPage) -> String {
        texts(page)
            .into_iter()
            .map(|t| t.0)
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn forced_breaks_start_new_pages() {
        let d = print(
            "<p>Um</p><div style='break-before: page'>Dois</div>\
             <div style='page-break-after: always'>Tres</div><p>Quatro</p>",
            &PrintOptions::default(),
        );
        assert_eq!(d.pages.len(), 3);
        assert!(page_text(&d.pages[0]).contains("Um"));
        assert!(!page_text(&d.pages[0]).contains("Dois"));
        assert!(page_text(&d.pages[1]).contains("Dois"));
        assert!(page_text(&d.pages[1]).contains("Tres"));
        assert!(page_text(&d.pages[2]).contains("Quatro"));
    }

    #[test]
    fn page_rule_sets_size_and_margins() {
        let d = print(
            "<style>@page { size: A5; margin: 20mm }</style><p>Oi</p>",
            &PrintOptions::default(),
        );
        assert_eq!(d.pages.len(), 1);
        let p = &d.pages[0];
        assert!((p.width - 148.0 * PX_PER_MM).abs() < 0.5, "{}", p.width);
        assert!((p.height - 210.0 * PX_PER_MM).abs() < 0.5);
        let body = p.bands.last().unwrap();
        assert!((body.clip.x - 20.0 * PX_PER_MM).abs() < 0.5);
        assert!((body.clip.y - 20.0 * PX_PER_MM).abs() < 0.5);
        // Sem margens: o conteúdo começa na borda.
        let o = PrintOptions {
            margins: Margins::None,
            ..Default::default()
        };
        let d = print("<style>@page { margin: 20mm }</style><p>Oi</p>", &o);
        assert_eq!(d.pages[0].bands.last().unwrap().clip.x, 0.0);
    }

    #[test]
    fn lines_are_never_cut_between_pages() {
        let mut html = String::from("<style>p { margin: 0 0 7px; font-size: 17px }</style>");
        for i in 0..400 {
            html.push_str(&format!("<p>Linha numero {i} do texto</p>"));
        }
        let d = print(&html, &PrintOptions::default());
        assert!(d.pages.len() > 5, "{} páginas", d.pages.len());
        let mut seen = 0;
        for p in &d.pages {
            let body = p.bands.iter().find(|b| !b.items.is_empty()).unwrap();
            for (t, top, bottom) in texts(p) {
                assert!(
                    top >= body.clip.y - 0.5 && bottom <= body.clip.bottom() + 0.5,
                    "linha cortada: {t:?} {top}..{bottom} fora de {:?}",
                    body.clip
                );
                if t.starts_with("Linha") {
                    seen += 1;
                }
            }
        }
        // Cada linha aparece numa página só.
        assert_eq!(seen, 400);
    }

    #[test]
    fn table_header_repeats_on_each_page() {
        let mut html = String::from("<table><thead><tr><th>Cabecalho</th></tr></thead><tbody>");
        for i in 0..150 {
            html.push_str(&format!("<tr><td>Celula {i}</td></tr>"));
        }
        html.push_str("</tbody></table>");
        let d = print(&html, &PrintOptions::default());
        assert!(d.pages.len() >= 3, "{} páginas", d.pages.len());
        for (i, p) in d.pages.iter().enumerate() {
            let t = page_text(p);
            assert!(t.contains("Cabecalho"), "página {i} sem cabeçalho: {t}");
        }
        // Sem linhas repetidas nem perdidas.
        let all: usize = d
            .pages
            .iter()
            .map(|p| {
                texts(p)
                    .iter()
                    .filter(|t| t.0.starts_with("Celula"))
                    .count()
            })
            .sum();
        assert_eq!(all, 150);
    }

    #[test]
    fn print_media_and_headings() {
        let d = print(
            "<style>@media print { .tela { display: none } } @media screen { .so-print { display: none } }</style>\
             <h1>Titulo</h1><p class='tela'>Menu</p><p class='so-print'>Rodape</p>",
            &PrintOptions::default(),
        );
        let t = page_text(&d.pages[0]);
        assert!(
            t.contains("Titulo") && t.contains("Rodape") && !t.contains("Menu"),
            "{t}"
        );
        assert_eq!(d.outline.len(), 1);
        assert_eq!(d.outline[0].title, "Titulo");
        // Na tela, a regra de impressão não vale.
        let p = crate::Page::from_html(
            "https://ex.test/",
            "<style>@media print { p { display: none } }</style><p>x</p>",
            &NoLoader,
        );
        let tree = p.layout(800.0, 600.0, &Mono);
        assert!(tree
            .items
            .iter()
            .any(|i| matches!(i, DisplayItem::Text { .. })));
    }

    #[test]
    fn header_and_footer_in_margins() {
        let o = PrintOptions {
            header_footer: true,
            title: "Meu titulo".into(),
            url: "https://ex.test/".into(),
            date: "20/12/2026".into(),
            ..Default::default()
        };
        let d = print("<p>a</p><p style='break-before:page'>b</p>", &o);
        let over: Vec<String> = d.pages[1]
            .overlay
            .iter()
            .filter_map(|i| match i {
                DisplayItem::Text { text, .. } => Some(text.to_string()),
                _ => None,
            })
            .collect();
        assert!(over.contains(&"2/2".to_string()), "{over:?}");
        assert!(over.iter().any(|t| t == "Meu titulo"));
    }

    #[test]
    fn pdf_of_paginated_document_is_valid() {
        let d = print(
            "<h1>Capitulo</h1><p>Texto <a href='https://ex.test/x'>link</a></p><h2 style='break-before:page'>Secao</h2>",
            &PrintOptions::default(),
        );
        struct NoRuns;
        impl rush_gfx::GlyphRuns for NoRuns {
            fn glyph_run(&self, _: &str, _: &rush_gfx::FontSpec) -> Vec<rush_gfx::RunGlyph> {
                Vec::new()
            }
            fn face_program(&self, _: u32) -> Option<rush_gfx::FaceProgram> {
                None
            }
        }
        struct NoGlyphs;
        impl rush_gfx::GlyphSource for NoGlyphs {
            fn for_each_glyph(
                &self,
                _: &str,
                _: &rush_gfx::FontSpec,
                _: &mut dyn FnMut(f32, &rush_gfx::GlyphBitmap),
            ) {
            }
        }
        let none = |_: &std::sync::Arc<rush_gfx::Image>| None;
        let pdf = write_pdf(&d, &[], &NoRuns, &NoGlyphs, &none, Some(0));
        let r = rush_pdf::verify::verify(&pdf).expect("PDF válido");
        assert_eq!(r.pages.len(), 2);
        assert_eq!(r.outline, 2);
        assert_eq!(r.links, 1);
        let pdf = write_pdf(&d, &[1], &NoRuns, &NoGlyphs, &none, None);
        let r = rush_pdf::verify::verify(&pdf).expect("PDF válido");
        assert_eq!(r.pages.len(), 1);
        assert_eq!(r.outline, 1);
    }
}
