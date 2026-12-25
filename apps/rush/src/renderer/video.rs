//! Os `<video>` que a janela compõe direto do decodificador, sem esperar o
//! renderer ([`VideoLayer`]).
//!
//! A janela só sabe pôr o quadro num retângulo e uma camada por cima. Canto
//! arredondado, opacidade, máscara e recorte cabem nessa camada: ela leva a
//! página de volta onde o vídeo não aparece. Filtro, giro e mistura não: esses
//! vídeos são pintados na página, quadro a quadro.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use rush_engine::{Images, LayoutTree};
use rush_gfx::{Affine, Blend, Color, DisplayItem, Image, Layer, Radii, Rect};
use rush_ipc::{IRect, ToBrowser, VideoLayer};
use rush_paint::Canvas;
use rush_text::Fonts;

use super::Renderer;
use crate::raster;

/// Recorte e destino de cada vídeo composto no último quadro.
pub(super) type Shown = HashMap<u32, (IRect, [f32; 4])>;

/// Os vídeos de que a página precisa de todos os quadros, e não só da amostra
/// que o navegador manda quando é a janela que os mostra.
#[derive(Default)]
pub(super) struct Feed {
    /// Pintados na página e à vista, no último quadro.
    pub(super) mine: HashSet<u32>,
    /// Pedidos ainda sem resposta: um por vez, e quem está ocupado não acumula
    /// quadros.
    asked: HashSet<u32>,
}

impl Feed {
    pub(super) fn came(&mut self, id: u32) {
        self.asked.remove(&id);
    }
}

impl Renderer {
    /// Pede o próximo quadro dos vídeos pintados aqui ou lidos por scripts.
    pub(super) fn ask_frames(&mut self) {
        let js = self.page.as_mut().and_then(|p| p.js.as_mut());
        let mut want = js.map_or_else(HashSet::new, |js| js.web().take_video_reads());
        if self.visible {
            want.extend(&self.feed.mine);
        }
        for id in want {
            if self.feed.asked.insert(id) {
                self.out.send(&ToBrowser::NextFrame(id));
            }
        }
    }
}

/// O que [`layers`] achou.
#[derive(Default)]
pub(super) struct Layers {
    pub(super) videos: Vec<VideoLayer>,
    /// Área, nas coordenadas da página e nas da janela, dos que passaram a ser
    /// pintados na página: o que há lá é um quadro velho.
    pub(super) stale: [Vec<Rect>; 2],
    /// Os que a página pinta e estão à vista.
    pub(super) mine: HashSet<u32>,
}

/// Onde `list[at]` aparece: transformações e filtros das camadas em volta.
fn area(list: &[DisplayItem], at: usize) -> Rect {
    let mut open: Vec<&Layer> = Vec::new();
    for it in &list[..at] {
        match it {
            DisplayItem::PushLayer(l) => open.push(l),
            DisplayItem::PopLayer => {
                open.pop();
            }
            _ => {}
        }
    }
    open.iter().rev().fold(list[at].bounds(), |r, l| {
        let r = r.outset(l.filter_margin());
        l.transform.as_ref().map_or(r, |m| m.map_rect(&r))
    })
}

/// Onde a janela põe um vídeo, nas coordenadas da lista.
#[derive(Debug, PartialEq)]
struct Place {
    rect: Rect,
    clip: Rect,
    /// O vídeo não cobre `clip` inteiro (cantos, opacidade, máscara).
    partial: bool,
}

fn holds(outer: &Rect, r: &Rect) -> bool {
    const E: f32 = 0.01;
    outer.x <= r.x + E
        && outer.y <= r.y + E
        && outer.right() >= r.right() - E
        && outer.bottom() >= r.bottom() - E
}

