//! Media Source Extensions: a parte nativa do `MediaSource` e dos
//! `SourceBuffer`s.
//!
//! As classes JS ficam no prelúdio (eventos, `updating`, validações); aqui
//! ficam o demuxer de cada `SourceBuffer` (`rush-media`), as faixas de tempo
//! armazenadas e o estado do elemento (`readyState`, `seeking`). As amostras
//! codificadas seguem para o motor de mídia do navegador como
//! [`MediaCmd::MseSamples`]; quem decodifica e toca é o processo do
//! navegador.

use std::collections::HashMap;

use rush_dom::NodeId;
use rush_js::embed as E;
use rush_js::{Root, Runtime, Value};
use rush_media::{codecs, Event, FragmentedParser, TimeRanges, TrackKind};

use crate::dom::{arg, num_arg, str_arg, R};
use crate::state::{with, MediaCmd, MseSample, MseTrack, State, Target, Task};

/// `RUSH_MSE_LOG=1`: registra no stderr o que a página faz com o MSE.
pub(crate) fn log_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("RUSH_MSE_LOG").is_some_and(|v| v != "0"))
}

/// Estado nativo de um `SourceBuffer`.
pub(crate) struct SourceBufferState {
    pub element: NodeId,
    parser: FragmentedParser,
    /// Id da faixa no contêiner → chave da faixa (única na página).
    keys: HashMap<u32, u32>,
    /// Faixas de tempo armazenadas, por chave de faixa.
    ranges: Vec<(u32, TimeRanges)>,
    /// Já recebeu um segmento de inicialização.
    init: bool,
}

impl SourceBufferState {
    /// `SourceBuffer.buffered`: a interseção das faixas de cada trilha.
    fn buffered(&self) -> TimeRanges {
        let mut it = self.ranges.iter();
        let Some((_, first)) = it.next() else {
            return TimeRanges::default();
        };
        let mut acc = first.clone();
        for (_, r) in it {
            acc = acc.intersect(r);
        }
        acc
    }
}

fn flat(rt: &mut Runtime, r: &TimeRanges) -> Value {
    let v: Vec<Value> = r
        .ranges()
        .iter()
        .flat_map(|&(a, b)| [Value::Number(a), Value::Number(b)])
        .collect();
    rt.new_array(&v)
}

fn sb_id(rt: &mut Runtime, args: &[Value]) -> Result<u32, Value> {
    Ok(num_arg(rt, args, 0)? as u32)
}

/// `N.mseSupported(type)`: `MediaSource.isTypeSupported`.
fn mse_supported(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let t = str_arg(rt, args, 0)?;
    Ok(Value::Bool(codecs::mse_supported(&t)))
}

/// `N.mseRegister(url, cb)`: liga a URL de objeto ao `MediaSource`. O
/// elemento que carregar essa URL chama `cb(id)` (e `cb(-1)` ao soltar).
fn mse_register(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let url = str_arg(rt, args, 0)?;
    let f = arg(args, 1);
    if !E::is_callable(rt, f) {
        return Err(rt.type_error("mseRegister: callback"));
    }
    let r = rt.root(f);
    let old = with(|s| s.mse_urls.insert(url, r));
    if let Some(o) = old {
        release_root(rt, o);
    }
    Ok(Value::Undefined)
}

/// `N.mseRevoke(url)`: `URL.revokeObjectURL` de um `MediaSource`. Um
/// elemento já ligado continua ligado (o YouTube revoga logo no
/// `sourceopen`).
fn mse_revoke(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let url = str_arg(rt, args, 0)?;
    if let Some(r) = with(|s| s.mse_urls.remove(&url)) {
        release_root(rt, r);
    }
    Ok(Value::Undefined)
}

/// Solta a raiz do callback se nenhuma URL, elemento ou aviso na fila a
/// usa mais.
pub(crate) fn release_root(rt: &mut Runtime, r: Root) {
    let used = with(|s| {
        s.mse_urls.values().any(|&u| u == r)
            || s.media.values().any(|m| m.mse == Some(r))
            || s.mse_pending.contains(&r)
    });
    if !used {
        rt.unroot(r);
    }
}

