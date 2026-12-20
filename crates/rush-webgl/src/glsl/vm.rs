//! Código intermediário dos shaders e a máquina que o executa.
//!
//! O compilador (`gen.rs`) reduz o GLSL a operações escalares sobre
//! registradores de [`LANES`] pistas: cada registrador guarda o mesmo
//! componente de 16 vértices ou de 16 fragmentos (4 quads 2×2). Um `vec4`
//! ocupa quatro registradores; `a + b` entre `vec4`s vira quatro `FAdd`.
//! Cada operação roda as 16 pistas num laço curto que o compilador do Rust
//! vetoriza, e o custo de despacho fica dividido por 16.
//!
//! O fluxo de controle é estruturado ([`Node`]): `if`, laços, `break`,
//! `continue`, `return` (de função embutida) e `discard` mexem numa
//! máscara de pistas ativas, como numa GPU. Escritas em variáveis passam
//! por `MovM`/`StoreIdx`, que respeitam a máscara; temporários são
//! escritos em todas as pistas (são lidos só no mesmo trecho).
//!
//! Valores ficam como bits de 32 (`u32`): `float` pelo `to_bits`, `int` e
//! `uint` direto, `bool` como 0/1.

pub const LANES: usize = 16;
pub type Reg = [u32; LANES];
pub type Mask = u32;
pub const FULL: Mask = (1u32 << LANES) - 1;

#[inline(always)]
fn f(x: u32) -> f32 {
    f32::from_bits(x)
}
#[inline(always)]
fn u(x: f32) -> u32 {
    x.to_bits()
}
#[inline(always)]
fn i(x: u32) -> i32 {
    x as i32
}

fn f2h(x: f32) -> u32 {
    // float → half (arredondamento simples para o mais próximo).
    let b = x.to_bits();
    let sign = (b >> 16) & 0x8000;
    let exp = ((b >> 23) & 0xff) as i32;
    let man = b & 0x7f_ffff;
    if exp == 0xff {
        return sign | 0x7c00 | if man != 0 { 0x200 } else { 0 };
    }
    let e = exp - 127 + 15;
    if e >= 0x1f {
        return sign | 0x7c00;
    }
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        let m = (man | 0x80_0000) >> (1 - e);
        return sign | ((m + 0x1000) >> 13);
    }
    let h = sign | ((e as u32) << 10) | (man >> 13);
    h + ((man >> 12) & 1)
}

pub fn h2f(h: u32) -> f32 {
    let sign = (h & 0x8000) << 16;
    let exp = (h >> 10) & 0x1f;
    let man = h & 0x3ff;
    let bits = if exp == 0 {
        if man == 0 {
            sign
        } else {
            // Subnormal.
            let mut e = 127 - 15 + 1;
            let mut m = man;
            while m & 0x400 == 0 {
                m <<= 1;
                e -= 1;
            }
            sign | ((e as u32) << 23) | ((m & 0x3ff) << 13)
        }
    } else if exp == 0x1f {
        sign | 0x7f80_0000 | (man << 13)
    } else {
        sign | ((exp + 127 - 15) << 23) | (man << 13)
    };
    f32::from_bits(bits)
}

macro_rules! define_ops {
    ($($name:ident => |$a:ident, $b:ident, $c:ident| $e:expr;)*) => {
        /// Código de operação.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Code {
            $($name,)*
            /// `d = a` (todas as pistas).
            Mov,
            /// `d = a` só nas pistas ativas.
            MovM,
            /// `d[base + idx*stride]` lido por pista (`c` = len | stride << 16).
            LoadIdx,
            /// Escrita indexada mascarada (`d` = base).
            StoreIdx,
            /// Amostragem de textura (`a` = índice em `Program::tex`).
            Tex,
            DFdx,
            DFdy,
        }

        /// Avalia uma operação escalar com operandos constantes (dobra de
        /// constantes). `None` para as que não são escalares puras.
        pub fn fold(code: Code, x: u32, y: u32, z: u32) -> Option<u32> {
            match code {
                $(Code::$name => {
                    #[allow(unused_variables)]
                    let ($a, $b, $c) = (x, y, z);
                    Some($e)
                })*
                _ => None,
            }
        }

        #[inline(always)]
        fn run_simple(code: Code, regs: &mut [Reg], op: &Op) -> bool {
            match code {
                $(Code::$name => {
                    let ra = regs[op.a as usize];
                    let rb = regs[op.b as usize];
                    let rc = regs[op.c as usize];
                    let d = &mut regs[op.d as usize];
                    #[allow(unused_variables)]
                    for l in 0..LANES {
                        let $a = ra[l];
                        let $b = rb[l];
                        let $c = rc[l];
                        d[l] = $e;
                    }
                })*
                _ => return false,
            }
            true
        }
    };
}

