//! Fusos horários com histórico: uma lista de transições por fuso, lida dos
//! dados que o próprio Windows traz para o ICU dele
//! (`%SystemRoot%\Globalization\ICU\zoneinfo64.res`, a base IANA). Ler o
//! arquivo direto custa menos de 1 ms; carregar o ICU inteiro só para saber
//! a hora local custaria perto de 20 ms por página.
//!
//! O formato (`ResB`) é o dos pacotes de recursos do ICU, descrito em
//! `icu4c/source/common/uresdata.h`; o conteúdo, em `olsontz.cpp`.

use crate::builtins::date::{civil_from_days, days_from_civil};

const DAY: i64 = 86_400;
/// Até este ano a regra de horário de verão vigente vira transições; dali em
/// diante usa-se um ano equivalente (ver [`Zone::at`]).
const LAST_YEAR: i64 = 2200;

/// Um fuso: nome IANA e as trocas de deslocamento, em segundos.
#[derive(Clone, Debug, PartialEq)]
pub struct Zone {
    pub name: String,
    /// Deslocamento (segundos a leste de UTC) antes da primeira transição.
    first: i32,
    /// (instante UTC em segundos, deslocamento a partir dele), em ordem.
    trans: Vec<(i64, i32)>,
}

/// O deslocamento num instante e o intervalo em que ele vale (ms).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    pub offset_ms: f64,
    pub from: f64,
    pub until: f64,
}

/// Quando o relógio muda dentro de um ano.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Change {
    /// 0 a 11.
    pub month: u32,
    pub day: Day,
    /// Segundos desde a meia-noite.
    pub time: i32,
    pub clock: Clock,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Day {
    /// Dia fixo do mês.
    Fixed(u32),
    /// `(dia da semana, n)`: n-ésimo do mês; negativo conta do fim.
    Nth(u32, i32),
    /// Primeiro dia da semana (0 = domingo) a partir do dia dado.
    OnOrAfter(u32, u32),
    /// Último dia da semana até o dia dado.
    OnOrBefore(u32, u32),
}

/// O relógio em que `Change::time` está escrito.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Clock {
    Wall,
    Standard,
    Utc,
}

/// Horário de verão de um ano: começo e fim, com os dois deslocamentos.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rule {
    pub start: Change,
    pub end: Change,
    pub standard: i32,
    pub daylight: i32,
}

impl Change {
    fn days(&self, year: i64) -> i64 {
        let first = days_from_civil(year, self.month, 1);
        let next = if self.month == 11 {
            days_from_civil(year + 1, 0, 1)
        } else {
            days_from_civil(year, self.month + 1, 1)
        };
        // 1/1/1970 foi quinta-feira.
        let wd = |d: i64| (d + 4).rem_euclid(7);
        match self.day {
            Day::Fixed(d) => first + d as i64 - 1,
            Day::OnOrAfter(w, d) => {
                let base = first + d as i64 - 1;
                base + (w as i64 - wd(base)).rem_euclid(7)
            }
            Day::OnOrBefore(w, d) => {
                let base = first + d as i64 - 1;
                base - (wd(base) - w as i64).rem_euclid(7)
            }
            Day::Nth(w, n) if n > 0 => {
                let d = first + (w as i64 - wd(first)).rem_euclid(7) + (n as i64 - 1) * 7;
                // "Quinto domingo" num mês de quatro é o último.
                if d >= next {
                    d - 7
                } else {
                    d
                }
            }
            Day::Nth(w, n) => {
                let last = next - 1;
                last - (wd(last) - w as i64).rem_euclid(7) + (n as i64 + 1) * 7
            }
        }
    }

    /// Instante em UTC. `before`: deslocamento que valia até ali.
    fn at(&self, year: i64, standard: i32, before: i32) -> i64 {
        let off = match self.clock {
            Clock::Wall => before,
            Clock::Standard => standard,
            Clock::Utc => 0,
        };
        self.days(year) * DAY + self.time as i64 - off as i64
    }
}

impl Rule {
    /// As duas trocas do ano, em ordem.
    pub fn year(&self, year: i64) -> [(i64, i32); 2] {
        let a = (
            self.start.at(year, self.standard, self.standard),
            self.daylight,
        );
        let b = (
            self.end.at(year, self.standard, self.daylight),
            self.standard,
        );
        if a.0 <= b.0 {
            [a, b]
        } else {
            [b, a]
        }
    }
}

