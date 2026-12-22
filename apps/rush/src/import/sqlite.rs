//! Leitor mínimo do formato de arquivo do SQLite, só para leitura: percorre
//! uma tabela inteira pelo nome. Não há SQL, índice, visão nem gatilho: nada
//! do que o arquivo traz é executado.
//!
//! O arquivo é de outro programa e pode estar corrompido ou ter sido feito
//! para atacar quem o lê: todo deslocamento é conferido, cada página é
//! visitada uma vez só por tabela, e linhas, profundidade e tamanhos têm
//! teto. Na dúvida, erro.
//!
//! Formato: <https://www.sqlite.org/fileformat2.html>

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::rc::Rc;

/// Maior arquivo aceito (banco ou WAL).
pub const MAX_FILE: u64 = 1 << 30;
/// Maior linha: além disso (um ícone embutido, por exemplo) ela é pulada.
const MAX_ROW: usize = 1 << 20;
const MAX_ROWS: usize = 5_000_000;
const MAX_DEPTH: usize = 24;
const MAX_COLUMNS: usize = 200;
/// Páginas guardadas entre uma leitura e outra.
const CACHE: usize = 256;

type Result<T> = std::result::Result<T, String>;

fn bad<T>(what: &str) -> Result<T> {
    Err(format!("banco ilegível: {what}"))
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
    Blob,
}

impl Value {
    pub fn int(&self) -> Option<i64> {
        match self {
            Value::Int(n) => Some(*n),
            Value::Real(r) if r.is_finite() => Some(*r as i64),
            _ => None,
        }
    }

