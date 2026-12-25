//! Mensagens entre o navegador e um processo de página (renderer).
//!
//! Formato no fio: `u32` (tamanho do corpo, little-endian) + corpo. O corpo
//! começa com a etiqueta da mensagem (um byte) e segue com os campos na
//! ordem declarada. As duas pontas checam tetos de tamanho, faixas de
//! números e enumerações; o navegador trata o renderer como hostil e encerra
//! o processo na primeira mensagem inválida.

use crate::ctxmenu::{MenuAsk, MenuFile, MenuOrder};
use crate::dialog::{DialogAnswer, DialogAsk};
pub use crate::eme::{CdmReply, CdmRequest, MseEncryptionMsg};
use crate::fill::{FillCmd, FillEvent};
use crate::find::{FindCmd, FindNote};
use crate::forms::FormState;
use crate::picker::{PickerAnswer, PickerAsk};
use crate::platform::{method_ok, PVal, PermissionKind, PermissionState};
use crate::savepage::{SavePage, SavedPage};
use crate::shot::{ShotCmd, ShotEvent};
use crate::spell::{SpellAsk, SpellReply};
use crate::wire::{Dec, DecodeError, Enc, Result};

/// Versão do protocolo. Muda a cada alteração incompatível no fio.
pub const VERSION: u32 = 24;
/// Assinatura do `Hello` ("RUSH").
pub const MAGIC: u32 = u32::from_le_bytes(*b"RUSH");

/// Teto de uma mensagem inteira.
pub const MAX_MESSAGE: usize = 64 << 20;
/// Teto de um corpo de resposta ou de documento (sobra folga para o resto).
pub const MAX_BODY: usize = MAX_MESSAGE - (1 << 20);
/// Maior código pronto de um script, e a maior chave.
pub const MAX_CODE: usize = MAX_BODY;
pub const MAX_CODE_KEY: usize = 128;
/// Teto de uma URL (o mesmo do Chrome).
/// Texto de uma queda do renderer.
pub const MAX_PANIC: usize = 32 << 10;
pub const MAX_URL: usize = 2 << 20;
/// Teto de textos curtos (título, mensagem de erro, cookie, relatório).
pub const MAX_TEXT: usize = 64 << 10;
/// Políticas de segurança por documento.
pub const MAX_POLICIES: usize = 64;
/// A maior palavra do `cursor` do CSS tem 13 letras.
const MAX_CURSOR: usize = 16;
/// Cabeçalhos por pedido ou resposta.
pub const MAX_HEADERS: usize = 256;
/// Retângulos de dano por quadro.
pub const MAX_RECTS: usize = 256;
/// Lado máximo de uma superfície ou captura (px físicos).
pub const MAX_SIDE: u32 = 16384;
/// Lado máximo de um favicon (px).
pub const MAX_FAVICON_SIDE: u32 = 64;
/// Nome de tecla (`KeyboardEvent.key`).
pub const MAX_KEY: usize = 64;
/// Máximo de entradas em `localStorage` por origem.
pub const MAX_STORAGE_ENTRIES: usize = 4096;
/// Máximo de arquivos selecionados em `<input type="file">`.
pub const MAX_PICKED_FILES: usize = 64;
/// Teto de bytes por arquivo selecionado em `<input type="file">` (16 MiB).
pub const MAX_PICKED_FILE_BYTES: usize = 16 << 20;
/// Corpo de um formulário enviado por `POST`.
pub const MAX_POST: usize = 48 << 20;

/// Corpo de um formulário enviado por `POST`.
#[derive(Clone, Debug, PartialEq)]
pub struct PostBody {
    pub content_type: String,
    pub body: Vec<u8>,
}

/// Arquivo selecionado pelo usuário no seletor nativo (`<input type="file">`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickedFile {
    pub name: String,
    pub mime: String,
    pub bytes: Vec<u8>,
    pub last_modified: u64,
}

// ------------------------------------------------------------------ tipos

/// Teclas modificadoras.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
}

impl Mods {
    fn bits(self) -> u8 {
        self.ctrl as u8 | (self.shift as u8) << 1 | (self.alt as u8) << 2 | (self.meta as u8) << 3
    }

    fn from_bits(b: u8) -> Result<Mods> {
        if b > 0x0F {
            return Err(DecodeError("modificadores inválidos"));
        }
        Ok(Mods {
            ctrl: b & 1 != 0,
            shift: b & 2 != 0,
            alt: b & 4 != 0,
            meta: b & 8 != 0,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
    /// Botões laterais: voltar e avançar.
    Back,
    Forward,
}

/// Entrada do usuário sobre a página. Coordenadas em px CSS relativos ao
/// canto do viewport.
#[derive(Clone, Debug, PartialEq)]
pub enum InputEvent {
    MouseMove {
        x: f32,
        y: f32,
    },
    MouseLeave,
    Click {
        x: f32,
        y: f32,
        button: Button,
        mods: Mods,
    },
    /// A roda girou com o ponteiro onde o último `MouseMove` o deixou.
    Wheel(crate::wheel::Wheel),
    /// Tecla pressionada (`KeyboardEvent.key`).
    Key {
        key: String,
        mods: Mods,
    },
    MouseDown {
        x: f32,
        y: f32,
        button: Button,
        mods: Mods,
    },
    MouseUp {
        x: f32,
        y: f32,
        button: Button,
        mods: Mods,
    },
    KeyDown {
        key: String,
        code: String,
        text: String,
        mods: Mods,
        repeat: bool,
    },
    KeyUp {
        key: String,
        code: String,
        mods: Mods,
    },
    TextInput(String),
    Paste(String),
    /// Colagem com html ou imagem.
    PasteClip(Box<crate::transfer::Clip>),
    /// Arrastar e soltar, conduzido pelo navegador.
    Drag(crate::transfer::DragIn),
    ScrollTo(f32),
    /// Rolagem horizontal da página (a barra de baixo).
    ScrollToX(f32),
    /// Texto do IME: o provisório (troca o anterior) ou, com `commit`, o
    /// definitivo.
    Compose {
        text: String,
        commit: bool,
    },
}

/// Viewport da página: tamanho em px CSS e escala (px físicos por px CSS).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub width: f32,
    pub height: f32,
    pub scale: f32,
}

/// Superfície de memória compartilhada onde o renderer entrega os quadros:
/// `width`×`height` px físicos (`u32` 0x00RRGGBB, linhas contíguas).
/// `handle` é o identificador do objeto já duplicado para o processo do
/// renderer; 0 = sem memória compartilhada (pixels vão na mensagem).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Surface {
    pub width: u32,
    pub height: u32,
    pub handle: u64,
    /// Tamanho do objeto em bytes (cabe `width * height * 4`).
    pub bytes: u64,
}

/// Documento já buscado pelo navegador, entregue para o renderer montar.
#[derive(Clone, Debug, PartialEq)]
pub struct Commit {
    /// Número da navegação (respostas de navegações antigas são ignoradas).
    pub nav: u64,
    /// URL final (depois de redirecionamentos).
    pub url: String,
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
    /// Falha da navegação: o renderer mostra a página de erro.
    pub error: Option<String>,
    /// Políticas de segurança (CSP) do documento; `true`: só avisam.
    pub policy: Vec<(bool, String)>,
    /// O endereço que `'self'` quer dizer, se o do documento não tem site
    /// (`srcdoc`, `blob:`, `data:`); vazio: o do documento.
    pub owner: String,
    /// `Referrer-Policy` (0: nenhuma dita).
    pub referrer: u8,
}

/// Pedido de rede do renderer (espelho de `rush_engine::Request`). As
/// enumerações vão como números; as faixas estão nas constantes `*_MAX`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FetchRequest {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub mode: u8,
    pub credentials: u8,
    pub redirect: u8,
    pub cache: u8,
    pub referrer: Option<String>,
    pub origin: Option<String>,
    pub destination: u8,
    /// `Referrer-Policy` do pedido (0: nenhuma dita).
    pub referrer_policy: u8,
}

pub const MODE_MAX: u8 = 3;
pub const CREDENTIALS_MAX: u8 = 2;
pub const REDIRECT_MAX: u8 = 2;
pub const CACHE_MAX: u8 = 5;
pub const DESTINATION_MAX: u8 = 7;
pub const REFERRER_MAX: u8 = 8;
pub const KIND_MAX: u8 = 3;

/// Resposta de rede (espelho de `rush_engine::Response`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FetchResponse {
    pub url: String,
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub redirected: bool,
    pub kind: u8,
    pub from_cache: bool,
}

/// Um `<video>` composto pelo navegador: o quadro decodificado vai em
/// `dest` (px da superfície; pode passar de `clip`), visível só em `clip`,
/// e por cima o que a página pinta sobre o vídeo (controles, legendas).
#[derive(Debug, Clone, PartialEq)]
pub struct VideoLayer {
    pub id: u32,
    pub dest: [f32; 4],
    pub clip: IRect,
    /// Pixels pré-multiplicados (0xAARRGGBB) do que fica por cima do vídeo,
    /// `clip.w * clip.h`. `None`: igual ao do quadro anterior.
    pub overlay: Option<Vec<u32>>,
}

/// Vídeos compostos por quadro, no máximo.
pub const MAX_VIDEO_LAYERS: usize = 8;

/// Retângulo inteiro (px físicos da superfície).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// Quadro pronto na superfície (ou, sem memória compartilhada, nos
/// `pixels`, retângulo após retângulo).
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub seq: u64,
    /// Última entrada (`ToRenderer::Input::seq`) cujo efeito está no quadro.
    pub input: u64,
    /// Tamanho da superfície para o qual o quadro foi pintado.
    pub width: u32,
    pub height: u32,
    /// Áreas mudadas desde o quadro anterior.
    pub rects: Vec<IRect>,
    pub pixels: Option<Vec<u32>>,
    /// Altura do documento e rolagem (px CSS), para a barra de rolagem.
    pub page_height: f32,
    pub scroll_y: f32,
    /// O mesmo na horizontal.
    pub page_width: f32,
    pub scroll_x: f32,
    /// Custo do quadro no renderer (µs), para medir.
    pub paint_us: u32,
    /// Vídeos que o navegador compõe direto na janela, sem esperar o
    /// renderer (ver [`VideoLayer`]). Lista completa a cada quadro.
    pub videos: Vec<VideoLayer>,
}

/// Onde abrir um link pedido pela página.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disposition {
    Current,
    /// Aba em segundo plano (Ctrl+clique, botão do meio).
    Background,
    /// Nova aba em primeiro plano (`target="_blank"`, `window.open`).
    NewTab,
    /// `window.open` sem gesto recente da pessoa: o navegador bloqueia
    /// (com aviso) a não ser que o site tenha permissão de pop-ups.
    Popup,
    /// Shift+clique: uma janela nova.
    NewWindow,
    /// Ctrl+Shift+clique: aba nova na frente, sem ligação com esta.
    Foreground,
    /// Nesta aba, no lugar da entrada atual do histórico
    /// (`location.replace`).
    Replace,
}

/// Diagnóstico do motor para o rodapé.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PageStats {
    pub nodes: u32,
    pub parse_ms: u32,
    pub layout_ms: f32,
}

/// Preferências do usuário que o renderer aplica (configurações do
/// navegador): valem a partir da próxima página carregada, e as de quadro
/// na hora.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RendererPrefs {
    pub js: bool,
    pub reduced_motion: bool,
    /// `prefers-color-scheme: dark` nas páginas.
    pub dark: bool,
    /// Quadros por segundo: 60, 120 ou 0 (sem limite).
    pub frame_rate: u32,
    pub font_serif: String,
    pub font_sans: String,
    pub font_mono: String,
    /// Tamanho mínimo de fonte (px; 0 = sem mínimo).
    pub min_font_size: f32,
    /// Conferir a ortografia dos campos de texto.
    pub spellcheck: bool,
    /// Alto contraste do Windows: janela, texto, link, botão, texto do botão,
    /// realce, texto do realce e desligado (0xRRGGBB).
    pub contrast: Option<[u32; 8]>,
}

/// Teto de uma mensagem do canal privilegiado (páginas `about:`).
pub const MAX_PRIVILEGED: usize = 16 << 20;
/// Teto de um nome de fonte nas preferências.
pub const MAX_FONT_NAME: usize = 128;
/// Teto de uma mensagem do protocolo das ferramentas de desenvolvedor
/// (resposta com a árvore do DOM, corpo de resposta de rede...).
pub const MAX_DEVTOOLS: usize = 16 << 20;
/// Artigo do modo leitura (JSON).
pub const MAX_READER: usize = 8 << 20;

