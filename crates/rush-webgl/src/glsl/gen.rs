//! Análise semântica e geração de código (GLSL ES → [`vm::Program`]).
//!
//! Uma passada só: cada expressão é verificada (tipos, conversões — o
//! GLSL ES não tem conversão implícita —, l-values, constância) e já vira
//! operações escalares. Funções do usuário são embutidas no ponto da
//! chamada (o GLSL ES proíbe recursão), então o programa final é um bloco
//! estruturado só. Funções que `main` não alcança são verificadas numa
//! passada "a seco", para que os erros apareçam no log mesmo assim.
//!
//! Registradores: constantes, variáveis e temporários são numerados em
//! regiões separadas durante a geração e relocados no fim
//! (`[constantes][variáveis][temporários]`). Temporários são liberados ao
//! fim de cada comando.

use std::collections::HashMap;
use std::rc::Rc;

use super::parse::*;
use super::ty::{builtin_type, Base, SamplerTy, StructTy, Ty};
use super::vm::{self, Code, Dim, Lod, Node, Op, Program, TexOp};

const R_VAR: u32 = 0;
const R_TMP: u32 = 1 << 30;
const R_CONST: u32 = 2 << 30;
const R_MASK: u32 = 3 << 30;

/// Estágio do shader.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Vertex,
    Fragment,
}

/// Limites expostos ao GLSL (`gl_Max*`) e ao `getParameter`.
pub mod limits {
    pub const MAX_VERTEX_ATTRIBS: u32 = 16;
    pub const MAX_VERTEX_UNIFORM_VECTORS: u32 = 1024;
    pub const MAX_FRAGMENT_UNIFORM_VECTORS: u32 = 1024;
    pub const MAX_VARYING_VECTORS: u32 = 15;
    pub const MAX_TEXTURE_IMAGE_UNITS: u32 = 16;
    pub const MAX_VERTEX_TEXTURE_IMAGE_UNITS: u32 = 16;
    pub const MAX_COMBINED_TEXTURE_IMAGE_UNITS: u32 = 32;
    pub const MAX_DRAW_BUFFERS: u32 = 8;
    pub const MAX_VERTEX_OUTPUT_VECTORS: u32 = 16;
    pub const MAX_FRAGMENT_INPUT_VECTORS: u32 = 15;
    pub const MIN_PROGRAM_TEXEL_OFFSET: i32 = -8;
    pub const MAX_PROGRAM_TEXEL_OFFSET: i32 = 7;
}

/// Opções de compilação vindas do contexto.
#[derive(Clone, Debug)]
pub struct Options {
    pub stage: Stage,
    /// Extensões WebGL habilitadas que mexem no GLSL
    /// (`OES_standard_derivatives`, `EXT_frag_depth`, `EXT_shader_texture_lod`,
    /// `WEBGL_draw_buffers`).
    pub extensions: Vec<String>,
    /// Contexto WebGL 2 (aceita `#version 300 es`).
    pub webgl2: bool,
}

/// Variável de interface (atributo, varying, saída).
#[derive(Clone, Debug)]
pub struct IoVar {
    pub name: Rc<str>,
    pub ty: Ty,
    pub reg: u32,
    pub prec: Option<Prec>,
    pub flat: bool,
    pub location: Option<u32>,
    pub used: bool,
    pub invariant: bool,
}

/// Uniform declarado (já achatado por bloco; structs ficam inteiras).
#[derive(Clone, Debug)]
pub struct UniformVar {
    pub name: Rc<str>,
    pub ty: Ty,
    pub reg: u32,
    pub prec: Option<Prec>,
    pub used: bool,
    /// Índice do bloco (uniform buffer) e deslocamento std140 em bytes.
    pub block: Option<usize>,
    pub offset: u32,
}

#[derive(Clone, Debug)]
pub struct BlockInfo {
    pub name: Rc<str>,
    pub inst: Option<Rc<str>>,
    /// Tamanho std140 em bytes.
    pub size: u32,
    pub binding: Option<u32>,
    pub used: bool,
}

/// Registradores dos embutidos usados.
#[derive(Clone, Debug, Default)]
pub struct Builtins {
    pub position: Option<u32>,
    pub point_size: Option<u32>,
    pub vertex_id: Option<u32>,
    pub instance_id: Option<u32>,
    pub frag_coord: Option<u32>,
    pub front_facing: Option<u32>,
    pub point_coord: Option<u32>,
    pub frag_color: Option<u32>,
    pub frag_data: Option<u32>,
    pub frag_depth: Option<u32>,
    /// `gl_DepthRange` (near, far, diff).
    pub depth_range: Option<u32>,
}

/// Shader compilado.
#[derive(Clone, Debug)]
pub struct Compiled {
    pub version: u32,
    pub stage: Stage,
    pub prog: Program,
    pub uniforms: Vec<UniformVar>,
    pub blocks: Vec<BlockInfo>,
    pub inputs: Vec<IoVar>,
    pub outputs: Vec<IoVar>,
    pub builtins: Builtins,
    pub warnings: String,
}

type R<T> = Result<T, String>;

fn e<T>(line: u32, msg: impl AsRef<str>) -> R<T> {
    Err(format!("ERROR: 0:{line}: {}", msg.as_ref()))
}

#[derive(Clone, Debug)]
struct Val {
    ty: Ty,
    r: Vec<u32>,
    konst: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VarKind {
    Local,
    Global,
    Uniform(usize),
    Input(usize),
    Output(usize),
    Builtin,
}

#[derive(Clone, Debug)]
enum Sym {
    Var {
        ty: Ty,
        regs: Vec<u32>,
        konst: bool,
        ro: bool,
        kind: VarKind,
    },
    /// Instância de bloco de uniforms.
    Block(usize),
}

#[derive(Clone, Debug)]
enum PlaceKind {
    Regs(Vec<u32>),
    Idx {
        base: u32,
        idx: u32,
        len: u32,
        stride: u32,
        offs: Vec<u32>,
    },
}

#[derive(Clone, Debug)]
struct Place {
    ty: Ty,
    kind: PlaceKind,
}

struct FuncEntry {
    params: Vec<(Ty, Storage)>,
    ret: Ty,
    def: Option<Rc<FuncDef>>,
}

struct Gen {
    version: u32,
    stage: Stage,
    opts: Options,
    exts: Vec<String>,
    blocks_out: Vec<Vec<Node>>,
    nvar: u32,
    ntmp: u32,
    max_tmp: u32,
    consts: Vec<u32>,
    const_map: HashMap<u32, u32>,
    tex: Vec<TexOp>,
    scopes: Vec<HashMap<Rc<str>, Sym>>,
    structs: Vec<HashMap<Rc<str>, Rc<StructTy>>>,
    next_struct: u32,
    funcs: HashMap<Rc<str>, Vec<FuncEntry>>,
    call_stack: Vec<Rc<str>>,
    ret_stack: Vec<(Ty, Vec<u32>)>,
    /// Profundidade de laços (para `break`/`continue`) e de `switch`.
    loop_depth: u32,
    switch_depth: u32,
    /// Precisão padrão por escopo (float, int).
    prec: Vec<(Option<Prec>, Option<Prec>)>,
    prologue: Vec<Node>,
    uniforms: Vec<UniformVar>,
    blocks: Vec<BlockInfo>,
    inputs: Vec<IoVar>,
    outputs: Vec<IoVar>,
    builtins: Builtins,
    warnings: Vec<String>,
    dry: bool,
}

/// Compila o texto de um shader.
pub fn compile(src: &str, opts: &Options) -> Result<Compiled, String> {
    let toks = super::lex::lex(src).map_err(|(l, m)| format!("ERROR: 0:{l}: {m}\n"))?;
    let shader_exts = shader_extension_names(opts);
    let names: Vec<&str> = shader_exts.iter().map(|s| s.as_str()).collect();
    let pp = super::pp::preprocess(
        toks,
        &super::pp::PpOptions {
            fragment: opts.stage == Stage::Fragment,
            extensions: &names,
        },
    )
    .map_err(|(l, m)| format!("ERROR: 0:{l}: {m}\n"))?;
    if pp.version == 300 && !opts.webgl2 {
        return Err("ERROR: 0:1: '300' : version number not supported\n".into());
    }
    let mut ps = Parser::new(pp.tokens, pp.version);
    let unit = ps
        .translation_unit()
        .map_err(|(l, m)| format!("ERROR: 0:{l}: {m}\n"))?;
    let mut g = Gen::new(pp.version, opts.clone());
    g.exts = pp
        .extensions
        .iter()
        .filter(|(_, b)| *b != super::pp::ExtBehavior::Disable)
        .map(|(n, _)| n.clone())
        .collect();
    g.warnings.extend(pp.warnings);
    g.unit(&unit).map_err(|m| format!("{m}\n"))?;
    let mut warnings = g.warnings.join("\n");
    if !warnings.is_empty() {
        warnings.push('\n');
    }
    let prog = g.finish();
    Ok(Compiled {
        version: pp.version,
        stage: opts.stage,
        prog,
        uniforms: g.uniforms,
        blocks: g.blocks,
        inputs: g.inputs,
        outputs: g.outputs,
        builtins: g.builtins,
        warnings,
    })
}

/// Macros de extensão do GLSL definidas pelas extensões WebGL habilitadas.
fn shader_extension_names(opts: &Options) -> Vec<String> {
    let mut v = Vec::new();
    for e in &opts.extensions {
        let n = match e.as_str() {
            "OES_standard_derivatives" if opts.stage == Stage::Fragment => {
                "GL_OES_standard_derivatives"
            }
            "EXT_frag_depth" if opts.stage == Stage::Fragment => "GL_EXT_frag_depth",
            "EXT_shader_texture_lod" if opts.stage == Stage::Fragment => {
                "GL_EXT_shader_texture_lod"
            }
            "WEBGL_draw_buffers" if opts.stage == Stage::Fragment => "GL_EXT_draw_buffers",
            _ => continue,
        };
        v.push(n.to_string());
    }
    v
}

fn has_side_effects(x: &Expr) -> bool {
    match &x.kind {
        ExprKind::Assign(..) => true,
        ExprKind::Unary(op, a) => {
            matches!(op, Un::PreInc | Un::PreDec | Un::PostInc | Un::PostDec) || has_side_effects(a)
        }
        ExprKind::Binary(_, a, b) | ExprKind::Comma(a, b) | ExprKind::Index(a, b) => {
            has_side_effects(a) || has_side_effects(b)
        }
        ExprKind::Ternary(a, b, c) => {
            has_side_effects(a) || has_side_effects(b) || has_side_effects(c)
        }
        ExprKind::Call { name, args, .. } => {
            // Funções do usuário podem mexer em globais.
            builtin_type(name, 300).is_none() && !is_builtin_fn(name)
                || args.iter().any(has_side_effects)
        }
        ExprKind::Field(a, _) | ExprKind::Length(a) => has_side_effects(a),
        _ => false,
    }
}

fn is_builtin_fn(n: &str) -> bool {
    matches!(
        n,
        "radians"
            | "degrees"
            | "sin"
            | "cos"
            | "tan"
            | "asin"
            | "acos"
            | "atan"
            | "sinh"
            | "cosh"
            | "tanh"
            | "asinh"
            | "acosh"
            | "atanh"
            | "pow"
            | "exp"
            | "log"
            | "exp2"
            | "log2"
            | "sqrt"
            | "inversesqrt"
            | "abs"
            | "sign"
            | "floor"
            | "trunc"
            | "round"
            | "roundEven"
            | "ceil"
            | "fract"
            | "mod"
            | "min"
            | "max"
            | "clamp"
            | "mix"
            | "step"
            | "smoothstep"
            | "isnan"
            | "isinf"
            | "length"
            | "distance"
            | "dot"
            | "cross"
            | "normalize"
            | "faceforward"
            | "reflect"
            | "refract"
            | "matrixCompMult"
            | "outerProduct"
            | "transpose"
            | "determinant"
            | "inverse"
            | "lessThan"
            | "lessThanEqual"
            | "greaterThan"
            | "greaterThanEqual"
            | "equal"
            | "notEqual"
            | "any"
            | "all"
            | "not"
            | "dFdx"
            | "dFdy"
            | "fwidth"
            | "texture2D"
            | "texture2DProj"
            | "texture2DLod"
            | "texture2DProjLod"
            | "textureCube"
            | "textureCubeLod"
            | "texture"
            | "textureProj"
            | "textureLod"
            | "textureOffset"
            | "texelFetch"
            | "texelFetchOffset"
            | "textureProjOffset"
            | "textureLodOffset"
            | "textureProjLod"
            | "textureProjLodOffset"
            | "textureGrad"
            | "textureGradOffset"
            | "textureProjGrad"
            | "textureProjGradOffset"
            | "textureSize"
            | "floatBitsToInt"
            | "floatBitsToUint"
            | "intBitsToFloat"
            | "uintBitsToFloat"
            | "packSnorm2x16"
            | "unpackSnorm2x16"
            | "packUnorm2x16"
            | "unpackUnorm2x16"
            | "packHalf2x16"
            | "unpackHalf2x16"
            | "texture2DLodEXT"
            | "texture2DProjLodEXT"
            | "textureCubeLodEXT"
            | "texture2DGradEXT"
            | "texture2DProjGradEXT"
            | "textureCubeGradEXT"
            | "modf"
    )
}

fn swizzle_index(c: char) -> Option<(u8, u32)> {
    Some(match c {
        'x' => (0, 0),
        'y' => (0, 1),
        'z' => (0, 2),
        'w' => (0, 3),
        'r' => (1, 0),
        'g' => (1, 1),
        'b' => (1, 2),
        'a' => (1, 3),
        's' => (2, 0),
        't' => (2, 1),
        'p' => (2, 2),
        'q' => (2, 3),
        _ => return None,
    })
}

impl Gen {
    fn new(version: u32, opts: Options) -> Gen {
        let stage = opts.stage;
        let default_prec = if stage == Stage::Vertex {
            (Some(Prec::High), Some(Prec::High))
        } else {
            (None, Some(Prec::Medium))
        };
        Gen {
            version,
            stage,
            opts,
            exts: Vec::new(),
            blocks_out: vec![Vec::new()],
            nvar: 0,
            ntmp: 0,
            max_tmp: 0,
            consts: Vec::new(),
            const_map: HashMap::new(),
            tex: Vec::new(),
            scopes: vec![HashMap::new(), HashMap::new()],
            structs: vec![HashMap::new()],
            next_struct: 1,
            funcs: HashMap::new(),
            call_stack: Vec::new(),
            ret_stack: Vec::new(),
            loop_depth: 0,
            switch_depth: 0,
            prec: vec![default_prec],
            prologue: Vec::new(),
            uniforms: Vec::new(),
            blocks: Vec::new(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            builtins: Builtins::default(),
            warnings: Vec::new(),
            dry: false,
        }
    }

    fn ext_on(&self, glsl_name: &str) -> bool {
        self.exts.iter().any(|e| e == glsl_name)
    }

    // ------------------------------------------------- registradores

    fn var_regs(&mut self, n: u32) -> Vec<u32> {
        let b = self.nvar;
        self.nvar += n;
        (b..b + n).map(|x| x | R_VAR).collect()
    }

    fn tmp(&mut self) -> u32 {
        let t = self.ntmp;
        self.ntmp += 1;
        self.max_tmp = self.max_tmp.max(self.ntmp);
        t | R_TMP
    }

    fn tmps(&mut self, n: u32) -> Vec<u32> {
        (0..n).map(|_| self.tmp()).collect()
    }

    fn konst(&mut self, bits: u32) -> u32 {
        if let Some(&r) = self.const_map.get(&bits) {
            return r;
        }
        let r = self.consts.len() as u32 | R_CONST;
        self.consts.push(bits);
        self.const_map.insert(bits, r);
        r
    }

    fn kf(&mut self, v: f32) -> u32 {
        self.konst(v.to_bits())
    }

    fn cval(&self, r: u32) -> Option<u32> {
        (r & R_MASK == R_CONST).then(|| self.consts[(r & !R_MASK) as usize])
    }

    fn emit(&mut self, code: Code, d: u32, a: u32, b: u32, c: u32) {
        let cur = self.blocks_out.last_mut().unwrap();
        let op = Op { code, d, a, b, c };
        if let Some(Node::Ops(v)) = cur.last_mut() {
            v.push(op);
        } else {
            cur.push(Node::Ops(vec![op]));
        }
    }

    fn push_node(&mut self, n: Node) {
        self.blocks_out.last_mut().unwrap().push(n);
    }

    fn begin(&mut self) {
        self.blocks_out.push(Vec::new());
    }

    fn end(&mut self) -> Vec<Node> {
        self.blocks_out.pop().unwrap()
    }

    fn op(&mut self, code: Code, a: u32, b: u32, c: u32) -> u32 {
        if let (Some(x), Some(y), Some(z)) = (
            self.cval(a),
            if b == u32::MAX { Some(0) } else { self.cval(b) },
            if c == u32::MAX { Some(0) } else { self.cval(c) },
        ) {
            if let Some(v) = vm::fold(code, x, y, z) {
                return self.konst(v);
            }
        }
        let d = self.tmp();
        let fix = |r: u32| if r == u32::MAX { a } else { r };
        self.emit(code, d, a, fix(b), fix(c));
        d
    }

    fn op1(&mut self, code: Code, a: u32) -> u32 {
        self.op(code, a, u32::MAX, u32::MAX)
    }

    fn op2(&mut self, code: Code, a: u32, b: u32) -> u32 {
        self.op(code, a, b, u32::MAX)
    }

    fn finish(&mut self) -> Program {
        let nc = self.consts.len() as u32;
        let nv = self.nvar;
        let reloc = |r: u32| -> u32 {
            match r & R_MASK {
                R_CONST => r & !R_MASK,
                R_VAR => nc + (r & !R_MASK),
                _ => nc + nv + (r & !R_MASK),
            }
        };
        fn walk(nodes: &mut [Node], f: &dyn Fn(u32) -> u32) {
            for n in nodes {
                match n {
                    Node::Ops(ops) => {
                        for o in ops {
                            o.d = f(o.d);
                            if o.code == Code::Tex {
                                continue;
                            }
                            o.a = f(o.a);
                            o.b = f(o.b);
                            if !matches!(o.code, Code::LoadIdx | Code::StoreIdx) {
                                o.c = f(o.c);
                            }
                        }
                    }
                    Node::If { cond, then, els } => {
                        *cond = f(*cond);
                        walk(then, f);
                        walk(els, f);
                    }
                    Node::Loop {
                        pre,
                        cond,
                        body,
                        step,
                        ..
                    } => {
                        if let Some(c) = cond {
                            *c = f(*c);
                        }
                        walk(pre, f);
                        walk(body, f);
                        walk(step, f);
                    }
                    Node::Func(b) => walk(b, f),
                    _ => {}
                }
            }
        }
        let mut nodes = std::mem::take(&mut self.blocks_out[0]);
        walk(&mut nodes, &reloc);
        let mut tex = std::mem::take(&mut self.tex);
        for t in &mut tex {
            t.unit = reloc(t.unit);
            for c in &mut t.coord {
                *c = reloc(*c);
            }
            match &mut t.lod {
                Lod::Bias(r) | Lod::Explicit(r) => *r = reloc(*r),
                Lod::Grad(a, b) => {
                    for r in a.iter_mut().chain(b.iter_mut()) {
                        *r = reloc(*r);
                    }
                }
                Lod::Implicit => {}
            }
            if let Some(c) = &mut t.compare {
                *c = reloc(*c);
            }
        }
        for u in &mut self.uniforms {
            u.reg = reloc(u.reg);
        }
        for v in self.inputs.iter_mut().chain(self.outputs.iter_mut()) {
            v.reg = reloc(v.reg);
        }
        let b = &mut self.builtins;
        for r in [
            &mut b.position,
            &mut b.point_size,
            &mut b.vertex_id,
            &mut b.instance_id,
            &mut b.frag_coord,
            &mut b.front_facing,
            &mut b.point_coord,
            &mut b.frag_color,
            &mut b.frag_data,
            &mut b.frag_depth,
            &mut b.depth_range,
        ]
        .into_iter()
        .flatten()
        {
            *r = reloc(*r);
        }
        Program {
            nodes,
            nregs: (nc + nv + self.max_tmp) as usize,
            consts: self
                .consts
                .iter()
                .enumerate()
                .map(|(i, &v)| (i as u32, v))
                .collect(),
            tex,
        }
    }

    // ------------------------------------------------- escopos

    fn lookup(&self, name: &str) -> Option<&Sym> {
        self.scopes.iter().rev().find_map(|s| s.get(name))
    }

    fn declare(&mut self, name: Rc<str>, sym: Sym, line: u32) -> R<()> {
        let sc = self.scopes.last_mut().unwrap();
        if sc.contains_key(&name) {
            return e(line, format!("'{name}' : redefinition"));
        }
        // Em GLSL ES, uma variável local não pode reusar o nome de uma
        // função no mesmo escopo (o global).
        if self.scopes.len() == 2 && self.funcs.contains_key(&name) {
            return e(line, format!("'{name}' : redefinition"));
        }
        self.scopes.last_mut().unwrap().insert(name, sym);
        Ok(())
    }

    fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
        self.structs.push(HashMap::new());
        let top = *self.prec.last().unwrap();
        self.prec.push(top);
    }

