//! O código pronto dos scripts de uma página: ela o prepara e pede, e só o
//! navegador alcança o disco. O que uma origem guarda só volta para ela
//! mesma, no mesmo site: um renderer comprometido estraga no máximo o que já
//! era dele.

use std::sync::atomic::Ordering;
use std::sync::OnceLock;

use rush_net::{CodeScope, NetLoader};

use super::page_fetch::document_origin;
use super::Shared;

fn scope(shared: &Shared) -> Option<CodeScope> {
    let lock = shared.lock.lock().ok().and_then(|l| l.clone())?;
    let (top, origin) = match shared.frame() {
        Some(f) => (f.context.clone(), f.origin.clone()?),
        None => (lock.clone(), document_origin(&lock)),
    };
    (lock.starts_with("http") && origin.starts_with("http")).then_some(CodeScope { top, origin })
}

/// O formato do código muda de uma versão do Rush para outra.
fn versioned(key: &str) -> Option<String> {
    static BUILD: OnceLock<String> = OnceLock::new();
    let build = BUILD.get_or_init(|| {
        let exe = std::env::current_exe().and_then(std::fs::metadata);
        let of = |m: std::fs::Metadata| {
            let at = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH);
            Some(format!("{:x}-{:x}", m.len(), at.ok()?.as_nanos()))
        };
        exe.ok().and_then(of).unwrap_or_default()
    });
    let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'-';
    (!build.is_empty() && key.bytes().all(plain)).then(|| format!("{build}:{key}"))
}

pub(super) fn get(shared: &Shared, net: &NetLoader, key: &str) -> Option<Vec<u8>> {
    net.stored_code(&scope(shared)?, &versioned(key)?)
}

pub(super) fn put(shared: &Shared, net: &NetLoader, nav: u64, key: &str, code: Vec<u8>) {
    // O de um documento que já saiu não vai para a conta do seguinte.
    if shared.nav.load(Ordering::Acquire) != nav {
        return;
    }
    let (Some(at), Some(key)) = (scope(shared), versioned(key)) else {
        return;
    };
    let net = net.clone();
    // O disco não segura as outras mensagens da página.
    let _ = std::thread::Builder::new()
        .name("rush-code-put".into())
        .spawn(move || net.store_code(&at, &key, code));
}
