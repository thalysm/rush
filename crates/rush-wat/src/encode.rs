//! Primitivas da codificação binária: LEB128 e vetores.

pub(crate) fn u32(out: &mut Vec<u8>, v: u32) {
    u64(out, v as u64);
}

pub(crate) fn u64(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

pub(crate) fn s64(out: &mut Vec<u8>, mut v: i64) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        let done = (v == 0 && b & 0x40 == 0) || (v == -1 && b & 0x40 != 0);
        if done {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

pub(crate) fn s32(out: &mut Vec<u8>, v: i32) {
    s64(out, v as i64);
}

/// Bytes com prefixo de tamanho (nomes, corpos, seções).
pub(crate) fn bytes(out: &mut Vec<u8>, b: &[u8]) {
    u32(out, b.len() as u32);
    out.extend_from_slice(b);
}

/// Seção `id` com o conteúdo já montado.
pub(crate) fn section(out: &mut Vec<u8>, id: u8, body: &[u8]) {
    out.push(id);
    bytes(out, body);
}

/// Seção-vetor: contagem seguida dos itens já codificados.
pub(crate) fn vec_section(out: &mut Vec<u8>, id: u8, items: &[Vec<u8>]) {
    if items.is_empty() {
        return;
    }
    let mut body = Vec::new();
    u32(&mut body, items.len() as u32);
    for it in items {
        body.extend_from_slice(it);
    }
    section(out, id, &body);
}

#[cfg(test)]
mod tests {
    #[test]
    fn leb() {
        let mut v = Vec::new();
        super::s64(&mut v, -1);
        assert_eq!(v, [0x7f]);
        v.clear();
        super::s64(&mut v, 64);
        assert_eq!(v, [0xc0, 0x00]);
        v.clear();
        super::s64(&mut v, i64::MIN);
        assert_eq!(
            v,
            [0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x7f]
        );
        v.clear();
        super::u32(&mut v, 624485);
        assert_eq!(v, [0xe5, 0x8e, 0x26]);
    }
}
