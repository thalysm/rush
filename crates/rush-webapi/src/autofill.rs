//! Campos de login e de endereço: reconhecer, preencher e notar o envio.
//!
//! Aqui só se sabe *que tipo* de campo é cada um; o que a pessoa guardou
//! está no navegador, que manda os valores depois de ela escolher (ver
//! `rush_ipc::fill`). Só entram campos visíveis: quem diz o que está à
//! vista é o embutidor, que tem o layout ([`Visible`]).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use rush_dom::{Document, NodeId};
use rush_engine::Page;
use rush_ipc::fill::{FieldInfo, FieldKind, FillCmd, Hidden, MAX_FILL_FIELDS};
use rush_ipc::fill::{MAX_FILL_PASSWORD, MAX_FILL_USER};
use rush_js::{Runtime, Value};

use crate::dom;
use crate::state::{with, State, Target};
use crate::wrap::wrap;
use crate::{checkpoint, scripts, WebRuntime};

/// Caixa do elemento na janela da página (px CSS), ou `None` se a pessoa não
/// o vê (sem caixa, transparente, minúsculo ou fora do documento).
pub type Visible<'a> = &'a dyn Fn(&Document, NodeId) -> Option<[f32; 4]>;

/// Depois disso, um envio que não deu em nada é esquecido.
const ATTEMPT_LIFE: Duration = Duration::from_secs(30);
/// Entre duas varreduras de documento por causa de mudanças.
const SCAN_GAP: Duration = Duration::from_millis(250);

/// Um login que a pessoa mandou e ainda não se sabe no que deu.
struct Attempt {
    username: String,
    password: Hidden,
    new: bool,
    fields: Vec<NodeId>,
    at: Instant,
}

/// O que se acompanha no documento.
#[derive(Default)]
pub(crate) struct Track {
    attempt: Option<Attempt>,
    /// Já foram campo de senha ("mostrar senha" troca o `type` para texto).
    passwords: rush_dom::NodeSet,
    /// Último usuário digitado num campo de usuário (logins em duas etapas
    /// na mesma página).
    username: String,
    scan: Option<(u64, Instant, bool)>,
}

impl Track {
    pub fn was_password(&self, id: NodeId) -> bool {
        self.passwords.contains(&id)
    }
}

/// Resultado de [`WebRuntime::autofill_poll`].
#[derive(Default, Debug, PartialEq)]
pub struct Polled {
    /// Usuário, senha e se é cadastro ou troca de senha.
    pub submitted: Option<(String, Hidden, bool)>,
    /// Há um campo de senha à vista.
    pub login_form: bool,
}

impl WebRuntime {
    /// Elemento com o foco.
    pub fn focused_node(&self) -> Option<NodeId> {
        self.st().focused
    }

    /// O campo em foco, se dá para preencher, e os visíveis do mesmo
    /// formulário.
    pub fn autofill_focus(&mut self, page: &mut Page, visible: Visible) -> Option<FieldInfo> {
        self.st().focused?;
        self.inside(page, |_| with(|s| describe(s, visible)))
    }

    /// Preenche o que a pessoa escolheu. Os campos são achados de novo: o
    /// que sumiu ou ficou escondido no meio do caminho não recebe nada.
    pub fn autofill_fill(&mut self, page: &mut Page, cmd: &FillCmd, visible: Visible) -> bool {
        self.inside(page, |rt| {
            let done = fill(rt, cmd, visible);
            checkpoint(rt);
            scripts::pump(rt);
            with(dom::sync_caret);
            done
        })
    }

    /// Acompanha o envio de um login. `visible` é `None` sem layout (aba em
    /// segundo plano); `leaving`: a página pediu outra navegação agora.
    pub fn autofill_poll(
        &mut self,
        page: &mut Page,
        visible: Option<Visible>,
        leaving: bool,
    ) -> Polled {
        self.inside(page, |_| with(|s| poll(s, visible, leaving)))
    }
}

// ----------------------------------------------------------- reconhecer

