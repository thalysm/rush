//! Captura de tela no processo da página: congelar, achar o elemento sob o
//! ponteiro e rasterizar o documento em faixas.
//!
//! O trabalho anda uma faixa por volta do laço principal: o batimento e o
//! cancelamento são atendidos no meio de uma página de 30 000 px. Os pixels
//! saem na resolução da tela (DPI e zoom), da mesma display list que a
//! página mostra.

use super::*;
use rush_ipc::{ShotCmd, ShotEvent, MAX_SHOT_AREA, MAX_SHOT_HEIGHT, SHOT_BAND_ROWS};

/// Espera total pelas imagens que faltavam (preguiçosas ou descartadas).
const IMAGES_WAIT: Duration = Duration::from_secs(10);
/// Rodadas de busca: imagens carregadas mudam a altura e revelam outras.
const IMAGE_ROUNDS: u32 = 4;
/// Teto de bitmaps decodificados durante uma captura.
const CAPTURE_IMAGE_BUDGET: usize = 512 << 20;

#[derive(Default)]
pub(super) struct Shot {
    /// Quando a página congelou.
    frozen: Option<Instant>,
    job: Option<Job>,
    /// Último quadro de vídeo recebido durante o congelamento, por mídia.
    held: HashMap<u32, (u32, u32, Vec<u8>)>,
}

struct Job {
    id: u32,
    full: bool,
    /// Faixa pedida (px CSS do documento).
    y: f32,
    h: f32,
    stage: Stage,
}

enum Stage {
    Images { round: u32, deadline: Instant },
    Paint(Paint),
}

struct Paint {
    width: u32,
    height: u32,
    /// Linha do documento (px físicos) em que a imagem começa.
    top: u32,
    next: u32,
    fixed: Vec<FixedPart>,
}

/// Um pedaço da camada `fixed`: o recorte (px físicos da imagem) e onde a
/// janela fica dentro dela.
#[derive(Clone, Copy, Debug, PartialEq)]
struct FixedPart {
    clip: Rect,
    dy: f32,
}

impl Shot {
    pub(super) fn frozen(&self) -> bool {
        self.frozen.is_some()
    }

    /// Instante em que o relógio da página parou.
    pub(super) fn frozen_at(&self) -> Option<Instant> {
        self.frozen
    }

    /// Com o documento em pintura, a árvore está no estado da captura e
    /// nenhum quadro sai para a janela.
    pub(super) fn painting(&self) -> bool {
        matches!(
            self.job,
            Some(Job {
                stage: Stage::Paint(_),
                ..
            })
        )
    }

    /// Há trabalho para já?
    pub(super) fn wake(&self) -> Option<Instant> {
        self.job.as_ref().map(|j| match &j.stage {
            Stage::Images { deadline, .. } => {
                (*deadline).min(Instant::now() + Duration::from_millis(40))
            }
            Stage::Paint(_) => Instant::now(),
        })
    }

    /// Guarda um quadro de vídeo que chegou com a página congelada.
    pub(super) fn hold_frame(&mut self, id: u32, w: u32, h: u32, rgba: Vec<u8>) {
        self.held.insert(id, (w, h, rgba));
    }
}

impl Renderer {
    pub(super) fn shot_command(&mut self, c: ShotCmd) {
        match c {
            ShotCmd::Freeze => {
                if self.shot.frozen.is_none() {
                    // A rolagem animada para onde está.
                    if let Some(p) = self.page.as_mut() {
                        p.scroll.jump(p.scroll_y);
                        p.across.jump(p.scroll_x);
                    }
                    self.shot.frozen = Some(Instant::now());
                }
            }
            ShotCmd::Release => self.shot_release(),
            ShotCmd::Pick { seq, x, y } => {
                let rect = self.shot_pick(x, y);
                self.out
                    .send(&ToBrowser::Shot(ShotEvent::Picked { seq, rect }));
            }
            ShotCmd::Capture { id, full, y, h } => {
                self.shot_finish();
                if self.page.is_none() {
                    self.out
                        .send(&ToBrowser::Shot(ShotEvent::Done { id, ok: false }));
                    return;
                }
                if let Some(p) = self.page.as_mut() {
                    p.image_store.set_budget(CAPTURE_IMAGE_BUDGET);
                }
                self.shot.job = Some(Job {
                    id,
                    full,
                    y,
                    h,
                    stage: Stage::Images {
                        round: 0,
                        deadline: Instant::now() + IMAGES_WAIT,
                    },
                });
                self.shot_load_images();
            }
            ShotCmd::Cancel(id) => {
                if self.shot.job.as_ref().is_some_and(|j| j.id == id) {
                    self.shot_finish();
                }
            }
        }
    }

