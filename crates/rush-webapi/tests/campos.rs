//! Campos de formulário: datas por partes, números, textos de várias
//! linhas, cor, saneamento do `value` e validação.

use std::rc::Rc;
use std::sync::Arc;

use rush_engine::{Page, Resource, ResourceLoader};
use rush_gfx::{FontSpec, LineMetrics, TextMeasurer};
use rush_webapi::{Button, Modifiers, Options, WebRuntime};

struct NoNet;
impl ResourceLoader for NoNet {
    fn fetch(&self, url: &str) -> Result<Resource, String> {
        Err(format!("sem rede: {url}"))
    }
    fn resolve(&self, base: &str, href: &str) -> Option<String> {
        rush_webapi::url::resolve(base, href)
    }
}

/// Todo caractere tem 10px de largura e a linha, 20px.
struct Tens;
impl TextMeasurer for Tens {
    fn advance(&self, text: &str, _: &FontSpec) -> f32 {
        text.chars().count() as f32 * 10.0
    }
    fn line_metrics(&self, _: &FontSpec) -> LineMetrics {
        LineMetrics {
            ascent: 15.0,
            descent: 5.0,
            line_gap: 0.0,
        }
    }
}

struct T {
    page: Page,
    web: WebRuntime,
}

const SHIFT: Modifiers = Modifiers {
    shift: true,
    ctrl: false,
    alt: false,
    meta: false,
};
const CTRL: Modifiers = Modifiers {
    shift: false,
    ctrl: true,
    alt: false,
    meta: false,
};

impl T {
    /// `html` com um campo `#a`; os eventos dele vão para `log`.
    fn new(html: &str) -> T {
        let net = Arc::new(NoNet);
        let html = format!("<!doctype html><style>body{{margin:0}}</style>{html}");
        let mut page = Page::from_html("https://site.test/", &html, net.as_ref());
        let opts = Options {
            measurer: Some(Rc::new(Tens)),
            ..Options::default()
        };
        let web = WebRuntime::new(&mut page, net, opts);
        let mut t = T { page, web };
        t.js("window.a = document.getElementById('a'); window.log = [];\
              ['input','change'].forEach(k => a.addEventListener(k, e => log.push(k + ':' + a.value)))");
        t.layout();
        t
    }

    fn layout(&mut self) {
        let _ = self.web.layout(&mut self.page, 800.0, 600.0, &Tens);
    }

    fn js(&mut self, code: &str) -> String {
        self.web
            .eval(&mut self.page, code)
            .unwrap_or_else(|e| panic!("{code}: {e}"))
    }

    /// `log` desde a última chamada.
    fn log(&mut self) -> String {
        self.js("log.splice(0).join(' ')")
    }

    fn value(&mut self) -> String {
        self.js("a.value")
    }

    fn keys(&mut self, keys: &str) {
        for k in keys.split_whitespace() {
            self.key(k, Modifiers::default());
        }
    }

    fn key(&mut self, k: &str, m: Modifiers) {
        let text = if k.chars().count() == 1 && !m.ctrl {
            k
        } else {
            ""
        };
        self.web
            .key_with_text(&mut self.page, k, "", text, true, false, m);
        self.layout();
    }

    fn kind(&mut self, text: &str) {
        for c in text.chars() {
            let c = c.to_string();
            self.web.key_with_text(
                &mut self.page,
                &c,
                "",
                &c,
                true,
                false,
                Modifiers::default(),
            );
        }
        self.layout();
    }

    fn click(&mut self, x: f32, y: f32) {
        self.web
            .click(&mut self.page, x, y, Button::Left, Modifiers::default());
        self.layout();
    }

    fn sel(&mut self) -> String {
        self.js("a.selectionStart + '-' + a.selectionEnd")
    }
}

