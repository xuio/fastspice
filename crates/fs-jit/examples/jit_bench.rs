//! T2 benchmark on the captured benchmark matrices (private; needs `$FASTSPICE_REF`), plus
//! compile-time scaling on generated MNA matrices.
//!
//!   FS_SLOTS=1 <remote runner> 'cargo run --release -p fs-jit --example jit_bench [reps] [sweep]'
//!
//! Timing as fs-lu's `lu_bench`: rusage cycles (`ri_cycles`), best of 7 batches of `reps`.
//! Factor times include reading the values (T1: its copy-in pass). Every configuration is checked
//! bitwise against T0 before it is timed. Prints numbers only (the matrices are private).
#![allow(unsafe_code, clippy::disallowed_methods)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use fs_jit::{JitOptions, Kernel, LuJit, OptLevel, Regalloc};
use fs_lu::mnagen::{self, MnaOpts};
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
    buf[32]
}

#[cfg(not(target_os = "macos"))]
fn cycles() -> u64 {
    0
}

fn best<F: FnMut()>(reps: usize, mut f: F) -> f64 {
    let mut b = f64::INFINITY;
    for _ in 0..7 {
        let c0 = cycles();
        for _ in 0..reps {
            f();
        }
        let c = (cycles() - c0) as f64 / reps as f64;
        if c < b {
            b = c;
        }
    }
    b
}

fn bits(v: &[f64]) -> Vec<u64> {
    v.iter().map(|x| x.to_bits()).collect()
}

fn ms(ns: u64) -> f64 {
    ns as f64 / 1e6
}

