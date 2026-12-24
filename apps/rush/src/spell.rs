//! O corretor ortográfico: o do Windows, numa thread do navegador (o
//! processo da página não alcança o COM). O texto não sai do computador.

use std::collections::HashSet;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Mutex, MutexGuard, OnceLock};

use rush_ipc::{SpellAsk, SpellReply, SpellText, ToRenderer, Wrong};
use rush_sys::Speller;

use crate::platform::Sender;

/// Sugestões no menu.
const MAX: usize = 5;
/// Pedidos na fila; além disso a página ouve que não há erros.
const QUEUE: usize = 32;
/// Maior palavra do dicionário da pessoa, em caracteres.
const LONG: usize = 64;

type Done = Box<dyn FnOnce(Vec<String>) + Send>;

enum Job {
    Check(SpellAsk, Sender),
    Suggest(Wrong, Done),
    Languages(Done),
}

#[derive(Default)]
struct Rules {
    /// Idiomas da pessoa, na ordem dela.
    langs: Vec<String>,
    words: HashSet<String>,
    /// "Ignorar" vale até fechar o Rush.
    ignored: HashSet<String>,
}

fn rules() -> MutexGuard<'static, Rules> {
    static RULES: OnceLock<Mutex<Rules>> = OnceLock::new();
    let m = RULES.get_or_init(Mutex::default);
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Serve para o dicionário: uma palavra, sem espaços nem números.
pub fn word_ok(w: &str) -> bool {
    w.chars().count() <= LONG
        && w.chars().any(char::is_alphabetic)
        && w.chars()
            .all(|c| c.is_alphabetic() || matches!(c, '\'' | '’' | '-' | '.'))
}

/// Idiomas e dicionário das configurações.
pub fn configure(langs: &[String], words: &[String]) {
    let mut r = rules();
    r.langs = langs.to_vec();
    r.words = words.iter().map(|w| w.to_lowercase()).collect();
}

pub fn ignore(word: &str) {
    rules().ignored.insert(word.to_lowercase());
}

fn worker() -> &'static SyncSender<Job> {
    static TX: OnceLock<SyncSender<Job>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        let _ = std::thread::Builder::new()
            .name("rush-ortografia".into())
            .spawn(move || serve(rx));
        tx
    })
}

/// Confere os textos de uma página; `to` leva a resposta a ela.
pub fn check(ask: SpellAsk, to: Sender) {
    let Err(e) = worker().try_send(Job::Check(ask, to)) else {
        return;
    };
    // Sem a thread, ou com a fila cheia, nada é marcado.
    if let mpsc::TrySendError::Full(Job::Check(a, to))
    | mpsc::TrySendError::Disconnected(Job::Check(a, to)) = e
    {
        let bad = vec![Vec::new(); a.items.len()];
        to(&ToRenderer::Spelled(SpellReply { id: a.id, bad }));
    }
}

/// Sugestões para a palavra do menu.
pub fn suggest(w: Wrong, done: impl FnOnce(Vec<String>) + Send + 'static) {
    let _ = worker().try_send(Job::Suggest(w, Box::new(done)));
}

/// Os idiomas da pessoa que têm dicionário neste Windows.
pub fn languages(done: impl FnOnce(Vec<String>) + Send + 'static) {
    let _ = worker().try_send(Job::Languages(Box::new(done)));
}

fn serve(rx: Receiver<Job>) {
    let mut sp = Speller::new();
    for job in rx {
        match job {
            Job::Check(a, to) => {
                let bad = a.items.iter().map(|t| match &mut sp {
                    Some(sp) => wrong_in(sp, t),
                    None => Vec::new(),
                });
                let bad = bad.collect();
                to(&ToRenderer::Spelled(SpellReply { id: a.id, bad }));
            }
            Job::Suggest(w, done) => done(match &mut sp {
                Some(sp) => suggestions(sp, &w),
                None => Vec::new(),
            }),
            Job::Languages(done) => {
                let have = sp.as_ref().map(|s| s.languages()).unwrap_or_default();
                let langs = pick(have, &rules().langs);
                done(langs);
            }
        }
    }
}

/// O dicionário de cada idioma pedido: o próprio ou, para `pt`, o de um
/// país.
fn pick(have: &[String], want: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for w in want {
        let same = |l: &&String| l.eq_ignore_ascii_case(w);
        let base = |l: &str| l.split('-').next().unwrap_or("").to_ascii_lowercase();
        // `pt-PT` sem dicionário não vira `pt-BR`.
        let found = have.iter().find(same).or_else(|| {
            let near = |l: &&String| !w.contains('-') && base(l) == base(w);
            let usual = |l: &&String| near(l) && matches!(&***l, "pt-BR" | "en-US");
            let known = out.iter().find(near);
            known.or_else(|| have.iter().find(usual).or_else(|| have.iter().find(near)))
        });
        if let Some(l) = found.cloned().filter(|l| !out.contains(l)) {
            out.push(l);
        }
    }
    out
}

/// Em que idiomas o texto pode estar. O `lang` de um trecho vale sozinho; o
/// do documento entra junto dos da pessoa, que pode escrever no dela numa
/// página estrangeira.
fn langs_for(have: &[String], lang: &str, own: bool) -> Vec<String> {
    let said = [lang.to_string()];
    if own && !lang.is_empty() {
        return pick(have, &said);
    }
    let mut want = rules().langs.clone();
    if !lang.is_empty() {
        want.insert(0, lang.to_string());
    }
    pick(have, &want)
}

