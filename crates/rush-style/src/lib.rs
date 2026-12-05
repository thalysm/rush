//! Motor de estilo do Rush: casa seletores contra o DOM, aplica a cascata
//! (origem, `!important`, especificidade, ordem), resolve `var()` e herança e
//! produz um `ComputedStyle` por elemento.
//!
//! Desempenho: as regras são indexadas pelo seletor mais à direita (id,
//! classe ou tag), então cada elemento só testa as regras que podem casar.

pub mod anim;
mod apply;
mod computed;

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

pub use apply::LenCtx;
pub use computed::*;

use rush_css::{
    parse_declarations, parse_stylesheet, AttrOp, AttrSelector, Combinator, Compound, Declaration,
    MediaEnv, Pseudo, Selector, StyleRule, Stylesheet, Value, UNLAYERED,
};
use rush_dom::{Document, ElementData, NodeData, NodeId};

fn ua_sheet() -> &'static Stylesheet {
    static UA: OnceLock<Stylesheet> = OnceLock::new();
    UA.get_or_init(|| parse_stylesheet(include_str!("ua.css")))
}

/// Regras extras do modo de compatibilidade (spec HTML, seção "Rendering"):
/// tabelas não herdam fonte nem alinhamento do texto ao redor.
fn quirks_sheet() -> &'static Stylesheet {
    static Q: OnceLock<Stylesheet> = OnceLock::new();
    Q.get_or_init(|| {
        parse_stylesheet(
            "table { font-weight: normal; font-style: normal; font-size: medium;              line-height: normal; white-space: normal; text-align: left; }",
        )
    })
}

#[derive(Clone, Copy, Debug)]
pub struct StyleContext {
    pub viewport_w: f32,
    pub viewport_h: f32,
    pub dark: bool,
}

/// Estilos computados de um documento. Elementos com estilos idênticos
/// consecutivos (irmãos comuns, como `<li>`s) compartilham a mesma entrada.
#[derive(Clone, Debug, Default)]
pub struct Styles {
    map: Vec<u32>,
    table: Vec<ComputedStyle>,
}

impl Styles {
    pub fn get(&self, id: NodeId) -> Option<&ComputedStyle> {
        let i = *self.map.get(id.index())?;
        self.table.get(i as usize)
    }

    /// Estilo de `id` para mudar só este elemento (a entrada deixa de ser
    /// compartilhada com os irmãos). Usado pelo motor para aplicar valores
    /// animados antes do layout.
    pub fn get_mut(&mut self, id: NodeId) -> Option<&mut ComputedStyle> {
        let i = *self.map.get(id.index())? as usize;
        let s = self.table.get(i)?.clone();
        self.table.push(s);
        let j = self.table.len() - 1;
        self.map[id.index()] = j as u32;
        self.table.get_mut(j)
    }

    pub fn unique_count(&self) -> usize {
        self.table.len()
    }

    /// Deixa na tabela só as entradas usadas.
    fn compact(&mut self) {
        let mut remap = vec![u32::MAX; self.table.len()];
        let mut table = Vec::new();
        for m in self.map.iter_mut() {
            if *m == u32::MAX {
                continue;
            }
            let r = &mut remap[*m as usize];
            if *r == u32::MAX {
                *r = table.len() as u32;
                table.push(self.table[*m as usize].clone());
            }
            *m = *r;
        }
        self.table = table;
    }
}

#[derive(Clone, Copy)]
struct RuleRef<'a> {
    origin: u8,
    order: u32,
    rule: &'a StyleRule,
    sel: &'a Selector,
}

#[derive(Default)]
struct RuleIndex<'a> {
    by_id: HashMap<&'a str, Vec<RuleRef<'a>>>,
    by_class: HashMap<&'a str, Vec<RuleRef<'a>>>,
    by_tag: HashMap<&'a str, Vec<RuleRef<'a>>>,
    universal: Vec<RuleRef<'a>>,
}

impl<'a> RuleIndex<'a> {
    fn add_sheet(&mut self, sheet: &'a Stylesheet, origin: u8, env: &MediaEnv, order: &mut u32) {
        for rule in &sheet.rules {
            if let Some(m) = &rule.media {
                if !m.matches(env) {
                    continue;
                }
            }
            for sel in &rule.selectors {
                *order += 1;
                let r = RuleRef {
                    origin,
                    order: *order,
                    rule,
                    sel,
                };
                let subj = sel.subject();
                if let Some(id) = &subj.id {
                    self.by_id.entry(&**id).or_default().push(r);
                } else if let Some(c) = subj.classes.first() {
                    self.by_class.entry(&**c).or_default().push(r);
                } else if let Some(t) = &subj.tag {
                    self.by_tag.entry(&**t).or_default().push(r);
                } else {
                    self.universal.push(r);
                }
            }
        }
    }

    fn candidates(&self, el: &ElementData, out: &mut Vec<RuleRef<'a>>) {
        out.clear();
        if let Some(id) = el.id() {
            if let Some(v) = self.by_id.get(id) {
                out.extend_from_slice(v);
            }
        }
        for c in el.classes() {
            if let Some(v) = self.by_class.get(c) {
                out.extend_from_slice(v);
            }
        }
        if let Some(v) = self.by_tag.get(&*el.tag) {
            out.extend_from_slice(v);
        }
        out.extend_from_slice(&self.universal);
    }
}

