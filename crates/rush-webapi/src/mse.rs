//! Media Source Extensions: a parte nativa do `MediaSource` e dos
//! `SourceBuffer`s.
//!
//! As classes JS ficam no prelúdio (eventos, `updating`, validações); aqui
//! ficam o demuxer de cada `SourceBuffer` (`rush-media`), as faixas de tempo
//! armazenadas e o estado do elemento (`readyState`, `seeking`). As amostras
//! codificadas seguem para o motor de mídia do navegador como
//! [`MediaCmd::MseSamples`]; quem decodifica e toca é o processo do
//! navegador.
//!
//! **Caminho protegido** (EME com CDM do sistema, como o PlayReady): o
//! pipeline do sistema demuxa, decifra e decodifica sozinho. Os segmentos
//! seguem inteiros ([`MediaCmd::ProtectedAppend`]) e o demuxer daqui só
//! mantém a contabilidade da página (`buffered`, `readyState`, o evento
//! `encrypted`). O `setMediaKeys` pode vir antes ou depois do
//! `addSourceBuffer`, como a especificação permite: enquanto o elemento não
//! tem `MediaKeys` e o conteúdo é cifrado, os `appendBuffer`s ficam
//! guardados ([`Replay`]) para serem repassados ao pipeline do sistema se o
//! `MediaKeys` que chegar for de caminho protegido.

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

/// Teto do que um `SourceBuffer` guarda para repassar ao pipeline
/// protegido (ver [`Replay`]). Passou disso, fica só o segmento de
/// inicialização: a página volta a pedir o que faltar quando o player
/// esperar dados.
const MAX_REPLAY_BYTES: usize = 64 << 20;

/// Uma operação guardada de um `SourceBuffer` com conteúdo cifrado ainda
/// sem `MediaKeys`.
enum Replay {
    Append {
        data: Vec<u8>,
        offset: f64,
        window: (f64, f64),
        /// O segmento trazia um segmento de inicialização.
        init: bool,
    },
    Remove(f64, f64),
}

