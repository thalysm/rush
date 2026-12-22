use super::*;

fn engine(list: &str) -> Engine {
    let mut b = Builder::new();
    b.add_list(list);
    b.build()
}

fn site(h: &str) -> &str {
    let mut it = h.rmatch_indices('.');
    let n = if h.ends_with(".com.br") || h.ends_with(".co.uk") {
        2
    } else {
        1
    };
    it.nth(n).map_or(h, |(i, _)| &h[i + 1..])
}

fn host(u: &str) -> &str {
    let r = u.split_once("://").map_or(u, |x| x.1);
    &r[..r.find(['/', '?', ':']).unwrap_or(r.len())]
}

fn check(e: &Engine, url: &str, from: &str, kind: Kind) -> bool {
    e.check(&Request {
        url,
        host: host(url),
        site: site(host(url)),
        kind,
        source_host: from,
        source_site: site(from),
        no_generic: false,
    })
    .blocked()
}

fn img(e: &Engine, url: &str) -> bool {
    check(e, url, "pagina.com", Kind::Image)
}

#[test]
fn host_anchor_and_separator() {
    let e = engine("||ads.example.com^\n||track.net/pixel\n||exem.pl^path");
    assert!(img(&e, "https://ads.example.com/x.gif"));
    assert!(img(&e, "https://a.ads.example.com/"));
    assert!(img(&e, "https://ads.example.com:8080/"));
    assert!(img(&e, "https://ads.example.com"));
    assert!(!img(&e, "https://badads.example.com/"));
    assert!(!img(&e, "https://ads.example.com.evil.org/"));
    assert!(!img(&e, "https://x.org/?u=ads.example.com/"));
    assert!(img(&e, "http://cdn.track.net/pixel.gif?x"));
    assert!(!img(&e, "http://cdn.track.net/img"));
    assert!(img(&e, "http://exem.pl/path"));
}

#[test]
fn plain_wildcards_and_ends() {
    let e = engine(
        "/banner/*/img^\n|http://start.com/a\n.swf|\n&ad_type=\n-ad-300x|\n/ads/*.js|\nfoo^|",
    );
    assert!(img(&e, "http://x.com/banner/foo/img"));
    assert!(img(&e, "http://x.com/banner/foo/bar/img?x"));
    assert!(!img(&e, "http://x.com/banner/img"));
    assert!(!img(&e, "http://x.com/banner/foo/imgraph"));
    assert!(img(&e, "http://start.com/abc"));
    assert!(!img(&e, "http://x.com/?http://start.com/a"));
    assert!(img(&e, "http://x.com/a.swf"));
    assert!(!img(&e, "http://x.com/a.swf?b"));
    assert!(img(&e, "http://x.com/?q=1&ad_type=2"));
    assert!(img(&e, "http://x.com/ads/a/b.js"));
    assert!(!img(&e, "http://x.com/ads/a/b.jsx"));
    assert!(img(&e, "http://x.com/foo"));
    assert!(img(&e, "http://x.com/foo/"));
    assert!(!img(&e, "http://x.com/foo/b"));
    // Maiúsculas não importam; o fragmento não conta.
    assert!(img(&e, "http://X.com/A.SWF"));
    assert!(!img(&e, "http://x.com/#&ad_type="));
}

