//! Edição por partes de um campo de data ou hora: `22/12/2026` é dia, mês e
//! ano, cada um com o seu valor (ou vazio). O campo só tem valor quando as
//! partes juntas formam uma data que existe; antes disso o rascunho guarda
//! o que já foi digitado.

use crate::temporal::{self, Kind, Limits, DAY, MAX_YEAR, MONTHS};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Day,
    Month,
    /// Mês por extenso (`type="month"`).
    MonthName,
    Year,
    Hour,
    Minute,
    Second,
    Milli,
    Week,
}

/// Pedaço do texto do campo: uma parte editável ou o que vai entre elas.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seg {
    pub text: String,
    /// Índice em [`Draft::parts`]; `None` num separador.
    pub part: Option<usize>,
    /// Sem valor: mostra a máscara (`dd`).
    pub empty: bool,
}

/// Data e hora de agora, no fuso da pessoa.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Clock {
    /// ms desde 1970, contados como nos valores dos campos (sem fuso).
    pub ms: i64,
}

/// O que uma tecla fez.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Typed {
    /// A tecla serviu.
    pub used: bool,
    /// A parte está completa: o foco segue para a próxima.
    pub next: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Draft {
    pub kind: Kind,
    parts: Vec<Part>,
    vals: Vec<Option<u32>>,
    /// Dígitos (ou letras do mês) já digitados na parte em foco.
    typed: String,
    /// A parte de `typed`.
    at: usize,
    /// Passo e base das setas nos minutos (`step="900"` anda de 15 em 15).
    minutes: (u32, u32),
    /// Limites do ano, pelos de `min` e `max`.
    years: (u32, u32),
}

impl Part {
    fn range(self) -> (u32, u32) {
        match self {
            Part::Day => (1, 31),
            Part::Month | Part::MonthName => (1, 12),
            Part::Year => (1, MAX_YEAR as u32),
            Part::Hour => (0, 23),
            Part::Minute | Part::Second => (0, 59),
            Part::Milli => (0, 999),
            Part::Week => (1, 53),
        }
    }

    fn digits(self) -> usize {
        match self {
            Part::Year => 6,
            Part::Milli => 3,
            _ => 2,
        }
    }

    /// Nome para quem ouve a tela.
    pub fn label(self) -> &'static str {
        match self {
            Part::Day => "Dia",
            Part::Month | Part::MonthName => "Mês",
            Part::Year => "Ano",
            Part::Hour => "Horas",
            Part::Minute => "Minutos",
            Part::Second => "Segundos",
            Part::Milli => "Milissegundos",
            Part::Week => "Semana",
        }
    }
}

impl Draft {
    /// As partes de um campo com o valor `value` (inválido ou vazio: todas
    /// em branco).
    pub fn new(kind: Kind, value: &str, lim: &Limits) -> Draft {
        let v = kind.parse(value);
        let of_day = |v: i64| v.rem_euclid(DAY);
        let odd = |unit: i64| {
            kind.has_time()
                && (lim.step.map_or(true, |s| s % unit != 0)
                    || of_day(lim.base) % unit != 0
                    || v.is_some_and(|v| of_day(v) % unit != 0))
        };
        // `step="any"` não pede segundos, só os aceita.
        let any = lim.step.is_none();
        let has = |unit: i64| {
            if any {
                v.is_some_and(|v| of_day(v) % unit != 0)
            } else {
                odd(unit)
            }
        };
        let mut parts = match kind {
            Kind::Date | Kind::DateTime => vec![Part::Day, Part::Month, Part::Year],
            Kind::Month => vec![Part::MonthName, Part::Year],
            Kind::Week => vec![Part::Week, Part::Year],
            Kind::Time => vec![],
        };
        if kind.has_time() {
            parts.extend([Part::Hour, Part::Minute]);
            let ms = has(1000);
            if ms || has(60_000) {
                parts.push(Part::Second);
            }
            if ms {
                parts.push(Part::Milli);
            }
        }
        const HOUR: i64 = 3_600_000;
        let minutes = match lim.step {
            Some(s) if s % 60_000 == 0 && HOUR % s == 0 => {
                let base = of_day(lim.base) % HOUR / 60_000;
                ((s / 60_000) as u32, (base % (s / 60_000)) as u32)
            }
            _ => (1, 0),
        };
        let year = |v: i64| match kind {
            Kind::Month => 1970 + v.div_euclid(12),
            _ => temporal::civil_from_days(v.div_euclid(DAY)).0,
        };
        let years = (
            lim.min.map_or(1, |v| year(v).max(1) as u32),
            lim.max.map_or(MAX_YEAR as u32, |v| year(v).max(1) as u32),
        );
        let mut d = Draft {
            kind,
            vals: vec![None; parts.len()],
            parts,
            typed: String::new(),
            at: 0,
            minutes,
            years: if years.0 <= years.1 {
                years
            } else {
                (1, MAX_YEAR as u32)
            },
        };
        if let Some(v) = v {
            d.fill(v);
        }
        d
    }

