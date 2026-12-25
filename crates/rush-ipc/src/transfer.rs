//! Dados que a pessoa leva de um lugar para outro: arrastar e soltar (dentro
//! da página, entre quadros e do sistema para a página) e a colagem com mais
//! do que texto.
//!
//! O navegador conduz o arrasto: a página de origem só diz o que está sendo
//! levado ([`DragOut::Begin`]), e quem está embaixo do ponteiro só conhece os
//! tipos ([`DragOver::kinds`]). O conteúdo chega uma vez, em
//! [`DragIn::Drop`], ao documento que aceitou.

use crate::msg::{
    get_mods, put_mods, Mods, PickedFile, MAX_BODY, MAX_PICKED_FILES, MAX_PICKED_FILE_BYTES,
    MAX_TEXT,
};
use crate::wire::{Dec, DecodeError, Enc, Result};

/// Itens num arrasto.
pub const MAX_DRAG_ITEMS: usize = 64;
/// Tamanho de um tipo (`text/uri-list`, `application/x-…`).
pub const MAX_DRAG_KIND: usize = 1 << 10;
/// Texto de todos os itens de um arrasto.
pub const MAX_DRAG_TEXT: usize = 8 << 20;
/// Lado da imagem que acompanha o ponteiro, em px físicos.
pub const MAX_DRAG_SIDE: u32 = 640;
/// Todos os arquivos soltos (ou escolhidos) de uma vez: cabem numa mensagem.
pub const MAX_FILES_BYTES: usize = 48 << 20;
/// O html e a imagem de uma colagem.
pub const MAX_PASTE_HTML: usize = 8 << 20;
pub const MAX_PASTE_IMAGE: usize = 32 << 20;

/// O que soltar faz com os dados (`dropEffect`), e as somas deles
/// (`effectAllowed`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Effects(pub u8);

impl Effects {
    pub const NONE: Effects = Effects(0);
    pub const COPY: Effects = Effects(1);
    pub const LINK: Effects = Effects(2);
    pub const MOVE: Effects = Effects(4);
    pub const ALL: Effects = Effects(7);
    /// `effectAllowed` que a página não mexeu (`uninitialized`): vale tudo.
    pub const UNSET: Effects = Effects(8 | 7);

    pub fn has(self, e: Effects) -> bool {
        self.0 & e.0 != 0
    }

    /// Um efeito só, permitido por `allowed`.
    pub fn within(self, allowed: Effects) -> Effects {
        match self {
            Effects::COPY | Effects::LINK | Effects::MOVE if allowed.has(self) => self,
            _ => Effects::NONE,
        }
    }

    fn get(d: &mut Dec) -> Result<Effects> {
        let v = d.u8()?;
        if v > 7 && v != Effects::UNSET.0 {
            return Err(DecodeError("efeito de arrasto"));
        }
        Ok(Effects(v))
    }

    fn get_one(d: &mut Dec) -> Result<Effects> {
        match d.u8()? {
            v @ (0 | 1 | 2 | 4) => Ok(Effects(v)),
            _ => Err(DecodeError("efeito de soltar")),
        }
    }
}

/// O que se sabe de um item antes de soltar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DragKind {
    pub file: bool,
    pub mime: String,
}

/// O ponteiro anda com alguma coisa sobre a página.
#[derive(Clone, Debug, PartialEq)]
pub struct DragOver {
    /// A resposta ([`DragOut::Verdict`]) traz o mesmo número.
    pub step: u32,
    pub x: f32,
    pub y: f32,
    pub mods: Mods,
    pub kinds: Vec<DragKind>,
    pub allowed: Effects,
    /// O arrasto começou neste documento.
    pub source: bool,
}