#[test]
fn types_parties_and_domains() {
    let e = engine(
        "||a.com^$script,third-party\n||b.com^$~image\n||c.com^$domain=x.com|~sub.x.com\n\
         ||d.com^$domain=~y.com\n||e.com^$first-party\n||f.com^$domain=google.*\n\
         *$image,domain=z.com,denyallow=ok.com",
    );
    assert!(check(&e, "https://a.com/s", "p.com", Kind::Script));
    assert!(!check(&e, "https://a.com/s", "p.com", Kind::Image));
    assert!(!check(&e, "https://a.com/s", "www.a.com", Kind::Script));
    assert!(!check(&e, "https://b.com/s", "p.com", Kind::Image));
    assert!(check(&e, "https://b.com/s", "p.com", Kind::Font));
    assert!(check(&e, "https://c.com/s", "www.x.com", Kind::Font));
    assert!(!check(&e, "https://c.com/s", "a.sub.x.com", Kind::Font));
    assert!(!check(&e, "https://c.com/s", "p.com", Kind::Font));
    assert!(check(&e, "https://d.com/s", "p.com", Kind::Font));
    assert!(!check(&e, "https://d.com/s", "y.com", Kind::Font));
    assert!(check(&e, "https://e.com/s", "www.e.com", Kind::Font));
    assert!(!check(&e, "https://e.com/s", "p.com", Kind::Font));
    assert!(check(&e, "https://f.com/s", "www.google.com.br", Kind::Xhr));
    assert!(!check(&e, "https://f.com/s", "notgoogle.com", Kind::Xhr));
    assert!(check(&e, "https://q.com/s", "z.com", Kind::Image));
    assert!(!check(&e, "https://i.ok.com/s", "z.com", Kind::Image));
    // Documento e janela só com o tipo pedido.
    assert!(!check(&e, "https://b.com/s", "p.com", Kind::Document));
    let e = engine("||pop.com^$popup\n||mal.com^$all");
    assert!(check(&e, "https://pop.com/", "p.com", Kind::Popup));
    assert!(!check(&e, "https://pop.com/", "p.com", Kind::Script));
    assert!(check(&e, "https://mal.com/", "p.com", Kind::Document));
}

#[test]
fn exceptions_important_and_badfilter() {
    let e = engine(
        "||ads.com^\n@@||ads.com/ok/$script\n||forte.com^$important\n@@||forte.com^\n\
         ||cancelada.com^$image\n||cancelada.com^$image,badfilter",
    );
    assert!(check(&e, "https://ads.com/x", "p.com", Kind::Script));
    assert!(!check(&e, "https://ads.com/ok/x", "p.com", Kind::Script));
    assert!(check(&e, "https://ads.com/ok/x", "p.com", Kind::Image));
    assert!(check(&e, "https://forte.com/", "p.com", Kind::Image));
    assert!(!check(&e, "https://cancelada.com/", "p.com", Kind::Image));
    let v = e.check(&Request {
        url: "https://ads.com/ok/x",
        host: "ads.com",
        site: "ads.com",
        kind: Kind::Script,
        source_host: "p.com",
        source_site: "p.com",
        no_generic: false,
    });
    let Verdict::Allow(n) = v else {
        panic!("{v:?}")
    };
    assert_eq!(e.rule_text(n), "@@||ads.com/ok/");
}

#[test]
fn regex_rules_and_match_case() {
    let e = engine("/^https?:\\/\\/[a-z]{5}\\.xyz\\/[0-9]+$/$script,third-party\n/BannerAd$match-case\n/quebrada(/");
    assert!(check(&e, "https://abcde.xyz/123", "p.com", Kind::Script));
    assert!(!check(&e, "https://abcde.xyz/12a", "p.com", Kind::Script));
    assert!(img(&e, "https://x.com/BannerAd"));
    assert!(!img(&e, "https://x.com/bannerad"));
    // `/quebrada(/` não é uma regex válida.
    assert_eq!(e.stats().skipped, 1);
}

#[test]
fn page_exceptions() {
    let e = engine(
        "||ads.com^\n@@||livre.com^$document\n@@||semcos.com^$elemhide\n@@||gen.com/a$generichide\n\
         @@||gb.com^$genericblock\n||gb-ad.com^$domain=gb.com\n@@||ads.com^$script",
    );
    let f = |u: &str| e.page_flags(u, host(u), site(host(u)));
    assert!(f("https://www.livre.com/").allow_all);
    assert!(!f("https://ads.com/").allow_all);
    assert!(f("https://semcos.com/x").no_cosmetic);
    assert!(f("https://gen.com/a/b").no_generic_hide);
    assert!(!f("https://gen.com/b").no_generic_hide);
    assert!(f("https://gb.com/").no_generic_block);
    let r = |url: &'static str| {
        e.check(&Request {
            url,
            host: host(url),
            site: site(host(url)),
            kind: Kind::Image,
            source_host: "gb.com",
            source_site: "gb.com",
            no_generic: true,
        })
        .blocked()
    };
    assert!(!r("https://ads.com/x"));
    assert!(r("https://gb-ad.com/x"));
}

