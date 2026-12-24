//! Localizar na página (`Ctrl+F`): a busca em si é de `rush_layout::find`;
//! aqui ficam a ocorrência atual, a rolagem até ela e o destaque.

use rush_ipc::{FindCmd, FindNote, MAX_FIND_MARKS, MAX_FIND_QUERY};
use rush_layout::find::Found;
use rush_unicode::search::Options;

use super::*;

/// A página mudou: busca de novo no máximo a cada tanto.
const REFRESH: Duration = Duration::from_millis(400);

const MARK: [u32; 3] = [255, 226, 80];
const CURRENT: [u32; 3] = [255, 150, 50];

#[derive(Default)]
pub(super) struct Find {
    query: String,
    options: Options,
    found: Vec<Found>,
    current: Option<usize>,
    /// Layout em que `found` foi achado, e quando.
    generation: u64,
    at: Option<Instant>,
}

impl Find {
    fn note(&self, height: f32) -> FindNote {
        let mut marks: Vec<u16> = Vec::new();
        for f in self.found.iter().filter(|f| !f.fixed) {
            let y = f.rects[0].y / height.max(1.0) * 65535.0;
            // Uma marca a cada 1/1024 da altura já enche a barra.
            let y = y.clamp(0.0, 65535.0) as u16 / 64 * 64;
            marks.push(y);
        }
        marks.sort_unstable();
        marks.dedup();
        marks.truncate(MAX_FIND_MARKS);
        FindNote::Count {
            current: self.current.map_or(0, |i| i as u32 + 1),
            total: self.found.len() as u32,
            marks,
        }
    }
}

/// Refaz a busca no layout atual.
fn search(p: &mut PageState, fonts: &Fonts) {
    fonts.set_scope(Some(p.font_owner));
    let f = &mut p.find;
    f.found = p.live.as_ref().map_or_else(Vec::new, |l| {
        rush_layout::find::find(&l.tree, fonts, &f.query, f.options)
    });
    f.generation = p.generation;
    f.at = Some(Instant::now());
}

/// Clareia ou escurece o fundo para a cor `to`, com a letra sempre escura
/// por cima: legível em página clara e escura.
fn mark(px: &mut [u32], pw: usize, r: Rect, to: [u32; 3]) {
    let (x0, x1) = (r.x as usize, r.right() as usize);
    let (y0, y1) = (r.y as usize, r.bottom() as usize);
    let light = |v: u32| {
        let (r, g, b) = (v >> 16 & 255, v >> 8 & 255, v & 255);
        (r * 54 + g * 183 + b * 19) >> 8
    };
    // O fundo é o tom mais comum da caixa.
    let mut tones = [0u32; 32];
    for y in y0..y1 {
        for v in &px[y * pw + x0..y * pw + x1] {
            tones[(light(*v) >> 3) as usize] += 1;
        }
    }
    let top = (0..32).max_by_key(|i| tones[*i]).unwrap_or(31) as u32;
    let back = top * 8 + 4;
    let span = back.max(255 - back);
    for y in y0..y1 {
        for v in &mut px[y * pw + x0..y * pw + x1] {
            // 0: fundo; 255: letra.
            let ink = (light(*v).abs_diff(back).saturating_sub(4) * 320 / span).min(255);
            let c = |k: usize| to[k] * (255 - ink) / 255 + 16 * ink / 255;
            *v = *v & 0xff00_0000 | c(0) << 16 | c(1) << 8 | c(2);
        }
    }
}

fn on_screen(f: &Found, r: &Rect, s: f32, scroll: (f32, f32)) -> Rect {
    let (dx, dy) = if f.fixed { (0.0, 0.0) } else { scroll };
    raster::snap(Rect::new(r.x * s - dx, r.y * s - dy, r.w * s, r.h * s))
}

/// Aumenta as áreas a repintar até conterem inteiras as caixas que tocam:
/// [`mark`] descobre o fundo pela caixa toda, um pedaço dela enganaria.
pub(super) fn whole_boxes(
    p: &PageState,
    areas: &mut [Rect],
    view: Rect,
    s: f32,
    scroll: (f32, f32),
) {
    let all = p.find.found.iter();
    let boxes: Vec<Rect> = all
        .flat_map(|f| f.rects.iter().map(move |r| on_screen(f, r, s, scroll)))
        .map(|r| r.intersect(&view))
        .filter(|r| r.w > 0.0 && r.h > 0.0)
        .collect();
    for a in areas {
        loop {
            let before = *a;
            for b in &boxes {
                let hit = b.intersect(a);
                if hit.w > 0.0 && hit.h > 0.0 {
                    *a = a.union(b);
                }
            }
            if *a == before {
                break;
            }
        }
    }
}

