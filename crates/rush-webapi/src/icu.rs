//! Fusos e idiomas pelos dados do Windows (porta `rush_js::intl_host`).
//!
//! - **Fusos**: lidos direto dos arquivos `.res` que o Windows guarda para o
//!   ICU dele (`rush_js::tz`), sem carregar o ICU: `Date` é usado por quase
//!   toda página, e carregar o ICU custa perto de 20 ms por processo.
//! - **Idiomas**: `icu.dll`, a cópia do ICU que o Windows 10 1903 em diante
//!   traz em `System32` (antes, `icuin.dll`/`icuuc.dll`). É API do sistema,
//!   como a CNG (ADR 0002): só as funções C, carregadas na primeira vez que a
//!   página pede um idioma que o motor não sabe sozinho.
//!
//! Tudo funciona dentro da sandbox do renderer: os arquivos são do sistema e
//! a DLL é assinada pela Microsoft. Só a região da pessoa (que escolhe a
//! cidade do fuso) pode não ser legível lá; por isso o navegador passa o nome
//! pronto na partida ([`set_local_zone`]).

use std::sync::OnceLock;

/// Nome do fuso da pessoa informado pelo processo principal.
static LOCAL: OnceLock<String> = OnceLock::new();

/// Fixa o nome do fuso local (vem do processo principal).
pub fn set_local_zone(name: &str) {
    let ok = !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/_+-".contains(&b));
    if ok {
        let _ = LOCAL.set(name.into());
    }
}

/// Liga a porta de idiomas e fusos; repetir não custa.
pub(crate) fn install() {
    #[cfg(windows)]
    {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| rush_js::intl_host::set_intl_host(Box::new(imp::System)));
    }
}

/// Nome IANA do fuso do sistema.
pub fn system_zone_name() -> Option<String> {
    #[cfg(windows)]
    {
        imp::zone_name()
    }
    #[cfg(not(windows))]
    None
}

#[cfg(windows)]
mod imp {
    use std::cell::RefCell;
    use std::cmp::Ordering;
    use std::collections::HashSet;
    use std::ffi::{c_char, c_void, CStr, CString};
    use std::ptr::{null, null_mut};
    use std::sync::OnceLock;

    use rush_js::intl_host::{Collation, DatePattern, IntlHost, Parts};
    use rush_js::tz::{iana_from_windows, Change, Clock, Day, Rule, Zone};
    use windows_sys::Win32::Foundation::{HMODULE, SYSTEMTIME};
    use windows_sys::Win32::Globalization::{GetGeoInfoW, GetUserGeoID, GEOCLASS_NATION, GEO_ISO2};
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    use windows_sys::Win32::System::Time::{
        GetDynamicTimeZoneInformation, GetTimeZoneInformationForYear,
        DYNAMIC_TIME_ZONE_INFORMATION, TIME_ZONE_INFORMATION,
    };

    pub(super) struct System;

    // -------------------------------------------------------------- fusos

    fn icu_file(name: &str) -> Option<Vec<u8>> {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        std::fs::read(
            std::path::Path::new(&root)
                .join("Globalization\\ICU")
                .join(name),
        )
        .ok()
    }

    fn dynamic_info() -> DYNAMIC_TIME_ZONE_INFORMATION {
        // SAFETY: estrutura C de saída, preenchida pela chamada.
        unsafe {
            let mut d: DYNAMIC_TIME_ZONE_INFORMATION = std::mem::zeroed();
            GetDynamicTimeZoneInformation(&mut d);
            d
        }
    }

    fn region() -> String {
        let mut b = [0u16; 8];
        // SAFETY: `b` tem o tamanho informado.
        let n = unsafe {
            GetGeoInfoW(
                GetUserGeoID(GEOCLASS_NATION as i32),
                GEO_ISO2,
                b.as_mut_ptr(),
                b.len() as i32,
                0,
            )
        };
        text(&b[..(n.max(1) - 1) as usize])
    }

    fn text(u: &[u16]) -> String {
        String::from_utf16_lossy(u)
    }

    pub(super) fn zone_name() -> Option<String> {
        let d = dynamic_info();
        // "Ajustar automaticamente" desligado num fuso com horário de verão:
        // só o deslocamento vale.
        if d.DynamicDaylightTimeDisabled {
            let mut on = d;
            on.DynamicDaylightTimeDisabled = false;
            if let Some(Ok(_)) = year_rule(&on, current_year()) {
                return Some(offset_name(-(d.Bias + d.StandardBias)));
            }
        }
        let key = &d.TimeZoneKeyName;
        let len = key.iter().position(|&c| c == 0).unwrap_or(key.len());
        iana_from_windows(
            &icu_file("windowsZones.res")?,
            &text(&key[..len]),
            &region(),
        )
    }

