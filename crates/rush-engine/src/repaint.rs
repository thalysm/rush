//! O que um layout novo muda na tela.
//!
//! Refazer o layout troca a lista de desenho inteira, mas quase sempre só um
//! pedaço dela muda (uma capa que chegou, um menu que abriu). Aqui as duas
//! listas são comparadas camada por camada, e o que não se repete na mesma
//! ordem, com o mesmo recorte, vira área a repintar.

use rush_gfx::{DisplayItem, Filter, Layer, Rect};
use rush_layout::LayoutTree;

/// Quanto se procura adiante por um item que volte a bater.
const LOOK: usize = 48;
/// Quantos pares seguem sem procura, no máximo, depois de procuras em vão.
const SKIP: usize = 64;

/// Áreas diferentes entre `old` e `new`: as do conteúdo que rola (px do
/// documento) e as dos `fixed` (px da janela). `None`: muda tudo.
pub fn changes(old: &LayoutTree, new: &LayoutTree) -> Option<(Vec<Rect>, Vec<Rect>)> {
    if old.background != new.background || old.canvas != new.canvas {
        return None;
    }
    let (mut page, mut fixed) = (Vec::new(), Vec::new());
    diff(&old.items, &new.items, &mut page);
    diff(&old.fixed, &new.fixed, &mut fixed);
    // Vidro fosco: o que muda embaixo muda a caixa inteira. Nos `fixed`, o
    // que está embaixo é a página, que rola: a mudança pode ser de lá.
    for list in [&old.items, &new.items] {
        spread(list, &mut page);
    }
    if !page.is_empty() {
        for list in [&old.fixed, &new.fixed] {
            glass(list, &mut |r| fixed.push(r));
        }
    }
    for list in [&old.fixed, &new.fixed] {
        spread(list, &mut fixed);
    }
    Some((page, fixed))
}

/// Um item solto, ou uma camada com tudo o que tem dentro.
struct Entry<'a> {
    items: &'a [DisplayItem],
    clip: Option<Rect>,
}

impl Entry<'_> {
    fn same(&self, o: &Entry) -> bool {
        #[cfg(test)]
        tests::COMPARED.with(|c| c.set(c.get() + 1));
        self.clip == o.clip && self.items == o.items
    }

    fn area(&self) -> Rect {
        let r = self.items[0].bounds();
        self.clip.map_or(r, |c| r.intersect(&c))
    }

    fn layer(&self) -> Option<(&Layer, &[DisplayItem])> {
        match &self.items[0] {
            DisplayItem::PushLayer(l) => {
                let end = self.items.len();
                let closed = matches!(self.items[end - 1], DisplayItem::PopLayer);
                Some((l, &self.items[1..end - closed as usize]))
            }
            _ => None,
        }
    }
}

fn entries(list: &[DisplayItem]) -> Vec<Entry<'_>> {
    let mut out = Vec::with_capacity(list.len());
    let (mut i, mut clip) = (0, None);
    while i < list.len() {
        let start = i;
        i += 1;
        match &list[start] {
            DisplayItem::Clip(c) => {
                clip = *c;
                continue;
            }
            DisplayItem::PopLayer => continue,
            DisplayItem::PushLayer(_) => {
                let mut open = 1;
                while i < list.len() && open > 0 {
                    match &list[i] {
                        DisplayItem::PushLayer(_) => open += 1,
                        DisplayItem::PopLayer => open -= 1,
                        _ => {}
                    }
                    i += 1;
                }
            }
            _ => {}
        }
        // A camada tem o recorte dela; o `Clip` corrente é dos itens soltos.
        let layer = matches!(list[start], DisplayItem::PushLayer(_));
        out.push(Entry {
            items: &list[start..i],
            clip: clip.filter(|_| !layer),
        });
    }
    out
}