/// Trecho com cara de endereço, e-mail, caminho ou código.
fn technical(token: &str) -> bool {
    let inner = token.trim_matches(|c: char| !c.is_alphanumeric());
    let dotted = inner
        .split('.')
        .skip(1)
        .any(|p| p.starts_with(char::is_alphanumeric));
    dotted
        || inner.contains(['@', '/', '\\', '_', '#', ':'])
        || inner.chars().any(|c| c.is_ascii_digit())
        || token.starts_with(['@', '#'])
}

fn wrong_in(sp: &mut Speller, t: &SpellText) -> Vec<(u32, u32)> {
    let langs = langs_for(sp.languages(), &t.lang, t.own);
    let Some((first, rest)) = langs.split_first() else {
        return Vec::new();
    };
    let units: Vec<u16> = t.text.encode_utf16().collect();
    let found = sp.check(first, &t.text).unwrap_or_default();
    let mut out = Vec::new();
    // Caracteres antes de `at`, em unidades: os trechos vêm em ordem.
    let (mut at, mut chars) = (0, 0);
    let count = |u: &[u16]| char::decode_utf16(u.iter().copied()).count();
    for (lo, hi) in found {
        let (lo, hi) = (lo as usize, (hi as usize).min(units.len()));
        if lo >= hi || lo < at {
            continue;
        }
        let word = String::from_utf16_lossy(&units[lo..hi]);
        let blank = |u: &u16| matches!(*u, 0x20 | 0x09..=0x0d | 0xa0);
        let from = units[..lo].iter().rposition(blank).map_or(0, |i| i + 1);
        let to = units[hi..].iter().position(blank);
        let to = to.map_or(units.len(), |i| hi + i);
        if technical(&String::from_utf16_lossy(&units[from..to])) || known(&word) {
            continue;
        }
        // Certa em outro idioma da pessoa: não é erro.
        if rest
            .iter()
            .any(|l| sp.check(l, &word).is_some_and(|b| b.is_empty()))
        {
            continue;
        }
        chars += count(&units[at..lo]);
        let n = count(&units[lo..hi]);
        out.push((chars as u32, (chars + n) as u32));
        chars += n;
        at = hi;
    }
    out
}

fn known(word: &str) -> bool {
    let w = word.to_lowercase();
    let r = rules();
    r.words.contains(&w) || r.ignored.contains(&w)
}

fn suggestions(sp: &mut Speller, w: &Wrong) -> Vec<String> {
    let langs = langs_for(sp.languages(), &w.lang, w.own);
    let lists = langs.iter().map(|l| sp.suggest(l, &w.word, MAX));
    lists
        .into_iter()
        .find(|l| !l.is_empty())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(l: &[&str]) -> Vec<String> {
        l.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn languages_match_the_installed_dictionaries() {
        let have = v(&["de-DE", "en-GB", "en-US", "pt-BR"]);
        let asked = v(&["pt-BR", "pt", "en-US", "en"]);
        assert_eq!(pick(&have, &asked), v(&["pt-BR", "en-US"]));
        assert_eq!(pick(&have, &v(&["en"])), v(&["en-US"]));
        assert_eq!(pick(&have, &v(&["en-GB", "en"])), v(&["en-GB"]));
        assert_eq!(pick(&have, &v(&["pt-PT", "la"])), v(&[]));
        assert_eq!(langs_for(&have, "de", true), v(&["de-DE"]));
        assert_eq!(langs_for(&have, "la", true), v(&[]));
    }

    #[test]
    fn addresses_and_codes_are_not_words() {
        for t in [
            "https://a.test/x",
            "ana@exemplo.com",
            "exemplo.com,",
            "foo_bar",
            "@ana",
            "h2o",
        ] {
            assert!(technical(t), "{t}");
        }
        for t in ["coraçao.", "(errro)", "guarda-chuva", "“palavra”", "fim..."] {
            assert!(!technical(t), "{t}");
        }
    }

    #[test]
    fn only_words_enter_the_dictionary() {
        assert!(word_ok("Thaís") && word_ok("d'água") && word_ok("pré-sal"));
        assert!(!word_ok("duas palavras") && !word_ok("a1") && !word_ok("--"));
        assert!(!word_ok(&"a".repeat(LONG + 1)));
    }

    #[test]
    fn marks_count_letters_and_spare_known_words() {
        let Some(mut sp) = Speller::new() else { return };
        if !sp.languages().iter().any(|l| l == "pt-BR") {
            return;
        }
        let t = |text: &str| SpellText {
            lang: "pt-BR".into(),
            own: true,
            text: text.into(),
        };
        let long = "😀 um coraçao e outro errrado em a@errrado.com";
        assert_eq!(wrong_in(&mut sp, &t(long)), [(5, 12), (21, 28)]);
        ignore("ERRRADO");
        assert_eq!(wrong_in(&mut sp, &t(long)), [(5, 12)]);
        let w = Wrong {
            word: "coraçao".into(),
            lang: "pt-BR".into(),
            own: true,
        };
        assert!(suggestions(&mut sp, &w).contains(&"coração".to_string()));
    }
}
