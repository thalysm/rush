//! Adaptador do sistema operacional para o modelo de processos (ADR 0005).
//!
//! - [`Child::spawn`]: cria um processo de página (o mesmo executável com
//!   `--renderer`) ligado ao navegador por dois canos anônimos (stdin e
//!   stdout do filho). No Windows, com sandbox: token restrito (sem
//!   privilégios, SIDs restritivos, nível de integridade baixo), Job Object
//!   (morre junto com o navegador, um processo só, teto de memória, sem
//!   acesso a área de transferência, átomos globais e janelas dos outros),
//!   mitigações de processo e nenhum handle herdado além dos canos.
//!   Nos outros sistemas: processo separado sem sandbox.
//! - [`Shm`]: seção de memória compartilhada para os quadros (só Windows; nos
//!   outros sistemas os pixels vão pelo cano).
//! - [`renderer_stdio`]: no filho, toma stdin/stdout para o IPC e manda a
//!   saída padrão para o stderr (um `println!` perdido não corrompe o canal).
//! - [`Memory`]: memória de um processo, para medir.
//! - [`secret`]: DPAPI, AES-256-GCM e números aleatórios (CNG), área de
//!   transferência para senhas e o pedido de identidade do Windows.
//! - [`keep_display_on`], [`toast_show`] e [`MediaControls`]: integração com
//!   o sistema (Screen Wake Lock, notificações nativas e teclas/sobreposição
//!   de mídia). No Windows: `SetThreadExecutionState`, toasts e o
//!   SystemMediaTransportControls; fora dele, indisponíveis.

use std::io::{self, Read, Write};
use std::path::Path;
use std::time::Duration;

pub mod legacy_crypto;

#[cfg(windows)]
mod win;
#[cfg(windows)]
use win as imp;

#[cfg(not(windows))]
mod other;
#[cfg(not(windows))]
use other as imp;

/// Identidade do Rush no Windows (AppUserModelID): agrupa as janelas na barra
/// de tarefas e dá nome às notificações.
pub const APP_ID: &str = "Rush.Browser";

/// Um atalho: arquivo `.lnk` ou tarefa da barra de tarefas.
#[derive(Clone, Debug)]
pub struct Shortcut {
    pub name: String,
    pub exe: std::path::PathBuf,
    pub args: String,
    /// Texto ao passar o mouse.
    pub tip: String,
    /// Índice do ícone dentro do executável.
    pub icon: i32,
}

/// O corretor ortográfico do sistema; fora do Windows, sem idiomas.
pub use imp::Speller;

/// Grava o `.lnk` em `file`.
pub fn create_shortcut(file: &Path, s: &Shortcut) -> Result<(), String> {
    imp::create_shortcut(file, s)
}

/// Tarefas do menu do ícone na barra de tarefas (botão direito), para as
/// janelas com esse AppUserModelID.
pub fn set_jump_list(app_id: &str, tasks: &[Shortcut]) -> Result<(), String> {
    imp::set_jump_list(app_id, tasks)
}

pub fn clear_jump_list(app_id: &str) -> Result<(), String> {
    imp::clear_jump_list(app_id)
}

/// Algo de outro programa arrastado sobre uma janela (px físicos da tela).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DropEvent {
    /// Chegou: o que se sabe antes de soltar.
    Enter(Offer),
    Over(i32, i32, DropKeys),
    /// Saiu da janela ou desistiu.
    Leave,
    Drop(i32, i32, DropKeys, Dropped),
}

/// Teclas apertadas durante o arrasto.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DropKeys {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

/// O que o outro programa oferece.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Offer {
    Url,
    /// A extensão de cada arquivo (sem o nome nem a pasta).
    Files(Vec<String>),
    Text,
}

/// O que dizer ao outro programa sobre soltar aqui. Nunca é "mover": para um
/// arquivo, quem ouve isso apaga o original.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DropReply {
    /// Copiar, ou criar um atalho se é só o que ele permite.
    #[default]
    Copy,
    Link,
    /// Aqui não.
    No,
}

/// O que foi solto.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Dropped {
    Url(String),
    Files(Vec<std::path::PathBuf>),
    Text(String),
}