// ---------------------------------------------------------------- matching

fn parent_element(doc: &Document, id: NodeId) -> Option<NodeId> {
    doc.parent(id).filter(|&p| doc.element(p).is_some())
}

pub fn matches_selector(doc: &Document, sel: &Selector, el: NodeId) -> bool {
    match_from(doc, sel, sel.compounds.len() - 1, el)
}

fn match_from(doc: &Document, sel: &Selector, idx: usize, el: NodeId) -> bool {
    if !match_compound(doc, &sel.compounds[idx], el) {
        return false;
    }
    if idx == 0 {
        return true;
    }
    match sel.combinators[idx - 1] {
        Combinator::Child => {
            parent_element(doc, el).is_some_and(|p| match_from(doc, sel, idx - 1, p))
        }
        Combinator::Descendant => {
            let mut cur = parent_element(doc, el);
            while let Some(p) = cur {
                if match_from(doc, sel, idx - 1, p) {
                    return true;
                }
                cur = parent_element(doc, p);
            }
            false
        }
        Combinator::NextSibling => doc
            .prev_element_sibling(el)
            .is_some_and(|s| match_from(doc, sel, idx - 1, s)),
        Combinator::SubsequentSibling => {
            let mut cur = doc.prev_element_sibling(el);
            while let Some(s) = cur {
                if match_from(doc, sel, idx - 1, s) {
                    return true;
                }
                cur = doc.prev_element_sibling(s);
            }
            false
        }
    }
}

fn match_attr(el: &ElementData, a: &AttrSelector) -> bool {
    let Some(v) = el.attr(&a.name) else {
        return false;
    };
    let (v, want) = if a.case_insensitive {
        (v.to_ascii_lowercase(), a.value.to_ascii_lowercase())
    } else {
        (v.to_owned(), a.value.to_string())
    };
    match a.op {
        AttrOp::Exists => true,
        AttrOp::Equals => v == want,
        AttrOp::Includes => v.split_ascii_whitespace().any(|w| w == want),
        AttrOp::DashMatch => v == want || v.starts_with(&format!("{want}-")),
        AttrOp::Prefix => !want.is_empty() && v.starts_with(&want),
        AttrOp::Suffix => !want.is_empty() && v.ends_with(&want),
        AttrOp::Substring => !want.is_empty() && v.contains(&want),
    }
}

fn element_index(doc: &Document, el: NodeId) -> i32 {
    let mut n = 1;
    let mut cur = doc.prev_element_sibling(el);
    while let Some(s) = cur {
        n += 1;
        cur = doc.prev_element_sibling(s);
    }
    n
}

fn match_compound(doc: &Document, c: &Compound, id: NodeId) -> bool {
    let Some(el) = doc.element(id) else {
        return false;
    };
    if let Some(t) = &c.tag {
        if **t != *el.tag {
            return false;
        }
    }
    if let Some(want) = &c.id {
        if el.id() != Some(&**want) {
            return false;
        }
    }
    if !c.classes.iter().all(|cl| el.has_class(cl)) {
        return false;
    }
    if !c.attrs.iter().all(|a| match_attr(el, a)) {
        return false;
    }
    c.pseudos.iter().all(|p| match p {
        Pseudo::FirstChild => doc.prev_element_sibling(id).is_none(),
        Pseudo::LastChild => doc.next_element_sibling(id).is_none(),
        Pseudo::OnlyChild => {
            doc.prev_element_sibling(id).is_none() && doc.next_element_sibling(id).is_none()
        }
        Pseudo::FirstOfType => {
            let mut cur = doc.prev_element_sibling(id);
            while let Some(s) = cur {
                if doc.tag(s) == Some(&*el.tag) {
                    return false;
                }
                cur = doc.prev_element_sibling(s);
            }
            true
        }
        Pseudo::LastOfType => {
            let mut cur = doc.next_element_sibling(id);
            while let Some(s) = cur {
                if doc.tag(s) == Some(&*el.tag) {
                    return false;
                }
                cur = doc.next_element_sibling(s);
            }
            true
        }
        Pseudo::NthChild { a, b } => {
            let n = element_index(doc, id);
            if *a == 0 {
                n == *b
            } else {
                let d = n - b;
                d % a == 0 && d / a >= 0
            }
        }
        Pseudo::Link => matches!(&*el.tag, "a" | "area") && el.attr("href").is_some(),
        Pseudo::Root => doc.parent(id) == Some(NodeId::ROOT),
        Pseudo::Empty => doc.children(id).all(|ch| match doc.data(ch) {
            NodeData::Text(t) => t.is_empty(),
            NodeData::Comment(_) => true,
            _ => false,
        }),
        Pseudo::Not(list) => !list.iter().any(|c| match_compound(doc, c, id)),
        Pseudo::Is(list) => list.iter().any(|c| match_compound(doc, c, id)),
        Pseudo::Hover => anim::is_hovered(id),
        Pseudo::Matches(l) | Pseudo::Where(l) => l.iter().any(|s| matches_selector(doc, s, id)),
        Pseudo::NotMatches(l) => !l.iter().any(|s| matches_selector(doc, s, id)),
        Pseudo::Never => false,
    })
}

