//! Vários realms num só `Runtime` (ex.: o `window` de cada iframe).
//!
//! Cada função lembra o realm onde foi criada (`Closure::realm`,
//! `Native::realm`). Chamá-la troca os intrínsecos atuais (`Runtime::realm`
//! e as declarações léxicas globais) pelos do realm dela; o frame guarda o
//! realm anterior (`Frame::saved_realm`) e o restaura quando sai, inclusive
//! por exceção. Assim todo `rt.realm.X` é o "current Realm Record" da spec.
//! Os símbolos bem conhecidos e o registro de `Symbol.for` são do agente
//! (compartilhados), como na spec.

use std::collections::HashMap;

use super::{Realm, RealmId, RealmSlot, Runtime};
use crate::value::ObjRef;

/// Teto de realms por runtime (cada um custa os intrínsecos inteiros).
pub const MAX_REALMS: usize = 256;

impl Runtime {
    /// Torna `id` o realm atual (barato quando já é).
    #[inline]
    pub(crate) fn enter_realm(&mut self, id: RealmId) {
        if id != self.cur_realm {
            self.switch_realm(id);
        }
    }

    #[cold]
    fn switch_realm(&mut self, id: RealmId) {
        let Some(slot) = self.realms.get_mut(id as usize).and_then(Option::take) else {
            return;
        };
        let RealmSlot { realm, global_lex } = *slot;
        let old = RealmSlot {
            realm: std::mem::replace(&mut self.realm, realm),
            global_lex: std::mem::replace(&mut self.global_lex, global_lex),
        };
        self.realms[self.cur_realm as usize] = Some(Box::new(old));
        self.cur_realm = id;
    }

    /// Intrínsecos do realm `id` (o atual ou um guardado).
    pub(crate) fn realm_ref(&self, id: RealmId) -> &Realm {
        if id == self.cur_realm {
            return &self.realm;
        }
        match self.realms.get(id as usize) {
            Some(Some(slot)) => &slot.realm,
            _ => &self.realm,
        }
    }

    /// Cria um realm novo, com todos os objetos padrão próprios (outro
    /// `Object`, `Array`, `Function`...), e devolve o id e o objeto global
    /// dele. `None` se já há `MAX_REALMS`.
    pub fn create_realm(&mut self) -> Option<(RealmId, ObjRef)> {
        if self.realms.len() >= MAX_REALMS {
            return None;
        }
        let id = self.realms.len() as RealmId;
        self.realms.push(Some(Box::new(RealmSlot {
            realm: Realm::default(),
            global_lex: HashMap::default(),
        })));
        let prev = self.cur_realm;
        self.enter_realm(id);
        crate::builtins::setup(self);
        let g = self.global_obj();
        self.enter_realm(prev);
        Some((id, g))
    }

    /// Id do realm atual (0 = o principal).
    pub fn current_realm(&self) -> RealmId {
        self.cur_realm
    }

    /// Objeto global do realm `id`.
    pub fn realm_global(&self, id: RealmId) -> Option<ObjRef> {
        if id as usize >= self.realms.len() {
            return None;
        }
        self.realm_ref(id).global
    }

    /// Roda `f` com `id` como realm atual (ex.: avaliar um script no
    /// `window` de um iframe) e volta ao anterior.
    pub fn with_realm<T>(&mut self, id: RealmId, f: impl FnOnce(&mut Runtime) -> T) -> T {
        let prev = self.cur_realm;
        self.enter_realm(id);
        let r = f(self);
        self.enter_realm(prev);
        r
    }
}