fn kind_of_input(s: &State, id: NodeId) -> Option<&'static str> {
    let e = s.doc.element(id)?;
    match &*e.tag {
        "select" => Some("select"),
        "textarea" => Some("textarea"),
        "input" => Some(match dom::input_type(s, id).as_str() {
            "password" => "password",
            "text" => "text",
            "email" => "email",
            "tel" => "tel",
            "number" => "number",
            "url" => "url",
            _ => return None,
        }),
        _ => None,
    }
}

/// Minúsculas, sem acento, palavras separadas por um espaço
/// (`billingZipCode` vira `billing zip code`).
fn words(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_lower = false;
    for c in text.chars().take(200) {
        if c.is_uppercase() && prev_lower {
            out.push(' ');
        }
        prev_lower = c.is_lowercase() || c.is_ascii_digit();
        let c = match c {
            'à'..='å' | 'À'..='Å' => 'a',
            'ç' | 'Ç' => 'c',
            'è'..='ë' | 'È'..='Ë' => 'e',
            'ì'..='ï' | 'Ì'..='Ï' => 'i',
            'ñ' | 'Ñ' => 'n',
            'ò'..='ö' | 'Ò'..='Ö' => 'o',
            'ù'..='ü' | 'Ù'..='Ü' => 'u',
            c if c.is_alphanumeric() => {
                out.extend(c.to_lowercase());
                continue;
            }
            _ => ' ',
        };
        if c != ' ' || !out.ends_with(' ') {
            out.push(c);
        }
    }
    out
}

/// Alguma das expressões aparece como palavras inteiras.
fn has(text: &str, any: &[&str]) -> bool {
    let b = text.as_bytes();
    any.iter().any(|w| {
        let mut from = 0;
        while let Some(i) = text[from..].find(w) {
            let (a, z) = (from + i, from + i + w.len());
            if (a == 0 || b[a - 1] == b' ') && (z == b.len() || b[z] == b' ') {
                return true;
            }
            from = z;
        }
        false
    })
}

/// O tipo pedido por `autocomplete`. `Some(None)`: há um tipo e não é nosso
/// (cartão, código de uso único, data...).
fn by_attribute(v: &str) -> Option<Option<FieldKind>> {
    let v = v.trim().to_ascii_lowercase();
    // `section-x shipping home street-address webauthn`: vale o último que
    // não é marca.
    let t = v
        .split_ascii_whitespace()
        .rev()
        .find(|t| *t != "webauthn")?;
    match t {
        "on" | "off" | "nope" | "none" | "false" | "disabled" => None,
        t => match FieldKind::from_token(t) {
            Some(k) if !t.starts_with("x-") => Some(Some(k)),
            _ if t.starts_with("cc-")
                || t.starts_with("bday")
                || matches!(
                    t,
                    "one-time-code"
                        | "transaction-amount"
                        | "transaction-currency"
                        | "sex"
                        | "language"
                        | "photo"
                        | "impp"
                        | "url"
                        | "organization-title"
                        | "nickname"
                        | "honorific-prefix"
                        | "honorific-suffix"
                        | "address-level4"
                        | "tel-country-code"
                        | "tel-extension"
                ) =>
            {
                Some(None)
            }
            // Valor inventado pela página (truque comum para desligar).
            _ => None,
        },
    }
}

const OTHER: &[&str] = &[
    "cartao",
    "card",
    "credit",
    "cvv",
    "cvc",
    "cvv2",
    "titular",
    "validade",
    "cpf",
    "cnpj",
    "rg",
    "captcha",
    "busca",
    "buscar",
    "pesquisa",
    "pesquisar",
    "search",
    "query",
    "cupom",
    "coupon",
    "voucher",
    "otp",
    "token",
    "pin",
    "verification code",
    "codigo de verificacao",
    "estado civil",
    "conta bancaria",
    "agencia",
    "quantidade",
    "quantity",
];

