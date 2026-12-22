//! Ícone e informações de versão dentro do `rush.exe`.

include!("../../tools/winres.rs");

fn main() {
    // Pilha da thread principal, que diagrama e roda o JavaScript das páginas
    // (1 MB no padrão do Windows). É só reserva de endereços: a memória vem
    // conforme o uso.
    if std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|e| e == "msvc") {
        println!("cargo:rustc-link-arg-bins=/STACK:67108864");
    }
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
