//! Mede quanto custa criar o ambiente JS de uma página:
//! `cargo run --release -p rush-webapi --example ambiente`
use rush_engine::{Resource, ResourceLoader};
use rush_webapi::{Options, WarmRuntime};
use std::sync::Arc;
use std::time::Instant;

struct Nada;
impl ResourceLoader for Nada {
    fn fetch(&self, url: &str) -> Result<Resource, String> {
        Err(url.into())
    }
    fn resolve(&self, _: &str, _: &str) -> Option<String> {
        None
    }
}

fn main() {
    for i in 0..8 {
        let t = Instant::now();
        let w = WarmRuntime::new("https://exemplo.test/", Arc::new(Nada), Options::default());
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        let t = Instant::now();
        drop(w);
        println!(
            "{i}: criar {ms:.1} ms, soltar {:.1} ms",
            t.elapsed().as_secs_f64() * 1000.0
        );
    }
}
