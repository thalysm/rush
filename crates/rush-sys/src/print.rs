//! Impressoras do sistema: lista (`EnumPrinters`) e impressão de páginas já
//! rasterizadas pelo GDI (`StartDoc`/`StartPage`/`StretchDIBits`).
//!
//! O documento é desenhado pelo Rush; aqui só se entrega cada página, em
//! pixels, na resolução da impressora. O papel e a orientação vão no
//! `DEVMODE` do trabalho (a impressora pode recusar e usar os dela; a
//! página então é centralizada e reduzida para caber na área imprimível).

use std::path::Path;

/// Impressora instalada.
#[derive(Clone, Debug, PartialEq)]
pub struct Printer {
    pub name: String,
    pub default: bool,
}

/// Impressoras instaladas (locais e conexões), a padrão primeiro.
pub fn printers() -> Vec<Printer> {
    imp::printers()
}

/// Trabalho de impressão aberto (uma página por [`PrintJob::page`]).
pub struct PrintJob {
    inner: imp::Job,
}

impl PrintJob {
    /// Abre o trabalho em `printer` com o papel `paper_mm` (largura, altura
    /// já na orientação da página). `output`: arquivo de saída (impressoras
    /// virtuais como "Microsoft Print to PDF" gravam nele sem perguntar).
    pub fn start(
        printer: &str,
        title: &str,
        paper_mm: (f32, f32),
        copies: u16,
        output: Option<&Path>,
    ) -> Result<PrintJob, String> {
        imp::Job::start(printer, title, paper_mm, copies, output).map(|inner| PrintJob { inner })
    }

    /// Pontos por polegada da impressora (para rasterizar na medida).
    pub fn dpi(&self) -> u32 {
        self.inner.dpi()
    }

    /// Uma página: pixels `0xAARRGGBB` (`w`×`h`) cobrindo o papel inteiro.
    pub fn page(&mut self, w: u32, h: u32, px: &[u32]) -> Result<(), String> {
        if px.len() < w as usize * h as usize {
            return Err("página menor que as dimensões".into());
        }
        self.inner.page(w, h, px)
    }

    /// Termina e manda para o spooler.
    pub fn finish(self) -> Result<(), String> {
        self.inner.finish()
    }

    /// Desiste do trabalho (nada sai na impressora).
    pub fn abort(self) {
        self.inner.abort()
    }
}

