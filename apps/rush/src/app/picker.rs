//! Seletor de um campo de data, hora ou cor: o calendário, as colunas de
//! horas e o quadro de cores, desenhados pelo navegador por cima da página
//! (como o menu de senhas, em `fill.rs`). A página só pede e recebe o valor
//! escolhido.

use rush_forms::temporal::{self, DAY, MONTHS};
use rush_forms::{color, Draft, Kind, Limits, Part};
use rush_gfx::{Gradient, GradientKind, Radii, Rect};
use rush_ipc::{PickerAnswer, PickerAsk, PickerOption};

use super::panels::panel_bg;
use super::*;

/// Entrada do painel.
const SLIDE: f32 = 0.14;
const PAD: f32 = 12.0;
/// Casa do calendário.
const CELL: (f32, f32) = (34.0, 30.0);
const HEAD: f32 = 34.0;
/// Dias da semana e nomes das colunas.
const NAMES: f32 = 22.0;
const FOOT: f32 = 36.0;
/// Coluna de horas ou minutos.
const COL_W: f32 = 48.0;
/// Linhas de uma coluna que cabem de uma vez.
const COL_ROWS: usize = 6;
/// Quadro de saturação e brilho.
const SV: (f32, f32) = (228.0, 150.0);
const HUE_H: f32 = 14.0;
const WEEK: i64 = 7 * DAY;
/// Linha do menu de um `<select>` e o respiro em cima e embaixo.
const ROW: f32 = 28.0;
const LIST_PAD: f32 = 6.0;
/// O menu mostra até tantas linhas (e o que a janela deixar).
const LIST_ROWS: usize = 14;
/// Letras digitadas com menos disto entre elas são uma busca só.
const TYPING: Duration = Duration::from_millis(1000);

#[derive(Default)]
pub(super) struct PickerUi {
    open: Option<Picker>,
    /// Campo cujo seletor o clique de agora fechou: ele não o reabre.
    closed: Option<(u64, u32)>,
}

/// O que se pode apontar no painel.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    Prev,
    Next,
    /// O mês e o ano do alto: abre a lista de meses, e nela a de anos.
    Title,
    /// Dia, semana, mês ou ano (o valor depende da vista).
    Cell(i64),
    /// Valor de uma coluna de horas.
    Time(usize, u32),
    Clear,
    Now,
    /// Quadro, matiz e código da cor.
    Square,
    Hue,
    Hex,
    /// Linha do menu.
    Row(usize),
    /// Barra de rolagem do menu.
    Bar,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum View {
    Days,
    Months,
    Years,
}

/// Onde as teclas agem.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Focus {
    Grid,
    Col(usize),
    Square,
    Hue,
    Hex,
    List,
}

/// O que fazer depois de uma tecla ou um clique.
#[derive(Clone, Debug, PartialEq)]
enum Then {
    Nothing,
    /// Manda o valor; `close` fecha o painel.
    Send {
        value: String,
        done: bool,
        close: bool,
    },
    Close,
    /// Fecha e deixa a tecla seguir para a página.
    Pass,
}

struct Calendar {
    kind: Kind,
    lim: Limits,
    view: View,
    /// Mês à mostra (meses desde janeiro do ano 0).
    month: i64,
    /// Onde o teclado está; a hora vai junto (em `month`, em meses).
    cursor: i64,
    sel: Option<i64>,
    now: i64,
    cols: Vec<Column>,
}

struct Column {
    part: Part,
    values: Vec<u32>,
    first: usize,
}

struct Tint {
    hsv: [f32; 3],
    hex: String,
    drag: Option<Act>,
}

/// O menu de um `<select>`.
struct List {
    rows: Vec<PickerOption>,
    /// A linha acesa.
    at: Option<usize>,
    first: usize,
    /// Quantas linhas cabem e a largura.
    fits: usize,
    w: f32,
    typed: (String, Instant),
    drag: bool,
}

enum Body {
    List(List),
    Calendar(Calendar),
    Color(Tint),
}

struct Picker {
    tab: TabId,
    host: u64,
    ask: PickerAsk,
    body: Body,
    focus: Focus,
    /// O teclado está em uso: mostra onde.
    keys: bool,
    hover: Option<Act>,
    /// Valor que a página tem agora.
    sent: String,
    at: Instant,
}

fn month_of(days: i64) -> i64 {
    let (y, m, _) = temporal::civil_from_days(days);
    y * 12 + m - 1
}

/// Soma meses mantendo o dia, ou o último do mês mais curto.
fn add_months(v: i64, n: i64) -> i64 {
    let (_, _, d) = temporal::civil_from_days(v.div_euclid(DAY));
    let k = month_of(v.div_euclid(DAY)) + n;
    let (y, m) = (k.div_euclid(12), k.rem_euclid(12) + 1);
    let d = d.min(temporal::days_in_month(y, m));
    temporal::days_from_civil(y, m, d) * DAY + v.rem_euclid(DAY)
}

fn unit(p: Part) -> i64 {
    match p {
        Part::Hour => 3_600_000,
        Part::Minute => 60_000,
        Part::Second => 1000,
        _ => 1,
    }
}

impl Calendar {
    fn new(kind: Kind, value: &str, lim: Limits, now_ms: i64) -> Calendar {
        // Agora, na conta do campo.
        let now = match kind {
            Kind::Date => now_ms.div_euclid(DAY) * DAY,
            Kind::DateTime => now_ms.div_euclid(60_000) * 60_000,
            Kind::Time => now_ms.rem_euclid(DAY).div_euclid(60_000) * 60_000,
            Kind::Month => month_of(now_ms.div_euclid(DAY)) - 1970 * 12,
            Kind::Week => {
                let d = now_ms.div_euclid(DAY);
                (d - (temporal::weekday(d) + 6) % 7) * DAY
            }
        };
        let sel = kind.parse(value);
        let mut cursor = sel.unwrap_or_else(|| {
            let lo = lim.min.map_or(now, |m| now.max(m));
            lim.max.map_or(lo, |m| lo.min(m))
        });
        if sel.is_none() && kind.has_time() {
            cursor = lim.on_step(cursor, cursor + DAY).unwrap_or(cursor);
            if kind == Kind::Time {
                cursor = cursor.rem_euclid(DAY);
            }
        }
        let parts = Draft::new(kind, value, &lim);
        let cols = parts
            .parts()
            .iter()
            .filter(|p| matches!(p, Part::Hour | Part::Minute | Part::Second | Part::Milli))
            .map(|&part| Column {
                part,
                values: Vec::new(),
                first: 0,
            })
            .collect();
        let mut c = Calendar {
            kind,
            lim,
            view: if kind == Kind::Month {
                View::Months
            } else {
                View::Days
            },
            month: 0,
            cursor,
            sel,
            now,
            cols,
        };
        c.show_cursor();
        c.fill_columns(true);
        c
    }

    fn has_grid(&self) -> bool {
        self.kind != Kind::Time
    }

    /// O mês do cursor à mostra.
    fn show_cursor(&mut self) {
        self.month = if self.kind == Kind::Month {
            self.cursor + 1970 * 12
        } else {
            month_of(self.cursor.div_euclid(DAY))
        };
    }

    /// `[começo, fim)` do valor `v` da coluna `i`, com as anteriores como
    /// estão.
    fn slot(&self, i: usize, v: u32) -> (i64, i64) {
        let u = unit(self.cols[i].part);
        let above = if i == 0 {
            DAY
        } else {
            unit(self.cols[i - 1].part)
        };
        let lo = self.cursor.div_euclid(above) * above + i64::from(v) * u;
        (lo, lo + u)
    }

    /// Valores das colunas: só os que caem num passo. `center` põe o
    /// escolhido no meio.
    fn fill_columns(&mut self, center: bool) {
        for i in 0..self.cols.len() {
            let max = match self.cols[i].part {
                Part::Hour => 24,
                Part::Milli => 1000,
                _ => 60,
            };
            let values: Vec<u32> = (0..max)
                .filter(|v| {
                    let (lo, hi) = self.slot(i, *v);
                    self.lim.on_step(lo, hi).is_some()
                })
                .collect();
            let at = self.at(i);
            let k = values.iter().position(|v| *v == at).unwrap_or(0);
            let c = &mut self.cols[i];
            let last = values.len().saturating_sub(COL_ROWS);
            c.values = values;
            c.first = if center {
                k.saturating_sub((COL_ROWS - 1) / 2)
            } else {
                c.first.clamp((k + 1).saturating_sub(COL_ROWS), k)
            }
            .min(last);
        }
    }

    /// O valor de agora na coluna `i`.
    fn at(&self, i: usize) -> u32 {
        let u = unit(self.cols[i].part);
        let above = if i == 0 {
            DAY
        } else {
            unit(self.cols[i - 1].part)
        };
        (self.cursor.rem_euclid(above) / u) as u32
    }

    /// O valor `v` da coluna `i`, mantendo o resto se der.
    fn with_time(&self, i: usize, v: u32) -> Option<i64> {
        let (lo, hi) = self.slot(i, v);
        let keep = lo + self.cursor.rem_euclid(hi - lo);
        if self.lim.allows(self.kind, keep) {
            return Some(keep);
        }
        self.lim.first_in(self.kind, lo, hi)
    }

