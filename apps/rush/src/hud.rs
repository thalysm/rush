//! Estado animado da HUD (barra lateral, abas, barra de busca, menu de
//! contexto) em cima da biblioteca de ícones (`crate::icons`).
//!
//! A janela usa um único [`Hud`]:
//!
//! 1. no movimento do mouse, [`Hud::set_hover`] com o alvo sob o ponteiro
//!    (devolve `true` se mudou: peça um quadro);
//! 2. no botão do mouse, [`Hud::press`] / [`Hud::release_all`]; ações por
//!    teclado usam [`Hud::tap`];
//! 3. antes de pintar, [`Hud::sync`] com o estado do navegador (abas, aba
//!    ativa, carregando, favorito, modo compacto). Ele detecta abas novas e
//!    fechadas (as fechadas viram "fantasmas" que encolhem) e avança as molas;
//! 4. no laço de eventos, [`Hud::next_frame`]: `None` quando nada se move
//!    (custo zero parado).
//!
//! `reduced_motion` (campo público) desliga os movimentos decorativos; a
//! janela liga pelas configurações (`appearance.reduced_motion`), também ao
//! vivo.
//!
//! Cores vêm do tema em uso (`crate::theme::current()`) e medidas da
//! geometria (`Geom::m`): a barra pode ficar à esquerda ou à direita, e as
//! transições do modo compacto seguem o lado escolhido.

use std::time::{Duration, Instant};

use rush_core::TabId;
use rush_gfx::{Image, Radii, Rect};

use crate::icons::{self, Icon, IconAnimator, Spring};
use crate::ui::{self, Geom, Painter};

/// O que está sob o ponteiro (ou recebe o clique) na HUD.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    None,
    Back,
    Forward,
    Reload,
    Compact,
    Bookmark,
    /// Escudo do bloqueador, no campo de endereço.
    Shield,
    Reader,
    NewTab,
    Home,
    Settings,
    Downloads,
    Tab(TabId),
    TabClose(TabId),
    /// Indicador de áudio da aba (o clique silencia).
    TabAudio(TabId),
    FindPrev,
    FindNext,
    FindClose,
    /// Botões da janela na faixa do topo.
    WinMinimize,
    WinMaximize,
    WinClose,
    /// Item do menu de contexto.
    Menu(usize),
}

/// Uma aba, como a HUD precisa dela para animar.
pub struct TabInfo<'a> {
    pub id: TabId,
    pub title: &'a str,
    pub host: &'a str,
    pub loading: bool,
    /// Fixada (só o ícone, na grade do topo): ao fechar, não vira fantasma.
    pub pinned: bool,
}

/// Estado do navegador lido a cada quadro por [`Hud::sync`].
pub struct HudInput<'a> {
    pub tabs: &'a [TabInfo<'a>],
    pub active: usize,
    pub can_back: bool,
    pub can_forward: bool,
    /// A aba ativa está carregando.
    pub loading: bool,
    pub bookmarked: bool,
    /// O bloqueador age na página ativa.
    pub shielded: bool,
    /// Barra lateral fixa (fora do modo compacto).
    pub sidebar_open: bool,
    /// Barra flutuante aparecendo no modo compacto.
    pub peek: bool,
    /// Geometria final (sem animação).
    pub geom: &'a Geom,
    /// Downloads em andamento: fração concluída do lote (`None`: nenhum).
    pub downloads: Option<f32>,
}

/// O que a HUD desenha numa aba (além do que já guarda).
pub struct TabView<'a> {
    pub title: &'a str,
    pub host: &'a str,
    pub favicon: Option<&'a Image>,
    pub loading: bool,
    /// Fixada: só o ícone, centrado na célula da grade.
    pub pinned: bool,
    /// Sem processo: recarrega ao ser aberta (aparece apagada).
    pub asleep: bool,
}

struct TabAnim {
    id: TabId,
    title: String,
    host: String,
    appear: Spring,
    hover: Spring,
    close: IconAnimator,
    audio: IconAnimator,
    spinner: IconAnimator,
    audible: bool,
    muted: bool,
    pinned: bool,
}

impl TabAnim {
    fn new(info: &TabInfo, animate: bool) -> TabAnim {
        let mut appear = Spring::new(if animate { 0.0 } else { 1.0 }, 300.0, 0.95);
        appear.set(1.0);
        TabAnim {
            id: info.id,
            title: info.title.to_string(),
            host: info.host.to_string(),
            appear,
            hover: Spring::snappy(0.0),
            close: IconAnimator::new(Icon::Close),
            audio: IconAnimator::new(Icon::Speaker),
            spinner: IconAnimator::new(Icon::Spinner),
            audible: false,
            muted: false,
            pinned: info.pinned,
        }
    }
}

/// Aba fechada encolhendo no lugar onde estava.
struct Ghost {
    title: String,
    host: String,
    /// Índice (na lista nova) antes do qual o fantasma aparece.
    slot: usize,
    size: Spring,
    was_active: bool,
}

/// Linha da lista de abas já com a animação aplicada.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row {
    /// Aba (índice na lista atual) ou fantasma (`None`).
    pub tab: Option<usize>,
    ghost: usize,
    /// Caixa da aba em tamanho cheio (o conteúdo é recortado por `visible`).
    pub rect: Rect,
    pub visible: Rect,
    pub alpha: f32,
}

/// Layout animado da lista de abas.
pub struct TabLayout {
    pub rows: Vec<Row>,
    /// Botão "Nova aba" na posição animada.
    pub new_tab: Rect,
}

