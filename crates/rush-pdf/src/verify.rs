//! Verificador estrutural de PDF (para os testes): confere cabeçalho,
//! tabela `xref` (cada deslocamento aponta para o objeto certo), `trailer`,
//! árvore de páginas, fontes (`ToUnicode`, programa incorporado) e extrai
//! o texto das páginas pelos `ToUnicode`, como um leitor faria.

use std::collections::HashMap;
use std::io::Read as _;

/// Valor PDF lido.
#[derive(Clone, Debug, PartialEq)]
pub enum Obj {
    Null,
    Bool(bool),
    Num(f64),
    Name(String),
    Str(Vec<u8>),
    Array(Vec<Obj>),
    Dict(Vec<(String, Obj)>),
    Ref(u32),
    /// Palavra-chave/operador (só em fluxos de conteúdo).
    Op(String),
}

impl Obj {
    pub fn get(&self, k: &str) -> Option<&Obj> {
        match self {
            Obj::Dict(d) => d.iter().find(|(n, _)| n == k).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn num(&self) -> Option<f64> {
        match self {
            Obj::Num(n) => Some(*n),
            _ => None,
        }
    }
    pub fn name(&self) -> Option<&str> {
        match self {
            Obj::Name(n) => Some(n),
            _ => None,
        }
    }
    pub fn array(&self) -> Option<&[Obj]> {
        match self {
            Obj::Array(a) => Some(a),
            _ => None,
        }
    }
    pub fn reference(&self) -> Option<u32> {
        match self {
            Obj::Ref(r) => Some(*r),
            _ => None,
        }
    }
}

struct Lexer<'a> {
    d: &'a [u8],
    p: usize,
}

fn is_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\n' | b'\r' | b'\t' | b'\x0c' | 0)
}

fn is_delim(b: u8) -> bool {
    b"()<>[]{}/%".contains(&b)
}

impl<'a> Lexer<'a> {
    fn skip_ws(&mut self) {
        while self.p < self.d.len() {
            let b = self.d[self.p];
            if is_ws(b) {
                self.p += 1;
            } else if b == b'%' {
                while self.p < self.d.len() && !matches!(self.d[self.p], b'\n' | b'\r') {
                    self.p += 1;
                }
            } else {
                break;
            }
        }
    }

