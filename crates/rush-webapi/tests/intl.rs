//! Fusos e idiomas com os dados do Windows: `Date`, `Intl.DateTimeFormat` e
//! companhia numa página, com o fuso fixado como o processo principal faz.
#![cfg(windows)]

use std::sync::Arc;

use rush_engine::{Page, Resource, ResourceLoader};
use rush_webapi::{Options, WebRuntime};

struct Nada;

impl ResourceLoader for Nada {
    fn fetch(&self, _: &str) -> Result<Resource, String> {
        Err("sem rede".into())
    }

    fn resolve(&self, base: &str, href: &str) -> Option<String> {
        rush_webapi::url::resolve(base, href)
    }
}

/// Avalia cada expressão numa página e compara com o texto esperado.
fn check(cases: &[(&str, &str)]) {
    // O mesmo fuso para o processo todo, seja qual for o da máquina. Nova
    // York tem horário de verão, então erro por data aparece.
    std::env::remove_var("TZ");
    rush_webapi::set_local_zone("America/New_York");
    let mut page = Page::from_html("https://exemplo.test/", "<body>", &Nada);
    let mut web = WebRuntime::new(&mut page, Arc::new(Nada), Options::default());
    let mut bad = Vec::new();
    for (src, want) in cases {
        let got = web
            .eval(&mut page, &format!("String({src})"))
            .unwrap_or_else(|e| format!("erro: {e}"));
        if got != *want {
            bad.push(format!(
                "{src}\n    veio     {got:?}\n    esperado {want:?}"
            ));
        }
    }
    assert!(bad.is_empty(), "\n{}", bad.join("\n"));
}

#[test]
fn date_no_fuso_da_pessoa() {
    check(&[
        (
            "Intl.DateTimeFormat().resolvedOptions().timeZone",
            "America/New_York",
        ),
        ("new Date(2024, 0, 15).getTimezoneOffset()", "300"),
        ("new Date(2024, 6, 15).getTimezoneOffset()", "240"),
        (
            "new Date(2024, 6, 15).toISOString()",
            "2024-07-15T04:00:00.000Z",
        ),
        (
            "new Date('2024-01-15T10:00').toISOString()",
            "2024-01-15T15:00:00.000Z",
        ),
        // Só a data é UTC (ECMA-262).
        ("new Date('2024-01-15').getDate()", "14"),
        (
            "new Date(Date.UTC(2024, 6, 1, 12))",
            "Mon Jul 01 2024 08:00:00 GMT-0400 (Eastern Daylight Time)",
        ),
        // Atravessa a troca do relógio: meia-noite continua meia-noite.
        (
            "(() => { const d = new Date(2024, 2, 9); d.setDate(d.getDate() + 2); return d.getHours() + ' ' + d.getDate() })()",
            "0 11",
        ),
        ("Date.parse('Jul 4, 2024 10:00') - Date.UTC(2024, 6, 4, 14)", "0"),
        ("new Date(NaN)", "Invalid Date"),
        ("new Date(8.64e15 + 1).getTime()", "NaN"),
    ]);
}

