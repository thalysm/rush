//! Benchmark do interpretador: laços escritos à mão em WAT.
//!
//! ```text
//! cargo run --release -p rush-wasm --example bench
//! ```
//!
//! O número de instruções wasm executadas é contado à mão para cada laço
//! (sem `end`/`else`), então "instruções por segundo" é de instruções do
//! wasm, não das internas.

use std::time::Instant;

use rush_wasm::runtime::NoHost;
use rush_wasm::{CompiledModule, Store, Val};

const WAT: &str = r#"
(module
  ;; Soma de 0..n em i64: 14 instruções por volta.
  (func (export "sum") (param $n i32) (result i64)
    (local $i i32) (local $acc i64)
    (block $done
      (loop $l
        (br_if $done (i32.ge_u (local.get $i) (local.get $n)))
        (local.set $acc (i64.add (local.get $acc) (i64.extend_i32_u (local.get $i))))
        (local.set $i (i32.add (local.get $i) (i32.const 1)))
        (br $l)))
    (local.get $acc))

  ;; Fibonacci recursivo: 5 instruções nas folhas, 13 nos nós internos.
  (func $fib (export "fib") (param $n i32) (result i32)
    (if (result i32) (i32.lt_u (local.get $n) (i32.const 2))
      (then (local.get $n))
      (else
        (i32.add
          (call $fib (i32.sub (local.get $n) (i32.const 1)))
          (call $fib (i32.sub (local.get $n) (i32.const 2)))))))

  ;; Mandelbrot em f64 numa grade w*h, até 255 iterações por ponto.
  ;; Devolve a soma das iterações; conta as voltas do laço interno em $it.
  (global $inner (mut i64) (i64.const 0))
  (func (export "inner") (result i64) (global.get $inner))
  (func (export "mandel") (param $w i32) (param $h i32) (result i32)
    (local $x i32) (local $y i32) (local $k i32) (local $total i32)
    (local $cr f64) (local $ci f64) (local $zr f64) (local $zi f64) (local $t f64)
    (local.set $y (i32.const 0))
    (block $ydone
      (loop $yl
        (br_if $ydone (i32.ge_s (local.get $y) (local.get $h)))
        (local.set $x (i32.const 0))
        (block $xdone
          (loop $xl
            (br_if $xdone (i32.ge_s (local.get $x) (local.get $w)))
            (local.set $cr (f64.sub (f64.div (f64.mul (f64.convert_i32_s (local.get $x)) (f64.const 3.0))
                                             (f64.convert_i32_s (local.get $w))) (f64.const 2.0)))
            (local.set $ci (f64.sub (f64.div (f64.mul (f64.convert_i32_s (local.get $y)) (f64.const 2.0))
                                             (f64.convert_i32_s (local.get $h))) (f64.const 1.0)))
            (local.set $zr (f64.const 0))
            (local.set $zi (f64.const 0))
            (local.set $k (i32.const 0))
            (block $kdone
              (loop $kl
                ;; 39 instruções por volta.
                (br_if $kdone (i32.ge_u (local.get $k) (i32.const 255)))
                (br_if $kdone (f64.gt (f64.add (f64.mul (local.get $zr) (local.get $zr))
                                               (f64.mul (local.get $zi) (local.get $zi)))
                                      (f64.const 4.0)))
                (local.set $t (f64.add (f64.sub (f64.mul (local.get $zr) (local.get $zr))
                                                (f64.mul (local.get $zi) (local.get $zi)))
                                       (local.get $cr)))
                (local.set $zi (f64.add (f64.mul (f64.mul (f64.const 2.0) (local.get $zr)) (local.get $zi))
                                        (local.get $ci)))
                (local.set $zr (local.get $t))
                (local.set $k (i32.add (local.get $k) (i32.const 1)))
                (br $kl)))
            (global.set $inner (i64.add (global.get $inner) (i64.extend_i32_u (local.get $k))))
            (local.set $total (i32.add (local.get $total) (local.get $k)))
            (local.set $x (i32.add (local.get $x) (i32.const 1)))
            (br $xl)))
        (local.set $y (i32.add (local.get $y) (i32.const 1)))
        (br $yl)))
    (local.get $total))

  ;; Memória: soma de um vetor de 64 Ki i32 (laço com load): 13 por volta.
  (memory 1)
  (func (export "memsum") (param $reps i32) (result i32)
    (local $i i32) (local $acc i32) (local $r i32)
    (block $rdone
      (loop $rl
        (br_if $rdone (i32.ge_u (local.get $r) (local.get $reps)))
        (local.set $i (i32.const 0))
        (block $done
          (loop $l
            (local.set $acc (i32.add (local.get $acc) (i32.load (local.get $i))))
            (local.set $i (i32.add (local.get $i) (i32.const 4)))
            (br_if $l (i32.lt_u (local.get $i) (i32.const 65536)))))
        (local.set $r (i32.add (local.get $r) (i32.const 1)))
        (br $rl)))
    (local.get $acc))
)
"#;

fn fib(n: u64) -> u64 {
    let (mut a, mut b) = (0u64, 1u64);
    for _ in 0..n {
        let t = a + b;
        a = b;
        b = t;
    }
    a
}

fn main() {
    let bytes = rush_wat::parse_module(WAT).expect("wat");
    let cm = CompiledModule::new(&bytes).expect("módulo");
    println!("instruções internas: {}", cm.code_len());
    let store = Store::new();
    let inst = store.instantiate(&mut NoHost, &cm, &[]).expect("instância");
    let run = |name: &str, args: &[Val]| {
        let f = inst.func(name).unwrap();
        let t = Instant::now();
        let r = store.invoke(&mut NoHost, &f, args).expect("execução");
        (r, t.elapsed().as_secs_f64())
    };
    let report = |name: &str, ops: f64, secs: f64| {
        println!(
            "{name:10} {:8.1} ms  {:7.1} M instr/s",
            secs * 1e3,
            ops / secs / 1e6
        );
    };

    let n = 30_000_000u32;
    let (r, s) = run("sum", &[Val::I32(n as i32)]);
    assert_eq!(r[0], Val::I64((n as i64 - 1) * n as i64 / 2));
    report("sum", 14.0 * n as f64 + 3.0, s);

    let k = 30u32;
    let (r, s) = run("fib", &[Val::I32(k as i32)]);
    assert_eq!(r[0], Val::I32(fib(k as u64) as i32));
    let leaves = fib(k as u64 + 1) as f64;
    let internal = leaves - 1.0;
    report("fib", leaves * 5.0 + internal * 13.0, s);

    let (r, s) = run("mandel", &[Val::I32(600), Val::I32(400)]);
    let total = match r[0] {
        Val::I32(t) => t as f64,
        _ => 0.0,
    };
    let points = 600.0 * 400.0;
    // 39 por volta do laço interno, ~40 por ponto e ~10 por linha.
    report("mandel", 39.0 * total + 40.0 * points + 10.0 * 400.0, s);

    let reps = 1000u32;
    let (_, s) = run("memsum", &[Val::I32(reps as i32)]);
    report("memsum", 13.0 * 16384.0 * reps as f64, s);
}
