//! "Apagar cookies e dados de sites": o que os sites guardam fora dos cookies
//! — localStorage, IndexedDB, Cache API e Service Workers —, no disco, na
//! memória e nas páginas abertas.

use std::time::{Duration, UNIX_EPOCH};

use rush_ipc::PVal;
use rush_storage::Pick;

use crate::{history, platform, storage, sw};

/// A chave de armazenamento `key` (`origem` ou `origem^site de fora`, ver
/// `FrameLock::storage_key`) é do site de `host`, ou foi feita dentro dele?
fn is_of(key: &str, host: &str) -> bool {
    key.split('^').any(|part| {
        let name = part.split_once("://").map_or(part, |p| p.1);
        let name = match name.rfind(':') {
            Some(i) if !name.ends_with(']') => &name[..i],
            _ => name,
        };
        rush_net::host_in_site(name, host)
    })
}

/// Origens de `host` que podem ter dados gravados antes de haver a lista de
/// nomes: as do histórico, com e sem TLS.
fn old_origins(host: &str) -> Vec<String> {
    let mut hosts = history::lock().hosts(usize::MAX);
    hosts.retain(|h| rush_net::host_in_site(h, host));
    hosts.push(host.to_string());
    hosts
        .iter()
        .flat_map(|h| ["https", "http"].map(|s| format!("{s}://{h}")))
        .collect()
}

/// Apaga o que foi mexido desde `since` (segundos Unix; `None`: tudo), só do
/// site de `host` se houver.
pub fn clear(since: Option<u64>, host: Option<&str>) {
    let of = |key: &str| host.map_or(true, |h| is_of(key, h));
    let old = host.map(old_origins).unwrap_or_default();
    let pick = Pick {
        since: since.map(|s| UNIX_EPOCH + Duration::from_secs(s)),
        of: host.is_some().then_some(&of),
        old: &old,
    };
    // Primeiro quem poderia gravar de novo.
    sw::forget(&of, since);
    platform::service().clear(&pick);
    let gone = storage::shared_storage().clear(&pick);
    // As páginas abertas têm a cópia delas.
    for (id, key) in platform::storage_keys() {
        if gone.contains(&key) || (since.is_none() && of(&key)) {
            platform::event(id, "storage.cleared", PVal::Null);
        }
    }
}

/// Fechando o navegador: nada mais é gravado, e tudo é apagado.
pub fn clear_for_good() {
    storage::shared_storage().freeze();
    platform::service().freeze();
    clear(None, None);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{mpsc, Arc, Mutex};

    #[test]
    fn keys_belong_to_the_site_and_to_who_embeds_it() {
        for key in [
            "https://loja.com",
            "http://www.loja.com:8080",
            "https://ads.test^https://loja.com",
        ] {
            assert!(is_of(key, "www.loja.com"), "{key}");
        }
        for key in ["https://outraloja.com", "https://ads.test^https://b.com"] {
            assert!(!is_of(key, "loja.com"), "{key}");
        }
        assert!(is_of("http://[::1]:81", "[::1]"));
    }

    /// Guarda nos dois armazéns e confere que só o site pedido some, na
    /// memória e nas páginas abertas.
    #[test]
    fn a_site_is_cleared_everywhere() {
        let told = Arc::new(Mutex::new(Vec::new()));
        let ids = [
            (9_000_001, "https://a.limpa.test"),
            (9_000_002, "https://fica.test"),
        ];
        for (id, origin) in ids {
            let told = told.clone();
            let send: platform::Sender = Arc::new(move |m| {
                if let rush_ipc::ToRenderer::PlatformEvent { name, .. } = m {
                    told.lock().unwrap().push((id, name.clone()));
                }
                true
            });
            platform::attach(id, &format!("{origin}/x"), send, None, false, None);
            storage::shared_storage().save_origin(origin, vec![("k".into(), "v".into())]);
            let (tx, rx) = mpsc::channel();
            let args = PVal::list(["c".into()]);
            let reply = Box::new(move |r| tx.send(r).unwrap());
            platform::service().call(id, "cache.open", args, reply);
            rx.recv().unwrap().unwrap();
        }
        let kept = |o: &str| {
            let s = platform::service().inspect(o);
            (
                storage::shared_storage().load_origin(o).len(),
                s.contains("\"c\""),
            )
        };
        assert_eq!(kept(ids[0].1), (1, true));
        clear(None, Some("limpa.test"));
        assert_eq!(kept(ids[0].1), (0, false));
        assert_eq!(kept(ids[1].1), (1, true));
        let told = told.lock().unwrap();
        assert_eq!(*told, [(ids[0].0, "storage.cleared".to_string())]);
        drop(told);
        ids.iter().for_each(|(id, _)| platform::detach(*id));
    }
}
