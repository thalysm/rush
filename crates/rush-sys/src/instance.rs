//! Instância única por perfil: um cano nomeado local que só o próprio
//! usuário abre. Quem cria o cano é a instância que fica; as próximas
//! mandam uma mensagem por ele e saem.
//!
//! Segurança: a lista de acesso do cano só tem o SID do usuário e o rótulo
//! de integridade média recusa processos de integridade baixa (os
//! renderers do Rush, por exemplo); conexões de rede são recusadas; quem
//! manda confere que o dono do cano é o mesmo usuário e não deixa o
//! servidor agir em seu nome. O conteúdo é só bytes: quem recebe valida.

use std::io;
use std::time::Duration;

/// Maior mensagem aceita.
pub const MAX_MESSAGE: usize = 256 * 1024;

/// Recebe cada mensagem, numa thread própria. `false`: não deu para atender
/// (quem mandou fica sem confirmação).
pub type OnMessage = Box<dyn Fn(Vec<u8>) -> bool + Send + Sync>;

/// Resultado de [`claim`].
#[derive(Debug, PartialEq, Eq)]
pub enum Claim {
    /// Esta é a instância do nome; as mensagens chegam em `on_message`
    /// enquanto o processo viver.
    First,
    /// Já existe outra: use [`send`].
    Taken,
}

/// Tenta ser a instância de `name` (letras, números, `-` e `_`).
pub fn claim(name: &str, on_message: OnMessage) -> io::Result<Claim> {
    check_name(name)?;
    imp::claim(name, on_message)
}

/// Manda `msg` à instância de `name` e espera a confirmação de que chegou.
/// O processo dela ganha o direito de se pôr na frente.
pub fn send(name: &str, msg: &[u8], timeout: Duration) -> io::Result<()> {
    check_name(name)?;
    if msg.len() > MAX_MESSAGE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "mensagem grande demais",
        ));
    }
    imp::send(name, msg, timeout)
}

fn check_name(name: &str) -> io::Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 200
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if ok {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "nome de instância inválido",
        ))
    }
}

