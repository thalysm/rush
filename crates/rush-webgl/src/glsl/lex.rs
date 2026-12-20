//! Léxico do GLSL ES 1.00 e 3.00 (e do pré-processador).
//!
//! Produz os tokens de uma vez, com o número da linha e as quebras de
//! linha (o pré-processador trabalha por linha). Comentários viram espaço;
//! `\` seguido de quebra de linha junta as linhas (GLSL ES 3.00; aceito
//! também no 1.00, como o ANGLE).

use std::rc::Rc;

/// Pontuação e operadores.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum P {
    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    Dot,
    Comma,
    Semi,
    Colon,
    Question,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Inc,
    Dec,
    Assign,
    AddAssign,
    SubAssign,
    MulAssign,
    DivAssign,
    ModAssign,
    ShlAssign,
    ShrAssign,
    AndAssign,
    XorAssign,
    OrAssign,
    Lt,
    Gt,
    Le,
    Ge,
    EqEq,
    Ne,
    AndAnd,
    OrOr,
    XorXor,
    Not,
    Tilde,
    Amp,
    Pipe,
    Caret,
    Shl,
    Shr,
    Hash,
    HashHash,
}

impl P {
    pub fn text(self) -> &'static str {
        use P::*;
        match self {
            LParen => "(",
            RParen => ")",
            LBracket => "[",
            RBracket => "]",
            LBrace => "{",
            RBrace => "}",
            Dot => ".",
            Comma => ",",
            Semi => ";",
            Colon => ":",
            Question => "?",
            Plus => "+",
            Minus => "-",
            Star => "*",
            Slash => "/",
            Percent => "%",
            Inc => "++",
            Dec => "--",
            Assign => "=",
            AddAssign => "+=",
            SubAssign => "-=",
            MulAssign => "*=",
            DivAssign => "/=",
            ModAssign => "%=",
            ShlAssign => "<<=",
            ShrAssign => ">>=",
            AndAssign => "&=",
            XorAssign => "^=",
            OrAssign => "|=",
            Lt => "<",
            Gt => ">",
            Le => "<=",
            Ge => ">=",
            EqEq => "==",
            Ne => "!=",
            AndAnd => "&&",
            OrOr => "||",
            XorXor => "^^",
            Not => "!",
            Tilde => "~",
            Amp => "&",
            Pipe => "|",
            Caret => "^",
            Shl => "<<",
            Shr => ">>",
            Hash => "#",
            HashHash => "##",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Ident(Rc<str>),
    /// Inteiro (valor, sufixo `u`).
    Int(u64, bool),
    Float(f32),
    Punct(P),
    Newline,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub tok: Tok,
    pub line: u32,
}

impl Token {
    pub fn text(&self) -> String {
        match &self.tok {
            Tok::Ident(s) => s.to_string(),
            Tok::Int(v, u) => format!("{v}{}", if *u { "u" } else { "" }),
            Tok::Float(f) => format!("{f:?}"),
            Tok::Punct(p) => p.text().to_string(),
            Tok::Newline => "\\n".into(),
        }
    }

    pub fn is(&self, p: P) -> bool {
        self.tok == Tok::Punct(p)
    }

    pub fn ident(&self) -> Option<&Rc<str>> {
        match &self.tok {
            Tok::Ident(s) => Some(s),
            _ => None,
        }
    }
}

/// Caracteres válidos fora de comentários (GLSL ES 3.00 §3.1).
fn valid_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(
            c,
            '_' | '.'
                | '+'
                | '-'
                | '/'
                | '*'
                | '%'
                | '<'
                | '>'
                | '['
                | ']'
                | '('
                | ')'
                | '{'
                | '}'
                | '^'
                | '|'
                | '&'
                | '~'
                | '='
                | '!'
                | ':'
                | ';'
                | ','
                | '?'
                | '#'
                | ' '
                | '\t'
                | '\n'
                | '\r'
                | '\x0b'
                | '\x0c'
        )
}