    /// O que uma casa da grade escolhe, se ela pode ser escolhida.
    fn pick_of(&self, v: i64) -> Option<i64> {
        match self.kind {
            Kind::DateTime => {
                let day = v.div_euclid(DAY) * DAY;
                let keep = day + self.cursor.rem_euclid(DAY);
                if self.lim.allows(self.kind, keep) {
                    return Some(keep);
                }
                self.lim.first_in(self.kind, day, day + DAY)
            }
            _ => self.lim.allows(self.kind, v).then_some(v),
        }
    }

    /// "Hoje", "Este mês" ou "Agora".
    fn now_pick(&self) -> Option<i64> {
        if self.kind.has_time() {
            let end = if self.kind == Kind::Time {
                DAY
            } else {
                self.now + DAY
            };
            return self
                .lim
                .on_step(self.now, end)
                .filter(|v| self.lim.allows(self.kind, *v));
        }
        self.pick_of(self.now)
    }

    fn take(&mut self, v: i64) -> String {
        self.cursor = v;
        self.sel = Some(v);
        self.show_cursor();
        self.fill_columns(false);
        self.kind.format(v)
    }

    fn title(&self) -> String {
        let (y, m) = (self.month.div_euclid(12), self.month.rem_euclid(12));
        match self.view {
            View::Days => format!("{} de {y}", MONTHS[m as usize]),
            View::Months => y.to_string(),
            View::Years => {
                let a = self.first_year();
                format!("{a} a {}", a + 11)
            }
        }
    }

    fn first_year(&self) -> i64 {
        self.month.div_euclid(12).div_euclid(12) * 12
    }

    fn turn(&mut self, dir: i64) {
        let by = match self.view {
            View::Days => 1,
            View::Months => 12,
            View::Years => 144,
        };
        let max = (temporal::MAX_YEAR + 1) * 12 - 1;
        self.month = (self.month + dir * by).clamp(12, max);
    }

    /// As 42 casas: o primeiro dia à mostra (a semana do seletor de semanas
    /// começa na segunda; a do calendário, no domingo).
    fn first_day(&self) -> i64 {
        let (y, m) = (self.month.div_euclid(12), self.month.rem_euclid(12) + 1);
        let d = temporal::days_from_civil(y, m, 1);
        let lead = if self.kind == Kind::Week { 6 } else { 0 };
        d - (temporal::weekday(d) + lead) % 7
    }

    fn move_cursor(&mut self, key: NamedKey, shift: bool) -> bool {
        let day = if self.kind == Kind::Week { WEEK } else { DAY };
        let c = self.cursor;
        let next = match (self.view, key) {
            (View::Days, NamedKey::ArrowLeft) => c - day,
            (View::Days, NamedKey::ArrowRight) => c + day,
            (View::Days, NamedKey::ArrowUp) => c - WEEK,
            (View::Days, NamedKey::ArrowDown) => c + WEEK,
            (View::Days, NamedKey::PageUp | NamedKey::PageDown) => {
                let n = if shift { 12 } else { 1 };
                let sign = if key == NamedKey::PageUp { -1 } else { 1 };
                let to = add_months(c, n * sign);
                if self.kind == Kind::Week {
                    let d = to.div_euclid(DAY);
                    (d - (temporal::weekday(d) + 6) % 7) * DAY
                } else {
                    to
                }
            }
            (View::Days, NamedKey::Home | NamedKey::End) => {
                let d = c.div_euclid(DAY);
                let to = if key == NamedKey::Home {
                    1 - temporal::civil_from_days(d).2
                } else {
                    let (y, m, day) = temporal::civil_from_days(d);
                    temporal::days_in_month(y, m) - day
                };
                if self.kind == Kind::Week {
                    c
                } else {
                    c + to * DAY
                }
            }
            (view, _) => {
                // Meses e anos: a mesma grade de três colunas.
                let one = if view == View::Months { 1 } else { 12 };
                let n = match key {
                    NamedKey::ArrowLeft => -1,
                    NamedKey::ArrowRight => 1,
                    NamedKey::ArrowUp => -3,
                    NamedKey::ArrowDown => 3,
                    NamedKey::PageUp => -12,
                    NamedKey::PageDown => 12,
                    _ => return false,
                } * one;
                if self.kind == Kind::Month {
                    c + n
                } else {
                    add_months(c, n)
                }
            }
        };
        if (0..temporal::MAX_YEAR).contains(&(self.year_of(next) - 1)) {
            self.cursor = next;
            self.show_cursor();
        }
        true
    }

    fn year_of(&self, v: i64) -> i64 {
        if self.kind == Kind::Month {
            return 1970 + v.div_euclid(12);
        }
        temporal::civil_from_days(v.div_euclid(DAY)).0
    }

    /// Uma casa clicada (ou `Enter` nela).
    fn choose(&mut self, v: i64) -> Then {
        match self.view {
            View::Years => {
                self.month = v * 12 + self.month.rem_euclid(12);
                self.follow_month();
                self.view = View::Months;
                Then::Nothing
            }
            View::Months if self.kind != Kind::Month => {
                self.month = v;
                self.follow_month();
                self.view = View::Days;
                Then::Nothing
            }
            _ => match self.pick_of(v) {
                Some(v) => Then::Send {
                    value: self.take(v),
                    done: true,
                    close: self.kind != Kind::DateTime,
                },
                None => Then::Nothing,
            },
        }
    }

    /// O cursor vai para o mês à mostra.
    fn follow_month(&mut self) {
        self.cursor = if self.kind == Kind::Month {
            self.month - 1970 * 12
        } else {
            add_months(
                self.cursor,
                self.month - month_of(self.cursor.div_euclid(DAY)),
            )
        };
        if self.kind == Kind::Week {
            let d = self.cursor.div_euclid(DAY);
            self.cursor = (d - (temporal::weekday(d) + 6) % 7) * DAY;
        }
    }

    /// Tamanho da grade, com a coluna do número da semana.
    fn grid_w(&self) -> f32 {
        let extra = if self.kind == Kind::Week { 1.0 } else { 0.0 };
        CELL.0 * (7.0 + extra)
    }

    fn cols_w(&self) -> f32 {
        self.cols.len() as f32 * COL_W
    }

    fn size(&self) -> (f32, f32) {
        let mut w = PAD * 2.0 + self.cols_w();
        if self.has_grid() {
            w += self.grid_w();
            if !self.cols.is_empty() {
                w += PAD;
            }
        }
        let head = if self.has_grid() { HEAD } else { 0.0 };
        let body = NAMES + CELL.1 * 6.0;
        (w.max(150.0), PAD * 2.0 + head + body + FOOT)
    }

    /// Onde as colunas de horas começam.
    fn cols_at(&self, r: Rect) -> (f32, f32) {
        let x = if self.has_grid() {
            r.x + PAD * 2.0 + self.grid_w()
        } else {
            r.x + (r.w - self.cols_w()) / 2.0
        };
        let y = r.y + PAD + if self.has_grid() { HEAD } else { 0.0 } + NAMES;
        (x, y)
    }

    fn areas(&self, r: Rect) -> Vec<(Rect, Act)> {
        let mut out = Vec::new();
        let (x, y) = (r.x + PAD, r.y + PAD);
        if self.has_grid() {
            let gw = self.grid_w();
            out.push((Rect::new(x, y, gw - 64.0, 26.0), Act::Title));
            out.push((Rect::new(x + gw - 60.0, y, 28.0, 26.0), Act::Prev));
            out.push((Rect::new(x + gw - 28.0, y, 28.0, 26.0), Act::Next));
            let top = y + HEAD;
            match self.view {
                View::Days => {
                    let first = self.first_day();
                    let top = top + NAMES;
                    for row in 0..6 {
                        let ry = top + row as f32 * CELL.1;
                        if self.kind == Kind::Week {
                            // A semana inteira é uma casa só.
                            let d = first + row * 7;
                            out.push((Rect::new(x, ry, gw, CELL.1), Act::Cell(d * DAY)));
                            continue;
                        }
                        for k in 0..7 {
                            let d = first + row * 7 + k;
                            let cx = x + k as f32 * CELL.0;
                            out.push((Rect::new(cx, ry, CELL.0, CELL.1), Act::Cell(d * DAY)));
                        }
                    }
                }
                View::Months | View::Years => {
                    let (cw, ch) = (gw / 3.0, (NAMES + CELL.1 * 6.0) / 4.0);
                    for k in 0..12 {
                        let v = match (self.view, self.kind) {
                            (View::Years, _) => self.first_year() + k,
                            (_, Kind::Month) => self.month.div_euclid(12) * 12 + k - 1970 * 12,
                            _ => self.month.div_euclid(12) * 12 + k,
                        };
                        let c =
                            Rect::new(x + (k % 3) as f32 * cw, top + (k / 3) as f32 * ch, cw, ch);
                        if self.view == View::Months || (1..=temporal::MAX_YEAR).contains(&v) {
                            out.push((c, Act::Cell(v)));
                        }
                    }
                }
            }
        }
        let (cx, cy) = self.cols_at(r);
        for (i, c) in self.cols.iter().enumerate() {
            for (k, v) in c.values.iter().skip(c.first).take(COL_ROWS).enumerate() {
                let ry = cy + k as f32 * CELL.1;
                let x = cx + i as f32 * COL_W;
                out.push((Rect::new(x, ry, COL_W, CELL.1), Act::Time(i, *v)));
            }
        }
        let fy = r.bottom() - PAD - 26.0;
        let half = (r.w - PAD * 2.0) / 2.0;
        out.push((Rect::new(x, fy, half.min(80.0), 26.0), Act::Clear));
        let nw = half.min(110.0);
        out.push((Rect::new(r.right() - PAD - nw, fy, nw, 26.0), Act::Now));
        out
    }

