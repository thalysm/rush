//! `rush --drive <url> <roteiro> [largura] [altura] --isolated [--js]`:
//! conduz uma página sem janela, pelo mesmo caminho da aba (processo da
//! página, quadros vivos em processos próprios, entrada roteada e pixels
//! compostos). É como os testes dos `<iframe>` exercitam o conjunto.
//!
//! Uma ação por linha:
//!
//! ```text
//! wait MS              deixa correr
//! until TEXTO          espera o título da página conter TEXTO (até 15 s)
//! move X Y             ponteiro (px CSS da página)
//! click X Y            clique com o botão esquerdo
//! menu X Y             clique com o botão direito; diz o menu pedido
//! bclick X Y           com o lateral de voltar (`fclick`: o de avançar)
//! drag X Y X2 Y2       arrasta com o botão esquerdo
//! down X Y             aperta o botão esquerdo (`up X Y` o solta)
//! hold TECLA           aperta uma tecla e a deixa (`release TECLA` solta)
//! drop X Y CAMINHO…    solta arquivos do sistema; diz a resposta da página
//! pointer              o último ponteiro que a página pediu
//! wheel DY [DX] [ctrl] [shift]  roda (px CSS)
//! type TEXTO           digita tecla por tecla
//! key TECLA            uma tecla (`Tab`, `Shift+Tab`, `Ctrl+z`)
//! paste TEXTO          cola (`\n` quebra a linha)
//! pastehtml TEXTO      cola com `text/html`
//! pasteimg ARQUIVO     cola um PNG
//! compose TEXTO        texto provisório do IME; `commit TEXTO` o termina
//! pixel X Y            cor composta no ponto
//! frames               os quadros da aba (sem medidas)
//! kill N               derruba o processo do quadro N
//! url ENDEREÇO         navega a aba
//! fresh                recarrega sem usar o que está guardado (`Ctrl+F5`)
//! save ARQUIVO.html    salva a página, com a pasta dos arquivos dela
//! title                título da página
//! js EXPRESSÃO         avalia na página, como o console do inspetor
//! dialog accept TEXTO  os próximos `alert`/`confirm`/`prompt` são aceitos
//!                      (TEXTO responde o `prompt`)
//! dialog dismiss       voltam a ser cancelados (o padrão)
//! leave                pergunta à página se ela avisaria antes de sair
//! shot ARQUIVO         grava a página composta
//! ```

use super::*;
use rush_ipc::{Button, Disposition, Mods};

struct Drive {
    s: Session,
    title: String,
    seq: u64,
    nav: u64,
    /// Endereço do documento atual (para recarregar).
    url: String,
    loader: Arc<AppLoader>,
    out: String,
}

enum Heard {
    Title(String),
    Copy(String),
    /// A página pede outro endereço ou, sem ele, para recarregar.
    Go(Option<String>),
}

/// O endereço para onde a página pediu para ir, no lugar dela. Um envio
/// feito durante a carga vem como `Replace` (redireciona).
fn opens_here(m: &ToBrowser) -> Option<String> {
    match m {
        ToBrowser::Open {
            url,
            disposition: Disposition::Current | Disposition::Replace,
        } if crate::app::navigable(url) => Some(url.clone()),
        _ => None,
    }
}

impl Drive {
    fn run(&mut self, ms: u64) -> Result<(), String> {
        self.until(Duration::from_millis(ms), |_| false)
    }

