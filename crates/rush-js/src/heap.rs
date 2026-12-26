//! Heap da VM: arenas indexadas por alças `u32` e coletor mark-sweep preciso.
//!
//! Cada tipo de célula (objetos, strings, símbolos, ambientes, shapes) mora
//! na sua arena (`Vec<Option<T>>` com lista de livres). Nada de `Rc` entre
//! células do heap, então ciclos não vazam; nada de `unsafe`.
//!
//! As raízes são passadas pelo runtime a cada coleta (pilha da VM, frames,
//! globais, raízes do embutidor). A coleta só roda em pontos seguros, onde
//! todo valor vivo está numa raiz.

use std::cell::{Cell, OnceCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use crate::bigint::BigInt;
use crate::bytecode::{Code, FuncInfo};
use crate::lexer::FastBuild;
use crate::string::JsString;
use crate::value::{BigRef, EnvRef, Key, ObjRef, Packed, StrRef, SymRef, Value};
use crate::vm::Runtime;

/// Atributos de propriedade.
pub(crate) const WRITABLE: u8 = 1;
pub(crate) const ENUMERABLE: u8 = 2;
pub(crate) const CONFIGURABLE: u8 = 4;
/// O valor guardado é um objeto `Accessor` (get/set).
pub(crate) const ACCESSOR: u8 = 8;
/// Propriedade comum criada por atribuição.
pub(crate) const DEFAULT_ATTRS: u8 = WRITABLE | ENUMERABLE | CONFIGURABLE;
/// Métodos embutidos e de classe: não enumeráveis.
pub(crate) const HIDDEN: u8 = WRITABLE | CONFIGURABLE;

/// Shape de objetos em modo dicionário (sem shape compartilhada).
pub(crate) const DICT_SHAPE: u32 = u32::MAX;
/// Acima disso o objeto vira dicionário: limita a árvore de transições e o
/// custo da busca linear na cadeia de shapes.
pub(crate) const MAX_SHAPE_PROPS: u32 = 32;
/// Maior primeira caixa de slots (o que sobra sai na coleta).
const MAX_SLOT_HINT: usize = 8;
/// Maior índice que ainda cresce o vetor denso de elementos sem cerimônia.
const MAX_DENSE_GAP: usize = 1024;
const MAX_ARRAY_DENSE: usize = 1 << 26;

/// Função nativa: `(runtime, this, argumentos) -> resultado ou exceção`.
pub type NativeFn = fn(&mut Runtime, Value, &[Value]) -> Result<Value, Value>;

// ------------------------------------------------------------------ arenas

pub(crate) struct Arena<T> {
    pub(crate) items: Vec<Option<T>>,
    free: Vec<u32>,
    /// Varredura preguiçosa: células já mortas (inalcançáveis) cujo valor
    /// ainda não foi destruído. A coleta só as anota; a alocação as libera
    /// aos poucos, quando a lista de livres acaba. Destruir é a parte cara
    /// da varredura (um `free` por caixa), e assim ela sai da pausa.
    pending: Vec<u32>,
    /// Um bit por célula de `pending`: a pergunta de [`Arena::is_pending`]
    /// vem a cada acesso a uma coleção do DOM, e a lista pode ser enorme.
    dead: Vec<u64>,
    pub(crate) marks: Vec<u64>,
    pub(crate) live: usize,
    /// Modo de teste: não reaproveita índices, para que uma alça pendurada
    /// cause pânico em vez de apontar para outra célula.
    pub(crate) no_reuse: bool,
}

impl<T> Default for Arena<T> {
    fn default() -> Self {
        Arena {
            items: Vec::new(),
            free: Vec::new(),
            pending: Vec::new(),
            dead: Vec::new(),
            marks: Vec::new(),
            live: 0,
            no_reuse: false,
        }
    }
}

/// Células mortas destruídas por vez quando a lista de livres esvazia.
const PENDING_STEP: usize = 64;

impl<T> Arena<T> {
    fn alloc(&mut self, v: T) -> u32 {
        self.live += 1;
        if !self.no_reuse {
            if self.free.is_empty() && !self.pending.is_empty() {
                self.release_pending(PENDING_STEP);
            }
            if let Some(i) = self.free.pop() {
                self.items[i as usize] = Some(v);
                return i;
            }
        }
        let n = self.items.len();
        if n == self.items.capacity() {
            // Cresce 25% por vez, não dobrando: numa arena de centenas de
            // milhares de células, dobrar deixaria metade da memória como
            // células livres depois da coleta.
            self.items.reserve_exact((n / 4).max(256));
        }
        self.items.push(Some(v));
        n as u32
    }

    #[inline]
    pub(crate) fn get(&self, i: u32) -> &T {
        match self.items.get(i as usize) {
            Some(Some(v)) => v,
            _ => panic!("rush-js: alça de heap inválida ({i})"),
        }
    }

    #[inline]
    pub(crate) fn get_mut(&mut self, i: u32) -> &mut T {
        match self.items.get_mut(i as usize) {
            Some(Some(v)) => v,
            _ => panic!("rush-js: alça de heap inválida ({i})"),
        }
    }

    fn clear_marks(&mut self) {
        self.marks.clear();
        self.marks.resize(self.items.len().div_ceil(64), 0);
    }

    /// Estende os bits de marca às células novas sem apagar os antigos
    /// (coleta menor).
    fn grow_marks(&mut self) {
        let n = self.items.len().div_ceil(64);
        if self.marks.len() < n {
            self.marks.resize(n, 0);
        }
    }

    /// Libera as células de `list` não marcadas (coleta menor); `lazy` como
    /// em [`Arena::sweep`].
    fn sweep_list(&mut self, list: &[u32], mut f: impl FnMut(u32, &T), lazy: bool) -> usize {
        let mut freed = 0;
        for &i in list {
            if is_set(&self.marks, i) || !matches!(self.items.get(i as usize), Some(Some(_))) {
                continue;
            }
            freed += 1;
            if lazy {
                self.put_off(i);
            } else if let Some(v) = self.items[i as usize].take() {
                f(i, &v);
                if !self.no_reuse {
                    self.free.push(i);
                }
            }
        }
        self.live -= freed;
        freed
    }

    #[inline]
    fn is_marked(&self, i: u32) -> bool {
        is_set(&self.marks, i)
    }

    /// Destrói até `n` células mortas pendentes.
    fn release_pending(&mut self, n: usize) {
        for _ in 0..n {
            let Some(i) = self.pending.pop() else { break };
            self.dead[i as usize / 64] &= !(1 << (i % 64));
            self.items[i as usize] = None;
            if !self.no_reuse {
                self.free.push(i);
            }
        }
    }

    /// A célula morreu e espera a varredura preguiçosa.
    pub(crate) fn is_pending(&self, i: u32) -> bool {
        is_set(&self.dead, i)
    }

    /// Deixa a célula morta para a varredura preguiçosa.
    fn put_off(&mut self, i: u32) {
        let w = i as usize / 64;
        if self.dead.len() <= w {
            self.dead
                .resize(self.items.len().div_ceil(64).max(w + 1), 0);
        }
        self.dead[w] |= 1 << (i % 64);
        self.pending.push(i);
    }

    /// Termina a varredura preguiçosa (antes de uma coleta).
    fn finish_pending(&mut self) {
        self.release_pending(usize::MAX);
        if self.pending.capacity() > 1 << 16 {
            self.pending.shrink_to(1 << 12);
        }
    }

    /// Libera as células não marcadas; `f` recebe cada uma antes de sumir.
    /// `lazy`: só anota as mortas (ver `pending`); aí `f` não é chamada.
    fn sweep(&mut self, mut f: impl FnMut(u32, &T), lazy: bool) -> usize {
        let mut freed = 0;
        for i in 0..self.items.len() {
            if self.items[i].is_some() && !is_set(&self.marks, i as u32) {
                if lazy {
                    self.put_off(i as u32);
                } else if let Some(v) = self.items[i].take() {
                    f(i as u32, &v);
                }
                freed += 1;
            }
        }
        self.live -= freed;
        // `pop` dá o menor índice primeiro.
        self.pending.reverse();
        if self.no_reuse {
            return freed;
        }
        // A cauda vazia volta para o sistema (picos de lixo temporário não
        // deixam a arena grande para sempre)...
        while matches!(self.items.last(), Some(None)) {
            self.items.pop();
        }
        let len = self.items.len();
        if self.items.capacity() > 1024 && self.items.capacity() - len > len / 4 {
            self.items.shrink_to(len + len / 8);
        }
        // ...e a lista de livres é refeita em ordem decrescente: `pop` dá o
        // menor índice, o que concentra os vivos no começo da arena.
        self.free.clear();
        for i in (0..len).rev() {
            if self.items[i].is_none() {
                self.free.push(i as u32);
            }
        }
        if self.free.capacity() > 1024 && self.free.capacity() / 2 > self.free.len() {
            self.free.shrink_to_fit();
        }
        freed
    }
}

/// Tira da tabela de internação uma string que morreu.
fn unintern(
    intern: &mut HashMap<u64, StrRef, FastBuild>,
    more: &mut HashMap<u64, Vec<StrRef>, FastBuild>,
    i: u32,
    c: &StrCell,
) {
    if !c.interned {
        return;
    }
    // O hash não fica na célula (8 bytes a menos por string).
    let h = c.text().content_hash();
    if intern.get(&h).is_some_and(|r| r.0 == i) {
        // Sai da tabela principal; uma colisão (se houver) sobe.
        match more.get_mut(&h).and_then(|b| b.pop()) {
            Some(n) => {
                intern.insert(h, n);
            }
            None => {
                intern.remove(&h);
            }
        }
    }
    if let Some(b) = more.get_mut(&h) {
        b.retain(|r| r.0 != i);
        if b.is_empty() {
            more.remove(&h);
        }
    }
}

#[inline]
fn is_set(bits: &[u64], i: u32) -> bool {
    bits.get(i as usize / 64)
        .is_some_and(|w| w & (1 << (i % 64)) != 0)
}

/// Marca o bit; devolve `true` se ainda não estava marcado.
#[inline]
fn set_bit(bits: &mut [u64], i: u32) -> bool {
    let w = &mut bits[i as usize / 64];
    let m = 1u64 << (i % 64);
    if *w & m != 0 {
        false
    } else {
        *w |= m;
        true
    }
}

// ----------------------------------------------------------------- células

pub(crate) struct StrCell {
    /// Texto; vazio enquanto a corda (`rope`) não foi achatada.
    s: OnceCell<JsString>,
    /// Concatenação ainda não achatada (ver [`Heap::concat`]).
    rope: Option<Box<Rope>>,
    pub(crate) interned: bool,
    /// Nunca coletada (nomes vindos do código compilado).
    pub(crate) pinned: bool,
}

/// Corda: `left + right` guardada sem copiar. O texto só é montado (de uma
/// vez, percorrendo as folhas) quando alguém o lê; `s += x` num laço fica
/// linear em vez de quadrático.
struct Rope {
    left: StrRef,
    right: StrRef,
    len: u32,
    /// Todas as folhas são Latin-1.
    latin1: bool,
}

impl StrCell {
    fn flat(s: JsString) -> StrCell {
        StrCell {
            s: OnceCell::from(s),
            rope: None,
            interned: false,
            pinned: false,
        }
    }

    /// Texto já montado (strings internadas nunca são cordas).
    fn text(&self) -> &JsString {
        self.s.get().expect("rush-js: corda sem texto")
    }

    /// Bytes do texto (ou da corda, se ainda não achatada).
    fn byte_size(&self) -> usize {
        match self.s.get() {
            Some(s) => s.byte_size() + if self.rope.is_some() { 16 } else { 0 },
            None => 16,
        }
    }
}

/// Abaixo disso a concatenação copia (uma corda custa uma caixa a mais).
const ROPE_MIN: usize = 256;

pub(crate) struct SymbolData {
    pub(crate) desc: Option<StrRef>,
    /// Nome privado de classe (`#x`): invisível para reflexão.
    pub(crate) private: bool,
}

pub(crate) struct Env {
    /// Tamanho fixo (decidido pelo compilador): sem a capacidade do `Vec`.
    slots: Box<[Packed]>,
    /// Índice do pai + 1 (0 = sem pai).
    parent: u32,
    /// Velho e fora do conjunto lembrado (ver [`Heap::env_mut`]).
    old_clean: bool,
}

impl Env {
    #[inline]
    pub(crate) fn parent(&self) -> Option<EnvRef> {
        match self.parent {
            0 => None,
            p => Some(EnvRef(p - 1)),
        }
    }

    #[inline]
    pub(crate) fn get(&self, i: usize) -> Value {
        self.slots[i].get()
    }

    #[inline]
    pub(crate) fn set(&mut self, i: usize, v: Value) {
        self.slots[i] = Packed::new(v);
    }

    pub(crate) fn get_opt(&self, i: usize) -> Option<Value> {
        self.slots.get(i).map(|p| p.get())
    }

    #[allow(dead_code)]
    pub(crate) fn len(&self) -> usize {
        self.slots.len()
    }

    #[allow(dead_code)]
    pub(crate) fn values(&self) -> Vec<Value> {
        self.slots.iter().map(|p| p.get()).collect()
    }
}

/// Até tantas propriedades, percorrer a shape sai mais barato que lembrar.
const SHORT_SHAPE: u32 = 4;
const NO_SLOT: u16 = u16::MAX;

/// Resposta guardada de uma busca numa shape (`shape` 0: vazia).
#[derive(Clone, Copy, Default)]
struct ShapeHit {
    shape: u32,
    key: u32,
    slot: u16,
    kind: u8,
    attrs: u8,
}

/// Transição guardada (`to` 0: vazia).
#[derive(Clone, Copy, Default)]
struct AddHit {
    shape: u32,
    key: u32,
    to: u32,
    kind: u8,
    attrs: u8,
}

/// O que a subida pelos protótipos achou (ver [`Heap::find_in_chain`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Chain {
    /// Dono, lugar e atributos.
    Found(ObjRef, PropLoc, u8),
    Absent,
    /// Há no caminho quem responda por conta própria (um Proxy).
    Unknown,
}