/// Dias desde 1970 de uma data (`month` de 0 a 11).
pub fn days(year: i64, month: u32, day: u32) -> i64 {
    days_from_civil(year, month, day)
}

fn year_start(y: i64) -> i64 {
    days_from_civil(y, 0, 1) * DAY
}

impl Zone {
    pub fn new(name: &str, first: i32, trans: Vec<(i64, i32)>) -> Zone {
        Zone {
            name: name.into(),
            first,
            trans,
        }
    }

    /// Fuso sem transições (`seconds` a leste de UTC).
    pub fn fixed(name: &str, seconds: i32) -> Zone {
        Zone::new(name, seconds, Vec::new())
    }

    fn last_offset(&self) -> i32 {
        self.trans.last().map_or(self.first, |t| t.1)
    }

    /// Acrescenta uma troca, se ela muda alguma coisa.
    fn push(&mut self, at: i64, offset: i32) {
        if self.last_offset() != offset {
            self.trans.push((at, offset));
        }
    }

    /// Troca tudo a partir de `year` pelo que `rule(ano)` diz: a regra do
    /// ano ou, sem horário de verão, o deslocamento fixo.
    pub fn replace_from(&mut self, year: i64, rule: impl Fn(i64) -> Result<Rule, i32>) {
        // O ano começa meia-noite no relógio local, não em UTC.
        let begin = |o: i32| year_start(year) - o as i64;
        while self.trans.last().is_some_and(|t| t.0 >= begin(t.1)) {
            self.trans.pop();
        }
        for y in year..LAST_YEAR {
            match rule(y) {
                Err(o) => self.push(year_start(y) - o as i64, o),
                Ok(r) => r.year(y).into_iter().for_each(|(t, o)| self.push(t, o)),
            }
        }
    }

    /// Deslocamento em `t` (ms UTC) e até onde ele vale.
    pub fn at(&self, t: f64) -> Span {
        let secs = (t / 1000.0).floor() as i64;
        let past = year_start(LAST_YEAR - 28);
        // Depois da tabela, o ano equivalente (mesmo tamanho e mesmo dia da
        // semana em 1º de janeiro) entre os últimos 28.
        if secs >= year_start(LAST_YEAR) - DAY && self.trans.last().is_some_and(|l| l.0 >= past) {
            let (y, ..) = civil_from_days((secs + self.last_offset() as i64).div_euclid(DAY));
            let shape = |y: i64| {
                let d = days_from_civil(y, 0, 1);
                (d.rem_euclid(7), days_from_civil(y + 1, 0, 1) - d)
            };
            let same = (LAST_YEAR - 28..LAST_YEAR)
                .find(|&e| shape(e) == shape(y))
                .unwrap_or(LAST_YEAR - 28);
            let shift = ((year_start(y) - year_start(same)) * 1000) as f64;
            let s = self.table(((t - shift) / 1000.0).floor() as i64);
            // O intervalo não atravessa anos: basta para o segundo pedido.
            return Span {
                offset_ms: s.offset_ms,
                from: t,
                until: t + 1.0,
            };
        }
        self.table(secs)
    }

    fn table(&self, secs: i64) -> Span {
        let i = self.trans.partition_point(|x| x.0 <= secs);
        Span {
            offset_ms: if i == 0 {
                self.first
            } else {
                self.trans[i - 1].1
            } as f64
                * 1000.0,
            from: if i == 0 {
                f64::NEG_INFINITY
            } else {
                self.trans[i - 1].0 as f64 * 1000.0
            },
            until: match self.trans.get(i) {
                Some(n) => n.0 as f64 * 1000.0,
                // Quem ainda tem horário de verão segue por outro caminho.
                None => (year_start(LAST_YEAR) - DAY) as f64 * 1000.0,
            },
        }
    }

    /// Hora local → UTC. Hora que aconteceu duas vezes: a primeira; hora que
    /// foi pulada: conta com o deslocamento de antes da troca (ECMA-262,
    /// § 21.4.1.26).
    pub fn local_to_utc(&self, local: f64) -> f64 {
        let day = (DAY * 1000) as f64;
        let before = self.at(local - day).offset_ms;
        let after = self.at(local + day).offset_ms;
        if before == after && self.at(local - before).offset_ms == before {
            return local - before;
        }
        // Tenta os dois deslocamentos: o maior dá o instante mais cedo.
        for o in [before.max(after), before.min(after)] {
            if self.at(local - o).offset_ms == o {
                return local - o;
            }
        }
        local - before
    }