    fn word(&mut self) -> &'a [u8] {
        let s = self.p;
        while self.p < self.d.len() && !is_ws(self.d[self.p]) && !is_delim(self.d[self.p]) {
            self.p += 1;
        }
        &self.d[s..self.p]
    }

    /// Lê um valor; em fluxos de conteúdo, palavras soltas viram `Op`.
    fn value(&mut self) -> Result<Obj, String> {
        self.skip_ws();
        let b = *self.d.get(self.p).ok_or("fim inesperado")?;
        match b {
            b'/' => {
                self.p += 1;
                let w = self.word();
                let mut out = Vec::new();
                let mut i = 0;
                while i < w.len() {
                    if w[i] == b'#' && i + 2 < w.len() {
                        let hex = std::str::from_utf8(&w[i + 1..i + 3]).unwrap_or("");
                        if let Ok(v) = u8::from_str_radix(hex, 16) {
                            out.push(v);
                            i += 3;
                            continue;
                        }
                    }
                    out.push(w[i]);
                    i += 1;
                }
                Ok(Obj::Name(String::from_utf8_lossy(&out).into_owned()))
            }
            b'(' => {
                self.p += 1;
                let mut depth = 1;
                let mut out = Vec::new();
                while self.p < self.d.len() {
                    let c = self.d[self.p];
                    self.p += 1;
                    match c {
                        b'\\' => {
                            let e = *self.d.get(self.p).ok_or("escape no fim")?;
                            self.p += 1;
                            match e {
                                b'n' => out.push(b'\n'),
                                b'r' => out.push(b'\r'),
                                b't' => out.push(b'\t'),
                                b'b' => out.push(8),
                                b'f' => out.push(12),
                                b'0'..=b'7' => {
                                    let mut v = (e - b'0') as u32;
                                    for _ in 0..2 {
                                        match self.d.get(self.p) {
                                            Some(&d @ b'0'..=b'7') => {
                                                v = v * 8 + (d - b'0') as u32;
                                                self.p += 1;
                                            }
                                            _ => break,
                                        }
                                    }
                                    out.push(v as u8);
                                }
                                b'\n' => {}
                                other => out.push(other),
                            }
                        }
                        b'(' => {
                            depth += 1;
                            out.push(c);
                        }
                        b')' => {
                            depth -= 1;
                            if depth == 0 {
                                return Ok(Obj::Str(out));
                            }
                            out.push(c);
                        }
                        _ => out.push(c),
                    }
                }
                Err("cadeia sem fim".into())
            }
            b'<' if self.d.get(self.p + 1) == Some(&b'<') => {
                self.p += 2;
                let mut d = Vec::new();
                loop {
                    self.skip_ws();
                    if self.d.get(self.p..self.p + 2) == Some(b">>") {
                        self.p += 2;
                        return Ok(Obj::Dict(d));
                    }
                    let k = match self.value()? {
                        Obj::Name(n) => n,
                        other => return Err(format!("chave de dicionário inválida: {other:?}")),
                    };
                    let v = self.value()?;
                    d.push((k, v));
                }
            }
            b'<' => {
                self.p += 1;
                let s = self.p;
                while self.p < self.d.len() && self.d[self.p] != b'>' {
                    self.p += 1;
                }
                let hex: Vec<u8> = self.d[s..self.p]
                    .iter()
                    .copied()
                    .filter(|c| !is_ws(*c))
                    .collect();
                self.p += 1;
                let mut out = Vec::with_capacity(hex.len() / 2);
                for ch in hex.chunks(2) {
                    let t = if ch.len() == 2 {
                        [ch[0], ch[1]]
                    } else {
                        [ch[0], b'0']
                    };
                    let v = u8::from_str_radix(std::str::from_utf8(&t).unwrap_or("x"), 16)
                        .map_err(|_| "hex inválido")?;
                    out.push(v);
                }
                Ok(Obj::Str(out))
            }
            b'[' => {
                self.p += 1;
                let mut a = Vec::new();
                loop {
                    self.skip_ws();
                    if self.d.get(self.p) == Some(&b']') {
                        self.p += 1;
                        return Ok(Obj::Array(a));
                    }
                    a.push(self.value()?);
                }
            }
            _ => {
                let w = self.word();
                if w.is_empty() {
                    self.p += 1;
                    return Err(format!("caractere inesperado {:?}", b as char));
                }
                let s = std::str::from_utf8(w).map_err(|_| "palavra inválida")?;
                if let Ok(n) = s.parse::<f64>() {
                    // `n 0 R`?
                    let save = self.p;
                    self.skip_ws();
                    let g = self.word();
                    if !g.is_empty() && g.iter().all(u8::is_ascii_digit) {
                        self.skip_ws();
                        if self.d.get(self.p) == Some(&b'R')
                            && self
                                .d
                                .get(self.p + 1)
                                .map_or(true, |c| is_ws(*c) || is_delim(*c))
                        {
                            self.p += 1;
                            return Ok(Obj::Ref(n as u32));
                        }
                    }
                    self.p = save;
                    return Ok(Obj::Num(n));
                }
                Ok(match s {
                    "true" => Obj::Bool(true),
                    "false" => Obj::Bool(false),
                    "null" => Obj::Null,
                    _ => Obj::Op(s.to_string()),
                })
            }
        }
    }
}

/// Um objeto indireto lido: dicionário/valor e, se for fluxo, os bytes
/// já descomprimidos.
pub struct Indirect {
    pub value: Obj,
    pub data: Option<Vec<u8>>,
}

/// Resultado da verificação.
pub struct Report {
    pub objects: HashMap<u32, Indirect>,
    pub root: u32,
    pub pages: Vec<u32>,
    /// Texto extraído de cada página.
    pub text: Vec<String>,
    pub fonts: usize,
    pub links: usize,
    pub outline: usize,
}