    pub fn text(&self) -> Option<&str> {
        match self {
            Value::Text(s) => Some(s),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Encoding {
    Utf8,
    Le,
    Be,
}

pub struct Db {
    file: File,
    page: usize,
    /// Tamanho útil da página (sem a reserva do fim).
    usable: usize,
    pages: u32,
    enc: Encoding,
    /// Páginas que o WAL substitui: deslocamento do conteúdo nele.
    wal: Option<(File, HashMap<u32, u64>)>,
    cache: HashMap<u32, Rc<Vec<u8>>>,
}

struct Table {
    root: u32,
    columns: Vec<String>,
    /// Coluna que é o próprio `rowid` (`INTEGER PRIMARY KEY`).
    rowid: Option<usize>,
}

fn be16(b: &[u8], at: usize) -> Option<usize> {
    Some(usize::from(u16::from_be_bytes(
        b.get(at..at + 2)?.try_into().ok()?,
    )))
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        b.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}

/// Inteiro de 1 a 9 bytes; devolve o valor e quantos bytes usou.
fn varint(b: &[u8], at: usize) -> Option<(u64, usize)> {
    let mut v = 0u64;
    for i in 0..9 {
        let x = *b.get(at.checked_add(i)?)?;
        if i == 8 {
            return Some((v << 8 | u64::from(x), 9));
        }
        v = v << 7 | u64::from(x & 0x7f);
        if x & 0x80 == 0 {
            return Some((v, i + 1));
        }
    }
    None
}

impl Db {
    /// Abre `path` e, se houver, o `<path>-wal` ao lado.
    pub fn open(path: &Path) -> Result<Db> {
        let io = |e: std::io::Error| format!("não foi possível ler o banco: {e}");
        let mut file = File::open(path).map_err(io)?;
        let len = file.metadata().map_err(io)?.len();
        if len > MAX_FILE {
            return bad("grande demais");
        }
        let mut h = [0u8; 100];
        file.read_exact(&mut h)
            .map_err(|_| "banco ilegível: curto demais".to_string())?;
        if &h[..16] != b"SQLite format 3\0" {
            return bad("não é um banco SQLite");
        }
        let page = match be16(&h, 16) {
            Some(1) => 65536,
            Some(n) if (512..=32768).contains(&n) && n.is_power_of_two() => n,
            _ => return bad("tamanho de página"),
        };
        if h[19] > 2 {
            return bad("versão do formato desconhecida");
        }
        let usable = page - usize::from(h[20]);
        if usable < 480 {
            return bad("reserva da página");
        }
        let mut db = Db {
            file,
            page,
            usable,
            pages: u32::try_from(len / page as u64).unwrap_or(u32::MAX),
            enc: Encoding::Utf8,
            wal: None,
            cache: HashMap::new(),
        };
        let mut wal = path.as_os_str().to_owned();
        wal.push("-wal");
        if h[19] == 2 {
            if let Ok(f) = File::open(&wal) {
                db.read_wal(f)?;
            }
        }
        // Só a página 1 já com o WAL diz a codificação que vale.
        let first = db.page(1)?;
        db.enc = match be32(&first, 56) {
            Some(0 | 1) => Encoding::Utf8,
            Some(2) => Encoding::Le,
            Some(3) => Encoding::Be,
            _ => return bad("codificação do texto"),
        };
        Ok(db)
    }

    /// Lê o índice do WAL: vale até o último quadro de uma transação
    /// confirmada, com o sal e a soma certos.
    fn read_wal(&mut self, mut f: File) -> Result<()> {
        let len = f.metadata().map_or(0, |m| m.len());
        let mut h = [0u8; 32];
        if len < 32 || f.read_exact(&mut h).is_err() {
            return Ok(()); // vazio: nada pendente
        }
        if len > MAX_FILE {
            return bad("WAL grande demais");
        }
        let little = match be32(&h, 0) {
            Some(0x377f_0682) => true,
            Some(0x377f_0683) => false,
            _ => return Ok(()),
        };
        if be32(&h, 8) != u32::try_from(self.page).ok() {
            return Ok(());
        }
        let sum = |s: &mut (u32, u32), b: &[u8]| {
            for w in b.chunks_exact(8) {
                let get = |i: usize| {
                    let a = [w[i], w[i + 1], w[i + 2], w[i + 3]];
                    if little {
                        u32::from_le_bytes(a)
                    } else {
                        u32::from_be_bytes(a)
                    }
                };
                s.0 = s.0.wrapping_add(get(0)).wrapping_add(s.1);
                s.1 = s.1.wrapping_add(get(4)).wrapping_add(s.0);
            }
        };
        let mut s = (0u32, 0u32);
        sum(&mut s, &h[..24]);
        if (Some(s.0), Some(s.1)) != (be32(&h, 24), be32(&h, 28)) {
            return Ok(());
        }
        let (mut done, mut open) = (HashMap::new(), HashMap::new());
        let mut pages = None;
        let mut at = 32u64;
        let mut frame = vec![0u8; 24 + self.page];
        while f.read_exact(&mut frame).is_ok() {
            if frame[8..16] != h[16..24] {
                break; // sobra de um WAL anterior
            }
            sum(&mut s, &frame[..8]);
            sum(&mut s, &frame[24..]);
            if (Some(s.0), Some(s.1)) != (be32(&frame, 16), be32(&frame, 20)) {
                break;
            }
            let n = be32(&frame, 0).unwrap_or(0);
            open.insert(n, at + 24);
            let commit = be32(&frame, 4).unwrap_or(0);
            if commit != 0 {
                done.extend(open.drain());
                pages = Some(commit);
            }
            at += frame.len() as u64;
        }
        if let Some(p) = pages {
            self.pages = p;
            self.wal = Some((f, done));
        }
        Ok(())
    }

    fn page(&mut self, n: u32) -> Result<Rc<Vec<u8>>> {
        if n == 0 || n > self.pages {
            return bad("página fora do arquivo");
        }
        if let Some(p) = self.cache.get(&n) {
            return Ok(p.clone());
        }
        let mut buf = vec![0u8; self.page];
        let from_wal = self
            .wal
            .as_mut()
            .and_then(|(f, m)| m.get(&n).map(|at| (f, *at)));
        let (f, at) = match from_wal {
            Some(x) => x,
            None => (&mut self.file, u64::from(n - 1) * self.page as u64),
        };
        f.seek(SeekFrom::Start(at))
            .and_then(|_| f.read_exact(&mut buf))
            .map_err(|_| "banco ilegível: página cortada".to_string())?;
        if self.cache.len() >= CACHE {
            self.cache.clear();
        }
        let p = Rc::new(buf);
        self.cache.insert(n, p.clone());
        Ok(p)
    }

    fn text(&self, b: &[u8]) -> String {
        let wide = |f: fn([u8; 2]) -> u16| {
            let u: Vec<u16> = b.chunks_exact(2).map(|c| f([c[0], c[1]])).collect();
            String::from_utf16_lossy(&u)
        };
        match self.enc {
            Encoding::Utf8 => String::from_utf8_lossy(b).into_owned(),
            Encoding::Le => wide(u16::from_le_bytes),
            Encoding::Be => wide(u16::from_be_bytes),
        }
    }

    /// Colunas de um registro (as primeiras `max`).
    fn record(&self, b: &[u8]) -> Result<Vec<Value>> {
        let Some((head, n)) = varint(b, 0) else {
            return bad("registro");
        };
        let head = usize::try_from(head).unwrap_or(usize::MAX);
        if head > b.len() || head < n {
            return bad("cabeçalho do registro");
        }
        let mut out = Vec::new();
        let (mut at, mut body) = (n, head);
        while at < head {
            if out.len() >= MAX_COLUMNS {
                return bad("colunas demais");
            }
            let Some((t, n)) = varint(&b[..head], at) else {
                return bad("tipo do registro");
            };
            at += n;
            let size = match t {
                0 | 8 | 9 => 0,
                1..=4 => t as usize,
                5 => 6,
                6 | 7 => 8,
                10 | 11 => return bad("tipo reservado"),
                _ => usize::try_from((t - 12) / 2).unwrap_or(usize::MAX),
            };
            let Some(v) = body.checked_add(size).and_then(|e| b.get(body..e)) else {
                return bad("valor fora do registro");
            };
            body += size;
            out.push(match t {
                0 => Value::Null,
                8 => Value::Int(0),
                9 => Value::Int(1),
                1..=6 => {
                    // Complemento de dois, do byte mais alto para o mais baixo.
                    let neg = v[0] & 0x80 != 0;
                    let start = if neg { -1i64 } else { 0 };
                    Value::Int(v.iter().fold(start, |a, x| a << 8 | i64::from(*x)))
                }
                7 => Value::Real(f64::from_be_bytes(v.try_into().unwrap_or_default())),
                t if t % 2 == 0 => Value::Blob,
                _ => Value::Text(self.text(v)),
            });
        }
        Ok(out)
    }

    /// Conteúdo da célula em `at` (folha de tabela): `rowid` e registro.
    /// `None`: linha grande demais.
    fn cell(&mut self, p: &[u8], at: usize) -> Result<Option<(i64, Vec<u8>)>> {
        let Some((size, n)) = varint(p, at) else {
            return bad("célula");
        };
        let Some((rowid, m)) = varint(p, at + n) else {
            return bad("célula");
        };
        let start = at + n + m;
        let Some(size) = usize::try_from(size).ok().filter(|s| *s <= MAX_ROW) else {
            return Ok(None);
        };
        let max = self.usable - 35;
        let local = if size <= max {
            size
        } else {
            let min = (self.usable - 12) * 32 / 255 - 23;
            let k = min + (size - min) % (self.usable - 4);
            if k <= max {
                k
            } else {
                min
            }
        };
        let Some(first) = p.get(start..start + local) else {
            return bad("célula fora da página");
        };
        let mut out = first.to_vec();
        if local < size {
            let mut next = be32(p, start + local).unwrap_or(0);
            // Cada página traz ao menos um byte: a lista acaba.
            while out.len() < size {
                let q = self.page(next)?;
                let take = (size - out.len()).min(self.usable - 4);
                out.extend_from_slice(&q[4..4 + take]);
                next = be32(&q, 0).unwrap_or(0);
            }
        }
        Ok(Some((rowid as i64, out)))
    }

    /// Visita as linhas da árvore em `root`. `f` devolve `false` para parar.
    fn walk(&mut self, root: u32, f: &mut dyn FnMut(i64, Vec<Value>) -> bool) -> Result<()> {
        let mut seen = HashSet::new();
        let mut stack = vec![(root, 0usize)];
        let mut rows = 0usize;
        while let Some((n, depth)) = stack.pop() {
            if depth > MAX_DEPTH || !seen.insert(n) {
                return bad("árvore em laço");
            }
            let p = self.page(n)?;
            // A primeira página do arquivo começa depois do cabeçalho.
            let h = if n == 1 { 100 } else { 0 };
            let count = be16(&p, h + 3).unwrap_or(0);
            let (size, leaf) = match p[h] {
                0x0d => (8, true),
                0x05 => (12, false),
                _ => return bad("tipo de página"),
            };
            if h + size + count * 2 > self.usable {
                return bad("células demais");
            }
            let mut kids = Vec::new();
            for i in 0..count {
                let at = be16(&p, h + size + i * 2).unwrap_or(0);
                if at < h + size || at >= self.usable {
                    return bad("célula fora da página");
                }
                if !leaf {
                    kids.push(be32(&p, at).unwrap_or(0));
                    continue;
                }
                rows += 1;
                if rows > MAX_ROWS {
                    return bad("linhas demais");
                }
                if let Some((id, b)) = self.cell(&p[..self.usable], at)? {
                    if !f(id, self.record(&b)?) {
                        return Ok(());
                    }
                }
            }
            if !leaf {
                kids.push(be32(&p, h + 8).unwrap_or(0));
                stack.extend(kids.into_iter().rev().map(|k| (k, depth + 1)));
            }
        }
        Ok(())
    }

    fn table(&mut self, name: &str) -> Result<Table> {
        let mut found = None;
        self.walk(1, &mut |_, v| {
            let is = |i: usize, s: &str| {
                v.get(i)
                    .and_then(Value::text)
                    .is_some_and(|t| t.eq_ignore_ascii_case(s))
            };
            if is(0, "table") && is(1, name) {
                let root = v.get(3).and_then(Value::int);
                let sql = v.get(4).and_then(Value::text).unwrap_or("").to_string();
                found = root.and_then(|r| u32::try_from(r).ok()).map(|r| (r, sql));
                return false;
            }
            true
        })?;
        let Some((root, sql)) = found else {
            return bad(&format!("falta a tabela {name}"));
        };
        let (columns, rowid) = columns_of(&sql)?;
        Ok(Table {
            root,
            columns,
            rowid,
        })
    }

    /// Percorre `table` entregando só as colunas pedidas, nesta ordem. Uma
    /// coluna que a tabela não tem vem como `Null`.
    pub fn rows(
        &mut self,
        table: &str,
        columns: &[&str],
        mut f: impl FnMut(&[Value]) -> bool,
    ) -> Result<()> {
        let t = self.table(table)?;
        let at: Vec<Option<usize>> = columns
            .iter()
            .map(|c| t.columns.iter().position(|x| x.eq_ignore_ascii_case(c)))
            .collect();
        if at.iter().all(Option::is_none) {
            return bad(&format!("a tabela {table} mudou de formato"));
        }
        self.walk(t.root, &mut |rowid, mut v| {
            let row: Vec<Value> = at
                .iter()
                .map(|i| match i {
                    Some(i) if Some(*i) == t.rowid => Value::Int(rowid),
                    // Coluna acrescentada depois desta linha: sem valor.
                    Some(i) => v
                        .get_mut(*i)
                        .map_or(Value::Null, |x| std::mem::replace(x, Value::Null)),
                    None => Value::Null,
                })
                .collect();
            f(&row)
        })
    }
}

/// Nomes das colunas num `CREATE TABLE` e a que é o `rowid`.
fn columns_of(sql: &str) -> Result<(Vec<String>, Option<usize>)> {
    let Some(open) = sql.find('(') else {
        return bad("definição da tabela");
    };
    let mut parts = vec![String::new()];
    let (mut depth, mut quote, mut tail) = (0usize, None, "");
    for (i, c) in sql[open + 1..].char_indices() {
        let cur = parts.last_mut().map(|p| {
            p.push(c);
            p
        });
        match (quote, c) {
            (Some(q), _) => {
                if c == q {
                    quote = None;
                }
            }
            (None, '"' | '\'' | '`') => quote = Some(c),
            (None, '[') => quote = Some(']'),
            (None, '(') => depth += 1,
            (None, ')') if depth == 0 => {
                if let Some(p) = cur {
                    p.pop();
                }
                tail = &sql[open + 1 + i + 1..];
                break;
            }
            (None, ')') => depth -= 1,
            (None, ',') if depth == 0 => {
                if let Some(p) = cur {
                    p.pop();
                }
                if parts.len() > MAX_COLUMNS {
                    return bad("colunas demais");
                }
                parts.push(String::new());
            }
            _ => {}
        }
    }
    if tail.to_ascii_uppercase().contains("WITHOUT") {
        return bad("tabela sem rowid");
    }
    let mut names = Vec::new();
    let mut rowid = None;
    for p in &parts {
        let p = p.trim();
        let (name, rest) = match p.chars().next() {
            Some(q @ ('"' | '`' | '\'' | '[')) => {
                let q = if q == '[' { ']' } else { q };
                p[1..].split_once(q).unwrap_or((&p[1..], ""))
            }
            _ => p.split_once(char::is_whitespace).unwrap_or((p, "")),
        };
        let word = name.to_ascii_uppercase();
        let constraint = ["CONSTRAINT", "PRIMARY", "UNIQUE", "CHECK", "FOREIGN"];
        if name.is_empty() || (constraint.contains(&word.as_str()) && !p.starts_with('"')) {
            continue;
        }
        let rest = rest.to_ascii_uppercase();
        let mut w = rest.split_whitespace();
        if w.next() == Some("INTEGER") && w.next() == Some("PRIMARY") && w.next() != Some("DESC") {
            rowid = Some(names.len());
        }
        names.push(name.to_string());
    }
    Ok((names, rowid))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feitos por `tools/bancos_de_teste.py`, com dados inventados.
    const BIG: &[u8] = include_bytes!("fixtures/grande.db");
    const WAL_DB: &[u8] = include_bytes!("fixtures/wal.db");
    const WAL_LOG: &[u8] = include_bytes!("fixtures/wal.db-wal");
    const WIDE: &[u8] = include_bytes!("fixtures/utf16.db");

    fn put(name: &str, db: &[u8], wal: Option<&[u8]>) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("rush-sqlite-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("x.db");
        std::fs::write(&p, db).unwrap();
        if let Some(w) = wal {
            std::fs::write(d.join("x.db-wal"), w).unwrap();
        }
        p
    }

    fn all(p: &Path, table: &str, cols: &[&str]) -> Result<Vec<Vec<Value>>> {
        let mut out = Vec::new();
        Db::open(p)?.rows(table, cols, |r| {
            out.push(r.to_vec());
            true
        })?;
        Ok(out)
    }

    #[test]
    fn walks_interior_pages_and_overflow() {
        let p = put("grande", BIG, None);
        let r = all(&p, "urls", &["id", "url", "visitas", "nova", "nada"]).unwrap();
        assert_eq!(r.len(), 1500);
        for (i, row) in r.iter().enumerate() {
            let n = i as i64 + 1;
            assert_eq!(row[0], Value::Int(n));
            let url = row[1].text().unwrap();
            assert!(url.starts_with(&format!("https://exemplo.test/{n}/")));
            // Uma a cada cem passa da página: o fim está na lista de sobra.
            assert_eq!(url.ends_with("/fim"), n % 100 == 0);
            assert_eq!(row[2], Value::Int(-n * 1000));
            assert_eq!(row[4], Value::Null);
        }
        // A coluna criada depois: vazia nas linhas antigas.
        assert_eq!(r[0][3], Value::Null);
        assert_eq!(r[1499][3], Value::Text("depois".into()));
    }

    #[test]
    fn reads_what_is_only_in_the_wal() {
        let p = put("wal", WAL_DB, Some(WAL_LOG));
        let r = all(&p, "t", &["id", "nome"]).unwrap();
        let names: Vec<_> = r.iter().filter_map(|r| r[1].text()).collect();
        assert_eq!(names, ["um", "dois mudado", "três"]);
        // Sem o WAL, o banco de antes; com ele cortado, até a última
        // transação inteira.
        let p = put("wal-sem", WAL_DB, None);
        assert_eq!(all(&p, "t", &["nome"]).unwrap().len(), 1);
        let cut = &WAL_LOG[..WAL_LOG.len() - 100];
        let p = put("wal-cortado", WAL_DB, Some(cut));
        assert!(all(&p, "t", &["nome"]).unwrap().len() < 3);
        let mut flipped = WAL_LOG.to_vec();
        flipped[32 + 24 + 200] ^= 1;
        let p = put("wal-torto", WAL_DB, Some(&flipped));
        assert_eq!(all(&p, "t", &["nome"]).unwrap().len(), 1);
    }

    #[test]
    fn reads_utf16() {
        let p = put("utf16", WIDE, None);
        let r = all(&p, "t", &["nome"]).unwrap();
        assert_eq!(r[0][0], Value::Text("ação 🦊".into()));
    }

    #[test]
    fn finds_columns_in_real_world_definitions() {
        let (c, id) = columns_of(
            "CREATE TABLE urls(id INTEGER PRIMARY KEY AUTOINCREMENT,url LONGVARCHAR,\
             \"typed, count\" INTEGER DEFAULT 0 NOT NULL,[x] TEXT CHECK (x IN ('a,b', 'c)')),\
             CONSTRAINT u UNIQUE (url, x), PRIMARY KEY(id))",
        )
        .unwrap();
        assert_eq!(c, ["id", "url", "typed, count", "x"]);
        assert_eq!(id, Some(0));
        assert!(columns_of("CREATE TABLE t(a TEXT PRIMARY KEY) WITHOUT ROWID").is_err());
        assert!(columns_of("nada").is_err());
        assert_eq!(columns_of("CREATE TABLE t(a INT PRIMARY KEY)").unwrap().1, None);
    }

    #[test]
    fn loops_and_lies_end_in_error() {
        let page = be16(BIG, 16).unwrap();
        // A raiz da tabela aponta para ela mesma.
        let mut root = None;
        let p = put("laco", BIG, None);
        let mut db = Db::open(&p).unwrap();
        db.walk(1, &mut |_, v| {
            if v[1].text() == Some("urls") {
                root = v[3].int();
            }
            true
        })
        .unwrap();
        let at = (root.unwrap() as usize - 1) * page;
        let mut b = BIG.to_vec();
        assert_eq!(b[at], 5);
        b[at + 8..at + 12].copy_from_slice(&(root.unwrap() as u32).to_be_bytes());
        let p = put("laco2", &b, None);
        assert!(all(&p, "urls", &["id"]).is_err());
        // Arquivo cortado ao meio.
        let p = put("corte", &BIG[..BIG.len() / 2], None);
        assert!(all(&p, "urls", &["id"]).is_err());
        assert!(Db::open(&put("vazio", b"", None)).is_err());
        assert!(Db::open(&put("lixo", &[0x41; 4096], None)).is_err());
    }

    /// Bytes trocados ao acaso: erro ou linhas, nunca pânico nem laço.
    #[test]
    fn survives_random_damage() {
        let mut x = 0x9e37_79b9_7f4a_7c15u64;
        let mut rnd = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as usize
        };
        let p = put("acaso", WAL_DB, None);
        for (src, wal, table) in [(WAL_DB, Some(WAL_LOG), "t"), (WIDE, None, "t")] {
            for _ in 0..1500 {
                let mut b = src.to_vec();
                let mut w = wal.map(<[u8]>::to_vec);
                for _ in 0..1 + rnd() % 8 {
                    let i = rnd() % b.len();
                    b[i] = rnd() as u8;
                    if let Some(w) = w.as_mut().filter(|_| rnd() % 4 == 0) {
                        let i = rnd() % w.len();
                        w[i] = rnd() as u8;
                    }
                }
                std::fs::write(&p, &b).unwrap();
                let side = p.with_file_name("x.db-wal");
                match &w {
                    Some(w) => std::fs::write(&side, w).unwrap(),
                    None => drop(std::fs::remove_file(&side)),
                }
                let _ = all(&p, table, &["id", "nome"]);
            }
        }
    }
}
