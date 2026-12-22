//! Moldura própria da janela: sem barra de título, mas com o que o Windows
//! dá a uma janela normal (redimensionar pelas bordas e cantos, encaixe, e o
//! menu de layouts do Windows 11 ao parar no botão maximizar).
//!
//! A janela continua com os estilos de sempre (o `winit` só estica a área do
//! cliente sobre a moldura), então sombra, animações e `Alt+Espaço` seguem
//! funcionando. Aqui respondemos ao `WM_NCHITTEST` e repassamos à janela, como
//! se fossem da área do cliente, os movimentos e cliques nas regiões que o
//! sistema trata como moldura.

use std::cell::RefCell;
use std::collections::HashMap;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT,
};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetCursorPos, IsZoomed, SendMessageW, WindowFromPoint, HTBOTTOM, HTBOTTOMLEFT,
    HTBOTTOMRIGHT, HTCLIENT, HTLEFT, HTMAXBUTTON, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCDESTROY, WM_NCHITTEST, WM_NCLBUTTONDBLCLK,
    WM_NCLBUTTONDOWN, WM_NCLBUTTONUP, WM_NCMOUSELEAVE, WM_NCMOUSEMOVE,
};

use crate::FrameState;

const SUBCLASS_ID: usize = 0x5275_7368; // "Rush"
const MK_LBUTTON: WPARAM = 0x0001;
/// Está no módulo de controles do `windows-sys`; aqui basta o número.
const WM_MOUSELEAVE: u32 = 0x02A3;

#[derive(Default)]
struct Entry {
    state: FrameState,
    /// Um `WM_MOUSELEAVE` foi engolido (o ponteiro só passou para a
    /// moldura): o próximo movimento rearma o aviso de saída.
    rearm: bool,
    /// Já pedimos aviso de saída da moldura.
    nc_tracking: bool,
}

thread_local! {
    // As janelas e o laço de eventos vivem na mesma thread.
    static FRAMES: RefCell<HashMap<isize, Entry>> = RefCell::new(HashMap::new());
}

fn with<R>(hwnd: HWND, f: impl FnOnce(&mut Entry) -> R) -> Option<R> {
    FRAMES.with(|m| m.borrow_mut().get_mut(&(hwnd as isize)).map(f))
}

/// Põe (ou atualiza) a moldura própria na janela `hwnd`. Chamar na thread
/// que criou a janela.
pub fn set_frame(hwnd: isize, state: FrameState) -> bool {
    let known = FRAMES.with(|m| {
        let mut m = m.borrow_mut();
        let known = m.contains_key(&hwnd);
        m.entry(hwnd).or_default().state = state;
        known
    });
    if known {
        return true;
    }
    // SAFETY: `hwnd` é uma janela viva desta thread e `proc` tem 'static.
    let ok = unsafe { SetWindowSubclass(hwnd as HWND, Some(proc), SUBCLASS_ID, 0) } != 0;
    if !ok {
        FRAMES.with(|m| m.borrow_mut().remove(&hwnd));
    }
    ok
}

/// Volta à moldura do sistema.
pub fn clear_frame(hwnd: isize) {
    if FRAMES.with(|m| m.borrow_mut().remove(&hwnd)).is_some() {
        // SAFETY: remove o que `set_frame` instalou, na mesma thread.
        unsafe { RemoveWindowSubclass(hwnd as HWND, Some(proc), SUBCLASS_ID) };
    }
}

fn point(l: LPARAM) -> POINT {
    POINT {
        x: (l & 0xffff) as u16 as i16 as i32,
        y: ((l >> 16) & 0xffff) as u16 as i16 as i32,
    }
}

fn pack(p: POINT) -> LPARAM {
    ((p.y as u16 as u32) << 16 | p.x as u16 as u32) as LPARAM
}

/// Parte da moldura sob o ponto (px do cliente) numa janela `w`×`h`.
fn hit(st: &FrameState, zoomed: bool, w: i32, h: i32, x: i32, y: i32) -> u32 {
    if let Some([bx, by, bw, bh]) = st.max_button {
        let edge = if zoomed { 0 } else { st.edge };
        if x >= bx && x < bx + bw && y >= by.max(edge) && y < by + bh {
            return HTMAXBUTTON;
        }
    }
    if zoomed || st.edge <= 0 {
        return HTCLIENT;
    }
    let e = st.edge;
    // Cantos um pouco maiores que as bordas: são mais fáceis de pegar.
    let c = e * 3;
    let (l, r) = (x < e, x >= w - e);
    let (t, b) = (y < e, y >= h - e);
    match () {
        _ if (t && x < c) || (l && y < c) => HTTOPLEFT,
        _ if (t && x >= w - c) || (r && y < c) => HTTOPRIGHT,
        _ if (b && x < c) || (l && y >= h - c) => HTBOTTOMLEFT,
        _ if (b && x >= w - c) || (r && y >= h - c) => HTBOTTOMRIGHT,
        _ if t => HTTOP,
        _ if b => HTBOTTOM,
        _ if l => HTLEFT,
        _ if r => HTRIGHT,
        _ => HTCLIENT,
    }
}