/// Casa só a parte fixa de um composto (tag, id, classes, atributos e as
/// alternativas de `:is()`/`:where()`), ignorando o resto das
/// pseudo-classes: um superconjunto de [`match_compound`], para achar quem
/// pode mudar quando um estado (`:hover`) muda.
pub(crate) fn static_match(doc: &Document, c: &Compound, id: NodeId) -> bool {
    let Some(el) = doc.element(id) else {
        return false;
    };
    if c.tag.as_ref().is_some_and(|t| **t != *el.tag) {
        return false;
    }
    if c.id.as_ref().is_some_and(|want| el.id() != Some(&**want)) {
        return false;
    }
    if !c.classes.iter().all(|cl| el.has_class(cl)) || !c.attrs.iter().all(|a| match_attr(el, a)) {
        return false;
    }
    c.pseudos.iter().all(|p| match p {
        Pseudo::Is(list) => list.iter().any(|c| static_match(doc, c, id)),
        Pseudo::Matches(l) | Pseudo::Where(l) => {
            l.iter().any(|s| static_match(doc, s.subject(), id))
        }
        _ => true,
    })
}

// ----------------------------------------------------------------- cascade

/// Propriedades personalizadas em vigor num elemento: as que ele declara
/// sobre as herdadas, numa cadeia persistente. O mapa do pai nunca é copiado
/// inteiro (o tema do Tailwind põe centenas de variáveis em `:root`); a
/// cadeia é achatada de tempos em tempos para a busca continuar curta.
#[derive(Default)]
struct VarScope {
    own: HashMap<Box<str>, Vec<Value>>,
    parent: Option<Vars>,
    depth: u8,
}

type Vars = Arc<VarScope>;

/// Níveis da cadeia antes de achatar (exceto a base, que nunca é copiada).
const VAR_CHAIN_MAX: u8 = 6;

impl VarScope {
    fn get(&self, name: &str) -> Option<&Vec<Value>> {
        let mut cur = self;
        loop {
            if let Some(v) = cur.own.get(name) {
                return Some(v);
            }
            cur = cur.parent.as_deref()?;
        }
    }

    fn is_empty(&self) -> bool {
        self.own.is_empty() && self.parent.is_none()
    }

    /// Escopo filho com as declarações `own` (a última de cada nome vence).
    fn child(parent: &Vars, own: &[&Declaration]) -> Vars {
        let mut map: HashMap<Box<str>, Vec<Value>> = own
            .iter()
            .map(|d| (d.name.clone(), d.value.clone()))
            .collect();
        if parent.depth < VAR_CHAIN_MAX || parent.parent.is_none() {
            return Arc::new(VarScope {
                own: map,
                parent: Some(parent.clone()),
                depth: parent.depth + 1,
            });
        }
        // Achata tudo acima da base: o filho já tem prioridade no mapa.
        let mut cur: &Vars = parent;
        while let Some(next) = &cur.parent {
            for (k, v) in &cur.own {
                if !map.contains_key(k) {
                    map.insert(k.clone(), v.clone());
                }
            }
            cur = next;
        }
        Arc::new(VarScope {
            own: map,
            parent: Some(cur.clone()),
            depth: 1,
        })
    }
}

/// Substitui `var(--x, fallback)` recursivamente. `None` = valor inválido.
fn substitute(vals: &[Value], vars: &Vars, depth: u8) -> Option<Vec<Value>> {
    if depth > 8 {
        return None;
    }
    let mut out = Vec::with_capacity(vals.len());
    for v in vals {
        match v {
            Value::Func(name, args) if &**name == "var" => {
                let Some(Value::Ident(var)) = args.first() else {
                    return None;
                };
                // `--x: initial` é o valor "garantidamente inválido": vale o
                // fallback (o Tailwind v4 zera assim `--tw-blur` e afins).
                let val = vars.get(var).filter(
                    |v| !matches!(&v[..], [Value::Ident(k)] if k.eq_ignore_ascii_case("initial")),
                );
                if let Some(val) = val {
                    out.extend(substitute(val, vars, depth + 1)?);
                } else {
                    let comma = args.iter().position(|a| *a == Value::Comma)?;
                    out.extend(substitute(&args[comma + 1..], vars, depth + 1)?);
                }
            }
            Value::Func(name, args) if has_var(args) => {
                out.push(Value::Func(name.clone(), substitute(args, vars, depth)?));
            }
            other => out.push(other.clone()),
        }
    }
    Some(out)
}

fn has_var(vals: &[Value]) -> bool {
    vals.iter().any(|v| match v {
        Value::Func(n, a) => &**n == "var" || has_var(a),
        _ => false,
    })
}

