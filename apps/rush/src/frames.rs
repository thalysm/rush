//! Quadros vivos: os `<iframe>` de uma aba, cada um num processo de página
//! próprio (ADR 0005), do lado do navegador.
//!
//! [`Frames`] é a árvore de uma aba. O documento de cima (a raiz) continua
//! no [`Host`] da aba; cada quadro tem o dele, com a mesma sandbox. Uma
//! página só pede "este elemento quer esta URL": quem decide se pode, busca,
//! confere `X-Frame-Options`/`frame-ancestors`/`frame-src`/`sandbox`, trava a
//! origem e entrega o documento é este módulo. Também passam por aqui, sempre
//! com a origem posta pelo navegador:
//!
//! - os pixels: a página de fora deixa um buraco na área do quadro (a
//!   transparência do que está por cima vem no byte alto) e a composição é
//!   `página + T · quadro`, então nem a página vê o quadro nem o contrário;
//! - a entrada: quem está embaixo do ponteiro é decidido pela página de fora
//!   (que sabe o que está por cima), e o evento segue com as coordenadas do
//!   quadro; o teclado vai direto ao quadro em foco;
//! - `postMessage` e as portas.
//!
//! O mesmo código serve a janela (`app.rs`) e o modo sem janela
//! (`isolated.rs`): quem usa manda as mensagens e aplica os [`Effect`]s.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use rush_engine::{origin_of, Credentials, Destination, Request, RequestMode, Resource};
use rush_gfx::{Image, Radii, Rect};
use rush_ipc::frames::{
    Allowed, FocusMove, FrameContext, FrameIn, FrameInfo, FrameMessage, FrameOut, FrameRef,
    FrameSlot, FrameSource, PostBody, MAX_HERE, ROOT_FRAME,
};
use rush_ipc::{
    Button, Disposition, DragIn, DragOver, IRect, InputEvent, PermissionKind, ToBrowser,
    ToRenderer, Viewport,
};
use rush_net::csp::{Policy, Referrer};

use crate::adblock;
use crate::host::{self, site_of, FrameLock, Host, HostEvent, NavFetch, Sink};
use crate::internal::AppLoader;
use crate::policy;

mod drag;
pub use drag::PATIENCE;

/// Quadros vivos por aba (contando os aninhados) e fundura da árvore.
/// Passando disso o quadro fica vazio, com o `load` disparado.
pub const MAX_FRAMES: usize = 24;
pub const MAX_DEPTH: usize = 6;

/// Entradas à espera de a página dizer quem está embaixo do ponteiro.
const MAX_PENDING: usize = 128;

/// O documento de um quadro, buscado numa thread.
pub struct Fetched {
    frame: u32,
    nav: u64,
    url: String,
    result: Result<NavFetch, String>,
}

/// Como criar processos e buscar documentos.
pub struct Env<'a> {
    pub loader: &'a Arc<AppLoader>,
    /// Destino das mensagens da aba.
    pub sink: &'a Sink,
    /// Cria um processo de página (`js`: scripts ligados).
    pub spawn: &'a dyn Fn(Sink, bool) -> Result<Host, String>,
}

/// O que a aba faz depois de uma mensagem.
pub enum Effect {
    /// Pixels da superfície da aba a recompor.
    Damage(Rect),
    /// Um quadro (com gesto e permissão) navega a página de cima, ou a
    /// própria página enviou um formulário por `POST`.
    NavigateTop {
        url: String,
        post: Option<PostBody>,
        replace: bool,
        /// Quem pediu: URL e origem do documento.
        from: (String, Option<String>),
    },
    /// A entrada `seq` foi para um quadro (não é mais da página de cima).
    Routed(u64),
    /// O clique que a aba acabou de mandar à página caiu num quadro.
    Entered,
    /// Mensagem de um quadro que vale para a aba (cursor, link sob o mouse,
    /// área de texto, área de transferência…), já em coordenadas da página.
    Tab(ToBrowser),
    /// Pedido de um quadro que a janela responde: o processo dele.
    Ask(u64, ToBrowser),
    /// Alguma mídia de um quadro começou ou parou.
    Audio,
    /// Um processo de quadro acabou.
    HostGone(u64),
    /// Mudou o que se vê de um arrasto (ou ele acabou).
    Drag,
    /// O ponteiro de um arrasto (ou o comum, quando ele acaba).
    Pointer(&'static str),
    /// O que veio de outro programa foi solto na página, que respondeu isto.
    Dropped(rush_ipc::Verdict),
}

/// Um `<video>` dentro de um quadro (ver `ShownVideo` da janela).
struct Video {
    id: u32,
    dest: Rect,
    clip: Rect,
    frame: Option<Arc<Image>>,
    overlay: Option<Image>,
}

/// O que se sabe do documento de um quadro (ou da página de cima).
#[derive(Clone, Default)]
struct Doc {
    /// Conta os documentos do quadro; 0: nenhum ainda.
    num: u32,
    url: String,
    /// `None`: origem opaca.
    origin: Option<String>,
    /// Políticas CSP dos cabeçalhos; `true`: só avisam.
    policy: Vec<(bool, String)>,
    referrer: Option<Referrer>,
    /// O que `'self'` quer dizer nelas, se o documento herdou as de quem o
    /// fez (`srcdoc`, `blob:`, `data:`).
    owner: String,
    /// O renderer já está com este documento (mensagens de antes são do
    /// anterior).
    live: bool,
}

impl Doc {
    /// O endereço de que as políticas do documento falam.
    fn base(&self) -> &str {
        match self.owner.as_str() {
            "" => &self.url,
            o => o,
        }
    }
}

fn csp_header(report_only: bool) -> &'static str {
    match report_only {
        true => "content-security-policy-report-only",
        false => "content-security-policy",
    }
}

struct Node {
    parent: u32,
    /// O elemento `<iframe>` na página de fora.
    elem: u32,
    /// Pedido do elemento a que o documento atual responde.
    gen: u32,
    name: String,
    /// O que o elemento permite (`sandbox`, somado ao de fora).
    granted: Allowed,
    /// O que o documento pode (com o `sandbox` da CSP dele).
    allowed: Allowed,
    /// Atributo `allow`.
    allow: String,
    /// `document.referrer`.
    referrer: String,
    nav: u64,
    loading: bool,
    /// O documento mostrado é o aviso de erro do navegador.
    failed: bool,
    host: Option<Host>,
    /// O processo sabe que está à vista.
    shown: bool,
    js: bool,
    doc: Doc,
    px: Vec<u32>,
    size: (u32, u32),
    /// Px físicos por px CSS do documento.
    scale: f32,
    /// Já chegou um quadro pintado do tamanho atual.
    painted: bool,
    opaque: bool,
    scroll: (f32, f32),
    videos: Vec<Video>,
    slots: Vec<FrameSlot>,
    capture_slots: Vec<FrameSlot>,
    /// `px` com os quadros de dentro e os vídeos (só quando há).
    flat: Vec<u32>,
    dirty: bool,
    pending: VecDeque<(u64, InputEvent)>,
}

/// A árvore de quadros de uma aba.
pub struct Frames {
    nodes: BTreeMap<u32, Node>,
    next_id: u32,
    next_nav: u64,
    seq: u64,
    /// Última entrada do teclado que foi para um quadro: o número dela lá e
    /// na aba.
    typed: (u64, u64),
    /// Ver [`Frames::load_fresh`].
    fresh: bool,
    root: Doc,
    root_slots: Vec<FrameSlot>,
    root_capture: Vec<FrameSlot>,
    root_pending: VecDeque<(u64, InputEvent)>,
    root_scale: f32,
    /// A aba está na frente.
    visible: bool,
    /// Captura de tela aberta: até o que está fora da tela desenha.
    all: bool,
    /// Quadro com o foco do teclado, com o ponteiro e com o botão preso.
    focus: u32,
    hover: u32,
    capture: Option<u32>,
    carry: drag::Carry,
}

impl Default for Frames {
    fn default() -> Frames {
        Frames {
            nodes: BTreeMap::new(),
            next_id: ROOT_FRAME + 1,
            next_nav: 1,
            seq: 1 << 48,
            typed: (0, 0),
            fresh: false,
            root: Doc::default(),
            root_slots: Vec::new(),
            root_capture: Vec::new(),
            root_pending: VecDeque::new(),
            root_scale: 1.0,
            visible: true,
            all: false,
            focus: ROOT_FRAME,
            hover: ROOT_FRAME,
            capture: None,
            carry: drag::Carry::default(),
        }
    }
}

/// Os pixels de um quadro prontos para compor.
struct Content<'a> {
    px: &'a [u32],
    size: (u32, u32),
    opaque: bool,
}

fn log(msg: impl FnOnce() -> String) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ON.get_or_init(|| std::env::var_os("RUSH_FRAMES_LOG").is_some()) {
        eprintln!("[quadros] {}", msg());
    }
}

/// Conteúdo que veio da própria página só pode ter endereço de conteúdo
/// próprio. Com o de um site, um processo comprometido abriria um quadro com
/// a origem (e os cookies) de quem quisesse.
fn own_address(s: &FrameSource) -> Result<(), String> {
    match s {
        FrameSource::Inline { url, .. }
            if url != "about:blank"
                && url != "about:srcdoc"
                && !url.starts_with("blob:")
                && !url.starts_with("data:") =>
        {
            Err("conteúdo da página com o endereço de outro lugar".into())
        }
        _ => Ok(()),
    }
}

/// O documento de uma URL `data:`: está todo no endereço, não há o que buscar.
fn data_document(url: &str) -> Result<FrameSource, String> {
    let (content_type, body) = rush_engine::data_url(url).ok_or("endereço data: inválido")?;
    if !crate::downloads::renderable_mime(&content_type) {
        return Err("este tipo de arquivo não abre num quadro".into());
    }
    Ok(FrameSource::Inline {
        url: url.to_string(),
        content_type,
        body,
    })
}

/// O HTML não tem nada que rode, busque ou apareça: só o esqueleto do
/// documento e um título. Na dúvida, não.
fn blank_document(html: &str) -> bool {
    const PLAIN: [&str; 8] = [
        "lang", "dir", "class", "id", "charset", "name", "content", "xmlns",
    ];
    let low = html.trim_start_matches('\u{feff}').to_ascii_lowercase();
    let mut rest = low.as_str();
    while let Some(at) = rest.find('<') {
        if !rest[..at].trim().is_empty() {
            return false;
        }
        rest = &rest[at..];
        if let Some(c) = rest.strip_prefix("<!--") {
            // `<!-->` acaba ali mesmo: outra leitura do mesmo texto.
            if c.starts_with('>') || c.starts_with("->") || c.contains("--!>") {
                return false;
            }
            let Some(end) = c.find("-->") else {
                return false;
            };
            rest = &c[end + 3..];
            continue;
        }
        let Some(end) = rest.find('>') else {
            return false;
        };
        let tag = rest[1..end].trim_end_matches('/');
        rest = &rest[end + 1..];
        let name = tag
            .split(|c: char| c.is_ascii_whitespace())
            .next()
            .unwrap_or("");
        let attrs = &tag[name.len()..];
        match name.trim_start_matches('/') {
            "!doctype" => continue,
            "html" | "head" | "body" | "meta" => {}
            "title" => {
                if name == "title" {
                    let Some(end) = rest.find("</title") else {
                        return false;
                    };
                    rest = &rest[end..];
                }
            }
            _ => return false,
        }
        // Cada nome antes de um `=`; os valores não têm `=` nem `<`.
        let names = attrs.split('=').collect::<Vec<_>>();
        for part in &names[..names.len() - 1] {
            let key = part
                .rsplit(|c: char| c.is_ascii_whitespace() || c == '"' || c == '\'')
                .next();
            let known = key.is_some_and(|k| PLAIN.contains(&k));
            // `content="width=device-width"`: dentro de um `<meta>` comum.
            if !known && !(name == "meta" && !attrs.contains("http-equiv")) {
                return false;
            }
        }
    }
    rest.trim().is_empty()
}