/// Estado nativo de um `SourceBuffer`.
pub(crate) struct SourceBufferState {
    pub element: NodeId,
    /// Tipo pedido no `addSourceBuffer` (para o pipeline protegido).
    mime: String,
    /// Já viu conteúdo cifrado (`pssh`/`tenc` ou amostras cifradas).
    encrypted: bool,
    /// Último `appendBuffer` com segmento de inicialização, com o
    /// `timestampOffset` e a janela da época.
    last_init: Option<(Vec<u8>, f64, (f64, f64))>,
    /// O que repassar se o `MediaKeys` vier depois (caminho protegido).
    replay: Vec<Replay>,
    replay_bytes: usize,
    /// `timestampOffset` e janela já enviados ao pipeline protegido.
    sent_offset: f64,
    sent_window: (f64, f64),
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
                mime: ty.clone(),
                encrypted: false,
                last_init: None,
                replay: Vec::new(),
                replay_bytes: 0,
                sent_offset: 0.0,
                sent_window: (0.0, f64::INFINITY),
                parser: FragmentedParser::new(),
                keys: HashMap::new(),
                ranges: Vec::new(),
                init: false,
            },
        );
        let st = s.media.entry(el).or_default();
        st.mse_sbs.push(id);
        if st.protected_open {
            s.media_cmds
                .push((el.0, MediaCmd::ProtectedAddBuffer { sb: id, mime: ty }));
        } else if st.media_keys_protected {
            ensure_protected(s, el);
        }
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
        if is_protected(s, sb.element) {
            s.media_cmds
                .push((sb.element.0, MediaCmd::ProtectedRemoveBuffer { sb: id }));
        } else if !keys.is_empty() {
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
    let Some(el) = s.source_buffers.get(&id).map(|sb| sb.element) else {
        return Err("SourceBuffer removido".into());
    };
    let protected = is_protected(s, el);
    if protected && data.len() > rush_ipc::MAX_PROTECTED_SEGMENT {
        return Err("segmento grande demais para o pipeline protegido".into());
    }
    let keyless = s.media.get(&el).map_or(true, |st| st.media_keys.is_none());
    let Some(sb) = s.source_buffers.get_mut(&id) else {
        return Err("SourceBuffer removido".into());
    };
    let events = match sb.parser.push(data) {
        Ok(ev) => ev,
        // No caminho protegido quem decide é o pipeline do sistema (pode
        // aceitar o que o demuxer daqui não conhece): o segmento segue.
        Err(e) if protected => {
            if log_on() {
                eprintln!("[mse] sb{id} demux local falhou ({e}); segue para o pipeline protegido");
            }
            sb.parser.reset();
            Vec::new()
        }
        Err(e) => return Err(e.to_string()),
    };
    let mut cmds = Vec::new();
    let mut size = None;
    let mut length = None::<f64>;
    let mut new_init = false;
    let mut had_init = false;
    let mut protection = Vec::new();
    for ev in events {
        match ev {
            Event::Init(tracks) => {
                let mut out = Vec::new();
                for t in tracks {
                    if let Some(d) = t.duration.filter(|d| *d > 0.0) {
                        length = Some(length.map_or(d, |l| l.max(d)));
                    }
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
                had_init = true;
                if !protected {
                    cmds.push(MediaCmd::MseTracks(out));
                }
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
                    if smp.encryption.is_some() {
                        sb.encrypted = true;
                    }
                    if protected {
                        continue;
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
            Event::Protection(d) => {
                sb.encrypted = true;
                protection.push(d);
            }
        }
    }
    let window = (win_start, win_end);
    if had_init {
        sb.last_init = Some((data.to_vec(), offset, window));
    }
    if protected {
        push_protected_append(sb, id, data.to_vec(), offset, window, &mut cmds);
    } else if keyless && sb.encrypted {
        // Cifrado e ainda sem `MediaKeys`: guarda para o caso de o
        // `MediaKeys` ser de caminho protegido.
        if sb.replay_bytes + data.len() > MAX_REPLAY_BYTES {
            sb.replay.clear();
            sb.replay_bytes = 0;
        }
        sb.replay_bytes += data.len();
        sb.replay.push(Replay::Append {
            data: data.to_vec(),
            offset,
            window,
            init: had_init,
        });
    }
    let buffered = sb.buffered();
    for c in cmds {
        s.media_cmds.push((el.0, c));
    }
    for d in protection {
        crate::eme::protection(s, el, d);
    }
    let mut events: Vec<&'static str> = Vec::new();
    // Sem duração dada pela página, vale a do segmento de inicialização; um
    // que não diz é de transmissão ao vivo (MSE, « initialization segment
    // received »).
    if had_init && s.media.get(&el).is_some_and(|st| st.duration.is_nan()) {
        set_duration(s, el, length.unwrap_or(f64::INFINITY));
    }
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
    // Nada do documento mudou: marcá-lo refazia o estilo e o layout da página
    // inteira a cada pedaço de vídeo que chegava. O tamanho que o layout usa
    // vem com o quadro.
    update_ready(s, el);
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
        if !sb.replay.is_empty() {
            sb.replay.push(Replay::Remove(start, end));
        }
        let cmd = if is_protected(s, el) {
            MediaCmd::ProtectedRemove { sb: id, start, end }
        } else {
            MediaCmd::MseRemove { keys, start, end }
        };
        s.media_cmds.push((el.0, cmd));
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
            let el = sb.element;
            if is_protected(s, el) {
                s.media_cmds
                    .push((el.0, MediaCmd::ProtectedAbort { sb: id }));
            }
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
    with(|s| set_duration(s, el, d));
    Ok(Value::Undefined)
}

fn set_duration(s: &mut State, el: NodeId, d: f64) {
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
}

/// `N.mseGetDuration(elementId)`: a do elemento, que muda também pelo
/// segmento de inicialização e por `endOfStream()`.
fn mse_get_duration(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let el = NodeId(num_arg(rt, args, 0)? as u32);
    let d = with(|s| s.media.get(&el).map_or(f64::NAN, |st| st.duration));
    Ok(Value::Number(d))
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

/// `networkState` e `error.code` (0: nenhum) do elemento.
fn media_network(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = crate::wrap::this_node(rt, arg(args, 0))?;
    let (net, code) = with(|s| {
        let Some(st) = s.media.get(&id) else {
            return (0, 0);
        };
        let code = match &st.file {
            _ if !st.error => 0,
            Some(f) if f.failure > 0 => f.failure,
            _ => 4,
        };
        let loading = st.file.as_ref().map_or(st.ready_state < 4, |f| f.loading);
        let net = match (code, st.src.is_empty()) {
            (4, _) => 3,
            (_, true) => 0,
            _ if loading => 2,
            _ => 1,
        };
        (net, code)
    });
    let out = rt.new_array(&[Value::Number(net.into()), Value::Number(code.into())]);
    Ok(out)
}

/// O que o elemento tem armazenado: a interseção das fontes (MSE) ou o
/// que o motor já guardou do arquivo.
pub(crate) fn element_buffered(s: &State, id: NodeId) -> TimeRanges {
    let Some(st) = s.media.get(&id) else {
        return TimeRanges::default();
    };
    if st.mse.is_none() {
        let mut r = TimeRanges::default();
        if let Some(f) = &st.file {
            for &(a, b) in &f.buffered {
                r.add(a, b);
            }
            return r;
        }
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
    let runs = !paused && !st.ended && new >= 3;
    let starts = runs && !st.running;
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
    }
    if starts {
        events.push("playing");
    }
    if old < 4 && new >= 4 {
        events.push("canplaythrough");
    }
    if old >= 3 && new < 3 && !paused {
        events.push("waiting");
    }
    if let Some(st) = s.media.get_mut(&id) {
        st.ready_state = new;
        st.running = runs;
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
    crate::play::settle(s, id);
}

/// Liga o elemento `id` ao `MediaSource` da URL `src`, se for uma URL de
/// `MediaSource`. Devolve `true` quando ligou.
pub(crate) fn attach_if_mse(s: &mut State, id: NodeId, src: &str) -> bool {
    let Some(&cb) = s.mse_urls.get(src) else {
        return false;
    };
    let st = s.media.entry(id).or_default();
    st.mse = Some(cb);
    st.protected_open = false;
    s.media_cmds.push((id.0, MediaCmd::MseOpen));
    // `setMediaKeys` (de caminho protegido) antes de ligar a fonte.
    ensure_protected(s, id);
    s.mse_pending.push(cb);
    s.tasks.push_back(Task::Notify(cb, id.0 as f64));
    true
}

/// O `MediaSource` ligado a `el` já toca no pipeline protegido.
fn is_protected(s: &State, el: NodeId) -> bool {
    s.media.get(&el).is_some_and(|st| st.protected_open)
}

/// Manda um segmento ao pipeline protegido, com o `timestampOffset` e a
/// janela de anexação antes, se mudaram.
fn push_protected_append(
    sb: &mut SourceBufferState,
    id: u32,
    data: Vec<u8>,
    offset: f64,
    window: (f64, f64),
    out: &mut Vec<MediaCmd>,
) {
    if sb.sent_offset != offset {
        sb.sent_offset = offset;
        out.push(MediaCmd::ProtectedTimestampOffset { sb: id, offset });
    }
    if sb.sent_window != window && window.0 >= 0.0 && window.1 > window.0 {
        sb.sent_window = window;
        out.push(MediaCmd::ProtectedAppendWindow {
            sb: id,
            start: window.0,
            end: window.1,
        });
    }
    out.push(MediaCmd::ProtectedAppend { sb: id, data });
}

/// Passa o `MediaSource` de `el` ao pipeline protegido, se o elemento tem
/// um `MediaKeys` de caminho protegido e uma fonte ligada: cria lá os
/// `SourceBuffer`s que já existem e repassa o que eles guardaram (o
/// `setMediaKeys` veio depois do `addSourceBuffer`/`appendBuffer`).
pub(crate) fn ensure_protected(s: &mut State, el: NodeId) {
    let Some(st) = s.media.get_mut(&el) else {
        return;
    };
    if st.mse.is_none() || !st.media_keys_protected || st.protected_open {
        return;
    }
    st.protected_open = true;
    let sbs = st.mse_sbs.clone();
    // O estado que a página já deu ao elemento vale para o player novo.
    let duration = st.duration;
    let ended = st.mse_ended;
    let (time, paused) = (st.current_time, st.paused);
    if log_on() {
        eprintln!(
            "[mse] el={} passa ao pipeline protegido ({} SourceBuffers)",
            el.0,
            sbs.len()
        );
    }
    let mut cmds = vec![MediaCmd::ProtectedOpen];
    if !duration.is_nan() {
        cmds.push(MediaCmd::MseDuration(duration));
    }
    for id in sbs {
        let Some(sb) = s.source_buffers.get_mut(&id) else {
            continue;
        };
        cmds.push(MediaCmd::ProtectedAddBuffer {
            sb: id,
            mime: sb.mime.clone(),
        });
        let replay = std::mem::take(&mut sb.replay);
        sb.replay_bytes = 0;
        // Sem segmento de inicialização no começo do que foi guardado (o
        // conteúdo só se mostrou cifrado depois): o último vai antes.
        let starts_with_init = matches!(replay.first(), Some(Replay::Append { init: true, .. }));
        if !starts_with_init {
            if let Some((data, offset, window)) = sb.last_init.clone() {
                push_protected_append(sb, id, data, offset, window, &mut cmds);
            }
        }
        for op in replay {
            match op {
                Replay::Append {
                    data,
                    offset,
                    window,
                    ..
                } => push_protected_append(sb, id, data, offset, window, &mut cmds),
                Replay::Remove(start, end) => {
                    cmds.push(MediaCmd::ProtectedRemove { sb: id, start, end })
                }
            }
        }
    }
    if ended {
        cmds.push(MediaCmd::MseEnd(true));
    }
    if time > 0.0 {
        cmds.push(MediaCmd::Seek(time));
    }
    if !paused {
        cmds.push(MediaCmd::Play);
    }
    s.media_cmds.extend(cmds.into_iter().map(|c| (el.0, c)));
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
    st.protected_open = false;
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
        ("mseGetDuration", mse_get_duration, 1),
        ("mseEnd", mse_end, 2),
        ("sbCreate", sb_create, 2),
        ("sbDelete", sb_delete, 1),
        ("sbAppend", sb_append, 5),
        ("sbRemove", sb_remove, 3),
        ("sbAbort", sb_abort, 1),
        ("sbChangeType", sb_change_type, 2),
        ("sbBuffered", sb_buffered, 1),
        ("mediaBuffered", media_buffered, 1),
        ("mediaNetwork", media_network, 1),
    ] {
        rt.define_function(n, name, f, len);
    }
}