#[test]
fn a_date_is_typed_part_by_part() {
    let mut t = T::new("<input id=a type=date><input id=b>");
    t.js("a.focus()");
    // O 4 fecha o dia sozinho; o 1 do mês espera outro algarismo.
    t.kind("4");
    t.kind("12");
    assert_eq!(t.value(), "");
    assert_eq!(
        t.js("a.validity.badInput + ' ' + a.checkValidity()"),
        "true false"
    );
    assert_eq!(t.log(), "");
    t.kind("2026");
    assert_eq!(t.value(), "2026-12-04");
    assert_eq!(t.js("a.validity.valid"), "true");
    // Cada ano digitado já é uma data (0002, 0020, ...), como no Chrome.
    assert!(t.log().ends_with("input:2026-12-04 change:2026-12-04"));
    // Apagar uma parte esvazia o valor e avisa.
    t.keys("ArrowLeft Backspace");
    assert_eq!(t.value(), "");
    assert_eq!(t.log(), "input: change:");
    t.keys("0 5");
    assert_eq!(t.value(), "2026-05-04");
}

#[test]
fn arrows_change_the_part_and_tab_walks_them() {
    let mut t = T::new("<input id=a type=date value=2026-12-31><input id=b>");
    t.js("a.focus()");
    t.keys("ArrowUp");
    assert_eq!(t.value(), "2026-12-01");
    t.keys("ArrowDown Tab ArrowDown");
    // Novembro não tem dia 31: fica incompleto, sem inventar outra data.
    assert_eq!(t.value(), "");
    t.keys("ArrowUp Tab ArrowUp");
    assert_eq!(t.value(), "2027-12-31");
    t.keys("Tab");
    assert_eq!(t.js("document.activeElement.id"), "b");
    t.key("Tab", SHIFT);
    assert_eq!(t.js("document.activeElement.id"), "a");
    // De volta pela última parte: o ano.
    t.keys("ArrowDown");
    assert_eq!(t.value(), "2026-12-31");
}

#[test]
fn readonly_and_disabled_dates_do_not_change() {
    let mut t = T::new("<input id=a type=date value=2026-12-31 readonly>");
    t.js("a.focus()");
    t.keys("ArrowUp 1 Backspace F4");
    assert_eq!(t.value(), "2026-12-31");
    assert!(t.web.take_picker().is_none());
    t.js("a.readOnly = false; a.disabled = true");
    assert!(t.js("try { a.showPicker(); 'abriu' } catch (e) { e.name }") == "InvalidStateError");
}

#[test]
fn every_kind_of_date_has_its_format() {
    // Com hora depois, o ano espera mais algarismos (vai até 275760): a seta
    // passa adiante.
    for (ty, keys, want) in [
        ("time", "1 4 3 0", "14:30"),
        (
            "datetime-local",
            "2 2 1 2 2 0 2 6 ArrowRight 1 4 3 0",
            "2026-12-22T14:30",
        ),
        ("month", "1 2 2 0 2 6", "2026-12"),
        ("week", "5 2 2 0 2 6", "2026-W52"),
    ] {
        let mut t = T::new(&format!("<input id=a type={ty}>"));
        t.js("a.focus()");
        t.keys(keys);
        assert_eq!(t.value(), want, "{ty}");
    }
}

#[test]
fn value_is_sanitized() {
    let cases = [
        ("date", "2026-02-30", ""),
        ("date", "2026-12-22", "2026-12-22"),
        ("date", "22/12/2026", ""),
        ("time", "24:00", ""),
        ("time", "14:30:00", "14:30:00"),
        ("month", "2026-13", ""),
        ("week", "2026-W53", "2026-W53"),
        ("week", "2025-W53", ""),
        ("datetime-local", "2026-12-22 14:30", "2026-12-22T14:30"),
        (
            "datetime-local",
            "2026-12-22T14:30:00.000",
            "2026-12-22T14:30",
        ),
        ("number", "1e3", "1e3"),
        ("number", "12px", ""),
        ("color", "#ABCDEF", "#abcdef"),
        ("color", "vermelho", "#000000"),
        ("range", "150", "100"),
        ("email", " a@b.c ", "a@b.c"),
        ("text", "a\nb", "ab"),
    ];
    let mut t = T::new("<input id=a>");
    for (ty, raw, want) in cases {
        t.js(&format!("a.value = ''; a.type = '{ty}'"));
        t.js(&format!("a.value = {raw:?}"));
        assert_eq!(t.value(), want, "{ty} {raw}");
        // O atributo do HTML passa pelo mesmo.
        t.js(&format!(
            "document.body.insertAdjacentHTML('beforeend', '<input id=z type={ty}>');\
             z = document.getElementById('z'); z.setAttribute('value', {raw:?})"
        ));
        assert_eq!(t.js("var r = z.value; z.remove(); r"), want, "{ty} {raw}");
    }
}

