//! Os controles do `<video controls>` e do `<audio controls>`: ponteiro,
//! arrasto, teclado e quando eles somem. O desenho e a geometria ficam em
//! [`rush_layout::media_ui`].

use rush_dom::NodeId;
use rush_gfx::Rect;
use rush_ipc::PickerOption;
use rush_js::{Runtime, Value};
use rush_layout::media_ui::{self as ui, Controls, MediaUi, Part};

use crate::dom;
use crate::fields::PickerAsk;
use crate::state::{with, State};

/// Tocando e sem o ponteiro mexer, os controles do vídeo somem depois disto.
const LINGER_MS: f64 = 3000.0;
const FADE_MS: f64 = 160.0;
/// A barra do volume continua à vista depois das setas.
const VOLUME_MS: f64 = 1500.0;
/// Passo das setas: segundos na linha do tempo e fração do volume.
const SEEK_STEP: f64 = 5.0;
const VOLUME_STEP: f32 = 0.05;

const RATES: [f64; 8] = [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0];
/// Os números das linhas do menu dizem o que cada uma faz.
const RATE_ID: u32 = 100;
/// "Desativada"; as legendas vêm depois, na ordem.
const CAPTION_ID: u32 = 1000;

/// Linhas de legenda no menu, no máximo.
const MAX_CAPTIONS: usize = 100;

#[derive(Clone, Copy)]
struct Fade {
    from: f32,
    to: f32,
    start: f64,
}

impl Fade {
    fn at(&self, now: f64) -> f32 {
        let k = ((now - self.start) / FADE_MS).clamp(0.0, 1.0) as f32;
        self.from + (self.to - self.from) * k
    }

    fn done(&self, now: f64) -> bool {
        now >= self.start + FADE_MS
    }
}

#[derive(Default)]
pub(crate) struct Ctl {
    /// Mídia sob o ponteiro, a parte dela e o ponto da linha do tempo.
    hover: Option<(NodeId, Option<Part>, Option<f32>)>,
    /// Onde o ponteiro estava: a página refeita sob ele manda o mesmo
    /// lugar de novo, e isso não conta como mexer o mouse.
    at: Option<(f32, f32)>,
    drag: Option<(NodeId, Part)>,
    /// O menu de ajustes aberto.
    menu: Option<NodeId>,
    volume: Option<(NodeId, f64)>,
    /// Até quando os controles de cada vídeo ficam à vista.
    until: rush_dom::NodeMap<f64>,
    fades: rush_dom::NodeMap<Fade>,
}

impl Ctl {
    /// Quando há o que mudar sozinho, no relógio da página.
    pub(crate) fn wake(&self, frame: f64) -> Option<f64> {
        let fading = self.fades.values().any(|f| f.from != f.to);
        let due = self.until.values().copied();
        due.chain(self.volume.map(|v| v.1))
            .map(|t| t.max(frame))
            .chain(fading.then_some(frame))
            .reduce(f64::min)
    }

    /// O elemento (vídeo ou áudio) que segura o ponteiro.
    pub(crate) fn dragging(&self) -> Option<NodeId> {
        self.drag.map(|d| d.0)
    }
}

fn is_video(s: &State, id: NodeId) -> bool {
    s.doc.is_tag(id, "video")
}

/// Mídia que mostra os controles do navegador.
fn controlled(s: &State, id: NodeId) -> bool {
    id.index() < s.doc.len()
        && s.doc
            .element(id)
            .is_some_and(|e| matches!(&*e.tag, "video" | "audio") && e.attr("controls").is_some())
}

fn paused(s: &State, id: NodeId) -> bool {
    s.media.get(&id).map_or(true, |m| m.paused)
}

/// Os controles de `id` devem estar à vista?
fn wanted(s: &State, id: NodeId, now: f64) -> bool {
    let c = &s.media_ui;
    !is_video(s, id)
        || paused(s, id)
        || c.dragging() == Some(id)
        || c.menu == Some(id)
        || c.until.get(&id).is_some_and(|t| *t > now)
        || c.hover.is_some_and(|h| h.0 == id && h.1.is_some())
}

