//! Instalador do Rush: por usuário, sem administrador, sem rede.
//!
//! ```text
//! rush-setup.exe                      telas
//! rush-setup.exe --silent             instala sem perguntar
//!     --dir <pasta>                   padrão: %LOCALAPPDATA%\Programs\Rush
//!     --atalhos <pasta>               menu Iniciar e área de trabalho dentro
//!                                     desta pasta (para conferir)
//!     --sem-atalho-na-area-de-trabalho
//! desinstalar.exe --uninstall [--silent] [--apagar-dados]
//! rush-setup.exe --pack <pasta> <saida.exe>   monta o instalador
//! ```
//!
//! O mesmo programa, sem os arquivos, fica na pasta como `desinstalar.exe`.
//! Com `RUSH_REG_DUMP=<arquivo.reg>` o registro do Windows não é tocado.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod install;
mod payload;
#[cfg(windows)]
mod ui;

use std::path::{Path, PathBuf};

use install::{Error, Places};
use rush_sys::register;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Default)]
struct Args {
    silent: bool,
    uninstall: bool,
    wipe: bool,
    no_desktop: bool,
    dir: Option<PathBuf>,
    /// Instalação a tirar (o desinstalador roda de uma cópia temporária).
    from: Option<PathBuf>,
    shortcuts: Option<PathBuf>,
}

impl Args {
    fn parse(v: &[String]) -> Result<Args, String> {
        let mut a = Args::default();
        let mut it = v.iter();
        while let Some(x) = it.next() {
            let mut path = || {
                let p = it.next().ok_or(format!("{x}: falta a pasta"))?;
                std::path::absolute(p).map_err(|e| format!("{p}: {e}"))
            };
            match x.as_str() {
                "--silent" | "/S" => a.silent = true,
                "--uninstall" => a.uninstall = true,
                "--apagar-dados" => a.wipe = true,
                "--sem-atalho-na-area-de-trabalho" => a.no_desktop = true,
                "--dir" => a.dir = Some(path()?),
                "--from" => a.from = Some(path()?),
                "--atalhos" => a.shortcuts = Some(path()?),
                _ => return Err(format!("opção desconhecida: {x}")),
            }
        }
        Ok(a)
    }
}

fn main() {
    let v: Vec<String> = std::env::args().skip(1).collect();
    let r = if v.first().map(String::as_str) == Some("--pack") {
        pack(&v[1..])
    } else {
        Args::parse(&v).and_then(|a| {
            let quiet = a.silent;
            run(a).inspect_err(|e| {
                if !quiet {
                    message("Não deu certo", e);
                }
            })
        })
    };
    if let Err(e) = r {
        eprintln!("rush-setup: {e}");
        std::process::exit(1);
    }
}

fn pack(a: &[String]) -> Result<(), String> {
    let [dir, out] = a else {
        return Err("uso: rush-setup --pack <pasta> <saida.exe>".into());
    };
    let exe = payload::pack(&this_exe()?, Path::new(dir))?;
    std::fs::write(out, &exe).map_err(|e| format!("{out}: {e}"))
}

fn this_exe() -> Result<Vec<u8>, String> {
    let p = std::env::current_exe().map_err(|e| e.to_string())?;
    std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))
}

fn run(a: Args) -> Result<(), String> {
    if a.uninstall {
        return uninstall(&a);
    }
    let exe = this_exe()?;
    match payload::unpack(&exe) {
        Some(files) => setup(&a, files?, payload::bare(&exe).to_vec()),
        // Clicaram em `desinstalar.exe` na pasta.
        None => {
            let here = std::env::current_exe()
                .ok()
                .and_then(|p| Some(p.parent()?.to_path_buf()));
            if here.as_deref().is_some_and(install::is_installed_at) {
                uninstall(&a)
            } else {
                Err("este programa não leva os arquivos do Rush (veja tools/instalador.py)".into())
            }
        }
    }
}

// ------------------------------------------------------------- instalar

fn setup(a: &Args, files: Vec<payload::File>, stub: Vec<u8>) -> Result<(), String> {
    let mut reg = register::current()?;
    // Atualização: na pasta em que já está.
    let before = register::is_installed(&*reg)
        .then(|| register::registered_exe(&*reg))
        .flatten()
        .and_then(|e| Some(e.parent()?.to_path_buf()))
        .filter(|d| install::is_installed_at(d));
    let update = before.is_some();
    let dir = match a.dir.clone().or(before) {
        Some(d) => d,
        None => PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("sem LOCALAPPDATA")?)
            .join("Programs")
            .join("Rush"),
    };
    let (start_menu, desktop) = match &a.shortcuts {
        Some(d) => (
            Some(d.join("Menu Iniciar")),
            Some(d.join("Área de trabalho")),
        ),
        None => (known_folder(&START_MENU_PROGRAMS), known_folder(&DESKTOP)),
    };
    let mut to = Places {
        dir,
        start_menu,
        desktop: desktop.filter(|_| !a.no_desktop && !update),
    };
    if a.silent {
        install::install(&files, &stub, &to, VERSION, &mut *reg).map_err(|e| e.to_string())?;
        register::announce();
        return Ok(());
    }
    drop(reg);
    screens(files, stub, &mut to, update)
}

