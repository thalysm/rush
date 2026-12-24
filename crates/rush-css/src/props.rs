//! A tabela de propriedades: nome e valores aceitos, na notação das
//! especificações (ver `grammar.rs`).
//!
//! Entra aqui o que o Rush honra e o que ele pode ignorar sem estragar a
//! página (dicas de rolagem, de impressão, de acessibilidade). Fica de fora
//! o recurso que muda o desenho e o Rush não tem: assim `@supports` diz não
//! e a página usa a alternativa dela. **Propriedade ou valor novo no motor
//! precisa de linha aqui**; sem ela, a análise descarta a declaração.
//!
//! Particularidades da notação: `<length 0+>` é não negativo, `<integer 1+>`
//! começa em 1, `'['` é o sinal e não um grupo, e `a#` (lista com vírgulas)
//! vai sempre até o fim do valor ou dos argumentos da função.

use crate::grammar::{entry as e, Entry};

/// Nomes antigos e o nome de hoje: quem escreve um, escreve o outro.
pub(crate) const ALIASES: &[(&str, &str)] = &[
    ("word-wrap", "overflow-wrap"),
    ("grid-gap", "gap"),
    ("grid-row-gap", "row-gap"),
    ("grid-column-gap", "column-gap"),
    ("-webkit-align-content", "align-content"),
    ("-webkit-align-items", "align-items"),
    ("-webkit-align-self", "align-self"),
    ("-webkit-animation", "animation"),
    ("-webkit-animation-delay", "animation-delay"),
    ("-webkit-animation-direction", "animation-direction"),
    ("-webkit-animation-duration", "animation-duration"),
    ("-webkit-animation-fill-mode", "animation-fill-mode"),
    (
        "-webkit-animation-iteration-count",
        "animation-iteration-count",
    ),
    ("-webkit-animation-name", "animation-name"),
    ("-webkit-animation-play-state", "animation-play-state"),
    (
        "-webkit-animation-timing-function",
        "animation-timing-function",
    ),
    ("-webkit-appearance", "appearance"),
    ("-webkit-backdrop-filter", "backdrop-filter"),
    ("-webkit-backface-visibility", "backface-visibility"),
    ("-webkit-background-clip", "background-clip"),
    ("-webkit-background-origin", "background-origin"),
    ("-webkit-background-size", "background-size"),
    (
        "-webkit-border-bottom-left-radius",
        "border-bottom-left-radius",
    ),
    (
        "-webkit-border-bottom-right-radius",
        "border-bottom-right-radius",
    ),
    ("-webkit-border-image", "border-image"),
    ("-webkit-border-radius", "border-radius"),
    ("-webkit-border-top-left-radius", "border-top-left-radius"),
    ("-webkit-border-top-right-radius", "border-top-right-radius"),
    ("-webkit-box-shadow", "box-shadow"),
    ("-webkit-box-sizing", "box-sizing"),
    ("-webkit-clip-path", "clip-path"),
    ("-webkit-column-break-inside", "break-inside"),
    ("-webkit-column-count", "column-count"),
    ("-webkit-column-fill", "column-fill"),
    ("-webkit-column-gap", "column-gap"),
    ("-webkit-column-rule", "column-rule"),
    ("-webkit-column-rule-color", "column-rule-color"),
    ("-webkit-column-rule-style", "column-rule-style"),
    ("-webkit-column-rule-width", "column-rule-width"),
    ("-webkit-column-span", "column-span"),
    ("-webkit-column-width", "column-width"),
    ("-webkit-columns", "columns"),
    ("-webkit-filter", "filter"),
    ("-webkit-flex", "flex"),
    ("-webkit-flex-basis", "flex-basis"),
    ("-webkit-flex-direction", "flex-direction"),
    ("-webkit-flex-flow", "flex-flow"),
    ("-webkit-flex-grow", "flex-grow"),
    ("-webkit-flex-shrink", "flex-shrink"),
    ("-webkit-flex-wrap", "flex-wrap"),
    ("-webkit-font-feature-settings", "font-feature-settings"),
    ("-webkit-justify-content", "justify-content"),
    ("-webkit-margin-after", "margin-block-end"),
    ("-webkit-margin-before", "margin-block-start"),
    ("-webkit-margin-end", "margin-inline-end"),
    ("-webkit-margin-start", "margin-inline-start"),
    ("-webkit-mask", "mask"),
    ("-webkit-mask-clip", "mask-clip"),
    ("-webkit-mask-image", "mask-image"),
    ("-webkit-mask-origin", "mask-origin"),
    ("-webkit-mask-position", "mask-position"),
    ("-webkit-mask-repeat", "mask-repeat"),
    ("-webkit-mask-size", "mask-size"),
    ("-webkit-opacity", "opacity"),
    ("-webkit-order", "order"),
    ("-webkit-padding-after", "padding-block-end"),
    ("-webkit-padding-before", "padding-block-start"),
    ("-webkit-padding-end", "padding-inline-end"),
    ("-webkit-padding-start", "padding-inline-start"),
    ("-webkit-perspective", "perspective"),
    ("-webkit-perspective-origin", "perspective-origin"),
    ("-webkit-print-color-adjust", "print-color-adjust"),
    ("-webkit-text-size-adjust", "text-size-adjust"),
    ("-webkit-transform", "transform"),
    ("-webkit-transform-origin", "transform-origin"),
    ("-webkit-transform-style", "transform-style"),
    ("-webkit-transition", "transition"),
    ("-webkit-transition-delay", "transition-delay"),
    ("-webkit-transition-duration", "transition-duration"),
    ("-webkit-transition-property", "transition-property"),
    (
        "-webkit-transition-timing-function",
        "transition-timing-function",
    ),
    ("-webkit-user-select", "user-select"),
];

/// No modo de compatibilidade, aceitam medida sem unidade (Quirks § 3.2).
pub(crate) const QUIRKY: &[&str] = &[
    "background-position",
    "border-spacing",
    "border-top-width",
    "border-right-width",
    "border-bottom-width",
    "border-left-width",
    "border-width",
    "bottom",
    "clip",
    "font-size",
    "height",
    "left",
    "letter-spacing",
    "margin",
    "margin-right",
    "margin-left",
    "margin-top",
    "margin-bottom",
    "max-height",
    "max-width",
    "min-height",
    "min-width",
    "padding",
    "padding-top",
    "padding-bottom",
    "padding-left",
    "padding-right",
    "right",
    "text-indent",
    "top",
    "vertical-align",
    "width",
    "word-spacing",
];