/// Opacidade de agora, começando a transição se o destino mudou.
fn alpha(s: &mut State, id: NodeId, now: f64) -> f32 {
    let to = if wanted(s, id, now) { 1.0 } else { 0.0 };
    let known = s.media_ui.fades.get(&id).copied();
    let f = known.unwrap_or(Fade {
        from: to,
        to,
        start: now - FADE_MS,
    });
    let mut f = if f.to == to {
        f
    } else {
        Fade {
            from: f.at(now),
            to,
            start: now,
        }
    };
    if f.done(now) || rush_css::prefers_reduced_motion() {
        f.from = f.to;
    }
    if known.is_some() || f.to < 1.0 {
        s.media_ui.fades.insert(id, f);
    }
    f.at(now)
}

fn content(s: &mut State, id: NodeId) -> Option<(Rect, bool)> {
    let b = crate::geom::rect_in(s, id)?;
    let (border, pad) = crate::computed::insets(s, id)?;
    let e = |i: usize| border[i] + pad[i];
    let (w, h) = (b.w - e(1) - e(3), b.h - e(0) - e(2));
    let r = Rect::new(b.x + e(3), b.y + e(0), w.max(0.0), h.max(0.0));
    Some((r, b.fixed))
}

/// Refaz o que os controles de `id` mostram. Só toca no documento se algo à
/// vista mudou: o motor avisa o tempo várias vezes por segundo.
pub(crate) fn refresh(s: &mut State, id: NodeId) {
    if !controlled(s, id) {
        s.media_ui.fades.remove(&id);
        s.media_ui.until.remove(&id);
        ui::show(id, None);
        return;
    }
    let now = s.now();
    let alpha = alpha(s, id, now);
    // Voltando a aparecer, os botões já valem: o clique pode vir antes do
    // primeiro quadro da transição.
    let shown = if alpha <= 0.0 && !wanted(s, id, now) {
        MediaUi {
            alpha,
            ..MediaUi::default()
        }
    } else {
        let width = content(s, id).map_or(300.0, |r| r.0.w.max(1.0));
        let buffered = crate::mse::element_buffered(s, id).ranges().to_vec();
        let c = &s.media_ui;
        let over = c.hover.filter(|h| h.0 == id);
        let mut u = MediaUi {
            alpha,
            buffered,
            hover: c
                .drag
                .filter(|d| d.0 == id)
                .map(|d| d.1)
                .or(over.and_then(|h| h.1)),
            aim: over.and_then(|h| h.2),
            volume_open: c.volume.is_some_and(|v| v.0 == id && v.1 > now),
            fullscreen: s
                .doc
                .element(id)
                .is_some_and(|e| e.attr("data-rush-fullscreen").is_some()),
            ..MediaUi::default()
        };
        if let Some(m) = s.media.get(&id) {
            // Sem duração ainda: zero, que é igual a si mesmo.
            u.duration = m.duration.max(0.0);
            u.paused = m.paused;
            u.ended = m.ended;
            u.muted = m.muted;
            u.volume = m.volume;
            // Meio pixel da linha ou um segundo do relógio: menos que isso
            // não aparece.
            let step = (m.duration / f64::from(width * 2.0)).clamp(0.01, 1.0);
            u.time = if m.duration.is_finite() {
                (m.current_time / step).floor() * step
            } else {
                m.current_time.floor()
            };
        } else {
            u.muted = s.doc.element(id).is_some_and(|e| e.attr("muted").is_some());
        }
        if let Some(t) = s.tracks.info.get(&id).filter(|t| !t.labels.is_empty()) {
            u.captions = is_video(s, id).then_some(t.on.is_some());
        }
        let away = s.pip.is_some_and(|p| p.0 == id);
        u.pip = (away || crate::pip::offered(s, id)).then_some(away);
        u
    };
    if ui::show(id, Some(shown)) {
        s.doc.touch_node(id);
    }
}

