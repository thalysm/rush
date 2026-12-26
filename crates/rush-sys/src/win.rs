//! Windows: processo de página com token restrito, integridade baixa, Job
//! Object, mitigações e lista branca de handles herdados; seções de memória.

use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read, Write};
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;
use std::time::Duration;

use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{
    DuplicateHandle, SetHandleInformation, GENERIC_ALL, HANDLE, HANDLE_FLAG_INHERIT,
    INVALID_HANDLE_VALUE, STILL_ACTIVE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::{
    AddAccessAllowedAce, AddMandatoryAce, CreateRestrictedToken, CreateWellKnownSid, GetLengthSid,
    GetTokenInformation, InitializeAcl, InitializeSecurityDescriptor, SetSecurityDescriptorDacl,
    SetSecurityDescriptorSacl, SetTokenInformation, TokenDefaultDacl, TokenGroups,
    TokenIntegrityLevel, TokenUser, WinBuiltinAdministratorsSid, WinBuiltinUsersSid,
    WinLocalSystemSid, WinLowLabelSid, WinRestrictedCodeSid, WinWorldSid, ACCESS_ALLOWED_ACE, ACL,
    ACL_REVISION, DISABLE_MAX_PRIVILEGE, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
    SECURITY_DESCRIPTOR, SECURITY_MAX_SID_SIZE, SID_AND_ATTRIBUTES, SYSTEM_MANDATORY_LABEL_ACE,
    TOKEN_ADJUST_DEFAULT, TOKEN_ASSIGN_PRIMARY, TOKEN_DEFAULT_DACL, TOKEN_DUPLICATE, TOKEN_GROUPS,
    TOKEN_INFORMATION_CLASS, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TOKEN_USER, WELL_KNOWN_SID_TYPE,
};
use windows_sys::Win32::System::Console::{
    GetStdHandle, SetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};
use windows_sys::Win32::System::Diagnostics::Debug::{
    RaiseException, SetErrorMode, SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX,
    SEM_NOOPENFILEERRORBOX,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicUIRestrictions,
    JobObjectExtendedLimitInformation, SetInformationJobObject, JOBOBJECT_BASIC_UI_RESTRICTIONS,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
    JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOB_OBJECT_LIMIT_PROCESS_MEMORY, JOB_OBJECT_UILIMIT_DESKTOP,
    JOB_OBJECT_UILIMIT_DISPLAYSETTINGS, JOB_OBJECT_UILIMIT_EXITWINDOWS,
    JOB_OBJECT_UILIMIT_GLOBALATOMS, JOB_OBJECT_UILIMIT_HANDLES, JOB_OBJECT_UILIMIT_READCLIPBOARD,
    JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS, JOB_OBJECT_UILIMIT_WRITECLIPBOARD,
};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, GetProcessHeap, HeapCompact, MapViewOfFile, UnmapViewOfFile, FILE_MAP_READ,
    FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::ProcessStatus::{
    K32EmptyWorkingSet, K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::StationsAndDesktops::{
    CloseDesktop, CloseWindowStation, CreateDesktopW, CreateWindowStationW,
    GetProcessWindowStation, GetUserObjectInformationW, SetProcessWindowStation, HDESK, HWINSTA,
    UOI_NAME,
};
use windows_sys::Win32::System::SystemInformation::{
    GetSystemDirectoryW, GlobalMemoryStatusEx, MEMORYSTATUSEX,
};
use windows_sys::Win32::System::SystemServices::{
    MAXIMUM_ALLOWED, SECURITY_DESCRIPTOR_REVISION, SE_GROUP_INTEGRITY, SE_GROUP_LOGON_ID,
    SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessAsUserW, CreateProcessW, DeleteProcThreadAttributeList, GetCurrentProcess,
    GetExitCodeProcess, GetProcessTimes, InitializeProcThreadAttributeList, OpenProcessToken,
    ResumeThread, SetPriorityClass, TerminateProcess, UpdateProcThreadAttribute,
    WaitForSingleObject, ABOVE_NORMAL_PRIORITY_CLASS, CREATE_SUSPENDED,
    EXTENDED_STARTUPINFO_PRESENT, NORMAL_PRIORITY_CLASS, PROCESS_INFORMATION,
    PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
    PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY, STARTF_USESTDHANDLES, STARTUPINFOEXW,
};

use crate::{ChildIo, Memory, Sandbox, SpawnOptions};

/// Tela acesa, toasts e controles de mídia do sistema (WinRT).
mod drop;
mod frame;
mod links;
mod registry;
mod session_end;
pub(crate) mod shell;
mod spell;
pub mod verify;
pub use drop::DropTarget;
pub use frame::{clear_frame, set_frame};
pub use links::{clear_jump_list, create_shortcut, set_jump_list};
pub use registry::{associations_changed, open_default_apps, user_registry};
pub use session_end::on_session_end;
pub use shell::{
    keep_display_on, message_box, post_key, process_alive, register_app_identity,
    set_process_app_id, toast_close, toast_show, window_from_point, MediaControls,
};
pub use spell::Speller;

/// EXCEPTION_NONCONTINUABLE.
const EXCEPTION_NONCONTINUABLE: u32 = 1;

// Mitigações de processo (winbase.h), pedidas na criação do renderer.
const DEP_ENABLE: u64 = 0x01;
const HEAP_TERMINATE: u64 = 1 << 12;
const BOTTOM_UP_ASLR: u64 = 1 << 16;
const HIGH_ENTROPY_ASLR: u64 = 1 << 20;
const STRICT_HANDLE_CHECKS: u64 = 1 << 24;
const EXTENSION_POINT_DISABLE: u64 = 1 << 32;
/// Sem código gerado em tempo de execução: o motor JS é um interpretador.
const PROHIBIT_DYNAMIC_CODE: u64 = 1 << 36;
/// Só DLLs assinadas pela Microsoft (o executável em si não conta).
const BLOCK_NON_MICROSOFT_BINARIES: u64 = 1 << 44;
/// GDI não carrega fontes fora da pasta do sistema (o Rush nem usa GDI).
const FONT_DISABLE: u64 = 1 << 48;
const IMAGE_LOAD_NO_REMOTE: u64 = 1 << 52;
const IMAGE_LOAD_NO_LOW_LABEL: u64 = 1 << 56;

const MITIGATIONS: u64 = DEP_ENABLE
    | HEAP_TERMINATE
    | BOTTOM_UP_ASLR
    | HIGH_ENTROPY_ASLR
    | STRICT_HANDLE_CHECKS
    | EXTENSION_POINT_DISABLE
    | PROHIBIT_DYNAMIC_CODE
    | BLOCK_NON_MICROSOFT_BINARIES
    | FONT_DISABLE
    | IMAGE_LOAD_NO_REMOTE
    | IMAGE_LOAD_NO_LOW_LABEL;

/// Conjunto menor, para versões do Windows que recusam alguma das acima.
const MITIGATIONS_BASIC: u64 =
    DEP_ENABLE | HEAP_TERMINATE | BOTTOM_UP_ASLR | HIGH_ENTROPY_ASLR | EXTENSION_POINT_DISABLE;

const CHILD_PROCESS_RESTRICTED: u32 = 0x01;

fn check(ok: BOOL, what: &str) -> io::Result<()> {
    if ok == 0 {
        let e = io::Error::last_os_error();
        Err(io::Error::new(e.kind(), format!("{what}: {e}")))
    } else {
        Ok(())
    }
}

fn owned(h: HANDLE) -> OwnedHandle {
    // SAFETY: `h` acabou de ser criado por nós e não tem outro dono.
    unsafe { OwnedHandle::from_raw_handle(h as RawHandle) }
}

fn raw(h: &OwnedHandle) -> HANDLE {
    h.as_raw_handle() as HANDLE
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}

/// Aspas de linha de comando do Windows (as regras do `CommandLineToArgvW`).
fn quote(arg: &str, out: &mut String) {
    if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '\x0b', '"']) {
        out.push_str(arg);
        return;
    }
    out.push('"');
    let mut slashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => slashes += 1,
            '"' => {
                out.extend(std::iter::repeat('\\').take(slashes * 2 + 1));
                out.push('"');
                slashes = 0;
            }
            _ => {
                out.extend(std::iter::repeat('\\').take(slashes));
                out.push(c);
                slashes = 0;
            }
        }
    }
    out.extend(std::iter::repeat('\\').take(slashes * 2));
    out.push('"');
}