/// Intervalo mínimo entre quadros da HUD (~60 Hz, como o resto da janela).
pub const FRAME: Duration = Duration::from_millis(16);

/// Borda do cartão da página que encosta na barra lateral (x lógico): a
/// esquerda com a barra à esquerda, a direita com a barra à direita. É ela
/// que desliza quando o modo compacto liga ou desliga.
pub fn card_edge(g: &Geom) -> f32 {
    if g.m.right {
        g.card.right()
    } else {
        g.card.x
    }
}

/// Estado animado de toda a HUD.
pub struct Hud {
    /// Movimento reduzido (molas pulam para o alvo, sem enfeites).
    pub reduced_motion: bool,
    pub back: IconAnimator,
    pub forward: IconAnimator,
    pub reload: IconAnimator,
    pub compact: IconAnimator,
    pub bookmark: IconAnimator,
    pub shield: IconAnimator,
    pub reader: IconAnimator,
    pub new_tab: IconAnimator,
    pub home: IconAnimator,
    pub settings: IconAnimator,
    pub downloads: IconAnimator,
    pub lock: IconAnimator,
    pub find_search: IconAnimator,
    pub find_prev: IconAnimator,
    pub find_next: IconAnimator,
    pub find_close: IconAnimator,
    pub win_min: IconAnimator,
    pub win_max: IconAnimator,
    pub win_close: IconAnimator,
    /// Um por item do menu de contexto (criados sob demanda).
    pub menu: Vec<IconAnimator>,
    tabs: Vec<TabAnim>,
    ghosts: Vec<Ghost>,
    /// Destaque da aba ativa (y lógico, sem a rolagem da lista), deslizando
    /// entre as abas.
    highlight: Spring,
    /// Rolagem da lista de abas e da de favoritos (ver `crate::strip`).
    pub tabs_scroll: Spring,
    pub marks_scroll: Spring,
    /// Borda do cartão do lado da barra (x lógico; ver [`card_edge`]),
    /// para a transição do modo compacto.
    card_x: Spring,
    /// Barra flutuante do modo compacto (0 escondida, 1 visível).
    peek: Spring,
    /// Faixa flutuante do topo (0 escondida, 1 visível).
    top: Spring,
    hover: Target,
    /// Ordem das abas no último `sync` (para pôr o fantasma no lugar).
    order: Vec<TabId>,
    active: usize,
    synced: bool,
    last: Option<Instant>,
    /// Havia download em andamento no último `sync`.
    downloading: bool,
}

impl Default for Hud {
    fn default() -> Self {
        Hud::new()
    }
}

impl Hud {
    pub fn new() -> Hud {
        Hud {
            reduced_motion: rush_engine::prefers_reduced_motion(),
            back: IconAnimator::new(Icon::Back),
            forward: IconAnimator::new(Icon::Forward),
            reload: IconAnimator::new(Icon::Reload),
            compact: IconAnimator::new(Icon::Sidebar),
            bookmark: IconAnimator::new(Icon::Star),
            shield: IconAnimator::new(Icon::Shield),
            reader: IconAnimator::new(Icon::Reader),
            new_tab: IconAnimator::new(Icon::Plus),
            home: IconAnimator::new(Icon::Home),
            settings: IconAnimator::new(Icon::Settings),
            downloads: IconAnimator::new(Icon::Download),
            lock: IconAnimator::new(Icon::Lock),
            find_search: IconAnimator::new(Icon::Search),
            find_prev: IconAnimator::new(Icon::ChevronUp),
            find_next: IconAnimator::new(Icon::ChevronDown),
            find_close: IconAnimator::new(Icon::Close),
            win_min: IconAnimator::new(Icon::Minimize),
            win_max: IconAnimator::new(Icon::Maximize),
            win_close: IconAnimator::new(Icon::Close),
            menu: Vec::new(),
            tabs: Vec::new(),
            ghosts: Vec::new(),
            highlight: Spring::new(0.0, 380.0, 0.86),
            tabs_scroll: Spring::new(0.0, 460.0, 1.0),
            marks_scroll: Spring::new(0.0, 460.0, 1.0),
            card_x: Spring::new(0.0, 300.0, 1.0),
            peek: Spring::new(0.0, 420.0, 1.0),
            top: Spring::new(0.0, 460.0, 1.0),
            hover: Target::None,
            order: Vec::new(),
            active: 0,
            synced: false,
            last: None,
            downloading: false,
        }
    }

    fn buttons_mut(&mut self) -> impl Iterator<Item = &mut IconAnimator> {
        [
            &mut self.back,
            &mut self.forward,
            &mut self.reload,
            &mut self.compact,
            &mut self.bookmark,
            &mut self.shield,
            &mut self.reader,
            &mut self.new_tab,
            &mut self.home,
            &mut self.settings,
            &mut self.downloads,
            &mut self.lock,
            &mut self.find_search,
            &mut self.find_prev,
            &mut self.find_next,
            &mut self.find_close,
            &mut self.win_min,
            &mut self.win_max,
            &mut self.win_close,
        ]
        .into_iter()
        .chain(self.menu.iter_mut())
        .chain(
            self.tabs
                .iter_mut()
                .flat_map(|t| [&mut t.close, &mut t.audio, &mut t.spinner]),
        )
    }

    fn buttons(&self) -> impl Iterator<Item = &IconAnimator> {
        [
            &self.back,
            &self.forward,
            &self.reload,
            &self.compact,
            &self.bookmark,
            &self.shield,
            &self.reader,
            &self.new_tab,
            &self.home,
            &self.settings,
            &self.downloads,
            &self.lock,
            &self.find_search,
            &self.find_prev,
            &self.find_next,
            &self.find_close,
            &self.win_min,
            &self.win_max,
            &self.win_close,
        ]
        .into_iter()
        .chain(self.menu.iter())
        .chain(
            self.tabs
                .iter()
                .flat_map(|t| [&t.close, &t.audio, &t.spinner]),
        )
    }

