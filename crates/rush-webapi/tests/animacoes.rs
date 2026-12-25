//! Animações e transições vistas pela página, com o motor da tela junto:
//! começam na hora em que o script lê o layout, avisam que acabaram, movem as
//! caixas que o script mede e obedecem ao objeto `Animation`.

use std::sync::Arc;
use std::time::Duration;

use rush_engine::live::{Live, Watch};
use rush_engine::{Page, Resource, ResourceLoader};
use rush_gfx::{FontSpec, LineMetrics, Rect, TextMeasurer};
use rush_webapi::{BoxRect, Options, WebRuntime};

struct SemRede;
impl ResourceLoader for SemRede {
    fn fetch(&self, url: &str) -> Result<Resource, String> {
        Err(format!("sem rede: {url}"))
    }
    fn resolve(&self, _: &str, h: &str) -> Option<String> {
        Some(h.into())
    }
}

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

const JANELA: Rect = Rect {
    x: 0.0,
    y: 0.0,
    w: 800.0,
    h: 600.0,
};

/// A página, o motor da tela e o que o renderer faz entre os dois.
struct Aba {
    page: Page,
    web: WebRuntime,
    live: Live,
    watch: Watch,
    visto: u64,
    agora: f64,
}

impl Aba {
    fn new(html: &str) -> Aba {
        let html = format!(
            "<style>body{{margin:0}}</style>{html}<script>var ordem = [];
             const $ = id => document.getElementById(id), cs = getComputedStyle;</script>"
        );
        let rede = Arc::new(SemRede);
        let mut page = Page::from_html("https://exemplo.test/", &html, &*rede);
        let opts = Options {
            measurer: Some(std::rc::Rc::new(Dez)),
            ..Options::default()
        };
        let mut web = WebRuntime::new(&mut page, rede, opts);
        web.hold_clock();
        web.resize(&mut page, JANELA.w, JANELA.h);
        web.run_tasks(&mut page, Duration::from_millis(50));
        let live = Live::new_with_boxes(&page, JANELA.w, JANELA.h, &Dez, 0.0, true);
        let visto = page.doc.journal_pos();
        let mut a = Aba {
            page,
            web,
            live,
            watch: Watch::default(),
            visto,
            agora: 0.0,
        };
        a.caixas();
        a.volta(0.0);
        a
    }

    fn caixas(&mut self) {
        let boxes = self.live.anchors().iter().map(|(&n, a)| {
            let r = a.rect;
            let b = BoxRect {
                x: r.x,
                y: r.y,
                w: r.w,
                h: r.h,
                fixed: a.fixed,
            };
            (n, b)
        });
        let size = (self.live.tree.scroll_width, self.live.tree.height);
        self.web
            .set_boxes(&self.page, size, boxes.collect(), &self.live.tree.scrolls);
    }

    /// Um quadro em `agora`, e depois a rodada de scripts.
    fn volta(&mut self, agora: f64) {
        self.web.advance_clock(agora - self.agora);
        self.agora = agora;
        self.web.give_tracks(&mut self.live, agora);
        let ch = self.page.doc.changes_since(self.visto).unwrap().to_vec();
        self.live.apply_changes(&self.page, &ch);
        self.visto = self.page.doc.journal_pos();
        if self.live.frame(&self.page, agora, JANELA, &Dez).full
            || !self.web.boxes_unchanged(&self.page, std::iter::empty())
        {
            self.caixas();
        }
        self.rodada();
    }

    /// Quadros de 16 ms até `fim`.
    fn ate(&mut self, fim: f64) {
        while self.agora + 16.0 < fim {
            self.volta(self.agora + 16.0);
        }
        self.volta(fim);
    }

    fn rodada(&mut self) {
        self.web.sync_tracks(&mut self.live, self.agora);
        if let Some(want) = self.web.anim_interest(self.agora) {
            let all = self.web.anim_effects();
            let events = self.watch.update(&all, self.agora, want);
            self.web.animation_events(events);
        }
        while self
            .web
            .run_tasks(&mut self.page, Duration::from_millis(50))
            > 0
        {}
        self.web.run_animation_frame(&mut self.page);
    }

    fn js(&mut self, src: &str) -> String {
        self.web
            .eval(&mut self.page, &format!("String({src})"))
            .unwrap_or_else(|e| panic!("{e}: {src}"))
    }

    fn anotado(&mut self) -> String {
        self.js("ordem.splice(0).join(' ')")
    }
}

