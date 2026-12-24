//! Alvo de arrastar e soltar (OLE): links de outro navegador, arquivos do
//! Explorer e texto. O do `winit` só entende arquivos.

use std::cell::Cell;
use std::ffi::{c_void, OsString};
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::rc::Rc;

use windows::core::{implement, w, Ref, HRESULT};
use windows::Win32::Foundation::{HGLOBAL, HWND, POINTL, S_OK};
use windows::Win32::System::Com::{
    IDataObject, DVASPECT_CONTENT, FORMATETC, STGMEDIUM, TYMED_HGLOBAL,
};
use windows::Win32::System::Ole::{
    IDropTarget, IDropTarget_Impl, OleInitialize, RegisterDragDrop, ReleaseStgMedium,
    RevokeDragDrop, CF_HDROP, CF_UNICODETEXT, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK,
    DROPEFFECT_NONE,
};
use windows::Win32::System::SystemServices::{MK_CONTROL, MK_SHIFT, MODIFIERKEYS_FLAGS};
use windows_sys::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};

use crate::{DropEvent, DropKeys, DropReply, Dropped, Offer};

/// Nada maior que isto é um endereço ou uma busca.
const MAX_BYTES: usize = 4 << 20;
const MAX_FILES: usize = 40;

pub struct DropTarget(isize, Rc<Cell<DropReply>>);

impl DropTarget {
    pub fn new(hwnd: isize, f: Box<dyn Fn(DropEvent)>) -> Result<DropTarget, String> {
        let reply = Rc::new(Cell::new(DropReply::default()));
        let t: IDropTarget = Target {
            f,
            wanted: Cell::new(false),
            reply: reply.clone(),
        }
        .into();
        // SAFETY: a thread é a da janela (STA; chamar de novo só conta uma
        // referência) e o alvo fica vivo com o registro até `Drop`.
        unsafe {
            OleInitialize(None).map_err(|e| e.message())?;
            RegisterDragDrop(HWND(hwnd as *mut c_void), &t).map_err(|e| e.message())?;
        }
        Ok(DropTarget(hwnd, reply))
    }

    pub fn reply(&self, r: DropReply) {
        self.1.set(r);
    }
}

impl Drop for DropTarget {
    fn drop(&mut self) {
        // SAFETY: registrado em `new`; numa janela já destruída só falha.
        let _ = unsafe { RevokeDragDrop(HWND(self.0 as *mut c_void)) };
    }
}

#[implement(IDropTarget)]
struct Target {
    f: Box<dyn Fn(DropEvent)>,
    /// O que está sendo arrastado serve.
    wanted: Cell<bool>,
    /// O que a página de baixo respondeu (na mesma thread).
    reply: Rc<Cell<DropReply>>,
}

fn keys_of(k: MODIFIERKEYS_FLAGS) -> DropKeys {
    /// `MK_ALT`, que só o OLE usa.
    const ALT: u32 = 0x20;
    DropKeys {
        ctrl: k.0 & MK_CONTROL.0 != 0,
        shift: k.0 & MK_SHIFT.0 != 0,
        alt: k.0 & ALT != 0,
    }
}

impl Target_Impl {
    fn effect(&self, effect: *mut DROPEFFECT) {
        // SAFETY: o OLE passa um ponteiro válido (ou nulo, conferido).
        if let Some(e) = unsafe { effect.as_mut() } {
            // A origem diz o que permite. Nunca mover: ela apagaria o que
            // é dela.
            let order = match self.reply.get() {
                DropReply::Copy => [DROPEFFECT_COPY, DROPEFFECT_LINK],
                DropReply::Link => [DROPEFFECT_LINK, DROPEFFECT_COPY],
                DropReply::No => [DROPEFFECT_NONE; 2],
            };
            *e = order
                .into_iter()
                .find(|k| self.wanted.get() && e.contains(*k))
                .unwrap_or(DROPEFFECT_NONE);
        }
    }
}

impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(
        &self,
        data: Ref<IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        let offer = data.as_ref().and_then(offers);
        self.wanted.set(offer.is_some());
        self.reply.set(DropReply::default());
        self.effect(effect);
        if let Some(o) = offer {
            (self.f)(DropEvent::Enter(o));
            (self.f)(DropEvent::Over(pt.x, pt.y, keys_of(keys)));
        }
        Ok(())
    }

    fn DragOver(
        &self,
        keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        self.effect(effect);
        if self.wanted.get() {
            (self.f)(DropEvent::Over(pt.x, pt.y, keys_of(keys)));
        }
        Ok(())
    }

    fn DragLeave(&self) -> windows::core::Result<()> {
        if self.wanted.replace(false) {
            (self.f)(DropEvent::Leave);
        }
        Ok(())
    }

    fn Drop(
        &self,
        data: Ref<IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        self.effect(effect);
        self.wanted.set(false);
        (self.f)(match data.as_ref().and_then(read) {
            Some(d) => DropEvent::Drop(pt.x, pt.y, keys_of(keys), d),
            None => DropEvent::Leave,
        });
        Ok(())
    }
}