/// Enquanto existe, a janela aceita links, arquivos e textos arrastados.
pub struct DropTarget(#[allow(dead_code)] imp::DropTarget);

impl DropTarget {
    /// `f` roda na thread da janela, dentro do arrasto do sistema: só deve
    /// passar o evento adiante.
    pub fn new(hwnd: isize, f: impl Fn(DropEvent) + 'static) -> Result<DropTarget, String> {
        imp::DropTarget::new(hwnd, Box::new(f)).map(DropTarget)
    }

    /// A resposta para os próximos movimentos deste arrasto.
    pub fn reply(&self, r: DropReply) {
        self.0.reply(r);
    }
}

pub mod clip;
mod desktop;
pub mod instance;
pub mod print;
pub mod register;
pub mod secret;
pub mod shell;
pub use desktop::{
    high_contrast, pick_folder_dialog, save_file_dialog, system_animations_off,
    system_prefers_light,
};
pub use shell::{
    link_program, mark_of_the_web, open_link, open_path, reveal_path, save_file_dialog_filtered,
    save_file_dialog_typed, utc_offset_minutes,
};

/// Como criar o processo de página.
#[derive(Clone, Debug)]
pub struct SpawnOptions {
    /// Aplicar a sandbox do sistema (onde houver).
    pub sandbox: bool,
    /// Teto de memória do processo (bytes; 0 = sem teto).
    pub memory_limit: u64,
}

impl Default for SpawnOptions {
    fn default() -> Self {
        SpawnOptions {
            sandbox: true,
            // Na ordem do teto do Chrome por renderer: o YouTube passa de 1 GB
            // em picos (o heap JS cresce dobrando vetores).
            memory_limit: 4 << 30,
        }
    }
}

/// O que a sandbox aplicou de fato (para diagnóstico e relatórios).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sandbox {
    /// Token restrito (sem privilégios, SIDs restritivos).
    pub restricted_token: bool,
    /// Nível de integridade do processo ("baixo"), se mudou.
    pub integrity: Option<&'static str>,
    /// Dentro de um Job Object com limites.
    pub job: bool,
    /// Restrições de interface do Job (área de transferência, átomos...).
    pub ui_limits: bool,
    /// Mitigações pedidas na criação (máscara do Windows).
    pub mitigations: u64,
    /// Proibido criar processos filhos.
    pub no_child_processes: bool,
    /// Só os handles do IPC foram herdados.
    pub handle_whitelist: bool,
}

impl Sandbox {
    pub fn describe(&self) -> String {
        if !self.restricted_token && !self.job {
            return "sem sandbox".into();
        }
        let mut v = Vec::new();
        if self.restricted_token {
            v.push("token restrito".to_string());
        }
        if let Some(i) = self.integrity {
            v.push(format!("integridade {i}"));
        }
        if self.job {
            v.push("job (kill-on-close, 1 processo, teto de memória)".into());
        }
        if self.ui_limits {
            v.push("sem área de transferência/átomos/janelas alheias".into());
        }
        if self.mitigations != 0 {
            v.push(format!("mitigações {:#x}", self.mitigations));
        }
        if self.no_child_processes {
            v.push("sem processos filhos".into());
        }
        if self.handle_whitelist {
            v.push("só handles do IPC herdados".into());
        }
        v.join(", ")
    }
}

/// Memória de um processo (bytes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Memory {
    /// Conjunto de trabalho (inclui páginas compartilhadas, como a seção
    /// dos quadros e as DLLs do sistema).
    pub working_set: u64,
    pub peak_working_set: u64,
    /// Memória privada comprometida.
    pub private: u64,
}

/// Canos do processo filho, vistos pelo navegador.
pub struct ChildIo {
    pub to_child: Box<dyn Write + Send>,
    pub from_child: Box<dyn Read + Send>,
}

/// Moldura própria de uma janela sem barra de título (ver [`set_frame`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameState {
    /// Largura da borda que redimensiona (px físicos; 0: nenhuma, como em
    /// tela cheia).
    pub edge: i32,
    /// Botão maximizar visível: x, y, largura e altura (px físicos do
    /// cliente). O Windows 11 mostra ali o menu de layouts.
    pub max_button: Option<[i32; 4]>,
}

/// Instala ou atualiza a moldura própria na janela `hwnd` (na thread dela).
/// Devolve `false` se não deu (ou fora do Windows).
pub fn set_frame(hwnd: isize, state: FrameState) -> bool {
    imp::set_frame(hwnd, state)
}

