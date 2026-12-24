//! Muda a velocidade do som sem mudar o tom, para o `playbackRate`.
//!
//! WSOLA: o som é cortado em trechos curtos, repostos mais juntos ou mais
//! separados; cada emenda procura, por perto, o ponto em que a onda mais se
//! parece com o fim do trecho anterior, e os dois se cruzam ali.

/// Trecho, emenda e busca, em segundos.
const SEQUENCE: f64 = 0.040;
const OVERLAP: f64 = 0.010;
const SEEK: f64 = 0.014;

pub struct Stretch {
    rate: f64,
    ch: usize,
    /// Em quadros (uma amostra por canal).
    sequence: usize,
    overlap: usize,
    seek: usize,
    input: Vec<f32>,
    /// Fim do trecho anterior, que a próxima emenda cruza.
    tail: Vec<f32>,
    /// Fração de quadro que o avanço inteiro deixou para trás.
    rest: f64,
    taken: u64,
    given: u64,
}

impl Stretch {
    pub fn new(sample_rate: u32, channels: usize, rate: f64) -> Stretch {
        let n = |s: f64| ((s * f64::from(sample_rate.max(8000))) as usize).max(8);
        Stretch {
            rate,
            ch: channels.max(1),
            sequence: n(SEQUENCE),
            overlap: n(OVERLAP),
            seek: n(SEEK),
            input: Vec::new(),
            tail: Vec::new(),
            rest: 0.0,
            taken: 0,
            given: 0,
        }
    }

    /// Entrega PCM intercalado e recebe o que já dá para tocar.
    pub fn push(&mut self, pcm: &[i16]) -> Vec<i16> {
        self.taken += (pcm.len() / self.ch) as u64;
        self.input.extend(pcm.iter().map(|&s| f32::from(s)));
        self.run()
    }

    fn run(&mut self) -> Vec<i16> {
        let mut out = Vec::new();
        let step = self.sequence - self.overlap;
        loop {
            let skip = step as f64 * self.rate + self.rest;
            let need = (self.sequence + self.seek).max(skip as usize);
            if self.input.len() < need * self.ch {
                break;
            }
            let at = if self.tail.is_empty() { 0 } else { self.best() };
            let piece = &self.input[at * self.ch..(at + self.sequence) * self.ch];
            let cross = self.overlap * self.ch;
            for (i, &s) in piece[..step * self.ch].iter().enumerate() {
                let v = match self.tail.get(i) {
                    Some(&t) if i < cross => {
                        let k = (i / self.ch) as f32 / self.overlap as f32;
                        t + (s - t) * k
                    }
                    _ => s,
                };
                out.push(v as i16);
            }
            self.tail = piece[step * self.ch..].to_vec();
            self.input.drain(..skip as usize * self.ch);
            self.rest = skip.fract();
        }
        self.given += (out.len() / self.ch) as u64;
        out
    }

    /// O som acabou: devolve o que falta para a duração certa.
    pub fn finish(&mut self) -> Vec<i16> {
        let total = (self.taken as f64 / self.rate) as u64;
        let left = total.saturating_sub(self.given) as usize * self.ch;
        // O fim também é esticado: silêncio atrás dele empurra o que ficou.
        let mut out = Vec::new();
        while out.len() < left {
            let more = self.input.len() + 2 * self.sequence * self.ch;
            self.input.resize(more, 0.0);
            out.extend(self.run());
        }
        out.truncate(left);
        *self = Stretch {
            input: Vec::new(),
            tail: Vec::new(),
            rest: 0.0,
            taken: 0,
            given: 0,
            ..*self
        };
        out
    }

    /// Onde, perto do começo da entrada, a onda melhor continua o `tail`.
    fn best(&self) -> usize {
        let score = |at: usize, stride: usize| {
            let (mut dot, mut norm) = (0.0f32, 1.0f32);
            let mut i = 0;
            while i < self.tail.len() {
                let s = self.input[at * self.ch + i];
                dot += s * self.tail[i];
                norm += s * s;
                i += stride;
            }
            dot / norm.sqrt()
        };
        let pick = |range: &mut dyn Iterator<Item = usize>, stride: usize| {
            range
                .map(|at| (at, score(at, stride)))
                .fold((0, f32::MIN), |a, b| if b.1 > a.1 { b } else { a })
                .0
        };
        // Primeiro de oito em oito quadros, depois um a um em volta.
        let rough = pick(&mut (0..self.seek).step_by(8), 4 * self.ch + 1);
        let from = rough.saturating_sub(8);
        pick(&mut (from..(rough + 8).min(self.seek)), 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Um tom de 440 Hz em dois canais, em pedaços de tamanho torto.
    fn play(rate: f64) -> (usize, Vec<i16>) {
        let n = 48_000;
        let tone: Vec<i16> = (0..n)
            .flat_map(|i| {
                let a = f64::from(i) * 440.0 * std::f64::consts::TAU / 48_000.0;
                let s = (a.sin() * 12_000.0) as i16;
                [s, s]
            })
            .collect();
        let mut st = Stretch::new(48_000, 2, rate);
        let mut out = Vec::new();
        for c in tone.chunks(2 * 1023) {
            out.extend(st.push(c));
        }
        out.extend(st.finish());
        (n as usize, out)
    }

    #[test]
    fn keeps_the_pitch_and_changes_the_length() {
        for rate in [0.5, 0.75, 1.25, 1.5, 2.0] {
            let (n, out) = play(rate);
            let frames = out.len() / 2;
            assert!(frames.abs_diff((n as f64 / rate) as usize) <= 1, "{rate}");
            let left: Vec<i16> = out.iter().step_by(2).copied().collect();
            let ups = left.windows(2).filter(|w| w[0] < 0 && w[1] >= 0).count();
            let hz = ups as f64 * 48_000.0 / frames as f64;
            assert!((hz - 440.0).abs() < 8.0, "{rate}: {hz} Hz");
            // O último trecho pode chegar ao fim até 29 ms antes (15 do
            // avanço, 14 da busca): dos 40 finais, 11 têm de soar.
            let end = &left[frames - 1920..];
            let loud = end.iter().filter(|s| s.abs() > 4000).count();
            assert!(loud > 400, "{rate}: o fim sumiu ({loud})");
            // Emendas sem degrau: a onda mais íngreme sobe uns 700 por quadro.
            let jump = left[..frames * 9 / 10]
                .windows(2)
                .map(|w| (i32::from(w[1]) - i32::from(w[0])).abs())
                .max();
            assert!(jump < Some(1800), "{rate}: degrau de {jump:?}");
        }
    }

    #[test]
    fn silence_and_short_input_do_not_break() {
        let mut st = Stretch::new(44_100, 1, 2.0);
        assert!(st.push(&[0; 10]).is_empty());
        assert_eq!(st.finish().len(), 5);
        assert!(st.push(&[]).is_empty());
        assert!(st.finish().is_empty());
        let zeros = st.push(&vec![0; 44_100]);
        assert!(!zeros.is_empty() && zeros.iter().all(|s| *s == 0));
    }
}