define_ops! {
    FAdd => |a, b, c| u(f(a) + f(b));
    FSub => |a, b, c| u(f(a) - f(b));
    FMul => |a, b, c| u(f(a) * f(b));
    FDiv => |a, b, c| u(f(a) / f(b));
    FMod => |a, b, c| u(f(a) - f(b) * (f(a) / f(b)).floor());
    FMin => |a, b, c| u(if f(b) < f(a) { f(b) } else { f(a) });
    FMax => |a, b, c| u(if f(a) < f(b) { f(b) } else { f(a) });
    FPow => |a, b, c| u(f(a).powf(f(b)));
    FAtan2 => |a, b, c| u(f(a).atan2(f(b)));
    FStep => |a, b, c| u(if f(b) < f(a) { 0.0 } else { 1.0 });
    FNeg => |a, b, c| a ^ 0x8000_0000;
    FAbs => |a, b, c| a & 0x7fff_ffff;
    FSign => |a, b, c| u(if f(a) > 0.0 { 1.0 } else if f(a) < 0.0 { -1.0 } else { 0.0 });
    FFloor => |a, b, c| u(f(a).floor());
    FCeil => |a, b, c| u(f(a).ceil());
    FFract => |a, b, c| u(f(a) - f(a).floor());
    FTrunc => |a, b, c| u(f(a).trunc());
    FRound => |a, b, c| u(f(a).round());
    FRoundEven => |a, b, c| u(f(a).round_ties_even());
    FSqrt => |a, b, c| u(f(a).sqrt());
    FInvSqrt => |a, b, c| u(1.0 / f(a).sqrt());
    FExp => |a, b, c| u(f(a).exp());
    FLog => |a, b, c| u(f(a).ln());
    FExp2 => |a, b, c| u(f(a).exp2());
    FLog2 => |a, b, c| u(f(a).log2());
    FSin => |a, b, c| u(f(a).sin());
    FCos => |a, b, c| u(f(a).cos());
    FTan => |a, b, c| u(f(a).tan());
    FAsin => |a, b, c| u(f(a).asin());
    FAcos => |a, b, c| u(f(a).acos());
    FAtan => |a, b, c| u(f(a).atan());
    FSinh => |a, b, c| u(f(a).sinh());
    FCosh => |a, b, c| u(f(a).cosh());
    FTanh => |a, b, c| u(f(a).tanh());
    FAsinh => |a, b, c| u(f(a).asinh());
    FAcosh => |a, b, c| u(f(a).acosh());
    FAtanh => |a, b, c| u(f(a).atanh());
    FMix => |a, b, c| u(f(a) + (f(b) - f(a)) * f(c));
    FClamp => |a, b, c| u(f(a).max(f(b)).min(f(c)));
    FSmooth => |a, b, c| {
        let t = ((f(c) - f(a)) / (f(b) - f(a))).clamp(0.0, 1.0);
        u(t * t * (3.0 - 2.0 * t))
    };
    FFma => |a, b, c| u(f(a) * f(b) + f(c));
    FLt => |a, b, c| (f(a) < f(b)) as u32;
    FLe => |a, b, c| (f(a) <= f(b)) as u32;
    FEq => |a, b, c| (f(a) == f(b)) as u32;
    FNe => |a, b, c| (f(a) != f(b)) as u32;
    IsNan => |a, b, c| f(a).is_nan() as u32;
    IsInf => |a, b, c| f(a).is_infinite() as u32;
    ILt => |a, b, c| (i(a) < i(b)) as u32;
    ILe => |a, b, c| (i(a) <= i(b)) as u32;
    ULt => |a, b, c| (a < b) as u32;
    ULe => |a, b, c| (a <= b) as u32;
    IEq => |a, b, c| (a == b) as u32;
    INe => |a, b, c| (a != b) as u32;
    IAdd => |a, b, c| a.wrapping_add(b);
    ISub => |a, b, c| a.wrapping_sub(b);
    IMul => |a, b, c| a.wrapping_mul(b);
    IDiv => |a, b, c| if b == 0 { 0 } else { i(a).wrapping_div(i(b)) as u32 };
    IMod => |a, b, c| if b == 0 { 0 } else { i(a).wrapping_rem(i(b)) as u32 };
    UDiv => |a, b, c| a.checked_div(b).unwrap_or(u32::MAX);
    UMod => |a, b, c| if b == 0 { 0 } else { a % b };
    INeg => |a, b, c| (i(a).wrapping_neg()) as u32;
    IAbs => |a, b, c| (i(a).wrapping_abs()) as u32;
    ISign => |a, b, c| i(a).signum() as u32;
    IMin => |a, b, c| i(a).min(i(b)) as u32;
    IMax => |a, b, c| i(a).max(i(b)) as u32;
    UMin => |a, b, c| a.min(b);
    UMax => |a, b, c| a.max(b);
    IClamp => |a, b, c| i(a).max(i(b)).min(i(c)) as u32;
    UClamp => |a, b, c| a.max(b).min(c);
    Shl => |a, b, c| a.wrapping_shl(b);
    ShrI => |a, b, c| (i(a).wrapping_shr(b)) as u32;
    ShrU => |a, b, c| a.wrapping_shr(b);
    And => |a, b, c| a & b;
    Or => |a, b, c| a | b;
    Xor => |a, b, c| a ^ b;
    BitNot => |a, b, c| !a;
    BNot => |a, b, c| a ^ 1;
    I2F => |a, b, c| u(i(a) as f32);
    U2F => |a, b, c| u(a as f32);
    F2I => |a, b, c| (f(a) as i32) as u32;
    F2U => |a, b, c| f(a) as u32;
    Sel => |a, b, c| if c != 0 { a } else { b };
    PackSnorm => |a, b, c| {
        let p = |x: u32| ((f(x).clamp(-1.0, 1.0) * 32767.0).round() as i32 as u32) & 0xffff;
        p(a) | (p(b) << 16)
    };
    PackUnorm => |a, b, c| {
        let p = |x: u32| ((f(x).clamp(0.0, 1.0) * 65535.0).round() as u32) & 0xffff;
        p(a) | (p(b) << 16)
    };
    PackHalf => |a, b, c| (f2h(f(a)) & 0xffff) | ((f2h(f(b)) & 0xffff) << 16);
    UnpackSnorm => |a, b, c| u(((((a >> b) & 0xffff) as u16 as i16) as f32 / 32767.0).clamp(-1.0, 1.0));
    UnpackUnorm => |a, b, c| u(((a >> b) & 0xffff) as f32 / 65535.0);
    UnpackHalf => |a, b, c| u(h2f((a >> b) & 0xffff));
}

