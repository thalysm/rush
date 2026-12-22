//! Extrai o artigo de um HTML salvo: `ler <arquivo.html> <url>` imprime os
//! metadados e o corpo limpo.

use std::time::Instant;

fn main() {
    let mut a = std::env::args().skip(1);
    let (Some(file), Some(url)) = (a.next(), a.next()) else {
        eprintln!("uso: ler <arquivo.html> <url>");
        return;
    };
    let html = String::from_utf8_lossy(&std::fs::read(file).expect("arquivo")).into_owned();
    let doc = rush_html::parse(&html);
    let origin: String = url.splitn(4, '/').take(3).collect::<Vec<_>>().join("/");
    let resolve = |h: &str| {
        Some(if h.starts_with("//") {
            format!("https:{h}")
        } else if h.contains("://") {
            h.to_string()
        } else {
            format!("{origin}/{}", h.trim_start_matches('/'))
        })
    };
    let t = Instant::now();
    let ready = rush_reader::readable(&doc, &url);
    let t1 = t.elapsed();
    let art = rush_reader::extract(&doc, &resolve);
    println!(
        "nós: {} · parece artigo: {ready} em {t1:?} · extrair: {:?}",
        doc.len(),
        t.elapsed() - t1
    );
    match art {
        Some(a) => println!(
            "título: {}\nautor: {} · site: {} · data: {} · idioma: {}\nresumo: {}\n{} palavras, {} min\n\n{}",
            a.title, a.byline, a.site, a.published, a.lang, a.excerpt, a.words, a.minutes, a.html
        ),
        None => println!("sem artigo"),
    }
}
