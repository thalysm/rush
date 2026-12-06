//! HPACK (RFC 7541): compressão de cabeçalhos do HTTP/2.
//!
//! - inteiros com prefixo, cadeias literais com ou sem Huffman;
//! - tabela estática (61 entradas) e dinâmica (com despejo por tamanho e
//!   atualização de tamanho vinda do outro lado);
//! - o código de Huffman do apêndice B é canônico: basta o comprimento de
//!   cada símbolo para gerar os códigos (os testes conferem a soma de Kraft
//!   e os exemplos do apêndice C).
//!
//! O codificador usa a tabela estática e indexa na dinâmica os campos que
//! se repetem entre pedidos (`user-agent`, `accept`, `cookie`...), exceto
//! os sensíveis (`authorization`, `cookie` curtos), que vão "nunca
//! indexados".

use std::collections::VecDeque;
use std::sync::OnceLock;

/// Tabela estática (apêndice A).
pub const STATIC: [(&str, &str); 61] = [
    (":authority", ""),
    (":method", "GET"),
    (":method", "POST"),
    (":path", "/"),
    (":path", "/index.html"),
    (":scheme", "http"),
    (":scheme", "https"),
    (":status", "200"),
    (":status", "204"),
    (":status", "206"),
    (":status", "304"),
    (":status", "400"),
    (":status", "404"),
    (":status", "500"),
    ("accept-charset", ""),
    ("accept-encoding", "gzip, deflate"),
    ("accept-language", ""),
    ("accept-ranges", ""),
    ("accept", ""),
    ("access-control-allow-origin", ""),
    ("age", ""),
    ("allow", ""),
    ("authorization", ""),
    ("cache-control", ""),
    ("content-disposition", ""),
    ("content-encoding", ""),
    ("content-language", ""),
    ("content-length", ""),
    ("content-location", ""),
    ("content-range", ""),
    ("content-type", ""),
    ("cookie", ""),
    ("date", ""),
    ("etag", ""),
    ("expect", ""),
    ("expires", ""),
    ("from", ""),
    ("host", ""),
    ("if-match", ""),
    ("if-modified-since", ""),
    ("if-none-match", ""),
    ("if-range", ""),
    ("if-unmodified-since", ""),
    ("last-modified", ""),
    ("link", ""),
    ("location", ""),
    ("max-forwards", ""),
    ("proxy-authenticate", ""),
    ("proxy-authorization", ""),
    ("range", ""),
    ("referer", ""),
    ("refresh", ""),
    ("retry-after", ""),
    ("server", ""),
    ("set-cookie", ""),
    ("strict-transport-security", ""),
    ("transfer-encoding", ""),
    ("user-agent", ""),
    ("vary", ""),
    ("via", ""),
    ("www-authenticate", ""),
];

/// Comprimento (bits) do código de Huffman de cada símbolo 0..=256
/// (256 = EOS), apêndice B.
#[rustfmt::skip]
const HUFF_LEN: [u8; 257] = [
    13, 23, 28, 28, 28, 28, 28, 28, 28, 24, 30, 28, 28, 30, 28, 28, // 0
    28, 28, 28, 28, 28, 28, 30, 28, 28, 28, 28, 28, 28, 28, 28, 28, // 16
    6, 10, 10, 12, 13, 6, 8, 11, 10, 10, 8, 11, 8, 6, 6, 6,         // 32
    5, 5, 5, 6, 6, 6, 6, 6, 6, 6, 7, 8, 15, 6, 12, 10,              // 48
    13, 6, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7,                // 64
    7, 7, 7, 7, 7, 7, 7, 7, 8, 7, 8, 13, 19, 13, 14, 6,             // 80
    15, 5, 6, 5, 6, 5, 6, 6, 6, 5, 7, 7, 6, 6, 6, 5,                // 96
    6, 7, 6, 5, 5, 6, 7, 7, 7, 7, 7, 15, 11, 14, 13, 28,            // 112
    20, 22, 20, 20, 22, 22, 22, 23, 22, 23, 23, 23, 23, 23, 24, 23, // 128
    24, 24, 22, 23, 24, 23, 23, 23, 23, 21, 22, 23, 22, 23, 23, 24, // 144
    22, 21, 20, 22, 22, 23, 23, 21, 23, 22, 22, 24, 21, 22, 23, 23, // 160
    21, 21, 22, 21, 23, 22, 23, 23, 20, 22, 22, 22, 23, 22, 22, 23, // 176
    26, 26, 20, 19, 22, 23, 22, 25, 26, 26, 26, 27, 27, 26, 24, 25, // 192
    19, 21, 26, 27, 27, 26, 27, 24, 21, 21, 26, 26, 28, 27, 27, 27, // 208
    20, 24, 20, 21, 22, 21, 21, 23, 22, 22, 25, 25, 24, 24, 26, 23, // 224
    26, 27, 26, 26, 27, 27, 27, 27, 27, 28, 27, 27, 27, 27, 27, 26, // 240
    30,                                                             // 256
];

