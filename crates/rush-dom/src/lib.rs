//! DOM em arena.
//!
//! Todos os nós vivem num único `Vec<Node>` e se referenciam por `NodeId(u32)`.
//! Isso evita uma alocação por nó, contagem de referência e ciclos, mantém a
//! árvore contígua na memória (bom para cache) e torna o documento `Send`.
//!
//! ## Mutação
//!
//! O DOM é mutável (scripts): inserir antes, destacar, trocar, atributos e
//! texto. Cada mutação avança a [`Document::epoch`], que o motor compara para
//! saber se precisa recalcular estilo e layout, e entra num diário curto
//! ([`Document::changes_since`]) que diz *onde* foi: quem guarda estilos
//! recalcula só os nós tocados.
//!
//! Nós removidos continuam na arena (destacados), porque o JS pode guardar
//! referências e reinseri-los. Quem embute o documento chama
//! [`Document::free_subtree`] quando sabe que nada mais aponta para uma
//! subárvore destacada; os índices voltam para uma lista livre e são
//! reaproveitados por [`Document::create`]. Não há geração no `NodeId`
//! (mudaria todos os crates que o usam como índice): a garantia de que um
//! índice liberado não está mais em uso é de quem libera (o `rush-webapi` só
//! libera subárvores sem nenhum objeto JS vivo).

mod names;
pub use names::{svg_attr_case, svg_tag_case};

pub mod fx;

pub use fx::{NodeMap, NodeSet};

use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub u32);

impl NodeId {
    pub const ROOT: NodeId = NodeId(0);

    #[inline]
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attr {
    pub name: Box<str>,
    pub value: Box<str>,
}

/// Espaço de nomes de um elemento.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum Ns {
    #[default]
    Html,
    Svg,
    MathMl,
    /// Elemento de XML sem espaço de nomes.
    None,
    /// Qualquer outro (documentos XML).
    Other(Arc<str>),
}

impl Ns {
    pub const HTML_URI: &'static str = "http://www.w3.org/1999/xhtml";
    pub const SVG_URI: &'static str = "http://www.w3.org/2000/svg";
    pub const MATHML_URI: &'static str = "http://www.w3.org/1998/Math/MathML";

    /// URI do espaço de nomes (`None` = `null` no DOM).
    pub fn uri(&self) -> Option<&str> {
        match self {
            Ns::Html => Some(Self::HTML_URI),
            Ns::Svg => Some(Self::SVG_URI),
            Ns::MathMl => Some(Self::MATHML_URI),
            Ns::None => None,
            Ns::Other(u) => Some(u),
        }
    }

    pub fn from_uri(uri: Option<&str>) -> Ns {
        match uri {
            None | Some("") => Ns::None,
            Some(Self::HTML_URI) => Ns::Html,
            Some(Self::SVG_URI) => Ns::Svg,
            Some(Self::MATHML_URI) => Ns::MathMl,
            Some(o) => Ns::Other(o.into()),
        }
    }
}

/// Imagem escolhida entre as candidatas de um `srcset` ou `<picture>`.
#[derive(Clone, Debug, PartialEq)]
pub struct ImgSource {
    pub url: Box<str>,
    /// Px da imagem por px CSS do tamanho natural.
    pub density: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ElementData {
    /// Nome da tag. Em minúsculas para HTML e SVG (a grafia com maiúsculas do
    /// SVG, `linearGradient`, é refeita na saída por [`svg_tag_case`]); em
    /// XML, o nome qualificado como veio (`soap:Envelope`).
    pub tag: Box<str>,
    pub attrs: Vec<Attr>,
    pub ns: Ns,
    /// Num `<img>` com candidatas, a que vale ([`Document::set_source`]);
    /// sem ela, o `src`.
    pub source: Option<Box<ImgSource>>,
    /// O que a pessoa digitou (ou o JS pôs em `value`) num campo: daí em
    /// diante ele não segue mais o atributo ([`Document::set_value`]).
    pub typed: Option<Box<str>>,
}

impl ElementData {
    pub fn new(tag: &str) -> Self {
        Self {
            tag: tag.into(),
            attrs: Vec::new(),
            ns: Ns::Html,
            source: None,
            typed: None,
        }
    }

    pub fn new_ns(tag: &str, ns: Ns) -> Self {
        Self {
            tag: tag.into(),
            attrs: Vec::new(),
            ns,
            source: None,
            typed: None,
        }
    }

    /// Nome qualificado como o DOM o mostra (com a grafia do SVG).
    pub fn qualified_name(&self) -> &str {
        if self.ns == Ns::Svg {
            svg_tag_case(&self.tag)
        } else {
            &self.tag
        }
    }

    /// Parte local do nome (sem o prefixo, em XML).
    pub fn local_name(&self) -> &str {
        let q = self.qualified_name();
        if self.ns == Ns::Html {
            q
        } else {
            q.rsplit(':').next().unwrap_or(q)
        }
    }

    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|a| &*a.name == name)
            .map(|a| &*a.value)
    }

    /// O valor de um campo: o digitado ou o do atributo. Num `<textarea>`
    /// sem nada digitado (`None`), vale o texto dele.
    pub fn value(&self) -> Option<&str> {
        match &self.typed {
            Some(v) => Some(v),
            None if &*self.tag == "textarea" => None,
            None => self.attr("value"),
        }
    }

    pub fn id(&self) -> Option<&str> {
        self.attr("id")
    }

    pub fn classes(&self) -> impl Iterator<Item = &str> {
        self.attr("class").unwrap_or("").split_ascii_whitespace()
    }

    /// Mesmo resultado que procurar `class` em [`ElementData::classes`], num
    /// laço direto sobre os bytes que compara o tamanho antes do texto: com
    /// as listas longas do Tailwind (dezenas de classes) e milhares de
    /// seletores, o iterador de `split` pesava no recálculo de estilo.
    pub fn has_class(&self, class: &str) -> bool {
        let Some(list) = self.attr("class") else {
            return false;
        };
        let (b, want) = (list.as_bytes(), class.as_bytes());
        if want.is_empty() {
            return false;
        }
        let mut i = 0;
        while i < b.len() {
            while i < b.len() && b[i].is_ascii_whitespace() {
                i += 1;
            }
            let s = i;
            while i < b.len() && !b[i].is_ascii_whitespace() {
                i += 1;
            }
            if i - s == want.len() && b[s] == want[0] && &b[s..i] == want {
                return true;
            }
        }
        false
    }
}

/// Conteúdo de [`NodeData::Doctype`]: o nome e, se houver, os identificadores
/// público e de sistema, separados por `\n`.
pub fn doctype_data(name: &str, public: &str, system: &str) -> Box<str> {
    if public.is_empty() && system.is_empty() {
        name.into()
    } else {
        format!("{name}\n{public}\n{system}").into()
    }
}

/// `(nome, público, sistema)` de um [`NodeData::Doctype`].
pub fn doctype_parts(data: &str) -> (&str, &str, &str) {
    let mut it = data.splitn(3, '\n');
    (
        it.next().unwrap_or(""),
        it.next().unwrap_or(""),
        it.next().unwrap_or(""),
    )
}

#[derive(Clone, Debug, PartialEq)]
pub enum NodeData {
    Document,
    Doctype(Box<str>),
    Element(ElementData),
    Text(String),
    Comment(Box<str>),
}

/// Vizinhos de um nó na árvore.
#[derive(Clone, Copy, Debug, Default)]
pub struct Links {
    pub parent: Option<NodeId>,
    pub first_child: Option<NodeId>,
    pub last_child: Option<NodeId>,
    pub prev_sibling: Option<NodeId>,
    pub next_sibling: Option<NodeId>,
}

/// Posição que se anota por uma referência comum. Atômica só para que várias
/// threads possam ler o documento ao mesmo tempo.
#[derive(Debug, Default)]
struct Mark(std::sync::atomic::AtomicU64);