// ------------------------------------------------------------------ SIDs

fn well_known(kind: WELL_KNOWN_SID_TYPE) -> io::Result<Vec<u8>> {
    let mut buf = vec![0u8; SECURITY_MAX_SID_SIZE as usize];
    let mut n = buf.len() as u32;
    // SAFETY: o buffer tem `n` bytes.
    check(
        unsafe { CreateWellKnownSid(kind, null_mut(), buf.as_mut_ptr() as PSID, &mut n) },
        "CreateWellKnownSid",
    )?;
    buf.truncate(n as usize);
    Ok(buf)
}

fn sid_ptr(s: &[u8]) -> PSID {
    s.as_ptr() as PSID
}

/// Copia um SID apontado pelo sistema.
///
/// # Safety
/// `p` aponta para um SID válido.
unsafe fn copy_sid(p: PSID) -> Vec<u8> {
    let n = GetLengthSid(p) as usize;
    std::slice::from_raw_parts(p as *const u8, n).to_vec()
}

/// `GetTokenInformation` num buffer alinhado.
fn token_info(tok: HANDLE, class: TOKEN_INFORMATION_CLASS) -> io::Result<Vec<u64>> {
    let mut n = 0u32;
    // SAFETY: primeira chamada só mede.
    unsafe { GetTokenInformation(tok, class, null_mut(), 0, &mut n) };
    if n == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut buf = vec![0u64; (n as usize).div_ceil(8)];
    // SAFETY: o buffer tem ao menos `n` bytes.
    check(
        unsafe { GetTokenInformation(tok, class, buf.as_mut_ptr().cast(), n, &mut n) },
        "GetTokenInformation",
    )?;
    Ok(buf)
}

/// Extrai `(user_sid, logon_sid)` do token informado.
fn token_user_and_logon(tok: HANDLE) -> io::Result<(Vec<u8>, Option<Vec<u8>>)> {
    let user = {
        let b = token_info(tok, TokenUser)?;
        // SAFETY: o buffer contém um TOKEN_USER.
        unsafe { copy_sid((*(b.as_ptr() as *const TOKEN_USER)).User.Sid) }
    };
    let logon = {
        let b = token_info(tok, TokenGroups)?;
        // SAFETY: o buffer contém um TOKEN_GROUPS com `GroupCount` grupos.
        unsafe {
            let g = &*(b.as_ptr() as *const TOKEN_GROUPS);
            let groups = std::slice::from_raw_parts(g.Groups.as_ptr(), g.GroupCount as usize);
            groups
                .iter()
                .find(|s| s.Attributes & SE_GROUP_LOGON_ID as u32 == SE_GROUP_LOGON_ID as u32)
                .map(|s| copy_sid(s.Sid))
        }
    };
    Ok((user, logon))
}

/// Constrói uma DACL permitindo `GENERIC_ALL` para cada SID em `aces`.
fn build_dacl(aces: &[&[u8]]) -> io::Result<Vec<u64>> {
    let mut size = size_of::<ACL>() as u32;
    for s in aces {
        size += (size_of::<ACCESS_ALLOWED_ACE>() - 4 + s.len()) as u32;
    }
    let mut acl = vec![0u64; (size as usize).div_ceil(8)];
    let acl_ptr = acl.as_mut_ptr() as *mut ACL;
    // SAFETY: `acl` tem `size` bytes, alinhado.
    check(
        unsafe { InitializeAcl(acl_ptr, size, ACL_REVISION) },
        "InitializeAcl",
    )?;
    for s in aces {
        // SAFETY: SIDs válidos, ACL com espaço reservado.
        check(
            unsafe { AddAccessAllowedAce(acl_ptr, ACL_REVISION, GENERIC_ALL, sid_ptr(s)) },
            "AddAccessAllowedAce",
        )?;
    }
    Ok(acl)
}

/// Token do renderer: restrito e com integridade baixa.
///
/// - privilégios: todos removidos (fica só `SeChangeNotifyPrivilege`);
/// - Administradores: só para negar;
/// - SIDs restritivos: Usuários, Todos, RESTRICTED e o SID da sessão. Cada
///   acesso precisa passar também por essa lista, então o perfil do
///   usuário (que só libera o próprio usuário) fica fora de alcance, mas
///   DLLs e fontes do sistema (liberadas a Usuários) continuam legíveis;
/// - integridade baixa: não escreve em quase nada (regra "no write up");
/// - DACL padrão que libera os objetos do próprio processo para RESTRICTED.
fn restricted_token() -> io::Result<OwnedHandle> {
    let mut tok: HANDLE = null_mut();
    // SAFETY: chamadas Win32 com ponteiros válidos.
    check(
        unsafe {
            OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT,
                &mut tok,
            )
        },
        "OpenProcessToken",
    )?;
    let tok = owned(tok);

    let (user, logon) = token_user_and_logon(raw(&tok))?;
    let admins = well_known(WinBuiltinAdministratorsSid)?;
    let users = well_known(WinBuiltinUsersSid)?;
    let everyone = well_known(WinWorldSid)?;
    let restricted = well_known(WinRestrictedCodeSid)?;
    let system = well_known(WinLocalSystemSid)?;
    let low = well_known(WinLowLabelSid)?;

    let disable = [SID_AND_ATTRIBUTES {
        Sid: sid_ptr(&admins),
        Attributes: 0,
    }];
    let mut restrict: Vec<SID_AND_ATTRIBUTES> = [&users, &everyone, &restricted]
        .iter()
        .map(|s| SID_AND_ATTRIBUTES {
            Sid: sid_ptr(s),
            Attributes: 0,
        })
        .collect();
    if let Some(l) = &logon {
        restrict.push(SID_AND_ATTRIBUTES {
            Sid: sid_ptr(l),
            Attributes: 0,
        });
    }
    let mut new_tok: HANDLE = null_mut();
    // SAFETY: as listas vivem até o fim da chamada.
    check(
        unsafe {
            CreateRestrictedToken(
                raw(&tok),
                DISABLE_MAX_PRIVILEGE,
                disable.len() as u32,
                disable.as_ptr(),
                0,
                null(),
                restrict.len() as u32,
                restrict.as_ptr(),
                &mut new_tok,
            )
        },
        "CreateRestrictedToken",
    )?;
    let new_tok = owned(new_tok);

    // DACL padrão: objetos criados pelo processo (threads, eventos) ficam
    // acessíveis a ele mesmo apesar dos SIDs restritivos.
    let mut aces: Vec<&[u8]> = vec![&user, &restricted, &system];
    if let Some(l) = &logon {
        aces.push(l);
    }
    let mut acl = build_dacl(&aces)?;
    let dacl = TOKEN_DEFAULT_DACL {
        DefaultDacl: acl.as_mut_ptr() as *mut ACL,
    };
    // SAFETY: estruturas válidas durante a chamada.
    check(
        unsafe {
            SetTokenInformation(
                raw(&new_tok),
                TokenDefaultDacl,
                &dacl as *const _ as *const _,
                size_of::<TOKEN_DEFAULT_DACL>() as u32,
            )
        },
        "SetTokenInformation(DACL)",
    )?;

    let label = TOKEN_MANDATORY_LABEL {
        Label: SID_AND_ATTRIBUTES {
            Sid: sid_ptr(&low),
            Attributes: SE_GROUP_INTEGRITY as u32,
        },
    };
    // SAFETY: idem.
    check(
        unsafe {
            SetTokenInformation(
                raw(&new_tok),
                TokenIntegrityLevel,
                &label as *const _ as *const _,
                (size_of::<TOKEN_MANDATORY_LABEL>() + low.len()) as u32,
            )
        },
        "SetTokenInformation(integridade)",
    )?;
    Ok(new_tok)
}

/// WindowStation + Desktop isolados (sem interface visível) com integridade
/// baixa e acesso para o token restrito. Sem isso, `user32.dll` falha na
/// inicialização (`0xc0000142`) quando o navegador roda na área de trabalho
/// interativa (`WinSta0\Default`, integridade média).
struct SandboxDesktop {
    _ws: HWINSTA,
    _dt: HDESK,
    name_w: Vec<u16>,
}

// SAFETY: `HWINSTA`/`HDESK` ficam abertos pelo tempo de vida do processo do
// navegador; `name_w` é somente leitura depois de criado.
unsafe impl Send for SandboxDesktop {}
// SAFETY: idem.
unsafe impl Sync for SandboxDesktop {}