#[test]
fn transicao_de_max_height_avisa_que_acabou() {
    let mut a = Aba::new(
        "<style>#m{overflow:hidden;max-height:0;transition:max-height .2s linear}
         #m.on{max-height:100px}#c{height:300px}</style>
         <div id=m><div id=c></div></div><div id=depois>x</div>",
    );
    a.js("['transitionrun', 'transitionstart', 'transitionend'].forEach(t =>
        $('m').addEventListener(t, e => ordem.push(t + ':' + e.propertyName + ':' + e.elapsedTime)))");
    a.js("$('m').className = 'on'");
    a.volta(100.0);
    a.ate(200.0);
    // A página mede o que está na tela (que não refaz o layout a cada
    // milissegundo), e quem vem depois desceu.
    assert_eq!(
        a.js("(h => h > 25 && h <= 50 && $('depois').getBoundingClientRect().top === h)($('m').offsetHeight)"),
        "true"
    );
    assert_eq!(a.js("cs($('m')).maxHeight"), "50px");
    a.ate(320.0);
    assert_eq!(
        a.anotado(),
        "transitionrun:max-height:0 transitionstart:max-height:0 transitionend:max-height:0.2"
    );
    assert_eq!(a.js("$('m').offsetHeight"), "100");
}

#[test]
fn ler_o_layout_no_meio_do_script_separa_o_antes_do_depois() {
    // O elemento nasce e anima no mesmo script (o truque do `offsetWidth`).
    let mut a = Aba::new(
        "<style>.f{opacity:0;transition:opacity .1s linear}.f.on{opacity:1}
         @keyframes g{from{opacity:0}}.g{animation:g .1s linear}</style><div id=g class=g>x</div>",
    );
    a.js("(() => {
        const e = document.createElement('div');
        e.id = 'n'; e.className = 'f'; document.body.append(e);
        e.offsetWidth;
        e.classList.add('on');
        e.addEventListener('transitionend', () => ordem.push('fim'));
        ordem.push(cs(e).opacity);
    })()");
    assert_eq!(a.anotado(), "0");
    a.volta(10.0);
    a.volta(60.0);
    assert_eq!(a.js("cs($('n')).opacity"), "0.5");
    a.volta(120.0);
    assert_eq!(a.anotado(), "fim");
    // Tirar a classe, medir e pôr de volta recomeça a animação.
    a.js("ordem.push(cs($('g')).opacity)");
    a.js("($('g').className = '', $('g').offsetWidth, $('g').className = 'g')");
    assert_eq!(a.js("cs($('g')).opacity"), "0");
    a.volta(130.0);
    a.volta(180.0);
    assert_eq!(a.anotado(), "1");
    assert_eq!(a.js("cs($('g')).opacity"), "0.5");
    // Sem a leitura no meio, nada muda: ela segue de onde estava.
    a.js("($('g').className = '', $('g').className = 'g')");
    a.volta(190.0);
    assert_eq!(a.js("cs($('g')).opacity"), "0.6");
}

#[test]
fn as_medidas_seguem_a_transformacao() {
    let mut a = Aba::new(
        "<style>#t{width:50px;height:50px;transition:transform .1s linear}
         #t.on{transform:translateX(300px)}#c{width:10px;height:10px}</style>
         <div id=t><div id=c></div></div>",
    );
    let onde = "[$('t').getBoundingClientRect().left, $('c').getBoundingClientRect().left,
        (document.elementFromPoint(320, 40) || {}).id, (document.elementFromPoint(5, 5) || {}).id].join()";
    a.js(
        "new IntersectionObserver(l => l.forEach(e => ordem.push(e.isIntersecting)),
        { rootMargin: '0px -600px 0px 0px' }).observe($('t'))",
    );
    a.volta(5.0);
    assert_eq!(a.anotado(), "true");
    a.js("$('t').className = 'on'");
    a.volta(10.0);
    a.volta(60.0);
    assert_eq!(
        a.js("[$('t').getBoundingClientRect().left, $('c').getBoundingClientRect().left]"),
        "150,150"
    );
    a.volta(120.0);
    assert_eq!(a.js(onde), "300,300,t,");
    // Medir depois de mudar outra coisa refaz o layout na página: mesma conta.
    assert_eq!(
        a.js("($('c').style.width = '20px', $('c').offsetWidth + ',' + $('t').getBoundingClientRect().left)"),
        "20,300"
    );
    a.volta(200.0);
    assert_eq!(a.js(onde), "300,300,t,");
    a.volta(400.0);
    assert_eq!(a.anotado(), "false");
}

