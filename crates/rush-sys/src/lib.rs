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

use std::io::{self, Read, Write};
use std::path::Path;
use std::time::Duration;

#[cfg(windows)]
mod win;
#[cfg(windows)]
use win as imp;

#[cfg(not(windows))]
mod other;
#[cfg(not(windows))]
use other as imp;

mod desktop;
pub mod shell;
pub use desktop::{pick_folder_dialog, save_file_dialog, system_prefers_light};
pub use shell::{
    mark_of_the_web, open_path, reveal_path, save_file_dialog_filtered, utc_offset_minutes,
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

    /// Duplica a seção para dentro deste processo; devolve o handle que o
    /// filho deve usar.
    pub fn share(&self, shm: &Shm) -> io::Result<u64> {
        shm.0.share_with(Some(&self.inner))
    }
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

/// Escreve texto Unicode na área de transferência do sistema.
pub fn clipboard_set(text: &str) {
    imp::clipboard_set(text)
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

#[cfg(all(test, windows))]
mod tests {
    use super::win::{build_win32_filter, parse_ofn_buffer};
    use std::path::PathBuf;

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
}
