//! O corretor ortográfico e o COM do processo. Sozinho num processo: os testes
//! de dentro do crate sobem o COM antes de tudo, e aí este não provaria nada.
#![cfg(windows)]

use rush_sys::Speller;
use windows::core::HSTRING;
use windows::Data::Xml::Dom::XmlDocument;

/// Uma thread que usa o Windows sem iniciar o COM pega carona no do corretor;
/// ele sair não pode derrubar os objetos dela.
#[test]
fn leaving_does_not_break_other_threads() {
    let load = |d: &XmlDocument| d.LoadXml(&HSTRING::from("<a>b</a>"));
    for _ in 0..5 {
        let s = Speller::new().expect("COM");
        let doc = std::thread::spawn(move || {
            let d = XmlDocument::new().unwrap();
            load(&d).unwrap();
            d
        });
        let doc = doc.join().unwrap();
        drop(s);
        let after = std::thread::spawn(move || {
            load(&doc).unwrap();
            load(&XmlDocument::new().unwrap()).unwrap();
        });
        after.join().unwrap();
    }
}
