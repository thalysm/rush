//! `CSSStyleDeclaration` do estilo inline (`el.style`): o atributo `style` é
//! a fonte da verdade (o `rush-style` o lê a cada cálculo); aqui ficam a
//! leitura em declarações, a escrita de volta e a lista de propriedades
//! expostas como acessores (`el.style.backgroundColor`).

/// Uma declaração: (nome, valor, `!important`).
pub type Decl = (String, String, bool);

/// Separa o texto do atributo `style` em declarações (respeitando aspas e
/// parênteses, como em `url(a;b)`).
pub fn parse(s: &str) -> Vec<Decl> {
    let mut out: Vec<Decl> = Vec::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut start = 0;
    let mut parts = Vec::new();
    let mut prev_bs = false;
    for (i, c) in s.char_indices() {
        if let Some(q) = quote {
            if c == q && !prev_bs {
                quote = None;
            }
            prev_bs = c == '\\' && !prev_bs;
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '(' => depth += 1,
            ')' => depth -= 1,
            ';' if depth <= 0 => {
                parts.push(&s[start..i]);
                start = i + c.len_utf8();
            }
            _ => {}
        }
        prev_bs = false;
    }
    parts.push(&s[start..]);
    for p in parts {
        let Some((name, value)) = p.split_once(':') else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let mut value = value.trim();
        let mut important = false;
        if let Some(i) = value.to_ascii_lowercase().rfind("!important") {
            if value[i + 10..].trim().is_empty() {
                important = true;
                value = value[..i].trim_end();
            }
        }
        let name = norm_name(name);
        if let Some(d) = out.iter_mut().find(|d| d.0 == name) {
            d.1 = value.to_string();
            d.2 = important;
        } else {
            out.push((name, value.to_string(), important));
        }
    }
    out
}

/// Nome normalizado: minúsculas, exceto propriedades personalizadas.
pub fn norm_name(name: &str) -> String {
    if name.starts_with("--") {
        name.to_string()
    } else {
        name.to_ascii_lowercase()
    }
}

/// Texto do atributo no formato do Chrome (`a: b; c: d !important;`).
pub fn serialize(decls: &[Decl]) -> String {
    let mut out = String::new();
    for (n, v, imp) in decls {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(n);
        out.push_str(": ");
        out.push_str(v);
        if *imp {
            out.push_str(" !important");
        }
        out.push(';');
    }
    out
}

/// Define (ou remove, com valor vazio) uma propriedade.
pub fn set(decls: &mut Vec<Decl>, name: &str, value: &str, important: bool) {
    let name = norm_name(name.trim());
    let value = value.trim();
    if value.is_empty() {
        decls.retain(|d| d.0 != name);
        return;
    }
    match decls.iter_mut().find(|d| d.0 == name) {
        Some(d) => {
            d.1 = value.to_string();
            d.2 = important;
        }
        None => decls.push((name, value.to_string(), important)),
    }
}

/// `background-color` → `backgroundColor`; `-webkit-x` → `WebkitX`.
pub fn css_to_camel(name: &str) -> String {
    if name == "float" {
        return "cssFloat".into();
    }
    let (prefix, rest) = match name.strip_prefix("-webkit-") {
        Some(r) => ("Webkit", r),
        None => ("", name),
    };
    let mut out = String::from(prefix);
    let mut up = !prefix.is_empty();
    for c in rest.chars() {
        if c == '-' {
            up = true;
        } else if up {
            out.push(c.to_ascii_uppercase());
            up = false;
        } else {
            out.push(c);
        }
    }
    out
}

