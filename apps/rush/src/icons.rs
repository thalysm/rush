//! Ícones vetoriais animados da interface (HUD).
//!
//! Todos os ícones são desenhados numa grade de 24×24 com caminhos
//! (`rush_paint::Path`: retas, quadráticas, cúbicas e arcos), traço de
//! espessura constante (≈1,5–1,8 px lógicos, conforme o tamanho), junções e
//! terminações redondas e antisserrilhado analítico. A grade é escalada para
//! o tamanho pedido já em px do dispositivo, então o ícone fica nítido em 1×,
//! 1,25×, 1,5× e 2× (a origem cai em px inteiro).
//!
//! # Como usar
//!
//! ```ignore
//! // Um animador por botão (guarda hover, pressão, ativo, progresso...).
//! let mut star = IconAnimator::new(Icon::Star);
//! star.set_hover(mouse_em_cima, now);      // no movimento do mouse
//! star.press(now); star.release(now);      // botão do mouse
//! star.set_active(favoritado);             // estado persistente
//! star.burst(now);                         // efeito pontual ("pop")
//! star.tick(now);                          // a cada quadro, antes de pintar
//! icons::draw_button(p, Icon::Star, botao, 18.0, cor, &star.state(now), now);
//! // Laço de eventos: só pede quadro enquanto algo se move.
//! if let Some(t) = star.next_frame(now) { /* WaitUntil(t) */ }
//! ```
//!
//! - [`draw`] desenha só o glifo, centrado em `rect` (a grade 24×24 ocupa o
//!   menor lado). [`draw_button`] desenha a pílula de hover e o glifo com o
//!   "afundar" ao pressionar (escala 0,92 que volta com mola).
//! - [`IconState`] é uma fotografia dos valores animados; dá para montar uma
//!   à mão (`IconState::IDLE`, `IconState { hover: 1.0, ..IconState::IDLE }`)
//!   para desenhos estáticos.
//! - [`IconAnimator`] guarda as molas por botão. Custo zero parado:
//!   [`IconAnimator::next_frame`] devolve `None` quando nada se move.
//! - Movimento reduzido: [`set_reduced_motion`] (global) ou o campo
//!   `reduced_motion` do animador. As molas pulam direto para o alvo e os
//!   efeitos decorativos (partículas, balanço, ondas, giros) não acontecem;
//!   o anel de carregamento continua girando, porque é informação.
//!
//! Efeitos por ícone: recarregar gira no clique e vira "parar" por morph
//! durante o carregamento (com um anel girando); voltar/avançar deslizam no
//! hover; a estrela faz "pop" com partículas ao favoritar; a engrenagem gira
//! no hover; o sino balança; o download faz a seta cair e mostra um anel de
//! progresso; mais e fechar giram 90° no hover; o alto-falante anima as ondas
//! enquanto toca; a barra lateral desliza o painel; o spinner gira.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use rush_gfx::{Affine, Color, Rect};
use rush_paint::{Canvas, Path};

use crate::ui::{lerp_color, Painter};

/// Dourado da estrela de favorito.
pub const GOLD: Color = Color::hex(0xf5c451);
/// Contorno da estrela no tema claro (contraste sobre fundo claro).
const GOLD_ON_LIGHT: Color = Color::hex(0xb7800a);

/// Escala do glifo totalmente pressionado.
pub const PRESS_SCALE: f32 = 0.92;

static REDUCED_MOTION: AtomicBool = AtomicBool::new(false);

/// Liga ou desliga o movimento reduzido em todos os animadores (os que não
/// passam pela `Hud`, que tem o próprio campo).
pub fn set_reduced_motion(on: bool) {
    REDUCED_MOTION.store(on, Ordering::Relaxed);
}

pub fn reduced_motion() -> bool {
    REDUCED_MOTION.load(Ordering::Relaxed)
}

/// Os ícones da interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    Back,
    Forward,
    /// Recarregar; com `busy` vira "parar" por morph.
    Reload,
    Stop,
    Home,
    /// Estrela; `active` preenche.
    Star,
    Lock,
    LockOpen,
    Warning,
    /// Escudo (rastreadores); `active` desenha o visto.
    Shield,
    /// Chave (senhas).
    Key,
    /// Pessoa (endereços e contatos).
    Person,
    /// Download; `progress` mostra o anel, `burst` faz a seta cair.
    Download,
    Settings,
    Plus,
    Close,
    /// Barra lateral; `active` = barra aberta.
    Sidebar,
    /// Três pontos.
    Menu,
    Search,
    Folder,
    History,
    Extensions,
    /// Alto-falante; `active` = mudo, `playing` anima as ondas.
    Speaker,
    /// Alfinete; `active` = fixado.
    Pin,
    Workspaces,
    ZoomIn,
    ZoomOut,
    FindInPage,
    Microphone,
    Camera,
    /// Captura de tela: cantos de enquadramento e uma lente.
    Screenshot,
    Location,
    /// Sino; `active` = há notificações (ponto).
    Bell,
    /// Tela cheia; `active` faz o morph para "sair da tela cheia".
    Fullscreen,
    ExitFullscreen,
    /// Copiar; `active` desenha o visto ("copiado").
    Copy,
    Link,
    Share,
    NewWindow,
    Reader,
    Print,
    Check,
    Globe,
    ChevronUp,
    ChevronDown,
    ChevronLeft,
    ChevronRight,
    /// Minimizar a janela.
    Minimize,
    /// Maximizar; `active` = maximizada (mostra "restaurar").
    Maximize,
    /// Anel de carregamento (gira sempre que desenhado).
    Spinner,
}

impl Icon {
    /// Todos os ícones (para a folha de conferência e testes).
    pub const ALL: [Icon; 50] = [
        Icon::Back,
        Icon::Forward,
        Icon::Reload,
        Icon::Stop,
        Icon::Home,
        Icon::Star,
        Icon::Lock,
        Icon::LockOpen,
        Icon::Warning,
        Icon::Shield,
        Icon::Key,
        Icon::Person,
        Icon::Download,
        Icon::Settings,
        Icon::Plus,
        Icon::Close,
        Icon::Sidebar,
        Icon::Menu,
        Icon::Search,
        Icon::Folder,
        Icon::History,
        Icon::Extensions,
        Icon::Speaker,
        Icon::Pin,
        Icon::Workspaces,
        Icon::ZoomIn,
        Icon::ZoomOut,
        Icon::FindInPage,
        Icon::Microphone,
        Icon::Camera,
        Icon::Screenshot,
        Icon::Location,
        Icon::Bell,
        Icon::Fullscreen,
        Icon::ExitFullscreen,
        Icon::Copy,
        Icon::Link,
        Icon::Share,
        Icon::NewWindow,
        Icon::Reader,
        Icon::Print,
        Icon::Check,
        Icon::Globe,
        Icon::ChevronUp,
        Icon::ChevronDown,
        Icon::ChevronLeft,
        Icon::ChevronRight,
        Icon::Minimize,
        Icon::Maximize,
        Icon::Spinner,
    ];

    /// Quanto dura o efeito pontual ([`IconAnimator::burst`]), em segundos.
    pub fn burst_secs(self) -> f32 {
        match self {
            Icon::Star => 0.75,
            Icon::Bell => 1.3,
            Icon::Download | Icon::Print | Icon::Pin | Icon::Copy => 0.7,
            Icon::Back | Icon::Forward => 0.35,
            Icon::Check => 0.35,
            _ => 0.0,
        }
    }

    /// Quanto dura o efeito que começa quando o mouse entra, em segundos.
    pub fn hover_secs(self) -> f32 {
        match self {
            Icon::Bell => 1.1,
            Icon::Menu => 0.5,
            Icon::Location => 0.45,
            Icon::Warning => 0.6,
            Icon::Globe => 0.7,
            _ => 0.0,
        }
    }

    /// Animação contínua enquanto `playing`: (intervalo entre quadros).
    fn loop_interval(self) -> Option<Duration> {
        match self {
            // Ondas do alto-falante: movimento lento, 30 quadros/s bastam.
            Icon::Speaker => Some(Duration::from_millis(33)),
            Icon::Spinner => Some(Duration::ZERO),
            _ => None,
        }
    }
}

// ------------------------------------------------------------------ molas e curvas

/// Mola amortecida (massa 1). `step` integra com Euler semi-implícito em
/// passos de no máximo 4 ms (estável para as rigidezes usadas aqui).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spring {
    pub value: f32,
    pub velocity: f32,
    pub target: f32,
    pub stiffness: f32,
    pub damping: f32,
}

impl Spring {
    /// Mola parada em `v`, com rigidez `k` e fração de amortecimento `zeta`
    /// (1 = crítico, < 1 oscila).
    pub fn new(v: f32, k: f32, zeta: f32) -> Spring {
        Spring {
            value: v,
            velocity: 0.0,
            target: v,
            stiffness: k,
            damping: 2.0 * zeta * k.sqrt(),
        }
    }

    /// Resposta rápida e sem quique (hover, cores).
    pub fn snappy(v: f32) -> Spring {
        Spring::new(v, 420.0, 0.95)
    }

    /// Com um pouco de quique (pop, pressionar).
    #[allow(dead_code)]
    pub fn bouncy(v: f32) -> Spring {
        Spring::new(v, 520.0, 0.45)
    }

    /// Lenta e macia (painéis, destaque deslizando).
    #[allow(dead_code)]
    pub fn gentle(v: f32) -> Spring {
        Spring::new(v, 230.0, 0.92)
    }

    pub fn set_params(&mut self, k: f32, zeta: f32) {
        self.stiffness = k;
        self.damping = 2.0 * zeta * k.sqrt();
    }

    pub fn set(&mut self, target: f32) {
        self.target = target;
    }

    /// Pula para `v` (sem animar).
    pub fn snap(&mut self, v: f32) {
        self.value = v;
        self.target = v;
        self.velocity = 0.0;
    }

