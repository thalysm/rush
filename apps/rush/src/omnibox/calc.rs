//! Contas, porcentagem e medidas digitadas na barra de endereço. Tudo sai
//! daqui mesmo: moedas ficam de fora, porque a cotação viria da rede.

use super::fold;

/// Texto maior que isto não é uma conta.
const MAX_LEN: usize = 200;
/// Algarismos que o resultado guarda: os de uma conta e os de uma medida.
const DIGITS: usize = 12;
const UNIT_DIGITS: usize = 7;

#[derive(Clone, Debug, PartialEq)]
pub struct Answer {
    /// A conta como foi entendida (`12 × 7`).
    pub asked: String,
    /// O resultado para ler, com pontos nos milhares.
    pub shown: String,
    /// O resultado para colar, sem eles.
    pub copy: String,
    /// É mesmo uma conta: `24/7`, `1920x1080` e `3333-4444` também podem ser
    /// uma busca.
    pub sure: bool,
}

/// O resultado de `input`, se é uma conta ou uma medida.
pub fn solve(input: &str) -> Option<Answer> {
    let t = input.trim();
    if t.len() > MAX_LEN || !t.contains(|c: char| c.is_ascii_digit()) {
        return None;
    }
    convert(t).or_else(|| sum(t))
}

// -------------------------------------------------------------- números

/// Lê um número com vírgula ou ponto. Havendo os dois, o último é o da
/// fração; um ponto só, com três algarismos depois, é o dos milhares
/// (`1.500`), como se escreve em português.
fn number(s: &str) -> Option<f64> {
    if !s.ends_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let count = |c: char| s.matches(c).count();
    let last = s.rfind([',', '.']);
    let grouped = |t: &str, sep: char| {
        let mut parts = t.split(sep);
        let first = parts.next().unwrap_or("");
        (1..=3).contains(&first.len())
            && !first.starts_with('0')
            && parts.all(|p| p.len() == 3)
            && t.chars().all(|c| c == sep || c.is_ascii_digit())
    };
    let plain = |t: &str, sep: char| t.replace(sep, "");
    let text = match (count('.'), count(','), last) {
        (0, 0, _) => s.to_string(),
        (d, c, Some(at)) if d > 0 && c > 0 => {
            let frac = s[at..].chars().next()?;
            let sep = if frac == ',' { '.' } else { ',' };
            if count(frac) != 1 || !grouped(&s[..at], sep) {
                return None;
            }
            format!("{}.{}", plain(&s[..at], sep), &s[at + 1..])
        }
        (0, 1, _) => s.replace(',', "."),
        (0, _, _) if grouped(s, ',') => plain(s, ','),
        (1.., 0, _) if grouped(s, '.') => plain(s, '.'),
        (1, 0, _) => s.to_string(),
        _ => return None,
    };
    text.parse().ok().filter(|n: &f64| n.is_finite())
}

/// `v` com até `digits` algarismos: para ler e para colar.
fn write(v: f64, digits: usize) -> (String, String) {
    // Os inteiros saem completos, até onde cabem.
    let whole = v.abs().max(1.0).log10() as usize + 1;
    let digits = digits.max(if whole <= 15 { whole } else { 0 });
    let round = format!("{:.*e}", digits - 1, v);
    let v: f64 = round.parse().unwrap_or(v);
    let v = if v == 0.0 { 0.0 } else { v };
    if v != 0.0 && !(1e-6..1e15).contains(&v.abs()) {
        let s = format!("{v:e}").replace('.', ",");
        return (s.clone(), s);
    }
    let copy = v.to_string().replace('.', ",");
    let (int, frac) = copy.split_once(',').unwrap_or((&copy, ""));
    let (sign, int) = int.strip_prefix('-').map_or(("", int), |i| ("-", i));
    let mut shown = sign.to_string();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            shown.push('.');
        }
        shown.push(c);
    }
    if !frac.is_empty() {
        shown.push(',');
        shown.push_str(frac);
    }
    (shown, copy)
}

// --------------------------------------------------------------- contas

#[derive(Clone, Copy, Debug, PartialEq)]
enum Tok {
    Num(f64),
    Op(char),
    /// `de`, em `10% de 250`.
    Of,
    Root,
}

