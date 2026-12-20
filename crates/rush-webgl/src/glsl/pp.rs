//! Pré-processador do GLSL ES (§3.4 das duas versões).
//!
//! `#define` (objeto e função, com `##` no 3.00), `#undef`, `#if`/`#ifdef`/
//! `#ifndef`/`#elif`/`#else`/`#endif` com `defined`, `#error`, `#pragma`,
//! `#extension`, `#version` e `#line`. A expansão segue o algoritmo do cpp
//! com conjuntos de ocultação por token (um macro não se expande dentro da
//! própria expansão), e o texto entre diretivas é expandido com a tabela de
//! macros daquele ponto.

use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use super::lex::{Tok, Token, P};

#[derive(Clone, Debug)]
struct Macro {
    params: Option<Vec<Rc<str>>>,
    body: Vec<Token>,
    builtin: bool,
}

/// Comportamento pedido num `#extension`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtBehavior {
    Require,
    Enable,
    Warn,
    Disable,
}

/// Resultado do pré-processamento.
#[derive(Debug, Default)]
pub struct PpOut {
    pub tokens: Vec<Token>,
    /// 100 ou 300.
    pub version: u32,
    /// Extensões ligadas por `#extension` (nome → comportamento).
    pub extensions: Vec<(String, ExtBehavior)>,
    pub warnings: Vec<String>,
}

/// Opções vindas do contexto: estágio e extensões disponíveis.
pub struct PpOptions<'a> {
    pub fragment: bool,
    /// Extensões de shader que o contexto habilitou (`GL_OES_standard_derivatives`...).
    pub extensions: &'a [&'a str],
}

type Hide = Rc<Vec<Rc<str>>>;

struct Pp<'a> {
    macros: HashMap<Rc<str>, Macro>,
    opts: &'a PpOptions<'a>,
    out: PpOut,
    line_delta: i64,
}

fn err(line: u32, msg: impl Into<String>) -> (u32, String) {
    (line, msg.into())
}

