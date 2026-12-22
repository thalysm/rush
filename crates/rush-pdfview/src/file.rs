//! Estrutura do arquivo: tabelas de referência (clássicas, em fluxo e
//! híbridas), recuperação de arquivos estragados, fluxos de objetos, cifra e
//! resolução de referências.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use crate::crypt::{Crypt, Crypto, Failure};
use crate::filter::{self, Params};
use crate::obj::{is_space, Bytes, Dict, Id, Lexer, Obj, Stream, Token};

/// Objetos numa tabela de referências.
const MAX_OBJECTS: u32 = 8_000_000;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Entry {
    Free,
    At(usize, u16),
    /// Dentro do fluxo de objetos `.0`, na posição `.1`.
    In(u32, u32),
}

/// Fluxo de objetos já decodificado.
struct Packed {
    data: Vec<u8>,
    /// (número, onde começa em `data`).
    index: Vec<(u32, usize)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum OpenError {
    NotPdf,
    /// Precisa de senha; `true` se a que veio está errada.
    Password(bool),
    Unsupported,
    Damaged,
}

pub struct File {
    data: Arc<Vec<u8>>,
    /// Posição do `%PDF-`: os endereços contam a partir dela.
    base: usize,
    xref: RefCell<HashMap<u32, Entry>>,
    pub trailer: Dict,
    cache: RefCell<HashMap<u32, Obj>>,
    packed: RefCell<HashMap<u32, Option<Rc<Packed>>>>,
    loading: RefCell<HashSet<u32>>,
    crypt: Option<Crypt>,
    crypto: Rc<dyn Crypto>,
    encrypt_id: Option<u32>,
    recovered: Cell<bool>,
}

impl File {
    pub fn open(
        data: Arc<Vec<u8>>,
        password: &[u8],
        crypto: Rc<dyn Crypto>,
    ) -> Result<File, OpenError> {
        let head = &data[..data.len().min(4096)];
        let base = find(head, b"%PDF-", 0).ok_or(OpenError::NotPdf)?;
        let mut f = File {
            data,
            base,
            xref: Default::default(),
            trailer: Dict::default(),
            cache: Default::default(),
            packed: Default::default(),
            loading: Default::default(),
            crypt: None,
            crypto,
            encrypt_id: None,
            recovered: Cell::new(false),
        };
        let mut ok = f.read_xref();
        if ok {
            f.unlock(password)?;
            ok = f.sound();
        }
        if !ok {
            f.recover();
            f.unlock(password)?;
            f.recover_packed();
            if !f.sound() {
                f.find_catalog();
            }
            if !f.sound() {
                return Err(OpenError::Damaged);
            }
        }
        Ok(f)
    }

    /// O catálogo e a primeira página existem?
    fn sound(&self) -> bool {
        let root = self.get(&self.trailer, "Root");
        let Some(cat) = root.dict() else { return false };
        let pages = self.get(cat, "Pages");
        let Some(pages) = pages.dict() else {
            return false;
        };
        match pages.get("Kids") {
            Some(k) => self.resolve(k).array().is_some_and(|k| {
                k.is_empty() || k.iter().any(|k| self.resolve(k).dict().is_some())
            }),
            None => pages.name("Type") == Some("Page"),
        }
    }

    pub fn was_recovered(&self) -> bool {
        self.recovered.get()
    }

    /// Versão do cabeçalho (`1.7`).
    pub fn version(&self) -> String {
        self.data[self.base + 5..]
            .iter()
            .take(3)
            .take_while(|b| b.is_ascii_digit() || **b == b'.')
            .map(|b| *b as char)
            .collect()
    }

    pub fn encrypted(&self) -> bool {
        self.crypt.is_some()
    }

    fn unlock(&mut self, password: &[u8]) -> Result<(), OpenError> {
        self.crypt = None;
        self.encrypt_id = match self.trailer.get("Encrypt") {
            None | Some(Obj::Null) => return Ok(()),
            Some(Obj::Ref(i)) => Some(i.num),
            Some(_) => None,
        };
        let enc = self.get(&self.trailer, "Encrypt");
        let Some(enc) = enc.dict() else { return Ok(()) };
        let enc = self.deep(&Obj::Dict(Rc::new(enc.clone())), 4);
        let id = self.get(&self.trailer, "ID");
        let id = id.array().and_then(|a| a.first()).map(|o| self.resolve(o));
        let id = id.as_ref().and_then(Obj::str).unwrap_or(&[]);
        let enc = enc.dict().cloned().unwrap_or_default();
        let c = Crypt::open(&*self.crypto, &enc, id, password).map_err(|e| match e {
            Failure::Password => OpenError::Password(!password.is_empty()),
            Failure::Unsupported => OpenError::Unsupported,
        })?;
        self.crypt = Some(c);
        // O que foi lido antes da chave estava cifrado.
        self.cache.borrow_mut().clear();
        self.packed.borrow_mut().clear();
        Ok(())
    }

