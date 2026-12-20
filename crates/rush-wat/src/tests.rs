//! Testes do crate: léxico, módulos pequenos comparados byte a byte com a
//! codificação escrita à mão, formas dobradas, `typeuse` implícito e
//! comandos de script.

use crate::lexer::{lex, Tok};
use crate::parse_module;
use crate::wast::{
    parse_script, Action, CommandKind, Expected, F32Pat, HeapType, ModuleSource, NanPat, Value,
};

const HEADER: [u8; 8] = [0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];

fn module(body: &[u8]) -> Vec<u8> {
    let mut v = HEADER.to_vec();
    v.extend_from_slice(body);
    v
}

/// Só as seções, sem o cabeçalho nem a seção `name`.
fn sections(text: &str) -> Vec<u8> {
    let b = parse_module(text).unwrap_or_else(|e| panic!("{text}: {e}"));
    assert_eq!(b[..8], HEADER);
    let mut out = Vec::new();
    let mut i = 8;
    while i < b.len() {
        let id = b[i];
        let (len, n) = leb(&b[i + 1..]);
        let end = i + 1 + n + len as usize;
        if id != 0 {
            out.extend_from_slice(&b[i..end]);
        }
        i = end;
    }
    out
}

fn leb(b: &[u8]) -> (u64, usize) {
    let (mut v, mut s, mut i) = (0u64, 0, 0);
    loop {
        let x = b[i];
        v |= ((x & 0x7f) as u64) << s;
        i += 1;
        if x & 0x80 == 0 {
            return (v, i);
        }
        s += 7;
    }
}

/// Corpo (expressão) da última função do módulo, sem locais nem `end`.
fn body(text: &str) -> Vec<u8> {
    let b = parse_module(&format!("(memory 1) (tag $e) (func {text})"))
        .unwrap_or_else(|e| panic!("{text}: {e}"));
    let mut i = 8;
    while i < b.len() {
        let id = b[i];
        let (len, n) = leb(&b[i + 1..]);
        let start = i + 1 + n;
        if id == 10 {
            let (count, n) = leb(&b[start..]);
            assert_eq!(count, 1);
            let (size, m) = leb(&b[start + n..]);
            let code = &b[start + n + m..start + n + m + size as usize];
            assert_eq!(code[0], 0x00, "sem locais");
            return code[1..code.len() - 1].to_vec();
        }
        i = start + len as usize;
    }
    panic!("sem seção de código")
}

#[test]
fn lexico_basico() {
    let t =
        lex("(module $m ;; comentário\n (; bloco (; aninhado ;) ;) \"a\\n\\41\\u{48}\" i32.add)")
            .unwrap();
    let kinds: Vec<_> = t.iter().map(|t| t.tok.clone()).collect();
    assert_eq!(
        kinds,
        vec![
            Tok::LParen,
            Tok::Atom("module".into()),
            Tok::Id("m".into()),
            Tok::Str(b"a\nAH".to_vec()),
            Tok::Atom("i32.add".into()),
            Tok::RParen,
        ]
    );
    assert_eq!(t[2].line, 1);
    assert_eq!(t[3].line, 2);
}

#[test]
fn lexico_anotacoes_e_reservados() {
    let t = lex("(@a x (y) \"z\") (func)").unwrap();
    assert_eq!(t.len(), 3);
    assert!(lex("(@ x)").is_err());
    assert!(lex("(@x ").is_err());
    assert!(lex("$").is_err());
    assert!(lex("\"abc").is_err());
    assert!(lex("(; aberto").is_err());
    assert!(lex("\"\\u{d800}\"").is_err());
    assert!(matches!(lex("\"a\"x").unwrap()[0].tok, Tok::Reserved(_)));
    assert!(matches!(lex("$\"a\"").unwrap()[0].tok, Tok::Id(ref s) if s == "a"));
    assert!(lex("é").is_err());
}

#[test]
fn modulo_vazio() {
    assert_eq!(parse_module("(module)").unwrap(), HEADER);
    assert_eq!(parse_module("").unwrap(), HEADER);
}