/// O ponteiro mexeu, uma tecla valeu ou a mídia começou: à vista de novo.
pub(crate) fn stir(s: &mut State, id: NodeId) {
    if controlled(s, id) {
        if is_video(s, id) {
            let until = s.now() + LINGER_MS;
            s.media_ui.until.insert(id, until);
        }
        refresh(s, id);
    }
}

/// O que muda com o relógio: transições, a hora de sumir.
pub(crate) fn tick(s: &mut State) {
    let now = s.now();
    let c = &mut s.media_ui;
    let mut ids: Vec<NodeId> = c
        .fades
        .iter()
        .filter(|f| f.1.from != f.1.to)
        .map(|f| *f.0)
        .collect();
    c.until.retain(|id, t| {
        if *t <= now {
            ids.push(*id);
        }
        *t > now
    });
    if let Some((id, _)) = c.volume.filter(|v| v.1 <= now) {
        c.volume = None;
        ids.push(id);
    }
    for id in ids {
        refresh(s, id);
    }
}

/// Os controles de `id` e o ponto (da janela) nas coordenadas deles.
fn locate(s: &mut State, id: NodeId, x: f32, y: f32) -> Option<(Controls, f32, f32)> {
    if !controlled(s, id) {
        return None;
    }
    let (r, fixed) = content(s, id)?;
    let (dx, dy) = if fixed { (0.0, 0.0) } else { s.scroll };
    let c = ui::place(r, is_video(s, id), &ui::shown(id));
    Some((c, x + dx, y + dy))
}

/// O ponteiro está sobre `target` (`None`: saiu da página).
pub(crate) fn hover(s: &mut State, target: Option<NodeId>, x: f32, y: f32) {
    let before = s.media_ui.hover.map(|h| h.0);
    let target = target.filter(|t| controlled(s, *t));
    s.media_ui.hover = target.map(|id| match locate(s, id, x, y) {
        Some((c, px, py)) => {
            let p = c.hit(px, py);
            let aim = p
                .filter(|p| *p == Part::Track)
                .and_then(|p| c.fraction(p, px));
            (id, p, aim)
        }
        None => (id, None, None),
    });
    let at = target.map(|_| (x, y));
    let moved = std::mem::replace(&mut s.media_ui.at, at) != at;
    if moved {
        s.media_ui.menu = None;
    }
    if let Some(old) = before.filter(|b| Some(*b) != target) {
        refresh(s, old);
    }
    if let Some(id) = target {
        if moved {
            stir(s, id);
        } else {
            refresh(s, id);
        }
    }
}

/// Aperto do botão em `id`: começa a arrastar uma das barras?
pub(crate) fn press(s: &mut State, id: NodeId, x: f32, y: f32) {
    let part = locate(s, id, x, y).and_then(|(c, px, py)| c.hit(px, py));
    if let Some(p @ (Part::Track | Part::Volume)) = part {
        s.media_ui.drag = Some((id, p));
        drag(s, x);
    }
}

/// Leva a barra presa ao ponteiro até `x`.
pub(crate) fn drag(s: &mut State, x: f32) {
    let Some((id, part)) = s.media_ui.drag else {
        return;
    };
    let Some((c, px, _)) = locate(s, id, x, 0.0) else {
        return;
    };
    let Some(k) = c.fraction(part, px) else {
        return;
    };
    if part == Part::Volume {
        // A barra de uma mídia muda parte do zero.
        if let Some(m) = s.media.get_mut(&id).filter(|m| m.muted) {
            m.volume = m.volume.min(k);
        }
        set_volume(s, id, k);
        return;
    }
    let d = s.media.get(&id).map_or(f64::NAN, |m| m.duration);
    if d.is_finite() && d > 0.0 {
        if let Some(h) = s.media_ui.hover.as_mut().filter(|h| h.0 == id) {
            h.2 = Some(k);
        }
        dom::media_seek_node(s, id, f64::from(k) * d);
    }
}

/// Solta a barra. `true` se havia uma presa.
pub(crate) fn release(s: &mut State, x: f32) -> bool {
    drag(s, x);
    let was = s.media_ui.drag.take();
    if let Some((id, _)) = was {
        stir(s, id);
    }
    was.is_some()
}

