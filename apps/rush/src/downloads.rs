//! Downloads em streaming.
//!
//! Cada download grava direto no disco, num `<nome>.part` ao lado do destino,
//! à medida que os bytes chegam: progresso, velocidade e tempo restante saem
//! daí. Pausar interrompe a conexão e guarda o que já veio; retomar (ou
//! tentar de novo depois de uma falha) pede só o resto com `Range` (e
//! `If-Range`, para não emendar uma versão nova do arquivo na antiga). Se o
//! servidor não aceitar intervalos, o download recomeça do zero. Ao
//! terminar, o `.part` vira o arquivo final e ganha a marca "veio da
//! internet" (Mark-of-the-Web) do Windows.
//!
//! A lista fica em `downloads.json` no perfil. Downloads em curso quando o
//! navegador fechou voltam como interrompidos (dá para retomar).

use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use rush_engine::{origin_of, BodySink, CacheMode, Request, RequestMode, ResourceLoader, Response};

use crate::json::{self, Json};
use crate::notify::{self, Notice};

const RUN: u8 = 0;
const PAUSE: u8 = 1;
const CANCEL: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    InProgress,
    Paused,
    /// Falhou (rede caiu, disco cheio, servidor recusou); dá para retomar.
    Failed,
    Completed,
    Canceled,
}

impl State {
    fn key(self) -> &'static str {
        match self {
            State::InProgress => "progress",
            State::Paused => "paused",
            State::Failed => "failed",
            State::Completed => "done",
            State::Canceled => "canceled",
        }
    }

    fn from_key(s: &str) -> State {
        match s {
            "progress" => State::Failed,
            "paused" => State::Paused,
            "done" => State::Completed,
            "canceled" => State::Canceled,
            _ => State::Failed,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Item {
    pub id: u64,
    pub url: String,
    pub referrer: Option<String>,
    /// Destino final (o nome que aparece na lista).
    pub path: PathBuf,
    pub mime: String,
    pub received: u64,
    pub total: Option<u64>,
    pub state: State,
    pub error: Option<String>,
    /// Início (segundos Unix).
    pub started: u64,
    pub finished: Option<u64>,
    /// Validadores da resposta, para o `If-Range` ao retomar.
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    /// Bytes por segundo (média móvel), só durante o download.
    pub speed: f64,
    pub(crate) control: Arc<AtomicU8>,
}

impl Item {
    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "download".into())
    }

    pub fn part_path(&self) -> PathBuf {
        part_of(&self.path)
    }

    /// Fração concluída, se o tamanho é conhecido.
    pub fn fraction(&self) -> Option<f32> {
        match (self.state, self.total) {
            (State::Completed, _) => Some(1.0),
            (_, Some(t)) if t > 0 => Some((self.received as f64 / t as f64).min(1.0) as f32),
            _ => None,
        }
    }

    /// Segundos restantes estimados.
    pub fn eta(&self) -> Option<u64> {
        let t = self.total?;
        (self.state == State::InProgress && self.speed > 1.0)
            .then(|| ((t.saturating_sub(self.received)) as f64 / self.speed).ceil() as u64)
    }

    fn to_json(&self, runtime: bool) -> Json {
        let mut o = Json::obj()
            .with("id", self.id)
            .with("url", self.url.as_str())
            .with("referrer", self.referrer.as_deref())
            .with("path", self.path.to_string_lossy().as_ref())
            .with("mime", self.mime.as_str())
            .with("received", self.received)
            .with("total", self.total)
            .with("state", self.state.key())
            .with("error", self.error.as_deref())
            .with("started", self.started)
            .with("finished", self.finished)
            .with("etag", self.etag.as_deref())
            .with("last_modified", self.last_modified.as_deref());
        if runtime {
            o.put("name", self.name());
            o.put("host", rush_core::display_host(&self.url));
            o.put("speed", self.speed.round());
            o.put("eta", self.eta());
            o.put("fraction", self.fraction());
            o.put(
                "exists",
                self.state == State::Completed && self.path.exists(),
            );
        }
        o
    }

    fn from_json(v: &Json) -> Option<Item> {
        let path = PathBuf::from(v.get_str("path")?);
        let state = State::from_key(v.get_str("state").unwrap_or(""));
        let error = match (v.get_str("error"), v.get_str("state")) {
            (Some(e), _) => Some(e.to_string()),
            (None, Some("progress")) => Some("o navegador fechou durante o download".into()),
            _ => None,
        };
        Some(Item {
            id: v.u64("id")?,
            url: v.get_str("url")?.to_string(),
            referrer: v.get_str("referrer").map(str::to_string),
            path,
            mime: v.get_str("mime").unwrap_or("").to_string(),
            received: v.u64("received").unwrap_or(0),
            total: v.u64("total"),
            state,
            error,
            started: v.u64("started").unwrap_or(0),
            finished: v.u64("finished"),
            etag: v.get_str("etag").map(str::to_string),
            last_modified: v.get_str("last_modified").map(str::to_string),
            speed: 0.0,
            control: Arc::new(AtomicU8::new(RUN)),
        })
    }
}

fn part_of(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".part");
    PathBuf::from(s)
}

pub struct Manager {
    items: Vec<Item>,
    next_id: u64,
    path: Option<PathBuf>,
    /// Pasta fixa (testes); `None` segue a configuração do usuário.
    dir: Option<PathBuf>,
    loader: Option<Arc<dyn ResourceLoader + Send + Sync>>,
    pub version: u64,
}

