//! Adaptador de borda: decodifica os quadros de um `<video>` com `ffmpeg`
//! e entrega RGBA8 ao renderer. O motor continua sendo o Rush; o processo
//! externo é usado apenas como decodificador (como `image`/`fontdue` são
//! usados nas outras bordas). Sem `ffmpeg` instalado, o vídeo segue mudo e
//! sem quadros, mas o áudio via symphonia continua funcionando.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Um quadro pronto para ser pintado dentro da caixa do `<video>`.
#[derive(Clone, Debug)]
pub struct VideoFrame {
    pub id: u32,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone, Debug)]
enum VideoCmd {
    Play(f64),
    Pause,
    Seek(f64),
    Speed(f64),
    Dispose,
}

/// Metadados de vídeo obtidos com `ffprobe` (largura, altura, fps).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VideoInfo {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub duration: f64,
}

/// Sem janela de console (no Windows, um processo de console abriria uma
/// por cima do navegador).
fn quiet(mut c: Command) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

fn tool(name: &str) -> String {
    if let Ok(p) = std::env::var(format!("RUSH_{}", name.to_ascii_uppercase())) {
        return p;
    }
    let exe = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    let fallback = if cfg!(windows) {
        PathBuf::from(r"C:\ffmpeg\bin").join(exe)
    } else {
        PathBuf::from("/usr/bin").join(exe)
    };
    if fallback.is_file() {
        return fallback.to_string_lossy().into_owned();
    }
    name.to_string()
}

/// Lê `largura,altura,num/den` de `ffprobe`. Devolve `None` se o arquivo não
/// tiver faixa de vídeo ou se o `ffprobe` não estiver disponível.
pub fn probe(path: &Path) -> Option<VideoInfo> {
    let out = quiet(Command::new(tool("ffprobe")))
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height,r_frame_rate",
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let vals: Vec<&str> = text.trim().split(',').collect();
    let width: u32 = vals.first()?.parse().ok()?;
    let height: u32 = vals.get(1)?.parse().ok()?;
    let rate = vals.get(2).copied().unwrap_or("30/1");
    let fps = if let Some((n, d)) = rate.split_once('/') {
        let n: f64 = n.parse().ok()?;
        let d: f64 = d.parse().ok()?;
        if d <= 0.0 {
            30.0
        } else {
            (n / d).clamp(1.0, 30.0)
        }
    } else {
        rate.parse::<f64>().unwrap_or(30.0).clamp(1.0, 30.0)
    };
    // Quadros grandes demais não caberiam no orçamento de mem/IPC. Mantemos
    // a proporção e limitamos o maior lado a 640 px; o `<video>` estica o
    // quadro para a caixa como `object-fit: fill` faria.
    let scale = (640.0 / width.max(height) as f64).min(1.0);
    let width = ((width as f64 * scale).round() as u32).max(2);
    let height = ((height as f64 * scale).round() as u32).max(2);
    let duration = quiet(Command::new(tool("ffprobe")))
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=nw=1:nk=1",
        ])
        .arg(path)
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.trim().parse::<f64>().ok())
        .unwrap_or(f64::NAN);
    Some(VideoInfo {
        width,
        height,
        fps,
        duration,
    })
}

///arquivo temporário com a extensão certa para o `ffmpeg` reconhecer o
///contêiner mesmo quando a URL não tem extensão.
pub fn temp_media_file(id: u32, url: &str, content_type: &str, bytes: &[u8]) -> Option<PathBuf> {
    let ext = if content_type.contains("webm") || url.contains("webm") {
        "webm"
    } else if content_type.contains("ogg") || url.contains("ogg") {
        "ogg"
    } else if content_type.contains("quicktime") || url.contains("mov") {
        "mov"
    } else {
        "mp4"
    };
    let path = std::env::temp_dir().join(format!("rush-media-{id}.{ext}"));
    std::fs::write(&path, bytes).ok()?;
    Some(path)
}

pub fn remove_temp_file(path: &Path) {
    let _ = std::fs::remove_file(path);
}

struct Process {
    child: Child,
    stdout: ChildStdout,
    frame_bytes: usize,
    started: Instant,
    start_time: f64,
    fps: f64,
    /// `playbackRate`: quanto o filme anda por segundo de relógio.
    speed: f64,
    index: u64,
}

impl Process {
    fn spawn(path: &Path, at: f64, speed: f64, info: VideoInfo) -> Option<Self> {
        let mut child = quiet(Command::new(tool("ffmpeg")))
            .args(["-v", "error", "-nostdin", "-ss", &format!("{at:.3}"), "-i"])
            .arg(path)
            .args([
                "-an",
                "-sn",
                "-vf",
                &format!("fps={:.3},scale={}:{}", info.fps, info.width, info.height),
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgba",
                "pipe:1",
            ])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .ok()?;
        let stdout = child.stdout.take()?;
        Some(Self {
            child,
            stdout,
            frame_bytes: info.width as usize * info.height as usize * 4,
            started: Instant::now(),
            start_time: at,
            fps: info.fps,
            speed,
            index: 0,
        })
    }