    /// Resolve as referências de dentro de `o`, até `depth` níveis.
    pub fn deep(&self, o: &Obj, depth: u32) -> Obj {
        let o = self.resolve(o);
        if depth == 0 {
            return o;
        }
        match &o {
            Obj::Array(a) => {
                Obj::Array(Rc::new(a.iter().map(|v| self.deep(v, depth - 1)).collect()))
            }
            Obj::Dict(d) => Obj::Dict(Rc::new(Dict(
                d.0.iter()
                    .map(|(k, v)| (Rc::clone(k), self.deep(v, depth - 1)))
                    .collect(),
            ))),
            _ => o,
        }
    }

    // ---------------------------------------------------------- referências

    fn read_xref(&mut self) -> bool {
        let tail = self.data.len().saturating_sub(2048);
        let Some(p) = rfind(&self.data[tail..], b"startxref") else {
            return false;
        };
        let mut lx = Lexer::new(&self.data, tail + p + 9);
        let Some(Obj::Int(at)) = lx.object() else {
            return false;
        };
        let mut next = vec![at];
        let mut seen = HashSet::new();
        let mut first = true;
        while let Some(at) = next.pop() {
            if at < 0 || !seen.insert(at) || seen.len() > 4096 {
                continue;
            }
            let Some(at) = (at as usize).checked_add(self.base) else {
                continue;
            };
            let Some(t) = self.xref_at(at) else {
                if first {
                    return false;
                }
                // Uma tabela antiga perdida não derruba as novas; o que
                // faltar aparece como objeto nulo.
                continue;
            };
            next.extend(t.int("Prev"));
            // Arquivo híbrido: a tabela em fluxo vem antes da anterior.
            next.extend(t.int("XRefStm"));
            if first {
                self.trailer = t;
                first = false;
            } else {
                for k in ["Root", "Encrypt", "ID", "Info"] {
                    if self.trailer.get(k).is_none() {
                        if let Some(v) = t.get(k) {
                            self.trailer.set(k, v.clone());
                        }
                    }
                }
            }
        }
        self.trailer.get("Root").is_some()
    }

    /// Lê uma tabela (de qualquer tipo) e devolve o `trailer` dela.
    fn xref_at(&self, at: usize) -> Option<Dict> {
        let data = Arc::clone(&self.data);
        let mut lx = Lexer::new(&data, at);
        lx.skip_space();
        if data.get(lx.at..)?.starts_with(b"xref") {
            lx.at += 4;
            return self.xref_table(&mut lx);
        }
        let (_, obj) = self.object_at(at, None)?;
        let s = obj.stream()?;
        self.xref_stream(s)
    }

    fn put(&self, num: u32, e: Entry) {
        if num < MAX_OBJECTS {
            // A tabela mais nova vem primeiro: vale a primeira entrada.
            self.xref.borrow_mut().entry(num).or_insert(e);
        }
    }

    fn xref_table(&self, lx: &mut Lexer) -> Option<Dict> {
        loop {
            let back = lx.at;
            match lx.token()? {
                Token::Word(w) if &*w == "trailer" => {
                    return lx.object()?.dict().cloned();
                }
                Token::Obj(Obj::Int(start)) => {
                    let Token::Obj(Obj::Int(n)) = lx.token()? else {
                        return None;
                    };
                    let mut start = u32::try_from(start).ok()?;
                    let n = u32::try_from(n).ok().filter(|n| *n <= MAX_OBJECTS)?;
                    for i in 0..n {
                        let back = lx.at;
                        let (
                            Some(Token::Obj(Obj::Int(off))),
                            Some(Token::Obj(Obj::Int(gen))),
                            Some(Token::Word(k)),
                        ) = (lx.token(), lx.token(), lx.token())
                        else {
                            // Menos entradas do que o cabeçalho diz.
                            lx.at = back;
                            break;
                        };
                        // Tabelas que começam em 1 quando deviam em 0.
                        if i == 0 && start == 1 && &*k == "f" && gen == 65535 && off == 0 {
                            start = 0;
                        }
                        let e = match &*k {
                            "n" => Entry::At(off.max(0) as usize, gen.clamp(0, 65535) as u16),
                            _ => Entry::Free,
                        };
                        self.put(start.saturating_add(i), e);
                    }
                }
                _ => {
                    lx.at = back;
                    return None;
                }
            }
        }
    }

