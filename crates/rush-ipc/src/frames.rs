//! Mensagens dos quadros vivos (`<iframe>` em processo próprio).
//!
//! Cada quadro é um renderer criado pelo navegador. A página de fora só diz
//! "o elemento `node` quer mostrar esta URL" e onde a caixa dele está; o
//! navegador decide, busca, entrega o documento ao processo do quadro e
//! compõe os pixels. Nenhum dos dois processos recebe dados do outro: o que
//! atravessa é `postMessage`, com a origem posta pelo navegador.
//!
//! Tudo vai nas etiquetas 110 (as duas direções), com um byte de subtipo.

use crate::msg::{IRect, MAX_BODY, MAX_TEXT, MAX_URL};
use crate::wire::{Dec, DecodeError, Enc, Result};

/// Id do quadro de cima (a aba) na árvore.
pub const ROOT_FRAME: u32 = 1;
/// Quadros por aba na árvore mandada aos renderers.
pub const MAX_TREE: usize = 64;
/// Caixas de quadro visíveis por página.
pub const MAX_SLOTS: usize = 64;
/// Teto de uma mensagem entre quadros (texto do clone estruturado).
pub const MAX_POST: usize = 48 << 20;
/// Teto do documento de um [`FrameIn::Here`].
pub const MAX_HERE: usize = 64 << 10;
/// Teto de `sandbox` e `allow` de um elemento.
pub const MAX_ATTR: usize = 16 << 10;
/// Teto do nome de um quadro. É bem mais que um nome: os anúncios do Google
/// mandam o conteúdo inteiro por `<iframe name>`. A árvore toda, com
/// [`MAX_TREE`] nomes destes, ainda cabe numa mensagem.
pub const MAX_NAME: usize = 512 << 10;

/// Restrições do `sandbox` (HTML § 7.1.5): cada bit é algo **permitido**.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Allowed(pub u16);

impl Allowed {
    pub const SCRIPTS: Allowed = Allowed(1);
    pub const SAME_ORIGIN: Allowed = Allowed(2);
    pub const FORMS: Allowed = Allowed(4);
    pub const POPUPS: Allowed = Allowed(8);
    pub const TOP_NAVIGATION: Allowed = Allowed(16);
    pub const TOP_NAVIGATION_BY_USER: Allowed = Allowed(32);
    pub const MODALS: Allowed = Allowed(64);
    pub const POPUPS_ESCAPE: Allowed = Allowed(128);
    pub const DOWNLOADS: Allowed = Allowed(256);
    pub const ALL: Allowed = Allowed(511);

    /// Do valor do atributo (ou da diretiva CSP) `sandbox`.
    pub fn parse(v: &str) -> Allowed {
        let mut out = 0;
        for t in v.split_ascii_whitespace() {
            out |= match t.to_ascii_lowercase().as_str() {
                "allow-scripts" => Self::SCRIPTS.0,
                "allow-same-origin" => Self::SAME_ORIGIN.0,
                "allow-forms" => Self::FORMS.0,
                "allow-popups" => Self::POPUPS.0,
                "allow-top-navigation" => Self::TOP_NAVIGATION.0,
                "allow-top-navigation-by-user-activation" => Self::TOP_NAVIGATION_BY_USER.0,
                "allow-modals" => Self::MODALS.0,
                "allow-popups-to-escape-sandbox" => Self::POPUPS_ESCAPE.0,
                "allow-downloads" => Self::DOWNLOADS.0,
                _ => 0,
            };
        }
        Allowed(out)
    }

    pub fn has(self, what: Allowed) -> bool {
        self.0 & what.0 == what.0
    }

    /// Um quadro nunca pode mais que o de fora.
    pub fn and(self, o: Allowed) -> Allowed {
        Allowed(self.0 & o.0)
    }
}

/// O que um renderer sabe de si como quadro (antes do `Commit`).
#[derive(Clone, Debug, PartialEq)]
pub struct FrameContext {
    pub id: u32,
    /// `window.name`.
    pub name: String,
    pub allowed: Allowed,
    /// O documento tem origem opaca (`"null"`), por `sandbox` ou `data:`.
    pub opaque_origin: bool,
    /// Os documentos de fora são da mesma origem? (`location.ancestorOrigins`
    /// do pai ao topo.)
    pub ancestors: Vec<String>,
    /// `document.referrer`.
    pub referrer: String,
}

