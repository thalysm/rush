//! H.264 pelo decodificador do Media Foundation (o MFT de software da
//! Microsoft, síncrono). A saída NV12 é recortada para a área visível e
//! convertida para RGBA em Rust ([`crate::yuv`]).
//!
//! Regras de COM: o Media Foundation é iniciado uma vez por processo e nunca
//! desligado; cada thread que chama o decodificador entra no apartamento
//! multithread (MTA) na primeira chamada. O MFT da Microsoft é "Both"
//! (sem afinidade de thread), então o decodificador pode mudar de thread,
//! desde que uma de cada vez (`&mut self`).

use std::mem::ManuallyDrop;
use std::sync::OnceLock;

use windows::core::{Interface, GUID};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};

use crate::avc::{avcc_to_annexb, parse_avcc};
use crate::yuv::{fit_size, nv12_to_rgba, Nv12, YuvMatrix};
use crate::VideoFrame;

/// Unidades de 100 ns por segundo (o relógio do Media Foundation).
const HNS_PER_SEC: f64 = 10_000_000.0;

/// Trocas de formato seguidas antes de desistir (evita laço infinito com um
/// MFT que insiste em `MF_E_TRANSFORM_STREAM_CHANGE`).
const MAX_STREAM_CHANGES: u32 = 4;

/// Limite da fila de reordenação (o DPB do H.264 tem no máximo 16 quadros).
const MAX_REORDER_DEPTH: usize = 16;

/// Recuo de pts que ainda conta como "fora de ordem" (acima disso, é um salto
/// de trecho).
const REORDER_WINDOW_SECS: f64 = 1.0;

/// Entra no MTA nesta thread, uma vez. Se a thread já for STA (janela, OLE),
/// o `RPC_E_CHANGED_MODE` é ignorado: o MFT é "Both" e funciona igual.
fn ensure_com() {
    thread_local! {
        static COM: () = {
            // SAFETY: CoInitializeEx sem reservado; o resultado (inclusive
            // RPC_E_CHANGED_MODE) só diz o apartamento da thread. Nunca
            // chamamos CoUninitialize: a thread fica no MTA até terminar.
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        };
    }
    COM.with(|_| {});
}

/// `MFStartup` uma vez por processo.
fn mf_startup() -> Result<(), String> {
    static STARTED: OnceLock<Result<(), String>> = OnceLock::new();
    ensure_com();
    STARTED
        .get_or_init(|| {
            // SAFETY: chamada simples de inicialização; o par MFShutdown não
            // é chamado de propósito (vale pelo processo inteiro).
            unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }
                .map_err(|e| format!("MFStartup: {e}"))
        })
        .clone()
}

/// Cria o MFT de H.264 e configura a entrada.
fn create_decoder(low_latency: bool) -> Result<IMFTransform, String> {
    mf_startup()?;
    // SAFETY: CLSID constante, sem agregação; o retorno é um IMFTransform
    // com contagem de referência própria.
    let mft: IMFTransform =
        match unsafe { CoCreateInstance(&CLSID_MSH264DecoderMFT, None, CLSCTX_INPROC_SERVER) } {
            Ok(mft) => mft,
            Err(_) => enumerate_decoder()?,
        };
    // SAFETY: chamadas COM sobre objetos vivos, com argumentos válidos.
    unsafe {
        // Baixa latência: ver `H264Decoder::with_low_latency`.
        if low_latency {
            if let Ok(attrs) = mft.GetAttributes() {
                let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            }
        }
        let input = MFCreateMediaType().map_err(|e| format!("MFCreateMediaType: {e}"))?;
        input
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .and_then(|_| input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264))
            .and_then(|_| {
                input.SetUINT32(
                    &MF_MT_INTERLACE_MODE,
                    MFVideoInterlace_MixedInterlaceOrProgressive.0 as u32,
                )
            })
            .map_err(|e| format!("tipo de entrada H.264: {e}"))?;
        mft.SetInputType(0, &input, 0)
            .map_err(|e| format!("SetInputType(H.264): {e}"))?;
    }
    Ok(mft)
}

