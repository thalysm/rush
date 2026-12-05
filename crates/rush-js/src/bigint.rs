//! Inteiros de precisão arbitrária para o `BigInt` do JavaScript.
//!
//! Sinal e magnitude, com membros (limbs) de 32 bits em ordem crescente e
//! sem zeros à esquerda (zero = vetor vazio, sempre positivo). Operações
//! bit a bit usam a semântica de complemento de dois do JS.

use std::cmp::Ordering;

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct BigInt {
    neg: bool,
    mag: Vec<u32>,
}

fn trim(v: &mut Vec<u32>) {
    while v.last() == Some(&0) {
        v.pop();
    }
}

fn cmp_mag(a: &[u32], b: &[u32]) -> Ordering {
    if a.len() != b.len() {
        return a.len().cmp(&b.len());
    }
    for i in (0..a.len()).rev() {
        if a[i] != b[i] {
            return a[i].cmp(&b[i]);
        }
    }
    Ordering::Equal
}

fn add_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
    let (a, b) = if a.len() >= b.len() { (a, b) } else { (b, a) };
    let mut out = Vec::with_capacity(a.len() + 1);
    let mut carry = 0u64;
    for (i, &x) in a.iter().enumerate() {
        let s = x as u64 + *b.get(i).unwrap_or(&0) as u64 + carry;
        out.push(s as u32);
        carry = s >> 32;
    }
    if carry > 0 {
        out.push(carry as u32);
    }
    out
}

/// `a - b` com `|a| >= |b|`.
fn sub_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut out = Vec::with_capacity(a.len());
    let mut borrow = 0i64;
    for (i, &x) in a.iter().enumerate() {
        let mut d = x as i64 - *b.get(i).unwrap_or(&0) as i64 - borrow;
        if d < 0 {
            d += 1 << 32;
            borrow = 1;
        } else {
            borrow = 0;
        }
        out.push(d as u32);
    }
    trim(&mut out);
    out
}

fn mul_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
    if a.is_empty() || b.is_empty() {
        return Vec::new();
    }
    let mut out = vec![0u32; a.len() + b.len()];
    for (i, &x) in a.iter().enumerate() {
        let mut carry = 0u64;
        for (j, &y) in b.iter().enumerate() {
            let t = out[i + j] as u64 + x as u64 * y as u64 + carry;
            out[i + j] = t as u32;
            carry = t >> 32;
        }
        let mut k = i + b.len();
        while carry > 0 {
            let t = out[k] as u64 + carry;
            out[k] = t as u32;
            carry = t >> 32;
            k += 1;
        }
    }
    trim(&mut out);
    out
}

/// Divisão por um membro: (quociente, resto).
fn divrem_small(a: &[u32], d: u32) -> (Vec<u32>, u32) {
    let mut q = vec![0u32; a.len()];
    let mut r = 0u64;
    for i in (0..a.len()).rev() {
        let cur = (r << 32) | a[i] as u64;
        q[i] = (cur / d as u64) as u32;
        r = cur % d as u64;
    }
    trim(&mut q);
    (q, r as u32)
}

fn shl_mag(a: &[u32], n: usize) -> Vec<u32> {
    if a.is_empty() {
        return Vec::new();
    }
    let (words, bits) = (n / 32, n % 32);
    let mut out = vec![0u32; words];
    if bits == 0 {
        out.extend_from_slice(a);
    } else {
        let mut carry = 0u32;
        for &x in a {
            out.push((x << bits) | carry);
            carry = x >> (32 - bits);
        }
        if carry > 0 {
            out.push(carry);
        }
    }
    trim(&mut out);
    out
}

fn shr_mag(a: &[u32], n: usize) -> Vec<u32> {
    let (words, bits) = (n / 32, n % 32);
    if words >= a.len() {
        return Vec::new();
    }
    let src = &a[words..];
    let mut out = Vec::with_capacity(src.len());
    for i in 0..src.len() {
        let lo = src[i] >> bits;
        let hi = if bits > 0 {
            src.get(i + 1).map_or(0, |&h| h << (32 - bits))
        } else {
            0
        };
        out.push(lo | hi);
    }
    trim(&mut out);
    out
}

fn bit_len(a: &[u32]) -> usize {
    match a.last() {
        None => 0,
        Some(&top) => (a.len() - 1) * 32 + (32 - top.leading_zeros() as usize),
    }
}

