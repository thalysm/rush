//! O arquivo do cofre e as operações sobre ele.
//!
//! ```text
//! "RUSHVLT1" | tam. da chave embrulhada (u32) | chave embrulhada (DPAPI)
//! nonce (12) | marca do GCM (16) | conteúdo cifrado (AES-256-GCM)
//! ```
//!
//! O cabeçalho até a chave embrulhada entra na marca de autenticação. Cada
//! gravação usa um nonce aleatório novo, vai para um arquivo temporário, é
//! relida e decifrada, e só então troca de lugar com a anterior.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use rush_sys::secret::{self, KEY, NONCE, TAG};

use crate::csv::Row;
use crate::model::{Address, Login, Secret};
use crate::wire::{decode, encode, Data};
use crate::{origin_of, MAX_ADDRESS_FIELD, MAX_NOTE, MAX_PASSWORD, MAX_USER};

const MAGIC: &[u8; 8] = b"RUSHVLT1";
const CONTEXT: &[u8] = b"rush: cofre do perfil v1";
const MAX_FILE: u64 = 64 << 20;
const MAX_WRAPPED: usize = 4096;
/// Tetos de quantidade: uma página não enche o disco com contas falsas.
pub const MAX_LOGINS: usize = 20_000;
const MAX_NEVER: usize = 10_000;
const MAX_ADDRESSES: usize = 500;

/// Situação do cofre.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Health {
    /// Aberto (ou ainda sem arquivo).
    Ready,
    /// O arquivo existe e não abriu: outro usuário do Windows, disco
    /// estragado ou formato mais novo. Ele fica onde está; a primeira
    /// gravação o guarda com outro nome antes de criar um cofre novo.
    Damaged(String),
    /// Não há como cifrar neste sistema: nada é gravado.
    Unavailable,
}

/// O que oferecer depois de um login.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offer {
    /// Conta nova.
    Save,
    /// A conta existe com outra senha.
    Update(u64),
}

/// Resultado de importar um CSV.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImportReport {
    pub added: usize,
    /// Já estavam iguais.
    pub same: usize,
    /// A conta já existia com outra senha: fica a do Rush.
    pub conflicts: usize,
    /// Sem endereço http(s) válido, sem senha ou grandes demais.
    pub invalid: usize,
}

pub struct Vault {
    path: Option<PathBuf>,
    read_only: bool,
    health: Health,
    key: [u8; KEY],
    wrapped: Vec<u8>,
    data: Data,
}

impl Drop for Vault {
    fn drop(&mut self) {
        secret::wipe(&mut self.key);
    }
}

fn header(wrapped: &[u8]) -> Vec<u8> {
    let mut h = MAGIC.to_vec();
    h.extend_from_slice(&(wrapped.len() as u32).to_le_bytes());
    h.extend_from_slice(wrapped);
    h
}

struct Opened {
    key: [u8; KEY],
    wrapped: Vec<u8>,
    data: Data,
}

fn read(bytes: &[u8]) -> Result<Opened, String> {
    let cut = "o arquivo do cofre está cortado";
    if bytes.get(..8).ok_or(cut)? != MAGIC {
        return Err("o arquivo não é um cofre desta versão do Rush".into());
    }
    let n = bytes.get(8..12).ok_or(cut)?;
    let n = u32::from_le_bytes([n[0], n[1], n[2], n[3]]) as usize;
    if n > MAX_WRAPPED {
        return Err("a chave do cofre está estragada".into());
    }
    let head = 12 + n;
    let wrapped = bytes.get(12..head).ok_or(cut)?;
    let nonce: &[u8; NONCE] = bytes
        .get(head..head + NONCE)
        .and_then(|b| b.try_into().ok())
        .ok_or(cut)?;
    let at = head + NONCE;
    let tag: &[u8; TAG] = bytes
        .get(at..at + TAG)
        .and_then(|b| b.try_into().ok())
        .ok_or(cut)?;
    let mut raw = secret::unprotect(wrapped, CONTEXT)
        .map_err(|_| "o cofre foi criado por outro usuário do Windows ou a chave se perdeu")?;
    let key: Result<[u8; KEY], _> = raw.as_slice().try_into();
    secret::wipe(&mut raw);
    let key = key.map_err(|_| "a chave do cofre está estragada")?;
    let mut plain = secret::open(&key, nonce, &bytes[..head], &bytes[at + TAG..], tag)?;
    let data = decode(&plain);
    secret::wipe(&mut plain);
    Ok(Opened {
        key,
        wrapped: wrapped.to_vec(),
        data: data.ok_or("o conteúdo do cofre é de uma versão mais nova do Rush")?,
    })
}