    pub fn is_settled(&self) -> bool {
        self.value == self.target && self.velocity == 0.0
    }

    /// Avança `dt` segundos. Devolve `true` se ainda está em movimento.
    pub fn step(&mut self, dt: f32) -> bool {
        if self.is_settled() {
            return false;
        }
        let mut left = dt.clamp(0.0, 0.1);
        while left > 0.0 {
            let h = left.min(0.004);
            let a = -self.stiffness * (self.value - self.target) - self.damping * self.velocity;
            self.velocity += a * h;
            self.value += self.velocity * h;
            left -= h;
        }
        let span = 1.0f32.max(self.target.abs());
        if (self.value - self.target).abs() < 1e-3 * span && self.velocity.abs() < 1e-2 * span {
            self.value = self.target;
            self.velocity = 0.0;
            return false;
        }
        true
    }
}

/// Curvas de easing (entrada e saída em 0..1).
pub mod ease {
    pub fn clamp01(t: f32) -> f32 {
        t.clamp(0.0, 1.0)
    }

    pub fn out_cubic(t: f32) -> f32 {
        let u = 1.0 - clamp01(t);
        1.0 - u * u * u
    }

    pub fn in_out_cubic(t: f32) -> f32 {
        let t = clamp01(t);
        if t < 0.5 {
            4.0 * t * t * t
        } else {
            let u = -2.0 * t + 2.0;
            1.0 - u * u * u / 2.0
        }
    }

    /// Passa um pouco do fim e volta (`cubic-bezier(.34, 1.56, .64, 1)`).
    pub fn out_back(t: f32) -> f32 {
        let t = clamp01(t);
        let c1 = 1.70158;
        let c3 = c1 + 1.0;
        let u = t - 1.0;
        1.0 + c3 * u * u * u + c1 * u * u
    }

    /// Oscilação amortecida que começa em 0, sobe e assenta em 0:
    /// `e^(-decay·t)·sin(2π·t/period)` (`t` em segundos).
    pub fn wobble(t: f32, period: f32, decay: f32) -> f32 {
        if t < 0.0 {
            return 0.0;
        }
        (-decay * t).exp() * (std::f32::consts::TAU * t / period).sin()
    }

    /// Meia onda de seno em 0..1 (sobe e desce uma vez).
    pub fn hump(t: f32) -> f32 {
        if (0.0..=1.0).contains(&t) {
            (std::f32::consts::PI * t).sin()
        } else {
            0.0
        }
    }
}

/// Segundos desde o início do processo (relógio das animações contínuas).
pub fn clock(now: Instant) -> f32 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    let e = *EPOCH.get_or_init(Instant::now);
    now.saturating_duration_since(e).as_secs_f32()
}

// ------------------------------------------------------------------ estado

/// Valores animados de um ícone num instante.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IconState {
    /// Mouse em cima (0..1).
    pub hover: f32,
    /// Pressionado (0..1; passa um pouco de 0 ao soltar, com mola).
    pub press: f32,
    /// Estado ativo animado (0..1): favoritado, mudo, barra aberta...
    pub active: f32,
    /// Alvo do estado ativo (para saber se o efeito é de ligar ou desligar).
    pub on: bool,
    /// Ocupado (0..1): recarregar → parar.
    pub busy: f32,
    /// Progresso (0..1) de um download, se houver.
    pub progress: Option<f32>,
    /// Giro extra em voltas (efeito de clique do recarregar).
    pub spin: f32,
    /// Segundos desde que o mouse entrou (efeitos de entrada).
    pub hover_age: Option<f32>,
    /// Segundos desde o último efeito pontual.
    pub burst_age: Option<f32>,
    /// Animação contínua ligada (ondas do alto-falante).
    pub playing: bool,
    pub reduced_motion: bool,
}

impl IconState {
    pub const IDLE: IconState = IconState {
        hover: 0.0,
        press: 0.0,
        active: 0.0,
        on: false,
        busy: 0.0,
        progress: None,
        spin: 0.0,
        hover_age: None,
        burst_age: None,
        playing: false,
        reduced_motion: false,
    };

    /// Estado parado com o ativo ligado ou não (desenhos estáticos).
    #[allow(dead_code)]
    pub fn with_active(on: bool) -> IconState {
        IconState {
            active: if on { 1.0 } else { 0.0 },
            on,
            ..IconState::IDLE
        }
    }
}

impl Default for IconState {
    fn default() -> Self {
        IconState::IDLE
    }
}

/// Estado animado de um botão de ícone.
#[derive(Clone, Debug)]
pub struct IconAnimator {
    pub icon: Icon,
    hover: Spring,
    press: Spring,
    active: Spring,
    busy: Spring,
    spin: Spring,
    progress: Option<Spring>,
    hovered: bool,
    on: bool,
    hover_at: Option<Instant>,
    burst_at: Option<Instant>,
    release_at: Option<Instant>,
    /// Animação contínua (ondas do alto-falante, spinner).
    pub playing: bool,
    /// Movimento reduzido só para este botão (o global também vale).
    pub reduced_motion: bool,
    last: Option<Instant>,
}

impl IconAnimator {
    pub fn new(icon: Icon) -> IconAnimator {
        IconAnimator {
            icon,
            hover: Spring::snappy(0.0),
            press: Spring::new(0.0, 900.0, 1.0),
            active: Spring::snappy(0.0),
            busy: Spring::new(0.0, 260.0, 1.0),
            spin: Spring::new(0.0, 110.0, 0.9),
            progress: None,
            hovered: false,
            on: false,
            hover_at: None,
            burst_at: None,
            release_at: None,
            playing: false,
            reduced_motion: false,
            last: None,
        }
    }

    fn reduced(&self) -> bool {
        self.reduced_motion || reduced_motion()
    }

    #[allow(dead_code)]
    pub fn is_hovered(&self) -> bool {
        self.hovered
    }

    #[allow(dead_code)]
    pub fn is_on(&self) -> bool {
        self.on
    }

    pub fn set_hover(&mut self, on: bool, now: Instant) {
        if on != self.hovered {
            self.hovered = on;
            self.hover.set(if on { 1.0 } else { 0.0 });
            self.hover_at = on.then_some(now);
            self.wake(now);
        }
    }

    /// Botão do mouse desceu sobre o botão.
    pub fn press(&mut self, now: Instant) {
        self.press.set_params(900.0, 1.0);
        self.press.set(1.0);
        self.release_at = None;
        self.wake(now);
    }

    /// Botão do mouse subiu: volta com quique.
    pub fn release(&mut self, now: Instant) {
        if self.press.target != 0.0 {
            self.press.set_params(520.0, 0.4);
            self.press.set(0.0);
            self.wake(now);
        }
    }

    /// Aperto curto (ação por teclado): afunda e solta sozinho.
    pub fn tap(&mut self, now: Instant) {
        self.press(now);
        self.release_at = Some(now + Duration::from_millis(90));
    }

    pub fn set_active(&mut self, on: bool) {
        if on != self.on {
            self.on = on;
            self.active.set(if on { 1.0 } else { 0.0 });
        }
    }

    /// Muda o estado ativo sem animar (troca de aba, primeiro quadro).
    pub fn snap_active(&mut self, on: bool) {
        self.on = on;
        self.active.snap(if on { 1.0 } else { 0.0 });
    }

    pub fn set_busy(&mut self, on: bool) {
        self.busy.set(if on { 1.0 } else { 0.0 });
    }

    /// Progresso de um download (anel em volta do ícone); `None` some.
    #[allow(dead_code)]
    pub fn set_progress(&mut self, p: Option<f32>) {
        match (p, self.progress.as_mut()) {
            (None, _) => self.progress = None,
            (Some(v), Some(s)) => s.set(v.clamp(0.0, 1.0)),
            (Some(v), None) => {
                let mut s = Spring::snappy(0.0);
                s.set(v.clamp(0.0, 1.0));
                self.progress = Some(s);
            }
        }
    }

    pub fn set_playing(&mut self, on: bool) {
        self.playing = on;
    }

    /// Uma volta inteira (clique no recarregar).
    pub fn spin(&mut self, now: Instant) {
        if !self.reduced() {
            self.spin.set(self.spin.target + 1.0);
            self.wake(now);
        }
    }

    /// Efeito pontual do ícone (pop da estrela, balanço do sino...).
    pub fn burst(&mut self, now: Instant) {
        if !self.reduced() && self.icon.burst_secs() > 0.0 {
            self.burst_at = Some(now);
            self.wake(now);
        }
    }

    /// Recomeça a contagem de tempo sem saltar (evita um `dt` enorme no
    /// primeiro quadro depois de um longo tempo parado).
    fn wake(&mut self, now: Instant) {
        if self.next_frame_inner(now, false).is_none() {
            self.last = Some(now);
        }
    }

    fn springs_mut(&mut self) -> impl Iterator<Item = &mut Spring> {
        [
            &mut self.hover,
            &mut self.press,
            &mut self.active,
            &mut self.busy,
            &mut self.spin,
        ]
        .into_iter()
        .chain(self.progress.as_mut())
    }

    /// Avança as molas até `now`. Devolve `true` se algo mudou.
    pub fn tick(&mut self, now: Instant) -> bool {
        let dt = self
            .last
            .map_or(0.0, |l| now.saturating_duration_since(l).as_secs_f32())
            .min(0.05);
        self.last = Some(now);
        if self.release_at.is_some_and(|t| now >= t) {
            self.release_at = None;
            self.release(now);
        }
        let reduced = self.reduced();
        let mut moving = false;
        for s in self.springs_mut() {
            if reduced {
                if !s.is_settled() {
                    s.snap(s.target);
                    moving = true;
                }
            } else {
                moving |= s.step(dt);
            }
        }
        if let Some(at) = self.burst_at {
            if now.saturating_duration_since(at).as_secs_f32() > self.icon.burst_secs() {
                self.burst_at = None;
                moving = true;
            }
        }
        moving || self.next_frame_inner(now, true).is_some()
    }

