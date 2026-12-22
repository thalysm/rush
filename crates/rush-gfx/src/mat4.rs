//! Matriz 4×4 das transformações 3D do CSS.

use crate::Affine;

/// Por colunas, como em `matrix3d()`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mat4(pub [f32; 16]);

impl From<Affine> for Mat4 {
    fn from(m: Affine) -> Mat4 {
        let mut o = Mat4::IDENTITY;
        (o.0[0], o.0[1], o.0[4], o.0[5]) = (m.a, m.b, m.c, m.d);
        (o.0[12], o.0[13]) = (m.e, m.f);
        o
    }
}

impl Mat4 {
    pub const IDENTITY: Mat4 = Mat4([
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ]);

    pub fn translate(x: f32, y: f32, z: f32) -> Mat4 {
        let mut m = Mat4::IDENTITY;
        (m.0[12], m.0[13], m.0[14]) = (x, y, z);
        m
    }

    pub fn scale(x: f32, y: f32, z: f32) -> Mat4 {
        let mut m = Mat4::IDENTITY;
        (m.0[0], m.0[5], m.0[10]) = (x, y, z);
        m
    }

    /// `perspective(d)`.
    pub fn perspective(d: f32) -> Mat4 {
        let mut m = Mat4::IDENTITY;
        m.0[11] = -1.0 / d.max(1.0);
        m
    }

    /// `rotate3d(x, y, z, graus)`.
    pub fn rotate(x: f32, y: f32, z: f32, deg: f32) -> Mat4 {
        let l = (x * x + y * y + z * z).sqrt();
        if l < 1e-6 {
            return Mat4::IDENTITY;
        }
        let (x, y, z) = (x / l, y / l, z / l);
        let (s, c) = deg.to_radians().sin_cos();
        let k = 1.0 - c;
        Mat4([
            x * x * k + c,
            x * y * k + z * s,
            x * z * k - y * s,
            0.0,
            x * y * k - z * s,
            y * y * k + c,
            y * z * k + x * s,
            0.0,
            x * z * k + y * s,
            y * z * k - x * s,
            z * z * k + c,
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
        ])
    }

    /// `self × o`: aplica `o` primeiro.
    pub fn then(&self, o: &Mat4) -> Mat4 {
        let mut r = [0.0; 16];
        for c in 0..4 {
            for l in 0..4 {
                r[c * 4 + l] = (0..4).map(|k| self.0[k * 4 + l] * o.0[c * 4 + k]).sum();
            }
        }
        Mat4(r)
    }

    /// Profundidade do ponto (x, y, 0), em direção a quem olha.
    pub fn depth(&self, x: f32, y: f32) -> f32 {
        let m = &self.0;
        let w = m[3] * x + m[7] * y + m[15];
        (m[2] * x + m[6] * y + m[14]) / w.abs().max(1e-3)
    }

    /// A face de trás do plano está virada para quem olha?
    pub fn backfacing(&self) -> bool {
        // Sinal do elemento (z, z) da inversa: cofator vezes determinante.
        let m = |l: usize, c: usize| self.0[c * 4 + l];
        let det3 = |ls: [usize; 3], cs: [usize; 3]| {
            let e = |i: usize, j: usize| m(ls[i], cs[j]);
            e(0, 0) * (e(1, 1) * e(2, 2) - e(1, 2) * e(2, 1))
                - e(0, 1) * (e(1, 0) * e(2, 2) - e(1, 2) * e(2, 0))
                + e(0, 2) * (e(1, 0) * e(2, 1) - e(1, 1) * e(2, 0))
        };
        let others = |k: usize| match k {
            0 => [1, 2, 3],
            1 => [0, 2, 3],
            2 => [0, 1, 3],
            _ => [0, 1, 2],
        };
        let det: f32 = (0..4)
            .map(|c| {
                let sign = if c % 2 == 0 { 1.0 } else { -1.0 };
                sign * m(0, c) * det3(others(0), others(c))
            })
            .sum();
        det3(others(2), others(2)) * det < 0.0
    }

    /// Achata o plano z = 0 na tela. Sem perspectiva o resultado é exato;
    /// com ela, é a aproximação afim em torno de (x, y): tamanho, posição e
    /// inclinação certos ali, sem a convergência das bordas. `None`: atrás
    /// de quem olha.
    pub fn flatten(&self, x: f32, y: f32) -> Option<Affine> {
        let m = &self.0;
        let w = m[3] * x + m[7] * y + m[15];
        if w < 1e-3 || !w.is_finite() {
            return None;
        }
        let px = (m[0] * x + m[4] * y + m[12]) / w;
        let py = (m[1] * x + m[5] * y + m[13]) / w;
        // Derivadas de X/W e Y/W.
        let (a, c) = ((m[0] - px * m[3]) / w, (m[4] - px * m[7]) / w);
        let (b, d) = ((m[1] - py * m[3]) / w, (m[5] - py * m[7]) / w);
        Some(Affine::new(
            a,
            b,
            c,
            d,
            px - a * x - c * y,
            py - b * x - d * y,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn affine_round_trips() {
        let m = Affine::new(2.0, 0.5, -0.25, 3.0, 10.0, 20.0);
        let f = Mat4::from(m).flatten(7.0, 9.0).unwrap();
        for (p, q) in [(f.a, m.a), (f.b, m.b), (f.c, m.c), (f.d, m.d), (f.e, m.e)] {
            assert!((p - q).abs() < 1e-3, "{f:?}");
        }
    }

    #[test]
    fn perspective_scales_by_depth() {
        let m = Mat4::perspective(100.0).then(&Mat4::translate(0.0, 0.0, 50.0));
        let f = m.flatten(10.0, 0.0).unwrap();
        assert!((f.apply(10.0, 0.0).0 - 20.0).abs() < 1e-3);
        assert!((f.a - 2.0).abs() < 1e-3);
        assert!(m.depth(0.0, 0.0) > 0.0);
        let behind = Mat4::perspective(100.0).then(&Mat4::translate(0.0, 0.0, 150.0));
        assert!(behind.flatten(0.0, 0.0).is_none());
    }

    #[test]
    fn back_face_only_when_turned_around() {
        assert!(Mat4::rotate(0.0, 1.0, 0.0, 180.0).backfacing());
        assert!(!Mat4::rotate(0.0, 1.0, 0.0, 60.0).backfacing());
        assert!(
            !Mat4::scale(-1.0, 1.0, 1.0).backfacing(),
            "espelhado, de frente"
        );
    }
}
