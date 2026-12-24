//! Integração com o shell do sistema para downloads e favoritos: abrir um
//! arquivo com o programa padrão, mostrá-lo na pasta, o diálogo "Salvar
//! como", a marca "veio da internet" (Mark-of-the-Web) e o fuso local.

use std::io;
use std::path::{Path, PathBuf};

/// Conteúdo do fluxo alternativo `Zone.Identifier` (zona 3 = Internet).
/// Sem usuário e senha na URL (o Chrome faz o mesmo).
pub fn zone_identifier(url: &str, referrer: Option<&str>) -> String {
    fn clean(u: &str) -> String {
        match u.split_once("://") {
            Some((scheme, rest)) => {
                let (auth, tail) = match rest.find(['/', '?', '#']) {
                    Some(i) => rest.split_at(i),
                    None => (rest, ""),
                };
                let host = auth.rsplit_once('@').map_or(auth, |(_, h)| h);
                format!("{scheme}://{host}{tail}")
            }
            None => u.to_string(),
        }
        .replace(['\r', '\n'], "")
    }
    let mut s = String::from("[ZoneTransfer]\r\nZoneId=3\r\n");
    if let Some(r) = referrer.filter(|r| r.starts_with("http")) {
        s.push_str(&format!("ReferrerUrl={}\r\n", clean(r)));
    }
    if url.starts_with("http") {
        s.push_str(&format!("HostUrl={}\r\n", clean(url)));
    }
    s
}

/// Marca um arquivo baixado como vindo da internet: o Windows (SmartScreen,
/// Office em modo protegido) trata executáveis e documentos com cautela.
/// Em volumes sem fluxos alternativos (FAT32) ou fora do Windows, nada.
pub fn mark_of_the_web(path: &Path, url: &str, referrer: Option<&str>) -> io::Result<()> {
    if !cfg!(windows) {
        return Ok(());
    }
    let mut ads = path.as_os_str().to_owned();
    ads.push(":Zone.Identifier");
    std::fs::write(PathBuf::from(ads), zone_identifier(url, referrer))
}

#[cfg(windows)]
mod imp {
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::ptr::{null, null_mut};

    fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct SystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        millis: u16,
    }

    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn FileTimeToSystemTime(ft: *const FileTime, st: *mut SystemTime) -> i32;
        fn SystemTimeToFileTime(st: *const SystemTime, ft: *mut FileTime) -> i32;
        fn SystemTimeToTzSpecificLocalTime(
            tz: *const core::ffi::c_void,
            utc: *const SystemTime,
            local: *mut SystemTime,
        ) -> i32;
    }

    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            hwnd: *mut core::ffi::c_void,
            op: *const u16,
            file: *const u16,
            params: *const u16,
            dir: *const u16,
            show: i32,
        ) -> isize;
    }

    /// Unix (s) ↔ FILETIME (100 ns desde 1601).
    const EPOCH_DIFF: u64 = 11_644_473_600;

    pub fn utc_offset_minutes(unix: u64) -> i32 {
        let t = (unix + EPOCH_DIFF) * 10_000_000;
        let ft = FileTime {
            low: t as u32,
            high: (t >> 32) as u32,
        };
        let mut utc = SystemTime::default();
        let mut local = SystemTime::default();
        let mut back = FileTime::default();
        // SAFETY: ponteiros para valores locais válidos durante as chamadas.
        unsafe {
            if FileTimeToSystemTime(&ft, &mut utc) == 0
                || SystemTimeToTzSpecificLocalTime(null(), &utc, &mut local) == 0
                || SystemTimeToFileTime(&local, &mut back) == 0
            {
                return 0;
            }
        }
        let l = ((back.high as u64) << 32 | back.low as u64) as i64;
        ((l - t as i64) / 600_000_000) as i32
    }

    pub fn open_path(path: &Path) -> io::Result<()> {
        let file = wide(path.as_os_str());
        let op: Vec<u16> = "open\0".encode_utf16().collect();
        // SAFETY: textos UTF-16 terminados em zero, vivos durante a chamada.
        let r = unsafe { ShellExecuteW(null_mut(), op.as_ptr(), file.as_ptr(), null(), null(), 1) };
        if r > 32 {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "o Windows não conseguiu abrir o arquivo (código {r})"
            )))
        }
    }

    pub fn open_system_uri(uri: &str) -> Result<(), String> {
        let file = wide(std::ffi::OsStr::new(uri));
        let op: Vec<u16> = "open\0".encode_utf16().collect();
        // SAFETY: textos UTF-16 terminados em zero, vivos durante a chamada.
        let r = unsafe { ShellExecuteW(null_mut(), op.as_ptr(), file.as_ptr(), null(), null(), 1) };
        if r > 32 {
            Ok(())
        } else {
            Err(format!("o Windows não abriu o endereço (código {r})"))
        }
    }

    pub fn reveal_path(path: &Path) -> io::Result<()> {
        let p = path.to_string_lossy().replace('"', "");
        if path.exists() {
            std::process::Command::new("explorer.exe")
                .raw_arg(format!("/select,\"{p}\""))
                .spawn()
                .map(|_| ())
        } else {
            let dir = path.parent().unwrap_or(path);
            std::process::Command::new("explorer.exe")
                .raw_arg(format!("\"{}\"", dir.to_string_lossy().replace('"', "")))
                .spawn()
                .map(|_| ())
        }
    }

    #[repr(C)]
    struct OpenFileNameW {
        l_struct_size: u32,
        hwnd_owner: *mut core::ffi::c_void,
        h_instance: *mut core::ffi::c_void,
        lpstr_filter: *const u16,
        lpstr_custom_filter: *mut u16,
        n_max_custom_filter: u32,
        n_filter_index: u32,
        lpstr_file: *mut u16,
        n_max_file: u32,
        lpstr_file_title: *mut u16,
        n_max_file_title: u32,
        lpstr_initial_dir: *const u16,
        lpstr_title: *const u16,
        flags: u32,
        n_file_offset: u16,
        n_file_extension: u16,
        lpstr_def_ext: *const u16,
        l_cust_data: usize,
        lpfn_hook: usize,
        lp_template_name: *const u16,
        pv_reserved: *mut core::ffi::c_void,
        dw_reserved: u32,
        flags_ex: u32,
    }

    #[link(name = "shlwapi")]
    extern "system" {
        fn AssocQueryStringW(
            flags: u32,
            str: i32,
            assoc: *const u16,
            extra: *const u16,
            out: *mut u16,
            len: *mut u32,
        ) -> i32;
    }

    const ASSOCF_IS_PROTOCOL: u32 = 0x1000;
    const ASSOCSTR_FRIENDLYAPPNAME: i32 = 4;

    pub fn link_program(scheme: &str) -> Option<String> {
        let name = wide(std::ffi::OsStr::new(scheme));
        let mut buf = [0u16; 260];
        let mut len = buf.len() as u32;
        // SAFETY: `name` termina em zero e `len` é o tamanho de `buf`, vivos
        // durante a chamada.
        let r = unsafe {
            AssocQueryStringW(
                ASSOCF_IS_PROTOCOL,
                ASSOCSTR_FRIENDLYAPPNAME,
                name.as_ptr(),
                null(),
                buf.as_mut_ptr(),
                &mut len,
            )
        };
        let end = buf.iter().position(|&c| c == 0)?;
        (r == 0 && end > 0).then(|| String::from_utf16_lossy(&buf[..end]))
    }

    #[link(name = "comdlg32")]
    extern "system" {
        fn GetSaveFileNameW(lpofn: *mut OpenFileNameW) -> i32;
    }

    const OFN_OVERWRITEPROMPT: u32 = 0x0000_0002;
    const OFN_NOCHANGEDIR: u32 = 0x0000_0008;
    const OFN_PATHMUSTEXIST: u32 = 0x0000_0800;
    const OFN_EXPLORER: u32 = 0x0008_0000;

    pub fn save_file_dialog_typed(
        default_name: &str,
        dir: Option<&Path>,
        filter: &[(&str, &str)],
    ) -> Option<(PathBuf, usize)> {
        let mut spec = String::new();
        for (label, pat) in filter {
            spec.push_str(&format!("{label}\0{pat}\0"));
        }
        spec.push_str("Todos os arquivos (*.*)\0*.*\0\0");
        let filter: Vec<u16> = spec.encode_utf16().collect();
        let mut buf = vec![0u16; 4096];
        for (i, c) in default_name.encode_utf16().take(buf.len() - 1).enumerate() {
            buf[i] = c;
        }
        let ext: Vec<u16> = default_name
            .rsplit_once('.')
            .map_or("", |(_, e)| e)
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let dir = dir.map(|d| wide(d.as_os_str()));
        let mut ofn = OpenFileNameW {
            l_struct_size: size_of::<OpenFileNameW>() as u32,
            hwnd_owner: null_mut(),
            h_instance: null_mut(),
            lpstr_filter: filter.as_ptr(),
            lpstr_custom_filter: null_mut(),
            n_max_custom_filter: 0,
            n_filter_index: 1,
            lpstr_file: buf.as_mut_ptr(),
            n_max_file: buf.len() as u32,
            lpstr_file_title: null_mut(),
            n_max_file_title: 0,
            lpstr_initial_dir: dir.as_ref().map_or(null(), |d| d.as_ptr()),
            lpstr_title: null(),
            flags: OFN_EXPLORER | OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
            n_file_offset: 0,
            n_file_extension: 0,
            lpstr_def_ext: ext.as_ptr(),
            l_cust_data: 0,
            lpfn_hook: 0,
            lp_template_name: null(),
            pv_reserved: null_mut(),
            dw_reserved: 0,
            flags_ex: 0,
        };
        // SAFETY: `ofn` aponta para `filter`, `buf`, `ext` e `dir`, vivos durante a
        // chamada síncrona.
        if unsafe { GetSaveFileNameW(&mut ofn) } == 0 {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        // O índice do Windows começa em 1.
        let kind = (ofn.n_filter_index as usize).saturating_sub(1);
        (end > 0).then(|| (PathBuf::from(String::from_utf16_lossy(&buf[..end])), kind))
    }
}

