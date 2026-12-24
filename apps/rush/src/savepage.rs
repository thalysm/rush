//! "Salvar página como": grava o que o processo da página manda
//! (`renderer/savepage.rs`), um HTML e a pasta de arquivos dele.
//!
//! O processo da página não é confiável e não sabe onde se está gravando:
//! manda nome e conteúdo, e aqui o nome só vale se não sai da pasta e se a
//! extensão é a do conteúdo. Nada que rode entra.

use std::path::{Path, PathBuf};

/// Teto da soma dos arquivos de uma página.
const MAX_TOTAL: u64 = 1 << 30;
pub const MAX_FILES: usize = 2000;

/// Extensão de uma imagem ou fonte, pelo começo do arquivo.
pub fn kind_of(b: &[u8]) -> Option<&'static str> {
    if let Some((ext, _)) = image_kind(b) {
        return Some(ext);
    }
    Some(match b.get(..4)? {
        b"wOF2" => "woff2",
        b"wOFF" => "woff",
        b"OTTO" => "otf",
        [0, 1, 0, 0] | b"true" => "ttf",
        _ => return None,
    })
}

/// Extensão e tipo de uma imagem pelo começo do arquivo. O que não é imagem
/// não se salva como uma: os bytes vieram do processo da página.
pub fn image_kind(b: &[u8]) -> Option<(&'static str, &'static str)> {
    let at = |i: usize, s: &[u8]| b.get(i..i + s.len()) == Some(s);
    let head = String::from_utf8_lossy(&b[..b.len().min(1024)]).to_ascii_lowercase();
    Some(if at(0, b"\x89PNG") {
        ("png", "image/png")
    } else if at(0, &[0xff, 0xd8, 0xff]) {
        ("jpg", "image/jpeg")
    } else if at(0, b"GIF8") {
        ("gif", "image/gif")
    } else if at(0, b"RIFF") && at(8, b"WEBP") {
        ("webp", "image/webp")
    } else if at(0, b"BM") {
        ("bmp", "image/bmp")
    } else if at(0, &[0, 0, 1, 0]) {
        ("ico", "image/x-icon")
    } else if at(4, b"ftypavif") || at(4, b"ftypavis") {
        ("avif", "image/avif")
    } else if head.trim_start().starts_with("<svg")
        || (head.trim_start().starts_with("<?xml") && head.contains("<svg"))
    {
        ("svg", "image/svg+xml")
    } else {
        return None;
    })
}

/// Recebe os arquivos de uma página.
pub struct Writer {
    html: PathBuf,
    dir: PathBuf,
    files: usize,
    total: u64,
}

impl Writer {
    pub fn new(html: &Path) -> Writer {
        Writer {
            html: html.to_path_buf(),
            dir: folder_of(html),
            files: 0,
            total: 0,
        }
    }

    /// A pasta, como entra nos endereços do HTML.
    pub fn folder(&self) -> String {
        let name = self.dir.file_name().map(|n| n.to_string_lossy());
        let mut out = String::new();
        for b in name.unwrap_or_default().bytes() {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                out.push(char::from(b));
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
        out
    }

    /// Grava um arquivo da pasta. `Ok(false)`: recusado.
    pub fn file(&mut self, name: &str, data: &[u8]) -> std::io::Result<bool> {
        self.files += 1;
        self.total += data.len() as u64;
        if self.files > MAX_FILES || self.total > MAX_TOTAL || !allowed(name, data) {
            return Ok(false);
        }
        std::fs::create_dir_all(&self.dir)?;
        std::fs::write(self.dir.join(name), data)?;
        Ok(true)
    }

    pub fn path(&self) -> &Path {
        &self.html
    }
}

/// `Página.html` guarda os arquivos em `Página_arquivos`.
fn folder_of(html: &Path) -> PathBuf {
    let stem = html.file_stem().map(|s| s.to_string_lossy().into_owned());
    html.with_file_name(format!("{}_arquivos", stem.unwrap_or_default()))
}

fn allowed(name: &str, data: &[u8]) -> bool {
    let Some((stem, ext)) = name.split_once('.') else {
        return false;
    };
    // Começar por número deixa de fora os nomes reservados (`con`, `nul`).
    let safe = stem.len() <= 60
        && stem.starts_with(|c: char| c.is_ascii_digit())
        && stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
    safe && match ext {
        "css" => std::str::from_utf8(data).is_ok(),
        _ => kind_of(data) == Some(ext),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_images_are_images() {
        assert_eq!(image_kind(b"\x89PNG\r\n").unwrap().0, "png");
        assert_eq!(image_kind(b"RIFF\0\0\0\0WEBPVP8 ").unwrap().0, "webp");
        assert_eq!(
            image_kind(b"<?xml version='1.0'?>\n<svg/>").unwrap().0,
            "svg"
        );
        assert!(image_kind(b"MZ\x90\0").is_none());
        assert!(image_kind(b"<html><svg></svg>").is_none());
        assert!(image_kind(b"").is_none());
        assert_eq!(kind_of(b"wOF2abc"), Some("woff2"));
    }

    #[test]
    fn a_page_cannot_write_outside_its_folder_nor_a_program() {
        let dir = std::env::temp_dir().join(format!("rush-salva-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut w = Writer::new(&dir.join("Olá mundo.html"));
        assert_eq!(w.folder(), "Ol%C3%A1%20mundo_arquivos");
        let png = b"\x89PNG\r\n";
        for bad in [
            "../1.png",
            "..\\1.png",
            "/1.png",
            "C:1.png",
            "1/2.png",
            "con.png",
            "1.exe",
            "1.html",
            "1.png:x",
            "1.png.exe",
            "1",
            "",
            ".png",
            "1.gif",
            "1.PNG",
        ] {
            assert!(!w.file(bad, png).unwrap(), "{bad}");
        }
        assert!(!w.file("1.png", b"MZ\x90").unwrap(), "o conteúdo manda");
        assert!(!dir.join("Olá mundo_arquivos").exists());
        assert!(w.file("1-logo.png", png).unwrap());
        assert!(w.file("2.css", b"p{}").unwrap());
        assert!(dir.join("Olá mundo_arquivos").join("1-logo.png").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
