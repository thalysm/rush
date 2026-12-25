//! Menu de contexto da página (botão direito, tecla Menu, `Shift+F10`).
//!
//! A página conta o que há no ponto; quem escreve os itens, abre o menu e
//! toca na área de transferência é o navegador, que só aceita o pedido logo
//! depois de um gesto da pessoa naquela aba.

use crate::msg::{MAX_BODY, MAX_URL};
use crate::spell::{lang_ok, MAX_SPELL_WORD};
use crate::wire::{Dec, DecodeError, Enc, Result};

/// Teto do trecho selecionado que vai com o pedido (só para "Buscar"): o
/// texto inteiro sai por `ToBrowser::Copy`.
pub const MAX_MENU_TEXT: usize = 4 << 10;

/// O que há no ponto do clique.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MenuAsk {
    /// Documento (o `Commit`) em que o menu foi pedido.
    pub nav: u64,
    /// Px CSS da janela da página.
    pub x: f32,
    pub y: f32,
    pub link: Option<String>,
    pub image: Option<MenuImage>,
    pub media: Option<MenuMedia>,
    /// Começo do texto selecionado.
    pub selection: Option<String>,
    /// O foco está num lugar em que se digita.
    pub edit: Option<MenuEdit>,
    /// A palavra sublinhada pelo corretor em que o cursor está.
    pub wrong: Option<Wrong>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Wrong {
    pub word: String,
    /// Idioma do texto, como em [`crate::SpellText`].
    pub lang: String,
    pub own: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MenuImage {
    pub node: u32,
    /// Vazio se o endereço não coube ([`MAX_URL`]).
    pub url: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MenuMedia {
    pub node: u32,
    pub video: bool,
    /// Vazio se a mídia não tem endereço próprio (`blob:`, MSE).
    pub url: String,
    pub paused: bool,
    pub muted: bool,
    pub looped: bool,
    pub controls: bool,
    /// Está na janela flutuante; pode ir para ela.
    pub pip: bool,
    pub can_pip: bool,
}

/// O que dá para fazer no campo em foco.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MenuEdit {
    pub undo: bool,
    pub redo: bool,
    /// Há texto selecionado que se pode copiar.
    pub copy: bool,
    /// Dá para mudar o texto (colar, recortar, apagar).
    pub write: bool,
    pub select_all: bool,
    /// Texto com formatação (`contenteditable`).
    pub rich: bool,
}

/// O que a pessoa escolheu no menu, para o documento `nav`.
#[derive(Clone, Debug, PartialEq)]
pub struct MenuOrder {
    pub nav: u64,
    pub cmd: MenuCmd,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MenuCmd {
    Undo,
    Redo,
    Cut,
    Copy,
    /// O texto da área de transferência, lido pelo navegador.
    Paste(String),
    PasteClip(Box<crate::transfer::Clip>),
    Delete,
    SelectAll,
    /// Põe isto no lugar da palavra errada do menu.
    Replace(String),
    /// Pede os pixels (copiar) ou o arquivo (salvar) de uma imagem; a
    /// resposta é [`MenuFile`] com o mesmo `id`.
    Image {
        id: u32,
        node: u32,
        pixels: bool,
    },
    Media {
        node: u32,
        op: MediaOp,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaOp {
    PlayPause,
    Mute,
    Loop,
    Controls,
    /// Entra ou sai do picture-in-picture.
    Pip,
}

/// A imagem que o navegador pediu com [`MenuCmd::Image`].
#[derive(Clone, Debug, PartialEq)]
pub struct MenuFile {
    pub id: u32,
    pub data: MenuData,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MenuData {
    Failed,
    /// RGBA de 8 bits, sem alfa pré-multiplicado.
    Pixels {
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
    File(Vec<u8>),
}

/// Pixels de uma imagem que cabem numa mensagem.
pub const MAX_MENU_PIXELS: usize = (MAX_BODY - (64 << 10)) / 4;

pub(crate) fn put_ask(e: &mut Enc, a: &MenuAsk) {
    e.u64(a.nav);
    e.f32(a.x);
    e.f32(a.y);
    e.opt_str(a.link.as_deref());
    e.bool(a.image.is_some());
    if let Some(i) = &a.image {
        e.u32(i.node);
        e.str(&i.url);
    }
    e.bool(a.media.is_some());
    if let Some(m) = &a.media {
        e.u32(m.node);
        e.str(&m.url);
        for b in [
            m.video, m.paused, m.muted, m.looped, m.controls, m.pip, m.can_pip,
        ] {
            e.bool(b);
        }
    }
    e.opt_str(a.selection.as_deref());
    e.bool(a.edit.is_some());
    if let Some(d) = &a.edit {
        for b in [d.undo, d.redo, d.copy, d.write, d.select_all, d.rich] {
            e.bool(b);
        }
    }
    e.bool(a.wrong.is_some());
    if let Some(w) = &a.wrong {
        e.str(&w.word);
        e.str(&w.lang);
        e.bool(w.own);
    }
}

pub(crate) fn get_ask(d: &mut Dec) -> Result<MenuAsk> {
    Ok(MenuAsk {
        nav: d.u64()?,
        x: d.f32_in(-1e6, 1e6)?,
        y: d.f32_in(-1e6, 1e6)?,
        link: d.opt_str(MAX_URL)?,
        image: if d.bool()? {
            Some(MenuImage {
                node: d.u32()?,
                url: d.str(MAX_URL)?,
            })
        } else {
            None
        },
        media: if d.bool()? {
            Some(MenuMedia {
                node: d.u32()?,
                url: d.str(MAX_URL)?,
                video: d.bool()?,
                paused: d.bool()?,
                muted: d.bool()?,
                looped: d.bool()?,
                controls: d.bool()?,
                pip: d.bool()?,
                can_pip: d.bool()?,
            })
        } else {
            None
        },
        selection: d.opt_str(MAX_MENU_TEXT)?,
        edit: if d.bool()? {
            Some(MenuEdit {
                undo: d.bool()?,
                redo: d.bool()?,
                copy: d.bool()?,
                write: d.bool()?,
                select_all: d.bool()?,
                rich: d.bool()?,
            })
        } else {
            None
        },
        wrong: if d.bool()? {
            let w = Wrong {
                word: d.str(MAX_SPELL_WORD)?,
                lang: d.str(35)?,
                own: d.bool()?,
            };
            if !lang_ok(&w.lang) {
                return Err(DecodeError("idioma da palavra"));
            }
            Some(w)
        } else {
            None
        },
    })
}

pub(crate) fn put_order(e: &mut Enc, o: &MenuOrder) {
    e.u64(o.nav);
    match &o.cmd {
        MenuCmd::Undo => e.u8(0),
        MenuCmd::Redo => e.u8(1),
        MenuCmd::Cut => e.u8(2),
        MenuCmd::Copy => e.u8(3),
        MenuCmd::Paste(t) => {
            e.u8(4);
            e.str(t);
        }
        MenuCmd::PasteClip(c) => {
            e.u8(9);
            c.put(e);
        }
        MenuCmd::Delete => e.u8(5),
        MenuCmd::SelectAll => e.u8(6),
        MenuCmd::Image { id, node, pixels } => {
            e.u8(7);
            e.u32(*id);
            e.u32(*node);
            e.bool(*pixels);
        }
        MenuCmd::Media { node, op } => {
            e.u8(8);
            e.u32(*node);
            e.u8(*op as u8);
        }
        MenuCmd::Replace(t) => {
            e.u8(10);
            e.str(t);
        }
    }
}

pub(crate) fn get_order(d: &mut Dec) -> Result<MenuOrder> {
    let nav = d.u64()?;
    let cmd = match d.u8()? {
        0 => MenuCmd::Undo,
        1 => MenuCmd::Redo,
        2 => MenuCmd::Cut,
        3 => MenuCmd::Copy,
        4 => MenuCmd::Paste(d.str(MAX_BODY)?),
        9 => MenuCmd::PasteClip(Box::new(crate::transfer::Clip::get(d)?)),
        5 => MenuCmd::Delete,
        6 => MenuCmd::SelectAll,
        7 => MenuCmd::Image {
            id: d.u32()?,
            node: d.u32()?,
            pixels: d.bool()?,
        },
        8 => MenuCmd::Media {
            node: d.u32()?,
            op: match d.u8()? {
                0 => MediaOp::PlayPause,
                1 => MediaOp::Mute,
                2 => MediaOp::Loop,
                3 => MediaOp::Controls,
                4 => MediaOp::Pip,
                _ => return Err(DecodeError("comando de mídia desconhecido")),
            },
        },
        10 => MenuCmd::Replace(d.str(MAX_SPELL_WORD)?),
        _ => return Err(DecodeError("comando do menu desconhecido")),
    };
    Ok(MenuOrder { nav, cmd })
}

pub(crate) fn put_file(e: &mut Enc, f: &MenuFile) {
    e.u32(f.id);
    match &f.data {
        MenuData::Failed => e.u8(0),
        MenuData::Pixels {
            width,
            height,
            rgba,
        } => {
            e.u8(1);
            e.u32(*width);
            e.u32(*height);
            e.bytes(rgba);
        }
        MenuData::File(b) => {
            e.u8(2);
            e.bytes(b);
        }
    }
}

pub(crate) fn get_file(d: &mut Dec) -> Result<MenuFile> {
    let id = d.u32()?;
    let data = match d.u8()? {
        0 => MenuData::Failed,
        1 => {
            let (width, height) = (d.u32()?, d.u32()?);
            let n = (width as usize).checked_mul(height as usize);
            let n = n
                .filter(|n| (1..=MAX_MENU_PIXELS).contains(n))
                .ok_or(DecodeError("tamanho da imagem"))?;
            let rgba = d.bytes(n * 4)?.to_vec();
            if rgba.len() != n * 4 {
                return Err(DecodeError("pixels da imagem"));
            }
            MenuData::Pixels {
                width,
                height,
                rgba,
            }
        }
        2 => MenuData::File(d.bytes(MAX_BODY)?.to_vec()),
        _ => return Err(DecodeError("imagem do menu")),
    };
    Ok(MenuFile { id, data })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ToBrowser, ToRenderer};

    fn full() -> MenuAsk {
        MenuAsk {
            nav: 7,
            x: 12.5,
            y: 300.0,
            link: Some("https://a.test/x".into()),
            image: Some(MenuImage {
                node: 9,
                url: "https://a.test/i.png".into(),
            }),
            media: Some(MenuMedia {
                node: 11,
                video: true,
                url: String::new(),
                paused: true,
                muted: false,
                looped: true,
                controls: false,
                pip: false,
                can_pip: true,
            }),
            selection: Some("çava".into()),
            edit: Some(MenuEdit {
                undo: true,
                copy: true,
                rich: true,
                ..MenuEdit::default()
            }),
            wrong: Some(Wrong {
                word: "coraçao".into(),
                lang: "pt-BR".into(),
                own: true,
            }),
        }
    }

    #[test]
    fn everything_survives_the_trip() {
        for a in [full(), MenuAsk::default()] {
            let m = ToBrowser::Menu(Box::new(a));
            assert_eq!(ToBrowser::decode(&m.encode()[4..]).unwrap(), m);
        }
        let cmds = [
            MenuCmd::Undo,
            MenuCmd::Redo,
            MenuCmd::Cut,
            MenuCmd::Copy,
            MenuCmd::Paste("a\nb".into()),
            MenuCmd::PasteClip(Box::new(crate::transfer::Clip {
                text: "a".into(),
                html: Some("<i>a</i>".into()),
                image: None,
            })),
            MenuCmd::Delete,
            MenuCmd::SelectAll,
            MenuCmd::Replace("coração".into()),
            MenuCmd::Image {
                id: 3,
                node: 4,
                pixels: true,
            },
            MenuCmd::Media {
                node: 5,
                op: MediaOp::Controls,
            },
        ];
        for cmd in cmds {
            let m = ToRenderer::Menu(MenuOrder { nav: 2, cmd });
            assert_eq!(ToRenderer::decode(&m.encode()[4..]).unwrap(), m);
        }
        let px = MenuData::Pixels {
            width: 2,
            height: 1,
            rgba: vec![1, 2, 3, 4, 5, 6, 7, 8],
        };
        for data in [MenuData::Failed, MenuData::File(vec![1, 2]), px] {
            let m = ToBrowser::MenuFile(MenuFile { id: 1, data });
            assert_eq!(ToBrowser::decode(&m.encode()[4..]).unwrap(), m);
        }
    }

    #[test]
    fn sizes_that_do_not_match_are_refused() {
        let send = |width, height, n: usize| {
            let m = ToBrowser::MenuFile(MenuFile {
                id: 1,
                data: MenuData::Pixels {
                    width,
                    height,
                    rgba: vec![0; n],
                },
            });
            ToBrowser::decode(&m.encode()[4..])
        };
        assert!(send(2, 2, 16).is_ok());
        assert!(send(2, 2, 12).is_err());
        assert!(send(2, 2, 20).is_err());
        assert!(send(0, 2, 0).is_err());
        assert!(send(u32::MAX, u32::MAX, 4).is_err());
        let mut long = full();
        long.selection = Some("x".repeat(MAX_MENU_TEXT + 1));
        let long = ToBrowser::Menu(Box::new(long)).encode();
        assert!(ToBrowser::decode(&long[4..]).is_err());
    }
}
