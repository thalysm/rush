//! O registro do usuário (`HKEY_CURRENT_USER`) e a tela de aplicativos
//! padrão, para [`crate::register`].

use std::ptr::{null, null_mut};

use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyValueW, RegDeleteTreeW, RegGetValueW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
    RRF_RT_REG_SZ,
};

use super::shell::wide;
use crate::register::{Registry, Value};

/// "Não encontrado": arquivo e caminho.
const MISSING: [u32; 2] = [2, 3];

struct User;

pub fn user_registry() -> Result<Box<dyn Registry>, String> {
    Ok(Box::new(User))
}

impl Registry for User {
    fn set(&mut self, key: &str, name: &str, value: &Value) -> Result<(), String> {
        let path = wide(key);
        let mut h: HKEY = null_mut();
        // SAFETY: `path` termina em nulo; `h` recebe o handle, fechado abaixo.
        let r = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                path.as_ptr(),
                0,
                null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                null(),
                &mut h,
                null_mut(),
            )
        };
        if r != 0 {
            return Err(format!("não foi possível criar {key} (erro {r})"));
        }
        let n = wide(name);
        let (kind, bytes): (u32, Vec<u8>) = match value {
            Value::Text(t) => (
                REG_SZ,
                wide(t).iter().flat_map(|u| u.to_le_bytes()).collect(),
            ),
            Value::Number(d) => (REG_DWORD, d.to_le_bytes().to_vec()),
        };
        // SAFETY: `h` é válido; `bytes` vive durante a chamada, com o
        // tamanho dado (o texto leva o nulo).
        let r =
            unsafe { RegSetValueExW(h, n.as_ptr(), 0, kind, bytes.as_ptr(), bytes.len() as u32) };
        // SAFETY: aberto acima, não é usado depois.
        unsafe { RegCloseKey(h) };
        if r != 0 {
            return Err(format!("não foi possível gravar em {key} (erro {r})"));
        }
        Ok(())
    }

    fn text(&self, key: &str, name: &str) -> Option<String> {
        let (k, n) = (wide(key), wide(name));
        let mut buf = vec![0u16; 2048];
        let mut len = (buf.len() * 2) as u32;
        // SAFETY: `buf` tem `len` bytes; textos terminados em nulo.
        let r = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                k.as_ptr(),
                n.as_ptr(),
                RRF_RT_REG_SZ,
                null_mut(),
                buf.as_mut_ptr().cast(),
                &mut len,
            )
        };
        if r != 0 {
            return None;
        }
        let end = (len as usize / 2).min(buf.len());
        let s = &buf[..end];
        let s = &s[..s.iter().position(|&c| c == 0).unwrap_or(s.len())];
        Some(String::from_utf16_lossy(s))
    }

    fn delete_tree(&mut self, key: &str) -> Result<(), String> {
        // Uma chave vazia apagaria o registro do usuário inteiro.
        assert!(key.starts_with("Software\\") && key.len() > 20, "{key}");
        let k = wide(key);
        // SAFETY: caminho terminado em nulo, nunca vazio (conferido acima).
        let r = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, k.as_ptr()) };
        if r == 0 || MISSING.contains(&r) {
            Ok(())
        } else {
            Err(format!("não foi possível apagar {key} (erro {r})"))
        }
    }

    fn delete_value(&mut self, key: &str, name: &str) -> Result<(), String> {
        let (k, n) = (wide(key), wide(name));
        // SAFETY: textos terminados em nulo.
        let r = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), n.as_ptr()) };
        if r == 0 || MISSING.contains(&r) {
            Ok(())
        } else {
            Err(format!(
                "não foi possível apagar um valor de {key} (erro {r})"
            ))
        }
    }
}

pub fn associations_changed() {
    #[link(name = "shell32")]
    extern "system" {
        fn SHChangeNotify(
            event: i32,
            flags: u32,
            a: *const std::ffi::c_void,
            b: *const std::ffi::c_void,
        );
    }
    const SHCNE_ASSOCCHANGED: i32 = 0x0800_0000;
    // SAFETY: este evento não leva ponteiros.
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, 0, null(), null()) }
}

pub fn open_default_apps(client: &str) -> Result<(), String> {
    crate::shell::open_system_uri(&format!(
        "ms-settings:defaultapps?registeredAppUser={client}"
    ))
}