    /// Lê um fuso de `zoneinfo64.res`; o nome não distingue caixa e volta
    /// escrito como na base.
    pub fn from_icu(data: &[u8], name: &str) -> Option<Zone> {
        let r = Res::open(data)?;
        let root = r.root()?;
        let names = r.array(r.get(root, "Names")?)?;
        let zones = r.array(r.get(root, "Zones")?)?;
        // Siglas antigas que só o ICU conhece ("AST" lá é o Alasca).
        if name.len() == 3 && LEGACY.contains(&name.to_ascii_uppercase().as_str()) {
            return None;
        }
        let i = names
            .iter()
            .position(|&n| r.string(n).is_some_and(|s| s.eq_ignore_ascii_case(name)))?;
        let name = r.string(names[i])?;
        let mut z = *zones.get(i)?;
        // Nome antigo: aponta para o índice do atual.
        if z >> 28 == 7 {
            z = *zones.get((z & 0x0fff_ffff) as usize)?;
        }
        let ints = |k: &str| {
            r.get(z, k)
                .map_or_else(|| Some(Vec::new()), |v| r.int_vector(v))
        };
        let types = ints("typeOffsets")?;
        let offset = |i: usize| Some(types.get(i * 2)? + types.get(i * 2 + 1)?);
        let map = match r.get(z, "typeMap") {
            Some(m) => r.binary(m)?,
            None => &[],
        };
        let mut at: Vec<i64> = Vec::with_capacity(map.len());
        let wide = |v: Vec<i32>| -> Vec<i64> {
            v.chunks_exact(2)
                .map(|p| ((p[0] as i64) << 32) | p[1] as u32 as i64)
                .collect()
        };
        at.extend(wide(ints("transPre32")?));
        at.extend(ints("trans")?.into_iter().map(i64::from));
        at.extend(wide(ints("transPost32")?));
        let mut out = Zone::fixed(&name, offset(0)?);
        for (&t, &ty) in at.iter().zip(map) {
            out.push(t, offset(ty as usize)?);
        }
        if let Some(rule) = r.get(z, "finalRule") {
            let rule = r.get(r.get(root, "Rules")?, &r.string(rule)?)?;
            let rule = icu_rule(&r.int_vector(rule)?, r.int(r.get(z, "finalRaw")?)?)?;
            let from = r.int(r.get(z, "finalYear")?)? as i64;
            for y in from..LAST_YEAR {
                for (t, o) in rule.year(y) {
                    if out.trans.last().map_or(true, |l| l.0 < t) {
                        out.push(t, o);
                    }
                }
            }
        }
        Some(out)
    }
}

const LEGACY: [&str; 24] = [
    "ACT", "AET", "AGT", "ART", "AST", "BET", "BST", "CAT", "CNT", "CST", "CTT", "EAT", "ECT",
    "IET", "IST", "JST", "MIT", "NET", "NST", "PLT", "PNT", "PRT", "PST", "SST",
];

/// Regra final do ICU: `[mês, dia, dia da semana, hora, relógio]` do começo,
/// o mesmo do fim e o adiantamento, na codificação do `SimpleTimeZone`.
fn icu_rule(v: &[i32], raw: i32) -> Option<Rule> {
    if v.len() < 11 {
        return None;
    }
    let change = |v: &[i32]| {
        let (d, w) = (v[1], v[2]);
        let wd = (w.unsigned_abs().max(1) - 1) % 7;
        Change {
            month: v[0].clamp(0, 11) as u32,
            day: match (w, d) {
                (0, d) => Day::Fixed(d.unsigned_abs()),
                (w, d) if w > 0 => Day::Nth(wd, d),
                (_, d) if d > 0 => Day::OnOrAfter(wd, d as u32),
                (_, d) => Day::OnOrBefore(wd, d.unsigned_abs()),
            },
            time: v[3],
            clock: match v[4] {
                0 => Clock::Wall,
                1 => Clock::Standard,
                _ => Clock::Utc,
            },
        }
    };
    Some(Rule {
        start: change(&v[..5]),
        end: change(&v[5..10]),
        standard: raw,
        daylight: raw + v[10],
    })
}