    fn now_label(&self) -> &'static str {
        match self.kind {
            Kind::Date => "Hoje",
            Kind::Month => "Este mês",
            Kind::Week => "Esta semana",
            Kind::Time | Kind::DateTime => "Agora",
        }
    }
}

impl Tint {
    fn new(value: &str) -> Tint {
        let c = color::parse(value).unwrap_or([0; 3]);
        Tint {
            hsv: color::to_hsv(c),
            hex: color::format(c),
            drag: None,
        }
    }

    fn set(&mut self, hsv: [f32; 3]) -> String {
        self.hsv = [
            hsv[0].clamp(0.0, 359.99),
            hsv[1].clamp(0.0, 1.0),
            hsv[2].clamp(0.0, 1.0),
        ];
        self.hex = color::format(color::from_hsv(self.hsv));
        self.hex.clone()
    }

    /// Texto novo no código; a cor só muda quando ele fica completo.
    fn type_hex(&mut self, text: &str) -> Option<String> {
        let digits: String = text
            .chars()
            .filter(char::is_ascii_hexdigit)
            .take(6)
            .collect();
        self.hex = format!("#{digits}");
        let c = color::parse(&self.hex)?;
        self.hsv = color::to_hsv(c);
        Some(color::format(c))
    }

    fn size() -> (f32, f32) {
        (SV.0 + PAD * 2.0, SV.1 + HUE_H + 30.0 + PAD * 4.0)
    }

    fn areas(r: Rect) -> Vec<(Rect, Act)> {
        let sq = Rect::new(r.x + PAD, r.y + PAD, SV.0, SV.1);
        let hue = Rect::new(sq.x, sq.bottom() + PAD, SV.0, HUE_H);
        let hex = Rect::new(sq.x + 42.0, hue.bottom() + PAD, 110.0, 30.0);
        vec![(sq, Act::Square), (hue, Act::Hue), (hex, Act::Hex)]
    }

    /// Ponteiro em `(x, y)` com `part` presa.
    fn point(&mut self, part: Act, r: Rect, x: f32, y: f32) -> String {
        let (fx, fy) = ((x - r.x) / r.w, (y - r.y) / r.h);
        let [h, s, v] = self.hsv;
        match part {
            Act::Square => self.set([h, fx, 1.0 - fy]),
            Act::Hue => self.set([fx * 360.0, s, v]),
            _ => self.hex.clone(),
        }
    }
}

impl List {
    fn new(rows: Vec<PickerOption>) -> List {
        let free = |o: &PickerOption| !o.disabled;
        let at = rows.iter().position(|o| o.selected);
        let mut l = List {
            at: at.or_else(|| rows.iter().position(free)),
            fits: LIST_ROWS.min(rows.len()).max(1),
            rows,
            first: 0,
            w: 120.0,
            typed: (String::new(), Instant::now()),
            drag: false,
        };
        l.fit(LIST_ROWS);
        l
    }

    /// Só `n` linhas cabem na janela; a acesa vai para o meio.
    fn fit(&mut self, n: usize) {
        self.fits = n.clamp(1, LIST_ROWS).min(self.rows.len().max(1));
        let at = self.at.unwrap_or(0);
        self.first = at
            .saturating_sub((self.fits - 1) / 2)
            .min(self.last_first());
    }

    fn last_first(&self) -> usize {
        self.rows.len().saturating_sub(self.fits)
    }

    fn scrolls(&self) -> bool {
        self.rows.len() > self.fits
    }

    fn size(&self) -> (f32, f32) {
        (self.w, self.fits as f32 * ROW + LIST_PAD * 2.0)
    }

    fn areas(&self, r: Rect) -> Vec<(Rect, Act)> {
        let bar = if self.scrolls() { 12.0 } else { 0.0 };
        let mut v = Vec::new();
        if bar > 0.0 {
            let h = r.h - LIST_PAD * 2.0;
            v.push((Rect::new(r.right() - bar, r.y + LIST_PAD, bar, h), Act::Bar));
        }
        for k in 0..self.fits {
            let i = self.first + k;
            if self.rows.get(i).is_some_and(|o| !o.disabled) {
                let y = r.y + LIST_PAD + k as f32 * ROW;
                v.push((Rect::new(r.x + 4.0, y, r.w - 8.0 - bar, ROW), Act::Row(i)));
            }
        }
        v
    }

    /// O polegar da barra.
    fn thumb(&self, r: Rect) -> Rect {
        let h = r.h - LIST_PAD * 2.0;
        let n = self.rows.len().max(1) as f32;
        let th = (h * self.fits as f32 / n).max(24.0).min(h);
        let k = self.first as f32 / self.last_first().max(1) as f32;
        Rect::new(r.right() - 9.0, r.y + LIST_PAD + k * (h - th), 5.0, th)
    }

    /// O ponteiro segura a barra em `y`.
    fn drag_to(&mut self, r: Rect, y: f32) {
        let t = self.thumb(r);
        let room = (r.h - LIST_PAD * 2.0 - t.h).max(1.0);
        let k = ((y - r.y - LIST_PAD - t.h / 2.0) / room).clamp(0.0, 1.0);
        self.first = (k * self.last_first() as f32).round() as usize;
    }

    fn scroll(&mut self, by: i64) {
        self.first = (self.first as i64 + by).clamp(0, self.last_first() as i64) as usize;
    }

    /// Acende a linha `i` e a deixa à vista.
    fn go(&mut self, i: usize) {
        self.at = Some(i);
        self.first = self.first.clamp((i + 1).saturating_sub(self.fits), i);
        // O nome do grupo aparece junto com a primeira opção dele.
        if i == self.first && i > 0 && self.rows[i - 1].group && self.fits > 1 {
            self.first -= 1;
        }
    }

    fn step(&mut self, key: NamedKey) -> bool {
        let free: Vec<usize> = (0..self.rows.len())
            .filter(|i| !self.rows[*i].disabled)
            .collect();
        let Some(last) = free.len().checked_sub(1) else {
            return true;
        };
        let k = self.at.and_then(|a| free.iter().position(|i| *i == a));
        let page = self.fits.saturating_sub(1).max(1);
        let to = match key {
            NamedKey::ArrowDown => k.map_or(0, |k| (k + 1).min(last)),
            NamedKey::ArrowUp => k.map_or(last, |k| k.saturating_sub(1)),
            NamedKey::PageDown => (k.unwrap_or(0) + page).min(last),
            NamedKey::PageUp => k.unwrap_or(0).saturating_sub(page),
            NamedKey::Home => 0,
            NamedKey::End => last,
            _ => return false,
        };
        self.go(free[to]);
        true
    }

    /// Busca pelas letras: a mesma repetida anda entre as que começam nela.
    fn type_text(&mut self, text: &str) {
        let now = Instant::now();
        if now - self.typed.1 > TYPING {
            self.typed.0.clear();
        }
        self.typed.1 = now;
        self.typed.0.push_str(&text.to_lowercase());
        let all = &self.typed.0;
        let Some(first) = all.chars().next() else {
            return;
        };
        let same = all.chars().all(|c| c == first);
        let want = if same { first.to_string() } else { all.clone() };
        let n = self.rows.len();
        let from = self.at.map_or(0, |a| if same { a + 1 } else { a });
        let hit = (0..n).map(|d| (from + d) % n).find(|&i| {
            let o = &self.rows[i];
            !o.disabled && o.label.to_lowercase().starts_with(&want)
        });
        if let Some(i) = hit {
            self.go(i);
        }
    }

    fn choose(&self, i: Option<usize>) -> Then {
        match i.and_then(|i| self.rows.get(i)).filter(|o| !o.disabled) {
            Some(o) => Then::Send {
                value: o.id.to_string(),
                done: true,
                close: true,
            },
            None => Then::Close,
        }
    }
}

