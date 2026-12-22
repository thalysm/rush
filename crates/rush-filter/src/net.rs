//! Regras de rede: representação compacta, índices e casamento.

use std::collections::{HashMap, HashSet};

use crate::hash::{domain_hashes, fnv32, fnv64, suffixes};
use crate::index::{Index, MAX_RULES};
use crate::regex::{required_literals, Regex};

/// Tipo de um pedido.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    Other,
    Script,
    Image,
    Style,
    Font,
    Media,
    Object,
    Xhr,
    Frame,
    Websocket,
    Ping,
    /// Navegação de nível superior (só regras que citam `document`/`all`).
    Document,
    /// Janela aberta pela página (só regras `popup`).
    Popup,
}

pub mod types {
    //! Bits dos tipos de uma regra: os de [`super::Kind`] e os que valem
    //! para o documento inteiro.
    use super::Kind;

    pub const fn of(k: Kind) -> u32 {
        1 << k as u32
    }
    /// O que uma regra sem tipos cobre: todos os sub-recursos.
    pub const RESOURCES: u32 = of(Kind::Document) - 1;
    pub const ALL: u32 = RESOURCES | of(Kind::Document) | of(Kind::Popup);
    pub const ELEMHIDE: u32 = 1 << 16;
    pub const GENERICHIDE: u32 = 1 << 17;
    pub const SPECIFICHIDE: u32 = 1 << 18;
    pub const GENERICBLOCK: u32 = 1 << 19;
    pub const PAGE: u32 = ELEMHIDE | GENERICHIDE | SPECIFICHIDE | GENERICBLOCK;
}

/// O que se sabe de um pedido. Os sites são os domínios registráveis
/// (eTLD+1), em minúsculas, como os hosts.
#[derive(Clone, Copy, Debug)]
pub struct Request<'a> {
    pub url: &'a str,
    pub host: &'a str,
    pub site: &'a str,
    pub kind: Kind,
    /// Host e site do documento que pediu.
    pub source_host: &'a str,
    pub source_site: &'a str,
    /// `$genericblock` na página: só regras com `domain=` valem.
    pub no_generic: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Nenhuma regra.
    Pass,
    /// Bloqueado pela regra.
    Block(u32),
    /// Uma regra bloquearia, mas a exceção libera.
    Allow(u32),
}

impl Verdict {
    pub fn blocked(self) -> bool {
        matches!(self, Verdict::Block(_))
    }
}

/// Exceções que valem para a página toda.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PageFlags {
    /// `@@...$document`: nada é filtrado na página.
    pub allow_all: bool,
    /// `$elemhide`: sem regras cosméticas.
    pub no_cosmetic: bool,
    /// `$generichide`: sem as genéricas.
    pub no_generic_hide: bool,
    /// `$specifichide`: sem as específicas do site.
    pub no_specific_hide: bool,
    /// `$genericblock`.
    pub no_generic_block: bool,
}

pub mod flag {
    pub const HOST: u8 = 1; // ||
    pub const START: u8 = 2; // |...
    pub const END: u8 = 4; // ...|
    pub const CASE: u8 = 8;
    pub const REGEX: u8 = 16;
    pub const FIRST: u8 = 32; // só do próprio site
    pub const THIRD: u8 = 64; // só de terceiros
    pub const EXCEPT: u8 = 128; // @@
}

const NONE: u32 = u32::MAX;

/// Regra como o leitor de listas a entrega.
#[derive(Clone, Debug)]
pub struct NetRule<'a> {
    /// Sem as âncoras; em minúsculas, salvo `match-case` e regex.
    pub pattern: std::borrow::Cow<'a, str>,
    pub flags: u8,
    pub important: bool,
    pub types: u32,
    /// `domain=`: (domínio, negado).
    pub domains: Vec<(&'a str, bool)>,
    /// `denyallow=`: hosts em que a regra não vale.
    pub deny: Vec<&'a str>,
}

struct Rule {
    text: u32,
    len: u16,
    flags: u8,
    types: u32,
    /// Posição em `Net::lists` (ou `NONE`).
    domains: u32,
}

