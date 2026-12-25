//! Raster persistente do conteúdo da página (a parte que rola), em px
//! físicos, para pintar só o que mudou (ADR 0010):
//!
//! - rolagem: as linhas já pintadas são deslocadas no buffer e só a faixa
//!   que entrou na tela é pintada;
//! - animações e `:hover`: só os retângulos danificados são repintados;
//! - elementos `position: fixed` não ficam aqui: são compostos por cima a
//!   cada quadro (dependem do que está embaixo, ex. `backdrop-filter`).
//!
//! A posição de rolagem do buffer é inteira em px físicos, então deslocar
//! e repintar dá exatamente os mesmos pixels que uma pintura completa.

use rush_engine::{repaint, LayoutTree};
use rush_gfx::{Color, GlyphSource, Rect};
use rush_paint::Canvas;

/// O que uma atualização fez (para medir).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Work {
    /// Pintura completa (conteúdo novo, tamanho novo ou salto grande).
    pub full: bool,
    /// Colunas e linhas deslocadas (px físicos; positivo = o conteúdo foi
    /// para a esquerda ou subiu).
    pub shifted: (i32, i32),
    /// Pixels pintados.
    pub painted: u64,
}

pub struct PageRaster {
    px: Vec<u32>,
    w: u32,
    h: u32,
    /// Rolagem `(x, y)` (px físicos) que o buffer mostra; `None` = conteúdo
    /// inválido.
    scroll: Option<(i32, i32)>,
    /// Identidade do conteúdo pintado (aba, geração do layout, escala).
    key: u64,
    /// Com que fontes ele foi pintado ([`GlyphSource::version`]).
    fonts: u64,
    /// Documento de um quadro sem fundo próprio: o buffer é pré-multiplicado
    /// e o que ele não pinta fica transparente.
    clear: bool,
    /// Áreas (px do buffer) que outro compõe por cima, como os vídeos: o que
    /// está pintado nelas pode ser velho ([`check_repaint`]).
    covered: Vec<Rect>,
}

impl Default for PageRaster {
    fn default() -> Self {
        Self::new()
    }
}

impl PageRaster {
    pub fn new() -> Self {
        PageRaster {
            px: Vec::new(),
            w: 0,
            h: 0,
            scroll: None,
            key: 0,
            fonts: 0,
            clear: false,
            covered: Vec::new(),
        }
    }

    pub fn pixels(&self) -> &[u32] {
        &self.px
    }

    pub fn size(&self) -> (u32, u32) {
        (self.w, self.h)
    }

    /// Liga (ou desliga) o fundo transparente. `true` se mudou.
    pub fn set_clear(&mut self, clear: bool) -> bool {
        let changed = clear != self.clear;
        if changed {
            self.clear = clear;
            self.scroll = None;
        }
        changed
    }

    /// O layout `old` virou o `new`, e quem chama diz no dano o que mudou.
    /// `false`: o que está pintado não é o `old`.
    pub fn rekey(&mut self, old: u64, new: u64) -> bool {
        let known = self.key == old && self.scroll.is_some();
        if known {
            self.key = new;
        }
        known
    }

    /// O que a janela cobriu no quadro que acabou de sair.
    pub fn cover(&mut self, rects: impl Iterator<Item = Rect>) {
        if check_repaint() {
            self.covered = rects.collect();
        }
    }

    /// Esquece o conteúdo (a próxima atualização pinta tudo).
    pub fn invalidate(&mut self) {
        self.scroll = None;
    }

    /// Solta a memória (aba sem página, janela escondida).
    pub fn release(&mut self) {
        self.px = Vec::new();
        self.w = 0;
        self.h = 0;
        self.scroll = None;
        // Bitmaps guardados das animações (camadas vivas e grupos).
        rush_paint::release_cache();
    }

