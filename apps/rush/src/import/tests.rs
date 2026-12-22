use super::browsers::*;
use super::*;
use crate::bookmarks::{Bookmarks, Kind, Node, BAR, OTHER};
use crate::history::{History, Visit};

const DAY: u64 = 1_767_355_200;

const CHROME_DB: &[u8] = include_bytes!("fixtures/chrome.db");
const FIREFOX_DB: &[u8] = include_bytes!("fixtures/firefox.db");
const BOOKMARKS: &str = r#"{"checksum":"x","roots":{
  "bookmark_bar":{"type":"folder","name":"Barra","children":[
    {"type":"url","name":"Notícias","url":"https://noticias.test/","date_added":"13411828800000000"},
    {"type":"folder","name":"Trabalho","date_added":"13411828801000000","children":[
      {"type":"url","name":"Agenda","url":"https://agenda.test/"},
      {"type":"url","name":"Truque","url":"javascript:alert(1)"}]}]},
  "other":{"type":"folder","name":"Outros","children":[
    {"type":"url","name":"","url":"https://receitas.test/bolo"}]},
  "synced":{"type":"folder","name":"Celular","children":[]}},"version":1}"#;

fn temp(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("rush-import-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Um computador de mentira com todos os navegadores.
fn machine(name: &str) -> std::path::PathBuf {
    let root = temp(name);
    let chromium = [
        "Local/Google/Chrome/User Data/Default",
        "Local/Google/Chrome/User Data/Profile 2",
        "Local/Microsoft/Edge/User Data/Default",
        "Local/BraveSoftware/Brave-Browser/User Data/Default",
        "Local/Vivaldi/User Data/Default",
        "Roaming/Opera Software/Opera Stable",
    ];
    for c in chromium {
        let d = root.join(c);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("Bookmarks"), BOOKMARKS).unwrap();
        std::fs::write(d.join("History"), CHROME_DB).unwrap();
    }
    // Pastas que não são perfis, e um perfil sem nada para importar.
    for d in ["System Profile", "Crashpad", "Profile 9"] {
        std::fs::create_dir_all(root.join("Local/Google/Chrome/User Data").join(d)).unwrap();
    }
    let f = root.join("Roaming/Mozilla/Firefox/Profiles/abcd1234.default-release");
    std::fs::create_dir_all(&f).unwrap();
    std::fs::write(f.join("places.sqlite"), FIREFOX_DB).unwrap();
    root
}

fn sources_at(root: &std::path::Path) -> Vec<Source> {
    let root = root.to_path_buf();
    sources_in(&move |w| Some(root.join(w)))
}

fn names(n: &[Node]) -> Vec<&str> {
    n.iter().map(|n| n.title.as_str()).collect()
}

#[test]
fn finds_every_browser_and_only_real_profiles() {
    let s = sources_at(&machine("acha"));
    let got: Vec<_> = s
        .iter()
        .map(|s| (s.browser, s.profile.as_str(), s.label.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            ("chrome", "Default", "Perfil principal"),
            ("chrome", "Profile 2", "Perfil 2"),
            ("edge", "Default", "Perfil principal"),
            ("brave", "Default", "Perfil principal"),
            ("opera", "", "Perfil principal"),
            ("vivaldi", "Default", "Perfil principal"),
            ("firefox", "abcd1234.default-release", "default-release"),
        ]
    );
}

#[test]
fn chromium_family_brings_folders_dates_and_real_visits() {
    let root = machine("chromium");
    for s in sources_at(&root) {
        if s.browser == "firefox" {
            continue;
        }
        let f = s.read().unwrap();
        let v: Vec<_> = f.visits.iter().map(|v| (v.url.as_str(), v.ts)).collect();
        assert_eq!(
            v,
            [
                ("https://noticias.test/", DAY),
                ("https://noticias.test/", DAY + 60),
                ("https://receitas.test/bolo", DAY + 3600),
                ("https://noticias.test/", DAY + 86400),
            ],
            "{}",
            s.browser
        );
        let mut b = Bookmarks::empty(None);
        assert_eq!(b.merge(f.bookmarks).links, 3);
        assert_eq!(names(b.bar()), ["Notícias", "Trabalho"]);
        assert_eq!(b.bar()[0].added, 1_767_355_200);
        // `javascript:` fica de fora.
        assert_eq!(names(b.bar()[1].children()), ["Agenda"]);
        // Sem nome: o do site.
        assert_eq!(names(b.get(OTHER).unwrap().children()), ["receitas.test"]);
    }
}

#[test]
fn firefox_brings_toolbar_and_skips_tags_and_frames() {
    let root = machine("firefox");
    let s = sources_at(&root).pop().unwrap();
    let f = s.read().unwrap();
    let v: Vec<_> = f.visits.iter().map(|v| v.title.as_str()).collect();
    assert_eq!(v, ["Raposa", "Música"]);
    let mut b = Bookmarks::empty(None);
    assert_eq!(b.merge(f.bookmarks).links, 2);
    assert_eq!(names(b.bar()), ["Trabalho", "Música"]);
    assert_eq!(names(b.bar()[0].children()), ["Raposa"]);
    assert_eq!(b.bar()[1].added, DAY);
    assert!(b.get(OTHER).unwrap().children().is_empty());
}

#[test]
fn never_writes_to_the_other_profile() {
    let root = machine("intacto");
    fn tree(d: &std::path::Path, out: &mut Vec<(std::path::PathBuf, Vec<u8>)>) {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            if e.path().is_dir() {
                tree(&e.path(), out);
            } else {
                out.push((e.path(), std::fs::read(e.path()).unwrap()));
            }
        }
    }
    let (mut before, mut after) = (Vec::new(), Vec::new());
    tree(&root, &mut before);
    for s in sources_at(&root) {
        s.read().unwrap();
    }
    tree(&root, &mut after);
    before.sort();
    after.sort();
    assert!(before == after);
}

