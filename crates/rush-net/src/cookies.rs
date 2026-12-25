//! Pote de cookies (RFC 6265bis): `Domain`, `Path`, `Expires`/`Max-Age`,
//! `Secure`, `HttpOnly`, `SameSite` (com `Lax` por padrão, como o Chrome),
//! prefixos `__Secure-`/`__Host-` e a lista de sufixos públicos.
//!
//! Os valores dos cookies nunca vão para o log.

use url::Url;

use crate::psl;

/// Cookies por domínio e no total (os tetos do Chrome).
const MAX_PER_DOMAIN: usize = 180;
const MAX_TOTAL: usize = 3300;
/// Nome + valor.
const MAX_NAME_VALUE: usize = 4096;
/// Validade máxima de um cookie (400 dias, RFC 6265bis).
const MAX_AGE_SECS: i64 = 400 * 86_400;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SameSite {
    /// Sem atributo: vale como `Lax` (o padrão do Chrome desde 2020).
    Unspecified,
    None,
    Lax,
    Strict,
}

#[derive(Clone, Debug)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    /// Domínio canônico (minúsculas, sem ponto inicial).
    pub domain: String,
    /// Sem atributo `Domain`: só o próprio host (não os subdomínios).
    pub host_only: bool,
    pub path: String,
    /// Expira em (segundos Unix). `None`: cookie de sessão.
    pub expires: Option<i64>,
    pub secure: bool,
    pub http_only: bool,
    pub same_site: SameSite,
    /// Site visitado (`https://exemplo.com`) a que o cookie pertence; vazio
    /// no cookie comum (CHIPS e isolamento de terceiros).
    pub partition: String,
    /// Criação (ms Unix) e ordem de chegada, para a ordem do cabeçalho.
    pub creation: i64,
    order: u64,
    pub last_access: i64,
}

/// Contexto de um pedido, para decidir o que enviar e o que aceitar.
#[derive(Clone, Copy, Debug)]
pub struct Context<'a> {
    /// Pela rede (`false`: `document.cookie`, que não vê `HttpOnly`).
    pub http: bool,
    /// O pedido é do mesmo site (esquema + domínio registrável) de quem
    /// pediu.
    pub same_site: bool,
    /// Navegação de nível superior (cookies `Lax` vão mesmo entre sites).
    pub top_level_nav: bool,
    /// Método seguro (`GET`/`HEAD`): condição do `Lax` entre sites.
    pub safe_method: bool,
    /// Site da página aberta (`https://exemplo.com`; vazio: origem opaca).
    pub top: &'a str,
    /// O que os cookies comuns fazem neste pedido.
    pub plain: Plain,
}

/// Cookies sem partição num pedido.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plain {
    Allow,
    /// Terceiros isolados: os que chegam ficam na partição do site aberto.
    Isolate,
    /// Terceiros bloqueados.
    Block,
}

impl<'a> Context<'a> {
    /// O contexto de `document.cookie` (mesmo site, sem `HttpOnly`).
    pub fn script(top: &'a str) -> Context<'a> {
        Context {
            http: false,
            same_site: true,
            top_level_nav: true,
            safe_method: true,
            top,
            plain: Plain::Allow,
        }
    }
}

#[derive(Default)]
pub struct CookieJar {
    cookies: Vec<Cookie>,
    seq: u64,
    /// Mudou algo que é persistido (cookies com validade).
    dirty: bool,
}

/// Origem segura para cookies: `https` ou o próprio computador.
fn secure_origin(url: &Url) -> bool {
    url.scheme() == "https" || matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
}

/// `host` casa com o domínio do cookie (ele mesmo ou um subdomínio).
pub fn domain_match(host: &str, domain: &str) -> bool {
    host == domain
        || (!psl::is_ip(host)
            && host.len() > domain.len()
            && host.ends_with(domain)
            && host.as_bytes()[host.len() - domain.len() - 1] == b'.')
}

fn path_match(req: &str, cookie: &str) -> bool {
    req == cookie
        || (req.starts_with(cookie)
            && (cookie.ends_with('/') || req.as_bytes().get(cookie.len()) == Some(&b'/')))
}

/// Caminho padrão: o "diretório" do caminho do pedido.
fn default_path(url: &Url) -> String {
    let p = url.path();
    if !p.starts_with('/') {
        return "/".into();
    }
    match p.rfind('/') {
        Some(0) | None => "/".into(),
        Some(i) => p[..i].to_string(),
    }
}

fn has_ctl(s: &str) -> bool {
    s.bytes().any(|b| (b < 0x20 && b != b'\t') || b == 0x7f)
}

impl CookieJar {
    pub fn new() -> CookieJar {
        CookieJar::default()
    }