    fn tab_mut(&mut self, id: TabId) -> Option<&mut TabAnim> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    fn animator_mut(&mut self, t: Target) -> Option<&mut IconAnimator> {
        Some(match t {
            Target::None | Target::Tab(_) => return None,
            Target::Back => &mut self.back,
            Target::Forward => &mut self.forward,
            Target::Reload => &mut self.reload,
            Target::Compact => &mut self.compact,
            Target::Bookmark => &mut self.bookmark,
            Target::Shield => &mut self.shield,
            Target::Reader => &mut self.reader,
            Target::NewTab => &mut self.new_tab,
            Target::Home => &mut self.home,
            Target::Settings => &mut self.settings,
            Target::Downloads => &mut self.downloads,
            Target::FindPrev => &mut self.find_prev,
            Target::FindNext => &mut self.find_next,
            Target::FindClose => &mut self.find_close,
            Target::WinMinimize => &mut self.win_min,
            Target::WinMaximize => &mut self.win_max,
            Target::WinClose => &mut self.win_close,
            Target::Menu(i) => {
                if self.menu.len() <= i {
                    self.menu
                        .resize_with(i + 1, || IconAnimator::new(Icon::Check));
                }
                &mut self.menu[i]
            }
            Target::TabClose(id) => &mut self.tab_mut(id)?.close,
            Target::TabAudio(id) => &mut self.tab_mut(id)?.audio,
        })
    }

    /// Alvo sob o ponteiro. Devolve `true` se mudou (a janela deve pintar).
    pub fn set_hover(&mut self, t: Target, now: Instant) -> bool {
        if t == self.hover {
            return false;
        }
        let old = self.hover;
        self.hover = t;
        if let Some(a) = self.animator_mut(old) {
            a.set_hover(false, now);
        }
        if let Some(a) = self.animator_mut(t) {
            a.set_hover(true, now);
        }
        true
    }

    #[allow(dead_code)]
    pub fn hover(&self) -> Target {
        self.hover
    }

    /// Botão do mouse desceu sobre `t`.
    pub fn press(&mut self, t: Target, now: Instant) {
        if let Some(a) = self.animator_mut(t) {
            a.press(now);
        }
    }

    /// Botão do mouse subiu: tudo que estava afundado volta.
    pub fn release_all(&mut self, now: Instant) {
        for a in self.buttons_mut() {
            a.release(now);
        }
    }

    /// Aperto curto (atalho de teclado que aciona o botão `t`).
    pub fn tap(&mut self, t: Target, now: Instant) {
        if let Some(a) = self.animator_mut(t) {
            a.tap(now);
        }
    }

    /// Clique no recarregar: uma volta.
    pub fn trigger_reload_spin(&mut self) {
        self.reload.spin(Instant::now());
    }

    /// Favoritar/desfavoritar: "pop" da estrela.
    pub fn trigger_star_pop(&mut self) {
        self.bookmark.burst(Instant::now());
    }

    /// Gancho do áudio: a aba toca som (`audible`) e/ou está silenciada.
    /// O desenho do indicador e a animação das ondas ficam por conta da HUD.
    ///
    /// Ainda não há quem chame na janela: o estado de áudio vive no processo
    /// da página; a frente de mídia liga isto quando ele avisar.
    pub fn set_tab_audio(&mut self, id: TabId, audible: bool, muted: bool) {
        if let Some(t) = self.tab_mut(id) {
            t.audible = audible;
            t.muted = muted;
            t.audio.set_playing(audible && !muted);
            t.audio.set_active(muted);
        }
    }

    /// Caixa do indicador de áudio dentro da linha da aba (para o clique de
    /// silenciar, quando existir).
    #[allow(dead_code)]
    pub fn tab_audio_rect(row: Rect) -> Rect {
        Rect::new(row.right() - 52.0, row.y + (row.h - 24.0) / 2.0, 24.0, 24.0)
    }

    /// Caixa do botão de fechar dentro da linha da aba.
    pub fn tab_close_rect(row: Rect) -> Rect {
        Rect::new(row.right() - 28.0, row.y + (row.h - 24.0) / 2.0, 24.0, 24.0)
    }

