//! Picture-in-picture: o que não depende da janela. Quem está nela, que
//! mídia não pode ir e onde ficam os botões. A janela está em `app/pip.rs`.

use std::cell::Cell;
use std::collections::HashSet;
use std::sync::Mutex;

use rush_gfx::Rect;
use rush_ipc::MediaCommandKind;

/// Mídia com `MediaKeys` (EME), por processo: o conteúdo é protegido e não
/// sai da página, diga ela o que disser.
static KEYED: Mutex<Option<HashSet<(u64, u32)>>> = Mutex::new(None);

thread_local! {
    /// Processo dono da janela aberta (só a thread das janelas olha).
    static OWNER: Cell<Option<u64>> = const { Cell::new(None) };
}

pub fn set_owner(host: Option<u64>) {
    OWNER.with(|o| o.set(host));
}

/// Algum vídeo do processo está na janela? A aba dele não dorme.
pub fn owns(host: u64) -> bool {
    OWNER.with(|o| o.get() == Some(host))
}

/// Um comando de mídia passou pelo navegador.
pub fn note(host: u64, media: u32, cmd: &MediaCommandKind) {
    let on = match cmd {
        MediaCommandKind::SetMediaKeys(k) => k.is_some(),
        MediaCommandKind::Dispose => false,
        _ => return,
    };
    let mut k = KEYED.lock().unwrap_or_else(|e| e.into_inner());
    if on {
        k.get_or_insert_with(HashSet::new).insert((host, media));
    } else if let Some(k) = k.as_mut() {
        k.remove(&(host, media));
    }
}

/// O documento do processo acabou: os números de mídia recomeçam.
pub fn forget(host: u64) {
    let mut k = KEYED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(k) = k.as_mut() {
        k.retain(|(h, _)| *h != host);
    }
}

/// Vídeo com proteção: a janela o recusa.
pub fn is_protected(host: u64, media: u32) -> bool {
    #[cfg(windows)]
    if crate::overlay::is_protected(host, media) {
        return true;
    }
    let k = KEYED.lock().unwrap_or_else(|e| e.into_inner());
    k.as_ref().is_some_and(|k| k.contains(&(host, media)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Play,
    Back,
    Mute,
    /// Voltar à aba, com o vídeo andando.
    Tab,
    Close,
}

/// Uma borda ou um canto, por onde se redimensiona (−1, 0 ou 1 por eixo).
pub type Edge = (i8, i8);

/// Menor janela em que os botões cabem (px lógicos).
pub const MIN: (f32, f32) = (240.0, 136.0);
const EDGE: f32 = 6.0;

/// Os botões numa janela de `w`×`h` px lógicos.
pub fn buttons(w: f32, h: f32) -> [(Part, Rect); 5] {
    let sq = |cx: f32, cy: f32, k: f32| Rect::new(cx - k / 2.0, cy - k / 2.0, k, k);
    let (cx, cy) = (w / 2.0, h / 2.0);
    [
        (Part::Play, sq(cx, cy, 52.0)),
        (Part::Back, sq(cx - 62.0, cy, 40.0)),
        (Part::Mute, sq(cx + 62.0, cy, 40.0)),
        (Part::Tab, sq(24.0, 24.0, 32.0)),
        (Part::Close, sq(w - 24.0, 24.0, 32.0)),
    ]
}

pub fn hit(w: f32, h: f32, x: f32, y: f32) -> Option<Part> {
    let all = buttons(w, h);
    all.iter().find(|(_, r)| r.contains(x, y)).map(|(p, _)| *p)
}

/// A borda sob o ponto; os cantos pegam um pouco mais.
pub fn edge(w: f32, h: f32, x: f32, y: f32) -> Option<Edge> {
    let side = |v: f32, end: f32, near: f32| {
        if v < near {
            -1
        } else if v >= end - near {
            1
        } else {
            0
        }
    };
    let e = (side(x, w, EDGE), side(y, h, EDGE));
    if e == (0, 0) {
        return None;
    }
    Some((side(x, w, EDGE * 2.0), side(y, h, EDGE * 2.0)))
}

/// O vídeo inteiro no meio da janela, com faixas pretas se sobrar.
pub fn fit(w: f32, h: f32, video: (u32, u32)) -> Rect {
    let (vw, vh) = (video.0.max(1) as f32, video.1.max(1) as f32);
    let k = (w / vw).min(h / vh);
    let (dw, dh) = ((vw * k).round(), (vh * k).round());
    Rect::new(((w - dw) / 2.0).round(), ((h - dh) / 2.0).round(), dw, dh)
}

/// Tamanho com que a janela nasce: a área de `area` (px) na forma do vídeo.
pub fn start_size(area: f32, video: Option<(u32, u32)>, scale: f32) -> (f32, f32) {
    let ratio = video.map_or(16.0 / 9.0, |(w, h)| w.max(1) as f32 / h.max(1) as f32);
    // Uma faixa muito fina ou muito alta não teria onde pôr os botões.
    let ratio = ratio.clamp(0.4, 3.0);
    let w = (area * ratio).sqrt();
    let (mw, mh) = (MIN.0 * scale, MIN.1 * scale);
    let k = (mw / w).max(mh / (w / ratio)).max(1.0);
    ((w * k).round(), (w * k / ratio).round())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_fit_and_do_not_overlap() {
        for (w, h) in [MIN, (400.0, 225.0), (240.0, 600.0), (1200.0, 700.0)] {
            let all = buttons(w, h);
            for (i, (p, r)) in all.iter().enumerate() {
                assert!(r.x >= 0.0 && r.y >= 0.0 && r.right() <= w && r.bottom() <= h);
                let c = (r.x + r.w / 2.0, r.y + r.h / 2.0);
                assert_eq!(hit(w, h, c.0, c.1), Some(*p));
                assert_eq!(edge(w, h, c.0, c.1), None);
                for (_, q) in &all[i + 1..] {
                    assert!(r.intersect(q).is_empty(), "{w}x{h}: {p:?}");
                }
            }
            assert_eq!(hit(w, h, w / 2.0, h - 10.0), None);
        }
    }

    #[test]
    fn edges_and_corners_resize() {
        assert_eq!(edge(400.0, 225.0, 2.0, 100.0), Some((-1, 0)));
        assert_eq!(edge(400.0, 225.0, 399.0, 218.0), Some((1, 1)));
        assert_eq!(edge(400.0, 225.0, 200.0, 224.0), Some((0, 1)));
        assert_eq!(edge(400.0, 225.0, 200.0, 100.0), None);
    }

    #[test]
    fn video_keeps_its_shape() {
        assert_eq!(
            fit(400.0, 300.0, (1920, 1080)),
            Rect::new(0.0, 38.0, 400.0, 225.0)
        );
        assert_eq!(
            start_size(400.0 * 225.0, Some((1920, 1080)), 1.0),
            (400.0, 225.0)
        );
        let (w, h) = start_size(90_000.0, Some((100, 1000)), 1.0);
        assert!(w >= MIN.0 && h >= MIN.1 && h > w, "{w}x{h}");
    }

    #[test]
    fn media_with_keys_is_refused_until_they_leave() {
        let set = |k| note(901, 7, &MediaCommandKind::SetMediaKeys(k));
        assert!(!is_protected(901, 7));
        set(Some(3));
        note(901, 7, &MediaCommandKind::Play);
        assert!(is_protected(901, 7) && !is_protected(901, 8) && !is_protected(902, 7));
        set(None);
        assert!(!is_protected(901, 7));
        set(Some(3));
        forget(901);
        assert!(!is_protected(901, 7));
    }
}