/// Soltou em cima de quem disse que queria.
#[derive(Clone, Debug, PartialEq)]
pub struct DragDrop {
    pub x: f32,
    pub y: f32,
    pub mods: Mods,
    pub allowed: Effects,
    pub effect: Effects,
    pub source: bool,
    /// `(tipo, texto)`.
    pub items: Vec<(String, String)>,
    pub files: Vec<PickedFile>,
}

/// Do navegador para a página, em px CSS dela.
#[derive(Clone, Debug, PartialEq)]
pub enum DragIn {
    Over(DragOver),
    /// Saiu de cima (ou desistiu).
    Leave,
    /// Para a origem: o ponteiro andou em outro documento.
    Moved {
        x: f32,
        y: f32,
        mods: Mods,
    },
    Drop(Box<DragDrop>),
    /// Para a origem: acabou.
    End {
        x: f32,
        y: f32,
        mods: Mods,
        effect: Effects,
    },
}

/// Imagem que acompanha o ponteiro: `0xAARRGGBB` pré-multiplicado, em px
/// físicos; `(dx, dy)` é o ponto dela que fica no ponteiro.
#[derive(Clone, Debug, PartialEq)]
pub struct DragImage {
    pub w: u32,
    pub h: u32,
    pub dx: i32,
    pub dy: i32,
    pub px: Vec<u32>,
}

/// Quem está embaixo do ponteiro quer o que está sendo levado?
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Ninguém respondeu: arquivos e endereços abrem no navegador.
    Unwanted,
    /// A página disse que não: soltar não faz nada.
    Refused,
    Take(Effects),
}

/// Da página para o navegador.
#[derive(Clone, Debug, PartialEq)]
pub enum DragOut {
    /// A pessoa começou a arrastar algo desta página.
    Begin {
        items: Vec<(String, String)>,
        allowed: Effects,
        image: Option<DragImage>,
    },
    Verdict {
        step: u32,
        verdict: Verdict,
    },
    /// O `drop` já rodou.
    Dropped {
        effect: Effects,
    },
}

/// Uma colagem. `text` vazio: só há os outros.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Clip {
    pub text: String,
    pub html: Option<String>,
    /// Arquivo PNG.
    pub image: Option<Vec<u8>>,
}

pub(crate) fn put_files(e: &mut Enc, files: &[PickedFile]) {
    e.len(files.len());
    for f in files {
        e.str(&f.name);
        e.str(&f.mime);
        e.bytes(&f.bytes);
        e.u64(f.last_modified);
    }
}

pub(crate) fn get_files(d: &mut Dec) -> Result<Vec<PickedFile>> {
    let n = d.count(MAX_PICKED_FILES, 20)?;
    let mut files = Vec::with_capacity(n);
    for _ in 0..n {
        files.push(PickedFile {
            name: d.str(MAX_TEXT)?,
            mime: d.str(1024)?,
            bytes: d.bytes(MAX_PICKED_FILE_BYTES)?.to_vec(),
            last_modified: d.u64()?,
        });
    }
    Ok(files)
}

fn put_items(e: &mut Enc, items: &[(String, String)]) {
    e.len(items.len());
    for (k, v) in items {
        e.str(k);
        e.str(v);
    }
}

fn get_items(d: &mut Dec) -> Result<Vec<(String, String)>> {
    let n = d.count(MAX_DRAG_ITEMS, 8)?;
    let mut left = MAX_DRAG_TEXT;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let k = d.str(MAX_DRAG_KIND)?;
        let v = d.str(left)?;
        left -= v.len();
        out.push((k, v));
    }
    Ok(out)
}

fn at(d: &mut Dec) -> Result<(f32, f32)> {
    Ok((d.f32_in(-1e6, 1e6)?, d.f32_in(-1e6, 1e6)?))
}

