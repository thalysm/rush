//! `cursor`: a palavra que a página pediu. As imagens (`url()`) não são
//! usadas: vale a palavra do fim, que o CSS obriga a existir para isso.

use rush_css::Value;

/// As palavras do CSS (fora `auto`) e as antigas do WebKit, com a de hoje.
const CURSORS: &[(&str, &str)] = &[
    ("default", "default"),
    ("none", "none"),
    ("context-menu", "context-menu"),
    ("help", "help"),
    ("pointer", "pointer"),
    ("progress", "progress"),
    ("wait", "wait"),
    ("cell", "cell"),
    ("crosshair", "crosshair"),
    ("text", "text"),
    ("vertical-text", "vertical-text"),
    ("alias", "alias"),
    ("copy", "copy"),
    ("move", "move"),
    ("no-drop", "no-drop"),
    ("not-allowed", "not-allowed"),
    ("grab", "grab"),
    ("grabbing", "grabbing"),
    ("e-resize", "e-resize"),
    ("n-resize", "n-resize"),
    ("ne-resize", "ne-resize"),
    ("nw-resize", "nw-resize"),
    ("s-resize", "s-resize"),
    ("se-resize", "se-resize"),
    ("sw-resize", "sw-resize"),
    ("w-resize", "w-resize"),
    ("ew-resize", "ew-resize"),
    ("ns-resize", "ns-resize"),
    ("nesw-resize", "nesw-resize"),
    ("nwse-resize", "nwse-resize"),
    ("col-resize", "col-resize"),
    ("row-resize", "row-resize"),
    ("all-scroll", "all-scroll"),
    ("zoom-in", "zoom-in"),
    ("zoom-out", "zoom-out"),
    ("-webkit-grab", "grab"),
    ("-webkit-grabbing", "grabbing"),
    ("-webkit-zoom-in", "zoom-in"),
    ("-webkit-zoom-out", "zoom-out"),
];

/// O valor calculado (`None` por dentro: `auto`) ou `None`, se inválido.
pub(crate) fn parse(vals: &[Value]) -> Option<Option<&'static str>> {
    let mut layers: Vec<&[Value]> = vals.split(|v| *v == Value::Comma).collect();
    let [Value::Ident(last)] = layers.pop()? else {
        return None;
    };
    let image = |l: &[Value]| {
        let spot = l.get(1..).unwrap_or(&[]);
        let url = match l.first() {
            Some(Value::Url(_)) => true,
            Some(Value::Func(f, _)) => f.ends_with("image-set"),
            _ => false,
        };
        let numbers = spot.iter().all(|v| matches!(v, Value::Number(_)));
        url && numbers && matches!(spot.len(), 0 | 2)
    };
    if !layers.into_iter().all(image) {
        return None;
    }
    if last.eq_ignore_ascii_case("auto") {
        return Some(None);
    }
    let known = CURSORS.iter().find(|c| c.0.eq_ignore_ascii_case(last))?;
    Some(Some(known.1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keywords_images_and_inheritance() {
        let html = "<style id=css>
            #a { cursor: GRAB } #b { cursor: url(x.png) 4 4, url('y.cur'), zoom-in }
            #c { cursor: -webkit-grabbing } #d { cursor: help; cursor: nada }
            #e { cursor: wait; cursor: url(x.png) } #f { cursor: copy; cursor: url(x.png) 4, text }
            </style><body><div id=a><p id=in><a id=l href=x><b id=bl>x</b></a><input id=i>
            <button id=k><i id=ki>x</i></button><i id=au style='cursor:auto'>x</i></p></div>
            <p id=b></p><p id=c></p><p id=d></p><p id=e></p><p id=f></p><p id=no></p>
            <input id=dis disabled><input id=sub type=submit>";
        let doc = rush_html::parse(html);
        let css = doc.text_content(crate::tests::by_id(&doc, "css"));
        let sheets = [rush_css::parse_stylesheet(&css)];
        let styles = crate::compute_styles(&doc, &sheets, &crate::tests::CTX);
        let of = |id: &str| {
            styles
                .get(crate::tests::by_id(&doc, id))
                .unwrap()
                .inh()
                .cursor
        };
        for (id, want) in [
            ("a", Some("grab")),
            ("in", Some("grab")),
            ("l", Some("pointer")),
            ("bl", Some("pointer")),
            ("i", Some("text")),
            ("ki", Some("default")),
            ("au", None),
            ("b", Some("zoom-in")),
            ("c", Some("grabbing")),
            ("d", Some("help")),
            ("e", Some("wait")),
            ("f", Some("copy")),
            ("no", None),
            ("dis", Some("default")),
            ("sub", Some("default")),
        ] {
            assert_eq!(of(id), want, "{id}");
        }
    }
}
