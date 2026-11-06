//! Throughput and latency of fs-libm (scalar, array = NEON pairs) vs the system libm (std, which
//! calls Apple's libm on macOS):
//!
//!   FS_SLOTS=1 <remote runner> 'cargo run --release -p fs-libm --example bench [-- fn ...]'
//!
//! Cycles: the core clock is calibrated in-process with a dependent chain of integer adds (one
//! cycle each on Apple P-cores), cycles/element = time * f / elements. Throughput: independent
//! elements from a 1024-entry array in the function's typical range (stays in L1). Latency:
//! x_{i+1} = in[i] + 0 * f(x_i), minus the same chain around an empty non-inlined function.
//! Best of 7 trials. Run single-threaded (QoS user-interactive on macOS).
#![allow(clippy::disallowed_methods, unsafe_code)]

use std::hint::black_box;
use std::time::Instant;

const N: usize = 1024;
const REPS: usize = 2000;
const TRIALS: usize = 7;

#[cfg(target_arch = "aarch64")]
fn calib_hz() -> f64 {
    let mut best = 0.0f64;
    for _ in 0..5 {
        let n: u64 = 50_000_000;
        let mut a: u64 = 0;
        let t0 = Instant::now();
        let mut i = 0;
        while i < n {
            // SAFETY: register-only integer adds, no memory access.
            unsafe {
                core::arch::asm!(
                    "add {0}, {0}, #1", "add {0}, {0}, #1", "add {0}, {0}, #1", "add {0}, {0}, #1",
                    "add {0}, {0}, #1", "add {0}, {0}, #1", "add {0}, {0}, #1", "add {0}, {0}, #1",
                    inout(reg) a,
                );
            }
            i += 8;
        }
        black_box(a);
        let hz = n as f64 / t0.elapsed().as_secs_f64();
        if hz > best {
            best = hz;
        }
    }
    best
}
#[cfg(not(target_arch = "aarch64"))]
fn calib_hz() -> f64 {
    3.0e9 // not calibrated on this architecture
}

#[cfg(target_os = "macos")]
fn set_qos() {
    unsafe extern "C" {
        fn pthread_set_qos_class_self_np(qos: u32, rel: i32) -> i32;
    }
    // SAFETY: plain libSystem call; QOS_CLASS_USER_INTERACTIVE = 0x21.
    unsafe {
        pthread_set_qos_class_self_np(0x21, 0);
    }
}
#[cfg(not(target_os = "macos"))]
fn set_qos() {}

fn best_of(mut f: impl FnMut()) -> f64 {
    let mut best = f64::INFINITY;
    for _ in 0..TRIALS {
        let t0 = Instant::now();
        f();
        let t = t0.elapsed().as_secs_f64();
        if t < best {
            best = t;
        }
    }
    best
}

#[inline(never)]
fn empty(x: f64) -> f64 {
    black_box(x)
}

struct Row {
    name: &'static str,
    ours: f64,
    arr: f64,
    sys: f64,
    lat: f64,
    lat_sys: f64,
}

fn inputs(lo: f64, hi: f64, seed: u64) -> Vec<f64> {
    let mut s = seed;
    (0..N)
        .map(|_| {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            lo + (hi - lo) * ((s >> 11) as f64 / 9007199254740992.0)
        })
        .collect()
}

macro_rules! bench1 {
    ($rows:ident, $hz:ident, $want:ident, $name:ident, $sys:expr, $lo:expr, $hi:expr) => {
        if $want.is_empty() || $want.iter().any(|w| w == stringify!($name)) {
            let x = inputs($lo, $hi, 1);
            let mut out = vec![0.0; N];
            let per = |t: f64| t * $hz / (REPS * N) as f64;
            let ours = per(best_of(|| {
                for _ in 0..REPS {
                    let xs = black_box(&x);
                    for i in 0..N {
                        out[i] = fs_libm::$name(xs[i]);
                    }
                    black_box(&mut out);
                }
            }));
            let arr = per(best_of(|| {
                for _ in 0..REPS {
                    fs_libm::array::$name(&mut out, black_box(&x));
                    black_box(&mut out);
                }
            }));
            let sys = per(best_of(|| {
                for _ in 0..REPS {
                    let xs = black_box(&x);
                    for i in 0..N {
                        out[i] = ($sys)(xs[i]);
                    }
                    black_box(&mut out);
                }
            }));
            let chain = |f: &dyn Fn(f64) -> f64| {
                per(best_of(|| {
                    for _ in 0..REPS {
                        let xs = black_box(&x);
                        let mut v = xs[0];
                        for i in 0..N {
                            v = xs[i] + 0.0 * f(v);
                        }
                        black_box(v);
                    }
                }))
            };
            let base = chain(&|v| empty(v));
            let lat = chain(&|v| fs_libm::$name(v)) - base;
            let lat_sys = chain(&|v| ($sys)(v)) - base;
            $rows.push(Row {
                name: stringify!($name),
                ours,
                arr,
                sys,
                lat,
                lat_sys,
            });
        }
    };
}

