//! Serviços de plataforma pedidos pela página (IndexedDB, Cache API,
//! Service Worker, BroadcastChannel, notificações, permissões, área de
//! transferência, tela cheia, Media Session, Wake Lock, cota).
//!
//! O renderer chama um **método** (`"idb.open"`, `"cache.put"`...) com
//! argumentos numa árvore pequena de valores ([`PVal`]) e recebe a resposta
//! (ou um erro) pelo mesmo número de pedido; o navegador também manda
//! **eventos** sem pedido (`versionchange`, mensagens de `BroadcastChannel`,
//! teclas de mídia...). A árvore é validada na chegada (profundidade,
//! quantidade de itens, UTF-8, números finitos onde importa); a semântica de
//! cada método é conferida por quem o atende, que trata argumentos de forma
//! errada como erro do pedido.
//!
//! As permissões têm mensagens próprias ([`PermissionKind`],
//! `ToBrowser::RequestPermission`/`ToRenderer::PermissionResult`): é o ponto
//! único que o navegador liga ao pedido visual.

use crate::wire::{Dec, DecodeError, Enc, Result};

/// Profundidade máxima de uma árvore de valores.
pub const MAX_PVAL_DEPTH: usize = 32;
/// Itens por lista.
pub const MAX_PVAL_ITEMS: usize = 1 << 20;
/// Nome de método ou de evento.
pub const MAX_METHOD: usize = 64;

/// Valor de argumento/resposta dos serviços de plataforma.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum PVal {
    #[default]
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Bytes(Vec<u8>),
    List(Vec<PVal>),
}

impl PVal {
    pub fn str(s: impl Into<String>) -> PVal {
        PVal::Str(s.into())
    }

    pub fn list(items: impl IntoIterator<Item = PVal>) -> PVal {
        PVal::List(items.into_iter().collect())
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            PVal::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_num(&self) -> Option<f64> {
        match self {
            PVal::Num(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            PVal::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            PVal::Bytes(b) => Some(b),
            _ => None,
        }
    }

    pub fn as_list(&self) -> Option<&[PVal]> {
        match self {
            PVal::List(l) => Some(l),
            _ => None,
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, PVal::Null)
    }

    /// Item `i` de uma lista (`Null` se não for lista ou faltar).
    pub fn at(&self, i: usize) -> &PVal {
        static NULL: PVal = PVal::Null;
        self.as_list().and_then(|l| l.get(i)).unwrap_or(&NULL)
    }

    /// Tamanho aproximado em bytes (para cotas e tetos).
    pub fn size(&self) -> usize {
        match self {
            PVal::Null | PVal::Bool(_) => 1,
            PVal::Num(_) => 8,
            PVal::Str(s) => s.len() + 4,
            PVal::Bytes(b) => b.len() + 4,
            PVal::List(l) => 4 + l.iter().map(PVal::size).sum::<usize>(),
        }
    }

    pub(crate) fn put(&self, e: &mut Enc) {
        match self {
            PVal::Null => e.u8(0),
            PVal::Bool(b) => {
                e.u8(1);
                e.bool(*b);
            }
            PVal::Num(n) => {
                e.u8(2);
                e.u64(n.to_bits());
            }
            PVal::Str(s) => {
                e.u8(3);
                e.str(s);
            }
            PVal::Bytes(b) => {
                e.u8(4);
                e.bytes(b);
            }
            PVal::List(l) => {
                e.u8(5);
                e.len(l.len());
                for v in l {
                    v.put(e);
                }
            }
        }
    }

    pub(crate) fn get(d: &mut Dec, depth: usize) -> Result<PVal> {
        if depth > MAX_PVAL_DEPTH {
            return Err(DecodeError("valor aninhado demais"));
        }
        Ok(match d.u8()? {
            0 => PVal::Null,
            1 => PVal::Bool(d.bool()?),
            2 => PVal::Num(f64::from_bits(d.u64()?)),
            3 => PVal::Str(d.str(crate::msg::MAX_BODY)?),
            4 => PVal::Bytes(d.bytes(crate::msg::MAX_BODY)?.to_vec()),
            5 => {
                let n = d.count(MAX_PVAL_ITEMS, 1)?;
                let mut out = Vec::with_capacity(n);
                for _ in 0..n {
                    out.push(PVal::get(d, depth + 1)?);
                }
                PVal::List(out)
            }
            _ => return Err(DecodeError("valor de plataforma inválido")),
        })
    }
}

impl From<bool> for PVal {
    fn from(b: bool) -> PVal {
        PVal::Bool(b)
    }
}

impl From<f64> for PVal {
    fn from(n: f64) -> PVal {
        PVal::Num(n)
    }
}

impl From<&str> for PVal {
    fn from(s: &str) -> PVal {
        PVal::Str(s.to_string())
    }
}

impl From<String> for PVal {
    fn from(s: String) -> PVal {
        PVal::Str(s)
    }
}

impl From<Vec<u8>> for PVal {
    fn from(b: Vec<u8>) -> PVal {
        PVal::Bytes(b)
    }
}

impl From<Vec<PVal>> for PVal {
    fn from(l: Vec<PVal>) -> PVal {
        PVal::List(l)
    }
}

impl<T: Into<PVal>> From<Option<T>> for PVal {
    fn from(o: Option<T>) -> PVal {
        o.map_or(PVal::Null, Into::into)
    }
}

/// Nome de método/evento: `[a-z0-9.]`, curto.
pub(crate) fn method_ok(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_METHOD
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
}

/// Recursos sujeitos a permissão (nomes da Permissions API).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PermissionKind {
    Notifications,
    Geolocation,
    Camera,
    Microphone,
    ClipboardRead,
    ClipboardWrite,
    PersistentStorage,
    ScreenWakeLock,
    Midi,
    StorageAccess,
    LocalFonts,
    WindowManagement,
    IdleDetection,
    DisplayCapture,
}

impl PermissionKind {
    pub const ALL: [PermissionKind; 14] = [
        PermissionKind::Notifications,
        PermissionKind::Geolocation,
        PermissionKind::Camera,
        PermissionKind::Microphone,
        PermissionKind::ClipboardRead,
        PermissionKind::ClipboardWrite,
        PermissionKind::PersistentStorage,
        PermissionKind::ScreenWakeLock,
        PermissionKind::Midi,
        PermissionKind::StorageAccess,
        PermissionKind::LocalFonts,
        PermissionKind::WindowManagement,
        PermissionKind::IdleDetection,
        PermissionKind::DisplayCapture,
    ];

