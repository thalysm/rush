//! Documentos montados em código: o caminho feliz de ponta a ponta, e
//! arquivos danificados, cíclicos ou exagerados, que não podem derrubar nem
//! prender o leitor.

use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rush_pdfview::{Crypto, Dest, Document, NoFonts, OpenError};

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

fn open(data: Vec<u8>) -> Result<Document, OpenError> {
    Document::open(Arc::new(data), "", Rc::new(NoCrypto), Box::new(NoFonts))
}

/// Um PDF com estes objetos (o primeiro é o 1 e o catálogo) e a tabela
/// clássica de referências.
fn pdf(objects: &[&str]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut at = Vec::new();
    for (i, o) in objects.iter().enumerate() {
        at.push(out.len());
        out.extend(format!("{} 0 obj\n{o}\nendobj\n", i + 1).bytes());
    }
    let xref = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", at.len() + 1).bytes());
    for a in &at {
        out.extend(format!("{a:010} 00000 n \n").bytes());
    }
    out.extend(
        format!(
            "trailer\n<</Size {}/Root 1 0 R>>\nstartxref\n{xref}\n%%EOF",
            at.len() + 1
        )
        .bytes(),
    );
    out
}

fn stream(dict: &str, body: &str) -> String {
    format!("<<{dict}/Length {}>>stream\n{body}\nendstream", body.len())
}

/// Página de 100 × 100 com este conteúdo e estes recursos.
fn page(content: &str, resources: &str, more: &[&str]) -> Vec<u8> {
    let c = stream("", content);
    let p = format!(
        "<</Type/Page/Parent 2 0 R/MediaBox[0 0 100 100]/Contents 4 0 R/Resources<<{resources}>>>>"
    );
    let mut o = vec![
        "<</Type/Catalog/Pages 2 0 R>>",
        "<</Type/Pages/Kids[3 0 R]/Count 1>>",
        &p,
        &c,
    ];
    o.extend(more);
    pdf(&o)
}

/// Cor (sem alfa) do pixel numa página desenhada a 1 px por ponto.
fn pixel(d: &Document, x: u32, y: u32) -> [u8; 3] {
    let r = d.render(0, 1.0, 0, None).expect("página");
    assert!(!r.partial);
    let v = r.image.px[(y * r.image.width + x) as usize];
    let [b, g, r, _] = v.to_le_bytes();
    [r, g, b]
}

#[test]
fn paths_colors_clip_forms_and_images() {
    let form = stream(
        "/Type/XObject/Subtype/Form/BBox[0 0 10 10]/Matrix[1 0 0 1 60 0]",
        "0 0 1 rg 0 0 50 50 re f",
    );
    let img = stream(
        "/Subtype/Image/Width 2/Height 1/BitsPerComponent 8/ColorSpace/DeviceRGB/Filter/ASCIIHexDecode",
        "FF8000 008000>",
    );
    let d = open(page(
        "1 0 0 rg 0 50 50 50 re f \
         q 0 0 20 20 re W n 0 1 0 rg 0 0 100 100 re f Q \
         /F Do q 20 0 0 20 70 70 cm /I Do Q",
        "/XObject<</F 5 0 R/I 6 0 R>>",
        &[&form, &img],
    ))
    .unwrap();
    assert_eq!((d.pages(), d.size(0, 0)), (1, (100.0, 100.0)));
    assert_eq!(pixel(&d, 10, 10), [255, 0, 0]);
    assert_eq!(pixel(&d, 10, 90), [0, 255, 0]);
    assert_eq!(pixel(&d, 30, 90), [255, 255, 255]);
    // O formulário é recortado pela /BBox dele.
    assert_eq!(pixel(&d, 65, 95), [0, 0, 255]);
    assert_eq!(pixel(&d, 75, 95), [255, 255, 255]);
    assert_eq!(pixel(&d, 74, 20), [255, 128, 0]);
    assert_eq!(pixel(&d, 86, 20), [0, 128, 0]);
    // Girada, a página troca os lados e o canto vermelho vai para a direita.
    let r = d.render(0, 1.0, 90, None).unwrap();
    let v = r.image.px[(10 * r.image.width + 90) as usize].to_le_bytes();
    assert_eq!([v[2], v[1], v[0]], [255, 0, 0]);
}