/// Por nome, rótulo e exemplo do campo, em português e inglês.
fn by_text(t: &str, input: &str) -> Option<FieldKind> {
    use FieldKind::*;
    if has(t, OTHER) {
        return None;
    }
    let table: &[(FieldKind, &[&str])] = &[
        (Email, &["email", "e mail", "mail", "correio eletronico"]),
        (
            PostalCode,
            &[
                "cep",
                "zip",
                "zipcode",
                "zip code",
                "postal",
                "postcode",
                "post code",
                "postalcode",
            ],
        ),
        (
            Tel,
            &[
                "telefone",
                "tel",
                "phone",
                "celular",
                "whatsapp",
                "mobile",
                "fone",
                "telephone",
                "phonenumber",
                "telemovel",
            ],
        ),
        (
            Username,
            &[
                "usuario",
                "username",
                "user name",
                "userid",
                "user id",
                "login",
                "nickname",
                "apelido",
                "identifier",
                "user",
            ],
        ),
        (
            Organization,
            &[
                "empresa",
                "company",
                "organization",
                "organisation",
                "organizacao",
                "razao social",
                "nome da empresa",
            ],
        ),
        (
            FamilyName,
            &[
                "sobrenome",
                "last name",
                "lastname",
                "surname",
                "family name",
                "familyname",
                "lname",
                "ultimo nome",
                "apelidos",
            ],
        ),
        (
            GivenName,
            &[
                "primeiro nome",
                "first name",
                "firstname",
                "given name",
                "givenname",
                "fname",
            ],
        ),
        (
            Line2,
            &[
                "complemento",
                "apartamento",
                "apto",
                "apartment",
                "apt",
                "suite",
                "address2",
                "address 2",
                "address line2",
                "address line 2",
                "addressline2",
                "endereco2",
                "endereco 2",
                "line2",
                "line 2",
            ],
        ),
        (
            District,
            &[
                "bairro",
                "district",
                "neighborhood",
                "neighbourhood",
                "distrito",
            ],
        ),
        (City, &["cidade", "city", "municipio", "localidade", "town"]),
        (State, &["estado", "state", "uf", "province", "provincia"]),
        (Country, &["pais", "country"]),
        (
            StreetNumber,
            &[
                "numero",
                "number",
                "num",
                "nro",
                "street number",
                "house number",
                "housenumber",
                "numero da casa",
            ],
        ),
        (
            Line1,
            &[
                "rua",
                "logradouro",
                "endereco",
                "address",
                "street",
                "avenida",
                "address1",
                "address 1",
                "addressline1",
                "address line1",
                "morada",
                "streetaddress",
            ],
        ),
        (
            Name,
            &[
                "nome completo",
                "full name",
                "fullname",
                "nome",
                "name",
                "your name",
                "seu nome",
            ],
        ),
    ];
    let not_name = [
        "produto", "product", "arquivo", "file", "mae", "pai", "pet", "display", "projeto",
        "project", "domain", "dominio", "grupo", "group",
    ];
    for (k, w) in table {
        if !has(t, w) {
            continue;
        }
        return match k {
            Name if has(t, &not_name) => None,
            // "Número" só vale perto de uma rua (ver `settle`).
            StreetNumber if input == "tel" => Some(Tel),
            k => Some(*k),
        };
    }
    None
}

/// Rótulos do documento por `id` do campo.
fn labels(s: &State) -> HashMap<String, String> {
    let mut m = HashMap::new();
    for d in s.doc.descendants(NodeId::ROOT) {
        if !s.doc.is_tag(d, "label") {
            continue;
        }
        if let Some(f) = s.doc.element(d).and_then(|e| e.attr("for")) {
            m.entry(f.to_string())
                .or_insert_with(|| s.doc.text_content(d));
        }
    }
    m
}

/// Tudo que descreve o campo, em palavras.
fn describe_text(s: &State, id: NodeId, labels: &HashMap<String, String>) -> String {
    let Some(e) = s.doc.element(id) else {
        return String::new();
    };
    let mut out = String::new();
    for a in ["name", "id", "placeholder", "aria-label", "title"] {
        if let Some(v) = e.attr(a) {
            out.push_str(&words(v));
            out.push(' ');
        }
    }
    let mut label = e.id().and_then(|i| labels.get(i)).cloned();
    if label.is_none() {
        let mut cur = s.doc.parent(id);
        for _ in 0..4 {
            let Some(c) = cur else { break };
            if s.doc.is_tag(c, "label") {
                label = Some(s.doc.text_content(c));
                break;
            }
            cur = s.doc.parent(c);
        }
    }
    if label.is_none() {
        // `<label>CEP</label><input>` sem ligação, ou um texto curto antes.
        label = s
            .doc
            .prev_element_sibling(id)
            .filter(|p| matches!(s.doc.tag(*p), Some("label" | "span" | "div" | "p" | "b")))
            .map(|p| s.doc.text_content(p))
            .filter(|t| t.trim().chars().count() <= 40);
    }
    if let Some(l) = label {
        out.push_str(&words(l.trim()));
    }
    out.trim().to_string()
}

