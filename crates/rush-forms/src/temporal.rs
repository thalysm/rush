//! Datas e horas no formato do HTML ("Dates and times"): `2026-12-22`,
//! `14:30`, `2026-12-22T14:30`, `2026-12` e `2026-W52`. Sem fuso: são
//! valores de calendário, contados em ms desde 1970 como se fossem UTC
//! (meses desde 1970 em `month`), como o `valueAsNumber`.

pub const DAY: i64 = 86_400_000;
const WEEK: i64 = 7 * DAY;
/// Último dia que um `Date` do JavaScript representa.
const MAX_DAY: i64 = 100_000_000;
pub const MAX_YEAR: i64 = 275_760;

pub const MONTHS: [&str; 12] = [
    "janeiro",
    "fevereiro",
    "março",
    "abril",
    "maio",
    "junho",
    "julho",
    "agosto",
    "setembro",
    "outubro",
    "novembro",
    "dezembro",
];

/// Os tipos de campo de data e hora.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Date,
    Time,
    DateTime,
    Month,
    Week,
}

/// Dias desde 1970-01-01 no calendário gregoriano (Howard Hinnant).
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// O inverso de [`days_from_civil`]: ano, mês e dia.
pub fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, doy - (153 * mp + 2) / 5 + 1)
}

pub fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Dia da semana (0 = domingo).
pub fn weekday(days: i64) -> i64 {
    (days + 4).rem_euclid(7)
}

/// Primeiro dia (segunda) da semana ISO `w` de `y`.
pub fn week_start(y: i64, w: i64) -> i64 {
    let j4 = days_from_civil(y, 1, 4);
    j4 - (weekday(j4) + 6) % 7 + (w - 1) * 7
}

/// Ano e semana ISO do dia.
pub fn week_of(days: i64) -> (i64, i64) {
    let monday = days - (weekday(days) + 6) % 7;
    // O ano da semana é o da quinta-feira.
    let (y, _, _) = civil_from_days(monday + 3);
    (y, (monday - week_start(y, 1)) / 7 + 1)
}

pub fn weeks_in_year(y: i64) -> i64 {
    (week_start(y + 1, 1) - week_start(y, 1)) / 7
}

fn digits(s: &str, min: usize, max: usize) -> Option<i64> {
    let ok = (min..=max).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    ok.then(|| s.parse().ok()).flatten()
}

fn year(s: &str) -> Option<i64> {
    digits(s, 4, 6).filter(|y| (1..=MAX_YEAR).contains(y))
}

fn parse_day(s: &str) -> Option<i64> {
    let mut p = s.split('-');
    let (y, m, d) = (p.next()?, p.next()?, p.next()?);
    let (y, m, d) = (year(y)?, digits(m, 2, 2)?, digits(d, 2, 2)?);
    if p.next().is_some() || !(1..=12).contains(&m) || d < 1 || d > days_in_month(y, m) {
        return None;
    }
    Some(days_from_civil(y, m, d)).filter(|d| *d <= MAX_DAY)
}

fn parse_time(s: &str) -> Option<i64> {
    let mut p = s.split(':');
    let h = digits(p.next()?, 2, 2).filter(|h| *h < 24)?;
    let m = digits(p.next()?, 2, 2).filter(|m| *m < 60)?;
    let (mut sec, mut ms) = (0, 0);
    if let Some(x) = p.next() {
        let (a, frac) = x.split_once('.').map_or((x, None), |(a, b)| (a, Some(b)));
        sec = digits(a, 2, 2).filter(|s| *s < 60)?;
        if let Some(f) = frac {
            ms = digits(f, 1, 3)? * [100, 10, 1][f.len() - 1];
        }
    }
    p.next()
        .is_none()
        .then_some(((h * 60 + m) * 60 + sec) * 1000 + ms)
}

