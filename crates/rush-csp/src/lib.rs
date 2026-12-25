//! Content-Security-Policy (CSP Level 3), Subresource Integrity e
//! `X-Content-Type-Options: nosniff`.
//!
//! [`Policy`] guarda as políticas de um documento (dos cabeçalhos e dos
//! `<meta>`) e responde o que ele pode buscar e executar. Cada "não" vira uma
//! [`Violation`], que a página recebe como evento e o site como relatório;
//! uma política `Report-Only` só relata.

mod addr;
mod hash;
mod referrer;
mod source;

use std::collections::HashMap;
use std::sync::{Mutex, RwLock};

use addr::Url;
pub use hash::{digest, integrity_ok, Alg};
pub use referrer::Referrer;
use source::{list_allows, Flags};

/// Violações guardadas à espera da página (o resto só é barrado).
const MAX_PENDING: usize = 100;
/// Trecho do código barrado que vai no relatório (CSP3 § 5.3).
const SAMPLE: usize = 40;

/// Os documentos que estão em volta de um quadro podem embuti-lo?
/// `ancestors`: as URLs deles, do pai ao topo. `Err` diz qual regra barrou.
///
/// `frame-ancestors` (CSP) manda e, presente, desliga o `X-Frame-Options`
/// (CSP3 § 7.7.1); sem ele vale o `X-Frame-Options` (HTML § 7.4.7):
/// `SAMEORIGIN` confere todos os ancestrais, e valores em conflito barram.
pub fn may_embed(
    url: &str,
    csp: &[String],
    x_frame_options: &[String],
    ancestors: &[String],
) -> Result<(), String> {
    let url = &Url::parse(url).ok_or("endereço inválido")?;
    let parsed: Vec<Option<Url>> = ancestors.iter().map(|a| Url::parse(a)).collect();
    let mut decided = false;
    for policy in csp.iter().flat_map(|h| h.split(',')) {
        let p = Csp::parse(policy);
        let Some(list) = p.directives.get("frame-ancestors") else {
            continue;
        };
        decided = true;
        for a in &parsed {
            let ok = a.as_ref().is_some_and(|a| list_allows(list, a, url, false));
            if !ok {
                return Err(format!(
                    "a política de segurança (frame-ancestors) de {} não deixa esta página embuti-lo",
                    host_label(url)
                ));
            }
        }
    }
    if decided {
        return Ok(());
    }
    let values: std::collections::BTreeSet<String> = x_frame_options
        .iter()
        .flat_map(|v| v.split(','))
        .map(|v| v.trim().to_ascii_uppercase())
        .filter(|v| !v.is_empty())
        .collect();
    let known = |v: &str| matches!(v, "DENY" | "SAMEORIGIN" | "ALLOWALL");
    let deny = values.contains("DENY")
        // Valores diferentes ao mesmo tempo, algum deles válido: recusa.
        || (values.len() > 1 && values.iter().any(|v| known(v)))
        || (values.contains("SAMEORIGIN")
            && !parsed
                .iter()
                .all(|a| a.as_ref().is_some_and(|a| a.origin() == url.origin())));
    if deny {
        return Err(format!(
            "{} não deixa outras páginas embuti-lo (X-Frame-Options)",
            host_label(url)
        ));
    }
    Ok(())
}

/// As políticas `csp` da página `page` deixam um quadro dela ir para `url`?
pub fn allows_frame(policy: &[(bool, String)], url: &str, page: &str) -> bool {
    let (Some(u), Some(p)) = (Url::parse(url), Url::parse(page)) else {
        return true;
    };
    policy
        .iter()
        .filter(|(report_only, _)| !report_only)
        .flat_map(|(_, h)| h.split(','))
        .all(|one| Csp::parse(one).allows_url(Kind::Frame, &u, &p))
}

/// As listas `sources` ([`Policy::sources`]) deixam um redirecionamento
/// chegar a `url`? Para quem busca fora do processo do documento.
pub fn landing_ok(sources: &[String], url: &str, page: &str) -> bool {
    if sources.is_empty() {
        return true;
    }
    let Some(u) = Url::parse(url) else {
        return false;
    };
    let page = Url::parse(page).unwrap_or_else(nowhere);
    sources.iter().all(|l| {
        let list: Vec<String> = l.split_whitespace().map(str::to_string).collect();
        list_allows(&list, &u, &page, true)
    })
}

fn host_label(url: &Url) -> String {
    url.host.as_deref().unwrap_or("o site").to_string()
}

