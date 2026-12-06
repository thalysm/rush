//! IDNA para o parser de URL: Punycode (RFC 3492) e o processamento do
//! UTS #46 usado pelo "domain to ASCII" do WHATWG, sem dependências.
//!
//! Sem as tabelas do Unicode, o passo de mapeamento do UTS #46 é uma
//! aproximação compacta que cobre o que sites reais e os testes de IDNA do
//! WPT mais exercitam:
//!
//! - minúsculas por `char::to_lowercase` caractere a caractere (então `Σ`
//!   vira sempre `σ`, como no *case folding*), com exceções do UTS #46:
//!   `ß` e `ς` ficam (processamento não transicional), `ẞ` vira `ss`, `ſ`
//!   vira `s`, `µ` vira `μ`;
//! - pontos ideográficos/largos (U+3002, U+FF0E, U+FF61) viram `.`, ASCII de
//!   largura total (U+FF01–U+FF5E) vira ASCII, espaços Unicode viram espaço
//!   (depois barrado como "forbidden domain code point");
//! - algumas compatibilidades NFKC comuns (ligaduras `ﬁ`, sobrescritos e
//!   subscritos, letras e números circulados, `™`);
//! - ignoráveis removidos (U+00AD, U+200B, U+2060–U+2064, U+FEFF, seletores
//!   de variação...);
//! - proibidos: controles C1, marcas de direção, uso privado, não
//!   caracteres, U+FFFC/U+FFFD, caracteres de tag.
//!
//! Normalização NFC não é possível sem tabelas: só entrada já composta é
//! suportada (`e` + U+0301 não vira `é`). Letras latinas pré-compostas, o
//! caso comum, funcionam. Code points não atribuídos não são detectados.

// ---------------------------------------------------------------- Punycode

const BASE: u32 = 36;
const TMIN: u32 = 1;
const TMAX: u32 = 26;
const SKEW: u32 = 38;
const DAMP: u32 = 700;
const INITIAL_BIAS: u32 = 72;
const INITIAL_N: u32 = 128;

fn adapt(mut delta: u32, num_points: u32, first: bool) -> u32 {
    delta /= if first { DAMP } else { 2 };
    delta += delta / num_points;
    let mut k = 0;
    while delta > ((BASE - TMIN) * TMAX) / 2 {
        delta /= BASE - TMIN;
        k += BASE;
    }
    k + (BASE - TMIN + 1) * delta / (delta + SKEW)
}

fn threshold(k: u32, bias: u32) -> u32 {
    if k <= bias {
        TMIN
    } else if k >= bias + TMAX {
        TMAX
    } else {
        k - bias
    }
}

fn encode_digit(d: u32) -> char {
    if d < 26 {
        (b'a' + d as u8) as char
    } else {
        (b'0' + (d - 26) as u8) as char
    }
}

fn decode_digit(c: u8) -> Option<u32> {
    match c {
        b'a'..=b'z' => Some((c - b'a') as u32),
        b'A'..=b'Z' => Some((c - b'A') as u32),
        b'0'..=b'9' => Some((c - b'0') as u32 + 26),
        _ => None,
    }
}

/// RFC 3492. `None` em estouro aritmético (entrada absurdamente longa).
pub fn punycode_encode(input: &str) -> Option<String> {
    let cps: Vec<u32> = input.chars().map(|c| c as u32).collect();
    let mut out: String = input.chars().filter(char::is_ascii).collect();
    let basic = out.len() as u32;
    let mut h = basic;
    if basic > 0 {
        out.push('-');
    }
    let (mut n, mut delta, mut bias) = (INITIAL_N, 0u32, INITIAL_BIAS);
    while (h as usize) < cps.len() {
        let m = cps.iter().copied().filter(|&c| c >= n).min()?;
        delta = delta.checked_add((m - n).checked_mul(h + 1)?)?;
        n = m;
        for &c in &cps {
            if c < n {
                delta = delta.checked_add(1)?;
            }
            if c == n {
                let mut q = delta;
                let mut k = BASE;
                loop {
                    let t = threshold(k, bias);
                    if q < t {
                        break;
                    }
                    out.push(encode_digit(t + (q - t) % (BASE - t)));
                    q = (q - t) / (BASE - t);
                    k += BASE;
                }
                out.push(encode_digit(q));
                bias = adapt(delta, h + 1, h == basic);
                delta = 0;
                h += 1;
            }
        }
        delta = delta.checked_add(1)?;
        n = n.checked_add(1)?;
    }
    Some(out)
}