    fn pop_scope(&mut self) {
        self.scopes.pop();
        self.structs.pop();
        self.prec.pop();
    }

    fn find_struct(&self, n: &str) -> Option<Rc<StructTy>> {
        self.structs.iter().rev().find_map(|s| s.get(n).cloned())
    }

    // ------------------------------------------------- tipos

    fn resolve_spec(&mut self, spec: &TypeSpec, line: u32) -> R<Ty> {
        match spec {
            TypeSpec::Name(n) => {
                if let Some(t) = builtin_type(n, self.version) {
                    return Ok(t);
                }
                if let Some(s) = self.find_struct(n) {
                    return Ok(Ty::Struct(s));
                }
                e(line, format!("'{n}' : no matching type"))
            }
            TypeSpec::Struct(sd) => {
                let mut fields: Vec<(Rc<str>, Ty)> = Vec::new();
                for (ft, names) in &sd.fields {
                    let base = self.resolve_spec(&ft.spec, ft.line)?;
                    let base = self.apply_array(base, ft.array.as_ref(), ft.line)?;
                    if matches!(base, Ty::Void) {
                        return e(ft.line, "'void' : illegal use of type 'void'");
                    }
                    if self.version < 300
                        && matches!(base, Ty::Struct(_))
                        && matches!(&ft.spec, TypeSpec::Struct(_))
                    {
                        return e(
                            ft.line,
                            "'struct' : embedded struct definitions are not allowed",
                        );
                    }
                    for (n, arr, l) in names {
                        if fields.iter().any(|(f, _)| f == n) {
                            return e(*l, format!("'{n}' : duplicate field name in structure"));
                        }
                        let t = self.apply_array(base.clone(), arr.as_ref(), *l)?;
                        if matches!(t, Ty::Array(_, 0)) {
                            return e(*l, format!("'{n}' : unsized array in struct"));
                        }
                        fields.push((n.clone(), t));
                    }
                }
                let id = self.next_struct;
                self.next_struct += 1;
                let name: Rc<str> = sd
                    .name
                    .clone()
                    .unwrap_or_else(|| format!("__anon{id}").into());
                let st = Rc::new(StructTy {
                    name: name.clone(),
                    fields,
                    id,
                });
                if sd.name.is_some() {
                    let top = self.structs.last_mut().unwrap();
                    if top.contains_key(&name) {
                        return e(sd.line, format!("'{name}' : redefinition of struct"));
                    }
                    top.insert(name, st.clone());
                }
                Ok(Ty::Struct(st))
            }
        }
    }

    /// Tamanho constante de array (`None` = sem tamanho).
    fn array_len(&mut self, a: &ArrSize, line: u32) -> R<Option<u32>> {
        match a {
            ArrSize::Unsized => Ok(None),
            ArrSize::Sized(x) => {
                let v = self.expr(x)?;
                if !v.konst || !v.ty.is_scalar() || !v.ty.is_int_like() {
                    return e(
                        line,
                        "'' : array size must be a constant integer expression",
                    );
                }
                let Some(bits) = self.cval(v.r[0]) else {
                    return e(
                        line,
                        "'' : array size must be a constant integer expression",
                    );
                };
                let n = bits as i32;
                if n <= 0 {
                    return e(line, "'' : array size must be greater than zero");
                }
                Ok(Some(n as u32))
            }
        }
    }

    fn apply_array(&mut self, t: Ty, a: Option<&ArrSize>, line: u32) -> R<Ty> {
        let Some(a) = a else { return Ok(t) };
        if matches!(t, Ty::Array(..)) {
            return e(line, "'[' : arrays of arrays are not supported");
        }
        let n = self.array_len(a, line)?;
        Ok(Ty::Array(Rc::new(t), n.unwrap_or(0)))
    }

    fn check_precision(&self, t: &Ty, explicit: Option<Prec>, line: u32) -> R<()> {
        if explicit.is_some() {
            return Ok(());
        }
        let base = match t {
            Ty::Array(x, _) => x.as_ref(),
            x => x,
        };
        if base.base() == Some(Base::Float) && self.prec.last().unwrap().0.is_none() {
            return e(line, "'' : No precision specified for (float)");
        }
        Ok(())
    }

    fn eff_prec(&self, t: &Ty, explicit: Option<Prec>) -> Option<Prec> {
        if explicit.is_some() {
            return explicit;
        }
        let base = match t {
            Ty::Array(x, _) => x.as_ref(),
            x => x,
        };
        match base.base() {
            Some(Base::Float) => self.prec.last().unwrap().0,
            Some(Base::Int | Base::Uint) => self.prec.last().unwrap().1,
            Some(Base::Bool) => None,
            None => match base {
                Ty::Sampler(_) => Some(Prec::Low),
                _ => None,
            },
        }
    }

    // ------------------------------------------------- unidade

    fn unit(&mut self, unit: &[Ext]) -> R<()> {
        self.declare_builtins();
        let mut main: Option<Rc<FuncDef>> = None;
        for ext in unit {
            match ext {
                Ext::Precision(p, t, line) => self.precision(*p, t, *line)?,
                Ext::Decl(d) => self.global_decl(d)?,
                Ext::Block(b) => self.uniform_block(b)?,
                Ext::Proto(p) => {
                    self.register_func(p, None)?;
                }
                Ext::Func(f) => {
                    self.register_func(&f.proto, Some(f.clone()))?;
                    if &*f.proto.name == "main" {
                        if !f.proto.params.is_empty()
                            || !matches!(&f.proto.ret.spec, TypeSpec::Name(n) if &**n == "void")
                        {
                            return e(f.proto.line, "'main' : function cannot take any parameter(s) and must return void");
                        }
                        main = Some(f.clone());
                    }
                    // Verificação a seco.
                    self.dry_run(f)?;
                }
                Ext::Invariant(names, line) => {
                    for n in names {
                        let ok = matches!(
                            self.lookup(n),
                            Some(Sym::Var {
                                kind: VarKind::Output(_) | VarKind::Builtin,
                                ..
                            })
                        );
                        if !ok {
                            return e(
                                *line,
                                format!("'{n}' : undeclared identifier or not an output"),
                            );
                        }
                    }
                }
            }
        }
        let Some(main) = main else {
            return e(1, "'' : Missing main()");
        };
        // Geração real: prólogo (inicializadores de globais) + main.
        let pro = std::mem::take(&mut self.prologue);
        for n in pro {
            self.push_node(n);
        }
        self.call_stack.push("main".into());
        self.begin();
        self.push_scope();
        self.stmts(&main.body)?;
        self.pop_scope();
        let body = self.end();
        self.call_stack.pop();
        self.push_node(Node::Func(body));
        // Saídas sem escrita no fragment shader: `gl_FragColor` e `gl_FragData` juntos são erro.
        if self.builtins.frag_color.is_some() && self.builtins.frag_data.is_some() {
            return e(1, "'' : cannot use both gl_FragData and gl_FragColor");
        }
        Ok(())
    }

    fn dry_run(&mut self, f: &Rc<FuncDef>) -> R<()> {
        let save = (self.nvar, self.ntmp, self.tex.len(), self.dry);
        let save_b = self.builtins.clone();
        let save_used: Vec<bool> = self.uniforms.iter().map(|u| u.used).collect();
        let save_in: Vec<bool> = self.inputs.iter().map(|u| u.used).collect();
        let save_out: Vec<bool> = self.outputs.iter().map(|u| u.used).collect();
        let save_blk: Vec<bool> = self.blocks.iter().map(|u| u.used).collect();
        let save_scope0 = self.scopes[0].clone();
        self.dry = true;
        self.begin();
        self.push_scope();
        let mut r: R<()> = Ok(());
        let params: Vec<Param> = f.proto.params.clone();
        let ret = self.resolve_full(&f.proto.ret);
        match ret {
            Err(x) => r = Err(x),
            Ok(rt) => {
                for p in &params {
                    let t = match self.param_type(p) {
                        Ok(t) => t,
                        Err(x) => {
                            r = Err(x);
                            break;
                        }
                    };
                    if let Some(n) = &p.name {
                        let regs = self.var_regs(t.size());
                        let ro = p.ty.qual.storage == Storage::Const;
                        if let Err(x) = self.declare(
                            n.clone(),
                            Sym::Var {
                                ty: t,
                                regs,
                                konst: false,
                                ro,
                                kind: VarKind::Local,
                            },
                            f.proto.line,
                        ) {
                            r = Err(x);
                            break;
                        }
                    }
                }
                if r.is_ok() {
                    let rregs = self.var_regs(rt.size());
                    self.ret_stack.push((rt, rregs));
                    self.call_stack.push(f.proto.name.clone());
                    r = self.stmts_in_scope(&f.body);
                    self.call_stack.pop();
                    self.ret_stack.pop();
                }
            }
        }
        self.pop_scope();
        self.end();
        self.nvar = save.0;
        self.ntmp = save.1;
        self.tex.truncate(save.2);
        self.dry = save.3;
        self.builtins = save_b;
        self.scopes[0] = save_scope0;
        for (u, s) in self.uniforms.iter_mut().zip(save_used) {
            u.used = s;
        }
        for (u, s) in self.inputs.iter_mut().zip(save_in) {
            u.used = s;
        }
        for (u, s) in self.outputs.iter_mut().zip(save_out) {
            u.used = s;
        }
        for (u, s) in self.blocks.iter_mut().zip(save_blk) {
            u.used = s;
        }
        r
    }

    fn stmts_in_scope(&mut self, body: &[Stmt]) -> R<()> {
        // O corpo da função divide o escopo com os parâmetros.
        self.stmts(body)
    }

    fn resolve_full(&mut self, ft: &FullType) -> R<Ty> {
        let t = self.resolve_spec(&ft.spec, ft.line)?;
        self.apply_array(t, ft.array.as_ref(), ft.line)
    }

    fn param_type(&mut self, p: &Param) -> R<Ty> {
        let t = self.resolve_full(&p.ty)?;
        let t = self.apply_array(t, p.array.as_ref(), p.ty.line)?;
        if matches!(t, Ty::Void) {
            return e(p.ty.line, "'void' : illegal use of type 'void'");
        }
        if matches!(t, Ty::Array(_, 0)) {
            return e(p.ty.line, "'[]' : unsized array parameter");
        }
        if !matches!(
            p.ty.qual.storage,
            Storage::None | Storage::Const | Storage::In | Storage::Out | Storage::InOut
        ) {
            return e(p.ty.line, "'' : invalid parameter qualifier");
        }
        if t.contains_sampler() && matches!(p.ty.qual.storage, Storage::Out | Storage::InOut) {
            return e(p.ty.line, "'' : samplers cannot be output parameters");
        }
        self.check_precision(&t, p.ty.prec, p.ty.line)?;
        Ok(t)
    }

    fn register_func(&mut self, p: &FuncProto, def: Option<Rc<FuncDef>>) -> R<()> {
        if builtin_type(&p.name, self.version).is_some() || self.find_struct(&p.name).is_some() {
            return e(
                p.line,
                format!("'{}' : redefinition of a type name", p.name),
            );
        }
        if is_builtin_fn(&p.name) {
            return e(
                p.line,
                format!("'{}' : redefinition of a built-in function", p.name),
            );
        }
        if self.scopes[1].contains_key(&p.name) {
            return e(p.line, format!("'{}' : redefinition", p.name));
        }
        let ret = self.resolve_full(&p.ret)?;
        if !matches!(ret, Ty::Void) {
            self.check_precision(&ret, p.ret.prec, p.line)?;
        }
        if ret.contains_sampler() {
            return e(p.line, "'' : functions cannot return a sampler");
        }
        if matches!(ret, Ty::Array(..)) && self.version < 300 {
            return e(
                p.line,
                "'' : functions cannot return arrays in GLSL ES 1.00",
            );
        }
        let mut params = Vec::new();
        for prm in &p.params {
            params.push((self.param_type(prm)?, prm.ty.qual.storage));
        }
        let list = self.funcs.entry(p.name.clone()).or_default();
        if let Some(ex) = list.iter_mut().find(|f| {
            f.params
                .iter()
                .map(|x| &x.0)
                .eq(params.iter().map(|x| &x.0))
        }) {
            if ex.ret != ret {
                return e(
                    p.line,
                    format!(
                        "'{}' : overloaded functions must have the same return type",
                        p.name
                    ),
                );
            }
            if ex.params.iter().map(|x| x.1).ne(params.iter().map(|x| x.1)) {
                return e(
                    p.line,
                    format!("'{}' : function parameter qualifiers differ", p.name),
                );
            }
            if def.is_some() {
                if ex.def.is_some() {
                    return e(
                        p.line,
                        format!("'{}' : function already has a body", p.name),
                    );
                }
                ex.def = def;
            }
            return Ok(());
        }
        list.push(FuncEntry { params, ret, def });
        Ok(())
    }

    fn precision(&mut self, p: Prec, t: &str, line: u32) -> R<()> {
        let top = self.prec.last_mut().unwrap();
        match t {
            "float" => top.0 = Some(p),
            "int" => top.1 = Some(p),
            "sampler2D"
            | "samplerCube"
            | "sampler3D"
            | "sampler2DArray"
            | "sampler2DShadow"
            | "samplerCubeShadow"
            | "sampler2DArrayShadow"
            | "isampler2D"
            | "isampler3D"
            | "isamplerCube"
            | "isampler2DArray"
            | "usampler2D"
            | "usampler3D"
            | "usamplerCube"
            | "usampler2DArray" => {}
            _ => {
                return e(
                    line,
                    "'precision' : precision is only allowed for float, int and sampler types",
                )
            }
        }
        Ok(())
    }

    fn declare_builtins(&mut self) {
        // Constantes `gl_Max*`.
        use limits::*;
        let mut consts: Vec<(&str, i32)> = vec![
            ("gl_MaxVertexAttribs", MAX_VERTEX_ATTRIBS as i32),
            (
                "gl_MaxVertexUniformVectors",
                MAX_VERTEX_UNIFORM_VECTORS as i32,
            ),
            ("gl_MaxVaryingVectors", MAX_VARYING_VECTORS as i32),
            (
                "gl_MaxVertexTextureImageUnits",
                MAX_VERTEX_TEXTURE_IMAGE_UNITS as i32,
            ),
            (
                "gl_MaxCombinedTextureImageUnits",
                MAX_COMBINED_TEXTURE_IMAGE_UNITS as i32,
            ),
            ("gl_MaxTextureImageUnits", MAX_TEXTURE_IMAGE_UNITS as i32),
            (
                "gl_MaxFragmentUniformVectors",
                MAX_FRAGMENT_UNIFORM_VECTORS as i32,
            ),
        ];
        let draw_buffers = if self.version >= 300
            || self
                .opts
                .extensions
                .iter()
                .any(|x| x == "WEBGL_draw_buffers")
        {
            MAX_DRAW_BUFFERS as i32
        } else {
            1
        };
        consts.push(("gl_MaxDrawBuffers", draw_buffers));
        if self.version >= 300 {
            consts.push((
                "gl_MaxVertexOutputVectors",
                MAX_VERTEX_OUTPUT_VECTORS as i32,
            ));
            consts.push((
                "gl_MaxFragmentInputVectors",
                MAX_FRAGMENT_INPUT_VECTORS as i32,
            ));
            consts.push(("gl_MinProgramTexelOffset", MIN_PROGRAM_TEXEL_OFFSET));
            consts.push(("gl_MaxProgramTexelOffset", MAX_PROGRAM_TEXEL_OFFSET));
        }
        for (n, v) in consts {
            let r = self.konst(v as u32);
            self.scopes[0].insert(
                n.into(),
                Sym::Var {
                    ty: Ty::INT,
                    regs: vec![r],
                    konst: true,
                    ro: true,
                    kind: VarKind::Builtin,
                },
            );
        }
        // `gl_DepthRange` (struct embutida).
        let st = Rc::new(StructTy {
            name: "gl_DepthRangeParameters".into(),
            fields: vec![
                ("near".into(), Ty::FLOAT),
                ("far".into(), Ty::FLOAT),
                ("diff".into(), Ty::FLOAT),
            ],
            id: 0,
        });
        let regs = self.var_regs(3);
        self.builtins.depth_range = Some(regs[0]);
        self.scopes[0].insert(
            "gl_DepthRange".into(),
            Sym::Var {
                ty: Ty::Struct(st),
                regs,
                konst: false,
                ro: true,
                kind: VarKind::Builtin,
            },
        );
    }