    fn xref_stream(&self, s: &Stream) -> Option<Dict> {
        if s.dict.name("Type") != Some("XRef") {
            return None;
        }
        let data = self.decode(s)?;
        let w: Vec<usize> = s
            .dict
            .get("W")?
            .array()?
            .iter()
            .map(|o| o.int().unwrap_or(0).clamp(0, 8) as usize)
            .collect();
        let [a, b, c] = *w.get(..3)? else { return None };
        let row = a + b + c;
        if row == 0 {
            return None;
        }
        let size = s.dict.int("Size").unwrap_or(0);
        let index: Vec<i64> = match s.dict.get("Index").and_then(Obj::array) {
            Some(v) => v.iter().filter_map(Obj::int).collect(),
            None => vec![0, size],
        };
        let be = |d: &[u8]| d.iter().fold(0u64, |v, b| v << 8 | *b as u64);
        let mut rows = data.chunks_exact(row);
        for p in index.chunks_exact(2) {
            let Ok(start) = u32::try_from(p[0]) else {
                continue;
            };
            for i in 0..p[1].clamp(0, MAX_OBJECTS as i64) as u32 {
                let Some(r) = rows.next() else { break };
                let kind = if a == 0 { 1 } else { be(&r[..a]) };
                let (x, y) = (be(&r[a..a + b]), be(&r[a + b..]));
                let e = match kind {
                    0 => Entry::Free,
                    1 => Entry::At(x as usize, y as u16),
                    2 => Entry::In(x as u32, y as u32),
                    _ => continue,
                };
                self.put(start.saturating_add(i), e);
            }
        }
        Some(s.dict.clone())
    }

    /// Varre o arquivo atrás de `N G obj` e dos `trailer`.
    fn recover(&mut self) {
        self.recovered.set(true);
        self.cache.borrow_mut().clear();
        self.packed.borrow_mut().clear();
        let data = Arc::clone(&self.data);
        self.base = 0;
        let mut map = HashMap::new();
        let mut trailer = Dict::default();
        let mut at = 0;
        while let Some(p) = find(&data, b"obj", at) {
            at = p + 3;
            if data[..p].ends_with(b"end") {
                continue;
            }
            if let Some((num, gen, start)) = header_before(&data, p) {
                if num < MAX_OBJECTS {
                    map.insert(num, Entry::At(start, gen));
                }
            }
        }
        at = 0;
        while let Some(p) = find(&data, b"trailer", at) {
            at = p + 7;
            if let Some(d) = Lexer::new(&data, at).object() {
                for (k, v) in d.dict().map(|d| d.0.as_slice()).unwrap_or(&[]) {
                    trailer.set(k, v.clone());
                }
            }
        }
        *self.xref.borrow_mut() = map;
        if trailer.get("Root").is_none() {
            // Tabelas em fluxo guardam o `trailer` no dicionário delas.
            let mut at = 0;
            while let Some(p) = find(&data, b"/XRef", at) {
                at = p + 5;
                let from = p.saturating_sub(2048);
                let Some(o) = rfind(&data[from..p], b"obj") else {
                    continue;
                };
                if let Some(d) = Lexer::new(&data, from + o + 3).object() {
                    for (k, v) in d.dict().map(|d| d.0.as_slice()).unwrap_or(&[]) {
                        if matches!(&**k, "Root" | "Encrypt" | "ID" | "Info") {
                            trailer.set(k, v.clone());
                        }
                    }
                }
            }
        }
        trailer
            .0
            .retain(|(k, _)| !matches!(&**k, "Prev" | "XRefStm"));
        self.trailer = trailer;
    }