/// Restrições de domínio: `lists[at]` = [incluídos, excluídos, denyallow]
/// (quantidades), seguido dos hashes ordenados de cada grupo.
fn list_groups(lists: &[u64], at: u32) -> [&[u64]; 3] {
    let at = at as usize;
    let head = lists[at];
    let (a, b, c) = (
        (head & 0xfffff) as usize,
        (head >> 20 & 0xfffff) as usize,
        (head >> 40 & 0xfffff) as usize,
    );
    let s = at + 1;
    [
        &lists[s..s + a],
        &lists[s + a..s + a + b],
        &lists[s + a + b..s + a + b + c],
    ]
}

#[derive(Default)]
pub struct NetBuilder {
    text: String,
    rules: Vec<Rule>,
    important: Vec<bool>,
    lists: Vec<u64>,
    /// Identidade de cada regra (para repetidas e `badfilter`).
    ids: Vec<u64>,
    seen: HashSet<u64>,
    bad: HashSet<u64>,
}

/// Identidade de uma regra: o que ela casa, não como foi escrita.
fn identity(r: &NetRule) -> u64 {
    let mut d: Vec<String> = r
        .domains
        .iter()
        .map(|(d, n)| format!("{}{d}", if *n { "~" } else { "" }))
        .chain(r.deny.iter().map(|d| format!("!{d}")))
        .collect();
    d.sort_unstable();
    fnv64(
        format!(
            "{}\u{1}{}\u{1}{}\u{1}{}\u{1}{}",
            r.pattern,
            r.flags,
            r.important,
            r.types,
            d.join(",")
        )
        .as_bytes(),
    )
}

impl NetBuilder {
    pub fn add(&mut self, r: &NetRule) -> bool {
        let id = identity(r);
        if self.rules.len() >= MAX_RULES || r.pattern.len() > u16::MAX as usize {
            return false;
        }
        if !self.seen.insert(id) {
            return true;
        }
        let domains = if r.domains.is_empty() && r.deny.is_empty() {
            NONE
        } else {
            let hashes = |neg: bool| {
                let mut v: Vec<u64> = r
                    .domains
                    .iter()
                    .filter(|(_, n)| *n == neg)
                    .map(|(d, _)| fnv64(d.as_bytes()))
                    .collect();
                v.sort_unstable();
                v
            };
            let (inc, exc) = (hashes(false), hashes(true));
            let mut deny: Vec<u64> = r.deny.iter().map(|d| fnv64(d.as_bytes())).collect();
            deny.sort_unstable();
            if [&inc, &exc, &deny].iter().any(|l| l.len() > 0xfffff) {
                return false;
            }
            let at = self.lists.len() as u32;
            self.lists
                .push(inc.len() as u64 | (exc.len() as u64) << 20 | (deny.len() as u64) << 40);
            self.lists.extend(inc);
            self.lists.extend(exc);
            self.lists.extend(deny);
            at
        };
        self.rules.push(Rule {
            text: self.text.len() as u32,
            len: r.pattern.len() as u16,
            flags: r.flags,
            types: r.types,
            domains,
        });
        self.text.push_str(&r.pattern);
        self.important.push(r.important);
        self.ids.push(id);
        true
    }

    /// `badfilter`: desliga a regra igual, venha antes ou depois.
    pub fn cancel(&mut self, r: &NetRule) {
        self.bad.insert(identity(r));
    }