fn user_obj_name(h: *mut core::ffi::c_void) -> Option<String> {
    let mut buf = [0u16; 256];
    let mut bytes = 0u32;
    // SAFETY: buffer de 256 u16 (512 bytes); `GetUserObjectInformationW` devolve tamanho em bytes.
    let ok = unsafe {
        GetUserObjectInformationW(
            h,
            UOI_NAME,
            buf.as_mut_ptr().cast(),
            (buf.len() * 2) as u32,
            &mut bytes,
        )
    };
    if ok == 0 {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16(&buf[..len]).ok()
}

fn create_sandbox_desktop() -> Option<SandboxDesktop> {
    let mut tok: HANDLE = null_mut();
    // SAFETY: consulta do próprio token para obter usuário e sessão.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) } == 0 {
        return None;
    }
    let tok = owned(tok);
    let (user, logon) = token_user_and_logon(raw(&tok)).ok()?;
    let restricted = well_known(WinRestrictedCodeSid).ok()?;
    let system = well_known(WinLocalSystemSid).ok()?;
    let low = well_known(WinLowLabelSid).ok()?;

    let mut aces: Vec<&[u8]> = vec![&user, &restricted, &system];
    if let Some(l) = &logon {
        aces.push(l);
    }
    let mut dacl = build_dacl(&aces).ok()?;
    let sacl_size = size_of::<ACL>() + size_of::<SYSTEM_MANDATORY_LABEL_ACE>() - 4 + low.len();
    let mut sacl = vec![0u64; sacl_size.div_ceil(8)];
    let sacl_ptr = sacl.as_mut_ptr() as *mut ACL;
    // SAFETY: `dacl` e `sacl` estão alinhados e têm espaço suficiente.
    unsafe {
        if InitializeAcl(sacl_ptr, (sacl.len() * 8) as u32, ACL_REVISION) == 0 {
            return None;
        }
        if AddMandatoryAce(
            sacl_ptr,
            ACL_REVISION,
            0,
            SYSTEM_MANDATORY_LABEL_NO_WRITE_UP,
            sid_ptr(&low),
        ) == 0
        {
            return None;
        }
    }

    let mut sd: SECURITY_DESCRIPTOR = unsafe { zeroed() };
    let sd_ptr = &mut sd as *mut _ as PSECURITY_DESCRIPTOR;
    // SAFETY: `sd`, `dacl` e `sacl` vivem até o retorno de `CreateDesktopW`.
    unsafe {
        if InitializeSecurityDescriptor(sd_ptr, SECURITY_DESCRIPTOR_REVISION) == 0 {
            return None;
        }
        if SetSecurityDescriptorDacl(sd_ptr, 1, dacl.as_mut_ptr() as *const ACL, 0) == 0 {
            return None;
        }
        if SetSecurityDescriptorSacl(sd_ptr, 1, sacl_ptr, 0) == 0 {
            return None;
        }
    }

    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd_ptr,
        bInheritHandle: 0,
    };

    // SAFETY: cria uma WindowStation não interativa; se permitido, troca
    // brevemente para criar o desktop nela e restaura em seguida.
    let ws = unsafe { CreateWindowStationW(null(), 0, MAXIMUM_ALLOWED, &sa) };
    let desk_name = wide(OsStr::new("RushSandbox"));
    if !ws.is_null() {
        // SAFETY: `ws` é um `HWINSTA` válido; restauramos `orig` antes de retornar.
        let orig = unsafe { GetProcessWindowStation() };
        if unsafe { SetProcessWindowStation(ws) } != 0 {
            let dt = unsafe {
                CreateDesktopW(desk_name.as_ptr(), null(), null(), 0, MAXIMUM_ALLOWED, &sa)
            };
            unsafe { SetProcessWindowStation(orig) };
            let ws_name = user_obj_name(ws);
            if !dt.is_null() {
                if let Some(wn) = ws_name {
                    let full = format!("{wn}\\RushSandbox");
                    return Some(SandboxDesktop {
                        _ws: ws,
                        _dt: dt,
                        name_w: wide(OsStr::new(&full)),
                    });
                }
                unsafe { CloseDesktop(dt) };
            }
        }
        unsafe { CloseWindowStation(ws) };
    }

    // Reserva: tenta apenas um desktop isolado na WindowStation atual.
    // SAFETY: criação de desktop com o mesmo descritor de baixa integridade.
    let cur_ws = unsafe { GetProcessWindowStation() };
    let ws_name = user_obj_name(cur_ws)?;
    let dt = unsafe { CreateDesktopW(desk_name.as_ptr(), null(), null(), 0, MAXIMUM_ALLOWED, &sa) };
    if dt.is_null() {
        return None;
    }
    let full = format!("{ws_name}\\RushSandbox");
    Some(SandboxDesktop {
        _ws: null_mut(),
        _dt: dt,
        name_w: wide(OsStr::new(&full)),
    })
}

fn sandbox_desktop() -> Option<&'static SandboxDesktop> {
    static DESK: OnceLock<Option<SandboxDesktop>> = OnceLock::new();
    DESK.get_or_init(create_sandbox_desktop).as_ref()
}