impl Mark {
    fn get(&self) -> u64 {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn set(&self, v: u64) {
        self.0.store(v, std::sync::atomic::Ordering::Relaxed);
    }
}

impl Clone for Mark {
    fn clone(&self) -> Mark {
        Mark(self.get().into())
    }
}

#[derive(Clone, Debug)]
pub struct Document {
    links: Vec<Links>,
    data: Contents,
    /// Documento sem `<!DOCTYPE html>`: páginas antigas esperam o "modo de
    /// compatibilidade" (quirks), que muda alguns padrões de CSS.
    pub quirks: bool,
    /// Há um motor de JavaScript ligado a este documento (ver
    /// `hide_entry_animation` em `rush-style`).
    pub scripted: bool,
    /// Índices liberados, reaproveitados por `create`.
    free: Vec<NodeId>,
    /// Contador de mutações (ver [`Document::epoch`]).
    epoch: u64,
    /// Só mudanças na árvore (ver [`Document::tree_epoch`]).
    tree_epoch: u64,
    /// Shadow roots anexados por host (`Element -> DocumentFragment`).
    shadows: NodeMap<NodeId>,
    /// O inverso de `shadows`: host de cada shadow root.
    hosts: NodeMap<NodeId>,
    /// Modo de cada shadow root (por host); ausente = aberto, sem opções.
    shadow_init: NodeMap<ShadowInit>,
    /// Texto das folhas adotadas (`adoptedStyleSheets`) de cada shadow root.
    adopted: NodeMap<Arc<str>>,
    /// Texto que cada `<link>`/`<style>` de shadow root traz de fora.
    linked: NodeMap<LinkedCss>,
    /// Conteúdo de cada `<template>` (um fragmento fora da árvore).
    templates: NodeMap<NodeId>,
    /// O inverso de `templates`.
    template_owners: NodeMap<NodeId>,
    /// Nós de XML que o layout vê como texto ou comentário (ver [`Special`]).
    specials: NodeMap<Special>,
    /// Caixas marcadas e opções escolhidas depois de carregar, quando já não
    /// seguem o atributo (ver [`Document::is_on`]).
    picked: NodeMap<bool>,
    /// Estados dos campos que não estão nos atributos.
    controls: NodeMap<Control>,
    /// Componentes registrados (`customElements.define`).
    defined: std::collections::HashSet<Box<str>>,
    /// Os outros documentos que moram aqui (`DOMParser`); um fragmento ou
    /// uma shadow root também é [`NodeData::Document`], mas não entra.
    others: NodeSet,
    /// Elemento do `#fragmento` do endereço (`:target`).
    target: Option<NodeId>,
    /// Diário das últimas mudanças (ver [`Document::changes_since`]).
    journal: Vec<Change>,
    /// Desenhos de outros arquivos (ver [`Document::resource`]).
    resources: HashMap<Box<str>, Arc<Document>>,
    /// Entradas do diário já descartadas (posição da primeira guardada).
    journal_base: u64,
    /// Até onde alguém já leu ([`Document::journal_pos`]): só o que veio
    /// depois pode ser juntado com a última entrada.
    journal_read: Mark,
    /// Onde está a última entrada `Children` (`false`) ou `Subtree` (`true`)
    /// de cada nó.
    journal_noted: fx::FxMap<(NodeId, bool), u64>,
    /// Identidade do documento (as posições do diário só valem nele).
    serial: u64,
}

/// Atributo que diz o estado inicial de uma caixa ou opção.
fn on_attr(tag: &str) -> &'static str {
    if tag == "option" {
        "selected"
    } else {
        "checked"
    }
}

/// Estados de um campo que nem os atributos nem [`Document::is_on`] dizem.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Control(u8);

impl Control {
    /// `setCustomValidity()` com um texto.
    pub const CUSTOM_ERROR: u8 = 1;
    /// O valor veio da pessoa, e não da página.
    pub const TYPED: u8 = 1 << 1;
    /// A pessoa terminou de mexer nele, ou tentou enviar o formulário.
    pub const TOUCHED: u8 = 1 << 2;
    /// `indeterminate = true`.
    pub const INDETERMINATE: u8 = 1 << 3;
    /// Componente que participa de formulários (`formAssociated`).
    pub const FIELD: u8 = 1 << 4;

    pub fn has(self, flag: u8) -> bool {
        self.0 & flag != 0
    }
}

/// O que um `<link>` ou `<style>` de shadow root traz além do texto dele.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedCss {
    pub css: Arc<str>,
    /// Vale no lugar do texto do elemento (um `<link>`, ou um `<style>` que
    /// o CSSOM mudou); senão, antes dele (o que o `<style>` importa).
    pub whole: bool,
}

/// Opções de um shadow root (`attachShadow` ou `<template shadowrootmode>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct ShadowInit {
    pub closed: bool,
    pub delegates_focus: bool,
    pub serializable: bool,
    pub clonable: bool,
    /// Criado pelo parser (`shadowrootmode`): o primeiro `attachShadow` o
    /// reaproveita vazio em vez de falhar.
    pub declarative: bool,
}

/// Tipos de nó que só existem em XML. Ficam guardados como o nó parecido do
/// HTML, para que estilo e layout não precisem conhecê-los.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Special {
    /// Um [`NodeData::Text`] que é seção CDATA.
    CData,
    /// Um [`NodeData::Comment`] que é instrução de processamento, com o texto
    /// `alvo dados`.
    Pi,
}

/// Uma mudança do diário do documento.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// Atributo de um elemento; `style` = só o atributo `style` (não muda
    /// quais seletores casam). `detail` diz qual atributo e, em `class` e
    /// `id`, os valores que entraram ou saíram (`None`: não se sabe, ex.
    /// [`Document::element_mut`]).
    Attr {
        node: NodeId,
        style: bool,
        detail: Option<Box<AttrChange>>,
    },
    /// A subárvore de `node` é nova ou mudou por inteiro (elemento inserido,
    /// shadow root anexado): estilo e layout dela do zero.
    Subtree(NodeId),
    /// A lista de filhos ou o texto de `node` mudou (filho inserido ou
    /// removido, texto trocado). Os filhos inseridos vêm também como
    /// [`Change::Subtree`]; os que ficaram só mudam de posição entre os
    /// irmãos (`:first-child`, `+`, `~`).
    Children(NodeId),
    /// Mudança sem nó conhecido ([`Document::touch`]): tudo pode ter mudado.
    Full,
}

/// O primeiro de um conjunto que se acha subindo de cada nó pela árvore como
/// a tela a vê ([`Document::flat_parent`]). Guarda o que já subiu: perguntar
/// pela página inteira custa uma passada, e não uma subida por nó.
#[derive(Default)]
pub struct Near {
    /// Por nó: 0 não se sabe, 1 ninguém, `n + 2` o nó `n`.
    memo: std::cell::RefCell<Vec<u32>>,
}

impl Near {
    /// `n` ou o ancestral mais próximo dele que está no conjunto, que é
    /// sempre o mesmo entre as chamadas.
    pub fn find(
        &self,
        doc: &Document,
        n: NodeId,
        inside: impl Fn(NodeId) -> bool,
    ) -> Option<NodeId> {
        if n.index() >= doc.len() {
            return None;
        }
        let memo = &mut *self.memo.borrow_mut();
        if memo.is_empty() {
            memo.resize(doc.len(), 0);
        }
        let mut cur = Some(n);
        let found = loop {
            let Some(c) = cur else { break 1 };
            if memo[c.index()] != 0 {
                break memo[c.index()];
            }
            if inside(c) {
                break c.0 + 2;
            }
            cur = doc.flat_parent(c);
        };
        let end = cur;
        let mut cur = Some(n);
        while let Some(c) = cur.filter(|_| cur != end) {
            memo[c.index()] = found;
            cur = doc.flat_parent(c);
        }
        if let Some(c) = end {
            memo[c.index()] = found;
        }
        (found > 1).then(|| NodeId(found - 2))
    }
}

/// Qual atributo mudou (para invalidar só quem depende dele).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttrChange {
    /// Nome do atributo (minúsculas em HTML).
    pub name: Box<str>,
    /// `class`: as classes que entraram ou saíram; `id`: o valor antigo e o
    /// novo. Vazio nos outros atributos.
    pub tokens: Vec<Box<str>>,
}

impl AttrChange {
    /// Detalhe da troca de `name` de `old` para `new`.
    pub fn new(name: &str, old: Option<&str>, new: Option<&str>) -> AttrChange {
        let mut tokens: Vec<Box<str>> = Vec::new();
        if name.eq_ignore_ascii_case("class") {
            let a: Vec<&str> = old.unwrap_or("").split_ascii_whitespace().collect();
            let b: Vec<&str> = new.unwrap_or("").split_ascii_whitespace().collect();
            for t in a.iter().filter(|t| !b.contains(t)) {
                tokens.push((*t).into());
            }
            for t in b.iter().filter(|t| !a.contains(t)) {
                tokens.push((*t).into());
            }
            tokens.sort_unstable();
            tokens.dedup();
        } else if name.eq_ignore_ascii_case("id") {
            tokens.extend(old.filter(|v| !v.is_empty()).map(Into::into));
            tokens.extend(new.filter(|v| !v.is_empty()).map(Into::into));
        }
        AttrChange {
            name: name.into(),
            tokens,
        }
    }
}

/// Entradas guardadas no diário; as mais velhas são descartadas em blocos.
const JOURNAL_MAX: usize = 16384;

