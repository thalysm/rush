//! As regras que casam cada elemento, para quem lê a cascata propriedade por
//! propriedade (`getComputedStyle`). O mesmo índice do cálculo de estilos
//! escolhe as candidatas; o resultado fica guardado até o documento mudar.

use super::*;

/// Folha do navegador em [`Rule::sheet`].
pub const UA: u32 = UA_SHEET;

/// Uma regra que casa o elemento, pela posição na folha.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rule {
    pub sheet: u32,
    pub rule: u32,
    /// A maior entre os seletores que casam.
    pub specificity: u32,
}

#[derive(Default)]
pub struct Matched {
    map: FxMap<NodeId, Arc<[Rule]>>,
    bloom: FxMap<NodeId, Bloom>,
    index: Option<Arc<OwnedIndex>>,
}

impl Matched {
    /// O documento ou as folhas mudaram.
    pub fn clear(&mut self) {
        *self = Matched::default();
    }

    /// Regras das folhas do documento que casam `id`, em ordem de folha e de
    /// regra. As de um shadow root ficam de fora ([`shadow_rules`]).
    pub fn rules(
        &mut self,
        doc: &Document,
        author: &[Stylesheet],
        ctx: &StyleContext,
        memo: &StyleMemo,
        id: NodeId,
    ) -> Arc<[Rule]> {
        if let Some(r) = self.map.get(&id) {
            return r.clone();
        }
        let env = MediaEnv {
            width: ctx.viewport_w,
            height: ctx.viewport_h,
            dark: ctx.dark,
        };
        let owned = self.index.get_or_insert_with(|| {
            let key = IndexKey::of(doc, author, &env);
            match memo.index.as_ref().filter(|ix| ix.key == key) {
                Some(ix) => ix.clone(),
                None => Arc::new(OwnedIndex::build(doc, author, &env)),
            }
        });
        let index = RuleIndex {
            owned: owned.clone(),
            author,
        };
        let mut out: Vec<Rule> = Vec::new();
        if let Some(el) = doc.element(id) {
            let parent = parent_element(doc, id);
            let above = parent.map_or(Bloom::default(), |p| {
                ancestor_bloom(doc, p, &mut self.bloom)
            });
            let _has = HasMemo::open();
            HOST.with(|h| h.set(None));
            index.each(el, parent.is_none(), &above, &mut |r| {
                let Some(x) = index.resolve(r) else { return };
                let fits = x.rule.container.as_ref().map_or(true, |cq| {
                    let up = doc.flat_parent(id).and_then(|p| memo.vars.get(&p));
                    container_matches(doc, id, cq, up)
                });
                if r.sheet != QUIRKS_SHEET && fits && rule_matches(doc, x.rule, x.sel, id) {
                    out.push(Rule {
                        sheet: r.sheet,
                        rule: r.rule,
                        specificity: x.sel.specificity,
                    });
                }
            });
        }
        out.sort_unstable_by_key(|r| (r.sheet, r.rule, std::cmp::Reverse(r.specificity)));
        out.dedup_by_key(|r| (r.sheet, r.rule));
        let out: Arc<[Rule]> = out.into();
        self.map.insert(id, out.clone());
        out
    }
}