/// Um quadro pode levar a página de cima embora? `same`: é da mesma origem
/// dela; `gesture`: a pessoa acabou de agir nele.
fn leads_top(rights: Allowed, same: bool, gesture: bool) -> bool {
    let free = rights.has(Allowed::TOP_NAVIGATION) && (same || gesture);
    free || (gesture && rights.has(Allowed::TOP_NAVIGATION_BY_USER))
}

/// Só quem já é um arquivo abre outro: a web não alcança o disco.
pub fn reaches_disk(from: &str, url: &str) -> bool {
    let file = |u: &str| u.trim_start().to_ascii_lowercase().starts_with("file:");
    file(url) && !file(from)
}

fn is_http(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

/// Nome da diretiva de `allow` que concede uma permissão a outra origem.
/// `None`: nunca se concede a um quadro de outra origem.
fn feature_of(kind: PermissionKind) -> Option<&'static str> {
    Some(match kind {
        PermissionKind::Geolocation => "geolocation",
        PermissionKind::Camera => "camera",
        PermissionKind::Microphone => "microphone",
        PermissionKind::ClipboardRead => "clipboard-read",
        PermissionKind::ClipboardWrite => "clipboard-write",
        PermissionKind::ScreenWakeLock => "screen-wake-lock",
        PermissionKind::Midi => "midi",
        PermissionKind::LocalFonts => "local-fonts",
        PermissionKind::WindowManagement => "window-management",
        PermissionKind::IdleDetection => "idle-detection",
        PermissionKind::DisplayCapture => "display-capture",
        PermissionKind::Notifications
        | PermissionKind::PersistentStorage
        | PermissionKind::StorageAccess => return None,
    })
}

/// O atributo `allow` fala de `feature`?
fn mentions(allow: &str, feature: &str) -> bool {
    allow.split(';').any(|d| {
        let name = d.split_ascii_whitespace().next();
        name.is_some_and(|n| n.eq_ignore_ascii_case(feature))
    })
}

/// O atributo `allow` (Permissions Policy § 9.1) concede `feature` a
/// `origin`? `parent`: origem da página de fora (`'self'`); `src`: origem
/// da URL pedida pelo elemento (o valor padrão).
fn delegates(
    allow: &str,
    feature: &str,
    origin: Option<&str>,
    parent: Option<&str>,
    src: Option<&str>,
) -> bool {
    allow.split(';').any(|d| {
        let mut t = d.split_ascii_whitespace();
        if !t.next().is_some_and(|n| n.eq_ignore_ascii_case(feature)) {
            return false;
        }
        let list: Vec<&str> = t.collect();
        if list.is_empty() {
            return origin.is_some() && origin == src;
        }
        list.iter().any(|v| match *v {
            "*" => true,
            "'none'" => false,
            "'self'" => origin.is_some() && origin == parent,
            "'src'" => origin.is_some() && origin == src,
            o => origin.is_some() && origin_of(o).as_deref() == origin,
        })
    })
}

/// Matriz de px do quadro (`scale` px por px CSS) para px da página.
fn to_parent(slot: &FrameSlot, scale: f32) -> [f32; 6] {
    let m = slot.matrix;
    let k = 1.0 / scale.max(1e-6);
    [m[0] * k, m[1] * k, m[2] * k, m[3] * k, m[4], m[5]]
}