#[cfg(windows)]
mod imp {
    use std::io;
    use std::ptr::{null, null_mut};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, LocalFree, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND,
        ERROR_MORE_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Security::{
        EqualSid, GetTokenInformation, TokenUser, PSID, SECURITY_ATTRIBUTES, TOKEN_QUERY,
        TOKEN_USER,
    };
    use windows_sys::Win32::System::Pipes::{
        DisconnectNamedPipe, GetNamedPipeServerProcessId, PeekNamedPipe, SetNamedPipeHandleState,
        WaitNamedPipeW, PIPE_READMODE_MESSAGE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_MESSAGE,
        PIPE_WAIT,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    use super::{Claim, OnMessage, MAX_MESSAGE};

    const PIPE_ACCESS_DUPLEX: u32 = 3;
    const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const OPEN_EXISTING: u32 = 3;
    const SECURITY_SQOS_PRESENT: u32 = 0x0010_0000;
    /// `SecurityIdentification << 16`: o servidor vê quem somos, mas não
    /// age em nosso nome.
    const SECURITY_IDENTIFICATION: u32 = 1 << 16;
    const MAX_CLIENTS: u32 = 16;

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateFileW(
            name: *const u16,
            access: u32,
            share: u32,
            sa: *const SECURITY_ATTRIBUTES,
            disposition: u32,
            flags: u32,
            template: HANDLE,
        ) -> HANDLE;
        fn ReadFile(h: HANDLE, buf: *mut u8, n: u32, got: *mut u32, ov: *mut u8) -> i32;
        fn WriteFile(h: HANDLE, buf: *const u8, n: u32, put: *mut u32, ov: *mut u8) -> i32;
        fn FlushFileBuffers(h: HANDLE) -> i32;
        fn CreateNamedPipeW(
            name: *const u16,
            open_mode: u32,
            pipe_mode: u32,
            max_instances: u32,
            out_buffer: u32,
            in_buffer: u32,
            timeout: u32,
            sa: *const SECURITY_ATTRIBUTES,
        ) -> HANDLE;
        fn ConnectNamedPipe(h: HANDLE, ov: *mut u8) -> i32;
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn ConvertSidToStringSidW(sid: PSID, out: *mut *mut u16) -> i32;
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl: *const u16,
            revision: u32,
            out: *mut *mut core::ffi::c_void,
            size: *mut u32,
        ) -> i32;
    }

    #[link(name = "user32")]
    extern "system" {
        fn AllowSetForegroundWindow(pid: u32) -> i32;
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn pipe_name(name: &str) -> Vec<u16> {
        wide(&format!(r"\\.\pipe\{name}"))
    }

    /// Handle fechado ao sair de escopo.
    struct Handle(HANDLE);
    // SAFETY: handles do Windows podem ser usados de qualquer thread.
    unsafe impl Send for Handle {}
    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: handle válido, aberto por quem criou o valor.
            unsafe { CloseHandle(self.0) };
        }
    }

    /// `TOKEN_USER` do processo (o buffer guarda o SID; alinhado a 8).
    fn token_user(process: HANDLE) -> io::Result<Vec<u64>> {
        let mut token: HANDLE = null_mut();
        // SAFETY: `process` é válido; `token` recebe um handle fechado pelo
        // `Handle`; o buffer tem o tamanho informado.
        unsafe {
            if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
                return Err(io::Error::last_os_error());
            }
            let token = Handle(token);
            let mut need = 0u32;
            GetTokenInformation(token.0, TokenUser, null_mut(), 0, &mut need);
            let mut buf = vec![0u64; (need as usize).div_ceil(8).max(8)];
            if GetTokenInformation(
                token.0,
                TokenUser,
                buf.as_mut_ptr().cast(),
                (buf.len() * 8) as u32,
                &mut need,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(buf)
        }
    }

    fn sid_of(buf: &[u64]) -> PSID {
        // SAFETY: `buf` veio de `token_user` (começa com um TOKEN_USER).
        unsafe { (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }

    /// Descritor de segurança que só dá acesso ao usuário atual.
    struct Security(*mut core::ffi::c_void);
    // SAFETY: memória do LocalAlloc, só lida depois de criada.
    unsafe impl Send for Security {}
    unsafe impl Sync for Security {}
    impl Drop for Security {
        fn drop(&mut self) {
            // SAFETY: alocado por ConvertStringSecurityDescriptor….
            unsafe { LocalFree(self.0) };
        }
    }

    fn only_me() -> io::Result<Security> {
        // SAFETY: ponteiros de saída válidos; as strings alocadas pelo
        // sistema são liberadas com LocalFree.
        unsafe {
            let user = token_user(GetCurrentProcess())?;
            let mut text: *mut u16 = null_mut();
            if ConvertSidToStringSidW(sid_of(&user), &mut text) == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut n = 0;
            while *text.add(n) != 0 {
                n += 1;
            }
            let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, n));
            LocalFree(text.cast());
            // Sem herança (P), acesso total só ao usuário; integridade
            // média sem leitura nem escrita de baixo para cima.
            let sddl = wide(&format!("D:P(A;;GA;;;{sid})S:(ML;;NWNR;;;ME)"));
            let mut sd = null_mut();
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                1,
                &mut sd,
                null_mut(),
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(Security(sd))
        }
    }

    fn create(name: &[u16], sec: &Security, first: bool) -> io::Result<Handle> {
        let sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sec.0,
            bInheritHandle: 0,
        };
        let first = if first {
            FILE_FLAG_FIRST_PIPE_INSTANCE
        } else {
            0
        };
        // SAFETY: nome terminado em zero e atributos vivos na chamada.
        let h = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX | first,
                PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                MAX_CLIENTS,
                4096,
                64 * 1024,
                0,
                &sa,
            )
        };
        if h == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(Handle(h))
    }

    /// Uma mensagem inteira do cano (`None`: grande demais ou erro).
    fn read_all(h: HANDLE) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            let mut got = 0u32;
            // SAFETY: buffer do tamanho informado; leitura síncrona.
            let ok =
                unsafe { ReadFile(h, buf.as_mut_ptr(), buf.len() as u32, &mut got, null_mut()) };
            // SAFETY: lê o erro da chamada anterior nesta thread.
            let more = ok == 0 && unsafe { GetLastError() } == ERROR_MORE_DATA;
            if ok == 0 && !more {
                return None;
            }
            out.extend_from_slice(&buf[..got as usize]);
            if out.len() > MAX_MESSAGE {
                return None;
            }
            if !more {
                return Some(out);
            }
        }
    }

    pub fn claim(name: &str, on_message: OnMessage) -> io::Result<Claim> {
        let wname = pipe_name(name);
        let sec = only_me()?;
        let first = match create(&wname, &sec, true) {
            Ok(h) => h,
            Err(e) => {
                let code = e.raw_os_error().unwrap_or(0) as u32;
                return if code == ERROR_ACCESS_DENIED || code == ERROR_PIPE_BUSY {
                    Ok(Claim::Taken)
                } else {
                    Err(e)
                };
            }
        };
        let on_message: Arc<dyn Fn(Vec<u8>) -> bool + Send + Sync> = Arc::from(on_message);
        std::thread::Builder::new()
            .name("rush-instancia".into())
            .spawn(move || {
                let mut pipe = first;
                loop {
                    // SAFETY: cano válido, conexão síncrona nesta thread.
                    let ok = unsafe { ConnectNamedPipe(pipe.0, null_mut()) } != 0
                        || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
                    // O próximo cano nasce antes de atender este: o nome
                    // nunca fica livre.
                    let next = loop {
                        match create(&wname, &sec, false) {
                            Ok(h) => break h,
                            Err(_) => std::thread::sleep(Duration::from_millis(50)),
                        }
                    };
                    let cur = std::mem::replace(&mut pipe, next);
                    if !ok {
                        continue;
                    }
                    let on_message = on_message.clone();
                    let _ = std::thread::Builder::new()
                        .name("rush-instancia-msg".into())
                        .spawn(move || {
                            let cur = cur;
                            if read_all(cur.0).is_some_and(|m| on_message(m)) {
                                let mut put = 0u32;
                                // SAFETY: um byte de confirmação.
                                unsafe {
                                    WriteFile(cur.0, [1u8].as_ptr(), 1, &mut put, null_mut());
                                    FlushFileBuffers(cur.0);
                                }
                            }
                            // SAFETY: cano conectado desta thread.
                            unsafe { DisconnectNamedPipe(cur.0) };
                        });
                }
            })?;
        Ok(Claim::First)
    }

    pub fn send(name: &str, msg: &[u8], timeout: Duration) -> io::Result<()> {
        let wname = pipe_name(name);
        let end = Instant::now() + timeout;
        let h = loop {
            // SAFETY: nome terminado em zero.
            let h = unsafe {
                CreateFileW(
                    wname.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    null(),
                    OPEN_EXISTING,
                    SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                    null_mut(),
                )
            };
            if h != INVALID_HANDLE_VALUE {
                break Handle(h);
            }
            let e = io::Error::last_os_error();
            let code = e.raw_os_error().unwrap_or(0) as u32;
            // Só "ocupado" vale esperar; "não existe" é resposta.
            if code == ERROR_FILE_NOT_FOUND || code != ERROR_PIPE_BUSY || Instant::now() >= end {
                return Err(e);
            }
            // SAFETY: nome terminado em zero.
            unsafe { WaitNamedPipeW(wname.as_ptr(), 100) };
        };
        // SAFETY: handles válidos; ponteiros de saída locais.
        unsafe {
            let mut pid = 0u32;
            if GetNamedPipeServerProcessId(h.0, &mut pid) == 0 {
                return Err(io::Error::last_os_error());
            }
            // Outro usuário poderia ter criado o cano antes, para receber
            // os endereços: só fala com um processo do mesmo usuário.
            let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if p.is_null() {
                return Err(io::Error::last_os_error());
            }
            let p = Handle(p);
            let (them, me) = (token_user(p.0)?, token_user(GetCurrentProcess())?);
            if EqualSid(sid_of(&them), sid_of(&me)) == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "o cano é de outro usuário",
                ));
            }
            AllowSetForegroundWindow(pid);
            let mode = PIPE_READMODE_MESSAGE;
            SetNamedPipeHandleState(h.0, &mode, null(), null());
            let mut put = 0u32;
            if WriteFile(h.0, msg.as_ptr(), msg.len() as u32, &mut put, null_mut()) == 0 {
                return Err(io::Error::last_os_error());
            }
            // A confirmação, sem ficar preso se o outro lado travou.
            loop {
                let mut avail = 0u32;
                if PeekNamedPipe(h.0, null_mut(), 0, null_mut(), &mut avail, null_mut()) == 0 {
                    return Err(io::Error::last_os_error());
                }
                if avail > 0 {
                    let mut b = [0u8; 1];
                    let mut got = 0u32;
                    ReadFile(h.0, b.as_mut_ptr(), 1, &mut got, null_mut());
                    return Ok(());
                }
                if Instant::now() >= end {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "a outra instância não respondeu",
                    ));
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

