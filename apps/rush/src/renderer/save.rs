//! Downloads que saem da página: um endereço da web vai para o navegador
//! buscar; o que a página mesma fez (`blob:`, `data:`) só existe aqui, e vão
//! os bytes.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use rush_ipc::{SaveChunk, ToBrowser, MAX_MIME, MAX_SAVE_CHUNK};

use super::Out;

/// `made`: o conteúdo, se já se sabe (a URL pode ter sido revogada).
pub(super) fn send(
    out: &Out,
    url: String,
    filename: Option<String>,
    made: Option<(Arc<[u8]>, String)>,
) {
    let scheme = url.split(':').next().unwrap_or_default();
    let made = made.or_else(|| match scheme {
        "blob" => rush_engine::blob::get(url.split('#').next()?).map(|b| (b.bytes, b.content_type)),
        "data" => rush_engine::data_url(&url).map(|(kind, b)| (b.into(), kind)),
        _ => None,
    });
    let Some((bytes, mime)) = made else {
        // `blob:` revogado, `data:` torto: não há arquivo.
        if !matches!(scheme, "blob" | "data") {
            out.send(&ToBrowser::Download { url, filename });
        }
        return;
    };
    for c in chunks(&bytes, filename, mime) {
        if !out.send(&ToBrowser::Save(c)) {
            return;
        }
    }
}

fn chunks(
    bytes: &[u8],
    filename: Option<String>,
    mime: String,
) -> impl Iterator<Item = SaveChunk> + '_ {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let mime = if mime.len() > MAX_MIME {
        String::new()
    } else {
        mime
    };
    // Um arquivo vazio também é um arquivo: um pedaço sem nada.
    let n = bytes.len().div_ceil(MAX_SAVE_CHUNK).max(1);
    (0..n).map(move |i| {
        let at = i * MAX_SAVE_CHUNK;
        SaveChunk {
            id,
            first: i == 0,
            last: i + 1 == n,
            filename: filename.clone().filter(|_| i == 0),
            mime: if i == 0 { mime.clone() } else { String::new() },
            data: bytes[at..bytes.len().min(at + MAX_SAVE_CHUNK)].to_vec(),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_goes_whole_in_pieces() {
        for len in [0, 5, MAX_SAVE_CHUNK, MAX_SAVE_CHUNK + 1] {
            let bytes: Vec<u8> = (0..len).map(|i| i as u8).collect();
            let got: Vec<SaveChunk> = chunks(&bytes, Some("a.bin".into()), "x/y".into()).collect();
            assert!(got[0].first && got[got.len() - 1].last);
            assert_eq!(got[0].filename.as_deref(), Some("a.bin"));
            assert_eq!(
                got.iter().filter(|c| c.first || c.last).count(),
                got.len().min(2)
            );
            let all: Vec<u8> = got.into_iter().flat_map(|c| c.data).collect();
            assert!(all == bytes, "{len}");
        }
    }
}
