//! T2 code size and instruction-cache behaviour of the per-iteration kernels (perf 4).
//!
//!   FS_SLOTS=1 <remote runner> 'cargo run --release -p fs-jit --example jit_icache [reps] [thrash_kb]'
//!
//! On the captured benchmark matrices (private; `$FASTSPICE_REF`), our order after reorder, the
//! asym partition of `jit_bench`, and on engine programs given as `ENGINE=prefix,...` (pattern
//! and values dumped at the engine's reorder points by a temporary hook, see `cases`). 65 changed
//! ITER entries per call. Per kernel: ops, code bytes, bytes per op. Timing (rusage cycles, or
//! retired instructions with `INSTR=1`; best of 7 x `reps`) of factor_iter + solve_iter:
//! - hot (2 sets): two value sets alternating, back to back (the README's isolated figure);
//! - hot (16 sets, random): one of 16 perturbed value sets per call (non-repeating skip pattern);
//! - I-cold / D-cold / I+D-cold: the random pattern after a straight-line instruction thrasher of
//!   `thrash_kb` KB (default 256, > the M4's 192 KB L1i) and/or a 1 MB data sweep, as the device
//!   evaluation does in the engine; the thrashers' own time is subtracted.
//!
//! `MIX=1` prints the instruction mix of factor_iter/solve_iter (`MIX=n`: also 120 lines of
//! factor_iter disassembly from line n; `MIXS=n`: 120 lines of solve_iter from line n). Every
//! configuration is checked bitwise against T0 first. Prints numbers only.
#![allow(unsafe_code, clippy::disallowed_methods)]

use std::path::PathBuf;
use std::sync::Arc;

use cranelift_codegen::ir::{AbiParam, InstBuilder, types};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Linkage, Module, default_libcall_names};
use fs_jit::{JitOptions, Kernel, LuJit};
use fs_lu::{Numeric, Pattern, PivotParams, Symbolic, Tier, matfile, verify};

const PRM: PivotParams = PivotParams::DEFAULT;

#[cfg(target_os = "macos")]
fn cycles() -> u64 {
    unsafe extern "C" {
        fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut u64) -> i32;
        fn getpid() -> i32;
    }
    let mut buf = [0u64; 64];
    // SAFETY: RUSAGE_INFO_V4 (flavor 4) writes a rusage_info_v4 (< 512 bytes) into the buffer.
    let r = unsafe { proc_pid_rusage(getpid(), 4, buf.as_mut_ptr()) };
    if r != 0 {
        return 0;
    }
    if INSTR.load(std::sync::atomic::Ordering::Relaxed) {
        buf[31]
    } else {
        buf[32]
    }
}

/// `INSTR=1`: count retired instructions (ri_instructions) instead of cycles.
static INSTR: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(not(target_os = "macos"))]
fn cycles() -> u64 {
    // no cycle counter: nanoseconds (relative comparisons only)
    use std::sync::OnceLock;
    static T0: OnceLock<std::time::Instant> = OnceLock::new();
    T0.get_or_init(std::time::Instant::now).elapsed().as_nanos() as u64
}

fn best<F: FnMut()>(reps: usize, mut f: F) -> f64 {
    let mut b = f64::INFINITY;
    for _ in 0..7 {
        let c0 = cycles();
        for _ in 0..reps {
            f();
        }
        b = b.min((cycles() - c0) as f64 / reps as f64);
    }
    b
}

fn bits(v: &[f64]) -> Vec<u64> {
    v.iter().map(|x| x.to_bits()).collect()
}

/// A straight-line function of ~`kb` KB of independent integer adds (8 chains), evicting L1i.
struct Thrash {
    _m: JITModule,
    f: unsafe extern "C" fn(i64) -> i64,
}