/// Procura um MFT síncrono de H.264 registrado (caso o CLSID da Microsoft
/// não esteja disponível).
fn enumerate_decoder() -> Result<IMFTransform, String> {
    let input = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_H264,
    };
    let flags = MFT_ENUM_FLAG(
        MFT_ENUM_FLAG_SYNCMFT.0 | MFT_ENUM_FLAG_LOCALMFT.0 | MFT_ENUM_FLAG_SORTANDFILTER.0,
    );
    let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    // SAFETY: os ponteiros de saída apontam para variáveis locais; a lista
    // devolvida tem `count` entradas, cada uma com uma referência nossa, e é
    // liberada com CoTaskMemFree depois de soltarmos as referências.
    unsafe {
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_DECODER,
            flags,
            Some(&input),
            None,
            &mut list,
            &mut count,
        )
        .map_err(|e| format!("MFTEnumEx: {e}"))?;
        if list.is_null() {
            return Err("nenhum decodificador H.264 no sistema".to_string());
        }
        let activates: Vec<Option<IMFActivate>> = (0..count as usize)
            .map(|i| std::ptr::read(list.add(i)))
            .collect();
        CoTaskMemFree(Some(list as *const _));
        activates
            .iter()
            .flatten()
            .find_map(|a| a.ActivateObject::<IMFTransform>().ok())
            .ok_or_else(|| "nenhum decodificador H.264 utilizável".to_string())
    }
}

/// Se o decodificador H.264 do sistema existe e aceita H.264 (resposta
/// guardada para o processo todo).
pub fn h264_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| create_decoder(false).is_ok())
}

/// Formato da saída NV12 negociada.
#[derive(Clone, Copy, Debug)]
struct OutFormat {
    /// Tamanho alocado (com o alinhamento de macrobloco, ex.: 1920x1088).
    frame_w: usize,
    frame_h: usize,
    /// Passo de `MF_MT_DEFAULT_STRIDE`, se houver.
    stride: Option<usize>,
    /// Área visível dentro do quadro alocado.
    crop_x: usize,
    crop_y: usize,
    crop_w: usize,
    crop_h: usize,
    matrix: YuvMatrix,
    full_range: bool,
}

/// Decodificador H.264 (Media Foundation, software).
pub struct H264Decoder {
    mft: IMFTransform,
    nal_length_size: usize,
    /// SPS e PPS em Annex B, prefixados a cada unidade de acesso chave.
    parameter_sets: Vec<u8>,
    format: Option<OutFormat>,
    /// Buffer de saída reaproveitado (quando o MFT não aloca as suas
    /// amostras) e o tamanho dele.
    out_buffer: Option<(IMFMediaBuffer, u32)>,
    max_w: u32,
    max_h: u32,
    /// Depois de `reset`/`flush`, descarta tudo até o próximo quadro chave.
    need_keyframe: bool,
    scratch: Vec<u8>,
    /// Quadros decodificados ainda não entregues, em ordem de pts.
    pending: Vec<VideoFrame>,
    /// Quantos quadros segurar para corrigir a ordem (cresce se o MFT
    /// entregar fora de ordem).
    reorder_depth: usize,
    /// pts do último quadro entregue.
    last_pts: f64,
}

// SAFETY: o MFT H.264 da Microsoft é um objeto em processo com modelo de
// threads "Both" e as amostras/buffers do Media Foundation são livres de
// thread. O decodificador só é usado por uma thread de cada vez (`&mut self`)
// e toda entrada pública garante o MTA na thread que chama.
unsafe impl Send for H264Decoder {}

impl H264Decoder {
    /// `avcc` é o registro AVCDecoderConfigurationRecord cru (a carga da
    /// caixa `avcC`). Modo de vazão (ver [`H264Decoder::with_low_latency`]).
    pub fn new(avcc: &[u8]) -> Result<Self, String> {
        Self::with_low_latency(avcc, false)
    }

