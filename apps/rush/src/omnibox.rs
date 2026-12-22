//! A inteligência da barra de endereço, sem interface: sugestões, completar
//! no próprio campo, as partes de um endereço e nomes de site que imitam
//! outros (homógrafos).
//!
//! Nada aqui vai à rede: as sugestões vêm dos favoritos, do histórico e das
//! abas abertas.

use std::ops::Range;

use rush_core::TabId;

/// De onde veio uma sugestão (decide o ícone e o que o Enter faz).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// Buscar o que foi digitado.
    Search,
    /// Ir ao endereço digitado.
    Typed,
    /// Ir para uma aba já aberta.
    Tab(TabId),
    Bookmark,
    History,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    pub source: Source,
    pub url: String,
    pub title: String,
}

/// Uma aba aberta, em qualquer janela.
#[derive(Clone, Debug)]
pub struct OpenTab {
    pub id: TabId,
    pub url: String,
    pub title: String,
}

impl OpenTab {
    pub fn of<T>(t: &rush_core::Tab<T>) -> OpenTab {
        OpenTab {
            id: t.id,
            url: t.url().to_string(),
            title: t.title.clone(),
        }
    }
}

const MAX: usize = 7;

/// O que sobra do endereço sem o esquema e o `www.`: é assim que se digita.
fn bare(url: &str) -> &str {
    let r = url.split_once("://").map_or(url, |(_, r)| r);
    r.strip_prefix("www.").unwrap_or(r)
}

/// Sem acento de caixa e sem a barra final: a mesma página uma vez só.
fn same_key(url: &str) -> String {
    bare(url).trim_end_matches('/').to_ascii_lowercase()
}

/// Monta a lista. `target` é para onde o Enter leva hoje e `is_search` se é
/// uma busca; `marks` e `past` já vêm filtrados e em ordem de relevância.
pub fn suggest(
    query: &str,
    target: &str,
    is_search: bool,
    engine: &str,
    tabs: &[OpenTab],
    marks: &[(String, String)],
    past: &[(String, String)],
) -> Vec<Suggestion> {
    let q = query.trim();
    if q.is_empty() {
        return Vec::new();
    }
    let low = q.to_lowercase();
    // A primeira linha é sempre o que o Enter faz.
    let mut out = vec![if is_search {
        Suggestion {
            source: Source::Search,
            url: target.into(),
            title: format!("{q} — buscar em {engine}"),
        }
    } else {
        Suggestion {
            source: Source::Typed,
            url: target.into(),
            title: bare(target).to_string(),
        }
    }];
    let mut seen: Vec<String> = if is_search {
        Vec::new()
    } else {
        vec![same_key(target)]
    };
    let add = |s: Suggestion, seen: &mut Vec<String>, out: &mut Vec<Suggestion>| {
        let k = same_key(&s.url);
        if out.len() < MAX && !seen.contains(&k) {
            seen.push(k);
            out.push(s);
        }
    };
    let folded = fold(q);
    let hits = |t: &OpenTab| {
        let text = fold(&format!("{} {}", t.title, t.url));
        folded.split_whitespace().all(|w| text.contains(w))
    };
    for t in tabs
        .iter()
        .filter(|t| !t.url.starts_with("about:") && hits(t))
        .take(2)
    {
        // Mesmo que seja o endereço digitado: trocar de aba é outra coisa.
        out.push(Suggestion {
            source: Source::Tab(t.id),
            url: t.url.clone(),
            title: t.title.clone(),
        });
    }
    let item = |source, (url, title): &(String, String)| Suggestion {
        source,
        url: url.clone(),
        title: title.clone(),
    };
    // Quem começa com o que foi digitado passa à frente.
    let starts = |u: &str| bare(u).to_lowercase().starts_with(&low);
    for h in past.iter().filter(|(u, _)| starts(u)).take(2) {
        add(item(Source::History, h), &mut seen, &mut out);
    }
    for m in marks.iter().take(3) {
        add(item(Source::Bookmark, m), &mut seen, &mut out);
    }
    for h in past {
        add(item(Source::History, h), &mut seen, &mut out);
    }
    out
}

