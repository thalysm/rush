//! HTTP/1.1 (RFC 9112) sobre uma conexão própria: escreve o pedido, lê o
//! cabeçalho da resposta (pulando os 1xx) e entrega o corpo em fluxo
//! (`Content-Length`, `chunked` ou até o fim da conexão).
//!
//! Cada leitura tem prazo: o menor entre o prazo total do pedido e o de
//! "parado" (nenhum byte por N s). Uma conexão que deu erro nunca volta ao
//! grupo; uma que terminou o corpo volta (se o servidor não pediu `close`).

use std::io::{self, Read, Write};
use std::time::Instant;

use crate::conn::Io;
use crate::http::{Clock, Head};

/// Teto do cabeçalho de uma resposta.
const MAX_HEAD: usize = 256 * 1024;

/// Uma leitura do soquete, com prazo.
fn read_io(io: &mut Io, out: &mut [u8], clock: &Clock) -> io::Result<usize> {
    io.tcp().set_read_timeout(Some(clock.wait()?))?;
    match io.read(out) {
        // O soquete fechado por quem desistiu parece um fim normal.
        Ok(0) | Err(_) if crate::cancel::canceled() => Err(crate::cancel::error()),
        Err(e) if is_timeout(&e) => Err(clock.timeout_error()),
        r => r,
    }
}

/// Uma conexão HTTP/1.1 com seu buffer de leitura.
pub struct H1 {
    io: Io,
    buf: Vec<u8>,
    start: usize,
    end: usize,
    /// Quantos pedidos já passaram por ela (0: nova).
    pub uses: u32,
    /// Desde quando está ociosa no grupo.
    pub idle_since: Instant,
    /// Em uso por um pedido que pode ser cancelado.
    watch: Option<crate::cancel::Watch>,
}

/// Erro ao ler a resposta: `nothing` diz se nenhum byte chegou (o pedido
/// pode ser repetido noutra conexão).
pub struct RecvErr {
    pub err: io::Error,
    pub nothing: bool,
}

impl H1 {
    pub fn new(io: Io) -> H1 {
        H1 {
            io,
            buf: vec![0; 16 * 1024],
            start: 0,
            end: 0,
            uses: 0,
            idle_since: Instant::now(),
            watch: None,
        }
    }

    /// Ainda serve para outro pedido (nada pendente nem fechado).
    pub fn alive(&self) -> bool {
        self.start == self.end && self.io.idle_alive()
    }

    /// Escreve o pedido inteiro (cabeçalho e corpo numa escrita só).
    #[allow(clippy::too_many_arguments)]
    pub fn send_request(
        &mut self,
        method: &str,
        target: &str,
        host: &str,
        headers: &[(String, String)],
        body: Option<&[u8]>,
        clock: &Clock,
    ) -> io::Result<()> {
        let mut head = format!("{method} {target} HTTP/1.1\r\nHost: {host}\r\n");
        let mut has_conn = false;
        for (k, v) in headers {
            if k.eq_ignore_ascii_case("host") || k.eq_ignore_ascii_case("content-length") {
                continue;
            }
            if v.contains(['\r', '\n']) || k.contains(['\r', '\n', ':', ' ']) {
                continue;
            }
            has_conn |= k.eq_ignore_ascii_case("connection");
            head.push_str(k);
            head.push_str(": ");
            head.push_str(v);
            head.push_str("\r\n");
        }
        if !has_conn {
            head.push_str("Connection: keep-alive\r\n");
        }
        match body {
            Some(b) => head.push_str(&format!("Content-Length: {}\r\n", b.len())),
            None if matches!(method, "POST" | "PUT" | "PATCH") => {
                head.push_str("Content-Length: 0\r\n")
            }
            None => {}
        }
        head.push_str("\r\n");
        let mut out = head.into_bytes();
        if let Some(b) = body {
            out.extend_from_slice(b);
        }
        let tcp = self.io.tcp();
        self.watch = crate::cancel::watch_socket(tcp);
        tcp.set_write_timeout(Some(clock.remaining()?))?;
        self.io.write_all(&out)?;
        self.io.flush()
    }

