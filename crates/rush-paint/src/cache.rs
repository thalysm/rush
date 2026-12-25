//! Cache de bitmaps de pintura (ADR 0009/0010).
//!
//! Numa animação de transformação ou opacidade (ex. o "Ken Burns" do herói
//! de tikritica.com) só a matriz da camada muda entre quadros: o conteúdo
//! dela e o que fica por cima continuam iguais. Rasterizar tudo de novo a
//! cada quadro custa dezenas de ms; aqui guardamos:
//!
//! - o buffer (já filtrado) de cada camada viva (`Layer::live`), achado pelo
//!   dono e validado por um hash do conteúdo;
//! - o buffer pré-multiplicado das sequências de itens pintadas por cima de
//!   uma camada viva ("grupos"), validado pelo hash dos itens e da posição.
//!
//! O cache é por thread, limitado a [`BUDGET`] bytes (some o que ficou mais
//! tempo sem uso) e esquece entradas paradas há mais de [`IDLE`].

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use rush_gfx::{
    Affine, DisplayItem, Filter, Gradient, GradientKind, Image, Layer, Mask, MaskImage, Radii, Rect,
};

/// Teto de memória do cache (64 MiB). Uma troca de slide com "Ken Burns"
/// (tikritica.com) tem duas camadas de ~4,5 MiB cada (rasterizadas num
/// degrau de escala acima da tela), mais os grupos por cima: com 16 MiB
/// as entradas se expulsavam a cada quadro e tudo era rasterizado de novo
/// (~70 ms por quadro). As entradas paradas somem em [`IDLE`].
const BUDGET: usize = 64 << 20;
/// Entradas sem uso por mais que isto são soltas.
const IDLE: Duration = Duration::from_secs(3);

/// Um bitmap guardado (pixels pré-multiplicados 0xAARRGGBB).
pub(crate) struct Entry {
    /// Identidade estável entre quadros (camada ou posição do grupo).
    pub slot: u64,
    /// Hash do conteúdo e dos parâmetros de rasterização.
    pub key: u64,
    pub px: Vec<u32>,
    pub w: usize,
    pub h: usize,
    /// Canto do bitmap, nas coordenadas de quem o compõe.
    pub x: i32,
    pub y: i32,
    /// Quadro em que `key` apareceu nesta entrada.
    born: u64,
    used: Instant,
    seq: u64,
}

impl Entry {
    pub fn new(slot: u64) -> Entry {
        Entry {
            slot,
            key: 0,
            px: Vec::new(),
            w: 0,
            h: 0,
            x: 0,
            y: 0,
            born: 0,
            used: Instant::now(),
            seq: 0,
        }
    }

    /// Deixa a entrada com o conteúdo `key` cobrindo `need`. `false`: precisa
    /// ser pintada de novo, no tamanho que ela ficou.
    ///
    /// O dano de uma animação muda de lugar a cada quadro. Guardando só o
    /// pedaço de cada dano, um fundo parado era refeito sempre: o mesmo
    /// conteúdo, pedido outra vez num quadro seguinte, é pintado por inteiro
    /// (`wide`, se couber) e serve a todos os danos. Na rolagem a posição
    /// muda a chave a cada quadro, e só o pedaço pedido é pintado.
    pub fn cover(&mut self, key: u64, need: Area, wide: impl FnOnce() -> Option<Area>) -> bool {
        let known = self.key == key && self.w > 0;
        if known && self.area().holds(&need) {
            return true;
        }
        let a = match known && self.born != frame() {
            true => wide().filter(|w| w.holds(&need)).unwrap_or(need),
            false => need,
        };
        if !known {
            self.born = frame();
        }
        self.reset(key, a.w, a.h);
        (self.x, self.y) = (a.x, a.y);
        false
    }

    fn area(&self) -> Area {
        Area {
            x: self.x,
            y: self.y,
            w: self.w,
            h: self.h,
        }
    }

    /// Prepara um buffer transparente de `w`×`h` para `key` (reaproveita a
    /// alocação).
    pub fn reset(&mut self, key: u64, w: usize, h: usize) {
        self.key = key;
        self.w = w;
        self.h = h;
        self.px.clear();
        self.px.resize(w * h, 0);
    }

