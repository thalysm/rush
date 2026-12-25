//! Atalhos de teclado remapeáveis: a tabela de ações do navegador, os
//! atalhos padrão, a leitura e escrita de combinações (`"Ctrl+Shift+T"`) e a
//! validação de conflitos.
//!
//! Ficam de fora da tabela (fixos) as teclas de edição do campo de
//! endereço, `Esc`, `Ctrl+1..9`, as teclas "Voltar"/"Avançar" do teclado e
//! `F3` com a busca aberta.

use winit::keyboard::{Key, ModifiersState, NamedKey};

/// Ações que podem ter atalho.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    FocusAddress,
    NextArea,
    PrevArea,
    NewTab,
    ReopenTab,
    CloseTab,
    NextTab,
    PrevTab,
    Back,
    Forward,
    Reload,
    ReloadFresh,
    SavePage,
    OpenFile,
    Home,
    Find,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    ToggleCompact,
    Bookmark,
    Settings,
    History,
    Downloads,
    Bookmarks,
    MuteTab,
    ClearData,
    Passwords,
    NextWorkspace,
    PrevWorkspace,
    Fullscreen,
    Print,
    Devtools,
    Reader,
    Screenshot,
    NewWindow,
    NewPrivateWindow,
    CloseWindow,
    MainMenu,
    SearchTabs,
    ViewSource,
}

/// Ação, chave no `settings.json`, nome na interface e atalhos padrão.
pub const ACTIONS: &[(Action, &str, &str, &[&str])] = &[
    (
        Action::FocusAddress,
        "focus_address",
        "Ir para a barra de endereço",
        &["Ctrl+L"],
    ),
    (
        Action::NextArea,
        "next_area",
        "Próxima área da janela",
        &["F6"],
    ),
    (
        Action::PrevArea,
        "prev_area",
        "Área anterior da janela",
        &["Shift+F6"],
    ),
    (Action::NewTab, "new_tab", "Nova aba", &["Ctrl+T"]),
    (
        Action::ReopenTab,
        "reopen_tab",
        "Reabrir aba fechada",
        &["Ctrl+Shift+T"],
    ),
    (Action::CloseTab, "close_tab", "Fechar aba", &["Ctrl+W"]),
    (Action::NextTab, "next_tab", "Próxima aba", &["Ctrl+Tab"]),
    (
        Action::PrevTab,
        "prev_tab",
        "Aba anterior",
        &["Ctrl+Shift+Tab"],
    ),
    (Action::Back, "back", "Voltar", &["Alt+Left"]),
    (Action::Forward, "forward", "Avançar", &["Alt+Right"]),
    (Action::Reload, "reload", "Recarregar", &["F5", "Ctrl+R"]),
    (
        Action::ReloadFresh,
        "reload_fresh",
        "Recarregar sem usar o que está guardado",
        &["Ctrl+F5", "Ctrl+Shift+R", "Shift+F5"],
    ),
    (Action::SavePage, "save_page", "Salvar página", &["Ctrl+S"]),
    (Action::OpenFile, "open_file", "Abrir arquivo", &["Ctrl+O"]),
    (Action::Home, "home", "Página inicial", &["Alt+Home"]),
    (Action::Find, "find", "Localizar na página", &["Ctrl+F"]),
    (
        Action::ZoomIn,
        "zoom_in",
        "Aumentar o zoom",
        &["Ctrl+=", "Ctrl+Plus"],
    ),
    (Action::ZoomOut, "zoom_out", "Diminuir o zoom", &["Ctrl+-"]),
    (Action::ZoomReset, "zoom_reset", "Zoom normal", &["Ctrl+0"]),
    (
        Action::ToggleCompact,
        "toggle_compact",
        "Modo compacto",
        &["Ctrl+B"],
    ),
    (
        Action::Bookmark,
        "bookmark",
        "Favoritar a página",
        &["Ctrl+D"],
    ),
    (Action::Settings, "settings", "Configurações", &["Ctrl+,"]),
    (Action::History, "history", "Histórico", &["Ctrl+H"]),
    (Action::Downloads, "downloads", "Downloads", &["Ctrl+J"]),
    (
        Action::Bookmarks,
        "bookmarks",
        "Gerenciador de favoritos",
        &["Ctrl+Shift+O"],
    ),
    (
        Action::MuteTab,
        "mute_tab",
        "Silenciar a aba",
        &["Ctrl+Shift+M"],
    ),
    (
        Action::ClearData,
        "clear_data",
        "Limpar dados de navegação",
        &["Ctrl+Shift+Delete"],
    ),
    (
        Action::Passwords,
        "passwords",
        "Senhas e endereços",
        &["Ctrl+Shift+L"],
    ),
    (
        Action::NextWorkspace,
        "next_workspace",
        "Próximo espaço",
        &["Ctrl+Alt+Right"],
    ),
    (
        Action::PrevWorkspace,
        "prev_workspace",
        "Espaço anterior",
        &["Ctrl+Alt+Left"],
    ),
    (Action::Fullscreen, "fullscreen", "Tela cheia", &["F11"]),
    (Action::Print, "print", "Imprimir", &["Ctrl+P"]),
    (
        Action::Devtools,
        "devtools",
        "Ferramentas de desenvolvedor",
        &["F12", "Ctrl+Shift+I"],
    ),
    (Action::Reader, "reader", "Modo leitura", &["F9"]),
    (
        Action::Screenshot,
        "screenshot",
        "Capturar tela",
        &["Ctrl+Shift+S"],
    ),
    (Action::NewWindow, "new_window", "Nova janela", &["Ctrl+N"]),
    (
        Action::NewPrivateWindow,
        "new_private_window",
        "Nova janela privada",
        &["Ctrl+Shift+N"],
    ),
    (
        Action::CloseWindow,
        "close_window",
        "Fechar janela",
        &["Ctrl+Shift+W"],
    ),
    (Action::MainMenu, "main_menu", "Menu principal", &["Alt+F"]),
    (
        Action::SearchTabs,
        "search_tabs",
        "Buscar abas",
        &["Ctrl+Shift+A"],
    ),
    (
        Action::ViewSource,
        "view_source",
        "Ver código-fonte",
        &["Ctrl+U"],
    ),
];