/// O que se vai buscar: decide a diretiva e aquelas em que ela cai.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Connect,
    Font,
    Frame,
    Image,
    Manifest,
    Media,
    Object,
    Script,
    Style,
    Worker,
}

impl Kind {
    /// A diretiva e as que valem na falta dela, em ordem.
    fn chain(self) -> &'static [&'static str] {
        match self {
            Kind::Connect => &["connect-src", "default-src"],
            Kind::Font => &["font-src", "default-src"],
            Kind::Frame => &["frame-src", "child-src", "default-src"],
            Kind::Image => &["img-src", "default-src"],
            Kind::Manifest => &["manifest-src", "default-src"],
            Kind::Media => &["media-src", "default-src"],
            Kind::Object => &["object-src", "default-src"],
            Kind::Script => &["script-src-elem", "script-src", "default-src"],
            Kind::Style => &["style-src-elem", "style-src", "default-src"],
            Kind::Worker => &["worker-src", "child-src", "script-src", "default-src"],
        }
    }
}

/// Código ou estilo escrito na própria página.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Inline {
    Script,
    /// `onclick="…"`.
    Handler,
    /// `javascript:…`.
    Navigation,
    Style,
    /// `style="…"`.
    StyleAttr,
}

impl Inline {
    fn chain(self) -> &'static [&'static str] {
        match self {
            Inline::Script | Inline::Navigation => Kind::Script.chain(),
            Inline::Handler => &["script-src-attr", "script-src", "default-src"],
            Inline::Style => Kind::Style.chain(),
            Inline::StyleAttr => &["style-src-attr", "style-src", "default-src"],
        }
    }
}

/// O que se sabe do elemento que pede um script ou uma folha.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Asker {
    pub nonce: String,
    pub integrity: String,
    /// Veio no HTML (e não de `createElement`): com `'strict-dynamic'`, só
    /// passa com nonce ou hash.
    pub parser_inserted: bool,
    /// `referrerpolicy` dele (`None`: a do documento).
    pub referrer: Option<Referrer>,
}

/// Uma política: um cabeçalho ou `<meta>`, até a vírgula.
#[derive(Clone, Debug, Default)]
pub struct Csp {
    directives: HashMap<String, Vec<String>>,
    text: String,
    report_only: bool,
}

