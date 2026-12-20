//! Operações SIMD de 128 bits (proposta *fixed-width SIMD* e *relaxed
//! SIMD*), por faixa, sobre `u128` little-endian. `op` é o subcódigo do
//! prefixo 0xFD.

use crate::exec::{fmax32, fmax64, fmin32, fmin64};

#[inline]
fn get(r: &[u64], s: u32) -> u128 {
    r[s as usize] as u128 | ((r[s as usize + 1] as u128) << 64)
}

#[inline]
fn put(r: &mut [u64], d: u32, v: u128) {
    r[d as usize] = v as u64;
    r[d as usize + 1] = (v >> 64) as u64;
}

macro_rules! lanes {
    ($to:ident, $from:ident, $t:ty, $n:expr, $w:expr) => {
        #[inline]
        fn $to(v: u128) -> [$t; $n] {
            let b = v.to_le_bytes();
            let mut o = [<$t>::default(); $n];
            for i in 0..$n {
                let mut x = [0u8; $w];
                x.copy_from_slice(&b[i * $w..i * $w + $w]);
                o[i] = <$t>::from_le_bytes(x);
            }
            o
        }
        #[inline]
        fn $from(a: [$t; $n]) -> u128 {
            let mut b = [0u8; 16];
            for i in 0..$n {
                b[i * $w..i * $w + $w].copy_from_slice(&a[i].to_le_bytes());
            }
            u128::from_le_bytes(b)
        }
    };
}

lanes!(i8s, from_i8s, i8, 16, 1);
lanes!(u8s, from_u8s, u8, 16, 1);
lanes!(i16s, from_i16s, i16, 8, 2);
lanes!(u16s, from_u16s, u16, 8, 2);
lanes!(i32s, from_i32s, i32, 4, 4);
lanes!(u32s, from_u32s, u32, 4, 4);
lanes!(i64s, from_i64s, i64, 2, 8);
lanes!(u64s, from_u64s, u64, 2, 8);
lanes!(f32s, from_f32s, f32, 4, 4);
lanes!(f64s, from_f64s, f64, 2, 8);

macro_rules! map1 {
    ($v:expr, $to:ident, $from:ident, $f:expr) => {{
        let mut a = $to($v);
        for x in a.iter_mut() {
            *x = ($f)(*x);
        }
        $from(a)
    }};
}

macro_rules! map2 {
    ($a:expr, $b:expr, $to:ident, $from:ident, $f:expr) => {{
        let mut x = $to($a);
        let y = $to($b);
        for i in 0..x.len() {
            x[i] = ($f)(x[i], y[i]);
        }
        $from(x)
    }};
}

/// Comparação por faixa: todos os bits 1 quando verdadeira.
macro_rules! cmp2 {
    ($a:expr, $b:expr, $to:ident, $from_mask:ident, $f:expr) => {{
        let x = $to($a);
        let y = $to($b);
        let mut o = [0; 16];
        let n = x.len();
        let w = 16 / n;
        for i in 0..n {
            if ($f)(x[i], y[i]) {
                for k in 0..w {
                    o[i * w + k] = 0xFF;
                }
            }
        }
        let _ = $from_mask;
        u128::from_le_bytes(o)
    }};
}

fn sat8s(x: i16) -> i8 {
    x.clamp(i8::MIN as i16, i8::MAX as i16) as i8
}
fn sat8u(x: i16) -> u8 {
    x.clamp(0, 255) as u8
}
fn sat16s(x: i32) -> i16 {
    x.clamp(i16::MIN as i32, i16::MAX as i32) as i16
}
fn sat16u(x: i32) -> u16 {
    x.clamp(0, 65535) as u16
}

fn pmin32(a: f32, b: f32) -> f32 {
    if b < a {
        b
    } else {
        a
    }
}
fn pmax32(a: f32, b: f32) -> f32 {
    if a < b {
        b
    } else {
        a
    }
}
fn pmin64(a: f64, b: f64) -> f64 {
    if b < a {
        b
    } else {
        a
    }
}
fn pmax64(a: f64, b: f64) -> f64 {
    if a < b {
        b
    } else {
        a
    }
}

