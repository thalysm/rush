//! Parser de URL do WHATWG (o `URL` dos navegadores), sem dependências.
//!
//! Segue o "basic URL parser" da especificação: esquemas especiais (`http`,
//! `https`, `ws`, `wss`, `ftp`, `file`), barras invertidas equivalentes a
//! barras nesses esquemas, hosts IPv4 (inclusive formas hexa/octal) e IPv6
//! (serializados comprimidos), porta padrão omitida, segmentos `.` e `..`,
//! caminhos opacos (`mailto:`, `data:`, `javascript:`) e os conjuntos de
//! codificação por cento de cada componente.
//!
//! Domínios de esquemas especiais passam pelo "domain to ASCII" (UTS #46 e
//! Punycode, no módulo `idna`): `münchen.de` vira `xn--mnchen-3ya.de`.

use std::fmt::Write;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Path {
    /// Caminho de esquema não especial sem barra (`mailto:a@b`).
    Opaque(String),
    /// Segmentos (sem as barras).
    List(Vec<String>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Url {
    /// Sem o `:` final, em minúsculas.
    pub scheme: String,
    pub username: String,
    pub password: String,
    /// Host serializado (IPv6 entre colchetes). `None` = sem autoridade.
    pub host: Option<String>,
    pub port: Option<u16>,
    pub path: Path,
    pub query: Option<String>,
    pub fragment: Option<String>,
}

pub fn default_port(scheme: &str) -> Option<u16> {
    match scheme {
        "http" | "ws" => Some(80),
        "https" | "wss" => Some(443),
        "ftp" => Some(21),
        _ => None,
    }
}

pub fn is_special(scheme: &str) -> bool {
    matches!(scheme, "http" | "https" | "ws" | "wss" | "ftp" | "file")
}

// ------------------------------------------------- codificação por cento

fn c0(c: u8) -> bool {
    !(0x20..=0x7e).contains(&c)
}

fn fragment_set(c: u8) -> bool {
    c0(c) || matches!(c, b' ' | b'"' | b'<' | b'>' | b'`')
}

fn query_set(c: u8) -> bool {
    c0(c) || matches!(c, b' ' | b'"' | b'#' | b'<' | b'>')
}

fn special_query_set(c: u8) -> bool {
    query_set(c) || c == b'\''
}

fn path_set(c: u8) -> bool {
    query_set(c) || matches!(c, b'?' | b'`' | b'{' | b'}' | b'^')
}

fn userinfo_set(c: u8) -> bool {
    path_set(c)
        || matches!(
            c,
            b'/' | b':' | b';' | b'=' | b'@' | b'[' | b'\\' | b']' | b'|'
        )
}

fn encode_into(s: &str, set: fn(u8) -> bool, out: &mut String) {
    for &b in s.as_bytes() {
        if set(b) {
            let _ = write!(out, "%{b:02X}");
        } else {
            out.push(b as char);
        }
    }
}

fn encode(s: &str, set: fn(u8) -> bool) -> String {
    let mut out = String::with_capacity(s.len());
    encode_into(s, set, &mut out);
    out
}

/// Decodifica `%XX` (bytes inválidos em UTF-8 viram U+FFFD).
pub fn percent_decode(s: &str) -> String {
    String::from_utf8_lossy(&percent_decode_bytes(s.as_bytes())).into_owned()
}

pub fn percent_decode_bytes(b: &[u8]) -> Vec<u8> {
    let hex = |c: u8| (c as char).to_digit(16);
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

/// Serializador `application/x-www-form-urlencoded` (URLSearchParams).
pub fn form_encode(s: &str) -> String {
    form_encode_bytes(s.as_bytes())
}

/// [`form_encode`] de um texto já na codificação do formulário.
pub fn form_encode_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        match b {
            b' ' => out.push('+'),
            b'*' | b'-' | b'.' | b'_' => out.push(b as char),
            c if c.is_ascii_alphanumeric() => out.push(c as char),
            c => {
                let _ = write!(out, "%{c:02X}");
            }
        }
    }
    out
}

/// Decodificador de `application/x-www-form-urlencoded` (`+` = espaço).
pub fn form_decode(s: &str) -> String {
    let b: Vec<u8> = s
        .bytes()
        .map(|c| if c == b'+' { b' ' } else { c })
        .collect();
    String::from_utf8_lossy(&percent_decode_bytes(&b)).into_owned()
}

/// Pares nome/valor de uma query (`a=1&b=2`).
pub fn parse_form(q: &str) -> Vec<(String, String)> {
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| match p.split_once('=') {
            Some((k, v)) => (form_decode(k), form_decode(v)),
            None => (form_decode(p), String::new()),
        })
        .collect()
}

