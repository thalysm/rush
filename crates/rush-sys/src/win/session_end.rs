//! O Windows está desligando, reiniciando ou saindo da conta: o processo vai
//! ser encerrado sem passar pelo fim do laço de eventos.

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{WM_ENDSESSION, WM_NCDESTROY};

const SUBCLASS_ID: usize = 0x5273_4e64; // "RsNd"

/// Chama `f` quando a sessão do Windows acaba com a janela aberta. Chamar na
/// thread que criou a janela.
pub fn on_session_end(hwnd: isize, f: fn()) -> bool {
    // SAFETY: `hwnd` é uma janela desta thread; `proc` e `f` têm 'static.
    unsafe { SetWindowSubclass(hwnd as HWND, Some(proc), SUBCLASS_ID, f as usize) != 0 }
}

unsafe extern "system" fn proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _id: usize,
    data: usize,
) -> LRESULT {
    match msg {
        WM_ENDSESSION if wp != 0 => {
            // SAFETY: `data` é o `fn()` recebido em `on_session_end`.
            let f = unsafe { std::mem::transmute::<usize, fn()>(data) };
            f();
        }
        // SAFETY: tira o que foi instalado acima, na mesma thread.
        WM_NCDESTROY => unsafe {
            RemoveWindowSubclass(hwnd, Some(self::proc), SUBCLASS_ID);
        },
        _ => {}
    }
    // SAFETY: repassa a mensagem como veio.
    unsafe { DefSubclassProc(hwnd, msg, wp, lp) }
}
