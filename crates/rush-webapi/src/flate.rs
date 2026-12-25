//! O lado nativo de `CompressionStream` e `DecompressionStream`
//! (`gzip`, `deflate` e `deflate-raw`) com o `flate2` que a rede já usa.
//!
//! O que entra espera aqui comprimido e sai em pedaços pequenos conforme o
//! script puxa (`streams.js` só puxa quando alguém está lendo): um arquivo
//! que se expande mil vezes não ocupa mais do que o que já foi lido dele.

use flate2::{
    Compress, Compression, Crc, Decompress, FlushCompress, FlushDecompress, Status::StreamEnd,
};
use rush_js::{embed as E, Runtime, Value};

use crate::dom::{arg, num_arg, str_arg, R};
use crate::state::with;

/// Tamanho de cada pedaço que sai.
const PIECE: usize = 64 << 10;
/// Quem junta tudo (`new Response(fluxo).text()`) também não pode crescer sem
/// fim: a partir daqui, só segue o que não se expande tanto quanto uma bomba.
const BOMB_BYTES: u64 = 256 << 20;
const BOMB_RATIO: u64 = 100;

enum Engine {
    Deflate(Compress),
    Inflate(Decompress),
}

/// Um fluxo em andamento.
pub(crate) struct Flate {
    engine: Engine,
    input: Vec<u8>,
    pos: usize,
    /// Não vem mais entrada.
    closed: bool,
    /// O corpo comprimido acabou.
    ended: bool,
    /// gzip: cabeçalho e rodapé prontos (lidos ou escritos).
    head: bool,
    tail: bool,
    crc: Crc,
}

impl Flate {
    fn new(format: &str, compress: bool) -> Option<Flate> {
        let (zlib, gzip) = match format {
            "gzip" => (false, true),
            "deflate" => (true, false),
            "deflate-raw" => (false, false),
            _ => return None,
        };
        Some(Flate {
            engine: match compress {
                true => Engine::Deflate(Compress::new(Compression::default(), zlib)),
                false => Engine::Inflate(Decompress::new(zlib)),
            },
            input: Vec::new(),
            pos: 0,
            closed: false,
            ended: false,
            head: !gzip,
            tail: !gzip,
            crc: Crc::new(),
        })
    }

    fn push(&mut self, data: &[u8]) {
        self.input.drain(..self.pos);
        self.pos = 0;
        self.input.extend_from_slice(data);
    }

    /// O próximo pedaço; vazio: falta entrada, ou acabou (se `closed`).
    fn pull(&mut self) -> Result<Vec<u8>, &'static str> {
        match self.engine {
            Engine::Deflate(_) => self.deflate(),
            Engine::Inflate(_) => self.inflate(),
        }
    }

    fn deflate(&mut self) -> Result<Vec<u8>, &'static str> {
        let Engine::Deflate(z) = &mut self.engine else {
            return Ok(Vec::new());
        };
        let mut out = Vec::with_capacity(PIECE);
        if !self.head {
            self.head = true;
            // Sem nome nem data; 255: sistema não informado.
            out.extend([0x1F, 0x8B, 8, 0, 0, 0, 0, 0, 0, 0xFF]);
        }
        while !self.ended && out.len() < PIECE {
            let rest = &self.input[self.pos..];
            if rest.is_empty() && !self.closed {
                break;
            }
            let flush = match self.closed {
                true => FlushCompress::Finish,
                false => FlushCompress::None,
            };
            let before = z.total_in();
            let st = z.compress_vec(rest, &mut out, flush);
            let used = (z.total_in() - before) as usize;
            self.crc.update(&rest[..used]);
            self.pos += used;
            self.ended = st.map_err(|_| "Compression failed")? == StreamEnd;
        }
        if self.ended && !self.tail {
            self.tail = true;
            out.extend(self.crc.sum().to_le_bytes());
            out.extend(self.crc.amount().to_le_bytes());
        }
        Ok(out)
    }

    fn inflate(&mut self) -> Result<Vec<u8>, &'static str> {
        let Engine::Inflate(z) = &mut self.engine else {
            return Ok(Vec::new());
        };
        const BAD: &str = "The compressed data was not valid.";
        let mut out = Vec::new();
        if !self.head {
            match gzip_header(&self.input[self.pos..]).map_err(|()| BAD)? {
                Some(n) => self.pos += n,
                None if self.closed => return Err("Compressed input was truncated."),
                None => return Ok(out),
            }
            self.head = true;
        }
        if !self.ended && self.pos < self.input.len() {
            out.reserve(PIECE);
            // Um pedaço cheio pode deixar saída guardada no `z`: quem chama
            // puxa de novo até vir vazio.
            while !self.ended && out.len() < out.capacity() {
                let rest = &self.input[self.pos..];
                let (in0, out0) = (z.total_in(), z.total_out());
                let st = z.decompress_vec(rest, &mut out, FlushDecompress::None);
                self.pos += (z.total_in() - in0) as usize;
                self.ended = st.map_err(|_| BAD)? == StreamEnd;
                if (z.total_in(), z.total_out()) == (in0, out0) {
                    break;
                }
            }
            self.crc.update(&out);
            if z.total_out() > BOMB_BYTES && z.total_out() / BOMB_RATIO > z.total_in() {
                return Err("The decompressed data is too large.");
            }
        } else if !self.ended {
            // O resto do que já entrou.
            out.reserve(PIECE);
            let st = z.decompress_vec(&[], &mut out, FlushDecompress::None);
            self.ended = st.map_err(|_| BAD)? == StreamEnd;
            self.crc.update(&out);
        }
        if self.ended {
            let rest = &self.input[self.pos..];
            if !self.tail && rest.len() >= 8 {
                let (sum, len) = rest[..8].split_at(4);
                if sum != self.crc.sum().to_le_bytes() || len != self.crc.amount().to_le_bytes() {
                    return Err(BAD);
                }
                self.tail = true;
                self.pos += 8;
            }
            if self.tail && self.pos < self.input.len() {
                return Err("Unexpected input after the end of stream.");
            }
        }
        if self.closed && out.is_empty() && !(self.ended && self.tail) {
            return Err("Compressed input was truncated.");
        }
        Ok(out)
    }
}

