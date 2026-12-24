//! Testes do isolamento de processos (ADR 0005): o binário `rush` cria um
//! renderer de verdade (processo com sandbox) e carrega uma página servida
//! por um servidor HTTP mínimo em 127.0.0.1.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};

const PAGE: &str = r#"<!doctype html>
<html><head><title>sem JS</title><link rel="stylesheet" href="/s.css"></head>
<body><h1>oi</h1>
<script>
  document.title = "JS " + (1 + 2);
  fetch("/data.json").then(function (r) { return r.json(); }).then(function (d) {
    document.title = "JS " + (1 + 2) + " " + d.value;
  });
</script>
</body></html>"#;

/// Servidor HTTP/1.1 mínimo; anota os caminhos pedidos.
fn serve() -> (u16, Arc<Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let log = log.clone();
            std::thread::spawn(move || {
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut line = String::new();
                if r.read_line(&mut line).is_err() {
                    return;
                }
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                        break;
                    }
                }
                let path = line.split(' ').nth(1).unwrap_or("/").to_string();
                log.lock().unwrap().push(path.clone());
                let (ct, body) = match path.as_str() {
                    "/" => ("text/html; charset=utf-8", PAGE.to_string()),
                    "/s.css" => (
                        "text/css",
                        "html, body { background: rgb(10, 200, 30); margin: 0 }".to_string(),
                    ),
                    "/data.json" => ("application/json", r#"{"value":"ok"}"#.to_string()),
                    _ => ("text/plain", String::new()),
                };
                let status = if path == "/favicon.ico" {
                    "404 Not Found"
                } else {
                    "200 OK"
                };
                let _ = write!(
                    s,
                    "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            });
        }
    });
    (port, seen)
}

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("rush-test-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn rush(profile: &PathBuf) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_rush"));
    // Perfil descartável: o teste não toca nos cookies e no cache do usuário.
    c.env("RUSH_PROFILE", profile)
        .env_remove("RUSH_SINGLE_PROCESS")
        .env_remove("RUSH_NO_SANDBOX")
        .env_remove("RUSH_JS");
    c
}

/// Primeiro pixel (RGB) de um PNG gravado pelo `rush` (deflate "stored").
fn first_pixel(png: &[u8]) -> (u8, u8, u8) {
    let mut at = 8;
    while at + 8 <= png.len() {
        let len = u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as usize;
        if &png[at + 4..at + 8] == b"IDAT" {
            let z = &png[at + 8..at + 8 + len];
            // zlib (2) + cabeçalho do bloco (1) + LEN/NLEN (4) + filtro (1).
            let p = &z[2 + 1 + 4 + 1..];
            return (p[0], p[1], p[2]);
        }
        at += 12 + len;
    }
    panic!("PNG sem IDAT");
}

