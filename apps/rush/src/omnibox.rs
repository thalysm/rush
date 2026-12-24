//! A inteligência da barra de endereço, sem interface: sugestões, completar
//! no próprio campo, as partes de um endereço e nomes de site que imitam
//! outros (homógrafos).
//!
//! Nada aqui vai à rede: as sugestões vêm dos favoritos, do histórico e das
//! abas abertas. As do buscador ([`remote`]) só entram se a pessoa ligar.

use std::ops::Range;

use rush_core::TabId;

pub mod calc;
pub mod keyword;
pub mod remote;

use keyword::{Keyword, Local, Scope};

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
    /// O resultado de uma conta: `url` é o que se copia.
    Calc,
    /// Entrar num atalho de busca: `url` é o que se digita.
    Scope,
    /// Sugestão do buscador.
    Remote,
}

impl Source {
    /// O nome do tipo, para a nova aba.
    pub fn name(self) -> &'static str {
        match self {
            Source::Search => "search",
            Source::Typed => "typed",
            Source::Tab(_) => "tab",
            Source::Bookmark => "bookmark",
            Source::History => "history",
            Source::Calc => "calc",
            Source::Scope => "scope",
            Source::Remote => "remote",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    pub source: Source,
    pub url: String,
    pub title: String,
    /// A conta como foi entendida.
    pub note: String,
}

impl Suggestion {
    fn new(source: Source, url: impl Into<String>, title: impl Into<String>) -> Suggestion {
        Suggestion {
            source,
            url: url.into(),
            title: title.into(),
            note: String::new(),
        }
    }

    fn scope(s: &Scope) -> Suggestion {
        Suggestion::new(Source::Scope, s.key(), s.invite())
    }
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

/// Linhas da lista: sozinhas, com as do buscador embaixo, e dentro de
/// `@favoritos` e companhia.
const MAX: usize = 7;
const MAX_MIXED: usize = 5;
const MAX_LOCAL: usize = 10;

/// O que sobra do endereço sem o esquema e o `www.`: é assim que se digita.
fn bare(url: &str) -> &str {
    let r = url.split_once("://").map_or(url, |(_, r)| r);
    r.strip_prefix("www.").unwrap_or(r)
}

/// Sem acento de caixa e sem a barra final: a mesma página uma vez só.
fn same_key(url: &str) -> String {
    bare(url).trim_end_matches('/').to_ascii_lowercase()
}

/// Endereço e título.
pub type Page = (String, String);

/// O que se sabe para montar a lista; `marks` e `past` já vêm filtrados e em
/// ordem de relevância.
#[derive(Clone, Copy, Default)]
pub struct Ask<'a> {
    pub text: &'a str,
    /// Para onde o Enter leva hoje, e se é uma busca.
    pub target: &'a str,
    pub is_search: bool,
    pub engine: &'a str,
    pub keywords: &'a [Keyword],
    /// `yt gatos` é para buscar assim mesmo.
    pub literal: bool,
    pub tabs: &'a [OpenTab],
    pub marks: &'a [Page],
    pub past: &'a [Page],
    /// As sugestões do buscador estão ligadas, e as que já chegaram, com o
    /// endereço da busca.
    pub mixed: bool,
    pub remote: &'a [Page],
}

/// A lista dentro de um atalho de busca, com `a.text` já sem ele. A primeira
/// linha é o que o Enter faz.
pub fn suggest_in(scope: &Scope, a: &Ask) -> Vec<Suggestion> {
    let q = a.text.trim();
    let page = |source, (url, title): &Page| Suggestion::new(source, url, title);
    match scope {
        Scope::Site(k) => {
            let title = match q {
                "" => format!("Abrir {}", k.name),
                q => format!("{q} — buscar em {}", k.name),
            };
            let mut out = vec![Suggestion::new(Source::Search, k.search(q), title)];
            let host = rush_core::display_host(&k.url);
            let here = a.past.iter();
            let here = here.filter(|(u, _)| rush_core::display_host(u) == host);
            out.extend(here.take(MAX_MIXED).map(|p| page(Source::History, p)));
            out
        }
        Scope::Local(Local::Tabs) => tab_rows(q, a.tabs).take(MAX_LOCAL).collect(),
        Scope::Local(l) => {
            let (source, list) = match l {
                Local::Bookmarks => (Source::Bookmark, a.marks),
                _ => (Source::History, a.past),
            };
            list.iter()
                .take(MAX_LOCAL)
                .map(|p| page(source, p))
                .collect()
        }
    }
}

/// As abas em que todas as palavras de `q` aparecem.
fn tab_rows<'a>(q: &str, tabs: &'a [OpenTab]) -> impl Iterator<Item = Suggestion> + 'a {
    let words: Vec<String> = fold(q).split_whitespace().map(str::to_string).collect();
    tabs.iter()
        .filter(move |t| {
            let text = fold(&format!("{} {}", t.title, t.url));
            !t.url.starts_with("about:") && words.iter().all(|w| text.contains(w))
        })
        .map(|t| Suggestion::new(Source::Tab(t.id), &t.url, &t.title))
}

