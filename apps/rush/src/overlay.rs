//! Vídeos protegidos (PlayReady) na janela, por DirectComposition.
//!
//! O vídeo protegido não passa pela janela pintada por CPU: o Media Engine
//! apresenta num swap chain que só o compositor do sistema lê
//! (`rush-mfplayer`). Aqui a janela liga esse swap chain a um visual por
//! cima dela, exatamente no retângulo do `<video>`:
//!
//! - **Quem toca** (o lado da mídia, na thread do host da aba) cria o
//!   `ProtectedPlayer` e o publica com [`register`] (host + id da mídia);
//!   ao encerrar, [`unregister`].
//! - **A posição** vem do mesmo lugar dos vídeos compostos pela janela: a
//!   lista `Frame::videos` que o renderer manda a cada quadro
//!   (`VideoLayer { id, dest, clip, overlay }`, px da superfície da página).
//!   A janela soma a origem do cartão e chama [`ProtectedOverlays::sync`]
//!   depois de cada quadro: rolagem, recorte, zoom e redimensionamento
//!   chegam assim, sem mensagem nova.
//! - **O que fica por cima** do vídeo (controles e legendas que a página
//!   pinta, a camada `overlay` do `VideoLayer`) vira uma superfície acima do
//!   swap chain. Interface do navegador que cobre o cartão (menu de
//!   contexto, busca, autocompletar) entra nessa camada como pixels opacos
//!   do quadro da janela.
//! - **Tela cheia**: o `<video>` em tela cheia ocupa o cartão inteiro; o
//!   caminho é o mesmo (o retângulo é o do cartão e o motor encaixa o vídeo
//!   com faixas pretas).
//! - Só a aba ativa aparece; janela coberta ou minimizada esconde tudo.
//!
//! Sem vídeo protegido registrado o custo é uma leitura atômica por quadro:
//! nada do DirectComposition é criado.

use std::collections::HashMap;
use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};
use std::sync::Mutex;

use rush_mfplayer::{OverlayHost, Placement, PlayerControl};

/// Players protegidos publicados, por (host da aba, id da mídia).
static PLAYERS: Mutex<Vec<((u64, u32), PlayerControl)>> = Mutex::new(Vec::new());
/// Quantos há (para o caminho rápido sem trava).
static COUNT: AtomicUsize = AtomicUsize::new(0);
/// A janela do navegador (`HWND`), para a proteção da saída (HDCP/OPM)
/// que o player protegido pede ao sistema. Zero: ainda sem janela.
static WINDOW: AtomicIsize = AtomicIsize::new(0);

/// A janela do navegador, se já existe.
pub fn window() -> Option<isize> {
    match WINDOW.load(Ordering::Relaxed) {
        0 => None,
        h => Some(h),
    }
}

/// Publica o player protegido do `<video>` `media` da aba servida por
/// `host` (o `Host::id`). Chame quando o player for criado (antes do
/// primeiro quadro, para a janela já reservar o lugar).
pub fn register(host: u64, media: u32, control: PlayerControl) {
    if let Ok(mut v) = PLAYERS.lock() {
        v.retain(|(k, _)| *k != (host, media));
        v.push(((host, media), control));
        COUNT.store(v.len(), Ordering::Relaxed);
    }
}

/// Retira o player (encerrado, navegação, aba fechada).
pub fn unregister(host: u64, media: u32) {
    if let Ok(mut v) = PLAYERS.lock() {
        v.retain(|(k, _)| *k != (host, media));
        COUNT.store(v.len(), Ordering::Relaxed);
    }
}

/// Retira todos os players de um host (o processo da página acabou).
pub fn unregister_host(host: u64) {
    if let Ok(mut v) = PLAYERS.lock() {
        v.retain(|(k, _)| k.0 != host);
        COUNT.store(v.len(), Ordering::Relaxed);
    }
}

/// Se o `<video>` é tocado pelo caminho protegido (a janela não tem
/// quadros dele para compor).
pub fn is_protected(host: u64, media: u32) -> bool {
    COUNT.load(Ordering::Relaxed) > 0
        && PLAYERS
            .lock()
            .map(|v| v.iter().any(|(k, _)| *k == (host, media)))
            .unwrap_or(false)
}