/// Job do renderer: morre com o navegador, um processo só, teto de memória
/// e, com sandbox, sem área de transferência, átomos globais, mudanças de
/// sistema nem acesso a janelas de outros processos.
fn job(opts: &SpawnOptions) -> io::Result<OwnedHandle> {
    // SAFETY: sem nome nem atributos.
    let h = unsafe { CreateJobObjectW(null(), null()) };
    if h.is_null() {
        return Err(io::Error::last_os_error());
    }
    let job = owned(h);
    // SAFETY: estrutura C zerada é válida.
    let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
    let mut flags =
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
    if opts.sandbox {
        flags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
        info.BasicLimitInformation.ActiveProcessLimit = 1;
    }
    if opts.memory_limit > 0 {
        flags |= JOB_OBJECT_LIMIT_PROCESS_MEMORY;
        info.ProcessMemoryLimit = opts.memory_limit as usize;
    }
    info.BasicLimitInformation.LimitFlags = flags;
    // SAFETY: estrutura válida durante a chamada.
    check(
        unsafe {
            SetInformationJobObject(
                raw(&job),
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        },
        "SetInformationJobObject(limites)",
    )?;
    if opts.sandbox {
        let ui = JOBOBJECT_BASIC_UI_RESTRICTIONS {
            UIRestrictionsClass: JOB_OBJECT_UILIMIT_DESKTOP
                | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS
                | JOB_OBJECT_UILIMIT_EXITWINDOWS
                | JOB_OBJECT_UILIMIT_GLOBALATOMS
                | JOB_OBJECT_UILIMIT_HANDLES
                | JOB_OBJECT_UILIMIT_READCLIPBOARD
                | JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS
                | JOB_OBJECT_UILIMIT_WRITECLIPBOARD,
        };
        // SAFETY: idem.
        check(
            unsafe {
                SetInformationJobObject(
                    raw(&job),
                    JobObjectBasicUIRestrictions,
                    &ui as *const _ as *const _,
                    size_of::<JOBOBJECT_BASIC_UI_RESTRICTIONS>() as u32,
                )
            },
            "SetInformationJobObject(interface)",
        )?;
    }
    Ok(job)
}

/// Cano anônimo; a ponta do filho é herdável (só ela).
fn pipe(child_reads: bool) -> io::Result<(OwnedHandle, OwnedHandle)> {
    let (mut r, mut w): (HANDLE, HANDLE) = (null_mut(), null_mut());
    // SAFETY: ponteiros válidos; buffer de 1 MB para quadros e respostas.
    check(
        unsafe { CreatePipe(&mut r, &mut w, null::<SECURITY_ATTRIBUTES>(), 1 << 20) },
        "CreatePipe",
    )?;
    let (r, w) = (owned(r), owned(w));
    let child_end = if child_reads { &r } else { &w };
    // SAFETY: handle válido.
    check(
        unsafe { SetHandleInformation(raw(child_end), HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) },
        "SetHandleInformation",
    )?;
    Ok((r, w))
}

/// Lista de atributos de criação (handles herdados, mitigações, filhos).
struct Attrs {
    buf: Vec<u64>,
    // Os valores apontados precisam viver até a criação do processo.
    _handles: Box<[HANDLE]>,
    _mitigations: Box<u64>,
    _child: Box<u32>,
}

impl Attrs {
    fn new(handles: Vec<HANDLE>, mitigations: u64, no_children: bool) -> io::Result<Attrs> {
        let count = 1 + (mitigations != 0) as u32 + no_children as u32;
        let mut size = 0usize;
        // SAFETY: primeira chamada só mede.
        unsafe { InitializeProcThreadAttributeList(null_mut(), count, 0, &mut size) };
        let mut a = Attrs {
            buf: vec![0u64; size.div_ceil(8)],
            _handles: handles.into_boxed_slice(),
            _mitigations: Box::new(mitigations),
            _child: Box::new(CHILD_PROCESS_RESTRICTED),
        };
        let list = a.buf.as_mut_ptr().cast();
        // SAFETY: buffer do tamanho pedido.
        check(
            unsafe { InitializeProcThreadAttributeList(list, count, 0, &mut size) },
            "InitializeProcThreadAttributeList",
        )?;
        // SAFETY: valores em caixas que vivem tanto quanto a lista.
        unsafe {
            check(
                UpdateProcThreadAttribute(
                    list,
                    0,
                    PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                    a._handles.as_ptr().cast(),
                    a._handles.len() * size_of::<HANDLE>(),
                    null_mut(),
                    null(),
                ),
                "atributo HANDLE_LIST",
            )?;
            if mitigations != 0 {
                check(
                    UpdateProcThreadAttribute(
                        list,
                        0,
                        PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY as usize,
                        (&*a._mitigations as *const u64).cast(),
                        size_of::<u64>(),
                        null_mut(),
                        null(),
                    ),
                    "atributo MITIGATION_POLICY",
                )?;
            }
            if no_children {
                check(
                    UpdateProcThreadAttribute(
                        list,
                        0,
                        PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY as usize,
                        (&*a._child as *const u32).cast(),
                        size_of::<u32>(),
                        null_mut(),
                        null(),
                    ),
                    "atributo CHILD_PROCESS_POLICY",
                )?;
            }
        }
        Ok(a)
    }

    fn ptr(&mut self) -> *mut core::ffi::c_void {
        self.buf.as_mut_ptr().cast()
    }
}

impl Drop for Attrs {
    fn drop(&mut self) {
        // SAFETY: lista inicializada em `new`.
        unsafe { DeleteProcThreadAttributeList(self.buf.as_mut_ptr().cast()) };
    }
}

pub struct Child {
    process: OwnedHandle,
    _job: OwnedHandle,
    pid: u32,
}

pub fn spawn(
    exe: &Path,
    args: &[String],
    opts: &SpawnOptions,
) -> io::Result<(Child, ChildIo, Sandbox)> {
    let mut sandbox = Sandbox::default();
    let (child_in, to_child) = pipe(true)?;
    let (from_child, child_out) = pipe(false)?;
    // stderr do navegador, herdável, para os logs do renderer.
    // SAFETY: consulta de handle padrão.
    let err = unsafe { GetStdHandle(STD_ERROR_HANDLE) };
    let child_err = if err.is_null() || err == INVALID_HANDLE_VALUE {
        None
    } else {
        let mut dup: HANDLE = null_mut();
        // SAFETY: duplicação dentro do próprio processo.
        let ok = unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                err,
                GetCurrentProcess(),
                &mut dup,
                0,
                1,
                2, // DUPLICATE_SAME_ACCESS
            )
        };
        (ok != 0).then(|| owned(dup))
    };
    let mut handles = vec![raw(&child_in), raw(&child_out)];
    if let Some(e) = &child_err {
        handles.push(raw(e));
    }
    sandbox.handle_whitelist = true;

    let token = if opts.sandbox {
        Some(restricted_token()?)
    } else {
        None
    };
    let job = job(opts)?;
    sandbox.job = opts.sandbox;
    sandbox.ui_limits = opts.sandbox;

    let mut cmd = String::new();
    quote(&exe.to_string_lossy(), &mut cmd);
    for a in args {
        cmd.push(' ');
        quote(a, &mut cmd);
    }
    let exe_w = wide(exe.as_os_str());
    let mut sysdir = [0u16; 260];
    // SAFETY: buffer de 260 posições.
    let n = unsafe { GetSystemDirectoryW(sysdir.as_mut_ptr(), sysdir.len() as u32) } as usize;
    let cwd = if n > 0 && n < sysdir.len() {
        sysdir.as_ptr()
    } else {
        null()
    };

    let desktop = if opts.sandbox {
        sandbox_desktop()
    } else {
        None
    };
    let tries: &[u64] = if opts.sandbox {
        &[MITIGATIONS, MITIGATIONS_BASIC, 0]
    } else {
        &[0]
    };
    let mut last_err = None;
    let mut created = None;
    for &mitigations in tries {
        let mut attrs = Attrs::new(handles.clone(), mitigations, opts.sandbox)?;
        // SAFETY: estrutura C zerada é válida.
        let mut si: STARTUPINFOEXW = unsafe { zeroed() };
        si.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        if let Some(d) = desktop {
            si.StartupInfo.lpDesktop = d.name_w.as_ptr() as *mut u16;
        }
        si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        si.StartupInfo.hStdInput = raw(&child_in);
        si.StartupInfo.hStdOutput = raw(&child_out);
        si.StartupInfo.hStdError = child_err.as_ref().map_or(null_mut(), raw);
        si.lpAttributeList = attrs.ptr();
        let mut cmd_w: Vec<u16> = OsStr::new(&cmd).encode_wide().chain(Some(0)).collect();
        // SAFETY: estrutura C zerada é válida.
        let mut pi: PROCESS_INFORMATION = unsafe { zeroed() };
        let flags = EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED;
        // SAFETY: todos os ponteiros vivem até o fim da chamada.
        let ok = unsafe {
            match &token {
                Some(t) => CreateProcessAsUserW(
                    raw(t),
                    exe_w.as_ptr(),
                    cmd_w.as_mut_ptr(),
                    null(),
                    null(),
                    1,
                    flags,
                    null(),
                    cwd,
                    &si.StartupInfo,
                    &mut pi,
                ),
                None => CreateProcessW(
                    exe_w.as_ptr(),
                    cmd_w.as_mut_ptr(),
                    null(),
                    null(),
                    1,
                    flags,
                    null(),
                    cwd,
                    &si.StartupInfo,
                    &mut pi,
                ),
            }
        };
        if ok != 0 {
            sandbox.mitigations = mitigations;
            created = Some(pi);
            break;
        }
        last_err = Some(io::Error::last_os_error());
    }
    let Some(pi) = created else {
        let e = last_err.unwrap_or_else(|| io::Error::other("CreateProcess"));
        return Err(io::Error::new(e.kind(), format!("CreateProcess: {e}")));
    };
    let process = owned(pi.hProcess);
    let thread = owned(pi.hThread);
    // SAFETY: handles válidos recém-criados.
    unsafe {
        if AssignProcessToJobObject(raw(&job), raw(&process)) == 0 {
            let e = io::Error::last_os_error();
            TerminateProcess(raw(&process), 1);
            return Err(io::Error::new(
                e.kind(),
                format!("AssignProcessToJobObject: {e}"),
            ));
        }
        if ResumeThread(raw(&thread)) == u32::MAX {
            let e = io::Error::last_os_error();
            TerminateProcess(raw(&process), 1);
            return Err(e);
        }
    }
    drop(thread);
    // As pontas do filho fecham aqui: o cano acusa fim quando ele morrer.
    drop(child_in);
    drop(child_out);
    drop(child_err);
    if token.is_some() {
        sandbox.restricted_token = true;
        sandbox.integrity = Some("baixa");
        sandbox.no_child_processes = true;
    }
    let io = ChildIo {
        to_child: Box::new(File::from(to_child)),
        from_child: Box::new(File::from(from_child)),
    };
    Ok((
        Child {
            process,
            _job: job,
            pid: pi.dwProcessId,
        },
        io,
        sandbox,
    ))
}

fn memory_of(h: HANDLE) -> Option<Memory> {
    // SAFETY: estrutura C zerada é válida; tamanho informado.
    unsafe {
        let mut c: PROCESS_MEMORY_COUNTERS_EX = zeroed();
        c.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        let ok = K32GetProcessMemoryInfo(h, &mut c as *mut _ as *mut PROCESS_MEMORY_COUNTERS, c.cb);
        (ok != 0).then_some(Memory {
            working_set: c.WorkingSetSize as u64,
            peak_working_set: c.PeakWorkingSetSize as u64,
            private: c.PrivateUsage as u64,
        })
    }
}