#[derive(Clone, Copy, PartialEq)]
enum Group {
    Form(NodeId),
    /// Campos fora de formulário: o documento é o grupo.
    Loose,
}

fn group_of(s: &State, id: NodeId) -> Group {
    dom::form_of_control(s, id).map_or(Group::Loose, Group::Form)
}

fn members(s: &State, g: Group) -> Vec<NodeId> {
    s.doc
        .descendants(NodeId::ROOT)
        .filter(|d| kind_of_input(s, *d).is_some() && group_of(s, *d) == g)
        .take(200)
        .collect()
}

fn is_password(s: &State, id: NodeId) -> bool {
    kind_of_input(s, id) == Some("password") || s.autofill.passwords.contains(&id)
}

fn value(s: &State, id: NodeId) -> String {
    dom::editable_text(s, id)
}

/// O formulário fala em criar conta ou trocar de senha.
fn looks_like_signup(s: &State, g: Group, text: &str) -> bool {
    const W: &[&str] = &[
        "cadastro",
        "cadastrar",
        "cadastre",
        "registro",
        "registrar",
        "register",
        "registration",
        "signup",
        "sign up",
        "criar conta",
        "crie sua conta",
        "create account",
        "create an account",
        "inscrever",
        "nova senha",
        "new password",
        "newpassword",
        "confirmar senha",
        "confirme a senha",
        "confirm password",
        "repita a senha",
        "repeat password",
        "senha nova",
    ];
    if has(text, W) {
        return true;
    }
    let Group::Form(f) = g else { return false };
    let mut t = String::new();
    if let Some(e) = s.doc.element(f) {
        for a in ["id", "name", "class", "action"] {
            t.push_str(&words(e.attr(a).unwrap_or("")));
            t.push(' ');
        }
    }
    for d in s.doc.descendants(f) {
        let Some(e) = s.doc.element(d) else { continue };
        match &*e.tag {
            "button"
                if e.attr("type")
                    .map_or(true, |t| t.eq_ignore_ascii_case("submit")) =>
            {
                t.push_str(&words(&s.doc.text_content(d)));
                t.push(' ');
            }
            "input" if dom::input_type(s, d) == "submit" => {
                t.push_str(&words(e.attr("value").unwrap_or("")));
                t.push(' ');
            }
            _ => {}
        }
    }
    has(&t, W)
}

struct Classified {
    id: NodeId,
    kind: FieldKind,
    /// O tipo veio do `autocomplete`, não do texto.
    sure: bool,
}

