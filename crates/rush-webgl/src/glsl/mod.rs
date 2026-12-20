//! Compilador próprio de GLSL ES 1.00 e 3.00.
//!
//! `lex` → `pp` (pré-processador) → `parse` (árvore) → `gen` (verificação
//! semântica e geração do código de [`vm`]) → [`link`] (casa os dois
//! estágios: atributos, varyings, uniforms, blocos e saídas).

pub mod gen;
pub mod lex;
pub mod parse;
pub mod pp;
pub mod ty;
pub mod vm;

use std::collections::HashMap;
use std::rc::Rc;

pub use gen::{compile, Compiled, Options, Stage};
use ty::{Base, Ty};

/// Atributo ativo.
#[derive(Clone, Debug)]
pub struct Attrib {
    pub name: Rc<str>,
    pub ty: Ty,
    pub location: u32,
    /// Registrador no vertex shader.
    pub reg: u32,
}

/// Uniform ativo (como o `getActiveUniform` mostra).
#[derive(Clone, Debug)]
pub struct ActiveUniform {
    /// Nome com `[0]` para arrays.
    pub name: String,
    pub gl_type: u32,
    pub size: u32,
    /// Tipo de um elemento.
    pub elem: Ty,
    /// Posição no armazenamento do programa (palavras de 32 bits); para
    /// membros de bloco, o deslocamento em bytes.
    pub offset: u32,
    pub block: Option<usize>,
    /// Passo do array (palavras, ou bytes em bloco).
    pub stride: u32,
}

/// Local de uniform (`getUniformLocation`): um elemento de um uniform.
#[derive(Clone, Debug)]
pub struct UniformLoc {
    pub name: String,
    /// Índice em [`Linked::uniforms`].
    pub uniform: usize,
    /// Elemento do array a partir do qual escreve.
    pub index: u32,
}

/// Bloco de uniforms ativo.
#[derive(Clone, Debug)]
pub struct ActiveBlock {
    pub name: Rc<str>,
    pub size: u32,
    pub binding: u32,
    pub vs: bool,
    pub fs: bool,
    /// (registrador, deslocamento em bytes, base) por estágio.
    pub vs_map: Vec<(u32, u32, Base)>,
    pub fs_map: Vec<(u32, u32, Base)>,
    /// Índices dos uniforms ativos do bloco.
    pub members: Vec<usize>,
}

/// Varying ligando os dois estágios.
#[derive(Clone, Debug)]
pub struct Varying {
    pub vs_reg: u32,
    pub fs_reg: u32,
    pub n: u32,
    pub flat: bool,
}

/// Programa ligado.
#[derive(Clone, Debug)]
pub struct Linked {
    pub vs: Rc<Compiled>,
    pub fs: Rc<Compiled>,
    pub attribs: Vec<Attrib>,
    pub uniforms: Vec<ActiveUniform>,
    pub locations: Vec<UniformLoc>,
    /// Palavras de armazenamento de uniforms.
    pub storage: u32,
    /// (registrador, palavra) de cada estágio.
    pub vs_map: Vec<(u32, u32)>,
    pub fs_map: Vec<(u32, u32)>,
    /// Palavras que são amostradores (unidade de textura).
    pub samplers: Vec<u32>,
    pub blocks: Vec<ActiveBlock>,
    pub varyings: Vec<Varying>,
    /// Floats por vértice nas varyings.
    pub varying_size: u32,
    /// (local de desenho, registrador do primeiro componente, componentes, base).
    pub outputs: Vec<(u32, u32, u32, Base)>,
    /// `gl_FragColor` replica em todos os buffers.
    pub broadcast: bool,
}

fn leafs(name: &str, t: &Ty, off: u32, out: &mut Vec<(String, Ty, u32, u32)>) {
    match t {
        Ty::Struct(s) => {
            let mut o = off;
            for (f, ft) in &s.fields {
                leafs(&format!("{name}.{f}"), ft, o, out);
                o += ft.size();
            }
        }
        Ty::Array(e, n) => match e.as_ref() {
            Ty::Struct(_) => {
                for k in 0..*n {
                    leafs(&format!("{name}[{k}]"), e, off + k * e.size(), out);
                }
            }
            _ => out.push((format!("{name}[0]"), (**e).clone(), off, *n)),
        },
        _ => out.push((name.to_string(), t.clone(), off, 1)),
    }
}