    /// Volta a página ao normal: o relógio das animações continua de onde
    /// parou.
    pub(super) fn shot_release(&mut self) {
        self.shot_finish();
        if let Some(t) = self.shot.frozen.take() {
            self.epoch += t.elapsed();
        }
        for (id, (w, h, rgba)) in std::mem::take(&mut self.shot.held) {
            self.message(ToRenderer::MediaFrame { id, w, h, rgba });
        }
        let _ = self.tx.send(Event::Js);
    }

    /// Encerra a captura em andamento e devolve a árvore à rolagem atual.
    fn shot_finish(&mut self) {
        if self.shot.job.take().is_none() {
            return;
        }
        if let Some(p) = self.page.as_mut() {
            p.image_store.set_budget(rush_engine::IMAGE_LRU_BUDGET);
            p.force_image_sync = true;
        }
        self.full = true;
    }

    fn shot_pick(&self, x: f32, y: f32) -> Option<[f32; 4]> {
        let p = self.page.as_ref()?;
        let live = p.live.as_ref()?;
        let (vw, vh) = (self.view.width, self.view.height);
        let mut n = self.node_at(x, y)?;
        // Ícones e trechos miúdos sobem até um bloco que valha a captura.
        while let Some(a) = live.anchor(n) {
            if a.rect.w >= 40.0 && a.rect.h >= 16.0 {
                break;
            }
            let Some(up) = p.page.doc.parent(n) else {
                break;
            };
            match live.anchor(up) {
                Some(b) if b.rect.w < vw * 0.9 || b.rect.h < vh * 0.9 => n = up,
                _ => break,
            }
        }
        let a = live.seen(&p.page.doc, self.now()).anchor(n)?;
        // A captura começa na coluna que a janela mostra.
        let (dx, dy) = if a.fixed {
            (0.0, p.scroll_y)
        } else {
            (-p.scroll_x, 0.0)
        };
        let page = Rect::new(0.0, 0.0, vw, live.tree.height.max(vh));
        let r = Rect::new(a.rect.x + dx, a.rect.y + dy, a.rect.w, a.rect.h).intersect(&page);
        (r.w >= 1.0 && r.h >= 1.0).then_some([r.x, r.y, r.w, r.h])
    }

    /// Faixa do documento que a captura cobre (px CSS).
    fn shot_range(&self) -> Option<(f32, f32)> {
        let j = self.shot.job.as_ref()?;
        let live = self.page.as_ref()?.live.as_ref()?;
        Some(if j.full {
            (0.0, live.tree.height.max(self.view.height))
        } else {
            (j.y, j.y + j.h)
        })
    }

    /// Pede o que falta das imagens da faixa (a cópia decodificada pode ter
    /// sido descartada, ou `loading="lazy"` ainda não buscou).
    fn shot_load_images(&mut self) {
        if let Some((y0, y1)) = self.shot_range() {
            self.sync_images_in(y0, y1);
        }
    }

    /// Um passo da captura; chamado a cada volta do laço.
    pub(super) fn shot_step(&mut self) {
        let Some(job) = self.shot.job.as_ref() else {
            return;
        };
        if self.page.is_none() {
            let id = job.id;
            self.shot.job = None;
            self.out
                .send(&ToBrowser::Shot(ShotEvent::Done { id, ok: false }));
            return;
        }
        match job.stage {
            Stage::Images { round, deadline } => {
                let pending = self.page.as_ref().is_some_and(|p| p.pending_images > 0);
                let late = Instant::now() >= deadline;
                if pending && !late {
                    return;
                }
                self.shot_layout();
                if !late && round + 1 < IMAGE_ROUNDS {
                    self.shot_load_images();
                    if self.page.as_ref().is_some_and(|p| p.pending_images > 0) {
                        if let Some(j) = self.shot.job.as_mut() {
                            j.stage = Stage::Images {
                                round: round + 1,
                                deadline,
                            };
                        }
                        return;
                    }
                }
                self.shot_begin();
            }
            Stage::Paint(_) => self.shot_band(),
        }
    }

    /// Layout em dia. Na página inteira, a vista é o documento todo: os
    /// `sticky` ficam na posição natural.
    fn shot_layout(&mut self) {
        let now = self.now();
        self.ensure_layout(now);
        let full = self.shot.job.as_ref().is_some_and(|j| j.full);
        let (vw, vh) = (self.view.width, self.view.height);
        let g = self.gen();
        let Some(p) = self.page.as_mut() else { return };
        let Some(live) = p.live.as_mut() else { return };
        self.fonts.set_scope(Some(p.font_owner));
        for _ in 0..2 {
            let view = if full {
                Rect::new(0.0, 0.0, vw, live.tree.height.max(vh))
            } else {
                Rect::new(p.scroll_x, p.scroll_y, vw, vh)
            };
            let up = live.frame(&p.page, now, view, &*self.fonts);
            if up.is_empty() {
                break;
            }
            if up.full {
                if let Some(js) = p.js.as_mut() {
                    js.sync_boxes(&p.page, live);
                }
            }
        }
        p.generation = g;
    }

