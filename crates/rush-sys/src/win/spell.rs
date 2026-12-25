//! O corretor ortográfico do Windows (`ISpellChecker`). Trabalha neste
//! computador, com os dicionários dos idiomas instalados.

use std::collections::HashMap;

use windows::core::{HSTRING, PWSTR};
use windows::Win32::Globalization::{
    ISpellChecker, ISpellCheckerFactory, SpellCheckerFactory, CORRECTIVE_ACTION_DELETE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IEnumString,
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};

/// Preso à thread em que nasceu.
pub struct Speller {
    factory: Option<ISpellCheckerFactory>,
    langs: Vec<String>,
    open: HashMap<String, Option<ISpellChecker>>,
}

/// Toma o texto que o COM alocou.
fn take(p: PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: texto terminado em zero que a chamada acabou de devolver;
    // passa a ser nosso e é solto uma vez só.
    unsafe {
        let s = String::from_utf16_lossy(p.as_wide());
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

fn strings(e: &IEnumString, max: usize) -> Vec<String> {
    let mut out = Vec::new();
    while out.len() < max {
        let mut one = [PWSTR::null()];
        let mut got = 0;
        // SAFETY: `one` e `got` vivem durante a chamada.
        let hr = unsafe { e.Next(&mut one, Some(&mut got)) };
        if hr.is_err() || got == 0 {
            break;
        }
        out.push(take(one[0]));
    }
    out
}

/// O corretor lê até o primeiro zero.
fn wide(text: &str) -> HSTRING {
    HSTRING::from(text.replace('\0', " "))
}

impl Speller {
    pub fn new() -> Option<Speller> {
        // Sem isto, o `CoUninitialize` do último corretor desmonta o COM do
        // processo com objetos de outras threads ainda em uso.
        super::shell::ensure_mta();
        // SAFETY: o par `CoUninitialize` está no `Drop`, na mesma thread (o
        // tipo não é `Send`), depois de soltar os objetos.
        unsafe {
            if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
                return None;
            }
            let made = CoCreateInstance(&SpellCheckerFactory, None, CLSCTX_INPROC_SERVER);
            let factory: Option<ISpellCheckerFactory> = made.ok();
            let langs = factory.as_ref().and_then(|f| f.SupportedLanguages().ok());
            let langs = langs.map(|e| strings(&e, 500)).unwrap_or_default();
            Some(Speller {
                factory,
                langs,
                open: HashMap::new(),
            })
        }
    }

    pub fn languages(&self) -> &[String] {
        &self.langs
    }

    fn of(&mut self, lang: &str) -> Option<&ISpellChecker> {
        if !self.langs.iter().any(|l| l == lang) {
            return None;
        }
        let f = self.factory.as_ref()?;
        self.open
            .entry(lang.to_string())
            // SAFETY: COM inicializado em `new`; o texto vive na chamada.
            .or_insert_with(|| unsafe { f.CreateSpellChecker(&HSTRING::from(lang)).ok() })
            .as_ref()
    }

    /// Trechos errados, em unidades UTF-16. `None`: idioma sem dicionário.
    pub fn check(&mut self, lang: &str, text: &str) -> Option<Vec<(u32, u32)>> {
        let c = self.of(lang)?;
        let mut out = Vec::new();
        // SAFETY: os textos e as saídas vivem durante cada chamada.
        unsafe {
            let all = c.Check(&wide(text)).ok()?;
            loop {
                let mut e = None;
                let hr = all.Next(&mut e);
                let Some(e) = e.filter(|_| hr.is_ok()) else {
                    break;
                };
                let (Ok(at), Ok(len)) = (e.StartIndex(), e.Length()) else {
                    continue;
                };
                // Palavra repetida não é erro de ortografia.
                let twice = e.CorrectiveAction() == Ok(CORRECTIVE_ACTION_DELETE);
                if len > 0 && !twice {
                    out.push((at, at.saturating_add(len)));
                }
            }
        }
        Some(out)
    }

    pub fn suggest(&mut self, lang: &str, word: &str, max: usize) -> Vec<String> {
        let Some(c) = self.of(lang) else {
            return Vec::new();
        };
        // SAFETY: o texto vive durante a chamada.
        let found = unsafe { c.Suggest(&wide(word)) };
        // Uma palavra certa volta ela mesma.
        let list = found.map(|e| strings(&e, max + 1)).unwrap_or_default();
        list.into_iter().filter(|s| s != word).take(max).collect()
    }
}

impl Drop for Speller {
    fn drop(&mut self) {
        self.open.clear();
        self.factory = None;
        // SAFETY: par do `CoInitializeEx` de `new`, na mesma thread.
        unsafe { CoUninitialize() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Data::Xml::Dom::XmlDocument;

    #[test]
    fn finds_errors_with_whatever_dictionary_is_installed() {
        let mut s = Speller::new().expect("COM");
        assert_eq!(s.check("xx-YY", "nada"), None);
        for (lang, text, bad, good) in [
            ("pt-BR", "um coraçao forte", (3, 10), "coração"),
            ("en-US", "a recieved letter", (2, 10), "received"),
        ] {
            if !s.languages().iter().any(|l| l == lang) {
                continue;
            }
            assert_eq!(s.check(lang, text), Some(vec![bad]), "{lang}");
            let word = &text.split(' ').nth(1).unwrap();
            assert!(s.suggest(lang, word, 5).iter().any(|w| w == good), "{lang}");
            assert!(s.suggest(lang, word, 1).len() <= 1);
        }
    }

    /// Uma thread que usa o Windows sem iniciar o COM pega carona no do
    /// corretor; ele sair não pode derrubar os objetos dela.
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
}
