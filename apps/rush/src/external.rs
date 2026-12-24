//! Links que não são do navegador: `mailto:`, `tel:` e os de aplicativos
//! (`zoommtg:`, `whatsapp:`).
//!
//! O endereço vem da página, que é hostil. Só chega ao Windows o que passa
//! por [`parse`] (esquema fora da lista de recusados, sem aspas, espaços nem
//! controles), depois de um gesto da pessoa e de ela confirmar no cartão,
//! que diz o site e o programa. Nenhuma linha de comando é montada aqui.

/// O Windows não aceita endereços maiores num link de aplicativo.
const MAX_LEN: usize = 2048;

/// Esquemas que nunca saem do navegador: os que ele mesmo trata, os que
/// alcançam o disco ou rodam script, e os do Windows já usados em ataques.
const REFUSED: &[&str] = &[
    "about",
    "blob",
    "chrome",
    "chrome-extension",
    "data",
    "edge",
    "extension",
    "file",
    "filesystem",
    "ftp",
    "http",
    "https",
    "jar",
    "javascript",
    "livescript",
    "rush",
    "vbscript",
    "view-source",
    "wss",
    "ws",
    // Disco, rede local e ajuda do Windows.
    "afp",
    "disk",
    "disks",
    "hcp",
    "help",
    "its",
    "ldap",
    "ldaps",
    "mhtml",
    "mk",
    "ms-help",
    "ms-its",
    "nfs",
    "nntp",
    "res",
    "search",
    "search-ms",
    "shell",
    "smb",
    "telnet",
    "vnd.ms.radio",
    // Rodam ou instalam coisas a partir do endereço.
    "ms-appinstaller",
    "ms-cxh",
    "ms-cxh-full",
    "ms-msdt",
    "ms-officecmd",
    "ms-search",
    "ms-availablenetworks",
    "ms-wpdrmv",
];

/// Um link que pode ser oferecido a outro programa.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub scheme: String,
    /// Pronto para o Windows: só ASCII, sem aspas nem espaços.
    pub url: String,
}

/// O link de outro programa em `url`; `None` se é do navegador, está na
/// lista de recusados ou não é um endereço.
pub fn parse(url: &str) -> Option<Link> {
    let (scheme, rest) = url.split_once(':')?;
    let scheme = scheme.to_ascii_lowercase();
    // Uma letra só é uma unidade de disco.
    let valid = scheme.len() > 1
        && scheme.len() <= 64
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b));
    if !valid || REFUSED.contains(&&*scheme) || rest.is_empty() {
        return None;
    }
    let mut out = format!("{scheme}:");
    for &b in rest.as_bytes() {
        if b < 0x20 || b == 0x7f {
            return None;
        }
        // Aspas ou espaços virariam outro argumento para o programa.
        if b.is_ascii_alphanumeric() || b"-._~:/?#[]@!$&'()*+,;=%".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    (out.len() <= MAX_LEN).then_some(Link { scheme, url: out })
}

/// O sistema, visto daqui. Os testes põem outro no lugar.
pub trait System {
    /// Nome do programa que abre os links de `scheme`.
    fn program(&self, scheme: &str) -> Option<String>;
    fn open(&self, l: &Link) -> Result<(), String>;
}

pub struct Windows;

impl System for Windows {
    fn program(&self, scheme: &str) -> Option<String> {
        rush_sys::link_program(scheme)
    }

    fn open(&self, l: &Link) -> Result<(), String> {
        rush_sys::open_link(&l.url)
    }
}

/// O que fazer com um link que uma página pediu para abrir.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Nada: recusado, ou sem gesto da pessoa.
    Ignore,
    /// Nenhum programa abre este tipo de link.
    NoProgram(Link),
    /// Perguntar antes de abrir com este programa.
    Ask(Link, String),
}

/// Nunca abre: quem abre é a resposta da pessoa.
pub fn weigh(url: &str, gesture: bool, sys: &dyn System) -> Verdict {
    let Some(link) = parse(url).filter(|_| gesture) else {
        return Verdict::Ignore;
    };
    match sys.program(&link.scheme) {
        Some(p) => Verdict::Ask(link, p),
        None => Verdict::NoProgram(link),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// Um Windows de mentira: só conhece `mailto:` e `zoommtg:`.
    #[derive(Default)]
    struct Fake {
        asked: RefCell<Vec<String>>,
        opened: RefCell<Vec<String>>,
    }

    impl System for Fake {
        fn program(&self, scheme: &str) -> Option<String> {
            self.asked.borrow_mut().push(scheme.into());
            match scheme {
                "mailto" => Some("Correio".into()),
                "zoommtg" => Some("Zoom".into()),
                _ => None,
            }
        }

        fn open(&self, l: &Link) -> Result<(), String> {
            self.opened.borrow_mut().push(l.url.clone());
            Ok(())
        }
    }

    #[test]
    fn a_link_with_a_gesture_asks_and_does_not_open() {
        let sys = Fake::default();
        let Verdict::Ask(link, program) = weigh("MailTo:ana@x.test", true, &sys) else {
            panic!("devia perguntar");
        };
        assert_eq!((&*link.url, &*program), ("mailto:ana@x.test", "Correio"));
        assert!(sys.opened.borrow().is_empty());
        assert!(matches!(
            weigh("tel:+551199", true, &sys),
            Verdict::NoProgram(_)
        ));
    }

    #[test]
    fn a_script_alone_does_not_ask() {
        let sys = Fake::default();
        assert_eq!(weigh("mailto:ana@x.test", false, &sys), Verdict::Ignore);
        assert!(sys.asked.borrow().is_empty());
    }

    #[test]
    fn refused_schemes_never_reach_windows() {
        let sys = Fake::default();
        for s in REFUSED {
            for url in [format!("{s}:x"), format!("{}://x", s.to_uppercase())] {
                assert_eq!(weigh(&url, true, &sys), Verdict::Ignore, "{url}");
            }
        }
        for url in [
            "",
            "mailto",
            "mailto:",
            ":x",
            "c:/windows/system32/calc.exe",
            "C:\\a.exe",
            "\\\\servidor\\a.exe",
            "zoom mtg:x",
            "1zoom:x",
            " zoommtg:x",
            "zoommtg:a\0b",
            "zoommtg:a\r\nb",
            "shell\u{0}:x",
        ] {
            assert_eq!(weigh(url, true, &sys), Verdict::Ignore, "{url:?}");
        }
        assert!(sys.asked.borrow().is_empty() && sys.opened.borrow().is_empty());
    }

    #[test]
    fn page_text_cannot_become_another_argument() {
        let l = parse("zoommtg:x\" --exec \"C:\\mal.exe").unwrap();
        assert_eq!(l.url, "zoommtg:x%22%20--exec%20%22C:%5Cmal.exe");
        let l = parse("mailto:a@b.test?subject=Olá mundo%20x&body=<b>|`").unwrap();
        assert_eq!(
            l.url,
            "mailto:a@b.test?subject=Ol%C3%A1%20mundo%20x&body=%3Cb%3E%7C%60"
        );
        assert!(parse(&format!("tel:{}", "9".repeat(3000))).is_none());
    }
}
