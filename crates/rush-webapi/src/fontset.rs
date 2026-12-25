//! `document.fonts` e `FontFace`: as faces dos `@font-face` das folhas e as
//! que os scripts criam.
//!
//! Aqui fica o que o JS pergunta (quais faces há, o que cada uma já
//! carregou, quais serviriam para um texto). Buscar e registrar é do
//! embutidor: ele leva os pedidos ([`crate::WebRuntime::take_font_work`]) e
//! diz como terminaram ([`crate::WebRuntime::fonts_settled`]).

use std::collections::HashMap;

use rush_css::FontFace;
use rush_engine::{blob, FaceDescriptor, FontRequest};
use rush_js::{Runtime, Value};

use crate::dom::{arg, js_str, num_arg, str_arg, R};
use crate::state::{with, State};
use crate::window::bytes_of;

/// `FontFace.status`, com os números que o JS usa.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum Status {
    #[default]
    Unloaded,
    Loading,
    Loaded,
    Error,
}

struct Face {
    rule: FontFace,
    /// `None`: nenhuma origem que o motor saiba ler.
    req: Option<FontRequest>,
    key: String,
    /// Bytes dados pelo script (`new FontFace(nome, buffer)`).
    _data: Option<blob::Hold>,
}

/// O que o embutidor tem a fazer.
#[derive(Default)]
pub struct FontWork {
    pub loads: Vec<FontRequest>,
    /// Faces que saíram do conjunto.
    pub dropped: Vec<FaceDescriptor>,
    /// O conjunto mudou: o texto da página pode pedir outras.
    pub changed: bool,
}

#[derive(Default)]
pub(crate) struct FontSet {
    /// O índice é o id que o JS conhece.
    faces: Vec<Face>,
    /// Faces das folhas, por chave: a mesma regra é sempre o mesmo objeto.
    css_ids: HashMap<String, usize>,
    css: Vec<usize>,
    css_gen: Option<u64>,
    /// Faces de script no conjunto, na ordem em que entraram.
    added: Vec<usize>,
    status: HashMap<String, Status>,
    work: FontWork,
    next_blob: u32,
    /// Algum estado mudou e o JS ainda não sabe.
    pub news: bool,
}

impl FontSet {
    fn push(&mut self, rule: FontFace, doc: &str, data: Option<blob::Hold>) -> usize {
        let req = FontRequest::new(&rule, doc);
        let key = match &req {
            Some(r) => r.key(),
            None => format!("{rule:?}"),
        };
        self.faces.push(Face {
            rule,
            req,
            key,
            _data: data,
        });
        self.faces.len() - 1
    }

    fn status(&self, id: usize) -> Status {
        let key = self.faces.get(id).map(|f| f.key.as_str()).unwrap_or("");
        self.status.get(key).copied().unwrap_or_default()
    }

    fn all(&self) -> impl Iterator<Item = usize> + '_ {
        self.css.iter().chain(&self.added).copied()
    }

    pub fn loading(&mut self, keys: impl IntoIterator<Item = String>) {
        for k in keys {
            self.status.insert(k, Status::Loading);
            self.news = true;
        }
    }

    pub fn settled(&mut self, list: impl IntoIterator<Item = (String, bool)>) {
        for (k, ok) in list {
            let s = if ok { Status::Loaded } else { Status::Error };
            self.status.insert(k, s);
            self.news = true;
        }
    }

    pub fn take_work(&mut self) -> FontWork {
        std::mem::take(&mut self.work)
    }

    /// Regras das faces de script no conjunto ([`rush_engine::Page`]).
    pub fn script_faces(&self) -> Vec<FontFace> {
        let rules = self.added.iter().map(|&i| self.faces[i].rule.clone());
        rules.collect()
    }
}

/// Relê os `@font-face` das folhas se elas mudaram.
fn refresh(s: &mut State) {
    crate::sheets::ensure(s);
    if s.fonts.css_gen == Some(s.sheets_gen) {
        return;
    }
    s.fonts.css_gen = Some(s.sheets_gen);
    let env = rush_css::MediaEnv {
        width: s.viewport.0,
        height: s.viewport.1,
        dark: s.dark,
    };
    let doc = s.url.href();
    let mut css = Vec::new();
    for sheet in &s.sheets {
        for rule in &sheet.font_faces {
            if rule.media.as_ref().is_some_and(|m| !m.matches(&env)) {
                continue;
            }
            let key = FontRequest::new(rule, &doc).map_or_else(|| format!("{rule:?}"), |r| r.key());
            let id = match s.fonts.css_ids.get(&key) {
                Some(&id) => id,
                None => {
                    let id = s.fonts.push(rule.clone(), &doc, None);
                    s.fonts.css_ids.insert(key, id);
                    id
                }
            };
            if !css.contains(&id) {
                css.push(id);
            }
        }
    }
    s.fonts.css = css;
}

fn id_arg(rt: &mut Runtime, args: &[Value]) -> Result<usize, Value> {
    let id = num_arg(rt, args, 0)? as usize;
    if with(|s| id < s.fonts.faces.len()) {
        Ok(id)
    } else {
        Err(rt.type_error("FontFace"))
    }
}

/// `fontList()`: `[id, estado, ...]` do conjunto, na ordem dele.
fn list(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    let out: Vec<Value> = with(|s| {
        refresh(s);
        let f = &s.fonts;
        f.all()
            .flat_map(|i| [i as f64, f.status(i) as u8 as f64])
            .map(Value::Number)
            .collect()
    });
    Ok(rt.new_array(&out))
}

fn status(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = id_arg(rt, args)?;
    Ok(Value::Number(with(|s| s.fonts.status(id)) as u8 as f64))
}