/// Dicas de apresentação vindas de atributos HTML legados (`bgcolor`, `align`...).
fn presentational_hints(el: &ElementData) -> Vec<Declaration> {
    let mut css = String::new();
    let tag = &*el.tag;
    if let Some(v) = el.attr("bgcolor") {
        css.push_str(&format!("background-color: {v};"));
    }
    if tag == "font" {
        if let Some(v) = el.attr("color") {
            css.push_str(&format!("color: {v};"));
        }
        if let Some(v) = el.attr("face") {
            css.push_str(&format!("font-family: {v};"));
        }
        if let Some(n) = el.attr("size").and_then(|s| s.trim().parse::<i32>().ok()) {
            let px = [10, 13, 16, 18, 24, 32, 48][(n.clamp(1, 7) - 1) as usize];
            css.push_str(&format!("font-size: {px}px;"));
        }
    }
    if let Some(v) = el.attr("text") {
        if tag == "body" {
            css.push_str(&format!("color: {v};"));
        }
    }
    if matches!(
        tag,
        "div" | "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "td" | "th" | "tr" | "caption"
    ) {
        if let Some(v) = el.attr("align") {
            // Como nos navegadores: align=center também centraliza blocos filhos.
            let v = if v.eq_ignore_ascii_case("center") || v.eq_ignore_ascii_case("middle") {
                "-webkit-center"
            } else {
                v
            };
            css.push_str(&format!("text-align: {v};"));
        }
    }
    if matches!(tag, "table")
        && el
            .attr("align")
            .is_some_and(|a| a.eq_ignore_ascii_case("center"))
    {
        css.push_str("margin-left: auto; margin-right: auto;");
    }
    if matches!(
        tag,
        "img" | "table" | "td" | "th" | "iframe" | "canvas" | "video" | "hr" | "col"
    ) {
        for dim in ["width", "height"] {
            if let Some(v) = el.attr(dim) {
                let v = v.trim();
                if v.ends_with('%') {
                    css.push_str(&format!("{dim}: {v};"));
                } else if let Ok(n) = v.trim_end_matches("px").parse::<f32>() {
                    css.push_str(&format!("{dim}: {n}px;"));
                }
            }
        }
    }
    if tag == "table" {
        if let Some(b) = el.attr("border").and_then(|b| b.trim().parse::<f32>().ok()) {
            if b > 0.0 {
                css.push_str(&format!("border: {b}px solid gray;"));
            }
        }
    }
    if css.is_empty() {
        Vec::new()
    } else {
        parse_declarations(&css)
    }
}

/// Sem JavaScript, animações de entrada (framer-motion e afins) nunca rodam e
/// o conteúdo ficaria invisível para sempre: `style="opacity:0;
/// transform:translateY(24px)"` é o estado inicial da animação, não o final.
/// Removemos esse estado inicial do estilo inline.
fn hide_entry_animation(inline: &mut Vec<Declaration>) {
    let invisible = inline.iter().any(|d| {
        &*d.name == "opacity"
            && match d.value.first() {
                Some(Value::Number(n)) => *n < 0.05,
                Some(Value::Percent(p)) => *p < 5.0,
                _ => false,
            }
    });
    if invisible {
        inline.retain(|d| {
            !matches!(
                &*d.name,
                "opacity"
                    | "transform"
                    | "translate"
                    | "scale"
                    | "rotate"
                    | "filter"
                    | "visibility"
            )
        });
    }
}

/// Variáveis declaradas pelas regras casadas num elemento, como (ordem da
/// regra, endereço da declaração): só para comparar com as do pai.
type RawVars = Arc<Vec<(u32, usize)>>;

/// Memória da cascata para recalcular só partes do documento
/// ([`restyle`]): o escopo de variáveis de cada elemento.
#[derive(Clone, Default)]
pub struct StyleMemo {
    vars: HashMap<NodeId, Vars>,
    raw: HashMap<NodeId, RawVars>,
    /// Entradas da tabela no último cálculo completo (para compactar).
    base_len: usize,
}

/// Regras e contexto de um cálculo de estilos.
struct Cascade<'a> {
    doc: &'a Document,
    index: RuleIndex<'a>,
    keyframes: anim::KeyframeIndex<'a>,
    ctx: StyleContext,
    empty_vars: Vars,
}

/// Resultado da cascata de um elemento.
struct One {
    style: ComputedStyle,
    vars: Vars,
    /// `None`: o `style` do elemento declara variáveis (sem atalho).
    raw: Option<RawVars>,
}

/// O que um elemento herda do pai na cascata.
#[derive(Clone, Copy)]
struct Inherit<'s> {
    /// `None`: elemento raiz.
    style: Option<&'s ComputedStyle>,
    vars: Option<&'s Vars>,
    raw: Option<&'s RawVars>,
    root_font: f32,
}

impl<'a> Cascade<'a> {
    fn new(doc: &'a Document, author: &'a [Stylesheet], ctx: &StyleContext) -> Self {
        let env = MediaEnv {
            width: ctx.viewport_w,
            height: ctx.viewport_h,
            dark: ctx.dark,
        };
        let keyframes = anim::KeyframeIndex::new(author, &env);
        let mut index = RuleIndex::default();
        let mut order = 0;
        index.add_sheet(ua_sheet(), 0, &env, &mut order);
        if doc.quirks {
            index.add_sheet(quirks_sheet(), 0, &env, &mut order);
        }
        for s in author {
            index.add_sheet(s, 1, &env, &mut order);
        }
        Cascade {
            doc,
            index,
            keyframes,
            ctx: *ctx,
            empty_vars: Arc::new(VarScope::default()),
        }
    }

