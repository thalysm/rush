//! Codificações de texto da web (<https://encoding.spec.whatwg.org/>):
//! rótulos, decodificação em pedaços e a volta para bytes, que formulários e
//! endereços de páginas antigas usam.
//!
//! `encoding/tables.bin` guarda os índices do padrão em `u16`: as 27
//! codificações de um byte, jis0208, jis0212, gb18030, euc-kr, big5 (com um
//! mapa de quem fica no plano 2) e as faixas de quatro bytes do gb18030.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::OnceLock;

static TABLES: &[u8] = include_bytes!("encoding/tables.bin");

const SINGLES: usize = 27;
const JIS0208: (usize, usize) = (SINGLES * 128, 11280);
const JIS0212: (usize, usize) = (JIS0208.0 + JIS0208.1, 8836);
const GB18030: (usize, usize) = (JIS0212.0 + JIS0212.1, 23940);
const EUC_KR: (usize, usize) = (GB18030.0 + GB18030.1, 23750);
const BIG5: (usize, usize) = (EUC_KR.0 + EUC_KR.1, 19782);
const BIG5_HIGH: usize = BIG5.0 + BIG5.1;
const GB_RANGES: usize = BIG5_HIGH + BIG5.1.div_ceil(16);

fn cell(i: usize) -> u16 {
    TABLES
        .get(i * 2..i * 2 + 2)
        .map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}

/// O caractere do ponteiro `p` de um índice; 0 se não há.
fn index(table: (usize, usize), p: usize) -> u32 {
    if p < table.1 {
        cell(table.0 + p) as u32
    } else {
        0
    }
}

fn big5(p: usize) -> u32 {
    let c = index(BIG5, p);
    if c != 0 && cell(BIG5_HIGH + p / 16) & (1 << (p % 16)) != 0 {
        c + 0x20000
    } else {
        c
    }
}

/// Faixas de quatro bytes do gb18030.
fn gb_ranges(p: usize) -> u32 {
    if (39420..189_000).contains(&p) || p > 1_237_575 {
        return 0;
    }
    if p >= 189_000 {
        return 0x10000 + (p - 189_000) as u32;
    }
    let n = cell(GB_RANGES) as usize;
    let start = |i: usize| cell(GB_RANGES + 1 + i * 2) as usize;
    let (mut lo, mut hi) = (0, n);
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        if start(mid) <= p {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    cell(GB_RANGES + 2 + lo * 2) as u32 + (p - start(lo)) as u32
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Utf8,
    /// `true`: byte alto primeiro.
    Utf16(bool),
    /// Um byte por caractere: posição na tabela.
    Single(u8),
    UserDefined,
    Gb18030,
    Big5,
    EucJp,
    Iso2022Jp,
    ShiftJis,
    EucKr,
    /// Codificações perigosas demais para ler: tudo vira um `U+FFFD`.
    Replacement,
}

/// Uma codificação do padrão. Compare com `==`.
#[derive(PartialEq, Eq, Debug)]
pub struct Encoding {
    name: &'static str,
    kind: Kind,
    /// Rótulos além do próprio nome, em minúsculas.
    labels: &'static [&'static str],
}

macro_rules! encodings {
    ($($id:ident $name:literal $kind:expr, [$($l:literal)*];)*) => {
        $(pub static $id: Encoding = Encoding { name: $name, kind: $kind, labels: &[$($l),*] };)*
        static ALL: &[&Encoding] = &[$(&$id),*];
    };
}