impl Report {
    pub fn get(&self, id: u32) -> Option<&Obj> {
        self.objects.get(&id).map(|o| &o.value)
    }

    /// Segue uma referência (ou devolve o próprio valor).
    pub fn resolve<'a>(&'a self, o: &'a Obj) -> Option<&'a Obj> {
        match o {
            Obj::Ref(r) => self.get(*r),
            other => Some(other),
        }
    }
}

fn inflate(d: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    flate2::read::ZlibDecoder::new(d)
        .read_to_end(&mut out)
        .map_err(|e| format!("Flate inválido: {e}"))?;
    Ok(out)
}

fn parse_indirect(pdf: &[u8], off: usize, id: u32) -> Result<Indirect, String> {
    let mut lx = Lexer { d: pdf, p: off };
    let n = lx.value()?;
    let g = lx.value()?;
    let kw = lx.value()?;
    if n != Obj::Num(id as f64) || g != Obj::Num(0.0) || kw != Obj::Op("obj".into()) {
        return Err(format!(
            "xref do objeto {id} aponta para {n:?} {g:?} {kw:?}"
        ));
    }
    let value = lx.value()?;
    lx.skip_ws();
    let mut data = None;
    if pdf[lx.p..].starts_with(b"stream") {
        let mut s = lx.p + 6;
        if pdf.get(s) == Some(&b'\r') {
            s += 1;
        }
        if pdf.get(s) == Some(&b'\n') {
            s += 1;
        }
        let len = value
            .get("Length")
            .and_then(Obj::num)
            .ok_or(format!("fluxo {id} sem /Length direto"))? as usize;
        let raw = pdf
            .get(s..s + len)
            .ok_or(format!("fluxo {id} passa do fim"))?;
        let after = &pdf[s + len..];
        let after = after.strip_prefix(b"\r").unwrap_or(after);
        let after = after.strip_prefix(b"\n").unwrap_or(after);
        if !after.starts_with(b"endstream") {
            return Err(format!("fluxo {id}: /Length não bate com endstream"));
        }
        let filter = value.get("Filter").and_then(Obj::name);
        data = Some(match filter {
            Some("FlateDecode") => inflate(raw)?,
            _ => raw.to_vec(),
        });
    } else if lx.value()? != Obj::Op("endobj".into()) {
        return Err(format!("objeto {id} sem endobj"));
    }
    Ok(Indirect { value, data })
}

/// `ToUnicode` lido: código de glifo → texto.
fn parse_cmap(d: &[u8]) -> HashMap<u16, String> {
    let mut m = HashMap::new();
    let mut lx = Lexer { d, p: 0 };
    let mut stack: Vec<Obj> = Vec::new();
    let mut mode = "";
    while lx.p < d.len() {
        let Ok(v) = lx.value() else { break };
        match v {
            Obj::Op(op) => {
                match op.as_str() {
                    "beginbfchar" => mode = "char",
                    "beginbfrange" => mode = "range",
                    "endbfchar" | "endbfrange" => mode = "",
                    _ => {}
                }
                stack.clear();
            }
            other => {
                stack.push(other);
                let utf16 = |s: &[u8]| -> String {
                    let u: Vec<u16> = s
                        .chunks_exact(2)
                        .map(|c| u16::from_be_bytes([c[0], c[1]]))
                        .collect();
                    String::from_utf16_lossy(&u)
                };
                let code = |s: &[u8]| -> u16 { s.iter().fold(0u16, |a, &b| (a << 8) | b as u16) };
                if mode == "char" && stack.len() == 2 {
                    if let (Obj::Str(a), Obj::Str(b)) = (&stack[0], &stack[1]) {
                        m.insert(code(a), utf16(b));
                    }
                    stack.clear();
                } else if mode == "range" && stack.len() == 3 {
                    if let (Obj::Str(a), Obj::Str(b), Obj::Str(c)) =
                        (&stack[0], &stack[1], &stack[2])
                    {
                        let (lo, hi) = (code(a), code(b));
                        let base = utf16(c);
                        if let Some(first) = base.chars().next() {
                            for (k, g) in (lo..=hi).enumerate() {
                                if let Some(ch) = char::from_u32(first as u32 + k as u32) {
                                    m.insert(g, ch.to_string());
                                }
                            }
                        }
                    }
                    stack.clear();
                }
            }
        }
    }
    m
}

