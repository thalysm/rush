//! Ícones dos sites: um por domínio, na memória e na pasta do perfil, para
//! que favoritos, sugestões, histórico e abas ainda não carregadas mostrem o
//! ícone do site sem nenhum pedido à rede. Numa sessão privada só na memória.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use rush_gfx::{Image, Radii, Rect};

use crate::ui::Painter;

/// Lado máximo guardado (o do canal: `rush_ipc`).
const SIDE: u32 = rush_ipc::MAX_FAVICON_SIDE;
/// Quantos domínios ficam na memória e na pasta.
const KEEP: usize = 1000;

#[derive(Default)]
struct Store {
    /// `None`: já se sabe que não há arquivo.
    known: HashMap<String, Option<Entry>>,
}

struct Entry {
    image: Image,
    /// Reduzida ao tamanho em que foi pintada por último.
    fit: Option<(u32, Image)>,
}

fn lock() -> MutexGuard<'static, Store> {
    static STORE: OnceLock<Mutex<Store>> = OnceLock::new();
    STORE
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

fn dir() -> Option<PathBuf> {
    Some(crate::internal::profile_dir()?.join("favicons"))
}

fn file(host: &str) -> Option<PathBuf> {
    let ok = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-');
    let fine = !host.is_empty() && host.len() < 128 && host.chars().all(ok);
    // O prefixo evita nomes reservados do Windows (`con`, `nul.com`).
    fine.then(|| Some(dir()?.join(format!("i-{}", host.to_ascii_lowercase()))))?
}

/// Largura e altura (u32) e os pixels do motor.
fn encode(img: &Image) -> Vec<u8> {
    let head = [img.width, img.height];
    let all = head.iter().chain(&img.px);
    all.flat_map(|v| v.to_le_bytes()).collect()
}

fn decode(b: &[u8]) -> Option<Image> {
    if b.len() % 4 != 0 || b.len() > (SIDE * SIDE * 4 + 8) as usize {
        return None;
    }
    let mut words = b
        .chunks_exact(4)
        .map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]));
    let (width, height) = (words.next()?, words.next()?);
    let fine = (1..=SIDE).contains(&width) && (1..=SIDE).contains(&height);
    let px: Vec<u32> = words.collect();
    (fine && px.len() == (width * height) as usize).then_some(Image { width, height, px })
}

/// Guarda o ícone de um domínio.
pub fn put(host: &str, image: &Image) {
    let mut s = lock();
    let same = matches!(s.known.get(host), Some(Some(e)) if e.image == *image);
    if same {
        return;
    }
    if s.known.len() >= KEEP {
        s.known.clear();
    }
    let entry = Entry {
        image: image.clone(),
        fit: None,
    };
    s.known.insert(host.to_string(), Some(entry));
    drop(s);
    if let Some(f) = file(host) {
        let bytes = encode(image);
        // Fora da thread da janela.
        let _ = std::thread::Builder::new()
            .name("rush-favicon".into())
            .spawn(move || {
                if let Some(d) = f.parent() {
                    let _ = std::fs::create_dir_all(d);
                    trim(d);
                }
                let _ = std::fs::write(f, bytes);
            });
    }
}

/// Descarta os arquivos mais antigos quando a pasta passa do limite.
fn trim(dir: &std::path::Path) {
    let Ok(list) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<_> = list
        .flatten()
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    if files.len() < KEEP {
        return;
    }
    files.sort();
    for (_, p) in files.iter().take(files.len() - KEEP * 3 / 4) {
        let _ = std::fs::remove_file(p);
    }
}

impl Store {
    /// O ícone de `host`, da memória ou da pasta do perfil.
    fn entry(&mut self, host: &str) -> Option<&mut Entry> {
        if !self.known.contains_key(host) {
            let img = file(host)
                .and_then(|f| std::fs::read(f).ok())
                .and_then(|b| decode(&b));
            let entry = img.map(|image| Entry { image, fit: None });
            self.known.insert(host.to_string(), entry);
        }
        self.known.get_mut(host)?.as_mut()
    }
}

/// O desenho é quase todo escuro?
fn is_dark(rgba: &[u8]) -> bool {
    let (mut sum, mut n) = (0u64, 0u64);
    for p in rgba.chunks_exact(4).filter(|p| p[3] > 128) {
        sum += (p[0] as u64 * 3 + p[1] as u64 * 6 + p[2] as u64) / 10;
        n += 1;
    }
    n > 0 && sum / n < 70
}

/// O ícone guardado de `host` como `data:image/png` (nova aba), e se ele
/// precisa de fundo claro.
pub fn data_url(host: &str) -> Option<(String, bool)> {
    let mut s = lock();
    let img = &s.entry(host)?.image;
    let rgba = img.to_rgba8();
    let png = rush_canvas::encode_png(img.width, img.height, &rgba);
    Some((rush_canvas::png_data_url(&png), is_dark(&rgba)))
}

/// Pinta o ícone guardado de `host` num quadrado de 16 px (lógicos) com o
/// canto em `x` e o centro em `cy`. `false`: não há ícone.
pub fn paint(p: &mut Painter, x: f32, cy: f32, host: &str, alpha: f32) -> bool {
    let mut s = lock();
    let Some(e) = s.entry(host) else {
        return false;
    };
    let side = (16.0 * p.s).round().max(1.0) as u32;
    if e.fit.as_ref().map_or(true, |f| f.0 != side) {
        e.fit = Some((side, e.image.clone().downscale(side, side)));
    }
    let Some((_, img)) = &e.fit else {
        return false;
    };
    let r = Rect::new(x * p.s, (cy - 8.0) * p.s, 16.0 * p.s, 16.0 * p.s);
    p.c.draw_image(img, r, r, &Radii::default(), alpha);
    true
}

/// Esquece os ícones de um domínio, ou todos ("Limpar dados de navegação":
/// a lista de ícones também diz por onde se passou).
pub fn forget(host: Option<&str>) {
    let mut s = lock();
    match host {
        Some(h) => {
            let h = rush_core::display_host(h);
            s.known.remove(h);
            if let Some(f) = file(h) {
                let _ = std::fs::remove_file(f);
            }
        }
        None => {
            s.known.clear();
            if let Some(d) = dir() {
                let _ = std::fs::remove_dir_all(d);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_survive_the_file_format() {
        let img = Image::from_rgba8(2, 1, &[255, 0, 0, 255, 0, 0, 255, 128]);
        let b = encode(&img);
        assert_eq!(decode(&b), Some(img));
        assert_eq!(decode(&b[..b.len() - 4]), None);
        assert_eq!(decode(&b[..7]), None);
        assert_eq!(decode(&[0; 8]), None);
        assert_eq!(decode(&[255; 12]), None);
    }

    #[test]
    fn dark_icons_ask_for_a_light_plate() {
        assert!(is_dark(&[36, 41, 47, 255, 255, 255, 255, 0]));
        assert!(!is_dark(&[29, 185, 84, 255]));
        assert!(!is_dark(&[0, 0, 0, 0]));
    }

    #[test]
    fn only_plain_hosts_become_files() {
        for h in ["", "../x", "a/b", "a:80", "c\\d"] {
            assert!(file(h).is_none(), "{h}");
        }
    }
}