/// Tamanho do cabeçalho gzip (RFC 1952), ou `None` se ainda não veio todo.
fn gzip_header(b: &[u8]) -> Result<Option<usize>, ()> {
    let magic = [0x1F, 0x8B, 8];
    if b.iter().zip(magic).any(|(a, m)| *a != m) {
        return Err(());
    }
    if b.len() < 10 {
        return Ok(None);
    }
    let flags = b[3];
    if flags & 0xE0 != 0 {
        return Err(());
    }
    let mut n = 10;
    if flags & 4 != 0 {
        let Some(len) = b.get(n..n + 2) else {
            return Ok(None);
        };
        n += 2 + usize::from(u16::from_le_bytes([len[0], len[1]]));
    }
    // Nome e comentário, cada um até o zero.
    for bit in [8, 16] {
        if flags & bit != 0 {
            let Some(end) = b.get(n..).and_then(|r| r.iter().position(|c| *c == 0)) else {
                return Ok(None);
            };
            n += end + 1;
        }
    }
    if flags & 2 != 0 {
        n += 2;
    }
    Ok((b.len() >= n).then_some(n))
}

/// `N.flateNew(formato, comprimir)` → id, ou 0 se o formato não existe.
fn flate_new(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let format = str_arg(rt, args, 0)?;
    let compress = crate::dom::rt_bool(rt, arg(args, 1));
    let id = with(|s| {
        let Some(f) = Flate::new(&format, compress) else {
            return 0;
        };
        s.next_flate += 1;
        s.flates.insert(s.next_flate, f);
        s.next_flate
    });
    Ok(Value::Number(f64::from(id)))
}

/// `N.flatePush(id, bytes)`: `false` se não são bytes. Sem `bytes`, a
/// entrada acabou.
fn flate_push(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = num_arg(rt, args, 0)? as u32;
    let data = match args.len() {
        1 => None,
        _ => match E::buffer_bytes(rt, args[1]) {
            Some(b) => Some(b),
            None => return Ok(Value::Bool(false)),
        },
    };
    with(|s| {
        if let Some(f) = s.flates.get_mut(&id) {
            match data {
                Some(d) => f.push(&d),
                None => f.closed = true,
            }
        }
    });
    Ok(Value::Bool(true))
}

/// `N.flatePull(id)` → o próximo pedaço, `null` se falta entrada ou acabou,
/// ou a mensagem do erro.
fn flate_pull(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = num_arg(rt, args, 0)? as u32;
    let got = with(|s| s.flates.get_mut(&id).map(Flate::pull));
    match got {
        Some(Ok(b)) if !b.is_empty() => E::new_uint8_array(rt, &b),
        Some(Err(e)) => Ok(rt.new_string(e)),
        _ => Ok(Value::Null),
    }
}

/// `N.flateFree(id)`.
fn flate_free(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = num_arg(rt, args, 0)? as u32;
    with(|s| s.flates.remove(&id));
    Ok(Value::Undefined)
}