fn thrasher(kb: usize) -> Thrash {
    let mut fb = settings::builder();
    fb.set("opt_level", "none").unwrap();
    let isa = cranelift_native::builder()
        .unwrap()
        .finish(settings::Flags::new(fb))
        .unwrap();
    let mut m = JITModule::new(JITBuilder::with_isa(isa, default_libcall_names()));
    let mut cx = m.make_context();
    cx.func.signature.params.push(AbiParam::new(types::I64));
    cx.func.signature.returns.push(AbiParam::new(types::I64));
    let mut fc = FunctionBuilderContext::new();
    {
        let mut b = FunctionBuilder::new(&mut cx.func, &mut fc);
        let e = b.create_block();
        b.append_block_params_for_function_params(e);
        b.switch_to_block(e);
        let x = b.block_params(e)[0];
        let mut acc: Vec<_> = (0..8).map(|k| b.ins().iadd_imm(x, k)).collect();
        for i in 0..kb * 1024 / 4 {
            let k = i % 8;
            acc[k] = b.ins().iadd_imm(acc[k], (i % 1000) as i64 + 1);
        }
        let mut s = acc[0];
        for &a in &acc[1..] {
            s = b.ins().bxor(s, a);
        }
        b.ins().return_(&[s]);
        b.seal_all_blocks();
        b.finalize();
    }
    let id = m
        .declare_function("thrash", Linkage::Local, &cx.func.signature)
        .unwrap();
    m.define_function(id, &mut cx).unwrap();
    let bytes = cx.compiled_code().unwrap().code_info().total_size;
    m.clear_context(&mut cx);
    m.finalize_definitions().unwrap();
    let p = m.get_finalized_function(id);
    eprintln!("thrasher: {:.0} KB", bytes as f64 / 1024.0);
    // SAFETY: finalized function with signature (i64) -> i64 in the default call convention.
    let f = unsafe { std::mem::transmute::<*const u8, unsafe extern "C" fn(i64) -> i64>(p) };
    Thrash { _m: m, f }
}

type Case = (String, Pattern, Vec<f64>, Vec<f64>);

/// The captured benchmark matrices (asym partition), plus engine dumps `$ENGINE` =
/// `prefix1,prefix2,...` (files `<prefix>.pat` and `<prefix>.<program hash>` written by a
/// temporary `FS_P4_DUMP` hook in fs-core: pattern; values and rhs at each reorder).
fn cases() -> Vec<Case> {
    let mut out = Vec::new();
    let dir = PathBuf::from(std::env::var("FASTSPICE_REF").expect("FASTSPICE_REF"))
        .join("proto/newcore/kernel/data");
    for m in matfile::list(&dir).iter().map(String::as_str) {
        let cap = matfile::read(&dir.join(m)).expect("captured matrix");
        let nz = cap.nonzero();
        let set: std::collections::BTreeSet<(u32, u32)> =
            nz.iter().map(|&(r, c, _)| (r, c)).collect();
        let (mut nr, mut nc) = (vec![false; cap.n], vec![false; cap.n]);
        for &(r, c) in &set {
            if r != c && !set.contains(&(c, r)) {
                nr[r as usize] = true;
                nc[c as usize] = true;
            }
        }
        let pat = Pattern {
            n: cap.n,
            entries: set.iter().copied().collect(),
            nonlinear_row: nr,
            nonlinear_col: nc,
        };
        let sym = Symbolic::analyze(&pat).unwrap();
        let mut vals = vec![0.0; sym.n_slots()];
        for &(r, c, x) in &nz {
            vals[sym.slot(r, c).unwrap() as usize] = x;
        }
        out.push((m.to_string(), pat, vals, cap.rhs.clone()));
    }
    for pre in std::env::var("ENGINE")
        .unwrap_or_default()
        .split(',')
        .filter(|s| !s.is_empty())
    {
        let txt = std::fs::read_to_string(format!("{pre}.pat")).expect("pattern dump");
        let mut l = txt.lines();
        let n: usize = l.next().unwrap().parse().unwrap();
        let nums: Vec<u32> = l
            .next()
            .unwrap()
            .split_whitespace()
            .map(|x| x.parse().unwrap())
            .collect();
        let bools = |s: &str| s.bytes().map(|b| b == b'1').collect::<Vec<_>>();
        let pat = Pattern {
            n,
            entries: nums.chunks(2).map(|c| (c[0], c[1])).collect(),
            nonlinear_row: bools(l.next().unwrap()),
            nonlinear_col: bools(l.next().unwrap()),
        };
        let p = std::path::Path::new(pre);
        let stem = p.file_name().unwrap().to_str().unwrap().to_string();
        let mut files: Vec<_> = std::fs::read_dir(p.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().into_string().unwrap())
            .filter(|f| f.starts_with(&format!("{stem}.")) && !f.ends_with(".pat"))
            .collect();
        files.sort();
        for f in files {
            let t = std::fs::read_to_string(p.parent().unwrap().join(&f)).unwrap();
            let mut l = t.lines();
            let hx = |s: &str| -> Vec<f64> {
                s.split_whitespace()
                    .map(|x| f64::from_bits(u64::from_str_radix(x, 16).unwrap()))
                    .collect()
            };
            let vals = hx(l.next().unwrap());
            let rhs = hx(l.next().unwrap());
            out.push((f, pat.clone(), vals, rhs[1..].to_vec()));
        }
    }
    out
}

