//! Cache de bytecode em disco (estilo V8 Code Cache).
//!
//! Serializa `Code` (e todas as suas funções internas compiladas) num formato
//! binário compacto `RUSHBC03`, indexado por um hash de 128 bits do código-fonte.
//! Em carregamentos seguintes (incluindo `prelude.js`, `extras.js`, `streams.js`
//! e scripts de sites), o bytecode volta direto do disco sem lexer, parser nem
//! compilador.

use std::cell::{Cell, OnceCell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use crate::ast::FnFlags;
use crate::bytecode::{
    Code, FuncInfo, GlobalDecls, Op, PropSite, Ready, RegExpLit, ScriptInfo, WithRef,
};
use crate::heap::Heap;
use crate::string::JsString;
use crate::value::{Key, StrRef};

const MAGIC: &[u8; 8] = b"RUSHBC03";
const MIN_CACHE_BYTES: usize = 16_384;
const MAX_CACHED_FUNCS: usize = 8_192;

/// Diretório do cache em disco (`None` se `RUSH_CODE_CACHE=0`).
fn cache_dir() -> Option<PathBuf> {
    if let Some(v) = std::env::var_os("RUSH_CODE_CACHE") {
        if v == "0" {
            return None;
        }
        if !v.is_empty() {
            return Some(PathBuf::from(v));
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        return Some(PathBuf::from(local).join("rush").join("code-cache"));
    }
    Some(std::env::temp_dir().join("rush-code-cache"))
}

/// Hash de 128 bits (dois FNV-1a com sementes distintas) do fonte.
fn content_hash(src: &[u8]) -> (u64, u64) {
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x9e37_79b9_7f4a_7c15;
    for &b in src {
        h1 ^= b as u64;
        h1 = h1.wrapping_mul(0x0100_0000_01b3);
        h2 = h2
            .wrapping_add(b as u64)
            .wrapping_mul(0x517c_c1b7_2722_0a95);
        h2 ^= h2 >> 32;
    }
    (h1, h2)
}

fn cache_path(src: &str) -> Option<PathBuf> {
    if src.len() < MIN_CACHE_BYTES {
        return None;
    }
    let dir = cache_dir()?;
    let (h1, h2) = content_hash(src.as_bytes());
    Some(dir.join(format!("{h1:016x}{h2:016x}-{}.rbc", src.len())))
}

/// Tenta carregar o `Code` pré-compilado do disco.
pub(crate) fn load(heap: &mut Heap, src: &str, filename: &str) -> Option<Rc<Code>> {
    let path = cache_path(src)?;
    let bytes = std::fs::read(&path).ok()?;
    let script = Rc::new(ScriptInfo::new(filename, Rc::from(src)));
    decode_blob(&bytes, heap, script)
}

/// Salva o `Code` no disco (compilando as funções internas para que o reload
/// não precise mais de AST). Falhas de E/S são ignoradas silenciosamente.
pub(crate) fn save(heap: &mut Heap, src: &str, code: &Code) {
    let Some(path) = cache_path(src) else {
        return;
    };
    if path.exists() {
        return;
    }
    let mut count = 0usize;
    if !can_cache_and_compile(heap, code, &mut count) {
        return;
    }
    let Some(bytes) = encode_blob(heap, code) else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("rbc.tmp");
    if std::fs::write(&tmp, &bytes).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

fn can_cache_and_compile(heap: &mut Heap, code: &Code, count: &mut usize) -> bool {
    if !code.evals.is_empty() || !code.debug.is_empty() || code.module.is_some() {
        return false;
    }
    for fi in &code.funcs {
        *count += 1;
        if *count > MAX_CACHED_FUNCS {
            return false;
        }
        let existing = fi.code.borrow().clone();
        let compiled = match existing {
            Some(c) => c,
            None => {
                let Ok(c) = crate::compiler::compile_function(heap, fi) else {
                    return false;
                };
                *fi.code.borrow_mut() = Some(c.clone());
                *fi.ast.borrow_mut() = None;
                c
            }
        };
        if !can_cache_and_compile(heap, &compiled, count) {
            return false;
        }
    }
    true
}

// --------------------------------------------------------------- encoder

struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    fn new() -> Self {
        let mut buf = Vec::with_capacity(4096);
        buf.extend_from_slice(MAGIC);
        Writer { buf }
    }
    fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }
    fn u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn i32(&mut self, v: i32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn f64(&mut self, v: f64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn opt_u32(&mut self, v: Option<u32>) {
        match v {
            None => self.u8(0),
            Some(x) => {
                self.u8(1);
                self.u32(x);
            }
        }
    }
    fn bytes(&mut self, b: &[u8]) {
        self.u32(b.len() as u32);
        self.buf.extend_from_slice(b);
    }
    fn str_utf8(&mut self, s: &str) {
        self.bytes(s.as_bytes());
    }
    fn str_ref(&mut self, heap: &Heap, r: StrRef) {
        match heap.str(r) {
            JsString::Latin1(b) => {
                self.u8(0);
                self.bytes(b);
            }
            JsString::Utf16(u) => {
                self.u8(1);
                self.u32(u.len() as u32);
                for &x in u.iter() {
                    self.u16(x);
                }
            }
        }
    }
    fn key(&mut self, heap: &Heap, k: Key) -> bool {
        match k {
            Key::Str(s) => {
                self.u8(0);
                self.str_ref(heap, s);
                true
            }
            Key::Index(i) => {
                self.u8(1);
                self.u32(i);
                true
            }
            Key::Sym(_) => false,
        }
    }
}

pub(crate) fn encode_blob(heap: &Heap, code: &Code) -> Option<Vec<u8>> {
    let mut w = Writer::new();
    encode_code(&mut w, heap, code)?;
    Some(w.buf)
}

fn encode_code(w: &mut Writer, heap: &Heap, code: &Code) -> Option<()> {
    // ops
    w.u32(code.ops.len() as u32);
    for &op in &code.ops {
        encode_op(w, op);
    }
    // strs
    w.u32(code.strs.len() as u32);
    for &s in &code.strs {
        w.str_ref(heap, s);
    }
    // nums
    w.u32(code.nums.len() as u32);
    for &n in &code.nums {
        w.f64(n);
    }
    // sites
    w.u32(code.sites.len() as u32);
    for site in &code.sites {
        if !w.key(heap, site.key) {
            return None;
        }
    }
    // globals
    w.u32(code.globals.len() as u32);
    for g in &code.globals {
        w.u32(g.vars.len() as u32);
        for &k in &g.vars {
            if !w.key(heap, k) {
                return None;
            }
        }
        w.u32(g.funcs.len() as u32);
        for &k in &g.funcs {
            if !w.key(heap, k) {
                return None;
            }
        }
        w.u32(g.lexicals.len() as u32);
        for &(k, is_const) in &g.lexicals {
            if !w.key(heap, k) {
                return None;
            }
            w.u8(is_const as u8);
        }
        w.u8(g.from_eval as u8);
    }
    // templates
    w.u32(code.templates.len() as u32);
    for (cooked, raw) in &code.templates {
        w.u32(cooked.len() as u32);
        for c in cooked {
            match c {
                None => w.u8(0),
                Some(s) => {
                    w.u8(1);
                    w.str_ref(heap, *s);
                }
            }
        }
        w.u32(raw.len() as u32);
        for &s in raw {
            w.str_ref(heap, s);
        }
    }
    // regexps
    w.u32(code.regexps.len() as u32);
    for re in &code.regexps {
        w.str_ref(heap, re.pattern);
        w.str_ref(heap, re.flags);
    }
    // withs
    w.u32(code.withs.len() as u32);
    for wr in &code.withs {
        w.u16(wr.hops);
        w.u32(wr.site);
        w.u32(wr.target);
    }
    // scalars
    w.u32(code.n_regs);
    w.u32(code.n_params);
    w.opt_u32(code.rest_reg);
    w.opt_u32(code.args_reg);
    w.u8(code.strict as u8);
    w.bytes(&code.positions);
    w.u32(code.call_names.len() as u32);
    for &(pc, s) in &code.call_names {
        w.u32(pc);
        w.u32(s);
    }
    w.str_utf8(&code.name);
    // nested funcs
    w.u32(code.funcs.len() as u32);
    for fi in &code.funcs {
        encode_flags(w, fi.flags);
        w.str_utf8(&fi.name);
        w.u32(fi.length);
        w.u32(fi.src_range.0);
        w.u32(fi.src_range.1);
        let c = fi.code.borrow();
        let sub = c.as_ref()?;
        // O tamanho antes: dá para pular e ler só quando for chamada.
        let at = w.buf.len();
        w.u32(0);
        encode_code(w, heap, sub)?;
        let len = (w.buf.len() - at - 4) as u32;
        w.buf[at..at + 4].copy_from_slice(&len.to_le_bytes());
    }
    Some(())
}

fn encode_flags(w: &mut Writer, f: FnFlags) {
    let bits = (f.is_async as u16)
        | ((f.is_generator as u16) << 1)
        | ((f.is_arrow as u16) << 2)
        | ((f.is_method as u16) << 3)
        | ((f.is_getter as u16) << 4)
        | ((f.is_setter as u16) << 5)
        | ((f.is_constructor as u16) << 6)
        | ((f.is_derived_constructor as u16) << 7)
        | ((f.is_class_field_init as u16) << 8)
        | ((f.strict as u16) << 9)
        | ((f.simple_params as u16) << 10)
        | ((f.named_expr as u16) << 11)
        | ((f.derived_this as u16) << 12);
    w.u16(bits);
}

fn decode_flags(bits: u16) -> FnFlags {
    FnFlags {
        is_async: bits & (1 << 0) != 0,
        is_generator: bits & (1 << 1) != 0,
        is_arrow: bits & (1 << 2) != 0,
        is_method: bits & (1 << 3) != 0,
        is_getter: bits & (1 << 4) != 0,
        is_setter: bits & (1 << 5) != 0,
        is_constructor: bits & (1 << 6) != 0,
        is_derived_constructor: bits & (1 << 7) != 0,
        is_class_field_init: bits & (1 << 8) != 0,
        strict: bits & (1 << 9) != 0,
        simple_params: bits & (1 << 10) != 0,
        named_expr: bits & (1 << 11) != 0,
        derived_this: bits & (1 << 12) != 0,
    }
}

// --------------------------------------------------------------- decoder

struct Reader<'a> {
    b: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(b: &'a [u8]) -> Option<Self> {
        if b.len() < MAGIC.len() || &b[..MAGIC.len()] != MAGIC {
            return None;
        }
        Some(Reader {
            b,
            pos: MAGIC.len(),
        })
    }
    fn u8(&mut self) -> Option<u8> {
        let v = *self.b.get(self.pos)?;
        self.pos += 1;
        Some(v)
    }
    fn u16(&mut self) -> Option<u16> {
        let s = self.b.get(self.pos..self.pos + 2)?;
        self.pos += 2;
        Some(u16::from_le_bytes([s[0], s[1]]))
    }
    fn u32(&mut self) -> Option<u32> {
        let s = self.b.get(self.pos..self.pos + 4)?;
        self.pos += 4;
        Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn i32(&mut self) -> Option<i32> {
        Some(self.u32()? as i32)
    }
    fn f64(&mut self) -> Option<f64> {
        let s = self.b.get(self.pos..self.pos + 8)?;
        self.pos += 8;
        Some(f64::from_le_bytes(s.try_into().ok()?))
    }
    fn opt_u32(&mut self) -> Option<Option<u32>> {
        match self.u8()? {
            0 => Some(None),
            1 => Some(Some(self.u32()?)),
            _ => None,
        }
    }
    fn bytes(&mut self) -> Option<&'a [u8]> {
        let len = self.u32()? as usize;
        let s = self.b.get(self.pos..self.pos + len)?;
        self.pos += len;
        Some(s)
    }
    fn str_utf8(&mut self) -> Option<&'a str> {
        std::str::from_utf8(self.bytes()?).ok()
    }
    fn str_ref(&mut self, heap: &mut Heap) -> Option<StrRef> {
        match self.u8()? {
            0 => {
                let b = self.bytes()?;
                Some(heap.intern_js_pinned(JsString::from_latin1(b.to_vec())))
            }
            1 => {
                let len = self.u32()? as usize;
                let mut units = Vec::with_capacity(len);
                for _ in 0..len {
                    units.push(self.u16()?);
                }
                Some(heap.intern_js_pinned(JsString::from_units(units)))
            }
            _ => None,
        }
    }
    fn key(&mut self, heap: &mut Heap) -> Option<Key> {
        match self.u8()? {
            0 => Some(Key::Str(self.str_ref(heap)?)),
            1 => Some(Key::Index(self.u32()?)),
            _ => None,
        }
    }
}

pub(crate) fn decode_blob(
    bytes: &[u8],
    heap: &mut Heap,
    script: Rc<ScriptInfo>,
) -> Option<Rc<Code>> {
    let mut r = Reader::new(bytes)?;
    let code = decode_code(&mut r, heap, script, None)?;
    if r.pos != bytes.len() {
        return None;
    }
    Some(code)
}

/// Compila `src` por inteiro num bytecode para embutir no executável
/// ([`crate::Runtime::eval_ready`]).
pub(crate) fn blob_of(heap: &mut Heap, code: &Code) -> Option<Vec<u8>> {
    let mut count = 0usize;
    if !can_cache_and_compile(heap, code, &mut count) {
        return None;
    }
    encode_blob(heap, code)
}

/// Lê um bytecode embutido: as funções de dentro ficam para quando forem
/// chamadas.
pub(crate) fn decode_ready(
    bytes: &'static [u8],
    heap: &mut Heap,
    script: Rc<ScriptInfo>,
) -> Option<Rc<Code>> {
    let mut r = Reader::new(bytes)?;
    decode_code(&mut r, heap, script, Some(bytes))
}

/// O código de uma função que [`decode_ready`] deixou para depois.
pub(crate) fn decode_at(f: Ready, heap: &mut Heap, script: Rc<ScriptInfo>) -> Option<Rc<Code>> {
    let mut r = Reader {
        b: f.bytes,
        pos: f.at,
    };
    decode_code(&mut r, heap, script, Some(f.bytes))
}

/// `later`: o bytecode vive para sempre, e as funções internas são lidas só
/// na primeira chamada.
fn decode_code(
    r: &mut Reader<'_>,
    heap: &mut Heap,
    script: Rc<ScriptInfo>,
    later: Option<&'static [u8]>,
) -> Option<Rc<Code>> {
    let n_ops = r.u32()? as usize;
    let mut ops = Vec::with_capacity(n_ops);
    for _ in 0..n_ops {
        ops.push(decode_op(r)?);
    }
    let n_strs = r.u32()? as usize;
    let mut strs = Vec::with_capacity(n_strs);
    for _ in 0..n_strs {
        strs.push(r.str_ref(heap)?);
    }
    let n_nums = r.u32()? as usize;
    let mut nums = Vec::with_capacity(n_nums);
    for _ in 0..n_nums {
        nums.push(r.f64()?);
    }
    let n_sites = r.u32()? as usize;
    let mut sites = Vec::with_capacity(n_sites);
    for _ in 0..n_sites {
        let key = r.key(heap)?;
        sites.push(PropSite {
            key,
            ic: Cell::default(),
        });
    }
    let n_globals = r.u32()? as usize;
    let mut globals = Vec::with_capacity(n_globals);
    for _ in 0..n_globals {
        let nv = r.u32()? as usize;
        let mut vars = Vec::with_capacity(nv);
        for _ in 0..nv {
            vars.push(r.key(heap)?);
        }
        let nf = r.u32()? as usize;
        let mut funcs = Vec::with_capacity(nf);
        for _ in 0..nf {
            funcs.push(r.key(heap)?);
        }
        let nl = r.u32()? as usize;
        let mut lexicals = Vec::with_capacity(nl);
        for _ in 0..nl {
            let k = r.key(heap)?;
            let is_const = r.u8()? != 0;
            lexicals.push((k, is_const));
        }
        let from_eval = r.u8()? != 0;
        globals.push(GlobalDecls {
            vars,
            funcs,
            lexicals,
            from_eval,
        });
    }
    let n_tpls = r.u32()? as usize;
    let mut templates = Vec::with_capacity(n_tpls);
    for _ in 0..n_tpls {
        let nc = r.u32()? as usize;
        let mut cooked = Vec::with_capacity(nc);
        for _ in 0..nc {
            match r.u8()? {
                0 => cooked.push(None),
                1 => cooked.push(Some(r.str_ref(heap)?)),
                _ => return None,
            }
        }
        let nr = r.u32()? as usize;
        let mut raw = Vec::with_capacity(nr);
        for _ in 0..nr {
            raw.push(r.str_ref(heap)?);
        }
        templates.push((cooked, raw));
    }
    let n_re = r.u32()? as usize;
    let mut regexps = Vec::with_capacity(n_re);
    for _ in 0..n_re {
        let pattern = r.str_ref(heap)?;
        let flags = r.str_ref(heap)?;
        regexps.push(RegExpLit {
            pattern,
            flags,
            prog: OnceCell::new(),
        });
    }
    let n_w = r.u32()? as usize;
    let mut withs = Vec::with_capacity(n_w);
    for _ in 0..n_w {
        let hops = r.u16()?;
        let site = r.u32()?;
        let target = r.u32()?;
        withs.push(WithRef { hops, site, target });
    }
    let n_regs = r.u32()?;
    let n_params = r.u32()?;
    let rest_reg = r.opt_u32()?;
    let args_reg = r.opt_u32()?;
    let strict = r.u8()? != 0;
    let positions: Box<[u8]> = r.bytes()?.into();
    let n_cn = r.u32()? as usize;
    let mut call_names = Vec::with_capacity(n_cn);
    for _ in 0..n_cn {
        call_names.push((r.u32()?, r.u32()?));
    }
    let name: Rc<str> = Rc::from(r.str_utf8()?);
    let n_funcs = r.u32()? as usize;
    let mut funcs = Vec::with_capacity(n_funcs);
    for _ in 0..n_funcs {
        let flags = decode_flags(r.u16()?);
        let fname: Rc<str> = Rc::from(r.str_utf8()?);
        let length = r.u32()?;
        let s0 = r.u32()?;
        let s1 = r.u32()?;
        let len = r.u32()? as usize;
        let ready = later.map(|bytes| Ready { bytes, at: r.pos });
        let sub = match ready {
            Some(_) => {
                r.pos = r.pos.checked_add(len)?;
                None
            }
            None => Some(decode_code(r, heap, script.clone(), None)?),
        };
        funcs.push(Rc::new(FuncInfo {
            ast: RefCell::new(None),
            flags,
            script: script.clone(),
            scope: None,
            name: fname,
            name_str: Cell::new(None),
            code: RefCell::new(sub),
            ready: Cell::new(ready),
            length,
            src_range: (s0, s1),
        }));
    }
    Some(Rc::new(Code {
        ops,
        strs,
        nums,
        funcs,
        sites,
        globals,
        templates,
        regexps,
        n_regs,
        n_params,
        rest_reg,
        args_reg,
        strict,
        positions,
        call_names,
        name,
        script,
        module: None,
        withs,
        evals: Vec::new(),
        debug: Vec::new(),
    }))
}

// --------------------------------------------------------------- Op codec

fn encode_op(w: &mut Writer, op: Op) {
    use Op::*;
    match op {
        Undef => w.u8(0),
        Null => w.u8(1),
        True => w.u8(2),
        False => w.u8(3),
        Empty => w.u8(4),
        Int(v) => {
            w.u8(5);
            w.i32(v);
        }
        Num(v) => {
            w.u8(6);
            w.u32(v);
        }
        Str(v) => {
            w.u8(7);
            w.u32(v);
        }
        Pop => w.u8(8),
        Dup => w.u8(9),
        Dup2 => w.u8(10),
        Dup3 => w.u8(11),
        Swap => w.u8(12),
        Rot3 => w.u8(13),
        Rot4 => w.u8(14),
        GetReg(v) => {
            w.u8(15);
            w.u32(v);
        }
        SetReg(v) => {
            w.u8(16);
            w.u32(v);
        }
        GetEnv(a, b) => {
            w.u8(17);
            w.u16(a);
            w.u16(b);
        }
        SetEnv(a, b) => {
            w.u8(18);
            w.u16(a);
            w.u16(b);
        }
        PushEnv(v) => {
            w.u8(19);
            w.u32(v);
        }
        PopEnv => w.u8(20),
        CopyEnv => w.u8(21),
        CheckTdz(v) => {
            w.u8(22);
            w.u32(v);
        }
        ThrowConst(v) => {
            w.u8(23);
            w.u32(v);
        }
        GetGlobal(v) => {
            w.u8(24);
            w.u32(v);
        }
        TypeofGlobal(v) => {
            w.u8(25);
            w.u32(v);
        }
        SetGlobal(v) => {
            w.u8(26);
            w.u32(v);
        }
        InitGlobalLex(v) => {
            w.u8(27);
            w.u32(v);
        }
        DeleteGlobal(v) => {
            w.u8(28);
            w.u32(v);
        }
        DeclareGlobals(v) => {
            w.u8(29);
            w.u32(v);
        }
        GetProp(v) => {
            w.u8(30);
            w.u32(v);
        }
        GetMethod(v) => {
            w.u8(31);
            w.u32(v);
        }
        SetProp(v) => {
            w.u8(32);
            w.u32(v);
        }
        GetElem => w.u8(33),
        GetElemMethod => w.u8(34),
        SetElem => w.u8(35),
        DeleteProp(v) => {
            w.u8(36);
            w.u32(v);
        }
        DeleteElem => w.u8(37),
        In => w.u8(38),
        ToPropertyKey => w.u8(39),
        LoadHome => w.u8(40),
        GetSuper(v) => {
            w.u8(41);
            w.u32(v);
        }
        GetSuperElem => w.u8(42),
        SetSuper(v) => {
            w.u8(43);
            w.u32(v);
        }
        SetSuperElem => w.u8(44),
        GetPrivate => w.u8(45),
        SetPrivate => w.u8(46),
        DefinePrivate(v) => {
            w.u8(47);
            w.u8(v);
        }
        HasPrivate => w.u8(48),
        NewPrivateName(v) => {
            w.u8(49);
            w.u32(v);
        }
        Add => w.u8(50),
        Sub => w.u8(51),
        Mul => w.u8(52),
        Div => w.u8(53),
        Rem => w.u8(54),
        Exp => w.u8(55),
        Shl => w.u8(56),
        Shr => w.u8(57),
        UShr => w.u8(58),
        BitAnd => w.u8(59),
        BitOr => w.u8(60),
        BitXor => w.u8(61),
        Eq => w.u8(62),
        Ne => w.u8(63),
        StrictEq => w.u8(64),
        StrictNe => w.u8(65),
        Lt => w.u8(66),
        Gt => w.u8(67),
        Le => w.u8(68),
        Ge => w.u8(69),
        InstanceOf => w.u8(70),
        Neg => w.u8(71),
        Plus => w.u8(72),
        Not => w.u8(73),
        BitNot => w.u8(74),
        Typeof => w.u8(75),
        Inc => w.u8(76),
        Dec => w.u8(77),
        ToNumeric => w.u8(78),
        ToStr => w.u8(79),
        RequireObjectCoercible => w.u8(80),
        Jump(v) => {
            w.u8(81);
            w.u32(v);
        }
        JumpIfTrue(v) => {
            w.u8(82);
            w.u32(v);
        }
        JumpIfFalse(v) => {
            w.u8(83);
            w.u32(v);
        }
        JumpIfTrueKeep(v) => {
            w.u8(84);
            w.u32(v);
        }
        JumpIfFalseKeep(v) => {
            w.u8(85);
            w.u32(v);
        }
        JumpIfNotNullish(v) => {
            w.u8(86);
            w.u32(v);
        }
        JumpIfNotNullishKeep(v) => {
            w.u8(87);
            w.u32(v);
        }
        JumpIfNotUndefined(v) => {
            w.u8(88);
            w.u32(v);
        }
        JumpIfNot(a, b) => {
            w.u8(89);
            w.u8(a);
            w.u32(b);
        }
        JumpIfCmp(a, b) => {
            w.u8(90);
            w.u8(a);
            w.u32(b);
        }
        IncReg(v) => {
            w.u8(91);
            w.u32(v);
        }
        DecReg(v) => {
            w.u8(92);
            w.u32(v);
        }
        Call(v) => {
            w.u8(93);
            w.u32(v);
        }
        New(v) => {
            w.u8(94);
            w.u32(v);
        }
        CallSpread => w.u8(95),
        NewSpread => w.u8(96),
        SuperCall(v) => {
            w.u8(97);
            w.u32(v);
        }
        SuperCallSpread => w.u8(98),
        SuperBind => w.u8(99),
        Return => w.u8(100),
        Throw => w.u8(101),
        NewObject => w.u8(102),
        NewArray(v) => {
            w.u8(103);
            w.u32(v);
        }
        ArrayPush => w.u8(104),
        ArrayHole => w.u8(105),
        ArraySpread => w.u8(106),
        DefineField(v) => {
            w.u8(107);
            w.u32(v);
        }
        DefineFieldComputed => w.u8(108),
        DefineMethod(a, b) => {
            w.u8(109);
            w.u32(a);
            w.u8(b);
        }
        DefineMethodComputed(v) => {
            w.u8(110);
            w.u8(v);
        }
        CopyProps => w.u8(111),
        SetProtoLit => w.u8(112),
        ObjectRest => w.u8(113),
        TemplateObject(v) => {
            w.u8(114);
            w.u32(v);
        }
        Closure(v) => {
            w.u8(115);
            w.u32(v);
        }
        CreateClass(v) => {
            w.u8(116);
            w.u32(v);
        }
        DefineClassField(v) => {
            w.u8(117);
            w.u8(v);
        }
        InitFields => w.u8(118),
        SetHome => w.u8(119),
        Callee => w.u8(120),
        This => w.u8(121),
        NewTarget => w.u8(122),
        GetIterator => w.u8(123),
        IterNext(v) => {
            w.u8(124);
            w.u32(v);
        }
        IterStep(v) => {
            w.u8(125);
            w.u32(v);
        }
        IterRest(v) => {
            w.u8(126);
            w.u32(v);
        }
        IterClose(v) => {
            w.u8(127);
            w.u32(v);
        }
        IterCloseQuiet(v) => {
            w.u8(128);
            w.u32(v);
        }
        ForInStart => w.u8(129),
        ForInNext(v) => {
            w.u8(130);
            w.u32(v);
        }
        TryStart(v) => {
            w.u8(131);
            w.u32(v);
        }
        TryEnd => w.u8(132),
        ThrowError(a, b) => {
            w.u8(133);
            w.u8(a);
            w.u32(b);
        }
        InitialYield(v) => {
            w.u8(134);
            w.u8(v);
        }
        Yield(v) => {
            w.u8(135);
            w.u32(v);
        }
        Await => w.u8(136),
        YieldDelegate(v) => {
            w.u8(137);
            w.u32(v);
        }
        AsyncDelegateCall(v) => {
            w.u8(138);
            w.u32(v);
        }
        AsyncDelegateStep(v) => {
            w.u8(139);
            w.u32(v);
        }
        GetAsyncIterator => w.u8(140),
        CallIterNext(v) => {
            w.u8(141);
            w.u32(v);
        }
        IterResultUnpack(v) => {
            w.u8(142);
            w.u32(v);
        }
        AsyncCloseCall(v) => {
            w.u8(143);
            w.u32(v);
        }
        RegExp(v) => {
            w.u8(144);
            w.u32(v);
        }
        BigInt(v) => {
            w.u8(145);
            w.u32(v);
        }
        ImportMeta => w.u8(146),
        DynamicImport => w.u8(147),
        GetImport(v) => {
            w.u8(148);
            w.u32(v);
        }
        EnterWith => w.u8(149),
        WithHas(v) => {
            w.u8(150);
            w.u32(v);
        }
        DirectEval(v) => {
            w.u8(151);
            w.u32(v);
        }
        SuperParent => w.u8(152),
        SuperFields => w.u8(153),
        SyncThis(a, b) => {
            w.u8(154);
            w.u16(a);
            w.u16(b);
        }
        // Código do depurador não vai para o cache (`can_cache_and_compile`).
        Debug(_) => w.u8(255),
    }
}

fn decode_op(r: &mut Reader<'_>) -> Option<Op> {
    use Op::*;
    Some(match r.u8()? {
        0 => Undef,
        1 => Null,
        2 => True,
        3 => False,
        4 => Empty,
        5 => Int(r.i32()?),
        6 => Num(r.u32()?),
        7 => Str(r.u32()?),
        8 => Pop,
        9 => Dup,
        10 => Dup2,
        11 => Dup3,
        12 => Swap,
        13 => Rot3,
        14 => Rot4,
        15 => GetReg(r.u32()?),
        16 => SetReg(r.u32()?),
        17 => GetEnv(r.u16()?, r.u16()?),
        18 => SetEnv(r.u16()?, r.u16()?),
        19 => PushEnv(r.u32()?),
        20 => PopEnv,
        21 => CopyEnv,
        22 => CheckTdz(r.u32()?),
        23 => ThrowConst(r.u32()?),
        24 => GetGlobal(r.u32()?),
        25 => TypeofGlobal(r.u32()?),
        26 => SetGlobal(r.u32()?),
        27 => InitGlobalLex(r.u32()?),
        28 => DeleteGlobal(r.u32()?),
        29 => DeclareGlobals(r.u32()?),
        30 => GetProp(r.u32()?),
        31 => GetMethod(r.u32()?),
        32 => SetProp(r.u32()?),
        33 => GetElem,
        34 => GetElemMethod,
        35 => SetElem,
        36 => DeleteProp(r.u32()?),
        37 => DeleteElem,
        38 => In,
        39 => ToPropertyKey,
        40 => LoadHome,
        41 => GetSuper(r.u32()?),
        42 => GetSuperElem,
        43 => SetSuper(r.u32()?),
        44 => SetSuperElem,
        45 => GetPrivate,
        46 => SetPrivate,
        47 => DefinePrivate(r.u8()?),
        48 => HasPrivate,
        49 => NewPrivateName(r.u32()?),
        50 => Add,
        51 => Sub,
        52 => Mul,
        53 => Div,
        54 => Rem,
        55 => Exp,
        56 => Shl,
        57 => Shr,
        58 => UShr,
        59 => BitAnd,
        60 => BitOr,
        61 => BitXor,
        62 => Eq,
        63 => Ne,
        64 => StrictEq,
        65 => StrictNe,
        66 => Lt,
        67 => Gt,
        68 => Le,
        69 => Ge,
        70 => InstanceOf,
        71 => Neg,
        72 => Plus,
        73 => Not,
        74 => BitNot,
        75 => Typeof,
        76 => Inc,
        77 => Dec,
        78 => ToNumeric,
        79 => ToStr,
        80 => RequireObjectCoercible,
        81 => Jump(r.u32()?),
        82 => JumpIfTrue(r.u32()?),
        83 => JumpIfFalse(r.u32()?),
        84 => JumpIfTrueKeep(r.u32()?),
        85 => JumpIfFalseKeep(r.u32()?),
        86 => JumpIfNotNullish(r.u32()?),
        87 => JumpIfNotNullishKeep(r.u32()?),
        88 => JumpIfNotUndefined(r.u32()?),
        89 => JumpIfNot(r.u8()?, r.u32()?),
        90 => JumpIfCmp(r.u8()?, r.u32()?),
        91 => IncReg(r.u32()?),
        92 => DecReg(r.u32()?),
        93 => Call(r.u32()?),
        94 => New(r.u32()?),
        95 => CallSpread,
        96 => NewSpread,
        97 => SuperCall(r.u32()?),
        98 => SuperCallSpread,
        99 => SuperBind,
        100 => Return,
        101 => Throw,
        102 => NewObject,
        103 => NewArray(r.u32()?),
        104 => ArrayPush,
        105 => ArrayHole,
        106 => ArraySpread,
        107 => DefineField(r.u32()?),
        108 => DefineFieldComputed,
        109 => DefineMethod(r.u32()?, r.u8()?),
        110 => DefineMethodComputed(r.u8()?),
        111 => CopyProps,
        112 => SetProtoLit,
        113 => ObjectRest,
        114 => TemplateObject(r.u32()?),
        115 => Closure(r.u32()?),
        116 => CreateClass(r.u32()?),
        117 => DefineClassField(r.u8()?),
        118 => InitFields,
        119 => SetHome,
        120 => Callee,
        121 => This,
        122 => NewTarget,
        123 => GetIterator,
        124 => IterNext(r.u32()?),
        125 => IterStep(r.u32()?),
        126 => IterRest(r.u32()?),
        127 => IterClose(r.u32()?),
        128 => IterCloseQuiet(r.u32()?),
        129 => ForInStart,
        130 => ForInNext(r.u32()?),
        131 => TryStart(r.u32()?),
        132 => TryEnd,
        133 => ThrowError(r.u8()?, r.u32()?),
        134 => InitialYield(r.u8()?),
        135 => Yield(r.u32()?),
        136 => Await,
        137 => YieldDelegate(r.u32()?),
        138 => AsyncDelegateCall(r.u32()?),
        139 => AsyncDelegateStep(r.u32()?),
        140 => GetAsyncIterator,
        141 => CallIterNext(r.u32()?),
        142 => IterResultUnpack(r.u32()?),
        143 => AsyncCloseCall(r.u32()?),
        144 => RegExp(r.u32()?),
        145 => BigInt(r.u32()?),
        146 => ImportMeta,
        147 => DynamicImport,
        148 => GetImport(r.u32()?),
        149 => EnterWith,
        150 => WithHas(r.u32()?),
        151 => DirectEval(r.u32()?),
        152 => SuperParent,
        153 => SuperFields,
        154 => SyncThis(r.u16()?, r.u16()?),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vm::Runtime;
    use crate::Value;

    #[test]
    fn bytecode_cache_roundtrip_runs_identically() {
        let mut rt = Runtime::new();
        let src = "function add(a, b) { return a + b; }\n\
                   var total = 0;\n\
                   for (var i = 1; i <= 10; i++) total = add(total, i);\n\
                   total;";
        let code = rt.compile_script(src, "test.js").unwrap();
        let mut count = 0;
        assert!(can_cache_and_compile(&mut rt.heap, &code, &mut count));
        let blob = encode_blob(&rt.heap, &code).expect("encode");

        let mut rt2 = Runtime::new();
        let script = Rc::new(ScriptInfo::new("test.js", Rc::from(src)));
        let decoded = decode_blob(&blob, &mut rt2.heap, script).expect("decode");
        let val = rt2.run_code(decoded).unwrap();
        assert_eq!(val.as_number(), Some(55.0));
    }

    #[test]
    fn embedded_bytecode_reads_functions_when_called() {
        const SRC: &str = "(function outer(k) {\n\
              const re = /a+/g;\n\
              class P { #v = k; get v() { return this.#v; } static of(x) { return new P(x); } }\n\
              function* gen() { yield 1; yield* [2, 3]; }\n\
              const deep = () => () => [...gen()].reduce((a, b) => a + b, new P().v);\n\
              function unused() { return `não ${k}`; }\n\
              return [deep()(), 'baab'.replace(re, 'x'), unused.toString().length,\n\
                      `é ${k}`, unused.name, outer.length].join('|');\n\
            })(10)";
        let blob = Runtime::new()
            .compile_ready(SRC, "rush:teste.js")
            .ok()
            .flatten()
            .expect("compila");
        let blob: &'static [u8] = Box::leak(blob.into_boxed_slice());
        let show = |v: Result<Value, crate::JsError>, rt: &mut Runtime| {
            let v = v.unwrap_or_else(|e| panic!("{e}"));
            rt.display(v)
        };
        let mut a = Runtime::new();
        let want = a.eval_script(SRC, "rush:teste.js");
        let want = show(want, &mut a);
        let mut b = Runtime::new();
        // Duas vezes: nada do bytecode fica preso ao primeiro uso.
        for _ in 0..2 {
            let got = b.eval_ready(SRC, "rush:teste.js", blob);
            assert_eq!(show(got, &mut b), want);
            b.gc();
        }
        assert!(want.starts_with("16|bxb|"), "{want}");
        // Bytecode de outra versão: cai no texto.
        let mut c = Runtime::new();
        let got = c.eval_ready(SRC, "rush:teste.js", b"RUSHBC00");
        assert_eq!(show(got, &mut c), want);
    }
}