// ------------------------------------------------------------------ hosts

fn parse_ipv4_number(s: &str) -> Option<u64> {
    if s.is_empty() {
        return None;
    }
    let (digits, radix) = if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        (h, 16)
    } else if s.len() > 1 && s.starts_with('0') {
        (&s[1..], 8)
    } else {
        (s, 10)
    };
    if digits.is_empty() {
        return Some(0);
    }
    u64::from_str_radix(digits, radix).ok()
}

fn ends_in_number(host: &str) -> bool {
    let mut parts: Vec<&str> = host.split('.').collect();
    if parts.last() == Some(&"") {
        if parts.len() == 1 {
            return false;
        }
        parts.pop();
    }
    let last = parts.last().copied().unwrap_or("");
    if !last.is_empty() && last.bytes().all(|c| c.is_ascii_digit()) {
        return true;
    }
    parse_ipv4_number(last).is_some() && (last.starts_with("0x") || last.starts_with("0X"))
}

fn parse_ipv4(host: &str) -> Option<String> {
    let mut parts: Vec<&str> = host.split('.').collect();
    if parts.last() == Some(&"") && parts.len() > 1 {
        parts.pop();
    }
    if parts.len() > 4 {
        return None;
    }
    let nums: Vec<u64> = parts
        .iter()
        .map(|p| parse_ipv4_number(p))
        .collect::<Option<_>>()?;
    let (last, init) = nums.split_last()?;
    if init.iter().any(|&n| n > 255) || *last >= 256u64.pow(5 - nums.len() as u32) {
        return None;
    }
    let mut v = *last;
    for (i, &n) in init.iter().enumerate() {
        v += n * 256u64.pow(3 - i as u32);
    }
    Some(format!(
        "{}.{}.{}.{}",
        (v >> 24) & 255,
        (v >> 16) & 255,
        (v >> 8) & 255,
        v & 255
    ))
}

fn parse_ipv6(s: &str) -> Option<[u16; 8]> {
    let mut addr = [0u16; 8];
    let b = s.as_bytes();
    let mut piece = 0usize;
    let mut compress: Option<usize> = None;
    let mut i = 0;
    if b.first() == Some(&b':') {
        if b.get(1) != Some(&b':') {
            return None;
        }
        i = 2;
        piece = 1;
        compress = Some(1);
    }
    while i < b.len() {
        if piece == 8 {
            return None;
        }
        if b[i] == b':' {
            if compress.is_some() {
                return None;
            }
            i += 1;
            piece += 1;
            compress = Some(piece);
            continue;
        }
        let mut value = 0u32;
        let mut len = 0;
        while len < 4 && i < b.len() && b[i].is_ascii_hexdigit() {
            value = value * 16 + (b[i] as char).to_digit(16)?;
            i += 1;
            len += 1;
        }
        if i < b.len() && b[i] == b'.' {
            // IPv4 embutido.
            if len == 0 || piece > 6 {
                return None;
            }
            i -= len;
            let mut seen = 0;
            while i < b.len() {
                let mut v4: Option<u32> = None;
                if seen > 0 {
                    if b[i] == b'.' && seen < 4 {
                        i += 1;
                    } else {
                        return None;
                    }
                }
                if i >= b.len() || !b[i].is_ascii_digit() {
                    return None;
                }
                while i < b.len() && b[i].is_ascii_digit() {
                    let d = (b[i] - b'0') as u32;
                    v4 = match v4 {
                        None => Some(d),
                        Some(0) => return None,
                        Some(x) => Some(x * 10 + d),
                    };
                    if v4? > 255 {
                        return None;
                    }
                    i += 1;
                }
                addr[piece] = addr[piece] * 0x100 + v4? as u16;
                seen += 1;
                if seen == 2 || seen == 4 {
                    piece += 1;
                }
            }
            if seen != 4 {
                return None;
            }
            break;
        }
        if i < b.len() && b[i] == b':' {
            i += 1;
            if i >= b.len() {
                return None;
            }
        } else if i < b.len() {
            return None;
        }
        addr[piece] = value as u16;
        piece += 1;
    }
    if let Some(c) = compress {
        let mut swaps = piece - c;
        piece = 7;
        while piece != 0 && swaps > 0 {
            addr.swap(piece, c + swaps - 1);
            piece -= 1;
            swaps -= 1;
        }
    } else if piece != 8 {
        return None;
    }
    Some(addr)
}

