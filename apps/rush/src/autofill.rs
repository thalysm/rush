//! Dos dados guardados para os valores de um formulário: que parte do
//! endereço vai em cada campo e como a prévia aparece no menu.

use rush_ipc::fill::FieldKind;
use rush_vault::Address;

/// Estados do Brasil: o formulário pode pedir a sigla ou o nome.
const STATES: [(&str, &str); 27] = [
    ("AC", "Acre"),
    ("AL", "Alagoas"),
    ("AP", "Amapá"),
    ("AM", "Amazonas"),
    ("BA", "Bahia"),
    ("CE", "Ceará"),
    ("DF", "Distrito Federal"),
    ("ES", "Espírito Santo"),
    ("GO", "Goiás"),
    ("MA", "Maranhão"),
    ("MT", "Mato Grosso"),
    ("MS", "Mato Grosso do Sul"),
    ("MG", "Minas Gerais"),
    ("PA", "Pará"),
    ("PB", "Paraíba"),
    ("PR", "Paraná"),
    ("PE", "Pernambuco"),
    ("PI", "Piauí"),
    ("RJ", "Rio de Janeiro"),
    ("RN", "Rio Grande do Norte"),
    ("RS", "Rio Grande do Sul"),
    ("RO", "Rondônia"),
    ("RR", "Roraima"),
    ("SC", "Santa Catarina"),
    ("SP", "São Paulo"),
    ("SE", "Sergipe"),
    ("TO", "Tocantins"),
];

const COUNTRIES: [(&str, &str, &str); 12] = [
    ("BR", "Brasil", "Brazil"),
    ("PT", "Portugal", "Portugal"),
    ("AO", "Angola", "Angola"),
    ("MZ", "Moçambique", "Mozambique"),
    ("AR", "Argentina", "Argentina"),
    ("UY", "Uruguai", "Uruguay"),
    ("PY", "Paraguai", "Paraguay"),
    ("CL", "Chile", "Chile"),
    ("US", "Estados Unidos", "United States"),
    ("ES", "Espanha", "Spain"),
    ("FR", "França", "France"),
    ("DE", "Alemanha", "Germany"),
];

fn digits(s: &str) -> String {
    s.chars().filter(char::is_ascii_digit).collect()
}

fn join(parts: &[&str]) -> String {
    let v: Vec<&str> = parts.iter().copied().filter(|p| !p.is_empty()).collect();
    v.join(", ")
}

/// Telefone sem o código do país.
fn national(tel: &str) -> String {
    let d = digits(tel);
    if !tel.trim_start().starts_with('+') {
        return d;
    }
    match d.strip_prefix("55").or_else(|| d.strip_prefix('1')) {
        Some(n) => n.to_string(),
        None => d,
    }
}

/// O que vai em cada campo do grupo. O primeiro valor de cada tipo é o que
/// se escreve; os seguintes são outras formas do mesmo dado, para achar a
/// opção certa numa lista.
pub fn address_values(a: &Address, group: &[FieldKind]) -> Vec<(FieldKind, String)> {
    let has = |k: FieldKind| group.contains(&k);
    let mut out: Vec<(FieldKind, String)> = Vec::new();
    for &k in group {
        if out.iter().any(|(o, _)| *o == k) {
            continue;
        }
        let words: Vec<&str> = a.name.split_whitespace().collect();
        let street = if has(FieldKind::StreetNumber) {
            a.street.clone()
        } else {
            join(&[&a.street, &a.number])
        };
        let district = if has(FieldKind::District) {
            ""
        } else {
            &a.district
        };
        let one = |s: String| vec![s];
        let values = match k {
            FieldKind::Email => one(a.email.clone()),
            FieldKind::Name => one(a.name.clone()),
            FieldKind::GivenName => one(words.first().copied().unwrap_or("").into()),
            FieldKind::AdditionalName => one(words
                .get(1..words.len().max(2) - 1)
                .unwrap_or(&[])
                .join(" ")),
            FieldKind::FamilyName => {
                let from = if has(FieldKind::AdditionalName) {
                    words.len().max(2) - 1
                } else {
                    1
                };
                one(words.get(from..).unwrap_or(&[]).join(" "))
            }
            FieldKind::Organization => one(a.organization.clone()),
            FieldKind::Tel => one(a.tel.clone()),
            FieldKind::TelNational => one(national(&a.tel)),
            FieldKind::TelAreaCode | FieldKind::TelLocal => {
                let n = national(&a.tel);
                // DDD: só quando o número é longo o bastante para ter um.
                let cut = if n.len() >= 10 { 2 } else { 0 };
                let (ddd, rest) = n.split_at(cut);
                one(if k == FieldKind::TelLocal { rest } else { ddd }.into())
            }
            FieldKind::StreetAddress => one(join(&[&street, &a.complement, district])),
            FieldKind::Line1 => one(street),
            FieldKind::Line2 => one(if has(FieldKind::Line3) {
                a.complement.clone()
            } else {
                join(&[&a.complement, district])
            }),
            FieldKind::Line3 => one(district.into()),
            FieldKind::StreetNumber => one(a.number.clone()),
            FieldKind::District => one(a.district.clone()),
            FieldKind::City => one(a.city.clone()),
            FieldKind::PostalCode => one(a.postal.clone()),
            FieldKind::State => {
                let mut v = one(a.state.clone());
                let s = STATES.iter().find(|(c, n)| {
                    c.eq_ignore_ascii_case(&a.state) || n.to_lowercase() == a.state.to_lowercase()
                });
                if let Some((c, n)) = s {
                    v.extend([c.to_string(), n.to_string()]);
                }
                v
            }
            FieldKind::Country | FieldKind::CountryName => {
                let c = COUNTRIES.iter().find(|(c, p, e)| {
                    [c, p, e]
                        .iter()
                        .any(|x| x.to_lowercase() == a.country.to_lowercase())
                });
                match c {
                    None => one(a.country.clone()),
                    Some((c, p, e)) if k == FieldKind::Country => {
                        vec![c.to_string(), p.to_string(), e.to_string()]
                    }
                    Some((c, p, e)) => vec![p.to_string(), e.to_string(), c.to_string()],
                }
            }
            FieldKind::Username | FieldKind::CurrentPassword | FieldKind::NewPassword => Vec::new(),
        };
        let mut seen: Vec<String> = Vec::new();
        for v in values {
            if !v.is_empty() && !seen.contains(&v) {
                seen.push(v.clone());
                out.push((k, v));
            }
        }
    }
    out
}

