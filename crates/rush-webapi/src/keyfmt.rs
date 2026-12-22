//! Chaves em DER: SubjectPublicKeyInfo (`spki`) e PrivateKeyInfo (`pkcs8`),
//! para `importKey`/`exportKey`. As partes são as de [`crate::cng`].

use crate::cng::{Curve, Parts};

/// De quem é a chave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Rsa,
    Ec(Curve),
}

impl Kind {
    pub fn from_name(s: &str) -> Option<Kind> {
        if s == "RSA" {
            return Some(Kind::Rsa);
        }
        Curve::from_name(s).map(Kind::Ec)
    }
}

const RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 1];
const EC: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 2, 1];
const X25519: &[u8] = &[0x2b, 0x65, 0x6e];

fn curve_oid(c: Curve) -> &'static [u8] {
    match c {
        Curve::P256 => &[0x2a, 0x86, 0x48, 0xce, 0x3d, 3, 1, 7],
        Curve::P384 => &[0x2b, 0x81, 4, 0, 0x22],
        Curve::P521 => &[0x2b, 0x81, 4, 0, 0x23],
        Curve::X25519 => X25519,
    }
}

const INT: u8 = 2;
const BITS: u8 = 3;
const OCTETS: u8 = 4;
const NULL: u8 = 5;
const OID: u8 = 6;
const SEQ: u8 = 0x30;

// ------------------------------------------------------------------ leitura

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn next(&mut self) -> Option<(u8, &'a [u8])> {
        let (&tag, rest) = self.0.split_first()?;
        let (&first, mut rest) = rest.split_first()?;
        let mut len = first as usize;
        if first & 0x80 != 0 {
            let n = (first & 0x7f) as usize;
            if n == 0 || n > 4 || rest.len() < n {
                return None;
            }
            let (b, r) = rest.split_at(n);
            len = b.iter().fold(0, |a, x| a << 8 | *x as usize);
            rest = r;
        }
        if rest.len() < len {
            return None;
        }
        let (body, rest) = rest.split_at(len);
        self.0 = rest;
        Some((tag, body))
    }

    fn take(&mut self, tag: u8) -> Option<&'a [u8]> {
        self.next().filter(|x| x.0 == tag).map(|x| x.1)
    }

    fn end(&self) -> Option<()> {
        self.0.is_empty().then_some(())
    }

    /// Inteiro sem sinal, sem zeros à esquerda.
    fn uint(&mut self) -> Option<Vec<u8>> {
        let b = self.take(INT)?;
        if b.first()? & 0x80 != 0 {
            return None;
        }
        let z = b.iter().take_while(|x| **x == 0).count();
        Some(b[z..].to_vec())
    }

    fn algorithm(&mut self) -> Option<Kind> {
        let mut a = Reader(self.take(SEQ)?);
        let id = a.take(OID)?;
        if id == RSA {
            // Os parâmetros são NULL, mas há quem os omita.
            if !a.0.is_empty() {
                a.take(NULL)?;
            }
            return a.end().map(|()| Kind::Rsa);
        }
        if id == X25519 {
            return a.end().map(|()| Kind::Ec(Curve::X25519));
        }
        if id != EC {
            return None;
        }
        let c = a.take(OID)?;
        a.end()?;
        [Curve::P256, Curve::P384, Curve::P521]
            .into_iter()
            .find(|x| curve_oid(*x) == c)
            .map(Kind::Ec)
    }
}

/// Conteúdo de uma BIT STRING de bytes inteiros.
fn whole_bits(b: &[u8]) -> Option<&[u8]> {
    b.split_first().filter(|x| *x.0 == 0).map(|x| x.1)
}

/// Ponto sem compressão (`04 x y`), ou os 32 bytes da curva 25519.
pub fn point(c: Curve, b: &[u8]) -> Option<Parts> {
    let n = c.len();
    if c == Curve::X25519 {
        return (b.len() == n).then(|| vec![b.to_vec()]);
    }
    let (&form, xy) = b.split_first()?;
    (form == 4 && xy.len() == 2 * n).then(|| vec![xy[..n].to_vec(), xy[n..].to_vec()])
}

pub fn read_spki(der: &[u8]) -> Option<(Kind, Parts)> {
    let mut r = Reader(der);
    let mut s = Reader(r.take(SEQ)?);
    r.end()?;
    let kind = s.algorithm()?;
    let key = whole_bits(s.take(BITS)?)?;
    s.end()?;
    let parts = match kind {
        Kind::Rsa => {
            let mut k = Reader(key);
            let mut k2 = Reader(k.take(SEQ)?);
            k.end()?;
            let v = vec![k2.uint()?, k2.uint()?];
            k2.end()?;
            v
        }
        Kind::Ec(c) => point(c, key)?,
    };
    Some((kind, parts))
}