fn serialize_ipv6(a: &[u16; 8]) -> String {
    // Maior sequência de zeros (de pelo menos 2) vira "::".
    let (mut best, mut best_len) = (None, 1);
    let mut i = 0;
    while i < 8 {
        if a[i] == 0 {
            let start = i;
            while i < 8 && a[i] == 0 {
                i += 1;
            }
            if i - start > best_len {
                best = Some(start);
                best_len = i - start;
            }
        } else {
            i += 1;
        }
    }
    let mut out = String::from("[");
    let mut i = 0;
    let mut ignore0 = false;
    while i < 8 {
        if ignore0 && a[i] == 0 {
            i += 1;
            continue;
        }
        ignore0 = false;
        if best == Some(i) {
            out.push_str(if i == 0 { "::" } else { ":" });
            ignore0 = true;
            i += 1;
            continue;
        }
        let _ = write!(out, "{:x}", a[i]);
        if i != 7 {
            out.push(':');
        }
        i += 1;
    }
    out.push(']');
    out
}

fn parse_host(input: &str, special: bool) -> Option<String> {
    if let Some(inner) = input.strip_prefix('[') {
        let inner = inner.strip_suffix(']')?;
        return parse_ipv6(inner).map(|a| serialize_ipv6(&a));
    }
    if !special {
        // Host opaco.
        if input.bytes().any(|c| {
            matches!(
                c,
                0 | b'\t'
                    | b'\n'
                    | b'\r'
                    | b' '
                    | b'#'
                    | b'/'
                    | b':'
                    | b'<'
                    | b'>'
                    | b'?'
                    | b'@'
                    | b'['
                    | b'\\'
                    | b']'
                    | b'^'
                    | b'|'
            )
        }) {
            return None;
        }
        return Some(encode(input, c0));
    }
    // Host de esquema especial: decodifica por cento (UTF-8 sem BOM),
    // "domain to ASCII" (UTS #46 + Punycode), proibidos e, por fim, IPv4.
    let domain = crate::idna::domain_to_ascii(&percent_decode(input), false)?;
    if domain.chars().any(|c| {
        matches!(
            c,
            '\0' | '\t'
                | '\n'
                | '\r'
                | ' '
                | '#'
                | '%'
                | '/'
                | ':'
                | '<'
                | '>'
                | '?'
                | '@'
                | '['
                | '\\'
                | ']'
                | '^'
                | '|'
        ) || (c as u32) < 0x20
            || c == '\u{7f}'
    }) {
        return None;
    }
    if ends_in_number(&domain) {
        return parse_ipv4(&domain);
    }
    Some(domain)
}

// ----------------------------------------------------------------- parser

fn is_windows_drive(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 2 && b[0].is_ascii_alphabetic() && matches!(b[1], b':' | b'|')
}

fn starts_with_windows_drive(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 2
        && is_windows_drive(&s[..2])
        && (b.len() == 2 || matches!(b[2], b'/' | b'\\' | b'?' | b'#'))
}

fn is_single_dot(s: &str) -> bool {
    s == "." || s.eq_ignore_ascii_case("%2e")
}

fn is_double_dot(s: &str) -> bool {
    matches!(
        s.to_ascii_lowercase().as_str(),
        ".." | ".%2e" | "%2e." | "%2e%2e"
    )
}

impl Url {
    pub fn parse(input: &str) -> Option<Url> {
        Url::parse_with(input, None)
    }

    pub fn join(&self, input: &str) -> Option<Url> {
        Url::parse_with(input, Some(self))
    }