    /// Uma leitura do soquete para o buffer, com prazo.
    fn fill(&mut self, clock: &Clock) -> io::Result<usize> {
        if self.start == self.end {
            self.start = 0;
            self.end = 0;
        } else if self.end == self.buf.len() {
            if self.start > 0 {
                self.buf.copy_within(self.start..self.end, 0);
                self.end -= self.start;
                self.start = 0;
            } else {
                let n = self.buf.len();
                self.buf.resize(n * 2, 0);
            }
        }
        let n = read_io(&mut self.io, &mut self.buf[self.end..], clock)?;
        self.end += n;
        Ok(n)
    }

    /// Lê o cabeçalho da resposta (os 1xx informativos são pulados).
    pub fn read_head(&mut self, clock: &Clock, method: &str) -> Result<(Head, Framing), RecvErr> {
        let mut nothing = true;
        loop {
            let (head, used) = loop {
                if let Some(pos) = find_head_end(&self.buf[self.start..self.end]) {
                    let text = String::from_utf8_lossy(&self.buf[self.start..self.start + pos]);
                    let head = parse_head(&text).map_err(|e| RecvErr {
                        err: io::Error::new(io::ErrorKind::InvalidData, e),
                        nothing: false,
                    })?;
                    break (head, pos);
                }
                if self.end - self.start > MAX_HEAD {
                    return Err(RecvErr {
                        err: io::Error::new(io::ErrorKind::InvalidData, "cabeçalho grande demais"),
                        nothing: false,
                    });
                }
                match self.fill(clock) {
                    Ok(0) => {
                        return Err(RecvErr {
                            err: io::Error::new(
                                io::ErrorKind::UnexpectedEof,
                                "conexão fechada sem resposta",
                            ),
                            nothing,
                        })
                    }
                    Ok(_) => nothing = false,
                    Err(err) => return Err(RecvErr { err, nothing }),
                }
            };
            self.start += used;
            if (100..200).contains(&head.status) && head.status != 101 {
                continue;
            }
            let framing = framing_of(&head, method).map_err(|why| RecvErr {
                err: io::Error::new(io::ErrorKind::InvalidData, why),
                nothing: false,
            })?;
            return Ok((head, framing));
        }
    }

    /// O resto do fluxo depois do cabeçalho (WebSocket): bytes já lidos e o
    /// fluxo.
    pub fn into_parts(self) -> (Vec<u8>, Io) {
        (self.buf[self.start..self.end].to_vec(), self.io)
    }

    /// Copia para `out` o que houver no buffer ou faz uma leitura.
    fn read_some(&mut self, out: &mut [u8], max: usize, clock: &Clock) -> io::Result<usize> {
        if self.start == self.end {
            // Um corpo grande vai direto para quem lê: menos cópias e pedaços
            // maiores que o buffer daqui.
            let n = out.len().min(max);
            if n >= self.buf.len() {
                return read_io(&mut self.io, &mut out[..n], clock);
            }
            if self.fill(clock)? == 0 {
                return Ok(0);
            }
        }
        let n = (self.end - self.start).min(out.len()).min(max);
        out[..n].copy_from_slice(&self.buf[self.start..self.start + n]);
        self.start += n;
        Ok(n)
    }

    /// Uma linha terminada em CRLF (sem o CRLF).
    fn read_line(&mut self, clock: &Clock) -> io::Result<String> {
        loop {
            if let Some(i) = self.buf[self.start..self.end]
                .windows(2)
                .position(|w| w == b"\r\n")
            {
                let line =
                    String::from_utf8_lossy(&self.buf[self.start..self.start + i]).into_owned();
                self.start += i + 2;
                return Ok(line);
            }
            if self.end - self.start > 64 * 1024 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "linha grande demais",
                ));
            }
            if self.fill(clock)? == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "corpo truncado",
                ));
            }
        }
    }
}