/// Dá um tipo a cada campo do grupo.
fn classify(s: &State, g: Group) -> Vec<Classified> {
    use FieldKind::*;
    let ids = members(s, g);
    let labels = labels(s);
    let mut out: Vec<Classified> = Vec::new();
    // Posição (em `ids`) de cada campo de texto, para achar o usuário.
    let mut texts: Vec<NodeId> = Vec::new();
    let mut passwords: Vec<(NodeId, Option<FieldKind>, String)> = Vec::new();
    let mut before_first: Option<NodeId> = None;
    for id in ids {
        let Some(input) = kind_of_input(s, id) else {
            continue;
        };
        let ac = s
            .doc
            .element(id)
            .and_then(|e| e.attr("autocomplete"))
            .unwrap_or("");
        let told = by_attribute(ac);
        if told == Some(None) {
            continue;
        }
        let told = told.flatten();
        if is_password(s, id) {
            let t = describe_text(s, id, &labels);
            if has(&t, OTHER) && told.is_none() {
                continue;
            }
            if passwords.is_empty() {
                before_first = texts.last().copied();
            }
            passwords.push((id, told.filter(|k| k.is_password()), t));
            continue;
        }
        if matches!(input, "text" | "email" | "tel" | "number") {
            texts.push(id);
        }
        let off = ac.trim().eq_ignore_ascii_case("off");
        let guess = || {
            let k = by_text(&describe_text(s, id, &labels), input);
            match (k, input) {
                (_, "email") => Some(Email),
                (None, "tel") => Some(Tel),
                (Some(Line1), "textarea") => Some(StreetAddress),
                // Observações, mensagem: nada disso é endereço.
                (_, "textarea" | "url") => None,
                (Some(k), "select") => matches!(k, State | Country | City).then_some(k),
                (Some(k), "number") => matches!(k, PostalCode | StreetNumber | Tel).then_some(k),
                (k, _) => k,
            }
        };
        if let Some(k) = told.or_else(|| if off { None } else { guess() }) {
            out.push(Classified {
                id,
                kind: k,
                sure: told.is_some(),
            });
        }
    }
    if !passwords.is_empty() {
        let n = passwords.len();
        let signup = passwords.iter().any(|(_, _, t)| looks_like_signup(s, g, t)) || n > 1;
        let old = |t: &str| {
            has(
                t,
                &[
                    "atual",
                    "current",
                    "antiga",
                    "old",
                    "oldpassword",
                    "currentpassword",
                    "senha atual",
                ],
            )
        };
        let mut any_current = false;
        for (i, (id, told, t)) in passwords.iter().enumerate() {
            let k = told.unwrap_or(if !signup || old(t) || (n >= 3 && i == 0) {
                CurrentPassword
            } else {
                NewPassword
            });
            any_current |= k == CurrentPassword;
            out.push(Classified {
                id: *id,
                kind: k,
                sure: told.is_some(),
            });
        }
        // O usuário do login: o campo marcado, ou o texto logo antes da
        // primeira senha.
        if any_current && !out.iter().any(|c| c.kind == Username && c.sure) {
            if let Some(u) = before_first {
                match out.iter_mut().find(|c| c.id == u) {
                    Some(c) => c.kind = Username,
                    None => out.push(Classified {
                        id: u,
                        kind: Username,
                        sure: false,
                    }),
                }
                out.retain(|c| c.kind != Username || c.id == u);
            }
        }
    }
    settle(&mut out);
    let order: rush_dom::NodeMap<usize> = s
        .doc
        .descendants(NodeId::ROOT)
        .enumerate()
        .map(|(i, n)| (n, i))
        .collect();
    out.sort_by_key(|c| order.get(&c.id).copied().unwrap_or(usize::MAX));
    out
}

/// Descarta palpites que só fazem sentido acompanhados.
fn settle(v: &mut Vec<Classified>) {
    use FieldKind::*;
    let street = v
        .iter()
        .any(|c| matches!(c.kind, Line1 | StreetAddress | PostalCode));
    v.retain(|c| c.sure || c.kind != StreetNumber || street);
    let places = v.iter().filter(|c| !c.kind.is_login()).count();
    // Um "nome" ou "estado" sozinho pode ser qualquer coisa; e-mail e
    // telefone são o que dizem.
    v.retain(|c| c.sure || places > 1 || c.kind.is_login() || matches!(c.kind, Email | Tel));
}

fn fillable(s: &State, id: NodeId) -> bool {
    s.doc.element(id).is_some_and(|e| {
        !rush_style::fields::disabled(&s.doc, id)
            && (e.attr("readonly").is_none() || &*e.tag == "select")
    })
}

/// Os campos visíveis e preenchíveis do grupo de `id`.
fn reachable(s: &State, id: NodeId, visible: Visible) -> Vec<(NodeId, FieldKind)> {
    classify(s, group_of(s, id))
        .into_iter()
        .filter(|c| fillable(s, c.id) && visible(&s.doc, c.id).is_some())
        .take(MAX_FILL_FIELDS)
        .map(|c| (c.id, c.kind))
        .collect()
}