impl Manager {
    pub fn new(list: Option<PathBuf>, dir: Option<PathBuf>) -> Manager {
        let mut m = Manager {
            items: Vec::new(),
            next_id: 1,
            path: list,
            dir,
            loader: None,
            version: 1,
        };
        if let Some(v) = m.path.as_deref().and_then(json::read_file) {
            m.items = v.arr("items").iter().filter_map(Item::from_json).collect();
            m.next_id = m.items.iter().map(|i| i.id).max().unwrap_or(0) + 1;
            // O que estava em curso: o `.part` diz quanto chegou de fato.
            for it in &mut m.items {
                if matches!(it.state, State::Failed | State::Paused) {
                    it.received = std::fs::metadata(it.part_path()).map_or(0, |md| md.len());
                }
            }
        }
        m
    }

    pub fn set_loader(&mut self, l: Arc<dyn ResourceLoader + Send + Sync>) {
        self.loader = Some(l);
    }

    /// Pasta onde os downloads caem agora (a da configuração, que o
    /// usuário pode trocar a qualquer momento).
    pub fn dir(&self) -> PathBuf {
        self.dir.clone().unwrap_or_else(downloads_dir)
    }

    #[cfg(test)]
    pub fn set_dir(&mut self, dir: PathBuf) {
        self.dir = Some(dir);
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        let v = Json::obj().with(
            "items",
            Json::Arr(self.items.iter().map(|i| i.to_json(false)).collect()),
        );
        if let Err(e) = json::write_atomic(path, &v.to_pretty()) {
            eprintln!("rush: não foi possível gravar a lista de downloads: {e}");
        }
    }

    fn changed(&mut self) {
        self.version += 1;
        self.save();
        notify::send(Notice::Downloads);
    }

    pub fn get(&self, id: u64) -> Option<&Item> {
        self.items.iter().find(|i| i.id == id)
    }

    fn get_mut(&mut self, id: u64) -> Option<&mut Item> {
        self.items.iter_mut().find(|i| i.id == id)
    }

    /// Mais recentes primeiro.
    pub fn items(&self) -> impl Iterator<Item = &Item> {
        self.items.iter().rev()
    }

    pub fn items_json(&self) -> Json {
        Json::Arr(self.items().map(|i| i.to_json(true)).collect())
    }

    /// Progresso somado dos downloads em curso (para o anel do ícone):
    /// `(fração, quantos)`; fração `None` se algum não tem tamanho.
    pub fn active_progress(&self) -> Option<(Option<f32>, usize)> {
        let active: Vec<&Item> = self
            .items
            .iter()
            .filter(|i| i.state == State::InProgress)
            .collect();
        if active.is_empty() {
            return None;
        }
        let mut got = 0u64;
        let mut total = 0u64;
        let mut known = true;
        for i in &active {
            match i.total {
                Some(t) => {
                    total += t;
                    got += i.received.min(t);
                }
                None => known = false,
            }
        }
        let frac = (known && total > 0).then(|| (got as f64 / total as f64) as f32);
        Some((frac, active.len()))
    }

    /// Escolhe um nome livre na pasta (nem o arquivo nem o `.part` existem,
    /// e nenhum download desta lista usa).
    fn reserve_path(&self, dir: &Path, name: &str) -> PathBuf {
        let taken = |p: &Path| {
            p.exists()
                || part_of(p).exists()
                || self
                    .items
                    .iter()
                    .any(|i| i.path == p && !matches!(i.state, State::Completed | State::Canceled))
        };
        unique_path(dir, name, taken)
    }

    /// Cria o item (sem começar). `name` já sanitizado ou não; `chosen` é o
    /// caminho escolhido no diálogo "salvar como" (se houve um).
    fn create(
        &mut self,
        url: &str,
        name: &str,
        referrer: Option<String>,
        mime: &str,
        chosen: Option<PathBuf>,
    ) -> u64 {
        let path = match chosen {
            Some(p) => p,
            None => {
                let dir = self.dir();
                let _ = std::fs::create_dir_all(&dir);
                self.reserve_path(&dir, name)
            }
        };
        // Reserva o nome já no disco.
        let _ = File::create(part_of(&path));
        let id = self.next_id;
        self.next_id += 1;
        self.items.push(Item {
            id,
            url: url.to_string(),
            referrer,
            path,
            mime: mime.to_string(),
            received: 0,
            total: None,
            state: State::InProgress,
            error: None,
            started: json::now_secs(),
            finished: None,
            etag: None,
            last_modified: None,
            speed: 0.0,
            control: Arc::new(AtomicU8::new(RUN)),
        });
        self.changed();
        id
    }

    pub fn pause(&mut self, id: u64) -> bool {
        let Some(it) = self.get_mut(id) else {
            return false;
        };
        if it.state != State::InProgress || made_here(&it.url) {
            return false;
        }
        it.control.store(PAUSE, Ordering::Relaxed);
        it.state = State::Paused;
        it.speed = 0.0;
        self.changed();
        true
    }

    pub fn cancel(&mut self, id: u64) -> bool {
        let Some(it) = self.get_mut(id) else {
            return false;
        };
        if !matches!(it.state, State::InProgress | State::Paused | State::Failed) {
            return false;
        }
        let running = it.state == State::InProgress;
        it.control.store(CANCEL, Ordering::Relaxed);
        it.state = State::Canceled;
        it.speed = 0.0;
        it.finished = Some(json::now_secs());
        if !running {
            let _ = std::fs::remove_file(it.part_path());
        }
        self.changed();
        true
    }

