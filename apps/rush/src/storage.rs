//! Persistência de `localStorage` por origem em `<profile_dir>/storage/<origin_hash>.json`.
//!
//! Sem perfil (`RUSH_PROFILE=` vazio / `--isolated`), os dados ficam apenas em
//! memória durante a execução.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use rush_storage::{Names, Pick};

/// Armazenamento de `localStorage` por origem.
pub struct LocalStorageStore {
    dir: Option<PathBuf>,
    cache: Mutex<HashMap<String, Vec<(String, String)>>>,
    /// Origens com dados (os arquivos têm só o hash).
    names: Mutex<Names>,
    frozen: AtomicBool,
}

impl LocalStorageStore {
    /// Cria um store persistido em `dir` (ou só em memória se `None`).
    pub fn new(dir: Option<PathBuf>) -> Self {
        if let Some(d) = &dir {
            let _ = std::fs::create_dir_all(d);
        }
        let names = Names::open(dir.as_ref().map(|d| d.join("origins.txt")));
        Self {
            dir,
            names: Mutex::new(names),
            frozen: AtomicBool::new(false),
            cache: Mutex::new(HashMap::new()),
        }
    }

    /// Carrega as entradas de `localStorage` da origem.
    pub fn load_origin(&self, origin: &str) -> Vec<(String, String)> {
        if let Ok(c) = self.cache.lock() {
            if let Some(v) = c.get(origin) {
                return v.clone();
            }
        }
        let loaded = self
            .file_for(origin)
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|text| decode_storage_json(&text))
            .unwrap_or_default();
        if let Ok(mut c) = self.cache.lock() {
            c.insert(origin.to_string(), loaded.clone());
        }
        loaded
    }

    /// Salva as entradas de `localStorage` da origem em memória e (se houver
    /// perfil) no disco de forma atômica.
    pub fn save_origin(&self, origin: &str, entries: Vec<(String, String)>) {
        if self.frozen.load(Ordering::Relaxed) {
            return;
        }
        if entries.is_empty() {
            self.remove(origin);
            return;
        }
        if let Ok(mut n) = self.names.lock() {
            n.note(origin);
        }
        if let Ok(mut c) = self.cache.lock() {
            c.insert(origin.to_string(), entries.clone());
        }
        let Some(path) = self.file_for(origin) else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let json = encode_storage_json(&entries);
        let _ = write_atomic(&path, &json);
    }

    /// O navegador está fechando: nada mais é gravado.
    pub fn freeze(&self) {
        self.frozen.store(true, Ordering::Relaxed);
    }

    /// Apaga o `localStorage` das origens escolhidas e diz quais eram.
    pub fn clear(&self, pick: &Pick) -> BTreeSet<String> {
        let mut gone: BTreeSet<String> = pick.old.iter().cloned().collect();
        if let Ok(c) = self.cache.lock() {
            gone.extend(c.keys().cloned());
        }
        if let Ok(n) = self.names.lock() {
            gone.extend(n.iter().cloned());
        }
        gone.retain(|o| {
            pick.wants(o)
                && (pick.since.is_none() || self.file_for(o).map_or(true, |p| pick.recent(&p)))
        });
        for o in &gone {
            self.remove(o);
        }
        if let Ok(mut n) = self.names.lock() {
            n.forget(&gone);
        }
        // Arquivos de antes da lista de nomes: de quem são, não se sabe.
        if let Some(d) = self.dir.as_ref().filter(|_| pick.of.is_none()) {
            for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
                let p = e.path();
                if p.extension().is_some_and(|x| x == "json") && pick.recent(&p) {
                    let _ = std::fs::remove_file(p);
                }
            }
        }
        gone
    }

    fn remove(&self, origin: &str) {
        if let Ok(mut c) = self.cache.lock() {
            c.remove(origin);
        }
        if let Some(path) = self.file_for(origin) {
            let _ = std::fs::remove_file(path);
        }
    }

    fn file_for(&self, origin: &str) -> Option<PathBuf> {
        self.dir
            .as_ref()
            .map(|d| d.join(format!("{}.json", origin_hash(origin))))
    }
}

/// Instância global compartilhada pelo processo do navegador.
pub fn shared_storage() -> &'static LocalStorageStore {
    static STORE: OnceLock<LocalStorageStore> = OnceLock::new();
    STORE.get_or_init(|| {
        let dir = crate::internal::profile_dir().map(|d| d.join("storage"));
        LocalStorageStore::new(dir)
    })
}

/// Hash FNV-1a 64 bits da origem em hexadecimal (16 dígitos).
pub fn origin_hash(origin: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in origin.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

fn push_json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Serializa pares `(chave, valor)` como objeto JSON `{"k":"v",...}`.
pub fn encode_storage_json(entries: &[(String, String)]) -> String {
    let mut out = String::from("{");
    for (i, (k, v)) in entries.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        push_json_str(&mut out, k);
        out.push(':');
        push_json_str(&mut out, v);
    }
    out.push('}');
    out
}

