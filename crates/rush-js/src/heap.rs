//! Heap da VM: arenas indexadas por alças `u32` e coletor mark-sweep preciso.
//!
//! Cada tipo de célula (objetos, strings, símbolos, ambientes, shapes) mora
//! na sua arena (`Vec<Option<T>>` com lista de livres). Nada de `Rc` entre
//! células do heap, então ciclos não vazam; nada de `unsafe`.
//!
//! As raízes são passadas pelo runtime a cada coleta (pilha da VM, frames,
//! globais, raízes do embutidor). A coleta só roda em pontos seguros, onde
//! todo valor vivo está numa raiz.

use std::collections::HashMap;
use std::rc::Rc;

use crate::bytecode::FuncInfo;
use crate::lexer::FastBuild;
use crate::string::JsString;
use crate::value::{EnvRef, Key, ObjRef, StrRef, SymRef, Value};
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
/// Maior índice que ainda cresce o vetor denso de elementos sem cerimônia.
const MAX_DENSE_GAP: usize = 1024;
const MAX_ARRAY_DENSE: usize = 1 << 26;

/// Função nativa: `(runtime, this, argumentos) -> resultado ou exceção`.
pub type NativeFn = fn(&mut Runtime, Value, &[Value]) -> Result<Value, Value>;

// ------------------------------------------------------------------ arenas

pub(crate) struct Arena<T> {
    pub(crate) items: Vec<Option<T>>,
    free: Vec<u32>,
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
            marks: Vec::new(),
            live: 0,
            no_reuse: false,
        }
    }
}

