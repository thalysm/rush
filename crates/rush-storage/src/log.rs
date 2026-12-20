//! Arquivo de registro (log) à prova de queda.
//!
//! Um arquivo é um cabeçalho (`RUSHLOG1`) seguido de quadros
//! `u32 tamanho | u32 CRC-32 | corpo`. Cada transação confirmada vira um
//! quadro só, escrito no fim: uma queda no meio da escrita deixa um quadro
//! incompleto ou com CRC errado, que a leitura descarta (e corta do arquivo),
//! voltando ao estado da última transação inteira. A compactação reescreve
//! o estado vivo num arquivo temporário, sincroniza e troca pelo nome final
//! (`rename` é atômico no mesmo volume).

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 8] = b"RUSHLOG1";
/// Teto de um quadro (uma transação).
pub const MAX_FRAME: usize = 1 << 30;

/// CRC-32 (IEEE, refletido), tabela montada uma vez.
pub fn crc32(data: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let t = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, e) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
            *e = c;
        }
        t
    });
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        c = t[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8);
    }
    !c
}

/// Escritor binário simples (little-endian, tamanhos em `u32`).
#[derive(Default)]
pub struct W(pub Vec<u8>);

impl W {
    pub fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    pub fn bool(&mut self, v: bool) {
        self.0.push(v as u8);
    }
    pub fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn f64(&mut self, v: f64) {
        self.u64(v.to_bits());
    }
    pub fn bytes(&mut self, b: &[u8]) {
        self.u32(b.len() as u32);
        self.0.extend_from_slice(b);
    }
    pub fn str(&mut self, s: &str) {
        self.bytes(s.as_bytes());
    }
}

/// Leitor com conferência de limites: qualquer leitura além do fim é erro.
pub struct Rd<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Rd<'a> {
    pub fn new(b: &'a [u8]) -> Rd<'a> {
        Rd { b, at: 0 }
    }
    pub fn done(&self) -> bool {
        self.at >= self.b.len()
    }
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if n > self.b.len() - self.at {
            return None;
        }
        let s = &self.b[self.at..self.at + n];
        self.at += n;
        Some(s)
    }
    pub fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|s| s[0])
    }
    pub fn bool(&mut self) -> Option<bool> {
        self.u8().map(|b| b != 0)
    }
    pub fn u32(&mut self) -> Option<u32> {
        self.take(4)
            .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    pub fn u64(&mut self) -> Option<u64> {
        let s = self.take(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(s);
        Some(u64::from_le_bytes(a))
    }
    pub fn f64(&mut self) -> Option<f64> {
        self.u64().map(f64::from_bits)
    }
    pub fn bytes(&mut self) -> Option<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }
    pub fn str(&mut self) -> Option<String> {
        String::from_utf8(self.bytes()?.to_vec()).ok()
    }
}

/// Lê os quadros íntegros de `path`. Um final corrompido (queda no meio da
/// escrita) é cortado do arquivo; devolve também o tamanho válido.
pub fn read_frames(path: &Path) -> io::Result<(Vec<Vec<u8>>, u64)> {
    let mut f = File::open(path)?;
    let mut data = Vec::new();
    f.read_to_end(&mut data)?;
    if data.len() < MAGIC.len() || &data[..MAGIC.len()] != MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "cabeçalho de log inválido",
        ));
    }
    let mut at = MAGIC.len();
    let mut frames = Vec::new();
    while at + 8 <= data.len() {
        let n = u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]) as usize;
        let crc = u32::from_le_bytes([data[at + 4], data[at + 5], data[at + 6], data[at + 7]]);
        if n > MAX_FRAME || at + 8 + n > data.len() {
            break;
        }
        let body = &data[at + 8..at + 8 + n];
        if crc32(body) != crc {
            break;
        }
        frames.push(body.to_vec());
        at += 8 + n;
    }
    if at < data.len() {
        // Final torto: descarta (a transação não chegou a ser confirmada).
        if let Ok(f) = OpenOptions::new().write(true).open(path) {
            let _ = f.set_len(at as u64);
        }
    }
    Ok((frames, at as u64))
}

fn frame_bytes(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 8);
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&crc32(body).to_le_bytes());
    out.extend_from_slice(body);
    out
}

/// Acrescenta um quadro ao fim de `path` (cria com cabeçalho se faltar).
/// `sync`: espera o disco (durabilidade "strict").
pub fn append_frame(path: &Path, body: &[u8], sync: bool) -> io::Result<u64> {
    if body.len() > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "transação grande demais",
        ));
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut f = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(path)?;
    let len = f.seek(SeekFrom::End(0))?;
    if len == 0 {
        f.write_all(MAGIC)?;
    }
    f.write_all(&frame_bytes(body))?;
    f.flush()?;
    if sync {
        f.sync_data()?;
    }
    f.seek(SeekFrom::End(0))
}

/// Reescreve `path` só com `frames` (compactação), de forma atômica.
pub fn rewrite(path: &Path, frames: &[Vec<u8>]) -> io::Result<u64> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = tmp_path(path);
    let mut total = MAGIC.len() as u64;
    {
        let mut f = File::create(&tmp)?;
        f.write_all(MAGIC)?;
        for fr in frames {
            let b = frame_bytes(fr);
            total += b.len() as u64;
            f.write_all(&b)?;
        }
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(total)
}

/// Grava `data` em `path` de forma atômica (temporário + `rename`).
pub fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = tmp_path(path);
    {
        let mut f = File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

fn tmp_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".tmp");
    path.with_file_name(name)
}

/// Hash FNV-1a de 64 bits em hexadecimal (nomes de arquivo por origem/banco).
pub fn hash_name(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in s.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_known_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn torn_tail_is_discarded() {
        let dir = std::env::temp_dir().join(format!("rush-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p = dir.join("a.log");
        append_frame(&p, b"um", false).unwrap();
        append_frame(&p, b"dois", true).unwrap();
        // Queda no meio do terceiro quadro: só metade chegou ao disco.
        let mut f = OpenOptions::new().append(true).open(&p).unwrap();
        let fr = frame_bytes(b"tres-incompleto");
        f.write_all(&fr[..fr.len() / 2]).unwrap();
        drop(f);
        let (frames, valid) = read_frames(&p).unwrap();
        assert_eq!(frames, vec![b"um".to_vec(), b"dois".to_vec()]);
        assert_eq!(std::fs::metadata(&p).unwrap().len(), valid);
        // CRC errado no meio também para a leitura ali.
        append_frame(&p, b"quatro", false).unwrap();
        let mut data = std::fs::read(&p).unwrap();
        let n = data.len();
        data[n - 1] ^= 0xFF;
        std::fs::write(&p, &data).unwrap();
        let (frames, _) = read_frames(&p).unwrap();
        assert_eq!(frames.len(), 2);
        rewrite(&p, &[b"so".to_vec()]).unwrap();
        assert_eq!(read_frames(&p).unwrap().0, vec![b"so".to_vec()]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
