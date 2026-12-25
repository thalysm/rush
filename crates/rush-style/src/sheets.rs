//! O que muda quando as folhas de estilo da página mudam.
//!
//! Scripts acrescentam folhas o tempo todo: um `<style>` por componente, um
//! `insertRule` por classe gerada. Refazer a cascata do documento inteiro a
//! cada uma custa dezenas de milissegundos numa página grande, e quase
//! sempre as regras novas só alcançam meia dúzia de elementos. Aqui as folhas
//! de antes são comparadas com as de agora, regra a regra, e sai quem as
//! regras que entraram ou saíram podem alcançar.

use std::sync::Arc;

use rush_css::{
    Combinator, Keyframes, MediaEnv, PropertyRule, Selector, StyleRule, Stylesheet, Value,
};
use rush_dom::{Document, NodeId};

use crate::invalidation::{needs_of, Present, Targets};
use crate::StyleContext;

/// As folhas de um cálculo de estilos, para comparar com as do seguinte.
#[derive(Clone, Debug, Default)]
pub struct SheetSet(Vec<Kept>);

#[derive(Clone, Debug)]
struct Kept {
    rules: Arc<Vec<StyleRule>>,
    layers: Vec<Box<str>>,
    keyframes: Vec<Keyframes>,
    properties: Vec<PropertyRule>,
    user: bool,
}

/// O que mudou entre dois conjuntos de folhas.
#[derive(Debug, Default)]
pub struct SheetChange {
    /// Elementos que precisam de estilo novo.
    pub forced: Vec<NodeId>,
    /// As regras que entraram.
    pub added: Vec<Stylesheet>,
    /// Alguma regra saiu.
    pub removed: bool,
}

impl SheetSet {
    pub fn of(sheets: &[Stylesheet]) -> SheetSet {
        let keep = |s: &Stylesheet| Kept {
            rules: s.rules.clone(),
            layers: s.layers.clone(),
            keyframes: s.keyframes.clone(),
            properties: s.properties.clone(),
            user: s.user,
        };
        SheetSet(sheets.iter().map(keep).collect())
    }

    /// São as mesmas folhas?
    pub fn same(&self, sheets: &[Stylesheet]) -> bool {
        self.0.len() == sheets.len()
            && self
                .0
                .iter()
                .zip(sheets)
                .all(|(k, s)| Arc::ptr_eq(&k.rules, &s.rules))
    }

    /// Compara com as folhas de agora. `None`: a mudança mexe com a cascata
    /// toda (camadas, `@property`, `@container`), melhor refazê-la.
    pub fn diff(
        &self,
        doc: &Document,
        sheets: &[Stylesheet],
        ctx: &StyleContext,
    ) -> Option<SheetChange> {
        // No modo de compatibilidade, classes e ids casam sem ligar para
        // maiúsculas, e os conjuntos daqui não.
        if doc.quirks {
            return None;
        }
        let filled = |l: &&Vec<Box<str>>| !l.is_empty();
        let layers = self.0.iter().map(|s| &s.layers).filter(filled);
        if !layers.eq(sheets.iter().map(|s| &s.layers).filter(filled)) {
            return None;
        }
        let props = self.0.iter().flat_map(|s| &s.properties);
        if !props.eq(sheets.iter().flat_map(|s| &s.properties)) {
            return None;
        }
        let mut d = Diff {
            env: MediaEnv {
                width: ctx.viewport_w,
                height: ctx.viewport_h,
                dark: ctx.dark,
            },
            doc,
            here: Present::default(),
            to: Targets::default(),
            near: Vec::new(),
            whole: false,
            out: SheetChange::default(),
        };
        // As que ficaram, na mesma ordem; entre elas, as que saíram e as que
        // entraram.
        let mut old = 0;
        let mut new = 0;
        for (j, s) in sheets.iter().enumerate() {
            let same = |k: &Kept| Arc::ptr_eq(&k.rules, &s.rules) && k.user == s.user;
            if let Some(i) = self.0[old..].iter().position(same) {
                d.gap(&self.0[old..old + i], &sheets[new..j]);
                old += i + 1;
                new = j + 1;
            }
        }
        d.gap(&self.0[old..], &sheets[new..]);
        let mut forced = d.keyframes(&self.0, sheets)?;
        if d.whole {
            return None;
        }
        if !d.to.is_empty() || !d.near.is_empty() {
            for n in doc.descendants(NodeId::ROOT) {
                if doc.element(n).is_none() {
                    continue;
                }
                if d.to.hit(doc, n) {
                    forced.push(n);
                }
                for (comb, near) in &d.near {
                    if near.hit(doc, n) {
                        reach_from(doc, n, *comb, &mut forced);
                    }
                }
            }
            forced.sort_unstable();
            forced.dedup();
        }
        d.out.forced = forced;
        if crate::debug_style() {
            let rules = |l: &[Stylesheet]| l.iter().map(|s| s.rules.len()).sum::<usize>();
            eprintln!(
                "[estilo] folhas mudaram: {} regras novas, saiu alguma: {}, alcançam {} nós por {:?} {:?}",
                rules(&d.out.added),
                d.out.removed,
                d.out.forced.len(),
                d.to,
                d.near
            );
        }
        Some(d.out)
    }
}