#[test]
fn animate_vale_na_hora_e_nao_escreve_no_style() {
    let mut a = Aba::new("<div id=d style='width:100px;height:20px'>x</div>");
    a.js("(window.an = $('d').animate({ transform: ['translateX(0px)', 'translateX(100px)'], opacity: [0, 1] },
        { duration: 1000, id: 'eu' }), an.pause(), an.currentTime = 500)");
    assert_eq!(
        a.js("[cs($('d')).transform, cs($('d')).opacity, $('d').getBoundingClientRect().left,
          an.playState, an.id, $('d').getAttribute('style'), an instanceof Animation, an.timeline === document.timeline]
          .join('|')"),
        "matrix(1, 0, 0, 1, 50, 0)|0.5|50|paused|eu|width:100px;height:20px|true|true"
    );
    a.volta(10.0);
    a.volta(500.0);
    assert_eq!(a.js("[an.currentTime, cs($('d')).opacity]"), "500,0.5");
    // Parada, não chega ao fim; solta, chega.
    a.js("(an.onfinish = e => ordem.push('fim', e.currentTime), an.finished.then(x => ordem.push(x === an)), an.play())");
    a.volta(510.0);
    a.volta(710.0);
    assert_eq!(
        a.js("[Math.round(an.currentTime), cs($('d')).opacity]"),
        "700,0.7"
    );
    // Volta de onde está, no dobro da velocidade.
    a.js("(an.updatePlaybackRate(2), an.reverse())");
    a.volta(720.0);
    a.volta(820.0);
    assert_eq!(
        a.js("[an.playbackRate, Math.round(an.currentTime)]"),
        "-2,500"
    );
    a.volta(1100.0);
    a.volta(1101.0);
    assert_eq!(a.anotado(), "true fim 0");
    assert_eq!(
        a.js("[an.playState, cs($('d')).opacity, $('d').getAnimations().length]"),
        "finished,1,0"
    );
}

#[test]
fn preenchimento_commit_e_troca() {
    let mut a = Aba::new("<div id=d style='opacity:.2'>x</div>");
    a.js(
        "(window.a1 = $('d').animate({ opacity: [0, .6] }, { duration: 100, fill: 'forwards' }),
        a1.onremove = () => ordem.push('saiu'))",
    );
    a.volta(10.0);
    a.volta(200.0);
    assert_eq!(a.js("[a1.playState, cs($('d')).opacity]"), "finished,0.6");
    a.js("(a1.commitStyles(), a1.cancel())");
    assert_eq!(
        a.js("[$('d').style.opacity, a1.playState, a1.currentTime]"),
        "0.6,idle,"
    );
    a.js("a1.play()");
    a.volta(210.0);
    a.volta(400.0);
    // Uma mais nova cobre o que a outra segurava: ela sai.
    a.js("window.a2 = $('d').animate({ opacity: .9 }, { duration: 50, fill: 'both' })");
    a.volta(410.0);
    a.volta(500.0);
    a.volta(501.0);
    assert_eq!(
        a.js("[a1.replaceState, a2.replaceState, cs($('d')).opacity, document.getAnimations().length]"),
        "removed,active,0.9,1"
    );
    assert_eq!(a.anotado(), "saiu");
}

#[test]
fn efeito_e_tempos() {
    let mut a = Aba::new("<div id=d style='font-size:10px'>x</div>");
    a.js("window.ef = new KeyframeEffect($('d'), [{ marginLeft: '1em' }, { marginLeft: '3em', offset: .8 }, { marginLeft: '3em' }],
        { duration: 100, delay: 10, endDelay: 5, iterations: 2, direction: 'alternate', easing: 'ease-in', composite: 'add' })");
    assert_eq!(
        a.js("(t => [t.duration, t.delay, t.endDelay, t.activeDuration, t.endTime, t.fill, t.progress, t.easing])(ef.getComputedTiming())"),
        "100,10,5,200,215,none,,ease-in"
    );
    assert_eq!(
        a.js("ef.getKeyframes().map(k => [k.offset, k.computedOffset, k.easing, k.composite, k.marginLeft].join('/'))"),
        "/0/linear/auto/1em,0.8/0.8/linear/auto/3em,/1/linear/auto/3em"
    );
    a.js("(window.an = new Animation(ef), an.currentTime = 110)");
    assert_eq!(a.js("[an.playState, ef.getComputedTiming().currentIteration, ef.getComputedTiming().progress, cs($('d')).marginLeft]"),
        "paused,1,1,30px");
    a.js("(ef.updateTiming({ direction: 'normal', easing: 'linear' }), an.currentTime = 50)");
    assert_eq!(a.js("cs($('d')).marginLeft"), "20px");
    // `em` segue a fonte do elemento.
    a.js("$('d').style.fontSize = '20px'");
    assert_eq!(a.js("cs($('d')).marginLeft"), "40px");
    let erro = |a: &mut Aba, src: &str| {
        a.js(&format!(
            "(() => {{ try {{ {src}; return 'nada'; }} catch (e) {{ return e.name; }} }})()"
        ))
    };
    assert_eq!(
        erro(&mut a, "$('d').animate({}, { duration: -1 })"),
        "TypeError"
    );
    assert_eq!(
        erro(&mut a, "$('d').animate({}, { easing: 'pulo' })"),
        "TypeError"
    );
    assert_eq!(
        erro(
            &mut a,
            "$('d').animate({ opacity: 0 }, { iterations: Infinity, duration: 9 }).finish()"
        ),
        "InvalidStateError"
    );
}