/// Divisão longa (algoritmo D de Knuth): (quociente, resto) das magnitudes.
fn divrem_mag(a: &[u32], b: &[u32]) -> (Vec<u32>, Vec<u32>) {
    if cmp_mag(a, b) == Ordering::Less {
        return (Vec::new(), a.to_vec());
    }
    if b.len() == 1 {
        let (q, r) = divrem_small(a, b[0]);
        let r = if r == 0 { Vec::new() } else { vec![r] };
        return (q, r);
    }
    let s = b[b.len() - 1].leading_zeros() as usize;
    let b = shl_mag(b, s);
    let mut a = shl_mag(a, s);
    a.push(0);
    let n = b.len();
    let m = a.len() - n;
    let mut q = vec![0u32; m];
    let btop = b[n - 1] as u64;
    let bsec = b[n - 2] as u64;
    for j in (0..m).rev() {
        let num = ((a[j + n] as u64) << 32) | a[j + n - 1] as u64;
        let mut qhat = num / btop;
        let mut rhat = num % btop;
        while qhat >= (1 << 32) || qhat * bsec > ((rhat << 32) | a[j + n - 2] as u64) {
            qhat -= 1;
            rhat += btop;
            if rhat >= (1 << 32) {
                break;
            }
        }
        // a[j..j+n+1] -= qhat * b
        let mut borrow = 0i64;
        let mut carry = 0u64;
        for i in 0..n {
            let p = qhat * b[i] as u64 + carry;
            carry = p >> 32;
            let t = a[i + j] as i64 - borrow - (p & 0xffff_ffff) as i64;
            a[i + j] = t as u32;
            borrow = if t < 0 { 1 } else { 0 };
        }
        let t = a[j + n] as i64 - borrow - carry as i64;
        a[j + n] = t as u32;
        if t < 0 {
            // Somou demais: devolve um `b`.
            qhat -= 1;
            let mut c = 0u64;
            for i in 0..n {
                let s2 = a[i + j] as u64 + b[i] as u64 + c;
                a[i + j] = s2 as u32;
                c = s2 >> 32;
            }
            a[j + n] = a[j + n].wrapping_add(c as u32);
        }
        q[j] = qhat as u32;
    }
    trim(&mut q);
    a.truncate(n);
    trim(&mut a);
    let r = shr_mag(&a, s);
    (q, r)
}

impl BigInt {
    pub fn zero() -> BigInt {
        BigInt::default()
    }

    fn make(neg: bool, mut mag: Vec<u32>) -> BigInt {
        trim(&mut mag);
        let neg = neg && !mag.is_empty();
        BigInt { neg, mag }
    }

    pub fn from_i64(n: i64) -> BigInt {
        let neg = n < 0;
        let u = n.unsigned_abs();
        BigInt::make(neg, vec![u as u32, (u >> 32) as u32])
    }

    pub fn from_u64(u: u64) -> BigInt {
        BigInt::make(false, vec![u as u32, (u >> 32) as u32])
    }

    /// Converte um número inteiro (o chamador garante que é inteiro finito).
    pub fn from_f64(x: f64) -> BigInt {
        if x == 0.0 {
            return BigInt::zero();
        }
        let bits = x.to_bits();
        let neg = bits >> 63 != 0;
        let exp = ((bits >> 52) & 0x7ff) as i64;
        let frac = bits & ((1 << 52) - 1);
        let (mant, e) = if exp == 0 {
            (frac, -1074)
        } else {
            (frac | (1 << 52), exp - 1075)
        };
        let m = BigInt::from_u64(mant);
        let r = if e >= 0 {
            BigInt::make(false, shl_mag(&m.mag, e as usize))
        } else {
            BigInt::make(false, shr_mag(&m.mag, (-e) as usize))
        };
        BigInt::make(neg, r.mag)
    }

    pub fn is_zero(&self) -> bool {
        self.mag.is_empty()
    }

    pub fn is_negative(&self) -> bool {
        self.neg
    }

    /// Valor como `i64` se couber.
    pub fn to_i64(&self) -> Option<i64> {
        if self.mag.len() > 2 {
            return None;
        }
        let u = self.mag.first().copied().unwrap_or(0) as u64
            | (self.mag.get(1).copied().unwrap_or(0) as u64) << 32;
        if self.neg {
            if u <= i64::MAX as u64 + 1 {
                Some((u as i64).wrapping_neg())
            } else {
                None
            }
        } else if u <= i64::MAX as u64 {
            Some(u as i64)
        } else {
            None
        }
    }