/// Devolve a janela à moldura do sistema.
pub fn clear_frame(hwnd: isize) {
    imp::clear_frame(hwnd)
}

/// Processo de página.
pub struct Child {
    inner: imp::Child,
    sandbox: Sandbox,
}

impl Child {
    /// Cria o processo `exe args...` com stdin/stdout ligados aos canos.
    pub fn spawn(exe: &Path, args: &[String], opts: &SpawnOptions) -> io::Result<(Child, ChildIo)> {
        let (inner, io, sandbox) = imp::spawn(exe, args, opts)?;
        Ok((Child { inner, sandbox }, io))
    }

    pub fn pid(&self) -> u32 {
        self.inner.pid()
    }

    pub fn sandbox(&self) -> &Sandbox {
        &self.sandbox
    }

    /// Encerra o processo (sem esperar).
    pub fn kill(&self) {
        self.inner.kill();
    }

    /// Código de saída, se o processo já terminou.
    pub fn exit_code(&self) -> Option<i64> {
        self.inner.exit_code()
    }

    /// Espera o fim por até `d`; devolve o código de saída.
    pub fn wait_timeout(&self, d: Duration) -> Option<i64> {
        self.inner.wait_timeout(d)
    }

    pub fn memory(&self) -> Option<Memory> {
        self.inner.memory()
    }

    /// Tempo de CPU (usuário + núcleo) gasto pelo processo até agora.
    pub fn cpu_time(&self) -> Option<Duration> {
        self.inner.cpu_time()
    }

    /// O filho é o da aba que a pessoa está vendo: com a máquina ocupada, ele
    /// passa na frente dos outros programas (como nos outros navegadores).
    pub fn set_front(&self, front: bool) {
        self.inner.set_front(front)
    }

    /// Duplica a seção para dentro deste processo; devolve o handle que o
    /// filho deve usar.
    pub fn share(&self, shm: &Shm) -> io::Result<u64> {
        shm.0.share_with(Some(&self.inner))
    }
}

/// Memória física do computador, em bytes.
pub fn total_memory() -> Option<u64> {
    imp::total_memory()
}

/// Memória do próprio processo.
pub fn self_memory() -> Option<Memory> {
    imp::self_memory()
}

/// Seção de memória compartilhada (pixels `u32`).
pub struct Shm(imp::Shm);

impl Shm {
    /// Cria uma seção de `bytes` bytes, zerada.
    pub fn create(bytes: usize) -> io::Result<Shm> {
        imp::Shm::create(bytes).map(Shm)
    }

    /// Handle da seção válido neste mesmo processo (renderer numa thread).
    pub fn share_with_self(&self) -> io::Result<u64> {
        self.0.share_with(None)
    }

    /// Abre a seção recebida pelo IPC (`handle` já é deste processo).
    ///
    /// # Safety
    /// `handle` tem de ser um handle de seção deste processo, entregue pelo
    /// navegador, e não pode estar em uso por outro `Shm`.
    pub unsafe fn open(handle: u64, bytes: usize) -> io::Result<Shm> {
        imp::Shm::open(handle, bytes).map(Shm)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.len() == 0
    }

    /// Pixels para escrever (lado do renderer, que só escreve entre o
    /// `FrameAck` e o próximo quadro).
    pub fn pixels_mut(&mut self) -> &mut [u32] {
        self.0.pixels_mut()
    }

    /// Copia o retângulo `(x, y, w, h)` de uma imagem `stride` px por linha
    /// guardada na seção para `dst` (`dst_stride` px por linha) na mesma
    /// posição deslocada por `(dx, dy)`. Lado do navegador: não cria
    /// referências para a memória que o outro processo pode mudar, e
    /// confere todos os limites (o renderer não é confiável).
    #[allow(clippy::too_many_arguments)]
    pub fn copy_rect_out(
        &self,
        stride: usize,
        (x, y, w, h): (usize, usize, usize, usize),
        dst: &mut [u32],
        dst_stride: usize,
        dx: usize,
        dy: usize,
    ) -> bool {
        let words = self.0.len() / 4;
        let src_ok = x + w <= stride && (y + h).checked_mul(stride).is_some_and(|end| end <= words);
        let dst_ok = dx + w <= dst_stride
            && (dy + h)
                .checked_mul(dst_stride)
                .is_some_and(|end| end <= dst.len());
        if !src_ok || !dst_ok || w == 0 {
            return false;
        }
        let base = self.0.ptr() as *const u32;
        for row in 0..h {
            let s = (y + row) * stride + x;
            let d = (dy + row) * dst_stride + dx;
            // SAFETY: `s + w <= words` (conferido acima) e `dst` é um slice
            // exclusivo; o conteúdo pode estar sendo escrito pelo outro
            // processo, mas só se leem `u32` (qualquer padrão de bits vale).
            unsafe {
                std::ptr::copy_nonoverlapping(base.add(s), dst[d..d + w].as_mut_ptr(), w);
            }
        }
        true
    }
}

