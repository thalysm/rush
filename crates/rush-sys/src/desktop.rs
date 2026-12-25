//! Preferências e diálogos do sistema usados pelas configurações do
//! navegador: tema claro/escuro do sistema, "salvar como" e escolher pasta.
//! Só o processo do navegador chama (o renderer não tem janela nem disco).

use std::path::PathBuf;

/// O sistema pede tema claro para os aplicativos? No Windows lê
/// `AppsUseLightTheme` em
/// `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize`.
/// `None` se não der para saber (fora do Windows, chave ausente).
pub fn system_prefers_light() -> Option<bool> {
    imp::system_prefers_light()
}

/// As cores do alto contraste do Windows, se ele está ligado (0xRRGGBB):
/// janela, texto, link, botão, texto do botão, realce, texto do realce e
/// desligado.
pub fn high_contrast() -> Option<[u32; 8]> {
    imp::high_contrast()
}

/// A pessoa desligou os efeitos de animação do Windows?
pub fn system_animations_off() -> bool {
    imp::system_animations_off()
}

/// Diálogo "Salvar como" com o nome sugerido, começando em `dir`.
/// `None` se o usuário cancelar.
pub fn save_file_dialog(suggested: &str, dir: Option<&std::path::Path>) -> Option<PathBuf> {
    imp::save_file_dialog(suggested, dir)
}