    /// Tira da lista (o arquivo fica no disco).
    pub fn remove(&mut self, id: u64) -> bool {
        let Some(i) = self.items.iter().position(|i| i.id == id) else {
            return false;
        };
        if self.items[i].state == State::InProgress {
            self.cancel(id);
        }
        let it = self.items.remove(i);
        if it.state != State::Completed {
            let _ = std::fs::remove_file(it.part_path());
        }
        self.changed();
        true
    }

    /// Limpa da lista os que já acabaram (em curso e pausados ficam).
    pub fn clear_finished(&mut self) {
        self.items
            .retain(|i| matches!(i.state, State::InProgress | State::Paused));
        self.changed();
    }

    /// "Limpar dados de navegação": tira da lista os iniciados no período.
    pub fn clear_range(&mut self, from: u64, to: u64) -> usize {
        let before = self.items.len();
        self.items.retain(|i| {
            matches!(i.state, State::InProgress | State::Paused)
                || i.started < from
                || i.started >= to
        });
        let n = before - self.items.len();
        if n > 0 {
            self.changed();
        }
        n
    }

    pub fn open(&self, id: u64) -> Result<(), String> {
        let it = self.get(id).ok_or("download desconhecido")?;
        if it.state != State::Completed {
            return Err("o download ainda não terminou".into());
        }
        rush_sys::open_path(&it.path).map_err(|e| e.to_string())
    }

    pub fn reveal(&self, id: u64) -> Result<(), String> {
        let it = self.get(id).ok_or("download desconhecido")?;
        let p = if it.state == State::Completed {
            it.path.clone()
        } else {
            it.part_path()
        };
        rush_sys::reveal_path(&p).map_err(|e| e.to_string())
    }
}

// ------------------------------------------------------------ o download

/// Grava o corpo de uma resposta num download. Serve tanto aos downloads
/// que o gerenciador começa quanto a uma navegação que virou download (a
/// mesma conexão continua, sem pedir de novo).
pub struct DownloadSink {
    id: u64,
    control: Arc<AtomicU8>,
    file: Option<File>,
    /// O pedido mandou `Range` a partir de `offset`.
    offset: u64,
    received: u64,
    error: Option<String>,
    last_note: Instant,
    last_sample: (Instant, u64),
    speed: f64,
}

impl DownloadSink {
    fn new(id: u64, control: Arc<AtomicU8>, offset: u64) -> DownloadSink {
        let now = Instant::now();
        DownloadSink {
            id,
            control,
            file: None,
            offset,
            received: offset,
            error: None,
            last_note: now,
            last_sample: (now, offset),
            speed: 0.0,
        }
    }

    fn stopped(&self) -> bool {
        self.control.load(Ordering::Relaxed) != RUN
    }

    fn update(&mut self, force: bool) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_sample.0).as_secs_f64();
        if dt >= 0.25 {
            let inst = (self.received - self.last_sample.1) as f64 / dt;
            self.speed = if self.speed == 0.0 {
                inst
            } else {
                self.speed * 0.7 + inst * 0.3
            };
            self.last_sample = (now, self.received);
        }
        if !force && now.duration_since(self.last_note).as_millis() < 120 {
            return;
        }
        self.last_note = now;
        let (received, speed, id) = (self.received, self.speed, self.id);
        if let Some(it) = lock().get_mut(id) {
            it.received = received;
            it.speed = speed;
        }
        notify::send(Notice::DownloadProgress);
    }

    /// Fim do pedido: grava o resultado no item.
    fn finish(mut self, result: Result<(), String>) {
        if let Some(f) = self.file.take() {
            let _ = f.sync_all();
        }
        let control = self.control.load(Ordering::Relaxed);
        let mut m = lock();
        let Some(it) = m.get_mut(self.id) else {
            return;
        };
        it.received = self.received;
        it.speed = 0.0;
        let error = self.error.take().or(result.err());
        let mut done_note = None;
        match control {
            CANCEL => {
                let _ = std::fs::remove_file(it.part_path());
            }
            PAUSE => {}
            _ => match error {
                Some(e) => {
                    it.state = State::Failed;
                    it.error = Some(e.clone());
                    done_note = Some((it.name(), Some(e)));
                }
                None if it.total.is_some_and(|t| self.received < t) => {
                    let e = format!(
                        "a conexão terminou antes do fim ({} de {})",
                        human_size(self.received),
                        human_size(it.total.unwrap_or(0))
                    );
                    it.state = State::Failed;
                    it.error = Some(e.clone());
                    done_note = Some((it.name(), Some(e)));
                }
                None => {
                    let part = it.part_path();
                    // O destino pode ter sido criado por outro programa.
                    if it.path.exists() {
                        let name = it.name();
                        let dir = it.path.parent().map(Path::to_path_buf).unwrap_or_default();
                        it.path = unique_path(&dir, &name, |p| p.exists() || part_of(p).exists());
                    }
                    match std::fs::rename(&part, &it.path) {
                        Ok(()) => {
                            // Gerado aqui, não veio da internet.
                            if it.url != GENERATED {
                                // De um `blob:` só se sabe que é da internet.
                                let from = match made_here(&it.url) {
                                    true => "about:internet",
                                    false => &it.url,
                                };
                                let _ = rush_sys::mark_of_the_web(
                                    &it.path,
                                    from,
                                    it.referrer.as_deref(),
                                );
                            }
                            it.state = State::Completed;
                            it.total = Some(self.received);
                            it.finished = Some(json::now_secs());
                            it.error = None;
                            done_note = Some((it.name(), None));
                        }
                        Err(e) => {
                            it.state = State::Failed;
                            it.error = Some(format!("não foi possível salvar o arquivo: {e}"));
                            done_note = Some((it.name(), it.error.clone()));
                        }
                    }
                }
            },
        }
        m.changed();
        drop(m);
        if let Some((name, err)) = done_note {
            notify::send(Notice::DownloadDone(name, err));
        }
    }
}