    /// Quando o próximo quadro é necessário (`None`: parado, custo zero).
    pub fn next_frame(&self, now: Instant) -> Option<Instant> {
        self.next_frame_inner(now, true)
    }

    #[allow(dead_code)]
    pub fn needs_frame(&self, now: Instant) -> bool {
        self.next_frame(now).is_some()
    }

    fn next_frame_inner(&self, now: Instant, loops: bool) -> Option<Instant> {
        let springs = [
            &self.hover,
            &self.press,
            &self.active,
            &self.busy,
            &self.spin,
        ];
        if springs.iter().any(|s| !s.is_settled())
            || self.progress.is_some_and(|s| !s.is_settled())
            || self.release_at.is_some()
        {
            return Some(now);
        }
        let reduced = self.reduced();
        if !reduced {
            if self.burst_at.is_some_and(|t| {
                now.saturating_duration_since(t).as_secs_f32() <= self.icon.burst_secs()
            }) {
                return Some(now);
            }
            if self.hovered
                && self.hover_at.is_some_and(|t| {
                    now.saturating_duration_since(t).as_secs_f32() <= self.icon.hover_secs()
                })
            {
                return Some(now);
            }
        }
        if !loops {
            return None;
        }
        // Anel de carregamento: informação, continua com movimento reduzido.
        if self.busy.target > 0.0 || self.busy.value > 0.0 {
            return Some(now);
        }
        if self.playing {
            if let Some(iv) = self.icon.loop_interval() {
                if self.icon == Icon::Spinner || !reduced {
                    return Some(now + iv);
                }
            }
        }
        None
    }

    /// Fotografia dos valores animados para desenhar.
    pub fn state(&self, now: Instant) -> IconState {
        let reduced = self.reduced();
        let age = |t: Option<Instant>| t.map(|t| now.saturating_duration_since(t).as_secs_f32());
        IconState {
            hover: self.hover.value,
            press: self.press.value,
            active: self.active.value,
            on: self.on,
            busy: self.busy.value.clamp(0.0, 1.0),
            progress: self.progress.map(|s| s.value.clamp(0.0, 1.0)),
            spin: self.spin.value - self.spin.target,
            hover_age: if self.hovered && !reduced {
                age(self.hover_at)
            } else {
                None
            },
            burst_age: if reduced { None } else { age(self.burst_at) },
            playing: self.playing,
            reduced_motion: reduced,
        }
    }
}

// ------------------------------------------------------------------ desenho

/// Espessura do traço (px lógicos) para um glifo de `size` px.
pub fn stroke_px(size: f32) -> f32 {
    (1.5 + (size - 16.0) * 0.05).clamp(1.4, 1.7)
}

/// Rotação de `deg` graus em torno de `(cx, cy)` (grade do ícone).
fn rot(deg: f32, cx: f32, cy: f32) -> Affine {
    Affine::translate(cx, cy)
        .then(&Affine::rotate(deg))
        .then(&Affine::translate(-cx, -cy))
}

fn scale_at(k: f32, cx: f32, cy: f32) -> Affine {
    Affine::translate(cx, cy)
        .then(&Affine::scale(k, k))
        .then(&Affine::translate(-cx, -cy))
}

fn tr(dx: f32, dy: f32) -> Affine {
    Affine::translate(dx, dy)
}

/// Pincel: caminhos na grade 24×24 → px do dispositivo.
struct Pen<'a, 'b> {
    c: &'a mut Canvas<'b>,
    m: Affine,
    /// Traço em px do dispositivo.
    w: f32,
    /// Traço em unidades da grade.
    wu: f32,
    color: Color,
    /// Segundo tom: o preenchimento suave dos corpos fechados. Parado é a
    /// própria tinta bem clara; com o mouse em cima puxa para o destaque.
    tone: Color,
}

impl Pen<'_, '_> {
    fn stroke(&mut self, path: &Path) {
        self.c.stroke_path(path, &self.m, self.w, self.color);
    }

    fn stroke_c(&mut self, path: &Path, c: Color) {
        self.c.stroke_path(path, &self.m, self.w, c);
    }

    fn stroke_w(&mut self, path: &Path, k: f32, c: Color) {
        self.c.stroke_path(path, &self.m, self.w * k, c);
    }

    /// Corpo fechado em dois tons: miolo suave e contorno.
    fn body(&mut self, path: &Path) {
        self.fill(path, self.tone);
        self.stroke(path);
    }

    fn fill(&mut self, path: &Path, c: Color) {
        self.c.fill_path(path, &self.m, c);
    }

    /// Desenha com uma transformação local a mais (na grade).
    fn with(&mut self, local: Affine, f: impl FnOnce(&mut Self)) {
        let saved = self.m;
        self.m = saved.then(&local);
        f(self);
        self.m = saved;
    }

    /// Volta de 3/4 com a seta no alto: horária (recarregar, seta à
    /// direita) ou espelhada (histórico). `k` é a fração desenhada.
    fn stroke_arrow_loop(&mut self, mirror: bool, k: f32, c: Color) {
        let flip = if mirror {
            tr(24.0, 0.0).then(&Affine::scale(-1.0, 1.0))
        } else {
            Affine::IDENTITY
        };
        self.with(flip, |pen| {
            // Termina na dobra da seta, um pouco para dentro do círculo.
            let mut p = Path::new();
            p.arc(12.0, 12.0, 8.2, 270.0 * (1.0 - k), 270.0);
            p.cubic_to(14.5, 3.8, 16.6, 4.8, 18.2, 6.5)
                .line_to(20.0, 8.4);
            pen.stroke_c(&p, c);
            pen.stroke_c(&poly(&[(20.0, 3.8), (20.0, 8.4), (15.4, 8.4)], false), c);
        });
    }

    fn dot(&mut self, x: f32, y: f32, r: f32, c: Color) {
        let mut p = Path::new();
        p.circle(x, y, r);
        self.fill(&p, c);
    }
}

fn line(a: (f32, f32), b: (f32, f32)) -> Path {
    let mut p = Path::new();
    p.move_to(a.0, a.1).line_to(b.0, b.1);
    p
}

fn poly(pts: &[(f32, f32)], closed: bool) -> Path {
    let mut p = Path::new();
    p.polyline(pts, closed);
    p
}

/// Polígono com cantos arredondados por quadráticas (raio `r`).
fn round_poly(pts: &[(f32, f32)], r: f32) -> Path {
    let n = pts.len();
    let mut p = Path::new();
    if n < 3 {
        return poly(pts, true);
    }
    let towards = |v: (f32, f32), q: (f32, f32), d: f32| {
        let (dx, dy) = (q.0 - v.0, q.1 - v.1);
        let len = (dx * dx + dy * dy).sqrt().max(1e-6);
        let k = d.min(len / 2.0) / len;
        (v.0 + dx * k, v.1 + dy * k)
    };
    for i in 0..n {
        let prev = pts[(i + n - 1) % n];
        let v = pts[i];
        let next = pts[(i + 1) % n];
        let a = towards(v, prev, r);
        let b = towards(v, next, r);
        if i == 0 {
            p.move_to(a.0, a.1);
        } else {
            p.line_to(a.0, a.1);
        }
        p.quad_to(v.0, v.1, b.0, b.1);
    }
    p.close();
    p
}

/// Elipse por quatro cúbicas.
fn ellipse(cx: f32, cy: f32, rx: f32, ry: f32) -> Path {
    const K: f32 = 0.552_284_8;
    let (kx, ky) = (rx * K, ry * K);
    let mut p = Path::new();
    p.move_to(cx + rx, cy);
    p.cubic_to(cx + rx, cy + ky, cx + kx, cy + ry, cx, cy + ry);
    p.cubic_to(cx - kx, cy + ry, cx - rx, cy + ky, cx - rx, cy);
    p.cubic_to(cx - rx, cy - ky, cx - kx, cy - ry, cx, cy - ry);
    p.cubic_to(cx + kx, cy - ry, cx + rx, cy - ky, cx + rx, cy);
    p.close();
    p
}

fn arc(cx: f32, cy: f32, r: f32, a0: f32, a1: f32) -> Path {
    let mut p = Path::new();
    p.arc(cx, cy, r, a0, a1);
    p
}

/// Primeira fração `t` (0..1) do comprimento de uma polilinha ("desenhar").
fn trim(pts: &[(f32, f32)], t: f32) -> Vec<(f32, f32)> {
    let t = t.clamp(0.0, 1.0);
    let lens: Vec<f32> = pts
        .windows(2)
        .map(|w| ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt())
        .collect();
    let total: f32 = lens.iter().sum();
    let mut left = total * t;
    let mut out = vec![pts[0]];
    for (i, &l) in lens.iter().enumerate() {
        if left >= l {
            out.push(pts[i + 1]);
            left -= l;
        } else {
            if left > 0.0 {
                let k = left / l;
                let (a, b) = (pts[i], pts[i + 1]);
                out.push((a.0 + (b.0 - a.0) * k, a.1 + (b.1 - a.1) * k));
            }
            break;
        }
    }
    out
}

fn polar(cx: f32, cy: f32, r: f32, deg: f32) -> (f32, f32) {
    let (s, c) = deg.to_radians().sin_cos();
    (cx + r * c, cy + r * s)
}

/// Pílula de fundo do botão: aparece com o hover e afunda junto ao apertar.
/// A cor é a tinta do tema (branco no escuro, preto no claro).
pub fn draw_hover_bg(p: &mut Painter, r: Rect, radius: f32, st: &IconState) {
    let k = (st.hover * 22.0 + st.press.max(0.0) * 16.0).min(40.0);
    if k < 0.5 {
        return;
    }
    let sc = 1.0 - (1.0 - PRESS_SCALE) * 0.5 * st.press;
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let rr = Rect::new(cx - r.w * sc / 2.0, cy - r.h * sc / 2.0, r.w * sc, r.h * sc);
    let tint = crate::theme::current().tint;
    // No claro o preto pesa mais que o branco no escuro: um pouco menos.
    let k = if tint.r < 128 { k * 0.7 } else { k };
    p.rrect(
        rr,
        radius * sc,
        Color::rgba(tint.r, tint.g, tint.b, k.round() as u8),
    );
}