    /// Cascata, variáveis e herança de um elemento.
    fn one(
        &self,
        id: NodeId,
        el: &ElementData,
        from: Inherit,
        cands: &mut Vec<RuleRef<'a>>,
    ) -> One {
        let doc = self.doc;
        self.index.candidates(el, cands);
        // (origem, camada, especificidade, ordem, declaração)
        let mut matched: Vec<(u8, u32, u32, u32, &Declaration)> = Vec::with_capacity(16);
        // Variáveis declaradas pelas regras casadas, como (ordem, endereço).
        let mut raw_vars: Vec<(u32, usize)> = Vec::new();
        for r in cands.iter() {
            if matches_selector(doc, r.sel, id) {
                for d in &r.rule.declarations {
                    matched.push((r.origin, r.rule.layer, r.sel.specificity, r.order, d));
                    if d.name.starts_with("--") {
                        raw_vars.push((r.order, d as *const Declaration as usize));
                    }
                }
            }
        }
        let hints = presentational_hints(el);
        for d in &hints {
            matched.push((1, 0, 0, 0, d));
        }
        let mut inline = el.attr("style").map(parse_declarations).unwrap_or_default();
        hide_entry_animation(&mut inline);
        for d in &inline {
            matched.push((1, UNLAYERED, u32::MAX, u32::MAX, d));
        }
        // Cascata: !important inverte a precedência de origem e de camada.
        matched.sort_by_key(|&(o, layer, s, ord, d)| {
            if d.important {
                (true, u8::MAX - o, u32::MAX - layer, s, ord)
            } else {
                (false, o, layer, s, ord)
            }
        });

        // Propriedades personalizadas: herdadas, copiadas só quando o elemento declara alguma.
        let parent_vars = from.vars.unwrap_or(&self.empty_vars);
        // O Tailwind declara dezenas de `--tw-*` em todo elemento (`*`), quase
        // sempre com os mesmos valores do pai. Caminho rápido: as mesmas
        // declarações de variáveis que o pai casou dão o mesmo escopo.
        let local_vars = hints
            .iter()
            .chain(&inline)
            .any(|d| d.name.starts_with("--"));
        let same = !local_vars && from.raw.is_some_and(|pr| **pr == raw_vars);
        let vars = if same {
            parent_vars.clone()
        } else {
            // Só as que mudam entram no escopo do elemento; sem nenhuma, o
            // escopo do pai é reaproveitado.
            let mut own: Vec<&Declaration> = Vec::new();
            let mut seen: HashMap<&str, ()> = HashMap::new();
            for (_, _, _, _, d) in matched.iter().rev() {
                if d.name.starts_with("--") && seen.insert(&d.name, ()).is_none() {
                    own.push(d);
                }
            }
            own.retain(|d| parent_vars.get(&d.name) != Some(&d.value));
            if own.is_empty() {
                parent_vars.clone()
            } else {
                VarScope::child(parent_vars, &own)
            }
        };
        let raw = if local_vars {
            None
        } else if same {
            from.raw.cloned()
        } else {
            Some(Arc::new(raw_vars))
        };

        let parent_style = from.style;
        let mut s = match parent_style {
            Some(p) => ComputedStyle::inherit_from(p),
            None => ComputedStyle::initial(),
        };
        let mut c = LenCtx {
            font_size: s.font_size,
            root_font: from.root_font,
            vw: self.ctx.viewport_w,
            vh: self.ctx.viewport_h,
        };
        // Passo 1: tamanho da fonte (outras unidades `em` dependem dele).
        for pass in 0..2 {
            for (_, _, _, _, d) in &matched {
                let is_font = matches!(&*d.name, "font-size" | "font");
                if (pass == 0) != is_font || d.name.starts_with("--") {
                    continue;
                }
                let resolved;
                let vals: &[Value] = if has_var(&d.value) {
                    match substitute(&d.value, &vars, 0) {
                        Some(v) => {
                            resolved = v;
                            &resolved
                        }
                        None => continue,
                    }
                } else {
                    &d.value
                };
                if !anim::apply(&mut s, &d.name, vals, parent_style) {
                    apply_keyword_or_value(&mut s, &d.name, vals, &c, parent_style);
                }
            }
            c.font_size = s.font_size;
        }
        if parent_style.is_none() {
            s.display = if s.display == Display::None {
                Display::None
            } else {
                Display::Block
            };
        }
        s.finalize();
        if s.animation.is_some() {
            let resolve = |v: &[Value]| {
                if has_var(v) {
                    substitute(v, &vars, 0)
                } else {
                    Some(v.to_vec())
                }
            };
            self.keyframes.bind(&mut s, &resolve, &c, parent_style);
        }
        One {
            style: s,
            vars,
            raw,
        }
    }
}

/// Mesmo escopo de variáveis (sem comparar a cadeia toda: o pai tem de ser
/// o mesmo objeto).
fn same_scope(a: &Vars, b: &Vars) -> bool {
    Arc::ptr_eq(a, b)
        || (a.depth == b.depth
            && match (&a.parent, &b.parent) {
                (Some(x), Some(y)) => Arc::ptr_eq(x, y),
                (None, None) => true,
                _ => false,
            }
            && a.own == b.own)
}

/// Calcula os estilos de todos os elementos do documento.
pub fn compute_styles(doc: &Document, author: &[Stylesheet], ctx: &StyleContext) -> Styles {
    compute_styles_memo(doc, author, ctx).0
}