#[test]
fn links_outline_labels_and_info() {
    let d = open(pdf(&[
        "<</Type/Catalog/Pages 2 0 R/Outlines 5 0 R/PageLabels<</Nums[0<</S/r>>1<</S/D/St 5>>]>>>>",
        "<</Type/Pages/Kids[3 0 R 4 0 R]/Count 2/MediaBox[0 0 200 100]>>",
        "<</Type/Page/Parent 2 0 R/Annots[\
           <</Subtype/Link/Rect[10 10 50 30]/A<</S/URI/URI(https://exemplo.test/)>>>>\
           <</Subtype/Link/Rect[10 40 50 60]/Dest[4 0 R/XYZ 0 80 0]>>\
           <</Subtype/Link/Rect[0 0 9 9]/A<</S/Launch/F(calc.exe)>>>>]>>",
        "<</Type/Page/Parent 2 0 R>>",
        "<</First 6 0 R/Last 6 0 R>>",
        "<</Title<FEFF00530075006D00E10072>/Parent 5 0 R/Dest[4 0 R/Fit]>>",
    ]))
    .unwrap();
    let links = d.links(0, 0);
    assert_eq!(links.len(), 2, "programa não vira link");
    assert_eq!(links[0].rect, [10.0, 70.0, 40.0, 20.0]);
    assert!(matches!(&links[0].dest, Dest::Uri(u) if u == "https://exemplo.test/"));
    assert!(matches!(links[1].dest, Dest::Page(1, Some(y)) if (y - 20.0).abs() < 0.1));
    let o = d.outline();
    assert_eq!((o.len(), o[0].title.as_str(), o[0].level), (1, "Sumár", 0));
    assert!(matches!(o[0].dest, Some(Dest::Page(1, _))));
    assert_eq!(d.labels().unwrap(), ["i", "5"]);
}

#[test]
fn damaged_files_are_recovered_or_refused() {
    assert!(matches!(open(Vec::new()), Err(OpenError::NotPdf)));
    assert!(matches!(
        open(b"<html>nada</html>".to_vec()),
        Err(OpenError::NotPdf)
    ));
    assert!(open(b"%PDF-1.4\n%%EOF".to_vec()).is_err());
    // Sem a tabela (e sem o fim), os objetos são achados pela varredura.
    let whole = page("1 0 0 rg 0 0 100 100 re f", "", &[]);
    let cut = whole.windows(5).position(|w| w == b"xref\n").unwrap();
    let d = open(whole[..cut].to_vec()).unwrap();
    assert!(d.info().recovered);
    assert_eq!(pixel(&d, 50, 50), [255, 0, 0]);
    // Lixo antes do cabeçalho desloca tudo.
    let mut junk = b"lixo da rede\r\n".to_vec();
    junk.extend(&whole);
    assert_eq!(pixel(&open(junk).unwrap(), 50, 50), [255, 0, 0]);
    // `startxref` errado.
    let mut wrong = whole[..whole.len() - 9].to_vec();
    wrong.extend(b"99999\n%%EOF");
    assert_eq!(pixel(&open(wrong).unwrap(), 50, 50), [255, 0, 0]);
}

/// Usa tudo o que o leitor usa de um documento.
fn exercise(d: &Document) {
    let _ = (d.outline(), d.labels(), d.info());
    for i in 0..d.pages().min(3) {
        let _ = d.render(i, 1.0, 0, None);
        let _ = (
            d.text(i, 0),
            d.links(i, 90),
            d.search(i, "a", Default::default(), 0),
        );
    }
}

#[test]
fn cycles_do_not_hang() {
    let t = Instant::now();
    let me = stream(
        "/Subtype/Form/BBox[0 0 100 100]/Resources<</XObject<</F 5 0 R>>>>",
        "0 0 1 rg 0 0 5 5 re f /F Do /F Do /F Do",
    );
    exercise(&open(page("/F Do /F Do", "/XObject<</F 5 0 R>>", &[&me])).unwrap());
    // Padrão que se pinta com ele mesmo.
    let tile = stream(
        "/PatternType 1/PaintType 1/TilingType 1/BBox[0 0 4 4]/XStep 4/YStep 4\
         /Resources<</Pattern<</P 5 0 R>>>>",
        "/Pattern cs /P scn 0 0 4 4 re f",
    );
    exercise(
        &open(page(
            "/Pattern cs /P scn 0 0 100 100 re f",
            "/Pattern<</P 5 0 R>>",
            &[&tile],
        ))
        .unwrap(),
    );
    // Árvore de páginas em círculo, tamanho que aponta para si, sumário em
    // laço, referência que é a própria referência.
    for objects in [
        vec![
            "<</Type/Catalog/Pages 2 0 R/Outlines 4 0 R>>",
            "<</Type/Pages/Kids[2 0 R 3 0 R 2 0 R]/Count 9>>",
            "<</Type/Page/Parent 2 0 R/MediaBox[0 0 9 9]/Contents 5 0 R>>",
            "<</First 4 0 R/Next 4 0 R/Title(x)>>",
            "<</Length 5 0 R>>stream\n0 0 9 9 re f\nendstream",
        ],
        vec!["1 0 R"],
        vec!["<</Pages 2 0 R>>", "2 0 R"],
        vec![
            "<</Pages 2 0 R/PageLabels 3 0 R>>",
            "<</Kids[4 0 R]/Parent 2 0 R>>",
            "<</Kids[3 0 R 3 0 R]>>",
            "<</Type/Page/MediaBox 4 0 R/Parent 4 0 R/Rotate 4 0 R>>",
        ],
    ] {
        if let Ok(d) = open(pdf(&objects)) {
            exercise(&d);
        }
    }
    assert!(t.elapsed() < Duration::from_secs(20), "{:?}", t.elapsed());
}