/// O resto do endereço para completar no campo (`"gith"` → `"ub.com/"`) e o
/// endereço inteiro a que ele leva. Só o site, ou até a próxima barra de um
/// endereço já visitado; `known` em ordem de relevância.
pub fn complete(typed: &str, known: &[String]) -> Option<(String, String)> {
    if typed.is_empty() || typed.contains(char::is_whitespace) {
        return None;
    }
    let low = typed.to_lowercase();
    // Aceita o esquema e o `www.` se a pessoa os digitou.
    let forms = |u: &str| -> [String; 3] {
        let no_scheme = u.split_once("://").map_or(u, |(_, r)| r);
        [bare(u).to_string(), no_scheme.to_string(), u.to_string()]
    };
    for u in known {
        if !(u.starts_with("https://") || u.starts_with("http://")) {
            continue;
        }
        for f in forms(u) {
            // `get`: o corte pode cair no meio de um caractere.
            let Some(head) = f.get(..typed.len()) else {
                continue;
            };
            if head.to_lowercase() != low || f.len() == typed.len() {
                continue;
            }
            // Depois do esquema, até a próxima barra (incluída).
            let from = f.find("://").map_or(0, |i| i + 3).max(typed.len());
            let end = f[from..].find('/').map_or(f.len(), |i| from + i + 1);
            let rest = &f[typed.len()..end];
            // Uma busca ou âncora no meio não vira sugestão pela metade.
            let rest = rest.split(['?', '#']).next().unwrap_or("");
            if !rest.is_empty() {
                // As três formas terminam igual ao endereço inteiro.
                let full = &u[..u.len() - f.len() + typed.len() + rest.len()];
                return Some((rest.to_string(), full.to_string()));
            }
        }
    }
    None
}

/// Pedaços de um endereço para pintar: o site em destaque, o resto apagado.
pub fn domain_range(url: &str) -> Option<Range<usize>> {
    let start = url.find("://")? + 3;
    let scheme = &url[..start - 3];
    if !matches!(scheme, "http" | "https" | "ws" | "wss" | "ftp") {
        return None;
    }
    let end = url[start..]
        .find(['/', '?', '#'])
        .map_or(url.len(), |i| start + i);
    let auth = &url[start..end];
    // `https://banco.com@golpe.test`: o site é o que vem depois do `@`.
    let host_at = start + auth.rfind('@').map_or(0, |i| i + 1);
    let host = &url[host_at..end];
    let host = match host.find(']') {
        Some(i) if host.starts_with('[') => &host[..=i],
        _ => host.split(':').next().unwrap_or(host),
    };
    let main = rush_net::registrable_domain(&host.to_ascii_lowercase());
    let len = if host.len() >= main.len() {
        main.len()
    } else {
        host.len()
    };
    Some(host_at + host.len() - len..host_at + host.len())
}

/// Como mostrar o nome de um site.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostName {
    pub shown: String,
    /// O nome pode estar imitando outro.
    pub suspect: Option<Suspect>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Suspect {
    /// Mistura alfabetos, ou usa só letras iguais às latinas.
    Mixed,
    /// Parecido com um site conhecido.
    Like(String),
}

impl Suspect {
    /// Uma linha, para o painel do site.
    pub fn short(&self) -> String {
        match self {
            Suspect::Mixed => "Letras de outro alfabeto que parecem as nossas.".into(),
            Suspect::Like(h) => format!("Imita {h}, mas é outro site."),
        }
    }

    pub fn explain(&self) -> String {
        match self {
            Suspect::Mixed => "O nome deste site usa letras de outro alfabeto que se parecem \
                               com as nossas. Confira se é o site que você queria."
                .into(),
            Suspect::Like(h) => {
                format!("O nome deste site imita o de {h}, mas é outro site. Cuidado com senhas.")
            }
        }
    }
}

/// Sites que valem a pena imitar; os que a pessoa visita entram por fora.
const FAMOUS: [&str; 24] = [
    "google.com",
    "youtube.com",
    "facebook.com",
    "instagram.com",
    "whatsapp.com",
    "microsoft.com",
    "apple.com",
    "icloud.com",
    "amazon.com",
    "amazon.com.br",
    "netflix.com",
    "paypal.com",
    "twitter.com",
    "x.com",
    "linkedin.com",
    "github.com",
    "gov.br",
    "itau.com.br",
    "bradesco.com.br",
    "santander.com.br",
    "nubank.com.br",
    "caixa.gov.br",
    "bb.com.br",
    "mercadolivre.com.br",
];