/// No processo filho: toma stdin/stdout para o IPC.
pub fn renderer_stdio() -> io::Result<(Box<dyn Read + Send>, Box<dyn Write + Send>)> {
    imp::renderer_stdio()
}

/// Aba em segundo plano: devolve memória ao sistema (no Windows, compacta o
/// heap e esvazia o conjunto de trabalho; nos outros, nada).
pub fn trim_memory() {
    imp::trim_memory()
}

/// Derruba o processo como uma falha de verdade (para testar o isolamento:
/// `about:crash`). No Windows é uma exceção não tratada; fora dele,
/// `abort`.
pub fn crash() -> ! {
    imp::crash()
}

/// Lê texto Unicode da área de transferência do sistema (só no processo
/// principal; o renderer é barrado pelo Job Object).
pub fn clipboard_get() -> Option<String> {
    imp::clipboard_get()
}

/// O texto, o HTML e a imagem da área de transferência, dos que houver.
/// `limits`: até quantos bytes de HTML e de imagem ler.
pub fn clipboard_rich(limits: (usize, usize)) -> clip::Rich {
    imp::clipboard_rich(limits)
}

/// Há algo que dá para colar?
pub fn clipboard_offers() -> bool {
    imp::clipboard_offers()
}

/// Escreve texto Unicode na área de transferência do sistema.
pub fn clipboard_set(text: &str) {
    imp::clipboard_set(text)
}

/// Põe uma imagem na área de transferência em dois formatos: `PNG`
/// (registrado; editores e navegadores leem sem perda) e `CF_DIBV5` (todo o
/// resto do Windows). `px` são `0xAARRGGBB` linha a linha, tratados como
/// opacos; `png` é o arquivo já codificado.
pub fn clipboard_set_image(png: &[u8], px: &[u32], w: u32, h: u32) -> std::io::Result<()> {
    if w == 0 || h == 0 || px.len() != w as usize * h as usize {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "imagem vazia",
        ));
    }
    imp::clipboard_set_image(png, &dib_v5(px, w, h))
}

/// Tamanho do `BITMAPV5HEADER`.
const V5_HEADER: usize = 124;

/// `BITMAPV5HEADER` + pixels BGRA de 32 bits, de baixo para cima (a ordem
/// que todos os programas entendem), em sRGB.
fn dib_v5(px: &[u32], w: u32, h: u32) -> Vec<u8> {
    let size = px.len() * 4;
    let mut b = Vec::with_capacity(V5_HEADER + size);
    let mut u32le = |v: u32| b.extend_from_slice(&v.to_le_bytes());
    u32le(V5_HEADER as u32);
    u32le(w);
    u32le(h);
    u32le(1 | 32 << 16); // 1 plano, 32 bits
    u32le(3); // BI_BITFIELDS
    u32le(size as u32);
    u32le(3780); // 96 DPI em px por metro
    u32le(3780);
    u32le(0);
    u32le(0);
    for mask in [0x00ff_0000, 0x0000_ff00, 0x0000_00ff, 0xff00_0000u32] {
        u32le(mask);
    }
    u32le(u32::from_be_bytes(*b"sRGB"));
    for _ in 0..9 + 3 {
        u32le(0); // primárias e gama (ignorados em sRGB)
    }
    u32le(4); // LCS_GM_IMAGES
    for _ in 0..3 {
        u32le(0); // perfil e reservado
    }
    for row in px.chunks_exact(w as usize).rev() {
        for p in row {
            b.extend_from_slice(&(p | 0xff00_0000).to_le_bytes());
        }
    }
    b
}

