//! Validade dos campos (HTML § 4.10.21) e os estados que só a página ou a
//! pessoa dão a eles. `:valid`, `:user-invalid`... e o `validity` do JS leem
//! daqui: as duas respostas não têm como discordar.

use std::cell::{Cell, RefCell};

use rush_dom::{Control, Document, ElementData, NodeId};
use rush_forms::number;

use crate::fields;

pub const VALUE_MISSING: u16 = 1;
pub const TYPE_MISMATCH: u16 = 1 << 1;
pub const PATTERN_MISMATCH: u16 = 1 << 2;
pub const TOO_LONG: u16 = 1 << 3;
pub const TOO_SHORT: u16 = 1 << 4;
pub const RANGE_UNDERFLOW: u16 = 1 << 5;
pub const RANGE_OVERFLOW: u16 = 1 << 6;
pub const STEP_MISMATCH: u16 = 1 << 7;
pub const BAD_INPUT: u16 = 1 << 8;
pub const CUSTOM_ERROR: u16 = 1 << 9;

/// O que depende do motor de JS e da rede, que este crate não conhece.
#[derive(Clone, Copy)]
pub struct Checks {
    /// O texto inteiro casa a expressão de `pattern`? `None`: expressão
    /// inválida, que não vale como restrição.
    pub pattern: fn(&str, &str) -> Option<bool>,
    /// É um endereço absoluto válido?
    pub url: fn(&str) -> bool,
}

thread_local! {
    static CHECKS: Cell<Option<Checks>> = const { Cell::new(None) };
    /// A última expressão conferida: a cascata pergunta a mesma várias vezes.
    #[allow(clippy::type_complexity)]
    static LAST: RefCell<Option<(String, String, Option<bool>)>> = const { RefCell::new(None) };
}

pub fn set_checks(c: Checks) {
    CHECKS.with(|x| x.set(Some(c)));
}

pub(crate) fn checks() -> Option<Checks> {
    CHECKS.with(Cell::get)
}

pub(crate) fn restore_checks(c: Option<Checks>) {
    CHECKS.with(|x| x.set(c));
}

fn matches_pattern(pattern: &str, text: &str) -> bool {
    let known = LAST.with_borrow(|l| {
        l.as_ref()
            .filter(|l| l.0 == pattern && l.1 == text)
            .map(|l| l.2)
    });
    let hit = known.unwrap_or_else(|| {
        let hit = checks().and_then(|c| (c.pattern)(pattern, text));
        LAST.set(Some((pattern.into(), text.into(), hit)));
        hit
    });
    hit.unwrap_or(true)
}

/// O `type` de um `<input>`; nos outros, a etiqueta.
fn kind(e: &ElementData) -> String {
    match &*e.tag {
        "input" => e.attr("type").unwrap_or("text").to_ascii_lowercase(),
        t => t.to_string(),
    }
}

/// O elemento participa da validação (`willValidate`)?
pub fn will_validate(doc: &Document, id: NodeId) -> bool {
    let Some(e) = doc.element(id) else {
        return false;
    };
    let takes = match &*e.tag {
        "input" => {
            !matches!(&*kind(e), "hidden" | "reset" | "button") && e.attr("readonly").is_none()
        }
        "textarea" => e.attr("readonly").is_none(),
        "select" => true,
        "button" => e.attr("type").map_or(true, |t| {
            !t.eq_ignore_ascii_case("button") && !t.eq_ignore_ascii_case("reset")
        }),
        _ => return doc.control(id).has(Control::FIELD) && e.attr("disabled").is_none(),
    };
    let listed = || {
        let mut up = std::iter::successors(doc.parent(id), |p| doc.parent(*p));
        up.any(|p| doc.is_tag(p, "datalist"))
    };
    takes && !fields::disabled(doc, id) && !listed()
}

/// O valor de um `<select>`.
fn picked(doc: &Document, id: NodeId, e: &ElementData) -> String {
    let opts = || doc.descendants(id).filter(|&d| doc.is_tag(d, "option"));
    let multiple = e.attr("multiple").is_some();
    let on = if multiple {
        opts().find(|&o| doc.is_on(o))
    } else {
        // Sem nenhuma marcada, só o menu mostra a primeira que se pode
        // escolher.
        let free = |o: &NodeId| !fields::is_list_box(e) && !fields::disabled(doc, *o);
        opts()
            .filter(|&o| doc.is_on(o))
            .last()
            .or_else(|| opts().find(free))
    };
    let Some(o) = on else {
        return String::new();
    };
    match doc.element(o).and_then(|e| e.attr("value")) {
        Some(v) => v.to_string(),
        None => {
            let text = doc.text_content(o);
            text.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
        }
    }
}

