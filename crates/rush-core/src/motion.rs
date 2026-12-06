//! Movimento na interface: rolagem suave e o relógio de quadros.
//!
//! Tudo aqui é aritmética sobre instantes em ms (`f64`) dados por quem chama,
//! sem relógio próprio: dá para testar sem esperar e a janela decide quando
//! acordar. Sem animação em curso, nada pede quadro (CPU zero).

/// Duração da animação de uma rolada de roda ou de teclado (ms).
pub const SCROLL_MS: f64 = 160.0;
/// Rolagens de teclado (página, Home/End) são um pouco mais longas.
pub const SCROLL_PAGE_MS: f64 = 220.0;

/// Posição de rolagem animada até um alvo, com desaceleração (ease-out
/// cúbica). Eventos seguidos acumulam no alvo e reaproveitam a velocidade:
/// a nova animação parte de onde a anterior está.
#[derive(Clone, Debug, Default)]
pub struct SmoothScroll {
    pos: f32,
    from: f32,
    target: f32,
    start: f64,
    dur: f64,
    active: bool,
}

impl SmoothScroll {
    pub fn new() -> Self {
        Self::default()
    }

    /// Posição atual (a última calculada por [`SmoothScroll::tick`]).
    pub fn pos(&self) -> f32 {
        self.pos
    }

    /// Para onde a rolagem vai.
    pub fn target(&self) -> f32 {
        if self.active {
            self.target
        } else {
            self.pos
        }
    }

    pub fn animating(&self) -> bool {
        self.active
    }

    /// Vai direto para `y`, sem animação (trackpad, arrastar, nova página).
    pub fn jump(&mut self, y: f32) {
        self.pos = y;
        self.target = y;
        self.active = false;
    }

    /// Anima de onde está até `target` (limitado a `0..=max`).
    pub fn scroll_to(&mut self, target: f32, max: f32, now: f64, dur: f64) {
        let target = target.clamp(0.0, max.max(0.0));
        self.tick(now);
        if (target - self.pos).abs() < 0.5 || dur <= 0.0 {
            self.jump(target);
            return;
        }
        self.from = self.pos;
        self.target = target;
        self.start = now;
        self.dur = dur;
        self.active = true;
    }

    /// Soma `dy` ao alvo atual (rodas seguidas acumulam).
    pub fn scroll_by(&mut self, dy: f32, max: f32, now: f64, dur: f64) {
        let base = self.target();
        self.scroll_to(base + dy, max, now, dur);
    }

    /// Avança até `now` e devolve a posição.
    pub fn tick(&mut self, now: f64) -> f32 {
        if self.active {
            let t = ((now - self.start) / self.dur).clamp(0.0, 1.0) as f32;
            let k = 1.0 - (1.0 - t).powi(3);
            self.pos = self.from + (self.target - self.from) * k;
            if t >= 1.0 {
                self.pos = self.target;
                self.active = false;
            }
        }
        self.pos
    }

    /// A página encolheu: mantém posição e alvo dentro de `0..=max`.
    pub fn clamp(&mut self, max: f32) {
        let max = max.max(0.0);
        self.pos = self.pos.clamp(0.0, max);
        self.target = self.target.clamp(0.0, max);
        self.from = self.from.clamp(0.0, max);
    }
}

/// Decide quando o próximo quadro deve ser desenhado: nunca antes de um
/// intervalo de atualização da tela depois do anterior, e nunca se ninguém
/// pediu (nem com a janela escondida). Quadros caros espaçam os
/// seguintes pelo próprio custo, para uma animação pesada não tomar a
/// CPU toda.
#[derive(Clone, Debug)]
pub struct FrameClock {
    /// ms entre quadros (8,33 a 120 Hz).
    pub interval: f64,
    last: Option<f64>,
    /// Custo (ms) do último quadro.
    cost: f64,
}

