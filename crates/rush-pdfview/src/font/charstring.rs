//! Interpretador dos programas de glifo do Type 1 e do Type 2 (CFF).

use rush_canvas::Path;

const MAX_OPS: u32 = 200_000;
const MAX_CALLS: u32 = 12;

/// Caminho em unidades da fonte, com fechamento automático dos contornos.
pub struct Pen {
    pub path: Path,
    pub x: f32,
    pub y: f32,
    open: bool,
}

impl Pen {
    pub fn new() -> Pen {
        Pen {
            path: Path::new(),
            x: 0.0,
            y: 0.0,
            open: false,
        }
    }

    pub fn close(&mut self) {
        if self.open {
            self.path.close();
            self.open = false;
        }
    }

    fn mv(&mut self, dx: f32, dy: f32) {
        self.close();
        self.x += dx;
        self.y += dy;
        self.path.move_to(self.x, self.y);
        self.open = true;
    }

    fn line(&mut self, dx: f32, dy: f32) {
        self.x += dx;
        self.y += dy;
        self.path.line_to(self.x, self.y);
        self.open = true;
    }

    fn curve(&mut self, d: [f32; 6]) {
        let (x1, y1) = (self.x + d[0], self.y + d[1]);
        let (x2, y2) = (x1 + d[2], y1 + d[3]);
        self.x = x2 + d[4];
        self.y = y2 + d[5];
        self.path.bezier_to(x1, y1, x2, y2, self.x, self.y);
        self.open = true;
    }
}

/// Type 2. `seac`: monta um glifo a partir de dois da codificação padrão.
pub struct Type2<'a> {
    pub global: &'a [&'a [u8]],
    pub local: &'a [&'a [u8]],
    pub pen: Pen,
    stack: Vec<f32>,
    hints: usize,
    /// A largura (opcional) já foi tirada da pilha?
    width: bool,
    ops: u32,
    done: bool,
    trans: [f32; 32],
    /// `endchar` com 4 argumentos: (dx, dy, base, acento).
    pub seac: Option<(f32, f32, u8, u8)>,
}

fn bias(n: usize) -> i32 {
    match n {
        0..=1239 => 107,
        1240..=33899 => 1131,
        _ => 32768,
    }
}

