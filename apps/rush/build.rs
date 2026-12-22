//! Ícone e informações de versão dentro do `rush.exe`.

include!("../../tools/winres.rs");

fn main() {
    embed(
        "rush.ico",
        &Version {
            name: "rush",
            description: "Rush",
            file: "rush.exe",
        },
        None,
    );
}