/// Navegador → renderer.
#[derive(Clone, Debug, PartialEq)]
pub enum ToRenderer {
    /// A entrada do histórico em que vai o próximo `Commit`: quantas há
    /// antes e depois dela e, se ela já foi vista, a rolagem e o que estava
    /// preenchido.
    Entry {
        before: u32,
        after: u32,
        scroll: f32,
        form: FormState,
    },
    /// O documento da navegação `nav` foi pedido e deve chegar em seguida:
    /// dá para ir preparando o ambiente dele.
    Expect {
        nav: u64,
        url: String,
    },
    /// Uma janela aberta por `window.open` desta página fechou.
    WindowClosed(u32),
    /// Primeira mensagem, resposta ao `Hello`.
    Init {
        js: bool,
        reduced_motion: bool,
    },
    /// Impressão da página: `options` são as escolhas da pré-visualização
    /// (JSON). A primeira do documento dispara `beforeprint`.
    Print {
        id: u32,
        options: String,
        job: PrintJob,
    },
    /// Pré-visualização fechada: `afterprint` e o fim da paginação guardada.
    PrintEnd,
    /// Quadros vivos (`<iframe>`; ver [`crate::frames`]).
    Frames(crate::frames::FrameIn),
    Commit(Commit),
    /// Tamanho do viewport e superfície nova (`None`: soltar a memória).
    Resize {
        view: Viewport,
        surface: Option<Surface>,
    },
    Visibility(bool),
    Input {
        seq: u64,
        event: InputEvent,
    },
    /// O navegador terminou de copiar o último quadro: a superfície pode
    /// ser reescrita.
    FrameAck,
    /// Batimento: o renderer responde `Pong` da thread principal.
    Ping(u64),
    FetchDone {
        id: u32,
        result: std::result::Result<FetchResponse, String>,
    },
    CookieValue {
        id: u32,
        value: Option<String>,
    },
    /// Resposta a [`ToBrowser::GetCode`]. `None`: nada guardado.
    CodeValue {
        id: u32,
        code: Option<Vec<u8>>,
    },
    /// Modo sem janela: pintar a página inteira (até `max_height`) quando
    /// terminar de carregar (e o JS sossegar, até `js_wait_ms`).
    Capture {
        max_height: u32,
        js_wait_ms: u32,
    },
    Shutdown,
    StreamHead {
        id: u32,
        resp: FetchResponse,
    },
    StreamChunk {
        id: u32,
        data: Vec<u8>,
    },
    StreamEnd {
        id: u32,
        error: Option<String>,
    },
    WsEvent {
        id: u32,
        event: WsEventMsg,
    },
    /// Para o carregamento da navegação atual sem encerrar o processo.
    Stop,
    /// Busca de texto na página (`Ctrl+F`).
    Find(FindCmd),
    /// Dados do `localStorage` da origem carregados pelo navegador.
    StorageData {
        id: u32,
        entries: Vec<(String, String)>,
    },
    /// Mensagem `window.postMessage` entregue ao renderer.
    PostMessage {
        data: String,
        origin: String,
        source_is_opener: bool,
    },
    /// Informa ao renderer se a aba tem um `window.opener`.
    SetOpener(bool),
    /// Resultado do seletor nativo de arquivos para `<input type="file">`.
    FilePicked {
        id: u32,
        files: Vec<PickedFile>,
    },
    /// Estado atualizado de um `<audio>`/`<video>` no processo do navegador.
    MediaState(MediaStateMsg),
    /// `play()` recusado: reprodução automática bloqueada e sem gesto.
    MediaRefused(u32),
    /// Quadro RGBA8 decodificado de um `<video>` (adaptador de borda).
    MediaFrame {
        id: u32,
        w: u32,
        h: u32,
        rgba: Vec<u8>,
    },
    /// Navegação SPA no histórico (`history.go(delta)` disparando `popstate`).
    /// `url` e `scroll`: a entrada de chegada, para páginas sem JavaScript.
    HistoryGo {
        delta: i32,
        url: String,
        scroll: f32,
    },
    /// Resposta ou evento do CDM (EME).
    Cdm(CdmReply),
    /// Resposta ou aviso do navegador para a página interna (JSON). Só
    /// processos travados num documento `about:` privilegiado recebem.
    Privileged(String),
    /// Preferências do usuário (configurações do navegador).
    Prefs(RendererPrefs),
    /// Resposta a um `ToBrowser::Platform` (mesmo `id`).
    PlatformReply {
        id: u32,
        result: std::result::Result<PVal, String>,
    },
    /// Evento de plataforma sem pedido (`versionchange` do IndexedDB,
    /// `BroadcastChannel`, teclas de mídia, mensagens do Service Worker...).
    PlatformEvent {
        name: String,
        data: PVal,
    },
    /// A janela entrou ou saiu da tela cheia por fora da página (`Esc`,
    /// `F11`): o documento atualiza `fullscreenElement`.
    FullscreenChanged(bool),
    /// Resposta a um `ToBrowser::RequestPermission`.
    PermissionResult {
        id: u32,
        state: PermissionState,
    },
    /// Este processo passa a rodar um Service Worker: `url` é o script
    /// (e a origem travada), `script` o código já buscado pelo navegador.
    StartServiceWorker {
        url: String,
        script: Vec<u8>,
    },
    /// Comando das ferramentas de desenvolvedor para o agente da página
    /// inspecionada (JSON `{id, method, params}`; `about:devtools` manda, o
    /// navegador repassa). O JS da página nunca vê estas mensagens.
    Devtools(String),
    /// Modo leitura: `"extract"` pede o artigo da página.
    Reader(String),
    /// Captura de tela (`shot.rs`).
    Shot(ShotCmd),
    /// Preenche o que a pessoa escolheu no menu do navegador.
    Fill(FillCmd),
    /// O que a pessoa escolheu no calendário, nas horas ou na cor.
    Picked(PickerAnswer),
    /// Resposta a um `ToBrowser::Dialog`: o script da página segue.
    DialogDone(DialogAnswer),
    /// A pessoa quer sair desta página: dispare `beforeunload` e responda
    /// com `BeforeUnloadDone` e o mesmo número.
    BeforeUnload(u64),
    /// O que a pessoa escolheu no menu de contexto.
    Menu(MenuOrder),
    /// Os trechos errados dos textos de [`ToBrowser::Spell`].
    Spelled(SpellReply),
    /// Montar uma cópia do documento para gravar (ver [`crate::savepage`]).
    SavePage(SavePage),
    /// Tela imitada pelo modo responsivo (`None`: a de verdade). O tamanho
    /// vem no `Viewport`; aqui, px físicos por px CSS e toque.
    Device(Option<(f32, bool)>),
}

/// Estado de reprodução de mídia enviado ao renderer.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaStateMsg {
    pub id: u32,
    pub ready_state: u8,
    pub duration: f64,
    pub current_time: f64,
    pub paused: bool,
    pub ended: bool,
    pub error: bool,
    /// Amostras cifradas esperando chave (evento `waitingforkey`).
    pub waiting_for_key: bool,
    /// Tem faixa de som, não está mudo e o volume não é zero.
    pub audible: bool,
    /// A carga de um arquivo; `None` quando a fonte é um `MediaSource`.
    pub file: Option<MediaFileMsg>,
}

/// Como vai a carga do arquivo de um `<audio>`/`<video>`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MediaFileMsg {
    /// O número da carga ([`MediaLoadMsg::load`]).
    pub load: u32,
    /// Buscas atendidas desde a carga.
    pub seeks: u32,
    /// A última busca ainda não tem o que mostrar.
    pub seeking: bool,
    /// Há um pedido em andamento.
    pub loading: bool,
    /// O servidor parou de mandar.
    pub stalled: bool,
    /// Chegaram bytes desde o último aviso.
    pub progress: bool,
    /// O que está guardado (s).
    pub buffered: Vec<(f64, f64)>,
    /// Tamanho do vídeo.
    pub size: Option<(u32, u32)>,
    /// `MediaError.code` (0: nenhum).
    pub failure: u8,
}

/// Carga de um arquivo de mídia.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MediaLoadMsg {
    pub url: String,
    /// Número da carga no elemento: um aviso de outra é velho.
    pub load: u32,
    /// Só o bastante para a duração e o primeiro quadro até o `play()`
    /// (`preload=metadata`).
    pub metadata_only: bool,
    /// `Referrer-Policy` do documento (0: nenhuma dita).
    pub referrer: u8,
    /// O `media-src` de cada política do documento: vale também para onde
    /// um redirecionamento leva.
    pub sources: Vec<String>,
    /// O endereço que `'self'` quer dizer nelas.
    pub page: String,
}

/// Trechos guardados num aviso.
pub const MAX_BUFFERED: usize = 64;

/// Comando de mídia do renderer para o processo do navegador.
#[derive(Clone, Debug, PartialEq)]
pub enum MediaCommandKind {
    Load(MediaLoadMsg),
    Play,
    Pause,
    Seek {
        time_secs: f64,
    },
    SetVolume {
        volume: f32,
        muted: bool,
    },
    Dispose,
    /// O elemento passou a tocar de um `MediaSource`.
    MseOpen,
    /// Configuração das faixas (segmento de inicialização).
    MseTracks(Vec<MseTrackMsg>),
    /// Amostras codificadas.
    MseSamples(Vec<MseSampleMsg>),
    /// `SourceBuffer.remove()`.
    MseRemove {
        keys: Vec<u32>,
        start: f64,
        end: f64,
    },
    MseDuration(f64),
    /// `endOfStream()` (`true`) ou reabertura (`false`).
    MseEnd(bool),
    /// Velocidade de reprodução (`playbackRate`, ex. 0.5, 1.0, 1.5, 2.0).
    SetPlaybackRate(f64),
    /// `HTMLMediaElement.setMediaKeys`: o `MediaKeys` (número da página)
    /// que decifra as amostras deste elemento, ou nenhum.
    SetMediaKeys(Option<u32>),
    /// Caminho protegido (EME com CDM do sistema, como o PlayReady): o
    /// `MediaSource` do elemento passa a tocar no pipeline do sistema. Os
    /// segmentos vão inteiros (sem demux no renderer) pelos comandos
    /// `Protected*`; duração, fim do fluxo, play/pause/busca/volume/
    /// velocidade seguem pelos comandos de sempre.
    ProtectedOpen,
    /// `MediaSource.addSourceBuffer(mime)` no pipeline do sistema. `sb` é o
    /// número do `SourceBuffer` na página.
    ProtectedAddBuffer {
        sb: u32,
        mime: String,
    },
    /// `MediaSource.removeSourceBuffer`.
    ProtectedRemoveBuffer {
        sb: u32,
    },
    /// `SourceBuffer.appendBuffer(data)`: o segmento inteiro, como veio.
    ProtectedAppend {
        sb: u32,
        data: Vec<u8>,
    },
    /// `SourceBuffer.remove(start, end)`.
    ProtectedRemove {
        sb: u32,
        start: f64,
        end: f64,
    },
    /// `SourceBuffer.abort()`.
    ProtectedAbort {
        sb: u32,
    },
    /// `SourceBuffer.timestampOffset`.
    ProtectedTimestampOffset {
        sb: u32,
        offset: f64,
    },
    /// `SourceBuffer.appendWindowStart`/`appendWindowEnd`.
    ProtectedAppendWindow {
        sb: u32,
        start: f64,
        end: f64,
    },
}

/// Teto de um segmento do caminho protegido (um `appendBuffer`).
pub const MAX_PROTECTED_SEGMENT: usize = 48 << 20;
/// Teto de `SourceBuffer`s de um elemento no caminho protegido.
pub const MAX_PROTECTED_BUFFERS: usize = 8;
/// Teto do tipo MIME de um `SourceBuffer`.
pub const MAX_MIME: usize = 1024;

/// Faixa de um `SourceBuffer` (MSE).
#[derive(Clone, Debug, PartialEq)]
pub struct MseTrackMsg {
    pub key: u32,
    pub video: bool,
    pub codec: String,
    /// `avcC` (vídeo) ou `AudioSpecificConfig` (áudio).
    pub config: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub sample_rate: u32,
    pub channels: u16,
}

/// Amostra codificada (MSE), tempos em segundos.
#[derive(Clone, Debug, PartialEq)]
pub struct MseSampleMsg {
    pub key: u32,
    pub pts: f64,
    pub dts: f64,
    pub duration: f64,
    pub keyframe: bool,
    pub data: Vec<u8>,
    /// Amostra cifrada: como decifrá-la.
    pub enc: Option<MseEncryptionMsg>,
}

/// Faixas por segmento de inicialização.
pub const MAX_MSE_TRACKS: usize = 16;
/// Amostras por mensagem.
pub const MAX_MSE_SAMPLES: usize = 1 << 16;
/// Configuração de codec (`avcC`/ASC).
pub const MAX_CODEC_CONFIG: usize = 64 << 10;
/// Tempo de mídia aceito (s): fora disso o renderer está mentindo.
const MAX_MEDIA_TIME: f64 = 1e9;

fn media_time(d: &mut Dec, allow_inf: bool) -> Result<f64> {
    let t = f64::from_bits(d.u64()?);
    if t.is_nan() || t.abs() > MAX_MEDIA_TIME && !(allow_inf && t.is_infinite()) {
        return Err(DecodeError("tempo de mídia inválido"));
    }
    Ok(t)
}

