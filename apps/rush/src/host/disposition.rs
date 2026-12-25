//! `Content-Disposition` de uma resposta (RFC 6266): é download? com que nome?

/// `None`: a resposta é para mostrar. `Some(nome)`: é para baixar, com o nome
/// que o servidor deu, se deu.
pub fn attachment(value: &str) -> Option<Option<String>> {
    let (kind, mut rest) = value.split_once(';').unwrap_or((value, ""));
    let kind = kind.trim();
    // Sem tipo (`filename=x`, `; filename=x`) ou `inline`: mostrar. Um tipo
    // desconhecido conta como `attachment` (RFC 6266 § 4.2).
    if kind.is_empty() || kind.contains('=') || kind.eq_ignore_ascii_case("inline") {
        return None;
    }
    let (mut plain, mut extended) = (None, None);
    while let Some((name, value, tail)) = parameter(rest) {
        if name.eq_ignore_ascii_case("filename*") {
            extended = extended.or_else(|| decode_extended(&value));
        } else if name.eq_ignore_ascii_case("filename") {
            plain = plain.or(Some(value));
        }
        rest = tail;
    }
    // Servidores mandam `%C3%A9` também no parâmetro comum; os navegadores
    // decodificam quando dá um texto válido.
    let plain = plain.map(|v| match String::from_utf8(percent(&v)) {
        Ok(s) => s,
        Err(_) => v,
    });
    Some(extended.or(plain).filter(|n| !n.trim().is_empty()))
}

/// Próximo `nome=valor` e o que vem depois dele. O valor entre aspas pode ter
/// `;` dentro e aspas com barra na frente.
fn parameter(s: &str) -> Option<(&str, String, &str)> {
    let mut s = s;
    loop {
        s = s.trim_start_matches([';', ' ', '\t']);
        if s.is_empty() {
            return None;
        }
        let end = s.find(['=', ';']).unwrap_or(s.len());
        if s[end..].starts_with('=') {
            let name = s[..end].trim();
            let v = s[end + 1..].trim_start();
            let (value, tail) = match v.strip_prefix('"') {
                Some(q) => quoted(q),
                None => {
                    let e = v.find(';').unwrap_or(v.len());
                    (v[..e].trim().to_string(), &v[e..])
                }
            };
            return Some((name, value, tail));
        }
        // Palavra solta, sem valor.
        s = &s[end..];
    }
}

/// Texto depois da aspa que abre, e o que sobra depois da que fecha.
fn quoted(s: &str) -> (String, &str) {
    let mut out = String::new();
    let mut it = s.char_indices();
    while let Some((i, c)) = it.next() {
        match c {
            '"' => return (out, &s[i + 1..]),
            '\\' => out.extend(it.next().map(|(_, c)| c)),
            _ => out.push(c),
        }
    }
    (out, "")
}

/// `UTF-8'pt-BR'r%C3%A9sum%C3%A9.txt` (RFC 8187).
fn decode_extended(v: &str) -> Option<String> {
    let mut p = v.splitn(3, '\'');
    let (charset, _lang, text) = (p.next()?, p.next()?, p.next()?);
    let bytes = percent(text);
    if charset.eq_ignore_ascii_case("utf-8") {
        String::from_utf8(bytes).ok()
    } else if charset.eq_ignore_ascii_case("iso-8859-1") {
        Some(bytes.into_iter().map(char::from).collect())
    } else {
        None
    }
}

/// Bytes de um texto com `%XX`; o que não for um par hexadecimal fica igual.
pub fn percent(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let hex = |i: usize| b.get(i).and_then(|c| (*c as char).to_digit(16));
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match (b[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_disposition_names() {
        let named = |n: &str| Some(Some(n.to_string()));
        for (value, want) in [
            ("inline", None),
            ("", None),
            ("filename=a.txt", None),
            ("; filename=a.txt", None),
            ("inline; filename=\"a.pdf\"", None),
            ("attachment", Some(None)),
            ("ATTACHMENT; filename=", Some(None)),
            ("qualquer; filename=a.txt", named("a.txt")),
            ("attachment; filename=a.txt; size=3", named("a.txt")),
            ("attachment; filename=\"a;b.txt\"", named("a;b.txt")),
            (
                "attachment; filename=\"a\\\"b\\\\c.txt\"",
                named("a\"b\\c.txt"),
            ),
            ("attachment; filename=\"aberto.txt", named("aberto.txt")),
            ("attachment; x; filename = a.txt", named("a.txt")),
            (
                "attachment; filename=r%C3%A9sum%C3%A9.txt",
                named("résumé.txt"),
            ),
            ("attachment; filename=\"100%.txt\"", named("100%.txt")),
            ("attachment; filename=\"a%FFb.txt\"", named("a%FFb.txt")),
            ("attachment; filename=\"já.txt\"", named("já.txt")),
            (
                "attachment; filename=\"feio.txt\"; filename*=UTF-8''r%C3%A9sum%C3%A9.txt",
                named("résumé.txt"),
            ),
            (
                "attachment; filename*=iso-8859-1'pt'r%E9sum%E9.txt; filename=x",
                named("résumé.txt"),
            ),
            (
                "attachment; filename*=UTF-8''%FF.txt; filename=\"a.txt\"",
                named("a.txt"),
            ),
            ("attachment; filename*=koi8-r''x.txt", Some(None)),
        ] {
            assert_eq!(attachment(value), want, "{value}");
        }
    }
}
