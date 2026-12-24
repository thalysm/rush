//! Contêineres de consulta: quem são, o tamanho que o layout mediu e as
//! regras `@container` e unidades `cq*` que dependem deles.
//!
//! O tamanho só se sabe depois do layout. Quem diagrama mede os contêineres,
//! compara com o que a cascata usou ([`container_changes`]) e, se mudou,
//! refaz só quem está dentro deles, até parar de mudar.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};

use rush_css::{ContainerEnv, ContainerQuery, Value};
use rush_dom::{Document, NodeId};

use crate::{substitute, ComputedStyle, Display, Float, Position, Styles, Vars, VIEWPORT};

thread_local! {
    /// Contêineres medidos no último layout.
    static CONTAINERS: RefCell<Vec<ContainerBox>> = const { RefCell::new(Vec::new()) };
}

/// Alguma cascata já dependeu de um contêiner. Sem isso, ninguém mede nada.
static USED: AtomicBool = AtomicBool::new(false);

/// Um contêiner de consulta e a medida que o layout deu a ele.
#[derive(Clone, Debug, PartialEq)]
pub struct ContainerBox {
    pub node: NodeId,
    /// 0 = só o nome, 1 = `inline-size`, 2 = `size`.
    pub kind: u8,
    /// Content box (px). `None`: sem caixa que possa ser medida, e as
    /// consultas de tamanho não valem nele. A altura só conta com `size`:
    /// com `inline-size` ela depende do conteúdo.
    pub size: Option<(f32, f32)>,
    /// Tamanho da fonte dele e da raiz (`em`, `rem` nas consultas).
    pub fonts: (f32, f32),
    pub names: Vec<Box<str>>,
}

/// Informa os contêineres medidos, para os cálculos de estilo seguintes
/// nesta thread.
pub fn set_containers(list: Vec<ContainerBox>) {
    CONTAINERS.with(|c| *c.borrow_mut() = list);
}

/// Os contêineres informados por [`set_containers`].
pub fn containers() -> Vec<ContainerBox> {
    CONTAINERS.with(|c| c.borrow().clone())
}

/// A cascata depende do tamanho ou do nome de algum contêiner?
pub fn uses_containers() -> bool {
    USED.load(Ordering::Relaxed)
}

pub(crate) fn note_used() {
    USED.store(true, Ordering::Relaxed);
}

/// Um `inline` que tem caixa de bloco: flutuante, posicionado ou item de
/// flex ou de grade.
fn boxed(doc: &Document, styles: &Styles, n: NodeId, s: &ComputedStyle) -> bool {
    let holder = doc.flat_parent(n).and_then(|p| styles.get(p));
    s.float != Float::None
        || matches!(s.position, Position::Absolute | Position::Fixed)
        || holder.is_some_and(|p| {
            matches!(
                p.display,
                Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid
            )
        })
}

/// Contêineres do documento, com a content box que `measure` dá.
pub fn measure_containers(
    doc: &Document,
    styles: &Styles,
    measure: impl Fn(NodeId) -> Option<(f32, f32)>,
) -> Vec<ContainerBox> {
    let root_font = doc
        .document_element()
        .and_then(|r| styles.get(r))
        .map_or(16.0, |s| s.font_size);
    let mut out = Vec::new();
    for n in doc.deep_nodes() {
        let Some(s) = styles.get(n).filter(|_| doc.element(n).is_some()) else {
            continue;
        };
        let Some(c) = s.ext.as_ref().and_then(|e| e.container.as_ref()) else {
            continue;
        };
        if c.kind == 0 && c.names.is_empty() {
            continue;
        }
        // Sem caixa principal, ou numa em que a contenção não se aplica, o
        // tamanho não se consulta.
        let sized = c.kind != 0
            && match s.display {
                Display::None | Display::Contents | Display::Table => false,
                Display::Inline => boxed(doc, styles, n, s),
                _ => true,
            };
        let size = if sized { measure(n) } else { None };
        out.push(ContainerBox {
            node: n,
            kind: c.kind,
            size: size.map(|(w, h)| (w, if c.kind == 2 { h } else { 0.0 })),
            fonts: (s.font_size, root_font),
            names: c.names.clone(),
        });
    }
    out
}

