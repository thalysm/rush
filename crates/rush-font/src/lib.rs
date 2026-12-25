//! Fontes da web no Rush, sem dependências externas.
//!
//! - [`decode`]: reconhece TrueType/OpenType, WOFF 1.0 e WOFF 2.0 e devolve
//!   os bytes sfnt simples que um rasterizador entende. Os descompressores
//!   (zlib para o WOFF, Brotli para o WOFF2) são próprios.
//! - [`instance`]: gera uma instância estática de uma fonte variável
//!   TrueType (eixos `fvar`/`avar`, deltas do `gvar`), como o navegador faz
//!   com `font-weight` em fontes como Inter e Geist.
//! - [`face`]: descritores de `@font-face` e as regras de seleção de face do
//!   CSS Fonts 4 (peso mais próximo, estilo, `unicode-range`), usadas tanto
//!   pelo motor (para saber o que baixar) quanto pelo adaptador de texto.
//! - [`Kerning`]: kerning de pares do `GPOS` (ou da tabela `kern` antiga).
//! - [`Gsub`]: substituições do `GSUB` (ligaduras, contextuais, `tnum`...),
//!   a parte de substituição da moldagem de texto.
//! - [`CharMap`] e [`subset`]: `cmap` próprio (para escolher fallback sem
//!   abrir a fonte) e subconjunto de contornos (para abrir fontes grandes do
//!   sistema só com os glifos usados).

mod bits;
mod brotli;
#[rustfmt::skip]
mod brotli_tables;
pub mod color;
pub mod face;
mod glyf;
mod gsub;
mod inflate;
mod kern;
mod ot;
mod sfnt;
pub mod shape;
mod subset;
mod var;
mod woff;
mod woff2;

pub use brotli::decompress as brotli_decompress;
pub use color::ColorFont;
pub use face::{FaceDescriptor, UnicodeRanges};
pub use gsub::{script_of, Glyph, Gsub, Tag};
pub use inflate::{inflate, zlib_decompress};
pub use kern::Kerning;
pub use sfnt::{face_count, Sfnt};
pub use subset::{
    cmap_is_sane, glyph_count, glyph_count_face, subset, subset_embed, subset_face, CharMap,
};
pub use var::{instance, variation_axes, Axis};

/// Tamanho máximo de uma fonte decodificada (proteção de memória).
pub const MAX_FONT: usize = 32 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Os dados acabaram antes do esperado.
    Truncated,
    /// Estrutura inválida (com o motivo).
    Invalid(&'static str),
    /// Recurso válido mas não suportado.
    Unsupported(&'static str),
    /// Passaria do limite de memória.
    TooLarge,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Truncated => f.write_str("fonte truncada"),
            Error::Invalid(m) => write!(f, "fonte inválida: {m}"),
            Error::Unsupported(m) => write!(f, "não suportado: {m}"),
            Error::TooLarge => f.write_str("fonte grande demais"),
        }
    }
}

impl std::error::Error for Error {}

/// Formato do arquivo de fonte, pela assinatura.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// TrueType ou OpenType (CFF) cru.
    Sfnt,
    /// Coleção TrueType (`.ttc`).
    Collection,
    Woff,
    Woff2,
    Unknown,
}

pub fn sniff(data: &[u8]) -> Format {
    match data.get(..4) {
        Some([0, 1, 0, 0]) | Some(b"OTTO") | Some(b"true") => Format::Sfnt,
        Some(b"ttcf") => Format::Collection,
        Some(b"wOFF") => Format::Woff,
        Some(b"wOF2") => Format::Woff2,
        _ => Format::Unknown,
    }
}

/// Decodifica qualquer formato suportado para bytes sfnt.
pub fn decode(data: &[u8]) -> Result<Vec<u8>, Error> {
    match sniff(data) {
        Format::Sfnt => {
            Sfnt::parse(data)?;
            Ok(data.to_vec())
        }
        Format::Woff => woff::decode(data),
        Format::Woff2 => woff2::decode(data),
        // Coleção: a primeira face, como fonte avulsa.
        Format::Collection => {
            let s = Sfnt::parse_index(data, 0)?;
            let tables = s
                .tables
                .iter()
                .map(|&(t, o, l)| (t, data[o..o + l].to_vec()))
                .collect();
            Ok(sfnt::build(s.flavor, tables))
        }
        Format::Unknown => Err(Error::Invalid("formato de fonte desconhecido")),
    }
}

/// A fonte é variável (tem `fvar`)?
pub fn is_variable(sfnt: &[u8]) -> bool {
    Sfnt::parse(sfnt).is_ok_and(|s| s.table(b"fvar").is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffs_formats() {
        assert_eq!(sniff(b"wOF2...."), Format::Woff2);
        assert_eq!(sniff(b"wOFF...."), Format::Woff);
        assert_eq!(sniff(&[0, 1, 0, 0, 0]), Format::Sfnt);
        assert_eq!(sniff(b"OTTO"), Format::Sfnt);
        assert_eq!(sniff(b"<htm"), Format::Unknown);
        assert!(decode(b"<html>").is_err());
    }
}