fn bitmask<T: Copy>(a: &[T], neg: impl Fn(T) -> bool) -> u32 {
    let mut m = 0u32;
    for (i, &x) in a.iter().enumerate() {
        if neg(x) {
            m |= 1 << i;
        }
    }
    m
}

/// Unários (inclui `splat`, que lê um escalar, e os que dão `i32`).
pub(crate) fn un(op: u16, r: &mut [u64], d: u32, s: u32) {
    let sc = r[s as usize];
    let v: u128 = match op {
        15 => from_u8s([sc as u8; 16]),
        16 => from_u16s([sc as u16; 8]),
        17 => from_u32s([sc as u32; 4]),
        18 => from_u64s([sc; 2]),
        19 => from_u32s([sc as u32; 4]),
        20 => from_u64s([sc; 2]),
        83 | 99 | 100 | 131 | 132 | 163 | 164 | 195 | 196 => {
            let a = get(r, s);
            let x = match op {
                83 => (a != 0) as u32,
                99 => u8s(a).iter().all(|&x| x != 0) as u32,
                100 => bitmask(&i8s(a), |x| x < 0),
                131 => u16s(a).iter().all(|&x| x != 0) as u32,
                132 => bitmask(&i16s(a), |x| x < 0),
                163 => u32s(a).iter().all(|&x| x != 0) as u32,
                164 => bitmask(&i32s(a), |x| x < 0),
                195 => u64s(a).iter().all(|&x| x != 0) as u32,
                _ => bitmask(&i64s(a), |x| x < 0),
            };
            r[d as usize] = x as u64;
            return;
        }
        _ => {
            let a = get(r, s);
            match op {
                77 => !a,
                94 => {
                    let x = f64s(a);
                    from_f32s([x[0] as f32, x[1] as f32, 0.0, 0.0])
                }
                95 => {
                    let x = f32s(a);
                    from_f64s([x[0] as f64, x[1] as f64])
                }
                96 => map1!(a, i8s, from_i8s, |x: i8| x.wrapping_abs()),
                97 => map1!(a, i8s, from_i8s, |x: i8| x.wrapping_neg()),
                98 => map1!(a, u8s, from_u8s, |x: u8| x.count_ones() as u8),
                103 => map1!(a, f32s, from_f32s, |x: f32| x.ceil()),
                104 => map1!(a, f32s, from_f32s, |x: f32| x.floor()),
                105 => map1!(a, f32s, from_f32s, |x: f32| x.trunc()),
                106 => map1!(a, f32s, from_f32s, |x: f32| x.round_ties_even()),
                116 => map1!(a, f64s, from_f64s, |x: f64| x.ceil()),
                117 => map1!(a, f64s, from_f64s, |x: f64| x.floor()),
                122 => map1!(a, f64s, from_f64s, |x: f64| x.trunc()),
                148 => map1!(a, f64s, from_f64s, |x: f64| x.round_ties_even()),
                124 => {
                    let x = i8s(a);
                    let mut o = [0i16; 8];
                    for i in 0..8 {
                        o[i] = x[2 * i] as i16 + x[2 * i + 1] as i16;
                    }
                    from_i16s(o)
                }
                125 => {
                    let x = u8s(a);
                    let mut o = [0u16; 8];
                    for i in 0..8 {
                        o[i] = x[2 * i] as u16 + x[2 * i + 1] as u16;
                    }
                    from_u16s(o)
                }
                126 => {
                    let x = i16s(a);
                    let mut o = [0i32; 4];
                    for i in 0..4 {
                        o[i] = x[2 * i] as i32 + x[2 * i + 1] as i32;
                    }
                    from_i32s(o)
                }
                127 => {
                    let x = u16s(a);
                    let mut o = [0u32; 4];
                    for i in 0..4 {
                        o[i] = x[2 * i] as u32 + x[2 * i + 1] as u32;
                    }
                    from_u32s(o)
                }
                128 => map1!(a, i16s, from_i16s, |x: i16| x.wrapping_abs()),
                129 => map1!(a, i16s, from_i16s, |x: i16| x.wrapping_neg()),
                135..=138 => {
                    let x = i8s(a);
                    let y = u8s(a);
                    let off = if op == 136 || op == 138 { 8 } else { 0 };
                    let mut o = [0i16; 8];
                    for i in 0..8 {
                        o[i] = if op <= 136 {
                            x[off + i] as i16
                        } else {
                            y[off + i] as i16
                        };
                    }
                    from_i16s(o)
                }
                160 => map1!(a, i32s, from_i32s, |x: i32| x.wrapping_abs()),
                161 => map1!(a, i32s, from_i32s, |x: i32| x.wrapping_neg()),
                167..=170 => {
                    let x = i16s(a);
                    let y = u16s(a);
                    let off = if op == 168 || op == 170 { 4 } else { 0 };
                    let mut o = [0i32; 4];
                    for i in 0..4 {
                        o[i] = if op <= 168 {
                            x[off + i] as i32
                        } else {
                            y[off + i] as i32
                        };
                    }
                    from_i32s(o)
                }
                192 => map1!(a, i64s, from_i64s, |x: i64| x.wrapping_abs()),
                193 => map1!(a, i64s, from_i64s, |x: i64| x.wrapping_neg()),
                199..=202 => {
                    let x = i32s(a);
                    let y = u32s(a);
                    let off = if op == 200 || op == 202 { 2 } else { 0 };
                    let mut o = [0i64; 2];
                    for i in 0..2 {
                        o[i] = if op <= 200 {
                            x[off + i] as i64
                        } else {
                            y[off + i] as i64
                        };
                    }
                    from_i64s(o)
                }
                224 => map1!(a, u32s, from_u32s, |x: u32| x & 0x7FFF_FFFF),
                225 => map1!(a, u32s, from_u32s, |x: u32| x ^ 0x8000_0000),
                227 => map1!(a, f32s, from_f32s, |x: f32| x.sqrt()),
                236 => map1!(a, u64s, from_u64s, |x: u64| x & 0x7FFF_FFFF_FFFF_FFFF),
                237 => map1!(a, u64s, from_u64s, |x: u64| x ^ 0x8000_0000_0000_0000),
                239 => map1!(a, f64s, from_f64s, |x: f64| x.sqrt()),
                248 | 0x101 => {
                    let x = f32s(a);
                    from_i32s([x[0] as i32, x[1] as i32, x[2] as i32, x[3] as i32])
                }
                249 | 0x102 => {
                    let x = f32s(a);
                    from_u32s([x[0] as u32, x[1] as u32, x[2] as u32, x[3] as u32])
                }
                250 => {
                    let x = i32s(a);
                    from_f32s([x[0] as f32, x[1] as f32, x[2] as f32, x[3] as f32])
                }
                251 => {
                    let x = u32s(a);
                    from_f32s([x[0] as f32, x[1] as f32, x[2] as f32, x[3] as f32])
                }
                252 | 0x103 => {
                    let x = f64s(a);
                    from_i32s([x[0] as i32, x[1] as i32, 0, 0])
                }
                253 | 0x104 => {
                    let x = f64s(a);
                    from_u32s([x[0] as u32, x[1] as u32, 0, 0])
                }
                254 => {
                    let x = i32s(a);
                    from_f64s([x[0] as f64, x[1] as f64])
                }
                255 => {
                    let x = u32s(a);
                    from_f64s([x[0] as f64, x[1] as f64])
                }
                _ => 0,
            }
        }
    };
    put(r, d, v);
}