/// O conteúdo dos nós, fora dos vizinhos para que a cópia do documento que
/// cada layout faz (os `::before` e os shadow roots entram nela como nós) seja
/// barata: ela divide o miolo com o original e guarda à parte só o que cria.
#[derive(Clone, Debug, Default)]
struct Contents {
    base: Arc<Vec<NodeData>>,
    /// Nós criados enquanto o miolo era dividido (índices depois dele).
    more: Vec<NodeData>,
}

impl Contents {
    #[inline]
    fn get(&self, id: NodeId) -> &NodeData {
        let i = id.index();
        match self.base.get(i) {
            Some(d) => d,
            None => &self.more[i - self.base.len()],
        }
    }

    /// Mudar um nó dividido separa as cópias.
    fn get_mut(&mut self, id: NodeId) -> &mut NodeData {
        let i = id.index();
        let n = self.base.len();
        if i >= n {
            return &mut self.more[i - n];
        }
        &mut Arc::make_mut(&mut self.base)[i]
    }

    fn push(&mut self, d: NodeData) {
        match Arc::get_mut(&mut self.base).filter(|_| self.more.is_empty()) {
            Some(b) => b.push(d),
            None => self.more.push(d),
        }
    }

    fn iter(&self) -> impl Iterator<Item = &NodeData> {
        self.base.iter().chain(&self.more)
    }
}

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

impl Document {
    pub fn new() -> Self {
        Self {
            links: vec![Links::default()],
            data: Contents {
                base: Arc::new(vec![NodeData::Document]),
                more: Vec::new(),
            },
            quirks: false,
            scripted: false,
            free: Vec::new(),
            epoch: 0,
            tree_epoch: 0,
            shadows: Default::default(),
            hosts: Default::default(),
            shadow_init: Default::default(),
            adopted: Default::default(),
            linked: Default::default(),
            templates: Default::default(),
            template_owners: Default::default(),
            specials: Default::default(),
            picked: Default::default(),
            controls: Default::default(),
            defined: Default::default(),
            others: Default::default(),
            target: None,
            journal: Vec::new(),
            resources: Default::default(),
            journal_base: 0,
            journal_read: Mark::default(),
            journal_noted: Default::default(),
            serial: {
                static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            },
        }
    }

    /// Cópia para o layout mexer: divide o conteúdo dos nós com o original
    /// ([`Contents`]) e não leva o diário. Os nós que ela criar têm índices a
    /// partir de [`Document::len`], nunca os de um nó liberado.
    pub fn sketch(&self) -> Document {
        Document {
            links: self.links.clone(),
            data: self.data.clone(),
            quirks: self.quirks,
            scripted: self.scripted,
            free: Vec::new(),
            epoch: self.epoch,
            tree_epoch: self.tree_epoch,
            shadows: self.shadows.clone(),
            hosts: self.hosts.clone(),
            shadow_init: self.shadow_init.clone(),
            adopted: self.adopted.clone(),
            linked: self.linked.clone(),
            templates: self.templates.clone(),
            template_owners: self.template_owners.clone(),
            specials: self.specials.clone(),
            picked: self.picked.clone(),
            controls: self.controls.clone(),
            defined: self.defined.clone(),
            others: self.others.clone(),
            target: self.target,
            journal: Vec::new(),
            resources: self.resources.clone(),
            journal_base: self.journal_base + self.journal.len() as u64,
            journal_read: self.journal_read.clone(),
            journal_noted: Default::default(),
            serial: self.serial,
        }
    }

    /// Tamanho da arena (inclui nós destacados e livres): limite dos índices.
    pub fn len(&self) -> usize {
        self.links.len()
    }

    pub fn is_empty(&self) -> bool {
        self.links.len() <= 1
    }

    /// Nós na lista livre (slots à espera de reúso).
    pub fn free_ids(&self) -> &[NodeId] {
        &self.free
    }

    /// Nós em uso (arena menos os livres).
    pub fn live_nodes(&self) -> usize {
        self.links.len() - self.free.len()
    }

    /// Contador de mutações: muda a cada alteração da árvore, de atributos
    /// ou de texto. Quem guarda estilo/layout compara para saber se ficou
    /// velho.
    #[inline]
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Como [`Document::epoch`], mas só muda quando um nó entra ou sai de uma
    /// árvore (coleções vivas do DOM não dependem de texto nem atributos).
    #[inline]
    pub fn tree_epoch(&self) -> u64 {
        self.tree_epoch
    }

    /// Marca o documento como alterado (ex.: folha de estilo trocada).
    #[inline]
    pub fn touch(&mut self) {
        self.epoch += 1;
        self.log(Change::Full);
    }

    /// Troca o valor de um campo sem tocar no atributo. `None` volta a
    /// seguir o atributo (`form.reset()`).
    pub fn set_value(&mut self, id: NodeId, value: Option<&str>) {
        let NodeData::Element(e) = self.data.get_mut(id) else {
            return;
        };
        if e.typed.as_deref() != value {
            e.typed = value.map(Into::into);
            self.touch_node(id);
        }
    }

    /// O que um campo mostra mudou sem o documento mudar (cursor, seleção, a
    /// parte ativa de uma data): refaz só ele, como na troca do `value`.
    pub fn touch_node(&mut self, id: NodeId) {
        self.epoch += 1;
        self.log(Change::Attr {
            node: id,
            style: false,
            detail: Some(Box::new(AttrChange {
                name: "value".into(),
                tokens: Vec::new(),
            })),
        });
    }

    /// Caixa (`<input>`) marcada ou `<option>` escolhida: o que a pessoa ou o
    /// JS puseram por último ou, sem isso, o atributo `checked`/`selected`.
    pub fn is_on(&self, id: NodeId) -> bool {
        match self.picked.get(&id) {
            Some(on) => *on,
            None => self
                .element(id)
                .is_some_and(|e| e.attr(on_attr(&e.tag)).is_some()),
        }
    }

    /// Muda o estado de [`Document::is_on`] sem tocar no atributo. `None`
    /// volta a seguir o atributo (`form.reset()`).
    pub fn set_on(&mut self, id: NodeId, on: Option<bool>) {
        let Some(name) = self.tag(id).map(on_attr) else {
            return;
        };
        let before = self.is_on(id);
        match on {
            Some(v) => self.picked.insert(id, v),
            None => self.picked.remove(&id),
        };
        if self.is_on(id) != before {
            self.log_state(id, name);
        }
    }

    /// Anota no diário um estado que os seletores veem e que não é atributo.
    fn log_state(&mut self, node: NodeId, name: &str) {
        self.epoch += 1;
        self.log(Change::Attr {
            node,
            style: false,
            detail: Some(Box::new(AttrChange {
                name: name.into(),
                tokens: Vec::new(),
            })),
        });
    }

    pub fn control(&self, id: NodeId) -> Control {
        self.controls.get(&id).copied().unwrap_or_default()
    }

    /// Liga ou desliga estados de [`Control`].
    pub fn set_control(&mut self, id: NodeId, flags: u8, on: bool) {
        let old = self.control(id);
        let new = Control(if on { old.0 | flags } else { old.0 & !flags });
        if new != old {
            self.controls.insert(id, new);
            self.log_state(id, ":control");
        }
    }

    /// Algo fora de `id` (os outros rádios do grupo) mudou o que ele casa.
    pub fn touch_control(&mut self, id: NodeId) {
        self.log_state(id, ":control");
    }

    /// O foco saiu de `old` ou chegou a `new`: eles mudam de `:focus`, e os
    /// ancestrais, de `:focus-within`. O que o campo mostra (o cursor) também
    /// muda.
    pub fn touch_focus(&mut self, old: Option<NodeId>, new: Option<NodeId>) {
        for n in [old, new].into_iter().flatten() {
            if matches!(self.tag(n), Some("input" | "textarea" | "select")) {
                self.touch_node(n);
            }
            self.log_state(n, ":focus");
            let up = std::iter::successors(Some(n), |&x| self.flat_parent(x).or(self.parent(x)));
            for x in up.collect::<Vec<_>>() {
                self.log_state(x, ":focus-within");
            }
        }
    }

    /// O componente `name` foi registrado: os elementos dele passam a casar
    /// `:defined`.
    pub fn define(&mut self, name: &str) {
        if self.defined.insert(name.into()) {
            let of: Vec<NodeId> = self
                .deep_nodes()
                .into_iter()
                .filter(|&n| self.is_tag(n, name))
                .collect();
            for n in of {
                self.log_state(n, ":defined");
            }
        }
    }

    /// `:defined`: tudo, menos o componente sem registro.
    pub fn is_defined(&self, id: NodeId) -> bool {
        self.element(id).is_some_and(|e| {
            e.ns != Ns::Html || !e.tag.contains('-') || self.defined.contains(&e.tag)
        })
    }

