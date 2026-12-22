//! O que `about:passwords` pode pedir ao navegador. A trava do processo já
//! foi conferida (`host.rs`): nenhum outro documento chega aqui.
//!
//! A lista vai sem senhas. Ver, copiar e exportar pedem a confirmação do
//! Windows; a resposta traz uma senha só.

use std::io::Read;
use std::sync::Mutex;

use rush_vault::{csv, display_origin, Address, Health, Secret, Vault};

use super::{confirm, Gate, System};
use crate::json::{self, Json};
use crate::privileged::{self, Request};

pub const PAGE: &str = "about:passwords";

/// Quem pediu e o que o navegador empresta ao pedido.
pub struct Ctx<'a> {
    /// Processo da página (as confirmações são dele).
    pub who: u64,
    pub sys: &'a dyn System,
    pub gate: &'a Mutex<Gate>,
    pub vault: &'a dyn Fn() -> std::sync::MutexGuard<'static, Vault>,
}

pub fn handle_call(who: u64, text: &str) -> Option<String> {
    let req = Request::parse(text)?;
    let args = req.body.get("args").cloned().unwrap_or_else(Json::obj);
    let c = Ctx {
        who,
        sys: super::system(),
        gate: super::gate(),
        vault: &super::lock,
    };
    let r = call(&c, req.str("method").unwrap_or(""), &args);
    Some(privileged::reply(req.id, r))
}

fn text<'a>(a: &'a Json, k: &str) -> &'a str {
    a.get_str(k).unwrap_or("")
}

fn id(a: &Json) -> Result<u64, String> {
    a.u64("id").ok_or_else(|| "argumento `id` ausente".into())
}

fn list(v: &Vault) -> Json {
    let items = v
        .logins()
        .iter()
        .map(|l| {
            Json::obj()
                .with("id", l.id)
                .with("origin", l.origin.as_str())
                .with("host", display_origin(&l.origin))
                .with("username", l.username.as_str())
                .with("note", l.note.as_str())
                .with("changed", l.changed)
                .with("used", l.used)
        })
        .collect();
    let addresses = v.addresses().iter().map(address_json).collect();
    let health = match v.health() {
        Health::Ready => Json::Null,
        Health::Damaged(e) => Json::str(format!(
            "O cofre não pôde ser lido ({e}). O arquivo fica guardado ao lado do novo."
        )),
        Health::Unavailable => Json::str("O cofre precisa da proteção de dados do Windows."),
    };
    Json::obj()
        .with("logins", Json::Arr(items))
        .with(
            "never",
            Json::Arr(v.never().iter().map(|n| Json::str(n.as_str())).collect()),
        )
        .with("addresses", Json::Arr(addresses))
        .with("problem", health)
        .with("readOnly", v.read_only())
}

/// Campos do endereço, com o nome que a página usa.
macro_rules! address_fields {
    ($m:ident) => {
        $m!(
            name,
            organization,
            email,
            tel,
            street,
            number,
            complement,
            district,
            city,
            state,
            postal,
            country
        )
    };
}

fn address_json(a: &Address) -> Json {
    let mut o = Json::obj()
        .with("id", a.id)
        .with("summary", a.summary().as_str());
    macro_rules! put {
        ($($f:ident),*) => { $( o.put(stringify!($f), a.$f.as_str()); )* };
    }
    address_fields!(put);
    o
}

fn address_of(j: &Json) -> Address {
    let mut a = Address {
        id: j.u64("id").unwrap_or(0),
        ..Address::default()
    };
    macro_rules! take {
        ($($f:ident),*) => { $( a.$f = text(j, stringify!($f)).trim().to_string(); )* };
    }
    address_fields!(take);
    a
}

