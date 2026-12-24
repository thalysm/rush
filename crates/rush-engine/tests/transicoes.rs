//! Transições e animações das propriedades que só o layout aplica: quando
//! pedem layout, quando não, e que todas chegam ao fim.

use rush_dom::NodeId;
use rush_engine::live::Live;
use rush_engine::{Page, Resource, ResourceLoader};
use rush_gfx::{DisplayItem, FontSpec, LineMetrics, Rect, TextMeasurer};
use rush_style::anim::{props_of, read, AnimValue};

struct NoLoader;
impl ResourceLoader for NoLoader {
    fn fetch(&self, url: &str) -> Result<Resource, String> {
        Err(format!("sem rede: {url}"))
    }
    fn resolve(&self, _: &str, h: &str) -> Option<String> {
        Some(h.into())
    }
}

struct Mono;
impl TextMeasurer for Mono {
    fn advance(&self, text: &str, font: &FontSpec) -> f32 {
        text.chars().count() as f32 * font.size * 0.5
    }
    fn line_metrics(&self, font: &FontSpec) -> LineMetrics {
        LineMetrics {
            ascent: font.size * 0.8,
            descent: font.size * 0.2,
            line_gap: 0.0,
        }
    }
}

const VIEW: Rect = Rect {
    x: 0.0,
    y: 0.0,
    w: 400.0,
    h: 300.0,
};

struct Stage {
    page: Page,
    live: Live,
}

impl Stage {
    fn new(html: &str) -> Stage {
        let html = format!("<style>body{{margin:0}}</style>{html}");
        let page = Page::from_html("about:test", &html, &NoLoader);
        let live = Live::new(&page, VIEW.w, VIEW.h, &Mono, 0.0);
        Stage { page, live }
    }

    fn el(&self, id: &str) -> NodeId {
        let doc = &self.page.doc;
        doc.descendants(NodeId::ROOT)
            .find(|&n| doc.element(n).and_then(|e| e.id()) == Some(id))
            .unwrap()
    }

    fn class(&mut self, id: &str, class: &str, now: f64) {
        let n = self.el(id);
        self.page.doc.set_attr(n, "class", class);
        self.live.invalidate_attr(&self.page, n, "class");
        self.live.frame(&self.page, now, VIEW, &Mono);
    }

    /// Os quadros que o motor pedir, até `end`.
    fn run(&mut self, mut now: f64, end: f64) -> usize {
        let mut n = 0;
        while let Some(t) = self.live.next_frame(now, VIEW).filter(|t| *t <= end) {
            now = t.max(now + 4.0);
            self.live.frame(&self.page, now, VIEW, &Mono);
            n += 1;
            assert!(n < 2000, "não para de pedir quadros");
        }
        n
    }

    fn h(&self, id: &str) -> f32 {
        self.live.anchor(self.el(id)).unwrap().rect.h
    }

    /// O que `name` mostra em `now`.
    fn shown(&self, id: &str, name: &str, now: f64) -> AnimValue {
        let n = self.el(id);
        let mut s = self.live.styles().get(n).unwrap().clone();
        if let Some(v) = self.live.animated(now).get(&n) {
            v.apply(&mut s);
        }
        read(props_of(name)[0], &s)
    }
}

#[test]
fn every_animatable_property_transitions_and_ends() {
    // Propriedade, de, para.
    let cases = [
        ("max-height", "10px", "90px"),
        ("min-width", "10px", "90px"),
        ("height", "10px", "90px"),
        ("margin-left", "0", "20px"),
        ("margin", "1px", "9px"),
        ("padding", "1px", "9px"),
        ("padding-inline-start", "1px", "9px"),
        ("border-width", "1px", "4px"),
        ("border-radius", "0", "10px 20%"),
        ("visibility", "hidden", "visible"),
        ("box-shadow", "none", "0 0 9px red"),
        ("text-shadow", "none", "0 0 9px red"),
        ("filter", "none", "blur(3px)"),
        ("backdrop-filter", "blur(1px)", "blur(3px)"),
        ("font-size", "10px", "20px"),
        ("font-weight", "400", "700"),
        ("letter-spacing", "0", "3px"),
        ("line-height", "1", "2"),
        ("text-indent", "0", "20px"),
        ("gap", "1px", "9px"),
        ("flex-grow", "0", "1"),
        ("flex-basis", "10%", "50px"),
        ("order", "0", "7"),
        ("z-index", "1", "50"),
        ("aspect-ratio", "1", "2"),
        ("grid-template-rows", "0fr", "1fr"),
        ("grid-template-columns", "10px 1fr", "20px 2fr"),
        ("transform-origin", "0 0", "50% 10px"),
        ("clip-path", "inset(0)", "inset(10px 5%)"),
        ("clip-path", "circle(10px)", "circle(50%)"),
        (
            "clip-path",
            "polygon(0 0, 9px 0, 0 9px)",
            "polygon(1px 0, 9px 0, 0 9px)",
        ),
        ("background-size", "10px 10px", "50% 20px"),
        ("object-position", "0 0", "100% 50%"),
        ("outline-offset", "0", "4px"),
        ("outline-color", "red", "blue"),
        ("caret-color", "red", "blue"),
        ("stroke-dashoffset", "100", "0"),
        ("stroke-dasharray", "1, 150", "90, 150"),
        ("stroke-width", "1", "4px"),
        ("fill", "red", "#00f"),
        ("d", "path('M0 0 L10 10')", "path('M0 0 L20-5')"),
    ];
    for (name, a, b) in cases {
        let mut s = Stage::new(&format!(
            "<style>#a {{ border: 1px solid; {name}: {a}; transition: {name} .2s linear }} #a.b {{ {name}: {b} }}
             </style><div id=a>oi</div>"
        ));
        s.class("a", "b", 100.0);
        let names = |s: &Stage| -> Vec<String> {
            let l = s.live.effects();
            l.iter()
                .flat_map(|e| e.names.iter().map(|n| n.to_string()))
                .collect()
        };
        assert!(!names(&s).is_empty(), "{name}: {a} -> {b} não começou");
        let (start, half, end) = (
            s.shown("a", name, 100.0),
            s.shown("a", name, 200.0),
            read(props_of(name)[0], s.live.styles().get(s.el("a")).unwrap()),
        );
        assert_ne!(start, end, "{name}: começou no fim");
        if name != "visibility" {
            assert!(half != start && half != end, "{name}: sem meio {half:?}");
        }
        s.run(100.0, 2000.0);
        assert_eq!(names(&s), Vec::<String>::new(), "{name} não acabou");
        assert_eq!(s.live.next_frame(2000.0, VIEW), None, "{name}: ocioso");
        // `transition: all` cobre todas.
        s.page
            .doc
            .set_attr(s.el("a"), "style", "transition: all .2s");
        s.class("a", "", 3000.0);
        assert!(!names(&s).is_empty(), "{name} em `all`");
    }
}

