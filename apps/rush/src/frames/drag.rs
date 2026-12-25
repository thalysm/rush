//! Arrastar e soltar: quem conduz é o navegador.
//!
//! A página de origem conta o que leva e se cala; daqui em diante o ponteiro
//! é nosso. Cada movimento desce pela árvore de quadros como os outros, mas
//! leva só os tipos do que está sendo levado, e o documento de baixo
//! responde se quer. Ao soltar, o conteúdo vai uma vez só, direto ao
//! documento que aceitou por último (nunca passa pelos que estão em volta).
//! Um arrasto de arquivos do sistema segue o mesmo caminho, sem origem.
//!
//! Nada do que a página diz vale fora da hora: o começo exige o botão que a
//! pessoa apertou naquele documento, e a resposta, a pergunta que ele
//! recebeu.

use std::time::{Duration, Instant};

use rush_gfx::Image;
use rush_ipc::frames::ROOT_FRAME;
use rush_ipc::{
    Button, DragDrop, DragImage, DragIn, DragKind, DragOut, DragOver, Effects, InputEvent, Mods,
    PickedFile, ToRenderer, Verdict,
};

use super::{Effect, Frames, Host};

/// Quanto se espera pela página depois de soltar.
pub const PATIENCE: Duration = Duration::from_secs(2);
/// O aviso de que começou pode chegar com o botão já solto há pouco.
const LATE: Duration = Duration::from_secs(1);

/// O botão esquerdo: em que documento desceu, e se já virou um arrasto.
struct Press {
    id: u32,
    up: Option<Instant>,
    used: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Moving,
    /// Soltou, e falta a resposta ao último movimento.
    Released(Instant),
    /// Quem aceitou está com os dados (ou à espera deles, lidos do disco).
    Dropping(Instant, Effects),
}

/// O que está sendo levado.
struct Load {
    /// `None`: veio de outro programa.
    source: Option<u32>,
    items: Vec<(String, String)>,
    kinds: Vec<DragKind>,
    allowed: Effects,
    /// E o ponto dela que fica no ponteiro.
    image: Option<(Image, (i32, i32))>,
    phase: Phase,
    step: u32,
    /// Documento que recebeu a última pergunta.
    asked: u32,
    /// Quem respondeu por último, e o quê.
    over: Option<(u32, Verdict)>,
    /// O ponteiro está na página.
    inside: bool,
}

/// O que fazer depois de um passo.
#[derive(Debug, PartialEq)]
enum Step {
    /// Para um documento, com o ponto na página de cima.
    Send(u32, DragIn),
    /// Desce pela árvore a partir da página de cima.
    Over(DragOver),
    Cursor(&'static str),
    /// Acabou, ou mudou o que se vê.
    Shown,
    /// O que veio de fora foi solto, e a resposta foi esta.
    Dropped(Verdict),
}

/// O arrasto de uma aba.
#[derive(Default)]
pub(super) struct Carry {
    at: (f32, f32),
    mods: Mods,
    press: Option<Press>,
    load: Option<Load>,
    /// Número da última entrada da aba.
    seq: u64,
    /// O que as entradas mudaram, para a janela buscar.
    news: Vec<Effect>,
}

fn cursor_of(v: Verdict) -> &'static str {
    match v {
        Verdict::Take(Effects::COPY) => "copy",
        Verdict::Take(Effects::LINK) => "alias",
        Verdict::Take(_) => "move",
        _ => "no-drop",
    }
}

/// Os modificadores depois desta tecla.
fn with_key(mut m: Mods, key: &str, down: bool) -> Mods {
    match key {
        "Control" => m.ctrl = down,
        "Shift" => m.shift = down,
        "Alt" => m.alt = down,
        _ => {}
    }
    m
}

impl Carry {
    /// Anota onde o ponteiro está, os modificadores e o botão.
    fn note(&mut self, e: &InputEvent) {
        if let Some(p) = super::point_of(e) {
            self.at = p;
        }
        match e {
            InputEvent::MouseDown { button, mods, .. } => {
                self.mods = *mods;
                if *button == Button::Left {
                    self.press = Some(Press {
                        id: ROOT_FRAME,
                        up: None,
                        used: false,
                    });
                }
            }
            InputEvent::MouseUp { button, mods, .. } => {
                self.mods = *mods;
                if let (Button::Left, Some(p)) = (button, &mut self.press) {
                    p.up = Some(Instant::now());
                }
            }
            InputEvent::KeyDown { key, mods, .. } => self.mods = with_key(*mods, key, true),
            InputEvent::KeyUp { key, mods, .. } => self.mods = with_key(*mods, key, false),
            _ => {}
        }
    }