impl DragIn {
    pub(crate) fn put(&self, e: &mut Enc) {
        match self {
            DragIn::Over(o) => {
                e.u8(0);
                e.u32(o.step);
                e.f32(o.x);
                e.f32(o.y);
                put_mods(e, o.mods);
                e.len(o.kinds.len());
                for k in &o.kinds {
                    e.bool(k.file);
                    e.str(&k.mime);
                }
                e.u8(o.allowed.0);
                e.bool(o.source);
            }
            DragIn::Leave => e.u8(1),
            DragIn::Moved { x, y, mods } => {
                e.u8(2);
                e.f32(*x);
                e.f32(*y);
                put_mods(e, *mods);
            }
            DragIn::Drop(v) => {
                e.u8(3);
                e.f32(v.x);
                e.f32(v.y);
                put_mods(e, v.mods);
                e.u8(v.allowed.0);
                e.u8(v.effect.0);
                e.bool(v.source);
                put_items(e, &v.items);
                put_files(e, &v.files);
            }
            DragIn::End { x, y, mods, effect } => {
                e.u8(4);
                e.f32(*x);
                e.f32(*y);
                put_mods(e, *mods);
                e.u8(effect.0);
            }
        }
    }

    pub(crate) fn get(d: &mut Dec) -> Result<DragIn> {
        Ok(match d.u8()? {
            0 => {
                let step = d.u32()?;
                let (x, y) = at(d)?;
                let mods = get_mods(d)?;
                let n = d.count(MAX_DRAG_ITEMS, 5)?;
                let mut kinds = Vec::with_capacity(n);
                for _ in 0..n {
                    kinds.push(DragKind {
                        file: d.bool()?,
                        mime: d.str(MAX_DRAG_KIND)?,
                    });
                }
                DragIn::Over(DragOver {
                    step,
                    x,
                    y,
                    mods,
                    kinds,
                    allowed: Effects::get(d)?,
                    source: d.bool()?,
                })
            }
            1 => DragIn::Leave,
            2 => {
                let (x, y) = at(d)?;
                let mods = get_mods(d)?;
                DragIn::Moved { x, y, mods }
            }
            3 => {
                let (x, y) = at(d)?;
                DragIn::Drop(Box::new(DragDrop {
                    x,
                    y,
                    mods: get_mods(d)?,
                    allowed: Effects::get(d)?,
                    effect: Effects::get_one(d)?,
                    source: d.bool()?,
                    items: get_items(d)?,
                    files: get_files(d)?,
                }))
            }
            4 => {
                let (x, y) = at(d)?;
                DragIn::End {
                    x,
                    y,
                    mods: get_mods(d)?,
                    effect: Effects::get_one(d)?,
                }
            }
            _ => return Err(DecodeError("arrasto desconhecido")),
        })
    }
}

impl DragOut {
    pub(crate) fn put(&self, e: &mut Enc) {
        match self {
            DragOut::Begin {
                items,
                allowed,
                image,
            } => {
                e.u8(0);
                put_items(e, items);
                e.u8(allowed.0);
                e.bool(image.is_some());
                if let Some(i) = image {
                    e.u32(i.w);
                    e.u32(i.h);
                    e.i32(i.dx);
                    e.i32(i.dy);
                    e.pixels_raw(&i.px);
                }
            }
            DragOut::Verdict { step, verdict } => {
                e.u8(1);
                e.u32(*step);
                match verdict {
                    Verdict::Unwanted => e.u8(0),
                    Verdict::Refused => e.u8(1),
                    Verdict::Take(f) => {
                        e.u8(2);
                        e.u8(f.0);
                    }
                }
            }
            DragOut::Dropped { effect } => {
                e.u8(2);
                e.u8(effect.0);
            }
        }
    }