/// Full factor + solve: T1 vs T2 (several option sets), compile times.
fn full_case(
    label: &str,
    sym: &Symbolic,
    vals: &[f64],
    rhs: &[f64],
    reorder: bool,
    reps: usize,
    sweep: bool,
) {
    let mut t0 = Numeric::new(sym, Tier::Ref);
    let mut t1 = Numeric::new(sym, Tier::Tape);
    if reorder {
        t0.reorder(vals, PRM).unwrap();
        t1.reorder(vals, PRM).unwrap();
    } else {
        t0.factor(vals, PRM).unwrap();
        t1.factor(vals, PRM).unwrap();
    }
    let mut x0 = rhs.to_vec();
    t0.solve(&mut x0);
    let want = verify::ir_entries(&t0);
    let pr = t1.export_program();
    let mut b = rhs.to_vec();
    let f1 = best(reps, || t1.factor(vals, PRM).unwrap());
    let s1 = best(reps, || {
        b.copy_from_slice(rhs);
        t1.solve(&mut b);
        std::hint::black_box(&b);
    });
    let bcopy = best(reps, || {
        b.copy_from_slice(rhs);
        std::hint::black_box(&b);
    });
    let mut configs: Vec<(String, JitOptions)> =
        vec![("default (none)".into(), JitOptions::default())];
    configs.push((
        "chunk4000".into(),
        JitOptions {
            chunk_ops: 4000,
            ..Default::default()
        },
    ));
    if sweep {
        for w in [0usize, 8, 16, 32, 128, 1 << 30] {
            configs.push((
                format!("w{w}"),
                JitOptions {
                    window: w,
                    ..Default::default()
                },
            ));
        }
        for c in [1000usize, 2000, 8000, 64000] {
            configs.push((
                format!("chunk{c}"),
                JitOptions {
                    chunk_ops: c,
                    ..Default::default()
                },
            ));
        }
    }
    configs.push((
        "speed".into(),
        JitOptions {
            opt_level: OptLevel::Speed,
            ..Default::default()
        },
    ));
    configs.push((
        "single_pass, no verifier".into(),
        JitOptions {
            regalloc: Regalloc::SinglePass,
            verifier: false,
            ..Default::default()
        },
    ));
    configs.push((
        "no verifier".into(),
        JitOptions {
            verifier: false,
            ..Default::default()
        },
    ));
    let info = t1.info();
    println!(
        "\n### {label}: n {} entries {} pairs {} fwd/bwd {}/{}\n\nT1: factor {f1:.0} + solve {:.0} = **{:.0}** cycles\n",
        info.n,
        info.entries,
        info.pairs,
        info.fwd,
        info.bwd,
        s1 - bcopy,
        f1 + s1 - bcopy
    );
    println!(
        "| T2 options | factor | solve | factor + solve | vs T1 | compile ms (factor / solve / all 6) | factor ops / all ops | chunks | code KB | loads / forwarded (factor) |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|");
    for (name, o) in &configs {
        let t = Instant::now();
        let j = Arc::new(LuJit::compile(&pr, o).expect("compile"));
        let total = t.elapsed().as_secs_f64() * 1e3;
        let mut t2 = Numeric::new(sym, Tier::Tape);
        if reorder {
            t2.reorder(vals, PRM).unwrap();
        }
        assert!(t2.attach_kernels(j.clone()));
        t2.factor(vals, PRM).unwrap();
        assert_eq!(verify::ir_entries(&t2), want, "T2 factor != T0 ({name})");
        let mut x2 = rhs.to_vec();
        t2.solve(&mut x2);
        assert_eq!(bits(&x2), bits(&x0), "T2 solve != T0 ({name})");
        let f2 = best(reps, || t2.factor(vals, PRM).unwrap());
        let s2 = best(reps, || {
            b.copy_from_slice(rhs);
            t2.solve(&mut b);
            std::hint::black_box(&b);
        });
        let r = j.report();
        let kf = r.get(Kernel::Factor).unwrap();
        let ks = r.get(Kernel::Solve).unwrap();
        let code: usize = r.kernels.iter().map(|k| k.1.code_bytes).sum();
        println!(
            "| {name} | {f2:.0} | {:.0} | **{:.0}** | {:.2}x | {:.1} / {:.1} / {total:.1} | {} / {} | {} | {:.0} | {} / {} |",
            s2 - bcopy,
            f2 + s2 - bcopy,
            (f1 + s1) / (f2 + s2),
            ms(kf.compile_ns),
            ms(ks.compile_ns),
            kf.ops,
            r.total_ops(),
            kf.chunks,
            code as f64 / 1024.0,
            kf.loads,
            kf.forwarded
        );
    }
}

