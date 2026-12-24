//! Porta para os dados de idioma do sistema. O motor sabe en-US e pt-BR
//! sozinho; os outros idiomas (e os fusos) vêm de quem embute, que no Windows
//! usa o ICU do próprio sistema (ver `rush-webapi/src/icu.rs`). Sem porta,
//! outros idiomas caem em en-US e o fuso é o da variável `TZ`, ou UTC.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use crate::tz::Zone;

/// Partes de um texto formatado: o `type` do `formatToParts` e o trecho.
pub type Parts = Vec<(&'static str, String)>;

/// Um pedido de padrão de data.
#[derive(Clone, Debug, Default)]
pub struct DatePattern {
    /// Campos no "esqueleto" do CLDR (`yMMMd`); `j` é a hora do idioma. Vazio
    /// quando o pedido é por estilo.
    pub skeleton: String,
    /// `dateStyle` e `timeStyle`: 0 full, 1 long, 2 medium, 3 short.
    pub date_style: Option<u8>,
    pub time_style: Option<u8>,
    /// Letra da hora pedida (`h`, `H`, `K`, `k`) ou a do idioma.
    pub hour: Option<char>,
}

#[derive(Clone, Copy, Debug)]
pub struct Collation {
    /// 1 = letra, 2 = acentos, 3 = tudo.
    pub level: u8,
    pub case_level: bool,
    pub numeric: bool,
    pub ignore_punctuation: bool,
    /// `Some(true)`: maiúsculas primeiro.
    pub upper_first: Option<bool>,
}

/// Os `locale` são tags BCP 47, com a extensão `-u-` quando a página a pede.
/// `None` quer dizer "não sei": quem chama segue com o que tem.
pub trait IntlHost: Send + Sync {
    /// Fuso da pessoa, com o histórico.
    fn local_zone(&self) -> Option<Zone>;
    fn zone(&self, name: &str) -> Option<Zone>;
    /// Nomes que [`IntlHost::zone`] aceita.
    fn zone_names(&self) -> Option<Vec<String>>;

    /// Existem dados deste idioma?
    fn supports(&self, locale: &str) -> bool;
    /// Calendário e algarismos que o idioma usa.
    fn defaults(&self, locale: &str) -> Option<(String, String)>;

    fn date_pattern(&self, locale: &str, want: &DatePattern) -> Option<String>;
    fn date_parts(&self, locale: &str, zone: &str, pattern: &str, t: f64) -> Option<Parts>;
    fn date_range(&self, locale: &str, zone: &str, pattern: &str, a: f64, b: f64)
        -> Option<String>;

    /// `skeleton`: "number skeleton" do ICU (`currency/EUR precision-integer`).
    fn number_parts(&self, locale: &str, skeleton: &str, x: f64) -> Option<Parts>;
    fn plural(&self, locale: &str, ordinal: bool, x: f64) -> Option<String>;
    fn plural_categories(&self, locale: &str, ordinal: bool) -> Option<Vec<String>>;
    /// `style`: 0 long, 1 short, 2 narrow. `unit` no singular.
    fn relative(&self, locale: &str, style: u8, auto: bool, unit: &str, v: f64) -> Option<String>;
    /// `kind`: 0 "e", 1 "ou", 2 unidades.
    fn list(&self, locale: &str, kind: u8, style: u8, items: &[String]) -> Option<String>;
    fn compare(&self, locale: &str, how: &Collation, a: &[u16], b: &[u16]) -> Option<Ordering>;
}

static HOST: OnceLock<Box<dyn IntlHost>> = OnceLock::new();

/// Liga a porta, uma vez por processo. Vale para todos os ambientes: página,
/// quadros internos e workers.
pub fn set_intl_host(host: Box<dyn IntlHost>) {
    let _ = HOST.set(host);
}

pub(crate) fn host() -> Option<&'static dyn IntlHost> {
    HOST.get().map(|h| &**h)
}

/// O fuso da pessoa: a variável `TZ`, o sistema, ou UTC.
pub(crate) fn local_zone() -> Arc<Zone> {
    static LOCAL: OnceLock<Arc<Zone>> = OnceLock::new();
    LOCAL
        .get_or_init(|| {
            std::env::var("TZ")
                .ok()
                .and_then(|s| crate::builtins::date::zone_named(&s))
                .or_else(|| host()?.local_zone().map(Arc::new))
                .unwrap_or_else(|| Arc::new(Zone::fixed("UTC", 0)))
        })
        .clone()
}

/// Um fuso da base, lido uma vez.
pub(crate) fn zone(name: &str) -> Option<Arc<Zone>> {
    static SEEN: OnceLock<Mutex<HashMap<String, Arc<Zone>>>> = OnceLock::new();
    let host = host()?;
    let key = name.to_ascii_lowercase();
    let lock = || {
        SEEN.get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    };
    if let Some(z) = lock().get(&key) {
        return Some(z.clone());
    }
    let z = Arc::new(host.zone(name)?);
    lock().insert(key, z.clone());
    Some(z)
}
