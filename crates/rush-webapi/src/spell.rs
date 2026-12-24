//! O corretor ortográfico visto da página: que textos conferir, onde ficam
//! as marcas enquanto a pessoa digita e a troca pela sugestão do menu. Quem
//! confere é o navegador (`rush_ipc::spell`).

use std::time::{Duration, Instant};

use rush_dom::{Document, NodeId};
use rush_engine::Page;
use rush_ipc::{SpellText, Wrong, MAX_SPELL_ITEMS, MAX_SPELL_WORD};
use rush_style::fields::Misspelled;

use crate::state::{with, State};
use crate::{checkpoint, dom, edit, fields, scripts, WebRuntime};

/// Pausa na digitação antes de conferir.
const PAUSE: Duration = Duration::from_millis(300);
/// Entre duas olhadas no campo quando é a página que muda.
const GAP: Duration = Duration::from_millis(200);
/// Caracteres conferidos por texto (até 4 bytes cada) e por pedido.
const WINDOW: usize = 12_000;
const TOTAL: usize = 100_000;

/// Trecho em caracteres, sem o fim.
type Span = (usize, usize);

/// Um texto já visto: o valor do campo ou um nó do trecho editável.
struct Mark {
    text: String,
    bad: Vec<Span>,
    /// As marcas valem para o texto de agora.
    done: bool,
}

/// O que foi pedido ao navegador e ainda não voltou.
struct Asked {
    id: u32,
    /// Nó, texto mandado, onde ele começa e se as pontas continuam uma
    /// palavra do texto vizinho.
    items: Vec<(NodeId, String, usize, (bool, bool))>,
}

#[derive(Default)]
pub(crate) struct Spell {
    on: bool,
    marks: rush_dom::NodeMap<Mark>,
    asked: Option<Asked>,
    seq: u32,
    /// Última mudança vista num texto.
    changed: Option<Instant>,
    looked: Option<Instant>,
    /// Versão do documento e foco da última olhada.
    key: Option<(u64, Option<NodeId>)>,
    /// Onde o cursor ficou depois de digitar: a palavra em volta ainda não
    /// está pronta.
    typing: Option<(NodeId, usize)>,
    /// A palavra errada do menu aberto.
    pick: Option<(NodeId, Span, String)>,
}

/// Onde se escreve agora.
#[derive(Clone, Copy)]
enum Place {
    Field(NodeId),
    Rich(NodeId),
}

fn above(doc: &Document, n: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    std::iter::successors(Some(n), |&n| doc.parent(n))
}

/// O atributo `spellcheck` que vale em `n`; sem ele, confere.
fn wanted(doc: &Document, n: NodeId) -> bool {
    above(doc, n)
        .find_map(|n| {
            let v = doc.element(n)?.attr("spellcheck")?.trim();
            if v.eq_ignore_ascii_case("false") {
                Some(false)
            } else {
                (v.is_empty() || v.eq_ignore_ascii_case("true")).then_some(true)
            }
        })
        .unwrap_or(true)
}

/// O `lang` que vale em `n` e se ele vem de dentro da página, e não do
/// `<html>`.
fn lang_of(doc: &Document, n: NodeId) -> (String, bool) {
    let found = above(doc, n).find_map(|n| {
        let v = doc.element(n)?.attr("lang")?.trim();
        Some((v, !doc.is_tag(n, "html")))
    });
    match found {
        Some((l, own)) if !l.is_empty() && rush_ipc::lang_ok(l) => (l.to_string(), own),
        _ => (String::new(), false),
    }
}

/// O campo guarda texto corrido? Senha (mesmo à mostra), código, cartão,
/// e-mail e endereço ficam de fora.
fn prose(s: &State, id: NodeId) -> bool {
    let Some(e) = s.doc.element(id) else {
        return false;
    };
    let kind = match &*e.tag {
        "textarea" => true,
        "input" => matches!(&*dom::input_type(s, id), "text" | "search"),
        _ => false,
    };
    let secret = e.attr("autocomplete").is_some_and(|a| {
        a.to_ascii_lowercase().split_ascii_whitespace().any(|t| {
            t.contains("password")
                || t.starts_with("cc-")
                || t.starts_with("tel")
                || matches!(t, "one-time-code" | "username" | "email" | "url")
        })
    });
    kind && !secret
        && !s.autofill.was_password(id)
        && e.attr("readonly").is_none()
        && !rush_style::fields::disabled(&s.doc, id)
}