/// Tempo de CPU (usuário + núcleo) gasto pelo processo até agora.
fn cpu_time_of(h: HANDLE) -> Option<Duration> {
    // SAFETY: FILETIMEs zerados são válidos; o handle tem acesso de consulta.
    unsafe {
        let (mut c, mut e, mut k, mut u) = (zeroed(), zeroed(), zeroed(), zeroed());
        if GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) == 0 {
            return None;
        }
        let t = |f: windows_sys::Win32::Foundation::FILETIME| {
            ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
        };
        // Unidades de 100 ns.
        Some(Duration::from_nanos((t(k) + t(u)) * 100))
    }
}

impl Child {
    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn cpu_time(&self) -> Option<Duration> {
        cpu_time_of(raw(&self.process))
    }

    pub fn set_front(&self, front: bool) {
        let class = match front {
            true => ABOVE_NORMAL_PRIORITY_CLASS,
            false => NORMAL_PRIORITY_CLASS,
        };
        // SAFETY: handle do processo, com acesso total. Falhar só deixa a
        // prioridade como estava.
        unsafe { SetPriorityClass(raw(&self.process), class) };
    }

    pub fn kill(&self) {
        // SAFETY: handle do processo, com acesso total.
        unsafe { TerminateProcess(raw(&self.process), 0xDEAD) };
    }

    pub fn exit_code(&self) -> Option<i64> {
        let mut code = 0u32;
        // SAFETY: idem.
        let ok = unsafe { GetExitCodeProcess(raw(&self.process), &mut code) };
        (ok != 0 && code != STILL_ACTIVE as u32).then_some(code as i64)
    }

    pub fn wait_timeout(&self, d: Duration) -> Option<i64> {
        let ms = d.as_millis().min(u32::MAX as u128 - 1) as u32;
        // SAFETY: idem.
        let r = unsafe { WaitForSingleObject(raw(&self.process), ms) };
        if r == WAIT_OBJECT_0 {
            self.exit_code()
        } else {
            None
        }
    }

    pub fn memory(&self) -> Option<Memory> {
        memory_of(raw(&self.process))
    }
}

pub fn total_memory() -> Option<u64> {
    // SAFETY: estrutura de números, zerada; o tamanho diz a versão dela.
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: ponteiro válido durante a chamada.
    (unsafe { GlobalMemoryStatusEx(&mut m) } != 0).then_some(m.ullTotalPhys)
}

pub fn self_memory() -> Option<Memory> {
    // SAFETY: pseudo-handle do próprio processo.
    memory_of(unsafe { GetCurrentProcess() })
}

// --------------------------------------------------- memória compartilhada

pub struct Shm {
    handle: OwnedHandle,
    ptr: *mut u8,
    len: usize,
}

// SAFETY: a seção é memória comum; o acesso concorrente é coordenado pelo
// protocolo (o renderer escreve, o navegador copia depois do quadro).
unsafe impl Send for Shm {}
// SAFETY: idem.
unsafe impl Sync for Shm {}

impl Shm {
    pub fn create(len: usize) -> io::Result<Shm> {
        if len == 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "seção vazia"));
        }
        // SAFETY: seção anônima (arquivo de paginação), sem nome.
        let h = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                null(),
                PAGE_READWRITE,
                (len as u64 >> 32) as u32,
                len as u32,
                null(),
            )
        };
        if h.is_null() {
            return Err(io::Error::last_os_error());
        }
        let handle = owned(h);
        Self::map(handle, len)
    }

    fn map(handle: OwnedHandle, len: usize) -> io::Result<Shm> {
        // SAFETY: handle de seção válido; o sistema confere o tamanho.
        let view =
            unsafe { MapViewOfFile(raw(&handle), FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, len) };
        if view.Value.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Shm {
            handle,
            ptr: view.Value as *mut u8,
            len,
        })
    }

    pub fn share_with(&self, child: Option<&Child>) -> io::Result<u64> {
        let mut out: HANDLE = null_mut();
        // SAFETY: duplicação com acesso só de mapear para leitura/escrita.
        let ok = unsafe {
            let target = match child {
                Some(c) => raw(&c.process),
                None => GetCurrentProcess(),
            };
            DuplicateHandle(
                GetCurrentProcess(),
                raw(&self.handle),
                target,
                &mut out,
                FILE_MAP_READ | FILE_MAP_WRITE,
                0,
                0,
            )
        };
        check(ok, "DuplicateHandle")?;
        Ok(out as u64)
    }

    /// # Safety
    /// Ver [`crate::Shm::open`].
    pub unsafe fn open(handle: u64, len: usize) -> io::Result<Shm> {
        let h = handle as HANDLE;
        if h.is_null() || h == INVALID_HANDLE_VALUE || len == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seção inválida",
            ));
        }
        match Self::map(owned(h), len) {
            Ok(s) => Ok(s),
            Err(e) => Err(e),
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn ptr(&self) -> *mut u8 {
        self.ptr
    }

    pub fn pixels_mut(&mut self) -> &mut [u32] {
        // SAFETY: a vista tem `len` bytes, alinhada à página.
        unsafe { std::slice::from_raw_parts_mut(self.ptr as *mut u32, self.len / 4) }
    }
}

impl Drop for Shm {
    fn drop(&mut self) {
        // SAFETY: vista criada em `map`.
        unsafe {
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.ptr.cast(),
            })
        };
    }
}

// --------------------------------------------------------- lado do filho

pub fn renderer_stdio() -> io::Result<(Box<dyn Read + Send>, Box<dyn Write + Send>)> {
    // SAFETY: consultas e trocas de handles padrão do próprio processo.
    unsafe {
        let hin = GetStdHandle(STD_INPUT_HANDLE);
        let hout = GetStdHandle(STD_OUTPUT_HANDLE);
        let herr = GetStdHandle(STD_ERROR_HANDLE);
        let bad = |h: HANDLE| h.is_null() || h == INVALID_HANDLE_VALUE;
        if bad(hin) || bad(hout) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "renderer sem canos de IPC",
            ));
        }
        // Sem caixas de erro do sistema (ninguém para clicar nelas).
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX);
        // A saída padrão passa a ser o stderr; a entrada some.
        SetStdHandle(STD_OUTPUT_HANDLE, if bad(herr) { null_mut() } else { herr });
        SetStdHandle(STD_INPUT_HANDLE, null_mut());
        Ok((
            Box::new(File::from(owned(hin))),
            Box::new(File::from(owned(hout))),
        ))
    }
}

/// Devolve ao sistema o que der: compacta o heap do processo e esvazia o
/// conjunto de trabalho (as páginas voltam sob demanda).
pub fn trim_memory() {
    // SAFETY: chamadas sobre o próprio processo e o heap padrão dele.
    unsafe {
        HeapCompact(GetProcessHeap(), 0);
        K32EmptyWorkingSet(GetCurrentProcess());
    }
}

/// Queda de verdade (exceção SEH não tratada): no Job do renderer
/// (`DIE_ON_UNHANDLED_EXCEPTION`) o processo some na hora, sem passar pelo
/// relatório de erros do Windows, que segura o processo por segundos.
pub fn crash() -> ! {
    // SAFETY: levanta uma exceção sem argumentos; não há retorno.
    unsafe { RaiseException(0xE052_5553, EXCEPTION_NONCONTINUABLE, 0, null()) };
    std::process::abort()
}

const CF_UNICODETEXT: u32 = 13;
const GMEM_MOVEABLE: u32 = 0x0002;

#[link(name = "user32")]
extern "system" {
    fn OpenClipboard(hwnd: *mut core::ffi::c_void) -> i32;
    fn CloseClipboard() -> i32;
    fn EmptyClipboard() -> i32;
    fn GetClipboardData(format: u32) -> HANDLE;
    fn SetClipboardData(format: u32, mem: HANDLE) -> HANDLE;
    fn RegisterClipboardFormatW(name: *const u16) -> u32;
    fn IsClipboardFormatAvailable(format: u32) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn GlobalAlloc(flags: u32, bytes: usize) -> HANDLE;
    fn GlobalLock(mem: HANDLE) -> *mut core::ffi::c_void;
    fn GlobalUnlock(mem: HANDLE) -> i32;
    fn GlobalFree(mem: HANDLE) -> HANDLE;
}