impl Picker {
    fn new(tab: TabId, host: u64, mut ask: PickerAsk, now_ms: i64) -> Option<Picker> {
        let text = |s: &str| (!s.is_empty()).then(|| s.to_string());
        let (body, focus) = match Kind::of(&ask.kind) {
            Some(kind) => {
                let (min, max, step) = (text(&ask.min), text(&ask.max), text(&ask.step));
                let lim = Limits::new(kind, min.as_deref(), max.as_deref(), step.as_deref());
                let c = Calendar::new(kind, &ask.value, lim, now_ms);
                let focus = if c.has_grid() {
                    Focus::Grid
                } else {
                    Focus::Col(0)
                };
                (Body::Calendar(c), focus)
            }
            None if ask.kind == "select" => {
                let rows = std::mem::take(&mut ask.options);
                (Body::List(List::new(rows)), Focus::List)
            }
            None if ask.kind == "color" => (Body::Color(Tint::new(&ask.value)), Focus::Square),
            None => return None,
        };
        Some(Picker {
            tab,
            host,
            sent: ask.value.clone(),
            ask,
            body,
            focus,
            keys: false,
            hover: None,
            at: Instant::now(),
        })
    }

    fn size(&self) -> (f32, f32) {
        match &self.body {
            Body::Calendar(c) => c.size(),
            Body::List(l) => l.size(),
            Body::Color(_) => Tint::size(),
        }
    }

    fn areas(&self, r: Rect) -> Vec<(Rect, Act)> {
        match &self.body {
            Body::Calendar(c) => c.areas(r),
            Body::List(l) => l.areas(r),
            Body::Color(_) => Tint::areas(r),
        }
    }

    /// Os lugares por onde `Tab` passa.
    fn stops(&self) -> Vec<Focus> {
        match &self.body {
            Body::Calendar(c) => {
                let grid = c.has_grid().then_some(Focus::Grid);
                grid.into_iter()
                    .chain((0..c.cols.len()).map(Focus::Col))
                    .collect()
            }
            Body::Color(_) => vec![Focus::Square, Focus::Hue, Focus::Hex],
            Body::List(_) => vec![Focus::List],
        }
    }

    fn press(&mut self, r: Rect, x: f32, y: f32) -> Then {
        self.keys = false;
        let Some((at, act)) = self.areas(r).into_iter().find(|a| a.0.contains(x, y)) else {
            return Then::Nothing;
        };
        match &mut self.body {
            Body::List(l) => match act {
                Act::Row(i) => l.choose(Some(i)),
                Act::Bar => {
                    l.drag = true;
                    l.drag_to(r, y);
                    Then::Nothing
                }
                _ => Then::Nothing,
            },
            Body::Calendar(c) => match act {
                Act::Prev | Act::Next => {
                    c.turn(if act == Act::Prev { -1 } else { 1 });
                    Then::Nothing
                }
                Act::Title => {
                    c.view = match c.view {
                        View::Days => View::Months,
                        View::Months => View::Years,
                        View::Years if c.kind == Kind::Month => View::Months,
                        View::Years => View::Days,
                    };
                    Then::Nothing
                }
                Act::Cell(v) => {
                    self.focus = Focus::Grid;
                    c.choose(v)
                }
                Act::Time(i, v) => {
                    self.focus = Focus::Col(i);
                    c.with_time(i, v).map_or(Then::Nothing, |t| Then::Send {
                        value: c.take(t),
                        done: true,
                        close: false,
                    })
                }
                Act::Clear => Then::Send {
                    value: String::new(),
                    done: true,
                    close: true,
                },
                Act::Now => c.now_pick().map_or(Then::Nothing, |v| Then::Send {
                    value: c.take(v),
                    done: true,
                    close: true,
                }),
                _ => Then::Nothing,
            },
            Body::Color(t) => match act {
                Act::Square | Act::Hue => {
                    self.focus = if act == Act::Hue {
                        Focus::Hue
                    } else {
                        Focus::Square
                    };
                    t.drag = Some(act);
                    Then::Send {
                        value: t.point(act, at, x, y),
                        done: false,
                        close: false,
                    }
                }
                Act::Hex => {
                    self.focus = Focus::Hex;
                    self.keys = true;
                    Then::Nothing
                }
                _ => Then::Nothing,
            },
        }
    }

    fn key(&mut self, key: &Key, shift: bool, ctrl: bool) -> Then {
        let named = match key {
            Key::Named(k) => *k,
            Key::Character(t) => return self.character(t, ctrl),
            _ => return Then::Nothing,
        };
        if let Body::List(l) = &mut self.body {
            return match named {
                NamedKey::Escape | NamedKey::F4 => Then::Close,
                NamedKey::Enter | NamedKey::Tab => l.choose(l.at),
                NamedKey::Space if l.typed.1.elapsed() > TYPING || l.typed.0.is_empty() => {
                    l.choose(l.at)
                }
                NamedKey::Space => {
                    l.type_text(" ");
                    Then::Nothing
                }
                k => {
                    self.keys |= l.step(k);
                    Then::Nothing
                }
            };
        }
        match named {
            NamedKey::Shift | NamedKey::Control | NamedKey::Alt | NamedKey::Super => {
                return Then::Nothing;
            }
            NamedKey::Escape => {
                // Desfaz o que o painel já tinha mandado.
                return if self.sent == self.ask.value {
                    Then::Close
                } else {
                    Then::Send {
                        value: self.ask.value.clone(),
                        done: true,
                        close: true,
                    }
                };
            }
            NamedKey::Tab => {
                let stops = self.stops();
                let i = stops.iter().position(|s| *s == self.focus).unwrap_or(0);
                let n = stops.len();
                self.focus = stops[(i + if shift { n - 1 } else { 1 }) % n];
                self.keys = true;
                return Then::Nothing;
            }
            _ => {}
        }
        let was = std::mem::replace(&mut self.keys, true);
        let send = |value: String| Then::Send {
            value,
            done: true,
            close: false,
        };
        match (&mut self.body, self.focus) {
            (Body::Calendar(c), Focus::Grid) => match named {
                NamedKey::Enter | NamedKey::Space => {
                    let v = match c.view {
                        View::Days => c.cursor,
                        View::Months if c.kind == Kind::Month => c.cursor,
                        View::Months => c.month,
                        View::Years => c.month.div_euclid(12),
                    };
                    match c.choose(v) {
                        Then::Send { value, done, .. } => Then::Send {
                            value,
                            done,
                            close: true,
                        },
                        other => other,
                    }
                }
                _ => {
                    c.move_cursor(named, shift);
                    Then::Nothing
                }
            },
            (Body::Calendar(c), Focus::Col(i)) => {
                let n = c.cols.len();
                match named {
                    NamedKey::Enter => Then::Send {
                        value: {
                            let v = c.cursor;
                            if c.lim.allows(c.kind, v) {
                                c.take(v)
                            } else {
                                return Then::Close;
                            }
                        },
                        done: true,
                        close: true,
                    },
                    NamedKey::ArrowLeft | NamedKey::ArrowRight => {
                        let first = if c.has_grid() { None } else { Some(n - 1) };
                        self.focus = if named == NamedKey::ArrowRight {
                            Focus::Col((i + 1).min(n - 1))
                        } else {
                            match (i, first) {
                                (0, None) => Focus::Grid,
                                (0, Some(_)) => Focus::Col(0),
                                _ => Focus::Col(i - 1),
                            }
                        };
                        Then::Nothing
                    }
                    NamedKey::ArrowUp
                    | NamedKey::ArrowDown
                    | NamedKey::PageUp
                    | NamedKey::PageDown
                    | NamedKey::Home
                    | NamedKey::End => {
                        let vals = c.cols[i].values.clone();
                        let at = c.at(i);
                        let k = vals.iter().position(|v| *v >= at).unwrap_or(0);
                        let len = vals.len();
                        if len == 0 {
                            return Then::Nothing;
                        }
                        // As que não cabem nos limites são puladas.
                        let order: Vec<usize> = match named {
                            NamedKey::ArrowDown => (1..=len).map(|d| (k + d) % len).collect(),
                            NamedKey::ArrowUp => (1..=len).map(|d| (k + len - d) % len).collect(),
                            NamedKey::PageDown => ((k + 5).min(len - 1)..len).collect(),
                            NamedKey::PageUp => (0..=k.saturating_sub(5)).rev().collect(),
                            NamedKey::Home => (0..len).collect(),
                            _ => (0..len).rev().collect(),
                        };
                        let next = order.into_iter().find_map(|k| c.with_time(i, vals[k]));
                        next.map_or(Then::Nothing, |v| send(c.take(v)))
                    }
                    _ => Then::Nothing,
                }
            }
            (Body::Color(t), focus) => {
                let [h, s, v] = t.hsv;
                let k = if shift { 0.1 } else { 0.01 };
                let to = match (focus, named) {
                    (_, NamedKey::Enter) => return Then::Close,
                    (Focus::Hex, NamedKey::Backspace | NamedKey::Delete) => {
                        let cut = t.hex.len().saturating_sub(1).max(1);
                        let text = t.hex[..cut].to_string();
                        t.type_hex(&text);
                        return Then::Nothing;
                    }
                    (Focus::Square, NamedKey::ArrowLeft) => [h, s - k, v],
                    (Focus::Square, NamedKey::ArrowRight) => [h, s + k, v],
                    (Focus::Square, NamedKey::ArrowUp) => [h, s, v + k],
                    (Focus::Square, NamedKey::ArrowDown) => [h, s, v - k],
                    (Focus::Hue, NamedKey::ArrowLeft | NamedKey::ArrowDown) => {
                        [h - k * 100.0, s, v]
                    }
                    (Focus::Hue, NamedKey::ArrowRight | NamedKey::ArrowUp) => [h + k * 100.0, s, v],
                    _ => {
                        self.keys = was;
                        return Then::Nothing;
                    }
                };
                send(t.set(to))
            }
            _ => Then::Nothing,
        }
    }