    pub fn len(&self) -> usize {
        self.cookies.len()
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Todos os cookies guardados.
    pub fn list(&self) -> &[Cookie] {
        &self.cookies
    }

    /// Apaga os cookies que satisfazem `pred`. Devolve quantos saíram.
    pub fn remove_where(&mut self, pred: impl Fn(&Cookie) -> bool) -> usize {
        let before = self.cookies.len();
        self.cookies.retain(|c| !pred(c));
        let n = before - self.cookies.len();
        if n > 0 {
            self.dirty = true;
        }
        n
    }

    /// Apaga todos os cookies (marca para gravar o pote vazio).
    pub fn clear(&mut self) {
        self.cookies.clear();
        self.dirty = true;
    }

    /// Guarda o cookie de um `Set-Cookie` (ou `document.cookie = ...`)
    /// recebido de `url`. `now` em segundos Unix. `true` se mudou o pote.
    pub fn set(&mut self, url: &Url, header: &str, ctx: Context, now: i64) -> bool {
        let Some(c) = self.parse(url, header, ctx, now) else {
            return false;
        };
        self.store(c, url, ctx, now)
    }

    fn parse(&mut self, url: &Url, header: &str, ctx: Context, now: i64) -> Option<Cookie> {
        let host = url.host_str()?.to_ascii_lowercase();
        let mut parts = header.split(';');
        let pair = parts.next().unwrap_or("");
        let (name, value) = match pair.split_once('=') {
            Some((n, v)) => (n.trim_matches([' ', '\t']), v.trim_matches([' ', '\t'])),
            None => ("", pair.trim_matches([' ', '\t'])),
        };
        if (name.is_empty() && value.is_empty())
            || name.len() + value.len() > MAX_NAME_VALUE
            || has_ctl(name)
            || has_ctl(value)
        {
            return None;
        }
        // Sem nome, o valor inteiro volta ao servidor: não pode se passar
        // por um cookie de nome protegido.
        let low = value.to_ascii_lowercase();
        if name.is_empty() && (low.starts_with("__host-") || low.starts_with("__secure-")) {
            return None;
        }
        let mut max_age: Option<i64> = None;
        let mut expires: Option<i64> = None;
        let mut domain: Option<String> = None;
        let mut path: Option<String> = None;
        let (mut secure, mut http_only, mut same_site) = (false, false, SameSite::Unspecified);
        let mut partitioned = false;
        for attr in parts {
            let (k, v) = match attr.split_once('=') {
                Some((k, v)) => (k.trim(), v.trim()),
                None => (attr.trim(), ""),
            };
            if v.len() > 1024 {
                continue;
            }
            match k.to_ascii_lowercase().as_str() {
                "expires" => {
                    if let Some(t) = crate::date::parse(v) {
                        expires = Some(t);
                    }
                }
                "max-age" => {
                    let neg = v.starts_with('-');
                    let digits = if neg { &v[1..] } else { v };
                    if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                        // Número enorme: satura (vence o teto de 400 dias).
                        let n: i64 =
                            v.parse()
                                .unwrap_or(if neg { i64::MIN / 2 } else { i64::MAX / 2 });
                        max_age = Some(if n <= 0 {
                            i64::MIN / 2
                        } else {
                            now.saturating_add(n)
                        });
                    }
                }
                "domain" => {
                    domain = Some(v.trim_start_matches('.').to_ascii_lowercase());
                }
                "path" => {
                    path = (v.starts_with('/')).then(|| v.to_string());
                }
                "secure" => secure = true,
                "httponly" => http_only = true,
                "partitioned" => partitioned = true,
                "samesite" => {
                    same_site = match v.to_ascii_lowercase().as_str() {
                        "strict" => SameSite::Strict,
                        "lax" => SameSite::Lax,
                        "none" => SameSite::None,
                        _ => SameSite::Unspecified,
                    }
                }
                _ => {}
            }
        }
        // Max-Age vence Expires; validade limitada a 400 dias.
        let expires = max_age
            .or(expires)
            .map(|t| t.min(now.saturating_add(MAX_AGE_SECS)));
        let (domain, host_only) = match domain.filter(|d| !d.is_empty()) {
            Some(d) => {
                if psl::is_public_suffix(&d) {
                    if d != host {
                        return None;
                    }
                    (host.clone(), true)
                } else if !domain_match(&host, &d) {
                    return None;
                } else {
                    (d, false)
                }
            }
            None => (host.clone(), true),
        };
        if !ctx.http && http_only {
            return None;
        }
        if secure && !secure_origin(url) {
            return None;
        }
        // Cookies `SameSite` (inclusive o padrão `Lax`) não são aceitos de
        // respostas de outro site, salvo navegação de nível superior.
        if same_site != SameSite::None && !ctx.same_site && !ctx.top_level_nav {
            return None;
        }
        // `SameSite=None` exige `Secure` (Chrome).
        if same_site == SameSite::None && !secure {
            return None;
        }
        // `Partitioned` exige `Secure` (CHIPS).
        if partitioned && !secure {
            return None;
        }
        let partition = match ctx.plain {
            _ if partitioned => ctx.top,
            Plain::Allow => "",
            Plain::Isolate => ctx.top,
            Plain::Block => return None,
        };
        if partition.is_empty() && (partitioned || ctx.plain == Plain::Isolate) {
            return None;
        }
        let path = path.unwrap_or_else(|| default_path(url));
        let lname = name.to_ascii_lowercase();
        if lname.starts_with("__secure-") && !(secure && secure_origin(url)) {
            return None;
        }
        if lname.starts_with("__host-")
            && !(secure && secure_origin(url) && host_only && path == "/")
        {
            return None;
        }
        self.seq += 1;
        let ms = crate::date::now_ms();
        Some(Cookie {
            name: name.to_string(),
            value: value.to_string(),
            domain,
            host_only,
            path,
            expires,
            secure,
            http_only,
            same_site,
            partition: partition.to_string(),
            creation: ms,
            order: self.seq,
            last_access: ms,
        })
    }