const CF_DIBV5: u32 = 17;

fn png_format() -> u32 {
    let name: Vec<u16> = "PNG".encode_utf16().chain(Some(0)).collect();
    // SAFETY: nome terminado em zero, vivo durante a chamada.
    unsafe { RegisterClipboardFormatW(name.as_ptr()) }
}

/// Abre a área de transferência; outro programa pode estar com ela aberta
/// por alguns milissegundos (gerenciadores de histórico).
fn open_clipboard() -> bool {
    for i in 0..20 {
        // SAFETY: sem janela dona; quem chama fecha com `CloseClipboard`.
        if unsafe { OpenClipboard(null_mut()) } != 0 {
            return true;
        }
        if i < 19 {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    false
}

/// Entrega `data` à área de transferência já aberta.
///
/// # Safety
/// A thread precisa ter a área de transferência aberta.
unsafe fn put_clipboard(format: u32, data: &[u8]) -> io::Result<()> {
    let h = GlobalAlloc(GMEM_MOVEABLE, data.len());
    if h.is_null() {
        return Err(io::Error::last_os_error());
    }
    let ptr = GlobalLock(h) as *mut u8;
    if ptr.is_null() {
        let e = io::Error::last_os_error();
        GlobalFree(h);
        return Err(e);
    }
    std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
    GlobalUnlock(h);
    // Aceito, o bloco passa a ser do sistema.
    if SetClipboardData(format, h).is_null() {
        let e = io::Error::last_os_error();
        GlobalFree(h);
        return Err(e);
    }
    Ok(())
}

pub fn clipboard_set_image(png: &[u8], dib: &[u8]) -> io::Result<()> {
    let fmt = png_format();
    if !open_clipboard() {
        return Err(io::Error::other(
            "outro programa está usando a área de transferência",
        ));
    }
    // SAFETY: aberta logo acima e fechada antes de sair.
    unsafe {
        EmptyClipboard();
        // O PNG primeiro: quem escolhe pela ordem pega o sem perdas.
        let r = if fmt != 0 {
            put_clipboard(fmt, png)
        } else {
            Ok(())
        };
        let r = r.and_then(|()| put_clipboard(CF_DIBV5, dib));
        CloseClipboard();
        r
    }
}

pub fn clipboard_get() -> Option<String> {
    // SAFETY: acesso padrão à área de transferência Win32 (CF_UNICODETEXT).
    unsafe {
        if OpenClipboard(null_mut()) == 0 {
            return None;
        }
        let mut out = None;
        let h = GetClipboardData(CF_UNICODETEXT);
        if !h.is_null() {
            let ptr = GlobalLock(h) as *const u16;
            if !ptr.is_null() {
                let mut len = 0usize;
                while *ptr.add(len) != 0 {
                    len += 1;
                }
                let slice = std::slice::from_raw_parts(ptr, len);
                out = Some(String::from_utf16_lossy(slice));
                GlobalUnlock(h);
            }
        }
        CloseClipboard();
        out
    }
}

/// Até `max` bytes de um formato da área de transferência já aberta. O que
/// passa disso fica de fora inteiro.
///
/// # Safety
/// A thread precisa ter a área de transferência aberta.
unsafe fn take_clipboard(format: u32, max: usize) -> Option<Vec<u8>> {
    let h = GetClipboardData(format);
    if h.is_null() {
        return None;
    }
    let ptr = GlobalLock(h) as *const u8;
    if ptr.is_null() {
        return None;
    }
    let n = windows_sys::Win32::System::Memory::GlobalSize(h);
    let out = (n <= max).then(|| std::slice::from_raw_parts(ptr, n).to_vec());
    GlobalUnlock(h);
    out
}

fn html_format() -> u32 {
    let name: Vec<u16> = "HTML Format".encode_utf16().chain(Some(0)).collect();
    // SAFETY: nome terminado em zero, vivo durante a chamada.
    unsafe { RegisterClipboardFormatW(name.as_ptr()) }
}

/// O sistema monta este a partir de qualquer imagem copiada.
const CF_DIB: u32 = 8;

pub fn clipboard_rich((html_max, image_max): (usize, usize)) -> crate::clip::Rich {
    use crate::clip::{html_fragment, plain_png, ClipImage, Rich};
    let (html, png) = (html_format(), png_format());
    if !open_clipboard() {
        return Rich::default();
    }
    // SAFETY: aberta logo acima e fechada antes de sair.
    let (text, html, png, dib) = unsafe {
        // Um texto maior que isto não cabe na mensagem para a página.
        let text = take_clipboard(CF_UNICODETEXT, 1 << 30);
        let html = take_clipboard(html, html_max);
        let png = take_clipboard(png, image_max);
        // Sem compressão: bem maior que o PNG que ele vira.
        let dib = png.is_none().then(|| take_clipboard(CF_DIB, 256 << 20));
        CloseClipboard();
        (text, html, png, dib.flatten())
    };
    let text = text.map(|b| {
        let u: Vec<u16> = b
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|c| *c != 0)
            .collect();
        String::from_utf16_lossy(&u)
    });
    Rich {
        text: text.filter(|t| !t.is_empty()),
        html: html.as_deref().and_then(html_fragment),
        image: match png.as_deref().and_then(plain_png) {
            Some(p) => Some(ClipImage::Png(p)),
            None => dib.map(ClipImage::Dib),
        },
    }
}

pub fn clipboard_offers() -> bool {
    [CF_UNICODETEXT, CF_DIB, png_format()]
        .into_iter()
        // SAFETY: a consulta não abre a área de transferência.
        .any(|f| unsafe { IsClipboardFormatAvailable(f) } != 0)
}

/// Texto que não deve ir ao histórico (Win+V), à nuvem nem aos programas que
/// vigiam a área de transferência: os três formatos que o Windows documenta
/// para isso, junto do texto.
pub fn clipboard_set_secret(text: &str) -> io::Result<()> {
    let wide: Vec<u8> = text
        .encode_utf16()
        .chain(Some(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    let mut marks = Vec::new();
    for name in [
        "ExcludeClipboardContentFromMonitorProcessing",
        "CanIncludeInClipboardHistory",
        "CanUploadToCloudClipboard",
    ] {
        let w: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        // SAFETY: nome terminado em zero, vivo durante a chamada.
        let f = unsafe { RegisterClipboardFormatW(w.as_ptr()) };
        if f == 0 {
            return Err(io::Error::last_os_error());
        }
        marks.push(f);
    }
    if !open_clipboard() {
        return Err(io::Error::other(
            "outro programa está usando a área de transferência",
        ));
    }
    // SAFETY: aberta logo acima e fechada antes de sair. As marcas vão antes
    // do texto: quem vigia nunca vê o texto sem elas.
    unsafe {
        EmptyClipboard();
        let r = marks
            .iter()
            .try_for_each(|f| put_clipboard(*f, &0u32.to_le_bytes()))
            .and_then(|()| put_clipboard(CF_UNICODETEXT, &wide));
        if r.is_err() {
            EmptyClipboard();
        }
        CloseClipboard();
        r
    }
}

/// Esvazia a área de transferência se ela ainda tem `text`.
pub fn clipboard_clear_if(text: &str) -> bool {
    if clipboard_get().as_deref() != Some(text) || !open_clipboard() {
        return false;
    }
    // SAFETY: aberta logo acima e fechada em seguida.
    unsafe {
        EmptyClipboard();
        CloseClipboard();
    }
    true
}

/// O conteúdo atual leva as marcas de [`clipboard_set_secret`] (testes).
pub fn clipboard_is_marked_secret() -> bool {
    let w: Vec<u16> = "ExcludeClipboardContentFromMonitorProcessing"
        .encode_utf16()
        .chain(Some(0))
        .collect();
    // SAFETY: nome terminado em zero; a consulta não abre nada.
    unsafe { IsClipboardFormatAvailable(RegisterClipboardFormatW(w.as_ptr())) != 0 }
}

pub fn clipboard_set(text: &str) {
    let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    let bytes = wide.len() * 2;
    // SAFETY: aloca bloco móvel global para CF_UNICODETEXT e entrega ao Win32.
    unsafe {
        if OpenClipboard(null_mut()) == 0 {
            return;
        }
        EmptyClipboard();
        let h = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if !h.is_null() {
            let ptr = GlobalLock(h) as *mut u16;
            if !ptr.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
                GlobalUnlock(h);
                if SetClipboardData(CF_UNICODETEXT, h).is_null() {
                    GlobalFree(h);
                }
            } else {
                GlobalFree(h);
            }
        }
        CloseClipboard();
    }
}

#[link(name = "winmm")]
extern "system" {
    fn timeBeginPeriod(uPeriod: u32) -> u32;
    fn waveOutOpen(
        phwo: *mut *mut core::ffi::c_void,
        uDeviceID: u32,
        pwfx: *const WaveFormatEx,
        dwCallback: usize,
        dwInstance: usize,
        fdwOpen: u32,
    ) -> u32;
    fn waveOutPrepareHeader(hwo: *mut core::ffi::c_void, pwh: *mut WaveHdr, cbwh: u32) -> u32;
    fn waveOutWrite(hwo: *mut core::ffi::c_void, pwh: *mut WaveHdr, cbwh: u32) -> u32;
    fn waveOutUnprepareHeader(hwo: *mut core::ffi::c_void, pwh: *mut WaveHdr, cbwh: u32) -> u32;
    fn waveOutReset(hwo: *mut core::ffi::c_void) -> u32;
    fn waveOutClose(hwo: *mut core::ffi::c_void) -> u32;
    fn waveOutSetVolume(hwo: *mut core::ffi::c_void, dwVolume: u32) -> u32;
    fn waveOutGetPosition(hwo: *mut core::ffi::c_void, pmmt: *mut MmTime, cbmmt: u32) -> u32;
    fn waveOutPause(hwo: *mut core::ffi::c_void) -> u32;
    fn waveOutRestart(hwo: *mut core::ffi::c_void) -> u32;
}

const WAVE_MAPPER: u32 = u32::MAX;
const WAVE_FORMAT_PCM: u16 = 1;
const CALLBACK_NULL: u32 = 0;
const TIME_SAMPLES: u32 = 0x0002;

/// `MMTIME` (o `union` tem 8 bytes; só usamos o contador de amostras).
#[repr(C)]
struct MmTime {
    w_type: u32,
    u: [u32; 2],
}
const WHDR_DONE: u32 = 0x0000_0001;
const WHDR_PREPARED: u32 = 0x0000_0002;
const MMSYSERR_NOERROR: u32 = 0;

#[repr(C)]
struct WaveFormatEx {
    w_format_tag: u16,
    n_channels: u16,
    n_samples_per_sec: u32,
    n_avg_bytes_per_sec: u32,
    n_block_align: u16,
    w_bits_per_sample: u16,
    cb_size: u16,
}

#[repr(C)]
struct WaveHdr {
    lp_data: *mut u8,
    dw_buffer_length: u32,
    dw_bytes_recorded: u32,
    dw_user: usize,
    dw_flags: u32,
    dw_loops: u32,
    lp_next: *mut WaveHdr,
    reserved: usize,
}

/// Buffers na fila do `waveOut`.
const WAVE_SLOTS: usize = 8;

struct WaveSlot {
    hdr: Box<WaveHdr>,
    buf: Vec<u8>,
}

pub struct WaveOut {
    handle: *mut core::ffi::c_void,
    slots: Vec<WaveSlot>,
    /// Último contador de amostras lido (32 bits, dá a volta) e as voltas
    /// acumuladas, para `played_frames` não regredir.
    last_pos: u32,
    wraps: u64,
}

// SAFETY: `WaveOut` serializes all `waveOut*` calls through `&mut self` and owns its `WaveHdr`/buffer allocations.
unsafe impl Send for WaveOut {}

impl WaveOut {
    pub fn open(sample_rate: u32, channels: u16) -> io::Result<WaveOut> {
        if sample_rate == 0 || channels == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid audio format",
            ));
        }
        let block_align = channels.saturating_mul(2);
        let avg_bytes = sample_rate.saturating_mul(block_align as u32);
        let wfx = WaveFormatEx {
            w_format_tag: WAVE_FORMAT_PCM,
            n_channels: channels,
            n_samples_per_sec: sample_rate,
            n_avg_bytes_per_sec: avg_bytes,
            n_block_align: block_align,
            w_bits_per_sample: 16,
            cb_size: 0,
        };
        let mut handle: *mut core::ffi::c_void = null_mut();
        // SAFETY: `wfx` is valid for the synchronous `waveOutOpen` call.
        let res = unsafe { waveOutOpen(&mut handle, WAVE_MAPPER, &wfx, 0, 0, CALLBACK_NULL) };
        if res != MMSYSERR_NOERROR || handle.is_null() {
            return Err(io::Error::other(format!("waveOutOpen failed ({res})")));
        }
        let mut slots = Vec::with_capacity(WAVE_SLOTS);
        for _ in 0..WAVE_SLOTS {
            slots.push(WaveSlot {
                hdr: Box::new(WaveHdr {
                    lp_data: null_mut(),
                    dw_buffer_length: 0,
                    dw_bytes_recorded: 0,
                    dw_user: 0,
                    dw_flags: WHDR_DONE,
                    dw_loops: 0,
                    lp_next: null_mut(),
                    reserved: 0,
                }),
                buf: Vec::new(),
            });
        }
        Ok(WaveOut {
            handle,
            slots,
            last_pos: 0,
            wraps: 0,
        })
    }

    /// Buffers livres na fila (escrever num deles não bloqueia).
    pub fn free_slots(&self) -> usize {
        self.slots
            .iter()
            .filter(|s| (s.hdr.dw_flags & WHDR_PREPARED) == 0 || (s.hdr.dw_flags & WHDR_DONE) != 0)
            .count()
    }

    /// Quadros de áudio já tocados desde a abertura ou o último `reset`.
    pub fn played_frames(&mut self) -> u64 {
        let mut t = MmTime {
            w_type: TIME_SAMPLES,
            u: [0; 2],
        };
        // SAFETY: `self.handle` é um `HWAVEOUT` aberto e `t` vive durante a
        // chamada síncrona.
        let r = unsafe { waveOutGetPosition(self.handle, &mut t, size_of::<MmTime>() as u32) };
        if r != MMSYSERR_NOERROR || t.w_type != TIME_SAMPLES {
            return self.wraps + self.last_pos as u64;
        }
        let pos = t.u[0];
        if pos < self.last_pos {
            self.wraps += 1 << 32;
        }
        self.last_pos = pos;
        self.wraps + pos as u64
    }

    /// Pausa sem perder o que está na fila.
    pub fn pause(&mut self) {
        // SAFETY: `self.handle` é um `HWAVEOUT` aberto.
        unsafe {
            waveOutPause(self.handle);
        }
    }

    /// Retoma depois de `pause`.
    pub fn resume(&mut self) {
        // SAFETY: `self.handle` é um `HWAVEOUT` aberto.
        unsafe {
            waveOutRestart(self.handle);
        }
    }

    pub fn write_pcm_i16(&mut self, samples: &[i16]) -> io::Result<()> {
        if samples.is_empty() {
            return Ok(());
        }
        let mut chosen = None;
        for _ in 0..200 {
            for (idx, slot) in self.slots.iter().enumerate() {
                if (slot.hdr.dw_flags & WHDR_PREPARED) == 0 || (slot.hdr.dw_flags & WHDR_DONE) != 0
                {
                    chosen = Some(idx);
                    break;
                }
            }
            if chosen.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let idx =
            chosen.ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "waveOut queue full"))?;
        let slot = &mut self.slots[idx];
        if (slot.hdr.dw_flags & WHDR_PREPARED) != 0 {
            // SAFETY: header was prepared by `waveOutPrepareHeader` and is marked `WHDR_DONE`.
            unsafe {
                waveOutUnprepareHeader(self.handle, &mut *slot.hdr, size_of::<WaveHdr>() as u32);
            }
        }
        slot.buf.clear();
        slot.buf.reserve(samples.len() * 2);
        for &s in samples {
            slot.buf.extend_from_slice(&s.to_le_bytes());
        }
        slot.hdr.lp_data = slot.buf.as_mut_ptr();
        slot.hdr.dw_buffer_length = slot.buf.len() as u32;
        slot.hdr.dw_flags = 0;
        slot.hdr.dw_loops = 0;
        // SAFETY: `slot.hdr` and `slot.buf` stay pinned on heap until `WHDR_DONE` + unprepare/reset.
        let prep = unsafe {
            waveOutPrepareHeader(self.handle, &mut *slot.hdr, size_of::<WaveHdr>() as u32)
        };
        if prep != MMSYSERR_NOERROR {
            return Err(io::Error::other(format!(
                "waveOutPrepareHeader failed ({prep})"
            )));
        }
        // SAFETY: header is prepared above.
        let wr = unsafe { waveOutWrite(self.handle, &mut *slot.hdr, size_of::<WaveHdr>() as u32) };
        if wr != MMSYSERR_NOERROR {
            // SAFETY: unprepare on write failure.
            unsafe {
                waveOutUnprepareHeader(self.handle, &mut *slot.hdr, size_of::<WaveHdr>() as u32);
            }
            return Err(io::Error::other(format!("waveOutWrite failed ({wr})")));
        }
        Ok(())
    }

    pub fn set_volume(&mut self, volume: f32) {
        let v = volume.clamp(0.0, 1.0);
        let ch = (v * 65535.0).round() as u32;
        let packed = (ch << 16) | ch;
        // SAFETY: `self.handle` is a valid open `HWAVEOUT`.
        unsafe {
            waveOutSetVolume(self.handle, packed);
        }
    }

    pub fn reset(&mut self) {
        // SAFETY: `self.handle` is a valid open `HWAVEOUT`.
        unsafe {
            waveOutReset(self.handle);
        }
        self.last_pos = 0;
        self.wraps = 0;
        for slot in &mut self.slots {
            if (slot.hdr.dw_flags & WHDR_PREPARED) != 0 {
                // SAFETY: `waveOutReset` returned all pending headers.
                unsafe {
                    waveOutUnprepareHeader(
                        self.handle,
                        &mut *slot.hdr,
                        size_of::<WaveHdr>() as u32,
                    );
                }
            }
            slot.hdr.dw_flags = WHDR_DONE;
        }
    }
}