#[cfg(windows)]
fn screens(
    files: Vec<payload::File>,
    stub: Vec<u8>,
    to: &mut Places,
    update: bool,
) -> Result<(), String> {
    use std::sync::Arc;
    use ui::{ask, busy, Page};
    let place = format!(
        "Versão {VERSION}. Vai para {}.\n\nSó para você: não pede administrador e não muda o \
         seu navegador padrão.",
        to.dir.display()
    );
    let page = Page {
        title: if update {
            "Atualizar o Rush"
        } else {
            "Instalar o Rush"
        },
        text: &place,
        buttons: &[if update {
            "Atualizar"
        } else {
            "Instalar\nPõe o Rush no menu Iniciar"
        }],
        check: to
            .desktop
            .is_some()
            .then_some(("Criar um atalho na área de trabalho", true)),
        done: false,
    };
    let Some((_, desktop)) = ask(&page) else {
        return Ok(());
    };
    if !desktop {
        to.desktop = None;
    }
    let pack = Arc::new((files, stub));
    loop {
        let (p, t) = (pack.clone(), to.clone());
        let r = busy("Instalando…", move || {
            let mut reg = register::current()?;
            install::install(&p.0, &p.1, &t, VERSION, &mut *reg)
        });
        match r {
            Ok(()) => break,
            Err(Error::InUse) => {
                if !close_rush() {
                    return Ok(());
                }
            }
            Err(Error::Other(e)) => return Err(e),
        }
    }
    register::announce();
    let done = Page {
        title: "O Rush está instalado",
        text: "Para tirá-lo, use Aplicativos instalados, nas configurações do Windows.",
        buttons: &[
            "Abrir o Rush",
            "Escolher o navegador padrão\nAbre a tela do Windows; a escolha é sua",
        ],
        check: None,
        done: true,
    };
    match ask(&done) {
        Some((0, _)) => {
            std::process::Command::new(to.dir.join("rush.exe"))
                .spawn()
                .map_err(|e| e.to_string())?;
        }
        Some(_) => register::open_default_apps()?,
        None => {}
    }
    Ok(())
}

#[cfg(not(windows))]
fn screens(
    _files: Vec<payload::File>,
    _stub: Vec<u8>,
    _to: &mut Places,
    _update: bool,
) -> Result<(), String> {
    Err("o instalador é só para o Windows".into())
}

/// "Feche o Rush": verdadeiro para tentar de novo.
#[cfg(windows)]
fn close_rush() -> bool {
    ui::ask(&ui::Page {
        title: "Feche o Rush para continuar",
        text: "Ele está aberto agora. As abas voltam se você usa \"Continuar de onde parei\".",
        buttons: &["Já fechei, continuar"],
        ..Default::default()
    })
    .is_some()
}

// ---------------------------------------------------------- desinstalar

fn uninstall(a: &Args) -> Result<(), String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    // A pasta não pode ser apagada enquanto for a deste processo.
    let _ = std::env::set_current_dir(std::env::temp_dir());
    let (dir, aside) = match &a.from {
        Some(d) => (d.clone(), None),
        None => {
            let d = me.parent().ok_or("sem pasta")?.to_path_buf();
            if !install::is_installed_at(&d) {
                return Err(format!("{} não tem o Rush instalado.", d.display()));
            }
            // Um programa não se apaga enquanto roda. No mesmo disco dá para
            // movê-lo, e o código de saída é o da remoção; em outro, ela
            // continua de uma cópia.
            let tmp = std::env::temp_dir().join(format!("rush-desinstalar-{}", std::process::id()));
            if drive(&tmp) != drive(&d) {
                return from_copy(&me, &d, &tmp, a);
            }
            (d, Some(tmp))
        }
    };
    let profile = install::profile_dir();
    let mut wipe = a.wipe;
    if !a.silent {
        match confirm_uninstall(profile.as_deref()) {
            Some(w) => wipe = w,
            None => return Ok(()),
        }
    }
    let mut reg = register::current()?;
    let left = loop {
        match install::uninstall(&dir, aside.as_deref(), &mut *reg) {
            Ok(l) => break l,
            Err(Error::InUse) if !a.silent => {
                #[cfg(windows)]
                if close_rush() {
                    continue;
                }
                return Ok(());
            }
            Err(e) => return Err(e.to_string()),
        }
    };
    if let Some(tmp) = &aside {
        clean_later(tmp);
    }
    register::announce();
    if !register::simulated() {
        let _ = rush_sys::clear_jump_list(rush_sys::APP_ID);
    }
    if wipe {
        if let Some(p) = profile {
            install::wipe(&p)?;
        }
    }
    if !left.is_empty() {
        let left: Vec<String> = left.iter().map(|p| p.display().to_string()).collect();
        return Err(format!(
            "O Rush saiu do Windows, mas outro programa está usando isto, que ficou no disco:\n{}",
            left.join("\n")
        ));
    }
    if !a.silent {
        message("O Rush foi removido", "");
    }
    Ok(())
}