impl FrameClock {
    /// Relógio para uma tela de `hz` quadros por segundo (no máximo 240).
    pub fn new(hz: f64) -> Self {
        FrameClock {
            interval: 1000.0 / hz.clamp(1.0, 240.0),
            last: None,
            cost: 0.0,
        }
    }

    /// Um quadro foi desenhado em `now`.
    pub fn frame(&mut self, now: f64) {
        self.last = Some(now);
    }

    /// O último quadro levou `ms` para ser desenhado.
    pub fn cost(&mut self, ms: f64) {
        self.cost = ms.max(0.0);
    }

    /// Quando acordar, dado o instante pedido pelas animações (`wanted`,
    /// `None` = nada animando) e se a janela está visível.
    pub fn next(&self, now: f64, wanted: Option<f64>, visible: bool) -> Option<f64> {
        let wanted = wanted.filter(|_| visible)?;
        let gap = self.interval.max(self.cost);
        let earliest = self.last.map_or(now, |l| l + gap);
        Some(wanted.max(earliest).max(now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smooth_scroll_eases_and_accumulates() {
        let mut s = SmoothScroll::new();
        s.scroll_by(100.0, 1000.0, 0.0, 100.0);
        assert!(s.animating());
        let half = s.tick(50.0);
        assert!(half > 50.0 && half < 100.0, "desacelera: {half}");
        assert_eq!(s.tick(100.0), 100.0);
        assert!(!s.animating());
        // Duas rodadas seguidas somam no alvo.
        s.scroll_by(100.0, 1000.0, 200.0, 100.0);
        s.scroll_by(100.0, 1000.0, 210.0, 100.0);
        assert_eq!(s.target(), 300.0);
        let p = s.tick(220.0);
        assert!(p > 100.0 && p < 300.0);
        assert_eq!(s.tick(400.0), 300.0);
        // Limites da página.
        s.scroll_by(1e9, 1000.0, 500.0, 100.0);
        assert_eq!(s.target(), 1000.0);
        s.scroll_to(-50.0, 1000.0, 700.0, 100.0);
        assert_eq!(s.tick(900.0), 0.0);
        s.clamp(0.0);
        assert_eq!(s.pos(), 0.0);
    }

    #[test]
    fn frame_clock_schedules_only_when_needed() {
        let mut c = FrameClock::new(60.0);
        assert_eq!(c.next(0.0, None, true), None, "ocioso: não acorda");
        assert_eq!(c.next(0.0, Some(0.0), true), Some(0.0));
        c.frame(0.0);
        // Animação contínua: no máximo um quadro por intervalo.
        let n = c.next(1.0, Some(1.0), true).unwrap();
        assert!((n - 1000.0 / 60.0).abs() < 1e-9);
        // Animação que só começa depois (atraso): acorda no início dela.
        assert_eq!(c.next(20.0, Some(500.0), true), Some(500.0));
        // Janela escondida ou minimizada: nada.
        assert_eq!(c.next(20.0, Some(20.0), false), None);
        // Quadro atrasado: desenha já.
        assert_eq!(c.next(100.0, Some(30.0), true), Some(100.0));
        // Quadro caro (40 ms): o próximo espera 40 ms.
        c.frame(100.0);
        c.cost(40.0);
        assert_eq!(c.next(101.0, Some(101.0), true), Some(140.0));
    }

    #[test]
    fn frame_clock_120hz_locks_to_8_33ms() {
        let mut c = FrameClock::new(120.0);
        assert!((c.interval - 1000.0 / 120.0).abs() < 1e-9);
        c.frame(0.0);
        c.cost(2.0);
        let n = c.next(1.0, Some(1.0), true).unwrap();
        assert!((n - 1000.0 / 120.0).abs() < 1e-9);
        // Custo de 5 ms (< 8.33 ms): continua travado em 120 Hz sem penalidade 2x.
        c.frame(10.0);
        c.cost(5.0);
        let n2 = c.next(11.0, Some(11.0), true).unwrap();
        assert!((n2 - (10.0 + 1000.0 / 120.0)).abs() < 1e-9);
    }
}