/// Botão completo: pílula de hover em `button` e o glifo (`glyph` px)
/// centrado nele.
pub fn draw_button(
    p: &mut Painter,
    icon: Icon,
    button: Rect,
    glyph: f32,
    color: Color,
    st: &IconState,
    now: Instant,
) {
    draw_hover_bg(p, button, 8.0, st);
    let (cx, cy) = (button.x + button.w / 2.0, button.y + button.h / 2.0);
    draw(
        p,
        icon,
        Rect::new(cx - glyph / 2.0, cy - glyph / 2.0, glyph, glyph),
        color,
        st,
        now,
    );
}

/// Desenha o glifo de `icon` centrado em `rect` (a grade 24×24 ocupa o
/// menor lado), na cor `color`, com o estado animado `st`.
pub fn draw(p: &mut Painter, icon: Icon, rect: Rect, color: Color, st: &IconState, now: Instant) {
    let s = p.s;
    draw_on(p.c, s, icon, rect, color, st, now);
}

/// Como [`draw`], direto num `Canvas` com escala `s` (px do dispositivo por
/// px lógico).
pub fn draw_on(
    c: &mut Canvas,
    s: f32,
    icon: Icon,
    rect: Rect,
    color: Color,
    st: &IconState,
    now: Instant,
) {
    let size = rect.w.min(rect.h);
    if size <= 0.0 || color.a == 0 {
        return;
    }
    let size_dev = (size * s).round().max(1.0);
    let w = stroke_px(size) * s;
    // Alinhamento à grade de px: as linhas que passam pelo centro do ícone
    // (a maioria: hastes, cruzes, eixos) caem no meio de um px quando o
    // traço tem largura ímpar (ou menos de 2 px), e na borda quando par.
    let want = if w < 2.0 || (w.round() as i32) % 2 == 1 {
        0.5
    } else {
        0.0
    };
    let adj = want - (size_dev / 2.0).fract();
    let ox = (rect.x * s + (rect.w * s - size_dev) / 2.0).round() + adj;
    let oy = (rect.y * s + (rect.h * s - size_dev) / 2.0).round() + adj;
    let unit = size_dev / 24.0;
    let base = Affine::new(unit, 0.0, 0.0, unit, ox, oy);
    // Afundar ao pressionar; ao soltar a mola passa um pouco (cresce).
    let k = 1.0 - (1.0 - PRESS_SCALE) * st.press;
    let mut pen = Pen {
        c,
        m: base.then(&scale_at(k, 12.0, 12.0)),
        w,
        wu: w / unit,
        color,
        tone: {
            let accent = crate::theme::current().accent.with_alpha(color.a);
            lerp_color(color, accent, 0.8 * st.hover).fade(0.14 + 0.16 * st.hover)
        },
    };
    paint_icon(&mut pen, icon, st, clock(now));
}