fn diff(old: &[DisplayItem], new: &[DisplayItem], out: &mut Vec<Rect>) {
    let (a, b) = (entries(old), entries(new));
    let (mut i, mut j) = (0, 0);
    // Um item que cresce empurra todos os de baixo: nada mais volta a bater,
    // e procurar em cada um custava mil comparações por item da lista. A
    // cada procura em vão, a próxima demora o dobro; quem é pareado sem
    // procura conta como mudado, que nunca esconde nada.
    let (mut wait, mut skip) = (0, 1);
    while i < a.len() && j < b.len() {
        let same = a[i].same(&b[j]);
        if same || inside(&a[i], &b[j], out) || resized(&a[i], &b[j], out) {
            i += 1;
            j += 1;
            if same {
                (wait, skip) = (0, 1);
            }
            continue;
        }
        if wait > 0 {
            wait -= 1;
            out.extend([a[i].area(), b[j].area()]);
            i += 1;
            j += 1;
            continue;
        }
        // O par mais perto que volta a bater; sem nenhum, os dois mudaram.
        let (mut di, mut dj) = (1, 1);
        let mut found = false;
        'near: for d in 1..=LOOK {
            for x in 0..=d {
                let (p, q) = (i + x, j + d - x);
                if p < a.len() && q < b.len() && a[p].same(&b[q]) {
                    (di, dj) = (x, d - x);
                    found = true;
                    break 'near;
                }
            }
        }
        (wait, skip) = match found {
            true => (0, 1),
            false => (skip, (skip * 2).min(SKIP)),
        };
        out.extend(a[i..i + di].iter().map(Entry::area));
        out.extend(b[j..j + dj].iter().map(Entry::area));
        i += di;
        j += dj;
    }
    out.extend(a[i..].iter().map(Entry::area));
    out.extend(b[j..].iter().map(Entry::area));
    out.retain(|r| r.w > 0.0 && r.h > 0.0);
}

/// O mesmo item com outro tamanho ou outro recorte: só a parte que apareceu
/// ou sumiu. O fundo da página cresce a cada comentário que chega lá embaixo,
/// e o que já está na tela não muda.
fn resized(a: &Entry, b: &Entry, out: &mut Vec<Rect>) -> bool {
    use DisplayItem::{PushLayer, Rect as Flat, RoundRect};
    // A linha de pixels da beirada é misturada com o que está atrás.
    let edge = match (&a.items[0], &b.items[0]) {
        (PushLayer(_), _) => return false,
        (x, y) if x == y => 1.0,
        (Flat { color: x, .. }, Flat { color: y, .. }) if x == y => {
            if x.is_transparent() {
                return true;
            }
            1.0
        }
        (
            RoundRect {
                radii: r, color: x, ..
            },
            RoundRect {
                radii: s, color: y, ..
            },
        ) if x == y && r == s => {
            let all = r.x.iter().chain(&r.y);
            all.fold(0.0f32, |m, v| m.max(*v)) + 1.0
        }
        _ => return false,
    };
    let (ra, rb) = (a.area(), b.area());
    let both = ra.intersect(&rb);
    if both.w <= 0.0 || both.h <= 0.0 {
        return false;
    }
    for r in [ra, rb] {
        let bands = [
            (r.x, r.y, r.w, both.y - r.y),
            (r.x, both.bottom(), r.w, r.bottom() - both.bottom()),
            (r.x, both.y, both.x - r.x, both.h),
            (both.right(), both.y, r.right() - both.right(), both.h),
        ];
        out.extend(
            bands
                .iter()
                .filter(|b| b.2 > 0.0 && b.3 > 0.0)
                .map(|&(x, y, w, h)| Rect::new(x, y, w, h).outset(edge)),
        );
    }
    true
}

/// A mesma camada com outro conteúdo: só o que mudou dentro dela.
fn inside(a: &Entry, b: &Entry, out: &mut Vec<Rect>) -> bool {
    let (Some((la, ia)), Some((lb, ib))) = (a.layer(), b.layer()) else {
        return false;
    };
    if la.owner != lb.owner {
        return false;
    }
    // Os limites seguem o conteúdo; o resto tem de ser igual.
    if la.bounds != lb.bounds {
        let mut l = la.clone();
        l.bounds = lb.bounds;
        if l != *lb {
            return false;
        }
    } else if la != lb {
        return false;
    }
    let mut inner = Vec::new();
    diff(ia, ib, &mut inner);
    let whole = a.area().union(&b.area());
    out.extend(
        inner
            .iter()
            .map(|r| lift(lb, *r).intersect(&whole))
            .filter(|r| r.w > 0.0 && r.h > 0.0),
    );
    true
}

/// `r` do espaço de dentro da camada para o de fora.
fn lift(l: &Layer, r: Rect) -> Rect {
    let r = r.outset(l.filter_margin());
    l.transform.as_ref().map_or(r, |t| t.map_rect(&r))
}

/// Chama `f` com a área de cada camada que lê o que está embaixo dela.
fn glass(list: &[DisplayItem], f: &mut dyn FnMut(Rect)) {
    let mut open: Vec<&Layer> = Vec::new();
    for it in list {
        match it {
            DisplayItem::PushLayer(l) => {
                if l.reads_backdrop() {
                    let r = open.iter().rev().fold(l.outer_bounds(), |r, l| lift(l, r));
                    f(r);
                }
                open.push(l);
            }
            DisplayItem::PopLayer => {
                open.pop();
            }
            _ => {}
        }
    }
}

