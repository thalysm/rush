//! `CSSStyleDeclaration` do estilo inline (`el.style`): o atributo `style` é
//! a fonte da verdade (o `rush-style` o lê a cada cálculo); aqui ficam a
//! leitura em declarações e a escrita de volta.

/// Uma declaração: (nome, valor, `!important`).
pub type Decl = (String, String, bool);

/// Separa o texto do atributo `style` em declarações (respeitando aspas e
/// parênteses, como em `url(a;b)`). Entram só as que `accepts(nome, valor)`
/// aceita.
pub fn parse(s: &str, accepts: impl Fn(&str, &str) -> bool) -> Vec<Decl> {
    let mut out: Vec<Decl> = Vec::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut start = 0;
    let mut parts = Vec::new();
    let mut prev_bs = false;
    for (i, c) in s.char_indices() {
        if let Some(q) = quote {
            if c == q && !prev_bs {
                quote = None;
            }
            prev_bs = c == '\\' && !prev_bs;
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '(' => depth += 1,
            ')' => depth -= 1,
            ';' if depth <= 0 => {
                parts.push(&s[start..i]);
                start = i + c.len_utf8();
            }
            _ => {}
        }
        prev_bs = false;
    }
    parts.push(&s[start..]);
    for p in parts {
        let Some((name, value)) = p.split_once(':') else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let mut value = value.trim();
        let mut important = false;
        if let Some(i) = value.to_ascii_lowercase().rfind("!important") {
            if value[i + 10..].trim().is_empty() {
                important = true;
                value = value[..i].trim_end();
            }
        }
        let name = norm_name(name);
        if !accepts(&name, value) {
            continue;
        }
        if let Some(d) = out.iter_mut().find(|d| d.0 == name) {
            d.1 = value.to_string();
            d.2 = important;
        } else {
            out.push((name, value.to_string(), important));
        }
    }
    out
}

/// Nome normalizado: minúsculas, exceto propriedades personalizadas, e o de
/// hoje no lugar do antigo (`-webkit-transform` → `transform`).
pub fn norm_name(name: &str) -> String {
    if name.starts_with("--") {
        name.to_string()
    } else {
        rush_css::canonical_name(&name.to_ascii_lowercase()).to_string()
    }
}

/// Texto do atributo no formato do Chrome (`a: b; c: d !important;`).
pub fn serialize(decls: &[Decl]) -> String {
    let mut out = String::new();
    for (n, v, imp) in decls {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(n);
        out.push_str(": ");
        out.push_str(v);
        if *imp {
            out.push_str(" !important");
        }
        out.push(';');
    }
    out
}

/// Define (ou remove, com valor vazio) uma propriedade.
pub fn set(decls: &mut Vec<Decl>, name: &str, value: &str, important: bool) {
    let name = norm_name(name.trim());
    let value = value.trim();
    if value.is_empty() {
        decls.retain(|d| d.0 != name);
        return;
    }
    match decls.iter_mut().find(|d| d.0 == name) {
        Some(d) => {
            d.1 = value.to_string();
            d.2 = important;
        }
        None => decls.push((name, value.to_string(), important)),
    }
}

/// `background-color` → `backgroundColor`; `-webkit-x` → `WebkitX`.
pub fn css_to_camel(name: &str) -> String {
    if name == "float" {
        return "cssFloat".into();
    }
    let (prefix, rest) = match name.strip_prefix("-webkit-") {
        Some(r) => ("Webkit", r),
        None => ("", name),
    };
    let mut out = String::from(prefix);
    let mut up = !prefix.is_empty();
    for c in rest.chars() {
        if c == '-' {
            up = true;
        } else if up {
            out.push(c.to_ascii_uppercase());
            up = false;
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_set_serialize() {
        let css = "color: red; background: url(a;b.png) ; --X: 1 ;width:3px !important";
        let mut d = parse(css, |_, _| true);
        assert_eq!(d.len(), 4);
        assert_eq!(d[1].1, "url(a;b.png)");
        assert_eq!(d[2].0, "--X");
        assert!(d[3].2);
        set(&mut d, "color", "", false);
        set(&mut d, "Margin-Top", "4px", false);
        assert_eq!(
            serialize(&d),
            "background: url(a;b.png); --X: 1; width: 3px !important; margin-top: 4px;"
        );
    }

    #[test]
    fn names() {
        assert_eq!(css_to_camel("-webkit-line-clamp"), "WebkitLineClamp");
        assert_eq!(css_to_camel("z-index"), "zIndex");
    }
}