encodings! {
    UTF_8 "UTF-8" Kind::Utf8, ["utf8" "unicode-1-1-utf-8" "unicode11utf8" "unicode20utf8" "x-unicode20utf8"];
    WINDOWS_1252 "windows-1252" Kind::Single(19), ["ansi_x3.4-1968" "ascii" "cp1252" "cp819" "csisolatin1" "ibm819" "iso-8859-1" "iso-ir-100" "iso8859-1" "iso88591" "iso_8859-1" "iso_8859-1:1987" "l1" "latin1" "us-ascii" "x-cp1252"];
    IBM866 "IBM866" Kind::Single(0), ["866" "cp866" "csibm866"];
    ISO_8859_2 "ISO-8859-2" Kind::Single(1), ["csisolatin2" "iso-ir-101" "iso8859-2" "iso88592" "iso_8859-2" "iso_8859-2:1987" "l2" "latin2"];
    ISO_8859_3 "ISO-8859-3" Kind::Single(2), ["csisolatin3" "iso-ir-109" "iso8859-3" "iso88593" "iso_8859-3" "iso_8859-3:1988" "l3" "latin3"];
    ISO_8859_4 "ISO-8859-4" Kind::Single(3), ["csisolatin4" "iso-ir-110" "iso8859-4" "iso88594" "iso_8859-4" "iso_8859-4:1988" "l4" "latin4"];
    ISO_8859_5 "ISO-8859-5" Kind::Single(4), ["csisolatincyrillic" "cyrillic" "iso-ir-144" "iso8859-5" "iso88595" "iso_8859-5" "iso_8859-5:1988"];
    ISO_8859_6 "ISO-8859-6" Kind::Single(5), ["arabic" "asmo-708" "csiso88596e" "csiso88596i" "csisolatinarabic" "ecma-114" "iso-8859-6-e" "iso-8859-6-i" "iso-ir-127" "iso8859-6" "iso88596" "iso_8859-6" "iso_8859-6:1987"];
    ISO_8859_7 "ISO-8859-7" Kind::Single(6), ["csisolatingreek" "ecma-118" "elot_928" "greek" "greek8" "iso-ir-126" "iso8859-7" "iso88597" "iso_8859-7" "iso_8859-7:1987" "sun_eu_greek"];
    ISO_8859_8 "ISO-8859-8" Kind::Single(7), ["csiso88598e" "csisolatinhebrew" "hebrew" "iso-8859-8-e" "iso-ir-138" "iso8859-8" "iso88598" "iso_8859-8" "iso_8859-8:1988" "visual"];
    ISO_8859_8_I "ISO-8859-8-I" Kind::Single(7), ["csiso88598i" "logical"];
    ISO_8859_10 "ISO-8859-10" Kind::Single(8), ["csisolatin6" "iso-ir-157" "iso8859-10" "iso885910" "l6" "latin6"];
    ISO_8859_13 "ISO-8859-13" Kind::Single(9), ["iso8859-13" "iso885913"];
    ISO_8859_14 "ISO-8859-14" Kind::Single(10), ["iso8859-14" "iso885914"];
    ISO_8859_15 "ISO-8859-15" Kind::Single(11), ["csisolatin9" "iso8859-15" "iso885915" "iso_8859-15" "l9"];
    ISO_8859_16 "ISO-8859-16" Kind::Single(12), [];
    KOI8_R "KOI8-R" Kind::Single(13), ["cskoi8r" "koi" "koi8" "koi8_r"];
    KOI8_U "KOI8-U" Kind::Single(14), ["koi8-ru"];
    MACINTOSH "macintosh" Kind::Single(15), ["csmacintosh" "mac" "x-mac-roman"];
    WINDOWS_874 "windows-874" Kind::Single(16), ["dos-874" "iso-8859-11" "iso8859-11" "iso885911" "tis-620"];
    WINDOWS_1250 "windows-1250" Kind::Single(17), ["cp1250" "x-cp1250"];
    WINDOWS_1251 "windows-1251" Kind::Single(18), ["cp1251" "x-cp1251"];
    WINDOWS_1253 "windows-1253" Kind::Single(20), ["cp1253" "x-cp1253"];
    WINDOWS_1254 "windows-1254" Kind::Single(21), ["cp1254" "csisolatin5" "iso-8859-9" "iso-ir-148" "iso8859-9" "iso88599" "iso_8859-9" "iso_8859-9:1989" "l5" "latin5" "x-cp1254"];
    WINDOWS_1255 "windows-1255" Kind::Single(22), ["cp1255" "x-cp1255"];
    WINDOWS_1256 "windows-1256" Kind::Single(23), ["cp1256" "x-cp1256"];
    WINDOWS_1257 "windows-1257" Kind::Single(24), ["cp1257" "x-cp1257"];
    WINDOWS_1258 "windows-1258" Kind::Single(25), ["cp1258" "x-cp1258"];
    X_MAC_CYRILLIC "x-mac-cyrillic" Kind::Single(26), ["x-mac-ukrainian"];
    GBK "GBK" Kind::Gb18030, ["chinese" "csgb2312" "csiso58gb231280" "gb2312" "gb_2312" "gb_2312-80" "iso-ir-58" "x-gbk"];
    GB_18030 "gb18030" Kind::Gb18030, [];
    BIG_5 "Big5" Kind::Big5, ["big5-hkscs" "cn-big5" "csbig5" "x-x-big5"];
    EUC_JP "EUC-JP" Kind::EucJp, ["cseucpkdfmtjapanese" "x-euc-jp"];
    ISO_2022_JP "ISO-2022-JP" Kind::Iso2022Jp, ["csiso2022jp"];
    SHIFT_JIS "Shift_JIS" Kind::ShiftJis, ["csshiftjis" "ms932" "ms_kanji" "shift-jis" "sjis" "windows-31j" "x-sjis"];
    EUC_KR_ENC "EUC-KR" Kind::EucKr, ["cseuckr" "csksc56011987" "iso-ir-149" "korean" "ks_c_5601-1987" "ks_c_5601-1989" "ksc5601" "ksc_5601" "windows-949"];
    REPLACEMENT "replacement" Kind::Replacement, ["csiso2022kr" "hz-gb-2312" "iso-2022-cn" "iso-2022-cn-ext" "iso-2022-kr"];
    UTF_16BE "UTF-16BE" Kind::Utf16(true), ["unicodefffe"];
    UTF_16LE "UTF-16LE" Kind::Utf16(false), ["csunicode" "iso-10646-ucs-2" "ucs-2" "unicode" "unicodefeff" "utf-16"];
    X_USER_DEFINED "x-user-defined" Kind::UserDefined, [];
}

/// Um pedaço decodificado.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Decoded {
    pub text: String,
    /// Houve bytes que não formam caractere (viraram `U+FFFD`).
    pub errors: bool,
    /// Começo de um caractere que o próximo pedaço termina: ponha-o na
    /// frente dele.
    pub rest: Vec<u8>,
}

