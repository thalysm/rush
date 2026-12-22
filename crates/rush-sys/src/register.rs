//! Registro do Rush como navegador no Windows, só no `HKEY_CURRENT_USER`
//! (sem administrador): os nomes que aparecem em "Aplicativos padrão", o
//! comando que abre um link e o "Abrir com" dos `.html`.
//!
//! Registrar só **oferece** o Rush: quem escolhe o navegador padrão é a
//! pessoa, na tela do Windows que [`open_default_apps`] abre. Nada aqui
//! grava a escolha (`UserChoice`).
//!
//! As chaves são dados ([`entries`]); o destino é um [`Registry`]. Com
//! `RUSH_REG_DUMP=<arquivo.reg>` tudo vai para esse arquivo e o registro do
//! Windows fica como está — é assim que os testes e o instalador conferem.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Nome da chave em `StartMenuInternet` e em `RegisteredApplications`.
pub const CLIENT: &str = "Rush";
const PROG_URL: &str = "RushURL";
const PROG_HTML: &str = "RushHTML";
const PROG_PDF: &str = "RushPDF";
const HTML_EXTS: [&str; 4] = [".html", ".htm", ".shtml", ".xhtml"];
const DESCRIPTION: &str = "Navegador leve com motor próprio.";
/// Chave do "Aplicativos instalados".
const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Rush";
const APP_PATHS: &str = r"Software\Microsoft\Windows\CurrentVersion\App Paths\rush.exe";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value {
    Text(String),
    Number(u32),
}

/// Um valor a gravar; `name` vazio é o padrão da chave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub key: String,
    pub name: String,
    pub value: Value,
}

/// O que registrar.
#[derive(Clone, Debug)]
pub struct App {
    pub exe: PathBuf,
    /// Oferecer também para `.pdf` (só com um leitor de PDF de verdade).
    pub pdf: bool,
}

/// Dados do desinstalador (só o instalador grava).
#[derive(Clone, Debug)]
pub struct Installed {
    pub dir: PathBuf,
    pub uninstaller: PathBuf,
    pub version: String,
    pub size_kb: u32,
}

/// Onde gravar. Tudo relativo ao `HKEY_CURRENT_USER`.
pub trait Registry {
    fn set(&mut self, key: &str, name: &str, value: &Value) -> Result<(), String>;
    fn text(&self, key: &str, name: &str) -> Option<String>;
    /// Apaga a chave com tudo dentro; não existir não é erro.
    fn delete_tree(&mut self, key: &str) -> Result<(), String>;
    fn delete_value(&mut self, key: &str, name: &str) -> Result<(), String>;
}

fn text(key: impl Into<String>, name: &str, value: impl Into<String>) -> Entry {
    Entry {
        key: key.into(),
        name: name.into(),
        value: Value::Text(value.into()),
    }
}

/// Todos os valores do registro como navegador.
pub fn entries(app: &App) -> Vec<Entry> {
    let exe = app.exe.display().to_string();
    let icon = format!("{exe},0");
    // Um argumento só, entre aspas, depois de `--open-url`: o que vem de
    // fora nunca vira opção do programa.
    let open = format!("\"{exe}\" --open-url \"%1\"");
    let client = format!(r"Software\Clients\StartMenuInternet\{CLIENT}");
    let caps = format!(r"{client}\Capabilities");
    let mut v = vec![
        text(&*client, "", CLIENT),
        text(format!(r"{client}\DefaultIcon"), "", &*icon),
        text(
            format!(r"{client}\shell\open\command"),
            "",
            format!("\"{exe}\""),
        ),
        text(&*caps, "ApplicationName", CLIENT),
        text(&*caps, "ApplicationDescription", DESCRIPTION),
        text(&*caps, "ApplicationIcon", &*icon),
        text(format!(r"{caps}\StartMenu"), "StartMenuInternet", CLIENT),
    ];
    for scheme in ["http", "https"] {
        v.push(text(format!(r"{caps}\URLAssociations"), scheme, PROG_URL));
    }
    let mut kinds = vec![(PROG_URL, "Endereço da web"), (PROG_HTML, "Página da web")];
    let mut files: Vec<(&str, &str)> = HTML_EXTS.iter().map(|e| (*e, PROG_HTML)).collect();
    if app.pdf {
        kinds.push((PROG_PDF, "Documento PDF"));
        files.push((".pdf", PROG_PDF));
    }
    for (ext, prog) in files {
        v.push(text(format!(r"{caps}\FileAssociations"), ext, prog));
        // "Abrir com": acrescenta o Rush sem mexer em quem já abre.
        v.push(text(
            format!(r"Software\Classes\{ext}\OpenWithProgids"),
            prog,
            "",
        ));
    }
    for (prog, label) in kinds {
        let k = format!(r"Software\Classes\{prog}");
        v.push(text(&*k, "", label));
        v.push(text(&*k, "FriendlyTypeName", label));
        if prog == PROG_URL {
            v.push(text(&*k, "URL Protocol", ""));
        }
        v.push(text(format!(r"{k}\DefaultIcon"), "", &*icon));
        v.push(text(format!(r"{k}\shell\open\command"), "", &*open));
        let a = format!(r"{k}\Application");
        v.push(text(&*a, "ApplicationName", CLIENT));
        v.push(text(&*a, "ApplicationDescription", DESCRIPTION));
        v.push(text(&*a, "ApplicationIcon", &*icon));
        v.push(text(&*a, "AppUserModelId", crate::APP_ID));
    }
    v.push(text(APP_PATHS, "", &*exe));
    // Por último: é o que faz o Windows listar o Rush, já completo.
    v.push(text(
        r"Software\RegisteredApplications",
        CLIENT,
        caps.clone(),
    ));
    v
}