fn place(s: &State) -> Option<Place> {
    let f = s.focused.filter(|f| s.doc.is_connected(*f))?;
    if let Some(root) = edit::focused_host(s) {
        return Some(Place::Rich(root));
    }
    (prose(s, f) && wanted(&s.doc, f)).then_some(Place::Field(f))
}

fn wordy(c: char) -> bool {
    c.is_alphanumeric() || c == '\''
}

/// O bloco em cujas linhas o texto `n` corre.
fn block_of(s: &State, n: NodeId) -> Option<NodeId> {
    let styles = s.styles()?;
    above(&s.doc, n).skip(1).find(|&p| {
        let inline = |s: &rush_style::ComputedStyle| s.display == rush_style::Display::Inline;
        !styles.get(p).is_some_and(inline)
    })
}

/// Os textos de `at`, cada um com as pontas que continuam no vizinho.
fn texts(s: &State, at: Place) -> Vec<(NodeId, String, (bool, bool))> {
    let root = match at {
        Place::Field(id) => return vec![(id, dom::editable_text(s, id), (false, false))],
        Place::Rich(root) => root,
    };
    let doc = &s.doc;
    let mut out: Vec<(NodeId, String, (bool, bool))> = Vec::new();
    // Bloco do texto anterior, se nada o separou deste.
    let mut last: Option<Option<NodeId>> = None;
    for n in doc.descendants(root) {
        let Some(t) = edit::text(doc, n) else {
            if edit::is_atom(doc, n) {
                last = None;
            }
            continue;
        };
        let skip = |p: NodeId| matches!(doc.tag(p), Some("script" | "style" | "textarea"));
        if t.is_empty() || doc.parent(n).is_some_and(skip) || edit::host_of(doc, n) != Some(root) {
            continue;
        }
        let block = block_of(s, n);
        let glued = last == Some(block)
            && t.starts_with(wordy)
            && out.last().is_some_and(|l| l.1.ends_with(wordy));
        if glued {
            if let Some(l) = out.last_mut() {
                l.2 .1 = true;
            }
        }
        out.push((n, t.to_string(), (glued, false)));
        last = Some(block);
    }
    out.retain(|t| wanted(doc, t.0) && t.1.chars().any(char::is_alphabetic));
    out
}

/// O texto passou de `old` a `new`: as marcas andam junto, e somem as das
/// palavras em que se mexeu.
fn shift(old: &str, new: &str, bad: &mut Vec<Span>) {
    if bad.is_empty() {
        return;
    }
    let (a, b): (Vec<char>, Vec<char>) = (old.chars().collect(), new.chars().collect());
    let pre = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let room = a.len().min(b.len()) - pre;
    let same = |(x, y): &(&char, &char)| x == y;
    let suf = a.iter().rev().zip(b.iter().rev());
    let suf = suf.take(room).take_while(same).count();
    let (end_a, end_b) = (a.len() - suf, b.len() - suf);
    bad.retain_mut(|(lo, hi)| {
        if *hi <= pre {
            // Uma letra colada no fim faz outra palavra.
            return *hi < pre || !b.get(*hi).copied().is_some_and(wordy);
        }
        if *lo < end_a {
            return false;
        }
        (*lo, *hi) = (*lo - end_a + end_b, *hi - end_a + end_b);
        *lo == 0 || !b.get(*lo - 1).copied().is_some_and(wordy)
    });
}

/// O cursor (sem seleção), em caracteres do texto dele.
fn cursor(s: &State, at: Place) -> Option<(NodeId, usize)> {
    match at {
        Place::Field(id) => {
            let len = dom::editable_text(s, id).chars().count();
            let (a, c) = fields::caret_of(s, id, len);
            (a == c).then_some((id, c))
        }
        Place::Rich(_) => {
            let (a, f) = edit::points(s)?;
            let t = edit::text(&s.doc, f.0).filter(|_| a == f)?;
            Some((f.0, chars_of(t, f.1 as usize)))
        }
    }
}

