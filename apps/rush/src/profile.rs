//! De quem é este processo: do perfil da pessoa ou de uma sessão privada.
//!
//! A janela privada é **outro processo** (`rush --private`), não uma aba
//! marcada: com [`set_private`], [`crate::internal::profile_dir`] responde
//! `None` e tudo o que grava no perfil (cookies, cache, `localStorage`,
//! bancos, Service Workers, permissões, histórico, downloads, sessão) fica
//! só na memória dele, sem que cada módulo precise lembrar da regra. Fechou
//! a última janela privada, acabou o processo e o que ele sabia.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

static PRIVATE: AtomicBool = AtomicBool::new(false);

/// Prefixo da pasta temporária de uma sessão privada (`…-<pid>`).
const TEMP_PREFIX: &str = "rush-privado-";

/// Pasta temporária da sessão privada, apagada ao soltar.
pub struct PrivateSession {
    temp: Option<PathBuf>,
}

/// Torna este processo uma sessão privada. Chamar no começo do `main`,
/// antes de tocar no perfil e de criar qualquer thread.
///
/// Alguns componentes precisam de arquivos temporários (vídeo baixado,
/// estado do PlayReady): ganham uma pasta só desta sessão, que os processos
/// filhos herdam e que some no fim. O cache de código compilado, que diria
/// quais scripts passaram por aqui, fica desligado.
pub fn set_private() -> PrivateSession {
    PRIVATE.store(true, Ordering::Relaxed);
    let base = std::env::temp_dir();
    sweep_stale(&base);
    std::env::set_var("RUSH_CODE_CACHE", "0");
    let dir = base.join(format!("{TEMP_PREFIX}{}", std::process::id()));
    let temp = std::fs::create_dir_all(&dir).is_ok().then_some(dir);
    if let Some(d) = &temp {
        for k in ["TMP", "TEMP", "TMPDIR"] {
            std::env::set_var(k, d);
        }
    }
    PrivateSession { temp }
}

impl Drop for PrivateSession {
    fn drop(&mut self) {
        let Some(d) = self.temp.take() else { return };
        // Os processos das páginas acabam de ser encerrados e podem ainda
        // segurar um arquivo por instantes.
        for _ in 0..20 {
            if std::fs::remove_dir_all(&d).is_ok() || !d.exists() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}

/// Apaga o que uma sessão privada interrompida (queda, desligamento)
/// deixou.
fn sweep_stale(base: &std::path::Path) {
    let Ok(rd) = std::fs::read_dir(base) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name();
        let pid = name
            .to_str()
            .and_then(|n| n.strip_prefix(TEMP_PREFIX))
            .and_then(|p| p.parse::<u32>().ok());
        if pid.is_some_and(|p| !rush_sys::process_alive(p)) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

pub fn is_private() -> bool {
    PRIVATE.load(Ordering::Relaxed)
}

/// Nome nas janelas do sistema.
pub fn app_name() -> &'static str {
    if is_private() {
        "Rush (privado)"
    } else {
        "Rush"
    }
}

/// Pasta do perfil da pessoa: `RUSH_PROFILE`, senão `%LOCALAPPDATA%\Rush`
/// (Windows) ou `$XDG_DATA_HOME/rush` / `~/.local/share/rush`.
/// `RUSH_PROFILE=` vazio: sem perfil. Numa sessão privada ainda é a do
/// perfil, para **ler** configurações e favoritos; gravar, só em
/// [`crate::internal::profile_dir`].
pub fn real_dir() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("RUSH_PROFILE") {
        return (!p.is_empty()).then(|| PathBuf::from(p));
    }
    if let Some(p) = std::env::var_os("LOCALAPPDATA") {
        return Some(PathBuf::from(p).join("Rush"));
    }
    if let Some(p) = std::env::var_os("XDG_DATA_HOME") {
        return Some(PathBuf::from(p).join("rush"));
    }
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share/rush"))
}

/// Nome do canal da instância deste perfil (`private`: o da sessão
/// privada). `None` sem perfil: cada processo é independente.
pub fn channel(private: bool) -> Option<String> {
    let dir = real_dir()?;
    let user = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_default();
    Some(channel_name(&dir, &user, private))
}

/// O cano é visível na máquina toda: usuário e pasta entram só como resumo.
fn channel_name(dir: &std::path::Path, user: &str, private: bool) -> String {
    let abs = std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf());
    let mut key = abs.to_string_lossy().replace('/', "\\");
    while key.ends_with('\\') {
        key.pop();
    }
    let key = format!("{user}\n{key}").to_lowercase();
    // FNV-1a: estável entre versões (o `Hasher` da std não promete isso).
    let h = key.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("rush-{h:016x}{}", if private { "-privado" } else { "" })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn one_channel_per_profile_and_user() {
        let a = channel_name(Path::new("C:/Perfis/Um"), "ana", false);
        assert_eq!(a, channel_name(Path::new("C:/Perfis/Um/"), "ANA", false));
        assert_ne!(a, channel_name(Path::new("C:/Perfis/Dois"), "ana", false));
        assert_ne!(a, channel_name(Path::new("C:/Perfis/Um"), "bia", false));
        assert_ne!(a, channel_name(Path::new("C:/Perfis/Um"), "ana", true));
        assert!(!a.contains("Perfis") && !a.contains("ana"));
    }