fn apply(m: &[f32; 6], x: f32, y: f32) -> (f32, f32) {
    (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
}

fn invert(m: &[f32; 6]) -> Option<[f32; 6]> {
    let det = m[0] * m[3] - m[1] * m[2];
    if det.abs() < 1e-9 || !det.is_finite() {
        return None;
    }
    let (a, b, c, d) = (m[3] / det, -m[1] / det, -m[2] / det, m[0] / det);
    Some([a, b, c, d, -(a * m[4] + c * m[5]), -(b * m[4] + d * m[5])])
}

/// Escala e tamanho (px físicos) da superfície de um quadro.
fn surface_of(slot: &FrameSlot) -> (f32, (u32, u32)) {
    let [a, b, c, d, e, f] = slot.matrix;
    let (sx, sy) = (a.hypot(b), c.hypot(d));
    let scale = sx.max(sy).clamp(0.05, 16.0);
    let side = |v: f32| (v as u32).clamp(1, rush_ipc::MAX_SIDE);
    let size = if b.abs() < 1e-4 && c.abs() < 1e-4 {
        // Alinhada à grade como o buraco pintado pela página.
        (
            side((e + slot.width * sx).round() - e.round()),
            side((f + slot.height * sy).round() - f.round()),
        )
    } else {
        (
            side((slot.width * scale).ceil()),
            side((slot.height * scale).ceil()),
        )
    };
    (scale, size)
}

fn clip_rect(slot: &FrameSlot) -> Rect {
    Rect::new(
        slot.clip.x as f32,
        slot.clip.y as f32,
        slot.clip.w as f32,
        slot.clip.h as f32,
    )
}

/// `base + t · (quadro sobre base)`; ver o comentário do módulo.
/// `hole`: a página pintou o lugar de preto (quadro opaco), e não com o que há
/// atrás. `alpha`: guarda em `dst` a cobertura do resultado (quadro sem fundo).
fn mix(page: u32, c: u32, hole: bool, opaque: bool, alpha: bool) -> u32 {
    let chan = |v: u32, s: u32| (v >> s) & 0xff;
    let div = |v: u32| (v + 127) / 255;
    // As caixas novas chegam antes da página pintada com elas: cor onde só
    // cabia preto é a pintura anterior, sem buraco.
    let top = [16, 8, 0].map(|s| chan(page, s)).into_iter().max();
    let hole = hole && top.unwrap_or(0) + (page >> 24) <= 257;
    // Num quadro sem fundo próprio, o byte alto da página é a cobertura
    // dela; a transparência do que está por cima conta como total.
    let (t, page_a) = if hole || !alpha {
        (page >> 24, 255)
    } else {
        (255, page >> 24)
    };
    if t == 0 {
        return if alpha { page | 0xff00_0000 } else { page };
    }
    let ca = if opaque { 255 } else { c >> 24 };
    let mut out = 0;
    for s in [16, 8, 0] {
        let v = if hole {
            chan(page, s) + div(t * chan(c, s))
        } else {
            let keep = 255 - div(t * ca);
            div(chan(page, s) * keep) + div(t * chan(c, s))
        };
        out |= v.min(255) << s;
    }
    let a = if !alpha {
        0
    } else if hole {
        255
    } else {
        ca + div(page_a * (255 - ca))
    };
    out | a << 24
}

/// Amostra bilinear de `c` no ponto (px do quadro, centro em +0,5).
fn sample(c: &Content, x: f32, y: f32) -> Option<u32> {
    let (w, h) = (c.size.0 as i32, c.size.1 as i32);
    // Um px de folga: na borda, quem apara é a cobertura do buraco.
    if x < -1.0 || y < -1.0 || x >= w as f32 + 1.0 || y >= h as f32 + 1.0 {
        return None;
    }
    let (fx, fy) = (x - 0.5, y - 0.5);
    let (x0, y0) = (fx.floor(), fy.floor());
    let (tx, ty) = (fx - x0, fy - y0);
    let at = |dx: i32, dy: i32| {
        let px = (x0 as i32 + dx).clamp(0, w - 1) as usize;
        let py = (y0 as i32 + dy).clamp(0, h - 1) as usize;
        c.px[py * w as usize + px]
    };
    let (p00, p10, p01, p11) = (at(0, 0), at(1, 0), at(0, 1), at(1, 1));
    let mut out = 0;
    for s in [24, 16, 8, 0] {
        let v = |p: u32| ((p >> s) & 0xff) as f32;
        let top = v(p00) + (v(p10) - v(p00)) * tx;
        let bot = v(p01) + (v(p11) - v(p01)) * tx;
        out |= ((top + (bot - top) * ty).round() as u32).min(255) << s;
    }
    Some(out)
}

/// Compõe um quadro sobre `dst`: a parte de `slot` dentro de `region` (px da
/// página). `page`: os pixels da página (com o buraco no byte alto).
/// `origin`: onde a página está em `dst`.
#[allow(clippy::too_many_arguments)]
fn blend(
    dst: &mut [u32],
    dst_w: usize,
    origin: (i32, i32),
    page: &[u32],
    page_w: usize,
    region: Rect,
    slot: &FrameSlot,
    scale: f32,
    c: &Content,
    alpha: bool,
) {
    let r = clip_rect(slot).intersect(&region);
    if r.w <= 0.0 || r.h <= 0.0 || c.px.len() < c.size.0 as usize * c.size.1 as usize {
        return;
    }
    let (x0, y0) = (r.x.floor() as i32, r.y.floor() as i32);
    let (x1, y1) = (r.right().ceil() as i32, r.bottom().ceil() as i32);
    let m = to_parent(slot, scale);
    let plain = (m[0] - 1.0).abs() < 2e-3
        && (m[3] - 1.0).abs() < 2e-3
        && m[1].abs() < 1e-4
        && m[2].abs() < 1e-4;
    let inv = invert(&m);
    let (ox, oy) = (m[4].round() as i32, m[5].round() as i32);
    let dst_h = dst.len() / dst_w.max(1);
    for y in y0.max(0)..y1 {
        let dy = y + origin.1;
        if dy < 0 || dy as usize >= dst_h || (y as usize + 1) * page_w > page.len() {
            continue;
        }
        for x in x0.max(0)..x1.min(page_w as i32) {
            let dx = x + origin.0;
            if dx < 0 || dx as usize >= dst_w {
                continue;
            }
            let v = if plain {
                let (cx, cy) = (x - ox, y - oy);
                let inside = cx >= 0 && cy >= 0 && (cx as u32) < c.size.0 && (cy as u32) < c.size.1;
                inside.then(|| c.px[cy as usize * c.size.0 as usize + cx as usize])
            } else {
                inv.and_then(|i| {
                    let (cx, cy) = apply(&i, x as f32 + 0.5, y as f32 + 0.5);
                    sample(c, cx, cy)
                })
            };
            if let Some(v) = v {
                let p = page[y as usize * page_w + x as usize];
                dst[dy as usize * dst_w + dx as usize] = mix(p, v, slot.opaque, c.opaque, alpha);
            }
        }
    }
}

/// A entrada `seq` que esperava a resposta de quem está embaixo do ponteiro.
/// As mais velhas, sem resposta, saem da fila.
fn take_pending(queue: &mut VecDeque<(u64, InputEvent)>, seq: u64) -> Option<InputEvent> {
    while queue.front().is_some_and(|(s, _)| *s <= seq) {
        // Duas entradas podem ter o mesmo número (o movimento que começou um
        // arrasto e a pergunta dele): as respostas vêm na mesma ordem.
        match queue.pop_front() {
            Some((s, e)) if s == seq => return Some(e),
            _ => {}
        }
    }
    None
}

fn event_at(ev: &InputEvent, nx: f32, ny: f32) -> InputEvent {
    let mut ev = ev.clone();
    match &mut ev {
        InputEvent::MouseMove { x, y }
        | InputEvent::Click { x, y, .. }
        | InputEvent::MouseDown { x, y, .. }
        | InputEvent::MouseUp { x, y, .. }
        | InputEvent::Drag(DragIn::Over(DragOver { x, y, .. })) => (*x, *y) = (nx, ny),
        _ => {}
    }
    ev
}

fn point_of(ev: &InputEvent) -> Option<(f32, f32)> {
    match ev {
        InputEvent::MouseMove { x, y }
        | InputEvent::Click { x, y, .. }
        | InputEvent::MouseDown { x, y, .. }
        | InputEvent::MouseUp { x, y, .. }
        | InputEvent::Drag(DragIn::Over(DragOver { x, y, .. })) => Some((*x, *y)),
        _ => None,
    }
}

impl Frames {
    /// Documento novo na página de cima (ou processo novo): todos os
    /// quadros acabam. Chamado antes de entregar o documento.
    pub fn reset(&mut self, url: &str, headers: &[(String, String)]) {
        let num = self.root.num + 1;
        *self = Frames {
            next_id: self.next_id,
            next_nav: self.next_nav,
            seq: self.seq,
            root_scale: self.root_scale,
            visible: self.visible,
            ..Frames::default()
        };
        self.root = Doc {
            num,
            url: url.to_string(),
            origin: origin_of(url),
            policy: Policy::from_headers(headers),
            referrer: host::referrer_of(headers),
            owner: String::new(),
            live: false,
        };
    }

    /// Os quadros que o documento novo abrir vêm da rede, e não do que está
    /// guardado, até todos carregarem.
    pub fn load_fresh(&mut self) {
        self.fresh = true;
    }

    /// O renderer da aba está com o documento novo.
    pub fn root_committed(&mut self) {
        self.root.live = true;
    }

    /// Endereço da página de cima (`pushState`).
    pub fn root_url(&mut self, root: &Host, url: &str) {
        self.root.url = url.to_string();
        self.send_tree(root);
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Algum quadro ainda carregando.
    pub fn busy(&self) -> bool {
        self.nodes.values().any(|n| n.loading)
    }

    /// Os processos dos quadros.
    pub fn hosts(&self) -> impl Iterator<Item = &Host> {
        self.nodes.values().filter_map(|n| n.host.as_ref())
    }

    pub fn host(&self, hid: u64) -> Option<&Host> {
        self.hosts().find(|h| h.id == hid)
    }

    /// Memória residente e privada dos processos dos quadros.
    pub fn memory(&self) -> (u64, u64) {
        self.hosts()
            .filter_map(Host::memory)
            .fold((0, 0), |a, m| (a.0 + m.working_set, a.1 + m.private))
    }

    /// Algum quadro tocando som.
    pub fn audible(&self) -> bool {
        self.hosts().any(|h| h.audio().audible())
    }

    /// A aba foi para a frente (`true`) ou para trás: os processos soltam
    /// layout e pixels, como o da página.
    pub fn set_visible(&mut self, on: bool) {
        if self.visible == on {
            return;
        }
        self.visible = on;
        if on {
            self.place_all();
            return;
        }
        for n in self.nodes.values_mut() {
            if let Some(h) = n.host.as_mut() {
                h.hide();
            }
            n.shown = false;
            n.painted = false;
            n.size = (0, 0);
            n.px = Vec::new();
            n.flat = Vec::new();
        }
    }

    /// Com a captura de tela aberta, os quadros fora da tela também
    /// desenham (a página inteira pode ser pedida).
    pub fn paint_all(&mut self, on: bool) {
        if self.all != on {
            self.all = on;
            self.place_all();
        }
    }

    fn place_all(&mut self) {
        let ids: Vec<u32> = self.nodes.keys().copied().collect();
        for id in ids {
            self.place(id);
        }
    }

    // ------------------------------------------------------------- árvore

    fn child(&self, parent: u32, elem: u32) -> Option<u32> {
        self.nodes
            .iter()
            .find(|(_, n)| n.parent == parent && n.elem == elem)
            .map(|(id, _)| *id)
    }

    fn children(&self, parent: u32) -> Vec<u32> {
        self.nodes
            .iter()
            .filter(|(_, n)| n.parent == parent)
            .map(|(id, _)| *id)
            .collect()
    }

    fn doc(&self, id: u32) -> Option<&Doc> {
        if id == ROOT_FRAME {
            Some(&self.root)
        } else {
            self.nodes.get(&id).map(|n| &n.doc)
        }
    }

    /// Do pai ao topo.
    fn ancestors(&self, id: u32) -> Vec<u32> {
        let mut out = Vec::new();
        let mut cur = id;
        while let Some(n) = self.nodes.get(&cur) {
            cur = n.parent;
            out.push(cur);
        }
        out
    }

    fn within(&self, id: u32, of: u32) -> bool {
        id == of || self.ancestors(id).contains(&of)
    }

    fn slots(&self, id: u32) -> &[FrameSlot] {
        if id == ROOT_FRAME {
            &self.root_slots
        } else {
            self.nodes.get(&id).map_or(&[], |n| &n.slots)
        }
    }

    fn slot(&self, id: u32) -> Option<&FrameSlot> {
        let n = self.nodes.get(&id)?;
        self.slots(n.parent).iter().find(|s| s.node == n.elem)
    }

    fn scale(&self, id: u32) -> f32 {
        if id == ROOT_FRAME {
            self.root_scale
        } else {
            self.nodes.get(&id).map_or(1.0, |n| n.scale)
        }
    }

    fn send(&self, root: &Host, id: u32, m: FrameIn) {
        let m = ToRenderer::Frames(m);
        if id == ROOT_FRAME {
            root.send(&m);
        } else if let Some(h) = self.nodes.get(&id).and_then(|n| n.host.as_ref()) {
            h.send(&m);
        }
    }

    /// Manda a árvore a cada processo, com o que ele pode ver.
    fn send_tree(&self, root: &Host) {
        if self.nodes.is_empty() {
            return;
        }
        let all: Vec<u32> = std::iter::once(ROOT_FRAME)
            .chain(self.nodes.keys().copied())
            .collect();
        for &viewer in &all {
            if self.doc(viewer).map_or(true, |d| d.num == 0) {
                continue;
            }
            let mine = self.doc(viewer).and_then(|d| d.origin.clone());
            let list = all
                .iter()
                .filter_map(|&id| {
                    let n = self.nodes.get(&id);
                    let d = self.doc(id)?;
                    let same = mine.is_some() && mine == d.origin;
                    Some(FrameInfo {
                        id,
                        parent: n.map_or(0, |n| n.parent),
                        node: n.filter(|n| n.parent == viewer).map_or(0, |n| n.elem),
                        doc: d.num,
                        name: n.map_or_else(String::new, |n| n.name.clone()),
                        url: same.then(|| d.url.clone()),
                    })
                })
                .collect();
            self.send(root, viewer, FrameIn::Tree(list));
        }
    }

    /// Tira um quadro e os de dentro dele. Devolve a área que ocupava.
    fn remove(&mut self, id: u32, out: &mut Vec<Effect>) {
        if let Some(r) = self.whole(id) {
            out.push(Effect::Damage(r));
        }
        for c in self.children(id) {
            self.remove(c, out);
        }
        self.touch(id);
        self.drag_gone(id);
        if let Some(n) = self.nodes.remove(&id) {
            if let Some(h) = &n.host {
                out.push(Effect::HostGone(h.id));
            }
        }
        for f in [&mut self.focus, &mut self.hover] {
            if *f == id {
                *f = ROOT_FRAME;
            }
        }
        if self.capture == Some(id) {
            self.capture = None;
        }
    }

    // ----------------------------------------------------------- carregar

    /// Documento de fora que decide o contexto (cookies, armazenamento) de
    /// `url` no quadro `id`: o topo. Se o topo é do mesmo site mas há outro
    /// no caminho (A > B > A), é esse outro: o quadro está em mãos alheias.
    fn context(&self, id: u32, url: &str) -> String {
        let site = site_of(url);
        std::iter::once(&self.root)
            .chain(self.ancestors(id).into_iter().filter_map(|a| self.doc(a)))
            .find(|d| site_of(&d.url) != site)
            .unwrap_or(&self.root)
            .url
            .clone()
    }

    fn open(&mut self, env: &Env, root: &Host, parent: u32, open: FrameOut) -> Vec<Effect> {
        let mut out = Vec::new();
        let FrameOut::Open {
            node,
            gen,
            name,
            source,
            sandbox,
            allow,
            referrer_policy,
        } = open
        else {
            return out;
        };
        let outer = self.nodes.get(&parent).map_or(Allowed::ALL, |n| n.allowed);
        let granted = sandbox
            .as_deref()
            .map_or(Allowed::ALL, Allowed::parse)
            .and(outer);
        let id = match self.child(parent, node) {
            Some(id) => id,
            None => {
                let depth = self.ancestors(parent).len() + 1;
                if self.nodes.len() >= MAX_FRAMES || depth > MAX_DEPTH {
                    log(|| format!("teto de quadros: {node} fica vazio"));
                    self.send(root, parent, FrameIn::Loaded { node, gen });
                    return out;
                }
                let id = self.next_id;
                self.next_id += 1;
                self.nodes.insert(
                    id,
                    Node {
                        parent,
                        elem: node,
                        gen,
                        name: String::new(),
                        granted,
                        allowed: granted,
                        allow: String::new(),
                        referrer: String::new(),
                        nav: 0,
                        loading: false,
                        failed: false,
                        host: None,
                        shown: false,
                        js: true,
                        doc: Doc::default(),
                        px: Vec::new(),
                        size: (0, 0),
                        scale: 1.0,
                        painted: false,
                        opaque: false,
                        scroll: (0.0, 0.0),
                        videos: Vec::new(),
                        slots: Vec::new(),
                        capture_slots: Vec::new(),
                        flat: Vec::new(),
                        dirty: false,
                        pending: VecDeque::new(),
                    },
                );
                id
            }
        };
        if let Some(n) = self.nodes.get_mut(&id) {
            n.gen = gen;
            n.name = name;
            n.granted = granted;
            n.allow = allow;
        }
        self.load(
            env,
            root,
            id,
            parent,
            source,
            None,
            Referrer::from_code(referrer_policy),
            &mut out,
        );
        out
    }

    /// Leva o quadro `id` a um endereço pedido pelo documento `from`.
    #[allow(clippy::too_many_arguments)]
    fn load(
        &mut self,
        env: &Env,
        root: &Host,
        id: u32,
        from: u32,
        source: FrameSource,
        post: Option<PostBody>,
        referrer: Option<Referrer>,
        out: &mut Vec<Effect>,
    ) {
        let nav = self.next_nav;
        self.next_nav += 1;
        let url = match &source {
            FrameSource::Url(u) | FrameSource::Inline { url: u, .. } => u.clone(),
        };
        let asker = self.doc(from).cloned().unwrap_or_default();
        let mut blocked = own_address(&source).and_then(|()| self.refuse(id, &url, &asker));
        let mut source = source;
        if matches!(&source, FrameSource::Url(u) if u.starts_with("data:")) {
            match data_document(&url) {
                Ok(s) => source = s,
                Err(e) => blocked = blocked.and(Err(e)),
            }
        }
        let context = self.context(id, &url);
        let Some(n) = self.nodes.get_mut(&id) else {
            return;
        };
        n.nav = nav;
        n.loading = true;
        let policy = referrer.or(asker.referrer).unwrap_or_default();
        n.referrer = match url.as_str() {
            _ if policy == Referrer::NoReferrer => String::new(),
            "about:blank" | "about:srcdoc" => asker.url.clone(),
            u => rush_net::referrer_for(&asker.url, u, policy),
        };
        let js = n.granted.has(Allowed::SCRIPTS);
        let downloads = n.granted.has(Allowed::DOWNLOADS);
        if let Err(why) = blocked {
            log(|| format!("quadro {id}: {why}"));
            self.commit(env, root, id, nav, &url, Err(why), out);
            return;
        }
        // Anúncio: o lugar fica vazio, sem processo nenhum. Com as listas
        // ainda a caminho, quem espera é a thread da busca, não a janela.
        // A primeira parte é a página de cima; se ela é local, quem pediu.
        let first = match is_http(&self.root.url) {
            true => self.root.url.clone(),
            false => asker.url.clone(),
        };
        let (known, tab) = (adblock::ready(), root.id);
        let ad = move |url: &str| adblock::check(tab, Some(&first), url, rush_filter::Kind::Frame);
        if known && is_http(&url) && ad(&url).is_err() {
            self.vacate(root, id, &url, None, out);
            return;
        }
        let Some(n) = self.nodes.get_mut(&id) else {
            return;
        };
        let inline = match source {
            FrameSource::Inline {
                url,
                content_type,
                body,
            } => Some((url, content_type, body)),
            FrameSource::Url(u) if u == "about:blank" => {
                Some((u, "text/html".to_string(), Vec::new()))
            }
            FrameSource::Url(_) => None,
        };
        if let Some((url, content_type, body)) = inline {
            let told = asker
                .referrer
                .map(|p| ("referrer-policy".to_string(), p.name().to_string()));
            let doc = NavFetch {
                resource: Resource {
                    url: url.clone(),
                    status: 200,
                    content_type,
                    body,
                },
                attachment: false,
                // A política de quem o fez vale para ele.
                headers: asker
                    .policy
                    .iter()
                    .map(|(report_only, p)| (csp_header(*report_only).into(), p.clone()))
                    .chain(told)
                    .collect(),
            };
            // `blob:`, `srcdoc` e `about:blank` têm a origem de quem os fez.
            if let Some(n) = self.nodes.get_mut(&id) {
                n.doc.origin = asker.origin.clone();
                n.doc.owner = asker.base().to_string();
            }
            self.commit(env, root, id, nav, &url, Ok(doc), out);
            return;
        }
        // Processo já em paralelo com a busca, como numa aba.
        if n.host.is_none() {
            n.js = js;
            n.host = new_host(env, root, js);
            n.shown = false;
        }
        let mut req = Request::get(&url);
        req.destination = Destination::Iframe;
        req.mode = RequestMode::Navigate;
        req.credentials = Credentials::Include;
        req.origin = Some(asker.origin.clone().unwrap_or_else(|| "null".into()));
        req.referrer = is_http(&asker.url).then(|| asker.url.clone());
        req.asker.referrer = Some(policy);
        req.top_site = Some(context);
        if self.fresh {
            req.cache = rush_engine::CacheMode::Reload;
        }
        if let Some(p) = post {
            req.method = "POST".into();
            req.headers.push(("content-type".into(), p.content_type));
            req.body = Some(p.body);
        }
        let loader = env.loader.clone();
        let sink = env.sink.clone();
        let tab = root.id;
        let _ = std::thread::Builder::new()
            .name("rush-frame-nav".into())
            .spawn(move || {
                let mut downloading = false;
                let at = url.clone();
                let send = |result| {
                    sink(
                        tab,
                        HostEvent::FrameDoc(Box::new(Fetched {
                            frame: id,
                            nav,
                            url: at.clone(),
                            result,
                        })),
                    )
                };
                // Virou download: o quadro não espera o arquivo.
                let mut early = |f| {
                    downloading = true;
                    send(Ok(f));
                };
                let result = if is_http(&url) {
                    match known {
                        true => Ok(()),
                        // Já contou: segue sem a regra.
                        false => ad(&url).map_err(|_| adblock::BLOCKED.to_string()),
                    }
                    .and_then(|()| {
                        host::fetch_navigation(&loader, &req, false, downloads, &mut early)
                    })
                } else {
                    host::fetch_document(&loader, &url).map(|resource| NavFetch {
                        resource,
                        attachment: false,
                        headers: Vec::new(),
                    })
                };
                if !downloading {
                    send(result);
                }
            });
    }

    /// O quadro fica sem processo, vazio e transparente, e para a página ele
    /// carregou: o bloqueador recusou o documento ou, com `here`, ele mora na
    /// própria página (ver [`Frames::inside`]).
    fn vacate(
        &mut self,
        root: &Host,
        id: u32,
        url: &str,
        here: Option<String>,
        out: &mut Vec<Effect>,
    ) {
        self.drag_gone(id);
        for c in self.children(id) {
            self.remove(c, out);
        }
        let Some(n) = self.nodes.get_mut(&id) else {
            return;
        };
        if let Some(h) = n.host.take() {
            out.push(Effect::HostGone(h.id));
        }
        n.doc = Doc {
            num: n.doc.num + 1,
            url: url.to_string(),
            origin: here.as_ref().and_then(|_| origin_of(url)),
            ..Doc::default()
        };
        (n.loading, n.failed, n.painted, n.opaque) = (false, false, false, false);
        n.px = Vec::new();
        n.size = (0, 0);
        n.videos.clear();
        n.slots.clear();
        n.pending.clear();
        let (parent, node, gen) = (n.parent, n.elem, n.gen);
        let opaque = false;
        self.send(root, parent, FrameIn::Opaque { node, opaque });
        if here.is_some() {
            self.send_tree(root);
        }
        if let Some(html) = here {
            let url = url.to_string();
            self.send(
                root,
                parent,
                FrameIn::Here {
                    node,
                    gen,
                    url,
                    html,
                },
            );
            self.send(root, parent, FrameIn::Loaded { node, gen });
            return;
        }
        self.send(root, parent, FrameIn::Loaded { node, gen });
        self.send_tree(root);
    }

    /// Regras de fora, antes de buscar: esquema, `frame-src` e conteúdo
    /// misto.
    fn refuse(&self, id: u32, url: &str, asker: &Doc) -> Result<(), String> {
        let scheme = url.split(':').next().unwrap_or("").to_ascii_lowercase();
        let parent = self
            .nodes
            .get(&id)
            .and_then(|n| self.doc(n.parent))
            .cloned()
            .unwrap_or_default();
        match scheme.as_str() {
            "http" | "https" | "data" | "blob" => {}
            "about" if url == "about:blank" || url == "about:srcdoc" => return Ok(()),
            // Arquivos, só dentro de uma página que já é um arquivo.
            "file" if parent.url.starts_with("file:") && asker.url.starts_with("file:") => {}
            _ => return Err(format!("endereço que não abre num quadro: {scheme}:")),
        }
        let secure_out = std::iter::once(&self.root)
            .chain(self.ancestors(id).into_iter().filter_map(|a| self.doc(a)))
            .any(|d| d.url.starts_with("https:"));
        if scheme == "http" && secure_out && !policy::is_local(url) {
            return Err("conteúdo sem segurança (http) numa página segura".into());
        }
        self.frame_src(&parent, url)
    }

    /// `frame-src` da página de fora deixa `url`?
    fn frame_src(&self, parent: &Doc, url: &str) -> Result<(), String> {
        if rush_net::csp::allows_frame(&parent.policy, url, parent.base()) {
            Ok(())
        } else {
            Err(
                "a política de segurança (frame-src) desta página não deixa mostrar o quadro"
                    .into(),
            )
        }
    }

    /// O documento de um quadro chegou.
    pub fn on_fetched(&mut self, env: &Env, root: &Host, f: Fetched) -> Vec<Effect> {
        let mut out = Vec::new();
        let Some(n) = self.nodes.get_mut(&f.frame) else {
            return out;
        };
        if n.nav != f.nav {
            return out;
        }
        let quiet = match &f.result {
            // Virou download, ou "sem conteúdo": o quadro fica como está.
            Ok(r) => r.attachment || matches!(r.resource.status, 204 | 205),
            Err(_) => false,
        };
        if quiet {
            n.loading = false;
            let (parent, node, gen) = (n.parent, n.elem, n.gen);
            self.send(root, parent, FrameIn::Loaded { node, gen });
            return out;
        }
        // Um redirecionamento levou a um endereço bloqueado.
        if let Some(rule) = f
            .result
            .as_ref()
            .err()
            .and_then(|e| e.strip_prefix(adblock::BLOCKED))
        {
            if !rule.is_empty() {
                adblock::count(root.id, &f.url, rule);
            }
            self.vacate(root, f.frame, &f.url, None, &mut out);
            return out;
        }
        let checked = f.result.and_then(|r| {
            let url = &r.resource.url;
            if is_http(url) {
                self.frame_ok(f.frame, url, &r.headers)?;
            }
            Ok(r)
        });
        if let Some((url, html)) = checked.as_ref().ok().and_then(|r| self.inside(f.frame, r)) {
            self.vacate(root, f.frame, &url, Some(html), &mut out);
            return out;
        }
        self.commit(env, root, f.frame, f.nav, &f.url, checked, &mut out);
        out
    }

    /// O documento pode morar na página de fora? Só o da mesma origem dela
    /// (que já o leria com um `fetch`) e sem nada que rode ou apareça.
    /// Páginas de login e de pagamento usam quadros assim e entram neles por
    /// `contentWindow`, o que não dá para fazer noutro processo.
    fn inside(&self, id: u32, r: &NavFetch) -> Option<(String, String)> {
        let n = self.nodes.get(&id)?;
        let url = &r.resource.url;
        let outer = self.doc(n.parent)?;
        let same = is_http(url)
            && n.granted.has(Allowed::SAME_ORIGIN)
            && outer.origin.is_some()
            && outer.origin == origin_of(url);
        let kind = r.resource.content_type.to_ascii_lowercase();
        let policy = header_all(&r.headers, "content-security-policy");
        if !same
            || !kind.trim_start().starts_with("text/html")
            || r.resource.body.len() > MAX_HERE
            || policy.iter().any(|p| p.contains("sandbox"))
        {
            return None;
        }
        let html = std::str::from_utf8(&r.resource.body).ok()?;
        blank_document(html).then(|| (url.clone(), html.to_string()))
    }

    /// Regras do próprio documento e do endereço final.
    fn frame_ok(&self, id: u32, url: &str, headers: &[(String, String)]) -> Result<(), String> {
        let ancestors: Vec<String> = self
            .ancestors(id)
            .into_iter()
            .filter_map(|a| self.doc(a))
            // Um documento de origem opaca não casa com fonte nenhuma.
            .map(|d| match d.origin {
                Some(_) => d.url.clone(),
                None => "null".into(),
            })
            .collect();
        rush_net::csp::may_embed(
            url,
            &header_all(headers, "content-security-policy"),
            &header_all(headers, "x-frame-options"),
            &ancestors,
        )?;
        self.refuse(id, url, &Doc::default())
    }

    /// Entrega o documento (ou o aviso de erro) ao processo do quadro.
    #[allow(clippy::too_many_arguments)]
    fn commit(
        &mut self,
        env: &Env,
        root: &Host,
        id: u32,
        nav: u64,
        url: &str,
        res: Result<NavFetch, String>,
        out: &mut Vec<Effect>,
    ) {
        for c in self.children(id) {
            self.remove(c, out);
        }
        self.drag_gone(id);
        let ancestors = self
            .ancestors(id)
            .into_iter()
            .filter_map(|a| self.doc(a))
            .map(|d| d.origin.clone().unwrap_or_else(|| "null".into()))
            .collect();
        let failed = res.is_err();
        let (final_url, headers, res) = match res {
            Ok(r) => (r.resource.url.clone(), r.headers, Ok(r.resource)),
            Err(e) => (url.to_string(), Vec::new(), Err(e)),
        };
        let context = self.context(id, &final_url);
        let Some(n) = self.nodes.get_mut(&id) else {
            return;
        };
        let policy = Policy::from_headers(&headers);
        let mut allowed = n.granted;
        let strict = policy.iter().filter(|(report_only, _)| !report_only);
        for p in strict.flat_map(|(_, h)| h.split(',')) {
            if let Some(s) = rush_net::csp::Csp::parse(p).sandbox() {
                allowed = allowed.and(Allowed::parse(&s));
            }
        }
        // O aviso do navegador não tem origem nem script do site.
        let scheme = final_url.split(':').next().unwrap_or("");
        let origin = if failed || !allowed.has(Allowed::SAME_ORIGIN) || scheme == "data" {
            None
        } else if matches!(scheme, "blob" | "about") {
            n.doc.origin.clone()
        } else {
            origin_of(&final_url)
        };
        let js = failed || allowed.has(Allowed::SCRIPTS);
        // O processo só continua se o documento novo é da mesma origem do
        // anterior (ou se ainda não mostrou nenhum).
        let keep = n.host.as_ref().is_some_and(Host::alive)
            && n.js == js
            && (n.doc.num == 0 || (origin.is_some() && origin == n.doc.origin && !n.failed));
        if !keep {
            if let Some(h) = n.host.take() {
                out.push(Effect::HostGone(h.id));
            }
            // Os pixels do anterior ficam até o novo pintar.
            n.js = js;
            n.host = new_host(env, root, js);
            n.shown = false;
        }
        let owner = match scheme {
            "blob" | "about" | "data" if !failed => std::mem::take(&mut n.doc.owner),
            _ => String::new(),
        };
        n.allowed = allowed;
        n.failed = failed;
        n.doc = Doc {
            num: n.doc.num + 1,
            url: final_url,
            origin: origin.clone(),
            policy,
            referrer: host::referrer_of(&headers),
            owner: owner.clone(),
            live: false,
        };
        n.videos.clear();
        n.slots.clear();
        n.pending.clear();
        n.scroll = (0.0, 0.0);
        n.nav = nav;
        let (parent, node, gen, opaque) = (n.parent, n.elem, n.gen, n.opaque);
        let Some(h) = n.host.as_mut() else {
            n.loading = false;
            self.send(root, parent, FrameIn::Loaded { node, gen });
            return;
        };
        adblock::frame_of(h.id, root.id, &self.root.url);
        h.set_frame(FrameLock {
            origin: origin.clone(),
            context,
        });
        h.send(&ToRenderer::Frames(FrameIn::Context(FrameContext {
            id,
            name: n.name.clone(),
            allowed,
            opaque_origin: origin.is_none(),
            ancestors,
            referrer: n.referrer.clone(),
        })));
        // A árvore vai antes do documento: os scripts dele já leem `parent`.
        self.send_tree(root);
        if let Some(h) = self.nodes.get_mut(&id).and_then(|n| n.host.as_mut()) {
            h.protect(&headers, owner);
            h.set_fresh(self.fresh);
            h.commit(nav, url, res);
        }
        self.send(root, parent, FrameIn::Opaque { node, opaque });
        self.place(id);
    }

    /// Dá ao processo do quadro o tamanho da caixa dele (sem superfície se
    /// está fora da tela).
    fn place(&mut self, id: u32) {
        let slot = self.slot(id).cloned();
        let (visible, all) = (self.visible, self.all);
        let Some(n) = self.nodes.get_mut(&id) else {
            return;
        };
        let Some(h) = n.host.as_mut() else { return };
        if visible && !n.shown {
            n.shown = true;
            h.appear();
        }
        let Some(slot) = slot else {
            // Sem caixa (`display: none`): roda, mas não desenha.
            h.park(Viewport {
                width: 0.0,
                height: 0.0,
                scale: n.scale,
            });
            n.painted = false;
            return;
        };
        let (scale, size) = surface_of(&slot);
        n.scale = scale;
        let view = Viewport {
            width: slot.width,
            height: slot.height,
            scale,
        };
        if !visible || (!all && (slot.clip.w == 0 || slot.clip.h == 0)) {
            h.park(view);
            return;
        }
        if n.size != size {
            n.size = size;
            n.px = vec![0; size.0 as usize * size.1 as usize];
            n.painted = false;
            n.dirty = true;
        }
        h.resize(view, size);
    }

    // -------------------------------------------------------- mensagens

    /// Mensagem de quadros vinda do documento `from` (a página de cima ou
    /// um quadro).
    fn on_out(&mut self, env: &Env, root: &Host, from: u32, m: FrameOut) -> Vec<Effect> {
        let mut out = Vec::new();
        // Restos do documento anterior do mesmo processo.
        if !self.doc(from).is_some_and(|d| d.live) {
            return out;
        }
        match m {
            FrameOut::Open { .. } => return self.open(env, root, from, m),
            FrameOut::Renamed { node, name } => {
                if let Some(n) = self
                    .child(from, node)
                    .and_then(|id| self.nodes.get_mut(&id))
                {
                    n.name = name;
                    self.send_tree(root);
                }
            }
            FrameOut::Close(node) => {
                if let Some(id) = self.child(from, node) {
                    self.remove(id, &mut out);
                    self.send_tree(root);
                }
            }
            FrameOut::Layout {
                opaque,
                capture,
                slots,
            } => self.on_layout(root, from, opaque, capture, slots, &mut out),
            FrameOut::Post {
                to,
                target_origin,
                data,
            } => self.on_post(root, from, to, &target_origin, data),
            FrameOut::Port { to, doc, data } => {
                let Some(mine) = self.doc(from).map(|d| d.num) else {
                    return out;
                };
                if self.doc(to).is_some_and(|d| d.num == doc) {
                    let m = FrameIn::Port {
                        from,
                        doc: mine,
                        data,
                    };
                    self.send(root, to, m);
                }
            }
            FrameOut::Target { seq, node } => self.on_target(root, from, seq, node, &mut out),
            FrameOut::WheelUnused(w) => {
                if self.within(self.hover, from) {
                    if let Some(p) = self.nodes.get(&from).map(|n| n.parent) {
                        self.send(root, p, FrameIn::Wheel(w));
                    }
                }
            }
            FrameOut::Navigate {
                to,
                url,
                replace,
                post,
                gesture: _,
            } => self.on_navigate(env, root, from, to, url, replace, post, &mut out),
            FrameOut::Focus { node, enter } => {
                if from != ROOT_FRAME && !self.within(self.focus, from) {
                    return out;
                }
                let target = if node == 0 {
                    Some(from)
                } else {
                    self.child(from, node)
                };
                if let Some(id) = target {
                    self.set_focus(root, id);
                    if let (Some(back), true) = (enter, id != from) {
                        self.send(root, id, FrameIn::Focus(FocusMove::Enter { back }));
                    }
                }
            }
            FrameOut::TabOut { back } => {
                if self.focus == from {
                    if let Some((p, elem)) = self.nodes.get(&from).map(|n| (n.parent, n.elem)) {
                        self.set_focus(root, p);
                        let m = FocusMove::After { node: elem, back };
                        self.send(root, p, FrameIn::Focus(m));
                    }
                }
            }
            FrameOut::WindowLoad { nav } => {
                if let Some(n) = self.nodes.get_mut(&from) {
                    if n.nav == nav {
                        n.loading = false;
                        if let Some(h) = &n.host {
                            h.set_fresh(false);
                        }
                        let (parent, node, gen) = (n.parent, n.elem, n.gen);
                        self.send(root, parent, FrameIn::Loaded { node, gen });
                        self.fresh &= self.nodes.values().any(|n| n.loading);
                    }
                }
            }
        }
        out
    }

    /// Mensagem de quadros da página de cima.
    pub fn on_root(&mut self, env: &Env, root: &Host, m: FrameOut) -> Vec<Effect> {
        self.on_out(env, root, ROOT_FRAME, m)
    }

    fn on_layout(
        &mut self,
        root: &Host,
        from: u32,
        opaque: bool,
        capture: bool,
        slots: Vec<FrameSlot>,
        out: &mut Vec<Effect>,
    ) {
        if capture {
            if from == ROOT_FRAME {
                self.root_capture = slots;
            } else if let Some(n) = self.nodes.get_mut(&from) {
                n.capture_slots = slots;
                n.opaque = opaque;
            }
            return;
        }
        let kids = self.children(from);
        for &c in &kids {
            out.extend(self.whole(c).map(Effect::Damage));
        }
        if from == ROOT_FRAME {
            self.root_slots = slots;
        } else if let Some(n) = self.nodes.get_mut(&from) {
            n.slots = slots;
            n.dirty = true;
            if std::mem::replace(&mut n.opaque, opaque) != opaque {
                // A página de fora pinta o lugar conforme o fundo daqui.
                let (parent, node) = (n.parent, n.elem);
                self.send(root, parent, FrameIn::Opaque { node, opaque });
            }
        }
        for c in kids {
            self.place(c);
            out.extend(self.whole(c).map(Effect::Damage));
        }
    }

    fn on_post(&self, root: &Host, from: u32, to: FrameRef, target_origin: &str, data: String) {
        let Some(me) = self.doc(from) else { return };
        let to = match to {
            FrameRef::Id(i) => i,
            FrameRef::Node(n) => match self.child(from, n) {
                Some(id) => id,
                None => return,
            },
        };
        let Some(d) = self.doc(to).filter(|d| d.num > 0) else {
            return;
        };
        let ok = match target_origin {
            "*" => true,
            "/" => me.origin.is_some() && me.origin == d.origin,
            o => d.origin.is_some() && origin_of(o) == d.origin,
        };
        if !ok {
            log(|| format!("postMessage recusada: {target_origin} não é a origem do quadro {to}"));
            return;
        }
        let m = FrameIn::Message(FrameMessage {
            from,
            doc: me.num,
            origin: me.origin.clone().unwrap_or_else(|| "null".into()),
            data,
        });
        self.send(root, to, m);
    }

    #[allow(clippy::too_many_arguments)]
    fn on_navigate(
        &mut self,
        env: &Env,
        root: &Host,
        from: u32,
        to: FrameRef,
        url: String,
        replace: bool,
        post: Option<PostBody>,
        out: &mut Vec<Effect>,
    ) {
        let to = match to {
            FrameRef::Id(i) => i,
            FrameRef::Node(n) => match self.child(from, n) {
                Some(id) => id,
                None => return,
            },
        };
        let Some(me) = self.doc(from).cloned() else {
            return;
        };
        let rights = self.nodes.get(&from).map_or(Allowed::ALL, |n| n.allowed);
        if post.is_some() && !rights.has(Allowed::FORMS) {
            return;
        }
        // Um link de outro programa não navega ninguém: vira uma pergunta,
        // em nome de quem pediu.
        if crate::external::parse(&url).is_some() {
            let host = match from {
                ROOT_FRAME => Some(root.id),
                _ => self
                    .nodes
                    .get(&from)
                    .and_then(|n| n.host.as_ref())
                    .map(|h| h.id),
            };
            if let Some(h) = host.filter(|_| leads_out(rights)) {
                let disposition = Disposition::Current;
                out.push(Effect::Ask(h, ToBrowser::Open { url, disposition }));
            }
            return;
        }
        if to == ROOT_FRAME {
            if from != ROOT_FRAME {
                // Um quadro só leva a página embora se é do mesmo site dela
                // (os resultados do DuckDuckGo abrem assim) ou se a pessoa
                // acabou de agir nele, e se o `sandbox` deixa.
                let gesture = self
                    .nodes
                    .get(&from)
                    .and_then(|n| n.host.as_ref())
                    .is_some_and(|h| policy::activated(h.id, Some(policy::TRANSIENT)));
                let top = self.doc(ROOT_FRAME).and_then(|d| d.origin.as_ref());
                let same = top.is_some() && top == me.origin.as_ref();
                if !leads_top(rights, same, gesture) || !is_http(&url) {
                    log(|| format!("quadro {from} não pode navegar a página para {url}"));
                    return;
                }
            }
            if reaches_disk(&me.url, &url) {
                return;
            }
            out.push(Effect::NavigateTop {
                url,
                post,
                replace,
                from: (me.url, me.origin),
            });
            return;
        }
        // Quem pode: o próprio, quem está em volta, ou um documento da
        // mesma origem de alguém em volta (HTML § 7.4.2.4).
        let above = self.ancestors(to);
        let may = to == from
            || above.contains(&from)
            || (me.origin.is_some()
                && above
                    .iter()
                    .any(|a| self.doc(*a).is_some_and(|d| d.origin == me.origin)));
        if may && self.nodes.contains_key(&to) {
            let scheme = url.split(':').next().unwrap_or("");
            if !matches!(
                scheme,
                "http" | "https" | "data" | "blob" | "about" | "file"
            ) || (scheme != "http" && scheme != "https" && self.refuse(to, &url, &me).is_err())
            {
                // Endereço local ou interno: a página fica onde está.
                log(|| format!("quadro {to} não pode abrir {scheme}:"));
                return;
            }
            self.load(env, root, to, from, FrameSource::Url(url), post, None, out);
        }
    }

    /// Evento do processo de um quadro.
    pub fn on_frame(&mut self, env: &Env, root: &Host, hid: u64, ev: HostEvent) -> Vec<Effect> {
        let mut out = Vec::new();
        let Some(id) = self
            .nodes
            .iter()
            .find(|(_, n)| n.host.as_ref().is_some_and(|h| h.id == hid))
            .map(|(id, _)| *id)
        else {
            return out;
        };
        match ev {
            HostEvent::Gone(reason) => self.on_gone(env, root, id, reason, &mut out),
            HostEvent::Msg(m) => return self.on_message(env, root, id, m),
            // O `Host` já não os entrega de um quadro.
            HostEvent::Form { .. } | HostEvent::Fill { .. } => {}
            HostEvent::VideoFrame { media, image } => {
                let r = self.nodes.get_mut(&id).and_then(|n| {
                    let v = n.videos.iter_mut().find(|v| v.id == media)?;
                    v.frame = Some(image);
                    n.dirty = true;
                    Some(v.clip)
                });
                if let Some(r) = r {
                    self.touch(id);
                    out.extend(self.to_root(id, r).map(Effect::Damage));
                }
            }
            HostEvent::Audio => out.push(Effect::Audio),
            // Um quadro não pede login: nem chega a perguntar.
            HostEvent::Hung(_)
            | HostEvent::Login(_)
            | HostEvent::Frame(..)
            | HostEvent::FrameDoc(_) => {}
        }
        out
    }

    /// O processo de um quadro acabou: no lugar dele, o aviso do navegador
    /// (noutro processo). A página de fora segue.
    fn on_gone(&mut self, env: &Env, root: &Host, id: u32, reason: String, out: &mut Vec<Effect>) {
        eprintln!("rush: quadro {id}: {reason}");
        let Some(n) = self.nodes.get_mut(&id) else {
            return;
        };
        if let Some(h) = n.host.take() {
            out.push(Effect::HostGone(h.id));
        }
        if n.failed {
            // Nem o aviso abriu: fica vazio.
            n.painted = false;
            n.loading = false;
            return;
        }
        let nav = self.next_nav;
        self.next_nav += 1;
        let url = n.doc.url.clone();
        self.commit(env, root, id, nav, &url, Err(reason), out);
    }

    fn on_message(&mut self, env: &Env, root: &Host, id: u32, m: ToBrowser) -> Vec<Effect> {
        let mut out = Vec::new();
        if let ToBrowser::Open { url, .. }
        | ToBrowser::OpenWindow { url, .. }
        | ToBrowser::Download { url, .. } = &m
        {
            if self.doc(id).map_or(true, |d| reaches_disk(&d.url, url)) {
                return out;
            }
        }
        match m {
            ToBrowser::Frames(f) => return self.on_out(env, root, id, f),
            ToBrowser::Drag(d) => self.on_drag(root, id, d, &mut out),
            ToBrowser::Committed { nav, .. } => {
                if let Some(n) = self.nodes.get_mut(&id) {
                    if n.nav == nav || !n.doc.live {
                        n.doc.live = true;
                    }
                }
                self.send_tree(root);
            }
            ToBrowser::Frame(f) => {
                let Some(n) = self.nodes.get_mut(&id) else {
                    return out;
                };
                let Some(h) = n.host.as_ref() else {
                    return out;
                };
                if !h.take_frame(&f, &mut n.px, n.size.0, n.size.1) {
                    return out;
                }
                n.dirty = true;
                n.scroll = (f.scroll_y, f.page_height);
                let mut damage: Option<Rect> = None;
                let mut add = |r: Rect| damage = Some(damage.map_or(r, |d| d.union(&r)));
                if !n.painted {
                    n.painted = true;
                    add(Rect::new(0.0, 0.0, n.size.0 as f32, n.size.1 as f32));
                }
                for r in &f.rects {
                    add(Rect::new(r.x as f32, r.y as f32, r.w as f32, r.h as f32));
                }
                let mut old = std::mem::take(&mut n.videos);
                for l in f.videos {
                    let clip = Rect::new(
                        l.clip.x as f32,
                        l.clip.y as f32,
                        l.clip.w as f32,
                        l.clip.h as f32,
                    );
                    add(clip);
                    let before = old
                        .iter()
                        .position(|v| v.id == l.id)
                        .map(|i| old.swap_remove(i));
                    let (frame, layer) = before.map_or((None, None), |v| (v.frame, v.overlay));
                    let overlay = match l.overlay {
                        Some(px) => Some(Image {
                            width: l.clip.w,
                            height: l.clip.h,
                            px,
                        }),
                        None => layer.filter(|o| (o.width, o.height) == (l.clip.w, l.clip.h)),
                    };
                    n.videos.push(Video {
                        id: l.id,
                        dest: Rect::new(l.dest[0], l.dest[1], l.dest[2], l.dest[3]),
                        clip,
                        frame,
                        overlay,
                    });
                }
                for v in old {
                    add(v.clip);
                }
                self.touch(id);
                out.extend(damage.and_then(|r| self.to_root(id, r)).map(Effect::Damage));
            }
            ToBrowser::Url(u) | ToBrowser::HistoryPush(u) => {
                if let Some(n) = self.nodes.get_mut(&id) {
                    if n.doc.origin.is_some() && origin_of(&u) == n.doc.origin {
                        if let Some(h) = &n.host {
                            crate::platform::set_url(h.id, &u);
                        }
                        n.doc.url = u;
                        self.send_tree(root);
                    }
                }
            }
            ToBrowser::Reload => {
                if let Some(url) = self.nodes.get(&id).map(|n| n.doc.url.clone()) {
                    self.load(
                        env,
                        root,
                        id,
                        id,
                        FrameSource::Url(url),
                        None,
                        None,
                        &mut out,
                    );
                }
            }
            ToBrowser::Cursor(_)
            | ToBrowser::HoverLink(_)
            | ToBrowser::Hint(_)
            | ToBrowser::Unhandled(_) => {
                if self.hover == id || self.capture == Some(id) {
                    out.push(Effect::Tab(m));
                }
            }
            ToBrowser::Picker(mut ask) => {
                let [x, y, w, h] = ask.rect;
                let to = |x, y| self.css_to_root(id, x, y);
                let host = self.nodes.get(&id).and_then(|n| n.host.as_ref());
                if let (true, Some(host), Some((x0, y0)), Some((x1, y1))) =
                    (self.focus == id, host, to(x, y), to(x + w, y + h))
                {
                    ask.rect = [x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0)];
                    out.push(Effect::Ask(host.id, ToBrowser::Picker(ask)));
                }
            }
            ToBrowser::ComposeArea { x, y, w, h } => {
                if let (true, Some((x0, y0)), Some((x1, y1))) = (
                    self.focus == id,
                    self.css_to_root(id, x, y),
                    self.css_to_root(id, x + w, y + h),
                ) {
                    out.push(Effect::Tab(ToBrowser::ComposeArea {
                        x: x0,
                        y: y0,
                        w: x1 - x0,
                        h: y1 - y0,
                    }));
                }
            }
            ToBrowser::Menu(mut ask) => {
                let host = self.nodes.get(&id).and_then(|n| n.host.as_ref());
                if let (true, Some(host), Some((x, y))) =
                    (self.focus == id, host, self.css_to_root(id, ask.x, ask.y))
                {
                    (ask.x, ask.y) = (x, y);
                    out.push(Effect::Ask(host.id, ToBrowser::Menu(ask)));
                }
            }
            // Só o quadro com o teclado recebe teclas.
            ToBrowser::KeyFree(seq) if self.focus == id && self.typed.0 == seq => {
                if let Some(h) = self.nodes.get(&id).and_then(|n| n.host.as_ref()) {
                    out.push(Effect::Ask(h.id, ToBrowser::KeyFree(self.typed.1)));
                }
            }
            ToBrowser::MenuFile(_) => {
                if let Some(h) = self.nodes.get(&id).and_then(|n| n.host.as_ref()) {
                    out.push(Effect::Ask(h.id, m));
                }
            }
            ToBrowser::Copy(_) => {
                if self.focus == id {
                    out.push(Effect::Tab(m));
                }
            }
            ToBrowser::Open {
                ref url,
                disposition,
            } => {
                let n = self.nodes.get(&id);
                let rights = n.map_or(Allowed(0), |n| n.allowed);
                if crate::external::parse(url).is_some() {
                    let host = n.and_then(|n| n.host.as_ref());
                    if let Some(h) = host.filter(|_| leads_out(rights)) {
                        out.push(Effect::Ask(h.id, m));
                    }
                } else if disposition != Disposition::Current && rights.has(Allowed::POPUPS) {
                    log(|| format!("quadro {id} abre {url}"));
                    out.push(Effect::Tab(m));
                }
            }
            ToBrowser::OpenWindow { url, gesture, .. } => {
                // A janela aberta não fica ligada ao quadro (sem `opener`).
                let n = self.nodes.get(&id);
                if n.is_some_and(|n| n.allowed.has(Allowed::POPUPS)) {
                    let outside = crate::external::parse(&url).is_some();
                    let m = ToBrowser::Open {
                        url,
                        disposition: if gesture {
                            Disposition::NewTab
                        } else {
                            Disposition::Popup
                        },
                    };
                    match n.and_then(|n| n.host.as_ref()).filter(|_| outside) {
                        Some(h) => out.push(Effect::Ask(h.id, m)),
                        None => out.push(Effect::Tab(m)),
                    }
                }
            }
            ToBrowser::Download { .. } => {
                let rights = self.nodes.get(&id).map_or(Allowed(0), |n| n.allowed);
                if rights.has(Allowed::DOWNLOADS) {
                    out.push(Effect::Tab(m));
                }
            }
            ToBrowser::Save(_) => {
                let n = self.nodes.get(&id);
                let host = n.filter(|n| n.allowed.has(Allowed::DOWNLOADS));
                if let Some(h) = host.and_then(|n| n.host.as_ref()) {
                    out.push(Effect::Ask(h.id, m));
                }
            }
            ToBrowser::RequestPermission { id: rid, kind, .. } => {
                let ok = self.may_ask(id, kind);
                if let Some(h) = self.nodes.get(&id).and_then(|n| n.host.as_ref()) {
                    if ok {
                        out.push(Effect::Ask(h.id, m));
                    } else {
                        h.send(&ToRenderer::PermissionResult {
                            id: rid,
                            state: rush_ipc::PermissionState::Denied,
                        });
                    }
                }
            }
            ToBrowser::Platform {
                id: rid,
                ref method,
                ..
            } => {
                let kind = match method.as_str() {
                    m if m.starts_with("clipboard.write") => Some(PermissionKind::ClipboardWrite),
                    m if m.starts_with("clipboard.") => Some(PermissionKind::ClipboardRead),
                    "wakelock.set" => Some(PermissionKind::ScreenWakeLock),
                    _ => None,
                };
                // Picture-in-picture vale por padrão: só o `allow` o tira.
                let ok = kind.is_some_and(|k| self.may_ask(id, k))
                    || method.starts_with("pip.") && self.may_pip(id);
                if let Some(h) = self.nodes.get(&id).and_then(|n| n.host.as_ref()) {
                    if ok {
                        out.push(Effect::Ask(h.id, m));
                    } else {
                        h.send(&ToRenderer::PlatformReply {
                            id: rid,
                            result: Err(
                                "NotAllowedError: a página não concedeu isto ao quadro".into()
                            ),
                        });
                    }
                }
            }
            ToBrowser::Dialog(ref a) => {
                let node = self.nodes.get(&id);
                let modals = node.is_some_and(|n| n.allowed.has(Allowed::MODALS));
                if let Some(h) = node.and_then(|n| n.host.as_ref()) {
                    if modals {
                        out.push(Effect::Ask(h.id, m));
                    } else {
                        h.answer_dialog(a.id, None);
                    }
                }
            }
            ToBrowser::BeforeUnloadDone { .. } => {
                if let Some(h) = self.nodes.get(&id).and_then(|n| n.host.as_ref()) {
                    out.push(Effect::Ask(h.id, m));
                }
            }
            ToBrowser::PickFile { .. } => {
                if let Some(h) = self.nodes.get(&id).and_then(|n| n.host.as_ref()) {
                    out.push(Effect::Ask(h.id, m));
                }
            }
            ToBrowser::Fullscreen(true) => {
                if let Some(h) = self.nodes.get(&id).and_then(|n| n.host.as_ref()) {
                    h.send(&ToRenderer::FullscreenChanged(false));
                }
            }
            // O resto é da aba (título, ícone, impressão, histórico) ou já
            // foi respondido pelo `Host`.
            _ => {}
        }
        out
    }

    /// A permissão chega ao quadro? Na mesma origem da página de cima, sim;
    /// noutra, só com `allow` em cada elemento do caminho.
    fn may_ask(&self, id: u32, kind: PermissionKind) -> bool {
        let Some(n) = self.nodes.get(&id) else {
            return false;
        };
        let origin = n.doc.origin.as_deref();
        if origin.is_none() {
            return false;
        }
        let mut cur = id;
        while let Some(n) = self.nodes.get(&cur) {
            let parent = self.doc(n.parent).and_then(|d| d.origin.as_deref());
            let mine = n.doc.origin.as_deref();
            let same = mine.is_some() && mine == parent;
            let given =
                feature_of(kind).is_some_and(|f| delegates(&n.allow, f, mine, parent, mine));
            if !same && !given {
                return false;
            }
            cur = n.parent;
        }
        true
    }

    /// O `allow` dos elementos até a aba deixa o quadro usar
    /// `picture-in-picture`? Sem ele, sim: a política nasce aberta.
    fn may_pip(&self, id: u32) -> bool {
        const FEATURE: &str = "picture-in-picture";
        let mut cur = id;
        while let Some(n) = self.nodes.get(&cur) {
            let parent = self.doc(n.parent).and_then(|d| d.origin.as_deref());
            let mine = n.doc.origin.as_deref();
            if mentions(&n.allow, FEATURE) && !delegates(&n.allow, FEATURE, mine, parent, mine) {
                return false;
            }
            cur = n.parent;
        }
        true
    }

    /// O último quadro do vídeo `media` do processo `host`.
    pub fn video_frame(&self, host: u64, media: u32) -> Option<Arc<Image>> {
        let of = |n: &&Node| n.host.as_ref().is_some_and(|h| h.id == host);
        let n = self.nodes.values().find(of)?;
        n.videos.iter().find(|v| v.id == media)?.frame.clone()
    }

    // --------------------------------------------------------- geometria

    /// Um retângulo da superfície do quadro, na superfície da aba.
    fn to_root(&self, id: u32, r: Rect) -> Option<Rect> {
        let mut r = r;
        let mut cur = id;
        while cur != ROOT_FRAME {
            let n = self.nodes.get(&cur)?;
            let slot = self.slot(cur)?;
            let m = to_parent(slot, n.scale);
            let pts = [
                apply(&m, r.x, r.y),
                apply(&m, r.right(), r.y),
                apply(&m, r.x, r.bottom()),
                apply(&m, r.right(), r.bottom()),
            ];
            let min = |f: fn(&(f32, f32)) -> f32| pts.iter().map(f).fold(f32::MAX, f32::min);
            let max = |f: fn(&(f32, f32)) -> f32| pts.iter().map(f).fold(f32::MIN, f32::max);
            let (x0, y0) = (min(|p| p.0).floor() - 1.0, min(|p| p.1).floor() - 1.0);
            let (x1, y1) = (max(|p| p.0).ceil() + 1.0, max(|p| p.1).ceil() + 1.0);
            r = Rect::new(x0, y0, x1 - x0, y1 - y0).intersect(&clip_rect(slot));
            if r.w <= 0.0 || r.h <= 0.0 {
                return None;
            }
            cur = n.parent;
        }
        Some(r)
    }

    fn whole(&self, id: u32) -> Option<Rect> {
        let n = self.nodes.get(&id)?;
        self.to_root(id, Rect::new(0.0, 0.0, n.size.0 as f32, n.size.1 as f32))
    }

    /// Ponto do documento do quadro (px CSS) → da página de cima (px CSS).
    fn css_to_root(&self, id: u32, x: f32, y: f32) -> Option<(f32, f32)> {
        let (mut x, mut y) = (x, y);
        let mut cur = id;
        while cur != ROOT_FRAME {
            let parent = self.nodes.get(&cur)?.parent;
            let (px, py) = apply(&self.slot(cur)?.matrix, x, y);
            let s = self.scale(parent).max(1e-6);
            (x, y) = (px / s, py / s);
            cur = parent;
        }
        Some((x, y))
    }

    /// Ponto da página de fora (px CSS) → do quadro (px CSS).
    fn css_into(&self, id: u32, x: f32, y: f32) -> Option<(f32, f32)> {
        let parent = self.nodes.get(&id)?.parent;
        let s = self.scale(parent);
        let inv = invert(&self.slot(id)?.matrix)?;
        Some(apply(&inv, x * s, y * s))
    }

    /// Ponto da página de cima (px CSS) → do quadro (px CSS).
    fn css_from_root(&self, id: u32, x: f32, y: f32) -> Option<(f32, f32)> {
        let mut path = vec![id];
        path.extend(self.ancestors(id));
        path.pop();
        path.iter()
            .rev()
            .try_fold((x, y), |(x, y), &f| self.css_into(f, x, y))
    }

    // ----------------------------------------------------------- entrada

    fn set_focus(&mut self, root: &Host, id: u32) {
        if self.focus == id {
            return;
        }
        let old = std::mem::replace(&mut self.focus, id);
        self.send(root, old, FrameIn::Focus(FocusMove::Active(false)));
        self.send(root, id, FrameIn::Focus(FocusMove::Active(true)));
    }

    fn set_hover(&mut self, id: u32, out: &mut Vec<Effect>) {
        if self.hover == id {
            return;
        }
        let old = std::mem::replace(&mut self.hover, id);
        // Quem está em volta do novo continua com o ponteiro "dentro".
        if !self.within(id, old) {
            self.input(old, InputEvent::MouseLeave);
        }
        out.push(Effect::Tab(ToBrowser::HoverLink(None)));
        out.push(Effect::Tab(ToBrowser::Hint(None)));
        out.push(Effect::Tab(ToBrowser::Cursor("default".into())));
    }

    fn input(&mut self, id: u32, event: InputEvent) {
        self.seq += 1;
        let seq = self.seq;
        let nested = self.nodes.values().any(|n| n.parent == id);
        let Some(n) = self.nodes.get_mut(&id) else {
            return;
        };
        let Some(h) = n.host.as_ref() else { return };
        if matches!(
            event,
            InputEvent::MouseDown { .. } | InputEvent::Key { .. } | InputEvent::KeyDown { .. }
        ) {
            policy::note_activation(h.id);
        }
        h.send(&ToRenderer::Input {
            seq,
            event: event.clone(),
        });
        if nested && is_pointer(&event) {
            n.pending.push_back((seq, event));
            if n.pending.len() > MAX_PENDING {
                n.pending.pop_front();
            }
        }
    }

    /// Uma entrada da aba (px CSS da página de cima). Devolve o que vai para
    /// a página de cima com o número `seq`; nada: já foi para um quadro.
    pub fn route(&mut self, seq: u64, event: InputEvent) -> Vec<InputEvent> {
        let mut out = Vec::new();
        if !self.drag_input(seq, &event, &mut out) {
            out.extend(self.route_plain(seq, event));
        }
        out
    }

    /// Guarda a entrada até a página de cima dizer quem está embaixo dela.
    fn wait_target(&mut self, seq: u64, event: &InputEvent) {
        self.root_pending.push_back((seq, event.clone()));
        if self.root_pending.len() > MAX_PENDING {
            self.root_pending.pop_front();
        }
    }

    fn route_plain(&mut self, seq: u64, event: InputEvent) -> Option<InputEvent> {
        if self.nodes.is_empty() {
            return Some(event);
        }
        // Botão preso num quadro: o arraste é dele mesmo fora da área.
        if let Some(id) = self.capture {
            if let Some((x, y)) = point_of(&event) {
                if let Some((x, y)) = self.css_from_root(id, x, y) {
                    let up = matches!(event, InputEvent::MouseUp { .. });
                    self.input(id, event_at(&event, x, y));
                    if up {
                        self.capture = None;
                    }
                    return None;
                }
                self.capture = None;
            }
        }
        match &event {
            InputEvent::MouseLeave => {
                let old = std::mem::replace(&mut self.hover, ROOT_FRAME);
                if old != ROOT_FRAME {
                    self.input(old, InputEvent::MouseLeave);
                }
                Some(event)
            }
            InputEvent::ScrollTo(_) => Some(event),
            e if is_pointer(e) => {
                self.wait_target(seq, &event);
                Some(event)
            }
            _ if self.focus != ROOT_FRAME => {
                self.input(self.focus, event);
                self.typed = (self.seq, seq);
                None
            }
            _ => Some(event),
        }
    }

    /// O documento `from` disse quem está embaixo do ponteiro na entrada
    /// `seq`.
    fn on_target(&mut self, root: &Host, from: u32, seq: u64, node: u32, out: &mut Vec<Effect>) {
        let queue = if from == ROOT_FRAME {
            &mut self.root_pending
        } else {
            match self.nodes.get_mut(&from) {
                Some(n) => &mut n.pending,
                None => return,
            }
        };
        let Some(mut event) = take_pending(queue, seq) else {
            return;
        };
        let to = match node {
            0 => from,
            n => match self.child(from, n) {
                Some(id) => id,
                None => return,
            },
        };
        if let InputEvent::Drag(DragIn::Over(o)) = &mut event {
            if !self.drag_down(to, o) {
                return;
            }
        } else if !matches!(event, InputEvent::Wheel(_)) || to != from {
            self.set_hover(to, out);
        }
        if matches!(event, InputEvent::MouseDown { .. }) {
            self.set_focus(root, to);
        }
        if let InputEvent::MouseDown {
            button: Button::Left,
            ..
        } = event
        {
            self.drag_press(to);
        }
        if to == from {
            return;
        }
        if from == ROOT_FRAME {
            out.push(Effect::Routed(seq));
        }
        let local = match point_of(&event) {
            Some((x, y)) => match self.css_into(to, x, y) {
                Some((x, y)) => event_at(&event, x, y),
                None => return,
            },
            None => event.clone(),
        };
        match event {
            InputEvent::MouseDown { .. } => {
                self.capture = Some(to);
                out.push(Effect::Entered);
            }
            InputEvent::MouseUp { .. } => self.capture = None,
            _ => {}
        }
        self.input(to, local);
    }

    /// O ponteiro está sobre um quadro?
    pub fn hovered(&self) -> bool {
        self.nodes.contains_key(&self.hover)
    }

    /// O teclado é de um quadro?
    pub fn focused(&self) -> bool {
        self.nodes.contains_key(&self.focus)
    }

    // --------------------------------------------------------- composição

    /// Escala da superfície da aba (px físicos por px CSS).
    pub fn set_scale(&mut self, scale: f32) {
        self.root_scale = scale;
    }

    /// Marca para recompor quem contém `id`.
    fn touch(&mut self, id: u32) {
        for a in self.ancestors(id) {
            if let Some(n) = self.nodes.get_mut(&a) {
                n.dirty = true;
            }
        }
    }

    fn content(&self, id: u32) -> Option<Content<'_>> {
        let n = self.nodes.get(&id)?;
        if !n.painted {
            return None;
        }
        let flat = !n.slots.is_empty() || !n.videos.is_empty();
        Some(Content {
            px: if flat { &n.flat } else { &n.px },
            size: n.size,
            opaque: n.opaque,
        })
    }

    /// Junta em cada quadro o que está dentro dele (de dentro para fora).
    fn flatten(&mut self, id: u32) {
        for c in self.children(id) {
            self.flatten(c);
        }
        let Some(n) = self.nodes.get_mut(&id) else {
            return;
        };
        if !n.dirty || (n.slots.is_empty() && n.videos.is_empty()) {
            return;
        }
        n.dirty = false;
        let mut flat = std::mem::take(&mut n.flat);
        let Some(n) = self.nodes.get(&id) else { return };
        flat.clear();
        flat.extend_from_slice(&n.px);
        let (w, h) = n.size;
        let all = Rect::new(0.0, 0.0, w as f32, h as f32);
        for s in &n.slots {
            let Some(c) = self.child(id, s.node) else {
                continue;
            };
            let Some(content) = self.content(c) else {
                continue;
            };
            let scale = self.scale(c);
            blend(
                &mut flat,
                w as usize,
                (0, 0),
                &n.px,
                w as usize,
                all,
                s,
                scale,
                &content,
                !n.opaque,
            );
        }
        draw_videos(&n.videos, &mut flat, w, h, !n.opaque);
        if let Some(n) = self.nodes.get_mut(&id) {
            n.flat = flat;
        }
    }

    /// Deixa os quadros prontos para [`Frames::compose`].
    pub fn prepare(&mut self) {
        for c in self.children(ROOT_FRAME) {
            self.flatten(c);
        }
    }

    /// Compõe os quadros sobre a página já copiada em `dst` (`dst_w` de
    /// largura, com a página em `origin`): só a parte em `region` (px da
    /// página). `page`: a superfície da página, com os buracos.
    pub fn compose(
        &self,
        dst: &mut [u32],
        dst_w: usize,
        origin: (i32, i32),
        page: &[u32],
        page_w: usize,
        region: Rect,
    ) {
        for s in &self.root_slots {
            let Some(id) = self.child(ROOT_FRAME, s.node) else {
                continue;
            };
            if let Some(c) = self.content(id) {
                blend(
                    dst,
                    dst_w,
                    origin,
                    page,
                    page_w,
                    region,
                    s,
                    self.scale(id),
                    &c,
                    false,
                );
            }
        }
    }

    // ---------------------------------------------- captura (`--shot`, tela)

    /// Compõe os quadros numa faixa da captura de tela: `y`, a linha da
    /// imagem em que ela começa.
    pub fn compose_band(&mut self, band: &mut [u32], width: u32, y: u32) {
        if self.root_capture.is_empty() {
            return;
        }
        self.prepare();
        let w = width as usize;
        let rows = band.len() / w.max(1);
        let page = band.to_vec();
        let area = Rect::new(0.0, y as f32, width as f32, rows as f32);
        for s in &self.root_capture {
            let Some(id) = self.child(ROOT_FRAME, s.node) else {
                continue;
            };
            let clip = clip_rect(s).intersect(&area);
            let (Some(c), true) = (self.content(id), clip.w > 0.0 && clip.h > 0.0) else {
                continue;
            };
            let mut s = s.clone();
            s.matrix[5] -= y as f32;
            s.clip = IRect {
                x: clip.x as u32,
                y: clip.y as u32 - y,
                w: clip.w as u32,
                h: clip.h as u32,
            };
            let all = Rect::new(0.0, 0.0, width as f32, rows as f32);
            blend(
                band,
                w,
                (0, 0),
                &page,
                w,
                all,
                &s,
                self.scale(id),
                &c,
                false,
            );
        }
    }

    /// Os quadros que aparecem na captura do documento `of`: quadro,
    /// processo e altura (px) a capturar.
    pub fn capture_plan(&self, of: u32) -> Vec<(u32, u64, u32)> {
        let slots = if of == ROOT_FRAME {
            &self.root_capture
        } else {
            match self.nodes.get(&of) {
                Some(n) => &n.capture_slots,
                None => return Vec::new(),
            }
        };
        slots
            .iter()
            .filter(|s| s.clip.w > 0 && s.clip.h > 0)
            .filter_map(|s| {
                let id = self.child(of, s.node)?;
                let n = self.nodes.get(&id)?;
                let h = n.host.as_ref()?;
                Some((id, h.id, s.height.round().max(1.0) as u32))
            })
            .collect()
    }

    /// Põe a captura de um quadro na do documento `of`.
    pub fn capture_blend(
        &self,
        of: u32,
        id: u32,
        dst: &mut [u32],
        dst_size: (u32, u32),
        px: &[u32],
        size: (u32, u32),
    ) {
        let (slots, alpha) = if of == ROOT_FRAME {
            (&self.root_capture, false)
        } else {
            match self.nodes.get(&of) {
                Some(n) => (&n.capture_slots, !n.opaque),
                None => return,
            }
        };
        let Some(n) = self.nodes.get(&id) else { return };
        let Some(s) = slots.iter().find(|s| s.node == n.elem) else {
            return;
        };
        let page = dst.to_vec();
        let c = Content {
            px,
            size,
            opaque: n.opaque,
        };
        let all = Rect::new(0.0, 0.0, dst_size.0 as f32, dst_size.1 as f32);
        let w = dst_size.0 as usize;
        blend(dst, w, (0, 0), &page, w, all, s, 1.0, &c, alpha);
    }

    pub fn pid(&self, id: u32) -> Option<u32> {
        self.nodes.get(&id)?.host.as_ref()?.pid()
    }

    /// Os quadros e o que são, sem medidas (testes).
    pub fn outline(&self) -> String {
        let mut s = String::new();
        for (id, n) in &self.nodes {
            s.push_str(&format!(
                "quadro {id} em {} {}×{}{}{} {}\n",
                n.parent,
                n.size.0,
                n.size.1,
                if n.loading { " carregando" } else { "" },
                if n.failed { " falhou" } else { "" },
                n.doc.url
            ));
        }
        s
    }

    /// Uma linha por quadro, para os relatórios.
    pub fn report(&self) -> String {
        let mut s = String::new();
        for (id, n) in &self.nodes {
            let mem = n
                .host
                .as_ref()
                .and_then(Host::memory)
                .map_or(0.0, |m| m.private as f64 / 1048576.0);
            let cut: String = n.doc.url.chars().take(110).collect();
            s.push_str(&format!(
                "\n  quadro {id} (em {}): {}×{} · {:.1} MB privados · criar {:.0} ms · {}{}{cut}",
                n.parent,
                n.size.0,
                n.size.1,
                mem,
                n.host.as_ref().map_or(0.0, |h| h.spawn_ms),
                if n.loading { "carregando · " } else { "" },
                if n.failed { "falhou · " } else { "" },
            ));
        }
        s
    }
}