#[test]
fn an_unfinished_transaction_asks_to_close_the_browser() {
    let root = machine("diario");
    let s = sources_at(&root).remove(0);
    let j = root.join("Local/Google/Chrome/User Data/Default/History-journal");
    // Zerado: transação que já acabou.
    std::fs::write(&j, [0u8; 512]).unwrap();
    assert!(s.read().is_ok());
    std::fs::write(&j, [0xd9u8; 512]).unwrap();
    assert!(s.read().unwrap_err().contains("feche"));
}

#[test]
fn importing_twice_adds_nothing_and_undo_gives_back() {
    let root = machine("junta");
    let s = sources_at(&root).remove(0);
    let mut b = Bookmarks::empty(None);
    let mine = b.add(BAR, "Meu", "https://agenda.test/", None).unwrap();
    let work = b.add_folder(BAR, "Trabalho", None).unwrap();
    let m = b.merge(s.read().unwrap().bookmarks);
    // "Agenda" já era favorito em outro lugar.
    assert_eq!((m.links, m.same), (2, 1));
    assert_eq!(names(b.bar()), ["Meu", "Trabalho", "Notícias"]);
    let again = b.merge(s.read().unwrap().bookmarks);
    assert_eq!((again.links, again.ids.len()), (0, 0));
    assert_eq!(b.unmerge(&m.ids.iter().copied().collect()), 2);
    assert_eq!(names(b.bar()), ["Meu", "Trabalho"]);
    assert!(b.get(mine).is_some() && b.get(work).is_some());

    let mut h = History::empty(None);
    h.record_at("https://noticias.test/", "Minha", DAY + 300);
    h.record_at("https://meu.test/", "Meu", DAY + 5000);
    let marks = h.merge(s.read().unwrap().visits);
    // A visita de 5 minutos antes é a mesma que já estava aqui.
    assert_eq!(marks.len(), 2);
    assert!(h.merge(s.read().unwrap().visits).is_empty());
    let ts: Vec<u64> = h.query("", None, 99).iter().rev().map(|v| v.ts).collect();
    assert_eq!(ts, [DAY + 300, DAY + 3600, DAY + 5000, DAY + 86400]);
    assert_eq!(h.unmerge(&marks.into_iter().collect()), 2);
    assert_eq!(h.len(), 2);
}