fn main() {
    let reps: usize = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(5000);
    let tkb: usize = std::env::args()
        .nth(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(256);
    INSTR.store(
        std::env::var("INSTR").is_ok(),
        std::sync::atomic::Ordering::Relaxed,
    );
    let th = thrasher(tkb);
    let mut sink = 0i64;
    // SAFETY: the thrasher touches no memory.
    let mut thrash = || sink = unsafe { (th.f)(sink) };
    let t_alone = best(reps, &mut thrash);
    println!("thrasher {tkb} KB alone: {t_alone:.0} cycles");
    // data thrasher: read 1 MB (one load per 64-byte line), evicting L1D (128 KB)
    let dbuf = vec![1u64; 1 << 17];
    let mut dsink = 0u64;
    let mut dthrash = || {
        let mut a = 0u64;
        for i in (0..dbuf.len()).step_by(8) {
            a = a.wrapping_add(dbuf[i]);
        }
        dsink = dsink.wrapping_add(std::hint::black_box(a));
    };
    let d_alone = best(reps, &mut dthrash);
    println!("data thrasher 1 MB alone: {d_alone:.0} cycles");
    let nchg = 65;
    println!(
        "\n| matrix | tier | factor_iter KB / ops | solve_iter KB / ops | step KB | B/op iter | fwd/loads iter | hot (2 sets) | hot (16 sets, random) | I-cold | D-cold | I+D-cold |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|---|---|");
    for (m, pat, vals, rhs) in cases() {
        let sym = Symbolic::analyze(&pat).unwrap();
        let iter_slots: Vec<usize> = pat
            .entries
            .iter()
            .filter(|&&(r, c)| pat.nonlinear_row[r as usize] && pat.nonlinear_col[c as usize])
            .map(|&(r, c)| sym.slot(r, c).unwrap() as usize)
            .filter(|&s| vals[s] != 0.0)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        let step = (iter_slots.len() / nchg).max(1);
        let mut va = vals.clone();
        for &s in iter_slots.iter().step_by(step).take(nchg) {
            va[s] *= 1.0 + 1e-6;
        }
        let vb = vals.clone();
        let rhs = &rhs[..];
        let mut t0 = Numeric::new(&sym, Tier::Ref);
        t0.reorder(&vals, PRM).unwrap();
        for tier in [1, 2] {
            let mut t = Numeric::new(&sym, Tier::Tape);
            t.reorder(&vals, PRM).unwrap();
            let mut sizes = String::from("| | | | |");
            if tier == 2 {
                let j = Arc::new(
                    LuJit::compile_kernels(
                        &t.export_program(),
                        &JitOptions::default(),
                        &LuJit::TRANSIENT,
                    )
                    .unwrap(),
                );
                if std::env::var("MIX").is_ok() {
                    let jd = LuJit::compile_kernels(
                        &t.export_program(),
                        &JitOptions {
                            disasm: true,
                            ..Default::default()
                        },
                        &LuJit::TRANSIENT,
                    )
                    .unwrap();
                    for k in [Kernel::FactorIter, Kernel::SolveIter] {
                        let mut h = std::collections::BTreeMap::<String, usize>::new();
                        for l in jd.disasm(k).unwrap().lines() {
                            let l = l.trim();
                            if l.is_empty() || l.starts_with(';') || l.ends_with(':') {
                                continue;
                            }
                            let w = l.split_whitespace().next().unwrap_or("");
                            *h.entry(w.to_string()).or_default() += 1;
                        }
                        let mut v: Vec<_> = h.into_iter().collect();
                        v.sort_by_key(|a| std::cmp::Reverse(a.1));
                        let tot: usize = v.iter().map(|x| x.1).sum();
                        let s: Vec<String> =
                            v.iter().take(16).map(|(w, c)| format!("{w} {c}")).collect();
                        println!("mix {m} {} ({tot}): {}", k.name(), s.join(", "));
                    }
                    if let Ok(n) = std::env::var("MIX").map(|s| s.parse::<usize>().unwrap_or(0))
                        && n > 0
                    {
                        let d = jd.disasm(Kernel::FactorIter).unwrap();
                        for l in d.lines().skip(n).take(120) {
                            println!("  {l}");
                        }
                    }
                    if let Ok(n) = std::env::var("MIXS").map(|s| s.parse::<usize>().unwrap_or(0)) {
                        let d = jd.disasm(Kernel::SolveIter).unwrap();
                        for l in d.lines().skip(n).take(120) {
                            println!("  {l}");
                        }
                    }
                }
                let r = j.report();
                let g = |k| r.get(k).unwrap();
                let (fi, si) = (g(Kernel::FactorIter), g(Kernel::SolveIter));
                let (fs, ss) = (g(Kernel::FactorStep), g(Kernel::SolveStep));
                let kb = |b: usize| b as f64 / 1024.0;
                sizes = format!(
                    "| {:.0} / {} | {:.0} / {} | {:.0} | {:.1} | {}/{} |",
                    kb(fi.code_bytes),
                    fi.ops,
                    kb(si.code_bytes),
                    si.ops,
                    kb(fs.code_bytes + ss.code_bytes),
                    (fi.code_bytes + si.code_bytes) as f64 / (fi.ops + si.ops) as f64,
                    fi.forwarded + si.forwarded,
                    fi.loads + si.loads,
                );
                assert!(t.attach_kernels(j));
            }
            t.factor_step(&vals, PRM).unwrap();
            t.solve_step(rhs);
            t0.factor_step(&vals, PRM).unwrap();
            t0.solve_step(rhs);
            for v in [&va, &vb, &va] {
                t.factor_iter(v, PRM).unwrap();
                t0.factor_iter(v, PRM).unwrap();
                assert_eq!(verify::ir_entries(&t), verify::ir_entries(&t0));
                let (mut x0, mut x1) = (rhs.to_vec(), rhs.to_vec());
                t0.solve_iter(&mut x0);
                t.solve_iter(&mut x1);
                assert_eq!(bits(&x0), bits(&x1), "T{tier} != T0");
            }
            let mut b = rhs.to_vec();
            let mut flip = false;
            let mut pair = |t: &mut Numeric| {
                flip = !flip;
                t.factor_iter(if flip { &va } else { &vb }, PRM).unwrap();
                b.copy_from_slice(rhs);
                t.solve_iter(&mut b);
                std::hint::black_box(&b);
            };
            let hot = best(reps, || pair(&mut t));
            // non-repeating skip pattern: one of 16 perturbed value sets per call (LCG)
            let mut lcg = 12345u64;
            let mut next = move || {
                lcg = lcg
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                (lcg >> 33) as usize
            };
            let vars: Vec<Vec<f64>> = (0..16)
                .map(|_| {
                    let mut v = vals.clone();
                    for _ in 0..nchg {
                        let s = iter_slots[next() % iter_slots.len()];
                        v[s] *= 1.0 + 1e-6;
                    }
                    v
                })
                .collect();
            let mut b2 = rhs.to_vec();
            let mut rpair = |t: &mut Numeric| {
                t.factor_iter(&vars[next() % 16], PRM).unwrap();
                b2.copy_from_slice(rhs);
                t.solve_iter(&mut b2);
                std::hint::black_box(&b2);
            };
            let rhot = best(reps, || rpair(&mut t));
            let ic = best(reps, || {
                thrash();
                rpair(&mut t);
            }) - t_alone;
            let dc = best(reps, || {
                dthrash();
                rpair(&mut t);
            }) - d_alone;
            let idc = best(reps, || {
                thrash();
                dthrash();
                rpair(&mut t);
            }) - t_alone
                - d_alone;
            println!(
                "| {m} | T{tier} {sizes} {hot:.0} | {rhot:.0} | {ic:.0} | {dc:.0} | {idc:.0} |"
            );
        }
    }
    std::hint::black_box((sink, dsink));
}