    /// `None`: a entrada segue como sempre; `Some`: era do arrasto.
    fn input(&mut self, e: &InputEvent) -> Option<Vec<Step>> {
        self.note(e);
        let phase = self.load.as_ref()?.phase;
        let mut out = Vec::new();
        if let Phase::Released(t) | Phase::Dropping(t, _) = phase {
            // A página não respondeu: o arrasto não prende o mouse.
            let over = matches!(e, InputEvent::MouseDown { .. } | InputEvent::KeyDown { .. });
            if t.elapsed() > PATIENCE || over {
                self.cancel(&mut out);
                // A entrada também é da página.
                self.press = match e {
                    InputEvent::MouseDown {
                        button: Button::Left,
                        ..
                    } => self.press.take(),
                    _ => None,
                };
                if over {
                    out.push(Step::Shown);
                }
            }
            return Some(out);
        }
        match e {
            InputEvent::MouseMove { .. } => self.moved(&mut out),
            InputEvent::MouseUp {
                button: Button::Left,
                ..
            } => self.release(&mut out),
            InputEvent::MouseLeave => self.leave(&mut out),
            InputEvent::MouseDown { .. } => self.cancel(&mut out),
            InputEvent::KeyDown { key, .. } | InputEvent::Key { key, .. } if key == "Escape" => {
                self.cancel(&mut out);
            }
            InputEvent::KeyDown { .. } | InputEvent::KeyUp { .. } => {
                if self.load.as_ref().is_some_and(|l| l.inside) {
                    self.moved(&mut out);
                }
            }
            InputEvent::Wheel(_) | InputEvent::ScrollTo(_) | InputEvent::ScrollToX(_) => {
                return None;
            }
            // Durante o arrasto o teclado não é da página.
            _ => {}
        }
        Some(out)
    }

    /// Pergunta a quem está embaixo do ponteiro, e conta à origem.
    fn moved(&mut self, out: &mut Vec<Step>) {
        let ((x, y), mods) = (self.at, self.mods);
        let Some(l) = &mut self.load else { return };
        l.inside = true;
        l.step = l.step.wrapping_add(1);
        l.asked = ROOT_FRAME;
        if let Some(s) = l.source {
            out.push(Step::Send(s, DragIn::Moved { x, y, mods }));
        }
        out.push(Step::Over(DragOver {
            step: l.step,
            x,
            y,
            mods,
            kinds: l.kinds.clone(),
            allowed: l.allowed,
            source: l.source == Some(ROOT_FRAME),
        }));
        out.push(Step::Shown);
    }

    fn leave(&mut self, out: &mut Vec<Step>) {
        let Some(l) = &mut self.load else { return };
        // Uma resposta a caminho não vale mais.
        l.step = l.step.wrapping_add(1);
        l.inside = false;
        if let Some((id, _)) = l.over.take() {
            out.push(Step::Send(id, DragIn::Leave));
        }
        out.push(Step::Cursor("no-drop"));
        out.push(Step::Shown);
    }

    fn release(&mut self, out: &mut Vec<Step>) {
        if !self.load.as_ref().is_some_and(|l| l.inside) {
            return self.cancel(out);
        }
        self.moved(out);
        if let Some(l) = &mut self.load {
            l.phase = Phase::Released(Instant::now());
        }
    }

    fn cancel(&mut self, out: &mut Vec<Step>) {
        let Some(l) = self.load.take() else { return };
        if let Some((id, _)) = l.over {
            out.push(Step::Send(id, DragIn::Leave));
        }
        self.end(l.source, Effects::NONE, out);
    }

    fn end(&mut self, source: Option<u32>, effect: Effects, out: &mut Vec<Step>) {
        let ((x, y), mods) = (self.at, self.mods);
        if let Some(s) = source {
            out.push(Step::Send(s, DragIn::End { x, y, mods, effect }));
        }
        out.push(Step::Cursor("default"));
        out.push(Step::Shown);
    }