#[test]
fn outro_motor_segue_de_onde_o_anterior_parou() {
    let mut a = Aba::new("<div id=d>x</div>");
    a.js("(window.an = $('d').animate({ opacity: [0, 1] }, 1000), an.onfinish = () => ordem.push('fim'))");
    a.volta(0.0);
    a.volta(400.0);
    // A aba se esconde: o motor é solto e refeito na volta.
    a.live = Live::new_with_boxes(&a.page, JANELA.w, JANELA.h, &Dez, 500.0, true);
    a.caixas();
    a.rodada();
    a.volta(600.0);
    assert_eq!(
        a.js("[Math.round(an.currentTime), cs($('d')).opacity]"),
        "600,0.6"
    );
    a.volta(1010.0);
    a.volta(1011.0);
    assert_eq!(a.anotado(), "fim");
}

#[test]
fn pseudo_elementos_animam_e_avisam() {
    let mut a = Aba::new(
        "<style>#b,#k{position:relative;width:200px;height:40px}
         #b::after{content:'';position:absolute;left:0;top:0;width:100px;height:10px;
           background:rgb(9,0,0);opacity:0;transform:scaleX(0);
           transition:opacity .1s linear,transform .1s linear}
         #b.on::after{opacity:1;transform:scaleX(1)}
         @keyframes pisca{from{opacity:0}}
         #k.on::before{content:'x';animation:pisca .1s linear}</style><div id=b></div><div id=k></div>",
    );
    a.js(
        "['transitionend', 'animationstart', 'animationend'].forEach(t => document.addEventListener(t,
        e => ordem.push(e.target.id + e.pseudoElement + ':' + (e.propertyName || e.animationName))))",
    );
    a.js("($('b').className = $('k').className = 'on')");
    a.volta(10.0);
    let antes = a.live.stats.layouts;
    a.volta(60.0);
    let vis = "[cs($('b'), '::after').opacity, cs($('b'), '::after').transform,
        cs($('k'), '::before').opacity, cs($('b')).opacity].join('|')";
    assert_eq!(a.js(vis), "0.5|matrix(0.5, 0, 0, 1, 0, 0)|0.5|1");
    // O que está na tela é a mesma camada, remendada.
    assert_eq!(a.live.stats.layouts, antes);
    assert_eq!(a.js("$('b').getAnimations().length"), "0");
    assert_eq!(
        a.js("$('b').getAnimations({ subtree: true }).map(x => x.effect.pseudoElement + x.transitionProperty)"),
        "::afteropacity,::aftertransform"
    );
    a.volta(120.0);
    let mut fim: Vec<String> = a.anotado().split(' ').map(String::from).collect();
    fim.sort();
    assert_eq!(
        fim.join(" "),
        "b::after:opacity b::after:transform k::before:pisca k::before:pisca"
    );
    // Pelo script, e só enquanto o pseudo-elemento existe.
    a.js("(window.an = $('b').animate({ opacity: [0, 1] }, { duration: 100, pseudoElement: '::after' }))");
    a.volta(130.0);
    a.volta(180.0);
    assert_eq!(a.js(vis), "0.5|matrix(1, 0, 0, 1, 0, 0)|1|1");
    assert_eq!(
        a.js("['x', '::marker'].map(p => { try { $('b').animate([], { pseudoElement: p }) } catch (e) { return e.name } })"),
        "SyntaxError,NotSupportedError"
    );
}

