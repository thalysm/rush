//! Mensagens do preenchimento (senhas e endereços).
//!
//! O processo da página diz só *que tipo* de campo está em foco e onde; o
//! navegador desenha o menu com o que a pessoa guardou e, depois da
//! escolha, manda só os valores escolhidos. A lista de contas nunca passa
//! por aqui. A origem também não: quem a conhece é a trava do navegador.
//!
//! `nav` é a navegação (o `Commit`) do documento que fala ou que recebe:
//! mensagem de um documento que já saiu é descartada dos dois lados.

use std::fmt;

use crate::wire::{Dec, DecodeError, Enc, Result};

pub const MAX_FILL_USER: usize = 512;
pub const MAX_FILL_PASSWORD: usize = 4096;
pub const MAX_FILL_VALUE: usize = 1024;
/// Campos de um formulário que se descrevem ou preenchem.
pub const MAX_FILL_FIELDS: usize = 48;

/// Texto que não aparece em `{:?}`.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Hidden(pub String);

impl fmt::Debug for Hidden {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Hidden(…)")
    }
}

macro_rules! kinds {
    ($($name:ident = $n:literal $token:literal),* $(,)?) => {
        /// O que um campo pede. Os nomes entre aspas são os do atributo
        /// `autocomplete` (os que começam com `x-` são do Rush).
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum FieldKind { $($name = $n),* }

        impl FieldKind {
            pub const ALL: &'static [FieldKind] = &[$(FieldKind::$name),*];

            pub fn from_u8(n: u8) -> Option<FieldKind> {
                match n { $($n => Some(FieldKind::$name),)* _ => None }
            }

            pub fn token(self) -> &'static str {
                match self { $(FieldKind::$name => $token),* }
            }

            pub fn from_token(t: &str) -> Option<FieldKind> {
                match t { $($token => Some(FieldKind::$name),)* _ => None }
            }
        }
    };
}

kinds! {
    Username = 0 "username",
    CurrentPassword = 1 "current-password",
    NewPassword = 2 "new-password",
    Email = 3 "email",
    Name = 4 "name",
    GivenName = 5 "given-name",
    AdditionalName = 6 "additional-name",
    FamilyName = 7 "family-name",
    Organization = 8 "organization",
    Tel = 9 "tel",
    TelNational = 10 "tel-national",
    TelAreaCode = 11 "tel-area-code",
    TelLocal = 12 "tel-local",
    StreetAddress = 13 "street-address",
    Line1 = 14 "address-line1",
    Line2 = 15 "address-line2",
    Line3 = 16 "address-line3",
    StreetNumber = 17 "x-street-number",
    State = 18 "address-level1",
    City = 19 "address-level2",
    District = 20 "address-level3",
    PostalCode = 21 "postal-code",
    Country = 22 "country",
    CountryName = 23 "country-name",
}

impl FieldKind {
    pub fn is_password(self) -> bool {
        matches!(self, FieldKind::CurrentPassword | FieldKind::NewPassword)
    }

    /// Faz parte de um login.
    pub fn is_login(self) -> bool {
        self == FieldKind::Username || self.is_password()
    }
}

/// O campo em foco e os visíveis do mesmo formulário.
#[derive(Clone, Debug, PartialEq)]
pub struct FieldInfo {
    /// Número deste formulário no documento (volta em [`FillCmd`]).
    pub form: u32,
    pub kind: FieldKind,
    /// `x, y, largura, altura` em px CSS da janela da página.
    pub rect: [f32; 4],
    pub empty: bool,
    /// Os campos que um preenchimento alcançaria, em ordem.
    pub group: Vec<FieldKind>,
    /// `maxlength` do campo de senha nova (0: sem limite).
    pub max_len: u16,
}