    pub fn build(mut self) -> Net {
        self.text.shrink_to_fit();
        self.lists.shrink_to_fit();
        // Frequência de cada token, para indexar pelo mais raro.
        let mut freq: HashMap<u32, u32> = HashMap::new();
        let live = |i: usize, s: &NetBuilder| !s.bad.contains(&s.ids[i]);
        for (i, r) in self.rules.iter().enumerate() {
            if live(i, &self) && r.flags & flag::REGEX == 0 {
                rule_tokens(self.pattern(r), r.flags, |t| {
                    *freq.entry(t).or_default() += 1;
                });
            }
        }
        // Tokens de quase toda URL custam como se fossem comuns nas regras.
        for t in [
            "https", "http", "com", "www", "js", "css", "net", "org", "images", "static",
        ] {
            *freq.entry(fnv32(t.as_bytes())).or_default() += 1 << 20;
        }
        let mut sets: [Vec<(u32, u32)>; 9] = Default::default();
        let mut loose: [Vec<u32>; 3] = Default::default();
        let mut regexes = HashMap::new();
        for (i, r) in self.rules.iter().enumerate() {
            if !live(i, &self) {
                continue;
            }
            let p = self.pattern(r);
            let set = if r.flags & flag::EXCEPT != 0 {
                2
            } else {
                usize::from(self.important[i])
            };
            let n = i as u32;
            // Sem host nem token, a página de origem (`domain=`) ainda evita
            // testar a regra em todo pedido.
            let mut by_source = || {
                let inc = match r.domains {
                    NONE => &[],
                    at => list_groups(&self.lists, at)[0],
                };
                if inc.is_empty() {
                    loose[set].push(n);
                }
                sets[set * 3 + 2].extend(inc.iter().map(|h| (fold(*h), n)));
            };
            if r.flags & flag::REGEX != 0 {
                if let Some(re) = Regex::new(p, r.flags & flag::CASE != 0) {
                    let need = required_literals(p);
                    let key = need
                        .iter()
                        .flat_map(|l| {
                            let mut v = Vec::new();
                            rule_tokens(l, 0, |t| v.push(t));
                            v
                        })
                        .min_by_key(|t| freq.get(t).copied().unwrap_or(0))
                        .filter(|t| freq.get(t).copied().unwrap_or(0) < 1 << 20);
                    match key {
                        Some(t) => sets[set * 3 + 1].push((t, n)),
                        None => by_source(),
                    }
                    let need = need.into_iter().max_by_key(String::len).unwrap_or_default();
                    regexes.insert(n, (need.into(), re));
                }
            } else if let Some(h) = host_part(p).filter(|_| r.flags & flag::HOST != 0) {
                sets[set * 3].push((fnv32(h.to_ascii_lowercase().as_bytes()), n));
            } else {
                let mut best: Option<(u32, u32)> = None;
                rule_tokens(p, r.flags, |t| {
                    let f = freq.get(&t).copied().unwrap_or(0);
                    if best.map_or(true, |(bf, _)| f < bf) {
                        best = Some((f, t));
                    }
                });
                match best {
                    Some((_, t)) => sets[set * 3 + 1].push((t, n)),
                    None => by_source(),
                }
            }
        }
        let idx = sets.map(|s| Index::build(&s));
        self.rules.shrink_to_fit();
        Net {
            text: self.text,
            rules: self.rules,
            lists: self.lists,
            idx,
            loose,
            regexes,
        }
    }

    fn pattern(&self, r: &Rule) -> &str {
        &self.text[r.text as usize..r.text as usize + r.len as usize]
    }
}

/// Ordem dos conjuntos em `Net::idx` (três índices cada) e `Net::loose`.
const BLOCK: usize = 0;
const IMPORTANT: usize = 1;
const EXCEPTION: usize = 2;

pub struct Net {
    text: String,
    rules: Vec<Rule>,
    lists: Vec<u64>,
    /// Por conjunto: índices pelo host, pelo token e pela página de origem.
    idx: [Index; 9],
    /// Sem token, host nem origem: testadas sempre.
    loose: [Vec<u32>; 3],
    /// Expressão regular de uma regra, com um trecho que a URL precisa ter.
    regexes: HashMap<u32, (Box<str>, Regex)>,
}

fn contains(s: &[u8], what: &[u8]) -> bool {
    let Some(first) = what.first() else {
        return true;
    };
    s.iter()
        .enumerate()
        .any(|(i, c)| c == first && s[i..].starts_with(what))
}

/// Hash de 64 bits de um domínio na chave de 32 do índice.
fn fold(h: u64) -> u32 {
    (h >> 32) as u32 ^ h as u32
}

fn is_token(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'%'
}

fn is_separator(b: u8) -> bool {
    !(b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'%'))
}

/// Hash de um token em minúsculas.
fn token_hash(t: &[u8]) -> u32 {
    let mut buf = [0u8; 64];
    if t.len() <= buf.len() {
        let b = &mut buf[..t.len()];
        b.copy_from_slice(t);
        b.make_ascii_lowercase();
        fnv32(b)
    } else {
        fnv32(&t.to_ascii_lowercase())
    }
}

