//! Geometria da lista de abas e da lista de favoritos da barra lateral:
//! o que cabe, o que rola e por onde. Só contas, sem estado da janela.
//!
//! De cima para baixo: abas fixadas (grade de ícones), abas do espaço
//! atual, "Nova aba", favoritos. Quando as abas não cabem, elas rolam numa
//! faixa própria e "Nova aba" fica presa logo abaixo dela; nada passa por
//! cima do rodapé. Os favoritos guardam um pedaço mínimo e também rolam.

use rush_gfx::Rect;

pub const PIN_H: f32 = 36.0;
pub const PIN_GAP: f32 = 6.0;
pub const PIN_COLS: usize = 5;
pub const MARK_H: f32 = 28.0;
/// Título da seção de favoritos.
const MARK_HEAD: f32 = 22.0;
/// Respiro entre "Nova aba" e os favoritos.
const MARK_TOP: f32 = 12.0;
/// Linhas de favoritos que as abas não tomam.
const MARK_MIN: usize = 3;
/// Com menos linhas de aba que isto, as fixadas (ou os favoritos) cedem.
const MIN_ROWS: f32 = 4.0;
/// Distância da borda em que o arrasto rola a lista.
const EDGE: f32 = 26.0;

/// Que lugar uma aba ocupa na barra.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Slot {
    Pinned,
    Row,
    /// De outro espaço de trabalho: fora da lista.
    Away,
}

/// Espaço da barra entre o campo de endereço e os espaços de trabalho.
#[derive(Clone, Copy, Debug)]
pub struct Area {
    pub x: f32,
    pub w: f32,
    pub top: f32,
    pub bottom: f32,
    pub tab_h: f32,
    pub tab_gap: f32,
    /// Quantos favoritos há na barra.
    pub marks: usize,
}

/// Faixa que rola: o conteúdo é mais alto que ela.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Strip {
    pub view: Rect,
    pub content: f32,
    pub scroll: f32,
    /// As fixadas rolam junto (muitas, numa janela baixa).
    pub pins: bool,
}

impl Strip {
    pub fn max(&self) -> f32 {
        (self.content - self.view.h).max(0.0)
    }

    /// Rolagem que deixa `r` (já rolado) inteiro na faixa.
    pub fn reveal(&self, r: Rect) -> f32 {
        let y = r.y - self.view.y + self.scroll;
        let from = self.scroll;
        let to = if y < from {
            y
        } else if y + r.h > from + self.view.h {
            y + r.h - self.view.h
        } else {
            from
        };
        to.clamp(0.0, self.max())
    }

    /// Para que lado a lista anda com uma aba arrastada em `y` (-1 a 1).
    pub fn edge_pull(&self, y: f32) -> f32 {
        let v = self.view;
        if y < v.y + EDGE {
            -((v.y + EDGE - y) / EDGE).min(1.0)
        } else if y > v.bottom() - EDGE {
            ((y - v.bottom() + EDGE) / EDGE).min(1.0)
        } else {
            0.0
        }
    }

    /// Polegar da barra fina, na borda direita da faixa.
    pub fn thumb(&self) -> Option<Rect> {
        let max = self.max();
        if max < 1.0 {
            return None;
        }
        let v = self.view;
        let h = (v.h * v.h / self.content).max(24.0).min(v.h);
        let t = (self.scroll / max).clamp(0.0, 1.0);
        Some(Rect::new(v.right() + 2.0, v.y + (v.h - h) * t, 3.0, h))
    }
}

/// Onde fica cada coisa da lista de abas.
#[derive(Clone, Debug)]
pub struct Layout {
    /// Uma por aba, na ordem da lista (vazia para [`Slot::Away`]).
    pub tabs: Vec<Rect>,
    /// Onde as abas comuns começam (a divisa com as fixadas).
    pub split: f32,
    /// Onde a lista acaba, já com a rolagem (pode ser fora da faixa).
    pub end: f32,
    pub new_tab: Rect,
    /// O ponto mais baixo em que "Nova aba" pode ficar.
    pub dock: f32,
    /// `None`: tudo cabe.
    pub strip: Option<Strip>,
}