/// Um passo de uma codificação de vários bytes.
enum Step {
    Char(u32, usize),
    /// Faltam bytes.
    More,
    /// Erro que gasta tantos bytes.
    Bad(usize),
}

impl Encoding {
    pub fn from_label(label: &str) -> Option<&'static Encoding> {
        let l = label
            .trim_matches([' ', '\t', '\n', '\r', '\x0c'])
            .to_ascii_lowercase();
        ALL.iter()
            .copied()
            .find(|e| e.name.eq_ignore_ascii_case(&l) || e.labels.contains(&l.as_str()))
    }

    /// Nome como o `document.characterSet` o mostra.
    pub fn name(&self) -> &'static str {
        self.name
    }

    /// A marca de ordem no começo de `b` e o tamanho dela.
    pub fn bom(b: &[u8]) -> Option<(&'static Encoding, usize)> {
        match b {
            [0xef, 0xbb, 0xbf, ..] => Some((&UTF_8, 3)),
            [0xff, 0xfe, ..] => Some((&UTF_16LE, 2)),
            [0xfe, 0xff, ..] => Some((&UTF_16BE, 2)),
            _ => None,
        }
    }

    /// Um texto inteiro; o que não se lê vira `U+FFFD`.
    pub fn decode(&self, b: &[u8]) -> String {
        self.decode_part(b, true).text
    }

    /// Um pedaço; com `last`, o caractere pela metade no fim é erro.
    pub fn decode_part(&self, b: &[u8], last: bool) -> Decoded {
        let mut out = Decoded::default();
        match self.kind {
            Kind::Utf8 => utf8(b, last, &mut out),
            Kind::Utf16(be) => utf16(b, be, last, &mut out),
            Kind::Single(t) => {
                out.text.reserve(b.len());
                for &c in b {
                    if c < 0x80 {
                        out.text.push(c as char);
                    } else {
                        push(&mut out, cell(t as usize * 128 + c as usize - 128) as u32);
                    }
                }
            }
            Kind::UserDefined => {
                let up = |c: u8| char::from_u32(0xf700 + c as u32).unwrap_or('\u{fffd}');
                out.text
                    .extend(b.iter().map(|&c| if c < 0x80 { c as char } else { up(c) }));
            }
            Kind::Iso2022Jp => iso_2022_jp(b, last, &mut out),
            Kind::Replacement => {
                if !b.is_empty() {
                    push(&mut out, 0);
                }
            }
            Kind::Gb18030 => many(b, last, &mut out, step_gb),
            Kind::Big5 => many(b, last, &mut out, step_big5),
            Kind::EucJp => many(b, last, &mut out, step_euc_jp),
            Kind::ShiftJis => many(b, last, &mut out, step_shift_jis),
            Kind::EucKr => many(b, last, &mut out, step_euc_kr),
        }
        out
    }

    /// A codificação em que formulários e endereços da página saem: UTF-16 e
    /// a de substituição mandam UTF-8.
    pub fn output(&'static self) -> &'static Encoding {
        match self.kind {
            Kind::Utf16(_) | Kind::Replacement => &UTF_8,
            _ => self,
        }
    }

    /// Bytes de `text`. O que a codificação não tem sai como `&#N;`, o que
    /// os formulários mandam.
    pub fn encode(&self, text: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(text.len());
        let mut jp = Jp::Ascii;
        for c in text.chars() {
            let u = c as u32;
            if self.kind == Kind::Iso2022Jp {
                encode_iso_2022_jp(c, &mut jp, &mut out);
            } else if u < 0x80 {
                out.push(u as u8);
            } else if !self.put(u, &mut out) {
                out.extend_from_slice(format!("&#{u};").as_bytes());
            }
        }
        if jp != Jp::Ascii {
            out.extend_from_slice(b"\x1b(B");
        }
        out
    }

    /// Um endereço escrito na página, com a busca (`?…`) na codificação dela:
    /// é assim que o servidor de um site antigo a lê.
    pub fn encode_query<'a>(&'static self, href: &'a str) -> Cow<'a, str> {
        let enc = self.output();
        let end = href.find('#').unwrap_or(href.len());
        let query = href[..end].find('?').map_or(end, |q| q + 1);
        if *enc == UTF_8 || href[query..end].is_ascii() {
            return Cow::Borrowed(href);
        }
        let mut out = href[..query].to_string();
        for c in href[query..end].chars() {
            if c.is_ascii() {
                out.push(c);
            } else {
                for b in enc.encode(c.encode_utf8(&mut [0; 4])) {
                    out.push_str(&format!("%{b:02X}"));
                }
            }
        }
        out.push_str(&href[end..]);
        Cow::Owned(out)
    }

    /// Põe em `out` um caractere fora do ASCII; `false` se não existe aqui.
    fn put(&self, u: u32, out: &mut Vec<u8>) -> bool {
        let pair = |out: &mut Vec<u8>, a: usize, b: usize| {
            out.extend_from_slice(&[a as u8, b as u8]);
            true
        };
        match self.kind {
            Kind::Single(t) => {
                let start = t as usize * 128;
                match (0..128).find(|i| cell(start + i) as u32 == u) {
                    Some(i) => out.push(128 + i as u8),
                    None => return false,
                }
                true
            }
            Kind::UserDefined => {
                let ok = (0xf780..=0xf7ff).contains(&u);
                if ok {
                    out.push((u - 0xf700) as u8);
                }
                ok
            }
            Kind::ShiftJis => match u {
                0x80 => {
                    out.push(0x80);
                    true
                }
                0xa5 => {
                    out.push(0x5c);
                    true
                }
                0x203e => {
                    out.push(0x7e);
                    true
                }
                0xff61..=0xff9f => {
                    out.push((u - 0xff61 + 0xa1) as u8);
                    true
                }
                _ => {
                    let u = if u == 0x2212 { 0xff0d } else { u };
                    let Some(p) = pointer(Kind::ShiftJis, u) else {
                        return false;
                    };
                    let (l, t) = (p / 188, p % 188);
                    let l = l + if l < 0x1f { 0x81 } else { 0xc1 };
                    pair(out, l, t + if t < 0x3f { 0x40 } else { 0x41 })
                }
            },
            Kind::EucJp => match u {
                0xa5 => {
                    out.push(0x5c);
                    true
                }
                0x203e => {
                    out.push(0x7e);
                    true
                }
                0xff61..=0xff9f => pair(out, 0x8e, (u - 0xff61 + 0xa1) as usize),
                _ => {
                    let u = if u == 0x2212 { 0xff0d } else { u };
                    let Some(p) = pointer(Kind::EucJp, u) else {
                        return false;
                    };
                    pair(out, p / 94 + 0xa1, p % 94 + 0xa1)
                }
            },
            Kind::EucKr => match pointer(self.kind, u) {
                Some(p) => pair(out, p / 190 + 0x81, p % 190 + 0x41),
                None => false,
            },
            Kind::Big5 => match pointer(self.kind, u) {
                Some(p) => {
                    let t = p % 157;
                    pair(out, p / 157 + 0x81, t + if t < 0x3f { 0x40 } else { 0x62 })
                }
                None => false,
            },
            Kind::Gb18030 => {
                if *self == GBK && u == 0x20ac {
                    out.push(0x80);
                    return true;
                }
                if let Some(p) = pointer(self.kind, u) {
                    let t = p % 190;
                    return pair(out, p / 190 + 0x81, t + if t < 0x3f { 0x40 } else { 0x41 });
                }
                // O GBK não escreve quatro bytes; `U+E5E5` não existe.
                if *self == GBK || u == 0xe5e5 {
                    return false;
                }
                let p = gb_ranges_pointer(u);
                pair(out, p / 12600 + 0x81, p / 1260 % 10 + 0x30);
                pair(out, p / 10 % 126 + 0x81, p % 10 + 0x30)
            }
            _ => {
                let mut b = [0; 4];
                let c = char::from_u32(u).unwrap_or('\u{fffd}');
                out.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
                true
            }
        }
    }
}

