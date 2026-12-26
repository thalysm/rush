//! Fora do Windows: processo separado, sem sandbox do sistema (seccomp,
//! namespaces e Seatbelt ficam para depois, ADR 0005) e sem memória
//! compartilhada (os quadros vão pelo cano).

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::AsFd;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::{ChildIo, Memory, Sandbox, SpawnOptions};

pub struct Child {
    child: Mutex<std::process::Child>,
    pid: u32,
}

pub fn spawn(
    exe: &Path,
    args: &[String],
    _opts: &SpawnOptions,
) -> io::Result<(Child, ChildIo, Sandbox)> {
    let mut child = Command::new(exe)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;
    let to_child = child.stdin.take().ok_or(io::ErrorKind::BrokenPipe)?;
    let from_child = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
    let pid = child.id();
    Ok((
        Child {
            child: Mutex::new(child),
            pid,
        },
        ChildIo {
            to_child: Box::new(to_child),
            from_child: Box::new(from_child),
        },
        Sandbox::default(),
    ))
}

impl Child {
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Tempo de CPU do processo (sem medida fora do Windows).
    pub fn cpu_time(&self) -> Option<Duration> {
        None
    }

    pub fn set_front(&self, _front: bool) {}

    pub fn kill(&self) {
        if let Ok(mut c) = self.child.lock() {
            let _ = c.kill();
        }
    }

    pub fn exit_code(&self) -> Option<i64> {
        let mut c = self.child.lock().ok()?;
        match c.try_wait() {
            Ok(Some(s)) => Some(s.code().unwrap_or(-1) as i64),
            _ => None,
        }
    }

    pub fn wait_timeout(&self, d: Duration) -> Option<i64> {
        let end = Instant::now() + d;
        loop {
            if let Some(c) = self.exit_code() {
                return Some(c);
            }
            if Instant::now() >= end {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn memory(&self) -> Option<Memory> {
        memory_of(&format!("/proc/{}/status", self.pid))
    }
}

/// `VmRSS`/`VmHWM`/`RssAnon` do Linux (outros sistemas: sem medida).
fn memory_of(path: &str) -> Option<Memory> {
    let s = std::fs::read_to_string(path).ok()?;
    let kb = |key: &str| {
        s.lines()
            .find(|l| l.starts_with(key))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse::<u64>().ok())
            .map_or(0, |v| v * 1024)
    };
    Some(Memory {
        working_set: kb("VmRSS:"),
        peak_working_set: kb("VmHWM:"),
        private: kb("RssAnon:"),
    })
}

pub fn total_memory() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = text.lines().find(|l| l.starts_with("MemTotal:"))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb * 1024)
}

pub fn self_memory() -> Option<Memory> {
    memory_of("/proc/self/status")
}

pub struct Shm;

impl Shm {
    pub fn create(_len: usize) -> io::Result<Shm> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn share_with(&self, _child: Option<&Child>) -> io::Result<u64> {
        Err(io::ErrorKind::Unsupported.into())
    }

    /// # Safety
    /// Sem efeito aqui.
    pub unsafe fn open(_handle: u64, _len: usize) -> io::Result<Shm> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn len(&self) -> usize {
        0
    }

    pub fn ptr(&self) -> *mut u8 {
        std::ptr::NonNull::<u32>::dangling().as_ptr().cast()
    }

    pub fn pixels_mut(&mut self) -> &mut [u32] {
        &mut []
    }
}

pub fn renderer_stdio() -> io::Result<(Box<dyn Read + Send>, Box<dyn Write + Send>)> {
    // Sem `dup2` (sem libc) a saída padrão continua sendo o cano: o motor não
    // pode imprimir na saída padrão dentro do renderer.
    let input = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    let output = File::from(io::stdout().as_fd().try_clone_to_owned()?);
    Ok((Box::new(input), Box::new(output)))
}

pub fn crash() -> ! {
    std::process::abort()
}

pub fn trim_memory() {}

pub fn clipboard_get() -> Option<String> {
    None
}

pub fn clipboard_rich(_limits: (usize, usize)) -> crate::clip::Rich {
    crate::clip::Rich::default()
}

pub fn clipboard_offers() -> bool {
    false
}

pub fn clipboard_set(_text: &str) {}

pub fn clipboard_set_image(_png: &[u8], _dib: &[u8]) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

pub fn enable_high_res_timer() {}

