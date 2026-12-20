//! CDMs (Content Decryption Modules) do Rush para a Encrypted Media
//! Extensions.
//!
//! - [`Cdm`]: uma instância de `MediaKeys` (sessões, licenças, chaves) e a
//!   forma como a mídia chega ao decodificador ([`MediaPath`]): ou o CDM
//!   devolve as amostras decifradas ([`MediaPath::Decrypt`], o Clear Key),
//!   ou exige o caminho protegido ([`MediaPath::Protected`], o PlayReady
//!   pelo Media Foundation): o pipeline inteiro vai para o sistema e o Rush
//!   só repassa licenças e segmentos.
//! - [`KeySystem`]: um key system disponível (`org.w3.clearkey`), com o que
//!   ele aceita (`isTypeSupported`, tipos de sessão e de dados de
//!   inicialização) e a fábrica de [`Cdm`].
//! - [`Registry`]: os key systems que funcionam nesta máquina. Só eles
//!   respondem a `requestMediaKeySystemAccess` (o resto é
//!   `NotSupportedError`); [`access`] tem o algoritmo de escolha de
//!   configuração da especificação.
//! - [`host::CdmHost`]: atende os pedidos da página (IPC) no processo do
//!   navegador e guarda as instâncias que os players usam para decifrar.
//! - [`clearkey`]: o Clear Key completo da especificação (W3C EME § 9.1).
//! - [`aes`]: o adaptador da CNG do Windows (BCrypt). Nada de cripto própria.

pub mod access;
pub mod aes;
pub mod clearkey;
pub mod decrypt;
pub mod host;
pub mod initdata;
pub mod pack;
pub mod text;

use std::any::Any;
use std::fmt;
use std::sync::Arc;

pub use access::{Capability, Configuration, Requirement};
pub use rush_ipc::eme::{
    CdmError, CdmValue, CloseReason, ErrorKind, KeyStatus, MessageType, SessionType,
};
pub use rush_media::cenc::SampleEncryption;

/// Tipo dos dados de inicialização (registro de tipos da EME).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InitDataType {
    /// Caixas `pssh` (ISO BMFF).
    Cenc,
    /// JSON `{"kids":[...]}` com KIDs em base64url.
    Keyids,
    /// Um KID cru (WebM).
    Webm,
}

impl InitDataType {
    pub fn parse(s: &str) -> Option<InitDataType> {
        match s {
            "cenc" => Some(InitDataType::Cenc),
            "keyids" => Some(InitDataType::Keyids),
            "webm" => Some(InitDataType::Webm),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            InitDataType::Cenc => "cenc",
            InitDataType::Keyids => "keyids",
            InitDataType::Webm => "webm",
        }
    }
}

/// Como as amostras de um elemento com este CDM chegam ao decodificador.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaPath {
    /// O CDM decifra cada amostra ([`Cdm::decrypt`]) e o decodificador do
    /// Rush segue como para conteúdo aberto.
    Decrypt,
    /// Caminho protegido: o CDM não devolve amostras em claro. O player
    /// entrega o fluxo cifrado ao pipeline do sistema (Media Engine do
    /// Media Foundation), que decifra, decodifica e compõe sozinho; o Rush
    /// só repassa licenças e segmentos. O tipo concreto do CDM chega por
    /// [`Cdm::as_any_mut`].
    Protected,
}

/// Evento de sessão produzido pelo CDM (vira `message`,
/// `keystatuseschange` ou o fim da promessa `closed`).
#[derive(Clone, Debug, PartialEq)]
pub enum CdmEvent {
    Message {
        session: u32,
        message_type: MessageType,
        data: Vec<u8>,
    },
    /// Os estados das chaves (ou a validade) mudaram: quem recebe lê
    /// [`Cdm::key_statuses`] e [`Cdm::expiration`].
    KeyStatusesChanged {
        session: u32,
    },
    Closed {
        session: u32,
        reason: CloseReason,
    },
    /// Fim de uma operação que respondeu [`Answer::Later`]: resolve
    /// (`Ok`) ou rejeita (`Err`) a promessa `req` da página. O valor segue o
    /// da operação: `Text(sessionId)` no `generateRequest`, `Bool` no
    /// `load` e no `setServerCertificate`, `None` no resto.
    Settled {
        req: u32,
        result: Result<CdmValue, CdmError>,
    },
}

/// Resultado de uma operação com promessa.
#[derive(Clone, Debug, PartialEq)]
pub enum Answer<T> {
    /// Resolvida já (Clear Key).
    Now(T),
    /// Em andamento: o CDM avisa depois com [`CdmEvent::Settled`] do mesmo
    /// `req` (CDMs do sistema, como o PlayReady pela Media Foundation, que
    /// respondem por eventos com ids de promessa).
    Later,
}

