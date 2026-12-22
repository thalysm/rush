//! Sobreposição do vídeo protegido por DirectComposition.
//!
//! A janela do Rush é pintada por CPU (`softbuffer`, GDI). O vídeo
//! protegido não pode passar por ela: o Media Engine apresenta num swap
//! chain que só o compositor do sistema (DWM) lê. Aqui fica a árvore do
//! DirectComposition presa à janela, por cima do conteúdo GDI
//! (`CreateTargetForHwnd(topmost = true)`):
//!
//! ```text
//! raiz
//! ├── vídeo 1: recorte (clip) ─ visual do swap chain (deslocado)
//! │                           └ cobertura: o que a página pinta por cima
//! └── vídeo 2 ...
//! ```
//!
//! A "cobertura" é a camada que o renderer já manda para os vídeos
//! compostos pela janela (`VideoLayer::overlay`: controles, legendas,
//! pixels pré-multiplicados): sem ela, os controles da página sumiriam
//! debaixo do vídeo. Ela é copiada para uma superfície do DirectComposition
//! só quando muda.
//!
//! Custo zero sem vídeo protegido: o host é criado na primeira vez que a
//! janela precisa dele. Use tudo da thread da janela.

use std::collections::HashMap;

use windows::core::Interface;
use windows::Win32::Foundation::{HANDLE, HWND, POINT};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_BOX,
};
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;

use crate::com::{ensure_com, hr};
use crate::player::SurfaceHandle;

/// Posição de um vídeo na janela, em pixels físicos da área cliente.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    /// Caixa do conteúdo do vídeo (onde o swap chain é apresentado; pode
    /// passar do recorte).
    pub dest: [f32; 4],
    /// Parte visível (recorte da página, rolagem, cartão).
    pub clip: [f32; 4],
    pub visible: bool,
}

/// Identificador de um vídeo no host.
pub type OverlayId = u64;

struct Item {
    clip_visual: IDCompositionVisual,
    clip: IDCompositionRectangleClip,
    video: IDCompositionVisual,
    cover_visual: IDCompositionVisual,
    /// Superfície em uso e o conteúdo do DirectComposition feito dela.
    surface: Option<(SurfaceHandle, windows::core::IUnknown)>,
    /// Superfície da cobertura e o tamanho dela.
    cover: Option<(IDCompositionSurface, u32, u32)>,
    placement: Option<Placement>,
    attached: bool,
}

/// A árvore do DirectComposition de uma janela.
pub struct OverlayHost {
    device: IDCompositionDevice,
    _target: IDCompositionTarget,
    root: IDCompositionVisual,
    d3d: ID3D11Device,
    context: ID3D11DeviceContext,
    items: HashMap<OverlayId, Item>,
    dirty: bool,
}

impl OverlayHost {
    /// Prende uma árvore nova à janela `hwnd` (o `HWND` como inteiro).
    pub fn new(hwnd: isize) -> Result<OverlayHost, String> {
        ensure_com();
        let d3d = crate::d3d::create_device()?;
        let dxgi: IDXGIDevice = d3d.cast().map_err(|e| hr("IDXGIDevice", e))?;
        // SAFETY: criação do dispositivo de composição sobre o D3D vivo.
        let device: IDCompositionDevice = unsafe { DCompositionCreateDevice(&dxgi) }
            .map_err(|e| hr("DCompositionCreateDevice", e))?;
        // SAFETY: o HWND é da janela do chamador, viva enquanto o host
        // existir (o host morre com a janela).
        let target = unsafe { device.CreateTargetForHwnd(HWND(hwnd as *mut _), true) }
            .map_err(|e| hr("CreateTargetForHwnd", e))?;
        // SAFETY: criação e ligação de objetos vivos.
        let root = unsafe {
            let root = device.CreateVisual().map_err(|e| hr("CreateVisual", e))?;
            target.SetRoot(&root).map_err(|e| hr("SetRoot", e))?;
            device.Commit().map_err(|e| hr("Commit", e))?;
            root
        };
        // SAFETY: consulta sobre o dispositivo vivo.
        let context =
            unsafe { d3d.GetImmediateContext() }.map_err(|e| hr("GetImmediateContext", e))?;
        Ok(OverlayHost {
            device,
            _target: target,
            root,
            d3d,
            context,
            items: HashMap::new(),
            dirty: false,
        })
    }