/// O formulário de um campo: o de `form="id"` ou o que está em volta.
pub fn form_owner(doc: &Document, id: NodeId) -> Option<NodeId> {
    let mut up = std::iter::successors(doc.parent(id), |p| doc.parent(*p));
    match doc.element(id)?.attr("form").filter(|f| !f.is_empty()) {
        Some(want) => doc
            .descendants(doc.root_of(id))
            .find(|&d| doc.is_tag(d, "form") && doc.element(d).and_then(|e| e.id()) == Some(want)),
        None => up.find(|&p| doc.is_tag(p, "form")),
    }
}

/// Os rádios do grupo de `id`, com ele.
fn radio_group(doc: &Document, id: NodeId) -> Vec<NodeId> {
    let Some(name) = doc
        .element(id)
        .and_then(|e| e.attr("name"))
        .filter(|n| !n.is_empty())
    else {
        return vec![id];
    };
    let form = form_owner(doc, id);
    doc.descendants(doc.root_of(id))
        .filter(|&d| {
            doc.element(d).is_some_and(|e| {
                &*e.tag == "input" && e.attr("name") == Some(name) && kind(e) == "radio"
            }) && form_owner(doc, d) == form
        })
        .collect()
}

fn email(s: &str) -> bool {
    let label = |l: &str| {
        (1..=63).contains(&l.len())
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !l.starts_with('-')
            && !l.ends_with('-')
    };
    s.split_once('@').is_some_and(|(user, host)| {
        !user.is_empty()
            && user
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".!#$%&'*+/=?^_`{|}~-".contains(&b))
            && host.split('.').all(label)
    })
}

/// Os problemas do campo, um bit por membro de `ValidityState`.
pub fn problems(doc: &Document, id: NodeId) -> u16 {
    let Some(e) = doc.element(id) else { return 0 };
    let state = doc.control(id);
    let mut out = 0;
    let mut flag = |bit: u16, on: bool| {
        if on {
            out |= bit;
        }
    };
    flag(CUSTOM_ERROR, state.has(Control::CUSTOM_ERROR));
    if !matches!(&*e.tag, "input" | "select" | "textarea") {
        return out;
    }
    let ty = kind(e);
    let ty = &*ty;
    let required = |e: &ElementData| e.attr("required").is_some();
    match ty {
        "checkbox" => {
            flag(
                VALUE_MISSING,
                required(e) && !doc.is_on(id) && will_validate(doc, id),
            );
            return out;
        }
        "radio" => {
            let group = radio_group(doc, id);
            let asked = group.iter().any(|&r| doc.element(r).is_some_and(required));
            flag(VALUE_MISSING, asked && !group.iter().any(|&r| doc.is_on(r)));
            return out;
        }
        "select" => {
            flag(
                VALUE_MISSING,
                required(e) && picked(doc, id, e).is_empty() && will_validate(doc, id),
            );
            return out;
        }
        _ => {}
    }
    let raw = match e.attr("value") {
        Some(v) => v.to_string(),
        None if ty == "textarea" => doc.text_content(id),
        None => String::new(),
    };
    // Um valor que o campo não aceita conta como vazio.
    let value = match ty {
        "number" if number::parse(&raw).is_none() => {
            flag(BAD_INPUT, !raw.is_empty() && state.has(Control::TYPED));
            ""
        }
        "email" | "url" => raw.trim(),
        // O valor de um `range` nunca sai dos limites nem do passo.
        "range" => return out,
        _ => &raw,
    };
    let date = fields::date_kind(e);
    let value = match date {
        Some(k) if k.parse(value).is_none() => "",
        _ => value,
    };
    if let Some(k) = date {
        flag(
            BAD_INPUT,
            raw.is_empty() && fields::draft_of(id, e, k).any(),
        );
    }
    if value.is_empty() {
        flag(
            VALUE_MISSING,
            required(e) && !matches!(ty, "color" | "image" | "submit") && will_validate(doc, id),
        );
        return out;
    }
    let many = ty == "email" && e.attr("multiple").is_some();
    let each = |ok: &dyn Fn(&str) -> bool| match many {
        true => value.split(',').all(|v| ok(v.trim())),
        false => ok(value),
    };
    match ty {
        "email" => flag(TYPE_MISMATCH, !each(&email)),
        "url" => flag(TYPE_MISMATCH, checks().is_some_and(|c| !(c.url)(value))),
        _ => {}
    }
    let typing = crate::text_field(e) && date.is_none() && ty != "number";
    if typing && ty != "textarea" {
        if let Some(p) = e.attr("pattern").filter(|p| !p.is_empty()) {
            flag(PATTERN_MISMATCH, !each(&|v| matches_pattern(p, v)));
        }
    }
    // Tamanho mínimo e máximo só valem para o que a pessoa digitou.
    if typing && state.has(Control::TYPED) {
        let len = value.encode_utf16().count();
        let limit = |n: &str| e.attr(n).and_then(|v| v.trim().parse::<usize>().ok());
        flag(TOO_LONG, limit("maxlength").is_some_and(|m| len > m));
        flag(TOO_SHORT, limit("minlength").is_some_and(|m| len < m));
    }
    if let Some(k) = date {
        let mut l = fields::limits(e, k);
        if l.min.is_none() {
            l.base = doc
                .default_value(id)
                .and_then(|v| k.parse(v))
                .unwrap_or(l.base);
        }
        if let Some(v) = k.parse(value) {
            flag(RANGE_UNDERFLOW, l.underflow(k, v));
            flag(RANGE_OVERFLOW, l.overflow(k, v));
            flag(STEP_MISMATCH, l.off_step(v));
        }
    } else if ty == "number" {
        let num = |n: &str| e.attr(n).and_then(number::parse);
        let v = number::parse(value).unwrap_or(0.0);
        flag(RANGE_UNDERFLOW, num("min").is_some_and(|m| v < m));
        flag(RANGE_OVERFLOW, num("max").is_some_and(|m| v > m));
        let step = match e.attr("step").map(str::trim) {
            Some(s) if s.eq_ignore_ascii_case("any") => None,
            s => Some(
                s.and_then(number::parse)
                    .filter(|n| *n > 0.0)
                    .unwrap_or(1.0),
            ),
        };
        if let Some(step) = step {
            let base = num("min").or_else(|| doc.default_value(id).and_then(number::parse));
            let q = (v - base.unwrap_or(0.0)) / step;
            let slack = q.abs().max(1.0) * 1e-10;
            flag(STEP_MISMATCH, (q - q.round()).abs() > slack);
        }
    }
    out
}