/// Elementos cujo estilo pode mudar porque os contêineres passaram de `old`
/// para `new`: os que estão dentro dos que mudaram.
pub fn container_changes(
    doc: &Document,
    old: &[ContainerBox],
    new: &[ContainerBox],
) -> Vec<NodeId> {
    let same = |a: &ContainerBox, b: &ContainerBox| {
        // Diferença que não se vê (a conta em ponto flutuante varia).
        let near = |a: f32, b: f32| (a - b).abs() < 0.01;
        let size = match (a.size, b.size) {
            (Some(a), Some(b)) => near(a.0, b.0) && near(a.1, b.1),
            (a, b) => a == b,
        };
        size && a.kind == b.kind && a.fonts == b.fonts && a.names == b.names
    };
    let known: rush_dom::NodeMap<&ContainerBox> = old.iter().map(|b| (b.node, b)).collect();
    let mut gone: rush_dom::NodeSet = old.iter().map(|b| b.node).collect();
    let mut roots = Vec::new();
    for b in new {
        gone.remove(&b.node);
        if !known.get(&b.node).is_some_and(|a| same(a, b)) {
            roots.push(b.node);
        }
    }
    roots.extend(gone.into_iter().filter(|n| n.index() < doc.len()));
    let mut out = Vec::new();
    while let Some(r) = roots.pop() {
        for n in doc.descendants(r) {
            if doc.element(n).is_some() {
                out.push(n);
            }
            roots.extend(doc.shadow_root(n));
        }
        roots.extend(doc.shadow_root(r));
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Todas as condições de `@container` valem para `id`? Cada uma procura o
/// contêiner mais próximo que sirva a ela; sem nenhum, não vale. `vars` são
/// as propriedades personalizadas do pai (`style()`).
pub(crate) fn container_matches(
    doc: &Document,
    id: NodeId,
    conds: &[ContainerQuery],
    vars: Option<&Vars>,
) -> bool {
    note_used();
    CONTAINERS.with(|c| {
        let list = c.borrow();
        conds.iter().all(|q| one_matches(doc, id, q, vars, &list))
    })
}

fn one_matches(
    doc: &Document,
    id: NodeId,
    q: &ContainerQuery,
    vars: Option<&Vars>,
    list: &[ContainerBox],
) -> bool {
    let kind = match (q.needs.block, q.needs.inline) {
        (true, _) => 2,
        (_, true) => 1,
        _ => 0,
    };
    let parent = doc.flat_parent(id);
    let mut cur = parent;
    while let Some(p) = cur {
        let b = list.iter().find(|b| b.node == p);
        let fits = match &q.name {
            Some(n) => b.is_some_and(|b| b.names.contains(n)),
            None => doc.element(p).is_some(),
        } && b.map_or(0, |b| b.kind) >= kind;
        if fits {
            let mut env = ContainerEnv {
                width: 0.0,
                height: 0.0,
                font_size: 16.0,
                root_font: 16.0,
                viewport: VIEWPORT.with(|v| v.get()),
            };
            if let Some(b) = b {
                match b.size {
                    Some(s) => (env.width, env.height) = s,
                    None if kind != 0 => return false,
                    None => {}
                }
                (env.font_size, env.root_font) = b.fonts;
            }
            // Só as variáveis do pai estão à mão: `style()` num contêiner
            // com nome mais acima fica sem resposta, e a regra não vale.
            let vars = vars.filter(|_| Some(p) == parent);
            return q.matches(&env, &|name, want| {
                let vars = vars?;
                let have = vars.get(name).and_then(|v| substitute(v, vars, 0));
                let have = have.filter(|v| !is_invalid(v));
                Some(match want {
                    None => have.is_some(),
                    Some(w) => {
                        let w = substitute(w, vars, 0).filter(|v| !is_invalid(v));
                        have == w
                    }
                })
            });
        }
        cur = doc.flat_parent(p);
    }
    false
}

/// `--x: initial`: o valor "garantidamente inválido" de quem não a tem.
fn is_invalid(v: &[Value]) -> bool {
    matches!(v, [v] if v.is_ident("initial"))
}

/// Base das unidades `cqw` e `cqh`: em cada eixo, o contêiner mais próximo
/// que o mede; sem nenhum, a janela.
pub(crate) fn container_size(doc: &Document, id: NodeId, view: (f32, f32)) -> (f32, f32) {
    CONTAINERS.with(|c| {
        let list = c.borrow();
        let (mut w, mut h) = (None, None);
        let mut cur = if list.is_empty() {
            None
        } else {
            doc.flat_parent(id)
        };
        while let Some(p) = cur {
            if let Some(b) = list.iter().find(|b| b.node == p) {
                if let Some(s) = b.size {
                    w = w.or(Some(s.0));
                    h = h.or((b.kind == 2).then_some(s.1));
                    if h.is_some() {
                        break;
                    }
                }
            }
            cur = doc.flat_parent(p);
        }
        (w.unwrap_or(view.0), h.unwrap_or(view.1))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{compute_styles, compute_styles_memo, restyle, Len, StyleContext};
    use rush_css::parse_stylesheet;
    use rush_gfx::Color;

    const CTX: StyleContext = StyleContext {
        viewport_w: 1000.0,
        viewport_h: 800.0,
        dark: false,
    };

    fn by_id(doc: &Document, id: &str) -> NodeId {
        doc.descendants(NodeId::ROOT)
            .find(|&n| doc.element(n).is_some_and(|e| e.attr("id") == Some(id)))
            .unwrap()
    }

    /// Cascata, medida (`sizes` por id) e cascata de novo.
    fn measured(html: &str, css: &str, sizes: &[(&str, f32, f32)]) -> (Document, Styles) {
        let doc = rush_html::parse(html);
        let sheets = [parse_stylesheet(css)];
        set_containers(Vec::new());
        let st = compute_styles(&doc, &sheets, &CTX);
        set_containers(measure_containers(&doc, &st, |n| {
            sizes
                .iter()
                .find(|s| by_id(&doc, s.0) == n)
                .map(|s| (s.1, s.2))
        }));
        let st = compute_styles(&doc, &sheets, &CTX);
        set_containers(Vec::new());
        (doc, st)
    }

    #[test]
    fn a_query_without_a_container_never_matches() {
        let css = "@container (min-width: 1px) { p { color: red } }
             @container not (min-width: 9999px) { p { color: red } }
             @container x { p { color: red } }";
        let (doc, st) = measured("<div id=d><p id=a>x</p></div>", css, &[]);
        assert_eq!(st.get(by_id(&doc, "a")).unwrap().color, Color::BLACK);
    }

    #[test]
    fn each_query_finds_its_own_container() {
        let css = "#fora { container: fora / size } #meio { container-type: inline-size }
             #nome { container-name: rotulo }
             @container (min-height: 400px) { #a { width: 1px } }
             @container (max-width: 100px) { #a { height: 2px } }
             @container fora (width = 600px) { #a { margin-left: 3px } }
             @container rotulo { #a { margin-top: 4px } }
             @container rotulo (min-width: 1px) { #a { margin-top: 9px } }
             #a { padding-left: 10cqw; padding-top: 10cqh }";
        let (doc, st) = measured(
            "<div id=fora><div id=meio><div id=nome><p id=a>x</p></div></div></div>",
            css,
            &[("fora", 600.0, 500.0), ("meio", 90.0, 300.0)],
        );
        let a = st.get(by_id(&doc, "a")).unwrap();
        assert_eq!(a.width, Len::Px(1.0), "altura: só o contêiner size");
        assert_eq!(a.height, Len::Px(2.0), "largura: o mais próximo");
        assert_eq!(a.margin[3], Len::Px(3.0));
        assert_eq!(a.margin[0], Len::Px(4.0), "nome sem tamanho");
        assert_eq!(a.padding[3], Len::Px(9.0));
        assert_eq!(a.padding[0], Len::Px(50.0));
    }

    #[test]
    fn style_queries_read_the_parent() {
        let css = "@container style(--tema: escuro) { p { color: red } }
             @container style(--nada) { p { color: lime } }";
        let html = "<div style='--tema: escuro'><p id=a>x</p></div>
             <div style='--e: escuro; --tema: var(--e)'><p id=b>x</p></div>
             <p id=c style='--tema: escuro'>x</p>";
        let (doc, st) = measured(html, css, &[]);
        let color = |id| st.get(by_id(&doc, id)).unwrap().color;
        assert_eq!(color("a"), Color::rgb(255, 0, 0));
        assert_eq!(color("b"), Color::rgb(255, 0, 0));
        assert_eq!(color("c"), Color::BLACK, "o próprio elemento não conta");
    }

    #[test]
    fn only_what_is_inside_a_changed_container_is_recomputed() {
        let css = ".c { container-type: inline-size } p { width: 50cqw }
             @container (min-width: 200px) { p { color: red } }";
        let doc = rush_html::parse(
            "<div class=c id=c1><p id=a>x</p></div><div class=c id=c2><p id=b>y</p></div>",
        );
        let sheets = [parse_stylesheet(css)];
        set_containers(Vec::new());
        let (mut st, mut memo) = compute_styles_memo(&doc, &sheets, &CTX);
        assert!(uses_containers());
        let c1 = by_id(&doc, "c1");
        let old = measure_containers(&doc, &st, |_| Some((100.0, 5.0)));
        let all = container_changes(&doc, &containers(), &old);
        assert_eq!(all, [by_id(&doc, "a"), by_id(&doc, "b")]);
        set_containers(old.clone());
        restyle(&doc, &sheets, &CTX, &mut st, &mut memo, &all);
        assert_eq!(st.get(by_id(&doc, "b")).unwrap().width, Len::Px(50.0));
        // A altura de um `inline-size` mudar não refaz nada.
        let taller = measure_containers(&doc, &st, |_| Some((100.0, 90.0)));
        assert!(container_changes(&doc, &old, &taller).is_empty());
        let new = measure_containers(&doc, &st, |n| {
            Some((if n == c1 { 300.0 } else { 100.0 }, 5.0))
        });
        let forced = container_changes(&doc, &old, &new);
        assert_eq!(forced, [by_id(&doc, "a")]);
        set_containers(new);
        restyle(&doc, &sheets, &CTX, &mut st, &mut memo, &forced);
        set_containers(Vec::new());
        let a = st.get(by_id(&doc, "a")).unwrap();
        assert_eq!(a.width, Len::Px(150.0));
        assert_eq!(a.color, Color::rgb(255, 0, 0));
        assert_eq!(st.get(by_id(&doc, "b")).unwrap().color, Color::BLACK);
    }
}
