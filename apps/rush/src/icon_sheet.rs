//! `rush --icon-sheet <prefixo>`: rasteriza a biblioteca de ícones e uma
//! barra lateral de exemplo em PNGs, para conferir nitidez, alinhamento e os
//! estados animados sem abrir a janela.
//!
//! Gera `<prefixo>-1x.png`, `-1.25x`, `-1.5x`, `-2x` (todos os ícones, parados
//! e com hover), `<prefixo>-states.png` (estados e quadros das animações, 2×)
//! e `<prefixo>-sidebar-1x.png` / `-2x` (barra lateral com abas), no tema
//! escuro padrão; e `<prefixo>-light-1x.png`, `-light-2x.png` e
//! `-light-sidebar-2x.png` no tema claro (contraste dos ícones).

use std::time::{Duration, Instant};

use rush_core::TabId;
use rush_gfx::{Color, FontSpec, Rect};
use rush_paint::Canvas;
use rush_text::Fonts;

use crate::hud::{Hud, HudInput, TabInfo, TabView, Target};
use crate::icons::{self, Icon, IconState};
use crate::theme::{self, Theme};
use crate::ui::{Geom, Metrics, Painter};

/// `rush --export-icon <saida.ico>`: o logo nos tamanhos que o Windows usa.
/// Gera `apps/rush/rush.ico`, que vai dentro do executável e do instalador.
pub fn export_icon(args: &[String]) -> Result<String, String> {
    let out = args.first().ok_or("uso: rush --export-icon <saida.ico>")?;
    let sizes = [16u32, 20, 24, 32, 40, 48, 64, 256];
    let mut dir = vec![0, 0, 1, 0, sizes.len() as u8, 0];
    let mut data = Vec::new();
    for s in sizes {
        let rgba = crate::app::logo_rgba(s).ok_or("não foi possível desenhar o logo")?;
        let start = data.len();
        // BITMAPINFOHEADER: altura dobrada por causa da máscara.
        for v in [40, s, s * 2, 1 | (32 << 16), 0, 0, 0, 0, 0, 0] {
            data.extend_from_slice(&v.to_le_bytes());
        }
        for y in (0..s as usize).rev() {
            let w = s as usize * 4;
            for p in rgba[y * w..(y + 1) * w].chunks_exact(4) {
                data.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
            }
        }
        // A máscara de 1 bit: o alfa já diz tudo.
        data.resize(data.len() + (s.div_ceil(32) * 4 * s) as usize, 0);
        let b = if s == 256 { 0 } else { s as u8 };
        dir.extend_from_slice(&[b, b, 0, 0, 1, 0, 32, 0]);
        dir.extend_from_slice(&((data.len() - start) as u32).to_le_bytes());
        dir.extend_from_slice(&((6 + sizes.len() * 16 + start) as u32).to_le_bytes());
    }
    dir.extend_from_slice(&data);
    std::fs::write(out, &dir).map_err(|e| format!("{out}: {e}"))?;
    Ok(format!("{out}: {} bytes", dir.len()))
}

const CELL: f32 = 34.0;
const GLYPH: f32 = 18.0;

fn canvas_png(w: f32, h: f32, s: f32, fonts: &Fonts, f: impl FnOnce(&mut Painter)) -> Vec<u8> {
    let (pw, ph) = ((w * s).ceil() as u32, (h * s).ceil() as u32);
    let mut px = vec![0u32; (pw * ph) as usize];
    for y in 0..ph {
        let c = theme::current().frame_at(y as f32, ph as f32);
        let v = ((c.r as u32) << 16) | ((c.g as u32) << 8) | c.b as u32;
        px[(y * pw) as usize..((y + 1) * pw) as usize].fill(v);
    }
    {
        let mut c = Canvas::new(&mut px, pw, ph);
        let mut p = Painter {
            c: &mut c,
            s,
            fonts,
        };
        f(&mut p);
    }
    crate::headless::encode_png(&px, pw, ph)
}