/// RFC 3492. `None` se a entrada não for Punycode válido.
pub fn punycode_decode(input: &str) -> Option<String> {
    if !input.is_ascii() {
        return None;
    }
    let (basic, ext) = match input.rfind('-') {
        Some(i) => (&input[..i], &input[i + 1..]),
        None => ("", input),
    };
    let mut out: Vec<char> = basic.chars().collect();
    let (mut n, mut i, mut bias) = (INITIAL_N, 0u32, INITIAL_BIAS);
    let b = ext.as_bytes();
    let mut pos = 0;
    while pos < b.len() {
        let old_i = i;
        let mut w = 1u32;
        let mut k = BASE;
        loop {
            let digit = decode_digit(*b.get(pos)?)?;
            pos += 1;
            i = i.checked_add(digit.checked_mul(w)?)?;
            let t = threshold(k, bias);
            if digit < t {
                break;
            }
            w = w.checked_mul(BASE - t)?;
            k += BASE;
        }
        let len = out.len() as u32 + 1;
        bias = adapt(i - old_i, len, old_i == 0);
        n = n.checked_add(i / len)?;
        i %= len;
        if n < 0x80 {
            return None;
        }
        out.insert(i as usize, char::from_u32(n)?);
        i += 1;
    }
    Some(out.into_iter().collect())
}

// --------------------------------------------------- mapeamento (UTS #46)

/// Mapeia um caractere (passo 1 do processamento do UTS #46, aproximado).
/// `false` = caractere proibido.
fn map_char(c: char, out: &mut String) -> bool {
    let cp = c as u32;
    match cp {
        // ASCII: com UseSTD3ASCIIRules=false tudo é válido; o WHATWG barra
        // os "forbidden domain code points" depois.
        0x41..=0x5a => out.push(c.to_ascii_lowercase()),
        0x00..=0x7f => out.push(c),
        // Controles C1.
        0x80..=0x9f => return false,
        // Espaços: mapeados para U+0020 (proibido adiante).
        0xa0 | 0x1680 | 0x2000..=0x200a | 0x202f | 0x205f | 0x3000 => out.push(' '),
        // Ignorados.
        0xad
        | 0x34f
        | 0x180b..=0x180d
        | 0x180f
        | 0x200b
        | 0x2060..=0x2064
        | 0xfe00..=0xfe0f
        | 0xfeff
        | 0x1bca0..=0x1bca3
        | 0xe0100..=0xe01ef => {}
        // Proibidos.
        0x180e
        | 0x200e
        | 0x200f
        | 0x2028..=0x202e
        | 0x2066..=0x2069
        | 0xd800..=0xdfff
        | 0xe000..=0xf8ff
        | 0xfdd0..=0xfdef
        | 0xfff9..=0xfffd
        | 0xe0001
        | 0xe0020..=0xe007f
        | 0xf0000.. => return false,
        _ if cp & 0xfffe == 0xfffe => return false,
        // Pontos.
        0x3002 | 0xff0e | 0xff61 => out.push('.'),
        // ASCII de largura total.
        0xff01..=0xff5e => {
            let a = char::from_u32(cp - 0xfee0).unwrap_or('\u{fffd}');
            out.push(a.to_ascii_lowercase());
        }
        // Desvios do processamento não transicional: ficam como estão.
        0xdf | 0x3c2 | 0x200c | 0x200d => out.push(c),
        0x1e9e => out.push_str("ss"),
        0x17f => out.push('s'),
        0xb5 => out.push('\u{3bc}'),
        0x345 => out.push('\u{3b9}'),
        // Compatibilidade NFKC comum.
        0xaa => out.push('a'),
        0xba => out.push('o'),
        0xb2 => out.push('2'),
        0xb3 => out.push('3'),
        0xb9 => out.push('1'),
        0x2070 => out.push('0'),
        0x2071 => out.push('i'),
        0x2074..=0x2079 => out.push(char::from(b'4' + (cp - 0x2074) as u8)),
        0x207f => out.push('n'),
        0x2080..=0x2089 => out.push(char::from(b'0' + (cp - 0x2080) as u8)),
        0x2122 => out.push_str("tm"),
        0x2120 => out.push_str("sm"),
        0x2460..=0x2473 => out.push_str(&(cp - 0x2460 + 1).to_string()),
        0x24b6..=0x24cf => out.push(char::from(b'a' + (cp - 0x24b6) as u8)),
        0x24d0..=0x24e9 => out.push(char::from(b'a' + (cp - 0x24d0) as u8)),
        0x24ea => out.push('0'),
        0xfb00 => out.push_str("ff"),
        0xfb01 => out.push_str("fi"),
        0xfb02 => out.push_str("fl"),
        0xfb03 => out.push_str("ffi"),
        0xfb04 => out.push_str("ffl"),
        0xfb05 | 0xfb06 => out.push_str("st"),
        _ => out.extend(c.to_lowercase()),
    }
    true
}

fn map_domain(domain: &str) -> Option<String> {
    let mut out = String::with_capacity(domain.len());
    for c in domain.chars() {
        if !map_char(c, &mut out) {
            return None;
        }
    }
    Some(out)
}

/// Caractere com status "valid" (ou desvio): o mapeamento o mantém.
fn is_valid_char(c: char) -> bool {
    let mut s = String::new();
    map_char(c, &mut s) && {
        let mut it = s.chars();
        it.next() == Some(c) && it.next().is_none()
    }
}

// ------------------------------------------------- propriedades aproximadas