    /// Em que ponto do filme está.
    fn position(&self) -> f64 {
        self.start_time + self.index as f64 / self.fps.max(1.0)
    }

    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// Lê um quadro, esperando o relógio da reprodução. Devolve `None` no fim.
    fn next_frame(&mut self, id: u32) -> Option<VideoFrame> {
        let mut rgba = vec![0u8; self.frame_bytes];
        self.stdout.read_exact(&mut rgba).ok()?;
        let due = Duration::from_secs_f64((self.index as f64 / (self.fps * self.speed)).max(0.0));
        self.index += 1;
        let wait = due.saturating_sub(self.started.elapsed());
        if !wait.is_zero() {
            thread::sleep(wait);
        }
        Some(VideoFrame {
            id,
            // preenchido pelo chamador, que conhece a escala desejada
            width: 0,
            height: 0,
            rgba,
        })
    }
}

/// Controla o decoder de quadros de um elemento. Uma thread por `<video>`.
pub struct VideoDecoder {
    tx: Sender<VideoCmd>,
    thread: Option<JoinHandle<()>>,
}

impl VideoDecoder {
    pub fn start(
        id: u32,
        path: PathBuf,
        info: VideoInfo,
        send: impl Fn(VideoFrame) + Send + Clone + 'static,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name(format!("rush-video-{id}"))
            .spawn(move || run(id, path, info, rx, send))
            .ok();
        Self { tx, thread }
    }

    pub fn play(&self, at: f64) {
        let _ = self.tx.send(VideoCmd::Play(at));
    }

    pub fn pause(&self) {
        let _ = self.tx.send(VideoCmd::Pause);
    }

    pub fn seek(&self, at: f64) {
        let _ = self.tx.send(VideoCmd::Seek(at));
    }

    pub fn set_speed(&self, speed: f64) {
        let _ = self.tx.send(VideoCmd::Speed(speed));
    }

    pub fn dispose(&mut self) {
        let _ = self.tx.send(VideoCmd::Dispose);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for VideoDecoder {
    fn drop(&mut self) {
        let _ = self.tx.send(VideoCmd::Dispose);
    }
}

fn run(id: u32, path: PathBuf, info: VideoInfo, rx: Receiver<VideoCmd>, send: impl Fn(VideoFrame)) {
    let mut proc: Option<Process> = None;
    let mut playing = false;
    // Busca com o vídeo parado: mostra o quadro de lá e para de novo.
    let mut still = false;
    let mut speed = 1.0;
    let mut at = 0.0;
    loop {
        let cmd = if playing {
            match rx.try_recv() {
                Ok(c) => Some(c),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some(VideoCmd::Dispose),
            }
        } else {
            match rx.recv() {
                Ok(c) => Some(c),
                Err(_) => Some(VideoCmd::Dispose),
            }
        };
        match cmd {
            Some(VideoCmd::Dispose) => {
                if let Some(p) = proc.as_mut() {
                    p.kill();
                }
                break;
            }
            Some(VideoCmd::Pause) => {
                playing = false;
                still = false;
                at = proc.as_ref().map_or(at, Process::position);
                if let Some(p) = proc.as_mut() {
                    p.kill();
                }
                proc = None;
            }
            Some(VideoCmd::Speed(k)) => {
                speed = k;
                if let Some(p) = proc.as_mut() {
                    // O relógio dos quadros recomeça no ponto em que está.
                    p.start_time = p.position();
                    p.index = 0;
                    p.started = Instant::now();
                    p.speed = k;
                }
            }
            Some(c @ (VideoCmd::Play(t) | VideoCmd::Seek(t))) => {
                still = matches!(c, VideoCmd::Seek(_)) && (still || !playing);
                if let Some(p) = proc.as_mut() {
                    p.kill();
                }
                proc = Process::spawn(&path, t, speed, info);
                at = t;
                playing = proc.is_some();
            }
            None => {}
        }
        if !playing {
            continue;
        }
        let Some(p) = proc.as_mut() else {
            playing = false;
            continue;
        };
        match p.next_frame(id) {
            Some(mut f) => {
                f.width = info.width;
                f.height = info.height;
                send(f);
                if std::mem::take(&mut still) {
                    playing = false;
                    p.kill();
                    proc = None;
                }
            }
            None => {
                playing = false;
                at = 0.0;
                if let Some(p) = proc.as_mut() {
                    p.kill();
                }
                proc = None;
            }
        }
    }
    remove_temp_file(&path);
}