    fn bytes(&self) -> usize {
        self.px.capacity() * 4
    }
}

/// Pedaço de um bitmap, em px inteiros.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Area {
    pub x: i32,
    pub y: i32,
    pub w: usize,
    pub h: usize,
}

impl Area {
    fn holds(&self, o: &Area) -> bool {
        o.x >= self.x
            && o.y >= self.y
            && o.x + o.w as i32 <= self.x + self.w as i32
            && o.y + o.h as i32 <= self.y + self.h as i32
    }
}

#[derive(Default)]
struct Store {
    entries: Vec<Entry>,
    next_seq: u64,
    frame: u64,
}

/// Começa outro quadro da página: o que se repetir daqui para a frente está
/// parado enquanto outra coisa se mexe, e vale guardar por inteiro.
pub fn next_frame() {
    STORE.with(|s| s.borrow_mut().frame += 1);
}

fn frame() -> u64 {
    STORE.with(|s| s.borrow().frame)
}

thread_local! {
    static STORE: RefCell<Store> = RefCell::new(Store::default());
    static IMAGES: RefCell<(u64, Images)> = RefCell::default();
}

/// As imagens já vistas e o número de cada uma ([`image_id`]).
type Images = HashMap<*const Image, (Weak<Image>, u64)>;

/// Retira a entrada de `slot` (devolva com [`put`]). Tirar em vez de
/// emprestar deixa a pintura recursiva usar o cache enquanto isso.
pub(crate) fn take(slot: u64) -> Option<Entry> {
    STORE.with(|s| {
        let mut s = s.borrow_mut();
        let i = s.entries.iter().position(|e| e.slot == slot)?;
        Some(s.entries.swap_remove(i))
    })
}

/// Guarda (ou devolve) uma entrada e aplica os limites.
pub(crate) fn put(mut e: Entry) {
    e.used = Instant::now();
    if e.bytes() > BUDGET / 2 {
        return;
    }
    STORE.with(|s| {
        let mut s = s.borrow_mut();
        s.next_seq = s.next_seq.wrapping_add(1);
        e.seq = s.next_seq;
        s.entries.push(e);
        let mut total: usize = s.entries.iter().map(Entry::bytes).sum();
        while total > BUDGET {
            // A mais antiga (nunca a que acabou de entrar, que é a última).
            let Some((i, _)) = s
                .entries
                .iter()
                .enumerate()
                .take(s.entries.len() - 1)
                .min_by_key(|(_, e)| e.seq)
            else {
                break;
            };
            total -= s.entries.swap_remove(i).bytes();
        }
    });
}

/// Solta entradas paradas há muito tempo (chamado a cada pintura).
pub(crate) fn expire() {
    IMAGES.with(|m| m.borrow_mut().1.retain(|_, e| e.0.strong_count() > 0));
    STORE.with(|s| {
        let mut s = s.borrow_mut();
        if s.entries.is_empty() {
            return;
        }
        let now = Instant::now();
        s.entries.retain(|e| now.duration_since(e.used) < IDLE);
    });
}

/// Solta toda a memória do cache de bitmaps desta thread (janela escondida,
/// aba sem página).
pub fn release_cache() {
    STORE.with(|s| s.borrow_mut().entries = Vec::new());
}

/// Pinta com o cache vazio e devolve depois o que havia nele: a prova de que
/// um bitmap guardado ainda é o desenho certo (`RUSH_CHECK_REPAINT`).
pub fn without_cache<T>(f: impl FnOnce() -> T) -> T {
    let kept = STORE.with(|s| s.take());
    let out = f();
    STORE.with(|s| s.replace(kept));
    out
}

/// Bytes ocupados pelo cache de bitmaps desta thread.
pub fn cache_bytes() -> usize {
    STORE.with(|s| s.borrow().entries.iter().map(Entry::bytes).sum())
}