#[test]
fn absurd_sizes_are_bounded() {
    let t = Instant::now();
    // Imagem que declara bilhões de pixels com dois bytes de dados.
    let img = stream(
        "/Subtype/Image/Width 2000000000/Height 2000000000/BitsPerComponent 8/ColorSpace/DeviceRGB",
        "ab",
    );
    exercise(&open(page("/I Do", "/XObject<</I 5 0 R>>", &[&img])).unwrap());
    // Página gigante: a escala cede, a memória não.
    let d = open(pdf(&[
        "<</Pages 2 0 R>>",
        "<</Kids[3 0 R]/Count 1>>",
        "<</Type/Page/MediaBox[0 0 1e9 1e9]>>",
    ]));
    if let Ok(d) = d {
        if let Some(r) = d.render(0, 4.0, 0, None) {
            assert!(r.image.width as u64 * r.image.height as u64 <= 64_000_000);
        }
    }
    // Aninhamento de vetores e de `q`.
    let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    let _ = open(pdf(&["<</Pages 2 0 R>>", &deep])).map(|d| exercise(&d));
    let many = "q 0 0 100 100 re W n ".repeat(50_000);
    exercise(&open(page(&many, "", &[])).unwrap());
    // Traços minúsculos numa linha enorme.
    let dash = "[0.0001] 0 d 0 0 m 100 100 l S";
    exercise(&open(page(dash, "", &[])).unwrap());
    assert!(t.elapsed() < Duration::from_secs(60), "{:?}", t.elapsed());
}

/// Gerador determinístico (xorshift): a falha se repete.
struct Rng(u64);

impl Rng {
    fn next(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n.max(1) as u64) as usize
    }
}

/// Corta, troca bytes ou repete um trecho.
fn corrupt(data: &[u8], r: &mut Rng) -> Vec<u8> {
    let mut d = data.to_vec();
    match r.next(4) {
        0 => d.truncate(r.next(data.len())),
        1 => {
            let (a, n) = (r.next(d.len()), r.next(200));
            let end = (a + n).min(d.len());
            let part = d[a..end].to_vec();
            let at = r.next(d.len());
            d.splice(at..at, part);
        }
        _ => {
            for _ in 0..1 + r.next(12) {
                let i = r.next(d.len());
                d[i] = match r.next(3) {
                    0 => r.next(256) as u8,
                    1 => b"0123456789<>[]()/ "[r.next(18)],
                    _ => d[i] ^ (1 << r.next(8)),
                };
            }
        }
    }
    d
}

#[test]
fn corrupted_documents_never_panic() {
    let form = stream(
        "/Subtype/Form/BBox[0 0 100 100]/Group<</S/Transparency>>/Resources<</ExtGState<</G<</ca .5/BM/Multiply>>>>>>",
        "/G gs 0 0 1 rg 10 10 50 50 re f",
    );
    let img = stream(
        "/Subtype/Image/Width 4/Height 4/BitsPerComponent 1/ImageMask true/Filter[/ASCIIHexDecode/RunLengthDecode]",
        "03 A0 50 A0 50 80>",
    );
    let shade = "<</ShadingType 2/ColorSpace/DeviceRGB/Coords[0 0 100 100]/Extend[true true]\
         /Function<</FunctionType 2/Domain[0 1]/N 1/C0[1 0 0]/C1[0 1 0]>>>>";
    let seed = page(
        "q /S sh Q /F Do 1 0 0 rg q 40 0 0 40 5 5 cm /I Do Q 3 w [4 2] 1 d 0 0 m 10 90 60 90 99 9 c S \
         BT /T 12 Tf 10 50 Td (texto) Tj ET",
        "/XObject<</F 5 0 R/I 6 0 R>>/Shading<</S 7 0 R>>/Font<</T<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>>>",
        &[&form, &img, shade],
    );
    exercise(&open(seed.clone()).unwrap());
    let mut r = Rng(0x9E37_79B9_7F4A_7C15);
    for _ in 0..1500 {
        if let Ok(d) = open(corrupt(&seed, &mut r)) {
            exercise(&d);
        }
    }
}

/// `RUSH_PDF_CORPUS=pasta cargo test -p rush-pdfview -- --ignored --nocapture`:
/// corrompe arquivos de verdade e mostra os mais lentos.
#[test]
#[ignore = "precisa de uma pasta de PDFs"]
fn corrupted_corpus() {
    let Some(dir) = std::env::var_os("RUSH_PDF_CORPUS") else {
        return;
    };
    let rounds = std::env::var("RUSH_PDF_ROUNDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20);
    let mut slow = Vec::new();
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let Ok(data) = std::fs::read(e.path()) else {
            continue;
        };
        let name = e.file_name().to_string_lossy().into_owned();
        let mut r = Rng(0xA076_1D64_78BD_642F);
        for i in 0..rounds {
            let d = corrupt(&data, &mut r);
            let t = Instant::now();
            let ok = std::panic::catch_unwind(|| {
                if let Ok(d) = open(d) {
                    exercise(&d);
                }
            })
            .is_ok();
            assert!(ok, "pânico em {name}, rodada {i}");
            slow.push((t.elapsed(), name.clone(), i));
        }
    }
    slow.sort();
    for s in slow.iter().rev().take(10) {
        println!("{s:?}");
    }
}