    /// Conversão para número com arredondamento correto.
    pub fn to_f64(&self) -> f64 {
        if let Some(i) = self.to_i64() {
            if i.unsigned_abs() < (1u64 << 53) {
                return i as f64;
            }
        }
        if bit_len(&self.mag) > 1100 {
            return if self.neg {
                f64::NEG_INFINITY
            } else {
                f64::INFINITY
            };
        }
        self.to_string_radix(10).parse::<f64>().unwrap_or(f64::NAN)
    }

    pub fn neg(&self) -> BigInt {
        BigInt::make(!self.neg, self.mag.clone())
    }

    pub fn add(&self, o: &BigInt) -> BigInt {
        if self.neg == o.neg {
            return BigInt::make(self.neg, add_mag(&self.mag, &o.mag));
        }
        match cmp_mag(&self.mag, &o.mag) {
            Ordering::Equal => BigInt::zero(),
            Ordering::Greater => BigInt::make(self.neg, sub_mag(&self.mag, &o.mag)),
            Ordering::Less => BigInt::make(o.neg, sub_mag(&o.mag, &self.mag)),
        }
    }

    pub fn sub(&self, o: &BigInt) -> BigInt {
        self.add(&o.neg())
    }

    pub fn mul(&self, o: &BigInt) -> BigInt {
        BigInt::make(self.neg != o.neg, mul_mag(&self.mag, &o.mag))
    }

    /// Divisão truncada; `None` para divisão por zero.
    pub fn div(&self, o: &BigInt) -> Option<BigInt> {
        if o.is_zero() {
            return None;
        }
        let (q, _) = divrem_mag(&self.mag, &o.mag);
        Some(BigInt::make(self.neg != o.neg, q))
    }

    /// Resto com o sinal do dividendo; `None` para divisão por zero.
    pub fn rem(&self, o: &BigInt) -> Option<BigInt> {
        if o.is_zero() {
            return None;
        }
        let (_, r) = divrem_mag(&self.mag, &o.mag);
        Some(BigInt::make(self.neg, r))
    }

    /// Potência; `None` para expoente negativo; erro de tamanho vira `None`.
    pub fn pow(&self, e: &BigInt) -> Option<BigInt> {
        if e.neg {
            return None;
        }
        let mut n = e.to_i64()? as u64;
        if n > 1 && bit_len(&self.mag) as u64 * n > 1 << 24 {
            return None;
        }
        let mut base = self.clone();
        let mut acc = BigInt::from_i64(1);
        while n > 0 {
            if n & 1 == 1 {
                acc = acc.mul(&base);
            }
            n >>= 1;
            if n > 0 {
                base = base.mul(&base);
            }
        }
        Some(acc)
    }

    pub fn cmp(&self, o: &BigInt) -> Ordering {
        match (self.neg, o.neg) {
            (false, true) => Ordering::Greater,
            (true, false) => Ordering::Less,
            (false, false) => cmp_mag(&self.mag, &o.mag),
            (true, true) => cmp_mag(&o.mag, &self.mag),
        }
    }

    /// Compara com um número (sem perda de precisão).
    pub fn cmp_f64(&self, x: f64) -> Option<Ordering> {
        if x.is_nan() {
            return None;
        }
        if x == f64::INFINITY {
            return Some(Ordering::Less);
        }
        if x == f64::NEG_INFINITY {
            return Some(Ordering::Greater);
        }
        let fl = x.floor();
        let c = self.cmp(&BigInt::from_f64(fl));
        if c == Ordering::Equal && fl != x {
            return Some(Ordering::Less);
        }
        Some(c)
    }

    /// Complemento de dois com `n` membros.
    fn to_twos(&self, n: usize) -> Vec<u32> {
        let mut v = self.mag.clone();
        v.resize(n, 0);
        if self.neg {
            for x in v.iter_mut() {
                *x = !*x;
            }
            for x in v.iter_mut() {
                let (r, o) = x.overflowing_add(1);
                *x = r;
                if !o {
                    break;
                }
            }
        }
        v
    }

    fn from_twos(mut v: Vec<u32>) -> BigInt {
        let neg = v.last().is_some_and(|&t| t & 0x8000_0000 != 0);
        if neg {
            for x in v.iter_mut() {
                *x = !*x;
            }
            for x in v.iter_mut() {
                let (r, o) = x.overflowing_add(1);
                *x = r;
                if !o {
                    break;
                }
            }
        }
        BigInt::make(neg, v)
    }