/// Algum vídeo protegido do host está tocando (nem pausado nem no fim)?
pub fn is_playing(host: u64) -> bool {
    COUNT.load(Ordering::Relaxed) > 0
        && PLAYERS
            .lock()
            .map(|v| {
                v.iter().any(|(k, c)| {
                    k.0 == host && {
                        let st = c.state();
                        !st.paused && !st.ended
                    }
                })
            })
            .unwrap_or(false)
}

/// Um `<video>` da aba ativa, em px físicos da janela.
pub struct VideoBox<'a> {
    pub media: u32,
    /// Caixa do conteúdo (`VideoLayer::dest` + origem do cartão).
    pub dest: [f32; 4],
    /// Parte visível (`VideoLayer::clip` + origem, cortada no cartão).
    pub clip: [f32; 4],
    /// O que a página pinta por cima (pré-multiplicado, tamanho do
    /// recorte) e um número que muda quando a camada muda.
    pub cover: Option<(&'a [u32], u32, u32)>,
    pub cover_gen: u64,
}

/// O quadro da janela, para copiar a interface que cobre o vídeo.
pub struct WindowPixels<'a> {
    pub px: &'a [u32],
    pub width: u32,
    pub height: u32,
    /// Retângulos (px físicos) da interface do navegador desenhada sobre o
    /// cartão neste quadro.
    pub occluders: &'a [[f32; 4]],
}

struct Shown {
    output: (u32, u32),
    cover_key: Option<(u64, u32, u32)>,
    /// A cobertura incluiu interface do navegador (refazer a cada quadro).
    occluded: bool,
}

/// Estado da janela: a árvore do DirectComposition e o que está nela.
#[derive(Default)]
pub struct ProtectedOverlays {
    host: Option<OverlayHost>,
    /// A criação falhou (sem DirectComposition): não tenta de novo.
    failed: bool,
    shown: HashMap<(u64, u32), Shown>,
}

impl ProtectedOverlays {
    pub fn new() -> Self {
        Self::default()
    }

