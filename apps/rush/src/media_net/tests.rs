use super::*;
use rush_engine::Resource;

/// Servidor de mentira: um arquivo, com ou sem faixas, na velocidade pedida.
pub struct Fake {
    pub body: Vec<u8>,
    pub ranged: bool,
    /// Bytes por segundo (0: sem limite).
    pub rate: usize,
    /// Tamanho no cabeçalho.
    pub sized: bool,
    /// Corta cada resposta depois de tantos bytes.
    pub cut: usize,
    pub kind: &'static str,
    /// Muda a resposta de cada pedido (número dele).
    pub twist: fn(usize, &mut Response),
    /// Pedidos recebidos (o `Range` de cada um).
    pub asked: Mutex<Vec<String>>,
    /// Bytes entregues.
    pub sent: AtomicUsize,
}

impl Fake {
    pub fn new(body: Vec<u8>, ranged: bool) -> Fake {
        Fake {
            body,
            ranged,
            rate: 0,
            sized: true,
            cut: usize::MAX,
            kind: "video/mp4",
            twist: |_, _| {},
            asked: Mutex::default(),
            sent: AtomicUsize::new(0),
        }
    }

    pub fn log(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

impl ResourceLoader for Fake {
    fn fetch(&self, _: &str) -> Result<Resource, String> {
        Err("só em partes".into())
    }

    fn resolve(&self, _: &str, href: &str) -> Option<String> {
        Some(href.into())
    }

    fn request_streaming(&self, req: &Request, sink: &mut dyn BodySink) -> Result<(), String> {
        let range = req.header("range").unwrap_or_default().to_string();
        let n = {
            let mut l = self.asked.lock().unwrap();
            l.push(range.clone());
            l.len() - 1
        };
        let from = range
            .strip_prefix("bytes=")
            .and_then(|r| r.trim_end_matches('-').parse::<usize>().ok())
            .filter(|_| self.ranged);
        let total = self.body.len();
        let mut r = Response {
            url: req.url.clone(),
            status: 200,
            headers: vec![("content-type".into(), self.kind.into())],
            ..Response::default()
        };
        if let Some(f) = from {
            r.status = 206;
            r.headers.push((
                "content-range".into(),
                format!("bytes {f}-{}/{total}", total - 1),
            ));
        } else if self.sized {
            r.headers.push(("content-length".into(), total.to_string()));
        }
        (self.twist)(n, &mut r);
        if !sink.head(&r) {
            return Ok(());
        }
        // Uns 50 pedaços por segundo.
        let step = match self.rate {
            0 => 16 << 10,
            r => (r / 50).clamp(64, 16 << 10),
        };
        let mut left = self.cut;
        for c in self.body[from.unwrap_or(0)..].chunks(step) {
            if left == 0 {
                return Err("a conexão caiu".into());
            }
            let c = &c[..c.len().min(left)];
            left -= c.len();
            if self.rate > 0 {
                let secs = c.len() as f64 / self.rate as f64;
                std::thread::sleep(Duration::from_secs_f64(secs));
            }
            self.sent.fetch_add(c.len(), Ordering::Relaxed);
            if !sink.data(c) {
                return Ok(());
            }
        }
        Ok(())
    }
}

/// `n` bytes que dizem onde estão.
fn numbered(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i / 7 + i / 65537) as u8).collect()
}