    fn character(&mut self, text: &str, ctrl: bool) -> Then {
        if let Body::List(l) = &mut self.body {
            if !ctrl {
                l.type_text(text);
            }
            return Then::Nothing;
        }
        let Body::Color(t) = &mut self.body else {
            // Digitou: a data agora é escrita no próprio campo.
            return if ctrl { Then::Nothing } else { Then::Pass };
        };
        self.keys = true;
        let new = if ctrl && text.eq_ignore_ascii_case("v") {
            rush_sys::clipboard_get().unwrap_or_default()
        } else if ctrl {
            if text.eq_ignore_ascii_case("c") {
                rush_sys::clipboard_set(&t.hex);
            }
            return Then::Nothing;
        } else if self.focus == Focus::Hex && t.hex.len() < 7 {
            format!("{}{text}", t.hex)
        } else {
            // Código completo (ou o foco estava no quadro): começa outro.
            text.to_string()
        };
        self.focus = Focus::Hex;
        match t.type_hex(&new) {
            Some(value) => Then::Send {
                value,
                done: true,
                close: false,
            },
            None => Then::Nothing,
        }
    }
}

impl App {
    /// A página pediu o seletor de um campo. `host`: o quadro dela.
    pub(super) fn open_picker(&mut self, id: TabId, host: u64, ask: PickerAsk) {
        if !self.is_active(id) || self.hidden || self.url_focus {
            return;
        }
        if self.x.menu.is_some() || self.ctx_menu.is_some() || self.x.finder.is_some() {
            return;
        }
        if self.x.picker.closed.take() == Some((host, ask.node)) {
            return;
        }
        let unix = crate::json::now_secs();
        let local = unix as i64 + i64::from(rush_sys::utc_offset_minutes(unix)) * 60;
        self.close_fill_menu();
        self.x.picker.open = Picker::new(id, host, ask, local * 1000);
        self.fit_list();
        self.redraw();
    }

    /// O menu de um `<select>`: a largura do texto e as linhas que cabem do
    /// lado do campo com mais espaço.
    fn fit_list(&mut self) {
        let card = self.geom().card;
        let zoom = self.active_zoom();
        let Some(p) = self.x.picker.open.as_ref() else {
            return;
        };
        let [_, fy, fw, fh] = p.ask.rect.map(|v| v * zoom);
        let Body::List(l) = &p.body else { return };
        let text = l
            .rows
            .iter()
            .map(|o| self.fonts.advance(&o.label, &row_font(o)) + indent(o))
            .fold(0.0f32, f32::max);
        let bar = if l.rows.len() > LIST_ROWS { 12.0 } else { 0.0 };
        let w = (text + 40.0 + bar)
            .max(fw)
            .clamp(60.0, (card.w - 16.0).max(60.0));
        let below = card.h - fy - fh - 12.0;
        let above = fy - 12.0;
        let need = l.rows.len().min(LIST_ROWS) as f32 * ROW + LIST_PAD * 2.0;
        let room = if below >= need {
            below
        } else {
            below.max(above)
        };
        let n = ((room - LIST_PAD * 2.0) / ROW).floor().max(3.0) as usize;
        if let Some(Body::List(l)) = self.x.picker.open.as_mut().map(|p| &mut p.body) {
            l.w = w.round();
            l.fit(n);
        }
    }

    pub(super) fn close_picker(&mut self) {
        if self.x.picker.open.take().is_some() {
            self.redraw();
        }
    }

    pub(super) fn picker_shown(&self) -> bool {
        self.x.picker.open.is_some()
    }

    /// Quadro da animação de entrada; fecha se a aba mudou por baixo.
    pub(super) fn picker_deadline(&mut self) -> Option<Instant> {
        let p = self.x.picker.open.as_ref()?;
        let (tab, age) = (p.tab, p.at.elapsed().as_secs_f32());
        if !self.is_active(tab) {
            self.close_picker();
            return None;
        }
        if age > SLIDE + 0.05 || self.ui_anim.reduced_motion {
            return None;
        }
        self.redraw();
        Some(Instant::now() + Duration::from_millis(16))
    }

    /// Sob o campo, ou acima dele se não couber.
    fn picker_rect(&self) -> Option<Rect> {
        let p = self.x.picker.open.as_ref()?;
        let card = self.geom().card;
        let [fx, fy, _, fh] = p.ask.rect.map(|v| v * self.active_zoom());
        let (w, h) = p.size();
        let x = (card.x + fx).clamp(card.x + 8.0, (card.right() - w - 8.0).max(card.x + 8.0));
        let below = card.y + fy + fh + 4.0;
        let above = card.y + fy - h - 4.0;
        let y = if below + h <= card.bottom() - 8.0 || above < card.y + 8.0 {
            below.min(card.bottom() - h - 8.0)
        } else {
            above
        };
        Some(Rect::new(x, y.max(card.y + 8.0), w, h))
    }

    fn picker_do(&mut self, then: Then) -> bool {
        self.redraw();
        match then {
            Then::Nothing => {}
            Then::Close => self.close_picker(),
            Then::Pass => {
                self.close_picker();
                return false;
            }
            Then::Send { value, done, close } => {
                let Some(p) = self.x.picker.open.as_mut() else {
                    return true;
                };
                p.sent = value.clone();
                let answer = ToRenderer::Picked(PickerAnswer {
                    nav: p.ask.nav,
                    node: p.ask.node,
                    value,
                    done,
                });
                let (tab, host) = (p.tab, p.host);
                let main = self.host_of_tab(tab).filter(|h| h.id == host);
                let page = self.tabs.get(tab).and_then(|t| t.content.as_ref());
                if let Some(h) = main.or_else(|| page?.frames.host(host)) {
                    h.send(&answer);
                }
                if close {
                    self.close_picker();
                }
            }
        }
        true
    }

    // -------------------------------------------------------------- entrada

    pub(super) fn picker_move(&mut self, x: f32, y: f32) -> bool {
        let Some(r) = self.picker_rect() else {
            return false;
        };
        let Some(p) = self.x.picker.open.as_mut() else {
            return false;
        };
        let areas = p.areas(r);
        if let Body::Color(t) = &mut p.body {
            if let Some(part) = t.drag {
                let at = areas.iter().find(|a| a.1 == part).map_or(r, |a| a.0);
                let value = t.point(part, at, x, y);
                if value != p.sent {
                    self.picker_do(Then::Send {
                        value,
                        done: false,
                        close: false,
                    });
                } else {
                    self.redraw();
                }
                return true;
            }
        }
        if let Body::List(l) = &mut p.body {
            if l.drag {
                l.drag_to(r, y);
                self.redraw();
                return true;
            }
        }
        let hover = areas.iter().find(|a| a.0.contains(x, y)).map(|a| a.1);
        if p.hover != hover {
            p.hover = hover;
            if let (Some(Act::Row(i)), Body::List(l)) = (hover, &mut p.body) {
                // O ponteiro acende a linha, como as setas.
                l.at = Some(i);
                p.keys = false;
            }
            self.redraw();
        }
        r.contains(x, y)
    }

    pub(super) fn picker_click(&mut self, button: MouseButton) -> bool {
        self.x.picker.closed = None;
        let Some(r) = self.picker_rect() else {
            return false;
        };
        let (x, y) = self.mouse;
        if r.contains(x, y) {
            if button == MouseButton::Left {
                let then = self.x.picker.open.as_mut().map(|p| p.press(r, x, y));
                self.picker_do(then.unwrap_or(Then::Nothing));
            }
            return true;
        }
        let who = self.x.picker.open.as_ref().map(|p| (p.host, p.ask.node));
        self.close_picker();
        self.x.picker.closed = who;
        false
    }

    /// Fim do arrasto na cor.
    pub(super) fn picker_release(&mut self) -> bool {
        let Some(p) = self.x.picker.open.as_mut() else {
            return false;
        };
        if let Body::List(l) = &mut p.body {
            return std::mem::take(&mut l.drag);
        }
        let Body::Color(t) = &mut p.body else {
            return false;
        };
        if t.drag.take().is_none() {
            return false;
        }
        let value = t.hex.clone();
        self.picker_do(Then::Send {
            value,
            done: true,
            close: false,
        })
    }

    pub(super) fn picker_wheel(&mut self, dy: f32) -> bool {
        let Some(r) = self.picker_rect() else {
            return false;
        };
        let (x, y) = self.mouse;
        if !r.contains(x, y) {
            // A página vai rolar: o campo sai de baixo do painel.
            self.close_picker();
            return false;
        }
        let dir: i64 = if dy > 0.0 { 1 } else { -1 };
        if let Some(Body::List(l)) = self.x.picker.open.as_mut().map(|p| &mut p.body) {
            l.scroll(dir * 3);
            self.redraw();
            return true;
        }
        if let Some(Body::Calendar(c)) = self.x.picker.open.as_mut().map(|p| &mut p.body) {
            let (cx, _) = c.cols_at(r);
            if x >= cx && !c.cols.is_empty() {
                let i = (((x - cx) / COL_W) as usize).min(c.cols.len() - 1);
                let col = &mut c.cols[i];
                let max = col.values.len().saturating_sub(COL_ROWS) as i64;
                col.first = (col.first as i64 + dir * 2).clamp(0, max) as usize;
            } else {
                c.turn(dir);
            }
            self.redraw();
        }
        true
    }