impl Action {
    pub fn key(self) -> &'static str {
        ACTIONS.iter().find(|a| a.0 == self).map_or("", |a| a.1)
    }

    pub fn label(self) -> &'static str {
        ACTIONS.iter().find(|a| a.0 == self).map_or("", |a| a.2)
    }

    pub fn from_key(k: &str) -> Option<Action> {
        ACTIONS.iter().find(|a| a.1 == k).map(|a| a.0)
    }
}

/// Uma combinação de teclas. `key` já normalizado: letras maiúsculas,
/// `Plus` para "+", nomes como `Tab`, `F5`, `Left`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Chord {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: String,
}

/// Teclas com nome aceitas num atalho.
const NAMED: &[&str] = &[
    "Tab",
    "Enter",
    "Space",
    "Backspace",
    "Delete",
    "Insert",
    "Home",
    "End",
    "PageUp",
    "PageDown",
    "Left",
    "Right",
    "Up",
    "Down",
    "F1",
    "F2",
    "F3",
    "F4",
    "F5",
    "F6",
    "F7",
    "F8",
    "F9",
    "F10",
    "F11",
    "F12",
];

fn norm_key(k: &str) -> Option<String> {
    if k.is_empty() {
        return None;
    }
    if let Some(n) = NAMED.iter().find(|n| n.eq_ignore_ascii_case(k)) {
        return Some(n.to_string());
    }
    if k.eq_ignore_ascii_case("plus") || k == "+" {
        return Some("Plus".into());
    }
    let mut chars = k.chars();
    let c = chars.next()?;
    if chars.next().is_some() || c.is_control() || c.is_whitespace() {
        return None;
    }
    Some(c.to_uppercase().collect())
}