struct Diff<'a> {
    env: MediaEnv,
    doc: &'a Document,
    here: Present,
    to: Targets,
    /// Regras de sujeito qualquer: quem está assim ligado a um destes.
    near: Vec<(Combinator, Targets)>,
    /// Uma regra que mudou não tem alcance conhecido.
    whole: bool,
    out: SheetChange,
}

impl Diff<'_> {
    /// Entre duas folhas que ficaram, `old` deu lugar a `new`. Uma folha que
    /// só ganhou regras (`insertRule`) é outra folha com o mesmo começo.
    fn gap(&mut self, old: &[Kept], new: &[Stylesheet]) {
        for i in 0..old.len().max(new.len()) {
            match (old.get(i), new.get(i)) {
                (Some(a), Some(b)) if a.user == b.user && a.layers == b.layers => {
                    let (x, y) = (&a.rules[..], &b.rules[..]);
                    let pairs = x.iter().zip(y);
                    let head = pairs.take_while(|(p, q)| same_rule(p, q)).count();
                    let (x, y) = (&x[head..], &y[head..]);
                    let pairs = x.iter().rev().zip(y.iter().rev());
                    let tail = pairs.take_while(|(p, q)| same_rule(p, q)).count();
                    self.gone(&x[..x.len() - tail]);
                    self.came(b, head..b.rules.len() - tail);
                }
                (a, b) => {
                    if let Some(a) = a {
                        self.gone(&a.rules);
                    }
                    if let Some(b) = b {
                        self.came(b, 0..b.rules.len());
                    }
                }
            }
        }
    }

    fn gone(&mut self, rules: &[StyleRule]) {
        self.out.removed |= !rules.is_empty();
        self.reach(rules);
    }

    fn came(&mut self, s: &Stylesheet, at: std::ops::Range<usize>) {
        if at.is_empty() {
            return;
        }
        self.reach(&s.rules[at.clone()]);
        let rules = if at.len() == s.rules.len() {
            s.rules.clone()
        } else {
            Arc::new(s.rules[at].to_vec())
        };
        self.out.added.push(Stylesheet {
            rules,
            user: s.user,
            ..Stylesheet::default()
        });
    }

    fn reach(&mut self, rules: &[StyleRule]) {
        for r in rules {
            self.whole |= r.container.is_some();
            if r.media.as_ref().map_or(true, |m| m.matches(&self.env)) {
                r.selectors.iter().for_each(|s| self.subject(s));
            }
        }
    }

    fn subject(&mut self, sel: &Selector) {
        if crate::never_applies(sel) {
            return;
        }
        if needs_of(sel).iter().all(|n| self.here.has(self.doc, n)) {
            let to = Targets::of(sel.subject());
            // `.barra > *`: o sujeito serve a qualquer um, o vizinho não.
            if let (true, [.., near, _], Some(&comb)) =
                (to.is_any(), &sel.compounds[..], sel.combinators.last())
            {
                let near = Targets::of(near);
                if !near.is_any() {
                    match self.near.iter_mut().find(|(c, _)| *c == comb) {
                        Some((_, t)) => t.merge(&near),
                        None => self.near.push((comb, near)),
                    }
                    return;
                }
            }
            self.to.merge(&to);
        }
    }

    /// `@keyframes` que mudaram: quem os cita precisa de estilo novo, porque
    /// o estilo guarda os quadros já resolvidos.
    fn keyframes(&mut self, old: &[Kept], new: &[Stylesheet]) -> Option<Vec<NodeId>> {
        let a: Vec<&Keyframes> = old.iter().flat_map(|s| &s.keyframes).collect();
        let b: Vec<&Keyframes> = new.iter().flat_map(|s| &s.keyframes).collect();
        let head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
        let (a, b) = (&a[head..], &b[head..]);
        let pairs = a.iter().rev().zip(b.iter().rev());
        let tail = pairs.take_while(|(x, y)| x == y).count();
        let (a, b) = (&a[..a.len() - tail], &b[..b.len() - tail]);
        let names: Vec<&str> = a.iter().chain(b).map(|k| &*k.name).collect();
        if names.is_empty() {
            return Some(Vec::new());
        }
        if self.doc.has_shadows() {
            return None;
        }
        for r in new.iter().flat_map(|s| s.rules.iter()) {
            for d in &r.declarations {
                let var = d.name.starts_with("--");
                if (var || d.name.contains("animation")) && mentions(&d.value, &names) {
                    if var {
                        return None;
                    }
                    r.selectors.iter().for_each(|s| self.subject(s));
                }
            }
        }
        let mut out = Vec::new();
        for n in self.doc.descendants(NodeId::ROOT) {
            let Some(css) = self.doc.element(n).and_then(|e| e.attr("style")) else {
                continue;
            };
            if names.iter().any(|k| css.contains(k)) {
                if css.contains("--") {
                    return None;
                }
                out.push(n);
            }
        }
        Some(out)
    }
}

