//! Utilidades de COM e do Media Foundation compartilhadas pelo CDM, pelo
//! player e pela sobreposição.
//!
//! Regras (as mesmas de `rush-codec`): o Media Foundation é iniciado uma vez
//! por processo e nunca desligado; cada thread que fala com estes objetos
//! entra no apartamento multithread (MTA). Os objetos do Media Engine, do
//! CDM e do DirectComposition são livres de thread dentro do MTA, mas aqui
//! cada um mora numa thread própria e os outros só mandam mensagens.

use std::mem::ManuallyDrop;
use std::sync::OnceLock;

use windows::core::{IUnknown, Interface, BSTR, GUID};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::MediaFoundation::{MFStartup, MFSTARTUP_FULL, MF_VERSION};
use windows::Win32::System::Com::StructuredStorage::{
    InitPropVariantFromUInt32Vector, PROPVARIANT,
};
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemAlloc, COINIT_MULTITHREADED};
use windows::Win32::System::Variant::{VT_BSTR, VT_UNKNOWN, VT_VARIANT, VT_VECTOR};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, PSCreateMemoryPropertyStore};

/// Entra no MTA nesta thread, uma vez. Se a thread já for STA (a janela do
/// `winit`), o `RPC_E_CHANGED_MODE` é ignorado: as chamadas que fazemos a
/// partir dela (só a sobreposição) funcionam em qualquer apartamento.
pub(crate) fn ensure_com() {
    thread_local! {
        static COM: () = {
            // SAFETY: CoInitializeEx sem reservado; o resultado só diz o
            // apartamento da thread. Nunca chamamos CoUninitialize: a
            // thread fica no MTA até terminar.
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        };
    }
    COM.with(|_| {});
}

/// `MFStartup` uma vez por processo (com o pacote completo: o Media Engine
/// usa a rede do sistema só para fontes por URL, que não usamos).
pub(crate) fn mf_startup() -> Result<(), String> {
    static STARTED: OnceLock<Result<(), String>> = OnceLock::new();
    ensure_com();
    STARTED
        .get_or_init(|| {
            // SAFETY: inicialização simples; o par MFShutdown não é chamado
            // de propósito (vale pelo processo inteiro, como no rush-codec).
            unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }.map_err(|e| format!("MFStartup: {e}"))
        })
        .clone()
}

/// Erro do Windows como texto curto (`0x8007000E: mensagem`).
pub(crate) fn hr(what: &str, e: windows::core::Error) -> String {
    format!("{what}: 0x{:08X} {}", e.code().0 as u32, e.message())
}

/// `PID_FIRST_USABLE` do `propkeydef.h`.
const PID_FIRST_USABLE: u32 = 2;

const fn pkey(guid: u128, pid: u32) -> PROPERTYKEY {
    PROPERTYKEY {
        fmtid: GUID::from_u128(guid),
        pid: PID_FIRST_USABLE + pid,
    }
}

// Chaves de configuração do EME (`mfmediaengine.h`); o crate `windows` não
// as traz.
pub(crate) const MF_EME_INITDATATYPES: PROPERTYKEY =
    pkey(0x497d231b_4eb9_4df0_b474_b9afeb0adf38, 1);
pub(crate) const MF_EME_DISTINCTIVEID: PROPERTYKEY =
    pkey(0x7dc9c4a5_12be_497e_8bff_9b60b2dc5845, 2);
pub(crate) const MF_EME_PERSISTEDSTATE: PROPERTYKEY =
    pkey(0x5d4df6ae_9af1_4e3d_955b_0e4bd22fedf0, 3);
pub(crate) const MF_EME_AUDIOCAPABILITIES: PROPERTYKEY =
    pkey(0x980fbb84_297d_4ea7_895f_bcf28a462881, 4);
pub(crate) const MF_EME_VIDEOCAPABILITIES: PROPERTYKEY =
    pkey(0xb172f83d_30dd_4c10_8006_ed53da4d3bdb, 5);