    /// Variáveis embutidas por demanda (registradores só quando usadas).
    fn builtin_var(&mut self, name: &str, line: u32) -> R<Option<Sym>> {
        let es3 = self.version >= 300;
        let vs = self.stage == Stage::Vertex;
        let mk = |ty: Ty, regs: Vec<u32>, ro: bool| Sym::Var {
            ty,
            regs,
            konst: false,
            ro,
            kind: VarKind::Builtin,
        };
        macro_rules! slot {
            ($field:ident, $n:expr) => {{
                match self.builtins.$field {
                    Some(r) => (r..r + $n).collect::<Vec<u32>>(),
                    None => {
                        let r = self.var_regs($n);
                        self.builtins.$field = Some(r[0]);
                        r
                    }
                }
            }};
        }
        let s = match name {
            "gl_Position" if vs => mk(Ty::vec(Base::Float, 4), slot!(position, 4), false),
            "gl_PointSize" if vs => mk(Ty::FLOAT, slot!(point_size, 1), false),
            "gl_VertexID" if vs && es3 => mk(Ty::INT, slot!(vertex_id, 1), true),
            "gl_InstanceID" if vs && es3 => mk(Ty::INT, slot!(instance_id, 1), true),
            "gl_FragCoord" if !vs => mk(Ty::vec(Base::Float, 4), slot!(frag_coord, 4), true),
            "gl_FrontFacing" if !vs => mk(Ty::BOOL, slot!(front_facing, 1), true),
            "gl_PointCoord" if !vs => mk(Ty::vec(Base::Float, 2), slot!(point_coord, 2), true),
            "gl_FragColor" if !vs && !es3 => {
                if self.builtins.frag_data.is_some() && !self.dry {
                    return e(
                        line,
                        "'gl_FragColor' : cannot use both gl_FragData and gl_FragColor",
                    );
                }
                mk(Ty::vec(Base::Float, 4), slot!(frag_color, 4), false)
            }
            "gl_FragData" if !vs && !es3 => {
                let n = if self.ext_on("GL_EXT_draw_buffers") {
                    limits::MAX_DRAW_BUFFERS
                } else {
                    1
                };
                mk(
                    Ty::Array(Rc::new(Ty::vec(Base::Float, 4)), n),
                    slot!(frag_data, 4 * limits::MAX_DRAW_BUFFERS),
                    false,
                )
                .with_len(4 * n)
            }
            "gl_FragDepth" if !vs && es3 => mk(Ty::FLOAT, slot!(frag_depth, 1), false),
            "gl_FragDepthEXT" if !vs && !es3 && self.ext_on("GL_EXT_frag_depth") => {
                mk(Ty::FLOAT, slot!(frag_depth, 1), false)
            }
            _ => return Ok(None),
        };
        Ok(Some(s))
    }

    // ------------------------------------------------- declarações

    fn global_decl(&mut self, d: &Decl) -> R<()> {
        let q = &d.ty.qual;
        let es3 = self.version >= 300;
        let vs = self.stage == Stage::Vertex;
        // Validação dos qualificadores de armazenamento no escopo global.
        match q.storage {
            Storage::Attribute if !vs => {
                return e(d.line, "'attribute' : supported in vertex shaders only")
            }
            Storage::InOut => return e(d.line, "'inout' : invalid qualifier for a global"),
            _ => {}
        }
        if !q.layout.is_empty()
            && !matches!(q.storage, Storage::In | Storage::Out | Storage::Uniform)
        {
            return e(d.line, "'layout' : only allowed on in, out and uniform");
        }
        let base = self.resolve_spec(&d.ty.spec, d.ty.line)?;
        if d.vars.is_empty() {
            if q.storage != Storage::None && !matches!(base, Ty::Struct(_)) {
                return e(d.line, "'' : declaration without a name");
            }
            return Ok(());
        }
        for v in &d.vars {
            let t = self.apply_array(base.clone(), d.ty.array.as_ref(), v.line)?;
            let mut t = self.apply_array(t, v.array.as_ref(), v.line)?;
            if matches!(t, Ty::Void) {
                return e(v.line, format!("'{}' : illegal use of type 'void'", v.name));
            }
            // `float a[] = float[](..)` (3.00): tamanho do inicializador.
            if matches!(t, Ty::Array(_, 0)) {
                let Some(init) = &v.init else {
                    return e(
                        v.line,
                        format!("'{}' : implicitly sized arrays need an initializer", v.name),
                    );
                };
                if !es3 {
                    return e(v.line, format!("'{}' : unsized array", v.name));
                }
                let iv = self.expr(init)?;
                t = iv.ty.clone();
            }
            self.check_precision(&t, d.ty.prec, v.line)?;
            let prec = self.eff_prec(&t, d.ty.prec);
            if t.contains_sampler() && q.storage != Storage::Uniform {
                return e(v.line, format!("'{}' : samplers must be uniform", v.name));
            }
            let location = q
                .layout
                .iter()
                .find(|(k, _)| &**k == "location")
                .and_then(|(_, v)| *v)
                .map(|x| x as u32);
            match q.storage {
                Storage::Const => {
                    let Some(init) = &v.init else {
                        return e(
                            v.line,
                            format!(
                                "'{}' : variables with qualifier 'const' must be initialized",
                                v.name
                            ),
                        );
                    };
                    let iv = self.expr(init)?;
                    if iv.ty != t {
                        return e(
                            v.line,
                            format!(
                                "'=' : cannot convert from '{}' to '{}'",
                                iv.ty.name(),
                                t.name()
                            ),
                        );
                    }
                    if !iv.konst {
                        return e(
                            v.line,
                            format!("'=' : assigning non-constant to 'const {}'", t.name()),
                        );
                    }
                    self.declare(
                        v.name.clone(),
                        Sym::Var {
                            ty: t,
                            regs: iv.r,
                            konst: true,
                            ro: true,
                            kind: VarKind::Global,
                        },
                        v.line,
                    )?;
                }
                Storage::Uniform => {
                    if v.init.is_some() {
                        return e(
                            v.line,
                            format!("'{}' : cannot initialize a uniform", v.name),
                        );
                    }
                    if matches!(t, Ty::Array(_, 0)) {
                        return e(v.line, format!("'{}' : unsized array", v.name));
                    }
                    let regs = self.var_regs(t.size());
                    let idx = self.uniforms.len();
                    self.uniforms.push(UniformVar {
                        name: v.name.clone(),
                        ty: t.clone(),
                        reg: regs.first().copied().unwrap_or(0),
                        prec,
                        used: false,
                        block: None,
                        offset: 0,
                    });
                    self.declare(
                        v.name.clone(),
                        Sym::Var {
                            ty: t,
                            regs,
                            konst: false,
                            ro: true,
                            kind: VarKind::Uniform(idx),
                        },
                        v.line,
                    )?;
                }
                Storage::Attribute | Storage::Varying | Storage::In | Storage::Out => {
                    let input = match q.storage {
                        Storage::Attribute | Storage::In => true,
                        Storage::Varying => !vs,
                        _ => false,
                    };
                    if v.init.is_some() {
                        return e(
                            v.line,
                            format!("'{}' : cannot initialize this type of qualifier", v.name),
                        );
                    }
                    if q.storage == Storage::Attribute || (es3 && vs && input) {
                        let ok = matches!(&t, Ty::Basic { base, .. } if *base != Base::Bool)
                            && !(t.is_int_like() && !es3);
                        if !ok {
                            return e(
                                v.line,
                                format!("'{}' : invalid type for a vertex attribute", v.name),
                            );
                        }
                    } else {
                        // Varyings: float, vetores, matrizes (e inteiros flat no 3.00), arrays deles.
                        let el = match &t {
                            Ty::Array(x, _) => x.as_ref().clone(),
                            x => x.clone(),
                        };
                        let ok = matches!(el, Ty::Basic { base, .. } if base == Base::Float || (es3 && base != Base::Bool));
                        if !ok {
                            return e(v.line, format!("'{}' : invalid type for a varying", v.name));
                        }
                        if es3
                            && el.is_int_like()
                            && q.interp != Some(Interp::Flat)
                            && ((vs && !input) || (!vs && input))
                        {
                            return e(
                                v.line,
                                format!(
                                    "'{}' : integer varyings must be qualified as flat",
                                    v.name
                                ),
                            );
                        }
                        if !vs && !input && es3 && (el.is_matrix() || matches!(el, Ty::Struct(_))) {
                            return e(
                                v.line,
                                format!("'{}' : invalid type for a fragment output", v.name),
                            );
                        }
                    }
                    let regs = self.var_regs(t.size());
                    let var = IoVar {
                        name: v.name.clone(),
                        ty: t.clone(),
                        reg: regs.first().copied().unwrap_or(0),
                        prec,
                        flat: q.interp == Some(Interp::Flat),
                        location,
                        used: false,
                        invariant: q.invariant,
                    };
                    let kind = if input {
                        self.inputs.push(var);
                        VarKind::Input(self.inputs.len() - 1)
                    } else {
                        self.outputs.push(var);
                        VarKind::Output(self.outputs.len() - 1)
                    };
                    self.declare(
                        v.name.clone(),
                        Sym::Var {
                            ty: t,
                            regs,
                            konst: false,
                            ro: input,
                            kind,
                        },
                        v.line,
                    )?;
                }
                Storage::None => {
                    if matches!(t, Ty::Array(_, 0)) {
                        return e(v.line, format!("'{}' : unsized array", v.name));
                    }
                    let regs = self.var_regs(t.size());
                    if let Some(init) = &v.init {
                        // Inicializador de global: roda no prólogo.
                        self.begin();
                        let iv = self.expr(init)?;
                        if iv.ty != t {
                            return e(
                                v.line,
                                format!(
                                    "'=' : cannot convert from '{}' to '{}'",
                                    iv.ty.name(),
                                    t.name()
                                ),
                            );
                        }
                        for (d, s) in regs.iter().zip(&iv.r) {
                            self.emit(Code::MovM, *d, *s, *s, *s);
                        }
                        let code = self.end();
                        self.prologue.extend(code);
                        self.ntmp = 0;
                    }
                    self.declare(
                        v.name.clone(),
                        Sym::Var {
                            ty: t,
                            regs,
                            konst: false,
                            ro: false,
                            kind: VarKind::Global,
                        },
                        v.line,
                    )?;
                }
                Storage::InOut => unreachable!(),
            }
        }
        Ok(())
    }

    fn uniform_block(&mut self, b: &Block) -> R<()> {
        let idx = self.blocks.len();
        let mut offset = 0u32;
        let mut members: Vec<(Rc<str>, Ty, u32)> = Vec::new();
        for (ft, names) in &b.members {
            if ft.qual.storage != Storage::None && ft.qual.storage != Storage::Uniform {
                return e(ft.line, "'' : invalid qualifier on a uniform block member");
            }
            let base = self.resolve_spec(&ft.spec, ft.line)?;
            let base = self.apply_array(base, ft.array.as_ref(), ft.line)?;
            for (n, arr, l) in names {
                let t = self.apply_array(base.clone(), arr.as_ref(), *l)?;
                if t.contains_sampler() {
                    return e(*l, "'' : samplers are not allowed in uniform blocks");
                }
                let (al, sz) = std140(&t);
                offset = offset.div_ceil(al) * al;
                members.push((n.clone(), t, offset));
                offset += sz;
            }
        }
        let size = offset.div_ceil(16) * 16;
        let binding = b
            .qual
            .layout
            .iter()
            .find(|(k, _)| &**k == "binding")
            .and_then(|(_, v)| *v)
            .map(|v| v as u32);
        self.blocks.push(BlockInfo {
            name: b.name.clone(),
            inst: b.inst.as_ref().map(|i| i.0.clone()),
            size,
            binding,
            used: false,
        });
        let mut syms = Vec::new();
        for (n, t, off) in members {
            let regs = self.var_regs(t.size());
            let ui = self.uniforms.len();
            let full: Rc<str> = format!("{}.{}", b.name, n).into();
            self.uniforms.push(UniformVar {
                name: if b.inst.is_some() { full } else { n.clone() },
                ty: t.clone(),
                reg: regs.first().copied().unwrap_or(0),
                prec: self.eff_prec(&t, None),
                used: false,
                block: Some(idx),
                offset: off,
            });
            syms.push((n, t, regs, ui));
        }
        match &b.inst {
            Some((iname, _)) => {
                // Membros acessados por `inst.membro`: guardamos os símbolos
                // num escopo próprio identificado pelo bloco.
                self.declare(iname.clone(), Sym::Block(idx), b.line)?;
                for (n, t, regs, ui) in syms {
                    self.scopes[0].insert(
                        format!("\u{0}{idx}.{n}").into(),
                        Sym::Var {
                            ty: t,
                            regs,
                            konst: false,
                            ro: true,
                            kind: VarKind::Uniform(ui),
                        },
                    );
                }
            }
            None => {
                for (n, t, regs, ui) in syms {
                    self.declare(
                        n,
                        Sym::Var {
                            ty: t,
                            regs,
                            konst: false,
                            ro: true,
                            kind: VarKind::Uniform(ui),
                        },
                        b.line,
                    )?;
                }
            }
        }
        Ok(())
    }

    fn local_decl(&mut self, d: &Decl) -> R<()> {
        let q = &d.ty.qual;
        if !matches!(q.storage, Storage::None | Storage::Const) {
            return e(
                d.line,
                "'' : storage qualifiers are not allowed on local variables",
            );
        }
        let base = self.resolve_spec(&d.ty.spec, d.ty.line)?;
        for v in &d.vars {
            let t = self.apply_array(base.clone(), d.ty.array.as_ref(), v.line)?;
            let mut t = self.apply_array(t, v.array.as_ref(), v.line)?;
            if matches!(t, Ty::Void) {
                return e(v.line, format!("'{}' : illegal use of type 'void'", v.name));
            }
            if t.contains_sampler() {
                return e(v.line, format!("'{}' : samplers must be uniform", v.name));
            }
            let init = match &v.init {
                Some(i) => Some(self.expr(i)?),
                None => None,
            };
            if matches!(t, Ty::Array(_, 0)) {
                match &init {
                    Some(iv) if self.version >= 300 => t = iv.ty.clone(),
                    _ => return e(v.line, format!("'{}' : unsized array", v.name)),
                }
            }
            self.check_precision(&t, d.ty.prec, v.line)?;
            if let Some(iv) = &init {
                if iv.ty != t {
                    return e(
                        v.line,
                        format!(
                            "'=' : cannot convert from '{}' to '{}'",
                            iv.ty.name(),
                            t.name()
                        ),
                    );
                }
            }
            if q.storage == Storage::Const {
                let Some(iv) = init else {
                    return e(
                        v.line,
                        format!(
                            "'{}' : variables with qualifier 'const' must be initialized",
                            v.name
                        ),
                    );
                };
                if !iv.konst {
                    return e(
                        v.line,
                        format!("'=' : assigning non-constant to 'const {}'", t.name()),
                    );
                }
                // Constante: valor fixo nos registradores de constante, ou
                // copiado para variável se veio de expressão constante não dobrada.
                let regs = if iv.r.iter().all(|r| self.cval(*r).is_some()) {
                    iv.r
                } else {
                    let regs = self.var_regs(t.size());
                    for (d, s) in regs.iter().zip(&iv.r) {
                        self.emit(Code::MovM, *d, *s, *s, *s);
                    }
                    regs
                };
                self.declare(
                    v.name.clone(),
                    Sym::Var {
                        ty: t,
                        regs,
                        konst: true,
                        ro: true,
                        kind: VarKind::Local,
                    },
                    v.line,
                )?;
                continue;
            }
            let regs = self.var_regs(t.size());
            if let Some(iv) = init {
                let src = self.detach(&iv.r, &regs);
                for (d, s) in regs.iter().zip(&src) {
                    self.emit(Code::MovM, *d, *s, *s, *s);
                }
            }
            self.declare(
                v.name.clone(),
                Sym::Var {
                    ty: t,
                    regs,
                    konst: false,
                    ro: false,
                    kind: VarKind::Local,
                },
                v.line,
            )?;
        }
        Ok(())
    }

    /// Copia `src` para temporários se ele usa algum registrador de `dst`
    /// (atribuição como `v = v.yx`).
    fn detach(&mut self, src: &[u32], dst: &[u32]) -> Vec<u32> {
        if src.iter().any(|s| dst.contains(s)) {
            src.iter()
                .map(|&s| {
                    let t = self.tmp();
                    self.emit(Code::Mov, t, s, s, s);
                    t
                })
                .collect()
        } else {
            src.to_vec()
        }
    }

    // ------------------------------------------------- comandos

    fn stmts(&mut self, list: &[Stmt]) -> R<()> {
        for s in list {
            self.stmt(s)?;
        }
        Ok(())
    }

    fn stmt(&mut self, s: &Stmt) -> R<()> {
        let mark = self.ntmp;
        let r = self.stmt_inner(s);
        self.ntmp = mark;
        r
    }

    fn cond_val(&mut self, c: &Expr) -> R<u32> {
        let v = self.expr(c)?;
        if v.ty != Ty::BOOL {
            return e(c.line, "'' : boolean expression expected");
        }
        Ok(v.r[0])
    }