    fn store(&mut self, mut c: Cookie, url: &Url, ctx: Context, now: i64) -> bool {
        // Uma origem sem TLS não sobrescreve um cookie `Secure`.
        if !c.secure && !secure_origin(url) {
            let shadows = self.cookies.iter().any(|o| {
                o.secure
                    && o.name == c.name
                    && o.partition == c.partition
                    && (domain_match(&o.domain, &c.domain) || domain_match(&c.domain, &o.domain))
                    && path_match(&c.path, &o.path)
            });
            if shadows {
                return false;
            }
        }
        let mut changed = false;
        if let Some(i) = self.cookies.iter().position(|o| {
            o.name == c.name
                && o.domain == c.domain
                && o.host_only == c.host_only
                && o.path == c.path
                && o.partition == c.partition
        }) {
            if self.cookies[i].http_only && !ctx.http {
                return false;
            }
            let old = self.cookies.remove(i);
            c.creation = old.creation;
            c.order = old.order;
            changed = true;
            if old.expires.is_some() {
                self.dirty = true;
            }
        }
        if c.expires.is_some_and(|t| t <= now) {
            return changed;
        }
        if c.expires.is_some() {
            self.dirty = true;
        }
        let (domain, partition) = (c.domain.clone(), c.partition.clone());
        self.cookies.push(c);
        self.evict(&domain, &partition, now);
        true
    }