/// `fontInfo(id)`: `[família, estilo, peso, unicode-range, display]`.
fn info(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = id_arg(rt, args)?;
    let f = with(|s| s.fonts.faces[id].rule.clone());
    let weight = match f.weight {
        None | Some((400, 400)) => "normal".to_string(),
        Some((700, 700)) => "bold".to_string(),
        Some((a, b)) if a == b => a.to_string(),
        Some((a, b)) => format!("{a} {b}"),
    };
    let ranges: Vec<String> = f
        .unicode_range
        .iter()
        .map(|&(a, b)| match a == b {
            true => format!("U+{a:X}"),
            false => format!("U+{a:X}-{b:X}"),
        })
        .collect();
    let ranges = match ranges.is_empty() {
        true => "U+0-10FFFF".to_string(),
        false => ranges.join(", "),
    };
    let display = format!("{:?}", f.display).to_ascii_lowercase();
    let style = if f.italic { "italic" } else { "normal" };
    let out = [&*f.family, style, &weight, &ranges, &display].map(|t| js_str(rt, t));
    Ok(rt.new_array(&out))
}

/// `fontNew(família, origem, descritores)`: o id da face, ou `null` se a
/// origem não se lê. A origem é o texto de `src` ou os bytes; os descritores,
/// o texto CSS deles.
fn new_face(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let family = str_arg(rt, args, 0)?
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    let desc = str_arg(rt, args, 2)?;
    let mut data = None;
    let src = if arg(args, 1).is_object() {
        let bytes = bytes_of(rt, arg(args, 1))?;
        let url = with(|s| {
            s.fonts.next_blob += 1;
            let (doc, n) = (s.doc.serial(), s.fonts.next_blob);
            format!("{}{doc}/{n}", blob::FONT_BYTES)
        });
        blob::put(&url, bytes, "");
        data = blob::hold(&url);
        // Só a face o segura: some com ela.
        blob::remove(&url);
        format!("url({url})")
    } else {
        str_arg(rt, args, 1)?
    };
    let css = format!("@font-face{{font-family:\"{family}\";src:{src};{desc}}}");
    let mut faces = rush_css::parse_stylesheet(&css).font_faces;
    let Some(mut rule) = faces
        .pop()
        .filter(|f| faces.is_empty() && !f.src.is_empty())
    else {
        return Ok(Value::Null);
    };
    let id = with(|s| {
        let base = s.base_url();
        for u in &mut rule.src {
            if let rush_css::FontSrc::Url { url, .. } = u {
                if let Some(abs) = crate::url::resolve(&base, url) {
                    *url = abs.into();
                }
            }
        }
        let doc = s.url.href();
        s.fonts.push(rule, &doc, data)
    });
    Ok(Value::Number(id as f64))
}

/// `fontLoad(id)`: pede a face, se ninguém pediu ainda.
fn load(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = id_arg(rt, args)?;
    with(|s| {
        let f = &mut s.fonts;
        if f.status(id) != Status::Unloaded {
            return;
        }
        let key = f.faces[id].key.clone();
        match f.faces[id].req.clone() {
            Some(r) => {
                f.work.loads.push(r);
                f.loading([key]);
            }
            None => f.settled([(key, false)]),
        }
    });
    Ok(Value::Undefined)
}

/// `fontAdd(id, entra)`: põe ou tira uma face de script do conjunto. Diz se
/// ela estava lá.
fn add(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = id_arg(rt, args)?;
    let on = crate::dom::rt_bool(rt, arg(args, 1));
    let had = with(|s| {
        let f = &mut s.fonts;
        let at = f.added.iter().position(|&i| i == id);
        match (at, on) {
            (None, true) => {
                f.added.push(id);
                f.work.changed = true;
                // Já carregada: volta a valer sem mudar de estado.
                if f.status(id) == Status::Loaded {
                    f.work.loads.extend(f.faces[id].req.clone());
                }
            }
            (Some(i), false) => {
                f.added.remove(i);
                f.work.changed = true;
                f.work
                    .dropped
                    .extend(f.faces[id].req.iter().map(|r| r.desc.clone()));
            }
            _ => {}
        }
        at.is_some()
    });
    Ok(Value::Bool(had))
}

/// `fontMatch(fonte, texto)`: ids das faces do conjunto que desenhariam o
/// texto, ou `null` se a fonte (`"italic 12px Nome"`) não se lê.
fn matching(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let (font, text) = (str_arg(rt, args, 0)?, str_arg(rt, args, 1)?);
    let Some((spec, _)) = rush_canvas::parse_font(&font) else {
        return Ok(Value::Null);
    };
    let ids: Vec<Value> = with(|s| {
        refresh(s);
        let f = &s.fonts;
        let all: Vec<(usize, &FaceDescriptor)> = f
            .all()
            .filter_map(|i| Some((i, &f.faces[i].req.as_ref()?.desc)))
            .collect();
        let descs: Vec<&FaceDescriptor> = all.iter().map(|a| a.1).collect();
        rush_engine::matching_faces(&descs, &spec, &text)
            .into_iter()
            .map(|i| Value::Number(all[i].0 as f64))
            .collect()
    });
    Ok(rt.new_array(&ids))
}

pub(crate) fn install(rt: &mut Runtime, n: Value) {
    for (name, f, len) in [
        ("fontList", list as rush_js::NativeFn, 0),
        ("fontStatus", status, 1),
        ("fontInfo", info, 1),
        ("fontNew", new_face, 3),
        ("fontLoad", load, 1),
        ("fontAdd", add, 2),
        ("fontMatch", matching, 2),
    ] {
        rt.define_function(n, name, f, len);
    }
}
