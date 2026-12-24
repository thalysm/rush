//! `document.write` enquanto a página carrega: o HTML entra logo depois do
//! script que o escreve, na ordem, e pode vir em pedaços (uma tabela aberta
//! numa chamada e fechada noutra).
//!
//! O analisador não é incremental: o texto ainda aberto é refeito a cada
//! chamada e só o que apareceu a mais entra na página. O que já estava lá
//! continua sendo o mesmo nó, com os ouvintes e as mudanças do script.

use std::collections::HashMap;

use rush_dom::{Document, NodeData, NodeId};
use rush_js::{Runtime, Value};

use crate::dom;
use crate::nodes;
use crate::state::{with, State};

/// Marca o fim do que foi escrito; onde ela cai diz o que ficou aberto.
const END: &str = "\u{1}rush\u{1}";

/// O que os scripts em execução escreveram.
#[derive(Default)]
pub(crate) struct Writes {
    /// Por script (`None`: fora de um script).
    spots: HashMap<Option<NodeId>, Spot>,
    /// Último nó posto no começo do `<body>` por scripts do `<head>`.
    from_head: Option<NodeId>,
}

#[derive(Clone)]
struct Spot {
    parent: NodeId,
    before: Option<NodeId>,
    /// Texto que ainda não fechou.
    text: String,
    /// Os nós de fora desse texto, já na página.
    tops: Vec<NodeId>,
    /// Elementos abertos, de fora para dentro, e quantos filhos cada um
    /// já tinha na análise.
    open: Vec<(NodeId, usize)>,
}

/// Elementos que ficam no `<head>` quando um script de lá os escreve.
fn stays_in_head(doc: &Document, n: NodeId) -> bool {
    match doc.data(n) {
        NodeData::Element(e) => matches!(
            &*e.tag,
            "base" | "link" | "meta" | "noscript" | "script" | "style" | "template" | "title"
        ),
        NodeData::Text(t) => t.trim().is_empty(),
        _ => true,
    }
}

fn spot_for(s: &State, script: Option<NodeId>) -> Option<Spot> {
    let (parent, before) = script
        .and_then(|c| s.doc.parent(c).map(|p| (p, s.doc.next_sibling(c))))
        .or_else(|| s.doc.body().map(|b| (b, None)))?;
    Some(Spot {
        parent,
        before,
        text: String::new(),
        tops: Vec::new(),
        open: Vec::new(),
    })
}

/// Scripts externos assíncronos não escrevem no documento (HTML § 8.4.3).
fn ignored(s: &State, script: Option<NodeId>) -> bool {
    script.and_then(|c| s.doc.element(c)).is_some_and(|e| {
        e.attr("src").is_some() && (e.attr("async").is_some() || e.attr("defer").is_some())
    })
}

pub(crate) fn doc_write(rt: &mut Runtime, _: Value, args: &[Value]) -> Result<Value, Value> {
    let mut html = String::new();
    for &a in args {
        html.push_str(&dom::to_str(rt, a)?);
    }
    let (script, spot) = with(|s| {
        let c = s.current_script;
        if ignored(s, c) {
            return (c, None);
        }
        let old = s.writes.spots.remove(&c);
        // O lugar pode ter saído da página desde a última chamada.
        let old = old.filter(|o| {
            s.doc.is_connected(o.parent)
                && o.before.map_or(true, |b| s.doc.parent(b) == Some(o.parent))
        });
        (c, old.or_else(|| spot_for(s, c)))
    });
    if let Some(mut spot) = spot {
        spot.text.push_str(&html);
        let old = with(|s| std::mem::replace(&mut s.writing, true));
        let r = advance(rt, script, &mut spot, false);
        with(|s| s.writing = old);
        with(|s| s.writes.spots.insert(script, spot));
        r?;
    }
    nodes::flush_reactions(rt);
    Ok(Value::Undefined)
}

/// O script terminou: o que ficou pela metade entra como está.
pub(crate) fn finish(rt: &mut Runtime, script: NodeId) {
    let Some(mut spot) = with(|s| s.writes.spots.remove(&Some(script))) else {
        return;
    };
    if !spot.text.is_empty() && spot.open.is_empty() && spot.tops.is_empty() {
        let old = with(|s| std::mem::replace(&mut s.writing, true));
        let _ = advance(rt, Some(script), &mut spot, true);
        with(|s| s.writing = old);
        nodes::flush_reactions(rt);
    }
}