/// `:valid` e `:invalid`: `None` se o elemento não se valida. Um
/// formulário ou `<fieldset>` é inválido se algum campo dele é.
pub(crate) fn valid(doc: &Document, id: NodeId) -> Option<bool> {
    let bad = |n: NodeId| will_validate(doc, n) && problems(doc, n) != 0;
    match doc.tag(id)? {
        "form" => {
            // Só quem tem `form=` pode estar fora dele, ou dentro sem ser dele.
            let root = doc.root_of(id);
            Some(
                !doc.descendants(root)
                    .any(|n| bad(n) && form_owner(doc, n) == Some(id)),
            )
        }
        "fieldset" => Some(!doc.descendants(id).any(bad)),
        _ => will_validate(doc, id).then(|| problems(doc, id) == 0),
    }
}

/// `:user-valid` e `:user-invalid`: só depois que a pessoa mexeu no campo ou
/// tentou enviar o formulário.
pub(crate) fn user_valid(doc: &Document, id: NodeId) -> Option<bool> {
    let touched = doc.control(id).has(Control::TOUCHED);
    (touched && will_validate(doc, id)).then(|| problems(doc, id) == 0)
}

/// `:indeterminate`: caixa que o script deixou no meio, grupo de rádios sem
/// nenhum marcado, `<progress>` sem valor.
pub(crate) fn indeterminate(doc: &Document, id: NodeId, e: &ElementData) -> bool {
    match &*e.tag {
        "progress" => e.attr("value").is_none(),
        "input" => match &*kind(e) {
            "checkbox" => doc.control(id).has(Control::INDETERMINATE),
            "radio" => !radio_group(doc, id).iter().any(|&r| doc.is_on(r)),
            _ => false,
        },
        _ => false,
    }
}