impl<T> Arena<T> {
    fn alloc(&mut self, v: T) -> u32 {
        self.live += 1;
        if !self.no_reuse {
            if let Some(i) = self.free.pop() {
                self.items[i as usize] = Some(v);
                return i;
            }
        }
        self.items.push(Some(v));
        (self.items.len() - 1) as u32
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

    #[inline]
    fn is_marked(&self, i: u32) -> bool {
        is_set(&self.marks, i)
    }

    /// Libera as células não marcadas; `f` recebe cada uma antes de sumir.
    fn sweep(&mut self, mut f: impl FnMut(u32, &T)) -> usize {
        let mut freed = 0;
        for i in 0..self.items.len() {
            if self.items[i].is_some() && !is_set(&self.marks, i as u32) {
                if let Some(v) = self.items[i].take() {
                    f(i as u32, &v);
                }
                self.free.push(i as u32);
                freed += 1;
            }
        }
        self.live -= freed;
        freed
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
    pub(crate) s: JsString,
    pub(crate) interned: bool,
    /// Nunca coletada (nomes vindos do código compilado).
    pub(crate) pinned: bool,
    pub(crate) hash: u64,
}

pub(crate) struct SymbolData {
    pub(crate) desc: Option<StrRef>,
    /// Nome privado de classe (`#x`): invisível para reflexão.
    pub(crate) private: bool,
}

pub(crate) struct Env {
    pub(crate) parent: Option<EnvRef>,
    pub(crate) slots: Vec<Value>,
}

pub(crate) struct Shape {
    parent: u32,
    key: Key,
    attrs: u8,
    /// Número de propriedades (o slot desta é `len - 1`).
    len: u32,
    transitions: Vec<(Key, u8, u32)>,
}

pub(crate) struct DictEntry {
    pub(crate) key: Key,
    pub(crate) attrs: u8,
    pub(crate) value: Value,
    pub(crate) live: bool,
}

/// Propriedades em modo dicionário: ordem de inserção + índice por chave.
#[derive(Default)]
pub(crate) struct Dict {
    pub(crate) entries: Vec<DictEntry>,
    map: HashMap<Key, u32, FastBuild>,
    holes: usize,
}

impl Dict {
    fn find(&self, k: Key) -> Option<u32> {
        self.map.get(&k).copied()
    }

    fn insert(&mut self, key: Key, value: Value, attrs: u8) -> u32 {
        let i = self.entries.len() as u32;
        self.entries.push(DictEntry {
            key,
            attrs,
            value,
            live: true,
        });
        self.map.insert(key, i);
        i
    }

    fn remove(&mut self, k: Key) -> bool {
        let Some(i) = self.map.remove(&k) else {
            return false;
        };
        let e = &mut self.entries[i as usize];
        e.live = false;
        e.value = Value::Undefined;
        self.holes += 1;
        if self.holes > 16 && self.holes * 2 > self.entries.len() {
            self.entries.retain(|e| e.live);
            self.map.clear();
            for (j, e) in self.entries.iter().enumerate() {
                self.map.insert(e.key, j as u32);
            }
            self.holes = 0;
        }
        true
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
    pub(crate) fields: Vec<(Value, Value, u8)>,
    pub(crate) ctor: CtorKind,
    /// Arrows: `this` e `new.target` léxicos, capturados na criação.
    pub(crate) this_val: Value,
    pub(crate) new_target: Value,
}

pub(crate) struct Native {
    pub(crate) f: NativeFn,
    pub(crate) ctor: bool,
    /// Dado livre do embutidor (ex.: o nó do DOM ligado à função).
    pub(crate) data: Value,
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
        id: u64,
    },
}

pub(crate) struct Object {
    pub(crate) shape: u32,
    pub(crate) proto: Option<ObjRef>,
    pub(crate) slots: Vec<Value>,
    pub(crate) dict: Option<Box<Dict>>,
    /// Elementos indexados densos (`Value::Empty` = buraco).
    pub(crate) elements: Vec<Value>,
    pub(crate) kind: ObjKind,
    pub(crate) extensible: bool,
    /// Elementos congelados (`Object.freeze`) ou selados.
    pub(crate) elems_frozen: bool,
    pub(crate) elems_sealed: bool,
}

impl Object {
    pub(crate) fn new(proto: Option<ObjRef>, kind: ObjKind) -> Object {
        Object {
            shape: 0,
            proto,
            slots: Vec::new(),
            dict: None,
            elements: Vec::new(),
            kind,
            extensible: true,
            elems_frozen: false,
            elems_sealed: false,
        }
    }

    #[inline]
    pub(crate) fn is_array(&self) -> bool {
        matches!(self.kind, ObjKind::Array)
    }

    #[inline]
    pub(crate) fn is_callable(&self) -> bool {
        matches!(
            self.kind,
            ObjKind::Function(_) | ObjKind::Native(_) | ObjKind::Bound(_)
        )
    }

    fn approx_size(&self) -> usize {
        let mut n = std::mem::size_of::<Option<Object>>()
            + self.slots.capacity() * 16
            + self.elements.capacity() * 16;
        if let Some(d) = &self.dict {
            n += d.entries.capacity() * std::mem::size_of::<DictEntry>() + d.map.capacity() * 16;
        }
        n += match &self.kind {
            ObjKind::Function(c) => std::mem::size_of::<Closure>() + c.fields.capacity() * 32,
            ObjKind::Native(_) => std::mem::size_of::<Native>(),
            ObjKind::Bound(b) => std::mem::size_of::<Bound>() + b.args.capacity() * 16,
            ObjKind::ArrayIter(_) | ObjKind::StringIter(_) => std::mem::size_of::<ArrayIter>(),
            ObjKind::ForIn(f) => std::mem::size_of::<ForIn>() + f.keys.capacity() * 16,
            ObjKind::Accessor(_) => std::mem::size_of::<Accessor>(),
            _ => 0,
        };
        n
    }
}

/// Onde mora uma propriedade própria.
#[derive(Clone, Copy, Debug)]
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
    shapes: Arena<Shape>,
    intern: HashMap<u64, Vec<StrRef>, FastBuild>,
    /// Bytes alocados desde a última coleta (estimativa).
    pub(crate) debt: usize,
    pub(crate) threshold: usize,
    /// Muda a cada coleta que libera algo: invalida os caches inline, que
    /// guardam índices de shapes e objetos.
    pub(crate) epoch: u32,
    pub(crate) gc_count: u32,
    pub(crate) last_live_bytes: usize,
}

const MIN_THRESHOLD: usize = 4 << 20;

impl Heap {
    pub(crate) fn new() -> Heap {
        let mut h = Heap {
            objects: Arena::default(),
            strings: Arena::default(),
            symbols: Arena::default(),
            envs: Arena::default(),
            shapes: Arena::default(),
            intern: HashMap::default(),
            debt: 0,
            threshold: MIN_THRESHOLD,
            epoch: 1,
            gc_count: 0,
            last_live_bytes: 0,
        };
        h.shapes.alloc(Shape {
            parent: u32::MAX,
            key: Key::Index(0),
            attrs: 0,
            len: 0,
            transitions: Vec::new(),
        });
        h
    }