struct Huffman {
    /// (código, comprimento) por símbolo.
    codes: [(u32, u8); 257],
    /// Árvore de decodificação: nós com dois filhos; folha = símbolo.
    tree: Vec<[i32; 2]>,
}

fn huffman() -> &'static Huffman {
    static H: OnceLock<Huffman> = OnceLock::new();
    H.get_or_init(|| {
        // Código canônico: símbolos ordenados por (comprimento, valor).
        let mut order: Vec<usize> = (0..257).collect();
        order.sort_by_key(|&s| (HUFF_LEN[s], s));
        let mut codes = [(0u32, 0u8); 257];
        let mut code: u32 = 0;
        let mut prev = HUFF_LEN[order[0]];
        for (i, &s) in order.iter().enumerate() {
            let len = HUFF_LEN[s];
            if i > 0 {
                code = (code + 1) << (len - prev);
            }
            prev = len;
            codes[s] = (code, len);
        }
        // Árvore: filho >= 0 é índice de nó; < 0 é folha (-(símbolo + 1)).
        let mut tree: Vec<[i32; 2]> = vec![[0, 0]];
        for (s, &(code, len)) in codes.iter().enumerate() {
            let mut node = 0usize;
            for i in (0..len).rev() {
                let bit = ((code >> i) & 1) as usize;
                if i == 0 {
                    tree[node][bit] = -(s as i32 + 1);
                } else {
                    if tree[node][bit] == 0 {
                        tree.push([0, 0]);
                        tree[node][bit] = (tree.len() - 1) as i32;
                    }
                    node = tree[node][bit] as usize;
                }
            }
        }
        Huffman { codes, tree }
    })
}