    /// Elemento que `:target` casa.
    pub fn target(&self) -> Option<NodeId> {
        self.target
    }

    pub fn set_target(&mut self, id: Option<NodeId>) {
        let old = std::mem::replace(&mut self.target, id);
        if old == id {
            return;
        }
        for node in [old, id].into_iter().flatten() {
            self.log_state(node, ":target");
        }
    }

    /// O elemento que o fragmento `name` (já decodificado) indica: o de `id`
    /// igual ou, sem ele, um `<a name>`.
    pub fn find_target(&self, name: &str) -> Option<NodeId> {
        let find = |by: &dyn Fn(&ElementData) -> bool| {
            self.descendants(NodeId::ROOT)
                .find(|&n| self.element(n).is_some_and(by))
        };
        if name.is_empty() {
            return None;
        }
        find(&|e| e.id() == Some(name))
            .or_else(|| find(&|e| &*e.tag == "a" && e.attr("name") == Some(name)))
    }

    /// Identidade deste documento: posições do diário de outro não valem.
    pub fn serial(&self) -> u64 {
        self.serial
    }

    /// Posição atual do diário (para [`Document::changes_since`]).
    pub fn journal_pos(&self) -> u64 {
        let pos = self.journal_base + self.journal.len() as u64;
        self.journal_read.set(pos);
        pos
    }

    /// Mudanças desde a posição `pos` do diário; `None` se algumas já foram
    /// descartadas (quem pergunta recalcula tudo).
    pub fn changes_since(&self, pos: u64) -> Option<&[Change]> {
        let i = pos.checked_sub(self.journal_base)? as usize;
        self.journal.get(i..)
    }

    fn log(&mut self, c: Change) {
        // Mudanças fora do documento não importam a quem lê o diário (estilo
        // e layout só existem no documento): a subárvore entra inteira
        // quando for ligada. Um React montando uma página destacada enchia
        // o diário (e quem lê recalculava tudo).
        let node = match &c {
            Change::Attr { node, .. } | Change::Subtree(node) | Change::Children(node) => {
                Some(*node)
            }
            Change::Full => None,
        };
        if node.is_some_and(|n| !self.is_connected(n)) {
            return;
        }
        // Repetida e ainda não lida: uma vez basta. Se já foi lida, a nova
        // conta (um relógio troca sempre o mesmo texto).
        let end = self.journal_base + self.journal.len() as u64;
        let read = self.journal_read.get();
        if end > read && self.journal.last() == Some(&c) {
            return;
        }
        // O pai de uma lista entra de novo a cada filho: quem lê percorre os
        // filhos dele, e com uma entrada por filho o custo seria o quadrado.
        let key = match c {
            Change::Children(n) => Some((n, false)),
            Change::Subtree(n) => Some((n, true)),
            _ => None,
        };
        if let Some(key) = key {
            if self.journal_noted.get(&key).is_some_and(|&at| at >= read) {
                return;
            }
        }
        if self.journal.len() >= JOURNAL_MAX {
            let drop = JOURNAL_MAX / 2;
            self.journal.drain(..drop);
            self.journal_base += drop as u64;
            self.journal_noted.clear();
        }
        if let Some(key) = key {
            let at = self.journal_base + self.journal.len() as u64;
            self.journal_noted.insert(key, at);
        }
        self.journal.push(c);
    }

    /// Memória aproximada da arena, em bytes.
    pub fn heap_bytes(&self) -> usize {
        let mut n = self.links.capacity() * std::mem::size_of::<Links>()
            + (self.data.base.capacity() + self.data.more.capacity())
                * std::mem::size_of::<NodeData>()
            + self.free.capacity() * std::mem::size_of::<NodeId>();
        for data in self.data.iter() {
            n += match data {
                NodeData::Element(e) => {
                    e.tag.len()
                        + e.attrs.capacity() * std::mem::size_of::<Attr>()
                        + e.attrs
                            .iter()
                            .map(|a| a.name.len() + a.value.len())
                            .sum::<usize>()
                }
                NodeData::Text(t) => t.capacity(),
                NodeData::Comment(t) | NodeData::Doctype(t) => t.len(),
                NodeData::Document => 0,
            };
        }
        n
    }

    #[inline]
    pub fn node(&self, id: NodeId) -> &Links {
        &self.links[id.index()]
    }

    #[inline]
    pub fn data(&self, id: NodeId) -> &NodeData {
        self.data.get(id)
    }

    pub fn element(&self, id: NodeId) -> Option<&ElementData> {
        match self.data.get(id) {
            NodeData::Element(e) => Some(e),
            _ => None,
        }
    }

    /// Acesso mutável a um elemento sem contar como mutação (marcas
    /// temporárias desfeitas antes de qualquer leitura de estilo, ex.
    /// `:scope` do `querySelector`).
    pub fn element_mut_untracked(&mut self, id: NodeId) -> Option<&mut ElementData> {
        match self.data.get_mut(id) {
            NodeData::Element(e) => Some(e),
            _ => None,
        }
    }

    /// Acesso mutável a um elemento (conta como mutação).
    pub fn element_mut(&mut self, id: NodeId) -> Option<&mut ElementData> {
        self.epoch += 1;
        self.log(Change::Attr {
            node: id,
            style: false,
            detail: None,
        });
        match self.data.get_mut(id) {
            NodeData::Element(e) => Some(e),
            _ => None,
        }
    }

    /// Troca a imagem escolhida de um `<img>`: vale como trocar o `srcset`.
    pub fn set_source(&mut self, id: NodeId, source: Option<ImgSource>) {
        if let NodeData::Element(e) = self.data.get_mut(id) {
            e.source = source.map(Box::new);
        }
        self.epoch += 1;
        self.log(Change::Attr {
            node: id,
            style: false,
            detail: Some(Box::new(AttrChange {
                name: "srcset".into(),
                tokens: Vec::new(),
            })),
        });
    }

    pub fn tag(&self, id: NodeId) -> Option<&str> {
        self.element(id).map(|e| &*e.tag)
    }

    pub fn is_tag(&self, id: NodeId, tag: &str) -> bool {
        self.tag(id) == Some(tag)
    }

    /// Cria um nó destacado (sem pai). Reaproveita índices liberados.
    pub fn create(&mut self, data: NodeData) -> NodeId {
        if let Some(id) = self.free.pop() {
            self.links[id.index()] = Links::default();
            *self.data.get_mut(id) = data;
            return id;
        }
        let id = NodeId(u32::try_from(self.links.len()).expect("documento grande demais"));
        self.links.push(Links::default());
        self.data.push(data);
        id
    }

    /// `id`, um [`NodeData::Document`], é a raiz de outro documento, e não um
    /// fragmento.
    pub fn mark_document(&mut self, id: NodeId) {
        self.others.insert(id);
    }

    /// `id` é o elemento raiz (`:root`) do documento dele?
    pub fn is_root_element(&self, id: NodeId) -> bool {
        self.parent(id)
            .is_some_and(|p| p == NodeId::ROOT || self.others.contains(&p))
    }

    pub fn create_element_ns(&mut self, tag: &str, ns: Ns) -> NodeId {
        self.create(NodeData::Element(ElementData::new_ns(tag, ns)))
    }

    pub fn create_element(&mut self, tag: &str) -> NodeId {
        self.create(NodeData::Element(ElementData::new(tag)))
    }

    /// Anexa `child` (ainda sem pai) como último filho de `parent`.
    pub fn append(&mut self, parent: NodeId, child: NodeId) {
        debug_assert!(self.links[child.index()].parent.is_none());
        self.link(parent, child, None);
    }

    /// Liga `child` (sem pai) a `parent`, antes de `before` (ou no fim).
    fn link(&mut self, parent: NodeId, child: NodeId, before: Option<NodeId>) {
        self.epoch += 1;
        self.tree_epoch += 1;
        let prev = match before {
            Some(b) => self.links[b.index()].prev_sibling,
            None => self.links[parent.index()].last_child,
        };
        {
            let c = &mut self.links[child.index()];
            c.parent = Some(parent);
            c.prev_sibling = prev;
            c.next_sibling = before;
        }
        match prev {
            Some(p) => self.links[p.index()].next_sibling = Some(child),
            None => self.links[parent.index()].first_child = Some(child),
        }
        match before {
            Some(b) => self.links[b.index()].prev_sibling = Some(child),
            None => self.links[parent.index()].last_child = Some(child),
        }
        self.log(Change::Children(parent));
        if matches!(self.data.get(child), NodeData::Element(_)) {
            self.log(Change::Subtree(child));
        }
    }