    fn stmt_inner(&mut self, s: &Stmt) -> R<()> {
        match s {
            Stmt::Empty => Ok(()),
            Stmt::Precision(p, t, l) => self.precision(*p, t, *l),
            Stmt::Decl(d) => self.local_decl(d),
            Stmt::Expr(x) => {
                self.expr(x)?;
                Ok(())
            }
            Stmt::Block(b) => {
                self.push_scope();
                let r = self.stmts(b);
                self.pop_scope();
                r
            }
            Stmt::If(c, t, el) => {
                let cr = self.cond_val(c)?;
                // Condição constante: só um ramo (mas os dois são verificados).
                self.begin();
                self.push_scope();
                let r = self.stmt(t);
                self.pop_scope();
                r?;
                let then = self.end();
                self.begin();
                if let Some(el) = el {
                    self.push_scope();
                    let r = self.stmt(el);
                    self.pop_scope();
                    r?;
                }
                let els = self.end();
                match self.cval(cr) {
                    Some(1) => self.blocks_out.last_mut().unwrap().extend(then),
                    Some(_) => self.blocks_out.last_mut().unwrap().extend(els),
                    None => self.push_node(Node::If {
                        cond: cr,
                        then,
                        els,
                    }),
                }
                Ok(())
            }
            Stmt::For {
                init,
                cond,
                step,
                body,
                line,
            } => {
                self.push_scope();
                let r = (|| {
                    if let Some(i) = init {
                        self.stmt(i)?;
                    }
                    self.begin();
                    let c = match cond {
                        Some(c) => Some(self.for_cond(c, *line)?),
                        None => None,
                    };
                    let pre = self.end();
                    self.loop_depth += 1;
                    self.begin();
                    self.push_scope();
                    let br = self.stmt(body);
                    self.pop_scope();
                    let b = self.end();
                    self.loop_depth -= 1;
                    br?;
                    self.begin();
                    if let Some(st) = step {
                        self.expr(st)?;
                    }
                    let stp = self.end();
                    self.push_node(Node::Loop {
                        pre,
                        cond: c,
                        body: b,
                        step: stp,
                        do_while: false,
                        once: false,
                    });
                    Ok(())
                })();
                self.pop_scope();
                r
            }
            Stmt::While(c, body, line) => {
                self.push_scope();
                let r = (|| {
                    self.begin();
                    let cr = self.for_cond(c, *line)?;
                    let pre = self.end();
                    self.loop_depth += 1;
                    self.begin();
                    let br = self.stmt(body);
                    let b = self.end();
                    self.loop_depth -= 1;
                    br?;
                    self.push_node(Node::Loop {
                        pre,
                        cond: Some(cr),
                        body: b,
                        step: Vec::new(),
                        do_while: false,
                        once: false,
                    });
                    Ok(())
                })();
                self.pop_scope();
                r
            }
            Stmt::DoWhile(body, c) => {
                self.loop_depth += 1;
                self.begin();
                self.push_scope();
                let br = self.stmt(body);
                self.pop_scope();
                let b = self.end();
                self.loop_depth -= 1;
                br?;
                self.begin();
                let cr = self.cond_val(c)?;
                let pre = self.end();
                self.push_node(Node::Loop {
                    pre,
                    cond: Some(cr),
                    body: b,
                    step: Vec::new(),
                    do_while: true,
                    once: false,
                });
                Ok(())
            }
            Stmt::Switch(x, body) => self.switch(x, body),
            Stmt::Case(x) => e(x.line, "'case' : case label outside of switch"),
            Stmt::Default(l) => e(*l, "'default' : default label outside of switch"),
            Stmt::Break(l) => {
                if self.loop_depth == 0 && self.switch_depth == 0 {
                    return e(
                        *l,
                        "'break' : break statement only allowed in loops and switch statements",
                    );
                }
                self.push_node(Node::Break);
                Ok(())
            }
            Stmt::Continue(l) => {
                if self.loop_depth == 0 {
                    return e(*l, "'continue' : continue statement only allowed in loops");
                }
                self.push_node(Node::Continue);
                Ok(())
            }
            Stmt::Discard(l) => {
                if self.stage != Stage::Fragment {
                    return e(*l, "'discard' : discard supported in fragment shaders only");
                }
                self.push_node(Node::Discard);
                Ok(())
            }
            Stmt::Return(v, l) => {
                let Some((rt, rregs)) = self.ret_stack.last().cloned() else {
                    // `return` em main.
                    if v.is_some() {
                        return e(*l, "'return' : void function cannot return a value");
                    }
                    self.push_node(Node::Return);
                    return Ok(());
                };
                match v {
                    None => {
                        if !matches!(rt, Ty::Void) {
                            return e(*l, "'return' : non-void function must return a value");
                        }
                    }
                    Some(x) => {
                        let val = self.expr(x)?;
                        if matches!(rt, Ty::Void) {
                            return e(*l, "'return' : void function cannot return a value");
                        }
                        if val.ty != rt {
                            return e(
                                *l,
                                format!(
                                    "'return' : function return is not matching type: '{}' vs '{}'",
                                    val.ty.name(),
                                    rt.name()
                                ),
                            );
                        }
                        for (d, s) in rregs.iter().zip(&val.r) {
                            self.emit(Code::MovM, *d, *s, *s, *s);
                        }
                    }
                }
                self.push_node(Node::Return);
                Ok(())
            }
        }
    }

    fn for_cond(&mut self, c: &ForCond, line: u32) -> R<u32> {
        match c {
            ForCond::Expr(x) => self.cond_val(x),
            ForCond::Decl(ft, name, init) => {
                let t = self.resolve_full(ft)?;
                if t != Ty::BOOL {
                    return e(line, "'' : boolean expression expected");
                }
                let iv = self.expr(init)?;
                if iv.ty != Ty::BOOL {
                    return e(line, "'' : boolean expression expected");
                }
                let regs = self.var_regs(1);
                self.emit(Code::MovM, regs[0], iv.r[0], iv.r[0], iv.r[0]);
                self.scopes.last_mut().unwrap().insert(
                    name.clone(),
                    Sym::Var {
                        ty: Ty::BOOL,
                        regs: regs.clone(),
                        konst: false,
                        ro: false,
                        kind: VarKind::Local,
                    },
                );
                Ok(regs[0])
            }
        }
    }

    fn switch(&mut self, x: &Expr, body: &[Stmt]) -> R<()> {
        let sel = self.expr(x)?;
        if !(sel.ty == Ty::INT || sel.ty == Ty::UINT) {
            return e(
                x.line,
                "'switch' : init-expression in a switch statement must be a scalar integer",
            );
        }
        // Rótulos e seus valores.
        let mut labels: Vec<Option<u32>> = Vec::new();
        for s in body {
            match s {
                Stmt::Case(c) => {
                    let v = self.expr(c)?;
                    if v.ty != sel.ty || !v.konst {
                        return e(c.line, "'case' : case label must be a constant integer expression of the switch type");
                    }
                    let Some(bits) = self.cval(v.r[0]) else {
                        return e(c.line, "'case' : case label must be a constant expression");
                    };
                    if labels.contains(&Some(bits)) {
                        return e(c.line, "'case' : duplicate case label");
                    }
                    labels.push(Some(bits));
                }
                Stmt::Default(l) => {
                    if labels.contains(&None) {
                        return e(*l, "'default' : duplicate default label");
                    }
                    labels.push(None);
                }
                _ => {}
            }
        }
        if !body.is_empty() && !matches!(body[0], Stmt::Case(_) | Stmt::Default(_)) {
            return e(x.line, "'switch' : statement before the first label");
        }
        // `matched` acumula: a partir do rótulo que casou, todo o resto
        // roda (queda livre), até um `break`.
        let matched = self.var_regs(1)[0];
        let zero = self.konst(0);
        self.emit(Code::MovM, matched, zero, zero, zero);
        // `default` casa se nenhum `case` casar.
        let mut none_match = self.konst(1);
        for l in labels.iter().flatten() {
            let k = self.konst(*l);
            let ne = self.op2(Code::INe, sel.r[0], k);
            none_match = self.op2(Code::And, none_match, ne);
        }
        let nm_var = self.var_regs(1)[0];
        self.emit(Code::MovM, nm_var, none_match, none_match, none_match);
        self.switch_depth += 1;
        self.begin();
        self.push_scope();
        let mut seg: Vec<&Stmt> = Vec::new();
        let r = (|| -> R<()> {
            for s in body {
                let is_label = matches!(s, Stmt::Case(_) | Stmt::Default(_));
                if is_label {
                    if !seg.is_empty() {
                        self.switch_segment(matched, &seg)?;
                        seg.clear();
                    }
                    let cond = match s {
                        Stmt::Case(c) => {
                            let v = self.expr(c)?;
                            self.op2(Code::IEq, sel.r[0], v.r[0])
                        }
                        _ => nm_var,
                    };
                    let m = self.op2(Code::Or, matched, cond);
                    self.emit(Code::MovM, matched, m, m, m);
                } else {
                    seg.push(s);
                }
            }
            if !seg.is_empty() {
                self.switch_segment(matched, &seg)?;
            }
            Ok(())
        })();
        self.pop_scope();
        let b = self.end();
        self.switch_depth -= 1;
        r?;
        self.push_node(Node::Loop {
            pre: Vec::new(),
            cond: None,
            body: b,
            step: Vec::new(),
            do_while: false,
            once: true,
        });
        Ok(())
    }

    fn switch_segment(&mut self, matched: u32, seg: &[&Stmt]) -> R<()> {
        self.begin();
        for s in seg {
            if matches!(s, Stmt::Empty) {
                continue;
            }
            self.stmt(s)?;
        }
        let then = self.end();
        self.push_node(Node::If {
            cond: matched,
            then,
            els: Vec::new(),
        });
        Ok(())
    }

    // ------------------------------------------------- expressões

    fn expr(&mut self, x: &Expr) -> R<Val> {
        let line = x.line;
        match &x.kind {
            ExprKind::Int(v, uns) => {
                let r = self.konst(*v);
                Ok(Val {
                    ty: if *uns { Ty::UINT } else { Ty::INT },
                    r: vec![r],
                    konst: true,
                })
            }
            ExprKind::Float(v) => {
                let r = self.kf(*v);
                Ok(Val {
                    ty: Ty::FLOAT,
                    r: vec![r],
                    konst: true,
                })
            }
            ExprKind::Bool(b) => {
                let r = self.konst(*b as u32);
                Ok(Val {
                    ty: Ty::BOOL,
                    r: vec![r],
                    konst: true,
                })
            }
            ExprKind::Ident(n) => {
                let p = self.place_ident(n, line, false)?;
                let k = self.place_konst(x);
                Ok(self.read(&p, k))
            }
            ExprKind::Field(..) | ExprKind::Index(..) => {
                let p = self.place(x, false)?;
                Ok(self.read(&p, self.place_konst(x)))
            }
            ExprKind::Length(a) => {
                let v = self.expr_or_place_ty(a)?;
                let n =
                    match &v {
                        Ty::Array(_, n) => *n,
                        Ty::Basic { rows, cols: 1, .. } if *rows > 1 => *rows as u32,
                        Ty::Basic { cols, .. } if *cols > 1 => *cols as u32,
                        _ => return e(
                            line,
                            "'length' : length can only be called on arrays, vectors and matrices",
                        ),
                    };
                let r = self.konst(n);
                Ok(Val {
                    ty: Ty::INT,
                    r: vec![r],
                    konst: true,
                })
            }
            ExprKind::Comma(a, b) => {
                self.expr(a)?;
                let v = self.expr(b)?;
                Ok(Val { konst: false, ..v })
            }
            ExprKind::Unary(op, a) => self.unary(*op, a, line),
            ExprKind::Binary(op, a, b) => self.binary(*op, a, b, line),
            ExprKind::Assign(op, l, r) => self.assign(*op, l, r, line),
            ExprKind::Ternary(c, a, b) => self.ternary(c, a, b, line),
            ExprKind::Call { name, array, args } => self.call(name, array.as_ref(), args, line),
        }
    }

    /// Tipo de uma expressão sem gerar código útil (para `.length()`).
    fn expr_or_place_ty(&mut self, a: &Expr) -> R<Ty> {
        let mark = self.ntmp;
        self.begin();
        let v = self.expr(a);
        self.end();
        self.ntmp = mark;
        Ok(v?.ty)
    }

    fn place_konst(&self, x: &Expr) -> bool {
        match &x.kind {
            ExprKind::Ident(n) => matches!(self.lookup(n), Some(Sym::Var { konst: true, .. })),
            ExprKind::Field(a, _) => self.place_konst(a),
            ExprKind::Index(a, i) => self.place_konst(a) && matches!(i.kind, ExprKind::Int(..)),
            _ => false,
        }
    }

    fn mark_used(&mut self, kind: VarKind) {
        match kind {
            VarKind::Uniform(i) => {
                self.uniforms[i].used = true;
                if let Some(b) = self.uniforms[i].block {
                    self.blocks[b].used = true;
                }
            }
            VarKind::Input(i) => self.inputs[i].used = true,
            VarKind::Output(i) => self.outputs[i].used = true,
            _ => {}
        }
    }

    fn place_ident(&mut self, n: &Rc<str>, line: u32, write: bool) -> R<Place> {
        let sym = match self.lookup(n) {
            Some(s) => s.clone(),
            None => match self.builtin_var(n, line)? {
                Some(s) => {
                    self.scopes[0].insert(n.clone(), s.clone());
                    s
                }
                None => return e(line, format!("'{n}' : undeclared identifier")),
            },
        };
        match sym {
            Sym::Var {
                ty,
                regs,
                ro,
                kind,
                konst,
            } => {
                if write && (ro || konst) {
                    return e(
                        line,
                        format!(
                            "'{n}' : l-value required (can't modify a const, uniform or input)"
                        ),
                    );
                }
                self.mark_used(kind);
                if write
                    && kind == VarKind::Builtin
                    && (&**n == "gl_FragColor" || &**n == "gl_FragData")
                {
                    // ok
                }
                Ok(Place {
                    ty,
                    kind: PlaceKind::Regs(regs),
                })
            }
            Sym::Block(_) => e(
                line,
                format!("'{n}' : uniform block instance used as a value"),
            ),
        }
    }

    fn read(&mut self, p: &Place, konst: bool) -> Val {
        match &p.kind {
            PlaceKind::Regs(r) => Val {
                ty: p.ty.clone(),
                r: r.clone(),
                konst,
            },
            PlaceKind::Idx {
                base,
                idx,
                len,
                stride,
                offs,
            } => {
                let r = offs
                    .iter()
                    .map(|o| {
                        let d = self.tmp();
                        self.emit(Code::LoadIdx, d, base + o, *idx, len | (stride << 16));
                        d
                    })
                    .collect();
                Val {
                    ty: p.ty.clone(),
                    r,
                    konst: false,
                }
            }
        }
    }

    fn write(&mut self, p: &Place, v: &Val) {
        match &p.kind {
            PlaceKind::Regs(r) => {
                let src = self.detach(&v.r, r);
                for (d, s) in r.iter().zip(&src) {
                    self.emit(Code::MovM, *d, *s, *s, *s);
                }
            }
            PlaceKind::Idx {
                base,
                idx,
                len,
                stride,
                offs,
            } => {
                for (o, s) in offs.iter().zip(&v.r) {
                    self.emit(Code::StoreIdx, base + o, *s, *idx, len | (stride << 16));
                }
            }
        }
    }

    /// L-value (ou acesso para leitura) de identificadores, campos e índices.
    fn place(&mut self, x: &Expr, write: bool) -> R<Place> {
        let line = x.line;
        match &x.kind {
            ExprKind::Ident(n) => self.place_ident(n, line, write),
            ExprKind::Field(a, f) => {
                // Membro de instância de bloco.
                if let ExprKind::Ident(bn) = &a.kind {
                    if let Some(Sym::Block(bi)) = self.lookup(bn).cloned() {
                        let key: Rc<str> = format!("\u{0}{bi}.{f}").into();
                        if self.lookup(&key).is_none() {
                            return e(line, format!("'{f}' : no such field in uniform block"));
                        }
                        return self.place_ident(&key, line, write);
                    }
                }
                let base = if write {
                    self.place(a, true)?
                } else {
                    match &a.kind {
                        ExprKind::Ident(_) | ExprKind::Field(..) | ExprKind::Index(..) => {
                            self.place(a, false)?
                        }
                        _ => {
                            let v = self.expr(a)?;
                            Place {
                                ty: v.ty,
                                kind: PlaceKind::Regs(v.r),
                            }
                        }
                    }
                };
                match &base.ty {
                    Ty::Struct(st) => {
                        let mut off = 0;
                        for (fname, ft) in &st.fields {
                            if fname == f {
                                let n = ft.size();
                                return Ok(Place {
                                    ty: ft.clone(),
                                    kind: sub_place(&base.kind, off, n),
                                });
                            }
                            off += ft.size();
                        }
                        e(line, format!("'{f}' : no such field in structure"))
                    }
                    Ty::Basic { cols: 1, rows, base: b } => {
                        let mut set = None;
                        let mut idx = Vec::new();
                        for c in f.chars() {
                            let Some((s, i)) = swizzle_index(c) else {
                                return e(line, format!("'{f}' : invalid vector field selection"));
                            };
                            if set.is_some_and(|x| x != s) {
                                return e(line, format!("'{f}' : vector field selection out of range or mixed sets"));
                            }
                            set = Some(s);
                            if i >= *rows as u32 {
                                return e(line, format!("'{f}' : vector field selection out of range"));
                            }
                            idx.push(i);
                        }
                        if idx.is_empty() || idx.len() > 4 {
                            return e(line, format!("'{f}' : illegal vector field selection"));
                        }
                        if write {
                            for (k, a) in idx.iter().enumerate() {
                                if idx[k + 1..].contains(a) {
                                    return e(line, format!("'{f}' : vector field selection with repeated components can't be an l-value"));
                                }
                            }
                        }
                        let n = idx.len() as u8;
                        let kind = match &base.kind {
                            PlaceKind::Regs(r) => PlaceKind::Regs(idx.iter().map(|&i| r[i as usize]).collect()),
                            PlaceKind::Idx {
                                base: bb,
                                idx: ii,
                                len,
                                stride,
                                offs,
                            } => PlaceKind::Idx {
                                base: *bb,
                                idx: *ii,
                                len: *len,
                                stride: *stride,
                                offs: idx.iter().map(|&i| offs[i as usize]).collect(),
                            },
                        };
                        Ok(Place {
                            ty: Ty::vec(*b, n),
                            kind,
                        })
                    }
                    _ => e(line, format!("'{f}' : field selection requires structure or vector on left hand side")),
                }
            }
            ExprKind::Index(a, i) => {
                let base = if write {
                    self.place(a, true)?
                } else {
                    match &a.kind {
                        ExprKind::Ident(_) | ExprKind::Field(..) | ExprKind::Index(..) => {
                            self.place(a, false)?
                        }
                        _ => {
                            let v = self.expr(a)?;
                            Place {
                                ty: v.ty,
                                kind: PlaceKind::Regs(v.r),
                            }
                        }
                    }
                };
                let iv = self.expr(i)?;
                if !(iv.ty == Ty::INT || iv.ty == Ty::UINT) {
                    return e(line, "'[]' : integer expression required");
                }
                let (elem, len) = match &base.ty {
                    Ty::Array(t, n) => ((**t).clone(), *n),
                    Ty::Basic {
                        cols,
                        rows,
                        base: b,
                    } if *cols > 1 => (Ty::vec(*b, *rows), *cols as u32),
                    Ty::Basic { rows, base: b, .. } if *rows > 1 => (
                        Ty::Basic {
                            base: *b,
                            rows: 1,
                            cols: 1,
                        },
                        *rows as u32,
                    ),
                    _ => {
                        return e(
                            line,
                            "'[]' : left of '[' is not of type array, matrix, or vector",
                        )
                    }
                };
                let es = elem.size();
                if let Some(k) = self.cval(iv.r[0]) {
                    let k = k as i32;
                    if k < 0 || k as u32 >= len {
                        return e(line, format!("'[]' : index out of range '{k}'"));
                    }
                    let k = k as u32;
                    return Ok(Place {
                        ty: elem,
                        kind: sub_place(&base.kind, k * es, es),
                    });
                }
                if elem.contains_sampler() && self.version >= 300 {
                    // Arrays de samplers só com índice constante (dinamicamente
                    // uniforme no 1.00): usamos a pista 0.
                }
                match &base.kind {
                    PlaceKind::Regs(r) => {
                        let contiguous = r.windows(2).all(|w| w[1] == w[0] + 1);
                        if contiguous && !r.is_empty() {
                            Ok(Place {
                                ty: elem,
                                kind: PlaceKind::Idx {
                                    base: r[0],
                                    idx: iv.r[0],
                                    len,
                                    stride: es,
                                    offs: (0..es).collect(),
                                },
                            })
                        } else {
                            if write {
                                return e(line, "'[]' : dynamic indexing of this expression is not supported as an l-value");
                            }
                            // Cadeia de seleções.
                            let mut out: Vec<u32> = r[..es as usize].to_vec();
                            for k in 1..len {
                                let kk = self.konst(k);
                                let c = self.op2(Code::IEq, iv.r[0], kk);
                                for j in 0..es as usize {
                                    out[j] =
                                        self.op(Code::Sel, r[(k * es) as usize + j], out[j], c);
                                }
                            }
                            Ok(Place {
                                ty: elem,
                                kind: PlaceKind::Regs(out),
                            })
                        }
                    }
                    PlaceKind::Idx { .. } => {
                        if write {
                            return e(
                                line,
                                "'[]' : nested dynamic indexing is not supported as an l-value",
                            );
                        }
                        let v = self.read(&base, false);
                        let tmp = Place {
                            ty: v.ty.clone(),
                            kind: PlaceKind::Regs(v.r),
                        };
                        // Os temporários lidos são contíguos.
                        let PlaceKind::Regs(r) = &tmp.kind else {
                            unreachable!()
                        };
                        let contiguous = r.windows(2).all(|w| w[1] == w[0] + 1);
                        if contiguous {
                            Ok(Place {
                                ty: elem,
                                kind: PlaceKind::Idx {
                                    base: r[0],
                                    idx: iv.r[0],
                                    len,
                                    stride: es,
                                    offs: (0..es).collect(),
                                },
                            })
                        } else {
                            e(line, "'[]' : unsupported dynamic indexing")
                        }
                    }
                }
            }
            _ => {
                if write {
                    return e(line, "'' : l-value required");
                }
                let v = self.expr(x)?;
                Ok(Place {
                    ty: v.ty,
                    kind: PlaceKind::Regs(v.r),
                })
            }
        }
    }