/// Tokens que qualquer URL que case o padrão tem inteiros: trechos
/// `[a-z0-9%]` cercados por outro caractere literal ou por uma âncora.
fn rule_tokens(p: &str, flags: u8, mut f: impl FnMut(u32)) {
    let b = p.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if !is_token(b[i]) {
            i += 1;
            continue;
        }
        let s = i;
        while i < b.len() && is_token(b[i]) {
            i += 1;
        }
        let left = if s == 0 {
            flags & (flag::HOST | flag::START) != 0
        } else {
            b[s - 1] != b'*'
        };
        let right = if i == b.len() {
            flags & flag::END != 0
        } else {
            b[i] != b'*'
        };
        // Um byte só é comum demais para valer a entrada.
        if left && right && i - s > 1 {
            f(token_hash(&b[s..i]));
        }
    }
}

/// Host inteiro no começo de um padrão `||`: `exemplo.com` em
/// `exemplo.com^` ou `exemplo.com/caminho`.
fn host_part(p: &str) -> Option<&str> {
    let end = p
        .bytes()
        .position(|b| matches!(b, b'^' | b'/' | b'*' | b':' | b'?'))?;
    let h = &p[..end];
    (p.as_bytes()[end] != b'*' && !h.is_empty() && !h.starts_with('.')).then_some(h)
}

/// Dados do pedido prontos para casar várias regras.
struct Prepared<'a> {
    raw: &'a [u8],
    lower: Vec<u8>,
    /// Início e fim do host na URL.
    host: (usize, usize),
    third: bool,
    source: Vec<u64>,
    target: Vec<u64>,
    kind: u32,
    no_generic: bool,
}

/// Início e fim do host em `url` (depois de `://` e de `usuario@`).
fn host_span(url: &[u8]) -> (usize, usize) {
    let s = url
        .windows(3)
        .position(|w| w == b"://")
        .map_or(0, |i| i + 3);
    let end = url[s..]
        .iter()
        .position(|b| matches!(b, b'/' | b'?' | b'#'))
        .map_or(url.len(), |i| s + i);
    let s = url[s..end]
        .iter()
        .rposition(|b| *b == b'@')
        .map_or(s, |i| s + i + 1);
    let e = url[s..end]
        .iter()
        .position(|b| *b == b':')
        .map_or(end, |i| s + i);
    (s, e)
}

impl<'a> Prepared<'a> {
    fn new(r: &Request<'a>) -> Prepared<'a> {
        // Regras valem até o fragmento; URLs enormes (`data:`, telemetria)
        // são cortadas.
        let raw = r.url.as_bytes();
        let raw = &raw[..raw
            .iter()
            .position(|b| *b == b'#')
            .unwrap_or(raw.len())
            .min(4096)];
        let lower = raw.to_ascii_lowercase();
        let host = host_span(&lower);
        Prepared {
            raw,
            host,
            lower,
            third: r.site != r.source_site,
            source: domain_hashes(r.source_host, r.source_site),
            target: suffixes(r.host).map(|s| fnv64(s.as_bytes())).collect(),
            kind: types::of(r.kind),
            no_generic: r.no_generic,
        }
    }
}

impl Net {
    /// Regras testadas em todo pedido (bloqueio, importantes, exceções).
    #[cfg(test)]
    pub fn loose(&self) -> [Vec<String>; 3] {
        [0, 1, 2].map(|s| self.loose[s].iter().map(|n| self.rule_text(*n)).collect())
    }

    pub fn len(&self) -> usize {
        self.rules.len()
    }

    pub fn bytes(&self) -> usize {
        self.text.capacity()
            + self.rules.capacity() * std::mem::size_of::<Rule>()
            + self.lists.capacity() * 8
            + self.idx.iter().map(Index::bytes).sum::<usize>()
            + self.loose.iter().map(|l| l.capacity() * 4).sum::<usize>()
            + self.regexes.len() * 512
    }

    fn pattern(&self, r: &Rule) -> &str {
        &self.text[r.text as usize..r.text as usize + r.len as usize]
    }