fn extmul<A: Copy + Into<i64>>(x: &[A], y: &[A], off: usize, n: usize) -> Vec<i64> {
    (0..n)
        .map(|i| x[off + i].into() * y[off + i].into())
        .collect()
}

/// Binários (`b` é escalar nos deslocamentos).
pub(crate) fn bin(op: u16, r: &mut [u64], d: u32, a: u32, b: u32) {
    let x = get(r, a);
    let v: u128 = match op {
        107..=109 | 139..=141 | 171..=173 | 203..=205 => {
            let n = r[b as usize] as u32;
            match op {
                107 => map1!(x, u8s, from_u8s, |v: u8| v.wrapping_shl(n & 7)),
                108 => map1!(x, i8s, from_i8s, |v: i8| v.wrapping_shr(n & 7)),
                109 => map1!(x, u8s, from_u8s, |v: u8| v.wrapping_shr(n & 7)),
                139 => map1!(x, u16s, from_u16s, |v: u16| v.wrapping_shl(n & 15)),
                140 => map1!(x, i16s, from_i16s, |v: i16| v.wrapping_shr(n & 15)),
                141 => map1!(x, u16s, from_u16s, |v: u16| v.wrapping_shr(n & 15)),
                171 => map1!(x, u32s, from_u32s, |v: u32| v.wrapping_shl(n & 31)),
                172 => map1!(x, i32s, from_i32s, |v: i32| v.wrapping_shr(n & 31)),
                173 => map1!(x, u32s, from_u32s, |v: u32| v.wrapping_shr(n & 31)),
                203 => map1!(x, u64s, from_u64s, |v: u64| v.wrapping_shl(n & 63)),
                204 => map1!(x, i64s, from_i64s, |v: i64| v.wrapping_shr(n & 63)),
                _ => map1!(x, u64s, from_u64s, |v: u64| v.wrapping_shr(n & 63)),
            }
        }
        _ => {
            let y = get(r, b);
            bin_v(op, x, y)
        }
    };
    put(r, d, v);
}