/// Um número só para cada imagem. O endereço não serve: o quadro seguinte de
/// uma animação costuma nascer onde o anterior morreu. Enquanto há um `Weak`
/// para ela, ninguém reusa o endereço nem muda os pixels no lugar.
fn image_id(img: &Arc<Image>) -> u64 {
    IMAGES.with(|m| {
        let (next, seen) = &mut *m.borrow_mut();
        let e = seen.entry(Arc::as_ptr(img)).or_insert_with(|| {
            *next += 1;
            (Arc::downgrade(img), *next)
        });
        e.1
    })
}

// ------------------------------------------------------------------ hash

/// Hash rápido (multiplicação e rotação), suficiente para validar conteúdo
/// entre quadros.
pub(crate) struct Fx(u64);

impl Fx {
    pub fn new(seed: u64) -> Fx {
        Fx(seed ^ 0x9e37_79b9_7f4a_7c15)
    }

    #[inline]
    fn add(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(0x517c_c1b7_2722_0a95);
    }

    #[inline]
    pub fn f(&mut self, v: f32) {
        self.add(v.to_bits() as u64);
    }

    pub fn rect(&mut self, r: &Rect) {
        self.add(((r.x.to_bits() as u64) << 32) | r.y.to_bits() as u64);
        self.add(((r.w.to_bits() as u64) << 32) | r.h.to_bits() as u64);
    }

    fn radii(&mut self, r: &Radii) {
        for v in r.x.iter().chain(&r.y) {
            self.f(*v);
        }
    }

    pub fn affine(&mut self, m: &Affine) {
        for v in [m.a, m.b, m.c, m.d, m.e, m.f] {
            self.f(v);
        }
    }

    fn gradient(&mut self, g: &Gradient) {
        match g.kind {
            GradientKind::Linear { angle } => {
                self.add(1);
                self.f(angle);
            }
            GradientKind::Radial { cx, cy, rx, ry } => {
                self.add(2);
                for v in [cx, cy, rx, ry] {
                    self.f(v);
                }
            }
            GradientKind::Conic { cx, cy, from_deg } => {
                self.add(3);
                for v in [cx, cy, from_deg] {
                    self.f(v);
                }
            }
        }
        self.add(u64::from(g.repeating));
        for (c, p) in &g.stops {
            c.hash(self);
            self.f(*p);
        }
    }

    fn image(&mut self, img: &Arc<Image>) {
        self.add(image_id(img));
    }

    pub fn filters(&mut self, fs: &[Filter]) {
        self.add(fs.len() as u64);
        for f in fs {
            match *f {
                Filter::Blur(v) => {
                    self.add(1);
                    self.f(v);
                }
                Filter::DropShadow(s) => {
                    self.add(2);
                    for v in [s.x, s.y, s.blur, s.spread] {
                        self.f(v);
                    }
                    s.color.hash(self);
                    self.add(s.inset as u64);
                }
                Filter::Brightness(v) => self.tag_f(3, v),
                Filter::Contrast(v) => self.tag_f(4, v),
                Filter::Grayscale(v) => self.tag_f(5, v),
                Filter::Saturate(v) => self.tag_f(6, v),
                Filter::Opacity(v) => self.tag_f(7, v),
                Filter::Invert(v) => self.tag_f(8, v),
                Filter::Sepia(v) => self.tag_f(9, v),
                Filter::HueRotate(v) => self.tag_f(10, v),
                Filter::Stroke { width, color } => {
                    self.tag_f(11, width);
                    color.hash(self);
                }
            }
        }
    }

    fn tag_f(&mut self, tag: u64, v: f32) {
        self.add(tag);
        self.f(v);
    }

    pub fn mask(&mut self, m: Option<&Mask>) {
        let Some(m) = m else {
            self.add(0);
            return;
        };
        for ml in &m.layers {
            match &ml.image {
                MaskImage::Gradient(g) => self.gradient(g),
                MaskImage::Image(i) => self.image(i),
                MaskImage::Items(list) => self.items(list),
            }
            self.add(ml.tiles.len() as u64);
            for t in &ml.tiles {
                self.rect(t);
            }
            self.rect(&ml.clip);
            ml.composite.hash(self);
            self.add(ml.luminance as u64);
        }
    }

