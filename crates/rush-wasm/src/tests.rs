//! Testes do interpretador com módulos escritos em WAT.

use std::rc::Rc;

use crate::runtime::{Host, NoHost};
use crate::{CompiledModule, Extern, Func, FuncType, Store, Trap, Val, ValType};

fn module(src: &str) -> Rc<CompiledModule> {
    let bytes = rush_wat::parse_module(src).expect("wat");
    CompiledModule::new(&bytes).expect("módulo")
}

fn run(src: &str, name: &str, args: &[Val]) -> Result<Vec<Val>, Trap> {
    let store = Store::new();
    let inst = store
        .instantiate(&mut NoHost, &module(src), &[])
        .expect("instância");
    let f = inst.func(name).expect("export");
    store.invoke(&mut NoHost, &f, args)
}

#[test]
fn fibonacci_e_laco() {
    let src = r#"(module
      (func $fib (export "fib") (param i32) (result i32)
        (if (result i32) (i32.lt_u (local.get 0) (i32.const 2))
          (then (local.get 0))
          (else (i32.add (call $fib (i32.sub (local.get 0) (i32.const 1)))
                         (call $fib (i32.sub (local.get 0) (i32.const 2)))))))
      (func (export "sum") (param i32) (result i64) (local i64)
        (block (loop
          (br_if 1 (i32.eqz (local.get 0)))
          (local.set 1 (i64.add (local.get 1) (i64.extend_i32_u (local.get 0))))
          (local.set 0 (i32.sub (local.get 0) (i32.const 1)))
          (br 0)))
        (local.get 1)))"#;
    assert_eq!(
        run(src, "fib", &[Val::I32(20)]).unwrap(),
        vec![Val::I32(6765)]
    );
    assert_eq!(
        run(src, "sum", &[Val::I32(1000)]).unwrap(),
        vec![Val::I64(500500)]
    );
}

#[test]
fn traps_com_mensagens_do_spec() {
    let src = r#"(module
      (memory 1)
      (table 2 funcref)
      (type $v (func))
      (func $i (result i32) (i32.const 1))
      (elem (i32.const 0) $i)
      (func (export "div") (param i32) (result i32) (i32.div_s (i32.const 1) (local.get 0)))
      (func (export "oob") (result i32) (i32.load (i32.const 65535)))
      (func (export "ind") (call_indirect (type $v) (i32.const 0)))
      (func (export "null") (call_indirect (type $v) (i32.const 1)))
      (func $rec (export "rec") (call $rec))
      (func (export "conv") (result i32) (i32.trunc_f32_s (f32.const nan))))"#;
    let msg = |n: &str, a: &[Val]| run(src, n, a).unwrap_err().to_string();
    assert_eq!(msg("div", &[Val::I32(0)]), "integer divide by zero");
    assert_eq!(msg("oob", &[]), "out of bounds memory access");
    assert_eq!(msg("ind", &[]), "indirect call type mismatch");
    assert_eq!(msg("null", &[]), "uninitialized element");
    assert_eq!(run(src, "rec", &[]).unwrap_err(), Trap::StackOverflow);
    assert_eq!(msg("conv", &[]), "invalid conversion to integer");
}

#[test]
fn memoria_cresce() {
    let src = r#"(module (memory (export "m") 1 3)
      (func (export "grow") (param i32) (result i32) (memory.grow (local.get 0)))
      (func (export "size") (result i32) (memory.size)))"#;
    let store = Store::new();
    let inst = store.instantiate(&mut NoHost, &module(src), &[]).unwrap();
    let grow = inst.func("grow").unwrap();
    assert_eq!(
        store.invoke(&mut NoHost, &grow, &[Val::I32(2)]).unwrap(),
        vec![Val::I32(1)]
    );
    assert_eq!(
        store.invoke(&mut NoHost, &grow, &[Val::I32(1)]).unwrap(),
        vec![Val::I32(-1)]
    );
    let Some(Extern::Memory(m)) = inst.export("m") else {
        panic!()
    };
    assert_eq!(m.data.borrow().len(), 3 * 65536);
}

#[test]
fn excecoes_atravessam_e_sao_capturadas() {
    let src = r#"(module
      (tag $e (param i32))
      (func $t (param i32) (throw $e (local.get 0)))
      (func (export "catch") (param i32) (result i32)
        (block $h (result i32)
          (try_table (catch $e $h) (call $t (local.get 0)))
          (i32.const -1)))
      (func (export "escape") (call $t (i32.const 3))))"#;
    assert_eq!(
        run(src, "catch", &[Val::I32(42)]).unwrap(),
        vec![Val::I32(42)]
    );
    assert!(matches!(run(src, "escape", &[]), Err(Trap::Exception(_))));
}

/// Embutidor que soma 1 e chama de volta o wasm (reentrada).
struct Back {
    f: Option<Rc<Func>>,
}

impl Host for Back {
    fn call(
        &mut self,
        store: &Store,
        _: u64,
        _: &Rc<Func>,
        args: &[u64],
        out: &mut [u64],
    ) -> Result<(), Trap> {
        let n = args[0] as i32;
        let r = if n <= 0 {
            100
        } else {
            let f = self.f.clone().unwrap();
            match store.invoke(self, &f, &[Val::I32(n - 1)])?[0] {
                Val::I32(x) => x + 1,
                _ => 0,
            }
        };
        out[0] = r as u32 as u64;
        Ok(())
    }
}

#[test]
fn embutidor_e_reentrada() {
    let src = r#"(module (import "h" "back" (func $b (param i32) (result i32)))
      (func (export "go") (param i32) (result i32) (call $b (local.get 0))))"#;
    let store = Store::new();
    let hf = store.host_func(FuncType::new(vec![ValType::I32], vec![ValType::I32]), 0);
    let mut host = Back { f: None };
    let inst = store
        .instantiate(&mut host, &module(src), &[Extern::Func(hf)])
        .unwrap();
    let go = inst.func("go").unwrap();
    host.f = Some(go.clone());
    assert_eq!(
        store.invoke(&mut host, &go, &[Val::I32(10)]).unwrap(),
        vec![Val::I32(110)]
    );
}

#[test]
fn erros_de_validacao() {
    let bad = rush_wat::parse_module("(module (func (result i32) (i64.const 1)))").unwrap();
    assert!(crate::validate(&bad)
        .unwrap_err()
        .to_string()
        .contains("type mismatch"));
    assert!(crate::validate(&[0, 0x61, 0x73, 0x6d, 2, 0, 0, 0]).is_err());
}