impl BodySink for DownloadSink {
    fn head(&mut self, resp: &Response) -> bool {
        if self.stopped() {
            return false;
        }
        if resp.status >= 400 {
            self.error = Some(format!("o servidor respondeu {}", resp.status));
            return false;
        }
        let partial = resp.status == 206;
        // Pedimos um pedaço e o servidor mandou o arquivo todo: recomeça.
        let (start, total) = if partial {
            let (s, t) = resp
                .header("content-range")
                .and_then(|v| parse_content_range(&v))
                .unwrap_or((self.offset, None));
            if s != self.offset {
                // Pedaço que não emenda: recomeça do zero sem `Range`.
                self.error = Some("o servidor mandou um pedaço inesperado".into());
                return false;
            }
            (s, t)
        } else {
            let len = resp
                .header("content-length")
                .and_then(|v| v.trim().parse::<u64>().ok());
            (0, len)
        };
        self.offset = start;
        self.received = start;
        let mut m = lock();
        let Some(it) = m.get_mut(self.id) else {
            return false;
        };
        it.total = total;
        it.received = start;
        if !resp.url.is_empty() {
            it.url = resp.url.clone();
        }
        if let Some(et) = resp.header("etag") {
            it.etag = Some(et);
        }
        if let Some(lm) = resp.header("last-modified") {
            it.last_modified = Some(lm);
        }
        if it.mime.is_empty() {
            it.mime = resp
                .header("content-type")
                .unwrap_or_default()
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_string();
        }
        let part = it.part_path();
        drop(m);
        let file = if start > 0 {
            // `write` (e não `append`): no Windows, só `append` não deixa
            // ajustar o tamanho. O `.part` precisa ter exatamente `start`
            // bytes, e a escrita continua do fim.
            std::fs::OpenOptions::new()
                .write(true)
                .open(&part)
                .and_then(|mut f| {
                    use std::io::Seek;
                    f.set_len(start)?;
                    f.seek(std::io::SeekFrom::Start(start))?;
                    Ok(f)
                })
        } else {
            File::create(&part)
        };
        match file {
            Ok(f) => {
                self.file = Some(f);
                lock().changed();
                true
            }
            Err(e) => {
                self.error = Some(format!(
                    "não foi possível gravar em {}: {e}",
                    part.display()
                ));
                false
            }
        }
    }

    fn data(&mut self, chunk: &[u8]) -> bool {
        if self.stopped() {
            return false;
        }
        let Some(f) = self.file.as_mut() else {
            return false;
        };
        if let Err(e) = f.write_all(chunk) {
            self.error = Some(format!("erro ao gravar: {e}"));
            return false;
        }
        self.received += chunk.len() as u64;
        self.update(false);
        true
    }
}

/// `bytes 100-199/1000` → (100, Some(1000)).
fn parse_content_range(v: &str) -> Option<(u64, Option<u64>)> {
    let rest = v.trim().strip_prefix("bytes")?.trim();
    let (range, total) = rest.split_once('/')?;
    let start = range.split_once('-')?.0.trim().parse().ok()?;
    let total = total.trim().parse().ok();
    Some((start, total))
}

/// Roda o pedido de um item (numa thread de download).
fn run(id: u64) {
    let (req, loader, control, offset) = {
        let m = lock();
        let Some(it) = m.get(id) else { return };
        let Some(loader) = m.loader.clone() else {
            return;
        };
        let offset = std::fs::metadata(it.part_path()).map_or(0, |md| md.len());
        let mut req = Request::get(&it.url);
        req.cache = CacheMode::NoStore;
        req.referrer = it.referrer.clone();
        // Quem pediu foi uma página: vale para os cookies (`SameSite`) o mesmo
        // que valeria ao navegar para lá.
        req.mode = RequestMode::Navigate;
        req.origin = it.referrer.as_deref().and_then(origin_of);
        // `bytes=0-` também: o tamanho vem exato (sem compressão) e o 206
        // diz que dá para retomar depois.
        req.headers
            .push(("Range".into(), format!("bytes={offset}-")));
        if offset > 0 {
            if let Some(v) = it.etag.clone().or_else(|| it.last_modified.clone()) {
                req.headers.push(("If-Range".into(), v));
            }
        }
        (req, loader, it.control.clone(), offset)
    };
    let mut sink = DownloadSink::new(id, control, offset);
    let r = loader.request_streaming(&req, &mut sink);
    // 416 sem nada baixado: servidor que não gosta de `Range`; sem ele.
    if offset == 0 && sink.error.as_deref() == Some("o servidor respondeu 416") {
        sink.error = None;
        let mut req = req;
        req.headers.retain(|(k, _)| k != "Range");
        let r = loader.request_streaming(&req, &mut sink);
        sink.update(true);
        sink.finish(r);
        return;
    }
    sink.update(true);
    sink.finish(r);
}

fn spawn(id: u64) {
    let _ = std::thread::Builder::new()
        .name(format!("rush-download-{id}"))
        .spawn(move || run(id));
}

// ------------------------------------------------------------ API pública

/// Onde salvar um download.
enum Place {
    /// Na pasta de sempre, ou perguntando se a pessoa configurou assim.
    Usual,
    /// A pessoa escolheu "Salvar como": pergunta de qualquer jeito.
    Ask,
    /// Já escolhido.
    At(PathBuf),
}

