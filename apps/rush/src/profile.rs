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

/// Torna este processo uma sessão privada (antes de tocar no perfil).
pub fn set_private() {
    PRIVATE.store(true, Ordering::Relaxed);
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
}