fn bin_v(op: u16, x: u128, y: u128) -> u128 {
    let z = ();
    match op {
        14 | 0x100 => {
            let a = u8s(x);
            let s = u8s(y);
            let mut o = [0u8; 16];
            for i in 0..16 {
                o[i] = if (s[i] as usize) < 16 {
                    a[s[i] as usize]
                } else {
                    0
                };
            }
            from_u8s(o)
        }
        35 => cmp2!(x, y, u8s, z, |a, b| a == b),
        36 => cmp2!(x, y, u8s, z, |a, b| a != b),
        37 => cmp2!(x, y, i8s, z, |a, b| a < b),
        38 => cmp2!(x, y, u8s, z, |a, b| a < b),
        39 => cmp2!(x, y, i8s, z, |a, b| a > b),
        40 => cmp2!(x, y, u8s, z, |a, b| a > b),
        41 => cmp2!(x, y, i8s, z, |a, b| a <= b),
        42 => cmp2!(x, y, u8s, z, |a, b| a <= b),
        43 => cmp2!(x, y, i8s, z, |a, b| a >= b),
        44 => cmp2!(x, y, u8s, z, |a, b| a >= b),
        45 => cmp2!(x, y, u16s, z, |a, b| a == b),
        46 => cmp2!(x, y, u16s, z, |a, b| a != b),
        47 => cmp2!(x, y, i16s, z, |a, b| a < b),
        48 => cmp2!(x, y, u16s, z, |a, b| a < b),
        49 => cmp2!(x, y, i16s, z, |a, b| a > b),
        50 => cmp2!(x, y, u16s, z, |a, b| a > b),
        51 => cmp2!(x, y, i16s, z, |a, b| a <= b),
        52 => cmp2!(x, y, u16s, z, |a, b| a <= b),
        53 => cmp2!(x, y, i16s, z, |a, b| a >= b),
        54 => cmp2!(x, y, u16s, z, |a, b| a >= b),
        55 => cmp2!(x, y, u32s, z, |a, b| a == b),
        56 => cmp2!(x, y, u32s, z, |a, b| a != b),
        57 => cmp2!(x, y, i32s, z, |a, b| a < b),
        58 => cmp2!(x, y, u32s, z, |a, b| a < b),
        59 => cmp2!(x, y, i32s, z, |a, b| a > b),
        60 => cmp2!(x, y, u32s, z, |a, b| a > b),
        61 => cmp2!(x, y, i32s, z, |a, b| a <= b),
        62 => cmp2!(x, y, u32s, z, |a, b| a <= b),
        63 => cmp2!(x, y, i32s, z, |a, b| a >= b),
        64 => cmp2!(x, y, u32s, z, |a, b| a >= b),
        65 => cmp2!(x, y, f32s, z, |a, b| a == b),
        66 => cmp2!(x, y, f32s, z, |a, b| a != b),
        67 => cmp2!(x, y, f32s, z, |a, b| a < b),
        68 => cmp2!(x, y, f32s, z, |a, b| a > b),
        69 => cmp2!(x, y, f32s, z, |a, b| a <= b),
        70 => cmp2!(x, y, f32s, z, |a, b| a >= b),
        71 => cmp2!(x, y, f64s, z, |a, b| a == b),
        72 => cmp2!(x, y, f64s, z, |a, b| a != b),
        73 => cmp2!(x, y, f64s, z, |a, b| a < b),
        74 => cmp2!(x, y, f64s, z, |a, b| a > b),
        75 => cmp2!(x, y, f64s, z, |a, b| a <= b),
        76 => cmp2!(x, y, f64s, z, |a, b| a >= b),
        214 => cmp2!(x, y, i64s, z, |a, b| a == b),
        215 => cmp2!(x, y, i64s, z, |a, b| a != b),
        216 => cmp2!(x, y, i64s, z, |a, b| a < b),
        217 => cmp2!(x, y, i64s, z, |a, b| a > b),
        218 => cmp2!(x, y, i64s, z, |a, b| a <= b),
        219 => cmp2!(x, y, i64s, z, |a, b| a >= b),
        78 => x & y,
        79 => x & !y,
        80 => x | y,
        81 => x ^ y,
        101 | 102 => {
            let a = i16s(x);
            let b = i16s(y);
            let mut o = [0u8; 16];
            for i in 0..8 {
                o[i] = if op == 101 {
                    sat8s(a[i]) as u8
                } else {
                    sat8u(a[i])
                };
                o[8 + i] = if op == 101 {
                    sat8s(b[i]) as u8
                } else {
                    sat8u(b[i])
                };
            }
            from_u8s(o)
        }
        133 | 134 => {
            let a = i32s(x);
            let b = i32s(y);
            let mut o = [0u16; 8];
            for i in 0..4 {
                o[i] = if op == 133 {
                    sat16s(a[i]) as u16
                } else {
                    sat16u(a[i])
                };
                o[4 + i] = if op == 133 {
                    sat16s(b[i]) as u16
                } else {
                    sat16u(b[i])
                };
            }
            from_u16s(o)
        }
        110 => map2!(x, y, u8s, from_u8s, |a: u8, b: u8| a.wrapping_add(b)),
        111 => map2!(x, y, i8s, from_i8s, |a: i8, b: i8| a.saturating_add(b)),
        112 => map2!(x, y, u8s, from_u8s, |a: u8, b: u8| a.saturating_add(b)),
        113 => map2!(x, y, u8s, from_u8s, |a: u8, b: u8| a.wrapping_sub(b)),
        114 => map2!(x, y, i8s, from_i8s, |a: i8, b: i8| a.saturating_sub(b)),
        115 => map2!(x, y, u8s, from_u8s, |a: u8, b: u8| a.saturating_sub(b)),
        118 => map2!(x, y, i8s, from_i8s, |a: i8, b: i8| a.min(b)),
        119 => map2!(x, y, u8s, from_u8s, |a: u8, b: u8| a.min(b)),
        120 => map2!(x, y, i8s, from_i8s, |a: i8, b: i8| a.max(b)),
        121 => map2!(x, y, u8s, from_u8s, |a: u8, b: u8| a.max(b)),
        123 => map2!(
            x,
            y,
            u8s,
            from_u8s,
            |a: u8, b: u8| (a as u16 + b as u16).div_ceil(2) as u8
        ),
        130 | 0x111 => map2!(x, y, i16s, from_i16s, |a: i16, b: i16| sat16s(
            (a as i32 * b as i32 + 0x4000) >> 15
        )),
        142 => map2!(x, y, u16s, from_u16s, |a: u16, b: u16| a.wrapping_add(b)),
        143 => map2!(x, y, i16s, from_i16s, |a: i16, b: i16| a.saturating_add(b)),
        144 => map2!(x, y, u16s, from_u16s, |a: u16, b: u16| a.saturating_add(b)),
        145 => map2!(x, y, u16s, from_u16s, |a: u16, b: u16| a.wrapping_sub(b)),
        146 => map2!(x, y, i16s, from_i16s, |a: i16, b: i16| a.saturating_sub(b)),
        147 => map2!(x, y, u16s, from_u16s, |a: u16, b: u16| a.saturating_sub(b)),
        149 => map2!(x, y, u16s, from_u16s, |a: u16, b: u16| a.wrapping_mul(b)),
        150 => map2!(x, y, i16s, from_i16s, |a: i16, b: i16| a.min(b)),
        151 => map2!(x, y, u16s, from_u16s, |a: u16, b: u16| a.min(b)),
        152 => map2!(x, y, i16s, from_i16s, |a: i16, b: i16| a.max(b)),
        153 => map2!(x, y, u16s, from_u16s, |a: u16, b: u16| a.max(b)),
        155 => map2!(
            x,
            y,
            u16s,
            from_u16s,
            |a: u16, b: u16| (a as u32 + b as u32).div_ceil(2) as u16
        ),
        156..=159 => {
            let off = if op == 157 || op == 159 { 8 } else { 0 };
            let p = if op <= 157 {
                extmul(&i8s(x), &i8s(y), off, 8)
            } else {
                extmul(&u8s(x), &u8s(y), off, 8)
            };
            let mut o = [0u16; 8];
            for i in 0..8 {
                o[i] = p[i] as u16;
            }
            from_u16s(o)
        }
        174 => map2!(x, y, u32s, from_u32s, |a: u32, b: u32| a.wrapping_add(b)),
        177 => map2!(x, y, u32s, from_u32s, |a: u32, b: u32| a.wrapping_sub(b)),
        181 => map2!(x, y, u32s, from_u32s, |a: u32, b: u32| a.wrapping_mul(b)),
        182 => map2!(x, y, i32s, from_i32s, |a: i32, b: i32| a.min(b)),
        183 => map2!(x, y, u32s, from_u32s, |a: u32, b: u32| a.min(b)),
        184 => map2!(x, y, i32s, from_i32s, |a: i32, b: i32| a.max(b)),
        185 => map2!(x, y, u32s, from_u32s, |a: u32, b: u32| a.max(b)),
        186 => {
            let a = i16s(x);
            let b = i16s(y);
            let mut o = [0i32; 4];
            for i in 0..4 {
                o[i] = (a[2 * i] as i32 * b[2 * i] as i32)
                    .wrapping_add(a[2 * i + 1] as i32 * b[2 * i + 1] as i32);
            }
            from_i32s(o)
        }
        188..=191 => {
            let off = if op == 189 || op == 191 { 4 } else { 0 };
            let p = if op <= 189 {
                extmul(&i16s(x), &i16s(y), off, 4)
            } else {
                extmul(&u16s(x), &u16s(y), off, 4)
            };
            from_u32s([p[0] as u32, p[1] as u32, p[2] as u32, p[3] as u32])
        }
        206 => map2!(x, y, u64s, from_u64s, |a: u64, b: u64| a.wrapping_add(b)),
        209 => map2!(x, y, u64s, from_u64s, |a: u64, b: u64| a.wrapping_sub(b)),
        213 => map2!(x, y, u64s, from_u64s, |a: u64, b: u64| a.wrapping_mul(b)),
        220..=223 => {
            let a = i32s(x);
            let b = i32s(y);
            let ua = u32s(x);
            let ub = u32s(y);
            let off = if op == 221 || op == 223 { 2 } else { 0 };
            let mut o = [0u64; 2];
            for i in 0..2 {
                o[i] = if op <= 221 {
                    (a[off + i] as i64).wrapping_mul(b[off + i] as i64) as u64
                } else {
                    (ua[off + i] as u64).wrapping_mul(ub[off + i] as u64)
                };
            }
            from_u64s(o)
        }
        228 => map2!(x, y, f32s, from_f32s, |a: f32, b: f32| a + b),
        229 => map2!(x, y, f32s, from_f32s, |a: f32, b: f32| a - b),
        230 => map2!(x, y, f32s, from_f32s, |a: f32, b: f32| a * b),
        231 => map2!(x, y, f32s, from_f32s, |a: f32, b: f32| a / b),
        232 | 0x10D => map2!(x, y, f32s, from_f32s, fmin32),
        233 | 0x10E => map2!(x, y, f32s, from_f32s, fmax32),
        234 => map2!(x, y, f32s, from_f32s, pmin32),
        235 => map2!(x, y, f32s, from_f32s, pmax32),
        240 => map2!(x, y, f64s, from_f64s, |a: f64, b: f64| a + b),
        241 => map2!(x, y, f64s, from_f64s, |a: f64, b: f64| a - b),
        242 => map2!(x, y, f64s, from_f64s, |a: f64, b: f64| a * b),
        243 => map2!(x, y, f64s, from_f64s, |a: f64, b: f64| a / b),
        244 | 0x10F => map2!(x, y, f64s, from_f64s, fmin64),
        245 | 0x110 => map2!(x, y, f64s, from_f64s, fmax64),
        246 => map2!(x, y, f64s, from_f64s, pmin64),
        247 => map2!(x, y, f64s, from_f64s, pmax64),
        0x112 => {
            let a = i8s(x);
            let b = i8s(y);
            let mut o = [0i16; 8];
            for i in 0..8 {
                let s =
                    a[2 * i] as i32 * b[2 * i] as i32 + a[2 * i + 1] as i32 * b[2 * i + 1] as i32;
                // Escolha determinística entre as permitidas: com sinal ×
                // com sinal, resultado em 16 bits com volta (como o `sdot`).
                o[i] = s as i16;
            }
            from_i16s(o)
        }
        _ => 0,
    }
}

