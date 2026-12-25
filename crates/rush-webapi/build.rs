//! Monta o prelúdio (as Web APIs escritas em JS) e o compila para bytecode
//! com o próprio rush-js. Um erro de sintaxe nele aparece aqui.

use std::path::Path;

/// Partes em arquivos próprios, coladas nas marcas do `prelude.js` e do
/// `platform.js`.
const PARTS: [(&str, &[&str]); 25] = [
    ("@dom:nos@", &["dom.js", "edit.js"]),
    ("@dom:fontes@", &["fonts.js"]),
    ("@dom:svg@", &["svg.js"]),
    ("@dom:interfaces@", &["ifaces.js"]),
    ("@dom:arrasto@", &["drag.js"]),
    ("@dom:quadros@", &["frames.js"]),
    ("@dom:atributos@", &["attrs.js"]),
    ("@dom:mensagens@", &["messages.js"]),
    ("@dom:cssom@", &["cssom.js"]),
    ("@dom:cripto@", &["crypto.js"]),
    ("@dom:animacoes@", &["anims.js"]),
    ("@dom:formularios@", &["forms.js"]),
    ("@dom:canvas@", &["canvas.js"]),
    ("@dom:webgl@", &["webgl.js"]),
    ("@dom:xpath@", &["xpath.js"]),
    ("@rede:fluxos@", &["streams.js"]),
    ("@rede:soquetes@", &["sockets.js"]),
    ("@midia:eme@", &["eme.js"]),
    ("@midia:controles@", &["media_ui.js"]),
    ("@midia:faixas@", &["tracks.js"]),
    ("@plataforma@", &["platform.js"]),
    ("@plataforma:pip@", &["pip.js"]),
    ("@plataforma:idb@", &["idb.js"]),
    ("@plataforma:caches@", &["caches.js"]),
    ("@plataforma:sw@", &["sw.js"]),
];

fn paste(dir: &Path, name: &str, out: &mut String) {
    let path = dir.join(name);
    println!("cargo:rerun-if-changed={}", path.display());
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
    for line in text.split_inclusive('\n') {
        let mark = line.trim_start().strip_prefix("// ").unwrap_or("");
        let part = PARTS.iter().find(|(m, _)| mark.starts_with(m));
        match part {
            Some((_, files)) => {
                for f in *files {
                    paste(dir, f, out);
                }
            }
            None => out.push_str(line),
        }
    }
}

/// As partes dividem um escopo só: de duas funções com o mesmo nome vale a
/// última, calada, e a outra parte passa a chamar a errada.
fn no_repeated_names(src: &str) {
    // Um conjunto por escopo aberto: há partes inteiras dentro de uma função
    // (`var X = (function () {`), sem recuo a mais.
    let mut seen = vec![std::collections::HashSet::new()];
    for line in src.lines() {
        // Uma linha encostada na margem abre ou fecha o de fora.
        if !line.starts_with([' ', '\t', '/']) && !line.trim().is_empty() {
            seen = vec![Default::default()];
        }
        let Some(decl) = line.strip_prefix("  ") else {
            continue;
        };
        if decl.starts_with("})(") && seen.len() > 1 {
            seen.pop();
        }
        for kind in ["function ", "async function ", "var ", "let ", "const "] {
            let Some(rest) = decl.strip_prefix(kind) else {
                continue;
            };
            let name = rest
                .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
                .next()
                .unwrap_or_default();
            let fresh = seen.last_mut().map_or(true, |s| s.insert(name));
            assert!(
                name.is_empty() || fresh,
                "prelúdio: `{name}` declarado duas vezes no mesmo escopo"
            );
        }
        let wraps = decl.starts_with("(function") || decl.contains(" (function");
        if !decl.starts_with(' ') && wraps && decl.ends_with('{') {
            seen.push(Default::default());
        }
    }
}

fn main() {
    // Sem otimização, o motor gasta mais pilha do que a thread principal tem.
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(build)
        .and_then(|t| t.join().map_err(|_| std::io::Error::other("falhou")))
        .expect("prelúdio");
}

fn build() {
    rush_js::set_stack_budget(48 << 20);
    println!("cargo:rerun-if-changed=build.rs");
    let var = |k| std::env::var_os(k).expect("variável do cargo");
    let dir = Path::new(&var("CARGO_MANIFEST_DIR")).join("src");
    let out = std::path::PathBuf::from(var("OUT_DIR"));
    let mut src = String::new();
    paste(&dir, "prelude.js", &mut src);
    no_repeated_names(&src);
    // A mesma versão que o `rush-net` manda no User-Agent.
    let src = src.replace("@versao@", env!("CARGO_PKG_VERSION"));

    let mut rt = rush_js::Runtime::new();
    let code = rt
        .compile_ready(&src, "rush:prelude.js")
        .unwrap_or_else(|e| panic!("prelúdio: {e}"))
        .expect("prelúdio com código que não se guarda");
    let extras = rt
        .compile_extras()
        .unwrap_or_else(|e| panic!("embutidos: {e}"))
        .expect("embutidos com código que não se guarda");
    let write = |name: &str, data: &[u8]| {
        std::fs::write(out.join(name), data).unwrap_or_else(|e| panic!("{name}: {e}"));
    };
    write("prelude.js", src.as_bytes());
    write("prelude.rbc", &code);
    write("extras.rbc", &extras);
}