/// Destaca as ocorrências dentro de `area` (px físicos). `fixed`: as que
/// não rolam, desenhadas depois delas.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint(
    p: &PageState,
    px: &mut [u32],
    pw: usize,
    area: Rect,
    s: f32,
    scroll: (f32, f32),
    fixed: bool,
) {
    for (i, f) in p.find.found.iter().enumerate() {
        if f.fixed != fixed {
            continue;
        }
        for r in &f.rects {
            let r = on_screen(f, r, s, scroll).intersect(&area);
            if r.w > 0.0 && r.h > 0.0 {
                let on = p.find.current == Some(i);
                mark(px, pw, r, if on { CURRENT } else { MARK });
            }
        }
    }
}

impl Renderer {
    pub(super) fn find_command(&mut self, c: FindCmd) {
        match c {
            FindCmd::Open => self.find_open(),
            FindCmd::Close => self.find_close(),
            FindCmd::Query {
                query,
                forward,
                step,
                case,
                word,
            } => self.find_query(query, Options { case, word }, forward, step),
        }
    }

    fn find_open(&mut self) {
        let Some(p) = self.page.as_ref() else { return };
        let text = p.sel_text.trim();
        // Um parágrafo selecionado não é o que se quer achar.
        if !text.is_empty() && !text.contains('\n') && text.chars().count() <= 200 {
            let text: String = text.chars().filter(|c| !c.is_control()).collect();
            if text.len() <= MAX_FIND_QUERY {
                self.out.send(&ToBrowser::Find(FindNote::Seed(text)));
            }
        }
    }

    fn find_close(&mut self) {
        if self.pdf.is_some() {
            self.pdf_find("", Options::default(), true, false);
            return;
        }
        let Some(p) = self.page.as_mut() else { return };
        let f = std::mem::take(&mut p.find);
        let hit = f.current.and_then(|i| f.found.into_iter().nth(i));
        if let Some(hit) = hit.filter(|h| !h.fixed) {
            ensure_text_runs(p, &self.fonts);
            let at = |x: f32, r: &Rect| {
                rush_engine::hit_test_text(&p.text_runs, x, r.y + r.h / 2.0, &*self.fonts)
            };
            let (first, last) = (&hit.rects[0], &hit.rects[hit.rects.len() - 1]);
            let ends = at(first.x + 0.1, first).zip(at(last.right() - 0.1, last));
            if let Some((a, b)) = ends {
                apply_page_selection(p, a, b, &self.fonts);
            }
        }
        self.full = true;
    }

    fn find_query(&mut self, query: String, options: Options, forward: bool, step: bool) {
        if self.pdf.is_some() {
            self.pdf_find(&query, options, forward, step);
            return;
        }
        let Some(p) = self.page.as_mut() else {
            let none = Find::default().note(0.0);
            self.out.send(&ToBrowser::Find(none));
            return;
        };
        let same = p.find.query == query && p.find.options == options;
        let before = p.find.current;
        if !same || !step || p.find.generation != p.generation {
            p.find.query = query;
            p.find.options = options;
            search(p, &self.fonts);
        }
        let n = p.find.found.len();
        p.find.current = match before.filter(|_| same && step) {
            _ if n == 0 => None,
            Some(c) if forward => Some((c + 1) % n),
            Some(c) => Some((c.min(n) + n - 1) % n),
            // A primeira daqui para baixo.
            None => {
                let y = p.scroll_y;
                let below = |f: &Found| f.fixed || f.rects[0].bottom() >= y;
                Some(p.find.found.iter().position(below).unwrap_or(0))
            }
        };
        let to = p.find.current.map(|i| &p.find.found[i]);
        let to = to.filter(|f| !f.fixed).map(|f| f.rects[0]);
        let across = to.filter(|r| r.x < p.scroll_x || r.right() > p.scroll_x + self.view.width);
        let to = to.filter(|r| {
            r.y < p.scroll_y + 16.0 || r.bottom() > p.scroll_y + self.view.height - 16.0
        });
        self.find_send();
        self.full = true;
        if let Some(r) = across {
            self.scroll_to_x(r.x - self.view.width * 0.35);
        }
        if let Some(r) = to {
            self.scroll_to((r.y - self.view.height * 0.35).max(0.0));
        }
    }

    fn find_send(&self) {
        if let Some(p) = &self.page {
            let h = p.live.as_ref().map_or(0.0, |l| l.tree.height);
            self.out.send(&ToBrowser::Find(p.find.note(h)));
        }
    }

