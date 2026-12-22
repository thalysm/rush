//! Arquivo PDF no nível dos objetos: cabeçalho, objetos indiretos, fluxos
//! comprimidos (Flate), tabela `xref` e `trailer`.

use std::fmt::Write as _;
use std::io::Write as _;

/// Número compacto para o PDF (até 4 casas, sem zeros sobrando).
pub fn num(v: f32) -> String {
    let v = if v.is_finite() { v } else { 0.0 };
    if (v - v.round()).abs() < 1e-4 {
        return format!("{}", v.round() as i64);
    }
    let s = format!("{v:.4}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" {
        "0".into()
    } else {
        s.into()
    }
}

/// Texto como cadeia hexadecimal UTF-16BE com marca de ordem (`<FEFF...>`),
/// para títulos e afins com qualquer caractere.
pub fn text_string(s: &str) -> String {
    let mut out = String::from("<FEFF");
    for u in s.encode_utf16() {
        let _ = write!(out, "{u:04X}");
    }
    out.push('>');
    out
}

/// Cadeia literal ASCII com escapes (`(...)`), para URLs.
pub fn literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('(');
    for b in s.bytes() {
        match b {
            b'(' | b')' | b'\\' => {
                out.push('\\');
                out.push(b as char);
            }
            0x20..=0x7e => out.push(b as char),
            _ => {
                let _ = write!(out, "\\{b:03o}");
            }
        }
    }
    out.push(')');
    out
}

/// Nome PDF com escapes `#xx` (fora de `!`..`~` e delimitadores).
pub fn name(s: &str) -> String {
    let mut out = String::from("/");
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.+".contains(&b) {
            out.push(b as char);
        } else {
            let _ = write!(out, "#{b:02X}");
        }
    }
    out
}

/// Comprime com Flate (zlib), o filtro `/FlateDecode`.
pub fn deflate(data: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::ZlibEncoder::new(
        Vec::with_capacity(data.len() / 2 + 64),
        flate2::Compression::new(6),
    );
    let _ = e.write_all(data);
    e.finish().unwrap_or_default()
}

/// O arquivo em construção.
pub struct Pdf {
    pub buf: Vec<u8>,
    /// Posição de cada objeto (id - 1); `None` = reservado e não escrito.
    offsets: Vec<Option<usize>>,
}

impl Default for Pdf {
    fn default() -> Self {
        Self::new()
    }
}

impl Pdf {
    pub fn new() -> Pdf {
        let mut buf = Vec::with_capacity(1 << 16);
        // Comentário binário logo depois do cabeçalho: avisa transportes
        // que o arquivo é binário.
        buf.extend_from_slice(b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n");
        Pdf {
            buf,
            offsets: Vec::new(),
        }
    }

    /// Reserva um número de objeto.
    pub fn alloc(&mut self) -> u32 {
        self.offsets.push(None);
        self.offsets.len() as u32
    }

    /// Escreve o objeto `id` com o corpo `body`.
    pub fn obj(&mut self, id: u32, body: &str) {
        self.begin(id);
        self.buf.extend_from_slice(body.as_bytes());
        self.buf.extend_from_slice(b"\nendobj\n");
    }

    fn begin(&mut self, id: u32) {
        if let Some(slot) = self.offsets.get_mut(id as usize - 1) {
            *slot = Some(self.buf.len());
        }
        let _ = writeln!(self.buf, "{id} 0 obj");
    }

    /// Escreve um fluxo: `dict` são as entradas extras do dicionário (sem
    /// `<<`/`>>` nem `/Length`). Com `compress`, os dados passam pelo Flate
    /// (e entra `/Filter /FlateDecode`); `filter` já comprimido é passado
    /// adiante como está (ex.: `/DCTDecode`).
    pub fn stream(&mut self, id: u32, dict: &str, data: &[u8], compress: bool) {
        let packed;
        let (data, filter) = if compress && data.len() > 32 {
            packed = deflate(data);
            (&packed[..], " /Filter /FlateDecode")
        } else {
            (data, "")
        };
        self.begin(id);
        let _ = write!(
            self.buf,
            "<< {dict}{filter} /Length {} >>\nstream\n",
            data.len()
        );
        self.buf.extend_from_slice(data);
        self.buf.extend_from_slice(b"\nendstream\nendobj\n");
    }

    /// Fecha o arquivo: `xref`, `trailer` com `/Root`, `/Info` e `/ID`.
    pub fn finish(mut self, root: u32, info: u32) -> Vec<u8> {
        // Objetos reservados e nunca escritos viram nulos (xref válida).
        for i in 0..self.offsets.len() {
            if self.offsets[i].is_none() {
                self.obj(i as u32 + 1, "null");
            }
        }
        let xref = self.buf.len();
        let n = self.offsets.len() + 1;
        let _ = write!(self.buf, "xref\n0 {n}\n0000000000 65535 f\r\n");
        for off in &self.offsets {
            let _ = write!(self.buf, "{:010} 00000 n\r\n", off.unwrap_or(0));
        }
        let id = file_id(&self.buf);
        let _ = write!(
            self.buf,
            "trailer\n<< /Size {n} /Root {root} 0 R /Info {info} 0 R /ID [<{id}> <{id}>] >>\nstartxref\n{xref}\n%%EOF\n"
        );
        self.buf
    }
}

/// Identificador do arquivo: FNV-1a de 128 bits (dois de 64) do conteúdo.
fn file_id(data: &[u8]) -> String {
    let mut a: u64 = 0xcbf2_9ce4_8422_2325;
    let mut b: u64 = 0x8422_2325_cbf2_9ce4;
    for &x in data {
        a ^= x as u64;
        a = a.wrapping_mul(0x0100_0000_01b3);
        b = (b ^ x as u64)
            .wrapping_mul(0x0000_0100_0000_01b3)
            .rotate_left(5);
    }
    format!("{a:016X}{b:016X}")
}

/// Data PDF (`D:AAAAMMDDHHmmSSZ`) a partir de segundos Unix (UTC).
pub fn pdf_date(unix: i64) -> String {
    let days = unix.div_euclid(86_400);
    let secs = unix.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "D:{y:04}{m:02}{d:02}{:02}{:02}{:02}Z",
        secs / 3600,
        secs / 60 % 60,
        secs % 60
    )
}

/// Dia civil (proléptico gregoriano) de um número de dias desde 1970-01-01
/// (algoritmo de Howard Hinnant).
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_strings() {
        assert_eq!(num(1.0), "1");
        assert_eq!(num(-0.00001), "0");
        assert_eq!(num(0.75), "0.75");
        assert_eq!(num(12.34567), "12.3457");
        assert_eq!(text_string("Aé"), "<FEFF004100E9>");
        assert_eq!(literal("a(b)\\"), "(a\\(b\\)\\\\)");
        assert_eq!(name("Arial Bold"), "/Arial#20Bold");
        assert_eq!(pdf_date(0), "D:19700101000000Z");
        assert_eq!(pdf_date(1_798_000_000), "D:20261223042640Z");
    }
}