/// Os valores de "Aplicativos instalados".
pub fn uninstall_entries(app: &App, i: &Installed) -> Vec<Entry> {
    let un = i.uninstaller.display().to_string();
    let number = |name: &str, n: u32| Entry {
        key: UNINSTALL.into(),
        name: name.into(),
        value: Value::Number(n),
    };
    vec![
        text(UNINSTALL, "DisplayName", CLIENT),
        text(UNINSTALL, "DisplayVersion", &*i.version),
        text(UNINSTALL, "Publisher", "Projeto Rush"),
        text(UNINSTALL, "DisplayIcon", format!("{},0", app.exe.display())),
        text(UNINSTALL, "InstallLocation", i.dir.display().to_string()),
        text(
            UNINSTALL,
            "UninstallString",
            format!("\"{un}\" --uninstall"),
        ),
        text(
            UNINSTALL,
            "QuietUninstallString",
            format!("\"{un}\" --uninstall --silent"),
        ),
        number("NoModify", 1),
        number("NoRepair", 1),
        number("EstimatedSize", i.size_kb),
    ]
}

pub fn write(reg: &mut dyn Registry, entries: &[Entry]) -> Result<(), String> {
    for e in entries {
        reg.set(&e.key, &e.name, &e.value)?;
    }
    Ok(())
}

/// Tira tudo o que [`entries`] e [`uninstall_entries`] gravam, e só isso.
pub fn unregister(reg: &mut dyn Registry) -> Result<(), String> {
    // Primeiro sai da lista do Windows; depois, o resto.
    let mut errs = Vec::new();
    let mut check = |r: Result<(), String>| {
        if let Err(e) = r {
            errs.push(e);
        }
    };
    check(reg.delete_value(r"Software\RegisteredApplications", CLIENT));
    for (ext, prog) in HTML_EXTS
        .iter()
        .map(|e| (*e, PROG_HTML))
        .chain([(".pdf", PROG_PDF)])
    {
        check(reg.delete_value(&format!(r"Software\Classes\{ext}\OpenWithProgids"), prog));
    }
    for prog in [PROG_URL, PROG_HTML, PROG_PDF] {
        check(reg.delete_tree(&format!(r"Software\Classes\{prog}")));
    }
    check(reg.delete_tree(&format!(r"Software\Clients\StartMenuInternet\{CLIENT}")));
    check(reg.delete_tree(APP_PATHS));
    check(reg.delete_tree(UNINSTALL));
    // O nome das notificações ([`crate::register_app_identity`]).
    check(reg.delete_tree(&format!(
        r"Software\Classes\AppUserModelId\{}",
        crate::APP_ID
    )));
    errs.into_iter().next().map_or(Ok(()), Err)
}

/// Tira só a entrada de "Aplicativos instalados".
pub fn remove_installed(reg: &mut dyn Registry) -> Result<(), String> {
    reg.delete_tree(UNINSTALL)
}

/// O `rush.exe` que os links abrem hoje, se o Rush está registrado.
pub fn registered_exe(reg: &dyn Registry) -> Option<PathBuf> {
    reg.text(r"Software\RegisteredApplications", CLIENT)?;
    let cmd = reg.text(
        &format!(r"Software\Classes\{PROG_URL}\shell\open\command"),
        "",
    )?;
    let exe = cmd.strip_prefix('"')?.split('"').next()?;
    Some(PathBuf::from(exe))
}

/// Foi posto aqui pelo instalador?
pub fn is_installed(reg: &dyn Registry) -> bool {
    reg.text(UNINSTALL, "UninstallString").is_some()
}