#[test]
fn modulo_pequeno_byte_a_byte() {
    let text = r#"(module
        (type $t (func (param i32 i32) (result i32)))
        (import "env" "f" (func $f (type $t)))
        (memory 1 2)
        (global $g (mut i32) (i32.const -1))
        (func $add (export "add") (type $t) (local i64 i64 i32)
            (i32.add (local.get 0) (local.get 1)))
    )"#;
    let expect = module(&[
        // tipos: 1 tipo (func [i32 i32] -> [i32])
        0x01, 0x07, 0x01, 0x60, 0x02, 0x7f, 0x7f, 0x01, 0x7f, // import "env" "f" func 0
        0x02, 0x09, 0x01, 0x03, b'e', b'n', b'v', 0x01, b'f', 0x00, 0x00,
        // funções: 1, tipo 0
        0x03, 0x02, 0x01, 0x00, // memória: limites 1..2
        0x05, 0x04, 0x01, 0x01, 0x01, 0x02, // global mut i32 = -1
        0x06, 0x06, 0x01, 0x7f, 0x01, 0x41, 0x7f, 0x0b, // export "add" func 1
        0x07, 0x07, 0x01, 0x03, b'a', b'd', b'd', 0x00, 0x01,
        // código: locais comprimidos (2 x i64, 1 x i32)
        0x0a, 0x0d, 0x01, 0x0b, 0x02, 0x02, 0x7e, 0x01, 0x7f, 0x20, 0x00, 0x20, 0x01, 0x6a, 0x0b,
    ]);
    assert_eq!(sections(text), expect[8..]);
}

#[test]
fn dobrado_e_plano_iguais() {
    let a = body("(result i32) (i32.add (i32.const 1) (i32.mul (i32.const 2) (i32.const 3)))");
    let b = body("(result i32) i32.const 1 i32.const 2 i32.const 3 i32.mul i32.add");
    assert_eq!(a, b);
    assert_eq!(a, [0x41, 1, 0x41, 2, 0x41, 3, 0x6c, 0x6a]);
}

#[test]
fn blocos_rotulos_e_if() {
    let a = body(
        "(param i32) (result i32)
         (block $out (result i32)
           (if (result i32) (local.get 0)
             (then (br $out (i32.const 1)))
             (else (i32.const 2))))",
    );
    assert_eq!(
        a,
        [
            0x02, 0x7f, // block i32
            0x20, 0x00, // local.get 0
            0x04, 0x7f, // if i32
            0x41, 0x01, 0x0c, 0x01, // br 1
            0x05, 0x41, 0x02, 0x0b, // else ... end
            0x0b, // end block
        ]
    );
    let b = body("block $a loop $b br $a br $b end $b end $a");
    assert_eq!(
        b,
        [0x02, 0x40, 0x03, 0x40, 0x0c, 0x01, 0x0c, 0x00, 0x0b, 0x0b]
    );
    assert!(parse_module("(func block $a end $b)").is_err());
    assert!(parse_module("(func block end $a)").is_err());
    assert!(parse_module("(func br $x)").is_err());
}

#[test]
fn typeuse_implicito() {
    // O tipo implícito vai para o fim, depois dos explícitos definidos
    // depois no texto; usos repetidos reaproveitam o mesmo índice.
    let s = sections(
        "(func $f (result f64) (f64.const 0))
         (func $g (param i32))
         (func $h (result f64) (f64.const 1))
         (type $t (func (param i32)))",
    );
    assert_eq!(
        &s[..12],
        &[0x01, 0x09, 0x02, 0x60, 0x01, 0x7f, 0x00, 0x60, 0x00, 0x01, 0x7c, 0x03]
    );
    // seção de funções: tipos 1, 0, 1
    assert_eq!(&s[12..17], &[0x04, 0x03, 0x01, 0x00, 0x01]);
    // tipo explícito com assinatura inline diferente é malformado
    assert!(parse_module("(type (func)) (func (type 0) (param i32))").is_err());
    assert!(parse_module(
        "(type (func (param i32))) (func (type 0) (param $x i32) local.get $x drop)"
    )
    .is_ok());
}

#[test]
fn bloco_multivalor_usa_indice_de_tipo() {
    let a = body("(block (param) (result i32 i32) (i32.const 1) (i32.const 2)) drop drop");
    assert_eq!(&a[..2], &[0x02, 0x01]);
}

#[test]
fn constantes() {
    assert_eq!(
        body("i64.const -9223372036854775808 drop")[..11],
        [0x42, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x7f]
    );
    assert_eq!(body("i32.const 0xffff_ffff drop"), [0x41, 0x7f, 0x1a]);
    assert_eq!(
        body("f32.const 0x1p-149 drop"),
        [0x43, 0x01, 0x00, 0x00, 0x00, 0x1a]
    );
    assert!(parse_module("(func i32.const 0x1_0000_0000 drop)").is_err());
    assert!(parse_module("(func f32.const 1e39 drop)").is_err());
    assert!(parse_module("(func i32.const nan drop)").is_err());
}