/// Termos usados por várias propriedades.
pub(crate) static TERMS: [Entry; 66] = [
    e("alpha", "<number> | <percentage>"),
    e("angle0", "<angle> | <zero>"),
    e("number-percentage", "<number> | <percentage>"),
    e("number-percentage0", "<number 0+> | <percentage 0+>"),
    // ---- caixas
    e("line-width", "<length 0+> | thin | medium | thick"),
    e(
        "line-style",
        "none | hidden | dotted | dashed | solid | double | groove | ridge | inset | outset",
    ),
    e("side", "<line-width> || <line-style> || <color>"),
    e(
        "size",
        "<length-percentage 0+> | min-content | max-content | fit-content | \
         -webkit-fill-available | stretch | -webkit-min-content | -webkit-max-content | \
         -webkit-fit-content | -moz-min-content | -moz-max-content | -moz-fit-content | \
         fit-content(<length-percentage 0+>)",
    ),
    e("margin-size", "<length-percentage> | auto"),
    e("radius", "<length-percentage 0+>{1,2}"),
    // ---- imagens
    e(
        "position-x",
        "left | center | right | <length-percentage>",
    ),
    e(
        "position-y",
        "top | center | bottom | <length-percentage>",
    ),
    e(
        "position",
        "[ [ left | right ] <length-percentage> ] && [ [ top | bottom ] <length-percentage> ] | \
         [ left | center | right ] && [ top | center | bottom ] | \
         <position-x> <position-y> | \
         left | center | right | top | bottom | <length-percentage>",
    ),
    // `right 10px top`, `left top 5px`: três valores só em `background`.
    e(
        "bg-position",
        "<position> | \
         [ center | [ left | right ] <length-percentage>? ] && \
         [ center | [ top | bottom ] <length-percentage>? ]",
    ),
    e("hue-method", "in <name> [ [ shorter | longer | increasing | decreasing ] hue ]?"),
    e(
        "color-stop",
        "<color> <length-percentage>{0,2} | <length-percentage>",
    ),
    e(
        "angular-stop",
        "<color> [ <angle0> | <percentage> ]{0,2} | <angle0> | <percentage>",
    ),
    e(
        "side-corner",
        "[ left | right ] || [ top | bottom ]",
    ),
    e(
        "linear",
        "[ [ <angle0> | to <side-corner> ] || <hue-method> ] , <color-stop>#{1,} | <color-stop>#",
    ),
    e(
        "old-linear",
        "[ <angle0> | <side-corner> ] , <color-stop># | <color-stop>#",
    ),
    e(
        "extent",
        "closest-side | closest-corner | farthest-side | farthest-corner",
    ),
    e(
        "radial",
        "[ [ [ circle | ellipse ] || [ <extent> | <length-percentage 0+>{1,2} ] || \
         at <position> ] || <hue-method> ] , <color-stop># | \
         [ [ [ circle | ellipse ] || [ <extent> | <length-percentage 0+>{1,2} ] ] at <position> \
         <hue-method>? ] , <color-stop># | <color-stop>#",
    ),
    e(
        "old-radial",
        "[ <position> , ]? [ [ circle | ellipse ] || [ <extent> | cover | contain ] ] , \
         <color-stop># | <position> , <color-stop># | <color-stop>#",
    ),
    e(
        "conic",
        "[ [ from <angle0> ]? [ at <position> ]? <hue-method>? ] , <angular-stop># | \
         <angular-stop>#",
    ),
    e(
        "image",
        "<url> | linear-gradient(<linear>) | repeating-linear-gradient(<linear>) | \
         radial-gradient(<radial>) | repeating-radial-gradient(<radial>) | \
         conic-gradient(<conic>) | repeating-conic-gradient(<conic>) | \
         -webkit-linear-gradient(<old-linear>) | -webkit-repeating-linear-gradient(<old-linear>) | \
         -webkit-radial-gradient(<old-radial>) | -webkit-repeating-radial-gradient(<old-radial>)",
    ),
    e("bg-size", "[ <length-percentage 0+> | auto ]{1,2} | cover | contain"),
    e(
        "repeat-style",
        "repeat-x | repeat-y | [ repeat | space | round | no-repeat ]{1,2}",
    ),
    e("box", "border-box | padding-box | content-box"),
    e("clip-box", "<box> | text | border-area"),
    e("attachment", "scroll | fixed | local"),
    // A cor de fundo, só na última camada.
    e(
        "bg-last",
        "[ <image> | none ] || <bg-position> [ / <bg-size> ]? || <repeat-style> || \
         <attachment> || <clip-box> || <box> || <color>",
    ),
    e(
        "bg-layer",
        "[ <image> | none ] || <bg-position> [ / <bg-size> ]? || <repeat-style> || \
         <attachment> || <clip-box> || <box>",
    ),
    // ---- máscaras
    e("mask-box", "<box> | margin-box | fill-box | stroke-box | view-box"),
    e(
        "mask-layer",
        "[ <image> | none ] || <bg-position> [ / <bg-size> ]? || <repeat-style> || \
         [ <mask-box> | no-clip | text ] || <mask-box> || <composite> || <mask-mode-word>",
    ),
    e(
        "composite",
        "add | subtract | intersect | exclude",
    ),
    e("mask-mode-word", "alpha | luminance | match-source"),
    // ---- sombras e filtros
    e(
        "shadow",
        "<color>? && [ <length>{2} <length 0+>? ]",
    ),
    e(
        "box-shadow-item",
        "inset? && <color>? && [ <length>{2} [ <length 0+> <length>? ]? ]",
    ),
    e(
        "filter-list",
        "[ <url> | blur(<length 0+>?) | brightness(<number-percentage0>?) | \
         contrast(<number-percentage0>?) | grayscale(<number-percentage0>?) | \
         invert(<number-percentage0>?) | opacity(<number-percentage0>?) | \
         saturate(<number-percentage0>?) | sepia(<number-percentage0>?) | \
         hue-rotate(<angle0>?) | drop-shadow(<shadow>) ]+",
    ),
    // ---- transformações
    e(
        "transform-fn",
        "translate(<length-percentage>#{1,2}) | translatex(<length-percentage>) | \
         translatey(<length-percentage>) | translatez(<length>) | \
         translate3d(<length-percentage>#{3}) | scale(<number-percentage>#{1,2}) | \
         scalex(<number-percentage>) | scaley(<number-percentage>) | \
         scalez(<number-percentage>) | scale3d(<number-percentage>#{3}) | rotate(<angle0>) | \
         rotatex(<angle0>) | rotatey(<angle0>) | rotatez(<angle0>) | \
         rotate3d(<number> , <number> , <number> , <angle0>) | skew(<angle0>#{1,2}) | \
         skewx(<angle0>) | skewy(<angle0>) | matrix(<number>#{6}) | matrix3d(<number>#{16}) | \
         perspective(<length 0+> | none)",
    ),
    // ---- formas
    e("shape-round", "[ round <length-percentage 0+>{1,4} [ / <length-percentage 0+>{1,4} ]? ]?"),
    e("shape-radius", "<length-percentage 0+> | closest-side | farthest-side"),
    e("fill-rule-word", "nonzero | evenodd"),
    e(
        "shape",
        "inset(<length-percentage>{1,4} <shape-round>) | \
         circle(<shape-radius>? [ at <position> ]?) | \
         ellipse([ <shape-radius>{2} ]? [ at <position> ]?) | \
         polygon([ <fill-rule-word> , ]? [ <length-percentage>{2} ]#)",
    ),
    // ---- tempo
    e(
        "easing",
        "linear | ease | ease-in | ease-out | ease-in-out | step-start | step-end | \
         cubic-bezier(<number> , <number> , <number> , <number>) | \
         steps(<integer 1+> [ , [ jump-start | jump-end | jump-none | jump-both | start | end ] ]?) | \
         linear([ <number> && <percentage>{0,2} ]#)",
    ),
    e("iterations", "infinite | <number 0+>"),
    e("play-direction", "normal | reverse | alternate | alternate-reverse"),
    e("fill-mode", "none | forwards | backwards | both"),
    e("play-state", "running | paused"),
    e(
        "animation-item",
        "<time> || <easing> || <time> || <iterations> || <play-direction> || <fill-mode> || \
         <play-state> || [ none | <name> | <string> ]",
    ),
    e(
        "transition-item",
        "[ none | <name> ] || <time> || <easing> || <time> || [ normal | allow-discrete ]",
    ),
    // ---- alinhamento
    e("baseline-position", "[ first | last ]? baseline"),
    e(
        "content-place",
        "center | start | end | flex-start | flex-end",
    ),
    e("self-place", "<content-place> | self-start | self-end"),
    e(
        "distribute",
        "space-between | space-around | space-evenly | stretch",
    ),
    e(
        "align-content-value",
        "normal | <baseline-position> | <distribute> | [ safe | unsafe ]? <content-place>",
    ),
    e(
        "justify-content-value",
        "normal | <distribute> | [ safe | unsafe ]? [ <content-place> | left | right ]",
    ),
    e(
        "align-items-value",
        "normal | stretch | <baseline-position> | [ safe | unsafe ]? <self-place>",
    ),
    e(
        "justify-items-value",
        "normal | stretch | <baseline-position> | \
         [ safe | unsafe ]? [ <self-place> | left | right ] | \
         legacy | legacy && [ left | right | center ]",
    ),
    // ---- grade
    e(
        "breadth",
        "<length-percentage 0+> | min-content | max-content | auto",
    ),
    e(
        "track-size",
        "<breadth> | <fr> | minmax(<breadth> , [ <breadth> | <fr> ]) | \
         fit-content(<length-percentage 0+>)",
    ),
    e("line-names", "'[' <name>* ']'"),
    e(
        "track-list",
        "[ <line-names>? [ <track-size> | \
         repeat([ <integer 1+> | auto-fill | auto-fit ] , [ <line-names>? <track-size> ]+ \
         <line-names>?) ] ]+ <line-names>?",
    ),
    e(
        "subgrid-list",
        "subgrid [ <line-names> | repeat([ <integer 1+> | auto-fill ] , <line-names>+) ]*",
    ),
    // Nome de fonte sem aspas: palavras soltas.
    e("family-word", "<name> | default"),
    e("grid-line", "auto | [ span? && [ <integer> || <name> ] ]"),
];

