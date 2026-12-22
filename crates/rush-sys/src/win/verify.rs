//! Confirmar que quem está no computador é a pessoa dona da sessão:
//! Windows Hello (`UserConsentVerifier`) ou, sem ele, a credencial do
//! Windows (`CredUIPromptForWindowsCredentials` + `LogonUser`). O Rush não
//! guarda a senha digitada: confere, zera e esquece.

use std::ptr::{null, null_mut};

use windows::core::{factory, HSTRING};
use windows::Security::Credentials::UI::{
    UserConsentVerificationResult, UserConsentVerifier, UserConsentVerifierAvailability,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::WinRT::IUserConsentVerifierInterop;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ACCOUNT_RESTRICTION, ERROR_CANCELLED, HANDLE,
};
use windows_sys::Win32::Security::Credentials::{
    CredUIPromptForWindowsCredentialsW, CredUnPackAuthenticationBufferW,
    CREDUIWIN_ENUMERATE_CURRENT_USER, CREDUI_INFOW, CRED_PACK_PROTECTED_CREDENTIALS,
};
use windows_sys::Win32::Security::{
    EqualSid, GetTokenInformation, LogonUserW, LookupAccountNameW, TokenUser,
    LOGON32_LOGON_INTERACTIVE, LOGON32_PROVIDER_DEFAULT, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use crate::secret::{wipe, Verdict};

#[link(name = "ole32")]
extern "system" {
    fn CoTaskMemFree(pv: *mut core::ffi::c_void);
}

pub fn verify_user(hwnd: isize, message: &str) -> Verdict {
    match hello(hwnd, message) {
        Some(v) => v,
        None => password(hwnd, message),
    }
}

/// `None`: este computador não tem Windows Hello configurado.
fn hello(hwnd: isize, message: &str) -> Option<Verdict> {
    let av = UserConsentVerifier::CheckAvailabilityAsync()
        .and_then(|op| op.join())
        .ok()?;
    if av != UserConsentVerifierAvailability::Available
        && av != UserConsentVerifierAvailability::DeviceBusy
    {
        return None;
    }
    let msg = HSTRING::from(message);
    let ask = || -> windows::core::Result<UserConsentVerificationResult> {
        // Os dois ramos têm o mesmo tipo (`IAsyncOperation`), que o crate
        // `windows` não reexporta: a inferência resolve.
        let op = if hwnd == 0 {
            UserConsentVerifier::RequestVerificationAsync(&msg)?
        } else {
            let f = factory::<UserConsentVerifier, IUserConsentVerifierInterop>()?;
            // SAFETY: `hwnd` é uma janela viva deste processo; a mensagem
            // vive durante a chamada.
            unsafe { f.RequestVerificationForWindowAsync(HWND(hwnd as *mut _), &msg)? }
        };
        op.join()
    };
    match ask() {
        Ok(UserConsentVerificationResult::Verified) => Some(Verdict::Verified),
        Ok(
            UserConsentVerificationResult::Canceled
            | UserConsentVerificationResult::RetriesExhausted,
        ) => Some(Verdict::Refused),
        // Sem aparelho, desligado por política ou ocupado: a senha resolve.
        _ => None,
    }
}

/// SID do dono de um token, em bytes (`TOKEN_USER` com o SID no fim).
fn token_user(token: HANDLE) -> Option<Vec<u64>> {
    let mut len = 0u32;
    // SAFETY: primeira chamada só pergunta o tamanho; a segunda recebe um
    // buffer desse tamanho, alinhado a 8.
    unsafe {
        GetTokenInformation(token, TokenUser, null_mut(), 0, &mut len);
        if len == 0 {
            return None;
        }
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        (GetTokenInformation(token, TokenUser, buf.as_mut_ptr() as _, len, &mut len) != 0)
            .then_some(buf)
    }
}

fn my_user() -> Option<Vec<u64>> {
    let mut t: HANDLE = null_mut();
    // SAFETY: pseudo-handle do próprio processo; o token é fechado aqui.
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut t) == 0 {
            return None;
        }
        let u = token_user(t);
        CloseHandle(t);
        u
    }
}

fn same_user(a: &[u64], b: &[u64]) -> bool {
    // SAFETY: os dois buffers vêm de `token_user`: começam por um
    // `TOKEN_USER` cujo SID aponta para dentro do próprio buffer.
    unsafe {
        let (a, b) = (
            &*(a.as_ptr() as *const TOKEN_USER),
            &*(b.as_ptr() as *const TOKEN_USER),
        );
        EqualSid(a.User.Sid, b.User.Sid) != 0
    }
}

