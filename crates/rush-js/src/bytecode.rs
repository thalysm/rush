//! Bytecode da VM de pilha.
//!
//! Cada instrução é um `Op` de 8 bytes (etiqueta + até 4 bytes de operando).
//! Operandos que precisam de mais dados apontam para tabelas do `Code`
//! (strings, números, funções, sítios de propriedade com cache inline).

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use crate::ast;
use crate::lexer::{Atom, FastBuild};
use crate::value::{Key, StrRef};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Op {
    // --- constantes
    Undef,
    Null,
    True,
    False,
    Empty,
    Int(i32),
    Num(u32),
    Str(u32),
    // --- pilha
    Pop,
    Dup,
    /// `[a b]` → `[a b a b]`
    Dup2,
    /// `[a b c]` → `[a b c a b c]`
    Dup3,
    Swap,
    /// `[a b c]` → `[c a b]`
    Rot3,
    /// `[a b c d]` → `[d a b c]`
    Rot4,
    // --- registradores (variáveis locais não capturadas)
    GetReg(u32),
    /// Tira da pilha e guarda.
    SetReg(u32),
    // --- ambientes (variáveis capturadas)
    GetEnv(u16, u16),
    SetEnv(u16, u16),
    PushEnv(u32),
    PopEnv,
    /// Cópia do ambiente atual (variáveis por iteração do `for (let ...)`).
    CopyEnv,
    /// Lança ReferenceError se o topo é `Empty` (TDZ); `u32` = nome.
    CheckTdz(u32),
    /// TypeError de atribuição a `const`; `u32` = nome.
    ThrowConst(u32),
    // --- globais (operando = sítio)
    GetGlobal(u32),
    TypeofGlobal(u32),
    SetGlobal(u32),
    InitGlobalLex(u32),
    DeleteGlobal(u32),
    DeclareGlobals(u32),
    // --- propriedades
    GetProp(u32),
    /// `[obj]` → `[f obj]` (chamada de método).
    GetMethod(u32),
    SetProp(u32),
    GetElem,
    /// `[obj key]` → `[f obj]`
    GetElemMethod,
    SetElem,
    DeleteProp(u32),
    DeleteElem,
    In,
    ToPropertyKey,
    LoadHome,
    GetSuper(u32),
    GetSuperElem,
    SetSuper(u32),
    SetSuperElem,
    GetPrivate,
    SetPrivate,
    /// `[obj sym valor]` → `[obj]`; tipo `PRIV_*`.
    DefinePrivate(u8),
    /// `[sym obj]` → `[bool]`
    HasPrivate,
    NewPrivateName(u32),
    // --- operadores
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Exp,
    Shl,
    Shr,
    UShr,
    BitAnd,
    BitOr,
    BitXor,
    Eq,
    Ne,
    StrictEq,
    StrictNe,
    Lt,
    Gt,
    Le,
    Ge,
    InstanceOf,
    Neg,
    Plus,
    Not,
    BitNot,
    Typeof,
    Inc,
    Dec,
    ToNumeric,
    ToStr,
    RequireObjectCoercible,
    // --- saltos (destino absoluto)
    Jump(u32),
    JumpIfTrue(u32),
    JumpIfFalse(u32),
    /// Salta mantendo o valor; senão descarta (`||`).
    JumpIfTrueKeep(u32),
    /// Salta mantendo o valor; senão descarta (`&&`).
    JumpIfFalseKeep(u32),
    JumpIfNotNullish(u32),
    /// Salta mantendo o valor se não for null/undefined; senão descarta (`??`).
    JumpIfNotNullishKeep(u32),
    JumpIfNotUndefined(u32),
    /// Comparação + salto (fusão de `Lt; JumpIfFalse`...): compara os dois
    /// do topo com `CMP_*` e salta se o resultado for falso.
    JumpIfNot(u8, u32),
    /// Igual a `JumpIfNot`, mas salta se a comparação for verdadeira (teste
    /// no fim de laços rotacionados: `Lt; JumpIfTrue`).
    JumpIfCmp(u8, u32),
    /// `r++`/`r--` num registrador, com o valor descartado.
    IncReg(u32),
    DecReg(u32),
    // --- chamadas: pilha `[f this args...]`
    Call(u32),
    New(u32),
    /// `[f this array]`
    CallSpread,
    NewSpread,
    /// `[F]` → `[superclasse]` (o protótipo da função ativa).
    SuperParent,
    /// `[superclasse args...]` → `[resultado]` (constrói a superclasse).
    SuperCall(u32),
    SuperCallSpread,
    /// `[resultado]` → `[this]`: liga o `this` do frame.
    SuperBind,
    /// `[this F]` → `[this]`: inicializa os campos de `F`.
    SuperFields,
    /// Copia o `this` da ligação capturada (saltos, slot) para o frame, se o
    /// frame ainda não o tem (construtor derivado com arrows que usam `this`).
    SyncThis(u16, u16),
    Return,
    Throw,
    // --- literais
    NewObject,
    NewArray(u32),
    ArrayPush,
    ArrayHole,
    ArraySpread,
    DefineField(u32),
    DefineFieldComputed,
    /// Sítio e flags (`METHOD_*`).
    DefineMethod(u32, u8),
    DefineMethodComputed(u8),
    /// `[obj src]` → `[obj]` (espalhamento `{...src}`).
    CopyProps,
    SetProtoLit,
    /// `[src chaves]` → `[obj]` (resto de desestruturação de objeto).
    ObjectRest,
    TemplateObject(u32),
    // --- funções e classes
    Closure(u32),
    /// `[superclasse|Empty]` → `[F P]`
    CreateClass(u32),
    /// `[F chave valor]` → `[F]`; tipo `FIELD_*`.
    DefineClassField(u8),
    InitFields,
    /// `[f home]` → `[f]`
    SetHome,
    /// A função em execução (nome de expressão de função nomeada).
    Callee,
    This,
    NewTarget,
    // --- iteração
    /// `[obj]` → `[iter next]`
    GetIterator,
    /// Registradores `r` (iterador) e `r+1` (next) → `[valor done]`
    IterNext(u32),
    /// Usa `r+2` como flag de fim → `[valor]`
    IterStep(u32),
    IterRest(u32),
    IterClose(u32),
    /// Fecha o iterador ignorando erros (caminho de exceção).
    IterCloseQuiet(u32),
    ForInStart,
    ForInNext(u32),
    // --- exceções
    TryStart(u32),
    TryEnd,
    /// Lança erro: tipo (`ERR_*`) e mensagem (string).
    #[allow(dead_code)]
    ThrowError(u8, u32),
    // --- geradores e async
    /// Fim do prólogo de um gerador: cria o objeto gerador e suspende
    /// (1 = gerador assíncrono; 2 = topo de módulo, uma corrotina async).
    InitialYield(u8),
    /// Suspende entregando o topo. Ao retomar: `next` salta para o alvo com
    /// o valor recebido; `return` segue na instrução seguinte (sequência de
    /// retorno); `throw` lança no ponto.
    Yield(u32),
    Await,
    /// `yield*` síncrono: registradores `r` (iterador), `r+1` (next) e
    /// `r+2` (modo da retomada); o valor recebido está no topo. Seguido de
    /// `Jump(fim)` e da sequência de retorno.
    YieldDelegate(u32),
    /// `yield*` assíncrono, em três passos: chama o método do iterador,
    /// `Await`, e examina o resultado.
    AsyncDelegateCall(u32),
    AsyncDelegateStep(u32),
    /// `[obj]` → `[iter next]` (iterador assíncrono).
    GetAsyncIterator,
    /// Chama `next` do iterador em `r`/`r+1` → `[resultado]`.
    CallIterNext(u32),
    /// `[resultado]` → `[valor done]` (marca `r+2` quando acaba).
    IterResultUnpack(u32),
    /// Chama `return` do iterador em `r` se ainda aberto → `[resultado]`.
    AsyncCloseCall(u32),
    // --- diversos
    /// Regexp literal (índice em `Code::regexps`).
    RegExp(u32),
    /// `BigInt` literal (índice em `strs`).
    BigInt(u32),
    ImportMeta,
    /// `import(x)` → promise.
    DynamicImport,
    /// Lê uma ligação importada (índice em `ModuleInfo.imports`).
    GetImport(u32),
    // --- `with` e `eval` direto
    /// `[valor]` → `[]`: converte em objeto e empilha um ambiente de `with`
    /// (slot 0 = o objeto).
    EnterWith,
    /// Consulta de nome dentro de `with` (índice em `Code::withs`): se o
    /// objeto do `with` tem a propriedade (e `@@unscopables` não a esconde),
    /// empilha o objeto e salta para o caminho do objeto; senão segue para a
    /// resolução estática.
    WithHas(u32),
    /// `eval(...)` direto (índice em `Code::evals`), logo antes do
    /// `Call(argc)`: se o alvo é o `eval` intrínseco, roda o código no escopo
    /// do chamador e pula o `Call`; senão segue para a chamada comum.
    DirectEval(u32),
    /// Começo de um comando (índice em `Code::debug`): só existe no código
    /// compilado com o depurador ligado (`vm/debug.rs`).
    Debug(u32),
}

