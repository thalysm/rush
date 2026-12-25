//! Imagens animadas na página (GIF, WebP, APNG).
//!
//! Uma thread guarda os arquivos abertos e decodifica **um quadro à frente**
//! de cada um. Na hora marcada o quadro novo entra no lugar do anterior na
//! lista de desenho e só a área da imagem é repintada, sem layout. O que está
//! fora da tela (ou em aba escondida) para, e volta de onde parou.

use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rush_engine::{Animation, ImageDecoder};
use rush_gfx::{Affine, DisplayItem, Image, Rect};

use super::{Event, Renderer};

type Frame = (Arc<Image>, Duration);

enum Cmd {
    Open {
        id: u64,
        bytes: Arc<[u8]>,
        size: (u32, u32),
    },
    Next(u64),
    Close(u64),
}

/// Quadro pronto (ou o fim) de uma animação.
pub(super) struct Ready {
    id: u64,
    /// Quanto dura o quadro que a página já mostra (só na abertura).
    first: Option<Duration>,
    frame: Option<Frame>,
}

struct Playing {
    id: u64,
    /// Quando o próximo quadro entra.
    due: Instant,
    next: Option<Frame>,
    /// Fora da tela: espera a página rolar ou mudar.
    parked: bool,
}

#[derive(Default)]
pub(super) struct Anims {
    /// Chave da imagem na página → animação.
    playing: HashMap<String, Playing>,
    worker: Option<Sender<Cmd>>,
    last_id: u64,
}

impl Anims {
    /// Começa (ou recomeça) a animação da imagem `key`, já na tela com o
    /// primeiro quadro em `size`.
    pub fn start(&mut self, key: String, bytes: Arc<[u8]>, size: (u32, u32), tx: &Sender<Event>) {
        self.stop(&key);
        if self.worker.is_none() {
            self.worker = spawn(tx.clone());
        }
        let Some(w) = &self.worker else { return };
        self.last_id += 1;
        let id = self.last_id;
        if w.send(Cmd::Open { id, bytes, size }).is_err() {
            return;
        }
        self.playing.insert(
            key,
            Playing {
                id,
                due: Instant::now(),
                next: None,
                parked: false,
            },
        );
    }

    fn stop(&mut self, key: &str) {
        if let (Some(p), Some(w)) = (self.playing.remove(key), &self.worker) {
            let _ = w.send(Cmd::Close(p.id));
        }
    }

    /// Página trocada ou escondida: a thread sai e solta tudo.
    pub fn clear(&mut self) {
        self.playing.clear();
        self.worker = None;
    }

    pub fn ready(&mut self, r: Ready) {
        let Some(key) = self
            .playing
            .iter()
            .find(|(_, p)| p.id == r.id)
            .map(|(k, _)| k.clone())
        else {
            return;
        };
        if r.frame.is_none() {
            self.playing.remove(&key);
            return;
        }
        if let Some(p) = self.playing.get_mut(&key) {
            if let Some(d) = r.first {
                p.due = Instant::now() + d;
            }
            p.next = r.frame;
        }
    }

    /// A página rolou ou mudou: quem estava fora da tela confere de novo.
    pub fn unpark(&mut self) {
        for p in self.playing.values_mut() {
            p.parked = false;
        }
    }

    pub fn wake(&self) -> Option<Instant> {
        let waiting = |p: &&Playing| p.next.is_some() && !p.parked;
        self.playing.values().filter(waiting).map(|p| p.due).min()
    }
}

/// Uma animação aberta e o tamanho em que ela aparece.
type Open = (Box<dyn Animation>, (u32, u32));

fn spawn(tx: Sender<Event>) -> Option<Sender<Cmd>> {
    let (cmd, rx) = channel::<Cmd>();
    std::thread::Builder::new()
        .name("rush-anim".into())
        .spawn(move || {
            let mut open: HashMap<u64, Open> = HashMap::new();
            // Um arquivo estragado não derruba a página.
            let step = |a: &mut Box<dyn Animation>, (w, h): (u32, u32)| {
                std::panic::catch_unwind(AssertUnwindSafe(|| a.next(w, h)))
                    .ok()
                    .flatten()
            };
            while let Ok(c) = rx.recv() {
                let ready = match c {
                    Cmd::Close(id) => {
                        open.remove(&id);
                        continue;
                    }
                    Cmd::Open { id, bytes, size } => {
                        let mut a = rush_image::Decoder.animation(bytes);
                        let first = a.as_mut().and_then(|a| step(a, size));
                        let frame = match (&mut a, &first) {
                            (Some(a), Some(_)) => step(a, size),
                            _ => None,
                        };
                        if let (Some(a), Some(_)) = (a, &frame) {
                            open.insert(id, (a, size));
                        }
                        Ready {
                            id,
                            first: first.map(|f| f.1),
                            frame,
                        }
                    }
                    Cmd::Next(id) => {
                        let Some((a, size)) = open.get_mut(&id) else {
                            continue;
                        };
                        let frame = step(a, *size);
                        if frame.is_none() {
                            open.remove(&id);
                        }
                        Ready {
                            id,
                            first: None,
                            frame,
                        }
                    }
                };
                if tx.send(Event::Anim(ready)).is_err() {
                    break;
                }
            }
        })
        .ok()?;
    Some(cmd)
}