fn day_text(days: i64) -> String {
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

/// A forma mais curta: sem segundos nem milésimos quando são zero.
fn time_text(ms: i64) -> String {
    let s = ms / 1000;
    let mut out = format!("{:02}:{:02}", s / 3600, s / 60 % 60);
    if ms % 60_000 != 0 {
        out.push_str(&format!(":{:02}", s % 60));
    }
    if ms % 1000 != 0 {
        out.push_str(format!(".{:03}", ms % 1000).trim_end_matches('0'));
    }
    out
}

impl Kind {
    /// O campo do atributo `type` (`None`: não é de data nem de hora).
    pub fn of(ty: &str) -> Option<Kind> {
        let all = [
            Kind::Date,
            Kind::Time,
            Kind::DateTime,
            Kind::Month,
            Kind::Week,
        ];
        all.into_iter().find(|k| k.name().eq_ignore_ascii_case(ty))
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::Date => "date",
            Kind::Time => "time",
            Kind::DateTime => "datetime-local",
            Kind::Month => "month",
            Kind::Week => "week",
        }
    }

    pub fn has_time(self) -> bool {
        matches!(self, Kind::Time | Kind::DateTime)
    }

    pub fn parse(self, s: &str) -> Option<i64> {
        match self {
            Kind::Date => parse_day(s).map(|d| d * DAY),
            Kind::Time => parse_time(s),
            Kind::DateTime => {
                let (d, t) = s.split_once(['T', ' '])?;
                Some(parse_day(d)? * DAY + parse_time(t)?)
            }
            Kind::Month => {
                let (y, m) = s.split_once('-')?;
                let (y, m) = (year(y)?, digits(m, 2, 2)?);
                ((1..=12).contains(&m) && (y, m) <= (MAX_YEAR, 9))
                    .then_some((y - 1970) * 12 + m - 1)
            }
            Kind::Week => {
                let (y, w) = s.split_once("-W")?;
                let (y, w) = (year(y)?, digits(w, 2, 2)?);
                (w >= 1 && w <= weeks_in_year(y)).then(|| week_start(y, w) * DAY)
            }
        }
    }

    pub fn format(self, v: i64) -> String {
        match self {
            Kind::Date => day_text(v.div_euclid(DAY)),
            Kind::Time => time_text(v.rem_euclid(DAY)),
            Kind::DateTime => {
                format!(
                    "{}T{}",
                    day_text(v.div_euclid(DAY)),
                    time_text(v.rem_euclid(DAY))
                )
            }
            Kind::Month => format!("{:04}-{:02}", 1970 + v.div_euclid(12), v.rem_euclid(12) + 1),
            Kind::Week => {
                let (y, w) = week_of(v.div_euclid(DAY));
                format!("{y:04}-W{w:02}")
            }
        }
    }

    /// Saneamento do valor: inválido vira vazio, e `datetime-local` sai
    /// normalizado. Os outros ficam como vieram (`14:30:00` continua assim).
    pub fn sanitize(self, s: &str) -> String {
        match self.parse(s) {
            Some(v) if self == Kind::DateTime => self.format(v),
            Some(_) => s.to_string(),
            None => String::new(),
        }
    }

    /// Unidade do atributo `step` e o passo padrão, no número do valor.
    fn unit(self) -> (f64, i64) {
        match self {
            Kind::Date => (DAY as f64, DAY),
            Kind::Week => (WEEK as f64, WEEK),
            Kind::Month => (1.0, 1),
            Kind::Time | Kind::DateTime => (1000.0, 60_000),
        }
    }
}

/// `min`, `max` e `step` de um campo de data ou hora.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    pub min: Option<i64>,
    pub max: Option<i64>,
    /// `None`: `step="any"`.
    pub step: Option<i64>,
    /// De onde os passos são contados.
    pub base: i64,
}

impl Limits {
    pub fn new(kind: Kind, min: Option<&str>, max: Option<&str>, step: Option<&str>) -> Limits {
        let min = min.and_then(|s| kind.parse(s));
        let max = max.and_then(|s| kind.parse(s));
        let (unit, default) = kind.unit();
        let step = match step.map(str::trim) {
            Some(s) if s.eq_ignore_ascii_case("any") => None,
            s => Some(
                s.and_then(|s| s.parse::<f64>().ok())
                    .map(|n| (n * unit).round())
                    .filter(|n| *n >= 1.0 && *n < 9e15)
                    .map_or(default, |n| n as i64),
            ),
        };
        // Semanas contam da segunda-feira 1969-12-29.
        let zero = if kind == Kind::Week { -3 * DAY } else { 0 };
        Limits {
            min,
            max,
            step,
            base: min.unwrap_or(zero),
        }
    }

    /// Só em `time` o intervalo pode dar a volta na meia-noite (22:00 às
    /// 06:00).
    fn wraps(&self, kind: Kind) -> bool {
        kind == Kind::Time && matches!((self.min, self.max), (Some(a), Some(b)) if b < a)
    }

    pub fn underflow(&self, kind: Kind, v: i64) -> bool {
        self.min.is_some_and(|m| v < m) && !(self.wraps(kind) && self.max.is_some_and(|m| v <= m))
    }

    pub fn overflow(&self, kind: Kind, v: i64) -> bool {
        self.max.is_some_and(|m| v > m) && !(self.wraps(kind) && self.min.is_some_and(|m| v >= m))
    }

    pub fn off_step(&self, v: i64) -> bool {
        self.step
            .is_some_and(|s| (v - self.base).rem_euclid(s) != 0)
    }

    /// Primeiro valor em `lo..hi` que cai num passo.
    pub fn on_step(&self, lo: i64, hi: i64) -> Option<i64> {
        let v = match self.step {
            Some(s) => lo + (self.base - lo).rem_euclid(s),
            None => lo,
        };
        (v < hi).then_some(v)
    }

    /// Primeiro valor em `lo..hi` que o seletor pode oferecer.
    pub fn first_in(&self, kind: Kind, lo: i64, hi: i64) -> Option<i64> {
        [Some(lo), self.min.filter(|m| *m > lo)]
            .into_iter()
            .flatten()
            .filter_map(|from| self.on_step(from, hi))
            .find(|v| self.allows(kind, *v))
    }