/// Propriedades expostas como acessores em `CSSStyleDeclaration.prototype`.
pub const PROPERTIES: &[&str] = &[
    "-webkit-appearance",
    "-webkit-backdrop-filter",
    "-webkit-background-clip",
    "-webkit-box-align",
    "-webkit-box-orient",
    "-webkit-box-pack",
    "-webkit-filter",
    "-webkit-font-smoothing",
    "-webkit-line-clamp",
    "-webkit-mask",
    "-webkit-mask-image",
    "-webkit-overflow-scrolling",
    "-webkit-tap-highlight-color",
    "-webkit-text-fill-color",
    "-webkit-text-size-adjust",
    "-webkit-text-stroke",
    "-webkit-text-stroke-color",
    "-webkit-text-stroke-width",
    "-webkit-transform",
    "-webkit-transition",
    "-webkit-user-select",
    "accent-color",
    "align-content",
    "align-items",
    "align-self",
    "all",
    "animation",
    "animation-composition",
    "animation-delay",
    "animation-direction",
    "animation-duration",
    "animation-fill-mode",
    "animation-iteration-count",
    "animation-name",
    "animation-play-state",
    "animation-timing-function",
    "appearance",
    "aspect-ratio",
    "backdrop-filter",
    "backface-visibility",
    "background",
    "background-attachment",
    "background-blend-mode",
    "background-clip",
    "background-color",
    "background-image",
    "background-origin",
    "background-position",
    "background-position-x",
    "background-position-y",
    "background-repeat",
    "background-size",
    "block-size",
    "border",
    "border-block",
    "border-block-end",
    "border-block-end-color",
    "border-block-end-style",
    "border-block-end-width",
    "border-block-start",
    "border-block-start-color",
    "border-block-start-style",
    "border-block-start-width",
    "border-bottom",
    "border-bottom-color",
    "border-bottom-left-radius",
    "border-bottom-right-radius",
    "border-bottom-style",
    "border-bottom-width",
    "border-collapse",
    "border-color",
    "border-end-end-radius",
    "border-end-start-radius",
    "border-image",
    "border-image-outset",
    "border-image-repeat",
    "border-image-slice",
    "border-image-source",
    "border-image-width",
    "border-inline",
    "border-inline-end",
    "border-inline-end-color",
    "border-inline-end-style",
    "border-inline-end-width",
    "border-inline-start",
    "border-inline-start-color",
    "border-inline-start-style",
    "border-inline-start-width",
    "border-left",
    "border-left-color",
    "border-left-style",
    "border-left-width",
    "border-radius",
    "border-right",
    "border-right-color",
    "border-right-style",
    "border-right-width",
    "border-spacing",
    "border-start-end-radius",
    "border-start-start-radius",
    "border-style",
    "border-top",
    "border-top-color",
    "border-top-left-radius",
    "border-top-right-radius",
    "border-top-style",
    "border-top-width",
    "border-width",
    "bottom",
    "box-shadow",
    "box-sizing",
    "break-after",
    "break-before",
    "break-inside",
    "caption-side",
    "caret-color",
    "clear",
    "clip",
    "clip-path",
    "clip-rule",
    "color",
    "color-scheme",
    "column-count",
    "column-fill",
    "column-gap",
    "column-rule",
    "column-rule-color",
    "column-rule-style",
    "column-rule-width",
    "column-span",
    "columns",
    "contain",
    "container",
    "container-name",
    "container-type",
    "content",
    "content-visibility",
    "counter-increment",
    "counter-reset",
    "counter-set",
    "cursor",
    "cx",
    "cy",
    "d",
    "direction",
    "display",
    "dominant-baseline",
    "empty-cells",
    "fill",
    "fill-opacity",
    "fill-rule",
    "filter",
    "flex",
    "flex-basis",
    "flex-direction",
    "flex-flow",
    "flex-grow",
    "flex-shrink",
    "flex-wrap",
    "float",
    "font",
    "font-display",
    "font-family",
    "font-feature-settings",
    "font-kerning",
    "font-optical-sizing",
    "font-size",
    "font-stretch",
    "font-style",
    "font-synthesis",
    "font-synthesis-style",
    "font-synthesis-weight",
    "font-variant",
    "font-variant-caps",
    "font-variant-ligatures",
    "font-variant-numeric",
    "font-variation-settings",
    "font-weight",
    "gap",
    "grid",
    "grid-area",
    "grid-auto-columns",
    "grid-auto-flow",
    "grid-auto-rows",
    "grid-column",
    "grid-column-end",
    "grid-column-gap",
    "grid-column-start",
    "grid-gap",
    "grid-row",
    "grid-row-end",
    "grid-row-gap",
    "grid-row-start",
    "grid-template",
    "grid-template-areas",
    "grid-template-columns",
    "grid-template-rows",
    "height",
    "hyphens",
    "image-rendering",
    "inline-size",
    "inset",
    "inset-block",
    "inset-block-end",
    "inset-block-start",
    "inset-inline",
    "inset-inline-end",
    "inset-inline-start",
    "isolation",
    "justify-content",
    "justify-items",
    "justify-self",
    "left",
    "letter-spacing",
    "line-break",
    "line-clamp",
    "line-height",
    "list-style",
    "list-style-image",
    "list-style-position",
    "list-style-type",
    "margin",
    "margin-block",
    "margin-block-end",
    "margin-block-start",
    "margin-bottom",
    "margin-inline",
    "margin-inline-end",
    "margin-inline-start",
    "margin-left",
    "margin-right",
    "margin-top",
    "mask",
    "mask-composite",
    "mask-image",
    "mask-mode",
    "mask-position",
    "mask-repeat",
    "mask-size",
    "max-block-size",
    "max-height",
    "max-inline-size",
    "max-width",
    "min-block-size",
    "min-height",
    "min-inline-size",
    "min-width",
    "mix-blend-mode",
    "object-fit",
    "object-position",
    "offset",
    "opacity",
    "order",
    "orphans",
    "outline",
    "outline-color",
    "outline-offset",
    "outline-style",
    "outline-width",
    "overflow",
    "overflow-anchor",
    "overflow-block",
    "overflow-inline",
    "overflow-wrap",
    "overflow-x",
    "overflow-y",
    "overscroll-behavior",
    "overscroll-behavior-x",
    "overscroll-behavior-y",
    "padding",
    "padding-block",
    "padding-block-end",
    "padding-block-start",
    "padding-bottom",
    "padding-inline",
    "padding-inline-end",
    "padding-inline-start",
    "padding-left",
    "padding-right",
    "padding-top",
    "page",
    "page-break-after",
    "page-break-before",
    "page-break-inside",
    "paint-order",
    "perspective",
    "perspective-origin",
    "place-content",
    "place-items",
    "place-self",
    "pointer-events",
    "position",
    "print-color-adjust",
    "quotes",
    "r",
    "resize",
    "right",
    "rotate",
    "row-gap",
    "rx",
    "ry",
    "scale",
    "scroll-behavior",
    "scroll-margin",
    "scroll-margin-top",
    "scroll-padding",
    "scroll-padding-block-start",
    "scroll-padding-top",
    "scroll-snap-align",
    "scroll-snap-type",
    "scrollbar-color",
    "scrollbar-gutter",
    "scrollbar-width",
    "shape-outside",
    "stop-color",
    "stop-opacity",
    "stroke",
    "stroke-dasharray",
    "stroke-dashoffset",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "stroke-opacity",
    "stroke-width",
    "tab-size",
    "table-layout",
    "text-align",
    "text-align-last",
    "text-anchor",
    "text-decoration",
    "text-decoration-color",
    "text-decoration-line",
    "text-decoration-style",
    "text-decoration-thickness",
    "text-indent",
    "text-overflow",
    "text-rendering",
    "text-shadow",
    "text-transform",
    "text-underline-offset",
    "text-wrap",
    "text-wrap-mode",
    "text-wrap-style",
    "top",
    "touch-action",
    "transform",
    "transform-box",
    "transform-origin",
    "transform-style",
    "transition",
    "transition-behavior",
    "transition-delay",
    "transition-duration",
    "transition-property",
    "transition-timing-function",
    "translate",
    "unicode-bidi",
    "user-select",
    "vector-effect",
    "vertical-align",
    "visibility",
    "white-space",
    "white-space-collapse",
    "widows",
    "width",
    "will-change",
    "word-break",
    "word-spacing",
    "word-wrap",
    "writing-mode",
    "x",
    "y",
    "z-index",
    "zoom",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_set_serialize() {
        let mut d = parse("color: red; background: url(a;b.png) ; --X: 1 ;width:3px !important");
        assert_eq!(d.len(), 4);
        assert_eq!(d[1].1, "url(a;b.png)");
        assert_eq!(d[2].0, "--X");
        assert!(d[3].2);
        set(&mut d, "color", "", false);
        set(&mut d, "Margin-Top", "4px", false);
        assert_eq!(
            serialize(&d),
            "background: url(a;b.png); --X: 1; width: 3px !important; margin-top: 4px;"
        );
    }

    #[test]
    fn names() {
        assert_eq!(css_to_camel("-webkit-line-clamp"), "WebkitLineClamp");
        assert_eq!(css_to_camel("z-index"), "zIndex");
    }
}