macro_rules! bench2 {
    ($rows:ident, $hz:ident, $want:ident, $name:ident, $sys:expr, $lo:expr, $hi:expr, $lo2:expr, $hi2:expr) => {
        if $want.is_empty() || $want.iter().any(|w| w == stringify!($name)) {
            let x = inputs($lo, $hi, 1);
            let y = inputs($lo2, $hi2, 2);
            let mut out = vec![0.0; N];
            let per = |t: f64| t * $hz / (REPS * N) as f64;
            let ours = per(best_of(|| {
                for _ in 0..REPS {
                    let (xs, ys) = black_box((&x, &y));
                    for i in 0..N {
                        out[i] = fs_libm::$name(xs[i], ys[i]);
                    }
                    black_box(&mut out);
                }
            }));
            let arr = per(best_of(|| {
                for _ in 0..REPS {
                    fs_libm::array::$name(&mut out, black_box(&x), black_box(&y));
                    black_box(&mut out);
                }
            }));
            let sys = per(best_of(|| {
                for _ in 0..REPS {
                    let (xs, ys) = black_box((&x, &y));
                    for i in 0..N {
                        out[i] = ($sys)(xs[i], ys[i]);
                    }
                    black_box(&mut out);
                }
            }));
            let chain = |f: &dyn Fn(f64, f64) -> f64| {
                per(best_of(|| {
                    for _ in 0..REPS {
                        let (xs, ys) = black_box((&x, &y));
                        let mut v = xs[0];
                        for i in 0..N {
                            v = xs[i] + 0.0 * f(v, ys[i]);
                        }
                        black_box(v);
                    }
                }))
            };
            let base = chain(&|v, _| empty(v));
            let lat = chain(&|v, w| fs_libm::$name(v, w)) - base;
            let lat_sys = chain(&|v, w| ($sys)(v, w)) - base;
            $rows.push(Row {
                name: stringify!($name),
                ours,
                arr,
                sys,
                lat,
                lat_sys,
            });
        }
    };
}

unsafe extern "C" {
    fn erf(x: f64) -> f64;
    fn erfc(x: f64) -> f64;
}
fn sys_erf(x: f64) -> f64 {
    // SAFETY: plain C libm function.
    unsafe { erf(x) }
}
fn sys_erfc(x: f64) -> f64 {
    // SAFETY: plain C libm function.
    unsafe { erfc(x) }
}

fn main() {
    set_qos();
    let want: Vec<String> = std::env::args().skip(1).collect();
    let hz = calib_hz();
    let mut rows = Vec::new();
    bench1!(rows, hz, want, exp, f64::exp, -50.0, 50.0);
    bench1!(rows, hz, want, exp2, f64::exp2, -60.0, 60.0);
    bench1!(rows, hz, want, expm1, f64::exp_m1, -2.0, 2.0);
    bench1!(rows, hz, want, log, f64::ln, 1e-6, 1e6);
    bench1!(rows, hz, want, log2, f64::log2, 1e-6, 1e6);
    bench1!(rows, hz, want, log10, f64::log10, 1e-6, 1e6);
    bench1!(rows, hz, want, log1p, f64::ln_1p, -0.5, 2.0);
    bench2!(rows, hz, want, pow, f64::powf, 0.0, 10.0, -5.0, 5.0);
    bench1!(rows, hz, want, sin, f64::sin, -10.0, 10.0);
    bench1!(rows, hz, want, cos, f64::cos, -10.0, 10.0);
    bench1!(rows, hz, want, tan, f64::tan, -10.0, 10.0);
    bench1!(rows, hz, want, asin, f64::asin, -1.0, 1.0);
    bench1!(rows, hz, want, acos, f64::acos, -1.0, 1.0);
    bench1!(rows, hz, want, atan, f64::atan, -4.0, 4.0);
    bench2!(rows, hz, want, atan2, f64::atan2, -4.0, 4.0, -4.0, 4.0);
    bench1!(rows, hz, want, sinh, f64::sinh, -5.0, 5.0);
    bench1!(rows, hz, want, cosh, f64::cosh, -5.0, 5.0);
    bench1!(rows, hz, want, tanh, f64::tanh, -5.0, 5.0);
    bench1!(rows, hz, want, asinh, f64::asinh, -5.0, 5.0);
    bench1!(rows, hz, want, acosh, f64::acosh, 1.0, 10.0);
    bench1!(rows, hz, want, atanh, f64::atanh, -0.99, 0.99);
    bench1!(rows, hz, want, cbrt, f64::cbrt, -10.0, 10.0);
    bench2!(rows, hz, want, hypot, f64::hypot, -10.0, 10.0, -10.0, 10.0);
    bench1!(rows, hz, want, erf, sys_erf, -4.0, 4.0);
    bench1!(rows, hz, want, erfc, sys_erfc, -4.0, 10.0);
    bench2!(
        rows,
        hz,
        want,
        fmod,
        |a: f64, b: f64| a % b,
        -100.0,
        100.0,
        -10.0,
        10.0
    );
    println!(
        "clock {:.2} GHz (add-chain calibration); cycles per element, best of {TRIALS}",
        hz * 1e-9
    );
    println!(
        "{:<7} | {:>8} {:>8} {:>8} {:>6} | {:>8} {:>8} {:>6}",
        "fn", "scalar", "array", "libm", "s/libm", "lat", "lat libm", "ratio"
    );
    for r in &rows {
        println!(
            "{:<7} | {:>8.1} {:>8.1} {:>8.1} {:>6.2} | {:>8.1} {:>8.1} {:>6.2}",
            r.name,
            r.ours,
            r.arr,
            r.sys,
            r.ours / r.sys,
            r.lat,
            r.lat_sys,
            r.lat / r.lat_sys
        );
    }
}