/// Analisa um objeto JSON `{"k":"v",...}` em pares `(chave, valor)`.
pub fn decode_storage_json(input: &str) -> Vec<(String, String)> {
    let bytes = input.as_bytes();
    let mut i = skip_ws(bytes, 0);
    if i >= bytes.len() || bytes[i] != b'{' {
        return Vec::new();
    }
    i = skip_ws(bytes, i + 1);
    let mut out = Vec::new();
    if i < bytes.len() && bytes[i] == b'}' {
        return out;
    }
    while i < bytes.len() {
        let Some((key, next)) = parse_json_str(bytes, i) else {
            break;
        };
        i = skip_ws(bytes, next);
        if i >= bytes.len() || bytes[i] != b':' {
            break;
        }
        i = skip_ws(bytes, i + 1);
        let Some((val, next)) = parse_json_str(bytes, i) else {
            break;
        };
        out.push((key, val));
        i = skip_ws(bytes, next);
        if i < bytes.len() && bytes[i] == b',' {
            i = skip_ws(bytes, i + 1);
            continue;
        }
        break;
    }
    out
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn parse_json_str(bytes: &[u8], start: usize) -> Option<(String, usize)> {
    if start >= bytes.len() || bytes[start] != b'"' {
        return None;
    }
    let mut i = start + 1;
    let mut raw_buf = Vec::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' {
            let s = String::from_utf8(raw_buf).ok()?;
            return Some((s, i + 1));
        }
        if b == b'\\' {
            i += 1;
            if i >= bytes.len() {
                return None;
            }
            match bytes[i] {
                b'"' => raw_buf.push(b'"'),
                b'\\' => raw_buf.push(b'\\'),
                b'/' => raw_buf.push(b'/'),
                b'n' => raw_buf.push(b'\n'),
                b'r' => raw_buf.push(b'\r'),
                b't' => raw_buf.push(b'\t'),
                b'b' => raw_buf.push(0x08),
                b'f' => raw_buf.push(0x0c),
                b'u' => {
                    if i + 4 >= bytes.len() {
                        return None;
                    }
                    let hex = std::str::from_utf8(&bytes[i + 1..i + 5]).ok()?;
                    let code = u16::from_str_radix(hex, 16).ok()?;
                    if let Some(ch) = char::from_u32(code as u32) {
                        let mut tmp = [0u8; 4];
                        raw_buf.extend_from_slice(ch.encode_utf8(&mut tmp).as_bytes());
                    }
                    i += 4;
                }
                other => raw_buf.push(other),
            }
            i += 1;
        } else {
            raw_buf.push(b);
            i += 1;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_roundtrip_across_origin_files() {
        let dir = std::env::temp_dir().join(format!("rush-storage-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        {
            let store = LocalStorageStore::new(Some(dir.clone()));
            store.save_origin(
                "https://alpha.test",
                vec![
                    ("token".into(), "abc\"123\nxyz".into()),
                    ("theme".into(), "dark".into()),
                ],
            );
            store.save_origin("https://beta.test", vec![("lang".into(), "pt-BR".into())]);
        }
        // Nova instância simulando reinício do navegador.
        let store2 = LocalStorageStore::new(Some(dir.clone()));
        assert_eq!(
            store2.load_origin("https://alpha.test"),
            vec![
                ("token".into(), "abc\"123\nxyz".into()),
                ("theme".into(), "dark".into()),
            ]
        );
        assert_eq!(
            store2.load_origin("https://beta.test"),
            vec![("lang".into(), "pt-BR".into())]
        );
        assert!(store2.load_origin("https://gamma.test").is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clearing_removes_the_files_of_the_site_or_of_the_period() {
        let dir = std::env::temp_dir().join(format!("rush-limpa-ls-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let one = || vec![("k".to_string(), "v".to_string())];
        let files = || {
            let all = std::fs::read_dir(&dir).unwrap().flatten();
            all.filter(|e| e.path().extension().is_some_and(|x| x == "json"))
                .count()
        };
        let store = LocalStorageStore::new(Some(dir.clone()));
        for o in [
            "https://a.test",
            "https://b.test",
            "https://ads.test^https://a.test",
        ] {
            store.save_origin(o, one());
        }
        // Outra execução: a lista diz de quem é cada arquivo.
        let store = LocalStorageStore::new(Some(dir.clone()));
        let of = |k: &str| k.ends_with("//a.test");
        let gone = store.clear(&Pick {
            of: Some(&of),
            ..Pick::default()
        });
        assert_eq!((gone.len(), files()), (2, 1));
        assert!(store.load_origin("https://a.test").is_empty());
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
        store.clear(&Pick {
            since: Some(later),
            ..Pick::default()
        });
        assert_eq!(files(), 1);
        std::fs::remove_file(dir.join("origins.txt")).unwrap();
        let store = LocalStorageStore::new(Some(dir.clone()));
        store.clear(&Pick::default());
        assert_eq!(files(), 0);
        store.save_origin("https://a.test", one());
        store.save_origin("https://a.test", Vec::new());
        assert_eq!(files(), 0, "vazio não deixa arquivo");
        store.freeze();
        store.save_origin("https://a.test", one());
        assert_eq!(files(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn storage_isolated_mode_is_memory_only() {
        let store = LocalStorageStore::new(None);
        store.save_origin("https://alpha.test", vec![("k".into(), "v".into())]);
        assert_eq!(
            store.load_origin("https://alpha.test"),
            vec![("k".into(), "v".into())]
        );
    }
}