fn label(p: &mut Painter, x: f32, y: f32, t: &str) {
    p.text(x, y, t, FontSpec::new(11.0), theme::current().dim);
}

/// Todos os ícones numa escala: linha parada, linha com hover e linha
/// pressionada (com a pílula de fundo).
fn sheet(s: f32, fonts: &Fonts, now: Instant) -> Vec<u8> {
    let cols = 15usize;
    let rows_per = Icon::ALL.len().div_ceil(cols);
    let w = 16.0 + cols as f32 * CELL;
    let block = rows_per as f32 * CELL + 22.0;
    let h = 8.0 + 3.0 * block;
    canvas_png(w, h, s, fonts, |p| {
        let states = [
            ("parado", IconState::IDLE),
            (
                "hover",
                IconState {
                    hover: 1.0,
                    ..IconState::IDLE
                },
            ),
            (
                "ativo",
                IconState {
                    active: 1.0,
                    on: true,
                    ..IconState::IDLE
                },
            ),
        ];
        for (bi, (name, st)) in states.iter().enumerate() {
            let top = 8.0 + bi as f32 * block;
            label(p, 10.0, top + 11.0, name);
            for (i, &icon) in Icon::ALL.iter().enumerate() {
                let (cx, cy) = ((i % cols) as f32, (i / cols) as f32);
                let r = Rect::new(8.0 + cx * CELL + 3.0, top + 18.0 + cy * CELL, 28.0, 28.0);
                let color = if icon == Icon::Spinner {
                    theme::current().accent
                } else {
                    theme::current().text
                };
                icons::draw_button(p, icon, r, GLYPH, color, st, now);
            }
        }
    })
}