    /// Lê o estado do navegador e avança as animações até `now`.
    pub fn sync(&mut self, input: &HudInput, now: Instant) {
        let reduced = self.reduced_motion;
        for a in self.buttons_mut() {
            a.reduced_motion = reduced;
        }
        let animate = self.synced && !reduced;

        // Abas novas, fechadas e renomeadas.
        let mut next: Vec<TabAnim> = Vec::with_capacity(input.tabs.len());
        let mut old = std::mem::take(&mut self.tabs);
        let old_active = self.order.get(self.active).copied();
        for info in input.tabs {
            let mut t = match old.iter().position(|t| t.id == info.id) {
                Some(j) => old.swap_remove(j),
                None => TabAnim::new(info, animate),
            };
            if t.title != info.title {
                t.title = info.title.to_string();
            }
            if t.host != info.host {
                t.host = info.host.to_string();
            }
            t.pinned = info.pinned;
            t.spinner.set_playing(info.loading);
            let hovered = matches!(self.hover,
                Target::Tab(id) | Target::TabClose(id) | Target::TabAudio(id) if id == info.id);
            t.hover.set(if hovered { 1.0 } else { 0.0 });
            next.push(t);
        }
        // O que sobrou foi fechado: vira fantasma no lugar antigo.
        if animate {
            for t in old.into_iter().filter(|t| !t.pinned) {
                let slot = self
                    .last_index(t.id)
                    .map_or(next.len(), |i| i.min(next.len()));
                let mut size = Spring::new(t.appear.value, 420.0, 1.0);
                size.set(0.0);
                self.ghosts.push(Ghost {
                    title: t.title,
                    host: t.host,
                    slot,
                    size,
                    was_active: old_active == Some(t.id),
                });
            }
        }
        self.tabs = next;
        self.order = self.tabs.iter().map(|t| t.id).collect();

        // Botões.
        if !input.can_back && self.hover == Target::Back {
            self.back.set_hover(false, now);
        }
        if !input.can_forward && self.hover == Target::Forward {
            self.forward.set_hover(false, now);
        }
        self.reload.set_busy(input.loading);
        if self.synced {
            self.bookmark.set_active(input.bookmarked);
            self.shield.set_active(input.shielded);
            self.compact.set_active(input.sidebar_open);
        } else {
            self.bookmark.snap_active(input.bookmarked);
            self.shield.snap_active(input.shielded);
            self.compact.snap_active(input.sidebar_open);
        }
        // Download começando: a seta cai; o anel mostra o lote.
        if input.downloads.is_some() && !self.downloading {
            self.downloads.burst(now);
        }
        self.downloading = input.downloads.is_some();
        self.downloads.set_progress(input.downloads);

        // Cartão e barra flutuante.
        let card_x = card_edge(input.geom);
        let peek = if input.peek { 1.0 } else { 0.0 };
        if animate {
            self.card_x.set(card_x);
            self.peek.set(peek);
        } else {
            self.card_x.snap(card_x);
            self.peek.snap(peek);
        }

        // Molas.
        let dt = self
            .last
            .map_or(0.0, |l| now.saturating_duration_since(l).as_secs_f32())
            .min(0.05);
        self.last = Some(now);
        let step = |s: &mut Spring| {
            if reduced {
                s.snap(s.target);
            } else {
                s.step(dt);
            }
        };
        for t in &mut self.tabs {
            step(&mut t.appear);
            step(&mut t.hover);
        }
        for g in &mut self.ghosts {
            step(&mut g.size);
        }
        self.ghosts.retain(|g| !g.size.is_settled());
        step(&mut self.card_x);
        step(&mut self.peek);
        step(&mut self.top);
        step(&mut self.tabs_scroll);
        step(&mut self.marks_scroll);
        for a in self.buttons_mut() {
            a.tick(now);
        }

        // Destaque da aba ativa segue a linha animada.
        let layout = self.tab_layout(input.geom);
        if let Some(r) = layout.rows.iter().find(|r| r.tab == Some(input.active)) {
            let y = r.rect.y + input.geom.list_scroll();
            if animate {
                self.highlight.set(y);
            } else {
                self.highlight.snap(y);
            }
        }
        step(&mut self.highlight);
        self.active = input.active;
        self.synced = true;
    }

    fn last_index(&self, id: TabId) -> Option<usize> {
        self.order.iter().position(|&t| t == id)
    }

    /// Quando a HUD precisa do próximo quadro (`None`: parada).
    pub fn next_frame(&self, now: Instant) -> Option<Instant> {
        let springs_moving = self
            .tabs
            .iter()
            .any(|t| !t.appear.is_settled() || !t.hover.is_settled())
            || !self.ghosts.is_empty()
            || !self.highlight.is_settled()
            || !self.card_x.is_settled()
            || !self.peek.is_settled()
            || !self.top.is_settled()
            || self.is_scrolling();
        if springs_moving {
            return Some(now);
        }
        self.buttons().filter_map(|a| a.next_frame(now)).min()
    }

    pub fn needs_frame(&self, now: Instant) -> bool {
        self.next_frame(now).is_some()
    }

    /// Quando pintar o próximo quadro: o que [`Hud::next_frame`] pede, mas
    /// nunca antes de [`FRAME`] depois do último `sync` (o ritmo não muda
    /// com eventos de mouse chegando no meio).
    pub fn frame_deadline(&self, now: Instant) -> Option<Instant> {
        let next = self.next_frame(now)?;
        Some(self.last.map_or(next, |l| next.max(l + FRAME)))
    }

    /// Põe o cartão e a barra flutuante direto na posição de `g`, sem
    /// deslizar (entrar e sair da tela cheia).
    pub fn snap_slide(&mut self, g: &Geom) {
        self.card_x.snap(card_edge(g));
        self.peek.snap(0.0);
    }

    /// O cartão ou a barra estão deslizando (a janela deve recompor tudo).
    pub fn is_sliding(&self) -> bool {
        !self.card_x.is_settled() || !self.peek.is_settled() || !self.top.is_settled()
    }

    /// A lista de abas ou a de favoritos está rolando.
    pub fn is_scrolling(&self) -> bool {
        !self.tabs_scroll.is_settled() || !self.marks_scroll.is_settled()
    }

    /// Deslocamento x (lógico) do cartão em relação à posição final;
    /// `final_x` é a borda do cartão do lado da barra ([`card_edge`]).
    pub fn card_shift(&self, final_x: f32) -> f32 {
        if self.card_x.is_settled() {
            0.0
        } else {
            self.card_x.value - final_x
        }
    }