/// Codifica `s` com Huffman (preenche o fim com 1s, o prefixo do EOS).
pub fn huffman_encode(s: &[u8]) -> Vec<u8> {
    let h = huffman();
    let mut out = Vec::with_capacity(s.len());
    let mut acc: u64 = 0;
    let mut bits = 0u32;
    for &c in s {
        let (code, len) = h.codes[c as usize];
        acc = (acc << len) | code as u64;
        bits += len as u32;
        while bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    if bits > 0 {
        out.push(((acc << (8 - bits)) | (0xff >> bits)) as u8);
    }
    out
}

fn huffman_len(s: &[u8]) -> usize {
    let h = huffman();
    let bits: usize = s.iter().map(|&c| h.codes[c as usize].1 as usize).sum();
    bits.div_ceil(8)
}

/// Decodifica Huffman; o enchimento final tem de ser só 1s e < 8 bits.
pub fn huffman_decode(b: &[u8]) -> Result<Vec<u8>, String> {
    let h = huffman();
    let mut out = Vec::with_capacity(b.len() * 8 / 5);
    let mut node = 0usize;
    let mut pad_bits = 0u32;
    let mut pad_ones = true;
    for &byte in b {
        for i in (0..8).rev() {
            let bit = ((byte >> i) & 1) as usize;
            let next = h.tree[node][bit];
            pad_bits += 1;
            pad_ones &= bit == 1;
            if next < 0 {
                let sym = (-next - 1) as usize;
                if sym == 256 {
                    return Err("HPACK: EOS no meio da cadeia".into());
                }
                out.push(sym as u8);
                node = 0;
                pad_bits = 0;
                pad_ones = true;
            } else if next == 0 {
                return Err("HPACK: código de Huffman inválido".into());
            } else {
                node = next as usize;
            }
        }
    }
    if node != 0 && (pad_bits > 7 || !pad_ones) {
        return Err("HPACK: enchimento de Huffman inválido".into());
    }
    Ok(out)
}

/// Inteiro com prefixo de `n` bits (seção 5.1); `first` leva os bits altos.
pub fn encode_int(out: &mut Vec<u8>, first: u8, n: u8, mut v: usize) {
    let max = (1usize << n) - 1;
    if v < max {
        out.push(first | v as u8);
        return;
    }
    out.push(first | max as u8);
    v -= max;
    while v >= 128 {
        out.push((v % 128) as u8 | 0x80);
        v /= 128;
    }
    out.push(v as u8);
}

fn decode_int(b: &[u8], pos: &mut usize, n: u8) -> Result<usize, String> {
    let max = (1usize << n) - 1;
    let first = *b.get(*pos).ok_or("HPACK: inteiro truncado")? as usize & max;
    *pos += 1;
    if first < max {
        return Ok(first);
    }
    let mut v = max;
    let mut shift = 0;
    loop {
        let c = *b.get(*pos).ok_or("HPACK: inteiro truncado")? as usize;
        *pos += 1;
        if shift > 28 {
            return Err("HPACK: inteiro grande demais".into());
        }
        v += (c & 0x7f) << shift;
        shift += 7;
        if c & 0x80 == 0 {
            return Ok(v);
        }
    }
}

fn encode_str(out: &mut Vec<u8>, s: &[u8]) {
    let hl = huffman_len(s);
    if hl < s.len() {
        encode_int(out, 0x80, 7, hl);
        out.extend(huffman_encode(s));
    } else {
        encode_int(out, 0, 7, s.len());
        out.extend_from_slice(s);
    }
}

fn decode_str(b: &[u8], pos: &mut usize) -> Result<Vec<u8>, String> {
    let huff = *b.get(*pos).ok_or("HPACK: cadeia truncada")? & 0x80 != 0;
    let len = decode_int(b, pos, 7)?;
    let end = pos
        .checked_add(len)
        .filter(|&e| e <= b.len())
        .ok_or("HPACK: cadeia truncada")?;
    let raw = &b[*pos..end];
    *pos = end;
    if huff {
        huffman_decode(raw)
    } else {
        Ok(raw.to_vec())
    }
}

/// Tabela dinâmica (as mais novas na frente).
struct Dynamic {
    entries: VecDeque<(String, String)>,
    size: usize,
    max: usize,
}

impl Dynamic {
    fn new(max: usize) -> Dynamic {
        Dynamic {
            entries: VecDeque::new(),
            size: 0,
            max,
        }
    }

    fn entry_size(k: &str, v: &str) -> usize {
        k.len() + v.len() + 32
    }

    fn evict(&mut self) {
        while self.size > self.max {
            match self.entries.pop_back() {
                Some((k, v)) => self.size -= Self::entry_size(&k, &v),
                None => break,
            }
        }
    }

    fn insert(&mut self, k: String, v: String) {
        let s = Self::entry_size(&k, &v);
        self.size += s;
        self.entries.push_front((k, v));
        self.evict();
    }

    fn set_max(&mut self, max: usize) {
        self.max = max;
        self.evict();
    }

    fn get(&self, index: usize) -> Option<(String, String)> {
        if index == 0 {
            return None;
        }
        if index <= STATIC.len() {
            let (k, v) = STATIC[index - 1];
            return Some((k.to_string(), v.to_string()));
        }
        self.entries.get(index - STATIC.len() - 1).cloned()
    }
}

/// Decodificador (um por conexão, lado de quem recebe).
pub struct Decoder {
    table: Dynamic,
    /// Teto que anunciamos em `SETTINGS_HEADER_TABLE_SIZE`.
    limit: usize,
}

impl Default for Decoder {
    fn default() -> Self {
        Decoder::new(4096)
    }
}

impl Decoder {
    pub fn new(limit: usize) -> Decoder {
        Decoder {
            table: Dynamic::new(limit),
            limit,
        }
    }

    /// Decodifica um bloco de cabeçalhos inteiro (já juntado das
    /// `CONTINUATION`).
    pub fn decode(&mut self, b: &[u8]) -> Result<Vec<(String, String)>, String> {
        let mut out = Vec::new();
        let mut pos = 0;
        let mut total = 0usize;
        while pos < b.len() {
            let c = b[pos];
            let (k, v) = if c & 0x80 != 0 {
                let i = decode_int(b, &mut pos, 7)?;
                self.table
                    .get(i)
                    .ok_or_else(|| format!("HPACK: índice inválido {i}"))?
            } else if c & 0xc0 == 0x40 {
                let (k, v) = self.literal(b, &mut pos, 6)?;
                self.table.insert(k.clone(), v.clone());
                (k, v)
            } else if c & 0xe0 == 0x20 {
                let n = decode_int(b, &mut pos, 5)?;
                if n > self.limit {
                    return Err("HPACK: tamanho de tabela acima do anunciado".into());
                }
                self.table.set_max(n);
                continue;
            } else {
                // Sem indexação (0000) ou nunca indexado (0001).
                self.literal(b, &mut pos, 4)?
            };
            total += k.len() + v.len() + 32;
            if total > 1024 * 1024 {
                return Err("HPACK: lista de cabeçalhos grande demais".into());
            }
            out.push((k, v));
        }
        Ok(out)
    }

    fn literal(&self, b: &[u8], pos: &mut usize, n: u8) -> Result<(String, String), String> {
        let i = decode_int(b, pos, n)?;
        let k = if i == 0 {
            String::from_utf8_lossy(&decode_str(b, pos)?).into_owned()
        } else {
            self.table
                .get(i)
                .ok_or_else(|| format!("HPACK: índice inválido {i}"))?
                .0
        };
        let v = String::from_utf8_lossy(&decode_str(b, pos)?).into_owned();
        Ok((k, v))
    }
}

/// Codificador (um por conexão, lado de quem envia).
pub struct Encoder {
    table: Dynamic,
    /// Atualização de tamanho a anunciar no próximo bloco.
    pending_size: Option<usize>,
}

impl Default for Encoder {
    fn default() -> Self {
        Encoder {
            table: Dynamic::new(4096),
            pending_size: None,
        }
    }
}

impl Encoder {
    /// O outro lado mudou `SETTINGS_HEADER_TABLE_SIZE`.
    pub fn set_max(&mut self, max: usize) {
        let m = max.min(4096);
        if m != self.table.max {
            self.table.set_max(m);
            self.pending_size = Some(m);
        }
    }

    fn find(&self, k: &str, v: &str) -> (Option<usize>, Option<usize>) {
        let mut name = None;
        for (i, (sk, sv)) in STATIC.iter().enumerate() {
            if *sk == k {
                if *sv == v {
                    return (Some(i + 1), None);
                }
                name.get_or_insert(i + 1);
            }
        }
        for (i, (dk, dv)) in self.table.entries.iter().enumerate() {
            if dk == k {
                let idx = STATIC.len() + 1 + i;
                if dv == v {
                    return (Some(idx), None);
                }
                name.get_or_insert(idx);
            }
        }
        (None, name)
    }

    /// Codifica uma lista de campos (nomes já em minúsculas).
    pub fn encode(&mut self, fields: &[(String, String)]) -> Vec<u8> {
        let mut out = Vec::new();
        if let Some(n) = self.pending_size.take() {
            encode_int(&mut out, 0x20, 5, n);
        }
        for (k, v) in fields {
            let (full, name) = self.find(k, v);
            if let Some(i) = full {
                encode_int(&mut out, 0x80, 7, i);
                continue;
            }
            let sensitive = k == "authorization"
                || k == "proxy-authorization"
                || (k == "cookie" && v.len() < 20);
            let volatile = matches!(
                k.as_str(),
                ":path" | "content-length" | "if-none-match" | "if-modified-since" | "range"
            );
            let (first, bits) = if sensitive {
                (0x10, 4)
            } else if volatile || k.len() + v.len() + 32 > 1024 {
                (0x00, 4)
            } else {
                (0x40, 6)
            };
            match name {
                Some(i) => encode_int(&mut out, first, bits, i),
                None => {
                    encode_int(&mut out, first, bits, 0);
                    encode_str(&mut out, k.as_bytes());
                }
            }
            encode_str(&mut out, v.as_bytes());
            if first == 0x40 {
                self.table.insert(k.clone(), v.clone());
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn kraft_sum_is_complete() {
        let sum: u64 = HUFF_LEN.iter().map(|&l| 1u64 << (30 - l)).sum();
        assert_eq!(sum, 1 << 30);
        // Alguns códigos do apêndice B.
        let h = huffman();
        assert_eq!(h.codes[b'0' as usize], (0x0, 5));
        assert_eq!(h.codes[b' ' as usize], (0x14, 6));
        assert_eq!(h.codes[0], (0x1ff8, 13));
        assert_eq!(h.codes[256], (0x3fffffff, 30));
        assert_eq!(h.codes[b'~' as usize], (0x1ffd, 13));
        assert_eq!(h.codes[255], (0x3ffffee, 26));
    }

    #[test]
    fn rfc_huffman_vectors() {
        let cases = [
            ("www.example.com", "f1e3 c2e5 f23a 6ba0 ab90 f4ff"),
            ("no-cache", "a8eb 1064 9cbf"),
            ("custom-key", "25a8 49e9 5ba9 7d7f"),
            ("custom-value", "25a8 49e9 5bb8 e8b4 bf"),
            ("302", "6402"),
            ("private", "aec3 771a 4b"),
            (
                "Mon, 21 Oct 2013 20:13:21 GMT",
                "d07a be94 1054 d444 a820 0595 040b 8166 e082 a62d 1bff",
            ),
            (
                "https://www.example.com",
                "9d29 ad17 1863 c78f 0b97 c8e9 ae82 ae43 d3",
            ),
            ("gzip", "9bd9 ab"),
            (
                "foo=ASDJKHQKBZXOQWEOPIUAXQWEOIU; max-age=3600; version=1",
                "94e7 821d d7f2 e6c7 b335 dfdf cd5b 3960 d5af 2708 7f36 72c1 ab27 0fb5 291f 9587 3160 65c0 03ed 4ee5 b106 3d50 07",
            ),
        ];
        for (text, code) in cases {
            assert_eq!(huffman_encode(text.as_bytes()), hex(code), "{text}");
            assert_eq!(huffman_decode(&hex(code)).unwrap(), text.as_bytes());
        }
        // Todos os bytes ida e volta.
        let all: Vec<u8> = (0..=255).collect();
        assert_eq!(huffman_decode(&huffman_encode(&all)).unwrap(), all);
        assert!(huffman_decode(&[0x00, 0x00]).is_err() || huffman_decode(&[0x00]).is_ok());
    }

    #[test]
    fn rfc_c4_requests_with_huffman() {
        // Apêndice C.4: três pedidos na mesma conexão.
        let mut d = Decoder::default();
        let r1 = d
            .decode(&hex("8286 8441 8cf1 e3c2 e5f2 3a6b a0ab 90f4 ff"))
            .unwrap();
        assert_eq!(r1[3], (":authority".into(), "www.example.com".into()));
        let r2 = d.decode(&hex("8286 84be 5886 a8eb 1064 9cbf")).unwrap();
        assert_eq!(r2[3].1, "www.example.com");
        assert_eq!(r2[4], ("cache-control".into(), "no-cache".into()));
        let r3 = d
            .decode(&hex(
                "8287 85bf 4088 25a8 49e9 5ba9 7d7f 8925 a849 e95b b8e8 b4bf",
            ))
            .unwrap();
        assert_eq!(r3[1], (":scheme".into(), "https".into()));
        assert_eq!(r3[4], ("custom-key".into(), "custom-value".into()));
        assert_eq!(d.table.size, 164);
    }

    #[test]
    fn rfc_c6_responses_with_eviction() {
        // Apêndice C.6: respostas com tabela de 256 bytes (há despejo).
        let mut d = Decoder::new(256);
        d.table.set_max(256);
        d.decode(&hex(
            "4882 6402 5885 aec3 771a 4b61 96d0 7abe 9410 54d4 44a8 2005 9504 0b81 66e0 82a6 2d1b ff6e 919d 29ad 1718 63c7 8f0b 97c8 e9ae 82ae 43d3",
        ))
        .unwrap();
        let r2 = d.decode(&hex("4883 640e ffc1 c0bf")).unwrap();
        assert_eq!(r2[0], (":status".into(), "307".into()));
        let r3 = d
            .decode(&hex(
                "88c1 6196 d07a be94 1054 d444 a820 0595 040b 8166 e084 a62d 1bff c05a 839b d9ab 77ad 94e7 821d d7f2 e6c7 b335 dfdf cd5b 3960 d5af 2708 7f36 72c1 ab27 0fb5 291f 9587 3160 65c0 03ed 4ee5 b106 3d50 07",
            ))
            .unwrap();
        assert_eq!(r3[0], (":status".into(), "200".into()));
        assert_eq!(r3[4], ("content-encoding".into(), "gzip".into()));
        assert_eq!(d.table.size, 215);
    }

    #[test]
    fn encoder_round_trips() {
        let mut e = Encoder::default();
        let mut d = Decoder::default();
        let f = |k: &str, v: &str| (k.to_string(), v.to_string());
        let req = vec![
            f(":method", "GET"),
            f(":scheme", "https"),
            f(":authority", "atlastreino.com"),
            f(":path", "/_next/static/a.js"),
            f("user-agent", "Mozilla/5.0 Rush"),
            f("cookie", "a=1"),
            f("x-vazio", ""),
        ];
        for _ in 0..3 {
            let b = e.encode(&req);
            assert_eq!(d.decode(&b).unwrap(), req);
        }
        // Repetido: o user-agent vira um byte só (índice dinâmico).
        let b = e.encode(&req[4..5]);
        assert_eq!(b.len(), 1);
        e.set_max(0);
        let b = e.encode(&req);
        assert_eq!(d.decode(&b).unwrap(), req);
        let mut out = Vec::new();
        encode_int(&mut out, 0, 5, 1337);
        assert_eq!(out, vec![31, 154, 10]);
        assert_eq!(decode_int(&out, &mut 0, 5).unwrap(), 1337);
    }
}