/// O lugar da imagem `list[at]`. `None`: a janela não sabe compor.
fn place(list: &[DisplayItem], at: usize) -> Option<Place> {
    let DisplayItem::Image {
        rect,
        clip,
        radii,
        alpha,
        ..
    } = &list[at]
    else {
        return None;
    };
    // As camadas abertas ali, e o `Clip` que vale para o vídeo (o corrente
    // da lista não alcança as camadas, só os itens soltos).
    let mut open: Vec<&Layer> = Vec::new();
    let mut loose: Vec<Option<Rect>> = vec![None];
    for it in &list[..at] {
        match it {
            DisplayItem::PushLayer(l) => {
                open.push(l);
                loose.push(None);
            }
            DisplayItem::PopLayer => {
                open.pop();
                loose.pop();
            }
            DisplayItem::Clip(c) => {
                if let Some(v) = loose.last_mut() {
                    *v = *c;
                }
            }
            _ => {}
        }
    }
    let mut p = Place {
        rect: *rect,
        clip: *clip,
        partial: *radii != Radii::ZERO || *alpha < 1.0,
    };
    let cut = loose.last().copied().flatten();
    p.partial |= cut.is_some_and(|c| !holds(&c, &p.clip));
    for l in open.iter().rev() {
        if !l.filters.is_empty() || l.blend != Blend::Normal {
            return None;
        }
        p.partial |= l.opacity < 1.0 || l.mask.is_some() || l.clip_path.is_some();
        if let Some(Affine { a, b, c, d, .. }) = l.transform {
            if b != 0.0 || c != 0.0 || a <= 0.0 || d <= 0.0 {
                return None;
            }
        }
        if let Some(m) = &l.transform {
            p.rect = m.map_rect(&p.rect);
            p.clip = m.map_rect(&p.clip);
        }
        p.partial |= l.round_clip.is_some();
        p.partial |= l.clip.is_some_and(|c| !holds(&c, &p.clip));
    }
    Some(p)
}

/// A camada por cima do vídeo `list[at]`, quando nada recorta o vídeo: só o
/// que vem depois dele na lista e os `fixed`.
fn above(
    px: &mut [u32],
    (w, h): (u32, u32),
    list: &[DisplayItem],
    at: usize,
    (dx, dy): (f32, f32),
    s: f32,
    fonts: &Fonts,
) {
    // Antes dele, só recortes e camadas (para fechar os pares certos).
    let items: Vec<DisplayItem> = list
        .iter()
        .enumerate()
        .filter(|(j, it)| {
            let opens = matches!(
                it,
                DisplayItem::Clip(_) | DisplayItem::PushLayer(_) | DisplayItem::PopLayer
            );
            *j > at || (*j < at && opens)
        })
        .map(|(_, it)| it.clone())
        .collect();
    Canvas::new_transparent(px, w, h).draw_list(&items, dx, dy, s, fonts);
}

/// A camada por cima de um vídeo que não cobre a caixa inteira: a página em
/// volta dele também. Pintada com o vídeo preto e com ele branco, a diferença
/// é quanto do vídeo aparece em cada pixel. `paint(cor do vídeo, tela)`.
fn matte(px: &mut [u32], (w, h): (u32, u32), paint: impl Fn(u32, &mut Canvas)) {
    let run = |color: u32| {
        let mut px = vec![0u32; px.len()];
        paint(color, &mut Canvas::new(&mut px, w, h));
        px
    };
    // As camadas mudam nas duas pinturas: guardá-las só tiraria as da página.
    let (black, white) = rush_paint::without_cache(|| (run(0xff00_0000), run(0xffff_ffff)));
    for ((o, b), w) in px.iter_mut().zip(&black).zip(&white) {
        // As pontas são exatas, apesar dos arredondamentos das camadas.
        let a = match (w >> 8 & 0xff).saturating_sub(b >> 8 & 0xff) {
            0..=2 => 255,
            253.. => 0,
            t => 255 - t,
        };
        let c = |sh: u32| (b >> sh & 0xff).min(a) << sh;
        *o = a << 24 | c(16) | c(8) | c(0);
    }
}