/// Consulta dinâmica de nome num `with` ([`Op::WithHas`]).
#[derive(Clone, Copy, Debug)]
pub(crate) struct WithRef {
    /// Saltos de ambiente até o ambiente do `with`.
    pub(crate) hops: u16,
    /// Sítio com a chave do nome.
    pub(crate) site: u32,
    /// Início do caminho do objeto.
    pub(crate) target: u32,
}

/// Sítio de `eval` direto ([`Op::DirectEval`]).
pub(crate) struct EvalSite {
    pub(crate) argc: u32,
    /// Cadeia estática de ambientes no ponto da chamada: o código avaliado
    /// resolve os nomes do chamador por ela.
    pub(crate) scope: Option<Arc<StaticScope>>,
    /// `var`/funções do código avaliado vão para o objeto global (código
    /// global não estrito); senão ficam locais ao `eval`.
    pub(crate) var_global: bool,
    /// O `this` do sítio é o de um construtor derivado.
    pub(crate) derived_this: bool,
}

pub(crate) const METHOD_ENUMERABLE: u8 = 1;
pub(crate) const METHOD_GETTER: u8 = 2;
pub(crate) const METHOD_SETTER: u8 = 4;

pub(crate) const PRIV_FIELD: u8 = 0;
pub(crate) const PRIV_METHOD: u8 = 1;
pub(crate) const PRIV_GETTER: u8 = 2;
pub(crate) const PRIV_SETTER: u8 = 3;