fn paint_icon(pen: &mut Pen, icon: Icon, st: &IconState, t: f32) {
    let col = pen.color;
    let accent = crate::theme::current().accent.with_alpha(col.a);
    let burst = st.burst_age;
    let hover_age = st.hover_age;
    match icon {
        Icon::Back | Icon::Forward => {
            let nudge = burst.map_or(0.0, |a| ease::hump(a / 0.35)) * 2.6;
            let dx = -1.6 * st.hover - nudge;
            let flip = if icon == Icon::Forward {
                tr(24.0, 0.0).then(&Affine::scale(-1.0, 1.0))
            } else {
                Affine::IDENTITY
            };
            pen.with(flip.then(&tr(dx, 0.0)), |pen| {
                pen.stroke(&line((19.6, 12.0), (5.0, 12.0)));
                pen.stroke(&round_poly_open(
                    &[(11.2, 5.4), (4.6, 12.0), (11.2, 18.6)],
                    0.9,
                ));
            });
        }
        Icon::Reload => paint_reload(pen, st, t, accent),
        Icon::Stop => {
            paint_x(pen, 4.6, 0.0);
            if st.busy > 0.0 {
                paint_busy_ring(pen, st.busy, t, accent);
            }
        }
        Icon::Home => {
            // Casa numa peça só, de cantos macios; a porta sobe no hover.
            let mut house = Path::new();
            house
                .move_to(3.8, 11.6)
                .quad_to(3.8, 10.4, 4.7, 9.6)
                .line_to(10.6, 4.4)
                .quad_to(12.0, 3.2, 13.4, 4.4)
                .line_to(19.3, 9.6)
                .quad_to(20.2, 10.4, 20.2, 11.6)
                .line_to(20.2, 17.6)
                .quad_to(20.2, 20.4, 17.4, 20.4)
                .line_to(6.6, 20.4)
                .quad_to(3.8, 20.4, 3.8, 17.6)
                .close();
            pen.body(&house);
            let y = 15.4 - 1.4 * st.hover;
            let mut door = Path::new();
            door.move_to(9.6, 20.4)
                .line_to(9.6, y)
                .quad_to(9.6, y - 1.8, 11.4, y - 1.8)
                .line_to(12.6, y - 1.8)
                .quad_to(14.4, y - 1.8, 14.4, y)
                .line_to(14.4, 20.4);
            pen.stroke(&door);
        }
        Icon::Star => paint_star(pen, st, accent),
        Icon::Lock | Icon::LockOpen => {
            let open = icon == Icon::LockOpen;
            let lift = -0.9 * st.hover + if open { -1.6 } else { 0.0 };
            pen.with(tr(0.0, lift), |pen| {
                let mut sh = Path::new();
                sh.move_to(8.0, 10.6).line_to(8.0, 7.8);
                sh.arc(12.0, 7.8, 4.0, 180.0, 360.0);
                sh.line_to(16.0, if open { 8.6 } else { 10.6 });
                pen.stroke(&sh);
            });
            let mut body = Path::new();
            body.round_rect(Rect::new(4.6, 10.4, 14.8, 10.2), 3.4);
            pen.body(&body);
            pen.stroke(&line((12.0, 14.5), (12.0, 16.6)));
        }
        Icon::Warning => {
            let wob = hover_age.map_or(0.0, |a| ease::wobble(a, 0.2, 7.0)) * 7.0;
            pen.with(rot(wob, 12.0, 19.0), |pen| {
                pen.body(&round_poly(&[(12.0, 3.2), (21.6, 19.8), (2.4, 19.8)], 2.8));
                pen.stroke(&line((12.0, 9.6), (12.0, 13.4)));
                pen.dot(12.0, 16.3, pen.wu * 0.62, col);
            });
        }
        Icon::Shield => {
            let k = 1.0 + 0.05 * st.hover;
            pen.with(scale_at(k, 12.0, 12.0), |pen| {
                let mut sh = Path::new();
                sh.move_to(12.0, 3.2)
                    .cubic_to(14.4, 4.6, 16.9, 5.3, 19.4, 5.5)
                    .line_to(19.4, 11.2)
                    .cubic_to(19.4, 15.8, 16.4, 19.1, 12.0, 20.8)
                    .cubic_to(7.6, 19.1, 4.6, 15.8, 4.6, 11.2)
                    .line_to(4.6, 5.5)
                    .cubic_to(7.1, 5.3, 9.6, 4.6, 12.0, 3.2)
                    .close();
                pen.body(&sh);
                if st.active > 0.01 {
                    let pts = trim(&[(8.7, 12.2), (11.0, 14.5), (15.4, 10.1)], st.active);
                    pen.stroke(&poly(&pts, false));
                }
            });
        }
        Icon::Key => {
            // Gira um pouco, como quem abre.
            pen.with(rot(-10.0 * st.hover, 8.2, 15.8), |pen| {
                let mut bow = Path::new();
                bow.circle(8.2, 15.8, 4.6);
                pen.body(&bow);
                pen.stroke(&line((11.5, 12.5), (20.0, 4.0)));
                pen.stroke(&poly(&[(16.2, 7.8), (18.9, 10.5)], false));
            });
        }
        Icon::Person => {
            let mut head = Path::new();
            head.circle(12.0, 8.2 - 0.5 * st.hover, 3.9);
            pen.body(&head);
            let mut body = Path::new();
            body.move_to(4.6, 20.0)
                .cubic_to(4.8, 16.2, 7.8, 14.6, 12.0, 14.6)
                .cubic_to(16.2, 14.6, 19.2, 16.2, 19.4, 20.0)
                .close();
            pen.body(&body);
        }
        Icon::Download => paint_download(pen, st, accent),
        Icon::Settings => {
            let ang = 60.0 * st.hover + st.spin * 360.0;
            pen.with(rot(ang, 12.0, 12.0), |pen| {
                // Oito dentes arredondados numa curva só, sem quinas.
                let pts: Vec<(f32, f32)> = (0..128)
                    .map(|i| {
                        let deg = i as f32 * (360.0 / 128.0) - 90.0;
                        let wave = ((deg + 90.0) * 8.0).to_radians().cos();
                        let tooth = (wave * 3.2 - 0.5).tanh();
                        polar(12.0, 12.0, 8.3 + 1.35 * tooth, deg)
                    })
                    .collect();
                pen.body(&poly(&pts, true));
                let mut hub = Path::new();
                hub.circle(12.0, 12.0, 3.0);
                pen.stroke(&hub);
            });
        }
        Icon::Plus => {
            let ang = 90.0 * st.hover + st.spin * 360.0;
            pen.with(rot(ang, 12.0, 12.0), |pen| {
                pen.stroke(&line((12.0, 5.0), (12.0, 19.0)));
                pen.stroke(&line((5.0, 12.0), (19.0, 12.0)));
            });
        }
        Icon::Close => paint_x(pen, 5.5, 90.0 * st.hover),
        Icon::Sidebar => {
            let mut frame = Path::new();
            frame.round_rect(Rect::new(3.0, 4.4, 18.0, 15.2), 3.8);
            pen.stroke(&frame);
            let nudge = if st.on { -1.0 } else { 1.0 } * st.hover;
            let x = 6.6 + 3.0 * st.active + nudge;
            let inset = pen.wu / 2.0 + 0.5;
            let panel_w = x - 3.0 - inset - 0.3;
            if panel_w > 0.2 {
                let mut panel = Path::new();
                panel.round_rect(
                    Rect::new(3.0 + inset, 4.4 + inset, panel_w, 15.2 - 2.0 * inset),
                    2.2,
                );
                pen.fill(&panel, accent.fade(0.32 + 0.3 * st.hover + 0.2 * st.active));
            }
            pen.stroke(&line((x, 4.4), (x, 19.6)));
        }
        Icon::Menu => {
            for i in 0..3 {
                let hop = hover_age.map_or(0.0, |a| ease::hump((a - i as f32 * 0.07) / 0.26));
                let x = 5.5 + i as f32 * 6.5;
                pen.dot(x, 12.0 - 2.4 * hop, pen.wu * 0.86, col);
            }
        }
        Icon::Search | Icon::ZoomIn | Icon::ZoomOut => {
            let (cx, cy) = (10.6, 10.6);
            let tilt = if icon == Icon::Search {
                -12.0 * st.hover
            } else {
                0.0
            };
            let k = if icon == Icon::Search {
                1.0
            } else {
                1.0 + 0.06 * st.hover
            };
            pen.with(rot(tilt, cx, cy).then(&scale_at(k, cx, cy)), |pen| {
                let mut lens = Path::new();
                lens.circle(cx, cy, 7.0);
                pen.body(&lens);
                pen.stroke(&line((15.7, 15.7), (20.4, 20.4)));
                if icon != Icon::Search {
                    pen.stroke(&line((7.8, cy), (13.4, cy)));
                    if icon == Icon::ZoomIn {
                        pen.stroke(&line((cx, 7.8), (cx, 13.4)));
                    }
                }
            });
        }
        Icon::Folder => {
            pen.with(tr(0.0, -0.6 * st.hover), |pen| {
                let mut f = Path::new();
                f.move_to(3.5, 8.0)
                    .quad_to(3.5, 5.5, 6.0, 5.5)
                    .line_to(9.0, 5.5)
                    .quad_to(9.9, 5.5, 10.5, 6.1)
                    .line_to(11.9, 7.5)
                    .line_to(18.0, 7.5)
                    .quad_to(20.5, 7.5, 20.5, 10.0)
                    .line_to(20.5, 16.5)
                    .quad_to(20.5, 19.0, 18.0, 19.0)
                    .line_to(6.0, 19.0)
                    .quad_to(3.5, 19.0, 3.5, 16.5)
                    .close();
                pen.body(&f);
                pen.stroke(&line((3.5, 10.6), (20.5, 10.6)));
            });
        }
        Icon::History => {
            // Seta no sentido anti-horário (voltar no tempo).
            let mut face = Path::new();
            face.circle(12.0, 12.0, 8.2);
            pen.fill(&face, pen.tone);
            pen.stroke_arrow_loop(true, 1.0, col);
            let ang = -60.0 * st.hover;
            pen.with(rot(ang, 12.0, 12.0), |pen| {
                pen.stroke(&poly(&[(12.0, 7.8), (12.0, 12.2), (15.0, 13.9)], false));
            });
        }
        Icon::Extensions => {
            // Peça de quebra-cabeça: encaixes em cima e à direita, e o
            // soquete à esquerda (sem ele a peça parece uma caneca).
            pen.with(
                rot(-6.0 * st.hover, 12.0, 12.0).then(&tr(-0.5, 0.5)),
                |pen| {
                    let mut x = Path::new();
                    x.move_to(4.0, 9.5)
                        .quad_to(4.0, 7.0, 6.5, 7.0)
                        .line_to(8.5, 7.0);
                    x.arc(10.5, 5.5, 2.5, 143.13, 396.87);
                    x.line_to(14.5, 7.0)
                        .quad_to(17.0, 7.0, 17.0, 9.5)
                        .line_to(17.0, 11.8);
                    x.arc(18.5, 13.8, 2.5, -126.87, 126.87);
                    x.line_to(17.0, 17.5)
                        .quad_to(17.0, 20.0, 14.5, 20.0)
                        .line_to(6.5, 20.0)
                        .quad_to(4.0, 20.0, 4.0, 17.5)
                        .line_to(4.0, 15.8);
                    x.arc(5.5, 13.8, 2.5, 126.87, -126.87);
                    x.close();
                    pen.body(&x);
                },
            );
        }
        Icon::Speaker => paint_speaker(pen, st, t),
        Icon::Pin => {
            let drop = burst.map_or(0.0, |a| -4.0 * (-7.0 * a).exp() * (a * 9.0).cos());
            let tilt = 14.0 * st.hover;
            pen.with(tr(0.0, drop).then(&rot(tilt, 12.0, 20.6)), |pen| {
                let mut body = Path::new();
                body.move_to(9.8, 4.0)
                    .line_to(9.8, 9.2)
                    .line_to(7.2, 12.6)
                    .quad_to(6.7, 13.6, 7.9, 13.6)
                    .line_to(16.1, 13.6)
                    .quad_to(17.3, 13.6, 16.8, 12.6)
                    .line_to(14.2, 9.2)
                    .line_to(14.2, 4.0);
                if st.active > 0.01 {
                    let mut f = body.clone();
                    f.close();
                    pen.fill(&f, col.fade(0.85 * st.active));
                }
                pen.stroke(&body);
                pen.stroke(&line((8.6, 4.0), (15.4, 4.0)));
                pen.stroke(&line((12.0, 13.6), (12.0, 20.6)));
            });
        }
        Icon::Workspaces => {
            let d = 0.8 * st.hover;
            let sq = |x: f32, y: f32| {
                let mut p = Path::new();
                p.round_rect(Rect::new(x, y, 6.8, 6.8), 1.9);
                p
            };
            let tl = sq(3.6 - d, 3.6 - d);
            if st.active > 0.01 {
                pen.fill(&tl, col.fade(st.active));
            }
            pen.body(&tl);
            let mut c = Path::new();
            c.circle(17.0 + d, 7.0 - d, 3.4);
            pen.body(&c);
            pen.body(&sq(3.6 - d, 13.6 + d));
            pen.body(&sq(13.6 + d, 13.6 + d));
        }
        Icon::FindInPage => {
            let mut page = Path::new();
            page.move_to(10.4, 20.5)
                .line_to(7.0, 20.5)
                .quad_to(5.0, 20.5, 5.0, 18.5)
                .line_to(5.0, 5.5)
                .quad_to(5.0, 3.5, 7.0, 3.5)
                .line_to(13.4, 3.5)
                .line_to(18.6, 8.7)
                .line_to(18.6, 10.4);
            pen.stroke(&page);
            let mut fold = Path::new();
            fold.move_to(13.4, 3.5)
                .line_to(13.4, 7.3)
                .quad_to(13.4, 8.7, 14.8, 8.7)
                .line_to(18.6, 8.7);
            pen.stroke(&fold);
            let d = -0.9 * st.hover;
            pen.with(tr(d, d), |pen| {
                let mut lens = Path::new();
                lens.circle(15.2, 15.2, 3.3);
                pen.stroke(&lens);
                pen.stroke(&line((17.7, 17.7), (20.4, 20.4)));
            });
        }
        Icon::Microphone => {
            let mut cap = Path::new();
            cap.round_rect(Rect::new(9.0, 3.0, 6.0, 11.2), 3.0);
            if st.active > 0.01 {
                pen.fill(&cap, accent.fade(st.active));
            }
            pen.body(&cap);
            let lift = -0.6 * st.hover;
            pen.with(tr(0.0, lift), |pen| {
                pen.stroke(&arc(12.0, 11.0, 6.6, 0.0, 180.0));
            });
            pen.stroke(&line((12.0, 17.6), (12.0, 21.0)));
            pen.stroke(&line((8.8, 21.0), (15.2, 21.0)));
        }
        Icon::Camera => {
            let mut body = Path::new();
            body.round_rect(Rect::new(3.0, 6.5, 12.6, 11.0), 2.6);
            if st.active > 0.01 {
                pen.fill(&body, accent.fade(0.5 * st.active));
            }
            pen.body(&body);
            pen.with(tr(0.8 * st.hover, 0.0), |pen| {
                let mut lens = Path::new();
                lens.move_to(15.6, 10.3)
                    .line_to(19.5, 8.0)
                    .quad_to(20.9, 7.3, 20.9, 8.8)
                    .line_to(20.9, 15.2)
                    .quad_to(20.9, 16.7, 19.5, 16.0)
                    .line_to(15.6, 13.7);
                pen.stroke(&lens);
            });
        }
        Icon::Screenshot => {
            // Os cantos fecham um pouco e a lente cresce com o mouse.
            let pull = 0.9 * st.hover;
            for (sx, sy) in [(-1.0f32, -1.0f32), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                let f =
                    |x: f32, y: f32| (12.0 + sx * (12.0 - x - pull), 12.0 + sy * (12.0 - y - pull));
                pen.stroke(&round_poly_open(
                    &[f(3.8, 8.4), f(3.8, 3.8), f(8.4, 3.8)],
                    2.2,
                ));
            }
            let mut lens = Path::new();
            lens.circle(12.0, 12.0, 3.1 + 0.6 * st.hover);
            pen.body(&lens);
            if st.active > 0.01 {
                pen.fill(&lens, accent.fade(0.5 * st.active));
            }
        }
        Icon::Location => {
            let hop = hover_age.map_or(0.0, |a| ease::hump(a / 0.32));
            pen.with(tr(0.0, -2.2 * hop), |pen| {
                let mut pin = Path::new();
                pin.move_to(12.0, 21.0)
                    .cubic_to(9.2, 18.2, 5.5, 14.6, 5.5, 10.2);
                pin.arc(12.0, 10.2, 6.5, 180.0, 360.0);
                pin.cubic_to(18.5, 14.6, 14.8, 18.2, 12.0, 21.0).close();
                pen.body(&pin);
                let mut dot = Path::new();
                dot.circle(12.0, 10.2, 2.4);
                pen.stroke(&dot);
            });
        }
        Icon::Bell => {
            let a = hover_age
                .into_iter()
                .chain(burst)
                .fold(None::<f32>, |m, v| Some(m.map_or(v, |m| m.min(v))));
            let swing = a.map_or(0.0, |a| ease::wobble(a, 0.42, 3.6)) * 16.0;
            pen.with(rot(swing, 12.0, 3.4), |pen| {
                let mut b = Path::new();
                b.move_to(4.8, 17.4)
                    .quad_to(6.6, 16.0, 6.6, 13.2)
                    .line_to(6.6, 10.6);
                b.arc(12.0, 10.6, 5.4, 180.0, 360.0);
                b.line_to(17.4, 13.2)
                    .quad_to(17.4, 16.0, 19.2, 17.4)
                    .close();
                pen.body(&b);
                pen.stroke(&line((12.0, 3.4), (12.0, 5.2)));
                pen.with(rot(-swing * 0.8, 12.0, 17.4), |pen| {
                    pen.stroke(&arc(12.0, 18.4, 2.3, 30.0, 150.0));
                });
            });
            if st.active > 0.01 {
                let r = 2.9 * ease::out_back(st.active);
                pen.dot(17.8, 5.8, r, accent);
            }
        }
        Icon::Fullscreen | Icon::ExitFullscreen => {
            let m = if icon == Icon::Fullscreen {
                st.active
            } else {
                1.0 - st.active
            };
            // Expandir: cantos para fora; sair: cantos para dentro.
            let push = (1.0 - 2.0 * m) * 0.9 * st.hover;
            for (sx, sy) in [(-1.0f32, -1.0f32), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                let f =
                    |x: f32, y: f32| (12.0 + sx * (12.0 - x + push), 12.0 + sy * (12.0 - y + push));
                // Canto de cima à esquerda, espelhado para os outros.
                let a = f(4.0, 9.0);
                let b = f(9.0, 4.0);
                let v0 = f(4.0, 4.0);
                let v1 = f(9.0, 9.0);
                let v = (v0.0 + (v1.0 - v0.0) * m, v0.1 + (v1.1 - v0.1) * m);
                pen.stroke(&round_poly_open(&[a, v, b], 1.6));
            }
        }
        Icon::Copy => {
            let pop = burst.map_or(0.0, |a| ease::wobble(a, 0.5, 6.0));
            let mut back = Path::new();
            back.move_to(15.5, 8.5)
                .line_to(15.5, 6.0)
                .quad_to(15.5, 3.5, 13.0, 3.5)
                .line_to(6.0, 3.5)
                .quad_to(3.5, 3.5, 3.5, 6.0)
                .line_to(3.5, 13.0)
                .quad_to(3.5, 15.5, 6.0, 15.5)
                .line_to(8.5, 15.5);
            pen.with(tr(-0.7 * st.hover, -0.7 * st.hover), |pen| {
                pen.stroke(&back)
            });
            pen.with(tr(-2.2 * pop, -2.2 * pop), |pen| {
                let mut front = Path::new();
                front.round_rect(Rect::new(8.5, 8.5, 12.0, 12.0), 3.2);
                pen.body(&front);
                if st.active > 0.01 {
                    let pts = trim(&[(11.5, 14.6), (13.7, 16.8), (17.5, 12.7)], st.active);
                    pen.stroke(&poly(&pts, false));
                }
            });
        }
        Icon::Link => {
            let gap = 3.1 + 0.9 * st.hover;
            pen.with(rot(-45.0, 12.0, 12.0), |pen| {
                for cx in [12.0 - gap, 12.0 + gap] {
                    let (l, r) = (3.0, 2.9);
                    let mut s = Path::new();
                    s.move_to(cx - l, 12.0 - r).line_to(cx + l, 12.0 - r);
                    s.arc(cx + l, 12.0, r, -90.0, 90.0);
                    s.line_to(cx - l, 12.0 + r);
                    s.arc(cx - l, 12.0, r, 90.0, 270.0);
                    s.close();
                    pen.stroke(&s);
                }
            });
        }
        Icon::Share => {
            let d = 0.8 * st.hover;
            let a = (17.6 + d, 5.6 - d);
            let b = (6.4 - d * 0.5, 12.0);
            let c2 = (17.6 + d, 18.4 + d);
            let r = 2.7;
            let edge = |p: (f32, f32), q: (f32, f32)| {
                let (dx, dy) = (q.0 - p.0, q.1 - p.1);
                let len = (dx * dx + dy * dy).sqrt();
                (
                    (p.0 + dx / len * (r + 0.4), p.1 + dy / len * (r + 0.4)),
                    (q.0 - dx / len * (r + 0.4), q.1 - dy / len * (r + 0.4)),
                )
            };
            for (p, q) in [edge(b, a), edge(b, c2)] {
                pen.stroke(&line(p, q));
            }
            for n in [a, b, c2] {
                let mut circ = Path::new();
                circ.circle(n.0, n.1, r);
                pen.body(&circ);
            }
        }
        Icon::NewWindow => {
            let mut win = Path::new();
            win.round_rect(Rect::new(3.5, 8.0, 13.0, 12.5), 3.0);
            pen.body(&win);
            pen.stroke(&line((3.5, 11.6), (16.5, 11.6)));
            pen.with(rot(90.0 * st.hover, 18.6, 5.4), |pen| {
                pen.stroke(&line((18.6, 2.8), (18.6, 8.0)));
                pen.stroke(&line((16.0, 5.4), (21.2, 5.4)));
            });
        }
        Icon::Reader => {
            let lift = -1.2 * st.hover;
            let mut left = Path::new();
            left.move_to(12.0, 7.2)
                .cubic_to(10.0, 5.6, 7.2, 5.0, 3.5, 5.4)
                .line_to(3.5, 18.4)
                .cubic_to(7.2, 18.0, 10.0, 18.6, 12.0, 20.2);
            let mut right = Path::new();
            right
                .move_to(12.0, 7.2)
                .cubic_to(14.0, 5.6 + lift, 16.8, 5.0 + lift, 20.5, 5.4 + lift)
                .line_to(20.5, 18.4 + lift * 0.4)
                .cubic_to(16.8, 18.0 + lift * 0.4, 14.0, 18.6, 12.0, 20.2);
            if st.active > 0.01 {
                let mut f = left.clone();
                f.close();
                let mut g = right.clone();
                g.close();
                pen.fill(&f, col.fade(0.16 * st.active));
                pen.fill(&g, col.fade(0.16 * st.active));
            }
            pen.stroke(&left);
            pen.stroke(&right);
            pen.stroke(&line((12.0, 7.2), (12.0, 20.2)));
        }
        Icon::Print => {
            let mut top = Path::new();
            top.move_to(7.0, 8.5)
                .line_to(7.0, 5.0)
                .quad_to(7.0, 3.5, 8.5, 3.5)
                .line_to(15.5, 3.5)
                .quad_to(17.0, 3.5, 17.0, 5.0)
                .line_to(17.0, 8.5);
            pen.stroke(&top);
            let mut body = Path::new();
            body.move_to(7.0, 17.0)
                .line_to(5.5, 17.0)
                .quad_to(3.5, 17.0, 3.5, 15.0)
                .line_to(3.5, 10.5)
                .quad_to(3.5, 8.5, 5.5, 8.5)
                .line_to(18.5, 8.5)
                .quad_to(20.5, 8.5, 20.5, 10.5)
                .line_to(20.5, 15.0)
                .quad_to(20.5, 17.0, 18.5, 17.0)
                .line_to(17.0, 17.0);
            pen.stroke(&body);
            let out = burst.map_or(0.0, |a| 1.0 - ease::out_cubic(a / 0.6)) * -4.0;
            pen.with(tr(0.0, out + 0.8 * st.hover), |pen| {
                let mut paper = Path::new();
                paper.round_rect(Rect::new(7.0, 13.4, 10.0, 7.1), 1.4);
                pen.body(&paper);
            });
        }
        Icon::Check => {
            let k = burst.map_or(1.0, |a| ease::out_cubic(a / 0.3));
            let pts = trim(&[(5.0, 12.6), (9.6, 17.2), (19.0, 7.6)], k);
            pen.stroke(&poly(&pts, false));
        }
        Icon::Globe => {
            let spin = hover_age.map_or(0.0, |a| ease::in_out_cubic(a / 0.7));
            let rx = 3.8 * (std::f32::consts::PI * spin).cos();
            let mut g = Path::new();
            g.circle(12.0, 12.0, 8.6);
            pen.body(&g);
            pen.stroke(&ellipse(12.0, 12.0, rx.abs().max(0.01), 8.6));
            pen.stroke(&line((3.4, 12.0), (20.6, 12.0)));
        }
        Icon::ChevronUp | Icon::ChevronDown | Icon::ChevronLeft | Icon::ChevronRight => {
            let deg = match icon {
                Icon::ChevronUp => 0.0,
                Icon::ChevronRight => 90.0,
                Icon::ChevronDown => 180.0,
                _ => 270.0,
            };
            pen.with(rot(deg, 12.0, 12.0).then(&tr(0.0, -st.hover)), |pen| {
                pen.stroke(&poly(&[(6.5, 14.8), (12.0, 9.3), (17.5, 14.8)], false));
            });
        }
        Icon::Minimize => {
            let d = 1.4 * st.hover;
            pen.stroke(&line((6.0, 12.0 + d), (18.0, 12.0 + d)));
        }
        Icon::Maximize => {
            // Um quadro que encolhe e deixa ver o de trás ("restaurar").
            let a = st.active;
            let grow = 0.6 * st.hover * (1.0 - a);
            let mut front = Path::new();
            front.round_rect(
                Rect::new(
                    5.5 - grow,
                    5.5 + 3.0 * a - grow,
                    13.0 - 3.0 * a + 2.0 * grow,
                    13.0 - 3.0 * a + 2.0 * grow,
                ),
                2.8,
            );
            pen.body(&front);
            if a > 0.01 {
                let d = 0.6 * st.hover;
                let mut back = Path::new();
                back.move_to(9.2 + d, 5.5 - d)
                    .line_to(15.7 + d, 5.5 - d)
                    .quad_to(18.5 + d, 5.5 - d, 18.5 + d, 8.3 - d)
                    .line_to(18.5 + d, 14.8 - d);
                pen.stroke_c(&back, col.fade(a));
            }
        }
        Icon::Spinner => paint_spinner(pen, t, col),
    }
}

