//! Atributos refletidos: propriedades do elemento que só leem e escrevem um
//! atributo, com a conversão que o HTML dá a cada tipo. Os que têm regra
//! própria (`spellcheck`, `popoverTargetElement`, listas de tokens...) ficam
//! em `attrs.js`.

use super::*;
use Kind::*;

/// Palavras aceitas por um atributo enumerado e o valor que cada uma lê.
type Keywords = &'static [(&'static str, &'static str)];

#[derive(Clone, Copy)]
enum Kind {
    Text,
    /// URL resolvida contra o documento.
    Url,
    /// Como `Url`; ausente ou vazia, a URL do documento.
    DocUrl,
    /// Presença do atributo.
    Bool,
    /// Inteiro com sinal (ausente ou inválido: o padrão).
    Long(i32),
    /// Inteiro que não aceita negativo.
    Natural(i32),
    /// Palavras, valor na falta do atributo (`None`: `null`) e valor de
    /// palavra desconhecida.
    Enum(Keywords, Option<&'static str>, &'static str),
}

type Entry = (&'static str, &'static str, Kind);

#[rustfmt::skip]
const REFERRER: Keywords = &[("", ""), ("no-referrer", "no-referrer"), ("no-referrer-when-downgrade", "no-referrer-when-downgrade"), ("same-origin", "same-origin"), ("origin", "origin"), ("strict-origin", "strict-origin"), ("origin-when-cross-origin", "origin-when-cross-origin"), ("strict-origin-when-cross-origin", "strict-origin-when-cross-origin"), ("unsafe-url", "unsafe-url")];
#[rustfmt::skip]
const ENCTYPES: Keywords = &[("application/x-www-form-urlencoded", "application/x-www-form-urlencoded"), ("multipart/form-data", "multipart/form-data"), ("text/plain", "text/plain")];
#[rustfmt::skip]
const PRIORITY: Keywords = &[("high", "high"), ("low", "low"), ("auto", "auto")];
#[rustfmt::skip]
const CORS: Keywords = &[("anonymous", "anonymous"), ("use-credentials", "use-credentials")];
#[rustfmt::skip]
const LOADING: Keywords = &[("lazy", "lazy"), ("eager", "eager"), ("auto", "auto")];
#[rustfmt::skip]
const METHODS: Keywords = &[("get", "get"), ("post", "post"), ("dialog", "dialog")];
#[rustfmt::skip]
const POPOVER_ACTION: Keywords = &[("toggle", "toggle"), ("show", "show"), ("hide", "hide")];