/// Unidades UTF-16 em caracteres, e o contrário.
fn chars_of(t: &str, units: usize) -> usize {
    let mut left = units;
    t.chars()
        .take_while(|c| {
            let fits = left >= c.len_utf16();
            left -= if fits { c.len_utf16() } else { 0 };
            fits
        })
        .count()
}

fn units_of(t: &str, chars: usize) -> u32 {
    t.chars().take(chars).map(char::len_utf16).sum::<usize>() as u32
}

/// Compara os textos com os da última vez.
fn look(s: &mut State) {
    let at = place(s);
    s.spell.key = Some((s.doc.epoch(), s.focused));
    s.spell.looked = Some(Instant::now());
    // Só o que está em foco tem marcas guardadas: ao voltar, confere-se.
    let list = at.map(|at| texts(s, at)).unwrap_or_default();
    let mut old = std::mem::take(&mut s.spell.marks);
    for (n, text, _) in list {
        let mark = match old.remove(&n) {
            Some(m) if m.text == text => m,
            before => {
                s.spell.changed = Some(Instant::now());
                let mut bad = Vec::new();
                if let Some(mut m) = before {
                    shift(&m.text, &text, &mut m.bad);
                    bad = m.bad;
                    // Digitou: o cursor diz em que palavra.
                    let here = at.and_then(|at| cursor(s, at));
                    s.spell.typing = here.filter(|h| h.0 == n);
                }
                Mark {
                    text,
                    bad,
                    done: false,
                }
            }
        };
        s.spell.marks.insert(n, mark);
    }
}

/// Entrega as marcas ao layout.
fn show(s: &mut State) {
    let at = place(s);
    let here = at.and_then(|at| cursor(s, at));
    if s.spell.typing.is_some() && s.spell.typing != here {
        s.spell.typing = None;
    }
    let mut out = Misspelled::default();
    let field = matches!(at, Some(Place::Field(_)));
    for (&n, m) in &s.spell.marks {
        let pending = |b: &Span| {
            let typing = s.spell.typing.filter(|t| t.0 == n);
            typing.is_some_and(|(_, p)| b.0 <= p && p <= b.1)
        };
        let to = |c: usize| {
            if field {
                return c as u32;
            }
            m.text
                .char_indices()
                .nth(c)
                .map_or(m.text.len(), |(i, _)| i) as u32
        };
        let bad = m.bad.iter().filter(|b| !pending(b));
        let bad: Vec<_> = bad.map(|b| (to(b.0), to(b.1))).collect();
        if !bad.is_empty() {
            out.insert(n, bad);
        }
    }
    let old = rush_style::fields::misspelled();
    if rush_style::fields::set_misspelled(out) {
        let new = rush_style::fields::misspelled();
        let mut nodes: Vec<NodeId> = [old, new]
            .iter()
            .flatten()
            .flat_map(|m| m.keys().copied())
            .filter(|n| s.doc.is_connected(*n))
            .collect();
        nodes.sort_unstable_by_key(|n| n.0);
        nodes.dedup();
        for n in nodes {
            edit::repaint(s, n);
        }
        // A pintura das marcas não é uma mudança do texto.
        if let Some(k) = s.spell.key.as_mut() {
            k.0 = s.doc.epoch();
        }
    }
}

/// Depois de cada tecla ou clique: as marcas acompanham o texto.
pub(crate) fn publish(s: &mut State) {
    if !s.spell.on {
        return;
    }
    if s.spell.key != Some((s.doc.epoch(), s.focused)) {
        look(s);
    }
    show(s);
}

/// O começo do que conferir num texto grande: em volta do cursor, sem partir
/// uma palavra.
fn window(t: &[char], at: usize) -> Span {
    if t.len() <= WINDOW {
        return (0, t.len());
    }
    let from = at.saturating_sub(WINDOW / 2).min(t.len() - WINDOW);
    let to = from + WINDOW;
    let lo = if from == 0 {
        0
    } else {
        let gap = t[from..to].iter().position(|c| c.is_whitespace());
        gap.map_or(to, |g| from + g)
    };
    let hi = if to == t.len() {
        to
    } else {
        let gap = t[lo..to].iter().rposition(|c| c.is_whitespace());
        gap.map_or(lo, |g| lo + g)
    };
    (lo, hi)
}

