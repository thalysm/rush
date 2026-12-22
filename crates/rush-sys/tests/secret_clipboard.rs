//! Área de transferência para senhas. Roda num processo só seu e numa
//! estação de janelas própria (cada estação tem a sua área de
//! transferência): a da pessoa que está usando o computador não é tocada.
#![cfg(windows)]

use windows_sys::Win32::System::StationsAndDesktops::{
    CreateWindowStationW, SetProcessWindowStation,
};

#[test]
fn secret_text_is_marked_and_cleared_only_if_still_there() {
    // SAFETY: estação anônima nova, sem atributos; vale até o fim do
    // processo de teste.
    let ok = unsafe {
        let st = CreateWindowStationW(std::ptr::null(), 0, 0x37F, std::ptr::null());
        !st.is_null() && SetProcessWindowStation(st) != 0
    };
    if !ok {
        eprintln!("sem permissão para criar a estação de janelas: teste pulado");
        return;
    }
    rush_sys::clipboard_set("comum");
    assert!(!rush_sys::secret::clipboard_is_marked());
    rush_sys::secret::clipboard_set("s3nha-de-teste").unwrap();
    assert_eq!(rush_sys::clipboard_get().as_deref(), Some("s3nha-de-teste"));
    assert!(rush_sys::secret::clipboard_is_marked());
    // Trocada por outra coisa: não apaga o que não é nosso.
    assert!(!rush_sys::secret::clipboard_clear_if("outra"));
    rush_sys::clipboard_set("da pessoa");
    assert!(!rush_sys::secret::clipboard_clear_if("s3nha-de-teste"));
    assert_eq!(rush_sys::clipboard_get().as_deref(), Some("da pessoa"));
    rush_sys::secret::clipboard_set("s3nha-de-teste").unwrap();
    assert!(rush_sys::secret::clipboard_clear_if("s3nha-de-teste"));
    assert_eq!(rush_sys::clipboard_get(), None);
}