    pub fn check(&self, r: &Request) -> Verdict {
        let p = Prepared::new(r);
        // Tokens e sufixos de host da URL, uma vez só.
        let mut tokens: Vec<u32> = Vec::with_capacity(32);
        let mut i = 0;
        while i < p.lower.len() {
            if !is_token(p.lower[i]) {
                i += 1;
                continue;
            }
            let s = i;
            while i < p.lower.len() && is_token(p.lower[i]) {
                i += 1;
            }
            if i - s > 1 {
                tokens.push(token_hash(&p.lower[s..i]));
            }
        }
        tokens.sort_unstable();
        tokens.dedup();
        let host = std::str::from_utf8(&p.lower[p.host.0..p.host.1]).unwrap_or("");
        let hosts: Vec<u32> = suffixes(host).map(|s| fnv32(s.as_bytes())).collect();
        if let Some(n) = self.find(IMPORTANT, &p, &hosts, &tokens) {
            return Verdict::Block(n);
        }
        let Some(n) = self.find(BLOCK, &p, &hosts, &tokens) else {
            return Verdict::Pass;
        };
        match self.find(EXCEPTION, &p, &hosts, &tokens) {
            Some(e) => Verdict::Allow(e),
            None => Verdict::Block(n),
        }
    }

    fn find(&self, set: usize, p: &Prepared, hosts: &[u32], tokens: &[u32]) -> Option<u32> {
        let by_host = hosts.iter().flat_map(|h| self.idx[set * 3].get(*h));
        let by_token = tokens.iter().flat_map(|t| self.idx[set * 3 + 1].get(*t));
        let by_source = p
            .source
            .iter()
            .flat_map(|h| self.idx[set * 3 + 2].get(fold(*h)));
        by_host
            .chain(by_token)
            .chain(by_source)
            .chain(self.loose[set].iter().copied())
            .find(|n| self.applies(*n, p, p.kind))
    }

    fn applies(&self, n: u32, p: &Prepared, kinds: u32) -> bool {
        let r = &self.rules[n as usize];
        if r.types & kinds == 0
            || (r.flags & flag::THIRD != 0 && !p.third)
            || (r.flags & flag::FIRST != 0 && p.third)
        {
            return false;
        }
        let mut specific = false;
        if r.domains != NONE {
            let [inc, exc, deny] = list_groups(&self.lists, r.domains);
            let hit = |list: &[u64], of: &[u64]| of.iter().any(|h| list.binary_search(h).is_ok());
            specific = !inc.is_empty();
            if specific && !hit(inc, &p.source) || hit(exc, &p.source) || hit(deny, &p.target) {
                return false;
            }
        }
        if p.no_generic && !specific && r.flags & flag::EXCEPT == 0 {
            return false;
        }
        if r.flags & flag::REGEX != 0 {
            let url = if r.flags & flag::CASE != 0 {
                p.raw
            } else {
                &p.lower
            };
            return self
                .regexes
                .get(&n)
                .is_some_and(|(need, re)| contains(&p.lower, need.as_bytes()) && re.is_match(url));
        }
        let url = if r.flags & flag::CASE != 0 {
            p.raw
        } else {
            &p.lower
        };
        pattern_matches(self.pattern(r).as_bytes(), r.flags, url, p.host)
    }

    /// Exceções de página inteira que casam com o documento.
    pub fn page_flags(&self, url: &str, host: &str, site: &str) -> PageFlags {
        let p = Prepared::new(&Request {
            url,
            host,
            site,
            kind: Kind::Document,
            source_host: host,
            source_site: site,
            no_generic: false,
        });
        let hosts: Vec<u32> = suffixes(host).map(|s| fnv32(s.as_bytes())).collect();
        let kinds = types::of(Kind::Document) | types::PAGE;
        let mut found = 0;
        // Poucas exceções de página: as de host e as soltas pelo índice, e as
        // de token testadas pela URL inteira.
        let mut tokens = Vec::new();
        rule_tokens(
            std::str::from_utf8(&p.lower).unwrap_or(""),
            flag::START | flag::END,
            |t| tokens.push(t),
        );
        let by_host = hosts.iter().flat_map(|h| self.idx[EXCEPTION * 3].get(*h));
        let by_token = tokens
            .iter()
            .flat_map(|t| self.idx[EXCEPTION * 3 + 1].get(*t));
        let by_source = p
            .source
            .iter()
            .flat_map(|h| self.idx[EXCEPTION * 3 + 2].get(fold(*h)));
        for n in by_host
            .chain(by_token)
            .chain(by_source)
            .chain(self.loose[EXCEPTION].iter().copied())
        {
            let t = self.rules[n as usize].types & kinds;
            if t & !found != 0 && self.applies(n, &p, kinds) {
                found |= t;
            }
        }
        PageFlags {
            allow_all: found & types::of(Kind::Document) != 0,
            no_cosmetic: found & types::ELEMHIDE != 0,
            no_generic_hide: found & types::GENERICHIDE != 0,
            no_specific_hide: found & types::SPECIFICHIDE != 0,
            no_generic_block: found & types::GENERICBLOCK != 0,
        }
    }

