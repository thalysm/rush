//! Tradução entre os tipos de rede do motor (`rush_engine::Request`,
//! `Response`) e os espelhos do protocolo (`rush_ipc::FetchRequest`,
//! `FetchResponse`). O `rush-ipc` não depende do motor; as enumerações vão
//! como números, conferidos na decodificação.

use rush_engine::{
    CacheMode, Credentials, Destination, RedirectMode, Request, RequestMode, Response, ResponseType,
};
use rush_ipc::{FetchRequest, FetchResponse};
use rush_net::csp::{Asker, Referrer};

fn mode_to(m: RequestMode) -> u8 {
    match m {
        RequestMode::Navigate => 0,
        RequestMode::SameOrigin => 1,
        RequestMode::NoCors => 2,
        RequestMode::Cors => 3,
    }
}

fn mode_from(v: u8) -> RequestMode {
    match v {
        0 => RequestMode::Navigate,
        1 => RequestMode::SameOrigin,
        3 => RequestMode::Cors,
        _ => RequestMode::NoCors,
    }
}

fn cred_to(c: Credentials) -> u8 {
    match c {
        Credentials::Omit => 0,
        Credentials::SameOrigin => 1,
        Credentials::Include => 2,
    }
}

fn cred_from(v: u8) -> Credentials {
    match v {
        0 => Credentials::Omit,
        1 => Credentials::SameOrigin,
        _ => Credentials::Include,
    }
}

fn redirect_to(r: RedirectMode) -> u8 {
    match r {
        RedirectMode::Follow => 0,
        RedirectMode::Error => 1,
        RedirectMode::Manual => 2,
    }
}

fn redirect_from(v: u8) -> RedirectMode {
    match v {
        1 => RedirectMode::Error,
        2 => RedirectMode::Manual,
        _ => RedirectMode::Follow,
    }
}

fn cache_to(c: CacheMode) -> u8 {
    match c {
        CacheMode::Default => 0,
        CacheMode::NoStore => 1,
        CacheMode::Reload => 2,
        CacheMode::NoCache => 3,
        CacheMode::ForceCache => 4,
        CacheMode::OnlyIfCached => 5,
    }
}

fn cache_from(v: u8) -> CacheMode {
    match v {
        1 => CacheMode::NoStore,
        2 => CacheMode::Reload,
        3 => CacheMode::NoCache,
        4 => CacheMode::ForceCache,
        5 => CacheMode::OnlyIfCached,
        _ => CacheMode::Default,
    }
}

fn dest_to(d: Destination) -> u8 {
    match d {
        Destination::Document => 0,
        Destination::Style => 1,
        Destination::Script => 2,
        Destination::Font => 3,
        Destination::Image => 4,
        Destination::Fetch => 5,
        // Navegações são do navegador: um quadro nunca sai daqui.
        Destination::Other | Destination::Iframe => 6,
        Destination::EventSource => 7,
    }
}

fn dest_from(v: u8) -> Destination {
    match v {
        0 => Destination::Document,
        1 => Destination::Style,
        2 => Destination::Script,
        3 => Destination::Font,
        4 => Destination::Image,
        5 => Destination::Fetch,
        7 => Destination::EventSource,
        _ => Destination::Other,
    }
}

fn kind_to(k: ResponseType) -> u8 {
    match k {
        ResponseType::Basic => 0,
        ResponseType::Cors => 1,
        ResponseType::Opaque => 2,
        ResponseType::OpaqueRedirect => 3,
    }
}

fn kind_from(v: u8) -> ResponseType {
    match v {
        1 => ResponseType::Cors,
        2 => ResponseType::Opaque,
        3 => ResponseType::OpaqueRedirect,
        _ => ResponseType::Basic,
    }
}

pub fn request_to_ipc(r: &Request) -> FetchRequest {
    FetchRequest {
        url: r.url.clone(),
        method: r.method.clone(),
        headers: r.headers.clone(),
        body: r.body.clone(),
        mode: mode_to(r.mode),
        credentials: cred_to(r.credentials),
        redirect: redirect_to(r.redirect),
        cache: cache_to(r.cache),
        referrer: r.referrer.clone(),
        origin: r.origin.clone(),
        destination: dest_to(r.destination),
        referrer_policy: Referrer::code(r.asker.referrer),
    }
}

// `..default()`: campos novos do motor ficam no padrão.
#[allow(clippy::needless_update)]
pub fn request_from_ipc(r: FetchRequest) -> Request {
    Request {
        url: r.url,
        method: r.method,
        headers: r.headers,
        body: r.body,
        mode: mode_from(r.mode),
        credentials: cred_from(r.credentials),
        redirect: redirect_from(r.redirect),
        cache: cache_from(r.cache),
        referrer: r.referrer,
        origin: r.origin,
        destination: dest_from(r.destination),
        asker: Asker {
            referrer: Referrer::from_code(r.referrer_policy),
            ..Asker::default()
        },
        ..Request::default()
    }
}

pub fn response_to_ipc(r: Response) -> FetchResponse {
    FetchResponse {
        url: r.url,
        status: r.status,
        status_text: r.status_text,
        headers: r.headers,
        body: r.body,
        redirected: r.redirected,
        kind: kind_to(r.kind),
        from_cache: r.from_cache,
    }
}

#[allow(clippy::needless_update)]
pub fn response_from_ipc(r: FetchResponse) -> Response {
    Response {
        url: r.url,
        status: r.status,
        status_text: r.status_text,
        headers: r.headers,
        body: r.body,
        redirected: r.redirected,
        kind: kind_from(r.kind),
        from_cache: r.from_cache,
        ..Response::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enums_round_trip() {
        for d in [
            Destination::Document,
            Destination::Style,
            Destination::Script,
            Destination::Font,
            Destination::Image,
            Destination::Fetch,
            Destination::Other,
            Destination::EventSource,
        ] {
            assert_eq!(dest_from(dest_to(d)), d);
            assert!(dest_to(d) <= rush_ipc::DESTINATION_MAX);
        }
        for m in [
            RequestMode::Navigate,
            RequestMode::SameOrigin,
            RequestMode::NoCors,
            RequestMode::Cors,
        ] {
            assert_eq!(mode_from(mode_to(m)), m);
        }
        for c in [
            CacheMode::Default,
            CacheMode::NoStore,
            CacheMode::Reload,
            CacheMode::NoCache,
            CacheMode::ForceCache,
            CacheMode::OnlyIfCached,
        ] {
            assert_eq!(cache_from(cache_to(c)), c);
        }
        for k in [
            ResponseType::Basic,
            ResponseType::Cors,
            ResponseType::Opaque,
            ResponseType::OpaqueRedirect,
        ] {
            assert_eq!(kind_from(kind_to(k)), k);
        }
    }
}