/// As caixas que desfocam o que está embaixo, onde aparecem. Cada pixel delas
/// depende dos vizinhos: não dá para repintar só um pedaço (a pintura leria o
/// resultado anterior em volta dele, já desfocado).
pub fn frosted(list: &[DisplayItem]) -> Vec<Rect> {
    let mut out = Vec::new();
    let mut open: Vec<&Layer> = Vec::new();
    for it in list {
        match it {
            DisplayItem::PushLayer(l) => {
                open.push(l);
                let blurs = l.backdrop.iter().any(|f| matches!(f, Filter::Blur(_)));
                if blurs && open.iter().all(|l| l.opacity > 0.002) {
                    let mut r = l.backdrop_rect;
                    for l in open.iter().rev() {
                        r = l.transform.as_ref().map_or(r, |t| t.map_rect(&r));
                        r = l.clip.map_or(r, |c| r.intersect(&c));
                    }
                    if r.w > 0.0 && r.h > 0.0 {
                        out.push(r);
                    }
                }
            }
            DisplayItem::PopLayer => {
                open.pop();
            }
            _ => {}
        }
    }
    out
}

fn spread(list: &[DisplayItem], damage: &mut Vec<Rect>) {
    let mut more = Vec::new();
    glass(list, &mut |r| {
        let hit = |d: &Rect| {
            let x = d.intersect(&r);
            x.w > 0.0 && x.h > 0.0
        };
        if damage.iter().chain(&more).any(hit) {
            more.push(r);
        }
    });
    damage.extend(more);
}

#[cfg(test)]
mod tests {
    use super::*;
    use rush_gfx::{Affine, Color, Filter};

