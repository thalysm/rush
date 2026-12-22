//! Mensagens da captura de tela (`Ctrl+Shift+S`): o navegador congela a
//! página, pergunta qual elemento está sob o ponteiro e pede os pixels de
//! uma faixa do documento (ou dele inteiro). O renderer devolve faixas em
//! px físicos, da largura da superfície, para nenhum dos dois lados parar.

use crate::msg::MAX_SIDE;
use crate::wire::{Dec, DecodeError, Enc, Result};

/// Altura máxima de uma captura (px físicos): acima disso, corta e avisa.
pub const MAX_SHOT_HEIGHT: u32 = 32_767;
/// Total de pixels de uma captura (480 MB em RGBA).
pub const MAX_SHOT_AREA: u64 = 120_000_000;
/// Linhas por faixa.
pub const SHOT_BAND_ROWS: u32 = 512;

/// Pedido do navegador ao processo da página.
#[derive(Clone, Debug, PartialEq)]
pub enum ShotCmd {
    /// Congela a página (JS, animações e vídeo parados; rolagem continua).
    Freeze,
    /// Descongela e solta o que restar.
    Release,
    /// Elemento sob o ponto (px CSS da janela da página).
    Pick { seq: u32, x: f32, y: f32 },
    /// Faixa `[y, y + h)` do documento em px CSS; `full` captura o
    /// documento inteiro (e ignora `y` e `h`).
    Capture { id: u32, full: bool, y: f32, h: f32 },
    /// Desiste de uma captura em andamento.
    Cancel(u32),
}

/// Resposta do processo da página.
#[derive(Clone, Debug, PartialEq)]
pub enum ShotEvent {
    /// Caixa do elemento em px CSS do documento (`x, y, w, h`).
    Picked { seq: u32, rect: Option<[f32; 4]> },
    /// Começou: tamanho final em px físicos, a linha do documento em que a
    /// imagem começa e a altura que o documento teria sem o teto.
    Begin {
        id: u32,
        width: u32,
        height: u32,
        top: u32,
        wanted: u32,
    },
    /// `pixels.len() / width` linhas a partir de `y`.
    Band {
        id: u32,
        width: u32,
        y: u32,
        pixels: Vec<u32>,
    },
    /// Todas as faixas foram enviadas (`false`: a captura falhou).
    Done { id: u32, ok: bool },
}

const COORD: f32 = 1.0e8;

pub(crate) fn put_cmd(e: &mut Enc, c: &ShotCmd) {
    match c {
        ShotCmd::Freeze => e.u8(0),
        ShotCmd::Release => e.u8(1),
        ShotCmd::Pick { seq, x, y } => {
            e.u8(2);
            e.u32(*seq);
            e.f32(*x);
            e.f32(*y);
        }
        ShotCmd::Capture { id, full, y, h } => {
            e.u8(3);
            e.u32(*id);
            e.bool(*full);
            e.f32(*y);
            e.f32(*h);
        }
        ShotCmd::Cancel(id) => {
            e.u8(4);
            e.u32(*id);
        }
    }
}

pub(crate) fn get_cmd(d: &mut Dec) -> Result<ShotCmd> {
    Ok(match d.u8()? {
        0 => ShotCmd::Freeze,
        1 => ShotCmd::Release,
        2 => ShotCmd::Pick {
            seq: d.u32()?,
            x: d.f32_in(-1.0e6, 1.0e6)?,
            y: d.f32_in(-1.0e6, 1.0e6)?,
        },
        3 => ShotCmd::Capture {
            id: d.u32()?,
            full: d.bool()?,
            y: d.f32_in(0.0, COORD)?,
            h: d.f32_in(0.0, COORD)?,
        },
        4 => ShotCmd::Cancel(d.u32()?),
        _ => return Err(DecodeError("comando de captura inválido")),
    })
}

pub(crate) fn put_event(e: &mut Enc, v: &ShotEvent) {
    match v {
        ShotEvent::Picked { seq, rect } => {
            e.u8(0);
            e.u32(*seq);
            e.bool(rect.is_some());
            for x in rect.iter().flatten() {
                e.f32(*x);
            }
        }
        ShotEvent::Begin {
            id,
            width,
            height,
            top,
            wanted,
        } => {
            e.u8(1);
            for x in [id, width, height, top, wanted] {
                e.u32(*x);
            }
        }
        ShotEvent::Band {
            id,
            width,
            y,
            pixels,
        } => {
            e.u8(2);
            e.u32(*id);
            e.u32(*width);
            e.u32(*y);
            e.u32((pixels.len() / (*width).max(1) as usize) as u32);
            e.pixels_raw(pixels);
        }
        ShotEvent::Done { id, ok } => {
            e.u8(3);
            e.u32(*id);
            e.bool(*ok);
        }
    }
}

pub(crate) fn get_event(d: &mut Dec) -> Result<ShotEvent> {
    Ok(match d.u8()? {
        0 => ShotEvent::Picked {
            seq: d.u32()?,
            rect: if d.bool()? {
                Some([
                    d.f32_in(-COORD, COORD)?,
                    d.f32_in(-COORD, COORD)?,
                    d.f32_in(0.0, COORD)?,
                    d.f32_in(0.0, COORD)?,
                ])
            } else {
                None
            },
        },
        1 => {
            let id = d.u32()?;
            let (width, height, top, wanted) = (d.u32()?, d.u32()?, d.u32()?, d.u32()?);
            if width == 0
                || height == 0
                || width > MAX_SIDE
                || height > MAX_SHOT_HEIGHT
                || width as u64 * height as u64 > MAX_SHOT_AREA
            {
                return Err(DecodeError("tamanho de captura inválido"));
            }
            ShotEvent::Begin {
                id,
                width,
                height,
                top,
                wanted,
            }
        }
        2 => {
            let (id, width, y, rows) = (d.u32()?, d.u32()?, d.u32()?, d.u32()?);
            if width == 0
                || width > MAX_SIDE
                || rows == 0
                || rows > SHOT_BAND_ROWS
                || y > MAX_SHOT_HEIGHT
            {
                return Err(DecodeError("faixa de captura inválida"));
            }
            let n = width as usize * rows as usize;
            if n * 4 > d.remaining() {
                return Err(DecodeError("pixels faltando"));
            }
            ShotEvent::Band {
                id,
                width,
                y,
                pixels: d.pixels_raw(n)?,
            }
        }
        3 => ShotEvent::Done {
            id: d.u32()?,
            ok: d.bool()?,
        },
        _ => return Err(DecodeError("evento de captura inválido")),
    })
}