pub fn call(c: &Ctx, method: &str, a: &Json) -> Result<Json, String> {
    let vault = || (c.vault)();
    let login = |id: u64| {
        vault()
            .login(id)
            .cloned()
            .ok_or_else(|| "essa conta não existe mais".to_string())
    };
    let now = json::now_secs();
    Ok(match method {
        "vault.list" => {
            super::refresh();
            list(&vault())
        }
        "logins.reveal" => {
            let l = login(id(a)?)?;
            confirm(c.sys, c.gate, c.who, "ver uma senha salva")?;
            Json::str(l.password.reveal())
        }
        "logins.copy" => {
            let l = login(id(a)?)?;
            confirm(c.sys, c.gate, c.who, "copiar uma senha salva")?;
            c.sys.copy(&l.password)?;
            Json::from(super::CLIPBOARD_FOR.as_secs())
        }
        "logins.save" => {
            let (user, note) = (text(a, "username"), text(a, "note"));
            let pass = a.get_str("password").filter(|p| !p.is_empty());
            match a.u64("id") {
                Some(id) => {
                    vault().edit(id, user, pass, note, now)?;
                    Json::from(id)
                }
                None => {
                    let origin = super::origin_of(text(a, "url"))
                        .ok_or("endereço inválido: use o do site, como exemplo.com.br")?;
                    let pass = pass.ok_or("falta a senha")?;
                    let taken = vault()
                        .logins_for(&origin)
                        .iter()
                        .any(|l| l.username == user);
                    if taken {
                        return Err("já existe uma conta com esse usuário neste site".into());
                    }
                    Json::from(vault().put(&origin, user, pass, Some(note), now)?)
                }
            }
        }
        "logins.remove" => Json::Bool(vault().remove(id(a)?)?),
        "logins.generate" => {
            Json::str(rush_vault::generate(a.u64("len").unwrap_or(20) as usize)?.reveal())
        }
        "never.remove" => {
            vault().set_never(text(a, "origin"), false)?;
            Json::Bool(true)
        }
        "csv.export" => {
            // São todas, e em texto claro: não vale a confirmação de há pouco.
            c.gate
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .close(c.who);
            confirm(c.sys, c.gate, c.who, "exportar todas as senhas")?;
            let Some(path) = c.sys.save_csv() else {
                return Ok(Json::Null);
            };
            let (n, out) = {
                let v = vault();
                (v.logins().len(), Secret::new(csv::export(v.logins())))
            };
            std::fs::write(&path, out.reveal())
                .map_err(|e| format!("não foi possível gravar: {e}"))?;
            Json::obj()
                .with("count", n)
                .with("path", path.to_string_lossy().as_ref())
        }
        "csv.import" => {
            let Some(path) = c.sys.pick_csv() else {
                return Ok(Json::Null);
            };
            let (rows, skipped) = csv::parse(read_csv(&path)?.reveal())?;
            let r = vault().import(&rows, super::origin_of, now)?;
            Json::obj()
                .with("added", r.added)
                .with("same", r.same)
                .with("conflicts", r.conflicts)
                .with("invalid", r.invalid + skipped)
        }
        "addresses.save" => Json::from(vault().put_address(address_of(a))?),
        "addresses.remove" => Json::Bool(vault().remove_address(id(a)?)?),
        _ => return Err(format!("método desconhecido: {method}")),
    })
}