/// Um quadro da aba, como os outros o veem.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameInfo {
    pub id: u32,
    /// 0 no quadro de cima.
    pub parent: u32,
    /// O elemento, só para o processo que o contém (0 para os outros).
    pub node: u32,
    /// Número do documento que está nele (0: ainda nenhum).
    pub doc: u32,
    pub name: String,
    /// Endereço do documento, só para quem é da mesma origem.
    pub url: Option<String>,
}

/// Uma mensagem entregue a um quadro.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameMessage {
    /// Quadro que mandou e o número do documento dele.
    pub from: u32,
    pub doc: u32,
    /// Origem de quem mandou, posta pelo navegador.
    pub origin: String,
    pub data: String,
}

/// Como o foco do teclado anda entre quadros.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusMove {
    /// O quadro recebeu o foco (`true`) ou o perdeu.
    Active(bool),
    /// `Tab` (ou `Shift+Tab`) entrou no quadro: foca o primeiro (ou último).
    Enter { back: bool },
    /// `Tab` saiu do quadro `node`: segue para o próximo elemento.
    After { node: u32, back: bool },
}

/// Navegador → renderer.
#[derive(Clone, Debug, PartialEq)]
pub enum FrameIn {
    Context(FrameContext),
    Tree(Vec<FrameInfo>),
    /// O documento do quadro `node` tem (ou não) fundo opaco.
    Opaque {
        node: u32,
        opaque: bool,
    },
    /// O quadro `node` terminou de carregar (ou falhou): `load` no elemento.
    Loaded {
        node: u32,
        gen: u32,
    },
    /// O documento do quadro `node` é da mesma origem desta página e não tem
    /// nada que rode ou apareça: mora aqui, como um `about:blank`. O
    /// `Loaded` vem em seguida.
    Here {
        node: u32,
        gen: u32,
        url: String,
        html: String,
    },
    Message(FrameMessage),
    /// Mensagem de uma `MessagePort` que já atravessou (sem origem).
    Port {
        from: u32,
        doc: u32,
        data: String,
    },
    /// Rolagem que um quadro de dentro não usou.
    Wheel(crate::wheel::Wheel),
    Focus(FocusMove),
}

/// Um quadro da aba: pelo id do navegador ou pelo elemento desta página.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameRef {
    Id(u32),
    Node(u32),
}

/// De onde vem o documento de um quadro.
#[derive(Clone, Debug, PartialEq)]
pub enum FrameSource {
    Url(String),
    /// Conteúdo que a própria página tem (`srcdoc` isolado, `blob:`): `url`
    /// é o endereço que o documento mostra.
    Inline {
        url: String,
        content_type: String,
        body: Vec<u8>,
    },
}

pub use crate::msg::PostBody;

/// Onde a caixa de um quadro está na superfície da página.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameSlot {
    pub node: u32,
    /// Tamanho da caixa (px CSS do documento de dentro).
    pub width: f32,
    pub height: f32,
    /// Do documento de dentro (px CSS) para a superfície (px físicos):
    /// `x' = a·x + c·y + e`, `y' = b·x + d·y + f`.
    pub matrix: [f32; 6],
    /// Parte da superfície em que ele pode aparecer.
    pub clip: IRect,
    /// Como a página pintou o lugar: preto (`true`: o quadro é opaco) ou com
    /// o que há atrás dele.
    pub opaque: bool,
}

