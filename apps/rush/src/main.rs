// Em release no Windows, não abre console junto com a janela.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod adblock;
mod app;
mod autofill;
mod bookmarks;
mod convert;
mod crashes;
mod default_browser;
mod downloads;
#[cfg(test)]
mod eme_e2e;
mod frames;
mod headless;
mod history;
mod host;
mod hud;
mod icon_sheet;
mod icons;
mod import;
mod internal;
mod internal_api;
mod internal_pages;
mod isolated;
mod js;
mod json;
mod launch;
mod media;
mod mse_player;
mod netlog;
mod notify;
mod omnibox;
#[cfg(windows)]
mod overlay;
mod passwords;
mod perf;
mod permissions;
mod platform;
mod platform_ipc;
mod platform_ui;
#[cfg(windows)]
mod playready;
mod policy;
mod printing;
mod privileged;
mod profile;
#[cfg(windows)]
mod protected_media;
mod raster;
mod reader;
mod renderer;
mod session;
mod settings;
mod shortcuts;
mod storage;
mod sw;
mod tab_audio;
mod theme;
mod ui;
mod video;
mod view_source;
mod vstats;
mod webfonts;
mod workspaces;

use winit::event_loop::{ControlFlow, EventLoop};

/// Erro que impede o navegador de abrir: vai para o stderr e para o registro
/// de falhas, já que em release não há console.
pub fn fatal(msg: &str) {
    eprintln!("{msg}");
    crashes::record("erro", &format!("{msg}\n"));
}

const USAGE: &str = "\
Uso: rush [opções] [endereço, arquivo ou busca]...

  --new-window   abre numa janela nova
  --private      abre numa janela privada
  --help         mostra esta ajuda
  --version      mostra a versão

RUSH_PROFILE=<pasta> usa outro perfil; vazio, nenhum é gravado.
Comandos de desenvolvimento (--shot, --pdf...): veja o README.";

/// Roda um comando sem janela: relatório no stdout, erro no stderr.
fn run_cli(name: &str, r: Result<String, String>) -> ! {
    match r {
        Ok(report) => {
            println!("{report}");
            std::process::exit(0);
        }
        Err(e) => {
            fatal(&format!("rush {name}: {e}"));
            std::process::exit(1);
        }
    }
}

fn main() {
    rush_sys::enable_high_res_timer();
    // A thread principal roda o JavaScript das páginas (reserva no `build.rs`).
    rush_webapi::set_stack_budget(48 << 20);
    let mut args: Vec<String> = std::env::args().collect();
    // Processo de página (ADR 0005): antes de tudo, sem perfil nem rede.
    if args.get(1).map(String::as_str) == Some("--renderer") {
        std::process::exit(renderer::run_process());
    }
    crashes::install_panic_log();
    // Um link clicado em outro programa: só um endereço, nenhuma opção.
    let from_system = args.get(1).map(String::as_str) == Some("--open-url");
    // `prefers-reduced-motion: reduce` (desligado por padrão): sem rolagem
    // suave, e as páginas veem a preferência nas media queries.
    if std::env::var_os("RUSH_REDUCED_MOTION").is_some_and(|v| v != "0") {
        rush_engine::set_prefers_reduced_motion(true);
    }
    // Só para os comandos sem janela: a página vê `prefers-color-scheme: dark`.
    if std::env::var_os("RUSH_DARK").is_some_and(|v| v != "0") {
        rush_engine::set_prefers_dark(true);
    }
    let cmd = args.get(1).cloned().unwrap_or_default();
    let isolated = !from_system && args.iter().any(|a| a == "--isolated");
    // Comandos sem janela pelo caminho isolado (processo de página).
    match cmd.as_str() {
        "--shot" if isolated => run_cli("--shot", isolated::shot(&args[2..])),
        "--drive" => run_cli("--drive", isolated::drive(&args[2..])),
        "--bench-scroll" if isolated => {
            run_cli("--bench-scroll", isolated::bench_scroll(&args[2..]))
        }
        "--selftest-crash" => run_cli("--selftest-crash", isolated::selftest_crash(&args[2..])),
        _ => {}
    }
    let single = !from_system && isolated::take_flag(&mut args, "--single-process");
    let headless = [
        "--shot",
        "--bench-anim",
        "--bench-scroll",
        "--icon-sheet",
        "--compare",
        "--pdf",
    ]
    .contains(&cmd.as_str());
    if !headless {
        if let Some(a) = launch::Launch::unknown_flag(&args[1..]) {
            let help = matches!(a, "--help" | "-h" | "-?");
            match a {
                "--version" | "-V" => println!("Rush {}", env!("CARGO_PKG_VERSION")),
                _ if help => println!("{USAGE}"),
                _ => {
                    eprintln!("rush: opção desconhecida: {a}\n\n{USAGE}");
                    std::process::exit(2);
                }
            }
            return;
        }
    }
    let start = launch::Launch::from_args(&args[1..]);
    // Vale até o fim do `main`: apaga os temporários da sessão privada.
    let mut _private = None;
    if !headless {
        if start.private {
            _private = Some(profile::set_private());
        }
        // Já aberto neste perfil: ele abre o que foi pedido.
        match launch::claim_or_forward(&start) {
            launch::Next::Run => {}
            launch::Next::Done => return,
            launch::Next::Stuck => {
                rush_sys::message_box(
                    profile::app_name(),
                    "O Rush já está aberto, mas não responde.\n\nFeche-o pelo Gerenciador de \
                     Tarefas e tente de novo.",
                );
                std::process::exit(1);
            }
        }
    }

    let fonts = match rush_text::Fonts::system() {
        Ok(f) => std::rc::Rc::new(f),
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
    if args.get(1).map(String::as_str) == Some("--pdf") {
        run_cli("--pdf", headless::pdf(&args[2..], &fonts, &loader));
    }
    if args.get(1).map(String::as_str) == Some("--icon-sheet") {
        run_cli("--icon-sheet", icon_sheet::run(&args[2..], &fonts));
    }
    if args.get(1).map(String::as_str) == Some("--compare") {
        match headless::compare(&args[2..]) {
            Ok(report) => println!("{report}"),
            Err(e) => {
                fatal(&format!("rush --compare: {e}"));
                std::process::exit(1);
            }
        }
        return;
    }

    default_browser::install_jump_list();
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
    let iso = host::Isolation::from_env(single);
    let fonts = std::rc::Rc::into_inner(fonts).expect("as capturas já saíram");
    let mut app = app::Browser::new(event_loop.create_proxy(), fonts, loader, start, iso);
    if let Err(e) = event_loop.run_app(&mut app) {
        fatal(&format!("rush: {e}"));
        std::process::exit(1);
    }
}
