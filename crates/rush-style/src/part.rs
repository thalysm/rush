//! O endereço de um pseudo-elemento gerado (`::before`, `::after`,
//! `::backdrop`) nos mapas por [`NodeId`]: as animações, as transições e os
//! eventos deles seguem o mesmo caminho dos elementos. O número fica acima
//! de qualquer nó do documento ([`crate::Styles::get`] o entende), e nunca
//! serve para perguntar algo ao documento: para isso há [`owner`].

use rush_dom::NodeId;

use crate::{ComputedStyle, Pseudos};

const PART: u32 = 1 << 30;

pub const BEFORE: u32 = 0;
pub const AFTER: u32 = 1;
pub const BACKDROP: u32 = 2;

pub const ALL: [u32; 3] = [BEFORE, AFTER, BACKDROP];
const NAMES: [&str; 3] = ["::before", "::after", "::backdrop"];

pub fn of(host: NodeId, which: u32) -> NodeId {
    NodeId(PART | (host.0 * 4 + which))
}

/// O elemento e qual dos pseudo-elementos dele, se `n` é um.
pub fn split(n: NodeId) -> Option<(NodeId, u32)> {
    let k = n.0 ^ PART;
    (n.0 & PART != 0).then_some((NodeId(k / 4), k % 4))
}

/// O elemento de `n`: ele mesmo ou o dono do pseudo-elemento.
pub fn owner(n: NodeId) -> NodeId {
    split(n).map_or(n, |p| p.0)
}

/// `::before`, `::after`... Vazio para um elemento.
pub fn name(n: NodeId) -> &'static str {
    split(n).map_or("", |(_, w)| NAMES[w as usize % NAMES.len()])
}

/// O número do pseudo-elemento chamado `name`.
pub fn named(name: &str) -> Option<u32> {
    let i = NAMES.iter().position(|n| n.eq_ignore_ascii_case(name))?;
    Some(ALL[i])
}

/// Os pseudo-elementos que `s`, estilo de `host`, gera.
pub fn list(host: NodeId, s: &ComputedStyle) -> impl Iterator<Item = (NodeId, &ComputedStyle)> {
    let p = s.pseudo.as_deref();
    ALL.into_iter()
        .filter_map(move |w| Some((of(host, w), p?.part(w)?)))
}

impl Pseudos {
    pub fn part(&self, which: u32) -> Option<&ComputedStyle> {
        match which {
            BEFORE => self.before.as_ref(),
            AFTER => self.after.as_ref(),
            _ => self.backdrop.as_ref(),
        }
    }

    pub(crate) fn part_mut(&mut self, which: u32) -> Option<&mut ComputedStyle> {
        match which {
            BEFORE => self.before.as_mut(),
            AFTER => self.after.as_mut(),
            _ => self.backdrop.as_mut(),
        }
    }
}