    /// Anexa texto, fundindo com um nó de texto anterior adjacente.
    pub fn append_text(&mut self, parent: NodeId, text: &str) {
        if text.is_empty() {
            return;
        }
        if let Some(last) = self.links[parent.index()].last_child {
            if let NodeData::Text(t) = self.data.get_mut(last) {
                t.push_str(text);
                self.epoch += 1;
                self.log(Change::Children(parent));
                return;
            }
        }
        let id = self.create(NodeData::Text(text.to_owned()));
        self.append(parent, id);
    }

    /// Insere `child` em `parent` antes de `before` (`None` = no fim). Se
    /// `child` já tem pai, é movido. `before` precisa ser filho de `parent`.
    /// Não verifica ciclos: quem chama garante que `child` não é ancestral
    /// de `parent` (ver [`Document::contains`]).
    pub fn insert_before(&mut self, parent: NodeId, child: NodeId, before: Option<NodeId>) {
        if before == Some(child) {
            return;
        }
        debug_assert!(before.map_or(true, |b| self.links[b.index()].parent == Some(parent)));
        self.detach(child);
        self.link(parent, child, before);
    }

    /// Tira `id` do pai (a subárvore continua intacta e reutilizável).
    pub fn detach(&mut self, id: NodeId) {
        let Some(parent) = self.links[id.index()].parent else {
            return;
        };
        self.epoch += 1;
        self.tree_epoch += 1;
        self.log(Change::Children(parent));
        let (prev, next) = {
            let n = &self.links[id.index()];
            (n.prev_sibling, n.next_sibling)
        };
        match prev {
            Some(p) => self.links[p.index()].next_sibling = next,
            None => self.links[parent.index()].first_child = next,
        }
        match next {
            Some(n) => self.links[n.index()].prev_sibling = prev,
            None => self.links[parent.index()].last_child = prev,
        }
        let n = &mut self.links[id.index()];
        n.parent = None;
        n.prev_sibling = None;
        n.next_sibling = None;
    }

    /// Troca `old` (filho de algum nó) por `new` na mesma posição.
    pub fn replace(&mut self, old: NodeId, new: NodeId) {
        if old == new {
            return;
        }
        let Some(parent) = self.links[old.index()].parent else {
            return;
        };
        self.detach(new);
        let next = self.links[old.index()].next_sibling;
        self.detach(old);
        self.link(parent, new, next);
    }

    /// Destaca todos os filhos de `id` e os devolve em ordem.
    pub fn take_children(&mut self, id: NodeId) -> Vec<NodeId> {
        let kids: Vec<NodeId> = self.children(id).collect();
        for &k in &kids {
            self.detach(k);
        }
        kids
    }

    /// Libera uma subárvore destacada: os índices voltam para a lista livre.
    /// Quem chama garante que nada mais guarda esses `NodeId`.
    pub fn free_subtree(&mut self, id: NodeId) {
        if id == NodeId::ROOT {
            return;
        }
        self.detach(id);
        let mut stack = vec![id];
        while let Some(n) = stack.pop() {
            stack.extend(self.children(n));
            self.picked.remove(&n);
            self.controls.remove(&n);
            if self.target == Some(n) {
                self.target = None;
            }
            if let Some(sr) = self.shadows.remove(&n) {
                self.hosts.remove(&sr);
                self.shadow_init.remove(&n);
                stack.push(sr);
            }
            if let Some(t) = self.templates.remove(&n) {
                self.template_owners.remove(&t);
                stack.push(t);
            }
            if let Some(t) = self.template_owners.remove(&n) {
                self.templates.remove(&t);
            }
            if let Some(h) = self.hosts.remove(&n) {
                self.shadows.remove(&h);
                self.shadow_init.remove(&h);
            }
            self.adopted.remove(&n);
            self.linked.remove(&n);
            self.specials.remove(&n);
            self.others.remove(&n);
            self.links[n.index()] = Links::default();
            *self.data.get_mut(n) = NodeData::Comment("".into());
            self.free.push(n);
        }
    }

    pub fn shadow_root(&self, host: NodeId) -> Option<NodeId> {
        self.shadows.get(&host).copied()
    }

    /// Host do shadow root `root` (`None` se `root` não é um shadow root).
    pub fn shadow_host(&self, root: NodeId) -> Option<NodeId> {
        if self.hosts.is_empty() {
            return None;
        }
        self.hosts.get(&root).copied()
    }

    pub fn shadow_init(&self, host: NodeId) -> ShadowInit {
        self.shadow_init.get(&host).copied().unwrap_or_default()
    }

    pub fn set_shadow_init(&mut self, host: NodeId, init: ShadowInit) {
        self.shadow_init.insert(host, init);
    }

    /// Texto CSS das folhas adotadas por um shadow root
    /// (`shadowRoot.adoptedStyleSheets`), a aplicar depois dos `<style>` dele.
    pub fn adopted_css(&self, root: NodeId) -> Option<&Arc<str>> {
        self.adopted.get(&root)
    }

    pub fn set_adopted_css(&mut self, root: NodeId, css: Option<Arc<str>>) {
        match css {
            Some(c) => self.adopted.insert(root, c),
            None => self.adopted.remove(&root),
        };
        self.epoch += 1;
        match self.shadow_host(root) {
            Some(h) => self.log(Change::Subtree(h)),
            None => self.log(Change::Full),
        }
    }

    /// Folha de um `<link>` ou `<style>` de shadow root que não está no texto
    /// dele.
    pub fn linked_css(&self, node: NodeId) -> Option<&LinkedCss> {
        self.linked.get(&node)
    }

    /// Desenho de onde um `<use href="arquivo.svg#id">` tira o que mostra. O
    /// endereço é o que está escrito na página, sem o `#id`.
    pub fn resource(&self, file: &str) -> Option<&Document> {
        self.resources.get(file).map(|d| &**d)
    }

    /// Chegou o desenho `file`, que os `users` mostram.
    pub fn set_resource(&mut self, file: &str, doc: Arc<Document>, users: &[NodeId]) {
        self.resources.insert(file.into(), doc);
        self.epoch += 1;
        for &n in users {
            self.log(Change::Subtree(n));
        }
    }

    pub fn set_linked_css(&mut self, node: NodeId, css: Option<LinkedCss>) {
        match css {
            Some(c) => self.linked.insert(node, c),
            None => self.linked.remove(&node),
        };
        self.epoch += 1;
        if let Some(h) = self.shadow_host(self.root_of(node)) {
            self.log(Change::Subtree(h));
        }
    }

    /// Fragmento com o conteúdo de um `<template>`, se já existe.
    pub fn template_content(&self, id: NodeId) -> Option<NodeId> {
        self.templates.get(&id).copied()
    }

    /// Fragmento com o conteúdo de um `<template>` (cria na primeira vez).
    pub fn ensure_template_content(&mut self, id: NodeId) -> NodeId {
        if let Some(c) = self.templates.get(&id) {
            return *c;
        }
        let c = self.create(NodeData::Document);
        self.set_template_content(id, c);
        c
    }

    pub fn special(&self, id: NodeId) -> Option<Special> {
        if self.specials.is_empty() {
            return None;
        }
        self.specials.get(&id).copied()
    }

    pub fn set_special(&mut self, id: NodeId, s: Special) {
        self.specials.insert(id, s);
    }

    /// Desfaz a ligação de um `<template>` com o conteúdo (que virou shadow
    /// root) e libera o elemento.
    pub fn drop_template(&mut self, id: NodeId) {
        if let Some(c) = self.templates.remove(&id) {
            self.template_owners.remove(&c);
        }
        self.free_subtree(id);
    }

    pub fn set_template_content(&mut self, id: NodeId, content: NodeId) {
        self.templates.insert(id, content);
        self.template_owners.insert(content, id);
    }

    /// `<template>` dono do fragmento de conteúdo `content`.
    pub fn template_of(&self, content: NodeId) -> Option<NodeId> {
        if self.template_owners.is_empty() {
            return None;
        }
        self.template_owners.get(&content).copied()
    }

    /// Fragmentos fora da árvore que pertencem a `id` (shadow root e conteúdo
    /// de `<template>`): vivem enquanto o dono viver.
    pub fn owned_fragments(&self, id: NodeId) -> impl Iterator<Item = NodeId> {
        self.shadow_root(id)
            .into_iter()
            .chain(self.template_content(id))
    }

    pub fn set_shadow_root(&mut self, host: NodeId, root: NodeId) {
        self.shadows.insert(host, root);
        self.hosts.insert(root, host);
        self.epoch += 1;
        self.log(Change::Subtree(host));
    }

