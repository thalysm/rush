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

const PLAIN: Modifiers = Modifiers {
    shift: false,
    ctrl: false,
    alt: false,
    meta: false,
};

const FRUIT: &str = "<select id=a><optgroup label=Frutas><option value=m>Maçã<option value=b>Banana\
    <option value=u disabled>Uva</optgroup><optgroup label=Fora disabled><option value=x>Xis</optgroup>\
    <option value=t>Batata</select>";

#[test]
fn a_select_opens_a_menu() {
    let mut t = T::new(FRUIT);
    t.click(10.0, 10.0);
    let ask = t.web.take_picker().expect("o clique abre o menu");
    assert_eq!(ask.kind, "select");
    let rows: Vec<String> = ask
        .options
        .iter()
        .map(|o| {
            let mark = |on: bool, c: &'static str| if on { c } else { "" };
            format!(
                "{}{}{}{}{}",
                mark(o.group, "#"),
                mark(o.inside, ">"),
                mark(o.disabled, "-"),
                mark(o.selected, "*"),
                o.label
            )
        })
        .collect();
    assert_eq!(
        rows,
        ["#-Frutas", ">*Maçã", ">Banana", ">-Uva", "#-Fora", ">-Xis", "Batata"]
    );
    let banana = ask.options[2].id.to_string();
    t.web.picker_value(&mut t.page, ask.node, &banana, true);
    assert_eq!(t.log(), "input:b change:b");
    // Escolher de novo a mesma não avisa; uma desabilitada não vale.
    t.web.picker_value(&mut t.page, ask.node, &banana, true);
    let grape = ask.options[3].id.to_string();
    t.web.picker_value(&mut t.page, ask.node, &grape, true);
    assert_eq!((t.log(), t.value()), (String::new(), "b".into()));
    // A página que cuida do clique não tem menu.
    t.js("a.addEventListener('mousedown', e => e.preventDefault())");
    t.click(10.0, 10.0);
    assert!(t.web.take_picker().is_none());
}

#[test]
fn a_closed_select_answers_to_the_keyboard() {
    let mut t = T::new(FRUIT);
    t.js("a.focus()");
    t.keys("ArrowUp");
    assert_eq!(t.log(), "", "não dá a volta");
    t.keys("ArrowDown ArrowDown");
    assert_eq!(t.log(), "input:b change:b input:t change:t");
    t.keys("Home End");
    assert_eq!(t.log(), "input:m change:m input:t change:t");
    // "ba" acha a Banana; "bat", a Batata. O espaço no meio da busca é letra.
    t.kind("ba");
    assert_eq!(t.value(), "b");
    t.kind("t");
    assert_eq!(t.value(), "t");
    let alt = Modifiers { alt: true, ..PLAIN };
    for (k, m) in [("F4", PLAIN), ("ArrowDown", alt)] {
        t.key(k, m);
        assert!(t.web.take_picker().is_some(), "{k}");
    }
}

#[test]
fn a_list_selects_with_mouse_and_keys() {
    let mut t = T::new(
        "<select id=a multiple size=5><option>1<option>2<option disabled>3<option>4<option>5</select>",
    );
    t.js("window.now = () => [...a.selectedOptions].map(o => o.text).join('')");
    let at = |t: &mut T, n: usize| -> (f32, f32) {
        let r = t.js(&format!(
            "(r => r.x + 5 + ',' + (r.y + r.height / 2))(a.options[{n}].getBoundingClientRect())"
        ));
        let (x, y) = r.split_once(',').unwrap();
        (x.parse().unwrap(), y.parse().unwrap())
    };
    let click = |t: &mut T, n: usize, m: Modifiers| {
        let (x, y) = at(t, n);
        t.web.click(&mut t.page, x, y, Button::Left, m);
        t.layout();
        t.js("now()")
    };
    assert_eq!(click(&mut t, 1, PLAIN), "2");
    assert_eq!(t.log(), "input:2 change:2");
    assert_eq!(click(&mut t, 4, CTRL), "25");
    assert_eq!(click(&mut t, 1, CTRL), "5");
    assert_eq!(click(&mut t, 0, PLAIN), "1");
    assert_eq!(click(&mut t, 3, SHIFT), "124", "a desabilitada fica fora");
    assert_eq!(click(&mut t, 2, PLAIN), "124");
    assert!(t.web.take_picker().is_none(), "lista não tem menu");
    t.log();
    t.keys("End");
    assert_eq!(t.js("now()"), "5");
    t.key("ArrowUp", SHIFT);
    assert_eq!(t.js("now()"), "45");
    t.key("a", CTRL);
    assert_eq!(t.js("now()"), "1245");
    // Sem nada marcado, a lista não escolhe a primeira.
    assert_eq!(
        t.js("a.innerHTML = '<option>x'; a.multiple = false; a.size = 3; a.selectedIndex"),
        "-1"
    );
}

