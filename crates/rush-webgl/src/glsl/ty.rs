//! Tipos do GLSL ES.

use std::rc::Rc;

use super::vm::Dim;
use crate::consts as gl;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Base {
    Float,
    Int,
    Uint,
    Bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SamplerTy {
    pub dim: Dim,
    pub shadow: bool,
    /// 0 = float, 1 = int (`isampler`), 2 = uint (`usampler`).
    pub kind: u8,
}

#[derive(Debug)]
pub struct StructTy {
    pub name: Rc<str>,
    pub fields: Vec<(Rc<str>, Ty)>,
    pub id: u32,
}

#[derive(Clone, Debug)]
pub enum Ty {
    Void,
    /// Escalar (`rows = cols = 1`), vetor (`cols = 1`) ou matriz (float).
    Basic {
        base: Base,
        rows: u8,
        cols: u8,
    },
    Sampler(SamplerTy),
    Struct(Rc<StructTy>),
    Array(Rc<Ty>, u32),
}

impl PartialEq for Ty {
    fn eq(&self, o: &Ty) -> bool {
        match (self, o) {
            (Ty::Void, Ty::Void) => true,
            (
                Ty::Basic { base, rows, cols },
                Ty::Basic {
                    base: b2,
                    rows: r2,
                    cols: c2,
                },
            ) => base == b2 && rows == r2 && cols == c2,
            (Ty::Sampler(a), Ty::Sampler(b)) => a == b,
            (Ty::Struct(a), Ty::Struct(b)) => a.id == b.id,
            (Ty::Array(a, n), Ty::Array(b, m)) => n == m && a == b,
            _ => false,
        }
    }
}

impl Ty {
    pub const FLOAT: Ty = Ty::Basic {
        base: Base::Float,
        rows: 1,
        cols: 1,
    };
    pub const INT: Ty = Ty::Basic {
        base: Base::Int,
        rows: 1,
        cols: 1,
    };
    pub const UINT: Ty = Ty::Basic {
        base: Base::Uint,
        rows: 1,
        cols: 1,
    };
    pub const BOOL: Ty = Ty::Basic {
        base: Base::Bool,
        rows: 1,
        cols: 1,
    };

    pub fn vec(base: Base, n: u8) -> Ty {
        Ty::Basic {
            base,
            rows: n,
            cols: 1,
        }
    }

    pub fn mat(cols: u8, rows: u8) -> Ty {
        Ty::Basic {
            base: Base::Float,
            rows,
            cols,
        }
    }

    /// Registradores ocupados.
    pub fn size(&self) -> u32 {
        match self {
            Ty::Void => 0,
            Ty::Basic { rows, cols, .. } => (*rows as u32) * (*cols as u32),
            Ty::Sampler(_) => 1,
            Ty::Struct(s) => s.fields.iter().map(|(_, t)| t.size()).sum(),
            Ty::Array(t, n) => t.size() * n,
        }
    }

    pub fn base(&self) -> Option<Base> {
        match self {
            Ty::Basic { base, .. } => Some(*base),
            _ => None,
        }
    }

    pub fn is_scalar(&self) -> bool {
        matches!(
            self,
            Ty::Basic {
                rows: 1,
                cols: 1,
                ..
            }
        )
    }

    pub fn is_vector(&self) -> bool {
        matches!(self, Ty::Basic { rows, cols: 1, .. } if *rows > 1)
    }

    pub fn is_matrix(&self) -> bool {
        matches!(self, Ty::Basic { cols, .. } if *cols > 1)
    }

    pub fn is_basic(&self) -> bool {
        matches!(self, Ty::Basic { .. })
    }

    /// Componentes de um escalar/vetor (linhas de uma matriz).
    pub fn rows(&self) -> u8 {
        match self {
            Ty::Basic { rows, .. } => *rows,
            _ => 0,
        }
    }

    pub fn cols(&self) -> u8 {
        match self {
            Ty::Basic { cols, .. } => *cols,
            _ => 0,
        }
    }

    pub fn is_float_based(&self) -> bool {
        self.base() == Some(Base::Float)
    }

    pub fn is_int_like(&self) -> bool {
        matches!(self.base(), Some(Base::Int | Base::Uint))
    }

    pub fn contains_sampler(&self) -> bool {
        match self {
            Ty::Sampler(_) => true,
            Ty::Struct(s) => s.fields.iter().any(|(_, t)| t.contains_sampler()),
            Ty::Array(t, _) => t.contains_sampler(),
            _ => false,
        }
    }

    pub fn contains_array(&self) -> bool {
        match self {
            Ty::Array(..) => true,
            Ty::Struct(s) => s.fields.iter().any(|(_, t)| t.contains_array()),
            _ => false,
        }
    }

    /// Mesma forma com outra base (`vec3` → `ivec3`).
    pub fn with_base(&self, b: Base) -> Ty {
        match self {
            Ty::Basic { rows, cols, .. } => Ty::Basic {
                base: b,
                rows: *rows,
                cols: *cols,
            },
            t => t.clone(),
        }
    }

    /// Coluna de uma matriz.
    pub fn column(&self) -> Ty {
        Ty::vec(Base::Float, self.rows())
    }

    pub fn name(&self) -> String {
        match self {
            Ty::Void => "void".into(),
            Ty::Basic { base, rows, cols } => {
                if *cols > 1 {
                    if rows == cols {
                        format!("mat{cols}")
                    } else {
                        format!("mat{cols}x{rows}")
                    }
                } else {
                    let (s, p) = match base {
                        Base::Float => ("float", ""),
                        Base::Int => ("int", "i"),
                        Base::Uint => ("uint", "u"),
                        Base::Bool => ("bool", "b"),
                    };
                    if *rows == 1 {
                        s.into()
                    } else {
                        format!("{p}vec{rows}")
                    }
                }
            }
            Ty::Sampler(s) => {
                let p = ["", "i", "u"][s.kind as usize];
                let d = match s.dim {
                    Dim::D2 => "2D",
                    Dim::Cube => "Cube",
                    Dim::D3 => "3D",
                    Dim::D2Array => "2DArray",
                };
                format!("{p}sampler{d}{}", if s.shadow { "Shadow" } else { "" })
            }
            Ty::Struct(s) => s.name.to_string(),
            Ty::Array(t, n) => format!("{}[{n}]", t.name()),
        }
    }

    /// Enum do GL (`FLOAT_VEC3`...) de um tipo de uniform/atributo.
    pub fn gl_enum(&self) -> u32 {
        match self {
            Ty::Basic { base, rows, cols } => {
                if *cols > 1 {
                    return match (cols, rows) {
                        (2, 2) => gl::FLOAT_MAT2,
                        (3, 3) => gl::FLOAT_MAT3,
                        (4, 4) => gl::FLOAT_MAT4,
                        (2, 3) => gl::FLOAT_MAT2x3,
                        (2, 4) => gl::FLOAT_MAT2x4,
                        (3, 2) => gl::FLOAT_MAT3x2,
                        (3, 4) => gl::FLOAT_MAT3x4,
                        (4, 2) => gl::FLOAT_MAT4x2,
                        _ => gl::FLOAT_MAT4x3,
                    };
                }
                let tbl = match base {
                    Base::Float => [gl::FLOAT, gl::FLOAT_VEC2, gl::FLOAT_VEC3, gl::FLOAT_VEC4],
                    Base::Int => [gl::INT, gl::INT_VEC2, gl::INT_VEC3, gl::INT_VEC4],
                    Base::Uint => [
                        gl::UNSIGNED_INT,
                        gl::UNSIGNED_INT_VEC2,
                        gl::UNSIGNED_INT_VEC3,
                        gl::UNSIGNED_INT_VEC4,
                    ],
                    Base::Bool => [gl::BOOL, gl::BOOL_VEC2, gl::BOOL_VEC3, gl::BOOL_VEC4],
                };
                tbl[(*rows as usize - 1).min(3)]
            }
            Ty::Sampler(s) => match (s.dim, s.kind, s.shadow) {
                (Dim::D2, 0, false) => gl::SAMPLER_2D,
                (Dim::D2, 0, true) => gl::SAMPLER_2D_SHADOW,
                (Dim::Cube, 0, false) => gl::SAMPLER_CUBE,
                (Dim::Cube, 0, true) => gl::SAMPLER_CUBE_SHADOW,
                (Dim::D3, 0, _) => gl::SAMPLER_3D,
                (Dim::D2Array, 0, false) => gl::SAMPLER_2D_ARRAY,
                (Dim::D2Array, 0, true) => gl::SAMPLER_2D_ARRAY_SHADOW,
                (Dim::D2, 1, _) => gl::INT_SAMPLER_2D,
                (Dim::D3, 1, _) => gl::INT_SAMPLER_3D,
                (Dim::Cube, 1, _) => gl::INT_SAMPLER_CUBE,
                (Dim::D2Array, 1, _) => gl::INT_SAMPLER_2D_ARRAY,
                (Dim::D2, _, _) => gl::UNSIGNED_INT_SAMPLER_2D,
                (Dim::D3, _, _) => gl::UNSIGNED_INT_SAMPLER_3D,
                (Dim::Cube, _, _) => gl::UNSIGNED_INT_SAMPLER_CUBE,
                (Dim::D2Array, _, _) => gl::UNSIGNED_INT_SAMPLER_2D_ARRAY,
            },
            Ty::Array(t, _) => t.gl_enum(),
            _ => 0,
        }
    }
}

/// Tipo embutido pelo nome.
pub fn builtin_type(name: &str, version: u32) -> Option<Ty> {
    use Base::*;
    let es3 = version >= 300;
    let samp = |dim, shadow, kind| Some(Ty::Sampler(SamplerTy { dim, shadow, kind }));
    Some(match name {
        "void" => Ty::Void,
        "float" => Ty::FLOAT,
        "int" => Ty::INT,
        "bool" => Ty::BOOL,
        "uint" if es3 => Ty::UINT,
        "vec2" => Ty::vec(Float, 2),
        "vec3" => Ty::vec(Float, 3),
        "vec4" => Ty::vec(Float, 4),
        "ivec2" => Ty::vec(Int, 2),
        "ivec3" => Ty::vec(Int, 3),
        "ivec4" => Ty::vec(Int, 4),
        "bvec2" => Ty::vec(Bool, 2),
        "bvec3" => Ty::vec(Bool, 3),
        "bvec4" => Ty::vec(Bool, 4),
        "uvec2" if es3 => Ty::vec(Uint, 2),
        "uvec3" if es3 => Ty::vec(Uint, 3),
        "uvec4" if es3 => Ty::vec(Uint, 4),
        "mat2" => Ty::mat(2, 2),
        "mat3" => Ty::mat(3, 3),
        "mat4" => Ty::mat(4, 4),
        "mat2x2" if es3 => Ty::mat(2, 2),
        "mat3x3" if es3 => Ty::mat(3, 3),
        "mat4x4" if es3 => Ty::mat(4, 4),
        "mat2x3" if es3 => Ty::mat(2, 3),
        "mat2x4" if es3 => Ty::mat(2, 4),
        "mat3x2" if es3 => Ty::mat(3, 2),
        "mat3x4" if es3 => Ty::mat(3, 4),
        "mat4x2" if es3 => Ty::mat(4, 2),
        "mat4x3" if es3 => Ty::mat(4, 3),
        "sampler2D" => return samp(Dim::D2, false, 0),
        "samplerCube" => return samp(Dim::Cube, false, 0),
        "sampler3D" if es3 => return samp(Dim::D3, false, 0),
        "sampler2DArray" if es3 => return samp(Dim::D2Array, false, 0),
        "sampler2DShadow" if es3 => return samp(Dim::D2, true, 0),
        "samplerCubeShadow" if es3 => return samp(Dim::Cube, true, 0),
        "sampler2DArrayShadow" if es3 => return samp(Dim::D2Array, true, 0),
        "isampler2D" if es3 => return samp(Dim::D2, false, 1),
        "isampler3D" if es3 => return samp(Dim::D3, false, 1),
        "isamplerCube" if es3 => return samp(Dim::Cube, false, 1),
        "isampler2DArray" if es3 => return samp(Dim::D2Array, false, 1),
        "usampler2D" if es3 => return samp(Dim::D2, false, 2),
        "usampler3D" if es3 => return samp(Dim::D3, false, 2),
        "usamplerCube" if es3 => return samp(Dim::Cube, false, 2),
        "usampler2DArray" if es3 => return samp(Dim::D2Array, false, 2),
        _ => return None,
    })
}