    /// Mensagem do documento `from`.
    fn on_out(&mut self, from: u32, m: DragOut) -> Vec<Step> {
        let mut out = Vec::new();
        match m {
            DragOut::Begin {
                items,
                allowed,
                image,
            } => self.begin(from, items, allowed, image, &mut out),
            DragOut::Verdict { step, verdict } => {
                let Some(l) = &mut self.load else { return out };
                if (l.step, l.asked) != (step, from) || matches!(l.phase, Phase::Dropping(..)) {
                    return out;
                }
                let verdict = match verdict {
                    Verdict::Take(e) if e.within(l.allowed) == Effects::NONE => Verdict::Refused,
                    v => v,
                };
                let before = l.over.replace((from, verdict));
                if let Some((old, _)) = before.filter(|(old, _)| *old != from) {
                    out.push(Step::Send(old, DragIn::Leave));
                }
                if before != l.over {
                    out.push(Step::Cursor(cursor_of(verdict)));
                    out.push(Step::Shown);
                }
                if matches!(l.phase, Phase::Released(_)) {
                    self.conclude(from, verdict, &mut out);
                }
            }
            DragOut::Dropped { effect } => {
                let Some(l) = &self.load else { return out };
                let Phase::Dropping(_, agreed) = l.phase else {
                    return out;
                };
                if l.over.map(|o| o.0) != Some(from) {
                    return out;
                }
                let source = l.source;
                self.load = None;
                let effect = if effect == Effects::NONE {
                    effect
                } else {
                    agreed
                };
                self.end(source, effect, &mut out);
            }
        }
        out
    }

    fn begin(
        &mut self,
        from: u32,
        items: Vec<(String, String)>,
        allowed: Effects,
        image: Option<DragImage>,
        out: &mut Vec<Step>,
    ) {
        let press = self
            .press
            .as_mut()
            .filter(|p| p.id == from && !p.used && p.up.map_or(true, |t| t.elapsed() < LATE));
        let Some(press) = press.filter(|_| self.load.is_none()) else {
            // Fora de hora: a página volta ao normal.
            let end = DragIn::End {
                x: self.at.0,
                y: self.at.1,
                mods: self.mods,
                effect: Effects::NONE,
            };
            out.push(Step::Send(from, end));
            return;
        };
        press.used = true;
        let released = press.up.is_some();
        self.load = Some(Load {
            kinds: items
                .iter()
                .map(|(mime, _)| DragKind {
                    file: false,
                    mime: mime.clone(),
                })
                .collect(),
            source: Some(from),
            items,
            allowed,
            image: image.map(|i| {
                let at = (i.dx, i.dy);
                let img = Image {
                    width: i.w,
                    height: i.h,
                    px: i.px,
                };
                (img, at)
            }),
            phase: Phase::Moving,
            step: 0,
            asked: ROOT_FRAME,
            over: None,
            inside: true,
        });
        if released {
            self.release(out);
        } else {
            self.moved(out);
        }
    }

    /// Outro programa trouxe algo para cima da janela.
    fn enter(&mut self, kinds: Vec<DragKind>, allowed: Effects) {
        self.press = None;
        self.load = Some(Load {
            source: None,
            items: Vec::new(),
            kinds,
            allowed,
            image: None,
            phase: Phase::Moving,
            step: 0,
            asked: ROOT_FRAME,
            over: None,
            inside: true,
        });
    }

    /// Soltou, e quem está embaixo já respondeu.
    fn conclude(&mut self, id: u32, v: Verdict, out: &mut Vec<Step>) {
        let Some(l) = &mut self.load else { return };
        let Verdict::Take(effect) = v else {
            let outside = l.source.is_none();
            self.cancel(out);
            if outside {
                out.push(Step::Dropped(v));
            }
            return;
        };
        l.phase = Phase::Dropping(Instant::now(), effect);
        if l.source.is_none() {
            out.push(Step::Dropped(v));
            return;
        }
        let items = std::mem::take(&mut l.items);
        self.give(id, effect, items, Vec::new(), out);
    }

    /// Entrega os dados.
    fn give(
        &mut self,
        id: u32,
        effect: Effects,
        items: Vec<(String, String)>,
        files: Vec<PickedFile>,
        out: &mut Vec<Step>,
    ) {
        let Some(l) = &self.load else { return };
        let drop = DragDrop {
            x: self.at.0,
            y: self.at.1,
            mods: self.mods,
            allowed: l.allowed,
            effect,
            source: l.source == Some(id),
            items,
            files,
        };
        out.push(Step::Send(id, DragIn::Drop(Box::new(drop))));
        out.push(Step::Shown);
    }