    fn fill(&mut self, v: i64) {
        let day = v.div_euclid(DAY);
        let t = v.rem_euclid(DAY);
        let (mut y, mut m, d) = temporal::civil_from_days(day);
        let mut week = 0;
        match self.kind {
            Kind::Month => (y, m) = (1970 + v.div_euclid(12), v.rem_euclid(12) + 1),
            Kind::Week => (y, week) = temporal::week_of(day),
            _ => {}
        }
        for (p, out) in self.parts.iter().zip(&mut self.vals) {
            let n = match p {
                Part::Day => d,
                Part::Month | Part::MonthName => m,
                Part::Year => y,
                Part::Hour => t / 3_600_000,
                Part::Minute => t / 60_000 % 60,
                Part::Second => t / 1000 % 60,
                Part::Milli => t % 1000,
                Part::Week => week,
            };
            *out = Some(n as u32);
        }
    }

    pub fn parts(&self) -> &[Part] {
        &self.parts
    }

    /// Alguma parte tem valor?
    pub fn any(&self) -> bool {
        self.vals.iter().any(Option::is_some)
    }

    /// Todas têm (a data pode não existir: 31/02).
    pub fn full(&self) -> bool {
        self.vals.iter().all(Option::is_some)
    }

    fn get(&self, p: Part) -> Option<i64> {
        let i = self.parts.iter().position(|x| *x == p)?;
        self.vals[i].map(i64::from)
    }

    /// O valor no formato do HTML; vazio se falta algo ou a data não existe.
    pub fn value(&self) -> String {
        self.number()
            .map(|v| self.kind.format(v))
            .unwrap_or_default()
    }

    fn number(&self) -> Option<i64> {
        if !self.full() {
            return None;
        }
        let n = |p| self.get(p).unwrap_or(0);
        let day = || {
            let s = format!(
                "{:04}-{:02}-{:02}",
                n(Part::Year),
                n(Part::Month),
                n(Part::Day)
            );
            Kind::Date.parse(&s)
        };
        let time =
            ((n(Part::Hour) * 60 + n(Part::Minute)) * 60 + n(Part::Second)) * 1000 + n(Part::Milli);
        match self.kind {
            Kind::Date => day(),
            Kind::Time => Some(time),
            Kind::DateTime => Some(day()? + time),
            Kind::Month => {
                let s = format!("{:04}-{:02}", n(Part::Year), n(Part::MonthName));
                Kind::Month.parse(&s)
            }
            Kind::Week => {
                let s = format!("{:04}-W{:02}", n(Part::Year), n(Part::Week));
                Kind::Week.parse(&s)
            }
        }
    }