/// Ajusta a resolução do timer do sistema para 1 ms no Windows (`timeBeginPeriod(1)`),
/// evitando atrasos de 15.6 ms ao acordar para quadros de 60 fps.
pub fn enable_high_res_timer() {
    imp::enable_high_res_timer()
}

/// Abre o seletor nativo de arquivos do sistema (no Windows: `GetOpenFileNameW`).
pub fn open_file_dialog(accept: &str, multiple: bool) -> Vec<std::path::PathBuf> {
    imp::open_file_dialog(accept, multiple)
}

/// Saída de áudio PCM 16-bit estéreo/mono (`winmm` no Windows; stub silencioso fora dele).
pub struct WaveOut(imp::WaveOut);

impl WaveOut {
    pub fn open(sample_rate: u32, channels: u16) -> io::Result<Self> {
        imp::WaveOut::open(sample_rate, channels).map(Self)
    }

    pub fn write_pcm_i16(&mut self, samples: &[i16]) -> io::Result<()> {
        self.0.write_pcm_i16(samples)
    }

    pub fn set_volume(&mut self, volume: f32) {
        self.0.set_volume(volume)
    }

    pub fn reset(&mut self) {
        self.0.reset()
    }

    /// Buffers livres na fila (escrever num deles não bloqueia).
    pub fn free_slots(&self) -> usize {
        self.0.free_slots()
    }

    /// Quadros de áudio já tocados desde a abertura ou o último `reset`:
    /// o relógio da reprodução.
    pub fn played_frames(&mut self) -> u64 {
        self.0.played_frames()
    }

    /// Pausa sem perder o que está na fila.
    pub fn pause(&mut self) {
        self.0.pause()
    }

    /// Retoma depois de `pause`.
    pub fn resume(&mut self) {
        self.0.resume()
    }
}

/// Impede a tela de apagar e o sistema de dormir (Screen Wake Lock) enquanto
/// `on`. No Windows: `SetThreadExecutionState(ES_CONTINUOUS |
/// ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED)` e, ao desligar,
/// `SetThreadExecutionState(ES_CONTINUOUS)`. Vale para a thread chamadora
/// (chamar sempre da mesma, a da interface). Devolve `false` se o sistema
/// recusou (ou fora do Windows).
pub fn keep_display_on(on: bool) -> bool {
    imp::keep_display_on(on)
}

/// Registra a identidade do app para o shell: no Windows, o AppUserModelID
/// `Rush.Browser` em `HKCU\Software\Classes\AppUserModelId` (nome exibido
/// "Rush", sem privilégio) e no processo. [`toast_show`] chama sozinha; chamar
/// cedo, antes de criar a primeira janela, deixa o agrupamento da barra de
/// tarefas coerente desde o início. Idempotente.
pub fn register_app_identity() -> Result<(), String> {
    imp::register_app_identity()
}

/// Só a parte do processo de [`register_app_identity`]: agrupa as janelas na
/// barra de tarefas sem gravar nada no registro.
pub fn set_process_app_id() {
    imp::set_process_app_id()
}

/// Chama `f` se o Windows desligar ou sair da conta com a janela aberta (o
/// processo é encerrado sem terminar o laço de eventos).
pub fn on_session_end(hwnd: isize, f: fn()) -> bool {
    imp::on_session_end(hwnd, f)
}

/// Depuração: põe na fila da janela a tecla `vk` (apertar e soltar), sem
/// mexer no teclado de quem usa a máquina.
pub fn post_key(hwnd: isize, vk: u16) {
    imp::post_key(hwnd, vk)
}

/// O processo `pid` (do mesmo usuário) está vivo?
pub fn process_alive(pid: u32) -> bool {
    imp::process_alive(pid)
}

/// Janela de topo (HWND) no ponto da tela (px físicos), se houver.
pub fn window_from_point(x: i32, y: i32) -> Option<isize> {
    imp::window_from_point(x, y)
}

/// Aviso do sistema, com um botão OK (espera a pessoa fechar).
pub fn message_box(title: &str, text: &str) {
    imp::message_box(title, text)
}