impl<T> Answer<T> {
    /// O valor, se já resolvida.
    pub fn now(self) -> Option<T> {
        match self {
            Answer::Now(v) => Some(v),
            Answer::Later => None,
        }
    }
}

/// O que uma operação com promessa devolve: erro já (rejeita), valor já, ou
/// [`Answer::Later`].
pub type Reply<T> = Result<Answer<T>, CdmError>;

/// Aviso de que um CDM tem eventos pendentes (chamado de qualquer thread,
/// sem travas do CDM): o host então chama [`host::CdmHost::poll`].
pub type Notify = Arc<dyn Fn() + Send + Sync>;

/// Por que uma amostra não foi decifrada.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecryptError {
    /// Nenhuma sessão tem a chave (o player espera: `waitingforkey`).
    NoKey,
    /// Esquema que este CDM não decifra (`cens`, `cbc1`).
    Unsupported,
    /// Subamostras ou IV incoerentes com a amostra.
    Malformed,
    /// A CNG recusou a operação.
    Crypto,
    /// O CDM é de caminho protegido: não devolve amostras em claro.
    ProtectedPath,
}

impl fmt::Display for DecryptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            DecryptError::NoKey => "chave ausente",
            DecryptError::Unsupported => "esquema de cifra não suportado",
            DecryptError::Malformed => "informações de cifra inválidas",
            DecryptError::Crypto => "falha na decifragem (CNG)",
            DecryptError::ProtectedPath => "CDM de caminho protegido",
        })
    }
}

/// Uma instância de CDM: o que fica atrás de um `MediaKeys`.
///
/// As sessões são numeradas por quem chama (a página escolhe o número da
/// `MediaKeySession`); o `sessionId` da EME é o texto que
/// [`Cdm::generate_request`] (ou [`Cdm::load`]) devolve.
///
/// As operações com promessa recebem o número `req` da promessa da página e
/// resolvem na hora ([`Answer::Now`], o Clear Key) ou depois
/// ([`Answer::Later`] seguido de [`CdmEvent::Settled`] com o mesmo `req`,
/// como faz o CDM PlayReady do `rush-mfplayer`, que responde por eventos
/// com ids de promessa). Mensagens e mudanças de estado saem por
/// [`Cdm::take_events`], que o host consulta depois de cada operação e em
/// [`host::CdmHost::poll`] quando o CDM avisa por [`Cdm::set_notify`].
pub trait Cdm: Send {
    /// Nome do key system (`org.w3.clearkey`).
    fn key_system(&self) -> &str;

    /// Decifra amostras ou exige o caminho protegido.
    fn path(&self) -> MediaPath;

    /// `MediaKeys.setServerCertificate`: `false` se o key system não usa
    /// certificado de servidor.
    fn set_server_certificate(&mut self, cert: &[u8], req: u32) -> Reply<bool>;

    /// `MediaKeys.getStatusForPolicy({minHdcpVersion})`.
    fn get_status_for_policy(&self, min_hdcp_version: Option<&str>) -> Result<KeyStatus, CdmError>;

    /// `MediaKeys.createSession(type)`: a sessão ainda sem `sessionId`.
    fn create_session(&mut self, session: u32, session_type: SessionType) -> Result<(), CdmError>;

    /// `generateRequest`: devolve o `sessionId`; a mensagem de licença sai
    /// como [`CdmEvent::Message`].
    fn generate_request(
        &mut self,
        session: u32,
        init_data_type: InitDataType,
        init_data: &[u8],
        req: u32,
    ) -> Reply<String>;

    /// `load(sessionId)` de uma sessão persistente: `false` se não existe.
    fn load(&mut self, session: u32, session_id: &str, req: u32) -> Reply<bool>;

    /// `update(response)`: licença, renovação ou confirmação de liberação.
    fn update(&mut self, session: u32, response: &[u8], req: u32) -> Reply<()>;

    /// `close()`: solta as chaves; sai [`CdmEvent::Closed`].
    fn close(&mut self, session: u32, req: u32) -> Reply<()>;

    /// `remove()`: apaga a licença (chaves `released`).
    fn remove(&mut self, session: u32, req: u32) -> Reply<()>;

    /// Estados atuais das chaves da sessão (`MediaKeyStatusMap`).
    fn key_statuses(&self, session: u32) -> Vec<(Vec<u8>, KeyStatus)>;

    /// `MediaKeySession.expiration` (ms desde a época; `NaN` = sem prazo).
    fn expiration(&self, _session: u32) -> f64 {
        f64::NAN
    }

    /// Eventos pendentes, na ordem em que aconteceram.
    fn take_events(&mut self) -> Vec<CdmEvent>;