/// Campo público de instância.
pub(crate) const FIELD_PUBLIC: u8 = 10;

// 0 = TypeError (o padrão para qualquer outro código).
pub(crate) const ERR_SYNTAX: u8 = 1;
pub(crate) const ERR_REFERENCE: u8 = 2;

/// `Ic::holder` de um sítio que cria a propriedade: o objeto sem ela tem a
/// shape `shape` e passa a `holder_shape`.
pub(crate) const IC_ADD: u32 = u32::MAX - 1;

/// Cache inline de um acesso a propriedade.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Ic {
    /// Shape do receptor (0 = vazio/inválido).
    pub(crate) shape: u32,
    pub(crate) slot: u32,
    /// `u32::MAX` = propriedade própria; senão, o objeto dono (protótipo
    /// direto do receptor).
    pub(crate) holder: u32,
    pub(crate) holder_shape: u32,
    pub(crate) epoch: u32,
}

pub(crate) struct PropSite {
    pub(crate) key: Key,
    pub(crate) ic: Cell<Ic>,
}

/// Declarações de topo de um script (vão para o objeto global ou para o
/// ambiente léxico global).
#[derive(Default)]
pub(crate) struct GlobalDecls {
    pub(crate) vars: Vec<Key>,
    pub(crate) funcs: Vec<Key>,
    pub(crate) lexicals: Vec<(Key, bool)>,
    /// Declarações de `eval` (as propriedades criadas são configuráveis).
    pub(crate) from_eval: bool,
}