    fn unary(&mut self, op: Un, a: &Expr, line: u32) -> R<Val> {
        match op {
            Un::PreInc | Un::PreDec | Un::PostInc | Un::PostDec => {
                let p = self.place(a, true)?;
                if !matches!(p.ty.base(), Some(Base::Float | Base::Int | Base::Uint)) {
                    return e(line, "'++' : wrong operand type");
                }
                let cur = self.read(&p, false);
                // Valor antigo copiado (o pós-incremento devolve o anterior).
                let old: Vec<u32> = cur
                    .r
                    .iter()
                    .map(|&r| {
                        let t = self.tmp();
                        self.emit(Code::Mov, t, r, r, r);
                        t
                    })
                    .collect();
                let fl = p.ty.is_float_based();
                let one = if fl { self.kf(1.0) } else { self.konst(1) };
                let inc = matches!(op, Un::PreInc | Un::PostInc);
                let code = match (fl, inc) {
                    (true, true) => Code::FAdd,
                    (true, false) => Code::FSub,
                    (false, true) => Code::IAdd,
                    (false, false) => Code::ISub,
                };
                let new: Vec<u32> = old.iter().map(|&r| self.op2(code, r, one)).collect();
                let nv = Val {
                    ty: p.ty.clone(),
                    r: new,
                    konst: false,
                };
                self.write(&p, &nv);
                if matches!(op, Un::PostInc | Un::PostDec) {
                    Ok(Val {
                        ty: p.ty,
                        r: old,
                        konst: false,
                    })
                } else {
                    Ok(nv)
                }
            }
            Un::Plus => {
                let v = self.expr(a)?;
                if !matches!(v.ty.base(), Some(Base::Float | Base::Int | Base::Uint)) {
                    return e(line, "'+' : wrong operand type");
                }
                Ok(v)
            }
            Un::Neg => {
                let v = self.expr(a)?;
                let code = match v.ty.base() {
                    Some(Base::Float) => Code::FNeg,
                    Some(Base::Int | Base::Uint) => Code::INeg,
                    _ => return e(line, format!("'-' : wrong operand type - no operation '-' exists that takes an operand of type {}", v.ty.name())),
                };
                let r = v.r.iter().map(|&r| self.op1(code, r)).collect();
                Ok(Val {
                    ty: v.ty,
                    r,
                    konst: v.konst,
                })
            }
            Un::Not => {
                let v = self.expr(a)?;
                if v.ty != Ty::BOOL {
                    return e(line, format!("'!' : wrong operand type - no operation '!' exists that takes an operand of type {}", v.ty.name()));
                }
                let r = vec![self.op1(Code::BNot, v.r[0])];
                Ok(Val {
                    ty: v.ty,
                    r,
                    konst: v.konst,
                })
            }
            Un::BitNot => {
                let v = self.expr(a)?;
                if self.version < 300 {
                    return e(
                        line,
                        "'~' : bit-wise operator supported in GLSL ES 3.00 and above only",
                    );
                }
                if !v.ty.is_int_like() {
                    return e(line, "'~' : wrong operand type");
                }
                let r = v.r.iter().map(|&r| self.op1(Code::BitNot, r)).collect();
                Ok(Val {
                    ty: v.ty,
                    r,
                    konst: v.konst,
                })
            }
        }
    }

    fn binary(&mut self, op: Bin, a: &Expr, b: &Expr, line: u32) -> R<Val> {
        match op {
            Bin::LAnd | Bin::LOr => {
                let av = self.expr(a)?;
                if av.ty != Ty::BOOL {
                    return e(line, "'&&' : wrong operand types - boolean expected");
                }
                if has_side_effects(b) {
                    // Curto-circuito de verdade: o lado direito só roda nas pistas que precisam.
                    let res = self.var_regs(1)[0];
                    self.emit(Code::MovM, res, av.r[0], av.r[0], av.r[0]);
                    let cond = if op == Bin::LAnd {
                        av.r[0]
                    } else {
                        self.op1(Code::BNot, av.r[0])
                    };
                    self.begin();
                    let bv = self.expr(b)?;
                    if bv.ty != Ty::BOOL {
                        return e(line, "'&&' : wrong operand types - boolean expected");
                    }
                    self.emit(Code::MovM, res, bv.r[0], bv.r[0], bv.r[0]);
                    let then = self.end();
                    self.push_node(Node::If {
                        cond,
                        then,
                        els: Vec::new(),
                    });
                    return Ok(Val {
                        ty: Ty::BOOL,
                        r: vec![res],
                        konst: false,
                    });
                }
                let bv = self.expr(b)?;
                if bv.ty != Ty::BOOL {
                    return e(line, "'&&' : wrong operand types - boolean expected");
                }
                let code = if op == Bin::LAnd { Code::And } else { Code::Or };
                let r = self.op2(code, av.r[0], bv.r[0]);
                Ok(Val {
                    ty: Ty::BOOL,
                    r: vec![r],
                    konst: av.konst && bv.konst,
                })
            }
            _ => {
                let av = self.expr(a)?;
                let bv = self.expr(b)?;
                self.binop(op, av, bv, line)
            }
        }
    }

    fn binop(&mut self, op: Bin, av: Val, bv: Val, line: u32) -> R<Val> {
        let konst = av.konst && bv.konst;
        let opname = match op {
            Bin::Add => "+",
            Bin::Sub => "-",
            Bin::Mul => "*",
            Bin::Div => "/",
            Bin::Mod => "%",
            Bin::Shl => "<<",
            Bin::Shr => ">>",
            Bin::And => "&",
            Bin::Or => "|",
            Bin::Xor => "^",
            Bin::LAnd => "&&",
            Bin::LOr => "||",
            Bin::LXor => "^^",
            Bin::Lt => "<",
            Bin::Gt => ">",
            Bin::Le => "<=",
            Bin::Ge => ">=",
            Bin::Eq => "==",
            Bin::Ne => "!=",
        };
        let bad_msg = format!(
            "'{opname}' : wrong operand types - no operation '{opname}' exists that takes a left-hand operand of type '{}' and a right operand of type '{}' (or there is no acceptable conversion)",
            av.ty.name(),
            bv.ty.name()
        );
        let bad = || e(line, &bad_msg);
        match op {
            Bin::LXor => {
                if av.ty != Ty::BOOL || bv.ty != Ty::BOOL {
                    return bad();
                }
                let r = self.op2(Code::Xor, av.r[0], bv.r[0]);
                Ok(Val {
                    ty: Ty::BOOL,
                    r: vec![r],
                    konst,
                })
            }
            Bin::Eq | Bin::Ne => {
                if av.ty != bv.ty || av.ty.contains_sampler() || matches!(av.ty, Ty::Void) {
                    return bad();
                }
                if self.version < 300 && av.ty.contains_array() {
                    return bad();
                }
                let comps = flat_bases(&av.ty);
                let mut acc = self.konst(1);
                for (k, base) in comps.iter().enumerate() {
                    let code = if *base == Base::Float {
                        Code::FEq
                    } else {
                        Code::IEq
                    };
                    let c = self.op2(code, av.r[k], bv.r[k]);
                    acc = self.op2(Code::And, acc, c);
                }
                if op == Bin::Ne {
                    acc = self.op1(Code::BNot, acc);
                }
                Ok(Val {
                    ty: Ty::BOOL,
                    r: vec![acc],
                    konst,
                })
            }
            Bin::Lt | Bin::Gt | Bin::Le | Bin::Ge => {
                if av.ty != bv.ty || !av.ty.is_scalar() || av.ty == Ty::BOOL {
                    return bad();
                }
                let (code, swap) = match (av.ty.base().unwrap(), op) {
                    (Base::Float, Bin::Lt) => (Code::FLt, false),
                    (Base::Float, Bin::Gt) => (Code::FLt, true),
                    (Base::Float, Bin::Le) => (Code::FLe, false),
                    (Base::Float, _) => (Code::FLe, true),
                    (Base::Int, Bin::Lt) => (Code::ILt, false),
                    (Base::Int, Bin::Gt) => (Code::ILt, true),
                    (Base::Int, Bin::Le) => (Code::ILe, false),
                    (Base::Int, _) => (Code::ILe, true),
                    (_, Bin::Lt) => (Code::ULt, false),
                    (_, Bin::Gt) => (Code::ULt, true),
                    (_, Bin::Le) => (Code::ULe, false),
                    _ => (Code::ULe, true),
                };
                let r = if swap {
                    self.op2(code, bv.r[0], av.r[0])
                } else {
                    self.op2(code, av.r[0], bv.r[0])
                };
                Ok(Val {
                    ty: Ty::BOOL,
                    r: vec![r],
                    konst,
                })
            }
            Bin::Shl | Bin::Shr => {
                if self.version < 300 {
                    return e(line, format!("'{opname}' : bit-wise operator supported in GLSL ES 3.00 and above only"));
                }
                if !av.ty.is_int_like()
                    || !bv.ty.is_int_like()
                    || !(bv.ty.is_scalar() || bv.ty.rows() == av.ty.rows())
                    || av.ty.is_matrix()
                {
                    return bad();
                }
                let code = if op == Bin::Shl {
                    Code::Shl
                } else if av.ty.base() == Some(Base::Int) {
                    Code::ShrI
                } else {
                    Code::ShrU
                };
                let n = av.r.len();
                let r = (0..n)
                    .map(|k| {
                        let b = if bv.r.len() == 1 { bv.r[0] } else { bv.r[k] };
                        self.op2(code, av.r[k], b)
                    })
                    .collect();
                Ok(Val {
                    ty: av.ty,
                    r,
                    konst,
                })
            }
            _ => {
                // Aritmética e bit a bit.
                let (Some(ba), Some(bb)) = (av.ty.base(), bv.ty.base()) else {
                    return bad();
                };
                if ba != bb || ba == Base::Bool {
                    return bad();
                }
                if matches!(op, Bin::Mod | Bin::And | Bin::Or | Bin::Xor) {
                    if self.version < 300 {
                        return e(
                            line,
                            format!("'{opname}' : supported in GLSL ES 3.00 and above only"),
                        );
                    }
                    if ba == Base::Float {
                        return bad();
                    }
                }
                // Produto de matrizes (álgebra linear).
                if op == Bin::Mul
                    && (av.ty.is_matrix() || bv.ty.is_matrix())
                    && !av.ty.is_scalar()
                    && !bv.ty.is_scalar()
                {
                    return self.mat_mul(av, bv, line).or_else(|_| bad());
                }
                let ty = if av.ty == bv.ty {
                    av.ty.clone()
                } else if av.ty.is_scalar() {
                    bv.ty.clone()
                } else if bv.ty.is_scalar() {
                    av.ty.clone()
                } else {
                    return bad();
                };
                let code = match (op, ba) {
                    (Bin::Add, Base::Float) => Code::FAdd,
                    (Bin::Sub, Base::Float) => Code::FSub,
                    (Bin::Mul, Base::Float) => Code::FMul,
                    (Bin::Div, Base::Float) => Code::FDiv,
                    (Bin::Add, _) => Code::IAdd,
                    (Bin::Sub, _) => Code::ISub,
                    (Bin::Mul, _) => Code::IMul,
                    (Bin::Div, Base::Int) => Code::IDiv,
                    (Bin::Div, _) => Code::UDiv,
                    (Bin::Mod, Base::Int) => Code::IMod,
                    (Bin::Mod, _) => Code::UMod,
                    (Bin::And, _) => Code::And,
                    (Bin::Or, _) => Code::Or,
                    (Bin::Xor, _) => Code::Xor,
                    _ => return bad(),
                };
                // Divisão inteira por zero constante: erro de compilação no ANGLE? (aviso).
                let n = ty.size() as usize;
                let r = (0..n)
                    .map(|k| {
                        let x = if av.r.len() == 1 { av.r[0] } else { av.r[k] };
                        let y = if bv.r.len() == 1 { bv.r[0] } else { bv.r[k] };
                        self.op2(code, x, y)
                    })
                    .collect();
                Ok(Val { ty, r, konst })
            }
        }
    }

    fn mat_mul(&mut self, a: Val, b: Val, line: u32) -> R<Val> {
        let konst = a.konst && b.konst;
        // Vetor × matriz: linha × colunas.
        let (ar, ac) = if a.ty.is_vector() {
            (1u8, a.ty.rows())
        } else {
            (a.ty.rows(), a.ty.cols())
        };
        let (br, bc) = if b.ty.is_vector() {
            (b.ty.rows(), 1u8)
        } else {
            (b.ty.rows(), b.ty.cols())
        };
        if ac != br {
            return e(line, "'*' : matrix dimensions do not match");
        }
        // Elemento (linha r, coluna c) de cada operando.
        let ael = |r: u8, c: u8| -> usize {
            if a.ty.is_vector() {
                c as usize
            } else {
                c as usize * ar as usize + r as usize
            }
        };
        let bel = |r: u8, c: u8| -> usize {
            if b.ty.is_vector() {
                r as usize
            } else {
                c as usize * br as usize + r as usize
            }
        };
        let mut out = Vec::new();
        for c in 0..bc {
            for r in 0..ar {
                let mut acc = self.op2(Code::FMul, a.r[ael(r, 0)], b.r[bel(0, c)]);
                for k in 1..ac {
                    acc = self.op(Code::FFma, a.r[ael(r, k)], b.r[bel(k, c)], acc);
                }
                out.push(acc);
            }
        }
        let ty = if a.ty.is_vector() {
            Ty::vec(Base::Float, bc)
        } else if b.ty.is_vector() {
            Ty::vec(Base::Float, ar)
        } else {
            Ty::mat(bc, ar)
        };
        Ok(Val { ty, r: out, konst })
    }

    fn assign(&mut self, op: Option<Bin>, l: &Expr, r: &Expr, line: u32) -> R<Val> {
        let rv = self.expr(r)?;
        let p = self.place(l, true)?;
        if p.ty.contains_sampler() {
            return e(line, "'=' : samplers can't be assigned");
        }
        if self.version < 300 && p.ty.contains_array() && op.is_none() {
            return e(line, "'=' : arrays can't be assigned in GLSL ES 1.00");
        }
        let v = match op {
            None => {
                if rv.ty != p.ty {
                    return e(
                        line,
                        format!(
                            "'=' : cannot convert from '{}' to '{}'",
                            rv.ty.name(),
                            p.ty.name()
                        ),
                    );
                }
                rv
            }
            Some(bop) => {
                let cur = self.read(&p, false);
                let res = self.binop(bop, cur, rv, line)?;
                if res.ty != p.ty {
                    return e(
                        line,
                        format!(
                            "'=' : cannot convert from '{}' to '{}'",
                            res.ty.name(),
                            p.ty.name()
                        ),
                    );
                }
                res
            }
        };
        self.write(&p, &v);
        Ok(Val { konst: false, ..v })
    }

    fn ternary(&mut self, c: &Expr, a: &Expr, b: &Expr, line: u32) -> R<Val> {
        let cv = self.expr(c)?;
        if cv.ty != Ty::BOOL {
            return e(line, "'?:' : boolean expression expected");
        }
        if has_side_effects(a) || has_side_effects(b) {
            let mark = self.ntmp;
            self.begin();
            let av = self.expr(a)?;
            let ty = av.ty.clone();
            let res = self.var_regs(ty.size());
            for (d, s) in res.iter().zip(&av.r) {
                self.emit(Code::MovM, *d, *s, *s, *s);
            }
            let then = self.end();
            self.begin();
            let bv = self.expr(b)?;
            if bv.ty != ty {
                return e(
                    line,
                    "'?:' : second and third expressions must have the same type",
                );
            }
            for (d, s) in res.iter().zip(&bv.r) {
                self.emit(Code::MovM, *d, *s, *s, *s);
            }
            let els = self.end();
            let _ = mark;
            self.push_node(Node::If {
                cond: cv.r[0],
                then,
                els,
            });
            return Ok(Val {
                ty,
                r: res,
                konst: false,
            });
        }
        let av = self.expr(a)?;
        let bv = self.expr(b)?;
        if av.ty != bv.ty {
            return e(line, format!("'?:' : wrong operand types - no operation '?:' exists that takes a left-hand operand of type '{}' and a right operand of type '{}'", av.ty.name(), bv.ty.name()));
        }
        if av.ty.contains_sampler() || matches!(av.ty, Ty::Void) {
            return e(line, "'?:' : ternary operator is not allowed for this type");
        }
        if let Some(k) = self.cval(cv.r[0]) {
            let v = if k != 0 { av.clone() } else { bv.clone() };
            return Ok(Val {
                konst: cv.konst && av.konst && bv.konst,
                ..v
            });
        }
        let r =
            av.r.iter()
                .zip(&bv.r)
                .map(|(&x, &y)| self.op(Code::Sel, x, y, cv.r[0]))
                .collect();
        Ok(Val {
            ty: av.ty,
            r,
            konst: cv.konst && av.konst && bv.konst,
        })
    }

