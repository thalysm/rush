//! Eventos que a página espera na hora e na ordem certas: scripts em ordem,
//! imagens e folhas que chegam, ponteiro, animações e formulários.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rush_engine::{Page, Resource, ResourceLoader};
use rush_webapi::{Options, WebRuntime};

/// Rede de mentira: o endereço diz a demora (`?ms=`) e `falta` não existe.
#[derive(Default)]
struct Rede {
    pedidos: Mutex<Vec<String>>,
}

impl ResourceLoader for Rede {
    fn fetch(&self, url: &str) -> Result<Resource, String> {
        self.pedidos.lock().unwrap().push(url.to_string());
        if let Some(ms) = url.split("ms=").nth(1) {
            std::thread::sleep(Duration::from_millis(ms.parse().unwrap()));
        }
        let name = url.rsplit('/').next().unwrap().split('?').next().unwrap();
        let (kind, body) = match name.rsplit('.').next() {
            _ if name.starts_with("falta") => return Err("não existe".into()),
            Some("js") => ("text/javascript", format!("ordem.push('{name}')")),
            _ => ("text/plain", String::new()),
        };
        Ok(Resource {
            body: body.into_bytes(),
            content_type: kind.into(),
            url: url.into(),
            status: 200,
        })
    }

    fn resolve(&self, base: &str, href: &str) -> Option<String> {
        rush_webapi::url::resolve(base, href)
    }
}

struct Aba {
    page: Page,
    web: WebRuntime,
    rede: Arc<Rede>,
}

impl Aba {
    fn new(html: &str) -> Aba {
        let rede = Arc::new(Rede::default());
        let mut page = Page::from_html("https://exemplo.test/p.html", html, &*rede);
        let web = WebRuntime::new(&mut page, rede.clone(), Options::default());
        let mut aba = Aba { page, web, rede };
        aba.quieta();
        aba
    }

    /// Roda até não haver mais tarefa nem pedido.
    fn quieta(&mut self) {
        let t0 = Instant::now();
        loop {
            self.web
                .run_tasks(&mut self.page, Duration::from_millis(50));
            if self.web.is_quiet() && self.web.network_pending() == 0 {
                return;
            }
            assert!(t0.elapsed() < Duration::from_secs(20), "não sossega");
            self.web.wait_network(Duration::from_millis(5));
        }
    }

    fn js(&mut self, src: &str) -> String {
        self.web
            .eval(&mut self.page, &format!("String({src})"))
            .unwrap_or_else(|e| format!("erro: {e}"))
    }
}

#[test]
fn scripts_inseridos_com_async_false_rodam_em_ordem() {
    let mut a = Aba::new(
        "<script>var ordem = [];
        function por(src, seq) {
          var s = document.createElement('script');
          s.src = src;
          if (seq) s.async = false;
          document.head.append(s);
          return s;
        }
        var padrao = document.createElement('script').async;
        por('a.js?ms=120', true); por('falta.js?ms=20', true).onerror = () => ordem.push('erro');
        por('b.js', true); por('livre.js?ms=40');</script>",
    );
    assert_eq!(a.js("padrao"), "true");
    assert_eq!(a.js("ordem"), "livre.js,a.js,erro,b.js");
    assert_eq!(
        a.js("(() => { const s = document.createElement('script'); s.async = false; const x = s.async; s.async = true; return [x, s.async, s.hasAttribute('async')] })()"),
        "false,true,true"
    );
}