    /// Acerta os visuais com os vídeos da aba ativa (`active`: o `Host::id`
    /// dela; `None` ou `visible = false` esconde tudo). Chame depois de cada
    /// quadro da janela.
    pub fn sync(
        &mut self,
        hwnd: isize,
        active: Option<u64>,
        visible: bool,
        videos: &[VideoBox<'_>],
        window: &WindowPixels<'_>,
    ) {
        WINDOW.store(hwnd, Ordering::Relaxed);
        if COUNT.load(Ordering::Relaxed) == 0 && self.host.is_none() {
            return;
        }
        let players: Vec<((u64, u32), PlayerControl)> =
            PLAYERS.lock().map(|v| v.clone()).unwrap_or_default();
        // Soltos os que não existem mais.
        let gone: Vec<(u64, u32)> = self
            .shown
            .keys()
            .filter(|k| !players.iter().any(|(p, _)| p == *k))
            .copied()
            .collect();
        for k in gone {
            self.shown.remove(&k);
            if let Some(h) = self.host.as_mut() {
                h.remove(key(k));
            }
        }
        if players.is_empty() {
            self.host = None;
            return;
        }
        if self.host.is_none() && !self.failed {
            match OverlayHost::new(hwnd) {
                Ok(h) => self.host = Some(h),
                Err(e) => {
                    eprintln!("rush: sobreposição de vídeo protegido indisponível: {e}");
                    self.failed = true;
                }
            }
        }
        let Some(host) = self.host.as_mut() else {
            return;
        };
        let mut placed = Vec::new();
        if let (Some(active), true) = (active, visible) {
            for v in videos {
                let k = (active, v.media);
                let Some((_, control)) = players.iter().find(|(p, _)| *p == k) else {
                    continue;
                };
                let state = control.state();
                if let Some(s) = state.surface.as_ref() {
                    if let Err(e) = host.set_surface(key(k), s) {
                        eprintln!("rush: vídeo protegido: {e}");
                        continue;
                    }
                }
                // O motor apresenta no tamanho da caixa (px físicos).
                let out = (
                    v.dest[2].round().max(1.0) as u32,
                    v.dest[3].round().max(1.0) as u32,
                );
                let shown = self.shown.entry(k).or_insert(Shown {
                    output: (0, 0),
                    cover_key: None,
                    occluded: false,
                });
                if shown.output != out {
                    shown.output = out;
                    control.set_output_size(out.0, out.1);
                }
                let _ = host.place(
                    key(k),
                    Placement {
                        dest: v.dest,
                        clip: v.clip,
                        visible: true,
                    },
                );
                update_cover(host, key(k), shown, v, window);
                placed.push(k);
            }
        }
        for k in self.shown.keys() {
            if !placed.contains(k) {
                let _ = host.hide(key(*k));
            }
        }
        if let Err(e) = host.commit() {
            eprintln!("rush: vídeo protegido: {e}");
        }
    }
}

fn key(k: (u64, u32)) -> u64 {
    (k.0 << 32) ^ k.1 as u64
}

/// Recorte de `a` por `b` (`[x, y, w, h]`), ou `None` se não se tocam.
fn intersect(a: [f32; 4], b: [f32; 4]) -> Option<[f32; 4]> {
    let x0 = a[0].max(b[0]);
    let y0 = a[1].max(b[1]);
    let x1 = (a[0] + a[2]).min(b[0] + b[2]);
    let y1 = (a[1] + a[3]).min(b[1] + b[3]);
    (x1 > x0 && y1 > y0).then_some([x0, y0, x1 - x0, y1 - y0])
}

/// A camada por cima do vídeo: a da página e, onde a interface do
/// navegador cobre o vídeo, os pixels do quadro da janela.
fn update_cover(
    host: &mut OverlayHost,
    id: u64,
    shown: &mut Shown,
    v: &VideoBox<'_>,
    window: &WindowPixels<'_>,
) {
    let cw = v.clip[2].round().max(0.0) as u32;
    let ch = v.clip[3].round().max(0.0) as u32;
    let hits: Vec<[f32; 4]> = window
        .occluders
        .iter()
        .filter_map(|o| intersect(*o, v.clip))
        .collect();
    if hits.is_empty() {
        let k = v.cover.map(|(_, w, h)| (v.cover_gen, w, h));
        if k == shown.cover_key && !shown.occluded {
            return;
        }
        shown.cover_key = k;
        shown.occluded = false;
        let _ = host.set_cover(id, v.cover);
        return;
    }
    // Com interface por cima: monta a camada inteira (raro e passageiro:
    // menus e barras abertos sobre o vídeo).
    if cw == 0 || ch == 0 {
        return;
    }
    let mut px = match v.cover {
        Some((src, w, h)) if (w, h) == (cw, ch) => src.to_vec(),
        _ => vec![0u32; (cw * ch) as usize],
    };
    let (ox, oy) = (v.clip[0].round() as i64, v.clip[1].round() as i64);
    for r in hits {
        let x0 = r[0].round() as i64;
        let y0 = r[1].round() as i64;
        let x1 = (r[0] + r[2]).round() as i64;
        let y1 = (r[1] + r[3]).round() as i64;
        for y in y0.max(0)..y1.min(window.height as i64) {
            for x in x0.max(0)..x1.min(window.width as i64) {
                let (cx, cy) = (x - ox, y - oy);
                if cx < 0 || cy < 0 || cx >= cw as i64 || cy >= ch as i64 {
                    continue;
                }
                let src = window.px[(y as usize) * window.width as usize + x as usize];
                px[cy as usize * cw as usize + cx as usize] = 0xFF00_0000 | (src & 0x00FF_FFFF);
            }
        }
    }
    shown.cover_key = None;
    shown.occluded = true;
    let _ = host.set_cover(id, Some((&px, cw, ch)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intersection() {
        assert_eq!(
            intersect([0.0, 0.0, 10.0, 10.0], [5.0, 5.0, 10.0, 10.0]),
            Some([5.0, 5.0, 5.0, 5.0])
        );
        assert_eq!(
            intersect([0.0, 0.0, 10.0, 10.0], [10.0, 0.0, 5.0, 5.0]),
            None
        );
    }

    #[test]
    fn registry_round_trip() {
        assert!(!is_protected(77, 1));
        assert_eq!(key((1, 2)), (1 << 32) ^ 2);
        unregister_host(77);
        assert!(!is_protected(77, 1));
    }
}