/// Codificação de um documento sem nenhuma declaração: UTF-8 se os bytes são
/// (ou quase só são) isso; senão, a dos sites ocidentais antigos.
pub fn guess(b: &[u8]) -> &'static Encoding {
    let (mut good, mut bad) = (0usize, 0usize);
    let mut rest = b;
    while bad <= 64 {
        match std::str::from_utf8(rest) {
            Ok(s) => {
                good += s.bytes().filter(|&c| c >= 0xc0).count();
                break;
            }
            Err(e) => {
                let ok = &rest[..e.valid_up_to()];
                good += ok.iter().filter(|&&c| c >= 0xc0).count();
                let Some(n) = e.error_len() else { break };
                bad += 1;
                rest = &rest[e.valid_up_to() + n..];
            }
        }
    }
    if bad > good {
        &WINDOWS_1252
    } else {
        &UTF_8
    }
}

/// O que um documento diz de si em `<meta charset>` ou `<meta http-equiv>`,
/// no começo dele.
pub fn declared(b: &[u8]) -> Option<&'static Encoding> {
    let head: String = b[..b.len().min(4096)]
        .iter()
        .map(|&c| (c as char).to_ascii_lowercase())
        .collect();
    let mut at = 0;
    while let Some(i) = head[at..].find('<') {
        at += i;
        if head[at..].starts_with("<!--") {
            // `-->` pode vir logo: `<!-->` é um comentário vazio.
            at = at + 2 + head[at + 2..].find("-->")? + 3;
            continue;
        }
        let tag = &head[at + 1..];
        let end = tag.find('>').unwrap_or(tag.len());
        at += 1;
        let Some(meta) = tag[..end].strip_prefix("meta") else {
            continue;
        };
        if !meta.starts_with(|c: char| c.is_whitespace() || c == '/') {
            continue;
        }
        let Some(e) = label_after_charset(meta).and_then(Encoding::from_label) else {
            continue;
        };
        // O documento foi lido como ASCII até aqui: UTF-16 não é.
        return Some(match e.kind {
            Kind::Utf16(_) => &UTF_8,
            Kind::UserDefined => &WINDOWS_1252,
            _ => e,
        });
    }
    None
}