    /// Faixa do topo aberta ou não, e janela maximizada (o ícone vira
    /// "restaurar"). Vale no próximo `sync`.
    pub fn set_window(&mut self, top_open: bool, maximized: bool) {
        self.top.set(if top_open { 1.0 } else { 0.0 });
        self.win_max.set_active(maximized);
    }

    /// Quanto a faixa do topo está visível (0..1).
    pub fn top_amount(&self) -> f32 {
        self.top.value.clamp(0.0, 1.0)
    }

    /// Quanto a barra flutuante do modo compacto está visível (0..1).
    pub fn peek_amount(&self) -> f32 {
        self.peek.value.clamp(0.0, 1.0)
    }

    /// Geometria da barra lateral a desenhar agora (com a animação do modo
    /// compacto), e se ela flutua sobre a página. `None`: nada a desenhar.
    pub fn sidebar_geom(
        &self,
        final_g: &Geom,
        w: f32,
        h: f32,
        compact: bool,
    ) -> Option<(Geom, bool)> {
        let m = &final_g.m;
        let n = final_g.tabs.len();
        let edge = card_edge(final_g);
        let shift = self.card_shift(edge);
        // Para que lado a barra sai da tela.
        let out = if m.right { 1.0 } else { -1.0 };
        if !compact {
            let mut g = Geom::new(w, h, n, false, false, m);
            g.shift_sidebar(shift);
            return Some((g, false));
        }
        let peek = self.peek_amount();
        if peek > 0.01 {
            let mut g = Geom::new(w, h, n, true, true, m);
            g.shift_sidebar(out * (1.0 - peek) * (m.sidebar_w + 8.0));
            return Some((g, true));
        }
        if shift.abs() > 0.5 {
            // Entrando no modo compacto: a barra fixa sai junto com o
            // cartão (a borda dela que encosta no cartão acompanha a dele).
            let mut g = Geom::new(w, h, n, false, false, m);
            let panel = g.panel.unwrap_or(g.card);
            let touching = if m.right { panel.x } else { panel.right() };
            g.shift_sidebar(edge + shift - touching);
            return Some((g, false));
        }
        None
    }

    /// Linhas da lista de abas na posição animada (abas surgindo e
    /// fantasmas encolhendo empurram as de baixo).
    pub fn tab_layout(&self, g: &Geom) -> TabLayout {
        let gap = g.m.tab_gap;
        let step_of = |r: &Rect| r.h + gap;
        let mut rows = Vec::with_capacity(self.tabs.len() + self.ghosts.len());
        let mut d = 0.0f32;
        // Linha cheia (as fixadas são células menores; as de outros espaços
        // de trabalho, vazias).
        let template = g.new_tab;
        // y de cada posição: o da própria aba ou, se ela está escondida, o da
        // próxima visível (os fantasmas aparecem ali).
        let mut ys = vec![g.list_end; g.tabs.len() + 1];
        for i in (0..g.tabs.len()).rev() {
            ys[i] = if g.tabs[i].h > 0.0 {
                g.tabs[i].y
            } else {
                ys[i + 1]
            };
        }
        let push_ghosts = |rows: &mut Vec<Row>, d: &mut f32, slot: usize, y: f32| {
            for (gi, gh) in self
                .ghosts
                .iter()
                .enumerate()
                .filter(|(_, gh)| gh.slot == slot)
            {
                let f = gh.size.value.clamp(0.0, 1.0);
                let rect = Rect::new(template.x, y + *d, template.w, template.h);
                let vis = Rect::new(rect.x, rect.y, rect.w, rect.h * f);
                rows.push(Row {
                    tab: None,
                    ghost: gi,
                    rect,
                    visible: vis,
                    alpha: f,
                });
                *d += step_of(&template) * f;
            }
        };
        for (i, r) in g.tabs.iter().enumerate() {
            push_ghosts(&mut rows, &mut d, i, ys[i]);
            if r.h <= 0.0 {
                // Aba de outro espaço: fora da lista.
                rows.push(Row {
                    tab: Some(i),
                    ghost: 0,
                    rect: *r,
                    visible: *r,
                    alpha: 0.0,
                });
                continue;
            }
            let f = self
                .tabs
                .get(i)
                .map_or(1.0, |t| t.appear.value.clamp(0.0, 1.0));
            let rect = Rect::new(r.x, r.y + d, r.w, r.h);
            rows.push(Row {
                tab: Some(i),
                ghost: 0,
                rect,
                visible: Rect::new(rect.x, rect.y, rect.w, rect.h * f),
                alpha: f,
            });
            if !self.tabs.get(i).is_some_and(|t| t.pinned) {
                d -= step_of(r) * (1.0 - f);
            }
        }
        push_ghosts(&mut rows, &mut d, g.tabs.len(), g.list_end);
        // Presa embaixo da faixa que rola, ou logo depois da última aba.
        let y = (g.list_end + d).min(g.dock);
        TabLayout {
            rows,
            new_tab: Rect::new(g.new_tab.x, y, g.new_tab.w, g.new_tab.h),
        }
    }