    /// Máscara da parte sem valor.
    fn mask(&self, p: Part) -> &'static str {
        match p {
            Part::Day => "dd",
            Part::Month => "mm",
            Part::MonthName => "---------",
            Part::Year if matches!(self.kind, Kind::Date | Kind::DateTime) => "aaaa",
            Part::Year => "----",
            Part::Milli => "---",
            _ => "--",
        }
    }

    fn show(p: Part, v: u32) -> String {
        match p {
            Part::MonthName => MONTHS[(v.clamp(1, 12) - 1) as usize].to_string(),
            Part::Year => format!("{v:04}"),
            Part::Milli => format!("{v:03}"),
            _ => format!("{v:02}"),
        }
    }

    /// O que vem antes da parte `i`.
    fn before(&self, i: usize) -> &'static str {
        match self.parts[i] {
            Part::Week => "Semana ",
            _ if i == 0 => "",
            Part::Year if self.kind == Kind::Month => " de ",
            Part::Year if self.kind == Kind::Week => ", ",
            Part::Hour => " ",
            Part::Minute | Part::Second => ":",
            Part::Milli => ".",
            _ => "/",
        }
    }

    /// O texto do campo, na ordem da tela.
    pub fn segs(&self) -> Vec<Seg> {
        let mut out = Vec::new();
        for (i, p) in self.parts.iter().enumerate() {
            let sep = self.before(i);
            if !sep.is_empty() {
                out.push(Seg {
                    text: sep.into(),
                    part: None,
                    empty: false,
                });
            }
            // Um zero ainda não é um mês, mas quem digitou precisa vê-lo.
            let zero = self.at == i && self.typed.starts_with('0') && *p != Part::MonthName;
            let blank = || {
                if zero {
                    Self::show(*p, 0)
                } else {
                    self.mask(*p).into()
                }
            };
            out.push(Seg {
                text: self.vals[i].map_or_else(blank, |v| Self::show(*p, v)),
                part: Some(i),
                empty: self.vals[i].is_none(),
            });
        }
        out
    }

    /// Os textos que a parte `i` pode mostrar, para reservar a largura do
    /// maior: o campo não muda de tamanho enquanto se digita.
    pub fn widest(&self, i: usize) -> Vec<String> {
        let p = self.parts[i];
        let mut out = vec![self.mask(p).to_string()];
        match p {
            Part::MonthName => out.extend(MONTHS.map(String::from)),
            Part::Year => out.push(Self::show(p, self.years.1)),
            _ => out.push(Self::show(p, p.range().1)),
        }
        out.extend(self.vals[i].map(|v| Self::show(p, v)));
        out
    }

    /// O foco mudou de parte: o próximo dígito começa um número novo.
    pub fn leave(&mut self) {
        self.typed.clear();
    }

    /// Um caractere digitado na parte `i`.
    pub fn type_char(&mut self, i: usize, c: char) -> Typed {
        let Some(&p) = self.parts.get(i) else {
            return Typed::default();
        };
        self.at = i;
        if p == Part::MonthName && c.is_alphabetic() {
            return self.type_name(i, c);
        }
        if !c.is_ascii_digit() {
            // O separador da data ou da hora também passa adiante.
            let sep = matches!(c, '/' | '-' | '.' | ':' | ' ' | ',');
            return Typed {
                used: sep && self.vals[i].is_some(),
                next: sep && self.vals[i].is_some(),
            };
        }
        if !self.typed.bytes().all(|b| b.is_ascii_digit()) {
            self.typed.clear();
        }
        self.typed.push(c);
        let n: u32 = self.typed.parse().unwrap_or(0);
        let (min, max) = p.range();
        self.vals[i] = (n >= min).then_some(n.min(max));
        let next = self.typed.len() >= p.digits() || n * 10 > max;
        if next {
            self.typed.clear();
        }
        Typed { used: true, next }
    }

    /// Letras do mês por extenso: `d` já é dezembro; `j` é janeiro e `jul`,
    /// julho.
    fn type_name(&mut self, i: usize, c: char) -> Typed {
        let fold = |s: &str| s.to_lowercase().replace('ç', "c");
        let find = |typed: &str| {
            let t = fold(typed);
            MONTHS.iter().position(|m| fold(m).starts_with(&t))
        };
        self.typed.push(c);
        let mut hit = find(&self.typed);
        if hit.is_none() {
            self.typed = c.to_string();
            hit = find(&self.typed);
        }
        match hit {
            Some(k) => {
                self.vals[i] = Some(k as u32 + 1);
                Typed {
                    used: true,
                    next: false,
                }
            }
            None => {
                self.typed.clear();
                Typed::default()
            }
        }
    }

    /// Seta para cima (`dir` = 1) ou para baixo (-1) na parte `i`, com volta
    /// nas pontas. Vazia, começa do valor de agora.
    pub fn step(&mut self, i: usize, dir: i32, now: Clock) {
        self.typed.clear();
        let Some(&p) = self.parts.get(i) else { return };
        let (min, max) = match p {
            Part::Year => self.years,
            _ => p.range(),
        };
        let (by, base) = if p == Part::Minute {
            self.minutes
        } else {
            (1, 0)
        };
        let next = match self.vals[i] {
            None => {
                let mut today = self.clone();
                today.fill(match self.kind {
                    Kind::Time => now.ms.rem_euclid(DAY),
                    Kind::Month => {
                        let (y, m, _) = temporal::civil_from_days(now.ms.div_euclid(DAY));
                        (y - 1970) * 12 + m - 1
                    }
                    _ => now.ms,
                });
                let v = today.vals[i].unwrap_or(min).clamp(min, max);
                v - (v + by - base) % by
            }
            Some(v) => {
                let v = i64::from(v);
                let (by, base) = (i64::from(by), i64::from(base));
                // Fora do passo, a primeira seta só encaixa.
                let q = if dir > 0 {
                    (v - base).div_euclid(by) + 1
                } else {
                    -(-(v - base)).div_euclid(by) - 1
                };
                let n = base + q * by;
                let (min, max) = (i64::from(min), i64::from(max));
                let last = base + (max - base).div_euclid(by) * by;
                (if n > max {
                    min.max(base)
                } else if n < min {
                    last
                } else {
                    n
                }) as u32
            }
        };
        self.vals[i] = Some(next);
    }

    pub fn clear(&mut self, i: usize) {
        self.typed.clear();
        if let Some(v) = self.vals.get_mut(i) {
            *v = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(kind: Kind, value: &str) -> Draft {
        Draft::new(kind, value, &Limits::new(kind, None, None, None))
    }

    fn text(d: &Draft) -> String {
        d.segs().iter().map(|s| s.text.as_str()).collect()
    }

    /// Digita como a janela faz: a parte completa passa a vez.
    fn keys(d: &mut Draft, s: &str) -> usize {
        let mut i = 0;
        for c in s.chars() {
            let t = d.type_char(i, c);
            if t.next && i + 1 < d.parts().len() {
                i += 1;
                d.leave();
            }
        }
        i
    }

    #[test]
    fn masks_and_values_in_portuguese() {
        for (k, v, empty, full) in [
            (Kind::Date, "2026-12-22", "dd/mm/aaaa", "22/12/2026"),
            (Kind::Time, "14:30", "--:--", "14:30"),
            (
                Kind::DateTime,
                "2026-12-22T14:30",
                "dd/mm/aaaa --:--",
                "22/12/2026 14:30",
            ),
            (
                Kind::Month,
                "2026-12",
                "--------- de ----",
                "dezembro de 2026",
            ),
            (Kind::Week, "2026-W52", "Semana --, ----", "Semana 52, 2026"),
        ] {
            assert_eq!(text(&draft(k, "")), empty);
            let d = draft(k, v);
            assert_eq!(text(&d), full);
            assert_eq!(d.value(), v);
        }
    }

    #[test]
    fn digits_move_to_the_next_part() {
        let mut d = draft(Kind::Date, "");
        assert_eq!(keys(&mut d, "22122026"), 2);
        assert_eq!(d.value(), "2026-12-22");
        // Um dígito que não pode crescer já basta.
        let mut d = draft(Kind::Date, "");
        assert_eq!(keys(&mut d, "522026"), 2);
        assert_eq!(d.value(), "2026-02-05");
        // O separador também passa adiante.
        let mut d = draft(Kind::Date, "");
        keys(&mut d, "1/2/2026");
        assert_eq!(d.value(), "2026-02-01");
        let mut d = draft(Kind::DateTime, "2026-12-22T00:00");
        keys(&mut d, "0101");
        assert_eq!(d.value(), "2026-01-01T00:00");
        let mut d = draft(Kind::Time, "");
        keys(&mut d, "930");
        assert_eq!(d.value(), "09:30");
        // Zero sozinho ainda não é um dia.
        let mut d = draft(Kind::Date, "");
        d.type_char(0, '0');
        assert!(!d.any());
        d.type_char(0, '7');
        assert_eq!(text(&d), "07/mm/aaaa");
    }

    #[test]
    fn a_date_that_does_not_exist_has_no_value() {
        let mut d = draft(Kind::Date, "");
        keys(&mut d, "31022026");
        assert!(d.full() && d.any());
        assert_eq!(d.value(), "");
        assert_eq!(text(&d), "31/02/2026");
        let mut d = draft(Kind::Week, "2025-W52");
        d.step(0, 1, Clock::default());
        assert_eq!(d.value(), "", "2025 não tem semana 53");
    }

    #[test]
    fn month_names_by_letter() {
        let mut d = draft(Kind::Month, "");
        d.type_char(0, 'd');
        assert_eq!(text(&d), "dezembro de ----");
        for (typed, name) in [("jul", "julho"), ("marc", "março"), ("03", "março")] {
            let mut d = draft(Kind::Month, "");
            for c in typed.chars() {
                d.type_char(0, c);
            }
            assert_eq!(d.segs()[0].text, name);
        }
    }

    #[test]
    fn arrows_wrap_and_start_from_now() {
        let now = Clock {
            ms: Kind::DateTime.parse("2026-12-22T14:37").unwrap(),
        };
        let mut d = draft(Kind::Date, "2026-12-31");
        d.step(0, 1, now);
        d.step(1, 1, now);
        assert_eq!(d.value(), "2026-01-01");
        d.step(0, -1, now);
        assert_eq!(d.value(), "2026-01-31");
        let mut d = draft(Kind::Date, "");
        for i in 0..3 {
            d.step(i, 1, now);
        }
        assert_eq!(d.value(), "2026-12-22");
        let lim = Limits::new(Kind::Time, None, None, Some("900"));
        let mut d = Draft::new(Kind::Time, "10:50", &lim);
        d.step(1, 1, now);
        assert_eq!(d.value(), "10:00", "encaixa em 60, que dá a volta");
        d.step(1, 1, now);
        assert_eq!(d.value(), "10:15");
        d.step(1, -1, now);
        d.step(1, -1, now);
        assert_eq!(d.value(), "10:45");
    }

    #[test]
    fn seconds_only_when_they_matter() {
        let with = |v: &str, step: &str| {
            let l = Limits::new(Kind::Time, None, None, Some(step));
            text(&Draft::new(Kind::Time, v, &l))
        };
        assert_eq!(with("", "1"), "--:--:--");
        assert_eq!(with("", "0.001"), "--:--:--.---");
        assert_eq!(with("10:20", "any"), "10:20");
        assert_eq!(with("10:20:30.5", "60"), "10:20:30.500");
    }

    #[test]
    fn clearing_a_part_empties_the_value() {
        let mut d = draft(Kind::Date, "2026-12-22");
        d.clear(1);
        assert_eq!(
            (text(&d).as_str(), d.value()),
            ("22/mm/2026", String::new())
        );
    }
}