    pub(crate) fn set_no_reuse(&mut self, on: bool) {
        self.objects.no_reuse = on;
        self.strings.no_reuse = on;
        self.symbols.no_reuse = on;
        self.envs.no_reuse = on;
        self.shapes.no_reuse = on;
    }

    // ------------------------------------------------------------ alocação

    pub(crate) fn alloc_object(&mut self, o: Object) -> ObjRef {
        self.debt += 64 + o.slots.capacity() * 16 + o.elements.capacity() * 16;
        ObjRef(self.objects.alloc(o))
    }

    pub(crate) fn alloc_env(&mut self, parent: Option<EnvRef>, slots: Vec<Value>) -> EnvRef {
        self.debt += 32 + slots.len() * 16;
        EnvRef(self.envs.alloc(Env { parent, slots }))
    }

    pub(crate) fn alloc_string(&mut self, s: JsString) -> StrRef {
        self.debt += 40 + s.byte_size();
        StrRef(self.strings.alloc(StrCell {
            s,
            interned: false,
            pinned: false,
            hash: 0,
        }))
    }

    pub(crate) fn alloc_symbol(&mut self, desc: Option<StrRef>, private: bool) -> SymRef {
        self.debt += 24;
        SymRef(self.symbols.alloc(SymbolData { desc, private }))
    }

    #[inline]
    pub(crate) fn obj(&self, o: ObjRef) -> &Object {
        self.objects.get(o.0)
    }

    #[inline]
    pub(crate) fn obj_mut(&mut self, o: ObjRef) -> &mut Object {
        self.objects.get_mut(o.0)
    }

    #[inline]
    pub(crate) fn str(&self, s: StrRef) -> &JsString {
        &self.strings.get(s.0).s
    }

    #[inline]
    pub(crate) fn env(&self, e: EnvRef) -> &Env {
        self.envs.get(e.0)
    }

    #[inline]
    pub(crate) fn env_mut(&mut self, e: EnvRef) -> &mut Env {
        self.envs.get_mut(e.0)
    }

    pub(crate) fn symbol(&self, s: SymRef) -> &SymbolData {
        self.symbols.get(s.0)
    }

    // ------------------------------------------------------------ internação

    fn intern_lookup(&self, h: u64, s: &JsString) -> Option<StrRef> {
        self.intern
            .get(&h)?
            .iter()
            .copied()
            .find(|r| self.strings.get(r.0).s.content_eq(s))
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
        c.hash = h;
        self.intern.entry(h).or_default().push(r);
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

    /// Versão internada de uma string existente.
    pub(crate) fn intern_ref(&mut self, s: StrRef) -> StrRef {
        let c = self.strings.get(s.0);
        if c.interned {
            return s;
        }
        let h = c.s.content_hash();
        let js = &self.strings.get(s.0).s;
        if let Some(r) = self.intern_lookup(h, js) {
            return r;
        }
        let c = self.strings.get_mut(s.0);
        c.interned = true;
        c.hash = h;
        self.intern.entry(h).or_default().push(s);
        s
    }

    /// Chave de propriedade para uma string (índice canônico vira `Index`).
    pub(crate) fn key_from_str(&mut self, s: StrRef) -> Key {
        let js = self.str(s);
        if let Some(i) = crate::value::canonical_index(js.units(), js.len()) {
            return Key::Index(i);
        }
        Key::Str(self.intern_ref(s))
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
        ca.s.content_eq(&cb.s)
    }

    // --------------------------------------------------------------- shapes

    fn shape_lookup(&self, shape: u32, key: Key) -> Option<(u32, u8)> {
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
        if let Some(&(_, _, t)) = self
            .shapes
            .get(shape)
            .transitions
            .iter()
            .find(|(k, a, _)| *k == key && *a == attrs)
        {
            return t;
        }
        let len = self.shapes.get(shape).len + 1;
        let t = self.shapes.alloc(Shape {
            parent: shape,
            key,
            attrs,
            len,
            transitions: Vec::new(),
        });
        self.shapes.get_mut(shape).transitions.push((key, attrs, t));
        self.debt += 48;
        t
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
            if let Some(v) = ob.elements.get(i as usize) {
                if !v.is_empty() {
                    let attrs = if ob.elems_frozen {
                        ENUMERABLE
                    } else if ob.elems_sealed {
                        WRITABLE | ENUMERABLE
                    } else {
                        DEFAULT_ATTRS
                    };
                    return Some((PropLoc::Elem(i), attrs));
                }
            }
        }
        if let Some(d) = &ob.dict {
            let i = d.find(key)?;
            return Some((PropLoc::Dict(i), d.entries[i as usize].attrs));
        }
        if ob.shape == 0 {
            return None;
        }
        self.shape_lookup(ob.shape, key)
            .map(|(slot, a)| (PropLoc::Slot(slot), a))
    }