#[test]
fn quem_aparece_parte_do_starting_style_e_quem_sai_espera() {
    let mut a = Aba::new(
        "<style>.t{height:20px;opacity:1;transition:opacity .1s linear,display .1s allow-discrete}
         .t.off{display:none;opacity:0}
         @starting-style{.t{opacity:0}}</style>
         <div id=a class='t off'><i id=i>x</i></div><div id=b>b</div>",
    );
    a.js("document.addEventListener('transitionend', e => ordem.push(e.target.id + ':' + e.propertyName))");
    assert_eq!(a.js("$('b').getBoundingClientRect().top"), "0");
    // Entra: parte do `@starting-style`, e não do estilo de escondido.
    a.js("($('a').className = 't')");
    a.volta(10.0);
    a.volta(60.0);
    assert_eq!(
        a.js("[cs($('a')).opacity, $('b').getBoundingClientRect().top]"),
        "0.5,20"
    );
    a.volta(120.0);
    assert!(a.anotado().contains("a:opacity"));
    // Sai: fica no lugar até a transição acabar, com o conteúdo.
    a.js("($('a').className = 't off')");
    a.volta(130.0);
    a.volta(180.0);
    assert_eq!(
        a.js("[cs($('a')).opacity, cs($('a')).display, $('b').getBoundingClientRect().top, $('i').offsetWidth]"),
        "0.5,block,20,10"
    );
    a.volta(240.0);
    a.volta(250.0);
    assert_eq!(
        a.js("[cs($('a')).display, $('b').getBoundingClientRect().top]"),
        "none,0"
    );
    // O elemento criado e medido no mesmo script também entra.
    a.js(
        "(() => { const e = document.createElement('p'); e.id = 'p'; e.className = 't';
        document.body.append(e); e.offsetWidth; ordem.push(cs(e).opacity); })()",
    );
    assert!(a.anotado().ends_with('0'));
    a.volta(260.0);
    a.volta(310.0);
    assert_eq!(a.js("cs($('p')).opacity"), "0.5");
}

#[test]
fn a_forma_do_svg_parte_do_atributo() {
    let mut a = Aba::new(
        "<style>#c{transition:stroke-dashoffset .1s linear}#c.on{stroke-dashoffset:0}</style>
         <svg width=50 height=50><circle id=c r=20 cx=25 cy=25 stroke-dasharray=100 stroke-dashoffset=100 /></svg>",
    );
    a.js("$('c').addEventListener('transitionend', e => ordem.push(e.propertyName))");
    a.js("$('c').classList.add('on')");
    a.volta(10.0);
    a.volta(60.0);
    assert_eq!(a.js("parseFloat(cs($('c')).strokeDashoffset)"), "50");
    a.volta(120.0);
    assert_eq!(a.anotado(), "stroke-dashoffset");
}

#[test]
fn propriedade_registrada_anima_em_quem_a_usa() {
    let mut a = Aba::new(
        "<style>@property --n{syntax:'<number>';inherits:true;initial-value:0}
         @keyframes k{to{--n:1}}
         #a{animation:k .1s linear}#a i,#b::before{opacity:var(--n)}
         #b::before{content:'x';animation:k .1s linear}
         #t{--n:0;opacity:var(--n);transition:--n .1s linear}#t.on{--n:1}</style>
         <div id=a><i id=i>x</i></div><div id=b></div><div id=t></div>",
    );
    a.js("$('t').addEventListener('transitionend', e => ordem.push(e.propertyName))");
    let vis = "[cs($('i')).opacity, cs($('b'), '::before').opacity]";
    a.volta(50.0);
    assert_eq!(a.js(vis), "0.5,0.5");
    let shown = |a: &Aba, id: &str| {
        let el = a.page.doc.descendants(rush_dom::NodeId::ROOT);
        let el = el.into_iter().find(|n| {
            let e = a.page.doc.element(*n);
            e.and_then(|e| e.attr("id")) == Some(id)
        });
        a.live.styles().get(el.unwrap()).unwrap().opacity
    };
    assert_eq!(shown(&a, "i"), 0.5, "a tela vê o mesmo valor");
    // A transição começa na leitura, do valor de antes.
    assert_eq!(a.js("($('t').className = 'on', cs($('t')).opacity)"), "0");
    a.volta(60.0);
    a.volta(110.0);
    assert_eq!(a.js("cs($('t')).opacity"), "0.5");
    a.ate(200.0);
    assert_eq!(a.js("cs($('t')).opacity"), "1");
    assert_eq!(a.anotado(), "--n");
}