#[test]
fn a_disabled_fieldset_turns_its_controls_off() {
    let mut t = T::new(
        "<form id=f><fieldset disabled><legend><input name=l value=1 id=l></legend>\
         <input id=a name=a value=2><button id=b>x</button></fieldset></form>",
    );
    t.js("window.n = 0; b.onclick = () => n++; b.click()");
    assert_eq!(t.js("n"), "0");
    assert_eq!(t.js("a.focus(); document.activeElement.id"), "");
    assert_eq!(t.js("l.focus(); document.activeElement.id"), "l");
    assert_eq!(t.js("new URLSearchParams(new FormData(f)) + ''"), "l=1");
    assert_eq!(
        t.js("[a, l].map(e => e.matches(':disabled')) + ' ' + a.disabled"),
        "true,false false"
    );
    t.js("document.querySelector('fieldset').disabled = false; a.focus()");
    t.kind("9");
    assert_eq!(t.log(), "input:29");
}

#[test]
fn state_is_apart_from_the_attribute_and_reset_brings_it_back() {
    let mut t = T::new(
        "<form id=f><input id=a value=x><input type=checkbox id=c checked><input type=checkbox id=d>\
         <select id=s><option>1<option selected>2<option>3</select>\
         <select id=m multiple><option selected>1<option>2</select></form>",
    );
    t.js(
        "window.see = () => [a.value, c.checked, d.checked, s.value, m.options[0].selected,\
         m.options[1].selected].join(); window.first = f.innerHTML",
    );
    assert_eq!(t.js("see()"), "x,true,false,2,true,false");
    t.js("c.checked = false; d.click(); s.value = '3'; m.options[1].selected = true; a.focus()");
    assert_eq!(t.js("see()"), "x,false,true,3,true,true");
    assert_eq!(t.js("first == f.innerHTML"), "true", "o HTML não muda");
    assert_eq!(
        t.js("[c, d].map(e => e.matches(':checked') + '' + e.matches('[checked]')).join()"),
        "falsetrue,truefalse"
    );
    // O que já mudou não segue mais o atributo; o clone leva o estado.
    t.js("c.setAttribute('checked', '')");
    assert_eq!(t.js("c.checked + '' + d.cloneNode().checked"), "falsetrue");
    t.kind("y");
    t.js("f.reset()");
    assert_eq!(t.js("see()"), "x,true,false,2,true,false");
    t.js("d.setAttribute('checked', '')");
    assert_eq!(t.js("d.checked + ''"), "true", "volta a seguir o atributo");
}

#[test]
fn only_what_can_have_focus_gets_it() {
    let mut t = T::new(
        "<input id=a><div id=d>x</div><div id=e tabindex=-1>x</div><p hidden><button id=h>h</button></p>\
         <details><summary id=s>s</summary></details><div id=host></div>",
    );
    t.js("window.at = e => (a.focus(), e.focus(), document.activeElement.id)");
    for (id, to) in [("d", "a"), ("e", "e"), ("h", "a"), ("s", "s")] {
        assert_eq!(t.js(&format!("at({id})")), to, "{id}");
    }
    t.js("host.attachShadow({mode: 'open', delegatesFocus: true}).innerHTML = '<b>x</b><input id=i>'");
    assert_eq!(t.js("at(host) + host.shadowRoot.activeElement.id"), "hosti");
}

