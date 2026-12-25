//! Comunicação entre o processo do navegador e os processos de página
//! (renderers), ADR 0005.
//!
//! - [`msg`]: as mensagens e a codificação binária delas (versionada, com
//!   tetos de tamanho e validação na chegada);
//! - [`read_message`]/[`write_message`]: enquadramento sobre qualquer
//!   `Read`/`Write` (canos anônimos entre processos);
//! - [`mem_pipe`]: cano em memória, para rodar o renderer numa thread
//!   (`--single-process`) com o mesmo protocolo.
//!
//! Sem dependências: só a biblioteca padrão. O que fala com o sistema
//! operacional (criar processos, memória compartilhada, sandbox) fica no
//! adaptador `rush-sys`.

pub mod ctxmenu;
pub mod dialog;
pub mod eme;
pub mod fill;
pub mod find;
pub mod forms;
pub mod frames;
pub mod msg;
pub mod picker;
pub mod platform;
pub mod save;
pub mod savepage;
pub mod shot;
pub mod spell;
pub mod transfer;
pub mod wheel;
pub mod wire;

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::sync::{Arc, Condvar, Mutex};

pub use ctxmenu::*;
pub use dialog::*;
pub use fill::*;
pub use find::*;
pub use forms::*;
pub use msg::*;
pub use picker::*;
pub use platform::{PVal, PermissionKind, PermissionState};
pub use save::*;
pub use savepage::*;
pub use shot::*;
pub use spell::*;
pub use transfer::*;
pub use wheel::{Unhandled, Wheel};
pub use wire::DecodeError;

/// Escreve uma mensagem já codificada (`encode()`, com o prefixo) e esvazia
/// o buffer de saída.
pub fn write_message(w: &mut (impl Write + ?Sized), frame: &[u8]) -> io::Result<()> {
    w.write_all(frame)?;
    w.flush()
}

/// Lê o corpo da próxima mensagem. `Ok(None)`: o outro lado fechou o canal
/// entre mensagens. Tamanho acima de [`MAX_MESSAGE`] é erro (`InvalidData`);
/// a memória cresce com os bytes que chegam, não com o tamanho anunciado.
pub fn read_message(r: &mut (impl Read + ?Sized)) -> io::Result<Option<Vec<u8>>> {
    let mut len = [0u8; 4];
    let mut got = 0;
    while got < 4 {
        match r.read(&mut len[got..]) {
            Ok(0) if got == 0 => return Ok(None),
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    let n = u32::from_le_bytes(len) as usize;
    if n == 0 || n > MAX_MESSAGE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "mensagem IPC com tamanho inválido",
        ));
    }
    let mut buf = Vec::with_capacity(n.min(1 << 20));
    r.take(n as u64).read_to_end(&mut buf)?;
    if buf.len() != n {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(Some(buf))
}

// ------------------------------------------------------- cano em memória

#[derive(Default)]
struct PipeState {
    buf: VecDeque<u8>,
    writer_closed: bool,
    reader_closed: bool,
}

#[derive(Default)]
struct PipeShared {
    state: Mutex<PipeState>,
    cv: Condvar,
}

/// Ponta de leitura de [`mem_pipe`]: bloqueia até haver dados; devolve 0
/// quando a ponta de escrita foi solta e tudo foi lido.
pub struct MemReader(Arc<PipeShared>);

/// Ponta de escrita de [`mem_pipe`]. Escrever depois que a leitura foi
/// solta dá `BrokenPipe`, como num cano do sistema.
pub struct MemWriter(Arc<PipeShared>);

/// Cano de bytes em memória, com as mesmas regras de um cano anônimo.
pub fn mem_pipe() -> (MemReader, MemWriter) {
    let s = Arc::new(PipeShared::default());
    (MemReader(s.clone()), MemWriter(s))
}

impl Read for MemReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        let mut st = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if !st.buf.is_empty() {
                let n = out.len().min(st.buf.len());
                for (o, b) in out.iter_mut().zip(st.buf.drain(..n)) {
                    *o = b;
                }
                return Ok(n);
            }
            if st.writer_closed {
                return Ok(0);
            }
            st = self.0.cv.wait(st).unwrap_or_else(|e| e.into_inner());
        }
    }
}

impl Drop for MemReader {
    fn drop(&mut self) {
        let mut st = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        st.reader_closed = true;
        st.buf.clear();
    }
}

impl Write for MemWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let mut st = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.reader_closed {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        st.buf.extend(data);
        self.0.cv.notify_all();
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for MemWriter {
    fn drop(&mut self) {
        let mut st = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        st.writer_closed = true;
        self.0.cv.notify_all();
    }
}

#[cfg(test)]
mod tests;