/// `N.sbCreate(elementId, type)` → id do `SourceBuffer`.
fn sb_create(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let el = NodeId(num_arg(rt, args, 0)? as u32);
    let ty = str_arg(rt, args, 1)?;
    if !codecs::mse_supported(&ty) {
        return Err(rt.type_error("tipo não suportado"));
    }
    if log_on() {
        eprintln!("[mse] addSourceBuffer({ty}) el={}", el.0);
    }
    let id = with(|s| {
        s.next_sb += 1;
        let id = s.next_sb;
        s.source_buffers.insert(
            id,
            SourceBufferState {
                element: el,
                parser: FragmentedParser::new(),
                keys: HashMap::new(),
                ranges: Vec::new(),
                init: false,
            },
        );
        s.media.entry(el).or_default().mse_sbs.push(id);
        id
    });
    Ok(Value::Number(id as f64))
}

/// `N.sbDelete(id)`: `removeSourceBuffer`.
fn sb_delete(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = sb_id(rt, args)?;
    with(|s| {
        let Some(sb) = s.source_buffers.remove(&id) else {
            return;
        };
        let keys: Vec<u32> = sb.ranges.iter().map(|(k, _)| *k).collect();
        if !keys.is_empty() {
            s.media_cmds.push((
                sb.element.0,
                MediaCmd::MseRemove {
                    keys,
                    start: 0.0,
                    end: f64::INFINITY,
                },
            ));
        }
        if let Some(st) = s.media.get_mut(&sb.element) {
            st.mse_sbs.retain(|&x| x != id);
        }
        update_ready(s, sb.element);
    });
    Ok(Value::Undefined)
}

/// `N.sbAppend(id, data, timestampOffset, appendWindowStart,
/// appendWindowEnd)` → `[erro, ...buffered]` (erro: `null` ou mensagem).
fn sb_append(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = sb_id(rt, args)?;
    let data = E::buffer_bytes(rt, arg(args, 1)).unwrap_or_default();
    let offset = num_arg(rt, args, 2)?;
    let win_start = num_arg(rt, args, 3)?;
    let win_end = num_arg(rt, args, 4)?;
    let offset = if offset.is_finite() { offset } else { 0.0 };
    let res = with(|s| append(s, id, &data, offset, win_start, win_end));
    if log_on() {
        match &res {
            Ok(b) => eprintln!(
                "[mse] sb{id} append {} B off={offset} -> {:?}",
                data.len(),
                b.ranges()
            ),
            Err(e) => eprintln!("[mse] sb{id} append {} B -> erro: {e}", data.len()),
        }
    }
    let mut out = vec![match &res {
        Ok(_) => Value::Null,
        Err(e) => rt.new_string(e),
    }];
    if let Ok(b) = res {
        for (a, z) in b.ranges() {
            out.push(Value::Number(*a));
            out.push(Value::Number(*z));
        }
    }
    Ok(rt.new_array(&out))
}

