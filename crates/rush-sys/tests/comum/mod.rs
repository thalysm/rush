use windows_sys::Win32::Foundation::{WAIT_ABANDONED, WAIT_OBJECT_0};
use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard};
use windows_sys::Win32::System::StationsAndDesktops::{
    CreateWindowStationW, SetProcessWindowStation,
};
use windows_sys::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};

/// Leva o processo de teste para uma estação de janelas que não é a da
/// pessoa, com a área de transferência vazia. `false`: sem permissão.
///
/// Sem nome, a estação é uma só por sessão: outro teste (ou um que ficou
/// aberto) usa a mesma. Daí a vez marcada, até o processo acabar, e a
/// limpeza.
pub fn own_station() -> bool {
    let name: Vec<u16> = "Local\\rush-teste-estacao\0".encode_utf16().collect();
    // SAFETY: textos e alças vivem durante as chamadas; o mutex e a estação
    // valem até o fim do processo, de propósito.
    unsafe {
        let turn = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        let got = WaitForSingleObject(turn, 30_000);
        assert!(got == WAIT_OBJECT_0 || got == WAIT_ABANDONED, "{got}");
        let st = CreateWindowStationW(std::ptr::null(), 0, 0x37F, std::ptr::null());
        if st.is_null() || SetProcessWindowStation(st) == 0 {
            eprintln!("sem permissão para criar a estação de janelas: teste pulado");
            return false;
        }
        assert_ne!(OpenClipboard(std::ptr::null_mut()), 0);
        assert_ne!(EmptyClipboard(), 0);
        CloseClipboard();
    }
    true
}
