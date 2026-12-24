//! Avisos dos modelos do perfil (favoritos, downloads, permissões...) para a
//! janela, de qualquer thread: a janela redesenha ou reage. Sem janela
//! (modo `--shot`, testes), os avisos são descartados.

use std::sync::OnceLock;

/// O que mudou.
#[derive(Clone, Debug, PartialEq)]
pub enum Notice {
    Bookmarks,
    History,
    Downloads,
    /// Progresso de um download (a interface redesenha o anel).
    DownloadProgress,
    /// Download terminou (sucesso ou falha): `(nome, erro)`.
    DownloadDone(String, Option<String>),
    Permissions,
    /// O bloqueador de anúncios contou mais um pedido ou trocou de listas.
    Adblock,
    /// Uma página interna pediu para abrir um endereço (`nova_aba`).
    Open(String, bool),
    /// O zoom de algum site mudou.
    Zoom,
    /// Dados de navegação apagados (a janela limpa o que guarda em memória).
    DataCleared,
}

type Sink = Box<dyn Fn(Notice) + Send + Sync>;

static SINK: OnceLock<Sink> = OnceLock::new();

/// Liga os avisos à janela (uma vez).
pub fn install(f: impl Fn(Notice) + Send + Sync + 'static) {
    let _ = SINK.set(Box::new(f));
}

pub fn send(n: Notice) {
    if let Some(f) = SINK.get() {
        f(n);
    }
}