impl Chord {
    /// Lê `"Ctrl+Shift+T"` (ordem dos modificadores livre).
    pub fn parse(s: &str) -> Option<Chord> {
        let mut c = Chord {
            ctrl: false,
            alt: false,
            shift: false,
            key: String::new(),
        };
        let s = s.trim();
        // "Ctrl++" (o "+" como tecla) vira "Ctrl+Plus".
        let fixed;
        let s = if let Some(head) = s.strip_suffix("++") {
            fixed = format!("{head}+Plus");
            fixed.as_str()
        } else {
            s
        };
        let parts: Vec<&str> = s.split('+').map(str::trim).collect();
        let (last, mods) = parts.split_last()?;
        for m in mods {
            match m.to_ascii_lowercase().as_str() {
                "ctrl" | "control" | "cmd" => c.ctrl = true,
                "alt" | "option" => c.alt = true,
                "shift" => c.shift = true,
                _ => return None,
            }
        }
        c.key = norm_key(last)?;
        Some(c)
    }

    /// Texto canônico (`Ctrl+Alt+Shift+Tecla`).
    pub fn format(&self) -> String {
        let mut s = String::new();
        if self.ctrl {
            s.push_str("Ctrl+");
        }
        if self.alt {
            s.push_str("Alt+");
        }
        if self.shift {
            s.push_str("Shift+");
        }
        s.push_str(&self.key);
        s
    }

    /// Tecla de função (dispensa modificador).
    fn is_function_key(&self) -> bool {
        self.key.len() >= 2
            && self.key.starts_with('F')
            && self.key[1..].bytes().all(|b| b.is_ascii_digit())
    }

    /// Por que esta combinação não serve como atalho (`None`: serve).
    pub fn problem(&self) -> Option<&'static str> {
        if !self.ctrl && !self.alt && !self.is_function_key() {
            return Some("use Ctrl ou Alt (ou uma tecla F1–F12): sem eles, a tecla é digitada");
        }
        // Edição de texto e as abas por número continuam fixas.
        if self.ctrl && !self.alt && !self.shift {
            if matches!(self.key.as_str(), "C" | "V" | "X" | "A" | "Z" | "Y") {
                return Some("reservado para copiar, colar, desfazer e selecionar");
            }
            if self.key.len() == 1 && matches!(self.key.as_bytes()[0], b'1'..=b'9') {
                return Some("reservado para ir à aba pelo número");
            }
        }
        if self.alt && !self.ctrl && self.key == "F4" {
            return Some("reservado pelo sistema para fechar a janela");
        }
        None
    }
}

/// Combinação de uma tecla do winit com os modificadores. `None` para teclas
/// soltas de modificador e o que não vira atalho.
pub fn chord_of(key: &Key, mods: ModifiersState) -> Option<Chord> {
    let k = match key {
        Key::Character(c) => {
            let s = c.as_str();
            // Com Shift, alguns teclados dão o símbolo de cima ("+" no "=").
            norm_key(s)?
        }
        Key::Named(n) => match n {
            NamedKey::Tab => "Tab".into(),
            NamedKey::Enter => "Enter".into(),
            NamedKey::Space => "Space".into(),
            NamedKey::Backspace => "Backspace".into(),
            NamedKey::Delete => "Delete".into(),
            NamedKey::Insert => "Insert".into(),
            NamedKey::Home => "Home".into(),
            NamedKey::End => "End".into(),
            NamedKey::PageUp => "PageUp".into(),
            NamedKey::PageDown => "PageDown".into(),
            NamedKey::ArrowLeft => "Left".into(),
            NamedKey::ArrowRight => "Right".into(),
            NamedKey::ArrowUp => "Up".into(),
            NamedKey::ArrowDown => "Down".into(),
            NamedKey::F1 => "F1".into(),
            NamedKey::F2 => "F2".into(),
            NamedKey::F3 => "F3".into(),
            NamedKey::F4 => "F4".into(),
            NamedKey::F5 => "F5".into(),
            NamedKey::F6 => "F6".into(),
            NamedKey::F7 => "F7".into(),
            NamedKey::F8 => "F8".into(),
            NamedKey::F9 => "F9".into(),
            NamedKey::F10 => "F10".into(),
            NamedKey::F11 => "F11".into(),
            NamedKey::F12 => "F12".into(),
            _ => return None,
        },
        _ => return None,
    };
    Some(Chord {
        ctrl: mods.control_key() || mods.super_key(),
        alt: mods.alt_key(),
        shift: mods.shift_key(),
        key: k,
    })
}