    /// Como [`H264Decoder::new`], escolhendo o modo do MFT:
    ///
    /// - `false` (vazão): o MFT decodifica vários quadros em paralelo, mas só
    ///   entrega o primeiro quando o DPB enche (de 4 quadros em 1080p a 16
    ///   em resoluções pequenas). Cerca de 2x mais rápido por quadro.
    /// - `true` (baixa latência): cada quadro sai assim que a ordem de
    ///   apresentação permite (segue o `max_num_reorder_frames` do VUI; uma
    ///   fila interna corrige fluxos que não o declaram), ao custo de
    ///   decodificar um quadro por vez.
    pub fn with_low_latency(avcc: &[u8], low_latency: bool) -> Result<Self, String> {
        let config = parse_avcc(avcc)?;
        let mft = create_decoder(low_latency)?;
        let mut dec = H264Decoder {
            mft,
            nal_length_size: config.nal_length_size,
            parameter_sets: config.annexb_parameter_sets(),
            format: None,
            out_buffer: None,
            max_w: 0,
            max_h: 0,
            need_keyframe: true,
            scratch: Vec::new(),
            pending: Vec::new(),
            reorder_depth: 0,
            last_pts: f64::NEG_INFINITY,
        };
        dec.select_output_type()?;
        // SAFETY: mensagens de início sem parâmetro sobre um MFT vivo.
        unsafe {
            let _ = dec
                .mft
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            let _ = dec
                .mft
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
        }
        Ok(dec)
    }

    /// Limita o tamanho dos quadros entregues (mantendo a proporção, sem
    /// ampliar). 0 em um eixo quer dizer "sem limite" nele.
    pub fn set_max_output(&mut self, max_w: u32, max_h: u32) {
        self.max_w = max_w;
        self.max_h = max_h;
    }

    /// Decodifica uma unidade de acesso AVCC. Devolve os quadros prontos, em
    /// ordem de apresentação (o decodificador segura alguns para reordenar
    /// quadros B).
    pub fn decode(
        &mut self,
        sample: &[u8],
        pts: f64,
        keyframe: bool,
    ) -> Result<Vec<VideoFrame>, String> {
        ensure_com();
        let mut annexb = std::mem::take(&mut self.scratch);
        annexb.clear();
        let header_len = self.parameter_sets.len();
        annexb.extend_from_slice(&self.parameter_sets);
        let result = avcc_to_annexb(sample, self.nal_length_size, &mut annexb);
        let is_key = match result {
            Ok(has_idr) => keyframe || has_idr,
            Err(e) => {
                self.scratch = annexb;
                return Err(e);
            }
        };
        if self.need_keyframe && !is_key {
            self.scratch = annexb;
            return Ok(Vec::new());
        }
        self.need_keyframe = false;
        let payload = if is_key {
            &annexb[..]
        } else {
            &annexb[header_len..]
        };
        let input = make_input_sample(payload, pts, is_key);
        self.scratch = annexb;
        let input = input?;

        let mut frames = Vec::new();
        // SAFETY: amostra válida para o MFT vivo.
        match unsafe { self.mft.ProcessInput(0, &input, 0) } {
            Ok(()) => {}
            Err(e) if e.code() == MF_E_NOTACCEPTING => {
                self.pull(&mut frames)?;
                // SAFETY: idem.
                unsafe { self.mft.ProcessInput(0, &input, 0) }
                    .map_err(|e| format!("ProcessInput(H.264): {e}"))?;
            }
            Err(e) => return Err(format!("ProcessInput(H.264): {e}")),
        }
        self.pull(&mut frames)?;
        Ok(frames)
    }