pub fn layout(slots: &[Slot], a: &Area, scroll: f32) -> Layout {
    let step = a.tab_h + a.tab_gap;
    let count = |s: Slot| slots.iter().filter(|x| **x == s).count();
    let pins = count(Slot::Pinned);
    let pins_h = if pins == 0 {
        0.0
    } else {
        pins.div_ceil(PIN_COLS) as f32 * (PIN_H + PIN_GAP) + 4.0
    };
    let rows_h = count(Slot::Row) as f32 * step;
    let marks_h = match a.marks.min(MARK_MIN) {
        0 => 0.0,
        n => MARK_TOP + MARK_HEAD + n as f32 * MARK_H,
    };
    let few = rows_h.min(MIN_ROWS * step);
    let mut room = (a.bottom - a.top - step).max(0.0);
    if room - marks_h >= pins_h + few {
        room -= marks_h;
    }
    let dock = a.top + room;
    let strip = (pins_h + rows_h > room + 0.5).then(|| {
        let pins = room - pins_h < few;
        let above = if pins { 0.0 } else { pins_h };
        Strip {
            view: Rect::new(a.x, a.top + above, a.w, (room - above).max(0.0)),
            content: rows_h + pins_h - above,
            scroll: scroll.max(0.0),
            pins,
        }
    });
    let off = strip.map_or(0.0, |s| s.scroll);
    let pins_off = if strip.is_some_and(|s| s.pins) {
        off
    } else {
        0.0
    };
    let split = a.top + pins_h - pins_off;
    let pw = (a.w - PIN_GAP * (PIN_COLS - 1) as f32) / PIN_COLS as f32;
    let (mut k, mut y) = (0usize, a.top + pins_h - off);
    let tabs = slots
        .iter()
        .map(|s| match s {
            Slot::Pinned => {
                let (row, col) = (k / PIN_COLS, k % PIN_COLS);
                k += 1;
                Rect::new(
                    a.x + col as f32 * (pw + PIN_GAP),
                    a.top + row as f32 * (PIN_H + PIN_GAP) - pins_off,
                    pw,
                    PIN_H,
                )
            }
            Slot::Row => {
                let r = Rect::new(a.x, y, a.w, a.tab_h);
                y += step;
                r
            }
            Slot::Away => Rect::new(a.x, a.top, 0.0, 0.0),
        })
        .collect();
    let at = if strip.is_some() { dock } else { y };
    Layout {
        tabs,
        split,
        end: y,
        new_tab: Rect::new(a.x, at, a.w, a.tab_h),
        dock,
        strip,
    }
}

/// Seção de favoritos: o título e as linhas à vista.
#[derive(Clone, Debug)]
pub struct Marks {
    pub header: Rect,
    /// As linhas são recortadas nesta faixa.
    pub list: Strip,
    /// Índice do favorito e a linha dele.
    pub rows: Vec<(usize, Rect)>,
}