/// Tabela de atalhos em uso: combinação → ação.
#[derive(Clone, Debug, Default)]
pub struct Keymap {
    entries: Vec<(Chord, Action)>,
}

impl Keymap {
    /// Monta a tabela a partir do que está nas configurações (`ação →
    /// atalhos`). Ações ausentes ficam com os padrões; combinações
    /// inválidas ou já usadas por outra ação são ignoradas.
    pub fn from_settings(map: &[(String, Vec<String>)]) -> Keymap {
        let mut entries: Vec<(Chord, Action)> = Vec::new();
        for &(action, key, _, defaults) in ACTIONS {
            let chords: Vec<String> = match map.iter().find(|(k, _)| k == key) {
                Some((_, v)) => v.clone(),
                None => defaults.iter().map(|s| s.to_string()).collect(),
            };
            for s in chords {
                let Some(c) = Chord::parse(&s) else { continue };
                if c.problem().is_some() || entries.iter().any(|(e, _)| *e == c) {
                    continue;
                }
                entries.push((c, action));
            }
        }
        Keymap { entries }
    }

    /// O primeiro atalho da ação, para os menus.
    pub fn hint(&self, a: Action) -> Option<String> {
        let c = self.entries.iter().find(|(_, b)| *b == a)?;
        Some(c.0.format())
    }

    pub fn lookup(&self, c: &Chord) -> Option<Action> {
        self.entries.iter().find(|(e, _)| e == c).map(|(_, a)| *a)
    }
}

/// Tabela padrão (`ação → atalhos`).
pub fn default_map() -> Vec<(String, Vec<String>)> {
    ACTIONS
        .iter()
        .map(|(_, k, _, d)| (k.to_string(), d.iter().map(|s| s.to_string()).collect()))
        .collect()
}

/// Confere uma tabela inteira: cada atalho válido e sem conflito. Devolve
/// a lista de problemas (vazia se está tudo certo).
pub fn validate(map: &[(String, Vec<String>)]) -> Vec<String> {
    let mut problems = Vec::new();
    let mut seen: Vec<(Chord, &str)> = Vec::new();
    for (action, chords) in map {
        let Some(a) = Action::from_key(action) else {
            problems.push(format!("ação desconhecida: {action}"));
            continue;
        };
        for s in chords {
            let Some(c) = Chord::parse(s) else {
                problems.push(format!("{}: atalho ilegível \"{s}\"", a.label()));
                continue;
            };
            if let Some(why) = c.problem() {
                problems.push(format!("{}: {} ({why})", a.label(), c.format()));
                continue;
            }
            if let Some((_, other)) = seen.iter().find(|(e, _)| *e == c) {
                problems.push(format!(
                    "{} já é usado por \"{}\"",
                    c.format(),
                    Action::from_key(other)
                        .map_or_else(|| other.to_string(), |a| a.label().to_string())
                ));
                continue;
            }
            seen.push((c, action));
        }
    }
    problems
}

