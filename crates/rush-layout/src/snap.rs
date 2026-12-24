//! Encaixe da rolagem (`scroll-snap-*`): onde uma caixa descansa.

use rush_dom::{Document, NodeId};
use rush_gfx::Rect;
use rush_style::{ComputedStyle, Snap};

/// A caixa que rola, com as coordenadas dos retângulos dos itens.
pub struct Port<'a> {
    pub node: NodeId,
    pub style: &'a ComputedStyle,
    pub rect: Rect,
    pub scroll: [f32; 2],
    pub max: [f32; 2],
}

/// Rolagem num sentido (`scrollBy`, roda): em cada eixo, só servem os pontos
/// de `from` em diante no sentido de `dir`, se houver algum.
pub struct Ahead {
    pub from: [f32; 2],
    pub dir: [f32; 2],
}

/// Onde a rolagem pedida até `to` descansa. Com `mandatory`, no ponto mais
/// perto; com `proximity`, só se ele estiver perto. `None`: em `to` mesmo.
pub fn rest<'a>(
    doc: &Document,
    port: &Port,
    to: [f32; 2],
    ahead: Option<&Ahead>,
    style: &dyn Fn(NodeId) -> Option<&'a ComputedStyle>,
    rect: &dyn Fn(NodeId) -> Option<Rect>,
) -> Option<[f32; 2]> {
    let props = &port.style.ext().scroll;
    if props.snap_axes == [false; 2] {
        return None;
    }
    let snaps = |n: NodeId| style(n).is_some_and(|s| s.ext().scroll.snap_axes != [false; 2]);
    let mut points: [Vec<f32>; 2] = Default::default();
    for n in doc.descendants(port.node) {
        let Some(own) = style(n).map(|s| &s.ext().scroll) else {
            continue;
        };
        if own.snap_align == [Snap::None; 2] {
            continue;
        }
        // Vale o contêiner de encaixe mais próximo.
        let mut up = std::iter::successors(doc.parent(n), |&p| doc.parent(p));
        if up.find(|&a| snaps(a)) != Some(port.node) {
            continue;
        }
        let Some(r) = rect(n) else { continue };
        let [pt, pr, pb, pl] = props.padding;
        // `scroll-margin`: a folga em volta do item também encaixa.
        let [mt, mr, mb, ml] = own.margin;
        let r = Rect::new(r.x - ml, r.y - mt, r.w + ml + mr, r.h + mt + mb);
        let axes = [
            (r.x - port.rect.x, r.w, port.rect.w, pl, pr),
            (r.y - port.rect.y, r.h, port.rect.h, pt, pb),
        ];
        for (i, (at, size, view, before, after)) in axes.into_iter().enumerate() {
            let p = match own.snap_align[i] {
                Snap::None => continue,
                Snap::Start => at - before,
                Snap::Center => at + size / 2.0 - (before + view - after) / 2.0,
                Snap::End => at + size - (view - after),
            };
            points[i].push((p + port.scroll[i]).clamp(0.0, port.max[i]));
        }
    }
    let mut out = to;
    for i in 0..2 {
        if !props.snap_axes[i] {
            continue;
        }
        let near = |ahead: Option<&Ahead>| {
            let fits = |p: f32| ahead.map_or(true, |a| (p - a.from[i]) * a.dir[i].signum() >= -0.5);
            let all = points[i].iter().copied().filter(|&p| fits(p));
            all.min_by(|a, b| (a - to[i]).abs().total_cmp(&(b - to[i]).abs()))
        };
        let best = if props.snap_mandatory {
            near(ahead.filter(|a| a.dir[i] != 0.0)).or_else(|| near(None))
        } else {
            let view = if i == 0 { port.rect.w } else { port.rect.h };
            near(None).filter(|p| (p - to[i]).abs() <= view * 0.3)
        };
        out[i] = best.unwrap_or(to[i]);
    }
    (0..2).any(|i| (out[i] - to[i]).abs() > 0.5).then_some(out)
}