pub fn is_timeout(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    )
}

fn find_head_end(b: &[u8]) -> Option<usize> {
    b.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4)
}

/// Linha de status e campos (nomes em minúsculas; linhas dobradas unidas).
pub fn parse_head(text: &str) -> Result<Head, String> {
    let mut lines = text.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let mut parts = status_line.splitn(3, ' ');
    let version = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/") {
        return Err(format!("linha de status inválida: {status_line:.60}"));
    }
    let status: u16 = parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("status inválido: {status_line:.60}"))?;
    let mut headers: Vec<(String, String)> = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if line.starts_with([' ', '\t']) {
            if let Some(last) = headers.last_mut() {
                last.1.push(' ');
                last.1.push_str(line.trim());
            }
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
        }
    }
    Ok(Head {
        status,
        headers,
        http10: version == "HTTP/1.0",
    })
}

/// Como o corpo termina.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Framing {
    Empty,
    Length(u64),
    Chunked,
    Close,
}

fn framing_of(head: &Head, method: &str) -> Result<Framing, &'static str> {
    if method == "HEAD" || matches!(head.status, 101 | 204 | 304) || head.status < 200 {
        return Ok(Framing::Empty);
    }
    let te = head
        .get("transfer-encoding")
        .unwrap_or_default()
        .to_ascii_lowercase();
    if te.rsplit(',').next().is_some_and(|c| c.trim() == "chunked") {
        return Ok(Framing::Chunked);
    }
    if !te.is_empty() {
        return Ok(Framing::Close);
    }
    let told = head.get("content-length").unwrap_or_default();
    let mut sizes = told.split(',').map(str::trim);
    let first = sizes.next().unwrap_or_default();
    // Dois tamanhos: não dá para saber onde a resposta acaba (e a próxima
    // começa).
    if sizes.any(|s| s != first) {
        return Err("a resposta diz dois tamanhos diferentes");
    }
    Ok(match first.parse::<u64>() {
        Ok(0) => Framing::Empty,
        Ok(n) => Framing::Length(n),
        Err(_) => Framing::Close,
    })
}