/// Per-step / per-iteration split (asym partition as in `lu_bench`): T1 vs T2.
fn partial_case(
    label: &str,
    pat: &Pattern,
    ent: &[(u32, u32, f64)],
    rhs: &[f64],
    reps: usize,
    nchg: usize,
) {
    let sym = Symbolic::analyze(pat).unwrap();
    let mut vals = vec![0.0; sym.n_slots()];
    for &(r, c, x) in ent {
        vals[sym.slot(r, c).unwrap() as usize] = x;
    }
    let iter_slots: Vec<usize> = ent
        .iter()
        .filter(|&&(r, c, _)| pat.nonlinear_row[r as usize] && pat.nonlinear_col[c as usize])
        .map(|&(r, c, _)| sym.slot(r, c).unwrap() as usize)
        .collect();
    let step = (iter_slots.len() / nchg.max(1)).max(1);
    let mut va = vals.clone();
    for &s in iter_slots.iter().step_by(step).take(nchg) {
        va[s] *= 1.0 + 1e-6;
    }
    let vb = vals.clone();
    let mut t0 = Numeric::new(&sym, Tier::Ref);
    t0.reorder(&vals, PRM).unwrap();
    let mut row = Vec::new();
    let mut compile_ms = 0.0;
    let mut info = None;
    for tier in [1, 2] {
        let mut t = Numeric::new(&sym, Tier::Tape);
        t.reorder(&vals, PRM).unwrap();
        if tier == 2 {
            let tc = Instant::now();
            // the transient loop needs only the step/iteration kernels
            let j = Arc::new(
                LuJit::compile_kernels(
                    &t.export_program(),
                    &JitOptions::default(),
                    &LuJit::TRANSIENT,
                )
                .unwrap(),
            );
            compile_ms = tc.elapsed().as_secs_f64() * 1e3;
            assert!(t.attach_kernels(j));
        }
        info = Some(t.info());
        // bitwise against T0 on the alternating sequence
        t.factor_step(&vals, PRM).unwrap();
        t.solve_step(rhs);
        for v in [&va, &vb, &va] {
            t.factor_iter(v, PRM).unwrap();
            t0.factor_iter(v, PRM).unwrap();
            assert_eq!(
                verify::ir_entries(&t),
                verify::ir_entries(&t0),
                "partial factor"
            );
            let (mut x0, mut x1) = (rhs.to_vec(), rhs.to_vec());
            t0.solve_iter(&mut x0);
            t.solve_iter(&mut x1);
            assert_eq!(bits(&x0), bits(&x1), "partial != T0");
        }
        let fstep = best(reps, || t.factor_step(&vals, PRM).unwrap());
        t.factor_iter(&vals, PRM).unwrap();
        let sstep = best(reps, || t.solve_step(rhs));
        let mut flip = false;
        let fiter = best(reps, || {
            flip = !flip;
            t.factor_iter(if flip { &va } else { &vb }, PRM).unwrap();
        });
        let fsame = best(reps, || t.factor_iter(&vb, PRM).unwrap());
        let mut b = rhs.to_vec();
        let siter = best(reps, || {
            b.copy_from_slice(rhs);
            t.solve_iter(&mut b);
            std::hint::black_box(&b);
        });
        let bcopy = best(reps, || {
            b.copy_from_slice(rhs);
            std::hint::black_box(&b);
        });
        row.push((fstep, sstep, fiter, fsame, siter - bcopy));
    }
    let info = info.unwrap();
    for (i, r) in row.iter().enumerate() {
        println!(
            "| {label} | {} | {} | {nchg} | T{} | {:.0} + {:.0} | {:.0} | {:.0} | {:.0} | **{:.0}** | {} |",
            info.p,
            info.n_block,
            i + 1,
            r.0,
            r.1,
            r.2,
            r.3,
            r.4,
            r.2 + r.4,
            if i == 1 {
                format!("{compile_ms:.1}")
            } else {
                "".into()
            }
        );
    }
}

/// Compile time vs op count on generated MNA matrices (cost-model input).
fn scaling() {
    println!(
        "\n## compile time vs size (generated mixed MNA, after reorder; all 6 kernels)\n\n| nodes | n | entries | ops (6 kernels) | default (none) ms | none, no verifier ms | none, no verifier, single_pass ms |"
    );
    println!("|---|---|---|---|---|---|---|");
    let mut pts = Vec::new();
    for nodes in [25usize, 50, 100, 200, 300, 400] {
        let m = mnagen::mna(&MnaOpts::mixed(nodes), 17 + nodes as u64);
        let Ok(sym) = Symbolic::analyze(&m.pattern()) else {
            continue;
        };
        let v = m.values(&sym);
        let mut t = Numeric::new(&sym, Tier::Tape);
        if t.reorder(&v, PRM).is_err() {
            continue;
        }
        let pr = t.export_program();
        let mut row = Vec::new();
        let mut ops = 0;
        for o in [
            JitOptions::default(),
            JitOptions {
                verifier: false,
                ..Default::default()
            },
            JitOptions {
                verifier: false,
                regalloc: Regalloc::SinglePass,
                ..Default::default()
            },
        ] {
            let mut b = f64::INFINITY;
            for _ in 0..3 {
                let tc = Instant::now();
                let j = LuJit::compile(&pr, &o).unwrap();
                ops = j.report().total_ops();
                b = b.min(tc.elapsed().as_secs_f64() * 1e3);
            }
            row.push(b);
        }
        pts.push((ops as f64, row[0], row[1], row[2]));
        println!(
            "| {nodes} | {} | {} | {ops} | {:.1} | {:.1} | {:.1} |",
            pr.n, pr.nent, row[0], row[1], row[2]
        );
    }
    for (i, name) in [
        (1, "default"),
        (2, "no verifier"),
        (3, "no verifier, single_pass"),
    ] {
        // least squares ms = a + b * kops
        let n = pts.len() as f64;
        let get = |p: &(f64, f64, f64, f64)| match i {
            1 => p.1,
            2 => p.2,
            _ => p.3,
        };
        let sx: f64 = pts.iter().map(|p| p.0 / 1e3).sum();
        let sy: f64 = pts.iter().map(get).sum();
        let sxx: f64 = pts.iter().map(|p| (p.0 / 1e3) * (p.0 / 1e3)).sum();
        let sxy: f64 = pts.iter().map(|p| p.0 / 1e3 * get(p)).sum();
        let b = (n * sxy - sx * sy) / (n * sxx - sx * sx);
        let a = (sy - b * sx) / n;
        println!("fit {name}: ms = {a:.2} + {b:.3} * kops");
    }
}