    /// Quem avisar quando houver eventos fora de uma operação (CDMs com
    /// threads próprias). O Clear Key não precisa.
    fn set_notify(&mut self, _notify: Notify) {}

    /// Alguma sessão tem a chave `kid` utilizável.
    fn has_key(&self, kid: &[u8; 16]) -> bool;

    /// Decifra uma amostra no lugar ([`MediaPath::Decrypt`]).
    fn decrypt(&self, enc: &SampleEncryption, data: &mut [u8]) -> Result<(), DecryptError>;

    /// O tipo concreto (o caminho protegido pega daqui a sua instância do
    /// sistema para entregar ao pipeline).
    fn as_any_mut(&mut self) -> &mut dyn Any;
}

/// Um key system que funciona nesta máquina.
pub trait KeySystem: Send + Sync {
    fn name(&self) -> &str;

    fn path(&self) -> MediaPath;

    /// Tipos de dados de inicialização que o CDM entende.
    fn init_data_types(&self) -> &[InitDataType];

    /// Tipos de sessão que o CDM cria.
    fn session_types(&self) -> &[SessionType];

    /// Se o CDM usa identificador distintivo: `Required` (sempre),
    /// `Optional` (pode não usar) ou `NotAllowed` (nunca usa).
    fn distinctive_identifier(&self) -> Requirement;

    /// Se o CDM guarda estado: como acima.
    fn persistent_state(&self) -> Requirement;

    /// Um `contentType` (com `codecs`) de áudio ou vídeo, com a robustez e
    /// o `encryptionScheme` pedidos (`None` = qualquer um).
    fn is_type_supported(
        &self,
        content_type: &str,
        video: bool,
        robustness: &str,
        encryption_scheme: Option<&str>,
    ) -> bool;

    /// A configuração aceita a partir de uma candidata
    /// (`requestMediaKeySystemAccess`), ou `None`. O padrão é o algoritmo da
    /// EME sobre os métodos acima; um key system do sistema pode trocar
    /// pelo seu (o PlayReady pergunta ao Media Foundation).
    fn supported_configuration(&self, candidate: &Configuration) -> Option<Configuration> {
        access::supported_configuration(self, candidate)
    }

    /// `createMediaKeys` com a configuração escolhida.
    fn create(&self, config: &Configuration) -> Result<Box<dyn Cdm>, CdmError>;
}

/// Os key systems disponíveis.
#[derive(Clone, Default)]
pub struct Registry {
    systems: Vec<Arc<dyn KeySystem>>,
}

impl Registry {
    /// Sem nenhum key system.
    pub fn empty() -> Registry {
        Registry::default()
    }

    /// O que esta máquina oferece sem nada externo: o Clear Key, se a CNG
    /// funcionar. Outros (o PlayReady) entram por [`Registry::register`].
    pub fn with_platform() -> Registry {
        let mut r = Registry::empty();
        if aes::available() {
            r.register(Arc::new(clearkey::ClearKeySystem));
        }
        r
    }

    /// Registra (ou troca, pelo nome) um key system.
    pub fn register(&mut self, ks: Arc<dyn KeySystem>) {
        self.systems.retain(|s| s.name() != ks.name());
        self.systems.push(ks);
    }

    pub fn get(&self, name: &str) -> Option<&Arc<dyn KeySystem>> {
        self.systems.iter().find(|s| s.name() == name)
    }

    pub fn names(&self) -> Vec<&str> {
        self.systems.iter().map(|s| s.name()).collect()
    }
}

/// A cifragem de uma amostra no formato do IPC (renderer → navegador).
pub fn encryption_to_msg(e: &SampleEncryption) -> rush_ipc::eme::MseEncryptionMsg {
    let mut scheme = [0u8; 4];
    scheme.copy_from_slice(e.scheme.fourcc().as_bytes());
    rush_ipc::eme::MseEncryptionMsg {
        scheme,
        kid: e.kid,
        iv: e.iv.clone(),
        subsamples: e
            .subsamples
            .iter()
            .map(|s| (s.clear, s.protected))
            .collect(),
        crypt: e.pattern.crypt,
        skip: e.pattern.skip,
    }
}

/// A volta de [`encryption_to_msg`] (`None` com esquema desconhecido).
pub fn encryption_from_msg(m: &rush_ipc::eme::MseEncryptionMsg) -> Option<SampleEncryption> {
    use rush_media::cenc::{Pattern, Scheme, Subsample};
    Some(SampleEncryption {
        scheme: Scheme::from_fourcc(&m.scheme)?,
        kid: m.kid,
        iv: m.iv.clone(),
        subsamples: m
            .subsamples
            .iter()
            .map(|&(clear, protected)| Subsample { clear, protected })
            .collect(),
        pattern: Pattern {
            crypt: m.crypt,
            skip: m.skip,
        },
    })
}