    /// Fim do fluxo: entrega os quadros que o decodificador ainda segura.
    pub fn flush(&mut self) -> Vec<VideoFrame> {
        ensure_com();
        let mut frames = Vec::new();
        // SAFETY: mensagens sem parâmetro sobre um MFT vivo.
        let drained = unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)
        };
        if drained.is_ok() {
            let _ = self.pull(&mut frames);
        }
        frames.append(&mut self.pending);
        self.last_pts = f64::NEG_INFINITY;
        // SAFETY: idem.
        unsafe {
            let _ = self
                .mft
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
        }
        self.need_keyframe = true;
        frames
    }

    /// Busca: joga fora tudo o que está no decodificador; a próxima
    /// decodificação começa num quadro chave (os outros são ignorados).
    pub fn reset(&mut self) {
        ensure_com();
        // SAFETY: mensagem sem parâmetro sobre um MFT vivo.
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
        }
        self.pending.clear();
        self.last_pts = f64::NEG_INFINITY;
        self.need_keyframe = true;
    }

    /// Se a decodificação usa a GPU (DXVA). Por ora é sempre por software.
    pub fn hardware(&self) -> bool {
        false
    }

    /// Guarda o quadro na fila de reordenação e entrega os que já podem sair.
    /// Um quadro que chega com pts pouco menor que o último entregue mostra
    /// que o MFT entregou fora de ordem: ele é descartado e a fila passa a
    /// segurar um quadro a mais. Um salto grande para trás é descontinuidade
    /// (novo trecho sem `reset`) e é aceito.
    fn reorder(&mut self, frame: VideoFrame, out: &mut Vec<VideoFrame>) {
        if frame.pts < self.last_pts {
            if self.last_pts - frame.pts < REORDER_WINDOW_SECS {
                self.reorder_depth = (self.reorder_depth + 1).min(MAX_REORDER_DEPTH);
                return;
            }
            out.append(&mut self.pending);
            self.last_pts = f64::NEG_INFINITY;
        }
        let at = self.pending.partition_point(|f| f.pts <= frame.pts);
        self.pending.insert(at, frame);
        while self.pending.len() > self.reorder_depth {
            let next = self.pending.remove(0);
            self.last_pts = next.pts;
            out.push(next);
        }
    }

    /// Escolhe NV12 entre os tipos de saída e lê o formato.
    fn select_output_type(&mut self) -> Result<(), String> {
        let mut index = 0;
        loop {
            // SAFETY: consulta de tipos sobre um MFT vivo.
            let ty = match unsafe { self.mft.GetOutputAvailableType(0, index) } {
                Ok(ty) => ty,
                Err(e) if e.code() == MF_E_NO_MORE_TYPES => {
                    return Err("decodificador H.264 sem saída NV12".to_string())
                }
                Err(e) => return Err(format!("GetOutputAvailableType: {e}")),
            };
            index += 1;
            // SAFETY: leitura de atributo de um tipo vivo.
            if unsafe { ty.GetGUID(&MF_MT_SUBTYPE) }.ok() != Some(MFVideoFormat_NV12) {
                continue;
            }
            // SAFETY: tipo oferecido pelo próprio MFT.
            unsafe { self.mft.SetOutputType(0, &ty, 0) }
                .map_err(|e| format!("SetOutputType(NV12): {e}"))?;
            // SAFETY: o tipo atual existe logo depois de definido.
            let current = unsafe { self.mft.GetOutputCurrentType(0) }
                .map_err(|e| format!("GetOutputCurrentType: {e}"))?;
            self.format = read_format(&current);
            self.out_buffer = None;
            return Ok(());
        }
    }

    /// Puxa quadros até o MFT pedir mais entrada.
    fn pull(&mut self, frames: &mut Vec<VideoFrame>) -> Result<(), String> {
        let mut stream_changes = 0;
        loop {
            // SAFETY: consulta sobre um MFT vivo.
            let info = unsafe { self.mft.GetOutputStreamInfo(0) }
                .map_err(|e| format!("GetOutputStreamInfo: {e}"))?;
            let provides = info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0;
            let sample = if provides {
                None
            } else {
                Some(self.output_sample(info.cbSize, info.cbAlignment)?)
            };
            let mut buffers = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: ManuallyDrop::new(sample),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            }];
            let mut status = 0u32;
            // SAFETY: a estrutura de saída é válida; depois da chamada,
            // retomamos a posse da amostra e dos eventos (que podem ter sido
            // trocados pelo MFT) para soltá-los normalmente.
            let result = unsafe { self.mft.ProcessOutput(0, &mut buffers, &mut status) };
            // SAFETY: cada campo é tirado do ManuallyDrop exatamente uma vez.
            let produced = unsafe { ManuallyDrop::take(&mut buffers[0].pSample) };
            // SAFETY: idem.
            drop(unsafe { ManuallyDrop::take(&mut buffers[0].pEvents) });
            match result {
                Ok(()) => {
                    stream_changes = 0;
                    let no_sample =
                        buffers[0].dwStatus & MFT_OUTPUT_DATA_BUFFER_NO_SAMPLE.0 as u32 != 0;
                    if let (Some(sample), false) = (produced, no_sample) {
                        if let Some(frame) = self.convert(&sample)? {
                            self.reorder(frame, frames);
                        }
                    }
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    stream_changes += 1;
                    if stream_changes > MAX_STREAM_CHANGES {
                        return Err("H.264: troca de formato sem fim".to_string());
                    }
                    self.select_output_type()?;
                }
                Err(e) => return Err(format!("ProcessOutput(H.264): {e}")),
            }
        }
    }

    /// Amostra de saída alocada por nós. O buffer é reaproveitado entre
    /// quadros, mas a amostra é sempre nova: o MFT da Microsoft falha
    /// (`E_FAIL`) se receber de novo a mesma `IMFSample`.
    fn output_sample(&mut self, size: u32, alignment: u32) -> Result<IMFSample, String> {
        let needed = self
            .format
            .map(|f| (f.frame_w * (f.frame_h + f.frame_h.div_ceil(2))) as u32)
            .unwrap_or(0);
        let size = size.max(needed).max(1);
        let reuse = match &self.out_buffer {
            Some((buffer, cap)) if *cap >= size => Some(buffer.clone()),
            _ => None,
        };
        // SAFETY: criação de buffer e amostra; o buffer passa a ser também da
        // amostra (AddBuffer guarda a própria referência).
        unsafe {
            let buffer = match reuse {
                Some(buffer) => buffer,
                None => {
                    let buffer = if alignment > 1 {
                        MFCreateAlignedMemoryBuffer(size, alignment - 1)
                    } else {
                        MFCreateMemoryBuffer(size)
                    }
                    .map_err(|e| format!("MFCreateMemoryBuffer: {e}"))?;
                    self.out_buffer = Some((buffer.clone(), size));
                    buffer
                }
            };
            let _ = buffer.SetCurrentLength(0);
            let sample = MFCreateSample().map_err(|e| format!("MFCreateSample: {e}"))?;
            sample
                .AddBuffer(&buffer)
                .map_err(|e| format!("AddBuffer: {e}"))?;
            Ok(sample)
        }
    }

    /// Lê o NV12 da amostra e converte para RGBA no tamanho pedido.
    fn convert(&self, sample: &IMFSample) -> Result<Option<VideoFrame>, String> {
        let Some(fmt) = self.format else {
            return Ok(None);
        };
        // SAFETY: leitura de atributo de uma amostra viva.
        let time = unsafe { sample.GetSampleTime() }.unwrap_or(0);
        // SAFETY: a amostra tem ao menos um buffer (o MFT acabou de escrever).
        let buffer = unsafe { sample.ConvertToContiguousBuffer() }
            .map_err(|e| format!("ConvertToContiguousBuffer: {e}"))?;
        let (out_w, out_h) = fit_size(fmt.crop_w as u32, fmt.crop_h as u32, self.max_w, self.max_h);
        let rgba = with_locked(&buffer, &fmt, |data, pitch| {
            let y_start = fmt.crop_y * pitch + fmt.crop_x;
            let uv_start = pitch * fmt.frame_h + (fmt.crop_y / 2) * pitch + (fmt.crop_x & !1);
            let nv12 = Nv12 {
                y: data.get(y_start..)?,
                y_stride: pitch,
                uv: data.get(uv_start..)?,
                uv_stride: pitch,
                width: fmt.crop_w,
                height: fmt.crop_h,
            };
            nv12_to_rgba(&nv12, fmt.matrix, fmt.full_range, out_w, out_h)
        })?;
        let Some(rgba) = rgba else {
            return Err("H.264: quadro NV12 menor que o formato anunciado".to_string());
        };
        Ok(Some(VideoFrame {
            width: out_w,
            height: out_h,
            pts: time as f64 / HNS_PER_SEC,
            rgba,
        }))
    }
}

