//! Estilos de quem está dentro de um `display: none`.
//!
//! O cálculo do documento pula essas subárvores: elas não aparecem e podem
//! ser enormes (menus, janelas modais). Quem pergunta por elas é o
//! `getComputedStyle`, e aí são calculadas aqui, sob demanda, e guardadas
//! até a próxima mudança do documento.

use super::*;

/// A partir de quantas perguntas a subárvore escondida é calculada inteira.
const WHOLE_FROM: u32 = 4;

struct Entry {
    style: Arc<ComputedStyle>,
    vars: Vars,
    raw: Option<RawVars>,
}

/// Estilos já calculados dentro de subárvores escondidas.
#[derive(Default)]
pub struct Hidden {
    map: FxMap<NodeId, Entry>,
    bloom: FxMap<NodeId, Bloom>,
    index: Option<Arc<OwnedIndex>>,
    asked: u32,
}

/// `id` está dentro de um elemento com `display: none`?
pub fn is_hidden(doc: &Document, styles: &Styles, id: NodeId) -> bool {
    let none = |p| {
        styles
            .get(p)
            .is_some_and(|s: &ComputedStyle| s.display == Display::None)
    };
    parent_element(doc, id).is_some_and(none)
}

impl Hidden {
    /// O estilo de `id`, se [`Hidden::ensure`] já o calculou.
    pub fn get(&self, id: NodeId) -> Option<&ComputedStyle> {
        self.map.get(&id).map(|e| &*e.style)
    }

    /// O documento ou as folhas mudaram.
    pub fn clear(&mut self) {
        *self = Hidden::default();
    }

    /// Calcula o estilo de `id`, que está dentro de um `display: none`.
    /// `false` se ele não está, ou se há um shadow root no caminho.
    pub fn ensure(
        &mut self,
        doc: &Document,
        author: &[Stylesheet],
        ctx: &StyleContext,
        styles: &Styles,
        memo: &mut StyleMemo,
        id: NodeId,
    ) -> bool {
        if self.map.contains_key(&id) {
            return true;
        }
        if !is_hidden(doc, styles, id) || doc.in_shadow_tree(id) {
            return false;
        }
        // Do elemento até o que esconde, que tem estilo próprio.
        let mut chain = vec![id];
        let mut top = id;
        while let Some(p) = parent_element(doc, top) {
            if doc.shadow_root(p).is_some() {
                return false;
            }
            top = p;
            if !is_hidden(doc, styles, p) {
                break;
            }
            chain.push(p);
        }
        self.asked += 1;
        let list: Vec<NodeId> = if self.asked >= WHOLE_FROM {
            doc.descendants(top).filter(|&n| n != top).collect()
        } else {
            chain.into_iter().rev().collect()
        };

        let _has = HasMemo::open();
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
        let cascade = Cascade::with_index(doc, author, ctx, owned.clone());
        let root = doc
            .children(NodeId::ROOT)
            .find(|&c| doc.element(c).is_some())
            .and_then(|r| styles.get(r));
        let root_font = root.map_or(16.0, |s| s.font_size);
        if let Some(r) = root {
            cascade.set_root_lh(r.line_height_px());
        }
        let mut cands = Vec::new();
        for n in list {
            let (Some(el), Some(p)) = (doc.element(n), parent_element(doc, n)) else {
                continue;
            };
            if self.map.contains_key(&n) || doc.shadow_root(p).is_some() {
                continue;
            }
            let outside = outside_of(doc, ctx, memo, n);
            let from = if p == top {
                Inherit {
                    style: styles.get(p),
                    vars: memo.vars.get(&p),
                    raw: memo.raw.get(&p),
                    root_font,
                }
            } else {
                let Some(e) = self.map.get(&p) else { continue };
                Inherit {
                    style: Some(&e.style),
                    vars: Some(&e.vars),
                    raw: e.raw.as_ref(),
                    root_font,
                }
            };
            let above = ancestor_bloom(doc, p, &mut self.bloom);
            let one = cascade.one(n, el, from, above, &mut cands, &outside);
            self.map.insert(
                n,
                Entry {
                    style: Arc::new(one.style),
                    vars: one.vars,
                    raw: one.raw,
                },
            );
        }
        self.map.contains_key(&id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_elements_get_the_style_they_would_have() {
        let html = "<div id=a class=m><p class=x>1<b id=b>2</b></p><ul><li id=c>3</li></ul></div>";
        let css = |d: &str| {
            format!(
                ".m{{--c:#123456;color:red;font-size:20px;display:{d}}} .x{{color:var(--c)}} \
                 .m .x b{{font-size:2em;display:flex}} li{{margin:0 1em}}"
            )
        };
        let ctx = StyleContext {
            viewport_w: 800.0,
            viewport_h: 600.0,
            dark: false,
        };
        let doc = rush_html::parse(html);
        let of = |n: &str| {
            doc.descendants(NodeId::ROOT)
                .find(|&i| doc.element(i).is_some_and(|e| e.attr("id") == Some(n)))
                .unwrap()
        };
        let shown = [rush_css::parse_stylesheet(&css("block"))];
        let hidden = [rush_css::parse_stylesheet(&css("none"))];
        let want = compute_styles(&doc, &shown, &ctx);
        let (styles, mut memo) = compute_styles_memo(&doc, &hidden, &ctx);
        // Um por um e, depois de algumas perguntas, a subárvore toda.
        for asked in [0, WHOLE_FROM] {
            let mut h = Hidden {
                asked,
                ..Hidden::default()
            };
            for n in ["b", "c"] {
                assert!(h.ensure(&doc, &hidden, &ctx, &styles, &mut memo, of(n)));
                assert_eq!(h.get(of(n)), want.get(of(n)), "{n}");
            }
            assert!(!h.ensure(&doc, &hidden, &ctx, &styles, &mut memo, of("a")));
        }
    }
}
