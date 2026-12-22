//! Linha do tempo e custos de uma navegação no renderer.
//!
//! Sempre ligado (só marca instantes e soma durações): o relatório da
//! captura sem janela (`--shot ... --isolated`) traz uma linha
//! `desempenho:` com estes números, e `RUSH_PERF=1` imprime a mesma linha
//! no stderr do renderer quando a página fica ociosa. O script
//! `tools/perf_baseline.py` junta as linhas de várias execuções.
//!
//! "Ociosa" segue a ideia do *network idle* dos navegadores: carga
//! terminada, sem pedidos de rede nem tarefas do JS na fila, sem imagens a
//! caminho, DOM aplicado e quadro pintado, por pelo menos [`IDLE_WINDOW`]
//! seguidos. Timers agendados no futuro não contam (uma página com
//! `setInterval` também fica ociosa entre um disparo e outro).

use std::time::{Duration, Instant};

use rush_engine::LiveStats;
use rush_webapi::js_perf;

/// Quanto tempo a página precisa ficar quieta para contar como ociosa.
pub const IDLE_WINDOW: Duration = Duration::from_millis(500);

/// Página que não sossega: o retrato dos custos sai neste prazo (desde o
/// commit), para as medidas continuarem comparáveis entre execuções.
pub const SNAPSHOT_DEADLINE: Duration = Duration::from_secs(10);

pub struct NavPerf {
    /// Commit da navegação (o documento chegou ao renderer).
    start: Instant,
    /// Contadores do motor JS no commit (os da navegação são a diferença).
    js0: js_perf::Perf,
    pub first_frame: Option<f64>,
    pub loaded: Option<f64>,
    pub idle: Option<f64>,
    quiet_since: Option<Instant>,
    /// Tempo de JS da página (tarefas, timers, quadros), em ms.
    js_ms: f64,
    raster_ms: f64,
    frames: u64,
    /// Relatório tirado ao ficar ociosa (ou no prazo).
    snapshot: Option<String>,
}

impl Default for NavPerf {
    fn default() -> Self {
        NavPerf {
            start: Instant::now(),
            js0: js_perf::snapshot(),
            first_frame: None,
            loaded: None,
            idle: None,
            quiet_since: None,
            js_ms: 0.0,
            raster_ms: 0.0,
            frames: 0,
            snapshot: None,
        }
    }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

impl NavPerf {
    /// Navegação nova: zera tudo.
    pub fn reset(&mut self) {
        js_perf::reset_gc_max();
        *self = NavPerf::default();
    }

    fn since(&self, t: Instant) -> f64 {
        ms(t.saturating_duration_since(self.start))
    }

    pub fn frame(&mut self, raster: Duration) {
        self.raster_ms += ms(raster);
        self.frames += 1;
        if self.first_frame.is_none() {
            self.first_frame = Some(self.since(Instant::now()));
            crate::navlog::mark(|| "renderer: primeiro quadro".into());
        }
    }

    pub fn loaded(&mut self) {
        if self.loaded.is_none() {
            self.loaded = Some(self.since(Instant::now()));
            crate::navlog::mark(|| "renderer: carregada".into());
        }
    }

    /// Totais da navegação: JS (ms), raster (ms) e quadros.
    pub fn totals(&self) -> (f64, f64, u64) {
        (self.js_ms, self.raster_ms, self.frames)
    }

    pub fn js(&mut self, d: Duration) {
        self.js_ms += ms(d);
    }

    /// Chamado a cada volta do laço. `quiet`: carga terminada, rede e JS
    /// parados, nada a pintar. Ao ficar ociosa (ou no prazo) guarda o
    /// retrato dos custos e, com `RUSH_PERF=1`, imprime no stderr.
    pub fn observe(&mut self, quiet: bool, live: Option<&LiveStats>) {
        if self.snapshot.is_some() {
            return;
        }
        let now = Instant::now();
        if quiet {
            let since = *self.quiet_since.get_or_insert(now);
            if now.duration_since(since) >= IDLE_WINDOW {
                self.idle = Some(self.since(since));
            }
        } else {
            self.quiet_since = None;
        }
        if self.idle.is_some() || now.duration_since(self.start) >= SNAPSHOT_DEADLINE {
            let r = self.report(live);
            if std::env::var_os("RUSH_PERF").is_some() {
                eprintln!("rush --renderer: {}", r.trim_start());
            }
            self.snapshot = Some(r);
        }
    }

    /// Quando a próxima volta precisa acontecer para confirmar a ociosidade
    /// ou tirar o retrato no prazo (sem isso, o laço só acordaria no
    /// próximo timer ou em 1 s).
    pub fn wake(&self) -> Option<Instant> {
        if self.snapshot.is_some() {
            return None;
        }
        let deadline = self.start + SNAPSHOT_DEADLINE;
        Some(
            self.quiet_since
                .map_or(deadline, |t| (t + IDLE_WINDOW).min(deadline)),
        )
    }

    /// O retrato (ao ficar ociosa ou no prazo), se já houver.
    pub fn snapshot(&self) -> Option<&str> {
        self.snapshot.as_deref()
    }

    /// Uma linha com a linha do tempo (ms desde o commit) e onde o tempo
    /// foi. Os contadores de estilo e layout vêm do `Live` da página.
    pub fn report(&self, live: Option<&LiveStats>) -> String {
        let p = js_perf::snapshot();
        let b = self.js0;
        let t = |v: Option<f64>| v.map_or("—".to_string(), |v| format!("{v:.0}"));
        let parse_ms = (p.parse_us - b.parse_us) as f64 / 1000.0;
        let parse_mb = (p.parse_bytes - b.parse_bytes) as f64 / 1048576.0;
        let (style, layout) = live.map_or((0.0, 0.0), |l| (l.style_total_ms, l.layout_total_ms));
        format!(
            "  desempenho: primeiro quadro {} ms · carregada {} ms · ociosa {} ms (desde o commit) · \
             JS {:.0} ms (parser {:.1} ms em {:.2} MB · compilação {:.1} ms + {:.1} ms sob demanda em {} funções · \
             cache de bytecode {} scripts em {:.1} ms · coletor {:.1} ms em {} pausas, maior {:.1} ms) · \
             estilo {:.1} ms · layout {:.1} ms · raster {:.1} ms em {} quadros",
            t(self.first_frame),
            t(self.loaded),
            t(self.idle),
            self.js_ms,
            parse_ms,
            parse_mb,
            (p.compile_us - b.compile_us) as f64 / 1000.0,
            (p.lazy_compile_us - b.lazy_compile_us) as f64 / 1000.0,
            p.lazy_compiles - b.lazy_compiles,
            p.cache_hits - b.cache_hits,
            (p.cache_load_us - b.cache_load_us) as f64 / 1000.0,
            (p.gc_us - b.gc_us) as f64 / 1000.0,
            p.gc_count - b.gc_count,
            p.gc_max_us as f64 / 1000.0,
            style,
            layout,
            self.raster_ms,
            self.frames,
        )
    }
}