    /// Nome da Permissions API (`"notifications"`, `"clipboard-read"`...).
    pub fn name(self) -> &'static str {
        match self {
            PermissionKind::Notifications => "notifications",
            PermissionKind::Geolocation => "geolocation",
            PermissionKind::Camera => "camera",
            PermissionKind::Microphone => "microphone",
            PermissionKind::ClipboardRead => "clipboard-read",
            PermissionKind::ClipboardWrite => "clipboard-write",
            PermissionKind::PersistentStorage => "persistent-storage",
            PermissionKind::ScreenWakeLock => "screen-wake-lock",
            PermissionKind::Midi => "midi",
            PermissionKind::StorageAccess => "storage-access",
            PermissionKind::LocalFonts => "local-fonts",
            PermissionKind::WindowManagement => "window-management",
            PermissionKind::IdleDetection => "idle-detection",
            PermissionKind::DisplayCapture => "display-capture",
        }
    }

    pub fn from_name(s: &str) -> Option<PermissionKind> {
        PermissionKind::ALL.into_iter().find(|k| k.name() == s)
    }

    fn code(self) -> u8 {
        PermissionKind::ALL
            .iter()
            .position(|&k| k == self)
            .unwrap_or(0) as u8
    }

    fn from_code(c: u8) -> Result<PermissionKind> {
        PermissionKind::ALL
            .get(c as usize)
            .copied()
            .ok_or(DecodeError("permissão desconhecida"))
    }

    pub(crate) fn put(self, e: &mut Enc) {
        e.u8(self.code());
    }

    pub(crate) fn get(d: &mut Dec) -> Result<PermissionKind> {
        PermissionKind::from_code(d.u8()?)
    }
}

/// Estado de uma permissão (`PermissionStatus.state`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PermissionState {
    Granted,
    Denied,
    Prompt,
}

impl PermissionState {
    pub fn name(self) -> &'static str {
        match self {
            PermissionState::Granted => "granted",
            PermissionState::Denied => "denied",
            PermissionState::Prompt => "prompt",
        }
    }

    pub fn from_name(s: &str) -> Option<PermissionState> {
        match s {
            "granted" => Some(PermissionState::Granted),
            "denied" => Some(PermissionState::Denied),
            "prompt" => Some(PermissionState::Prompt),
            _ => None,
        }
    }

    pub(crate) fn put(self, e: &mut Enc) {
        e.u8(match self {
            PermissionState::Granted => 0,
            PermissionState::Denied => 1,
            PermissionState::Prompt => 2,
        });
    }

    pub(crate) fn get(d: &mut Dec) -> Result<PermissionState> {
        Ok(match d.u8()? {
            0 => PermissionState::Granted,
            1 => PermissionState::Denied,
            2 => PermissionState::Prompt,
            _ => return Err(DecodeError("estado de permissão inválido")),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pval_roundtrip_and_limits() {
        let v = PVal::list([
            PVal::Null,
            true.into(),
            1.5.into(),
            "olá".into(),
            vec![0u8, 255].into(),
            PVal::list([PVal::Num(f64::NAN)]),
        ]);
        let mut e = Enc::new(0);
        v.put(&mut e);
        let buf = e.finish();
        let mut d = Dec::new(&buf[5..]);
        let back = PVal::get(&mut d, 0).unwrap();
        d.end().unwrap();
        // NaN não é igual a si mesmo: compara o resto.
        assert_eq!(back.at(3).as_str(), Some("olá"));
        assert_eq!(back.at(4).as_bytes(), Some(&[0u8, 255][..]));
        assert!(back.at(5).at(0).as_num().unwrap().is_nan());

        // Profundidade além do teto é recusada.
        let mut deep = PVal::Null;
        for _ in 0..40 {
            deep = PVal::list([deep]);
        }
        let mut e = Enc::new(0);
        deep.put(&mut e);
        let buf = e.finish();
        assert!(PVal::get(&mut Dec::new(&buf[5..]), 0).is_err());

        // Lista que diz ter mais itens do que cabe na mensagem.
        let bad = [5u8, 0xff, 0xff, 0x0f, 0x00, 0];
        assert!(PVal::get(&mut Dec::new(&bad), 0).is_err());
    }

    #[test]
    fn permission_names() {
        for k in PermissionKind::ALL {
            assert_eq!(PermissionKind::from_name(k.name()), Some(k));
        }
        assert_eq!(PermissionKind::from_name("push"), None);
        assert!(method_ok("idb.open"));
        assert!(!method_ok("Idb.Open"));
        assert!(!method_ok(""));
    }
}
