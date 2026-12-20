//! Perfilador por amostragem para Windows, sem privilégios de administrador
//! (o ETW de núcleo do WPR/xperf pede elevação).
//!
//! ```text
//! cargo run --release -p rush-sys --example sampler -- [--ms N] [--top N] [--after ms] [--until ms] [--collapsed arquivo] -- <comando> [args...]
//! ```
//!
//! Roda o comando e, a cada ~1 ms, suspende cada thread dele e dos processos
//! filhos (o renderer isolado entra sozinho) que gastou ciclos desde a
//! última amostra, lê o contexto e percorre a pilha com o `dbghelp`
//! (`StackWalk64`, que lê a memória e as tabelas de desenrolar do outro
//! processo). A amostra pesa os ciclos que a thread gastou desde a anterior
//! (`QueryThreadCycleTime`): threads que só acordam e voltam a esperar quase
//! não contam. No fim imprime, por processo, as funções com mais tempo
//! próprio e com mais tempo inclusivo (a função ou quem ela chamou), em
//! porcentagem dos ciclos e em ms estimados.
//!
//! Para nomes com linhas, compile com `CARGO_PROFILE_RELEASE_DEBUG=line-tables-only`
//! e `CARGO_PROFILE_RELEASE_STRIP=false`.

#[cfg(not(windows))]
fn main() {
    eprintln!("sampler: só no Windows");
}

#[cfg(windows)]
fn main() {
    imp::main();
}

#[cfg(windows)]
mod imp {
    use std::collections::{HashMap, HashSet};
    use std::mem::{size_of, zeroed};
    use std::process::Command;
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::Debug::{
        AddrModeFlat, GetThreadContext, StackWalk64, SymFromAddrW, SymFunctionTableAccess64,
        SymGetModuleBase64, SymInitializeW, SymSetOptions, CONTEXT, CONTEXT_FULL_AMD64,
        STACKFRAME64, SYMBOL_INFOW, SYMOPT_UNDNAME,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, Thread32First, Thread32Next,
        PROCESSENTRY32W, TH32CS_SNAPPROCESS, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows_sys::Win32::System::SystemInformation::IMAGE_FILE_MACHINE_AMD64;
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, OpenThread, ResumeThread, SuspendThread, PROCESS_ALL_ACCESS,
        THREAD_GET_CONTEXT, THREAD_QUERY_INFORMATION, THREAD_SUSPEND_RESUME,
    };
    use windows_sys::Win32::System::WindowsProgramming::QueryThreadCycleTime;

    /// `GetThreadContext` exige o contexto alinhado em 16 bytes.
    #[repr(C, align(16))]
    struct Ctx(CONTEXT);

    struct Proc {
        handle: HANDLE,
        name: String,
        /// Pilha (endereços, folha primeiro) → ciclos de CPU.
        stacks: HashMap<Vec<u64>, u64>,
        cycles: u64,
        /// CPU total do processo (ms), atualizada a cada volta.
        cpu_ms: f64,
        names: HashMap<u64, String>,
    }

    struct Thread {
        pid: u32,
        handle: HANDLE,
        cycles: u64,
    }