    pub fn rule_text(&self, n: u32) -> String {
        let Some(r) = self.rules.get(n as usize) else {
            return String::new();
        };
        let f = |b: u8, s: &'static str| if r.flags & b != 0 { s } else { "" };
        let p = self.pattern(r);
        if r.flags & flag::REGEX != 0 {
            return format!("{}/{p}/", f(flag::EXCEPT, "@@"));
        }
        format!(
            "{}{}{}{p}{}{}{}",
            f(flag::EXCEPT, "@@"),
            f(flag::HOST, "||"),
            f(flag::START, "|"),
            f(flag::END, "|"),
            f(flag::THIRD, "$third-party"),
            f(flag::FIRST, "$first-party"),
        )
    }
}

/// Um trecho literal (com `^`) do padrão casa em `url[i..]`? Devolve o fim.
/// `^` casa um separador ou o fim da URL.
fn literal_at(lit: &[u8], url: &[u8], i: usize) -> Option<usize> {
    let mut at = i;
    for (k, c) in lit.iter().enumerate() {
        match url.get(at) {
            Some(u) if *c == b'^' && is_separator(*u) => at += 1,
            Some(u) if u == c && *c != b'^' => at += 1,
            None if *c == b'^' && lit[k..].iter().all(|c| *c == b'^') => return Some(at),
            _ => return None,
        }
    }
    Some(at)
}

/// Primeira posição a partir de `from` em que `lit` casa.
fn literal_find(lit: &[u8], url: &[u8], from: usize) -> Option<usize> {
    if lit.is_empty() {
        return Some(from);
    }
    let first = lit[0];
    let last = if first == b'^' {
        url.len()
    } else {
        url.len().checked_sub(1)?
    };
    (from..=last).find_map(|i| {
        if first != b'^' && url[i] != first {
            return None;
        }
        literal_at(lit, url, i)
    })
}

fn pattern_matches(p: &[u8], flags: u8, url: &[u8], host: (usize, usize)) -> bool {
    if flags & flag::HOST != 0 {
        // No começo do host ou depois de um ponto dele.
        let (s, e) = host;
        return (s..e)
            .filter(|i| *i == s || url[i - 1] == b'.')
            .any(|i| tail_matches(p, flags, url, i, true));
    }
    tail_matches(p, flags, url, 0, flags & flag::START != 0)
}

/// O padrão casa a partir de `at` (exatamente ali, se `anchored`)?
fn tail_matches(p: &[u8], flags: u8, url: &[u8], at: usize, anchored: bool) -> bool {
    let end_anchor = flags & flag::END != 0;
    let mut at = at;
    let mut pieces = p.split(|b| *b == b'*').peekable();
    let mut first = true;
    while let Some(lit) = pieces.next() {
        let fixed = first && anchored;
        first = false;
        let last = pieces.peek().is_none();
        if last && end_anchor {
            // O último trecho tem de terminar no fim da URL.
            let fits = |i: usize| i >= at && literal_at(lit, url, i) == Some(url.len());
            if fixed {
                return fits(at);
            }
            let Some(i) = url.len().checked_sub(lit.len()) else {
                // `^` final pode casar o próprio fim.
                return lit.ends_with(b"^") && fits(url.len() + 1 - lit.len());
            };
            return fits(i) || (lit.ends_with(b"^") && fits(i + 1));
        }
        let r = if fixed {
            literal_at(lit, url, at)
        } else {
            literal_find(lit, url, at)
        };
        match r {
            Some(e) => at = e,
            None => return false,
        }
    }
    true
}
