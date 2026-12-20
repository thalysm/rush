//! WebGL pela ponte JS: contexto, triângulo, leitura, apresentação no layout.

use std::sync::Arc;
use std::time::Duration;

use rush_engine::{Page, Resource, ResourceLoader};
use rush_gfx::{DisplayItem, FontSpec, LineMetrics, TextMeasurer};
use rush_webapi::{Options, WebRuntime};

struct Stub;
impl ResourceLoader for Stub {
    fn fetch(&self, url: &str) -> Result<Resource, String> {
        Err(format!("stub: {url}"))
    }
    fn resolve(&self, _base: &str, rel: &str) -> Option<String> {
        Some(rel.to_string())
    }
}

struct DummyMeasurer;
impl TextMeasurer for DummyMeasurer {
    fn advance(&self, text: &str, font: &FontSpec) -> f32 {
        text.chars().count() as f32 * font.size * 0.5
    }
    fn line_metrics(&self, font: &FontSpec) -> LineMetrics {
        LineMetrics {
            ascent: font.size * 0.8,
            descent: font.size * 0.2,
            line_gap: 0.0,
        }
    }
}

fn page(html: &str) -> (Page, WebRuntime) {
    let loader = Arc::new(Stub);
    let mut page = Page::from_html("https://ex.test/", html, loader.as_ref());
    let web = WebRuntime::new(&mut page, loader, Options::default());
    (page, web)
}

#[test]
fn webgl_triangle_reads_back_and_presents() {
    let (mut page, mut web) = page(
        "<!doctype html><body style='margin:0'><canvas id=c width=32 height=32></canvas></body>",
    );
    web.eval(
        &mut page,
        r#"
        const c = document.getElementById('c');
        const gl = c.getContext('webgl');
        window.kind = gl instanceof WebGLRenderingContext && c.getContext('webgl') === gl && c.getContext('2d') === null;
        function sh(t, src) { const s = gl.createShader(t); gl.shaderSource(s, src); gl.compileShader(s);
          if (!gl.getShaderParameter(s, gl.COMPILE_STATUS)) throw new Error(gl.getShaderInfoLog(s)); return s; }
        const p = gl.createProgram();
        gl.attachShader(p, sh(gl.VERTEX_SHADER, 'attribute vec2 pos; void main(){ gl_Position = vec4(pos, 0.0, 1.0); }'));
        gl.attachShader(p, sh(gl.FRAGMENT_SHADER, 'precision mediump float; uniform vec4 col; void main(){ gl_FragColor = col; }'));
        gl.linkProgram(p);
        window.linked = gl.getProgramParameter(p, gl.LINK_STATUS);
        gl.useProgram(p);
        const b = gl.createBuffer();
        gl.bindBuffer(gl.ARRAY_BUFFER, b);
        gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1,-1, 3,-1, -1,3]), gl.STATIC_DRAW);
        const loc = gl.getAttribLocation(p, 'pos');
        gl.enableVertexAttribArray(loc);
        gl.vertexAttribPointer(loc, 2, gl.FLOAT, false, 0, 0);
        gl.uniform4f(gl.getUniformLocation(p, 'col'), 0, 0, 1, 1);
        gl.clearColor(1, 0, 0, 1);
        gl.clear(gl.COLOR_BUFFER_BIT);
        gl.drawArrays(gl.TRIANGLES, 0, 3);
        const px = new Uint8Array(4);
        gl.readPixels(5, 5, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, px);
        window.px = Array.from(px).join(',');
        window.err = gl.getError();
        window.vendor = gl.getParameter(gl.VENDOR);
        window.exts = gl.getSupportedExtensions().length > 5 && !!gl.getExtension('OES_vertex_array_object');
        gl.bindBuffer(gl.ARRAY_BUFFER, {});
        "#,
    )
    .unwrap_or_else(|e| {
        // A última linha deve lançar TypeError (objeto que não é WebGLBuffer).
        assert!(e.contains("WebGLBuffer"), "{e}");
        String::new()
    });
    web.run_tasks(&mut page, Duration::from_millis(100));
    assert_eq!(web.eval(&mut page, "String(window.kind)").unwrap(), "true");
    assert_eq!(
        web.eval(&mut page, "String(window.linked)").unwrap(),
        "true"
    );
    assert_eq!(web.eval(&mut page, "window.px").unwrap(), "0,0,255,255");
    assert_eq!(web.eval(&mut page, "String(window.err)").unwrap(), "0");
    assert_eq!(web.eval(&mut page, "window.vendor").unwrap(), "Rush");
    assert_eq!(web.eval(&mut page, "String(window.exts)").unwrap(), "true");

    let tree = web.layout(&mut page, 200.0, 200.0, &DummyMeasurer);
    let ok = tree.items.iter().any(|it| match it {
        DisplayItem::Image { image, .. } => {
            image.width == 32 && image.height == 32 && image.px[5 * 32 + 5] == 0xff00_00ff
        }
        _ => false,
    });
    assert!(ok, "canvas WebGL não apareceu na display list");
}

#[test]
fn webgl2_context_and_honest_caveat() {
    let (mut page, mut web) = page("<!doctype html><canvas id=c></canvas><canvas id=d></canvas>");
    let r = web
        .eval(
            &mut page,
            r#"
            const gl = document.getElementById('c').getContext('webgl2');
            const vao = gl.createVertexArray();
            gl.bindVertexArray(vao);
            const caveat = document.getElementById('d').getContext('webgl', { failIfMajorPerformanceCaveat: true });
            [gl instanceof WebGL2RenderingContext, gl.isVertexArray(vao), caveat === null,
             gl.getParameter(gl.VERSION), gl.drawingBufferWidth, gl.getContextAttributes().antialias].join('|')
            "#,
        )
        .unwrap();
    assert_eq!(r, "true|true|true|WebGL 2.0 (OpenGL ES 3.0 Rush)|300|false");
}