fn load(path: &Path) -> Result<Option<Opened>, String> {
    let f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("não deu para ler o cofre: {e}")),
    };
    let mut bytes = Vec::new();
    f.take(MAX_FILE + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("não deu para ler o cofre: {e}"))?;
    if bytes.len() as u64 > MAX_FILE {
        return Err("o arquivo do cofre é grande demais".into());
    }
    read(&bytes).map(Some)
}

/// `nome.sufixo` na mesma pasta.
fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut n = path.file_name().unwrap_or_default().to_os_string();
    n.push(suffix);
    path.with_file_name(n)
}

impl Vault {
    /// Abre o cofre em `path` (sem arquivo, começa vazio). `None`: só em
    /// memória. `read_only`: janela privada, nenhuma mudança é aceita.
    pub fn open(path: Option<PathBuf>, read_only: bool) -> Vault {
        let mut v = Vault {
            path,
            read_only,
            health: Health::Ready,
            key: [0; KEY],
            wrapped: Vec::new(),
            data: Data {
                next_id: 1,
                ..Data::default()
            },
        };
        if v.path.is_some() && !secret::available() {
            v.health = Health::Unavailable;
            return v;
        }
        match v.path.as_deref().map_or(Ok(None), load) {
            Ok(Some(o)) => {
                v.key = o.key;
                v.wrapped = o.wrapped;
                v.data = o.data;
            }
            Ok(None) => {}
            Err(e) => v.health = Health::Damaged(e),
        }
        v
    }

    pub fn health(&self) -> &Health {
        &self.health
    }

    pub fn read_only(&self) -> bool {
        self.read_only
    }

    // ---------------------------------------------------------- gravação

    /// O cofre não abriu antes: pode ter sido passageiro (um antivírus com o
    /// arquivo aberto). Antes de o pôr de lado por um novo, tenta outra vez.
    fn try_again(&mut self) {
        if !matches!(self.health, Health::Damaged(_)) {
            return;
        }
        if let Some(Ok(Some(o))) = self.path.as_deref().map(load) {
            self.key = o.key;
            self.wrapped = o.wrapped;
            self.data = o.data;
            self.health = Health::Ready;
        }
    }

    /// Aplica `f` numa cópia e só fica com ela se a gravação deu certo.
    fn change<T>(&mut self, f: impl FnOnce(&mut Data) -> Result<T, String>) -> Result<T, String> {
        if self.read_only {
            return Err("janela privada: o cofre não muda aqui".into());
        }
        if self.health == Health::Unavailable {
            return Err("sem cofre cifrado neste sistema".into());
        }
        self.try_again();
        let mut next = self.data.clone();
        let r = f(&mut next)?;
        if next != self.data {
            self.write(&next)?;
            self.data = next;
        }
        Ok(r)
    }

