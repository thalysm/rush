//! Eventos que a página espera na hora e na ordem certas: scripts em ordem,
//! imagens e folhas que chegam, ponteiro, animações e formulários.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rush_engine::live::{AnimEvent, Control, Effect, Kind, Live, Watch};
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
            Some("css") => {
                let class = name.trim_end_matches(".css");
                ("text/css", format!(".{class}{{width:7px}}"))
            }
            Some("svg") => ("image/svg+xml", "<svg width=40 height=30></svg>".into()),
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
        let mut aba = Aba::com(html, Options::default());
        aba.quieta();
        aba
    }

    /// Sem rodar nada ainda.
    fn com(html: &str, opts: Options) -> Aba {
        let rede = Arc::new(Rede::default());
        let mut page = Page::from_html("https://exemplo.test/p.html", html, &*rede);
        let web = WebRuntime::new(&mut page, rede.clone(), opts);
        Aba { page, web, rede }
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
            .unwrap_or_else(|e| panic!("{e}: {src}"))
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
        por('a.js?ms=600', true); por('falta.js?ms=20', true).onerror = () => ordem.push('erro');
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
fn which_conta_os_botoes_a_partir_de_um() {
    let mut a = Aba::new(
        "<body style='margin:0;height:300px'><script>var ordem = [];
        for (const t of ['mousemove', 'mousedown', 'mouseup', 'click'])
          addEventListener(t, e => ordem.push(t + e.which));</script>",
    );
    a.layout();
    a.mover(5.0, 5.0);
    a.descer(5.0, 5.0);
    a.mover(9.0, 5.0);
    a.subir(9.0, 5.0);
    assert_eq!(
        a.anotado(),
        "mousemove0 mousedown1 mousemove1 mouseup1 click1"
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

#[test]
fn imagens_avisam_quando_chegam_de_verdade() {
    let mut a = Aba::new(
        "<script>var ordem = []; const ver = (n, i) => ordem.push(n + i.naturalWidth + i.complete);
        onload = () => ordem.push('janela');
        function nova(src, n) {
          const i = new Image();
          i.onload = () => ver(n, i); i.onerror = () => ver('erro-' + n, i);
          i.src = src;
          return i;
        }</script>
        <img src='html.svg?ms=200' onload=\"ver('html', this)\" onerror=\"ver('erro', this)\">
        <img src='falta.svg' onload=\"ver('404', this)\" onerror=\"ver('erro', this)\">
        <script>
        ver('ja', nova('js.svg?ms=900', 'js'));
        ver('sem', new Image());
        const d = new Image(); d.src = 'dec.svg?ms=500'; d.decode().then(() => ver('decode', d));
        const e = new Image(); e.src = 'falta2.svg'; e.decode().catch(x => ordem.push(x.name));
        </script>",
    );
    assert_eq!(
        a.anotado(),
        "ja0false sem0true erro0true EncodingError html40true decode40true js40true janela"
    );
    // A mesma de novo: já está pronta, e o `load` sai do mesmo jeito.
    a.js("ver('ja', nova('js.svg?ms=900', 'js'))");
    a.quieta();
    assert_eq!(a.anotado(), "ja40true js40true");
    // Trocar o `src` antes de chegar: só o último avisa.
    a.js("nova('x.svg?ms=50', 'x').src = 'y.svg'");
    a.quieta();
    assert_eq!(a.anotado(), "x40true");
}

#[test]
fn imagens_do_documento_esperam_o_embutidor() {
    let opts = Options {
        page_images: true,
        ..Options::default()
    };
    let mut a = Aba::com(
        "<script>var ordem = []; onload = () => ordem.push('janela');
        document.addEventListener('load', e => ordem.push(e.target.id + e.target.naturalWidth), true);
        document.addEventListener('error', e => ordem.push('erro-' + e.target.id), true);</script>
        <img id=vista src=vista.svg><img id=some src=some.svg style='display:none'>
        <img id=longe loading=lazy src=longe.svg><img id=ruim src=ruim.svg>",
        opts,
    );
    a.quieta();
    assert!(a.rede.pedidos.lock().unwrap().is_empty());
    assert_eq!(a.js("[vista.complete, longe.complete]"), "false,false");
    // O layout só usa a primeira e a última: a escondida é buscada aqui.
    let pedidas = ["vista.svg", "ruim.svg"].map(String::from).into();
    a.web.images_wanted(&mut a.page, &pedidas);
    a.quieta();
    assert_eq!(
        *a.rede.pedidos.lock().unwrap(),
        ["https://exemplo.test/some.svg"]
    );
    assert_eq!(a.anotado(), "some40");
    a.web.images_settled(
        &mut a.page,
        &[
            ("vista.svg".into(), Some((8.0, 4.0))),
            ("ruim.svg".into(), None),
        ],
    );
    a.quieta();
    // A preguiçosa não segura o `load` da janela.
    assert_eq!(a.anotado(), "vista8 erro-ruim janela");
    assert_eq!(a.js("[ruim.complete, longe.complete]"), "true,false");
    a.web
        .images_settled(&mut a.page, &[("longe.svg".into(), Some((2.0, 2.0)))]);
    a.quieta();
    assert_eq!(a.anotado(), "longe2");
    // Pôr o mesmo `src` de novo tenta outra vez.
    a.js("ruim.src = 'ruim.svg'");
    assert_eq!(a.web.images_again(), ["ruim.svg"]);
}

#[test]
fn imagem_largada_ainda_avisa() {
    let mut a = Aba::new("<script>var ordem = [];</script>");
    a.js("(() => { new Image().src = 'a.svg'; const i = new Image(); i.onload = () => ordem.push('foi'); i.src = 'z.svg?ms=300'; })()");
    a.web.collect_garbage(&mut a.page);
    a.quieta();
    assert_eq!(a.anotado(), "foi");
}

#[test]
fn link_avisa_o_que_carregou() {
    let mut a = Aba::new(
        "<script>var ordem = []; onload = () => ordem.push('janela')</script>
        <link rel=preload as=style href='pre.css?ms=30' onload=\"ordem.push('pre'); this.onload = null; this.rel = 'stylesheet'\">
        <link rel=stylesheet media=print href=imp.css onload=\"ordem.push('imp'); this.media = 'all'\">
        <link rel=stylesheet href=um.css onload=\"ordem.push('um')\">
        <link rel=stylesheet href=falta.css onload=\"ordem.push('?')\" onerror=\"ordem.push('erro')\">
        <link rel=preload as=font href=f.woff2 onload=\"ordem.push('fonte')\">
        <p class=pre></p><p class=imp></p><p class=um></p>",
    );
    // A fonte pré-carregada não segura o `load` da janela.
    let mut veio: Vec<String> = a.anotado().split(' ').map(String::from).collect();
    let fonte = veio.iter().position(|v| v == "fonte").expect("fonte");
    veio.remove(fonte);
    let fim = veio.pop();
    veio.sort();
    assert_eq!(veio, ["erro", "imp", "pre", "um"]);
    assert_eq!(fim.as_deref(), Some("janela"));
    assert_eq!(
        a.js("[...document.querySelectorAll('p')].map(p => getComputedStyle(p).width)"),
        "7px,7px,7px"
    );
    // Trocar só o `media` não repete o aviso.
    a.js("document.querySelectorAll('link')[1].media = 'screen'");
    a.quieta();
    assert_eq!(a.anotado(), "");
}

fn no(a: &Aba, id: &str) -> rush_dom::NodeId {
    let doc = &a.page.doc;
    let mut all = doc.descendants(rush_dom::NodeId::ROOT);
    all.find(|&n| doc.element(n).and_then(|e| e.id()) == Some(id))
        .unwrap()
}

/// Uma volta do embutidor: põe as animações do motor (`now`, em ms) em dia
/// com a página, como o renderer faz a cada rodada.
fn animar(a: &mut Aba, live: &mut Live, w: &mut Watch, now: f64) -> Vec<AnimEvent> {
    let view = rush_gfx::Rect::new(0.0, 0.0, 800.0, 600.0);
    for (node, id, what) in a.web.take_anim_commands() {
        live.control(node, id, what, now);
    }
    live.frame(&a.page, now, view, &Dez);
    let all: Vec<Effect> = live.effects();
    let out = match a.web.anim_interest(now) {
        Some(want) => w.update(&all, now, want),
        None => Vec::new(),
    };
    a.web.animation_events(out.clone());
    a.web.set_effects(all, now);
    a.quieta();
    out
}

const ANIMADA: &str = "<style>@keyframes k { from { opacity: 0 } }
    #a { animation: k 1s 2 } #t { transition: opacity 1s; opacity: 1 }</style>
    <div id=a>a</div><div id=t>t</div><script>var ordem = [];
    function nota(e) {
      ordem.push(e.type + '@' + e.target.id + ' ' + (e.animationName || e.propertyName) + ' ' +
        e.elapsedTime + (e.isTrusted && e.bubbles ? '' : '!') + (e.cancelable ? 'c' : ''));
    }</script>";

#[test]
fn eventos_de_animacao_saem_na_ordem() {
    let mut a = Aba::new(ANIMADA);
    let mut live = Live::new(&a.page, 800.0, 600.0, &Dez, 0.0);
    let mut w = Watch::default();
    // Sem ninguém ouvindo, nada é acompanhado.
    assert!(a.web.anim_interest(0.0).is_none());
    a.js(
        "['animationstart', 'animationiteration', 'animationend', 'animationcancel', 'transitionrun',
          'transitionstart', 'transitionend', 'transitioncancel']
          .forEach(t => document.addEventListener(t, nota))",
    );
    // O que começou antes do ouvinte não avisa que começou; a repetição, sim.
    assert_eq!(animar(&mut a, &mut live, &mut w, 100.0), vec![]);
    animar(&mut a, &mut live, &mut w, 1500.0);
    assert_eq!(a.anotado(), "animationiteration@a k 1");
    animar(&mut a, &mut live, &mut w, 2100.0);
    assert_eq!(a.anotado(), "animationend@a k 2");
    // O nome antigo só vale quando ninguém ouve o novo no mesmo lugar.
    a.js("t.addEventListener('webkitTransitionEnd', e => ordem.push(e.type))");
    let id = no(&a, "t");
    let ev = |kind, s: f64| AnimEvent {
        node: id,
        transition: true,
        kind,
        name: "opacity".into(),
        elapsed: s,
    };
    let list = [
        (Kind::Run, 0.0),
        (Kind::Start, 0.0),
        (Kind::End, f64::from(0.3f32)),
        (Kind::Cancel, 0.1),
    ];
    a.web.animation_events(list.map(|(k, s)| ev(k, s)).to_vec());
    a.quieta();
    assert_eq!(
        a.anotado(),
        "transitionrun@t opacity 0 transitionstart@t opacity 0 webkitTransitionEnd \
         transitionend@t opacity 0.3c transitioncancel@t opacity 0.1"
    );
}

#[test]
fn ouvinte_em_atributo_tambem_conta() {
    let a = Aba::new("<div onanimationend='x()'></div>");
    let want = a.web.anim_interest(50.0).expect("há quem ouça");
    assert!(want.animations.is_some() && want.transitions.is_none());
    let mut a = Aba::new("<div id=d></div>");
    a.js("d.setAttribute('ontransitionend', 'x()')");
    assert!(a.web.anim_interest(50.0).unwrap().transitions.is_some());
    let mut a = Aba::new("<div id=d></div>");
    a.js("d.onanimationstart = () => 1");
    assert!(a.web.anim_interest(50.0).unwrap().animations.is_some());
}

#[test]
fn get_animations_traz_as_do_css() {
    let mut a = Aba::new(ANIMADA);
    let mut live = Live::new(&a.page, 800.0, 600.0, &Dez, 0.0);
    let mut w = Watch::default();
    animar(&mut a, &mut live, &mut w, 500.0);
    a.js("(window.an = document.getAnimations()[0]).finished.then(x => ordem.push('fim' + (x === an)))");
    assert_eq!(
        a.js("[document.getAnimations().length, a.getAnimations()[0] === an, t.getAnimations().length,
          document.body.getAnimations({subtree: true}).length, an instanceof CSSAnimation,
          an.animationName, an.playState, an.effect.target.id, an.effect.getTiming().duration,
          an.effect.getComputedTiming().endTime]"),
        "1,true,0,1,true,k,running,a,1000,2000"
    );
    a.js("(an.pause(), an.currentTime = 1250)");
    assert_eq!(
        a.js("[an.playState, an.currentTime, an.effect.getComputedTiming().currentIteration]"),
        "paused,1250,1"
    );
    assert_eq!(a.js("an.effect.getComputedTiming().progress"), "0.25");
    assert!(a.web.has_anim_commands());
    // O motor obedece: parada, não chega ao fim.
    animar(&mut a, &mut live, &mut w, 9000.0);
    assert_eq!(a.js("[an.playState, an.currentTime]"), "paused,1250");
    a.js("(an.onfinish = () => ordem.push('onfinish'), an.play())");
    animar(&mut a, &mut live, &mut w, 9100.0);
    assert_eq!(a.anotado(), "");
    animar(&mut a, &mut live, &mut w, 9900.0);
    animar(&mut a, &mut live, &mut w, 10000.0);
    assert_eq!(a.anotado(), "fimtrue onfinish");
    assert_eq!(
        a.js("[an.playState, a.getAnimations().length]"),
        "finished,0"
    );
    // Cancelar rejeita `finished`.
    let mut a = Aba::new(ANIMADA);
    let mut live = Live::new(&a.page, 800.0, 600.0, &Dez, 0.0);
    let mut w = Watch::default();
    animar(&mut a, &mut live, &mut w, 500.0);
    a.js("(an = a.getAnimations()[0], an.finished.catch(e => ordem.push(e.name)), an.cancel())");
    let cmds = a.web.take_anim_commands();
    assert!(matches!(cmds[..], [(_, _, Control::Cancel)]), "{cmds:?}");
    a.quieta();
    assert_eq!(a.anotado(), "AbortError");
    assert_eq!(
        a.js("[an.playState, an.currentTime, a.getAnimations().length]"),
        "idle,,0"
    );
}

#[test]
fn valor_digitado_nao_vai_para_o_atributo() {
    let mut a = Aba::new(
        "<style>[value=''] { width: 10px } :placeholder-shown { height: 11px }</style>
        <form id=f><input id=i placeholder=p value=''><textarea id=t>abc</textarea>
        <input id=n type=number value=2><input id=h type=hidden value=a><input id=c type=checkbox></form>",
    );
    a.layout();
    assert_eq!(a.js("getComputedStyle(i).height"), "11px");
    a.js("i.value = 'digitado', t.value = 'xyz', n.value = '5', h.value = 'b', c.value = 'k'");
    a.layout();
    assert_eq!(
        a.js("[i.value, i.getAttribute('value'), i.defaultValue, i.matches('[value=\\'\\']'), i.matches(':placeholder-shown')]"),
        "digitado,,,true,false"
    );
    assert_eq!(a.js("getComputedStyle(i).width"), "10px");
    assert_eq!(
        a.js("i.outerHTML + t.outerHTML"),
        "<input id=\"i\" placeholder=\"p\" value=\"\"><textarea id=\"t\">abc</textarea>"
    );
    // Nos tipos sem valor próprio, `value` é o atributo.
    assert_eq!(
        a.js("[n.value, n.outerHTML, h.getAttribute('value'), c.getAttribute('value')]"),
        "5,<input id=\"n\" type=\"number\" value=\"2\">,b,k"
    );
    // A cópia leva o que foi digitado; mudar o atributo já não muda o campo.
    assert_eq!(
        a.js("[i.cloneNode().value, t.cloneNode(true).value]"),
        "digitado,xyz"
    );
    a.js("i.setAttribute('value', 'novo')");
    assert_eq!(a.js("[i.value, i.defaultValue]"), "digitado,novo");
    a.js("f.reset()");
    assert_eq!(a.js("[i.value, t.value, n.value]"), "novo,abc,2");
}

#[test]
fn form_data_com_botao_componente_e_evento() {
    let mut a = Aba::new(
        "<form id=f><input name=n value=1><x-a name=cor id=x></x-a><x-b name=nao></x-b>
        <select name=s multiple><option selected>p<option>q<option selected>r</select>
        <output name=o>9</output><fieldset name=fs></fieldset><input name=d value=z disabled>
        <button name=acao value=salvar id=b1></button><button name=acao value=apagar id=b2></button>
        <button type=button id=b3></button></form><form id=outro></form>
        <script>var ordem = [];
        class A extends HTMLElement {
          static formAssociated = true;
          constructor() { super(); this.i = this.attachInternals(); }
        }
        customElements.define('x-a', A);
        customElements.define('x-b', class extends HTMLElement {
          constructor() { super(); this.i = this.attachInternals(); }
        });
        function dados(...x) { return new URLSearchParams(new FormData(...x)); }
        function erro(fn) { try { fn(); return 'nada'; } catch (e) { return e.name; } }</script>",
    );
    assert_eq!(a.js("dados(f)"), "n=1&s=p&s=r");
    a.js("x.i.setFormValue('azul')");
    assert_eq!(a.js("dados(f, b1)"), "n=1&cor=azul&s=p&s=r&acao=salvar");
    a.js("(d => { d.append('k1', 'v1'); d.append('k2', 'v2'); x.i.setFormValue(d); d.append('k3', 'x'); })(new FormData())");
    assert_eq!(a.js("dados(f)"), "n=1&k1=v1&k2=v2&s=p&s=r");
    a.js("x.i.setFormValue(null)");
    assert_eq!(
        a.js("[erro(() => new FormData(f, b3)), erro(() => new FormData(outro, b1)), erro(() => new FormData(null)),
          erro(() => document.querySelector('x-b').i.setFormValue('a'))]"),
        "TypeError,NotFoundError,TypeError,NotSupportedError"
    );
    a.js("f.addEventListener('formdata', e => {
        ordem.push(e.isTrusted, e.bubbles, erro(() => new FormData(f)));
        e.formData.append('z', '9');
        e.formData.delete('s');
    })");
    assert_eq!(a.js("dados(f)"), "n=1&z=9");
    assert_eq!(a.anotado(), "true true InvalidStateError");
}

#[test]
fn envio_leva_o_que_o_formdata_mudou() {
    let ida = |form: &str, js: &str| {
        let mut a = Aba::new(&format!(
            "<form id=f {form}><textarea name=t>a\nb</textarea>
            <button name=b value='x y'></button><input type=image name=im></form>
            <script>f.onformdata = e => e.formData.append('z', 'é')</script>"
        ));
        a.js(js);
        a.quieta();
        a.web.take_nav_requests().pop()
    };
    match ida("action=/r?velho=1#x", "f.querySelector('button').click()") {
        Some(rush_webapi::NavRequest::Load { url, .. }) => {
            assert_eq!(url, "https://exemplo.test/r?t=a%0D%0Ab&b=x+y&z=%C3%A9");
        }
        n => panic!("{n:?}"),
    }
    match ida("action=/r method=post", "f.submit()") {
        Some(rush_webapi::NavRequest::Post {
            url,
            content_type,
            body,
        }) => {
            assert_eq!(url, "https://exemplo.test/r");
            assert_eq!(content_type, "application/x-www-form-urlencoded");
            assert_eq!(body, b"t=a%0D%0Ab&z=%C3%A9");
        }
        n => panic!("{n:?}"),
    }
    match ida(
        "action=/r method=post enctype=multipart/form-data",
        "f.querySelector('[type=image]').click()",
    ) {
        Some(rush_webapi::NavRequest::Post {
            content_type, body, ..
        }) => {
            let limit = content_type
                .strip_prefix("multipart/form-data; boundary=")
                .unwrap();
            let body = String::from_utf8(body).unwrap();
            assert_eq!(body.matches(limit).count(), 5, "{body}");
            for part in [
                "name=\"t\"\r\n\r\na\r\nb\r\n",
                "name=\"im.x\"\r\n\r\n0\r\n",
                "name=\"z\"\r\n\r\né\r\n",
            ] {
                assert!(body.contains(part), "{body}");
            }
        }
        n => panic!("{n:?}"),
    }
}

/// Um site antigo recebe os campos na codificação que pediu, e
/// `new FormData(form)` continua em UTF-8.
#[test]
fn envio_na_codificacao_do_formulario() {
    let ida = |form: &str| {
        let mut a = Aba::new(&format!(
            "<form id=f action=/r accept-charset='nada latin1' {form}><input name=ação value='é日'>
            <input type=hidden name=_charset_></form>"
        ));
        assert_eq!(a.js("new FormData(f).get('_charset_')"), "UTF-8");
        a.js("f.submit()");
        a.quieta();
        a.web.take_nav_requests().pop()
    };
    match ida("") {
        Some(rush_webapi::NavRequest::Load { url, .. }) => assert_eq!(
            url,
            "https://exemplo.test/r?a%E7%E3o=%E9%26%2326085%3B&_charset_=windows-1252"
        ),
        n => panic!("{n:?}"),
    }
    match ida("method=post enctype=multipart/form-data") {
        Some(rush_webapi::NavRequest::Post { body, .. }) => {
            let part = b"name=\"a\xe7\xe3o\"\r\n\r\n\xe9&#26085;\r\n";
            assert!(body.windows(part.len()).any(|w| w == part), "{body:?}");
        }
        n => panic!("{n:?}"),
    }
}

/// Sem `min`, a conta do `step` parte do atributo `value`.
#[test]
fn step_valida_o_que_foi_digitado() {
    let mut a = Aba::new(
        "<input id=a type=number step=5><input id=b type=number step=5 value=3>
        <input id=c type=number><input id=d type=number step=any>",
    );
    a.js("a.value = 3, c.value = 3.5, d.value = 3.5");
    let ver = "[a, b, c, d].map(e => e.validity.stepMismatch)";
    assert_eq!(a.js(ver), "true,false,true,false");
    a.js("b.value = 5, a.value = 10");
    assert_eq!(a.js(ver), "false,true,true,false");
}
