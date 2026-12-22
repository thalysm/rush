//! O Rush como navegador do Windows: o cartão "Navegador padrão" de
//! about:settings e o menu do ícone na barra de tarefas.
//!
//! O registro ([`rush_sys::register`]) só acontece quando a pessoa clica em
//! "Tornar padrão" ou usa o instalador; a escolha é feita na tela do
//! Windows, que o clique abre.

use rush_sys::register::{self, App, Registry};

use crate::json::Json;

/// Só se oferece para `.pdf` quando houver um leitor de PDF.
const PDF_READER: bool = false;

fn app() -> Result<App, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    Ok(App {
        exe,
        pdf: PDF_READER,
    })
}

/// O que o cartão mostra.
fn status(reg: &dyn Registry) -> Json {
    let exe = register::registered_exe(reg);
    let here = std::env::current_exe().ok();
    let same = match (&exe, &here) {
        (Some(a), Some(b)) => a
            .to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy()),
        _ => false,
    };
    let default = ["http", "https"]
        .iter()
        .all(|s| register::is_default_for(reg, s));
    Json::obj()
        .with("supported", true)
        .with("registered", exe.is_some())
        // Os links abrem esta cópia do Rush?
        .with("here", same)
        .with(
            "exe",
            exe.map_or(Json::Null, |p| Json::str(p.display().to_string())),
        )
        .with("default", default && same)
        .with("installed", register::is_installed(reg))
}

pub fn status_json() -> Json {
    match register::current() {
        Ok(r) => status(&*r),
        Err(_) => Json::obj().with("supported", false),
    }
}

/// Registra esta cópia e abre "Aplicativos padrão" do Windows.
pub fn make_default() -> Result<Json, String> {
    let mut reg = register::current()?;
    register::write(&mut *reg, &register::entries(&app()?))?;
    register::announce();
    register::open_default_apps()?;
    Ok(status(&*reg))
}

/// Desfaz o registro de uma cópia não instalada (a instalada sai pelo
/// desinstalador).
pub fn unregister() -> Result<Json, String> {
    let mut reg = register::current()?;
    if register::is_installed(&*reg) {
        return Err("o Rush foi instalado: use Aplicativos instalados, do Windows".into());
    }
    register::unregister(&mut *reg)?;
    register::announce();
    Ok(status(&*reg))
}

/// "Nova janela" e "Nova janela privada" no botão direito do ícone da barra
/// de tarefas. Só com o perfil de sempre: as tarefas abrem esse perfil.
pub fn install_jump_list() {
    if std::env::var_os("RUSH_PROFILE").is_some() || crate::profile::is_private() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let task = |name: &str, args: &str, tip: &str| rush_sys::Shortcut {
        name: name.into(),
        exe: exe.clone(),
        args: args.into(),
        tip: tip.into(),
        icon: 0,
    };
    let tasks = [
        task("Nova janela", "--new-window", "Abre outra janela do Rush"),
        task(
            "Nova janela privada",
            "--private",
            "O que você fizer nela não fica guardado",
        ),
    ];
    // O shell pode demorar; a janela não espera.
    let _ = std::thread::Builder::new()
        .name("rush-lista-de-atalhos".into())
        .spawn(move || {
            let _ = rush_sys::set_jump_list(rush_sys::APP_ID, &tasks);
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use rush_sys::register::{Simulated, Value};

    #[test]
    fn card_follows_the_registry() {
        let mut r = Simulated::default();
        let get = |r: &Simulated, k: &str| status(r).bool(k).unwrap();
        assert!(!get(&r, "registered") && !get(&r, "default"));
        let mut a = app().unwrap();
        register::write(&mut r, &register::entries(&a)).unwrap();
        assert!(get(&r, "registered") && get(&r, "here"));
        // Registrar não torna padrão: isso é com a pessoa.
        assert!(!get(&r, "default"));
        for s in ["http", "https"] {
            r.set(
                &format!(
                    r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\{s}\UserChoice"
                ),
                "ProgId",
                &Value::Text("RushURL".into()),
            )
            .unwrap();
        }
        assert!(get(&r, "default"));
        // Outra cópia do Rush é a registrada.
        a.exe = r"C:\outra\rush.exe".into();
        register::write(&mut r, &register::entries(&a)).unwrap();
        assert!(get(&r, "registered") && !get(&r, "here") && !get(&r, "default"));
        assert!(!get(&r, "installed"));
    }
}