    /// O `<slot>` que recebe `id`, filho de um host (o primeiro com o nome).
    pub fn assigned_slot(&self, id: NodeId) -> Option<NodeId> {
        if self.shadows.is_empty() {
            return None;
        }
        let root = self.shadow_root(self.parent(id)?)?;
        let name = match self.data(id) {
            NodeData::Element(e) => e.attr("slot").unwrap_or(""),
            NodeData::Text(_) => "",
            _ => return None,
        };
        self.slot_named(root, name)
    }

    fn slot_named(&self, root: NodeId, name: &str) -> Option<NodeId> {
        self.descendants(root).find(|&n| {
            self.is_tag(n, "slot")
                && self.element(n).and_then(|e| e.attr("name")).unwrap_or("") == name
        })
    }

    /// Pai de `id` como a tela o vê: o `<slot>` que recebeu o nó e, no topo
    /// de um shadow root, o host.
    pub fn flat_parent(&self, id: NodeId) -> Option<NodeId> {
        let p = self.parent(id)?;
        if self.shadows.is_empty() {
            return Some(p);
        }
        self.assigned_slot(id)
            .or_else(|| self.shadow_host(p))
            .or(Some(p))
    }

    /// Nós do hospedeiro que caem neste `<slot>` (vazio: vale o conteúdo
    /// alternativo dele). Só elementos e textos.
    pub fn assigned(&self, slot: NodeId) -> Vec<NodeId> {
        if self.shadows.is_empty() || !self.is_tag(slot, "slot") {
            return Vec::new();
        }
        let root = self.root_of(slot);
        let Some(host) = self.shadow_host(root) else {
            return Vec::new();
        };
        let name = self
            .element(slot)
            .and_then(|e| e.attr("name"))
            .unwrap_or("");
        // Só o primeiro de cada nome recebe.
        if self.slot_named(root, name) != Some(slot) {
            return Vec::new();
        }
        self.children(host)
            .filter(|c| match self.data(*c) {
                NodeData::Element(e) => e.attr("slot").unwrap_or("") == name,
                NodeData::Text(_) => name.is_empty(),
                _ => false,
            })
            .collect()
    }

    pub fn has_shadows(&self) -> bool {
        !self.shadows.is_empty()
    }

    pub fn shadows(&self) -> &NodeMap<NodeId> {
        &self.shadows
    }

    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.links[id.index()].parent
    }

    pub fn first_child(&self, id: NodeId) -> Option<NodeId> {
        self.links[id.index()].first_child
    }

    pub fn last_child(&self, id: NodeId) -> Option<NodeId> {
        self.links[id.index()].last_child
    }

    pub fn next_sibling(&self, id: NodeId) -> Option<NodeId> {
        self.links[id.index()].next_sibling
    }

    pub fn prev_sibling(&self, id: NodeId) -> Option<NodeId> {
        self.links[id.index()].prev_sibling
    }

    /// `a` é `b` ou ancestral de `b` (`Node.contains`).
    pub fn contains(&self, a: NodeId, b: NodeId) -> bool {
        let mut cur = Some(b);
        while let Some(c) = cur {
            if c == a {
                return true;
            }
            cur = self.links[c.index()].parent;
        }
        false
    }

    /// Raiz da árvore de `id` (o documento, se conectado).
    pub fn root_of(&self, id: NodeId) -> NodeId {
        let mut cur = id;
        while let Some(p) = self.links[cur.index()].parent {
            cur = p;
        }
        cur
    }

    /// Está ligado ao documento (`Node.isConnected`), atravessando os shadow
    /// roots.
    pub fn is_connected(&self, id: NodeId) -> bool {
        self.shadow_including_root(id) == NodeId::ROOT
    }

    /// Raiz da árvore de `id`, subindo dos shadow roots para os hosts.
    pub fn shadow_including_root(&self, id: NodeId) -> NodeId {
        let mut cur = self.root_of(id);
        while let Some(h) = self.shadow_host(cur) {
            cur = self.root_of(h);
        }
        cur
    }

    /// Há um shadow root entre `id` e a raiz da árvore dele.
    pub fn in_shadow_tree(&self, id: NodeId) -> bool {
        !self.hosts.is_empty() && self.hosts.contains_key(&self.root_of(id))
    }

    /// Define (ou troca) um atributo. O nome deve vir em minúsculas para
    /// elementos HTML.
    pub fn set_attr(&mut self, id: NodeId, name: &str, value: &str) {
        let NodeData::Element(e) = self.data.get_mut(id) else {
            return;
        };
        let old = match e.attrs.iter_mut().find(|a| &*a.name == name) {
            Some(a) => {
                if &*a.value == value {
                    return;
                }
                Some(std::mem::replace(&mut a.value, value.into()))
            }
            None => {
                e.attrs.push(Attr {
                    name: name.into(),
                    value: value.into(),
                });
                None
            }
        };
        self.epoch += 1;
        self.log(Change::Attr {
            node: id,
            style: name.eq_ignore_ascii_case("style"),
            detail: Some(Box::new(AttrChange::new(name, old.as_deref(), Some(value)))),
        });
    }

    /// Remove um atributo; devolve se existia.
    pub fn remove_attr(&mut self, id: NodeId, name: &str) -> bool {
        let NodeData::Element(e) = self.data.get_mut(id) else {
            return false;
        };
        let Some(i) = e.attrs.iter().position(|a| &*a.name == name) else {
            return false;
        };
        let old = e.attrs.remove(i).value;
        self.epoch += 1;
        self.log(Change::Attr {
            node: id,
            style: name.eq_ignore_ascii_case("style"),
            detail: Some(Box::new(AttrChange::new(name, Some(&old), None))),
        });
        true
    }

    /// Troca o texto de um nó de texto ou comentário.
    pub fn set_text(&mut self, id: NodeId, text: &str) {
        match self.data.get_mut(id) {
            NodeData::Text(t) => {
                if t != text {
                    t.clear();
                    t.push_str(text);
                    self.epoch += 1;
                    if let Some(p) = self.links[id.index()].parent {
                        self.log(Change::Children(p));
                    }
                }
            }
            NodeData::Comment(c) => *c = text.into(),
            _ => {}
        }
    }

    /// Acrescenta `text` ao fim de um nó de texto.
    pub fn append_to_text(&mut self, id: NodeId, text: &str) {
        if let NodeData::Text(t) = self.data.get_mut(id) {
            t.push_str(text);
            self.epoch += 1;
            if let Some(p) = self.links[id.index()].parent {
                self.log(Change::Children(p));
            }
        }
    }

    /// Copia `id` (e, se `deep`, os descendentes) como nova subárvore
    /// destacada.
    pub fn clone_node(&mut self, id: NodeId, deep: bool) -> NodeId {
        let data = self.data.get(id).clone();
        let copy = self.create(data);
        if let Some(s) = self.special(id) {
            self.specials.insert(copy, s);
        }
        if let Some(&on) = self.picked.get(&id) {
            self.picked.insert(copy, on);
        }
        if deep {
            if let Some(content) = self.template_content(id) {
                let c = self.clone_node(content, true);
                self.set_template_content(copy, c);
            }
            if let Some(root) = self.shadow_root(id) {
                let init = self.shadow_init(id);
                if init.clonable {
                    let r = self.clone_node(root, true);
                    self.set_shadow_root(copy, r);
                    self.set_shadow_init(copy, init);
                }
            }
            let kids: Vec<NodeId> = self.children(id).collect();
            for k in kids {
                let c = self.clone_node(k, true);
                self.link(copy, c, None);
            }
        }
        copy
    }

    /// Copia os filhos de `src_parent` de outro documento (ex.: resultado de
    /// um parse de fragmento) para este, como nós destacados.
    pub fn import_children(&mut self, src: &Document, src_parent: NodeId) -> Vec<NodeId> {
        src.children(src_parent)
            .map(|c| self.import_node(src, c))
            .collect()
    }

    /// Os nós de `root` em pré-ordem, com `root`, os shadow trees e o conteúdo
    /// dos `<template>`.
    pub fn owned_nodes(&self, root: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut stack = vec![root];
        while let Some(top) = stack.pop() {
            for n in std::iter::once(top).chain(self.descendants(top)) {
                out.push(n);
                if self.element(n).is_some() {
                    stack.extend(self.owned_fragments(n));
                }
            }
        }
        out
    }

    /// Raiz de tudo que mantém `id` vivo: sobe dos shadow roots para os hosts
    /// e do conteúdo de um `<template>` para ele.
    pub fn owner_root(&self, id: NodeId) -> NodeId {
        let mut cur = self.root_of(id);
        while let Some(o) = self.shadow_host(cur).or_else(|| self.template_of(cur)) {
            cur = self.root_of(o);
        }
        cur
    }

    /// Copia um nó (e os descendentes) de outro documento.
    pub fn import_node(&mut self, src: &Document, node: NodeId) -> NodeId {
        let copy = self.create(src.data(node).clone());
        if let Some(s) = src.special(node) {
            self.specials.insert(copy, s);
        }
        if let Some(content) = src.template_content(node) {
            let c = self.import_node(src, content);
            self.set_template_content(copy, c);
        }
        for c in src.children(node) {
            let k = self.import_node(src, c);
            self.link(copy, k, None);
        }
        copy
    }

    pub fn children(&self, id: NodeId) -> Children<'_> {
        Children {
            doc: self,
            next: self.links[id.index()].first_child,
        }
    }

    pub fn element_children(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        self.children(id)
            .filter(move |&c| self.element(c).is_some())
    }

    pub fn prev_element_sibling(&self, id: NodeId) -> Option<NodeId> {
        let mut cur = self.links[id.index()].prev_sibling;
        while let Some(c) = cur {
            if self.element(c).is_some() {
                return Some(c);
            }
            cur = self.links[c.index()].prev_sibling;
        }
        None
    }

    pub fn next_element_sibling(&self, id: NodeId) -> Option<NodeId> {
        let mut cur = self.links[id.index()].next_sibling;
        while let Some(c) = cur {
            if self.element(c).is_some() {
                return Some(c);
            }
            cur = self.links[c.index()].next_sibling;
        }
        None
    }

    /// Percorre os descendentes de `root` em pré-ordem (sem incluir `root`).
    pub fn descendants(&self, root: NodeId) -> Descendants<'_> {
        Descendants {
            doc: self,
            root,
            next: self.links[root.index()].first_child,
        }
    }

    /// Qual de `a` e `b`, os dois no documento, vem antes em
    /// [`Document::deep_nodes`].
    pub fn deep_order(&self, a: NodeId, b: NodeId) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        let path = |n: NodeId| {
            let up = |&n: &NodeId| self.parent(n).or_else(|| self.shadow_host(n));
            let mut p: Vec<NodeId> = std::iter::successors(Some(n), up).collect();
            p.reverse();
            p
        };
        let (pa, pb) = (path(a), path(b));
        let same = pa.iter().zip(&pb).take_while(|(x, y)| x == y).count();
        let (Some(&x), Some(&y)) = (pa.get(same), pb.get(same)) else {
            // Um contém o outro.
            return pa.len().cmp(&pb.len());
        };
        // O shadow root vem antes dos filhos do host.
        if self.parent(x).is_none() || self.parent(y).is_none() {
            return self.parent(x).is_some().cmp(&self.parent(y).is_some());
        }
        // Irmãos: anda a partir dos dois, até um chegar ao outro ou ao fim.
        let (mut after_x, mut after_y) = (x, y);
        loop {
            match self.next_sibling(after_x) {
                Some(n) if n == y => return Ordering::Less,
                Some(n) => after_x = n,
                None => return Ordering::Greater,
            }
            match self.next_sibling(after_y) {
                Some(n) if n == x => return Ordering::Greater,
                Some(n) => after_y = n,
                None => return Ordering::Less,
            }
        }
    }

    /// O documento inteiro com os shadow roots, em ordem: o host, o que está
    /// no shadow root dele e então os filhos.
    pub fn deep_nodes(&self) -> Vec<NodeId> {
        fn add(doc: &Document, root: NodeId, out: &mut Vec<NodeId>) {
            for n in doc.descendants(root) {
                out.push(n);
                if let Some(r) = doc.shadow_root(n) {
                    add(doc, r, out);
                }
            }
        }
        if self.shadows.is_empty() {
            return self.descendants(NodeId::ROOT).collect();
        }
        let mut out = Vec::new();
        add(self, NodeId::ROOT, &mut out);
        out
    }

    pub fn text_content(&self, id: NodeId) -> String {
        let mut out = String::new();
        if let NodeData::Text(t) = self.data(id) {
            out.push_str(t);
        }
        for d in self.descendants(id) {
            if let NodeData::Text(t) = self.data(d) {
                out.push_str(t);
            }
        }
        out
    }

    pub fn find_element(&self, tag: &str) -> Option<NodeId> {
        self.descendants(NodeId::ROOT)
            .find(|&n| self.is_tag(n, tag))
    }

    pub fn document_element(&self) -> Option<NodeId> {
        self.element_children(NodeId::ROOT).next()
    }

    pub fn body(&self) -> Option<NodeId> {
        let html = self.document_element()?;
        self.element_children(html)
            .find(|&c| self.is_tag(c, "body"))
    }

    pub fn title(&self) -> Option<String> {
        let t = self.find_element("title")?;
        let s = self.text_content(t);
        let s = s.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
        (!s.is_empty()).then_some(s)
    }
}