    /// A página mudou com a busca aberta: conta e destaca de novo.
    pub(super) fn find_refresh(&mut self) {
        let Some(p) = self.page.as_mut() else { return };
        let f = &p.find;
        if f.query.is_empty()
            || f.generation == p.generation
            || f.at.is_some_and(|t| t.elapsed() < REFRESH)
        {
            return;
        }
        let old = std::mem::take(&mut p.find.found);
        search(p, &self.fonts);
        let n = p.find.found.len();
        p.find.current = p.find.current.filter(|_| n > 0).map(|c| c.min(n - 1));
        if p.find.current.is_none() && n > 0 {
            p.find.current = Some(0);
        }
        if p.find.found != old {
            self.full = true;
            self.find_send();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{decode_sent, test_renderer};
    use super::*;

    fn ask(r: &mut Renderer, query: &str, step: bool, case: bool) {
        r.message(ToRenderer::Find(FindCmd::Query {
            query: query.into(),
            forward: true,
            step,
            case,
            word: false,
        }));
    }

    fn counts(sent: &Arc<Mutex<Vec<u8>>>) -> Vec<(u32, u32)> {
        let buf = std::mem::take(&mut *sent.lock().unwrap());
        let all = decode_sent(&buf).into_iter();
        all.filter_map(|m| match m {
            ToBrowser::Find(FindNote::Count { current, total, .. }) => Some((current, total)),
            _ => None,
        })
        .collect()
    }

    #[test]
    fn counts_steps_and_leaves_the_last_one_selected() {
        let html = "<p>uma frase <b>partida</b> e coração</p><p hidden>coração</p><p>Coracao</p>";
        let (mut r, sent) = test_renderer(html, false);
        r.maybe_frame();
        counts(&sent);
        ask(&mut r, "frase partida", false, false);
        assert_eq!(counts(&sent), [(1, 1)]);
        ask(&mut r, "coracao", false, false);
        ask(&mut r, "coracao", true, false);
        ask(&mut r, "coracao", true, false);
        assert_eq!(counts(&sent), [(1, 2), (2, 2), (1, 2)]);
        ask(&mut r, "Cor", false, true);
        assert_eq!(counts(&sent), [(1, 1)]);
        r.message(ToRenderer::Find(FindCmd::Close));
        assert_eq!(r.page.as_ref().unwrap().sel_text, "Cor");
        // Abrir de novo começa pelo que está selecionado.
        r.message(ToRenderer::Find(FindCmd::Open));
        let buf = sent.lock().unwrap().clone();
        let seed = |m: &ToBrowser| matches!(m, ToBrowser::Find(FindNote::Seed(s)) if s == "Cor");
        assert!(decode_sent(&buf).iter().any(seed));
    }

    #[test]
    fn a_match_off_to_the_side_comes_into_view() {
        let html = "<div style='width:3000px;text-align:right'>palavra</div>";
        let (mut r, _) = test_renderer(html, false);
        r.maybe_frame();
        ask(&mut r, "palavra", false, false);
        let p = r.page.as_ref().unwrap();
        let b = on_screen(
            &p.find.found[0],
            &p.find.found[0].rects[0],
            1.0,
            (p.scroll_x, 0.0),
        );
        assert!(b.x >= 0.0 && b.right() <= 800.0, "{b:?}");
    }

    #[test]
    fn a_partial_repaint_grows_to_the_whole_match() {
        let (mut r, _) = test_renderer("<p>palavra</p>", false);
        r.maybe_frame();
        ask(&mut r, "palavra", false, false);
        let p = r.page.as_ref().unwrap();
        let b = raster::snap(p.find.found[0].rects[0]);
        let view = Rect::new(0.0, 0.0, 800.0, 600.0);
        let mut areas = [
            Rect::new(b.x - 5.0, b.y + 2.0, 8.0, 3.0),
            Rect::new(400.0, 400.0, 9.0, 9.0),
        ];
        let far = areas[1];
        whole_boxes(p, &mut areas, view, 1.0, (0.0, 0.0));
        assert_eq!(areas[0].intersect(&b), b);
        assert_eq!(areas[1], far);
    }

    fn tone(v: u32) -> u32 {
        ((v >> 16 & 255) + (v >> 8 & 255) + (v & 255)) / 3
    }

    #[test]
    fn marked_text_stays_dark_on_a_bright_background() {
        for (back, ink) in [(0xffff_ffff, 0xff00_0000), (0xff10_1014, 0xffee_eeee)] {
            let mut px = vec![back; 100];
            px[44] = ink;
            mark(&mut px, 10, Rect::new(1.0, 1.0, 8.0, 8.0), MARK);
            assert_eq!(px[0], back, "fora da caixa nada muda");
            assert!(tone(px[11]) > 170 && tone(px[44]) < 40, "{back:x}");
        }
    }
}
