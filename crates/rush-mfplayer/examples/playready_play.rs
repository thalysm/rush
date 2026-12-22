//! Teste de reprodução PlayReady com o conteúdo público de teste da
//! Microsoft (Tears of Steel, DASH com `cenc`), pelo mesmo caminho que o
//! EME/MSE do Rush usa: segmentos inteiros para o MSE do sistema, licença
//! pedida ao servidor de teste do PlayReady, imagem na sobreposição do
//! DirectComposition.
//!
//! ```text
//! cargo run -p rush-mfplayer --example playready_play -- [--window] [--sl2000] [--clear] [--secs N] [--start S] [--mpd URL] [--license URL]
//! ```
//!
//! `--clear` toca um DASH sem DRM pelo mesmo player e sobreposição (para
//! ver a imagem numa captura de tela: a do conteúdo protegido sai preta,
//! porque o sistema a tira das capturas).
//!
//! Os segmentos baixados são dados não confiáveis: ficam só na memória e só
//! são entregues ao MSE do sistema. Nada é executado.

#[cfg(not(windows))]
fn main() {
    println!("PlayReady só existe no Windows.");
}

#[cfg(windows)]
fn main() {
    win::main();
}

#[cfg(windows)]
mod win {
    use std::sync::mpsc::{channel, Receiver, Sender};
    use std::time::{Duration, Instant};

    use rush_engine::fetch::Request;
    use rush_engine::ResourceLoader;
    use rush_mfplayer::*;
    use winit::application::ApplicationHandler;
    use winit::event::WindowEvent;
    use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use winit::window::{Window, WindowId};

    const DEFAULT_MPD: &str =
        "https://test.playready.microsoft.com/media/profficialsite/tearsofsteel_4k.ism/manifest.mpd";
    const DEFAULT_LICENSE: &str =
        "https://test.playready.microsoft.com/service/rightsmanager.asmx?cfg=(persist:false,sl:150)";
    /// Quanto manter à frente do tempo atual.
    const AHEAD_SECS: f64 = 16.0;

    struct Args {
        window: bool,
        sl2000: bool,
        clear: bool,
        secs: f64,
        mpd: String,
        license: String,
        start: f64,
    }

    fn args() -> Args {
        let mut a = Args {
            window: false,
            sl2000: false,
            clear: false,
            secs: 20.0,
            mpd: DEFAULT_MPD.into(),
            license: DEFAULT_LICENSE.into(),
            start: 60.0,
        };
        let v: Vec<String> = std::env::args().skip(1).collect();
        let mut i = 0;
        while i < v.len() {
            match v[i].as_str() {
                "--window" => a.window = true,
                "--sl2000" => a.sl2000 = true,
                "--clear" => {
                    a.clear = true;
                    a.mpd = "https://dash.akamaized.net/akamai/bbb_30fps/bbb_30fps.mpd".into();
                }
                "--secs" => {
                    i += 1;
                    a.secs = v[i].parse().unwrap_or(a.secs);
                }
                "--start" => {
                    i += 1;
                    a.start = v[i].parse().unwrap_or(a.start);
                }
                "--mpd" => {
                    i += 1;
                    a.mpd = v[i].clone();
                }
                "--license" => {
                    i += 1;
                    a.license = v[i].clone();
                }
                _ => {}
            }
            i += 1;
        }
        a
    }

    // ------------------------------------------------------------ MPD mínimo

    #[derive(Debug, Clone)]
    struct Track {
        mime: String,
        codecs: String,
        bandwidth: u64,
        rep_id: String,
        init: String,
        /// (início, duração) em segundos e a URL de cada segmento.
        segments: Vec<(f64, f64, String)>,
    }

    fn attr(tag: &str, name: &str) -> Option<String> {
        let pat = format!(" {name}=\"");
        let i = tag.find(&pat)? + pat.len();
        let j = tag[i..].find('"')? + i;
        Some(tag[i..j].to_string())
    }

