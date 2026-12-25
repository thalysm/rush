//! Fontes da web (`@font-face`): busca em segundo plano e registro no
//! adaptador de texto, que vive na thread da interface.

use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use rush_engine::{
    FaceDescriptor, FetchedImage, FontData, FontDisplay, FontRequest, ImageDecoder, ImageRequest,
    ResourceLoader, WebFont,
};
use rush_text::Fonts;

/// Quanto o primeiro desenho espera pelas fontes da página. O Chrome
/// bloqueia o texto por até 3 s em `font-display: auto/block`; aqui um
/// pouco menos, e o que chegar depois entra por [`Fetch::Late`].
pub const FONT_BUDGET: Duration = Duration::from_millis(350);

/// Desliga as fontes da web (para comparar): `RUSH_NO_WEBFONTS=1`.
pub fn disabled() -> bool {
    std::env::var_os("RUSH_NO_WEBFONTS").is_some_and(|v| v != "0")
}

/// Dono das fontes de uma navegação: aba e número da navegação.
pub fn owner(tab: u64, seq: u64) -> u64 {
    (tab << 24) ^ (seq & 0xFF_FFFF)
}

/// Registra as fontes carregadas; devolve a chave de cada uma e se ela
/// entrou.
pub fn register(fonts: &Fonts, owner: u64, list: Vec<WebFont>) -> Vec<(String, bool)> {
    list.into_iter()
        .map(|f| {
            let ok = match f.data {
                FontData::Sfnt(bytes) => fonts.register_web_font(owner, &f.desc, bytes),
                FontData::Local(names) => names
                    .iter()
                    .any(|n| fonts.register_local_font(owner, &f.desc, n)),
            };
            (f.key, ok)
        })
        .collect()
}

/// As fontes pedidas com a página.
#[derive(Default)]
pub struct FirstFonts {
    /// Chegaram dentro do prazo (vão junto com a página).
    pub ready: Vec<WebFont>,
    /// Todas as pedidas (chave e descritores).
    pub asked: Vec<(String, FaceDescriptor)>,
}

/// O que a busca em segundo plano produz, na ordem de chegada.
pub enum Fetch {
    /// As fontes da página, no fim do prazo do primeiro desenho.
    Early(FirstFonts),
    /// Fonte que chegou depois do prazo.
    Late(WebFont),
    /// Imagens que chegaram e as chaves das que falharam.
    Images(Vec<FetchedImage>, Vec<String>),
}

enum Msg {
    Font(WebFont),
    FontsDone,
    Images(Vec<FetchedImage>, Vec<String>),
    ImagesDone,
}

/// Busca fontes e imagens em paralelo. Espera as fontes até `budget` e
/// entrega [`Fetch::Early`] (sempre, mesmo vazio) antes de qualquer outra
/// coisa; depois, imagens e fontes atrasadas à medida que chegam.
/// `font-display: optional` atrasada é descartada, como no navegador.
pub fn fetch_all<L, D>(
    loader: Arc<L>,
    fonts: Vec<FontRequest>,
    images: Vec<ImageRequest>,
    decoder: D,
    budget: Duration,
    mut emit: impl FnMut(Fetch),
) where
    L: ResourceLoader + Send + Sync + 'static,
    D: ImageDecoder + 'static,
{
    let (tx, rx) = mpsc::channel::<Msg>();
    let deadline = Instant::now() + budget;
    let mut pending = 0;
    let mut fonts_done = true;
    let asked = fonts.iter().map(|f| (f.key(), f.desc.clone())).collect();
    if !fonts.is_empty() {
        let tx = tx.clone();
        let loader = loader.clone();
        let spawned = std::thread::Builder::new()
            .name("rush-fonts".into())
            .spawn(move || {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    rush_engine::fetch_fonts_each(&fonts, &*loader, &|f| {
                        let _ = tx.send(Msg::Font(f));
                    })
                }));
                let _ = tx.send(Msg::FontsDone);
            });
        if spawned.is_ok() {
            pending += 1;
            fonts_done = false;
        }
    }
    if !images.is_empty() {
        let tx = tx.clone();
        let spawned = std::thread::Builder::new()
            .name("rush-images".into())
            .spawn(move || {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    rush_engine::fetch_images_in_parts(
                        &images,
                        &*loader,
                        Some(&decoder),
                        &mut |got, failed| {
                            let _ = tx.send(Msg::Images(got, failed));
                        },
                    )
                }));
                let _ = tx.send(Msg::ImagesDone);
            });
        if spawned.is_ok() {
            pending += 1;
        }
    }
    drop(tx);

    // Fase 1: só as fontes, até o prazo.
    let mut early = Vec::new();
    let (mut held_images, mut held_failed) = (Vec::new(), Vec::new());
    while !fonts_done {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        match rx.recv_timeout(deadline - now) {
            Ok(Msg::Font(f)) => early.push(f),
            Ok(Msg::FontsDone) => {
                fonts_done = true;
                pending -= 1;
            }
            Ok(Msg::Images(i, failed)) => {
                held_images.extend(i);
                held_failed.extend(failed);
            }
            Ok(Msg::ImagesDone) => pending -= 1,
            Err(_) => break,
        }
    }
    emit(Fetch::Early(FirstFonts {
        ready: early,
        asked,
    }));
    if !held_images.is_empty() || !held_failed.is_empty() {
        emit(Fetch::Images(held_images, held_failed));
    }
    // Fase 2: o resto, conforme chega.
    while pending > 0 {
        match rx.recv() {
            Ok(Msg::Font(f)) => {
                if f.display != FontDisplay::Optional {
                    emit(Fetch::Late(f));
                }
            }
            Ok(Msg::FontsDone) => pending -= 1,
            Ok(Msg::Images(i, failed)) => emit(Fetch::Images(i, failed)),
            Ok(Msg::ImagesDone) => pending -= 1,
            Err(_) => break,
        }
    }
}