    fn item(&mut self, id: OverlayId) -> Result<&mut Item, String> {
        if !self.items.contains_key(&id) {
            // SAFETY: criação de visuais sobre o dispositivo vivo.
            let item = unsafe {
                let clip_visual = self
                    .device
                    .CreateVisual()
                    .map_err(|e| hr("CreateVisual", e))?;
                let video = self
                    .device
                    .CreateVisual()
                    .map_err(|e| hr("CreateVisual", e))?;
                let cover_visual = self
                    .device
                    .CreateVisual()
                    .map_err(|e| hr("CreateVisual", e))?;
                let clip = self
                    .device
                    .CreateRectangleClip()
                    .map_err(|e| hr("CreateRectangleClip", e))?;
                clip_visual.SetClip(&clip).map_err(|e| hr("SetClip", e))?;
                clip_visual
                    .AddVisual(&video, false, None)
                    .map_err(|e| hr("AddVisual", e))?;
                clip_visual
                    .AddVisual(&cover_visual, true, &video)
                    .map_err(|e| hr("AddVisual", e))?;
                Item {
                    clip_visual,
                    clip,
                    video,
                    cover_visual,
                    surface: None,
                    cover: None,
                    placement: None,
                    attached: false,
                }
            };
            self.items.insert(id, item);
        }
        Ok(self.items.get_mut(&id).expect("acabou de entrar"))
    }

    /// Liga (ou troca) a superfície do swap chain de um vídeo.
    pub fn set_surface(&mut self, id: OverlayId, surface: &SurfaceHandle) -> Result<(), String> {
        let device = self.device.clone();
        let item = self.item(id)?;
        if item.surface.as_ref().is_some_and(|(s, _)| s.same(surface)) {
            return Ok(());
        }
        // SAFETY: o handle é válido enquanto `surface` viver; guardamos o
        // clone junto do conteúdo criado dele.
        let content = unsafe { device.CreateSurfaceFromHandle(HANDLE(surface.raw() as *mut _)) }
            .map_err(|e| hr("CreateSurfaceFromHandle", e))?;
        // SAFETY: troca do conteúdo de um visual vivo.
        unsafe { item.video.SetContent(&content) }.map_err(|e| hr("SetContent", e))?;
        item.surface = Some((surface.clone(), content));
        self.dirty = true;
        Ok(())
    }

    /// Posiciona um vídeo. Só marca mudança se algo mudou de fato.
    pub fn place(&mut self, id: OverlayId, p: Placement) -> Result<(), String> {
        let root = self.root.clone();
        let item = self.item(id)?;
        if item.placement == Some(p) {
            return Ok(());
        }
        let show = p.visible && p.clip[2] > 0.0 && p.clip[3] > 0.0;
        // SAFETY: propriedades de objetos vivos.
        unsafe {
            if show && !item.attached {
                root.AddVisual(&item.clip_visual, true, None)
                    .map_err(|e| hr("AddVisual", e))?;
                item.attached = true;
            } else if !show && item.attached {
                root.RemoveVisual(&item.clip_visual)
                    .map_err(|e| hr("RemoveVisual", e))?;
                item.attached = false;
            }
            if show {
                let [cx, cy, cw, ch] = p.clip;
                item.clip.SetLeft2(cx).map_err(|e| hr("clip", e))?;
                item.clip.SetTop2(cy).map_err(|e| hr("clip", e))?;
                item.clip.SetRight2(cx + cw).map_err(|e| hr("clip", e))?;
                item.clip.SetBottom2(cy + ch).map_err(|e| hr("clip", e))?;
                // O motor apresenta no tamanho de `dest` (ver
                // `PlayerControl::set_output_size`): aqui só desloca, em
                // pixels inteiros para não borrar.
                item.video
                    .SetOffsetX2(p.dest[0].round())
                    .map_err(|e| hr("SetOffsetX", e))?;
                item.video
                    .SetOffsetY2(p.dest[1].round())
                    .map_err(|e| hr("SetOffsetY", e))?;
                item.cover_visual
                    .SetOffsetX2(cx.round())
                    .map_err(|e| hr("SetOffsetX", e))?;
                item.cover_visual
                    .SetOffsetY2(cy.round())
                    .map_err(|e| hr("SetOffsetY", e))?;
            }
        }
        item.placement = Some(p);
        self.dirty = true;
        Ok(())
    }