pub struct Children<'a> {
    doc: &'a Document,
    next: Option<NodeId>,
}

impl Iterator for Children<'_> {
    type Item = NodeId;

    fn next(&mut self) -> Option<NodeId> {
        let cur = self.next?;
        self.next = self.doc.node(cur).next_sibling;
        Some(cur)
    }
}

pub struct Descendants<'a> {
    doc: &'a Document,
    root: NodeId,
    next: Option<NodeId>,
}

impl Iterator for Descendants<'_> {
    type Item = NodeId;

    fn next(&mut self) -> Option<NodeId> {
        let cur = self.next?;
        let n = self.doc.node(cur);
        self.next = if let Some(c) = n.first_child {
            Some(c)
        } else {
            let mut walk = cur;
            loop {
                if walk == self.root {
                    break None;
                }
                let w = self.doc.node(walk);
                if let Some(s) = w.next_sibling {
                    break Some(s);
                }
                match w.parent {
                    Some(p) if p != self.root => walk = p,
                    _ => break None,
                }
            }
        };
        Some(cur)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_change_after_reading_is_kept() {
        let mut d = Document::new();
        let body = d.create_element("body");
        d.append(NodeId::ROOT, body);
        d.set_attr(body, "class", "x");
        let pos = d.journal_pos();
        d.set_attr(body, "class", "");
        assert_eq!(d.changes_since(pos).unwrap().len(), 1);
        d.set_attr(body, "class", "x");
        assert_eq!(d.changes_since(pos).unwrap().len(), 1, "ainda não lida");
        let pos = d.journal_pos();
        d.set_attr(body, "class", "");
        assert_eq!(d.changes_since(pos).unwrap().len(), 1);
    }

    /// Uma lista de `n` itens entra no diário com `n` itens e uma vez o pai:
    /// quem lê percorre os filhos do pai a cada entrada dele.
    #[test]
    fn a_long_list_notes_its_parent_once() {
        let mut d = Document::new();
        let ul = d.create_element("ul");
        d.append(NodeId::ROOT, ul);
        let pos = d.journal_pos();
        let mut items = Vec::new();
        for _ in 0..50 {
            let li = d.create_element("li");
            d.append(ul, li);
            items.push(li);
        }
        let parents = |d: &Document, pos| {
            let all = d.changes_since(pos).unwrap();
            let p = all.iter().filter(|c| **c == Change::Children(ul)).count();
            (p, all.len())
        };
        assert_eq!(parents(&d, pos), (1, 51));
        // Mudar de lugar um item já anotado não muda quem é refeito.
        d.insert_before(ul, items[9], Some(items[0]));
        assert_eq!(parents(&d, pos), (1, 51));
        // Quem já leu precisa saber da mudança nova.
        let pos = d.journal_pos();
        d.insert_before(ul, items[9], None);
        d.insert_before(ul, items[8], None);
        assert_eq!(parents(&d, pos), (1, 3));
    }

    #[test]
    fn journal_records_where() {
        let mut d = Document::new();
        let body = d.create_element("body");
        d.append(NodeId::ROOT, body);
        let pos = d.journal_pos();
        let p = d.create_element("p");
        d.append(body, p);
        d.set_attr(p, "class", "x");
        d.set_attr(p, "style", "color: red");
        d.append_text(p, "oi");
        assert_eq!(
            d.changes_since(pos).unwrap(),
            &[
                Change::Children(body),
                Change::Subtree(p),
                Change::Attr {
                    node: p,
                    style: false,
                    detail: Some(Box::new(AttrChange {
                        name: "class".into(),
                        tokens: vec!["x".into()],
                    })),
                },
                Change::Attr {
                    node: p,
                    style: true,
                    detail: Some(Box::new(AttrChange {
                        name: "style".into(),
                        tokens: Vec::new(),
                    })),
                },
                Change::Children(p),
            ]
        );
        // Troca de classes: só as que entraram ou saíram.
        let c = AttrChange::new("class", Some("a b c"), Some("b d"));
        assert_eq!(
            c.tokens,
            vec!["a".into(), "c".into(), "d".into()] as Vec<Box<str>>
        );
        let c = AttrChange::new("id", Some("x"), None);
        assert_eq!(c.tokens, vec!["x".into()] as Vec<Box<str>>);
        // Repetições seguidas viram uma entrada; alternando, o diário enche.
        for i in 0..JOURNAL_MAX {
            let n = if i % 2 == 0 { p } else { body };
            d.set_attr(n, "data-i", &i.to_string());
        }
        assert!(d.changes_since(pos).is_none(), "descartado: tudo");
        assert_eq!(d.changes_since(d.journal_pos()).unwrap(), &[]);
        // Igual à última, mas depois de lida: entra de novo (o segundo
        // `textContent` seguido no mesmo elemento não era repintado).
        d.append_text(p, "x");
        let pos = d.journal_pos();
        d.append_text(p, "x");
        d.append_text(p, "x");
        assert_eq!(d.changes_since(pos).unwrap().len(), 1);
        // O mesmo nó mudando de novo depois de lido é uma mudança nova.
        let text = d.first_child(p).unwrap();
        for i in 0..3 {
            let pos = d.journal_pos();
            d.set_text(text, &format!("relógio {i}"));
            d.set_text(text, &format!("relógio {i}!"));
            assert_eq!(d.changes_since(pos).unwrap().len(), 1, "volta {i}");
        }
    }

    #[test]
    fn has_class_matches_whole_tokens() {
        let mut el = ElementData::new("div");
        el.attrs.push(Attr {
            name: "class".into(),
            value: "flex  md:flex-col\tgap-2 hover:bg-x é-ç".into(),
        });
        for c in ["flex", "md:flex-col", "gap-2", "hover:bg-x", "é-ç"] {
            assert!(el.has_class(c), "{c}");
            assert_eq!(el.has_class(c), el.classes().any(|x| x == c));
        }
        for c in ["fle", "flex-col", "gap", "bg-x", "", "flex gap-2", "ç"] {
            assert!(!el.has_class(c), "{c}");
        }
        assert!(!ElementData::new("p").has_class("flex"));
    }

    #[test]
    fn build_and_traverse() {
        let mut d = Document::new();
        let html = d.create_element("html");
        d.append(NodeId::ROOT, html);
        let body = d.create_element("body");
        d.append(html, body);
        d.append_text(body, "olá ");
        d.append_text(body, "mundo");
        let p = d.create_element("p");
        d.append(body, p);
        d.append_text(p, "!");

        assert_eq!(d.body(), Some(body));
        assert_eq!(
            d.children(body).count(),
            2,
            "textos adjacentes são fundidos"
        );
        assert_eq!(d.text_content(html), "olá mundo!");
        assert_eq!(d.descendants(NodeId::ROOT).count(), 5);
        assert_eq!(d.prev_element_sibling(p), None);
    }

    fn kids(d: &Document, id: NodeId) -> Vec<NodeId> {
        d.children(id).collect()
    }

    /// Confere os elos de irmãos/pai nos dois sentidos.
    fn check_links(d: &Document, parent: NodeId) {
        let k = kids(d, parent);
        assert_eq!(d.first_child(parent), k.first().copied());
        assert_eq!(d.last_child(parent), k.last().copied());
        for (i, &c) in k.iter().enumerate() {
            assert_eq!(d.parent(c), Some(parent));
            assert_eq!(d.prev_sibling(c), i.checked_sub(1).map(|j| k[j]));
            assert_eq!(d.next_sibling(c), k.get(i + 1).copied());
        }
    }

    #[test]
    fn insert_before_detach_replace() {
        let mut d = Document::new();
        let root = d.create_element("div");
        d.append(NodeId::ROOT, root);
        let a = d.create_element("a");
        let b = d.create_element("b");
        let c = d.create_element("c");
        d.insert_before(root, b, None);
        d.insert_before(root, a, Some(b));
        d.insert_before(root, c, None);
        assert_eq!(kids(&d, root), [a, b, c]);
        check_links(&d, root);

        // Mover um nó que já tem pai.
        d.insert_before(root, c, Some(a));
        assert_eq!(kids(&d, root), [c, a, b]);
        check_links(&d, root);

        d.detach(a);
        assert_eq!(kids(&d, root), [c, b]);
        assert_eq!(d.parent(a), None);
        check_links(&d, root);

        d.replace(b, a);
        assert_eq!(kids(&d, root), [c, a]);
        assert!(!d.is_connected(b) && d.is_connected(a));
        check_links(&d, root);

        assert!(d.contains(root, a) && !d.contains(a, root));
        let taken = d.take_children(root);
        assert_eq!(taken, [c, a]);
        assert_eq!(d.first_child(root), None);
    }

    #[test]
    fn epoch_changes_on_mutation() {
        let mut d = Document::new();
        let e = d.create_element("p");
        d.append(NodeId::ROOT, e);
        let t0 = d.epoch();
        d.set_attr(e, "class", "x");
        assert!(d.epoch() > t0);
        let t1 = d.epoch();
        d.set_attr(e, "class", "x");
        assert_eq!(d.epoch(), t1, "mesmo valor não conta");
        assert!(d.remove_attr(e, "class"));
        assert!(!d.remove_attr(e, "class"));
        assert!(d.epoch() > t1);
        d.append_text(e, "oi");
        let tx = d.first_child(e).unwrap();
        let t2 = d.epoch();
        d.set_text(tx, "tchau");
        assert!(d.epoch() > t2);
        assert_eq!(d.text_content(e), "tchau");
    }

    #[test]
    fn free_list_reuses_ids() {
        let mut d = Document::new();
        let div = d.create_element("div");
        d.append(NodeId::ROOT, div);
        let sub = d.create_element("ul");
        d.append(div, sub);
        let li = d.create_element("li");
        d.append(sub, li);
        let len = d.len();
        d.free_subtree(sub);
        assert_eq!(d.live_nodes(), len - 2);
        assert_eq!(d.first_child(div), None);
        let x = d.create_element("x");
        let y = d.create_element("y");
        assert!([sub, li].contains(&x) && [sub, li].contains(&y));
        assert_eq!(d.len(), len, "sem crescer a arena");
        assert_eq!(d.tag(x), Some("x"));
        assert_eq!(d.parent(x), None);
    }

    /// `deep_order` diz o mesmo que a posição em `deep_nodes`, com um shadow
    /// root no meio; `Near` acha o mesmo que subir a árvore.
    #[test]
    fn order_and_near_agree_with_the_walk() {
        let mut d = Document::new();
        let kids = |d: &mut Document, p: NodeId, n: usize| -> Vec<NodeId> {
            let made = (0..n).map(|_| d.create_element("div")).collect::<Vec<_>>();
            made.iter().for_each(|&c| d.append(p, c));
            made
        };
        let top = kids(&mut d, NodeId::ROOT, 1)[0];
        let a = kids(&mut d, top, 4);
        let b = kids(&mut d, a[1], 3);
        let root = d.create(NodeData::Document);
        d.set_shadow_root(a[1], root);
        let c = kids(&mut d, root, 2);
        kids(&mut d, c[0], 2);
        kids(&mut d, a[3], 2);
        let all = d.deep_nodes();
        for (i, &x) in all.iter().enumerate() {
            for (j, &y) in all.iter().enumerate() {
                assert_eq!(d.deep_order(x, y), i.cmp(&j), "{x:?} {y:?}");
            }
        }
        let inside = |n: NodeId| n == a[1] || n == c[0] || n == b[2];
        let near = Near::default();
        for _ in 0..2 {
            for &n in all.iter().rev() {
                let up = |&n: &NodeId| d.flat_parent(n);
                let slow = std::iter::successors(Some(n), up).find(|&n| inside(n));
                assert_eq!(near.find(&d, n, inside), slow, "{n:?}");
            }
        }
    }

    #[test]
    fn clone_and_import() {
        let mut d = Document::new();
        let p = d.create_element("p");
        d.set_attr(p, "id", "a");
        d.append_text(p, "texto");
        let q = d.clone_node(p, true);
        assert_ne!(p, q);
        assert_eq!(d.element(q).unwrap().id(), Some("a"));
        assert_eq!(d.text_content(q), "texto");
        let shallow = d.clone_node(p, false);
        assert_eq!(d.first_child(shallow), None);

        let mut other = Document::new();
        let imported = other.import_children(&d, p);
        assert_eq!(imported.len(), 1);
        assert_eq!(other.text_content(imported[0]), "texto");
    }

    #[test]
    fn classes() {
        let mut e = ElementData::new("div");
        e.attrs.push(Attr {
            name: "class".into(),
            value: " a  b ".into(),
        });
        assert!(e.has_class("a") && e.has_class("b") && !e.has_class("c"));
    }
}
