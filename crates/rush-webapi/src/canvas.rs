//! Bindings finos do `<canvas>` / `CanvasRenderingContext2D` sobre `rush-canvas`.

use std::sync::Arc;

use rush_canvas::{
    color_to_css, parse_color, png_data_url, Affine, Composite, Context2D, FillRule, Gradient,
    Image, LineCap, LineJoin, Paint, Path, Pattern, Repeat, TextAlign, TextBaseline,
};
use rush_dom::NodeId;
use rush_js::{Runtime, Value};

use crate::dom::{arg, js_str, num_arg, rt_bool, str_arg, to_str, R};
use crate::state::{with, State};
use crate::window::{bytes_of, bytes_value};

fn opt_num(rt: &mut Runtime, v: Value) -> Result<Option<f64>, Value> {
    if v.is_nullish() {
        Ok(None)
    } else {
        rt.to_f64(v).map(Some).map_err(|e| e.value)
    }
}

/// `synced_gen` de um canvas sem cópia na página.
const UNSYNCED: u64 = u64::MAX;

pub(crate) struct CanvasRec {
    pub ctx: Context2D,
    pub synced_gen: u64,
}

fn node_arg(rt: &mut Runtime, args: &[Value], i: usize) -> Result<NodeId, Value> {
    let n = num_arg(rt, args, i)?;
    if n < 0.0 {
        return Err(rt.type_error("canvas inválido"));
    }
    Ok(NodeId(n as u32))
}

fn size_or_default(v: Option<&str>, def: u32) -> u32 {
    v.and_then(|s| s.trim().parse::<u32>().ok()).unwrap_or(def)
}

fn ensure_ctx(s: &mut State, id: NodeId) -> &mut CanvasRec {
    if !s.canvases.contains_key(&id) {
        let (w, h) = match s.doc.element(id) {
            Some(e) => (
                size_or_default(e.attr("width"), 300),
                size_or_default(e.attr("height"), 150),
            ),
            None => (300, 150),
        };
        s.canvases.insert(
            id,
            CanvasRec {
                ctx: Context2D::new(w, h),
                synced_gen: UNSYNCED,
            },
        );
    }
    s.canvases.get_mut(&id).unwrap()
}

/// Imagem de um canvas usado como fonte (2D ou WebGL).
fn source_image(s: &mut State, id: NodeId) -> Image {
    if let Some(img) = crate::webgl::canvas_image(s, id) {
        return img;
    }
    ensure_ctx(s, id).ctx.image().clone()
}

fn affine_from_args(rt: &mut Runtime, args: &[Value], start: usize) -> Result<Affine, Value> {
    Ok(Affine::new(
        num_arg(rt, args, start)? as f32,
        num_arg(rt, args, start + 1)? as f32,
        num_arg(rt, args, start + 2)? as f32,
        num_arg(rt, args, start + 3)? as f32,
        num_arg(rt, args, start + 4)? as f32,
        num_arg(rt, args, start + 5)? as f32,
    ))
}

fn radii_from_arr(rt: &mut Runtime, v: Value) -> Result<[(f32, f32); 4], Value> {
    if !v.is_object() {
        return Ok([(0.0, 0.0); 4]);
    }
    let mut out = [(0.0, 0.0); 4];
    for (i, slot) in out.iter_mut().enumerate() {
        let rx = rt.get_index(v, (i * 2) as u32).map_err(|e| e.value)?;
        let ry = rt.get_index(v, (i * 2 + 1) as u32).map_err(|e| e.value)?;
        *slot = (
            rt.to_f64(rx).map_err(|e| e.value)? as f32,
            rt.to_f64(ry).map_err(|e| e.value)? as f32,
        );
    }
    Ok(out)
}

fn init(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = node_arg(rt, args, 0)?;
    with(|s| {
        ensure_ctx(s, id);
    });
    Ok(Value::Undefined)
}

fn resize(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = node_arg(rt, args, 0)?;
    let w = num_arg(rt, args, 1)?.clamp(0.0, 32768.0) as u32;
    let h = num_arg(rt, args, 2)?.clamp(0.0, 32768.0) as u32;
    with(|s| {
        if crate::webgl::resize(s, id, w, h) {
            return;
        }
        let rec = ensure_ctx(s, id);
        rec.ctx.resize(w, h);
    });
    Ok(Value::Undefined)
}

fn to_data_url(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = node_arg(rt, args, 0)?;
    let url = with(|s| {
        if let Some(u) = crate::webgl::data_url(s, id) {
            return u;
        }
        let rec = ensure_ctx(s, id);
        if rec.ctx.width() == 0 || rec.ctx.height() == 0 {
            "data:,".to_string()
        } else {
            png_data_url(&rec.ctx.to_png())
        }
    });
    Ok(js_str(rt, &url))
}