    /// Teclas do seletor. `true`: usada aqui.
    pub(super) fn picker_key(&mut self, key: &Key) -> bool {
        self.x.picker.closed = None;
        let (shift, ctrl) = (
            self.mods.shift_key(),
            self.mods.control_key() || self.mods.super_key(),
        );
        let alt = self.mods.alt_key();
        let Some(p) = self.x.picker.open.as_mut() else {
            return false;
        };
        // Alt+seta fecha, como abriu; os outros atalhos são da janela.
        if alt {
            let arrow = matches!(key, Key::Named(NamedKey::ArrowDown | NamedKey::ArrowUp));
            if arrow {
                self.close_picker();
            }
            return arrow;
        }
        let then = p.key(key, shift, ctrl);
        self.picker_do(then)
    }

    // -------------------------------------------------------------- desenho

    pub(super) fn paint_picker(&self, p: &mut Painter) {
        let (Some(r), Some(k)) = (self.picker_rect(), self.x.picker.open.as_ref()) else {
            return;
        };
        let slide = if self.ui_anim.reduced_motion {
            0.0
        } else {
            let t = (k.at.elapsed().as_secs_f32() / SLIDE).min(1.0);
            (1.0 - t).powi(3) * -8.0
        };
        let r = Rect::new(r.x, r.y + slide, r.w, r.h);
        panel_bg(p, r, 12.0);
        match &k.body {
            Body::Calendar(c) => paint_calendar(p, k, c, r),
            Body::List(l) => paint_list(p, l, r),
            Body::Color(t) => paint_color(p, k, t, r),
        }
    }
}

/// Recuo do texto de uma linha do menu.
fn indent(o: &PickerOption) -> f32 {
    if o.inside {
        14.0
    } else {
        0.0
    }
}

fn row_font(o: &PickerOption) -> FontSpec {
    let f = FontSpec::new(13.0);
    if o.group {
        f.bold()
    } else {
        f
    }
}

fn paint_list(p: &mut Painter, l: &List, r: Rect) {
    let th = crate::theme::current();
    let bar = if l.scrolls() { 12.0 } else { 0.0 };
    for (k, o) in l.rows.iter().skip(l.first).take(l.fits).enumerate() {
        let y = r.y + LIST_PAD + k as f32 * ROW;
        let row = Rect::new(r.x + 4.0, y, r.w - 8.0 - bar, ROW);
        let on = l.at == Some(l.first + k) && !o.disabled;
        if on {
            p.rrect(row, 7.0, th.accent);
        }
        let color = match (on, o.group, o.disabled) {
            (true, ..) => th.on_accent,
            (_, true, _) => th.dim,
            (_, _, true) => th.dim.fade(0.6),
            _ => th.text,
        };
        let f = row_font(o);
        let x = row.x + 10.0 + indent(o);
        let mark = if o.selected { 22.0 } else { 8.0 };
        let text = p.ellipsize(&o.label, f, row.right() - mark - x);
        p.text_in(row, x, &text, f, color);
        if o.selected {
            // A que está valendo.
            let (cx, cy) = (row.right() - 14.0, row.y + row.h / 2.0);
            p.circle(cx, cy, 3.0, if on { th.on_accent } else { th.accent });
        }
    }
    if l.scrolls() {
        p.rrect(
            l.thumb(r),
            2.5,
            th.text.fade(if l.drag { 0.5 } else { 0.28 }),
        );
    }
}

fn centered(p: &mut Painter, r: Rect, t: &str, f: FontSpec, c: Color) {
    let x = r.x + (r.w - p.measure(t, f)) / 2.0;
    p.text_in(r, x, t, f, c);
}

fn paint_calendar(p: &mut Painter, k: &Picker, c: &Calendar, r: Rect) {
    let th = crate::theme::current();
    let now = Instant::now();
    let (f, small) = (FontSpec::new(13.0), FontSpec::new(11.5));
    let (x, y) = (r.x + PAD, r.y + PAD);
    if c.has_grid() && c.view == View::Days {
        let ny = y + HEAD;
        // A semana do ISO começa na segunda e tem o número na frente.
        let names: &[&str] = if c.kind == Kind::Week {
            &["Sem.", "S", "T", "Q", "Q", "S", "S", "D"]
        } else {
            &["D", "S", "T", "Q", "Q", "S", "S"]
        };
        for (i, n) in names.iter().enumerate() {
            let cr = Rect::new(x + i as f32 * CELL.0, ny, CELL.0, NAMES);
            centered(p, cr, n, small, th.dim);
        }
    }
    if !c.cols.is_empty() {
        let (cx, cy) = c.cols_at(r);
        for (i, col) in c.cols.iter().enumerate() {
            let name = match col.part {
                Part::Hour => "Hora",
                Part::Minute => "Min.",
                Part::Second => "Seg.",
                _ => "Mil.",
            };
            let cr = Rect::new(cx + i as f32 * COL_W, cy - NAMES, COL_W, NAMES);
            centered(p, cr, name, small, th.dim);
            let n = col.values.len();
            if n > COL_ROWS {
                // Trilho fino: há mais do que cabe.
                let h = COL_ROWS as f32 * CELL.1;
                let s = h / n as f32;
                let ty = cy + col.first as f32 * s;
                let track = Rect::new(cr.right() - 3.0, ty, 3.0, s * COL_ROWS as f32);
                p.rrect(track, 1.5, th.dim.fade(0.45));
            }
        }
        if c.has_grid() {
            let lx = cx - PAD / 2.0;
            let top = y + HEAD;
            p.rect(Rect::new(lx, top, 1.0, NAMES + CELL.1 * 6.0), th.outline);
        }
    }
    for (a, act) in c.areas(r) {
        let hover = k.hover == Some(act);
        match act {
            Act::Title => {
                if hover {
                    p.rrect(a, 7.0, th.hover);
                }
                let t = c.title();
                let bold = f.bold();
                p.text_in(a, a.x + 7.0, &t, bold, th.text);
                let ax = a.x + 12.0 + p.measure(&t, bold);
                let ar = Rect::new(ax, a.y + 7.0, 12.0, 12.0);
                icons::draw(
                    p,
                    Icon::ChevronDown,
                    ar,
                    th.dim,
                    &icons::IconState::IDLE,
                    now,
                );
            }
            Act::Prev | Act::Next => {
                if hover {
                    p.rrect(a, 7.0, th.hover);
                }
                let icon = if act == Act::Prev {
                    Icon::ChevronLeft
                } else {
                    Icon::ChevronRight
                };
                let ir = Rect::new(a.x + 7.0, a.y + 6.0, 14.0, 14.0);
                icons::draw(p, icon, ir, th.text, &icons::IconState::IDLE, now);
            }
            Act::Cell(v) => paint_cell(p, k, c, a, v, hover),
            Act::Time(i, v) => {
                let open = c.with_time(i, v).is_some();
                let on = c.at(i) == v;
                let keys = k.keys && k.focus == Focus::Col(i) && on;
                let inner = Rect::new(a.x + 3.0, a.y + 1.0, a.w - 9.0, a.h - 2.0);
                let ink = paint_mark(p, inner, on && c.sel.is_some(), hover && open, on, keys);
                let digits = if c.cols[i].part == Part::Milli { 3 } else { 2 };
                let ink = if open { ink } else { th.dim.fade(0.4) };
                centered(p, inner, &format!("{v:0digits$}"), f, ink);
            }
            Act::Clear | Act::Now => {
                let off = act == Act::Now && c.now_pick().is_none();
                if hover && !off {
                    p.rrect(a, 7.0, th.hover);
                }
                let t = if act == Act::Clear {
                    "Limpar"
                } else {
                    c.now_label()
                };
                let ink = if off { th.dim.fade(0.5) } else { th.accent };
                let tx = if act == Act::Clear {
                    a.x + 7.0
                } else {
                    a.right() - 7.0 - p.measure(t, small.bold())
                };
                p.text_in(a, tx, t, small.bold(), ink);
            }
            _ => {}
        }
    }
}

/// Fundo de uma casa; devolve a cor do texto.
fn paint_mark(p: &mut Painter, r: Rect, on: bool, hover: bool, ring: bool, keys: bool) -> Color {
    let th = crate::theme::current();
    if on {
        p.rrect(r, 7.0, th.accent);
    } else if hover {
        p.rrect(r, 7.0, th.hover);
    }
    if ring && !on {
        p.stroke_rrect(r, 7.0, 1.0, th.accent.fade(0.8));
    }
    if keys {
        let out = Rect::new(r.x - 1.5, r.y - 1.5, r.w + 3.0, r.h + 3.0);
        p.stroke_rrect(out, 8.5, 1.6, th.text);
    }
    if on {
        th.on_accent
    } else {
        th.text
    }
}