fn describe(s: &mut State, visible: Visible) -> Option<FieldInfo> {
    let id = s.focused.filter(|f| s.doc.is_connected(*f))?;
    kind_of_input(s, id)?;
    if kind_of_input(s, id) == Some("password") {
        s.autofill.passwords.insert(id);
    }
    let rect = visible(&s.doc, id).filter(|_| fillable(s, id))?;
    let all = reachable(s, id, visible);
    let kind = all.iter().find(|(n, _)| *n == id)?.1;
    let login = kind.is_login();
    let max_len = s
        .doc
        .element(id)
        .and_then(|e| e.attr("maxlength")?.trim().parse::<u16>().ok())
        .unwrap_or(0);
    Some(FieldInfo {
        form: id.0,
        kind,
        rect,
        empty: value(s, id).is_empty(),
        group: all
            .iter()
            .map(|(_, k)| *k)
            .filter(|k| *k == FieldKind::Email || k.is_login() == login)
            .collect(),
        max_len,
    })
}

// ------------------------------------------------------------- preencher

/// Troca o valor como quem digita: `input` e, no fim, `change`.
fn put(rt: &mut Runtime, id: NodeId, text: &str) {
    let max = with(|s| {
        s.doc
            .element(id)
            .and_then(|e| e.attr("maxlength")?.trim().parse::<usize>().ok())
    });
    let text: String = match max {
        Some(m) => text.chars().take(m).collect(),
        None => text.to_string(),
    };
    if with(|s| value(s, id)) == text {
        return;
    }
    dom::set_editable_text(rt, id, &text);
    with(|s| {
        let n = text.chars().count();
        s.carets.insert(id, (n, n));
        if s.dirty_value == Some(id) {
            s.dirty_value = None;
        }
    });
    let t = wrap(rt, id);
    let kind = rt.new_string("insertReplacementText");
    let data = rt.new_string(&text);
    dom::call_hook(rt, "compose", &[t, kind, data, Value::Bool(false)]);
    if with(|s| s.doc.is_connected(id)) {
        dom::fire(rt, Target::Node(id), "change", true);
    }
}

/// Escolhe a opção que diz o mesmo que `text` (sigla, código ou nome).
fn choose(rt: &mut Runtime, id: NodeId, texts: &[&str]) -> bool {
    let pick = with(|s| {
        let opts = dom::options_of(s, id);
        let norm: Vec<(String, String)> = opts
            .iter()
            .map(|o| {
                (
                    words(&dom::option_value(s, *o)).trim().to_string(),
                    words(&s.doc.text_content(*o)).trim().to_string(),
                )
            })
            .collect();
        texts.iter().find_map(|t| {
            let t = words(t).trim().to_string();
            let i = norm
                .iter()
                .position(|(v, l)| !t.is_empty() && (*v == t || *l == t))?;
            Some((opts.clone(), i))
        })
    });
    let Some((opts, i)) = pick else {
        return false;
    };
    for (k, o) in opts.into_iter().enumerate() {
        if k == i {
            dom::set_on(o, Some(true));
        } else {
            dom::set_on(o, Some(false));
        }
    }
    dom::fire(rt, Target::Node(id), "input", true);
    dom::fire(rt, Target::Node(id), "change", true);
    true
}

fn fill(rt: &mut Runtime, cmd: &FillCmd, visible: Visible) -> bool {
    let form = match cmd {
        FillCmd::Login { form, .. }
        | FillCmd::NewPassword { form, .. }
        | FillCmd::Address { form, .. } => NodeId(*form),
    };
    // O número vem do navegador, que o ouviu daqui; mesmo assim, só vale se
    // ainda for um campo deste documento.
    let targets = with(|s| {
        if form.index() >= s.doc.len() || !s.doc.is_connected(form) {
            return Vec::new();
        }
        reachable(s, form, visible)
    });
    let mut done = false;
    for (id, kind) in targets {
        // Um tratador de `input` pode ter tirado ou travado os seguintes.
        let ok =
            with(|s| s.doc.is_connected(id) && fillable(s, id) && visible(&s.doc, id).is_some());
        if !ok {
            continue;
        }
        match cmd {
            FillCmd::Login {
                username, password, ..
            } => match kind {
                FieldKind::Username if !username.is_empty() => {
                    put(rt, id, username);
                    done = true;
                }
                // Login por e-mail numa página que só pede o e-mail.
                FieldKind::Email if !username.is_empty() && id == form => {
                    put(rt, id, username);
                    done = true;
                }
                FieldKind::CurrentPassword if !password.0.is_empty() => {
                    put(rt, id, &password.0);
                    done = true;
                }
                _ => {}
            },
            FillCmd::NewPassword { password, .. } => {
                if kind == FieldKind::NewPassword {
                    put(rt, id, &password.0);
                    done = true;
                }
            }
            FillCmd::Address { values, .. } => {
                if kind.is_password() {
                    continue;
                }
                let v: Vec<&str> = values
                    .iter()
                    .filter(|(k, v)| *k == kind && !v.is_empty())
                    .map(|(_, v)| v.as_str())
                    .collect();
                let Some(first) = v.first() else { continue };
                if with(|s| s.doc.is_tag(id, "select")) {
                    done |= choose(rt, id, &v);
                } else {
                    put(rt, id, first);
                    done = true;
                }
            }
        }
    }
    done
}