/// Liga os dois estágios. `bindings`: `bindAttribLocation` feitos antes.
pub fn link(
    vs: Rc<Compiled>,
    fs: Rc<Compiled>,
    bindings: &HashMap<String, u32>,
) -> Result<Linked, String> {
    if vs.stage != Stage::Vertex || fs.stage != Stage::Fragment {
        return Err("Link failed: shaders of the wrong type".into());
    }
    if vs.version != fs.version {
        return Err(
            "Link failed: vertex and fragment shaders must use the same GLSL ES version".into(),
        );
    }
    // Uniforms: mescla por nome.
    struct U {
        name: Rc<str>,
        ty: Ty,
        prec: Option<parse::Prec>,
        vs_reg: Option<u32>,
        fs_reg: Option<u32>,
        used: bool,
    }
    let mut us: Vec<U> = Vec::new();
    for (stage, list) in [(0, &vs.uniforms), (1, &fs.uniforms)] {
        for u in list.iter().filter(|u| u.block.is_none()) {
            if let Some(x) = us.iter_mut().find(|x| x.name == u.name) {
                if x.ty != u.ty {
                    return Err(format!("Link failed: Types of uniform '{}' differ between VERTEX and FRAGMENT shaders", u.name));
                }
                if let (Some(a), Some(b)) = (x.prec, u.prec) {
                    if a != b && !u.ty.contains_sampler() {
                        return Err(format!("Link failed: Precisions of uniform '{}' differ between VERTEX and FRAGMENT shaders", u.name));
                    }
                }
                x.fs_reg = Some(u.reg);
                x.used |= u.used;
                continue;
            }
            us.push(U {
                name: u.name.clone(),
                ty: u.ty.clone(),
                prec: u.prec,
                vs_reg: (stage == 0).then_some(u.reg),
                fs_reg: (stage == 1).then_some(u.reg),
                used: u.used,
            });
        }
    }
    let mut uniforms = Vec::new();
    let mut locations = Vec::new();
    let mut vs_map = Vec::new();
    let mut fs_map = Vec::new();
    let mut samplers = Vec::new();
    let mut storage = 0u32;
    for u in us.iter().filter(|u| u.used) {
        let size = u.ty.size();
        let base = storage;
        storage += size;
        for k in 0..size {
            if let Some(r) = u.vs_reg {
                vs_map.push((r + k, base + k));
            }
            if let Some(r) = u.fs_reg {
                fs_map.push((r + k, base + k));
            }
        }
        let mut lf = Vec::new();
        leafs(&u.name, &u.ty, 0, &mut lf);
        for (name, elem, off, n) in lf {
            let idx = uniforms.len();
            let es = elem.size();
            if matches!(elem, Ty::Sampler(_)) {
                for k in 0..n {
                    samplers.push(base + off + k);
                }
            }
            uniforms.push(ActiveUniform {
                name: name.clone(),
                gl_type: elem.gl_enum(),
                size: n,
                elem: elem.clone(),
                offset: base + off,
                block: None,
                stride: es,
            });
            let stem = name.strip_suffix("[0]").unwrap_or(&name).to_string();
            for k in 0..n {
                let ln = if n > 1 || name.ends_with("[0]") {
                    format!("{stem}[{k}]")
                } else {
                    stem.clone()
                };
                locations.push(UniformLoc {
                    name: ln,
                    uniform: idx,
                    index: k,
                });
            }
            if name.ends_with("[0]") {
                // `u` (sem índice) também acha o primeiro elemento.
                locations.push(UniformLoc {
                    name: stem,
                    uniform: idx,
                    index: 0,
                });
            }
        }
    }
    // Blocos.
    let mut blocks: Vec<ActiveBlock> = Vec::new();
    for (stage, c) in [(0, &vs), (1, &fs)] {
        for (bi, b) in c.blocks.iter().enumerate() {
            if !b.used {
                continue;
            }
            let pos = match blocks.iter().position(|x| x.name == b.name) {
                Some(p) => {
                    if blocks[p].size != b.size {
                        return Err(format!(
                            "Link failed: uniform block '{}' differs between shaders",
                            b.name
                        ));
                    }
                    p
                }
                None => {
                    blocks.push(ActiveBlock {
                        name: b.name.clone(),
                        size: b.size,
                        binding: b.binding.unwrap_or(0),
                        vs: false,
                        fs: false,
                        vs_map: Vec::new(),
                        fs_map: Vec::new(),
                        members: Vec::new(),
                    });
                    blocks.len() - 1
                }
            };
            let first = !blocks[pos].vs && !blocks[pos].fs;
            for u in c.uniforms.iter().filter(|u| u.block == Some(bi)) {
                let mut offs = Vec::new();
                gen::std140_offsets(&u.ty, u.offset, &mut offs);
                let bases = base_list(&u.ty);
                let map: Vec<(u32, u32, Base)> = offs
                    .iter()
                    .enumerate()
                    .map(|(k, o)| (u.reg + k as u32, *o, bases[k]))
                    .collect();
                if stage == 0 {
                    blocks[pos].vs_map.extend(map);
                } else {
                    blocks[pos].fs_map.extend(map);
                }
                if first {
                    let mut lf = Vec::new();
                    leafs(&u.name, &u.ty, 0, &mut lf);
                    for (name, elem, _, n) in lf {
                        let (al, sz) = gen::std140(&elem);
                        let stride = if n > 1 || name.ends_with("[0]") {
                            sz.div_ceil(al.max(16)) * al.max(16)
                        } else {
                            0
                        };
                        blocks[pos].members.push(uniforms.len());
                        uniforms.push(ActiveUniform {
                            name,
                            gl_type: elem.gl_enum(),
                            size: n,
                            elem,
                            offset: u.offset,
                            block: Some(pos),
                            stride,
                        });
                    }
                }
            }
            if stage == 0 {
                blocks[pos].vs = true;
            } else {
                blocks[pos].fs = true;
            }
        }
    }
    // Atributos.
    let mut attribs = Vec::new();
    let mut taken = [false; 64];
    let mut pending = Vec::new();
    for a in vs.inputs.iter().filter(|a| a.used) {
        let slots = a.ty.cols().max(1) as u32;
        let loc = a.location.or_else(|| bindings.get(&*a.name).copied());
        match loc {
            Some(l) => {
                if l + slots > gen::limits::MAX_VERTEX_ATTRIBS {
                    return Err(format!(
                        "Link failed: attribute '{}' location out of range",
                        a.name
                    ));
                }
                for s in l..l + slots {
                    if taken[s as usize] {
                        return Err(format!(
                            "Link failed: Attribute '{}' aliases another attribute",
                            a.name
                        ));
                    }
                    taken[s as usize] = true;
                }
                attribs.push(Attrib {
                    name: a.name.clone(),
                    ty: a.ty.clone(),
                    location: l,
                    reg: a.reg,
                });
            }
            None => pending.push(a),
        }
    }
    for a in pending {
        let slots = a.ty.cols().max(1) as usize;
        let max = gen::limits::MAX_VERTEX_ATTRIBS as usize;
        let Some(l) = (0..=max.saturating_sub(slots)).find(|&l| (l..l + slots).all(|s| !taken[s]))
        else {
            return Err("Link failed: too many vertex attributes".into());
        };
        for s in l..l + slots {
            taken[s] = true;
        }
        attribs.push(Attrib {
            name: a.name.clone(),
            ty: a.ty.clone(),
            location: l as u32,
            reg: a.reg,
        });
    }
    // Varyings.
    let mut varyings = Vec::new();
    let mut vsize = 0;
    for i in &fs.inputs {
        let Some(o) = vs.outputs.iter().find(|o| o.name == i.name) else {
            if i.used {
                return Err(format!(
                    "Link failed: Varying '{}' is not declared in the vertex shader",
                    i.name
                ));
            }
            continue;
        };
        if o.ty != i.ty {
            return Err(format!(
                "Link failed: Types of varying '{}' differ between VERTEX and FRAGMENT shaders",
                i.name
            ));
        }
        if vs.version >= 300 && o.flat != i.flat {
            return Err(format!(
                "Link failed: Interpolation qualifiers of '{}' differ",
                i.name
            ));
        }
        if o.invariant != i.invariant && vs.version < 300 {
            return Err(format!(
                "Link failed: Invariance of varying '{}' differs",
                i.name
            ));
        }
        let n = i.ty.size();
        varyings.push(Varying {
            vs_reg: o.reg,
            fs_reg: i.reg,
            n,
            flat: i.flat || i.ty.is_int_like(),
        });
        vsize += n;
    }
    let total_vecs: u32 = varyings.iter().map(|v| v.n.div_ceil(4)).sum();
    if total_vecs > gen::limits::MAX_VARYING_VECTORS + 1 {
        return Err("Link failed: too many varyings".into());
    }
    // Saídas do fragment shader.
    let mut outputs = Vec::new();
    let mut broadcast = false;
    if let Some(r) = fs.builtins.frag_color {
        outputs.push((0, r, 4, Base::Float));
        broadcast = true;
    }
    if let Some(r) = fs.builtins.frag_data {
        for k in 0..gen::limits::MAX_DRAW_BUFFERS {
            outputs.push((k, r + 4 * k, 4, Base::Float));
        }
    }
    let outs: Vec<_> = fs.outputs.iter().collect();
    if outs.len() > 1 && outs.iter().any(|o| o.location.is_none()) {
        return Err("Link failed: must explicitly specify all locations when using multiple fragment outputs".into());
    }
    let mut used_locs = Vec::new();
    for o in outs {
        let base = o.location.unwrap_or(0);
        let (el, n) = match &o.ty {
            Ty::Array(e, n) => ((**e).clone(), *n),
            t => (t.clone(), 1),
        };
        for k in 0..n {
            let loc = base + k;
            if used_locs.contains(&loc) {
                return Err("Link failed: conflicting output locations".into());
            }
            if loc >= gen::limits::MAX_DRAW_BUFFERS {
                return Err("Link failed: output location out of range".into());
            }
            used_locs.push(loc);
            outputs.push((
                loc,
                o.reg + k * el.size(),
                el.size(),
                el.base().unwrap_or(Base::Float),
            ));
        }
    }
    Ok(Linked {
        vs,
        fs,
        attribs,
        uniforms,
        locations,
        storage,
        vs_map,
        fs_map,
        samplers,
        blocks,
        varyings,
        varying_size: vsize,
        outputs,
        broadcast,
    })
}