fn save_restore_reset(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = node_arg(rt, args, 0)?;
    let op = num_arg(rt, args, 1)? as i32;
    with(|s| {
        let ctx = &mut ensure_ctx(s, id).ctx;
        match op {
            0 => ctx.save(),
            1 => ctx.restore(),
            _ => ctx.reset(),
        }
    });
    Ok(Value::Undefined)
}

fn get_transform(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = node_arg(rt, args, 0)?;
    let m = with(|s| ensure_ctx(s, id).ctx.transform_matrix());
    let arr = [m.a, m.b, m.c, m.d, m.e, m.f].map(|x| Value::Number(x as f64));
    Ok(rt.new_array(&arr))
}

fn set_transform(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = node_arg(rt, args, 0)?;
    let multiply = rt_bool(rt, arg(args, 1));
    let m = affine_from_args(rt, args, 2)?;
    with(|s| {
        let ctx = &mut ensure_ctx(s, id).ctx;
        if multiply {
            ctx.transform(m);
        } else {
            ctx.set_transform(m);
        }
    });
    Ok(Value::Undefined)
}

fn get_prop(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = node_arg(rt, args, 0)?;
    let prop = str_arg(rt, args, 1)?;
    enum Out {
        Num(f64),
        Bool(bool),
        Str(String),
        Undef,
    }
    let out = with(|s| {
        let ctx = &ensure_ctx(s, id).ctx;
        match prop.as_str() {
            "globalAlpha" => Out::Num(ctx.global_alpha() as f64),
            "globalCompositeOperation" => Out::Str(ctx.composite().name().into()),
            "lineWidth" => Out::Num(ctx.line_width() as f64),
            "lineCap" => Out::Str(ctx.line_cap().name().into()),
            "lineJoin" => Out::Str(ctx.line_join().name().into()),
            "miterLimit" => Out::Num(ctx.miter_limit() as f64),
            "lineDashOffset" => Out::Num(ctx.line_dash_offset() as f64),
            "shadowBlur" => Out::Num(ctx.shadow().1 as f64),
            "shadowOffsetX" => Out::Num(ctx.shadow().2 as f64),
            "shadowOffsetY" => Out::Num(ctx.shadow().3 as f64),
            "shadowColor" => Out::Str(color_to_css(ctx.shadow().0)),
            "fillStyle" | "strokeStyle" => {
                let p = if prop == "fillStyle" {
                    ctx.fill_style()
                } else {
                    ctx.stroke_style()
                };
                match p {
                    Paint::Color(c) => Out::Str(color_to_css(*c)),
                    _ => Out::Undef,
                }
            }
            "imageSmoothingEnabled" => Out::Bool(ctx.image_smoothing()),
            "font" => Out::Str(ctx.font().into()),
            "textAlign" => Out::Str(ctx.text_align().name().into()),
            "textBaseline" => Out::Str(ctx.text_baseline().name().into()),
            _ => Out::Undef,
        }
    });
    Ok(match out {
        Out::Num(n) => Value::Number(n),
        Out::Bool(b) => Value::Bool(b),
        Out::Str(s) => js_str(rt, &s),
        Out::Undef => Value::Undefined,
    })
}