    // ------------------------------------------------- chamadas

    fn call(
        &mut self,
        name: &Rc<str>,
        array: Option<&Option<Box<Expr>>>,
        args: &[Expr],
        line: u32,
    ) -> R<Val> {
        // Construtor de array.
        if let Some(size) = array {
            let elem = match builtin_type(name, self.version) {
                Some(t) => t,
                None => match self.find_struct(name) {
                    Some(s) => Ty::Struct(s),
                    None => return e(line, format!("'{name}' : no matching type")),
                },
            };
            let n = match size {
                Some(x) => {
                    let sz = ArrSize::Sized(x.clone());
                    self.array_len(&sz, line)?.unwrap_or(0)
                }
                None => args.len() as u32,
            };
            if n as usize != args.len() {
                return e(
                    line,
                    "'constructor' : array constructor needs one argument per array element",
                );
            }
            let mut r = Vec::new();
            let mut konst = true;
            for a in args {
                let v = self.expr(a)?;
                if v.ty != elem {
                    return e(
                        line,
                        format!(
                            "'constructor' : cannot convert parameter from '{}' to '{}'",
                            v.ty.name(),
                            elem.name()
                        ),
                    );
                }
                konst &= v.konst;
                r.extend(v.r);
            }
            return Ok(Val {
                ty: Ty::Array(Rc::new(elem), n),
                r,
                konst,
            });
        }
        if let Some(t) = builtin_type(name, self.version) {
            if self.lookup(name).is_none() {
                let mut vals = Vec::new();
                for a in args {
                    vals.push(self.expr(a)?);
                }
                return self.construct(t, vals, line);
            }
        }
        if let Some(st) = self.find_struct(name) {
            let mut vals = Vec::new();
            for a in args {
                vals.push(self.expr(a)?);
            }
            if vals.len() != st.fields.len() {
                return e(line, format!("'{name}' : Number of constructor parameters does not match the number of structure fields"));
            }
            let mut r = Vec::new();
            let mut konst = true;
            for (v, (_, ft)) in vals.into_iter().zip(&st.fields) {
                if &v.ty != ft {
                    return e(
                        line,
                        format!(
                            "'{name}' : cannot convert parameter from '{}' to '{}'",
                            v.ty.name(),
                            ft.name()
                        ),
                    );
                }
                konst &= v.konst;
                r.extend(v.r);
            }
            return Ok(Val {
                ty: Ty::Struct(st),
                r,
                konst,
            });
        }
        // Funções do usuário têm prioridade sobre as embutidas de mesmo nome? Não:
        // redefinir embutida é erro (ver `register_func`).
        if self.funcs.contains_key(name) {
            return self.call_user(name, args, line);
        }
        if let Some(Sym::Var { .. }) = self.lookup(name) {
            return e(line, format!("'{name}' : not a function"));
        }
        let mut vals = Vec::new();
        for a in args {
            vals.push(self.expr(a)?);
        }
        // `modf` tem parâmetro de saída.
        if &**name == "modf" && args.len() == 2 {
            let p = self.place(&args[1], true)?;
            return self.modf(vals, p, line);
        }
        self.builtin(name, vals, line)
    }

    fn call_user(&mut self, name: &Rc<str>, args: &[Expr], line: u32) -> R<Val> {
        // Avalia os argumentos (e guarda os lugares dos `out`/`inout`).
        let mut vals = Vec::new();
        for a in args {
            vals.push(self.expr(a)?);
        }
        let list = &self.funcs[name];
        let Some(fe) = list.iter().find(|f| {
            f.params.len() == vals.len() && f.params.iter().zip(&vals).all(|(p, v)| p.0 == v.ty)
        }) else {
            let sig: Vec<String> = vals.iter().map(|v| v.ty.name()).collect();
            return e(
                line,
                format!(
                    "'{name}' : no matching overloaded function found ({})",
                    sig.join(", ")
                ),
            );
        };
        let params: Vec<(Ty, Storage)> = fe.params.clone();
        let ret = fe.ret.clone();
        let def = fe.def.clone();
        let Some(def) = def else {
            if self.dry {
                // Protótipo sem corpo (ainda): a verificação de tipos basta.
                let r = self.var_regs(ret.size());
                return Ok(Val {
                    ty: ret,
                    r,
                    konst: false,
                });
            }
            return e(line, format!("'{name}' : function has no body"));
        };
        if self.call_stack.iter().any(|n| n == name) {
            return e(line, format!("'{name}' : Recursion is not allowed"));
        }
        let mut places = Vec::new();
        for (k, (_, st)) in params.iter().enumerate() {
            if matches!(st, Storage::Out | Storage::InOut) {
                places.push(Some(self.place(&args[k], true)?));
            } else {
                places.push(None);
            }
        }
        // Parâmetros viram variáveis novas.
        self.push_scope();
        // Funções enxergam só o escopo global, não os locais do chamador.
        let saved_scopes: Vec<HashMap<Rc<str>, Sym>> =
            self.scopes.drain(2..self.scopes.len() - 1).collect();
        let saved_prec = self.prec.clone();
        self.prec.truncate(1);
        self.prec.push(self.prec[0]);
        let mut pregs = Vec::new();
        for (k, (pt, st)) in params.iter().enumerate() {
            let regs = self.var_regs(pt.size());
            if !matches!(st, Storage::Out) {
                for (d, s) in regs.iter().zip(&vals[k].r) {
                    self.emit(Code::MovM, *d, *s, *s, *s);
                }
            }
            if let Some(pn) = &def.proto.params[k].name {
                self.scopes.last_mut().unwrap().insert(
                    pn.clone(),
                    Sym::Var {
                        ty: pt.clone(),
                        regs: regs.clone(),
                        konst: false,
                        ro: *st == Storage::Const,
                        kind: VarKind::Local,
                    },
                );
            }
            pregs.push(regs);
        }
        let rregs = self.var_regs(ret.size());
        self.ret_stack.push((ret.clone(), rregs.clone()));
        self.call_stack.push(name.clone());
        let saved_loop = (self.loop_depth, self.switch_depth);
        self.loop_depth = 0;
        self.switch_depth = 0;
        self.begin();
        let r = self.stmts(&def.body);
        let body = self.end();
        self.loop_depth = saved_loop.0;
        self.switch_depth = saved_loop.1;
        self.call_stack.pop();
        self.ret_stack.pop();
        // Restaura os escopos do chamador.
        let top = self.scopes.pop().unwrap();
        self.scopes.extend(saved_scopes);
        self.scopes.push(top);
        self.prec = saved_prec;
        self.pop_scope();
        r?;
        self.push_node(Node::Func(body));
        // Cópia de volta dos `out`/`inout`.
        for (k, p) in places.into_iter().enumerate() {
            if let Some(p) = p {
                let v = Val {
                    ty: params[k].0.clone(),
                    r: pregs[k].clone(),
                    konst: false,
                };
                self.write(&p, &v);
            }
        }
        Ok(Val {
            ty: ret,
            r: rregs,
            konst: false,
        })
    }

    /// Conversão escalar entre bases.
    fn convert(&mut self, r: u32, from: Base, to: Base) -> u32 {
        use Base::*;
        match (from, to) {
            (a, b) if a == b => r,
            (Int, Float) | (Bool, Float) => self.op1(Code::I2F, r),
            (Uint, Float) => self.op1(Code::U2F, r),
            (Float, Int) => self.op1(Code::F2I, r),
            (Float, Uint) => self.op1(Code::F2U, r),
            (Float, Bool) => {
                let z = self.kf(0.0);
                self.op2(Code::FNe, r, z)
            }
            (Int | Uint, Bool) => {
                let z = self.konst(0);
                self.op2(Code::INe, r, z)
            }
            // int ↔ uint e bool → int/uint: mesmos bits.
            _ => r,
        }
    }

    fn construct(&mut self, t: Ty, vals: Vec<Val>, line: u32) -> R<Val> {
        let tname = t.name();
        if vals.is_empty() {
            return e(
                line,
                format!("'{tname}' : constructor does not have any arguments"),
            );
        }
        let konst = vals.iter().all(|v| v.konst);
        let Ty::Basic { base, rows, cols } = t.clone() else {
            return e(line, format!("'{tname}' : cannot construct this type"));
        };
        for v in &vals {
            if !v.ty.is_basic() {
                return e(
                    line,
                    format!("'{tname}' : cannot convert a {} to {tname}", v.ty.name()),
                );
            }
        }
        let n = (rows * cols) as usize;
        // Matriz a partir de matriz.
        if cols > 1 && vals.len() == 1 && vals[0].ty.is_matrix() {
            let m = &vals[0];
            let (mr, mc) = (m.ty.rows(), m.ty.cols());
            let one = self.kf(1.0);
            let zero = self.kf(0.0);
            let mut r = Vec::with_capacity(n);
            for c in 0..cols {
                for rr in 0..rows {
                    if c < mc && rr < mr {
                        r.push(m.r[(c * mr + rr) as usize]);
                    } else {
                        r.push(if c == rr { one } else { zero });
                    }
                }
            }
            return Ok(Val { ty: t, r, konst });
        }
        if cols > 1 && vals.len() > 1 && vals.iter().any(|v| v.ty.is_matrix()) {
            return e(
                line,
                format!("'{tname}' : cannot construct matrix from matrix and other arguments"),
            );
        }
        // Escalar único: replica (vetor) ou diagonal (matriz).
        if vals.len() == 1 && vals[0].ty.is_scalar() {
            let s = self.convert(vals[0].r[0], vals[0].ty.base().unwrap(), base);
            if cols > 1 {
                let zero = self.kf(0.0);
                let mut r = Vec::with_capacity(n);
                for c in 0..cols {
                    for rr in 0..rows {
                        r.push(if c == rr { s } else { zero });
                    }
                }
                return Ok(Val { ty: t, r, konst });
            }
            return Ok(Val {
                ty: t,
                r: vec![s; n],
                konst,
            });
        }
        // Componentes em sequência.
        let mut comps = Vec::new();
        for (k, v) in vals.iter().enumerate() {
            if comps.len() >= n {
                return e(line, format!("'{tname}' : too many arguments"));
            }
            let b = v.ty.base().unwrap();
            for &r in &v.r {
                if comps.len() < n {
                    let c = self.convert(r, b, base);
                    comps.push(c);
                }
            }
            let _ = k;
        }
        if comps.len() < n {
            return e(
                line,
                format!("'{tname}' : not enough data provided for construction"),
            );
        }
        Ok(Val {
            ty: t,
            r: comps,
            konst,
        })
    }

    fn modf(&mut self, vals: Vec<Val>, p: Place, line: u32) -> R<Val> {
        if self.version < 300 {
            return e(line, "'modf' : no matching overloaded function found");
        }
        let x = &vals[0];
        if !x.ty.is_float_based() || x.ty.is_matrix() || p.ty != x.ty {
            return e(line, "'modf' : no matching overloaded function found");
        }
        let ip: Vec<u32> = x.r.iter().map(|&r| self.op1(Code::FTrunc, r)).collect();
        let fr: Vec<u32> =
            x.r.iter()
                .zip(&ip)
                .map(|(&r, &i)| self.op2(Code::FSub, r, i))
                .collect();
        self.write(
            &p,
            &Val {
                ty: x.ty.clone(),
                r: ip,
                konst: false,
            },
        );
        Ok(Val {
            ty: x.ty.clone(),
            r: fr,
            konst: false,
        })
    }

    fn dot(&mut self, a: &[u32], b: &[u32]) -> u32 {
        let mut acc = self.op2(Code::FMul, a[0], b[0]);
        for k in 1..a.len() {
            acc = self.op(Code::FFma, a[k], b[k], acc);
        }
        acc
    }

