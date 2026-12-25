//! Integração com o shell do Windows: tela acesa (Screen Wake Lock),
//! notificações nativas (toasts) e controles de mídia do sistema
//! (SystemMediaTransportControls: teclas de mídia e a sobreposição de volume).
//!
//! As partes WinRT usam o crate `windows`. Nenhuma função aqui inicializa o
//! apartamento COM da thread chamadora (a thread da interface do winit pode já
//! ser STA por causa do OLE): [`ensure_mta`] só garante que o processo tenha um
//! MTA (`CoIncrementMTAUsage`), e as threads não inicializadas entram nele de
//! forma implícita. Os objetos usados (toasts, SMTC) são ágeis.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use windows::core::{factory, HSTRING};
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Media::{
    MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls,
    SystemMediaTransportControlsButton, SystemMediaTransportControlsButtonPressedEventArgs,
    SystemMediaTransportControlsTimelineProperties,
};
use windows::Storage::Streams::{IRandomAccessStream, RandomAccessStreamReference};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::CoIncrementMTAUsage;
use windows::Win32::System::WinRT::{
    CreateRandomAccessStreamOverStream, ISystemMediaTransportControlsInterop, BSOS_DEFAULT,
};
use windows::Win32::UI::Shell::{SHCreateMemStream, SetCurrentProcessExplicitAppUserModelID};
use windows::UI::Notifications::{
    NotificationSetting, ToastDismissalReason, ToastDismissedEventArgs, ToastFailedEventArgs,
    ToastNotification, ToastNotificationManager, ToastNotifier,
};
use windows_sys::Win32::System::Power::{
    SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE,
    REG_OPTION_NON_VOLATILE, REG_SZ,
};

use crate::{MediaButton, MediaMetadata, MediaPlayback, ToastEvent, ToastSpec};

/// AppUserModelID do Rush: sem ele um app Win32 não empacotado não mostra
/// toasts.
pub(crate) use crate::APP_ID;
/// Grupo de todos os toasts do Rush (para tirá-los da central de ações).
const TOAST_GROUP: &str = "rush";
/// O Windows recusa etiquetas (tags) maiores que isso.
const MAX_TAG: usize = 64;
/// Toasts guardados para `toast_close` além disso: os mais antigos saem.
const MAX_LIVE_TOASTS: usize = 64;

/// Garante que o processo tenha um MTA, sem mexer no apartamento da thread
/// chamadora (uma thread STA continua STA; uma não inicializada passa a
/// usar o MTA implícito). Uma vez por processo; o MTA vive até o fim.
pub(crate) fn ensure_mta() {
    static MTA: OnceLock<()> = OnceLock::new();
    MTA.get_or_init(|| {
        // SAFETY: sem pré-condições; o cookie é descartado de propósito (o
        // MTA fica de pé até o processo acabar).
        let _ = unsafe { CoIncrementMTAUsage() };
    });
}

/// No navegador a thread da interface mantém o COM de pé do início ao fim. Os
/// testes rodam em threads curtas, e o Windows inicia e encerra o COM por
/// dentro de várias funções: um deles desmontava o COM em uso noutro (queda em
/// 5% das vezes com a máquina ocupada). Aqui ele sobe antes do primeiro teste.
#[cfg(test)]
#[used]
#[link_section = ".CRT$XCU"]
static COM_FOR_TESTS: extern "C" fn() = {
    extern "C" fn start() {
        ensure_mta();
    }
    start
};

pub(super) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

// ---------------------------------------------------------------------------
// Tela acesa

pub fn keep_display_on(on: bool) -> bool {
    let flags = if on {
        ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED
    } else {
        ES_CONTINUOUS
    };
    // SAFETY: só muda o estado de execução da thread chamadora; devolve 0 se
    // o sistema recusou.
    unsafe { SetThreadExecutionState(flags) != 0 }
}

// ---------------------------------------------------------------------------
// Identidade do app (AppUserModelID)