pub(crate) static PROPS: [Entry; 439] = [
    // ---- gerais
    e("all", "inherit | initial | unset | revert | revert-layer"),
    e(
        "display",
        "none | contents | block | inline | inline-block | flow-root | list-item | flex | \
         inline-flex | grid | inline-grid | table | inline-table | table-row-group | \
         table-header-group | table-footer-group | table-row | table-cell | table-column | \
         table-column-group | table-caption | run-in | -webkit-box | -webkit-inline-box | \
         -webkit-flex | -webkit-inline-flex | [ block | inline ] && [ flow | flow-root | flex \
         | grid | table ] | flow | [ block | inline ]? && [ flow | flow-root ]? && list-item",
    ),
    e(
        "position",
        "static | relative | absolute | fixed | sticky | -webkit-sticky",
    ),
    e("top", "<margin-size>"),
    e("right", "<margin-size>"),
    e("bottom", "<margin-size>"),
    e("left", "<margin-size>"),
    e("inset-inline-start", "<margin-size>"),
    e("inset-inline-end", "<margin-size>"),
    e("inset-block-start", "<margin-size>"),
    e("inset-block-end", "<margin-size>"),
    e("inset", "<margin-size>{1,4}"),
    e("inset-inline", "<margin-size>{1,2}"),
    e("inset-block", "<margin-size>{1,2}"),
    e("float", "left | right | none | inline-start | inline-end"),
    e(
        "clear",
        "none | left | right | both | inline-start | inline-end",
    ),
    e("z-index", "auto | <integer>"),
    e("order", "<integer>"),
    e("isolation", "auto | isolate"),
    e("visibility", "visible | hidden | collapse"),
    e("content-visibility", "visible | auto | hidden"),
    e("opacity", "<alpha>"),
    e(
        "overflow",
        "[ visible | hidden | clip | scroll | auto | overlay | -webkit-paged-x | \
         -webkit-paged-y ]{1,2}",
    ),
    e(
        "overflow-x",
        "visible | hidden | clip | scroll | auto | overlay",
    ),
    e(
        "overflow-y",
        "visible | hidden | clip | scroll | auto | overlay",
    ),
    e(
        "overflow-inline",
        "visible | hidden | clip | scroll | auto | overlay",
    ),
    e(
        "overflow-block",
        "visible | hidden | clip | scroll | auto | overlay",
    ),
    e("overflow-clip-margin", "<mask-box> || <length 0+>"),
    e("overflow-anchor", "auto | none"),
    e(
        "clip",
        "rect([ <length> | auto ]#{4}) | rect([ <length> | auto ]{4}) | auto",
    ),
    e("clip-path", "none | <url> | <shape> || <mask-box>"),
    e("box-sizing", "content-box | border-box"),
    e("box-decoration-break", "slice | clone"),
    e("-webkit-box-decoration-break", "slice | clone"),
    e("aspect-ratio", "auto || [ <number 0+> [ / <number 0+> ]? ]"),
    // ---- tamanhos
    e("width", "auto | <size>"),
    e("height", "auto | <size>"),
    e("inline-size", "auto | <size>"),
    e("block-size", "auto | <size>"),
    e("min-width", "auto | <size>"),
    e("min-height", "auto | <size>"),
    e("min-inline-size", "auto | <size>"),
    e("min-block-size", "auto | <size>"),
    e("max-width", "none | <size>"),
    e("max-height", "none | <size>"),
    e("max-inline-size", "none | <size>"),
    e("max-block-size", "none | <size>"),
    e(
        "contain-intrinsic-size",
        "[ auto? [ none | <length 0+> ] ]{1,2}",
    ),
    e("contain-intrinsic-width", "auto? [ none | <length 0+> ]"),
    e("contain-intrinsic-height", "auto? [ none | <length 0+> ]"),
    e(
        "contain-intrinsic-inline-size",
        "auto? [ none | <length 0+> ]",
    ),
    e(
        "contain-intrinsic-block-size",
        "auto? [ none | <length 0+> ]",
    ),
    e("margin", "<margin-size>{1,4}"),
    e("margin-top", "<margin-size>"),
    e("margin-right", "<margin-size>"),
    e("margin-bottom", "<margin-size>"),
    e("margin-left", "<margin-size>"),
    e("margin-inline-start", "<margin-size>"),
    e("margin-inline-end", "<margin-size>"),
    e("margin-block-start", "<margin-size>"),
    e("margin-block-end", "<margin-size>"),
    e("margin-inline", "<margin-size>{1,2}"),
    e("margin-block", "<margin-size>{1,2}"),
    e("padding", "<length-percentage 0+>{1,4}"),
    e("padding-top", "<length-percentage 0+>"),
    e("padding-right", "<length-percentage 0+>"),
    e("padding-bottom", "<length-percentage 0+>"),
    e("padding-left", "<length-percentage 0+>"),
    e("padding-inline-start", "<length-percentage 0+>"),
    e("padding-inline-end", "<length-percentage 0+>"),
    e("padding-block-start", "<length-percentage 0+>"),
    e("padding-block-end", "<length-percentage 0+>"),
    e("padding-inline", "<length-percentage 0+>{1,2}"),
    e("padding-block", "<length-percentage 0+>{1,2}"),
    e("zoom", "normal | reset | <number-percentage0>"),
    // ---- bordas
    e("border", "<side>"),
    e("border-top", "<side>"),
    e("border-right", "<side>"),
    e("border-bottom", "<side>"),
    e("border-left", "<side>"),
    e("border-inline", "<side>"),
    e("border-block", "<side>"),
    e("border-inline-start", "<side>"),
    e("border-inline-end", "<side>"),
    e("border-block-start", "<side>"),
    e("border-block-end", "<side>"),
    e("column-rule", "<side>"),
    e("border-width", "<line-width>{1,4}"),
    e("border-style", "<line-style>{1,4}"),
    e("border-color", "<color>{1,4}"),
    e("border-top-width", "<line-width>"),
    e("border-top-style", "<line-style>"),
    e("border-top-color", "<color>"),
    e("border-right-width", "<line-width>"),
    e("border-right-style", "<line-style>"),
    e("border-right-color", "<color>"),
    e("border-bottom-width", "<line-width>"),
    e("border-bottom-style", "<line-style>"),
    e("border-bottom-color", "<color>"),
    e("border-left-width", "<line-width>"),
    e("border-left-style", "<line-style>"),
    e("border-left-color", "<color>"),
    e("border-inline-start-width", "<line-width>"),
    e("border-inline-start-style", "<line-style>"),
    e("border-inline-start-color", "<color>"),
    e("border-inline-end-width", "<line-width>"),
    e("border-inline-end-style", "<line-style>"),
    e("border-inline-end-color", "<color>"),
    e("border-block-start-width", "<line-width>"),
    e("border-block-start-style", "<line-style>"),
    e("border-block-start-color", "<color>"),
    e("border-block-end-width", "<line-width>"),
    e("border-block-end-style", "<line-style>"),
    e("border-block-end-color", "<color>"),
    e("border-inline-width", "<line-width>{1,2}"),
    e("border-block-width", "<line-width>{1,2}"),
    e("border-inline-style", "<line-style>{1,2}"),
    e("border-block-style", "<line-style>{1,2}"),
    e("border-inline-color", "<color>{1,2}"),
    e("border-block-color", "<color>{1,2}"),
    e("column-rule-width", "<line-width>"),
    e("column-rule-style", "<line-style>"),
    e("column-rule-color", "<color>"),
    e(
        "border-radius",
        "<length-percentage 0+>{1,4} [ / <length-percentage 0+>{1,4} ]?",
    ),
    e("border-top-left-radius", "<radius>"),
    e("border-top-right-radius", "<radius>"),
    e("border-bottom-left-radius", "<radius>"),
    e("border-bottom-right-radius", "<radius>"),
    e("border-start-start-radius", "<radius>"),
    e("border-start-end-radius", "<radius>"),
    e("border-end-start-radius", "<radius>"),
    e("border-end-end-radius", "<radius>"),
    e(
        "border-image",
        "none | <image> || [ [ <number-percentage0>{1,4} && fill? ] [ / [ <length-percentage \
         0+> | <number 0+> | auto ]{1,4} | / [ <length-percentage 0+> | <number 0+> | auto \
         ]{0,4} / [ <length 0+> | <number 0+> ]{1,4} ]? ] || [ stretch | repeat | round | \
         space ]{1,2}",
    ),
    e("border-image-source", "none | <image>"),
    e("border-image-slice", "<number-percentage0>{1,4} && fill?"),
    e(
        "border-image-width",
        "[ <length-percentage 0+> | <number 0+> | auto ]{1,4}",
    ),
    e("border-image-outset", "[ <length 0+> | <number 0+> ]{1,4}"),
    e(
        "border-image-repeat",
        "[ stretch | repeat | round | space ]{1,2}",
    ),
    e("border-collapse", "collapse | separate"),
    e("border-spacing", "<length 0+>{1,2}"),
    e("empty-cells", "show | hide"),
    e(
        "caption-side",
        "top | bottom | block-start | block-end | inline-start | inline-end",
    ),
    e("table-layout", "auto | fixed"),
    e(
        "outline",
        "[ <line-width> | auto ] || [ <line-style> | auto ] || [ <color> | invert | \
         -webkit-focus-ring-color ]",
    ),
    e("outline-width", "<line-width>"),
    e("outline-style", "auto | <line-style>"),
    e(
        "outline-color",
        "<color> | invert | auto | -webkit-focus-ring-color",
    ),
    e("outline-offset", "<length>"),
    e("box-shadow", "none | <box-shadow-item>#"),
    // ---- fundo e máscara
    e("background", "[ <bg-layer> , ]* <bg-last>"),
    e("background-color", "<color>"),
    e("background-image", "[ none | <image> ]#"),
    e("background-position", "<bg-position>#"),
    e(
        "background-position-x",
        "[ <position-x> | [ left | right ] <length-percentage> ]#",
    ),
    e(
        "background-position-y",
        "[ <position-y> | [ top | bottom ] <length-percentage> ]#",
    ),
    e("background-size", "<bg-size>#"),
    e("background-repeat", "<repeat-style>#"),
    e("background-attachment", "<attachment>#"),
    e("background-clip", "<clip-box>#"),
    e("background-origin", "<box>#"),
    e(
        "background-blend-mode",
        "[ normal | multiply | screen | overlay | darken | lighten | color-dodge | color-burn \
         | hard-light | soft-light | difference | exclusion | hue | saturation | color | \
         luminosity ]#",
    ),
    e(
        "mix-blend-mode",
        "normal | multiply | screen | overlay | darken | lighten | color-dodge | color-burn | \
         hard-light | soft-light | difference | exclusion | hue | saturation | color | \
         luminosity | plus-lighter | plus-darker",
    ),
    e("mask", "<mask-layer>#"),
    e("mask-image", "[ none | <image> ]#"),
    e("mask-position", "<position>#"),
    e("mask-size", "<bg-size>#"),
    e("mask-repeat", "<repeat-style>#"),
    e("mask-origin", "<mask-box>#"),
    e("mask-clip", "[ <mask-box> | no-clip | text ]#"),
    e("mask-composite", "<composite>#"),
    e(
        "-webkit-mask-composite",
        "[ clear | copy | source-over | source-in | source-out | source-atop | \
         destination-over | destination-in | destination-out | destination-atop | xor | \
         plus-lighter | <composite> ]#",
    ),
    e("mask-mode", "<mask-mode-word>#"),
    e("mask-type", "luminance | alpha"),
    e("color", "<color>"),
    e("object-fit", "fill | none | contain | cover | scale-down"),
    e("object-position", "<position>"),
    e(
        "image-rendering",
        "auto | smooth | high-quality | crisp-edges | pixelated | optimizespeed | \
         optimizequality | -webkit-optimize-contrast",
    ),
    e(
        "image-orientation",
        "from-image | none | <angle> | [ <angle>? flip ]",
    ),
    // ---- efeitos
    e("filter", "none | <filter-list>"),
    e("backdrop-filter", "none | <filter-list>"),
    e("transform", "none | <transform-fn>+"),
    e(
        "transform-origin",
        "[ left | center | right | <length-percentage> ] [ top | center | bottom | \
         <length-percentage> ] <length>? | [ top | center | bottom ] && [ left | center | \
         right ] <length>? | left | center | right | top | bottom | <length-percentage>",
    ),
    e("perspective-origin", "<position>"),
    e("transform-style", "flat | preserve-3d"),
    e(
        "transform-box",
        "content-box | border-box | fill-box | stroke-box | view-box",
    ),
    e("perspective", "none | <length 0+>"),
    e("backface-visibility", "visible | hidden"),
    e(
        "translate",
        "none | <length-percentage> [ <length-percentage> <length>? ]?",
    ),
    e(
        "rotate",
        "none | <angle0> | [ x | y | z | <number>{3} ] && <angle0>",
    ),
    e("scale", "none | <number-percentage>{1,3}"),
    e("will-change", "auto | <name>#"),
    e(
        "contain",
        "none | strict | content | [ [ size | inline-size ] || layout || style || paint ]",
    ),
    e(
        "container",
        "<name>+ [ / [ normal | size | inline-size | scroll-state ]+ ]? | none [ / [ normal | \
         size | inline-size ] ]?",
    ),
    e("container-name", "none | <name>+"),
    e("container-type", "normal | size | inline-size"),
    // ---- texto
    e(
        "font",
        "[ [ normal | italic | oblique <angle>? ] || [ normal | small-caps ] || [ normal | \
         bold | bolder | lighter | <number 1+> ] || [ normal | ultra-condensed | \
         extra-condensed | condensed | semi-condensed | semi-expanded | expanded | \
         extra-expanded | ultra-expanded ] || normal ]? <font-size> [ / <line-height> ]? \
         <font-family> | caption | icon | menu | message-box | small-caption | status-bar | \
         -apple-system-body | -apple-system-headline | -apple-system-subheadline | \
         -apple-system-caption1 | -apple-system-caption2 | -apple-system-footnote | \
         -apple-system-short-body | -apple-system-short-headline | \
         -apple-system-short-subheadline | -apple-system-short-caption1 | \
         -apple-system-short-footnote | -apple-system-tall-body",
    ),
    e(
        "font-size",
        "<length-percentage 0+> | xx-small | x-small | small | medium | large | x-large | \
         xx-large | xxx-large | -webkit-xxx-large | smaller | larger",
    ),
    e(
        "font-weight",
        "normal | bold | bolder | lighter | <number 1+>",
    ),
    e("font-style", "normal | italic | oblique <angle>?"),
    e(
        "font-stretch",
        "normal | ultra-condensed | extra-condensed | condensed | semi-condensed | \
         semi-expanded | expanded | extra-expanded | ultra-expanded | <percentage 0+>",
    ),
    e(
        "font-width",
        "normal | ultra-condensed | extra-condensed | condensed | semi-condensed | \
         semi-expanded | expanded | extra-expanded | ultra-expanded | <percentage 0+>",
    ),
    e("font-family", "[ <string> | <family-word>+ ]#"),
    e(
        "font-variant",
        "normal | none | [ [ common-ligatures | no-common-ligatures ] || [ \
         discretionary-ligatures | no-discretionary-ligatures ] || [ historical-ligatures | \
         no-historical-ligatures ] || [ contextual | no-contextual ] || [ small-caps | \
         all-small-caps | petite-caps | all-petite-caps | unicase | titling-caps ] || [ \
         lining-nums | oldstyle-nums ] || [ proportional-nums | tabular-nums ] || [ \
         diagonal-fractions | stacked-fractions ] || ordinal || slashed-zero || [ sub | super \
         ] || [ text | emoji | unicode ] || [ jis78 | jis83 | jis90 | jis04 | simplified | \
         traditional ] || [ full-width | proportional-width ] || ruby || historical-forms ]",
    ),
    e(
        "font-variant-ligatures",
        "normal | none | [ [ common-ligatures | no-common-ligatures ] || [ \
         discretionary-ligatures | no-discretionary-ligatures ] || [ historical-ligatures | \
         no-historical-ligatures ] || [ contextual | no-contextual ] ]",
    ),
    e(
        "font-variant-caps",
        "normal | small-caps | all-small-caps | petite-caps | all-petite-caps | unicase | \
         titling-caps",
    ),
    e(
        "font-variant-numeric",
        "normal | [ [ lining-nums | oldstyle-nums ] || [ proportional-nums | tabular-nums ] \
         || [ diagonal-fractions | stacked-fractions ] || ordinal || slashed-zero ]",
    ),
    e(
        "font-variant-east-asian",
        "normal | [ [ jis78 | jis83 | jis90 | jis04 | simplified | traditional ] || [ \
         full-width | proportional-width ] || ruby ]",
    ),
    e("font-variant-position", "normal | sub | super"),
    e("font-variant-emoji", "normal | text | emoji | unicode"),
    e("font-variant-alternates", "normal | historical-forms"),
    e(
        "font-feature-settings",
        "normal | [ <string> [ <integer 0+> | on | off ]? ]#",
    ),
    e("font-variation-settings", "normal | [ <string> <number> ]#"),
    e("font-kerning", "auto | normal | none"),
    e("font-optical-sizing", "auto | none"),
    e(
        "font-synthesis",
        "none | [ weight || style || small-caps || position ]",
    ),
    e("font-synthesis-weight", "auto | none"),
    e("font-synthesis-style", "auto | none"),
    e("font-synthesis-small-caps", "auto | none"),
    e(
        "font-size-adjust",
        "none | [ ex-height | cap-height | ch-width | ic-width | ic-height ]? [ from-font | \
         <number 0+> ]",
    ),
    e(
        "line-height",
        "normal | <number 0+> | <length-percentage 0+>",
    ),
    e("letter-spacing", "normal | <length-percentage>"),
    e("word-spacing", "normal | <length-percentage>"),
    e(
        "text-align",
        "left | right | center | justify | start | end | match-parent | -webkit-left | \
         -webkit-right | -webkit-center | -webkit-auto | -webkit-match-parent | -moz-center",
    ),
    e(
        "text-align-last",
        "auto | left | right | center | justify | start | end | match-parent",
    ),
    e("text-justify", "auto | none | inter-word | inter-character"),
    e(
        "text-indent",
        "<length-percentage> && hanging? && each-line?",
    ),
    e(
        "text-transform",
        "none | [ capitalize | uppercase | lowercase ] || full-width || full-size-kana | \
         math-auto",
    ),
    e("text-overflow", "[ clip | ellipsis | <string> ]{1,2}"),
    e(
        "text-decoration",
        "[ none | [ underline || overline || line-through || blink ] | spelling-error | \
         grammar-error ] || [ solid | double | dotted | dashed | wavy ] || <color> || [ auto \
         | from-font | <length-percentage> ]",
    ),
    e(
        "-webkit-text-decoration",
        "[ none | [ underline || overline || line-through || blink ] | spelling-error | \
         grammar-error ] || [ solid | double | dotted | dashed | wavy ] || <color> || [ auto \
         | from-font | <length-percentage> ]",
    ),
    e(
        "text-decoration-line",
        "none | [ underline || overline || line-through || blink ] | spelling-error | \
         grammar-error",
    ),
    e(
        "-webkit-text-decoration-line",
        "none | [ underline || overline || line-through || blink ] | spelling-error | \
         grammar-error",
    ),
    e(
        "text-decoration-style",
        "solid | double | dotted | dashed | wavy",
    ),
    e(
        "-webkit-text-decoration-style",
        "solid | double | dotted | dashed | wavy",
    ),
    e("text-decoration-color", "<color>"),
    e("-webkit-text-decoration-color", "<color>"),
    e(
        "text-decoration-thickness",
        "auto | from-font | <length-percentage>",
    ),
    e("text-decoration-skip-ink", "auto | none | all"),
    e("-webkit-text-decoration-skip-ink", "auto | none | all"),
    e("text-underline-offset", "auto | <length-percentage>"),
    e(
        "text-underline-position",
        "auto | from-font | [ under || [ left | right ] ]",
    ),
    e("text-shadow", "none | <shadow>#"),
    e(
        "text-rendering",
        "auto | optimizespeed | optimizelegibility | geometricprecision",
    ),
    e("text-size-adjust", "none | auto | <percentage 0+>"),
    e(
        "text-wrap",
        "[ wrap | nowrap ] || [ auto | balance | stable | pretty ]",
    ),
    e("text-wrap-mode", "wrap | nowrap"),
    e("text-wrap-style", "auto | balance | stable | pretty"),
    e(
        "white-space",
        "normal | pre | nowrap | pre-wrap | pre-line | break-spaces | [ collapse | preserve | \
         preserve-breaks | preserve-spaces | break-spaces ] || [ wrap | nowrap ]",
    ),
    e(
        "white-space-collapse",
        "collapse | preserve | preserve-breaks | preserve-spaces | break-spaces",
    ),
    e(
        "word-break",
        "normal | break-all | keep-all | break-word | auto-phrase",
    ),
    e("overflow-wrap", "normal | break-word | anywhere"),
    e(
        "line-break",
        "auto | loose | normal | strict | anywhere | after-white-space",
    ),
    e(
        "-webkit-line-break",
        "auto | loose | normal | strict | anywhere | after-white-space",
    ),
    e("hyphens", "none | manual | auto"),
    e("hyphenate-character", "auto | <string>"),
    e("tab-size", "<number 0+> | <length 0+>"),
    e(
        "vertical-align",
        "baseline | sub | super | text-top | text-bottom | middle | top | bottom | \
         -webkit-baseline-middle | <length-percentage>",
    ),
    e("direction", "ltr | rtl"),
    e(
        "unicode-bidi",
        "normal | embed | isolate | bidi-override | isolate-override | plaintext | \
         -webkit-isolate",
    ),
    e("orphans", "<integer 1+>"),
    e("widows", "<integer 1+>"),
    e("-webkit-line-clamp", "none | <integer 1+>"),
    e("line-clamp", "none | <integer 1+>"),
    e("quotes", "auto | none | [ <string> <string> ]+"),
    e(
        "content",
        "normal | none | [ <string> | <url> | <image> | open-quote | close-quote | \
         no-open-quote | no-close-quote | counter(<name> [ , <name> ]?) | counters(<name> , \
         <string> [ , <name> ]?) | attr(<any>+) ]+ [ / [ <string> | counter(<name> [ , <name> \
         ]?) | counters(<name> , <string> [ , <name> ]?) | attr(<any>+) ]+ ]?",
    ),
    e(
        "counter-reset",
        "none | [ <name> <integer>? | reversed(<name>) <integer>? ]+",
    ),
    e("counter-increment", "none | [ <name> <integer>? ]+"),
    e("counter-set", "none | [ <name> <integer>? ]+"),
    e(
        "list-style",
        "[ inside | outside ] || [ none | <image> ] || [ <string> | <name> ]",
    ),
    e("list-style-type", "none | <string> | <name>"),
    e("list-style-position", "inside | outside"),
    e("list-style-image", "none | <image>"),
    e(
        "-webkit-font-smoothing",
        "auto | none | antialiased | subpixel-antialiased",
    ),
    e("-webkit-text-fill-color", "<color>"),
    e("-webkit-text-stroke-color", "<color>"),
    e("-webkit-text-stroke", "<line-width> || <color>"),
    e("-webkit-text-stroke-width", "<line-width>"),
    e("-webkit-text-security", "none | disc | circle | square"),
    // ---- flex, grade e colunas
    e(
        "flex",
        "none | auto | initial | [ <number 0+> <number 0+>? ] || [ content | auto | <size> ]",
    ),
    e("flex-grow", "<number 0+>"),
    e("flex-shrink", "<number 0+>"),
    e("flex-basis", "content | auto | <size>"),
    e(
        "flex-direction",
        "row | row-reverse | column | column-reverse",
    ),
    e("flex-wrap", "nowrap | wrap | wrap-reverse"),
    e(
        "flex-flow",
        "[ row | row-reverse | column | column-reverse ] || [ nowrap | wrap | wrap-reverse ]",
    ),
    e("align-content", "<align-content-value>"),
    e("justify-content", "<justify-content-value>"),
    e(
        "place-content",
        "<align-content-value> [ <justify-content-value> | <baseline-position> ]?",
    ),
    e("align-items", "<align-items-value>"),
    e("align-self", "auto | <align-items-value>"),
    e("justify-items", "<justify-items-value>"),
    e("justify-self", "auto | <justify-items-value>"),
    e("place-items", "<align-items-value> <justify-items-value>?"),
    e(
        "place-self",
        "[ auto | <align-items-value> ] [ auto | <justify-items-value> ]?",
    ),
    e("gap", "[ normal | <length-percentage 0+> ]{1,2}"),
    e("row-gap", "normal | <length-percentage 0+>"),
    e("column-gap", "normal | <length-percentage 0+>"),
    e(
        "grid-template-columns",
        "none | <track-list> | <subgrid-list>",
    ),
    e("grid-template-rows", "none | <track-list> | <subgrid-list>"),
    e("grid-template-areas", "none | <string>+"),
    // A forma com `auto-flow` fica de fora.
    e("grid", "<grid-template>"),
    e(
        "grid-template",
        "none | [ <track-list> | <subgrid-list> | none ] / [ <track-list> | <subgrid-list> | \
         none ] | [ <line-names>? <string> <track-size>? <line-names>? ]+ [ / <track-list> ]?",
    ),
    e("grid-auto-columns", "<track-size>+"),
    e("grid-auto-rows", "<track-size>+"),
    e("grid-auto-flow", "[ row | column ] || dense"),
    e("grid-column", "<grid-line> [ / <grid-line> ]?"),
    e("grid-row", "<grid-line> [ / <grid-line> ]?"),
    e("grid-column-start", "<grid-line>"),
    e("grid-column-end", "<grid-line>"),
    e("grid-row-start", "<grid-line>"),
    e("grid-row-end", "<grid-line>"),
    e("grid-area", "<grid-line> [ / <grid-line> ]{0,3}"),
    e(
        "columns",
        "[ auto | <length 0+> ] || [ auto | <integer 1+> ]",
    ),
    e("column-count", "auto | <integer 1+>"),
    e("column-width", "auto | <length 0+>"),
    e("column-fill", "auto | balance | balance-all"),
    e("column-span", "none | all"),
    e(
        "-webkit-box-orient",
        "horizontal | vertical | inline-axis | block-axis",
    ),
    e("-webkit-box-direction", "normal | reverse"),
    e(
        "-webkit-box-align",
        "stretch | start | end | center | baseline",
    ),
    e("-webkit-box-pack", "start | end | center | justify"),
    e("-webkit-box-flex", "<number 0+>"),
    e("-webkit-box-ordinal-group", "<integer 1+>"),
    e("-webkit-box-flex-group", "<integer 1+>"),
    e("-webkit-box-lines", "single | multiple"),
    // ---- animação
    e("animation", "<animation-item>#"),
    e("animation-name", "[ none | <name> | <string> ]#"),
    e("animation-duration", "[ auto | <time 0+> ]#"),
    e("animation-delay", "<time>#"),
    e("animation-timing-function", "<easing>#"),
    e("transition-timing-function", "<easing>#"),
    e("animation-iteration-count", "<iterations>#"),
    e("animation-direction", "<play-direction>#"),
    e("animation-fill-mode", "<fill-mode>#"),
    e("animation-play-state", "<play-state>#"),
    e("transition", "<transition-item>#"),
    e("transition-property", "none | <name>#"),
    e("transition-duration", "<time 0+>#"),
    e("transition-delay", "<time>#"),
    e("transition-behavior", "[ normal | allow-discrete ]#"),
    // ---- impressão
    e(
        "break-before",
        "auto | avoid | avoid-page | avoid-column | avoid-region | page | always | all | left \
         | right | recto | verso | column | region",
    ),
    e(
        "break-after",
        "auto | avoid | avoid-page | avoid-column | avoid-region | page | always | all | left \
         | right | recto | verso | column | region",
    ),
    e(
        "page-break-before",
        "auto | avoid | avoid-page | avoid-column | avoid-region | page | always | all | left \
         | right | recto | verso | column | region",
    ),
    e(
        "page-break-after",
        "auto | avoid | avoid-page | avoid-column | avoid-region | page | always | all | left \
         | right | recto | verso | column | region",
    ),
    e(
        "break-inside",
        "auto | avoid | avoid-page | avoid-column | avoid-region",
    ),
    e(
        "page-break-inside",
        "auto | avoid | avoid-page | avoid-column | avoid-region",
    ),
    e("page", "auto | <name>"),
    e("print-color-adjust", "economy | exact"),
    e("color-adjust", "economy | exact"),
    e("forced-color-adjust", "auto | none | preserve-parent-color"),
    // ---- rolagem
    e("scroll-behavior", "auto | smooth"),
    e(
        "scroll-snap-type",
        "none | [ x | y | block | inline | both ] [ mandatory | proximity ]?",
    ),
    e("scroll-snap-align", "[ none | start | end | center ]{1,2}"),
    e("scroll-snap-stop", "normal | always"),
    e("scroll-margin", "<length>{1,4}"),
    e("scroll-margin-top", "<length>"),
    e("scroll-margin-right", "<length>"),
    e("scroll-margin-bottom", "<length>"),
    e("scroll-margin-left", "<length>"),
    e("scroll-margin-inline-start", "<length>"),
    e("scroll-margin-inline-end", "<length>"),
    e("scroll-margin-block-start", "<length>"),
    e("scroll-margin-block-end", "<length>"),
    e("scroll-margin-inline", "<length>{1,2}"),
    e("scroll-margin-block", "<length>{1,2}"),
    e("scroll-padding", "[ auto | <length-percentage 0+> ]{1,4}"),
    e("scroll-padding-top", "auto | <length-percentage 0+>"),
    e("scroll-padding-right", "auto | <length-percentage 0+>"),
    e("scroll-padding-bottom", "auto | <length-percentage 0+>"),
    e("scroll-padding-left", "auto | <length-percentage 0+>"),
    e(
        "scroll-padding-inline-start",
        "auto | <length-percentage 0+>",
    ),
    e("scroll-padding-inline-end", "auto | <length-percentage 0+>"),
    e(
        "scroll-padding-block-start",
        "auto | <length-percentage 0+>",
    ),
    e("scroll-padding-block-end", "auto | <length-percentage 0+>"),
    e(
        "scroll-padding-inline",
        "[ auto | <length-percentage 0+> ]{1,2}",
    ),
    e(
        "scroll-padding-block",
        "[ auto | <length-percentage 0+> ]{1,2}",
    ),
    e("overscroll-behavior", "[ contain | none | auto ]{1,2}"),
    e("overscroll-behavior-x", "contain | none | auto"),
    e("overscroll-behavior-y", "contain | none | auto"),
    e("overscroll-behavior-inline", "contain | none | auto"),
    e("overscroll-behavior-block", "contain | none | auto"),
    e("scrollbar-width", "auto | thin | none"),
    e("scrollbar-color", "auto | <color>{2}"),
    e("scrollbar-gutter", "auto | stable && both-edges?"),
    // ---- interação
    e(
        "cursor",
        "[ <url> [ <number>{2} ]? , ]* [ auto | default | none | context-menu | help | \
         pointer | progress | wait | cell | crosshair | text | vertical-text | alias | copy | \
         move | no-drop | not-allowed | grab | grabbing | -webkit-grab | -webkit-grabbing | \
         e-resize | n-resize | ne-resize | nw-resize | s-resize | se-resize | sw-resize | \
         w-resize | ew-resize | ns-resize | nesw-resize | nwse-resize | col-resize | \
         row-resize | all-scroll | zoom-in | zoom-out | -webkit-zoom-in | -webkit-zoom-out ]",
    ),
    e(
        "pointer-events",
        "auto | none | visiblepainted | visiblefill | visiblestroke | visible | painted | \
         fill | stroke | bounding-box | all",
    ),
    e("user-select", "auto | none | text | all | contain"),
    e("-webkit-user-drag", "auto | none | element"),
    e(
        "-webkit-user-modify",
        "read-only | read-write | read-write-plaintext-only",
    ),
    e("-webkit-tap-highlight-color", "<color>"),
    e("-webkit-app-region", "drag | no-drag | none"),
    e("app-region", "drag | no-drag | none"),
    e(
        "touch-action",
        "auto | none | manipulation | [ pan-x | pan-left | pan-right ] || [ pan-y | pan-up | \
         pan-down ] || pinch-zoom",
    ),
    e(
        "resize",
        "none | both | horizontal | vertical | block | inline",
    ),
    e("caret-color", "auto | <color>"),
    e("accent-color", "auto | <color>"),
    e(
        "color-scheme",
        "normal | [ light | dark | <name> ]+ && only?",
    ),
    e("appearance", "none | auto | <name>"),
    // ---- SVG
    e(
        "fill",
        "none | <color> | <url> [ none | <color> ]? | context-fill | context-stroke",
    ),
    e(
        "stroke",
        "none | <color> | <url> [ none | <color> ]? | context-fill | context-stroke",
    ),
    e("fill-opacity", "<alpha>"),
    e("stroke-opacity", "<alpha>"),
    e("stop-opacity", "<alpha>"),
    e("flood-opacity", "<alpha>"),
    e("fill-rule", "<fill-rule-word>"),
    e("clip-rule", "<fill-rule-word>"),
    e("stroke-width", "<length-percentage> | <number>"),
    e("stroke-dashoffset", "<length-percentage> | <number>"),
    e(
        "stroke-dasharray",
        "none | [ <length-percentage 0+> | <number 0+> ]+ | [ [ <length-percentage 0+> | \
         <number 0+> ]+ ]#",
    ),
    e("stroke-linecap", "butt | round | square"),
    e(
        "stroke-linejoin",
        "miter | miter-clip | round | bevel | arcs",
    ),
    e("stroke-miterlimit", "<number 0+>"),
    e("stop-color", "<color>"),
    e("flood-color", "<color>"),
    e("lighting-color", "<color>"),
    e("cx", "<length-percentage> | <number>"),
    e("cy", "<length-percentage> | <number>"),
    e("x", "<length-percentage> | <number>"),
    e("y", "<length-percentage> | <number>"),
    e("r", "<length-percentage 0+> | <number 0+>"),
    e("rx", "auto | <length-percentage 0+> | <number 0+>"),
    e("ry", "auto | <length-percentage 0+> | <number 0+>"),
    e("d", "none | path(<string>)"),
    e("paint-order", "normal | [ fill || stroke || markers ]"),
    e("vector-effect", "none | non-scaling-stroke"),
    e(
        "shape-rendering",
        "auto | optimizespeed | crispedges | geometricprecision",
    ),
    e("color-interpolation", "auto | srgb | linearrgb"),
    e("color-interpolation-filters", "auto | srgb | linearrgb"),
    e("text-anchor", "start | middle | end"),
    e(
        "dominant-baseline",
        "auto | baseline | text-bottom | text-top | alphabetic | ideographic | middle | \
         central | mathematical | hanging | before-edge | after-edge | text-before-edge | \
         text-after-edge | use-script | no-change | reset-size",
    ),
    e(
        "alignment-baseline",
        "auto | baseline | text-bottom | text-top | alphabetic | ideographic | middle | \
         central | mathematical | hanging | before-edge | after-edge | text-before-edge | \
         text-after-edge | use-script | no-change | reset-size",
    ),
    e(
        "baseline-shift",
        "baseline | sub | super | <length-percentage>",
    ),
    e("marker", "none | <url>"),
    e("marker-start", "none | <url>"),
    e("marker-mid", "none | <url>"),
    e("marker-end", "none | <url>"),
    // Só o que o Rush faz: quem lê o estilo calculado espera achar o nome.
    e("writing-mode", "horizontal-tb"),
    e("shape-outside", "none"),
    // Da folha do navegador: o controle com o desenho nativo.
    e("-rush-native-border", "<integer>"),
];