/// Os `id` que casam `sel`.
fn hits(t: &mut T, sel: &str) -> String {
    t.js(&format!(
        "Array.from(document.querySelectorAll('{sel}'), e => e.id).join()"
    ))
}

#[test]
fn field_states_match_selectors() {
    let mut t = T::new(
        "<style>input:invalid { color: rgb(255, 0, 0) } form:valid { color: rgb(0, 128, 0) }
         input:user-invalid { outline-width: 3px; outline-style: solid }</style>
         <form id=f><fieldset id=s><input id=a required><input id=m type=email value=x>
         <input id=n type=number min=3 value=1><input id=p pattern=[0-9]+ value=a>
         <input id=o value=x disabled required></fieldset>
         <input id=c type=checkbox checked><input id=r type=radio name=g><button id=b>ok</button>
         <button id=b2>ok</button></form><progress id=g></progress>",
    );
    assert_eq!(hits(&mut t, ":invalid"), "f,s,a,m,n,p");
    assert_eq!(hits(&mut t, "input:valid, button:valid"), "c,r,b,b2");
    assert_eq!(hits(&mut t, ":indeterminate"), "r,g");
    assert_eq!(hits(&mut t, ":default"), "c,b");
    assert_eq!(hits(&mut t, ":user-invalid"), "");
    assert_eq!(t.js("getComputedStyle(a).color"), "rgb(255, 0, 0)");
    t.js("a.value = 'z'; m.value = 'a@b.co'; n.value = 4; p.value = '12'; c.indeterminate = true");
    assert_eq!(hits(&mut t, ":invalid"), "");
    assert_eq!(hits(&mut t, ":indeterminate"), "c,r,g");
    assert_eq!(t.js("getComputedStyle(a).color"), "rgb(0, 0, 0)");
    assert_eq!(t.js("getComputedStyle(f).color"), "rgb(0, 128, 0)");
    assert_eq!(
        t.js("a.setCustomValidity('x'); [a.matches(':invalid'), a.validity.customError, a.validationMessage].join()"),
        "true,true,x"
    );
    // Só depois de tentar enviar os erros são da pessoa.
    t.js("a.setCustomValidity(''); a.value = ''; b.click()");
    assert_eq!(hits(&mut t, ":user-invalid"), "a");
    assert_eq!(t.js("getComputedStyle(a).outlineWidth"), "3px");
    t.js("f.reset()");
    assert_eq!(hits(&mut t, ":user-invalid"), "");
    // O valor de fábrica continua no atributo, e é a base do passo.
    assert_eq!(
        t.js("n.value = 4; [n.getAttribute('value'), n.validity.stepMismatch].join()"),
        "1,false"
    );
    t.js("n.removeAttribute('min'); n.setAttribute('value', '1.5')");
    assert_eq!(
        t.js("[n.value, n.matches(':invalid'), getComputedStyle(n).color].join('|')"),
        "4|true|rgb(255, 0, 0)"
    );
    t.js("n.value = 4.5");
    assert_eq!(t.js("getComputedStyle(n).color"), "rgb(0, 0, 0)");
    // `minlength` só pesa no que a pessoa digitou, e o erro só aparece
    // quando ela sai do campo.
    t.js("a.minLength = 3; a.value = 'x'");
    assert_eq!(t.js("a.matches(':valid')"), "true");
    t.js("a.value = ''; a.focus()");
    t.kind("ab");
    assert_eq!(
        t.js("[a.matches(':invalid'), a.matches(':user-invalid')].join()"),
        "true,false"
    );
    t.js("a.blur()");
    assert_eq!(
        t.js("[a.validity.tooShort, a.matches(':user-invalid')].join()"),
        "true,true"
    );
    t.js("a.value = 'x'");
    assert_eq!(
        t.js("a.matches(':valid')"),
        "true",
        "o texto novo é da página"
    );
}