/// Atribui `chord` a `action` na tabela. Com `replace`, tira a combinação
/// da ação que a usava; sem, um conflito é erro (com o nome da outra ação).
pub fn assign(
    map: &mut Vec<(String, Vec<String>)>,
    action: Action,
    chord: &Chord,
    replace: bool,
) -> Result<(), String> {
    if let Some(why) = chord.problem() {
        return Err(why.to_string());
    }
    let text = chord.format();
    for (k, v) in map.iter_mut() {
        if k == action.key() {
            continue;
        }
        if v.iter().any(|s| Chord::parse(s).as_ref() == Some(chord)) {
            if !replace {
                let other =
                    Action::from_key(k).map_or_else(|| k.clone(), |a| a.label().to_string());
                return Err(format!("{text} já é usado por \"{other}\""));
            }
            v.retain(|s| Chord::parse(s).as_ref() != Some(chord));
        }
    }
    match map.iter_mut().find(|(k, _)| k == action.key()) {
        Some((_, v)) => {
            if !v.iter().any(|s| Chord::parse(s).as_ref() == Some(chord)) {
                v.push(text);
            }
        }
        None => map.push((action.key().to_string(), vec![text])),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chords(km: &Keymap, a: Action) -> Vec<&Chord> {
        km.entries
            .iter()
            .filter(|(_, x)| *x == a)
            .map(|(c, _)| c)
            .collect()
    }

    #[test]
    fn chord_parse_format_roundtrip() {
        for (src, want) in [
            ("ctrl+shift+t", "Ctrl+Shift+T"),
            ("Shift+Ctrl+Tab", "Ctrl+Shift+Tab"),
            ("Ctrl++", "Ctrl+Plus"),
            ("Ctrl+,", "Ctrl+,"),
            ("Alt+left", "Alt+Left"),
            ("f5", "F5"),
        ] {
            assert_eq!(Chord::parse(src).unwrap().format(), want, "{src}");
        }
        for bad in ["", "Ctrl+", "Hyper+T", "Ctrl+Tecla"] {
            assert!(Chord::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn default_table_is_valid_and_complete() {
        let map = default_map();
        assert!(validate(&map).is_empty(), "{:?}", validate(&map));
        let km = Keymap::from_settings(&map);
        let c = |s| Chord::parse(s).unwrap();
        assert_eq!(km.lookup(&c("Ctrl+T")), Some(Action::NewTab));
        assert_eq!(km.lookup(&c("Ctrl+Shift+T")), Some(Action::ReopenTab));
        assert_eq!(km.lookup(&c("Ctrl+,")), Some(Action::Settings));
        assert_eq!(km.lookup(&c("F5")), Some(Action::Reload));
        assert_eq!(km.lookup(&c("F11")), Some(Action::Fullscreen));
        assert_eq!(km.lookup(&c("F12")), Some(Action::Devtools));
        assert_eq!(km.lookup(&c("Ctrl+Shift+I")), Some(Action::Devtools));
        assert_eq!(km.lookup(&c("Ctrl+K")), None);
        for (a, ..) in ACTIONS {
            assert!(!chords(&km, *a).is_empty(), "{a:?} sem atalho");
        }
    }

    #[test]
    fn conflicts_and_reserved_keys_are_reported() {
        let mut map = default_map();
        let ctrl_t = Chord::parse("Ctrl+T").unwrap();
        let err = assign(&mut map, Action::Find, &ctrl_t, false).unwrap_err();
        assert!(err.contains("Nova aba"), "{err}");
        // Substituir tira da ação antiga.
        assign(&mut map, Action::Find, &ctrl_t, true).unwrap();
        let km = Keymap::from_settings(&map);
        assert_eq!(km.lookup(&ctrl_t), Some(Action::Find));
        assert!(chords(&km, Action::NewTab).is_empty());
        // Sem modificador, reservados e conflito numa tabela escrita à mão.
        assert!(Chord::parse("T").unwrap().problem().is_some());
        assert!(Chord::parse("Ctrl+C").unwrap().problem().is_some());
        assert!(Chord::parse("Ctrl+3").unwrap().problem().is_some());
        assert!(Chord::parse("F11").unwrap().problem().is_none());
        let hand = vec![
            ("new_tab".to_string(), vec!["Ctrl+K".to_string()]),
            ("find".to_string(), vec!["ctrl+k".to_string()]),
            ("nada".to_string(), vec![]),
        ];
        let p = validate(&hand);
        assert_eq!(p.len(), 2, "{p:?}");
        // Na tabela em uso, o conflito fica com a primeira ação.
        let km = Keymap::from_settings(&hand);
        assert_eq!(
            km.lookup(&Chord::parse("Ctrl+K").unwrap()),
            Some(Action::NewTab)
        );
    }
}