/// Renderer → navegador.
#[derive(Clone, Debug, PartialEq)]
pub enum FrameOut {
    /// O `<iframe>` `node` quer mostrar `source`. `gen` volta no `Loaded`.
    Open {
        node: u32,
        gen: u32,
        name: String,
        source: FrameSource,
        /// Atributo `sandbox`, se existe.
        sandbox: Option<String>,
        /// Atributo `allow` (permissões concedidas ao quadro).
        allow: String,
        referrer_policy: u8,
    },
    Renamed {
        node: u32,
        name: String,
    },
    /// O elemento saiu do documento.
    Close(u32),
    /// Caixas visíveis (lista completa), mandada antes do quadro pintado com
    /// elas. `opaque`: o fundo deste documento. `capture`: vale para a
    /// captura que vem a seguir, não para a janela.
    Layout {
        opaque: bool,
        capture: bool,
        slots: Vec<FrameSlot>,
    },
    /// `postMessage` para outra janela da aba.
    Post {
        to: FrameRef,
        target_origin: String,
        data: String,
    },
    /// Mensagem de uma `MessagePort` que já atravessou.
    Port {
        to: u32,
        doc: u32,
        data: String,
    },
    /// Onde caiu a entrada `seq` (0: na própria página; senão, no quadro do
    /// elemento). `cancel`: a página já a usou.
    Target {
        seq: u64,
        node: u32,
    },
    /// A rolagem não tinha para onde ir aqui.
    WheelUnused(crate::wheel::Wheel),
    /// Navega um quadro da aba (ou este mesmo).
    Navigate {
        to: FrameRef,
        url: String,
        replace: bool,
        post: Option<PostBody>,
        gesture: bool,
    },
    /// O foco do documento está no quadro `node` (0: na própria página).
    /// `enter`: chegou por `Tab` (`Some(true)`: de trás para a frente).
    Focus {
        node: u32,
        enter: Option<bool>,
    },
    /// `Tab` passou do último elemento (ou, com `back`, do primeiro).
    TabOut {
        back: bool,
    },
    /// O `load` da janela disparou.
    WindowLoad {
        nav: u64,
    },
}

fn put_ref(e: &mut Enc, r: FrameRef) {
    let (k, v) = match r {
        FrameRef::Id(v) => (0, v),
        FrameRef::Node(v) => (1, v),
    };
    e.u8(k);
    e.u32(v);
}

fn get_ref(d: &mut Dec) -> Result<FrameRef> {
    let node = d.bool()?;
    let v = d.u32()?;
    Ok(if node {
        FrameRef::Node(v)
    } else {
        FrameRef::Id(v)
    })
}

impl FrameIn {
    pub(crate) fn put(&self, e: &mut Enc) {
        match self {
            FrameIn::Context(c) => {
                e.u8(1);
                e.u32(c.id);
                e.str(&c.name);
                e.u16(c.allowed.0);
                e.bool(c.opaque_origin);
                e.len(c.ancestors.len());
                for a in &c.ancestors {
                    e.str(a);
                }
                e.str(&c.referrer);
            }
            FrameIn::Tree(t) => {
                e.u8(2);
                e.len(t.len());
                for f in t {
                    e.u32(f.id);
                    e.u32(f.parent);
                    e.u32(f.node);
                    e.u32(f.doc);
                    e.str(&f.name);
                    e.opt_str(f.url.as_deref());
                }
            }
            FrameIn::Opaque { node, opaque } => {
                e.u8(3);
                e.u32(*node);
                e.bool(*opaque);
            }
            FrameIn::Loaded { node, gen } => {
                e.u8(4);
                e.u32(*node);
                e.u32(*gen);
            }
            FrameIn::Here {
                node,
                gen,
                url,
                html,
            } => {
                e.u8(9);
                e.u32(*node);
                e.u32(*gen);
                e.str(url);
                e.str(html);
            }
            FrameIn::Message(m) => {
                e.u8(5);
                e.u32(m.from);
                e.u32(m.doc);
                e.str(&m.origin);
                e.str(&m.data);
            }
            FrameIn::Port { from, doc, data } => {
                e.u8(8);
                e.u32(*from);
                e.u32(*doc);
                e.str(data);
            }
            FrameIn::Wheel(w) => {
                e.u8(6);
                w.put(e);
            }
            FrameIn::Focus(f) => {
                e.u8(7);
                match f {
                    FocusMove::Active(on) => {
                        e.u8(0);
                        e.bool(*on);
                    }
                    FocusMove::Enter { back } => {
                        e.u8(1);
                        e.bool(*back);
                    }
                    FocusMove::After { node, back } => {
                        e.u8(2);
                        e.u32(*node);
                        e.bool(*back);
                    }
                }
            }
        }
    }