fn set_volume(s: &mut State, id: NodeId, v: f32) {
    let v = v.clamp(0.0, 1.0);
    let m = s.media.entry(id).or_default();
    // Aumentar o volume traz o som de volta; baixar, não.
    let muted = m.muted && (v <= 0.0 || v < m.volume);
    if m.volume == v && m.muted == muted {
        return;
    }
    (m.volume, m.muted) = (v, muted);
    s.media_cmds
        .push((id.0, crate::state::MediaCmd::SetVolume(v, muted)));
    dom::queue_media_event(s, id, "volumechange");
    refresh(s, id);
}

fn toggle(s: &mut State, id: NodeId) {
    if paused(s, id) {
        dom::media_play_node(s, id);
    } else {
        dom::media_pause_node(s, id);
    }
}

fn fullscreen(rt: &mut Runtime, id: NodeId) {
    let el = crate::wrap::wrap(rt, id);
    dom::call_hook(rt, "mediaFullscreen", &[el]);
    with(|s| refresh(s, id));
}

fn has_captions(s: &State, id: NodeId) -> bool {
    is_video(s, id) && s.tracks.info.get(&id).is_some_and(|t| !t.labels.is_empty())
}

/// Desliga a legenda, ou volta com a última que estava à vista.
fn toggle_captions(rt: &mut Runtime, id: NodeId) {
    let to = with(|s| {
        let t = s.tracks.info.get(&id)?;
        t.on.is_none().then_some(t.last)
    });
    crate::tracks::choose(rt, id, to);
}

/// Clique (já aceito pela página) em `id`. `true` se era dos controles.
pub(crate) fn click(rt: &mut Runtime, id: NodeId, x: f32, y: f32) -> bool {
    let hit = with(|s| {
        let (c, px, py) = locate(s, id, x, y)?;
        let part = c.hit(px, py);
        let video = is_video(s, id);
        match part {
            Some(Part::Play) => toggle(s, id),
            Some(Part::Mute) => dom::media_toggle_mute_node(s, id),
            Some(Part::Settings) => ask_settings(s, id, c.rect(Part::Settings)?),
            Some(Part::Captions) if s.tracks.info.get(&id)?.labels.len() > 1 => {
                let options = caption_rows(s, id);
                ask(s, id, c.rect(Part::Captions)?, options);
            }
            Some(_) => {}
            // No vídeo, qualquer lugar fora da barra toca e pausa.
            None if video && !c.bar.contains(px, py) => {
                toggle(s, id);
                if s.pointer.count() == 2 {
                    return Some(Some(Part::Fullscreen));
                }
            }
            None if !video => return None,
            None => {}
        }
        stir(s, id);
        Some(part)
    });
    match hit {
        Some(Some(Part::Fullscreen)) => fullscreen(rt, id),
        Some(Some(Part::Pip)) => crate::pip::toggle(rt, id),
        Some(Some(Part::Captions)) if with(|s| s.media_ui.menu.is_none()) => {
            toggle_captions(rt, id)
        }
        _ => {}
    }
    hit.is_some()
}

/// Tecla numa mídia em foco. `true` se os controles a usaram.
pub(crate) fn key(rt: &mut Runtime, id: NodeId, key: &str) -> bool {
    if !with(|s| controlled(s, id)) {
        return false;
    }
    if key.eq_ignore_ascii_case("f") && with(|s| is_video(s, id)) {
        fullscreen(rt, id);
        with(|s| stir(s, id));
        return true;
    }
    if key.eq_ignore_ascii_case("c") && with(|s| has_captions(s, id)) {
        toggle_captions(rt, id);
        with(|s| stir(s, id));
        return true;
    }
    with(|s| {
        let (time, end) = s
            .media
            .get(&id)
            .map_or((0.0, f64::NAN), |m| (m.current_time, m.duration));
        let seek = |s: &mut State, to: f64| {
            if end.is_finite() {
                dom::media_seek_node(s, id, to.clamp(0.0, end));
            }
        };
        let louder = |s: &mut State, by: f32| {
            let v = s.media.get(&id).map_or(1.0, |m| m.volume);
            // Em centésimos: somar 0,05 vinte vezes tem de dar 1.
            set_volume(s, id, ((v + by) * 100.0).round() / 100.0);
            s.media_ui.volume = Some((id, s.now() + VOLUME_MS));
        };
        match key {
            " " | "k" | "K" => toggle(s, id),
            "m" | "M" => dom::media_toggle_mute_node(s, id),
            "ArrowLeft" => seek(s, time - SEEK_STEP),
            "ArrowRight" => seek(s, time + SEEK_STEP),
            "Home" => seek(s, 0.0),
            "End" => seek(s, end),
            "ArrowUp" => louder(s, VOLUME_STEP),
            "ArrowDown" => louder(s, -VOLUME_STEP),
            _ => return false,
        }
        stir(s, id);
        true
    })
}

