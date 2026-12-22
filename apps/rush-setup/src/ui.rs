//! As telas do instalador: diálogos de tarefa do próprio Windows (seguem o
//! tema, o idioma e os leitores de tela).

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::mpsc::{channel, Receiver, TryRecvError};

use windows_sys::core::HRESULT;
use windows_sys::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows_sys::Win32::UI::Controls::{
    TASKDIALOGCONFIG, TASKDIALOG_BUTTON, TDCBF_CANCEL_BUTTON, TDCBF_CLOSE_BUTTON,
    TDF_ALLOW_DIALOG_CANCELLATION, TDF_CALLBACK_TIMER, TDF_SHOW_MARQUEE_PROGRESS_BAR,
    TDF_USE_COMMAND_LINKS, TDF_USE_HICON_MAIN, TDM_CLICK_BUTTON, TDM_SET_PROGRESS_BAR_MARQUEE,
    TDN_BUTTON_CLICKED, TDN_CREATED, TDN_TIMER,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    LoadImageW, SendMessageW, SetForegroundWindow, IDCANCEL, IDOK, IMAGE_ICON, LR_DEFAULTCOLOR,
};

type TaskDialogIndirect = unsafe extern "system" fn(
    *const TASKDIALOGCONFIG,
    *mut i32,
    *mut i32,
    *mut i32,
) -> HRESULT;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Uma pergunta: botões grandes, e uma caixa de marcar opcional.
#[derive(Default)]
pub struct Page<'a> {
    pub title: &'a str,
    pub text: &'a str,
    /// Rótulos; a segunda linha (depois de `\n`) é a explicação.
    pub buttons: &'a [&'a str],
    /// Texto da caixa e se já vem marcada.
    pub check: Option<(&'a str, bool)>,
    /// "Fechar" em vez de "Cancelar".
    pub done: bool,
}

/// `None`: cancelou. Senão, o botão e a caixa.
pub fn ask(p: &Page) -> Option<(usize, bool)> {
    let (button, check) = show(p, None)?;
    let i = usize::try_from(button - 100).ok()?;
    (i < p.buttons.len()).then_some((i, check))
}

/// Roda `f` noutra thread com uma barra de progresso na tela.
pub fn busy<T: Send + 'static>(title: &str, f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = channel();
    let (done_tx, done_rx) = channel();
    let t = std::thread::spawn(move || {
        let _ = tx.send(f());
        let _ = done_tx.send(());
    });
    let page = Page {
        title,
        ..Default::default()
    };
    show(&page, Some(done_rx));
    let r = rx.recv();
    let _ = t.join();
    r.unwrap_or_else(|_| std::process::exit(1))
}

struct State {
    done: Option<Receiver<()>>,
}

unsafe extern "system" fn callback(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    _lparam: LPARAM,
    data: isize,
) -> HRESULT {
    // SAFETY: `data` é o `State` de `show`, vivo enquanto o diálogo existe;
    // o diálogo chama isto só na thread dele.
    let st = unsafe { &mut *(data as *mut State) };
    match msg as i32 {
        TDN_CREATED => {
            // SAFETY: `hwnd` é o diálogo em criação.
            unsafe {
                SetForegroundWindow(hwnd);
                if st.done.is_some() {
                    SendMessageW(hwnd, TDM_SET_PROGRESS_BAR_MARQUEE as u32, 1, 30);
                }
            }
        }
        TDN_TIMER => {
            let over = st
                .done
                .as_ref()
                .is_some_and(|d| !matches!(d.try_recv(), Err(TryRecvError::Empty)));
            if over {
                st.done = None;
                // SAFETY: idem.
                unsafe { SendMessageW(hwnd, TDM_CLICK_BUTTON as u32, IDOK as usize, 0) };
            }
        }
        // Enquanto trabalha, não fecha (Esc ou o X).
        TDN_BUTTON_CLICKED if st.done.is_some() && wparam as i32 == IDCANCEL => return 1,
        _ => {}
    }
    0
}

fn show(p: &Page, done: Option<Receiver<()>>) -> Option<(i32, bool)> {
    // Carregada na hora: só existe na versão 6 do comctl32, que vem pelo
    // manifesto.
    // SAFETY: nome terminado em nulo; o ponteiro devolvido tem esta
    // assinatura (commctrl.h).
    let run: TaskDialogIndirect = unsafe {
        let lib = LoadLibraryW(wide("comctl32.dll").as_ptr());
        let f = GetProcAddress(lib, c"TaskDialogIndirect".as_ptr().cast())?;
        std::mem::transmute::<unsafe extern "system" fn() -> isize, TaskDialogIndirect>(f)
    };
    let working = done.is_some();
    let window = wide("Rush");
    let title = wide(p.title);
    let text = wide(p.text);
    let check = p.check.map(|(t, _)| wide(t));
    let labels: Vec<Vec<u16>> = p.buttons.iter().map(|b| wide(b)).collect();
    let buttons: Vec<TASKDIALOG_BUTTON> = labels
        .iter()
        .enumerate()
        .map(|(i, l)| TASKDIALOG_BUTTON {
            nButtonID: 100 + i as i32,
            pszButtonText: l.as_ptr(),
        })
        .collect();
    let mut state = State { done };
    let mut c = TASKDIALOGCONFIG {
        cbSize: std::mem::size_of::<TASKDIALOGCONFIG>() as u32,
        ..Default::default()
    };
    // SAFETY: o módulo deste executável; o recurso 1 é o ícone.
    unsafe {
        c.hInstance = GetModuleHandleW(std::ptr::null());
        c.Anonymous1.hMainIcon = LoadImageW(
            c.hInstance,
            1 as *const u16,
            IMAGE_ICON,
            48,
            48,
            LR_DEFAULTCOLOR,
        );
    }
    c.dwFlags = TDF_USE_HICON_MAIN | TDF_ALLOW_DIALOG_CANCELLATION | TDF_CALLBACK_TIMER;
    if working {
        c.dwFlags |= TDF_SHOW_MARQUEE_PROGRESS_BAR;
    }
    if !buttons.is_empty() {
        c.dwFlags |= TDF_USE_COMMAND_LINKS;
    }
    if p.check.is_some_and(|(_, on)| on) {
        c.dwFlags |= windows_sys::Win32::UI::Controls::TDF_VERIFICATION_FLAG_CHECKED;
    }
    c.dwCommonButtons = if p.done {
        TDCBF_CLOSE_BUTTON
    } else {
        TDCBF_CANCEL_BUTTON
    };
    c.pszWindowTitle = window.as_ptr();
    c.pszMainInstruction = title.as_ptr();
    c.pszContent = text.as_ptr();
    c.cButtons = buttons.len() as u32;
    c.pButtons = buttons.as_ptr();
    if let Some(t) = &check {
        c.pszVerificationText = t.as_ptr();
    }
    // Largura em unidades de diálogo: cabe o texto da caixa ao lado do botão.
    c.cxWidth = 230;
    c.pfCallback = Some(callback);
    c.lpCallbackData = (&raw mut state).cast::<c_void>() as isize;
    let (mut button, mut checked) = (0, 0);
    // SAFETY: `c` e tudo o que ele aponta vivem até a chamada voltar.
    let hr = unsafe { run(&c, &mut button, null_mut(), &mut checked) };
    (hr >= 0).then_some((button, checked != 0))
}