pub(crate) const MF_EME_SESSIONTYPES: PROPERTYKEY = pkey(0x7623384f_00f5_4376_8698_3458db030ed5, 7);
pub(crate) const MF_EME_ROBUSTNESS: PROPERTYKEY = pkey(0x9d3d2b9e_7023_4944_a8f5_ecca52a46990, 1);
pub(crate) const MF_EME_CONTENTTYPE: PROPERTYKEY = pkey(0x289fb1fc_d9c4_4cc7_b2be_972b0e9b283a, 2);
pub(crate) const MF_EME_CDM_STOREPATH: PROPERTYKEY =
    pkey(0xf795841e_99f9_44d7_afc0_d309c04c94ab, 2);

/// Um `IPropertyStore` em memória (do `propsys.dll`), preenchido aos poucos.
pub(crate) struct Props {
    pub store: IPropertyStore,
}

impl Props {
    pub fn new() -> Result<Self, String> {
        let mut ptr = std::ptr::null_mut();
        // SAFETY: pede um IPropertyStore; em sucesso `ptr` recebe uma
        // referência nossa, adotada por `from_raw`.
        unsafe { PSCreateMemoryPropertyStore(&IPropertyStore::IID, &mut ptr) }
            .map_err(|e| hr("PSCreateMemoryPropertyStore", e))?;
        // SAFETY: ponteiro não nulo de IPropertyStore com uma referência.
        let store = unsafe { IPropertyStore::from_raw(ptr) };
        Ok(Props { store })
    }

    fn set(&self, key: &PROPERTYKEY, value: &PROPVARIANT) -> Result<(), String> {
        // SAFETY: o store copia o valor (PropVariantCopy); `value` continua
        // nosso e é solto pelo Drop do PROPVARIANT.
        unsafe { self.store.SetValue(key, value) }.map_err(|e| hr("IPropertyStore::SetValue", e))
    }

    /// Texto como `VT_BSTR`.
    pub fn set_str(&self, key: &PROPERTYKEY, value: &str) -> Result<(), String> {
        self.set(key, &PROPVARIANT::from(BSTR::from(value)))
    }

    pub fn set_u32(&self, key: &PROPERTYKEY, value: u32) -> Result<(), String> {
        self.set(key, &PROPVARIANT::from(value))
    }

    /// `VT_VECTOR | VT_UI4`.
    pub fn set_u32s(&self, key: &PROPERTYKEY, values: &[u32]) -> Result<(), String> {
        // SAFETY: cria um vetor novo, copiando `values`.
        let v = unsafe { InitPropVariantFromUInt32Vector(Some(values)) }
            .map_err(|e| hr("InitPropVariantFromUInt32Vector", e))?;
        self.set(key, &v)
    }

    /// `VT_VECTOR | VT_BSTR` (a forma que o PlayReady aceita para os tipos
    /// de dado de inicialização; `VT_LPWSTR` dá `TypeError`).
    pub fn set_bstrs(&self, key: &PROPERTYKEY, values: &[&str]) -> Result<(), String> {
        let mut v = PROPVARIANT::default();
        let elems = if values.is_empty() {
            std::ptr::null_mut()
        } else {
            // SAFETY: alocação simples, conferida abaixo.
            let p =
                unsafe { CoTaskMemAlloc(std::mem::size_of::<BSTR>() * values.len()) } as *mut BSTR;
            if p.is_null() {
                return Err("CoTaskMemAlloc".to_string());
            }
            for (i, s) in values.iter().enumerate() {
                // SAFETY: cada posição é escrita uma vez, sem ler o lixo.
                unsafe { std::ptr::write(p.add(i), BSTR::from(*s)) };
            }
            p
        };
        // SAFETY: o PROPVARIANT passa a ser dono do vetor (PropVariantClear
        // solta cada BSTR e o vetor).
        unsafe {
            let inner = &mut *v.Anonymous.Anonymous;
            inner.vt = VT_VECTOR | VT_BSTR;
            inner.Anonymous.cabstr.cElems = values.len() as u32;
            inner.Anonymous.cabstr.pElems = elems;
        }
        self.set(key, &v)
    }

