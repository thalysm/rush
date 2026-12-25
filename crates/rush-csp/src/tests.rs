use super::*;

fn u(s: &str) -> Url {
    Url::parse(s).unwrap()
}

#[test]
fn embedding_rules_follow_frame_ancestors_then_x_frame_options() {
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let page = u("https://widget.test/x");
    let may = |csp: &[&str], xfo: &[&str], anc: &[&str]| {
        may_embed(&page.href(), &s(csp), &s(xfo), &s(anc)).is_ok()
    };
    let out = &["https://site.com/a"][..];
    assert!(may(&[], &[], out));
    assert!(!may(&[], &["DENY"], out));
    assert!(!may(&[], &["SameOrigin"], out));
    assert!(may(&[], &["sameorigin"], &["https://widget.test/"]));
    // Todos os ancestrais contam, não só o pai.
    assert!(!may(
        &[],
        &["SAMEORIGIN"],
        &["https://widget.test/", "https://site.com/"]
    ));
    assert!(!may(&[], &["SAMEORIGIN, ALLOWALL"], out));
    assert!(
        may(&[], &["ALLOW-FROM https://x.com"], out),
        "valor desconhecido"
    );
    // frame-ancestors presente desliga o X-Frame-Options.
    assert!(may(&["frame-ancestors https://site.com"], &["DENY"], out));
    assert!(!may(&["frame-ancestors 'none'"], &[], out));
    assert!(!may(&["frame-ancestors 'self'"], &[], out));
    assert!(may(&["frame-ancestors https://*.b.com https:"], &[], out));
    assert!(!may(
        &["default-src 'none', frame-ancestors a.com"],
        &[],
        out
    ));
    // Sem ser uma das duas, uma política qualquer não barra.
    assert!(may(&["default-src 'none'"], &[], out));
    // Porta: sem dizer, só a padrão.
    let local = &["http://localhost:81/"][..];
    assert!(!may(&["frame-ancestors http://localhost"], &[], local));
    assert!(may(&["frame-ancestors http://localhost:81"], &[], local));
    assert!(may(&["frame-ancestors http://localhost:*"], &[], local));
    let c = Csp::parse("default-src 'self'; child-src https://a.com");
    assert!(c.allows_url(Kind::Frame, &u("https://a.com/f"), &page));
    assert!(!c.allows_url(Kind::Frame, &u("https://b.com/f"), &page));
    assert!(!Csp::parse("frame-src 'none'").allows_url(Kind::Frame, &page, &page));
    assert_eq!(
        Csp::parse("sandbox allow-scripts").sandbox().as_deref(),
        Some("allow-scripts")
    );
}

/// `list` deixa uma página de `https://app.test` buscar `url`?
fn img(list: &str, url: &str) -> bool {
    Csp::parse(&format!("img-src {list}")).allows(Kind::Image, url, "https://app.test/p")
}

#[test]
fn sources_match_like_the_spec() {
    assert!(img("'self'", "https://app.test/a.png"));
    assert!(img("'self'", "wss://app.test/s"));
    assert!(!img("'self'", "http://app.test/a.png"));
    assert!(!img("'self'", "https://app.test:8443/a.png"));
    assert!(!img("'self'", "https://x.app.test/a.png"));
    assert!(!img("'none'", "https://app.test/a.png"));
    assert!(!img("", "https://app.test/a.png"));
    assert!(img("*", "https://b.test/"));
    assert!(!img("*", "data:image/png,x"));
    assert!(img("* data:", "data:image/png,x"));
    assert!(img("https:", "https://b.test/x"));
    assert!(!img("https:", "http://b.test/x"));
    // Sem esquema vale o da página.
    assert!(img("cdn.test", "https://cdn.test/x"));
    assert!(!img("cdn.test", "http://cdn.test/x"));
    assert!(img("http://cdn.test", "https://cdn.test/x"));
    assert!(img("http://cdn.test:80", "https://cdn.test/x"));
    assert!(img("*.cdn.test", "https://a.b.CDN.test/x"));
    assert!(!img("*.cdn.test", "https://cdn.test/x"));
    assert!(!img("*.cdn.test", "https://evilcdn.test/x"));
    assert!(img("https://*:8443", "https://z.test:8443/"));
    // Caminho: pasta com `/` no fim, exato sem.
    assert!(img("cdn.test/a/", "https://cdn.test/a/b.png"));
    assert!(!img("cdn.test/a", "https://cdn.test/a/b.png"));
    assert!(img("cdn.test/a%20b.png", "https://cdn.test/a%20b.png"));
    let p = Policy::with(
        "https://app.test/",
        &[(false, "img-src cdn.test/a/".into())],
    );
    let by = Asker::default();
    assert!(!p.fetch(Kind::Image, "https://cdn.test/z", false, &by));
    assert!(p.fetch(Kind::Image, "https://cdn.test/z", true, &by));
}