#[test]
fn memarg() {
    assert_eq!(
        body("(drop (i32.load offset=8 align=2 (i32.const 0)))"),
        [0x41, 0x00, 0x28, 0x01, 0x08, 0x1a]
    );
    assert_eq!(
        body("(drop (i64.load8_u (i32.const 0)))"),
        [0x41, 0x00, 0x31, 0x00, 0x00, 0x1a]
    );
    assert!(parse_module("(memory 1) (func (drop (i32.load align=3 (i32.const 0))))").is_err());
    // multi-memória: bit 6 do alinhamento + índice
    let s = sections("(memory 1) (memory $b 1) (func (drop (i32.load $b (i32.const 0))))");
    let w = [0x28, 0x42, 0x01, 0x00];
    assert!(s.windows(4).any(|x| x == w));
}

#[test]
fn simd() {
    let a = body("(drop (i8x16.shuffle 0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 (v128.const i32x4 1 2 3 4) (v128.const f32x4 1 2 3 4)))");
    assert_eq!(&a[..3], &[0xfd, 0x0c, 1]);
    assert!(a.windows(3).any(|w| w == [0xfd, 0x0d, 0]));
    let b = body("(drop (i32x4.relaxed_trunc_f32x4_s (v128.const i64x2 0 0)))");
    assert_eq!(&b[18..21], &[0xfd, 0x81, 0x02]);
    assert!(parse_module("(func (drop (i8x16.extract_lane_s 256 (v128.const i8x16 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0))))").is_err());
}

#[test]
fn elem_e_data() {
    let s = sections(
        "(table 2 funcref) (memory 1)
         (func $a) (func $b)
         (elem (i32.const 0) $a $b)
         (elem declare func $a)
         (data (i32.const 8) \"hi\")",
    );
    // elem: 2 segmentos; flag 0 com offset, flag 3 declarativo
    let elem = [
        0x09, 0x0c, 0x02, 0x00, 0x41, 0x00, 0x0b, 0x02, 0x00, 0x01, 0x03, 0x00, 0x01, 0x00,
    ];
    assert!(s.windows(elem.len()).any(|w| w == elem));
    // datacount + data ativa
    assert!(s.windows(3).any(|w| w == [0x0c, 0x01, 0x01]));
    let data = [0x0b, 0x08, 0x01, 0x00, 0x41, 0x08, 0x0b, 0x02, b'h', b'i'];
    assert!(s.windows(data.len()).any(|w| w == data));
}

#[test]
fn imports_depois_de_definicoes() {
    assert!(parse_module("(func) (import \"a\" \"b\" (func))").is_err());
    assert!(parse_module("(global i32 (i32.const 0)) (func (import \"a\" \"b\"))").is_err());
    assert!(parse_module("(import \"a\" \"b\" (func)) (func)").is_ok());
}

#[test]
fn excecoes() {
    let a = body("(block $h (try_table (catch_all $h) (throw_ref (ref.null exn))))");
    assert_eq!(&a[..7], &[0x02, 0x40, 0x1f, 0x40, 0x01, 0x02, 0x00]);
    let s = sections(
        "(tag $e (param i32)) (func (block $h (try_table (catch $e $h) (throw $e (i32.const 1)))))",
    );
    // seção de tags (13) vem antes da de globais e depois da de memória
    assert!(s.windows(4).any(|w| w == [0x0d, 0x03, 0x01, 0x00]));
    let leg = sections("(tag $e) (func try $l throw $e catch $e rethrow $l catch_all end)");
    assert!(leg.windows(2).any(|w| w == [0x06, 0x40]));
    assert!(leg.windows(2).any(|w| w == [0x09, 0x00]));
}

#[test]
fn script() {
    let cmds = parse_script(
        r#"
        (module $m (func (export "f") (param i32) (result i32) local.get 0))
        (register "m" $m)
        (assert_return (invoke $m "f" (i32.const 7)) (i32.const 7))
        (assert_return (invoke "g") (f32.const nan:canonical) (either (i32.const 1) (ref.null)))
        (assert_return (invoke "h") (v128.const f32x4 nan:arithmetic 1 2 3))
        (assert_trap (invoke "f" (ref.extern 1) (ref.null func)) "unreachable")
        (assert_malformed (module quote "(func" " i32.const)") "unexpected token")
        (assert_invalid (module (func (result i32))) "type mismatch")
        (module binary "\00asm" "\01\00\00\00")
        (module definition $d)
        (module instance $i $d)
        "#,
    )
    .unwrap();
    assert_eq!(cmds.len(), 11);
    assert!(
        matches!(&cmds[0].kind, CommandKind::Module { id: Some(id), definition: false, .. } if id == "m")
    );
    assert_eq!(cmds[0].line, 2);
    match &cmds[2].kind {
        CommandKind::AssertReturn {
            action: Action::Invoke { module, name, args },
            expected,
        } => {
            assert_eq!(module.as_deref(), Some("m"));
            assert_eq!(name, "f");
            assert_eq!(args, &[Value::I32(7)]);
            assert_eq!(expected, &[Expected::I32(7)]);
        }
        k => panic!("{k:?}"),
    }
    match &cmds[3].kind {
        CommandKind::AssertReturn { expected, .. } => {
            assert_eq!(expected[0], Expected::F32(F32Pat::Nan(NanPat::Canonical)));
            assert_eq!(
                expected[1],
                Expected::Either(vec![Expected::I32(1), Expected::RefNull(None)])
            );
        }
        k => panic!("{k:?}"),
    }
    match &cmds[5].kind {
        CommandKind::AssertTrap {
            action: Action::Invoke { args, .. },
            ..
        } => assert_eq!(args, &[Value::RefExtern(1), Value::RefNull(HeapType::Func)]),
        k => panic!("{k:?}"),
    }
    match &cmds[6].kind {
        CommandKind::AssertMalformed {
            source: ModuleSource::Quote(q),
            ..
        } => {
            assert_eq!(q, "(func  i32.const) ");
            assert!(parse_module(q).is_err());
        }
        k => panic!("{k:?}"),
    }
    assert!(
        matches!(&cmds[8].kind, CommandKind::Module { source: ModuleSource::Binary(b), .. } if b == &HEADER)
    );
    assert!(matches!(
        &cmds[9].kind,
        CommandKind::Module {
            definition: true,
            ..
        }
    ));
    assert!(matches!(
        &cmds[10].kind,
        CommandKind::ModuleInstance { instance: Some(i), module: Some(m) } if i == "i" && m == "d"
    ));
}

/// Em `const.wast`, cada módulo devolve uma constante e o `assert_return`
/// seguinte traz o valor exato esperado: confere o arredondamento dos
/// literais (decimais e hexadecimais) byte a byte. Pula se a suíte não
/// estiver baixada.
#[test]
fn const_wast_arredondamento() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../target/wasm-testsuite/const.wast"
    );
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    let cmds = parse_script(&text).unwrap();
    let mut checked = 0;
    for w in cmds.windows(2) {
        let (
            CommandKind::Module {
                source: ModuleSource::Binary(b),
                ..
            },
            CommandKind::AssertReturn { expected, .. },
        ) = (&w[0].kind, &w[1].kind)
        else {
            continue;
        };
        // corpo: ... <opcode> <imediato> 0x0b no fim do módulo
        let want: Vec<u8> = match expected.as_slice() {
            [Expected::F32(F32Pat::Bits(v))] => {
                let mut x = vec![0x43];
                x.extend_from_slice(&v.to_le_bytes());
                x
            }
            [Expected::F64(crate::wast::F64Pat::Bits(v))] => {
                let mut x = vec![0x44];
                x.extend_from_slice(&v.to_le_bytes());
                x
            }
            _ => continue,
        };
        let end = b.len() - 1;
        assert_eq!(b[end], 0x0b, "linha {}", w[0].line);
        assert_eq!(&b[end - want.len()..end], &want[..], "linha {}", w[0].line);
        checked += 1;
    }
    assert!(checked >= 300, "só {checked} conferidos");
}

