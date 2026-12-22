//! Unidades que dependem das métricas da fonte (`ch`, `ex`, `cap`, `ic`).
//!
//! O cálculo de estilos não tem acesso às fontes: as proporções (em
//! frações do tamanho da fonte) ficam numa tabela por família/peso/estilo,
//! preenchida pelo motor com [`measure_missing_fonts`]. Fonte ainda não
//! medida usa os valores de reserva da especificação (`ch` = `ex` = 0,5em)
//! e fica anotada; o motor mede e recalcula os estilos.

use std::cell::RefCell;
use std::collections::HashMap;

use rush_gfx::{FontSpec, TextMeasurer};

/// Proporções de uma fonte, em frações do tamanho dela.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontUnits {
    /// Avanço do "0".
    pub ch: f32,
    /// Altura-x.
    pub ex: f32,
    /// Altura das maiúsculas.
    pub cap: f32,
    /// Avanço do ideograma "水".
    pub ic: f32,
}

impl FontUnits {
    /// Valores de reserva (fonte sem medida).
    pub const FALLBACK: FontUnits = FontUnits {
        ch: 0.5,
        ex: 0.5,
        cap: 0.7,
        ic: 1.0,
    };
}

type Key = ([u32; 4], u16, bool, bool);

fn key(f: &FontSpec) -> Key {
    (f.families, f.weight, f.italic, f.mono)
}

thread_local! {
    static TABLE: RefCell<HashMap<Key, FontUnits>> = RefCell::new(HashMap::new());
    static MISSING: RefCell<Vec<FontSpec>> = const { RefCell::new(Vec::new()) };
}

/// Proporções da fonte `f` (as de reserva se ainda não foi medida; nesse
/// caso ela fica anotada para [`measure_missing_fonts`]).
pub fn font_units(f: &FontSpec) -> FontUnits {
    let k = key(f);
    if let Some(u) = TABLE.with(|t| t.borrow().get(&k).copied()) {
        return u;
    }
    MISSING.with(|m| {
        let mut m = m.borrow_mut();
        if !m.iter().any(|x| key(x) == k) {
            m.push(*f);
        }
    });
    FontUnits::FALLBACK
}

/// Há fontes usadas por `ch`/`ex`/`cap`/`ic` ainda sem medida?
pub fn has_missing_fonts() -> bool {
    MISSING.with(|m| !m.borrow().is_empty())
}

/// Mede as fontes anotadas por [`font_units`]. Devolve se mediu alguma
/// (os estilos calculados antes usaram valores de reserva).
pub fn measure_missing_fonts(m: &dyn TextMeasurer) -> bool {
    let list = MISSING.with(|x| std::mem::take(&mut *x.borrow_mut()));
    if list.is_empty() {
        return false;
    }
    for mut f in list {
        // Tamanho grande para não perder precisão no arredondamento.
        const SIZE: f32 = 100.0;
        f.size = SIZE;
        f.letter_spacing = 0.0;
        let ratio = |v: f32, d: f32| if v > 0.0 { v / SIZE } else { d };
        let u = FontUnits {
            ch: ratio(m.advance("0", &f), 0.5),
            ex: ratio(m.x_height(&f), 0.5),
            cap: ratio(m.cap_height(&f), 0.7),
            ic: ratio(m.advance("\u{6C34}", &f), 1.0),
        };
        TABLE.with(|t| t.borrow_mut().insert(key(&f), u));
    }
    true
}

/// As medidas desta thread, para quem calcula estilos em outra
/// ([`import_units`]).
pub fn export_units() -> Vec<(FontSpec, FontUnits)> {
    TABLE.with(|t| {
        t.borrow()
            .iter()
            .map(|(k, u)| {
                let f = FontSpec {
                    families: k.0,
                    weight: k.1,
                    italic: k.2,
                    mono: k.3,
                    ..FontSpec::new(100.0)
                };
                (f, *u)
            })
            .collect()
    })
}

/// Adota medidas feitas em outra thread.
pub fn import_units(list: &[(FontSpec, FontUnits)]) {
    for (f, u) in list {
        set_font_units(f, *u);
    }
}

/// Tira da lista as fontes que esta thread usou sem medida.
pub fn take_missing_fonts() -> Vec<FontSpec> {
    MISSING.with(|x| std::mem::take(&mut *x.borrow_mut()))
}

/// Junta à lista desta thread as que faltaram em outra.
pub(crate) fn note_missing(list: &[FontSpec]) {
    for f in list {
        font_units(f);
    }
}

/// Informa as proporções de uma fonte (testes, ou medidas vindas de fora).
pub fn set_font_units(f: &FontSpec, u: FontUnits) {
    TABLE.with(|t| t.borrow_mut().insert(key(f), u));
    MISSING.with(|m| m.borrow_mut().retain(|x| key(x) != key(f)));
}