    /// Tira os vencidos e respeita os tetos (sai o acessado há mais tempo).
    fn evict(&mut self, domain: &str, partition: &str, now: i64) {
        let same = |c: &Cookie| c.domain == domain && c.partition == partition;
        let before = self.cookies.len();
        self.cookies.retain(|c| c.expires.map_or(true, |t| t > now));
        loop {
            let in_domain = self.cookies.iter().filter(|c| same(c)).count();
            let over = if in_domain > MAX_PER_DOMAIN {
                Some(true)
            } else if self.cookies.len() > MAX_TOTAL {
                Some(false)
            } else {
                None
            };
            let Some(only_domain) = over else { break };
            let victim = self
                .cookies
                .iter()
                .enumerate()
                .filter(|(_, c)| !only_domain || same(c))
                .min_by_key(|(_, c)| (c.last_access, c.order))
                .map(|(i, _)| i);
            match victim {
                Some(i) => {
                    self.cookies.remove(i);
                }
                None => break,
            }
        }
        if self.cookies.len() != before {
            self.dirty = true;
        }
    }

    /// Valor do cabeçalho `Cookie` para um pedido a `url` (ou o texto de
    /// `document.cookie`, com `ctx.http = false`).
    pub fn get(&mut self, url: &Url, ctx: Context, now: i64) -> Option<String> {
        let host = url.host_str()?.to_ascii_lowercase();
        let path = url.path();
        let secure = secure_origin(url);
        let ms = crate::date::now_ms();
        let mut hits: Vec<&mut Cookie> = self
            .cookies
            .iter_mut()
            .filter(|c| {
                (if c.host_only {
                    host == c.domain
                } else {
                    domain_match(&host, &c.domain)
                }) && path_match(path, &c.path)
                    && (!c.secure || secure)
                    && (!c.http_only || ctx.http)
                    && if c.partition.is_empty() {
                        ctx.plain == Plain::Allow
                    } else {
                        c.partition == ctx.top
                    }
                    && c.expires.map_or(true, |t| t > now)
                    && (ctx.same_site
                        || match c.same_site {
                            SameSite::None => true,
                            SameSite::Lax | SameSite::Unspecified => {
                                ctx.top_level_nav && ctx.safe_method
                            }
                            SameSite::Strict => false,
                        })
            })
            .collect();
        if hits.is_empty() {
            return None;
        }
        hits.sort_by(|a, b| {
            b.path
                .len()
                .cmp(&a.path.len())
                .then(a.creation.cmp(&b.creation))
                .then(a.order.cmp(&b.order))
        });
        let mut out = String::new();
        for c in hits {
            c.last_access = ms;
            if !out.is_empty() {
                out.push_str("; ");
            }
            if !c.name.is_empty() {
                out.push_str(&c.name);
                out.push('=');
            }
            out.push_str(&c.value);
        }
        Some(out)
    }

    /// Texto para o disco (só cookies com validade; os de sessão morrem com
    /// o navegador).
    pub fn serialize(&mut self, now: i64) -> String {
        self.cookies.retain(|c| c.expires.map_or(true, |t| t > now));
        let mut out = String::from("# Rush cookies v1\n");
        for c in self.cookies.iter().filter(|c| c.expires.is_some()) {
            let ss = match c.same_site {
                SameSite::Unspecified => "u",
                SameSite::None => "n",
                SameSite::Lax => "l",
                SameSite::Strict => "s",
            };
            out.push_str(&format!(
                "{}\t{}\t{}\t{}\t{}\t{ss}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                c.domain,
                u8::from(c.host_only),
                escape(&c.path),
                u8::from(c.secure),
                u8::from(c.http_only),
                c.expires.unwrap_or(0),
                c.creation,
                c.last_access,
                escape(&c.name),
                escape(&c.value),
                escape(&c.partition),
            ));
        }
        self.dirty = false;
        out
    }