    fn bitop(&self, o: &BigInt, f: impl Fn(u32, u32) -> u32) -> BigInt {
        let n = self.mag.len().max(o.mag.len()) + 1;
        let a = self.to_twos(n);
        let b = o.to_twos(n);
        BigInt::from_twos(a.iter().zip(&b).map(|(x, y)| f(*x, *y)).collect())
    }

    pub fn and(&self, o: &BigInt) -> BigInt {
        self.bitop(o, |x, y| x & y)
    }

    pub fn or(&self, o: &BigInt) -> BigInt {
        self.bitop(o, |x, y| x | y)
    }

    pub fn xor(&self, o: &BigInt) -> BigInt {
        self.bitop(o, |x, y| x ^ y)
    }

    /// `~x` = `-x - 1`.
    pub fn not(&self) -> BigInt {
        self.neg().sub(&BigInt::from_i64(1))
    }

    /// `x << n` (n negativo desloca para a direita).
    pub fn shl(&self, n: i64) -> Option<BigInt> {
        if n < 0 {
            return Some(self.shr(n.checked_neg()?));
        }
        if n > 1 << 24 {
            return None;
        }
        Some(BigInt::make(self.neg, shl_mag(&self.mag, n as usize)))
    }

    /// `x >> n` aritmético (arredonda para −∞).
    pub fn shr(&self, n: i64) -> BigInt {
        if n < 0 {
            return self.shl(-n).unwrap_or_default();
        }
        let n = n.min(u32::MAX as i64) as usize;
        if !self.neg {
            return BigInt::make(false, shr_mag(&self.mag, n));
        }
        // floor(-m / 2^n) = -ceil(m / 2^n)
        let q = shr_mag(&self.mag, n);
        let exact = shl_mag(&q, n) == self.mag;
        let q = if exact { q } else { add_mag(&q, &[1]) };
        BigInt::make(true, q)
    }

    /// `BigInt.asUintN(bits, x)`.
    pub fn as_uint_n(&self, bits: u64) -> BigInt {
        if bits == 0 {
            return BigInt::zero();
        }
        let words = (bits as usize).div_ceil(32);
        let n = words.max(self.mag.len()) + 1;
        let mut v = self.to_twos(n);
        v.truncate(words);
        let extra = words * 32 - bits as usize;
        if extra > 0 {
            if let Some(t) = v.last_mut() {
                *t &= u32::MAX >> extra;
            }
        }
        BigInt::make(false, v)
    }

    /// `BigInt.asIntN(bits, x)`.
    pub fn as_int_n(&self, bits: u64) -> BigInt {
        if bits == 0 {
            return BigInt::zero();
        }
        let u = self.as_uint_n(bits);
        // Se o bit de sinal está ligado, subtrai 2^bits.
        let top = bits as usize - 1;
        let set = u
            .mag
            .get(top / 32)
            .is_some_and(|w| w >> (top % 32) & 1 == 1);
        if set {
            let m = BigInt::make(false, shl_mag(&[1], bits as usize));
            u.sub(&m)
        } else {
            u
        }
    }

    pub fn to_string_radix(&self, radix: u32) -> String {
        if self.mag.is_empty() {
            return "0".into();
        }
        let digits = b"0123456789abcdefghijklmnopqrstuvwxyz";
        // Maior potência da base que cabe num membro.
        let mut chunk = radix;
        let mut per = 1;
        while (chunk as u64) * (radix as u64) <= u32::MAX as u64 {
            chunk *= radix;
            per += 1;
        }
        let mut parts = Vec::new();
        let mut cur = self.mag.clone();
        while !cur.is_empty() {
            let (q, r) = divrem_small(&cur, chunk);
            parts.push(r);
            cur = q;
        }
        let mut s = Vec::new();
        for mut p in parts {
            for _ in 0..per {
                s.push(digits[(p % radix) as usize]);
                p /= radix;
            }
        }
        while s.len() > 1 && s.last() == Some(&b'0') {
            s.pop();
        }
        if self.neg {
            s.push(b'-');
        }
        s.reverse();
        String::from_utf8(s).unwrap_or_default()
    }

    /// Lê dígitos numa base (sem sinal, sem prefixo, sem espaços).
    pub fn parse_radix(s: &str, radix: u32) -> Option<BigInt> {
        if s.is_empty() {
            return None;
        }
        let mut mag: Vec<u32> = Vec::new();
        for c in s.chars() {
            if c == '_' {
                continue;
            }
            let d = c.to_digit(radix)?;
            // mag = mag * radix + d
            let mut carry = d as u64;
            for x in mag.iter_mut() {
                let t = *x as u64 * radix as u64 + carry;
                *x = t as u32;
                carry = t >> 32;
            }
            if carry > 0 {
                mag.push(carry as u32);
            }
        }
        Some(BigInt::make(false, mag))
    }