fn set_prop(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = node_arg(rt, args, 0)?;
    let prop = str_arg(rt, args, 1)?;
    let val = arg(args, 2);
    match prop.as_str() {
        "globalAlpha" => {
            let v = rt.to_f64(val).map_err(|e| e.value)? as f32;
            with(|s| ensure_ctx(s, id).ctx.set_global_alpha(v));
        }
        "globalCompositeOperation" => {
            let k = to_str(rt, val)?;
            if let Some(c) = Composite::from_name(&k) {
                with(|s| ensure_ctx(s, id).ctx.set_composite(c));
            }
        }
        "lineWidth" => {
            let v = rt.to_f64(val).map_err(|e| e.value)? as f32;
            with(|s| ensure_ctx(s, id).ctx.set_line_width(v));
        }
        "lineCap" => {
            let k = to_str(rt, val)?;
            if let Some(c) = LineCap::from_name(&k) {
                with(|s| ensure_ctx(s, id).ctx.set_line_cap(c));
            }
        }
        "lineJoin" => {
            let k = to_str(rt, val)?;
            if let Some(c) = LineJoin::from_name(&k) {
                with(|s| ensure_ctx(s, id).ctx.set_line_join(c));
            }
        }
        "miterLimit" => {
            let v = rt.to_f64(val).map_err(|e| e.value)? as f32;
            with(|s| ensure_ctx(s, id).ctx.set_miter_limit(v));
        }
        "lineDashOffset" => {
            let v = rt.to_f64(val).map_err(|e| e.value)? as f32;
            with(|s| ensure_ctx(s, id).ctx.set_line_dash_offset(v));
        }
        "shadowBlur" => {
            let v = rt.to_f64(val).map_err(|e| e.value)? as f32;
            with(|s| ensure_ctx(s, id).ctx.set_shadow_blur(v));
        }
        "shadowOffsetX" => {
            let x = rt.to_f64(val).map_err(|e| e.value)? as f32;
            with(|s| {
                let (_, _, _, y) = ensure_ctx(s, id).ctx.shadow();
                ensure_ctx(s, id).ctx.set_shadow_offset(x, y);
            });
        }
        "shadowOffsetY" => {
            let y = rt.to_f64(val).map_err(|e| e.value)? as f32;
            with(|s| {
                let (_, _, x, _) = ensure_ctx(s, id).ctx.shadow();
                ensure_ctx(s, id).ctx.set_shadow_offset(x, y);
            });
        }
        "shadowColor" => {
            let c = to_str(rt, val)?;
            if let Some(col) = parse_color(&c) {
                with(|s| ensure_ctx(s, id).ctx.set_shadow_color(col));
            }
        }
        "imageSmoothingEnabled" => {
            let on = rt_bool(rt, val);
            with(|s| ensure_ctx(s, id).ctx.set_image_smoothing(on));
        }
        "font" => {
            let css = to_str(rt, val)?;
            with(|s| {
                ensure_ctx(s, id).ctx.set_font(&css);
            });
        }
        "textAlign" => {
            let k = to_str(rt, val)?;
            if let Some(a) = TextAlign::from_name(&k) {
                with(|s| ensure_ctx(s, id).ctx.set_text_align(a));
            }
        }
        "textBaseline" => {
            let k = to_str(rt, val)?;
            if let Some(b) = TextBaseline::from_name(&k) {
                with(|s| ensure_ctx(s, id).ctx.set_text_baseline(b));
            }
        }
        _ => {}
    }
    Ok(Value::Undefined)
}

fn set_paint(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = node_arg(rt, args, 0)?;
    let stroke = rt_bool(rt, arg(args, 1));
    let kind = num_arg(rt, args, 2)? as i32;
    let p: Option<Paint> = match kind {
        0 => {
            let css = str_arg(rt, args, 3)?;
            parse_color(&css).map(Paint::Color)
        }
        1 => {
            let gid = num_arg(rt, args, 3)? as u32;
            with(|s| {
                s.canvas_gradients
                    .get(&gid)
                    .cloned()
                    .map(|g| Paint::Gradient(Arc::new(g)))
            })
        }
        2 => {
            let pid = num_arg(rt, args, 3)? as u32;
            with(|s| {
                s.canvas_patterns
                    .get(&pid)
                    .cloned()
                    .map(|pat| Paint::Pattern(Arc::new(pat)))
            })
        }
        _ => None,
    };
    if let Some(paint) = p {
        with(|s| {
            let ctx = &mut ensure_ctx(s, id).ctx;
            if stroke {
                ctx.set_stroke_style(paint);
            } else {
                ctx.set_fill_style(paint);
            }
        });
    }
    Ok(Value::Undefined)
}

fn set_dash(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = node_arg(rt, args, 0)?;
    let arr = arg(args, 1);
    let len = rt.get(arr, "length").map_err(|e| e.value)?;
    let n = rt.to_f64(len).map_err(|e| e.value)?.clamp(0.0, 4096.0) as u32;
    let mut d = Vec::with_capacity(n as usize);
    for i in 0..n {
        let v = rt.get_index(arr, i).map_err(|e| e.value)?;
        d.push(rt.to_f64(v).map_err(|e| e.value)? as f32);
    }
    with(|s| ensure_ctx(s, id).ctx.set_line_dash(d));
    Ok(Value::Undefined)
}

fn get_dash(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = node_arg(rt, args, 0)?;
    let vals: Vec<Value> = with(|s| {
        ensure_ctx(s, id)
            .ctx
            .line_dash()
            .iter()
            .map(|&v| Value::Number(v as f64))
            .collect()
    });
    Ok(rt.new_array(&vals))
}

fn new_path(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let copy_id = opt_num(rt, arg(args, 0))?.map(|v| v as u32);
    let id = with(|s| {
        let id = s.next_canvas_obj;
        s.next_canvas_obj += 1;
        let p = copy_id
            .and_then(|o| s.canvas_paths.get(&o).cloned())
            .unwrap_or_else(Path::new);
        s.canvas_paths.insert(id, p);
        id
    });
    Ok(Value::Number(id as f64))
}

/// `Path2D(texto)`: o caminho escrito como um `d` do SVG.
fn svg_path(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let d = str_arg(rt, args, 0)?;
    Ok(Value::Number(with(|s| {
        let id = s.next_canvas_obj;
        s.next_canvas_obj += 1;
        s.canvas_paths.insert(id, Path::from_svg(&d));
        id
    }) as f64))
}

