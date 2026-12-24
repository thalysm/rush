//! Eventos que a página espera na hora e na ordem certas: scripts em ordem,
//! imagens e folhas que chegam, ponteiro, animações e formulários.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rush_engine::{Page, Resource, ResourceLoader};
use rush_gfx::{FontSpec, LineMetrics, TextMeasurer};
use rush_webapi::{Button, Modifiers, Options, WebRuntime};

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

/// Cada letra tem 10 × 10.
struct Dez;

impl TextMeasurer for Dez {
    fn advance(&self, text: &str, _: &FontSpec) -> f32 {
        text.chars().count() as f32 * 10.0
    }
    fn line_metrics(&self, _: &FontSpec) -> LineMetrics {
        LineMetrics {
            ascent: 15.0,
            descent: 5.0,
            line_gap: 0.0,
        }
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

    fn layout(&mut self) {
        let _ = self.web.layout(&mut self.page, 800.0, 600.0, &Dez);
    }

    fn mover(&mut self, x: f32, y: f32) {
        self.web.mouse_move(&mut self.page, x, y);
    }

    fn descer(&mut self, x: f32, y: f32) {
        self.web
            .mouse_down(&mut self.page, x, y, Button::Left, Modifiers::default());
    }

    fn subir(&mut self, x: f32, y: f32) {
        self.web
            .mouse_up(&mut self.page, x, y, Button::Left, Modifiers::default());
    }

    /// O que a página anotou em `ordem` desde a última leitura.
    fn anotado(&mut self) -> String {
        self.js("ordem.splice(0).join(' ')")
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

/// Três caixas de 100 × 100 lado a lado; a primeira com duas metades.
const CAIXAS: &str = "<style>body{margin:0} div div{height:50px}
    #a,#b,#c{position:absolute;top:0;width:100px;height:100px} #b{left:100px} #c{left:200px}</style>
    <div id=a><div id=a1></div><div id=a2></div></div><div id=b></div><div id=c></div>
    <script>var ordem = [];
    function ouvir(tipos, f) {
      for (const t of tipos.split(' ')) document.addEventListener(t, e => ordem.push(f(e)), true);
    }</script>";

#[test]
fn clique_vai_para_o_ancestral_comum_e_conta() {
    let mut a = Aba::new(CAIXAS);
    a.layout();
    a.js("ouvir('mousedown mouseup click dblclick', e => e.type + '@' + (e.target.id || e.target.tagName) + e.detail)");
    a.descer(10.0, 10.0);
    a.subir(10.0, 80.0);
    assert_eq!(a.anotado(), "mousedown@a11 mouseup@a21 click@a1");
    // Duas caixas irmãs: o clique é do pai.
    a.descer(110.0, 10.0);
    a.subir(210.0, 10.0);
    assert_eq!(a.anotado(), "mousedown@b1 mouseup@c1 click@BODY1");
    for _ in 0..3 {
        a.descer(150.0, 50.0);
        a.subir(150.0, 50.0);
    }
    assert_eq!(
        a.anotado(),
        "mousedown@b1 mouseup@b1 click@b1 \
         mousedown@b2 mouseup@b2 click@b2 dblclick@b2 \
         mousedown@b3 mouseup@b3 click@b3"
    );
}

#[test]
fn quem_captura_o_ponteiro_recebe_tudo_ate_soltar() {
    let mut a = Aba::new(CAIXAS);
    a.layout();
    a.js("ouvir('pointerdown pointermove pointerup gotpointercapture lostpointercapture mousemove click',
            e => e.type + '@' + e.target.id + ':' + e.buttons + (e.type.endsWith('move') ? ',' + e.movementX + ',' + (e.pressure ?? '') : ''))");
    a.js("b.onpointerdown = e => b.setPointerCapture(e.pointerId)");
    a.mover(110.0, 10.0);
    a.descer(110.0, 10.0);
    assert_eq!(a.js("b.hasPointerCapture(1)"), "true");
    a.mover(250.0, 10.0);
    a.subir(250.0, 10.0);
    a.mover(240.0, 10.0);
    assert_eq!(
        a.anotado(),
        "pointermove@b:0,0,0 mousemove@b:0,0, pointerdown@b:1 gotpointercapture@b:1 \
         pointermove@b:1,140,0.5 mousemove@b:1,140, pointerup@b:0 lostpointercapture@b:0 click@b:0 \
         pointermove@c:0,-10,0 mousemove@c:0,-10,"
    );
    assert_eq!(a.js("b.hasPointerCapture(1)"), "false");
    assert_eq!(
        a.js("(() => { try { b.setPointerCapture(77) } catch (e) { return e.name } })()"),
        "NotFoundError"
    );
}

#[test]
fn pointerdown_cancelado_cala_os_eventos_de_mouse() {
    let mut a = Aba::new(CAIXAS);
    a.layout();
    a.js("b.addEventListener('pointerdown', e => e.preventDefault())");
    a.js(
        "ouvir('pointerdown pointermove pointerup mousedown mousemove mouseup click', e => e.type)",
    );
    a.descer(110.0, 10.0);
    a.mover(120.0, 10.0);
    a.subir(120.0, 10.0);
    a.mover(125.0, 10.0);
    assert_eq!(
        a.anotado(),
        "pointerdown pointermove pointerup click pointermove mousemove"
    );
}

#[test]
fn medidas_de_elemento_recem_inserido() {
    let mut a = Aba::new(CAIXAS);
    a.layout();
    assert_eq!(
        a.js("(() => { const n = document.createElement('i'); n.id = 'novo';
              n.style.cssText = 'position:absolute;left:0;top:0;width:70px;height:20px';
              document.body.append(n);
              new ResizeObserver(l => ordem.push(l[0].contentRect.width)).observe(n);
              const h = document.elementFromPoint(10, 10).id; n.style.left = '500px';
              return [h, document.elementFromPoint(10, 10).id, document.elementFromPoint(510, 10).id]; })()"),
        "novo,a1,novo"
    );
    a.web.run_animation_frame(&mut a.page);
    a.layout();
    a.quieta();
    a.web.run_animation_frame(&mut a.page);
    assert_eq!(a.anotado(), "70");
}