#[derive(Clone, Copy, Debug)]
pub struct Op {
    pub code: Code,
    pub d: u32,
    pub a: u32,
    pub b: u32,
    pub c: u32,
}

/// Dimensão do amostrador.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Dim {
    D2,
    Cube,
    D3,
    D2Array,
}

/// Como o nível de detalhe é escolhido.
#[derive(Clone, Debug, PartialEq)]
pub enum Lod {
    /// Derivadas implícitas (só no fragment shader); no vertex shader, nível 0.
    Implicit,
    Bias(u32),
    Explicit(u32),
    Grad([u32; 3], [u32; 3]),
}

/// Operação de textura.
#[derive(Clone, Debug)]
pub struct TexOp {
    /// Registrador com a unidade de textura (uniform do amostrador).
    pub unit: u32,
    pub dim: Dim,
    pub shadow: bool,
    /// 0 = float, 1 = int, 2 = uint.
    pub kind: u8,
    /// Coordenadas (até 4: com `proj`, a última divide).
    pub coord: Vec<u32>,
    pub proj: bool,
    pub lod: Lod,
    pub offset: [i32; 3],
    /// `texelFetch`: coordenadas inteiras e nível em `Lod::Explicit`.
    pub fetch: bool,
    /// Referência da comparação (amostrador de sombra).
    pub compare: Option<u32>,
    /// `textureSize`: devolve o tamanho do nível `Lod::Explicit`.
    pub size: bool,
    /// Fragment shader: derivadas implícitas disponíveis.
    pub fragment: bool,
}