/// Do processo da página para o navegador.
#[derive(Clone, Debug, PartialEq)]
pub struct FillEvent {
    pub nav: u64,
    pub what: FillWhat,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FillWhat {
    /// Campo que dá para preencher em foco, ou `None` ao sair dele.
    Focus(Option<FieldInfo>),
    /// A página mandou (ou parece ter mandado) um login.
    Submitted {
        username: String,
        password: Hidden,
        /// Cadastro ou troca de senha.
        new: bool,
    },
    /// O documento mostra (ou deixou de mostrar) um campo de senha: diz ao
    /// navegador se o login enviado antes deu certo.
    LoginForm(bool),
}

/// Do navegador para o processo da página: só o que a pessoa escolheu.
#[derive(Clone, Debug, PartialEq)]
pub enum FillCmd {
    Login {
        nav: u64,
        form: u32,
        username: String,
        password: Hidden,
    },
    /// Senha gerada: vai em todos os campos de senha nova.
    NewPassword {
        nav: u64,
        form: u32,
        password: Hidden,
    },
    Address {
        nav: u64,
        form: u32,
        values: Vec<(FieldKind, String)>,
    },
}

fn kind(d: &mut Dec) -> Result<FieldKind> {
    FieldKind::from_u8(d.u8()?).ok_or(DecodeError("tipo de campo inválido"))
}

pub(crate) fn put_event(e: &mut Enc, v: &FillEvent) {
    e.u64(v.nav);
    match &v.what {
        FillWhat::Focus(None) => e.u8(0),
        FillWhat::Focus(Some(f)) => {
            e.u8(1);
            e.u32(f.form);
            e.u8(f.kind as u8);
            for x in f.rect {
                e.f32(x);
            }
            e.bool(f.empty);
            e.len(f.group.len());
            for k in &f.group {
                e.u8(*k as u8);
            }
            e.u16(f.max_len);
        }
        FillWhat::Submitted {
            username,
            password,
            new,
        } => {
            e.u8(2);
            e.str(username);
            e.str(&password.0);
            e.bool(*new);
        }
        FillWhat::LoginForm(on) => {
            e.u8(3);
            e.bool(*on);
        }
    }
}

pub(crate) fn get_event(d: &mut Dec) -> Result<FillEvent> {
    let nav = d.u64()?;
    let what = match d.u8()? {
        0 => FillWhat::Focus(None),
        1 => FillWhat::Focus(Some(FieldInfo {
            form: d.u32()?,
            kind: kind(d)?,
            rect: [
                d.f32_in(-1.0e6, 1.0e6)?,
                d.f32_in(-1.0e6, 1.0e6)?,
                d.f32_in(0.0, 1.0e6)?,
                d.f32_in(0.0, 1.0e6)?,
            ],
            empty: d.bool()?,
            group: (0..d.count(MAX_FILL_FIELDS, 1)?)
                .map(|_| kind(d))
                .collect::<Result<_>>()?,
            max_len: d.u16()?,
        })),
        2 => FillWhat::Submitted {
            username: d.str(MAX_FILL_USER)?,
            password: Hidden(d.str(MAX_FILL_PASSWORD)?),
            new: d.bool()?,
        },
        3 => FillWhat::LoginForm(d.bool()?),
        _ => return Err(DecodeError("aviso de preenchimento inválido")),
    };
    Ok(FillEvent { nav, what })
}

pub(crate) fn put_cmd(e: &mut Enc, c: &FillCmd) {
    match c {
        FillCmd::Login {
            nav,
            form,
            username,
            password,
        } => {
            e.u8(0);
            e.u64(*nav);
            e.u32(*form);
            e.str(username);
            e.str(&password.0);
        }
        FillCmd::NewPassword {
            nav,
            form,
            password,
        } => {
            e.u8(1);
            e.u64(*nav);
            e.u32(*form);
            e.str(&password.0);
        }
        FillCmd::Address { nav, form, values } => {
            e.u8(2);
            e.u64(*nav);
            e.u32(*form);
            e.len(values.len());
            for (k, v) in values {
                e.u8(*k as u8);
                e.str(v);
            }
        }
    }
}

pub(crate) fn get_cmd(d: &mut Dec) -> Result<FillCmd> {
    Ok(match d.u8()? {
        0 => FillCmd::Login {
            nav: d.u64()?,
            form: d.u32()?,
            username: d.str(MAX_FILL_USER)?,
            password: Hidden(d.str(MAX_FILL_PASSWORD)?),
        },
        1 => FillCmd::NewPassword {
            nav: d.u64()?,
            form: d.u32()?,
            password: Hidden(d.str(MAX_FILL_PASSWORD)?),
        },
        2 => FillCmd::Address {
            nav: d.u64()?,
            form: d.u32()?,
            values: (0..d.count(MAX_FILL_FIELDS, 5)?)
                .map(|_| Ok((kind(d)?, d.str(MAX_FILL_VALUE)?)))
                .collect::<Result<_>>()?,
        },
        _ => return Err(DecodeError("comando de preenchimento inválido")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ToBrowser, ToRenderer};

    fn info() -> FieldInfo {
        FieldInfo {
            form: 3,
            kind: FieldKind::Username,
            rect: [1.0, 2.0, 200.0, 30.0],
            empty: true,
            group: vec![FieldKind::Username, FieldKind::CurrentPassword],
            max_len: 0,
        }
    }

    #[test]
    fn round_trip() {
        for what in [
            FillWhat::Focus(None),
            FillWhat::Focus(Some(info())),
            FillWhat::Submitted {
                username: "ana".into(),
                password: Hidden("pá".into()),
                new: true,
            },
            FillWhat::LoginForm(true),
        ] {
            let m = ToBrowser::Fill(FillEvent { nav: 9, what });
            assert_eq!(ToBrowser::decode(&m.encode()[4..]).unwrap(), m);
        }
        for c in [
            FillCmd::Login {
                nav: 1,
                form: 2,
                username: "u".into(),
                password: Hidden("p".into()),
            },
            FillCmd::NewPassword {
                nav: 1,
                form: 2,
                password: Hidden("p".into()),
            },
            FillCmd::Address {
                nav: 1,
                form: 2,
                values: vec![(FieldKind::City, "Recife".into())],
            },
        ] {
            let m = ToRenderer::Fill(c);
            assert_eq!(ToRenderer::decode(&m.encode()[4..]).unwrap(), m);
        }
        for k in FieldKind::ALL {
            assert_eq!(FieldKind::from_u8(*k as u8), Some(*k));
            assert_eq!(FieldKind::from_token(k.token()), Some(*k));
        }
    }

    /// Um renderer comprometido não passa de um aviso bem formado.
    #[test]
    fn a_form_post_round_trips() {
        use crate::{PostBody, ToBrowser};
        let m = ToBrowser::NavigatePost {
            url: "https://a.test/entrar".into(),
            post: PostBody {
                content_type: "text/plain".into(),
                body: vec![0, 1, 255],
            },
        };
        let b = m.encode();
        assert_eq!(ToBrowser::decode(&b[4..]).unwrap(), m);
        assert!(ToBrowser::decode(&b[4..b.len() - 1]).is_err());
    }

    #[test]
    fn hostile_events_are_refused() {
        let send = |what| {
            let m = ToBrowser::Fill(FillEvent { nav: 1, what });
            ToBrowser::decode(&m.encode()[4..])
        };
        let sub = |u: usize, p: usize| FillWhat::Submitted {
            username: "u".repeat(u),
            password: Hidden("p".repeat(p)),
            new: false,
        };
        assert!(send(sub(MAX_FILL_USER, MAX_FILL_PASSWORD)).is_ok());
        assert!(send(sub(MAX_FILL_USER + 1, 1)).is_err());
        assert!(send(sub(1, MAX_FILL_PASSWORD + 1)).is_err());
        let mut i = info();
        i.group = vec![FieldKind::Email; MAX_FILL_FIELDS + 1];
        assert!(send(FillWhat::Focus(Some(i))).is_err());
        let mut i = info();
        i.rect[2] = -5.0;
        assert!(send(FillWhat::Focus(Some(i))).is_err());
        let ok = ToBrowser::Fill(FillEvent {
            nav: 1,
            what: FillWhat::Focus(Some(info())),
        })
        .encode();
        // Tipo de campo que não existe, NaN na posição e mensagem cortada.
        let mut bad = ok[4..].to_vec();
        bad[14] = 200;
        assert!(ToBrowser::decode(&bad).is_err());
        let mut bad = ok[4..].to_vec();
        bad[15..19].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(ToBrowser::decode(&bad).is_err());
        for n in 1..ok.len() - 4 {
            assert!(ToBrowser::decode(&ok[4..4 + n]).is_err(), "{n}");
        }
    }

    #[test]
    fn secrets_stay_out_of_debug() {
        let m = ToRenderer::Fill(FillCmd::Login {
            nav: 1,
            form: 1,
            username: "ana".into(),
            password: Hidden("segredo-x".into()),
        });
        assert!(!format!("{m:?}").contains("segredo"));
    }
}