    /// Deixa o buffer (`w`×`h` px físicos) mostrando `tree` rolado em
    /// `scroll` px físicos, com `damage` (px CSS do documento) repintado.
    /// Devolve o trabalho feito e a região mudada (px físicos do buffer).
    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &mut self,
        tree: &LayoutTree,
        key: u64,
        (w, h): (u32, u32),
        scale: f32,
        scroll: (i32, i32),
        damage: &[Rect],
        glyphs: &dyn GlyphSource,
    ) -> (Work, Option<Rect>) {
        let mut work = Work::default();
        if w == 0 || h == 0 {
            self.release();
            return (work, None);
        }
        if (w, h) != (self.w, self.h) {
            self.px = vec![0; (w * h) as usize];
            self.w = w;
            self.h = h;
            self.scroll = None;
        }
        // Chegou uma fonte: o texto que ficou no mesmo lugar não vem no dano.
        let fonts = glyphs.version();
        if (key, fonts) != (self.key, self.fonts) {
            (self.key, self.fonts) = (key, fonts);
            self.scroll = None;
        }
        rush_paint::next_frame();
        let whole = Rect::new(0.0, 0.0, w as f32, h as f32);
        // Documento (px CSS) → buffer (px físicos).
        let device = |r: &Rect| {
            Rect::new(
                r.x * scale - scroll.0 as f32,
                r.y * scale - scroll.1 as f32,
                r.w * scale,
                r.h * scale,
            )
        };
        let Some(old) = self.scroll else {
            work.full = true;
            work.painted += self.paint(tree, scale, scroll, whole, glyphs);
            self.scroll = Some(scroll);
            return (work, Some(whole));
        };
        let mut changed: Option<Rect> = None;
        // Rola junto com a página, menos o que está preso na janela.
        let (dx, dy) = ((old.0 - scroll.0) as f32, (old.1 - scroll.1) as f32);
        for i in 0..self.covered.len() {
            self.covered.push(self.covered[i].translate(dx, dy));
        }
        let mut strips = Vec::new();
        let (dx, d) = (scroll.0 - old.0, scroll.1 - old.1);
        if (dx, d) != (0, 0) {
            if d.unsigned_abs() >= h || dx.unsigned_abs() >= w {
                work.full = true;
                work.painted += self.paint(tree, scale, scroll, whole, glyphs);
            } else {
                work.shifted = (dx, d);
                if d != 0 {
                    self.shift(d);
                    let n = d.unsigned_abs() as f32;
                    let strip = if d > 0 {
                        Rect::new(0.0, h as f32 - n, w as f32, n)
                    } else {
                        Rect::new(0.0, 0.0, w as f32, n)
                    };
                    work.painted += self.paint(tree, scale, (old.0, scroll.1), strip, glyphs);
                    strips.push(strip);
                }
                if dx != 0 {
                    self.shift_across(dx);
                    let n = dx.unsigned_abs() as f32;
                    let strip = if dx > 0 {
                        Rect::new(w as f32 - n, 0.0, n, h as f32)
                    } else {
                        Rect::new(0.0, 0.0, n, h as f32)
                    };
                    work.painted += self.paint(tree, scale, scroll, strip, glyphs);
                    strips.push(strip);
                }
            }
            self.scroll = Some(scroll);
            changed = Some(whole);
        }
        // Com folga para o antisserrilhado das bordas; áreas vizinhas viram
        // uma só (cada pintura percorre a lista inteira).
        let mut rects = coalesce(
            damage
                .iter()
                .map(|r| snap(device(r).outset(2.0)).intersect(&whole))
                .filter(|m| m.w > 0.0 && m.h > 0.0)
                .collect(),
        );
        if !(rects.is_empty() && strips.is_empty()) {
            let glass: Vec<Rect> = repaint::frosted(&tree.items)
                .iter()
                .map(|r| snap(device(r)).intersect(&whole))
                .collect();
            // A faixa que entrou já está pintada, menos o vidro cortado por
            // ela.
            for s in strips {
                let mut grown = vec![s];
                whole_glass(&mut grown, &glass);
                rects.extend(grown.into_iter().filter(|g| *g != s));
            }
            whole_glass(&mut rects, &glass);
        }
        for m in rects {
            work.painted += self.paint(tree, scale, scroll, m, glyphs);
            changed = Some(changed.map_or(m, |c| c.union(&m)));
        }
        if check_repaint() {
            self.check(tree, scale, scroll, glyphs);
        }
        (work, changed)
    }

    /// Compara o que os remendos deixaram com uma pintura do zero.
    fn check(
        &mut self,
        tree: &LayoutTree,
        scale: f32,
        scroll: (i32, i32),
        glyphs: &dyn GlyphSource,
    ) {
        let whole = Rect::new(0.0, 0.0, self.w as f32, self.h as f32);
        let had = self.px.clone();
        rush_paint::without_cache(|| self.paint(tree, scale, scroll, whole, glyphs));
        let far =
            |a: u32, b: u32| (0..4).any(|i| (a >> (8 * i) & 255).abs_diff(b >> (8 * i) & 255) > 24);
        let w = self.w as usize;
        let (mut n, mut b) = (0, (w, usize::MAX, 0, 0));
        for (i, (x, y)) in had.iter().zip(&self.px).enumerate() {
            let (cx, cy) = (i % w, i / w);
            let under = |r: &Rect| {
                let (x, y) = (cx as f32, cy as f32);
                x >= r.x && x < r.right() && y >= r.y && y < r.bottom()
            };
            if far(*x, *y) && !self.covered.iter().any(under) {
                b = (b.0.min(cx), b.1.min(cy), b.2.max(cx), b.3.max(cy));
                n += 1;
            }
        }
        if n > 0 {
            eprintln!("[repintura] {n} pixels ficaram do quadro anterior, em {b:?}");
        }
    }

    /// Desloca o conteúdo `d` linhas para cima (`d > 0`) ou para baixo.
    fn shift(&mut self, d: i32) {
        let row = self.w as usize;
        let n = d.unsigned_abs() as usize * row;
        let len = self.px.len();
        if d > 0 {
            self.px.copy_within(n..len, 0);
        } else {
            self.px.copy_within(0..len - n, n);
        }
    }

    /// O mesmo com as colunas: para a esquerda (`d > 0`) ou para a direita.
    fn shift_across(&mut self, d: i32) {
        let n = d.unsigned_abs() as usize;
        for row in self.px.chunks_exact_mut(self.w as usize) {
            let len = row.len();
            if d > 0 {
                row.copy_within(n..len, 0);
            } else {
                row.copy_within(0..len - n, n);
            }
        }
    }

    /// Pinta `r` (px físicos do buffer, alinhado) do zero. Devolve os pixels.
    fn paint(
        &mut self,
        tree: &LayoutTree,
        scale: f32,
        scroll: (i32, i32),
        r: Rect,
        glyphs: &dyn GlyphSource,
    ) -> u64 {
        let t0 = std::time::Instant::now();
        if self.clear {
            erase(&mut self.px, self.w, r);
        }
        let mut c = canvas(&mut self.px, self.w, self.h, self.clear);
        c.set_clip(r);
        if self.clear {
            c.fill_rect(r, tree.canvas);
        } else {
            // O fundo do cartão é opaco: um fundo translúcido da página fica
            // sobre branco, como na janela.
            if tree.background.a < 255 {
                c.fill_rect(r, Color::WHITE);
            }
            c.fill_rect(r, tree.background);
        }
        let (dx, dy) = (-(scroll.0 as f32), -(scroll.1 as f32));
        if r.w * r.h > 256.0 * 256.0 {
            c.draw_list_parallel(&tree.items, dx, dy, scale, glyphs);
        } else {
            c.draw_list(&tree.items, dx, dy, scale, glyphs);
        }
        c.reset_clip();
        // `RUSH_PAINT_TREE=1`: as camadas e os itens de uma pintura lenta
        // (> 3 ms, depois dos primeiros 9 s: a página já parada), até duas
        // vezes, para achar o que repinta a cada quadro.
        static TREE: std::sync::OnceLock<(bool, std::time::Instant)> = std::sync::OnceLock::new();
        let (on, start) = *TREE.get_or_init(|| {
            (
                std::env::var_os("RUSH_PAINT_TREE").is_some(),
                std::time::Instant::now(),
            )
        });
        if on
            && r.w * r.h > 100.0 * 100.0
            && start.elapsed().as_secs() >= 9
            && t0.elapsed().as_millis() > 3
        {
            use std::sync::atomic::{AtomicU32, Ordering};
            static N: AtomicU32 = AtomicU32::new(0);
            if N.fetch_add(1, Ordering::Relaxed) < 2 {
                let area = Rect::new(
                    (r.x + scroll.0 as f32) / scale,
                    (r.y + scroll.1 as f32) / scale,
                    r.w / scale,
                    r.h / scale,
                );
                eprintln!(
                    "[pintura] árvore em {r:?}:\n{}",
                    rush_paint::describe_tree(&tree.items, area)
                );
            }
        }
        (r.w * r.h) as u64
    }
}