/// Registra `HKCU\Software\Classes\AppUserModelId\Rush.Browser` com o nome
/// exibido e marca o processo com o AppUserModelID. Idempotente, por usuário,
/// sem privilégio; o resultado fica guardado.
pub fn register_app_identity() -> Result<(), String> {
    static DONE: OnceLock<Result<(), String>> = OnceLock::new();
    DONE.get_or_init(|| {
        register_aumid_key()?;
        set_aumid().map_err(|e| format!("SetCurrentProcessExplicitAppUserModelID: {e}"))
    })
    .clone()
}

fn set_aumid() -> windows::core::Result<()> {
    // SAFETY: a string vive durante a chamada (HSTRING termina em nulo).
    unsafe { SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(APP_ID)) }
}

pub fn set_process_app_id() {
    let _ = set_aumid();
}

pub fn post_key(hwnd: isize, vk: u16) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_KEYDOWN, WM_KEYUP};
    let h = hwnd as *mut c_void;
    // SAFETY: só mensagens para uma janela deste processo.
    unsafe { PostMessageW(h, WM_KEYDOWN, vk as usize, 1) };
    // A soltura vai depois, como no teclado de verdade: o caractere que o
    // Windows deriva da tecla precisa chegar antes dela (acentos mortos).
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(40));
        // SAFETY: idem; se a janela já se foi, a chamada só falha.
        unsafe { PostMessageW(hwnd as *mut c_void, WM_KEYUP, vk as usize, 0xC000_0001) };
    });
}

pub fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
    };
    // SAFETY: handle conferido e fechado aqui.
    unsafe {
        let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if h.is_null() {
            return false;
        }
        let alive = WaitForSingleObject(h, 0) == WAIT_TIMEOUT;
        CloseHandle(h);
        alive
    }
}

pub fn window_from_point(x: i32, y: i32) -> Option<isize> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetAncestor, WindowFromPoint, GA_ROOT};
    // SAFETY: consultas sem ponteiros; HWND nulo é tratado.
    unsafe {
        let h = WindowFromPoint(POINT { x, y });
        if h.is_null() {
            return None;
        }
        let root = GetAncestor(h, GA_ROOT);
        (!root.is_null()).then_some(root as isize)
    }
}

pub fn message_box(title: &str, text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND,
    };
    let (t, m) = (wide(title), wide(text));
    // SAFETY: textos terminados em zero, vivos durante a chamada.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            m.as_ptr(),
            t.as_ptr(),
            MB_OK | MB_ICONWARNING | MB_SETFOREGROUND,
        );
    }
}