/// O que a pessoa escolheu no Windows (só leitura).
pub fn is_default_for(reg: &dyn Registry, scheme: &str) -> bool {
    let key = format!(
        r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\{scheme}\UserChoice"
    );
    reg.text(&key, "ProgId").as_deref() == Some(PROG_URL)
}

/// Um registro de mentira, na memória, que se escreve como arquivo `.reg`.
#[derive(Clone, Debug, Default)]
pub struct Simulated {
    pub keys: BTreeMap<String, BTreeMap<String, Value>>,
    file: Option<PathBuf>,
}

impl Simulated {
    /// Continua do que já está no arquivo e o reescreve a cada mudança.
    pub fn at(file: &Path) -> Simulated {
        let mut s = std::fs::read(file)
            .ok()
            .map(|b| Simulated::parse(&b))
            .unwrap_or_default();
        s.file = Some(file.to_path_buf());
        s
    }

    /// Texto de um arquivo `.reg` (importável pelo Editor do Registro).
    pub fn to_reg(&self) -> String {
        let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
        let mut o = String::from("Windows Registry Editor Version 5.00\r\n");
        for (key, values) in &self.keys {
            o.push_str(&format!("\r\n[HKEY_CURRENT_USER\\{key}]\r\n"));
            for (name, v) in values {
                let n = if name.is_empty() {
                    "@".to_string()
                } else {
                    format!("\"{}\"", esc(name))
                };
                match v {
                    Value::Text(t) => o.push_str(&format!("{n}=\"{}\"\r\n", esc(t))),
                    Value::Number(d) => o.push_str(&format!("{n}=dword:{d:08x}\r\n")),
                }
            }
        }
        o
    }

    /// Lê o que [`Simulated::to_reg`] escreve (UTF-16 com BOM ou UTF-8).
    pub fn parse(b: &[u8]) -> Simulated {
        let s = match b {
            [0xff, 0xfe, rest @ ..] => {
                let u: Vec<u16> = rest
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                String::from_utf16_lossy(&u)
            }
            _ => String::from_utf8_lossy(b).into_owned(),
        };
        // Lê um texto entre aspas; devolve também o que sobra da linha.
        fn quoted(s: &str) -> Option<(String, &str)> {
            let mut out = String::new();
            let mut it = s.strip_prefix('"')?.char_indices();
            while let Some((i, c)) = it.next() {
                match c {
                    '\\' => out.push(it.next()?.1),
                    '"' => return Some((out, &s[i + 2..])),
                    _ => out.push(c),
                }
            }
            None
        }
        let mut sim = Simulated::default();
        let mut key = String::new();
        for line in s.lines() {
            if let Some(k) = line
                .strip_prefix("[HKEY_CURRENT_USER\\")
                .and_then(|k| k.strip_suffix(']'))
            {
                key = k.to_string();
                sim.keys.entry(key.clone()).or_default();
                continue;
            }
            let Some((name, rest)) = line
                .strip_prefix('@')
                .map(|r| (String::new(), r))
                .or_else(|| quoted(line))
            else {
                continue;
            };
            let Some(v) = rest.strip_prefix('=') else {
                continue;
            };
            let value = match v.strip_prefix("dword:") {
                Some(h) => u32::from_str_radix(h, 16).ok().map(Value::Number),
                None => quoted(v).map(|(t, _)| Value::Text(t)),
            };
            if let Some(value) = value {
                sim.keys.entry(key.clone()).or_default().insert(name, value);
            }
        }
        sim
    }

    fn save(&self) -> Result<(), String> {
        let Some(f) = &self.file else {
            return Ok(());
        };
        let mut b = vec![0xff, 0xfe];
        for u in self.to_reg().encode_utf16() {
            b.extend_from_slice(&u.to_le_bytes());
        }
        std::fs::write(f, b).map_err(|e| format!("{}: {e}", f.display()))
    }
}

impl Registry for Simulated {
    fn set(&mut self, key: &str, name: &str, value: &Value) -> Result<(), String> {
        self.keys
            .entry(key.into())
            .or_default()
            .insert(name.into(), value.clone());
        self.save()
    }

    fn text(&self, key: &str, name: &str) -> Option<String> {
        match self.keys.get(key)?.get(name)? {
            Value::Text(t) => Some(t.clone()),
            Value::Number(_) => None,
        }
    }

    fn delete_tree(&mut self, key: &str) -> Result<(), String> {
        let inside = format!("{key}\\");
        self.keys.retain(|k, _| k != key && !k.starts_with(&inside));
        self.save()
    }

    fn delete_value(&mut self, key: &str, name: &str) -> Result<(), String> {
        if let Some(k) = self.keys.get_mut(key) {
            k.remove(name);
            if k.is_empty() {
                self.keys.remove(key);
            }
        }
        self.save()
    }
}