/// Pinta a parte que rola do documento em `px` (`w`×`h` px físicos), com a
/// coluna `left` do documento na esquerda e a linha `top` no alto (captura
/// de tela).
pub fn paint_page(
    px: &mut [u32],
    (w, h): (u32, u32),
    tree: &LayoutTree,
    scale: f32,
    (left, top): (i32, i32),
    glyphs: &dyn GlyphSource,
) {
    let mut c = Canvas::new(px, w, h);
    let whole = Rect::new(0.0, 0.0, w as f32, h as f32);
    if tree.background.a < 255 {
        c.fill_rect(whole, Color::WHITE);
    }
    c.fill_rect(whole, tree.background);
    let (dx, dy) = (-(left as f32), -(top as f32));
    c.draw_list_parallel(&tree.items, dx, dy, scale, glyphs);
}

/// Tela sobre `px`, pré-multiplicada (`clear`) ou opaca.
pub fn canvas(px: &mut [u32], w: u32, h: u32, clear: bool) -> Canvas<'_> {
    if clear {
        Canvas::new_transparent(px, w, h)
    } else {
        Canvas::new(px, w, h)
    }
}

/// Zera `r` (px inteiros) de um buffer de `w` px por linha.
fn erase(px: &mut [u32], w: u32, r: Rect) {
    let w = w as usize;
    let (x0, x1) = ((r.x.max(0.0) as usize).min(w), (r.right() as usize).min(w));
    for row in px
        .chunks_exact_mut(w.max(1))
        .take(r.bottom().max(0.0) as usize)
        .skip(r.y.max(0.0) as usize)
    {
        row[x0..x1.max(x0)].fill(0);
    }
}