impl Drop for H264Decoder {
    fn drop(&mut self) {
        ensure_com();
        // SAFETY: mensagem sem parâmetro sobre um MFT vivo; as referências
        // COM são soltas pelos Drop dos campos logo depois.
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
        }
    }
}

/// Tranca o buffer (2D se possível, para o passo real) e chama `f` com os
/// bytes e o passo. Destranca sempre.
fn with_locked<R>(
    buffer: &IMFMediaBuffer,
    fmt: &OutFormat,
    f: impl FnOnce(&[u8], usize) -> R,
) -> Result<R, String> {
    let rows = fmt.frame_h + fmt.frame_h.div_ceil(2);
    if let Ok(buffer2d) = buffer.cast::<IMF2DBuffer>() {
        let mut scanline0 = std::ptr::null_mut();
        let mut pitch = 0i32;
        // SAFETY: Lock2D sobre um buffer vivo, com saídas locais.
        unsafe { buffer2d.Lock2D(&mut scanline0, &mut pitch) }
            .map_err(|e| format!("Lock2D: {e}"))?;
        let result = if pitch > 0 && !scanline0.is_null() && pitch as usize >= fmt.frame_w {
            let pitch = pitch as usize;
            // SAFETY: um buffer 2D NV12 trancado tem `frame_h` linhas de luma
            // e `frame_h / 2` de croma, todas com `pitch` bytes, contíguas a
            // partir da primeira linha; fica válido até o Unlock2D abaixo.
            let data = unsafe { std::slice::from_raw_parts(scanline0, pitch * rows) };
            Ok(f(data, pitch))
        } else {
            Err("Lock2D: passo inválido (imagem de baixo para cima?)".to_string())
        };
        // SAFETY: par do Lock2D acima.
        let _ = unsafe { buffer2d.Unlock2D() };
        return result;
    }
    let mut ptr = std::ptr::null_mut();
    let mut len = 0u32;
    // SAFETY: Lock sobre um buffer vivo, com saídas locais.
    unsafe { buffer.Lock(&mut ptr, None, Some(&mut len)) }.map_err(|e| format!("Lock: {e}"))?;
    let pitch = fmt.stride.unwrap_or(fmt.frame_w);
    let result = if ptr.is_null() || (len as usize) < pitch * rows {
        Err("H.264: buffer de saída menor que o quadro".to_string())
    } else {
        // SAFETY: `len` bytes válidos a partir de `ptr` até o Unlock abaixo.
        let data = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
        Ok(f(data, pitch))
    };
    // SAFETY: par do Lock acima.
    let _ = unsafe { buffer.Unlock() };
    result
}