#[test]
fn visibility_costs_one_layout_and_the_children_follow() {
    let mut s = Stage::new(
        "<style>#a { opacity: 1; transition: opacity .3s, visibility .3s; height: 20px }
         #a.off { opacity: 0; visibility: hidden }</style>
         <div id=a><b id=b>texto</b></div>",
    );
    s.class("a", "off", 0.0);
    let texts = |s: &Stage| {
        let l = s.live.tree.items.iter();
        l.filter(|i| matches!(i, DisplayItem::Text { .. })).count()
    };
    assert_eq!(texts(&s), 1, "o filho some só no fim");
    let before = s.live.stats.layouts;
    let frames = s.run(0.0, 280.0);
    assert!(frames > 5);
    assert_eq!(s.live.stats.layouts, before, "só a opacidade anda");
    s.run(280.0, 1000.0);
    assert_eq!(s.live.stats.layouts, before + 1);
    assert_eq!(texts(&s), 0);
}

#[test]
fn off_screen_boxes_only_take_the_final_layout() {
    let mut s = Stage::new(
        "<style>#a { max-height: 10px; overflow: hidden; transition: max-height .3s }
         #a.b { max-height: 80px } #c { margin-top: 2000px; height: 20px }
         #d { height: 20px; animation: k 1s infinite } @keyframes k { to { padding-top: 9px } }
         </style><div id=c></div><div id=a><p style='height:200px'>x</p></div><div id=d></div>",
    );
    s.class("a", "b", 0.0);
    let before = s.live.stats.layouts;
    let frames = s.run(0.0, 2000.0);
    assert_eq!(s.live.stats.layouts, before + 1);
    assert!(frames < 6, "{frames} quadros sem nada na tela");
    assert_eq!(s.h("a"), 80.0);
}

#[test]
fn an_animated_drawing_is_painted_without_layout() {
    let mut s = Stage::new(
        "<style>circle { fill: none; stroke: red; stroke-width: 8; stroke-dasharray: 100;
           animation: dash 1s linear infinite } g { animation: turn 1s linear infinite }
         @keyframes dash { from { stroke-dashoffset: 100 } to { stroke-dashoffset: 0 } }
         @keyframes turn { to { transform: rotate(360deg) } }</style>
         <svg id=s width=40 height=40><g id=g><circle id=c cx=20 cy=20 r=16 /></g></svg>",
    );
    let ink = |s: &Stage| -> u32 {
        let l = s.live.tree.items.iter();
        l.filter_map(|i| match i {
            DisplayItem::Image { image, .. } => Some(image.clone()),
            _ => None,
        })
        .map(|i| i.px.iter().filter(|p| **p >> 24 > 128).count() as u32)
        .sum()
    };
    let before = s.live.stats.layouts;
    s.live.frame(&s.page, 200.0, VIEW, &Mono);
    let few = ink(&s);
    let up = s.live.frame(&s.page, 900.0, VIEW, &Mono);
    assert!(!up.full && !up.page.is_empty());
    assert!(ink(&s) > few * 2, "{} contra {few}", ink(&s));
    assert_eq!(s.live.stats.layouts, before);
}

#[test]
fn discrete_values_wait_for_allow_discrete() {
    let run = |how: &str| {
        let mut s = Stage::new(&format!(
            "<style>#a {{ position: relative; {how} }} #a.b {{ position: static }}</style>
             <div id=a></div>"
        ));
        s.class("a", "b", 0.0);
        let e = s.live.effects().len();
        let mid = [30.0, 250.0].map(|t| s.shown("a", "position", t));
        s.run(0.0, 1000.0);
        assert!(s.live.effects().is_empty());
        (e, mid[0] == mid[1])
    };
    assert_eq!(run("transition: all .3s"), (0, true));
    assert_eq!(run("transition: all .3s allow-discrete"), (1, false));
    let long = "transition: position .3s; transition-behavior: allow-discrete";
    assert_eq!(run(long), (1, false));
}

#[test]
fn children_inherit_the_animated_font_size() {
    let mut s = Stage::new(
        "<style>#a { font-size: 10px; line-height: 1; transition: font-size 1s linear }
         #a.b { font-size: 30px }</style><div id=a><p id=p style='margin:0'>oi</p></div>",
    );
    s.class("a", "b", 0.0);
    s.live.frame(&s.page, 500.0, VIEW, &Mono);
    assert_eq!(s.h("a"), 20.0);
}