/// Arredonda para fora até px inteiros.
pub fn snap(r: Rect) -> Rect {
    let x0 = r.x.floor();
    let y0 = r.y.floor();
    Rect::new(x0, y0, r.right().ceil() - x0, r.bottom().ceil() - y0)
}

/// Copia `src` (`sw` px por linha), região `r` (px de `src`), para `dst`
/// (`dw` px por linha) na posição `(dx, dy)` + `r.x/y`. Recorta nos limites.
#[allow(clippy::too_many_arguments)]
pub fn blit(src: &[u32], sw: u32, r: Rect, dst: &mut [u32], dw: u32, dh: u32, dx: i32, dy: i32) {
    let sh = (src.len() / sw.max(1) as usize) as i32;
    let r = snap(r);
    let mut x0 = r.x as i32;
    let mut y0 = r.y as i32;
    let mut x1 = r.right() as i32;
    let mut y1 = r.bottom() as i32;
    x0 = x0.max(0).max(-dx);
    y0 = y0.max(0).max(-dy);
    x1 = x1.min(sw as i32).min(dw as i32 - dx);
    y1 = y1.min(sh).min(dh as i32 - dy);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let n = (x1 - x0) as usize;
    for y in y0..y1 {
        let s = y as usize * sw as usize + x0 as usize;
        let d = (y + dy) as usize * dw as usize + (x0 + dx) as usize;
        dst[d..d + n].copy_from_slice(&src[s..s + n]);
    }
}

/// `RUSH_CHECK_REPAINT=1`: confere cada quadro parcial (bem mais lento).
fn check_repaint() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("RUSH_CHECK_REPAINT").is_some())
}

/// Acrescenta a `rects`, no fim, as caixas de `glass` ([`repaint::frosted`])
/// que alguma área só pega em parte: o pedaço sai errado e a caixa inteira,
/// pintada depois, o cobre. Somar a caixa à área pintaria o que há entre as
/// duas: na atlastreino.com, um cartão que flutua repintava a janela toda.
pub fn whole_glass(rects: &mut Vec<Rect>, glass: &[Rect]) {
    let holds = |a: &Rect, b: &Rect| a.union(b) == *a;
    let meets = |a: &Rect, b: &Rect| {
        let x = a.intersect(b);
        x.w > 0.0 && x.h > 0.0
    };
    // Vidros que se cobrem vão juntos: um cortaria o outro.
    let mut boxes: Vec<Rect> = Vec::new();
    for g in glass {
        let mut g = *g;
        while let Some(i) = boxes.iter().position(|b| meets(b, &g)) {
            g = g.union(&boxes.swap_remove(i));
        }
        boxes.push(g);
    }
    boxes.retain(|g| rects.iter().any(|r| meets(r, g) && !holds(r, g)));
    rects.retain(|r| !boxes.iter().any(|g| holds(g, r)));
    rects.extend(boxes);
}