    /// Depois da varredura (e da senha): os objetos dos fluxos de objetos.
    fn recover_packed(&self) {
        let nums: Vec<u32> = self.xref.borrow().keys().copied().collect();
        for n in nums {
            let o = self.load(n);
            let is = o
                .stream()
                .is_some_and(|s| s.dict.name("Type") == Some("ObjStm"));
            // A varredura toca tudo: não guarda o que não é preciso.
            self.cache.borrow_mut().remove(&n);
            if !is {
                continue;
            }
            if let Some(p) = self.packed(n) {
                for (i, (num, _)) in p.index.iter().enumerate() {
                    self.put(*num, Entry::In(n, i as u32));
                }
            }
        }
    }

    /// Objetos `/Type /Page`, para quando a árvore de páginas se perdeu.
    pub fn loose_pages(&self) -> Vec<u32> {
        let mut nums: Vec<u32> = self.xref.borrow().keys().copied().collect();
        nums.sort_unstable();
        nums.retain(|n| {
            self.load(*n)
                .dict()
                .is_some_and(|d| d.name("Type") == Some("Page"))
        });
        nums
    }

    fn find_catalog(&mut self) {
        let mut nums: Vec<u32> = self.xref.borrow().keys().copied().collect();
        nums.sort_unstable();
        for n in nums {
            let o = self.load(n);
            if o.dict().is_some_and(|d| d.name("Type") == Some("Catalog")) {
                self.trailer.set("Root", Obj::Ref(Id { num: n, gen: 0 }));
                if self.sound() {
                    return;
                }
            }
        }
    }

    // -------------------------------------------------------------- objetos

    /// Segue referências até um objeto direto.
    pub fn resolve(&self, o: &Obj) -> Obj {
        let mut o = o.clone();
        for _ in 0..32 {
            match o {
                Obj::Ref(id) => o = self.load(id.num),
                _ => return o,
            }
        }
        Obj::Null
    }

    /// Valor de `key`, resolvido (`Null` se falta).
    pub fn get(&self, d: &Dict, key: &str) -> Obj {
        d.get(key).map_or(Obj::Null, |o| self.resolve(o))
    }

    /// O primeiro de `keys` que existe (nomes abreviados).
    pub fn get2(&self, d: &Dict, a: &str, b: &str) -> Obj {
        match d.get(a).or_else(|| d.get(b)) {
            Some(o) => self.resolve(o),
            None => Obj::Null,
        }
    }

    pub fn nums(&self, o: &Obj) -> Vec<f32> {
        let o = self.resolve(o);
        o.array()
            .unwrap_or(&[])
            .iter()
            .map(|v| self.resolve(v).f32().unwrap_or(0.0))
            .collect()
    }

    fn load(&self, num: u32) -> Obj {
        if let Some(o) = self.cache.borrow().get(&num) {
            return o.clone();
        }
        // Referência circular (`/Length` do próprio fluxo, por exemplo).
        if !self.loading.borrow_mut().insert(num) {
            return Obj::Null;
        }
        let e = self.xref.borrow().get(&num).copied();
        let o = match e {
            Some(Entry::At(off, gen)) => self
                .object_at(off.saturating_add(self.base), Some(Id { num, gen }))
                .map(|p| p.1),
            Some(Entry::In(stm, i)) => self.unpack(num, stm, i),
            _ => None,
        }
        .unwrap_or_default();
        self.loading.borrow_mut().remove(&num);
        self.cache.borrow_mut().insert(num, o.clone());
        o
    }

    fn unpack(&self, num: u32, stm: u32, i: u32) -> Option<Obj> {
        let p = self.packed(stm)?;
        let at = match p.index.get(i as usize) {
            Some(e) if e.0 == num => e.1,
            _ => p.index.iter().find(|e| e.0 == num)?.1,
        };
        Lexer::new(&p.data, at).object()
    }

