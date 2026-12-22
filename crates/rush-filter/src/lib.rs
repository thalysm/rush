//! Bloqueio de anúncios e rastreadores do Rush.
//!
//! Lê a sintaxe das listas do Adblock Plus e do uBlock Origin e responde a
//! duas perguntas: *este pedido deve sair para a rede?* ([`Engine::check`])
//! e *o que esconder nesta página?* ([`Engine::specific_css`] e
//! [`Engine::generic_css`]). Não faz E/S: quem baixa as listas e quem
//! aplica o resultado é a aplicação. As listas têm licença própria e não
//! acompanham o código.
//!
//! # Como o casamento é rápido
//!
//! Uma lista tem dezenas de milhares de regras e uma página faz centenas de
//! pedidos. Nada é testado regra a regra:
//!
//! - regras `||dominio.com^` (a maioria) ficam num índice pelo nome do
//!   host: um pedido consulta só os sufixos do próprio host;
//! - as outras ficam sob o *token* mais raro do seu texto (um trecho
//!   `[a-z0-9%]+` inteiro que a URL precisa conter): um pedido consulta só
//!   os tokens da própria URL;
//! - regras sem token entram pelo domínio de origem (`domain=`); as que nem
//!   isso têm (raras) são testadas sempre.
//!
//! Os índices são listas compactas (um `u32` por regra, com 8 bits de
//! conferência do hash) e o texto dos padrões fica todo numa `String` só:
//! perto de 40 bytes por regra no total.
//!
//! # O que é lido
//!
//! Rede: `||`, `|`, `*`, `^`, `/regex/`, `@@`, hosts puros e linhas de
//! arquivo `hosts`; opções de tipo (`script`, `image`, `stylesheet`,
//! `font`, `media`, `object`, `xmlhttprequest`, `subdocument`, `websocket`,
//! `ping`, `other`, `popup`, `document`, `all` e as negações), `domain`/
//! `from`, `third-party`/`first-party`, `denyallow`, `match-case`,
//! `important`, `badfilter`, `elemhide`, `generichide`, `specifichide` e
//! `genericblock`. `redirect=` bloqueia sem o recurso substituto. Regras com
//! opções que mudam o pedido ou a resposta (`csp`, `removeparam`,
//! `replace`...) são ignoradas e contadas em [`Stats::skipped`].
//!
//! Cosméticas: `##`, `#@#`, `:style()`, domínios (com `~` e `nome.*`) e
//! `:-abp-has()` (vira `:has()`). As procedurais (`:has-text()`,
//! `:upward()`...), os *scriptlets* (`##+js`) e os filtros de HTML (`##^`)
//! são ignorados.

mod cosmetic;
mod hash;
mod index;
mod net;
mod parse;
mod regex;

#[cfg(test)]
mod tests;

pub use hash::{class_key, id_key};
pub use net::{Kind, PageFlags, Request, Verdict};
pub use parse::{list_info, ListInfo};

use cosmetic::{Cosmetics, CosmeticsBuilder};
use net::{Net, NetBuilder};

/// Contagem do que um [`Builder`] leu.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub network: usize,
    pub cosmetic: usize,
    /// Regras de sintaxe não suportada ou inválidas.
    pub skipped: usize,
    /// Memória aproximada do motor pronto (bytes).
    pub bytes: usize,
}

/// Junta listas e monta o [`Engine`].
#[derive(Default)]
pub struct Builder {
    net: NetBuilder,
    cos: CosmeticsBuilder,
    skipped: usize,
}

impl Builder {
    pub fn new() -> Builder {
        Builder::default()
    }

    /// Lê uma lista. Devolve os `!#include` encontrados (endereços
    /// relativos ao da lista) para quem a baixou buscar.
    pub fn add_list(&mut self, text: &str) -> Vec<String> {
        parse::parse_list(text, &mut self.net, &mut self.cos, &mut self.skipped)
    }

    pub fn build(self) -> Engine {
        let net = self.net.build();
        let cos = self.cos.build();
        let stats = Stats {
            network: net.len(),
            cosmetic: cos.len(),
            skipped: self.skipped,
            bytes: net.bytes() + cos.bytes(),
        };
        Engine { net, cos, stats }
    }
}

/// Listas compiladas: imutável, consultado de várias threads.
pub struct Engine {
    net: Net,
    cos: Cosmetics,
    stats: Stats,
}

impl Engine {
    pub fn stats(&self) -> Stats {
        self.stats
    }

    /// Decide um pedido de rede.
    pub fn check(&self, r: &Request) -> Verdict {
        self.net.check(r)
    }

    /// Texto (reconstruído) da regra de um veredito.
    pub fn rule_text(&self, rule: u32) -> String {
        self.net.rule_text(rule)
    }

    /// Exceções que valem para o documento inteiro (`@@||site^$document`,
    /// `$elemhide`, `$generichide`...).
    pub fn page_flags(&self, url: &str, host: &str, site: &str) -> PageFlags {
        self.net.page_flags(url, host, site)
    }

    /// Folha das regras cosméticas escritas para `host` (e as genéricas que
    /// não têm classe nem id para procurar).
    pub fn specific_css(&self, host: &str, site: &str, flags: PageFlags) -> String {
        self.cos.specific(host, site, flags)
    }

    /// Folha das regras genéricas que citam uma das classes ou ids da
    /// página (`keys`: [`class_key`] e [`id_key`]).
    pub fn generic_css(&self, host: &str, site: &str, flags: PageFlags, keys: &[u32]) -> String {
        self.cos.generic(host, site, flags, keys)
    }
}