pub(crate) struct Code {
    pub(crate) ops: Vec<Op>,
    pub(crate) strs: Vec<StrRef>,
    pub(crate) nums: Vec<f64>,
    pub(crate) funcs: Vec<Rc<FuncInfo>>,
    pub(crate) sites: Vec<PropSite>,
    pub(crate) globals: Vec<GlobalDecls>,
    pub(crate) templates: Vec<(Vec<Option<StrRef>>, Vec<StrRef>)>,
    /// Regexps literais: padrão, flags e o programa compilado (cache).
    pub(crate) regexps: Vec<RegExpLit>,
    /// Registradores (parâmetros primeiro).
    pub(crate) n_regs: u32,
    pub(crate) n_params: u32,
    pub(crate) rest_reg: Option<u32>,
    pub(crate) args_reg: Option<u32>,
    pub(crate) strict: bool,
    /// Tabela pc → posição no fonte, compactada: pares (Δpc, Δposição) em
    /// varint (Δposição em zigzag). Só é lida para montar pilhas de erro.
    pub(crate) positions: Box<[u8]>,
    /// (pc da chamada, nome do alvo) para mensagens "x is not a function".
    pub(crate) call_names: Vec<(u32, u32)>,
    pub(crate) name: Atom,
    pub(crate) script: Rc<ScriptInfo>,
    /// Registro estático do módulo (só no código de topo de um módulo).
    pub(crate) module: Option<Rc<ModuleInfo>>,
    /// Consultas de `with` e sítios de `eval` direto (quase sempre vazios).
    pub(crate) withs: Vec<WithRef>,
    pub(crate) evals: Vec<EvalSite>,
    /// Comandos onde o depurador pode parar (vazio com ele desligado).
    pub(crate) debug: Vec<crate::vm::debug::DebugSite>,
}

/// Nome importado: um export do outro módulo ou o namespace inteiro.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ImportName {
    Name(Atom),
    Namespace,
}

/// Descrição estática de um módulo, produzida pelo compilador.
#[derive(Default, Debug)]
pub(crate) struct ModuleInfo {
    /// Especificadores pedidos (sem repetição), na ordem do fonte.
    pub(crate) requests: Vec<Arc<str>>,
    /// Ligações importadas: (pedido, nome). O índice é o de `GetImport`.
    pub(crate) imports: Vec<(u32, ImportName)>,
    /// (nome exportado, slot no ambiente do módulo).
    pub(crate) local_exports: Vec<(Atom, u32)>,
    /// (nome exportado, pedido, nome no outro módulo).
    pub(crate) indirect_exports: Vec<(Atom, u32, ImportName)>,
    /// `export * from` (pedidos).
    pub(crate) star_exports: Vec<u32>,
    /// Slots do ambiente do módulo.
    pub(crate) env_size: u32,
}

impl Code {
    /// Posição no fonte da instrução `pc`.
    pub(crate) fn pos_at(&self, pc: usize) -> u32 {
        let mut it = self.positions.iter().copied();
        let (mut cur_pc, mut cur_pos) = (0u64, 0i64);
        let mut best: Option<u32> = None;
        while let (Some(dpc), Some(dpos)) = (read_varint(&mut it), read_varint(&mut it)) {
            cur_pc += dpc;
            cur_pos += unzigzag(dpos);
            if cur_pc as usize > pc && best.is_some() {
                break;
            }
            best = Some(cur_pos as u32);
        }
        best.unwrap_or(0)
    }

    pub(crate) fn call_name_at(&self, pc: usize) -> Option<StrRef> {
        self.call_names
            .iter()
            .find(|&&(p, _)| p as usize == pc)
            .map(|&(_, s)| self.strs[s as usize])
    }

    /// Tamanho aproximado do bytecode e tabelas, em bytes.
    pub(crate) fn byte_size(&self) -> usize {
        self.ops.len() * std::mem::size_of::<Op>()
            + self.strs.len() * 4
            + self.nums.len() * 8
            + self.funcs.len() * 8
            + self.sites.len() * std::mem::size_of::<PropSite>()
            + self.positions.len()
    }
}

/// Regexp literal de um `Code`, compilada no primeiro uso.
pub(crate) struct RegExpLit {
    pub(crate) pattern: StrRef,
    pub(crate) flags: StrRef,
    pub(crate) prog: OnceCell<Rc<crate::regexp::Program>>,
}

/// Codifica a tabela de posições (ver [`Code::positions`]).
pub(crate) fn encode_positions(list: &[(u32, u32)]) -> Box<[u8]> {
    let mut out = Vec::with_capacity(list.len() * 3);
    let (mut pc, mut pos) = (0u32, 0i64);
    for &(p, s) in list {
        write_varint(&mut out, (p - pc) as u64);
        let d = s as i64 - pos;
        write_varint(&mut out, ((d << 1) ^ (d >> 63)) as u64);
        pc = p;
        pos = s as i64;
    }
    out.into_boxed_slice()
}

fn write_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn read_varint(it: &mut impl Iterator<Item = u8>) -> Option<u64> {
    let mut v = 0u64;
    let mut shift = 0;
    loop {
        let b = it.next()?;
        v |= ((b & 0x7F) as u64) << shift;
        if b & 0x80 == 0 {
            return Some(v);
        }
        shift += 7;
    }
}