/// Polilinha aberta com cantos internos arredondados.
fn round_poly_open(pts: &[(f32, f32)], r: f32) -> Path {
    let mut p = Path::new();
    if pts.len() < 3 {
        return poly(pts, false);
    }
    p.move_to(pts[0].0, pts[0].1);
    for i in 1..pts.len() - 1 {
        let (prev, v, next) = (pts[i - 1], pts[i], pts[i + 1]);
        let towards = |q: (f32, f32)| {
            let (dx, dy) = (q.0 - v.0, q.1 - v.1);
            let len = (dx * dx + dy * dy).sqrt().max(1e-6);
            let k = r.min(len / 2.0) / len;
            (v.0 + dx * k, v.1 + dy * k)
        };
        let a = towards(prev);
        let b = towards(next);
        p.line_to(a.0, a.1).quad_to(v.0, v.1, b.0, b.1);
    }
    let last = pts[pts.len() - 1];
    p.line_to(last.0, last.1);
    p
}

fn paint_x(pen: &mut Pen, k: f32, deg: f32) {
    pen.with(rot(deg, 12.0, 12.0), |pen| {
        pen.stroke(&line((12.0 - k, 12.0 - k), (12.0 + k, 12.0 + k)));
        pen.stroke(&line((12.0 + k, 12.0 - k), (12.0 - k, 12.0 + k)));
    });
}

