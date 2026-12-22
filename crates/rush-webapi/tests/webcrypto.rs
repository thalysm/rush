use std::sync::Arc;
use std::time::Duration;

use rush_engine::{Page, Resource, ResourceLoader};
use rush_webapi::{Options, WebRuntime};

struct Stub;
impl ResourceLoader for Stub {
    fn fetch(&self, url: &str) -> Result<Resource, String> {
        Err(format!("stub: {url}"))
    }
    fn resolve(&self, _base: &str, rel: &str) -> Option<String> {
        Some(rel.to_string())
    }
}

#[test]
fn os_csprng_and_crypto_subtle_work() {
    let loader = Arc::new(Stub);
    let mut page = Page::from_html(
        "https://ex.test/index.html",
        "<body></body>",
        loader.as_ref(),
    );
    let mut web = WebRuntime::new(&mut page, loader, Options::default());
    web.eval(
        &mut page,
        r#"
        window.done = false;
        (async () => {
          const a = new Uint8Array(32);
          crypto.getRandomValues(a);
          const nonZero = a.some(b => b !== 0);
          const uuid = crypto.randomUUID();
          const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', new TextEncoder().encode('abc')));
          const hex = Array.from(digest, b => b.toString(16).padStart(2, '0')).join('');
          const key = await crypto.subtle.importKey('raw', new TextEncoder().encode('secret'), { name: 'HMAC', hash: 'SHA-256' }, false, ['sign', 'verify']);
          const sig = await crypto.subtle.sign('HMAC', key, new TextEncoder().encode('msg'));
          const ok = await crypto.subtle.verify('HMAC', key, sig, new TextEncoder().encode('msg'));
          const bad = await crypto.subtle.verify('HMAC', key, sig, new TextEncoder().encode('tampered'));
          const pbk = await crypto.subtle.importKey('raw', new TextEncoder().encode('password'), 'PBKDF2', false, ['deriveBits']);
          const bits = new Uint8Array(await crypto.subtle.deriveBits({ name: 'PBKDF2', hash: 'SHA-256', salt: new TextEncoder().encode('salt'), iterations: 2 }, pbk, 128));
          const hk = await crypto.subtle.importKey('raw', new TextEncoder().encode('ikm'), 'HKDF', false, ['deriveBits']);
          const hbits = new Uint8Array(await crypto.subtle.deriveBits({ name: 'HKDF', hash: 'SHA-256', salt: new TextEncoder().encode('s'), info: new TextEncoder().encode('i'), length: 256 }, hk, 256));
          window.res = [nonZero, uuid.length, hex, ok, !bad, bits.length, hbits.length].join('|');
          window.done = true;
        })();
        "#,
    )
    .unwrap();
    web.run_tasks(&mut page, Duration::from_secs(1));
    assert_eq!(web.eval(&mut page, "String(window.done)").unwrap(), "true");
    let res = web.eval(&mut page, "window.res").unwrap();
    let parts: Vec<&str> = res.split('|').collect();
    assert_eq!(parts.len(), 7, "res={res}");
    assert_eq!(parts[0], "true");
    assert_eq!(parts[1], "36");
    assert_eq!(
        parts[2],
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(parts[3], "true");
    assert_eq!(parts[4], "true");
    assert_eq!(parts[5], "16");
    assert_eq!(parts[6], "32");
}

/// Todos os algoritmos, formatos de chave e erros, contra o que o Edge
/// responde (`dados/webcrypto.*`).
#[test]
fn answers_match_another_browser() {
    let loader = Arc::new(Stub);
    let mut page = Page::from_html(
        "https://ex.test/index.html",
        "<body></body>",
        loader.as_ref(),
    );
    let mut web = WebRuntime::new(&mut page, loader, Options::default());
    web.eval(&mut page, include_str!("dados/webcrypto.js"))
        .unwrap();
    for _ in 0..120 {
        web.run_tasks(&mut page, Duration::from_millis(500));
        if web.eval(&mut page, "String(window.done)").unwrap() == "1" {
            break;
        }
    }
    let got = web.eval(&mut page, "String(window.res)").unwrap();
    let want = include_str!("dados/webcrypto.txt").replace('\r', "");
    let cases = |s: &str| -> Vec<String> { s.trim().split("\n#").map(str::to_string).collect() };
    let (got, want) = (cases(&got), cases(&want));
    for (g, w) in got.iter().zip(&want) {
        assert_eq!(g, w);
    }
    assert_eq!(got.len(), want.len());
}
