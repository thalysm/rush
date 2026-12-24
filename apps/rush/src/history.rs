//! Histórico de navegação do perfil.
//!
//! Cada visita é uma linha de `history.jsonl` (`{"url","title","ts"}`, o
//! formato de antes): gravar uma visita só acrescenta uma linha; apagar
//! (um item, um período, tudo) regrava o arquivo de forma atômica. Visitas
//! seguidas à mesma página em menos de 30 minutos (recarregar, título que
//! chega depois) contam como uma só.
//!
//! A página `about:history` lista por dia, com busca; o autocompletar da
//! barra de endereço usa a "frecência" (número de visitas e quão recentes).

use std::io::Write as _;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use crate::bookmarks::fold;
use crate::json::{self, Json};

/// Teto de visitas guardadas (as mais antigas saem).
const MAX_VISITS: usize = 50_000;
/// Visitas à mesma página dentro desse intervalo se fundem.
const MERGE_SECS: u64 = 30 * 60;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Visit {
    pub url: String,
    pub title: String,
    /// Segundos Unix.
    pub ts: u64,
}

#[derive(Debug)]
pub struct History {
    /// Em ordem crescente de tempo.
    visits: Vec<Visit>,
    path: Option<PathBuf>,
    pub version: u64,
}

fn encode(v: &Visit) -> String {
    Json::obj()
        .with("url", v.url.as_str())
        .with("title", v.title.as_str())
        .with("ts", v.ts)
        .to_compact()
}

impl History {
    pub fn empty(path: Option<PathBuf>) -> History {
        History {
            visits: Vec::new(),
            path,
            version: 1,
        }
    }