    fn builtin(&mut self, name: &str, v: Vec<Val>, line: u32) -> R<Val> {
        let es3 = self.version >= 300;
        let fs = self.stage == Stage::Fragment;
        let no_match = || {
            let sig: Vec<String> = v.iter().map(|x| x.ty.name()).collect();
            e(
                line,
                format!(
                    "'{name}' : no matching overloaded function found ({})",
                    sig.join(", ")
                ),
            )
        };
        let konst = v.iter().all(|x| x.konst);
        let gen_f = |x: &Val| x.ty.is_float_based() && !x.ty.is_matrix();
        let n = v.len();
        macro_rules! unary_f {
            ($code:expr) => {{
                if n != 1 || !gen_f(&v[0]) {
                    return no_match();
                }
                let r = v[0].r.iter().map(|&r| self.op1($code, r)).collect();
                return Ok(Val {
                    ty: v[0].ty.clone(),
                    r,
                    konst,
                });
            }};
        }
        macro_rules! es3_only {
            () => {
                if !es3 {
                    return no_match();
                }
            };
        }
        match name {
            "radians" | "degrees" => {
                if n != 1 || !gen_f(&v[0]) {
                    return no_match();
                }
                let k = if name == "radians" {
                    std::f32::consts::PI / 180.0
                } else {
                    180.0 / std::f32::consts::PI
                };
                let kr = self.kf(k);
                let r = v[0]
                    .r
                    .iter()
                    .map(|&r| self.op2(Code::FMul, r, kr))
                    .collect();
                Ok(Val {
                    ty: v[0].ty.clone(),
                    r,
                    konst,
                })
            }
            "sin" => unary_f!(Code::FSin),
            "cos" => unary_f!(Code::FCos),
            "tan" => unary_f!(Code::FTan),
            "asin" => unary_f!(Code::FAsin),
            "acos" => unary_f!(Code::FAcos),
            "sinh" => {
                es3_only!();
                unary_f!(Code::FSinh)
            }
            "cosh" => {
                es3_only!();
                unary_f!(Code::FCosh)
            }
            "tanh" => {
                es3_only!();
                unary_f!(Code::FTanh)
            }
            "asinh" => {
                es3_only!();
                unary_f!(Code::FAsinh)
            }
            "acosh" => {
                es3_only!();
                unary_f!(Code::FAcosh)
            }
            "atanh" => {
                es3_only!();
                unary_f!(Code::FAtanh)
            }
            "atan" => {
                if n == 1 {
                    unary_f!(Code::FAtan)
                }
                if n != 2 || !gen_f(&v[0]) || v[0].ty != v[1].ty {
                    return no_match();
                }
                let r = v[0]
                    .r
                    .iter()
                    .zip(&v[1].r)
                    .map(|(&y, &x)| self.op2(Code::FAtan2, y, x))
                    .collect();
                Ok(Val {
                    ty: v[0].ty.clone(),
                    r,
                    konst,
                })
            }
            "exp" => unary_f!(Code::FExp),
            "log" => unary_f!(Code::FLog),
            "exp2" => unary_f!(Code::FExp2),
            "log2" => unary_f!(Code::FLog2),
            "sqrt" => unary_f!(Code::FSqrt),
            "inversesqrt" => unary_f!(Code::FInvSqrt),
            "floor" => unary_f!(Code::FFloor),
            "ceil" => unary_f!(Code::FCeil),
            "fract" => unary_f!(Code::FFract),
            "trunc" => {
                es3_only!();
                unary_f!(Code::FTrunc)
            }
            "round" => {
                es3_only!();
                unary_f!(Code::FRound)
            }
            "roundEven" => {
                es3_only!();
                unary_f!(Code::FRoundEven)
            }
            "pow" => {
                if n != 2 || !gen_f(&v[0]) || v[0].ty != v[1].ty {
                    return no_match();
                }
                let r = v[0]
                    .r
                    .iter()
                    .zip(&v[1].r)
                    .map(|(&a, &b)| self.op2(Code::FPow, a, b))
                    .collect();
                Ok(Val {
                    ty: v[0].ty.clone(),
                    r,
                    konst,
                })
            }
            "abs" | "sign" => {
                if n != 1 || v[0].ty.is_matrix() {
                    return no_match();
                }
                let code = match v[0].ty.base() {
                    Some(Base::Float) => {
                        if name == "abs" {
                            Code::FAbs
                        } else {
                            Code::FSign
                        }
                    }
                    Some(Base::Int) if es3 => {
                        if name == "abs" {
                            Code::IAbs
                        } else {
                            Code::ISign
                        }
                    }
                    _ => return no_match(),
                };
                let r = v[0].r.iter().map(|&r| self.op1(code, r)).collect();
                Ok(Val {
                    ty: v[0].ty.clone(),
                    r,
                    konst,
                })
            }
            "mod" => {
                if n != 2 || !gen_f(&v[0]) || !(v[1].ty == v[0].ty || v[1].ty == Ty::FLOAT) {
                    return no_match();
                }
                let r = (0..v[0].r.len())
                    .map(|k| {
                        let b = if v[1].r.len() == 1 {
                            v[1].r[0]
                        } else {
                            v[1].r[k]
                        };
                        self.op2(Code::FMod, v[0].r[k], b)
                    })
                    .collect();
                Ok(Val {
                    ty: v[0].ty.clone(),
                    r,
                    konst,
                })
            }
            "min" | "max" => {
                if n != 2 || v[0].ty.is_matrix() {
                    return no_match();
                }
                let b0 = v[0].ty.base();
                if !(v[1].ty == v[0].ty || (v[1].ty.is_scalar() && v[1].ty.base() == b0)) {
                    return no_match();
                }
                let code = match (b0, name) {
                    (Some(Base::Float), "min") => Code::FMin,
                    (Some(Base::Float), _) => Code::FMax,
                    (Some(Base::Int), "min") if es3 => Code::IMin,
                    (Some(Base::Int), _) if es3 => Code::IMax,
                    (Some(Base::Uint), "min") => Code::UMin,
                    (Some(Base::Uint), _) => Code::UMax,
                    _ => return no_match(),
                };
                let r = (0..v[0].r.len())
                    .map(|k| {
                        let b = if v[1].r.len() == 1 {
                            v[1].r[0]
                        } else {
                            v[1].r[k]
                        };
                        self.op2(code, v[0].r[k], b)
                    })
                    .collect();
                Ok(Val {
                    ty: v[0].ty.clone(),
                    r,
                    konst,
                })
            }
            "clamp" => {
                if n != 3 || v[0].ty.is_matrix() {
                    return no_match();
                }
                let b0 = v[0].ty.base();
                let ok = |x: &Val| x.ty == v[0].ty || (x.ty.is_scalar() && x.ty.base() == b0);
                if !ok(&v[1]) || !ok(&v[2]) || v[1].ty != v[2].ty {
                    return no_match();
                }
                let code = match b0 {
                    Some(Base::Float) => Code::FClamp,
                    Some(Base::Int) if es3 => Code::IClamp,
                    Some(Base::Uint) => Code::UClamp,
                    _ => return no_match(),
                };
                let r = (0..v[0].r.len())
                    .map(|k| {
                        let lo = if v[1].r.len() == 1 {
                            v[1].r[0]
                        } else {
                            v[1].r[k]
                        };
                        let hi = if v[2].r.len() == 1 {
                            v[2].r[0]
                        } else {
                            v[2].r[k]
                        };
                        self.op(code, v[0].r[k], lo, hi)
                    })
                    .collect();
                Ok(Val {
                    ty: v[0].ty.clone(),
                    r,
                    konst,
                })
            }
            "mix" => {
                if n != 3 || !gen_f(&v[0]) || v[1].ty != v[0].ty {
                    return no_match();
                }
                if v[2].ty.base() == Some(Base::Bool) {
                    es3_only!();
                    if v[2].ty.rows() != v[0].ty.rows() {
                        return no_match();
                    }
                    let r = (0..v[0].r.len())
                        .map(|k| self.op(Code::Sel, v[1].r[k], v[0].r[k], v[2].r[k]))
                        .collect();
                    return Ok(Val {
                        ty: v[0].ty.clone(),
                        r,
                        konst,
                    });
                }
                if !(v[2].ty == v[0].ty || v[2].ty == Ty::FLOAT) {
                    return no_match();
                }
                let r = (0..v[0].r.len())
                    .map(|k| {
                        let t = if v[2].r.len() == 1 {
                            v[2].r[0]
                        } else {
                            v[2].r[k]
                        };
                        self.op(Code::FMix, v[0].r[k], v[1].r[k], t)
                    })
                    .collect();
                Ok(Val {
                    ty: v[0].ty.clone(),
                    r,
                    konst,
                })
            }
            "step" => {
                if n != 2 || !gen_f(&v[1]) || !(v[0].ty == v[1].ty || v[0].ty == Ty::FLOAT) {
                    return no_match();
                }
                let r = (0..v[1].r.len())
                    .map(|k| {
                        let ed = if v[0].r.len() == 1 {
                            v[0].r[0]
                        } else {
                            v[0].r[k]
                        };
                        self.op2(Code::FStep, ed, v[1].r[k])
                    })
                    .collect();
                Ok(Val {
                    ty: v[1].ty.clone(),
                    r,
                    konst,
                })
            }
            "smoothstep" => {
                if n != 3
                    || !gen_f(&v[2])
                    || v[0].ty != v[1].ty
                    || !(v[0].ty == v[2].ty || v[0].ty == Ty::FLOAT)
                {
                    return no_match();
                }
                let r = (0..v[2].r.len())
                    .map(|k| {
                        let a = if v[0].r.len() == 1 {
                            v[0].r[0]
                        } else {
                            v[0].r[k]
                        };
                        let b = if v[1].r.len() == 1 {
                            v[1].r[0]
                        } else {
                            v[1].r[k]
                        };
                        self.op(Code::FSmooth, a, b, v[2].r[k])
                    })
                    .collect();
                Ok(Val {
                    ty: v[2].ty.clone(),
                    r,
                    konst,
                })
            }
            "isnan" | "isinf" => {
                es3_only!();
                if n != 1 || !gen_f(&v[0]) {
                    return no_match();
                }
                let code = if name == "isnan" {
                    Code::IsNan
                } else {
                    Code::IsInf
                };
                let r = v[0].r.iter().map(|&r| self.op1(code, r)).collect();
                Ok(Val {
                    ty: v[0].ty.with_base(Base::Bool),
                    r,
                    konst,
                })
            }
            "floatBitsToInt" | "floatBitsToUint" => {
                es3_only!();
                if n != 1 || !gen_f(&v[0]) {
                    return no_match();
                }
                let b = if name == "floatBitsToInt" {
                    Base::Int
                } else {
                    Base::Uint
                };
                Ok(Val {
                    ty: v[0].ty.with_base(b),
                    r: v[0].r.clone(),
                    konst,
                })
            }
            "intBitsToFloat" | "uintBitsToFloat" => {
                es3_only!();
                let want = if name == "intBitsToFloat" {
                    Base::Int
                } else {
                    Base::Uint
                };
                if n != 1 || v[0].ty.base() != Some(want) || v[0].ty.is_matrix() {
                    return no_match();
                }
                Ok(Val {
                    ty: v[0].ty.with_base(Base::Float),
                    r: v[0].r.clone(),
                    konst,
                })
            }
            "packSnorm2x16" | "packUnorm2x16" | "packHalf2x16" => {
                es3_only!();
                if n != 1 || v[0].ty != Ty::vec(Base::Float, 2) {
                    return no_match();
                }
                let code = match name {
                    "packSnorm2x16" => Code::PackSnorm,
                    "packUnorm2x16" => Code::PackUnorm,
                    _ => Code::PackHalf,
                };
                let r = self.op2(code, v[0].r[0], v[0].r[1]);
                Ok(Val {
                    ty: Ty::UINT,
                    r: vec![r],
                    konst,
                })
            }
            "unpackSnorm2x16" | "unpackUnorm2x16" | "unpackHalf2x16" => {
                es3_only!();
                if n != 1 || v[0].ty != Ty::UINT {
                    return no_match();
                }
                let code = match name {
                    "unpackSnorm2x16" => Code::UnpackSnorm,
                    "unpackUnorm2x16" => Code::UnpackUnorm,
                    _ => Code::UnpackHalf,
                };
                let lo = self.konst(0);
                let hi = self.konst(16);
                let a = self.op2(code, v[0].r[0], lo);
                let b = self.op2(code, v[0].r[0], hi);
                Ok(Val {
                    ty: Ty::vec(Base::Float, 2),
                    r: vec![a, b],
                    konst,
                })
            }
            "length" => {
                if n != 1 || !gen_f(&v[0]) {
                    return no_match();
                }
                if v[0].r.len() == 1 {
                    let r = self.op1(Code::FAbs, v[0].r[0]);
                    return Ok(Val {
                        ty: Ty::FLOAT,
                        r: vec![r],
                        konst,
                    });
                }
                let d = self.dot(&v[0].r, &v[0].r);
                let r = self.op1(Code::FSqrt, d);
                Ok(Val {
                    ty: Ty::FLOAT,
                    r: vec![r],
                    konst,
                })
            }
            "distance" => {
                if n != 2 || !gen_f(&v[0]) || v[0].ty != v[1].ty {
                    return no_match();
                }
                let d: Vec<u32> = v[0]
                    .r
                    .iter()
                    .zip(&v[1].r)
                    .map(|(&a, &b)| self.op2(Code::FSub, a, b))
                    .collect();
                if d.len() == 1 {
                    let r = self.op1(Code::FAbs, d[0]);
                    return Ok(Val {
                        ty: Ty::FLOAT,
                        r: vec![r],
                        konst,
                    });
                }
                let dd = self.dot(&d, &d);
                let r = self.op1(Code::FSqrt, dd);
                Ok(Val {
                    ty: Ty::FLOAT,
                    r: vec![r],
                    konst,
                })
            }
            "dot" => {
                if n != 2 || !gen_f(&v[0]) || v[0].ty != v[1].ty {
                    return no_match();
                }
                let r = self.dot(&v[0].r, &v[1].r);
                Ok(Val {
                    ty: Ty::FLOAT,
                    r: vec![r],
                    konst,
                })
            }
            "cross" => {
                let v3 = Ty::vec(Base::Float, 3);
                if n != 2 || v[0].ty != v3 || v[1].ty != v3 {
                    return no_match();
                }
                let (a, b) = (&v[0].r, &v[1].r);
                let mut r = Vec::new();
                for (i, j) in [(1, 2), (2, 0), (0, 1)] {
                    let x = self.op2(Code::FMul, a[i], b[j]);
                    let y = self.op2(Code::FMul, a[j], b[i]);
                    r.push(self.op2(Code::FSub, x, y));
                }
                Ok(Val { ty: v3, r, konst })
            }
            "normalize" => {
                if n != 1 || !gen_f(&v[0]) {
                    return no_match();
                }
                if v[0].r.len() == 1 {
                    let r = self.op1(Code::FSign, v[0].r[0]);
                    return Ok(Val {
                        ty: Ty::FLOAT,
                        r: vec![r],
                        konst,
                    });
                }
                let d = self.dot(&v[0].r, &v[0].r);
                let inv = self.op1(Code::FInvSqrt, d);
                let r = v[0]
                    .r
                    .iter()
                    .map(|&x| self.op2(Code::FMul, x, inv))
                    .collect();
                Ok(Val {
                    ty: v[0].ty.clone(),
                    r,
                    konst,
                })
            }
            "faceforward" => {
                if n != 3 || !gen_f(&v[0]) || v[1].ty != v[0].ty || v[2].ty != v[0].ty {
                    return no_match();
                }
                let d = self.dot(&v[2].r, &v[1].r);
                let z = self.kf(0.0);
                let c = self.op2(Code::FLt, d, z);
                let r = v[0]
                    .r
                    .iter()
                    .map(|&x| {
                        let neg = self.op1(Code::FNeg, x);
                        self.op(Code::Sel, x, neg, c)
                    })
                    .collect();
                Ok(Val {
                    ty: v[0].ty.clone(),
                    r,
                    konst,
                })
            }
            "reflect" => {
                if n != 2 || !gen_f(&v[0]) || v[1].ty != v[0].ty {
                    return no_match();
                }
                let d = self.dot(&v[1].r, &v[0].r);
                let two = self.kf(2.0);
                let d2 = self.op2(Code::FMul, d, two);
                let r = v[0]
                    .r
                    .iter()
                    .zip(&v[1].r)
                    .map(|(&i, &nn)| {
                        let t = self.op2(Code::FMul, d2, nn);
                        self.op2(Code::FSub, i, t)
                    })
                    .collect();
                Ok(Val {
                    ty: v[0].ty.clone(),
                    r,
                    konst,
                })
            }
            "refract" => {
                if n != 3 || !gen_f(&v[0]) || v[1].ty != v[0].ty || v[2].ty != Ty::FLOAT {
                    return no_match();
                }
                let eta = v[2].r[0];
                let d = self.dot(&v[1].r, &v[0].r);
                let one = self.kf(1.0);
                let dd = self.op2(Code::FMul, d, d);
                let omd = self.op2(Code::FSub, one, dd);
                let ee = self.op2(Code::FMul, eta, eta);
                let t = self.op2(Code::FMul, ee, omd);
                let k = self.op2(Code::FSub, one, t);
                let z = self.kf(0.0);
                let neg = self.op2(Code::FLt, k, z);
                let sk = self.op1(Code::FSqrt, k);
                let ed = self.op2(Code::FMul, eta, d);
                let f = self.op2(Code::FAdd, ed, sk);
                let r = v[0]
                    .r
                    .iter()
                    .zip(&v[1].r)
                    .map(|(&i, &nn)| {
                        let a = self.op2(Code::FMul, eta, i);
                        let b = self.op2(Code::FMul, f, nn);
                        let x = self.op2(Code::FSub, a, b);
                        self.op(Code::Sel, z, x, neg)
                    })
                    .collect();
                Ok(Val {
                    ty: v[0].ty.clone(),
                    r,
                    konst,
                })
            }
            "matrixCompMult" => {
                if n != 2 || !v[0].ty.is_matrix() || v[0].ty != v[1].ty {
                    return no_match();
                }
                let r = v[0]
                    .r
                    .iter()
                    .zip(&v[1].r)
                    .map(|(&a, &b)| self.op2(Code::FMul, a, b))
                    .collect();
                Ok(Val {
                    ty: v[0].ty.clone(),
                    r,
                    konst,
                })
            }
            "outerProduct" => {
                es3_only!();
                if n != 2
                    || !v[0].ty.is_vector()
                    || !v[1].ty.is_vector()
                    || !gen_f(&v[0])
                    || !gen_f(&v[1])
                {
                    return no_match();
                }
                let (rows, cols) = (v[0].ty.rows(), v[1].ty.rows());
                let mut r = Vec::new();
                for c in 0..cols as usize {
                    for rr in 0..rows as usize {
                        r.push(self.op2(Code::FMul, v[0].r[rr], v[1].r[c]));
                    }
                }
                Ok(Val {
                    ty: Ty::mat(cols, rows),
                    r,
                    konst,
                })
            }
            "transpose" => {
                es3_only!();
                if n != 1 || !v[0].ty.is_matrix() {
                    return no_match();
                }
                let (rows, cols) = (v[0].ty.rows() as usize, v[0].ty.cols() as usize);
                let mut r = Vec::new();
                for c in 0..rows {
                    for rr in 0..cols {
                        r.push(v[0].r[rr * rows + c]);
                    }
                }
                Ok(Val {
                    ty: Ty::mat(rows as u8, cols as u8),
                    r,
                    konst,
                })
            }
            "determinant" | "inverse" => {
                es3_only!();
                if n != 1 || !v[0].ty.is_matrix() || v[0].ty.rows() != v[0].ty.cols() {
                    return no_match();
                }
                let m = v[0].r.clone();
                let dim = v[0].ty.rows() as usize;
                let (det, inv) = self.det_inv(&m, dim, name == "inverse");
                if name == "determinant" {
                    return Ok(Val {
                        ty: Ty::FLOAT,
                        r: vec![det],
                        konst,
                    });
                }
                Ok(Val {
                    ty: v[0].ty.clone(),
                    r: inv,
                    konst,
                })
            }
            "lessThan" | "lessThanEqual" | "greaterThan" | "greaterThanEqual" | "equal"
            | "notEqual" => {
                if n != 2 || !v[0].ty.is_vector() || v[0].ty != v[1].ty {
                    return no_match();
                }
                let b = v[0].ty.base().unwrap();
                if b == Base::Bool && !matches!(name, "equal" | "notEqual") {
                    return no_match();
                }
                if b == Base::Uint && !es3 {
                    return no_match();
                }
                let r = (0..v[0].r.len())
                    .map(|k| {
                        let (x, y) = (v[0].r[k], v[1].r[k]);
                        match (name, b) {
                            ("lessThan", Base::Float) => self.op2(Code::FLt, x, y),
                            ("lessThanEqual", Base::Float) => self.op2(Code::FLe, x, y),
                            ("greaterThan", Base::Float) => self.op2(Code::FLt, y, x),
                            ("greaterThanEqual", Base::Float) => self.op2(Code::FLe, y, x),
                            ("equal", Base::Float) => self.op2(Code::FEq, x, y),
                            ("notEqual", Base::Float) => self.op2(Code::FNe, x, y),
                            ("lessThan", Base::Int) => self.op2(Code::ILt, x, y),
                            ("lessThanEqual", Base::Int) => self.op2(Code::ILe, x, y),
                            ("greaterThan", Base::Int) => self.op2(Code::ILt, y, x),
                            ("greaterThanEqual", Base::Int) => self.op2(Code::ILe, y, x),
                            ("lessThan", _) => self.op2(Code::ULt, x, y),
                            ("lessThanEqual", _) => self.op2(Code::ULe, x, y),
                            ("greaterThan", _) => self.op2(Code::ULt, y, x),
                            ("greaterThanEqual", _) => self.op2(Code::ULe, y, x),
                            ("equal", _) => self.op2(Code::IEq, x, y),
                            _ => self.op2(Code::INe, x, y),
                        }
                    })
                    .collect();
                Ok(Val {
                    ty: v[0].ty.with_base(Base::Bool),
                    r,
                    konst,
                })
            }
            "any" | "all" | "not" => {
                if n != 1 || !v[0].ty.is_vector() || v[0].ty.base() != Some(Base::Bool) {
                    return no_match();
                }
                if name == "not" {
                    let r = v[0].r.iter().map(|&x| self.op1(Code::BNot, x)).collect();
                    return Ok(Val {
                        ty: v[0].ty.clone(),
                        r,
                        konst,
                    });
                }
                let code = if name == "any" { Code::Or } else { Code::And };
                let mut acc = v[0].r[0];
                for &x in &v[0].r[1..] {
                    acc = self.op2(code, acc, x);
                }
                Ok(Val {
                    ty: Ty::BOOL,
                    r: vec![acc],
                    konst,
                })
            }
            "dFdx" | "dFdy" | "fwidth" => {
                if !fs || !(es3 || self.ext_on("GL_OES_standard_derivatives")) {
                    return e(
                        line,
                        format!("'{name}' : no matching overloaded function found"),
                    );
                }
                if n != 1 || !gen_f(&v[0]) {
                    return no_match();
                }
                let r = v[0]
                    .r
                    .iter()
                    .map(|&x| match name {
                        "dFdx" => {
                            let d = self.tmp();
                            self.emit(Code::DFdx, d, x, x, x);
                            d
                        }
                        "dFdy" => {
                            let d = self.tmp();
                            self.emit(Code::DFdy, d, x, x, x);
                            d
                        }
                        _ => {
                            let a = self.tmp();
                            self.emit(Code::DFdx, a, x, x, x);
                            let b = self.tmp();
                            self.emit(Code::DFdy, b, x, x, x);
                            let aa = self.op1(Code::FAbs, a);
                            let bb = self.op1(Code::FAbs, b);
                            self.op2(Code::FAdd, aa, bb)
                        }
                    })
                    .collect();
                Ok(Val {
                    ty: v[0].ty.clone(),
                    r,
                    konst: false,
                })
            }
            _ => self.texture_fn(name, v, line),
        }
    }