/// Medidas das formas do SVG a partir do `d` equivalente.
fn path_box(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let d = str_arg(rt, args, 0)?;
    Ok(match Path::from_svg(&d).bounds() {
        Some(b) => num_array(rt, &b),
        None => Value::Null,
    })
}

fn path_length(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let d = str_arg(rt, args, 0)?;
    Ok(Value::Number(Path::from_svg(&d).length() as f64))
}

fn path_point(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let d = str_arg(rt, args, 0)?;
    let at = num_arg(rt, args, 1)? as f32;
    let p = Path::from_svg(&d).point_at(at);
    Ok(num_array(rt, &[p.0, p.1]))
}

fn path_hit(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let d = str_arg(rt, args, 0)?;
    let (x, y) = (num_arg(rt, args, 1)? as f32, num_arg(rt, args, 2)? as f32);
    let rule = if rt_bool(rt, arg(args, 3)) {
        FillRule::EvenOdd
    } else {
        FillRule::NonZero
    };
    Ok(Value::Bool(Path::from_svg(&d).hits(x, y, rule)))
}

fn num_array(rt: &mut Runtime, v: &[f32]) -> Value {
    let v: Vec<Value> = v.iter().map(|x| Value::Number(*x as f64)).collect();
    rt.new_array(&v)
}

fn path_add(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let dst = num_arg(rt, args, 0)? as u32;
    let src = num_arg(rt, args, 1)? as u32;
    let has_m = rt_bool(rt, arg(args, 2));
    let m = if has_m {
        Some(affine_from_args(rt, args, 3)?)
    } else {
        None
    };
    with(|s| {
        let Some(other) = s.canvas_paths.get(&src).cloned() else {
            return;
        };
        if let Some(p) = s.canvas_paths.get_mut(&dst) {
            p.add_path(&other, m);
        }
    });
    Ok(Value::Undefined)
}