/// Evento de WebSocket no IPC (espelho de `rush_engine::SocketEvent`).
/// O que uma página pode fazer com uma janela (`w.close()`…).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowOp {
    Close,
    Focus,
    /// `w.location = url`.
    Navigate(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WsEventMsg {
    Open {
        protocol: String,
        extensions: String,
    },
    Text(String),
    Binary(Vec<u8>),
    Error(String),
    Closed {
        code: u16,
        reason: String,
        clean: bool,
    },
}

/// Teto das escolhas de impressão (JSON) e do intervalo de páginas.
pub const MAX_PRINT_OPTIONS: usize = 4 << 10;
/// Teto de pixels de uma página rasterizada para a impressora.
pub const MAX_PRINT_PX: u64 = 14_000_000;

/// O que o navegador pede da impressão de uma página.
#[derive(Clone, Debug, PartialEq)]
pub enum PrintJob {
    /// Só paginar (quantas páginas e de que tamanho).
    Layout,
    /// Miniatura (ou pré-visualização) de uma página com `width` px.
    Thumb { page: u32, width: u32 },
    /// O PDF das páginas do intervalo (`"1-3, 5"`; vazio = todas).
    Pdf { pages: String },
    /// Uma página rasterizada a `dpi` pontos por polegada (impressora).
    Raster { page: u32, dpi: u32 },
}

/// Resultado de um [`PrintJob`].
#[derive(Clone, Debug, PartialEq)]
pub struct PrintOut {
    pub pages: u32,
    /// Papel efetivo em mm (o `@page` pode trocar o escolhido).
    pub page_mm: (f32, f32),
    /// Dimensões de `data` para miniaturas e rasters (pixels BGRA).
    pub width: u32,
    pub height: u32,
    /// PDF, pixels `0xAARRGGBB` em little-endian ou nada (`Layout`).
    pub data: Vec<u8>,
}

/// Renderer → navegador.
#[derive(Clone, Debug, PartialEq)]
pub enum ToBrowser {
    Hello {
        version: u32,
        pid: u32,
    },
    /// Quadros vivos (`<iframe>`; ver [`crate::frames`]).
    Frames(crate::frames::FrameOut),
    /// Resposta a [`ToRenderer::Print`].
    Printed {
        id: u32,
        result: std::result::Result<PrintOut, String>,
    },
    Fetch {
        id: u32,
        req: FetchRequest,
    },
    GetCookie {
        id: u32,
        url: String,
    },
    /// O código pronto de um script, se este site o guardou.
    GetCode {
        id: u32,
        key: String,
    },
    /// Guarda o código pronto de um script do documento da navegação `nav`.
    /// Vazio: esse script não se guarda.
    PutCode {
        nav: u64,
        key: String,
        code: Vec<u8>,
    },
    SetCookie {
        url: String,
        cookie: String,
    },
    /// O documento da navegação `nav` foi montado.
    Committed {
        nav: u64,
        url: String,
        title: String,
    },
    /// Imagens e fontes da navegação chegaram.
    Loaded {
        nav: u64,
    },
    Title(String),
    /// URL nova sem navegação (`history.replaceState`).
    Url(String),
    /// URL nova empurrada no histórico (`history.pushState`).
    HistoryPush(String),
    /// A página quer andar no histórico da aba (`history.go`).
    HistoryGo(i32),
    Frame(Frame),
    /// O ponteiro que a página quer: uma palavra do `cursor` do CSS.
    Cursor(String),
    HoverLink(Option<String>),
    /// A dica (`title`) do que está sob o ponteiro.
    Hint(Option<String>),
    Open {
        url: String,
        disposition: Disposition,
    },
    /// Onde está o campo em que a pessoa compõe (px CSS da página), para o
    /// IME pôr a lista de candidatos.
    ComposeArea {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
    /// O renderer está caindo: mensagem e pilha, para o registro local.
    Panic(String),
    /// `window.open`: a página chama a aba ou janela nova de `id`.
    OpenWindow {
        id: u32,
        url: String,
        /// O terceiro argumento, como veio (`"width=500,height=600"`).
        features: String,
        /// Houve um clique ou tecla há pouco.
        gesture: bool,
    },
    /// A página mexe numa janela que abriu (`id`) ou nela mesma (0).
    WindowOp {
        id: u32,
        op: WindowOp,
    },
    Reload,
    Pong(u64),
    Stats(PageStats),
    Captured {
        width: u32,
        height: u32,
        pixels: Vec<u32>,
        report: String,
    },
    FetchStream {
        id: u32,
        req: FetchRequest,
    },
    /// Desiste de um pedido (em partes ou não).
    StreamCancel(u32),
    /// A página recebeu mais `bytes` do corpo em partes `id`. O navegador só
    /// manda o que falta depois disto.
    StreamAck {
        id: u32,
        bytes: u32,
    },
    /// A página mostra ela mesma o vídeo, ou o copiou para um canvas: quer o
    /// próximo quadro dele ([`ToRenderer::MediaFrame`]). Sem isto só chega um
    /// de vez em quando.
    NextFrame(u32),
    WsOpen {
        id: u32,
        url: String,
        protocols: Vec<String>,
    },
    WsSend {
        id: u32,
        binary: bool,
        data: Vec<u8>,
    },
    WsClose {
        id: u32,
        code: u16,
        reason: String,
    },
    Copy(String),
    Find(FindNote),
    /// O que está preenchido na página (muda conforme a pessoa mexe).
    Form(FormState),
    Favicon {
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
    /// O leitor de PDF salva o arquivo que está aberto, sem buscar de novo.
    SavePdf {
        filename: String,
        data: Vec<u8>,
    },
    Download {
        url: String,
        filename: Option<String>,
    },
    /// Pedaço de um arquivo feito pela página, para Downloads.
    Save(crate::save::SaveChunk),
    GetStorage {
        id: u32,
        url: String,
    },
    SetStorage {
        url: String,
        entries: Vec<(String, String)>,
    },
    PostMessage {
        target_origin: String,
        data: String,
        source_url: String,
        to_opener: bool,
    },
    PickFile {
        id: u32,
        accept: String,
        multiple: bool,
    },
    /// Comando de reprodução para `<audio>`/`<video>`.
    MediaCommand {
        id: u32,
        cmd: MediaCommandKind,
    },
    /// Pedido de tela cheia (`requestFullscreen` / `exitFullscreen`).
    Fullscreen(bool),
    /// Pedido ao CDM (EME).
    Cdm(CdmRequest),
    /// Mensagem de uma página interna privilegiada (`about:settings`) ao
    /// navegador (JSON). O navegador confere o documento travado no
    /// processo; de qualquer outro, é violação de protocolo.
    Privileged(String),
    /// Chamada a um serviço de plataforma (ver [`crate::platform`]); a
    /// resposta volta em `ToRenderer::PlatformReply` com o mesmo `id`.
    /// A origem é a do processo (trava do navegador), nunca a que a página diz.
    Platform {
        id: u32,
        method: String,
        args: PVal,
    },
    /// Ponto único de permissão: a página quer saber (`prompt: false`) ou
    /// pedir (`prompt: true`) acesso a `kind`. `gesture`: houve ativação do
    /// usuário recente. A resposta é `ToRenderer::PermissionResult`.
    RequestPermission {
        id: u32,
        kind: PermissionKind,
        prompt: bool,
        gesture: bool,
    },
    /// Resposta (`{id, result}`/`{id, error}`) ou evento (`{event, data}`)
    /// do agente das ferramentas de desenvolvedor. O navegador só repassa a
    /// um `about:devtools` ligado a esta aba; sem ninguém olhando, descarta.
    Devtools(String),
    /// Modo leitura: `{"ready": bool}` quando muda, ou `{"article": {...}}`
    /// (`null` se não há artigo) em resposta a `ToRenderer::Reader`.
    Reader(String),
    /// Captura de tela: elemento apontado e faixas de pixels (`shot.rs`).
    Shot(ShotEvent),
    /// Campos de senha e de endereço (ver [`crate::fill`]).
    Fill(FillEvent),
    /// Abrir o seletor de um campo (ver [`crate::picker`]).
    Picker(PickerAsk),
    /// `alert()`, `confirm()` ou `prompt()` (ver [`crate::dialog`]).
    Dialog(DialogAsk),
    /// O documento da navegação `nav` tem (ou deixou de ter) quem escute
    /// `beforeunload`: sair dele passa por `ToRenderer::BeforeUnload`.
    UnloadGuard {
        nav: u64,
        on: bool,
    },
    /// Resposta a `ToRenderer::BeforeUnload`. `block`: a página pediu para
    /// avisar a pessoa antes de sair.
    BeforeUnloadDone {
        id: u64,
        block: bool,
    },
    /// Botão direito (ou tecla Menu) na página: o que há ali (ver
    /// [`crate::ctxmenu`]).
    Menu(Box<MenuAsk>),
    /// Textos do campo em foco, para o corretor ortográfico (ver
    /// [`crate::spell`]).
    Spell(SpellAsk),
    /// A imagem pedida com `MenuCmd::Image`.
    MenuFile(MenuFile),
    /// Arrastar e soltar: o que a página de origem leva e o que a de baixo do
    /// ponteiro responde.
    Drag(crate::transfer::DragOut),
    /// Um arquivo da cópia pedida com `ToRenderer::SavePage`.
    SavedPage(SavedPage),
    /// A página não cancelou a tecla com `Ctrl` do `Input` desse número: um
    /// atalho que espera por ela (`Ctrl+S`) pode agir.
    KeyFree(u64),
    /// Uma entrada cujo efeito é da janela (zoom, voltar e avançar).
    Unhandled(crate::wheel::Unhandled),
    /// Formulário enviado por `POST` no documento principal. O navegador
    /// confere o endereço e navega levando o corpo.
    NavigatePost {
        url: String,
        post: PostBody,
    },
    /// Há (ou não há mais) algo que a pessoa digitou ou marcou e a página
    /// ainda não enviou: a aba não dorme.
    Typed(bool),
}

// --------------------------------------------------------------- validação

/// Caracteres de `token` (RFC 9110): nomes de método e de cabeçalho.
fn is_token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

fn header_value_ok(s: &str) -> bool {
    !s.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
}

const MAX_HEADER_NAME: usize = 1024;

fn header_ok(k: &str, v: &str) -> bool {
    k.len() <= MAX_HEADER_NAME && v.len() <= MAX_TEXT && is_token(k) && header_value_ok(v)
}

/// Só os que [`get_headers`] aceita: um cabeçalho estranho do servidor não
/// pode encerrar quem o lê.
fn put_headers(e: &mut Enc, h: &[(String, String)]) {
    let ok = || h.iter().filter(|(k, v)| header_ok(k, v)).take(MAX_HEADERS);
    e.len(ok().count());
    for (k, v) in ok() {
        e.str(k);
        e.str(v);
    }
}

fn get_headers(d: &mut Dec) -> Result<Vec<(String, String)>> {
    let n = d.count(MAX_HEADERS, 8)?;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let k = d.str(MAX_HEADER_NAME)?;
        let v = d.str(MAX_TEXT)?;
        if !header_ok(&k, &v) {
            return Err(DecodeError("cabeçalho inválido"));
        }
        out.push((k, v));
    }
    Ok(out)
}

fn put_media_file(e: &mut Enc, f: &MediaFileMsg) {
    e.u32(f.load);
    e.u32(f.seeks);
    e.bool(f.seeking);
    e.bool(f.loading);
    e.bool(f.stalled);
    e.bool(f.progress);
    e.len(f.buffered.len());
    for (a, b) in &f.buffered {
        e.u64(a.to_bits());
        e.u64(b.to_bits());
    }
    let (w, h) = f.size.unwrap_or_default();
    e.u32(w);
    e.u32(h);
    e.u8(f.failure);
}

fn get_media_file(d: &mut Dec) -> Result<MediaFileMsg> {
    Ok(MediaFileMsg {
        load: d.u32()?,
        seeks: d.u32()?,
        seeking: d.bool()?,
        loading: d.bool()?,
        stalled: d.bool()?,
        progress: d.bool()?,
        buffered: {
            let n = d.count(MAX_BUFFERED, 16)?;
            let mut last = 0.0;
            let mut out = Vec::with_capacity(n);
            for _ in 0..n {
                let (a, b) = (f64::from_bits(d.u64()?), f64::from_bits(d.u64()?));
                if !(a >= last && b >= a && b.is_finite()) {
                    return Err(DecodeError("trecho de mídia inválido"));
                }
                last = b;
                out.push((a, b));
            }
            out
        },
        size: {
            let s = (d.u32()?, d.u32()?);
            (s.0 > 0 && s.1 > 0).then_some(s)
        },
        failure: small(d, 4)?,
    })
}

fn small(d: &mut Dec, max: u8) -> Result<u8> {
    let v = d.u8()?;
    if v > max {
        return Err(DecodeError("enumeração fora da faixa"));
    }
    Ok(v)
}

fn put_view(e: &mut Enc, v: &Viewport) {
    e.f32(v.width);
    e.f32(v.height);
    e.f32(v.scale);
}

fn get_view(d: &mut Dec) -> Result<Viewport> {
    Ok(Viewport {
        width: d.f32_in(0.0, 100_000.0)?,
        height: d.f32_in(0.0, 100_000.0)?,
        scale: d.f32_in(0.1, 16.0)?,
    })
}

fn get_button(d: &mut Dec) -> Result<Button> {
    Ok(match d.u8()? {
        0 => Button::Left,
        1 => Button::Middle,
        2 => Button::Right,
        3 => Button::Back,
        4 => Button::Forward,
        _ => return Err(DecodeError("botão inválido")),
    })
}

pub(crate) fn put_mods(e: &mut Enc, m: Mods) {
    e.u8(m.bits());
}

pub(crate) fn get_mods(d: &mut Dec) -> Result<Mods> {
    Mods::from_bits(d.u8()?)
}

/// Coordenada de ponteiro: generosa (o ponteiro pode sair do viewport),
/// mas finita e limitada.
fn get_coord(d: &mut Dec) -> Result<f32> {
    d.f32_in(-1.0e6, 1.0e6)
}

fn put_req(e: &mut Enc, req: &FetchRequest) {
    e.str(&req.url);
    e.str(&req.method);
    put_headers(e, &req.headers);
    match &req.body {
        Some(b) => {
            e.u8(1);
            e.bytes(b);
        }
        None => e.u8(0),
    }
    e.u8(req.mode);
    e.u8(req.credentials);
    e.u8(req.redirect);
    e.u8(req.cache);
    e.opt_str(req.referrer.as_deref());
    e.opt_str(req.origin.as_deref());
    e.u8(req.destination);
    e.u8(req.referrer_policy);
}

fn get_req(d: &mut Dec) -> Result<FetchRequest> {
    let url = d.str(MAX_URL)?;
    let method = d.str(32)?;
    if !is_token(&method) {
        return Err(DecodeError("método inválido"));
    }
    let headers = get_headers(d)?;
    let body = if d.bool()? {
        Some(d.bytes(MAX_BODY)?.to_vec())
    } else {
        None
    };
    Ok(FetchRequest {
        url,
        method,
        headers,
        body,
        mode: small(d, MODE_MAX)?,
        credentials: small(d, CREDENTIALS_MAX)?,
        redirect: small(d, REDIRECT_MAX)?,
        cache: small(d, CACHE_MAX)?,
        referrer: d.opt_str(MAX_URL)?,
        origin: d.opt_str(MAX_URL)?,
        destination: small(d, DESTINATION_MAX)?,
        referrer_policy: small(d, REFERRER_MAX)?,
    })
}

fn put_resp(e: &mut Enc, r: &FetchResponse) {
    e.str(&r.url);
    e.u16(r.status);
    e.str(&r.status_text);
    put_headers(e, &r.headers);
    e.bytes(&r.body);
    e.bool(r.redirected);
    e.u8(r.kind);
    e.bool(r.from_cache);
}

fn get_resp(d: &mut Dec) -> Result<FetchResponse> {
    Ok(FetchResponse {
        url: d.str(MAX_URL)?,
        status: d.u16()?,
        status_text: d.str(1024)?,
        headers: get_headers(d)?,
        body: d.bytes(MAX_BODY)?.to_vec(),
        redirected: d.bool()?,
        kind: small(d, KIND_MAX)?,
        from_cache: d.bool()?,
    })
}

// ----------------------------------------------------------- codificação

impl ToRenderer {
    /// Mensagem pronta para escrever no canal (com o prefixo de tamanho).
    pub fn encode(&self) -> Vec<u8> {
        match self {
            ToRenderer::Init { js, reduced_motion } => {
                let mut e = Enc::new(1);
                e.bool(*js);
                e.bool(*reduced_motion);
                e.finish()
            }
            ToRenderer::Commit(c) => {
                let mut e = Enc::new(2);
                e.u64(c.nav);
                e.str(&c.url);
                e.u16(c.status);
                e.str(&c.content_type);
                e.bytes(&c.body);
                e.opt_str(c.error.as_deref());
                e.len(c.policy.len());
                for (report_only, p) in &c.policy {
                    e.bool(*report_only);
                    e.str(p);
                }
                e.str(&c.owner);
                e.u8(c.referrer);
                e.finish()
            }
            ToRenderer::Resize { view, surface } => {
                let mut e = Enc::new(3);
                put_view(&mut e, view);
                match surface {
                    Some(s) => {
                        e.u8(1);
                        e.u32(s.width);
                        e.u32(s.height);
                        e.u64(s.handle);
                        e.u64(s.bytes);
                    }
                    None => e.u8(0),
                }
                e.finish()
            }
            ToRenderer::Visibility(v) => {
                let mut e = Enc::new(4);
                e.bool(*v);
                e.finish()
            }
            ToRenderer::Input { seq, event } => {
                let mut e = Enc::new(5);
                e.u64(*seq);
                match event {
                    InputEvent::MouseMove { x, y } => {
                        e.u8(0);
                        e.f32(*x);
                        e.f32(*y);
                    }
                    InputEvent::MouseLeave => e.u8(1),
                    InputEvent::Click { x, y, button, mods } => {
                        e.u8(2);
                        e.f32(*x);
                        e.f32(*y);
                        e.u8(*button as u8);
                        put_mods(&mut e, *mods);
                    }
                    InputEvent::Wheel(w) => {
                        e.u8(3);
                        w.put(&mut e);
                    }
                    InputEvent::Key { key, mods } => {
                        e.u8(4);
                        e.str(key);
                        put_mods(&mut e, *mods);
                    }
                    InputEvent::MouseDown { x, y, button, mods } => {
                        e.u8(5);
                        e.f32(*x);
                        e.f32(*y);
                        e.u8(*button as u8);
                        put_mods(&mut e, *mods);
                    }
                    InputEvent::MouseUp { x, y, button, mods } => {
                        e.u8(6);
                        e.f32(*x);
                        e.f32(*y);
                        e.u8(*button as u8);
                        put_mods(&mut e, *mods);
                    }
                    InputEvent::KeyDown {
                        key,
                        code,
                        text,
                        mods,
                        repeat,
                    } => {
                        e.u8(7);
                        e.str(key);
                        e.str(code);
                        e.str(text);
                        put_mods(&mut e, *mods);
                        e.bool(*repeat);
                    }
                    InputEvent::KeyUp { key, code, mods } => {
                        e.u8(8);
                        e.str(key);
                        e.str(code);
                        put_mods(&mut e, *mods);
                    }
                    InputEvent::TextInput(s) => {
                        e.u8(9);
                        e.str(s);
                    }
                    InputEvent::Paste(s) => {
                        e.u8(10);
                        e.str(s);
                    }
                    InputEvent::PasteClip(c) => {
                        e.u8(171);
                        c.put(&mut e);
                    }
                    InputEvent::Drag(v) => {
                        e.u8(170);
                        v.put(&mut e);
                    }
                    InputEvent::ScrollTo(y) => {
                        e.u8(11);
                        e.f32(*y);
                    }
                    InputEvent::ScrollToX(x) => {
                        e.u8(20);
                        e.f32(*x);
                    }
                    InputEvent::Compose { text, commit } => {
                        e.u8(12);
                        e.str(text);
                        e.bool(*commit);
                    }
                }
                e.finish()
            }
            ToRenderer::FrameAck => Enc::new(6).finish(),
            ToRenderer::Ping(n) => {
                let mut e = Enc::new(7);
                e.u64(*n);
                e.finish()
            }
            ToRenderer::FetchDone { id, result } => {
                let mut e = Enc::new(8);
                e.u32(*id);
                match result {
                    Ok(r) => {
                        e.u8(1);
                        put_resp(&mut e, r);
                    }
                    Err(msg) => {
                        e.u8(0);
                        e.str(msg);
                    }
                }
                e.finish()
            }
            ToRenderer::CodeValue { id, code } => {
                let mut e = Enc::new(32);
                e.u32(*id);
                e.bool(code.is_some());
                e.bytes(code.as_deref().unwrap_or_default());
                e.finish()
            }
            ToRenderer::CookieValue { id, value } => {
                let mut e = Enc::new(9);
                e.u32(*id);
                e.opt_str(value.as_deref());
                e.finish()
            }
            ToRenderer::Capture {
                max_height,
                js_wait_ms,
            } => {
                let mut e = Enc::new(10);
                e.u32(*max_height);
                e.u32(*js_wait_ms);
                e.finish()
            }
            ToRenderer::Shutdown => Enc::new(11).finish(),
            ToRenderer::StreamHead { id, resp } => {
                let mut e = Enc::new(12);
                e.u32(*id);
                put_resp(&mut e, resp);
                e.finish()
            }
            ToRenderer::StreamChunk { id, data } => {
                let mut e = Enc::new(13);
                e.u32(*id);
                e.bytes(data);
                e.finish()
            }
            ToRenderer::StreamEnd { id, error } => {
                let mut e = Enc::new(14);
                e.u32(*id);
                e.opt_str(error.as_deref());
                e.finish()
            }
            ToRenderer::WsEvent { id, event } => {
                let mut e = Enc::new(15);
                e.u32(*id);
                match event {
                    WsEventMsg::Open {
                        protocol,
                        extensions,
                    } => {
                        e.u8(0);
                        e.str(protocol);
                        e.str(extensions);
                    }
                    WsEventMsg::Text(t) => {
                        e.u8(1);
                        e.str(t);
                    }
                    WsEventMsg::Binary(b) => {
                        e.u8(2);
                        e.bytes(b);
                    }
                    WsEventMsg::Error(err) => {
                        e.u8(3);
                        e.str(err);
                    }
                    WsEventMsg::Closed {
                        code,
                        reason,
                        clean,
                    } => {
                        e.u8(4);
                        e.u16(*code);
                        e.str(reason);
                        e.bool(*clean);
                    }
                }
                e.finish()
            }
            ToRenderer::Stop => Enc::new(16).finish(),
            ToRenderer::Find(c) => {
                let mut e = Enc::new(17);
                crate::find::put_cmd(&mut e, c);
                e.finish()
            }
            ToRenderer::StorageData { id, entries } => {
                let mut e = Enc::new(19);
                e.u32(*id);
                e.len(entries.len());
                for (k, v) in entries {
                    e.str(k);
                    e.str(v);
                }
                e.finish()
            }
            ToRenderer::PostMessage {
                data,
                origin,
                source_is_opener,
            } => {
                let mut e = Enc::new(20);
                e.str(data);
                e.str(origin);
                e.bool(*source_is_opener);
                e.finish()
            }
            ToRenderer::SetOpener(v) => {
                let mut e = Enc::new(21);
                e.bool(*v);
                e.finish()
            }
            ToRenderer::FilePicked { id, files } => {
                let mut e = Enc::new(22);
                e.u32(*id);
                crate::transfer::put_files(&mut e, files);
                e.finish()
            }
            ToRenderer::MediaState(st) => {
                let mut e = Enc::new(23);
                e.u32(st.id);
                e.u8(st.ready_state);
                e.u64(st.duration.to_bits());
                e.u64(st.current_time.to_bits());
                e.bool(st.paused);
                e.bool(st.ended);
                e.bool(st.error);
                e.bool(st.waiting_for_key);
                e.bool(st.audible);
                e.bool(st.file.is_some());
                if let Some(f) = &st.file {
                    put_media_file(&mut e, f);
                }
                e.finish()
            }
            ToRenderer::MediaRefused(id) => {
                let mut e = Enc::new(180);
                e.u32(*id);
                e.finish()
            }
            ToRenderer::MediaFrame { id, w, h, rgba } => {
                let mut e = Enc::new(24);
                e.u32(*id);
                e.u32(*w);
                e.u32(*h);
                e.bytes(rgba);
                e.finish()
            }
            ToRenderer::Entry {
                before,
                after,
                scroll,
                form,
            } => {
                let mut e = Enc::new(84);
                e.u32(*before);
                e.u32(*after);
                e.f32(*scroll);
                form.put(&mut e);
                e.finish()
            }
            ToRenderer::Expect { nav, url } => {
                let mut e = Enc::new(83);
                e.u64(*nav);
                e.str(url);
                e.finish()
            }
            ToRenderer::HistoryGo { delta, url, scroll } => {
                let mut e = Enc::new(25);
                e.u32(*delta as u32);
                e.str(url);
                e.f32(*scroll);
                e.finish()
            }
            ToRenderer::Cdm(r) => {
                let mut e = Enc::new(26);
                crate::eme::put_reply(&mut e, r);
                e.finish()
            }
            ToRenderer::Privileged(m) => {
                let mut e = Enc::new(64);
                e.str(m);
                e.finish()
            }
            ToRenderer::Reader(m) => {
                let mut e = Enc::new(100);
                e.str(m);
                e.finish()
            }
            ToRenderer::Devtools(m) => {
                let mut e = Enc::new(80);
                e.str(m);
                e.finish()
            }
            ToRenderer::Shot(c) => {
                let mut e = Enc::new(81);
                crate::shot::put_cmd(&mut e, c);
                e.finish()
            }
            ToRenderer::Picked(a) => {
                let mut e = Enc::new(122);
                crate::picker::put_answer(&mut e, a);
                e.finish()
            }
            ToRenderer::DialogDone(a) => {
                let mut e = Enc::new(130);
                crate::dialog::put_answer(&mut e, a);
                e.finish()
            }
            ToRenderer::BeforeUnload(id) => {
                let mut e = Enc::new(131);
                e.u64(*id);
                e.finish()
            }
            ToRenderer::Menu(o) => {
                let mut e = Enc::new(140);
                crate::ctxmenu::put_order(&mut e, o);
                e.finish()
            }
            ToRenderer::SavePage(o) => {
                let mut e = Enc::new(141);
                crate::savepage::put_order(&mut e, o);
                e.finish()
            }
            ToRenderer::Spelled(r) => {
                let mut e = Enc::new(201);
                crate::spell::put_reply(&mut e, r);
                e.finish()
            }
            ToRenderer::Fill(c) => {
                let mut e = Enc::new(120);
                crate::fill::put_cmd(&mut e, c);
                e.finish()
            }
            ToRenderer::Device(v) => {
                let mut e = Enc::new(82);
                let (dpr, touch) = v.unwrap_or((0.0, false));
                e.f32(dpr);
                e.bool(touch);
                e.finish()
            }
            ToRenderer::WindowClosed(id) => {
                let mut e = Enc::new(96);
                e.u32(*id);
                e.finish()
            }
            ToRenderer::Prefs(p) => {
                let mut e = Enc::new(65);
                e.bool(p.js);
                e.bool(p.reduced_motion);
                e.bool(p.dark);
                e.u32(p.frame_rate);
                e.str(&p.font_serif);
                e.str(&p.font_sans);
                e.str(&p.font_mono);
                e.f32(p.min_font_size);
                e.bool(p.spellcheck);
                e.bool(p.contrast.is_some());
                for c in p.contrast.iter().flatten() {
                    e.u32(*c);
                }
                e.finish()
            }
            ToRenderer::PlatformReply { id, result } => {
                let mut e = Enc::new(27);
                e.u32(*id);
                match result {
                    Ok(v) => {
                        e.bool(true);
                        v.put(&mut e);
                    }
                    Err(msg) => {
                        e.bool(false);
                        e.str(msg);
                    }
                }
                e.finish()
            }
            ToRenderer::PlatformEvent { name, data } => {
                let mut e = Enc::new(28);
                e.str(name);
                data.put(&mut e);
                e.finish()
            }
            ToRenderer::FullscreenChanged(on) => {
                let mut e = Enc::new(29);
                e.bool(*on);
                e.finish()
            }
            ToRenderer::PermissionResult { id, state } => {
                let mut e = Enc::new(30);
                e.u32(*id);
                state.put(&mut e);
                e.finish()
            }
            ToRenderer::StartServiceWorker { url, script } => {
                let mut e = Enc::new(31);
                e.str(url);
                e.bytes(script);
                e.finish()
            }
            ToRenderer::Print { id, options, job } => {
                let mut e = Enc::new(40);
                e.u32(*id);
                e.str(options);
                match job {
                    PrintJob::Layout => e.u8(0),
                    PrintJob::Thumb { page, width } => {
                        e.u8(1);
                        e.u32(*page);
                        e.u32(*width);
                    }
                    PrintJob::Pdf { pages } => {
                        e.u8(2);
                        e.str(pages);
                    }
                    PrintJob::Raster { page, dpi } => {
                        e.u8(3);
                        e.u32(*page);
                        e.u32(*dpi);
                    }
                }
                e.finish()
            }
            ToRenderer::PrintEnd => Enc::new(41).finish(),
            ToRenderer::Frames(f) => {
                let mut e = Enc::new(110);
                f.put(&mut e);
                e.finish()
            }
        }
    }

    /// Decodifica o corpo de uma mensagem (sem o prefixo de tamanho).
    pub fn decode(b: &[u8]) -> Result<ToRenderer> {
        let mut d = Dec::new(b);
        let m = match d.u8()? {
            1 => ToRenderer::Init {
                js: d.bool()?,
                reduced_motion: d.bool()?,
            },
            2 => ToRenderer::Commit(Commit {
                nav: d.u64()?,
                url: d.str(MAX_URL)?,
                status: d.u16()?,
                content_type: d.str(1024)?,
                body: d.bytes(MAX_BODY)?.to_vec(),
                error: d.opt_str(MAX_TEXT)?,
                policy: {
                    let n = d.count(MAX_POLICIES, 5)?;
                    (0..n)
                        .map(|_| Ok((d.bool()?, d.str(MAX_TEXT)?)))
                        .collect::<Result<_>>()?
                },
                owner: d.str(MAX_URL)?,
                referrer: small(&mut d, REFERRER_MAX)?,
            }),
            3 => {
                let view = get_view(&mut d)?;
                let surface = if d.bool()? {
                    let s = Surface {
                        width: d.u32()?,
                        height: d.u32()?,
                        handle: d.u64()?,
                        bytes: d.u64()?,
                    };
                    if s.width > MAX_SIDE
                        || s.height > MAX_SIDE
                        || (s.handle != 0 && s.bytes < s.width as u64 * s.height as u64 * 4)
                    {
                        return Err(DecodeError("superfície inválida"));
                    }
                    Some(s)
                } else {
                    None
                };
                ToRenderer::Resize { view, surface }
            }
            4 => ToRenderer::Visibility(d.bool()?),
            5 => {
                let seq = d.u64()?;
                let event = match d.u8()? {
                    0 => InputEvent::MouseMove {
                        x: get_coord(&mut d)?,
                        y: get_coord(&mut d)?,
                    },
                    1 => InputEvent::MouseLeave,
                    2 => InputEvent::Click {
                        x: get_coord(&mut d)?,
                        y: get_coord(&mut d)?,
                        button: get_button(&mut d)?,
                        mods: get_mods(&mut d)?,
                    },
                    3 => InputEvent::Wheel(crate::wheel::Wheel::get(&mut d)?),
                    4 => InputEvent::Key {
                        key: d.str(MAX_KEY)?,
                        mods: get_mods(&mut d)?,
                    },
                    5 => InputEvent::MouseDown {
                        x: get_coord(&mut d)?,
                        y: get_coord(&mut d)?,
                        button: get_button(&mut d)?,
                        mods: get_mods(&mut d)?,
                    },
                    6 => InputEvent::MouseUp {
                        x: get_coord(&mut d)?,
                        y: get_coord(&mut d)?,
                        button: get_button(&mut d)?,
                        mods: get_mods(&mut d)?,
                    },
                    7 => InputEvent::KeyDown {
                        key: d.str(MAX_KEY)?,
                        code: d.str(MAX_KEY)?,
                        text: d.str(MAX_TEXT)?,
                        mods: get_mods(&mut d)?,
                        repeat: d.bool()?,
                    },
                    8 => InputEvent::KeyUp {
                        key: d.str(MAX_KEY)?,
                        code: d.str(MAX_KEY)?,
                        mods: get_mods(&mut d)?,
                    },
                    9 => InputEvent::TextInput(d.str(MAX_TEXT)?),
                    10 => InputEvent::Paste(d.str(MAX_BODY)?),
                    170 => InputEvent::Drag(crate::transfer::DragIn::get(&mut d)?),
                    171 => InputEvent::PasteClip(Box::new(crate::transfer::Clip::get(&mut d)?)),
                    11 => InputEvent::ScrollTo(d.f32_in(0.0, 1.0e9)?),
                    20 => InputEvent::ScrollToX(d.f32_in(0.0, 1.0e9)?),
                    12 => InputEvent::Compose {
                        text: d.str(MAX_TEXT)?,
                        commit: d.bool()?,
                    },
                    _ => return Err(DecodeError("entrada desconhecida")),
                };
                ToRenderer::Input { seq, event }
            }
            6 => ToRenderer::FrameAck,
            7 => ToRenderer::Ping(d.u64()?),
            8 => {
                let id = d.u32()?;
                let result = if d.bool()? {
                    Ok(get_resp(&mut d)?)
                } else {
                    Err(d.str(MAX_TEXT)?)
                };
                ToRenderer::FetchDone { id, result }
            }
            32 => {
                let (id, some) = (d.u32()?, d.bool()?);
                let code = d.bytes(MAX_CODE)?;
                ToRenderer::CodeValue {
                    id,
                    code: some.then(|| code.to_vec()),
                }
            }
            9 => ToRenderer::CookieValue {
                id: d.u32()?,
                value: d.opt_str(MAX_TEXT)?,
            },
            10 => ToRenderer::Capture {
                max_height: d.u32()?.min(MAX_SIDE),
                js_wait_ms: d.u32()?,
            },
            11 => ToRenderer::Shutdown,
            12 => ToRenderer::StreamHead {
                id: d.u32()?,
                resp: get_resp(&mut d)?,
            },
            13 => ToRenderer::StreamChunk {
                id: d.u32()?,
                data: d.bytes(MAX_BODY)?.to_vec(),
            },
            14 => ToRenderer::StreamEnd {
                id: d.u32()?,
                error: d.opt_str(MAX_TEXT)?,
            },
            15 => {
                let id = d.u32()?;
                let event = match d.u8()? {
                    0 => WsEventMsg::Open {
                        protocol: d.str(1024)?,
                        extensions: d.str(1024)?,
                    },
                    1 => WsEventMsg::Text(d.str(MAX_BODY)?),
                    2 => WsEventMsg::Binary(d.bytes(MAX_BODY)?.to_vec()),
                    3 => WsEventMsg::Error(d.str(MAX_TEXT)?),
                    4 => WsEventMsg::Closed {
                        code: d.u16()?,
                        reason: d.str(MAX_TEXT)?,
                        clean: d.bool()?,
                    },
                    _ => return Err(DecodeError("evento de websocket inválido")),
                };
                ToRenderer::WsEvent { id, event }
            }
            16 => ToRenderer::Stop,
            17 => ToRenderer::Find(crate::find::get_cmd(&mut d)?),
            19 => {
                let id = d.u32()?;
                let n = d.count(MAX_STORAGE_ENTRIES, 8)?;
                let mut entries = Vec::with_capacity(n);
                for _ in 0..n {
                    entries.push((d.str(MAX_TEXT)?, d.str(MAX_BODY)?));
                }
                ToRenderer::StorageData { id, entries }
            }
            20 => ToRenderer::PostMessage {
                data: d.str(MAX_BODY)?,
                origin: d.str(MAX_URL)?,
                source_is_opener: d.bool()?,
            },
            21 => ToRenderer::SetOpener(d.bool()?),
            22 => {
                let id = d.u32()?;
                let files = crate::transfer::get_files(&mut d)?;
                ToRenderer::FilePicked { id, files }
            }
            23 => {
                let id = d.u32()?;
                let ready_state = d.u8()?;
                if ready_state > 4 {
                    return Err(DecodeError("ready_state de mídia inválido"));
                }
                let duration = f64::from_bits(d.u64()?);
                let current_time = f64::from_bits(d.u64()?);
                if !current_time.is_finite() || current_time < 0.0 {
                    return Err(DecodeError("current_time de mídia inválido"));
                }
                let paused = d.bool()?;
                let ended = d.bool()?;
                let error = d.bool()?;
                let waiting_for_key = d.bool()?;
                let audible = d.bool()?;
                let file = match d.bool()? {
                    true => Some(get_media_file(&mut d)?),
                    false => None,
                };
                ToRenderer::MediaState(MediaStateMsg {
                    id,
                    ready_state,
                    duration,
                    current_time,
                    paused,
                    ended,
                    error,
                    waiting_for_key,
                    audible,
                    file,
                })
            }
            180 => ToRenderer::MediaRefused(d.u32()?),
            24 => {
                let id = d.u32()?;
                let w = d.u32()?;
                let h = d.u32()?;
                if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE {
                    return Err(DecodeError("dimensões de quadro inválidas"));
                }
                let expected = (w as usize)
                    .checked_mul(h as usize)
                    .and_then(|n| n.checked_mul(4))
                    .ok_or(DecodeError("quadro grande demais"))?;
                if expected > MAX_BODY {
                    return Err(DecodeError("quadro grande demais"));
                }
                let rgba = d.bytes(expected)?.to_vec();
                if rgba.len() != expected {
                    return Err(DecodeError("quadro incompleto"));
                }
                ToRenderer::MediaFrame { id, w, h, rgba }
            }
            84 => ToRenderer::Entry {
                before: d.u32()?,
                after: d.u32()?,
                scroll: d.f32()?,
                form: FormState::get(&mut d)?,
            },
            83 => ToRenderer::Expect {
                nav: d.u64()?,
                url: d.str(MAX_URL)?,
            },
            25 => ToRenderer::HistoryGo {
                delta: d.u32()? as i32,
                url: d.str(MAX_URL)?,
                scroll: d.f32()?,
            },
            26 => ToRenderer::Cdm(crate::eme::get_reply(&mut d)?),
            100 => ToRenderer::Reader(d.str(MAX_READER)?),
            64 => ToRenderer::Privileged(d.str(MAX_PRIVILEGED)?),
            96 => ToRenderer::WindowClosed(d.u32()?),
            80 => ToRenderer::Devtools(d.str(MAX_DEVTOOLS)?),
            81 => ToRenderer::Shot(crate::shot::get_cmd(&mut d)?),
            122 => ToRenderer::Picked(crate::picker::get_answer(&mut d)?),
            130 => ToRenderer::DialogDone(crate::dialog::get_answer(&mut d)?),
            131 => ToRenderer::BeforeUnload(d.u64()?),
            201 => ToRenderer::Spelled(crate::spell::get_reply(&mut d)?),
            140 => ToRenderer::Menu(crate::ctxmenu::get_order(&mut d)?),
            141 => ToRenderer::SavePage(crate::savepage::get_order(&mut d)?),
            120 => ToRenderer::Fill(crate::fill::get_cmd(&mut d)?),
            82 => {
                let (dpr, touch) = (d.f32()?, d.bool()?);
                ToRenderer::Device((dpr > 0.0).then_some((dpr, touch)))
            }
            65 => {
                let js = d.bool()?;
                let reduced_motion = d.bool()?;
                let dark = d.bool()?;
                let frame_rate = d.u32()?;
                if !matches!(frame_rate, 0 | 60 | 120) {
                    return Err(DecodeError("taxa de quadros inválida"));
                }
                ToRenderer::Prefs(RendererPrefs {
                    js,
                    reduced_motion,
                    dark,
                    frame_rate,
                    font_serif: d.str(MAX_FONT_NAME)?,
                    font_sans: d.str(MAX_FONT_NAME)?,
                    font_mono: d.str(MAX_FONT_NAME)?,
                    min_font_size: d.f32_in(0.0, 72.0)?,
                    spellcheck: d.bool()?,
                    contrast: if d.bool()? {
                        let mut c = [0; 8];
                        for c in &mut c {
                            *c = d.u32()? & 0xff_ffff;
                        }
                        Some(c)
                    } else {
                        None
                    },
                })
            }
            27 => {
                let id = d.u32()?;
                let result = if d.bool()? {
                    Ok(PVal::get(&mut d, 0)?)
                } else {
                    Err(d.str(MAX_TEXT)?)
                };
                ToRenderer::PlatformReply { id, result }
            }
            28 => {
                let name = d.str(crate::platform::MAX_METHOD)?;
                if !method_ok(&name) {
                    return Err(DecodeError("nome de evento inválido"));
                }
                ToRenderer::PlatformEvent {
                    name,
                    data: PVal::get(&mut d, 0)?,
                }
            }
            29 => ToRenderer::FullscreenChanged(d.bool()?),
            30 => ToRenderer::PermissionResult {
                id: d.u32()?,
                state: PermissionState::get(&mut d)?,
            },
            31 => ToRenderer::StartServiceWorker {
                url: d.str(MAX_URL)?,
                script: d.bytes(MAX_BODY)?.to_vec(),
            },
            40 => {
                let id = d.u32()?;
                let options = d.str(MAX_PRINT_OPTIONS)?;
                let job = match d.u8()? {
                    0 => PrintJob::Layout,
                    1 => PrintJob::Thumb {
                        page: d.u32()?,
                        width: d.u32()?.clamp(16, 4096),
                    },
                    2 => PrintJob::Pdf {
                        pages: d.str(MAX_PRINT_OPTIONS)?,
                    },
                    3 => PrintJob::Raster {
                        page: d.u32()?,
                        dpi: d.u32()?.clamp(36, 1200),
                    },
                    _ => return Err(DecodeError("pedido de impressão desconhecido")),
                };
                ToRenderer::Print { id, options, job }
            }
            41 => ToRenderer::PrintEnd,
            110 => ToRenderer::Frames(crate::frames::FrameIn::get(&mut d)?),
            _ => return Err(DecodeError("mensagem desconhecida")),
        };
        d.end()?;
        Ok(m)
    }
}

impl ToBrowser {
    pub fn encode(&self) -> Vec<u8> {
        match self {
            ToBrowser::Frames(f) => {
                let mut e = Enc::new(110);
                f.put(&mut e);
                e.finish()
            }
            ToBrowser::Hello { version, pid } => {
                let mut e = Enc::new(1);
                e.u32(MAGIC);
                e.u32(*version);
                e.u32(*pid);
                e.finish()
            }
            ToBrowser::Fetch { id, req } => {
                let mut e = Enc::new(2);
                e.u32(*id);
                put_req(&mut e, req);
                e.finish()
            }
            ToBrowser::GetCode { id, key } => {
                let mut e = Enc::new(37);
                e.u32(*id);
                e.str(key);
                e.finish()
            }
            ToBrowser::PutCode { nav, key, code } => {
                let mut e = Enc::new(38);
                e.u64(*nav);
                e.str(key);
                e.bytes(code);
                e.finish()
            }
            ToBrowser::GetCookie { id, url } => {
                let mut e = Enc::new(3);
                e.u32(*id);
                e.str(url);
                e.finish()
            }
            ToBrowser::SetCookie { url, cookie } => {
                let mut e = Enc::new(4);
                e.str(url);
                e.str(cookie);
                e.finish()
            }
            ToBrowser::Committed { nav, url, title } => {
                let mut e = Enc::new(5);
                e.u64(*nav);
                e.str(url);
                e.str(title);
                e.finish()
            }
            ToBrowser::Loaded { nav } => {
                let mut e = Enc::new(6);
                e.u64(*nav);
                e.finish()
            }
            ToBrowser::Title(t) => {
                let mut e = Enc::new(7);
                e.str(t);
                e.finish()
            }
            ToBrowser::Url(u) => {
                let mut e = Enc::new(8);
                e.str(u);
                e.finish()
            }
            ToBrowser::HistoryGo(delta) => {
                let mut e = Enc::new(124);
                e.u32(*delta as u32);
                e.finish()
            }
            ToBrowser::HistoryPush(u) => {
                let mut e = Enc::new(22);
                e.str(u);
                e.finish()
            }
            ToBrowser::Frame(f) => {
                let mut e = Enc::new(9);
                e.u64(f.seq);
                e.u64(f.input);
                e.u32(f.width);
                e.u32(f.height);
                e.len(f.rects.len());
                for r in &f.rects {
                    e.u32(r.x);
                    e.u32(r.y);
                    e.u32(r.w);
                    e.u32(r.h);
                }
                match &f.pixels {
                    Some(px) => {
                        e.u8(1);
                        e.pixels_raw(px);
                    }
                    None => e.u8(0),
                }
                e.f32(f.page_height);
                e.f32(f.scroll_y);
                e.f32(f.page_width);
                e.f32(f.scroll_x);
                e.u32(f.paint_us);
                e.len(f.videos.len());
                for v in &f.videos {
                    e.u32(v.id);
                    for x in v.dest {
                        e.f32(x);
                    }
                    e.u32(v.clip.x);
                    e.u32(v.clip.y);
                    e.u32(v.clip.w);
                    e.u32(v.clip.h);
                    match &v.overlay {
                        Some(px) => {
                            e.u8(1);
                            e.pixels_raw(px);
                        }
                        None => e.u8(0),
                    }
                }
                e.finish()
            }
            ToBrowser::Cursor(c) => {
                let mut e = Enc::new(10);
                e.str(c);
                e.finish()
            }
            ToBrowser::HoverLink(l) => {
                let mut e = Enc::new(11);
                e.opt_str(l.as_deref());
                e.finish()
            }
            ToBrowser::Hint(t) => {
                let mut e = Enc::new(144);
                e.opt_str(t.as_deref());
                e.finish()
            }
            ToBrowser::Open { url, disposition } => {
                let mut e = Enc::new(12);
                e.str(url);
                e.u8(*disposition as u8);
                e.finish()
            }
            ToBrowser::Panic(text) => {
                let mut e = Enc::new(99);
                e.str(text);
                e.finish()
            }
            ToBrowser::ComposeArea { x, y, w, h } => {
                let mut e = Enc::new(98);
                for v in [x, y, w, h] {
                    e.f32(*v);
                }
                e.finish()
            }
            ToBrowser::OpenWindow {
                id,
                url,
                features,
                gesture,
            } => {
                let mut e = Enc::new(96);
                e.u32(*id);
                e.str(url);
                e.str(features);
                e.bool(*gesture);
                e.finish()
            }
            ToBrowser::WindowOp { id, op } => {
                let mut e = Enc::new(97);
                e.u32(*id);
                match op {
                    WindowOp::Close => e.u8(0),
                    WindowOp::Focus => e.u8(1),
                    WindowOp::Navigate(u) => {
                        e.u8(2);
                        e.str(u);
                    }
                }
                e.finish()
            }
            ToBrowser::Reload => Enc::new(13).finish(),
            ToBrowser::Pong(n) => {
                let mut e = Enc::new(14);
                e.u64(*n);
                e.finish()
            }
            ToBrowser::Stats(s) => {
                let mut e = Enc::new(15);
                e.u32(s.nodes);
                e.u32(s.parse_ms);
                e.f32(s.layout_ms);
                e.finish()
            }
            ToBrowser::Captured {
                width,
                height,
                pixels,
                report,
            } => {
                let mut e = Enc::new(16);
                e.u32(*width);
                e.u32(*height);
                e.pixels_raw(pixels);
                e.str(report);
                e.finish()
            }
            ToBrowser::FetchStream { id, req } => {
                let mut e = Enc::new(17);
                e.u32(*id);
                put_req(&mut e, req);
                e.finish()
            }
            ToBrowser::StreamCancel(id) => {
                let mut e = Enc::new(18);
                e.u32(*id);
                e.finish()
            }
            ToBrowser::StreamAck { id, bytes } => {
                let mut e = Enc::new(215);
                e.u32(*id);
                e.u32(*bytes);
                e.finish()
            }
            ToBrowser::NextFrame(id) => {
                let mut e = Enc::new(216);
                e.u32(*id);
                e.finish()
            }
            ToBrowser::WsOpen { id, url, protocols } => {
                let mut e = Enc::new(19);
                e.u32(*id);
                e.str(url);
                e.len(protocols.len());
                for p in protocols {
                    e.str(p);
                }
                e.finish()
            }
            ToBrowser::WsSend { id, binary, data } => {
                let mut e = Enc::new(20);
                e.u32(*id);
                e.bool(*binary);
                e.bytes(data);
                e.finish()
            }
            ToBrowser::WsClose { id, code, reason } => {
                let mut e = Enc::new(21);
                e.u32(*id);
                e.u16(*code);
                e.str(reason);
                e.finish()
            }
            ToBrowser::Copy(s) => {
                let mut e = Enc::new(23);
                e.str(s);
                e.finish()
            }
            ToBrowser::Find(n) => {
                let mut e = Enc::new(24);
                crate::find::put_note(&mut e, n);
                e.finish()
            }
            ToBrowser::Form(f) => {
                let mut e = Enc::new(155);
                f.put(&mut e);
                e.finish()
            }
            ToBrowser::Favicon {
                width,
                height,
                rgba,
            } => {
                let mut e = Enc::new(26);
                e.u32(*width);
                e.u32(*height);
                e.bytes(rgba);
                e.finish()
            }
            ToBrowser::SavePdf { filename, data } => {
                let mut e = Enc::new(101);
                e.str(filename);
                e.bytes(data);
                e.finish()
            }
            ToBrowser::Download { url, filename } => {
                let mut e = Enc::new(27);
                e.str(url);
                e.opt_str(filename.as_deref());
                e.finish()
            }
            ToBrowser::Save(c) => {
                let mut e = Enc::new(190);
                crate::save::put(&mut e, c);
                e.finish()
            }
            ToBrowser::GetStorage { id, url } => {
                let mut e = Enc::new(28);
                e.u32(*id);
                e.str(url);
                e.finish()
            }
            ToBrowser::SetStorage { url, entries } => {
                let mut e = Enc::new(29);
                e.str(url);
                e.len(entries.len());
                for (k, v) in entries {
                    e.str(k);
                    e.str(v);
                }
                e.finish()
            }
            ToBrowser::PostMessage {
                target_origin,
                data,
                source_url,
                to_opener,
            } => {
                let mut e = Enc::new(30);
                e.str(target_origin);
                e.str(data);
                e.str(source_url);
                e.bool(*to_opener);
                e.finish()
            }
            ToBrowser::PickFile {
                id,
                accept,
                multiple,
            } => {
                let mut e = Enc::new(31);
                e.u32(*id);
                e.str(accept);
                e.bool(*multiple);
                e.finish()
            }
            ToBrowser::MediaCommand { id, cmd } => {
                let mut e = Enc::new(32);
                e.u32(*id);
                match cmd {
                    MediaCommandKind::Load(l) => {
                        e.u8(0);
                        e.str(&l.url);
                        e.u32(l.load);
                        e.bool(l.metadata_only);
                        e.u8(l.referrer);
                        e.len(l.sources.len());
                        for s in &l.sources {
                            e.str(s);
                        }
                        e.str(&l.page);
                    }
                    MediaCommandKind::Play => e.u8(1),
                    MediaCommandKind::Pause => e.u8(2),
                    MediaCommandKind::Seek { time_secs } => {
                        e.u8(3);
                        let t = if time_secs.is_finite() && *time_secs >= 0.0 {
                            *time_secs
                        } else {
                            0.0
                        };
                        e.u64(t.to_bits());
                    }
                    MediaCommandKind::SetVolume { volume, muted } => {
                        e.u8(4);
                        e.f32(volume.clamp(0.0, 1.0));
                        e.bool(*muted);
                    }
                    MediaCommandKind::Dispose => e.u8(5),
                    MediaCommandKind::MseOpen => e.u8(6),
                    MediaCommandKind::MseTracks(tracks) => {
                        e.u8(7);
                        e.len(tracks.len());
                        for t in tracks {
                            e.u32(t.key);
                            e.bool(t.video);
                            e.str(&t.codec);
                            e.bytes(&t.config);
                            e.u32(t.width);
                            e.u32(t.height);
                            e.u32(t.sample_rate);
                            e.u16(t.channels);
                        }
                    }
                    MediaCommandKind::MseSamples(samples) => {
                        e.u8(8);
                        e.len(samples.len());
                        for s in samples {
                            e.u32(s.key);
                            e.u64(s.pts.to_bits());
                            e.u64(s.dts.to_bits());
                            e.u64(s.duration.to_bits());
                            e.bool(s.keyframe);
                            e.bytes(&s.data);
                            crate::eme::put_encryption(&mut e, s.enc.as_ref());
                        }
                    }
                    MediaCommandKind::MseRemove { keys, start, end } => {
                        e.u8(9);
                        e.len(keys.len());
                        for k in keys {
                            e.u32(*k);
                        }
                        e.u64(start.to_bits());
                        e.u64(end.to_bits());
                    }
                    MediaCommandKind::MseDuration(d) => {
                        e.u8(10);
                        e.u64(d.to_bits());
                    }
                    MediaCommandKind::MseEnd(b) => {
                        e.u8(11);
                        e.bool(*b);
                    }
                    MediaCommandKind::SetPlaybackRate(rate) => {
                        e.u8(12);
                        e.u64(rate.to_bits());
                    }
                    MediaCommandKind::SetMediaKeys(keys) => {
                        e.u8(13);
                        e.bool(keys.is_some());
                        if let Some(k) = keys {
                            e.u32(*k);
                        }
                    }
                    MediaCommandKind::ProtectedOpen => e.u8(14),
                    MediaCommandKind::ProtectedAddBuffer { sb, mime } => {
                        e.u8(15);
                        e.u32(*sb);
                        e.str(mime);
                    }
                    MediaCommandKind::ProtectedRemoveBuffer { sb } => {
                        e.u8(16);
                        e.u32(*sb);
                    }
                    MediaCommandKind::ProtectedAppend { sb, data } => {
                        e.u8(17);
                        e.u32(*sb);
                        e.bytes(data);
                    }
                    MediaCommandKind::ProtectedRemove { sb, start, end } => {
                        e.u8(18);
                        e.u32(*sb);
                        e.u64(start.to_bits());
                        e.u64(end.to_bits());
                    }
                    MediaCommandKind::ProtectedAbort { sb } => {
                        e.u8(19);
                        e.u32(*sb);
                    }
                    MediaCommandKind::ProtectedTimestampOffset { sb, offset } => {
                        e.u8(20);
                        e.u32(*sb);
                        e.u64(offset.to_bits());
                    }
                    MediaCommandKind::ProtectedAppendWindow { sb, start, end } => {
                        e.u8(21);
                        e.u32(*sb);
                        e.u64(start.to_bits());
                        e.u64(end.to_bits());
                    }
                }
                e.finish()
            }
            ToBrowser::Fullscreen(on) => {
                let mut e = Enc::new(33);
                e.bool(*on);
                e.finish()
            }
            ToBrowser::Cdm(r) => {
                let mut e = Enc::new(34);
                crate::eme::put_request(&mut e, r);
                e.finish()
            }
            ToBrowser::Privileged(m) => {
                let mut e = Enc::new(64);
                e.str(m);
                e.finish()
            }
            ToBrowser::Printed { id, result } => {
                let mut e = Enc::new(40);
                e.u32(*id);
                match result {
                    Ok(o) => {
                        e.bool(true);
                        e.u32(o.pages);
                        e.f32(o.page_mm.0);
                        e.f32(o.page_mm.1);
                        e.u32(o.width);
                        e.u32(o.height);
                        e.bytes(&o.data);
                    }
                    Err(m) => {
                        e.bool(false);
                        e.str(m);
                    }
                }
                e.finish()
            }
            ToBrowser::Reader(m) => {
                let mut e = Enc::new(100);
                e.str(m);
                e.finish()
            }
            ToBrowser::Devtools(m) => {
                let mut e = Enc::new(80);
                e.str(m);
                e.finish()
            }
            ToBrowser::Shot(v) => {
                let mut e = Enc::new(81);
                crate::shot::put_event(&mut e, v);
                e.finish()
            }
            ToBrowser::Picker(a) => {
                let mut e = Enc::new(122);
                crate::picker::put_ask(&mut e, a);
                e.finish()
            }
            ToBrowser::Unhandled(u) => {
                let mut e = Enc::new(135);
                u.put(&mut e);
                e.finish()
            }
            ToBrowser::Dialog(a) => {
                let mut e = Enc::new(130);
                crate::dialog::put_ask(&mut e, a);
                e.finish()
            }
            ToBrowser::Menu(a) => {
                let mut e = Enc::new(140);
                crate::ctxmenu::put_ask(&mut e, a);
                e.finish()
            }
            ToBrowser::Drag(v) => {
                let mut e = Enc::new(170);
                v.put(&mut e);
                e.finish()
            }
            ToBrowser::Spell(a) => {
                let mut e = Enc::new(200);
                crate::spell::put_ask(&mut e, a);
                e.finish()
            }
            ToBrowser::MenuFile(f) => {
                let mut e = Enc::new(141);
                crate::ctxmenu::put_file(&mut e, f);
                e.finish()
            }
            ToBrowser::SavedPage(f) => {
                let mut e = Enc::new(142);
                crate::savepage::put_file(&mut e, f);
                e.finish()
            }
            ToBrowser::KeyFree(seq) => {
                let mut e = Enc::new(143);
                e.u64(*seq);
                e.finish()
            }
            ToBrowser::UnloadGuard { nav, on } => {
                let mut e = Enc::new(131);
                e.u64(*nav);
                e.bool(*on);
                e.finish()
            }
            ToBrowser::BeforeUnloadDone { id, block } => {
                let mut e = Enc::new(132);
                e.u64(*id);
                e.bool(*block);
                e.finish()
            }
            ToBrowser::Fill(v) => {
                let mut e = Enc::new(120);
                crate::fill::put_event(&mut e, v);
                e.finish()
            }
            ToBrowser::Typed(on) => {
                let mut e = Enc::new(150);
                e.bool(*on);
                e.finish()
            }
            ToBrowser::NavigatePost { url, post } => {
                let mut e = Enc::new(121);
                e.str(url);
                e.str(&post.content_type);
                e.bytes(&post.body);
                e.finish()
            }
            ToBrowser::Platform { id, method, args } => {
                let mut e = Enc::new(35);
                e.u32(*id);
                e.str(method);
                args.put(&mut e);
                e.finish()
            }
            ToBrowser::RequestPermission {
                id,
                kind,
                prompt,
                gesture,
            } => {
                let mut e = Enc::new(36);
                e.u32(*id);
                kind.put(&mut e);
                e.bool(*prompt);
                e.bool(*gesture);
                e.finish()
            }
        }
    }

    /// O navegador aceitaria `frame`, esta mensagem codificada? Ele encerra o
    /// processo que passa dos limites, e o que uma página põe num atributo ou
    /// num endereço não tem tamanho certo: melhor perder a mensagem do que a
    /// aba. As de pixels ficam de fora (grandes, e quem monta é o motor).
    pub fn accepted(&self, frame: &[u8]) -> Result<()> {
        let body = frame.get(4..).unwrap_or(&[]);
        if body.len() > MAX_MESSAGE {
            return Err(DecodeError("mensagem grande demais"));
        }
        match self {
            ToBrowser::Frame(_) | ToBrowser::Captured { .. } | ToBrowser::Shot(_) => Ok(()),
            _ => ToBrowser::decode(body).map(|_| ()),
        }
    }

    pub fn decode(b: &[u8]) -> Result<ToBrowser> {
        let mut d = Dec::new(b);
        let m = match d.u8()? {
            1 => {
                if d.u32()? != MAGIC {
                    return Err(DecodeError("assinatura errada"));
                }
                ToBrowser::Hello {
                    version: d.u32()?,
                    pid: d.u32()?,
                }
            }
            2 => ToBrowser::Fetch {
                id: d.u32()?,
                req: get_req(&mut d)?,
            },
            37 => ToBrowser::GetCode {
                id: d.u32()?,
                key: d.str(MAX_CODE_KEY)?,
            },
            38 => ToBrowser::PutCode {
                nav: d.u64()?,
                key: d.str(MAX_CODE_KEY)?,
                code: d.bytes(MAX_CODE)?.to_vec(),
            },
            3 => ToBrowser::GetCookie {
                id: d.u32()?,
                url: d.str(MAX_URL)?,
            },
            4 => ToBrowser::SetCookie {
                url: d.str(MAX_URL)?,
                cookie: d.str(MAX_TEXT)?,
            },
            5 => ToBrowser::Committed {
                nav: d.u64()?,
                url: d.str(MAX_URL)?,
                title: d.str(MAX_TEXT)?,
            },
            6 => ToBrowser::Loaded { nav: d.u64()? },
            7 => ToBrowser::Title(d.str(MAX_TEXT)?),
            8 => ToBrowser::Url(d.str(MAX_URL)?),
            9 => {
                let seq = d.u64()?;
                let input = d.u64()?;
                let width = d.u32()?;
                let height = d.u32()?;
                if width > MAX_SIDE || height > MAX_SIDE {
                    return Err(DecodeError("quadro grande demais"));
                }
                let n = d.count(MAX_RECTS, 16)?;
                let mut rects = Vec::with_capacity(n);
                let mut area = 0u64;
                for _ in 0..n {
                    let r = IRect {
                        x: d.u32()?,
                        y: d.u32()?,
                        w: d.u32()?,
                        h: d.u32()?,
                    };
                    let inside = r.w > 0
                        && r.h > 0
                        && r.x as u64 + r.w as u64 <= width as u64
                        && r.y as u64 + r.h as u64 <= height as u64;
                    if !inside {
                        return Err(DecodeError("retângulo fora do quadro"));
                    }
                    area += r.w as u64 * r.h as u64;
                    rects.push(r);
                }
                let pixels = if d.bool()? {
                    if area * 4 > d.remaining() as u64 {
                        return Err(DecodeError("pixels faltando"));
                    }
                    Some(d.pixels_raw(area as usize)?)
                } else {
                    None
                };
                ToBrowser::Frame(Frame {
                    seq,
                    input,
                    width,
                    height,
                    rects,
                    pixels,
                    page_height: d.f32_in(0.0, 1.0e9)?,
                    scroll_y: d.f32_in(0.0, 1.0e9)?,
                    page_width: d.f32_in(0.0, 1.0e9)?,
                    scroll_x: d.f32_in(0.0, 1.0e9)?,
                    paint_us: d.u32()?,
                    videos: {
                        let n = d.count(MAX_VIDEO_LAYERS, 37)?;
                        let mut v = Vec::with_capacity(n);
                        for _ in 0..n {
                            let id = d.u32()?;
                            let mut dest = [0.0f32; 4];
                            for x in dest.iter_mut() {
                                *x = d.f32_in(-1.0e6, 1.0e6)?;
                            }
                            let clip = IRect {
                                x: d.u32()?,
                                y: d.u32()?,
                                w: d.u32()?,
                                h: d.u32()?,
                            };
                            let inside = clip.x as u64 + clip.w as u64 <= width as u64
                                && clip.y as u64 + clip.h as u64 <= height as u64;
                            if !inside {
                                return Err(DecodeError("vídeo fora do quadro"));
                            }
                            let area = clip.w as u64 * clip.h as u64;
                            let overlay = if d.bool()? {
                                if area * 4 > d.remaining() as u64 {
                                    return Err(DecodeError("pixels do vídeo faltando"));
                                }
                                Some(d.pixels_raw(area as usize)?)
                            } else {
                                None
                            };
                            v.push(VideoLayer {
                                id,
                                dest,
                                clip,
                                overlay,
                            });
                        }
                        v
                    },
                })
            }
            10 => ToBrowser::Cursor(d.str(MAX_CURSOR)?),
            11 => ToBrowser::HoverLink(d.opt_str(MAX_URL)?),
            12 => ToBrowser::Open {
                url: d.str(MAX_URL)?,
                disposition: match d.u8()? {
                    0 => Disposition::Current,
                    1 => Disposition::Background,
                    2 => Disposition::NewTab,
                    3 => Disposition::Popup,
                    4 => Disposition::NewWindow,
                    5 => Disposition::Foreground,
                    6 => Disposition::Replace,
                    _ => return Err(DecodeError("destino inválido")),
                },
            },
            99 => ToBrowser::Panic(d.str(MAX_PANIC)?),
            98 => ToBrowser::ComposeArea {
                x: d.f32_in(-1.0e6, 1.0e6)?,
                y: d.f32_in(-1.0e6, 1.0e6)?,
                w: d.f32_in(0.0, 1.0e6)?,
                h: d.f32_in(0.0, 1.0e6)?,
            },
            96 => ToBrowser::OpenWindow {
                id: d.u32()?,
                url: d.str(MAX_URL)?,
                features: d.str(4096)?,
                gesture: d.bool()?,
            },
            97 => ToBrowser::WindowOp {
                id: d.u32()?,
                op: match d.u8()? {
                    0 => WindowOp::Close,
                    1 => WindowOp::Focus,
                    2 => WindowOp::Navigate(d.str(MAX_URL)?),
                    _ => return Err(DecodeError("operação de janela inválida")),
                },
            },
            13 => ToBrowser::Reload,
            14 => ToBrowser::Pong(d.u64()?),
            15 => ToBrowser::Stats(PageStats {
                nodes: d.u32()?,
                parse_ms: d.u32()?,
                layout_ms: d.f32_in(0.0, 1.0e9)?,
            }),
            16 => {
                let width = d.u32()?;
                let height = d.u32()?;
                if width > MAX_SIDE || height > MAX_SIDE {
                    return Err(DecodeError("captura grande demais"));
                }
                let n = width as u64 * height as u64;
                if n * 4 > d.remaining() as u64 {
                    return Err(DecodeError("pixels faltando"));
                }
                ToBrowser::Captured {
                    width,
                    height,
                    pixels: d.pixels_raw(n as usize)?,
                    report: d.str(MAX_TEXT)?,
                }
            }
            17 => ToBrowser::FetchStream {
                id: d.u32()?,
                req: get_req(&mut d)?,
            },
            18 => ToBrowser::StreamCancel(d.u32()?),
            215 => ToBrowser::StreamAck {
                id: d.u32()?,
                bytes: d.u32()?,
            },
            216 => ToBrowser::NextFrame(d.u32()?),
            19 => {
                let id = d.u32()?;
                let url = d.str(MAX_URL)?;
                let n = d.count(64, 4)?;
                let mut protocols = Vec::with_capacity(n);
                for _ in 0..n {
                    protocols.push(d.str(1024)?);
                }
                ToBrowser::WsOpen { id, url, protocols }
            }
            20 => ToBrowser::WsSend {
                id: d.u32()?,
                binary: d.bool()?,
                data: d.bytes(MAX_BODY)?.to_vec(),
            },
            21 => ToBrowser::WsClose {
                id: d.u32()?,
                code: d.u16()?,
                reason: d.str(MAX_TEXT)?,
            },
            124 => ToBrowser::HistoryGo(d.u32()? as i32),
            22 => ToBrowser::HistoryPush(d.str(MAX_URL)?),
            23 => ToBrowser::Copy(d.str(MAX_BODY)?),
            24 => ToBrowser::Find(crate::find::get_note(&mut d)?),
            150 => ToBrowser::Typed(d.bool()?),
            155 => ToBrowser::Form(FormState::get(&mut d)?),
            26 => {
                let width = d.u32()?;
                let height = d.u32()?;
                if width == 0
                    || height == 0
                    || width > MAX_FAVICON_SIDE
                    || height > MAX_FAVICON_SIDE
                {
                    return Err(DecodeError("favicon inválido"));
                }
                let expected = (width as usize) * (height as usize) * 4;
                let rgba = d.bytes(expected)?.to_vec();
                if rgba.len() != expected {
                    return Err(DecodeError("tamanho de favicon inválido"));
                }
                ToBrowser::Favicon {
                    width,
                    height,
                    rgba,
                }
            }
            101 => ToBrowser::SavePdf {
                filename: d.str(MAX_TEXT)?,
                data: d.bytes(MAX_BODY)?.to_vec(),
            },
            27 => ToBrowser::Download {
                url: d.str(MAX_URL)?,
                filename: d.opt_str(MAX_TEXT)?,
            },
            190 => ToBrowser::Save(crate::save::get(&mut d)?),
            28 => ToBrowser::GetStorage {
                id: d.u32()?,
                url: d.str(MAX_URL)?,
            },
            29 => {
                let url = d.str(MAX_URL)?;
                let n = d.count(MAX_STORAGE_ENTRIES, 8)?;
                let mut entries = Vec::with_capacity(n);
                for _ in 0..n {
                    entries.push((d.str(MAX_TEXT)?, d.str(MAX_BODY)?));
                }
                ToBrowser::SetStorage { url, entries }
            }
            30 => ToBrowser::PostMessage {
                target_origin: d.str(MAX_URL)?,
                data: d.str(MAX_BODY)?,
                source_url: d.str(MAX_URL)?,
                to_opener: d.bool()?,
            },
            31 => ToBrowser::PickFile {
                id: d.u32()?,
                accept: d.str(MAX_TEXT)?,
                multiple: d.bool()?,
            },
            32 => {
                let id = d.u32()?;
                let kind = d.u8()?;
                let cmd = match kind {
                    0 => MediaCommandKind::Load(MediaLoadMsg {
                        url: d.str(MAX_URL)?,
                        load: d.u32()?,
                        metadata_only: d.bool()?,
                        referrer: small(&mut d, REFERRER_MAX)?,
                        sources: {
                            let n = d.count(MAX_POLICIES, 4)?;
                            (0..n).map(|_| d.str(MAX_TEXT)).collect::<Result<_>>()?
                        },
                        page: d.str(MAX_URL)?,
                    }),
                    1 => MediaCommandKind::Play,
                    2 => MediaCommandKind::Pause,
                    3 => {
                        let time_secs = f64::from_bits(d.u64()?);
                        if !time_secs.is_finite() || time_secs < 0.0 {
                            return Err(DecodeError("seek de mídia inválido"));
                        }
                        MediaCommandKind::Seek { time_secs }
                    }
                    4 => MediaCommandKind::SetVolume {
                        volume: d.f32()?.clamp(0.0, 1.0),
                        muted: d.bool()?,
                    },
                    5 => MediaCommandKind::Dispose,
                    6 => MediaCommandKind::MseOpen,
                    7 => {
                        let n = d.count(MAX_MSE_TRACKS, 4)?;
                        let mut tracks = Vec::with_capacity(n);
                        for _ in 0..n {
                            tracks.push(MseTrackMsg {
                                key: d.u32()?,
                                video: d.bool()?,
                                codec: d.str(256)?,
                                config: d.bytes(MAX_CODEC_CONFIG)?.to_vec(),
                                width: d.u32()?.min(MAX_SIDE),
                                height: d.u32()?.min(MAX_SIDE),
                                sample_rate: d.u32()?.min(768_000),
                                channels: d.u16()?.min(32),
                            });
                        }
                        MediaCommandKind::MseTracks(tracks)
                    }
                    8 => {
                        let n = d.count(MAX_MSE_SAMPLES, 29)?;
                        let mut samples = Vec::with_capacity(n);
                        for _ in 0..n {
                            samples.push(MseSampleMsg {
                                key: d.u32()?,
                                pts: media_time(&mut d, false)?,
                                dts: media_time(&mut d, false)?,
                                duration: media_time(&mut d, false)?.max(0.0),
                                keyframe: d.bool()?,
                                data: d.bytes(MAX_BODY)?.to_vec(),
                                enc: crate::eme::get_encryption(&mut d)?,
                            });
                        }
                        MediaCommandKind::MseSamples(samples)
                    }
                    9 => {
                        let n = d.count(MAX_MSE_TRACKS * 4, 4)?;
                        let mut keys = Vec::with_capacity(n);
                        for _ in 0..n {
                            keys.push(d.u32()?);
                        }
                        MediaCommandKind::MseRemove {
                            keys,
                            start: media_time(&mut d, true)?,
                            end: media_time(&mut d, true)?,
                        }
                    }
                    10 => MediaCommandKind::MseDuration({
                        let t = f64::from_bits(d.u64()?);
                        if t.is_nan() || t < 0.0 {
                            f64::NAN
                        } else {
                            t
                        }
                    }),
                    11 => MediaCommandKind::MseEnd(d.bool()?),
                    12 => {
                        let r = f64::from_bits(d.u64()?);
                        let rate = if r.is_finite() {
                            r.clamp(0.0625, 16.0)
                        } else {
                            1.0
                        };
                        MediaCommandKind::SetPlaybackRate(rate)
                    }
                    13 => MediaCommandKind::SetMediaKeys(if d.bool()? {
                        Some(d.u32()?)
                    } else {
                        None
                    }),
                    14 => MediaCommandKind::ProtectedOpen,
                    15 => {
                        let sb = d.u32()?;
                        let mime = d.str(MAX_MIME)?;
                        if mime.is_empty() || mime.chars().any(char::is_control) {
                            return Err(DecodeError("tipo de SourceBuffer inválido"));
                        }
                        MediaCommandKind::ProtectedAddBuffer { sb, mime }
                    }
                    16 => MediaCommandKind::ProtectedRemoveBuffer { sb: d.u32()? },
                    17 => {
                        let sb = d.u32()?;
                        let data = d.bytes(MAX_PROTECTED_SEGMENT)?.to_vec();
                        if data.is_empty() {
                            return Err(DecodeError("segmento vazio"));
                        }
                        MediaCommandKind::ProtectedAppend { sb, data }
                    }
                    18 => {
                        let sb = d.u32()?;
                        let start = media_time(&mut d, false)?;
                        let end = media_time(&mut d, true)?;
                        if start < 0.0 || end <= start {
                            return Err(DecodeError("intervalo de remoção inválido"));
                        }
                        MediaCommandKind::ProtectedRemove { sb, start, end }
                    }
                    19 => MediaCommandKind::ProtectedAbort { sb: d.u32()? },
                    20 => MediaCommandKind::ProtectedTimestampOffset {
                        sb: d.u32()?,
                        offset: media_time(&mut d, false)?,
                    },
                    21 => {
                        let sb = d.u32()?;
                        let start = media_time(&mut d, false)?;
                        let end = media_time(&mut d, true)?;
                        if start < 0.0 || end <= start {
                            return Err(DecodeError("janela de anexação inválida"));
                        }
                        MediaCommandKind::ProtectedAppendWindow { sb, start, end }
                    }
                    _ => return Err(DecodeError("comando de mídia desconhecido")),
                };
                ToBrowser::MediaCommand { id, cmd }
            }
            33 => ToBrowser::Fullscreen(d.bool()?),
            34 => ToBrowser::Cdm(crate::eme::get_request(&mut d)?),
            100 => ToBrowser::Reader(d.str(MAX_READER)?),
            64 => ToBrowser::Privileged(d.str(MAX_PRIVILEGED)?),
            40 => {
                let id = d.u32()?;
                let result = if d.bool()? {
                    let pages = d.u32()?;
                    let page_mm = (d.f32_in(1.0, 5000.0)?, d.f32_in(1.0, 5000.0)?);
                    let width = d.u32()?;
                    let height = d.u32()?;
                    let data = d.bytes(MAX_BODY)?.to_vec();
                    // Pixels: as dimensões têm de bater com os bytes.
                    let px = width as u64 * height as u64;
                    if px > MAX_PRINT_PX || (px > 0 && px * 4 != data.len() as u64) {
                        return Err(DecodeError("página impressa com tamanho inválido"));
                    }
                    Ok(PrintOut {
                        pages,
                        page_mm,
                        width,
                        height,
                        data,
                    })
                } else {
                    Err(d.str(MAX_TEXT)?)
                };
                ToBrowser::Printed { id, result }
            }
            80 => ToBrowser::Devtools(d.str(MAX_DEVTOOLS)?),
            81 => ToBrowser::Shot(crate::shot::get_event(&mut d)?),
            110 => ToBrowser::Frames(crate::frames::FrameOut::get(&mut d)?),
            122 => ToBrowser::Picker(crate::picker::get_ask(&mut d)?),
            130 => ToBrowser::Dialog(crate::dialog::get_ask(&mut d)?),
            200 => ToBrowser::Spell(crate::spell::get_ask(&mut d)?),
            140 => ToBrowser::Menu(Box::new(crate::ctxmenu::get_ask(&mut d)?)),
            170 => ToBrowser::Drag(crate::transfer::DragOut::get(&mut d)?),
            141 => ToBrowser::MenuFile(crate::ctxmenu::get_file(&mut d)?),
            142 => ToBrowser::SavedPage(crate::savepage::get_file(&mut d)?),
            143 => ToBrowser::KeyFree(d.u64()?),
            144 => ToBrowser::Hint(d.opt_str(MAX_TEXT)?),
            131 => ToBrowser::UnloadGuard {
                nav: d.u64()?,
                on: d.bool()?,
            },
            132 => ToBrowser::BeforeUnloadDone {
                id: d.u64()?,
                block: d.bool()?,
            },
            135 => ToBrowser::Unhandled(crate::wheel::Unhandled::get(&mut d)?),
            120 => ToBrowser::Fill(crate::fill::get_event(&mut d)?),
            121 => ToBrowser::NavigatePost {
                url: d.str(MAX_URL)?,
                post: PostBody {
                    content_type: d.str(MAX_MIME)?,
                    body: d.bytes(MAX_POST)?.to_vec(),
                },
            },
            35 => {
                let id = d.u32()?;
                let method = d.str(crate::platform::MAX_METHOD)?;
                if !method_ok(&method) {
                    return Err(DecodeError("nome de método inválido"));
                }
                ToBrowser::Platform {
                    id,
                    method,
                    args: PVal::get(&mut d, 0)?,
                }
            }
            36 => ToBrowser::RequestPermission {
                id: d.u32()?,
                kind: PermissionKind::get(&mut d)?,
                prompt: d.bool()?,
                gesture: d.bool()?,
            },
            _ => return Err(DecodeError("mensagem desconhecida")),
        };
        d.end()?;
        Ok(m)
    }
}
