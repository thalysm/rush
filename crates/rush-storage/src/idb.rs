//! Motor do IndexedDB (lado do navegador).
//!
//! A página (renderer) mantém os objetos da API (`IDBDatabase`,
//! `IDBTransaction`, pedidos, cursores) e manda as operações para cá; aqui
//! ficam os dados e as regras que valem entre abas e processos:
//!
//! - **conexões e versões**: `open` com versão maior dispara `versionchange`
//!   nas outras conexões (de qualquer aba), espera o reconhecimento de cada
//!   uma e, se alguma continua aberta, avisa `blocked` a quem pediu; com
//!   todas fechadas, abre a transação de atualização;
//! - **agendamento**: uma transação só começa quando nenhuma criada antes, com
//!   escopo em comum, ainda está viva, a não ser que as duas sejam só de
//!   leitura; pedidos que chegam antes esperam na fila dela;
//! - **atomicidade**: escritas guardam como desfazer (registros e
//!   geradores); a de atualização guarda uma cópia do banco. Abortar
//!   desfaz; confirmar grava um quadro no log (ver `log.rs`);
//! - **índices** (`unique`, `multiEntry`) e **cursores** nas quatro direções;
//! - **cota** por origem, conferida na confirmação.
//!
//! As chaves chegam codificadas (`key.rs`); os valores são o clone
//! estruturado serializado pela página, opacos aqui.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;

use rush_ipc::PVal;

use crate::key::{self, KeyRange};
use crate::log::{self, Rd, W};
use crate::{ClientId, Out, Reply};

/// Maior chave que o gerador produz (2^53).
const MAX_GENERATED: f64 = 9_007_199_254_740_992.0;

type Res = Result<PVal, String>;

fn err(name: &str, msg: &str) -> String {
    format!("{name}: {msg}")
}

#[derive(Clone, Debug)]
pub(crate) struct Record {
    pub value: Arc<[u8]>,
    /// Chaves de índice por id de índice (calculadas pela página).
    pub ikeys: Vec<(u32, Vec<Vec<u8>>)>,
}