/// Executa comandos de caminho em `Context2D` (`is_path == false`) ou
/// `Path2D` (`is_path == true`), compartilhando a validação e o despacho.
fn path_op(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let is_path = rt_bool(rt, arg(args, 0));
    let target = num_arg(rt, args, 1)? as u32;
    let op = str_arg(rt, args, 2)?;
    let mut bad = false;
    match op.as_str() {
        "begin" => {
            if !is_path {
                with(|s| ensure_ctx(s, NodeId(target)).ctx.begin_path());
            }
        }
        "close" => with(|s| {
            if is_path {
                if let Some(p) = s.canvas_paths.get_mut(&target) {
                    p.close();
                }
            } else {
                ensure_ctx(s, NodeId(target)).ctx.close_path();
            }
        }),
        "moveTo" | "lineTo" => {
            let x = num_arg(rt, args, 3)? as f32;
            let y = num_arg(rt, args, 4)? as f32;
            with(|s| {
                if is_path {
                    if let Some(p) = s.canvas_paths.get_mut(&target) {
                        if op == "moveTo" {
                            p.move_to(x, y);
                        } else {
                            p.line_to(x, y);
                        }
                    }
                } else {
                    let ctx = &mut ensure_ctx(s, NodeId(target)).ctx;
                    if op == "moveTo" {
                        ctx.move_to(x, y);
                    } else {
                        ctx.line_to(x, y);
                    }
                }
            });
        }
        "quadTo" => {
            let (cx, cy, x, y) = (
                num_arg(rt, args, 3)? as f32,
                num_arg(rt, args, 4)? as f32,
                num_arg(rt, args, 5)? as f32,
                num_arg(rt, args, 6)? as f32,
            );
            with(|s| {
                if is_path {
                    if let Some(p) = s.canvas_paths.get_mut(&target) {
                        p.quadratic_to(cx, cy, x, y);
                    }
                } else {
                    ensure_ctx(s, NodeId(target))
                        .ctx
                        .quadratic_curve_to(cx, cy, x, y);
                }
            });
        }
        "bezierTo" => {
            let (c1x, c1y, c2x, c2y, x, y) = (
                num_arg(rt, args, 3)? as f32,
                num_arg(rt, args, 4)? as f32,
                num_arg(rt, args, 5)? as f32,
                num_arg(rt, args, 6)? as f32,
                num_arg(rt, args, 7)? as f32,
                num_arg(rt, args, 8)? as f32,
            );
            with(|s| {
                if is_path {
                    if let Some(p) = s.canvas_paths.get_mut(&target) {
                        p.bezier_to(c1x, c1y, c2x, c2y, x, y);
                    }
                } else {
                    ensure_ctx(s, NodeId(target))
                        .ctx
                        .bezier_curve_to(c1x, c1y, c2x, c2y, x, y);
                }
            });
        }
        "arc" => {
            let (x, y, r, a0, a1, ccw) = (
                num_arg(rt, args, 3)? as f32,
                num_arg(rt, args, 4)? as f32,
                num_arg(rt, args, 5)? as f32,
                num_arg(rt, args, 6)? as f32,
                num_arg(rt, args, 7)? as f32,
                rt_bool(rt, arg(args, 8)),
            );
            with(|s| {
                let res = if is_path {
                    s.canvas_paths
                        .get_mut(&target)
                        .map_or(Ok(()), |p| p.arc(x, y, r, a0, a1, ccw))
                } else {
                    ensure_ctx(s, NodeId(target)).ctx.arc(x, y, r, a0, a1, ccw)
                };
                bad = res.is_err();
            });
        }
        "arcTo" => {
            let (x1, y1, x2, y2, r) = (
                num_arg(rt, args, 3)? as f32,
                num_arg(rt, args, 4)? as f32,
                num_arg(rt, args, 5)? as f32,
                num_arg(rt, args, 6)? as f32,
                num_arg(rt, args, 7)? as f32,
            );
            with(|s| {
                let res = if is_path {
                    s.canvas_paths
                        .get_mut(&target)
                        .map_or(Ok(()), |p| p.arc_to(x1, y1, x2, y2, r))
                } else {
                    ensure_ctx(s, NodeId(target)).ctx.arc_to(x1, y1, x2, y2, r)
                };
                bad = res.is_err();
            });
        }
        "ellipse" => {
            let (x, y, rx, ry, rot, a0, a1, ccw) = (
                num_arg(rt, args, 3)? as f32,
                num_arg(rt, args, 4)? as f32,
                num_arg(rt, args, 5)? as f32,
                num_arg(rt, args, 6)? as f32,
                num_arg(rt, args, 7)? as f32,
                num_arg(rt, args, 8)? as f32,
                num_arg(rt, args, 9)? as f32,
                rt_bool(rt, arg(args, 10)),
            );
            with(|s| {
                let res = if is_path {
                    s.canvas_paths
                        .get_mut(&target)
                        .map_or(Ok(()), |p| p.ellipse(x, y, rx, ry, rot, a0, a1, ccw))
                } else {
                    ensure_ctx(s, NodeId(target))
                        .ctx
                        .ellipse(x, y, rx, ry, rot, a0, a1, ccw)
                };
                bad = res.is_err();
            });
        }
        "rect" => {
            let (x, y, w, h) = (
                num_arg(rt, args, 3)? as f32,
                num_arg(rt, args, 4)? as f32,
                num_arg(rt, args, 5)? as f32,
                num_arg(rt, args, 6)? as f32,
            );
            with(|s| {
                if is_path {
                    if let Some(p) = s.canvas_paths.get_mut(&target) {
                        p.rect(x, y, w, h);
                    }
                } else {
                    ensure_ctx(s, NodeId(target)).ctx.rect(x, y, w, h);
                }
            });
        }
        "roundRect" => {
            let (x, y, w, h) = (
                num_arg(rt, args, 3)? as f32,
                num_arg(rt, args, 4)? as f32,
                num_arg(rt, args, 5)? as f32,
                num_arg(rt, args, 6)? as f32,
            );
            let radii = radii_from_arr(rt, arg(args, 7))?;
            with(|s| {
                let res = if is_path {
                    s.canvas_paths
                        .get_mut(&target)
                        .map_or(Ok(()), |p| p.round_rect(x, y, w, h, radii))
                } else {
                    ensure_ctx(s, NodeId(target))
                        .ctx
                        .round_rect(x, y, w, h, radii)
                };
                bad = res.is_err();
            });
        }
        _ => {}
    }
    Ok(Value::Bool(!bad))
}

fn draw_rect(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = node_arg(rt, args, 0)?;
    let op = num_arg(rt, args, 1)? as i32;
    let (x, y, w, h) = (
        num_arg(rt, args, 2)? as f32,
        num_arg(rt, args, 3)? as f32,
        num_arg(rt, args, 4)? as f32,
        num_arg(rt, args, 5)? as f32,
    );
    with(|s| {
        let ctx = &mut ensure_ctx(s, id).ctx;
        match op {
            0 => ctx.fill_rect(x, y, w, h),
            1 => ctx.stroke_rect(x, y, w, h),
            _ => ctx.clear_rect(x, y, w, h),
        }
    });
    Ok(Value::Undefined)
}

fn draw_path(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = node_arg(rt, args, 0)?;
    let op = num_arg(rt, args, 1)? as i32;
    let pid = opt_num(rt, arg(args, 2))?.map(|v| v as u32);
    let rule = FillRule::from_name(&str_arg(rt, args, 3)?).unwrap_or(FillRule::NonZero);
    with(|s| {
        let path = pid.and_then(|p| s.canvas_paths.get(&p).cloned());
        let ctx = &mut ensure_ctx(s, id).ctx;
        match op {
            0 => ctx.fill(path.as_ref(), rule),
            1 => ctx.stroke(path.as_ref()),
            _ => ctx.clip(path.as_ref(), rule),
        }
    });
    Ok(Value::Undefined)
}