    /// Lê o que [`CookieJar::serialize`] gravou (linhas ruins são puladas).
    pub fn load(text: &str, now: i64) -> CookieJar {
        let mut jar = CookieJar::new();
        for line in text.lines() {
            if line.starts_with('#') || line.is_empty() {
                continue;
            }
            let f: Vec<&str> = line.split('\t').collect();
            // Os gravados antes das partições têm 11 campos.
            if f.len() != 11 && f.len() != 12 {
                continue;
            }
            let Ok(expires) = f[6].parse::<i64>() else {
                continue;
            };
            if expires <= now {
                continue;
            }
            jar.seq += 1;
            jar.cookies.push(Cookie {
                domain: f[0].to_string(),
                host_only: f[1] == "1",
                path: unescape(f[2]),
                secure: f[3] == "1",
                http_only: f[4] == "1",
                same_site: match f[5] {
                    "n" => SameSite::None,
                    "l" => SameSite::Lax,
                    "s" => SameSite::Strict,
                    _ => SameSite::Unspecified,
                },
                expires: Some(expires),
                creation: f[7].parse().unwrap_or(0),
                last_access: f[8].parse().unwrap_or(0),
                name: unescape(f[9]),
                value: unescape(f[10]),
                partition: f.get(11).map(|p| unescape(p)).unwrap_or_default(),
                order: jar.seq,
            });
        }
        jar
    }
}

fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '%' => o.push_str("%25"),
            '\t' => o.push_str("%09"),
            '\n' => o.push_str("%0A"),
            '\r' => o.push_str("%0D"),
            c => o.push(c),
        }
    }
    o
}

