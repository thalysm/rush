//! Cache API (`caches`, `Cache`): pares pedido → resposta por origem.
//!
//! No disco, cada origem tem `cache/<hash da origem>/`: um `index.bin` com
//! os nomes dos caches e os metadados das entradas, e um arquivo
//! `<hash>.body` por corpo (endereçado pelo conteúdo: a mesma resposta em
//! dois caches ocupa um arquivo só). A ordem de gravação é corpo primeiro,
//! índice depois (temporário + `rename`): uma queda deixa no máximo um corpo
//! órfão, que a próxima carga apaga.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use rush_ipc::PVal;

use crate::log::{self, Rd, W};

type Res = Result<PVal, String>;

fn err(name: &str, msg: &str) -> String {
    format!("{name}: {msg}")
}

type Headers = Vec<(String, String)>;

#[derive(Clone, Debug)]
struct Entry {
    url: String,
    method: String,
    req_headers: Headers,
    resp_url: String,
    status: u16,
    status_text: String,
    resp_headers: Headers,
    rtype: String,
    body: String,
    size: u64,
}

#[derive(Default)]
struct OriginCaches {
    loaded: bool,
    caches: Vec<(String, Vec<Entry>)>,
    /// Corpos sem perfil (só memória).
    mem: HashMap<String, Arc<Vec<u8>>>,
}

pub(crate) struct Caches {
    root: Option<PathBuf>,
    origins: HashMap<String, OriginCaches>,
}

fn headers_of(v: &PVal) -> Headers {
    v.as_list()
        .unwrap_or(&[])
        .iter()
        .filter_map(|p| {
            Some((
                p.at(0).as_str()?.to_ascii_lowercase(),
                p.at(1).as_str()?.to_string(),
            ))
        })
        .collect()
}

fn headers_val(h: &Headers) -> PVal {
    PVal::list(
        h.iter()
            .map(|(k, v)| PVal::list([k.as_str().into(), v.as_str().into()])),
    )
}

fn header<'a>(h: &'a Headers, name: &str) -> Option<&'a str> {
    h.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn strip_fragment(u: &str) -> &str {
    u.split('#').next().unwrap_or(u)
}

fn strip_query(u: &str) -> &str {
    strip_fragment(u).split('?').next().unwrap_or(u)
}

struct Query {
    url: String,
    method: String,
    headers: Headers,
    ignore_search: bool,
    ignore_method: bool,
    ignore_vary: bool,
}

impl Query {
    fn from_args(a: &PVal, at: usize) -> Query {
        Query {
            url: a.at(at).as_str().unwrap_or("").to_string(),
            method: a.at(at + 1).as_str().unwrap_or("GET").to_ascii_uppercase(),
            headers: headers_of(a.at(at + 2)),
            ignore_search: a.at(at + 3).as_bool().unwrap_or(false),
            ignore_method: a.at(at + 4).as_bool().unwrap_or(false),
            ignore_vary: a.at(at + 5).as_bool().unwrap_or(false),
        }
    }

    /// "Request matches cached item" (Service Workers § 5.4.x).
    fn matches(&self, e: &Entry) -> bool {
        if !self.ignore_method && self.method != "GET" {
            return false;
        }
        let (a, b) = if self.ignore_search {
            (strip_query(&self.url), strip_query(&e.url))
        } else {
            (strip_fragment(&self.url), strip_fragment(&e.url))
        };
        if a != b {
            return false;
        }
        if self.ignore_vary {
            return true;
        }
        if let Some(vary) = header(&e.resp_headers, "vary") {
            for name in vary.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                if name == "*" {
                    return false;
                }
                if header(&self.headers, name) != header(&e.req_headers, name) {
                    return false;
                }
            }
        }
        true
    }
}

fn body_hash(b: &[u8]) -> String {
    // FNV-1a de 64 bits + tamanho: colisão exigiria o mesmo tamanho.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &x in b {
        h ^= x as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}-{:x}", b.len())
}

impl Caches {
    pub fn new(root: Option<PathBuf>) -> Caches {
        Caches {
            root,
            origins: HashMap::new(),
        }
    }

    fn dir(&self, origin: &str) -> Option<PathBuf> {
        self.root
            .as_ref()
            .map(|r| r.join("cache").join(log::hash_name(origin)))
    }