/// Como [`compute_styles`], guardando o que [`restyle`] precisa para
/// recalcular só partes do documento depois.
pub fn compute_styles_memo(
    doc: &Document,
    author: &[Stylesheet],
    ctx: &StyleContext,
) -> (Styles, StyleMemo) {
    let cascade = Cascade::new(doc, author, ctx);
    let mut styles = Styles {
        map: vec![u32::MAX; doc.len()],
        table: Vec::new(),
    };
    let mut memo = StyleMemo::default();
    let mut root_font = 16.0f32;
    let mut cands = Vec::new();

    for id in doc.descendants(NodeId::ROOT) {
        let Some(el) = doc.element(id) else { continue };
        let parent = parent_element(doc, id);
        let parent_style = parent.and_then(|p| styles.get(p)).cloned();

        // Elementos dentro de `display: none` não precisam de estilo.
        if parent_style
            .as_ref()
            .is_some_and(|p| p.display == Display::None)
        {
            styles.map[id.index()] = styles.map[parent.unwrap().index()];
            continue;
        }

        let from = Inherit {
            style: parent_style.as_ref(),
            vars: parent.and_then(|p| memo.vars.get(&p)),
            raw: parent.and_then(|p| memo.raw.get(&p)),
            root_font,
        };
        let one = cascade.one(id, el, from, &mut cands);
        if parent.is_none() {
            root_font = one.style.font_size;
        }
        if !one.vars.is_empty() {
            memo.vars.insert(id, one.vars);
        }
        if let Some(r) = one.raw {
            memo.raw.insert(id, r);
        }
        let s = one.style;

        // Compartilha a entrada com o irmão anterior quando o estilo é idêntico.
        let shared = doc
            .prev_element_sibling(id)
            .map(|p| styles.map[p.index()])
            .filter(|&i| i != u32::MAX && styles.table[i as usize] == s);
        styles.map[id.index()] = match shared {
            Some(i) => i,
            None => {
                styles.table.push(s);
                (styles.table.len() - 1) as u32
            }
        };
    }
    memo.base_len = styles.table.len();
    (styles, memo)
}

/// Recalcula os estilos de `forced` e de quem depende deles (descendentes de
/// quem mudou de estilo ou de variáveis), reaproveitando o resto. Devolve os
/// elementos cujo estilo mudou, em ordem de documento, com o estilo antigo.
///
/// As folhas e o contexto devem ser os do cálculo que gerou `styles` e
/// `memo` (outra janela ou outras folhas pedem [`compute_styles_memo`]).
/// Nós novos no documento entram se estiverem em `forced` (ou abaixo de um
/// elemento que mudou).
pub fn restyle(
    doc: &Document,
    author: &[Stylesheet],
    ctx: &StyleContext,
    styles: &mut Styles,
    memo: &mut StyleMemo,
    forced: &[NodeId],
) -> Vec<(NodeId, ComputedStyle)> {
    let mut changed = Vec::new();
    if forced.is_empty() {
        return changed;
    }
    let n = doc.len();
    if styles.map.len() < n {
        styles.map.resize(n, u32::MAX);
    }
    let mut force = vec![false; n];
    for f in forced {
        if let Some(x) = force.get_mut(f.index()) {
            *x = true;
        }
    }
    // Mudou estilo, variáveis ou declarações de variáveis: os filhos são
    // recalculados.
    let mut dirty = vec![false; n];
    let cascade = Cascade::new(doc, author, ctx);
    let root = doc
        .children(NodeId::ROOT)
        .find(|&c| doc.element(c).is_some());
    let root_font = root
        .and_then(|r| styles.get(r))
        .map_or(16.0, |s| s.font_size);
    let mut cands = Vec::new();
    for id in doc.descendants(NodeId::ROOT) {
        let Some(el) = doc.element(id) else { continue };
        let parent = parent_element(doc, id);
        if !force[id.index()] && !parent.is_some_and(|p| dirty[p.index()]) {
            continue;
        }
        let old_idx = styles.map[id.index()];
        let old = (old_idx != u32::MAX).then(|| styles.table[old_idx as usize].clone());
        let parent_style = parent.and_then(|p| styles.get(p)).cloned();
        if let Some(p) = parent.filter(|_| {
            parent_style
                .as_ref()
                .is_some_and(|s| s.display == Display::None)
        }) {
            // Dentro de `display: none`: mesma entrada do pai.
            let pi = styles.map[p.index()];
            styles.map[id.index()] = pi;
            memo.vars.remove(&id);
            memo.raw.remove(&id);
            if old.as_ref() != Some(&styles.table[pi as usize]) {
                dirty[id.index()] = true;
                if let Some(o) = old {
                    changed.push((id, o));
                }
            }
            continue;
        }
        let from = Inherit {
            style: parent_style.as_ref(),
            vars: parent.and_then(|p| memo.vars.get(&p)),
            raw: parent.and_then(|p| memo.raw.get(&p)),
            root_font,
        };
        let one = cascade.one(id, el, from, &mut cands);
        if parent.is_none()
            && old
                .as_ref()
                .is_some_and(|o| o.font_size != one.style.font_size)
        {
            // `rem` mudou: tudo depende da raiz.
            return restyle_all(doc, author, ctx, styles, memo);
        }
        // Variáveis iguais às de antes: o escopo antigo fica (os filhos não
        // mudam por causa dele).
        let vars_same = match memo.vars.get(&id) {
            Some(o) => same_scope(o, &one.vars),
            None => one.vars.is_empty(),
        };
        if !vars_same {
            if one.vars.is_empty() {
                memo.vars.remove(&id);
            } else {
                memo.vars.insert(id, one.vars);
            }
        }
        let raw_same = memo.raw.get(&id) == one.raw.as_ref();
        if !raw_same {
            match one.raw {
                Some(r) => memo.raw.insert(id, r),
                None => memo.raw.remove(&id),
            };
        }
        let style_same = old.as_ref() == Some(&one.style);
        if !style_same {
            styles.table.push(one.style);
            styles.map[id.index()] = (styles.table.len() - 1) as u32;
            if let Some(o) = old {
                changed.push((id, o));
            }
        }
        dirty[id.index()] = !style_same || !vars_same || !raw_same;
    }
    // Cada mudança acrescenta entradas na tabela: de tempos em tempos, só
    // as usadas ficam.
    if styles.table.len() > memo.base_len * 2 + 1024 {
        styles.compact();
        memo.base_len = styles.table.len();
    }
    changed
}

