use super::*;
use crate::key::encode_number;
use std::sync::mpsc;

fn skey(text: &str) -> Vec<u8> {
    let mut v = vec![key::TAG_STRING];
    for u in text.encode_utf16() {
        for b in u.to_be_bytes() {
            v.push(b);
            if b == 0 {
                v.push(0xFF);
            }
        }
    }
    v.push(0);
    v
}

fn n(x: f64) -> PVal {
    PVal::Num(x)
}

fn b(k: Vec<u8>) -> PVal {
    PVal::Bytes(k)
}

type Events = Arc<Mutex<Vec<(String, PVal)>>>;

struct H {
    svc: Arc<StorageService>,
}

impl H {
    fn new(root: Option<PathBuf>) -> H {
        H {
            svc: Arc::new(StorageService::new(root)),
        }
    }

    fn client(&self, id: ClientId, origin: &str) -> Events {
        let ev: Events = Arc::new(Mutex::new(Vec::new()));
        let e2 = ev.clone();
        self.svc.attach(
            id,
            origin,
            Arc::new(move |name, data| e2.lock().unwrap().push((name.to_string(), data))),
        );
        ev
    }

    /// Chama e devolve a resposta se ela veio na hora.
    fn try_call(
        &self,
        c: ClientId,
        m: &str,
        args: Vec<PVal>,
    ) -> mpsc::Receiver<Result<PVal, String>> {
        let (tx, rx) = mpsc::channel();
        self.svc.call(
            c,
            m,
            PVal::List(args),
            Box::new(move |r| {
                let _ = tx.send(r);
            }),
        );
        rx
    }

    fn call(&self, c: ClientId, m: &str, args: Vec<PVal>) -> Result<PVal, String> {
        self.try_call(c, m, args)
            .try_recv()
            .unwrap_or_else(|_| panic!("resposta imediata: {m}"))
    }

    fn ok(&self, c: ClientId, m: &str, args: Vec<PVal>) -> PVal {
        self.call(c, m, args).unwrap_or_else(|e| panic!("{m}: {e}"))
    }