    fn tags<'a>(xml: &'a str, name: &str) -> Vec<(usize, &'a str)> {
        let open = format!("<{name}");
        let mut out = Vec::new();
        let mut at = 0;
        while let Some(i) = xml[at..].find(&open) {
            let s = at + i;
            let next = xml.as_bytes().get(s + open.len()).copied().unwrap_or(b' ');
            if next == b' ' || next == b'>' || next == b'/' {
                if let Some(e) = xml[s..].find('>') {
                    out.push((s, &xml[s..s + e + 1]));
                }
            }
            at = s + open.len();
        }
        out
    }

    fn fill(t: &str, rep: &str, bw: u64, number: u64, time: u64) -> String {
        t.replace("$RepresentationID$", rep)
            .replace("$Bandwidth$", &bw.to_string())
            .replace("$Number$", &number.to_string())
            .replace("$Time$", &time.to_string())
    }

    /// A trilha de menor banda de cada tipo (`video`, `audio`).
    fn parse_mpd(xml: &str, base: &str) -> Vec<(bool, Track)> {
        let mut out = Vec::new();
        let sets = tags(xml, "AdaptationSet");
        for (k, &(pos, set_tag)) in sets.iter().enumerate() {
            let end = sets.get(k + 1).map(|s| s.0).unwrap_or(xml.len());
            let body = &xml[pos..end];
            let content = attr(set_tag, "contentType")
                .or_else(|| attr(set_tag, "mimeType"))
                .unwrap_or_default();
            let video = content.starts_with("video");
            if !video && !content.starts_with("audio") {
                continue;
            }
            let Some((_, tpl)) = tags(body, "SegmentTemplate").into_iter().next() else {
                continue;
            };
            let timescale: f64 = attr(tpl, "timescale")
                .and_then(|v| v.parse().ok())
                .unwrap_or(1.0);
            let media = attr(tpl, "media").unwrap_or_default();
            let init = attr(tpl, "initialization").unwrap_or_default();
            let start_number: u64 = attr(tpl, "startNumber")
                .and_then(|v| v.parse().ok())
                .unwrap_or(1);
            let Some(rep) = tags(body, "Representation")
                .into_iter()
                .map(|(_, r)| r)
                .min_by_key(|r| {
                    attr(r, "bandwidth")
                        .and_then(|b| b.parse::<u64>().ok())
                        .unwrap_or(u64::MAX)
                })
            else {
                continue;
            };
            let bw: u64 = attr(rep, "bandwidth")
                .and_then(|b| b.parse().ok())
                .unwrap_or(0);
            let rep_id = attr(rep, "id").unwrap_or_default();
            let mime = attr(rep, "mimeType")
                .or_else(|| attr(set_tag, "mimeType"))
                .unwrap_or_else(|| {
                    if video {
                        "video/mp4".into()
                    } else {
                        "audio/mp4".into()
                    }
                });
            let codecs = attr(rep, "codecs")
                .or_else(|| attr(set_tag, "codecs"))
                .unwrap_or_default();
            let mut segments = Vec::new();
            let timeline = tags(body, "S");
            if !timeline.is_empty() {
                let mut t: u64 = 0;
                let mut n = start_number;
                for (_, s) in timeline {
                    if let Some(st) = attr(s, "t").and_then(|v| v.parse().ok()) {
                        t = st;
                    }
                    let d: u64 = attr(s, "d").and_then(|v| v.parse().ok()).unwrap_or(0);
                    let r: i64 = attr(s, "r").and_then(|v| v.parse().ok()).unwrap_or(0);
                    for _ in 0..=r.max(0) {
                        let url = resolve(base, &fill(&media, &rep_id, bw, n, t));
                        segments.push((t as f64 / timescale, d as f64 / timescale, url));
                        t += d;
                        n += 1;
                    }
                }
            } else if let Some(d) = attr(tpl, "duration").and_then(|v| v.parse::<u64>().ok()) {
                let total = attr(
                    xml.split('>').next().unwrap_or(""),
                    "mediaPresentationDuration",
                )
                .and_then(|p| iso_duration(&p))
                .unwrap_or(600.0);
                let seg = d as f64 / timescale;
                let count = (total / seg).ceil() as u64;
                for i in 0..count {
                    let url = resolve(base, &fill(&media, &rep_id, bw, start_number + i, i * d));
                    segments.push((i as f64 * seg, seg, url));
                }
            }
            let track = Track {
                mime,
                codecs,
                bandwidth: bw,
                rep_id: rep_id.clone(),
                init: resolve(base, &fill(&init, &rep_id, bw, 0, 0)),
                segments,
            };
            if !out.iter().any(|(v, _): &(bool, Track)| *v == video) {
                out.push((video, track));
            }
        }
        out
    }

    fn iso_duration(p: &str) -> Option<f64> {
        let p = p.strip_prefix("PT")?;
        let mut total = 0.0;
        let mut num = String::new();
        for c in p.chars() {
            match c {
                'H' => total += num.parse::<f64>().ok()? * 3600.0,
                'M' => total += num.parse::<f64>().ok()? * 60.0,
                'S' => total += num.parse::<f64>().ok()?,
                _ => {
                    num.push(c);
                    continue;
                }
            }
            num.clear();
        }
        Some(total)
    }

    fn resolve(base: &str, href: &str) -> String {
        rush_net::resolve_url(base, href).unwrap_or_else(|| href.to_string())
    }

    // --------------------------------------------------------------- rede

    fn get(net: &rush_net::NetLoader, url: &str) -> Result<Vec<u8>, String> {
        let r = net.request(&Request::get(url))?;
        if !(200..300).contains(&r.status) {
            return Err(format!("HTTP {} em {url}", r.status));
        }
        Ok(r.body)
    }

    fn license(net: &rush_net::NetLoader, url: &str, message: &[u8]) -> Result<Vec<u8>, String> {
        let (challenge, headers) = playready_challenge(message);
        let mut req = Request::new("POST", url).with_body(challenge);
        if headers.is_empty() {
            req = req.with_header("Content-Type", "text/xml; charset=utf-8");
        }
        for (k, v) in headers {
            req = req.with_header(&k, &v);
        }
        let r = net.request(&req)?;
        if !(200..300).contains(&r.status) {
            return Err(format!(
                "servidor de licenças: HTTP {}: {}",
                r.status,
                String::from_utf8_lossy(&r.body[..r.body.len().min(400)])
            ));
        }
        Ok(r.body)
    }

    // ----------------------------------------------------------- o teste

    enum Ev {
        Player(PlayerEvent),
        Cdm(CdmEvent),
        Segment(BufferId, usize, Result<Vec<u8>, String>),
        License(SessionId, Result<Vec<u8>, String>),
    }

    /// Índice do segmento de inicialização nas filas.
    const INIT: usize = usize::MAX;

    struct Feed {
        id: BufferId,
        track: Track,
        /// Próximo segmento a pedir.
        next: usize,
        /// Próximo a anexar (`INIT` primeiro).
        next_append: usize,
        first: usize,
        inflight: bool,
        ready: std::collections::BTreeMap<usize, Vec<u8>>,
        busy: bool,
    }

    struct Test {
        a: Args,
        net: rush_net::NetLoader,
        tx: Sender<Ev>,
        rx: Receiver<Ev>,
        player: Option<ProtectedPlayer>,
        cdm: Option<Cdm>,
        feeds: Vec<Feed>,
        tracks: Vec<(bool, Track)>,
        started: Option<Instant>,
        t0: Instant,
        promise: u32,
        played: bool,
        sessions: Vec<SessionId>,
        robustness: Option<Robustness>,
        /// O que aconteceu, para o resumo.
        got_license: bool,
        usable: bool,
        max_time: f64,
        start_time: Option<f64>,
        surface: Option<SurfaceHandle>,
        window: Option<Window>,
        host: Option<OverlayHost>,
        done: bool,
        failed: Option<String>,
    }

    pub fn main() {
        let a = args();
        let (tx, rx) = channel();
        let mut t = Test {
            a,
            net: rush_net::NetLoader::new(),
            tx,
            rx,
            player: None,
            cdm: None,
            feeds: Vec::new(),
            tracks: Vec::new(),
            started: None,
            t0: Instant::now(),
            promise: 1,
            played: false,
            sessions: Vec::new(),
            robustness: None,
            got_license: false,
            usable: false,
            max_time: 0.0,
            start_time: None,
            surface: None,
            window: None,
            host: None,
            done: false,
            failed: None,
        };
        if t.a.window {
            let el = EventLoop::new().expect("laço de eventos");
            el.set_control_flow(ControlFlow::WaitUntil(
                Instant::now() + Duration::from_millis(16),
            ));
            let _ = el.run_app(&mut t);
        } else {
            if let Err(e) = t.setup(None) {
                println!("FALHOU: {e}");
                std::process::exit(1);
            }
            while !t.done {
                t.pump(Duration::from_millis(50));
            }
        }
        t.summary();
    }

    impl Test {
        fn log(&self, s: &str) {
            println!("[{:6.2}s] {s}", self.t0.elapsed().as_secs_f64());
        }

        fn setup(&mut self, hwnd: Option<isize>) -> Result<(), String> {
            self.log(&format!("MPD: {}", self.a.mpd));
            let mpd = get(&self.net, &self.a.mpd)?;
            let xml = String::from_utf8_lossy(&mpd).into_owned();
            self.tracks = parse_mpd(&xml, &self.a.mpd);
            for (v, t) in &self.tracks {
                self.log(&format!(
                    "{}: {} codecs={} banda={} ({}), {} segmentos",
                    if *v { "vídeo" } else { "áudio" },
                    t.mime,
                    t.codecs,
                    t.bandwidth,
                    t.rep_id,
                    t.segments.len()
                ));
            }
            if self.tracks.is_empty() {
                return Err("MPD sem trilhas".into());
            }
            if self.a.clear {
                return self.create_player(hwnd);
            }
            // Robustez: SL3000 se der, senão SL2000 (como um site pediria).
            let video_type = self
                .tracks
                .iter()
                .find(|(v, _)| *v)
                .map(|(_, t)| format!("{};codecs=\"{}\"", t.mime, t.codecs))
                .unwrap_or_default();
            let audio_type = self
                .tracks
                .iter()
                .find(|(v, _)| !*v)
                .map(|(_, t)| format!("{};codecs=\"{}\"", t.mime, t.codecs));
            let mut tries = Vec::new();
            if !self.a.sl2000 {
                tries.push((PLAYREADY_HARDWARE, "3000"));
            }
            tries.push((PLAYREADY, "2000"));
            let mut access = None;
            for (ks, rb) in tries {
                let config = CdmConfig {
                    video: vec![MediaCapability::new(&video_type, rb)],
                    audio: audio_type
                        .iter()
                        .map(|t| MediaCapability::new(t, if rb == "3000" { "" } else { rb }))
                        .collect(),
                    ..CdmConfig::default()
                };
                match request_access(ks, &[config]) {
                    Ok(a) => {
                        self.log(&format!(
                            "requestMediaKeySystemAccess({ks}, robustez {rb}): ok → {:?}",
                            a.robustness
                        ));
                        access = Some(a);
                        break;
                    }
                    Err(e) => self.log(&format!("requestMediaKeySystemAccess({ks}, {rb}): {e}")),
                }
            }
            let access = access.ok_or("nenhum PlayReady disponível")?;
            self.robustness = Some(access.robustness);
            let store = std::env::temp_dir().join("rush-playready-test");
            let tx = self.tx.clone();
            let cdm = Cdm::new(&access, &store, move |e| {
                let _ = tx.send(Ev::Cdm(e));
            })
            .map_err(|e| e.to_string())?;
            self.log(&format!("MediaKeys criadas ({:?})", cdm.robustness()));
            self.cdm = Some(cdm);
            self.create_player(hwnd)
        }

        fn create_player(&mut self, hwnd: Option<isize>) -> Result<(), String> {
            let tx = self.tx.clone();
            let player = ProtectedPlayer::new(
                PlayerConfig {
                    hwnd,
                    volume: Some(0.0),
                    muted: true,
                },
                move |e| {
                    let _ = tx.send(Ev::Player(e));
                },
            )?;
            if let Some(cdm) = self.cdm.as_ref() {
                player.set_media_keys(Some(cdm));
                self.log("player criado, setMediaKeys feito; esperando sourceopen");
            } else {
                self.log("player criado (sem DRM); esperando sourceopen");
            }
            self.player = Some(player);
            Ok(())
        }

        fn pump(&mut self, wait: Duration) {
            let first = self.rx.recv_timeout(wait).ok();
            let mut evs: Vec<Ev> = first.into_iter().collect();
            while let Ok(e) = self.rx.try_recv() {
                evs.push(e);
            }
            for e in evs {
                self.on(e);
            }
            self.feed();
            self.check();
        }

        fn on(&mut self, e: Ev) {
            match e {
                Ev::Player(PlayerEvent::SourceOpen) => {
                    self.log("sourceopen");
                    let player = self.player.as_ref().unwrap().control();
                    let tracks = self.tracks.clone();
                    for (video, t) in tracks {
                        let ty = format!("{};codecs=\"{}\"", t.mime, t.codecs);
                        match player.add_source_buffer(&ty) {
                            Ok(id) => {
                                self.log(&format!("addSourceBuffer({ty}) = {id:?}"));
                                let first = t
                                    .segments
                                    .iter()
                                    .position(|s| s.0 + s.1 > self.a.start)
                                    .unwrap_or(0);
                                let _ = video;
                                self.feeds.push(Feed {
                                    id,
                                    track: t,
                                    next: first,
                                    next_append: INIT,
                                    first,
                                    inflight: false,
                                    ready: Default::default(),
                                    busy: false,
                                });
                                self.fetch_init(id);
                            }
                            Err(e) => self.fail(format!("addSourceBuffer({ty}): {e}")),
                        }
                    }
                    let d = self.tracks[0]
                        .1
                        .segments
                        .last()
                        .map(|s| s.0 + s.1)
                        .unwrap_or(0.0);
                    player.set_duration(d);
                    if self.a.start > 0.0 {
                        player.seek(self.a.start);
                    }
                }
                Ev::Player(PlayerEvent::UpdateEnd(id)) => {
                    if let Some(f) = self.feeds.iter_mut().find(|f| f.id == id) {
                        f.busy = false;
                    }
                }
                Ev::Player(PlayerEvent::BufferError(id, h)) => {
                    self.log(&format!("erro ao anexar em {id:?}: 0x{h:08X}"));
                }
                Ev::Player(PlayerEvent::Encrypted {
                    init_data_type,
                    init_data,
                }) => {
                    self.log(&format!(
                        "encrypted: {init_data_type}, {} bytes de initData",
                        init_data.len()
                    ));
                    if let (true, Some(cdm)) = (self.sessions.is_empty(), self.cdm.as_ref()) {
                        let s = cdm.create_session(SessionType::Temporary);
                        self.sessions.push(s);
                        let p = self.promise;
                        self.promise += 1;
                        cdm.generate_request(s, &init_data_type, init_data, p);
                    }
                }
                Ev::Player(PlayerEvent::WaitingForKey) => self.log("waitingforkey"),
                Ev::Player(PlayerEvent::Error { code, hresult }) => {
                    self.fail(format!(
                        "erro do elemento: MediaError {code}, 0x{hresult:08X}"
                    ));
                }
                Ev::Player(PlayerEvent::VideoSize { width, height }) => {
                    self.log(&format!("tamanho do vídeo: {width}x{height}"));
                }
                Ev::Player(PlayerEvent::Surface(s)) => {
                    self.log(&format!("superfície do swap chain: handle {:#x}", s.raw()));
                    self.surface = Some(s.clone());
                    if let Some(host) = self.host.as_mut() {
                        if let Err(e) = host.set_surface(1, &s) {
                            self.log(&format!("set_surface: {e}"));
                        }
                    }
                    self.place();
                }
                Ev::Player(PlayerEvent::Media(n)) => {
                    if !matches!(n, "timeupdate" | "progress") {
                        let st = self.player.as_ref().map(|p| p.state()).unwrap_or_default();
                        self.log(&format!(
                            "{n} (t={:.2}, readyState={}, protegido={})",
                            st.current_time, st.ready_state, st.protected
                        ));
                    }
                    if n == "canplay" && !self.played {
                        self.played = true;
                        self.player.as_ref().unwrap().play();
                        self.log("play()");
                    }
                    if n == "playing" && self.started.is_none() {
                        self.started = Some(Instant::now());
                    }
                }
                Ev::Player(_) => {}
                Ev::Cdm(CdmEvent::Message {
                    session,
                    kind,
                    message,
                    destination_url,
                }) => {
                    self.log(&format!(
                        "message ({}) {} bytes, destino {:?}",
                        kind.as_str(),
                        message.len(),
                        destination_url
                    ));
                    let net = self.net.clone();
                    let url = self.a.license.clone();
                    let tx = self.tx.clone();
                    std::thread::spawn(move || {
                        let _ = tx.send(Ev::License(session, license(&net, &url, &message)));
                    });
                }
                Ev::Cdm(CdmEvent::Resolved {
                    promise,
                    session_id,
                    ..
                }) => {
                    self.log(&format!(
                        "promessa {promise} cumprida (sessionId {session_id:?})"
                    ));
                }
                Ev::Cdm(CdmEvent::Rejected { promise, error }) => {
                    self.fail(format!("promessa {promise} rejeitada: {error}"));
                }
                Ev::Cdm(CdmEvent::KeyStatuses {
                    statuses,
                    expiration,
                    ..
                }) => {
                    for s in &statuses {
                        let kid: String = s.key_id.iter().map(|b| format!("{b:02x}")).collect();
                        self.log(&format!("keystatus {kid}: {}", s.status.as_str()));
                        if s.status == KeyStatus::Usable {
                            self.usable = true;
                        }
                    }
                    self.log(&format!("expiração: {expiration:?}"));
                }
                Ev::Cdm(other) => self.log(&format!("cdm: {other:?}")),
                Ev::License(session, r) => match r {
                    Ok(body) => {
                        self.got_license = true;
                        self.log(&format!("licença obtida: {} bytes; update()", body.len()));
                        let p = self.promise;
                        self.promise += 1;
                        self.cdm.as_ref().unwrap().update(session, body, p);
                    }
                    Err(e) => self.fail(format!("licença: {e}")),
                },
                Ev::Segment(id, idx, r) => {
                    let Some(f) = self.feeds.iter_mut().find(|f| f.id == id) else {
                        return;
                    };
                    f.inflight = false;
                    match r {
                        Ok(b) => {
                            f.ready.insert(idx, b);
                        }
                        Err(e) => {
                            let msg = format!("segmento {idx}: {e}");
                            self.fail(msg);
                        }
                    }
                }
            }
        }

        fn fetch_init(&mut self, id: BufferId) {
            let f = self.feeds.iter_mut().find(|f| f.id == id).unwrap();
            f.inflight = true;
            let url = f.track.init.clone();
            let net = self.net.clone();
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(Ev::Segment(id, INIT, get(&net, &url)));
            });
        }

        /// Baixa e anexa em ordem, mantendo [`AHEAD_SECS`] à frente.
        fn feed(&mut self) {
            let Some(player) = self.player.as_ref().map(|p| p.control()) else {
                return;
            };
            let now = player.state().current_time.max(self.a.start);
            for f in &mut self.feeds {
                // Anexa em ordem: o de inicialização, depois os de mídia.
                if !f.busy {
                    if let Some(b) = f.ready.remove(&f.next_append) {
                        f.busy = true;
                        player.append(f.id, b);
                        f.next_append = if f.next_append == INIT {
                            f.first
                        } else {
                            f.next_append + 1
                        };
                    }
                }
                if f.inflight {
                    continue;
                }
                let Some(seg) = f.track.segments.get(f.next) else {
                    continue;
                };
                if seg.0 > now + AHEAD_SECS || f.ready.len() > 2 {
                    continue;
                }
                f.inflight = true;
                let idx = f.next;
                f.next += 1;
                let url = seg.2.clone();
                let net = self.net.clone();
                let tx = self.tx.clone();
                let id = f.id;
                std::thread::spawn(move || {
                    let _ = tx.send(Ev::Segment(id, idx, get(&net, &url)));
                });
            }
        }

        fn check(&mut self) {
            if self.done {
                return;
            }
            if let Some(st) = self.player.as_ref().map(|p| p.state()) {
                if self.started.is_some() {
                    self.start_time.get_or_insert(st.current_time);
                }
                self.max_time = self.max_time.max(st.current_time);
                if let Some(s) = self.started {
                    if s.elapsed().as_secs_f64() >= self.a.secs {
                        self.log(&format!(
                            "fim do teste: t={:.2}, quadros apresentados={}, descartados={}, readyState={}, protegido={}",
                            st.current_time, st.frames_rendered, st.frames_dropped, st.ready_state, st.protected
                        ));
                        self.done = true;
                    }
                }
            }
            if self.t0.elapsed() > Duration::from_secs_f64(self.a.secs + 60.0) {
                self.fail("tempo esgotado".into());
            }
        }

        fn fail(&mut self, e: String) {
            self.log(&format!("ERRO: {e}"));
            if self.failed.is_none() {
                self.failed = Some(e);
            }
            self.done = true;
        }

        fn place(&mut self) {
            let (Some(w), Some(host)) = (self.window.as_ref(), self.host.as_mut()) else {
                return;
            };
            let size = w.inner_size();
            let (cw, ch) = (size.width as f32, size.height as f32);
            // O vídeo numa caixa de 80% da janela, centralizada; o motor
            // encaixa (letterbox) dentro dela.
            let (bw, bh) = ((cw * 0.8).round(), (ch * 0.8).round());
            let (bx, by) = (((cw - bw) / 2.0).round(), ((ch - bh) / 2.0).round());
            if let Some(p) = self.player.as_ref() {
                p.set_output_size(bw as u32, bh as u32);
            }
            let r = host.place(
                1,
                Placement {
                    dest: [bx, by, bw, bh],
                    clip: [bx, by, bw, bh],
                    visible: true,
                },
            );
            // Uma faixa "da página" por cima do vídeo (como os controles):
            // prova que a cobertura fica acima do swap chain.
            let (cwid, chei) = (bw as u32, bh as u32);
            let mut cover = vec![0u32; (cwid * chei) as usize];
            let band = 40.min(chei);
            for y in chei - band..chei {
                for x in 0..cwid {
                    cover[(y * cwid + x) as usize] = 0xB0_10_10_10;
                }
            }
            for y in chei - band + 16..chei - band + 24 {
                for x in 16..(cwid / 2) {
                    cover[(y * cwid + x) as usize] = 0xFF_E5_39_35;
                }
            }
            let _ = host.set_cover(1, Some((&cover, cwid, chei)));
            let _ = host.commit();
            if let Err(e) = r {
                println!("place: {e}");
            }
        }

        fn summary(&self) {
            println!();
            println!("=== resumo ===");
            println!("robustez: {:?}", self.robustness);
            println!("licença obtida: {}", self.got_license);
            println!("chave usable: {}", self.usable);
            let advanced = self.max_time - self.start_time.unwrap_or(self.max_time);
            println!(
                "tempo de mídia: {:.2} → {:.2} ({advanced:.2} s tocados)",
                self.start_time.unwrap_or(0.0),
                self.max_time
            );
            match &self.failed {
                Some(e) => {
                    println!("resultado: FALHOU ({e})");
                    std::process::exit(1);
                }
                None if (self.a.clear || self.got_license && self.usable) && advanced > 1.0 => {
                    println!("resultado: OK")
                }
                None => {
                    println!("resultado: INCOMPLETO");
                    std::process::exit(2);
                }
            }
        }
    }

    impl ApplicationHandler for Test {
        fn resumed(&mut self, el: &ActiveEventLoop) {
            if self.window.is_some() {
                return;
            }
            let attrs = Window::default_attributes()
                .with_title("Rush — teste PlayReady")
                .with_inner_size(winit::dpi::LogicalSize::new(960.0, 540.0));
            let w = el.create_window(attrs).expect("janela");
            let hwnd = match w.window_handle().map(|h| h.as_raw()) {
                Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
                _ => panic!("sem HWND"),
            };
            match OverlayHost::new(hwnd) {
                Ok(h) => self.host = Some(h),
                Err(e) => println!("sobreposição: {e}"),
            }
            if let (Ok(p), s) = (w.outer_position(), w.outer_size()) {
                self.log(&format!(
                    "janela em {},{} {}x{}",
                    p.x, p.y, s.width, s.height
                ));
            }
            self.window = Some(w);
            if let Err(e) = self.setup(Some(hwnd)) {
                self.fail(e);
                el.exit();
            }
        }

        fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
            match event {
                WindowEvent::CloseRequested => {
                    self.done = true;
                    el.exit();
                }
                WindowEvent::Resized(_) => self.place(),
                _ => {}
            }
        }

        fn about_to_wait(&mut self, el: &ActiveEventLoop) {
            self.pump(Duration::from_millis(1));
            if self.done {
                el.exit();
            }
            el.set_control_flow(ControlFlow::WaitUntil(
                Instant::now() + Duration::from_millis(16),
            ));
        }
    }
}