/// `Some(None)` = salvar na pasta padrão; `None` = o usuário desistiu.
fn choose(name: &str, place: Place) -> Option<Option<PathBuf>> {
    match place {
        Place::At(p) => return Some(Some(p)),
        Place::Usual if !crate::settings::get().downloads.ask => return Some(None),
        _ => {}
    }
    let dir = lock().dir();
    let _ = std::fs::create_dir_all(&dir);
    rush_sys::save_file_dialog(name, Some(&dir)).map(Some)
}

/// A página `page` pode baixar `url`? Só o que está na web; um arquivo do
/// computador, só outra página que também é um arquivo dele.
pub fn allowed(page: &str, url: &str) -> bool {
    match url.split(':').next().unwrap_or_default() {
        s if s.eq_ignore_ascii_case("http") || s.eq_ignore_ascii_case("https") => true,
        s if s.eq_ignore_ascii_case("file") => !crate::frames::reaches_disk(page, url),
        _ => false,
    }
}

/// Começa um download novo. `None` se o usuário cancelou o "salvar como".
pub fn start(url: &str, suggested: Option<&str>, referrer: Option<String>) -> Option<u64> {
    let name = suggested
        .map(sanitize_filename)
        .unwrap_or_else(|| filename_from_url(url));
    start_at(url, &name, referrer, Place::Usual)
}

/// "Salvar link como", "Salvar imagem como": pergunta sempre onde.
pub fn start_as(url: &str, referrer: Option<String>) -> Option<u64> {
    start_at(url, &filename_from_url(url), referrer, Place::Ask)
}

/// Baixa `url` para um arquivo já escolhido.
pub fn start_to(url: &str, path: PathBuf) -> Option<u64> {
    start_at(url, "", None, Place::At(path))
}

fn start_at(url: &str, name: &str, referrer: Option<String>, place: Place) -> Option<u64> {
    let chosen = choose(name, place)?;
    let id = lock().create(url, name, referrer, "", chosen);
    spawn(id);
    Some(id)
}

/// Uma navegação virou download: o item é criado já com a resposta e o
/// corpo continua chegando pela mesma conexão, no sink devolvido. `None` se
/// o usuário cancelou o "salvar como".
pub fn begin_from_response(
    resp: &Response,
    suggested: Option<&str>,
    referrer: Option<String>,
) -> Option<DownloadSink> {
    begin(resp, suggested, referrer, Place::Usual)
}

fn begin(
    resp: &Response,
    suggested: Option<&str>,
    referrer: Option<String>,
    place: Place,
) -> Option<DownloadSink> {
    let mime = resp
        .header("content-type")
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    let mut name = suggested
        .map(sanitize_filename)
        .unwrap_or_else(|| filename_from_url(&resp.url));
    if !name.contains('.') {
        if let Some(ext) = ext_for_mime(&mime) {
            name = format!("{name}.{ext}");
        }
    }
    let chosen = choose(&name, place)?;
    let (id, control) = {
        let mut m = lock();
        let id = m.create(&resp.url, &name, referrer, &mime, chosen);
        let c = m.get(id).map(|i| i.control.clone()).unwrap_or_default();
        (id, c)
    };
    // A navegação não mandou `Range`: começa do zero. Se o cabeçalho for
    // recusado (erro, disco), o sink recusa o corpo e o fim marca a falha.
    let mut s = DownloadSink::new(id, control, 0);
    s.head(resp);
    Some(s)
}

/// Endereço dos arquivos gerados pelo próprio navegador (captura de tela).
pub const GENERATED: &str = "about:screenshot";

/// Grava um arquivo gerado pelo navegador (nada veio da rede) como um
/// download comum: pasta, "perguntar onde salvar", lista e aviso.
/// `Ok(false)` se a pessoa cancelou o "salvar como".
pub fn save_generated(name: &str, mime: &str, page: &str, bytes: &[u8]) -> Result<bool, String> {
    save_bytes(GENERATED, name, mime, Some(page), bytes)
}

/// Salva um arquivo que já está inteiro na memória (o PDF aberto, que veio
/// de `url`), do mesmo jeito.
pub fn save_bytes(
    url: &str,
    name: &str,
    mime: &str,
    page: Option<&str>,
    bytes: &[u8],
) -> Result<bool, String> {
    save(url, name, mime, page, bytes, Place::Usual)
}

/// Uma imagem que só existia na página, no lugar que a pessoa escolher.
pub fn save_as(name: &str, mime: &str, bytes: &[u8]) -> Result<bool, String> {
    save(GENERATED, name, mime, None, bytes, Place::Ask)
}

/// Um arquivo inteiro, que veio de `url`, para um lugar já escolhido.
pub fn save_to(url: &str, path: PathBuf, mime: &str, bytes: &[u8]) -> Result<bool, String> {
    save(url, "", mime, None, bytes, Place::At(path))
}

fn save(
    url: &str,
    name: &str,
    mime: &str,
    page: Option<&str>,
    bytes: &[u8],
    place: Place,
) -> Result<bool, String> {
    let resp = Response {
        url: url.into(),
        status: 200,
        headers: vec![
            ("content-type".into(), mime.into()),
            ("content-length".into(), bytes.len().to_string()),
        ],
        ..Response::default()
    };
    let Some(mut sink) = begin(&resp, Some(name), page.map(str::to_string), place) else {
        return Ok(false);
    };
    let ok = sink.data(bytes);
    let error = sink.error.clone();
    sink.complete(Ok(()));
    match error {
        Some(e) if !ok => Err(e),
        _ => Ok(true),
    }
}

/// Endereço, na lista, de um arquivo feito por uma página.
fn made_by(page: &str) -> String {
    format!("blob:{}", origin_of(page).unwrap_or_else(|| "null".into()))
}