/// Põe na página o que `spot.text` tem de novo.
fn advance(
    rt: &mut Runtime,
    script: Option<NodeId>,
    spot: &mut Spot,
    last: bool,
) -> Result<(), Value> {
    let marked = format!("{}<!--{END}-->", spot.text);
    let mut tops = nodes::parse_in(&marked, spot.parent, true);
    let path = with(|s| {
        let end = tops.iter().rev().find_map(|&t| find_end(&s.doc, t))?;
        let mut path = Vec::new();
        let mut cur = s.doc.parent(end);
        while let Some(p) = cur.filter(|&p| s.doc.element(p).is_some()) {
            path.push(p);
            cur = s.doc.parent(p);
        }
        path.reverse();
        s.doc.detach(end);
        tops.retain(|&t| t != end);
        Some(path)
    });
    let path = match path {
        Some(p) => p,
        // No meio de uma tag ou de um `<script>`: espera o resto.
        None if !last => return Ok(()),
        None => {
            tops = nodes::parse_in(&spot.text, spot.parent, true);
            Vec::new()
        }
    };
    let counts = with(|s| {
        let count = |&p: &NodeId| (p, s.doc.children(p).count());
        path.iter().map(count).collect::<Vec<_>>()
    });
    let fresh = with(|s| match_open(s, spot, &tops));
    match fresh {
        Some((live, moves)) => {
            // Os abertos que já estavam na página continuam valendo.
            spot.open = counts
                .iter()
                .enumerate()
                .map(|(i, &(p, n))| {
                    let same = live.get(i).filter(|l| l.0 == p);
                    (same.map_or(p, |l| l.1), n)
                })
                .collect();
            let had = spot.tops.len();
            let more = tops.split_off(had.min(tops.len()));
            spot.tops.extend(&more);
            for (parent, node) in moves {
                with(|s| s.doc.detach(node));
                dom::insert(rt, parent, node, None)?;
            }
            for n in more {
                put_top(rt, script, spot, n)?;
            }
        }
        None => {
            for n in std::mem::take(&mut spot.tops) {
                dom::remove(rt, n);
            }
            spot.tops.clone_from(&tops);
            spot.open = counts;
            for n in tops {
                put_top(rt, script, spot, n)?;
            }
        }
    }
    if spot.open.is_empty() {
        spot.text.clear();
        spot.tops.clear();
    }
    Ok(())
}

/// A marca do fim dentro de `n`, pela ponta direita da árvore.
fn find_end(doc: &Document, n: NodeId) -> Option<NodeId> {
    match doc.data(n) {
        NodeData::Comment(c) => (&**c == END).then_some(n),
        NodeData::Element(_) => {
            let kids: Vec<NodeId> = doc.children(n).collect();
            kids.into_iter().rev().find_map(|c| find_end(doc, c))
        }
        _ => None,
    }
}

/// `(nó da análise, nó da página)` e os `(pai na página, nó novo)`.
type Match = (Vec<(NodeId, NodeId)>, Vec<(NodeId, NodeId)>);

/// Casa a análise nova com os elementos que estavam abertos. `None`: ela
/// mudou o que já existia (texto solto dentro de uma tabela, por exemplo).
fn match_open(s: &mut State, spot: &Spot, tops: &[NodeId]) -> Option<Match> {
    let (mut live, mut levels) = (Vec::new(), Vec::new());
    let mut texts = Vec::new();
    let mut level: Vec<NodeId> = tops.to_vec();
    let mut had = spot.tops.len();
    for &(node, count) in &spot.open {
        let twin = *level.get(had.checked_sub(1)?)?;
        if s.doc.tag(twin)? != s.doc.tag(node)? || !s.doc.is_connected(node) {
            return None;
        }
        live.push((twin, node));
        level = s.doc.children(twin).collect();
        if level.len() < count {
            return None;
        }
        levels.push((node, level[count..].to_vec()));
        // Texto que continuou.
        if let Some(&l) = count.checked_sub(1).and_then(|i| level.get(i)) {
            if let (NodeData::Text(t), Some(old)) = (s.doc.data(l), s.doc.last_child(node)) {
                if matches!(s.doc.data(old), NodeData::Text(o) if t.starts_with(&**o)) {
                    texts.push((old, t.to_string()));
                }
            }
        }
        had = count;
    }
    for (n, t) in texts {
        dom::set_data(s, n, &t);
    }
    // De dentro para fora, que é a ordem do documento.
    let moves = levels
        .into_iter()
        .rev()
        .flat_map(|(p, l)| l.into_iter().map(move |n| (p, n)))
        .collect();
    Some((live, moves))
}

/// Põe um nó de fora no lugar da escrita. O que não cabe no `<head>` passa,
/// com o resto, para o começo do `<body>`.
fn put_top(
    rt: &mut Runtime,
    script: Option<NodeId>,
    spot: &mut Spot,
    n: NodeId,
) -> Result<(), Value> {
    let from_head = with(|s| {
        let written =
            script.is_some_and(|c| s.doc.parent(c).is_some_and(|p| s.doc.is_tag(p, "head")));
        if s.doc.is_tag(spot.parent, "head") && !stays_in_head(&s.doc, n) {
            if let Some(b) = s.doc.body() {
                let after = s.writes.from_head.filter(|&l| s.doc.parent(l) == Some(b));
                spot.parent = b;
                spot.before = match after {
                    Some(l) => s.doc.next_sibling(l),
                    None => s.doc.children(b).next(),
                };
            }
        }
        written && s.doc.is_tag(spot.parent, "body")
    });
    dom::insert(rt, spot.parent, n, spot.before)?;
    if from_head {
        with(|s| s.writes.from_head = Some(n));
    }
    Ok(())
}