    /// O que a página pinta por cima do vídeo: `w * h` pixels
    /// pré-multiplicados `0xAARRGGBB`, do tamanho do recorte. `None`: sem
    /// cobertura.
    pub fn set_cover(
        &mut self,
        id: OverlayId,
        cover: Option<(&[u32], u32, u32)>,
    ) -> Result<(), String> {
        let device = self.device.clone();
        let context = self.context.clone();
        let item = self.item(id)?;
        let Some((px, w, h)) =
            cover.filter(|(px, w, h)| *w > 0 && *h > 0 && px.len() >= (*w * *h) as usize)
        else {
            if item.cover.take().is_some() {
                // SAFETY: tira o conteúdo de um visual vivo.
                unsafe { item.cover_visual.SetContent(None) }.map_err(|e| hr("SetContent", e))?;
                self.dirty = true;
            }
            return Ok(());
        };
        if !item
            .cover
            .as_ref()
            .is_some_and(|(_, cw, ch)| (*cw, *ch) == (w, h))
        {
            // SAFETY: superfície nova no dispositivo vivo.
            let s = unsafe {
                device.CreateSurface(
                    w,
                    h,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    DXGI_ALPHA_MODE_PREMULTIPLIED,
                )
            }
            .map_err(|e| hr("CreateSurface", e))?;
            // SAFETY: troca do conteúdo de um visual vivo.
            unsafe { item.cover_visual.SetContent(&s) }.map_err(|e| hr("SetContent", e))?;
            item.cover = Some((s, w, h));
        }
        let (surface, _, _) = item.cover.as_ref().expect("criada acima");
        let mut offset = POINT::default();
        // SAFETY: BeginDraw/EndDraw em par; a cópia escreve só o retângulo
        // `w x h` a partir do deslocamento que o sistema devolveu, dentro
        // da textura dele; `px` tem `w * h` pixels.
        unsafe {
            let tex: ID3D11Texture2D = surface
                .BeginDraw(None, &mut offset)
                .map_err(|e| hr("BeginDraw", e))?;
            let bx = D3D11_BOX {
                left: offset.x as u32,
                top: offset.y as u32,
                front: 0,
                right: offset.x as u32 + w,
                bottom: offset.y as u32 + h,
                back: 1,
            };
            context.UpdateSubresource(&tex, 0, Some(&bx), px.as_ptr() as *const _, w * 4, 0);
            surface.EndDraw().map_err(|e| hr("EndDraw", e))?;
        }
        self.dirty = true;
        Ok(())
    }

    /// Esconde um vídeo (aba em segundo plano) sem soltar a superfície.
    pub fn hide(&mut self, id: OverlayId) -> Result<(), String> {
        if let Some(p) = self.items.get(&id).and_then(|i| i.placement) {
            if p.visible {
                return self.place(
                    id,
                    Placement {
                        visible: false,
                        ..p
                    },
                );
            }
        }
        Ok(())
    }

    /// Esconde todos (troca de aba, janela minimizada).
    pub fn hide_all(&mut self) -> Result<(), String> {
        let ids: Vec<OverlayId> = self.items.keys().copied().collect();
        for id in ids {
            self.hide(id)?;
        }
        Ok(())
    }

    /// Solta um vídeo (player encerrado).
    pub fn remove(&mut self, id: OverlayId) {
        if let Some(item) = self.items.remove(&id) {
            if item.attached {
                // SAFETY: tira da árvore um visual vivo.
                let _ = unsafe { self.root.RemoveVisual(&item.clip_visual) };
            }
            self.dirty = true;
        }
    }

    /// Vídeos registrados.
    pub fn ids(&self) -> Vec<OverlayId> {
        self.items.keys().copied().collect()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Manda as mudanças ao compositor (uma vez por quadro da janela, se
    /// houve mudança).
    pub fn commit(&mut self) -> Result<(), String> {
        if !self.dirty {
            return Ok(());
        }
        self.dirty = false;
        // SAFETY: commit do dispositivo vivo.
        unsafe { self.device.Commit() }.map_err(|e| hr("Commit", e))
    }

    /// Dispositivo D3D da cobertura (diagnóstico).
    pub fn d3d_device_alive(&self) -> bool {
        // SAFETY: consulta sem efeitos.
        unsafe { self.d3d.GetDeviceRemovedReason() }.is_ok()
    }
}