    pub fn parse_with(input: &str, base: Option<&Url>) -> Option<Url> {
        let trimmed = input.trim_matches(|c: char| c <= ' ');
        let cleaned: String = trimmed
            .chars()
            .filter(|&c| !matches!(c, '\t' | '\n' | '\r'))
            .collect();
        let s = cleaned.as_str();

        // Esquema.
        let mut scheme_end = None;
        if s.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
            for (i, c) in s.char_indices() {
                if c == ':' {
                    scheme_end = Some(i);
                    break;
                }
                if !(c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) {
                    break;
                }
            }
        }
        match scheme_end {
            Some(e) => {
                let scheme = s[..e].to_ascii_lowercase();
                let rest = &s[e + 1..];
                Url::after_scheme(scheme, rest, base)
            }
            None => {
                let base = base?;
                if let Path::Opaque(_) = base.path {
                    let frag = s.strip_prefix('#')?;
                    let mut u = base.clone();
                    u.fragment = Some(encode(frag, fragment_set));
                    return Some(u);
                }
                Url::relative(base.scheme.clone(), s, base)
            }
        }
    }

    fn empty(scheme: String) -> Url {
        Url {
            scheme,
            username: String::new(),
            password: String::new(),
            host: None,
            port: None,
            path: Path::List(Vec::new()),
            query: None,
            fragment: None,
        }
    }

    fn after_scheme(scheme: String, rest: &str, base: Option<&Url>) -> Option<Url> {
        let special = is_special(&scheme);
        let slash = |c: char| c == '/' || (special && c == '\\');
        if scheme == "file" {
            return Url::file(rest, base.filter(|b| b.scheme == "file"));
        }
        if special {
            let starts2 = rest.chars().take(2).filter(|&c| slash(c)).count() == 2;
            if let Some(b) = base {
                if b.scheme == scheme && !rest.starts_with(slash) {
                    return Url::relative(scheme, rest, b);
                }
            }
            // "http:exemplo.com" e "http:/exemplo.com" também viram autoridade.
            let r = rest.trim_start_matches(slash);
            let _ = starts2;
            return Url::authority(Url::empty(scheme), r);
        }
        if let Some(r) = rest.strip_prefix("//") {
            return Url::authority(Url::empty(scheme), r);
        }
        if rest.starts_with('/') {
            let mut u = Url::empty(scheme);
            u.parse_path_query_fragment(rest, false);
            return Some(u);
        }
        // Caminho opaco.
        let mut u = Url::empty(scheme);
        let end = rest.find(['?', '#']).unwrap_or(rest.len());
        u.path = Path::Opaque(encode(&rest[..end], c0));
        u.query_fragment(&rest[end..]);
        Some(u)
    }

    /// Estado "relative": `s` resolvido contra `base` (mesmo esquema).
    fn relative(scheme: String, s: &str, base: &Url) -> Option<Url> {
        if scheme == "file" {
            return Url::file(s, Some(base));
        }
        let special = is_special(&scheme);
        let slash = |c: char| c == '/' || (special && c == '\\');
        let mut chars = s.chars();
        let c0 = chars.next();
        let c1 = chars.next();
        let mut u = Url::empty(scheme);
        match c0 {
            Some(a) if slash(a) && c1.is_some_and(slash) => {
                return Url::authority(u, &s[2..]);
            }
            Some(a) if slash(a) => {
                u.copy_authority(base);
                u.parse_path_query_fragment(s, false);
            }
            None => {
                u.copy_authority(base);
                u.path = base.path.clone();
                u.query = base.query.clone();
            }
            Some('?') => {
                u.copy_authority(base);
                u.path = base.path.clone();
                u.query_fragment(s);
            }
            Some('#') => {
                u.copy_authority(base);
                u.path = base.path.clone();
                u.query = base.query.clone();
                u.query_fragment(s);
            }
            Some(_) => {
                u.copy_authority(base);
                let mut segs = match &base.path {
                    Path::List(v) => v.clone(),
                    Path::Opaque(_) => Vec::new(),
                };
                segs.pop();
                u.path = Path::List(segs);
                u.parse_path_query_fragment(s, true);
            }
        }
        Some(u)
    }

    fn copy_authority(&mut self, base: &Url) {
        self.username = base.username.clone();
        self.password = base.password.clone();
        self.host = base.host.clone();
        self.port = base.port;
    }

    /// Autoridade (`user:pass@host:port`) seguida de caminho.
    fn authority(mut u: Url, s: &str) -> Option<Url> {
        let special = is_special(&u.scheme);
        let end = s
            .find(|c: char| c == '/' || c == '?' || c == '#' || (special && c == '\\'))
            .unwrap_or(s.len());
        let auth = &s[..end];
        let rest = &s[end..];
        let host_port = match auth.rfind('@') {
            Some(at) => {
                let info = &auth[..at];
                let (user, pass) = info.split_once(':').unwrap_or((info, ""));
                u.username = encode(user, userinfo_set);
                u.password = encode(pass, userinfo_set);
                &auth[at + 1..]
            }
            None => auth,
        };
        // Porta: o último ':' fora de colchetes.
        let (host, port) = match host_port.rfind(':') {
            Some(i) if !host_port[i..].contains(']') => {
                (&host_port[..i], Some(&host_port[i + 1..]))
            }
            _ => (host_port, None),
        };
        if host.is_empty() {
            if special || port.is_some() || !u.username.is_empty() {
                return None;
            }
            u.host = Some(String::new());
        } else {
            u.host = Some(parse_host(host, special)?);
        }
        if let Some(p) = port {
            if !p.is_empty() {
                if !p.bytes().all(|c| c.is_ascii_digit()) {
                    return None;
                }
                let n: u32 = p.parse().ok().filter(|&n| n <= 65535)?;
                let n = n as u16;
                u.port = (default_port(&u.scheme) != Some(n)).then_some(n);
            }
        }
        u.parse_path_query_fragment(rest, false);
        Some(u)
    }

    fn file(s: &str, base: Option<&Url>) -> Option<Url> {
        let mut u = Url::empty("file".into());
        u.host = Some(String::new());
        let slash = |c: char| c == '/' || c == '\\';
        let mut it = s.chars();
        let (a, b) = (it.next(), it.next());
        if a.is_some_and(slash) && b.is_some_and(slash) {
            // file://host/caminho
            let r = &s[2..];
            let end = r.find(['/', '\\', '?', '#']).unwrap_or(r.len());
            let host = &r[..end];
            if is_windows_drive(host) {
                u.parse_path_query_fragment(r, false);
            } else {
                if !host.is_empty() {
                    let h = parse_host(host, true)?;
                    u.host = Some(if h == "localhost" { String::new() } else { h });
                }
                u.parse_path_query_fragment(&r[end..], false);
            }
            return Some(u);
        }
        match (base, a) {
            (Some(b), Some(c)) if !slash(c) && c != '?' && c != '#' => {
                u.host = b.host.clone();
                if !starts_with_windows_drive(s) {
                    if let Path::List(v) = &b.path {
                        let mut v = v.clone();
                        v.pop();
                        u.path = Path::List(v);
                    }
                }
                u.parse_path_query_fragment(s, true);
            }
            (Some(b), None) => {
                u.host = b.host.clone();
                u.path = b.path.clone();
                u.query = b.query.clone();
            }
            (Some(b), Some('?' | '#')) => {
                u.host = b.host.clone();
                u.path = b.path.clone();
                if s.starts_with('#') {
                    u.query = b.query.clone();
                }
                u.query_fragment(s);
            }
            _ => u.parse_path_query_fragment(s, false),
        }
        Some(u)
    }

    /// Lê caminho, query e fragmento. Com `relative`, os segmentos são
    /// acrescentados ao caminho atual.
    fn parse_path_query_fragment(&mut self, s: &str, relative: bool) {
        let special = is_special(&self.scheme);
        let end = s.find(['?', '#']).unwrap_or(s.len());
        let path = &s[..end];
        let mut segs = match (&self.path, relative) {
            (Path::List(v), true) => v.clone(),
            _ => Vec::new(),
        };
        let body = if special {
            path.strip_prefix(['/', '\\']).unwrap_or(path)
        } else {
            path.strip_prefix('/').unwrap_or(path)
        };
        if !path.is_empty() || special {
            let parts: Vec<&str> = if special {
                body.split(['/', '\\']).collect()
            } else {
                body.split('/').collect()
            };
            let n = parts.len();
            for (i, seg) in parts.into_iter().enumerate() {
                let last = i + 1 == n;
                if is_double_dot(seg) {
                    if !(self.scheme == "file"
                        && segs.len() == 1
                        && is_windows_drive(segs[0].as_str()))
                    {
                        segs.pop();
                    }
                    if last {
                        segs.push(String::new());
                    }
                } else if is_single_dot(seg) {
                    if last {
                        segs.push(String::new());
                    }
                } else {
                    let mut seg = encode(seg, path_set);
                    if self.scheme == "file" && segs.is_empty() && is_windows_drive(&seg) {
                        seg.replace_range(1..2, ":");
                    }
                    segs.push(seg);
                }
            }
        }
        self.path = Path::List(segs);
        self.query = None;
        self.fragment = None;
        self.query_fragment(&s[end..]);
    }

    fn query_fragment(&mut self, s: &str) {
        let (q, f) = match s.find('#') {
            Some(i) => (&s[..i], Some(&s[i + 1..])),
            None => (s, None),
        };
        if let Some(q) = q.strip_prefix('?') {
            let set = if is_special(&self.scheme) {
                special_query_set
            } else {
                query_set
            };
            self.query = Some(encode(q, set));
        }
        if let Some(f) = f {
            self.fragment = Some(encode(f, fragment_set));
        }
    }

    // ------------------------------------------------------- serialização

    pub fn href(&self) -> String {
        let mut out = String::with_capacity(64);
        out.push_str(&self.scheme);
        out.push(':');
        if let Some(h) = &self.host {
            out.push_str("//");
            if !self.username.is_empty() || !self.password.is_empty() {
                out.push_str(&self.username);
                if !self.password.is_empty() {
                    out.push(':');
                    out.push_str(&self.password);
                }
                out.push('@');
            }
            out.push_str(h);
            if let Some(p) = self.port {
                let _ = write!(out, ":{p}");
            }
        } else if let Path::List(v) = &self.path {
            if v.len() > 1 && v[0].is_empty() {
                out.push_str("/.");
            }
        }
        out.push_str(&self.pathname());
        if let Some(q) = &self.query {
            out.push('?');
            out.push_str(q);
        }
        if let Some(f) = &self.fragment {
            out.push('#');
            out.push_str(f);
        }
        out
    }

    pub fn pathname(&self) -> String {
        match &self.path {
            Path::Opaque(p) => p.clone(),
            Path::List(v) => {
                let mut s = String::new();
                for seg in v {
                    s.push('/');
                    s.push_str(seg);
                }
                s
            }
        }
    }

    pub fn origin(&self) -> String {
        match self.scheme.as_str() {
            "http" | "https" | "ws" | "wss" | "ftp" => {
                let mut s = format!("{}://{}", self.scheme, self.host.as_deref().unwrap_or(""));
                if let Some(p) = self.port {
                    let _ = write!(s, ":{p}");
                }
                s
            }
            "blob" => match &self.path {
                Path::Opaque(p) => Url::parse(p)
                    .filter(|u| u.scheme == "http" || u.scheme == "https")
                    .map_or_else(|| "null".into(), |u| u.origin()),
                _ => "null".into(),
            },
            _ => "null".into(),
        }
    }

    pub fn protocol(&self) -> String {
        format!("{}:", self.scheme)
    }

    pub fn hostname(&self) -> String {
        self.host.clone().unwrap_or_default()
    }

    pub fn host_port(&self) -> String {
        match (&self.host, self.port) {
            (Some(h), Some(p)) => format!("{h}:{p}"),
            (Some(h), None) => h.clone(),
            _ => String::new(),
        }
    }

    pub fn port_str(&self) -> String {
        self.port.map(|p| p.to_string()).unwrap_or_default()
    }

    pub fn search(&self) -> String {
        match &self.query {
            Some(q) if !q.is_empty() => format!("?{q}"),
            _ => String::new(),
        }
    }

    pub fn hash(&self) -> String {
        match &self.fragment {
            Some(f) if !f.is_empty() => format!("#{f}"),
            _ => String::new(),
        }
    }

    // ------------------------------------------------------------ setters

    /// Aplica um setter do `URL` (`href`, `pathname`...). Devolve `false`
    /// se o valor for inválido (nesse caso nada muda, como no navegador).
    pub fn set(&mut self, part: &str, value: &str) -> bool {
        match part {
            "href" => match Url::parse(value) {
                Some(u) => {
                    *self = u;
                    true
                }
                None => false,
            },
            "protocol" => {
                let v = value.trim_end_matches(':').to_ascii_lowercase();
                let v = v.split(':').next().unwrap_or("").to_string();
                if v.is_empty()
                    || !v.starts_with(|c: char| c.is_ascii_alphabetic())
                    || is_special(&v) != is_special(&self.scheme)
                {
                    return false;
                }
                self.scheme = v;
                if self.port == default_port(&self.scheme) {
                    self.port = None;
                }
                true
            }
            "username" => {
                if self.host.as_deref().map_or(true, str::is_empty) {
                    return false;
                }
                self.username = encode(value, userinfo_set);
                true
            }
            "password" => {
                if self.host.as_deref().map_or(true, str::is_empty) {
                    return false;
                }
                self.password = encode(value, userinfo_set);
                true
            }
            "host" | "hostname" => {
                if matches!(self.path, Path::Opaque(_)) {
                    return false;
                }
                let special = is_special(&self.scheme);
                let end = value
                    .find(|c: char| c == '/' || c == '?' || c == '#' || (special && c == '\\'))
                    .unwrap_or(value.len());
                let v = &value[..end];
                let (h, p) = match v.rfind(':') {
                    Some(i) if part == "host" && !v[i..].contains(']') => {
                        (&v[..i], Some(&v[i + 1..]))
                    }
                    _ => (v, None),
                };
                if h.is_empty() && special {
                    return false;
                }
                let Some(host) = parse_host(h, special) else {
                    return false;
                };
                self.host = Some(host);
                if let Some(p) = p {
                    self.set("port", p);
                }
                true
            }
            "port" => {
                if self.host.as_deref().map_or(true, str::is_empty) || self.scheme == "file" {
                    return false;
                }
                let digits: String = value.chars().take_while(|c| c.is_ascii_digit()).collect();
                if digits.is_empty() {
                    if value.is_empty() {
                        self.port = None;
                        return true;
                    }
                    return false;
                }
                match digits.parse::<u32>() {
                    Ok(n) if n <= 65535 => {
                        let n = n as u16;
                        self.port = (default_port(&self.scheme) != Some(n)).then_some(n);
                        true
                    }
                    _ => false,
                }
            }
            "pathname" => {
                if matches!(self.path, Path::Opaque(_)) {
                    return false;
                }
                let special = is_special(&self.scheme);
                // `?` e `#` no valor são codificados, não separadores.
                let v = value.replace('?', "%3F").replace('#', "%23");
                let v = if special || v.starts_with('/') {
                    v
                } else {
                    format!("/{v}")
                };
                let (q, f) = (self.query.take(), self.fragment.take());
                self.path = Path::List(Vec::new());
                self.parse_path_query_fragment(&v, false);
                self.query = q;
                self.fragment = f;
                true
            }
            "search" => {
                let v = value.strip_prefix('?').unwrap_or(value);
                if v.is_empty() {
                    self.query = None;
                } else {
                    let set = if is_special(&self.scheme) {
                        special_query_set
                    } else {
                        query_set
                    };
                    self.query = Some(encode(v, set));
                }
                true
            }
            "hash" => {
                let v = value.strip_prefix('#').unwrap_or(value);
                self.fragment = if v.is_empty() {
                    None
                } else {
                    Some(encode(v, fragment_set))
                };
                true
            }
            _ => false,
        }
    }

    /// Componente pelo nome do getter do `URL`.
    pub fn get(&self, part: &str) -> String {
        match part {
            "href" => self.href(),
            "origin" => self.origin(),
            "protocol" => self.protocol(),
            "username" => self.username.clone(),
            "password" => self.password.clone(),
            "host" => self.host_port(),
            "hostname" => self.hostname(),
            "port" => self.port_str(),
            "pathname" => self.pathname(),
            "search" => self.search(),
            "hash" => self.hash(),
            _ => String::new(),
        }
    }
}