    /// Pinta as abas (destaque deslizante, hover suave, favicon ou spinner,
    /// título, áudio e fechar) e o botão "Nova aba".
    pub fn paint_tabs(
        &self,
        p: &mut Painter,
        g: &Geom,
        views: &[TabView],
        active: usize,
        now: Instant,
    ) {
        let th = crate::theme::current();
        let layout = self.tab_layout(g);
        if let Some(r) = layout.rows.iter().find(|r| r.tab == Some(active)) {
            let y = if self.highlight.is_settled() {
                r.rect.y
            } else {
                self.highlight.value - g.list_scroll()
            };
            let pinned = views.get(active).is_some_and(|v| v.pinned);
            let old = g.tab_view(pinned).map(|v| p.clip_to(v));
            p.rrect(Rect::new(r.rect.x, y, r.rect.w, r.rect.h), 9.0, th.active);
            if let Some(old) = old {
                p.unclip(old);
            }
        }
        let tf = g.m.font(13.0);
        for row in &layout.rows {
            if row.alpha <= 0.01 || row.visible.h < 0.5 {
                continue;
            }
            // Fora da faixa que rola: nem desenha.
            let pinned = row
                .tab
                .is_some_and(|i| views.get(i).is_some_and(|v| v.pinned));
            let mut vis = row.visible;
            if let Some(view) = g.tab_view(pinned) {
                vis = vis.intersect(&view);
                if vis.h < 0.5 {
                    continue;
                }
            }
            let cur = p.clip_to(vis);
            let r = row.rect;
            let a = row.alpha;
            match row.tab {
                None => {
                    let gh = &self.ghosts[row.ghost];
                    if gh.was_active {
                        p.rrect(r, 9.0, th.active.fade(a));
                    }
                    ui::site_badge_alpha(p, r.x + 10.0, r.y + r.h / 2.0, &gh.host, a);
                    let title = p.ellipsize(&gh.title, tf, r.w - 44.0);
                    p.text_in(r, r.x + 34.0, &title, tf, th.dim.fade(a));
                }
                Some(i) => {
                    let (Some(t), Some(v)) = (self.tabs.get(i), views.get(i)) else {
                        p.c.set_clip(cur);
                        continue;
                    };
                    // Dormindo: ícone e título mais apagados.
                    let a = if v.asleep { a * 0.55 } else { a };
                    let is_active = i == active;
                    let hover = t.hover.value.clamp(0.0, 1.0);
                    if !is_active && hover > 0.01 {
                        p.rrect(r, 9.0, th.hover.fade(hover * a));
                    }
                    if v.pinned {
                        paint_pinned(p, r, t, v, a, now);
                        p.c.set_clip(cur);
                        continue;
                    }
                    let cy = r.y + r.h / 2.0;
                    if v.loading {
                        let st = t.spinner.state(now);
                        icons::draw(
                            p,
                            Icon::Spinner,
                            Rect::new(r.x + 10.0, cy - 8.0, 16.0, 16.0),
                            th.accent.fade(a),
                            &st,
                            now,
                        );
                    } else if let Some(img) = v.favicon {
                        let dst =
                            Rect::new((r.x + 10.0) * p.s, (cy - 8.0) * p.s, 16.0 * p.s, 16.0 * p.s);
                        p.c.draw_image(img, dst, dst, &Radii::default(), a);
                    } else {
                        ui::site_badge_alpha(p, r.x + 10.0, cy, v.host, a);
                    }
                    let close_a = if is_active { 1.0 } else { hover };
                    let show_audio = t.audible || t.muted;
                    let right_pad = 10.0
                        + if close_a > 0.01 { 24.0 } else { 0.0 }
                        + if show_audio { 24.0 } else { 0.0 };
                    let title = p.ellipsize(v.title, tf, (r.w - 34.0 - right_pad).max(10.0));
                    let color = if is_active { th.text } else { th.dim };
                    p.text_in(r, r.x + 34.0, &title, tf, color.fade(a));
                    if show_audio {
                        let ar = if close_a > 0.01 {
                            Hud::tab_audio_rect(r)
                        } else {
                            Hud::tab_close_rect(r)
                        };
                        let st = t.audio.state(now);
                        icons::draw_button(p, Icon::Speaker, ar, 15.0, th.dim.fade(a), &st, now);
                    }
                    if close_a > 0.01 {
                        let st = t.close.state(now);
                        icons::draw_hover_bg(p, Hud::tab_close_rect(r), 6.0, &st);
                        let cr = Hud::tab_close_rect(r);
                        icons::draw(
                            p,
                            Icon::Close,
                            Rect::new(cr.x + 5.0, cr.y + 5.0, 14.0, 14.0),
                            ui::lerp_color(th.dim, th.text, st.hover).fade(a * close_a),
                            &st,
                            now,
                        );
                    }
                }
            }
            p.c.set_clip(cur);
        }

        if let Some(s) = &g.strip {
            let moving = !self.tabs_scroll.is_settled();
            ui::paint_thumb(p, s, moving);
        }

        // "Nova aba".
        let nt = layout.new_tab;
        let st = self.new_tab.state(now);
        if st.hover > 0.01 || st.press.abs() > 0.01 {
            icons::draw_hover_bg(p, nt, 9.0, &st);
        }
        icons::draw(
            p,
            Icon::Plus,
            Rect::new(nt.x + 10.0, nt.y + nt.h / 2.0 - 8.0, 16.0, 16.0),
            ui::lerp_color(th.dim, th.accent, st.hover * 0.85),
            &st,
            now,
        );
        p.text_in(
            nt,
            nt.x + 34.0,
            "Nova aba",
            tf,
            ui::lerp_color(th.dim, th.text, st.hover * 0.7),
        );
    }
}