impl Csp {
    /// Analisa um valor de cabeçalho `Content-Security-Policy`.
    pub fn parse(header: &str) -> Self {
        let mut directives: HashMap<String, Vec<String>> = HashMap::new();
        for raw in header.split(';') {
            let mut parts = raw.split_ascii_whitespace();
            let Some(name) = parts.next() else { continue };
            // A primeira ocorrência de uma diretiva vence.
            directives
                .entry(name.to_ascii_lowercase())
                .or_insert_with(|| parts.map(str::to_string).collect());
        }
        Self {
            directives,
            text: header.trim().to_string(),
            report_only: false,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.directives.is_empty()
    }

    /// `upgrade-insecure-requests` presente?
    pub fn upgrades_insecure(&self) -> bool {
        self.directives.contains_key("upgrade-insecure-requests")
    }

    /// Marcas da diretiva `sandbox`, se a política tem uma.
    pub fn sandbox(&self) -> Option<String> {
        self.directives.get("sandbox").map(|l| l.join(" "))
    }

    /// A diretiva que vale, na ordem de `chain`.
    fn effective(&self, chain: &[&str]) -> Option<&[String]> {
        chain
            .iter()
            .find_map(|d| self.directives.get(*d))
            .map(Vec::as_slice)
    }

    /// A política deixa `page` buscar `url` para `kind`, só pelo endereço?
    fn allows_url(&self, kind: Kind, url: &Url, page: &Url) -> bool {
        self.effective(kind.chain())
            .map_or(true, |l| list_allows(l, url, page, false))
    }

    /// [`Csp::allows_url`] com os endereços em texto.
    pub fn allows(&self, kind: Kind, url: &str, page: &str) -> bool {
        match (Url::parse(url), Url::parse(page)) {
            (Some(u), Some(p)) => self.allows_url(kind, &u, &p),
            _ => false,
        }
    }

    fn fetch(&self, kind: Kind, url: &Url, page: &Url, redirected: bool, by: &Asker) -> bool {
        let Some(list) = self.effective(kind.chain()) else {
            return true;
        };
        if matches!(kind, Kind::Script | Kind::Style) && source::has_nonce(list, &by.nonce) {
            return true;
        }
        if matches!(kind, Kind::Script | Kind::Worker) {
            let want = hash::parse(&by.integrity);
            let known =
                |w: &(Alg, &str)| source::hashes(list).any(|h| h.0 == w.0 && hash::same(h.1, w.1));
            if !want.is_empty() && want.iter().all(known) {
                return true;
            }
            if Flags::of(list).strict_dynamic {
                return !by.parser_inserted;
            }
        }
        list_allows(list, url, page, redirected)
    }

    fn inline(&self, kind: Inline, nonce: &str, code: &str) -> bool {
        let Some(list) = self.effective(kind.chain()) else {
            return true;
        };
        let f = Flags::of(list);
        let script = !matches!(kind, Inline::Style | Inline::StyleAttr);
        if f.unsafe_inline && !f.nonce_or_hash && !(script && f.strict_dynamic) {
            return true;
        }
        let element = matches!(kind, Inline::Script | Inline::Style);
        if element && source::has_nonce(list, nonce) {
            return true;
        }
        (element || f.unsafe_hashes)
            && source::hashes(list)
                .any(|(a, v)| digest(a, code.as_bytes()).is_some_and(|d| hash::same(&d, v)))
    }

    fn eval(&self, wasm: bool) -> bool {
        self.effective(&["script-src", "default-src"])
            .map_or(true, |l| {
                let f = Flags::of(l);
                f.unsafe_eval || (wasm && f.wasm_eval)
            })
    }

    /// `base-uri` e `form-action`, que não caem em `default-src`.
    fn target(&self, directive: &str, url: &Url, page: &Url) -> bool {
        self.directives
            .get(directive)
            .map_or(true, |l| list_allows(l, url, page, false))
    }
}

/// Uma regra descumprida (`SecurityPolicyViolationEvent`).
#[derive(Clone, Debug, PartialEq)]
pub struct Violation {
    pub document: String,
    pub blocked: String,
    pub directive: String,
    pub policy: String,
    pub sample: String,
    pub report_only: bool,
    /// Para onde a política manda relatar (`report-uri`), já absolutos.
    pub report_to: Vec<String>,
}

impl Violation {
    /// Corpo do relatório (`application/csp-report`, CSP3 § 5.3).
    pub fn report(&self) -> String {
        let field = |k: &str, v: &str| format!("{}:{}", quote(k), quote(v));
        let how = if self.report_only {
            "report"
        } else {
            "enforce"
        };
        format!(
            "{{\"csp-report\":{{{}}}}}",
            [
                field("document-uri", &self.document),
                field("violated-directive", &self.directive),
                field("effective-directive", &self.directive),
                field("original-policy", &self.policy),
                field("disposition", how),
                field("blocked-uri", &self.blocked),
                field("script-sample", &self.sample),
            ]
            .join(",")
        )
    }
}

/// Texto JSON entre aspas.
fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn nowhere() -> Url {
    Url::parse("about:blank").expect("endereço fixo")
}

/// As políticas em vigor num documento (ou worker).
#[derive(Debug)]
pub struct Policy {
    page: Url,
    list: RwLock<Vec<Csp>>,
    pending: Mutex<Vec<Violation>>,
    referrer: RwLock<Option<Referrer>>,
}

impl Policy {
    /// Sem regra nenhuma, para o documento `page`. `'self'` de um documento
    /// sem endereço próprio (`about:srcdoc`, `blob:`) é a origem de quem o
    /// fez: passe a URL dele.
    pub fn new(page: &str) -> Policy {
        let page = page.strip_prefix("blob:").unwrap_or(page);
        Policy {
            page: Url::parse(page).unwrap_or_else(nowhere),
            list: RwLock::new(Vec::new()),
            pending: Mutex::new(Vec::new()),
            referrer: RwLock::new(None),
        }
    }

    /// O endereço de `'self'` e a lista de cada política em vigor para
    /// `kind` (ver [`landing_ok`]).
    pub fn sources(&self, kind: Kind) -> (String, Vec<String>) {
        let lists = self.list.read().map_or_else(
            // Sem poder ler as regras, nada passa.
            |_| vec!["'none'".into()],
            |l| {
                l.iter()
                    .filter(|c| !c.report_only)
                    .filter_map(|c| c.effective(kind.chain()).map(|l| l.join(" ")))
                    .collect()
            },
        );
        (strip(&self.page, false), lists)
    }

    /// `Referrer-Policy` do documento (cabeçalho ou `<meta>`).
    pub fn referrer(&self) -> Option<Referrer> {
        self.referrer.read().ok().and_then(|r| *r)
    }

    pub fn set_referrer(&self, p: Referrer) {
        if let Ok(mut r) = self.referrer.write() {
            *r = Some(p);
        }
    }