/// Os vídeos visíveis deste quadro. A camada por cima só vai quando muda
/// (`damage` a toca ou a posição mudou). `clear`: a página não tem fundo
/// próprio.
#[allow(clippy::too_many_arguments)]
pub(super) fn layers(
    tree: &LayoutTree,
    images: &Images,
    s: f32,
    scroll: (i32, i32),
    (pw, ph): (u32, u32),
    damage: &[Rect],
    fonts: &Fonts,
    shown: &mut Shown,
    clear: bool,
) -> Layers {
    let vids: Vec<(u32, &Arc<Image>)> = images
        .iter()
        .filter_map(|(k, pic)| {
            let id = k.strip_prefix("__video:")?.parse().ok()?;
            Some((id, &pic.image))
        })
        .collect();
    let mut found = Layers::default();
    if vids.is_empty() {
        shown.clear();
        return found;
    }
    let whole = Rect::new(0.0, 0.0, pw as f32, ph as f32);
    let page = (-(scroll.0 as f32), -(scroll.1 as f32));
    for (fixed, list) in [(false, &tree.items), (true, &tree.fixed)] {
        for (i, item) in list.iter().enumerate() {
            let DisplayItem::Image { image, .. } = item else {
                continue;
            };
            let Some(&(id, _)) = vids.iter().find(|(_, img)| Arc::ptr_eq(img, image)) else {
                continue;
            };
            if found.videos.iter().any(|l| l.id == id) {
                continue;
            }
            let at = place(list, i).filter(|p| {
                !(p.partial && clear) && found.videos.len() < rush_ipc::MAX_VIDEO_LAYERS
            });
            let (dx, dy) = if fixed { (0.0, 0.0) } else { page };
            let map = |r: &Rect| Rect::new(r.x * s + dx, r.y * s + dy, r.w * s, r.h * s);
            let Some(p) = at else {
                let r = area(list, i);
                let seen = map(&r).intersect(&whole);
                if seen.w > 0.0 && seen.h > 0.0 {
                    found.mine.insert(id);
                }
                if shown.contains_key(&id) {
                    found.stale[fixed as usize].push(r);
                }
                continue;
            };
            let dest = map(&p.rect);
            let vis = raster::snap(map(&p.clip).intersect(&dest)).intersect(&whole);
            if vis.w < 1.0 || vis.h < 1.0 {
                continue;
            }
            let clip = IRect {
                x: vis.x as u32,
                y: vis.y as u32,
                w: vis.w as u32,
                h: vis.h as u32,
            };
            let d = [dest.x, dest.y, dest.w, dest.h];
            let moved = shown.get(&id) != Some(&(clip, d));
            let touched = damage.iter().any(|r| {
                let x = r.intersect(&vis);
                x.w > 0.0 && x.h > 0.0
            });
            let overlay = (moved || touched).then(|| {
                let size = (clip.w, clip.h);
                let mut px = vec![0u32; clip.w as usize * clip.h as usize];
                let here = (dx - vis.x, dy - vis.y);
                if p.partial {
                    let r = Rect::new(0.0, 0.0, vis.w, vis.h);
                    matte(&mut px, size, |color, c| {
                        let mut mine = list.clone();
                        if let DisplayItem::Image { image, .. } = &mut mine[i] {
                            *image = Arc::new(Image {
                                width: 1,
                                height: 1,
                                px: vec![color],
                            });
                        }
                        c.fill_rect(r, Color::WHITE);
                        c.fill_rect(r, tree.background);
                        let (items, top) = match fixed {
                            true => (&tree.items, &mine),
                            false => (&mine, &tree.fixed),
                        };
                        let under = (page.0 - vis.x, page.1 - vis.y);
                        c.draw_list(items, under.0, under.1, s, fonts);
                        c.draw_list(top, -vis.x, -vis.y, s, fonts);
                    });
                } else {
                    above(&mut px, size, list, i, here, s, fonts);
                    if !fixed {
                        let mut c = Canvas::new_transparent(&mut px, clip.w, clip.h);
                        c.draw_list(&tree.fixed, -vis.x, -vis.y, s, fonts);
                    }
                }
                px
            });
            shown.insert(id, (clip, d));
            found.videos.push(VideoLayer {
                id,
                dest: d.map(|v| v.clamp(-1.0e6, 1.0e6)),
                clip,
                overlay,
            });
        }
    }
    shown.retain(|id, _| found.videos.iter().any(|l| l.id == *id));
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use rush_gfx::Filter;

    fn video(radii: Radii) -> DisplayItem {
        let r = Rect::new(10.0, 10.0, 20.0, 10.0);
        DisplayItem::Image {
            rect: r,
            clip: r,
            radii,
            image: Arc::new(Image {
                width: 1,
                height: 1,
                px: vec![0xffff_0000],
            }),
            alpha: 1.0,
        }
    }

    fn inside(f: impl Fn(&mut Layer)) -> Option<Place> {
        let mut l = Layer::new(Rect::new(0.0, 0.0, 100.0, 100.0));
        f(&mut l);
        let list = [
            DisplayItem::PushLayer(Box::new(l)),
            video(Radii::ZERO),
            DisplayItem::PopLayer,
        ];
        place(&list, 1)
    }

    #[test]
    fn the_window_composes_only_what_a_rectangle_can_show() {
        let partial = |p: Option<Place>| p.map(|p| p.partial);
        assert_eq!(partial(place(&[video(Radii::ZERO)], 0)), Some(false));
        assert_eq!(partial(place(&[video(Radii::uniform(4.0))], 0)), Some(true));
        assert_eq!(partial(inside(|_| {})), Some(false));
        assert_eq!(partial(inside(|l| l.opacity = 0.5)), Some(true));
        let near = Rect::new(0.0, 0.0, 15.0, 100.0);
        assert_eq!(partial(inside(|l| l.clip = Some(near))), Some(true));
        assert_eq!(inside(|l| l.filters = vec![Filter::Blur(1.0)]), None);
        assert_eq!(inside(|l| l.transform = Some(Affine::rotate(5.0))), None);
        let moved = inside(|l| l.transform = Some(Affine::translate(5.0, 7.0)));
        let moved = moved.expect("translação");
        assert!(!moved.partial);
        assert_eq!(moved.rect, Rect::new(15.0, 17.0, 20.0, 10.0));
    }

    /// A camada sobre o vídeo dá o mesmo que pintar o vídeo na página.
    #[test]
    fn a_matte_over_the_video_equals_painting_it_there() {
        struct None;
        impl rush_gfx::GlyphSource for None {
            fn for_each_glyph(
                &self,
                _: &str,
                _: &rush_gfx::FontSpec,
                _: &mut dyn FnMut(f32, &rush_gfx::GlyphBitmap),
            ) {
            }
        }
        let (w, h) = (40, 30);
        let all = Rect::new(0.0, 0.0, 40.0, 30.0);
        let paint = |color: u32, c: &mut Canvas| {
            let mut l = Layer::new(all);
            l.opacity = 0.5;
            let mut v = video(Radii::uniform(4.0));
            if let DisplayItem::Image { image, .. } = &mut v {
                *image = Arc::new(Image {
                    width: 1,
                    height: 1,
                    px: vec![color],
                });
            }
            c.fill_rect(all, Color::rgb(20, 160, 60));
            let list = [
                DisplayItem::PushLayer(Box::new(l)),
                v,
                DisplayItem::PopLayer,
            ];
            c.draw_list(&list, 0.0, 0.0, 1.0, &None);
        };
        let mut over = vec![0; 1200];
        matte(&mut over, (w, h), paint);
        let mut want = vec![0; 1200];
        paint(0xffc8_6432, &mut Canvas::new(&mut want, w, h));
        for (o, want) in over.iter().zip(&want) {
            for sh in [0, 8, 16] {
                let v = 0xffc8_6432u32 >> sh & 0xff;
                let got = (o >> sh & 0xff) + v * (255 - (o >> 24)) / 255;
                assert!(got.abs_diff(want >> sh & 0xff) <= 2, "{o:08x} {want:08x}");
            }
        }
    }
}
