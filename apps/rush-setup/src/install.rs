//! Pôr e tirar o Rush da máquina: arquivos, atalhos e registro do usuário.
//!
//! A pasta guarda `instalado.txt`, a lista do que foi posto. A desinstalação
//! apaga só o que está nela, nunca a pasta inteira.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rush_sys::register::{self, App, Installed, Registry};

use crate::payload::{safe_name, File};

pub const UNINSTALLER: &str = "desinstalar.exe";
const MANIFEST: &str = "instalado.txt";
const HEAD: &str = "rush-instalado 1";

/// Onde as coisas vão.
#[derive(Clone, Debug)]
pub struct Places {
    pub dir: PathBuf,
    /// Pasta do menu Iniciar.
    pub start_menu: Option<PathBuf>,
    /// Área de trabalho, quando a pessoa quer o atalho.
    pub desktop: Option<PathBuf>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// O Rush está aberto: dá para fechar e tentar de novo.
    InUse,
    Other(String),
}

impl From<String> for Error {
    fn from(s: String) -> Error {
        Error::Other(s)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::InUse => f.write_str("O Rush está aberto. Feche todas as janelas dele."),
            Error::Other(s) => f.write_str(s),
        }
    }
}

fn at(p: &Path) -> impl Fn(std::io::Error) -> Error + '_ {
    move |e| Error::Other(format!("{}: {e}", p.display()))
}

/// O que `instalado.txt` diz: arquivos (relativos) e atalhos.
#[derive(Default, Debug, PartialEq, Eq)]
struct Manifest {
    files: Vec<String>,
    shortcuts: Vec<PathBuf>,
}

impl Manifest {
    fn load(dir: &Path) -> Option<Manifest> {
        let s = std::fs::read_to_string(dir.join(MANIFEST)).ok()?;
        let mut lines = s.lines();
        if lines.next()? != HEAD {
            return None;
        }
        let mut m = Manifest::default();
        for l in lines {
            // O arquivo pode ter sido mexido: nada sai da pasta, e atalho é
            // só o nosso.
            if let Some(f) = l.strip_prefix("arquivo ") {
                if safe_name(f) {
                    m.files.push(f.to_string());
                }
            } else if let Some(p) = l.strip_prefix("atalho ") {
                let p = PathBuf::from(p);
                if p.is_absolute() && p.file_name().is_some_and(|n| n == "Rush.lnk") {
                    m.shortcuts.push(p);
                }
            }
        }
        Some(m)
    }

    fn save(&self, dir: &Path) -> Result<(), Error> {
        let mut s = format!("{HEAD}\n");
        for f in &self.files {
            s.push_str(&format!("arquivo {f}\n"));
        }
        for p in &self.shortcuts {
            s.push_str(&format!("atalho {}\n", p.display()));
        }
        let p = dir.join(MANIFEST);
        std::fs::write(&p, s).map_err(at(&p))
    }
}

/// O programa está rodando? O Windows não deixa escrever num executável em
/// uso.
fn in_use(exe: &Path) -> bool {
    exe.exists()
        && std::fs::OpenOptions::new()
            .write(true)
            .open(exe)
            .is_err_and(|e| e.raw_os_error() == Some(32) || e.raw_os_error() == Some(1224))
}

/// Por quanto tempo se insiste num arquivo ou pasta que outro programa
/// (antivírus, indexador) segura por um instante.
const PATIENCE: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 6 });