fn is_pointer(e: &InputEvent) -> bool {
    point_of(e).is_some() || matches!(e, InputEvent::Wheel(_))
}

fn header_all(headers: &[(String, String)], name: &str) -> Vec<String> {
    headers
        .iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.clone())
        .collect()
}

/// Processo de um quadro: as mensagens chegam em nome da aba.
fn new_host(env: &Env, root: &Host, js: bool) -> Option<Host> {
    let sink = env.sink.clone();
    let tab = root.id;
    let wrapped: Sink = Arc::new(move |hid, ev| {
        sink(tab, HostEvent::Frame(hid, Box::new(ev)));
    });
    match (env.spawn)(wrapped, js) {
        Ok(h) => Some(h),
        Err(e) => {
            eprintln!("rush: quadro sem processo: {e}");
            None
        }
    }
}

/// Os vídeos do quadro sobre os pixels dele.
fn draw_videos(videos: &[Video], px: &mut [u32], w: u32, h: u32, alpha: bool) {
    if videos.is_empty() {
        return;
    }
    let none = Radii::default();
    for v in videos {
        let Some(frame) = &v.frame else { continue };
        {
            let mut canvas = rush_paint::Canvas::new(px, w, h);
            canvas.set_clip(v.clip);
            canvas.draw_image(frame, v.dest, v.clip, &none, 1.0);
            if let Some(o) = &v.overlay {
                canvas.draw_image(o, v.clip, v.clip, &none, 1.0);
            }
        }
        if alpha {
            let r = v.clip;
            for y in r.y.max(0.0) as usize..(r.bottom() as usize).min(h as usize) {
                let row = y * w as usize;
                let x0 = (r.x.max(0.0) as usize).min(w as usize);
                let x1 = (r.right() as usize).clamp(x0, w as usize);
                for p in &mut px[row + x0..row + x1] {
                    *p |= 0xff00_0000;
                }
            }
        }
    }
}