impl Record {
    fn size(&self, pk: &[u8]) -> i64 {
        let ik: usize = self
            .ikeys
            .iter()
            .map(|(_, ks)| ks.iter().map(|k| k.len() + pk.len()).sum::<usize>())
            .sum();
        (pk.len() + self.value.len() + ik + 16) as i64
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Index {
    pub id: u32,
    pub name: String,
    pub key_path: PVal,
    pub unique: bool,
    pub multi: bool,
    pub entries: BTreeSet<(Vec<u8>, Vec<u8>)>,
}

#[derive(Clone, Debug)]
pub(crate) struct Store {
    pub id: u32,
    pub name: String,
    pub key_path: PVal,
    pub auto_inc: bool,
    pub gen: f64,
    pub records: BTreeMap<Vec<u8>, Record>,
    pub indexes: BTreeMap<u32, Index>,
}

impl Store {
    fn index_named(&self, name: &str) -> Option<u32> {
        self.indexes.values().find(|i| i.name == name).map(|i| i.id)
    }

    fn unlink(&mut self, pk: &[u8], rec: &Record) {
        for (iid, ks) in &rec.ikeys {
            if let Some(ix) = self.indexes.get_mut(iid) {
                for k in ks {
                    ix.entries.remove(&(k.clone(), pk.to_vec()));
                }
            }
        }
    }

    fn link(&mut self, pk: &[u8], rec: &Record) {
        for (iid, ks) in &rec.ikeys {
            if let Some(ix) = self.indexes.get_mut(iid) {
                for k in ks {
                    ix.entries.insert((k.clone(), pk.to_vec()));
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Database {
    pub name: String,
    pub version: f64,
    pub next_id: u32,
    pub stores: BTreeMap<u32, Store>,
    /// Tamanho do arquivo de log e bytes vivos (para compactar).
    pub file_len: u64,
    pub bytes: i64,
}

impl Database {
    fn new(name: &str) -> Database {
        Database {
            name: name.to_string(),
            version: 0.0,
            next_id: 1,
            stores: BTreeMap::new(),
            file_len: 0,
            bytes: 0,
        }
    }

    fn store_named(&self, name: &str) -> Option<u32> {
        self.stores.values().find(|s| s.name == name).map(|s| s.id)
    }

    /// Esquema para a página: `[[nome, keyPath, autoInc, [[índice, keyPath, unique, multi]...]]...]`.
    fn meta(&self) -> PVal {
        PVal::list(self.stores.values().map(|s| {
            PVal::list([
                s.name.as_str().into(),
                s.key_path.clone(),
                s.auto_inc.into(),
                PVal::list(s.indexes.values().map(|i| {
                    PVal::list([
                        i.name.as_str().into(),
                        i.key_path.clone(),
                        i.unique.into(),
                        i.multi.into(),
                    ])
                })),
            ])
        }))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    ReadOnly,
    ReadWrite,
    VersionChange,
}

enum Pending {
    Req(String, PVal, Reply),
    Commit(Reply),
}

enum Undo {
    Record {
        store: u32,
        pk: Vec<u8>,
        old: Option<Record>,
    },
    Gen {
        store: u32,
        old: f64,
    },
}

struct Tx {
    client: ClientId,
    jsid: u64,
    origin: String,
    db: String,
    conn: u64,
    mode: Mode,
    scope: Vec<String>,
    started: bool,
    queue: VecDeque<Pending>,
    undo: Vec<Undo>,
    /// Cópia do banco antes da atualização (`None` dentro: não existia).
    snapshot: Option<Option<Database>>,
    touched: BTreeSet<(u32, Vec<u8>)>,
    gens: BTreeSet<u32>,
    strict: bool,
    usage_delta: i64,
}

impl Tx {
    fn overlaps(&self, other: &Tx) -> bool {
        if self.origin != other.origin || self.db != other.db {
            return false;
        }
        if self.mode == Mode::VersionChange || other.mode == Mode::VersionChange {
            return true;
        }
        self.scope.iter().any(|s| other.scope.contains(s))
    }
}

struct Conn {
    client: ClientId,
    origin: String,
    db: String,
    close_pending: bool,
    /// Mandamos `versionchange` e ainda não houve reconhecimento.
    vc_pending: bool,
}

struct OpenReq {
    client: ClientId,
    req: u64,
    delete: bool,
    version: Option<f64>,
    reply: Option<Reply>,
    vc_sent: bool,
    blocked_sent: bool,
    /// Atualização em curso: (conexão, transação).
    in_progress: Option<(u64, u64)>,
}

#[derive(Default)]
struct OriginDbs {
    loaded: bool,
    dbs: HashMap<String, Database>,
}

/// Todos os bancos de todas as origens, com conexões e transações vivas.
pub(crate) struct Idb {
    root: Option<PathBuf>,
    origins: HashMap<String, OriginDbs>,
    conns: HashMap<u64, Conn>,
    next_conn: u64,
    txs: Vec<Tx>,
    opens: HashMap<(String, String), VecDeque<OpenReq>>,
}

fn arg_str(a: &PVal, i: usize) -> Result<String, String> {
    a.at(i)
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| err("TypeError", "argumento inválido"))
}

fn arg_key(a: &PVal, i: usize) -> Result<Option<Vec<u8>>, String> {
    match a.at(i) {
        PVal::Null => Ok(None),
        PVal::Bytes(b) if key::valid(b) => Ok(Some(b.clone())),
        _ => Err(err("DataError", "chave inválida")),
    }
}

fn arg_range(a: &PVal, i: usize) -> Result<KeyRange, String> {
    let r = a.at(i);
    if r.is_null() {
        return Ok(KeyRange::all());
    }
    Ok(KeyRange {
        lower: arg_key(r, 0)?,
        upper: arg_key(r, 1)?,
        lower_open: r.at(2).as_bool().unwrap_or(false),
        upper_open: r.at(3).as_bool().unwrap_or(false),
    })
}

fn key_path_ok(p: &PVal) -> bool {
    match p {
        PVal::Null | PVal::Str(_) => true,
        PVal::List(l) => !l.is_empty() && l.iter().all(|x| x.as_str().is_some()),
        _ => false,
    }
}

impl Idb {
    pub fn new(root: Option<PathBuf>) -> Idb {
        Idb {
            root,
            origins: HashMap::new(),
            conns: HashMap::new(),
            next_conn: 1,
            txs: Vec::new(),
            opens: HashMap::new(),
        }
    }

    fn origin_dir(&self, origin: &str) -> Option<PathBuf> {
        self.root
            .as_ref()
            .map(|r| r.join("idb").join(log::hash_name(origin)))
    }

    fn db_file(&self, origin: &str, name: &str) -> Option<PathBuf> {
        self.origin_dir(origin)
            .map(|d| d.join(format!("{}.rlog", log::hash_name(name))))
    }

    fn ensure_loaded(&mut self, origin: &str) {
        if self.origins.get(origin).is_some_and(|o| o.loaded) {
            return;
        }
        let mut dbs = HashMap::new();
        if let Some(dir) = self.origin_dir(origin) {
            if let Ok(rd) = std::fs::read_dir(&dir) {
                for e in rd.flatten() {
                    let p = e.path();
                    if p.extension().and_then(|x| x.to_str()) != Some("rlog") {
                        continue;
                    }
                    if let Ok((frames, len)) = log::read_frames(&p) {
                        if let Some(mut db) = replay(&frames) {
                            db.file_len = len;
                            dbs.insert(db.name.clone(), db);
                        }
                    }
                }
            }
        }
        let o = self.origins.entry(origin.to_string()).or_default();
        o.loaded = true;
        o.dbs = dbs;
    }

    /// Bytes usados pelos bancos da origem.
    /// Bancos, versões, lojas e as primeiras chaves (JSON).
    pub fn inspect(&mut self, origin: &str) -> String {
        self.ensure_loaded(origin);
        let Some(o) = self.origins.get(origin) else {
            return "[]".into();
        };
        let mut names: Vec<&String> = o.dbs.keys().collect();
        names.sort();
        let mut out = String::from("[");
        for (i, name) in names.into_iter().enumerate() {
            let db = &o.dbs[name];
            if i > 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "{{\"name\":{},\"version\":{},\"stores\":[",
                crate::json_str(&db.name),
                db.version
            ));
            for (j, st) in db.stores.values().enumerate() {
                if j > 0 {
                    out.push(',');
                }
                out.push_str(&format!(
                    "{{\"name\":{},\"keyPath\":{},\"count\":{},\"indexes\":[{}],\"records\":[",
                    crate::json_str(&st.name),
                    crate::json_str(&format!("{:?}", st.key_path)),
                    st.records.len(),
                    st.indexes
                        .values()
                        .map(|x| crate::json_str(&x.name))
                        .collect::<Vec<_>>()
                        .join(",")
                ));
                for (k, (key, rec)) in st.records.iter().take(100).enumerate() {
                    if k > 0 {
                        out.push(',');
                    }
                    out.push_str(&format!(
                        "[{},{}]",
                        crate::json_str(&crate::key::describe(key)),
                        rec.value.len()
                    ));
                }
                out.push_str("]}");
            }
            out.push_str("]}");
        }
        out.push(']');
        out
    }

    pub fn usage(&mut self, origin: &str) -> u64 {
        self.ensure_loaded(origin);
        self.origins
            .get(origin)
            .map_or(0, |o| o.dbs.values().map(|d| d.bytes.max(0) as u64).sum())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn call(
        &mut self,
        client: ClientId,
        origin: &str,
        method: &str,
        args: PVal,
        reply: Reply,
        quota_left: i64,
        out: &mut Out,
    ) {
        match method {
            "idb.open" | "idb.delete" => {
                let name = match arg_str(&args, 0) {
                    Ok(n) => n,
                    Err(e) => return out.reply(reply, Err(e)),
                };
                let delete = method == "idb.delete";
                let version = if delete {
                    None
                } else {
                    match args.at(1) {
                        PVal::Null => None,
                        PVal::Num(v) if v.is_finite() && *v >= 1.0 && *v <= MAX_GENERATED => {
                            Some(v.floor())
                        }
                        _ => return out.reply(reply, Err(err("TypeError", "versão inválida"))),
                    }
                };
                let req = args.at(2).as_num().unwrap_or(0.0) as u64;
                let key = (origin.to_string(), name.clone());
                self.opens.entry(key).or_default().push_back(OpenReq {
                    client,
                    req,
                    delete,
                    version,
                    reply: Some(reply),
                    vc_sent: false,
                    blocked_sent: false,
                    in_progress: None,
                });
                self.process_opens(origin, &name, out);
            }
            "idb.databases" => {
                self.ensure_loaded(origin);
                let list = self
                    .origins
                    .get(origin)
                    .map(|o| {
                        let mut v: Vec<&Database> =
                            o.dbs.values().filter(|d| d.version >= 1.0).collect();
                        v.sort_by(|a, b| a.name.cmp(&b.name));
                        PVal::list(
                            v.into_iter()
                                .map(|d| PVal::list([d.name.as_str().into(), d.version.into()])),
                        )
                    })
                    .unwrap_or(PVal::List(Vec::new()));
                out.reply(reply, Ok(list));
            }
            "idb.close" => {
                let id = args.at(0).as_num().unwrap_or(0.0) as u64;
                if let Some(c) = self.conns.get_mut(&id).filter(|c| c.client == client) {
                    c.close_pending = true;
                    c.vc_pending = false;
                }
                out.reply(reply, Ok(PVal::Null));
                self.finish_closes(out);
            }
            "idb.vcack" => {
                let id = args.at(0).as_num().unwrap_or(0.0) as u64;
                let mut db = None;
                if let Some(c) = self.conns.get_mut(&id).filter(|c| c.client == client) {
                    c.vc_pending = false;
                    db = Some((c.origin.clone(), c.db.clone()));
                }
                out.reply(reply, Ok(PVal::Null));
                if let Some((o, n)) = db {
                    self.process_opens(&o, &n, out);
                }
            }
            "idb.begin" => {
                let r = self.begin(client, origin, &args);
                let ok = r.is_ok();
                out.reply(reply, r);
                if ok {
                    self.schedule(quota_left, out);
                }
            }
            "idb.req" | "idb.commit" => {
                let jsid = args.at(0).as_num().unwrap_or(-1.0) as u64;
                let Some(ti) = self.tx_index(client, jsid) else {
                    return out.reply(
                        reply,
                        Err(err("TransactionInactiveError", "a transação terminou")),
                    );
                };
                let p = if method == "idb.commit" {
                    Pending::Commit(reply)
                } else {
                    let op = match arg_str(&args, 1) {
                        Ok(o) => o,
                        Err(e) => return out.reply(reply, Err(e)),
                    };
                    let rest =
                        PVal::List(args.as_list().map(|l| l[2..].to_vec()).unwrap_or_default());
                    Pending::Req(op, rest, reply)
                };
                self.txs[ti].queue.push_back(p);
                self.run_tx(ti, quota_left, out);
            }
            "idb.abort" => {
                let jsid = args.at(0).as_num().unwrap_or(-1.0) as u64;
                if let Some(ti) = self.tx_index(client, jsid) {
                    self.abort_tx(ti, "AbortError: a transação foi abortada", out);
                }
                out.reply(reply, Ok(PVal::Null));
            }
            _ => out.reply(reply, Err(err("NotSupportedError", "método desconhecido"))),
        }
    }

    fn tx_index(&self, client: ClientId, jsid: u64) -> Option<usize> {
        self.txs
            .iter()
            .position(|t| t.client == client && t.jsid == jsid)
    }

    fn begin(&mut self, client: ClientId, origin: &str, args: &PVal) -> Res {
        let conn = args.at(0).as_num().unwrap_or(0.0) as u64;
        let jsid = args.at(1).as_num().unwrap_or(-1.0) as u64;
        let mode = match args.at(2).as_str() {
            Some("readonly") => Mode::ReadOnly,
            Some("readwrite") => Mode::ReadWrite,
            _ => return Err(err("TypeError", "modo inválido")),
        };
        let Some(c) = self.conns.get(&conn).filter(|c| c.client == client) else {
            return Err(err("InvalidStateError", "a conexão está fechada"));
        };
        if c.close_pending || c.origin != origin {
            return Err(err("InvalidStateError", "a conexão está fechada"));
        }
        let scope: Vec<String> = args
            .at(3)
            .as_list()
            .unwrap_or(&[])
            .iter()
            .filter_map(|s| s.as_str().map(str::to_string))
            .collect();
        let db = c.db.clone();
        let exists = self
            .origins
            .get(origin)
            .and_then(|o| o.dbs.get(&db))
            .is_some_and(|d| scope.iter().all(|s| d.store_named(s).is_some()));
        if !exists || scope.is_empty() {
            return Err(err("NotFoundError", "depósito de objetos não encontrado"));
        }
        if self.tx_index(client, jsid).is_some() {
            return Err(err("InvalidStateError", "transação repetida"));
        }
        self.txs.push(Tx {
            client,
            jsid,
            origin: origin.to_string(),
            db,
            conn,
            mode,
            scope,
            started: false,
            queue: VecDeque::new(),
            undo: Vec::new(),
            snapshot: None,
            touched: BTreeSet::new(),
            gens: BTreeSet::new(),
            strict: args.at(4).as_str() == Some("strict"),
            usage_delta: 0,
        });
        Ok(PVal::Null)
    }

    /// Começa as transações que podem começar (ordem de criação).
    fn schedule(&mut self, quota_left: i64, out: &mut Out) {
        let mut i = 0;
        while i < self.txs.len() {
            if !self.txs[i].started {
                let t = &self.txs[i];
                let blocked = self.txs[..i].iter().any(|e| {
                    e.overlaps(t) && !(e.mode == Mode::ReadOnly && t.mode == Mode::ReadOnly)
                });
                if !blocked {
                    self.txs[i].started = true;
                    let before = self.txs.len();
                    self.run_tx(i, quota_left, out);
                    if self.txs.len() < before {
                        // Terminou e saiu da lista: recomeça (outras podem ter liberado).
                        i = 0;
                        continue;
                    }
                }
            }
            i += 1;
        }
    }

    /// Roda a fila de uma transação já começada.
    fn run_tx(&mut self, ti: usize, quota_left: i64, out: &mut Out) {
        if !self.txs[ti].started {
            return;
        }
        while let Some(p) = self.txs[ti].queue.pop_front() {
            match p {
                Pending::Req(op, args, reply) => {
                    let r = self.exec(ti, &op, &args);
                    out.reply(reply, r);
                }
                Pending::Commit(reply) => {
                    let r = self.commit_tx(ti, quota_left, out);
                    out.reply(reply, r);
                    return;
                }
            }
        }
    }

    fn exec(&mut self, ti: usize, op: &str, a: &PVal) -> Res {
        let (origin, dbname) = (self.txs[ti].origin.clone(), self.txs[ti].db.clone());
        let Some(db) = self
            .origins
            .get_mut(&origin)
            .and_then(|o| o.dbs.get_mut(&dbname))
        else {
            return Err(err("InvalidStateError", "o banco não existe"));
        };
        let tx = &mut self.txs[ti];
        exec_op(db, tx, op, a)
    }

    fn commit_tx(&mut self, ti: usize, quota_left: i64, out: &mut Out) -> Res {
        let delta = self.txs[ti].usage_delta;
        if delta > 0 && delta > quota_left {
            self.abort_tx(
                ti,
                "QuotaExceededError: a cota de armazenamento acabou",
                out,
            );
            return Err(err("QuotaExceededError", "a cota de armazenamento acabou"));
        }
        let tx = self.txs.remove(ti);
        let file = self.db_file(&tx.origin, &tx.db);
        let mut io_err = None;
        if let Some(db) = self
            .origins
            .get_mut(&tx.origin)
            .and_then(|o| o.dbs.get_mut(&tx.db))
        {
            if let Some(path) = file {
                let schema = tx.mode == Mode::VersionChange;
                if schema || !tx.touched.is_empty() || !tx.gens.is_empty() {
                    let body = encode_commit(db, schema, &tx.touched, &tx.gens);
                    match log::append_frame(&path, &body, tx.strict) {
                        Ok(len) => db.file_len = len,
                        Err(e) => io_err = Some(e.to_string()),
                    }
                    if io_err.is_none()
                        && db.file_len > (1 << 20)
                        && db.file_len as i64 > db.bytes * 3
                    {
                        let all = encode_full(db);
                        if let Ok(len) = log::rewrite(&path, &[all]) {
                            db.file_len = len;
                        }
                    }
                }
            }
        }
        if let Some(e) = io_err {
            // Não chegou ao disco: desfaz na memória e avisa.
            let mut tx = tx;
            self.undo(&mut tx);
            self.after_tx_end(&tx, false, out);
            return Err(err("UnknownError", &format!("falha ao gravar: {e}")));
        }
        self.after_tx_end(&tx, true, out);
        Ok(PVal::Null)
    }

    fn undo(&mut self, tx: &mut Tx) {
        let Some(o) = self.origins.get_mut(&tx.origin) else {
            return;
        };
        if let Some(snap) = tx.snapshot.take() {
            match snap {
                Some(db) => {
                    o.dbs.insert(tx.db.clone(), db);
                }
                None => {
                    o.dbs.remove(&tx.db);
                }
            }
            return;
        }
        let Some(db) = o.dbs.get_mut(&tx.db) else {
            return;
        };
        while let Some(u) = tx.undo.pop() {
            match u {
                Undo::Record { store, pk, old } => {
                    if let Some(s) = db.stores.get_mut(&store) {
                        if let Some(cur) = s.records.remove(&pk) {
                            s.unlink(&pk, &cur);
                        }
                        if let Some(rec) = old {
                            s.link(&pk, &rec);
                            s.records.insert(pk, rec);
                        }
                    }
                }
                Undo::Gen { store, old } => {
                    if let Some(s) = db.stores.get_mut(&store) {
                        s.gen = old;
                    }
                }
            }
        }
        db.bytes -= tx.usage_delta;
    }

    fn abort_tx(&mut self, ti: usize, why: &str, out: &mut Out) {
        let mut tx = self.txs.remove(ti);
        self.undo(&mut tx);
        for p in tx.queue.drain(..) {
            match p {
                Pending::Req(_, _, r) | Pending::Commit(r) => out.reply(r, Err(why.to_string())),
            }
        }
        self.after_tx_end(&tx, false, out);
    }

    fn after_tx_end(&mut self, tx: &Tx, committed: bool, out: &mut Out) {
        if tx.mode == Mode::VersionChange {
            let key = (tx.origin.clone(), tx.db.clone());
            if let Some(q) = self.opens.get_mut(&key) {
                if q.front()
                    .is_some_and(|h| h.in_progress.is_some_and(|(_, t)| t == tx.jsid))
                {
                    q.pop_front();
                }
            }
            if !committed {
                // Atualização abortada: a conexão nasce e morre fechada.
                self.conns.remove(&tx.conn);
            }
        }
        self.finish_closes(out);
        self.schedule(i64::MAX, out);
        self.process_opens(&tx.origin.clone(), &tx.db.clone(), out);
    }

    /// Conexões com fechamento pendente e sem transações vivas fecham de vez.
    fn finish_closes(&mut self, out: &mut Out) {
        let done: Vec<u64> = self
            .conns
            .iter()
            .filter(|(id, c)| c.close_pending && !self.txs.iter().any(|t| t.conn == **id))
            .map(|(id, _)| *id)
            .collect();
        let mut dbs = Vec::new();
        for id in done {
            if let Some(c) = self.conns.remove(&id) {
                dbs.push((c.origin, c.db));
            }
        }
        dbs.sort();
        dbs.dedup();
        for (o, n) in dbs {
            self.process_opens(&o, &n, out);
        }
    }

    fn process_opens(&mut self, origin: &str, name: &str, out: &mut Out) {
        let key = (origin.to_string(), name.to_string());
        self.ensure_loaded(origin);
        // Um pedido por chamada; os seguintes esperam o fim deste.
        #[allow(clippy::never_loop)]
        while let Some(head) = self.opens.get(&key).and_then(|q| q.front()) {
            if head.in_progress.is_some() {
                break;
            }
            let others: Vec<u64> = self
                .conns
                .iter()
                .filter(|(_, c)| c.origin == origin && c.db == name && !c.close_pending)
                .map(|(id, _)| *id)
                .collect();
            let cur = self
                .origins
                .get(origin)
                .and_then(|o| o.dbs.get(name))
                .map(|d| d.version);
            let (delete, version, client, req) = (head.delete, head.version, head.client, head.req);
            if !delete {
                if let (Some(v), Some(c)) = (version, cur) {
                    if v < c {
                        let mut h = self
                            .opens
                            .get_mut(&key)
                            .and_then(|q| q.pop_front())
                            .expect("cabeça");
                        if let Some(r) = h.reply.take() {
                            out.reply(
                                r,
                                Err(err("VersionError", "a versão pedida é menor que a atual")),
                            );
                        }
                        continue;
                    }
                }
            }
            let target = version.unwrap_or(cur.unwrap_or(1.0));
            if !delete && cur == Some(target) {
                let id = self.new_conn(client, origin, name);
                let meta = self.origins[origin].dbs[name].meta();
                let mut h = self
                    .opens
                    .get_mut(&key)
                    .and_then(|q| q.pop_front())
                    .expect("cabeça");
                if let Some(r) = h.reply.take() {
                    out.reply(
                        r,
                        Ok(PVal::list([
                            (id as f64).into(),
                            target.into(),
                            false.into(),
                            0.0.into(),
                            meta,
                        ])),
                    );
                }
                continue;
            }
            if !others.is_empty() {
                let h = self
                    .opens
                    .get_mut(&key)
                    .and_then(|q| q.front_mut())
                    .expect("cabeça");
                if !h.vc_sent {
                    h.vc_sent = true;
                    let old = cur.unwrap_or(0.0);
                    let newv = if delete { PVal::Null } else { target.into() };
                    for id in &others {
                        if let Some(c) = self.conns.get_mut(id) {
                            c.vc_pending = true;
                            out.event(
                                c.client,
                                "idb.versionchange",
                                PVal::list([(*id as f64).into(), old.into(), newv.clone()]),
                            );
                        }
                    }
                    break;
                }
                let waiting = others
                    .iter()
                    .any(|id| self.conns.get(id).is_some_and(|c| c.vc_pending));
                let h = self
                    .opens
                    .get_mut(&key)
                    .and_then(|q| q.front_mut())
                    .expect("cabeça");
                if !waiting && !h.blocked_sent {
                    h.blocked_sent = true;
                    let newv = if delete { PVal::Null } else { target.into() };
                    out.event(
                        client,
                        "idb.blocked",
                        PVal::list([(req as f64).into(), cur.unwrap_or(0.0).into(), newv]),
                    );
                }
                break;
            }
            if delete {
                let old = cur.unwrap_or(0.0);
                if let Some(o) = self.origins.get_mut(origin) {
                    o.dbs.remove(name);
                }
                if let Some(p) = self.db_file(origin, name) {
                    let _ = std::fs::remove_file(p);
                }
                let mut h = self
                    .opens
                    .get_mut(&key)
                    .and_then(|q| q.pop_front())
                    .expect("cabeça");
                if let Some(r) = h.reply.take() {
                    out.reply(r, Ok(old.into()));
                }
                continue;
            }
            // Atualização: transação `versionchange` com cópia para desfazer.
            let o = self.origins.entry(origin.to_string()).or_default();
            let snapshot = o.dbs.get(name).cloned();
            let db = o
                .dbs
                .entry(name.to_string())
                .or_insert_with(|| Database::new(name));
            let old = db.version;
            db.version = target;
            let meta = db.meta();
            let id = self.new_conn(client, origin, name);
            self.txs.push(Tx {
                client,
                jsid: req,
                origin: origin.to_string(),
                db: name.to_string(),
                conn: id,
                mode: Mode::VersionChange,
                scope: Vec::new(),
                started: true,
                queue: VecDeque::new(),
                undo: Vec::new(),
                snapshot: Some(snapshot),
                touched: BTreeSet::new(),
                gens: BTreeSet::new(),
                strict: true,
                usage_delta: 0,
            });
            let h = self
                .opens
                .get_mut(&key)
                .and_then(|q| q.front_mut())
                .expect("cabeça");
            h.in_progress = Some((id, req));
            if let Some(r) = h.reply.take() {
                out.reply(
                    r,
                    Ok(PVal::list([
                        (id as f64).into(),
                        target.into(),
                        true.into(),
                        old.into(),
                        meta,
                    ])),
                );
            }
            break;
        }
        if self.opens.get(&key).is_some_and(|q| q.is_empty()) {
            self.opens.remove(&key);
        }
    }

    fn new_conn(&mut self, client: ClientId, origin: &str, name: &str) -> u64 {
        let id = self.next_conn;
        self.next_conn += 1;
        self.conns.insert(
            id,
            Conn {
                client,
                origin: origin.to_string(),
                db: name.to_string(),
                close_pending: false,
                vc_pending: false,
            },
        );
        id
    }

    /// O documento do cliente foi embora: aborta o que estava em curso e
    /// fecha as conexões dele.
    pub fn detach(&mut self, client: ClientId, out: &mut Out) {
        while let Some(ti) = self.txs.iter().position(|t| t.client == client) {
            self.abort_tx(ti, "AbortError: o documento foi fechado", out);
        }
        let keys: Vec<(String, String)> = self.opens.keys().cloned().collect();
        for k in &keys {
            if let Some(q) = self.opens.get_mut(k) {
                q.retain(|o| o.client != client || o.in_progress.is_some());
            }
        }
        let mine: Vec<u64> = self
            .conns
            .iter()
            .filter(|(_, c)| c.client == client)
            .map(|(id, _)| *id)
            .collect();
        for id in mine {
            if let Some(c) = self.conns.get_mut(&id) {
                c.close_pending = true;
                c.vc_pending = false;
            }
        }
        self.finish_closes(out);
        for (o, n) in keys {
            self.process_opens(&o, &n, out);
        }
    }

    /// Apaga tudo de uma origem (limpar dados do site).
    pub fn clear_origin(&mut self, origin: &str) {
        self.origins.remove(origin);
        if let Some(dir) = self.origin_dir(origin) {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

// ------------------------------------------------------------ operações

fn store_mut<'a>(db: &'a mut Database, tx: &Tx, name: &str) -> Result<&'a mut Store, String> {
    if tx.mode != Mode::VersionChange && !tx.scope.iter().any(|s| s == name) {
        return Err(err("NotFoundError", "o depósito não está no escopo"));
    }
    let id = db
        .store_named(name)
        .ok_or_else(|| err("NotFoundError", "depósito de objetos não encontrado"))?;
    Ok(db.stores.get_mut(&id).expect("depósito"))
}

fn need_write(tx: &Tx) -> Result<(), String> {
    if tx.mode == Mode::ReadOnly {
        Err(err("ReadOnlyError", "a transação é só de leitura"))
    } else {
        Ok(())
    }
}

fn need_upgrade(tx: &Tx) -> Result<(), String> {
    if tx.mode != Mode::VersionChange {
        Err(err("InvalidStateError", "só numa transação de atualização"))
    } else {
        Ok(())
    }
}

fn index_of(s: &Store, a: &PVal, i: usize) -> Result<Option<u32>, String> {
    match a.at(i) {
        PVal::Null => Ok(None),
        PVal::Str(n) => s
            .index_named(n)
            .map(Some)
            .ok_or_else(|| err("NotFoundError", "índice não encontrado")),
        _ => Err(err("TypeError", "índice inválido")),
    }
}

fn val(rec: &Record) -> PVal {
    PVal::Bytes(rec.value.to_vec())
}

/// Grava `rec` em `pk` guardando como desfazer.
fn write_record(db: &mut Database, tx: &mut Tx, sid: u32, pk: Vec<u8>, rec: Option<Record>) {
    let s = db.stores.get_mut(&sid).expect("depósito");
    let old = s.records.remove(&pk);
    let mut delta = 0i64;
    if let Some(o) = &old {
        s.unlink(&pk, o);
        delta -= o.size(&pk);
    }
    if let Some(r) = &rec {
        delta += r.size(&pk);
        s.link(&pk, r);
        s.records.insert(pk.clone(), r.clone());
    }
    db.bytes += delta;
    tx.usage_delta += delta;
    tx.touched.insert((sid, pk.clone()));
    if tx.snapshot.is_none() {
        tx.undo.push(Undo::Record {
            store: sid,
            pk,
            old,
        });
    }
}

fn set_gen(s: &mut Store, tx: &mut Tx, g: f64) {
    if tx.snapshot.is_none() {
        tx.undo.push(Undo::Gen {
            store: s.id,
            old: s.gen,
        });
    }
    s.gen = g;
    tx.gens.insert(s.id);
}

fn exec_op(db: &mut Database, tx: &mut Tx, op: &str, a: &PVal) -> Res {
    match op {
        // --------------------------------------------------- esquema
        "createStore" => {
            need_upgrade(tx)?;
            let name = arg_str(a, 0)?;
            if db.store_named(&name).is_some() {
                return Err(err(
                    "ConstraintError",
                    "já existe um depósito com esse nome",
                ));
            }
            let kp = a.at(1).clone();
            if !key_path_ok(&kp) {
                return Err(err("SyntaxError", "keyPath inválido"));
            }
            let id = db.next_id;
            db.next_id += 1;
            db.stores.insert(
                id,
                Store {
                    id,
                    name,
                    key_path: kp,
                    auto_inc: a.at(2).as_bool().unwrap_or(false),
                    gen: 1.0,
                    records: BTreeMap::new(),
                    indexes: BTreeMap::new(),
                },
            );
            Ok(PVal::Null)
        }
        "deleteStore" => {
            need_upgrade(tx)?;
            let id = db
                .store_named(&arg_str(a, 0)?)
                .ok_or_else(|| err("NotFoundError", "depósito não encontrado"))?;
            if let Some(s) = db.stores.remove(&id) {
                let freed: i64 = s.records.iter().map(|(k, r)| r.size(k)).sum();
                db.bytes -= freed;
                tx.usage_delta -= freed;
            }
            Ok(PVal::Null)
        }
        "renameStore" => {
            need_upgrade(tx)?;
            let (old, new) = (arg_str(a, 0)?, arg_str(a, 1)?);
            if old != new && db.store_named(&new).is_some() {
                return Err(err(
                    "ConstraintError",
                    "já existe um depósito com esse nome",
                ));
            }
            let id = db
                .store_named(&old)
                .ok_or_else(|| err("NotFoundError", "depósito não encontrado"))?;
            db.stores.get_mut(&id).expect("depósito").name = new;
            Ok(PVal::Null)
        }
        "createIndex" => {
            need_upgrade(tx)?;
            let id = db.next_id;
            let s = store_mut(db, tx, &arg_str(a, 0)?)?;
            let name = arg_str(a, 1)?;
            if s.index_named(&name).is_some() {
                return Err(err("ConstraintError", "já existe um índice com esse nome"));
            }
            let kp = a.at(2).clone();
            if !key_path_ok(&kp) || kp.is_null() {
                return Err(err("SyntaxError", "keyPath inválido"));
            }
            s.indexes.insert(
                id,
                Index {
                    id,
                    name,
                    key_path: kp,
                    unique: a.at(3).as_bool().unwrap_or(false),
                    multi: a.at(4).as_bool().unwrap_or(false),
                    entries: BTreeSet::new(),
                },
            );
            db.next_id += 1;
            Ok(PVal::Null)
        }
        "deleteIndex" => {
            need_upgrade(tx)?;
            let s = store_mut(db, tx, &arg_str(a, 0)?)?;
            let id = s
                .index_named(&arg_str(a, 1)?)
                .ok_or_else(|| err("NotFoundError", "índice não encontrado"))?;
            s.indexes.remove(&id);
            for r in s.records.values_mut() {
                r.ikeys.retain(|(i, _)| *i != id);
            }
            Ok(PVal::Null)
        }
        "renameIndex" => {
            need_upgrade(tx)?;
            let s = store_mut(db, tx, &arg_str(a, 0)?)?;
            let (old, new) = (arg_str(a, 1)?, arg_str(a, 2)?);
            if old != new && s.index_named(&new).is_some() {
                return Err(err("ConstraintError", "já existe um índice com esse nome"));
            }
            let id = s
                .index_named(&old)
                .ok_or_else(|| err("NotFoundError", "índice não encontrado"))?;
            s.indexes.get_mut(&id).expect("índice").name = new;
            Ok(PVal::Null)
        }
        // Chaves de um índice novo para os registros que já existiam
        // (calculadas pela página a partir dos valores).
        "populate" => {
            need_upgrade(tx)?;
            let sname = arg_str(a, 0)?;
            let sid = store_mut(db, tx, &sname)?.id;
            let iid = {
                let s = db.stores.get(&sid).expect("depósito");
                s.index_named(&arg_str(a, 1)?)
                    .ok_or_else(|| err("NotFoundError", "índice não encontrado"))?
            };
            let unique = db.stores[&sid].indexes[&iid].unique;
            for e in a.at(2).as_list().unwrap_or(&[]) {
                let Some(pk) = arg_key(e, 0)? else { continue };
                let mut ks = Vec::new();
                for k in e.at(1).as_list().unwrap_or(&[]) {
                    match k {
                        PVal::Bytes(b) if key::valid(b) => ks.push(b.clone()),
                        _ => return Err(err("DataError", "chave de índice inválida")),
                    }
                }
                let s = db.stores.get(&sid).expect("depósito");
                let Some(old) = s.records.get(&pk) else {
                    continue;
                };
                if unique {
                    for k in &ks {
                        let clash = s.indexes[&iid]
                            .entries
                            .range((k.clone(), Vec::new())..)
                            .take_while(|(ik, _)| ik == k)
                            .any(|(_, p)| *p != pk);
                        if clash {
                            return Err(err("ConstraintError", "o índice único já tem essa chave"));
                        }
                    }
                }
                let mut rec = old.clone();
                rec.ikeys.retain(|(i, _)| *i != iid);
                rec.ikeys.push((iid, ks));
                write_record(db, tx, sid, pk, Some(rec));
            }
            Ok(PVal::Null)
        }
        // --------------------------------------------------- dados
        "put" => {
            need_write(tx)?;
            let sid = store_mut(db, tx, &arg_str(a, 0)?)?.id;
            let mut value = a
                .at(2)
                .as_bytes()
                .ok_or_else(|| err("DataCloneError", "valor inválido"))?
                .to_vec();
            let no_overwrite = a.at(4).as_bool().unwrap_or(false);
            let s = db.stores.get_mut(&sid).expect("depósito");
            let pk = match arg_key(a, 1)? {
                Some(k) => {
                    if s.auto_inc {
                        if let Some(n) = key::decode_number(&k) {
                            if n >= s.gen {
                                let g = (n.floor() + 1.0).min(MAX_GENERATED + 1.0);
                                set_gen(s, tx, g);
                            }
                        }
                    }
                    k
                }
                None => {
                    if !s.auto_inc {
                        return Err(err("DataError", "o depósito precisa de uma chave"));
                    }
                    if s.gen > MAX_GENERATED {
                        return Err(err("ConstraintError", "o gerador de chaves acabou"));
                    }
                    let n = s.gen;
                    set_gen(s, tx, n + 1.0);
                    // Chave injetada no valor (depósito com keyPath): a página
                    // serializou um marcador no lugar.
                    // O valor vem empacotado: 1 + UTF-8 ou 2 + UTF-16LE.
                    if let Some(tok) = a.at(5).as_str() {
                        let utf16 = value.first() == Some(&2);
                        let enc = |t: &str| -> Vec<u8> {
                            if utf16 {
                                t.encode_utf16().flat_map(u16::to_le_bytes).collect()
                            } else {
                                t.as_bytes().to_vec()
                            }
                        };
                        let pat = enc(tok);
                        if !pat.is_empty() && value.len() > 1 {
                            if let Some(at) = value[1..]
                                .windows(pat.len())
                                .position(|w| w == pat.as_slice())
                            {
                                let at = at + 1;
                                value.splice(at..at + pat.len(), enc(&format!("{n}")));
                            }
                        }
                    }
                    key::encode_number(n)
                }
            };
            let s = db.stores.get(&sid).expect("depósito");
            if no_overwrite && s.records.contains_key(&pk) {
                return Err(err(
                    "ConstraintError",
                    "já existe um registro com essa chave",
                ));
            }
            let mut ikeys = Vec::new();
            for e in a.at(3).as_list().unwrap_or(&[]) {
                let iname = arg_str(e, 0)?;
                let Some(iid) = s.index_named(&iname) else {
                    continue;
                };
                let mut ks = Vec::new();
                for k in e.at(1).as_list().unwrap_or(&[]) {
                    match k {
                        PVal::Bytes(b) if key::valid(b) => ks.push(b.clone()),
                        _ => return Err(err("DataError", "chave de índice inválida")),
                    }
                }
                let ix = &s.indexes[&iid];
                if ix.unique {
                    for k in &ks {
                        let clash = ix
                            .entries
                            .range((k.clone(), Vec::new())..)
                            .take_while(|(ik, _)| ik == k)
                            .any(|(_, p)| *p != pk);
                        if clash {
                            return Err(err("ConstraintError", "o índice único já tem essa chave"));
                        }
                    }
                }
                ks.sort();
                ks.dedup();
                ikeys.push((iid, ks));
            }
            let rec = Record {
                value: Arc::from(value.into_boxed_slice()),
                ikeys,
            };
            write_record(db, tx, sid, pk.clone(), Some(rec));
            Ok(PVal::Bytes(pk))
        }
        "delete" => {
            need_write(tx)?;
            let sid = store_mut(db, tx, &arg_str(a, 0)?)?.id;
            let range = arg_range(a, 1)?;
            let keys: Vec<Vec<u8>> = if range.is_empty() {
                Vec::new()
            } else {
                db.stores[&sid]
                    .records
                    .range(range.bounds())
                    .map(|(k, _)| k.clone())
                    .collect()
            };
            for k in keys {
                write_record(db, tx, sid, k, None);
            }
            Ok(PVal::Null)
        }
        "clear" => {
            need_write(tx)?;
            let sid = store_mut(db, tx, &arg_str(a, 0)?)?.id;
            let keys: Vec<Vec<u8>> = db.stores[&sid].records.keys().cloned().collect();
            for k in keys {
                write_record(db, tx, sid, k, None);
            }
            Ok(PVal::Null)
        }
        "get" | "getKey" | "getAll" | "getAllKeys" | "count" => {
            let sid = store_mut(db, tx, &arg_str(a, 0)?)?.id;
            let s = &db.stores[&sid];
            let ix = index_of(s, a, 1)?;
            let range = arg_range(a, 2)?;
            let limit = match a.at(3).as_num() {
                Some(n) if n >= 1.0 => n as usize,
                _ => usize::MAX,
            };
            let single = op == "get" || op == "getKey";
            let limit = if single { 1 } else { limit };
            // getAll/getAllKeys com direção (IndexedDB 3.0): `prev*` lê tudo
            // e inverte; `*unique` fica com o primeiro registro de cada chave.
            let dir = if single || op == "count" {
                "next"
            } else {
                a.at(4).as_str().unwrap_or("next")
            };
            let reverse = dir.starts_with("prev");
            let unique = dir.ends_with("unique");
            let take = if reverse { usize::MAX } else { limit };
            // (chave do índice ou primária, primária, registro)
            let mut hits: Vec<(&Vec<u8>, &Record)> = Vec::new();
            if !range.is_empty() {
                match ix {
                    None => {
                        for (k, r) in s.records.range(range.bounds()) {
                            if hits.len() >= take {
                                break;
                            }
                            hits.push((k, r));
                        }
                    }
                    Some(iid) => {
                        let start = match &range.lower {
                            Some(l) => (l.clone(), Vec::new()),
                            None => (Vec::new(), Vec::new()),
                        };
                        let mut last: Option<&Vec<u8>> = None;
                        for (ik, pk) in s.indexes[&iid].entries.range(start..) {
                            if hits.len() >= take {
                                break;
                            }
                            if let Some(u) = &range.upper {
                                if ik > u || (range.upper_open && ik == u) {
                                    break;
                                }
                            }
                            if !range.contains(ik) {
                                continue;
                            }
                            if unique && last == Some(ik) {
                                continue;
                            }
                            last = Some(ik);
                            if let Some((pk, r)) = s.records.get_key_value(pk) {
                                hits.push((pk, r));
                            }
                        }
                    }
                }
            }
            if reverse {
                hits.reverse();
                hits.truncate(limit);
            }
            Ok(match op {
                "get" => hits.first().map_or(PVal::Null, |(_, r)| val(r)),
                "getKey" => hits
                    .first()
                    .map_or(PVal::Null, |(k, _)| PVal::Bytes((*k).clone())),
                "getAll" => PVal::list(hits.iter().map(|(_, r)| val(r))),
                "getAllKeys" => PVal::list(hits.iter().map(|(k, _)| PVal::Bytes((*k).clone()))),
                _ => (hits.len() as f64).into(),
            })
        }
        "cursor" => cursor(db, tx, a),
        _ => Err(err("NotSupportedError", "operação desconhecida")),
    }
}

/// Um passo de cursor, sem estado aqui: a página manda a posição atual
/// (`pos`, `posPk`), o alvo de `continue(key)`/`continuePrimaryKey` e quantos
/// avançar. Devolve `[chave, primária, valor|null]` ou `null` no fim.
fn cursor(db: &mut Database, tx: &Tx, a: &PVal) -> Res {
    let sid = store_mut(db, tx, &arg_str(a, 0)?)?.id;
    let s = &db.stores[&sid];
    let ix = index_of(s, a, 1)?;
    let range = arg_range(a, 2)?;
    let dir = a.at(3).as_str().unwrap_or("next").to_string();
    let keys_only = a.at(4).as_bool().unwrap_or(false);
    let mut pos = arg_key(a, 5)?;
    let mut pos_pk = arg_key(a, 6)?;
    let target = arg_key(a, 7)?;
    let target_pk = arg_key(a, 8)?;
    let count = a.at(9).as_num().filter(|n| *n >= 1.0).unwrap_or(1.0) as u64;
    let fwd = dir == "next" || dir == "nextunique";
    let unique = dir.ends_with("unique");
    if range.is_empty() {
        return Ok(PVal::Null);
    }
    let mut found: Option<(Vec<u8>, Vec<u8>)> = None;
    for step in 0..count {
        let (t, tpk) = if step == 0 {
            (target.as_ref(), target_pk.as_ref())
        } else {
            (None, None)
        };
        // Ponto de partida: o mais apertado entre faixa, posição e alvo (o
        // filtro `ok` cuida das bordas abertas).
        let lows = [range.lower.as_ref(), pos.as_ref(), t];
        let highs = [range.upper.as_ref(), pos.as_ref(), t];
        let lo: Vec<u8> = lows
            .iter()
            .flatten()
            .max()
            .map(|k| k.to_vec())
            .unwrap_or_default();
        let hi: Option<Vec<u8>> = highs.iter().flatten().min().map(|k| k.to_vec());
        found = match ix {
            None => {
                let ok = |k: &Vec<u8>| -> bool {
                    range.contains(k)
                        && pos
                            .as_ref()
                            .map_or(true, |p| if fwd { k > p } else { k < p })
                        && t.map_or(true, |t| if fwd { k >= t } else { k <= t })
                };
                let hit = if fwd {
                    s.records.range(lo..).map(|(k, _)| k).find(|k| ok(k))
                } else {
                    match &hi {
                        Some(h) => s
                            .records
                            .range(..=h.clone())
                            .rev()
                            .map(|(k, _)| k)
                            .find(|k| ok(k)),
                        None => s.records.keys().rev().find(|k| ok(k)),
                    }
                };
                hit.map(|k| (k.clone(), k.clone()))
            }
            Some(iid) => {
                let entries = &s.indexes[&iid].entries;
                let ok = |ik: &Vec<u8>, pk: &Vec<u8>| -> bool {
                    if !range.contains(ik) {
                        return false;
                    }
                    if let Some(p) = &pos {
                        let after = match (&pos_pk, unique) {
                            (Some(pp), false) => {
                                let c = (ik, pk).cmp(&(p, pp));
                                if fwd {
                                    c == std::cmp::Ordering::Greater
                                } else {
                                    c == std::cmp::Ordering::Less
                                }
                            }
                            _ => {
                                if fwd {
                                    ik > p
                                } else {
                                    ik < p
                                }
                            }
                        };
                        if !after {
                            return false;
                        }
                    }
                    if let Some(t) = t {
                        let pass = match tpk {
                            Some(tp) => {
                                let c = (ik, pk).cmp(&(t, tp));
                                if fwd {
                                    c != std::cmp::Ordering::Less
                                } else {
                                    c != std::cmp::Ordering::Greater
                                }
                            }
                            None => {
                                if fwd {
                                    ik >= t
                                } else {
                                    ik <= t
                                }
                            }
                        };
                        if !pass {
                            return false;
                        }
                    }
                    true
                };
                if fwd {
                    let mut last: Option<&Vec<u8>> = None;
                    entries
                        .range((lo, Vec::new())..)
                        .find(|(ik, pk)| {
                            // `nextunique`: só o primeiro de cada chave.
                            if unique && last == Some(ik) {
                                return false;
                            }
                            last = Some(ik);
                            ok(ik, pk)
                        })
                        .cloned()
                } else {
                    let hit = match &hi {
                        Some(h) => {
                            let mut succ = h.clone();
                            succ.push(0);
                            entries
                                .range(..(succ, Vec::new()))
                                .rev()
                                .find(|(ik, pk)| ok(ik, pk))
                                .cloned()
                        }
                        None => entries.iter().rev().find(|(ik, pk)| ok(ik, pk)).cloned(),
                    };
                    // `prevunique`: o primeiro registro (menor primária) da chave.
                    match (hit, unique) {
                        (Some((ik, _)), true) => {
                            entries.range((ik.clone(), Vec::new())..).next().cloned()
                        }
                        (h, _) => h,
                    }
                }
            }
        };
        match &found {
            Some((k, pk)) => {
                pos = Some(k.clone());
                pos_pk = Some(pk.clone());
            }
            None => break,
        }
    }
    Ok(match found {
        None => PVal::Null,
        Some((k, pk)) => {
            let v = if keys_only {
                PVal::Null
            } else {
                s.records.get(&pk).map_or(PVal::Null, val)
            };
            PVal::list([PVal::Bytes(k), PVal::Bytes(pk), v])
        }
    })
}

// ------------------------------------------------------- persistência

fn put_key_path(w: &mut W, p: &PVal) {
    match p {
        PVal::Str(s) => {
            w.u8(1);
            w.str(s);
        }
        PVal::List(l) => {
            w.u8(2);
            w.u32(l.len() as u32);
            for x in l {
                w.str(x.as_str().unwrap_or(""));
            }
        }
        _ => w.u8(0),
    }
}

fn get_key_path(r: &mut Rd) -> Option<PVal> {
    Some(match r.u8()? {
        0 => PVal::Null,
        1 => PVal::Str(r.str()?),
        2 => {
            let n = r.u32()? as usize;
            let mut l = Vec::with_capacity(n.min(64));
            for _ in 0..n {
                l.push(PVal::Str(r.str()?));
            }
            PVal::List(l)
        }
        _ => return None,
    })
}

fn put_schema(w: &mut W, db: &Database) {
    w.str(&db.name);
    w.f64(db.version);
    w.u32(db.next_id);
    w.u32(db.stores.len() as u32);
    for s in db.stores.values() {
        w.u32(s.id);
        w.str(&s.name);
        put_key_path(w, &s.key_path);
        w.bool(s.auto_inc);
        w.f64(s.gen);
        w.u32(s.indexes.len() as u32);
        for i in s.indexes.values() {
            w.u32(i.id);
            w.str(&i.name);
            put_key_path(w, &i.key_path);
            w.bool(i.unique);
            w.bool(i.multi);
        }
    }
}

fn put_record(w: &mut W, sid: u32, pk: &[u8], rec: Option<&Record>, live: &BTreeMap<u32, Index>) {
    w.u32(sid);
    w.bytes(pk);
    match rec {
        None => w.u8(0),
        Some(r) => {
            w.u8(1);
            w.bytes(&r.value);
            let iks: Vec<_> = r
                .ikeys
                .iter()
                .filter(|(i, _)| live.contains_key(i))
                .collect();
            w.u32(iks.len() as u32);
            for (i, ks) in iks {
                w.u32(*i);
                w.u32(ks.len() as u32);
                for k in ks {
                    w.bytes(k);
                }
            }
        }
    }
}

fn encode_commit(
    db: &Database,
    schema: bool,
    touched: &BTreeSet<(u32, Vec<u8>)>,
    gens: &BTreeSet<u32>,
) -> Vec<u8> {
    let mut w = W::default();
    w.bool(schema);
    if schema {
        put_schema(&mut w, db);
    } else {
        w.str(&db.name);
    }
    let live: Vec<_> = touched
        .iter()
        .filter(|(sid, _)| db.stores.contains_key(sid))
        .collect();
    w.u32(live.len() as u32);
    for (sid, pk) in live {
        let s = &db.stores[sid];
        put_record(&mut w, *sid, pk, s.records.get(pk), &s.indexes);
    }
    let gs: Vec<_> = gens.iter().filter_map(|g| db.stores.get(g)).collect();
    w.u32(gs.len() as u32);
    for s in gs {
        w.u32(s.id);
        w.f64(s.gen);
    }
    w.0
}

fn encode_full(db: &Database) -> Vec<u8> {
    let mut w = W::default();
    w.bool(true);
    put_schema(&mut w, db);
    let n: usize = db.stores.values().map(|s| s.records.len()).sum();
    w.u32(n as u32);
    for s in db.stores.values() {
        for (pk, r) in &s.records {
            put_record(&mut w, s.id, pk, Some(r), &s.indexes);
        }
    }
    w.u32(0);
    w.0
}

fn apply_frame(db: &mut Option<Database>, body: &[u8]) -> Option<()> {
    let mut r = Rd::new(body);
    if r.bool()? {
        let name = r.str()?;
        let version = r.f64()?;
        let next_id = r.u32()?;
        let n = r.u32()? as usize;
        let mut old = db.take().map(|d| d.stores).unwrap_or_default();
        let mut stores = BTreeMap::new();
        for _ in 0..n {
            let id = r.u32()?;
            let sname = r.str()?;
            let kp = get_key_path(&mut r)?;
            let auto_inc = r.bool()?;
            let gen = r.f64()?;
            let ni = r.u32()? as usize;
            let mut indexes = BTreeMap::new();
            for _ in 0..ni {
                let iid = r.u32()?;
                indexes.insert(
                    iid,
                    Index {
                        id: iid,
                        name: r.str()?,
                        key_path: get_key_path(&mut r)?,
                        unique: r.bool()?,
                        multi: r.bool()?,
                        entries: BTreeSet::new(),
                    },
                );
            }
            let records = old.remove(&id).map(|s| s.records).unwrap_or_default();
            stores.insert(
                id,
                Store {
                    id,
                    name: sname,
                    key_path: kp,
                    auto_inc,
                    gen,
                    records,
                    indexes,
                },
            );
        }
        *db = Some(Database {
            name,
            version,
            next_id,
            stores,
            file_len: 0,
            bytes: 0,
        });
    } else {
        let _name = r.str()?;
    }
    let d = db.as_mut()?;
    let n = r.u32()? as usize;
    for _ in 0..n {
        let sid = r.u32()?;
        let pk = r.bytes()?.to_vec();
        let rec = if r.u8()? == 1 {
            let value: Arc<[u8]> = Arc::from(r.bytes()?);
            let ni = r.u32()? as usize;
            let mut ikeys = Vec::with_capacity(ni.min(64));
            for _ in 0..ni {
                let iid = r.u32()?;
                let nk = r.u32()? as usize;
                let mut ks = Vec::with_capacity(nk.min(1024));
                for _ in 0..nk {
                    ks.push(r.bytes()?.to_vec());
                }
                ikeys.push((iid, ks));
            }
            Some(Record { value, ikeys })
        } else {
            None
        };
        if let Some(s) = d.stores.get_mut(&sid) {
            match rec {
                Some(rec) => {
                    s.records.insert(pk, rec);
                }
                None => {
                    s.records.remove(&pk);
                }
            }
        }
    }
    let ng = r.u32()? as usize;
    for _ in 0..ng {
        let sid = r.u32()?;
        let g = r.f64()?;
        if let Some(s) = d.stores.get_mut(&sid) {
            s.gen = g;
        }
    }
    Some(())
}

/// Reconstrói um banco a partir dos quadros do log.
fn replay(frames: &[Vec<u8>]) -> Option<Database> {
    let mut db = None;
    for f in frames {
        if apply_frame(&mut db, f).is_none() {
            break;
        }
    }
    let mut db = db?;
    let mut bytes = 0i64;
    for s in db.stores.values_mut() {
        let recs: Vec<(Vec<u8>, Record)> = s
            .records
            .iter()
            .map(|(k, r)| (k.clone(), r.clone()))
            .collect();
        for (pk, r) in recs {
            bytes += r.size(&pk);
            s.link(&pk, &r);
        }
    }
    db.bytes = bytes;
    Some(db)
}