/// Lê e confere o arquivo inteiro; `Err` descreve o primeiro defeito.
pub fn verify(pdf: &[u8]) -> Result<Report, String> {
    if !pdf.starts_with(b"%PDF-1.") {
        return Err("cabeçalho %PDF ausente".into());
    }
    let tail = &pdf[pdf.len().saturating_sub(64)..];
    let tail_s = String::from_utf8_lossy(tail);
    if !tail_s.trim_end().ends_with("%%EOF") {
        return Err("sem %%EOF no fim".into());
    }
    let sx = tail_s.rfind("startxref").ok_or("sem startxref")?;
    let xref_off: usize = tail_s[sx + 9..]
        .split_whitespace()
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or("startxref ilegível")?;
    let x = pdf.get(xref_off..).ok_or("startxref fora do arquivo")?;
    if !x.starts_with(b"xref") {
        return Err("startxref não aponta para xref".into());
    }
    let mut lx = Lexer {
        d: pdf,
        p: xref_off + 4,
    };
    let first = lx.value()?.num().ok_or("xref: início")? as u32;
    let count = lx.value()?.num().ok_or("xref: contagem")? as u32;
    if first != 0 {
        return Err("xref deve começar no 0".into());
    }
    lx.skip_ws();
    let table = lx.p;
    let mut objects = HashMap::new();
    for i in 0..count {
        let e = pdf
            .get(table + i as usize * 20..table + i as usize * 20 + 20)
            .ok_or("xref truncada")?;
        if e[18] != b'\r' && e[18] != b' ' || e[19] != b'\n' && e[19] != b'\r' {
            return Err(format!("entrada {i} da xref sem 20 bytes"));
        }
        let off: usize = std::str::from_utf8(&e[..10])
            .ok()
            .and_then(|s| s.parse().ok())
            .ok_or("deslocamento ilegível")?;
        let kind = e[17];
        if i == 0 {
            if kind != b'f' {
                return Err("entrada 0 deve ser livre".into());
            }
            continue;
        }
        if kind != b'n' {
            continue;
        }
        objects.insert(i, parse_indirect(pdf, off, i)?);
    }
    lx.p = table + count as usize * 20;
    if lx.value()? != Obj::Op("trailer".into()) {
        return Err("sem trailer depois da xref".into());
    }
    let trailer = lx.value()?;
    if trailer.get("Size").and_then(Obj::num) != Some(count as f64) {
        return Err("/Size do trailer difere da xref".into());
    }
    let root = trailer
        .get("Root")
        .and_then(Obj::reference)
        .ok_or("trailer sem /Root")?;
    let mut report = Report {
        objects,
        root,
        pages: Vec::new(),
        text: Vec::new(),
        fonts: 0,
        links: 0,
        outline: 0,
    };
    // Toda referência aponta para um objeto existente.
    fn refs(o: &Obj, out: &mut Vec<u32>) {
        match o {
            Obj::Ref(r) => out.push(*r),
            Obj::Array(a) => a.iter().for_each(|v| refs(v, out)),
            Obj::Dict(d) => d.iter().for_each(|(_, v)| refs(v, out)),
            _ => {}
        }
    }
    let mut all = Vec::new();
    for o in report.objects.values() {
        refs(&o.value, &mut all);
    }
    refs(&trailer, &mut all);
    if let Some(bad) = all.iter().find(|r| !report.objects.contains_key(r)) {
        return Err(format!("referência a objeto inexistente {bad}"));
    }
    let cat = report.get(root).ok_or("catálogo ausente")?;
    if cat.get("Type").and_then(Obj::name) != Some("Catalog") {
        return Err("/Root não é /Catalog".into());
    }
    let pages_root = cat
        .get("Pages")
        .and_then(Obj::reference)
        .ok_or("catálogo sem /Pages")?;
    // Árvore de páginas.
    let mut stack = vec![pages_root];
    let mut pages = Vec::new();
    while let Some(id) = stack.pop() {
        let n = report.get(id).ok_or("nó de página ausente")?;
        match n.get("Type").and_then(Obj::name) {
            Some("Pages") => {
                let kids = n
                    .get("Kids")
                    .and_then(Obj::array)
                    .ok_or("/Pages sem /Kids")?;
                for k in kids.iter().rev() {
                    stack.push(k.reference().ok_or("/Kids não é referência")?);
                }
            }
            Some("Page") => pages.push(id),
            _ => return Err(format!("nó {id} da árvore de páginas sem /Type válido")),
        }
    }
    if let Some(Obj::Ref(o)) = cat.get("Outlines") {
        let ol = report.get(*o).ok_or("sumário ausente")?;
        report.outline = ol.get("Count").and_then(Obj::num).unwrap_or(0.0) as usize;
    }
    // Fontes: conferidas uma vez cada.
    let mut cmaps: HashMap<u32, HashMap<u16, String>> = HashMap::new();
    let mut texts = Vec::new();
    let (mut n_links, mut n_fonts) = (0, 0);
    for &pid in &pages {
        let page = report.get(pid).ok_or("página ausente")?;
        let mb = page
            .get("MediaBox")
            .and_then(Obj::array)
            .ok_or("página sem /MediaBox")?;
        if mb.len() != 4 {
            return Err("/MediaBox inválida".into());
        }
        if let Some(a) = page.get("Annots").and_then(Obj::array) {
            n_links += a.len();
        }
        let res = page
            .get("Resources")
            .and_then(|r| report.resolve(r))
            .ok_or("página sem /Resources")?;
        let fonts = res.get("Font").and_then(|f| report.resolve(f));
        let mut font_of: HashMap<String, u32> = HashMap::new();
        if let Some(Obj::Dict(fd)) = fonts {
            for (n, r) in fd {
                let fid = r.reference().ok_or("fonte não é referência")?;
                font_of.insert(n.clone(), fid);
                if cmaps.contains_key(&fid) {
                    continue;
                }
                let f = report.get(fid).ok_or("fonte ausente")?;
                if f.get("Subtype").and_then(Obj::name) != Some("Type0") {
                    return Err("fonte não é Type0".into());
                }
                let tu = f
                    .get("ToUnicode")
                    .and_then(Obj::reference)
                    .ok_or("fonte sem ToUnicode")?;
                let tu = report
                    .objects
                    .get(&tu)
                    .and_then(|o| o.data.as_ref())
                    .ok_or("ToUnicode sem fluxo")?;
                let desc = f
                    .get("DescendantFonts")
                    .and_then(Obj::array)
                    .and_then(|a| a.first())
                    .and_then(Obj::reference)
                    .and_then(|r| report.get(r))
                    .ok_or("Type0 sem DescendantFonts")?;
                let fdsc = desc
                    .get("FontDescriptor")
                    .and_then(Obj::reference)
                    .and_then(|r| report.get(r))
                    .ok_or("CIDFont sem FontDescriptor")?;
                let prog = ["FontFile2", "FontFile3"]
                    .iter()
                    .find_map(|k| fdsc.get(k).and_then(Obj::reference))
                    .ok_or("fonte não incorporada")?;
                let data = report
                    .objects
                    .get(&prog)
                    .and_then(|o| o.data.as_ref())
                    .ok_or("programa da fonte sem fluxo")?;
                if rush_font::Sfnt::parse(data).is_err() {
                    return Err(format!("programa da fonte {fid} não é sfnt válido"));
                }
                cmaps.insert(fid, parse_cmap(tu));
                n_fonts += 1;
            }
        }
        // Conteúdo (fluxo único ou lista).
        let mut content = Vec::new();
        let ids: Vec<u32> = match page.get("Contents") {
            Some(Obj::Ref(r)) => vec![*r],
            Some(Obj::Array(a)) => a.iter().filter_map(Obj::reference).collect(),
            _ => Vec::new(),
        };
        for c in ids {
            let d = report
                .objects
                .get(&c)
                .and_then(|o| o.data.as_ref())
                .ok_or("conteúdo sem fluxo")?;
            content.extend_from_slice(d);
            content.push(b'\n');
        }
        // Formulários (grupos de transparência) entram no texto também.
        let xobjs: HashMap<String, u32> = match res.get("XObject").and_then(|x| report.resolve(x)) {
            Some(Obj::Dict(d)) => d
                .iter()
                .filter_map(|(n, r)| Some((n.clone(), r.reference()?)))
                .collect(),
            _ => HashMap::new(),
        };
        let mut text = String::new();
        extract(&report, &content, &font_of, &cmaps, &xobjs, &mut text, 0)?;
        texts.push(text);
    }
    report.pages = pages;
    report.text = texts;
    report.links = n_links;
    report.fonts = n_fonts;
    Ok(report)
}

