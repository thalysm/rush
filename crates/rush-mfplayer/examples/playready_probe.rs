//! Lista o que o PlayReady desta máquina consegue tocar.
//!
//! `cargo run -p rush-mfplayer --example playready_probe`

#[cfg(windows)]
fn main() {
    let t = std::time::Instant::now();
    let r = rush_mfplayer::probe();
    println!(
        "Rush — sondagem do PlayReady ({} ms)",
        t.elapsed().as_millis()
    );
    println!(
        "fábrica de CDM (IMFMediaEngineClassFactory4): {}",
        if r.cdm_factory { "sim" } else { "não" }
    );
    println!();
    println!(
        "{:<6} {:<40} {:>7} {:>7} {:>5}",
        "codec", "tipo", "SL2000", "SL3000", "MSE"
    );
    for c in &r.codecs {
        let yn = |b: bool| if b { "sim" } else { "não" };
        println!(
            "{:<6} {:<40} {:>7} {:>7} {:>5}",
            c.codec,
            c.content_type,
            yn(c.sl2000),
            yn(c.sl3000),
            yn(c.mse)
        );
    }
    println!();
    for (ks, rb) in [
        (rush_mfplayer::PLAYREADY, "2000"),
        (rush_mfplayer::PLAYREADY_HARDWARE, "3000"),
    ] {
        println!("{ks} (robustez {rb}): {}", {
            let ok = r
                .codecs
                .iter()
                .any(|c| if rb == "3000" { c.sl3000 } else { c.sl2000 });
            if ok {
                "disponível"
            } else {
                "indisponível"
            }
        });
    }
    match r.best_avc() {
        Some(rush_mfplayer::Robustness::Hardware3000) => {
            println!("melhor nível para H.264: SL3000 (hardware)")
        }
        Some(rush_mfplayer::Robustness::Software2000) => {
            println!("melhor nível para H.264: SL2000 (software)")
        }
        None => println!("sem PlayReady para H.264"),
    }
}

#[cfg(not(windows))]
fn main() {
    println!("PlayReady só existe no Windows.");
}