/// Estados e quadros das animações (2×).
fn states_sheet(fonts: &Fonts, now: Instant) -> Vec<u8> {
    let s = 2.0;
    type Frame = (Icon, IconState, &'static str);
    let st = |f: &dyn Fn(&mut IconState)| {
        let mut x = IconState::IDLE;
        f(&mut x);
        x
    };
    let rows: Vec<(&str, Vec<Frame>)> = vec![
        (
            "recarregar → parar",
            [0.0, 0.25, 0.5, 0.75, 1.0]
                .iter()
                .map(|&b| (Icon::Reload, st(&|x| x.busy = b), ""))
                .collect(),
        ),
        (
            "estrela: pop ao favoritar",
            [0.0, 0.04, 0.09, 0.16, 0.25, 0.36, 0.5, 0.7]
                .iter()
                .map(|&a| {
                    (
                        Icon::Star,
                        st(&|x| {
                            x.on = true;
                            x.active = (a / 0.2f32).min(1.0);
                            x.burst_age = Some(a);
                        }),
                        "",
                    )
                })
                .collect(),
        ),
        (
            "download: queda e progresso",
            vec![
                (Icon::Download, st(&|x| x.burst_age = Some(0.02)), ""),
                (Icon::Download, st(&|x| x.burst_age = Some(0.12)), ""),
                (Icon::Download, st(&|x| x.burst_age = Some(0.3)), ""),
                (Icon::Download, st(&|x| x.progress = Some(0.0)), ""),
                (Icon::Download, st(&|x| x.progress = Some(0.35)), ""),
                (Icon::Download, st(&|x| x.progress = Some(0.8)), ""),
            ],
        ),
        (
            "sino, engrenagem, mais, fechar",
            vec![
                (Icon::Bell, st(&|x| x.burst_age = Some(0.1)), ""),
                (Icon::Bell, st(&|x| x.burst_age = Some(0.32)), ""),
                (
                    Icon::Bell,
                    st(&|x| {
                        x.active = 1.0;
                        x.on = true
                    }),
                    "",
                ),
                (Icon::Settings, st(&|x| x.hover = 0.5), ""),
                (Icon::Plus, st(&|x| x.hover = 0.5), ""),
                (Icon::Close, st(&|x| x.hover = 0.5), ""),
                (Icon::Close, st(&|x| x.press = 1.0), ""),
            ],
        ),
        (
            "alto-falante, barra lateral, tela cheia",
            vec![
                (Icon::Speaker, st(&|x| x.playing = true), ""),
                (Icon::Speaker, st(&|x| x.active = 0.5), ""),
                (
                    Icon::Speaker,
                    st(&|x| {
                        x.active = 1.0;
                        x.on = true
                    }),
                    "",
                ),
                (Icon::Sidebar, st(&|x| x.active = 0.0), ""),
                (Icon::Sidebar, st(&|x| x.active = 0.5), ""),
                (Icon::Sidebar, st(&|x| x.active = 1.0), ""),
                (Icon::Fullscreen, st(&|x| x.active = 0.0), ""),
                (Icon::Fullscreen, st(&|x| x.active = 0.5), ""),
                (Icon::Fullscreen, st(&|x| x.active = 1.0), ""),
            ],
        ),
        (
            "escudo, copiar, alfinete, menu",
            vec![
                (Icon::Shield, st(&|x| x.active = 0.5), ""),
                (Icon::Shield, st(&|x| x.active = 1.0), ""),
                (Icon::Copy, st(&|x| x.burst_age = Some(0.1)), ""),
                (Icon::Copy, st(&|x| x.active = 1.0), ""),
                (Icon::Pin, st(&|x| x.active = 1.0), ""),
                (Icon::Menu, st(&|x| x.hover_age = Some(0.12)), ""),
                (Icon::Location, st(&|x| x.hover_age = Some(0.16)), ""),
                (Icon::Spinner, IconState::IDLE, ""),
            ],
        ),
    ];
    let row_h = 52.0;
    let w = 16.0 + 9.0 * 44.0;
    let h = 8.0 + rows.len() as f32 * row_h;
    canvas_png(w, h, s, fonts, |p| {
        for (ri, (name, frames)) in rows.iter().enumerate() {
            let top = 8.0 + ri as f32 * row_h;
            label(p, 10.0, top + 11.0, name);
            for (i, (icon, st, _)) in frames.iter().enumerate() {
                let r = Rect::new(10.0 + i as f32 * 44.0, top + 16.0, 32.0, 32.0);
                let color = if *icon == Icon::Spinner {
                    theme::current().accent
                } else {
                    theme::current().text
                };
                icons::draw_button(p, *icon, r, 22.0, color, st, now);
            }
        }
    })
}

/// Barra lateral de exemplo (como a janela desenha), com abas em vários
/// estados: ativa, sob o mouse, carregando, tocando áudio.
fn sidebar(s: f32, fonts: &Fonts, now: Instant) -> Vec<u8> {
    let (w, h) = (252.0, 440.0);
    let titles = [
        ("Rush — novo início", "rush", false),
        (
            "Atlas Treino: treinos e exercícios",
            "atlastreino.com",
            false,
        ),
        ("Carregando a página…", "tikritica.com", true),
        ("Música ao vivo", "radio.example", false),
    ];
    let infos: Vec<TabInfo> = titles
        .iter()
        .enumerate()
        .map(|(i, (t, host, loading))| TabInfo {
            id: TabId(i as u64 + 1),
            title: t,
            host,
            loading: *loading,
            pinned: false,
        })
        .collect();
    let m = Metrics {
        show_home: true,
        ..Metrics::default()
    };
    let g = Geom::new(w, h, infos.len(), false, false, &m);
    let mut hud = Hud::new();
    hud.reduced_motion = false;
    let input = HudInput {
        tabs: &infos,
        active: 1,
        can_back: true,
        can_forward: false,
        loading: false,
        bookmarked: true,
        sidebar_open: true,
        peek: false,
        geom: &g,
        downloads: Some(0.6),
    };
    let mut t = now;
    hud.sync(&input, t);
    hud.set_tab_audio(TabId(4), true, false);
    hud.set_hover(Target::Tab(TabId(3)), t);
    for _ in 0..90 {
        t += Duration::from_millis(16);
        hud.sync(&input, t);
    }
    canvas_png(w, h, s, fonts, |p| {
        let th = theme::current();
        icons::draw_button(p, Icon::Back, g.back, 18.0, th.text, &hud.back.state(t), t);
        let off = Color::rgba(th.dim.r, th.dim.g, th.dim.b, 90);
        icons::draw_button(
            p,
            Icon::Forward,
            g.forward,
            18.0,
            off,
            &hud.forward.state(t),
            t,
        );
        icons::draw_button(
            p,
            Icon::Reload,
            g.reload,
            18.0,
            th.text,
            &hud.reload.state(t),
            t,
        );
        if let Some(r) = g.home {
            icons::draw_button(p, Icon::Home, r, 18.0, th.text, &hud.home.state(t), t);
        }
        icons::draw_button(
            p,
            Icon::Sidebar,
            g.compact,
            18.0,
            th.dim,
            &hud.compact.state(t),
            t,
        );
        p.rrect(g.url, 10.0, th.field);
        let x = g.url.x + 12.0;
        icons::draw(
            p,
            Icon::Lock,
            Rect::new(x - 1.0, g.url.y + g.url.h / 2.0 - 7.5, 15.0, 15.0),
            th.secure,
            &IconState::IDLE,
            t,
        );
        p.text_in(
            g.url,
            x + 18.0,
            "atlastreino.com",
            FontSpec::new(13.0),
            th.text,
        );
        icons::draw_button(
            p,
            Icon::Star,
            g.bookmark,
            17.0,
            th.dim,
            &hud.bookmark.state(t),
            t,
        );
        let views: Vec<TabView> = infos
            .iter()
            .map(|i| TabView {
                title: i.title,
                host: i.host,
                favicon: None,
                loading: i.loading,
                pinned: false,
            })
            .collect();
        hud.paint_tabs(p, &g, &views, 1, t);
        icons::draw_button(
            p,
            Icon::Settings,
            g.settings,
            18.0,
            th.dim,
            &hud.settings.state(t),
            t,
        );
        if let Some(r) = g.downloads {
            icons::draw_button(
                p,
                Icon::Download,
                r,
                18.0,
                th.dim,
                &hud.downloads.state(t),
                t,
            );
        }
    })
}

pub fn run(args: &[String], fonts: &Fonts) -> Result<String, String> {
    let prefix = args
        .first()
        .ok_or("uso: rush --icon-sheet <prefixo-dos-png>")?;
    let now = Instant::now();
    let mut out = Vec::new();
    let mut write = |name: String, png: Vec<u8>| -> Result<(), String> {
        std::fs::write(&name, png).map_err(|e| format!("{name}: {e}"))?;
        out.push(name);
        Ok(())
    };
    for (s, tag) in [(1.0, "1x"), (1.25, "1.25x"), (1.5, "1.5x"), (2.0, "2x")] {
        write(format!("{prefix}-{tag}.png"), sheet(s, fonts, now))?;
    }
    write(format!("{prefix}-states.png"), states_sheet(fonts, now))?;
    write(format!("{prefix}-sidebar-1x.png"), sidebar(1.0, fonts, now))?;
    write(format!("{prefix}-sidebar-2x.png"), sidebar(2.0, fonts, now))?;
    // Tema claro, com a cor de destaque padrão.
    let mut light = crate::settings::Settings::default();
    light.appearance.theme = crate::settings::ThemeMode::Light;
    let dark = theme::current();
    theme::set_current(Theme::from_settings(&light, false));
    write(format!("{prefix}-light-1x.png"), sheet(1.0, fonts, now))?;
    write(format!("{prefix}-light-2x.png"), sheet(2.0, fonts, now))?;
    write(
        format!("{prefix}-light-sidebar-2x.png"),
        sidebar(2.0, fonts, now),
    )?;
    theme::set_current(dark);
    Ok(out.join("\n"))
}