/// Nó do fluxo de controle estruturado.
#[derive(Clone, Debug)]
pub enum Node {
    Ops(Vec<Op>),
    If {
        cond: u32,
        then: Vec<Node>,
        els: Vec<Node>,
    },
    /// Laço: `pre` calcula a condição em `cond` (se houver), depois `body`
    /// e `step`. `once`: o corpo de um `switch` (roda uma vez; `break` sai
    /// dele e `continue` vai para o laço de fora).
    Loop {
        pre: Vec<Node>,
        cond: Option<u32>,
        body: Vec<Node>,
        step: Vec<Node>,
        do_while: bool,
        once: bool,
    },
    Break,
    Continue,
    Return,
    Discard,
    /// Corpo de função embutida (alvo do `return`).
    Func(Vec<Node>),
}

/// Programa de um estágio já ligado.
#[derive(Clone, Debug, Default)]
pub struct Program {
    pub nodes: Vec<Node>,
    pub nregs: usize,
    /// (registrador, valor) das constantes.
    pub consts: Vec<(u32, u32)>,
    pub tex: Vec<TexOp>,
}

/// O que a máquina pede ao pipeline: amostrar texturas.
pub trait Env {
    /// Executa `op` para as pistas de `active`, escrevendo 4 registradores a partir de `d`.
    fn texture(&mut self, op: &TexOp, regs: &mut [Reg], d: u32, active: Mask);
}

/// Limite de iterações de um laço (contra laços infinitos travarem a página).
const MAX_ITER: u32 = 1 << 20;

enum Frame {
    Loop { brk: Mask, cont: Mask, once: bool },
    Func { ret: Mask },
}

/// Estado de execução (os registradores de uma thread).
pub struct Machine {
    pub regs: Vec<Reg>,
    frames: Vec<Frame>,
    /// Pistas que executaram `discard`.
    pub discarded: Mask,
    /// Iterações restantes antes de abortar (contra travamentos).
    budget: u64,
}

impl Machine {
    pub fn new(p: &Program) -> Machine {
        let mut regs = vec![[0u32; LANES]; p.nregs.max(1)];
        for &(r, v) in &p.consts {
            regs[r as usize] = [v; LANES];
        }
        Machine {
            regs,
            frames: Vec::new(),
            discarded: 0,
            budget: 0,
        }
    }

    /// Roda o programa nas pistas de `active`; devolve as que chegaram ao fim
    /// sem `discard`.
    pub fn run(&mut self, p: &Program, active: Mask, env: &mut dyn Env) -> Mask {
        self.discarded = 0;
        self.frames.clear();
        self.budget = 1 << 26;
        let m = self.exec(&p.nodes, p, active, env);
        // Um `return` em `main` sai da função: as pistas continuam vivas.
        let _ = m;
        active & !self.discarded
    }