    pub fn load(path: Option<PathBuf>) -> History {
        let mut h = History::empty(path);
        let Some(p) = h.path.clone() else { return h };
        let Ok(text) = std::fs::read_to_string(&p) else {
            return h;
        };
        let mut lines = 0usize;
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            lines += 1;
            let Ok(v) = Json::parse(line) else { continue };
            let Some(url) = v.get_str("url") else {
                continue;
            };
            let visit = Visit {
                url: url.to_string(),
                title: v.get_str("title").unwrap_or("").to_string(),
                ts: v.u64("ts").unwrap_or(0),
            };
            h.push_visit(visit);
        }
        h.visits.sort_by_key(|v| v.ts);
        if h.visits.len() > MAX_VISITS {
            let extra = h.visits.len() - MAX_VISITS;
            h.visits.drain(..extra);
        }
        // Linhas de títulos repetidos e visitas fundidas: compacta o arquivo.
        if lines > h.visits.len() + 512 {
            h.rewrite();
        }
        h
    }

    /// Acrescenta na memória, fundindo com a última visita da mesma página.
    /// Devolve `true` se fundiu (não é visita nova).
    fn push_visit(&mut self, v: Visit) -> bool {
        if let Some(last) = self.visits.last_mut() {
            if last.url == v.url && v.ts >= last.ts && v.ts - last.ts < MERGE_SECS {
                if !v.title.is_empty() {
                    last.title = v.title;
                }
                last.ts = v.ts;
                return true;
            }
        }
        self.visits.push(v);
        false
    }

    /// Registra uma visita (ou atualiza o título da visita em curso).
    pub fn record(&mut self, url: &str, title: &str) {
        self.record_at(url, title, json::now_secs());
    }

    pub fn record_at(&mut self, url: &str, title: &str, ts: u64) {
        if url.is_empty() || url.starts_with("about:") || url.starts_with("data:") {
            return;
        }
        let v = Visit {
            url: url.to_string(),
            title: title.trim().chars().take(300).collect(),
            ts,
        };
        let line = encode(&v);
        self.push_visit(v);
        if self.visits.len() > MAX_VISITS + 1024 {
            let extra = self.visits.len() - MAX_VISITS;
            self.visits.drain(..extra);
            self.rewrite();
        } else if let Some(path) = &self.path {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
            {
                let _ = writeln!(f, "{line}");
            }
        }
        self.version += 1;
    }

    fn rewrite(&self) {
        let Some(path) = &self.path else { return };
        let mut text = String::with_capacity(self.visits.len() * 96);
        for v in &self.visits {
            text.push_str(&encode(v));
            text.push('\n');
        }
        if let Err(e) = json::write_atomic(path, &text) {
            eprintln!("rush: não foi possível gravar o histórico: {e}");
        }
    }

    fn removed(&mut self) {
        self.version += 1;
        self.rewrite();
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.visits.len()
    }

    /// Apaga uma visita (endereço e hora exatos).
    pub fn remove_visit(&mut self, url: &str, ts: u64) -> bool {
        let before = self.visits.len();
        self.visits.retain(|v| !(v.url == url && v.ts == ts));
        let changed = self.visits.len() != before;
        if changed {
            self.removed();
        }
        changed
    }

    /// Junta visitas de outro navegador, em ordem de tempo, sem repetir: uma
    /// visita à mesma página a menos de 30 minutos de outra é a mesma. As
    /// daqui têm preferência se não couber tudo. Devolve a marca de cada uma
    /// que entrou, para [`History::unmerge`].
    pub fn merge(&mut self, list: Vec<Visit>) -> Vec<u64> {
        use std::collections::HashMap;
        let mut known: HashMap<&str, Vec<u64>> = HashMap::new();
        for v in &self.visits {
            known.entry(&v.url).or_default().push(v.ts);
        }
        let near = |t: &[u64], ts: u64| {
            let i = t.partition_point(|x| *x < ts);
            let close = |x: Option<&u64>| x.is_some_and(|x| x.abs_diff(ts) < MERGE_SECS);
            close(t.get(i)) || close(i.checked_sub(1).and_then(|i| t.get(i)))
        };
        let mut last: HashMap<String, u64> = HashMap::new();
        let mut new: Vec<Visit> = Vec::new();
        for v in list {
            let again = last
                .insert(v.url.clone(), v.ts)
                .is_some_and(|t| v.ts.abs_diff(t) < MERGE_SECS);
            if !again && !known.get(v.url.as_str()).is_some_and(|t| near(t, v.ts)) {
                new.push(v);
            }
        }
        let room = MAX_VISITS.saturating_sub(self.visits.len());
        new.drain(..new.len().saturating_sub(room));
        let marks: Vec<u64> = new.iter().map(mark).collect();
        if !new.is_empty() {
            self.visits.extend(new);
            self.visits.sort_by_key(|v| v.ts);
            self.removed();
        }
        marks
    }

    /// As marcas de todas as visitas guardadas.
    pub fn marks(&self) -> std::collections::HashSet<u64> {
        self.visits.iter().map(mark).collect()
    }

    /// Tira as visitas com estas marcas.
    pub fn unmerge(&mut self, marks: &std::collections::HashSet<u64>) -> usize {
        let before = self.visits.len();
        self.visits.retain(|v| !marks.contains(&mark(v)));
        let n = before - self.visits.len();
        if n > 0 {
            self.removed();
        }
        n
    }

    /// Apaga todas as visitas a um endereço.
    pub fn remove_url(&mut self, url: &str) -> usize {
        let before = self.visits.len();
        self.visits.retain(|v| v.url != url);
        let n = before - self.visits.len();
        if n > 0 {
            self.removed();
        }
        n
    }

    /// Apaga as visitas com `from <= ts < to` (segundos Unix).
    pub fn remove_range(&mut self, from: u64, to: u64) -> usize {
        let before = self.visits.len();
        self.visits.retain(|v| v.ts < from || v.ts >= to);
        let n = before - self.visits.len();
        if n > 0 {
            self.removed();
        }
        n
    }

    /// Apaga as visitas de um site (o host e seus subdomínios).
    pub fn remove_host(&mut self, host: &str) -> usize {
        let host = host.to_ascii_lowercase();
        let before = self.visits.len();
        self.visits.retain(|v| {
            let h = url_host(&v.url);
            !(h == host || h.ends_with(&format!(".{host}")))
        });
        let n = before - self.visits.len();
        if n > 0 {
            self.removed();
        }
        n
    }

    /// Visitas mais recentes primeiro, filtradas por `query` (título ou
    /// endereço), só as anteriores a `before` (paginação), até `limit`.
    pub fn query(&self, query: &str, before: Option<u64>, limit: usize) -> Vec<Visit> {
        let q = fold(query.trim());
        self.visits
            .iter()
            .rev()
            .filter(|v| before.map_or(true, |b| v.ts < b))
            .filter(|v| q.is_empty() || fold(&v.title).contains(&q) || fold(&v.url).contains(&q))
            .take(limit)
            .cloned()
            .collect()
    }

    /// Sugestões para a barra de endereço: um por endereço, ordenados pela
    /// "frecência" (prefixo do domínio na frente, depois visitas e idade).
    pub fn suggest(&self, query: &str, limit: usize) -> Vec<Visit> {
        let q = crate::omnibox::fold(query.trim());
        if q.is_empty() || limit == 0 {
            return Vec::new();
        }
        let now = json::now_secs();
        let mut by_url: Vec<(Visit, f64, bool)> = Vec::new();
        let mut index: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
        for v in self.visits.iter().rev() {
            let age_days = now.saturating_sub(v.ts) as f64 / 86_400.0;
            let weight = 100.0 / (1.0 + age_days / 4.0);
            if let Some(&i) = index.get(v.url.as_str()) {
                by_url[i].1 += weight;
                continue;
            }
            let u = v.url.to_ascii_lowercase();
            let t = crate::omnibox::fold(&v.title);
            let host = rush_core::display_host(&v.url).to_ascii_lowercase();
            let scheme_less = u.split_once("://").map_or(u.as_str(), |(_, r)| r);
            let prefix = host.starts_with(&q) || scheme_less.starts_with(&q) || u.starts_with(&q);
            if !(prefix || u.contains(&q) || t.contains(&q)) {
                continue;
            }
            index.insert(v.url.as_str(), by_url.len());
            by_url.push((v.clone(), weight, prefix));
        }
        by_url.sort_by(|a, b| {
            b.2.cmp(&a.2)
                .then(b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal))
        });
        by_url.into_iter().take(limit).map(|(v, _, _)| v).collect()
    }

    /// As últimas páginas visitadas, sem repetir endereço.
    pub fn recent(&self, limit: usize) -> Vec<Visit> {
        let mut seen = std::collections::HashSet::new();
        let new = self.visits.iter().rev().filter(|v| seen.insert(&v.url));
        new.take(limit).cloned().collect()
    }

    /// Todas as visitas, da mais antiga à mais recente.
    pub fn visits(&self) -> &[Visit] {
        &self.visits
    }

    /// Sites visitados, dos mais recentes para os mais antigos, olhando as
    /// últimas `limit` visitas.
    pub fn hosts(&self, limit: usize) -> Vec<String> {
        let mut seen = std::collections::HashSet::new();
        self.visits
            .iter()
            .rev()
            .take(limit)
            .map(|v| rush_core::display_host(&v.url).to_ascii_lowercase())
            .filter(|h| !h.is_empty() && seen.insert(h.clone()))
            .collect()
    }

    /// Lista agrupada por dia (fuso do sistema) para `about:history`.
    pub fn days_json(&self, query: &str, before: Option<u64>, limit: usize) -> Json {
        let items = self.query(query, before, limit);
        let more = items.len() == limit;
        let last_ts = items.last().map(|v| v.ts);
        let now = json::now_secs();
        let today = local_day(now);
        let mut days: Vec<Json> = Vec::new();
        let mut cur_day: Option<i64> = None;
        let mut cur_start = 0u64;
        let mut cur: Vec<Json> = Vec::new();
        // Cada dia leva o intervalo dele (UTC), para "apagar este dia".
        let flush = |day: Option<i64>, start: u64, cur: &mut Vec<Json>, days: &mut Vec<Json>| {
            if let Some(d) = day {
                if !cur.is_empty() {
                    days.push(
                        Json::obj()
                            .with("label", day_label(d, today))
                            .with("start", start)
                            .with("end", local_day_start(start + 30 * 3600))
                            .with("items", Json::Arr(std::mem::take(cur))),
                    );
                }
            }
        };
        for v in items {
            let d = local_day(v.ts);
            if cur_day != Some(d) {
                flush(cur_day, cur_start, &mut cur, &mut days);
                cur_day = Some(d);
                cur_start = local_day_start(v.ts);
            }
            cur.push(
                Json::obj()
                    .with("url", v.url.as_str())
                    .with("title", v.title.as_str())
                    .with("host", rush_core::display_host(&v.url))
                    .with("ts", v.ts)
                    .with("time", local_time(v.ts)),
            );
        }
        flush(cur_day, cur_start, &mut cur, &mut days);
        Json::obj()
            .with("days", Json::Arr(days))
            .with("more", more)
            .with("next", last_ts)
            .with("total", self.visits.len())
    }
}