/// O ponteiro ainda está sobre a janela (cliente ou moldura)?
unsafe fn pointer_inside(hwnd: HWND) -> bool {
    let mut p = POINT { x: 0, y: 0 };
    GetCursorPos(&mut p) != 0 && WindowFromPoint(p) == hwnd
}

unsafe fn track(hwnd: HWND, flags: u32) {
    let mut t = TRACKMOUSEEVENT {
        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: flags,
        hwndTrack: hwnd,
        dwHoverTime: 0,
    };
    TrackMouseEvent(&mut t);
}

/// SAFETY: chamada só pelo sistema, com os argumentos de uma mensagem.
unsafe extern "system" fn proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => {
            let mut p = point(lp);
            let mut rc = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            if ScreenToClient(hwnd, &mut p) != 0 && GetClientRect(hwnd, &mut rc) != 0 {
                let zoomed = IsZoomed(hwnd) != 0;
                if let Some(h) = with(hwnd, |e| {
                    hit(&e.state, zoomed, rc.right, rc.bottom, p.x, p.y)
                }) {
                    return h as LRESULT;
                }
            }
        }
        // Sobre a moldura o app também precisa saber do ponteiro (a barra
        // superior aparece quando ele encosta no topo).
        WM_NCMOUSEMOVE => {
            if with(hwnd, |e| !std::mem::replace(&mut e.nc_tracking, true)) == Some(true) {
                track(hwnd, TME_LEAVE | TME_NONCLIENT);
            }
            let mut p = point(lp);
            ScreenToClient(hwnd, &mut p);
            SendMessageW(hwnd, WM_MOUSEMOVE, 0, pack(p));
        }
        WM_MOUSEMOVE => {
            if with(hwnd, |e| std::mem::take(&mut e.rearm)) == Some(true) {
                track(hwnd, TME_LEAVE);
            }
        }
        WM_MOUSELEAVE => {
            if pointer_inside(hwnd) {
                with(hwnd, |e| e.rearm = true);
                return 0;
            }
        }
        WM_NCMOUSELEAVE => {
            with(hwnd, |e| e.nc_tracking = false);
            if !pointer_inside(hwnd) {
                SendMessageW(hwnd, WM_MOUSELEAVE, 0, 0);
            }
        }
        // O botão maximizar é nosso: vira um clique comum.
        WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if wp as u32 == HTMAXBUTTON => {
            let mut p = point(lp);
            ScreenToClient(hwnd, &mut p);
            SendMessageW(hwnd, WM_LBUTTONDOWN, MK_LBUTTON, pack(p));
            return 0;
        }
        WM_NCLBUTTONUP if wp as u32 == HTMAXBUTTON => {
            let mut p = point(lp);
            ScreenToClient(hwnd, &mut p);
            SendMessageW(hwnd, WM_LBUTTONUP, 0, pack(p));
            return 0;
        }
        WM_NCDESTROY => {
            FRAMES.with(|m| m.borrow_mut().remove(&(hwnd as isize)));
            RemoveWindowSubclass(hwnd, Some(proc), SUBCLASS_ID);
        }
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ST: FrameState = FrameState {
        edge: 5,
        max_button: Some([900, 10, 40, 30]),
    };

    #[test]
    fn edges_corners_and_client() {
        let h = |x, y| hit(&ST, false, 1000, 600, x, y);
        assert_eq!(h(500, 300), HTCLIENT);
        assert_eq!(h(500, 0), HTTOP);
        assert_eq!(h(500, 599), HTBOTTOM);
        assert_eq!(h(0, 300), HTLEFT);
        assert_eq!(h(999, 300), HTRIGHT);
        assert_eq!(h(0, 0), HTTOPLEFT);
        assert_eq!(h(12, 2), HTTOPLEFT);
        assert_eq!(h(999, 10), HTTOPRIGHT);
        assert_eq!(h(2, 590), HTBOTTOMLEFT);
        assert_eq!(h(990, 598), HTBOTTOMRIGHT);
    }

    #[test]
    fn maximized_has_no_edges_but_keeps_the_button() {
        assert_eq!(hit(&ST, true, 1000, 600, 0, 0), HTCLIENT);
        assert_eq!(hit(&ST, true, 1000, 600, 910, 20), HTMAXBUTTON);
        assert_eq!(hit(&ST, false, 1000, 600, 910, 20), HTMAXBUTTON);
        // Barra escondida: a área do botão volta a ser da página.
        let st = FrameState {
            max_button: None,
            ..ST
        };
        assert_eq!(hit(&st, false, 1000, 600, 910, 20), HTCLIENT);
        // Tela cheia: nenhuma borda.
        let st = FrameState::default();
        assert_eq!(hit(&st, false, 1000, 600, 0, 0), HTCLIENT);
    }

    #[test]
    fn points_keep_the_sign_on_monitors_to_the_left() {
        let p = POINT { x: -1200, y: -8 };
        let q = point(pack(p));
        assert_eq!((q.x, q.y), (-1200, -8));
    }
}