    fn write(&mut self, data: &Data) -> Result<(), String> {
        let Some(path) = self.path.clone() else {
            return Ok(());
        };
        if self.wrapped.is_empty() {
            secret::random(&mut self.key)?;
            self.wrapped = secret::protect(&self.key, CONTEXT)?;
        }
        let head = header(&self.wrapped);
        let mut nonce = [0u8; NONCE];
        secret::random(&mut nonce)?;
        let mut plain = encode(data);
        let sealed = secret::seal(&self.key, &nonce, &head, &plain);
        secret::wipe(&mut plain);
        let (body, tag) = sealed?;
        let bytes = [&head[..], &nonce, &tag, &body].concat();
        if bytes.len() as u64 > MAX_FILE {
            return Err("o cofre está cheio".into());
        }
        let tmp = beside(&path, ".novo");
        let io = |e: std::io::Error| format!("não deu para gravar o cofre: {e}");
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
        let r = (|| {
            let mut f = std::fs::File::create(&tmp).map_err(io)?;
            f.write_all(&bytes).map_err(io)?;
            f.sync_all().map_err(io)?;
            drop(f);
            // Relê do disco e decifra: só um arquivo bom toma o lugar do
            // anterior.
            match load(&tmp)? {
                Some(o) if o.data == *data => {}
                _ => return Err("a gravação do cofre não conferiu".to_string()),
            }
            if matches!(self.health, Health::Damaged(_)) && path.exists() {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                std::fs::rename(&path, beside(&path, &format!(".ilegivel-{now}"))).map_err(io)?;
            }
            std::fs::rename(&tmp, &path).map_err(io)
        })();
        if r.is_err() {
            let _ = std::fs::remove_file(&tmp);
            return r;
        }
        self.health = Health::Ready;
        Ok(())
    }

    // ------------------------------------------------------------ senhas

    pub fn logins(&self) -> &[Login] {
        &self.data.logins
    }

    pub fn login(&self, id: u64) -> Option<&Login> {
        self.data.logins.iter().find(|l| l.id == id)
    }

    /// Contas exatamente desta origem, a usada por último primeiro.
    pub fn logins_for(&self, origin: &str) -> Vec<&Login> {
        let mut v: Vec<&Login> = self
            .data
            .logins
            .iter()
            .filter(|l| l.origin == origin)
            .collect();
        v.sort_by(|a, b| {
            b.used
                .max(b.changed)
                .cmp(&a.used.max(a.changed))
                .then_with(|| a.username.cmp(&b.username))
        });
        v
    }

    /// O que oferecer para este par, se algo: nada se já está igual, se a
    /// origem está nas exceções ou se o par não cabe no cofre.
    pub fn offer(&self, origin: &str, username: &str, password: &str) -> Option<Offer> {
        if self.read_only
            || self.health == Health::Unavailable
            || self.is_never(origin)
            || check(origin, username, password, "").is_err()
        {
            return None;
        }
        let same = self
            .data
            .logins
            .iter()
            .find(|l| l.origin == origin && l.username == username);
        match same {
            Some(l) if l.password.reveal() == password => None,
            Some(l) => Some(Offer::Update(l.id)),
            // Sem usuário no formulário: se a senha já é de alguém daqui,
            // não há o que salvar.
            None if username.is_empty()
                && self
                    .data
                    .logins
                    .iter()
                    .any(|l| l.origin == origin && l.password.reveal() == password) =>
            {
                None
            }
            None => (self.data.logins.len() < MAX_LOGINS).then_some(Offer::Save),
        }
    }

    /// Salva ou atualiza a conta (`origin`, `username`).
    pub fn save(
        &mut self,
        origin: &str,
        username: &str,
        password: &str,
        now: u64,
    ) -> Result<u64, String> {
        self.put(origin, username, password, None, now)
    }