impl<'a> Type2<'a> {
    pub fn new(global: &'a [&'a [u8]], local: &'a [&'a [u8]]) -> Type2<'a> {
        Type2 {
            global,
            local,
            pen: Pen::new(),
            stack: Vec::with_capacity(48),
            hints: 0,
            width: false,
            ops: 0,
            done: false,
            trans: [0.0; 32],
            seac: None,
        }
    }

    pub fn run(&mut self, code: &[u8]) {
        self.exec(code, 0);
        self.pen.close();
    }

    fn arg(&self, i: usize) -> f32 {
        self.stack.get(i).copied().unwrap_or(0.0)
    }

    /// Descarta a largura se sobra um argumento além de `n`.
    fn take_width(&mut self, extra: bool) {
        if !self.width {
            self.width = true;
            if extra && !self.stack.is_empty() {
                self.stack.remove(0);
            }
        }
    }

    fn exec(&mut self, c: &[u8], depth: u32) -> Option<()> {
        if depth > MAX_CALLS {
            return None;
        }
        let mut i = 0;
        while i < c.len() && !self.done {
            self.ops += 1;
            if self.ops > MAX_OPS {
                self.done = true;
                return None;
            }
            let b = c[i];
            i += 1;
            match b {
                28 => {
                    self.stack
                        .push(i16::from_be_bytes([*c.get(i)?, *c.get(i + 1)?]) as f32);
                    i += 2;
                }
                32..=246 => self.stack.push(b as f32 - 139.0),
                247..=250 => {
                    self.stack
                        .push((b as f32 - 247.0) * 256.0 + *c.get(i)? as f32 + 108.0);
                    i += 1;
                }
                251..=254 => {
                    self.stack
                        .push(-(b as f32 - 251.0) * 256.0 - *c.get(i)? as f32 - 108.0);
                    i += 1;
                }
                255 => {
                    let v = i32::from_be_bytes(c.get(i..i + 4)?.try_into().ok()?);
                    self.stack.push(v as f32 / 65536.0);
                    i += 4;
                }
                10 | 29 => {
                    let t = if b == 10 { self.local } else { self.global };
                    let n = self.stack.pop()? as i32 + bias(t.len());
                    let s = *t.get(usize::try_from(n).ok()?)?;
                    self.exec(s, depth + 1)?;
                }
                11 => return Some(()),
                19 | 20 => {
                    // Os argumentos que restam são de um vstem implícito.
                    self.take_width(self.stack.len() % 2 == 1);
                    self.hints += self.stack.len() / 2;
                    self.stack.clear();
                    i += self.hints.div_ceil(8);
                }
                1 | 3 | 18 | 23 => {
                    self.take_width(self.stack.len() % 2 == 1);
                    self.hints += self.stack.len() / 2;
                    self.stack.clear();
                }
                12 => {
                    let e = *c.get(i)?;
                    i += 1;
                    self.escape(e)?;
                }
                _ => {
                    self.draw(b);
                    self.stack.clear();
                }
            }
            if self.stack.len() > 513 {
                return None;
            }
        }
        Some(())
    }

    fn draw(&mut self, op: u8) {
        match op {
            21 => {
                self.take_width(self.stack.len() > 2);
                self.pen.mv(self.arg(0), self.arg(1));
            }
            22 => {
                self.take_width(self.stack.len() > 1);
                self.pen.mv(self.arg(0), 0.0);
            }
            4 => {
                self.take_width(self.stack.len() > 1);
                self.pen.mv(0.0, self.arg(0));
            }
            14 => {
                let n = self.stack.len();
                self.take_width(n == 1 || n == 5);
                if self.stack.len() >= 4 {
                    self.seac = Some((
                        self.arg(0),
                        self.arg(1),
                        self.arg(2) as u8,
                        self.arg(3) as u8,
                    ));
                }
                self.done = true;
            }
            _ => {}
        }
        let s = &self.stack;
        let p = &mut self.pen;
        let six = |c: &[f32]| [c[0], c[1], c[2], c[3], c[4], c[5]];
        match op {
            5 => s.chunks_exact(2).for_each(|c| p.line(c[0], c[1])),
            6 | 7 => {
                for (i, v) in s.iter().enumerate() {
                    if (i % 2 == 0) == (op == 6) {
                        p.line(*v, 0.0);
                    } else {
                        p.line(0.0, *v);
                    }
                }
            }
            8 => s.chunks_exact(6).for_each(|c| p.curve(six(c))),
            24 => {
                let n = s.len().saturating_sub(2) / 6 * 6;
                s[..n].chunks_exact(6).for_each(|c| p.curve(six(c)));
                if let [a, b, ..] = s[n..] {
                    p.line(a, b);
                }
            }
            25 => {
                let n = s.len().saturating_sub(6) / 2 * 2;
                s[..n].chunks_exact(2).for_each(|c| p.line(c[0], c[1]));
                if s.len() >= n + 6 {
                    p.curve(six(&s[n..]));
                }
            }
            26 => {
                let (mut dx, r) = if s.len() % 4 == 1 {
                    (s[0], &s[1..])
                } else {
                    (0.0, &s[..])
                };
                for c in r.chunks_exact(4) {
                    p.curve([dx, c[0], c[1], c[2], 0.0, c[3]]);
                    dx = 0.0;
                }
            }
            27 => {
                let (mut dy, r) = if s.len() % 4 == 1 {
                    (s[0], &s[1..])
                } else {
                    (0.0, &s[..])
                };
                for c in r.chunks_exact(4) {
                    p.curve([c[0], dy, c[1], c[2], c[3], 0.0]);
                    dy = 0.0;
                }
            }
            30 | 31 => {
                let mut horiz = op == 31;
                let n = s.len() / 4;
                for (i, c) in s.chunks_exact(4).enumerate() {
                    let last = if i + 1 == n && s.len() % 4 == 1 {
                        s[s.len() - 1]
                    } else {
                        0.0
                    };
                    if horiz {
                        p.curve([c[0], 0.0, c[1], c[2], last, c[3]]);
                    } else {
                        p.curve([0.0, c[0], c[1], c[2], c[3], last]);
                    }
                    horiz = !horiz;
                }
            }
            _ => {}
        }
    }

    fn escape(&mut self, e: u8) -> Option<()> {
        let s = &mut self.stack;
        let r = match e {
            34..=37 => {
                let a = |i: usize| s.get(i).copied().unwrap_or(0.0);
                let (c1, c2) = match e {
                    // hflex, flex, hflex1, flex1.
                    34 => (
                        [a(0), 0.0, a(1), a(2), a(3), 0.0],
                        [a(4), 0.0, a(5), -a(2), a(6), 0.0],
                    ),
                    35 => (
                        [a(0), a(1), a(2), a(3), a(4), a(5)],
                        [a(6), a(7), a(8), a(9), a(10), a(11)],
                    ),
                    36 => (
                        [a(0), a(1), a(2), a(3), a(4), 0.0],
                        [a(5), 0.0, a(6), a(7), a(8), -(a(1) + a(3) + a(7))],
                    ),
                    _ => {
                        let dx: f32 = (0..5).map(|i| a(i * 2)).sum();
                        let dy: f32 = (0..5).map(|i| a(i * 2 + 1)).sum();
                        let (x, y) = if dx.abs() > dy.abs() {
                            (a(10), -dy)
                        } else {
                            (-dx, a(10))
                        };
                        (
                            [a(0), a(1), a(2), a(3), a(4), a(5)],
                            [a(6), a(7), a(8), a(9), x, y],
                        )
                    }
                };
                self.pen.curve(c1);
                self.pen.curve(c2);
                self.stack.clear();
                return Some(());
            }
            9 => s.pop()?.abs(),
            14 => -s.pop()?,
            18 => {
                s.pop()?;
                return Some(());
            }
            20 => {
                let i = s.pop()? as usize;
                let v = s.pop()?;
                *self.trans.get_mut(i)? = v;
                return Some(());
            }
            21 => *self.trans.get(s.pop()? as usize)?,
            22 => {
                let (v2, v1, s2, s1) = (s.pop()?, s.pop()?, s.pop()?, s.pop()?);
                if v1 <= v2 {
                    s1
                } else {
                    s2
                }
            }
            23 => 0.5,
            26 => s.pop()?.max(0.0).sqrt(),
            27 => *s.last()?,
            28 => {
                let n = s.len().checked_sub(2)?;
                s.swap(n, n + 1);
                return Some(());
            }
            29 => {
                let i = s.pop()?.max(0.0) as usize;
                *s.get(s.len().checked_sub(i + 1)?)?
            }
            30 => {
                let j = s.pop()? as i64;
                let n = s.pop()?.max(0.0) as usize;
                let at = s.len().checked_sub(n)?;
                if n > 0 {
                    s[at..].rotate_right(j.rem_euclid(n as i64) as usize);
                }
                return Some(());
            }
            5 => {
                let v = s.pop()?;
                (v == 0.0) as u8 as f32
            }
            3 | 4 | 10 | 11 | 12 | 15 | 24 => {
                let b = s.pop()?;
                let a = s.pop()?;
                match e {
                    3 => (a != 0.0 && b != 0.0) as u8 as f32,
                    4 => (a != 0.0 || b != 0.0) as u8 as f32,
                    10 => a + b,
                    11 => a - b,
                    12 if b == 0.0 => 0.0,
                    12 => a / b,
                    15 => (a == b) as u8 as f32,
                    _ => a * b,
                }
            }
            _ => {
                s.clear();
                return Some(());
            }
        };
        s.push(r);
        Some(())
    }
}