#[test]
fn cosmetic_rules() {
    let e = engine(
        "##.banner\n##div#topo-ad > img\n##[data-ad]\nx.com##.so-aqui\nx.com,~y.x.com##.menos-y\n\
         ~z.com##.menos-z\nw.com#@#.banner\n###id-ad\nx.com##.caixa:style(margin: 0 !important)\n\
         x.com##.a:has-text(Ad)\nx.com##+js(aopr, foo)\nx.com##div:-abp-has(> .ad)\n#@#.nunca\n##.nunca\n\
         google.*##.g\nx.com##.fuga{} body{display:none}\nx.com##.u:style(background:url(//evil))",
    );
    let none = PageFlags::default();
    let g = |h: &str, names: &[u32]| e.generic_css(h, site(h), none, names);
    assert_eq!(
        g("p.com", &[class_key("banner")]),
        ".banner{display:none!important}\n"
    );
    assert_eq!(g("w.com", &[class_key("banner")]), "");
    assert!(g("p.com", &[id_key("topo-ad")]).contains("div#topo-ad > img"));
    assert_eq!(g("p.com", &[id_key("banner"), class_key("nunca")]), "");
    assert_eq!(g("z.com", &[class_key("menos-z")]), "");
    assert!(g("p.com", &[class_key("menos-z")]).contains(".menos-z"));
    let s = e.specific_css("www.x.com", "x.com", none);
    for w in [
        ".so-aqui{",
        ".menos-y{",
        ".caixa{margin: 0 !important}",
        "div:has(> .ad){",
        "[data-ad]{",
    ] {
        assert!(s.contains(w), "{w} em {s}");
    }
    for w in ["fuga", "evil", "has-text", "js("] {
        assert!(!s.contains(w), "{w}");
    }
    assert!(!e.specific_css("y.x.com", "x.com", none).contains("menos-y"));
    assert!(e
        .specific_css("www.google.com.br", "google.com.br", none)
        .contains(".g{"));
    let off = PageFlags {
        no_cosmetic: true,
        ..none
    };
    assert_eq!(e.specific_css("x.com", "x.com", off), "");
}

#[test]
fn list_syntax_corners() {
    let mut b = Builder::new();
    let inc = b.add_list(
        "[Adblock Plus 2.0]\r\n! Title: Teste\r\n! Expires: 4 days (update frequency)\r\n\
         0.0.0.0 host-file.com # c\r\n127.0.0.1 localhost\r\n# comentário\r\npuro.net\r\n\
         !#if env_mobile\r\n||so-celular.com^\r\n!#else\r\n||mesa.com^\r\n!#endif\r\n\
         !#include mais.txt\r\n*\r\n||x.com^$csp=script-src 'none'\r\n$removeparam=utm\r\n",
    );
    assert_eq!(inc, ["mais.txt"]);
    let e = b.build();
    assert!(img(&e, "http://host-file.com/a"));
    assert!(img(&e, "http://www.puro.net/a"));
    assert!(img(&e, "http://mesa.com/a"));
    assert!(!img(&e, "http://so-celular.com/a"));
    assert!(!img(&e, "http://x.com/a"));
    assert!(!img(&e, "http://localhost/a"));
    let i = list_info("! Title: EasyList\n! Expires: 4 days (update frequency)\n||a.com^");
    assert_eq!(
        (i.title.as_deref(), i.expires_hours, i.valid),
        (Some("EasyList"), Some(96), true)
    );
    assert_eq!(list_info("! Expires: 12 hours").expires_hours, Some(12));
    assert!(!list_info("<!doctype html><title>404</title>").valid);
}

#[test]
fn hostile_input_does_not_panic() {
    let mut seed = 0x1234_5678u32;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    let bits = [
        "||", "|", "*", "^", "$", "##", "#@#", "@@", "/", "a", "ad.com", ",", "domain=", "~", "é",
        "script", ":style(", ")", "[", "\\", "\"", ".x", "#y", "{", "0.0.0.0 ", "!#if ", "=", " ",
    ];
    let mut list = String::new();
    for _ in 0..20_000 {
        for _ in 0..next() % 8 {
            list.push_str(bits[next() as usize % bits.len()]);
        }
        list.push('\n');
    }
    let e = engine(&list);
    for u in [
        "",
        "a",
        "http://",
        "https://ad.com/é",
        "http://ad.com:80/@x",
        "data:,x",
        "://",
    ] {
        let _ = img(&e, u);
        let _ = e.page_flags(u, host(u), site(host(u)));
        let _ = e.specific_css(host(u), site(host(u)), PageFlags::default());
    }
}