fn base_list(t: &Ty) -> Vec<Base> {
    match t {
        Ty::Basic { base, .. } => vec![*base; t.size() as usize],
        Ty::Struct(s) => s.fields.iter().flat_map(|(_, f)| base_list(f)).collect(),
        Ty::Array(e, n) => (0..*n).flat_map(|_| base_list(e)).collect(),
        _ => vec![Base::Int],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(src: &str, stage: Stage) -> Rc<Compiled> {
        let o = Options {
            stage,
            extensions: vec![],
            webgl2: true,
        };
        Rc::new(compile(src, &o).unwrap_or_else(|m| panic!("{m}")))
    }

    #[test]
    fn links_uniforms_and_varyings() {
        let vs = c(
            "attribute vec4 p; attribute vec2 t; uniform mat4 m; uniform vec4 col[3]; varying vec2 v;\n\
             struct S { float a; vec2 b; }; uniform S s;\n\
             void main() { v = t + s.b; gl_Position = m * p + col[1]; }",
            Stage::Vertex,
        );
        let fs = c(
            "precision highp float; varying vec2 v; uniform sampler2D tex; uniform vec4 col[3];\n\
             void main() { gl_FragColor = texture2D(tex, v) * col[2]; }",
            Stage::Fragment,
        );
        let mut b = HashMap::new();
        b.insert("t".to_string(), 3);
        let l = link(vs, fs, &b).unwrap();
        assert_eq!(
            l.attribs.iter().find(|a| &*a.name == "t").unwrap().location,
            3
        );
        assert_eq!(
            l.attribs.iter().find(|a| &*a.name == "p").unwrap().location,
            0
        );
        let names: Vec<&str> = l.uniforms.iter().map(|u| u.name.as_str()).collect();
        assert!(names.contains(&"m"));
        assert!(names.contains(&"col[0]"));
        assert!(names.contains(&"s.b"));
        assert!(names.contains(&"tex"));
        assert!(l.locations.iter().any(|x| x.name == "col[2]"));
        assert!(l.locations.iter().any(|x| x.name == "col"));
        assert_eq!(l.varyings.len(), 1);
        assert_eq!(l.samplers.len(), 1);
    }

    #[test]
    fn link_errors() {
        let vs = c("void main() { gl_Position = vec4(0.0); }", Stage::Vertex);
        let fs = c("precision mediump float; varying vec2 v; void main() { gl_FragColor = vec4(v, 0.0, 1.0); }", Stage::Fragment);
        assert!(link(vs, fs, &HashMap::new())
            .unwrap_err()
            .contains("not declared"));
    }
}