    fn exec(&mut self, nodes: &[Node], p: &Program, mut active: Mask, env: &mut dyn Env) -> Mask {
        for n in nodes {
            if active == 0 {
                return 0;
            }
            match n {
                Node::Ops(ops) => self.ops(ops, p, active, env),
                Node::If { cond, then, els } => {
                    let c = mask_of(&self.regs[*cond as usize]) & active;
                    let t = if c != 0 {
                        self.exec(then, p, c, env)
                    } else {
                        0
                    };
                    let e = if active & !c != 0 && !els.is_empty() {
                        self.exec(els, p, active & !c, env)
                    } else {
                        active & !c
                    };
                    active = t | e;
                }
                Node::Loop {
                    pre,
                    cond,
                    body,
                    step,
                    do_while,
                    once,
                } => {
                    let mut live = active;
                    let mut exited: Mask = 0;
                    let mut iter = 0u32;
                    let mut first = true;
                    loop {
                        if !(*do_while && first) {
                            live = self.exec(pre, p, live, env);
                            if let Some(c) = cond {
                                let cm = mask_of(&self.regs[*c as usize]);
                                exited |= live & !cm;
                                live &= cm;
                            }
                        }
                        first = false;
                        if live == 0 {
                            break;
                        }
                        self.frames.push(Frame::Loop {
                            brk: 0,
                            cont: 0,
                            once: *once,
                        });
                        let after = self.exec(body, p, live, env);
                        let Some(Frame::Loop { brk, cont, .. }) = self.frames.pop() else {
                            unreachable!()
                        };
                        exited |= brk;
                        live = after | cont;
                        if *once {
                            exited |= live;
                            break;
                        }
                        live = self.exec(step, p, live, env);
                        iter += 1;
                        self.budget = self.budget.saturating_sub(1);
                        if iter >= MAX_ITER || self.budget == 0 {
                            exited |= live;
                            break;
                        }
                    }
                    active = exited;
                }
                Node::Break => {
                    for fr in self.frames.iter_mut().rev() {
                        if let Frame::Loop { brk, .. } = fr {
                            *brk |= active;
                            break;
                        }
                    }
                    return 0;
                }
                Node::Continue => {
                    for fr in self.frames.iter_mut().rev() {
                        match fr {
                            Frame::Loop {
                                cont, once: false, ..
                            } => {
                                *cont |= active;
                                break;
                            }
                            // `continue` dentro de `switch`: sai do switch (como
                            // `break`) e marca o laço de fora.
                            Frame::Loop { once: true, .. } => {}
                            Frame::Func { .. } => break,
                        }
                    }
                    return 0;
                }
                Node::Return => {
                    for fr in self.frames.iter_mut().rev() {
                        if let Frame::Func { ret } = fr {
                            *ret |= active;
                            break;
                        }
                    }
                    return 0;
                }
                Node::Discard => {
                    self.discarded |= active;
                    return 0;
                }
                Node::Func(body) => {
                    self.frames.push(Frame::Func { ret: 0 });
                    let after = self.exec(body, p, active, env);
                    let Some(Frame::Func { ret }) = self.frames.pop() else {
                        unreachable!()
                    };
                    // Pistas que retornaram voltam a valer no chamador; as que
                    // fizeram `discard` ficam de fora; `break`/`continue` não
                    // atravessam funções.
                    active = (after | ret) & active & !self.discarded;
                }
            }
        }
        active
    }