/// O rótulo depois de `charset=` (cabeçalho, `<meta>` ou `@charset`).
pub fn label_after_charset(s: &str) -> Option<&str> {
    let mut rest = s;
    loop {
        let i = rest
            .as_bytes()
            .windows(7)
            .position(|w| w.eq_ignore_ascii_case(b"charset"))?;
        rest = &rest[i + 7..];
        let v = rest.trim_start();
        let Some(v) = v.strip_prefix('=') else {
            continue;
        };
        let v = v.trim_start();
        let (v, end) = match v.chars().next() {
            Some(q @ ('"' | '\'')) => (&v[1..], v[1..].find(q)?),
            _ => (
                v,
                v.find(|c: char| c.is_whitespace() || matches!(c, ';' | '"' | '\'' | '>'))
                    .unwrap_or(v.len()),
            ),
        };
        let v = v[..end].trim();
        return (!v.is_empty()).then_some(v);
    }
}

// ------------------------------------------------------------ decodificação

/// Zero (nenhum caractere) é erro.
fn push(out: &mut Decoded, u: u32) {
    match char::from_u32(u).filter(|_| u != 0) {
        Some(c) => out.text.push(c),
        None => {
            out.text.push('\u{fffd}');
            out.errors = true;
        }
    }
}

fn utf8(b: &[u8], last: bool, out: &mut Decoded) {
    let mut b = b;
    loop {
        match std::str::from_utf8(b) {
            Ok(s) => {
                out.text.push_str(s);
                return;
            }
            Err(e) => {
                let (ok, bad) = b.split_at(e.valid_up_to());
                out.text.push_str(std::str::from_utf8(ok).unwrap_or(""));
                match e.error_len() {
                    None if !last => {
                        out.rest = bad.to_vec();
                        return;
                    }
                    n => {
                        push(out, 0);
                        b = &bad[n.unwrap_or(bad.len())..];
                    }
                }
            }
        }
    }
}

fn utf16(b: &[u8], be: bool, last: bool, out: &mut Decoded) {
    let unit = |c: &[u8]| {
        if be {
            u16::from_be_bytes([c[0], c[1]])
        } else {
            u16::from_le_bytes([c[0], c[1]])
        }
    };
    let mut end = b.len() - b.len() % 2;
    if !last {
        // Um substituto alto espera o par.
        if end >= 2 && (0xd800..0xdc00).contains(&unit(&b[end - 2..end])) {
            end -= 2;
        }
        out.rest = b[end..].to_vec();
    }
    for c in char::decode_utf16(b[..end].chunks_exact(2).map(unit)) {
        match c {
            Ok(c) => out.text.push(c),
            Err(_) => push(out, 0),
        }
    }
    if last && end < b.len() {
        push(out, 0);
    }
}

fn many(b: &[u8], last: bool, out: &mut Decoded, step: fn(&[u8]) -> Step) {
    out.text.reserve(b.len());
    let mut b = b;
    while let Some(&c) = b.first() {
        if c < 0x80 {
            out.text.push(c as char);
            b = &b[1..];
            continue;
        }
        match step(b) {
            Step::Char(u, n) => {
                // Os quatro pares do Big5 que são letra e acento.
                match u {
                    PAIR..=0xffff_ffff => {
                        push(out, (u >> 16) & 0xff);
                        push(out, u & 0xffff);
                    }
                    _ => push(out, u),
                }
                b = &b[n..];
            }
            Step::Bad(n) => {
                push(out, 0);
                b = &b[n..];
            }
            Step::More => {
                if last {
                    push(out, 0);
                } else {
                    out.rest = b.to_vec();
                }
                return;
            }
        }
    }
}

/// Marca de um [`Step::Char`] que vale dois caracteres.
const PAIR: u32 = 1 << 24;

/// Fim de um caractere de `n` bytes. Um ASCII que sobrou no erro não é
/// gasto: ele vale por si.
fn done(u: u32, last: u8, n: usize) -> Step {
    match u {
        0 if last < 0x80 => Step::Bad(n - 1),
        0 => Step::Bad(n),
        _ => Step::Char(u, n),
    }
}

fn step_gb(b: &[u8]) -> Step {
    match b[0] {
        0x80 => return Step::Char(0x20ac, 1),
        0xff => return Step::Bad(1),
        _ => {}
    }
    let l = b[0] as usize - 0x81;
    let Some(&t) = b.get(1) else {
        return Step::More;
    };
    if t.is_ascii_digit() {
        let Some(&c) = b.get(2) else {
            return Step::More;
        };
        if !(0x81..=0xfe).contains(&c) {
            return Step::Bad(1);
        }
        let Some(&d) = b.get(3) else {
            return Step::More;
        };
        if !d.is_ascii_digit() {
            return Step::Bad(1);
        }
        let p =
            ((l * 10 + (t - 0x30) as usize) * 126 + (c - 0x81) as usize) * 10 + (d - 0x30) as usize;
        return match gb_ranges(p) {
            0 => Step::Bad(4),
            u => Step::Char(u, 4),
        };
    }
    let u = match t {
        0x40..=0x7e => index(GB18030, l * 190 + t as usize - 0x40),
        0x80..=0xfe => index(GB18030, l * 190 + t as usize - 0x41),
        _ => 0,
    };
    done(u, t, 2)
}