    fn load(&mut self, origin: &str) -> &mut OriginCaches {
        let dir = self.dir(origin);
        let o = self.origins.entry(origin.to_string()).or_default();
        if !o.loaded {
            o.loaded = true;
            if let Some(dir) = dir {
                if let Ok(data) = std::fs::read(dir.join("index.bin")) {
                    if let Some(c) = decode_index(&data) {
                        o.caches = c;
                    }
                }
                // Corpos órfãos (queda entre corpo e índice).
                let used: HashSet<String> = o
                    .caches
                    .iter()
                    .flat_map(|(_, es)| es.iter().map(|e| format!("{}.body", e.body)))
                    .collect();
                if let Ok(rd) = std::fs::read_dir(&dir) {
                    for f in rd.flatten() {
                        let n = f.file_name().to_string_lossy().to_string();
                        if n.ends_with(".body") && !used.contains(&n) {
                            let _ = std::fs::remove_file(f.path());
                        }
                    }
                }
            }
        }
        o
    }

    /// Caches e entradas (JSON), para as ferramentas de desenvolvedor.
    pub fn inspect(&mut self, origin: &str) -> String {
        let o = self.load(origin);
        let mut out = String::from("[");
        for (i, (name, entries)) in o.caches.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "{{\"name\":{},\"entries\":[",
                crate::json_str(name)
            ));
            for (j, e) in entries.iter().take(500).enumerate() {
                if j > 0 {
                    out.push(',');
                }
                let ct = e
                    .resp_headers
                    .iter()
                    .find(|(k, _)| k == "content-type")
                    .map_or("", |(_, v)| v.as_str());
                out.push_str(&format!(
                    "{{\"url\":{},\"method\":{},\"status\":{},\"type\":{},\"mime\":{},\"size\":{}}}",
                    crate::json_str(&e.url),
                    crate::json_str(&e.method),
                    e.status,
                    crate::json_str(&e.rtype),
                    crate::json_str(ct),
                    e.size
                ));
            }
            out.push_str("]}");
        }
        out.push(']');
        out
    }

    pub fn usage(&mut self, origin: &str) -> u64 {
        self.load(origin)
            .caches
            .iter()
            .flat_map(|(_, es)| es.iter())
            .map(|e| e.size + e.url.len() as u64 + 256)
            .sum()
    }

    fn save(&mut self, origin: &str) -> Result<(), String> {
        let Some(dir) = self.dir(origin) else {
            return Ok(());
        };
        let o = self.load(origin);
        let data = encode_index(&o.caches);
        log::write_atomic(&dir.join("index.bin"), &data)
            .map_err(|e| err("UnknownError", &e.to_string()))?;
        // Corpos que nenhuma entrada usa mais.
        let used: HashSet<String> = o
            .caches
            .iter()
            .flat_map(|(_, es)| es.iter().map(|e| format!("{}.body", e.body)))
            .collect();
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for f in rd.flatten() {
                let n = f.file_name().to_string_lossy().to_string();
                if n.ends_with(".body") && !used.contains(&n) {
                    let _ = std::fs::remove_file(f.path());
                }
            }
        }
        Ok(())
    }

    fn body(&mut self, origin: &str, hash: &str) -> Vec<u8> {
        if let Some(dir) = self.dir(origin) {
            return std::fs::read(dir.join(format!("{hash}.body"))).unwrap_or_default();
        }
        self.load(origin)
            .mem
            .get(hash)
            .map(|b| b.to_vec())
            .unwrap_or_default()
    }

    fn response(&mut self, origin: &str, e: &Entry) -> PVal {
        let body = self.body(origin, &e.body);
        PVal::list([
            e.resp_url.as_str().into(),
            (e.status as f64).into(),
            e.status_text.as_str().into(),
            headers_val(&e.resp_headers),
            e.rtype.as_str().into(),
            PVal::Bytes(body),
        ])
    }

    pub fn call(&mut self, origin: &str, method: &str, a: &PVal, quota_left: i64) -> Res {
        match method {
            "cache.keys" => Ok(PVal::list(
                self.load(origin)
                    .caches
                    .iter()
                    .map(|(n, _)| n.as_str().into()),
            )),
            "cache.has" => {
                let name = a.at(0).as_str().unwrap_or("").to_string();
                Ok(self
                    .load(origin)
                    .caches
                    .iter()
                    .any(|(n, _)| *n == name)
                    .into())
            }
            "cache.open" => {
                let name = a.at(0).as_str().unwrap_or("").to_string();
                let o = self.load(origin);
                if !o.caches.iter().any(|(n, _)| *n == name) {
                    o.caches.push((name, Vec::new()));
                    self.save(origin)?;
                }
                Ok(PVal::Null)
            }
            "cache.drop" => {
                let name = a.at(0).as_str().unwrap_or("").to_string();
                let o = self.load(origin);
                let before = o.caches.len();
                o.caches.retain(|(n, _)| *n != name);
                let removed = o.caches.len() != before;
                if removed {
                    self.save(origin)?;
                }
                Ok(removed.into())
            }
            "cache.match" => {
                let name = a.at(0).as_str().map(str::to_string);
                // Sem URL (`matchAll()` sem pedido): todas as respostas.
                let q = (!a.at(1).is_null()).then(|| Query::from_args(a, 1));
                let all = a.at(7).as_bool().unwrap_or(false);
                let hits: Vec<Entry> = self
                    .load(origin)
                    .caches
                    .iter()
                    .filter(|(n, _)| name.as_ref().map_or(true, |x| x == n))
                    .flat_map(|(_, es)| {
                        es.iter()
                            .filter(|e| q.as_ref().map_or(true, |q| q.matches(e)))
                            .cloned()
                    })
                    .take(if all { usize::MAX } else { 1 })
                    .collect();
                Ok(PVal::list(hits.iter().map(|e| self.response(origin, e))))
            }
            "cache.requests" => {
                let name = a.at(0).as_str().unwrap_or("").to_string();
                let q = (!a.at(1).is_null()).then(|| Query::from_args(a, 1));
                let o = self.load(origin);
                let Some((_, es)) = o.caches.iter().find(|(n, _)| *n == name) else {
                    return Err(err("NotFoundError", "o cache foi apagado"));
                };
                Ok(PVal::list(
                    es.iter()
                        .filter(|e| q.as_ref().map_or(true, |q| q.matches(e)))
                        .map(|e| {
                            PVal::list([
                                e.url.as_str().into(),
                                e.method.as_str().into(),
                                headers_val(&e.req_headers),
                            ])
                        }),
                ))
            }
            "cache.remove" => {
                let name = a.at(0).as_str().unwrap_or("").to_string();
                let q = Query::from_args(a, 1);
                let o = self.load(origin);
                let Some((_, es)) = o.caches.iter_mut().find(|(n, _)| *n == name) else {
                    return Ok(false.into());
                };
                let before = es.len();
                es.retain(|e| !q.matches(e));
                let removed = es.len() != before;
                if removed {
                    self.save(origin)?;
                }
                Ok(removed.into())
            }
            "cache.put" => {
                let name = a.at(0).as_str().unwrap_or("").to_string();
                let items = a.at(1).as_list().unwrap_or(&[]).to_vec();
                let mut new_entries = Vec::new();
                let mut added: i64 = 0;
                for it in &items {
                    let body = it.at(8).as_bytes().unwrap_or(&[]).to_vec();
                    let status = it.at(4).as_num().unwrap_or(200.0);
                    if !(0.0..=999.0).contains(&status) {
                        return Err(err("TypeError", "status inválido"));
                    }
                    let hash = body_hash(&body);
                    added += body.len() as i64 + 256;
                    new_entries.push((
                        Entry {
                            url: it.at(0).as_str().unwrap_or("").to_string(),
                            method: it.at(1).as_str().unwrap_or("GET").to_ascii_uppercase(),
                            req_headers: headers_of(it.at(2)),
                            resp_url: it.at(3).as_str().unwrap_or("").to_string(),
                            status: status as u16,
                            status_text: it.at(5).as_str().unwrap_or("").to_string(),
                            resp_headers: headers_of(it.at(6)),
                            rtype: it.at(7).as_str().unwrap_or("basic").to_string(),
                            body: hash,
                            size: body.len() as u64,
                        },
                        body,
                    ));
                }
                if added > quota_left {
                    return Err(err("QuotaExceededError", "a cota de armazenamento acabou"));
                }
                // Corpos primeiro.
                let dir = self.dir(origin);
                for (e, body) in &new_entries {
                    match &dir {
                        Some(d) => {
                            let p = d.join(format!("{}.body", e.body));
                            if !p.exists() {
                                log::write_atomic(&p, body)
                                    .map_err(|x| err("UnknownError", &x.to_string()))?;
                            }
                        }
                        None => {
                            self.load(origin)
                                .mem
                                .insert(e.body.clone(), Arc::new(body.clone()));
                        }
                    }
                }
                let o = self.load(origin);
                if !o.caches.iter().any(|(n, _)| *n == name) {
                    o.caches.push((name.clone(), Vec::new()));
                }
                let (_, es) = o
                    .caches
                    .iter_mut()
                    .find(|(n, _)| *n == name)
                    .expect("cache");
                for (e, _) in new_entries {
                    let q = Query {
                        url: e.url.clone(),
                        method: e.method.clone(),
                        headers: e.req_headers.clone(),
                        ignore_search: false,
                        ignore_method: false,
                        ignore_vary: false,
                    };
                    es.retain(|x| !q.matches(x));
                    es.push(e);
                }
                if dir.is_none() {
                    // Sem perfil: solta corpos que ficaram sem dono.
                    let used: HashSet<String> = o
                        .caches
                        .iter()
                        .flat_map(|(_, es)| es.iter().map(|e| e.body.clone()))
                        .collect();
                    o.mem.retain(|k, _| used.contains(k));
                }
                self.save(origin)?;
                Ok(PVal::Null)
            }
            _ => Err(err("NotSupportedError", "método desconhecido")),
        }
    }

    pub fn clear_origin(&mut self, origin: &str) {
        if let Some(d) = self.dir(origin) {
            let _ = std::fs::remove_dir_all(d);
        }
        self.origins.remove(origin);
    }
}