/// Recalcula tudo e devolve quem mudou (com o estilo antigo).
fn restyle_all(
    doc: &Document,
    author: &[Stylesheet],
    ctx: &StyleContext,
    styles: &mut Styles,
    memo: &mut StyleMemo,
) -> Vec<(NodeId, ComputedStyle)> {
    let (new, new_memo) = compute_styles_memo(doc, author, ctx);
    let changed = doc
        .descendants(NodeId::ROOT)
        .filter(|&n| doc.element(n).is_some())
        .filter_map(|n| match (styles.get(n), new.get(n)) {
            (Some(a), Some(b)) if a != b => Some((n, a.clone())),
            _ => None,
        })
        .collect();
    *styles = new;
    *memo = new_memo;
    changed
}

fn apply_keyword_or_value(
    s: &mut ComputedStyle,
    name: &str,
    vals: &[Value],
    c: &LenCtx,
    parent: Option<&ComputedStyle>,
) {
    if let [Value::Ident(k)] = vals {
        let k = k.to_ascii_lowercase();
        if matches!(
            k.as_str(),
            "inherit" | "initial" | "unset" | "revert" | "revert-layer"
        ) {
            let initial = ComputedStyle::initial();
            let src = match (k.as_str(), parent) {
                ("inherit", Some(p)) => p,
                _ => &initial,
            };
            copy_property(s, src, name);
            return;
        }
    }
    apply::apply(s, name, vals, c);
}