fn is_point(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = node_arg(rt, args, 0)?;
    let stroke = rt_bool(rt, arg(args, 1));
    let pid = opt_num(rt, arg(args, 2))?.map(|v| v as u32);
    let x = num_arg(rt, args, 3)? as f32;
    let y = num_arg(rt, args, 4)? as f32;
    let rule = FillRule::from_name(&str_arg(rt, args, 5)?).unwrap_or(FillRule::NonZero);
    let inside = with(|s| {
        let path = pid.and_then(|p| s.canvas_paths.get(&p).cloned());
        let ctx = &ensure_ctx(s, id).ctx;
        if stroke {
            ctx.is_point_in_stroke(path.as_ref(), x, y)
        } else {
            ctx.is_point_in_path(path.as_ref(), x, y, rule)
        }
    });
    Ok(Value::Bool(inside))
}

fn draw_text(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = node_arg(rt, args, 0)?;
    let stroke = rt_bool(rt, arg(args, 1));
    let text = str_arg(rt, args, 2)?;
    let x = num_arg(rt, args, 3)? as f32;
    let y = num_arg(rt, args, 4)? as f32;
    let max_w = opt_num(rt, arg(args, 5))?.map(|v| v as f32);
    with(|s| {
        let fonts = crate::geom::measurer(s);
        let ctx = &mut ensure_ctx(s, id).ctx;
        if stroke {
            ctx.stroke_text(&text, x, y, max_w, Some(&*fonts));
        } else {
            ctx.fill_text(&text, x, y, max_w, Some(&*fonts));
        }
    });
    Ok(Value::Undefined)
}

fn measure_text(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = node_arg(rt, args, 0)?;
    let text = str_arg(rt, args, 1)?;
    let tm = with(|s| {
        let fonts = crate::geom::measurer(s);
        ensure_ctx(s, id).ctx.measure_text(&text, Some(&*fonts))
    });
    let vals = [
        tm.width,
        tm.actual_left,
        tm.actual_right,
        tm.actual_ascent,
        tm.actual_descent,
        tm.font_ascent,
        tm.font_descent,
        tm.em_ascent,
        tm.em_descent,
        tm.alphabetic_baseline,
        tm.hanging_baseline,
        tm.ideographic_baseline,
    ]
    .map(|x| Value::Number(x as f64));
    Ok(rt.new_array(&vals))
}

fn new_gradient(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let kind = num_arg(rt, args, 0)? as i32;
    let g = match kind {
        0 => Gradient::linear(
            num_arg(rt, args, 1)? as f32,
            num_arg(rt, args, 2)? as f32,
            num_arg(rt, args, 3)? as f32,
            num_arg(rt, args, 4)? as f32,
        ),
        1 => Gradient::radial(
            num_arg(rt, args, 1)? as f32,
            num_arg(rt, args, 2)? as f32,
            num_arg(rt, args, 3)? as f32,
            num_arg(rt, args, 4)? as f32,
            num_arg(rt, args, 5)? as f32,
            num_arg(rt, args, 6)? as f32,
        ),
        _ => Gradient::conic(
            num_arg(rt, args, 1)? as f32,
            num_arg(rt, args, 2)? as f32,
            num_arg(rt, args, 3)? as f32,
        ),
    };
    let id = with(|s| {
        let id = s.next_canvas_obj;
        s.next_canvas_obj += 1;
        s.canvas_gradients.insert(id, g);
        id
    });
    Ok(Value::Number(id as f64))
}

fn grad_stop(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let gid = num_arg(rt, args, 0)? as u32;
    let offset = num_arg(rt, args, 1)? as f32;
    let css = str_arg(rt, args, 2)?;
    let Some(col) = parse_color(&css) else {
        return Ok(Value::Bool(false));
    };
    with(|s| {
        if let Some(g) = s.canvas_gradients.get_mut(&gid) {
            g.add_stop(offset, col);
        }
    });
    Ok(Value::Bool(true))
}

type Drawable = (Arc<Image>, f32, f32);

fn image_arg(rt: &mut Runtime, v: Value) -> Result<Option<Drawable>, Value> {
    match crate::wrap::node_of(rt, v) {
        Some(src) => Ok(Some(with(|s| {
            let i = source_image(s, src);
            let (w, h) = (i.width as f32, i.height as f32);
            (Arc::new(i), w, h)
        }))),
        None => crate::webgl::drawable(rt, v),
    }
}

/// `imageSize(fonte)`: `[largura, altura]` naturais, ou `null`.
fn image_size(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    Ok(match image_arg(rt, arg(args, 0))? {
        Some((_, w, h)) => rt.new_array(&[Value::Number(w as f64), Value::Number(h as f64)]),
        None => Value::Null,
    })
}

