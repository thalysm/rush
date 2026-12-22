//! Decodificador aritmético MQ, comum ao JBIG2 e ao JPEG 2000.

/// (Qe, próximo se MPS, próximo se LPS, troca o MPS).
#[rustfmt::skip]
const QE: [(u16, u8, u8, bool); 47] = [
    (0x5601,1,1,true),(0x3401,2,6,false),(0x1801,3,9,false),(0x0ac1,4,12,false),(0x0521,5,29,false),
    (0x0221,38,33,false),(0x5601,7,6,true),(0x5401,8,14,false),(0x4801,9,14,false),(0x3801,10,14,false),
    (0x3001,11,17,false),(0x2401,12,18,false),(0x1c01,13,20,false),(0x1601,29,21,false),(0x5601,15,14,true),
    (0x5401,16,14,false),(0x5101,17,15,false),(0x4801,18,16,false),(0x3801,19,17,false),(0x3401,20,18,false),
    (0x3001,21,19,false),(0x2801,22,19,false),(0x2401,23,20,false),(0x2201,24,21,false),(0x1c01,25,22,false),
    (0x1801,26,23,false),(0x1601,27,24,false),(0x1401,28,25,false),(0x1201,29,26,false),(0x1101,30,27,false),
    (0x0ac1,31,28,false),(0x09c1,32,29,false),(0x08a1,33,30,false),(0x0521,34,31,false),(0x0441,35,32,false),
    (0x02a1,36,33,false),(0x0221,37,34,false),(0x0141,38,35,false),(0x0111,39,36,false),(0x0085,40,37,false),
    (0x0049,41,38,false),(0x0025,42,39,false),(0x0015,43,40,false),(0x0009,44,41,false),(0x0005,45,42,false),
    (0x0001,45,43,false),(0x5601,46,46,false),
];

/// Contexto: estado e símbolo mais provável.
#[derive(Clone, Copy, Default, Debug)]
pub struct Cx {
    i: u8,
    mps: u8,
}

impl Cx {
    pub fn new(i: u8) -> Cx {
        Cx { i, mps: 0 }
    }
}

pub struct Mq<'a> {
    d: &'a [u8],
    bp: usize,
    c: u32,
    a: u32,
    ct: u32,
}

impl<'a> Mq<'a> {
    pub fn new(d: &'a [u8]) -> Mq<'a> {
        let mut m = Mq {
            d,
            bp: 0,
            c: (d.first().copied().unwrap_or(0xff) as u32) << 16,
            a: 0x8000,
            ct: 0,
        };
        m.byte();
        m.c <<= 7;
        m.ct -= 7;
        m
    }

    fn at(&self, i: usize) -> u32 {
        self.d.get(i).copied().unwrap_or(0xff) as u32
    }

    fn byte(&mut self) {
        if self.at(self.bp) == 0xff {
            let n = self.at(self.bp + 1);
            if n > 0x8f {
                self.c += 0xff00;
                self.ct = 8;
            } else {
                self.bp += 1;
                self.c += n << 9;
                self.ct = 7;
            }
        } else {
            self.bp += 1;
            self.c += self.at(self.bp) << 8;
            self.ct = 8;
        }
    }

    /// Já leu bem além do fim dos dados?
    pub fn exhausted(&self) -> bool {
        self.bp > self.d.len() + 64
    }

    #[inline]
    pub fn bit(&mut self, cx: &mut Cx) -> u32 {
        let (qe, nm, nl, sw) = QE[cx.i as usize];
        let qe = qe as u32;
        self.a -= qe;
        let d;
        if self.c >> 16 < qe {
            if self.a < qe {
                d = cx.mps;
                cx.i = nm;
            } else {
                d = 1 - cx.mps;
                if sw {
                    cx.mps = d;
                }
                cx.i = nl;
            }
            self.a = qe;
        } else {
            self.c -= qe << 16;
            if self.a & 0x8000 != 0 {
                return cx.mps as u32;
            }
            if self.a < qe {
                d = 1 - cx.mps;
                if sw {
                    cx.mps = d;
                }
                cx.i = nl;
            } else {
                d = cx.mps;
                cx.i = nm;
            }
        }
        while self.a & 0x8000 == 0 {
            if self.ct == 0 {
                self.byte();
            }
            self.a <<= 1;
            self.c <<= 1;
            self.ct -= 1;
        }
        d as u32
    }
}