    pub(crate) fn get(d: &mut Dec) -> Result<DragOut> {
        Ok(match d.u8()? {
            0 => DragOut::Begin {
                items: get_items(d)?,
                allowed: Effects::get(d)?,
                image: if d.bool()? {
                    let (w, h) = (d.u32()?, d.u32()?);
                    let side = 1..=MAX_DRAG_SIDE;
                    if !side.contains(&w) || !side.contains(&h) {
                        return Err(DecodeError("tamanho da imagem de arrasto"));
                    }
                    let (dx, dy) = (d.i32()?, d.i32()?);
                    let far = MAX_DRAG_SIDE as i32 * 4;
                    if dx.unsigned_abs() > far as u32 || dy.unsigned_abs() > far as u32 {
                        return Err(DecodeError("ponto da imagem de arrasto"));
                    }
                    Some(DragImage {
                        w,
                        h,
                        dx,
                        dy,
                        px: d.pixels_raw((w * h) as usize)?,
                    })
                } else {
                    None
                },
            },
            1 => DragOut::Verdict {
                step: d.u32()?,
                verdict: match d.u8()? {
                    0 => Verdict::Unwanted,
                    1 => Verdict::Refused,
                    2 => match Effects::get_one(d)? {
                        Effects::NONE => return Err(DecodeError("aceite sem efeito")),
                        f => Verdict::Take(f),
                    },
                    _ => return Err(DecodeError("resposta do arrasto")),
                },
            },
            2 => DragOut::Dropped {
                effect: Effects::get_one(d)?,
            },
            _ => return Err(DecodeError("arrasto desconhecido")),
        })
    }
}

impl Clip {
    pub(crate) fn put(&self, e: &mut Enc) {
        e.str(&self.text);
        e.opt_str(self.html.as_deref());
        e.bool(self.image.is_some());
        if let Some(i) = &self.image {
            e.bytes(i);
        }
    }

    pub(crate) fn get(d: &mut Dec) -> Result<Clip> {
        Ok(Clip {
            text: d.str(MAX_BODY)?,
            html: d.opt_str(MAX_PASTE_HTML)?,
            image: if d.bool()? {
                Some(d.bytes(MAX_PASTE_IMAGE)?.to_vec())
            } else {
                None
            },
        })
    }