    /// O documento acabou.
    fn gone(&mut self, id: u32) {
        if self.press.as_ref().is_some_and(|p| p.id == id) {
            self.press = None;
        }
        let Some(l) = &mut self.load else { return };
        if l.over.is_some_and(|o| o.0 == id) {
            l.over = None;
        }
        if l.asked == id {
            l.asked = ROOT_FRAME;
        }
        // Sem a origem, o que ela levava ainda pode ser solto.
        if l.source == Some(id) {
            l.source = Some(GONE);
        }
    }
}

/// Origem que já não existe (nenhum quadro tem este número).
const GONE: u32 = u32::MAX;

impl Frames {
    /// Os dados de um arrasto só valem na página de cima e nos quadros vivos.
    pub(super) fn drag_gone(&mut self, id: u32) {
        self.carry.gone(id);
    }

    /// Uma entrada da aba, antes do caminho de sempre. `None`: era do
    /// arrasto, e `to_root` tem o que a página de cima recebe.
    pub(super) fn drag_input(
        &mut self,
        seq: u64,
        e: &InputEvent,
        to_root: &mut Vec<InputEvent>,
    ) -> bool {
        self.carry.seq = seq;
        let before = self.carry.load.is_some();
        let Some(steps) = self.carry.input(e) else {
            return false;
        };
        let mut news = Vec::new();
        self.run(steps, to_root, &mut news);
        self.carry.news.append(&mut news);
        // O botão que interrompeu um arrasto parado é um clique comum.
        let resumed = matches!(e, InputEvent::MouseDown { .. } | InputEvent::KeyDown { .. });
        !(resumed && before && self.carry.load.is_none() && self.carry.press_is_new())
    }

    /// Mensagem de arrasto do documento `from`.
    pub(super) fn on_drag(&mut self, root: &Host, from: u32, m: DragOut, out: &mut Vec<Effect>) {
        let begins = matches!(m, DragOut::Begin { .. });
        let steps = self.carry.on_out(from, m);
        if begins && self.carry.load.is_some() {
            self.capture = None;
        }
        self.run_with(root, steps, out);
    }

    /// Mensagem de arrasto da página de cima.
    pub fn on_root_drag(&mut self, root: &Host, m: DragOut) -> Vec<Effect> {
        let mut out = Vec::new();
        self.on_drag(root, ROOT_FRAME, m, &mut out);
        out
    }