fn new_pattern(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let src = image_arg(rt, arg(args, 0))?;
    let rep_s = str_arg(rt, args, 1)?;
    let Some(repeat) = Repeat::from_name(&rep_s) else {
        return Ok(Value::Null);
    };
    let Some((image, ..)) = src else {
        return Ok(Value::Null);
    };
    let id = with(|s| {
        let id = s.next_canvas_obj;
        s.next_canvas_obj += 1;
        s.canvas_patterns.insert(
            id,
            Pattern {
                image,
                repeat,
                transform: Affine::IDENTITY,
            },
        );
        id
    });
    Ok(Value::Number(id as f64))
}

fn pat_transform(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let pid = num_arg(rt, args, 0)? as u32;
    let m = affine_from_args(rt, args, 1)?;
    with(|s| {
        if let Some(p) = s.canvas_patterns.get_mut(&pid) {
            p.transform = m;
        }
    });
    Ok(Value::Undefined)
}

/// `canvasDrawImage(nó, fonte, sx, sy, sw, sh, dx, dy, dw, dh)`: a fonte é
/// outro `<canvas>` ou a descrição de uma imagem (`['img', id]`...).
fn draw_image(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = node_arg(rt, args, 0)?;
    let src = image_arg(rt, arg(args, 1))?;
    let sx = num_arg(rt, args, 2)? as f32;
    let sy = num_arg(rt, args, 3)? as f32;
    let sw = num_arg(rt, args, 4)? as f32;
    let sh = num_arg(rt, args, 5)? as f32;
    let dx = num_arg(rt, args, 6)? as f32;
    let dy = num_arg(rt, args, 7)? as f32;
    let dw = num_arg(rt, args, 8)? as f32;
    let dh = num_arg(rt, args, 9)? as f32;
    let Some((img, w, h)) = src else {
        return Ok(Value::Undefined);
    };
    let (kx, ky) = (
        img.width as f32 / w.max(1.0),
        img.height as f32 / h.max(1.0),
    );
    with(|s| {
        ensure_ctx(s, id)
            .ctx
            .draw_image(&img, sx * kx, sy * ky, sw * kx, sh * ky, dx, dy, dw, dh);
    });
    Ok(Value::Undefined)
}

fn get_image_data(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = node_arg(rt, args, 0)?;
    let x = num_arg(rt, args, 1)? as i32;
    let y = num_arg(rt, args, 2)? as i32;
    // (A área já foi conferida em `canvas.js`.)
    let w = num_arg(rt, args, 3)?.max(1.0) as u32;
    let h = num_arg(rt, args, 4)?.max(1.0) as u32;
    let px = with(|s| ensure_ctx(s, id).ctx.get_image_data(x, y, w, h));
    Ok(bytes_value(rt, &px))
}

fn put_image_data(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = node_arg(rt, args, 0)?;
    let data = bytes_of(rt, arg(args, 1))?;
    let w = num_arg(rt, args, 2)?.clamp(0.0, 32768.0) as u32;
    let h = num_arg(rt, args, 3)?.clamp(0.0, 32768.0) as u32;
    let dx = num_arg(rt, args, 4)? as i32;
    let dy = num_arg(rt, args, 5)? as i32;
    let has_dirty = rt_bool(rt, arg(args, 6));
    let dirty = if has_dirty {
        Some((
            num_arg(rt, args, 7)? as i32,
            num_arg(rt, args, 8)? as i32,
            num_arg(rt, args, 9)? as i32,
            num_arg(rt, args, 10)? as i32,
        ))
    } else {
        None
    };
    with(|s| {
        ensure_ctx(s, id)
            .ctx
            .put_image_data(&data, w, h, dx, dy, dirty);
    });
    Ok(Value::Undefined)
}

pub(crate) fn install(rt: &mut Runtime, n: Value) {
    for (name, f, len) in [
        ("canvasInit", init as rush_js::NativeFn, 1),
        ("canvasResize", resize, 3),
        ("canvasToDataUrl", to_data_url, 1),
        ("canvasStack", save_restore_reset, 2),
        ("canvasGetTransform", get_transform, 1),
        ("canvasSetTransform", set_transform, 8),
        ("canvasGetProp", get_prop, 2),
        ("canvasSetProp", set_paint, 4),
        ("canvasSetAttrProp", set_prop, 3),
        ("canvasSetDash", set_dash, 2),
        ("canvasGetDash", get_dash, 1),
        ("canvasNewPath", new_path, 1),
        ("canvasSvgPath", svg_path, 1),
        ("pathBox", path_box, 1),
        ("pathLength", path_length, 1),
        ("pathPoint", path_point, 2),
        ("pathHit", path_hit, 4),
        ("canvasPathAdd", path_add, 9),
        ("canvasPathOp", path_op, 11),
        ("canvasDrawRect", draw_rect, 6),
        ("canvasDrawPath", draw_path, 4),
        ("canvasIsPoint", is_point, 6),
        ("canvasDrawText", draw_text, 6),
        ("canvasMeasureText", measure_text, 2),
        ("canvasNewGrad", new_gradient, 7),
        ("canvasGradStop", grad_stop, 3),
        ("canvasNewPat", new_pattern, 2),
        ("canvasFree", free_obj, 1),
        ("canvasPatTransform", pat_transform, 7),
        ("canvasDrawImage", draw_image, 10),
        ("imageSize", image_size, 1),
        ("canvasGetImageData", get_image_data, 5),
        ("canvasPutImageData", put_image_data, 11),
    ] {
        rt.define_function(n, name, f, len);
    }
}