fn main() {
    let reps: usize = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(20000);
    let sweep = std::env::args().nth(2).is_some_and(|s| s == "sweep");
    {
        let c0 = cycles();
        let t = Instant::now();
        let mut x = 0.0f64;
        while t.elapsed().as_millis() < 200 {
            x += 1.0;
        }
        std::hint::black_box(x);
        println!(
            "calibration: {:.2} Gcycles/s (rusage ri_cycles)",
            (cycles() - c0) as f64 / t.elapsed().as_secs_f64() / 1e9
        );
    }
    let Ok(r) = std::env::var("FASTSPICE_REF") else {
        eprintln!("FASTSPICE_REF unset: scaling only");
        scaling();
        return;
    };
    let dir = PathBuf::from(r).join("proto/newcore/kernel/data");
    println!("\n## full factor + solve (cycles, value read-in included)");
    for m in matfile::list(&dir).iter().map(String::as_str) {
        let cap = matfile::read(&dir.join(m)).expect("captured matrix");
        let mk = |ent: &[(u32, u32, f64)]| Pattern {
            n: cap.n,
            entries: ent.iter().map(|&(r, c, _)| (r, c)).collect(),
            ..Default::default()
        };
        let vals_of = |sym: &Symbolic, ent: &[(u32, u32, f64)]| {
            let mut v = vec![0.0; sym.n_slots()];
            for &(r, c, x) in ent {
                v[sym.slot(r, c).unwrap() as usize] = x;
            }
            v
        };
        let nz = cap.nonzero();
        let sym_a = Symbolic::analyze_with_sequence(&mk(&cap.entries), &cap.piv, cap.n).unwrap();
        let va = vals_of(&sym_a, &cap.entries);
        full_case(
            &format!("{m}: Sparse order + pattern"),
            &sym_a,
            &va,
            &cap.rhs,
            false,
            reps,
            sweep,
        );
        let sym_b = Symbolic::analyze(&mk(&nz)).unwrap();
        let vb = vals_of(&sym_b, &nz);
        full_case(
            &format!("{m}: after reorder (static+Markowitz)"),
            &sym_b,
            &vb,
            &cap.rhs,
            true,
            reps,
            false,
        );
    }
    println!(
        "\n## per step / per iteration (asym partition as lu_bench)\n\n| matrix | p | N-block entries | changed ITER entries | tier | factor_step + solve_step | factor_iter (changing) | factor_iter (unchanged) | solve_iter | iter total | compile ms |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|---|");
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
        for nchg in [65, 250] {
            partial_case(m, &pat, &nz, &cap.rhs, reps, nchg);
        }
    }
    scaling();
}
