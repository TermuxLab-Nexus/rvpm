// Produto escalar de 4M inteiros de 16 bits, 100 vezes. Com a extensão V o LLVM vetoriza o laço.
use std::time::Instant;

#[inline(never)]
fn dot(a: &[i16], b: &[i16]) -> i32 {
    a.iter().zip(b).fold(0i32, |s, (&x, &y)| s.wrapping_add(x as i32 * y as i32))
}

fn main() {
    let build = option_env!("VSOMA_BUILD").unwrap_or("?");
    let n = 1 << 22;
    let a: Vec<i16> = (0..n).map(|i| (i % 7) as i16 - 3).collect();
    let b: Vec<i16> = (0..n).map(|i| (i % 5) as i16 - 2).collect();
    let t = Instant::now();
    let mut s = 0i32;
    for _ in 0..100 {
        s = s.wrapping_add(dot(std::hint::black_box(&a), std::hint::black_box(&b)));
    }
    let dt = t.elapsed().as_secs_f64();
    println!("vsoma [{build}]  resultado {s}  tempo {dt:.3} s  ({:.2} G mult-soma/s)", 100.0 * n as f64 / dt / 1e9);
}