/// Anel em destaque girando em volta do ícone enquanto carrega.
fn paint_busy_ring(pen: &mut Pen, busy: f32, t: f32, accent: Color) {
    let start = t * 400.0;
    let sweep = 70.0 + 50.0 * (t * 3.1).sin();
    pen.stroke_w(
        &arc(12.0, 12.0, 10.6, start, start + sweep),
        0.85,
        accent.fade(busy * 0.9),
    );
}

fn paint_reload(pen: &mut Pen, st: &IconState, t: f32, accent: Color) {
    let b = ease::in_out_cubic(st.busy);
    let ang = 40.0 * st.hover + st.spin * 360.0 + 180.0 * b;
    let col = pen.color;
    pen.with(rot(ang, 12.0, 12.0), |pen| {
        if b < 0.98 {
            let k = 1.0 - b;
            pen.stroke_arrow_loop(false, k, col.fade(k));
        }
    });
    if b > 0.02 {
        let c = col.fade(b);
        let saved = pen.color;
        pen.color = c;
        paint_x(pen, 4.5 * b, -90.0 * (1.0 - b));
        pen.color = saved;
        paint_busy_ring(pen, st.busy, t, accent);
    }
}

fn star_points(cx: f32, cy: f32, outer: f32, inner: f32) -> Vec<(f32, f32)> {
    (0..10)
        .map(|i| {
            let r = if i % 2 == 0 { outer } else { inner };
            polar(cx, cy, r, -90.0 + i as f32 * 36.0)
        })
        .collect()
}

fn paint_star(pen: &mut Pen, st: &IconState, accent: Color) {
    let (cx, cy) = (12.0, 12.6);
    let col = pen.color;
    let a = st.burst_age;
    // Pop: oscilação amortecida da escala e um leve giro.
    let amp = if st.on { 0.55 } else { -0.22 };
    let pop = a.map_or(0.0, |a| ease::wobble(a, 0.42, 6.5));
    let k = 1.0 + 0.05 * st.hover + amp * pop;
    let spin = a.map_or(0.0, |a| ease::wobble(a, 0.5, 6.0)) * if st.on { 16.0 } else { 0.0 };
    let gold = GOLD.with_alpha(col.a);
    // Em fundo claro (tinta preta) o dourado some: o contorno escurece.
    let edge = if crate::theme::current().tint.r < 128 {
        GOLD_ON_LIGHT.with_alpha(col.a)
    } else {
        gold
    };
    let line_col = lerp_color(col, edge, (st.active + 0.35 * st.hover).min(1.0));
    let shape = round_poly(&star_points(cx, cy, 9.5, 4.7), 1.7);
    pen.with(rot(spin, cx, cy).then(&scale_at(k, cx, cy)), |pen| {
        if st.active > 0.01 {
            pen.fill(&shape, gold.fade(st.active));
        }
        if st.active < 0.99 {
            pen.fill(
                &shape,
                line_col.fade((0.14 + 0.12 * st.hover) * (1.0 - st.active)),
            );
        }
        pen.stroke_c(&shape, line_col);
    });
    // Partículas e anel ao favoritar.
    if let (Some(a), true) = (a, st.on) {
        let p = (a / 0.6).clamp(0.0, 1.0);
        if p < 1.0 {
            let ring = (a / 0.42).clamp(0.0, 1.0);
            if ring < 1.0 {
                let r = 5.0 + 8.5 * ease::out_cubic(ring);
                let mut c = Path::new();
                c.circle(cx, cy, r);
                pen.stroke_w(&c, 0.9 * (1.0 - ring), gold.fade(0.7 * (1.0 - ring)));
            }
            // Saem de trás das pontas, crescem e somem voando.
            let d = 9.0 + 6.5 * ease::out_cubic(p);
            let rad = 1.5 * ease::hump(p.powf(0.7));
            for i in 0..8 {
                let ang = -90.0 + 22.5 + i as f32 * 45.0;
                let dd = if i % 2 == 0 { d } else { d * 0.84 };
                let (x, y) = polar(cx, cy, dd, ang);
                let c = if i % 2 == 0 { gold } else { accent };
                pen.dot(x, y, rad, c.fade(1.0 - p * 0.5));
            }
        }
    }
}

fn paint_download(pen: &mut Pen, st: &IconState, accent: Color) {
    let col = pen.color;
    let ring = st.progress;
    let k = if ring.is_some() { 0.62 } else { 1.0 };
    let drop = st.burst_age.map_or(0.0, |a| {
        -6.0 * (-8.0 * a).exp() * (std::f32::consts::TAU * a / 0.55).cos()
    });
    let fade_in = st.burst_age.map_or(1.0, |a| (a / 0.12).min(1.0));
    pen.with(scale_at(k, 12.0, 12.0), |pen| {
        pen.with(tr(0.0, drop + 1.2 * st.hover), |pen| {
            let c = col.fade(fade_in);
            pen.stroke_c(&line((12.0, 3.8), (12.0, 14.6)), c);
            pen.stroke_c(&poly(&[(7.6, 10.2), (12.0, 14.6), (16.4, 10.2)], false), c);
        });
        let mut tray = Path::new();
        tray.move_to(4.5, 15.5)
            .line_to(4.5, 17.5)
            .quad_to(4.5, 20.0, 7.0, 20.0)
            .line_to(17.0, 20.0)
            .quad_to(19.5, 20.0, 19.5, 17.5)
            .line_to(19.5, 15.5);
        pen.stroke(&tray);
    });
    if let Some(p) = ring {
        let mut track = Path::new();
        track.circle(12.0, 12.0, 10.6);
        pen.stroke_w(&track, 0.9, col.fade(0.22));
        if p > 0.0 {
            pen.stroke_w(
                &arc(12.0, 12.0, 10.6, -90.0, -90.0 + 360.0 * p),
                0.9,
                accent,
            );
        }
    }
}

fn paint_speaker(pen: &mut Pen, st: &IconState, t: f32) {
    let col = pen.color;
    let mut body = Path::new();
    body.move_to(4.6, 9.2)
        .line_to(7.4, 9.2)
        .line_to(11.4, 5.6)
        .quad_to(12.6, 4.7, 12.6, 6.2)
        .line_to(12.6, 17.8)
        .quad_to(12.6, 19.3, 11.4, 18.4)
        .line_to(7.4, 14.8)
        .line_to(4.6, 14.8)
        .quad_to(3.4, 14.8, 3.4, 13.6)
        .line_to(3.4, 10.4)
        .quad_to(3.4, 9.2, 4.6, 9.2)
        .close();
    pen.body(&body);
    let mute = st.active;
    if mute < 0.99 {
        let animate = st.playing && !st.reduced_motion;
        for (i, r) in [4.0f32, 7.6].into_iter().enumerate() {
            let (alpha, dr) = if animate {
                let w = 0.5 + 0.5 * (t * std::f32::consts::TAU * 1.2 - i as f32 * 1.2).sin();
                (0.45 + 0.55 * w, 0.5 * w)
            } else {
                (1.0, 0.0)
            };
            let a = alpha * (1.0 - mute);
            pen.stroke_c(&arc(12.6, 12.0, r + dr, -48.0, 48.0), col.fade(a));
        }
    }
    if mute > 0.01 {
        let saved = pen.color;
        pen.color = col.fade(mute);
        pen.with(scale_at(ease::out_back(mute), 18.6, 12.0), |pen| {
            pen.stroke(&line((16.2, 9.6), (21.0, 14.4)));
            pen.stroke(&line((21.0, 9.6), (16.2, 14.4)));
        });
        pen.color = saved;
    }
}