/// Separa a conta em partes; a segunda parte é se ela só pode ser conta.
fn tokens(t: &str) -> Option<(Vec<Tok>, bool)> {
    let t = t.strip_suffix('=').unwrap_or(t);
    let mut sure = false;
    let mut out = Vec::new();
    let mut it = t.char_indices().peekable();
    let mut prev_space = false;
    while let Some((i, c)) = it.next() {
        if c.is_whitespace() {
            prev_space = true;
            continue;
        }
        let next = t[i + c.len_utf8()..].chars().next();
        let spaced = prev_space && next.is_some_and(char::is_whitespace);
        prev_space = false;
        if c.is_ascii_digit() || (matches!(c, ',' | '.') && next?.is_ascii_digit()) {
            let rest = &t[i..];
            let n = rest
                .find(|c: char| !(c.is_ascii_digit() || matches!(c, ',' | '.')))
                .unwrap_or(rest.len());
            let zero = if c.is_ascii_digit() { "" } else { "0" };
            out.push(Tok::Num(number(&format!("{zero}{}", &rest[..n]))?));
            while it.next_if(|(j, _)| *j < i + n).is_some() {}
            continue;
        }
        if c.is_alphabetic() && !matches!(c, 'x' | 'X' | 'π') {
            let rest = &t[i..];
            let n = rest
                .find(|c: char| !c.is_alphabetic())
                .unwrap_or(rest.len());
            out.push(match rest[..n].to_lowercase().as_str() {
                "de" | "of" => Tok::Of,
                "raiz" | "sqrt" => Tok::Root,
                "pi" => Tok::Num(std::f64::consts::PI),
                _ => return None,
            });
            sure = true;
            while it.next_if(|(j, _)| *j < i + n).is_some() {}
            continue;
        }
        let tok = match c {
            '+' | '*' | '^' | '%' | '(' | ')' | '×' | '·' | '÷' | '√' | 'π' => {
                sure = true;
                match c {
                    '×' | '·' => Tok::Op('*'),
                    '÷' => Tok::Op('/'),
                    '√' => Tok::Root,
                    'π' => Tok::Num(std::f64::consts::PI),
                    c => Tok::Op(c),
                }
            }
            'x' | 'X' => Tok::Op('*'),
            '-' | '−' | '/' | ':' => {
                // `25 / 12` é uma conta; `25/12` pode ser uma data.
                sure |= spaced;
                match c {
                    '-' | '−' => Tok::Op('-'),
                    _ => Tok::Op('/'),
                }
            }
            _ => return None,
        };
        out.push(tok);
    }
    Some((out, sure))
}

/// Um valor e se ele é uma porcentagem solta (`10%`).
type Val = (f64, bool);

fn plain((v, pct): Val) -> f64 {
    if pct {
        v / 100.0
    } else {
        v
    }
}

/// Descida recursiva sobre as partes. `ops` conta as contas feitas.
struct Parser<'a> {
    t: &'a [Tok],
    at: usize,
    ops: usize,
}