    /// Nome de um deslocamento em minutos (`Etc/GMT` conta ao contrário).
    fn offset_name(min: i32) -> String {
        match min {
            0 => "UTC".into(),
            m if m % 60 == 0 => format!("Etc/GMT{:+}", -m / 60),
            m => format!(
                "{}{:02}:{:02}",
                if m < 0 { '-' } else { '+' },
                m.abs() / 60,
                m.abs() % 60
            ),
        }
    }

    fn current_year() -> i64 {
        let days = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() / 86_400);
        1970 + (days as f64 / 365.2425) as i64
    }

    /// Horário de verão de `year` segundo o Windows; `Err` é o deslocamento
    /// de um ano sem ele.
    fn year_rule(d: &DYNAMIC_TIME_ZONE_INFORMATION, year: i64) -> Option<Result<Rule, i32>> {
        // SAFETY: estruturas C; a de saída é preenchida pela chamada.
        let i = unsafe {
            let mut i: TIME_ZONE_INFORMATION = std::mem::zeroed();
            if GetTimeZoneInformationForYear(year as u16, d, &mut i) == 0 {
                return None;
            }
            i
        };
        let standard = -(i.Bias + i.StandardBias) * 60;
        if i.StandardDate.wMonth == 0 || i.DaylightDate.wMonth == 0 {
            return Some(Err(-i.Bias * 60));
        }
        let change = |s: &SYSTEMTIME| Change {
            month: s.wMonth as u32 - 1,
            day: if s.wYear != 0 {
                Day::Fixed(s.wDay as u32)
            } else if s.wDay >= 5 {
                Day::Nth(s.wDayOfWeek as u32, -1)
            } else {
                Day::Nth(s.wDayOfWeek as u32, s.wDay as i32)
            },
            // 23:59:59,999 quer dizer meia-noite.
            time: s.wHour as i32 * 3600
                + s.wMinute as i32 * 60
                + s.wSecond as i32
                + (s.wMilliseconds >= 500) as i32,
            clock: Clock::Wall,
        };
        Some(Ok(Rule {
            start: change(&i.DaylightDate),
            end: change(&i.StandardDate),
            standard,
            daylight: -(i.Bias + i.DaylightBias) * 60,
        }))
    }

    /// Acerta os anos em que o Windows sabe mais que a base IANA que ele
    /// traz: leis novas chegam antes ao registro do que aos arquivos do ICU.
    ///
    /// `check` confere antes se os dois concordam no ano `first`: um nome que
    /// não é o do fuso desta máquina não ganha as regras dela.
    fn follow_windows(zone: &mut Zone, first: i64, check: bool) {
        let d = dynamic_info();
        let now = current_year();
        let rules: Option<Vec<_>> = (first..=now + 1).map(|y| year_rule(&d, y)).collect();
        let Some(rules) = rules else { return };
        let pick = |y: i64| rules[((y - first) as usize).min(rules.len() - 1)];
        // Confere cada mês de cada ano; do primeiro que diferir em diante,
        // vale o Windows.
        let start = zone.clone();
        let differs = |y: i64| {
            let mut w = Zone::fixed("", 0);
            w.replace_from(y, pick);
            (0..12).any(|m| {
                let t = (rush_js::tz::days(y, m, 15) * 86_400_000) as f64;
                w.at(t).offset_ms != start.at(t).offset_ms
            })
        };
        if check && differs(first) {
            return;
        }
        if let Some(y) = (first..=now + 1).find(|&y| differs(y)) {
            zone.replace_from(y, pick);
        }
    }

    // --------------------------------------------------------------- ICU

    type Status = *mut i32;
    type Obj = *mut c_void;
    type Chars = *const c_char;

    macro_rules! icu {
        ($($name:ident: fn($($t:ty),*) $(-> $r:ty)?;)*) => {
            /// Funções usadas do ICU. As que faltarem numa versão antiga
            /// ficam `None` e o pedido cai no caminho próprio do motor.
            #[allow(non_snake_case)]
            struct Icu { $($name: Option<unsafe extern "C" fn($($t),*) $(-> $r)?>,)* }

            impl Icu {
                fn load() -> Icu {
                    let libs = libraries();
                    Icu { $($name: {
                        let p = find(&libs, concat!(stringify!($name), "\0").as_bytes());
                        // SAFETY: assinatura conforme os cabeçalhos do ICU
                        // (`unicode/*.h`, API C estável).
                        p.map(|p| unsafe { std::mem::transmute::<Raw, _>(p) })
                    },)* }
                }
            }
        };
    }

    type Raw = unsafe extern "system" fn() -> isize;

    icu! {
        uloc_countAvailable: fn() -> i32;
        uloc_getAvailable: fn(i32) -> Chars;
        uloc_forLanguageTag: fn(Chars, *mut c_char, i32, *mut i32, Status) -> i32;
        uloc_toUnicodeLocaleType: fn(Chars, Chars) -> Chars;
        ucal_open: fn(*const u16, i32, Chars, i32, Status) -> Obj;
        ucal_close: fn(Obj);
        ucal_getType: fn(Obj, Status) -> Chars;
        ucal_setGregorianChange: fn(Obj, f64, Status);
        unumsys_open: fn(Chars, Status) -> Obj;
        unumsys_close: fn(Obj);
        unumsys_getName: fn(Obj) -> Chars;
        udat_open: fn(i32, i32, Chars, *const u16, i32, *const u16, i32, Status) -> Obj;
        udat_close: fn(Obj);
        udat_toPattern: fn(Obj, i8, *mut u16, i32, Status) -> i32;
        udat_getCalendar: fn(Obj) -> Obj;
        udat_formatForFields: fn(Obj, f64, *mut u16, i32, Obj, Status) -> i32;
        ufieldpositer_open: fn(Status) -> Obj;
        ufieldpositer_close: fn(Obj);
        ufieldpositer_next: fn(Obj, *mut i32, *mut i32) -> i32;
        udatpg_open: fn(Chars, Status) -> Obj;
        udatpg_close: fn(Obj);
        udatpg_getSkeleton: fn(Obj, *const u16, i32, *mut u16, i32, Status) -> i32;
        udatpg_getBestPatternWithOptions: fn(Obj, *const u16, i32, i32, *mut u16, i32, Status) -> i32;
        udtitvfmt_open: fn(Chars, *const u16, i32, *const u16, i32, Status) -> Obj;
        udtitvfmt_close: fn(Obj);
        udtitvfmt_format: fn(Obj, f64, f64, *mut u16, i32, Obj, Status) -> i32;
        unumf_openForSkeletonAndLocale: fn(*const u16, i32, Chars, Status) -> Obj;
        unumf_close: fn(Obj);
        unumf_openResult: fn(Status) -> Obj;
        unumf_closeResult: fn(Obj);
        unumf_formatDouble: fn(Obj, f64, Obj, Status);
        unumf_resultToString: fn(Obj, *mut u16, i32, Status) -> i32;
        unumf_resultGetAllFieldPositions: fn(Obj, Obj, Status);
        uplrules_openForType: fn(Chars, i32, Status) -> Obj;
        uplrules_close: fn(Obj);
        uplrules_select: fn(Obj, f64, *mut u16, i32, Status) -> i32;
        uplrules_getKeywords: fn(Obj, Status) -> Obj;
        uenum_next: fn(Obj, *mut i32, Status) -> Chars;
        uenum_close: fn(Obj);
        ureldatefmt_open: fn(Chars, Obj, i32, i32, Status) -> Obj;
        ureldatefmt_close: fn(Obj);
        ureldatefmt_format: fn(Obj, f64, i32, *mut u16, i32, Status) -> i32;
        ureldatefmt_formatNumeric: fn(Obj, f64, i32, *mut u16, i32, Status) -> i32;
        ulistfmt_openForType: fn(Chars, i32, i32, Status) -> Obj;
        ulistfmt_close: fn(Obj);
        ulistfmt_format: fn(Obj, *const *const u16, *const i32, i32, *mut u16, i32, Status) -> i32;
        ucol_open: fn(Chars, Status) -> Obj;
        ucol_close: fn(Obj);
        ucol_setAttribute: fn(Obj, i32, i32, Status);
        ucol_strcoll: fn(Obj, *const u16, i32, *const u16, i32) -> i32;
    }

    fn libraries() -> Vec<HMODULE> {
        let open = |name: &str| {
            let w: Vec<u16> = name.encode_utf16().chain([0]).collect();
            // SAFETY: nome terminado em zero; só procura em `System32`.
            let h = unsafe { LoadLibraryExW(w.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
            (!h.is_null()).then_some(h)
        };
        match open("icu.dll") {
            Some(h) => vec![h],
            None => ["icuin.dll", "icuuc.dll"]
                .into_iter()
                .filter_map(open)
                .collect(),
        }
    }

    fn find(libs: &[HMODULE], name: &[u8]) -> Option<Raw> {
        // SAFETY: `name` termina em zero; os módulos ficam carregados.
        libs.iter()
            .find_map(|&h| unsafe { GetProcAddress(h, name.as_ptr()) })
    }

    fn icu() -> &'static Icu {
        static ICU: OnceLock<Icu> = OnceLock::new();
        ICU.get_or_init(Icu::load)
    }

    /// Tag BCP 47 → identificador do ICU (`de-u-nu-latn` → `de@numbers=latn`).
    fn locale(tag: &str) -> Option<CString> {
        let tag = CString::new(tag).ok()?;
        let mut out = vec![0u8; 160];
        let (mut parsed, mut st) = (0, 0);
        // SAFETY: `out` tem o tamanho informado; sobra um zero no fim.
        let n = unsafe {
            (icu().uloc_forLanguageTag?)(
                tag.as_ptr(),
                out.as_mut_ptr().cast(),
                out.len() as i32 - 1,
                &mut parsed,
                &mut st,
            )
        };
        if st > 0 || n <= 0 {
            return None;
        }
        out.truncate(n as usize);
        CString::new(out).ok()
    }

    /// Chama uma função que escreve texto UTF-16, aumentando o espaço quando
    /// ela pede.
    fn read(mut f: impl FnMut(*mut u16, i32, Status) -> i32) -> Option<Vec<u16>> {
        let mut b = vec![0u16; 128];
        for _ in 0..2 {
            let mut st = 0;
            let n = f(b.as_mut_ptr(), b.len() as i32, &mut st);
            // U_BUFFER_OVERFLOW_ERROR
            if st == 15 && n > 0 {
                b = vec![0; n as usize + 1];
                continue;
            }
            if st > 0 || n < 0 {
                return None;
            }
            b.truncate(n as usize);
            return Some(b);
        }
        None
    }

    /// Objeto do ICU com a função que o fecha.
    struct Handle(Obj, unsafe extern "C" fn(Obj));

    impl Handle {
        fn new(o: Obj, status: i32, close: unsafe extern "C" fn(Obj)) -> Option<Handle> {
            if o.is_null() {
                return None;
            }
            let h = Handle(o, close);
            (status <= 0).then_some(h)
        }
    }

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: aberto pela função de par correspondente, uma vez.
            unsafe { (self.1)(self.0) }
        }
    }

    thread_local! {
        /// Formatadores abertos, do mais ao menos recente: abrir custa
        /// milissegundos, e as páginas repetem o mesmo em listas inteiras.
        static OPEN: RefCell<Vec<(String, Handle)>> = const { RefCell::new(Vec::new()) };
    }

    /// Usa o objeto `key`, abrindo se preciso.
    fn with<R>(
        key: String,
        open: impl FnOnce() -> Option<Handle>,
        f: impl FnOnce(Obj) -> Option<R>,
    ) -> Option<R> {
        OPEN.with(|c| {
            let mut c = c.borrow_mut();
            match c.iter().position(|e| e.0 == key) {
                Some(i) => c[..=i].rotate_right(1),
                None => {
                    c.insert(0, (key, open()?));
                    c.truncate(24);
                }
            }
            f(c[0].1 .0)
        })
    }

    fn units(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    /// O texto partido pelos campos que `it` aponta. `name` dá o tipo de cada
    /// campo; onde vários se sobrepõem (o separador de milhar dentro da parte
    /// inteira) vale o menor.
    fn split(
        text_units: &[u16],
        it: &Handle,
        name: impl Fn(i32, &[u16]) -> &'static str,
    ) -> Option<Parts> {
        let next = icu().ufieldpositer_next?;
        // Tipo e número do trecho de cada unidade: dois campos iguais e
        // vizinhos continuam separados.
        let mut spans = Vec::new();
        loop {
            let (mut a, mut b) = (0, 0);
            // SAFETY: iterador aberto; saídas locais.
            let field = unsafe { next(it.0, &mut a, &mut b) };
            if field < 0 {
                break;
            }
            spans.push((field, a.max(0) as usize, b.max(0) as usize));
        }
        spans.sort_by_key(|&(_, a, b)| std::cmp::Reverse(b.saturating_sub(a)));
        let mut kind: Vec<(&'static str, usize)> = vec![("literal", 0); text_units.len()];
        for (i, (field, a, b)) in spans.into_iter().enumerate() {
            if let Some(s) = kind.get_mut(a..b) {
                let n = name(field, &text_units[a..b]);
                if n != "literal" {
                    s.fill((n, i + 1));
                }
            }
        }
        let mut out: Parts = Vec::new();
        let mut start = 0;
        for i in 1..=text_units.len() {
            if i == text_units.len() || kind[i] != kind[start] {
                out.push((kind[start].0, text(&text_units[start..i])));
                start = i;
            }
        }
        Some(out)
    }

    fn positions() -> Option<Handle> {
        let mut st = 0;
        // SAFETY: devolve um objeto novo.
        let o = unsafe { (icu().ufieldpositer_open?)(&mut st) };
        Handle::new(o, st, icu().ufieldpositer_close?)
    }

    /// `UDateFormatField` → tipo do `formatToParts`.
    fn date_field(f: i32, _: &[u16]) -> &'static str {
        match f {
            0 => "era",
            1 | 18 | 20 => "year",
            2 | 26 => "month",
            3 => "day",
            4 | 5 | 15 | 16 => "hour",
            6 => "minute",
            7 => "second",
            8 => "fractionalSecond",
            9 | 19 | 25 => "weekday",
            14 | 35 | 36 => "dayPeriod",
            17 | 23 | 24 | 29 | 31 | 32 | 33 => "timeZoneName",
            30 => "yearName",
            34 => "relatedYear",
            _ => "literal",
        }
    }

    /// `UNumberFormatFields` → tipo do `formatToParts`.
    fn number_field(f: i32, s: &[u16]) -> &'static str {
        match f {
            0 if s == [0x221e] => "infinity",
            0 if s.iter().any(|&c| c == b'N' as u16) => "nan",
            0 => "integer",
            1 => "fraction",
            2 => "decimal",
            3 => "exponentSeparator",
            4 => "exponentMinusSign",
            5 => "exponentInteger",
            6 => "group",
            7 => "currency",
            8 => "percentSign",
            10 if s.contains(&(b'+' as u16)) => "plusSign",
            10 => "minusSign",
            11 => "unit",
            12 => "compact",
            _ => "literal",
        }
    }

    fn open_date(loc: &CStr, styles: (i32, i32), zone: &str, pattern: &str) -> Option<Handle> {
        // O ICU escreve deslocamentos soltos como "GMT+05:30".
        let zone = if zone.starts_with(['+', '-']) {
            units(&format!("GMT{zone}"))
        } else {
            units(zone)
        };
        let p = units(pattern);
        let mut st = 0;
        // SAFETY: textos com o tamanho informado, vivos durante a chamada.
        let h = unsafe {
            Handle::new(
                (icu().udat_open?)(
                    styles.0,
                    styles.1,
                    loc.as_ptr(),
                    zone.as_ptr(),
                    zone.len() as i32,
                    p.as_ptr(),
                    p.len() as i32,
                    &mut st,
                ),
                st,
                icu().udat_close?,
            )?
        };
        // O calendário do JavaScript é gregoriano desde sempre; o do ICU vira
        // juliano antes de 1582. Outros calendários recusam, sem problema.
        if let (Some(cal), Some(set)) = (icu().udat_getCalendar, icu().ucal_setGregorianChange) {
            // SAFETY: o calendário pertence ao formatador, aberto acima.
            unsafe { set(cal(h.0), -8.64e15, &mut 0) };
        }
        Some(h)
    }

    /// Abre com `f` um objeto que só depende do idioma.
    fn open_for(
        tag: &str,
        close: Option<unsafe extern "C" fn(Obj)>,
        f: impl FnOnce(Chars, Status) -> Option<Obj>,
    ) -> Option<Handle> {
        let loc = locale(tag)?;
        let mut st = 0;
        let o = f(loc.as_ptr(), &mut st)?;
        Handle::new(o, st, close?)
    }

    fn skeleton_of(pattern: &str) -> Option<String> {
        let p = units(pattern);
        let f = icu().udatpg_getSkeleton?;
        // SAFETY: o primeiro argumento não é usado (documentado no ICU).
        read(|b, n, st| unsafe { f(null_mut(), p.as_ptr(), p.len() as i32, b, n, st) })
            .map(|s| text(&s))
    }

    fn best_pattern(tag: &str, skeleton: &str) -> Option<String> {
        let sk = units(skeleton);
        // Respeita "hora com dois dígitos" (UDATPG_MATCH_HOUR_FIELD_LENGTH).
        const HOUR_LENGTH: i32 = 1 << 11;
        with(
            format!("g|{tag}"),
            || {
                // SAFETY: `l` é texto terminado em zero.
                open_for(tag, icu().udatpg_close, |l, st| unsafe {
                    Some((icu().udatpg_open?)(l, st))
                })
            },
            |g| {
                let f = icu().udatpg_getBestPatternWithOptions?;
                // SAFETY: `g` aberto; `b` tem `n` unidades.
                read(|b, n, st| unsafe {
                    f(g, sk.as_ptr(), sk.len() as i32, HOUR_LENGTH, b, n, st)
                })
                .map(|p| text(&p))
            },
        )
    }

    /// Troca a letra da hora fora das aspas.
    fn with_hour(p: &str, hour: char) -> String {
        let mut quoted = false;
        p.chars()
            .map(|c| {
                quoted ^= c == '\'';
                if !quoted && matches!(c, 'h' | 'H' | 'K' | 'k' | 'j') {
                    hour
                } else {
                    c
                }
            })
            .collect()
    }

    /// Chrome e Firefox trocam o espaço fino do CLDR 42 por um comum: muitos
    /// sites leem o texto da hora.
    fn plain_spaces(p: Parts) -> Parts {
        p.into_iter()
            .map(|(k, s)| (k, s.replace('\u{202f}', " ")))
            .collect()
    }

    impl IntlHost for System {
        fn local_zone(&self) -> Option<Zone> {
            let name = match super::LOCAL.get() {
                Some(n) => Some(n.clone()),
                None => zone_name(),
            };
            let known = name.as_deref().and_then(|n| {
                Zone::from_icu(&icu_file("zoneinfo64.res")?, n)
                    // Deslocamento sem nome na base.
                    .or_else(|| offset_zone(n))
            });
            // Os arquivos vão até 2022; as leis de depois só o registro tem.
            let ours = known.is_some();
            let (mut z, first) = match known {
                Some(z) => (z, 2022),
                None => {
                    let d = dynamic_info();
                    let min = -(d.Bias + d.StandardBias);
                    let z = Zone::fixed(name.as_deref().unwrap_or(&offset_name(min)), min * 60);
                    (z, 1970)
                }
            };
            if !dynamic_info().DynamicDaylightTimeDisabled {
                follow_windows(&mut z, first, ours);
            }
            Some(z)
        }

        fn zone(&self, name: &str) -> Option<Zone> {
            Zone::from_icu(&icu_file("zoneinfo64.res")?, name)
        }

        fn zone_names(&self) -> Option<Vec<String>> {
            rush_js::tz::icu_names(&icu_file("zoneinfo64.res")?)
        }

        fn supports(&self, tag: &str) -> bool {
            static KNOWN: OnceLock<HashSet<String>> = OnceLock::new();
            let known = KNOWN.get_or_init(|| {
                let (Some(count), Some(get)) = (icu().uloc_countAvailable, icu().uloc_getAvailable)
                else {
                    return HashSet::new();
                };
                // SAFETY: índices dentro da contagem; textos estáticos.
                (0..unsafe { count() })
                    .filter_map(|i| unsafe {
                        let p = get(i);
                        (!p.is_null()).then(|| CStr::from_ptr(p).to_string_lossy().into_owned())
                    })
                    .filter_map(|l| l.split('_').next().map(str::to_owned))
                    .collect()
            });
            // O ICU acha o parente mais próximo (`de-XX` → `de`); basta ter
            // o idioma. `no` é o apelido de `nb`.
            tag.split('-')
                .next()
                .is_some_and(|l| known.contains(l) || l == "no")
        }

        fn defaults(&self, tag: &str) -> Option<(String, String)> {
            let loc = locale(tag)?;
            let mut st = 0;
            // SAFETY: objetos abertos e fechados aqui; os textos copiados.
            unsafe {
                let ns = Handle::new(
                    (icu().unumsys_open?)(loc.as_ptr(), &mut st),
                    st,
                    icu().unumsys_close?,
                )?;
                let nu = CStr::from_ptr((icu().unumsys_getName?)(ns.0));
                let nu = nu.to_str().ok()?.to_owned();
                let cal = Handle::new(
                    (icu().ucal_open?)(null(), 0, loc.as_ptr(), 0, &mut st),
                    st,
                    icu().ucal_close?,
                )?;
                let kind = (icu().ucal_getType?)(cal.0, &mut st);
                let bcp = (icu().uloc_toUnicodeLocaleType?)(c"calendar".as_ptr(), kind);
                if st > 0 || bcp.is_null() {
                    return None;
                }
                Some((CStr::from_ptr(bcp).to_str().ok()?.to_owned(), nu))
            }
        }

        fn date_pattern(&self, tag: &str, want: &DatePattern) -> Option<String> {
            if want.date_style.is_none() && want.time_style.is_none() {
                let p = best_pattern(tag, &want.skeleton)?;
                return Some(match want.hour {
                    Some(h) => with_hour(&p, h),
                    None => p,
                });
            }
            let code = |s: Option<u8>| s.map_or(-1, i32::from);
            let f = open_date(
                &locale(tag)?,
                (code(want.time_style), code(want.date_style)),
                "UTC",
                "",
            )?;
            let get = icu().udat_toPattern?;
            // SAFETY: formatador aberto; `b` tem `n` unidades.
            let p = text(&read(|b, n, st| unsafe { get(f.0, 0, b, n, st) })?);
            let Some(h) = want.hour.filter(|_| want.time_style.is_some()) else {
                return Some(p);
            };
            // 12 ↔ 24 horas: refaz o padrão com a hora pedida.
            let sk: String = with_hour(&skeleton_of(&p)?, if "hK".contains(h) { 'h' } else { 'H' })
                .chars()
                .filter(|c| !matches!(c, 'a' | 'b' | 'B'))
                .collect();
            Some(with_hour(&best_pattern(tag, &sk)?, h))
        }

        fn date_parts(&self, tag: &str, zone: &str, pattern: &str, t: f64) -> Option<Parts> {
            with(
                format!("d|{tag}|{zone}|{pattern}"),
                || open_date(&locale(tag)?, (-2, -2), zone, pattern),
                |f| {
                    let it = positions()?;
                    let get = icu().udat_formatForFields?;
                    // SAFETY: objetos abertos; `b` tem `n` unidades.
                    let s = read(|b, n, st| unsafe { get(f, t, b, n, it.0, st) })?;
                    split(&s, &it, date_field).map(plain_spaces)
                },
            )
        }

        fn date_range(
            &self,
            tag: &str,
            zone: &str,
            pattern: &str,
            a: f64,
            b: f64,
        ) -> Option<String> {
            with(
                format!("r|{tag}|{zone}|{pattern}"),
                || {
                    let (sk, zone) = (units(&skeleton_of(pattern)?), units(zone));
                    // SAFETY: textos com o tamanho informado.
                    open_for(tag, icu().udtitvfmt_close, |l, st| unsafe {
                        Some((icu().udtitvfmt_open?)(
                            l,
                            sk.as_ptr(),
                            sk.len() as i32,
                            zone.as_ptr(),
                            zone.len() as i32,
                            st,
                        ))
                    })
                },
                |f| {
                    let get = icu().udtitvfmt_format?;
                    // SAFETY: a posição é opcional (nula).
                    read(|p, n, st| unsafe { get(f, a, b, p, n, null_mut(), st) })
                        .map(|s| text(&s).replace('\u{202f}', " "))
                },
            )
        }

        fn number_parts(&self, tag: &str, skeleton: &str, x: f64) -> Option<Parts> {
            with(
                format!("n|{tag}|{skeleton}"),
                || {
                    let sk = units(skeleton);
                    // SAFETY: texto com o tamanho informado.
                    open_for(tag, icu().unumf_close, |l, st| unsafe {
                        Some((icu().unumf_openForSkeletonAndLocale?)(
                            sk.as_ptr(),
                            sk.len() as i32,
                            l,
                            st,
                        ))
                    })
                },
                |f| {
                    let it = positions()?;
                    let mut st = 0;
                    // SAFETY: resultado e iterador abertos aqui; `f` vivo.
                    unsafe {
                        let r = Handle::new(
                            (icu().unumf_openResult?)(&mut st),
                            st,
                            icu().unumf_closeResult?,
                        )?;
                        (icu().unumf_formatDouble?)(f, x, r.0, &mut st);
                        (icu().unumf_resultGetAllFieldPositions?)(r.0, it.0, &mut st);
                        if st > 0 {
                            return None;
                        }
                        let get = icu().unumf_resultToString?;
                        let s = read(|b, n, st| get(r.0, b, n, st))?;
                        split(&s, &it, number_field)
                    }
                },
            )
        }

        fn plural(&self, tag: &str, ordinal: bool, x: f64) -> Option<String> {
            with_plural(tag, ordinal, |r| {
                let get = icu().uplrules_select?;
                // SAFETY: regras abertas; `b` tem `n` unidades.
                read(|b, n, st| unsafe { get(r, x, b, n, st) }).map(|s| text(&s))
            })
        }

        fn plural_categories(&self, tag: &str, ordinal: bool) -> Option<Vec<String>> {
            with_plural(tag, ordinal, |r| {
                let mut st = 0;
                let mut out = Vec::new();
                // SAFETY: enumeração aberta e fechada aqui; textos copiados.
                unsafe {
                    let e = Handle::new(
                        (icu().uplrules_getKeywords?)(r, &mut st),
                        st,
                        icu().uenum_close?,
                    )?;
                    let next = icu().uenum_next?;
                    loop {
                        let mut n = 0;
                        let p = next(e.0, &mut n, &mut st);
                        if p.is_null() || st > 0 {
                            break;
                        }
                        out.push(CStr::from_ptr(p).to_string_lossy().into_owned());
                    }
                }
                // Ordem da especificação.
                let order = ["zero", "one", "two", "few", "many", "other"];
                out.sort_by_key(|k| order.iter().position(|o| o == k));
                Some(out)
            })
        }

        fn relative(&self, tag: &str, style: u8, auto: bool, unit: &str, v: f64) -> Option<String> {
            // `URelativeDateTimeUnit`.
            let unit = [
                "year", "quarter", "month", "week", "day", "hour", "minute", "second",
            ]
            .iter()
            .position(|u| *u == unit)? as i32;
            // UDISPCTX_CAPITALIZATION_NONE
            const NO_CAPITALS: i32 = 256;
            with(
                format!("t|{tag}|{style}"),
                || {
                    // SAFETY: sem formato de número próprio (nulo).
                    open_for(tag, icu().ureldatefmt_close, |l, st| unsafe {
                        Some((icu().ureldatefmt_open?)(
                            l,
                            null_mut(),
                            style as i32,
                            NO_CAPITALS,
                            st,
                        ))
                    })
                },
                |f| {
                    let get = if auto {
                        icu().ureldatefmt_format?
                    } else {
                        icu().ureldatefmt_formatNumeric?
                    };
                    // SAFETY: formatador aberto; `b` tem `n` unidades.
                    read(|b, n, st| unsafe { get(f, v, unit, b, n, st) }).map(|s| text(&s))
                },
            )
        }

        fn list(&self, tag: &str, kind: u8, style: u8, items: &[String]) -> Option<String> {
            with(
                format!("l|{tag}|{kind}|{style}"),
                || {
                    // SAFETY: `l` é texto terminado em zero.
                    open_for(tag, icu().ulistfmt_close, |l, st| unsafe {
                        Some((icu().ulistfmt_openForType?)(
                            l,
                            kind as i32,
                            style as i32,
                            st,
                        ))
                    })
                },
                |f| {
                    let items: Vec<Vec<u16>> = items.iter().map(|s| units(s)).collect();
                    let ptrs: Vec<*const u16> = items.iter().map(|s| s.as_ptr()).collect();
                    let lens: Vec<i32> = items.iter().map(|s| s.len() as i32).collect();
                    let get = icu().ulistfmt_format?;
                    // SAFETY: as três listas têm `items.len()` entradas vivas.
                    read(|b, n, st| unsafe {
                        get(f, ptrs.as_ptr(), lens.as_ptr(), lens.len() as i32, b, n, st)
                    })
                    .map(|s| text(&s))
                },
            )
        }

        fn compare(&self, tag: &str, how: &Collation, a: &[u16], b: &[u16]) -> Option<Ordering> {
            with(
                format!("c|{tag}|{how:?}"),
                || {
                    // SAFETY: `l` é texto terminado em zero.
                    let h = open_for(tag, icu().ucol_close, |l, st| unsafe {
                        Some((icu().ucol_open?)(l, st))
                    })?;
                    let set = icu().ucol_setAttribute?;
                    // `UColAttribute` e `UColAttributeValue`.
                    let on = |b: bool| if b { 17 } else { 16 };
                    let mut st = 0;
                    let mut put = |attr: i32, v: i32| {
                        // SAFETY: colação aberta acima.
                        unsafe { set(h.0, attr, v, &mut st) }
                    };
                    put(5, how.level as i32 - 1);
                    put(3, on(how.case_level));
                    put(7, on(how.numeric));
                    if how.ignore_punctuation {
                        put(1, 20);
                    }
                    if let Some(up) = how.upper_first {
                        put(2, if up { 25 } else { 24 });
                    }
                    (st <= 0).then_some(h)
                },
                |c| {
                    let f = icu().ucol_strcoll?;
                    // SAFETY: textos com o tamanho informado.
                    let r = unsafe { f(c, a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32) };
                    Some(r.cmp(&0))
                },
            )
        }
    }

    fn with_plural<R>(tag: &str, ordinal: bool, f: impl FnOnce(Obj) -> Option<R>) -> Option<R> {
        with(
            format!("p|{tag}|{ordinal}"),
            || {
                // SAFETY: `l` é texto terminado em zero.
                open_for(tag, icu().uplrules_close, |l, st| unsafe {
                    Some((icu().uplrules_openForType?)(l, ordinal as i32, st))
                })
            },
            f,
        )
    }

    fn offset_zone(name: &str) -> Option<Zone> {
        let (sign, r) = match name.split_at_checked(1)? {
            ("+", r) => (1, r),
            ("-", r) => (-1, r),
            _ => return None,
        };
        let (h, m) = r.split_once(':')?;
        let min = h.parse::<i32>().ok()? * 60 + m.parse::<i32>().ok()?;
        Some(Zone::fixed(name, sign * min * 60))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn fuso_do_sistema_bate_com_o_windows() {
            let z = System.local_zone().expect("fuso");
            // SAFETY: estrutura C de saída.
            let (mode, i) = unsafe {
                let mut i: TIME_ZONE_INFORMATION = std::mem::zeroed();
                let m = windows_sys::Win32::System::Time::GetTimeZoneInformation(&mut i);
                (m, i)
            };
            let extra = match mode {
                2 => i.DaylightBias,
                1 => i.StandardBias,
                _ => 0,
            };
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as f64;
            assert_eq!(z.at(now).offset_ms, (i.Bias + extra) as f64 * -60_000.0);
        }

        #[test]
        fn windows_corrige_a_base() {
            // Base "velha" num fuso qualquer: os anos do Windows entram.
            let mut z = Zone::fixed("Teste/Teste", 12_345);
            follow_windows(&mut z, 2023, false);
            let real = System.local_zone().unwrap();
            let t = (rush_js::tz::days(2024, 6, 1) * 86_400_000) as f64;
            assert_eq!(z.at(t).offset_ms, real.at(t).offset_ms);
            assert_eq!(z.at(0.0).offset_ms, 12_345_000.0);
        }

        #[test]
        fn nomes_de_deslocamento() {
            assert_eq!(offset_name(-180), "Etc/GMT+3");
            assert_eq!(offset_name(120), "Etc/GMT-2");
            assert_eq!(offset_name(330), "+05:30");
            assert_eq!(offset_zone("+05:30").unwrap().at(0.0).offset_ms, 19.8e6);
        }
    }
}