#[test]
fn numbers_and_dates_of_a_field() {
    let mut t = T::new("<input id=a type=date value=2026-12-22>");
    assert_eq!(t.js("a.valueAsNumber"), "1797897600000");
    assert_eq!(
        t.js("a.valueAsDate.toISOString()"),
        "2026-12-22T00:00:00.000Z"
    );
    assert_eq!(t.js("a.stepUp(3); a.value"), "2026-12-25");
    assert_eq!(t.js("a.stepDown(); a.value"), "2026-12-24");
    assert_eq!(t.js("a.valueAsDate = new Date(0); a.value"), "1970-01-01");
    assert_eq!(t.js("a.valueAsNumber = NaN; a.value"), "");
    assert_eq!(
        t.js("a.type = 'week'; a.valueAsNumber = 1797897600000; a.value"),
        "2026-W52"
    );
    assert_eq!(
        t.js("a.type = 'month'; a.value = '1970-03'; a.valueAsNumber"),
        "2"
    );
    assert_eq!(
        t.js("a.type = 'time'; a.value = '01:00'; a.stepUp(5); a.value"),
        "01:05"
    );
}

#[test]
fn dates_are_validated() {
    let mut t = T::new("<input id=a type=date min=2026-01-10 max=2026-12-20 step=7 required>");
    let flags = "['valueMissing','rangeUnderflow','rangeOverflow','stepMismatch']\
                 .filter(k => a.validity[k]).join()";
    for (v, want) in [
        ("", "valueMissing"),
        ("2026-01-10", ""),
        ("2026-01-17", ""),
        ("2026-01-18", "stepMismatch"),
        ("2026-01-03", "rangeUnderflow"),
        ("2027-01-02", "rangeOverflow"),
    ] {
        assert_eq!(t.js(&format!("a.value = '{v}'; {flags}")), want, "{v}");
    }
    assert_eq!(
        t.js("a.validationMessage"),
        "O valor deve ser 20/12/2026 ou anterior."
    );
    assert_eq!(t.js("a.matches(':out-of-range')"), "true");
    assert_eq!(
        t.js("a.value = '2026-01-10'; a.matches(':in-range')"),
        "true"
    );
    // Um horário que passa da meia-noite.
    t.js("a.type = 'time'; a.min = '22:00'; a.max = '06:00'; a.step = 60");
    assert_eq!(t.js(&format!("a.value = '23:30'; {flags}")), "");
    assert_eq!(
        t.js(&format!("a.value = '12:00'; {flags}")),
        "rangeUnderflow,rangeOverflow"
    );
}

#[test]
fn a_value_from_the_page_drops_what_was_half_typed() {
    let mut t = T::new("<form id=f><input id=a type=date value=2026-12-22></form>");
    t.js("a.focus()");
    t.keys("Backspace");
    assert_eq!(t.js("a.validity.badInput"), "true");
    t.js("a.value = ''");
    assert_eq!(t.js("a.validity.badInput"), "false");
    t.js("document.getElementById('f').reset()");
    assert_eq!(t.value(), "2026-12-22");
    assert_eq!(t.js("a.value = '2020-01-01'; a.defaultValue"), "2026-12-22");
}