/// Separa `src` em tokens. Erro: (linha, mensagem).
pub fn lex(src: &str) -> Result<Vec<Token>, (u32, String)> {
    // Junta linhas terminadas em `\`, mas conta as linhas originais: a
    // quebra some e a linha seguinte continua com o número da primeira.
    let chars: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    let mut line = 1u32;
    let n = chars.len();
    let at = |i: usize| if i < n { chars[i] } else { '\0' };
    while i < n {
        let c = chars[i];
        // Continuação de linha.
        if c == '\\' {
            if at(i + 1) == '\n' {
                i += 2;
                line += 1;
                continue;
            }
            if at(i + 1) == '\r' && at(i + 2) == '\n' {
                i += 3;
                line += 1;
                continue;
            }
            return Err((line, "'\\' : invalid character".into()));
        }
        if c == '\n' {
            out.push(Token {
                tok: Tok::Newline,
                line,
            });
            line += 1;
            i += 1;
            continue;
        }
        if c == '\r' {
            // `\r\n` conta uma vez; `\r` sozinho também é quebra.
            if at(i + 1) != '\n' {
                out.push(Token {
                    tok: Tok::Newline,
                    line,
                });
                line += 1;
            }
            i += 1;
            continue;
        }
        if c == ' ' || c == '\t' || c == '\x0b' || c == '\x0c' {
            i += 1;
            continue;
        }
        if c == '/' && at(i + 1) == '/' {
            i += 2;
            while i < n && chars[i] != '\n' {
                // `\` no fim de um comentário de linha também continua.
                if chars[i] == '\\' && at(i + 1) == '\n' {
                    i += 1;
                    line += 1;
                }
                i += 1;
            }
            continue;
        }
        if c == '/' && at(i + 1) == '*' {
            i += 2;
            let mut closed = false;
            while i < n {
                if chars[i] == '*' && at(i + 1) == '/' {
                    i += 2;
                    closed = true;
                    break;
                }
                if chars[i] == '\n' {
                    // O comentário vira um espaço; as quebras de linha
                    // dentro dele contam para os números de linha, mas não
                    // terminam a diretiva (como no cpp).
                    line += 1;
                }
                i += 1;
            }
            if !closed {
                return Err((line, "'' : EOF in comment".into()));
            }
            continue;
        }
        if !valid_char(c) {
            return Err((line, format!("'{c}' : invalid character")));
        }
        if c.is_ascii_alphabetic() || c == '_' {
            let s = i;
            while i < n && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let id: String = chars[s..i].iter().collect();
            out.push(Token {
                tok: Tok::Ident(id.into()),
                line,
            });
            continue;
        }
        if c.is_ascii_digit() || (c == '.' && at(i + 1).is_ascii_digit()) {
            let (tok, len) = number(&chars[i..]).map_err(|m| (line, m))?;
            out.push(Token { tok, line });
            i += len;
            continue;
        }
        let three: String = chars[i..(i + 3).min(n)].iter().collect();
        let two: String = chars[i..(i + 2).min(n)].iter().collect();
        let (p, len) = if three == "<<=" {
            (P::ShlAssign, 3)
        } else if three == ">>=" {
            (P::ShrAssign, 3)
        } else {
            match two.as_str() {
                "++" => (P::Inc, 2),
                "--" => (P::Dec, 2),
                "+=" => (P::AddAssign, 2),
                "-=" => (P::SubAssign, 2),
                "*=" => (P::MulAssign, 2),
                "/=" => (P::DivAssign, 2),
                "%=" => (P::ModAssign, 2),
                "&=" => (P::AndAssign, 2),
                "^=" => (P::XorAssign, 2),
                "|=" => (P::OrAssign, 2),
                "<=" => (P::Le, 2),
                ">=" => (P::Ge, 2),
                "==" => (P::EqEq, 2),
                "!=" => (P::Ne, 2),
                "&&" => (P::AndAnd, 2),
                "||" => (P::OrOr, 2),
                "^^" => (P::XorXor, 2),
                "<<" => (P::Shl, 2),
                ">>" => (P::Shr, 2),
                "##" => (P::HashHash, 2),
                _ => (
                    match c {
                        '(' => P::LParen,
                        ')' => P::RParen,
                        '[' => P::LBracket,
                        ']' => P::RBracket,
                        '{' => P::LBrace,
                        '}' => P::RBrace,
                        '.' => P::Dot,
                        ',' => P::Comma,
                        ';' => P::Semi,
                        ':' => P::Colon,
                        '?' => P::Question,
                        '+' => P::Plus,
                        '-' => P::Minus,
                        '*' => P::Star,
                        '/' => P::Slash,
                        '%' => P::Percent,
                        '=' => P::Assign,
                        '<' => P::Lt,
                        '>' => P::Gt,
                        '!' => P::Not,
                        '~' => P::Tilde,
                        '&' => P::Amp,
                        '|' => P::Pipe,
                        '^' => P::Caret,
                        '#' => P::Hash,
                        _ => return Err((line, format!("'{c}' : invalid character"))),
                    },
                    1,
                ),
            }
        };
        out.push(Token {
            tok: Tok::Punct(p),
            line,
        });
        i += len;
    }
    out.push(Token {
        tok: Tok::Newline,
        line,
    });
    Ok(out)
}