/// O arquivo que a pessoa escolheu, em UTF-8 ou UTF-16 (Excel).
fn read_csv(path: &std::path::Path) -> Result<Secret, String> {
    let io = |e: std::io::Error| format!("não foi possível ler: {e}");
    let mut b = Vec::new();
    std::fs::File::open(path)
        .map_err(io)?
        .take(csv::MAX_FILE as u64 + 1)
        .read_to_end(&mut b)
        .map_err(io)?;
    if b.len() > csv::MAX_FILE {
        return Err("o arquivo é grande demais".into());
    }
    let wide = |f: fn([u8; 2]) -> u16| {
        let u: Vec<u16> = b[2..].chunks_exact(2).map(|c| f([c[0], c[1]])).collect();
        Secret::new(String::from_utf16_lossy(&u))
    };
    let out = match b.get(..2) {
        Some([0xff, 0xfe]) => wide(u16::from_le_bytes),
        Some([0xfe, 0xff]) => wide(u16::from_be_bytes),
        _ => Secret::new(String::from_utf8_lossy(&b).into_owned()),
    };
    rush_sys::secret::wipe(&mut b);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rush_sys::secret::Verdict;
    use std::path::PathBuf;
    use std::sync::MutexGuard;

    /// Tudo o que sairia do navegador, anotado. Nenhum teste abre o pedido
    /// do Windows nem toca a área de transferência.
    struct Fake {
        verdict: fn() -> Verdict,
        asked: Mutex<Vec<String>>,
        copied: Mutex<Vec<String>>,
        csv: PathBuf,
    }

    impl System for Fake {
        fn verify(&self, why: &str) -> Verdict {
            self.asked.lock().unwrap().push(why.into());
            (self.verdict)()
        }
        fn copy(&self, s: &Secret) -> Result<(), String> {
            self.copied.lock().unwrap().push(s.reveal().into());
            Ok(())
        }
        fn pick_csv(&self) -> Option<PathBuf> {
            Some(self.csv.clone())
        }
        fn save_csv(&self) -> Option<PathBuf> {
            Some(self.csv.clone())
        }
    }

    struct Bench {
        sys: Fake,
        gate: Mutex<Gate>,
        vault: &'static Mutex<Vault>,
    }

    impl Bench {
        fn new(name: &str, verdict: fn() -> Verdict) -> Bench {
            let n = format!("rush-senhas-{}-{name}.csv", std::process::id());
            Bench {
                sys: Fake {
                    verdict,
                    asked: Mutex::default(),
                    copied: Mutex::default(),
                    csv: std::env::temp_dir().join(n),
                },
                gate: Mutex::default(),
                vault: Box::leak(Box::new(Mutex::new(Vault::open(None, false)))),
            }
        }
        fn call(&self, who: u64, method: &str, a: Json) -> Result<Json, String> {
            let vault = self.vault;
            let lock = move || -> MutexGuard<'static, Vault> { vault.lock().unwrap() };
            let c = Ctx {
                who,
                sys: &self.sys,
                gate: &self.gate,
                vault: &lock,
            };
            call(&c, method, &a)
        }
        fn asked(&self) -> usize {
            self.sys.asked.lock().unwrap().len()
        }
    }

    fn login() -> Json {
        Json::obj()
            .with("url", "exemplo.test")
            .with("username", "ana")
            .with("password", "segredo-1")
    }

    #[test]
    fn save_edit_and_remove_an_account() {
        let b = Bench::new("edita", || Verdict::Verified);
        let id = b.call(1, "logins.save", login()).unwrap();
        assert!(b.call(1, "logins.save", login()).is_err(), "repetida");
        let edit = Json::obj()
            .with("id", id.clone())
            .with("username", "ana.b")
            .with("password", "")
            .with("note", "pessoal");
        b.call(1, "logins.save", edit).unwrap();
        {
            let v = b.vault.lock().unwrap();
            let l = &v.logins()[0];
            assert_eq!(l.origin, "https://exemplo.test");
            assert_eq!((l.username.as_str(), l.note.as_str()), ("ana.b", "pessoal"));
            assert_eq!(l.password.reveal(), "segredo-1", "vazio mantém a senha");
        }
        b.call(1, "logins.remove", Json::obj().with("id", id))
            .unwrap();
        assert!(b.vault.lock().unwrap().logins().is_empty());
        for bad in ["", "javascript:alert(1)", "about:home", "file:///C:/x"] {
            let a = login().with("url", bad);
            assert!(b.call(1, "logins.save", a).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_list_never_carries_a_password() {
        let b = Bench::new("lista", || Verdict::Verified);
        b.call(1, "logins.save", login()).unwrap();
        let t = b.call(1, "vault.list", Json::obj()).unwrap().to_compact();
        assert!(t.contains("exemplo.test") && t.contains("ana"));
        assert!(!t.contains("segredo-1"));
        assert_eq!(b.asked(), 0);
    }

    #[test]
    fn seeing_copying_and_exporting_need_the_person() {
        for v in [(|| Verdict::Refused) as fn() -> Verdict, || {
            Verdict::Unavailable("sem PIN".into())
        }] {
            let b = Bench::new("recusa", v);
            let id = b.call(1, "logins.save", login()).unwrap();
            let a = Json::obj().with("id", id);
            for m in ["logins.reveal", "logins.copy", "csv.export"] {
                let e = b.call(1, m, a.clone()).unwrap_err();
                assert!(!e.contains("segredo-1"));
            }
            assert_eq!(b.asked(), 3, "recusa não vale como resposta depois");
            assert!(b.sys.copied.lock().unwrap().is_empty());
            assert!(!b.sys.csv.exists());
        }
    }

    #[test]
    fn a_confirmation_is_short_and_only_for_who_asked() {
        let b = Bench::new("validade", || Verdict::Verified);
        let id = b.call(1, "logins.save", login()).unwrap();
        let a = Json::obj().with("id", id);
        let got = b.call(1, "logins.reveal", a.clone()).unwrap();
        assert_eq!(got.as_str(), Some("segredo-1"));
        b.call(1, "logins.copy", a.clone()).unwrap();
        assert_eq!(*b.sys.copied.lock().unwrap(), ["segredo-1"]);
        assert_eq!(b.asked(), 1);
        // Outra aba: pergunta de novo.
        b.call(2, "logins.reveal", a.clone()).unwrap();
        assert_eq!(b.asked(), 2);
        // Venceu: também.
        for t in b.gate.lock().unwrap().until.values_mut() {
            *t = std::time::Instant::now();
        }
        b.call(1, "logins.reveal", a).unwrap();
        assert_eq!(b.asked(), 3);
        // Exportar tudo não aproveita a confirmação de ver uma.
        b.call(1, "csv.export", Json::obj()).unwrap();
        let _ = std::fs::remove_file(&b.sys.csv);
        assert_eq!(b.asked(), 4);
    }

    #[test]
    fn csv_goes_out_and_comes_back() {
        let b = Bench::new("csv", || Verdict::Verified);
        b.call(1, "logins.save", login()).unwrap();
        b.call(1, "csv.export", Json::obj()).unwrap();
        let file = std::fs::read_to_string(&b.sys.csv).unwrap();
        assert!(file.contains("segredo-1"));
        // Formato do Chrome, em UTF-16 com BOM como o Excel grava.
        let text = "name,url,username,password\r\nx,https://outro.test/entrar,joão,s2\r\n\
                    x,https://exemplo.test/,ana,diferente\r\nx,android://a@b,z,s3\r\n";
        let mut wide = vec![0xff, 0xfe];
        wide.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        std::fs::write(&b.sys.csv, wide).unwrap();
        let r = b.call(1, "csv.import", Json::obj()).unwrap();
        let _ = std::fs::remove_file(&b.sys.csv);
        let n = |k: &str| r.u64(k).unwrap();
        assert_eq!((n("added"), n("conflicts"), n("invalid")), (1, 1, 1));
        let v = b.vault.lock().unwrap();
        let ana = v.logins().iter().find(|l| l.username == "ana").unwrap();
        assert_eq!(ana.password.reveal(), "segredo-1", "a salva não é trocada");
        assert!(v.logins().iter().any(|l| l.username == "joão"));
    }

    #[test]
    fn addresses_are_kept() {
        let b = Bench::new("endereco", || Verdict::Refused);
        let a = Json::obj()
            .with("name", " Ana Souza ")
            .with("city", "Recife");
        let id = b.call(1, "addresses.save", a).unwrap();
        assert_eq!(b.vault.lock().unwrap().addresses()[0].name, "Ana Souza");
        b.call(1, "addresses.remove", Json::obj().with("id", id))
            .unwrap();
        assert!(b.vault.lock().unwrap().addresses().is_empty());
        assert!(b.call(1, "history.query", Json::obj()).is_err());
    }
}