/// A conexão pode servir outro pedido depois desta resposta?
pub fn keep_alive(head: &Head, framing: Framing) -> bool {
    let conn = head
        .get("connection")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let close = conn.split(',').any(|t| t.trim() == "close");
    let keep = conn.split(',').any(|t| t.trim() == "keep-alive");
    framing != Framing::Close && !close && (!head.http10 || keep)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Chunk {
    Size,
    Data(u64),
    DataEnd,
    Trailers,
    Done,
}

/// Corpo de uma resposta HTTP/1.1 em fluxo. Ao terminar, a conexão é
/// entregue a `on_done` (volta ao grupo) se pode ser reaproveitada.
pub struct H1Body {
    conn: Option<H1>,
    framing: Framing,
    left: u64,
    chunk: Chunk,
    clock: Clock,
    keep: bool,
    on_done: Option<Box<dyn FnOnce(H1) + Send>>,
}

impl H1Body {
    pub fn new(
        conn: H1,
        framing: Framing,
        keep: bool,
        clock: Clock,
        on_done: Box<dyn FnOnce(H1) + Send>,
    ) -> H1Body {
        let mut b = H1Body {
            conn: Some(conn),
            framing,
            left: match framing {
                Framing::Length(n) => n,
                _ => 0,
            },
            chunk: Chunk::Size,
            clock,
            keep,
            on_done: Some(on_done),
        };
        if framing == Framing::Empty {
            b.finish();
        }
        b
    }

    fn finish(&mut self) {
        self.chunk = Chunk::Done;
        self.framing = Framing::Empty;
        if let (Some(mut c), Some(f)) = (self.conn.take(), self.on_done.take()) {
            c.watch = None;
            if self.keep {
                c.uses += 1;
                c.idle_since = Instant::now();
                f(c);
            }
        }
    }

    fn fail(&mut self) {
        self.conn = None;
        self.on_done = None;
    }

    fn read_inner(&mut self, out: &mut [u8]) -> io::Result<usize> {
        loop {
            let clock = self.clock;
            let Some(c) = self.conn.as_mut() else {
                return Ok(0);
            };
            match self.framing {
                Framing::Empty => return Ok(0),
                Framing::Close => return c.read_some(out, usize::MAX, &clock),
                Framing::Length(_) => {
                    if self.left == 0 {
                        self.finish();
                        return Ok(0);
                    }
                    let n = c.read_some(out, self.left.min(usize::MAX as u64) as usize, &clock)?;
                    if n == 0 {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "corpo truncado",
                        ));
                    }
                    self.left -= n as u64;
                    if self.left == 0 {
                        self.finish();
                    }
                    return Ok(n);
                }
                Framing::Chunked => match self.chunk {
                    Chunk::Size => {
                        let line = c.read_line(&clock)?;
                        let hex = line.split(';').next().unwrap_or("").trim();
                        let n = u64::from_str_radix(hex, 16).map_err(|_| {
                            io::Error::new(io::ErrorKind::InvalidData, "tamanho de bloco inválido")
                        })?;
                        self.chunk = if n == 0 {
                            Chunk::Trailers
                        } else {
                            Chunk::Data(n)
                        };
                    }
                    Chunk::Data(n) => {
                        let got = c.read_some(out, n.min(usize::MAX as u64) as usize, &clock)?;
                        if got == 0 {
                            return Err(io::Error::new(
                                io::ErrorKind::UnexpectedEof,
                                "corpo truncado",
                            ));
                        }
                        let rest = n - got as u64;
                        self.chunk = if rest == 0 {
                            Chunk::DataEnd
                        } else {
                            Chunk::Data(rest)
                        };
                        return Ok(got);
                    }
                    Chunk::DataEnd => {
                        c.read_line(&clock)?;
                        self.chunk = Chunk::Size;
                    }
                    Chunk::Trailers => {
                        if c.read_line(&clock)?.is_empty() {
                            self.finish();
                            return Ok(0);
                        }
                    }
                    Chunk::Done => return Ok(0),
                },
            }
        }
    }
}

impl Read for H1Body {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        match self.read_inner(out) {
            Ok(n) => Ok(n),
            Err(e) => {
                self.fail();
                Err(e)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_head_and_framing() {
        let h = parse_head("HTTP/1.1 200 OK\r\nContent-Length: 5\r\nX-A: 1\r\n  dois\r\n").unwrap();
        assert_eq!(h.status, 200);
        assert_eq!(h.get("x-a").as_deref(), Some("1 dois"));
        assert_eq!(framing_of(&h, "GET"), Ok(Framing::Length(5)));
        assert_eq!(framing_of(&h, "HEAD"), Ok(Framing::Empty));
        let c = parse_head("HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip, chunked").unwrap();
        assert_eq!(framing_of(&c, "GET"), Ok(Framing::Chunked));
        let sized = |v: &str| {
            framing_of(
                &parse_head(&format!("HTTP/1.1 200 OK\r\n{v}")).unwrap(),
                "GET",
            )
        };
        let twice = sized("Content-Length: 5\r\nContent-Length: 5");
        assert_eq!(twice, Ok(Framing::Length(5)));
        assert!(sized("Content-Length: 5\r\nContent-Length: 6").is_err());
        assert!(sized("Content-Length: 5, 6").is_err());
        let old = parse_head("HTTP/1.0 200 OK\r\nContent-Length: 1").unwrap();
        assert!(!keep_alive(&old, Framing::Length(1)));
        assert!(parse_head("lixo").is_err());
    }
}