/// Interface, propriedades, atributo e tipo.
#[rustfmt::skip]
const REFLECT: &[(&str, &[Entry])] = &[
    (
        "Element",
        &[
            ("slot", "slot", Text),
        ],
    ),
    (
        "HTMLElement",
        &[
            ("title", "title", Text),
            ("lang", "lang", Text),
            ("dir", "dir", Enum(&[("ltr", "ltr"), ("rtl", "rtl"), ("auto", "auto")], Some(""), "")),
            ("hidden", "hidden", Bool),
            ("accessKey", "accesskey", Text),
            ("autofocus", "autofocus", Bool),
            ("inert", "inert", Bool),
            ("nonce", "nonce", Text),
            ("inputMode", "inputmode", Enum(&[("none", "none"), ("text", "text"), ("tel", "tel"), ("url", "url"), ("email", "email"), ("numeric", "numeric"), ("decimal", "decimal"), ("search", "search")], Some(""), "")),
            ("enterKeyHint", "enterkeyhint", Enum(&[("enter", "enter"), ("done", "done"), ("go", "go"), ("next", "next"), ("previous", "previous"), ("search", "search"), ("send", "send")], Some(""), "")),
            ("popover", "popover", Enum(&[("", "auto"), ("auto", "auto"), ("hint", "hint"), ("manual", "manual")], None, "manual")),
            ("autocapitalize", "autocapitalize", Enum(&[("", ""), ("off", "none"), ("none", "none"), ("on", "sentences"), ("sentences", "sentences"), ("words", "words"), ("characters", "characters")], Some(""), "sentences")),
        ],
    ),
    (
        "SVGElement",
        &[
            ("nonce", "nonce", Text),
        ],
    ),
    (
        "HTMLAnchorElement",
        &[
            ("href", "href", Url),
            ("target", "target", Text),
            ("download", "download", Text),
            ("rel", "rel", Text),
            ("hreflang", "hreflang", Text),
            ("type", "type", Text),
            ("referrerPolicy", "referrerpolicy", Enum(REFERRER, Some(""), "")),
            ("charset", "charset", Text),
            ("coords", "coords", Text),
            ("name", "name", Text),
            ("ping", "ping", Text),
            ("rev", "rev", Text),
            ("shape", "shape", Text),
        ],
    ),
    (
        "HTMLAreaElement",
        &[
            ("href", "href", Url),
            ("alt", "alt", Text),
            ("target", "target", Text),
            ("coords", "coords", Text),
            ("download", "download", Text),
            ("noHref", "nohref", Bool),
            ("ping", "ping", Text),
            ("rel", "rel", Text),
            ("shape", "shape", Text),
            ("referrerPolicy", "referrerpolicy", Enum(REFERRER, Some(""), "")),
        ],
    ),
    (
        "HTMLImageElement",
        &[
            ("src", "src", Url),
            ("alt", "alt", Text),
            ("srcset", "srcset", Text),
            ("sizes", "sizes", Text),
            ("crossOrigin", "crossorigin", Enum(CORS, None, "anonymous")),
            ("useMap", "usemap", Text),
            ("isMap", "ismap", Bool),
            ("name", "name", Text),
            ("lowsrc", "lowsrc", Url),
            ("align", "align", Text),
            ("hspace", "hspace", Natural(0)),
            ("vspace", "vspace", Natural(0)),
            ("longDesc", "longdesc", Url),
            ("border", "border", Text),
            ("loading", "loading", Enum(LOADING, Some("auto"), "auto")),
            ("decoding", "decoding", Enum(&[("sync", "sync"), ("async", "async"), ("auto", "auto")], Some("auto"), "auto")),
            ("referrerPolicy", "referrerpolicy", Enum(REFERRER, Some(""), "")),
            ("fetchPriority", "fetchpriority", Enum(PRIORITY, Some("auto"), "auto")),
            ("height", "height", Natural(0)),
            ("width", "width", Natural(0)),
        ],
    ),
    (
        "HTMLInputElement",
        &[
            ("accept", "accept", Text),
            ("alt", "alt", Text),
            ("autocomplete", "autocomplete", Text),
            ("defaultChecked", "checked", Bool),
            ("disabled", "disabled", Bool),
            ("max", "max", Text),
            ("maxLength", "maxlength", Natural(-1)),
            ("min", "min", Text),
            ("minLength", "minlength", Natural(-1)),
            ("multiple", "multiple", Bool),
            ("name", "name", Text),
            ("pattern", "pattern", Text),
            ("placeholder", "placeholder", Text),
            ("readOnly", "readonly", Bool),
            ("required", "required", Bool),
            ("size", "size", Natural(20)),
            ("src", "src", Url),
            ("step", "step", Text),
            ("formAction", "formaction", DocUrl),
            ("align", "align", Text),
            ("dirName", "dirname", Text),
            ("formNoValidate", "formnovalidate", Bool),
            ("formTarget", "formtarget", Text),
            ("height", "height", Natural(0)),
            ("useMap", "usemap", Text),
            ("webkitdirectory", "webkitdirectory", Bool),
            ("width", "width", Natural(0)),
            ("formEnctype", "formenctype", Enum(ENCTYPES, Some(""), "application/x-www-form-urlencoded")),
            ("formMethod", "formmethod", Enum(METHODS, Some(""), "get")),
            ("popoverTargetAction", "popovertargetaction", Enum(POPOVER_ACTION, Some("toggle"), "toggle")),
        ],
    ),
    (
        "HTMLButtonElement",
        &[
            ("disabled", "disabled", Bool),
            ("name", "name", Text),
            ("value", "value", Text),
            ("formAction", "formaction", DocUrl),
            ("formNoValidate", "formnovalidate", Bool),
            ("formTarget", "formtarget", Text),
            ("formEnctype", "formenctype", Enum(ENCTYPES, Some(""), "application/x-www-form-urlencoded")),
            ("formMethod", "formmethod", Enum(METHODS, Some(""), "get")),
            ("popoverTargetAction", "popovertargetaction", Enum(POPOVER_ACTION, Some("toggle"), "toggle")),
        ],
    ),
    (
        "HTMLTextAreaElement",
        &[
            ("name", "name", Text),
            ("placeholder", "placeholder", Text),
            ("rows", "rows", Natural(2)),
            ("cols", "cols", Natural(20)),
            ("disabled", "disabled", Bool),
            ("readOnly", "readonly", Bool),
            ("required", "required", Bool),
            ("maxLength", "maxlength", Natural(-1)),
            ("autocomplete", "autocomplete", Text),
            ("wrap", "wrap", Text),
            ("dirName", "dirname", Text),
            ("minLength", "minlength", Natural(-1)),
        ],
    ),
    (
        "HTMLSelectElement",
        &[
            ("name", "name", Text),
            ("disabled", "disabled", Bool),
            ("multiple", "multiple", Bool),
            ("required", "required", Bool),
            ("size", "size", Natural(0)),
        ],
    ),
    (
        "HTMLSlotElement",
        &[
            ("name", "name", Text),
        ],
    ),
    (
        "HTMLOptionElement",
        &[
            ("disabled", "disabled", Bool),
            ("defaultSelected", "selected", Bool),
            ("label", "label", Text),
        ],
    ),
    (
        "HTMLOptGroupElement",
        &[
            ("disabled", "disabled", Bool),
            ("label", "label", Text),
        ],
    ),
    (
        "HTMLFormElement",
        &[
            ("action", "action", DocUrl),
            ("method", "method", Enum(METHODS, Some("get"), "get")),
            ("enctype", "enctype", Enum(ENCTYPES, Some("application/x-www-form-urlencoded"), "application/x-www-form-urlencoded")),
            ("target", "target", Text),
            ("name", "name", Text),
            ("noValidate", "novalidate", Bool),
            ("autocomplete", "autocomplete", Enum(&[("on", "on"), ("off", "off")], Some("on"), "on")),
            ("acceptCharset", "accept-charset", Text),
            ("rel", "rel", Text),
            ("encoding", "enctype", Enum(ENCTYPES, Some("application/x-www-form-urlencoded"), "application/x-www-form-urlencoded")),
        ],
    ),
    (
        "HTMLLabelElement",
        &[
            ("htmlFor", "for", Text),
        ],
    ),
    (
        "HTMLOutputElement",
        &[
            ("name", "name", Text),
        ],
    ),
    (
        "HTMLLinkElement",
        &[
            ("href", "href", Url),
            ("rel", "rel", Text),
            ("media", "media", Text),
            ("type", "type", Text),
            ("as", "as", Enum(&[("audio", "audio"), ("document", "document"), ("embed", "embed"), ("fetch", "fetch"), ("font", "font"), ("image", "image"), ("json", "json"), ("manifest", "manifest"), ("object", "object"), ("report", "report"), ("script", "script"), ("sharedworker", "sharedworker"), ("style", "style"), ("track", "track"), ("video", "video"), ("worker", "worker"), ("xslt", "xslt")], Some(""), "")),
            ("crossOrigin", "crossorigin", Enum(CORS, None, "anonymous")),
            ("integrity", "integrity", Text),
            ("hreflang", "hreflang", Text),
            ("disabled", "disabled", Bool),
            ("fetchPriority", "fetchpriority", Enum(PRIORITY, Some("auto"), "auto")),
            ("imageSrcset", "imagesrcset", Text),
            ("imageSizes", "imagesizes", Text),
            ("charset", "charset", Text),
            ("rev", "rev", Text),
            ("target", "target", Text),
            ("referrerPolicy", "referrerpolicy", Enum(REFERRER, Some(""), "")),
        ],
    ),
    (
        "HTMLScriptElement",
        &[
            ("src", "src", Url),
            ("type", "type", Text),
            ("defer", "defer", Bool),
            ("noModule", "nomodule", Bool),
            ("crossOrigin", "crossorigin", Enum(CORS, None, "anonymous")),
            ("integrity", "integrity", Text),
            ("charset", "charset", Text),
            ("referrerPolicy", "referrerpolicy", Enum(REFERRER, Some(""), "")),
            ("fetchPriority", "fetchpriority", Enum(PRIORITY, Some("auto"), "auto")),
            ("event", "event", Text),
            ("htmlFor", "for", Text),
        ],
    ),
    (
        "HTMLStyleElement",
        &[
            ("media", "media", Text),
            ("type", "type", Text),
        ],
    ),
    (
        "HTMLMetaElement",
        &[
            ("name", "name", Text),
            ("content", "content", Text),
            ("httpEquiv", "http-equiv", Text),
            ("charset", "charset", Text),
            ("media", "media", Text),
            ("scheme", "scheme", Text),
        ],
    ),
    (
        "HTMLIFrameElement",
        &[
            ("src", "src", Url),
            ("name", "name", Text),
            ("width", "width", Text),
            ("height", "height", Text),
            ("allow", "allow", Text),
            ("allowFullscreen", "allowfullscreen", Bool),
            ("loading", "loading", Enum(LOADING, Some("auto"), "auto")),
            ("srcdoc", "srcdoc", Text),
            ("referrerPolicy", "referrerpolicy", Enum(REFERRER, Some(""), "")),
            ("align", "align", Text),
            ("frameBorder", "frameborder", Text),
            ("longDesc", "longdesc", Url),
            ("marginHeight", "marginheight", Text),
            ("marginWidth", "marginwidth", Text),
        ],
    ),
    (
        "HTMLMediaElement",
        &[
            ("src", "src", Url),
            ("autoplay", "autoplay", Bool),
            ("controls", "controls", Bool),
            ("loop", "loop", Bool),
            ("defaultMuted", "muted", Bool),
            ("preload", "preload", Enum(&[("", "auto"), ("none", "none"), ("metadata", "metadata"), ("auto", "auto")], Some("metadata"), "metadata")),
            ("crossOrigin", "crossorigin", Enum(CORS, None, "anonymous")),
            ("disableRemotePlayback", "disableremoteplayback", Bool),
        ],
    ),
    (
        "HTMLVideoElement",
        &[
            ("poster", "poster", Url),
            ("playsInline", "playsinline", Bool),
            ("width", "width", Natural(0)),
            ("height", "height", Natural(0)),
            ("disablePictureInPicture", "disablepictureinpicture", Bool),
        ],
    ),
    (
        "HTMLSourceElement",
        &[
            ("src", "src", Url),
            ("srcset", "srcset", Text),
            ("sizes", "sizes", Text),
            ("media", "media", Text),
            ("type", "type", Text),
            ("height", "height", Natural(0)),
            ("width", "width", Natural(0)),
        ],
    ),
    (
        "HTMLTableCellElement",
        &[
            ("colSpan", "colspan", Natural(1)),
            ("rowSpan", "rowspan", Natural(1)),
            ("headers", "headers", Text),
            ("scope", "scope", Enum(&[("row", "row"), ("col", "col"), ("rowgroup", "rowgroup"), ("colgroup", "colgroup")], Some(""), "")),
            ("abbr", "abbr", Text),
            ("align", "align", Text),
            ("axis", "axis", Text),
            ("bgColor", "bgcolor", Text),
            ("ch", "char", Text),
            ("chOff", "charoff", Text),
            ("height", "height", Text),
            ("noWrap", "nowrap", Bool),
            ("vAlign", "valign", Text),
            ("width", "width", Text),
        ],
    ),
    (
        "HTMLOListElement",
        &[
            ("start", "start", Long(1)),
            ("reversed", "reversed", Bool),
            ("type", "type", Text),
            ("compact", "compact", Bool),
        ],
    ),
    (
        "HTMLLIElement",
        &[
            ("value", "value", Long(0)),
            ("type", "type", Text),
        ],
    ),
    (
        "HTMLDetailsElement",
        &[
            ("open", "open", Bool),
            ("name", "name", Text),
        ],
    ),
    (
        "HTMLDialogElement",
        &[
            ("open", "open", Bool),
        ],
    ),
    (
        "HTMLCanvasElement",
        &[
            ("width", "width", Natural(300)),
            ("height", "height", Natural(150)),
        ],
    ),
    (
        "HTMLBaseElement",
        &[
            ("href", "href", DocUrl),
            ("target", "target", Text),
        ],
    ),
    (
        "HTMLTimeElement",
        &[
            ("dateTime", "datetime", Text),
        ],
    ),
    (
        "HTMLDataElement",
        &[
            ("value", "value", Text),
        ],
    ),
    (
        "HTMLQuoteElement",
        &[
            ("cite", "cite", Url),
        ],
    ),
    (
        "HTMLModElement",
        &[
            ("cite", "cite", Url),
            ("dateTime", "datetime", Text),
        ],
    ),
    (
        "HTMLEmbedElement",
        &[
            ("src", "src", Url),
            ("type", "type", Text),
            ("align", "align", Text),
            ("height", "height", Text),
            ("name", "name", Text),
            ("width", "width", Text),
        ],
    ),
    (
        "HTMLObjectElement",
        &[
            ("data", "data", Url),
            ("type", "type", Text),
            ("align", "align", Text),
            ("archive", "archive", Text),
            ("border", "border", Text),
            ("code", "code", Text),
            ("codeBase", "codebase", Url),
            ("codeType", "codetype", Text),
            ("declare", "declare", Bool),
            ("height", "height", Text),
            ("hspace", "hspace", Natural(0)),
            ("name", "name", Text),
            ("standby", "standby", Text),
            ("useMap", "usemap", Text),
            ("vspace", "vspace", Natural(0)),
            ("width", "width", Text),
        ],
    ),
    (
        "HTMLTrackElement",
        &[
            ("src", "src", Url),
            ("kind", "kind", Enum(&[("subtitles", "subtitles"), ("captions", "captions"), ("descriptions", "descriptions"), ("chapters", "chapters"), ("metadata", "metadata")], Some("subtitles"), "metadata")),
            ("label", "label", Text),
            ("default", "default", Bool),
            ("srclang", "srclang", Text),
        ],
    ),
    (
        "HTMLFieldSetElement",
        &[
            ("disabled", "disabled", Bool),
            ("name", "name", Text),
        ],
    ),
    (
        "HTMLBRElement",
        &[
            ("clear", "clear", Text),
        ],
    ),
    (
        "HTMLBodyElement",
        &[
            ("aLink", "alink", Text),
            ("background", "background", Text),
            ("bgColor", "bgcolor", Text),
            ("link", "link", Text),
            ("text", "text", Text),
            ("vLink", "vlink", Text),
        ],
    ),
    (
        "HTMLDListElement",
        &[
            ("compact", "compact", Bool),
        ],
    ),
    (
        "HTMLDivElement",
        &[
            ("align", "align", Text),
        ],
    ),
    (
        "HTMLFontElement",
        &[
            ("color", "color", Text),
            ("face", "face", Text),
            ("size", "size", Text),
        ],
    ),
    (
        "HTMLFrameElement",
        &[
            ("frameBorder", "frameborder", Text),
            ("longDesc", "longdesc", Url),
            ("marginHeight", "marginheight", Text),
            ("marginWidth", "marginwidth", Text),
            ("name", "name", Text),
            ("noResize", "noresize", Bool),
        ],
    ),
    (
        "HTMLFrameSetElement",
        &[
            ("cols", "cols", Text),
            ("rows", "rows", Text),
        ],
    ),
    (
        "HTMLHRElement",
        &[
            ("align", "align", Text),
            ("color", "color", Text),
            ("noShade", "noshade", Bool),
            ("size", "size", Text),
            ("width", "width", Text),
        ],
    ),
    (
        "HTMLHeadingElement",
        &[
            ("align", "align", Text),
        ],
    ),
    (
        "HTMLHtmlElement",
        &[
            ("version", "version", Text),
        ],
    ),
    (
        "HTMLLegendElement",
        &[
            ("align", "align", Text),
        ],
    ),
    (
        "HTMLMapElement",
        &[
            ("name", "name", Text),
        ],
    ),
    (
        "HTMLMarqueeElement",
        &[
            ("behavior", "behavior", Text),
            ("bgColor", "bgcolor", Text),
            ("direction", "direction", Text),
            ("height", "height", Text),
            ("hspace", "hspace", Natural(0)),
            ("loop", "loop", Natural(-1)),
            ("trueSpeed", "truespeed", Bool),
            ("vspace", "vspace", Natural(0)),
            ("width", "width", Text),
        ],
    ),
    (
        "HTMLMenuElement",
        &[
            ("compact", "compact", Bool),
        ],
    ),
    (
        "HTMLParagraphElement",
        &[
            ("align", "align", Text),
        ],
    ),
    (
        "HTMLParamElement",
        &[
            ("name", "name", Text),
            ("type", "type", Text),
            ("value", "value", Text),
            ("valueType", "valuetype", Text),
        ],
    ),
    (
        "HTMLPreElement",
        &[
            ("width", "width", Long(0)),
        ],
    ),
    (
        "HTMLTableCaptionElement",
        &[
            ("align", "align", Text),
        ],
    ),
    (
        "HTMLTableColElement",
        &[
            ("align", "align", Text),
            ("ch", "char", Text),
            ("chOff", "charoff", Text),
            ("span", "span", Natural(1)),
            ("vAlign", "valign", Text),
            ("width", "width", Text),
        ],
    ),
    (
        "HTMLTableElement",
        &[
            ("align", "align", Text),
            ("bgColor", "bgcolor", Text),
            ("border", "border", Text),
            ("cellPadding", "cellpadding", Text),
            ("cellSpacing", "cellspacing", Text),
            ("frame", "frame", Text),
            ("rules", "rules", Text),
            ("summary", "summary", Text),
            ("width", "width", Text),
        ],
    ),
    (
        "HTMLTableRowElement",
        &[
            ("align", "align", Text),
            ("bgColor", "bgcolor", Text),
            ("ch", "char", Text),
            ("chOff", "charoff", Text),
            ("vAlign", "valign", Text),
        ],
    ),
    (
        "HTMLTableSectionElement",
        &[
            ("align", "align", Text),
            ("ch", "char", Text),
            ("chOff", "charoff", Text),
            ("vAlign", "valign", Text),
        ],
    ),
    (
        "HTMLTemplateElement",
        &[
            ("htmlFor", "for", Text),
            ("shadowRootClonable", "shadowrootclonable", Bool),
            ("shadowRootDelegatesFocus", "shadowrootdelegatesfocus", Bool),
            ("shadowRootSerializable", "shadowrootserializable", Bool),
            ("shadowRootMode", "shadowrootmode", Enum(&[("open", "open"), ("closed", "closed")], Some(""), "")),
        ],
    ),
    (
        "HTMLUListElement",
        &[
            ("compact", "compact", Bool),
            ("type", "type", Text),
        ],
    ),
];

