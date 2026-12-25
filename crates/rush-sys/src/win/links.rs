//! Atalhos `.lnk` e a lista de atalhos da barra de tarefas (jump list).
//! Cada chamada roda numa thread própria: o COM do shell quer STA, e a
//! thread que chama fica como estava.

use std::path::Path;

use windows::core::{Interface, GUID, HSTRING};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::Common::{IObjectArray, IObjectCollection};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::{
    DestinationList, EnumerableObjectCollection, ICustomDestinationList, IShellLinkW, ShellLink,
};

use crate::Shortcut;

const TITLE: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xf29f85e0_4ff9_1068_ab91_08002b27b3d9),
    pid: 2,
};
const APP_USER_MODEL_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
    pid: 5,
};

/// Roda `f` numa thread STA e devolve o resultado.
fn in_sta<T: Send>(f: impl FnOnce() -> windows::core::Result<T> + Send) -> Result<T, String> {
    std::thread::scope(|s| {
        s.spawn(|| {
            // Sem isto, o `CoUninitialize` daqui pode ser o último e desmonta
            // o COM em uso noutra thread (um aviso do sistema sendo montado).
            super::shell::ensure_mta();
            // SAFETY: thread nova; o par CoUninitialize fica logo abaixo.
            let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            if hr.is_err() {
                return Err(format!("CoInitializeEx: {hr}"));
            }
            let r = f().map_err(|e| e.message());
            // SAFETY: inicializado acima; `f` já soltou os objetos dela.
            unsafe { CoUninitialize() };
            r
        })
        .join()
        .unwrap_or_else(|_| Err("a thread do shell caiu".into()))
    })
}

fn link(s: &Shortcut, title: bool) -> windows::core::Result<IShellLinkW> {
    // SAFETY: COM inicializado por quem chama ([`in_sta`]); os textos vivem
    // durante cada chamada.
    unsafe {
        let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        l.SetPath(&HSTRING::from(s.exe.as_os_str()))?;
        l.SetArguments(&HSTRING::from(s.args.as_str()))?;
        l.SetDescription(&HSTRING::from(s.tip.as_str()))?;
        l.SetIconLocation(&HSTRING::from(s.exe.as_os_str()), s.icon)?;
        if let Some(d) = s.exe.parent() {
            l.SetWorkingDirectory(&HSTRING::from(d.as_os_str()))?;
        }
        let p: IPropertyStore = l.cast()?;
        if title {
            p.SetValue(&TITLE, &PROPVARIANT::from(s.name.as_str()))?;
        } else {
            p.SetValue(&APP_USER_MODEL_ID, &PROPVARIANT::from(crate::APP_ID))?;
        }
        p.Commit()?;
        Ok(l)
    }
}

pub fn create_shortcut(file: &Path, s: &Shortcut) -> Result<(), String> {
    in_sta(|| {
        let l = link(s, false)?;
        let f: IPersistFile = l.cast()?;
        // SAFETY: caminho terminado em nulo, vivo durante a chamada.
        unsafe { f.Save(&HSTRING::from(file.as_os_str()), true) }
    })
}

pub fn set_jump_list(app_id: &str, tasks: &[Shortcut]) -> Result<(), String> {
    in_sta(|| {
        // SAFETY: COM inicializado; objetos soltos ao fim do bloco.
        unsafe {
            let list: ICustomDestinationList =
                CoCreateInstance(&DestinationList, None, CLSCTX_INPROC_SERVER)?;
            list.SetAppID(&HSTRING::from(app_id))?;
            let mut slots = 0u32;
            // As que a pessoa tirou; tarefas fixas não têm como sair.
            let _removed: IObjectArray = list.BeginList(&mut slots)?;
            let all: IObjectCollection =
                CoCreateInstance(&EnumerableObjectCollection, None, CLSCTX_INPROC_SERVER)?;
            for t in tasks {
                all.AddObject(&link(t, true)?)?;
            }
            list.AddUserTasks(&all)?;
            list.CommitList()
        }
    })
}

pub fn clear_jump_list(app_id: &str) -> Result<(), String> {
    in_sta(|| {
        // SAFETY: COM inicializado; objeto solto ao fim do bloco.
        unsafe {
            let list: ICustomDestinationList =
                CoCreateInstance(&DestinationList, None, CLSCTX_INPROC_SERVER)?;
            list.DeleteList(&HSTRING::from(app_id))
        }
    })
}

/// Destino, argumentos e descrição de um `.lnk`.
#[cfg(test)]
fn read_shortcut(file: &Path) -> Result<(String, String, String), String> {
    in_sta(|| {
        // SAFETY: COM inicializado; os buffers vivem durante cada chamada.
        unsafe {
            let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            let f: IPersistFile = l.cast()?;
            f.Load(
                &HSTRING::from(file.as_os_str()),
                windows::Win32::System::Com::STGM(0),
            )?;
            let text = |b: &[u16]| {
                String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())])
            };
            let (mut p, mut a, mut d) = ([0u16; 1024], [0u16; 1024], [0u16; 1024]);
            // `GetPath` pede mais um pedaço do crate; o ícone é o mesmo exe.
            let mut icon = 0;
            l.GetIconLocation(&mut p, &mut icon)?;
            l.GetArguments(&mut a)?;
            l.GetDescription(&mut d)?;
            Ok((text(&p), text(&a), text(&d)))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(name: &str, args: &str) -> Shortcut {
        Shortcut {
            name: name.into(),
            exe: std::env::current_exe().unwrap(),
            args: args.into(),
            tip: "Dica com acentuação".into(),
            icon: 0,
        }
    }

    #[test]
    fn shortcut_points_to_the_program() {
        let dir = std::env::temp_dir().join(format!("rush-lnk-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("Rush – teste.lnk");
        create_shortcut(&f, &sample("Rush", "--private")).unwrap();
        let (exe, args, tip) = read_shortcut(&f).unwrap();
        assert!(
            exe.eq_ignore_ascii_case(&std::env::current_exe().unwrap().display().to_string()),
            "{exe}"
        );
        // O destino vai em texto dentro do arquivo.
        let raw = std::fs::read(&f).unwrap();
        let name = std::env::current_exe().unwrap();
        let name: Vec<u8> = name
            .file_name()
            .unwrap()
            .to_string_lossy()
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert!(raw.windows(name.len()).any(|w| w == name));
        assert_eq!(
            (args.as_str(), tip.as_str()),
            ("--private", "Dica com acentuação")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Com um identificador só do teste, apagado em seguida: a lista do
    /// Rush de verdade não muda.
    #[test]
    fn jump_list_is_accepted_by_the_shell() {
        let id = format!("Rush.Teste.{}", std::process::id());
        let r = set_jump_list(
            &id,
            &[
                sample("Nova janela", "--new-window"),
                sample("Privada", "--private"),
            ],
        );
        let c = clear_jump_list(&id);
        r.unwrap();
        c.unwrap();
    }
}