/// Medição com listas reais (não versionadas): `RUSH_FILTER_LISTS` é a pasta.
#[test]
#[ignore = "mede com listas baixadas à mão"]
fn bench_real_lists() {
    let dir = std::env::var("RUSH_FILTER_LISTS").expect("RUSH_FILTER_LISTS");
    let mut b = Builder::new();
    let t = std::time::Instant::now();
    for f in std::fs::read_dir(dir).unwrap() {
        let p = f.unwrap().path();
        if p.extension().is_some_and(|e| e == "txt") {
            b.add_list(&std::fs::read_to_string(&p).unwrap());
        }
    }
    let read = t.elapsed();
    let e = b.build();
    println!(
        "leitura {read:?}, montagem {:?}, {:?}",
        t.elapsed() - read,
        e.stats()
    );
    let urls = [
        ("https://www.googletagmanager.com/gtm.js?id=GTM-ABC", Kind::Script, true),
        ("https://securepubads.g.doubleclick.net/tag/js/gpt.js", Kind::Script, true),
        ("https://www.google-analytics.com/analytics.js", Kind::Script, true),
        ("https://static.chartbeat.com/js/chartbeat.js", Kind::Script, true),
        ("https://s3.glbimg.com/v1/AUTH_abc/jornalismo/2026/foto-grande-de-exemplo.jpg", Kind::Image, false),
        ("https://upload.wikimedia.org/wikipedia/commons/thumb/a/a9/Example.jpg/800px-Example.jpg", Kind::Image, false),
        ("https://cdn.jsdelivr.net/npm/react@18.2.0/umd/react.production.min.js", Kind::Script, false),
        ("https://ichef.bbci.co.uk/news/976/cpsprodpb/1234/production/_128.jpg.webp", Kind::Image, false),
        ("https://fonts.gstatic.com/s/roboto/v30/KFOmCnqEu92Fr1Mu4mxK.woff2", Kind::Font, false),
        ("https://api.exemplo.com.br/v2/produtos?pagina=1&ordem=preco&filtro=categoria%3Alivros", Kind::Xhr, false),
    ];
    for (u, k, want) in urls {
        let r = Request {
            url: u,
            host: host(u),
            site: site(host(u)),
            kind: k,
            source_host: "noticias.exemplo.com.br",
            source_site: "exemplo.com.br",
            no_generic: false,
        };
        let v = e.check(&r);
        println!(
            "{u}: {v:?} {}",
            if let Verdict::Block(n) | Verdict::Allow(n) = v {
                e.rule_text(n)
            } else {
                String::new()
            }
        );
        assert_eq!(v.blocked(), want, "{u}");
    }
    let l = e.net.loose();
    println!(
        "soltas: {:?}; {:?}",
        l.each_ref().map(Vec::len),
        &l[0][..l[0].len().min(40)]
    );
    // O melhor de várias rodadas: a máquina pode estar ocupada.
    const N: usize = 2_000;
    let mut best = f64::MAX;
    for _ in 0..50 {
        let t = std::time::Instant::now();
        for i in 0..N {
            let (u, k, want) = urls[i % urls.len()];
            assert_eq!(check(&e, u, "noticias.exemplo.com.br", k), want);
        }
        best = best.min(t.elapsed().as_secs_f64() * 1e6 / N as f64);
    }
    println!("{best:.2} µs por pedido");
    let t = std::time::Instant::now();
    let f = e.page_flags("https://g1.globo.com/", "g1.globo.com", "globo.com");
    let css = e.specific_css("g1.globo.com", "globo.com", f);
    println!(
        "página: {:?}, folha de {} bytes, {f:?}",
        t.elapsed(),
        css.len()
    );
}