#[test]
fn the_picker_opens_and_answers() {
    let mut t = T::new("<input id=a type=date value=2026-12-22 min=2026-01-01 step=2>");
    assert_eq!(
        t.js("try { a.showPicker(); 'abriu' } catch (e) { e.name }"),
        "NotAllowedError"
    );
    let r = t
        .js("a.getBoundingClientRect().width")
        .parse::<f32>()
        .unwrap();
    // No texto não abre; no ícone, sim.
    t.click(6.0, 10.0);
    assert!(t.web.take_picker().is_none());
    t.click(r - 10.0, 10.0);
    let ask = t.web.take_picker().expect("o ícone abre o calendário");
    assert_eq!((&*ask.kind, &*ask.value), ("date", "2026-12-22"));
    assert_eq!((&*ask.min, &*ask.max, &*ask.step), ("2026-01-01", "", "2"));
    assert_eq!((ask.rect.x, ask.rect.y, ask.rect.w), (0.0, 0.0, r));
    t.web
        .picker_value(&mut t.page, ask.node, "2026-12-24", true);
    assert_eq!(t.log(), "input:2026-12-24 change:2026-12-24");
    // Lixo ou outro nó: nada.
    t.web.picker_value(&mut t.page, 99_999, "2026-12-24", true);
    for k in ["F4", " "] {
        t.key(k, Modifiers::default());
        assert!(t.web.take_picker().is_some(), "{k}");
    }
    t.js("a.showPicker()");
    assert!(t.web.take_picker().is_some());
}

#[test]
fn a_color_opens_its_picker() {
    let mut t = T::new("<input id=a type=color value='#336699'>");
    t.click(20.0, 12.0);
    let ask = t.web.take_picker().expect("clicar abre o seletor");
    assert_eq!((&*ask.kind, &*ask.value), ("color", "#336699"));
    // Arrastando chegam vários `input`; o `change`, só no fim.
    t.web.picker_value(&mut t.page, ask.node, "#336600", false);
    t.web.picker_value(&mut t.page, ask.node, "#336611", false);
    t.web.picker_value(&mut t.page, ask.node, "#336611", true);
    assert_eq!(t.log(), "input:#336600 input:#336611 change:#336611");
    t.js("a.focus()");
    t.key(" ", Modifiers::default());
    assert!(t.web.take_picker().is_some());
}

#[test]
fn a_number_steps_and_refuses_letters() {
    let mut t = T::new("<input id=a type=number min=0 max=10 step=0.5 value=2>");
    t.js("a.focus()");
    t.keys("ArrowUp ArrowUp ArrowDown");
    assert_eq!(t.value(), "2.5");
    assert_eq!(
        t.log(),
        "input:2.5 change:2.5 input:3 change:3 input:2.5 change:2.5"
    );
    t.key("a", CTRL);
    t.kind("abc7,5");
    assert_eq!(t.value(), "7.5");
    t.key("a", CTRL);
    t.kind("1e");
    assert_eq!(t.value(), "");
    assert_eq!(t.js("a.validity.badInput"), "true");
    t.key("a", CTRL);
    t.kind("99");
    assert_eq!(t.js("a.validity.rangeOverflow"), "true");
    // As setas do campo, à direita.
    t.js("a.value = 5; log.length = 0");
    t.layout();
    let w = t
        .js("a.getBoundingClientRect().width")
        .parse::<f32>()
        .unwrap();
    t.click(w - 8.0, 5.0);
    assert_eq!(t.value(), "5.5");
    t.click(w - 8.0, 18.0);
    assert_eq!(t.value(), "5");
    // Sem passo fixo, as setas andam de um em um.
    t.js("a.step = 'any'");
    t.keys("ArrowUp");
    assert_eq!(t.value(), "6");
}