/// Notificação nativa (toast do Windows).
#[derive(Clone, Debug, Default)]
pub struct ToastSpec {
    pub title: String,
    pub body: String,
    /// Texto pequeno de atribuição (a origem do site, ex. "exemplo.com").
    pub attribution: String,
    /// Ícone em PNG (bytes), opcional: vai para um arquivo temporário e entra
    /// como `appLogoOverride` (`file:///...`). Sem ícone, sem imagem.
    pub icon_png: Option<Vec<u8>>,
    /// Etiqueta (tag) para substituir uma notificação anterior com a mesma
    /// tag. Vazia: uma por notificação.
    pub tag: String,
    /// Sem som.
    pub silent: bool,
    /// Fica na tela até o usuário agir (`scenario="reminder"` com o botão de
    /// fechar do sistema).
    pub require_interaction: bool,
}

/// O que aconteceu com um toast.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastEvent {
    Shown,
    Clicked,
    /// Fechado pelo usuário, vencido por tempo ou escondido pelo app.
    Dismissed,
    Failed,
}

/// Mostra um toast. `on_event` pode ser chamado de qualquer thread (e já de
/// dentro desta chamada, com [`ToastEvent::Shown`]). Devolve um id (para
/// [`toast_close`]) ou o erro, por exemplo notificações desativadas para o
/// app nas configurações do sistema.
pub fn toast_show(
    spec: &ToastSpec,
    on_event: Box<dyn Fn(ToastEvent) + Send + Sync>,
) -> Result<u64, String> {
    imp::toast_show(spec, on_event)
}

/// Retira o toast da tela e da central de ações. Id desconhecido: nada.
pub fn toast_close(id: u64) {
    imp::toast_close(id)
}

/// Botão dos controles de mídia do sistema.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaButton {
    Play,
    Pause,
    Stop,
    Next,
    Previous,
    FastForward,
    Rewind,
}

/// Estado da reprodução mostrado pelo sistema.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaPlayback {
    None,
    Playing,
    Paused,
    Stopped,
}

/// O que tocar mostra na sobreposição de mídia do sistema.
#[derive(Clone, Debug, Default)]
pub struct MediaMetadata {
    pub title: String,
    pub artist: String,
    pub album: String,
    /// Arte (PNG ou JPEG, bytes).
    pub artwork: Option<Vec<u8>>,
}

/// Controles de mídia do sistema (SystemMediaTransportControls no Windows):
/// teclas de mídia e a sobreposição de volume com título, artista e arte.
/// `Send`: pode ficar na struct da janela. Soltar só desliga o tratador dos
/// botões; para esconder a sobreposição, [`MediaControls::clear`].
pub struct MediaControls(imp::MediaControls);

impl MediaControls {
    /// Liga ao SMTC da janela `hwnd` (de nível superior, deste processo).
    /// `on_button` é chamado (de qualquer thread) quando o usuário aperta uma
    /// tecla ou botão de mídia.
    pub fn for_window(
        hwnd: isize,
        on_button: Box<dyn Fn(MediaButton) + Send + Sync>,
    ) -> Result<MediaControls, String> {
        imp::MediaControls::for_window(hwnd, on_button).map(MediaControls)
    }

    /// Quais botões ficam habilitados (`seek`: avançar e voltar). Também
    /// liga os controles.
    pub fn set_actions(
        &self,
        play: bool,
        pause: bool,
        stop: bool,
        next: bool,
        previous: bool,
        seek: bool,
    ) {
        self.0.set_actions(play, pause, stop, next, previous, seek)
    }

    pub fn set_playback(&self, state: MediaPlayback) {
        self.0.set_playback(state)
    }

    pub fn set_metadata(&self, meta: &MediaMetadata) {
        self.0.set_metadata(meta)
    }

    /// Linha do tempo (segundos), opcional. Duração não finita (ao vivo) ou
    /// zero: ignorada.
    pub fn set_timeline(&self, position_s: f64, duration_s: f64) {
        self.0.set_timeline(position_s, duration_s)
    }