    /// O que as últimas entradas mudaram no arrasto.
    pub fn drag_effects(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.carry.news)
    }

    /// As teclas apertadas, de quem não as recebe pelo teclado.
    pub fn drag_mods(&mut self, m: Mods) {
        self.carry.mods = m;
    }

    /// Outro programa trouxe algo para cima da página. Os movimentos seguem
    /// por [`Frames::route`], e soltar é um `MouseUp`.
    pub fn drag_enter(&mut self, kinds: Vec<DragKind>, allowed: Effects) {
        self.capture = None;
        self.carry.enter(kinds, allowed);
    }

    /// O conteúdo do que foi solto, lido depois que a página aceitou.
    pub fn drag_give(
        &mut self,
        root: &Host,
        items: Vec<(String, String)>,
        files: Vec<PickedFile>,
    ) -> Vec<Effect> {
        let (mut out, mut steps) = (Vec::new(), Vec::new());
        let Some((l, id)) = self
            .carry
            .load
            .as_ref()
            .and_then(|l| Some((l, l.over.as_ref()?.0)))
        else {
            return out;
        };
        if let (Phase::Dropping(_, effect), None) = (l.phase, l.source) {
            // A leitura pode ter demorado: a espera da página começa agora.
            if let Some(l) = &mut self.carry.load {
                l.phase = Phase::Dropping(Instant::now(), effect);
            }
            self.carry.give(id, effect, items, files, &mut steps);
        }
        self.run_with(root, steps, &mut out);
        out
    }

    /// Desiste do arrasto.
    pub fn drag_cancel(&mut self, root: &Host) -> Vec<Effect> {
        let (mut out, mut steps) = (Vec::new(), Vec::new());
        self.carry.cancel(&mut steps);
        self.run_with(root, steps, &mut out);
        out
    }

    /// Há um arrasto, solto ou não: o ponteiro que as páginas pedem não vale.
    pub fn carrying(&self) -> bool {
        self.carry.load.is_some()
    }

    /// Um arrasto que a pessoa ainda não soltou.
    pub fn dragging(&self) -> bool {
        self.load_moving().is_some()
    }

    /// O arrasto veio de outro programa.
    pub fn drag_foreign(&self) -> bool {
        self.carry.load.as_ref().is_some_and(|l| l.source.is_none())
    }

    fn load_moving(&self) -> Option<&Load> {
        self.carry
            .load
            .as_ref()
            .filter(|l| l.phase == Phase::Moving)
    }

    /// O que está sendo levado, para soltar numa parte do navegador.
    pub fn drag_items(&self) -> &[(String, String)] {
        self.load_moving().map_or(&[], |l| &l.items)
    }

    /// Resposta de quem está embaixo do ponteiro.
    pub fn drag_verdict(&self) -> Option<Verdict> {
        self.load_moving()?.over.map(|o| o.1)
    }

    /// A imagem que acompanha o ponteiro, o ponto dela que fica nele, e onde
    /// ele está, em px CSS da página.
    #[allow(clippy::type_complexity)]
    pub fn drag_image(&self) -> Option<(&Image, (i32, i32), (f32, f32))> {
        let l = self.load_moving().filter(|l| l.inside)?;
        let (img, at) = l.image.as_ref()?;
        Some((img, *at, self.carry.at))
    }

    fn run_with(&mut self, root: &Host, steps: Vec<Step>, out: &mut Vec<Effect>) {
        let mut to_root = Vec::new();
        self.run(steps, &mut to_root, out);
        let seq = self.carry.seq;
        for event in to_root {
            root.send(&ToRenderer::Input { seq, event });
        }
    }

    fn run(&mut self, steps: Vec<Step>, to_root: &mut Vec<InputEvent>, out: &mut Vec<Effect>) {
        for s in steps {
            match s {
                Step::Send(id, mut m) => {
                    if let DragIn::Moved { x, y, .. } | DragIn::End { x, y, .. } = &mut m {
                        if id != ROOT_FRAME {
                            (*x, *y) = self.css_from_root(id, *x, *y).unwrap_or((0.0, 0.0));
                        }
                    }
                    if let DragIn::Drop(d) = &mut m {
                        if id != ROOT_FRAME {
                            (d.x, d.y) = self.css_from_root(id, d.x, d.y).unwrap_or((0.0, 0.0));
                        }
                    }
                    let e = InputEvent::Drag(m);
                    if id == ROOT_FRAME {
                        to_root.push(e);
                    } else {
                        self.input(id, e);
                    }
                }
                Step::Over(o) => {
                    let e = InputEvent::Drag(DragIn::Over(o));
                    if !self.nodes.is_empty() {
                        self.wait_target(self.carry.seq, &e);
                    }
                    to_root.push(e);
                }
                Step::Cursor(c) => {
                    out.push(Effect::Pointer(c));
                }
                Step::Shown => out.push(Effect::Drag),
                Step::Dropped(v) => out.push(Effect::Dropped(v)),
            }
        }
    }

    /// O documento `to` está embaixo do ponteiro: a pergunta desce até ele.
    pub(super) fn drag_down(&mut self, to: u32, o: &mut DragOver) -> bool {
        let Some(l) = self.carry.load.as_mut().filter(|l| l.step == o.step) else {
            return false;
        };
        l.asked = to;
        o.source = l.source == Some(to);
        true
    }

    /// O botão esquerdo desceu no documento `id`.
    pub(super) fn drag_press(&mut self, id: u32) {
        if let Some(p) = &mut self.carry.press {
            p.id = id;
        }
    }
}