    thread_local! {
        pub static COMPARED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    fn rect(x: f32, y: f32) -> DisplayItem {
        DisplayItem::Rect {
            rect: Rect::new(x, y, 10.0, 10.0),
            color: Color::rgb(1, 2, 3),
        }
    }

    fn layer(l: Layer, inner: Vec<DisplayItem>) -> Vec<DisplayItem> {
        let mut v = vec![DisplayItem::PushLayer(Box::new(l))];
        v.extend(inner);
        v.push(DisplayItem::PopLayer);
        v
    }

    fn page(old: Vec<DisplayItem>, new: Vec<DisplayItem>) -> Vec<Rect> {
        let tree = |items| LayoutTree {
            items,
            ..Default::default()
        };
        changes(&tree(old), &tree(new)).unwrap().0
    }

    #[test]
    fn only_what_came_and_what_left_is_repainted() {
        let old: Vec<_> = (0..20).map(|i| rect(0.0, i as f32 * 20.0)).collect();
        assert!(page(old.clone(), old.clone()).is_empty());
        let mut new = old.clone();
        new.insert(5, rect(50.0, 100.0));
        new.remove(15);
        let got = page(old.clone(), new);
        assert_eq!(
            got,
            [
                Rect::new(50.0, 100.0, 10.0, 10.0),
                Rect::new(0.0, 280.0, 10.0, 10.0)
            ]
        );
        // A ordem é a pintura: trocar dois itens muda os dois lugares.
        let mut swapped = old.clone();
        swapped.swap(3, 4);
        assert!(!page(old, swapped).is_empty());
    }

    /// Um item cresce no alto de uma lista longa e empurra os outros: a conta
    /// segue o tamanho da lista, e nada do que mudou fica de fora.
    #[test]
    fn a_list_pushed_down_is_compared_in_linear_time() {
        const N: usize = 2000;
        let list = |push: f32| -> Vec<_> {
            (0..N)
                .map(|i| rect(0.0, i as f32 * 20.0 + if i > 0 { push } else { 0.0 }))
                .collect()
        };
        COMPARED.with(|c| c.set(0));
        let got = page(list(0.0), list(7.0));
        let n = COMPARED.with(|c| c.get());
        assert!(n < N * 30, "{n} comparações");
        // De onde cada um saiu e aonde chegou: o meio é da mesma cor.
        for (r, from) in [(list(0.0), 0.0), (list(7.0), 3.0)] {
            for r in r[1..].iter().map(|r| r.bounds()) {
                let (top, end) = (r.y + from, r.y + from + 7.0);
                assert!(got.iter().any(|g| g.y <= top && g.bottom() >= end));
            }
        }
        // Depois de muitos mudados, um item a mais volta a ser achado.
        let old: Vec<_> = (0..400).map(|i| rect(0.0, i as f32 * 20.0)).collect();
        let mut new = old.clone();
        for it in &mut new[..200] {
            it.translate(3.0, 0.0);
        }
        new.insert(200, rect(50.0, 0.0));
        let got = page(old.clone(), new);
        assert!(!got.contains(&old[399].bounds()), "{}", got.len());
    }

    #[test]
    fn the_clip_in_force_is_part_of_the_item() {
        let clip = |h| DisplayItem::Clip(Some(Rect::new(0.0, 0.0, 10.0, h)));
        let old = vec![clip(5.0), rect(0.0, 0.0), DisplayItem::Clip(None)];
        let new = vec![clip(8.0), rect(0.0, 0.0), DisplayItem::Clip(None)];
        let got = page(old, new);
        assert!(got.iter().any(|r| r.y <= 5.0 && r.bottom() >= 8.0));
        // Menos o de uma camada, que não segue o recorte corrente.
        let bar = |x| {
            let mut v = vec![clip(5.0)];
            v.extend(layer(
                Layer::new(Rect::new(0.0, 50.0, 60.0, 10.0)),
                vec![rect(x, 50.0)],
            ));
            v
        };
        assert_eq!(page(bar(0.0), bar(30.0)).len(), 2);
    }

    #[test]
    fn a_background_that_grows_repaints_the_new_part() {
        let flat = |h, a| DisplayItem::Rect {
            rect: Rect::new(0.0, 56.0, 1280.0, h),
            color: Color::rgba(9, 9, 9, a),
        };
        let line = rect(0.0, 100.0);
        let with = |f: DisplayItem| vec![f, line.clone()];
        let got = page(with(flat(800.0, 255)), with(flat(932.0, 255)));
        assert_eq!(got, [Rect::new(-1.0, 855.0, 1282.0, 134.0)]);
        // Invisível antes e depois.
        assert!(page(with(flat(800.0, 0)), with(flat(932.0, 0))).is_empty());
        // Outra cor: tudo.
        let got = page(with(flat(800.0, 255)), with(flat(932.0, 128)));
        assert!(got.contains(&flat(800.0, 255).bounds()));
        // Os cantos redondos de baixo saem de onde estavam.
        let round = |h| DisplayItem::RoundRect {
            rect: Rect::new(0.0, 0.0, 100.0, h),
            radii: rush_gfx::Radii::uniform(12.0),
            color: Color::BLACK,
        };
        let got = page(vec![round(100.0)], vec![round(120.0)]);
        assert_eq!(got, [Rect::new(-13.0, 87.0, 126.0, 46.0)]);
    }

    #[test]
    fn a_change_inside_a_moved_layer_lands_where_it_shows() {
        let mut l = Layer::new(Rect::new(0.0, 0.0, 100.0, 100.0));
        l.transform = Some(Affine::translate(200.0, 0.0));
        let old = layer(l.clone(), vec![rect(0.0, 0.0)]);
        let new = layer(l.clone(), vec![rect(0.0, 0.0), rect(40.0, 0.0)]);
        assert_eq!(page(old.clone(), new), [Rect::new(240.0, 0.0, 10.0, 10.0)]);
        // A camada andou: vale onde estava e onde está.
        l.transform = Some(Affine::translate(300.0, 0.0));
        let got = page(old, layer(l, vec![rect(0.0, 0.0)]));
        assert_eq!(got.len(), 2);
    }

    #[test]
    fn frosted_glass_follows_what_is_under_it() {
        let mut l = Layer::new(Rect::new(0.0, 0.0, 10.0, 10.0));
        l.backdrop = vec![Filter::Blur(4.0)];
        l.backdrop_rect = Rect::new(0.0, 0.0, 300.0, 50.0);
        let bar = layer(l, vec![]);
        let with = |x| {
            let mut v = vec![rect(x, 0.0)];
            v.extend(bar.clone());
            v
        };
        let got = page(with(0.0), with(20.0));
        assert!(got.contains(&Rect::new(0.0, 0.0, 300.0, 50.0)), "{got:?}");
        // Dentro de uma camada deslocada; escondido por ela, não conta.
        let mut held = Layer::new(Rect::new(0.0, 0.0, 300.0, 50.0));
        held.transform = Some(Affine::translate(0.0, 70.0));
        let list = layer(held.clone(), bar.clone());
        assert_eq!(frosted(&list), [Rect::new(0.0, 70.0, 300.0, 50.0)]);
        held.opacity = 0.0;
        assert!(frosted(&layer(held, bar)).is_empty());
    }
}