    fn packed(&self, num: u32) -> Option<Rc<Packed>> {
        if let Some(p) = self.packed.borrow().get(&num) {
            return p.clone();
        }
        let make = || {
            // Um fluxo de objetos não pode morar noutro.
            if !matches!(self.xref.borrow().get(&num), Some(Entry::At(..))) {
                return None;
            }
            let o = self.load(num);
            let s = o.stream()?;
            let data = self.decode(s)?;
            let n = self.get(&s.dict, "N").int()?.clamp(0, 1 << 20);
            let first = self.get(&s.dict, "First").int()?.max(0) as usize;
            let mut lx = Lexer::new(&data, 0);
            let mut index = Vec::new();
            for _ in 0..n {
                let (Some(Token::Obj(Obj::Int(a))), Some(Token::Obj(Obj::Int(b)))) =
                    (lx.token(), lx.token())
                else {
                    break;
                };
                if let (Ok(a), Ok(b)) = (u32::try_from(a), usize::try_from(b)) {
                    index.push((a, first.saturating_add(b)));
                }
            }
            Some(Rc::new(Packed { data, index }))
        };
        let p = make();
        self.packed.borrow_mut().insert(num, p.clone());
        p
    }

    /// Objeto indireto em `at`. `want`: o que a tabela diz que está ali.
    fn object_at(&self, at: usize, want: Option<Id>) -> Option<(Id, Obj)> {
        let data = &self.data;
        let mut lx = Lexer::new(data, at);
        let Token::Obj(Obj::Int(num)) = lx.token()? else {
            return None;
        };
        let Token::Obj(Obj::Int(gen)) = lx.token()? else {
            return None;
        };
        let Token::Word(w) = lx.token()? else {
            return None;
        };
        // `obj` às vezes vem colado no que segue (`obj<<` já se separa).
        if &*w != "obj" {
            return None;
        }
        let id = Id {
            num: u32::try_from(num).ok()?,
            gen: gen.clamp(0, 65535) as u16,
        };
        if want.is_some_and(|w| w.num != id.num) {
            return None;
        }
        let o = lx.object().unwrap_or_default();
        let Obj::Dict(d) = &o else {
            return Some((id, self.decrypt(o, id, 0)));
        };
        lx.skip_space();
        if !data.get(lx.at..)?.starts_with(b"stream") {
            return Some((id, self.decrypt(o, id, 0)));
        }
        let mut from = lx.at + 6;
        match data.get(from) {
            Some(b'\r') => {
                from += if data.get(from + 1) == Some(&b'\n') {
                    2
                } else {
                    1
                }
            }
            Some(b'\n') => from += 1,
            _ => {}
        }
        let len = self
            .get(d, "Length")
            .int()
            .and_then(|n| usize::try_from(n).ok());
        let ends = |to: usize| {
            let mut p = to;
            while data.get(p).copied().is_some_and(is_space) {
                p += 1;
            }
            data.get(p..)
                .is_some_and(|r| r.starts_with(b"endstream") || r.starts_with(b"endobj"))
        };
        let to = match len.and_then(|n| from.checked_add(n)) {
            Some(to) if to <= data.len() && ends(to) => to,
            _ => {
                let mut to = find(data, b"endstream", from)
                    .or_else(|| find(data, b"endobj", from))
                    .unwrap_or(data.len());
                if to > from && data[to - 1] == b'\n' {
                    to -= 1;
                }
                if to > from && data[to - 1] == b'\r' {
                    to -= 1;
                }
                to
            }
        };
        let mut bytes = Bytes::slice(data, from, to);
        if let Some(c) = &self.crypt {
            let kind = d.name("Type");
            let plain = kind == Some("XRef")
                || (kind == Some("Metadata") && !c.metadata)
                || self.identity_filter(d);
            if !plain {
                bytes = c.stream(&*self.crypto, id, &bytes).into();
            }
        }
        let Obj::Dict(d) = self.decrypt(o, id, 0) else {
            return None;
        };
        Some((
            id,
            Obj::Stream(Rc::new(Stream {
                dict: (*d).clone(),
                data: bytes,
            })),
        ))
    }

    /// `/Filter /Crypt` com `/Name /Identity`: fluxo que ficou sem cifra.
    fn identity_filter(&self, d: &Dict) -> bool {
        let f = self.get(d, "Filter");
        let crypt = f.name() == Some("Crypt")
            || f.array()
                .is_some_and(|a| a.first().and_then(Obj::name) == Some("Crypt"));
        crypt && {
            let p = self.get(d, "DecodeParms");
            let p = p
                .array()
                .and_then(|a| a.first())
                .map_or(p.clone(), |o| self.resolve(o));
            p.dict().and_then(|p| p.name("Name")).unwrap_or("Identity") == "Identity"
        }
    }

