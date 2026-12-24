//! Encrypted Media Extensions: a parte nativa.
//!
//! As classes JS (`MediaKeySystemAccess`, `MediaKeys`, `MediaKeySession`,
//! `MediaKeyStatusMap`, os eventos) ficam em `eme.js`. Quem escolhe a
//! configuração, guarda as chaves e decifra é o CDM do processo do
//! navegador (`rush-cdm`): daqui saem pedidos ([`CdmRequest`], com um número
//! de pedido que a promessa JS espera) e para cá voltam respostas e eventos
//! ([`CdmReply`]). As respostas, e o evento `encrypted` que o demuxer do MSE
//! levanta, entram numa caixa de entrada que um gancho JS esvazia numa
//! tarefa ([`Task::Eme`]).

use rush_dom::NodeId;
use rush_ipc::eme::{CdmReply, CdmRequest, CdmValue, SessionType, MAX_EME_BLOB, MAX_EME_CONFIG};
use rush_js::embed as E;
use rush_js::{Runtime, Value};
use rush_media::cenc::InitData;

use crate::dom::{arg, num_arg, str_arg, R};
use crate::state::{with, MediaCmd, State, Task};

/// O que o gancho JS recebe.
pub(crate) enum Inbox {
    Reply(CdmReply),
    /// `encrypted` num elemento: tipo e dados de inicialização.
    Encrypted(NodeId, &'static str, Vec<u8>),
}

/// Dados de inicialização iguais disparam `encrypted` uma vez só por
/// elemento (como no Chrome); um teto evita crescer sem fim.
const MAX_SEEN: usize = 64;

/// Põe algo na caixa de entrada e agenda o gancho.
pub(crate) fn post(s: &mut State, item: Inbox) {
    s.eme_inbox.push_back(item);
    if !s.eme_task {
        s.eme_task = true;
        s.tasks.push_back(Task::Eme);
    }
}

/// Dados de inicialização achados pelo demuxer do MSE num elemento: vira
/// `encrypted` (`cenc` com os `pssh`, ou `keyids` com os KIDs padrão
/// quando o arquivo não traz `pssh`).
pub(crate) fn protection(s: &mut State, el: NodeId, data: InitData) {
    let (ty, bytes) = match data {
        InitData::Pssh(p) => ("cenc", p),
        InitData::KeyIds(kids) => {
            let mut j = String::from("{\"kids\":[");
            for (i, k) in kids.iter().enumerate() {
                if i > 0 {
                    j.push(',');
                }
                j.push('"');
                j.push_str(&b64url(k));
                j.push('"');
            }
            j.push_str("]}");
            ("keyids", j.into_bytes())
        }
    };
    if bytes.is_empty() || bytes.len() > MAX_EME_BLOB {
        return;
    }
    let st = s.media.entry(el).or_default();
    if st.eme_seen.iter().any(|(t, d)| *t == ty && *d == bytes) {
        return;
    }
    if st.eme_seen.len() >= MAX_SEEN {
        st.eme_seen.remove(0);
    }
    st.eme_seen.push((ty, bytes.clone()));
    post(s, Inbox::Encrypted(el, ty, bytes));
}

fn b64url(b: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        let k = c.len() + 1;
        for i in 0..k {
            out.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

/// `N.emeHook(f)`: o gancho que esvazia a caixa de entrada (fica vivo
/// enquanto a página existir).
fn eme_hook(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let f = arg(args, 0);
    if !E::is_callable(rt, f) {
        return Err(rt.type_error("emeHook: função"));
    }
    let r = rt.root(f);
    if let Some(old) = with(|s| s.eme_hook.replace(r)) {
        rt.unroot(old);
    }
    Ok(Value::Undefined)
}

fn bytes_arg(rt: &mut Runtime, args: &[Value], i: usize) -> Result<Vec<u8>, Value> {
    let b = E::buffer_bytes(rt, arg(args, i)).unwrap_or_default();
    if b.len() > MAX_EME_BLOB {
        return Err(rt.type_error("dados grandes demais"));
    }
    Ok(b)
}

fn u32_arg(rt: &mut Runtime, args: &[Value], i: usize) -> Result<u32, Value> {
    let n = num_arg(rt, args, i)?;
    if !(n >= 0.0 && n <= f64::from(u32::MAX)) {
        return Err(rt.type_error("número inválido"));
    }
    Ok(n as u32)
}

fn text_arg(rt: &mut Runtime, args: &[Value], i: usize) -> Result<String, Value> {
    let s = str_arg(rt, args, i)?;
    if s.len() > MAX_EME_CONFIG {
        return Err(rt.type_error("texto grande demais"));
    }
    Ok(s)
}

/// `N.emeSend(tipo, ...)`: um pedido ao CDM do navegador.
fn eme_send(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let kind = str_arg(rt, args, 0)?;
    let a = &args[1.min(args.len())..];
    let req = match kind.as_str() {
        "access" => CdmRequest::Access {
            req: u32_arg(rt, a, 0)?,
            key_system: text_arg(rt, a, 1)?,
            configs: text_arg(rt, a, 2)?,
        },
        "keys" => {
            let keys = u32_arg(rt, a, 1)?;
            with(|s| s.eme_keys.push(keys));
            CdmRequest::CreateKeys {
                req: u32_arg(rt, a, 0)?,
                keys,
                key_system: text_arg(rt, a, 2)?,
                config: text_arg(rt, a, 3)?,
            }
        }
        "cert" => CdmRequest::SetServerCertificate {
            req: u32_arg(rt, a, 0)?,
            keys: u32_arg(rt, a, 1)?,
            cert: bytes_arg(rt, a, 2)?,
        },
        "policy" => {
            let v = arg(a, 2);
            CdmRequest::GetStatusForPolicy {
                req: u32_arg(rt, a, 0)?,
                keys: u32_arg(rt, a, 1)?,
                min_hdcp_version: if matches!(v, Value::Null | Value::Undefined) {
                    None
                } else {
                    Some(text_arg(rt, a, 2)?)
                },
            }
        }
        "session" => CdmRequest::CreateSession {
            keys: u32_arg(rt, a, 0)?,
            session: u32_arg(rt, a, 1)?,
            session_type: SessionType::parse(&str_arg(rt, a, 2)?)
                .ok_or_else(|| rt.type_error("sessionType inválido"))?,
        },
        "generate" => CdmRequest::GenerateRequest {
            req: u32_arg(rt, a, 0)?,
            session: u32_arg(rt, a, 1)?,
            init_data_type: text_arg(rt, a, 2)?,
            init_data: bytes_arg(rt, a, 3)?,
        },
        "load" => CdmRequest::Load {
            req: u32_arg(rt, a, 0)?,
            session: u32_arg(rt, a, 1)?,
            session_id: text_arg(rt, a, 2)?,
        },
        "update" => CdmRequest::Update {
            req: u32_arg(rt, a, 0)?,
            session: u32_arg(rt, a, 1)?,
            response: bytes_arg(rt, a, 2)?,
        },
        "close" => CdmRequest::Close {
            req: u32_arg(rt, a, 0)?,
            session: u32_arg(rt, a, 1)?,
        },
        "remove" => CdmRequest::Remove {
            req: u32_arg(rt, a, 0)?,
            session: u32_arg(rt, a, 1)?,
        },
        _ => return Err(rt.type_error("emeSend: tipo desconhecido")),
    };
    with(|s| s.cdm_requests.push(req));
    Ok(Value::Undefined)
}

/// `N.emeSetKeys(elemento, keys, protegido)`: liga (`keys >= 0`) ou solta
/// (`-1`) o `MediaKeys` do elemento no player. `protegido`: o CDM é de
/// caminho protegido (ver [`crate::state::MediaElementState::media_keys_protected`]).
fn eme_set_keys(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = crate::wrap::this_node(rt, arg(args, 0))?;
    let k = num_arg(rt, args, 1)?;
    let keys = (k >= 0.0 && k <= f64::from(u32::MAX)).then_some(k as u32);
    let protected = keys.is_some() && matches!(arg(args, 2), Value::Bool(true));
    with(|s| {
        let st = s.media.entry(id).or_default();
        st.media_keys = keys;
        st.media_keys_protected = protected;
        s.media_cmds.push((id.0, MediaCmd::SetMediaKeys(keys)));
        // Com um `MediaSource` já ligado, ele passa agora ao pipeline do
        // sistema (com o que já foi anexado).
        crate::mse::ensure_protected(s, id);
        crate::pip::recheck(s);
        crate::media_ui::refresh(s, id);
    });
    Ok(Value::Undefined)
}

/// `N.emeTake()`: esvazia a caixa de entrada. Cada item é um vetor:
/// - `['done', req, valor]` (valor: `undefined`, booleano, texto);
/// - `['fail', req, nome do erro, mensagem]`;
/// - `['message', sessão, tipo, ArrayBuffer]`;
/// - `['statuses', sessão, [kid, estado, ...], validade]`;
/// - `['closed', sessão, motivo]`;
/// - `['encrypted', elemento, tipo, ArrayBuffer]`.
fn eme_take(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    let items: Vec<Inbox> = with(|s| s.eme_inbox.drain(..).collect());
    let mut out = Vec::with_capacity(items.len());
    for it in items {
        let v = match it {
            Inbox::Reply(CdmReply::Done { req, value }) => {
                let v = match value {
                    CdmValue::None => Value::Undefined,
                    CdmValue::Bool(b) => Value::Bool(b),
                    CdmValue::Text(t) => rt.new_string(&t),
                    CdmValue::Status(st) => rt.new_string(st.as_str()),
                };
                let k = rt.new_string("done");
                rt.new_array(&[k, Value::Number(f64::from(req)), v])
            }
            Inbox::Reply(CdmReply::Failed { req, error }) => {
                let k = rt.new_string("fail");
                let n = rt.new_string(error.kind.as_str());
                let m = rt.new_string(&error.message);
                rt.new_array(&[k, Value::Number(f64::from(req)), n, m])
            }
            Inbox::Reply(CdmReply::Message {
                session,
                message_type,
                data,
            }) => {
                let k = rt.new_string("message");
                let t = rt.new_string(message_type.as_str());
                let d = buffer(rt, &data)?;
                rt.new_array(&[k, Value::Number(f64::from(session)), t, d])
            }
            Inbox::Reply(CdmReply::KeyStatuses {
                session,
                statuses,
                expiration,
            }) => {
                let mut flat = Vec::with_capacity(statuses.len() * 2);
                for (kid, st) in &statuses {
                    flat.push(buffer(rt, kid)?);
                    flat.push(rt.new_string(st.as_str()));
                }
                let k = rt.new_string("statuses");
                let l = rt.new_array(&flat);
                rt.new_array(&[
                    k,
                    Value::Number(f64::from(session)),
                    l,
                    Value::Number(expiration),
                ])
            }
            Inbox::Reply(CdmReply::Closed { session, reason }) => {
                let k = rt.new_string("closed");
                let r = rt.new_string(reason.as_str());
                rt.new_array(&[k, Value::Number(f64::from(session)), r])
            }
            Inbox::Encrypted(el, ty, data) => {
                let k = rt.new_string("encrypted");
                let e = crate::wrap::wrap(rt, el);
                let t = rt.new_string(ty);
                let d = buffer(rt, &data)?;
                rt.new_array(&[k, e, t, d])
            }
        };
        out.push(v);
    }
    Ok(rt.new_array(&out))
}

/// Um `ArrayBuffer` novo com os bytes.
fn buffer(rt: &mut Runtime, b: &[u8]) -> R {
    let u8a = E::new_uint8_array(rt, b)?;
    rt.get(u8a, "buffer").map_err(|e| e.value)
}

/// Roda o gancho (tarefa [`Task::Eme`]).
pub(crate) fn run_hook(rt: &mut Runtime) {
    let hook = with(|s| {
        s.eme_task = false;
        s.eme_hook
    });
    let Some(h) = hook else {
        // Sem `eme.js` (não acontece): descarta para não crescer.
        with(|s| s.eme_inbox.clear());
        return;
    };
    let f = rt.rooted(h);
    let f = rt.temp_root(f);
    if let Err(e) = rt.call(f, Value::Undefined, &[]) {
        crate::report_error(rt, &e);
    }
}

pub(crate) fn install(rt: &mut Runtime, n: Value) {
    for (name, f, len) in [
        ("emeHook", eme_hook as rush_js::NativeFn, 1),
        ("emeSend", eme_send, 4),
        ("emeSetKeys", eme_set_keys, 3),
        ("emeTake", eme_take, 0),
    ] {
        rt.define_function(n, name, f, len);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn b64url_sem_padding() {
        assert_eq!(super::b64url(&[0xfb, 0xff]), "-_8");
        assert_eq!(super::b64url(b"abc"), "YWJj");
        assert_eq!(super::b64url(b"a"), "YQ");
    }
}