/// Monta o próximo pedido com o que ainda não foi conferido.
fn ask(s: &mut State) -> Option<(u32, Vec<SpellText>)> {
    let at = place(s)?;
    let here = cursor(s, at);
    let mut items = Vec::new();
    let mut sent = Vec::new();
    let mut total = 0;
    for (n, text, glued) in texts(s, at) {
        if s.spell.marks.get(&n).map_or(true, |m| m.done) {
            continue;
        }
        let all: Vec<char> = text.chars().collect();
        let p = here.filter(|h| h.0 == n).map_or(0, |h| h.1);
        let (lo, hi) = window(&all, p);
        total += hi - lo;
        if items.len() == MAX_SPELL_ITEMS || (total > TOTAL && !items.is_empty()) {
            break;
        }
        let part: String = all[lo..hi].iter().collect();
        let (lang, own) = lang_of(&s.doc, n);
        items.push(SpellText {
            lang,
            own,
            text: part,
        });
        sent.push((n, text, lo, glued));
    }
    if items.is_empty() {
        return None;
    }
    // O zero é do aviso de regras novas.
    s.spell.seq = s.spell.seq.wrapping_add(1).max(1);
    let id = s.spell.seq;
    s.spell.asked = Some(Asked { id, items: sent });
    Some((id, items))
}

impl WebRuntime {
    /// Liga ou desliga o corretor.
    pub fn set_spellcheck(&mut self, page: &mut Page, on: bool) {
        if self.st().spell.on == on {
            return;
        }
        self.inside(page, |_| {
            with(|s| {
                s.spell = Spell {
                    on,
                    seq: s.spell.seq,
                    ..Spell::default()
                };
                show(s);
            })
        });
    }

    /// Os textos a conferir agora e quando voltar a perguntar.
    pub fn spell_poll(
        &mut self,
        page: &mut Page,
    ) -> (Option<(u32, Vec<SpellText>)>, Option<Instant>) {
        let sp = &self.st().spell;
        if !sp.on {
            return (None, None);
        }
        let now = Instant::now();
        // O caminho de quase toda volta: nada mudou.
        let same = sp.key == Some((page.doc.epoch(), self.st().focused)) && sp.changed.is_none();
        let soon = sp.looked.map(|t| t + GAP).filter(|t| *t > now);
        if same {
            return (None, None);
        }
        self.inside(page, |_| {
            with(|s| {
                let stale = s.spell.key != Some((s.doc.epoch(), s.focused));
                if stale {
                    if soon.is_some() {
                        return (None, soon);
                    }
                    look(s);
                    show(s);
                }
                let Some(t) = s.spell.changed.filter(|_| s.spell.asked.is_none()) else {
                    return (None, None);
                };
                if t + PAUSE > now {
                    return (None, Some(t + PAUSE));
                }
                s.spell.changed = None;
                (ask(s), None)
            })
        })
    }

    /// O navegador respondeu. `id` 0: conferir tudo de novo.
    pub fn spell_answer(&mut self, page: &mut Page, id: u32, bad: &[Vec<(u32, u32)>]) {
        if !self.st().spell.on {
            return;
        }
        self.inside(page, |_| {
            with(|s| {
                if id == 0 {
                    s.spell.asked = None;
                    s.spell.marks.values_mut().for_each(|m| m.done = false);
                    s.spell.changed = Some(Instant::now() - PAUSE);
                    return;
                }
                let Some(a) = s.spell.asked.take_if(|a| a.id == id) else {
                    return;
                };
                for ((n, text, from, glued), bad) in a.items.into_iter().zip(bad) {
                    let Some(m) = s.spell.marks.get_mut(&n).filter(|m| m.text == text) else {
                        continue;
                    };
                    let len = text.chars().count();
                    let spans = bad
                        .iter()
                        .map(|&(lo, hi)| (from + lo as usize, from + hi as usize));
                    m.bad = spans
                        .filter(|&(lo, hi)| {
                            hi <= len && !(glued.0 && lo == 0) && !(glued.1 && hi == len)
                        })
                        .collect();
                    m.done = true;
                }
                if s.spell.marks.values().any(|m| !m.done) {
                    s.spell.changed.get_or_insert_with(Instant::now);
                }
                show(s);
            })
        })
    }