/// Resumo de uma visita que não diz o endereço (FNV-1a).
fn mark(v: &Visit) -> u64 {
    let b = v.url.bytes().chain(v.ts.to_le_bytes());
    b.fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn url_host(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let hostport = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = hostport.rsplit_once('@').map_or(hostport, |(_, h)| h);
    host.split(':').next().unwrap_or("").to_ascii_lowercase()
}

// ------------------------------------------------------------ datas locais

/// Segundos locais (fuso do sistema, com horário de verão daquela data).
pub fn local_secs(ts: u64) -> i64 {
    ts as i64 + rush_sys::utc_offset_minutes(ts) as i64 * 60
}

/// Dia local (dias desde 1970-01-01).
pub fn local_day(ts: u64) -> i64 {
    local_secs(ts).div_euclid(86_400)
}

/// "14:05" no fuso local.
pub fn local_time(ts: u64) -> String {
    let s = local_secs(ts).rem_euclid(86_400);
    format!("{:02}:{:02}", s / 3600, (s % 3600) / 60)
}

/// Data civil (ano, mês 1..=12, dia) de um número de dias desde 1970-01-01
/// (algoritmo de Howard Hinnant).
pub fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Dias desde 1970-01-01 de uma data civil (inverso de [`civil`]).
#[cfg(test)]
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

const MONTHS: [&str; 12] = [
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
const WEEKDAYS: [&str; 7] = [
    "quinta-feira",
    "sexta-feira",
    "sábado",
    "domingo",
    "segunda-feira",
    "terça-feira",
    "quarta-feira",
];

/// "Hoje · domingo, 20 de dezembro de 2026".
pub fn day_label(day: i64, today: i64) -> String {
    let (y, m, d) = civil(day);
    let wd = WEEKDAYS[day.rem_euclid(7) as usize];
    let date = format!("{wd}, {d} de {} de {y}", MONTHS[(m - 1) as usize]);
    match today - day {
        0 => format!("Hoje · {date}"),
        1 => format!("Ontem · {date}"),
        _ => date[..1].to_uppercase() + &date[1..],
    }
}

/// Começo (segundos Unix) do dia local que contém `ts`.
pub fn local_day_start(ts: u64) -> u64 {
    let day = local_day(ts);
    let local_midnight = day * 86_400;
    let off = rush_sys::utc_offset_minutes(ts) as i64 * 60;
    (local_midnight - off).max(0) as u64
}

// ------------------------------------------------------------ instância global

pub fn store() -> &'static Mutex<History> {
    static STORE: OnceLock<Mutex<History>> = OnceLock::new();
    STORE.get_or_init(|| {
        let path = crate::internal::profile_dir().map(|d| d.join("history.jsonl"));
        Mutex::new(History::load(path))
    })
}

pub fn lock() -> std::sync::MutexGuard<'static, History> {
    store().lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_reloads_and_title_updates() {
        let mut h = History::empty(None);
        h.record_at("https://a.test/", "", 1000);
        h.record_at("https://a.test/", "Título A", 1005);
        h.record_at("https://b.test/", "B", 1010);
        h.record_at("https://a.test/", "A de novo", 1020);
        h.record_at("https://a.test/", "", 1020 + MERGE_SECS + 1);
        assert_eq!(h.len(), 4);
        assert_eq!(h.query("", None, 10)[3].title, "Título A");
        let recent: Vec<String> = h.recent(5).into_iter().map(|v| v.url).collect();
        assert_eq!(recent, ["https://a.test/", "https://b.test/"]);
        // about: e data: não entram.
        h.record_at("about:history", "x", 5000);
        assert_eq!(h.len(), 4);
    }

    #[test]
    fn delete_item_range_and_host() {
        let mut h = History::empty(None);
        for (i, u) in [
            "https://a.test/1",
            "https://www.b.test/",
            "https://b.test/x",
            "https://c.test/",
        ]
        .iter()
        .enumerate()
        {
            h.record_at(u, "", 100 * (i as u64 + 1));
        }
        assert!(h.remove_visit("https://a.test/1", 100));
        assert!(!h.remove_visit("https://a.test/1", 100));
        assert_eq!(h.remove_host("b.test"), 2);
        h.record_at("https://d.test/", "", 500);
        assert_eq!(h.remove_range(450, 600), 1);
        assert_eq!(h.query("", None, 10).len(), 1);
    }

    #[test]
    fn query_paginates_and_searches() {
        let mut h = History::empty(None);
        for i in 0..10u64 {
            h.record_at(
                &format!("https://site{i}.test/"),
                &format!("Página Número {i}"),
                100 + i * 10,
            );
        }
        let first = h.query("", None, 4);
        assert_eq!(first[0].url, "https://site9.test/");
        let next = h.query("", Some(first[3].ts), 4);
        assert_eq!(next[0].url, "https://site5.test/");
        assert_eq!(h.query("numero 3", None, 10).len(), 1);
    }

    #[test]
    fn suggest_prefers_prefix_and_frequency() {
        let mut h = History::empty(None);
        let now = json::now_secs();
        h.record_at("https://github.com/rust", "Rust", now - 4000);
        h.record_at("https://gist.github.com/", "Gist", now - 3000);
        h.record_at("https://github.com/rust", "Rust", now - 100);
        h.record_at("https://example.com/about-gi", "Ex", now - 50);
        let s = h.suggest("gi", 5);
        assert_eq!(s.len(), 3);
        assert_eq!(s[0].url, "https://github.com/rust");
        assert_eq!(s[2].url, "https://example.com/about-gi");
    }

    #[test]
    fn persists_and_rewrites_on_delete() {
        let dir = std::env::temp_dir().join(format!("rush-hist2-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("history.jsonl");
        {
            let mut h = History::load(Some(path.clone()));
            h.record_at("https://a.test/", "A", 10);
            h.record_at("https://b.test/", "B", 20);
            h.remove_url("https://a.test/");
        }
        let h = History::load(Some(path));
        assert_eq!(h.len(), 1);
        assert_eq!(h.query("", None, 5)[0].title, "B");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn civil_dates() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(20_807), (2026, 12, 20));
        assert_eq!(days_from_civil(2026, 12, 20), 20_807);
        assert_eq!(days_from_civil(2000, 2, 29), civil_inv(2000, 2, 29));
        assert_eq!(
            day_label(20_807, 20_807),
            "Hoje · domingo, 20 de dezembro de 2026"
        );
        assert_eq!(
            day_label(20_806, 20_807),
            "Ontem · sábado, 19 de dezembro de 2026"
        );
        assert_eq!(day_label(20_800, 20_807), "Domingo, 13 de dezembro de 2026");
    }

    fn civil_inv(y: i64, m: u32, d: u32) -> i64 {
        let n = days_from_civil(y, m, d);
        assert_eq!(civil(n), (y, m, d));
        n
    }
}