/// O nome de um site (`xn--…` ou não) para mostrar. O nome em letras de
/// outro alfabeto só aparece escrito quando não engana; senão fica em
/// `xn--`, com o motivo.
pub fn host_name(host: &str, visited: &[String]) -> HostName {
    // Enquanto carrega, o endereço ainda está como foi digitado.
    let ascii = rush_webapi::idna::domain_to_ascii(host, false)
        .unwrap_or_else(|| host.to_ascii_lowercase());
    let plain = |suspect| HostName {
        shown: ascii.clone(),
        suspect,
    };
    if !ascii.split('.').any(|l| l.starts_with("xn--")) {
        return plain(None);
    }
    let uni = rush_webapi::idna::domain_to_unicode(&ascii);
    let site = rush_net::registrable_domain(&ascii);
    let skel = skeleton(&uni);
    let like = FAMOUS
        .iter()
        .copied()
        .chain(visited.iter().map(String::as_str))
        .find(|k| {
            let k = k.strip_prefix("www.").unwrap_or(k);
            // Um subdomínio ou variação do próprio site não é imitação.
            rush_net::registrable_domain(k) != site
                && !k.contains("xn--")
                && (skel == *k || skel.ends_with(&format!(".{k}")))
        });
    if let Some(k) = like {
        let k = k.strip_prefix("www.").unwrap_or(k);
        return plain(Some(Suspect::Like(k.to_string())));
    }
    let tld_script = uni.rsplit('.').next().and_then(|t| {
        t.chars()
            .map(rush_unicode::script)
            .find(|s| !s.is_neutral())
    });
    if uni.split('.').any(|l| !label_ok(l, tld_script)) {
        return plain(Some(Suspect::Mixed));
    }
    HostName {
        shown: uni,
        suspect: None,
    }
}

/// Passa o nome do site para `xn--…`, como na rede, se tem letras de fora
/// do ASCII: daqui em diante é ele que decide se pode aparecer por extenso.
pub fn ascii_host(url: &str) -> Option<String> {
    let start = url.find("://")? + 3;
    let end = url[start..]
        .find(['/', '?', '#'])
        .map_or(url.len(), |i| start + i);
    let start = start + url[start..end].rfind('@').map_or(0, |i| i + 1);
    let host = url[start..end].split(':').next().unwrap_or("");
    if host.is_ascii() {
        return None;
    }
    let ascii = rush_webapi::idna::domain_to_ascii(host, false)?;
    Some(format!(
        "{}{ascii}{}",
        &url[..start],
        &url[start + host.len()..]
    ))
}

/// Um rótulo pode ser mostrado como está? Um alfabeto só (ou as misturas
/// normais do japonês, chinês e coreano), e não feito só de sósias.
fn label_ok(label: &str, tld: Option<rush_unicode::Script>) -> bool {
    let mut codes: Vec<[u8; 4]> = label
        .chars()
        .map(rush_unicode::script)
        .filter(|s| !s.is_neutral())
        .map(|s| s.code())
        .collect();
    codes.sort_unstable();
    codes.dedup();
    let only = |set: &[&[u8; 4]]| codes.iter().all(|c| set.contains(&c));
    let one = codes.len() <= 1;
    let cjk = only(&[b"Latn", b"Hani", b"Hira", b"Kana"])
        || only(&[b"Latn", b"Hani", b"Hang"])
        || only(&[b"Latn", b"Hani", b"Bopo"]);
    if !(one || cjk) {
        return false;
    }
    // Cirílico ou grego só com letras que se leem como latinas: `аррӏе`.
    if one && codes.first().is_some_and(|c| c == b"Cyrl" || c == b"Grek") {
        let looks_latin = label
            .chars()
            .filter(|c| c.is_alphabetic())
            .all(|c| lookalike(c).is_some());
        let native = tld.is_some_and(|t| Some(&t.code()) == codes.first());
        return !looks_latin || native;
    }
    true
}