    #[inline]
    pub(crate) fn read_loc(&self, o: ObjRef, loc: PropLoc) -> Value {
        let ob = self.obj(o);
        match loc {
            PropLoc::Slot(i) => ob.slots[i as usize],
            PropLoc::Dict(i) => ob.dict.as_ref().map_or(Value::Undefined, |d| {
                d.entries[i as usize].value
            }),
            PropLoc::Elem(i) => ob.elements[i as usize],
        }
    }

    #[inline]
    pub(crate) fn write_loc(&mut self, o: ObjRef, loc: PropLoc, v: Value) {
        let ob = self.obj_mut(o);
        match loc {
            PropLoc::Slot(i) => ob.slots[i as usize] = v,
            PropLoc::Dict(i) => {
                if let Some(d) = ob.dict.as_mut() {
                    d.entries[i as usize].value = v;
                }
            }
            PropLoc::Elem(i) => ob.elements[i as usize] = v,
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
            if ob.is_array() && ob.elements.len() <= i as usize {
                ob.elements.resize(i as usize + 1, Value::Empty);
            }
        }
        let shape = self.obj(o).shape;
        if shape != DICT_SHAPE && self.shapes.get(shape).len >= MAX_SHAPE_PROPS {
            self.make_dict(o);
        }
        let ob = self.objects.get(o.0);
        if ob.dict.is_some() {
            let ob = self.obj_mut(o);
            if let Some(d) = ob.dict.as_mut() {
                d.insert(key, v, attrs);
            }
            self.debt += 40;
            return;
        }
        let ns = self.shape_add(ob.shape, key, attrs);
        let ob = self.obj_mut(o);
        ob.shape = ns;
        ob.slots.push(v);
        self.debt += 16;
    }

