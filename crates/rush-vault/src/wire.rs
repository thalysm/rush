//! Conteúdo do cofre em bytes (antes de cifrar): registros com o tamanho na
//! frente, para uma versão nova poder acrescentar campos no fim sem que a
//! antiga se perca.

use crate::model::{Address, Login, Secret};

const VERSION: u32 = 1;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Data {
    pub next_id: u64,
    pub logins: Vec<Login>,
    /// Origens em que a pessoa escolheu "Nunca neste site".
    pub never: Vec<String>,
    pub addresses: Vec<Address>,
}

fn put_u32(b: &mut Vec<u8>, v: usize) {
    b.extend_from_slice(&(v as u32).to_le_bytes());
}

fn put_str(b: &mut Vec<u8>, s: &str) {
    put_u32(b, s.len());
    b.extend_from_slice(s.as_bytes());
}

fn record(b: &mut Vec<u8>, f: impl FnOnce(&mut Vec<u8>)) {
    let at = b.len();
    put_u32(b, 0);
    f(b);
    let len = (b.len() - at - 4) as u32;
    b[at..at + 4].copy_from_slice(&len.to_le_bytes());
}

/// Tamanho exato não importa; importa não realocar (cada realocação deixaria
/// uma cópia das senhas para trás no heap).
fn estimate(d: &Data) -> usize {
    let logins: usize = d
        .logins
        .iter()
        .map(|l| l.origin.len() + l.username.len() + l.password.len() + l.note.len() + 64)
        .sum();
    let never: usize = d.never.iter().map(|s| s.len() + 8).sum();
    let addrs: usize = d
        .addresses
        .iter()
        .map(|a| a.fields().iter().map(|f| f.len() + 4).sum::<usize>() + 16)
        .sum();
    logins + never + addrs + 64
}

pub fn encode(d: &Data) -> Vec<u8> {
    let mut b = Vec::with_capacity(estimate(d));
    put_u32(&mut b, VERSION as usize);
    b.extend_from_slice(&d.next_id.to_le_bytes());
    put_u32(&mut b, d.logins.len());
    for l in &d.logins {
        record(&mut b, |b| {
            for v in [l.id, l.created, l.changed, l.used] {
                b.extend_from_slice(&v.to_le_bytes());
            }
            put_str(b, &l.origin);
            put_str(b, &l.username);
            put_str(b, l.password.reveal());
            put_str(b, &l.note);
        });
    }
    put_u32(&mut b, d.never.len());
    for n in &d.never {
        put_str(&mut b, n);
    }
    put_u32(&mut b, d.addresses.len());
    for a in &d.addresses {
        record(&mut b, |b| {
            b.extend_from_slice(&a.id.to_le_bytes());
            for f in a.fields() {
                put_str(b, f);
            }
        });
    }
    b
}

struct R<'a>(&'a [u8]);

impl<'a> R<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if n > self.0.len() {
            return None;
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Some(a)
    }

    fn u32(&mut self) -> Option<usize> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?) as usize)
    }

    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    fn str(&mut self) -> Option<String> {
        let n = self.u32()?;
        std::str::from_utf8(self.take(n)?).ok().map(str::to_string)
    }

    fn record(&mut self) -> Option<R<'a>> {
        let n = self.u32()?;
        self.take(n).map(R)
    }
}

/// `None` se os bytes não formam um cofre desta versão.
pub fn decode(b: &[u8]) -> Option<Data> {
    let mut r = R(b);
    if r.u32()? as u32 != VERSION {
        return None;
    }
    let mut d = Data {
        next_id: r.u64()?,
        ..Data::default()
    };
    for _ in 0..r.u32()? {
        let mut l = r.record()?;
        let (id, created, changed, used) = (l.u64()?, l.u64()?, l.u64()?, l.u64()?);
        d.logins.push(Login {
            id,
            created,
            changed,
            used,
            origin: l.str()?,
            username: l.str()?,
            password: Secret::new(l.str()?),
            note: l.str()?,
        });
    }
    for _ in 0..r.u32()? {
        d.never.push(r.str()?);
    }
    for _ in 0..r.u32()? {
        let mut a = r.record()?;
        let mut ad = Address {
            id: a.u64()?,
            ..Address::default()
        };
        for f in ad.fields_mut() {
            *f = a.str()?;
        }
        d.addresses.push(ad);
    }
    let top = d
        .logins
        .iter()
        .map(|l| l.id)
        .chain(d.addresses.iter().map(|a| a.id))
        .max()
        .unwrap_or(0);
    d.next_id = d.next_id.max(top + 1);
    Some(d)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Data {
        Data {
            next_id: 9,
            logins: vec![Login {
                id: 3,
                origin: "https://a.test".into(),
                username: "ana@a.test".into(),
                password: Secret::new("pá§s\"\n"),
                note: "nota".into(),
                created: 1,
                changed: 2,
                used: 3,
            }],
            never: vec!["https://b.test".into()],
            addresses: vec![Address {
                id: 8,
                name: "Ana".into(),
                country: "BR".into(),
                ..Address::default()
            }],
        }
    }

    #[test]
    fn round_trip_and_no_reallocation() {
        let d = sample();
        let b = encode(&d);
        assert!(b.len() <= estimate(&d));
        assert_eq!(decode(&b).unwrap(), d);
    }

    #[test]
    fn truncated_or_absurd_input_is_refused() {
        let b = encode(&sample());
        for n in 0..b.len() {
            assert_eq!(decode(&b[..n]), None, "{n}");
        }
        let mut big = b.clone();
        big[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(decode(&big), None);
        assert_eq!(decode(b"\x02\0\0\0"), None);
    }
}
