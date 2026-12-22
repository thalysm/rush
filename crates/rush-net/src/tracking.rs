//! Parâmetros de rastreamento em endereços (`utm_source`, `fbclid`,
//! `gclid`...): identificam a campanha ou o clique, e a página abre igual
//! sem eles. O resto do endereço fica byte a byte como estava.

/// Nomes inteiros, em qualquer site.
const NAMES: &[&str] = &[
    // Google
    "gclid",
    "gclsrc",
    "dclid",
    "gbraid",
    "wbraid",
    "srsltid",
    "gad_source",
    "gad_campaignid",
    "_ga",
    "_gl",
    // Meta
    "fbclid",
    "igshid",
    "igsh",
    // Microsoft, Yandex, X, TikTok, Pinterest, LinkedIn, Snapchat, Reddit
    "msclkid",
    "yclid",
    "ysclid",
    "twclid",
    "ttclid",
    "epik",
    "li_fat_id",
    "sccid",
    "rdt_cid",
    // E-mail e automação de marketing
    "mc_cid",
    "mc_eid",
    "mkt_tok",
    "_hsenc",
    "_hsmi",
    "__hssc",
    "__hstc",
    "__hsfp",
    "hsctatracking",
    "vero_conv",
    "vero_id",
    "oly_anon_id",
    "oly_enc_id",
    "ml_subscriber",
    "ml_subscriber_hash",
    "wickedid",
    "rb_clickid",
    "_openstat",
    "_branch_match_id",
];

/// Começos de nome, em qualquer site.
const PREFIXES: &[&str] = &["utm_", "hsa_", "mtm_", "pk_"];

/// Nomes que só rastreiam em certos sites (noutro, podem ser do conteúdo).
const PER_SITE: &[(&str, &[&str])] = &[
    ("youtube.com", &["si", "pp"]),
    ("youtu.be", &["si"]),
    ("spotify.com", &["si"]),
    ("instagram.com", &["ig_rid", "ig_mid"]),
    (
        "facebook.com",
        &["mibextid", "rdid", "__tn__", "__cft__[0]"],
    ),
    ("twitter.com", &["ref_src", "ref_url"]),
    ("x.com", &["ref_src", "ref_url"]),
];

/// Sites onde o parâmetro faz a página funcionar (cancelar a inscrição).
const NEEDED: &[(&str, &str)] = &[("list-manage.com", "mc_eid"), ("mailchimp.com", "mc_eid")];

fn on_site(host: &str, site: &str) -> bool {
    host == site
        || host
            .strip_suffix(site)
            .is_some_and(|rest| rest.ends_with('.'))
}

fn is_tracking(host: &str, name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    if NEEDED.iter().any(|(s, p)| *p == n && on_site(host, s)) {
        return false;
    }
    NAMES.contains(&n.as_str())
        || PREFIXES.iter().any(|p| n.starts_with(p))
        || PER_SITE
            .iter()
            .any(|(s, names)| names.contains(&n.as_str()) && on_site(host, s))
}

/// `url` sem os parâmetros de rastreamento; `None` se não havia nenhum.
pub fn strip(url: &str) -> Option<String> {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return None;
    }
    let (rest, fragment) = match url.find('#') {
        Some(i) => url.split_at(i),
        None => (url, ""),
    };
    let (base, query) = rest.split_once('?')?;
    let parsed = url::Url::parse(url).ok()?;
    let host = parsed.host_str()?;
    let mut removed = false;
    let kept: Vec<&str> = query
        .split('&')
        .filter(|p| {
            let name = p.split('=').next().unwrap_or("");
            let name = if name.contains('%') {
                url::form_urlencoded::parse(name.as_bytes())
                    .next()
                    .map(|(k, _)| k.into_owned())
                    .unwrap_or_default()
            } else {
                name.to_string()
            };
            let t = is_tracking(host, &name);
            removed |= t;
            !t
        })
        .collect();
    if !removed {
        return None;
    }
    let sep = if kept.is_empty() { "" } else { "?" };
    Some(format!("{base}{sep}{}{fragment}", kept.join("&")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_only_the_trackers() {
        let s = |u: &str| strip(u).unwrap_or_else(|| u.to_string());
        assert_eq!(
            s("https://a.com/p?utm_source=x&id=7&fbclid=abc#t"),
            "https://a.com/p?id=7#t"
        );
        assert_eq!(s("https://a.com/?gclid=1"), "https://a.com/");
        assert_eq!(
            s("https://a.com/?UTM_Medium=1&q=a+b%20c&q=2"),
            "https://a.com/?q=a+b%20c&q=2"
        );
        assert_eq!(s("https://a.com/?utm%5Fid=1&x"), "https://a.com/?x");
        // Nada a tirar: o endereço nem é refeito.
        for u in [
            "https://a.com/?si=1&t=2",
            "https://a.com/?next=https%3A%2F%2Fb.com%2F%3Futm_source%3D1",
            "https://a.com/?q=gclid",
            "https://a.com/p#?utm_source=1",
            "https://a.com/?",
            "about:config?utm_source=1",
            "https://x.us1.list-manage.com/unsubscribe?u=1&mc_eid=2",
        ] {
            assert_eq!(strip(u), None, "{u}");
        }
        assert_eq!(
            s("https://www.youtube.com/watch?v=abc&si=xyz&t=10"),
            "https://www.youtube.com/watch?v=abc&t=10"
        );
        assert_eq!(strip("https://notyoutube.com/?si=1"), None);
    }
}