/// A letra latina que `c` parece.
fn lookalike(c: char) -> Option<char> {
    Some(match c {
        'а' | 'α' | 'ɑ' => 'a',
        'Ь' | 'ь' | 'Ƅ' => 'b',
        'с' | 'ϲ' => 'c',
        'ԁ' | 'ɗ' => 'd',
        'е' | 'ҽ' | 'ε' | 'є' => 'e',
        'ɡ' | 'ԍ' => 'g',
        'һ' | 'ћ' => 'h',
        'і' | 'ї' | 'ι' | 'ı' => 'i',
        'ј' => 'j',
        'к' | 'κ' => 'k',
        'ӏ' | 'ⅼ' | 'ǀ' => 'l',
        'м' => 'm',
        'п' | 'η' => 'n',
        'о' | 'ο' | 'σ' | 'օ' => 'o',
        'р' | 'ρ' => 'p',
        'ԛ' => 'q',
        'г' | 'ɼ' => 'r',
        'ѕ' => 's',
        'т' | 'τ' => 't',
        'υ' | 'ս' => 'u',
        'ν' | 'ѵ' => 'v',
        'ѡ' | 'ԝ' | 'ω' | 'ա' => 'w',
        'х' | 'χ' => 'x',
        'у' | 'γ' | 'ү' => 'y',
        'ᴢ' | 'ʐ' => 'z',
        _ => return None,
    })
}

/// Minúsculas e sem acento, para achar "ação" digitando "acao".
pub fn fold(s: &str) -> String {
    s.to_lowercase().chars().map(unaccent).collect()
}

/// Tira o acento de uma letra latina.
fn unaccent(c: char) -> char {
    const GROUPS: [(char, &str); 17] = [
        ('a', "àáâãäåāăąǎạảấầẩẫậắằẳẵặȧ"),
        ('c', "çćĉċč"),
        ('d', "ďđḍ"),
        ('e', "èéêëēĕėęěẹẻẽếềểễệ"),
        ('g', "ĝğġģǵ"),
        ('h', "ĥħḥ"),
        ('i', "ìíîïĩīĭįıỉịǐ"),
        ('k', "ķḳ"),
        ('l', "ĺļľŀłḷ"),
        ('n', "ñńņňŋṇ"),
        ('o', "òóôõöøōŏőơọỏốồổỗộớờởỡợǒ"),
        ('r', "ŕŗřṛ"),
        ('s', "śŝşšșṣ"),
        ('t', "ţťŧțṭ"),
        ('u', "ùúûüũūŭůűųưụủứừửữựǔ"),
        ('y', "ýÿŷỳỵỷỹ"),
        ('z', "źżžẓ"),
    ];
    GROUPS
        .iter()
        .find(|(_, set)| set.contains(c))
        .map_or(c, |(l, _)| *l)
}