    /// Como [`Vault::save`], com a nota.
    pub fn put(
        &mut self,
        origin: &str,
        username: &str,
        password: &str,
        note: Option<&str>,
        now: u64,
    ) -> Result<u64, String> {
        check(origin, username, password, note.unwrap_or(""))?;
        self.change(|d| {
            if let Some(l) = d
                .logins
                .iter_mut()
                .find(|l| l.origin == origin && l.username == username)
            {
                if l.password.reveal() != password {
                    l.password = Secret::new(password);
                    l.changed = now;
                }
                if let Some(n) = note {
                    l.note = n.into();
                }
                return Ok(l.id);
            }
            if d.logins.len() >= MAX_LOGINS {
                return Err("o cofre está cheio".into());
            }
            let id = d.next_id;
            d.next_id += 1;
            d.logins.push(Login {
                id,
                origin: origin.into(),
                username: username.into(),
                password: Secret::new(password),
                note: note.unwrap_or("").into(),
                created: now,
                changed: now,
                used: 0,
            });
            Ok(id)
        })
    }

    /// Edita uma conta. `password: None` mantém a senha.
    pub fn edit(
        &mut self,
        id: u64,
        username: &str,
        password: Option<&str>,
        note: &str,
        now: u64,
    ) -> Result<(), String> {
        let l = self.login(id).ok_or("essa conta não existe mais")?;
        let origin = l.origin.clone();
        check(
            &origin,
            username,
            password.unwrap_or(l.password.reveal()),
            note,
        )?;
        if self
            .data
            .logins
            .iter()
            .any(|x| x.id != id && x.origin == origin && x.username == username)
        {
            return Err("já existe uma conta com esse usuário neste site".into());
        }
        self.change(|d| {
            let l = d
                .logins
                .iter_mut()
                .find(|l| l.id == id)
                .ok_or("essa conta não existe mais")?;
            l.username = username.into();
            l.note = note.into();
            if let Some(p) = password.filter(|p| *p != l.password.reveal()) {
                l.password = Secret::new(p);
                l.changed = now;
            }
            Ok(())
        })
    }

    pub fn remove(&mut self, id: u64) -> Result<bool, String> {
        self.change(|d| {
            let n = d.logins.len();
            d.logins.retain(|l| l.id != id);
            Ok(d.logins.len() != n)
        })
    }

    /// Anota que a conta foi usada (ordem do menu).
    pub fn touch(&mut self, id: u64, now: u64) -> Result<(), String> {
        self.change(|d| {
            if let Some(l) = d.logins.iter_mut().find(|l| l.id == id) {
                l.used = now;
            }
            Ok(())
        })
    }

    pub fn is_never(&self, origin: &str) -> bool {
        self.data.never.iter().any(|n| n == origin)
    }

    pub fn never(&self) -> &[String] {
        &self.data.never
    }

    pub fn set_never(&mut self, origin: &str, on: bool) -> Result<(), String> {
        if on && origin_of(origin).as_deref() != Some(origin) {
            return Err("endereço inválido".into());
        }
        self.change(|d| {
            d.never.retain(|n| n != origin);
            if on {
                if d.never.len() >= MAX_NEVER {
                    return Err("a lista de exceções está cheia".into());
                }
                d.never.push(origin.into());
                d.never.sort();
            }
            Ok(())
        })
    }

    /// Junta as linhas de um CSV numa gravação só. `origin_for` normaliza o
    /// endereço (o navegador converte hosts com acento). O que já existe
    /// não é trocado.
    pub fn import(
        &mut self,
        rows: &[Row],
        origin_for: impl Fn(&str) -> Option<String>,
        now: u64,
    ) -> Result<ImportReport, String> {
        self.change(|d| {
            let mut rep = ImportReport::default();
            let mut seen: std::collections::HashMap<(String, String), usize> = d
                .logins
                .iter()
                .enumerate()
                .map(|(i, l)| ((l.origin.clone(), l.username.clone()), i))
                .collect();
            for r in rows {
                let ok = origin_for(&r.url)
                    .filter(|o| check(o, &r.username, r.password.reveal(), &r.note).is_ok());
                let Some(origin) = ok else {
                    rep.invalid += 1;
                    continue;
                };
                let key = (origin, r.username.clone());
                if let Some(i) = seen.get(&key) {
                    if d.logins[*i].password == r.password {
                        rep.same += 1;
                    } else {
                        rep.conflicts += 1;
                    }
                    continue;
                }
                if d.logins.len() >= MAX_LOGINS {
                    return Err(format!("são contas demais: o limite é {MAX_LOGINS}"));
                }
                let id = d.next_id;
                d.next_id += 1;
                d.logins.push(Login {
                    id,
                    origin: key.0.clone(),
                    username: key.1.clone(),
                    password: r.password.clone(),
                    note: r.note.clone(),
                    created: now,
                    changed: now,
                    used: 0,
                });
                seen.insert(key, d.logins.len() - 1);
                rep.added += 1;
            }
            Ok(rep)
        })
    }