/// Resolve `href` contra `base` e serializa (`None` se inválido).
pub fn resolve(base: &str, href: &str) -> Option<String> {
    let b = Url::parse(base);
    Url::parse_with(href, b.as_ref()).map(|u| u.href())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(base: &str, input: &str) -> Option<String> {
        let b = Url::parse(base).expect("base válida");
        b.join(input).map(|u| u.href())
    }

    /// Casos tirados de `urltestdata.json` do WPT.
    #[test]
    fn wpt_relative() {
        let base = "http://example.org/foo/bar";
        let cases: &[(&str, Option<&str>)] = &[
            ("http://example.com/", Some("http://example.com/")),
            (
                "  \t http://example.com/a?b#c  ",
                Some("http://example.com/a?b#c"),
            ),
            ("", Some("http://example.org/foo/bar")),
            ("#", Some("http://example.org/foo/bar#")),
            ("?x", Some("http://example.org/foo/bar?x")),
            ("baz", Some("http://example.org/foo/baz")),
            ("../baz", Some("http://example.org/baz")),
            ("./", Some("http://example.org/foo/")),
            ("/a/./b/../c", Some("http://example.org/a/c")),
            ("//foo.com/x", Some("http://foo.com/x")),
            ("\\\\server\\file", Some("http://server/file")),
            ("http:foo.com", Some("http://example.org/foo/foo.com")),
            (
                "http://f:21/ b ? d # e ",
                Some("http://f:21/%20b%20?%20d%20#%20e"),
            ),
            ("http://f:00000000000000/c", Some("http://f:0/c")),
            ("http://f:b/c", None),
            ("http://f:999999/c", None),
            ("http://example.com:80/", Some("http://example.com/")),
            ("https://example.com:443/x", Some("https://example.com/x")),
            ("HTTP://EXAMPLE.COM/A", Some("http://example.com/A")),
            ("http://[1:0::]", Some("http://[1::]/")),
            ("http://[::127.0.0.1]", Some("http://[::7f00:1]/")),
            ("http://192.0x00A80001", Some("http://192.168.0.1/")),
            ("http://0x7f.1", Some("http://127.0.0.1/")),
            (
                "http://user:pass@foo:21/bar;par?b#c",
                Some("http://user:pass@foo:21/bar;par?b#c"),
            ),
            ("http://foo/a/%2e%2E/x", Some("http://foo/x")),
            ("http://foo/abc%2e%2E/x", Some("http://foo/abc%2e%2E/x")),
            ("http://a/b/c/%2E%2e", Some("http://a/b/")),
            ("mailto:a@b.com?subject=x", Some("mailto:a@b.com?subject=x")),
            ("javascript:void(0)", Some("javascript:void(0)")),
            ("data:text/plain,oi mundo", Some("data:text/plain,oi mundo")),
            ("foo://host/a/../b", Some("foo://host/b")),
            ("http://exa mple.com/", None),
            ("http://a<b/", None),
            ("http://ex%41mple.com/", Some("http://example.com/")),
            ("/ç?é#ü", Some("http://example.org/%C3%A7?%C3%A9#%C3%BC")),
            (
                "http://example.com/foo?'x'",
                Some("http://example.com/foo?%27x%27"),
            ),
        ];
        for (input, want) in cases {
            assert_eq!(r(base, input).as_deref(), *want, "entrada {input:?}");
        }
    }

    #[test]
    fn no_base_and_file() {
        assert!(Url::parse("/relativo").is_none());
        assert_eq!(
            Url::parse("file:///C:/x/y.html").unwrap().href(),
            "file:///C:/x/y.html"
        );
        assert_eq!(
            Url::parse("file:c:\\foo\\bar.html").unwrap().href(),
            "file:///c:/foo/bar.html"
        );
        assert_eq!(r("file:///C:/a/b", "../c").as_deref(), Some("file:///C:/c"));
        assert_eq!(
            Url::parse("non-spec:/.//p").unwrap().href(),
            "non-spec:/.//p"
        );
    }

    #[test]
    fn components_and_setters() {
        let mut u = Url::parse("https://user:pw@sub.example.com:8080/p/a.html?q=1#frag").unwrap();
        assert_eq!(u.origin(), "https://sub.example.com:8080");
        assert_eq!(u.host_port(), "sub.example.com:8080");
        assert_eq!(u.hostname(), "sub.example.com");
        assert_eq!(u.pathname(), "/p/a.html");
        assert_eq!(u.search(), "?q=1");
        assert_eq!(u.hash(), "#frag");
        assert!(u.set("pathname", "/x y"));
        assert!(u.set("search", "a=b"));
        assert!(u.set("hash", ""));
        assert!(u.set("port", "443"));
        assert_eq!(u.href(), "https://user:pw@sub.example.com/x%20y?a=b");
        assert!(!u.set("protocol", "mailto"));
        assert!(u.set("protocol", "http:"));
        assert!(u.set("host", "outro.com:81"));
        assert_eq!(u.href(), "http://user:pw@outro.com:81/x%20y?a=b");
    }

    /// Hosts internacionalizados (IDNA), casos no espírito do WPT.
    #[test]
    fn idna_hosts() {
        let host = |s: &str| Url::parse(s).map(|u| u.hostname());
        let cases: &[(&str, Option<&str>)] = &[
            ("http://münchen.de/", Some("xn--mnchen-3ya.de")),
            ("http://Bücher.example/", Some("xn--bcher-kva.example")),
            ("http://例え.テスト/", Some("xn--r8jz45g.xn--zckzah")),
            ("http://ＥＸＡＭＰＬＥ．com/", Some("example.com")),
            ("http://a.b.c。d/", Some("a.b.c.d")),
            ("http://ex\u{ad}ample.com/", Some("example.com")),
            ("http://faß.de/", Some("xn--fa-hia.de")),
            ("http://XN--MNCHEN-3YA.de/", Some("xn--mnchen-3ya.de")),
            ("http://m%C3%BCnchen.de/", Some("xn--mnchen-3ya.de")),
            ("https://☕.us/x", Some("xn--53h.us")),
            ("http://xn--a.com/", None),
            ("http://xn--/", None),
            ("http://a\u{200d}b.com/", None),
            ("http://%C3%28.com/", None),
            // U+3000 vira espaço, proibido em host.
            ("http://a\u{3000}b.com/", None),
            // Largura total que vira número: IPv4.
            ("http://１２７.０.０.１/", Some("127.0.0.1")),
            // Esquema não especial: host opaco, sem IDNA.
            ("foo://münchen.de/", Some("m%C3%BCnchen.de")),
        ];
        for (input, want) in cases {
            assert_eq!(host(input).as_deref(), *want, "entrada {input:?}");
        }
        assert_eq!(
            Url::parse("http://münchen.de/ä?ö#ü").unwrap().href(),
            "http://xn--mnchen-3ya.de/%C3%A4?%C3%B6#%C3%BC"
        );
        let mut u = Url::parse("http://a.com/").unwrap();
        assert!(u.set("hostname", "bücher.example"));
        assert_eq!(u.hostname(), "xn--bcher-kva.example");
        assert!(!u.set("hostname", "xn--a"));
        assert_eq!(
            crate::idna::domain_to_unicode("xn--mnchen-3ya.de"),
            "münchen.de"
        );
    }

    #[test]
    fn form_urlencoded() {
        assert_eq!(form_encode("a b&c=d/é*"), "a+b%26c%3Dd%2F%C3%A9*");
        assert_eq!(form_decode("a+b%26c"), "a b&c");
        assert_eq!(
            parse_form("x=1&y=&z&=w"),
            vec![
                ("x".into(), "1".into()),
                ("y".into(), "".into()),
                ("z".into(), "".into()),
                ("".into(), "w".into())
            ]
        );
    }
}