    fn req(&self, c: ClientId, tx: f64, op: &str, mut args: Vec<PVal>) -> Result<PVal, String> {
        let mut all = vec![n(tx), op.into()];
        all.append(&mut args);
        self.call(c, "idb.req", all)
    }
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("rush-storage-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn range(lo: Option<Vec<u8>>, hi: Option<Vec<u8>>, lo_open: bool, hi_open: bool) -> PVal {
    PVal::list([lo.into(), hi.into(), lo_open.into(), hi_open.into()])
}

fn ikeys(name: &str, keys: Vec<Vec<u8>>) -> PVal {
    PVal::list([name.into(), PVal::list(keys.into_iter().map(b))])
}

/// Cria o banco "app" v1 com `pessoas` (keyPath id, autoIncrement) e o
/// índice único `email` e o múltiplo `tags`.
fn setup(h: &H, c: ClientId) -> f64 {
    let r = h.ok(c, "idb.open", vec!["app".into(), n(1.0), n(100.0)]);
    assert_eq!(r.at(2).as_bool(), Some(true), "precisa atualizar");
    assert_eq!(r.at(3).as_num(), Some(0.0));
    let conn = r.at(0).as_num().unwrap();
    h.req(
        c,
        100.0,
        "createStore",
        vec!["pessoas".into(), "id".into(), true.into()],
    )
    .unwrap();
    h.req(
        c,
        100.0,
        "createIndex",
        vec![
            "pessoas".into(),
            "email".into(),
            "email".into(),
            true.into(),
            false.into(),
        ],
    )
    .unwrap();
    h.req(
        c,
        100.0,
        "createIndex",
        vec![
            "pessoas".into(),
            "tags".into(),
            "tags".into(),
            false.into(),
            true.into(),
        ],
    )
    .unwrap();
    for (i, (email, tags)) in [
        ("ana@x", vec!["a", "b"]),
        ("bia@x", vec!["b"]),
        ("caio@x", vec!["c", "a"]),
    ]
    .iter()
    .enumerate()
    {
        let tok = "\"\\u0001k\\u0001\"";
        let value = format!("\u{1}{{\"id\":{tok},\"n\":{i}}}");
        let k = h
            .req(
                c,
                100.0,
                "put",
                vec![
                    "pessoas".into(),
                    PVal::Null,
                    value.into_bytes().into(),
                    PVal::list([
                        ikeys("email", vec![skey(email)]),
                        ikeys("tags", tags.iter().map(|t| skey(t)).collect()),
                    ]),
                    true.into(),
                    tok.into(),
                ],
            )
            .unwrap();
        assert_eq!(k.as_bytes(), Some(&encode_number(i as f64 + 1.0)[..]));
    }
    h.ok(c, "idb.commit", vec![n(100.0)]);
    conn
}

#[test]
fn upgrade_put_persist_and_query() {
    let dir = tmp("persist");
    {
        let h = H::new(Some(dir.clone()));
        h.client(1, "https://a.test");
        setup(&h, 1);
        // Chave injetada no lugar do marcador.
        h.ok(
            1,
            "idb.begin",
            vec![
                n(1.0),
                n(5.0),
                "readonly".into(),
                PVal::list(["pessoas".into()]),
                "default".into(),
            ],
        );
        let v = h
            .req(
                1,
                5.0,
                "get",
                vec![
                    "pessoas".into(),
                    PVal::Null,
                    range(
                        Some(encode_number(2.0)),
                        Some(encode_number(2.0)),
                        false,
                        false,
                    ),
                ],
            )
            .unwrap();
        assert_eq!(
            std::str::from_utf8(v.as_bytes().unwrap()).unwrap(),
            "\u{1}{\"id\":2,\"n\":1}"
        );
        h.ok(1, "idb.commit", vec![n(5.0)]);
    }
    // Outro serviço no mesmo perfil (reinício do navegador).
    let h = H::new(Some(dir.clone()));
    h.client(2, "https://a.test");
    let dbs = h.ok(2, "idb.databases", vec![]);
    assert_eq!(dbs.at(0).at(0).as_str(), Some("app"));
    let r = h.ok(2, "idb.open", vec!["app".into(), PVal::Null, n(1.0)]);
    assert_eq!(r.at(2).as_bool(), Some(false));
    assert_eq!(r.at(1).as_num(), Some(1.0));
    let meta = r.at(4);
    assert_eq!(meta.at(0).at(0).as_str(), Some("pessoas"));
    assert_eq!(meta.at(0).at(3).as_list().unwrap().len(), 2);
    let conn = r.at(0).as_num().unwrap();
    h.ok(
        2,
        "idb.begin",
        vec![
            n(conn),
            n(1.0),
            "readwrite".into(),
            PVal::list(["pessoas".into()]),
            "strict".into(),
        ],
    );
    // Índice único: get pela chave do índice.
    let v = h
        .req(
            2,
            1.0,
            "getKey",
            vec![
                "pessoas".into(),
                "email".into(),
                range(Some(skey("caio@x")), Some(skey("caio@x")), false, false),
            ],
        )
        .unwrap();
    assert_eq!(v.as_bytes(), Some(&encode_number(3.0)[..]));
    // multiEntry: "a" aparece em 1 e 3.
    let c = h
        .req(
            2,
            1.0,
            "count",
            vec![
                "pessoas".into(),
                "tags".into(),
                range(Some(skey("a")), Some(skey("a")), false, false),
            ],
        )
        .unwrap();
    assert_eq!(c.as_num(), Some(2.0));
    let keys = h
        .req(
            2,
            1.0,
            "getAllKeys",
            vec![
                "pessoas".into(),
                PVal::Null,
                range(Some(encode_number(1.0)), None, true, false),
                PVal::Null,
            ],
        )
        .unwrap();
    assert_eq!(keys.as_list().unwrap().len(), 2);
    // Único violado.
    let e = h.req(
        2,
        1.0,
        "put",
        vec![
            "pessoas".into(),
            b(encode_number(9.0)),
            b"{}".to_vec().into(),
            PVal::list([ikeys("email", vec![skey("ana@x")])]),
            false.into(),
            PVal::Null,
        ],
    );
    assert!(e.unwrap_err().starts_with("ConstraintError"));
    // add numa chave que existe.
    let e = h.req(
        2,
        1.0,
        "put",
        vec![
            "pessoas".into(),
            b(encode_number(1.0)),
            b"{}".to_vec().into(),
            PVal::List(vec![]),
            true.into(),
            PVal::Null,
        ],
    );
    assert!(e.unwrap_err().starts_with("ConstraintError"));
    // Chave explícita maior empurra o gerador.
    h.req(
        2,
        1.0,
        "put",
        vec![
            "pessoas".into(),
            b(encode_number(10.0)),
            b"{}".to_vec().into(),
            PVal::List(vec![]),
            false.into(),
            PVal::Null,
        ],
    )
    .unwrap();
    let k = h
        .req(
            2,
            1.0,
            "put",
            vec![
                "pessoas".into(),
                PVal::Null,
                b"{\"id\":0}".to_vec().into(),
                PVal::List(vec![]),
                false.into(),
                PVal::Null,
            ],
        )
        .unwrap();
    assert_eq!(k.as_bytes(), Some(&encode_number(11.0)[..]));
    h.ok(2, "idb.commit", vec![n(1.0)]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cursors_in_every_direction() {
    let h = H::new(None);
    h.client(1, "https://a.test");
    let conn = setup(&h, 1);
    h.ok(
        1,
        "idb.begin",
        vec![
            n(conn),
            n(2.0),
            "readonly".into(),
            PVal::list(["pessoas".into()]),
            "default".into(),
        ],
    );
    let step = |dir: &str,
                pos: Option<(Vec<u8>, Vec<u8>)>,
                unique_index: bool|
     -> Option<(Vec<u8>, Vec<u8>)> {
        let (pk, ppk) = match pos {
            Some((a, b)) => (PVal::Bytes(a), PVal::Bytes(b)),
            None => (PVal::Null, PVal::Null),
        };
        let r = h
            .req(
                1,
                2.0,
                "cursor",
                vec![
                    "pessoas".into(),
                    if unique_index {
                        "tags".into()
                    } else {
                        PVal::Null
                    },
                    PVal::Null,
                    dir.into(),
                    true.into(),
                    pk,
                    ppk,
                    PVal::Null,
                    PVal::Null,
                    n(1.0),
                ],
            )
            .unwrap();
        if r.is_null() {
            None
        } else {
            Some((
                r.at(0).as_bytes().unwrap().to_vec(),
                r.at(1).as_bytes().unwrap().to_vec(),
            ))
        }
    };
    let walk = |dir: &str, ix: bool| -> Vec<(Vec<u8>, Vec<u8>)> {
        let mut out = Vec::new();
        let mut pos = None;
        while let Some(p) = step(dir, pos.clone(), ix) {
            out.push(p.clone());
            pos = Some(p);
            assert!(out.len() < 20);
        }
        out
    };
    let (a, bb, c) = (skey("a"), skey("b"), skey("c"));
    let (k1, k2, k3) = (encode_number(1.0), encode_number(2.0), encode_number(3.0));
    assert_eq!(walk("next", false).len(), 3);
    assert_eq!(walk("prev", false)[0].0, k3);
    // tags: a→{1,3}, b→{1,2}, c→{3}
    assert_eq!(
        walk("next", true),
        vec![
            (a.clone(), k1.clone()),
            (a.clone(), k3.clone()),
            (bb.clone(), k1.clone()),
            (bb.clone(), k2.clone()),
            (c.clone(), k3.clone())
        ]
    );
    assert_eq!(
        walk("nextunique", true),
        vec![
            (a.clone(), k1.clone()),
            (bb.clone(), k1.clone()),
            (c.clone(), k3.clone())
        ]
    );
    assert_eq!(
        walk("prev", true),
        vec![
            (c.clone(), k3.clone()),
            (bb.clone(), k2.clone()),
            (bb.clone(), k1.clone()),
            (a.clone(), k3.clone()),
            (a.clone(), k1.clone())
        ]
    );
    assert_eq!(
        walk("prevunique", true),
        vec![(c, k3.clone()), (bb.clone(), k1.clone()), (a, k1.clone())]
    );
    // continue(key) e advance(2).
    let r = h
        .req(
            1,
            2.0,
            "cursor",
            vec![
                "pessoas".into(),
                "tags".into(),
                PVal::Null,
                "next".into(),
                false.into(),
                PVal::Null,
                PVal::Null,
                b(bb.clone()),
                PVal::Null,
                n(1.0),
            ],
        )
        .unwrap();
    assert_eq!(r.at(1).as_bytes(), Some(&k1[..]));
    assert!(r.at(2).as_bytes().is_some(), "valor junto");
    let r = h
        .req(
            1,
            2.0,
            "cursor",
            vec![
                "pessoas".into(),
                PVal::Null,
                PVal::Null,
                "next".into(),
                true.into(),
                b(k1.clone()),
                b(k1),
                PVal::Null,
                PVal::Null,
                n(2.0),
            ],
        )
        .unwrap();
    assert_eq!(r.at(0).as_bytes(), Some(&k3[..]));
}

#[test]
fn abort_undoes_writes_and_failed_upgrade_leaves_nothing() {
    let h = H::new(None);
    h.client(1, "https://a.test");
    let conn = setup(&h, 1);
    h.ok(
        1,
        "idb.begin",
        vec![
            n(conn),
            n(3.0),
            "readwrite".into(),
            PVal::list(["pessoas".into()]),
            "default".into(),
        ],
    );
    h.req(1, 3.0, "delete", vec!["pessoas".into(), PVal::Null])
        .unwrap();
    assert_eq!(
        h.req(
            1,
            3.0,
            "count",
            vec!["pessoas".into(), PVal::Null, PVal::Null]
        )
        .unwrap()
        .as_num(),
        Some(0.0)
    );
    h.ok(1, "idb.abort", vec![n(3.0)]);
    h.ok(
        1,
        "idb.begin",
        vec![
            n(conn),
            n(4.0),
            "readonly".into(),
            PVal::list(["pessoas".into()]),
            "default".into(),
        ],
    );
    assert_eq!(
        h.req(
            1,
            4.0,
            "count",
            vec!["pessoas".into(), PVal::Null, PVal::Null]
        )
        .unwrap()
        .as_num(),
        Some(3.0)
    );
    // Índice também voltou.
    assert_eq!(
        h.req(
            1,
            4.0,
            "count",
            vec!["pessoas".into(), "tags".into(), PVal::Null]
        )
        .unwrap()
        .as_num(),
        Some(5.0)
    );
    h.ok(1, "idb.commit", vec![n(4.0)]);

    // Atualização abortada de um banco novo: o banco não fica.
    let r = h.ok(1, "idb.open", vec!["novo".into(), n(1.0), n(50.0)]);
    assert_eq!(r.at(2).as_bool(), Some(true));
    h.req(
        1,
        50.0,
        "createStore",
        vec!["x".into(), PVal::Null, false.into()],
    )
    .unwrap();
    h.ok(1, "idb.abort", vec![n(50.0)]);
    let dbs = h.ok(1, "idb.databases", vec![]);
    assert_eq!(dbs.as_list().unwrap().len(), 1);
}

#[test]
fn versionchange_blocked_and_cross_client_scheduling() {
    let h = H::new(None);
    let ev_a = h.client(1, "https://a.test");
    let ev_b = h.client(2, "https://a.test");
    let conn_a = setup(&h, 1);
    // B abre a mesma versão (sem atualizar).
    let rb = h.ok(2, "idb.open", vec!["app".into(), n(1.0), n(7.0)]);
    let conn_b = rb.at(0).as_num().unwrap();

    // Escalonamento: A começa uma escrita; a de B no mesmo depósito espera.
    h.ok(
        1,
        "idb.begin",
        vec![
            n(conn_a),
            n(10.0),
            "readwrite".into(),
            PVal::list(["pessoas".into()]),
            "default".into(),
        ],
    );
    h.ok(
        2,
        "idb.begin",
        vec![
            n(conn_b),
            n(10.0),
            "readwrite".into(),
            PVal::list(["pessoas".into()]),
            "default".into(),
        ],
    );
    h.req(
        1,
        10.0,
        "delete",
        vec![
            "pessoas".into(),
            range(
                Some(encode_number(1.0)),
                Some(encode_number(1.0)),
                false,
                false,
            ),
        ],
    )
    .unwrap();
    let waiting = h.try_call(
        2,
        "idb.req",
        vec![
            n(10.0),
            "count".into(),
            "pessoas".into(),
            PVal::Null,
            PVal::Null,
        ],
    );
    assert!(waiting.try_recv().is_err(), "B tem de esperar A");
    h.ok(1, "idb.commit", vec![n(10.0)]);
    assert_eq!(
        waiting.try_recv().unwrap().unwrap().as_num(),
        Some(2.0),
        "B vê o que A gravou"
    );
    h.ok(2, "idb.commit", vec![n(10.0)]);

    // A pede a versão 2: B recebe versionchange.
    let open = h.try_call(1, "idb.open", vec!["app".into(), n(2.0), n(200.0)]);
    assert!(open.try_recv().is_err());
    assert!(ev_b
        .lock()
        .unwrap()
        .iter()
        .any(|(n, d)| n == "idb.versionchange" && d.at(2).as_num() == Some(2.0)));
    // A conexão antiga do próprio A também recebe.
    assert!(ev_a
        .lock()
        .unwrap()
        .iter()
        .any(|(n, _)| n == "idb.versionchange"));
    h.ok(1, "idb.close", vec![n(conn_a)]);
    // B reconhece sem fechar: A recebe blocked.
    h.ok(2, "idb.vcack", vec![n(conn_b)]);
    assert!(ev_a
        .lock()
        .unwrap()
        .iter()
        .any(|(n, d)| n == "idb.blocked" && d.at(0).as_num() == Some(200.0)));
    assert!(open.try_recv().is_err());
    // B fecha: a atualização começa.
    h.ok(2, "idb.close", vec![n(conn_b)]);
    let r = open.try_recv().unwrap().unwrap();
    assert_eq!(r.at(2).as_bool(), Some(true));
    assert_eq!(r.at(3).as_num(), Some(1.0));
    h.ok(1, "idb.commit", vec![n(200.0)]);
    // Versão menor que a atual: VersionError.
    let e = h.call(2, "idb.open", vec!["app".into(), n(1.0), n(8.0)]);
    assert!(e.unwrap_err().starts_with("VersionError"));
    // Outra origem não vê o banco.
    h.client(3, "https://b.test");
    assert_eq!(h.ok(3, "idb.databases", vec![]).as_list().unwrap().len(), 0);
}

#[test]
fn detach_aborts_and_releases() {
    let h = H::new(None);
    h.client(1, "https://a.test");
    h.client(2, "https://a.test");
    let conn = setup(&h, 1);
    h.ok(
        1,
        "idb.begin",
        vec![
            n(conn),
            n(9.0),
            "readwrite".into(),
            PVal::list(["pessoas".into()]),
            "default".into(),
        ],
    );
    h.req(1, 9.0, "clear", vec!["pessoas".into()]).unwrap();
    // A aba caiu: a escrita é desfeita e o banco pode atualizar.
    h.svc.detach(1);
    let r = h.ok(2, "idb.open", vec!["app".into(), n(3.0), n(1.0)]);
    assert_eq!(r.at(2).as_bool(), Some(true));
    assert_eq!(
        h.req(
            2,
            1.0,
            "count",
            vec!["pessoas".into(), PVal::Null, PVal::Null]
        )
        .unwrap()
        .as_num(),
        Some(3.0)
    );
}

#[test]
fn torn_log_keeps_last_committed_state() {
    let dir = tmp("torn");
    {
        let h = H::new(Some(dir.clone()));
        h.client(1, "https://a.test");
        setup(&h, 1);
    }
    // Lixo no fim do arquivo do banco (queda no meio de uma gravação).
    let idb_dir = dir.join("idb").join(log::hash_name("https://a.test"));
    let f = std::fs::read_dir(&idb_dir)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let mut data = std::fs::read(&f).unwrap();
    data.extend_from_slice(&[40, 0, 0, 0, 1, 2, 3, 4, 9, 9]);
    std::fs::write(&f, data).unwrap();
    let h = H::new(Some(dir.clone()));
    h.client(1, "https://a.test");
    let r = h.ok(1, "idb.open", vec!["app".into(), PVal::Null, n(1.0)]);
    let conn = r.at(0).as_num().unwrap();
    h.ok(
        1,
        "idb.begin",
        vec![
            n(conn),
            n(2.0),
            "readonly".into(),
            PVal::list(["pessoas".into()]),
            "default".into(),
        ],
    );
    assert_eq!(
        h.req(
            1,
            2.0,
            "count",
            vec!["pessoas".into(), PVal::Null, PVal::Null]
        )
        .unwrap()
        .as_num(),
        Some(3.0)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn quota_is_enforced_at_commit() {
    let h = H::new(None);
    h.svc.set_quota(64 << 10);
    h.client(1, "https://a.test");
    let conn = setup(&h, 1);
    h.ok(
        1,
        "idb.begin",
        vec![
            n(conn),
            n(2.0),
            "readwrite".into(),
            PVal::list(["pessoas".into()]),
            "default".into(),
        ],
    );
    h.req(
        1,
        2.0,
        "put",
        vec![
            "pessoas".into(),
            b(encode_number(50.0)),
            vec![b'x'; 100 << 10].into(),
            PVal::List(vec![]),
            false.into(),
            PVal::Null,
        ],
    )
    .unwrap();
    let e = h.call(1, "idb.commit", vec![n(2.0)]);
    assert!(e.unwrap_err().starts_with("QuotaExceededError"));
    let est = h.ok(1, "storage.estimate", vec![]);
    assert!(est.at(0).as_num().unwrap() < (64 << 10) as f64);
    assert_eq!(est.at(1).as_num(), Some((64 << 10) as f64));
}

#[test]
fn cache_api_match_vary_and_persistence() {
    let dir = tmp("cache");
    let entry = |url: &str, vary: Option<&str>, lang: &str, body: &str| -> PVal {
        let mut rh = vec![PVal::list(["content-type".into(), "text/plain".into()])];
        if let Some(v) = vary {
            rh.push(PVal::list(["vary".into(), v.into()]));
        }
        PVal::list([
            url.into(),
            "GET".into(),
            PVal::list([PVal::list(["accept-language".into(), lang.into()])]),
            url.into(),
            n(200.0),
            "OK".into(),
            PVal::List(rh),
            "basic".into(),
            body.as_bytes().to_vec().into(),
        ])
    };
    let q = |url: &str, lang: &str, ignore_search: bool, ignore_vary: bool| -> Vec<PVal> {
        vec![
            url.into(),
            "GET".into(),
            PVal::list([PVal::list(["Accept-Language".into(), lang.into()])]),
            ignore_search.into(),
            false.into(),
            ignore_vary.into(),
        ]
    };
    {
        let h = H::new(Some(dir.clone()));
        h.client(1, "https://a.test");
        h.ok(1, "cache.open", vec!["v1".into()]);
        h.ok(
            1,
            "cache.put",
            vec![
                "v1".into(),
                PVal::list([
                    entry("https://a.test/app.js?v=1", None, "pt", "js!"),
                    entry("https://a.test/i18n", Some("Accept-Language"), "pt", "olá"),
                ]),
            ],
        );
        let mut a = vec![PVal::Null];
        a.extend(q("https://a.test/app.js", "pt", true, false));
        a.push(false.into());
        let r = h.ok(1, "cache.match", a);
        assert_eq!(r.at(0).at(5).as_bytes(), Some(&b"js!"[..]));
        // Vary: outro idioma não casa, a menos de ignoreVary.
        let mut a = vec!["v1".into()];
        a.extend(q("https://a.test/i18n", "en", false, false));
        a.push(false.into());
        assert!(h.ok(1, "cache.match", a).as_list().unwrap().is_empty());
        let mut a = vec!["v1".into()];
        a.extend(q("https://a.test/i18n#x", "en", false, true));
        a.push(false.into());
        assert_eq!(h.ok(1, "cache.match", a).as_list().unwrap().len(), 1);
        // Substituir a mesma URL não duplica.
        h.ok(
            1,
            "cache.put",
            vec![
                "v1".into(),
                PVal::list([entry("https://a.test/app.js?v=1", None, "pt", "js2")]),
            ],
        );
        let reqs = h.ok(1, "cache.requests", vec!["v1".into(), PVal::Null]);
        assert_eq!(reqs.as_list().unwrap().len(), 2);
    }
    let h = H::new(Some(dir.clone()));
    h.client(1, "https://a.test");
    assert_eq!(h.ok(1, "cache.keys", vec![]).at(0).as_str(), Some("v1"));
    let mut a = vec!["v1".into()];
    a.extend(q("https://a.test/app.js?v=1", "pt", false, false));
    a.push(false.into());
    assert_eq!(
        h.ok(1, "cache.match", a).at(0).at(5).as_bytes(),
        Some(&b"js2"[..])
    );
    let mut a = vec!["v1".into()];
    a.extend(q("https://a.test/app.js?v=1", "pt", false, false));
    assert_eq!(h.ok(1, "cache.remove", a).as_bool(), Some(true));
    assert_eq!(
        h.ok(1, "cache.drop", vec!["v1".into()]).as_bool(),
        Some(true)
    );
    assert!(h.ok(1, "cache.keys", vec![]).as_list().unwrap().is_empty());
    // Sem corpos órfãos.
    let cdir = dir.join("cache").join(log::hash_name("https://a.test"));
    let bodies = std::fs::read_dir(&cdir)
        .unwrap()
        .flatten()
        .filter(|f| f.file_name().to_string_lossy().ends_with(".body"))
        .count();
    assert_eq!(bodies, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn broadcast_reaches_same_origin_only() {
    let h = H::new(None);
    let a = h.client(1, "https://a.test");
    let b2 = h.client(2, "https://a.test");
    let c = h.client(3, "https://b.test");
    h.ok(1, "bc.post", vec!["canal".into(), "\"oi\"".into()]);
    assert!(a.lock().unwrap().is_empty());
    assert_eq!(b2.lock().unwrap()[0].0, "bc.message");
    assert!(c.lock().unwrap().is_empty());
    // Sem origem, nada.
    assert!(h.call(99, "idb.databases", vec![]).is_err());
}

/// Tudo, um site ou um período: some da memória e do disco, e quem está
/// aberto continua podendo guardar.
#[test]
fn clearing_leaves_nothing_in_memory_or_on_disk() {
    let dir = tmp("limpa");
    let fill = |h: &H, c: ClientId| {
        setup(h, c);
        h.ok(c, "cache.open", vec!["c".into()]);
    };
    let folders = || {
        ["idb", "cache"]
            .iter()
            .flat_map(|d| std::fs::read_dir(dir.join(d)).into_iter().flatten())
            .count()
    };
    let has = |h: &H, o: &str| h.svc.inspect(o) != h.svc.inspect("https://nunca.test");
    {
        let h = H::new(Some(dir.clone()));
        let _a = h.client(1, "https://a.test");
        let _b = h.client(2, "https://b.test");
        fill(&h, 1);
        fill(&h, 2);
        let of = |o: &str| o == "https://a.test";
        let pick = Pick {
            of: Some(&of),
            ..Pick::default()
        };
        h.svc.clear(&pick);
        assert!(!has(&h, "https://a.test") && has(&h, "https://b.test"));
        assert_eq!(folders(), 2);
        fill(&h, 1);
        assert!(has(&h, "https://a.test"));
    }
    // Outra execução: a lista de nomes ainda diz de quem são as pastas.
    let h = H::new(Some(dir.clone()));
    let of = |o: &str| o.ends_with("a.test");
    h.svc.clear(&Pick {
        of: Some(&of),
        ..Pick::default()
    });
    assert_eq!(folders(), 2);
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
    h.svc.clear(&Pick {
        since: Some(later),
        ..Pick::default()
    });
    assert!(has(&h, "https://b.test"), "nada mudou nesse período");
    // Sem a lista (dados de uma versão antiga), "tudo" ainda é tudo.
    drop(h);
    std::fs::remove_file(dir.join("origins.txt")).unwrap();
    let h = H::new(Some(dir.clone()));
    h.svc.clear(&Pick::default());
    assert_eq!(folders(), 0);
    h.svc.freeze();
    let _b = h.client(3, "https://b.test");
    assert!(h.call(3, "cache.open", vec!["c".into()]).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}