    pub fn layer(&mut self, l: &Layer) {
        self.rect(&l.bounds);
        self.f(l.opacity);
        match &l.transform {
            Some(m) => self.affine(m),
            None => self.add(0),
        }
        self.filters(&l.filters);
        self.filters(&l.backdrop);
        self.rect(&l.backdrop_rect);
        self.radii(&l.backdrop_radii);
        match &l.clip {
            Some(c) => self.rect(c),
            None => self.add(0),
        }
        match &l.round_clip {
            Some((r, radii)) => {
                self.rect(r);
                self.radii(radii);
            }
            None => self.add(0),
        }
        l.blend.hash(self);
        self.add(l.owner as u64);
        self.add(l.live as u64);
        self.mask(l.mask.as_deref());
    }

    /// Hash de um item (camadas: só os campos da camada; os itens de dentro
    /// entram um a um por quem percorre a lista).
    pub fn item(&mut self, it: &DisplayItem) {
        match it {
            DisplayItem::Rect { rect, color } => {
                self.add(1);
                self.rect(rect);
                color.hash(self);
            }
            DisplayItem::RoundRect { rect, radii, color } => {
                self.add(2);
                self.rect(rect);
                self.radii(radii);
                color.hash(self);
            }
            DisplayItem::Border {
                rect,
                widths,
                colors,
                radii,
                lines,
            } => {
                self.add(3);
                lines.hash(self);
                self.rect(rect);
                for w in widths {
                    self.f(*w);
                }
                colors.hash(self);
                self.radii(radii);
            }
            DisplayItem::Text {
                x,
                baseline,
                text,
                font,
                color,
            } => {
                self.add(4);
                self.f(*x);
                self.f(*baseline);
                self.write(text.as_bytes());
                // `FontSpec` cresce com o tempo: o `Debug` pega todos os
                // campos.
                let _ = fmt::Write::write_fmt(self, format_args!("{font:?}"));
                color.hash(self);
            }
            DisplayItem::Gradient {
                rect,
                clip,
                radii,
                gradient,
                alpha,
            } => {
                self.add(5);
                self.rect(rect);
                self.rect(clip);
                self.radii(radii);
                self.gradient(gradient);
                self.f(*alpha);
            }
            DisplayItem::Tiles(t) => {
                self.add(((t.count.0 as u64) << 32) | t.count.1 as u64);
                self.item(&t.first);
            }
            DisplayItem::Image {
                rect,
                clip,
                radii,
                image,
                alpha,
            } => {
                self.add(6);
                self.rect(rect);
                self.rect(clip);
                self.radii(radii);
                self.image(image);
                self.f(*alpha);
            }
            DisplayItem::RoundBorder {
                rect,
                radii,
                width,
                color,
            } => {
                self.add(7);
                self.rect(rect);
                self.radii(radii);
                self.f(*width);
                color.hash(self);
            }
            DisplayItem::Clip(r) => {
                self.add(8);
                match r {
                    Some(r) => self.rect(r),
                    None => self.add(0),
                }
            }
            DisplayItem::BoxShadow {
                rect,
                radii,
                shadow,
            } => {
                self.add(9);
                self.rect(rect);
                self.radii(radii);
                for v in [shadow.x, shadow.y, shadow.blur, shadow.spread] {
                    self.f(v);
                }
                shadow.color.hash(self);
                self.add(shadow.inset as u64);
            }
            DisplayItem::PushLayer(l) => {
                self.add(10);
                self.layer(l);
            }
            DisplayItem::PopLayer => self.add(11),
            DisplayItem::Frame {
                rect,
                radii,
                id,
                opaque,
                alpha,
            } => {
                self.add(12);
                self.rect(rect);
                self.radii(radii);
                self.add(u64::from(*id) << 1 | u64::from(*opaque));
                self.f(*alpha);
            }
        }
    }

    /// Hash de uma lista inteira (com o conteúdo das camadas).
    pub fn items(&mut self, items: &[DisplayItem]) {
        self.add(items.len() as u64);
        for it in items {
            self.item(it);
        }
    }

