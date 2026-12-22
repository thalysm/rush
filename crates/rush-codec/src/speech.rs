//! Leitura em voz alta pela voz do sistema (SAPI, `ISpVoice`).
//!
//! Uma fala por vez, numa thread própria (o COM e a voz vivem nela). Quem
//! pede precisa continuar perguntando [`speaking`]: sem isso por alguns
//! segundos (a página fechou, travou ou navegou) a fala para.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Media::Speech::{
    ISpVoice, SpVoice, SPF_ASYNC, SPF_IS_XML, SPF_PURGEBEFORESPEAK, SPRS_DONE, SPVOICESTATUS,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
};

/// Sem perguntas por este tempo, a fala para.
const ORPHAN: Duration = Duration::from_secs(5);

enum Cmd {
    Say { xml: String, rate: i32 },
    Ping,
    Stop,
}

static TX: Mutex<Option<Sender<Cmd>>> = Mutex::new(None);
static BUSY: AtomicBool = AtomicBool::new(false);

/// Fala `text` com uma voz do idioma `lang` (`pt-BR`), se houver.
/// `rate` vai de -10 a 10. Interrompe a fala anterior.
pub fn say(text: &str, lang: &str, rate: i32) -> Result<(), String> {
    let cmd = || Cmd::Say {
        xml: xml(text, lang),
        rate,
    };
    BUSY.store(true, Ordering::Release);
    let mut tx = TX.lock().unwrap_or_else(|e| e.into_inner());
    if tx.as_ref().is_some_and(|t| t.send(cmd()).is_ok()) {
        return Ok(());
    }
    let (s, r) = mpsc::channel();
    let (ready_s, ready_r) = mpsc::channel();
    std::thread::Builder::new()
        .name("rush-voz".into())
        .spawn(move || {
            run(&r, &ready_s);
            BUSY.store(false, Ordering::Release);
        })
        .map_err(|e| e.to_string())?;
    match ready_r.recv_timeout(Duration::from_secs(10)) {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return Err(format!("voz do sistema indisponível: {e}")),
        Err(_) => return Err("a voz do sistema não respondeu".into()),
    }
    let _ = s.send(cmd());
    *tx = Some(s);
    Ok(())
}

/// Ainda falando? Também avisa que há alguém ouvindo.
pub fn speaking() -> bool {
    send(Cmd::Ping);
    BUSY.load(Ordering::Acquire)
}

pub fn stop() {
    send(Cmd::Stop);
}

fn send(c: Cmd) {
    if let Some(t) = TX.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        let _ = t.send(c);
    }
}

/// O texto no XML do SAPI, com o idioma pedido como preferência.
fn xml(text: &str, lang: &str) -> String {
    let mut out = String::with_capacity(text.len() + 64);
    let id = lang_id(lang);
    if let Some(id) = id {
        out.push_str(&format!("<voice optional=\"Language={id:x}\">"));
    }
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c if (c as u32) < 0x20 => out.push(' '),
            c => out.push(c),
        }
    }
    if id.is_some() {
        out.push_str("</voice>");
    }
    out
}

/// LANGID do Windows para os idiomas com vozes mais comuns.
fn lang_id(lang: &str) -> Option<u32> {
    let l = lang.to_ascii_lowercase();
    let main = l.split('-').next().unwrap_or("");
    Some(match (l.as_str(), main) {
        ("pt-pt", _) => 0x816,
        (_, "pt") => 0x416,
        ("en-gb", _) => 0x809,
        (_, "en") => 0x409,
        ("es-mx", _) => 0x80a,
        (_, "es") => 0xc0a,
        (_, "fr") => 0x40c,
        (_, "de") => 0x407,
        (_, "it") => 0x410,
        (_, "ja") => 0x411,
        (_, "ko") => 0x412,
        ("zh-tw" | "zh-hant", _) => 0x404,
        (_, "zh") => 0x804,
        (_, "ru") => 0x419,
        (_, "pl") => 0x415,
        (_, "nl") => 0x413,
        _ => return None,
    })
}

fn run(rx: &mpsc::Receiver<Cmd>, ready: &Sender<Result<(), String>>) {
    // SAFETY: COM iniciado e encerrado nesta thread; a voz não sai dela.
    unsafe {
        let init = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        match CoCreateInstance::<_, ISpVoice>(&SpVoice, None, CLSCTX_ALL) {
            Ok(v) => {
                let _ = ready.send(Ok(()));
                serve(&v, rx);
            }
            Err(e) => {
                let _ = ready.send(Err(e.message()));
            }
        }
        if init {
            CoUninitialize();
        }
    }
}

fn serve(v: &ISpVoice, rx: &mpsc::Receiver<Cmd>) {
    let mut heard = Instant::now();
    // Para testar sem som na sala.
    if std::env::var_os("RUSH_VOICE_MUTE").is_some() {
        // SAFETY: chamada sem ponteiros.
        let _ = unsafe { v.SetVolume(0) };
    }
    let purge = || {
        // SAFETY: texto nulo com PURGE só esvazia a fila.
        let _ = unsafe { v.Speak(PCWSTR::null(), SPF_PURGEBEFORESPEAK.0 as u32, None) };
        BUSY.store(false, Ordering::Release);
    };
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(Cmd::Say { xml, rate }) => {
                heard = Instant::now();
                let flags = SPF_ASYNC.0 | SPF_PURGEBEFORESPEAK.0 | SPF_IS_XML.0;
                let text = HSTRING::from(xml);
                // SAFETY: `text` vive até o fim da chamada (o SAPI copia).
                let ok = unsafe {
                    let _ = v.SetRate(rate);
                    v.Speak(&text, flags as u32, None).is_ok()
                };
                BUSY.store(ok, Ordering::Release);
            }
            Ok(Cmd::Ping) => heard = Instant::now(),
            Ok(Cmd::Stop) => purge(),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if BUSY.load(Ordering::Acquire) {
            let mut st = SPVOICESTATUS::default();
            // SAFETY: ponteiro para um local válido.
            let r = unsafe { v.GetStatus(&mut st, std::ptr::null_mut()) };
            if r.is_err() || st.dwRunningState & SPRS_DONE.0 as u32 != 0 {
                BUSY.store(false, Ordering::Release);
            } else if heard.elapsed() > ORPHAN {
                purge();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_cannot_inject_sapi_markup() {
        let x = xml("a <voice required=\"x\"> & b\n", "pt-BR");
        assert_eq!(
            x,
            "<voice optional=\"Language=416\">a &lt;voice required=\"x\"&gt; &amp; b </voice>"
        );
        assert_eq!(xml("oi", "xx"), "oi");
    }

    #[test]
    #[ignore = "usa o áudio do sistema"]
    fn speaks_and_finishes() {
        say("Uma frase curta para testar a voz.", "pt-BR", 5).unwrap();
        let t = Instant::now();
        std::thread::sleep(Duration::from_millis(400));
        assert!(speaking());
        while speaking() && t.elapsed() < Duration::from_secs(15) {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!speaking());
    }
}
