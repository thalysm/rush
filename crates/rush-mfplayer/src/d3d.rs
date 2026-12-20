//! Dispositivo Direct3D 11 para o Media Engine e para a sobreposição.
//!
//! O Media Engine decodifica e apresenta pela GPU (é o que permite o
//! caminho protegido: os quadros decifrados ficam em superfícies que o
//! processo não consegue ler). Cada player cria o seu dispositivo (o
//! Chromium faz igual): uma perda de dispositivo derruba só aquele vídeo.

use windows::core::Interface;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1,
    D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Media::MediaFoundation::{IMFDXGIDeviceManager, MFCreateDXGIDeviceManager};

use crate::com::hr;

const LEVELS: [D3D_FEATURE_LEVEL; 4] = [
    D3D_FEATURE_LEVEL_11_1,
    D3D_FEATURE_LEVEL_11_0,
    D3D_FEATURE_LEVEL_10_1,
    D3D_FEATURE_LEVEL_10_0,
];

/// Dispositivo de hardware com suporte a vídeo, protegido para uso por
/// várias threads (o Media Engine o usa das suas).
pub(crate) fn create_device() -> Result<ID3D11Device, String> {
    let mut device = None;
    // SAFETY: saídas locais; sem adaptador (o padrão) nem módulo de
    // software.
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&LEVELS),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
    }
    .map_err(|e| hr("D3D11CreateDevice", e))?;
    let device = device.ok_or("D3D11CreateDevice sem dispositivo")?;
    if let Ok(mt) = device.cast::<ID3D11Multithread>() {
        // SAFETY: liga a trava interna do contexto imediato.
        unsafe {
            let _ = mt.SetMultithreadProtected(true);
        }
    }
    Ok(device)
}

/// Gerenciador DXGI que entrega o dispositivo ao Media Engine.
pub(crate) fn device_manager(device: &ID3D11Device) -> Result<IMFDXGIDeviceManager, String> {
    let mut token = 0u32;
    let mut manager = None;
    // SAFETY: saídas locais.
    unsafe { MFCreateDXGIDeviceManager(&mut token, &mut manager) }
        .map_err(|e| hr("MFCreateDXGIDeviceManager", e))?;
    let manager = manager.ok_or("MFCreateDXGIDeviceManager sem gerenciador")?;
    // SAFETY: o gerenciador guarda a sua referência do dispositivo.
    unsafe { manager.ResetDevice(device, token) }.map_err(|e| hr("ResetDevice", e))?;
    Ok(manager)
}