    fn shot_begin(&mut self) {
        let s = self.view.scale;
        let (vw, vh) = (self.view.width, self.view.height);
        let width = self
            .surface
            .as_ref()
            .map_or((vw * s).round() as u32, |x| x.size().0)
            .clamp(1, rush_ipc::MAX_SIDE);
        let Some((y0, y1)) = self.shot_range() else {
            self.shot_fail();
            return;
        };
        let top = (y0 * s).round().max(0.0) as u32;
        let wanted = ((y1 * s).round() as u32).saturating_sub(top).max(1);
        let height = height_limit(width, wanted);
        let Some(job) = self.shot.job.as_mut() else {
            return;
        };
        let fixed = match self.page.as_ref().and_then(|p| Some((p, p.live.as_ref()?))) {
            Some((_, l)) if l.tree.fixed.is_empty() => Vec::new(),
            Some((p, _)) if !job.full => vec![FixedPart {
                clip: Rect::new(0.0, 0.0, width as f32, height as f32),
                dy: (p.scroll_y * s).round() - top as f32,
            }],
            Some((p, l)) => {
                let (upper, bottom) = fixed_boxes(p, l, vh);
                fixed_parts(&upper, &bottom, (vw, vh), s, (width, height))
            }
            None => Vec::new(),
        };
        self.out.send(&ToBrowser::Shot(ShotEvent::Begin {
            id: job.id,
            width,
            height,
            top,
            wanted,
        }));
        job.stage = Stage::Paint(Paint {
            width,
            height,
            top,
            next: 0,
            fixed,
        });
    }

    fn shot_fail(&mut self) {
        if let Some(id) = self.shot.job.as_ref().map(|j| j.id) {
            self.shot_finish();
            self.out
                .send(&ToBrowser::Shot(ShotEvent::Done { id, ok: false }));
        }
    }

    fn shot_band(&mut self) {
        let s = self.view.scale;
        let Some(job) = self.shot.job.as_mut() else {
            return;
        };
        let id = job.id;
        let Stage::Paint(b) = &mut job.stage else {
            return;
        };
        let Some((p, live)) = self.page.as_ref().and_then(|p| Some((p, p.live.as_ref()?))) else {
            self.shot_fail();
            return;
        };
        self.fonts.set_scope(Some(p.font_owner));
        let rows = SHOT_BAND_ROWS.min(b.height - b.next);
        let y = b.next;
        let mut px = vec![0u32; b.width as usize * rows as usize];
        raster::paint_page(
            &mut px,
            (b.width, rows),
            &live.tree,
            s,
            (p.scroll_px(s).0, (b.top + y) as i32),
            &*self.fonts,
        );
        if !b.fixed.is_empty() {
            let mut c = Canvas::new(&mut px, b.width, rows);
            let band = Rect::new(0.0, 0.0, b.width as f32, rows as f32);
            for part in &b.fixed {
                let clip = part.clip.translate(0.0, -(y as f32)).intersect(&band);
                if clip.w <= 0.0 || clip.h <= 0.0 {
                    continue;
                }
                c.set_clip(clip);
                c.draw_list(&live.tree.fixed, 0.0, part.dy - y as f32, s, &*self.fonts);
            }
            c.reset_clip();
        }
        let (size, at) = ((b.width, rows), (p.scroll_px(s).0, (b.top + y) as i32));
        let slots = frames::slots(&p.page, None, &live.tree, s, at, size);
        if !slots.is_empty() {
            let band = Rect::new(0.0, 0.0, b.width as f32, rows as f32);
            frames::planes(
                &mut px,
                b.width,
                &[band],
                &slots,
                &live.tree,
                s,
                at,
                &self.fonts,
                false,
            );
            if y == 0 {
                let whole = (b.width, b.height);
                let slots = frames::slots(&p.page, None, &live.tree, s, at, whole);
                self.out
                    .send(&ToBrowser::Frames(rush_ipc::frames::FrameOut::Layout {
                        opaque: true,
                        capture: true,
                        slots,
                    }));
            }
        }
        b.next += rows;
        let done = b.next >= b.height;
        let width = b.width;
        self.out.send(&ToBrowser::Shot(ShotEvent::Band {
            id,
            width,
            y,
            pixels: px,
        }));
        if done {
            self.shot_finish();
            self.out
                .send(&ToBrowser::Shot(ShotEvent::Done { id, ok: true }));
        }
    }
}

/// Altura que cabe nos tetos da captura.
fn height_limit(width: u32, wanted: u32) -> u32 {
    let by_area = (MAX_SHOT_AREA / width.max(1) as u64) as u32;
    wanted.min(MAX_SHOT_HEIGHT).min(by_area).max(1)
}

