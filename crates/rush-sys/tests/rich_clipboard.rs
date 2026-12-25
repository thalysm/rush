//! Html e imagem copiados. Numa estação de janelas própria, como em
//! `secret_clipboard.rs`: a área de transferência da pessoa não é tocada.
#![cfg(windows)]

use rush_sys::clip::{dib_rgba, ClipImage};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::System::StationsAndDesktops::{
    CreateWindowStationW, SetProcessWindowStation,
};

const LIMITS: (usize, usize) = (4096, 4096);

/// Copia estes formatos (`None`: "HTML Format").
fn put(all: &[(Option<u32>, &[u8])]) {
    // SAFETY: blocos novos do tamanho dos dados, entregues ao sistema com a
    // área aberta; ela fecha no fim.
    unsafe {
        let name: Vec<u16> = "HTML Format\0".encode_utf16().collect();
        let html = RegisterClipboardFormatW(name.as_ptr());
        assert_ne!(OpenClipboard(std::ptr::null_mut()), 0);
        EmptyClipboard();
        for (f, b) in all {
            let h = GlobalAlloc(GMEM_MOVEABLE, b.len());
            let p = GlobalLock(h) as *mut u8;
            std::ptr::copy_nonoverlapping(b.as_ptr(), p, b.len());
            GlobalUnlock(h);
            assert!(!SetClipboardData(f.unwrap_or(html), h).is_null());
        }
        CloseClipboard();
    }
}

#[test]
fn reads_what_other_programs_copy() {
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
    assert!(!rush_sys::clipboard_offers());
    assert_eq!(rush_sys::clipboard_rich(LIMITS), Default::default());

    let from = "Version:0.9\r\nStartFragment:0000\r\nEndFragment:0000\r\n".len();
    let head = format!(
        "Version:0.9\r\nStartFragment:{from:04}\r\nEndFragment:{:04}\r\n<b>x</b>\0",
        from + 8
    );
    let text: Vec<u8> = "x\0lixo"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    put(&[(Some(13), &text), (None, head.as_bytes())]);
    assert!(rush_sys::clipboard_offers());
    let r = rush_sys::clipboard_rich(LIMITS);
    assert_eq!(r.text.as_deref(), Some("x"));
    assert_eq!(r.html.as_deref(), Some("<b>x</b>"));
    assert_eq!(r.image, None);
    // Maior que o limite: fica de fora inteiro.
    assert_eq!(rush_sys::clipboard_rich((10, 10)).html, None);

    // Um programa que só copia o bitmap (24 bits, 1x1, azul).
    let mut dib = vec![0u8; 40];
    dib[0] = 40;
    dib[4] = 1;
    dib[8] = 1;
    dib[12] = 1;
    dib[14] = 24;
    dib.extend([255, 0, 0, 0]);
    put(&[(Some(8), &dib)]);
    assert!(rush_sys::clipboard_offers());
    match rush_sys::clipboard_rich(LIMITS).image {
        Some(ClipImage::Dib(b)) => assert_eq!(dib_rgba(&b), Some((1, 1, vec![0, 0, 255, 255]))),
        other => panic!("{other:?}"),
    }
}