#[test]
fn directives_fall_back_in_order() {
    let c = Csp::parse("default-src 'none'; script-src https://s.test; child-src https://c.test");
    let ok = |k, url| c.allows(k, url, "https://app.test/");
    assert!(ok(Kind::Script, "https://s.test/a.js"));
    assert!(ok(Kind::Worker, "https://c.test/w.js"));
    assert!(!ok(Kind::Worker, "https://s.test/w.js"));
    assert!(ok(Kind::Frame, "https://c.test/"));
    assert!(!ok(Kind::Connect, "https://s.test/"));
}

#[test]
fn nonces_hashes_and_strict_dynamic() {
    let strict =
        "script-src 'nonce-aBc' 'strict-dynamic' 'unsafe-inline' https: ; object-src 'none'";
    let p = Policy::with("https://app.test/", &[(false, strict.into())]);
    let by = |nonce: &str, parser: bool| Asker {
        nonce: nonce.into(),
        parser_inserted: parser,
        ..Asker::default()
    };
    let url = "https://cdn.test/a.js";
    assert!(p.fetch(Kind::Script, url, false, &by("aBc", true)));
    assert!(!p.fetch(Kind::Script, url, false, &by("", true)));
    assert!(!p.fetch(Kind::Script, url, false, &by("abc", true)));
    assert!(p.fetch(Kind::Script, url, false, &by("", false)));
    assert!(p.inline(Inline::Script, "aBc", "x()"));
    assert!(!p.inline(Inline::Script, "", "x()"));
    assert!(!p.inline(Inline::Handler, "", "x()"));
    // Navegador antigo entenderia o `'unsafe-inline'`; sozinho ele vale.
    let old = Policy::with(
        "https://app.test/",
        &[(false, "script-src 'unsafe-inline'".into())],
    );
    assert!(old.inline(Inline::Script, "", "x()") && old.inline(Inline::Handler, "", "x()"));
    assert!(!old.eval("1") && !old.wasm());
    assert!(old.take_violations().len() == 2);
}

#[test]
#[cfg(windows)]
fn hashes_allow_exact_code() {
    let h = format!("'sha256-{}'", digest(Alg::Sha256, b"go()").unwrap());
    let p = |d: &str| Policy::with("https://a.test/", &[(false, format!("script-src {d}"))]);
    assert!(p(&h).inline(Inline::Script, "", "go()"));
    assert!(!p(&h).inline(Inline::Script, "", "go() "));
    assert!(!p(&h).inline(Inline::Handler, "", "go()"));
    assert!(p(&format!("{h} 'unsafe-hashes'")).inline(Inline::Handler, "", "go()"));
    let by = Asker {
        integrity: h.trim_matches('\'').into(),
        ..Asker::default()
    };
    assert!(p(&h).fetch(Kind::Script, "https://x.test/a.js", false, &by));
}

#[test]
fn report_only_tells_but_does_not_block() {
    let p = Policy::with(
        "https://a.test/p?q#f",
        &[(
            true,
            "script-src 'self' 'report-sample'; report-uri /csp".into(),
        )],
    );
    assert!(p.inline(Inline::Script, "", "alert(\"oi\")"));
    let v = p.take_violations();
    assert_eq!(v.len(), 1);
    assert!(v[0].report_only);
    assert_eq!(v[0].blocked, "inline");
    assert_eq!(v[0].directive, "script-src-elem");
    assert_eq!(v[0].document, "https://a.test/p?q");
    assert_eq!(v[0].report_to, ["https://a.test/csp"]);
    assert!(v[0]
        .report()
        .contains("\"script-sample\":\"alert(\\\"oi\\\")\""));
    assert!(p.take_violations().is_empty());
    p.add("img-src b.test", false);
    assert!(!p.fetch(
        Kind::Image,
        "https://u:s@c.test/x#y",
        false,
        &Asker::default()
    ));
    assert_eq!(p.take_violations()[0].blocked, "https://c.test/x");
}