fn paint_cell(p: &mut Painter, k: &Picker, c: &Calendar, a: Rect, v: i64, hover: bool) {
    let th = crate::theme::current();
    let f = FontSpec::new(13.0);
    let keys = k.keys && k.focus == Focus::Grid;
    let day = |v: i64| v.div_euclid(DAY);
    match c.view {
        View::Days if c.kind == Kind::Week => {
            let open = c.pick_of(v).is_some();
            let inner = Rect::new(a.x, a.y + 1.0, a.w, a.h - 2.0);
            let ink = paint_mark(
                p,
                inner,
                c.sel == Some(v),
                hover && open,
                c.now == v,
                keys && c.cursor == v,
            );
            let (_, w) = temporal::week_of(day(v));
            let texts = std::iter::once((w, true))
                .chain((0..7).map(|i| (temporal::civil_from_days(day(v) + i).2, false)));
            for (i, (n, week)) in texts.enumerate() {
                let cr = Rect::new(a.x + i as f32 * CELL.0, a.y, CELL.0, a.h);
                let other = i > 0 && month_of(day(v) + i as i64 - 1) != c.month;
                let ink = match (open, week || other, c.sel == Some(v)) {
                    (false, _, _) => th.dim.fade(0.4),
                    (_, true, false) => th.dim,
                    _ => ink,
                };
                centered(p, cr, &n.to_string(), f, ink);
            }
        }
        View::Days => {
            let open = c.pick_of(v).is_some();
            let inner = Rect::new(a.x + 2.0, a.y + 1.0, a.w - 4.0, a.h - 2.0);
            let on = c.sel.is_some_and(|s| day(s) == day(v));
            let today = day(c.now) == day(v);
            let ink = paint_mark(
                p,
                inner,
                on,
                hover && open,
                today,
                keys && day(c.cursor) == day(v),
            );
            let ink = if !open {
                th.dim.fade(0.4)
            } else if month_of(day(v)) != c.month && !on {
                th.dim
            } else {
                ink
            };
            let n = temporal::civil_from_days(day(v)).2;
            centered(p, inner, &n.to_string(), f, ink);
        }
        View::Months | View::Years => {
            let months = c.view == View::Months;
            let (at, sel, now, open) = if months && c.kind == Kind::Month {
                (c.cursor, c.sel, c.now, c.pick_of(v).is_some())
            } else {
                // Meses e anos do calendário de dias só levam até lá.
                let one = if months { 1 } else { 12 };
                let of = |v: i64| {
                    if c.kind == Kind::Month {
                        (v + 1970 * 12).div_euclid(one)
                    } else {
                        month_of(day(v)).div_euclid(one)
                    }
                };
                (c.month.div_euclid(one), c.sel.map(of), of(c.now), true)
            };
            let inner = Rect::new(a.x + 3.0, a.y + 3.0, a.w - 6.0, a.h - 6.0);
            let ink = paint_mark(
                p,
                inner,
                sel == Some(v),
                hover && open,
                now == v,
                keys && at == v,
            );
            let t = if months {
                MONTHS[v.rem_euclid(12) as usize].chars().take(3).collect()
            } else {
                v.to_string()
            };
            let ink = if open { ink } else { th.dim.fade(0.4) };
            centered(p, inner, &t, f, ink);
        }
    }
}

fn paint_color(p: &mut Painter, k: &Picker, t: &Tint, r: Rect) {
    let th = crate::theme::current();
    let rgb = |c: [u8; 3]| Color::rgb(c[0], c[1], c[2]);
    let [h, s, v] = t.hsv;
    let linear = |angle: f32, stops: Vec<(Color, f32)>| Gradient {
        kind: GradientKind::Linear { angle },
        stops,
        repeating: false,
    };
    for (a, act) in Tint::areas(r) {
        let px = Rect::new(a.x * p.s, a.y * p.s, a.w * p.s, a.h * p.s);
        match act {
            Act::Square => {
                let radii = Radii::uniform(6.0 * p.s);
                p.rrect(a, 6.0, rgb(color::from_hsv([h, 1.0, 1.0])));
                let white = vec![(Color::WHITE, 0.0), (Color::WHITE.with_alpha(0), 1.0)];
                p.c.fill_gradient(px, &radii, &linear(90.0, white), 1.0);
                let black = vec![(Color::BLACK.with_alpha(0), 0.0), (Color::BLACK, 1.0)];
                p.c.fill_gradient(px, &radii, &linear(180.0, black), 1.0);
                let at = (a.x + s * a.w, a.y + (1.0 - v) * a.h);
                knob(p, at, 6.0, rgb(color::from_hsv(t.hsv)));
            }
            Act::Hue => {
                let radii = Radii::uniform(HUE_H / 2.0 * p.s);
                let stops = (0..=6)
                    .map(|i| {
                        let hue = (i as f32 * 60.0).min(359.99);
                        (rgb(color::from_hsv([hue, 1.0, 1.0])), i as f32 / 6.0)
                    })
                    .collect();
                p.c.fill_gradient(px, &radii, &linear(90.0, stops), 1.0);
                let x = a.x + (h / 360.0) * a.w;
                let at = (x.clamp(a.x + 7.0, a.right() - 7.0), a.y + a.h / 2.0);
                knob(p, at, 7.0, rgb(color::from_hsv([h, 1.0, 1.0])));
            }
            Act::Hex => {
                let sample = Rect::new(r.x + PAD, a.y, 30.0, 30.0);
                p.rrect(sample, 8.0, rgb(color::from_hsv(t.hsv)));
                p.stroke_rrect(sample, 8.0, 1.0, th.outline);
                let focus = k.focus == Focus::Hex;
                p.rrect(a, 8.0, if focus { th.field_focus } else { th.field });
                let f = FontSpec::new(13.0);
                p.text_in(a, a.x + 10.0, &t.hex, f, th.text);
                if focus {
                    let x = a.x + 11.0 + p.measure(&t.hex, f);
                    p.rect(Rect::new(x, a.y + 8.0, 1.0, 14.0), th.text);
                }
            }
            _ => {}
        }
        let on = match k.focus {
            Focus::Square => Act::Square,
            Focus::Hue => Act::Hue,
            _ => Act::Hex,
        };
        if k.keys && on == act {
            let o = Rect::new(a.x - 2.5, a.y - 2.5, a.w + 5.0, a.h + 5.0);
            p.stroke_rrect(o, 9.0, 1.6, th.accent);
        }
    }
}