impl Parser<'_> {
    fn eat(&mut self, want: Tok) -> bool {
        let ok = self.t.get(self.at) == Some(&want);
        self.at += usize::from(ok);
        ok
    }

    fn sum(&mut self) -> Option<Val> {
        let mut a = self.product()?;
        loop {
            let sign = if self.eat(Tok::Op('+')) {
                1.0
            } else if self.eat(Tok::Op('-')) {
                -1.0
            } else {
                return Some(a);
            };
            let b = self.product()?;
            self.ops += 1;
            // `250 + 10%` soma dez por cento de 250.
            a = match (a, b) {
                ((x, false), (p, true)) => (x * (1.0 + sign * p / 100.0), false),
                ((x, true), (y, true)) => (x + sign * y, true),
                (a, b) => (plain(a) + sign * plain(b), false),
            };
        }
    }

    fn product(&mut self) -> Option<Val> {
        let mut a = self.signed()?;
        loop {
            let of = self.t.get(self.at) == Some(&Tok::Of);
            if self.eat(Tok::Op('*')) || of {
                // Só `10% de 250`: `3 de 10` não é uma conta.
                if of && !(a.1 && self.eat(Tok::Of)) {
                    return None;
                }
                let b = self.signed()?;
                a = (plain(a) * plain(b), false);
            } else if self.eat(Tok::Op('/')) {
                let b = self.signed()?;
                a = (plain(a) / plain(b), false);
            } else {
                return Some(a);
            }
            self.ops += 1;
        }
    }

    fn signed(&mut self) -> Option<Val> {
        if self.eat(Tok::Op('-')) {
            return self.signed().map(|(v, p)| (-v, p));
        }
        if self.eat(Tok::Op('+')) {
            return self.signed();
        }
        self.power()
    }

    fn power(&mut self) -> Option<Val> {
        let a = self.atom()?;
        if self.eat(Tok::Op('^')) {
            let b = self.signed()?;
            self.ops += 1;
            return Some((plain(a).powf(plain(b)), false));
        }
        Some(a)
    }

    fn atom(&mut self) -> Option<Val> {
        if self.eat(Tok::Root) {
            let v = plain(self.atom()?);
            self.ops += 1;
            return Some((v.sqrt(), false));
        }
        let v = if self.eat(Tok::Op('(')) {
            let v = self.sum()?;
            if !self.eat(Tok::Op(')')) {
                return None;
            }
            plain(v)
        } else {
            let Some(Tok::Num(v)) = self.t.get(self.at) else {
                return None;
            };
            self.at += 1;
            *v
        };
        Some((v, self.eat(Tok::Op('%'))))
    }
}

/// A conta escrita de um jeito só.
fn spell(t: &[Tok]) -> String {
    let mut s = String::new();
    let mut after_value = false;
    for tok in t {
        match tok {
            Tok::Num(n) if *n == std::f64::consts::PI => s.push('π'),
            Tok::Num(n) => s.push_str(&write(*n, 15).0),
            Tok::Of => s.push_str(" de "),
            Tok::Root => s.push('√'),
            Tok::Op(c @ ('(' | ')' | '%' | '^')) => s.push(*c),
            // O sinal de um número gruda nele.
            Tok::Op('-') if !after_value => s.push('−'),
            Tok::Op('+') if !after_value => {}
            Tok::Op(c) => {
                let c = match c {
                    '*' => '×',
                    '/' => '÷',
                    '-' => '−',
                    c => *c,
                };
                s.push(' ');
                s.push(c);
                s.push(' ');
            }
        }
        after_value = matches!(tok, Tok::Num(_) | Tok::Op(')' | '%'));
    }
    s
}

fn sum(t: &str) -> Option<Answer> {
    let (toks, sure) = tokens(t)?;
    let mut p = Parser {
        t: &toks,
        at: 0,
        ops: 0,
    };
    let v = plain(p.sum()?);
    let sure = sure || t.ends_with('=');
    if p.at != toks.len() || p.ops == 0 || !v.is_finite() {
        return None;
    }
    // Datas e telefones têm vários sinais.
    if !sure && p.ops > 1 {
        return None;
    }
    let (shown, copy) = write(v, DIGITS);
    Some(Answer {
        asked: spell(&toks),
        shown,
        copy,
        sure,
    })
}

// -------------------------------------------------------------- medidas