    /// Processos da árvore de `root` (ele e descendentes).
    fn tree(root: u32) -> Vec<(u32, String)> {
        let mut all = Vec::new();
        // SAFETY: snapshot do sistema; entradas zeradas com o tamanho certo.
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE {
                return Vec::new();
            }
            let mut e: PROCESSENTRY32W = zeroed();
            e.dwSize = size_of::<PROCESSENTRY32W>() as u32;
            let mut ok = Process32FirstW(snap, &mut e) != 0;
            while ok {
                let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(0);
                let name = String::from_utf16_lossy(&e.szExeFile[..len]);
                all.push((e.th32ProcessID, e.th32ParentProcessID, name));
                ok = Process32NextW(snap, &mut e) != 0;
            }
            CloseHandle(snap);
        }
        let mut keep: HashSet<u32> = HashSet::from([root]);
        loop {
            let n = keep.len();
            for (pid, ppid, _) in &all {
                if keep.contains(ppid) {
                    keep.insert(*pid);
                }
            }
            if keep.len() == n {
                break;
            }
        }
        all.into_iter()
            .filter(|(pid, _, _)| keep.contains(pid))
            .map(|(pid, _, name)| (pid, name))
            .collect()
    }

    fn threads_of(pids: &HashSet<u32>) -> Vec<(u32, u32)> {
        let mut out = Vec::new();
        // SAFETY: como em `tree`.
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if snap == INVALID_HANDLE_VALUE {
                return out;
            }
            let mut e: THREADENTRY32 = zeroed();
            e.dwSize = size_of::<THREADENTRY32>() as u32;
            let mut ok = Thread32First(snap, &mut e) != 0;
            while ok {
                if pids.contains(&e.th32OwnerProcessID) {
                    out.push((e.th32OwnerProcessID, e.th32ThreadID));
                }
                ok = Thread32Next(snap, &mut e) != 0;
            }
            CloseHandle(snap);
        }
        out
    }

    /// Pilha da thread suspensa (endereços de retorno, folha primeiro).
    fn walk(proc_h: HANDLE, th: HANDLE) -> Option<Vec<u64>> {
        // SAFETY: a thread está suspensa; contexto alinhado; o dbghelp lê a
        // memória do outro processo pelo handle.
        unsafe {
            let mut ctx: Ctx = zeroed();
            ctx.0.ContextFlags = CONTEXT_FULL_AMD64;
            if GetThreadContext(th, &mut ctx.0) == 0 {
                return None;
            }
            let mut f: STACKFRAME64 = zeroed();
            f.AddrPC.Offset = ctx.0.Rip;
            f.AddrPC.Mode = AddrModeFlat;
            f.AddrFrame.Offset = ctx.0.Rbp;
            f.AddrFrame.Mode = AddrModeFlat;
            f.AddrStack.Offset = ctx.0.Rsp;
            f.AddrStack.Mode = AddrModeFlat;
            let mut out = Vec::with_capacity(32);
            while out.len() < 96 {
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
                out.push(f.AddrPC.Offset);
            }
            Some(out)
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
            let p = b.info.Name.as_ptr();
            let s = std::slice::from_raw_parts(p, len);
            String::from_utf16_lossy(s)
        }
    }

    /// Nome legível: corta o hash do Rust (`::h0123...`) e genéricos longos.
    fn tidy(s: &str) -> String {
        let s = match s.rfind("::h") {
            Some(i) if s.len() - i == 19 => &s[..i],
            _ => s,
        };
        if s.len() > 140 {
            format!(
                "{}…",
                &s[..s.char_indices().nth(139).map_or(s.len(), |c| c.0)]
            )
        } else {
            s.to_string()
        }
    }

    /// CPU (usuário + núcleo) dos processos, em ms, lida antes de fecharem.
    fn cpu_ms_total(procs: &HashMap<u32, Proc>) -> f64 {
        procs.values().map(|p| p.cpu_ms).sum()
    }

    fn cpu_ms_of(h: HANDLE) -> Option<f64> {
        // SAFETY: FILETIMEs zerados; handle com acesso de consulta.
        unsafe {
            let (mut c, mut e, mut k, mut u) = (zeroed(), zeroed(), zeroed(), zeroed());
            if GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) == 0 {
                return None;
            }
            let t = |f: windows_sys::Win32::Foundation::FILETIME| {
                ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
            };
            Some((t(k) + t(u)) as f64 / 10_000.0)
        }
    }

    pub fn main() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let sep = args.iter().position(|a| a == "--").unwrap_or(args.len());
        let (opts, cmd) = (&args[..sep], args.get(sep + 1..).unwrap_or(&[]));
        if cmd.is_empty() {
            eprintln!(
                "uso: sampler [--ms N] [--top N] [--after ms] [--until ms] [--collapsed arquivo] -- <comando> [args...]"
            );
            std::process::exit(2);
        }
        let opt = |name: &str| {
            opts.iter()
                .position(|a| a == name)
                .and_then(|i| opts.get(i + 1))
                .cloned()
        };
        let interval = Duration::from_micros(
            opt("--ms")
                .and_then(|v| v.parse::<f64>().ok())
                .map_or(1000, |v| (v * 1000.0) as u64),
        );
        let top: usize = opt("--top").and_then(|v| v.parse().ok()).unwrap_or(35);
        let collapsed = opt("--collapsed");
        // `--after N`/`--until N`: só amostra entre N ms e M ms do início.
        let after = Duration::from_millis(opt("--after").and_then(|v| v.parse().ok()).unwrap_or(0));
        let until = opt("--until")
            .and_then(|v| v.parse().ok())
            .map_or(Duration::MAX, Duration::from_millis);
        rush_sys::enable_high_res_timer();

        let mut child = Command::new(&cmd[0])
            .args(&cmd[1..])
            .spawn()
            .expect("não foi possível rodar o comando");
        let root = child.id();
        let exe_dir = std::path::Path::new(&cmd[0])
            .canonicalize()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_string_lossy().into_owned()))
            .unwrap_or_default();
        let exe_dir = exe_dir.trim_start_matches(r"\\?\").to_string();
        let sympath: Vec<u16> = exe_dir.encode_utf16().chain([0]).collect();
        // SAFETY: opções globais do dbghelp (só esta thread usa).
        unsafe { SymSetOptions(SYMOPT_UNDNAME) };
        let mut procs: HashMap<u32, Proc> = HashMap::new();
        let mut threads: HashMap<u32, Thread> = HashMap::new();
        let mut last_scan = Instant::now() - Duration::from_secs(1);
        let mut seen: HashSet<u32> = HashSet::new();
        let t0 = Instant::now();
        let mut ticks = 0u64;
        while child.try_wait().ok().flatten().is_none() {
            if last_scan.elapsed() >= Duration::from_millis(50) {
                last_scan = Instant::now();
                for (pid, name) in tree(root) {
                    if procs.contains_key(&pid) {
                        continue;
                    }
                    // Só na segunda vista: logo depois de criado, o processo
                    // ainda não tem os módulos carregados e o dbghelp ficaria
                    // sem símbolos.
                    if seen.insert(pid) {
                        continue;
                    }
                    // SAFETY: abre o processo da árvore (mesmo usuário).
                    let h = unsafe { OpenProcess(PROCESS_ALL_ACCESS, 0, pid) };
                    if h.is_null() {
                        continue;
                    }
                    // SAFETY: inicializa os símbolos do processo (módulos já
                    // carregados); os .pdb são procurados ao lado do executável.
                    unsafe { SymInitializeW(h, sympath.as_ptr(), 1) };
                    procs.insert(
                        pid,
                        Proc {
                            handle: h,
                            name: format!("{name} (pid {pid})"),
                            stacks: HashMap::new(),
                            cycles: 0,
                            cpu_ms: 0.0,
                            names: HashMap::new(),
                        },
                    );
                }
                let pids: HashSet<u32> = procs.keys().copied().collect();
                for (pid, tid) in threads_of(&pids) {
                    threads.entry(tid).or_insert_with(|| {
                        // SAFETY: abre a thread para suspender e ler o contexto.
                        let h = unsafe {
                            OpenThread(
                                THREAD_SUSPEND_RESUME
                                    | THREAD_GET_CONTEXT
                                    | THREAD_QUERY_INFORMATION,
                                0,
                                tid,
                            )
                        };
                        Thread {
                            pid,
                            handle: h,
                            cycles: 0,
                        }
                    });
                }
            }
            ticks += 1;
            for p in procs.values_mut() {
                if let Some(ms) = cpu_ms_of(p.handle) {
                    p.cpu_ms = ms;
                }
            }
            for t in threads.values_mut() {
                if t.handle.is_null() {
                    continue;
                }
                let mut cyc = 0u64;
                // SAFETY: handle aberto com THREAD_QUERY_INFORMATION.
                if unsafe { QueryThreadCycleTime(t.handle, &mut cyc) } == 0 {
                    continue;
                }
                let ran = if t.cycles == 0 {
                    0
                } else {
                    cyc.saturating_sub(t.cycles)
                };
                t.cycles = cyc;
                let window = (after..until).contains(&t0.elapsed());
                if ran == 0 || !window {
                    continue;
                }
                let Some(p) = procs.get_mut(&t.pid) else {
                    continue;
                };
                // SAFETY: suspende só o tempo de ler a pilha.
                if unsafe { SuspendThread(t.handle) } == u32::MAX {
                    continue;
                }
                let stack = walk(p.handle, t.handle);
                // SAFETY: par do `SuspendThread` acima.
                unsafe { ResumeThread(t.handle) };
                if let Some(s) = stack.filter(|s| !s.is_empty()) {
                    // Nomes enquanto o processo vive (o dbghelp lê dele).
                    for &a in &s {
                        let h = p.handle;
                        p.names.entry(a).or_insert_with(|| tidy(&sym_name(h, a)));
                    }
                    *p.stacks.entry(s).or_insert(0) += ran;
                    p.cycles += ran;
                }
            }
            std::thread::sleep(interval);
        }
        let secs = t0.elapsed().as_secs_f64();
        eprintln!(
            "\n[sampler] {:.1} s, {} voltas ({:.2} ms por volta)",
            secs,
            ticks,
            secs * 1000.0 / ticks.max(1) as f64
        );
        let mut out_collapsed = String::new();
        let all_cycles: u64 = procs.values().map(|p| p.cycles).sum();
        // Ciclos → ms: estimado pelo total de CPU dos processos medidos.
        let ms_per_cycle = cpu_ms_total(&procs) / all_cycles.max(1) as f64;
        let mut list: Vec<&mut Proc> = procs.values_mut().filter(|p| p.cycles > 0).collect();
        list.sort_by_key(|p| std::cmp::Reverse(p.cycles));
        for p in list {
            let h = p.handle;
            let _ = h;
            let mut own: HashMap<String, u64> = HashMap::new();
            let mut incl: HashMap<String, u64> = HashMap::new();
            for (stack, &n) in &p.stacks {
                let names: Vec<String> = stack
                    .iter()
                    .map(|&a| {
                        p.names
                            .get(&a)
                            .cloned()
                            .unwrap_or_else(|| format!("0x{a:x}"))
                    })
                    .collect();
                *own.entry(names[0].clone()).or_insert(0) += n;
                let mut seen = HashSet::new();
                for nm in &names {
                    if seen.insert(nm) {
                        *incl.entry(nm.clone()).or_insert(0) += n;
                    }
                }
                if collapsed.is_some() {
                    let mut rev = names.clone();
                    rev.reverse();
                    let us = (n as f64 * ms_per_cycle * 1000.0).round() as u64;
                    out_collapsed.push_str(&format!("{};{} {us}\n", p.name, rev.join(";")));
                }
            }
            let total = p.cycles as f64;
            println!(
                "\n=== {} · ~{:.0} ms de CPU amostrados",
                p.name,
                total * ms_per_cycle
            );
            let show = |title: &str, m: &HashMap<String, u64>| {
                let mut v: Vec<(&String, &u64)> = m.iter().collect();
                v.sort_by(|a, b| b.1.cmp(a.1));
                println!("--- {title}");
                for (name, &n) in v.into_iter().take(top) {
                    println!(
                        "{:7.0} ms {:5.1}%  {name}",
                        n as f64 * ms_per_cycle,
                        100.0 * n as f64 / total
                    );
                }
            };
            show("tempo próprio", &own);
            show("tempo inclusivo", &incl);
        }
        if let Some(path) = collapsed {
            let _ = std::fs::write(&path, out_collapsed);
        }
        let code = child.wait().ok().and_then(|s| s.code()).unwrap_or(1);
        std::process::exit(code);
    }
}