/// Pré-processa os tokens de [`super::lex::lex`].
pub fn preprocess(toks: Vec<Token>, opts: &PpOptions) -> Result<PpOut, (u32, String)> {
    let mut pp = Pp {
        macros: HashMap::new(),
        opts,
        out: PpOut {
            version: 100,
            ..PpOut::default()
        },
        line_delta: 0,
    };
    // Linhas: tokens até cada `Newline`.
    let mut lines: Vec<Vec<Token>> = Vec::new();
    let mut cur = Vec::new();
    for t in toks {
        if t.tok == Tok::Newline {
            lines.push(std::mem::take(&mut cur));
        } else {
            cur.push(t);
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    // `#version` só vale antes de qualquer outro token.
    for l in lines.iter() {
        if l.is_empty() {
            continue;
        }
        if l[0].is(P::Hash)
            && l.get(1)
                .and_then(|t| t.ident())
                .is_some_and(|s| &**s == "version")
        {
            let v = match l.get(2).map(|t| &t.tok) {
                Some(Tok::Int(v, false)) => *v as u32,
                _ => return Err(err(l[0].line, "'#version' : invalid version number")),
            };
            match v {
                100 => {
                    if l.len() != 3 {
                        return Err(err(
                            l[0].line,
                            "'#version' : unexpected tokens following #version",
                        ));
                    }
                }
                300 => {
                    if l.len() != 4 || l[3].ident().map(|s| &**s) != Some("es") {
                        return Err(err(
                            l[0].line,
                            "'#version' : invalid version profile (expected 'es')",
                        ));
                    }
                }
                _ => {
                    return Err(err(
                        l[0].line,
                        format!("'{v}' : version number not supported"),
                    ))
                }
            }
            pp.out.version = v;
            break;
        }
        break;
    }
    pp.predefine();
    // Pilha de condicionais: (ativo agora, já houve ramo verdadeiro, viu #else).
    let mut conds: Vec<(bool, bool, bool)> = Vec::new();
    let mut pending: Vec<Token> = Vec::new();
    let mut version_seen = false;
    for l in lines {
        if l.is_empty() {
            continue;
        }
        let active = conds.iter().all(|c| c.0);
        if !l[0].is(P::Hash) {
            if active {
                pending.extend(l);
            }
            continue;
        }
        let line = l[0].line;
        let name = match l.get(1) {
            None => continue, // `#` sozinho: diretiva nula.
            Some(t) => match t.ident() {
                Some(s) => s.clone(),
                None => {
                    if active {
                        return Err(err(line, format!("'{}' : invalid directive", t.text())));
                    }
                    continue;
                }
            },
        };
        let args = &l[2..];
        match &*name {
            "if" | "ifdef" | "ifndef" => {
                if !active {
                    conds.push((false, true, false));
                    continue;
                }
                let v = match &*name {
                    "if" => pp.eval_if(args, line)? != 0,
                    _ => {
                        let id = match args {
                            [t] => t.ident().cloned().ok_or_else(|| {
                                err(line, format!("'{name}' : invalid identifier"))
                            })?,
                            [] => return Err(err(line, format!("'#{name}' : missing identifier"))),
                            _ => {
                                return Err(err(
                                    line,
                                    format!("'#{name}' : unexpected tokens following directive"),
                                ))
                            }
                        };
                        let d = pp.macros.contains_key(&id);
                        if &*name == "ifdef" {
                            d
                        } else {
                            !d
                        }
                    }
                };
                conds.push((v, v, false));
            }
            "elif" => {
                let parent_active = conds.len() < 2 || conds[..conds.len() - 1].iter().all(|c| c.0);
                let Some(top) = conds.last().copied() else {
                    return Err(err(line, "'#elif' : unexpected #elif"));
                };
                if top.2 {
                    return Err(err(line, "'#elif' : #elif after #else"));
                }
                if top.1 || !parent_active {
                    conds.last_mut().unwrap().0 = false;
                } else {
                    let v = pp.eval_if(args, line)? != 0;
                    *conds.last_mut().unwrap() = (v, v, false);
                }
            }
            "else" => {
                let parent_active = conds.len() < 2 || conds[..conds.len() - 1].iter().all(|c| c.0);
                let Some(top) = conds.last_mut() else {
                    return Err(err(line, "'#else' : unexpected #else"));
                };
                if top.2 {
                    return Err(err(line, "'#else' : #else after #else"));
                }
                if !args.is_empty() && parent_active {
                    return Err(err(line, "'#else' : unexpected tokens following directive"));
                }
                top.0 = !top.1 && parent_active;
                top.1 = true;
                top.2 = true;
            }
            "endif" => {
                if conds.pop().is_none() {
                    return Err(err(line, "'#endif' : unexpected #endif"));
                }
            }
            _ if !active => {}
            "define" => {
                pp.flush(&mut pending)?;
                pp.define(args, line)?;
            }
            "undef" => {
                pp.flush(&mut pending)?;
                let id = match args {
                    [t] => t
                        .ident()
                        .cloned()
                        .ok_or_else(|| err(line, "'#undef' : invalid identifier"))?,
                    _ => return Err(err(line, "'#undef' : unexpected tokens")),
                };
                if pp.macros.get(&id).is_some_and(|m| m.builtin) || id.starts_with("GL_") {
                    return Err(err(
                        line,
                        format!("'{id}' : can't undefine predefined macro"),
                    ));
                }
                pp.macros.remove(&id);
            }
            "error" => {
                let msg: Vec<String> = args.iter().map(Token::text).collect();
                return Err(err(line, format!("'#error' : {}", msg.join(" "))));
            }
            "pragma" => {}
            "extension" => {
                pp.flush(&mut pending)?;
                pp.extension(args, line)?;
            }
            "version" => {
                if version_seen || !pending.is_empty() {
                    return Err(err(line, "'#version' : #version directive must occur before anything else, except for comments and white space"));
                }
                version_seen = true;
            }
            "line" => {
                pp.flush(&mut pending)?;
                let ex = pp.expand(args.to_vec(), line)?;
                match ex.first().map(|t| &t.tok) {
                    Some(Tok::Int(v, _)) => {
                        // A linha seguinte passa a ser `v`.
                        pp.line_delta = *v as i64 - (line as i64 + 1);
                    }
                    _ => return Err(err(line, "'#line' : invalid line number")),
                }
            }
            _ => return Err(err(line, format!("'{name}' : invalid directive name"))),
        }
        if &*name != "version" {
            version_seen = true;
        }
    }
    if !conds.is_empty() {
        let l = pending.last().map_or(0, |t| t.line);
        return Err(err(l, "'' : missing #endif"));
    }
    pp.flush(&mut pending)?;
    Ok(pp.out)
}

impl Pp<'_> {
    fn predefine(&mut self) {
        let mut def = |name: &str, v: u64| {
            self.macros.insert(
                name.into(),
                Macro {
                    params: None,
                    body: vec![Token {
                        tok: Tok::Int(v, false),
                        line: 0,
                    }],
                    builtin: true,
                },
            );
        };
        def("GL_ES", 1);
        def("__VERSION__", self.out.version as u64);
        def("__FILE__", 0);
        def("__LINE__", 0);
        if self.opts.fragment {
            def("GL_FRAGMENT_PRECISION_HIGH", 1);
        }
        for e in self.opts.extensions {
            def(e, 1);
        }
    }

    fn define(&mut self, args: &[Token], line: u32) -> Result<(), (u32, String)> {
        let Some(name) = args.first().and_then(|t| t.ident()).cloned() else {
            return Err(err(line, "'#define' : invalid macro name"));
        };
        if name.starts_with("GL_") {
            return Err(err(
                line,
                format!("'{name}' : macro names beginning with \"GL_\" can't be defined"),
            ));
        }
        if matches!(
            &*name,
            "defined" | "__LINE__" | "__FILE__" | "__VERSION__" | "GL_ES"
        ) {
            return Err(err(
                line,
                format!("'{name}' : predefined macro names can't be redefined"),
            ));
        }
        // Função só se `(` vier colado ao nome (mesma coluna não é
        // rastreada; o GLSL na prática escreve `f(x)` colado).
        let mut rest = &args[1..];
        let mut params = None;
        if rest.first().is_some_and(|t| t.is(P::LParen)) && fn_like_adjacent(args) {
            let mut ps = Vec::new();
            rest = &rest[1..];
            loop {
                match rest.first() {
                    Some(t) if t.is(P::RParen) && ps.is_empty() => {
                        rest = &rest[1..];
                        break;
                    }
                    Some(t) => {
                        let p = t
                            .ident()
                            .cloned()
                            .ok_or_else(|| err(line, "'#define' : invalid macro parameter"))?;
                        if ps.contains(&p) {
                            return Err(err(
                                line,
                                format!("'{p}' : duplicate macro parameter name"),
                            ));
                        }
                        ps.push(p);
                        match rest.get(1) {
                            Some(t) if t.is(P::Comma) => rest = &rest[2..],
                            Some(t) if t.is(P::RParen) => {
                                rest = &rest[2..];
                                break;
                            }
                            _ => {
                                return Err(err(
                                    line,
                                    "'#define' : missing ')' in macro parameter list",
                                ))
                            }
                        }
                    }
                    None => {
                        return Err(err(line, "'#define' : missing ')' in macro parameter list"))
                    }
                }
            }
            params = Some(ps);
        }
        let m = Macro {
            params,
            body: rest.to_vec(),
            builtin: false,
        };
        if let Some(old) = self.macros.get(&name) {
            let same = old.params == m.params
                && old.body.len() == m.body.len()
                && old.body.iter().zip(&m.body).all(|(a, b)| a.tok == b.tok);
            if !same || old.builtin {
                return Err(err(line, format!("'{name}' : Macro redefined")));
            }
        }
        self.macros.insert(name, m);
        Ok(())
    }

    fn extension(&mut self, args: &[Token], line: u32) -> Result<(), (u32, String)> {
        let (name, beh) = match args {
            [n, c, b] if c.is(P::Colon) => (
                n.ident()
                    .cloned()
                    .ok_or_else(|| err(line, "'#extension' : invalid extension name"))?,
                b.ident()
                    .cloned()
                    .ok_or_else(|| err(line, "'#extension' : invalid behavior"))?,
            ),
            _ => return Err(err(line, "'#extension' : invalid extension directive")),
        };
        let beh = match &*beh {
            "require" => ExtBehavior::Require,
            "enable" => ExtBehavior::Enable,
            "warn" => ExtBehavior::Warn,
            "disable" => ExtBehavior::Disable,
            _ => return Err(err(line, format!("'{beh}' : invalid extension behavior"))),
        };
        if &*name == "all" {
            if matches!(beh, ExtBehavior::Require | ExtBehavior::Enable) {
                return Err(err(
                    line,
                    "'all' : extension 'all' cannot have 'require' or 'enable' behavior",
                ));
            }
            return Ok(());
        }
        let known = self.opts.extensions.iter().any(|e| *e == &*name);
        if !known {
            if beh == ExtBehavior::Require {
                return Err(err(line, format!("'{name}' : extension is not supported")));
            }
            self.out.warnings.push(format!(
                "WARNING: 0:{line}: '{name}' : extension is not supported"
            ));
            return Ok(());
        }
        self.out.extensions.retain(|(n, _)| n != &*name);
        self.out.extensions.push((name.to_string(), beh));
        Ok(())
    }

    /// Expande o texto acumulado e manda para a saída.
    fn flush(&mut self, pending: &mut Vec<Token>) -> Result<(), (u32, String)> {
        if pending.is_empty() {
            return Ok(());
        }
        let line = pending[0].line;
        let toks = std::mem::take(pending);
        let mut ex = self.expand(toks, line)?;
        if self.line_delta != 0 {
            for t in &mut ex {
                t.line = (t.line as i64 + self.line_delta).max(1) as u32;
            }
        }
        self.out.tokens.extend(ex);
        Ok(())
    }

    fn expand(&self, toks: Vec<Token>, line: u32) -> Result<Vec<Token>, (u32, String)> {
        let empty: Hide = Rc::new(Vec::new());
        let input: VecDeque<(Token, Hide)> = toks.into_iter().map(|t| (t, empty.clone())).collect();
        self.expand_deque(input, line, 0)
    }

    fn expand_deque(
        &self,
        mut input: VecDeque<(Token, Hide)>,
        line: u32,
        depth: u32,
    ) -> Result<Vec<Token>, (u32, String)> {
        if depth > 64 {
            return Err(err(line, "'' : macro expansion too deep"));
        }
        let mut out = Vec::new();
        let mut steps = 0u32;
        while let Some((t, hs)) = input.pop_front() {
            steps += 1;
            if steps > 200_000 {
                return Err(err(t.line, "'' : macro expansion too long"));
            }
            let Some(name) = t.ident().cloned() else {
                out.push(t);
                continue;
            };
            let Some(m) = self.macros.get(&name) else {
                out.push(t);
                continue;
            };
            if hs.contains(&name) {
                out.push(t);
                continue;
            }
            let mut nhs = (*hs).clone();
            nhs.push(name.clone());
            let nhs: Hide = Rc::new(nhs);
            if &*name == "__LINE__" {
                out.push(Token {
                    tok: Tok::Int(t.line as u64, false),
                    line: t.line,
                });
                continue;
            }
            match &m.params {
                None => {
                    for b in m.body.iter().rev() {
                        let mut b = b.clone();
                        b.line = t.line;
                        input.push_front((b, nhs.clone()));
                    }
                    paste(&mut input);
                }
                Some(params) => {
                    if !input.front().is_some_and(|(n, _)| n.is(P::LParen)) {
                        out.push(t);
                        continue;
                    }
                    input.pop_front();
                    // Argumentos: separados por vírgulas no nível zero.
                    let mut args: Vec<Vec<Token>> = vec![Vec::new()];
                    let mut level = 0;
                    loop {
                        let Some((a, _)) = input.pop_front() else {
                            return Err(err(t.line, format!("'{name}' : EOF in macro")));
                        };
                        if a.is(P::LParen) {
                            level += 1;
                        } else if a.is(P::RParen) {
                            if level == 0 {
                                break;
                            }
                            level -= 1;
                        } else if a.is(P::Comma) && level == 0 {
                            args.push(Vec::new());
                            continue;
                        }
                        args.last_mut().unwrap().push(a);
                    }
                    if params.is_empty() && args.len() == 1 && args[0].is_empty() {
                        args.clear();
                    }
                    if args.len() != params.len() {
                        return Err(err(
                            t.line,
                            format!(
                                "'{name}' : macro has {} arguments, but {} were given",
                                params.len(),
                                args.len()
                            ),
                        ));
                    }
                    // Argumentos expandidos isoladamente (exceto junto de `##`).
                    let mut expanded = Vec::with_capacity(args.len());
                    for a in &args {
                        let dq = a.iter().map(|x| (x.clone(), hs.clone())).collect();
                        expanded.push(self.expand_deque(dq, line, depth + 1)?);
                    }
                    let mut body: Vec<(Token, Hide)> = Vec::new();
                    for (bi, b) in m.body.iter().enumerate() {
                        let near_paste = m.body.get(bi + 1).is_some_and(|x| x.is(P::HashHash))
                            || (bi > 0 && m.body[bi - 1].is(P::HashHash));
                        if let Some(pi) =
                            b.ident().and_then(|id| params.iter().position(|p| p == id))
                        {
                            let src = if near_paste { &args[pi] } else { &expanded[pi] };
                            for x in src {
                                let mut x = x.clone();
                                x.line = t.line;
                                body.push((x, nhs.clone()));
                            }
                            continue;
                        }
                        let mut b = b.clone();
                        b.line = t.line;
                        body.push((b, nhs.clone()));
                    }
                    let mut bd: VecDeque<_> = body.into();
                    paste(&mut bd);
                    for x in bd.into_iter().rev() {
                        input.push_front(x);
                    }
                }
            }
        }
        Ok(out)
    }

    /// Valor de uma expressão de `#if`/`#elif`.
    fn eval_if(&self, args: &[Token], line: u32) -> Result<i64, (u32, String)> {
        // `defined X` e `defined(X)` antes da expansão.
        let mut pre = Vec::new();
        let mut i = 0;
        while i < args.len() {
            if args[i].ident().is_some_and(|s| &**s == "defined") {
                let (id, n) = if args.get(i + 1).is_some_and(|t| t.is(P::LParen)) {
                    match (args.get(i + 2), args.get(i + 3)) {
                        (Some(id), Some(c)) if c.is(P::RParen) => (id.ident().cloned(), 4),
                        _ => (None, 0),
                    }
                } else {
                    (args.get(i + 1).and_then(|t| t.ident()).cloned(), 2)
                };
                let Some(id) = id else {
                    return Err(err(line, "'defined' : invalid use of 'defined'"));
                };
                pre.push(Token {
                    tok: Tok::Int(self.macros.contains_key(&id) as u64, false),
                    line,
                });
                i += n;
                continue;
            }
            pre.push(args[i].clone());
            i += 1;
        }
        let ex = self.expand(pre, line)?;
        if ex.is_empty() {
            return Err(err(line, "'#if' : missing expression"));
        }
        let mut p = IfExpr { t: &ex, i: 0, line };
        let v = p.expr(0)?;
        if p.i != ex.len() {
            return Err(err(
                line,
                format!(
                    "'{}' : unexpected token in preprocessor expression",
                    ex[p.i].text()
                ),
            ));
        }
        Ok(v)
    }
}

/// `f(x)` com `(` logo após o nome: o léxico não guarda colunas, então
/// consideramos função sempre que `(` vem em seguida (o uso comum).
fn fn_like_adjacent(_args: &[Token]) -> bool {
    true
}

/// Resolve `a ## b` colando o texto dos dois tokens.
fn paste(toks: &mut VecDeque<(Token, Hide)>) {
    let mut i = 1;
    while i + 1 < toks.len() {
        if toks[i].0.is(P::HashHash) {
            let a = toks[i - 1].0.text();
            let b = toks[i + 1].0.text();
            let joined = format!("{a}{b}");
            if let Ok(mut lx) = super::lex::lex(&joined) {
                lx.retain(|t| t.tok != Tok::Newline);
                if lx.len() == 1 {
                    let mut t = lx.remove(0);
                    t.line = toks[i - 1].0.line;
                    let hs = toks[i - 1].1.clone();
                    toks.remove(i + 1);
                    toks.remove(i);
                    toks[i - 1] = (t, hs);
                    continue;
                }
            }
            i += 1;
        } else {
            i += 1;
        }
    }
}

struct IfExpr<'a> {
    t: &'a [Token],
    i: usize,
    line: u32,
}

