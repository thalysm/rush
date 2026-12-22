//! Senhas em CSV: o formato que Chrome, Edge, Brave, Opera, Vivaldi, Firefox
//! e os gerenciadores exportam. As colunas são achadas pelo nome no
//! cabeçalho, em qualquer ordem.

use crate::model::{Login, Secret};

/// Maior arquivo aceito.
pub const MAX_FILE: usize = 32 << 20;
const MAX_ROWS: usize = 50_000;

/// Uma linha com endereço e senha.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub url: String,
    pub username: String,
    pub password: Secret,
    pub note: String,
}

/// Lê registros RFC 4180: aspas dobradas, quebras de linha dentro de aspas,
/// CRLF ou LF. O separador (`,` ou `;`) sai da primeira linha.
fn records(text: &str) -> Result<Vec<Vec<String>>, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let head = text.lines().next().unwrap_or("");
    let sep = if head.matches(';').count() > head.matches(',').count() {
        ';'
    } else {
        ','
    };
    let mut out = Vec::new();
    let mut row = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        if quoted {
            match c {
                '"' if it.peek() == Some(&'"') => {
                    it.next();
                    cell.push('"');
                }
                '"' => quoted = false,
                c => cell.push(c),
            }
            continue;
        }
        match c {
            '"' if cell.is_empty() => quoted = true,
            c if c == sep => row.push(std::mem::take(&mut cell)),
            '\r' if it.peek() == Some(&'\n') => {}
            '\n' | '\r' => {
                row.push(std::mem::take(&mut cell));
                if row.len() > 1 || !row[0].is_empty() {
                    out.push(std::mem::take(&mut row));
                }
                row.clear();
                if out.len() > MAX_ROWS {
                    return Err("arquivo com linhas demais".into());
                }
            }
            c => cell.push(c),
        }
    }
    if quoted {
        return Err("aspas sem fechar: o arquivo parece cortado".into());
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        out.push(row);
    }
    Ok(out)
}

/// Lê as senhas de um CSV. Devolve as linhas úteis e quantas foram puladas
/// (sem endereço ou sem senha).
pub fn parse(text: &str) -> Result<(Vec<Row>, usize), String> {
    if text.len() > MAX_FILE {
        return Err("arquivo grande demais".into());
    }
    let mut rows = records(text)?.into_iter();
    let head = rows.next().ok_or("arquivo vazio")?;
    let col = |names: &[&str]| {
        head.iter().position(|h| {
            let h = h.trim().to_lowercase();
            names.iter().any(|n| *n == h)
        })
    };
    let url = col(&["url", "login_uri", "website", "web site", "site", "origin"]);
    let user = col(&[
        "username",
        "login_username",
        "login name",
        "user",
        "login",
        "usuário",
        "email",
    ]);
    let pass = col(&["password", "login_password", "senha"]);
    let note = col(&["note", "notes", "extra", "comments", "nota"]);
    let (Some(url), Some(pass)) = (url, pass) else {
        return Err("este CSV não tem as colunas de endereço (url) e senha (password)".into());
    };
    let mut out = Vec::new();
    let mut skipped = 0;
    for mut r in rows {
        let mut take = |i: Option<usize>| i.and_then(|i| r.get_mut(i)).map(std::mem::take);
        let row = Row {
            url: take(Some(url)).unwrap_or_default(),
            username: take(user).unwrap_or_default(),
            password: Secret::new(take(Some(pass)).unwrap_or_default()),
            note: take(note).unwrap_or_default(),
        };
        if row.url.trim().is_empty() || row.password.is_empty() {
            skipped += 1;
        } else {
            out.push(row);
        }
    }
    Ok((out, skipped))
}

fn cell(out: &mut String, s: &str) {
    if s.contains(['"', ',', ';', '\n', '\r']) || s.starts_with(' ') || s.ends_with(' ') {
        out.push('"');
        for c in s.chars() {
            if c == '"' {
                out.push('"');
            }
            out.push(c);
        }
        out.push('"');
    } else {
        out.push_str(s);
    }
}

/// CSV no formato do Chrome (`name,url,username,password,note`), que os
/// outros navegadores também leem.
pub fn export(logins: &[Login]) -> String {
    let size: usize = logins
        .iter()
        .map(|l| 2 * (l.origin.len() * 2 + l.username.len() + l.password.len() + l.note.len()) + 16)
        .sum();
    let mut out = String::with_capacity(size + 64);
    out.push_str("name,url,username,password,note\r\n");
    for l in logins {
        for (i, f) in [
            crate::display_origin(&l.origin),
            &format!("{}/", l.origin),
            &l.username,
            l.password.reveal(),
            &l.note,
        ]
        .iter()
        .enumerate()
        {
            if i > 0 {
                out.push(',');
            }
            cell(&mut out, f);
        }
        out.push_str("\r\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chrome_and_firefox_layouts() {
        let (r, skipped) = parse(
            "name,url,username,password,note\r\na.test,https://a.test/login,ana,\"p,1\"\"x\",\r\n\
             sem,https://b.test/,bia,,\r\n",
        )
        .unwrap();
        assert_eq!((r.len(), skipped), (1, 1));
        assert_eq!(r[0].password.reveal(), "p,1\"x");
        let (r, _) = parse(
            "\u{feff}\"url\",\"username\",\"password\",\"httpRealm\",\"formActionOrigin\",\"guid\"\n\
             \"https://c.test\",\"caio\",\"linha\nquebrada\",,\"https://c.test\",\"{1}\"",
        )
        .unwrap();
        assert_eq!(r[0].username, "caio");
        assert_eq!(r[0].password.reveal(), "linha\nquebrada");
        let (r, _) = parse("site;usuário;senha\nhttps://d.test;davi;x;y\n").unwrap();
        assert_eq!(r[0].password.reveal(), "x");
    }

    #[test]
    fn bad_files_say_why() {
        assert!(parse("").is_err());
        assert!(parse("a,b\n1,2").unwrap_err().contains("colunas"));
        assert!(parse("url,password\n\"x,y").unwrap_err().contains("aspas"));
    }

    #[test]
    fn export_reads_back() {
        let l = Login {
            id: 1,
            origin: "https://a.test:8443".into(),
            username: "a\"b".into(),
            password: Secret::new(" =1+1,\n\"fim "),
            note: "x;y".into(),
            created: 0,
            changed: 0,
            used: 0,
        };
        let (r, s) = parse(&export(std::slice::from_ref(&l))).unwrap();
        assert_eq!(s, 0);
        assert_eq!(r[0].password, l.password);
        assert_eq!(r[0].username, l.username);
        assert_eq!(r[0].note, l.note);
        assert_eq!(crate::origin_of(&r[0].url), Some(l.origin));
    }
}