// ------------------------------------------------------------------- menu

fn row(id: u32, label: String, selected: bool) -> PickerOption {
    PickerOption {
        id,
        label,
        disabled: false,
        selected,
        group: false,
        inside: true,
    }
}

fn title(id: u32, label: &str) -> PickerOption {
    PickerOption {
        id,
        label: label.into(),
        disabled: true,
        selected: false,
        group: true,
        inside: false,
    }
}

fn rate_label(r: f64) -> String {
    if r == 1.0 {
        "Normal".into()
    } else {
        format!("{r}×").replace('.', ",")
    }
}

/// O menu de ajustes: o mesmo do `<select>`, desenhado pelo navegador.
fn ask_settings(s: &mut State, id: NodeId, at: Rect) {
    let rate = s.media.get(&id).map_or(1.0, |m| m.rate);
    let mut options = vec![title(RATE_ID - 1, "Velocidade")];
    options.extend(
        RATES
            .iter()
            .zip(RATE_ID..)
            .map(|(&r, n)| row(n, rate_label(r), r == rate)),
    );
    if has_captions(s, id) {
        options.push(title(CAPTION_ID - 1, "Legendas"));
        options.extend(caption_rows(s, id));
    }
    ask(s, id, at, options);
}

fn caption_rows(s: &State, id: NodeId) -> Vec<PickerOption> {
    let Some(t) = s.tracks.info.get(&id) else {
        return Vec::new();
    };
    let mut rows = vec![row(CAPTION_ID, "Desativada".into(), t.on.is_none())];
    let names = t.labels.iter().take(MAX_CAPTIONS).enumerate();
    rows.extend(names.map(|(i, l)| {
        let label = l.chars().take(80).collect();
        row(CAPTION_ID + 1 + i as u32, label, t.on == Some(i))
    }));
    rows
}

fn ask(s: &mut State, id: NodeId, at: Rect, options: Vec<PickerOption>) {
    let Some((_, fixed)) = content(s, id) else {
        return;
    };
    let (dx, dy) = if fixed { (0.0, 0.0) } else { s.scroll };
    s.media_ui.menu = Some(id);
    s.picker_ask = Some(PickerAsk {
        node: id.0,
        kind: "select".into(),
        value: String::new(),
        min: String::new(),
        max: String::new(),
        step: String::new(),
        options,
        rect: Rect::new(at.x - dx, at.y - dy, at.w, at.h),
    });
}

/// A linha escolhida no menu. `true` se `id` é uma mídia.
pub(crate) fn picked(rt: &mut Runtime, id: NodeId, value: &str) -> bool {
    if !with(|s| controlled(s, id)) {
        return false;
    }
    with(|s| s.media_ui.menu = None);
    let n = value.parse::<u32>().unwrap_or(0);
    if let Some(i) = n.checked_sub(CAPTION_ID) {
        crate::tracks::choose(rt, id, (i as usize).checked_sub(1));
    } else if let Some(&r) = n.checked_sub(RATE_ID).and_then(|i| RATES.get(i as usize)) {
        let el = crate::wrap::wrap(rt, id);
        dom::call_hook(rt, "mediaRate", &[el, Value::Number(r)]);
    }
    with(|s| stir(s, id));
    true
}