// ----------------------------------------------------------------- envio

fn clip(mut s: String, max: usize) -> Option<String> {
    if s.len() > max {
        return None;
    }
    s.retain(|c| !c.is_control());
    Some(s)
}

/// Guarda o login que está nos campos do grupo, se há um.
fn note(s: &mut State, g: Group) {
    let fields = classify(s, g);
    let pw: Vec<&Classified> = fields.iter().filter(|c| c.kind.is_password()).collect();
    let full: Vec<(NodeId, FieldKind, String)> = pw
        .iter()
        .map(|c| (c.id, c.kind, value(s, c.id)))
        .filter(|(_, _, v)| !v.is_empty())
        .collect();
    // A senha que passa a valer: a nova, quando há uma.
    let chosen = full
        .iter()
        .find(|(_, k, _)| *k == FieldKind::NewPassword)
        .or_else(|| full.first());
    let typed = fields
        .iter()
        .find(|c| c.kind == FieldKind::Username && !value(s, c.id).trim().is_empty())
        .or_else(|| {
            let end = pw.first().map(|c| c.id);
            fields
                .iter()
                .take_while(|c| Some(c.id) != end)
                .filter(|c| {
                    matches!(c.kind, FieldKind::Email | FieldKind::Tel)
                        && !value(s, c.id).trim().is_empty()
                })
                .last()
        })
        .map(|c| value(s, c.id).trim().to_string());
    if let Some(u) = typed.clone() {
        s.autofill.username = u;
    }
    let Some((_, kind, pass)) = chosen.cloned() else {
        return;
    };
    let username = typed.unwrap_or_else(|| s.autofill.username.clone());
    let ids: Vec<NodeId> = pw.iter().map(|c| c.id).collect();
    s.autofill.passwords.extend(ids.iter().copied());
    let (Some(username), true) = (
        clip(username, MAX_FILL_USER),
        pass.len() <= MAX_FILL_PASSWORD,
    ) else {
        return;
    };
    s.autofill.attempt = Some(Attempt {
        username,
        password: Hidden(pass),
        new: kind == FieldKind::NewPassword,
        fields: ids,
        at: Instant::now(),
    });
}

/// Um formulário vai ser enviado (antes do `submit`, que a página pode
/// cancelar para mandar por `fetch`).
pub(crate) fn submitting(form: NodeId) {
    with(|s| note(s, Group::Form(form)));
}

/// Clique da pessoa: num botão, pode ser o "Entrar" de uma página sem
/// `submit`; em qualquer outra coisa, ela desistiu do envio anterior.
pub(crate) fn pressed(target: NodeId) {
    with(|s| {
        let mut cur = Some(target);
        let mut button = None;
        while let Some(c) = cur {
            let Some(e) = s.doc.element(c) else { break };
            let is = match &*e.tag {
                "button" => true,
                "input" => matches!(
                    dom::input_type(s, c).as_str(),
                    "submit" | "button" | "image"
                ),
                "a" if e.attr("href").is_some_and(|h| {
                    let h = h.trim();
                    !(h.is_empty() || h.starts_with('#') || h.starts_with("javascript:"))
                }) =>
                {
                    s.autofill.attempt = None;
                    return;
                }
                "a" => true,
                _ => e
                    .attr("role")
                    .is_some_and(|r| r.eq_ignore_ascii_case("button")),
            };
            if is {
                button = Some(c);
                break;
            }
            cur = s.doc.parent(c);
        }
        if let Some(b) = button {
            let g = group_of(s, b);
            note(s, g);
        }
    });
}