/// `float_literals.wast`: funções `(i32.reinterpret_f32 (f32.const X))` e
/// o padrão de bits esperado no `assert_return` correspondente.
#[test]
fn float_literals_wast() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../target/wasm-testsuite/float_literals.wast"
    );
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    let mut lits = std::collections::HashMap::new();
    for line in text.lines() {
        let Some(rest) = line.trim().strip_prefix("(func (export \"") else {
            continue;
        };
        let Some((name, rest)) = rest.split_once('"') else {
            continue;
        };
        for (pre, wide) in [("(f32.const ", false), ("(f64.const ", true)] {
            if let Some(i) = rest.find(pre) {
                let lit = rest[i + pre.len()..].split(')').next().unwrap_or("").trim();
                lits.insert(name.to_string(), (lit.to_string(), wide));
            }
        }
    }
    let mut checked = 0;
    for c in parse_script(&text).unwrap() {
        let CommandKind::AssertReturn {
            action: Action::Invoke { name, .. },
            expected,
        } = c.kind
        else {
            continue;
        };
        let Some((lit, wide)) = lits.get(&name) else {
            continue;
        };
        let got = if *wide {
            crate::num::parse_f64(lit).map(|v| v as u128)
        } else {
            crate::num::parse_f32(lit).map(|v| v as u128)
        };
        let want = match expected.as_slice() {
            [Expected::I32(v)] => *v as u128,
            [Expected::I64(v)] => *v as u128,
            _ => continue,
        };
        assert_eq!(got, Some(want), "{name}: {lit}");
        checked += 1;
    }
    assert!(checked >= 70, "só {checked} conferidos");
}
