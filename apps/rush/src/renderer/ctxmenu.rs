//! Menu de contexto no processo da página: conta ao navegador o que há no
//! ponto (`rush_ipc::ctxmenu`) e faz o que a pessoa escolheu.

use rush_dom::NodeId;
use rush_engine::ImageDecoder;
use rush_ipc::{
    MenuAsk, MenuCmd, MenuData, MenuFile, MenuImage, MenuOrder, MAX_BODY, MAX_MENU_PIXELS,
    MAX_MENU_TEXT, MAX_URL,
};
use rush_webapi::EditCmd;

use super::*;

/// Corta em `max` bytes sem partir uma letra.
fn short(s: &str, max: usize) -> String {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

impl Renderer {
    /// O botão direito apertado fora da seleção da página a desfaz.
    pub(super) fn right_press(&mut self, x: f32, y: f32) {
        let Some(p) = self.page.as_mut() else { return };
        let at = y + p.scroll_y;
        if !p.sel_text.is_empty()
            && !p.sel_rects.iter().any(|r| r.contains(x, at))
            && clear_page_selection(p)
        {
            self.full = true;
        }
    }

    /// Pede o menu do que está em `(x, y)`: a página já pôde cancelar.
    pub(super) fn ask_menu(&mut self, x: f32, y: f32) {
        let node = self
            .page
            .as_ref()
            .and_then(|p| devtools::element_at(p, x, y));
        self.ask_menu_for(node, x, y);
    }

    fn ask_menu_for(&mut self, node: Option<NodeId>, x: f32, y: f32) {
        let mut ask = MenuAsk {
            nav: self.nav,
            x,
            y,
            ..MenuAsk::default()
        };
        if let Some(n) = node {
            ask.link = self
                .link_above(n)
                .and_then(|a| self.resolved(self.href_of(a)?))
                .filter(|u| u.len() <= MAX_URL);
            ask.image = self.image_of(n).map(|url| MenuImage {
                node: n.0,
                url: if url.len() > MAX_URL {
                    String::new()
                } else {
                    url
                },
            });
        }
        let Some(p) = self.page.as_mut() else { return };
        let mut text = p.sel_text.clone();
        if let Some(js) = p.js.as_mut() {
            let target = node.unwrap_or(NodeId::ROOT);
            let (selected, edit) = js.web().menu_state(&mut p.page, target);
            text = selected;
            ask.edit = edit;
            ask.wrong = ask
                .edit
                .filter(|e| e.write)
                .and_then(|_| js.web().spell_word(&mut p.page));
            ask.media = node.and_then(|n| js.web().menu_media(&mut p.page, n));
        }
        if let Some(m) = ask.media.as_mut().filter(|m| m.url.len() > MAX_URL) {
            m.url.clear();
        }
        let text = text.trim();
        ask.selection = (!text.is_empty()).then(|| short(text, MAX_MENU_TEXT));
        self.out.send(&ToBrowser::Menu(Box::new(ask)));
    }

    /// Tecla Menu ou `Shift+F10`.
    pub(super) fn menu_key(&mut self, m: Mods) {
        let at = self.run_js(|js, page| js.web().menu_key(page, mods(m)));
        match at {
            Some(Some((node, (x, y)))) => self.ask_menu_for(Some(node), x, y),
            // A página pôs o menu dela.
            Some(None) => {}
            None => self.ask_menu_for(None, 0.0, 0.0),
        }
    }

    fn resolved(&self, url: &str) -> Option<String> {
        self.page.as_ref()?.page.resolve(url, &*self.loader)
    }

    /// Endereço da imagem que `n` mostra.
    fn image_of(&self, n: NodeId) -> Option<String> {
        let e = self.page.as_ref()?.page.doc.element(n)?;
        let button = &*e.tag == "input"
            && e.attr("type")
                .is_some_and(|t| t.eq_ignore_ascii_case("image"));
        let src = match &*e.tag {
            "img" => rush_layout::img_key(e)?,
            "input" if button => e.attr("src")?,
            "image" => e.attr("href").or_else(|| e.attr("xlink:href"))?,
            _ => return None,
        };
        let src = src.trim();
        if src.is_empty() {
            None
        } else if src.starts_with("data:") {
            Some(src.to_string())
        } else {
            self.resolved(src)
        }
    }

    pub(super) fn menu_order(&mut self, o: MenuOrder) {
        // Escolha feita para um documento que já saiu.
        if o.nav != self.nav {
            return;
        }
        let cmd = match o.cmd {
            MenuCmd::Paste(t) => return self.paste(&t),
            MenuCmd::PasteClip(c) => return self.paste_clip(&c),
            MenuCmd::Media { node, op } => {
                self.run_js(|js, page| js.web().media_command(page, NodeId(node), op));
                return;
            }
            MenuCmd::Replace(t) => {
                self.run_js(|js, page| js.web().spell_replace(page, &t));
                return;
            }
            MenuCmd::Image { id, node, pixels } => return self.menu_image(id, node, pixels),
            MenuCmd::Undo => EditCmd::Undo,
            MenuCmd::Redo => EditCmd::Redo,
            MenuCmd::Cut => EditCmd::Cut,
            MenuCmd::Copy => EditCmd::Copy,
            MenuCmd::Delete => EditCmd::Delete,
            MenuCmd::SelectAll => EditCmd::SelectAll,
        };
        let (done, clip) = self
            .run_js(|js, page| {
                let done = js.web().edit_command(page, cmd);
                (done, js.take_clipboard())
            })
            .unwrap_or_default();
        if let Some(clip) = clip {
            self.out.send(&ToBrowser::Copy(clip));
        } else if !done {
            match cmd {
                EditCmd::Copy => {
                    self.copy_selection();
                }
                EditCmd::SelectAll => self.select_page(),
                _ => {}
            }
        }
    }

    /// Copia o texto selecionado na página; `false` se não há.
    pub(super) fn copy_selection(&self) -> bool {
        let text = self.page.as_ref().map(|p| p.sel_text.clone());
        let Some(text) = text.filter(|t| !t.is_empty()) else {
            return false;
        };
        self.out.send(&ToBrowser::Copy(text));
        true
    }

    /// Seleciona todo o texto da página.
    pub(super) fn select_page(&mut self) {
        let Some(p) = self.page.as_mut() else { return };
        ensure_text_runs(p, &self.fonts);
        if let Some((a, b)) = rush_engine::select_all_range(&p.text_runs) {
            apply_page_selection(p, a, b, &self.fonts);
            self.full = true;
        }
    }

    /// Busca a imagem de novo (vem do cache) e manda os pixels ou o arquivo.
    fn menu_image(&mut self, id: u32, node: u32, pixels: bool) {
        let node = NodeId(node);
        let known = self
            .page
            .as_ref()
            .is_some_and(|p| node.index() < p.page.doc.len());
        let url = known.then(|| self.image_of(node)).flatten();
        let (out, loader) = (self.out.clone(), self.loader.clone());
        let from = self.page.as_ref().map(|p| p.page.url.clone());
        let work = move || {
            let data = url
                .and_then(|u| fetch_image(&u, from.as_deref(), &*loader, pixels))
                .unwrap_or(MenuData::Failed);
            out.send(&ToBrowser::MenuFile(MenuFile { id, data }));
        };
        let _ = std::thread::Builder::new()
            .name("rush-menu-image".into())
            .spawn(work);
    }
}

fn fetch_image(
    url: &str,
    from: Option<&str>,
    loader: &dyn ResourceLoader,
    pixels: bool,
) -> Option<MenuData> {
    let bytes = if url.starts_with("data:") {
        rush_engine::decode_data_uri(url)?.0
    } else {
        let req = Request::subresource(url, Destination::Image, from);
        loader.request(&req).ok().filter(Response::ok)?.body
    };
    if !pixels {
        return (bytes.len() <= MAX_BODY).then_some(MenuData::File(bytes));
    }
    let decoder = rush_image::Decoder;
    if let Some((w, h)) = decoder.dimensions(&bytes).filter(|&(w, h)| w > 0 && h > 0) {
        // Grande demais para uma mensagem: reduz por igual.
        let k = (MAX_MENU_PIXELS as f64 / (f64::from(w) * f64::from(h))).sqrt();
        let fit = |side: u32| (f64::from(side) * k.min(1.0)).floor().max(1.0) as u32;
        let (width, height, rgba) = decoder.decode_rgba_scaled(&bytes, fit(w), fit(h))?;
        return Some(MenuData::Pixels {
            width,
            height,
            rgba,
        });
    }
    let img = rush_engine::svg_image(&bytes)?;
    Some(MenuData::Pixels {
        width: img.width,
        height: img.height,
        rgba: img.to_rgba8(),
    })
}

#[cfg(test)]
mod tests {
    use super::super::tests::{decode_sent, test_renderer};
    use super::*;

    const BASE: &str = "<!doctype html><style>*{margin:0;padding:0;border:0}\
        body>*{display:block;height:40px;width:300px;font-size:16px;line-height:40px}</style>";
    /// PNG de um pixel vermelho.
    const DOT: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJ\
        AAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==";

    fn right_click(r: &mut Renderer, x: f32, y: f32) {
        r.mouse_down(x, y, Button::Right, Mods::default());
        r.mouse_up(x, y, Button::Right, Mods::default());
    }

    /// O último pedido de menu (e só um) desde a última leitura.
    fn asked(sent: &Arc<Mutex<Vec<u8>>>) -> Option<MenuAsk> {
        let bytes = std::mem::take(&mut *sent.lock().unwrap());
        let mut all = decode_sent(&bytes).into_iter().filter_map(|m| match m {
            ToBrowser::Menu(a) => Some(*a),
            _ => None,
        });
        let first = all.next();
        assert!(all.next().is_none(), "um clique, um menu");
        first
    }

    fn copied(sent: &Arc<Mutex<Vec<u8>>>) -> Option<String> {
        let bytes = std::mem::take(&mut *sent.lock().unwrap());
        decode_sent(&bytes).into_iter().find_map(|m| match m {
            ToBrowser::Copy(t) => Some(t),
            _ => None,
        })
    }

    #[test]
    fn the_menu_describes_what_is_under_the_pointer() {
        let html = format!(
            "{BASE}<a href='https://a.test/x?utm_source=1'><img src='{DOT}' width=40 height=40></a>\
             <p>texto</p><input id=i value='abc'>"
        );
        for js in [true, false] {
            let (mut r, sent) = test_renderer(&html, js);
            right_click(&mut r, 10.0, 10.0);
            let a = asked(&sent).expect("menu");
            assert_eq!((a.nav, a.x, a.y), (r.nav, 10.0, 10.0));
            assert_eq!(a.link.as_deref(), Some("https://a.test/x?utm_source=1"));
            assert_eq!(a.image.expect("imagem").url, DOT);
            assert!(a.edit.is_none() && a.selection.is_none());
            right_click(&mut r, 10.0, 60.0);
            let a = asked(&sent).expect("menu");
            assert!(a.link.is_none() && a.image.is_none());
            right_click(&mut r, 10.0, 100.0);
            let edit = asked(&sent).expect("menu").edit;
            assert_eq!(edit.is_some_and(|e| e.write && e.select_all), js);
        }
    }

    #[test]
    fn the_page_can_keep_the_menu_for_itself() {
        let html = format!(
            "{BASE}<p>um</p><script>addEventListener('contextmenu', e => e.preventDefault())</script>"
        );
        let (mut r, sent) = test_renderer(&html, true);
        right_click(&mut r, 10.0, 10.0);
        assert!(asked(&sent).is_none());
        r.menu_key(Mods::default());
        assert!(asked(&sent).is_none(), "nem pela tecla");
        let shift = Mods {
            shift: true,
            ..Mods::default()
        };
        r.mouse_down(10.0, 10.0, Button::Right, shift);
        r.mouse_up(10.0, 10.0, Button::Right, shift);
        assert!(asked(&sent).is_some(), "Shift força o menu do Rush");
    }

    #[test]
    fn choices_act_on_the_selection_and_the_field() {
        let html = format!("{BASE}<p>primeiro texto</p><input id=i value='abc'>");
        let (mut r, sent) = test_renderer(&html, true);
        let nav = r.nav;
        let order = |r: &mut Renderer, cmd| r.menu_order(MenuOrder { nav, cmd });
        right_click(&mut r, 10.0, 10.0);
        asked(&sent);
        order(&mut r, MenuCmd::SelectAll);
        order(&mut r, MenuCmd::Copy);
        assert!(copied(&sent).is_some_and(|t| t.contains("primeiro texto")));
        // Dentro da seleção ela fica; fora, some.
        right_click(&mut r, 20.0, 20.0);
        assert!(asked(&sent).unwrap().selection.is_some());
        right_click(&mut r, 700.0, 500.0);
        assert!(asked(&sent).unwrap().selection.is_none());
        // Num campo, os comandos são dele.
        right_click(&mut r, 10.0, 60.0);
        asked(&sent);
        order(&mut r, MenuCmd::SelectAll);
        order(&mut r, MenuCmd::Cut);
        assert_eq!(copied(&sent).as_deref(), Some("abc"));
        order(&mut r, MenuCmd::Paste("novo".into()));
        order(&mut r, MenuCmd::SelectAll);
        order(&mut r, MenuCmd::Copy);
        assert_eq!(copied(&sent).as_deref(), Some("novo"));
        // Uma escolha para o documento anterior não vale neste.
        r.menu_order(MenuOrder {
            nav: nav + 1,
            cmd: MenuCmd::Copy,
        });
        assert_eq!(copied(&sent), None);
    }

    #[test]
    fn an_embedded_image_arrives_in_pixels_or_as_the_file() {
        struct Offline;
        impl ResourceLoader for Offline {
            fn fetch(&self, _: &str) -> Result<Resource, String> {
                Err("sem rede".into())
            }
            fn resolve(&self, _: &str, _: &str) -> Option<String> {
                None
            }
        }
        let Some(MenuData::Pixels {
            width,
            height,
            rgba,
        }) = fetch_image(DOT, None, &Offline, true)
        else {
            panic!("sem pixels");
        };
        assert_eq!((width, height, rgba.len()), (1, 1, 4));
        let Some(MenuData::File(f)) = fetch_image(DOT, None, &Offline, false) else {
            panic!("sem arquivo");
        };
        assert!(f.starts_with(b"\x89PNG"));
        let svg =
            "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='4' height='2'>\
            <rect width='4' height='2' fill='red'/></svg>";
        let Some(MenuData::Pixels {
            width,
            height,
            rgba,
        }) = fetch_image(svg, None, &Offline, true)
        else {
            panic!("sem desenho");
        };
        assert_eq!((width, height), (8, 4));
        assert_eq!(rgba[..4], [255, 0, 0, 255]);
        assert!(fetch_image("https://a.test/x.png", None, &Offline, true).is_none());
    }
}