/// Monta a lista. A primeira linha é sempre o que o Enter faz.
pub fn suggest(a: &Ask) -> Vec<Suggestion> {
    let q = a.text.trim();
    if q.is_empty() {
        return Vec::new();
    }
    let split = keyword::split(a.text, a.keywords).filter(|_| !a.literal);
    if let Some((scope, rest)) = split {
        return suggest_in(&scope, &Ask { text: rest, ..*a });
    }
    let (is_search, target) = (a.is_search, a.target);
    let low = q.to_lowercase();
    let mut out = vec![if is_search {
        let title = format!("{q} — buscar em {}", a.engine);
        Suggestion::new(Source::Search, target, title)
    } else {
        Suggestion::new(Source::Typed, target, bare(target))
    }];
    if is_search {
        if let Some(c) = calc::solve(q) {
            let at = usize::from(!c.sure);
            let mut row = Suggestion::new(Source::Calc, c.copy, c.shown);
            row.note = c.asked;
            out.insert(at, row);
        }
        match keyword::find(q, a.keywords) {
            _ if a.literal => {}
            Some(s @ Scope::Site(_)) => out.push(Suggestion::scope(&s)),
            Some(s) => out.insert(0, Suggestion::scope(&s)),
            None => {
                let some = keyword::starting(q).into_iter().map(Scope::Local);
                let rows: Vec<_> = some.map(|s| Suggestion::scope(&s)).collect();
                // Só `@`: ninguém busca isso.
                let at = if q == "@" { 0 } else { out.len() };
                out.splice(at..at, rows);
            }
        }
    }
    let max = if a.mixed { MAX_MIXED } else { MAX };
    let mut seen: Vec<String> = if is_search {
        Vec::new()
    } else {
        vec![same_key(target)]
    };
    let add = |s: Suggestion, seen: &mut Vec<String>, out: &mut Vec<Suggestion>| {
        let k = same_key(&s.url);
        if out.len() < max && !seen.contains(&k) {
            seen.push(k);
            out.push(s);
        }
    };
    // Mesmo que seja o endereço digitado: trocar de aba é outra coisa.
    out.extend(tab_rows(q, a.tabs).take(2));
    let item = |source, (url, title): &Page| Suggestion::new(source, url, title);
    // Quem começa com o que foi digitado passa à frente.
    let starts = |u: &str| bare(u).to_lowercase().starts_with(&low);
    for h in a.past.iter().filter(|(u, _)| starts(u)).take(2) {
        add(item(Source::History, h), &mut seen, &mut out);
    }
    for m in a.marks.iter().take(3) {
        add(item(Source::Bookmark, m), &mut seen, &mut out);
    }
    for h in a.past {
        add(item(Source::History, h), &mut seen, &mut out);
    }
    // As do buscador chegam depois: sempre no fim, para nada mudar de lugar
    // sob o ponteiro.
    out.extend(a.remote.iter().map(|(u, t)| remote_row(u, t)));
    out
}

/// Uma sugestão do buscador: o endereço da busca e o texto.
pub fn remote_row(url: &str, text: &str) -> Suggestion {
    Suggestion::new(Source::Remote, url, text)
}