    // -------------------------------------------------------- endereços

    pub fn addresses(&self) -> &[Address] {
        &self.data.addresses
    }

    /// Cria (`id` 0) ou troca um endereço.
    pub fn put_address(&mut self, mut a: Address) -> Result<u64, String> {
        for f in a.fields_mut() {
            *f = f.trim().to_string();
            if f.len() > MAX_ADDRESS_FIELD {
                return Err("um dos campos é longo demais".into());
            }
            if f.chars().any(char::is_control) {
                return Err("os campos do endereço têm uma linha só".into());
            }
        }
        if a.is_empty() {
            return Err("preencha pelo menos um campo".into());
        }
        self.change(|d| {
            if a.id == 0 {
                if d.addresses.len() >= MAX_ADDRESSES {
                    return Err("são endereços demais".into());
                }
                a.id = d.next_id;
                d.next_id += 1;
                let id = a.id;
                d.addresses.push(a);
                return Ok(id);
            }
            let id = a.id;
            let slot = d
                .addresses
                .iter_mut()
                .find(|x| x.id == id)
                .ok_or("esse endereço não existe mais")?;
            *slot = a;
            Ok(id)
        })
    }

    pub fn remove_address(&mut self, id: u64) -> Result<bool, String> {
        self.change(|d| {
            let n = d.addresses.len();
            d.addresses.retain(|a| a.id != id);
            Ok(d.addresses.len() != n)
        })
    }
}