fn put_headers(w: &mut W, h: &Headers) {
    w.u32(h.len() as u32);
    for (k, v) in h {
        w.str(k);
        w.str(v);
    }
}

fn get_headers(r: &mut Rd) -> Option<Headers> {
    let n = r.u32()? as usize;
    let mut h = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        h.push((r.str()?, r.str()?));
    }
    Some(h)
}

fn encode_index(caches: &[(String, Vec<Entry>)]) -> Vec<u8> {
    let mut w = W::default();
    w.0.extend_from_slice(b"RUSHCAC1");
    w.u32(caches.len() as u32);
    for (name, es) in caches {
        w.str(name);
        w.u32(es.len() as u32);
        for e in es {
            w.str(&e.url);
            w.str(&e.method);
            put_headers(&mut w, &e.req_headers);
            w.str(&e.resp_url);
            w.u32(e.status as u32);
            w.str(&e.status_text);
            put_headers(&mut w, &e.resp_headers);
            w.str(&e.rtype);
            w.str(&e.body);
            w.u64(e.size);
        }
    }
    let crc = log::crc32(&w.0);
    w.u32(crc);
    w.0
}

fn decode_index(data: &[u8]) -> Option<Vec<(String, Vec<Entry>)>> {
    if data.len() < 12 || &data[..8] != b"RUSHCAC1" {
        return None;
    }
    let (body, tail) = data.split_at(data.len() - 4);
    if log::crc32(body) != u32::from_le_bytes([tail[0], tail[1], tail[2], tail[3]]) {
        return None;
    }
    let mut r = Rd::new(&body[8..]);
    let n = r.u32()? as usize;
    let mut out = Vec::with_capacity(n.min(1024));
    for _ in 0..n {
        let name = r.str()?;
        let ne = r.u32()? as usize;
        let mut es = Vec::with_capacity(ne.min(4096));
        for _ in 0..ne {
            es.push(Entry {
                url: r.str()?,
                method: r.str()?,
                req_headers: get_headers(&mut r)?,
                resp_url: r.str()?,
                status: r.u32()? as u16,
                status_text: r.str()?,
                resp_headers: get_headers(&mut r)?,
                rtype: r.str()?,
                body: r.str()?,
                size: r.u64()?,
            });
        }
        out.push((name, es));
    }
    Some(out)
}