    fn ops(&mut self, ops: &[Op], p: &Program, active: Mask, env: &mut dyn Env) {
        let regs = &mut self.regs[..];
        for op in ops {
            if run_simple(op.code, regs, op) {
                continue;
            }
            match op.code {
                Code::Mov => regs[op.d as usize] = regs[op.a as usize],
                Code::MovM => {
                    let a = regs[op.a as usize];
                    let d = &mut regs[op.d as usize];
                    if active == FULL {
                        *d = a;
                    } else {
                        for l in 0..LANES {
                            if active & (1 << l) != 0 {
                                d[l] = a[l];
                            }
                        }
                    }
                }
                Code::LoadIdx => {
                    let len = (op.c & 0xffff).max(1);
                    let stride = op.c >> 16;
                    let idx = regs[op.b as usize];
                    let mut out = [0u32; LANES];
                    for l in 0..LANES {
                        let k = (idx[l] as i32).clamp(0, len as i32 - 1) as u32;
                        out[l] = regs[(op.a + k * stride) as usize][l];
                    }
                    regs[op.d as usize] = out;
                }
                Code::StoreIdx => {
                    let len = (op.c & 0xffff).max(1);
                    let stride = op.c >> 16;
                    let idx = regs[op.b as usize];
                    let src = regs[op.a as usize];
                    for l in 0..LANES {
                        if active & (1 << l) != 0 {
                            let k = (idx[l] as i32).clamp(0, len as i32 - 1) as u32;
                            regs[(op.d + k * stride) as usize][l] = src[l];
                        }
                    }
                }
                Code::DFdx | Code::DFdy => {
                    let a = regs[op.a as usize];
                    let mut out = [0u32; LANES];
                    for q in 0..LANES / 4 {
                        let b = q * 4;
                        let v = |k: usize| f32::from_bits(a[b + k]);
                        if op.code == Code::DFdx {
                            let d0 = v(1) - v(0);
                            let d1 = v(3) - v(2);
                            out[b] = d0.to_bits();
                            out[b + 1] = d0.to_bits();
                            out[b + 2] = d1.to_bits();
                            out[b + 3] = d1.to_bits();
                        } else {
                            let d0 = v(2) - v(0);
                            let d1 = v(3) - v(1);
                            out[b] = d0.to_bits();
                            out[b + 2] = d0.to_bits();
                            out[b + 1] = d1.to_bits();
                            out[b + 3] = d1.to_bits();
                        }
                    }
                    regs[op.d as usize] = out;
                }
                Code::Tex => {
                    let t = &p.tex[op.a as usize];
                    env.texture(t, regs, op.d, active);
                }
                _ => {}
            }
        }
    }
}

/// Máscara das pistas com valor diferente de zero.
#[inline]
pub fn mask_of(r: &Reg) -> Mask {
    let mut m = 0;
    for (l, v) in r.iter().enumerate() {
        if *v != 0 {
            m |= 1 << l;
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoTex;
    impl Env for NoTex {
        fn texture(&mut self, _: &TexOp, _: &mut [Reg], _: u32, _: Mask) {}
    }

    #[test]
    fn ops_and_masks() {
        // r0 = 2.0, r1 = lane, r2 = r1 < r0, if r2 { r3 = r1 } else { r3 = r0 }
        let p = Program {
            nodes: vec![
                Node::Ops(vec![Op {
                    code: Code::FLt,
                    d: 2,
                    a: 1,
                    b: 0,
                    c: 0,
                }]),
                Node::If {
                    cond: 2,
                    then: vec![Node::Ops(vec![Op {
                        code: Code::MovM,
                        d: 3,
                        a: 1,
                        b: 0,
                        c: 0,
                    }])],
                    els: vec![Node::Ops(vec![Op {
                        code: Code::MovM,
                        d: 3,
                        a: 0,
                        b: 0,
                        c: 0,
                    }])],
                },
            ],
            nregs: 4,
            consts: vec![(0, 2.0f32.to_bits())],
            tex: vec![],
        };
        let mut m = Machine::new(&p);
        for l in 0..LANES {
            m.regs[1][l] = (l as f32).to_bits();
        }
        let alive = m.run(&p, FULL, &mut NoTex);
        assert_eq!(alive, FULL);
        let r: Vec<f32> = m.regs[3].iter().map(|&x| f32::from_bits(x)).collect();
        assert_eq!(r[0], 0.0);
        assert_eq!(r[1], 1.0);
        assert_eq!(r[2], 2.0);
        assert_eq!(r[9], 2.0);
    }

    #[test]
    fn fold_and_half() {
        assert_eq!(fold(Code::IAdd, 2, 3, 0), Some(5));
        assert_eq!(
            fold(Code::FMul, 2.0f32.to_bits(), 4.0f32.to_bits(), 0),
            Some(8.0f32.to_bits())
        );
        assert_eq!(h2f(f2h(1.5)), 1.5);
        assert_eq!(h2f(f2h(-0.25)), -0.25);
        assert_eq!(fold(Code::Mov, 1, 2, 3), None);
        assert_eq!(
            f32::from_bits(fold(Code::FRoundEven, 2.5f32.to_bits(), 0, 0).unwrap()),
            2.0
        );
        assert_eq!(
            f32::from_bits(fold(Code::FRoundEven, 3.5f32.to_bits(), 0, 0).unwrap()),
            4.0
        );
    }
}
