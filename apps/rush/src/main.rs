// Em release no Windows, não abre console junto com a janela.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod headless;
mod internal;
mod js;
mod raster;
mod ui;
mod webfonts;

use winit::event_loop::{ControlFlow, EventLoop};

/// Em release não há console: panics vão para `rush-crash.log` na pasta
/// temporária, para não fechar a janela sem deixar rastro.
fn install_crash_log() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let path = std::env::temp_dir().join("rush-crash.log");
        let thread = std::thread::current();
        let msg = format!(
            "[{}] thread '{}': {info}
{}

",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
            thread.name().unwrap_or("?"),
            std::backtrace::Backtrace::force_capture()
        );
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            use std::io::Write;
            let _ = f.write_all(msg.as_bytes());
        }
        default(info);
    }));
}

/// Erro que impede o navegador de abrir: vai para o stderr e para o log,
/// já que em release não há console.
pub fn fatal(msg: &str) {
    eprintln!("{msg}");
    let path = std::env::temp_dir().join("rush-crash.log");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        use std::io::Write;
        let _ = writeln!(f, "{msg}");
    }
}

fn main() {
    install_crash_log();
    // `prefers-reduced-motion: reduce` (desligado por padrão): sem rolagem
    // suave, e as páginas veem a preferência nas media queries.
    if std::env::var_os("RUSH_REDUCED_MOTION").is_some_and(|v| v != "0") {
        rush_engine::set_prefers_reduced_motion(true);
    }
    let start_url = std::env::args()
        .nth(1)
        .map(|a| rush_core::resolve_input(&a))
        .unwrap_or_else(|| internal::HOME.to_string());

    let fonts = match rush_text::Fonts::system() {
        Ok(f) => f,
        Err(e) => {
            fatal(&format!("rush: {e}"));
            std::process::exit(1);
        }
    };
    let loader = internal::AppLoader::shared();
    // Na saída, os cookies do perfil vão para o disco (o cache já grava
    // cada resposta).
    struct FlushOnExit(rush_net::NetLoader);
    impl Drop for FlushOnExit {
        fn drop(&mut self) {
            self.0.flush();
        }
    }
    let _flush = FlushOnExit(loader.net.clone());

    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--shot") {
        match headless::shot(&args[2..], &fonts, &loader) {
            Ok(report) => println!("{report}"),
            Err(e) => {
                fatal(&format!("rush --shot: {e}"));
                std::process::exit(1);
            }
        }
        return;
    }
    if args.get(1).map(String::as_str) == Some("--bench-anim") {
        match headless::bench_anim(&args[2..], &fonts, &loader) {
            Ok(report) => println!("{report}"),
            Err(e) => {
                fatal(&format!("rush --bench-anim: {e}"));
                std::process::exit(1);
            }
        }
        return;
    }
    if args.get(1).map(String::as_str) == Some("--bench-scroll") {
        match headless::bench_scroll(&args[2..], &fonts, &loader) {
            Ok(report) => println!("{report}"),
            Err(e) => {
                fatal(&format!("rush --bench-scroll: {e}"));
                std::process::exit(1);
            }
        }
        return;
    }

    let event_loop = match EventLoop::<app::UserEvent>::with_user_event().build() {
        Ok(el) => el,
        Err(e) => {
            fatal(&format!(
                "rush: não foi possível iniciar o laço de eventos: {e}"
            ));
            std::process::exit(1);
        }
    };
    // Sem eventos, sem trabalho: a aplicação dorme até algo acontecer.
    event_loop.set_control_flow(ControlFlow::Wait);
    let mut app = app::App::new(event_loop.create_proxy(), fonts, loader, start_url);
    if let Err(e) = event_loop.run_app(&mut app) {
        fatal(&format!("rush: {e}"));
        std::process::exit(1);
    }
}