    /// Processa mensagens até `done(título)` ou o prazo.
    fn until(&mut self, limit: Duration, done: impl Fn(&str) -> bool) -> Result<(), String> {
        let end = Instant::now() + limit;
        loop {
            if done(&self.title) {
                return Ok(());
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            let r = self.s.wait(left, |_, m| match m {
                ToBrowser::Title(t) | ToBrowser::Committed { title: t, .. } => {
                    Some(Heard::Title(t.clone()))
                }
                m if opens_here(m).is_some() => Some(Heard::Go(opens_here(m))),
                ToBrowser::Reload => Some(Heard::Go(None)),
                ToBrowser::Copy(t) => Some(Heard::Copy(t.clone())),
                m => {
                    note_ask(m);
                    None
                }
            });
            for t in std::mem::take(&mut self.s.top) {
                self.out.push_str(&format!("topo: {t}\n"));
            }
            for u in std::mem::take(&mut self.s.left) {
                self.out.push_str(&format!("janela: {u:?}\n"));
            }
            self.told_dialogs();
            match r {
                Ok(Heard::Title(t)) => self.title = t,
                Ok(Heard::Copy(t)) => self.out.push_str(&format!("copiado: {t:?}\n")),
                Ok(Heard::Go(url)) => {
                    let url = url.unwrap_or_else(|| self.url.clone());
                    self.go(&url);
                }
                Err(e) if e == "tempo esgotado" => return Ok(()),
                Err(e) => return Err(e),
            }
        }
    }

    /// Passa para a saída os diálogos que apareceram.
    fn told_dialogs(&mut self) {
        DIALOGS.with(|d| {
            for l in d.borrow_mut().iter_mut().flat_map(|d| d.seen.drain(..)) {
                self.out.push_str(&l);
            }
        });
    }

    fn go(&mut self, url: &str) {
        self.go_with(url, false);
    }

    fn go_with(&mut self, url: &str, fresh: bool) {
        self.nav += 1;
        self.title.clear();
        self.url = url.to_string();
        self.s.navigate(&self.loader, self.nav, url, fresh);
    }

    fn input(&mut self, event: InputEvent) {
        self.seq += 1;
        let seq = self.seq;
        if matches!(
            event,
            InputEvent::MouseDown { .. } | InputEvent::KeyDown { .. }
        ) {
            crate::policy::note_activation(self.s.host.id);
        }
        for event in self.s.tree.route(seq, event) {
            self.s.host.send(&ToRenderer::Input { seq, event });
        }
        self.s.with_frames(|f, _, _| f.drag_effects());
    }

    fn key(&mut self, name: &str, text: &str) {
        let (mut mods, mut key) = (Mods::default(), name);
        while let Some((m, k)) = key.split_once('+').filter(|(_, k)| !k.is_empty()) {
            match m.to_ascii_lowercase().as_str() {
                "shift" => mods.shift = true,
                "ctrl" => mods.ctrl = true,
                "alt" => mods.alt = true,
                _ => break,
            }
            key = k;
        }
        self.input(InputEvent::KeyDown {
            key: key.into(),
            code: String::new(),
            text: text.into(),
            mods,
            repeat: false,
        });
        self.input(InputEvent::KeyUp {
            key: key.into(),
            code: String::new(),
            mods,
        });
    }

    /// A página com os quadros, como a janela mostra.
    fn composed(&mut self) -> Vec<u32> {
        let (w, h) = self.s.size;
        self.s.tree.prepare();
        let mut px = self.s.px.clone();
        let all = rush_gfx::Rect::new(0.0, 0.0, w as f32, h as f32);
        self.s
            .tree
            .compose(&mut px, w as usize, (0, 0), &self.s.px, w as usize, all);
        px
    }

    /// Arquivos do sistema passam por cima de `(x, y)` e são soltos ali, como
    /// a janela faz (`app/pagedrag.rs`).
    fn drop_files<'a>(
        &mut self,
        x: f32,
        y: f32,
        paths: impl Iterator<Item = &'a str>,
    ) -> Result<(), String> {
        let files = crate::app::read_files(paths.map(Into::into).collect());
        let kinds = files.iter().map(|f| rush_ipc::DragKind {
            file: true,
            mime: f.mime.clone(),
        });
        let kinds = kinds.collect();
        self.s.tree.drag_enter(kinds, rush_ipc::Effects::ALL);
        self.input(InputEvent::MouseMove { x, y });
        self.run(200)?;
        self.s.dropped = None;
        let (button, mods) = (Button::Left, Mods::default());
        self.input(InputEvent::MouseUp { x, y, button, mods });
        let end = Instant::now() + crate::frames::PATIENCE;
        while self.s.dropped.is_none() && Instant::now() < end {
            self.run(20)?;
        }
        let v = self.s.dropped.take();
        self.out.push_str(&format!("soltou: {v:?}\n"));
        if matches!(v, Some(rush_ipc::Verdict::Take(_))) {
            self.s
                .with_frames(|f, _, root| f.drag_give(root, Vec::new(), files));
        }
        Ok(())
    }

