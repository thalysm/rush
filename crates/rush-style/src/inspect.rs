//! Consulta para as ferramentas de desenvolvedor: quais regras casam um
//! elemento, na ordem da cascata. Não participa do cálculo de estilos (o
//! caminho rápido continua o índice de [`crate::Cascade`]); aqui cada regra
//! é testada, o que só acontece quando alguém inspeciona um elemento.

use rush_css::{MediaEnv, Selector, StyleRule, Stylesheet};
use rush_dom::{Document, NodeId};

use crate::{container_matches, quirks_sheet, rule_matches, ua_sheet, StyleContext};

/// De onde veio uma regra casada.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleOrigin {
    /// Folha do navegador.
    UserAgent,
    /// Folha da página, pelo índice em `author`.
    Author(usize),
}

/// Uma regra que casa o elemento (pelo seletor `selector` da lista dela).
#[derive(Clone, Copy, Debug)]
pub struct MatchedRule<'a> {
    pub origin: RuleOrigin,
    pub rule: &'a StyleRule,
    /// Índice da regra em `rules` da folha (para editar a declaração).
    pub index: usize,
    pub selector: &'a Selector,
    /// Posição na cascata entre regras de mesma origem, camada e
    /// especificidade (a maior vence).
    pub order: u32,
    /// Precedência da camada (`@layer`) entre todas as folhas.
    pub layer: u32,
}

impl MatchedRule<'_> {
    /// Chave de precedência das declarações normais (a maior vence).
    pub fn key(&self) -> (u8, u32, u32, u32) {
        let o = matches!(self.origin, RuleOrigin::Author(_)) as u8;
        (o, self.layer, self.selector.specificity, self.order)
    }
}

/// Regras que casam `el` (o próprio elemento, sem pseudo-elementos), da
/// menos para a mais prioritária pelas declarações normais.
pub fn matched_rules<'a>(
    doc: &Document,
    author: &'a [Stylesheet],
    el: NodeId,
    ctx: &StyleContext,
) -> Vec<MatchedRule<'a>> {
    let env = MediaEnv {
        width: ctx.viewport_w,
        height: ctx.viewport_h,
        dark: ctx.dark,
    };
    let mut out = Vec::new();
    if doc.element(el).is_none() {
        return out;
    }
    let mut order = 0u32;
    let mut sheets: Vec<(RuleOrigin, &'a Stylesheet)> = vec![(RuleOrigin::UserAgent, ua_sheet())];
    if doc.quirks {
        sheets.push((RuleOrigin::UserAgent, quirks_sheet()));
    }
    sheets.extend(
        author
            .iter()
            .enumerate()
            .map(|(i, s)| (RuleOrigin::Author(i), s)),
    );
    let ranks = rush_css::layer_ranks(author);
    for (origin, sheet) in sheets {
        let layers = match origin {
            RuleOrigin::Author(i) => &ranks[i][..],
            RuleOrigin::UserAgent => &[],
        };
        for (index, rule) in sheet.rules.iter().enumerate() {
            if rule.media.as_ref().is_some_and(|m| !m.matches(&env)) {
                order += rule.selectors.len() as u32;
                continue;
            }
            if rule
                .container
                .as_ref()
                .is_some_and(|cq| !container_matches(doc, el, cq, None))
            {
                order += rule.selectors.len() as u32;
                continue;
            }
            // A regra entra uma vez, pelo seletor de maior especificidade
            // que casa (como a cascata faz com a lista).
            let mut best: Option<(&'a Selector, u32)> = None;
            for sel in &rule.selectors {
                order += 1;
                if rule_matches(doc, rule, sel, el)
                    && best.map_or(true, |(b, _)| sel.specificity > b.specificity)
                {
                    best = Some((sel, order));
                }
            }
            if let Some((selector, order)) = best {
                out.push(MatchedRule {
                    origin,
                    rule,
                    index,
                    selector,
                    order,
                    layer: rush_css::global_layer(layers, rule.layer),
                });
            }
        }
    }
    out.sort_by_key(MatchedRule::key);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_in_cascade_order_with_lines() {
        let doc = rush_html::parse(
            "<html><body><p id=a class='x y'>oi</p><p class=z>b</p></body></html>",
        );
        let css = "p { color: red }\n\n#a { color: blue }\n.x.y { margin: 0 }\n@media (max-width: 10px) { p { color: green } }\n.z { color: pink }";
        let sheets = vec![rush_css::parse_stylesheet(css)];
        let a = doc
            .descendants(NodeId::ROOT)
            .find(|&n| doc.element(n).is_some_and(|e| e.attr("id") == Some("a")))
            .unwrap();
        let ctx = StyleContext {
            viewport_w: 800.0,
            viewport_h: 600.0,
            dark: false,
        };
        let m = matched_rules(&doc, &sheets, a, &ctx);
        let author: Vec<_> = m
            .iter()
            .filter(|r| matches!(r.origin, RuleOrigin::Author(0)))
            .map(|r| (r.selector.to_css(), r.rule.line))
            .collect();
        assert_eq!(
            author,
            vec![
                ("p".to_string(), 1),
                (".x.y".to_string(), 4),
                ("#a".to_string(), 3)
            ]
        );
        // A folha do navegador também aparece (`p { display: block }`...).
        assert!(m.iter().any(|r| r.origin == RuleOrigin::UserAgent));
    }
}