    /// O que cabe numa mensagem: a imagem e o html saem antes do texto.
    pub fn fit(mut self) -> Clip {
        if self
            .image
            .as_ref()
            .is_some_and(|i| i.len() > MAX_PASTE_IMAGE)
        {
            self.image = None;
        }
        if self.html.as_ref().is_some_and(|h| h.len() > MAX_PASTE_HTML) {
            self.html = None;
        }
        let room = MAX_BODY - (1 << 20);
        let size = |c: &Clip| {
            c.text.len()
                + c.html.as_ref().map_or(0, String::len)
                + c.image.as_ref().map_or(0, Vec::len)
        };
        if size(&self) > room {
            self.image = None;
        }
        if size(&self) > room {
            self.html = None;
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{InputEvent, ToBrowser, ToRenderer};

    fn over() -> DragOver {
        DragOver {
            step: 3,
            x: 1.5,
            y: -2.0,
            mods: Mods {
                ctrl: true,
                ..Mods::default()
            },
            kinds: vec![DragKind {
                file: true,
                mime: "image/png".into(),
            }],
            allowed: Effects::UNSET,
            source: true,
        }
    }

    #[test]
    fn everything_goes_and_comes_back() {
        let mods = Mods::default();
        let effect = Effects::MOVE;
        for d in [
            DragIn::Over(over()),
            DragIn::Leave,
            DragIn::Moved {
                x: 1.0,
                y: 2.0,
                mods,
            },
            DragIn::Drop(Box::new(DragDrop {
                x: 4.0,
                y: 5.0,
                mods,
                allowed: Effects::ALL,
                effect,
                source: false,
                items: vec![("text/plain".into(), "olá".into())],
                files: vec![PickedFile {
                    name: "a.txt".into(),
                    mime: "text/plain".into(),
                    bytes: vec![1, 2, 3],
                    last_modified: 9,
                }],
            })),
            DragIn::End {
                x: 0.0,
                y: 0.0,
                mods,
                effect,
            },
        ] {
            let m = ToRenderer::Input {
                seq: 5,
                event: InputEvent::Drag(d),
            };
            assert_eq!(ToRenderer::decode(&m.encode()[4..]).unwrap(), m);
        }
        for d in [
            DragOut::Begin {
                items: vec![("text/uri-list".into(), "https://a.test/".into())],
                allowed: Effects(3),
                image: Some(DragImage {
                    w: 2,
                    h: 1,
                    dx: -4,
                    dy: 1,
                    px: vec![0xff00_0000, 0x8010_1010],
                }),
            },
            DragOut::Verdict {
                step: 1,
                verdict: Verdict::Unwanted,
            },
            DragOut::Verdict {
                step: 2,
                verdict: Verdict::Take(Effects::LINK),
            },
            DragOut::Dropped { effect },
        ] {
            let m = ToBrowser::Drag(d);
            assert_eq!(ToBrowser::decode(&m.encode()[4..]).unwrap(), m);
        }
        let c = InputEvent::PasteClip(Box::new(Clip {
            text: "a".into(),
            html: Some("<b>a</b>".into()),
            image: Some(vec![7; 9]),
        }));
        let m = ToRenderer::Input { seq: 1, event: c };
        assert_eq!(ToRenderer::decode(&m.encode()[4..]).unwrap(), m);
    }

    fn refused(m: DragOut) {
        assert!(ToBrowser::decode(&ToBrowser::Drag(m).encode()[4..]).is_err());
    }

    #[test]
    fn hostile_drags_are_refused() {
        let begin = |items, allowed, image| DragOut::Begin {
            items,
            allowed,
            image,
        };
        let many = vec![(String::new(), String::new()); MAX_DRAG_ITEMS + 1];
        refused(begin(many, Effects::ALL, None));
        // O teto do texto vale para a soma.
        let half = "x".repeat(MAX_DRAG_TEXT / 2 + 1);
        let two = vec![("a".to_string(), half.clone()), ("b".to_string(), half)];
        refused(begin(two, Effects::ALL, None));
        refused(begin(
            vec![("x".repeat(MAX_DRAG_KIND + 1), String::new())],
            Effects::ALL,
            None,
        ));
        refused(begin(Vec::new(), Effects(9), None));
        let image = |w, h, dx, n| {
            Some(DragImage {
                w,
                h,
                dx,
                dy: 0,
                px: vec![0; n],
            })
        };
        refused(begin(Vec::new(), Effects::ALL, image(0, 1, 0, 0)));
        refused(begin(
            Vec::new(),
            Effects::ALL,
            image(MAX_DRAG_SIDE + 1, 1, 0, 641),
        ));
        refused(begin(Vec::new(), Effects::ALL, image(2, 2, 0, 3)));
        refused(begin(Vec::new(), Effects::ALL, image(1, 1, i32::MIN, 1)));
        for verdict in [
            Verdict::Take(Effects::NONE),
            Verdict::Take(Effects::ALL),
            Verdict::Take(Effects(8)),
        ] {
            refused(DragOut::Verdict { step: 0, verdict });
        }
        refused(DragOut::Dropped { effect: Effects(3) });
    }

    #[test]
    fn an_effect_must_be_allowed() {
        assert_eq!(Effects::COPY.within(Effects::UNSET), Effects::COPY);
        assert_eq!(Effects::MOVE.within(Effects(3)), Effects::NONE);
        assert_eq!(Effects::ALL.within(Effects::ALL), Effects::NONE);
    }

    #[test]
    fn a_big_paste_keeps_the_text() {
        let c = Clip {
            text: "a".into(),
            html: Some("x".repeat(MAX_PASTE_HTML + 1)),
            image: Some(vec![0; MAX_PASTE_IMAGE + 1]),
        };
        let c = c.fit();
        assert_eq!((c.text.as_str(), &c.html, &c.image), ("a", &None, &None));
    }
}
