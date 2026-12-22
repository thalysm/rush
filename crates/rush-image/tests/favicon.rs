//! Ícones de sites: quais a página oferece, em que ordem, e o desenho.

use rush_engine::{icon_from_bytes, Page, Resource, ResourceLoader};

struct Net;

impl ResourceLoader for Net {
    fn fetch(&self, _: &str) -> Result<Resource, String> {
        Err("sem rede".into())
    }

    fn resolve(&self, _: &str, href: &str) -> Option<String> {
        Some(match href.strip_prefix('/') {
            Some(h) => format!("https://e.test/{h}"),
            None => href.to_string(),
        })
    }
}

fn urls(head: &str) -> Vec<String> {
    let p = Page::from_html("https://e.test/a/b", &format!("<head>{head}</head>"), &Net);
    let v = p.favicon_urls(&Net);
    v.iter().map(|u| u.replace("https://e.test/", "")).collect()
}

#[test]
fn best_icon_comes_first() {
    assert_eq!(urls(""), ["favicon.ico"]);
    assert_eq!(
        urls(
            "<link rel=apple-touch-icon href=/t.png><link rel='shortcut icon' href=/a.ico>
             <link rel=icon sizes=16x16 href=/16.png><link rel=icon sizes=192x192 href=/192.png>
             <link rel=icon sizes=32x32 href=/32.png><link rel=mask-icon href=/m.svg>
             <link rel=icon media=print href=/p.png>"
        ),
        [
            "32.png",
            "192.png",
            "a.ico",
            "16.png",
            "favicon.ico",
            "t.png"
        ]
    );
    assert_eq!(
        urls(
            "<link rel=icon href=/a.png><link rel=icon type=image/svg+xml href=/v>
             <link rel=icon href=/b.png>"
        ),
        ["v", "b.png", "a.png", "favicon.ico"]
    );
}

#[test]
fn svg_icons_are_drawn_square() {
    let svg = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 32 16'>
        <rect width='32' height='16' fill='#f00'/></svg>";
    let dec = rush_image::Decoder;
    let img = icon_from_bytes(svg.as_bytes(), "image/svg+xml", &dec, 32).unwrap();
    assert_eq!((img.width, img.height), (32, 32));
    assert_eq!(img.px[0], 0);
    assert_eq!(img.px[16 * 32 + 16], 0xffff0000);
}

/// `.ico` com um BMP de 32 bits dentro, como os de muitos sites.
#[test]
fn ico_files_decode() {
    let mut b: Vec<u8> = vec![0, 0, 1, 0, 1, 0, 1, 1, 0, 0, 1, 0, 32, 0];
    b.extend(48u32.to_le_bytes());
    b.extend(22u32.to_le_bytes());
    // BITMAPINFOHEADER: 1 × 2 (cor e máscara), 32 bits.
    b.extend(40u32.to_le_bytes());
    b.extend(1i32.to_le_bytes());
    b.extend(2i32.to_le_bytes());
    b.extend([1, 0, 32, 0]);
    b.extend([0; 24]);
    b.extend([0x10, 0x20, 0x30, 0xff]);
    b.extend([0; 4]);
    let img = icon_from_bytes(&b, "image/x-icon", &rush_image::Decoder, 32).unwrap();
    assert_eq!(img.px, [0xff302010]);
    assert_eq!(img.to_rgba8(), [0x30, 0x20, 0x10, 0xff]);
}