fn entry(rt: &Runtime) -> Option<Entry> {
    let i = rt.callee_data().as_number()? as usize;
    REFLECT.get(i >> 8)?.1.get(i & 255).copied()
}

/// "rules for parsing integers" do HTML: ignora o que vem depois dos dígitos.
fn parse_int(s: &str) -> Option<i32> {
    let s = s.trim_start_matches([' ', '\t', '\n', '\r', '\x0c']);
    let (sign, digits) = match s.strip_prefix('-') {
        Some(r) => (-1, r),
        None => (1, s.strip_prefix('+').unwrap_or(s)),
    };
    let end = digits
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(digits.len());
    let n: i64 = digits[..end].parse().ok()?;
    i32::try_from(sign * n).ok()
}

fn get(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let Some((_, attr, kind)) = entry(rt) else {
        return Ok(Value::Undefined);
    };
    let v = with(|s| {
        let v = s.doc.element(id).and_then(|e| e.attr(attr))?;
        Some(match kind {
            // O próprio `<base>` parte da URL do documento.
            DocUrl if s.doc.is_tag(id, "base") => {
                s.url.join(v).map_or_else(|| v.to_string(), |u| u.href())
            }
            Url | DocUrl => s.link(v).map_or_else(|| v.to_string(), |u| u.href()),
            _ => v.to_string(),
        })
    });
    Ok(match (kind, v) {
        (Bool, v) => Value::Bool(v.is_some()),
        (Text | Url, v) => js_str(rt, v.as_deref().unwrap_or("")),
        (DocUrl, Some(v)) => js_str(rt, &v),
        (DocUrl, None) => {
            let u = with(|s| s.url.href());
            js_str(rt, &u)
        }
        (Long(d), v) => Value::Number(v.and_then(|v| parse_int(&v)).unwrap_or(d) as f64),
        (Natural(d), v) => {
            let n = v.and_then(|v| parse_int(&v)).filter(|n| *n >= 0);
            Value::Number(n.unwrap_or(d) as f64)
        }
        (Enum(_, None, _), None) => Value::Null,
        (Enum(_, Some(m), _), None) => js_str(rt, m),
        (Enum(words, _, invalid), Some(v)) => {
            let hit = words.iter().find(|w| w.0.eq_ignore_ascii_case(&v));
            js_str(rt, hit.map_or(invalid, |w| w.1))
        }
    })
}