/// Enter num campo.
pub(crate) fn entered(target: NodeId) {
    with(|s| {
        if kind_of_input(s, target).is_some_and(|k| k != "textarea" && k != "select") {
            let g = group_of(s, target);
            note(s, g);
        }
    });
}

fn password_in_sight(s: &State, visible: Visible) -> bool {
    s.doc
        .descendants(NodeId::ROOT)
        .any(|d| is_password(s, d) && kind_of_input(s, d).is_some() && visible(&s.doc, d).is_some())
}

fn poll(s: &mut State, visible: Option<Visible>, leaving: bool) -> Polled {
    let mut out = Polled::default();
    let epoch = s.doc.epoch();
    let old = s.autofill.scan;
    let Some(visible) = visible else {
        out.login_form = old.is_some_and(|(_, _, v)| v);
        if leaving {
            out.submitted = take(s);
        }
        return out;
    };
    out.login_form = match old {
        Some((e, at, v)) if e == epoch || at.elapsed() < SCAN_GAP => v,
        _ => {
            let v = password_in_sight(s, visible);
            s.autofill.scan = Some((epoch, Instant::now(), v));
            v
        }
    };
    let Some(a) = &s.autofill.attempt else {
        return out;
    };
    if a.at.elapsed() > ATTEMPT_LIFE {
        s.autofill.attempt = None;
        return out;
    }
    let gone = a
        .fields
        .iter()
        .all(|f| !s.doc.is_connected(*f) || visible(&s.doc, *f).is_none());
    if leaving || gone {
        out.submitted = take(s);
        if gone {
            out.login_form = password_in_sight(s, visible);
        }
    }
    out
}

fn take(s: &mut State) -> Option<(String, Hidden, bool)> {
    let a = s.autofill.attempt.take()?;
    (a.at.elapsed() <= ATTEMPT_LIFE).then_some((a.username, a.password, a.new))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_becomes_plain_words() {
        assert_eq!(words("billingZipCode"), "billing zip code");
        assert_eq!(words("Endereço_de-Entrega*"), "endereco de entrega ");
        assert_eq!(words("addressLine2"), "address line2");
        assert!(has("estado civil", &["estado"]));
        assert!(!has("estadual", &["estado"]));
        assert!(has("meu nome", &["nome"]));
    }

    #[test]
    fn autocomplete_values() {
        use FieldKind::*;
        for (v, want) in [
            ("email", Some(Some(Email))),
            (
                "section-a shipping street-address",
                Some(Some(StreetAddress)),
            ),
            ("username webauthn", Some(Some(Username))),
            ("cc-number", Some(None)),
            ("one-time-code", Some(None)),
            ("off", None),
            ("", None),
            ("x-street-number", None),
            ("qualquer", None),
        ] {
            assert_eq!(by_attribute(v), want, "{v}");
        }
    }

    #[test]
    fn names_in_portuguese_and_english() {
        use FieldKind::*;
        for (t, want) in [
            ("cep", Some(PostalCode)),
            ("zip postal code", Some(PostalCode)),
            ("nome completo", Some(Name)),
            ("nome de usuario", Some(Username)),
            ("nome da empresa", Some(Organization)),
            ("nome do titular do cartao", None),
            ("nome do produto", None),
            ("primeiro nome", Some(GivenName)),
            ("sobrenome", Some(FamilyName)),
            ("bairro", Some(District)),
            ("complemento", Some(Line2)),
            ("rua logradouro", Some(Line1)),
            ("endereco de e mail", Some(Email)),
            ("celular", Some(Tel)),
            ("uf", Some(State)),
            ("estado civil", None),
            ("pesquisar cidade", None),
            ("mensagem", None),
        ] {
            assert_eq!(by_text(t, "text"), want, "{t}");
        }
    }
}