/// Troca nas listas de desenho as imagens de `new` (pelo endereço da atual).
/// `area` recebe onde cada troca aparece, nas coordenadas da lista: contam as
/// transformações e os filtros das camadas em volta.
pub(super) fn swap(
    items: &mut [DisplayItem],
    new: &HashMap<*const Image, Arc<Image>>,
    mut area: impl FnMut(*const Image, Rect),
) {
    // Folga dos filtros e transformação de cada camada aberta.
    let mut open: Vec<(f32, Option<Affine>)> = Vec::new();
    for item in items {
        match item.picture() {
            DisplayItem::PushLayer(l) => open.push((l.filter_margin(), l.transform)),
            DisplayItem::PopLayer => {
                open.pop();
            }
            DisplayItem::Image { image, .. } => {
                let old = Arc::as_ptr(image);
                let Some(img) = new.get(&old) else { continue };
                let r = open.iter().rev().fold(item.bounds(), |r, (margin, m)| {
                    let r = r.outset(*margin);
                    m.map_or(r, |m| m.map_rect(&r))
                });
                area(old, r);
                if let DisplayItem::Image { image, .. } = item.picture_mut() {
                    *image = img.clone();
                }
            }
            _ => {}
        }
    }
}

impl Renderer {
    /// Põe na tela os quadros vencidos.
    pub(super) fn anim_step(&mut self) {
        let now = Instant::now();
        if self.anims.wake().map_or(true, |t| t > now) || !self.can_frame() {
            return;
        }
        let (top, bottom) = {
            let Some(p) = &self.page else { return };
            (p.scroll_y, p.scroll_y + self.view.height)
        };
        let Some(p) = self.page.as_mut() else { return };
        let Some(live) = p.live.as_mut() else { return };
        let mut new = HashMap::new();
        let mut owner = HashMap::new();
        let mut gone = Vec::new();
        for (key, a) in &self.anims.playing {
            let Some((img, _)) = a.next.as_ref().filter(|_| !a.parked && a.due <= now) else {
                continue;
            };
            match p.page.images.get(key.as_str()) {
                // Outra imagem tomou o lugar, ou a memória foi recuperada.
                Some(pic) if (pic.image.width, pic.image.height) == (img.width, img.height) => {
                    let old = Arc::as_ptr(&pic.image);
                    new.insert(old, img.clone());
                    owner.insert(old, key.clone());
                }
                _ => gone.push(key.clone()),
            }
        }
        for key in gone {
            self.anims.stop(&key);
        }
        if new.is_empty() {
            return;
        }
        let tree = &mut live.tree;
        let mut seen: Vec<*const Image> = Vec::new();
        let (damage, fixed) = (&mut self.damage, &mut self.fixed_damage);
        swap(&mut tree.items, &new, |old, r| {
            if r.y < bottom && r.y + r.h > top && r.w > 0.0 && r.h > 0.0 {
                damage.push(r);
                seen.push(old);
            }
        });
        swap(&mut tree.fixed, &new, |old, r| {
            fixed.push(r);
            seen.push(old);
        });
        for (old, key) in owner {
            let Some(a) = self.anims.playing.get_mut(&key) else {
                continue;
            };
            if let (Some(img), Some(pic)) = (new.get(&old), p.page.images.get_mut(key.as_str())) {
                pic.image = img.clone();
            }
            let Some((_, delay)) = a.next.take() else {
                continue;
            };
            // Atrasado (página ocupada): segue daqui, sem correr atrás.
            a.due = (a.due + delay).max(now);
            a.parked = !seen.contains(&old);
            if let Some(w) = &self.anims.worker {
                let _ = w.send(Cmd::Next(a.id));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rush_gfx::{Layer, Radii};

    fn image(v: u32) -> Arc<Image> {
        Arc::new(Image {
            width: 1,
            height: 1,
            px: vec![v],
        })
    }

    #[test]
    fn swap_reaches_images_inside_transformed_groups() {
        let (a, b, c) = (image(1), image(2), image(3));
        let r = Rect {
            x: 10.0,
            y: 20.0,
            w: 30.0,
            h: 40.0,
        };
        let item = |img: &Arc<Image>| DisplayItem::Image {
            rect: r,
            clip: r,
            radii: Radii::ZERO,
            image: img.clone(),
            alpha: 1.0,
        };
        let mut l = Layer::new(r);
        l.transform = Some(Affine::translate(100.0, 0.0));
        let mut items = vec![
            item(&a),
            DisplayItem::PushLayer(Box::new(l)),
            item(&a),
            item(&b),
            DisplayItem::PopLayer,
        ];
        let new = HashMap::from([(Arc::as_ptr(&a), c.clone())]);
        let mut areas = Vec::new();
        swap(&mut items, &new, |_, r| areas.push(r.x));
        assert_eq!(areas, [10.0, 110.0]);
        let shown: Vec<u32> = items
            .iter()
            .filter_map(|i| match i {
                DisplayItem::Image { image, .. } => Some(image.px[0]),
                _ => None,
            })
            .collect();
        assert_eq!(shown, [3, 3, 2]);
    }
}