#[test]
fn cidades_com_horario_de_verao() {
    let t = |zone: &str, locale: &str| {
        format!("new Date(Date.UTC(2024, 6, 1, 12)).toLocaleTimeString('{locale}', {{ timeZone: '{zone}', timeStyle: 'short' }})")
    };
    let cases = [
        (t("America/New_York", "en-US"), "8:00 AM"),
        (t("America/Los_Angeles", "en-US"), "5:00 AM"),
        (t("Europe/London", "pt-BR"), "13:00"),
        (t("Europe/Lisbon", "pt-BR"), "13:00"),
        (t("Europe/Paris", "pt-BR"), "14:00"),
        (t("Asia/Kolkata", "pt-BR"), "17:30"),
        (t("+05:30", "de-DE"), "17:30"),
        (t("America/Sao_Paulo", "fr-FR"), "09:00"),
    ];
    let mut all: Vec<(&str, &str)> = cases.iter().map(|(a, b)| (a.as_str(), *b)).collect();
    all.extend([
        (
            "new Date(Date.UTC(2024, 6, 1, 12)).toLocaleString('en-US', { timeZone: 'America/New_York', timeZoneName: 'short' })",
            "7/1/2024, 8:00:00 AM EDT",
        ),
        (
            "new Date(Date.UTC(2024, 0, 1, 12)).toLocaleString('en-US', { timeZone: 'America/New_York', timeZoneName: 'long', hour: 'numeric' })",
            "7 AM Eastern Standard Time",
        ),
        (
            "new Date(Date.UTC(2024, 0, 1, 12)).toLocaleString('pt-BR', { timeZone: 'America/Sao_Paulo', timeZoneName: 'long', hour: 'numeric' })",
            "09 Horário Padrão de Brasília",
        ),
        (
            "new Date(Date.UTC(2018, 11, 1, 12)).toLocaleString('pt-BR', { timeZone: 'America/Sao_Paulo', timeZoneName: 'longOffset', hour: 'numeric' })",
            "10 GMT-02:00",
        ),
        (
            "Intl.DateTimeFormat('en', { timeZone: 'europe/london' }).resolvedOptions().timeZone",
            "Europe/London",
        ),
        (
            "(() => { try { Intl.DateTimeFormat('en', { timeZone: 'Marte/Olimpo' }) } catch (e) { return e.name } })()",
            "RangeError",
        ),
        // Todos os fusos que a página lista funcionam.
        (
            "Intl.supportedValuesOf('timeZone').filter(z => { try { Intl.DateTimeFormat('en', { timeZone: z }) } catch { return true } })",
            "",
        ),
    ]);
    check(&all);
}

#[test]
fn datas_por_idioma() {
    let d = |l: &str| format!("new Date(2024, 2, 5, 15, 4, 9).toLocaleDateString('{l}')");
    let cases = [
        (d("en-US"), "3/5/2024"),
        (d("en-GB"), "05/03/2024"),
        (d("en-CA"), "2024-03-05"),
        (d("sv-SE"), "2024-03-05"),
        (d("de-DE"), "5.3.2024"),
        (d("de"), "5.3.2024"),
        (d("es-ES"), "5/3/2024"),
        (d("fr-FR"), "05/03/2024"),
        (d("it-IT"), "5/3/2024"),
        (d("pt-PT"), "05/03/2024"),
        (d("nl-NL"), "5-3-2024"),
        (d("ja-JP"), "2024/3/5"),
        (d("ko-KR"), "2024. 3. 5."),
        (d("zh-CN"), "2024/3/5"),
        (d("pl-PL"), "5.03.2024"),
        (d("ru-RU"), "05.03.2024"),
        // Sem dados: o idioma do navegador.
        (d("xx-XX"), "05/03/2024"),
    ];
    let mut all: Vec<(&str, &str)> = cases.iter().map(|(a, b)| (a.as_str(), *b)).collect();
    all.extend([
        // Sem idioma: o do navegador.
        ("new Date(2024, 2, 5, 15, 4, 9).toLocaleString()", "05/03/2024, 15:04:09"),
        (
            "new Date(2024, 2, 5, 15, 4, 9).toLocaleString('sv-SE')",
            "2024-03-05 15:04:09",
        ),
        (
            "new Date(2024, 2, 5, 15, 4).toLocaleString('de-DE', { weekday: 'long', day: 'numeric', month: 'long', year: 'numeric', hour: '2-digit', minute: '2-digit' })",
            "Dienstag, 5. März 2024 um 15:04",
        ),
        (
            "new Date(2024, 2, 5, 15, 4).toLocaleTimeString('en-GB', { hour: 'numeric', minute: '2-digit', hour12: true })",
            "3:04 pm",
        ),
        (
            "new Date(2024, 2, 5, 15, 4).toLocaleTimeString('de-DE', { timeStyle: 'short', hour12: true })",
            "03:04 PM",
        ),
        (
            "new Intl.DateTimeFormat('fr-FR', { dateStyle: 'full' }).format(new Date(2024, 2, 5))",
            "mardi 5 mars 2024",
        ),
        (
            "new Intl.DateTimeFormat('en-GB', { day: 'numeric', month: 'short' }).formatToParts(new Date(2024, 2, 5)).map(p => p.type + '=' + p.value)",
            "day=5,literal= ,month=Mar",
        ),
        (
            "JSON.stringify((({ locale, hourCycle, month, day }) => ({ locale, hourCycle, month, day }))(new Intl.DateTimeFormat('en-GB', { month: 'numeric', day: 'numeric', hour: 'numeric' }).resolvedOptions()))",
            r#"{"locale":"en-GB","hourCycle":"h23","month":"2-digit","day":"2-digit"}"#,
        ),
        // O calendário gregoriano vale para trás de 1582.
        (
            "new Date(Date.UTC(1500, 0, 5)).toLocaleDateString('de-DE', { timeZone: 'UTC' })",
            "5.1.1500",
        ),
        (
            "Intl.DateTimeFormat.supportedLocalesOf(['de-DE', 'xx', 'en-GB'])",
            "de-DE,en-GB",
        ),
    ]);
    check(&all);
}