/// Type 1 (já decifrado).
pub struct Type1<'a> {
    pub subrs: &'a [Vec<u8>],
    pub pen: Pen,
    pub width: f32,
    stack: Vec<f32>,
    /// Pilha do interpretador PostScript (`callothersubr`/`pop`).
    ps: Vec<f32>,
    flex: Option<Vec<(f32, f32)>>,
    ops: u32,
    done: bool,
    pub seac: Option<(f32, f32, u8, u8)>,
}

impl<'a> Type1<'a> {
    pub fn new(subrs: &'a [Vec<u8>]) -> Type1<'a> {
        Type1 {
            subrs,
            pen: Pen::new(),
            width: 0.0,
            stack: Vec::with_capacity(24),
            ps: Vec::new(),
            flex: None,
            ops: 0,
            done: false,
            seac: None,
        }
    }

    pub fn run(&mut self, code: &[u8]) {
        self.exec(code, 0);
        self.pen.close();
    }

    fn mv(&mut self, dx: f32, dy: f32) {
        if let Some(f) = &mut self.flex {
            self.pen.x += dx;
            self.pen.y += dy;
            f.push((self.pen.x, self.pen.y));
        } else {
            self.pen.mv(dx, dy);
        }
    }

    fn exec(&mut self, c: &[u8], depth: u32) -> Option<()> {
        if depth > MAX_CALLS {
            return None;
        }
        let mut i = 0;
        while i < c.len() && !self.done {
            self.ops += 1;
            if self.ops > MAX_OPS || self.stack.len() > 256 {
                self.done = true;
                return None;
            }
            let b = c[i];
            i += 1;
            let a = |s: &Self, k: usize| s.stack.get(k).copied().unwrap_or(0.0);
            match b {
                32..=246 => self.stack.push(b as f32 - 139.0),
                247..=250 => {
                    self.stack
                        .push((b as f32 - 247.0) * 256.0 + *c.get(i)? as f32 + 108.0);
                    i += 1;
                }
                251..=254 => {
                    self.stack
                        .push(-(b as f32 - 251.0) * 256.0 - *c.get(i)? as f32 - 108.0);
                    i += 1;
                }
                255 => {
                    self.stack
                        .push(i32::from_be_bytes(c.get(i..i + 4)?.try_into().ok()?) as f32);
                    i += 4;
                }
                10 => {
                    let n = self.stack.pop()?;
                    let subrs = self.subrs;
                    let s = subrs.get(n.max(0.0) as usize)?;
                    self.exec(s, depth + 1)?;
                }
                11 => return Some(()),
                12 => {
                    let e = *c.get(i)?;
                    i += 1;
                    match e {
                        6 => {
                            // asb adx ady bchar achar.
                            let dx = self.pen.x + a(self, 1) - a(self, 0);
                            self.seac = Some((dx, a(self, 2), a(self, 3) as u8, a(self, 4) as u8));
                            self.done = true;
                        }
                        7 => {
                            self.pen.x = a(self, 0);
                            self.pen.y = a(self, 1);
                            self.width = a(self, 2);
                            self.stack.clear();
                        }
                        12 => {
                            let d = self.stack.pop()?;
                            let n = self.stack.pop()?;
                            self.stack.push(if d == 0.0 { 0.0 } else { n / d });
                        }
                        16 => self.other()?,
                        17 => {
                            let v = self.ps.pop().unwrap_or(0.0);
                            self.stack.push(v);
                        }
                        33 => {
                            self.pen.x = a(self, 0);
                            self.pen.y = a(self, 1);
                            self.stack.clear();
                        }
                        _ => self.stack.clear(),
                    }
                }
                _ => {
                    match b {
                        13 => {
                            self.pen.x = a(self, 0);
                            self.width = a(self, 1);
                        }
                        21 => self.mv(a(self, 0), a(self, 1)),
                        22 => self.mv(a(self, 0), 0.0),
                        4 => self.mv(0.0, a(self, 0)),
                        5 => self.pen.line(a(self, 0), a(self, 1)),
                        6 => self.pen.line(a(self, 0), 0.0),
                        7 => self.pen.line(0.0, a(self, 0)),
                        8 => self.pen.curve(std::array::from_fn(|k| a(self, k))),
                        9 => self.pen.close(),
                        14 => self.done = true,
                        30 => self.pen.curve([
                            0.0,
                            a(self, 0),
                            a(self, 1),
                            a(self, 2),
                            a(self, 3),
                            0.0,
                        ]),
                        31 => self.pen.curve([
                            a(self, 0),
                            0.0,
                            a(self, 1),
                            a(self, 2),
                            0.0,
                            a(self, 3),
                        ]),
                        _ => {}
                    }
                    self.stack.clear();
                }
            }
        }
        Some(())
    }

    /// `callothersubr`: flex (0 a 2) e troca de dicas (3).
    fn other(&mut self) -> Option<()> {
        let which = self.stack.pop()? as i32;
        let n = self.stack.pop()?.max(0.0) as usize;
        let at = self.stack.len().checked_sub(n)?;
        let args: Vec<f32> = self.stack.drain(at..).collect();
        match which {
            1 => self.flex = Some(Vec::new()),
            2 => {}
            0 => {
                let f = self.flex.take()?;
                if f.len() >= 7 {
                    // O 1º ponto é o de referência.
                    let p = &mut self.pen;
                    p.path
                        .bezier_to(f[1].0, f[1].1, f[2].0, f[2].1, f[3].0, f[3].1);
                    p.path
                        .bezier_to(f[4].0, f[4].1, f[5].0, f[5].1, f[6].0, f[6].1);
                    (p.x, p.y) = f[6];
                    p.open = true;
                }
                self.ps = vec![self.pen.y, self.pen.x];
            }
            3 => self.ps = vec![3.0],
            _ => self.ps = args.into_iter().rev().collect(),
        }
        Some(())
    }
}