#[derive(Clone, Copy)]
struct ChainHit {
    gen: u64,
    proto: u32,
    key: u32,
    kind: u8,
    found: Chain,
}

/// Buscas de propriedade já feitas, em tabelas de tamanho fixo (a mais nova
/// toma o lugar). Valem até a próxima coleta.
struct Memo {
    shapes: Box<[Cell<ShapeHit>]>,
    adds: Box<[AddHit]>,
    chains: Box<[ChainHit]>,
    /// Só valem as subidas desta geração.
    gen: u64,
}

impl Default for Memo {
    fn default() -> Self {
        let none = ChainHit {
            gen: 0,
            proto: 0,
            key: 0,
            kind: 0,
            found: Chain::Absent,
        };
        Memo {
            shapes: vec![Cell::default(); 1024].into(),
            adds: vec![AddHit::default(); 512].into(),
            chains: vec![none; 1024].into(),
            gen: 1,
        }
    }
}

impl Memo {
    fn clear(&mut self) {
        self.shapes.iter().for_each(|c| c.set(ShapeHit::default()));
        self.adds.fill(AddHit::default());
        self.gen += 1;
    }
}

/// Lugar de (`a`, chave) numa tabela de `len` (potência de 2) entradas.
#[inline]
fn memo_slot(a: u32, key: u32, kind: u8, len: usize) -> usize {
    let h = (a.wrapping_mul(0x9E37_79B1) ^ key.wrapping_add((kind as u32) << 30))
        .wrapping_mul(0x85EB_CA6B);
    (h >> 16) as usize & (len - 1)
}

pub(crate) struct Shape {
    parent: u32,
    key: Key,
    attrs: u8,
    /// Número de propriedades (o slot desta é `len - 1`).
    len: u32,
    /// Só vale na primeira propriedade (`len == 1`): quantas os objetos que
    /// começam por ela costumam ter. A caixa de slots já nasce desse tamanho.
    hint: std::cell::Cell<u8>,
    transitions: Vec<(Key, u8, u32)>,
}

/// Entrada de dicionário em 16 bytes: valor, carga da chave e um byte com
/// atributos (bits 0..3), "viva" (bit 4) e o tipo da chave (bits 5..6).
#[derive(Clone, Copy)]
pub(crate) struct DictEntry {
    value: Packed,
    key: u32,
    meta: u8,
}

const DICT_LIVE: u8 = 0x10;

impl DictEntry {
    fn new(key: Key, value: Value, attrs: u8) -> DictEntry {
        let (kind, k) = key.split();
        DictEntry {
            value: Packed::new(value),
            key: k,
            meta: (attrs & 0x0F) | DICT_LIVE | (kind << 5),
        }
    }

    #[inline]
    pub(crate) fn key(&self) -> Key {
        Key::join(self.meta >> 5, self.key)
    }

    #[inline]
    pub(crate) fn attrs(&self) -> u8 {
        self.meta & 0x0F
    }

    #[inline]
    pub(crate) fn live(&self) -> bool {
        self.meta & DICT_LIVE != 0
    }

    #[inline]
    pub(crate) fn value(&self) -> Value {
        self.value.get()
    }

    #[inline]
    pub(crate) fn set_value(&mut self, v: Value) {
        self.value = Packed::new(v);
    }

    fn set_attrs(&mut self, a: u8) {
        self.meta = (self.meta & !0x0F) | (a & 0x0F);
    }
}

/// Até aqui, a busca no dicionário é linear (sem tabela de hash).
const DICT_LINEAR: usize = 8;

/// Propriedades em modo dicionário: ordem de inserção + índice por chave
/// (o índice só existe a partir de [`DICT_LINEAR`] entradas).
#[derive(Default)]
pub(crate) struct Dict {
    pub(crate) entries: Vec<DictEntry>,
    map: HashMap<Key, u32, FastBuild>,
    holes: usize,
}

impl Dict {
    fn find(&self, k: Key) -> Option<u32> {
        if self.entries.len() <= DICT_LINEAR {
            let (kind, v) = k.split();
            let meta = DICT_LIVE | (kind << 5);
            return self
                .entries
                .iter()
                .position(|e| e.key == v && e.meta & 0xF0 == meta)
                .map(|i| i as u32);
        }
        self.map.get(&k).copied()
    }

    fn insert(&mut self, key: Key, value: Value, attrs: u8) -> u32 {
        let i = self.entries.len() as u32;
        self.entries.push(DictEntry::new(key, value, attrs));
        if self.entries.len() > DICT_LINEAR {
            if self.map.is_empty() {
                self.rebuild_map();
            } else {
                self.map.insert(key, i);
            }
        }
        i
    }

    fn rebuild_map(&mut self) {
        self.map.clear();
        if self.entries.len() > DICT_LINEAR {
            self.map.reserve(self.entries.len());
            for (j, e) in self.entries.iter().enumerate() {
                if e.live() {
                    self.map.insert(e.key(), j as u32);
                }
            }
        } else {
            self.map.shrink_to_fit();
        }
    }

    fn remove(&mut self, k: Key) -> bool {
        let Some(i) = self.find(k) else {
            return false;
        };
        self.map.remove(&k);
        let e = &mut self.entries[i as usize];
        e.meta &= !DICT_LIVE;
        e.value = Packed::UNDEFINED;
        self.holes += 1;
        if self.holes > 16 && self.holes * 2 > self.entries.len() {
            self.entries.retain(|e| e.live());
            self.rebuild_map();
            self.holes = 0;
        }
        true
    }

    fn heap_bytes(&self) -> usize {
        std::mem::size_of::<Dict>()
            + self.entries.capacity() * std::mem::size_of::<DictEntry>()
            + self.map.capacity() * 13
    }
}

/// `Vec` que só ocupa 8 bytes enquanto vazio (a maioria nunca recebe nada).
#[allow(clippy::box_collection)]
pub(crate) struct LazyVec<T>(Option<Box<Vec<T>>>);

impl<T> Default for LazyVec<T> {
    fn default() -> Self {
        LazyVec(None)
    }
}

impl<T> std::ops::Deref for LazyVec<T> {
    type Target = [T];
    #[inline]
    fn deref(&self) -> &[T] {
        match &self.0 {
            Some(v) => v,
            None => &[],
        }
    }
}

impl<T> LazyVec<T> {
    pub(crate) fn push(&mut self, v: T) {
        self.0.get_or_insert_with(Default::default).push(v);
    }

    fn heap_bytes(&self) -> usize {
        self.0
            .as_ref()
            .map_or(0, |v| 24 + v.capacity() * std::mem::size_of::<T>())
    }
}

/// Que tipo de construtor uma função é.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CtorKind {
    /// Função comum (`function`): pode ser chamada e construída.
    Normal,
    /// Método, arrow, getter: não constrói.
    None,
    /// Construtor de classe base.
    Base,
    /// Construtor de classe derivada (`extends`).
    Derived,
}

pub(crate) struct Closure {
    pub(crate) info: Rc<FuncInfo>,
    pub(crate) env: Option<EnvRef>,
    pub(crate) home: Option<ObjRef>,
    /// Campos de instância da classe: (chave, inicializador ou valor, tipo
    /// `FIELD_PUBLIC`/`PRIV_*`).
    pub(crate) fields: LazyVec<(Value, Value, u8)>,
    /// Arrows: `this` e `new.target` léxicos, capturados na criação.
    this_val: Packed,
    new_target: Packed,
    pub(crate) ctor: CtorKind,
    /// Realm onde a função foi criada.
    pub(crate) realm: u16,
}

impl Closure {
    pub(crate) fn new(
        info: Rc<FuncInfo>,
        env: Option<EnvRef>,
        home: Option<ObjRef>,
        ctor: CtorKind,
        this_val: Value,
        new_target: Value,
        realm: u16,
    ) -> Closure {
        Closure {
            info,
            env,
            home,
            fields: LazyVec::default(),
            this_val: Packed::new(this_val),
            new_target: Packed::new(new_target),
            ctor,
            realm,
        }
    }

    #[inline]
    pub(crate) fn this_val(&self) -> Value {
        self.this_val.get()
    }

    #[inline]
    pub(crate) fn new_target(&self) -> Value {
        self.new_target.get()
    }
}

/// Atalho de uma função nativa para os argumentos comuns: não chama JS, não
/// aloca nem lança. `None`: segue pelo caminho completo.
pub(crate) type LeafFn = fn(&Heap, Value, &[Value]) -> Option<Value>;

pub(crate) struct Native {
    pub(crate) f: NativeFn,
    pub(crate) leaf: Option<LeafFn>,
    pub(crate) ctor: bool,
    /// Dado livre do embutidor (ex.: o nó do DOM ligado à função).
    pub(crate) data: Value,
    /// Realm onde a função foi criada.
    pub(crate) realm: u16,
}