/// As sugestões de antes que ainda servem ao que se digitou desde então.
pub fn still_fit(old: &[Page], text: &str) -> Vec<Page> {
    let t = fold(text.trim());
    let fits = |s: &str| fold(s).starts_with(&t) && fold(s) != t;
    old.iter().filter(|(_, s)| fits(s)).cloned().collect()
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
        let s = suggest(&Ask {
            text: "github",
            target: "busca:github",
            is_search: true,
            engine: "DuckDuckGo",
            tabs: &tabs,
            marks: &marks,
            past: &past,
            ..Ask::default()
        });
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
        let s = suggest(&Ask {
            text: "github.com",
            target: "https://github.com",
            marks: &marks,
            past: &past,
            ..Ask::default()
        });
        assert_eq!(s[0].source, Source::Typed);
        assert!(!s[1..].iter().any(|x| same_key(&x.url) == "github.com"));
        let blank = Ask {
            text: "  ",
            marks: &marks,
            ..Ask::default()
        };
        assert!(suggest(&blank).is_empty());
    }

    /// Origem e título de cada linha para `text`, com os atalhos de fábrica.
    fn rows(text: &str) -> Vec<(Source, String)> {
        let keywords = keyword::defaults();
        let past = [(
            "https://www.youtube.com/watch?v=1".to_string(),
            "Gatos".to_string(),
        )];
        let s = suggest(&Ask {
            text,
            target: "busca",
            is_search: true,
            engine: "X",
            keywords: &keywords,
            marks: &pairs(&["https://a.test/"]),
            past: &past,
            ..Ask::default()
        });
        s.into_iter().map(|s| (s.source, s.title)).collect()
    }

    #[test]
    fn sums_come_first_only_when_they_can_be_nothing_else() {
        let r = rows("12*7");
        assert_eq!(r[0], (Source::Calc, "84".into()));
        assert_eq!(r[1].0, Source::Search);
        let r = rows("24/7");
        assert_eq!((r[0].0, r[1].0), (Source::Search, Source::Calc));
    }

    #[test]
    fn shortcuts_change_what_enter_does() {
        // Com um espaço, o Enter busca no site, e só o histórico dele entra.
        let r = rows("yt gatos");
        assert_eq!(r[0], (Source::Search, "gatos — buscar em YouTube".into()));
        assert_eq!(r[1..], [(Source::History, "Gatos".into())]);
        // Sem espaço, `yt` ainda é uma busca comum, com o convite embaixo.
        let r = rows("yt");
        assert_eq!(r[0].0, Source::Search);
        assert_eq!(r[1], (Source::Scope, "Buscar em YouTube".into()));
        assert!(rows("@")[..3].iter().all(|r| r.0 == Source::Scope));
        assert_eq!(rows("@fav")[1].0, Source::Scope);
        assert_eq!(rows("@abas")[0].1, "Procurar nas abas abertas");
        // Só os favoritos, sem busca: nada disso sai do computador.
        assert_eq!(rows("@favoritos a"), [(Source::Bookmark, String::new())]);
        assert!(rows("@abas a").is_empty());
    }

    #[test]
    fn late_suggestions_only_add_to_the_end() {
        let past = pairs(&[
            "https://a.test/1",
            "https://a.test/2",
            "https://a.test/3",
            "https://a.test/4",
            "https://a.test/5",
            "https://a.test/6",
        ]);
        let ask = Ask {
            text: "a",
            target: "busca",
            is_search: true,
            past: &past,
            mixed: true,
            ..Ask::default()
        };
        let before = suggest(&ask);
        let remote = [
            ("busca:ab".to_string(), "ab".to_string()),
            ("busca:ac".to_string(), "ac".to_string()),
        ];
        let after = suggest(&Ask {
            remote: &remote,
            ..ask
        });
        assert_eq!(after[..before.len()], before);
        assert_eq!(after.len(), before.len() + 2);
        // Digitando mais, ficam as que ainda servem.
        assert_eq!(still_fit(&remote, "AB").len(), 0);
        assert_eq!(still_fit(&remote, "a").len(), 2);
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