    /// StringToBigInt: aceita espaços, sinal (só decimal) e prefixos 0x/0o/0b.
    pub fn parse_js(s: &str) -> Option<BigInt> {
        let t = s.trim_matches(|c: char| {
            c.is_whitespace() || c == '\u{feff}' || c == '\u{2028}' || c == '\u{2029}'
        });
        if t.is_empty() {
            return Some(BigInt::zero());
        }
        let lower = t.get(..2).map(|p| p.to_ascii_lowercase());
        let (radix, body) = match lower.as_deref() {
            Some("0x") => (16, &t[2..]),
            Some("0o") => (8, &t[2..]),
            Some("0b") => (2, &t[2..]),
            _ => (10, t),
        };
        if radix != 10 {
            if body.contains('_') {
                return None;
            }
            return BigInt::parse_radix(body, radix);
        }
        let (neg, digits) = match body.as_bytes()[0] {
            b'-' => (true, &body[1..]),
            b'+' => (false, &body[1..]),
            _ => (false, body),
        };
        if digits.contains('_') {
            return None;
        }
        let v = BigInt::parse_radix(digits, 10)?;
        Some(if neg { v.neg() } else { v })
    }

    /// Literal do código (`0x1fn`, `1_000n`), sem o `n`.
    pub fn parse_literal(s: &str) -> Option<BigInt> {
        let s = s.strip_suffix('n').unwrap_or(s);
        let lower = s.get(..2).map(|p| p.to_ascii_lowercase());
        match lower.as_deref() {
            Some("0x") => BigInt::parse_radix(&s[2..], 16),
            Some("0o") => BigInt::parse_radix(&s[2..], 8),
            Some("0b") => BigInt::parse_radix(&s[2..], 2),
            _ => BigInt::parse_radix(s, 10),
        }
    }

    /// Bytes ocupados (para a contabilidade do heap).
    pub fn byte_size(&self) -> usize {
        self.mag.capacity() * 4
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(s: &str) -> BigInt {
        BigInt::parse_js(s).expect("bigint")
    }

    #[test]
    fn aritmetica() {
        let a = b("123456789012345678901234567890");
        let c = b("987654321098765432109876543210");
        assert_eq!(
            a.mul(&c).to_string_radix(10),
            "121932631137021795226185032733622923332237463801111263526900"
        );
        assert_eq!(
            c.div(&a).map(|x| x.to_string_radix(10)).as_deref(),
            Some("8")
        );
        assert_eq!(
            c.rem(&a).map(|x| x.to_string_radix(10)).as_deref(),
            Some("9000000000900000000090")
        );
        assert_eq!(b("-7").div(&b("2")).unwrap().to_string_radix(10), "-3");
        assert_eq!(b("-7").rem(&b("2")).unwrap().to_string_radix(10), "-1");
        assert_eq!(
            b("2").pow(&b("100")).unwrap().to_string_radix(10),
            "1267650600228229401496703205376"
        );
        assert_eq!(b("255").to_string_radix(16), "ff");
        assert_eq!(b("-5").and(&b("3")).to_string_radix(10), "3");
        assert_eq!(b("-5").or(&b("3")).to_string_radix(10), "-5");
        assert_eq!(b("-5").xor(&b("3")).to_string_radix(10), "-8");
        assert_eq!(b("5").not().to_string_radix(10), "-6");
        assert_eq!(b("-9").shr(1).to_string_radix(10), "-5");
        assert_eq!(
            b("1").shl(70).unwrap().to_string_radix(10),
            "1180591620717411303424"
        );
        assert_eq!(
            b("-1").as_uint_n(64).to_string_radix(10),
            "18446744073709551615"
        );
        assert_eq!(b("255").as_int_n(8).to_string_radix(10), "-1");
        assert_eq!(
            BigInt::from_f64(1e20).to_string_radix(10),
            "100000000000000000000"
        );
        assert_eq!(b("100000000000000000000").to_f64(), 1e20);
        let big = b("340282366920938463463374607431768211456");
        let d = b("18446744073709551617");
        let q = big.div(&d).unwrap();
        let r = big.rem(&d).unwrap();
        assert_eq!(q.mul(&d).add(&r), big);
    }
}