fn step_big5(b: &[u8]) -> Step {
    if !(0x81..=0xfe).contains(&b[0]) {
        return Step::Bad(1);
    }
    let Some(&t) = b.get(1) else {
        return Step::More;
    };
    let l = (b[0] as usize - 0x81) * 157;
    let p = match t {
        0x40..=0x7e => l + t as usize - 0x40,
        0xa1..=0xfe => l + t as usize - 0x62,
        _ => usize::MAX,
    };
    let u = match p {
        1133 => PAIR | 0xca << 16 | 0x304,
        1135 => PAIR | 0xca << 16 | 0x30c,
        1164 => PAIR | 0xea << 16 | 0x304,
        1166 => PAIR | 0xea << 16 | 0x30c,
        _ => big5(p),
    };
    done(u, t, 2)
}

fn step_euc_jp(b: &[u8]) -> Step {
    let row = |l: u8, t: u8| (l as usize - 0xa1) * 94 + t as usize - 0xa1;
    let high = |c: u8| (0xa1..=0xfe).contains(&c);
    if !high(b[0]) && !matches!(b[0], 0x8e | 0x8f) {
        return Step::Bad(1);
    }
    let Some(&t) = b.get(1) else {
        return Step::More;
    };
    match b[0] {
        0x8e if (0xa1..=0xdf).contains(&t) => Step::Char(0xff61 + (t - 0xa1) as u32, 2),
        0x8f if high(t) => {
            let Some(&v) = b.get(2) else {
                return Step::More;
            };
            let u = if high(v) {
                index(JIS0212, row(t, v))
            } else {
                0
            };
            done(u, v, 3)
        }
        l if high(l) && high(t) => done(index(JIS0208, row(l, t)), t, 2),
        _ => done(0, t, 2),
    }
}

fn step_shift_jis(b: &[u8]) -> Step {
    let base = match b[0] {
        0x80 => return Step::Char(0x80, 1),
        c @ 0xa1..=0xdf => return Step::Char(0xff61 + (c - 0xa1) as u32, 1),
        0x81..=0x9f => 0x81,
        0xe0..=0xfc => 0xc1,
        _ => return Step::Bad(1),
    };
    let Some(&t) = b.get(1) else {
        return Step::More;
    };
    let l = (b[0] as usize - base) * 188;
    let p = match t {
        0x40..=0x7e => l + t as usize - 0x40,
        0x80..=0xfc => l + t as usize - 0x41,
        _ => usize::MAX,
    };
    let u = match p {
        // Área de uso privado, para os caracteres de cada empresa.
        8836..=10715 => 0xe000 + (p - 8836) as u32,
        _ => index(JIS0208, p),
    };
    done(u, t, 2)
}

fn step_euc_kr(b: &[u8]) -> Step {
    if !(0x81..=0xfe).contains(&b[0]) {
        return Step::Bad(1);
    }
    let Some(&t) = b.get(1) else {
        return Step::More;
    };
    let u = match t {
        0x41..=0xfe => index(EUC_KR, (b[0] as usize - 0x81) * 190 + t as usize - 0x41),
        _ => 0,
    };
    done(u, t, 2)
}

/// Conjunto em uso num texto ISO-2022-JP.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Jp {
    Ascii,
    Roman,
    Katakana,
    Kanji,
}

impl Jp {
    fn escape(self) -> [u8; 3] {
        *match self {
            Jp::Ascii => b"\x1b(B",
            Jp::Roman => b"\x1b(J",
            Jp::Katakana => b"\x1b(I",
            Jp::Kanji => b"\x1b$B",
        }
    }
}

fn iso_2022_jp(b: &[u8], last: bool, out: &mut Decoded) {
    let mut set = Jp::Ascii;
    // Dois escapes seguidos, sem texto no meio, são erro.
    let mut bare = false;
    let mut i = 0;
    // O estado de um pedaço anterior (ver o fim): nenhum texto tem isto.
    if let [0x1b, 0, s, ..] = *b {
        set = [Jp::Ascii, Jp::Roman, Jp::Katakana, Jp::Kanji][s as usize & 3];
        bare = s & 4 != 0;
        i = 3;
    }
    while i < b.len() {
        let c = b[i];
        if c == 0x1b {
            let to = match b[i + 1..] {
                [b'(', b'B', ..] => Some(Jp::Ascii),
                [b'(', b'J', ..] => Some(Jp::Roman),
                [b'(', b'I', ..] => Some(Jp::Katakana),
                [b'$', b'@' | b'B', ..] => Some(Jp::Kanji),
                [] | [b'(' | b'$'] if !last => break,
                _ => None,
            };
            match to {
                Some(to) => {
                    set = to;
                    if std::mem::replace(&mut bare, true) {
                        push(out, 0);
                    }
                    i += 3;
                }
                None => {
                    bare = false;
                    push(out, 0);
                    i += 1;
                }
            }
            continue;
        }
        bare = false;
        let u = match (set, c) {
            (Jp::Kanji, 0x21..=0x7e) => match b.get(i + 1) {
                None if !last => break,
                None => 0,
                // O escape no lugar da segunda metade ainda vale.
                Some(0x1b) => 0,
                Some(&t) => {
                    i += 1;
                    match t {
                        0x21..=0x7e => index(JIS0208, (c as usize - 0x21) * 94 + t as usize - 0x21),
                        _ => 0,
                    }
                }
            },
            (Jp::Katakana, 0x21..=0x5f) => 0xff61 + (c - 0x21) as u32,
            (Jp::Roman, 0x5c) => 0xa5,
            (Jp::Roman, 0x7e) => 0x203e,
            (Jp::Ascii | Jp::Roman, 0x0e | 0x0f | 0x80..) => 0,
            (Jp::Ascii | Jp::Roman, _) => c as u32,
            _ => 0,
        };
        push(out, u);
        i += 1;
    }
    if !last {
        if set != Jp::Ascii || bare {
            out.rest = vec![0x1b, 0, set as u8 | (bare as u8) << 2];
        }
        out.rest.extend_from_slice(&b[i..]);
    }
}