/// Bolinha que marca o ponto escolhido.
fn knob(p: &mut Painter, (x, y): (f32, f32), r: f32, c: Color) {
    p.circle(x, y, r + 1.0, Color::BLACK.with_alpha(90));
    p.circle(x, y, r, Color::WHITE);
    p.circle(x, y, r - 2.0, c);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 22 de dezembro de 2026, 14:37.
    const NOW: i64 = 1_797_950_220_000;
    const R: Rect = Rect {
        x: 0.0,
        y: 0.0,
        w: 0.0,
        h: 0.0,
    };

    fn open(kind: &str, value: &str, min: &str, max: &str, step: &str) -> Picker {
        let ask = PickerAsk {
            nav: 1,
            node: 2,
            kind: kind.into(),
            rect: [0.0; 4],
            value: value.into(),
            min: min.into(),
            max: max.into(),
            step: step.into(),
            options: Vec::new(),
        };
        Picker::new(TabId(1), 1, ask, NOW).unwrap()
    }

    /// Menu de um `<select>`: `-` desabilitada, `#` grupo, `*` escolhida.
    fn menu(rows: &[&str]) -> Picker {
        let options = rows.iter().enumerate().map(|(i, r)| PickerOption {
            id: i as u32 + 100,
            label: r.trim_start_matches(['-', '#', '*']).into(),
            disabled: r.starts_with(['-', '#']),
            selected: r.starts_with('*'),
            group: r.starts_with('#'),
            inside: false,
        });
        let ask = PickerAsk {
            options: options.collect(),
            ..open("date", "", "", "", "").ask
        };
        let ask = PickerAsk {
            kind: "select".into(),
            ..ask
        };
        Picker::new(TabId(1), 1, ask, NOW).unwrap()
    }

    fn list(p: &Picker) -> &List {
        match &p.body {
            Body::List(l) => l,
            _ => panic!("não é um menu"),
        }
    }

    #[test]
    fn a_menu_is_walked_and_searched() {
        let mut p = menu(&["#Frutas", "Maçã", "*Banana", "-Uva", "Batata", "Bolo"]);
        assert_eq!(list(&p).at, Some(2));
        key(&mut p, NamedKey::ArrowDown);
        assert_eq!(list(&p).at, Some(4), "pula a desabilitada");
        for (k, at) in [
            (NamedKey::Home, 1),
            (NamedKey::ArrowUp, 1),
            (NamedKey::End, 5),
            (NamedKey::ArrowDown, 5),
        ] {
            key(&mut p, k);
            assert_eq!(list(&p).at, Some(at), "{k:?}");
        }
        // A mesma letra anda entre as que começam com ela.
        for at in [2, 4, 5] {
            p.character("b", false);
            assert_eq!(list(&p).at, Some(at));
        }
        assert_eq!(sent(key(&mut p, NamedKey::Enter)), ("105".into(), true));
        assert_eq!(sent(click(&mut p, Act::Row(1))), ("101".into(), true));
        assert_eq!(key(&mut p, NamedKey::Escape), Then::Close);
        let (w, h) = p.size();
        let r = Rect::new(0.0, 0.0, w, h);
        assert!(p.areas(r).iter().all(|a| a.1 != Act::Row(3)));
        assert_eq!(key(&mut menu(&[]), NamedKey::Enter), Then::Close);
    }

    #[test]
    fn a_long_menu_scrolls() {
        let rows: Vec<String> = (0..100).map(|i| format!("Item {i}")).collect();
        let mut rows: Vec<&str> = rows.iter().map(|s| &**s).collect();
        rows[50] = "*Item 50";
        let mut p = menu(&rows);
        let seen = |p: &Picker| (list(p).first, list(p).first + list(p).fits);
        let (a, b) = seen(&p);
        assert!(a < 50 && 50 < b && b - a == LIST_ROWS, "{a} {b}");
        key(&mut p, NamedKey::End);
        assert_eq!(seen(&p), (100 - LIST_ROWS, 100));
        key(&mut p, NamedKey::Home);
        assert_eq!(seen(&p).0, 0);
        if let Body::List(l) = &mut p.body {
            l.scroll(1000);
            assert_eq!(l.first, l.last_first());
            let r = Rect::new(0.0, 0.0, l.size().0, l.size().1);
            l.drag_to(r, 0.0);
            assert_eq!(l.first, 0);
            l.drag_to(r, r.h);
            assert_eq!(l.first, l.last_first());
        }
    }

    fn cal(p: &Picker) -> &Calendar {
        match &p.body {
            Body::Calendar(c) => c,
            _ => panic!("não é um calendário"),
        }
    }

    fn key(p: &mut Picker, k: NamedKey) -> Then {
        p.key(&Key::Named(k), false, false)
    }

    fn sent(t: Then) -> (String, bool) {
        match t {
            Then::Send { value, close, .. } => (value, close),
            t => panic!("{t:?}"),
        }
    }

    /// Clica no meio da área de `act`.
    fn click(p: &mut Picker, act: Act) -> Then {
        let (w, h) = p.size();
        let r = Rect::new(R.x, R.y, w, h);
        let a = p.areas(r).into_iter().find(|a| a.1 == act);
        let a = a.unwrap_or_else(|| panic!("{act:?} não está à mostra")).0;
        p.press(r, a.x + a.w / 2.0, a.y + a.h / 2.0)
    }

    #[test]
    fn a_day_is_chosen_with_keys_and_mouse() {
        let mut p = open("date", "2026-12-22", "", "", "");
        assert_eq!(cal(&p).title(), "dezembro de 2026");
        for k in [NamedKey::ArrowDown, NamedKey::ArrowRight] {
            assert_eq!(key(&mut p, k), Then::Nothing);
        }
        assert_eq!(
            sent(key(&mut p, NamedKey::Enter)),
            ("2026-12-30".into(), true)
        );
        key(&mut p, NamedKey::PageDown);
        assert_eq!(cal(&p).title(), "janeiro de 2027");
        key(&mut p, NamedKey::PageDown);
        // Fevereiro não tem dia 30.
        assert_eq!(
            sent(key(&mut p, NamedKey::Enter)),
            ("2027-02-28".into(), true)
        );
        click(&mut p, Act::Prev);
        let day = Kind::Date.parse("2027-01-05").unwrap();
        assert_eq!(
            sent(click(&mut p, Act::Cell(day))),
            ("2027-01-05".into(), true)
        );
        assert_eq!(sent(click(&mut p, Act::Now)), ("2026-12-22".into(), true));
        assert_eq!(sent(click(&mut p, Act::Clear)), (String::new(), true));
    }

    #[test]
    fn days_out_of_the_limits_are_not_offered() {
        let mut p = open("date", "", "2026-12-01", "2026-12-20", "7");
        // Vazio: começa em hoje, dentro dos limites.
        assert_eq!(Kind::Date.format(cal(&p).cursor), "2026-12-20");
        assert_eq!(key(&mut p, NamedKey::Enter), Then::Nothing);
        for (d, ok) in [
            ("2026-12-08", true),
            ("2026-12-09", false),
            ("2026-12-22", false),
        ] {
            let v = Kind::Date.parse(d).unwrap();
            assert_eq!(cal(&p).pick_of(v).is_some(), ok, "{d}");
        }
        assert_eq!(click(&mut p, Act::Now), Then::Nothing);
    }

    #[test]
    fn months_and_years_lead_to_the_day() {
        let mut p = open("date", "2026-12-22", "", "", "");
        click(&mut p, Act::Title);
        click(&mut p, Act::Title);
        assert_eq!(cal(&p).title(), "2016 a 2027");
        click(&mut p, Act::Prev);
        click(&mut p, Act::Cell(2010));
        click(&mut p, Act::Cell(2010 * 12 + 1));
        assert_eq!(cal(&p).title(), "fevereiro de 2010");
        assert_eq!(
            sent(key(&mut p, NamedKey::Enter)),
            ("2010-02-22".into(), true)
        );
    }

    #[test]
    fn months_and_weeks_are_values_too() {
        let mut p = open("month", "2026-12", "", "2027-03", "");
        key(&mut p, NamedKey::ArrowDown);
        assert_eq!(sent(key(&mut p, NamedKey::Enter)), ("2027-03".into(), true));
        key(&mut p, NamedKey::ArrowRight);
        assert_eq!(key(&mut p, NamedKey::Enter), Then::Nothing);
        let mut p = open("week", "", "", "", "");
        key(&mut p, NamedKey::ArrowDown);
        assert_eq!(
            sent(key(&mut p, NamedKey::Enter)),
            ("2026-W53".into(), true)
        );
        assert_eq!(sent(click(&mut p, Act::Now)), ("2026-W52".into(), true));
    }

    #[test]
    fn times_follow_the_step() {
        let mut p = open("time", "14:30", "08:00", "18:00", "900");
        assert_eq!(cal(&p).cols[1].values, [0, 15, 30, 45]);
        assert_eq!(
            sent(key(&mut p, NamedKey::ArrowDown)),
            ("15:30".into(), false)
        );
        key(&mut p, NamedKey::Tab);
        assert_eq!(
            sent(key(&mut p, NamedKey::ArrowUp)),
            ("15:15".into(), false)
        );
        key(&mut p, NamedKey::ArrowLeft);
        // 18:15 passa do limite: fica 18:00.
        assert_eq!(sent(key(&mut p, NamedKey::End)), ("18:00".into(), false));
        // A volta pula as horas fora do expediente.
        assert_eq!(
            sent(key(&mut p, NamedKey::ArrowDown)),
            ("08:00".into(), false)
        );
        // Esc devolve o que havia.
        p.sent = "08:00".into();
        assert_eq!(sent(key(&mut p, NamedKey::Escape)), ("14:30".into(), true));
        assert_eq!(cal(&open("time", "", "", "", "1")).cols.len(), 3);
    }

    #[test]
    fn date_and_time_together() {
        let mut p = open("datetime-local", "", "", "", "");
        let day = Kind::Date.parse("2026-12-24").unwrap();
        // Escolher o dia não fecha: falta a hora.
        assert_eq!(
            sent(click(&mut p, Act::Cell(day))),
            ("2026-12-24T14:37".into(), false)
        );
        key(&mut p, NamedKey::Tab);
        assert_eq!(
            sent(key(&mut p, NamedKey::ArrowDown)),
            ("2026-12-24T15:37".into(), false)
        );
        assert_eq!(
            sent(key(&mut p, NamedKey::Enter)),
            ("2026-12-24T15:37".into(), true)
        );
    }

    #[test]
    fn typing_goes_back_to_the_field() {
        let mut p = open("date", "", "", "", "");
        let k = Key::Character("2".into());
        assert_eq!(p.key(&k, false, false), Then::Pass);
    }

    #[test]
    fn colors_come_from_the_square_the_hue_and_the_code() {
        let mut p = open("color", "#336699", "", "", "");
        // Direita e alto: a cor pura do matiz.
        let (w, h) = p.size();
        let r = Rect::new(0.0, 0.0, w, h);
        let sq = p.areas(r)[0].0;
        let t = p.press(r, sq.right() - 0.01, sq.y);
        assert_eq!(sent(t).0, "#0080ff");
        for c in ["f", "0", "a", "z", "1", "2"] {
            assert_eq!(
                p.key(&Key::Character(c.into()), false, false),
                Then::Nothing
            );
        }
        let t = p.key(&Key::Character("3".into()), false, false);
        assert_eq!(sent(t).0, "#f0a123");
        key(&mut p, NamedKey::Tab);
        assert_ne!(sent(key(&mut p, NamedKey::ArrowLeft)).0, "#f0a123");
        assert_eq!(key(&mut p, NamedKey::Enter), Then::Close);
    }
}