fn copy_property(s: &mut ComputedStyle, src: &ComputedStyle, name: &str) {
    match name {
        "color" => s.color = src.color,
        "background-color" => s.background = src.background,
        "background" => {
            s.background = src.background;
            s.bg_layers = src.bg_layers.clone();
            s.bg_size = src.bg_size;
            s.bg_position = src.bg_position;
            s.bg_repeat = src.bg_repeat;
        }
        "background-image" => s.bg_layers = src.bg_layers.clone(),
        "background-size" => s.bg_size = src.bg_size,
        "background-position" => s.bg_position = src.bg_position,
        "background-repeat" => s.bg_repeat = src.bg_repeat,
        n if n.trim_start_matches("-webkit-").starts_with("mask") => s.mask = src.mask.clone(),
        "opacity" => s.opacity = src.opacity,
        "transform" => s.transform = src.transform.clone(),
        "transform-origin" => s.transform_origin = src.transform_origin,
        "scale" => s.scale = src.scale,
        "rotate" => s.rotate = src.rotate,
        "box-shadow" => s.box_shadow = src.box_shadow.clone(),
        "text-shadow" => s.text_shadow = src.text_shadow.clone(),
        "filter" => s.filter = src.filter.clone(),
        "backdrop-filter" | "-webkit-backdrop-filter" => {
            s.backdrop_filter = src.backdrop_filter.clone()
        }
        "translate" => s.translate = src.translate,
        "position" => s.position = src.position,
        "z-index" => s.z_index = src.z_index,
        "font-size" => s.font_size = src.font_size,
        "font-weight" => s.font_weight = src.font_weight,
        "font-style" => s.italic = src.italic,
        "font-family" => {
            s.mono = src.mono;
            s.families = src.families;
        }
        "line-height" => s.line_height = src.line_height,
        "text-align" => s.text_align = src.text_align,
        "display" => s.display = src.display,
        "visibility" => s.visible = src.visible,
        "white-space" => s.white_space = src.white_space,
        "letter-spacing" => s.letter_spacing = src.letter_spacing,
        "font-feature-settings" => {
            s.font_variants.settings = src.font_variants.settings;
            s.font_variants.settings_extra = src.font_variants.settings_extra;
        }
        "font-variant" => {
            s.font_variants.ligatures = src.font_variants.ligatures;
            s.font_variants.numeric = src.font_variants.numeric;
            s.font_variants.caps = src.font_variants.caps;
        }
        "font-variant-ligatures" => s.font_variants.ligatures = src.font_variants.ligatures,
        "font-variant-numeric" => s.font_variants.numeric = src.font_variants.numeric,
        "font-variant-caps" => s.font_variants.caps = src.font_variants.caps,
        "font-kerning" => s.font_variants.kerning = src.font_variants.kerning,
        "font-variation-settings" => s.font_variants.variations = src.font_variants.variations,
        "font-optical-sizing"
        | "font-synthesis"
        | "font-synthesis-weight"
        | "font-synthesis-style" => {
            use rush_gfx::FontFeatures as F;
            let mask = match name {
                "font-optical-sizing" => F::NO_OPTICAL_SIZING,
                "font-synthesis-weight" => F::NO_SYNTH_WEIGHT,
                "font-synthesis-style" => F::NO_SYNTH_STYLE,
                _ => F::NO_SYNTH_WEIGHT | F::NO_SYNTH_STYLE,
            };
            let v = &mut s.font_variants.flags;
            *v = (*v & !mask) | (src.font_variants.flags & mask);
        }
        "text-wrap" | "text-wrap-mode" | "text-wrap-style" => {
            s.white_space = src.white_space;
            s.text_balance = src.text_balance;
        }
        "border-radius" => s.radius = src.radius,
        "float" => s.float = src.float,
        "clear" => s.clear = src.clear,
        "isolation" => s.isolate = src.isolate,
        "mix-blend-mode" => s.blend = src.blend,
        "margin" => s.margin = src.margin,
        "padding" => s.padding = src.padding,
        "border" => {
            s.border_width = src.border_width;
            s.border_style = src.border_style;
            s.border_color = src.border_color;
        }
        "width" => s.width = src.width,
        "height" => s.height = src.height,
        "max-width" => s.max_width = src.max_width,
        "text-decoration" => s.decoration = src.decoration,
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rush_gfx::Color;

    const CTX: StyleContext = StyleContext {
        viewport_w: 1000.0,
        viewport_h: 800.0,
        dark: false,
    };

    fn styles_for(html: &str, css: &str) -> (Document, Styles) {
        let doc = rush_html::parse(html);
        let sheets = vec![parse_stylesheet(css)];
        let st = compute_styles(&doc, &sheets, &CTX);
        (doc, st)
    }

    fn by_id(doc: &Document, id: &str) -> NodeId {
        doc.descendants(NodeId::ROOT)
            .find(|&n| doc.element(n).and_then(|e| e.id()) == Some(id))
            .unwrap()
    }

    #[test]
    fn cascade_specificity_and_inheritance() {
        let (doc, st) = styles_for(
            r#"<div id=a class=x><p id=b>t</p><span id=c style="color: blue">s</span></div>"#,
            "div { color: red; font-size: 20px } .x { color: green } p { margin: 1em 0 }",
        );
        let a = st.get(by_id(&doc, "a")).unwrap();
        assert_eq!(a.color, Color::rgb(0, 128, 0), "classe vence tag");
        let b = st.get(by_id(&doc, "b")).unwrap();
        assert_eq!(b.color, a.color, "cor é herdada");
        assert_eq!(b.margin[TOP], Len::Px(20.0), "em usa o tamanho herdado");
        assert_eq!(b.display, Display::Block);
        let c = st.get(by_id(&doc, "c")).unwrap();
        assert_eq!(c.color, Color::rgb(0, 0, 255), "estilo inline vence");
        assert_eq!(c.display, Display::Inline);
    }

    #[test]
    fn important_and_combinators() {
        let (doc, st) = styles_for(
            r#"<ul><li id=one>1</li><li id=two>2</li></ul>"#,
            "ul > li + li { color: red !important } #two { color: blue } li:first-child { font-weight: bold }",
        );
        assert_eq!(
            st.get(by_id(&doc, "two")).unwrap().color,
            Color::rgb(255, 0, 0)
        );
        assert_eq!(st.get(by_id(&doc, "one")).unwrap().font_weight, 700);
    }

    #[test]
    fn custom_properties() {
        let (doc, st) = styles_for(
            r#"<div id=a><p id=b>x</p></div>"#,
            ":root { --brand: #00ff00; --pad: 4px } #a { --pad: 10px } p { color: var(--brand); padding: var(--pad) var(--nada, 2px) }",
        );
        let b = st.get(by_id(&doc, "b")).unwrap();
        assert_eq!(b.color, Color::rgb(0, 255, 0));
        assert_eq!(
            b.padding,
            [Len::Px(10.0), Len::Px(2.0), Len::Px(10.0), Len::Px(2.0)]
        );
    }

    #[test]
    fn tailwind_v4_initial_vars_fall_back() {
        let (doc, st) = styles_for(
            r#"<div id=a></div><div id=b class=blur></div>"#,
            "@layer properties { * { --tw-blur: initial; --tw-sepia: initial } }
             .blur { --tw-blur: blur(var(--blur-sm)) } :root { --blur-sm: 8px }
             div { filter: var(--tw-blur,) var(--tw-sepia,) }",
        );
        assert!(st.get(by_id(&doc, "a")).unwrap().filter.is_none());
        let b = st.get(by_id(&doc, "b")).unwrap();
        assert_eq!(b.filter.as_deref(), Some(&[Filter::Blur(8.0)][..]));
    }

    #[test]
    fn media_queries_follow_viewport() {
        let (doc, st) = styles_for(
            r#"<p id=a>x</p>"#,
            "p { color: red } @media (max-width: 600px) { p { color: blue } }",
        );
        assert_eq!(
            st.get(by_id(&doc, "a")).unwrap().color,
            Color::rgb(255, 0, 0)
        );
    }

    #[test]
    fn hidden_and_presentational() {
        let (doc, st) = styles_for(
            r##"<td id=t bgcolor="#ff0000" align=center>x</td><div hidden id=h></div>"##,
            "",
        );
        let t = st.get(by_id(&doc, "t")).unwrap();
        assert_eq!(t.background, Color::rgb(255, 0, 0));
        assert_eq!(t.text_align, TextAlign::BlockCenter);
        assert_eq!(st.get(by_id(&doc, "h")).unwrap().display, Display::None);
    }
}