/// Diálogo para escolher uma pasta. `None` se o usuário cancelar.
pub fn pick_folder_dialog(title: &str) -> Option<PathBuf> {
    imp::pick_folder_dialog(title)
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::ptr::{null, null_mut};

    const HKEY_CURRENT_USER: isize = 0x8000_0001u32 as i32 as isize;
    const RRF_RT_REG_DWORD: u32 = 0x0000_0010;

    #[link(name = "advapi32")]
    extern "system" {
        fn RegGetValueW(
            hkey: isize,
            sub_key: *const u16,
            value: *const u16,
            flags: u32,
            kind: *mut u32,
            data: *mut c_void,
            len: *mut u32,
        ) -> i32;
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn system_prefers_light() -> Option<bool> {
        let key = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
        let name = wide("AppsUseLightTheme");
        let mut v: u32 = 0;
        let mut len = std::mem::size_of::<u32>() as u32;
        // SAFETY: buffers válidos e do tamanho informado durante a chamada.
        let r = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_DWORD,
                null_mut(),
                (&mut v as *mut u32).cast(),
                &mut len,
            )
        };
        (r == 0).then_some(v != 0)
    }

    #[repr(C)]
    struct HighContrastW {
        cb_size: u32,
        flags: u32,
        scheme: *mut u16,
    }

    #[link(name = "user32")]
    extern "system" {
        fn SystemParametersInfoW(action: u32, param: u32, data: *mut c_void, win_ini: u32) -> i32;
        fn GetSysColor(index: i32) -> u32;
    }

    const SPI_GETHIGHCONTRAST: u32 = 0x0042;
    const SPI_GETCLIENTAREAANIMATION: u32 = 0x1042;
    const HCF_HIGHCONTRASTON: u32 = 1;
    /// `COLOR_WINDOW`, `WINDOWTEXT`, `HOTLIGHT`, `BTNFACE`, `BTNTEXT`,
    /// `HIGHLIGHT`, `HIGHLIGHTTEXT` e `GRAYTEXT`.
    const SYS_COLORS: [i32; 8] = [5, 8, 26, 15, 18, 13, 14, 17];

    pub fn high_contrast() -> Option<[u32; 8]> {
        let size = std::mem::size_of::<HighContrastW>() as u32;
        let mut hc = HighContrastW {
            cb_size: size,
            flags: 0,
            scheme: null_mut(),
        };
        // SAFETY: a estrutura tem o tamanho informado; o texto do esquema é
        // do sistema e não é lido.
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETHIGHCONTRAST,
                size,
                (&mut hc as *mut HighContrastW).cast(),
                0,
            )
        };
        if ok == 0 || hc.flags & HCF_HIGHCONTRASTON == 0 {
            return None;
        }
        // SAFETY: sem ponteiros. `COLORREF` é 0x00BBGGRR.
        Some(SYS_COLORS.map(|i| unsafe { GetSysColor(i) }.swap_bytes() >> 8))
    }

    pub fn system_animations_off() -> bool {
        let mut on: i32 = 1;
        // SAFETY: a chamada escreve um BOOL em `on`.
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                (&mut on as *mut i32).cast(),
                0,
            )
        };
        ok != 0 && on == 0
    }

    #[repr(C)]
    struct OpenFileNameW {
        l_struct_size: u32,
        hwnd_owner: *mut c_void,
        h_instance: *mut c_void,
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
        pv_reserved: *mut c_void,
        dw_reserved: u32,
        flags_ex: u32,
    }

    #[link(name = "comdlg32")]
    extern "system" {
        fn GetSaveFileNameW(lpofn: *mut OpenFileNameW) -> i32;
    }

    const OFN_OVERWRITEPROMPT: u32 = 0x0000_0002;
    const OFN_NOCHANGEDIR: u32 = 0x0000_0008;
    const OFN_PATHMUSTEXIST: u32 = 0x0000_0800;
    const OFN_EXPLORER: u32 = 0x0008_0000;

    pub fn save_file_dialog(suggested: &str, dir: Option<&Path>) -> Option<PathBuf> {
        let mut buf = vec![0u16; 4096];
        let name: Vec<u16> = suggested.encode_utf16().take(buf.len() - 1).collect();
        buf[..name.len()].copy_from_slice(&name);
        let filter: Vec<u16> = "Todos os arquivos\0*.*\0\0".encode_utf16().collect();
        let dir_w: Option<Vec<u16>> = dir.map(|d| {
            d.as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect()
        });
        let mut ofn = OpenFileNameW {
            l_struct_size: std::mem::size_of::<OpenFileNameW>() as u32,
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
            lpstr_initial_dir: dir_w.as_ref().map_or(null(), |d| d.as_ptr()),
            lpstr_title: null(),
            flags: OFN_EXPLORER | OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
            n_file_offset: 0,
            n_file_extension: 0,
            lpstr_def_ext: null(),
            l_cust_data: 0,
            lpfn_hook: 0,
            lp_template_name: null(),
            pv_reserved: null_mut(),
            dw_reserved: 0,
            flags_ex: 0,
        };
        // SAFETY: `ofn` aponta para buffers vivos durante a chamada síncrona.
        if unsafe { GetSaveFileNameW(&mut ofn) } == 0 {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        (end > 0).then(|| PathBuf::from(String::from_utf16_lossy(&buf[..end])))
    }

    #[repr(C)]
    struct BrowseInfoW {
        hwnd_owner: *mut c_void,
        pidl_root: *const c_void,
        psz_display_name: *mut u16,
        lpsz_title: *const u16,
        ul_flags: u32,
        lpfn: usize,
        l_param: isize,
        i_image: i32,
    }

    #[link(name = "shell32")]
    extern "system" {
        fn SHBrowseForFolderW(bi: *const BrowseInfoW) -> *mut c_void;
        fn SHGetPathFromIDListW(pidl: *const c_void, path: *mut u16) -> i32;
    }

    #[link(name = "ole32")]
    extern "system" {
        fn CoInitializeEx(reserved: *const c_void, coinit: u32) -> i32;
        fn CoUninitialize();
        fn CoTaskMemFree(pv: *mut c_void);
    }

    const BIF_RETURNONLYFSDIRS: u32 = 0x0001;
    const BIF_NEWDIALOGSTYLE: u32 = 0x0040;
    const COINIT_APARTMENTTHREADED: u32 = 0x2;

    pub fn pick_folder_dialog(title: &str) -> Option<PathBuf> {
        let title = wide(title);
        let mut display = vec![0u16; 260];
        let bi = BrowseInfoW {
            hwnd_owner: null_mut(),
            pidl_root: null(),
            psz_display_name: display.as_mut_ptr(),
            lpsz_title: title.as_ptr(),
            ul_flags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
            lpfn: 0,
            l_param: 0,
            i_image: 0,
        };
        // O `CoUninitialize` do fim não pode desmontar o COM das outras threads.
        crate::win::shell::ensure_mta();
        // SAFETY: o diálogo novo precisa de COM na thread (STA); `bi` e os
        // buffers vivem durante a chamada; o PIDL devolvido é liberado.
        unsafe {
            let hr = CoInitializeEx(null(), COINIT_APARTMENTTHREADED);
            let pidl = SHBrowseForFolderW(&bi);
            let out = if pidl.is_null() {
                None
            } else {
                let mut path = vec![0u16; 1024];
                let ok = SHGetPathFromIDListW(pidl, path.as_mut_ptr()) != 0;
                CoTaskMemFree(pidl);
                let end = path.iter().position(|&c| c == 0).unwrap_or(0);
                (ok && end > 0).then(|| PathBuf::from(String::from_utf16_lossy(&path[..end])))
            };
            if hr >= 0 {
                CoUninitialize();
            }
            out
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::path::{Path, PathBuf};

    pub fn system_prefers_light() -> Option<bool> {
        // GNOME/GTK: `GTK_THEME=...:light` ou `...:dark`.
        let t = std::env::var("GTK_THEME").ok()?;
        let t = t.to_ascii_lowercase();
        if t.contains("dark") {
            Some(false)
        } else if t.contains("light") {
            Some(true)
        } else {
            None
        }
    }

    pub fn high_contrast() -> Option<[u32; 8]> {
        None
    }

    pub fn system_animations_off() -> bool {
        false
    }

    pub fn save_file_dialog(_suggested: &str, _dir: Option<&Path>) -> Option<PathBuf> {
        None
    }

    pub fn pick_folder_dialog(_title: &str) -> Option<PathBuf> {
        None
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn system_theme_query_does_not_panic() {
        // Só confere que a leitura do registro (ou a falta dela) não falha.
        let _ = super::system_prefers_light();
    }

    #[test]
    fn contrast_colors_are_plain_rgb() {
        let _ = super::system_animations_off();
        for c in super::high_contrast().iter().flatten() {
            assert!(*c <= 0xff_ffff);
        }
    }
}