impl IfExpr<'_> {
    fn peek(&self) -> Option<&Tok> {
        self.t.get(self.i).map(|t| &t.tok)
    }

    fn prec(p: P) -> Option<u8> {
        Some(match p {
            P::OrOr => 1,
            P::AndAnd => 2,
            P::Pipe => 3,
            P::Caret => 4,
            P::Amp => 5,
            P::EqEq | P::Ne => 6,
            P::Lt | P::Gt | P::Le | P::Ge => 7,
            P::Shl | P::Shr => 8,
            P::Plus | P::Minus => 9,
            P::Star | P::Slash | P::Percent => 10,
            _ => return None,
        })
    }

    fn expr(&mut self, min: u8) -> Result<i64, (u32, String)> {
        let mut lhs = self.unary()?;
        while let Some(Tok::Punct(p)) = self.peek().cloned() {
            let Some(pr) = Self::prec(p) else { break };
            if pr <= min {
                break;
            }
            self.i += 1;
            let rhs = self.expr(pr)?;
            lhs = match p {
                P::OrOr => ((lhs != 0) || (rhs != 0)) as i64,
                P::AndAnd => ((lhs != 0) && (rhs != 0)) as i64,
                P::Pipe => lhs | rhs,
                P::Caret => lhs ^ rhs,
                P::Amp => lhs & rhs,
                P::EqEq => (lhs == rhs) as i64,
                P::Ne => (lhs != rhs) as i64,
                P::Lt => (lhs < rhs) as i64,
                P::Gt => (lhs > rhs) as i64,
                P::Le => (lhs <= rhs) as i64,
                P::Ge => (lhs >= rhs) as i64,
                P::Shl => lhs.wrapping_shl(rhs as u32),
                P::Shr => lhs.wrapping_shr(rhs as u32),
                P::Plus => lhs.wrapping_add(rhs),
                P::Minus => lhs.wrapping_sub(rhs),
                P::Star => lhs.wrapping_mul(rhs),
                P::Slash | P::Percent => {
                    if rhs == 0 {
                        return Err(err(
                            self.line,
                            "'#if' : division by 0 in preprocessor directive",
                        ));
                    }
                    if p == P::Slash {
                        lhs.wrapping_div(rhs)
                    } else {
                        lhs.wrapping_rem(rhs)
                    }
                }
                _ => unreachable!(),
            };
        }
        Ok(lhs)
    }

    fn unary(&mut self) -> Result<i64, (u32, String)> {
        match self.peek().cloned() {
            Some(Tok::Int(v, _)) => {
                self.i += 1;
                Ok(v as i64)
            }
            Some(Tok::Punct(P::LParen)) => {
                self.i += 1;
                let v = self.expr(0)?;
                if self.peek() != Some(&Tok::Punct(P::RParen)) {
                    return Err(err(self.line, "'#if' : missing ')'"));
                }
                self.i += 1;
                Ok(v)
            }
            Some(Tok::Punct(P::Minus)) => {
                self.i += 1;
                Ok(self.unary()?.wrapping_neg())
            }
            Some(Tok::Punct(P::Plus)) => {
                self.i += 1;
                self.unary()
            }
            Some(Tok::Punct(P::Not)) => {
                self.i += 1;
                Ok((self.unary()? == 0) as i64)
            }
            Some(Tok::Punct(P::Tilde)) => {
                self.i += 1;
                Ok(!self.unary()?)
            }
            Some(Tok::Ident(s)) => Err(err(
                self.line,
                format!("'{s}' : undefined identifier in preprocessor expression"),
            )),
            Some(t) => Err(err(
                self.line,
                format!(
                    "'{}' : invalid preprocessor expression",
                    Token { tok: t, line: 0 }.text()
                ),
            )),
            None => Err(err(self.line, "'#if' : missing expression")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::lex::lex;
    use super::*;

    fn run(src: &str) -> Result<String, String> {
        let opts = PpOptions {
            fragment: true,
            extensions: &["GL_OES_standard_derivatives"],
        };
        let o = preprocess(lex(src).map_err(|e| e.1)?, &opts).map_err(|e| e.1)?;
        Ok(o.tokens
            .iter()
            .map(Token::text)
            .collect::<Vec<_>>()
            .join(" "))
    }

    #[test]
    fn defines_and_conditionals() {
        assert_eq!(run("#define A 3\nint x = A;").unwrap(), "int x = 3 ;");
        assert_eq!(
            run("#define F(a,b) (a*b)\nF(1,F(2,3))").unwrap(),
            "( 1 * ( 2 * 3 ) )"
        );
        assert_eq!(
            run("#if defined(GL_ES) && __VERSION__ == 100\na\n#elif 1\nb\n#else\nc\n#endif")
                .unwrap(),
            "a"
        );
        assert_eq!(run("#ifdef X\na\n#else\nb\n#endif").unwrap(), "b");
        assert_eq!(run("#define X\n#ifndef X\na\n#endif\nz").unwrap(), "z");
        assert_eq!(run("#define A A\nA").unwrap(), "A");
        assert_eq!(run("#if 0\n#error nao\n#endif\nok").unwrap(), "ok");
        assert!(run("#error falhou").is_err());
        assert!(run("#if 1\na").is_err());
        assert!(run("#define GL_X 1").is_err());
        assert!(run("#if FOO\n#endif").is_err());
        assert_eq!(
            run("#if GL_OES_standard_derivatives\nd\n#endif").unwrap(),
            "d"
        );
    }

    #[test]
    fn version_rules() {
        let opts = PpOptions {
            fragment: false,
            extensions: &[],
        };
        let o = preprocess(lex("// c\n#version 300 es\nint x;").unwrap(), &opts).unwrap();
        assert_eq!(o.version, 300);
        assert!(preprocess(lex("int y;\n#version 300 es\n").unwrap(), &opts).is_err());
        let o = preprocess(
            lex("#extension GL_OES_standard_derivatives : enable\n").unwrap(),
            &opts,
        )
        .unwrap();
        assert!(o.extensions.is_empty());
        assert_eq!(o.warnings.len(), 1);
    }
}
