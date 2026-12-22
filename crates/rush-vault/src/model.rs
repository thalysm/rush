//! O que o cofre guarda.

use std::fmt;

/// Texto secreto: some da memória ao ser descartado e não aparece em `{:?}`
/// (registros e relatórios de falha não vazam senha por descuido).
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(s: impl Into<String>) -> Secret {
        Secret(s.into())
    }

    /// O texto em claro. O nome comprido é de propósito.
    pub fn reveal(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        // SAFETY: zeros são UTF-8 válido e a `String` morre em seguida.
        rush_sys::secret::wipe(unsafe { self.0.as_bytes_mut() });
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(…)")
    }
}

/// Uma conta num site. Datas em segundos desde 1970.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Login {
    pub id: u64,
    /// Ver [`crate::origin_of`].
    pub origin: String,
    pub username: String,
    pub password: Secret,
    pub note: String,
    pub created: u64,
    pub changed: u64,
    /// 0: nunca usada.
    pub used: u64,
}

/// Um endereço ou contato. Campos vazios não são oferecidos.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Address {
    pub id: u64,
    pub name: String,
    pub organization: String,
    pub email: String,
    pub tel: String,
    pub street: String,
    pub number: String,
    pub complement: String,
    pub district: String,
    pub city: String,
    /// Sigla ou nome do estado.
    pub state: String,
    pub postal: String,
    /// Código de dois letras (`BR`).
    pub country: String,
}

impl Address {
    /// Os campos de texto, na ordem em que vão ao arquivo.
    pub(crate) fn fields(&self) -> [&String; 12] {
        [
            &self.name,
            &self.organization,
            &self.email,
            &self.tel,
            &self.street,
            &self.number,
            &self.complement,
            &self.district,
            &self.city,
            &self.state,
            &self.postal,
            &self.country,
        ]
    }

    pub(crate) fn fields_mut(&mut self) -> [&mut String; 12] {
        [
            &mut self.name,
            &mut self.organization,
            &mut self.email,
            &mut self.tel,
            &mut self.street,
            &mut self.number,
            &mut self.complement,
            &mut self.district,
            &mut self.city,
            &mut self.state,
            &mut self.postal,
            &mut self.country,
        ]
    }

    pub fn is_empty(&self) -> bool {
        // O país sozinho não é um endereço.
        self.fields()[..11].iter().all(|f| f.is_empty())
    }

    /// Uma linha para reconhecer o endereço no menu.
    pub fn summary(&self) -> String {
        let mut street = self.street.clone();
        if !self.number.is_empty() {
            if !street.is_empty() {
                street.push_str(", ");
            }
            street.push_str(&self.number);
        }
        [
            street.as_str(),
            &self.city,
            &self.email,
            &self.tel,
            &self.organization,
        ]
        .iter()
        .filter(|s| !s.is_empty())
        .take(2)
        .copied()
        .collect::<Vec<_>>()
        .join(" · ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_do_not_show_in_debug() {
        let l = Login {
            id: 1,
            origin: "https://a.test".into(),
            username: "ana".into(),
            password: Secret::new("xyz-123"),
            note: String::new(),
            created: 0,
            changed: 0,
            used: 0,
        };
        let d = format!("{l:?}");
        assert!(d.contains("ana") && !d.contains("xyz"), "{d}");
    }

    #[test]
    fn summary_picks_what_identifies() {
        let a = Address {
            street: "Rua das Flores".into(),
            number: "12".into(),
            city: "Recife".into(),
            email: "a@b.test".into(),
            ..Address::default()
        };
        assert_eq!(a.summary(), "Rua das Flores, 12 · Recife");
        assert!(Address {
            country: "BR".into(),
            ..Address::default()
        }
        .is_empty());
    }
}