pub(crate) struct Bound {
    pub(crate) target: ObjRef,
    pub(crate) this: Value,
    pub(crate) args: Vec<Value>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum IterKind {
    Keys,
    Values,
    Entries,
}

pub(crate) struct ArrayIter {
    pub(crate) target: Value,
    pub(crate) index: u32,
    pub(crate) kind: IterKind,
    pub(crate) done: bool,
}

pub(crate) struct ForIn {
    pub(crate) obj: Value,
    pub(crate) keys: Vec<Value>,
    pub(crate) pos: usize,
}

pub(crate) struct Accessor {
    pub(crate) get: Value,
    pub(crate) set: Value,
}

// ------------------------------------------------- geradores e async

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CoKind {
    Generator,
    Async,
    AsyncGenerator,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CoState {
    /// Criado, corpo ainda não começou (geradores).
    SuspendedStart,
    /// Parado num `yield`.
    SuspendedYield,
    /// Rodando, ou parado num `await` (o frame fica salvo em `frame`).
    Executing,
    /// Gerador assíncrono esperando o valor de um `return(v)`.
    AwaitingReturn,
    Completed,
}

/// Frame suspenso: registradores e pilha de operandos copiados do frame.
pub(crate) struct SavedFrame {
    pub(crate) code: Rc<Code>,
    pub(crate) pc: usize,
    pub(crate) env: Option<EnvRef>,
    pub(crate) this: Value,
    pub(crate) callee: Option<ObjRef>,
    pub(crate) new_target: Value,
    /// `stack[base..]` no momento da suspensão.
    pub(crate) regs: Vec<Value>,
    /// Handlers de exceção ativos: (pc, sp relativo à base, ambiente).
    pub(crate) handlers: Vec<(usize, usize, Option<EnvRef>)>,
    /// Realm em que o frame rodava (volta a ele na retomada).
    pub(crate) realm: u16,
}

/// Pedido pendente de um gerador assíncrono.
pub(crate) struct AsyncGenRequest {
    /// `RESUME_*` (next, throw, return).
    pub(crate) mode: u8,
    pub(crate) value: Value,
    pub(crate) promise: ObjRef,
}

pub(crate) struct Coroutine {
    pub(crate) kind: CoKind,
    pub(crate) state: CoState,
    pub(crate) frame: Option<Box<SavedFrame>>,
    /// Funções async: a promise do resultado.
    pub(crate) promise: Value,
    pub(crate) queue: VecDeque<AsyncGenRequest>,
    /// O último `yield` veio de `yield*`: o objeto resultado já está pronto.
    pub(crate) raw_result: bool,
}

// ---------------------------------------------------------------- promises

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PState {
    Pending,
    Fulfilled,
    Rejected,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ReactKind {
    /// Handlers de JS (`then`); `cap` recebe o resultado.
    Js,
    /// Retoma a corrotina em `on_ful` (await).
    Await,
    /// Gerador assíncrono em `on_ful` esperando o valor de `return`.
    AsyncGenReturn,
    /// Iterador assíncrono criado de um síncrono: resolve `cap` com
    /// `{ value, done }` (`on_rej` guarda `done`).
    AsyncFromSync,
}

#[derive(Clone, Copy)]
pub(crate) struct Reaction {
    pub(crate) kind: ReactKind,
    /// Promise derivada (`Undefined` se não houver) e suas funções de
    /// resolução (`Undefined` = resolução interna, sem objetos de função).
    pub(crate) cap: Value,
    pub(crate) resolve: Value,
    pub(crate) reject: Value,
    pub(crate) on_ful: Value,
    pub(crate) on_rej: Value,
}

pub(crate) struct PromiseData {
    pub(crate) state: PState,
    pub(crate) result: Value,
    pub(crate) reactions: Vec<Reaction>,
    pub(crate) handled: bool,
}

// ----------------------------------------------------------- coleções

/// Chave de `Map`/`Set` com igualdade SameValueZero (strings internadas).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) enum MapKey {
    Undef,
    Null,
    Bool(bool),
    Num(u64),
    Str(StrRef),
    Sym(SymRef),
    Obj(ObjRef),
    Big(Box<str>),
}

/// Tabela ordenada de `Map`/`Set`: as apagadas viram `Empty` (os
/// iteradores seguem por índice) e são compactadas quando ninguém itera.
#[derive(Default)]
pub(crate) struct MapData {
    pub(crate) entries: Vec<(Value, Value)>,
    pub(crate) index: HashMap<MapKey, u32, FastBuild>,
    pub(crate) deleted: usize,
    /// Iteradores vivos ainda não terminados (recontado a cada coleta).
    pub(crate) iterating: u32,
}

impl MapData {
    pub(crate) fn live(&self) -> usize {
        self.entries.len() - self.deleted
    }

    /// Tira as entradas apagadas, se ninguém estiver iterando.
    pub(crate) fn compact_if_needed(&mut self) {
        if self.iterating > 0 || self.deleted < 16 || self.deleted * 2 < self.entries.len() {
            return;
        }
        let mut new_pos = Vec::with_capacity(self.entries.len());
        let mut n = 0u32;
        for (k, _) in &self.entries {
            new_pos.push(n);
            if !k.is_empty() {
                n += 1;
            }
        }
        for v in self.index.values_mut() {
            *v = new_pos[*v as usize];
        }
        self.entries.retain(|(k, _)| !k.is_empty());
        self.deleted = 0;
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum WeakKey {
    Obj(ObjRef),
    Sym(SymRef),
}

pub(crate) struct FinCell {
    /// `None`: o alvo morreu e a célula espera o job de limpeza (até lá,
    /// `unregister` ainda a remove, como no spec).
    pub(crate) target: Option<WeakKey>,
    pub(crate) held: Value,
    pub(crate) token: Option<WeakKey>,
}

pub(crate) struct FinReg {
    pub(crate) callback: Value,
    pub(crate) cells: Vec<FinCell>,
}

/// Iterador nativo genérico (Map, Set, matchAll...).
pub(crate) struct NativeIter {
    /// Qual iterador é (`ITER_*` dos builtins).
    pub(crate) tag: u8,
    pub(crate) kind: IterKind,
    pub(crate) target: Value,
    pub(crate) index: usize,
    pub(crate) done: bool,
    pub(crate) extra: Vec<Value>,
}

// ------------------------------------------------------ outros exóticos

pub(crate) struct RegExpData {
    pub(crate) source: StrRef,
    pub(crate) flags: StrRef,
    pub(crate) prog: Rc<crate::regexp::Program>,
}

pub(crate) struct ProxyData {
    /// `Null` depois de revogado.
    pub(crate) target: Value,
    pub(crate) handler: Value,
    pub(crate) callable: bool,
    pub(crate) ctor: bool,
    /// Objeto exótico do embutidor: `(etiqueta, identificador)`. O
    /// manipulador é `Null` e quem responde são as [`ExoticOps`] da etiqueta;
    /// o alvo guarda o protótipo e as propriedades avulsas.
    pub(crate) native: Option<(u32, u64)>,
}

/// Lê a propriedade nomeada de um exótico, se existir.
pub type NamedGet = fn(&mut crate::vm::Runtime, u64, &str) -> Option<Value>;

/// Propriedades virtuais de um objeto exótico do embutidor (coleções vivas
/// do DOM, `NamedNodeMap`...).
#[derive(Clone, Copy)]
pub struct ExoticOps {
    /// Quantos índices existem.
    pub len: fn(&mut crate::vm::Runtime, u64) -> u32,
    pub index: fn(&mut crate::vm::Runtime, u64, u32) -> Option<Value>,
    /// Propriedade nomeada; perde para as do protótipo.
    pub named: Option<NamedGet>,
    pub names: Option<fn(&mut crate::vm::Runtime, u64) -> Vec<String>>,
}

pub(crate) struct BufData {
    pub(crate) data: Vec<u8>,
    pub(crate) detached: bool,
    pub(crate) shared: bool,
    pub(crate) max_len: Option<usize>,
    /// Memória de fora do heap (a memória linear do WebAssembly): os bytes
    /// moram em `ext` e `data` fica vazio.
    pub(crate) ext: Option<Box<ExtBuf>>,
}

/// Bytes externos de um `ArrayBuffer`, com o tamanho visto na criação. Se
/// o dono mudar o tamanho (`memory.grow`), o buffer passa a se comportar
/// como desligado, como manda a API JS do WebAssembly.
pub(crate) struct ExtBuf {
    pub(crate) mem: std::rc::Rc<std::cell::RefCell<Vec<u8>>>,
    pub(crate) len: usize,
}

impl BufData {
    pub(crate) fn is_detached(&self) -> bool {
        self.detached
            || self
                .ext
                .as_ref()
                .is_some_and(|e| e.mem.try_borrow().is_ok_and(|m| m.len() != e.len))
    }

    /// Tamanho em bytes (0 se desligado).
    pub(crate) fn byte_len(&self) -> usize {
        if self.is_detached() {
            0
        } else if let Some(e) = &self.ext {
            e.len
        } else {
            self.data.len()
        }
    }

    /// Copia `out.len()` bytes a partir de `at` (falso fora dos limites).
    pub(crate) fn read(&self, at: usize, out: &mut [u8]) -> bool {
        let end = at + out.len();
        if end > self.byte_len() {
            return false;
        }
        match &self.ext {
            Some(e) => match e.mem.try_borrow() {
                Ok(m) => {
                    out.copy_from_slice(&m[at..end]);
                    true
                }
                Err(_) => false,
            },
            None => {
                out.copy_from_slice(&self.data[at..end]);
                true
            }
        }
    }

    pub(crate) fn write(&mut self, at: usize, src: &[u8]) -> bool {
        let end = at + src.len();
        if end > self.byte_len() {
            return false;
        }
        match &self.ext {
            Some(e) => match e.mem.try_borrow_mut() {
                Ok(mut m) => {
                    m[at..end].copy_from_slice(src);
                    true
                }
                Err(_) => false,
            },
            None => {
                self.data[at..end].copy_from_slice(src);
                true
            }
        }
    }

    /// Cópia de `[a, b)`.
    pub(crate) fn copy_range(&self, a: usize, b: usize) -> Option<Vec<u8>> {
        if a > b {
            return None;
        }
        let mut v = vec![0u8; b - a];
        self.read(a, &mut v).then_some(v)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum TaKind {
    Int8,
    Uint8,
    Uint8Clamped,
    Int16,
    Uint16,
    Int32,
    Uint32,
    Float16,
    Float32,
    Float64,
    BigInt64,
    BigUint64,
}

impl TaKind {
    pub(crate) fn size(self) -> usize {
        match self {
            TaKind::Int8 | TaKind::Uint8 | TaKind::Uint8Clamped => 1,
            TaKind::Int16 | TaKind::Uint16 | TaKind::Float16 => 2,
            TaKind::Int32 | TaKind::Uint32 | TaKind::Float32 => 4,
            TaKind::Float64 | TaKind::BigInt64 | TaKind::BigUint64 => 8,
        }
    }

    pub(crate) fn is_big(self) -> bool {
        matches!(self, TaKind::BigInt64 | TaKind::BigUint64)
    }
}

pub(crate) struct TypedArrayData {
    pub(crate) buffer: ObjRef,
    pub(crate) kind: TaKind,
    /// Deslocamento em bytes.
    pub(crate) offset: usize,
    /// Comprimento em elementos (em bytes para DataView).
    pub(crate) length: usize,
    /// Acompanha o tamanho de um buffer redimensionável.
    pub(crate) tracking: bool,
}

pub(crate) enum ObjKind {
    Ordinary,
    Array,
    Function(Box<Closure>),
    Native(Box<Native>),
    Bound(Box<Bound>),
    Error,
    Boolean(bool),
    Number(f64),
    String(StrRef),
    Symbol(SymRef),
    Arguments,
    ArrayIter(Box<ArrayIter>),
    StringIter(Box<ArrayIter>),
    ForIn(Box<ForIn>),
    Accessor(Box<Accessor>),
    /// Objeto do embutidor (DOM, etc.): etiqueta e identificador livres.
    Host {
        tag: u32,
        /// O `u64` do embutidor em duas metades (mantém `ObjKind` em 16
        /// bytes: alinhamento 4 em vez de 8).
        id: [u32; 2],
    },
    /// Gerador, gerador assíncrono ou estado interno de função async.
    Coroutine(Box<Coroutine>),
    Promise(Box<PromiseData>),
    Map(Box<MapData>),
    Set(Box<MapData>),
    // Caixa para manter `ObjKind` pequeno (o mapa tem 48 bytes).
    #[allow(clippy::box_collection)]
    WeakMap(Box<HashMap<WeakKey, Value, FastBuild>>),
    #[allow(clippy::box_collection)]
    WeakSet(Box<HashMap<WeakKey, Value, FastBuild>>),
    /// Alvo do `WeakRef` (`None` depois de coletado).
    WeakRef(Option<WeakKey>),
    FinReg(Box<FinReg>),
    NativeIter(Box<NativeIter>),
    RegExp(Box<RegExpData>),
    Date(f64),
    BigInt(BigRef),
    Proxy(Box<ProxyData>),
    ArrayBuffer(Box<BufData>),
    TypedArray(Box<TypedArrayData>),
    DataView(Box<TypedArrayData>),
    /// Objeto de namespace de módulo (índice do módulo).
    Namespace(u32),
    /// Resultado de `JSON.rawJSON` (o texto está em `rawJSON`).
    RawJson,
}

/// Elementos indexados densos (`Empty` = buraco), guardados compactos.
/// A API fala `Value`; por dentro são `Packed` (8 bytes cada).
#[derive(Default)]
pub(crate) struct ElemVec(Vec<Packed>);

static NO_ELEMS: ElemVec = ElemVec(Vec::new());

impl ElemVec {
    pub(crate) fn from_values(v: Vec<Value>) -> ElemVec {
        ElemVec(v.into_iter().map(Packed::new).collect())
    }

    #[inline]
    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Elemento `i` (pode ser `Empty`, buraco); `None` fora do vetor.
    #[inline]
    pub(crate) fn get(&self, i: usize) -> Option<Value> {
        self.0.get(i).map(|p| p.get())
    }

    /// Elemento `i` (o índice precisa existir).
    #[inline]
    pub(crate) fn at(&self, i: usize) -> Value {
        self.0[i].get()
    }

    /// `true` se `i` existe e não é buraco.
    #[inline]
    pub(crate) fn has(&self, i: usize) -> bool {
        self.0.get(i).is_some_and(|p| !p.is_empty())
    }

    pub(crate) fn last(&self) -> Option<Value> {
        self.0.last().map(|p| p.get())
    }

    pub(crate) fn iter(&self) -> impl DoubleEndedIterator<Item = Value> + ExactSizeIterator + '_ {
        self.0.iter().map(|p| p.get())
    }

    pub(crate) fn to_vec(&self) -> Vec<Value> {
        self.iter().collect()
    }

    /// Cópia com buracos trocados por `undefined`.
    pub(crate) fn to_vec_filled(&self) -> Vec<Value> {
        self.0
            .iter()
            .map(|p| {
                if p.is_empty() {
                    Value::Undefined
                } else {
                    p.get()
                }
            })
            .collect()
    }

    pub(crate) fn slice(&self, a: usize, b: usize) -> Vec<Value> {
        self.0[a..b].iter().map(|p| p.get()).collect()
    }

    #[inline]
    pub(crate) fn set(&mut self, i: usize, v: Value) {
        self.0[i] = Packed::new(v);
    }

    /// Escreve se `i` existe e não é buraco.
    #[inline]
    pub(crate) fn set_existing(&mut self, i: usize, v: Value) -> bool {
        match self.0.get_mut(i) {
            Some(p) if !p.is_empty() => {
                *p = Packed::new(v);
                true
            }
            _ => false,
        }
    }

    #[inline]
    pub(crate) fn push(&mut self, v: Value) {
        self.0.push(Packed::new(v));
    }

    pub(crate) fn pop(&mut self) -> Option<Value> {
        self.0.pop().map(|p| p.get())
    }

    pub(crate) fn resize(&mut self, n: usize, v: Value) {
        self.0.resize(n, Packed::new(v));
    }

    #[allow(dead_code)]
    pub(crate) fn truncate(&mut self, n: usize) {
        self.0.truncate(n);
    }

    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }

    #[allow(dead_code)]
    pub(crate) fn insert(&mut self, i: usize, v: Value) {
        self.0.insert(i, Packed::new(v));
    }

    pub(crate) fn remove(&mut self, i: usize) -> Value {
        self.0.remove(i).get()
    }

    pub(crate) fn extend(&mut self, it: impl IntoIterator<Item = Value>) {
        self.0.extend(it.into_iter().map(Packed::new));
    }

    #[allow(dead_code)]
    pub(crate) fn reserve(&mut self, n: usize) {
        self.0.reserve(n);
    }

    pub(crate) fn reverse(&mut self) {
        self.0.reverse();
    }

    #[allow(dead_code)]
    pub(crate) fn swap(&mut self, a: usize, b: usize) {
        self.0.swap(a, b);
    }

    /// Tira `range` e devolve os valores tirados.
    #[allow(dead_code)]
    pub(crate) fn drain(&mut self, range: std::ops::Range<usize>) -> Vec<Value> {
        self.0.drain(range).map(|p| p.get()).collect()
    }

    /// Troca `range` por `items`; devolve os tirados.
    pub(crate) fn splice(
        &mut self,
        range: std::ops::Range<usize>,
        items: impl IntoIterator<Item = Value>,
    ) -> Vec<Value> {
        self.0
            .splice(range, items.into_iter().map(Packed::new))
            .map(|p| p.get())
            .collect()
    }

    /// Desloca `range` para começar em `dest` (como `copy_within`).
    #[allow(dead_code)]
    pub(crate) fn copy_within(&mut self, range: std::ops::Range<usize>, dest: usize) {
        self.0.copy_within(range, dest);
    }

    pub(crate) fn capacity(&self) -> usize {
        self.0.capacity()
    }

    pub(crate) fn raw(&self) -> &[Packed] {
        &self.0
    }
}

/// O que poucos objetos têm: elementos indexados e o modo dicionário. Fica
/// numa caixa opcional para o `Object` comum não pagar por eles.
#[derive(Default)]
pub(crate) struct Ext {
    pub(crate) elements: ElemVec,
    pub(crate) dict: Option<Box<Dict>>,
}

// Bits altos de `Object::proto`: o resto é o índice do protótipo + 1.
const PROTO_MASK: u32 = 0x07FF_FFFF;
/// Alguma resposta de [`Heap::find_in_chain`] passou por este objeto.
const F_IN_CHAIN: u32 = 1 << 27;
const F_NOT_EXTENSIBLE: u32 = 1 << 28;
const F_FROZEN: u32 = 1 << 29;
const F_SEALED: u32 = 1 << 30;
/// Velho e fora do conjunto lembrado: a próxima escrita passa pela barreira.
const F_OLD_CLEAN: u32 = 1 << 31;
/// Maior índice de objeto que cabe em `proto`.
const MAX_OBJECTS: usize = PROTO_MASK as usize - 1;

impl ObjKind {
    /// Tem propriedades que não estão na shape, no dicionário nem nos
    /// elementos.
    #[inline]
    pub(crate) fn answers_alone(&self) -> bool {
        matches!(
            self,
            ObjKind::Proxy(_) | ObjKind::Namespace(_) | ObjKind::TypedArray(_)
        )
    }
}

/// Objeto de JS em 48 bytes: tipo, slots das propriedades nomeadas (o
/// número usado vem da shape; o resto da caixa é folga), a caixa opcional
/// [`Ext`], a shape e o protótipo com três flags nos bits altos.
pub(crate) struct Object {
    pub(crate) kind: ObjKind,
    slots: Box<[Packed]>,
    ext: Option<Box<Ext>>,
    pub(crate) shape: u32,
    proto: u32,
}

impl Object {
    pub(crate) fn new(proto: Option<ObjRef>, kind: ObjKind) -> Object {
        Object {
            kind,
            slots: Box::default(),
            ext: None,
            shape: 0,
            proto: proto.map_or(0, |p| p.0 + 1),
        }
    }

    /// Com espaço reservado para `n` propriedades nomeadas.
    #[allow(dead_code)]
    pub(crate) fn with_slots(proto: Option<ObjRef>, kind: ObjKind, n: usize) -> Object {
        let mut o = Object::new(proto, kind);
        if n > 0 {
            o.slots = vec![Packed::UNDEFINED; n].into_boxed_slice();
        }
        o
    }

    /// Array com os elementos dados.
    pub(crate) fn with_elements(proto: Option<ObjRef>, kind: ObjKind, items: Vec<Value>) -> Object {
        let mut o = Object::new(proto, kind);
        if !items.is_empty() || items.capacity() > 0 {
            o.ext = Some(Box::new(Ext {
                elements: ElemVec::from_values(items),
                dict: None,
            }));
        }
        o
    }

    #[inline]
    pub(crate) fn proto(&self) -> Option<ObjRef> {
        match self.proto & PROTO_MASK {
            0 => None,
            p => Some(ObjRef(p - 1)),
        }
    }

    #[inline]
    #[allow(dead_code)]
    pub(crate) fn proto_bits(&self) -> u32 {
        self.proto & PROTO_MASK
    }

    /// Só por [`Heap::set_proto`], que esquece as subidas guardadas.
    fn set_proto(&mut self, p: Option<ObjRef>) {
        self.proto = (self.proto & !PROTO_MASK) | p.map_or(0, |p| p.0 + 1);
    }

    #[inline]
    pub(crate) fn extensible(&self) -> bool {
        self.proto & F_NOT_EXTENSIBLE == 0
    }

    pub(crate) fn set_extensible(&mut self, on: bool) {
        self.set_flag(F_NOT_EXTENSIBLE, !on);
    }

    /// Elementos congelados (`Object.freeze`).
    #[inline]
    pub(crate) fn elems_frozen(&self) -> bool {
        self.proto & F_FROZEN != 0
    }

    pub(crate) fn set_elems_frozen(&mut self, on: bool) {
        self.set_flag(F_FROZEN, on);
    }

    /// Elementos selados (`Object.seal`).
    #[inline]
    pub(crate) fn elems_sealed(&self) -> bool {
        self.proto & F_SEALED != 0
    }

    pub(crate) fn set_elems_sealed(&mut self, on: bool) {
        self.set_flag(F_SEALED, on);
    }

    fn set_flag(&mut self, f: u32, on: bool) {
        if on {
            self.proto |= f;
        } else {
            self.proto &= !f;
        }
    }

    /// Valor do slot `i` (`undefined` se além da caixa).
    #[inline]
    pub(crate) fn slot(&self, i: usize) -> Value {
        self.slots.get(i).map_or(Value::Undefined, |p| p.get())
    }

    #[inline]
    pub(crate) fn set_slot(&mut self, i: usize, v: Value) {
        if let Some(p) = self.slots.get_mut(i) {
            *p = Packed::new(v);
        }
    }

    /// Garante espaço para `n` slots.
    fn grow_slots(&mut self, n: usize) {
        let cap = self.slots.len();
        if cap >= n {
            return;
        }
        let new_cap =
            if cap == 0 { n.max(2) } else { (cap * 2).max(n) }.min(MAX_SHAPE_PROPS as usize);
        let new_cap = new_cap.max(n);
        let mut v = std::mem::take(&mut self.slots).into_vec();
        v.reserve_exact(new_cap - cap);
        v.resize(new_cap, Packed::UNDEFINED);
        self.slots = v.into_boxed_slice();
    }

    /// Deixa a caixa de slots com exatamente `n` (coleta).
    fn trim_slots(&mut self, n: usize) {
        if self.slots.len() > n {
            let mut v = std::mem::take(&mut self.slots).into_vec();
            v.truncate(n);
            self.slots = v.into_boxed_slice();
        }
    }

    #[inline]
    pub(crate) fn elements(&self) -> &ElemVec {
        match &self.ext {
            Some(e) => &e.elements,
            None => &NO_ELEMS,
        }
    }

    /// Elementos para escrita (cria a caixa [`Ext`] se preciso).
    #[inline]
    pub(crate) fn elements_mut(&mut self) -> &mut ElemVec {
        &mut self.ext.get_or_insert_with(Default::default).elements
    }

    #[inline]
    pub(crate) fn dict(&self) -> Option<&Dict> {
        self.ext.as_ref()?.dict.as_deref()
    }

    #[inline]
    pub(crate) fn dict_mut(&mut self) -> Option<&mut Dict> {
        self.ext.as_mut()?.dict.as_deref_mut()
    }

    #[inline]
    pub(crate) fn is_dict(&self) -> bool {
        self.shape == DICT_SHAPE
    }

    /// Bytes fora do `Object` (slots, elementos, dicionário).
    fn ext_bytes(&self) -> usize {
        let mut n = self.slots.len() * 8;
        if let Some(e) = &self.ext {
            n += std::mem::size_of::<Ext>() + e.elements.capacity() * 8;
            if let Some(d) = &e.dict {
                n += d.heap_bytes();
            }
        }
        n
    }

    /// Devolve a sobra de capacidade dos elementos (coleta).
    fn trim_ext(&mut self) {
        if let Some(e) = &mut self.ext {
            let v = &mut e.elements.0;
            let (n, cap) = (v.len(), v.capacity());
            if n == 0 && e.dict.is_none() {
                self.ext = None;
            } else if cap > n + n / 4 + 4 {
                v.shrink_to(n + n / 8);
            }
        }
    }

    #[inline]
    pub(crate) fn is_array(&self) -> bool {
        matches!(self.kind, ObjKind::Array)
    }

    #[inline]
    pub(crate) fn is_callable(&self) -> bool {
        match &self.kind {
            ObjKind::Function(_) | ObjKind::Native(_) | ObjKind::Bound(_) => true,
            ObjKind::Proxy(p) => p.callable,
            _ => false,
        }
    }

    fn approx_size(&self) -> usize {
        std::mem::size_of::<Option<Object>>() + self.ext_bytes() + self.kind_bytes()
    }

    /// Bytes das caixas do `kind` (closure, promise, mapa...).
    fn kind_bytes(&self) -> usize {
        match &self.kind {
            ObjKind::Function(c) => std::mem::size_of::<Closure>() + c.fields.heap_bytes(),
            ObjKind::Native(_) => std::mem::size_of::<Native>(),
            ObjKind::Bound(b) => std::mem::size_of::<Bound>() + b.args.capacity() * 16,
            ObjKind::ArrayIter(_) | ObjKind::StringIter(_) => std::mem::size_of::<ArrayIter>(),
            ObjKind::ForIn(f) => std::mem::size_of::<ForIn>() + f.keys.capacity() * 16,
            ObjKind::Accessor(_) => std::mem::size_of::<Accessor>(),
            ObjKind::Coroutine(c) => {
                std::mem::size_of::<Coroutine>()
                    + c.frame.as_ref().map_or(0, |f| {
                        std::mem::size_of::<SavedFrame>() + f.regs.capacity() * 16
                    })
            }
            ObjKind::Promise(p) => {
                std::mem::size_of::<PromiseData>()
                    + p.reactions.capacity() * std::mem::size_of::<Reaction>()
            }
            ObjKind::Map(m) | ObjKind::Set(m) => {
                std::mem::size_of::<MapData>() + m.entries.capacity() * 32 + m.index.capacity() * 32
            }
            ObjKind::WeakMap(m) | ObjKind::WeakSet(m) => m.capacity() * 32,
            ObjKind::FinReg(f) => f.cells.capacity() * std::mem::size_of::<FinCell>(),
            ObjKind::NativeIter(i) => std::mem::size_of::<NativeIter>() + i.extra.capacity() * 16,
            ObjKind::RegExp(_) => std::mem::size_of::<RegExpData>(),
            ObjKind::Proxy(_) => std::mem::size_of::<ProxyData>(),
            ObjKind::ArrayBuffer(b) => std::mem::size_of::<BufData>() + b.data.capacity(),
            ObjKind::TypedArray(_) | ObjKind::DataView(_) => std::mem::size_of::<TypedArrayData>(),
            _ => 0,
        }
    }
}

/// Onde mora uma propriedade própria.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum PropLoc {
    Slot(u32),
    Dict(u32),
    Elem(u32),
}

// --------------------------------------------------------------------- heap

pub(crate) struct Heap {
    pub(crate) objects: Arena<Object>,
    pub(crate) strings: Arena<StrCell>,
    pub(crate) symbols: Arena<SymbolData>,
    pub(crate) envs: Arena<Env>,
    pub(crate) bigints: Arena<BigInt>,
    shapes: Arena<Shape>,
    memo: Memo,
    /// Strings internadas por hash de conteúdo: uma entrada de 12 bytes por
    /// texto (sem `Vec` por balde). Colisões de hash, raras, vão para
    /// `intern_more`; ele só tem um hash se `intern` também tiver.
    intern: HashMap<u64, StrRef, FastBuild>,
    intern_more: HashMap<u64, Vec<StrRef>, FastBuild>,
    /// Bytes alocados desde a última coleta (estimativa).
    pub(crate) debt: usize,
    pub(crate) threshold: usize,
    /// Muda a cada coleta que libera algo: invalida os caches inline, que
    /// guardam índices de shapes e objetos.
    pub(crate) epoch: u32,
    /// Strings de um caractere ASCII (`s[i]`, `charAt`), fixas.
    pub(crate) ascii: [Option<StrRef>; 128],
    pub(crate) gc_count: u32,
    pub(crate) minor_count: u32,
    pub(crate) max_pause_us: u64,
    pub(crate) total_pause_us: u64,
    pub(crate) last_live_bytes: usize,
    // --- geração jovem (ver `collect_minor`)
    /// Células criadas desde a última coleta.
    young_objs: Vec<u32>,
    young_strs: Vec<u32>,
    young_envs: Vec<u32>,
    young_shapes: Vec<u32>,
    /// Objetos e ambientes velhos alterados desde a última coleta (barreira
    /// de escrita em `obj_mut`/`env_mut`): podem apontar para jovens.
    remembered: Vec<u32>,
    remembered_envs: Vec<u32>,
    /// Bytes vivos na geração velha (estimativa): a última coleta completa
    /// mais o que as menores promoveram desde então.
    old_bytes: usize,
    /// Acima disso a próxima coleta é completa.
    full_threshold: usize,
    minors_since_full: u32,
    /// Duração da marcação na última coleta (diagnóstico).
    pub(crate) last_mark_us: u64,
}

/// Orçamento da geração jovem: uma coleta menor a cada tantos bytes.
const MIN_THRESHOLD: usize = 4 << 20;
/// Menor limite da geração velha para disparar uma coleta completa.
const MIN_FULL_THRESHOLD: usize = 16 << 20;
/// Orçamento da geração jovem para um heap velho de "old" bytes: maior
/// com o heap (menos coletas menores, menos promoção prematura), sem
/// passar de 16 MB.
fn young_budget(old: usize) -> usize {
    (old / 4).clamp(MIN_THRESHOLD, 16 << 20)
}

/// Uma coleta completa a cada tantas menores, mesmo sem a velha crescer
/// (a estimativa de "old_bytes" não vê objetos velhos que crescem).
const MAX_MINORS: u32 = 32;

impl Heap {
    pub(crate) fn new() -> Heap {
        let mut h = Heap {
            objects: Arena::default(),
            strings: Arena::default(),
            symbols: Arena::default(),
            envs: Arena::default(),
            bigints: Arena::default(),
            shapes: Arena::default(),
            memo: Memo::default(),
            intern: HashMap::default(),
            intern_more: HashMap::default(),
            debt: 0,
            threshold: MIN_THRESHOLD,
            epoch: 1,
            ascii: [None; 128],
            gc_count: 0,
            minor_count: 0,
            max_pause_us: 0,
            total_pause_us: 0,
            last_live_bytes: 0,
            young_objs: Vec::new(),
            young_strs: Vec::new(),
            young_envs: Vec::new(),
            young_shapes: Vec::new(),
            remembered: Vec::new(),
            remembered_envs: Vec::new(),
            old_bytes: 0,
            full_threshold: MIN_FULL_THRESHOLD,
            minors_since_full: 0,
            last_mark_us: 0,
        };
        h.shapes.alloc(Shape {
            parent: u32::MAX,
            key: Key::Index(0),
            attrs: 0,
            len: 0,
            hint: Default::default(),
            transitions: Vec::new(),
        });
        h
    }

    pub(crate) fn set_no_reuse(&mut self, on: bool) {
        self.objects.no_reuse = on;
        self.strings.no_reuse = on;
        self.symbols.no_reuse = on;
        self.envs.no_reuse = on;
        self.bigints.no_reuse = on;
        self.shapes.no_reuse = on;
    }

    // ------------------------------------------------------------ alocação

    pub(crate) fn alloc_object(&mut self, o: Object) -> ObjRef {
        self.debt += std::mem::size_of::<Object>() + o.ext_bytes() + o.kind_bytes();
        let i = self.objects.alloc(o);
        assert!(
            i as usize <= MAX_OBJECTS,
            "rush-js: limite de objetos do heap"
        );
        self.young_objs.push(i);
        ObjRef(i)
    }

    /// Ambiente com `n` slots, todos `undefined`.
    pub(crate) fn alloc_env(&mut self, parent: Option<EnvRef>, n: usize) -> EnvRef {
        self.debt += 32 + n * 8;
        let i = self.envs.alloc(Env {
            slots: vec![Packed::UNDEFINED; n].into_boxed_slice(),
            parent: parent.map_or(0, |p| p.0 + 1),
            old_clean: false,
        });
        self.young_envs.push(i);
        EnvRef(i)
    }

    /// Cópia de um ambiente (variáveis por iteração do `for (let ...)`).
    pub(crate) fn copy_env(&mut self, e: EnvRef) -> EnvRef {
        let env = self.envs.get(e.0);
        let (parent, slots) = (env.parent, env.slots.clone());
        self.debt += 32 + slots.len() * 8;
        let i = self.envs.alloc(Env {
            slots,
            parent,
            old_clean: false,
        });
        self.young_envs.push(i);
        EnvRef(i)
    }

    pub(crate) fn alloc_string(&mut self, s: JsString) -> StrRef {
        self.debt += 40 + s.byte_size();
        let i = self.strings.alloc(StrCell::flat(s));
        self.young_strs.push(i);
        StrRef(i)
    }

    /// `a + b`: cópia se o resultado for curto, corda se for longo.
    pub(crate) fn concat(&mut self, a: StrRef, b: StrRef) -> StrRef {
        let len = self.str_len(a) + self.str_len(b);
        if len < ROPE_MIN || len > u32::MAX as usize {
            let s = self.str(a).concat(self.str(b));
            return self.alloc_string(s);
        }
        let latin1 = self.str_latin1(a) && self.str_latin1(b);
        self.debt += 56;
        let i = self.strings.alloc(StrCell {
            s: OnceCell::new(),
            rope: Some(Box::new(Rope {
                left: a,
                right: b,
                len: len as u32,
                latin1,
            })),
            interned: false,
            pinned: false,
        });
        self.young_strs.push(i);
        StrRef(i)
    }

    /// Comprimento sem achatar cordas.
    pub(crate) fn str_len(&self, s: StrRef) -> usize {
        let c = self.strings.get(s.0);
        match (c.s.get(), &c.rope) {
            (Some(t), _) => t.len(),
            (None, Some(r)) => r.len as usize,
            (None, None) => 0,
        }
    }

    fn str_latin1(&self, s: StrRef) -> bool {
        let c = self.strings.get(s.0);
        match (c.s.get(), &c.rope) {
            (Some(t), _) => matches!(t, JsString::Latin1(_)),
            (None, Some(r)) => r.latin1,
            (None, None) => true,
        }
    }

    /// Monta o texto de uma corda: percorre as folhas da esquerda para a
    /// direita (sem recursão e sem achatar as cordas do meio).
    fn flatten(&self, root: &Rope) -> JsString {
        let mut stack = vec![root.right, root.left];
        if root.latin1 {
            let mut out: Vec<u8> = Vec::with_capacity(root.len as usize);
            while let Some(s) = stack.pop() {
                let c = self.strings.get(s.0);
                match (c.s.get(), &c.rope) {
                    (Some(JsString::Latin1(b)), _) => out.extend_from_slice(b),
                    (Some(t), _) => out.extend(t.units().map(|u| u as u8)),
                    (None, Some(r)) => {
                        stack.push(r.right);
                        stack.push(r.left);
                    }
                    (None, None) => {}
                }
            }
            JsString::from_latin1(out)
        } else {
            let mut out: Vec<u16> = Vec::with_capacity(root.len as usize);
            while let Some(s) = stack.pop() {
                let c = self.strings.get(s.0);
                match (c.s.get(), &c.rope) {
                    (Some(t), _) => out.extend(t.units()),
                    (None, Some(r)) => {
                        stack.push(r.right);
                        stack.push(r.left);
                    }
                    (None, None) => {}
                }
            }
            JsString::Utf16(out.into_boxed_slice())
        }
    }

    pub(crate) fn alloc_bigint(&mut self, b: BigInt) -> BigRef {
        self.debt += 32 + b.byte_size();
        BigRef(self.bigints.alloc(b))
    }

    #[inline]
    pub(crate) fn big(&self, b: BigRef) -> &BigInt {
        self.bigints.get(b.0)
    }

    pub(crate) fn alloc_symbol(&mut self, desc: Option<StrRef>, private: bool) -> SymRef {
        self.debt += 24;
        SymRef(self.symbols.alloc(SymbolData { desc, private }))
    }

    #[inline]
    pub(crate) fn obj(&self, o: ObjRef) -> &Object {
        self.objects.get(o.0)
    }

    /// Acesso para escrita, com a barreira da coleta geracional: um objeto
    /// velho alterado entra no conjunto lembrado (pode passar a apontar para
    /// um jovem, e a coleta menor não percorre os velhos).
    #[inline]
    pub(crate) fn obj_mut(&mut self, o: ObjRef) -> &mut Object {
        let ob = self.objects.get_mut(o.0);
        if ob.proto & F_OLD_CLEAN != 0 {
            ob.proto &= !F_OLD_CLEAN;
            self.remembered.push(o.0);
        }
        ob
    }

    /// Texto de uma string (uma corda é achatada aqui, uma vez).
    #[inline]
    pub(crate) fn str(&self, s: StrRef) -> &JsString {
        let c = self.strings.get(s.0);
        match &c.rope {
            None => c.text(),
            Some(r) => c.s.get_or_init(|| self.flatten(r)),
        }
    }

    #[inline]
    pub(crate) fn env(&self, e: EnvRef) -> &Env {
        self.envs.get(e.0)
    }

    /// Acesso para escrita, com a mesma barreira de [`Heap::obj_mut`].
    #[inline]
    pub(crate) fn env_mut(&mut self, e: EnvRef) -> &mut Env {
        let env = self.envs.get_mut(e.0);
        if env.old_clean {
            env.old_clean = false;
            self.remembered_envs.push(e.0);
        }
        env
    }

    pub(crate) fn symbol(&self, s: SymRef) -> &SymbolData {
        self.symbols.get(s.0)
    }

    // ------------------------------------------------------------ internação

    /// Versão internada já existente de uma string (sem criar).
    pub(crate) fn find_interned(&self, s: StrRef) -> Option<StrRef> {
        let c = self.strings.get(s.0);
        if c.interned {
            return Some(s);
        }
        let js = self.str(s);
        self.intern_lookup(js.content_hash(), js)
    }

    fn intern_lookup(&self, h: u64, s: &JsString) -> Option<StrRef> {
        let r = *self.intern.get(&h)?;
        if self.strings.get(r.0).text().content_eq(s) {
            return Some(r);
        }
        self.intern_more
            .get(&h)?
            .iter()
            .copied()
            .find(|r| self.strings.get(r.0).text().content_eq(s))
    }

    fn intern_insert(&mut self, h: u64, r: StrRef) {
        use std::collections::hash_map::Entry;
        match self.intern.entry(h) {
            Entry::Vacant(v) => {
                v.insert(r);
            }
            Entry::Occupied(_) => self.intern_more.entry(h).or_default().push(r),
        }
    }

    /// Interna um texto (cria se não existir).
    pub(crate) fn intern_js(&mut self, s: JsString) -> StrRef {
        let h = s.content_hash();
        if let Some(r) = self.intern_lookup(h, &s) {
            return r;
        }
        let r = self.alloc_string(s);
        let c = self.strings.get_mut(r.0);
        c.interned = true;
        self.intern_insert(h, r);
        r
    }

    pub(crate) fn intern_str(&mut self, s: &str) -> StrRef {
        self.intern_js(JsString::from_str(s))
    }

    /// Versão fixa (nunca coletada): para nomes do código compilado.
    pub(crate) fn intern_pinned(&mut self, s: &str) -> StrRef {
        let r = self.intern_str(s);
        self.strings.get_mut(r.0).pinned = true;
        r
    }

    pub(crate) fn intern_units_pinned(&mut self, u: &[u16]) -> StrRef {
        let r = self.intern_js(JsString::from_units(u.to_vec()));
        self.strings.get_mut(r.0).pinned = true;
        r
    }

    pub(crate) fn intern_js_pinned(&mut self, s: JsString) -> StrRef {
        let r = self.intern_js(s);
        self.strings.get_mut(r.0).pinned = true;
        r
    }

    /// Versão internada de uma string existente.
    pub(crate) fn intern_ref(&mut self, s: StrRef) -> StrRef {
        let c = self.strings.get(s.0);
        if c.interned {
            return s;
        }
        let js = self.str(s);
        let h = js.content_hash();
        if let Some(r) = self.intern_lookup(h, js) {
            return r;
        }
        let c = self.strings.get_mut(s.0);
        c.interned = true;
        self.intern_insert(h, s);
        s
    }

    /// Chave de propriedade para uma string (índice canônico vira `Index`).
    pub(crate) fn key_from_str(&mut self, s: StrRef) -> Key {
        if let Some(k) = self.plain_key(s) {
            return k;
        }
        let js = self.str(s);
        if let Some(i) = crate::value::canonical_index(js.units(), js.len()) {
            return Key::Index(i);
        }
        Key::Str(self.intern_ref(s))
    }

    /// Chave de um texto novo, sem criar uma string se ele já é conhecido.
    pub(crate) fn key_from_js(&mut self, js: JsString) -> Key {
        if let Some(i) = crate::value::canonical_index(js.units(), js.len()) {
            return Key::Index(i);
        }
        Key::Str(self.intern_js(js))
    }

    pub(crate) fn key_from_rust(&mut self, s: &str) -> Key {
        if let Some(i) = crate::value::canonical_index(s.encode_utf16(), s.len()) {
            return Key::Index(i);
        }
        Key::Str(self.intern_str(s))
    }

    pub(crate) fn strings_equal(&self, a: StrRef, b: StrRef) -> bool {
        if a == b {
            return true;
        }
        let (ca, cb) = (self.strings.get(a.0), self.strings.get(b.0));
        if ca.interned && cb.interned {
            return false;
        }
        if self.str_len(a) != self.str_len(b) {
            return false;
        }
        self.str(a).content_eq(self.str(b))
    }

    // --------------------------------------------------------------- shapes

    fn shape_lookup(&self, shape: u32, key: Key) -> Option<(u32, u8)> {
        let last = self.shapes.get(shape);
        if last.key == key {
            return Some((last.len - 1, last.attrs));
        }
        if last.len <= SHORT_SHAPE {
            return self.shape_walk(last.parent, key);
        }
        let (kind, k) = key.split();
        let at = &self.memo.shapes[memo_slot(shape, k, kind, self.memo.shapes.len())];
        let hit = at.get();
        if hit.shape == shape && hit.key == k && hit.kind == kind {
            return (hit.slot != NO_SLOT).then_some((hit.slot as u32, hit.attrs));
        }
        let r = self.shape_walk(last.parent, key);
        at.set(ShapeHit {
            shape,
            key: k,
            kind,
            attrs: r.map_or(0, |r| r.1),
            slot: r.map_or(NO_SLOT, |r| r.0 as u16),
        });
        r
    }

    fn shape_walk(&self, shape: u32, key: Key) -> Option<(u32, u8)> {
        let mut s = shape;
        while s != 0 {
            let sh = self.shapes.get(s);
            if sh.key == key {
                return Some((sh.len - 1, sh.attrs));
            }
            s = sh.parent;
        }
        None
    }

    fn shape_add(&mut self, shape: u32, key: Key, attrs: u8) -> u32 {
        // A shape vazia chega a ter milhares de filhas: uma por primeira
        // propriedade.
        let (kind, k) = key.split();
        let at = memo_slot(shape, k, kind, self.memo.adds.len());
        let many = self.shapes.get(shape).transitions.len() > SHORT_SHAPE as usize;
        if many {
            let hit = self.memo.adds[at];
            if (hit.shape, hit.key, hit.kind, hit.attrs) == (shape, k, kind, attrs) && hit.to != 0 {
                return hit.to;
            }
        }
        let known = self.shape_child(shape, key, attrs);
        let to = known.unwrap_or_else(|| self.shape_new(shape, key, attrs));
        if many {
            self.memo.adds[at] = AddHit {
                shape,
                key: k,
                to,
                kind,
                attrs,
            };
        }
        to
    }

    fn shape_new(&mut self, shape: u32, key: Key, attrs: u8) -> u32 {
        let len = self.shapes.get(shape).len + 1;
        let t = self.shapes.alloc(Shape {
            parent: shape,
            key,
            attrs,
            len,
            hint: Default::default(),
            transitions: Vec::new(),
        });
        let tr = &mut self.shapes.get_mut(shape).transitions;
        // A maioria das shapes tem um único filho: sem isto o `Vec` já
        // nasceria com 4 posições (64 bytes).
        if tr.capacity() == 0 {
            tr.reserve_exact(1);
        }
        tr.push((key, attrs, t));
        self.debt += 48;
        self.young_shapes.push(t);
        t
    }

    /// `true` se nenhuma propriedade nomeada do objeto é enumerável.
    pub(crate) fn hides_all_props(&self, o: ObjRef) -> bool {
        let ob = self.obj(o);
        if ob.shape == DICT_SHAPE {
            let Some(d) = ob.dict() else { return true };
            return d
                .entries
                .iter()
                .all(|e| !e.live() || e.attrs() & ENUMERABLE == 0);
        }
        let mut s = ob.shape;
        while s != 0 {
            let sh = self.shapes.get(s);
            if sh.attrs & ENUMERABLE != 0 {
                return false;
            }
            s = sh.parent;
        }
        true
    }

    /// Chaves e atributos de uma shape, em ordem de inserção.
    fn shape_props(&self, shape: u32) -> Vec<(Key, u8)> {
        let mut v = Vec::with_capacity(self.shapes.get(shape).len as usize);
        let mut s = shape;
        while s != 0 {
            let sh = self.shapes.get(s);
            v.push((sh.key, sh.attrs));
            s = sh.parent;
        }
        v.reverse();
        v
    }

    // ---------------------------------------------- propriedades (sem VM)

    /// Procura propriedade própria (sem getters, sem protótipo, sem
    /// propriedades virtuais como `length` de array).
    pub(crate) fn find_own(&self, o: ObjRef, key: Key) -> Option<(PropLoc, u8)> {
        let ob = self.obj(o);
        if let Key::Index(i) = key {
            if ob.elements().has(i as usize) {
                let attrs = if ob.elems_frozen() {
                    ENUMERABLE
                } else if ob.elems_sealed() {
                    WRITABLE | ENUMERABLE
                } else {
                    DEFAULT_ATTRS
                };
                return Some((PropLoc::Elem(i), attrs));
            }
        }
        if ob.shape == DICT_SHAPE {
            let d = ob.dict()?;
            let i = d.find(key)?;
            return Some((PropLoc::Dict(i), d.entries[i as usize].attrs()));
        }
        if ob.shape == 0 {
            return None;
        }
        self.shape_lookup(ob.shape, key)
            .map(|(slot, a)| (PropLoc::Slot(slot), a))
    }

    /// Procura `key` de `p` para cima. As respostas ficam guardadas até um
    /// dos objetos percorridos mudar de forma ou de protótipo: numa
    /// hierarquia de classes, a mesma subida se repete a cada chamada de
    /// método. `length` é virtual em alguns objetos, e índices também.
    pub(crate) fn find_in_chain(&mut self, p: ObjRef, key: Key, length: Key) -> Chain {
        if let Some(c) = self.peek_chain(p, key) {
            return c;
        }
        if matches!(key, Key::Index(_)) || key == length {
            return Chain::Unknown;
        }
        let mut cur = p;
        let found = loop {
            let ob = self.obj(cur);
            if ob.kind.answers_alone() {
                return Chain::Unknown;
            }
            if let Some((loc, attrs)) = self.find_own(cur, key) {
                break Chain::Found(cur, loc, attrs);
            }
            match ob.proto() {
                Some(n) => cur = n,
                None => break Chain::Absent,
            }
        };
        let last = cur;
        let mut cur = Some(p);
        while let Some(c) = cur {
            let ob = self.objects.get_mut(c.0);
            ob.proto |= F_IN_CHAIN;
            cur = ob.proto().filter(|_| c != last);
        }
        let (kind, k) = key.split();
        let at = memo_slot(p.0, k, kind, self.memo.chains.len());
        self.memo.chains[at] = ChainHit {
            gen: self.memo.gen,
            proto: p.0,
            key: k,
            kind,
            found,
        };
        found
    }

    /// A resposta guardada de [`Heap::find_in_chain`].
    #[inline]
    pub(crate) fn peek_chain(&self, p: ObjRef, key: Key) -> Option<Chain> {
        let (kind, k) = key.split();
        let hit = &self.memo.chains[memo_slot(p.0, k, kind, self.memo.chains.len())];
        let same = hit.gen == self.memo.gen && hit.proto == p.0 && hit.key == k;
        (same && hit.kind == kind).then_some(hit.found)
    }

    /// A forma de `o` vai mudar: esquece as subidas que passaram por ele.
    #[inline]
    fn chain_changed(&mut self, o: ObjRef) {
        let ob = self.objects.get_mut(o.0);
        if ob.proto & F_IN_CHAIN != 0 {
            ob.proto &= !F_IN_CHAIN;
            self.memo.gen += 1;
        }
    }

    pub(crate) fn set_proto(&mut self, o: ObjRef, p: Option<ObjRef>) {
        self.chain_changed(o);
        self.obj_mut(o).set_proto(p);
    }

    #[inline]
    pub(crate) fn read_loc(&self, o: ObjRef, loc: PropLoc) -> Value {
        let ob = self.obj(o);
        match loc {
            PropLoc::Slot(i) => ob.slot(i as usize),
            PropLoc::Dict(i) => ob
                .dict()
                .map_or(Value::Undefined, |d| d.entries[i as usize].value()),
            PropLoc::Elem(i) => ob.elements().at(i as usize),
        }
    }

    #[inline]
    pub(crate) fn write_loc(&mut self, o: ObjRef, loc: PropLoc, v: Value) {
        let ob = self.obj_mut(o);
        match loc {
            PropLoc::Slot(i) => ob.set_slot(i as usize, v),
            PropLoc::Dict(i) => {
                if let Some(d) = ob.dict_mut() {
                    d.entries[i as usize].set_value(v);
                }
            }
            PropLoc::Elem(i) => ob.elements_mut().set(i as usize, v),
        }
    }

    /// Acrescenta propriedade nova (a chave não pode existir).
    pub(crate) fn add_prop(&mut self, o: ObjRef, key: Key, v: Value, attrs: u8) {
        if let Key::Index(i) = key {
            if attrs == DEFAULT_ATTRS && self.try_store_element(o, i, v) {
                return;
            }
            // Elemento com atributos especiais: guarda como propriedade, mas
            // mantém o comprimento do array.
            let ob = self.obj_mut(o);
            if ob.is_array() && ob.elements().len() <= i as usize {
                ob.elements_mut().resize(i as usize + 1, Value::Empty);
            }
        }
        self.chain_changed(o);
        let shape = self.obj(o).shape;
        if shape != DICT_SHAPE && self.shapes.get(shape).len >= MAX_SHAPE_PROPS {
            self.make_dict(o);
        }
        let shape = self.obj(o).shape;
        if shape == DICT_SHAPE {
            let ob = self.obj_mut(o);
            if let Some(d) = ob.dict_mut() {
                d.insert(key, v, attrs);
            }
            self.debt += 24;
            return;
        }
        let ns = self.shape_add(shape, key, attrs);
        let n = self.shapes.get(ns).len as usize;
        self.fit_slots(o, ns, n);
        let ob = self.obj_mut(o);
        ob.shape = ns;
        ob.set_slot(n - 1, v);
        self.debt += 8;
    }

    /// Transição de shape já conhecida (cache de escrita de propriedade
    /// nova): o objeto está em `from` e passa a `to`, com o valor no slot
    /// novo. Quem chama garante que `from` é a shape atual do objeto.
    #[inline]
    pub(crate) fn add_prop_transition(&mut self, o: ObjRef, to: u32, v: Value) {
        self.chain_changed(o);
        let n = self.shapes.get(to).len as usize;
        self.fit_slots(o, to, n);
        let ob = self.obj_mut(o);
        ob.shape = to;
        ob.set_slot(n - 1, v);
        self.debt += 8;
    }

    /// Espaço para `n` propriedades num objeto que vai para a shape `to`. A
    /// primeira caixa já vem do tamanho que os parecidos com ele acabaram
    /// tendo: crescer é alocar, copiar e soltar a antiga.
    #[inline]
    fn fit_slots(&mut self, o: ObjRef, to: u32, n: usize) {
        let cap = self.obj(o).slots.len();
        if cap >= n {
            return;
        }
        let want = if cap == 0 && n == 1 {
            (self.shapes.get(to).hint.get() as usize).max(2)
        } else {
            self.raise_hint(to, n);
            n
        };
        self.obj_mut(o).grow_slots(want);
    }

    /// Um objeto não coube na primeira caixa: a próxima nasce maior.
    fn raise_hint(&self, to: u32, n: usize) {
        let mut s = self.shapes.get(to);
        while s.len > 1 {
            s = self.shapes.get(s.parent);
        }
        let n = n.min(MAX_SLOT_HINT) as u8;
        if s.hint.get() < n {
            s.hint.set(n);
        }
    }

    /// Transição que a escrita de `key` fez ao criar a propriedade.
    pub(crate) fn added_by_set(&self, from: u32, key: Key, to: u32) -> bool {
        from != to
            && from != DICT_SHAPE
            && to != DICT_SHAPE
            && !matches!(key, Key::Index(_))
            && self.shape_child(from, key, DEFAULT_ATTRS) == Some(to)
    }

    /// Chave de uma string já internada que não pode ser índice.
    #[inline]
    pub(crate) fn plain_key(&self, s: StrRef) -> Option<Key> {
        let c = self.strings.get(s.0);
        let js = self.str(s);
        let index = js.is_empty() || (js.len() <= 10 && (48..58).contains(&js.at(0)));
        (c.interned && !index).then_some(Key::Str(s))
    }

    /// Shape filha (`from` + chave com atributos), se já existir.
    fn shape_child(&self, from: u32, key: Key, attrs: u8) -> Option<u32> {
        if from == DICT_SHAPE {
            return None;
        }
        self.shapes
            .get(from)
            .transitions
            .iter()
            .find(|(k, a, _)| *k == key && *a == attrs)
            .map(|t| t.2)
    }

    /// Número de propriedades de uma shape.
    #[allow(dead_code)]
    pub(crate) fn shape_len(&self, s: u32) -> u32 {
        if s == DICT_SHAPE {
            return 0;
        }
        self.shapes.get(s).len
    }

    /// Guarda no vetor denso se couber; `false` se deve ir para propriedade.
    fn try_store_element(&mut self, o: ObjRef, i: u32, v: Value) -> bool {
        let ob = self.obj_mut(o);
        let i = i as usize;
        let len = ob.elements().len();
        if i < len {
            ob.elements_mut().set(i, v);
            return true;
        }
        let limit = if ob.is_array() {
            MAX_ARRAY_DENSE
        } else {
            len + MAX_DENSE_GAP
        };
        if i < limit {
            let el = ob.elements_mut();
            el.resize(i, Value::Empty);
            el.push(v);
            return true;
        }
        false
    }

    /// Passa o objeto para modo dicionário (antes de apagar ou mudar
    /// atributos).
    pub(crate) fn make_dict(&mut self, o: ObjRef) {
        let shape = self.obj(o).shape;
        if shape == DICT_SHAPE {
            return;
        }
        self.chain_changed(o);
        let props = self.shape_props(shape);
        let ob = self.obj_mut(o);
        let slots = std::mem::take(&mut ob.slots);
        let mut d = Dict::default();
        d.entries.reserve_exact(props.len());
        for ((k, a), v) in props.into_iter().zip(slots.iter()) {
            d.insert(k, v.get(), a);
        }
        ob.ext.get_or_insert_with(Default::default).dict = Some(Box::new(d));
        ob.shape = DICT_SHAPE;
    }

    /// Muda os atributos de uma propriedade própria existente.
    pub(crate) fn set_attrs(&mut self, o: ObjRef, key: Key, attrs: u8) {
        if let Some((PropLoc::Elem(i), a)) = self.find_own(o, key) {
            if a == attrs {
                return;
            }
            let v = self.obj(o).elements().at(i as usize);
            self.obj_mut(o).elements_mut().set(i as usize, Value::Empty);
            self.add_prop(o, key, v, attrs);
            return;
        }
        self.chain_changed(o);
        self.make_dict(o);
        if let Some(d) = self.obj_mut(o).dict_mut() {
            if let Some(i) = d.find(key) {
                d.entries[i as usize].set_attrs(attrs);
            }
        }
    }

    /// Apaga propriedade própria (sem checar `configurable`).
    pub(crate) fn remove_prop(&mut self, o: ObjRef, key: Key) -> bool {
        match self.find_own(o, key) {
            None => false,
            Some((PropLoc::Elem(i), _)) => {
                let ob = self.obj_mut(o);
                let is_array = ob.is_array();
                let el = ob.elements_mut();
                el.set(i as usize, Value::Empty);
                if !is_array && i as usize + 1 == el.len() {
                    while el.last().is_some_and(|v| v.is_empty()) {
                        el.pop();
                    }
                }
                true
            }
            Some(_) => {
                self.chain_changed(o);
                self.make_dict(o);
                self.obj_mut(o).dict_mut().is_some_and(|d| d.remove(key))
            }
        }
    }
    /// Chaves próprias em ordem do ECMAScript: índices crescentes, depois
    /// strings e símbolos em ordem de inserção. Inclui não enumeráveis;
    /// devolve também os atributos.
    pub(crate) fn own_keys(&self, o: ObjRef) -> Vec<(Key, u8)> {
        let ob = self.obj(o);
        let mut out = Vec::new();
        let elem_attrs = if ob.elems_frozen() {
            ENUMERABLE
        } else if ob.elems_sealed() {
            WRITABLE | ENUMERABLE
        } else {
            DEFAULT_ATTRS
        };
        for (i, v) in ob.elements().raw().iter().enumerate() {
            if !v.is_empty() {
                out.push((Key::Index(i as u32), elem_attrs));
            }
        }
        let props: Vec<(Key, u8)> = if let Some(d) = ob.dict() {
            d.entries
                .iter()
                .filter(|e| e.live())
                .map(|e| (e.key(), e.attrs()))
                .collect()
        } else {
            self.shape_props(ob.shape)
        };
        let mut extra_idx: Vec<(Key, u8)> = props
            .iter()
            .copied()
            .filter(|(k, _)| matches!(k, Key::Index(_)))
            .collect();
        if !extra_idx.is_empty() {
            out.append(&mut extra_idx);
            out[..].sort_by_key(|(k, _)| match k {
                Key::Index(i) => *i,
                _ => 0,
            });
        }
        out.extend(
            props
                .iter()
                .copied()
                .filter(|(k, _)| matches!(k, Key::Str(_))),
        );
        out.extend(props.iter().copied().filter(|(k, _)| k.is_symbol()));
        out
    }

    // ------------------------------------------------------------- coleta

    /// A próxima coleta automática deve ser completa?
    pub(crate) fn wants_full(&self) -> bool {
        self.old_bytes > self.full_threshold || self.minors_since_full >= MAX_MINORS
    }

    /// Coleta: marca a partir das raízes e varre. `roots` são valores;
    /// `env_roots`, ambientes de frames e handlers. Devolve os
    /// `FinalizationRegistry` com células recém-mortas.
    ///
    /// Geracional com bits de marca persistentes: depois de uma coleta, o
    /// que sobreviveu fica marcado ("velho"). A coleta menor (`full =
    /// false`) não limpa as marcas: parte das raízes, dos velhos alterados
    /// desde então (o conjunto lembrado, mantido pela barreira de
    /// `obj_mut`/`env_mut`) e das shapes novas, para na primeira célula já
    /// marcada e só varre as listas de células jovens. Não libera shapes,
    /// símbolos nem BigInts (ficam para a completa), então não invalida os
    /// caches inline.
    pub(crate) fn collect(
        &mut self,
        roots: &[Value],
        env_roots: &[EnvRef],
        full: bool,
        lazy: bool,
    ) -> Vec<ObjRef> {
        let t0 = std::time::Instant::now();
        // Os números das células mortas (textos, shapes, objetos) são reusados.
        self.memo.clear();
        self.objects.finish_pending();
        self.envs.finish_pending();
        if full {
            self.objects.clear_marks();
            self.strings.clear_marks();
            self.symbols.clear_marks();
            self.envs.clear_marks();
            self.bigints.clear_marks();
            self.shapes.clear_marks();
        } else {
            self.objects.grow_marks();
            self.strings.grow_marks();
            self.symbols.grow_marks();
            self.envs.grow_marks();
            self.bigints.grow_marks();
            self.shapes.grow_marks();
        }
        // Objetos com referências fracas, para o tratamento pós-marcação.
        let mut weak_objs: Vec<u32> = Vec::new();
        {
            let oi = &self.objects.items;
            let si = &self.strings.items;
            let yi = &self.symbols.items;
            let ei = &self.envs.items;
            let hi = &self.shapes.items;
            let mut m = Marker {
                om: &mut self.objects.marks,
                sm: &mut self.strings.marks,
                ym: &mut self.symbols.marks,
                em: &mut self.envs.marks,
                bm: &mut self.bigints.marks,
                hm: &mut self.shapes.marks,
                go: Vec::new(),
                ge: Vec::new(),
                gy: Vec::new(),
                gh: Vec::new(),
                gs: Vec::new(),
            };
            if full {
                for (i, c) in si.iter().enumerate() {
                    if let Some(c) = c {
                        if c.pinned {
                            set_bit(m.sm, i as u32);
                        }
                    }
                }
            } else {
                for &i in &self.young_strs {
                    if si[i as usize].as_ref().is_some_and(|c| c.pinned) {
                        set_bit(m.sm, i);
                    }
                }
                // Shapes novas ficam (só a completa libera shapes): as
                // chaves delas precisam continuar vivas.
                for &s in &self.young_shapes {
                    m.shape(s);
                }
                // Velhos alterados: já marcados, percorridos de novo.
                m.go.extend_from_slice(&self.remembered);
                m.ge.extend_from_slice(&self.remembered_envs);
            }
            m.shape(0);
            for &v in roots {
                m.value(v);
            }
            for &e in env_roots {
                m.env(e);
            }
            loop {
                m.drain(oi, ei, si, yi, hi, &mut weak_objs);
                // Efêmerons: valores de WeakMap cuja chave está viva.
                let mut progress = false;
                for &w in &weak_objs {
                    if let Some(Some(ob)) = oi.get(w as usize) {
                        if let ObjKind::WeakMap(map) = &ob.kind {
                            for (k, v) in map.iter() {
                                if m.weak_alive(*k) && !m.is_marked_value(*v) {
                                    m.value(*v);
                                    progress = true;
                                }
                            }
                        }
                    }
                }
                if !progress {
                    break;
                }
            }
        }
        self.last_mark_us = t0.elapsed().as_micros() as u64;
        // Referências fracas: limpa o que morreu.
        let mut cleanups = Vec::new();
        for &w in &weak_objs {
            let om = &self.objects.marks;
            let ym = &self.symbols.marks;
            let alive = |k: WeakKey| match k {
                WeakKey::Obj(o) => is_set(om, o.0),
                WeakKey::Sym(s) => is_set(ym, s.0),
            };
            let Some(Some(ob)) = self.objects.items.get_mut(w as usize) else {
                continue;
            };
            match &mut ob.kind {
                ObjKind::WeakMap(map) | ObjKind::WeakSet(map) => {
                    map.retain(|k, _| alive(*k));
                }
                ObjKind::WeakRef(v) => {
                    if v.is_some_and(|k| !alive(k)) {
                        *v = None;
                    }
                }
                ObjKind::FinReg(f) => {
                    let mut died = false;
                    for c in f.cells.iter_mut() {
                        if c.target.is_some_and(|t| !alive(t)) {
                            c.target = None;
                            died = true;
                        }
                        if c.token.is_some_and(|t| !alive(t)) {
                            c.token = None;
                        }
                    }
                    if died {
                        cleanups.push(ObjRef(w));
                    }
                }
                _ => {}
            }
        }
        if !full {
            self.finish_minor(lazy);
            return cleanups;
        }
        // Recontagem de iteradores de Map/Set vivos (permite compactar).
        let mut iter_counts: HashMap<u32, u32, FastBuild> = HashMap::default();
        for (i, o) in self.objects.items.iter().enumerate() {
            if let Some(o) = o {
                if !is_set(&self.objects.marks, i as u32) {
                    continue;
                }
                if let ObjKind::NativeIter(it) = &o.kind {
                    if let (false, Value::Object(t)) = (it.done, it.target) {
                        *iter_counts.entry(t.0).or_default() += 1;
                    }
                }
            }
        }
        for (i, o) in self.objects.items.iter_mut().enumerate() {
            if let Some(o) = o {
                if let ObjKind::Map(m) | ObjKind::Set(m) = &mut o.kind {
                    m.iterating = iter_counts.get(&(i as u32)).copied().unwrap_or(0);
                    m.compact_if_needed();
                }
            }
        }
        // Varredura.
        let mut live_bytes = 0usize;
        let shapes = &self.shapes;
        for (i, o) in self.objects.items.iter_mut().enumerate() {
            if let Some(o) = o {
                if is_set(&self.objects.marks, i as u32) {
                    // Sobreviventes ficam com o tamanho exato: os slots
                    // crescem dobrando (um objeto de 22 campos teria 32).
                    let used = if o.shape == DICT_SHAPE {
                        0
                    } else {
                        shapes.get(o.shape).len as usize
                    };
                    o.trim_slots(used);
                    o.trim_ext();
                    o.proto |= F_OLD_CLEAN;
                    live_bytes += o.approx_size();
                }
            }
        }
        let freed_o = self.objects.sweep(|_, _| {}, lazy);
        let freed_e = self.envs.sweep(|_, _| {}, lazy);
        self.bigints.sweep(|_, _| {}, false);
        let intern = &mut self.intern;
        let more = &mut self.intern_more;
        self.strings
            .sweep(|i, c| unintern(intern, more, i, c), false);
        if intern.capacity() > 1024 && intern.capacity() / 2 > intern.len() {
            intern.shrink_to_fit();
        }
        self.symbols.sweep(|_, _| {}, false);
        // Shapes mortas saem da lista de transições do pai.
        let mut dead = Vec::new();
        for (i, s) in self.shapes.items.iter().enumerate() {
            if let Some(s) = s {
                if !self.shapes.is_marked(i as u32) {
                    dead.push((s.parent, i as u32));
                }
            }
        }
        for &(p, i) in &dead {
            if p != u32::MAX && self.shapes.is_marked(p) {
                self.shapes.get_mut(p).transitions.retain(|t| t.2 != i);
            }
        }
        let freed_h = self.shapes.sweep(|_, _| {}, false);
        for c in self.strings.items.iter_mut().flatten() {
            // Corda já achatada: os filhos não são mais lidos.
            if c.s.get().is_some() {
                c.rope = None;
            }
            live_bytes += 48 + c.byte_size();
        }
        for (i, e) in self.envs.items.iter_mut().enumerate() {
            if let Some(e) = e {
                if is_set(&self.envs.marks, i as u32) {
                    e.old_clean = true;
                    live_bytes += 40 + e.slots.len() * 8;
                }
            }
        }
        for b in self.bigints.items.iter().flatten() {
            live_bytes += 32 + b.byte_size();
        }
        if freed_o + freed_h + freed_e > 0 {
            self.epoch = self.epoch.wrapping_add(1);
        }
        self.clear_young();
        self.gc_count += 1;
        self.minors_since_full = 0;
        self.debt = 0;
        self.last_live_bytes = live_bytes;
        self.old_bytes = live_bytes;
        self.full_threshold = (live_bytes * 2).max(MIN_FULL_THRESHOLD);
        self.threshold = young_budget(live_bytes);
        cleanups
    }

    /// Fim da coleta menor: varre só as células jovens, promove as que
    /// sobreviveram e devolve os lembrados ao estado "velho e limpo".
    fn finish_minor(&mut self, lazy: bool) {
        let mut promoted = 0usize;
        let young = std::mem::take(&mut self.young_objs);
        let shapes = &self.shapes;
        for &i in &young {
            if !is_set(&self.objects.marks, i) {
                continue;
            }
            if let Some(Some(o)) = self.objects.items.get_mut(i as usize) {
                let used = if o.shape == DICT_SHAPE {
                    0
                } else {
                    shapes.get(o.shape).len as usize
                };
                o.trim_slots(used);
                o.trim_ext();
                o.proto |= F_OLD_CLEAN;
                promoted += o.approx_size();
            }
        }
        self.objects.sweep_list(&young, |_, _| {}, lazy);
        self.young_objs = young;
        for &i in &self.remembered {
            if let Some(Some(o)) = self.objects.items.get_mut(i as usize) {
                o.proto |= F_OLD_CLEAN;
            }
        }
        let young = std::mem::take(&mut self.young_envs);
        for &i in &young {
            if !is_set(&self.envs.marks, i) {
                continue;
            }
            if let Some(Some(e)) = self.envs.items.get_mut(i as usize) {
                e.old_clean = true;
                promoted += 40 + e.slots.len() * 8;
            }
        }
        self.envs.sweep_list(&young, |_, _| {}, lazy);
        self.young_envs = young;
        for &i in &self.remembered_envs {
            if let Some(Some(e)) = self.envs.items.get_mut(i as usize) {
                e.old_clean = true;
            }
        }
        let young = std::mem::take(&mut self.young_strs);
        for &i in &young {
            if is_set(&self.strings.marks, i) {
                if let Some(Some(c)) = self.strings.items.get(i as usize) {
                    promoted += 48 + c.byte_size();
                }
            }
        }
        let intern = &mut self.intern;
        let more = &mut self.intern_more;
        self.strings
            .sweep_list(&young, |i, c| unintern(intern, more, i, c), false);
        self.young_strs = young;
        self.clear_young();
        self.gc_count += 1;
        self.minor_count += 1;
        self.minors_since_full += 1;
        self.debt = 0;
        self.old_bytes += promoted;
        self.last_live_bytes = self.old_bytes;
        self.threshold = young_budget(self.old_bytes);
    }

    fn clear_young(&mut self) {
        self.young_objs.clear();
        self.young_strs.clear();
        self.young_envs.clear();
        self.young_shapes.clear();
        self.remembered.clear();
        self.remembered_envs.clear();
        for v in [
            &mut self.young_objs,
            &mut self.young_strs,
            &mut self.young_envs,
            &mut self.young_shapes,
            &mut self.remembered,
            &mut self.remembered_envs,
        ] {
            if v.capacity() > 1 << 16 {
                v.shrink_to(1 << 12);
            }
        }
    }

    /// Memória ocupada pelo heap (estimativa de bytes, incluindo arenas e
    /// os vetores de cada célula).
    pub(crate) fn heap_bytes(&self) -> usize {
        let mut n = 0usize;
        n += self.objects.items.capacity() * std::mem::size_of::<Option<Object>>();
        for o in self.objects.items.iter().flatten() {
            n += o.approx_size() - std::mem::size_of::<Option<Object>>();
        }
        n += self.strings.items.capacity() * std::mem::size_of::<Option<StrCell>>();
        for c in self.strings.items.iter().flatten() {
            n += c.byte_size();
        }
        n += self.envs.items.capacity() * std::mem::size_of::<Option<Env>>();
        for e in self.envs.items.iter().flatten() {
            n += e.slots.len() * 8;
        }
        n += self.symbols.items.capacity() * std::mem::size_of::<Option<SymbolData>>();
        n += self.bigints.items.capacity() * std::mem::size_of::<Option<BigInt>>();
        for b in self.bigints.items.iter().flatten() {
            n += b.byte_size();
        }
        n += self.shapes.items.capacity() * std::mem::size_of::<Option<Shape>>();
        for s in self.shapes.items.iter().flatten() {
            n += s.transitions.capacity() * 16;
        }
        n += self.intern.capacity() * 17 + self.intern_more.capacity() * 33;
        n
    }

    /// Memória por categoria (bytes), para diagnóstico.
    pub(crate) fn breakdown(&self) -> Vec<(&'static str, usize)> {
        let osz = std::mem::size_of::<Option<Object>>();
        let mut slots = 0;
        let mut elems = 0;
        let mut dict = 0;
        let mut funcs = 0;
        let mut other_kind = 0;
        for o in self.objects.items.iter().flatten() {
            slots += o.slots.len() * 8;
            let dsz = o.dict().map_or(0, |d| d.heap_bytes());
            dict += dsz;
            elems += o.ext_bytes() - o.slots.len() * 8 - dsz;
            if let ObjKind::Function(_) = o.kind {
                funcs += o.kind_bytes();
            } else {
                other_kind += o.kind_bytes();
            }
        }
        let mut kinds = [0usize; 8];
        let mut slot_hist = [0usize; 4];
        for o in self.objects.items.iter().flatten() {
            let k = match &o.kind {
                ObjKind::Ordinary => 0,
                ObjKind::Array => 1,
                ObjKind::Function(_) => 2,
                ObjKind::Native(_) => 3,
                ObjKind::Host { .. } => 4,
                ObjKind::Promise(_) | ObjKind::Coroutine(_) => 5,
                ObjKind::Map(_) | ObjKind::Set(_) => 6,
                _ => 7,
            };
            kinds[k] += 1;
            let n = o.slots.len();
            slot_hist[if n == 0 {
                0
            } else if n <= 4 {
                1
            } else if n <= 8 {
                2
            } else {
                3
            }] += 1;
        }
        let mut env_slots = 0;
        for e in self.envs.items.iter().flatten() {
            env_slots += e.slots.len() * 8;
        }
        let mut str_bytes = 0;
        for c in self.strings.items.iter().flatten() {
            str_bytes += c.byte_size();
        }
        let mut trans = 0;
        for s in self.shapes.items.iter().flatten() {
            trans += s.transitions.capacity() * 16;
        }
        vec![
            ("objetos: células vivas", self.objects.live * osz),
            (
                "objetos: células livres",
                (self.objects.items.capacity() - self.objects.live) * osz,
            ),
            ("objetos: slots", slots),
            ("objetos: elementos", elems),
            ("objetos: dicionários", dict),
            ("objetos: closures", funcs),
            ("objetos: outros tipos", other_kind),
            (
                "strings: células",
                self.strings.items.capacity() * std::mem::size_of::<Option<StrCell>>(),
            ),
            ("strings: conteúdo", str_bytes),
            (
                "ambientes: células",
                self.envs.items.capacity() * std::mem::size_of::<Option<Env>>(),
            ),
            ("ambientes: slots", env_slots),
            (
                "shapes",
                self.shapes.items.capacity() * std::mem::size_of::<Option<Shape>>() + trans,
            ),
            (
                "tabela de internação",
                self.intern.capacity() * 17 + self.intern_more.capacity() * 33,
            ),
            ("(tamanho Object)", std::mem::size_of::<Object>()),
            ("(tamanho ObjKind)", std::mem::size_of::<ObjKind>()),
            ("(tamanho StrCell)", std::mem::size_of::<Option<StrCell>>()),
            ("(tamanho Env)", std::mem::size_of::<Option<Env>>()),
            ("(tamanho Shape)", std::mem::size_of::<Option<Shape>>()),
            ("(capacidade objetos)", self.objects.items.capacity()),
            ("(capacidade strings)", self.strings.items.capacity()),
            ("(shapes vivas)", self.shapes.live),
            ("(objetos comuns)", kinds[0]),
            ("(arrays)", kinds[1]),
            ("(closures)", kinds[2]),
            ("(nativas)", kinds[3]),
            ("(do embutidor)", kinds[4]),
            ("(promises/corrotinas)", kinds[5]),
            ("(Map/Set)", kinds[6]),
            ("(outros)", kinds[7]),
            ("(0 slots)", slot_hist[0]),
            ("(1-4 slots)", slot_hist[1]),
            ("(5-8 slots)", slot_hist[2]),
            ("(9+ slots)", slot_hist[3]),
            ("(ambientes vivos)", self.envs.live),
            ("(capacidade ambientes)", self.envs.items.capacity()),
        ]
    }

    pub(crate) fn counts(&self) -> (usize, usize, usize, usize) {
        (
            self.objects.live,
            self.strings.live,
            self.envs.live,
            self.shapes.live,
        )
    }
}

struct Marker<'a> {
    om: &'a mut Vec<u64>,
    sm: &'a mut Vec<u64>,
    ym: &'a mut Vec<u64>,
    em: &'a mut Vec<u64>,
    bm: &'a mut Vec<u64>,
    hm: &'a mut Vec<u64>,
    go: Vec<u32>,
    ge: Vec<u32>,
    gy: Vec<u32>,
    gh: Vec<u32>,
    gs: Vec<u32>,
}

impl Marker<'_> {
    #[inline]
    fn value(&mut self, v: Value) {
        match v {
            // Só cordas têm filhos, mas saber exige olhar a célula: toda
            // string nova vai para a pilha cinza.
            Value::String(s) if set_bit(self.sm, s.0) => self.gs.push(s.0),
            Value::Symbol(s) if set_bit(self.ym, s.0) => self.gy.push(s.0),
            Value::Object(o) if set_bit(self.om, o.0) => self.go.push(o.0),
            Value::BigInt(b) => {
                set_bit(self.bm, b.0);
            }
            _ => {}
        }
    }

    #[inline]
    fn packed(&mut self, p: Packed) {
        if p.is_ref() {
            self.value(p.get());
        }
    }

    fn is_marked_value(&self, v: Value) -> bool {
        match v {
            Value::String(s) => is_set(self.sm, s.0),
            Value::Symbol(s) => is_set(self.ym, s.0),
            Value::Object(o) => is_set(self.om, o.0),
            Value::BigInt(b) => is_set(self.bm, b.0),
            _ => true,
        }
    }

    fn weak_alive(&self, k: WeakKey) -> bool {
        match k {
            WeakKey::Obj(o) => is_set(self.om, o.0),
            WeakKey::Sym(s) => is_set(self.ym, s.0),
        }
    }

    fn key(&mut self, k: Key) {
        match k {
            Key::Str(s) => self.value(Value::String(s)),
            Key::Sym(s) => self.value(Value::Symbol(s)),
            Key::Index(_) => {}
        }
    }

    fn env(&mut self, e: EnvRef) {
        if set_bit(self.em, e.0) {
            self.ge.push(e.0);
        }
    }

    fn shape(&mut self, s: u32) {
        if set_bit(self.hm, s) {
            self.gh.push(s);
        }
    }

    fn saved_frame(&mut self, f: &SavedFrame) {
        if let Some(e) = f.env {
            self.env(e);
        }
        self.value(f.this);
        self.value(f.new_target);
        if let Some(c) = f.callee {
            self.value(Value::Object(c));
        }
        for &v in &f.regs {
            self.value(v);
        }
        for h in &f.handlers {
            if let Some(e) = h.2 {
                self.env(e);
            }
        }
    }

    /// Esvazia as pilhas cinzas (marcação em largura, sem recursão).
    fn drain(
        &mut self,
        oi: &[Option<Object>],
        ei: &[Option<Env>],
        si: &[Option<StrCell>],
        yi: &[Option<SymbolData>],
        hi: &[Option<Shape>],
        weak_objs: &mut Vec<u32>,
    ) {
        loop {
            if let Some(i) = self.go.pop() {
                let Some(ob) = &oi[i as usize] else { continue };
                if ob.shape != DICT_SHAPE {
                    self.shape(ob.shape);
                }
                if let Some(p) = ob.proto() {
                    self.value(Value::Object(p));
                }
                for &v in ob.slots.iter() {
                    self.packed(v);
                }
                if let Some(x) = &ob.ext {
                    for &v in x.elements.raw() {
                        self.packed(v);
                    }
                    if let Some(d) = &x.dict {
                        for e in &d.entries {
                            if e.live() {
                                self.key(e.key());
                                self.packed(e.value);
                            }
                        }
                    }
                }
                match &ob.kind {
                    ObjKind::Function(c) => {
                        if let Some(e) = c.env {
                            self.env(e);
                        }
                        if let Some(h) = c.home {
                            self.value(Value::Object(h));
                        }
                        for &(k, f, _) in c.fields.iter() {
                            self.value(k);
                            self.value(f);
                        }
                        self.packed(c.this_val);
                        self.packed(c.new_target);
                    }
                    ObjKind::Native(n) => self.value(n.data),
                    ObjKind::Bound(b) => {
                        self.value(Value::Object(b.target));
                        self.value(b.this);
                        for &a in &b.args {
                            self.value(a);
                        }
                    }
                    ObjKind::String(s) => self.value(Value::String(*s)),
                    ObjKind::Symbol(s) => self.value(Value::Symbol(*s)),
                    ObjKind::BigInt(b) => self.value(Value::BigInt(*b)),
                    ObjKind::ArrayIter(it) | ObjKind::StringIter(it) => self.value(it.target),
                    ObjKind::ForIn(f) => {
                        self.value(f.obj);
                        for &k in &f.keys {
                            self.value(k);
                        }
                    }
                    ObjKind::Accessor(a) => {
                        self.value(a.get);
                        self.value(a.set);
                    }
                    ObjKind::Coroutine(c) => {
                        if let Some(f) = &c.frame {
                            self.saved_frame(f);
                        }
                        self.value(c.promise);
                        for r in &c.queue {
                            self.value(r.value);
                            self.value(Value::Object(r.promise));
                        }
                    }
                    ObjKind::Promise(p) => {
                        self.value(p.result);
                        for r in &p.reactions {
                            self.value(r.cap);
                            self.value(r.resolve);
                            self.value(r.reject);
                            self.value(r.on_ful);
                            self.value(r.on_rej);
                        }
                    }
                    ObjKind::Map(m) | ObjKind::Set(m) => {
                        for &(k, v) in &m.entries {
                            self.value(k);
                            self.value(v);
                        }
                    }
                    ObjKind::WeakMap(_) | ObjKind::WeakSet(_) | ObjKind::WeakRef(_) => {
                        weak_objs.push(i);
                    }
                    ObjKind::FinReg(f) => {
                        weak_objs.push(i);
                        self.value(f.callback);
                        for c in &f.cells {
                            self.value(c.held);
                        }
                    }
                    ObjKind::NativeIter(it) => {
                        self.value(it.target);
                        for &v in &it.extra {
                            self.value(v);
                        }
                    }
                    ObjKind::RegExp(r) => {
                        self.value(Value::String(r.source));
                        self.value(Value::String(r.flags));
                    }
                    ObjKind::Proxy(p) => {
                        self.value(p.target);
                        self.value(p.handler);
                    }
                    ObjKind::TypedArray(t) | ObjKind::DataView(t) => {
                        self.value(Value::Object(t.buffer));
                    }
                    _ => {}
                }
                continue;
            }
            if let Some(i) = self.ge.pop() {
                let Some(env) = &ei[i as usize] else { continue };
                if let Some(p) = env.parent() {
                    self.env(p);
                }
                for &v in env.slots.iter() {
                    self.packed(v);
                }
                continue;
            }
            if let Some(i) = self.gy.pop() {
                if let Some(Some(s)) = yi.get(i as usize) {
                    if let Some(d) = s.desc {
                        self.value(Value::String(d));
                    }
                }
                continue;
            }
            if let Some(i) = self.gs.pop() {
                if let Some(Some(c)) = si.get(i as usize) {
                    if let (None, Some(r)) = (c.s.get(), &c.rope) {
                        self.value(Value::String(r.left));
                        self.value(Value::String(r.right));
                    }
                }
                continue;
            }
            if let Some(i) = self.gh.pop() {
                if let Some(Some(sh)) = hi.get(i as usize) {
                    self.key(sh.key);
                    if sh.parent != u32::MAX {
                        self.shape(sh.parent);
                    }
                }
                continue;
            }
            break;
        }
    }
}