/// Repete `f` até dar certo ou acabar a paciência.
fn insist(mut f: impl FnMut() -> bool) -> bool {
    let until = Instant::now() + PATIENCE;
    while !f() {
        if Instant::now() > until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    true
}

/// Instala ou atualiza. `stub`: este programa sem os arquivos.
pub fn install(
    files: &[File],
    stub: &[u8],
    to: &Places,
    version: &str,
    reg: &mut dyn Registry,
) -> Result<(), Error> {
    let exe = to.dir.join("rush.exe");
    let un = to.dir.join(UNINSTALLER);
    if !insist(|| !in_use(&exe)) {
        return Err(Error::InUse);
    }
    let old = Manifest::load(&to.dir).unwrap_or_default();
    let mut all: Vec<(&str, &[u8])> = files.iter().map(|f| (&*f.name, &*f.data)).collect();
    all.push((UNINSTALLER, stub));
    // Primeiro tudo ao lado, com outro nome; só depois troca. Sem espaço em
    // disco no meio, a versão de antes continua inteira.
    let side = |name: &str| to.dir.join(format!("{name}.novo"));
    let staged = (|| {
        for (name, data) in &all {
            let p = side(name);
            if let Some(d) = p.parent() {
                std::fs::create_dir_all(d).map_err(at(d))?;
            }
            std::fs::write(&p, data).map_err(at(&p))?;
        }
        for (name, _) in &all {
            let p = to.dir.join(name);
            std::fs::rename(side(name), &p).map_err(at(&p))?;
        }
        Ok(())
    })();
    if let Err(e) = staged {
        for (name, _) in &all {
            let _ = std::fs::remove_file(side(name));
        }
        return Err(e);
    }
    let mut m = Manifest {
        files: all.iter().map(|(n, _)| (*n).to_string()).collect(),
        shortcuts: Vec::new(),
    };
    let gone: Vec<String> = old
        .files
        .iter()
        .filter(|f| !m.files.contains(f))
        .cloned()
        .collect();
    remove_files(&to.dir, &gone, None);
    let link = rush_sys::Shortcut {
        name: "Rush".into(),
        exe: exe.clone(),
        args: String::new(),
        tip: "Navegador Rush".into(),
        icon: 0,
    };
    for d in [&to.start_menu, &to.desktop].into_iter().flatten() {
        let p = d.join("Rush.lnk");
        std::fs::create_dir_all(d).map_err(at(d))?;
        rush_sys::create_shortcut(&p, &link)?;
        m.shortcuts.push(p);
    }
    // Um atalho que já existia continua sendo nosso.
    for p in old.shortcuts {
        if p.exists() && !m.shortcuts.contains(&p) {
            m.shortcuts.push(p);
        }
    }
    m.save(&to.dir)?;
    let app = App { exe, pdf: true };
    let bytes: usize = all.iter().map(|(_, d)| d.len()).sum();
    register::write(reg, &register::entries(&app))?;
    register::write(
        reg,
        &register::uninstall_entries(
            &app,
            &Installed {
                dir: to.dir.clone(),
                uninstaller: un,
                version: version.into(),
                size_kb: (bytes / 1024) as u32,
            },
        ),
    )?;
    Ok(())
}

/// Apaga os arquivos da instalação e as subpastas que ficarem vazias.
/// Devolve o que não deu para apagar.
///
/// `aside`: o desinstalador está rodando de dentro de `dir`. O Windows não
/// apaga um programa aberto, mas deixa movê-lo: ele vai para essa pasta.
fn remove_files(dir: &Path, files: &[String], aside: Option<&Path>) -> Vec<PathBuf> {
    let mut left = Vec::new();
    for name in files {
        let p = dir.join(name);
        let moved = |to: &Path| {
            std::fs::create_dir_all(to).is_ok() && std::fs::rename(&p, to.join(name)).is_ok()
        };
        let gone = insist(|| {
            aside.is_some_and(|to| name == UNINSTALLER && moved(to))
                || match std::fs::remove_file(&p) {
                    Ok(()) => true,
                    Err(e) => e.kind() == std::io::ErrorKind::NotFound,
                }
        });
        if !gone {
            left.push(p);
        }
    }
    // Das mais fundas para as mais rasas.
    let mut dirs: Vec<PathBuf> = files
        .iter()
        .flat_map(|f| Path::new(f).ancestors().skip(1))
        .filter(|d| !d.as_os_str().is_empty())
        .map(|d| dir.join(d))
        .collect();
    dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    dirs.dedup();
    left.extend(dirs.into_iter().filter(|d| !remove_empty(d)));
    left
}

/// Apaga a pasta, se está vazia. `false`: está, mas não deu.
fn remove_empty(dir: &Path) -> bool {
    let empty = || std::fs::read_dir(dir).is_ok_and(|mut l| l.next().is_none());
    insist(|| std::fs::remove_dir(dir).is_ok() || !empty())
}

/// Há uma instalação nesta pasta?
pub fn is_installed_at(dir: &Path) -> bool {
    Manifest::load(dir).is_some()
}

/// Tira o que foi posto em `dir`. Devolve o que não deu para apagar.
/// `aside`: veja [`remove_files`].
pub fn uninstall(
    dir: &Path,
    aside: Option<&Path>,
    reg: &mut dyn Registry,
) -> Result<Vec<PathBuf>, Error> {
    let m = Manifest::load(dir)
        .ok_or_else(|| Error::Other(format!("{} não tem o Rush instalado.", dir.display())))?;
    if !insist(|| !in_use(&dir.join("rush.exe"))) {
        return Err(Error::InUse);
    }
    // Se outra cópia do Rush se registrou depois, os links são dela.
    let ours = register::registered_exe(reg).map_or(true, |e| e.starts_with(dir));
    if ours {
        register::unregister(reg)?;
    } else {
        register::remove_installed(reg)?;
    }
    let mut files = m.files;
    files.push(MANIFEST.into());
    let mut left = remove_files(dir, &files, aside);
    for p in m.shortcuts {
        let gone = insist(|| {
            std::fs::remove_file(&p)
                .map_or_else(|e| e.kind() == std::io::ErrorKind::NotFound, |()| true)
        });
        if !gone {
            left.push(p);
        }
    }
    // Só sai se ficou vazia.
    if !remove_empty(dir) {
        left.push(dir.to_path_buf());
    }
    Ok(left)
}

/// Apaga a pasta de dados inteira.
pub fn wipe(profile: &Path) -> Result<(), String> {
    let mut error = None;
    let gone = insist(|| {
        error = std::fs::remove_dir_all(profile).err();
        !profile.exists()
    });
    match error {
        Some(e) if !gone => Err(format!("{}: {e}", profile.display())),
        _ => Ok(()),
    }
}

/// Pasta de dados do Rush, se é mesmo uma.
pub fn profile_dir() -> Option<PathBuf> {
    let dir = match std::env::var_os("RUSH_PROFILE") {
        Some(p) if !p.is_empty() => PathBuf::from(p),
        Some(_) => return None,
        None => PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Rush"),
    };
    is_profile(&dir).then_some(dir)
}

fn is_profile(dir: &Path) -> bool {
    let real = std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir());
    real && [
        "settings.json",
        "history.jsonl",
        "Cookies.txt",
        "session.json",
    ]
    .iter()
    .any(|f| dir.join(f).is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rush_sys::register::Simulated;

    fn file(name: &str, data: &str) -> File {
        File {
            name: name.into(),
            data: data.as_bytes().to_vec(),
        }
    }

    #[test]
    fn installs_updates_and_leaves_no_trace() {
        let base = std::env::temp_dir().join(format!("rush-instala-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let to = Places {
            dir: base.join("Programas/Rush"),
            start_menu: Some(base.join("Menu")),
            desktop: Some(base.join("Área de trabalho")),
        };
        let mut reg = Simulated::default();
        let v1 = [
            file("rush.exe", "um"),
            file("licenses/MIT.txt", "mit"),
            file("velho/so-na-1.txt", "x"),
        ];
        install(&v1, b"stub", &to, "1.0", &mut reg).unwrap();
        assert_eq!(std::fs::read(to.dir.join("rush.exe")).unwrap(), b"um");
        assert_eq!(std::fs::read(to.dir.join(UNINSTALLER)).unwrap(), b"stub");
        assert!(base.join("Menu/Rush.lnk").is_file());
        assert!(base.join("Área de trabalho/Rush.lnk").is_file());
        assert!(register::is_installed(&reg));
        assert_eq!(
            register::registered_exe(&reg),
            Some(to.dir.join("rush.exe"))
        );
        assert!(!reg.to_reg().contains(".novo"));

        // Atualização, agora sem pedir o atalho da área de trabalho: ele
        // fica, e o arquivo que saiu do pacote some.
        let mut again = to.clone();
        again.desktop = None;
        let v2 = [file("rush.exe", "dois"), file("licenses/MIT.txt", "mit")];
        install(&v2, b"stub2", &again, "2.0", &mut reg).unwrap();
        assert_eq!(std::fs::read(to.dir.join("rush.exe")).unwrap(), b"dois");
        assert!(!to.dir.join("velho").exists());
        assert!(reg.to_reg().contains("\"DisplayVersion\"=\"2.0\""));

        // O que a pessoa pôs na pasta não é apagado.
        std::fs::write(to.dir.join("meu.txt"), "meu").unwrap();
        assert_eq!(
            uninstall(&to.dir, None, &mut reg).unwrap(),
            Vec::<PathBuf>::new()
        );
        assert!(reg.keys.is_empty(), "{}", reg.to_reg());
        let left: Vec<_> = std::fs::read_dir(&to.dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, ["meu.txt"]);
        assert!(!base.join("Menu/Rush.lnk").exists());
        assert!(!base.join("Área de trabalho/Rush.lnk").exists());
        // Não há mais instalação ali.
        assert!(uninstall(&to.dir, None, &mut reg).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Um antivírus que abre um arquivo ou a pasta por um instante não deixa a
    /// remoção pela metade; se ele não solta, o que ficou é dito.
    #[cfg(windows)]
    #[test]
    fn insists_on_what_another_program_holds_and_says_what_stayed() {
        use std::os::windows::fs::OpenOptionsExt;
        const DIRECTORY: u32 = 0x0200_0000; // FILE_FLAG_BACKUP_SEMANTICS
        let base = std::env::temp_dir().join(format!("rush-preso-{}", std::process::id()));
        for (what, forever) in [
            ("rush.exe", false),
            ("licenses", false),
            ("", false),
            ("licenses", true),
        ] {
            let _ = std::fs::remove_dir_all(&base);
            let to = Places {
                dir: base.join("Rush"),
                start_menu: None,
                desktop: None,
            };
            let mut reg = Simulated::default();
            let files = [file("rush.exe", "um"), file("licenses/MIT.txt", "mit")];
            install(&files, b"s", &to, "1", &mut reg).unwrap();
            let hold = std::fs::OpenOptions::new()
                .read(true)
                .share_mode(1 | 2)
                .custom_flags(DIRECTORY)
                .open(to.dir.join(what))
                .unwrap();
            let t = std::thread::spawn(move || {
                std::thread::sleep(PATIENCE.mul_f32(if forever { 4.0 } else { 0.4 }));
                drop(hold);
            });
            let aside = base.join("fora");
            let left = uninstall(&to.dir, Some(&aside), &mut reg).unwrap();
            assert_eq!(to.dir.exists(), forever, "{what:?}");
            // A pasta de fora não está vazia: só a presa entra na lista.
            let stuck = forever.then(|| to.dir.join(what));
            assert_eq!(left, stuck.into_iter().collect::<Vec<_>>(), "{what:?}");
            assert!(aside.join(UNINSTALLER).is_file());
            t.join().unwrap();
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn refuses_while_running_and_ignores_a_forged_list() {
        let base = std::env::temp_dir().join(format!("rush-emuso-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let to = Places {
            dir: base.join("Rush"),
            start_menu: None,
            desktop: None,
        };
        let mut reg = Simulated::default();
        install(&[file("rush.exe", "um")], b"s", &to, "1", &mut reg).unwrap();
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // Como o carregador do Windows: leitura sem dividir a escrita.
            let hold = std::fs::OpenOptions::new()
                .read(true)
                .share_mode(1)
                .open(to.dir.join("rush.exe"))
                .unwrap();
            let r = install(&[file("rush.exe", "dois")], b"s", &to, "2", &mut reg);
            assert_eq!(r, Err(Error::InUse));
            assert_eq!(uninstall(&to.dir, None, &mut reg), Err(Error::InUse));
            drop(hold);
            assert_eq!(std::fs::read(to.dir.join("rush.exe")).unwrap(), b"um");
        }
        let outside = base.join("fora.txt");
        std::fs::write(&outside, "não apague").unwrap();
        std::fs::write(
            to.dir.join(MANIFEST),
            format!(
                "{HEAD}\narquivo ../fora.txt\narquivo rush.exe\narquivo {UNINSTALLER}\natalho {}\n",
                outside.display()
            ),
        )
        .unwrap();
        uninstall(&to.dir, None, &mut reg).unwrap();
        assert!(outside.is_file());
        assert!(!to.dir.exists());
        assert!(!is_profile(&base));
        let _ = std::fs::remove_dir_all(&base);
    }
}