#[cfg(windows)]
fn confirm_uninstall(profile: Option<&Path>) -> Option<bool> {
    let data = profile.map(|p| {
        format!(
            "Apagar também meus dados: favoritos, histórico, cookies e configurações ({})",
            p.display()
        )
    });
    let (_, wipe) = ui::ask(&ui::Page {
        title: "Remover o Rush?",
        text: "O programa, os atalhos e o registro no Windows saem. Os downloads ficam.",
        buttons: &["Remover"],
        check: data.as_deref().map(|d| (d, false)),
        done: false,
    })?;
    if wipe {
        // Não tem volta: pergunta de novo, com o nome do que some.
        ui::ask(&ui::Page {
            title: "Apagar os seus dados do Rush?",
            text: "Favoritos, histórico, cookies e configurações somem deste computador e não \
                   podem ser recuperados.",
            buttons: &["Apagar tudo e remover"],
            ..Default::default()
        })?;
    }
    Some(wipe)
}

#[cfg(not(windows))]
fn confirm_uninstall(_profile: Option<&Path>) -> Option<bool> {
    None
}

/// O disco de um caminho (`C:`).
fn drive(p: &Path) -> Option<std::ffi::OsString> {
    let c = p.components().next()?;
    Some(c.as_os_str().to_ascii_lowercase())
}

/// Copia o desinstalador para a pasta temporária `tmp` e continua de lá. A
/// cópia se apaga no fim, por um `cmd` que espera ela fechar.
fn from_copy(me: &Path, dir: &Path, tmp: &Path, a: &Args) -> Result<(), String> {
    let err = |e: std::io::Error| format!("{}: {e}", tmp.display());
    std::fs::create_dir_all(tmp).map_err(err)?;
    let copy = tmp.join("desinstalar.exe");
    std::fs::copy(me, &copy).map_err(err)?;
    let mut c = std::process::Command::new(&copy);
    c.current_dir(tmp).args(["--uninstall", "--from"]).arg(dir);
    if a.silent {
        c.arg("--silent");
    }
    if a.wipe {
        c.arg("--apagar-dados");
    }
    c.spawn().map_err(err)?;
    clean_later(tmp);
    Ok(())
}

/// Apaga a pasta do desinstalador quando ele fechar.
#[cfg(windows)]
fn clean_later(tmp: &Path) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // O nome é nosso (`rush-desinstalar-<pid>`), sem aspas possíveis; o laço
    // tenta por até dez minutos.
    let p = tmp.display();
    let _ = std::process::Command::new("cmd.exe")
        .raw_arg(format!(
            "/d /c \"for /l %i in (1,1,300) do @(ping -n 3 127.0.0.1 >nul & del /q \
             \"{p}\\desinstalar.exe\" >nul 2>&1 & if not exist \"{p}\\desinstalar.exe\" \
             (rd \"{p}\" & exit))\""
        ))
        .current_dir(std::env::temp_dir())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}

#[cfg(not(windows))]
fn clean_later(_tmp: &Path) {}

// --------------------------------------------------------------- sistema

fn message(title: &str, text: &str) {
    #[cfg(windows)]
    ui::ask(&ui::Page {
        title,
        text,
        done: true,
        ..Default::default()
    });
    #[cfg(not(windows))]
    eprintln!("{title}: {text}");
}

/// {A77F5D77-2E2B-44C3-A6A2-ABA601054A51}: Programas do menu Iniciar.
const START_MENU_PROGRAMS: u128 = 0xa77f5d77_2e2b_44c3_a6a2_aba601054a51;
/// {B4BFCC3A-DB2C-424C-B029-7FE99A87C641}: área de trabalho.
const DESKTOP: u128 = 0xb4bfcc3a_db2c_424c_b029_7fe99a87c641;

/// Pastas do usuário onde elas estão mesmo (podem ter sido movidas).
#[cfg(windows)]
fn known_folder(id: &u128) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::SHGetKnownFolderPath;
    let id = windows_sys::core::GUID::from_u128(*id);
    let mut p = std::ptr::null_mut();
    // SAFETY: `p` recebe um texto alocado pelo shell, terminado em nulo e
    // solto aqui mesmo (também quando a chamada falha).
    unsafe {
        let hr = SHGetKnownFolderPath(&id, 0, std::ptr::null_mut(), &mut p);
        let r = (hr >= 0 && !p.is_null()).then(|| {
            let n = (0..).take_while(|&i| *p.add(i) != 0).count();
            std::ffi::OsString::from_wide(std::slice::from_raw_parts(p, n)).into()
        });
        CoTaskMemFree(p.cast());
        r
    }
}

#[cfg(not(windows))]
fn known_folder(_id: &u128) -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn args_are_strict() {
        let v = |s: &[&str]| s.iter().map(|x| (*x).to_string()).collect::<Vec<_>>();
        let a = Args::parse(&v(&["--silent", "--dir", "C:/x y"])).unwrap();
        assert!(a.silent && !a.uninstall && a.dir.is_some_and(|d| d.is_absolute()));
        assert!(Args::parse(&v(&["--dir"])).is_err());
        assert!(Args::parse(&v(&["--apagar"])).is_err());
    }
}
