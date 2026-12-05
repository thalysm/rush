//! Passa arquivos `.js` pelo parser e mede o tempo:
//!
//! ```text
//! cargo run -p rush-js --release --example parse_files -- <arquivos ou pastas>
//! ```
//!
//! Arquivos com `import`/`export` são lidos como módulo; os outros, como script.

use std::time::Instant;

fn collect(path: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    if path.is_dir() {
        if let Ok(rd) = std::fs::read_dir(path) {
            let mut v: Vec<_> = rd.filter_map(|e| e.ok()).map(|e| e.path()).collect();
            v.sort();
            for p in v {
                collect(&p, out);
            }
        }
    } else if path.extension().is_some_and(|e| e == "js" || e == "mjs") {
        out.push(path.to_path_buf());
    }
}

fn main() {
    let mut files = Vec::new();
    let lex_only = std::env::args().any(|a| a == "--lex");
    for a in std::env::args().skip(1).filter(|a| a != "--lex") {
        collect(std::path::Path::new(&a), &mut files);
    }
    let (mut ok, mut fail, mut bytes) = (0, 0, 0usize);
    let (mut parse_s, mut drop_s) = (0.0f64, 0.0f64);
    let t_all = Instant::now();
    for f in &files {
        let Ok(raw) = std::fs::read(f) else { continue };
        if raw.is_empty() {
            continue;
        }
        let src = String::from_utf8_lossy(&raw);
        bytes += src.len();
        let t = Instant::now();
        let module =
            src.starts_with("import") || src.contains("export{") || src.contains("export {");
        if lex_only {
            let mut lx = rush_js::lexer::Lexer::new(&src);
            let mut n = 0usize;
            loop {
                if lx.next().is_err() || lx.tok == rush_js::lexer::Tok::Eof {
                    break;
                }
                n += 1;
            }
            ok += usize::from(n > 0);
            continue;
        }
        let r = if module {
            rush_js::parse_module(&src)
        } else {
            rush_js::parse_script(&src)
        };
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        parse_s += ms / 1000.0;
        let name = f.file_name().unwrap().to_string_lossy();
        match r {
            Ok(p) => {
                ok += 1;
                if ms > 20.0 {
                    println!(
                        "ok    {ms:7.1} ms  {:>8} B  {} instr.  {name}",
                        src.len(),
                        p.body.len()
                    );
                }
                let td = Instant::now();
                drop(p);
                drop_s += td.elapsed().as_secs_f64();
            }
            Err(e) => {
                fail += 1;
                let pos = e.pos as usize;
                let lo = pos.saturating_sub(60);
                let hi = (pos + 40).min(src.len());
                let ctx: String = src
                    .get(lo..hi)
                    .unwrap_or("")
                    .chars()
                    .filter(|c| *c != '\n')
                    .collect();
                println!("ERRO  {name}: {e}\n      …{ctx}…");
            }
        }
    }
    let secs = t_all.elapsed().as_secs_f64();
    if !lex_only {
        println!(
            "parse: {:.0} ms · liberar a AST: {:.0} ms",
            parse_s * 1000.0,
            drop_s * 1000.0
        );
    }
    println!(
        "\n{ok} ok, {fail} com erro · {:.1} MB em {:.0} ms ({:.0} MB/s)",
        bytes as f64 / 1e6,
        secs * 1000.0,
        bytes as f64 / 1e6 / secs
    );
}