fn append(
    s: &mut State,
    id: u32,
    data: &[u8],
    offset: f64,
    win_start: f64,
    win_end: f64,
) -> Result<TimeRanges, String> {
    let Some(sb) = s.source_buffers.get_mut(&id) else {
        return Err("SourceBuffer removido".into());
    };
    let el = sb.element;
    let events = sb.parser.push(data).map_err(|e| e.to_string())?;
    let mut cmds = Vec::new();
    let mut size = None;
    let mut new_init = false;
    let mut protection = Vec::new();
    for ev in events {
        match ev {
            Event::Init(tracks) => {
                let mut out = Vec::new();
                for t in tracks {
                    let key = match sb.keys.get(&t.id) {
                        Some(&k) => k,
                        None => {
                            s.next_track_key += 1;
                            let k = s.next_track_key;
                            sb.keys.insert(t.id, k);
                            sb.ranges.push((k, TimeRanges::default()));
                            k
                        }
                    };
                    let video = matches!(t.kind, TrackKind::Video);
                    if video && t.width > 0 && t.height > 0 {
                        size = Some((t.width, t.height));
                    }
                    out.push(MseTrack {
                        key,
                        video,
                        codec: t.codec,
                        config: if video { t.avcc } else { t.asc },
                        width: t.width,
                        height: t.height,
                        sample_rate: t.sample_rate,
                        channels: t.channels,
                    });
                }
                new_init = !sb.init;
                sb.init = true;
                cmds.push(MediaCmd::MseTracks(out));
            }
            Event::Samples(list) => {
                let mut out = Vec::with_capacity(list.len());
                for smp in list {
                    let Some(&key) = sb.keys.get(&smp.track_id) else {
                        continue;
                    };
                    let pts = smp.pts + offset;
                    let dts = smp.dts + offset;
                    let end = pts + smp.duration.max(0.0);
                    // Janela de anexação: quadros fora dela são descartados.
                    if pts < win_start || end > win_end + 1e-6 {
                        continue;
                    }
                    if let Some((_, r)) = sb.ranges.iter_mut().find(|(k, _)| *k == key) {
                        r.add(pts, end.max(pts + 1e-3));
                    }
                    out.push(MseSample {
                        key,
                        pts,
                        dts,
                        duration: smp.duration,
                        keyframe: smp.keyframe,
                        data: smp.data,
                        enc: smp.encryption,
                    });
                }
                if !out.is_empty() {
                    cmds.push(MediaCmd::MseSamples(out));
                }
            }
            // Conteúdo cifrado: `encrypted` no elemento (EME).
            Event::Protection(d) => protection.push(d),
        }
    }
    let buffered = sb.buffered();
    for c in cmds {
        s.media_cmds.push((el.0, c));
    }
    for d in protection {
        crate::eme::protection(s, el, d);
    }
    let mut events: Vec<&'static str> = Vec::new();
    if let Some(st) = s.media.get_mut(&el) {
        if let Some(sz) = size {
            if st.video_size != Some(sz) {
                if st.video_size.is_some() {
                    events.push("resize");
                }
                st.video_size = Some(sz);
            }
        }
    }
    if new_init {
        let all = s.media.get(&el).is_some_and(|st| {
            st.mse_sbs
                .iter()
                .all(|i| s.source_buffers.get(i).is_some_and(|b| b.init))
        });
        if all {
            if let Some(st) = s.media.get_mut(&el) {
                if st.ready_state == 0 {
                    st.ready_state = 1;
                    events.push("loadedmetadata");
                }
            }
        }
    }
    for kind in events {
        s.tasks.push_back(Task::Event {
            target: Target::Node(el),
            kind,
            bubbles: false,
        });
    }
    update_ready(s, el);
    s.doc.touch();
    Ok(buffered)
}

/// `N.sbRemove(id, start, end)` → buffered.
fn sb_remove(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = sb_id(rt, args)?;
    let start = num_arg(rt, args, 1)?;
    let end = num_arg(rt, args, 2)?;
    if log_on() {
        eprintln!("[mse] sb{id} remove {start}..{end}");
    }
    let b = with(|s| {
        let sb = s.source_buffers.get_mut(&id)?;
        for (_, r) in sb.ranges.iter_mut() {
            r.remove(start, end);
        }
        let keys: Vec<u32> = sb.ranges.iter().map(|(k, _)| *k).collect();
        let el = sb.element;
        let b = sb.buffered();
        s.media_cmds
            .push((el.0, MediaCmd::MseRemove { keys, start, end }));
        update_ready(s, el);
        Some(b)
    })
    .unwrap_or_default();
    Ok(flat(rt, &b))
}

/// `N.sbAbort(id)`: descarta o que o demuxer tinha pela metade.
fn sb_abort(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = sb_id(rt, args)?;
    with(|s| {
        if let Some(sb) = s.source_buffers.get_mut(&id) {
            sb.parser.reset();
        }
    });
    Ok(Value::Undefined)
}

/// `N.sbChangeType(id, type)`: o próximo segmento de inicialização pode
/// ser de outro codec.
fn sb_change_type(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = sb_id(rt, args)?;
    let ty = str_arg(rt, args, 1)?;
    if !codecs::mse_supported(&ty) {
        return Err(rt.type_error("tipo não suportado"));
    }
    with(|s| {
        if let Some(sb) = s.source_buffers.get_mut(&id) {
            sb.parser = FragmentedParser::new();
        }
    });
    Ok(Value::Undefined)
}