    pub(crate) fn get(d: &mut Dec) -> Result<FrameIn> {
        Ok(match d.u8()? {
            1 => FrameIn::Context(FrameContext {
                id: d.u32()?,
                name: d.str(MAX_NAME)?,
                allowed: Allowed(d.u16()?),
                opaque_origin: d.bool()?,
                ancestors: {
                    let n = d.count(MAX_TREE, 4)?;
                    let mut v = Vec::with_capacity(n);
                    for _ in 0..n {
                        v.push(d.str(MAX_URL)?);
                    }
                    v
                },
                referrer: d.str(MAX_URL)?,
            }),
            2 => {
                let n = d.count(MAX_TREE, 21)?;
                let mut v = Vec::with_capacity(n);
                for _ in 0..n {
                    v.push(FrameInfo {
                        id: d.u32()?,
                        parent: d.u32()?,
                        node: d.u32()?,
                        doc: d.u32()?,
                        name: d.str(MAX_NAME)?,
                        url: d.opt_str(MAX_URL)?,
                    });
                }
                FrameIn::Tree(v)
            }
            3 => FrameIn::Opaque {
                node: d.u32()?,
                opaque: d.bool()?,
            },
            4 => FrameIn::Loaded {
                node: d.u32()?,
                gen: d.u32()?,
            },
            9 => FrameIn::Here {
                node: d.u32()?,
                gen: d.u32()?,
                url: d.str(MAX_URL)?,
                html: d.str(MAX_HERE)?,
            },
            5 => FrameIn::Message(FrameMessage {
                from: d.u32()?,
                doc: d.u32()?,
                origin: d.str(MAX_URL)?,
                data: d.str(MAX_POST)?,
            }),
            6 => FrameIn::Wheel(crate::wheel::Wheel::get(d)?),
            8 => FrameIn::Port {
                from: d.u32()?,
                doc: d.u32()?,
                data: d.str(MAX_POST)?,
            },
            7 => FrameIn::Focus(match d.u8()? {
                0 => FocusMove::Active(d.bool()?),
                1 => FocusMove::Enter { back: d.bool()? },
                2 => FocusMove::After {
                    node: d.u32()?,
                    back: d.bool()?,
                },
                _ => return Err(DecodeError("foco desconhecido")),
            }),
            _ => return Err(DecodeError("mensagem de quadro desconhecida")),
        })
    }
}

impl FrameOut {
    pub(crate) fn put(&self, e: &mut Enc) {
        match self {
            FrameOut::Open {
                node,
                gen,
                name,
                source,
                sandbox,
                allow,
                referrer_policy,
            } => {
                e.u8(1);
                e.u32(*node);
                e.u32(*gen);
                e.str(name);
                match source {
                    FrameSource::Url(u) => {
                        e.u8(0);
                        e.str(u);
                    }
                    FrameSource::Inline {
                        url,
                        content_type,
                        body,
                    } => {
                        e.u8(1);
                        e.str(url);
                        e.str(content_type);
                        e.bytes(body);
                    }
                }
                e.opt_str(sandbox.as_deref());
                e.str(allow);
                e.u8(*referrer_policy);
            }
            FrameOut::Renamed { node, name } => {
                e.u8(2);
                e.u32(*node);
                e.str(name);
            }
            FrameOut::Close(node) => {
                e.u8(3);
                e.u32(*node);
            }
            FrameOut::Layout {
                opaque,
                capture,
                slots,
            } => {
                e.u8(4);
                e.bool(*opaque);
                e.bool(*capture);
                e.len(slots.len());
                for s in slots {
                    e.u32(s.node);
                    e.f32(s.width);
                    e.f32(s.height);
                    for v in s.matrix {
                        e.f32(v);
                    }
                    for v in [s.clip.x, s.clip.y, s.clip.w, s.clip.h] {
                        e.u32(v);
                    }
                    e.bool(s.opaque);
                }
            }
            FrameOut::Post {
                to,
                target_origin,
                data,
            } => {
                e.u8(5);
                put_ref(e, *to);
                e.str(target_origin);
                e.str(data);
            }
            FrameOut::Port { to, doc, data } => {
                e.u8(6);
                e.u32(*to);
                e.u32(*doc);
                e.str(data);
            }
            FrameOut::Target { seq, node } => {
                e.u8(7);
                e.u64(*seq);
                e.u32(*node);
            }
            FrameOut::WheelUnused(w) => {
                e.u8(8);
                w.put(e);
            }
            FrameOut::Navigate {
                to,
                url,
                replace,
                post,
                gesture,
            } => {
                e.u8(9);
                put_ref(e, *to);
                e.str(url);
                e.bool(*replace);
                match post {
                    Some(p) => {
                        e.u8(1);
                        e.str(&p.content_type);
                        e.bytes(&p.body);
                    }
                    None => e.u8(0),
                }
                e.bool(*gesture);
            }
            FrameOut::Focus { node, enter } => {
                e.u8(10);
                e.u32(*node);
                e.u8(enter.map_or(0, |b| 1 + u8::from(b)));
            }
            FrameOut::TabOut { back } => {
                e.u8(11);
                e.bool(*back);
            }
            FrameOut::WindowLoad { nav } => {
                e.u8(12);
                e.u64(*nav);
            }
        }
    }