impl Carry {
    fn press_is_new(&self) -> bool {
        self.press
            .as_ref()
            .map_or(true, |p| p.up.is_none() && !p.used)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const M: Mods = Mods {
        ctrl: false,
        shift: false,
        alt: false,
        meta: false,
    };

    fn down(b: Button) -> InputEvent {
        InputEvent::MouseDown {
            x: 5.0,
            y: 5.0,
            button: b,
            mods: M,
        }
    }

    fn up() -> InputEvent {
        InputEvent::MouseUp {
            x: 50.0,
            y: 50.0,
            button: Button::Left,
            mods: M,
        }
    }

    fn mv(x: f32) -> InputEvent {
        InputEvent::MouseMove { x, y: 9.0 }
    }

    fn key(k: &str) -> InputEvent {
        InputEvent::KeyDown {
            key: k.into(),
            code: String::new(),
            text: String::new(),
            mods: M,
            repeat: false,
        }
    }

    fn begin() -> DragOut {
        DragOut::Begin {
            items: vec![("text/plain".into(), "segredo".into())],
            allowed: Effects::UNSET,
            image: None,
        }
    }

    fn take(step: u32) -> DragOut {
        DragOut::Verdict {
            step,
            verdict: Verdict::Take(Effects::MOVE),
        }
    }

    /// Com o arrasto começado na página de cima.
    fn started() -> Carry {
        let mut c = Carry::default();
        assert!(c.input(&down(Button::Left)).is_none());
        assert!(c.input(&mv(9.0)).is_none());
        let s = c.on_out(ROOT_FRAME, begin());
        assert!(c.load.is_some(), "{s:?}");
        c
    }

    fn asks(s: &[Step]) -> Option<&DragOver> {
        s.iter().find_map(|s| match s {
            Step::Over(o) => Some(o),
            _ => None,
        })
    }

    fn sent(s: &[Step], id: u32) -> Vec<&DragIn> {
        s.iter()
            .filter_map(|s| match s {
                Step::Send(to, m) if *to == id => Some(m),
                _ => None,
            })
            .collect()
    }

    fn ended(s: &[Step], id: u32) -> Option<Effects> {
        sent(s, id).iter().find_map(|m| match m {
            DragIn::End { effect, .. } => Some(*effect),
            _ => None,
        })
    }

    #[test]
    fn a_drag_needs_the_button_the_person_pressed_there() {
        // Sem botão, com o de outro documento, duas vezes no mesmo aperto.
        let mut c = Carry::default();
        let s = c.on_out(ROOT_FRAME, begin());
        assert!(c.load.is_none());
        assert_eq!(ended(&s, ROOT_FRAME), Some(Effects::NONE));
        c.input(&down(Button::Left));
        c.on_out(7, begin());
        assert!(c.load.is_none());
        c.input(&down(Button::Right));
        let mut c = started();
        c.input(&key("Escape"));
        assert!(c.load.is_none());
        c.on_out(ROOT_FRAME, begin());
        assert!(c.load.is_none());
    }

    #[test]
    fn only_kinds_travel_before_the_drop() {
        let mut c = started();
        let s = c.input(&mv(20.0)).unwrap();
        let o = asks(&s).unwrap();
        assert_eq!(o.kinds.len(), 1);
        assert!(!format!("{s:?}").contains("segredo"));
        let step = o.step;
        // O quadro 3 recebeu a pergunta e aceitou.
        c.load.as_mut().unwrap().asked = 3;
        let s = c.on_out(3, take(step));
        assert!(s.contains(&Step::Cursor("move")));
        let s = c.input(&up()).unwrap();
        assert!(!format!("{s:?}").contains("segredo"));
        let step = asks(&s).unwrap().step;
        c.load.as_mut().unwrap().asked = 3;
        // A resposta a uma pergunta velha, ou de quem não a recebeu, não vale.
        assert!(c.on_out(3, take(step - 1)).is_empty());
        assert!(c.on_out(4, take(step)).is_empty());
        assert!(c.on_out(ROOT_FRAME, take(step)).is_empty());
        let s = c.on_out(3, take(step));
        assert_eq!(sent(&s, ROOT_FRAME).len(), 0);
        match sent(&s, 3)[..] {
            [DragIn::Drop(d)] => {
                assert_eq!(d.items[0].1, "segredo");
                assert_eq!((d.effect, d.source), (Effects::MOVE, false));
            }
            ref o => panic!("{o:?}"),
        }
        // Só quem recebeu diz que terminou.
        let done = DragOut::Dropped {
            effect: Effects::MOVE,
        };
        assert!(c.on_out(4, done.clone()).is_empty());
        let s = c.on_out(3, done);
        assert_eq!(ended(&s, ROOT_FRAME), Some(Effects::MOVE));
        assert!(c.load.is_none());
    }

    #[test]
    fn moving_between_documents_leaves_the_old_one() {
        let mut c = started();
        let step = c.load.as_ref().unwrap().step;
        c.on_out(ROOT_FRAME, take(step));
        let step = asks(&c.input(&mv(30.0)).unwrap()).unwrap().step;
        c.load.as_mut().unwrap().asked = 2;
        let s = c.on_out(2, take(step));
        assert_eq!(sent(&s, ROOT_FRAME), [&DragIn::Leave]);
        // Fora da janela, sai de cima de todos; soltar lá não faz nada.
        let s = c.input(&InputEvent::MouseLeave).unwrap();
        assert_eq!(sent(&s, 2), [&DragIn::Leave]);
        let s = c.input(&up()).unwrap();
        assert_eq!(ended(&s, ROOT_FRAME), Some(Effects::NONE));
    }

    #[test]
    fn nobody_wanting_it_ends_the_drag() {
        for verdict in [Verdict::Unwanted, Verdict::Refused] {
            let mut c = started();
            let step = asks(&c.input(&up()).unwrap()).unwrap().step;
            let s = c.on_out(ROOT_FRAME, DragOut::Verdict { step, verdict });
            assert!(!format!("{s:?}").contains("segredo"));
            assert_eq!(ended(&s, ROOT_FRAME), Some(Effects::NONE));
        }
        // Um efeito que a origem não permite é uma recusa.
        let mut c = started();
        c.load.as_mut().unwrap().allowed = Effects::COPY;
        let step = asks(&c.input(&up()).unwrap()).unwrap().step;
        let s = c.on_out(ROOT_FRAME, take(step));
        assert_eq!(ended(&s, ROOT_FRAME), Some(Effects::NONE));
    }

    #[test]
    fn a_quick_release_still_drops() {
        let mut c = Carry::default();
        c.input(&down(Button::Left));
        c.input(&mv(40.0));
        assert!(c.input(&up()).is_none());
        let s = c.on_out(ROOT_FRAME, begin());
        let step = asks(&s).unwrap().step;
        let s = c.on_out(ROOT_FRAME, take(step));
        assert!(matches!(sent(&s, ROOT_FRAME)[..], [DragIn::Drop(_)]));
    }

    #[test]
    fn a_silent_page_does_not_hold_the_mouse() {
        let mut c = started();
        c.input(&up());
        // Um clique novo vale na hora.
        let s = c.input(&down(Button::Left)).unwrap();
        assert_eq!(ended(&s, ROOT_FRAME), Some(Effects::NONE));
        assert!(c.load.is_none() && c.press_is_new());
        // Sem clique, o prazo solta.
        let mut c = started();
        c.input(&up());
        let old = Instant::now().checked_sub(PATIENCE * 2);
        if let Some(t) = old {
            c.load.as_mut().unwrap().phase = Phase::Released(t);
            c.input(&mv(1.0));
            assert!(c.load.is_none());
        }
    }

    #[test]
    fn files_from_outside_wait_for_the_answer() {
        let mut c = Carry::default();
        let kinds = vec![DragKind {
            file: true,
            mime: "image/png".into(),
        }];
        c.enter(kinds.clone(), Effects::ALL);
        let s = c.input(&mv(3.0)).unwrap();
        assert_eq!(asks(&s).unwrap().kinds, kinds);
        let step = asks(&c.input(&up()).unwrap()).unwrap().step;
        let s = c.on_out(ROOT_FRAME, take(step));
        assert_eq!(s.last(), Some(&Step::Dropped(Verdict::Take(Effects::MOVE))));
        assert!(sent(&s, ROOT_FRAME).is_empty());
        // Quem não quer deixa o navegador abrir.
        c.enter(kinds, Effects::ALL);
        let step = asks(&c.input(&up()).unwrap()).unwrap().step;
        let s = c.on_out(
            ROOT_FRAME,
            DragOut::Verdict {
                step,
                verdict: Verdict::Unwanted,
            },
        );
        assert_eq!(s.last(), Some(&Step::Dropped(Verdict::Unwanted)));
    }

    #[test]
    fn a_dead_source_does_not_get_messages() {
        let mut c = started();
        c.gone(ROOT_FRAME);
        let s = c.input(&key("Escape")).unwrap();
        assert!(sent(&s, ROOT_FRAME).is_empty());
    }
}