    /// A palavra errada em que o botão direito (ou a tecla Menu) deixou o
    /// cursor.
    pub fn spell_word(&mut self, page: &mut Page) -> Option<Wrong> {
        if !self.st().spell.on {
            return None;
        }
        self.inside(page, |_| {
            with(|s| {
                s.spell.pick = None;
                let (n, p) = cursor(s, place(s)?)?;
                let m = s.spell.marks.get(&n)?;
                let &(lo, hi) = m.bad.iter().find(|b| b.0 <= p && p <= b.1)?;
                let word: String = m.text.chars().skip(lo).take(hi - lo).collect();
                let (lang, own) = lang_of(&s.doc, n);
                if word.len() > MAX_SPELL_WORD {
                    return None;
                }
                s.spell.pick = Some((n, (lo, hi), word.clone()));
                Some(Wrong { word, lang, own })
            })
        })
    }

    /// Troca a palavra do menu, se ela ainda está lá.
    pub fn spell_replace(&mut self, page: &mut Page, put: &str) {
        self.inside(page, |rt| {
            const KIND: &str = "insertReplacementText";
            let still = with(|s| {
                let (n, (lo, hi), word) = s.spell.pick.take()?;
                let at = place(s)?;
                let (_, text, _) = texts(s, at).into_iter().find(|t| t.0 == n)?;
                let now = text.chars().skip(lo).take(hi - lo);
                now.eq(word.chars()).then_some((at, n, lo, hi, text))
            });
            let Some((at, n, lo, hi, text)) = still else {
                return;
            };
            match at {
                Place::Field(id) => {
                    fields::change(rt, id, KIND, Some(put), false, |s| {
                        // O `beforeinput` pode ter mudado o campo.
                        let same = dom::editable_text(s, id) == text;
                        same.then(|| (lo, hi, put.to_string()))
                    });
                }
                Place::Rich(root) => {
                    let range = ((n, units_of(&text, lo)), (n, units_of(&text, hi)));
                    edit::command(rt, root, KIND, Some(put), Some(range));
                }
            }
            checkpoint(rt);
            scripts::pump(rt);
            with(dom::sync_caret);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moved(old: &str, new: &str, bad: &[Span]) -> Vec<Span> {
        let mut b = bad.to_vec();
        shift(old, new, &mut b);
        b
    }

    #[test]
    fn marks_follow_the_text_and_leave_the_word_being_changed() {
        let t = "um errro aqui";
        let bad = [(3, 8)];
        assert_eq!(moved(t, "tem um errro aqui", &bad), [(7, 12)]);
        assert_eq!(moved(t, "um errro aqui sim", &bad), bad);
        assert_eq!(moved(t, "um erro aqui", &bad), []);
        // Um espaço depois da palavra não a muda; uma letra, sim.
        assert_eq!(moved("um errro", "um errro ", &bad), bad);
        assert_eq!(moved("um errro", "um errros", &bad), []);
        assert_eq!(moved("um errro", "", &bad), []);
        assert_eq!(moved(" errro", "xerrro", &[(1, 6)]), []);
    }

    #[test]
    fn a_long_text_is_checked_around_the_caret_in_whole_words() {
        let t: Vec<char> = "palavra ".repeat(5000).chars().collect();
        assert_eq!(window(&t[..100], 50), (0, 100));
        for at in [0, 20_000, t.len()] {
            let (lo, hi) = window(&t, at);
            assert!(lo <= at && hi <= t.len() && hi - lo <= WINDOW);
            assert!(hi - lo > WINDOW - 20, "{lo}..{hi}");
            assert!(lo == 0 || t[lo].is_whitespace());
            assert!(hi == t.len() || t[hi].is_whitespace());
        }
    }

    #[test]
    fn positions_count_letters_not_units() {
        let t = "a😀bç";
        assert_eq!(chars_of(t, 3), 2);
        assert_eq!(units_of(t, 2), 3);
        assert_eq!(units_of(t, 9), 5);
    }
}
