//! `Referrer-Policy`: quanto do endereço da página vai no `Referer`.

/// (A regra padrão é a `strict-origin-when-cross-origin`.)
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Referrer {
    NoReferrer,
    NoReferrerWhenDowngrade,
    SameOrigin,
    Origin,
    StrictOrigin,
    OriginWhenCrossOrigin,
    #[default]
    StrictOriginWhenCrossOrigin,
    UnsafeUrl,
}

const ALL: [(&str, Referrer); 8] = [
    ("no-referrer", Referrer::NoReferrer),
    (
        "no-referrer-when-downgrade",
        Referrer::NoReferrerWhenDowngrade,
    ),
    ("same-origin", Referrer::SameOrigin),
    ("origin", Referrer::Origin),
    ("strict-origin", Referrer::StrictOrigin),
    ("origin-when-cross-origin", Referrer::OriginWhenCrossOrigin),
    (
        "strict-origin-when-cross-origin",
        Referrer::StrictOriginWhenCrossOrigin,
    ),
    ("unsafe-url", Referrer::UnsafeUrl),
];

impl Referrer {
    /// Um valor (atributo `referrerpolicy`, opção do `fetch`).
    pub fn parse(text: &str) -> Option<Referrer> {
        let t = text.trim();
        let hit = ALL.iter().find(|(n, _)| n.eq_ignore_ascii_case(t));
        hit.map(|h| h.1)
    }

    /// Cabeçalho: vale o último que se conhece.
    pub fn header(text: &str) -> Option<Referrer> {
        text.split(',').rev().find_map(Referrer::parse)
    }

    /// `<meta name="referrer">`, com os nomes antigos.
    pub fn meta(text: &str) -> Option<Referrer> {
        match text.trim().to_ascii_lowercase().as_str() {
            "never" => Some(Referrer::NoReferrer),
            "default" => Some(Referrer::default()),
            "always" => Some(Referrer::UnsafeUrl),
            "origin-when-crossorigin" => Some(Referrer::OriginWhenCrossOrigin),
            t => Referrer::parse(t),
        }
    }

    pub fn name(self) -> &'static str {
        ALL[self as usize].0
    }

    /// Número para mandar a outro processo; 0 é "nenhuma dita".
    pub fn code(policy: Option<Referrer>) -> u8 {
        policy.map_or(0, |p| p as u8 + 1)
    }

    pub fn from_code(code: u8) -> Option<Referrer> {
        let i = usize::from(code).checked_sub(1)?;
        ALL.get(i).map(|a| a.1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_codes_and_lists() {
        for (i, (name, p)) in ALL.iter().enumerate() {
            assert_eq!(p.name(), *name, "a tabela segue a ordem da enumeração");
            let code = Referrer::code(Some(*p));
            assert_eq!(usize::from(code), i + 1);
            assert_eq!(Referrer::from_code(code), Some(*p));
        }
        assert_eq!(Referrer::code(None), 0);
        assert_eq!(
            (Referrer::from_code(0), Referrer::from_code(9)),
            (None, None)
        );
        let h = Referrer::header("no-referrer, Origin, coisa-nova");
        assert_eq!(h, Some(Referrer::Origin));
        assert_eq!(Referrer::header(""), None);
        assert_eq!(Referrer::meta("never"), Some(Referrer::NoReferrer));
        assert_eq!(Referrer::parse("never"), None);
    }
}