/// Junta áreas que se tocam quando a união não pinta muito mais que as
/// partes (ladrilhos de fundo, fragmentos de texto); muitas sobrando viram
/// uma só caixa envolvente.
pub fn coalesce(mut rs: Vec<Rect>) -> Vec<Rect> {
    let area = |r: &Rect| r.w * r.h;
    let mut merged = true;
    while merged && rs.len() > 1 {
        merged = false;
        let mut i = 0;
        while i < rs.len() {
            let mut j = i + 1;
            while j < rs.len() {
                let u = rs[i].union(&rs[j]);
                if area(&u) <= (area(&rs[i]) + area(&rs[j])) * 1.25 + 4096.0 {
                    rs[i] = u;
                    rs.swap_remove(j);
                    merged = true;
                } else {
                    j += 1;
                }
            }
            i += 1;
        }
    }
    if rs.len() > 24 {
        let all = rs.iter().skip(1).fold(rs[0], |a, r| a.union(r));
        return vec![all];
    }
    rs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesce_joins_neighbours_and_keeps_far_apart() {
        // Linha de ladrilhos vizinhos vira uma área; uma distante fica.
        let mut rs: Vec<Rect> = (0..10)
            .map(|i| Rect::new(i as f32 * 54.0, 0.0, 54.0, 54.0))
            .collect();
        rs.push(Rect::new(0.0, 2000.0, 10.0, 10.0));
        let out = coalesce(rs);
        assert_eq!(out.len(), 2, "{out:?}");
        assert!(out.contains(&Rect::new(0.0, 0.0, 540.0, 54.0)), "{out:?}");
    }
    use rush_engine::DisplayItem;
    use rush_gfx::{Filter, FontSpec, GlyphBitmap, Layer};

    struct NoGlyphs;
    impl GlyphSource for NoGlyphs {
        fn for_each_glyph(&self, _: &str, _: &FontSpec, _: &mut dyn FnMut(f32, &GlyphBitmap)) {}
    }

    fn page() -> LayoutTree {
        // Faixas coloridas de 10 px: cada linha do documento tem cor própria.
        let items = (0..200)
            .map(|i| DisplayItem::Rect {
                rect: Rect::new(0.0, i as f32 * 10.0, 50.0, 10.0),
                color: Color::rgb(i as u8, (i * 7) as u8, 255 - i as u8),
            })
            .collect();
        LayoutTree {
            items,
            height: 2000.0,
            width: 50.0,
            background: Color::WHITE,
            ..Default::default()
        }
    }

    fn fresh(tree: &LayoutTree, scroll: i32) -> Vec<u32> {
        let mut r = PageRaster::new();
        r.update(tree, 1, (40, 60), 1.5, (0, scroll), &[], &NoGlyphs);
        r.pixels().to_vec()
    }

    #[test]
    fn frosted_glass_is_repainted_whole() {
        // Vidro no meio da página, cortado pela faixa que entra ao rolar e
        // por um dano pequeno.
        let mut tree = page();
        let mut l = Layer::new(Rect::default());
        l.backdrop = vec![Filter::Blur(6.0)];
        l.backdrop_rect = Rect::new(5.0, 30.0, 15.0, 25.0);
        tree.items.push(DisplayItem::PushLayer(Box::new(l)));
        tree.items.push(DisplayItem::PopLayer);
        let mut r = PageRaster::new();
        for s in [0, 10, 14] {
            r.update(&tree, 1, (40, 60), 1.5, (0, s), &[], &NoGlyphs);
            assert_eq!(r.pixels(), &fresh(&tree, s)[..], "rolagem {s}");
        }
        let spot = Rect::new(8.0, 35.0, 2.0, 2.0);
        r.update(&tree, 1, (40, 60), 1.5, (0, 14), &[spot], &NoGlyphs);
        assert_eq!(r.pixels(), &fresh(&tree, 14)[..]);
        // Só a caixa cortada entra, por último; o que está dentro dela sai, e
        // dois vidros que se cobrem valem por um.
        let r = |x: f32, y: f32, w: f32, h: f32| Rect::new(x, y, w, h);
        let mut some = vec![
            r(0.0, 0.0, 4.0, 4.0),
            r(3.0, 3.0, 1.0, 1.0),
            r(50.0, 0.0, 9.0, 9.0),
        ];
        let glass = [
            r(2.0, 2.0, 6.0, 8.0),
            r(7.0, 7.0, 6.0, 8.0),
            r(51.0, 1.0, 2.0, 2.0),
            r(0.0, 80.0, 9.0, 9.0),
        ];
        whole_glass(&mut some, &glass);
        let all = [
            r(0.0, 0.0, 4.0, 4.0),
            r(50.0, 0.0, 9.0, 9.0),
            r(2.0, 2.0, 11.0, 13.0),
        ];
        assert_eq!(some, all);
        // Um dano longe do vidro, mas que o toca, não pinta o que há no meio.
        let mut tree = page();
        for y in [10.0, 40.0] {
            let mut l = Layer::new(Rect::default());
            l.backdrop = vec![Filter::Blur(3.0)];
            l.backdrop_rect = r(20.0, y, 6.0, 8.0);
            tree.items.push(DisplayItem::PushLayer(Box::new(l)));
            tree.items.push(DisplayItem::PopLayer);
        }
        let mut p = PageRaster::new();
        p.update(&tree, 1, (40, 60), 1.0, (0, 0), &[], &NoGlyphs);
        let (work, _) = p.update(
            &tree,
            1,
            (40, 60),
            1.0,
            (0, 0),
            &[r(0.0, 12.0, 21.0, 2.0)],
            &NoGlyphs,
        );
        assert_eq!(
            p.pixels(),
            &{
                let mut f = PageRaster::new();
                f.update(&tree, 1, (40, 60), 1.0, (0, 0), &[], &NoGlyphs);
                f.pixels().to_vec()
            }[..]
        );
        assert!(work.painted < 300, "{}", work.painted);
    }

    #[test]
    fn a_new_font_repaints_text_that_did_not_move() {
        struct Font(u64);
        impl GlyphSource for Font {
            fn for_each_glyph(&self, _: &str, _: &FontSpec, _: &mut dyn FnMut(f32, &GlyphBitmap)) {}
            fn version(&self) -> u64 {
                self.0
            }
        }
        let tree = page();
        let mut r = PageRaster::new();
        let mut full = |v| {
            r.update(&tree, 1, (40, 60), 1.0, (0, 0), &[], &Font(v))
                .0
                .full
        };
        assert_eq!(
            [full(1), full(1), full(2), full(2)],
            [true, false, true, false]
        );
    }

    #[test]
    fn scroll_shift_matches_full_paint() {
        let tree = page();
        let mut r = PageRaster::new();
        let (w, _) = r.update(&tree, 1, (40, 60), 1.5, (0, 0), &[], &NoGlyphs);
        assert!(w.full);
        for s in [7, 30, 29, 100, 13, 13, 500, 470] {
            let (w, _) = r.update(&tree, 1, (40, 60), 1.5, (0, s), &[], &NoGlyphs);
            assert!(w.full || w.painted < 40 * 60 || w.shifted == (0, 0));
            assert_eq!(r.pixels(), &fresh(&tree, s)[..], "rolagem {s}");
        }
        // Dano repinta só a área pedida.
        let (w, ch) = r.update(
            &tree,
            1,
            (40, 60),
            1.5,
            (0, 470),
            &[Rect::new(0.0, 320.0, 5.0, 5.0)],
            &NoGlyphs,
        );
        assert!(!w.full && w.painted < 40 * 60);
        assert!(ch.is_some());
        // Conteúdo novo: pinta tudo.
        let (w, _) = r.update(&tree, 2, (40, 60), 1.5, (0, 470), &[], &NoGlyphs);
        assert!(w.full);
    }

    #[test]
    fn sideways_scroll_matches_full_paint() {
        let items = (0..200)
            .map(|i| DisplayItem::Rect {
                rect: Rect::new((i % 20) as f32 * 10.0, (i / 20) as f32 * 20.0, 10.0, 20.0),
                color: Color::rgb(i as u8, (i * 7) as u8, 255 - i as u8),
            })
            .collect();
        let tree = LayoutTree {
            items,
            height: 200.0,
            width: 27.0,
            scroll_width: 200.0,
            background: Color::WHITE,
            ..Default::default()
        };
        let show = |r: &mut PageRaster, at| r.update(&tree, 1, (40, 60), 1.5, at, &[], &NoGlyphs);
        let mut r = PageRaster::new();
        show(&mut r, (0, 0));
        for at in [(7, 0), (30, 12), (12, 30), (200, 30), (200, 0), (190, 5)] {
            let (w, _) = show(&mut r, at);
            assert!(w.full || w.painted < 2 * 40 * 60);
            let mut fresh = PageRaster::new();
            show(&mut fresh, at);
            assert_eq!(r.pixels(), fresh.pixels(), "rolagem {at:?}");
        }
    }

    #[test]
    fn blit_clips() {
        let src: Vec<u32> = (0..16).collect();
        let mut dst = vec![0u32; 9];
        blit(
            &src,
            4,
            Rect::new(0.0, 0.0, 4.0, 4.0),
            &mut dst,
            3,
            3,
            -1,
            -1,
        );
        assert_eq!(dst, vec![5, 6, 7, 9, 10, 11, 13, 14, 15]);
    }
}