/// `N.sbBuffered(id)` → `[início, fim, ...]`.
fn sb_buffered(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = sb_id(rt, args)?;
    let b =
        with(|s| s.source_buffers.get(&id).map(SourceBufferState::buffered)).unwrap_or_default();
    Ok(flat(rt, &b))
}

/// `N.mseDuration(elementId, segundos)`.
fn mse_duration(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let el = NodeId(num_arg(rt, args, 0)? as u32);
    let d = num_arg(rt, args, 1)?;
    if log_on() {
        eprintln!("[mse] duration = {d}");
    }
    with(|s| {
        let changed = s.media.get_mut(&el).is_some_and(|st| {
            let c = !(st.duration == d || (st.duration.is_nan() && d.is_nan()));
            st.duration = d;
            c
        });
        if changed {
            s.tasks.push_back(Task::Event {
                target: Target::Node(el),
                kind: "durationchange",
                bubbles: false,
            });
        }
        s.media_cmds.push((el.0, MediaCmd::MseDuration(d)));
    });
    Ok(Value::Undefined)
}

/// `N.mseEnd(elementId, ended)`: `endOfStream()` (ou reabertura por um
/// novo `appendBuffer`, com `ended = false`).
fn mse_end(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let el = NodeId(num_arg(rt, args, 0)? as u32);
    let ended = crate::dom::rt_bool(rt, arg(args, 1));
    if log_on() {
        eprintln!("[mse] endOfStream({ended})");
    }
    with(|s| {
        if let Some(st) = s.media.get_mut(&el) {
            st.mse_ended = ended;
        }
        // `endOfStream()`: a duração passa a ser o fim do que foi anexado.
        if ended {
            let end = element_buffered(s, el).end();
            if let (Some(end), Some(st)) = (end, s.media.get_mut(&el)) {
                if !(st.duration.is_finite() && st.duration >= end) {
                    st.duration = end;
                    s.media_cmds.push((el.0, MediaCmd::MseDuration(end)));
                    s.tasks.push_back(Task::Event {
                        target: Target::Node(el),
                        kind: "durationchange",
                        bubbles: false,
                    });
                }
            }
        }
        s.media_cmds.push((el.0, MediaCmd::MseEnd(ended)));
        update_ready(s, el);
    });
    Ok(Value::Undefined)
}

/// `N.mediaBuffered(element)` → `[início, fim, ...]` do elemento.
fn media_buffered(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = crate::wrap::this_node(rt, arg(args, 0))?;
    let b = with(|s| element_buffered(s, id));
    Ok(flat(rt, &b))
}

/// O que o elemento tem armazenado: a interseção das fontes (MSE) ou o
/// arquivo inteiro quando o motor já o carregou.
pub(crate) fn element_buffered(s: &State, id: NodeId) -> TimeRanges {
    let Some(st) = s.media.get(&id) else {
        return TimeRanges::default();
    };
    if st.mse.is_none() {
        let mut r = TimeRanges::default();
        if st.ready_state >= 1 && st.duration.is_finite() && st.duration > 0.0 {
            r.add(0.0, st.duration);
        }
        return r;
    }
    let mut acc: Option<TimeRanges> = None;
    let mut highest = 0.0f64;
    let all: Vec<TimeRanges> = st
        .mse_sbs
        .iter()
        .filter_map(|i| s.source_buffers.get(i).map(SourceBufferState::buffered))
        .collect();
    for b in &all {
        highest = highest.max(b.end().unwrap_or(0.0));
    }
    for b in all {
        // Com `endOfStream()`, cada fonte conta como armazenada até o
        // maior fim (como na especificação).
        let mut b = b;
        if st.mse_ended {
            if let Some(e) = b.end() {
                if e < highest {
                    b.add(e, highest);
                }
            }
        }
        acc = Some(match acc {
            None => b,
            Some(a) => a.intersect(&b),
        });
    }
    acc.unwrap_or_default()
}

/// Buraco entre o tempo atual e o que está armazenado que ainda conta
/// como "tem dados" (o player pula).
const GAP_TOLERANCE: f64 = 0.3;

