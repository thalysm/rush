//! Onde a pilha estourou: roda um comando como depurador e, quando um
//! processo da árvore dá estouro de pilha, imprime a pilha da thread (o topo,
//! a base e as funções que mais se repetem).
//!
//! ```text
//! cargo run --release -p rush-sys --example estouro -- <comando> [args...]
//! ```
//!
//! Para nomes, compile o comando com
//! `CARGO_PROFILE_RELEASE_DEBUG=line-tables-only` e
//! `CARGO_PROFILE_RELEASE_STRIP=false`.

#[cfg(not(windows))]
fn main() {
    eprintln!("estouro: só no Windows");
}

#[cfg(windows)]
fn main() {
    imp::main();
}

#[cfg(windows)]
mod imp {
    use std::collections::HashMap;
    use std::mem::{size_of, zeroed};
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    use windows_sys::Win32::Foundation::{
        CloseHandle, DBG_CONTINUE, DBG_EXCEPTION_NOT_HANDLED, EXCEPTION_STACK_OVERFLOW, HANDLE,
    };
    use windows_sys::Win32::System::Diagnostics::Debug::{
        AddrModeFlat, ContinueDebugEvent, GetThreadContext, StackWalk64, SymFromAddrW,
        SymFunctionTableAccess64, SymGetModuleBase64, SymInitializeW, SymSetOptions,
        WaitForDebugEvent, CONTEXT, CONTEXT_FULL_AMD64, CREATE_PROCESS_DEBUG_EVENT,
        CREATE_THREAD_DEBUG_EVENT, DEBUG_EVENT, EXCEPTION_DEBUG_EVENT, EXIT_PROCESS_DEBUG_EVENT,
        EXIT_THREAD_DEBUG_EVENT, LOAD_DLL_DEBUG_EVENT, STACKFRAME64, SYMBOL_INFOW, SYMOPT_UNDNAME,
    };
    use windows_sys::Win32::System::SystemInformation::IMAGE_FILE_MACHINE_AMD64;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, OpenThread, ResumeThread, SuspendThread, DEBUG_PROCESS, INFINITE,
        PROCESS_ALL_ACCESS, THREAD_ALL_ACCESS,
    };

    /// `GetThreadContext` exige o contexto alinhado em 16 bytes.
    #[repr(C, align(16))]
    struct Ctx(CONTEXT);

    /// (endereço de retorno, topo da pilha) de cada quadro, folha primeiro.
    fn walk(proc_h: HANDLE, th: HANDLE) -> Vec<(u64, u64)> {
        // SAFETY: a thread está parada no depurador; contexto alinhado; o
        // dbghelp lê a memória do outro processo pelo handle.
        unsafe {
            let mut ctx: Ctx = zeroed();
            ctx.0.ContextFlags = CONTEXT_FULL_AMD64;
            if GetThreadContext(th, &mut ctx.0) == 0 {
                return Vec::new();
            }
            let mut f: STACKFRAME64 = zeroed();
            f.AddrPC.Offset = ctx.0.Rip;
            f.AddrPC.Mode = AddrModeFlat;
            f.AddrFrame.Offset = ctx.0.Rbp;
            f.AddrFrame.Mode = AddrModeFlat;
            f.AddrStack.Offset = ctx.0.Rsp;
            f.AddrStack.Mode = AddrModeFlat;
            let mut out = Vec::new();
            while out.len() < 200_000 {
                let ok = StackWalk64(
                    IMAGE_FILE_MACHINE_AMD64 as u32,
                    proc_h,
                    th,
                    &mut f,
                    &mut ctx.0 as *mut CONTEXT as *mut _,
                    None,
                    Some(SymFunctionTableAccess64),
                    Some(SymGetModuleBase64),
                    None,
                );
                if ok == 0 || f.AddrPC.Offset == 0 {
                    break;
                }
                out.push((f.AddrPC.Offset, f.AddrStack.Offset));
            }
            out
        }
    }

    fn sym_name(h: HANDLE, addr: u64) -> String {
        const MAX: usize = 512;
        #[repr(C, align(8))]
        struct Buf {
            info: SYMBOL_INFOW,
            more: [u16; MAX],
        }
        // SAFETY: estrutura com espaço para o nome, tamanhos informados.
        unsafe {
            let mut b: Buf = zeroed();
            b.info.SizeOfStruct = size_of::<SYMBOL_INFOW>() as u32;
            b.info.MaxNameLen = MAX as u32;
            let mut disp = 0u64;
            if SymFromAddrW(h, addr, &mut disp, &mut b.info) == 0 {
                return format!("0x{addr:x}");
            }
            let len = (b.info.NameLen as usize).min(MAX);
            let s = std::slice::from_raw_parts(b.info.Name.as_ptr(), len);
            let s = String::from_utf16_lossy(s);
            s.chars().take(150).collect()
        }
    }

    fn report(pid: u32, tid: u32, dir: &[u16]) {
        // SAFETY: processo e thread parados pelo depurador, mesmo usuário.
        unsafe {
            let p = OpenProcess(PROCESS_ALL_ACCESS, 0, pid);
            let t = OpenThread(THREAD_ALL_ACCESS, 0, tid);
            SymSetOptions(SYMOPT_UNDNAME);
            SymInitializeW(p, dir.as_ptr(), 1);
            let stack = walk(p, t);
            let mut names: HashMap<u64, String> = HashMap::new();
            let mut total: HashMap<String, (u32, u64)> = HashMap::new();
            let mut lines = Vec::new();
            for (i, &(pc, sp)) in stack.iter().enumerate() {
                let n = names.entry(pc).or_insert_with(|| sym_name(p, pc)).clone();
                let size = stack.get(i + 1).map_or(0, |x| x.1.saturating_sub(sp));
                lines.push(format!("{i:6} {size:7} B  {n}"));
                let e = total.entry(n).or_default();
                *e = (e.0 + 1, e.1 + size);
            }
            println!(
                "\n[estouro] processo {pid}, thread {tid}: {} quadros",
                stack.len()
            );
            let n = lines.len();
            for (i, l) in lines.iter().enumerate() {
                if i < 60 || i + 40 >= n {
                    println!("{l}");
                } else if i == 60 {
                    println!("   ...");
                }
            }
            println!("--- mais pilha, por função");
            let mut v: Vec<_> = total.into_iter().collect();
            v.sort_by_key(|x| std::cmp::Reverse(x.1 .1));
            for (name, (count, bytes)) in v.into_iter().take(25) {
                println!("{bytes:9} B em {count:6} quadros  {name}");
            }
            CloseHandle(t);
            CloseHandle(p);
        }
    }

    pub fn main() {
        let cmd: Vec<String> = std::env::args().skip(1).collect();
        let Some(exe) = cmd.first() else {
            eprintln!("uso: estouro <comando> [args...]");
            std::process::exit(2);
        };
        let dir = std::path::Path::new(exe)
            .canonicalize()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_string_lossy().into_owned()))
            .unwrap_or_default();
        let dir: Vec<u16> = dir
            .trim_start_matches(r"\\?\")
            .encode_utf16()
            .chain([0])
            .collect();
        let mut child = Command::new(exe)
            .args(&cmd[1..])
            // Sem o heap de depuração do Windows, dezenas de vezes mais lento.
            .env("_NO_DEBUG_HEAP", "1")
            .creation_flags(DEBUG_PROCESS)
            .spawn()
            .expect("não foi possível rodar o comando");
        let mut live = 0;
        // Threads vivas de todos os processos: (processo, handle do evento).
        let mut threads: HashMap<u32, (u32, HANDLE)> = HashMap::new();
        loop {
            // SAFETY: laço de depuração padrão; os handles de arquivo dos
            // eventos são fechados aqui, como a API pede.
            unsafe {
                let mut e: DEBUG_EVENT = zeroed();
                if WaitForDebugEvent(&mut e, INFINITE) == 0 {
                    break;
                }
                let mut status = DBG_CONTINUE;
                match e.dwDebugEventCode {
                    CREATE_PROCESS_DEBUG_EVENT => {
                        live += 1;
                        let h = e.u.CreateProcessInfo.hThread;
                        threads.insert(e.dwThreadId, (e.dwProcessId, h));
                        CloseHandle(e.u.CreateProcessInfo.hFile);
                    }
                    CREATE_THREAD_DEBUG_EVENT => {
                        let h = e.u.CreateThread.hThread;
                        threads.insert(e.dwThreadId, (e.dwProcessId, h));
                    }
                    EXIT_THREAD_DEBUG_EVENT => {
                        threads.remove(&e.dwThreadId);
                    }
                    LOAD_DLL_DEBUG_EVENT => {
                        CloseHandle(e.u.LoadDll.hFile);
                    }
                    EXCEPTION_DEBUG_EVENT => {
                        let x = &e.u.Exception;
                        let code = x.ExceptionRecord.ExceptionCode as u32;
                        if x.dwFirstChance == 0 || code == 0xC000_00FD {
                            eprintln!("[estouro] exceção {code:#x} no processo {}", e.dwProcessId);
                        }
                        // O ponto de parada inicial é do próprio depurador.
                        if x.ExceptionRecord.ExceptionCode != 0x8000_0003u32 as i32 {
                            status = DBG_EXCEPTION_NOT_HANDLED;
                        }
                        if x.ExceptionRecord.ExceptionCode == EXCEPTION_STACK_OVERFLOW
                            && x.dwFirstChance != 0
                        {
                            // Os outros processos esperam: o vigia do
                            // navegador encerraria a página parada.
                            let others: Vec<HANDLE> = threads
                                .values()
                                .filter(|t| t.0 != e.dwProcessId)
                                .map(|t| t.1)
                                .collect();
                            for &h in &others {
                                SuspendThread(h);
                            }
                            report(e.dwProcessId, e.dwThreadId, &dir);
                            for &h in &others {
                                ResumeThread(h);
                            }
                        }
                    }
                    EXIT_PROCESS_DEBUG_EVENT => {
                        live -= 1;
                        threads.retain(|_, t| t.0 != e.dwProcessId);
                    }
                    _ => {}
                }
                ContinueDebugEvent(e.dwProcessId, e.dwThreadId, status);
            }
            if live == 0 {
                break;
            }
        }
        let code = child.wait().ok().and_then(|s| s.code()).unwrap_or(1);
        std::process::exit(code);
    }
}
