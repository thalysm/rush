//! Login HTTP (RFC 7235 e 7617): o desafio `WWW-Authenticate` de um 401, o
//! `Proxy-Authenticate` de um 407 e o que a pessoa respondeu.
//!
//! Só `Basic`. Nome e senha ficam na memória, por origem e `realm`, até o
//! navegador fechar; nunca vão para o disco, para o log nem para outra
//! origem. Quem pergunta à pessoa é o navegador (`rush`).

use std::sync::Mutex;

use rush_engine::origin_of;

/// Logins guardados; o mais antigo sai.
const MAX_ENTRIES: usize = 64;
/// `realm` guardado, em caracteres.
const MAX_REALM: usize = 256;

/// O que um desafio pede.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Challenge {
    /// `Basic`, com o `realm` (vazio se não veio).
    Basic(String),
    /// Só esquemas que o Rush não fala (`Digest, NTLM`).
    Other(String),
}

/// Nome de um esquema ou de um parâmetro.
fn token(s: &str) -> usize {
    s.bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(b))
        .count()
}

/// Lê um valor (entre aspas ou não). Devolve o resto.
fn value(s: &str) -> (String, &str) {
    let Some(q) = s.strip_prefix('"') else {
        let n = s.find([',', ' ', '\t']).unwrap_or(s.len());
        return (s[..n].to_string(), &s[n..]);
    };
    let mut out = String::new();
    let mut chars = q.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return (out, &q[i + 1..]),
            '\\' => out.extend(chars.next().map(|(_, c)| c)),
            c => out.push(c),
        }
    }
    (out, "")
}

/// `Negotiate dG9rZW4=`: um token no lugar dos parâmetros. Devolve o resto.
fn token68(s: &str) -> Option<&str> {
    let s = s.trim_start_matches([' ', '\t']);
    let body = s.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || "-._~+/".contains(c));
    let rest = body.trim_start_matches('=').trim_start_matches([' ', '\t']);
    (body.len() < s.len() && (rest.is_empty() || rest.starts_with(','))).then_some(rest)
}

/// Desafios de um ou mais cabeçalhos. A lista mistura esquemas e
/// parâmetros na mesma vírgula: `Digest realm="a", nonce="b", Basic realm="c"`.
fn schemes<'a>(headers: impl Iterator<Item = &'a str>) -> Vec<(String, Option<String>)> {
    let mut out: Vec<(String, Option<String>)> = Vec::new();
    for h in headers {
        let mut s = h;
        // Um cabeçalho não continua o esquema do anterior.
        let mut inside = false;
        loop {
            s = s.trim_start_matches([' ', '\t', ',']);
            let n = token(s);
            if n == 0 {
                break;
            }
            let (name, rest) = s.split_at(n);
            let eq = rest.trim_start_matches([' ', '\t']);
            match eq
                .strip_prefix('=')
                .filter(|r| inside && !r.starts_with('='))
            {
                Some(r) => {
                    let (v, rest) = value(r.trim_start_matches([' ', '\t']));
                    if let (true, Some(last)) = (name.eq_ignore_ascii_case("realm"), out.last_mut())
                    {
                        last.1.get_or_insert(v);
                    }
                    s = rest;
                }
                None => {
                    out.push((name.to_string(), None));
                    inside = true;
                    s = token68(rest).unwrap_or(rest);
                }
            }
        }
    }
    out
}

/// O desafio de `header` (em minúsculas) numa resposta, preferindo o que o
/// Rush sabe responder.
pub fn challenge(headers: &[(String, String)], header: &str) -> Option<Challenge> {
    let all = schemes(
        headers
            .iter()
            .filter(|(k, _)| k == header)
            .map(|(_, v)| v.as_str()),
    );
    let basic = all.iter().find(|(s, _)| s.eq_ignore_ascii_case("basic"));
    if let Some((_, realm)) = basic {
        let realm = realm.as_deref().unwrap_or("");
        return Some(Challenge::Basic(realm.chars().take(MAX_REALM).collect()));
    }
    let known = ["digest", "ntlm", "negotiate"];
    let other: Vec<&str> = all
        .iter()
        .map(|(s, _)| s.as_str())
        .filter(|s| known.iter().any(|k| s.eq_ignore_ascii_case(k)))
        .collect();
    (!other.is_empty()).then(|| Challenge::Other(other.join(", ")))
}