/// Literal numérico no começo de `s`: (token, caracteres consumidos).
fn number(s: &[char]) -> Result<(Tok, usize), String> {
    let at = |i: usize| s.get(i).copied().unwrap_or('\0');
    let mut i = 0;
    // Hexadecimal.
    if at(0) == '0' && (at(1) == 'x' || at(1) == 'X') {
        i = 2;
        let st = i;
        while at(i).is_ascii_hexdigit() {
            i += 1;
        }
        if i == st {
            return Err("'0x' : bad hexadecimal literal".into());
        }
        let txt: String = s[st..i].iter().collect();
        let v = u64::from_str_radix(&txt, 16).unwrap_or(u64::MAX);
        let u = at(i) == 'u' || at(i) == 'U';
        if u {
            i += 1;
        }
        if v > u32::MAX as u64 {
            return Err(format!("'0x{txt}' : Integer overflow"));
        }
        if at(i).is_ascii_alphanumeric() || at(i) == '_' {
            return Err(format!("'0x{txt}' : invalid integer suffix"));
        }
        return Ok((Tok::Int(v, u), i));
    }
    while at(i).is_ascii_digit() {
        i += 1;
    }
    let mut is_float = false;
    if at(i) == '.' {
        is_float = true;
        i += 1;
        while at(i).is_ascii_digit() {
            i += 1;
        }
    }
    if at(i) == 'e' || at(i) == 'E' {
        let mut j = i + 1;
        if at(j) == '+' || at(j) == '-' {
            j += 1;
        }
        if at(j).is_ascii_digit() {
            is_float = true;
            i = j;
            while at(i).is_ascii_digit() {
                i += 1;
            }
        } else {
            return Err("'e' : bad float exponent".into());
        }
    }
    let txt: String = s[..i].iter().collect();
    if is_float {
        let v: f64 = txt.parse().map_err(|_| format!("'{txt}' : bad float"))?;
        if at(i) == 'f' || at(i) == 'F' {
            i += 1;
        }
        if at(i).is_ascii_alphanumeric() || at(i) == '_' {
            return Err(format!("'{txt}' : invalid float suffix"));
        }
        return Ok((Tok::Float(v as f32), i));
    }
    if at(i) == 'f' || at(i) == 'F' {
        // `1f` não é válido (precisa de ponto ou expoente).
        return Err(format!("'{txt}f' : invalid suffix"));
    }
    let u = at(i) == 'u' || at(i) == 'U';
    if u {
        i += 1;
    }
    if at(i).is_ascii_alphanumeric() || at(i) == '_' {
        return Err(format!("'{txt}' : invalid integer suffix"));
    }
    let v = if txt.len() > 1 && txt.starts_with('0') {
        if !txt.chars().all(|c| ('0'..='7').contains(&c)) {
            return Err(format!("'{txt}' : invalid octal literal"));
        }
        u64::from_str_radix(&txt, 8).unwrap_or(u64::MAX)
    } else {
        txt.parse::<u64>().unwrap_or(u64::MAX)
    };
    if v > u32::MAX as u64 {
        return Err(format!("'{txt}' : Integer overflow"));
    }
    Ok((Tok::Int(v, u), i))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(s: &str) -> Vec<Tok> {
        lex(s).unwrap().into_iter().map(|t| t.tok).collect()
    }

    #[test]
    fn numbers_and_ops() {
        let t = toks("x+=1.5e2*0x1Fu>>=.5 07");
        assert_eq!(t[0], Tok::Ident("x".into()));
        assert_eq!(t[1], Tok::Punct(P::AddAssign));
        assert_eq!(t[2], Tok::Float(150.0));
        assert_eq!(t[3], Tok::Punct(P::Star));
        assert_eq!(t[4], Tok::Int(31, true));
        assert_eq!(t[5], Tok::Punct(P::ShrAssign));
        assert_eq!(t[6], Tok::Float(0.5));
        assert_eq!(t[7], Tok::Int(7, false));
    }

    #[test]
    fn comments_and_lines() {
        let t = lex("a /* x\n y */ b // c\nd").unwrap();
        assert_eq!(t[0].line, 1);
        assert_eq!(t[1].tok, Tok::Ident("b".into()));
        assert_eq!(t[1].line, 2);
        assert_eq!(t[3].tok, Tok::Ident("d".into()));
        assert_eq!(t[3].line, 3);
        assert!(lex("a $ b").is_err());
        assert!(lex("/* aberto").is_err());
        // Caracteres fora do conjunto valem dentro de comentários.
        assert!(lex("// ação $ @\nfloat x;").is_ok());
    }
}