/// Os nomes que o arquivo do ICU conhece.
pub fn icu_names(data: &[u8]) -> Option<Vec<String>> {
    let r = Res::open(data)?;
    let names = r.array(r.get(r.root()?, "Names")?)?;
    Some(names.iter().filter_map(|&n| r.string(n)).collect())
}

/// Nome IANA de um fuso do Windows (`"E. South America Standard Time"`)
/// numa região (`"BR"`), por `windowsZones.res` (dados do CLDR).
pub fn iana_from_windows(data: &[u8], key: &str, region: &str) -> Option<String> {
    let r = Res::open(data)?;
    let map = r.get(r.get(r.root()?, "mapTimezones")?, key)?;
    let list = r.get(map, region).or_else(|| r.get(map, "001"))?;
    // Vários separados por espaço: o primeiro é o principal.
    Some(r.string(list)?.split(' ').next()?.to_string())
}

/// Leitor do formato `ResB` (little-endian). Tudo confere limites: um
/// arquivo estranho dá `None`, nunca pânico.
struct Res<'a> {
    /// A partir da raiz (depois do cabeçalho do ICU).
    d: &'a [u8],
    /// Começo da área de unidades de 16 bits.
    units: usize,
}

impl<'a> Res<'a> {
    fn open(data: &'a [u8]) -> Option<Res<'a>> {
        let head = u16::from_le_bytes(data.get(..2)?.try_into().ok()?) as usize;
        if data.get(2..4)? != [0xda, 0x27] || data.get(12..16)? != b"ResB" {
            return None;
        }
        // Só little-endian (campo `isBigEndian`).
        if data.get(8)? != &0 {
            return None;
        }
        let mut r = Res {
            d: data.get(head..)?,
            units: 0,
        };
        r.units = r.count(8)? * 4;
        Some(r)
    }

    fn i32(&self, at: usize) -> Option<i32> {
        let b = self.d.get(at..at.checked_add(4)?)?;
        Some(i32::from_le_bytes(b.try_into().ok()?))
    }

    /// Um tamanho ou posição: não passa do próprio arquivo.
    fn count(&self, at: usize) -> Option<usize> {
        let n = usize::try_from(self.i32(at)?).ok()?;
        (n <= self.d.len()).then_some(n)
    }

    fn u16(&self, at: usize) -> Option<u16> {
        let b = self.d.get(at..at.checked_add(2)?)?;
        Some(u16::from_le_bytes(b.try_into().ok()?))
    }

    fn root(&self) -> Option<u32> {
        self.i32(0).map(|v| v as u32)
    }

    fn key_is(&self, at: usize, key: &str) -> bool {
        self.d
            .get(at..)
            .and_then(|d| d.strip_prefix(key.as_bytes()))
            .is_some_and(|d| d.first() == Some(&0))
    }

    /// Valor de `key` numa tabela.
    fn get(&self, table: u32, key: &str) -> Option<u32> {
        let off = (table & 0x0fff_ffff) as usize;
        let find = |n: usize, at: &dyn Fn(usize) -> Option<usize>| {
            (0..n).find(|&i| at(i).is_some_and(|k| self.key_is(k, key)))
        };
        match table >> 28 {
            2 => {
                let at = off * 4;
                let n = self.u16(at)? as usize;
                let i = find(n, &|i| Some(self.u16(at + 2 + i * 2)? as usize))?;
                let vals = (at + 2 + n * 2 + 3) & !3;
                self.i32(vals + i * 4).map(|v| v as u32)
            }
            4 => {
                let at = off * 4;
                let n = self.count(at)?;
                let i = find(n, &|i| self.count(at + 4 + i * 4))?;
                self.i32(at + 4 + n * 4 + i * 4).map(|v| v as u32)
            }
            5 => {
                let at = self.units + off * 2;
                let n = self.u16(at)? as usize;
                let i = find(n, &|i| Some(self.u16(at + 2 + i * 2)? as usize))?;
                Some(6 << 28 | self.u16(at + 2 + n * 2 + i * 2)? as u32)
            }
            _ => None,
        }
    }

    fn array(&self, r: u32) -> Option<Vec<u32>> {
        let off = (r & 0x0fff_ffff) as usize;
        match r >> 28 {
            8 => {
                let n = self.count(off * 4)?;
                (0..n)
                    .map(|i| self.i32(off * 4 + 4 + i * 4).map(|v| v as u32))
                    .collect()
            }
            9 => {
                let at = self.units + off * 2;
                let n = self.u16(at)? as usize;
                (0..n)
                    .map(|i| Some(6 << 28 | self.u16(at + 2 + i * 2)? as u32))
                    .collect()
            }
            _ => None,
        }
    }

    fn string(&self, r: u32) -> Option<String> {
        let off = (r & 0x0fff_ffff) as usize;
        let (at, len) = match r >> 28 {
            0 if off == 0 => return Some(String::new()),
            0 => (off * 4 + 4, self.count(off * 4)?),
            6 => {
                let at = self.units + off * 2;
                match self.u16(at)? {
                    // Tamanho escrito num substituto baixo.
                    u @ 0xdc00..=0xdfee => (at + 2, (u & 0x3ff) as usize),
                    0xdfef..=0xdfff => return None,
                    _ => {
                        let n = (0..).find(|i| self.u16(at + i * 2).map_or(true, |u| u == 0))?;
                        (at, n)
                    }
                }
            }
            _ => return None,
        };
        let units: Option<Vec<u16>> = (0..len).map(|i| self.u16(at + i * 2)).collect();
        String::from_utf16(&units?).ok()
    }

    fn int(&self, r: u32) -> Option<i32> {
        // 28 bits com sinal.
        (r >> 28 == 7).then_some(((r << 4) as i32) >> 4)
    }

    fn int_vector(&self, r: u32) -> Option<Vec<i32>> {
        let off = (r & 0x0fff_ffff) as usize * 4;
        if r >> 28 != 14 {
            return None;
        }
        if off == 0 {
            return Some(Vec::new());
        }
        (0..self.count(off)?)
            .map(|i| self.i32(off + 4 + i * 4))
            .collect()
    }

    fn binary(&self, r: u32) -> Option<&'a [u8]> {
        let off = (r & 0x0fff_ffff) as usize * 4;
        if r >> 28 != 1 {
            return None;
        }
        if off == 0 {
            return Some(&[]);
        }
        let n = self.count(off)?;
        self.d.get(off + 4..(off + 4).checked_add(n)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: i32 = 3600;

    fn utc(y: i64, m: u32, d: u32, h: i64) -> f64 {
        ((days_from_civil(y, m - 1, d) * DAY + h * 3600) * 1000) as f64
    }

    /// Nova York pela regra atual (2º domingo de março, 1º de novembro).
    fn new_york() -> Zone {
        let change = |month, day| Change {
            month,
            day: Day::OnOrAfter(0, day),
            time: 2 * H,
            clock: Clock::Wall,
        };
        let rule = Rule {
            start: change(2, 8),
            end: change(10, 1),
            standard: -5 * H,
            daylight: -4 * H,
        };
        let mut z = Zone::fixed("America/New_York", -5 * H);
        z.replace_from(2007, |_| Ok(rule));
        z
    }

    #[test]
    fn horario_de_verao_por_data() {
        let z = new_york();
        let off = |t| z.at(t).offset_ms / 3_600_000.0;
        assert_eq!(off(utc(2024, 1, 15, 12)), -5.0);
        assert_eq!(off(utc(2024, 7, 15, 12)), -4.0);
        // 10/3/2024 às 2h (7h UTC) e 3/11/2024 às 2h (6h UTC).
        assert_eq!(off(utc(2024, 3, 10, 7) - 1.0), -5.0);
        assert_eq!(off(utc(2024, 3, 10, 7)), -4.0);
        assert_eq!(off(utc(2024, 11, 3, 6) - 1.0), -4.0);
        assert_eq!(off(utc(2024, 11, 3, 6)), -5.0);
        // Depois da tabela.
        assert_eq!(off(utc(2500, 1, 15, 12)), -5.0);
        assert_eq!(off(utc(2500, 7, 15, 12)), -4.0);
    }

    #[test]
    fn hora_local_repetida_e_pulada() {
        let z = new_york();
        // 1h30 de 3/11/2024 aconteceu duas vezes: vale a primeira (-4).
        let l = utc(2024, 11, 3, 1) + 1_800_000.0;
        assert_eq!(z.local_to_utc(l), l + 4.0 * 3_600_000.0);
        // 2h30 de 10/3/2024 não existiu: conta com -5.
        let l = utc(2024, 3, 10, 2) + 1_800_000.0;
        assert_eq!(z.local_to_utc(l), l + 5.0 * 3_600_000.0);
        let l = utc(2024, 7, 1, 0);
        assert_eq!(z.local_to_utc(l), l + 4.0 * 3_600_000.0);
    }

    #[test]
    fn trocar_os_anos_finais() {
        let mut z = new_york();
        z.replace_from(2030, |_| Err(-5 * H));
        assert_eq!(z.at(utc(2029, 7, 1, 0)).offset_ms, -4.0 * 3600.0 * 1000.0);
        assert_eq!(z.at(utc(2031, 7, 1, 0)).offset_ms, -5.0 * 3600.0 * 1000.0);
    }

    #[test]
    fn dia_da_semana_no_mes() {
        let c = |day| Change {
            month: 9,
            day,
            time: 0,
            clock: Clock::Utc,
        };
        // Outubro de 2024 começa numa terça e termina numa quinta.
        let d = |day| c(day).days(2024) - days_from_civil(2024, 9, 1) + 1;
        assert_eq!(d(Day::Nth(0, 1)), 6);
        assert_eq!(d(Day::Nth(0, -1)), 27);
        assert_eq!(d(Day::Nth(0, 5)), 27);
        assert_eq!(d(Day::OnOrBefore(5, 26)), 25);
        assert_eq!(d(Day::Fixed(15)), 15);
    }

    #[test]
    fn arquivo_estranho_nao_derruba() {
        assert!(Zone::from_icu(b"", "UTC").is_none());
        let mut junk = vec![0xffu8; 400];
        junk[..4].copy_from_slice(&[32, 0, 0xda, 0x27]);
        junk[8] = 0;
        junk[12..16].copy_from_slice(b"ResB");
        assert!(Zone::from_icu(&junk, "UTC").is_none());
        assert!(iana_from_windows(&junk, "UTC", "001").is_none());
    }

    #[cfg(windows)]
    fn system(file: &str) -> Vec<u8> {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:/Windows".into());
        std::fs::read(format!("{root}/Globalization/ICU/{file}")).expect("dados do ICU")
    }

    #[cfg(windows)]
    #[test]
    fn dados_do_windows() {
        let d = system("zoneinfo64.res");
        let off = |n: &str, t| Zone::from_icu(&d, n).unwrap().at(t).offset_ms / 3_600_000.0;
        // Brasil: horário de verão até fevereiro de 2019.
        assert_eq!(off("America/Sao_Paulo", utc(2018, 12, 1, 12)), -2.0);
        assert_eq!(off("America/Sao_Paulo", utc(2018, 7, 1, 12)), -3.0);
        assert_eq!(off("America/Sao_Paulo", utc(2024, 12, 1, 12)), -3.0);
        assert_eq!(off("America/Sao_Paulo", utc(1990, 1, 15, 12)), -2.0);
        assert_eq!(off("america/new_york", utc(2024, 7, 1, 12)), -4.0);
        assert_eq!(off("US/Eastern", utc(2040, 1, 1, 12)), -5.0);
        assert_eq!(off("Europe/London", utc(2024, 7, 1, 12)), 1.0);
        assert_eq!(off("Europe/Lisbon", utc(2024, 1, 1, 12)), 0.0);
        assert_eq!(off("Asia/Kolkata", utc(2024, 1, 1, 12)), 5.5);
        assert_eq!(off("Australia/Sydney", utc(2050, 1, 1, 12)), 11.0);
        assert_eq!(off("Australia/Lord_Howe", utc(2024, 7, 1, 12)), 10.5);
        assert!(Zone::from_icu(&d, "Mars/Olympus").is_none());
        assert!(Zone::from_icu(&d, "PST").is_none());
        let w = system("windowsZones.res");
        let iana = |k: &str, r: &str| iana_from_windows(&w, k, r).unwrap();
        assert_eq!(
            iana("E. South America Standard Time", "BR"),
            "America/Sao_Paulo"
        );
        assert_eq!(iana("SA Eastern Standard Time", "BR"), "America/Fortaleza");
        assert_eq!(iana("Romance Standard Time", "ZZ"), "Europe/Paris");
    }
}