    /// Esconde e limpa (desabilita os controles e apaga os metadados).
    pub fn clear(&self) {
        self.0.clear()
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::win::shell::{file_uri, toast_tag, toast_xml, xml_escape};
    use super::win::{build_win32_filter, parse_ofn_buffer};
    use super::*;
    use std::path::{Path, PathBuf};

    #[test]
    fn win32_filter_maps_accept_tokens() {
        let f = build_win32_filter(".png, image/*, application/pdf");
        let s = String::from_utf16_lossy(&f);
        assert!(s.contains("*.png"));
        assert!(s.contains("*.jpg"));
        assert!(s.contains("*.pdf"));
        assert!(s.ends_with("*.*\0\0"));
    }

    #[test]
    fn ofn_buffer_parses_single_and_multi() {
        let single: Vec<u16> = "C:\\docs\\a.txt\0\0".encode_utf16().collect();
        assert_eq!(
            parse_ofn_buffer(&single, true),
            vec![PathBuf::from("C:\\docs\\a.txt")]
        );
        let multi: Vec<u16> = "C:\\docs\0a.txt\0b.png\0\0".encode_utf16().collect();
        assert_eq!(
            parse_ofn_buffer(&multi, true),
            vec![
                PathBuf::from("C:\\docs\\a.txt"),
                PathBuf::from("C:\\docs\\b.png")
            ]
        );
    }

    #[test]
    fn keep_display_on_liga_e_desliga() {
        assert!(keep_display_on(true));
        assert!(keep_display_on(false));
    }

    #[test]
    fn xml_escapa_texto_do_site() {
        assert_eq!(
            xml_escape(r#"a&b <i>"x"</i> 'y'"#),
            "a&amp;b &lt;i&gt;&quot;x&quot;&lt;/i&gt; &apos;y&apos;"
        );
        // Controles inválidos em XML 1.0 viram espaço; quebras de linha ficam.
        assert_eq!(xml_escape("a\u{1}b\nc"), "a b\nc");
    }

    #[test]
    fn toast_xml_monta_o_documento() {
        let spec = ToastSpec {
            title: "Oi <script>".into(),
            body: "A & B".into(),
            attribution: "exemplo.com".into(),
            silent: true,
            ..Default::default()
        };
        let x = toast_xml(&spec, Some("file:///C:/t/a%20b.png"));
        assert!(x.starts_with("<toast><visual><binding template=\"ToastGeneric\">"));
        assert!(x.contains("<text>Oi &lt;script&gt;</text><text>A &amp; B</text>"));
        assert!(x.contains("<text placement=\"attribution\">exemplo.com</text>"));
        assert!(x.contains("placement=\"appLogoOverride\" src=\"file:///C:/t/a%20b.png\""));
        assert!(x.contains("<audio silent=\"true\"/>"));
        assert!(!x.contains("scenario"));
        assert!(x.ends_with("</toast>"));

        let x = toast_xml(
            &ToastSpec {
                title: "t".into(),
                require_interaction: true,
                ..Default::default()
            },
            None,
        );
        assert!(x.starts_with("<toast scenario=\"reminder\">"));
        assert!(x.contains("activationType=\"system\" arguments=\"dismiss\""));
        assert!(!x.contains("<image"));
        assert!(!x.contains("<audio"));
        assert!(!x.contains("attribution"));
    }

    #[test]
    fn toast_xml_e_aceito_pelo_windows() {
        let spec = ToastSpec {
            title: "Título & <coisas>".into(),
            body: "corpo \"aspas\" 'simples'".into(),
            attribution: "exemplo.com".into(),
            require_interaction: true,
            silent: true,
            ..Default::default()
        };
        let xml = toast_xml(
            &spec,
            Some(&file_uri(Path::new(r"C:\pasta com espaço\í.png"))),
        );
        let doc = windows::Data::Xml::Dom::XmlDocument::new().unwrap();
        doc.LoadXml(&windows::core::HSTRING::from(xml.as_str()))
            .unwrap();
    }

    #[test]
    fn uri_de_arquivo_e_etiquetas() {
        assert_eq!(
            file_uri(Path::new(r"C:\Users\a b\x#.png")),
            "file:///C:/Users/a%20b/x%23.png"
        );
        assert_eq!(toast_tag("", 7), "rush-7");
        assert_eq!(toast_tag("chat", 7), "chat");
        let long = "x".repeat(100);
        let t = toast_tag(&long, 1);
        assert!(t.len() <= 64);
        assert_eq!(t, toast_tag(&long, 2));
    }

    /// Janela oculta de teste (classe "STATIC", sem `WS_VISIBLE`).
    fn hidden_window() -> isize {
        use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, WS_OVERLAPPEDWINDOW};
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let title: Vec<u16> = "rush-sys teste\0".encode_utf16().collect();
        // SAFETY: classe do sistema e textos terminados em nulo; sem pai, menu
        // nem parâmetro.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                title.as_ptr(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                320,
                240,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        assert!(!hwnd.is_null(), "CreateWindowExW falhou");
        hwnd as isize
    }

    #[test]
    fn media_controls_em_janela_oculta() {
        fn assert_send<T: Send>() {}
        assert_send::<MediaControls>();

        let hwnd = hidden_window();
        let mc = MediaControls::for_window(hwnd, Box::new(|_| {})).expect("SMTC");
        mc.set_actions(true, true, true, false, false, true);
        mc.set_metadata(&MediaMetadata {
            title: "Faixa".into(),
            artist: "Artista".into(),
            album: "Álbum".into(),
            // Arte que não é imagem: tem de ser ignorada sem pânico.
            artwork: Some(vec![1, 2, 3]),
        });
        mc.set_playback(MediaPlayback::Playing);
        mc.set_timeline(12.5, 200.0);
        mc.set_timeline(1.0, f64::INFINITY);
        mc.set_playback(MediaPlayback::Paused);
        mc.clear();
        drop(mc);
        // SAFETY: a janela foi criada por esta thread e não é mais usada.
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd as _) };
    }

    #[test]
    fn media_controls_recusa_janela_nula() {
        assert!(MediaControls::for_window(0, Box::new(|_| {})).is_err());
    }

    /// Mostra um toast de verdade: rodar à mão com
    /// `cargo test -p rush-sys toast_manual -- --ignored --nocapture`.
    #[test]
    #[ignore = "mostra uma notificação real na tela"]
    fn toast_manual() {
        use std::sync::mpsc;
        let (tx, rx) = mpsc::channel();
        let tx = std::sync::Mutex::new(tx);
        let id = toast_show(
            &ToastSpec {
                title: "Rush".into(),
                body: "Notificação de teste do rush-sys".into(),
                attribution: "rush-sys".into(),
                tag: "teste".into(),
                ..Default::default()
            },
            Box::new(move |e| {
                eprintln!("evento: {e:?}");
                let _ = tx.lock().unwrap().send(e);
            }),
        )
        .expect("toast_show");
        assert_eq!(
            rx.recv_timeout(std::time::Duration::from_secs(2)),
            Ok(ToastEvent::Shown)
        );
        // Dá tempo de ver (e clicar) antes de tirar.
        let fim = std::time::Instant::now() + std::time::Duration::from_secs(8);
        while let Ok(e) = rx.recv_timeout(fim.saturating_duration_since(std::time::Instant::now()))
        {
            assert_ne!(e, ToastEvent::Failed);
        }
        toast_close(id);
    }
}