/// Favoritos entre `new_tab` e `a.bottom`; `None` se não há espaço.
pub fn marks(new_tab: Rect, a: &Area, scroll: f32) -> Option<Marks> {
    let top = new_tab.bottom() + MARK_TOP;
    if a.bottom - top < MARK_HEAD + MARK_H {
        return None;
    }
    let header = Rect::new(a.x, top, a.w, MARK_HEAD);
    let view = Rect::new(a.x, header.bottom(), a.w, a.bottom - header.bottom());
    let mut list = Strip {
        view,
        content: a.marks as f32 * MARK_H,
        scroll: 0.0,
        pins: false,
    };
    list.scroll = scroll.clamp(0.0, list.max());
    let rows = (0..a.marks)
        .map(|i| {
            let y = view.y + i as f32 * MARK_H - list.scroll;
            (i, Rect::new(a.x, y, a.w, MARK_H - 2.0))
        })
        .filter(|(_, r)| r.bottom() > view.y && r.y < view.bottom())
        .collect();
    Some(Marks { header, list, rows })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(bottom: f32, marks: usize) -> Area {
        Area {
            x: 10.0,
            w: 226.0,
            top: 100.0,
            bottom,
            tab_h: 34.0,
            tab_gap: 2.0,
            marks,
        }
    }

    #[test]
    fn few_tabs_keep_new_tab_right_below_them() {
        let l = layout(
            &[Slot::Pinned, Slot::Row, Slot::Away, Slot::Row],
            &area(700.0, 0),
            50.0,
        );
        assert!(l.strip.is_none());
        assert_eq!(l.split, 146.0);
        // Sem o que rolar, a rolagem guardada não vale.
        assert_eq!(l.tabs[1].y, 146.0);
        assert_eq!(l.tabs[3].y, 182.0);
        assert_eq!(l.tabs[2].h, 0.0);
        assert_eq!((l.new_tab.y, l.end), (218.0, 218.0));
    }

    #[test]
    fn sixty_tabs_never_reach_the_footer() {
        for bottom in [256.0, 420.0, 716.0, 1300.0] {
            for marks in [0, 1, 40] {
                for pins in [0, 3, 30] {
                    let mut slots = vec![Slot::Pinned; pins];
                    slots.resize(pins + 60, Slot::Row);
                    let a = area(bottom, marks);
                    let l = layout(&slots, &a, 0.0);
                    let s = l.strip.expect("não cabe");
                    let at = format!("fundo {bottom}, {marks} favoritos, {pins} fixadas");
                    assert!(s.view.h >= 34.0, "{at}: faixa de {}", s.view.h);
                    assert!(s.view.bottom() <= l.new_tab.y + 0.01, "{at}");
                    assert!(l.new_tab.bottom() <= bottom + 0.01, "{at}");
                    // A última aba aparece inteira com a lista no fim.
                    let end = layout(&slots, &a, s.max());
                    let last = *end.tabs.last().unwrap();
                    assert!(
                        last.y >= s.view.y && last.bottom() <= s.view.bottom(),
                        "{at}"
                    );
                    if let Some(m) = super::marks(l.new_tab, &a, 0.0) {
                        assert!(m.list.view.bottom() <= bottom + 0.01, "{at}");
                    }
                }
            }
        }
    }

    #[test]
    fn bookmarks_keep_a_minimum_and_scroll_on_their_own() {
        let a = area(716.0, 40);
        let l = layout(&[Slot::Row; 60], &a, 0.0);
        let m = marks(l.new_tab, &a, 0.0).expect("favoritos à vista");
        assert!(m.list.view.h >= 3.0 * MARK_H);
        assert!(m.list.max() > 0.0);
        let end = marks(l.new_tab, &a, 1e6).unwrap();
        let (i, r) = *end.rows.last().unwrap();
        assert_eq!(i, 39);
        assert!(r.bottom() <= end.list.view.bottom());
        // Janela baixa: as abas ficam com o espaço.
        let low = area(256.0, 40);
        let l = layout(&[Slot::Row; 60], &low, 0.0);
        assert!(marks(l.new_tab, &low, 0.0).is_none());
    }

    #[test]
    fn reveal_moves_only_when_needed() {
        let a = area(716.0, 0);
        let slots = [Slot::Row; 60];
        let at = |scroll: f32, i: usize| {
            let l = layout(&slots, &a, scroll);
            l.strip.unwrap().reveal(l.tabs[i])
        };
        assert_eq!(at(0.0, 0), 0.0);
        assert_eq!(at(0.0, 5), 0.0);
        let to = at(0.0, 40);
        assert!(to > 0.0);
        let l = layout(&slots, &a, to);
        let s = l.strip.unwrap();
        assert!(l.tabs[40].y >= s.view.y && l.tabs[40].bottom() <= s.view.bottom() + 0.01);
        assert_eq!(at(to, 40), to);
        assert_eq!(at(to, 0), 0.0);
    }

    #[test]
    fn dragging_near_the_edges_pulls_the_list() {
        let l = layout(&[Slot::Row; 60], &area(716.0, 0), 0.0);
        let s = l.strip.unwrap();
        assert!(s.edge_pull(s.view.y + 2.0) < -0.5);
        assert_eq!(s.edge_pull(s.view.y + s.view.h / 2.0), 0.0);
        assert_eq!(s.edge_pull(s.view.bottom() + 40.0), 1.0);
    }

    #[test]
    fn thumb_stays_inside_the_strip() {
        for scroll in [0.0, 300.0, 1e5] {
            let s = layout(&[Slot::Row; 200], &area(716.0, 0), scroll)
                .strip
                .unwrap();
            let t = s.thumb().unwrap();
            assert!(t.y >= s.view.y && t.bottom() <= s.view.bottom() + 0.01);
        }
    }
}