pub fn open_file_dialog(_accept: &str, _multiple: bool) -> Vec<std::path::PathBuf> {
    Vec::new()
}

pub struct WaveOut;

impl WaveOut {
    pub fn open(sample_rate: u32, channels: u16) -> io::Result<WaveOut> {
        if sample_rate == 0 || channels == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid audio format",
            ));
        }
        Ok(WaveOut)
    }

    pub fn write_pcm_i16(&mut self, _samples: &[i16]) -> io::Result<()> {
        Ok(())
    }

    pub fn set_volume(&mut self, _volume: f32) {}

    pub fn reset(&mut self) {}

    pub fn free_slots(&self) -> usize {
        8
    }

    pub fn played_frames(&mut self) -> u64 {
        0
    }

    pub fn pause(&mut self) {}

    pub fn resume(&mut self) {}
}

// Integração com o sistema: sem Screen Wake Lock, notificações nativas nem
// controles de mídia por enquanto (D-Bus/MPRIS e afins ficam para depois).

const UNAVAILABLE: &str = "indisponível nesta plataforma";

pub fn set_frame(_hwnd: isize, _state: crate::FrameState) -> bool {
    false
}

pub fn clear_frame(_hwnd: isize) {}

pub fn keep_display_on(_on: bool) -> bool {
    false
}

pub fn register_app_identity() -> Result<(), String> {
    Err(UNAVAILABLE.into())
}

pub fn set_process_app_id() {}

pub fn on_session_end(_hwnd: isize, _f: fn()) -> bool {
    false
}

pub fn post_key(_hwnd: isize, _vk: u16) {}

pub fn process_alive(pid: u32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

pub fn window_from_point(_x: i32, _y: i32) -> Option<isize> {
    None
}

pub fn message_box(title: &str, text: &str) {
    eprintln!("{title}: {text}");
}

pub fn toast_show(
    _spec: &crate::ToastSpec,
    _on_event: Box<dyn Fn(crate::ToastEvent) + Send + Sync>,
) -> Result<u64, String> {
    Err(UNAVAILABLE.into())
}

pub fn toast_close(_id: u64) {}

pub struct MediaControls;

impl MediaControls {
    pub fn for_window(
        _hwnd: isize,
        _on_button: Box<dyn Fn(crate::MediaButton) + Send + Sync>,
    ) -> Result<MediaControls, String> {
        Err(UNAVAILABLE.into())
    }

    pub fn set_actions(
        &self,
        _play: bool,
        _pause: bool,
        _stop: bool,
        _next: bool,
        _previous: bool,
        _seek: bool,
    ) {
    }

    pub fn set_playback(&self, _state: crate::MediaPlayback) {}

    pub fn set_metadata(&self, _meta: &crate::MediaMetadata) {}

    pub fn set_timeline(&self, _position_s: f64, _duration_s: f64) {}

    pub fn clear(&self) {}
}

pub fn user_registry() -> Result<Box<dyn crate::register::Registry>, String> {
    Err(UNAVAILABLE.into())
}

pub fn associations_changed() {}

pub fn open_default_apps(_client: &str) -> Result<(), String> {
    Err(UNAVAILABLE.into())
}

pub struct Speller;

impl Speller {
    pub fn new() -> Option<Speller> {
        None
    }

    pub fn languages(&self) -> &[String] {
        &[]
    }

    pub fn check(&mut self, _lang: &str, _text: &str) -> Option<Vec<(u32, u32)>> {
        None
    }

    pub fn suggest(&mut self, _lang: &str, _word: &str, _max: usize) -> Vec<String> {
        Vec::new()
    }
}

pub fn create_shortcut(_file: &std::path::Path, _s: &crate::Shortcut) -> Result<(), String> {
    Err(UNAVAILABLE.into())
}

pub fn set_jump_list(_app_id: &str, _tasks: &[crate::Shortcut]) -> Result<(), String> {
    Err(UNAVAILABLE.into())
}

pub fn clear_jump_list(_app_id: &str) -> Result<(), String> {
    Err(UNAVAILABLE.into())
}

pub struct DropTarget;

impl DropTarget {
    pub fn new(_hwnd: isize, _f: Box<dyn Fn(crate::DropEvent)>) -> Result<DropTarget, String> {
        Err("arrastar e soltar só existe no Windows".into())
    }

    pub fn reply(&self, _r: crate::DropReply) {}
}