    /// Determinante e inversa por cofatores (2×2, 3×3, 4×4).
    fn det_inv(&mut self, m: &[u32], n: usize, want_inv: bool) -> (u32, Vec<u32>) {
        // Elemento (linha r, coluna c) = m[c*n + r].
        let at = |r: usize, c: usize| m[c * n + r];
        fn minor(
            g: &mut Gen,
            at: &dyn Fn(usize, usize) -> u32,
            rows: &[usize],
            cols: &[usize],
        ) -> u32 {
            if rows.len() == 1 {
                return at(rows[0], cols[0]);
            }
            if rows.len() == 2 {
                let a = g.op2(Code::FMul, at(rows[0], cols[0]), at(rows[1], cols[1]));
                let b = g.op2(Code::FMul, at(rows[0], cols[1]), at(rows[1], cols[0]));
                return g.op2(Code::FSub, a, b);
            }
            let mut acc = None;
            for (k, &c) in cols.iter().enumerate() {
                let sub: Vec<usize> = cols.iter().copied().filter(|&x| x != c).collect();
                let mn = minor(g, at, &rows[1..], &sub);
                let t = g.op2(Code::FMul, at(rows[0], c), mn);
                acc = Some(match acc {
                    None => t,
                    Some(a) => {
                        if k % 2 == 1 {
                            g.op2(Code::FSub, a, t)
                        } else {
                            g.op2(Code::FAdd, a, t)
                        }
                    }
                });
            }
            acc.unwrap()
        }
        let all: Vec<usize> = (0..n).collect();
        let det = minor(self, &at, &all, &all);
        if !want_inv {
            return (det, Vec::new());
        }
        let one = self.kf(1.0);
        let invdet = self.op2(Code::FDiv, one, det);
        let mut out = vec![0u32; n * n];
        for r in 0..n {
            for c in 0..n {
                let rows: Vec<usize> = (0..n).filter(|&x| x != r).collect();
                let cols: Vec<usize> = (0..n).filter(|&x| x != c).collect();
                let mn = if n == 1 {
                    one
                } else {
                    minor(self, &at, &rows, &cols)
                };
                let cof = if (r + c) % 2 == 1 {
                    self.op1(Code::FNeg, mn)
                } else {
                    mn
                };
                // inversa(c, r) = cofator(r, c) / det (adjunta transposta).
                out[r * n + c] = self.op2(Code::FMul, cof, invdet);
            }
        }
        (det, out)
    }

    fn texture_fn(&mut self, name: &str, v: Vec<Val>, line: u32) -> R<Val> {
        let es3 = self.version >= 300;
        let fs = self.stage == Stage::Fragment;
        let no_match = || {
            let sig: Vec<String> = v.iter().map(|x| x.ty.name()).collect();
            e(
                line,
                format!(
                    "'{name}' : no matching overloaded function found ({})",
                    sig.join(", ")
                ),
            )
        };
        let Some(Ty::Sampler(st)) = v.first().map(|x| x.ty.clone()) else {
            return e(
                line,
                format!("'{name}' : no matching overloaded function found"),
            );
        };
        let unit = v[0].r[0];
        let n = v.len();
        let fvec = |k: u8| Ty::vec(Base::Float, k);
        let ivec = |k: u8| {
            if k == 1 {
                Ty::INT
            } else {
                Ty::vec(Base::Int, k)
            }
        };
        // Componentes de coordenada por dimensão (sem a referência de sombra).
        let ncoord = match st.dim {
            Dim::D2 => 2,
            Dim::Cube | Dim::D3 | Dim::D2Array => 3,
        };
        let ret_ty = match st.kind {
            0 => fvec(4),
            1 => Ty::vec(Base::Int, 4),
            _ => Ty::vec(Base::Uint, 4),
        };
        let mut op = TexOp {
            unit,
            dim: st.dim,
            shadow: st.shadow,
            kind: st.kind,
            coord: Vec::new(),
            proj: false,
            lod: Lod::Implicit,
            offset: [0; 3],
            fetch: false,
            compare: None,
            size: false,
            fragment: fs,
        };
        let es1_name = |n: &str| -> Option<&str> {
            Some(match n {
                "texture2D"
                | "texture2DLod"
                | "texture2DProj"
                | "texture2DProjLod"
                | "texture2DLodEXT"
                | "texture2DProjLodEXT"
                | "texture2DGradEXT"
                | "texture2DProjGradEXT" => "2D",
                "textureCube" | "textureCubeLod" | "textureCubeLodEXT" | "textureCubeGradEXT" => {
                    "Cube"
                }
                _ => return None,
            })
        };
        let mut proj = false;
        let mut kind_lod: Option<&str> = None; // "bias", "lod", "grad"
        let mut has_offset = false;
        let mut base_name = name;
        if let Some(d) = es1_name(name) {
            if es3 {
                return no_match();
            }
            let want = if d == "2D" { Dim::D2 } else { Dim::Cube };
            if st.dim != want || st.shadow || st.kind != 0 {
                return no_match();
            }
            proj = name.contains("Proj");
            if name.ends_with("EXT") {
                if !fs || !self.ext_on("GL_EXT_shader_texture_lod") {
                    return no_match();
                }
                kind_lod = Some(if name.contains("Grad") { "grad" } else { "lod" });
            } else if name.contains("Lod") {
                if fs {
                    return e(line, format!("'{name}' : no matching overloaded function found (only in vertex shaders)"));
                }
                kind_lod = Some("lod");
            }
            base_name = "texture";
        } else {
            if !es3 {
                return no_match();
            }
            match name {
                "texture" => {}
                "textureProj" => proj = true,
                "textureLod" => kind_lod = Some("lod"),
                "textureOffset" => has_offset = true,
                "textureProjOffset" => {
                    proj = true;
                    has_offset = true
                }
                "textureLodOffset" => {
                    kind_lod = Some("lod");
                    has_offset = true
                }
                "textureProjLod" => {
                    proj = true;
                    kind_lod = Some("lod")
                }
                "textureProjLodOffset" => {
                    proj = true;
                    kind_lod = Some("lod");
                    has_offset = true
                }
                "textureGrad" => kind_lod = Some("grad"),
                "textureGradOffset" => {
                    kind_lod = Some("grad");
                    has_offset = true
                }
                "textureProjGrad" => {
                    proj = true;
                    kind_lod = Some("grad")
                }
                "textureProjGradOffset" => {
                    proj = true;
                    kind_lod = Some("grad");
                    has_offset = true
                }
                "texelFetch" | "texelFetchOffset" => {
                    if st.dim == Dim::Cube || st.shadow {
                        return no_match();
                    }
                    let c = ncoord as u8;
                    if n != 3 + (name == "texelFetchOffset") as usize
                        || v[1].ty != ivec(c)
                        || v[2].ty != Ty::INT
                    {
                        return no_match();
                    }
                    op.fetch = true;
                    op.coord = v[1].r.clone();
                    op.lod = Lod::Explicit(v[2].r[0]);
                    if name == "texelFetchOffset" {
                        op.offset =
                            self.const_offset(&v[3], if st.dim == Dim::D3 { 3 } else { 2 }, line)?;
                    }
                    return Ok(self.emit_tex(op, ret_ty));
                }
                "textureSize" => {
                    if n != 2 || v[1].ty != Ty::INT {
                        return no_match();
                    }
                    op.size = true;
                    op.lod = Lod::Explicit(v[1].r[0]);
                    let out = self.emit_tex(op, Ty::vec(Base::Int, 4));
                    let k = match st.dim {
                        Dim::D2 | Dim::Cube => 2,
                        _ => 3,
                    };
                    return Ok(Val {
                        ty: ivec(k),
                        r: out.r[..k as usize].to_vec(),
                        konst: false,
                    });
                }
                _ => return no_match(),
            }
        }
        let _ = base_name;
        // Coordenadas: com sombra, a referência vem junto.
        let shadow_extra = st.shadow as u8;
        let want = ncoord as u8 + shadow_extra + proj as u8;
        if want > 4 && !(st.dim == Dim::D2Array && st.shadow) {
            return no_match();
        }
        let mut k = 1;
        let c = &v[k];
        let coord_ok = if proj {
            // `vec3` ou `vec4` para 2D sem sombra; `vec4` nos outros.
            (st.dim == Dim::D2 && !st.shadow && (c.ty == fvec(3) || c.ty == fvec(4)))
                || c.ty == fvec(4)
        } else if st.dim == Dim::D2Array && st.shadow {
            c.ty == fvec(4)
        } else {
            c.ty == fvec(want)
        };
        if !coord_ok || (proj && st.dim == Dim::Cube) {
            return no_match();
        }
        let mut coords: Vec<u32> = c.r.clone();
        k += 1;
        if proj {
            let w = *coords.last().unwrap();
            let keep = if st.dim == Dim::D2 && !st.shadow {
                2
            } else {
                coords.len() - 1
            };
            coords = coords[..keep]
                .iter()
                .map(|&x| self.op2(Code::FDiv, x, w))
                .collect();
            if st.dim == Dim::D2 && st.shadow {
                // vec4 (s, t, ref, q): referência dividida também.
                let r = self.op2(Code::FDiv, c.r[2], w);
                coords = vec![coords[0], coords[1], r];
            }
        }
        if st.shadow {
            if st.dim == Dim::D2Array {
                op.compare = Some(coords[3]);
                coords.truncate(3);
            } else {
                op.compare = coords.pop();
            }
        }
        op.coord = coords;
        match kind_lod {
            Some("lod") => {
                if v.get(k).map(|x| &x.ty) != Some(&Ty::FLOAT) {
                    return no_match();
                }
                op.lod = Lod::Explicit(v[k].r[0]);
                k += 1;
            }
            Some("grad") => {
                let gd = if st.dim == Dim::D2 || st.dim == Dim::D2Array {
                    2
                } else {
                    3
                };
                if v.get(k).map(|x| &x.ty) != Some(&fvec(gd))
                    || v.get(k + 1).map(|x| &x.ty) != Some(&fvec(gd))
                {
                    return no_match();
                }
                let z = self.kf(0.0);
                let pad = |r: &[u32]| [r[0], r[1], *r.get(2).unwrap_or(&z)];
                op.lod = Lod::Grad(pad(&v[k].r), pad(&v[k + 1].r));
                k += 2;
            }
            _ => {}
        }
        if has_offset {
            let od = if st.dim == Dim::D3 { 3 } else { 2 };
            if st.dim == Dim::Cube {
                return no_match();
            }
            let Some(ov) = v.get(k) else {
                return no_match();
            };
            op.offset = self.const_offset(ov, od, line)?;
            k += 1;
        }
        // Viés opcional (só com derivadas implícitas).
        if kind_lod.is_none() && k < n {
            if v[k].ty != Ty::FLOAT || !fs {
                return no_match();
            }
            op.lod = Lod::Bias(v[k].r[0]);
            k += 1;
        }
        if k != n {
            return no_match();
        }
        if st.shadow {
            let out = self.emit_tex(op, ret_ty);
            return Ok(Val {
                ty: Ty::FLOAT,
                r: vec![out.r[0]],
                konst: false,
            });
        }
        Ok(self.emit_tex(op, ret_ty))
    }

    fn const_offset(&mut self, v: &Val, dims: u8, line: u32) -> R<[i32; 3]> {
        let want = if dims == 2 {
            Ty::vec(Base::Int, 2)
        } else {
            Ty::vec(Base::Int, 3)
        };
        if v.ty != want || !v.konst {
            return e(
                line,
                "'offset' : offset must be a constant integer expression",
            );
        }
        let mut o = [0; 3];
        for (k, r) in v.r.iter().enumerate() {
            let x = self.cval(*r).unwrap_or(0) as i32;
            if !(limits::MIN_PROGRAM_TEXEL_OFFSET..=limits::MAX_PROGRAM_TEXEL_OFFSET).contains(&x) {
                return e(line, "'offset' : texel offset out of range");
            }
            o[k] = x;
        }
        Ok(o)
    }

    fn emit_tex(&mut self, op: TexOp, ty: Ty) -> Val {
        let d = self.tmps(4);
        let idx = self.tex.len() as u32;
        self.tex.push(op);
        self.emit(Code::Tex, d[0], idx, idx, idx);
        Val {
            ty,
            r: d,
            konst: false,
        }
    }
}

trait WithLen {
    fn with_len(self, n: u32) -> Self;
}
impl WithLen for Sym {
    /// Limita os registradores visíveis (o resto fica reservado).
    fn with_len(self, n: u32) -> Sym {
        match self {
            Sym::Var {
                ty,
                mut regs,
                konst,
                ro,
                kind,
            } => {
                regs.truncate(n as usize);
                Sym::Var {
                    ty,
                    regs,
                    konst,
                    ro,
                    kind,
                }
            }
            s => s,
        }
    }
}

fn sub_place(k: &PlaceKind, off: u32, n: u32) -> PlaceKind {
    match k {
        PlaceKind::Regs(r) => PlaceKind::Regs(r[off as usize..(off + n) as usize].to_vec()),
        PlaceKind::Idx {
            base,
            idx,
            len,
            stride,
            offs,
        } => PlaceKind::Idx {
            base: *base,
            idx: *idx,
            len: *len,
            stride: *stride,
            offs: offs[off as usize..(off + n) as usize].to_vec(),
        },
    }
}

/// Base de cada registrador de um tipo (para comparar agregados).
fn flat_bases(t: &Ty) -> Vec<Base> {
    match t {
        Ty::Basic { base, .. } => vec![*base; t.size() as usize],
        Ty::Struct(s) => s.fields.iter().flat_map(|(_, f)| flat_bases(f)).collect(),
        Ty::Array(e, n) => (0..*n).flat_map(|_| flat_bases(e)).collect(),
        _ => vec![Base::Int; t.size() as usize],
    }
}

/// Alinhamento e tamanho std140 (bytes).
pub fn std140(t: &Ty) -> (u32, u32) {
    match t {
        Ty::Basic { rows, cols: 1, .. } => {
            let n = *rows as u32;
            let al = match n {
                1 => 4,
                2 => 8,
                _ => 16,
            };
            (al, 4 * n)
        }
        Ty::Basic { cols, .. } => (16, 16 * *cols as u32),
        Ty::Array(e, n) => {
            let (al, sz) = std140(e);
            let al = al.max(16);
            let stride = sz.div_ceil(al) * al;
            (al, stride * n)
        }
        Ty::Struct(s) => {
            let mut off = 0u32;
            let mut maxal = 16u32;
            for (_, f) in &s.fields {
                let (al, sz) = std140(f);
                maxal = maxal.max(al);
                off = off.div_ceil(al) * al + sz;
            }
            (maxal, off.div_ceil(maxal) * maxal)
        }
        _ => (4, 4),
    }
}

/// Deslocamentos std140 de cada registrador de um tipo (bytes, relativos).
pub fn std140_offsets(t: &Ty, base: u32, out: &mut Vec<u32>) {
    match t {
        Ty::Basic { rows, cols: 1, .. } => {
            for k in 0..*rows as u32 {
                out.push(base + 4 * k);
            }
        }
        Ty::Basic { rows, cols, .. } => {
            for c in 0..*cols as u32 {
                for r in 0..*rows as u32 {
                    out.push(base + 16 * c + 4 * r);
                }
            }
        }
        Ty::Array(e, n) => {
            let (al, sz) = std140(e);
            let al = al.max(16);
            let stride = sz.div_ceil(al) * al;
            for k in 0..*n {
                std140_offsets(e, base + k * stride, out);
            }
        }
        Ty::Struct(s) => {
            let mut off = 0u32;
            for (_, f) in &s.fields {
                let (al, sz) = std140(f);
                off = off.div_ceil(al) * al;
                std140_offsets(f, base + off, out);
                off += sz;
            }
        }
        _ => out.push(base),
    }
}

impl SamplerTy {
    /// Nome para mensagens.
    pub fn is_shadow(&self) -> bool {
        self.shadow
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(stage: Stage) -> Options {
        Options {
            stage,
            extensions: vec!["OES_standard_derivatives".into()],
            webgl2: true,
        }
    }

    pub(crate) fn compile_ok(src: &str, stage: Stage) -> Compiled {
        match compile(src, &opts(stage)) {
            Ok(c) => c,
            Err(m) => panic!("falhou: {m}\n{src}"),
        }
    }

    fn compile_err(src: &str, stage: Stage) -> String {
        match compile(src, &opts(stage)) {
            Ok(_) => panic!("deveria falhar:\n{src}"),
            Err(m) => m,
        }
    }

    #[test]
    fn compiles_typical_shaders() {
        let vs = compile_ok(
            "attribute vec3 pos; attribute vec2 uv; uniform mat4 mvp; varying vec2 vUv;\n\
             void main() { vUv = uv; gl_Position = mvp * vec4(pos, 1.0); }",
            Stage::Vertex,
        );
        assert_eq!(vs.inputs.len(), 2);
        assert_eq!(vs.outputs.len(), 1);
        assert!(vs.builtins.position.is_some());
        assert!(vs.uniforms[0].used);
        let fs = compile_ok(
            "precision mediump float; varying vec2 vUv; uniform sampler2D tex;\n\
             float f(float x) { if (x > 0.5) return 1.0; return x; }\n\
             void main() { vec4 c = texture2D(tex, vUv); gl_FragColor = vec4(c.rgb * f(vUv.x), 1.0); }",
            Stage::Fragment,
        );
        assert!(fs.builtins.frag_color.is_some());
        assert_eq!(fs.prog.tex.len(), 1);
    }

    #[test]
    fn reports_errors() {
        assert!(
            compile_err("void main() { float x = 1; }", Stage::Vertex).contains("cannot convert")
        );
        assert!(compile_err(
            "void main() { float x = 1.0; gl_FragColor = vec4(x); }",
            Stage::Fragment
        )
        .contains("precision"));
        assert!(compile_err("void f(); void main() { f(); }", Stage::Vertex).contains("no body"));
        assert!(compile_err(
            "float f(float x) { return f(x); } void main() { f(1.0); }",
            Stage::Vertex
        )
        .contains("Recursion"));
        assert!(
            compile_err("void main() { vec3 v; v.xx = vec2(1.0); }", Stage::Vertex)
                .contains("repeated")
        );
        assert!(
            compile_err("uniform float u; void main() { u = 1.0; }", Stage::Vertex)
                .contains("l-value")
        );
        assert!(
            compile_err("void main() { undefinedThing = 1.0; }", Stage::Vertex)
                .contains("undeclared")
        );
        assert!(compile_err("void foo() {}", Stage::Vertex).contains("main"));
    }

    #[test]
    fn es3_shader() {
        let src =
            "#version 300 es\nprecision highp float;\nin vec2 v; layout(location=0) out vec4 o;\n\
                   uniform B { vec4 tint; mat4 m; };\nuniform highp sampler2DArray arr;\n\
                   void main() { int k = int(v.x * 3.0); float a[3] = float[3](0.1, 0.2, 0.3); \
                   switch (k) { case 0: o = tint; break; default: o = vec4(a[k]); } \
                   o += texture(arr, vec3(v, 1.0)) * float(textureSize(arr, 0).x); }";
        let c = compile_ok(src, Stage::Fragment);
        assert_eq!(c.version, 300);
        assert_eq!(c.blocks.len(), 1);
        assert_eq!(c.outputs[0].location, Some(0));
        assert_eq!(std140(&Ty::vec(Base::Float, 3)), (16, 12));
    }
}
