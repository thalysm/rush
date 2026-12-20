//! Converte um `.wat` em `.wasm` (ou numa lista de bytes para JS com
//! `--js`).
//!
//! ```text
//! cargo run -p rush-wat --example wat2wasm -- entrada.wat saida.wasm
//! cargo run -p rush-wat --example wat2wasm -- entrada.wat --js
//! ```

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(input) = args.first() else {
        eprintln!("uso: wat2wasm <entrada.wat> (<saida.wasm> | --js)");
        std::process::exit(2);
    };
    let src = std::fs::read_to_string(input).expect("ler entrada");
    let bytes = match rush_wat::parse_module(&src) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("{input}:{e}");
            std::process::exit(1);
        }
    };
    match args.get(1).map(String::as_str) {
        Some("--js") | None => {
            let list: Vec<String> = bytes.iter().map(|b| b.to_string()).collect();
            println!("[{}]", list.join(","));
        }
        Some(out) => std::fs::write(out, &bytes).expect("gravar saída"),
    }
}