impl Drop for WaveOut {
    fn drop(&mut self) {
        self.reset();
        // SAFETY: `self.handle` is valid and all headers are unprepared.
        unsafe {
            waveOutClose(self.handle);
        }
    }
}

pub fn enable_high_res_timer() {
    // SAFETY: `timeBeginPeriod(1)` é seguro e idempotente para o processo atual.
    unsafe {
        timeBeginPeriod(1);
    }
}

const OFN_ALLOWMULTISELECT: u32 = 0x0000_0200;
const OFN_PATHMUSTEXIST: u32 = 0x0000_0800;
const OFN_FILEMUSTEXIST: u32 = 0x0000_1000;
const OFN_NOCHANGEDIR: u32 = 0x0000_0008;
const OFN_EXPLORER: u32 = 0x0008_0000;

#[repr(C)]
struct OpenFileNameW {
    l_struct_size: u32,
    hwnd_owner: *mut core::ffi::c_void,
    h_instance: *mut core::ffi::c_void,
    lpstr_filter: *const u16,
    lpstr_custom_filter: *mut u16,
    n_max_custom_filter: u32,
    n_filter_index: u32,
    lpstr_file: *mut u16,
    n_max_file: u32,
    lpstr_file_title: *mut u16,
    n_max_file_title: u32,
    lpstr_initial_dir: *const u16,
    lpstr_title: *const u16,
    flags: u32,
    n_file_offset: u16,
    n_file_extension: u16,
    lpstr_def_ext: *const u16,
    l_cust_data: usize,
    lpfn_hook: usize,
    lp_template_name: *const u16,
    pv_reserved: *mut core::ffi::c_void,
    dw_reserved: u32,
    flags_ex: u32,
}

