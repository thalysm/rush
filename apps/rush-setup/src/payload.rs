//! Os arquivos do Rush dentro do instalador: um fluxo zlib colado no fim do
//! executável, com um rodapé que diz onde ele começa.
//!
//! ```text
//! [rush-setup.exe][zlib][tamanho do zlib: u64][nº de arquivos: u32][RUSHPKG1]
//! zlib = { nome: u16 + utf-8, tamanho: u64, dados }*
//! ```
//!
//! O zlib leva o próprio Adler-32: um instalador cortado ou estragado no
//! caminho é recusado antes de mexer em qualquer coisa.

use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

const MAGIC: &[u8; 8] = b"RUSHPKG1";
const FOOTER: usize = 8 + 4 + 8;
/// Tetos de sanidade para o que se lê do arquivo.
const MAX_FILES: u32 = 10_000;
const MAX_FILE: u64 = 1 << 30;

pub struct File {
    /// Caminho relativo, com `/`.
    pub name: String,
    pub data: Vec<u8>,
}

/// Só caminhos simples, para dentro da pasta de instalação.
pub fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() < 200
        && !name.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
        && !name.chars().any(char::is_control)
        && Path::new(name)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

fn list(dir: &Path, base: &Path, out: &mut Vec<(String, PathBuf)>) -> std::io::Result<()> {
    for e in std::fs::read_dir(dir)? {
        let p = e?.path();
        if p.is_dir() {
            list(&p, base, out)?;
        } else {
            let rel = p.strip_prefix(base).unwrap_or(&p);
            out.push((rel.to_string_lossy().replace('\\', "/"), p.clone()));
        }
    }
    Ok(())
}

/// O instalador completo: `stub` (este programa, sem arquivos) e tudo o que
/// está em `dir`.
pub fn pack(stub: &[u8], dir: &Path) -> Result<Vec<u8>, String> {
    let mut files = Vec::new();
    list(dir, dir, &mut files).map_err(|e| format!("{}: {e}", dir.display()))?;
    files.sort();
    if !files.iter().any(|(n, _)| n == "rush.exe") {
        return Err(format!("{}: falta o rush.exe", dir.display()));
    }
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    for (name, path) in &files {
        if !safe_name(name) {
            return Err(format!("nome de arquivo não aceito: {name}"));
        }
        let data = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let put = |z: &mut flate2::write::ZlibEncoder<Vec<u8>>| -> std::io::Result<()> {
            z.write_all(&(name.len() as u16).to_le_bytes())?;
            z.write_all(name.as_bytes())?;
            z.write_all(&(data.len() as u64).to_le_bytes())?;
            z.write_all(&data)
        };
        put(&mut z).map_err(|e| e.to_string())?;
    }
    let z = z.finish().map_err(|e| e.to_string())?;
    let mut out = bare(stub).to_vec();
    out.extend_from_slice(&z);
    out.extend_from_slice(&(z.len() as u64).to_le_bytes());
    out.extend_from_slice(&(files.len() as u32).to_le_bytes());
    out.extend_from_slice(MAGIC);
    Ok(out)
}

/// Onde fica o zlib no executável, e quantos arquivos ele diz ter.
fn find(exe: &[u8]) -> Option<(std::ops::Range<usize>, u32)> {
    let foot = exe.len().checked_sub(FOOTER)?;
    let f = &exe[foot..];
    if &f[12..] != MAGIC {
        return None;
    }
    let len = usize::try_from(u64::from_le_bytes(f[..8].try_into().ok()?)).ok()?;
    let count = u32::from_le_bytes(f[8..12].try_into().ok()?);
    Some((foot.checked_sub(len)?..foot, count))
}

/// O programa sem os arquivos: é ele que fica como desinstalador.
pub fn bare(exe: &[u8]) -> &[u8] {
    find(exe).map_or(exe, |(r, _)| &exe[..r.start])
}

/// Os arquivos do instalador, já conferidos. `None`: este executável não
/// leva nenhum (é o desinstalador).
pub fn unpack(exe: &[u8]) -> Option<Result<Vec<File>, String>> {
    let (range, count) = find(exe)?;
    Some(read(&exe[range], count).map_err(|e| {
        format!("O instalador está incompleto ou estragado. Baixe-o de novo.\n\n({e})")
    }))
}

fn read(z: &[u8], count: u32) -> Result<Vec<File>, String> {
    if count > MAX_FILES {
        return Err("arquivos demais".into());
    }
    let mut r = flate2::read::ZlibDecoder::new(z);
    let mut files = Vec::new();
    let io = |e: std::io::Error| e.to_string();
    for _ in 0..count {
        let mut b2 = [0; 2];
        r.read_exact(&mut b2).map_err(io)?;
        let mut name = vec![0; usize::from(u16::from_le_bytes(b2))];
        r.read_exact(&mut name).map_err(io)?;
        let name = String::from_utf8(name).map_err(|e| e.to_string())?;
        if !safe_name(&name) {
            return Err(format!("nome recusado: {name}"));
        }
        let mut b8 = [0; 8];
        r.read_exact(&mut b8).map_err(io)?;
        let len = u64::from_le_bytes(b8);
        if len > MAX_FILE {
            return Err(format!("{name}: grande demais"));
        }
        let mut data = Vec::new();
        (&mut r).take(len).read_to_end(&mut data).map_err(io)?;
        if data.len() as u64 != len {
            return Err(format!("{name}: cortado"));
        }
        files.push(File { name, data });
    }
    // Ler até o fim confere o Adler-32.
    let mut rest = Vec::new();
    r.take(1).read_to_end(&mut rest).map_err(io)?;
    if !rest.is_empty() {
        return Err("sobra no fim".into());
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_and_refuses_damage() {
        let dir = std::env::temp_dir().join(format!("rush-pacote-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("licenses")).unwrap();
        std::fs::write(dir.join("rush.exe"), vec![7u8; 5000]).unwrap();
        std::fs::write(dir.join("licenses/ação.txt"), "texto").unwrap();
        let stub = b"MZ programa".to_vec();
        let exe = pack(&stub, &dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(bare(&exe), stub);
        assert_eq!(bare(&stub), stub);
        assert!(unpack(&stub).is_none());
        let files = unpack(&exe).unwrap().unwrap();
        let names: Vec<_> = files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["licenses/ação.txt", "rush.exe"]);
        assert_eq!(files[1].data, vec![7u8; 5000]);
        // Qualquer byte trocado nos dados aparece.
        for i in stub.len()..exe.len() - FOOTER {
            let mut bad = exe.clone();
            bad[i] ^= 0x55;
            assert!(unpack(&bad).unwrap().is_err(), "byte {i}");
        }
    }

    #[test]
    fn names_stay_inside_the_folder() {
        for ok in ["rush.exe", "licenses/MIT.txt"] {
            assert!(safe_name(ok), "{ok}");
        }
        for bad in [
            "", "../a", "a/../b", "/a", "C:/a", "a\\b", "a:b", "./a", "a\n",
        ] {
            assert!(!safe_name(bad), "{bad:?}");
        }
    }
}
