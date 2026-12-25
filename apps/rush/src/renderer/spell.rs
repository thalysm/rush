//! O corretor no processo da página: manda ao navegador os textos a
//! conferir (`rush_ipc::spell`) e entrega a resposta à página.

use rush_ipc::{SpellAsk, SpellReply};

use super::*;

impl Renderer {
    /// Uma vez por volta do laço.
    pub(super) fn spell_tick(&mut self) {
        self.spell_due = None;
        let Some(p) = self.page.as_mut() else { return };
        let Some(js) = p.js.as_mut() else { return };
        // Os campos das páginas do Rush são de endereços e ajustes.
        let on = self.cfg.spell && !p.page.url.starts_with("about:");
        js.web().set_spellcheck(&mut p.page, on);
        let (ask, wake) = js.web().spell_poll(&mut p.page);
        self.spell_due = wake;
        if let Some((id, items)) = ask {
            self.out.send(&ToBrowser::Spell(SpellAsk { id, items }));
        }
    }

    pub(super) fn spelled(&mut self, r: SpellReply) {
        self.run_js(|js, page| js.web().spell_answer(page, r.id, &r.bad));
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{decode_sent, test_renderer};
    use super::*;
    use rush_ipc::{MenuCmd, MenuOrder, SpellText};

    const HTML: &str = "<!doctype html><html lang=pt-BR><style>*{margin:0;padding:0;border:0}\
        body>*{display:block;height:40px;width:300px;font-size:16px;line-height:40px}</style>\
        <textarea id=t>um errro</textarea>\
        <input id=p type=password value='segredo'>\
        <div id=r contenteditable>texto <b>er</b>rado e <i lang=en>wrng</i></div>\
        <input id=n spellcheck=false value='errro'>\
        <input id=u autocomplete=username value='errro'>\
        <script>window.kinds = []; addEventListener('input', e => kinds.push(e.inputType))</script>";

    fn asked(r: &mut Renderer, sent: &Arc<Mutex<Vec<u8>>>) -> Option<(u32, Vec<SpellText>)> {
        r.spell_tick();
        std::thread::sleep(Duration::from_millis(320));
        r.spell_tick();
        let bytes = std::mem::take(&mut *sent.lock().unwrap());
        decode_sent(&bytes).into_iter().find_map(|m| match m {
            ToBrowser::Spell(a) => Some((a.id, a.items)),
            _ => None,
        })
    }

    fn click(r: &mut Renderer, y: f32, b: Button) {
        r.mouse_down(12.0, y, b, Mods::default());
        r.mouse_up(12.0, y, b, Mods::default());
    }

    #[test]
    fn only_prose_is_checked_and_each_part_in_its_language() {
        let (mut r, sent) = test_renderer(HTML, true);
        r.cfg.spell = true;
        assert!(asked(&mut r, &sent).is_none(), "sem foco, nada sai");
        click(&mut r, 20.0, Button::Left);
        let (_, items) = asked(&mut r, &sent).expect("área de texto");
        assert_eq!(items.len(), 1);
        assert_eq!((&*items[0].text, &*items[0].lang), ("um errro", "pt-BR"));
        assert!(!items[0].own, "o idioma é do documento");
        for y in [60.0, 140.0, 180.0] {
            r.spell_tick();
            click(&mut r, y, Button::Left);
            assert!(asked(&mut r, &sent).is_none(), "campo em {y}");
        }
        let (mut r, sent) = test_renderer(HTML, true);
        r.cfg.spell = true;
        click(&mut r, 100.0, Button::Left);
        let (id, items) = asked(&mut r, &sent).expect("texto rico");
        let all: Vec<_> = items.iter().map(|i| (&*i.text, &*i.lang, i.own)).collect();
        assert_eq!(
            all,
            [
                ("texto ", "pt-BR", false),
                ("er", "pt-BR", false),
                ("rado e ", "pt-BR", false),
                ("wrng", "en", true)
            ]
        );
        // `er` e `rado` são uma palavra só: não se julga cada metade.
        let bad = vec![vec![], vec![(0, 2)], vec![(0, 4)], vec![(0, 4)]];
        r.spelled(SpellReply { id, bad });
        let marks = rush_style::fields::misspelled().expect("marcas");
        assert_eq!(marks.values().flatten().count(), 1);
        rush_style::fields::reset();
    }

    #[test]
    fn a_choice_from_the_menu_replaces_the_word() {
        let (mut r, sent) = test_renderer(HTML, true);
        r.cfg.spell = true;
        click(&mut r, 20.0, Button::Left);
        let (id, _) = asked(&mut r, &sent).expect("pedido");
        r.spelled(SpellReply {
            id: id + 1,
            bad: vec![vec![(0, 2)]],
        });
        assert!(rush_style::fields::misspelled().is_none(), "outro pedido");
        r.spelled(SpellReply {
            id,
            bad: vec![vec![(3, 8)]],
        });
        // O clique direito perto do começo está em "um": sem sugestão.
        click(&mut r, 20.0, Button::Right);
        let menu = |sent: &Arc<Mutex<Vec<u8>>>| {
            let bytes = std::mem::take(&mut *sent.lock().unwrap());
            decode_sent(&bytes).into_iter().find_map(|m| match m {
                ToBrowser::Menu(a) => Some(*a),
                _ => None,
            })
        };
        assert!(menu(&sent).expect("menu").wrong.is_none());
        r.mouse_down(45.0, 20.0, Button::Right, Mods::default());
        r.mouse_up(45.0, 20.0, Button::Right, Mods::default());
        let w = menu(&sent).expect("menu").wrong.expect("palavra");
        assert_eq!((&*w.word, &*w.lang, w.own), ("errro", "pt-BR", false));
        let nav = r.nav;
        let cmd = MenuCmd::Replace("erro".into());
        r.menu_order(MenuOrder { nav, cmd });
        let value = |r: &mut Renderer| {
            r.run_js(|js, page| js.web().eval(page, "t.value + '|' + kinds"))
                .map(|v| format!("{v:?}"))
                .unwrap_or_default()
        };
        assert!(value(&mut r).contains("um erro|insertReplacementText"));
        assert!(rush_style::fields::misspelled().is_none());
        r.menu_order(MenuOrder {
            nav,
            cmd: MenuCmd::Undo,
        });
        assert!(value(&mut r).contains("um errro|"));
        rush_style::fields::reset();
    }
}