/// Uma chave de curva sem a parte pública sai com ela em zeros.
pub fn read_pkcs8(der: &[u8]) -> Option<(Kind, Parts)> {
    let mut r = Reader(der);
    let mut s = Reader(r.take(SEQ)?);
    r.end()?;
    if s.take(INT)?.iter().any(|b| *b > 1) {
        return None;
    }
    let kind = s.algorithm()?;
    let mut k = Reader(s.take(OCTETS)?);
    let parts = match kind {
        Kind::Rsa => {
            let mut k = Reader(k.take(SEQ)?);
            // Versão 0: dois primos.
            if !k.uint()?.is_empty() {
                return None;
            }
            (0..8).map(|_| k.uint()).collect::<Option<Parts>>()?
        }
        Kind::Ec(Curve::X25519) => {
            let d = k.take(OCTETS)?;
            (d.len() == 32).then(|| vec![vec![0; 32], d.to_vec()])?
        }
        Kind::Ec(c) => {
            let mut k = Reader(k.take(SEQ)?);
            if k.uint()? != [1] {
                return None;
            }
            let d = k.take(OCTETS)?.to_vec();
            if d.len() != c.len() {
                return None;
            }
            let mut xy = vec![vec![0; c.len()]; 2];
            while let Some((tag, b)) = k.next() {
                match tag {
                    0xa0 if Reader(b).take(OID)? != curve_oid(c) => return None,
                    0xa1 => xy = point(c, whole_bits(Reader(b).take(BITS)?)?)?,
                    _ => {}
                }
            }
            xy.push(d);
            xy
        }
    };
    Some((kind, parts))
}

// ------------------------------------------------------------------ escrita

fn tlv(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let n = body.len();
    if n < 128 {
        out.push(n as u8);
    } else {
        let b = n.to_be_bytes();
        let z = b.iter().take_while(|x| **x == 0).count();
        out.push(0x80 | (b.len() - z) as u8);
        out.extend_from_slice(&b[z..]);
    }
    out.extend_from_slice(body);
    out
}

fn seq(items: &[Vec<u8>]) -> Vec<u8> {
    tlv(SEQ, &items.concat())
}

fn uint(b: &[u8]) -> Vec<u8> {
    let z = b.iter().take_while(|x| **x == 0).count();
    let mut v = b[z..].to_vec();
    if v.first().map_or(true, |x| x & 0x80 != 0) {
        v.insert(0, 0);
    }
    tlv(INT, &v)
}

fn algorithm(kind: Kind) -> Vec<u8> {
    match kind {
        Kind::Rsa => seq(&[tlv(OID, RSA), tlv(NULL, &[])]),
        Kind::Ec(Curve::X25519) => seq(&[tlv(OID, X25519)]),
        Kind::Ec(c) => seq(&[tlv(OID, EC), tlv(OID, curve_oid(c))]),
    }
}

fn bits(b: &[u8]) -> Vec<u8> {
    tlv(BITS, &[&[0], b].concat())
}

/// A chave pública crua (`exportKey('raw')`).
pub fn raw_point(c: Curve, p: &Parts) -> Option<Vec<u8>> {
    if c == Curve::X25519 {
        return p.first().cloned();
    }
    Some([&[4][..], p.first()?, p.get(1)?].concat())
}

pub fn write_spki(kind: Kind, p: &Parts) -> Option<Vec<u8>> {
    let key = match kind {
        Kind::Rsa => seq(&[uint(p.first()?), uint(p.get(1)?)]),
        Kind::Ec(c) => raw_point(c, p)?,
    };
    Some(seq(&[algorithm(kind), bits(&key)]))
}

pub fn write_pkcs8(kind: Kind, p: &Parts) -> Option<Vec<u8>> {
    let key = match kind {
        Kind::Rsa => {
            let mut v = vec![uint(&[])];
            v.extend(p.get(..8)?.iter().map(|x| uint(x)));
            seq(&v)
        }
        Kind::Ec(Curve::X25519) => tlv(OCTETS, p.get(1)?),
        Kind::Ec(c) => seq(&[
            uint(&[1]),
            tlv(OCTETS, p.get(2)?),
            tlv(0xa1, &bits(&raw_point(c, p)?)),
        ]),
    };
    Some(seq(&[uint(&[]), algorithm(kind), tlv(OCTETS, &key)]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_survive_the_round_trip() {
        let rsa: Parts = (1..=8u8).map(|i| vec![i | 0x80; 3 + i as usize]).collect();
        let ec = vec![vec![7; 66], vec![0; 66], vec![9; 66]];
        let x = vec![vec![1; 32], vec![2; 32]];
        for (kind, p) in [
            (Kind::Rsa, rsa),
            (Kind::Ec(Curve::P521), ec),
            (Kind::Ec(Curve::X25519), x),
        ] {
            let private = write_pkcs8(kind, &p).unwrap();
            let public = write_spki(kind, &p).unwrap();
            let (k, mut got) = read_pkcs8(&private).unwrap();
            if kind == Kind::Ec(Curve::X25519) {
                // Este formato não leva a parte pública.
                got[0] = p[0].clone();
            }
            assert_eq!((k, &got), (kind, &p));
            let n = if kind == Kind::Rsa { 2 } else { p.len() - 1 };
            assert_eq!(read_spki(&public).unwrap(), (kind, p[..n].to_vec()));
            // Cortado, com sobra ou com o tipo trocado: recusado, sem pânico.
            for cut in 0..private.len() {
                assert!(read_pkcs8(&private[..cut]).is_none());
            }
            for cut in 0..public.len() {
                assert!(read_spki(&public[..cut]).is_none());
            }
            assert!(read_spki(&[&public[..], &[0]].concat()).is_none());
            assert!(read_pkcs8(&public).is_none());
        }
    }
}
