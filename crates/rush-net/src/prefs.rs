//! Preferências de privacidade da rede, trocadas em tempo de execução pelas
//! configurações do navegador: idiomas (`Accept-Language`), sinais de
//! privacidade (`Sec-GPC`, `DNT`), cookies de terceiros, parâmetros de
//! rastreamento e DNS sobre HTTPS.

/// Preferências aplicadas a cada pedido.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NetPrefs {
    /// `Accept-Language` (vazio: o padrão em português do Brasil).
    pub accept_language: String,
    /// Manda `Sec-GPC: 1` (Global Privacy Control).
    pub gpc: bool,
    /// Manda `DNT: 1` (Do Not Track).
    pub dnt: bool,
    /// Pedidos de um site para outro não levam nem guardam cookies.
    /// (Só passam os que o site marcou com `Partitioned`.)
    pub block_third_party_cookies: bool,
    /// Os cookies de terceiros ficam num pote por site visitado: o mesmo
    /// terceiro não reconhece a pessoa de um site para outro.
    pub isolate_third_party_cookies: bool,
    /// Tira `utm_*`, `fbclid`, `gclid`... dos redirecionamentos de navegação
    /// para outro site.
    pub strip_tracking: bool,
    /// DNS sobre HTTPS (`None`: o do sistema).
    pub doh: Option<crate::Doh>,
}

/// `Accept-Language` aceitável num cabeçalho (sem CR/LF, ASCII visível).
pub fn header_safe(v: &str) -> bool {
    !v.is_empty() && v.len() <= 512 && v.bytes().all(|b| (0x20..0x7f).contains(&b))
}
