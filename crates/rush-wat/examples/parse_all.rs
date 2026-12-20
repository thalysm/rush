//! Percorre a suíte oficial (`target/wasm-testsuite`: raiz, `legacy/` e
//! `proposals/*/`), lê cada `.wast` com `parse_script` e confere os módulos
//! `quote`: dentro de `assert_malformed` têm de dar erro; fora, têm de ser
//! aceitos. Imprime, por arquivo, os comandos lidos e os erros.
//!
//! Uso: `cargo run -p rush-wat --example parse_all [diretório] [-v] [--dump DIR]`
//!
//! Com `--dump DIR`, grava em `DIR` o binário de cada módulo válido
//! (`arquivo-linha.wasm`) e de cada `assert_invalid` em texto
//! (`arquivo-linha.invalid.wasm`), para conferência com outro validador.

use std::path::{Path, PathBuf};

use rush_wat::wast::{parse_script, CommandKind, ModuleSource};

fn wast_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            wast_files(&p, out);
        } else if p.extension().is_some_and(|e| e == "wast") {
            out.push(p);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let verbose = args.iter().any(|a| a == "-v");
    let dump = args
        .iter()
        .position(|a| a == "--dump")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from);
    let root = args
        .iter()
        .enumerate()
        .find(|(i, a)| !a.starts_with('-') && (*i == 0 || args[i - 1] != "--dump"))
        .map(|(_, a)| PathBuf::from(a))
        .unwrap_or_else(|| PathBuf::from("target/wasm-testsuite"));
    if let Some(d) = &dump {
        let _ = std::fs::create_dir_all(d);
    }
    let mut files = Vec::new();
    wast_files(&root, &mut files);
    if files.is_empty() {
        eprintln!("nenhum .wast em {}", root.display());
        std::process::exit(1);
    }

    let (mut ok_files, mut script_errs) = (0, 0);
    let (mut malformed_total, mut malformed_caught) = (0usize, 0usize);
    let (mut quote_total, mut quote_ok) = (0usize, 0usize);
    for f in &files {
        let rel = f.strip_prefix(&root).unwrap_or(f).display().to_string();
        let text = match std::fs::read(f) {
            Ok(b) => String::from_utf8_lossy(&b).into_owned(),
            Err(e) => {
                println!("{rel}: erro de leitura: {e}");
                continue;
            }
        };
        let cmds = match parse_script(&text) {
            Ok(c) => c,
            Err(e) => {
                script_errs += 1;
                println!("{rel}: ERRO DE SCRIPT {e}");
                continue;
            }
        };
        let mut errs = Vec::new();
        for c in &cmds {
            if let Some(d) = &dump {
                let stem = rel
                    .replace(['\\', '/'], "_")
                    .trim_end_matches(".wast")
                    .to_string();
                match &c.kind {
                    CommandKind::Module {
                        source: ModuleSource::Binary(b),
                        ..
                    } => {
                        let _ = std::fs::write(d.join(format!("{stem}-{}.wasm", c.line)), b);
                    }
                    CommandKind::AssertInvalid {
                        source: ModuleSource::Binary(b),
                        ..
                    } => {
                        let _ =
                            std::fs::write(d.join(format!("{stem}-{}.invalid.wasm", c.line)), b);
                    }
                    _ => {}
                }
            }
            match &c.kind {
                CommandKind::AssertMalformed {
                    source: ModuleSource::Quote(q),
                    ..
                } => {
                    malformed_total += 1;
                    if rush_wat::parse_module(q).is_err() {
                        malformed_caught += 1;
                    } else {
                        errs.push(format!("  linha {}: malformado aceito: {q}", c.line));
                    }
                }
                CommandKind::Module {
                    source: ModuleSource::Quote(q),
                    ..
                }
                | CommandKind::AssertInvalid {
                    source: ModuleSource::Quote(q),
                    ..
                }
                | CommandKind::AssertUnlinkable {
                    source: ModuleSource::Quote(q),
                    ..
                }
                | CommandKind::AssertUninstantiable {
                    source: ModuleSource::Quote(q),
                    ..
                }
                | CommandKind::AssertTrapModule {
                    source: ModuleSource::Quote(q),
                    ..
                } => {
                    quote_total += 1;
                    match rush_wat::parse_module(q) {
                        Ok(_) => quote_ok += 1,
                        Err(e) => {
                            errs.push(format!("  linha {}: quote válido rejeitado: {e}", c.line))
                        }
                    }
                }
                _ => {}
            }
        }
        if errs.is_empty() {
            ok_files += 1;
            if verbose {
                println!("{rel}: {} comandos, ok", cmds.len());
            }
        } else {
            println!("{rel}: {} comandos, {} erros", cmds.len(), errs.len());
            for e in errs.iter().take(if verbose { usize::MAX } else { 5 }) {
                println!("{e}");
            }
        }
    }
    println!();
    println!(
        "{} arquivos, {} 100% ok, {} com erro de script",
        files.len(),
        ok_files,
        script_errs
    );
    println!(
        "assert_malformed (quote): {malformed_caught}/{malformed_total} rejeitados ({:.2}%)",
        100.0 * malformed_caught as f64 / malformed_total.max(1) as f64
    );
    println!("quotes válidos aceitos: {quote_ok}/{quote_total}");
}