#[cfg(test)]
mod dib_tests {
    use super::*;

    /// Leitura de volta, como faz quem cola.
    fn parse_dib_v5(b: &[u8]) -> Option<(u32, u32, Vec<u32>)> {
        let at = |i: usize| -> Option<u32> {
            Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
        };
        let header = at(0)? as usize;
        let (w, h) = (at(4)?, at(8)? as i32);
        if header < V5_HEADER || at(12)? >> 16 != 32 || w == 0 || w > 1 << 16 {
            return None;
        }
        let rows = h.unsigned_abs();
        let n = (w as usize).checked_mul(rows as usize)?;
        let data = b.get(header..header.checked_add(n.checked_mul(4)?)?)?;
        let mut px: Vec<u32> = data
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        if h > 0 {
            px = px
                .chunks_exact(w as usize)
                .rev()
                .flatten()
                .copied()
                .collect();
        }
        Some((w, rows, px))
    }

    #[test]
    fn dib_v5_round_trips_and_is_bottom_up() {
        let px = [
            0xff11_2233,
            0xff44_5566,
            0xff77_8899,
            0xffaa_bbcc,
            0xff00_0001,
            0xffff_ffff,
        ];
        let b = dib_v5(&px, 2, 3);
        assert_eq!(b.len(), V5_HEADER + 24);
        // A última linha vem primeiro, em BGRA.
        assert_eq!(b[V5_HEADER..V5_HEADER + 4], [0x01, 0x00, 0x00, 0xff]);
        assert_eq!(parse_dib_v5(&b), Some((2, 3, px.to_vec())));
        assert_eq!(parse_dib_v5(&b[..b.len() - 1]), None);
        assert!(clipboard_set_image(&[], &px, 2, 2).is_err());
    }
}