/// Um par que cabe no cofre: origem normalizada, senha não vazia, tamanhos.
fn check(origin: &str, username: &str, password: &str, note: &str) -> Result<(), String> {
    if origin_of(origin).as_deref() != Some(origin) {
        return Err("endereço inválido".into());
    }
    if username.len() > MAX_USER || username.chars().any(char::is_control) {
        return Err("nome de usuário inválido".into());
    }
    if password.is_empty() {
        return Err("a senha está vazia".into());
    }
    if password.len() > MAX_PASSWORD || note.len() > MAX_NOTE {
        return Err("texto longo demais".into());
    }
    Ok(())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Dir {
            let d = std::env::temp_dir().join(format!("rush-cofre-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Dir(d)
        }
        fn file(&self) -> PathBuf {
            self.0.join("cofre.bin")
        }
        fn names(&self) -> Vec<String> {
            let mut v: Vec<String> = std::fs::read_dir(&self.0)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            v.sort();
            v
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const A: &str = "https://a.test";

    #[test]
    fn save_reopen_edit_remove() {
        let d = Dir::new("ciclo");
        let mut v = Vault::open(Some(d.file()), false);
        assert_eq!(v.offer(A, "ana", "um"), Some(Offer::Save));
        let id = v.save(A, "ana", "um", 10).unwrap();
        assert_eq!(v.offer(A, "ana", "um"), None);
        assert_eq!(v.offer(A, "ana", "dois"), Some(Offer::Update(id)));
        assert_eq!(v.offer(A, "", "um"), None);
        assert_eq!(v.save(A, "ana", "dois", 20).unwrap(), id);
        drop(v);
        // Nada em claro no disco, nem o site.
        let raw = std::fs::read(d.file()).unwrap();
        for s in ["ana", "dois", "a.test"] {
            assert!(!raw.windows(s.len()).any(|w| w == s.as_bytes()), "{s}");
        }
        let mut v = Vault::open(Some(d.file()), false);
        let l = v.login(id).unwrap();
        assert_eq!(
            (l.password.reveal(), l.created, l.changed),
            ("dois", 10, 20)
        );
        v.edit(id, "ana2", Some("três"), "nota", 30).unwrap();
        v.save(A, "bia", "x", 31).unwrap();
        assert!(v.edit(id, "bia", None, "", 32).is_err());
        assert!(v.remove(id).unwrap());
        assert!(!v.remove(id).unwrap());
        let v = Vault::open(Some(d.file()), false);
        assert_eq!(v.logins().len(), 1);
        assert_eq!(d.names(), ["cofre.bin"]);
    }

    #[test]
    fn origins_do_not_mix() {
        let mut v = Vault::open(None, false);
        v.save(A, "ana", "s", 1).unwrap();
        for o in [
            "http://a.test",
            "https://www.a.test",
            "https://a.test:8443",
            "https://a.test.evil.test",
        ] {
            assert!(v.logins_for(o).is_empty(), "{o}");
        }
        assert_eq!(v.logins_for(A).len(), 1);
        assert!(v.save("https://A.test/", "x", "y", 1).is_err());
        assert!(v.save("about:settings", "x", "y", 1).is_err());
    }

    #[test]
    fn most_recent_account_first() {
        let mut v = Vault::open(None, false);
        let a = v.save(A, "ana", "s", 1).unwrap();
        v.save(A, "bia", "s", 2).unwrap();
        assert_eq!(v.logins_for(A)[0].username, "bia");
        v.touch(a, 5).unwrap();
        assert_eq!(v.logins_for(A)[0].username, "ana");
    }

    #[test]
    fn never_and_private_block_the_offer() {
        let d = Dir::new("nunca");
        let mut v = Vault::open(Some(d.file()), false);
        v.set_never(A, true).unwrap();
        assert_eq!(v.offer(A, "ana", "s"), None);
        assert!(v.set_never("a.test", true).is_err());
        v.set_never(A, false).unwrap();
        assert_eq!(v.offer(A, "ana", "s"), Some(Offer::Save));
        v.save(A, "ana", "s", 1).unwrap();
        let before = std::fs::read(d.file()).unwrap();
        let mut p = Vault::open(Some(d.file()), true);
        assert_eq!(p.logins_for(A).len(), 1);
        assert_eq!(p.offer(A, "bia", "z"), None);
        assert!(p.save(A, "bia", "z", 1).is_err());
        assert!(p.touch(1, 9).is_err());
        assert_eq!(std::fs::read(d.file()).unwrap(), before);
    }

    #[test]
    fn damaged_file_is_kept_aside() {
        let d = Dir::new("dano");
        let mut v = Vault::open(Some(d.file()), false);
        v.save(A, "ana", "s", 1).unwrap();
        drop(v);
        let good = std::fs::read(d.file()).unwrap();
        for i in [0, 9, 20, good.len() - 1] {
            let mut bad = good.clone();
            bad[i] ^= 0x40;
            std::fs::write(d.file(), &bad).unwrap();
            let v = Vault::open(Some(d.file()), false);
            assert!(matches!(v.health(), Health::Damaged(_)), "byte {i}");
            assert!(v.logins().is_empty());
            // Abrir não mexe no arquivo.
            assert_eq!(std::fs::read(d.file()).unwrap(), bad);
        }
        let bad = std::fs::read(d.file()).unwrap();
        let mut v = Vault::open(Some(d.file()), false);
        v.save(A, "bia", "s", 1).unwrap();
        assert_eq!(*v.health(), Health::Ready);
        let names = d.names();
        assert_eq!(names.len(), 2, "{names:?}");
        assert_eq!(std::fs::read(d.0.join(&names[1])).unwrap(), bad);
        assert_eq!(Vault::open(Some(d.file()), false).logins().len(), 1);
    }

    #[test]
    fn a_passing_read_failure_does_not_replace_the_vault() {
        let d = Dir::new("passageiro");
        let mut v = Vault::open(Some(d.file()), false);
        v.save(A, "ana", "s", 1).unwrap();
        drop(v);
        // Na hora de abrir, o arquivo não pôde ser lido; depois, sim.
        let good = std::fs::read(d.file()).unwrap();
        std::fs::write(d.file(), &good[..30]).unwrap();
        let mut v = Vault::open(Some(d.file()), false);
        assert!(matches!(v.health(), Health::Damaged(_)));
        std::fs::write(d.file(), &good).unwrap();
        v.save(A, "bia", "s", 2).unwrap();
        assert_eq!(v.logins().len(), 2);
        assert_eq!(d.names().len(), 1, "{:?}", d.names());
        assert_eq!(Vault::open(Some(d.file()), false).logins().len(), 2);
    }

    #[test]
    fn failed_write_keeps_memory_and_file() {
        let d = Dir::new("falha");
        let mut v = Vault::open(Some(d.file()), false);
        v.save(A, "ana", "s", 1).unwrap();
        // Uma pasta no lugar do temporário: a gravação não acontece.
        std::fs::create_dir(d.0.join("cofre.bin.novo")).unwrap();
        assert!(v.save(A, "bia", "z", 1).is_err());
        assert_eq!(v.logins().len(), 1);
        assert_eq!(Vault::open(Some(d.file()), false).logins().len(), 1);
    }

    #[test]
    fn import_adds_only_what_is_new() {
        let mut v = Vault::open(None, false);
        v.save(A, "ana", "minha", 1).unwrap();
        let (rows, _) = crate::csv::parse(
            "url,username,password\nhttps://a.test/login,ana,minha\nhttps://a.test,ana,outra\n\
             https://a.test/x,bia,nova\nhttps://a.test/y,bia,nova\nandroid://x@app/,c,d\n",
        )
        .unwrap();
        let r = v.import(&rows, origin_of, 5).unwrap();
        assert_eq!(
            r,
            ImportReport {
                added: 1,
                same: 2,
                conflicts: 1,
                invalid: 1
            }
        );
        assert_eq!(v.logins_for(A).len(), 2);
        assert!(v
            .logins()
            .iter()
            .any(|l| l.username == "ana" && l.password.reveal() == "minha"));
    }

    #[test]
    fn page_input_has_limits() {
        let mut v = Vault::open(None, false);
        assert_eq!(v.offer(A, &"u".repeat(MAX_USER + 1), "s"), None);
        assert_eq!(v.offer(A, "u\n", "s"), None);
        assert_eq!(v.offer(A, "u", &"s".repeat(MAX_PASSWORD + 1)), None);
        assert_eq!(v.offer(A, "u", ""), None);
        assert!(v.save(A, "u", "", 1).is_err());
    }

    #[test]
    fn addresses_live_in_the_same_vault() {
        let d = Dir::new("ender");
        let mut v = Vault::open(Some(d.file()), false);
        let mut a = Address {
            name: " Ana Lima ".into(),
            city: "Recife".into(),
            ..Address::default()
        };
        let id = v.put_address(a.clone()).unwrap();
        a.id = id;
        a.city = "Olinda".into();
        v.put_address(a.clone()).unwrap();
        a.id = 999;
        assert!(v.put_address(a).is_err());
        assert!(v.put_address(Address::default()).is_err());
        let mut v = Vault::open(Some(d.file()), false);
        assert_eq!(v.addresses()[0].name, "Ana Lima");
        assert_eq!(v.addresses()[0].city, "Olinda");
        assert!(v.remove_address(id).unwrap());
    }
}
