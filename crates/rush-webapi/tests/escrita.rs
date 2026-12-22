//! `document.write` durante o carregamento.

use std::sync::Arc;

use rush_engine::{Page, Resource, ResourceLoader};
use rush_webapi::{Options, WebRuntime};

struct NoNet;
impl ResourceLoader for NoNet {
    fn fetch(&self, url: &str) -> Result<Resource, String> {
        Err(format!("sem rede: {url}"))
    }
    fn resolve(&self, base: &str, href: &str) -> Option<String> {
        rush_webapi::url::resolve(base, href)
    }
}

/// O que `expr` vale depois de carregar `html`, sem os `<script>`.
fn load(html: &str, expr: &str) -> String {
    let net = Arc::new(NoNet);
    let mut page = Page::from_html("https://site.test/", html, net.as_ref());
    let mut web = WebRuntime::new(&mut page, net, Options::default());
    for _ in 0..4 {
        web.run_tasks(&mut page, std::time::Duration::from_millis(50));
    }
    web.eval(
        &mut page,
        "document.querySelectorAll('script').forEach(s => s.remove())",
    )
    .unwrap();
    web.eval(&mut page, expr).unwrap()
}

fn body(html: &str) -> String {
    load(html, "document.body.innerHTML")
}

#[test]
fn writes_stay_in_order_and_before_what_follows() {
    let got = body(
        "<b>1</b><script>document.write('<i>2</i>'); document.write('<i>3</i>');\
         document.writeln('4', '5')</script><b>6</b>",
    );
    assert_eq!(got, "<b>1</b><i>2</i><i>3</i>45\n<b>6</b>");
}

#[test]
fn an_element_can_come_in_pieces() {
    let got = body(
        "<script>document.write('<table>'); for (let i = 0; i < 2; i++)\
         document.write('<tr><td>' + i + '</td></tr>'); document.write('</table>x');\
         document.write('<p cla'); document.write('ss=k>um '); document.write('dois')</script><hr>",
    );
    assert_eq!(
        got,
        "<table><tbody><tr><td>0</td></tr><tr><td>1</td></tr></tbody></table>x\
         <p class=\"k\">um dois</p><hr>"
    );
}

#[test]
fn what_is_already_there_keeps_its_nodes() {
    let got = load(
        "<body><script>document.write('<div id=x><p>a</p>'); window.x0 = x; x.foo = 7;\
         x.className = 'meu'; document.write('<p>b</p></div><p>c')</script>",
        "x === x0 && x.foo + x.outerHTML",
    );
    assert_eq!(got, "7<div id=\"x\" class=\"meu\"><p>a</p><p>b</p></div>");
}

#[test]
fn text_loose_in_a_table_goes_before_it() {
    let got =
        body("<body><script>document.write('<table><tr>'); document.write('solto<td>1')</script>");
    assert_eq!(
        got,
        "solto<table><tbody><tr><td>1</td></tr></tbody></table>"
    );
}

#[test]
fn written_scripts_run_once_where_they_are() {
    let got = body(
        "<body><script>document.write('<scr' + 'ipt>window.n = (window.n || 0) + 1;');\
         document.write('document.write(\"<u>\" + n + \"</u>\")</scr' + 'ipt>');\
         document.write('<i>fim</i>')</script>",
    );
    assert_eq!(got, "<u>1</u><i>fim</i>");
}

#[test]
fn from_the_head_goes_to_the_start_of_the_body() {
    let html = "<!doctype html><head><script>document.write('<meta name=m><div>1</div>')</script>\
                <script>document.write('<p>2</p>')</script></head><body><b>3</b>";
    assert_eq!(body(html), "<div>1</div><p>2</p><b>3</b>");
    assert_eq!(load(html, "document.head.innerHTML"), "<meta name=\"m\">");
}