/// Recalcula `readyState` (e os eventos) de um elemento ligado a um
/// `MediaSource`, a partir do que está armazenado em volta do tempo atual.
pub(crate) fn update_ready(s: &mut State, id: NodeId) {
    let Some(st) = s.media.get(&id) else { return };
    if st.mse.is_none() || st.ready_state == 0 {
        return;
    }
    let b = element_buffered(s, id);
    let Some(st) = s.media.get(&id) else { return };
    let t = st.current_time;
    let ahead = b
        .ranges()
        .iter()
        // Como o Chrome, pula buracos pequenos (início do fluxo em 0,07 s,
        // emendas entre segmentos).
        .find(|&&(a, z)| t >= a - GAP_TOLERANCE && t < z)
        .map(|&(_, z)| z - t);
    let near_end = st.mse_ended
        && st.duration.is_finite()
        && b.end().is_some_and(|e| e >= st.duration - 0.1)
        && t >= b.end().unwrap_or(0.0) - 0.1;
    let new = match ahead {
        Some(a) if a >= 1.0 || st.mse_ended => 4,
        Some(_) => 3,
        None if near_end => 4,
        None => 1,
    };
    let old = st.ready_state;
    let seeking = st.seeking;
    let paused = st.paused;
    let mut events: Vec<&'static str> = Vec::new();
    if seeking && new >= 3 {
        events.push("seeked");
        events.push("timeupdate");
    }
    if old < 2 && new >= 2 {
        events.push("loadeddata");
    }
    if old < 3 && new >= 3 {
        events.push("canplay");
        if !paused {
            events.push("playing");
        }
    }
    if old < 4 && new >= 4 {
        events.push("canplaythrough");
    }
    if old >= 3 && new < 3 && !paused {
        events.push("waiting");
    }
    if let Some(st) = s.media.get_mut(&id) {
        st.ready_state = new;
        if seeking && new >= 3 {
            st.seeking = false;
        }
    }
    for kind in events {
        s.tasks.push_back(Task::Event {
            target: Target::Node(id),
            kind,
            bubbles: false,
        });
    }
}

/// Liga o elemento `id` ao `MediaSource` da URL `src`, se for uma URL de
/// `MediaSource`. Devolve `true` quando ligou.
pub(crate) fn attach_if_mse(s: &mut State, id: NodeId, src: &str) -> bool {
    let Some(&cb) = s.mse_urls.get(src) else {
        return false;
    };
    let st = s.media.entry(id).or_default();
    st.mse = Some(cb);
    st.has_external_engine = true;
    s.media_cmds.push((id.0, MediaCmd::MseOpen));
    s.mse_pending.push(cb);
    s.tasks.push_back(Task::Notify(cb, id.0 as f64));
    true
}

/// Solta o `MediaSource` ligado ao elemento (nova fonte, `load()` ou
/// remoção). O `MediaSource` recebe `cb(-1)` e fecha.
pub(crate) fn detach(s: &mut State, id: NodeId) {
    let Some(st) = s.media.get_mut(&id) else {
        return;
    };
    let Some(cb) = st.mse.take() else { return };
    let sbs = std::mem::take(&mut st.mse_sbs);
    st.mse_ended = false;
    st.video_size = None;
    for i in sbs {
        s.source_buffers.remove(&i);
    }
    s.mse_pending.push(cb);
    s.tasks.push_back(Task::Notify(cb, -1.0));
}

pub(crate) fn install(rt: &mut Runtime, n: Value) {
    for (name, f, len) in [
        ("mseSupported", mse_supported as rush_js::NativeFn, 1),
        ("mseRegister", mse_register, 2),
        ("mseRevoke", mse_revoke, 1),
        ("mseDuration", mse_duration, 2),
        ("mseEnd", mse_end, 2),
        ("sbCreate", sb_create, 2),
        ("sbDelete", sb_delete, 1),
        ("sbAppend", sb_append, 5),
        ("sbRemove", sb_remove, 3),
        ("sbAbort", sb_abort, 1),
        ("sbChangeType", sb_change_type, 2),
        ("sbBuffered", sb_buffered, 1),
        ("mediaBuffered", media_buffered, 1),
    ] {
        rt.define_function(n, name, f, len);
    }
}