    /// `VT_VECTOR | VT_VARIANT`, cada elemento um `VT_UNKNOWN` com um
    /// `IPropertyStore` (as capacidades de áudio e vídeo do EME).
    pub fn set_stores(&self, key: &PROPERTYKEY, values: &[&Props]) -> Result<(), String> {
        let v = variant_vector(values.iter().map(|p| p.store.cast::<IUnknown>().ok()))?;
        self.set(key, &v)
    }
}

/// Monta um `PROPVARIANT` `VT_VECTOR | VT_VARIANT` de `VT_UNKNOWN`s. A
/// memória do vetor é do `CoTaskMemAlloc`, como o `PropVariantClear` (no
/// Drop) espera.
fn variant_vector(items: impl Iterator<Item = Option<IUnknown>>) -> Result<PROPVARIANT, String> {
    let items: Vec<Option<IUnknown>> = items.collect();
    let count = items.len() as u32;
    let mut out = PROPVARIANT::default();
    let elems = if items.is_empty() {
        std::ptr::null_mut()
    } else {
        let bytes = std::mem::size_of::<PROPVARIANT>() * items.len();
        // SAFETY: alocação simples; conferida abaixo.
        let p = unsafe { CoTaskMemAlloc(bytes) } as *mut PROPVARIANT;
        if p.is_null() {
            return Err("CoTaskMemAlloc".to_string());
        }
        for (i, unk) in items.into_iter().enumerate() {
            let mut elem = PROPVARIANT::default();
            // SAFETY: escrita nos campos da união de um PROPVARIANT novo;
            // a referência do IUnknown passa a ser do elemento.
            unsafe {
                let inner = &mut *elem.Anonymous.Anonymous;
                inner.vt = VT_UNKNOWN;
                inner.Anonymous.punkVal = ManuallyDrop::new(unk);
            }
            // SAFETY: `p` tem espaço para `len` elementos; cada posição é
            // escrita uma vez, sem ler o lixo anterior.
            unsafe { std::ptr::write(p.add(i), elem) };
        }
        p
    };
    // SAFETY: escrita dos campos do vetor; o PROPVARIANT passa a ser dono
    // do vetor e dos elementos (o Drop chama PropVariantClear).
    unsafe {
        let inner = &mut *out.Anonymous.Anonymous;
        inner.vt = VT_VECTOR | VT_VARIANT;
        inner.Anonymous.capropvar.cElems = count;
        inner.Anonymous.capropvar.pElems = elems;
    }
    Ok(out)
}

/// Copia um vetor de bytes alocado pelo COM e o libera.
///
/// # Safety
/// `ptr` deve ser nulo ou apontar `len` bytes de `CoTaskMemAlloc`.
pub(crate) unsafe fn take_com_bytes(ptr: *mut u8, len: u32) -> Vec<u8> {
    if ptr.is_null() {
        return Vec::new();
    }
    // SAFETY: garantido pelo chamador.
    let v = unsafe { std::slice::from_raw_parts(ptr, len as usize) }.to_vec();
    // SAFETY: memória do COM, liberada uma vez.
    unsafe { windows::Win32::System::Com::CoTaskMemFree(Some(ptr as *const _)) };
    v
}

/// Ponteiro COM levado para outra thread do MTA.
///
/// Os objetos que passam por aqui (media keys, sessões, a superfície do
/// swap chain) são livres de thread; só o tipo do `windows` não é `Send`.
pub(crate) struct Agile<T>(pub T);

// SAFETY: ver o comentário do tipo. Só é usado com interfaces do Media
// Foundation que declaram modelo de threads "Both"/livre e com threads que
// estão no MTA (`ensure_com`).
unsafe impl<T> Send for Agile<T> {}