#[link(name = "comdlg32")]
extern "system" {
    fn GetOpenFileNameW(lpofn: *mut OpenFileNameW) -> i32;
}

/// Converte o atributo HTML `accept` em um filtro UTF-16 terminado por `\0\0`
/// para `GetOpenFileNameW`.
pub fn build_win32_filter(accept: &str) -> Vec<u16> {
    let mut patterns: Vec<String> = Vec::new();
    for raw in accept.split(',') {
        let tok = raw.trim().to_ascii_lowercase();
        if tok.is_empty() {
            continue;
        }
        if tok.starts_with('.') && tok.len() > 1 {
            patterns.push(format!("*{tok}"));
        } else if tok == "image/*" {
            patterns.extend(
                [
                    "*.png", "*.jpg", "*.jpeg", "*.gif", "*.webp", "*.svg", "*.bmp", "*.ico",
                ]
                .into_iter()
                .map(str::to_string),
            );
        } else if tok == "audio/*" {
            patterns.extend(
                ["*.mp3", "*.wav", "*.ogg", "*.flac", "*.m4a", "*.aac"]
                    .into_iter()
                    .map(str::to_string),
            );
        } else if tok == "video/*" {
            patterns.extend(
                ["*.mp4", "*.webm", "*.mkv", "*.mov", "*.avi"]
                    .into_iter()
                    .map(str::to_string),
            );
        } else if tok == "text/plain" {
            patterns.push("*.txt".into());
        } else if tok == "text/html" {
            patterns.extend(["*.html", "*.htm"].into_iter().map(str::to_string));
        } else if tok == "text/css" {
            patterns.push("*.css".into());
        } else if tok == "application/json" {
            patterns.push("*.json".into());
        } else if tok == "application/pdf" {
            patterns.push("*.pdf".into());
        } else if let Some((_ty, sub)) = tok.split_once('/') {
            if sub != "*" && !sub.contains('*') {
                let ext = sub.split('+').next().unwrap_or(sub);
                patterns.push(format!("*.{ext}"));
            }
        }
    }
    patterns.dedup();
    let mut spec = String::new();
    if !patterns.is_empty() {
        let pat = patterns.join(";");
        spec.push_str(&format!("Arquivos aceitos ({pat})\0{pat}\0"));
    }
    spec.push_str("Todos os arquivos (*.*)\0*.*\0\0");
    spec.encode_utf16().collect()
}

/// Abre o seletor nativo de arquivos do Windows (`GetOpenFileNameW`).
pub fn open_file_dialog(accept: &str, multiple: bool) -> Vec<std::path::PathBuf> {
    let filter = build_win32_filter(accept);
    let mut buf = vec![0u16; 32768];
    let mut flags = OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
    if multiple {
        flags |= OFN_ALLOWMULTISELECT;
    }
    let mut ofn = OpenFileNameW {
        l_struct_size: size_of::<OpenFileNameW>() as u32,
        hwnd_owner: null_mut(),
        h_instance: null_mut(),
        lpstr_filter: filter.as_ptr(),
        lpstr_custom_filter: null_mut(),
        n_max_custom_filter: 0,
        n_filter_index: 1,
        lpstr_file: buf.as_mut_ptr(),
        n_max_file: buf.len() as u32,
        lpstr_file_title: null_mut(),
        n_max_file_title: 0,
        lpstr_initial_dir: null(),
        lpstr_title: null(),
        flags,
        n_file_offset: 0,
        n_file_extension: 0,
        lpstr_def_ext: null(),
        l_cust_data: 0,
        lpfn_hook: 0,
        lp_template_name: null(),
        pv_reserved: null_mut(),
        dw_reserved: 0,
        flags_ex: 0,
    };
    // SAFETY: `ofn` aponta para `filter` e `buf` válidos durante a chamada síncrona.
    let ok = unsafe { GetOpenFileNameW(&mut ofn) };
    if ok == 0 {
        return Vec::new();
    }
    parse_ofn_buffer(&buf, multiple)
}

pub fn parse_ofn_buffer(buf: &[u16], multiple: bool) -> Vec<std::path::PathBuf> {
    let mut parts = Vec::new();
    let mut start = 0;
    for (i, &c) in buf.iter().enumerate() {
        if c == 0 {
            if i == start {
                break;
            }
            parts.push(String::from_utf16_lossy(&buf[start..i]));
            start = i + 1;
            if !multiple {
                break;
            }
        }
    }
    if parts.is_empty() {
        return Vec::new();
    }
    if parts.len() == 1 {
        return vec![std::path::PathBuf::from(&parts[0])];
    }
    let dir = std::path::Path::new(&parts[0]);
    parts[1..].iter().map(|name| dir.join(name)).collect()
}
