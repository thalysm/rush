//! Mede a cascata de páginas salvas: `cargo run --release --example estilo -p rush-engine -- pagina.html...`
use rush_engine::{live::Prepared, Page, Resource, ResourceLoader};

struct Nada;
impl ResourceLoader for Nada {
    fn fetch(&self, url: &str) -> Result<Resource, String> {
        Err(url.into())
    }
    fn resolve(&self, _: &str, _: &str) -> Option<String> {
        None
    }
}

fn main() {
    for path in std::env::args().skip(1) {
        let html = std::fs::read_to_string(&path).expect("página salva");
        let mut page = Page::from_html("https://exemplo.test/", &html, &Nada);
        page.doc.scripted = true;
        if std::env::var_os("SOMA").is_some() {
            // Os estilos de todos os nós, para comparar duas versões.
            let p = Prepared::new(&page, 1024.0, 768.0);
            for n in page.doc.descendants(rush_dom::NodeId::ROOT) {
                use std::hash::{Hash, Hasher};
                if std::env::var("NO").is_ok_and(|v| v == n.0.to_string()) {
                    eprintln!("{:#?}", p.styles().get(n));
                }
                let mut h = std::collections::hash_map::DefaultHasher::new();
                format!("{:?}", p.styles().get(n)).hash(&mut h);
                println!("{n:?} {:x} {:?}", h.finish(), page.doc.tag(n));
            }
            continue;
        }
        let mut best = f64::MAX;
        for _ in 0..12 {
            let t = std::time::Instant::now();
            std::hint::black_box(Prepared::new(&page, 1024.0, 768.0));
            best = best.min(t.elapsed().as_secs_f64() * 1000.0);
        }
        let c = rush_style::StyleContext {
            viewport_w: 1024.0,
            viewport_h: 768.0,
            dark: false,
        };
        let time = |name: &str, f: &dyn Fn()| {
            let mut best = f64::MAX;
            for _ in 0..8 {
                let t = std::time::Instant::now();
                f();
                best = best.min(t.elapsed().as_secs_f64() * 1000.0);
            }
            println!("  {name}: {best:.1} ms");
        };
        use rush_style::anim;
        let (d, sh) = (&page.doc, &page.sheets);
        time("cascata", &|| drop(rush_style::compute_styles(d, sh, &c)));
        time("hover", &|| drop(anim::hover_sensitive(d, sh, &c)));
        let ix = anim::HoverIndex::new(sh);
        time("índice de hover", &|| drop(anim::HoverIndex::new(sh)));
        time("alvos de hover", &|| drop(ix.paint_subjects(d)));
        let inv = rush_style::Invalidation::new(sh);
        time("invalidação", &|| drop(rush_style::Invalidation::new(sh)));
        time(":has", &|| inv.learn(d));
        println!("{path}: {} nós, {best:.1} ms", page.doc.len());
    }
}