/// Unidades por grandeza: símbolo, quanto vale na unidade de base e os
/// outros nomes (sem acento, em minúsculas).
type Unit = (&'static str, f64, &'static [&'static str]);

const UNITS: &[&[Unit]] = &[
    // Comprimento (m).
    &[
        ("mm", 0.001, &["milimetro", "milimetros"]),
        ("cm", 0.01, &["centimetro", "centimetros"]),
        ("m", 1.0, &["metro", "metros", "meter", "meters"]),
        ("km", 1000.0, &["quilometro", "quilometros", "kilometers"]),
        (
            "pol",
            0.0254,
            &["polegada", "polegadas", "in", "inch", "inches", "\""],
        ),
        ("pés", 0.3048, &["pes", "pe", "ft", "foot", "feet", "'"]),
        (
            "jardas",
            0.9144,
            &["jarda", "yd", "yard", "yards", "jardas"],
        ),
        (
            "mi",
            1609.344,
            &["milha", "milhas", "mile", "miles", "milhas terrestres"],
        ),
        (
            "milhas náuticas",
            1852.0,
            &["nmi", "milha nautica", "milhas nauticas"],
        ),
    ],
    // Massa (kg).
    &[
        ("mg", 1e-6, &["miligrama", "miligramas"]),
        ("g", 0.001, &["grama", "gramas", "gram", "grams"]),
        ("kg", 1.0, &["quilo", "quilos", "quilograma", "quilogramas"]),
        ("t", 1000.0, &["tonelada", "toneladas"]),
        ("oz", 0.028349523125, &["onca", "oncas", "ounce", "ounces"]),
        (
            "lb",
            0.45359237,
            &["libra", "libras", "lbs", "pound", "pounds"],
        ),
        ("arrobas", 15.0, &["arroba", "arrobas"]),
    ],
    // Volume (L).
    &[
        ("ml", 0.001, &["mililitro", "mililitros"]),
        ("L", 1.0, &["l", "litro", "litros", "liter", "liters"]),
        ("m³", 1000.0, &["m3", "metro cubico", "metros cubicos"]),
        (
            "galões",
            3.785411784,
            &["gal", "galao", "galoes", "gallon", "gallons"],
        ),
        (
            "xícaras",
            0.24,
            &["xicara", "xicaras", "cup", "cups", "xicaras de cha"],
        ),
        (
            "colheres de sopa",
            0.015,
            &["colher de sopa", "colheres de sopa", "tbsp"],
        ),
        (
            "colheres de chá",
            0.005,
            &["colher de cha", "colheres de cha", "tsp"],
        ),
    ],
    // Área (m²).
    &[
        ("cm²", 1e-4, &["cm2", "centimetros quadrados"]),
        ("m²", 1.0, &["m2", "metro quadrado", "metros quadrados"]),
        (
            "km²",
            1e6,
            &["km2", "quilometro quadrado", "quilometros quadrados"],
        ),
        ("ha", 1e4, &["hectare", "hectares"]),
        ("acres", 4046.8564224, &["acre", "acres"]),
        (
            "pés²",
            0.09290304,
            &["ft2", "ft²", "pes2", "pes²", "pes quadrados", "sqft"],
        ),
    ],
    // Velocidade (m/s).
    &[
        ("km/h", 1.0 / 3.6, &["kmh", "kph", "quilometros por hora"]),
        ("m/s", 1.0, &["metros por segundo"]),
        ("mph", 0.44704, &["mi/h", "milhas por hora"]),
        ("nós", 1852.0 / 3600.0, &["no", "nos", "knot", "knots"]),
    ],
    // Tempo (s).
    &[
        ("ms", 0.001, &["milissegundo", "milissegundos"]),
        ("s", 1.0, &["seg", "segundo", "segundos", "seconds"]),
        ("min", 60.0, &["minuto", "minutos", "minutes"]),
        ("h", 3600.0, &["hora", "horas", "hour", "hours"]),
        ("dias", 86400.0, &["d", "dia", "dias", "day", "days"]),
        ("semanas", 604800.0, &["semana", "semanas", "week", "weeks"]),
    ],
    // Dados (byte): `k` vale 1000 e `ki`, 1024.
    &[
        ("bits", 0.125, &["bit", "bits"]),
        ("bytes", 1.0, &["b", "byte", "bytes"]),
        ("KB", 1e3, &["kb", "kilobyte", "kilobytes"]),
        ("MB", 1e6, &["mb", "megabyte", "megabytes"]),
        ("GB", 1e9, &["gb", "gigabyte", "gigabytes"]),
        ("TB", 1e12, &["tb", "terabyte", "terabytes"]),
        ("KiB", 1024.0, &["kib"]),
        ("MiB", 1048576.0, &["mib"]),
        ("GiB", 1073741824.0, &["gib"]),
        ("TiB", 1099511627776.0, &["tib"]),
        ("Mbit", 125e3, &["mbit", "megabit", "megabits"]),
        ("Gbit", 125e6, &["gbit", "gigabit", "gigabits"]),
    ],
    // Energia (J).
    &[
        ("J", 1.0, &["j", "joule", "joules"]),
        ("kJ", 1000.0, &["kj", "quilojoules"]),
        ("cal", 4.184, &["caloria", "calorias"]),
        ("kcal", 4184.0, &["quilocaloria", "quilocalorias"]),
        ("Wh", 3600.0, &["wh"]),
        ("kWh", 3.6e6, &["kwh"]),
    ],
    // Potência (W).
    &[
        ("W", 1.0, &["w", "watt", "watts"]),
        ("kW", 1000.0, &["kw", "quilowatts"]),
        ("cv", 735.49875, &["cavalo", "cavalos"]),
        ("hp", 745.6998715822702, &["horsepower"]),
    ],
    // Pressão (Pa).
    &[
        ("Pa", 1.0, &["pa", "pascal", "pascals"]),
        ("kPa", 1000.0, &["kpa"]),
        ("bar", 1e5, &["bars"]),
        ("atm", 101325.0, &["atmosfera", "atmosferas"]),
        ("psi", 6894.757293168, &["libras por polegada quadrada"]),
        ("mmHg", 133.322387415, &["mmhg"]),
    ],
];

/// Temperaturas não são só um fator: símbolo, nomes, e como ir e voltar do
/// Celsius (`c = (v - soma) / fator`).
const TEMPERATURES: &[(&str, f64, f64, &[&str])] = &[
    (
        "°C",
        1.0,
        0.0,
        &[
            "c",
            "°c",
            "celsius",
            "graus",
            "graus celsius",
            "centigrados",
        ],
    ),
    (
        "°F",
        1.8,
        32.0,
        &["f", "°f", "fahrenheit", "graus fahrenheit"],
    ),
    ("K", 1.0, 273.15, &["k", "kelvin", "kelvins"]),
];

/// `5 km em milhas`, `100 f to c`.
fn convert(t: &str) -> Option<Answer> {
    let t = fold(t.strip_suffix('=').unwrap_or(t));
    let n = t
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '-' | ',' | '.' | '+')))
        .filter(|n| *n > 0)?;
    let (sign, digits) = match t[..n].strip_prefix('-') {
        Some(d) => (-1.0, d),
        None => (1.0, &t[..n]),
    };
    let v = sign * number(digits)?;
    let words: Vec<&str> = t[n..].split_whitespace().collect();
    // `10 in in cm`: a ligação é a última que deixa uma unidade de cada lado.
    let (from, to) = (1..words.len().saturating_sub(1)).rev().find_map(|i| {
        let link = matches!(
            words[i],
            "em" | "para" | "in" | "to" | "=" | "->" | "→" | "as"
        );
        let units = || Some((words[..i].join(" "), words[i + 1..].join(" ")));
        let (a, b) = link.then(units).flatten()?;
        known(&a, &b).is_some().then_some((a, b))
    })?;
    let (a, b, out) = known(&from, &to)?;
    let r = out(v);
    let (shown, copy) = write(r, UNIT_DIGITS);
    Some(Answer {
        asked: format!("{} {a}", write(v, 15).0),
        shown: format!("{shown} {b}"),
        copy,
        sure: true,
    })
}