/// Marca combinante (General_Category = M), pelos blocos mais comuns.
fn is_mark(c: char) -> bool {
    matches!(c as u32,
        0x300..=0x36f
        | 0x483..=0x489
        | 0x591..=0x5bd
        | 0x5bf
        | 0x5c1..=0x5c2
        | 0x5c4..=0x5c5
        | 0x5c7
        | 0x610..=0x61a
        | 0x64b..=0x65f
        | 0x670
        | 0x6d6..=0x6dc
        | 0x6df..=0x6e4
        | 0x6e7..=0x6e8
        | 0x6ea..=0x6ed
        | 0x711
        | 0x730..=0x74a
        | 0x7a6..=0x7b0
        | 0x7eb..=0x7f3
        | 0x816..=0x82d
        | 0x859..=0x85b
        | 0x898..=0x89f
        | 0x8ca..=0x8e1
        | 0x8e3..=0x903
        | 0x93a..=0x93c
        | 0x93e..=0x94f
        | 0x951..=0x957
        | 0x962..=0x963
        | 0x981..=0x983
        | 0x9bc
        | 0x9be..=0x9cd
        | 0x9d7
        | 0x9e2..=0x9e3
        | 0xa01..=0xa03
        | 0xa3c..=0xa51
        | 0xa70..=0xa71
        | 0xa75
        | 0xa81..=0xa83
        | 0xabc
        | 0xabe..=0xacd
        | 0xae2..=0xae3
        | 0xb01..=0xb03
        | 0xb3c
        | 0xb3e..=0xb57
        | 0xb62..=0xb63
        | 0xb82
        | 0xbbe..=0xbcd
        | 0xbd7
        | 0xc00..=0xc04
        | 0xc3c
        | 0xc3e..=0xc56
        | 0xc62..=0xc63
        | 0xc81..=0xc83
        | 0xcbc
        | 0xcbe..=0xcd6
        | 0xce2..=0xce3
        | 0xd00..=0xd03
        | 0xd3b..=0xd3c
        | 0xd3e..=0xd4d
        | 0xd57
        | 0xd62..=0xd63
        | 0xd81..=0xd83
        | 0xdca..=0xddf
        | 0xdf2..=0xdf3
        | 0xe31
        | 0xe34..=0xe3a
        | 0xe47..=0xe4e
        | 0xeb1
        | 0xeb4..=0xebc
        | 0xec8..=0xece
        | 0xf18..=0xf19
        | 0xf35
        | 0xf37
        | 0xf39
        | 0xf3e..=0xf3f
        | 0xf71..=0xf84
        | 0xf86..=0xf87
        | 0xf8d..=0xfbc
        | 0xfc6
        | 0x102b..=0x103e
        | 0x1056..=0x1059
        | 0x135d..=0x135f
        | 0x1712..=0x1715
        | 0x1732..=0x1734
        | 0x17b4..=0x17d3
        | 0x17dd
        | 0x1a17..=0x1a1b
        | 0x1ab0..=0x1aff
        | 0x1b00..=0x1b04
        | 0x1b34..=0x1b44
        | 0x1dc0..=0x1dff
        | 0x20d0..=0x20f0
        | 0x2cef..=0x2cf1
        | 0x2d7f
        | 0x2de0..=0x2dff
        | 0x302a..=0x302f
        | 0x3099..=0x309a
        | 0xa66f..=0xa672
        | 0xa674..=0xa67d
        | 0xa69e..=0xa69f
        | 0xa6f0..=0xa6f1
        | 0xa802
        | 0xa806
        | 0xa80b
        | 0xa823..=0xa827
        | 0xa82c
        | 0xa8c4..=0xa8c5
        | 0xa8e0..=0xa8f1
        | 0xfb1e
        | 0xfe20..=0xfe2f
        | 0x101fd
        | 0x10a01..=0x10a0f
        | 0x10a38..=0x10a3f
        | 0x11000..=0x11002
        | 0x11038..=0x11046
        | 0x1d165..=0x1d169
        | 0x1d16d..=0x1d172
        | 0x1d17b..=0x1d182
        | 0x1d185..=0x1d18b
        | 0x1d1aa..=0x1d1ad
        | 0x1e8d0..=0x1e8d6
        | 0x1e944..=0x1e94a
    )
}