fn register_aumid_key() -> Result<(), String> {
    let path = wide(&format!(r"Software\Classes\AppUserModelId\{APP_ID}"));
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: `path` termina em nulo; `key` recebe o handle aberto, fechado
    // logo abaixo.
    let r = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            path.as_ptr(),
            0,
            std::ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            std::ptr::null(),
            &mut key,
            std::ptr::null_mut(),
        )
    };
    if r != 0 {
        return Err(format!("RegCreateKeyExW: erro {r}"));
    }
    let name = wide("DisplayName");
    let value = wide("Rush");
    // SAFETY: `key` é válido (criado acima); `value` é REG_SZ terminado em
    // nulo e `cbdata` conta os bytes com o nulo.
    let r = unsafe {
        RegSetValueExW(
            key,
            name.as_ptr(),
            0,
            REG_SZ,
            value.as_ptr().cast(),
            (value.len() * 2) as u32,
        )
    };
    // SAFETY: `key` foi aberto acima e não é usado depois.
    unsafe { RegCloseKey(key) };
    if r != 0 {
        return Err(format!("RegSetValueExW: erro {r}"));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Toasts

/// Escapa texto para dentro de um elemento ou atributo XML.
pub(crate) fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // Controles fora de \t \n \r não valem em XML 1.0: o LoadXml
            // recusaria o documento inteiro.
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// `file:///C:/pasta/arquivo.png`, com os caracteres fora do básico em
/// `%XX` (UTF-8).
pub(crate) fn file_uri(path: &std::path::Path) -> String {
    let s = path.to_string_lossy().replace('\\', "/");
    let mut out = String::from("file:///");
    for b in s.trim_start_matches('/').bytes() {
        if b.is_ascii_alphanumeric() || b"/:.-_~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// XML do toast (esquema ToastGeneric). `icon_uri` é o `file:///` do ícone.
pub(crate) fn toast_xml(spec: &ToastSpec, icon_uri: Option<&str>) -> String {
    let mut x = String::from("<toast");
    if spec.require_interaction {
        // "reminder" fica na tela até o usuário agir, mas exige um botão: o de
        // fechar do sistema (texto localizado pelo próprio Windows).
        x.push_str(" scenario=\"reminder\"");
    }
    x.push_str("><visual><binding template=\"ToastGeneric\">");
    x.push_str(&format!("<text>{}</text>", xml_escape(&spec.title)));
    if !spec.body.is_empty() {
        x.push_str(&format!("<text>{}</text>", xml_escape(&spec.body)));
    }
    if !spec.attribution.is_empty() {
        x.push_str(&format!(
            "<text placement=\"attribution\">{}</text>",
            xml_escape(&spec.attribution)
        ));
    }
    if let Some(uri) = icon_uri {
        x.push_str(&format!(
            "<image placement=\"appLogoOverride\" src=\"{}\"/>",
            xml_escape(uri)
        ));
    }
    x.push_str("</binding></visual>");
    if spec.require_interaction {
        x.push_str(
            "<actions><action activationType=\"system\" arguments=\"dismiss\" content=\"\"/></actions>",
        );
    }
    if spec.silent {
        x.push_str("<audio silent=\"true\"/>");
    }
    x.push_str("</toast>");
    x
}

/// Etiqueta do toast: a do site (encurtada por hash se passar do limite do
/// Windows) ou uma única por id.
pub(crate) fn toast_tag(tag: &str, id: u64) -> String {
    if tag.is_empty() {
        return format!("rush-{id}");
    }
    if tag.encode_utf16().count() <= MAX_TAG {
        return tag.to_string();
    }
    // FNV-1a de 64 bits: estável entre execuções (a mesma etiqueta longa cai
    // sempre na mesma curta).
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in tag.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("h{h:016x}")
}

/// Grava o ícone numa pasta temporária, com o nome pelo conteúdo (o mesmo
/// ícone de um site é reaproveitado). O arquivo fica: a central de ações pode
/// mostrar o toast depois que ele sai da tela.
fn write_icon(png: &[u8]) -> Option<PathBuf> {
    let dir = std::env::temp_dir().join("rush-toast-icons");
    std::fs::create_dir_all(&dir).ok()?;
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in png {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    let path = dir.join(format!("{h:016x}.png"));
    if !path.exists() {
        std::fs::write(&path, png).ok()?;
    }
    Some(path)
}

struct LiveToast {
    toast: ToastNotification,
    tag: String,
}

#[derive(Default)]
struct Toasts {
    notifier: Option<ToastNotifier>,
    live: BTreeMap<u64, LiveToast>,
}

fn toasts() -> &'static Mutex<Toasts> {
    static T: OnceLock<Mutex<Toasts>> = OnceLock::new();
    T.get_or_init(Default::default)
}

fn notifier() -> Result<ToastNotifier, String> {
    let mut t = toasts().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(n) = &t.notifier {
        return Ok(n.clone());
    }
    let n = ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID))
        .map_err(|e| format!("CreateToastNotifierWithId: {e}"))?;
    t.notifier = Some(n.clone());
    Ok(n)
}

static NEXT_TOAST: AtomicU64 = AtomicU64::new(1);

pub fn toast_show(
    spec: &ToastSpec,
    on_event: Box<dyn Fn(ToastEvent) + Send + Sync>,
) -> Result<u64, String> {
    ensure_mta();
    register_app_identity()?;
    let notifier = notifier()?;
    // Um app não empacotado às vezes nem tem a configuração (erro): segue e
    // deixa o `Show`/`Failed` dizer.
    if let Ok(s) = notifier.Setting() {
        let why = match s {
            NotificationSetting::DisabledForApplication => {
                Some("as notificações do Rush estão desativadas nas configurações do Windows")
            }
            NotificationSetting::DisabledForUser => {
                Some("as notificações estão desativadas para este usuário do Windows")
            }
            NotificationSetting::DisabledByGroupPolicy => {
                Some("as notificações estão desativadas por política de grupo")
            }
            NotificationSetting::DisabledByManifest => {
                Some("as notificações estão desativadas pelo manifesto do app")
            }
            _ => None,
        };
        if let Some(why) = why {
            return Err(why.into());
        }
    }

    let id = NEXT_TOAST.fetch_add(1, Ordering::Relaxed);
    let icon_uri = spec
        .icon_png
        .as_deref()
        .filter(|b| !b.is_empty())
        .and_then(write_icon)
        .map(|p| file_uri(&p));
    let xml = toast_xml(spec, icon_uri.as_deref());
    let doc = XmlDocument::new().map_err(|e| format!("XmlDocument: {e}"))?;
    doc.LoadXml(&HSTRING::from(xml.as_str()))
        .map_err(|e| format!("XML do toast inválido: {e}"))?;
    let toast = ToastNotification::CreateToastNotification(&doc)
        .map_err(|e| format!("CreateToastNotification: {e}"))?;
    let tag = toast_tag(&spec.tag, id);
    toast
        .SetTag(&HSTRING::from(tag.as_str()))
        .map_err(|e| format!("Tag: {e}"))?;
    toast
        .SetGroup(&HSTRING::from(TOAST_GROUP))
        .map_err(|e| format!("Group: {e}"))?;

    let cb: Arc<dyn Fn(ToastEvent) + Send + Sync> = Arc::from(on_event);
    {
        let cb = cb.clone();
        toast
            .Activated(&TypedEventHandler::<
                ToastNotification,
                windows::core::IInspectable,
            >::new(move |_, _| {
                cb(ToastEvent::Clicked);
                Ok(())
            }))
            .map_err(|e| format!("Activated: {e}"))?;
    }
    {
        let cb = cb.clone();
        toast
            .Dismissed(&TypedEventHandler::<
                ToastNotification,
                ToastDismissedEventArgs,
            >::new(move |_, args| {
                // UserCanceled, TimedOut e ApplicationHidden: tudo vira
                // Dismissed. Só o vencido por tempo continua na central de
                // ações (e no mapa, para `toast_close`).
                let timed_out = args.as_ref().and_then(|a| a.Reason().ok())
                    == Some(ToastDismissalReason::TimedOut);
                if !timed_out {
                    forget(id);
                }
                cb(ToastEvent::Dismissed);
                Ok(())
            }))
            .map_err(|e| format!("Dismissed: {e}"))?;
    }
    {
        let cb = cb.clone();
        toast
            .Failed(
                &TypedEventHandler::<ToastNotification, ToastFailedEventArgs>::new(move |_, _| {
                    forget(id);
                    cb(ToastEvent::Failed);
                    Ok(())
                }),
            )
            .map_err(|e| format!("Failed: {e}"))?;
    }

    // Entra no mapa antes do `Show` (que pode disparar eventos na hora) e
    // sem segurar a trava durante as chamadas ao sistema.
    {
        let mut t = toasts().lock().unwrap_or_else(|e| e.into_inner());
        // Mesma etiqueta: o Windows troca a notificação antiga pela nova.
        t.live.retain(|_, l| l.tag != tag);
        while t.live.len() >= MAX_LIVE_TOASTS {
            t.live.pop_first();
        }
        t.live.insert(
            id,
            LiveToast {
                toast: toast.clone(),
                tag: tag.clone(),
            },
        );
    }
    if let Err(e) = notifier.Show(&toast) {
        forget(id);
        return Err(format!("ToastNotifier::Show: {e}"));
    }
    cb(ToastEvent::Shown);
    Ok(id)
}

fn forget(id: u64) -> Option<LiveToast> {
    toasts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .live
        .remove(&id)
}

pub fn toast_close(id: u64) {
    let Some(live) = forget(id) else {
        return;
    };
    if let Ok(n) = notifier() {
        let _ = n.Hide(&live.toast);
    }
    // Se já saiu da tela, está na central de ações: tira de lá também.
    if let Ok(h) = ToastNotificationManager::History() {
        let _ = h.RemoveGroupedTagWithId(
            &HSTRING::from(live.tag.as_str()),
            &HSTRING::from(TOAST_GROUP),
            &HSTRING::from(APP_ID),
        );
    }
}

// ---------------------------------------------------------------------------
// Controles de mídia do sistema (SMTC)

pub struct MediaControls {
    // `SystemMediaTransportControls` é ágil e o crate `windows` já o declara
    // `Send + Sync`: pode ficar na struct da janela.
    smtc: SystemMediaTransportControls,
    token: i64,
}

fn map_button(b: SystemMediaTransportControlsButton) -> Option<MediaButton> {
    Some(match b {
        SystemMediaTransportControlsButton::Play => MediaButton::Play,
        SystemMediaTransportControlsButton::Pause => MediaButton::Pause,
        SystemMediaTransportControlsButton::Stop => MediaButton::Stop,
        SystemMediaTransportControlsButton::Next => MediaButton::Next,
        SystemMediaTransportControlsButton::Previous => MediaButton::Previous,
        SystemMediaTransportControlsButton::FastForward => MediaButton::FastForward,
        SystemMediaTransportControlsButton::Rewind => MediaButton::Rewind,
        _ => return None,
    })
}

/// Segundos para `TimeSpan` (unidades de 100 ns).
fn span(s: f64) -> TimeSpan {
    TimeSpan {
        Duration: (s.max(0.0) * 1e7) as i64,
    }
}

/// Bytes de uma imagem como `IRandomAccessStream` (síncrono: memória do
/// shlwapi embrulhada pelo shcore, sem operações assíncronas).
fn image_stream(bytes: &[u8]) -> windows::core::Result<IRandomAccessStream> {
    // SAFETY: `SHCreateMemStream` copia os bytes; o slice só precisa viver
    // durante a chamada.
    let stream = unsafe { SHCreateMemStream(Some(bytes)) }.ok_or_else(|| {
        windows::core::Error::from_hresult(windows::Win32::Foundation::E_OUTOFMEMORY)
    })?;
    // SAFETY: `stream` é um IStream válido; o resultado guarda a própria
    // referência a ele.
    unsafe { CreateRandomAccessStreamOverStream(&stream, BSOS_DEFAULT) }
}

impl MediaControls {
    pub fn for_window(
        hwnd: isize,
        on_button: Box<dyn Fn(MediaButton) + Send + Sync>,
    ) -> Result<MediaControls, String> {
        if hwnd == 0 {
            return Err("janela inválida".into());
        }
        ensure_mta();
        let interop =
            factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>()
                .map_err(|e| format!("SMTC (fábrica): {e}"))?;
        // SAFETY: `hwnd` é uma janela de nível superior deste processo (o
        // chamador garante); o SMTC devolvido é ágil.
        let smtc: SystemMediaTransportControls =
            unsafe { interop.GetForWindow(HWND(hwnd as *mut c_void)) }
                .map_err(|e| format!("SMTC GetForWindow: {e}"))?;
        let token = smtc
            .ButtonPressed(&TypedEventHandler::<
                SystemMediaTransportControls,
                SystemMediaTransportControlsButtonPressedEventArgs,
            >::new(move |_, args| {
                if let Some(b) = args
                    .as_ref()
                    .and_then(|a| a.Button().ok())
                    .and_then(map_button)
                {
                    on_button(b);
                }
                Ok(())
            }))
            .map_err(|e| format!("SMTC ButtonPressed: {e}"))?;
        Ok(MediaControls { smtc, token })
    }

    pub fn set_actions(
        &self,
        play: bool,
        pause: bool,
        stop: bool,
        next: bool,
        previous: bool,
        seek: bool,
    ) {
        let s = &self.smtc;
        let _ = s.SetIsEnabled(true);
        let _ = s.SetIsPlayEnabled(play);
        let _ = s.SetIsPauseEnabled(pause);
        let _ = s.SetIsStopEnabled(stop);
        let _ = s.SetIsNextEnabled(next);
        let _ = s.SetIsPreviousEnabled(previous);
        let _ = s.SetIsFastForwardEnabled(seek);
        let _ = s.SetIsRewindEnabled(seek);
    }

    pub fn set_playback(&self, state: MediaPlayback) {
        let status = match state {
            MediaPlayback::None => MediaPlaybackStatus::Closed,
            MediaPlayback::Playing => MediaPlaybackStatus::Playing,
            MediaPlayback::Paused => MediaPlaybackStatus::Paused,
            MediaPlayback::Stopped => MediaPlaybackStatus::Stopped,
        };
        if state != MediaPlayback::None {
            let _ = self.smtc.SetIsEnabled(true);
        }
        let _ = self.smtc.SetPlaybackStatus(status);
    }

    pub fn set_metadata(&self, meta: &MediaMetadata) {
        let Ok(d) = self.smtc.DisplayUpdater() else {
            return;
        };
        let _ = d.ClearAll();
        // "Música" mostra título, artista e álbum na sobreposição (como o
        // Chrome faz também para vídeos).
        let _ = d.SetType(MediaPlaybackType::Music);
        if let Ok(m) = d.MusicProperties() {
            let _ = m.SetTitle(&HSTRING::from(meta.title.as_str()));
            let _ = m.SetArtist(&HSTRING::from(meta.artist.as_str()));
            let _ = m.SetAlbumTitle(&HSTRING::from(meta.album.as_str()));
        }
        if let Some(art) = meta.artwork.as_deref().filter(|a| !a.is_empty()) {
            if let Ok(r) =
                image_stream(art).and_then(|s| RandomAccessStreamReference::CreateFromStream(&s))
            {
                let _ = d.SetThumbnail(&r);
            }
        }
        let _ = d.Update();
    }

    pub fn set_timeline(&self, position_s: f64, duration_s: f64) {
        // Ao vivo (duração infinita) ou desconhecida: sem linha do tempo.
        if !duration_s.is_finite() || duration_s <= 0.0 || !position_s.is_finite() {
            return;
        }
        let Ok(t) = SystemMediaTransportControlsTimelineProperties::new() else {
            return;
        };
        let pos = position_s.clamp(0.0, duration_s);
        let _ = t.SetStartTime(span(0.0));
        let _ = t.SetEndTime(span(duration_s));
        let _ = t.SetMinSeekTime(span(0.0));
        let _ = t.SetMaxSeekTime(span(duration_s));
        let _ = t.SetPosition(span(pos));
        let _ = self.smtc.UpdateTimelineProperties(&t);
    }

    pub fn clear(&self) {
        let _ = self.smtc.SetPlaybackStatus(MediaPlaybackStatus::Closed);
        if let Ok(d) = self.smtc.DisplayUpdater() {
            let _ = d.ClearAll();
            let _ = d.Update();
        }
        let _ = self.smtc.SetIsEnabled(false);
    }
}

impl Drop for MediaControls {
    fn drop(&mut self) {
        // Só solta o tratador: o SMTC é da janela, e outro `MediaControls` da
        // mesma janela pode já estar em uso (para esconder, `clear`).
        let _ = self.smtc.RemoveButtonPressed(self.token);
    }
}