// --------------------------------------------------------------- codificação

/// Ponteiro de `u` no índice de `kind`, pelas regras de preferência do
/// padrão.
fn pointer(kind: Kind, u: u32) -> Option<usize> {
    static MAPS: [OnceLock<HashMap<u32, u16>>; 5] = [const { OnceLock::new() }; 5];
    let (slot, table) = match kind {
        Kind::ShiftJis => (0, JIS0208),
        Kind::EucJp => (1, (JIS0208.0, 8836)),
        Kind::Gb18030 => (2, GB18030),
        Kind::EucKr => (3, EUC_KR),
        _ => (4, BIG5),
    };
    let map = MAPS[slot].get_or_init(|| {
        let mut m = HashMap::with_capacity(table.1);
        for p in 0..table.1 {
            let c = match slot {
                // As cópias da NEC dos caracteres da IBM.
                0 if (8272..=8835).contains(&p) => 0,
                // As extensões de Hong Kong só se leem.
                4 if p < (0xa1 - 0x81) * 157 => 0,
                4 => big5(p),
                _ => index(table, p),
            };
            // No Big5, seis caracteres repetidos valem pelo último.
            let late =
                slot == 4 && matches!(c, 0x2550 | 0x255e | 0x2561 | 0x256a | 0x5341 | 0x5345);
            if c != 0 && (late || !m.contains_key(&c)) {
                m.insert(c, p as u16);
            }
        }
        m
    });
    map.get(&u).map(|&p| p as usize)
}

fn gb_ranges_pointer(u: u32) -> usize {
    if u >= 0x10000 {
        return 189_000 + (u - 0x10000) as usize;
    }
    let n = cell(GB_RANGES) as usize;
    (0..n)
        .rev()
        .map(|i| {
            let p = cell(GB_RANGES + 1 + i * 2) as usize;
            (p, cell(GB_RANGES + 2 + i * 2) as u32)
        })
        .filter(|&(_, c)| c <= u)
        .min_by_key(|&(_, c)| u - c)
        .map_or(0, |(p, c)| p + (u - c) as usize)
}