#[test]
fn meta_base_and_form_rules() {
    let p = Policy::new("https://a.test/");
    p.add_meta("sandbox; report-uri /x");
    assert!(!p.any());
    p.add_meta("base-uri 'self'; form-action 'self' https://pay.test");
    assert!(p.base("https://a.test/x/") && !p.base("https://b.test/"));
    assert!(p.form("https://pay.test/") && !p.form("https://b.test/"));
    // `default-src` não vale para estas.
    let d = Policy::with("https://a.test/", &[(false, "default-src 'none'".into())]);
    assert!(d.base("https://b.test/") && d.form("https://b.test/"));
}

#[test]
fn guesses_leave_no_trace_and_upgrades_skip_this_machine() {
    let rules = "img-src 'self'; base-uri 'none'; upgrade-insecure-requests";
    let p = Policy::with("https://a.test/", &[(false, rules.into())]);
    let by = Asker::default();
    assert!(p.allows(Kind::Image, "https://a.test/x", &by));
    assert!(!p.allows(Kind::Image, "https://b.test/x", &by));
    assert!(!p.allows_base("https://a.test/"));
    assert!(p.take_violations().is_empty());
    let up = |u: &str| p.upgraded(u);
    assert_eq!(up("http://b.test/x").as_deref(), Some("https://b.test/x"));
    assert_eq!(up("ws://b.test/x").as_deref(), Some("wss://b.test/x"));
    assert_eq!(up("https://b.test/x"), None);
    assert_eq!(up("http://localhost:3/x"), None);
    assert!(!p
        .inherited()
        .fetch(Kind::Image, "https://b.test/", false, &by));
    let told = Policy::with("https://a.test/", &[(true, rules.into())]);
    assert_eq!(told.upgraded("http://b.test/x"), None);
    assert!(told.allows(Kind::Image, "https://b.test/x", &by));
}

#[test]
fn nosniff_wants_the_right_type() {
    let ok = |k, t| nosniff_ok(k, "nosniff", t);
    assert!(ok(Kind::Script, "application/javascript; charset=utf-8"));
    assert!(!ok(Kind::Script, "text/plain"));
    assert!(!ok(Kind::Worker, ""));
    assert!(ok(Kind::Style, "TEXT/CSS"));
    assert!(!ok(Kind::Style, "text/html"));
    assert!(ok(Kind::Image, "text/plain"));
    assert!(nosniff_ok(Kind::Script, "", "text/plain"));
}

#[test]
fn a_redirect_is_checked_with_the_lists_sent_to_the_browser() {
    let rules = "default-src 'none'; media-src 'self' https://cdn.test/v/";
    let two = [(false, rules.into()), (false, "img-src *".into())];
    let p = Policy::with("https://app.test/p#x", &two);
    let (page, lists) = p.sources(Kind::Media);
    assert_eq!(lists.len(), 1, "a política sem regra de mídia não conta");
    assert_eq!(page, "https://app.test/p");
    let ok = |url: &str| landing_ok(&lists, url, &page);
    assert!(ok("https://app.test/a.mp4") && ok("https://cdn.test/v/a.mp4"));
    // Depois de um desvio, o caminho não conta (CSP3 § 6.7.2.8).
    assert!(ok("https://cdn.test/outro.mp4"));
    assert!(!ok("https://fora.test/a.mp4") && !ok("lixo"));
    assert!(landing_ok(&[], "https://fora.test/a.mp4", &page));
    assert!(!landing_ok(&["'none'".into()], "https://app.test/a", &page));
    let only = Policy::with("https://app.test/", &[(true, "media-src 'none'".into())]);
    assert!(only.sources(Kind::Media).1.is_empty());
}