    pub(crate) fn get(d: &mut Dec) -> Result<FrameOut> {
        Ok(match d.u8()? {
            1 => FrameOut::Open {
                node: d.u32()?,
                gen: d.u32()?,
                name: d.str(MAX_NAME)?,
                source: if d.bool()? {
                    FrameSource::Inline {
                        url: d.str(MAX_URL)?,
                        content_type: d.str(1024)?,
                        body: d.bytes(MAX_BODY)?.to_vec(),
                    }
                } else {
                    FrameSource::Url(d.str(MAX_URL)?)
                },
                sandbox: d.opt_str(MAX_ATTR)?,
                allow: d.str(MAX_ATTR)?,
                referrer_policy: match d.u8()? {
                    v if v <= crate::REFERRER_MAX => v,
                    _ => return Err(DecodeError("política de Referer inválida")),
                },
            },
            2 => FrameOut::Renamed {
                node: d.u32()?,
                name: d.str(MAX_NAME)?,
            },
            3 => FrameOut::Close(d.u32()?),
            4 => {
                let (opaque, capture) = (d.bool()?, d.bool()?);
                let n = d.count(MAX_SLOTS, 53)?;
                let mut slots = Vec::with_capacity(n);
                for _ in 0..n {
                    let node = d.u32()?;
                    let width = d.f32_in(0.0, 1.0e6)?;
                    let height = d.f32_in(0.0, 1.0e6)?;
                    let mut matrix = [0.0f32; 6];
                    for v in matrix.iter_mut() {
                        *v = d.f32_in(-1.0e9, 1.0e9)?;
                    }
                    let clip = IRect {
                        x: d.u32()?,
                        y: d.u32()?,
                        w: d.u32()?,
                        h: d.u32()?,
                    };
                    let side = u64::from(crate::msg::MAX_SIDE);
                    if u64::from(clip.x) + u64::from(clip.w) > side
                        || u64::from(clip.y) + u64::from(clip.h) > side
                    {
                        return Err(DecodeError("quadro fora da superfície"));
                    }
                    slots.push(FrameSlot {
                        node,
                        width,
                        height,
                        matrix,
                        clip,
                        opaque: d.bool()?,
                    });
                }
                FrameOut::Layout {
                    opaque,
                    capture,
                    slots,
                }
            }
            5 => FrameOut::Post {
                to: get_ref(d)?,
                target_origin: d.str(MAX_URL)?,
                data: d.str(MAX_POST)?,
            },
            6 => FrameOut::Port {
                to: d.u32()?,
                doc: d.u32()?,
                data: d.str(MAX_POST)?,
            },
            7 => FrameOut::Target {
                seq: d.u64()?,
                node: d.u32()?,
            },
            8 => FrameOut::WheelUnused(crate::wheel::Wheel::get(d)?),
            9 => FrameOut::Navigate {
                to: get_ref(d)?,
                url: d.str(MAX_URL)?,
                replace: d.bool()?,
                post: if d.bool()? {
                    let content_type = d.str(MAX_TEXT)?;
                    if content_type.bytes().any(|b| b < 0x20) {
                        return Err(DecodeError("tipo de conteúdo inválido"));
                    }
                    Some(PostBody {
                        content_type,
                        body: d.bytes(MAX_BODY)?.to_vec(),
                    })
                } else {
                    None
                },
                gesture: d.bool()?,
            },
            10 => FrameOut::Focus {
                node: d.u32()?,
                enter: match d.u8()? {
                    0 => None,
                    1 => Some(false),
                    2 => Some(true),
                    _ => return Err(DecodeError("foco desconhecido")),
                },
            },
            11 => FrameOut::TabOut { back: d.bool()? },
            12 => FrameOut::WindowLoad { nav: d.u64()? },
            _ => return Err(DecodeError("mensagem de quadro desconhecida")),
        })
    }
}