fn extract(
    report: &Report,
    content: &[u8],
    font_of: &HashMap<String, u32>,
    cmaps: &HashMap<u32, HashMap<u16, String>>,
    xobjs: &HashMap<String, u32>,
    out: &mut String,
    depth: u32,
) -> Result<(), String> {
    let mut lx = Lexer { d: content, p: 0 };
    let mut args: Vec<Obj> = Vec::new();
    let mut cur: Option<&HashMap<u16, String>> = None;
    let mut last_y: Option<f64> = None;
    let mut q = 0i32;
    loop {
        lx.skip_ws();
        if lx.p >= content.len() {
            break;
        }
        let v = lx.value().map_err(|e| format!("conteúdo: {e}"))?;
        let Obj::Op(op) = v else {
            args.push(v);
            continue;
        };
        let show = |s: &[u8], cur: Option<&HashMap<u16, String>>, out: &mut String| {
            for ch in s.chunks_exact(2) {
                let g = u16::from_be_bytes([ch[0], ch[1]]);
                if let Some(t) = cur.and_then(|m| m.get(&g)) {
                    out.push_str(t);
                }
            }
        };
        match op.as_str() {
            "q" => q += 1,
            "Q" => {
                q -= 1;
                if q < 0 {
                    return Err("Q sem q".into());
                }
            }
            "Tf" => {
                let n = args.first().and_then(Obj::name).ok_or("Tf sem fonte")?;
                let fid = font_of
                    .get(n)
                    .ok_or(format!("fonte {n} fora dos recursos"))?;
                cur = cmaps.get(fid);
            }
            "Tm" => {
                let y = args.get(5).and_then(Obj::num);
                if let (Some(y), Some(ly)) = (y, last_y) {
                    if (y - ly).abs() > 1.0 && !out.ends_with('\n') {
                        out.push('\n');
                    }
                }
                last_y = y.or(last_y);
            }
            "Tj" => {
                if let Some(Obj::Str(s)) = args.first() {
                    show(s, cur, out);
                }
            }
            "TJ" => {
                for a in args.first().and_then(Obj::array).unwrap_or(&[]) {
                    match a {
                        Obj::Str(s) => show(s, cur, out),
                        Obj::Num(n) if *n < -250.0 && !out.ends_with(' ') => out.push(' '),
                        _ => {}
                    }
                }
            }
            "Do" if depth < 8 => {
                if let Some(id) = args.first().and_then(Obj::name).and_then(|n| xobjs.get(n)) {
                    let o = report.objects.get(id).ok_or("XObject ausente")?;
                    if o.value.get("Subtype").and_then(Obj::name) == Some("Form") {
                        if let Some(d) = &o.data {
                            extract(report, d, font_of, cmaps, xobjs, out, depth + 1)?;
                        }
                    }
                }
            }
            _ => {}
        }
        args.clear();
    }
    if q != 0 {
        return Err(format!("q/Q desbalanceados ({q})"));
    }
    Ok(())
}