#[test]
fn language_direction_definition_and_parts() {
    let mut t = T::new(
        "<style>x-a::part(k) { color: rgb(255, 0, 0) } x-a::part(k):hover { color: rgb(0, 0, 255) }
         x-a:defined { top: 1px }</style><p id=a lang=pt-BR><b id=b>x</b><i id=i lang=en>y</i></p>
         <div id=d dir=rtl><b id=e>x</b><input id=j dir=ltr></div><x-a id=x></x-a>",
    );
    assert_eq!(hits(&mut t, "body :lang(pt)"), "a,b");
    assert_eq!(hits(&mut t, "body :lang(\\\"en-US\\\", en)"), "i");
    assert_eq!(hits(&mut t, "body :dir(rtl)"), "d,e");
    assert_eq!(hits(&mut t, "x-a:not(:defined)"), "x");
    t.js("x.attachShadow({ mode: 'open' }).innerHTML = '<b part=\"k z\">x</b>'");
    let color = "getComputedStyle(x.shadowRoot.firstChild).color";
    assert_eq!(t.js(color), "rgb(255, 0, 0)");
    t.js("x.shadowRoot.firstChild.setAttribute('part', 'z')");
    assert_eq!(t.js(color), "rgb(0, 0, 0)");
    t.js("customElements.define('x-a', class extends HTMLElement {})");
    assert_eq!(hits(&mut t, "x-a:defined"), "x");
    assert_eq!(t.js("CSS.supports('selector(a::part(b))')"), "true");
}

#[test]
fn boxes_and_lists_chosen_by_the_person_count_as_typed() {
    let mut t = T::new(
        "<style>*{margin:0}</style><input type=checkbox id=a style='display:block;width:20px;height:20px'>\
         <select id=s><option>um<option>dois</select>",
    );
    t.js("a.checked = true; a.checked = false; a.click(); s.value = 'dois'");
    assert!(!t.web.has_typed(), "o que o JS marca não conta");
    t.js("a.checked = false; s.value = 'um'");
    t.click(10.0, 10.0);
    assert_eq!(t.js("a.checked + ''"), "true");
    assert!(t.web.has_typed());
    t.click(10.0, 10.0);
    assert!(!t.web.has_typed(), "desmarcada de novo");
    t.js("s.focus()");
    t.keys("ArrowDown");
    assert_eq!(t.js("s.value"), "dois");
    assert!(t.web.has_typed());
}

/// O navegador só deixa de pôr a aba para dormir pelo que a pessoa
/// digitou e ainda está ali.
#[test]
fn typed_text_is_noticed_until_it_is_sent_or_cleared() {
    let mut t = T::new("<input id=a value=padrao><p id=p>");
    t.js("a.value = 'posto pela página'");
    assert!(!t.web.has_typed(), "valor posto pelo JS não conta");
    t.js("a.value = 'padrao'; a.focus()");
    t.kind("x");
    assert!(t.web.has_typed());
    // A conversa enviada limpa o campo.
    t.js("a.value = ''");
    assert!(!t.web.has_typed());
    t.kind("de novo");
    assert!(t.web.has_typed());
    t.js("a.remove()");
    assert!(!t.web.has_typed(), "o campo saiu da página");

    let mut t = T::new("<textarea id=a>oi</textarea>");
    t.js("a.focus()");
    t.kind("!");
    assert!(t.web.has_typed());

    let mut t = T::new("<div id=a contenteditable></div>");
    t.js("a.focus()");
    t.kind("nota");
    assert!(t.web.has_typed());
    t.js("a.textContent = ''");
    assert!(!t.web.has_typed());
}
