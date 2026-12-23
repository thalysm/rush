//! Escolha da imagem de um `<img>` com `srcset` ou dentro de um `<picture>`
//! (HTML, "selecting an image source"): o primeiro `<source>` cujo `media` e
//! `type` servem, senão as candidatas do próprio `<img>`; entre elas, a de
//! densidade certa para a tela. O resultado fica em
//! [`rush_dom::ElementData::source`], de onde o layout, a rede e o
//! `currentSrc` leem.

use rush_css::{MediaEnv, Value};
use rush_dom::{Change, Document, ElementData, ImgSource, NodeId, NodeSet};
use rush_style::LenCtx;

/// Candidata de um `srcset`.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Size {
    Density(f32),
    Width(f32),
}

/// Até onde o documento já foi visto.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pictures {
    seen: Option<(u64, u64)>,
    env: [f32; 3],
    dark: bool,
}

impl Pictures {
    /// Refaz as escolhas que o documento ou a janela podem ter mudado.
    /// Devolve os `<img>` que trocaram de imagem.
    pub fn settle(&mut self, doc: &mut Document, env: &MediaEnv) -> Vec<NodeId> {
        let now = [env.width, env.height, density()];
        let same = (self.env, self.dark) == (now, env.dark);
        let changes = self
            .seen
            .filter(|s| same && s.0 == doc.serial())
            .and_then(|s| doc.changes_since(s.1));
        let mut all = false;
        let mut found: Vec<NodeId> = Vec::new();
        match changes {
            Some([]) => return Vec::new(),
            Some(list) => {
                for c in list {
                    match c {
                        Change::Attr { style: true, .. } => {}
                        Change::Attr { node, .. } => match doc.tag(*node) {
                            Some("img") => found.push(*node),
                            Some("source") => {
                                let p = doc.parent(*node);
                                found.extend(p.into_iter().flat_map(|p| doc.children(p)));
                            }
                            _ => {}
                        },
                        Change::Subtree(n) | Change::Children(n) => {
                            all |= doc.has_shadows();
                            found.push(*n);
                            found.extend(doc.descendants(*n));
                        }
                        Change::Full => all = true,
                    }
                    if all {
                        break;
                    }
                }
            }
            None => all = true,
        }
        if all {
            found = doc.deep_nodes();
        }
        let mut done = NodeSet::default();
        let mut out = Vec::new();
        for n in found {
            if doc.tag(n) == Some("img") && done.insert(n) && choose(doc, n, env) {
                out.push(n);
            }
        }
        self.env = now;
        self.dark = env.dark;
        self.seen = Some((doc.serial(), doc.journal_pos()));
        out
    }
}

/// Px físicos por px CSS, o mesmo de `devicePixelRatio`.
fn density() -> f32 {
    rush_css::device().map_or(1.0, |d| d.dpr)
}

/// Escolhe a imagem de `img`; `true` se mudou.
pub fn choose(doc: &mut Document, img: NodeId, env: &MediaEnv) -> bool {
    let new = source_of(doc, img, env);
    let Some(e) = doc.element(img) else {
        return false;
    };
    if e.source.as_deref() == new.as_ref() {
        return false;
    }
    doc.set_source(img, new);
    true
}

fn source_of(doc: &Document, img: NodeId, env: &MediaEnv) -> Option<ImgSource> {
    let e = doc.element(img)?;
    let parent = doc.parent(img).filter(|&p| doc.tag(p) == Some("picture"));
    for n in parent.into_iter().flat_map(|p| doc.children(p)) {
        if n == img {
            break;
        }
        let Some(s) = doc.element(n).filter(|s| &*s.tag == "source") else {
            continue;
        };
        let fits = s.attr("type").map_or(true, supported)
            && s.attr("media")
                .and_then(rush_css::parse_media_attr)
                .map_or(true, |m| m.matches(env));
        if let Some(p) = fits.then(|| pick(s, None, env)).flatten() {
            return Some(p);
        }
    }
    e.attr("srcset")?;
    let src = e.attr("src").map(str::trim).filter(|s| !s.is_empty());
    pick(e, src, env)
}

/// Tipos que o Rush decodifica.
fn supported(ty: &str) -> bool {
    let ty = ty.split(';').next().unwrap_or("").trim();
    let Some((kind, name)) = ty.split_once('/') else {
        return ty.is_empty();
    };
    kind.eq_ignore_ascii_case("image")
        && [
            "png",
            "apng",
            "jpeg",
            "jpg",
            "pjpeg",
            "gif",
            "webp",
            "svg+xml",
            "bmp",
            "x-icon",
            "vnd.microsoft.icon",
        ]
        .iter()
        .any(|k| name.eq_ignore_ascii_case(k))
}