/// O registro a usar: o do usuário, ou o arquivo de `RUSH_REG_DUMP`.
pub fn current() -> Result<Box<dyn Registry>, String> {
    if let Some(f) = std::env::var_os("RUSH_REG_DUMP") {
        return Ok(Box::new(Simulated::at(Path::new(&f))));
    }
    crate::imp::user_registry()
}

/// O registro é de mentira (`RUSH_REG_DUMP`)?
pub fn simulated() -> bool {
    std::env::var_os("RUSH_REG_DUMP").is_some()
}

/// Avisa o shell que as associações mudaram.
pub fn announce() {
    if !simulated() {
        crate::imp::associations_changed();
    }
}

/// Abre "Aplicativos padrão" do Windows na página do Rush. A escolha é da
/// pessoa.
pub fn open_default_apps() -> Result<(), String> {
    if simulated() {
        return Ok(());
    }
    crate::imp::open_default_apps(CLIENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(pdf: bool) -> App {
        App {
            exe: PathBuf::from(r"C:\Pasta com espaço\Rush\rush.exe"),
            pdf,
        }
    }

    #[test]
    fn registers_a_browser_the_windows_way() {
        let mut r = Simulated::default();
        write(&mut r, &entries(&app(false))).unwrap();
        let caps = r.text(r"Software\RegisteredApplications", "Rush").unwrap();
        let t = |k: &str, n: &str| r.text(k, n);
        assert_eq!(t(&caps, "ApplicationName").as_deref(), Some("Rush"));
        for s in ["http", "https"] {
            let prog = t(&format!(r"{caps}\URLAssociations"), s).unwrap();
            assert_eq!(
                t(&format!(r"Software\Classes\{prog}\shell\open\command"), "").as_deref(),
                Some(r#""C:\Pasta com espaço\Rush\rush.exe" --open-url "%1""#)
            );
            // Sem isto o Windows não o trata como protocolo.
            assert_eq!(
                t(&format!(r"Software\Classes\{prog}"), "URL Protocol").as_deref(),
                Some("")
            );
        }
        for e in [".html", ".htm"] {
            assert_eq!(
                t(&format!(r"{caps}\FileAssociations"), e).as_deref(),
                Some("RushHTML")
            );
            assert!(t(
                &format!(r"Software\Classes\{e}\OpenWithProgids"),
                "RushHTML"
            )
            .is_some());
            // O dono atual da extensão não muda.
            assert!(t(&format!(r"Software\Classes\{e}"), "").is_none());
        }
        assert!(!r.to_reg().contains(".pdf"));
        assert!(!r.to_reg().contains("UserChoice"));
        assert_eq!(registered_exe(&r), Some(app(false).exe));
        assert!(!is_default_for(&r, "https"));
        write(&mut r, &entries(&app(true))).unwrap();
        assert!(r.to_reg().contains("\".pdf\"=\"RushPDF\""));
    }

    #[test]
    fn unregister_removes_only_what_is_ours() {
        let mut r = Simulated::default();
        let other = r"Software\Classes\.html\OpenWithProgids";
        r.set(other, "FirefoxHTML", &Value::Text(String::new()))
            .unwrap();
        r.set(
            r"Software\RegisteredApplications",
            "Firefox",
            &Value::Text("x".into()),
        )
        .unwrap();
        r.set(
            r"Software\Clients\StartMenuInternet\Rushmore",
            "",
            &Value::Text("outro".into()),
        )
        .unwrap();
        let before = r.keys.clone();
        write(&mut r, &entries(&app(true))).unwrap();
        let inst = Installed {
            dir: r"C:\Rush".into(),
            uninstaller: r"C:\Rush\desinstalar.exe".into(),
            version: "1.0".into(),
            size_kb: 10,
        };
        write(&mut r, &uninstall_entries(&app(true), &inst)).unwrap();
        assert_ne!(r.keys, before);
        unregister(&mut r).unwrap();
        assert_eq!(r.keys, before);
        // De novo: não há o que apagar, e não é erro.
        unregister(&mut r).unwrap();
        assert_eq!(registered_exe(&r), None);
    }

    #[test]
    fn reg_file_round_trips() {
        let dir = std::env::temp_dir().join(format!("rush-reg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.reg");
        let mut r = Simulated::at(&f);
        write(&mut r, &entries(&app(true))).unwrap();
        r.set("K", "n\"ú\\", &Value::Number(0x1f)).unwrap();
        let again = Simulated::at(&f);
        assert_eq!(again.keys, r.keys);
        assert!(r.to_reg().contains("dword:0000001f"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