fn unzigzag(v: u64) -> i64 {
    ((v >> 1) as i64) ^ -((v & 1) as i64)
}

/// Fonte de um script: nome do arquivo e texto (para linhas e `toString`).
pub(crate) struct ScriptInfo {
    pub(crate) name: String,
    pub(crate) source: Source,
    line_starts: OnceCell<Vec<u32>>,
    /// Índice do registro de módulo (`u32::MAX` = script clássico).
    pub(crate) module_id: std::cell::Cell<u32>,
    /// Nomes locais importados (módulos), na ordem de `ModuleInfo.imports`.
    pub(crate) imports: RefCell<Vec<Atom>>,
    /// Compilado com o depurador ligado.
    pub(crate) debug: Cell<bool>,
    /// Pontos de parada resolvidos: posição e condição (vazia = sempre).
    pub(crate) breaks: RefCell<Vec<(u32, Rc<str>)>>,
    /// Linha e posição de cada comando, calculadas sob demanda.
    pub(crate) stops: OnceCell<Rc<Vec<(u32, u32)>>>,
}

/// O texto de um script: da página, ou um que veio no executável.
#[derive(Clone)]
pub(crate) enum Source {
    Own(Rc<str>),
    Static(&'static str),
}

impl std::ops::Deref for Source {
    type Target = str;

    fn deref(&self) -> &str {
        match self {
            Source::Own(s) => s,
            Source::Static(s) => s,
        }
    }
}

impl From<Rc<str>> for Source {
    fn from(s: Rc<str>) -> Source {
        Source::Own(s)
    }
}

impl From<&'static str> for Source {
    fn from(s: &'static str) -> Source {
        Source::Static(s)
    }
}

impl ScriptInfo {
    pub(crate) fn new(name: &str, source: impl Into<Source>) -> ScriptInfo {
        ScriptInfo {
            name: name.to_string(),
            source: source.into(),
            line_starts: OnceCell::new(),
            module_id: std::cell::Cell::new(u32::MAX),
            imports: RefCell::new(Vec::new()),
            debug: Cell::new(false),
            breaks: RefCell::new(Vec::new()),
            stops: OnceCell::new(),
        }
    }