#[cfg(not(windows))]
mod imp {
    use std::io;
    use std::path::{Path, PathBuf};

    pub fn utc_offset_minutes(_unix: u64) -> i32 {
        0
    }

    fn opener() -> &'static str {
        if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        }
    }

    pub fn open_path(path: &Path) -> io::Result<()> {
        std::process::Command::new(opener())
            .arg(path)
            .spawn()
            .map(|_| ())
    }

    pub fn link_program(_scheme: &str) -> Option<String> {
        Some("o programa padrão".into())
    }

    pub fn open_system_uri(uri: &str) -> Result<(), String> {
        open_path(Path::new(uri)).map_err(|e| e.to_string())
    }

    pub fn reveal_path(path: &Path) -> io::Result<()> {
        let dir = if path.is_dir() {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        open_path(dir)
    }

    pub fn save_file_dialog_typed(
        _default_name: &str,
        _dir: Option<&Path>,
        _filter: &[(&str, &str)],
    ) -> Option<(PathBuf, usize)> {
        None
    }
}

/// Minutos a leste de UTC no fuso do sistema, no instante `unix` (segundos),
/// com o horário de verão daquela data.
pub fn utc_offset_minutes(unix: u64) -> i32 {
    imp::utc_offset_minutes(unix)
}

/// Abre o arquivo com o programa padrão do sistema.
pub fn open_path(path: &Path) -> io::Result<()> {
    imp::open_path(path)
}

/// Abre uma tela do Windows (`ms-settings:…`). Só com endereços fixos do
/// próprio Rush.
#[cfg(windows)]
pub(crate) fn open_system_uri(uri: &str) -> Result<(), String> {
    debug_assert!(uri.starts_with("ms-settings:"));
    imp::open_system_uri(uri)
}

/// Nome do programa que abre links `scheme:` neste computador.
pub fn link_program(scheme: &str) -> Option<String> {
    imp::link_program(scheme)
}

/// Entrega um link ao programa registrado para o esquema dele. Quem chama já
/// conferiu o endereço e perguntou à pessoa; aqui só passa o que não pode
/// virar um caminho nem outro argumento.
pub fn open_link(url: &str) -> Result<(), String> {
    let ok = url.split_once(':').is_some_and(|(s, _)| s.len() > 1)
        && url.bytes().all(|b| b.is_ascii_graphic() && b != b'"');
    if !ok {
        return Err("endereço recusado".into());
    }
    imp::open_system_uri(url)
}

/// Abre a pasta do arquivo com ele selecionado.
pub fn reveal_path(path: &Path) -> io::Result<()> {
    imp::reveal_path(path)
}

/// Diálogo "Salvar como". `filter`: pares (descrição, padrão `*.ext`).
pub fn save_file_dialog_filtered(default_name: &str, filter: &[(&str, &str)]) -> Option<PathBuf> {
    save_file_dialog_typed(default_name, None, filter).map(|(p, _)| p)
}

/// O mesmo, começando em `dir` e com o tipo escolhido: a posição em `filter`
/// (o tamanho dela: "Todos os arquivos").
pub fn save_file_dialog_typed(
    default_name: &str,
    dir: Option<&Path>,
    filter: &[(&str, &str)],
) -> Option<(PathBuf, usize)> {
    imp::save_file_dialog_typed(default_name, dir, filter)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zone_identifier_strips_credentials() {
        let z = zone_identifier(
            "https://user:pw@dl.test/a.exe?x=1",
            Some("https://site.test/page"),
        );
        assert_eq!(
            z,
            "[ZoneTransfer]\r\nZoneId=3\r\nReferrerUrl=https://site.test/page\r\nHostUrl=https://dl.test/a.exe?x=1\r\n"
        );
        assert_eq!(
            zone_identifier("blob:x", None),
            "[ZoneTransfer]\r\nZoneId=3\r\n"
        );
    }

    #[test]
    fn a_path_or_a_quote_is_not_a_link() {
        for bad in ["", "C:/a.exe", "\\\\srv\\a", "x:\"b", "abc:a b", "abc:\n"] {
            assert!(open_link(bad).is_err(), "{bad:?}");
        }
        assert_eq!(link_program("rush-esquema-que-nao-existe"), None);
    }

    #[test]
    fn offset_is_sane() {
        let o = utc_offset_minutes(1_766_000_000);
        assert!((-14 * 60..=14 * 60).contains(&o));
    }

    #[cfg(windows)]
    #[test]
    fn writes_zone_identifier_stream() {
        let dir = std::env::temp_dir().join(format!("rush-motw-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.exe");
        std::fs::write(&f, b"MZ").unwrap();
        if mark_of_the_web(&f, "https://dl.test/a.exe", None).is_ok() {
            let mut ads = f.as_os_str().to_owned();
            ads.push(":Zone.Identifier");
            let text = std::fs::read_to_string(PathBuf::from(ads)).unwrap();
            assert!(text.contains("ZoneId=3"));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