/// Um quadro com `sandbox` só chega a outro programa se pode abrir janelas
/// ou navegar a página (HTML § 7.4.2.4, "hand-off to external software").
fn leads_out(rights: Allowed) -> bool {
    [
        Allowed::POPUPS,
        Allowed::TOP_NAVIGATION,
        Allowed::TOP_NAVIGATION_BY_USER,
    ]
    .iter()
    .any(|&r| rights.has(r))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sandbox_keeps_other_programs_out() {
        assert!(leads_out(Allowed::ALL) && leads_out(Allowed::parse("allow-popups")));
        assert!(!leads_out(Allowed::parse("allow-scripts allow-forms")));
    }

    #[test]
    fn answers_find_their_input_even_with_the_same_number() {
        let e = |x| InputEvent::MouseMove { x, y: 0.0 };
        let mut q: VecDeque<_> = [(1, e(1.0)), (2, e(2.0)), (2, e(3.0)), (4, e(4.0))].into();
        assert_eq!(take_pending(&mut q, 2), Some(e(2.0)));
        assert_eq!(take_pending(&mut q, 2), Some(e(3.0)));
        assert_eq!(take_pending(&mut q, 3), None);
        assert_eq!(take_pending(&mut q, 4), Some(e(4.0)));
    }

    #[test]
    fn a_page_cannot_lend_its_content_another_sites_address() {
        let inline = |url: &str| {
            own_address(&FrameSource::Inline {
                url: url.into(),
                content_type: "text/html".into(),
                body: Vec::new(),
            })
            .is_ok()
        };
        for ok in [
            "about:srcdoc",
            "about:blank",
            "blob:https://a.test/1",
            "data:text/html,x",
        ] {
            assert!(inline(ok), "{ok}");
        }
        for bad in [
            "https://banco.test/",
            "HTTPS://banco.test/",
            "http://banco.test/",
            "file:///C:/x.html",
            "about:passwords",
            " https://banco.test/",
            "",
        ] {
            assert!(!inline(bad), "{bad}");
        }
        assert!(own_address(&FrameSource::Url("https://banco.test/".into())).is_ok());
    }

    /// O quadro `data:` abre com o que está no endereço, sem a origem de quem
    /// o pôs ali.
    #[test]
    fn only_a_blank_document_may_live_in_the_page() {
        for yes in [
            "",
            "<!DOCTYPE html>",
            "\u{feff}<!doctype html>\n<html lang=\"pt\"><head><meta charset=utf-8>\
             <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
             <title>Nada <b></title></head>\n<body class='x'><!-- vazio --></body></html>",
        ] {
            assert!(blank_document(yes), "{yes}");
        }
        for no in [
            "oi",
            "<p>",
            "<script>1</script>",
            "<body onload=alert(1)>",
            "<body class=\"a\"onload=alert(1)>",
            "<body style=\"background:red\">",
            "<meta http-equiv=refresh content=\"0;url=/x\">",
            "<link rel=stylesheet href=/x>",
            "<title>a</title><img src=x>",
            "<!--><script>1</script>-->",
            "<!-- a --!><script>1</script>-->",
            "<title>",
            "<html",
        ] {
            assert!(!blank_document(no), "{no}");
        }
    }

    #[test]
    fn a_data_frame_belongs_to_nobody() {
        let Ok(FrameSource::Inline {
            content_type, body, ..
        }) = data_document("data:text/html,<script>x</script>")
        else {
            panic!()
        };
        assert_eq!(
            (content_type.as_str(), &body[..8]),
            ("text/html", &b"<script>"[..])
        );
        assert_eq!(rush_engine::origin_of("data:text/html,x"), None);
        assert!(data_document("data:application/zip,x").is_err());
        assert!(data_document("data:text/html").is_err());
    }

    #[test]
    fn who_may_take_the_page_away() {
        assert!(leads_top(Allowed::ALL, true, false), "mesma origem");
        assert!(leads_top(Allowed::ALL, false, true), "a pessoa clicou");
        assert!(!leads_top(Allowed::ALL, false, false), "anúncio sozinho");
        let by_user = Allowed::TOP_NAVIGATION_BY_USER;
        assert!(leads_top(by_user, true, true));
        assert!(!leads_top(by_user, true, false), "o sandbox pede o gesto");
        assert!(!leads_top(Allowed(0), true, true), "o sandbox não deixa");
    }

    #[test]
    fn the_web_does_not_reach_the_disk() {
        assert!(reaches_disk("https://a.test/", "file:///C:/x"));
        assert!(reaches_disk("https://a.test/", " FILE:///C:/x"));
        assert!(!reaches_disk("file:///C:/a.html", "file:///C:/b.html"));
        assert!(!reaches_disk("https://a.test/", "https://b.test/"));
    }
}