    /// O seletor pode oferecer este valor?
    pub fn allows(&self, kind: Kind, v: i64) -> bool {
        !self.underflow(kind, v) && !self.overflow(kind, v) && !self.off_step(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_picker_offers_only_what_fits() {
        let at = |s: &str| Kind::Time.parse(s).unwrap();
        let l = Limits::new(Kind::Time, Some("08:10"), Some("18:00"), Some("900"));
        let hour = |h: i64| l.first_in(Kind::Time, h * 3_600_000, (h + 1) * 3_600_000);
        assert_eq!(hour(7), None);
        assert_eq!(hour(8), Some(at("08:10")));
        assert_eq!(hour(9), Some(at("09:10")), "os passos contam do min");
        assert_eq!(hour(18), None);
        // Das 22:00 às 06:00.
        let l = Limits::new(Kind::Time, Some("22:00"), Some("06:00"), None);
        let hour = |h: i64| l.first_in(Kind::Time, h * 3_600_000, (h + 1) * 3_600_000);
        assert_eq!(hour(3), Some(at("03:00")));
        assert_eq!(hour(12), None);
        assert_eq!(hour(23), Some(at("23:00")));
    }

    #[test]
    fn calendar_round_trips() {
        for d in (-800_000..200_000).step_by(37) {
            let (y, m, day) = civil_from_days(d);
            assert_eq!(days_from_civil(y, m, day), d);
        }
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(weekday(0), 4, "1970-01-01 foi quinta");
        assert_eq!(week_of(days_from_civil(2027, 1, 1)), (2026, 53));
        assert_eq!(week_of(days_from_civil(2026, 12, 22)), (2026, 52));
        assert_eq!((weeks_in_year(2026), weeks_in_year(2025)), (53, 52));
    }

    #[test]
    fn values_follow_the_spec_formats() {
        let ok = [
            (Kind::Date, "2026-12-22", 1_797_897_600_000),
            (Kind::Date, "2024-02-29", 1_709_164_800_000),
            (Kind::Time, "14:30", 52_200_000),
            (Kind::Time, "14:30:15.25", 52_215_250),
            (Kind::DateTime, "2026-12-22T14:30", 1_797_949_800_000),
            (Kind::Month, "2026-12", 683),
            (Kind::Week, "2026-W52", 1_797_811_200_000),
            (Kind::Date, "0001-01-01", -62_135_596_800_000),
            (Kind::Date, "275760-09-13", 8_640_000_000_000_000),
        ];
        for (k, s, n) in ok {
            assert_eq!(k.parse(s), Some(n), "{s}");
            assert_eq!(k.format(n), s);
        }
        let bad = [
            (Kind::Date, "2026-02-29"),
            (Kind::Date, "2026-2-9"),
            (Kind::Date, "22/12/2026"),
            (Kind::Date, "0000-01-01"),
            (Kind::Date, "275760-09-14"),
            (Kind::Date, " 2026-12-22"),
            (Kind::Date, "2026-12-22-1"),
            (Kind::Time, "24:00"),
            (Kind::Time, "7:30"),
            (Kind::Time, "10:20:30.1234"),
            (Kind::Time, "10:20:"),
            (Kind::Month, "2026-13"),
            (Kind::Week, "2025-W53"),
            (Kind::Week, "2026-W00"),
            (Kind::DateTime, "2026-12-22"),
        ];
        for (k, s) in bad {
            assert_eq!(k.parse(s), None, "{s}");
            assert_eq!(k.sanitize(s), "");
        }
        assert_eq!(
            Kind::DateTime.sanitize("2026-12-22 14:30:00.000"),
            "2026-12-22T14:30"
        );
        assert_eq!(Kind::Time.sanitize("14:30:00"), "14:30:00");
    }

    #[test]
    fn limits_in_the_unit_of_each_type() {
        let l = Limits::new(
            Kind::Date,
            Some("2026-12-01"),
            Some("2026-12-31"),
            Some("7"),
        );
        let v = |s| Kind::Date.parse(s).unwrap();
        assert!(l.allows(Kind::Date, v("2026-12-08")));
        assert!(l.off_step(v("2026-12-09")));
        assert!(l.underflow(Kind::Date, v("2026-11-30")));
        assert!(l.overflow(Kind::Date, v("2027-01-01")));
        let t = |s| Kind::Time.parse(s).unwrap();
        let night = Limits::new(Kind::Time, Some("22:00"), Some("06:00"), Some("any"));
        assert!(night.allows(Kind::Time, t("23:10")) && night.allows(Kind::Time, t("05:00")));
        assert!(night.underflow(Kind::Time, t("12:00")) && night.overflow(Kind::Time, t("12:00")));
        assert_eq!(Limits::new(Kind::Time, None, None, None).step, Some(60_000));
        assert_eq!(
            Limits::new(Kind::Time, None, None, Some("-3")).step,
            Some(60_000)
        );
    }
}