fn set(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let Some((prop, attr, kind)) = entry(rt) else {
        return Ok(Value::Undefined);
    };
    match kind {
        Bool => {
            if rt_bool(rt, arg(args, 0)) {
                set_attr(rt, id, attr, "");
            } else {
                remove_attr(rt, id, attr);
            }
        }
        Long(_) | Natural(_) => {
            let n = num_arg(rt, args, 0)?;
            // ToInt32.
            let n = if n.is_finite() {
                n.trunc().rem_euclid(4294967296.0) as u32 as i32
            } else {
                0
            };
            match kind {
                // Limites (`maxLength`) recusam negativo; os outros são
                // sem sinal e voltam ao padrão.
                Natural(-1) if n < 0 => {
                    let m = format!(
                        "The value provided ({n}) is negative; '{prop}' must be 0 or more."
                    );
                    return Err(dom_err(rt, "IndexSizeError", &m));
                }
                Natural(d) if n < 0 => set_attr(rt, id, attr, &d.to_string()),
                _ => set_attr(rt, id, attr, &n.to_string()),
            }
        }
        Enum(_, None, _) if matches!(arg(args, 0), Value::Null | Value::Undefined) => {
            remove_attr(rt, id, attr);
        }
        _ => {
            let v = str_arg(rt, args, 0)?;
            set_attr(rt, id, attr, &v);
        }
    }
    nodes::flush_reactions(rt);
    Ok(Value::Undefined)
}

/// Instala os acessores nos protótipos (`proto`: por nome da interface).
pub(super) fn install(rt: &mut Runtime, proto: impl Fn(&str) -> Value) {
    for (i, (iface, props)) in REFLECT.iter().enumerate() {
        let p = proto(iface);
        for (k, (prop, _, _)) in props.iter().enumerate() {
            let data = Value::Number((i << 8 | k) as f64);
            E::define_accessor_data(rt, p, prop, get, Some(set), data);
        }
    }
}