fn unescape(s: &str) -> String {
    s.replace("%09", "\t")
        .replace("%0A", "\n")
        .replace("%0D", "\r")
        .replace("%25", "%")
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    fn http(same_site: bool) -> Context<'static> {
        Context {
            http: true,
            same_site,
            top_level_nav: false,
            safe_method: true,
            top: "https://a.test",
            plain: Plain::Allow,
        }
    }

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn partitions_keep_third_parties_apart() {
        let mut j = CookieJar::new();
        let ad = u("https://ads.test/p");
        let on = |top: &'static str, plain| Context {
            top,
            plain,
            ..http(false)
        };
        let (a, b) = ("https://a.test", "https://b.test");
        // Isolado: cada site visitado tem o seu.
        for (top, v) in [(a, "id=1"), (b, "id=2")] {
            let h = format!("{v}; Secure; SameSite=None; Max-Age=600");
            assert!(j.set(&ad, &h, on(top, Plain::Isolate), NOW));
        }
        assert_eq!(j.len(), 2);
        let get = |j: &mut CookieJar, c| j.get(&ad, c, NOW).unwrap_or_default();
        assert_eq!(get(&mut j, on(a, Plain::Isolate)), "id=1");
        assert_eq!(get(&mut j, on(b, Plain::Isolate)), "id=2");
        assert_eq!(get(&mut j, on("https://c.test", Plain::Isolate)), "");
        // O próprio site aberto não vê os guardados nos outros.
        let own = Context {
            top: "https://ads.test",
            ..http(true)
        };
        assert_eq!(get(&mut j, own), "");
        assert!(j.set(&ad, "own=1; Secure; SameSite=None", own, NOW));
        assert_eq!(get(&mut j, on(a, Plain::Isolate)), "id=1");
        // Bloqueado: só `Partitioned` (CHIPS) entra e sai.
        let blocked = on("https://c.test", Plain::Block);
        assert!(!j.set(&ad, "x=1; Secure; SameSite=None", blocked, NOW));
        assert!(j.set(&ad, "x=1; Secure; SameSite=None; Partitioned", blocked, NOW));
        assert_eq!(get(&mut j, blocked), "x=1");
        assert!(!j.set(&ad, "y=1; SameSite=None; Partitioned", blocked, NOW));
        // Origem opaca não tem onde guardar.
        assert!(!j.set(
            &ad,
            "z=1; Secure; SameSite=None",
            on("", Plain::Isolate),
            NOW
        ));
        // A partição vai ao disco e volta; o formato antigo ainda abre.
        let text = j.serialize(NOW);
        let mut k = CookieJar::load(&text, NOW);
        assert_eq!(k.len(), 2);
        assert_eq!(get(&mut k, on(b, Plain::Isolate)), "id=2");
        let old = "a.test\t1\t/\t0\t0\tu\t1900000000\t1\t1\tn\tv\n";
        let mut k = CookieJar::load(old, NOW);
        assert_eq!(
            k.get(&u("https://a.test/"), http(true), NOW).as_deref(),
            Some("n=v")
        );
    }

    #[test]
    fn domain_path_and_host_only() {
        let mut j = CookieJar::new();
        let a = u("https://www.exemplo.com.br/conta/login");
        assert!(j.set(&a, "s=1; Path=/; Domain=.exemplo.com.br", http(true), NOW));
        assert!(j.set(&a, "h=2", http(true), NOW));
        assert!(
            !j.set(&a, "x=1; Domain=com.br", http(true), NOW),
            "sufixo público"
        );
        assert!(!j.set(&a, "x=1; Domain=outro.com", http(true), NOW));
        let ctx = http(true);
        assert_eq!(
            j.get(&u("https://api.exemplo.com.br/"), ctx, NOW)
                .as_deref(),
            Some("s=1")
        );
        // `h` tem caminho padrão /conta e é só do host.
        assert_eq!(
            j.get(&u("https://www.exemplo.com.br/conta/x"), ctx, NOW)
                .as_deref(),
            Some("h=2; s=1")
        );
        assert_eq!(
            j.get(&u("https://www.exemplo.com.br/contas"), ctx, NOW)
                .as_deref(),
            Some("s=1")
        );
    }

    #[test]
    fn expiry_secure_httponly_and_samesite() {
        let mut j = CookieJar::new();
        let a = u("https://a.com/");
        j.set(&a, "old=1; Max-Age=0", http(true), NOW);
        j.set(
            &a,
            "exp=1; Expires=Wed, 21 Oct 2015 07:28:00 GMT",
            http(true),
            NOW,
        );
        j.set(&a, "sec=1; Secure", http(true), NOW);
        j.set(&a, "ho=1; HttpOnly", http(true), NOW);
        j.set(&a, "none=1; SameSite=None; Secure", http(true), NOW);
        j.set(&a, "strict=1; SameSite=Strict", http(true), NOW);
        j.set(&a, "life=1; Max-Age=60", http(true), NOW);
        assert!(
            !j.set(&a, "bad=1; SameSite=None", http(true), NOW),
            "None sem Secure"
        );
        assert!(!j.set(&u("http://a.com/"), "s2=1; Secure", http(true), NOW));
        let all = j.get(&a, http(true), NOW).unwrap();
        assert_eq!(all, "sec=1; ho=1; none=1; strict=1; life=1");
        // document.cookie não vê HttpOnly; http:// não vê Secure.
        assert_eq!(
            j.get(&a, Context::script("https://a.test"), NOW).as_deref(),
            Some("sec=1; none=1; strict=1; life=1")
        );
        assert_eq!(
            j.get(&u("http://a.com/"), http(true), NOW).as_deref(),
            Some("ho=1; strict=1; life=1")
        );
        // Entre sites: só SameSite=None; navegação leva Lax também.
        assert_eq!(j.get(&a, http(false), NOW).as_deref(), Some("none=1"));
        let nav = Context {
            top_level_nav: true,
            ..http(false)
        };
        assert_eq!(
            j.get(&a, nav, NOW).as_deref(),
            Some("sec=1; ho=1; none=1; life=1")
        );
        // Vence com o tempo.
        assert!(!j.get(&a, http(true), NOW + 61).unwrap().contains("life"));
        // Script não sobrescreve HttpOnly.
        assert!(!j.set(&a, "ho=2", Context::script("https://a.test"), NOW));
        // Cookie Lax vindo de resposta de outro site é recusado.
        assert!(!j.set(&a, "x=1", http(false), NOW));
    }

    #[test]
    fn prefixes_and_persistence() {
        let mut j = CookieJar::new();
        let a = u("https://a.com/p/q");
        assert!(!j.set(&a, "__Host-x=1; Secure; Path=/p", http(true), NOW));
        assert!(j.set(&a, "__Host-x=1; Secure; Path=/", http(true), NOW));
        assert!(!j.set(&a, "__Secure-y=1", http(true), NOW));
        assert!(j.set(&a, "keep=a\tb%; Max-Age=3600", http(true), NOW));
        assert!(j.set(&a, "sess=1", http(true), NOW));
        assert!(j.is_dirty());
        let text = j.serialize(NOW);
        let mut back = CookieJar::load(&text, NOW);
        assert_eq!(back.len(), 1, "só o cookie com validade");
        assert_eq!(
            back.get(&u("https://a.com/p/"), http(true), NOW).as_deref(),
            Some("keep=a\tb%")
        );
    }
}