/// Sincroniza `<canvas>` alterados para `page.images` com a chave `__canvas:<id>`.
pub(crate) fn sync_to_page(s: &mut State, images: &mut rush_layout::Images) {
    let gl = &s.webgl.ctxs;
    let mut loose = 0;
    for (&node, rec) in &mut s.canvases {
        if gl.contains_key(&node) {
            continue;
        }
        let key = |n: NodeId| -> Box<str> { format!("__canvas:{}", n.0).into() };
        if !s.doc.is_connected(node) {
            // Fora da árvore nada o mostra: sem a segunda cópia dos pixels.
            loose += bitmap_bytes(rec.ctx.image());
            if rec.synced_gen != UNSYNCED {
                rec.synced_gen = UNSYNCED;
                images.remove(&key(node));
            }
            continue;
        }
        let g = rec.ctx.generation();
        if rec.synced_gen == g {
            continue;
        }
        rec.synced_gen = g;
        let key = key(node);
        let img = rec.ctx.image().clone();
        images.insert(
            key,
            rush_layout::Picture {
                svg_meet: false,
                ratio_only: false,
                width: img.width as f32,
                height: img.height as f32,
                image: Arc::new(img),
            },
        );
        s.canvas_dirty = true;
    }
    for p in s.canvas_patterns.values() {
        loose += bitmap_bytes(&p.image);
    }
    s.loose_bitmaps.bytes = loose + crate::webgl::bytes(s, |n| !s.doc.is_connected(n));
}

fn bitmap_bytes(i: &Image) -> usize {
    i.px.len() * 4
}

/// Pixels que só um objeto JS segura (canvas fora da árvore, padrões). O
/// coletor do JS vê objetos de poucos bytes: sem contar os pixels, uma página
/// que cria um canvas por quadro enche a memória antes de ele rodar.
#[derive(Default)]
pub(crate) struct LooseBitmaps {
    pub bytes: usize,
    /// Os que sobraram da última coleta.
    kept: usize,
}

impl LooseBitmaps {
    /// Cresceram o bastante para uma coleta valer.
    pub fn grown(&self) -> bool {
        self.bytes > (self.kept * 2).max(64 << 20)
    }

    /// Não dá para esperar a vez da próxima coleta.
    pub fn urgent(&self) -> bool {
        self.grown() && self.bytes > self.kept + (512 << 20)
    }

    pub fn collected(&mut self, left: usize) {
        self.bytes = left;
        self.kept = left;
    }
}

/// Pixels de todos os canvas da página.
pub(crate) fn bytes(s: &State) -> usize {
    let flat = s.canvases.values().map(|r| bitmap_bytes(r.ctx.image()));
    flat.sum::<usize>() + crate::webgl::bytes(s, |_| true)
}

/// Bytes dos canvas fora da árvore, depois de uma coleta.
pub(crate) fn loose_left(s: &State) -> usize {
    let off = |n: NodeId| !s.doc.is_connected(n);
    let own = s.canvases.iter().filter(|(&n, _)| off(n));
    own.map(|(_, r)| bitmap_bytes(r.ctx.image())).sum::<usize>() + crate::webgl::bytes(s, off)
}

/// Nó de um canvas liberado.
pub(crate) fn forget(s: &mut State, id: NodeId) {
    if s.canvases.remove(&id).is_some() | crate::webgl::forget(s, id) {
        s.images.remove(format!("__canvas:{}", id.0).as_str());
    }
}

/// `N.canvasFree(id)`: o `Path2D`, gradiente ou padrão foi coletado.
fn free_obj(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = num_arg(rt, args, 0)? as u32;
    with(|s| {
        s.canvas_paths.remove(&id);
        s.canvas_gradients.remove(&id);
        s.canvas_patterns.remove(&id);
    });
    Ok(Value::Undefined)
}

/// Cria `Image` transparente se `id` for necessário para `drawImage` futuro.
#[allow(dead_code)]
fn _unused(_: &Image) {}