/// O formato que os navegadores usam para um link.
fn url_format() -> u16 {
    // SAFETY: texto constante terminado em zero.
    unsafe { RegisterClipboardFormatW(w!("UniformResourceLocatorW").as_ptr()) as u16 }
}

fn format(id: u16) -> FORMATETC {
    FORMATETC {
        cfFormat: id,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

/// O que há para soltar, sem ler o conteúdo: dos arquivos, só a extensão.
fn offers(d: &IDataObject) -> Option<Offer> {
    // SAFETY: `d` é um objeto vivo e o formato, uma estrutura local.
    let has = |f: u16| unsafe { d.QueryGetData(&format(f)) == HRESULT(S_OK.0) };
    if has(url_format()) {
        return Some(Offer::Url);
    }
    if has(CF_HDROP.0) {
        let list = bytes(d, CF_HDROP.0).map(|b| files(&b)).unwrap_or_default();
        let ext = |p: &PathBuf| {
            let e = p.extension().unwrap_or_default();
            e.to_string_lossy().to_ascii_lowercase()
        };
        return Some(Offer::Files(list.iter().map(ext).collect()));
    }
    has(CF_UNICODETEXT.0).then_some(Offer::Text)
}

/// Cópia dos bytes de um formato.
fn bytes(d: &IDataObject, id: u16) -> Option<Vec<u8>> {
    // SAFETY: o meio pedido é HGLOBAL e o tipo é conferido; o bloco só é
    // lido travado, até o tamanho que o sistema informa, e solto no fim.
    unsafe {
        let mut m: STGMEDIUM = d.GetData(&format(id)).ok()?;
        let mut out = None;
        if m.tymed == TYMED_HGLOBAL.0 as u32 {
            let h: HGLOBAL = m.u.hGlobal;
            let p = GlobalLock(h.0) as *const u8;
            if !p.is_null() {
                let n = GlobalSize(h.0).min(MAX_BYTES);
                out = Some(std::slice::from_raw_parts(p, n).to_vec());
                GlobalUnlock(h.0);
            }
        }
        ReleaseStgMedium(&mut m);
        out
    }
}

fn units(b: &[u8]) -> Vec<u16> {
    b.chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect()
}

/// Texto UTF-16 até o primeiro zero.
fn text(b: &[u8]) -> Option<String> {
    let u = units(b);
    let end = u.iter().position(|c| *c == 0).unwrap_or(u.len());
    let s = String::from_utf16_lossy(&u[..end]).trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// `DROPFILES`: o começo da lista, se é UTF-16, e os caminhos separados por
/// zero até um vazio.
fn files(b: &[u8]) -> Vec<PathBuf> {
    let word = |i: usize| {
        b.get(i..i + 4)
            .map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
    };
    let (Some(at), Some(wide)) = (word(0), word(16)) else {
        return Vec::new();
    };
    let Some(list) = b.get(at as usize..).filter(|_| wide != 0) else {
        return Vec::new();
    };
    units(list)
        .split(|c| *c == 0)
        .take_while(|p| !p.is_empty())
        .take(MAX_FILES)
        .map(|p| PathBuf::from(OsString::from_wide(p)))
        .collect()
}

fn read(d: &IDataObject) -> Option<Dropped> {
    if let Some(u) = bytes(d, url_format()).as_deref().and_then(text) {
        return Some(Dropped::Url(u));
    }
    if let Some(b) = bytes(d, CF_HDROP.0) {
        let f = files(&b);
        if !f.is_empty() {
            return Some(Dropped::Files(f));
        }
    }
    bytes(d, CF_UNICODETEXT.0)
        .as_deref()
        .and_then(text)
        .map(Dropped::Text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::{STGMEDIUM, STGMEDIUM_0};
    use windows::Win32::System::Ole::DROPEFFECT_MOVE;
    use windows::Win32::UI::Shell::SHCreateDataObject;
    use windows_sys::Win32::System::Memory::{GlobalAlloc, GMEM_MOVEABLE};

    fn put(d: &IDataObject, id: u16, b: &[u8]) {
        // SAFETY: bloco novo do tamanho de `b`, entregue ao objeto (`true`).
        unsafe {
            let h = GlobalAlloc(GMEM_MOVEABLE, b.len());
            let p = GlobalLock(h) as *mut u8;
            std::ptr::copy_nonoverlapping(b.as_ptr(), p, b.len());
            GlobalUnlock(h);
            let m = STGMEDIUM {
                tymed: TYMED_HGLOBAL.0 as u32,
                u: STGMEDIUM_0 {
                    hGlobal: HGLOBAL(h),
                },
                pUnkForRelease: std::mem::ManuallyDrop::new(None),
            };
            d.SetData(&format(id), &m, true).unwrap();
        }
    }

    fn wide(s: &str) -> Vec<u8> {
        s.encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect()
    }

    fn drag(fill: impl Fn(&IDataObject)) -> (Vec<DropEvent>, DROPEFFECT) {
        let all = DROPEFFECT_COPY | DROPEFFECT_LINK | DROPEFFECT_MOVE;
        drag_with(DropReply::Copy, all, fill)
    }

    fn drag_with(
        r: DropReply,
        may: DROPEFFECT,
        fill: impl Fn(&IDataObject),
    ) -> (Vec<DropEvent>, DROPEFFECT) {
        let log = Rc::new(std::cell::RefCell::new(Vec::new()));
        let l = log.clone();
        // SAFETY: COM iniciado na própria thread; objetos locais ao bloco.
        let eff = unsafe {
            OleInitialize(None).unwrap();
            let d: IDataObject = SHCreateDataObject(None, None, None).unwrap();
            fill(&d);
            let reply = Rc::new(Cell::new(DropReply::No));
            let t: IDropTarget = Target {
                f: Box::new(move |e| l.borrow_mut().push(e)),
                wanted: Cell::new(false),
                reply: reply.clone(),
            }
            .into();
            let keys = MK_CONTROL;
            let mut e = may;
            t.DragEnter(&d, keys, POINTL { x: 1, y: 2 }, &mut e)
                .unwrap();
            // A resposta do arrasto anterior não vale para este.
            assert_eq!(reply.get(), DropReply::Copy);
            reply.set(r);
            e = may;
            t.Drop(&d, keys, POINTL { x: 3, y: 4 }, &mut e).unwrap();
            e
        };
        let v = log.borrow().clone();
        (v, eff)
    }

    #[test]
    fn reads_links_files_and_text() {
        let k = DropKeys {
            ctrl: true,
            ..DropKeys::default()
        };
        let over = DropEvent::Over(1, 2, k);
        let (ev, eff) = drag(|d| {
            put(d, CF_UNICODETEXT.0, &wide("texto do link"));
            put(d, url_format(), &wide("https://a.test/é"));
        });
        assert_eq!(eff, DROPEFFECT_COPY);
        let want = Dropped::Url("https://a.test/é".into());
        let enter = DropEvent::Enter(Offer::Url);
        assert_eq!(ev, [enter, over, DropEvent::Drop(3, 4, k, want)]);

        let mut b = vec![0u8; 20];
        b[0] = 20;
        b[16] = 1;
        b.extend(wide(r"C:\a b\c.html"));
        b.extend(wide(r"C:\d.png"));
        b.extend([0, 0]);
        let (ev, _) = drag(|d| put(d, CF_HDROP.0, &b));
        let want = Dropped::Files(vec![r"C:\a b\c.html".into(), r"C:\d.png".into()]);
        // Antes de soltar, nem o nome nem a pasta.
        let exts = Offer::Files(vec!["html".into(), "png".into()]);
        assert_eq!(ev[0], DropEvent::Enter(exts));
        assert_eq!(ev[2], DropEvent::Drop(3, 4, k, want));

        let (ev, _) = drag(|d| put(d, CF_UNICODETEXT.0, &wide(" gatos ")));
        let want = Dropped::Text("gatos".into());
        assert_eq!(ev[2], DropEvent::Drop(3, 4, k, want));
    }

    #[test]
    fn the_answer_is_never_to_move() {
        let text = |d: &IDataObject| put(d, CF_UNICODETEXT.0, &wide("a"));
        let all = DROPEFFECT_COPY | DROPEFFECT_LINK | DROPEFFECT_MOVE;
        for (r, may, want) in [
            (DropReply::Copy, all, DROPEFFECT_COPY),
            (DropReply::Link, all, DROPEFFECT_LINK),
            (DropReply::No, all, DROPEFFECT_NONE),
            (DropReply::Copy, DROPEFFECT_LINK, DROPEFFECT_LINK),
            (DropReply::Copy, DROPEFFECT_MOVE, DROPEFFECT_NONE),
        ] {
            assert_eq!(drag_with(r, may, text).1, want, "{r:?}");
        }
    }

    #[test]
    fn refuses_what_it_cannot_open_and_broken_lists() {
        let (ev, eff) = drag(|_| {});
        assert_eq!(eff, DROPEFFECT_NONE);
        assert_eq!(ev, [DropEvent::Leave]);
        assert!(files(&[]).is_empty());
        assert!(files(&[255; 20]).is_empty());
        assert!(files(&[20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0]).is_empty());
    }
}