#[test]
fn own_history_wins_when_there_is_no_room() {
    let v = |i: u64| Visit {
        url: format!("https://x.test/{i}"),
        title: String::new(),
        ts: i,
    };
    let mut h = History::empty(None);
    h.merge((100_000..149_999).map(v).collect());
    let marks = h.merge((1..10).map(v).collect());
    assert_eq!(marks.len(), 1, "só a mais nova coube");
    assert_eq!(h.len(), 50_000);
}

#[test]
fn a_very_deep_tree_still_reads_back() {
    let mut item = Parsed::Link {
        title: "fundo".into(),
        url: "https://fundo.test/".into(),
        added: None,
    };
    for i in 0..60 {
        item = Parsed::Folder {
            title: format!("p{i}"),
            added: None,
            special: bookmarks::Special::None,
            children: vec![item],
        };
    }
    let d = temp("fundo");
    let mut b = Bookmarks::load(Some(&d));
    assert_eq!(b.merge(vec![item]).links, 1);
    let back = Bookmarks::load(Some(&d));
    assert!(back.is_bookmarked("https://fundo.test/"));
    // HTML com listas sem fim: não estoura a pilha.
    let html = "<DT><H3>a</H3><DL><p>".repeat(200_000);
    Bookmarks::empty(None).import_netscape(&html);
    // Entidade cortada no meio de um acento.
    let html = "<DL><DT><A HREF=\"https://a.test/\">Pão & açúcar ñññññ</A></DL>";
    let mut b = Bookmarks::empty(None);
    assert_eq!(b.import_netscape(html), 1);
    assert_eq!(b.import_netscape(html), 0);
    let n = &b.get(OTHER).unwrap().children()[0].children()[0];
    assert_eq!(n.title, "Pão & açúcar ñññññ");
    assert!(matches!(n.kind, Kind::Url(_)));
}

#[test]
fn undo_record_holds_no_address() {
    let l = Last {
        name: "Google Chrome".into(),
        when: 5,
        bookmarks: vec![3, 4],
        visits: vec![u64::MAX, 7],
    };
    let t = l.to_json().to_compact();
    assert!(!t.contains("http"));
    assert_eq!(Last::from_json(&Json::parse(&t).unwrap()), Some(l));
}

#[test]
fn pages_cannot_name_a_path() {
    let a = Json::obj()
        .with("browser", "chrome")
        .with("profile", "../../../Windows");
    std::env::set_var("RUSH_IMPORT_ROOT", temp("nenhum"));
    assert!(call("import.preview", &a).is_err());
    assert!(call("import.run", &Json::obj().with("token", 1u64)).is_err());
    assert!(call("vault.list", &Json::obj()).is_err());
}

#[test]
fn clearing_history_takes_the_visit_marks_along() {
    let l = Last {
        name: "Google Chrome".into(),
        when: 5,
        bookmarks: vec![3],
        visits: vec![7, 8],
    };
    let some = l.clone().keep_visits(&HashSet::from([8])).unwrap();
    assert_eq!((some.bookmarks, some.visits), (vec![3], vec![8]));
    let none = l.clone().keep_visits(&HashSet::new()).unwrap();
    assert!(none.visits.is_empty() && none.bookmarks == [3]);
    let l = Last {
        bookmarks: Vec::new(),
        ..l
    };
    assert_eq!(l.keep_visits(&HashSet::new()), None);
}