/// Três operandos v128 em `base`, `base+2`, `base+4`.
pub(crate) fn ter(op: u16, r: &mut [u64], base: u32) {
    let a = get(r, base);
    let b = get(r, base + 2);
    let c = get(r, base + 4);
    let v = match op {
        82 | 0x109..=0x10C => (a & c) | (b & !c),
        0x105 | 0x106 => {
            let (x, y, z) = (f32s(a), f32s(b), f32s(c));
            let mut o = [0f32; 4];
            for i in 0..4 {
                let p = x[i] * y[i];
                o[i] = if op == 0x105 { p + z[i] } else { -p + z[i] };
            }
            from_f32s(o)
        }
        0x107 | 0x108 => {
            let (x, y, z) = (f64s(a), f64s(b), f64s(c));
            let mut o = [0f64; 2];
            for i in 0..2 {
                let p = x[i] * y[i];
                o[i] = if op == 0x107 { p + z[i] } else { -p + z[i] };
            }
            from_f64s(o)
        }
        0x113 => {
            let x = i8s(a);
            let y = i8s(b);
            let acc = i32s(c);
            let mut o = [0i32; 4];
            for i in 0..4 {
                let mut s = 0i32;
                for k in 0..2 {
                    let j = 4 * i + 2 * k;
                    let p = x[j] as i32 * y[j] as i32 + x[j + 1] as i32 * y[j + 1] as i32;
                    // Soma em 32 bits (como `sdot`/`vpdpbssd`).
                    s += p;
                }
                o[i] = s.wrapping_add(acc[i]);
            }
            from_i32s(o)
        }
        _ => 0,
    };
    put(r, base, v);
}