    /// Com as políticas de uma resposta: `(só relata?, valor)`.
    pub fn with(page: &str, headers: &[(bool, String)]) -> Policy {
        let p = Policy::new(page);
        for (report_only, v) in headers {
            p.add(v, *report_only);
        }
        p
    }

    /// Os cabeçalhos de uma resposta que [`Policy::with`] entende.
    pub fn from_headers(headers: &[(String, String)]) -> Vec<(bool, String)> {
        headers
            .iter()
            .filter_map(|(k, v)| match k.to_ascii_lowercase().as_str() {
                "content-security-policy" => Some((false, v.clone())),
                "content-security-policy-report-only" => Some((true, v.clone())),
                _ => None,
            })
            .collect()
    }

    pub fn add(&self, header: &str, report_only: bool) {
        let Ok(mut l) = self.list.write() else { return };
        for one in header.split(',') {
            let mut c = Csp::parse(one);
            c.report_only = report_only;
            if !c.is_empty() {
                l.push(c);
            }
        }
    }

    /// `<meta http-equiv="Content-Security-Policy">`: estas três diretivas
    /// não valem ali (HTML § 4.2.5.3).
    pub fn add_meta(&self, content: &str) {
        let Ok(mut l) = self.list.write() else { return };
        for one in content.split(',') {
            let mut c = Csp::parse(one);
            for d in ["report-uri", "frame-ancestors", "sandbox"] {
                c.directives.remove(d);
            }
            if !c.is_empty() {
                l.push(c);
            }
        }
    }

    /// Há alguma política?
    pub fn any(&self) -> bool {
        self.list.read().is_ok_and(|l| !l.is_empty())
    }

    /// Pergunta a todas; as que dizem não viram violação, e só as que valem
    /// (não as `Report-Only`) barram.
    fn ask(
        &self,
        chain: &[&str],
        blocked: impl Fn() -> String,
        sample: &str,
        test: impl Fn(&Csp, &Url) -> bool,
    ) -> bool {
        let Ok(list) = self.list.read() else {
            return false;
        };
        let page = &self.page;
        let mut ok = true;
        for c in list.iter().filter(|c| !test(c, page)) {
            ok &= c.report_only;
            let Ok(mut q) = self.pending.lock() else {
                continue;
            };
            if q.len() >= MAX_PENDING {
                continue;
            }
            // O trecho só vai se a diretiva pede (`'report-sample'`).
            let wants = c
                .effective(chain)
                .is_some_and(|l| l.iter().any(|s| s.eq_ignore_ascii_case("'report-sample'")));
            let to = c.directives.get("report-uri");
            q.push(Violation {
                document: strip(page, false),
                blocked: blocked(),
                directive: chain[0].to_string(),
                policy: c.text.clone(),
                sample: match wants {
                    true => sample.chars().take(SAMPLE).collect(),
                    false => String::new(),
                },
                report_only: c.report_only,
                report_to: to
                    .into_iter()
                    .flatten()
                    .map(|u| page.join(u))
                    .filter(|u| u.starts_with("http"))
                    .collect(),
            });
        }
        ok
    }

    /// Pode buscar `url`? `redirected`: o endereço é o fim de um
    /// redirecionamento (o caminho não conta, para não o revelar).
    pub fn fetch(&self, kind: Kind, url: &str, redirected: bool, by: &Asker) -> bool {
        if !self.any() {
            return true;
        }
        let Some(u) = Url::parse(url) else {
            return false;
        };
        self.ask(
            kind.chain(),
            || strip(&u, redirected),
            "",
            |c, page| c.fetch(kind, &u, page, redirected, by),
        )
    }

    /// [`Policy::fetch`] sem anotar nada: para o que ainda é só um palpite.
    pub fn allows(&self, kind: Kind, url: &str, by: &Asker) -> bool {
        self.quiet(url, |c, u, page| c.fetch(kind, u, page, false, by))
    }

    /// [`Policy::base`] sem anotar nada.
    pub fn allows_base(&self, url: &str) -> bool {
        self.quiet(url, |c, u, page| c.target("base-uri", u, page))
    }

    fn quiet(&self, url: &str, test: impl Fn(&Csp, &Url, &Url) -> bool) -> bool {
        if !self.any() {
            return true;
        }
        let (Some(u), Ok(l)) = (Url::parse(url), self.list.read()) else {
            return false;
        };
        l.iter().all(|c| c.report_only || test(c, &u, &self.page))
    }