    /// Guarda no vetor denso se couber; `false` se deve ir para propriedade.
    fn try_store_element(&mut self, o: ObjRef, i: u32, v: Value) -> bool {
        let ob = self.obj_mut(o);
        let i = i as usize;
        let len = ob.elements.len();
        if i < len {
            ob.elements[i] = v;
            return true;
        }
        let limit = if ob.is_array() {
            MAX_ARRAY_DENSE
        } else {
            len + MAX_DENSE_GAP
        };
        if i < limit {
            ob.elements.resize(i, Value::Empty);
            ob.elements.push(v);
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
        let props = self.shape_props(shape);
        let ob = self.obj_mut(o);
        let slots = std::mem::take(&mut ob.slots);
        let mut d = Dict::default();
        for ((k, a), v) in props.into_iter().zip(slots) {
            d.insert(k, v, a);
        }
        ob.dict = Some(Box::new(d));
        ob.shape = DICT_SHAPE;
    }

    /// Muda os atributos de uma propriedade própria existente.
    pub(crate) fn set_attrs(&mut self, o: ObjRef, key: Key, attrs: u8) {
        if let Some((PropLoc::Elem(i), a)) = self.find_own(o, key) {
            if a == attrs {
                return;
            }
            let v = self.obj(o).elements[i as usize];
            self.obj_mut(o).elements[i as usize] = Value::Empty;
            self.add_prop(o, key, v, attrs);
            return;
        }
        self.make_dict(o);
        if let Some(d) = self.obj_mut(o).dict.as_mut() {
            if let Some(i) = d.find(key) {
                d.entries[i as usize].attrs = attrs;
            }
        }
    }

    /// Apaga propriedade própria (sem checar `configurable`).
    pub(crate) fn remove_prop(&mut self, o: ObjRef, key: Key) -> bool {
        match self.find_own(o, key) {
            None => false,
            Some((PropLoc::Elem(i), _)) => {
                let ob = self.obj_mut(o);
                ob.elements[i as usize] = Value::Empty;
                if !ob.is_array() && i as usize + 1 == ob.elements.len() {
                    while ob.elements.last().is_some_and(|v| v.is_empty()) {
                        ob.elements.pop();
                    }
                }
                true
            }
            Some(_) => {
                self.make_dict(o);
                self.obj_mut(o).dict.as_mut().is_some_and(|d| d.remove(key))
            }
        }
    }

    /// Chaves próprias em ordem do ECMAScript: índices crescentes, depois
    /// strings e símbolos em ordem de inserção. Inclui não enumeráveis;
    /// devolve também os atributos.
    pub(crate) fn own_keys(&self, o: ObjRef) -> Vec<(Key, u8)> {
        let ob = self.obj(o);
        let mut out = Vec::new();
        let elem_attrs = if ob.elems_frozen {
            ENUMERABLE
        } else if ob.elems_sealed {
            WRITABLE | ENUMERABLE
        } else {
            DEFAULT_ATTRS
        };
        for (i, v) in ob.elements.iter().enumerate() {
            if !v.is_empty() {
                out.push((Key::Index(i as u32), elem_attrs));
            }
        }
        let props: Vec<(Key, u8)> = if let Some(d) = &ob.dict {
            d.entries
                .iter()
                .filter(|e| e.live)
                .map(|e| (e.key, e.attrs))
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

    /// Coleta: marca a partir das raízes e varre. `roots` são valores;
    /// `env_roots`, ambientes de frames e handlers.
    pub(crate) fn collect(&mut self, roots: &[Value], env_roots: &[EnvRef]) {
        self.objects.clear_marks();
        self.strings.clear_marks();
        self.symbols.clear_marks();
        self.envs.clear_marks();
        self.shapes.clear_marks();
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
                hm: &mut self.shapes.marks,
                go: Vec::new(),
                ge: Vec::new(),
                gy: Vec::new(),
                gh: Vec::new(),
            };
            for (i, c) in si.iter().enumerate() {
                if let Some(c) = c {
                    if c.pinned {
                        set_bit(m.sm, i as u32);
                    }
                }
            }
            m.shape(0);
            for &v in roots {
                m.value(v);
            }
            for &e in env_roots {
                m.env(e);
            }
            loop {
                if let Some(i) = m.go.pop() {
                    let Some(ob) = &oi[i as usize] else { continue };
                    if ob.shape != DICT_SHAPE {
                        m.shape(ob.shape);
                    }
                    if let Some(p) = ob.proto {
                        m.value(Value::Object(p));
                    }
                    for &v in &ob.slots {
                        m.value(v);
                    }
                    for &v in &ob.elements {
                        m.value(v);
                    }
                    if let Some(d) = &ob.dict {
                        for e in &d.entries {
                            if e.live {
                                m.key(e.key);
                                m.value(e.value);
                            }
                        }
                    }
                    match &ob.kind {
                        ObjKind::Function(c) => {
                            if let Some(e) = c.env {
                                m.env(e);
                            }
                            if let Some(h) = c.home {
                                m.value(Value::Object(h));
                            }
                            for &(k, f, _) in &c.fields {
                                m.value(k);
                                m.value(f);
                            }
                            m.value(c.this_val);
                            m.value(c.new_target);
                        }
                        ObjKind::Native(n) => m.value(n.data),
                        ObjKind::Bound(b) => {
                            m.value(Value::Object(b.target));
                            m.value(b.this);
                            for &a in &b.args {
                                m.value(a);
                            }
                        }
                        ObjKind::String(s) => m.value(Value::String(*s)),
                        ObjKind::Symbol(s) => m.value(Value::Symbol(*s)),
                        ObjKind::ArrayIter(it) | ObjKind::StringIter(it) => m.value(it.target),
                        ObjKind::ForIn(f) => {
                            m.value(f.obj);
                            for &k in &f.keys {
                                m.value(k);
                            }
                        }
                        ObjKind::Accessor(a) => {
                            m.value(a.get);
                            m.value(a.set);
                        }
                        _ => {}
                    }
                    continue;
                }
                if let Some(i) = m.ge.pop() {
                    let Some(env) = &ei[i as usize] else { continue };
                    if let Some(p) = env.parent {
                        m.env(p);
                    }
                    for &v in &env.slots {
                        m.value(v);
                    }
                    continue;
                }
                if let Some(i) = m.gy.pop() {
                    if let Some(Some(s)) = yi.get(i as usize) {
                        if let Some(d) = s.desc {
                            set_bit(m.sm, d.0);
                        }
                    }
                    continue;
                }
                if let Some(i) = m.gh.pop() {
                    if let Some(Some(sh)) = hi.get(i as usize) {
                        m.key(sh.key);
                        if sh.parent != u32::MAX {
                            m.shape(sh.parent);
                        }
                    }
                    continue;
                }
                break;
            }
        }
        // Varredura.
        let mut live_bytes = 0usize;
        for o in self.objects.items.iter().flatten() {
            live_bytes += o.approx_size();
        }
        let freed_o = self.objects.sweep(|_, _| {});
        let freed_e = self.envs.sweep(|_, _| {});
        let intern = &mut self.intern;
        self.strings.sweep(|i, c| {
            if c.interned {
                if let Some(b) = intern.get_mut(&c.hash) {
                    b.retain(|r| r.0 != i);
                    if b.is_empty() {
                        intern.remove(&c.hash);
                    }
                }
            }
        });
        self.symbols.sweep(|_, _| {});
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
                self.shapes
                    .get_mut(p)
                    .transitions
                    .retain(|t| t.2 != i);
            }
        }
        let freed_h = self.shapes.sweep(|_, _| {});
        for c in self.strings.items.iter().flatten() {
            live_bytes += 48 + c.s.byte_size();
        }
        for e in self.envs.items.iter().flatten() {
            live_bytes += 40 + e.slots.capacity() * 16;
        }
        if freed_o + freed_h + freed_e > 0 {
            self.epoch = self.epoch.wrapping_add(1);
        }
        self.gc_count += 1;
        self.debt = 0;
        self.last_live_bytes = live_bytes;
        self.threshold = live_bytes.max(MIN_THRESHOLD);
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
            n += c.s.byte_size();
        }
        n += self.envs.items.capacity() * std::mem::size_of::<Option<Env>>();
        for e in self.envs.items.iter().flatten() {
            n += e.slots.capacity() * 16;
        }
        n += self.symbols.items.capacity() * std::mem::size_of::<Option<SymbolData>>();
        n += self.shapes.items.capacity() * std::mem::size_of::<Option<Shape>>();
        for s in self.shapes.items.iter().flatten() {
            n += s.transitions.capacity() * 16;
        }
        n += self.intern.capacity() * 32;
        n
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
    hm: &'a mut Vec<u64>,
    go: Vec<u32>,
    ge: Vec<u32>,
    gy: Vec<u32>,
    gh: Vec<u32>,
}

impl Marker<'_> {
    #[inline]
    fn value(&mut self, v: Value) {
        match v {
            Value::String(s) => {
                set_bit(self.sm, s.0);
            }
            Value::Symbol(s) if set_bit(self.ym, s.0) => self.gy.push(s.0),
            Value::Object(o) if set_bit(self.om, o.0) => self.go.push(o.0),
            _ => {}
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
}