fn mem_at(mem: &[u8], ea: usize, n: usize) -> Option<&[u8]> {
    mem.get(ea..ea.checked_add(n)?)
}

pub(crate) fn load(op: u16, mem: &[u8], ea: usize) -> Option<u128> {
    let n = match op {
        0 => 16,
        1..=6 | 10 | 93 => 8,
        7 => 1,
        8 => 2,
        9 | 92 => 4,
        _ => 16,
    };
    let b = mem_at(mem, ea, n)?;
    let mut w = [0u8; 16];
    w[..n].copy_from_slice(b);
    let raw = u128::from_le_bytes(w);
    Some(match op {
        0 => raw,
        1 => {
            let x = i8s(raw);
            let mut o = [0i16; 8];
            for i in 0..8 {
                o[i] = x[i] as i16;
            }
            from_i16s(o)
        }
        2 => {
            let x = u8s(raw);
            let mut o = [0u16; 8];
            for i in 0..8 {
                o[i] = x[i] as u16;
            }
            from_u16s(o)
        }
        3 => {
            let x = i16s(raw);
            from_i32s([x[0] as i32, x[1] as i32, x[2] as i32, x[3] as i32])
        }
        4 => {
            let x = u16s(raw);
            from_u32s([x[0] as u32, x[1] as u32, x[2] as u32, x[3] as u32])
        }
        5 => {
            let x = i32s(raw);
            from_i64s([x[0] as i64, x[1] as i64])
        }
        6 => {
            let x = u32s(raw);
            from_u64s([x[0] as u64, x[1] as u64])
        }
        7 => from_u8s([b[0]; 16]),
        8 => from_u16s([raw as u16; 8]),
        9 => from_u32s([raw as u32; 4]),
        10 => from_u64s([raw as u64; 2]),
        _ => raw,
    })
}