#[test]
fn a_textarea_has_lines() {
    // 100px úteis: dez letras por linha.
    let mut t = T::new(
        "<textarea id=a style='width:100px;height:60px;border:0;padding:0;font:16px x'></textarea>",
    );
    t.click(5.0, 5.0);
    t.kind("um dois tres quatro");
    t.keys("Enter");
    t.kind("fim");
    assert_eq!(t.value(), "um dois tres quatro\nfim");
    // Linhas: "um dois " | "tres " | "quatro" | "fim" (a barra come 15px).
    t.key("Home", CTRL);
    assert_eq!(t.sel(), "0-0");
    t.keys("ArrowDown");
    assert_eq!(t.sel(), "8-8");
    t.keys("End");
    assert_eq!(
        t.js("a.value.slice(a.selectionStart)").trim_start(),
        "quatro\nfim"
    );
    t.keys("ArrowDown ArrowDown Home");
    assert_eq!(t.js("a.value.slice(a.selectionStart)"), "fim");
    // A coluna de partida vale mesmo passando por linhas curtas.
    t.key("Home", CTRL);
    t.keys("ArrowRight ArrowRight ArrowRight ArrowRight ArrowRight ArrowRight");
    t.keys("ArrowDown ArrowDown");
    assert_eq!(t.js("a.value.slice(a.selectionStart)"), "\nfim");
    // Seleção com Shift e com o mouse.
    t.key("Home", SHIFT);
    assert_eq!(
        t.js("a.value.slice(a.selectionStart, a.selectionEnd)"),
        "quatro"
    );
}

#[test]
fn a_textarea_scrolls_to_the_caret_and_selects_by_dragging() {
    let mut t = T::new(
        "<textarea id=a style='width:200px;height:60px;border:0;padding:0;font:16px x'></textarea>",
    );
    t.js("a.value = 'l0\\nl1\\nl2\\nl3\\nl4\\nl5'");
    t.layout();
    t.click(11.0, 25.0);
    assert_eq!(t.sel(), "4-4");
    t.key("End", CTRL);
    // Seis linhas de 20px numa caixa de 60: rola 60.
    assert_eq!(t.js("a.scrollTop"), "60");
    t.key("Home", CTRL);
    t.layout();
    let m = Modifiers::default();
    t.web.mouse_down(&mut t.page, 1.0, 5.0, Button::Left, m);
    t.web.mouse_move(&mut t.page, 12.0, 30.0);
    t.web.mouse_up(&mut t.page, 12.0, 30.0, Button::Left, m);
    assert_eq!(t.sel(), "0-4");
    t.keys("x");
    assert_eq!(t.value(), "x1\nl2\nl3\nl4\nl5");
}

#[test]
fn a_double_click_takes_the_word() {
    let mut t = T::new("<input id=a value='uma palavra aqui' style='font:16px x'>");
    t.click(64.0, 12.0);
    t.click(64.0, 12.0);
    assert_eq!(
        t.js("a.value.slice(a.selectionStart, a.selectionEnd)"),
        "palavra"
    );
    t.key("ArrowRight", CTRL);
    assert_eq!(t.sel(), "12-12");
    t.key("Backspace", CTRL);
    assert_eq!(t.value(), "uma aqui");
}

#[test]
fn maxlength_and_paste() {
    let mut t = T::new("<input id=a maxlength=5>");
    t.js("a.focus()");
    t.kind("abcdefg");
    assert_eq!(t.value(), "abcde");
    t.js("a.value = ''; a.removeAttribute('maxlength'); a.type = 'date'");
    t.web.paste(&mut t.page, "2026-12-22");
    assert_eq!(t.value(), "2026-12-22");
    t.js("a.value = ''");
    t.web.paste(&mut t.page, "05/11/2026");
    assert_eq!(t.value(), "2026-11-05");
}

#[test]
fn forms_send_the_sanitized_value() {
    let mut t = T::new(
        "<form id=f action=/ir><input id=a name=d type=date value=lixo>\
         <input name=c type=color><textarea name=t>a\nb</textarea></form>",
    );
    t.js("document.getElementById('f').submit()");
    let nav = t.web.take_nav_requests();
    let rush_webapi::NavRequest::Load { url, .. } = &nav[0] else {
        panic!("{nav:?}");
    };
    assert_eq!(url, "https://site.test/ir?d=&c=%23000000&t=a%0D%0Ab");
}