/// Virama (Canonical_Combining_Class = 9), para a regra CONTEXTJ.
fn is_virama(c: char) -> bool {
    matches!(
        c as u32,
        0x94d
            | 0x9cd
            | 0xa4d
            | 0xacd
            | 0xb4d
            | 0xbcd
            | 0xc4d
            | 0xccd
            | 0xd3b
            | 0xd3c
            | 0xd4d
            | 0xdca
            | 0xe3a
            | 0xeba
            | 0xf84
            | 0x1039
            | 0x103a
            | 0x1714
            | 0x1715
            | 0x1734
            | 0x17d2
            | 0x1a60
            | 0x1b44
            | 0x1baa
            | 0x1bab
            | 0x1bf2
            | 0x1bf3
            | 0x2d7f
            | 0xa806
            | 0xa82c
            | 0xa8c4
            | 0xa953
            | 0xa9c0
            | 0xaaf6
            | 0xabed
            | 0x10a3f
            | 0x11046
            | 0x11070
            | 0x1107f
            | 0x110b9
            | 0x11133
            | 0x11134
            | 0x111c0
            | 0x11235
            | 0x112ea
            | 0x1134d
            | 0x11442
            | 0x114c2
            | 0x115bf
            | 0x1163f
            | 0x116b6
            | 0x1172b
            | 0x11839
            | 0x1193d
            | 0x1193e
            | 0x119e0
            | 0x11a34
            | 0x11a47
            | 0x11a99
            | 0x11c3f
            | 0x11d44
            | 0x11d45
            | 0x11d97
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Joining {
    /// Liga dos dois lados (D) ou causa ligação (C).
    Dual,
    /// Só à direita (R).
    Right,
    /// Transparente (T).
    Transparent,
    /// Não liga (U) e o resto.
    None,
}

/// Joining_Type aproximado (árabe e persa), para a regra do ZWNJ.
fn joining(c: char) -> Joining {
    let cp = c as u32;
    if is_mark(c) || cp == 0x200b {
        return Joining::Transparent;
    }
    match cp {
        0x622..=0x625
        | 0x627
        | 0x629
        | 0x62f..=0x632
        | 0x648
        | 0x671..=0x673
        | 0x675..=0x677
        | 0x688..=0x699
        | 0x6c0
        | 0x6c3..=0x6cb
        | 0x6cd
        | 0x6cf
        | 0x6d2..=0x6d3
        | 0x6d5
        | 0x6ee..=0x6ef
        | 0x710
        | 0x715..=0x719
        | 0x71e
        | 0x728
        | 0x72a
        | 0x72c
        | 0x72f
        | 0x74d => Joining::Right,
        0x620
        | 0x626
        | 0x628
        | 0x62a..=0x62e
        | 0x633..=0x647
        | 0x649..=0x64a
        | 0x66e..=0x66f
        | 0x678..=0x687
        | 0x69a..=0x6bf
        | 0x6c1..=0x6c2
        | 0x6cc
        | 0x6ce
        | 0x6d0..=0x6d1
        | 0x6fa..=0x6fc
        | 0x6ff
        | 0x712..=0x714
        | 0x71a..=0x71d
        | 0x71f..=0x727
        | 0x729
        | 0x72b
        | 0x72d..=0x72e
        | 0x74e..=0x77f
        | 0x200d => Joining::Dual,
        _ => Joining::None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[allow(clippy::upper_case_acronyms)]
enum Bidi {
    L,
    R,
    AL,
    EN,
    AN,
    ES,
    CS,
    ET,
    ON,
    BN,
    NSM,
}

/// Bidi_Class aproximada.
fn bidi(c: char) -> Bidi {
    let cp = c as u32;
    match cp {
        0x30..=0x39 | 0x6f0..=0x6f9 | 0xb2 | 0xb3 | 0xb9 | 0x2070..=0x2079 | 0x2080..=0x2089 => {
            Bidi::EN
        }
        0x600..=0x605 | 0x660..=0x669 | 0x66b..=0x66c | 0x6dd | 0x8e2 | 0x10e60..=0x10e7e => {
            Bidi::AN
        }
        0x2b | 0x2d => Bidi::ES,
        0x2c | 0x2e | 0x2f | 0x3a | 0xa0 => Bidi::CS,
        0x23..=0x25 | 0xa2..=0xa5 | 0xb0 | 0xb1 | 0x66a | 0x20a0..=0x20cf => Bidi::ET,
        0x00..=0x08 | 0x0e..=0x1b | 0x7f..=0x9f | 0xad | 0x200b..=0x200d | 0xfeff => Bidi::BN,
        0x41..=0x5a | 0x61..=0x7a => Bidi::L,
        0x09..=0x0d | 0x1c..=0x22 | 0x26..=0x2a | 0x3b..=0x40 | 0x5b..=0x60 | 0x7b..=0x7e => {
            Bidi::ON
        }
        _ if is_mark(c) => Bidi::NSM,
        0x590..=0x5ff
        | 0x7c0..=0x85f
        | 0xfb1d..=0xfb4f
        | 0x10800..=0x10cff
        | 0x10d40..=0x10e5f
        | 0x10e80..=0x10eff
        | 0x1e800..=0x1ec6f
        | 0x1ecc0..=0x1ecff
        | 0x1ed50..=0x1edff => Bidi::R,
        0x606..=0x7bf
        | 0x860..=0x8ff
        | 0xfb50..=0xfdff
        | 0xfe70..=0xfefe
        | 0x10d00..=0x10d3f
        | 0x10f30..=0x10f6f
        | 0x1ec70..=0x1ecbf
        | 0x1ed00..=0x1ed4f
        | 0x1ee00..=0x1eeff => Bidi::AL,
        _ => Bidi::L,
    }
}

// ---------------------------------------------------------------- validade

/// Regras CONTEXTJ do RFC 5892 (CheckJoiners).
fn check_joiners(label: &[char]) -> bool {
    for (i, &c) in label.iter().enumerate() {
        if c != '\u{200c}' && c != '\u{200d}' {
            continue;
        }
        if i > 0 && is_virama(label[i - 1]) {
            continue;
        }
        if c == '\u{200d}' {
            return false;
        }
        // ZWNJ: (L|D) T* ZWNJ T* (R|D).
        let before = label[..i]
            .iter()
            .rev()
            .find(|&&x| joining(x) != Joining::Transparent);
        let after = label[i + 1..]
            .iter()
            .find(|&&x| joining(x) != Joining::Transparent);
        let ok_before = before.is_some_and(|&x| joining(x) == Joining::Dual);
        let ok_after = after.is_some_and(|&x| matches!(joining(x), Joining::Dual | Joining::Right));
        if !(ok_before && ok_after) {
            return false;
        }
    }
    true
}

/// Rótulo da direita para a esquerda: tem R, AL ou AN.
fn is_rtl_label(label: &[char]) -> bool {
    label
        .iter()
        .any(|&c| matches!(bidi(c), Bidi::R | Bidi::AL | Bidi::AN))
}

/// As seis regras do RFC 5893, seção 2 (CheckBidi).
fn check_bidi(label: &[char]) -> bool {
    let Some(&first) = label.first() else {
        return true;
    };
    let classes: Vec<Bidi> = label.iter().map(|&c| bidi(c)).collect();
    let last = classes
        .iter()
        .rev()
        .find(|&&b| b != Bidi::NSM)
        .copied()
        .unwrap_or(Bidi::NSM);
    match bidi(first) {
        Bidi::R | Bidi::AL => {
            let allowed = classes.iter().all(|b| {
                matches!(
                    b,
                    Bidi::R
                        | Bidi::AL
                        | Bidi::AN
                        | Bidi::EN
                        | Bidi::ES
                        | Bidi::CS
                        | Bidi::ET
                        | Bidi::ON
                        | Bidi::BN
                        | Bidi::NSM
                )
            });
            let end_ok = matches!(last, Bidi::R | Bidi::AL | Bidi::EN | Bidi::AN);
            let mixed_digits = classes.contains(&Bidi::EN) && classes.contains(&Bidi::AN);
            allowed && end_ok && !mixed_digits
        }
        Bidi::L => {
            let allowed = classes.iter().all(|b| {
                matches!(
                    b,
                    Bidi::L
                        | Bidi::EN
                        | Bidi::ES
                        | Bidi::CS
                        | Bidi::ET
                        | Bidi::ON
                        | Bidi::BN
                        | Bidi::NSM
                )
            });
            allowed && matches!(last, Bidi::L | Bidi::EN)
        }
        _ => false,
    }
}

/// Critérios de validade do UTS #46 (seção 4.1) que não dependem do domínio
/// inteiro. `decoded` = rótulo vindo de um `xn--` (aí cada caractere precisa
/// ser válido por si, sem mapeamento).
fn label_ok(label: &[char], decoded: bool) -> bool {
    if label.first().is_some_and(|&c| is_mark(c)) {
        return false;
    }
    if label.contains(&'.') {
        return false;
    }
    if decoded {
        let s: String = label.iter().collect();
        if s.starts_with("xn--") || !label.iter().all(|&c| is_valid_char(c)) {
            return false;
        }
    }
    check_joiners(label)
}

// ------------------------------------------------------------------ domínio

/// "domain to ASCII" do WHATWG URL (UTS #46 não transicional, CheckHyphens=false,
/// CheckBidi=true na medida do possível, CheckJoiners=true, UseSTD3ASCIIRules=false,
/// VerifyDnsLength=false quando be_strict=false). None = falha de validação.
///
/// O resultado vazio também é falha, como na especificação. A checagem de
/// "forbidden domain code point" fica com quem chama (o parser de URL).
pub fn domain_to_ascii(domain: &str, be_strict: bool) -> Option<String> {
    // Caminho rápido do WHATWG: ASCII sem rótulo `xn--` só vira minúsculas.
    let fast = !be_strict
        && domain.is_ascii()
        && !domain
            .split('.')
            .any(|l| l.len() >= 4 && l[..4].eq_ignore_ascii_case("xn--"));
    let result = if fast {
        domain.to_ascii_lowercase()
    } else {
        uts46_to_ascii(domain, be_strict)?
    };
    (!result.is_empty()).then_some(result)
}

fn uts46_to_ascii(domain: &str, be_strict: bool) -> Option<String> {
    let mapped = map_domain(domain)?;
    // Rótulos em Unicode (para a checagem bidi) e a saída ASCII de cada um.
    let mut unicode: Vec<Vec<char>> = Vec::new();
    let mut ascii: Vec<String> = Vec::new();
    for label in mapped.split('.') {
        if let Some(rest) = label.strip_prefix("xn--") {
            let decoded = punycode_decode(rest)?;
            if decoded.is_empty() || decoded.is_ascii() {
                return None;
            }
            // Só a forma canônica: recodificar tem de dar o mesmo rótulo.
            if punycode_encode(&decoded)? != rest {
                return None;
            }
            let chars: Vec<char> = decoded.chars().collect();
            if !label_ok(&chars, true) {
                return None;
            }
            unicode.push(chars);
            ascii.push(label.to_string());
        } else {
            let chars: Vec<char> = label.chars().collect();
            if !label_ok(&chars, false) {
                return None;
            }
            ascii.push(if label.is_ascii() {
                label.to_string()
            } else {
                format!("xn--{}", punycode_encode(label)?)
            });
            unicode.push(chars);
        }
    }
    if unicode.iter().any(|l| is_rtl_label(l)) && !unicode.iter().all(|l| check_bidi(l)) {
        return None;
    }
    let out = ascii.join(".");
    if be_strict {
        // VerifyDnsLength: sem contar o rótulo raiz (ponto final).
        let n = ascii.len();
        let body = if n > 1 && ascii[n - 1].is_empty() {
            &ascii[..n - 1]
        } else {
            &ascii[..]
        };
        let total: usize = body.iter().map(|l| l.len()).sum::<usize>() + body.len() - 1;
        if body.iter().any(|l| l.is_empty() || l.len() > 63) || !(1..=253).contains(&total) {
            return None;
        }
    }
    Some(out)
}

/// "domain to Unicode" do WHATWG: mapeia e decodifica os rótulos `xn--`
/// válidos; erros são ignorados (rótulos inválidos ficam como estão).
#[allow(dead_code)] // usado pelos testes; ainda sem chamador na API JS
pub fn domain_to_unicode(domain: &str) -> String {
    let mapped = map_domain(domain).unwrap_or_else(|| domain.to_lowercase());
    mapped
        .split('.')
        .map(|label| {
            label
                .strip_prefix("xn--")
                .and_then(punycode_decode)
                .filter(|d| !d.is_empty())
                .unwrap_or_else(|| label.to_string())
        })
        .collect::<Vec<_>>()
        .join(".")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from_cps(cps: &[u32]) -> String {
        cps.iter().map(|&c| char::from_u32(c).unwrap()).collect()
    }

    /// Amostras da seção 7.1 da RFC 3492.
    #[test]
    fn rfc3492_samples() {
        let cases: &[(&[u32], &str)] = &[
            // (A) Árabe (egípcio).
            (
                &[
                    0x644, 0x64a, 0x647, 0x645, 0x627, 0x628, 0x62a, 0x643, 0x644, 0x645, 0x648,
                    0x634, 0x639, 0x631, 0x628, 0x64a, 0x61f,
                ],
                "egbpdaj6bu4bxfgehfvwxn",
            ),
            // (B) Chinês simplificado.
            (
                &[
                    0x4ed6, 0x4eec, 0x4e3a, 0x4ec0, 0x4e48, 0x4e0d, 0x8bf4, 0x4e2d, 0x6587,
                ],
                "ihqwcrb4cv8a8dqg056pqjye",
            ),
            // (C) Chinês tradicional.
            (
                &[
                    0x4ed6, 0x5011, 0x7232, 0x4ec0, 0x9ebd, 0x4e0d, 0x8aaa, 0x4e2d, 0x6587,
                ],
                "ihqwctvzc91f659drss3x8bo0yb",
            ),
            // (D) Tcheco.
            (
                &[
                    0x50, 0x72, 0x6f, 0x10d, 0x70, 0x72, 0x6f, 0x73, 0x74, 0x11b, 0x6e, 0x65, 0x6d,
                    0x6c, 0x75, 0x76, 0xed, 0x10d, 0x65, 0x73, 0x6b, 0x79,
                ],
                "Proprostnemluvesky-uyb24dma41a",
            ),
            // (E) Hebraico.
            (
                &[
                    0x5dc, 0x5de, 0x5d4, 0x5d4, 0x5dd, 0x5e4, 0x5e9, 0x5d5, 0x5d8, 0x5dc, 0x5d0,
                    0x5de, 0x5d3, 0x5d1, 0x5e8, 0x5d9, 0x5dd, 0x5e2, 0x5d1, 0x5e8, 0x5d9, 0x5ea,
                ],
                "4dbcagdahymbxekheh6e0a7fei0b",
            ),
            // (F) Híndi.
            (
                &[
                    0x92f, 0x939, 0x932, 0x94b, 0x917, 0x939, 0x93f, 0x928, 0x94d, 0x926, 0x940,
                    0x915, 0x94d, 0x92f, 0x94b, 0x902, 0x928, 0x939, 0x940, 0x902, 0x92c, 0x94b,
                    0x932, 0x938, 0x915, 0x924, 0x947, 0x939, 0x948, 0x902,
                ],
                "i1baa7eci9glrd9b2ae1bj0hfcgg6iyaf8o0a1dig0cd",
            ),
            // (G) Japonês.
            (
                &[
                    0x306a, 0x305c, 0x307f, 0x3093, 0x306a, 0x65e5, 0x672c, 0x8a9e, 0x3092, 0x8a71,
                    0x3057, 0x3066, 0x304f, 0x308c, 0x306a, 0x3044, 0x306e, 0x304b,
                ],
                "n8jok5ay5dzabd5bym9f0cm5685rrjetr6pdxa",
            ),
            // (H) Coreano.
            (
                &[
                    0xc138, 0xacc4, 0xc758, 0xbaa8, 0xb4e0, 0xc0ac, 0xb78c, 0xb4e4, 0xc774, 0xd55c,
                    0xad6d, 0xc5b4, 0xb97c, 0xc774, 0xd574, 0xd55c, 0xb2e4, 0xba74, 0xc5bc, 0xb9c8,
                    0xb098, 0xc88b, 0xc744, 0xae4c,
                ],
                "989aomsvi5e83db1d2a355cv1e0vak1dwrv93d5xbh15a0dt30a5jpsd879ccm6fea98c",
            ),
            // (I) Russo (a RFC marca o "D" em maiúscula; o codificador emite minúsculas).
            (
                &[
                    0x43f, 0x43e, 0x447, 0x435, 0x43c, 0x443, 0x436, 0x435, 0x43e, 0x43d, 0x438,
                    0x43d, 0x435, 0x433, 0x43e, 0x432, 0x43e, 0x440, 0x44f, 0x442, 0x43f, 0x43e,
                    0x440, 0x443, 0x441, 0x441, 0x43a, 0x438,
                ],
                "b1abfaaepdrnnbgefbadotcwatmq2g4l",
            ),
            // (J) Espanhol.
            (
                &[
                    0x50, 0x6f, 0x72, 0x71, 0x75, 0xe9, 0x6e, 0x6f, 0x70, 0x75, 0x65, 0x64, 0x65,
                    0x6e, 0x73, 0x69, 0x6d, 0x70, 0x6c, 0x65, 0x6d, 0x65, 0x6e, 0x74, 0x65, 0x68,
                    0x61, 0x62, 0x6c, 0x61, 0x72, 0x65, 0x6e, 0x45, 0x73, 0x70, 0x61, 0xf1, 0x6f,
                    0x6c,
                ],
                "PorqunopuedensimplementehablarenEspaol-fmd56a",
            ),
            // (K) Vietnamita.
            (
                &[
                    0x54, 0x1ea1, 0x69, 0x73, 0x61, 0x6f, 0x68, 0x1ecd, 0x6b, 0x68, 0xf4, 0x6e,
                    0x67, 0x74, 0x68, 0x1ec3, 0x63, 0x68, 0x1ec9, 0x6e, 0xf3, 0x69, 0x74, 0x69,
                    0x1ebf, 0x6e, 0x67, 0x56, 0x69, 0x1ec7, 0x74,
                ],
                "TisaohkhngthchnitingVit-kjcr8268qyxafd2f1b9g",
            ),
            // (L) 3年B組金八先生.
            (
                &[0x33, 0x5e74, 0x42, 0x7d44, 0x91d1, 0x516b, 0x5148, 0x751f],
                "3B-ww4c5e180e575a65lsy2b",
            ),
            // (M) 安室奈美恵-with-SUPER-MONKEYS.
            (
                &[
                    0x5b89, 0x5ba4, 0x5948, 0x7f8e, 0x6075, 0x2d, 0x77, 0x69, 0x74, 0x68, 0x2d,
                    0x53, 0x55, 0x50, 0x45, 0x52, 0x2d, 0x4d, 0x4f, 0x4e, 0x4b, 0x45, 0x59, 0x53,
                ],
                "-with-SUPER-MONKEYS-pc58ag80a8qai00g7n9n",
            ),
            // (N) Hello-Another-Way-それぞれの場所.
            (
                &[
                    0x48, 0x65, 0x6c, 0x6c, 0x6f, 0x2d, 0x41, 0x6e, 0x6f, 0x74, 0x68, 0x65, 0x72,
                    0x2d, 0x57, 0x61, 0x79, 0x2d, 0x305d, 0x308c, 0x305e, 0x308c, 0x306e, 0x5834,
                    0x6240,
                ],
                "Hello-Another-Way--fc4qua05auwb3674vfr0b",
            ),
            // (O) ひとつ屋根の下2.
            (
                &[0x3072, 0x3068, 0x3064, 0x5c4b, 0x6839, 0x306e, 0x4e0b, 0x32],
                "2-u9tlzr9756bt3uc0v",
            ),
            // (P) MajiでKoiする5秒前.
            (
                &[
                    0x4d, 0x61, 0x6a, 0x69, 0x3067, 0x4b, 0x6f, 0x69, 0x3059, 0x308b, 0x35, 0x79d2,
                    0x524d,
                ],
                "MajiKoi5-783gue6qz075azm5e",
            ),
            // (Q) パフィーdeルンバ.
            (
                &[
                    0x30d1, 0x30d5, 0x30a3, 0x30fc, 0x64, 0x65, 0x30eb, 0x30f3, 0x30d0,
                ],
                "de-jg4avhby1noc0d",
            ),
            // (R) そのスピードで.
            (
                &[0x305d, 0x306e, 0x30b9, 0x30d4, 0x30fc, 0x30c9, 0x3067],
                "d9juau41awczczp",
            ),
            // (S) Só ASCII.
            (
                &[
                    0x2d, 0x3e, 0x20, 0x24, 0x31, 0x2e, 0x30, 0x30, 0x20, 0x3c, 0x2d,
                ],
                "-> $1.00 <--",
            ),
        ];
        for (cps, puny) in cases {
            let s = from_cps(cps);
            assert_eq!(
                punycode_encode(&s).as_deref(),
                Some(*puny),
                "codificar {s:?}"
            );
            assert_eq!(
                punycode_decode(puny).as_deref(),
                Some(s.as_str()),
                "decodificar {puny:?}"
            );
        }
        // Dígitos em maiúsculas decodificam igual.
        assert_eq!(
            punycode_decode("b1abfaaepdrnnbgefbaDotcwatmq2g4l"),
            punycode_decode("b1abfaaepdrnnbgefbadotcwatmq2g4l")
        );
    }

    #[test]
    fn punycode_invalid() {
        assert_eq!(punycode_decode("ü"), None);
        assert_eq!(punycode_decode("a-!"), None);
        // Dígitos que terminam no meio de um número.
        assert_eq!(punycode_decode("99999"), None);
        // Estouro.
        assert_eq!(punycode_decode("zzzzzzzzzzzzzzzzzzzzzzz"), None);
        assert_eq!(punycode_decode(""), Some(String::new()));
    }

    #[test]
    fn to_ascii() {
        let ok: &[(&str, &str)] = &[
            ("example.com", "example.com"),
            ("EXAMPLE.com.", "example.com."),
            ("münchen.de", "xn--mnchen-3ya.de"),
            ("MÜNCHEN.DE", "xn--mnchen-3ya.de"),
            ("Bücher.example", "xn--bcher-kva.example"),
            ("例え.テスト", "xn--r8jz45g.xn--zckzah"),
            ("ＥＸＡＭＰＬＥ．com", "example.com"),
            ("a.b.c。d", "a.b.c.d"),
            ("a｡b", "a.b"),
            ("ex\u{ad}ample.com", "example.com"),
            ("faß.de", "xn--fa-hia.de"),
            ("ΣΑΣ.gr", "xn--mxa9ab.gr"),
            ("xn--mnchen-3ya.de", "xn--mnchen-3ya.de"),
            ("XN--MNCHEN-3YA.DE", "xn--mnchen-3ya.de"),
            ("☕.us", "xn--53h.us"),
            ("xn--ls8h.la", "xn--ls8h.la"),
            ("ﬁ.com", "fi.com"),
            ("a..b", "a..b"),
            // ZWJ depois de virama (CONTEXTJ).
            ("\u{915}\u{94d}\u{200d}\u{937}", "xn--11b2ezcw70k"),
            // ZWNJ entre letras árabes que ligam.
            ("\u{628}\u{200c}\u{628}", "xn--ngba799q"),
            ("\u{5d0}\u{5d1}.com", "xn--4dbc.com"),
            ("\u{5d0}1", "xn--1-zhc"),
        ];
        for (input, want) in ok {
            assert_eq!(
                domain_to_ascii(input, false).as_deref(),
                Some(*want),
                "{input:?}"
            );
        }
        let bad: &[&str] = &[
            "",
            "xn--a.com",
            "xn--.com",
            "xn--abc.com",
            "xn--zca.com\u{80}",
            "a\u{200d}b",
            "a\u{200c}b",
            "\u{627}\u{200c}\u{628}",
            "\u{301}a.com",
            "a\u{fffd}b",
            "a\u{e000}",
            "1\u{5d0}",
            "\u{5d0}a",
            "\u{5d0}.1a",
            // Recodificação diferente (não canônico): "a-" sem nada é ASCII puro.
            "xn--a-.com",
        ];
        for input in bad {
            assert_eq!(domain_to_ascii(input, false), None, "{input:?}");
        }
    }

    #[test]
    fn strict() {
        assert_eq!(domain_to_ascii("a..b", true), None);
        assert_eq!(domain_to_ascii("a.b.", true).as_deref(), Some("a.b."));
        let long = "a".repeat(64);
        assert_eq!(domain_to_ascii(&long, true), None);
        assert!(domain_to_ascii(&long, false).is_some());
    }

    #[test]
    fn to_unicode() {
        assert_eq!(domain_to_unicode("xn--mnchen-3ya.de"), "münchen.de");
        assert_eq!(domain_to_unicode("xn--r8jz45g.xn--zckzah"), "例え.テスト");
        assert_eq!(domain_to_unicode("EXAMPLE.com"), "example.com");
        assert_eq!(domain_to_unicode("xn--!!.com"), "xn--!!.com");
    }
}