    /// Linha e coluna (a partir de 1) de um deslocamento em bytes.
    pub(crate) fn line_col(&self, pos: u32) -> (u32, u32) {
        let starts = self.line_starts.get_or_init(|| {
            let mut v = vec![0u32];
            for (i, b) in self.source.bytes().enumerate() {
                if b == b'\n' {
                    v.push(i as u32 + 1);
                }
            }
            v
        });
        let line = starts.partition_point(|&s| s <= pos).max(1);
        let ls = starts[line - 1] as usize;
        let end = (pos as usize).min(self.source.len());
        let col = self
            .source
            .get(ls..end)
            .map_or(end - ls, |s| s.chars().count());
        (line as u32, col as u32 + 1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BindKind {
    Var,
    Let,
    Const,
    /// Nome da própria função numa expressão nomeada: atribuição é ignorada
    /// (ou TypeError em modo estrito).
    FuncName,
}

pub(crate) struct StaticBinding {
    pub(crate) name: Atom,
    pub(crate) slot: u32,
    pub(crate) kind: BindKind,
}

/// Descrição em tempo de compilação de um ambiente em tempo de execução:
/// é o que uma função interna precisa para resolver nomes externos quando
/// for compilada (sob demanda) depois.
pub(crate) struct StaticScope {
    pub(crate) names: Vec<StaticBinding>,
    pub(crate) parent: Option<Arc<StaticScope>>,
    /// Ambiente de `with` (o slot 0 guarda o objeto; nomes são dinâmicos).
    pub(crate) is_with: bool,
    /// Posição de cada nome, montada na primeira busca: um pacote tem
    /// milhares no escopo de fora, e cada função interna procura neles.
    pub(crate) index: std::sync::OnceLock<HashMap<Atom, u32, FastBuild>>,
}

impl StaticScope {
    pub(crate) fn find(&self, name: &str) -> Option<&StaticBinding> {
        if self.names.len() <= 8 {
            return self.names.iter().find(|b| &*b.name == name);
        }
        let index = self.index.get_or_init(|| {
            let at = self.names.iter().enumerate();
            // De trás para a frente: vale o primeiro de um nome repetido.
            at.rev().map(|(i, b)| (b.name.clone(), i as u32)).collect()
        });
        index.get(name).map(|&i| &self.names[i as usize])
    }
}

/// Função ainda não necessariamente compilada.
pub(crate) struct FuncInfo {
    /// AST da função; liberada (`None`) assim que compilada para bytecode.
    pub(crate) ast: RefCell<Option<Arc<ast::Function>>>,
    pub(crate) flags: ast::FnFlags,
    pub(crate) script: Rc<ScriptInfo>,
    pub(crate) scope: Option<Arc<StaticScope>>,
    pub(crate) name: Atom,
    /// `name` internado e fixo, criado na primeira closure: as closures da
    /// mesma função compartilham a string do `name`.
    pub(crate) name_str: Cell<Option<StrRef>>,
    pub(crate) code: RefCell<Option<Rc<Code>>>,
    /// Bytecode que veio pronto no executável, lido na primeira chamada.
    pub(crate) ready: Option<Ready>,
    /// `length` da função: parâmetros antes do primeiro com padrão.
    pub(crate) length: u32,
    /// Intervalo do fonte para `toString` (classes usam o da classe).
    pub(crate) src_range: (u32, u32),
}

/// Onde está o código de uma função num bytecode já pronto.
pub(crate) struct Ready {
    pub(crate) blob: Blob,
    pub(crate) at: usize,
}

/// Bytecode pronto: do executável ou guardado de outra visita.
#[derive(Clone)]
pub(crate) enum Blob {
    Static(&'static [u8]),
    Shared(Rc<Vec<u8>>),
}

impl std::ops::Deref for Blob {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Blob::Static(b) => b,
            Blob::Shared(b) => b,
        }
    }
}

pub(crate) const CMP_LT: u8 = 0;
pub(crate) const CMP_GT: u8 = 1;
pub(crate) const CMP_LE: u8 = 2;
pub(crate) const CMP_GE: u8 = 3;
pub(crate) const CMP_STRICT_EQ: u8 = 4;
pub(crate) const CMP_STRICT_NE: u8 = 5;
pub(crate) const CMP_EQ: u8 = 6;
pub(crate) const CMP_NE: u8 = 7;

/// Código `CMP_*` de um operador de comparação.
pub(crate) fn cmp_code(op: Op) -> Option<u8> {
    Some(match op {
        Op::Lt => CMP_LT,
        Op::Gt => CMP_GT,
        Op::Le => CMP_LE,
        Op::Ge => CMP_GE,
        Op::StrictEq => CMP_STRICT_EQ,
        Op::StrictNe => CMP_STRICT_NE,
        Op::Eq => CMP_EQ,
        Op::Ne => CMP_NE,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_names_are_found_by_the_first_one() {
        for n in [3, 8, 9, 500] {
            let name = |i: u32| Atom::from(format!("v{}", i % (n - 1)));
            let names = (0..n).map(|i| StaticBinding {
                name: name(i),
                slot: i,
                kind: BindKind::Let,
            });
            let s = StaticScope {
                names: names.collect(),
                parent: None,
                is_with: false,
                index: Default::default(),
            };
            for i in 0..n - 1 {
                assert_eq!(s.find(&name(i)).map(|b| b.slot), Some(i), "{n}");
            }
            assert!(s.find("w").is_none());
        }
    }

    #[test]
    fn instrucao_cabe_em_8_bytes() {
        assert!(std::mem::size_of::<Op>() <= 8);
    }

    #[test]
    fn tabela_de_posicoes() {
        let list = [(0, 10), (3, 5), (4, 300), (9, 299)];
        let positions = encode_positions(&list);
        let pos_at = |pc: usize| {
            let mut it = positions.iter().copied();
            let (mut cur_pc, mut cur_pos) = (0u64, 0i64);
            let mut best = None;
            while let (Some(a), Some(b)) = (read_varint(&mut it), read_varint(&mut it)) {
                cur_pc += a;
                cur_pos += unzigzag(b);
                if cur_pc as usize > pc && best.is_some() {
                    break;
                }
                best = Some(cur_pos as u32);
            }
            best.unwrap_or(0)
        };
        assert_eq!(pos_at(0), 10);
        assert_eq!(pos_at(2), 10);
        assert_eq!(pos_at(3), 5);
        assert_eq!(pos_at(5), 300);
        assert_eq!(pos_at(100), 299);
    }
}