/// O arquivo não veio de um endereço: não há de onde baixar outra vez.
fn made_here(url: &str) -> bool {
    url == GENERATED || url.starts_with("blob:")
}

/// Salva um arquivo feito pela página `page`, que chega aos pedaços (um
/// pedaço vazio diz que acabou).
pub fn save_stream(name: Option<&str>, mime: &str, page: &str, from: &Receiver<Vec<u8>>) {
    let resp = Response {
        url: made_by(page),
        status: 200,
        headers: vec![("content-type".into(), mime.into())],
        ..Response::default()
    };
    let name = name.unwrap_or("download");
    let Some(mut sink) = begin_from_response(&resp, Some(name), Some(page.into())) else {
        return;
    };
    let end = loop {
        match from.recv_timeout(Duration::from_secs(60)) {
            Ok(b) if b.is_empty() => break Ok(()),
            Ok(b) if sink.data(&b) => {}
            // Cancelado, ou o disco recusou (o motivo está no item).
            Ok(_) => break Ok(()),
            Err(_) => break Err("a página fechou antes do fim do arquivo".into()),
        }
    };
    sink.complete(end);
}

impl DownloadSink {
    /// Termina um download que veio de uma navegação.
    pub fn complete(self, result: Result<(), String>) {
        let mut s = self;
        s.update(true);
        s.finish(result);
    }
}

pub fn pause(id: u64) -> bool {
    lock().pause(id)
}

/// Retoma um download pausado ou que falhou.
pub fn resume(id: u64) -> bool {
    let mut m = lock();
    let Some(it) = m.get_mut(id) else {
        return false;
    };
    if !matches!(it.state, State::Paused | State::Failed) || made_here(&it.url) {
        return false;
    }
    // A thread antiga pode ainda estar saindo: controle novo.
    it.control = Arc::new(AtomicU8::new(RUN));
    it.state = State::InProgress;
    it.error = None;
    it.finished = None;
    m.changed();
    drop(m);
    spawn(id);
    true
}

/// Baixa de novo um download cancelado (ou completo cujo arquivo sumiu).
pub fn retry(id: u64) -> bool {
    let (url, name, referrer) = {
        let m = lock();
        let Some(it) = m.get(id) else { return false };
        if made_here(&it.url) {
            return false;
        }
        (it.url.clone(), it.name(), it.referrer.clone())
    };
    {
        let mut m = lock();
        if let Some(i) = m.items.iter().position(|i| i.id == id) {
            let st = m.items[i].state;
            if matches!(st, State::Paused | State::Failed) {
                drop(m);
                return resume(id);
            }
            m.items.remove(i);
        }
    }
    start(&url, Some(&name), referrer).is_some()
}

pub fn cancel(id: u64) -> bool {
    lock().cancel(id)
}

pub fn store() -> &'static Mutex<Manager> {
    static STORE: OnceLock<Mutex<Manager>> = OnceLock::new();
    STORE.get_or_init(|| {
        let list = crate::internal::profile_dir().map(|d| d.join("downloads.json"));
        Mutex::new(Manager::new(list, None))
    })
}

pub fn lock() -> std::sync::MutexGuard<'static, Manager> {
    store().lock().unwrap_or_else(|e| e.into_inner())
}

/// Liga o gerenciador à rede do navegador (na partida).
pub fn init(loader: Arc<dyn ResourceLoader + Send + Sync>) {
    lock().set_loader(loader);
}

// ------------------------------------------------------------ nomes

/// Pasta de downloads efetiva: `RUSH_DOWNLOADS` (testes, scripts) ou a das
/// configurações (que cai na pasta Downloads do usuário).
pub fn downloads_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("RUSH_DOWNLOADS") {
        return PathBuf::from(p);
    }
    crate::settings::get().downloads_dir()
}

/// Nome de arquivo seguro para o Windows: sem pastas, caracteres proibidos,
/// pontos e espaços nas pontas, nem nomes reservados (`CON`, `NUL`...). Também
/// saem os caracteres que não se veem: um deles inverte a leitura do que vem
/// depois, e `fotogpj.exe` apareceria como `fotoexe.jpg`.
pub fn sanitize_filename(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let clean: String = base
        .chars()
        .filter(|&c| !c.is_control() && !invisible(c))
        .filter(|c| !matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
        .collect();
    let trimmed = clean.trim_matches(|c: char| c.is_whitespace() || c == '.');
    if trimmed.is_empty() {
        return "download".to_string();
    }
    let mut name = if reserved(trimmed) {
        format!("_{trimmed}")
    } else {
        trimmed.to_string()
    };
    // O limite do Windows (255) conta unidades de 16 bits; sobra lugar para
    // `(2)` e `.part`.
    if name.encode_utf16().count() > 200 {
        let ext = name
            .rsplit_once('.')
            .map(|(_, e)| e.to_string())
            .filter(|e| e.len() <= 10);
        let mut room = 180usize;
        let keep: String = name
            .chars()
            .take_while(|c| {
                let fits = room >= c.len_utf16();
                room = room.saturating_sub(c.len_utf16());
                fits
            })
            .collect();
        name = match ext {
            Some(e) => format!("{keep}.{e}"),
            None => keep,
        };
    }
    // O Explorador segue atalhos sozinho, só de abrir a pasta.
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    if matches!(ext.as_str(), "lnk" | "scf" | "url" | "local") && name.contains('.') {
        name.push_str(".download");
    }
    name
}

/// Marcas de direção e espaços sem largura.
fn invisible(c: char) -> bool {
    matches!(
        c,
        '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{2069}'
            | '\u{61c}'
            | '\u{ad}'
            | '\u{feff}'
    )
}

/// Nome que o Windows entende como um aparelho, com qualquer extensão, ou que
/// muda como a pasta se comporta.
fn reserved(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    if matches!(name.as_str(), "DESKTOP.INI" | "THUMBS.DB") {
        return true;
    }
    let stem = name.split('.').next().unwrap_or("").trim_end();
    if matches!(
        stem,
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
    ) {
        return true;
    }
    stem.strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|n| {
            let mut c = n.chars();
            matches!(
                (c.next(), c.next()),
                (Some('0'..='9' | '¹' | '²' | '³'), None)
            )
        })
}

