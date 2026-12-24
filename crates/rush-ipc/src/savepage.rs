//! "Salvar página": o processo da página monta a cópia (as folhas, imagens e
//! fontes que ela usa) e o navegador, que é quem conhece a pasta, confere
//! cada arquivo e grava.

use crate::msg::MAX_BODY;
use crate::wire::{Dec, Enc, Result};

/// Teto do nome da pasta, já em `%XX`.
const MAX_DIR: usize = 4 << 10;
const MAX_NAME: usize = 100;

/// Pedido da cópia do documento aberto.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavePage {
    /// Volta nas respostas.
    pub id: u32,
    /// Nome da pasta dos arquivos, como entra nos endereços do HTML.
    pub dir: String,
}

/// Um arquivo da cópia. Sem nome é o HTML, o último de todos (vazio: a
/// cópia falhou).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedPage {
    pub id: u32,
    pub name: String,
    pub data: Vec<u8>,
}

pub(crate) fn put_order(e: &mut Enc, o: &SavePage) {
    e.u32(o.id);
    e.str(&o.dir);
}

pub(crate) fn get_order(d: &mut Dec) -> Result<SavePage> {
    Ok(SavePage {
        id: d.u32()?,
        dir: d.str(MAX_DIR)?,
    })
}

pub(crate) fn put_file(e: &mut Enc, f: &SavedPage) {
    e.u32(f.id);
    e.str(&f.name);
    e.bytes(&f.data);
}

pub(crate) fn get_file(d: &mut Dec) -> Result<SavedPage> {
    Ok(SavedPage {
        id: d.u32()?,
        name: d.str(MAX_NAME)?,
        data: d.bytes(MAX_BODY)?.to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ToBrowser, ToRenderer};

    #[test]
    fn everything_survives_the_trip() {
        let m = ToRenderer::SavePage(SavePage {
            id: 7,
            dir: "p%20_arquivos".into(),
        });
        assert_eq!(ToRenderer::decode(&m.encode()[4..]).unwrap(), m);
        let file = |name: String| {
            ToBrowser::SavedPage(SavedPage {
                id: 7,
                name,
                data: vec![1, 2, 3],
            })
        };
        for name in ["", "1-logo.png"] {
            let m = file(name.into());
            assert_eq!(ToBrowser::decode(&m.encode()[4..]).unwrap(), m);
        }
        let long = file("x".repeat(MAX_NAME + 1));
        assert!(ToBrowser::decode(&long.encode()[4..]).is_err());
        let m = ToBrowser::KeyFree(9);
        assert_eq!(ToBrowser::decode(&m.encode()[4..]).unwrap(), m);
    }
}