#[test]
fn renderer_loads_local_page_with_js_and_ipc_network() {
    let (port, seen) = serve();
    let dir = scratch("shot");
    let out = dir.join("page.png");
    let o = rush(&dir.join("perfil"))
        .args(["--shot", &format!("http://127.0.0.1:{port}/")])
        .arg(&out)
        .args(["320", "240", "--isolated", "--js", "--js-ms", "5000"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&o.stdout);
    let stderr = String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success(), "falhou:\n{stdout}\n{stderr}");
    // Rodou num processo separado, com sandbox.
    assert!(stdout.contains("(isolado)"), "{stdout}");
    assert!(stdout.contains("renderer: processo "), "{stdout}");
    if cfg!(windows) {
        assert!(stdout.contains("token restrito"), "{stdout}");
    }
    // O JS rodou no renderer e o `fetch` passou pelo navegador.
    assert!(stdout.contains("título: JS 3 ok"), "{stdout}\n{stderr}");
    let paths = seen.lock().unwrap().clone();
    assert!(paths.iter().any(|p| p == "/s.css"), "{paths:?}");
    assert!(paths.iter().any(|p| p == "/data.json"), "{paths:?}");
    // O CSS chegou: fundo verde.
    let png = std::fs::read(&out).unwrap();
    assert_eq!(first_pixel(&png), (10, 200, 30));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn browser_survives_renderer_crash_and_hang() {
    let (port, _) = serve();
    let dir = scratch("crash");
    let o = rush(&dir.join("perfil"))
        .env("RUSH_HANG_MS", "1500")
        .args(["--selftest-crash", &format!("http://127.0.0.1:{port}/")])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&o.stdout);
    let stderr = String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success(), "falhou:\n{stdout}\n{stderr}");
    assert!(stdout.contains("queda: "), "{stdout}");
    assert!(
        stdout.contains("travamento: \"a página parou de responder\""),
        "{stdout}"
    );
    assert!(
        stdout.contains("recuperado: renderer novo carregou"),
        "{stdout}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rapid_navigation_same_and_cross_site_commits_without_hanging() {
    use rush_ipc::{read_message, write_message, Commit, ToBrowser, ToRenderer, Viewport};
    use std::process::{Child, Stdio};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    struct RendererProc {
        child: Child,
        stdin: std::process::ChildStdin,
        rx: mpsc::Receiver<ToBrowser>,
    }

    impl RendererProc {
        fn spawn(profile: &PathBuf) -> Self {
            let mut child = rush(profile)
                .arg("--renderer")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .spawn()
                .unwrap();
            let stdin = child.stdin.take().unwrap();
            let mut stdout = child.stdout.take().unwrap();
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                while let Ok(Some(bytes)) = read_message(&mut stdout) {
                    if let Ok(msg) = ToBrowser::decode(&bytes) {
                        if tx.send(msg).is_err() {
                            break;
                        }
                    }
                }
            });
            let mut proc = Self { child, stdin, rx };
            match proc.recv_timeout(Duration::from_secs(5)) {
                Some(ToBrowser::Hello { .. }) => {}
                other => panic!("esperava Hello do renderer, veio {other:?}"),
            }
            proc.send(&ToRenderer::Init {
                js: true,
                reduced_motion: false,
            });
            proc.send(&ToRenderer::Resize {
                view: Viewport {
                    width: 320.0,
                    height: 240.0,
                    scale: 1.0,
                },
                surface: None,
            });
            proc.send(&ToRenderer::Visibility(true));
            proc
        }

        fn send(&mut self, msg: &ToRenderer) {
            write_message(&mut self.stdin, &msg.encode()).unwrap();
        }

        fn recv_timeout(&self, timeout: Duration) -> Option<ToBrowser> {
            self.rx.recv_timeout(timeout).ok()
        }

        fn wait_for(
            &self,
            timeout: Duration,
            mut pred: impl FnMut(&ToBrowser) -> bool,
        ) -> ToBrowser {
            let deadline = Instant::now() + timeout;
            while Instant::now() < deadline {
                let left = deadline.saturating_duration_since(Instant::now());
                if let Some(msg) = self.recv_timeout(left) {
                    if pred(&msg) {
                        return msg;
                    }
                }
            }
            panic!("timeout esperando mensagem esperada do renderer");
        }

        fn shutdown(mut self) {
            let _ = write_message(&mut self.stdin, &ToRenderer::Shutdown.encode());
            let _ = self.child.wait();
        }
    }

    let dir = scratch("rapid-nav");
    let profile = dir.join("perfil");
    let timeout = Duration::from_secs(5);

    // 1. A (site 1) com subrecurso lento que nunca é respondido.
    let mut r1 = RendererProc::spawn(&profile);
    r1.send(&ToRenderer::Commit(Commit {
        nav: 1,
        url: "http://site-a.test/a".into(),
        status: 200,
        content_type: "text/html; charset=utf-8".into(),
        body: b"<!doctype html><html><head><link rel=\"stylesheet\" href=\"/slow.css\"><title>A</title></head><body>A</body></html>".to_vec(),
        error: None,
        policy: Vec::new(),
        owner: String::new(),
        referrer: 0,
    }));
    r1.wait_for(
        timeout,
        |m| matches!(m, ToBrowser::Fetch { req, .. } if req.url.ends_with("/slow.css")),
    );

    // 2. Navegação rápida A -> B (mesmo site) sem responder ao /slow.css de A.
    r1.send(&ToRenderer::Commit(Commit {
        nav: 2,
        url: "http://site-a.test/b".into(),
        status: 200,
        content_type: "text/html; charset=utf-8".into(),
        body: b"<!doctype html><html><head><title>Page B</title></head><body>B</body></html>"
            .to_vec(),
        error: None,
        policy: Vec::new(),
        owner: String::new(),
        referrer: 0,
    }));
    let committed_b = r1.wait_for(timeout, |m| {
        matches!(m, ToBrowser::Committed { nav: 2, .. })
    });
    assert!(
        matches!(committed_b, ToBrowser::Committed { nav: 2, ref title, .. } if title == "Page B"),
        "{committed_b:?}"
    );

    // 3. B -> C (outro site, processo novo).
    r1.send(&ToRenderer::Visibility(false));
    let mut r2 = RendererProc::spawn(&profile);
    r2.send(&ToRenderer::Commit(Commit {
        nav: 3,
        url: "http://site-c.test/c".into(),
        status: 200,
        content_type: "text/html; charset=utf-8".into(),
        body: b"<!doctype html><html><head><title>Page C</title></head><body>C</body></html>"
            .to_vec(),
        error: None,
        policy: Vec::new(),
        owner: String::new(),
        referrer: 0,
    }));
    let committed_c = r2.wait_for(timeout, |m| {
        matches!(m, ToBrowser::Committed { nav: 3, .. })
    });
    assert!(
        matches!(committed_c, ToBrowser::Committed { nav: 3, ref title, .. } if title == "Page C"),
        "{committed_c:?}"
    );

    // 4. Voltar C -> B (reaproveita processo do site A).
    r2.shutdown();
    r1.send(&ToRenderer::Visibility(true));
    r1.send(&ToRenderer::Commit(Commit {
        nav: 4,
        url: "http://site-a.test/b".into(),
        status: 200,
        content_type: "text/html; charset=utf-8".into(),
        body: b"<!doctype html><html><head><title>Page B Back</title></head><body>B</body></html>"
            .to_vec(),
        error: None,
        policy: Vec::new(),
        owner: String::new(),
        referrer: 0,
    }));
    let committed_back = r1.wait_for(timeout, |m| {
        matches!(m, ToBrowser::Committed { nav: 4, .. })
    });
    assert!(
        matches!(committed_back, ToBrowser::Committed { nav: 4, ref title, .. } if title == "Page B Back"),
        "{committed_back:?}"
    );

    // 5. Navegação anunciada: o ambiente de JS nasce antes do documento, e
    // a janela muda de tamanho no meio. Serve quando o endereço bate, e é
    // refeito quando não bate (redirecionamento).
    let script = b"<!doctype html><title>x</title><script>document.title = \
        [location.pathname, innerWidth, document.readyState, typeof fetch].join(' ')</script>";
    for (nav, asked, got) in [(5, "/d", "/d"), (6, "/e", "/f")] {
        r1.send(&ToRenderer::Expect {
            nav,
            url: format!("http://site-a.test{asked}"),
        });
        let width = 300.0 + nav as f32;
        r1.send(&ToRenderer::Resize {
            view: Viewport {
                width,
                height: 240.0,
                scale: 1.0,
            },
            surface: None,
        });
        r1.send(&ToRenderer::Commit(Commit {
            nav,
            url: format!("http://site-a.test{got}"),
            status: 200,
            content_type: "text/html; charset=utf-8".into(),
            body: script.to_vec(),
            error: None,
            policy: Vec::new(),
            owner: String::new(),
            referrer: 0,
        }));
        let want = format!("{got} {width} loading function");
        r1.wait_for(timeout, |m| match m {
            ToBrowser::Committed { nav: n, title, .. } if *n == nav => *title == want,
            ToBrowser::Title(title) => *title == want,
            _ => false,
        });
    }

    r1.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}
