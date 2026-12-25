//! Adaptador de borda: decodifica os quadros de um `<video>` com `ffmpeg`
//! e entrega RGBA8 ao renderer. O motor continua sendo o Rush; o processo
//! externo é usado apenas como decodificador (como `image`/`fontdue` são
//! usados nas outras bordas). Sem `ffmpeg` instalado, o vídeo segue sem
//! quadros, mas o áudio via symphonia continua funcionando.
//!
//! O relógio é do player ([`crate::mse_player`]): aqui só saem quadros, uns
//! poucos à frente.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, TryRecvError};
use std::sync::Arc;
use std::thread;

use rush_codec::VideoFrame;

/// Metadados de vídeo obtidos com `ffprobe` (largura, altura, fps).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VideoInfo {
    /// Tamanho dos quadros que saem.
    pub width: u32,
    pub height: u32,
    /// Tamanho no arquivo.
    pub natural: (u32, u32),
    pub fps: f64,
    pub duration: f64,
}

impl VideoInfo {
    pub fn new(width: u32, height: u32, fps: Option<f64>) -> Self {
        // Quadros grandes demais não caberiam no orçamento de mem/IPC.
        // Mantemos a proporção e limitamos o maior lado a 640 px; o `<video>`
        // estica o quadro para a caixa como `object-fit: fill` faria.
        let scale = (640.0 / f64::from(width.max(height).max(1))).min(1.0);
        let fit = |v: u32| ((f64::from(v) * scale).round() as u32).max(2);
        VideoInfo {
            width: fit(width),
            height: fit(height),
            natural: (width, height),
            fps: fps.unwrap_or(30.0).clamp(1.0, 30.0),
            duration: f64::NAN,
        }
    }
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
///
/// `format` é o contêiner já reconhecido: o arquivo é da web, e o `ffmpeg`
/// deixado a adivinhar abriria também listas que apontam para outros.
pub fn probe(path: &Path, format: &str) -> Option<VideoInfo> {
    let out = quiet(Command::new(tool("ffprobe")))
        .args([
            "-v",
            "error",
            "-f",
            format,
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
    let fps = match rate.split_once('/') {
        Some((n, d)) => {
            let (n, d): (f64, f64) = (n.parse().ok()?, d.parse().ok()?);
            (d > 0.0).then_some(n / d)
        }
        None => rate.parse().ok(),
    };
    let duration = quiet(Command::new(tool("ffprobe")))
        .args([
            "-v",
            "error",
            "-f",
            format,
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
        duration,
        ..VideoInfo::new(width, height, fps)
    })
}

/// Quem escreve o WebM na entrada do `ffmpeg`.
type Feed = Box<dyn FnOnce(&mut dyn Write) + Send>;

/// De onde o `ffmpeg` lê.
pub enum Input {
    /// Um arquivo e o formato dele.
    File(PathBuf, &'static str),
    /// Escreve um WebM na entrada dele até acabar ou ela fechar.
    Pipe(Feed),
}

/// Quadros à espera no canal.
const AHEAD: usize = 3;

/// Os quadros de um vídeo a partir de um ponto. Soltar encerra o `ffmpeg`.
pub struct Film {
    child: Child,
    frames: Receiver<VideoFrame>,
    fps: f64,
    /// Interrompe quem lê o arquivo para a entrada dele.
    stop: Arc<AtomicBool>,
}

impl Film {
    pub fn start(
        id: u32,
        input: Input,
        at: f64,
        info: VideoInfo,
        stop: Arc<AtomicBool>,
    ) -> Option<Film> {
        let mut c = quiet(Command::new(tool("ffmpeg")));
        c.args(["-v", "error"]);
        let start = match &input {
            Input::File(p, format) => {
                c.args(["-nostdin", "-f", format, "-ss", &format!("{at:.3}")]);
                c.arg("-i").arg(p);
                String::new()
            }
            // O fluxo começa num ponto anterior e mantém os tempos dele: o
            // filtro corta até `at`.
            Input::Pipe(_) => {
                c.args(["-copyts", "-f", "matroska", "-i", "pipe:0"]);
                format!(":start_time={at:.3}")
            }
        };
        let filter = format!(
            "fps=fps={:.3}{start},scale={}:{}",
            info.fps, info.width, info.height
        );
        c.args(["-an", "-sn", "-vf", &filter, "-fps_mode", "passthrough"]);
        c.args(["-f", "rawvideo", "-pix_fmt", "rgba", "pipe:1"]);
        let piped = matches!(input, Input::Pipe(_));
        let mut child = c
            .stdin(if piped { Stdio::piped() } else { Stdio::null() })
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .ok()?;
        let mut stdout = child.stdout.take()?;
        if let (Input::Pipe(feed), Some(mut stdin)) = (input, child.stdin.take()) {
            let t = thread::Builder::new().name(format!("rush-video-{id}-lê"));
            let _ = t.spawn(move || feed(&mut stdin));
        }
        let (tx, frames) = sync_channel(AHEAD);
        let bytes = info.width as usize * info.height as usize * 4;
        let t = thread::Builder::new().name(format!("rush-video-{id}"));
        let _ = t.spawn(move || {
            for n in 0u64.. {
                let mut rgba = vec![0u8; bytes];
                let frame = stdout.read_exact(&mut rgba).map(|()| VideoFrame {
                    width: info.width,
                    height: info.height,
                    pts: at + n as f64 / info.fps,
                    rgba,
                });
                if !frame.is_ok_and(|f| tx.send(f).is_ok()) {
                    return;
                }
            }
        });
        Some(Film {
            child,
            frames,
            fps: info.fps,
            stop,
        })
    }

    pub fn next(&self) -> Result<VideoFrame, TryRecvError> {
        self.frames.try_recv()
    }

    /// Quanto dura um quadro (s).
    pub fn step(&self) -> f64 {
        1.0 / self.fps
    }
}

impl Drop for Film {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