#[cfg(windows)]
mod imp {
    use super::Printer;
    use std::path::Path;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Graphics::Gdi::{
        CreateDCW, DeleteDC, GetDeviceCaps, StretchDIBits, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        DEVMODEW, DIB_RGB_COLORS, DMORIENT_LANDSCAPE, DMORIENT_PORTRAIT, DM_COPIES, DM_IN_BUFFER,
        DM_ORIENTATION, DM_OUT_BUFFER, DM_PAPERLENGTH, DM_PAPERWIDTH, HDC, LOGPIXELSX,
        PHYSICALHEIGHT, PHYSICALOFFSETX, PHYSICALOFFSETY, PHYSICALWIDTH, SRCCOPY,
    };
    use windows_sys::Win32::Graphics::Printing::{
        ClosePrinter, DocumentPropertiesW, EnumPrintersW, GetDefaultPrinterW, OpenPrinterW,
        PRINTER_ENUM_CONNECTIONS, PRINTER_ENUM_LOCAL, PRINTER_HANDLE, PRINTER_INFO_4W,
    };
    use windows_sys::Win32::Storage::Xps::{
        AbortDoc, EndDoc, EndPage, StartDocW, StartPage, DOCINFOW,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn from_wide(p: *const u16) -> String {
        if p.is_null() {
            return String::new();
        }
        let mut n = 0;
        // SAFETY: cadeia terminada em zero devolvida pelo spooler.
        unsafe {
            while *p.add(n) != 0 {
                n += 1;
            }
            String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
        }
    }

    fn default_printer() -> Option<String> {
        let mut n = 0u32;
        // SAFETY: primeira chamada só pede o tamanho.
        unsafe { GetDefaultPrinterW(null_mut(), &mut n) };
        if n == 0 || n > 4096 {
            return None;
        }
        let mut buf = vec![0u16; n as usize];
        // SAFETY: `buf` tem `n` posições.
        if unsafe { GetDefaultPrinterW(buf.as_mut_ptr(), &mut n) } == 0 {
            return None;
        }
        // SAFETY: preenchido e terminado em zero.
        Some(unsafe { from_wide(buf.as_ptr()) })
    }

    pub fn printers() -> Vec<Printer> {
        let flags = PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS;
        let (mut needed, mut count) = (0u32, 0u32);
        // SAFETY: primeira chamada só pede o tamanho.
        unsafe { EnumPrintersW(flags, null(), 4, null_mut(), 0, &mut needed, &mut count) };
        let mut out = Vec::new();
        if needed > 0 && needed < 1 << 24 {
            // Alinhado para as estruturas (u64).
            let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
            // SAFETY: `buf` tem `needed` bytes.
            let ok = unsafe {
                EnumPrintersW(
                    flags,
                    null(),
                    4,
                    buf.as_mut_ptr().cast(),
                    needed,
                    &mut needed,
                    &mut count,
                )
            };
            if ok != 0 {
                let infos = buf.as_ptr().cast::<PRINTER_INFO_4W>();
                for i in 0..count as usize {
                    // SAFETY: o spooler escreveu `count` estruturas no início.
                    let name = unsafe { from_wide((*infos.add(i)).pPrinterName) };
                    if !name.is_empty() {
                        out.push(Printer {
                            name,
                            default: false,
                        });
                    }
                }
            }
        }
        if let Some(d) = default_printer() {
            if let Some(p) = out.iter_mut().find(|p| p.name == d) {
                p.default = true;
            } else {
                out.push(Printer {
                    name: d,
                    default: true,
                });
            }
        }
        out.sort_by(|a, b| b.default.cmp(&a.default).then(a.name.cmp(&b.name)));
        out
    }

    /// `DEVMODE` da impressora com papel, orientação e cópias pedidos.
    fn devmode(printer: &[u16], paper_mm: (f32, f32), copies: u16) -> Option<Vec<u64>> {
        let mut h = PRINTER_HANDLE { Value: null_mut() };
        // SAFETY: nome terminado em zero; `h` recebe o handle.
        if unsafe { OpenPrinterW(printer.as_ptr(), &mut h, null()) } == 0 {
            return None;
        }
        // SAFETY: fmode 0 devolve o tamanho do DEVMODE completo.
        let size =
            unsafe { DocumentPropertiesW(null_mut(), h, printer.as_ptr(), null_mut(), null(), 0) };
        let mut buf = None;
        if size > 0 && (size as usize) < 1 << 20 {
            let mut b = vec![0u64; (size as usize).div_ceil(8)];
            let dm = b.as_mut_ptr().cast::<DEVMODEW>();
            // SAFETY: `b` tem `size` bytes; lê o DEVMODE atual.
            let got = unsafe {
                DocumentPropertiesW(null_mut(), h, printer.as_ptr(), dm, null(), DM_OUT_BUFFER)
            };
            if got >= 0 {
                let (w, l) = paper_mm;
                let landscape = w > l;
                // SAFETY: `dm` aponta para um DEVMODEW válido em `b`.
                unsafe {
                    let d = &mut *dm;
                    let a = &mut d.Anonymous1.Anonymous1;
                    a.dmOrientation = if landscape {
                        DMORIENT_LANDSCAPE as i16
                    } else {
                        DMORIENT_PORTRAIT as i16
                    };
                    // Tamanho do papel sempre em retrato, em décimos de mm.
                    a.dmPaperWidth = (w.min(l) * 10.0).round() as i16;
                    a.dmPaperLength = (w.max(l) * 10.0).round() as i16;
                    a.dmCopies = copies.max(1) as i16;
                    d.dmFields |= DM_ORIENTATION | DM_PAPERWIDTH | DM_PAPERLENGTH | DM_COPIES;
                    // A impressora valida e ajusta o que não aceita.
                    DocumentPropertiesW(
                        null_mut(),
                        h,
                        printer.as_ptr(),
                        dm,
                        dm,
                        DM_IN_BUFFER | DM_OUT_BUFFER,
                    );
                }
                buf = Some(b);
            }
        }
        // SAFETY: handle aberto acima.
        unsafe { ClosePrinter(h) };
        buf
    }

    pub struct Job {
        dc: HDC,
        open_page: bool,
    }

    // O DC é usado por uma thread só (a do trabalho), mas é criado nela ou
    // movido para ela antes do primeiro uso.
    unsafe impl Send for Job {}

    impl Job {
        pub fn start(
            printer: &str,
            title: &str,
            paper_mm: (f32, f32),
            copies: u16,
            output: Option<&Path>,
        ) -> Result<Job, String> {
            let name = wide(printer);
            let dm = devmode(&name, paper_mm, copies);
            let dm_ptr = dm
                .as_ref()
                .map_or(null(), |b| b.as_ptr().cast::<DEVMODEW>());
            // SAFETY: nome terminado em zero; DEVMODE válido ou nulo.
            let dc = unsafe { CreateDCW(null(), name.as_ptr(), null(), dm_ptr) };
            if dc.is_null() {
                return Err(format!("impressora indisponível: {printer}"));
            }
            let title = wide(if title.trim().is_empty() {
                "Rush"
            } else {
                title
            });
            let out = output.map(|p| wide(&p.display().to_string()));
            let info = DOCINFOW {
                cbSize: std::mem::size_of::<DOCINFOW>() as i32,
                lpszDocName: title.as_ptr(),
                lpszOutput: out.as_ref().map_or(null(), |o| o.as_ptr()),
                lpszDatatype: null(),
                fwType: 0,
            };
            // SAFETY: DC aberto; cadeias vivas até o fim da chamada.
            if unsafe { StartDocW(dc, &info) } <= 0 {
                // SAFETY: DC criado acima.
                unsafe { DeleteDC(dc) };
                return Err("a impressora recusou o trabalho".into());
            }
            Ok(Job {
                dc,
                open_page: false,
            })
        }

        pub fn dpi(&self) -> u32 {
            // SAFETY: DC válido.
            let x = unsafe { GetDeviceCaps(self.dc, LOGPIXELSX as i32) };
            x.clamp(72, 1200) as u32
        }

        pub fn page(&mut self, w: u32, h: u32, px: &[u32]) -> Result<(), String> {
            let dc = self.dc;
            // SAFETY: DC de impressora com documento aberto.
            if unsafe { StartPage(dc) } <= 0 {
                return Err("a impressora recusou a página".into());
            }
            self.open_page = true;
            // Papel inteiro em pixels do dispositivo; a área imprimível
            // começa em PHYSICALOFFSET.
            // SAFETY: consultas de capacidade num DC válido.
            let (pw, ph, ox, oy) = unsafe {
                (
                    GetDeviceCaps(dc, PHYSICALWIDTH as i32),
                    GetDeviceCaps(dc, PHYSICALHEIGHT as i32),
                    GetDeviceCaps(dc, PHYSICALOFFSETX as i32),
                    GetDeviceCaps(dc, PHYSICALOFFSETY as i32),
                )
            };
            // A imagem cobre o papel: encaixa mantendo a proporção.
            let k = (pw as f32 / w as f32).min(ph as f32 / h as f32);
            let (tw, th) = ((w as f32 * k) as i32, (h as f32 * k) as i32);
            let x = (pw - tw) / 2 - ox;
            let y = (ph - th) / 2 - oy;
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    // Negativo: linhas de cima para baixo.
                    biHeight: -(h as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..Default::default()
                },
                bmiColors: [Default::default()],
            };
            // SAFETY: `px` tem `w*h` pixels de 32 bits (BGRA em little-endian
            // = 0xAARRGGBB).
            let r = unsafe {
                StretchDIBits(
                    dc,
                    x,
                    y,
                    tw,
                    th,
                    0,
                    0,
                    w as i32,
                    h as i32,
                    px.as_ptr().cast(),
                    &bmi,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                )
            };
            // SAFETY: página aberta acima.
            let end = unsafe { EndPage(dc) };
            self.open_page = false;
            if r == 0 || end <= 0 {
                return Err("falha ao desenhar a página na impressora".into());
            }
            Ok(())
        }

        pub fn finish(mut self) -> Result<(), String> {
            // SAFETY: documento aberto.
            let r = unsafe { EndDoc(self.dc) };
            self.close();
            if r <= 0 {
                return Err("a impressora não terminou o trabalho".into());
            }
            Ok(())
        }

        pub fn abort(mut self) {
            // SAFETY: documento aberto.
            unsafe { AbortDoc(self.dc) };
            self.close();
        }

        fn close(&mut self) {
            if !self.dc.is_null() {
                // SAFETY: DC criado em `start`.
                unsafe { DeleteDC(self.dc) };
                self.dc = null_mut();
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            if !self.dc.is_null() {
                if self.open_page {
                    // SAFETY: página aberta.
                    unsafe { EndPage(self.dc) };
                }
                // SAFETY: trabalho largado sem `finish`: cancela.
                unsafe { AbortDoc(self.dc) };
                self.close();
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::Printer;
    use std::path::Path;

    pub fn printers() -> Vec<Printer> {
        Vec::new()
    }

    pub struct Job;

    impl Job {
        pub fn start(
            _printer: &str,
            _title: &str,
            _paper_mm: (f32, f32),
            _copies: u16,
            _output: Option<&Path>,
        ) -> Result<Job, String> {
            Err("impressão indisponível neste sistema".into())
        }
        pub fn dpi(&self) -> u32 {
            300
        }
        pub fn page(&mut self, _w: u32, _h: u32, _px: &[u32]) -> Result<(), String> {
            Err("impressão indisponível".into())
        }
        pub fn finish(self) -> Result<(), String> {
            Err("impressão indisponível".into())
        }
        pub fn abort(self) {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// "Microsoft Print to PDF", se instalada, grava num arquivo sem papel:
    /// o trabalho inteiro (duas páginas) sai como PDF.
    #[test]
    #[cfg(windows)]
    fn prints_to_microsoft_pdf_printer() {
        let list = printers();
        let Some(p) = list.iter().find(|p| p.name == "Microsoft Print to PDF") else {
            eprintln!("sem a impressora Microsoft Print to PDF: teste pulado");
            return;
        };
        let out = std::env::temp_dir().join(format!("rush-print-{}.pdf", std::process::id()));
        let _ = std::fs::remove_file(&out);
        let mut job = PrintJob::start(&p.name, "Teste do Rush", (210.0, 297.0), 1, Some(&out))
            .expect("trabalho aberto");
        assert!(job.dpi() >= 72);
        let (w, h) = (210 * 2, 297 * 2);
        let mut px = vec![0xffff_ffffu32; (w * h) as usize];
        for y in 100..200 {
            for x in 100..300 {
                px[y * w as usize + x] = 0xff00_80ff;
            }
        }
        job.page(w, h, &px).unwrap();
        job.page(w, h, &px).unwrap();
        job.finish().unwrap();
        // O spooler grava em segundo plano.
        let mut ok = false;
        for _ in 0..100 {
            if std::fs::read(&out).is_ok_and(|b| b.len() > 1000 && b.starts_with(b"%PDF")) {
                ok = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let _ = std::fs::remove_file(&out);
        assert!(ok, "o PDF da impressora não apareceu");
    }
}