    fn step(&mut self, line: &str) -> Result<(), String> {
        let (op, rest) = line.split_once(' ').unwrap_or((line, ""));
        let n = |i: usize| -> f32 {
            rest.split_whitespace()
                .nth(i)
                .and_then(|v| v.parse().ok())
                .unwrap_or(0.0)
        };
        match op {
            "wait" => self.run(n(0) as u64)?,
            "until" => {
                self.until(Duration::from_secs(15), |t| t.contains(rest))?;
                if !self.title.contains(rest) {
                    return Err(format!("não veio «{rest}»: título «{}»", self.title));
                }
            }
            "move" => self.input(InputEvent::MouseMove { x: n(0), y: n(1) }),
            "click" | "menu" | "bclick" | "fclick" => {
                let button = match op {
                    "menu" => Button::Right,
                    "bclick" => Button::Back,
                    "fclick" => Button::Forward,
                    _ => Button::Left,
                };
                let (x, y) = (n(0), n(1));
                let mods = Mods::default();
                self.input(InputEvent::MouseMove { x, y });
                self.input(InputEvent::MouseDown { x, y, button, mods });
                self.run(60)?;
                self.input(InputEvent::MouseUp { x, y, button, mods });
            }
            // drag x0 y0 x1 y1
            "drag" => {
                let (button, mods) = (Button::Left, Mods::default());
                let at = |k: f32| (n(0) + (n(2) - n(0)) * k, n(1) + (n(3) - n(1)) * k);
                let (x, y) = at(0.0);
                self.input(InputEvent::MouseMove { x, y });
                self.input(InputEvent::MouseDown { x, y, button, mods });
                for i in 1..=8 {
                    let (x, y) = at(i as f32 / 8.0);
                    self.input(InputEvent::MouseMove { x, y });
                    self.run(16)?;
                }
                let (x, y) = at(1.0);
                self.input(InputEvent::MouseUp { x, y, button, mods });
            }
            "down" | "up" => {
                let (x, y, button, mods) = (n(0), n(1), Button::Left, Mods::default());
                self.input(match op {
                    "down" => InputEvent::MouseDown { x, y, button, mods },
                    _ => InputEvent::MouseUp { x, y, button, mods },
                });
            }
            "hold" | "release" => {
                let (key, code) = (rest.to_string(), String::new());
                let mods = Mods::default();
                self.input(match op {
                    "hold" => InputEvent::KeyDown {
                        key,
                        code,
                        text: String::new(),
                        mods,
                        repeat: false,
                    },
                    _ => InputEvent::KeyUp { key, code, mods },
                });
            }
            "drop" => self.drop_files(n(0), n(1), rest.split_whitespace().skip(2))?,
            "pointer" => {
                let p = self.s.pointer.clone();
                self.out.push_str(&format!("ponteiro: {p}\n"));
            }
            "pastehtml" => self.input(InputEvent::PasteClip(Box::new(rush_ipc::Clip {
                text: "texto".into(),
                html: Some(rest.into()),
                image: None,
            }))),
            "pasteimg" => {
                let image = std::fs::read(rest).map_err(|e| format!("{rest}: {e}"))?;
                self.input(InputEvent::PasteClip(Box::new(rush_ipc::Clip {
                    image: Some(image),
                    ..Default::default()
                })));
            }
            "paste" => self.input(InputEvent::Paste(rest.replace("\\n", "\n"))),
            "compose" | "commit" => self.input(InputEvent::Compose {
                text: rest.into(),
                commit: op == "commit",
            }),
            // `wheel DY [DX] [ctrl|shift]`, em px CSS.
            "wheel" => {
                let has = |k: &str| rest.split_whitespace().any(|w| w == k);
                self.input(InputEvent::Wheel(rush_ipc::Wheel {
                    dx: n(1),
                    dy: n(0),
                    mods: Mods {
                        ctrl: has("ctrl"),
                        shift: has("shift"),
                        ..Mods::default()
                    },
                    ..Default::default()
                }));
            }
            "type" => {
                for c in rest.chars() {
                    let c = c.to_string();
                    self.key(&c, &c);
                }
            }
            "key" => self.key(rest, ""),
            "pixel" => {
                let px = self.composed();
                let at = n(1) as usize * self.s.size.0 as usize + n(0) as usize;
                let v = px.get(at).copied().unwrap_or(0) & 0xff_ffff;
                self.out.push_str(&format!("pixel {rest}: #{v:06x}\n"));
            }
            "frames" => self.out.push_str(&self.s.tree.outline()),
            "kill" => {
                let pid = self.s.tree.pid(n(0) as u32).ok_or("quadro sem processo")?;
                let _ = std::process::Command::new("taskkill")
                    .args(["/F", "/PID", &pid.to_string()])
                    .output();
            }
            "url" => self.go(rest),
            "fresh" => {
                let url = self.url.clone();
                self.go_with(&url, true);
            }
            // save ARQUIVO.html (grava também a pasta dele)
            "save" => {
                let mut w = crate::savepage::Writer::new(std::path::Path::new(rest));
                let dir = w.folder();
                let order = rush_ipc::SavePage { id: 1, dir };
                self.s.host.send(&ToRenderer::SavePage(order));
                let html = self.s.wait(Duration::from_secs(30), |_, m| match m {
                    ToBrowser::SavedPage(f) if f.name.is_empty() => Some(Ok(f.data.clone())),
                    ToBrowser::SavedPage(f) => w.file(&f.name, &f.data).err().map(Err),
                    _ => None,
                })?;
                let saved = html.and_then(|h| std::fs::write(w.path(), h));
                saved.map_err(|e| format!("{rest}: {e}"))?;
            }
            "title" => self.out.push_str(&format!("título: {}\n", self.title)),
            "js" => {
                let cmd = crate::json::Json::obj()
                    .with("id", 1u64)
                    .with("method", "Runtime.evaluate")
                    .with("params", crate::json::Json::obj().with("expr", rest));
                self.s.host.send(&ToRenderer::Devtools(cmd.to_compact()));
                // A página pode navegar enquanto a resposta não vem.
                let mut left = None;
                let r = self.s.wait(Duration::from_secs(30), |_, m| match m {
                    ToBrowser::Devtools(t) if t.contains("\"id\":1") => Some(t.clone()),
                    m => {
                        left = opens_here(m).or(left.take());
                        None
                    }
                })?;
                if let Some(url) = left {
                    self.go(&url);
                }
                self.told_dialogs();
                self.out.push_str(&format!("js: {r}\n"));
            }
            "dialog" => {
                let (how, text) = rest.split_once(' ').unwrap_or((rest, ""));
                let accept = match how {
                    "accept" => Some(text.to_string()),
                    "dismiss" => None,
                    _ => return Err("use accept ou dismiss".into()),
                };
                DIALOGS.with(|d| {
                    if let Some(d) = d.borrow_mut().as_mut() {
                        d.accept = accept;
                    }
                });
            }
            "leave" => {
                let mut block = false;
                if self.s.host.guards_exit() {
                    self.s.host.send(&ToRenderer::BeforeUnload(1));
                    block = self.s.wait(Duration::from_secs(10), |_, m| match m {
                        ToBrowser::BeforeUnloadDone { block, .. } => Some(*block),
                        _ => None,
                    })?;
                }
                self.told_dialogs();
                let what = if block { "avisa" } else { "livre" };
                self.out.push_str(&format!("saída: {what}\n"));
            }
            "shot" => {
                let px = self.composed();
                let (w, h) = self.s.size;
                std::fs::write(rest, encode_png(&px, w, h)).map_err(|e| format!("{rest}: {e}"))?;
            }
            _ => return Err(format!("ação desconhecida: {op}")),
        }
        Ok(())
    }
}

pub fn drive(args: &[String]) -> Result<String, String> {
    let mut args = args.to_vec();
    let iso = args_iso(&mut args);
    let js = crate::js::ShotOptions::take(&mut args).on;
    let usage = "uso: rush --drive <url> <roteiro> [largura] [altura] --isolated [--js]";
    let url = args.first().ok_or(usage)?.clone();
    let path = args.get(1).ok_or(usage)?;
    let script = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let w = args.get(2).and_then(|v| v.parse().ok()).unwrap_or(800);
    let h = args.get(3).and_then(|v| v.parse().ok()).unwrap_or(600);
    let loader = Arc::new(AppLoader::shared());
    DIALOGS.with(|d| *d.borrow_mut() = Some(Dialogs::default()));
    let mut s = Session::open(iso, loader.clone(), js)?;
    s.resize(w, h, 1.0);
    s.navigate(&loader, 1, &url, false);
    let mut d = Drive {
        s,
        title: String::new(),
        seq: 0,
        nav: 1,
        url,
        loader,
        out: String::new(),
    };
    for line in script.lines().map(str::trim_end) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Err(e) = d.step(line) {
            return Err(format!("{line}: {e}\n{}", d.out));
        }
    }
    Ok(d.out)
}