#[test]
fn numeros_listas_e_plurais_por_idioma() {
    check(&[
        ("(1234567.891).toLocaleString('de-DE')", "1.234.567,891"),
        (
            "(1234567.891).toLocaleString('fr-FR').replace(/\\s/g, '_')",
            "1_234_567,891",
        ),
        ("(1234567.891).toLocaleString('en-IN')", "12,34,567.891"),
        (
            "(1234.5).toLocaleString('de-DE', { style: 'currency', currency: 'EUR' }).replace(/\\s/g, '_')",
            "1.234,50_€",
        ),
        (
            "(1234.5).toLocaleString('ja-JP', { style: 'currency', currency: 'JPY' })",
            "￥1,235",
        ),
        (
            "(0.256).toLocaleString('es-ES', { style: 'percent', maximumFractionDigits: 1 }).replace(/\\s/g, '_')",
            "25,6_%",
        ),
        (
            "(1234567).toLocaleString('de-DE', { notation: 'compact' }).replace(/\\s/g, '_')",
            "1,2_Mio.",
        ),
        // O que as regras próprias de en-US não cobrem.
        (
            "(5).toLocaleString('en-US', { style: 'currency', currency: 'CNY' })",
            "CN¥5.00",
        ),
        (
            "(5).toLocaleString('en-US', { style: 'currency', currency: 'USD', currencyDisplay: 'name' })",
            "5.00 US dollars",
        ),
        (
            "(-5).toLocaleString('en-US', { style: 'currency', currency: 'USD', currencySign: 'accounting' })",
            "($5.00)",
        ),
        (
            "(123456).toLocaleString('en-US', { notation: 'scientific' })",
            "1.235E5",
        ),
        (
            "(2.5).toLocaleString('en-US', { maximumFractionDigits: 0, roundingMode: 'halfEven' })",
            "2",
        ),
        (
            "new Intl.NumberFormat('de-DE').formatToParts(-1234.5).map(p => p.type)",
            "minusSign,integer,group,integer,decimal,fraction",
        ),
        ("(1234.5).toLocaleString()", "1.234,5"),
        ("new Intl.PluralRules('ru').select(3)", "few"),
        (
            "new Intl.PluralRules('ar').resolvedOptions().pluralCategories",
            "zero,one,two,few,many,other",
        ),
        (
            "new Intl.RelativeTimeFormat('es', { numeric: 'auto' }).format(-1, 'day')",
            "ayer",
        ),
        (
            "new Intl.RelativeTimeFormat('de').format(3, 'weeks')",
            "in 3 Wochen",
        ),
        (
            "new Intl.ListFormat('es').format(['pan', 'agua', 'sal'])",
            "pan, agua y sal",
        ),
        (
            "['ö', 'z', 'a'].sort(new Intl.Collator('sv').compare)",
            "a,z,ö",
        ),
        (
            "['ö', 'z', 'a'].sort(new Intl.Collator('de').compare)",
            "a,ö,z",
        ),
    ]);
}