/// Caixas dos elementos `fixed` (px CSS da janela): as presas ao alto e as
/// presas ao rodapé.
fn fixed_boxes(p: &PageState, live: &Live, vh: f32) -> (Vec<Rect>, Vec<Rect>) {
    let (mut upper, mut bottom) = (Vec::new(), Vec::new());
    for (&n, a) in live.anchors() {
        if !a.fixed || a.rect.w <= 0.0 || a.rect.h <= 0.0 || !p.page.doc.is_connected(n) {
            continue;
        }
        let Some(st) = live.styles().get(n) else {
            continue;
        };
        if st.position != rush_style::Position::Fixed {
            continue;
        }
        let r = a.rect;
        // Fora da janela (menus recolhidos) não conta para nenhum lado.
        if r.y >= vh || r.y + r.h <= 0.0 {
            continue;
        }
        if r.y + r.h / 2.0 > vh / 2.0 && r.h < vh * 0.6 {
            bottom.push(r);
        } else {
            upper.push(r);
        }
    }
    (upper, bottom)
}

/// Onde desenhar a camada `fixed` numa página inteira: cada elemento uma
/// vez só, o que é do alto no começo e o que é do rodapé no fim. A camada é
/// uma lista única; a separação é por recorte, e só vale se as duas partes
/// não se sobrepõem.
fn fixed_parts(
    upper: &[Rect],
    bottom: &[Rect],
    (vw, vh): (f32, f32),
    s: f32,
    (w, h): (u32, u32),
) -> Vec<FixedPart> {
    let (w, h) = (w as f32, h as f32);
    let whole = FixedPart {
        clip: Rect::new(0.0, 0.0, w, h),
        dy: 0.0,
    };
    // Sombras e contornos passam da caixa.
    const HALO: f32 = 24.0;
    let window = Rect::new(0.0, 0.0, vw, vh);
    let Some(low) = bottom
        .iter()
        .map(|r| r.outset(HALO).intersect(&window))
        .reduce(|a, b| a.union(&b))
    else {
        return vec![whole];
    };
    let overlaps = upper.iter().any(|r| {
        let x = r.intersect(&low);
        x.w > 0.0 && x.h > 0.0
    });
    let shift = h - (vh * s).round();
    if overlaps || shift <= 1.0 {
        return vec![whole];
    }
    let px = raster::snap(Rect::new(low.x * s, low.y * s, low.w * s, low.h * s));
    let mut parts = vec![FixedPart {
        clip: px.translate(0.0, shift),
        dy: shift,
    }];
    // O resto da janela, em volta da parte de baixo.
    let bot = (vh * s).round();
    for clip in [
        Rect::new(0.0, 0.0, w, px.y),
        Rect::new(0.0, px.y, px.x, px.h),
        Rect::new(px.right(), px.y, w - px.right(), px.h),
        Rect::new(0.0, px.bottom(), w, bot - px.bottom()),
    ] {
        if clip.w > 0.0 && clip.h > 0.0 {
            parts.push(FixedPart { clip, dy: 0.0 });
        }
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn height_respects_side_and_area_limits() {
        assert_eq!(height_limit(1920, 5000), 5000);
        assert_eq!(height_limit(1920, 90_000), MAX_SHOT_HEIGHT);
        assert!(height_limit(8000, 90_000) as u64 * 8000 <= MAX_SHOT_AREA);
        assert_eq!(height_limit(100, 0), 1);
    }

    #[test]
    fn fixed_bars_are_drawn_once_each_at_their_end() {
        let top = [Rect::new(0.0, 0.0, 800.0, 60.0)];
        let low = [Rect::new(0.0, 540.0, 800.0, 60.0)];
        let parts = fixed_parts(&top, &low, (800.0, 600.0), 1.0, (800, 4000));
        // A barra de baixo termina no fim do documento.
        assert_eq!(parts[0].dy, 3400.0);
        assert_eq!(parts[0].clip.bottom(), 4000.0);
        // Nenhuma outra parte cobre a área dela na primeira janela.
        for p in &parts[1..] {
            assert_eq!(p.dy, 0.0);
            assert!(p.clip.bottom() <= 540.0, "{p:?}");
        }
        // Só cabeçalho, documento de uma janela ou camadas sobrepostas:
        // uma parte inteira, no alto.
        let cover = [Rect::new(0.0, 0.0, 800.0, 600.0)];
        for (u, b, h) in [
            (&top, &[][..], 4000),
            (&top, &low[..], 600),
            (&cover, &low[..], 4000),
        ] {
            let p = fixed_parts(u, b, (800.0, 600.0), 1.0, (800, h));
            assert_eq!(p.len(), 1);
            assert_eq!(p[0].dy, 0.0);
        }
    }
}