pub fn filename_from_url(url: &str) -> String {
    let no_frag = url.split(['?', '#']).next().unwrap_or(url);
    let seg = no_frag.rsplit('/').next().unwrap_or("download");
    let decoded = String::from_utf8_lossy(&crate::host::percent(seg)).into_owned();
    sanitize_filename(&decoded)
}

fn ext_for_mime(mime: &str) -> Option<&'static str> {
    Some(match mime {
        "application/pdf" => "pdf",
        "application/zip" | "application/x-zip-compressed" => "zip",
        "application/gzip" | "application/x-gzip" => "gz",
        "application/x-7z-compressed" => "7z",
        "application/x-msdownload" => "exe",
        "application/x-msi" => "msi",
        "application/json" => "json",
        "text/csv" => "csv",
        "text/plain" => "txt",
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "audio/mpeg" => "mp3",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        _ => return None,
    })
}

/// O navegador mostra este tipo como página? O resto vira download.
pub fn renderable_mime(content_type: &str) -> bool {
    let m = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    m.is_empty()
        || m.starts_with("text/")
        || m.starts_with("image/")
        || m.ends_with("+xml")
        || m.ends_with("+json")
        || matches!(
            m.as_str(),
            "application/xhtml+xml"
                | "application/xml"
                | "application/json"
                | "application/javascript"
                | "application/ecmascript"
                | "application/x-javascript"
                | "application/pdf"
                | "application/x-pdf"
        )
}

/// Primeiro caminho livre: `nome.ext`, `nome (1).ext`, `nome (2).ext`...
pub fn unique_path(dir: &Path, filename: &str, taken: impl Fn(&Path) -> bool) -> PathBuf {
    let clean = sanitize_filename(filename);
    let first = dir.join(&clean);
    if !taken(&first) {
        return first;
    }
    let (stem, ext) = match clean.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !e.is_empty() => (s, format!(".{e}")),
        _ => (clean.as_str(), String::new()),
    };
    for i in 1u32..10_000 {
        let candidate = dir.join(format!("{stem} ({i}){ext}"));
        if !taken(&candidate) {
            return candidate;
        }
    }
    first
}