    fn decrypt(&self, o: Obj, id: Id, depth: u32) -> Obj {
        let Some(c) = &self.crypt else { return o };
        if Some(id.num) == self.encrypt_id || depth > 70 {
            return o;
        }
        match o {
            Obj::Str(s) => Obj::Str(c.string(&*self.crypto, id, &s).into()),
            Obj::Array(a) => Obj::Array(Rc::new(
                a.iter()
                    .map(|v| self.decrypt(v.clone(), id, depth + 1))
                    .collect(),
            )),
            Obj::Dict(d) => Obj::Dict(Rc::new(Dict(
                d.0.iter()
                    .map(|(k, v)| (Rc::clone(k), self.decrypt(v.clone(), id, depth + 1)))
                    .collect(),
            ))),
            o => o,
        }
    }

    // --------------------------------------------------------------- fluxos

    /// Filtros do fluxo com os parâmetros.
    pub fn filters(&self, d: &Dict) -> Vec<(Rc<str>, Option<Rc<Dict>>)> {
        let f = self.get2(d, "Filter", "F");
        let p = self.get2(d, "DecodeParms", "DP");
        let dict = |o: &Obj| match self.deep(o, 1) {
            Obj::Dict(d) => Some(d),
            _ => None,
        };
        match &f {
            Obj::Name(n) => {
                let p = p.array().and_then(|a| a.first().cloned()).unwrap_or(p);
                vec![(Rc::clone(n), dict(&p))]
            }
            Obj::Array(a) => a
                .iter()
                .take(16)
                .enumerate()
                .filter_map(|(i, n)| {
                    let Obj::Name(n) = self.resolve(n) else {
                        return None;
                    };
                    let p = match &p {
                        Obj::Array(ps) => ps.get(i).and_then(dict),
                        o => dict(o),
                    };
                    Some((n, p))
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Bytes decodificados (`None` se sobra um filtro de imagem).
    pub fn decode(&self, s: &Stream) -> Option<Vec<u8>> {
        let (data, rest) = self.decode_until_image(s);
        rest.is_none().then_some(data)
    }

    /// Aplica os filtros de bytes; para no primeiro de imagem e o devolve.
    #[allow(clippy::type_complexity)]
    pub fn decode_until_image(&self, s: &Stream) -> (Vec<u8>, Option<(Rc<str>, Option<Rc<Dict>>)>) {
        let mut data: Option<Vec<u8>> = None;
        for (name, p) in self.filters(&s.dict) {
            if &*name == "Crypt" {
                continue;
            }
            let src: &[u8] = data.as_deref().unwrap_or(&s.data);
            match filter::decode(&name, src, &Params::new(p.as_deref()), filter::MAX_OUT) {
                Some(d) => data = Some(d),
                None => return (data.unwrap_or_else(|| s.data.to_vec()), Some((name, p))),
            }
        }
        (data.unwrap_or_else(|| s.data.to_vec()), None)
    }
}

/// `N G ` logo antes de `obj` em `p`: (número, geração, onde começa).
fn header_before(d: &[u8], p: usize) -> Option<(u32, u16, usize)> {
    let back = |mut e: usize| -> Option<(u64, usize)> {
        let end = e;
        while e > 0 && d[e - 1].is_ascii_digit() && end - e < 11 {
            e -= 1;
        }
        let v = std::str::from_utf8(&d[e..end]).ok()?.parse().ok()?;
        Some((v, e))
    };
    let spaces = |mut e: usize| {
        let s = e;
        while e > 0 && is_space(d[e - 1]) {
            e -= 1;
        }
        (e < s).then_some(e)
    };
    let e = spaces(p).unwrap_or(p);
    let (gen, e) = back(e)?;
    let (num, start) = back(spaces(e)?)?;
    Some((u32::try_from(num).ok()?, u16::try_from(gen).ok()?, start))
}

pub fn find(d: &[u8], pat: &[u8], from: usize) -> Option<usize> {
    let first = *pat.first()?;
    let mut at = from;
    while let Some(i) = d.get(at..)?.iter().position(|b| *b == first) {
        at += i;
        if d[at..].starts_with(pat) {
            return Some(at);
        }
        at += 1;
    }
    None
}

fn rfind(d: &[u8], pat: &[u8]) -> Option<usize> {
    (0..=d.len().checked_sub(pat.len())?)
        .rev()
        .find(|i| d[*i..].starts_with(pat))
}