/// Como o nome se lê de relance.
fn skeleton(host: &str) -> String {
    host.chars()
        .filter(|c| rush_unicode::combining_class(*c) == 0)
        .map(|c| lookalike(c).unwrap_or_else(|| unaccent(c)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(v: &[&str]) -> Vec<(String, String)> {
        v.iter()
            .map(|u| ((*u).to_string(), String::new()))
            .collect()
    }

    #[test]
    fn mixes_sources_without_repeating() {
        let ids = rush_core::Tabs::<()>::new().open();
        let tabs = [OpenTab {
            id: ids,
            url: "https://github.com/rush".into(),
            title: "Rush no GitHub".into(),
        }];
        let marks = pairs(&["https://github.com/", "https://docs.github.com/pt"]);
        let past = pairs(&[
            "https://www.github.com",
            "https://exemplo.test/?q=github",
            "https://github.com/rush",
        ]);
        let s = suggest(
            "github",
            "busca:github",
            true,
            "DuckDuckGo",
            &tabs,
            &marks,
            &past,
        );
        let kinds: Vec<_> = s.iter().map(|x| (x.source, x.url.as_str())).collect();
        assert_eq!(
            kinds,
            [
                (Source::Search, "busca:github"),
                (Source::Tab(ids), "https://github.com/rush"),
                (Source::History, "https://www.github.com"),
                (Source::History, "https://github.com/rush"),
                (Source::Bookmark, "https://docs.github.com/pt"),
                (Source::History, "https://exemplo.test/?q=github"),
            ]
        );
        assert!(s[0].title.contains("DuckDuckGo"));
        // Endereço digitado: não se repete no histórico.
        let s = suggest(
            "github.com",
            "https://github.com",
            false,
            "",
            &[],
            &marks,
            &past,
        );
        assert_eq!(s[0].source, Source::Typed);
        assert!(!s[1..].iter().any(|x| same_key(&x.url) == "github.com"));
        assert!(suggest("  ", "x", true, "", &tabs, &marks, &past).is_empty());
    }

    #[test]
    fn completes_up_to_the_next_slash() {
        let k: Vec<String> = [
            "https://www.github.com/rust-lang/rust?tab=x",
            "http://ação.test/página/dois",
            "about:home",
        ]
        .map(String::from)
        .to_vec();
        let c = |t: &str| complete(t, &k).map(|(rest, _)| rest);
        assert_eq!(complete("gi", &k).unwrap().1, "https://www.github.com/");
        assert_eq!(
            complete("www.github.com/r", &k).unwrap().1,
            "https://www.github.com/rust-lang/"
        );
        assert_eq!(c("gi").as_deref(), Some("thub.com/"));
        assert_eq!(c("GitHub.com/r").as_deref(), Some("ust-lang/"));
        assert_eq!(c("github.com/rust-lang/").as_deref(), Some("rust"));
        assert_eq!(c("www.g").as_deref(), Some("ithub.com/"));
        assert_eq!(c("https://www.gi").as_deref(), Some("thub.com/"));
        assert_eq!(c("aç").as_deref(), Some("ão.test/"));
        // No meio de um caractere de dois bytes: nada, sem pânico.
        assert_eq!(c("ac"), None);
        assert_eq!(c("hub"), None);
        assert_eq!(c("gi t"), None);
        assert_eq!(c(""), None);
        assert_eq!(c("about:h"), None);
    }

    #[test]
    fn typed_names_go_out_in_ascii() {
        assert_eq!(
            ascii_host("https://ação.test:81/é?x").as_deref(),
            Some("https://xn--ao-siap.test:81/é?x")
        );
        assert_eq!(ascii_host("https://a.test/é"), None);
        // Cirílico e latino misturados, antes mesmo de carregar.
        assert_eq!(
            host_name("\u{440}\u{430}ypal.test", &[]).suspect,
            Some(Suspect::Mixed)
        );
    }

    #[test]
    fn highlights_the_real_site() {
        let d = |u: &str| domain_range(u).map(|r| u[r].to_string());
        assert_eq!(
            d("https://a.b.exemplo.com.br/x").as_deref(),
            Some("exemplo.com.br")
        );
        assert_eq!(
            d("https://banco.com@golpe.test:80/").as_deref(),
            Some("golpe.test")
        );
        assert_eq!(
            d("https://banco.com.golpe.test").as_deref(),
            Some("golpe.test")
        );
        assert_eq!(d("http://127.0.0.1:8080/").as_deref(), Some("127.0.0.1"));
        assert_eq!(d("http://[::1]:80/").as_deref(), Some("[::1]"));
        assert_eq!(d("about:home"), None);
        assert_eq!(d("file:///C:/x"), None);
    }

    #[test]
    fn homographs_stay_in_punycode() {
        let enc = |s: &str| rush_webapi::idna::domain_to_ascii(s, false).unwrap();
        let none: [String; 0] = [];
        // Nomes honestos aparecem escritos.
        for ok in [
            "ação.com.br",
            "münchen.de",
            "例え.jp",
            "почта.рф",
            "россия.com",
            "ひらカタ漢字.jp",
        ] {
            let h = host_name(&enc(ok), &none);
            assert_eq!((h.shown.as_str(), h.suspect), (ok, None));
        }
        // Tudo cirílico, igual a "apple"; e misturas.
        for (bad, like) in [
            ("аррӏе.com", Some("apple.com")),
            ("gооgle.com", Some("google.com")),
            ("www.ínstagram.com", Some("instagram.com")),
            ("хсе.com", None),
            ("exаmple.org", None),
        ] {
            let a = enc(bad);
            let h = host_name(&a, &none);
            assert_eq!(h.shown, a, "{bad}");
            let want = like.map_or(Suspect::Mixed, |l| Suspect::Like(l.into()));
            assert_eq!(h.suspect, Some(want), "{bad}");
        }
        // Um site que a pessoa visita também é protegido; ele mesmo, não.
        let seen = ["padaria.com.br".to_string()];
        let h = host_name(&enc("padária.com.br"), &seen);
        assert_eq!(h.suspect, Some(Suspect::Like("padaria.com.br".into())));
        assert_eq!(host_name("google.com", &none).suspect, None);
        assert_eq!(host_name(&enc("padária.com.br"), &none).suspect, None);
    }
}
