//! Sufixos públicos (versão compacta da Public Suffix List).
//!
//! Serve a duas coisas: impedir cookies de `Domain=com.br` (que valeriam
//! para todos os sites do sufixo) e saber o "site" (domínio registrável,
//! eTLD+1) de um host, para `SameSite` e para a partição do cache.
//!
//! A lista completa tem ~10 mil regras; aqui ficam os TLDs genéricos e de
//! país mais comuns, os segundos níveis do Brasil e de outros países que
//! usam o esquema `com.xx`, e as plataformas de hospedagem em que cada
//! subdomínio é de um dono diferente. Um TLD fora da lista conta como
//! sufixo (a regra `*` implícita da PSL).

/// Sufixos com mais de um rótulo (e plataformas compartilhadas).
const MULTI: &[&str] = &[
    // Brasil (registro.br)
    "com.br",
    "net.br",
    "org.br",
    "gov.br",
    "edu.br",
    "art.br",
    "blog.br",
    "eco.br",
    "eng.br",
    "ind.br",
    "inf.br",
    "jus.br",
    "leg.br",
    "mil.br",
    "mp.br",
    "nom.br",
    "ong.br",
    "psi.br",
    "rec.br",
    "srv.br",
    "tec.br",
    "tmp.br",
    "tur.br",
    "tv.br",
    "adv.br",
    "arq.br",
    "app.br",
    "dev.br",
    "log.br",
    "med.br",
    "odo.br",
    "seg.br",
    "wiki.br",
    "vlog.br",
    "emp.br",
    "agr.br",
    "esp.br",
    "etc.br",
    "far.br",
    "fot.br",
    "imb.br",
    "jor.br",
    "lel.br",
    "not.br",
    "ntr.br",
    "pro.br",
    "radio.br",
    "sp.gov.br",
    "rj.gov.br",
    "mg.gov.br",
    // Portugal e outros lusófonos
    "com.pt",
    "gov.pt",
    "org.pt",
    "edu.pt",
    "co.ao",
    "it.ao",
    "co.mz",
    // Reino Unido
    "co.uk",
    "org.uk",
    "me.uk",
    "ltd.uk",
    "plc.uk",
    "net.uk",
    "ac.uk",
    "gov.uk",
    "nhs.uk",
    "police.uk",
    "sch.uk",
    // América Latina
    "com.ar",
    "gob.ar",
    "net.ar",
    "org.ar",
    "edu.ar",
    "com.mx",
    "gob.mx",
    "org.mx",
    "edu.mx",
    "com.co",
    "gov.co",
    "net.co",
    "org.co",
    "edu.co",
    "com.pe",
    "gob.pe",
    "org.pe",
    "gob.cl",
    "com.uy",
    "gub.uy",
    "com.py",
    "com.bo",
    "com.ec",
    "com.ve",
    // Ásia e Oceania
    "co.jp",
    "ne.jp",
    "or.jp",
    "ac.jp",
    "go.jp",
    "com.au",
    "net.au",
    "org.au",
    "edu.au",
    "gov.au",
    "co.nz",
    "org.nz",
    "govt.nz",
    "ac.nz",
    "com.cn",
    "net.cn",
    "org.cn",
    "gov.cn",
    "edu.cn",
    "com.hk",
    "com.tw",
    "com.sg",
    "co.kr",
    "or.kr",
    "co.in",
    "net.in",
    "org.in",
    "gov.in",
    "ac.in",
    "co.id",
    "or.id",
    "com.my",
    "com.ph",
    "co.th",
    "in.th",
    "com.vn",
    "com.tr",
    "gov.tr",
    "co.il",
    "org.il",
    "ac.il",
    "com.sa",
    "com.eg",
    // África
    "co.za",
    "org.za",
    "gov.za",
    "ac.za",
    "com.ng",
    "co.ke",
    // Europa
    "com.es",
    "org.es",
    "gob.es",
    "com.fr",
    "asso.fr",
    "gouv.fr",
    "co.at",
    "or.at",
    "gv.at",
    "com.pl",
    "org.pl",
    "co.it",
    "com.ru",
    "com.ua",
    // Plataformas (PSL privada): cada subdomínio é um site.
    "github.io",
    "gitlab.io",
    "vercel.app",
    "netlify.app",
    "pages.dev",
    "workers.dev",
    "herokuapp.com",
    "appspot.com",
    "blogspot.com",
    "firebaseapp.com",
    "web.app",
    "cloudfront.net",
    "azurewebsites.net",
    "azurestaticapps.net",
    "s3.amazonaws.com",
    "fly.dev",
    "onrender.com",
    "glitch.me",
    "repl.co",
    "ngrok.io",
    "ngrok-free.app",
    "wordpress.com",
    "wixsite.com",
    "myshopify.com",
    "translate.goog",
    "r2.dev",
    "supabase.co",
    "railway.app",
    "deno.dev",
    "surge.sh",
    "now.sh",
];

/// `domain` (minúsculas, sem ponto final) é um sufixo público?
pub fn is_public_suffix(domain: &str) -> bool {
    let d = domain.trim_end_matches('.');
    if d.is_empty() {
        return true;
    }
    if is_ip(d) {
        return false;
    }
    !d.contains('.') || MULTI.contains(&d)
}

/// Sufixo público mais longo de `host`.
fn suffix_of(host: &str) -> &str {
    let mut best = host.rsplit('.').next().unwrap_or(host);
    let mut i = 0;
    while let Some(dot) = host[i..].find('.') {
        let cand = &host[i + dot + 1..];
        if cand.len() > best.len() && MULTI.contains(&cand) {
            best = cand;
            break;
        }
        i += dot + 1;
    }
    // O primeiro candidato achado da esquerda para a direita é o mais longo.
    best
}

/// Domínio registrável (eTLD+1) de `host`; o próprio host para IPs,
/// `localhost` e hosts que já são sufixos públicos.
pub fn registrable_domain(host: &str) -> String {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if is_ip(&host) || !host.contains('.') {
        return host;
    }
    let suffix = suffix_of(&host);
    if suffix.len() >= host.len() {
        return host;
    }
    let rest = &host[..host.len() - suffix.len() - 1];
    let label = rest.rsplit('.').next().unwrap_or(rest);
    format!("{label}.{suffix}")
}

/// Host é um endereço IP (v4, ou v6 entre colchetes)?
pub fn is_ip(host: &str) -> bool {
    host.starts_with('[') || host.parse::<std::net::Ipv4Addr>().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suffixes_and_sites() {
        assert!(is_public_suffix("com"));
        assert!(is_public_suffix("com.br"));
        assert!(is_public_suffix("github.io"));
        assert!(!is_public_suffix("tikritica.com"));
        assert!(!is_public_suffix("exemplo.com.br"));
        assert!(is_public_suffix("desconhecido"));
        assert_eq!(registrable_domain("a.b.exemplo.com.br"), "exemplo.com.br");
        assert_eq!(registrable_domain("www.atlastreino.com"), "atlastreino.com");
        assert_eq!(registrable_domain("api.atlastreino.com"), "atlastreino.com");
        assert_eq!(registrable_domain("eu.github.io"), "eu.github.io");
        assert_eq!(registrable_domain("x.eu.github.io"), "eu.github.io");
        assert_eq!(registrable_domain("127.0.0.1"), "127.0.0.1");
        assert_eq!(registrable_domain("localhost"), "localhost");
        assert_eq!(registrable_domain("com.br"), "com.br");
    }
}