/// Lê tamanho, passo, recorte e cor do tipo de saída atual.
fn read_format(ty: &IMFMediaType) -> Option<OutFormat> {
    // SAFETY: leituras de atributos de um tipo vivo.
    unsafe {
        let size = ty.GetUINT64(&MF_MT_FRAME_SIZE).ok()?;
        let frame_w = (size >> 32) as usize;
        let frame_h = (size & 0xffff_ffff) as usize;
        if frame_w == 0 || frame_h == 0 {
            return None;
        }
        let stride = ty
            .GetUINT32(&MF_MT_DEFAULT_STRIDE)
            .ok()
            .map(|s| s as i32)
            .filter(|&s| s > 0 && s as usize >= frame_w)
            .map(|s| s as usize);
        let (crop_x, crop_y, crop_w, crop_h) = read_area(ty, &MF_MT_MINIMUM_DISPLAY_APERTURE)
            .or_else(|| read_area(ty, &MF_MT_GEOMETRIC_APERTURE))
            .filter(|&(x, y, w, h)| w > 0 && h > 0 && x + w <= frame_w && y + h <= frame_h)
            .unwrap_or((0, 0, frame_w, frame_h));
        let matrix = match ty.GetUINT32(&MF_MT_YUV_MATRIX).ok() {
            Some(m) if m == MFVideoTransferMatrix_BT709.0 as u32 => YuvMatrix::Bt709,
            Some(m) if m == MFVideoTransferMatrix_BT601.0 as u32 => YuvMatrix::Bt601,
            _ => YuvMatrix::default_for_height(crop_h as u32),
        };
        let full_range =
            ty.GetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE).ok() == Some(MFNominalRange_0_255.0 as u32);
        Some(OutFormat {
            frame_w,
            frame_h,
            stride,
            crop_x,
            crop_y,
            crop_w,
            crop_h,
            matrix,
            full_range,
        })
    }
}