fn lane_width(op: u16) -> usize {
    match op {
        84 | 88 => 1,
        85 | 89 => 2,
        86 | 90 => 4,
        _ => 8,
    }
}

pub(crate) fn load_lane(op: u16, mem: &[u8], ea: usize, v: u128, lane: u32) -> Option<u128> {
    let w = lane_width(op);
    let b = mem_at(mem, ea, w)?;
    let mut bytes = v.to_le_bytes();
    let at = lane as usize * w;
    bytes[at..at + w].copy_from_slice(b);
    Some(u128::from_le_bytes(bytes))
}

pub(crate) fn store_lane(op: u16, mem: &mut [u8], ea: usize, v: u128, lane: u32) -> bool {
    let w = lane_width(op);
    let Some(end) = ea.checked_add(w) else {
        return false;
    };
    let Some(dst) = mem.get_mut(ea..end) else {
        return false;
    };
    let bytes = v.to_le_bytes();
    let at = lane as usize * w;
    dst.copy_from_slice(&bytes[at..at + w]);
    true
}

pub(crate) fn extract(op: u16, r: &mut [u64], d: u32, s: u32, lane: u32) {
    let v = get(r, s);
    let l = lane as usize;
    r[d as usize] = match op {
        21 => i8s(v)[l] as i32 as u32 as u64,
        22 => u8s(v)[l] as u64,
        24 => i16s(v)[l] as i32 as u32 as u64,
        25 => u16s(v)[l] as u64,
        27 => u32s(v)[l] as u64,
        29 => u64s(v)[l],
        31 => u32s(v)[l] as u64,
        _ => u64s(v)[l],
    };
}

pub(crate) fn replace(op: u16, r: &mut [u64], d: u32, a: u32, b: u32, lane: u32) {
    let v = get(r, a);
    let x = r[b as usize];
    let l = lane as usize;
    let out = match op {
        23 => {
            let mut t = u8s(v);
            t[l] = x as u8;
            from_u8s(t)
        }
        26 => {
            let mut t = u16s(v);
            t[l] = x as u16;
            from_u16s(t)
        }
        28 | 32 => {
            let mut t = u32s(v);
            t[l] = x as u32;
            from_u32s(t)
        }
        _ => {
            let mut t = u64s(v);
            t[l] = x;
            from_u64s(t)
        }
    };
    put(r, d, out);
}
