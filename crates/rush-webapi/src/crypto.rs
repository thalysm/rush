//! O lado nativo do `crypto.subtle` (crypto.js): recebe bytes e nomes já
//! conferidos, chama [`crate::cng`] e [`crate::keyfmt`], e devolve `null`
//! no que não deu certo.
//!
//! As partes de uma chave viajam num bloco só: tamanho (4 bytes, o mais alto
//! na frente) e bytes de cada uma.

use rush_js::{Runtime, Value};

use crate::cng::{self, Curve, Parts, RsaPad};
use crate::dom::{arg, num_arg, str_arg, R};
use crate::keyfmt::{self, Kind};
use crate::subtle::Alg;
use crate::window::{bytes_of, bytes_value};

fn split(mut b: &[u8]) -> Parts {
    let mut out = Vec::new();
    while let Some((n, rest)) = b.split_first_chunk::<4>() {
        let n = (u32::from_be_bytes(*n) as usize).min(rest.len());
        out.push(rest[..n].to_vec());
        b = &rest[n..];
    }
    out
}

fn join(p: &Parts) -> Vec<u8> {
    p.iter()
        .flat_map(|x| [&(x.len() as u32).to_be_bytes()[..], x].concat())
        .collect()
}

fn give(rt: &mut Runtime, b: Option<Vec<u8>>) -> R {
    Ok(b.map_or(Value::Null, |b| bytes_value(rt, &b)))
}

/// `keyRead(formato, tipo, bytes)` → partes, se a chave é desse tipo.
fn key_read(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let format = str_arg(rt, args, 0)?;
    let kind = Kind::from_name(&str_arg(rt, args, 1)?);
    let data = bytes_of(rt, arg(args, 2))?;
    let got = match (&*format, kind) {
        ("raw", Some(Kind::Ec(c))) => keyfmt::point(c, &data),
        ("spki", _) => keyfmt::read_spki(&data)
            .filter(|x| Some(x.0) == kind)
            .map(|x| x.1),
        ("pkcs8", _) => keyfmt::read_pkcs8(&data)
            .filter(|x| Some(x.0) == kind)
            .map(|x| x.1),
        _ => None,
    };
    give(rt, got.map(|p| join(&p)))
}

/// `keyWrite(formato, tipo, partes)` → bytes.
fn key_write(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let format = str_arg(rt, args, 0)?;
    let kind = Kind::from_name(&str_arg(rt, args, 1)?);
    let p = split(&bytes_of(rt, arg(args, 2))?);
    let got = kind.and_then(|k| match (&*format, k) {
        ("raw", Kind::Ec(c)) => keyfmt::raw_point(c, &p),
        ("spki", _) => keyfmt::write_spki(k, &p),
        ("pkcs8", _) => keyfmt::write_pkcs8(k, &p),
        _ => None,
    });
    give(rt, got)
}

/// `keyCheck(tipo, privada, partes)` → partes completas, se a chave vale.
fn key_check(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let kind = Kind::from_name(&str_arg(rt, args, 0)?);
    let private = matches!(arg(args, 1), Value::Bool(true));
    let p = split(&bytes_of(rt, arg(args, 2))?);
    let got = match kind {
        Some(Kind::Rsa) => cng::rsa_valid(&p, private).then_some(p),
        Some(Kind::Ec(c)) => cng::ec_complete(c, &p, private),
        None => None,
    };
    give(rt, got.map(|p| join(&p)))
}

/// `keyGenerate(tipo, bits)` → partes da privada.
fn key_generate(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let kind = Kind::from_name(&str_arg(rt, args, 0)?);
    let bits = num_arg(rt, args, 1)? as u32;
    let got = match kind {
        Some(Kind::Rsa) => cng::rsa_generate(bits),
        Some(Kind::Ec(c)) => cng::ec_generate(c),
        None => None,
    };
    give(rt, got.map(|p| join(&p)))
}

/// `aes(modo, cifrar, chave, iv, dados, dados à parte, bits)`: `bits` são os
/// do contador (CTR) ou da etiqueta (GCM).
fn aes(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let mode = str_arg(rt, args, 0)?;
    let encrypt = matches!(arg(args, 1), Value::Bool(true));
    let key = bytes_of(rt, arg(args, 2))?;
    let iv = bytes_of(rt, arg(args, 3))?;
    let data = bytes_of(rt, arg(args, 4))?;
    let aad = bytes_of(rt, arg(args, 5))?;
    let bits = num_arg(rt, args, 6)? as u32;
    let block = <[u8; 16]>::try_from(&iv[..]).ok();
    let got = match &*mode {
        "CBC" => block.and_then(|iv| cng::aes_cbc(&key, &iv, &data, encrypt)),
        "CTR" => block.and_then(|n| cng::aes_ctr(&key, &n, bits, &data)),
        "GCM" => cng::aes_gcm(&key, &iv, &aad, bits as usize / 8, &data, encrypt),
        "KW" => cng::aes_kw(&key, &data, encrypt),
        _ => None,
    };
    give(rt, got)
}

/// `rsa(operação, hash, partes, dados, extra, sal)`: `extra` é a assinatura
/// a conferir ou o rótulo do OAEP; `sal` negativo é PKCS #1 v1.5.
fn rsa(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let op = str_arg(rt, args, 0)?;
    let hash = Alg::from_name(&str_arg(rt, args, 1)?);
    let key = split(&bytes_of(rt, arg(args, 2))?);
    let data = bytes_of(rt, arg(args, 3))?;
    let extra = bytes_of(rt, arg(args, 4))?;
    let salt = num_arg(rt, args, 5)?;
    let pad = if salt < 0.0 {
        RsaPad::Pkcs1
    } else {
        RsaPad::Pss(salt as u32)
    };
    let Some(h) = hash else {
        return Ok(Value::Null);
    };
    let got = match &*op {
        "sign" => cng::rsa_sign(&key, h, pad, &data),
        "encrypt" => cng::rsa_oaep(&key, h, &extra, &data, true),
        "decrypt" => cng::rsa_oaep(&key, h, &extra, &data, false),
        _ => {
            let ok = cng::rsa_verify(&key, h, pad, &data, &extra);
            return Ok(ok.map_or(Value::Null, Value::Bool));
        }
    };
    give(rt, got)
}

/// `ec(operação, curva, partes, dados ou partes da outra, assinatura, hash)`.
fn ec(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let op = str_arg(rt, args, 0)?;
    let curve = Curve::from_name(&str_arg(rt, args, 1)?);
    let key = split(&bytes_of(rt, arg(args, 2))?);
    let data = bytes_of(rt, arg(args, 3))?;
    let sig = bytes_of(rt, arg(args, 4))?;
    let hash = Alg::from_name(&str_arg(rt, args, 5)?);
    let Some(c) = curve else {
        return Ok(Value::Null);
    };
    let got = match (&*op, hash) {
        ("derive", _) => cng::ec_derive(c, &key, &split(&data)),
        ("sign", Some(h)) => cng::ec_sign(c, &key, h, &data),
        (_, Some(h)) => {
            let ok = cng::ec_verify(c, &key, h, &data, &sig);
            return Ok(ok.map_or(Value::Null, Value::Bool));
        }
        _ => None,
    };
    give(rt, got)
}

pub(crate) const NATIVES: [(&str, rush_js::NativeFn, u32); 7] = [
    ("keyRead", key_read, 3),
    ("keyWrite", key_write, 3),
    ("keyCheck", key_check, 3),
    ("keyGenerate", key_generate, 2),
    ("aes", aes, 7),
    ("rsa", rsa, 6),
    ("ec", ec, 6),
];