fn encode_iso_2022_jp(c: char, set: &mut Jp, out: &mut Vec<u8>) {
    let u = c as u32;
    let u = if u == 0x2212 { 0xff0d } else { u };
    let mut switch = |to: Jp, out: &mut Vec<u8>| {
        if *set != to {
            out.extend(to.escape());
            *set = to;
        }
    };
    match u {
        0x5c | 0x7e => {
            switch(Jp::Ascii, out);
            out.push(u as u8);
        }
        0..=0x7f if !matches!(u, 0x0e | 0x0f | 0x1b) => {
            // Os dois conjuntos servem: fica no que está.
            if *set == Jp::Kanji {
                out.extend(Jp::Ascii.escape());
                *set = Jp::Ascii;
            }
            out.push(u as u8);
        }
        0xa5 | 0x203e => {
            switch(Jp::Roman, out);
            out.push(if u == 0xa5 { 0x5c } else { 0x7e });
        }
        _ => match pointer(Kind::EucJp, u) {
            Some(p) => {
                switch(Jp::Kanji, out);
                out.extend_from_slice(&[(p / 94 + 0x21) as u8, (p % 94 + 0x21) as u8]);
            }
            None => {
                switch(Jp::Ascii, out);
                out.extend_from_slice(format!("&#{u};").as_bytes());
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enc(l: &str) -> &'static Encoding {
        Encoding::from_label(l).unwrap()
    }

    #[test]
    fn labels() {
        assert_eq!(enc(" SJIS\n").name(), "Shift_JIS");
        assert_eq!(enc("latin1").name(), "windows-1252");
        assert_eq!(enc("gb2312").name(), "GBK");
        assert_eq!(enc("iso-8859-9").name(), "windows-1254");
        assert!(Encoding::from_label("nada").is_none());
    }

    #[test]
    fn reads_the_old_encodings() {
        for (l, b, t) in [
            (
                "shift_jis",
                &b"\x93\xfa\x96\x7b\x8c\xea \xb1\x5c"[..],
                "日本語 ｱ\\",
            ),
            (
                "euc-jp",
                b"\xc6\xfc\xcb\xdc\xb8\xec\x8e\xb1\x8f\xb0\xa1",
                "日本語ｱ丂",
            ),
            ("iso-2022-jp", b"a\x1b$BF|K\\\x1b(Bb", "a日本b"),
            ("gbk", b"\xd6\xd0\xce\xc4\x80", "中文€"),
            ("gb18030", b"\x81\x30\x81\x30\x94\x39\xda\x33", "\u{80}💩"),
            (
                "big5",
                b"\xa4\xa4\xa4\xe5\x88\x62\x89\x40",
                "中文Ê\u{304}\u{2a3a9}",
            ),
            ("euc-kr", b"\xc7\xd1\xb1\xdb", "한글"),
            ("windows-1251", b"\xcf\xf0\xe8\xe2\xe5\xf2", "Привет"),
            ("koi8-r", b"\xf0\xd2\xc9\xd7\xc5\xd4", "Привет"),
            ("iso-8859-2", b"\xb1\xe6\xea", "ąćę"),
            ("macintosh", b"\x8e\x8f", "éè"),
            ("x-user-defined", b"A\x80", "A\u{f780}"),
        ] {
            let d = enc(l).decode_part(b, true);
            assert_eq!((d.text.as_str(), d.errors), (t, false), "{l}");
        }
    }

    /// Partir em qualquer byte dá o mesmo texto.
    #[test]
    fn pieces_join() {
        let text = "aÀ日本語ｱ中文 é💩\u{80}";
        for e in ALL {
            if e.kind == Kind::Replacement {
                continue;
            }
            let bytes = match e.kind {
                Kind::Utf16(be) => text
                    .encode_utf16()
                    .flat_map(|u| if be { u.to_be_bytes() } else { u.to_le_bytes() })
                    .collect(),
                _ => e.encode(text),
            };
            let whole = e.decode_part(&bytes, true);
            for cut in 0..=bytes.len() {
                let a = e.decode_part(&bytes[..cut], false);
                let mut next = a.rest.clone();
                next.extend_from_slice(&bytes[cut..]);
                let b = e.decode_part(&next, true);
                assert_eq!(a.text + &b.text, whole.text, "{} em {cut}", e.name);
            }
        }
    }

    #[test]
    fn writes_what_it_reads() {
        for (l, t) in [
            ("shift_jis", "日本語ｱ"),
            ("euc-jp", "日本語ｱ"),
            ("iso-2022-jp", "a日本¥b"),
            ("gbk", "中文€"),
            ("gb18030", "中é\u{80}💩\u{1e3f}"),
            ("big5", "中文十"),
            ("euc-kr", "한글"),
            ("windows-1251", "Привет"),
        ] {
            let e = enc(l);
            assert_eq!(e.decode(&e.encode(t)), t, "{l}");
        }
        assert_eq!(enc("windows-1252").encode("é日"), b"\xe9&#26085;");
        assert_eq!(enc("big5").encode("十"), b"\xa4\x51");
        // Só leitura: os duplicados da NEC e o jis0212.
        assert_eq!(enc("shift_jis").encode("纊"), b"\xfa\x5c");
        assert_eq!(enc("euc-jp").encode("丂"), "&#19970;".as_bytes());
    }

    #[test]
    fn errors_spare_the_ascii_after_them() {
        let d = enc("shift_jis").decode_part(b"\x93<b>\xff", true);
        assert_eq!((d.text.as_str(), d.errors), ("\u{fffd}<b>\u{fffd}", true));
        assert_eq!(enc("gbk").decode(b"\xd6\x30a"), "\u{fffd}0a");
        assert_eq!(enc("utf-8").decode(b"a\xe2\x82"), "a\u{fffd}");
        assert_eq!(enc("hz-gb-2312").decode(b"abc"), "\u{fffd}");
        assert_eq!(enc("utf-16be").decode(&[0, 0x41, 0]), "A\u{fffd}");
    }

    #[test]
    fn queries_go_out_in_the_page_encoding() {
        let q = |e: &str, h: &'static str| enc(e).encode_query(h);
        assert_eq!(q("shift_jis", "/日?a=日&b=1#日"), "/日?a=%93%FA&b=1#日");
        assert_eq!(q("windows-1251", "?q=ж☃"), "?q=%E6%26%23%39%37%33%31%3B");
        assert_eq!(q("utf-8", "?q=日"), "?q=日");
        assert_eq!(q("shift_jis", "/日#?日"), "/日#?日");
    }

    #[test]
    fn finds_the_declaration() {
        let d = |s: &str| declared(s.as_bytes()).map(Encoding::name);
        assert_eq!(
            d("<!doctype html><META CharSet = Shift_JIS>"),
            Some("Shift_JIS")
        );
        assert_eq!(
            d("<meta http-equiv=Content-Type content='text/html; charset=euc-kr'>"),
            Some("EUC-KR")
        );
        assert_eq!(
            d("<!-- <meta charset=big5> --><meta name=x content=y><meta charset='utf-16'>"),
            Some("UTF-8")
        );
        assert_eq!(d("<script>var a='charset=big5'</script>"), None);
        assert_eq!(d("<p>nada"), None);
    }

    #[test]
    fn guesses_between_utf8_and_latin1() {
        assert_eq!(guess("ação".as_bytes()), &UTF_8);
        assert_eq!(guess(b"a\xe7\xe3o"), &WINDOWS_1252);
        assert_eq!(guess(b"puro ascii"), &UTF_8);
        // Um byte estragado não muda a página toda.
        let mut b = "é".repeat(9).into_bytes();
        b.push(0xff);
        assert_eq!(guess(&b), &UTF_8);
    }
}