fn until(what: &str, mut ok: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !ok() {
        assert!(Instant::now() < end, "não chegou a: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

const MB: usize = 1 << 20;

fn start(f: Fake) -> (Arc<Fake>, NetFile) {
    let f = Arc::new(f);
    let n = NetFile::open("https://a.test/v.mp4", f.clone());
    (f, n)
}

#[test]
fn a_ranged_file_comes_by_the_window_and_jumps() {
    let (f, n) = start(Fake::new(numbered(20 * MB), true));
    n.want(0, 0, 1000, 2 * MB as u64);
    until("o começo", || n.read(0, 1000).is_some());
    until("parar com a janela cheia", || !n.status().loading);
    let got = f.sent.load(Ordering::Relaxed);
    assert!((2 * MB..5 * MB).contains(&got), "{got}");
    // Longe: outro pedido, sem passar pelo meio.
    let far = 15 * MB;
    n.want(0, far as u64, 5000, 5000);
    until("o ponto novo", || n.read(far as u64, 5000).is_some());
    assert_eq!(n.read(far as u64, 5000).unwrap(), f.body[far..far + 5000]);
    assert_eq!(f.log(), ["bytes=0-".to_string(), format!("bytes={far}-")]);
    assert_eq!(n.stored().len(), 2);
    assert_eq!(n.status().total, Some(20 * MB as u64));
    // Perto: a mesma conexão ou o que já chegou.
    assert!(n.read(5 * MB as u64, 10).is_none());
}

#[test]
fn without_ranges_it_goes_in_order_and_starts_over_when_needed() {
    let mut fake = Fake::new(numbered(3 * MB), false);
    fake.rate = 60 * MB;
    let (f, n) = start(fake);
    let end = 3 * MB as u64 - 100;
    n.want(0, end, 100, 100);
    until("o fim", || n.read(end, 100).is_some());
    assert_eq!(f.log(), [format!("bytes={end}-")]);
    until("tudo", || n.status().complete);
    n.want(0, 0, 100, 100);
    assert_eq!(n.read(0, 9).unwrap(), f.body[..9]);
    assert_eq!(f.log().len(), 1);
    // Parado com o bastante, a conexão espera sem baixar o resto.
    let (f, n) = start(Fake::new(numbered(20 * MB), false));
    n.want(0, 0, 1000, MB as u64);
    until("a espera", || {
        n.read(0, 1000).is_some() && !n.status().loading
    });
    let got = f.sent.load(Ordering::Relaxed);
    assert!(got < 2 * MB, "{got}");
    n.want(0, 2 * MB as u64, 1000, MB as u64);
    until("seguir", || n.read(2 * MB as u64, 1000).is_some());
    assert_eq!(f.log().len(), 1);
}

/// Uma conexão em espera é uma vaga a menos para os outros vídeos da página.
#[test]
fn without_ranges_a_small_or_finished_file_lets_go_of_the_connection() {
    for size in [100_000, 3 * MB] {
        let (_f, n) = start(Fake::new(numbered(size), false));
        n.want(0, 0, 1000, 50_000);
        until("soltar a conexão", || {
            n.inner.lanes.load(Ordering::Relaxed) == 0 && n.status().complete
        });
    }
}

#[test]
fn memory_has_a_ceiling_and_what_was_dropped_comes_back() {
    let (f, n) = start(Fake::new(numbered(100 * MB), true));
    for at in (0..96).step_by(2) {
        n.want(0, (at * MB) as u64, MB as u64, 4 * MB as u64);
        until("cada trecho", || {
            n.read((at * MB) as u64, MB).is_some_and(|b| {
                assert_eq!(b, f.body[at * MB..(at + 1) * MB]);
                true
            })
        });
        let kept: u64 = n.stored().iter().map(|r| r.1 - r.0).sum();
        assert!(kept <= CAP_RANGED + 6 * BLOCK, "{kept}");
    }
    assert!(n.read(0, 1000).is_none(), "o começo devia ter saído");
    n.want(0, 0, 1000, 1000);
    until("o começo de volta", || n.read(0, 1000).is_some());
}

#[test]
fn a_broken_connection_resumes_where_it_stopped() {
    let mut fake = Fake::new(numbered(2 * MB), true);
    fake.cut = 900 << 10;
    let (f, n) = start(fake);
    n.want(0, 0, 2 * MB as u64, 2 * MB as u64);
    until("tudo", || n.status().complete);
    assert_eq!(n.read(0, 2 * MB).unwrap(), f.body);
    assert_eq!(f.log()[1], format!("bytes={}-", 900 << 10));
}

#[test]
fn a_file_that_changes_or_moves_to_another_origin_is_refused() {
    let twists: [fn(usize, &mut Response); 4] = [
        |i, r| {
            if i > 0 {
                r.url = "https://outra.test/v.mp4".into();
            }
        },
        |i, r| r.headers.push(("etag".into(), format!("\"{i}\""))),
        |i, r| {
            if i > 0 {
                r.headers.retain(|h| h.0 != "content-range");
                r.headers
                    .push(("content-range".into(), "bytes 10485760-99/99999999".into()));
            }
        },
        |i, r| {
            if i > 0 {
                r.status = 403;
            }
        },
    ];
    for (i, t) in twists.into_iter().enumerate() {
        let mut fake = Fake::new(numbered(20 * MB), true);
        fake.twist = t;
        let (_, n) = start(fake);
        n.want(0, 0, 1000, 1000);
        until("o começo", || n.read(0, 1000).is_some());
        n.want(0, 10 * MB as u64, 1000, 1000);
        until("o erro", || n.status().error == Some(Fail::Network));
        assert!(n.read(10 * MB as u64, 10).is_none(), "{i}");
    }
}

#[test]
fn an_address_that_does_not_open_fails_at_once() {
    for (status, ranged) in [(404, true), (500, false)] {
        let mut fake = Fake::new(numbered(100), ranged);
        fake.twist = match status {
            404 => |_, r| r.status = 404,
            _ => |_, r| r.status = 500,
        };
        let (f, n) = start(fake);
        n.want(0, 0, 10, 10);
        until("o erro", || n.status().error == Some(Fail::Source));
        assert_eq!(f.log().len(), 1);
    }
    // 416 no primeiro pedido: o servidor não sabe de faixas.
    let mut fake = Fake::new(numbered(100), false);
    fake.twist = |i, r| {
        if i == 0 {
            r.status = 416;
        }
    };
    let (f, n) = start(fake);
    n.want(0, 0, 10, 10);
    until("sem faixa", || {
        n.status();
        n.read(0, 10).is_some()
    });
    assert_eq!(f.log(), ["bytes=0-", ""]);
}

#[test]
fn leaving_cancels_the_download_and_frees_the_reader() {
    let mut fake = Fake::new(numbered(20 * MB), true);
    fake.rate = 20 * MB;
    let (f, n) = start(fake);
    let stop = Arc::new(AtomicBool::new(false));
    let mut r = n.reader(u64::MAX, &stop);
    let t = std::thread::spawn(move || {
        let mut all = 0;
        let mut b = [0; 65536];
        while let Ok(k) = r.read(&mut b) {
            assert!(k > 0);
            all += k;
        }
        all
    });
    std::thread::sleep(Duration::from_millis(200));
    drop(n);
    assert!(t.join().unwrap() < 20 * MB);
    let got = f.sent.load(Ordering::Relaxed);
    std::thread::sleep(Duration::from_millis(200));
    assert!(f.sent.load(Ordering::Relaxed) <= got + (32 << 10));
}

#[test]
fn a_body_without_size_ends_where_it_ends() {
    let mut fake = Fake::new(numbered(300_000), false);
    fake.sized = false;
    let (f, n) = start(fake);
    let mut out = Vec::new();
    let stop = Arc::default();
    n.reader(u64::MAX, &stop).read_to_end(&mut out).unwrap();
    assert_eq!(out, f.body);
    assert_eq!(n.status().total, Some(300_000));
}