fn base64(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = u32::from(c[0]) << 16
            | u32::from(*c.get(1).unwrap_or(&0)) << 8
            | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[(n >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Valor de `Authorization` para `Basic`. Os dois-pontos separam nome e
/// senha: não cabem no nome.
pub(crate) fn basic(user: &str, password: &str) -> String {
    let user: String = user
        .chars()
        .filter(|c| *c != ':' && !c.is_control())
        .collect();
    let password: String = password.chars().filter(|c| !c.is_control()).collect();
    format!("Basic {}", base64(format!("{user}:{password}").as_bytes()))
}

struct Entry {
    origin: String,
    realm: String,
    /// Pasta de onde veio o desafio: tudo abaixo dela já vai com o login
    /// (RFC 7617, 2.2).
    dir: String,
    header: String,
}

/// Logins da sessão.
#[derive(Default)]
pub(crate) struct Store {
    entries: Mutex<Vec<Entry>>,
}

/// Caminho até a última barra (`/a/b?c` → `/a/`).
fn dir_of(url: &str) -> String {
    let path = url::Url::parse(url).map_or_else(|_| "/".into(), |u| u.path().to_string());
    path[..path.rfind('/').map_or(0, |i| i + 1)].to_string()
}

impl Store {
    fn list(&self) -> std::sync::MutexGuard<'_, Vec<Entry>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Login que vale para `url` sem esperar o 401: mesma origem e uma pasta
    /// acima dele (a mais próxima).
    pub fn ahead(&self, url: &str) -> Option<String> {
        let (origin, dir) = (origin_of(url)?, dir_of(url));
        self.list()
            .iter()
            .filter(|e| e.origin == origin && dir.starts_with(&e.dir))
            .max_by_key(|e| e.dir.len())
            .map(|e| e.header.clone())
    }

    /// Login do `realm` que `url` pediu; dali em diante a pasta dele também
    /// vai sem esperar.
    pub fn for_realm(&self, url: &str, realm: &str) -> Option<String> {
        let origin = origin_of(url)?;
        let mut list = self.list();
        let i = list
            .iter()
            .position(|e| e.origin == origin && e.realm == realm)?;
        let dir = dir_of(url);
        if !dir.starts_with(&list[i].dir) {
            let common = common_dir(&dir, &list[i].dir);
            // Duas áreas da mesma origem não podem disputar o caminho.
            let clash = list
                .iter()
                .enumerate()
                .any(|(j, e)| j != i && e.origin == origin && e.dir.starts_with(&common));
            if !clash {
                list[i].dir = common;
            }
        }
        Some(list[i].header.clone())
    }

    pub fn set(&self, url: &str, realm: &str, header: String) {
        let Some(origin) = origin_of(url) else {
            return;
        };
        let mut list = self.list();
        list.retain(|e| e.origin != origin || e.realm != realm);
        if list.len() >= MAX_ENTRIES {
            list.remove(0);
        }
        list.push(Entry {
            origin,
            realm: realm.to_string(),
            dir: dir_of(url),
            header,
        });
    }

    /// O servidor recusou `header`: não insiste nele.
    pub fn refused(&self, url: &str, realm: &str, header: &str) {
        let origin = origin_of(url);
        self.list().retain(|e| {
            Some(&e.origin) != origin.as_ref() || e.realm != realm || e.header != header
        });
    }

    pub fn clear(&self) {
        self.list().clear();
    }
}

/// A pasta mais funda que contém as duas.
fn common_dir(a: &str, b: &str) -> String {
    let n = a
        .split_inclusive('/')
        .zip(b.split_inclusive('/'))
        .take_while(|(x, y)| x == y)
        .map(|(x, _)| x.len())
        .sum();
    a[..n].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(values: &[&str]) -> Option<Challenge> {
        let h: Vec<(String, String)> = values
            .iter()
            .map(|v| ("www-authenticate".to_string(), v.to_string()))
            .collect();
        challenge(&h, "www-authenticate")
    }

    #[test]
    fn challenges_as_servers_write_them() {
        let basic = |r: &str| Some(Challenge::Basic(r.into()));
        assert_eq!(
            read(&["Basic realm=\"Área restrita\""]),
            basic("Área restrita")
        );
        assert_eq!(read(&["basic REALM=simples"]), basic("simples"));
        assert_eq!(read(&["Basic"]), basic(""));
        assert_eq!(
            read(&["Basic realm=\"a \\\"b\\\", c\", charset=\"UTF-8\""]),
            basic("a \"b\", c")
        );
        assert_eq!(
            read(&["Digest realm=\"d\", nonce=\"x=,y\", qop=\"auth\", Basic realm=\"b\""]),
            basic("b")
        );
        assert_eq!(
            read(&["Negotiate", "NTLM", "Basic realm=\"b\""]),
            basic("b")
        );
        assert_eq!(read(&["Negotiate dG9rZW4=, Basic realm=b"]), basic("b"));
        assert_eq!(read(&["Negotiate dG9rZQ==, Basic realm=b"]), basic("b"));
    }

    #[test]
    fn schemes_the_browser_cannot_answer() {
        assert_eq!(
            read(&["Digest realm=\"Basic realm=x\", nonce=\"n\""]),
            Some(Challenge::Other("Digest".into()))
        );
        assert_eq!(
            read(&["Negotiate", "NTLM"]),
            Some(Challenge::Other("Negotiate, NTLM".into()))
        );
        // Inventado pelo site para o próprio JavaScript.
        assert_eq!(read(&["xBasic realm=\"api\""]), None);
        assert_eq!(
            read(&["", ",,", "\"", "= =", "Basic\u{e9}"]),
            read(&["Basic"])
        );
        assert_eq!(read(&[]), None);
    }

    #[test]
    fn credentials_are_utf8_base64() {
        assert_eq!(
            basic("Aladdin", "open sesame"),
            "Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ=="
        );
        assert_eq!(basic("test", "123£"), "Basic dGVzdDoxMjPCow==");
        assert_eq!(
            basic("a:b", "c\r\nd"),
            format!("Basic {}", base64(b"ab:cd"))
        );
        assert_eq!(base64(b""), "");
    }

    #[test]
    fn a_login_stays_in_its_origin_and_folder() {
        let s = Store::default();
        s.set("https://a.test/area/x", "r", "H".into());
        let h = Some("H".to_string());
        assert_eq!(s.ahead("https://a.test/area/y/z?q"), h);
        assert_eq!(s.ahead("https://a.test/outra"), None);
        for other in [
            "http://a.test/area/x",
            "https://a.test:8443/area/x",
            "https://b.a.test/area/x",
            "https://b.test/area/x",
        ] {
            assert_eq!(s.ahead(other), None, "{other}");
            assert_eq!(s.for_realm(other, "r"), None, "{other}");
        }
        assert_eq!(s.for_realm("https://a.test/outra", "s"), None);
        // O mesmo realm noutra pasta: dali em diante vale para as duas.
        assert_eq!(s.for_realm("https://a.test/outra/x", "r"), h);
        assert_eq!(s.ahead("https://a.test/outra/y"), h);
    }

    #[test]
    fn a_refused_login_is_forgotten() {
        let s = Store::default();
        s.set("https://a.test/", "r", "velho".into());
        s.set("https://a.test/", "r", "novo".into());
        s.refused("https://a.test/", "r", "velho");
        assert_eq!(s.ahead("https://a.test/"), Some("novo".into()));
        s.refused("https://a.test/", "r", "novo");
        assert_eq!(s.ahead("https://a.test/"), None);
        for i in 0..200 {
            s.set(&format!("https://h{i}.test/"), "r", "x".into());
        }
        assert_eq!(s.list().len(), MAX_ENTRIES);
        s.clear();
        assert!(s.list().is_empty());
    }
}