/// "1,5 MB".
pub fn human_size(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{n} B")
    } else if v < 10.0 {
        format!("{:.1} {}", v, UNITS[u]).replace('.', ",")
    } else {
        format!("{:.0} {}", v, UNITS[u])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn filenames() {
        assert_eq!(sanitize_filename("../../a<b>.txt"), "ab.txt");
        assert_eq!(sanitize_filename(" .. "), "download");
        assert_eq!(sanitize_filename("con.txt"), "_con.txt");
        assert_eq!(sanitize_filename("COM1"), "_COM1");
        assert_eq!(sanitize_filename("company.txt"), "company.txt");
        assert_eq!(sanitize_filename("com¹ .txt"), "_com¹ .txt");
        assert_eq!(sanitize_filename("aux .tar.gz"), "_aux .tar.gz");
        assert_eq!(sanitize_filename("conin$"), "_conin$");
        assert_eq!(sanitize_filename("Desktop.ini"), "_Desktop.ini");
        assert_eq!(sanitize_filename("foto\u{202e}gpj.exe"), "fotogpj.exe");
        assert_eq!(
            sanitize_filename("a\u{200b}\u{2066}b\u{feff}.txt"),
            "ab.txt"
        );
        assert_eq!(sanitize_filename("\u{202e}. \u{a0}"), "download");
        assert_eq!(sanitize_filename("nota.LNK"), "nota.LNK.download");
        assert_eq!(sanitize_filename("url"), "url");
        assert_eq!(sanitize_filename("résumé.txt"), "résumé.txt");
        let long = sanitize_filename(&format!("{}.pdf", "😀".repeat(200)));
        assert!(long.encode_utf16().count() < 200 && long.ends_with("😀.pdf"));
        assert_eq!(
            filename_from_url("https://x.test/a%20b.zip?x=1#f"),
            "a b.zip"
        );
        assert_eq!(filename_from_url("https://x.test/"), "download");
        assert_eq!(filename_from_url("https://x.test/a%C3%A9%2"), "aé%2");
        assert_eq!(filename_from_url("https://x.test/a%é.t%78"), "a%é.tx");
    }

    /// Página da web não copia arquivos do computador para Downloads.
    #[test]
    fn pages_download_only_from_the_web() {
        let web = "https://a.test/";
        for (page, url, want) in [
            (web, "https://b.test/x", true),
            (web, "HTTP://b.test/x", true),
            (web, "file:///C:/Windows/win.ini", false),
            (web, "FILE:///C:/Windows/win.ini", false),
            ("about:blank", "file:///C:/Windows/win.ini", false),
            ("file:///C:/a.html", "file:///C:/b.txt", true),
            (web, "about:screenshot", false),
            (web, "rush:x", false),
            (web, "", false),
        ] {
            assert_eq!(allowed(page, url), want, "{page} {url}");
        }
        assert!(renderable_mime("text/html; charset=utf-8"));
        assert!(renderable_mime("image/svg+xml"));
        assert!(!renderable_mime("application/octet-stream"));
        assert!(renderable_mime("application/pdf"));
        assert_eq!(human_size(1536), "1,5 KB");
        assert_eq!(human_size(50 * 1024 * 1024), "50 MB");
        assert_eq!(
            parse_content_range("bytes 100-199/1000"),
            Some((100, Some(1000)))
        );
        assert_eq!(parse_content_range("bytes 0-9/*"), Some((0, None)));
    }

    #[test]
    fn unique_names() {
        let dir = std::env::temp_dir().join(format!("rush-dl2-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let taken = |p: &Path| p.exists();
        let p0 = unique_path(&dir, "report.pdf", taken);
        assert_eq!(p0.file_name().unwrap(), "report.pdf");
        std::fs::write(&p0, b"a").unwrap();
        let p1 = unique_path(&dir, "report.pdf", taken);
        assert_eq!(p1.file_name().unwrap(), "report (1).pdf");
        std::fs::write(&p1, b"b").unwrap();
        assert_eq!(
            unique_path(&dir, "report.pdf", taken).file_name().unwrap(),
            "report (2).pdf"
        );
        std::fs::write(dir.join("README"), b"c").unwrap();
        assert_eq!(
            unique_path(&dir, "README", taken).file_name().unwrap(),
            "README (1)"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_persists_and_in_progress_becomes_failed() {
        let dir = std::env::temp_dir().join(format!("rush-dl3-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let list = dir.join("downloads.json");
        {
            let mut m = Manager::new(Some(list.clone()), Some(dir.clone()));
            let a = m.create("https://x.test/a.bin", "a.bin", None, "", None);
            std::fs::write(m.get(a).unwrap().part_path(), b"12345").unwrap();
            let b = m.create("https://x.test/b.bin", "b.bin", None, "", None);
            m.cancel(b);
            assert!(
                !m.get(b).unwrap().part_path().exists()
                    || m.get(b).unwrap().state == State::Canceled
            );
        }
        let m = Manager::new(Some(list), Some(dir.clone()));
        let a = m.items().find(|i| i.url.ends_with("a.bin")).unwrap();
        assert_eq!(a.state, State::Failed);
        assert_eq!(a.received, 5);
        assert!(a.error.as_deref().unwrap().contains("fechou"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Servidor HTTP mínimo com suporte a `Range`, que corta a primeira
    /// resposta no meio (simula a rede caindo).
    fn serve(body: Vec<u8>, cut_first_at: usize) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/file.bin", l.local_addr().unwrap());
        let h = std::thread::spawn(move || {
            let mut ranges = Vec::new();
            for (n, s) in l.incoming().take(2).enumerate() {
                let mut s = s.unwrap();
                let mut buf = vec![0u8; 4096];
                let mut req = Vec::new();
                while !req.ends_with(b"\r\n\r\n") {
                    let k = s.read(&mut buf).unwrap();
                    if k == 0 {
                        break;
                    }
                    req.extend_from_slice(&buf[..k]);
                }
                let req = String::from_utf8_lossy(&req).to_ascii_lowercase();
                let start = req
                    .lines()
                    .find_map(|l| l.strip_prefix("range: bytes="))
                    .and_then(|r| r.split('-').next())
                    .and_then(|v| v.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                ranges.push(format!("{start}"));
                let part = &body[start..];
                let head = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Type: application/octet-stream\r\nETag: \"v1\"\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nConnection: close\r\n\r\n",
                    part.len(),
                    start,
                    body.len() - 1,
                    body.len()
                );
                s.write_all(head.as_bytes()).unwrap();
                if n == 0 {
                    s.write_all(&part[..cut_first_at]).unwrap();
                    s.flush().unwrap();
                    let _ = s.shutdown(std::net::Shutdown::Both);
                } else {
                    s.write_all(part).unwrap();
                }
            }
            ranges
        });
        (url, h)
    }

    #[test]
    fn resumes_after_failure_with_range() {
        let dir = std::env::temp_dir().join(format!("rush-dl4-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let body: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let (url, server) = serve(body.clone(), 70_000);
        let loader: Arc<dyn ResourceLoader + Send + Sync> =
            Arc::new(rush_net::NetLoader::with_options(
                None,
                rush_net::Options {
                    system_proxy: false,
                    proxy: None,
                    ..rush_net::Options::default()
                },
            ));
        // O gerenciador global usa a pasta de teste.
        {
            let mut m = lock();
            m.set_dir(dir.clone());
            m.path = None;
            m.set_loader(loader);
        }
        let id = lock().create(&url, "file.bin", None, "", None);
        run(id);
        {
            let m = lock();
            let it = m.get(id).unwrap();
            assert_eq!(it.state, State::Failed, "{:?}", it.error);
            assert_eq!(it.received, 70_000);
            assert_eq!(it.total, Some(200_000));
            assert_eq!(it.etag.as_deref(), Some("\"v1\""));
        }
        assert!(resume(id));
        // `resume` começa uma thread; espera ela acabar.
        for _ in 0..200 {
            if lock().get(id).unwrap().state != State::InProgress {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let m = lock();
        let it = m.get(id).unwrap();
        assert_eq!(it.state, State::Completed, "{:?}", it.error);
        assert_eq!(std::fs::read(&it.path).unwrap(), body);
        assert!(!it.part_path().exists());
        drop(m);
        assert_eq!(server.join().unwrap(), ["0", "70000"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