fn pick(e: &ElementData, src: Option<&str>, env: &MediaEnv) -> Option<ImgSource> {
    let set = e.attr("srcset")?;
    let list = candidates(set);
    let wide = list.iter().any(|c| matches!(c.1, Size::Width(_)));
    let slot = if wide {
        slot_width(e.attr("sizes").unwrap_or(""), env)
    } else {
        env.width
    };
    let mut all: Vec<(&str, f32)> = list
        .into_iter()
        .map(|(u, s)| match s {
            Size::Density(d) => (u, d),
            // Largura zero: qualquer imagem basta.
            Size::Width(w) => (u, if slot > 0.0 { w / slot } else { f32::INFINITY }),
        })
        .collect();
    // O `src` é a candidata 1x, se não há outra nem larguras.
    if let Some(s) = src.filter(|_| !wide && all.iter().all(|c| c.1 != 1.0)) {
        all.push((s, 1.0));
    }
    all.sort_by(|a, b| a.1.total_cmp(&b.1));
    all.dedup_by(|b, a| a.1 == b.1);
    let last = all.len().checked_sub(1)?;
    let want = density();
    // A menor que basta; perto da de baixo, a de baixo (como no Chrome).
    let mut at = last;
    for i in 0..last {
        let (cur, next) = (all[i].1, all[i + 1].1);
        if next < want {
            continue;
        }
        let up = (want <= 1.0 && want > cur) || want >= (cur * next).sqrt();
        at = if up { i + 1 } else { i };
        break;
    }
    let (url, d) = all[at];
    Some(ImgSource {
        url: url.into(),
        density: if d.is_finite() && d > 0.0 { d } else { 1.0 },
    })
}

/// As candidatas de um `srcset`. Os endereços podem ter vírgulas: só a que
/// termina o endereço ou vem depois do descritor separa.
fn candidates(s: &str) -> Vec<(&str, Size)> {
    let mut out = Vec::new();
    let mut rest = s;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ',');
        if rest.is_empty() {
            return out;
        }
        let end = rest
            .find(|c: char| c.is_ascii_whitespace())
            .unwrap_or(rest.len());
        let (mut url, tail) = rest.split_at(end);
        let mut desc = "";
        rest = tail;
        if url.ends_with(',') {
            url = url.trim_end_matches(',');
        } else {
            let mut depth = 0u32;
            let cut = tail.char_indices().find(|&(_, c)| {
                match c {
                    '(' => depth += 1,
                    ')' => depth = depth.saturating_sub(1),
                    _ => {}
                }
                c == ',' && depth == 0
            });
            let cut = cut.map_or(tail.len(), |c| c.0);
            desc = &tail[..cut];
            rest = &tail[cut..];
        }
        if let Some(size) = descriptor(desc).filter(|_| !url.is_empty()) {
            out.push((url, size));
        }
    }
}

/// `2x`, `640w` (com ou sem `480h`) ou nada (1x); `None` se não vale.
fn descriptor(s: &str) -> Option<Size> {
    let mut size = None;
    for d in s.split_ascii_whitespace() {
        let unit = d.chars().next_back()?;
        let n = d[..d.len() - unit.len_utf8()].parse::<f32>().ok()?;
        match unit {
            'w' if size.is_none() && n > 0.0 && n.is_finite() => size = Some(Size::Width(n)),
            'x' if size.is_none() && n >= 0.0 && n.is_finite() => size = Some(Size::Density(n)),
            'h' if n > 0.0 => {}
            _ => return None,
        }
    }
    Some(size.unwrap_or(Size::Density(1.0)))
}

/// Largura que a imagem vai ocupar segundo `sizes`, em px CSS.
fn slot_width(sizes: &str, env: &MediaEnv) -> f32 {
    let ctx = LenCtx::new(16.0, 16.0, env.width, env.height);
    let mut depth = 0u32;
    let parts = sizes.split(|c: char| {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        c == ',' && depth == 0
    });
    for part in parts {
        let (cond, len) = split_length(part.trim());
        let px = match &rush_css::parse_value(len)[..] {
            [v @ (Value::Dim(..) | Value::Func(..) | Value::Number(_))] => ctx.px(v),
            // `auto` e o que não se entende: a próxima ou a janela inteira.
            _ => None,
        };
        let Some(px) = px.filter(|p| *p >= 0.0) else {
            continue;
        };
        let cond = cond.trim();
        let ok =
            cond.is_empty() || rush_css::parse_media_attr(cond).is_some_and(|m| m.matches(env));
        if ok {
            return px;
        }
    }
    env.width
}