    pub fn u64(&mut self, v: u64) {
        self.add(v);
    }
}

impl Hasher for Fx {
    fn finish(&self) -> u64 {
        // Mistura final: espalha os bits altos nos baixos.
        let mut x = self.0;
        x ^= x >> 33;
        x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
        x ^ (x >> 33)
    }

    fn write(&mut self, bytes: &[u8]) {
        let mut chunks = bytes.chunks_exact(8);
        for c in &mut chunks {
            let mut v = [0u8; 8];
            v.copy_from_slice(c);
            self.add(u64::from_le_bytes(v));
        }
        let rest = chunks.remainder();
        let mut v = [0u8; 8];
        v[..rest.len()].copy_from_slice(rest);
        self.add(u64::from_le_bytes(v) ^ ((rest.len() as u64) << 59));
    }

    fn write_u8(&mut self, v: u8) {
        self.add(v as u64);
    }

    fn write_u32(&mut self, v: u32) {
        self.add(v as u64);
    }

    fn write_u64(&mut self, v: u64) {
        self.add(v);
    }

    fn write_usize(&mut self, v: usize) {
        self.add(v as u64);
    }
}

impl fmt::Write for Fx {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.write(s.as_bytes());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rush_gfx::Color;

    fn h(items: &[DisplayItem]) -> u64 {
        let mut f = Fx::new(0);
        f.items(items);
        f.finish()
    }

    #[test]
    fn hash_sees_color_and_geometry() {
        let a = DisplayItem::Rect {
            rect: Rect::new(0.0, 0.0, 10.0, 10.0),
            color: Color::rgb(1, 2, 3),
        };
        let mut b = a.clone();
        assert_eq!(h(std::slice::from_ref(&a)), h(std::slice::from_ref(&b)));
        b.translate(0.5, 0.0);
        assert_ne!(h(std::slice::from_ref(&a)), h(&[b]));
        let mut c = a.clone();
        c.fade(0.5);
        assert_ne!(h(&[a]), h(&[c]));
    }

    #[test]
    fn store_respects_budget_and_slots() {
        release_cache();
        let mut e = Entry::new(7);
        e.reset(1, 100, 100);
        put(e);
        assert!(cache_bytes() >= 40_000);
        let e = take(7).expect("guardada");
        assert_eq!((e.key, e.w, e.h), (1, 100, 100));
        assert!(take(7).is_none(), "retirada");
        put(e);
        // Grande demais para o teto: não fica.
        let mut big = Entry::new(8);
        big.reset(1, 4096, 4096 + 16);
        put(big);
        assert!(take(8).is_none());
        release_cache();
        assert_eq!(cache_bytes(), 0);
    }

    #[test]
    fn lru_evicts_oldest_at_budget_cap() {
        release_cache();
        // Cada entrada 1024x1024 ocupa 4 MiB; o teto cabe `n` delas.
        let n = (BUDGET >> 22) as u64;
        for slot in 1..=n {
            let mut e = Entry::new(slot);
            e.reset(slot, 1024, 1024);
            put(e);
        }
        assert_eq!(cache_bytes(), BUDGET);

        // Reacessa o slot 1 para que o slot 2 passe a ser o mais antigo (LRU).
        let e1 = take(1).expect("slot 1 presente");
        put(e1);
        assert_eq!(cache_bytes(), BUDGET);

        // Mais uma entrada de 4 MiB deve despejar o slot 2 e manter o teto.
        let mut e = Entry::new(n + 1);
        e.reset(n + 1, 1024, 1024);
        put(e);
        assert_eq!(cache_bytes(), BUDGET);

        assert!(take(2).is_none(), "slot 2 (LRU) deve ter sido despejado");
        assert!(take(1).is_some(), "slot 1 re-usado deve permanecer");
        for slot in 3..=n + 1 {
            assert!(take(slot).is_some(), "slot {slot} deve permanecer");
        }

        release_cache();
        assert_eq!(cache_bytes(), 0);
    }
}