type Convert = Box<dyn Fn(f64) -> f64>;

/// As duas unidades, da mesma grandeza, e a conta de uma para a outra.
fn known(from: &str, to: &str) -> Option<(&'static str, &'static str, Convert)> {
    let named = |sym: &str, names: &[&str], t: &str| names.contains(&t) || fold(sym) == t;
    for kind in UNITS {
        let find = |t: &str| kind.iter().find(|(s, _, names)| named(s, names, t));
        if let (Some(a), Some(b)) = (find(from), find(to)) {
            let k = a.1 / b.1;
            return Some((a.0, b.0, Box::new(move |v| v * k)));
        }
    }
    let find = |t: &str| {
        TEMPERATURES
            .iter()
            .find(|(s, _, _, names)| named(s, names, t))
    };
    let (a, b) = (find(from)?, find(to)?);
    let (ka, za, kb, zb) = (a.1, a.2, b.1, b.2);
    Some((a.0, b.0, Box::new(move |v| (v - za) / ka * kb + zb)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(t: &str) -> String {
        solve(t).map_or_else(|| "nada".into(), |a| a.shown)
    }

    #[test]
    fn sums_follow_the_order_of_operations() {
        for (t, want) in [
            ("12*7", "84"),
            ("2+3*4", "14"),
            ("(2+3)*4", "20"),
            ("2^3^2", "512"),
            ("-2^2", "-4"),
            ("2*-3", "-6"),
            ("10/4", "2,5"),
            ("0,1+0,2", "0,3"),
            (".5+,5", "1"),
            ("7 × 6 ÷ 2", "21"),
            ("raiz(9)+√16", "7"),
            ("2*pi", "6,28318530718"),
            ("1/3", "0,333333333333"),
            ("999999*999999", "999.998.000.001"),
            ("12 x 7=", "84"),
            ("5-5", "0"),
            ("2^100", "1,26765060023e30"),
        ] {
            assert_eq!(shown(t), want, "{t}");
        }
    }

    #[test]
    fn percentages_work_as_people_say_them() {
        for (t, want) in [
            ("10% de 250", "25"),
            ("10% of 250", "25"),
            ("250 + 10%", "275"),
            ("250 - 10%", "225"),
            ("50*20%", "10"),
            ("100 + 10% + 10%", "121"),
            ("5% + 5%", "0,1"),
        ] {
            assert_eq!(shown(t), want, "{t}");
        }
    }

    #[test]
    fn numbers_are_read_as_in_portuguese() {
        for (t, want) in [
            ("1.500", 1500.0),
            ("1.500.000", 1.5e6),
            ("1.500,25", 1500.25),
            ("1,500.25", 1500.25),
            ("1,5", 1.5),
            ("1.5", 1.5),
            ("0.125", 0.125),
            ("3.1415", 3.1415),
        ] {
            assert_eq!(number(t), Some(want), "{t}");
        }
        for t in ["1.2.3", "192.168.0.1", "1,2,3", "5.", "1.50,2,3", "12.34,5"] {
            assert_eq!(number(t), None, "{t}");
        }
        let a = solve("1.500*2,5").unwrap();
        assert_eq!((a.shown.as_str(), a.copy.as_str()), ("3.750", "3750"));
        assert_eq!(a.asked, "1.500 × 2,5");
        assert_eq!(solve("3-(-2)").unwrap().asked, "3 − (−2)");
    }

    #[test]
    fn units_convert_both_ways() {
        for (t, want) in [
            ("10 km em milhas", "6,213712 mi"),
            ("10km em mi", "6,213712 mi"),
            ("5 pés para cm", "152,4 cm"),
            ("10 in in cm", "25,4 cm"),
            ("100 f em c", "37,77778 °C"),
            ("-40 celsius para fahrenheit", "-40 °F"),
            ("0 c to k", "273,15 K"),
            ("1 kg em libras", "2,204623 lb"),
            ("2,5 h em minutos", "150 min"),
            ("1 gib em mb", "1.073,742 MB"),
            ("100 km/h em m/s", "27,77778 m/s"),
            ("2 xícaras em ml", "480 ml"),
            ("1.500 m em km", "1,5 km"),
            ("1 TB em GB", "1.000 GB"),
        ] {
            assert_eq!(shown(t), want, "{t}");
        }
        assert_eq!(solve("1 TB em GB").unwrap().copy, "1000");
        // Grandezas diferentes, unidade que não existe, moeda.
        for t in ["10 km em kg", "10 gatos em cm", "10 usd em brl", "10 km"] {
            assert_eq!(solve(t), None, "{t}");
        }
    }

    #[test]
    fn what_is_not_a_sum_stays_a_search() {
        for t in [
            "",
            "gatos",
            "c++",
            "10",
            "10%",
            "+55 11 99999-9999",
            "+5511999999999",
            "127.0.0.1",
            "192.168.0.1/24",
            "3 de 10",
            "1/0",
            "2+",
            "(2+3",
            "2 3",
            "https://a.test/1+1",
            "raiz(-1)",
            "covid-19",
            "25/12/2026",
        ] {
            assert_eq!(solve(t), None, "{t}");
        }
        // Pode ser telefone, tela ou jeito de falar.
        for t in ["25/12", "3333-4444", "1920x1080", "24/7", "50-50"] {
            assert!(!solve(t).unwrap().sure, "{t}");
        }
        for t in ["12*7", "25 / 12", "1+1", "24/7=", "10% de 5", "1 km em m"] {
            assert!(solve(t).unwrap().sure, "{t}");
        }
        assert_eq!(solve(&"(".repeat(5000)), None);
        assert_eq!(solve(&format!("1{}", "+1".repeat(5000))), None);
    }
}
