//! Impressão no lado do navegador: as escolhas da pré-visualização
//! (`about:print`) viram [`PrintOptions`] do motor, a data do cabeçalho e
//! o comando sem janela `--pdf`.

use rush_engine::print::{paper_size, Margins, PrintOptions};

use crate::json::Json;

/// "20/12/2026 14:05" no fuso local (cabeçalho das páginas).
pub fn date_label(ts: u64) -> String {
    let day = crate::history::local_day(ts);
    let (y, m, d) = crate::history::civil(day);
    format!("{d:02}/{m:02}/{y} {}", crate::history::local_time(ts))
}

/// Opções do motor a partir das escolhas da pré-visualização:
/// `{paper, landscape, margins, custom:[t,r,b,l], scale, backgrounds,
/// headers}`. Valores ausentes ou fora da faixa ficam no padrão.
pub fn options_from(j: &Json, title: &str, url: &str, now: u64) -> PrintOptions {
    let mut o = PrintOptions {
        title: title.to_string(),
        url: url.to_string(),
        date: date_label(now),
        header_footer: true,
        ..Default::default()
    };
    if let Some(p) = j.get_str("paper").and_then(paper_size) {
        o.paper_mm = p;
        // O papel foi escolhido: vale mais que o `size` do `@page` só se
        // a pessoa trocou de propósito.
        o.css_page_size = j.bool("cssPageSize").unwrap_or(true);
    }
    if let Some(l) = j.bool("landscape") {
        o.landscape = l;
    }
    o.margins = match j.get_str("margins") {
        Some("none") => Margins::None,
        Some("minimum") => Margins::Minimum,
        Some("custom") => {
            let v: Vec<f32> = j
                .arr("custom")
                .iter()
                .filter_map(Json::as_f64)
                .map(|v| (v as f32).clamp(0.0, 100.0))
                .collect();
            if v.len() == 4 {
                Margins::Custom([v[0], v[1], v[2], v[3]])
            } else {
                Margins::Default
            }
        }
        _ => Margins::Default,
    };
    if let Some(s) = j.num("scale") {
        o.scale = (s as f32 / 100.0).clamp(0.1, 2.0);
    }
    if let Some(b) = j.bool("backgrounds") {
        o.backgrounds = b;
    }
    if let Some(h) = j.bool("headers") {
        o.header_footer = h;
    }
    o
}

/// Nome sugerido para o arquivo: o título sem caracteres proibidos no
/// Windows, ou "pagina".
pub fn file_name(title: &str) -> String {
    let clean: String = title
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    let clean: String = clean.chars().take(120).collect();
    let clean = clean.trim_end_matches(['.', ' ']);
    if clean.is_empty() {
        "pagina.pdf".into()
    } else {
        format!("{clean}.pdf")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_parse() {
        let j = Json::parse(
            r#"{"paper":"Letter","landscape":true,"margins":"custom","custom":[5,6,7,8],"scale":80,"backgrounds":true,"headers":false}"#,
        )
        .unwrap();
        let o = options_from(&j, "T", "https://a.b/", 0);
        assert_eq!(o.paper_mm, (215.9, 279.4));
        assert!(o.landscape && o.backgrounds && !o.header_footer);
        assert_eq!(o.margins, Margins::Custom([5.0, 6.0, 7.0, 8.0]));
        assert!((o.scale - 0.8).abs() < 1e-6);
        let d = options_from(&Json::obj(), "", "", 0);
        assert_eq!(d.margins, Margins::Default);
        assert!(d.header_footer);
    }

    #[test]
    fn file_names() {
        assert_eq!(
            file_name("Brasil – Wikipédia: a/b"),
            "Brasil – Wikipédia a b.pdf"
        );
        assert_eq!(file_name("  "), "pagina.pdf");
    }
}