/// `:default`: a opção de fábrica e o botão que o Enter aciona.
pub(crate) fn default(doc: &Document, id: NodeId, e: &ElementData) -> bool {
    let submits = |n: NodeId| {
        doc.element(n).is_some_and(|e| match &*e.tag {
            "button" => e.attr("type").map_or(true, |t| {
                !t.eq_ignore_ascii_case("button") && !t.eq_ignore_ascii_case("reset")
            }),
            "input" => matches!(&*kind(e), "submit" | "image"),
            _ => false,
        })
    };
    match &*e.tag {
        "option" => e.attr("selected").is_some(),
        "input" if matches!(&*kind(e), "checkbox" | "radio") => e.attr("checked").is_some(),
        "input" | "button" if submits(id) => form_owner(doc, id).is_some_and(|f| {
            let root = doc.root_of(id);
            doc.descendants(root)
                .find(|&n| submits(n) && form_owner(doc, n) == Some(f))
                == Some(id)
        }),
        _ => false,
    }
}

/// `:lang()`: o idioma do elemento (o `lang` mais próximo, ou o que a página
/// declara) está numa das faixas (RFC 4647, filtro estendido)?
pub(crate) fn lang(doc: &Document, id: NodeId, ranges: &[Box<str>]) -> bool {
    let up = std::iter::successors(Some(id), |n| doc.parent(*n).or_else(|| doc.shadow_host(*n)));
    let own = up
        .filter_map(|n| doc.element(n))
        .find_map(|e| e.attr("lang").or_else(|| e.attr("xml:lang")));
    let meta = || {
        doc.descendants(NodeId::ROOT)
            .take_while(|&n| !doc.is_tag(n, "body"))
            .filter_map(|n| doc.element(n))
            .find(|e| {
                &*e.tag == "meta"
                    && e.attr("http-equiv")
                        .is_some_and(|h| h.eq_ignore_ascii_case("content-language"))
            })
            .and_then(|e| e.attr("content"))
            .map(str::trim)
            .filter(|c| !c.contains([',', ' ']))
    };
    let tag = own.or_else(meta).unwrap_or("");
    ranges.iter().any(|r| in_range(tag, r))
}

fn in_range(tag: &str, range: &str) -> bool {
    if range.is_empty() || tag.is_empty() {
        return range.is_empty() && tag.is_empty();
    }
    let mut have = tag.split('-');
    let mut want = range.split('-');
    let first = have.next().unwrap_or("");
    if !want
        .next()
        .is_some_and(|w| w == "*" || w.eq_ignore_ascii_case(first))
    {
        return false;
    }
    for w in want.filter(|w| *w != "*") {
        loop {
            match have.next() {
                Some(h) if h.eq_ignore_ascii_case(w) => break,
                // Um trecho de uma letra só abre uma extensão.
                Some(h) if h.len() > 1 => {}
                _ => return false,
            }
        }
    }
    true
}

/// `:dir()`: o elemento se lê da direita para a esquerda?
pub(crate) fn rtl(doc: &Document, id: NodeId) -> bool {
    let up = std::iter::successors(Some(id), |n| {
        doc.assigned_slot(*n)
            .or_else(|| doc.parent(*n))
            .or_else(|| doc.shadow_host(*n))
    });
    for (n, e) in up.filter_map(|n| Some((n, doc.element(n)?))) {
        match e.attr("dir").map(str::trim) {
            Some(d) if d.eq_ignore_ascii_case("rtl") => return true,
            Some(d) if d.eq_ignore_ascii_case("ltr") => return false,
            Some(d) if d.eq_ignore_ascii_case("auto") => {
                return crate::first_strong_rtl(doc, n, e);
            }
            _ if &*e.tag == "bdi" => return crate::first_strong_rtl(doc, n, e),
            _ if &*e.tag == "input" && kind(e) == "tel" => return false,
            _ => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_ranges() {
        for (yes, tag, range) in [
            (true, "pt-BR", "pt"),
            (true, "PT-br", "pt-BR"),
            (true, "de-Latn-DE-1996", "de-DE"),
            (true, "zh-Hant-TW", "*-TW"),
            (true, "", ""),
            (false, "pt", "pt-BR"),
            (false, "ptx", "pt"),
            (false, "de-x-DE", "de-DE"),
            (false, "", "*"),
            (false, "en", ""),
        ] {
            assert_eq!(in_range(tag, range), yes, "{tag} em {range}");
        }
    }

    #[test]
    fn addresses() {
        for ok in ["a@b", "a.b+c@d-e.com.br"] {
            assert!(email(ok), "{ok}");
        }
        for bad in ["a", "@b", "a@", "a@b.", "a b@c", "a@-b", "a@b@c", "a@b_c"] {
            assert!(!email(bad), "{bad}");
        }
    }
}