fn paint_spinner(pen: &mut Pen, t: f32, col: Color) {
    let mut track = Path::new();
    track.circle(12.0, 12.0, 8.4);
    pen.stroke_c(&track, col.fade(0.2));
    // Cabeça com comprimento que respira e avanço contínuo.
    let phase = t * 1.4;
    let sweep = 60.0 + 180.0 * (0.5 - 0.5 * (phase * std::f32::consts::TAU * 0.5).cos());
    let start = t * 330.0 + 90.0 * (phase * std::f32::consts::TAU * 0.5).sin();
    pen.stroke_c(&arc(12.0, 12.0, 8.4, start, start + sweep), col);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(icon: Icon, size: u32, s: f32, st: &IconState) -> Vec<u32> {
        let px_size = (size as f32 * s).ceil() as u32 + 4;
        let mut buf = vec![0u32; (px_size * px_size) as usize];
        let mut c = Canvas::new(&mut buf, px_size, px_size);
        draw_on(
            &mut c,
            s,
            icon,
            Rect::new(1.0, 1.0, size as f32, size as f32),
            Color::WHITE,
            st,
            Instant::now(),
        );
        buf
    }

    fn ink(px: &[u32]) -> f32 {
        px.iter().map(|p| ((p >> 16) & 0xff) as f32 / 255.0).sum()
    }

    #[test]
    fn spring_converges_and_settles() {
        for mut s in [
            Spring::snappy(0.0),
            Spring::bouncy(0.0),
            Spring::gentle(0.0),
        ] {
            s.set(1.0);
            let mut steps = 0;
            while s.step(1.0 / 60.0) {
                steps += 1;
                assert!(steps < 300, "mola não assentou: {s:?}");
            }
            assert_eq!(s.value, 1.0);
            assert_eq!(s.velocity, 0.0);
            assert!(s.is_settled());
        }
        // Com pouco amortecimento passa do alvo antes de assentar.
        let mut s = Spring::bouncy(0.0);
        s.set(1.0);
        let mut peak: f32 = 0.0;
        while s.step(1.0 / 120.0) {
            peak = peak.max(s.value);
        }
        assert!(peak > 1.05, "{peak}");
    }

    #[test]
    fn spring_is_frame_rate_independent() {
        let run = |hz: f32| {
            let mut s = Spring::snappy(0.0);
            s.set(1.0);
            let mut t = 0.0;
            while t < 0.1 {
                s.step(1.0 / hz);
                t += 1.0 / hz;
            }
            s.value
        };
        assert!((run(60.0) - run(144.0)).abs() < 0.03);
    }

    #[test]
    fn easing_endpoints() {
        for f in [ease::out_cubic, ease::in_out_cubic, ease::out_back] {
            assert!(f(0.0).abs() < 1e-5);
            assert!((f(1.0) - 1.0).abs() < 1e-5);
        }
        assert!(ease::out_back(0.6) > 1.0, "passa do fim");
        assert_eq!(ease::hump(1.5), 0.0);
        assert!(ease::wobble(5.0, 0.4, 6.0).abs() < 1e-6);
    }

    #[test]
    fn animator_idle_needs_no_frame() {
        let now = Instant::now();
        let mut a = IconAnimator::new(Icon::Reload);
        assert!(!a.needs_frame(now));
        assert!(!a.tick(now));
        a.set_hover(true, now);
        assert!(a.needs_frame(now));
        // Simula 1 s a 60 Hz: tudo assenta e para de pedir quadros.
        let mut t = now;
        for _ in 0..60 {
            t += Duration::from_millis(16);
            a.tick(t);
        }
        assert!(!a.needs_frame(t), "parado não pede quadro");
        assert_eq!(a.state(t).hover, 1.0);
    }

    #[test]
    fn animator_press_release_and_tap() {
        let now = Instant::now();
        let mut a = IconAnimator::new(Icon::Plus);
        a.press(now);
        let mut t = now;
        for _ in 0..20 {
            t += Duration::from_millis(16);
            a.tick(t);
        }
        assert!((a.state(t).press - 1.0).abs() < 0.01);
        a.release(t);
        let mut overshoot: f32 = 0.0;
        for _ in 0..90 {
            t += Duration::from_millis(16);
            a.tick(t);
            overshoot = overshoot.min(a.state(t).press);
        }
        assert!(overshoot < -0.05, "volta com quique: {overshoot}");
        assert!(!a.needs_frame(t));

        a.tap(t);
        for _ in 0..90 {
            t += Duration::from_millis(16);
            a.tick(t);
        }
        assert_eq!(a.state(t).press, 0.0, "tap solta sozinho");
        assert!(!a.needs_frame(t));
    }

    #[test]
    fn animator_burst_and_loops() {
        let now = Instant::now();
        let mut a = IconAnimator::new(Icon::Star);
        a.set_active(true);
        a.burst(now);
        assert!(a.needs_frame(now));
        let mut t = now;
        for _ in 0..60 {
            t += Duration::from_millis(16);
            a.tick(t);
        }
        assert!(a.state(t).burst_age.is_none(), "efeito acabou");
        assert!(!a.needs_frame(t));

        // Alto-falante tocando: quadros a ~30 Hz; parado: nenhum.
        let mut sp = IconAnimator::new(Icon::Speaker);
        sp.set_playing(true);
        let nf = sp.next_frame(now).unwrap();
        assert!(nf >= now + Duration::from_millis(30));
        sp.set_playing(false);
        assert!(sp.next_frame(now).is_none());

        // Ocupado (carregando): quadros contínuos até desligar e assentar.
        let mut r = IconAnimator::new(Icon::Reload);
        r.set_busy(true);
        assert!(r.needs_frame(now));
        r.set_busy(false);
        let mut t = now;
        for _ in 0..120 {
            t += Duration::from_millis(16);
            r.tick(t);
        }
        assert!(!r.needs_frame(t));
    }

    #[test]
    fn reduced_motion_snaps_and_skips_decoration() {
        let now = Instant::now();
        let mut a = IconAnimator::new(Icon::Bell);
        a.reduced_motion = true;
        a.set_hover(true, now);
        a.burst(now);
        a.tick(now);
        let st = a.state(now);
        assert_eq!(st.hover, 1.0, "pula direto para o alvo");
        assert!(st.burst_age.is_none() && st.hover_age.is_none());
        assert!(!a.needs_frame(now));
        let mut sp = IconAnimator::new(Icon::Speaker);
        sp.reduced_motion = true;
        sp.set_playing(true);
        assert!(sp.next_frame(now).is_none(), "ondas paradas");
        let mut spin = IconAnimator::new(Icon::Spinner);
        spin.reduced_motion = true;
        spin.set_playing(true);
        assert!(spin.needs_frame(now), "spinner é informação");
    }

    #[test]
    fn every_icon_draws_inside_its_box_at_all_scales() {
        for &s in &[1.0f32, 1.25, 1.5, 2.0] {
            for icon in Icon::ALL {
                let px = render(icon, 18, s, &IconState::IDLE);
                let n = (18.0 * s).ceil() as u32 + 4;
                let total = ink(&px);
                assert!(total > 4.0 * s, "{icon:?} em {s}× sem tinta");
                // Nada além de 1 px da caixa (o glifo ocupa a grade 24×24).
                let lo = (1.0 * s).floor() as u32;
                let hi = ((1.0 + 18.0) * s).ceil() as u32 + 1;
                for y in 0..n {
                    for x in 0..n {
                        let v = (px[(y * n + x) as usize] >> 16) & 0xff;
                        if v > 8 {
                            assert!(
                                x + 1 >= lo && x <= hi && y + 1 >= lo && y <= hi,
                                "{icon:?} {s}× vazou em ({x},{y})"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn ink_scales_with_device_scale() {
        // Mesma forma: a tinta cresce ~s² (traço e geometria escalam juntos).
        let a = ink(&render(Icon::Settings, 18, 1.0, &IconState::IDLE));
        let b = ink(&render(Icon::Settings, 18, 2.0, &IconState::IDLE));
        let r = b / a;
        assert!((3.4..4.6).contains(&r), "{r}");
    }

    #[test]
    fn states_change_the_drawing() {
        let idle = render(Icon::Star, 18, 2.0, &IconState::IDLE);
        let on = render(Icon::Star, 18, 2.0, &IconState::with_active(true));
        assert!(ink(&on) > ink(&idle) * 1.25, "estrela cheia");
        let busy = IconState {
            busy: 1.0,
            ..IconState::IDLE
        };
        assert_ne!(
            render(Icon::Reload, 18, 2.0, &IconState::IDLE),
            render(Icon::Reload, 18, 2.0, &busy),
            "morph para parar"
        );
        let prog = IconState {
            progress: Some(0.5),
            ..IconState::IDLE
        };
        assert_ne!(
            render(Icon::Download, 18, 2.0, &IconState::IDLE),
            render(Icon::Download, 18, 2.0, &prog)
        );
        // Pressionado encolhe o glifo.
        let pressed = IconState {
            press: 1.0,
            ..IconState::IDLE
        };
        let a = ink(&render(Icon::Close, 18, 2.0, &IconState::IDLE));
        let b = ink(&render(Icon::Close, 18, 2.0, &pressed));
        assert!(b < a, "{b} < {a}");
    }

    #[test]
    fn trim_and_round_poly_geometry() {
        let pts = [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)];
        let half = trim(&pts, 0.5);
        assert_eq!(half.last().copied(), Some((10.0, 0.0)));
        let q = trim(&pts, 0.25);
        assert_eq!(q.last().copied(), Some((5.0, 0.0)));
        assert_eq!(trim(&pts, 1.0).len(), 3);
        let b = round_poly(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)], 2.0)
            .bounds()
            .unwrap();
        assert!((b.w - 10.0).abs() < 1e-4 && (b.h - 10.0).abs() < 1e-4);
        let s = star_points(12.0, 12.0, 8.0, 4.0);
        assert_eq!(s.len(), 10);
        assert!((s[0].1 - 4.0).abs() < 1e-4, "ponta de cima");
    }
}