pub(crate) fn install(rt: &mut Runtime, n: Value) {
    rt.define_function(n, "flateNew", flate_new, 2);
    rt.define_function(n, "flatePush", flate_push, 2);
    rt.define_function(n, "flatePull", flate_pull, 1);
    rt.define_function(n, "flateFree", flate_free, 1);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Entra em pedaços de `step`; devolve o que saiu.
    fn through(f: &mut Flate, data: &[u8], step: usize) -> Result<Vec<u8>, &'static str> {
        let mut out = Vec::new();
        for c in data.chunks(step) {
            f.push(c);
            drain(f, &mut out)?;
        }
        f.closed = true;
        drain(f, &mut out)?;
        Ok(out)
    }

    fn drain(f: &mut Flate, out: &mut Vec<u8>) -> Result<(), &'static str> {
        loop {
            let b = f.pull()?;
            assert!(b.len() <= 2 * PIECE, "{}", b.len());
            if b.is_empty() {
                return Ok(());
            }
            out.extend(b);
        }
    }

    fn sample() -> Vec<u8> {
        let words = (0..40_000u32).map(|i| format!("{} ", i.wrapping_mul(2_654_435_761) >> 12));
        words.collect::<String>().into_bytes()
    }

    #[test]
    fn what_goes_in_comes_back_in_every_format() {
        for format in ["gzip", "deflate", "deflate-raw"] {
            for data in [Vec::new(), b"oi".to_vec(), sample()] {
                for step in [777, 1 << 20] {
                    let mut c = Flate::new(format, true).unwrap();
                    let z = through(&mut c, &data, step).unwrap();
                    assert!(data.len() < 1000 || z.len() < data.len());
                    for step in [1, 1000, 1 << 20] {
                        if step == 1 && z.len() > 1000 {
                            continue;
                        }
                        let mut d = Flate::new(format, false).unwrap();
                        assert!(through(&mut d, &z, step).unwrap() == data, "{format}");
                    }
                }
            }
        }
        assert!(Flate::new("br", true).is_none());
    }

    #[test]
    fn it_reads_the_gzip_of_others() {
        use std::io::Write;
        let mut w = flate2::GzBuilder::new()
            .filename("a.txt")
            .comment("c")
            .extra([1, 2, 3])
            .write(Vec::new(), Compression::best());
        w.write_all(&sample()).unwrap();
        let z = w.finish().unwrap();
        let mut d = Flate::new("gzip", false).unwrap();
        assert!(through(&mut d, &z, 5).unwrap() == sample());
        // E os outros leem o nosso.
        let mut c = Flate::new("gzip", true).unwrap();
        let z = through(&mut c, &sample(), 4096).unwrap();
        let mut back = Vec::new();
        std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(&z[..]), &mut back).unwrap();
        assert!(back == sample());
    }

    #[test]
    fn cut_changed_or_extended_data_is_an_error() {
        for format in ["gzip", "deflate", "deflate-raw"] {
            let mut c = Flate::new(format, true).unwrap();
            let z = through(&mut c, b"conteudo conteudo conteudo", 100).unwrap();
            let read = |z: &[u8]| through(&mut Flate::new(format, false).unwrap(), z, 7);
            assert!(read(&z).is_ok());
            assert!(read(&z[..z.len() - 1]).is_err(), "{format}: cortado");
            assert!(read(&[]).is_err(), "{format}: vazio");
            let more = [&z[..], b"x"].concat();
            assert!(read(&more).is_err(), "{format}: sobra");
            if format != "deflate-raw" {
                let mut bad = z.clone();
                *bad.last_mut().unwrap() ^= 1;
                assert!(read(&bad).is_err(), "{format}: soma errada");
            }
        }
        let mut d = Flate::new("gzip", false).unwrap();
        assert!(through(&mut d, b"nao e gzip", 100).is_err());
    }

    #[test]
    fn a_bomb_comes_in_pieces_and_stops() {
        // 300 MB de zeros em uns 300 kB.
        let mut z = Vec::new();
        let mut c = Flate::new("gzip", true).unwrap();
        for _ in 0..300 {
            c.push(&vec![0; 1 << 20]);
            drain(&mut c, &mut z).unwrap();
        }
        c.closed = true;
        drain(&mut c, &mut z).unwrap();
        assert!(z.len() < 1 << 20);
        let mut d = Flate::new("gzip", false).unwrap();
        d.push(&z);
        let mut total = 0;
        let end = loop {
            match d.pull() {
                Ok(b) if b.is_empty() => break Ok(()),
                Ok(b) => {
                    assert!(b.len() <= 2 * PIECE);
                    total += b.len() as u64;
                }
                Err(e) => break Err(e),
            }
        };
        assert!(end.is_err() && total <= BOMB_BYTES + PIECE as u64);
    }
}