/// O nome de conta é o da pessoa desta sessão?
fn is_my_name(account: &[u16], me: &[u64]) -> bool {
    let mut sid = [0u64; 16];
    let mut sid_len = std::mem::size_of_val(&sid) as u32;
    let mut dom = [0u16; 512];
    let mut dom_len = dom.len() as u32;
    let mut kind = 0;
    // SAFETY: buffers dos tamanhos informados; `account` termina em zero.
    unsafe {
        LookupAccountNameW(
            null(),
            account.as_ptr(),
            sid.as_mut_ptr() as _,
            &mut sid_len,
            dom.as_mut_ptr(),
            &mut dom_len,
            &mut kind,
        ) != 0
            && EqualSid(
                sid.as_mut_ptr() as _,
                (*(me.as_ptr() as *const TOKEN_USER)).User.Sid,
            ) != 0
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn wipe16(b: &mut [u16]) {
    // SAFETY: os mesmos bytes vistos como `u8`; qualquer padrão vale.
    wipe(unsafe { std::slice::from_raw_parts_mut(b.as_mut_ptr() as *mut u8, b.len() * 2) });
}

fn password(hwnd: isize, message: &str) -> Verdict {
    let Some(me) = my_user() else {
        return Verdict::Unavailable("não deu para saber quem é o usuário do Windows".into());
    };
    let (msg, cap) = (wide(message), wide("Rush"));
    let info = CREDUI_INFOW {
        cbSize: std::mem::size_of::<CREDUI_INFOW>() as u32,
        hwndParent: hwnd as _,
        pszMessageText: msg.as_ptr(),
        pszCaptionText: cap.as_ptr(),
        hbmBanner: null_mut(),
    };
    let mut error = 0;
    for _ in 0..3 {
        let mut package = 0u32;
        let mut buf = null_mut();
        let mut len = 0u32;
        let mut save = 0;
        // SAFETY: estrutura e textos vivos durante a chamada; `buf` recebe um
        // bloco do sistema, zerado e liberado logo abaixo.
        let r = unsafe {
            CredUIPromptForWindowsCredentialsW(
                &info,
                error,
                &mut package,
                null(),
                0,
                &mut buf,
                &mut len,
                &mut save,
                CREDUIWIN_ENUMERATE_CURRENT_USER,
            )
        };
        if r == ERROR_CANCELLED {
            return Verdict::Refused;
        }
        if r != 0 {
            return Verdict::Unavailable(format!("pedido de credencial do Windows: erro {r}"));
        }
        let (mut user, mut dom, mut pass) = ([0u16; 514], [0u16; 338], [0u16; 257]);
        let (mut ul, mut dl, mut pl) = (514u32, 338u32, 257u32);
        // SAFETY: buffers dos tamanhos informados; o bloco do sistema é
        // zerado e devolvido.
        let ok = unsafe {
            let ok = CredUnPackAuthenticationBufferW(
                CRED_PACK_PROTECTED_CREDENTIALS,
                buf,
                len,
                user.as_mut_ptr(),
                &mut ul,
                dom.as_mut_ptr(),
                &mut dl,
                pass.as_mut_ptr(),
                &mut pl,
            ) != 0;
            wipe(std::slice::from_raw_parts_mut(buf as *mut u8, len as usize));
            CoTaskMemFree(buf);
            ok
        };
        if !ok {
            wipe16(&mut pass);
            return Verdict::Unavailable("credencial do Windows em formato desconhecido".into());
        }
        let mut token: HANDLE = null_mut();
        let empty = pass[0] == 0;
        // Conta "DOMÍNIO\\nome": o domínio vai separado para o LogonUser.
        let cut = user.iter().position(|c| *c == u16::from(b'\\'));
        let mut full = user;
        let (name, domain) = match cut {
            Some(i) => {
                full[i] = 0;
                (full[i + 1..].as_ptr(), full.as_ptr())
            }
            None if dom[0] != 0 => (full.as_ptr(), dom.as_ptr()),
            None => (full.as_ptr(), null()),
        };
        // SAFETY: textos terminados em zero, vivos durante a chamada; o
        // token é fechado aqui.
        let verdict = unsafe {
            if LogonUserW(
                name,
                domain,
                pass.as_ptr(),
                LOGON32_LOGON_INTERACTIVE,
                LOGON32_PROVIDER_DEFAULT,
                &mut token,
            ) != 0
            {
                let same = token_user(token).is_some_and(|u| same_user(&u, &me));
                CloseHandle(token);
                same
            } else {
                error = GetLastError();
                // Conta sem senha: o Windows recusa o logon por programa,
                // mas confirma que a senha é mesmo vazia.
                empty && error == ERROR_ACCOUNT_RESTRICTION && is_my_name(&user, &me)
            }
        };
        wipe16(&mut pass);
        if verdict {
            return Verdict::Verified;
        }
        if error == 0 {
            // Credencial certa, de outra pessoa.
            error = windows_sys::Win32::Foundation::ERROR_LOGON_FAILURE;
        }
    }
    Verdict::Refused
}
