//! Contadores de desempenho do motor (por thread).
//!
//! Cada página roda o JS numa thread só, então contadores `thread_local`
//! bastam e não custam sincronização. O embutidor lê com [`snapshot`] (por
//! exemplo, no relatório da captura sem janela) para saber quanto do tempo
//! foi parser, compilador e coletor, separado da execução.

use std::cell::Cell;
use std::time::Instant;

/// Tempos acumulados (µs) e contagens desde o início da thread.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Perf {
    /// Parser (scripts, módulos, `eval`, `new Function`).
    pub parse_us: u64,
    /// Bytes de código-fonte passados pelo parser.
    pub parse_bytes: u64,
    /// Compilador do topo de scripts e módulos.
    pub compile_us: u64,
    /// Compilação preguiçosa de funções (na primeira chamada).
    pub lazy_compile_us: u64,
    pub lazy_compiles: u64,
    /// Scripts que vieram do cache de bytecode em disco, e o tempo de ler.
    pub cache_hits: u64,
    pub cache_load_us: u64,
    /// Coletor de lixo: pausas somadas, a maior e quantas.
    pub gc_us: u64,
    pub gc_max_us: u64,
    pub gc_count: u64,
}

thread_local! {
    static PERF: Cell<Perf> = const { Cell::new(Perf {
        parse_us: 0,
        parse_bytes: 0,
        compile_us: 0,
        lazy_compile_us: 0,
        lazy_compiles: 0,
        cache_hits: 0,
        cache_load_us: 0,
        gc_us: 0,
        gc_max_us: 0,
        gc_count: 0,
    }) };
}

/// Os contadores desta thread.
pub fn snapshot() -> Perf {
    PERF.with(Cell::get)
}

/// Zera a maior pausa do coletor (começo de uma medição nova).
pub fn reset_gc_max() {
    update(|p| p.gc_max_us = 0);
}

#[inline]
pub(crate) fn update(f: impl FnOnce(&mut Perf)) {
    PERF.with(|c| {
        let mut p = c.get();
        f(&mut p);
        c.set(p);
    });
}

/// Microssegundos desde `t0`.
#[inline]
pub(crate) fn us(t0: Instant) -> u64 {
    t0.elapsed().as_micros() as u64
}