/// Fora do Windows: soquete de domínio Unix na pasta de execução do usuário
/// (`$XDG_RUNTIME_DIR`, que só ele acessa).
#[cfg(unix)]
mod imp {
    use std::io::{self, Read, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::PathBuf;
    use std::time::Duration;

    use super::{Claim, OnMessage, MAX_MESSAGE};

    fn path(name: &str) -> io::Result<PathBuf> {
        std::env::var_os("XDG_RUNTIME_DIR")
            .map(|d| PathBuf::from(d).join(format!("{name}.sock")))
            .ok_or_else(|| io::ErrorKind::Unsupported.into())
    }

    pub fn claim(name: &str, on_message: OnMessage) -> io::Result<Claim> {
        let p = path(name)?;
        if UnixStream::connect(&p).is_ok() {
            return Ok(Claim::Taken);
        }
        let _ = std::fs::remove_file(&p);
        let l = UnixListener::bind(&p)?;
        std::thread::Builder::new()
            .name("rush-instancia".into())
            .spawn(move || {
                for mut s in l.incoming().flatten() {
                    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
                    let mut buf = Vec::new();
                    let ok = (&mut s)
                        .take(MAX_MESSAGE as u64 + 1)
                        .read_to_end(&mut buf)
                        .is_ok();
                    if ok && !buf.is_empty() && buf.len() <= MAX_MESSAGE && on_message(buf) {
                        let _ = s.write_all(&[1]);
                    }
                }
            })?;
        Ok(Claim::First)
    }

    pub fn send(name: &str, msg: &[u8], timeout: Duration) -> io::Result<()> {
        let mut s = UnixStream::connect(path(name)?)?;
        s.set_read_timeout(Some(timeout))?;
        s.write_all(msg)?;
        s.shutdown(std::net::Shutdown::Write)?;
        let mut b = [0u8; 1];
        s.read_exact(&mut b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    #[test]
    fn bad_names_are_refused() {
        for n in ["", r"..\x", "a b", "çedilha", "a/b"] {
            assert!(send(n, b"x", Duration::ZERO).is_err(), "{n}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn second_instance_hands_over_its_message() {
        let name = format!("rush-teste-{}", std::process::id());
        // Ninguém: não é um erro silencioso nem demora.
        let e = send(&name, b"x", Duration::from_secs(2)).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
        let (tx, rx) = channel();
        let tx = std::sync::Mutex::new(tx);
        let r = claim(
            &name,
            Box::new(move |m| {
                let accept = m != b"recusa";
                let _ = tx.lock().unwrap().send(m);
                accept
            }),
        );
        assert_eq!(r.unwrap(), Claim::First);
        assert_eq!(claim(&name, Box::new(|_| true)).unwrap(), Claim::Taken);
        // Várias seguidas, inclusive maior que o buffer do cano.
        let big = vec![7u8; 100_000];
        for m in [b"abre".to_vec(), big.clone(), b"de novo".to_vec()] {
            send(&name, &m, Duration::from_secs(5)).unwrap();
            assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), m);
        }
        // Recusada: o cano fecha sem confirmação.
        assert!(send(&name, b"recusa", Duration::from_secs(5)).is_err());
        assert!(send(&name, &vec![0; MAX_MESSAGE + 1], Duration::ZERO).is_err());
    }
}