/// Lê um `MFVideoArea` (16 bytes: OffsetX, OffsetY como MFOffset, depois
/// SIZE) como (x, y, largura, altura) em pixels inteiros.
fn read_area(ty: &IMFMediaType, key: &GUID) -> Option<(usize, usize, usize, usize)> {
    let mut raw = [0u8; 16];
    let mut got = 0u32;
    // SAFETY: GetBlob escreve no máximo `raw.len()` bytes no array local.
    unsafe { ty.GetBlob(key, &mut raw, Some(&mut got)) }.ok()?;
    if got < 16 {
        return None;
    }
    let x = i16::from_le_bytes([raw[2], raw[3]]);
    let y = i16::from_le_bytes([raw[6], raw[7]]);
    let w = i32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]);
    let h = i32::from_le_bytes([raw[12], raw[13], raw[14], raw[15]]);
    if x < 0 || y < 0 || w <= 0 || h <= 0 {
        return None;
    }
    Some((x as usize, y as usize, w as usize, h as usize))
}

/// Monta a amostra de entrada com os bytes Annex B.
fn make_input_sample(data: &[u8], pts: f64, keyframe: bool) -> Result<IMFSample, String> {
    let len = u32::try_from(data.len()).map_err(|_| "amostra H.264 grande demais")?;
    // SAFETY: buffer novo de `len` bytes; copiamos exatamente `len` bytes
    // para a memória trancada e destrancamos antes de usar.
    unsafe {
        let buffer =
            MFCreateMemoryBuffer(len.max(1)).map_err(|e| format!("MFCreateMemoryBuffer: {e}"))?;
        let mut ptr = std::ptr::null_mut();
        let mut max = 0u32;
        buffer
            .Lock(&mut ptr, Some(&mut max), None)
            .map_err(|e| format!("Lock: {e}"))?;
        if ptr.is_null() || max < len {
            let _ = buffer.Unlock();
            return Err("buffer de entrada inválido".to_string());
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
        let _ = buffer.Unlock();
        buffer
            .SetCurrentLength(len)
            .map_err(|e| format!("SetCurrentLength: {e}"))?;
        let sample = MFCreateSample().map_err(|e| format!("MFCreateSample: {e}"))?;
        sample
            .AddBuffer(&buffer)
            .map_err(|e| format!("AddBuffer: {e}"))?;
        sample
            .SetSampleTime((pts * HNS_PER_SEC).round() as i64)
            .map_err(|e| format!("SetSampleTime: {e}"))?;
        if keyframe {
            let _ = sample.SetUINT32(&MFSampleExtension_CleanPoint, 1);
        }
        Ok(sample)
    }
}