/// Quem está ligado a `n` por `comb`.
fn reach_from(doc: &Document, n: NodeId, comb: Combinator, out: &mut Vec<NodeId>) {
    match comb {
        Combinator::Child => out.extend(doc.element_children(n)),
        Combinator::Descendant => out.extend(doc.descendants(n)),
        Combinator::NextSibling => out.extend(doc.next_element_sibling(n)),
        Combinator::SubsequentSibling => {
            let mut cur = doc.next_element_sibling(n);
            while let Some(x) = cur {
                out.push(x);
                cur = doc.next_element_sibling(x);
            }
        }
    }
}

/// A mesma regra, ainda que em outra linha da folha.
fn same_rule(a: &StyleRule, b: &StyleRule) -> bool {
    a.selectors == b.selectors
        && a.declarations == b.declarations
        && a.media == b.media
        && a.layer == b.layer
        && a.container == b.container
        && a.scope == b.scope
        && a.starting == b.starting
}

fn mentions(vals: &[Value], names: &[&str]) -> bool {
    vals.iter().any(|v| match v {
        Value::Ident(s) | Value::Str(s) => names.contains(&&**s),
        Value::Func(_, l) => mentions(l, names),
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sheet(css: &str) -> Stylesheet {
        rush_css::parse_stylesheet(css)
    }

    fn doc() -> Document {
        rush_html::parse(
            "<!doctype html><div class=a><p class=b></p></div><p class=c style='animation: s 1s'></p>",
        )
    }

    fn hits(before: &[Stylesheet], now: &[Stylesheet]) -> Option<(usize, usize, bool)> {
        let ctx = StyleContext {
            viewport_w: 800.0,
            viewport_h: 600.0,
            dark: false,
        };
        let c = SheetSet::of(before).diff(&doc(), now, &ctx)?;
        let added = c.added.iter().map(|s| s.rules.len()).sum();
        Some((c.forced.len(), added, c.removed))
    }

    #[test]
    fn a_new_sheet_reaches_only_its_subjects() {
        let base = sheet("p{color:red} .a{color:red}");
        let old = [base.clone()];
        assert_eq!(hits(&old, &old), Some((0, 0, false)));
        let s = sheet(".b{color:red} .x p{color:red} @media (max-width:9px){p{color:red}}");
        assert_eq!(hits(&old, &[s.clone(), base.clone()]), Some((1, 3, false)));
        assert_eq!(hits(&[base.clone(), s], &old), Some((1, 0, true)));
        // Trocar a ordem conta como sair e entrar.
        let t = sheet(".c{color:red}");
        let swapped = hits(&[base.clone(), t.clone()], &[t, base]).unwrap();
        assert!(swapped.0 >= 1 && swapped.2);
    }

    #[test]
    fn a_universal_subject_is_found_by_its_neighbor() {
        let old = [sheet("p{color:red}")];
        let with = |css: &str| hits(&old, &[old[0].clone(), sheet(css)]).unwrap().0;
        assert_eq!(with(".a > *{color:red}"), 1);
        assert_eq!(with(".a + *{color:red}"), 1);
        assert_eq!(with(".a ~ *{color:red}"), 1);
        assert_eq!(with("body *{color:red}"), 3);
        assert_eq!(with(".z > *{color:red}"), 0);
    }

    #[test]
    fn a_rule_inserted_in_a_sheet() {
        let old = [sheet("p{color:red}\n.a{color:red}")];
        let new = [sheet("p{color:red}\n.c{color:red}\n.a{color:red}")];
        assert_eq!(hits(&old, &new), Some((1, 1, false)));
        let new = [sheet("p{color:blue}\n.a{color:red}")];
        assert_eq!(hits(&old, &new), Some((2, 1, true)));
    }

    #[test]
    fn what_moves_the_whole_cascade() {
        let old = [sheet("p{color:red}")];
        for css in [
            "@layer x { p{color:red} }",
            "@property --x { syntax: '*'; inherits: false }",
            "@container (width > 1px) { p{color:red} }",
        ] {
            assert_eq!(hits(&old, &[old[0].clone(), sheet(css)]), None, "{css}");
        }
    }

    #[test]
    fn keyframes_reach_who_names_them() {
        let old = [sheet(".b{animation: k 1s} .a{color:red}")];
        let with = |css: &str| hits(&old, &[old[0].clone(), sheet(css)]);
        assert_eq!(with("@keyframes k{to{opacity:0}}"), Some((1, 0, false)));
        assert_eq!(with("@keyframes s{to{opacity:0}}"), Some((1, 0, false)));
        assert_eq!(with("@keyframes z{to{opacity:0}}"), Some((0, 0, false)));
    }
}