/// Nome do dado para a pessoa.
fn label(k: FieldKind) -> &'static str {
    match k {
        FieldKind::Email => "e-mail",
        FieldKind::Name
        | FieldKind::GivenName
        | FieldKind::AdditionalName
        | FieldKind::FamilyName => "nome",
        FieldKind::Organization => "empresa",
        FieldKind::Tel | FieldKind::TelNational | FieldKind::TelAreaCode | FieldKind::TelLocal => {
            "telefone"
        }
        FieldKind::StreetAddress
        | FieldKind::Line1
        | FieldKind::Line2
        | FieldKind::Line3
        | FieldKind::StreetNumber
        | FieldKind::District => "endereço",
        FieldKind::City => "cidade",
        FieldKind::State => "estado",
        FieldKind::PostalCode => "CEP",
        FieldKind::Country | FieldKind::CountryName => "país",
        FieldKind::Username => "usuário",
        FieldKind::CurrentPassword | FieldKind::NewPassword => "senha",
    }
}

/// "Preenche nome, e-mail e CEP": tudo o que os valores vão tocar.
pub fn describe(kinds: impl IntoIterator<Item = FieldKind>) -> String {
    let mut names: Vec<&str> = Vec::new();
    for k in kinds {
        let l = label(k);
        if !names.contains(&l) {
            names.push(l);
        }
    }
    match names.split_last() {
        None => String::new(),
        Some((one, [])) => format!("Preenche {one}"),
        Some((last, rest)) => format!("Preenche {} e {last}", rest.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use FieldKind::*;

    fn ana() -> Address {
        Address {
            id: 1,
            name: "Ana Maria de Souza".into(),
            email: "ana@exemplo.com".into(),
            tel: "+55 (11) 98765-4321".into(),
            street: "Rua das Flores".into(),
            number: "120".into(),
            complement: "Apto 4".into(),
            district: "Centro".into(),
            city: "São Paulo".into(),
            state: "sp".into(),
            postal: "01000-000".into(),
            country: "Brasil".into(),
            ..Address::default()
        }
    }

    fn get(group: &[FieldKind], k: FieldKind) -> Vec<String> {
        address_values(&ana(), group)
            .into_iter()
            .filter(|(o, _)| *o == k)
            .map(|(_, v)| v)
            .collect()
    }

    #[test]
    fn each_field_gets_its_part() {
        assert_eq!(get(&[GivenName, FamilyName], GivenName), ["Ana"]);
        assert_eq!(
            get(&[GivenName, FamilyName], FamilyName),
            ["Maria de Souza"]
        );
        let three = [GivenName, AdditionalName, FamilyName];
        assert_eq!(get(&three, AdditionalName), ["Maria de"]);
        assert_eq!(get(&three, FamilyName), ["Souza"]);
        assert_eq!(get(&[TelAreaCode, TelLocal], TelAreaCode), ["11"]);
        assert_eq!(get(&[TelAreaCode, TelLocal], TelLocal), ["987654321"]);
        assert_eq!(get(&[TelNational], TelNational), ["11987654321"]);
    }

    #[test]
    fn street_adapts_to_the_fields_the_form_has() {
        assert_eq!(get(&[Line1], Line1), ["Rua das Flores, 120"]);
        assert_eq!(get(&[Line1, StreetNumber], Line1), ["Rua das Flores"]);
        assert_eq!(get(&[Line1, Line2], Line2), ["Apto 4, Centro"]);
        assert_eq!(get(&[Line1, Line2, District], Line2), ["Apto 4"]);
        assert_eq!(
            get(&[StreetAddress], StreetAddress),
            ["Rua das Flores, 120, Apto 4, Centro"]
        );
    }

    #[test]
    fn lists_get_the_code_and_the_name() {
        assert_eq!(get(&[State], State), ["sp", "SP", "São Paulo"]);
        assert_eq!(get(&[Country], Country), ["BR", "Brasil", "Brazil"]);
        assert_eq!(get(&[CountryName], CountryName)[0], "Brasil");
    }

    #[test]
    fn nothing_leaves_beyond_what_the_form_asks() {
        let v = address_values(&ana(), &[Email, Username, CurrentPassword]);
        assert_eq!(v, [(Email, "ana@exemplo.com".to_string())]);
        // Nome de uma palavra só: sem sobrenome inventado.
        let bia = Address {
            name: "Bia".into(),
            ..Address::default()
        };
        assert_eq!(
            address_values(&bia, &[GivenName, AdditionalName, FamilyName]),
            [(GivenName, "Bia".to_string())]
        );
    }

    #[test]
    fn preview_names_everything_once() {
        assert_eq!(
            describe([GivenName, FamilyName, Email, PostalCode]),
            "Preenche nome, e-mail e CEP"
        );
        assert_eq!(describe([Email]), "Preenche e-mail");
    }
}
