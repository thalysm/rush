//! Roda um arquivo .js no rush-js e mostra a saída do console, o tempo e o
//! tamanho do heap.
//!
//! Uso: `cargo run -p rush-js --release --example run -- arquivo.js`
//!      `cargo run -p rush-js --release --example run -- --compile a.js b.js`
//!      (só compila, inclusive funções internas)

use std::time::Instant;

use rush_js::{ConsoleLevel, Runtime};

#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    // Pilha grande: o parser e o compilador são recursivos.
    let child = std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(real_main)
        .expect("thread");
    let code = child.join().unwrap_or(1);
    std::process::exit(code);
}

fn real_main() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("uso: run [--compile] arquivo.js...");
        return 2;
    }
    if args[0] == "--compile" {
        return compile_only(&args[1..]);
    }
    if args[0] == "--dump" && args.len() > 1 {
        let src = std::fs::read_to_string(&args[1]).unwrap_or_default();
        let mut rt = Runtime::new();
        match rt.dump_bytecode(&src) {
            Ok(s) => print!("{s}"),
            Err(e) => eprintln!("{e}"),
        }
        return 0;
    }
    let path = &args[0];
    let src = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{path}: {e}");
            return 1;
        }
    };
    let t0 = Instant::now();
    let mut rt = Runtime::new();
    let t_init = t0.elapsed();
    rt.set_console(|level, msg| match level {
        ConsoleLevel::Error | ConsoleLevel::Warn => eprintln!("{msg}"),
        _ => println!("{msg}"),
    });
    let t1 = Instant::now();
    let r = rt.eval_script(&src, path);
    let t_run = t1.elapsed();
    let code = match r {
        Ok(_) => 0,
        Err(e) => {
            eprintln!("Uncaught {e}");
            1
        }
    };
    let before = rt.heap_bytes();
    rt.gc();
    let st = rt.heap_stats();
    if std::env::var("RUSH_BREAKDOWN").is_ok() {
        for (k, v) in rt.heap_breakdown() {
            if k.starts_with('(') {
                eprintln!("   {k:<28} {v:>8}");
            } else {
                eprintln!("   {k:<28} {:>8} KiB", v / 1024);
            }
        }
    }
    eprintln!(
        "-- init {:.2?}, execução {:.2?}, heap {} KiB (após GC {} KiB: {} objetos, {} strings, {} coletas)",
        t_init,
        t_run,
        before / 1024,
        st.bytes / 1024,
        st.objects,
        st.strings,
        st.collections
    );
    code
}

fn compile_only(files: &[String]) -> i32 {
    let mut ok = 0;
    let mut fail = 0;
    let mut total_bytes = 0usize;
    let t0 = Instant::now();
    for f in files {
        let src = match std::fs::read_to_string(f) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("{f}: {e}");
                fail += 1;
                continue;
            }
        };
        let mut rt = Runtime::new();
        let mut r = rt.compile_check(&src, f, false);
        if r.is_err() {
            // Pode ser módulo ES.
            let r2 = rt.compile_check(&src, f, true);
            if r2.is_ok() {
                r = r2;
            }
        }
        match r {
            Ok(st) => {
                ok += 1;
                total_bytes += src.len();
                println!(
                    "ok   {f}: {} KiB fonte, {} funções, {} ops, {} KiB bytecode",
                    src.len() / 1024,
                    st.functions,
                    st.ops,
                    st.bytecode_bytes / 1024
                );
            }
            Err(e) => {
                fail += 1;
                println!("ERRO {f}: {}", e.message);
            }
        }
    }
    println!(
        "{ok} compilaram, {fail} falharam ({} KiB em {:.2?})",
        total_bytes / 1024,
        t0.elapsed()
    );
    if fail > 0 {
        1
    } else {
        0
    }
}