    /// `upgrade-insecure-requests`: o endereço seguro de `url`, se muda.
    pub fn upgraded(&self, url: &str) -> Option<String> {
        let secure = match url.split_once("://")? {
            ("http", rest) => format!("https://{rest}"),
            ("ws", rest) => format!("wss://{rest}"),
            _ => return None,
        };
        let on = |c: &Csp| !c.report_only && c.upgrades_insecure();
        let local = |h: &str| h == "localhost" || h.starts_with("127.") || h == "[::1]";
        let here = self.list.read().is_ok_and(|l| l.iter().any(on));
        (here && !local(Url::parse(url)?.host.as_deref()?)).then_some(secure)
    }

    /// As mesmas regras para um documento ou worker que não veio da rede.
    pub fn inherited(&self) -> Policy {
        Policy {
            page: self.page.clone(),
            list: RwLock::new(self.list.read().map(|l| l.clone()).unwrap_or_default()),
            pending: Mutex::new(Vec::new()),
            referrer: RwLock::new(self.referrer()),
        }
    }

    /// Pode executar (ou aplicar) `code`, escrito na página?
    pub fn inline(&self, kind: Inline, nonce: &str, code: &str) -> bool {
        self.ask(
            kind.chain(),
            || "inline".into(),
            code,
            |c, _| c.inline(kind, nonce, code),
        )
    }

    /// Pode transformar texto em código (`eval`, `new Function`)?
    pub fn eval(&self, code: &str) -> bool {
        let chain = &["script-src", "default-src"];
        self.ask(chain, || "eval".into(), code, |c, _| c.eval(false))
    }

    /// Pode compilar WebAssembly?
    pub fn wasm(&self) -> bool {
        let chain = &["script-src", "default-src"];
        self.ask(chain, || "wasm-eval".into(), "", |c, _| c.eval(true))
    }

    /// `<base href>` pode ser `url`?
    pub fn base(&self, url: &str) -> bool {
        self.target("base-uri", url)
    }

    /// Um formulário pode ir para `url`?
    pub fn form(&self, url: &str) -> bool {
        self.target("form-action", url)
    }

    fn target(&self, directive: &str, url: &str) -> bool {
        let Some(u) = Url::parse(url) else {
            return true;
        };
        self.ask(
            &[directive],
            || strip(&u, false),
            "",
            |c, page| c.target(directive, &u, page),
        )
    }

    /// Há violações à espera?
    pub fn pending(&self) -> bool {
        self.pending.lock().is_ok_and(|q| !q.is_empty())
    }

    /// As violações desde a última vez.
    pub fn take_violations(&self) -> Vec<Violation> {
        self.pending
            .lock()
            .map(|mut q| std::mem::take(&mut *q))
            .unwrap_or_default()
    }
}

/// Endereço como vai num relatório: sem fragmento nem senha, só o esquema se
/// não é da rede, e só a origem se veio de um redirecionamento.
fn strip(u: &Url, origin_only: bool) -> String {
    match (u.scheme.as_str(), origin_only) {
        ("http" | "https" | "ws" | "wss", true) => u.origin(),
        ("http" | "https" | "ws" | "wss" | "file", _) => u.href(),
        (s, _) => s.to_string(),
    }
}

/// Com `X-Content-Type-Options: nosniff`, um script precisa vir com um tipo
/// de JavaScript e uma folha com `text/css` (Fetch § 3.6).
pub fn nosniff_ok(kind: Kind, nosniff: &str, content_type: &str) -> bool {
    let first = nosniff.split(',').next().unwrap_or("").trim();
    if !first.eq_ignore_ascii_case("nosniff") {
        return true;
    }
    let mime = content_type.split(';').next().unwrap_or("").trim();
    let mime = mime.to_ascii_lowercase();
    match kind {
        Kind::Style => mime == "text/css",
        Kind::Script | Kind::Worker => is_javascript(&mime),
        _ => true,
    }
}

/// "JavaScript MIME type" (MIME Sniffing § 4.6), já em minúsculas.
pub fn is_javascript(mime: &str) -> bool {
    let Some((top, sub)) = mime.split_once('/') else {
        return false;
    };
    match top {
        "text" => {
            matches!(
                sub,
                "javascript"
                    | "ecmascript"
                    | "jscript"
                    | "livescript"
                    | "x-ecmascript"
                    | "x-javascript"
            ) || sub
                .strip_prefix("javascript1.")
                .is_some_and(|v| matches!(v, "0" | "1" | "2" | "3" | "4" | "5"))
        }
        "application" => matches!(
            sub,
            "javascript" | "ecmascript" | "x-ecmascript" | "x-javascript"
        ),
        _ => false,
    }
}

#[cfg(test)]
mod tests;