/// Separa a condição do tamanho, que é o último valor de `s`.
fn split_length(s: &str) -> (&str, &str) {
    let word = |c: char| c.is_ascii_whitespace() || c == ')';
    if !s.ends_with(')') {
        return s.split_at(s.rfind(word).map_or(0, |i| i + 1));
    }
    let mut depth = 0u32;
    for (i, c) in s.char_indices().rev() {
        match c {
            ')' => depth += 1,
            '(' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return s.split_at(s[..i].rfind(word).map_or(0, |i| i + 1));
        }
    }
    ("", s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(width: f32) -> MediaEnv {
        MediaEnv {
            width,
            height: 800.0,
            dark: false,
        }
    }

    fn picked(html: &str, width: f32) -> Option<(String, f32)> {
        let mut doc = rush_html::parse(html);
        Pictures::default().settle(&mut doc, &env(width));
        let e = doc.element(doc.find_element("img")?)?;
        let s = e.source.as_deref()?;
        Some((s.url.to_string(), s.density))
    }

    #[test]
    fn commas_inside_addresses_do_not_split() {
        let one = Size::Density(1.0);
        assert_eq!(
            candidates("a?x=1.5,0.6&y, b?z=1,2 2x,c 1.5x , d,"),
            [
                ("a?x=1.5,0.6&y", one),
                ("b?z=1,2", Size::Density(2.0)),
                ("c", Size::Density(1.5)),
                ("d", one),
            ]
        );
        assert_eq!(
            candidates("a 100w 50h, b 2q, c -1x, d 200w"),
            [("a", Size::Width(100.0)), ("d", Size::Width(200.0))]
        );
        assert_eq!(candidates("data:image/png;base64,AAAA 1x").len(), 1);
    }

    #[test]
    fn sizes_give_the_slot() {
        let e = env(1000.0);
        assert_eq!(slot_width("(max-width: 600px) 100vw, 50vw", &e), 500.0);
        assert_eq!(
            slot_width("(min-width:900px) calc(100vw - 40px), 3px", &e),
            960.0
        );
        assert_eq!(slot_width("(min-width:900px)300px", &e), 300.0);
        assert_eq!(slot_width("min(50vw, 320px)", &e), 320.0);
        assert_eq!(slot_width("auto", &e), 1000.0);
        assert_eq!(slot_width("", &e), 1000.0);
    }

    #[test]
    fn widths_and_densities_choose_the_right_file() {
        let img = "<img src=s sizes='50vw' srcset='a 200w, b 500w, c 2000w'>";
        assert_eq!(picked(img, 1000.0), Some(("b".into(), 1.0)));
        assert_eq!(picked(img, 1200.0), Some(("c".into(), 2000.0 / 600.0)));
        assert_eq!(
            picked("<img src=s srcset='b 2x'>", 900.0),
            Some(("s".into(), 1.0))
        );
        assert_eq!(picked("<img src=s>", 900.0), None);
        rush_css::set_device(Some(rush_css::Device {
            dpr: 2.0,
            touch: false,
        }));
        assert_eq!(
            picked("<img src=s srcset='b 2x'>", 900.0),
            Some(("b".into(), 2.0))
        );
        rush_css::set_device(None);
    }

    #[test]
    fn picture_takes_the_first_source_that_fits() {
        let html = "<picture><source srcset=x.avif type=image/avif>\
                    <source srcset=grande.webp media='(min-width:800px)' type='image/webp'>\
                    <source srcset=media.jpg media='(min-width:400px)'><img src=p.jpg></picture>";
        let url = |w| picked(html, w).map(|p| p.0);
        assert_eq!(url(1000.0).as_deref(), Some("grande.webp"));
        assert_eq!(url(500.0).as_deref(), Some("media.jpg"));
        assert_eq!(url(300.0), None);
    }

    #[test]
    fn only_what_changed_is_chosen_again() {
        let mut doc = rush_html::parse(
            "<picture><source srcset=a><img src=p></picture><img src=q srcset='r 1x'>",
        );
        let mut p = Pictures::default();
        assert_eq!(p.settle(&mut doc, &env(900.0)).len(), 2);
        assert!(p.settle(&mut doc, &env(900.0)).is_empty());
        let s = doc.find_element("source").unwrap();
        doc.set_attr(s, "srcset", "b");
        let img = doc.find_element("img").unwrap();
        assert_eq!(p.settle(&mut doc, &env(900.0)), [img]);
        assert_eq!(
            &*doc.element(img).unwrap().source.as_ref().unwrap().url,
            "b"
        );
        assert!(p.settle(&mut doc, &env(900.0)).is_empty());
    }
}