    /// Arquivo → conteúdo de tudo na pasta.
    fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut out = Vec::new();
        let mut todo = vec![dir.to_path_buf()];
        while let Some(d) = todo.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    out.push((p.clone(), Vec::new()));
                    todo.push(p);
                } else {
                    let b = std::fs::read(&p).unwrap();
                    out.push((p, b));
                }
            }
        }
        out.sort();
        out
    }

    /// O que [`private_session_leaves_the_profile_alone`] roda em outro
    /// processo (o modo privado e as lojas valem para o processo todo).
    #[test]
    #[ignore = "é o processo filho do teste de baixo"]
    fn private_child() {
        use rush_engine::ResourceLoader;
        let Ok(url) = std::env::var("RUSH_TESTE_PRIVADO") else {
            return;
        };
        let session = set_private();
        let temp = std::env::temp_dir();
        assert!(temp.to_string_lossy().contains(TEMP_PREFIX), "{temp:?}");
        // Lê as configurações e os favoritos do perfil…
        let st = crate::settings::store();
        assert_eq!(st.get().startup.home_page, "https://casa.test/");
        assert!(crate::bookmarks::lock()
            .find_url("https://favorito.test/")
            .is_some());
        // …e mexe em tudo o que costuma ir para o disco.
        st.update(|s| s.startup.home_page = "https://outra.test/".into());
        st.flush();
        crate::bookmarks::lock().add(crate::bookmarks::BAR, "x", "https://segredo.test/", None);
        crate::history::lock().record("https://segredo.test/", "Segredo");
        let loader = crate::internal::AppLoader::shared();
        assert!(loader.fetch_subresource(&url).is_ok());
        assert_eq!(loader.net.cookie_count(), 1);
        loader.net.flush();
        crate::storage::shared_storage()
            .save_origin("https://segredo.test", vec![("k".into(), "v".into())]);
        crate::permissions::lock().set(
            "https://segredo.test",
            crate::permissions::Kind::Popups,
            crate::permissions::Setting::Allow,
        );
        crate::platform::set_decision(
            "https://segredo.test",
            rush_ipc::PermissionKind::Geolocation,
            Some(rush_ipc::PermissionState::Granted),
        );
        assert_eq!(
            crate::platform::query_state(
                "https://segredo.test",
                rush_ipc::PermissionKind::Notifications,
                true
            ),
            rush_ipc::PermissionState::Denied
        );
        crate::downloads::lock().clear_finished();
        assert!(crate::session::path().is_none());
        crate::platform::service().set_persisted("https://segredo.test", true);
        std::fs::write(temp.join("video.mp4"), "x").unwrap();
        // As gravações atrasadas teriam a chance delas.
        std::thread::sleep(std::time::Duration::from_millis(1200));
        drop(session);
        assert!(!temp.exists(), "os temporários somem");
    }

    /// Nada da sessão privada chega ao perfil.
    #[test]
    fn private_session_leaves_the_profile_alone() {
        use std::io::{Read, Write};
        let dir = std::env::temp_dir().join(format!("rush-teste-privado-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("settings.json"),
            r#"{"version":2,"startup":{"home_page":"https://casa.test/"}}"#,
        )
        .unwrap();
        {
            let mut b = crate::bookmarks::Bookmarks::load(Some(&dir));
            b.add(crate::bookmarks::BAR, "F", "https://favorito.test/", None);
        }
        let before = snapshot(&dir);
        assert!(before.len() >= 2);
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/x.css", l.local_addr().unwrap());
        std::thread::spawn(move || {
            for mut s in l.incoming().flatten() {
                let mut b = [0u8; 4096];
                let _ = s.read(&mut b);
                let _ = s.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/css\r\nContent-Length: 2\r\n\
                      Set-Cookie: a=segredo; Max-Age=9999\r\nCache-Control: max-age=9999\r\n\
                      Connection: close\r\n\r\n{}",
                );
            }
        });
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "profile::tests::private_child", "--ignored"])
            .env("RUSH_PROFILE", &dir)
            .env("RUSH_TESTE_PRIVADO", &url)
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && log.contains("1 passed"), "{log}");
        assert_eq!(snapshot(&dir), before);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