/// Aba fixada: célula com o ícone (ou o carregando) no meio e o som no
/// canto.
fn paint_pinned(p: &mut Painter, r: Rect, t: &TabAnim, v: &TabView, a: f32, now: Instant) {
    let th = crate::theme::current();
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    if v.loading {
        let st = t.spinner.state(now);
        let ir = Rect::new(cx - 8.0, cy - 8.0, 16.0, 16.0);
        icons::draw(p, Icon::Spinner, ir, th.accent.fade(a), &st, now);
    } else if let Some(img) = v.favicon {
        let dst = Rect::new((cx - 8.0) * p.s, (cy - 8.0) * p.s, 16.0 * p.s, 16.0 * p.s);
        p.c.draw_image(img, dst, dst, &Radii::default(), a);
    } else {
        ui::site_badge_alpha(p, cx - 8.0, cy, v.host, a);
    }
    if t.audible || t.muted {
        let b = Rect::new(r.right() - 15.0, r.y + 1.0, 14.0, 14.0);
        p.circle(b.x + 7.0, b.y + 7.0, 7.5, th.popup.fade(a));
        let st = t.audio.state(now);
        icons::draw(p, Icon::Speaker, b.inset(1.5), th.text.fade(a), &st, now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::Metrics;

    fn info(id: u64) -> TabInfo<'static> {
        TabInfo {
            id: TabId(id),
            title: "t",
            host: "h",
            loading: false,
            pinned: false,
        }
    }

    fn run(h: &mut Hud, tabs: &[TabInfo], active: usize, t0: Instant, ms: u64) -> Instant {
        let g = Geom::new(1200.0, 800.0, tabs.len(), false, false, &Metrics::default());
        let input = HudInput {
            tabs,
            active,
            can_back: true,
            can_forward: false,
            loading: false,
            bookmarked: false,
            shielded: false,
            sidebar_open: true,
            peek: false,
            geom: &g,
            downloads: None,
        };
        let mut t = t0;
        let end = t0 + Duration::from_millis(ms);
        loop {
            h.sync(&input, t);
            if t >= end {
                break;
            }
            t += Duration::from_millis(16);
        }
        t
    }

    #[test]
    fn idle_hud_needs_no_frames() {
        let mut h = Hud::new();
        h.reduced_motion = false;
        let t = run(&mut h, &[info(1), info(2)], 0, Instant::now(), 0);
        assert!(h.next_frame(t).is_none(), "primeiro quadro não anima");
    }

    #[test]
    fn new_tab_grows_and_highlight_slides() {
        let mut h = Hud::new();
        h.reduced_motion = false;
        let t = run(&mut h, &[info(1)], 0, Instant::now(), 0);
        let tabs = [info(1), info(2)];
        let t = run(&mut h, &tabs, 1, t, 16);
        assert!(h.needs_frame(t));
        let g = Geom::new(1200.0, 800.0, 2, false, false, &Metrics::default());
        let l = h.tab_layout(&g);
        let row = l.rows.iter().find(|r| r.tab == Some(1)).unwrap();
        assert!(row.alpha < 1.0, "aba nova ainda crescendo");
        assert!(h.highlight.value < g.tabs[1].y, "destaque a caminho");
        let t = run(&mut h, &tabs, 1, t, 1500);
        assert!(h.next_frame(t).is_none());
        let l = h.tab_layout(&g);
        assert_eq!(l.rows.len(), 2);
        assert_eq!(l.rows[1].rect, g.tabs[1]);
        assert_eq!(l.new_tab, g.new_tab);
        assert_eq!(h.highlight.value, g.tabs[1].y);
    }

    #[test]
    fn closed_tab_becomes_shrinking_ghost() {
        let mut h = Hud::new();
        h.reduced_motion = false;
        let three = [info(1), info(2), info(3)];
        let t = run(&mut h, &three, 0, Instant::now(), 0);
        let two = [info(1), info(3)];
        let t = run(&mut h, &two, 0, t, 16);
        let g = Geom::new(1200.0, 800.0, 2, false, false, &Metrics::default());
        let l = h.tab_layout(&g);
        assert_eq!(l.rows.len(), 3, "fantasma no meio");
        assert_eq!(l.rows[1].tab, None);
        assert!(l.rows[2].rect.y > g.tabs[1].y, "a de baixo ainda empurrada");
        let t = run(&mut h, &two, 0, t, 1500);
        assert!(h.ghosts.is_empty());
        assert!(h.next_frame(t).is_none());
    }

    #[test]
    fn reduced_motion_snaps_everything() {
        let mut h = Hud::new();
        h.reduced_motion = true;
        let t = run(&mut h, &[info(1)], 0, Instant::now(), 0);
        let t = run(&mut h, &[info(1), info(2)], 1, t, 0);
        assert!(h.ghosts.is_empty());
        assert!(h.next_frame(t).is_none());
        let g = Geom::new(1200.0, 800.0, 2, false, false, &Metrics::default());
        assert_eq!(h.highlight.value, g.tabs[1].y);
    }

    #[test]
    fn loading_morphs_reload_and_keeps_frames_coming() {
        let mut h = Hud::new();
        h.reduced_motion = false;
        let tabs = [info(1)];
        let g = Geom::new(1200.0, 800.0, 1, false, false, &Metrics::default());
        let mut input = HudInput {
            tabs: &tabs,
            active: 0,
            can_back: false,
            can_forward: false,
            loading: true,
            bookmarked: false,
            shielded: false,
            sidebar_open: true,
            peek: false,
            geom: &g,
            downloads: None,
        };
        let mut t = Instant::now();
        for _ in 0..30 {
            h.sync(&input, t);
            t += FRAME;
        }
        assert!(h.reload.state(t).busy > 0.99, "virou parar");
        assert!(h.next_frame(t).is_some(), "anel girando");
        input.loading = false;
        for _ in 0..60 {
            h.sync(&input, t);
            t += FRAME;
        }
        assert_eq!(h.reload.state(t).busy, 0.0);
        assert!(h.next_frame(t).is_none());
        // O ritmo não passa de um quadro a cada `FRAME`.
        input.loading = true;
        h.sync(&input, t);
        assert!(h.frame_deadline(t).unwrap() >= t + FRAME);
    }

    #[test]
    fn compact_toggle_slides_card_and_sidebar() {
        let mut h = Hud::new();
        h.reduced_motion = false;
        let tabs = [info(1)];
        let (w, ht) = (1200.0, 800.0);
        let open = Geom::new(w, ht, 1, false, false, &Metrics::default());
        let compact = Geom::new(w, ht, 1, true, false, &Metrics::default());
        let input = |g, sidebar_open| HudInput {
            tabs: &tabs,
            active: 0,
            can_back: false,
            can_forward: false,
            loading: false,
            bookmarked: false,
            shielded: false,
            sidebar_open,
            peek: false,
            geom: g,
            downloads: None,
        };
        let mut t = Instant::now();
        h.sync(&input(&open, true), t);
        assert_eq!(h.card_shift(open.card.x), 0.0);
        t += FRAME;
        h.sync(&input(&compact, false), t);
        let shift = h.card_shift(compact.card.x);
        assert!(shift > 100.0, "cartão começa onde estava: {shift}");
        let (sg, floating) = h.sidebar_geom(&compact, w, ht, true).expect("barra saindo");
        assert!(!floating);
        assert!(sg.panel.unwrap().x < 0.0 && sg.panel.unwrap().x > -Metrics::default().sidebar_w);
        for _ in 0..80 {
            t += FRAME;
            h.sync(&input(&compact, false), t);
        }
        assert_eq!(h.card_shift(compact.card.x), 0.0);
        assert!(h.sidebar_geom(&compact, w, ht, true).is_none());
        assert!(!h.is_sliding());
    }

    #[test]
    fn compact_toggle_with_sidebar_on_the_right() {
        let mut h = Hud::new();
        h.reduced_motion = false;
        let tabs = [info(1)];
        let (w, ht) = (1200.0, 800.0);
        let m = Metrics {
            right: true,
            sidebar_w: 260.0,
            ..Metrics::default()
        };
        let open = Geom::new(w, ht, 1, false, false, &m);
        let compact = Geom::new(w, ht, 1, true, false, &m);
        assert_eq!(
            open.card.x, compact.card.x,
            "a borda que se move é a direita"
        );
        let input = |g, sidebar_open| HudInput {
            tabs: &tabs,
            active: 0,
            can_back: false,
            can_forward: false,
            loading: false,
            bookmarked: false,
            shielded: false,
            sidebar_open,
            peek: false,
            geom: g,
            downloads: None,
        };
        let mut t = Instant::now();
        h.sync(&input(&open, true), t);
        t += FRAME;
        h.sync(&input(&compact, false), t);
        let shift = h.card_shift(card_edge(&compact));
        assert!(
            shift < -100.0,
            "cartão começa recolhido à esquerda: {shift}"
        );
        let (sg, floating) = h.sidebar_geom(&compact, w, ht, true).expect("barra saindo");
        assert!(!floating);
        let p = sg.panel.unwrap();
        // A barra sai pela direita, encostada na borda direita do cartão.
        assert!(p.x > w - m.sidebar_w && p.x < w, "{p:?}");
        assert!((p.x - (card_edge(&compact) + shift)).abs() < 0.01);
        for _ in 0..80 {
            t += FRAME;
            h.sync(&input(&compact, false), t);
        }
        assert_eq!(h.card_shift(card_edge(&compact)), 0.0);
        assert!(h.sidebar_geom(&compact, w, ht, true).is_none());
        // Barra flutuante entrando pela direita.
        let peek = Geom::new(w, ht, 1, true, true, &m);
        let mut inp = input(&peek, false);
        inp.peek = true;
        t += FRAME;
        h.sync(&inp, t);
        let (sg, floating) = h.sidebar_geom(&peek, w, ht, true).expect("barra entrando");
        assert!(floating);
        assert!(
            sg.panel.unwrap().x > peek.panel.unwrap().x,
            "vem da direita"
        );
    }

    #[test]
    fn download_progress_drives_the_ring() {
        let mut h = Hud::new();
        h.reduced_motion = false;
        let tabs = [info(1)];
        let g = Geom::new(1200.0, 800.0, 1, false, false, &Metrics::default());
        let mut input = HudInput {
            tabs: &tabs,
            active: 0,
            can_back: false,
            can_forward: false,
            loading: false,
            bookmarked: false,
            shielded: false,
            sidebar_open: true,
            peek: false,
            geom: &g,
            downloads: Some(0.0),
        };
        let mut t = Instant::now();
        h.sync(&input, t);
        assert!(h.downloads.state(t).progress.is_some());
        input.downloads = Some(0.5);
        for _ in 0..60 {
            t += FRAME;
            h.sync(&input, t);
        }
        assert!((h.downloads.state(t).progress.unwrap() - 0.5).abs() < 0.01);
        input.downloads = None;
        h.sync(&input, t + FRAME);
        assert!(h.downloads.state(t).progress.is_none());
    }

    #[test]
    fn hover_targets_and_press() {
        let mut h = Hud::new();
        h.reduced_motion = false;
        let now = Instant::now();
        assert!(h.set_hover(Target::Reload, now));
        assert!(!h.set_hover(Target::Reload, now));
        assert!(h.reload.is_hovered());
        h.press(Target::Reload, now);
        assert!(h.needs_frame(now));
        assert!(h.set_hover(Target::Menu(3), now));
        assert!(!h.reload.is_hovered());
        assert_eq!(h.menu.len(), 4);
        h.release_all(now);
    }
}
