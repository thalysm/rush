//! `cargo run -p rush-pdfview --example pdf -- arquivo.pdf [página] [escala] [saída.png]`
//! Desenha uma página e mostra texto, sumário e tempos. Sem página, mede
//! o documento inteiro. As fontes vêm de `C:\Windows\Fonts`, pelo nome.

use std::rc::Rc;
use std::time::Instant;

use rush_pdfview::{Crypto, Document, Fonts};

struct NoCrypto;

impl Crypto for NoCrypto {
    fn md5(&self, _: &[u8]) -> Option<[u8; 16]> {
        None
    }
    fn sha2(&self, _: u32, _: &[u8]) -> Option<Vec<u8>> {
        None
    }
    fn rc4(&self, _: &[u8], _: &[u8]) -> Option<Vec<u8>> {
        None
    }
    fn aes_cbc(&self, _: &[u8], _: &[u8; 16], _: &[u8], _: bool) -> Option<Vec<u8>> {
        None
    }
}

struct Dir;

impl Fonts for Dir {
    fn face(&self, family: &str, bold: bool, italic: bool) -> Option<(Rc<Vec<u8>>, u32)> {
        let i = bold as usize + 2 * italic as usize;
        let f = match family {
            "Arial" => ["arial", "arialbd", "ariali", "arialbi"][i],
            "Times New Roman" => ["times", "timesbd", "timesi", "timesbi"][i],
            "Courier New" => ["cour", "courbd", "couri", "courbi"][i],
            "Symbol" => "symbol",
            "Segoe UI Symbol" => "seguisym",
            "Segoe UI" => "segoeui",
            "Yu Gothic" => "YuGothR.ttc",
            "Cambria Math" => "cambria.ttc",
            _ => return None,
        };
        let name = if f.contains('.') {
            f.into()
        } else {
            format!("{f}.ttf")
        };
        let d = std::fs::read(format!("C:/Windows/Fonts/{name}")).ok()?;
        Some((Rc::new(d), if f == "cambria.ttc" { 1 } else { 0 }))
    }
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let data = std::fs::read(&a[0]).expect("arquivo");
    let t = Instant::now();
    let d = match Document::open(
        std::sync::Arc::new(data),
        "",
        Rc::new(NoCrypto),
        Box::new(Dir),
    ) {
        Ok(d) => d,
        Err(e) => {
            println!("erro: {e:?}");
            return;
        }
    };
    println!(
        "{} páginas, aberto em {:?}: {:?}",
        d.pages(),
        t.elapsed(),
        d.info()
    );
    let scale: f32 = a.get(2).and_then(|s| s.parse().ok()).unwrap_or(1.333);
    let Some(n) = a
        .get(1)
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|n| *n > 0)
    else {
        let (mut total, mut worst) = (0.0, (0.0, 0));
        for i in 0..d.pages().min(400) {
            let t = Instant::now();
            let r = d.render(i, scale, 0, None);
            let ms = t.elapsed().as_secs_f64() * 1e3;
            total += ms;
            if ms > worst.0 {
                worst = (ms, i + 1);
            }
            if !r.is_some_and(|r| !r.partial) {
                println!("  página {} incompleta", i + 1);
            }
        }
        let n = d.pages().min(400);
        println!(
            "  média {:.1} ms, pior {:.1} ms (página {})",
            total / n as f64,
            worst.0,
            worst.1
        );
        return;
    };
    let t = Instant::now();
    let r = d.render(n - 1, scale, 0, None).expect("página");
    println!(
        "desenho {:?} {}x{} parcial={}",
        t.elapsed(),
        r.image.width,
        r.image.height,
        r.partial
    );
    let t = Instant::now();
    let text = d.text(n - 1, 0);
    println!("texto {:?}, {} trechos", t.elapsed(), text.len());
    if let Some(out) = a.get(3) {
        let rgba: Vec<u8> = r
            .image
            .px
            .iter()
            .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, (p >> 24) as u8])
            .collect();
        let png = rush_canvas::encode_png(r.image.width, r.image.height, &rgba);
        std::fs::write(out, png).expect("gravar");
    } else {
        for r in text.iter() {
            print!(
                "{}{}",
                r.text,
                if r.sep == rush_pdfview::Sep::Line {
                    "\n"
                } else {
                    " "
                }
            );
        }
        for o in d.outline().iter().take(20) {
            println!(
                "{}- {} {:?}",
                "  ".repeat(o.level as usize),
                o.title,
                o.dest
            );
        }
        println!(
            "{} links; rótulos {:?}",
            d.links(n - 1, 0).len(),
            d.labels().map(|l| l.len())
        );
    }
}
