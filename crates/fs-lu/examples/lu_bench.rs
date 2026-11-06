//! LU benchmark on the captured benchmark matrices (private; needs `$FASTSPICE_REF`).
//!
//!   FS_SLOTS=1 <remote runner> 'cargo run --release -p fs-lu --example lu_bench [reps]'
//!
//! Timing as rusage cycles (`ri_cycles`), best
//! of 7 batches of `reps`. Factor times include the copy-in of the values (values -> lu); the
//! copy alone is reported so it can be subtracted for comparison with the C numbers (which
//! subtract their value copy). Bitwise T0 == T1 is checked on every configuration.
#![allow(unsafe_code, clippy::disallowed_methods)]

use std::path::PathBuf;

use fs_lu::{Numeric, Pattern, PivotParams, ReorderOptions, Symbolic, Tier, matfile};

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
    buf[32] // ri_cycles: 16-byte uuid, then 30 u64 fields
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

struct Case {
    label: String,
    sym: Symbolic,
    vals: Vec<f64>,
    reorder: bool,
}

fn run_case(c: &Case, rhs: &[f64], sol: &[f64], reps: usize) {
    let mut t0 = Numeric::new(&c.sym, Tier::Ref);
    let mut t1 = Numeric::new(&c.sym, Tier::Tape);
    if c.reorder {
        t0.reorder(&c.vals, PRM).unwrap();
        t1.reorder(&c.vals, PRM).unwrap();
    } else {
        t0.factor(&c.vals, PRM).unwrap();
        t1.factor(&c.vals, PRM).unwrap();
    }
    let info = t1.info();
    let mut x0 = rhs.to_vec();
    let mut x1 = rhs.to_vec();
    t0.solve(&mut x0);
    t1.solve(&mut x1);
    assert_eq!(bits(&x0), bits(&x1), "T0 != T1 solve");
    let fe0: Vec<u64> = t0.factor_entries().iter().map(|e| e.2.to_bits()).collect();
    let fe1: Vec<u64> = t1.factor_entries().iter().map(|e| e.2.to_bits()).collect();
    assert_eq!(fe0, fe1, "T0 != T1 factor");
    let xm = sol.iter().fold(0.0f64, |m, &x| m.max(x.abs()));
    let err = x1
        .iter()
        .zip(sol)
        .fold(0.0f64, |m, (a, s)| m.max((a - s).abs()))
        / xm;
    let nent = info.entries as usize;
    let src = c.vals.clone();
    let _ = nent;
    let copy_plain = {
        let m = nent.min(src.len());
        let mut d2 = vec![0.0; m];
        best(reps, || {
            d2.copy_from_slice(&src[..m]);
            std::hint::black_box(&d2);
        })
    };
    let f0 = best(reps / 4 + 1, || {
        t0.factor(&c.vals, PRM).unwrap();
    });
    let s0 = best(reps / 4 + 1, || {
        let mut b = rhs.to_vec();
        t0.solve(&mut b);
        std::hint::black_box(&b);
    });
    let f1 = best(reps, || {
        t1.factor(&c.vals, PRM).unwrap();
    });
    let mut b = rhs.to_vec();
    let s1 = best(reps, || {
        b.copy_from_slice(rhs);
        t1.solve(&mut b);
        std::hint::black_box(&b);
    });
    let bcopy = best(reps, || {
        b.copy_from_slice(rhs);
        std::hint::black_box(&b);
    });
    println!(
        "| {} | {} | {} | {} | {}/{} | {:.0} + {:.0} = {:.0} | {:.0} + {:.0} = {:.0} | {:.0} | {:.0} | {:.1e} |",
        c.label,
        info.entries,
        info.pairs,
        info.entries - info.n,
        info.fwd,
        info.bwd,
        f0,
        s0,
        f0 + s0,
        f1,
        s1 - bcopy,
        f1 + s1 - bcopy,
        f1 - copy_plain + s1 - bcopy,
        copy_plain,
        err
    );
    eprintln!("  tape {}: {}", c.label, t1.tape_info());
}

/// Partial refactorization scenario: per "iteration" a subset of N-block ITER entries changes.
fn run_partial(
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
    let mut t1 = Numeric::new(&sym, Tier::Tape);
    let mut t0 = Numeric::new(&sym, Tier::Ref);
    t1.reorder(&vals, PRM).unwrap();
    t0.reorder(&vals, PRM).unwrap();
    let info = t1.info();
    // ITER slots: entries with N row and N column
    let iter_slots: Vec<usize> = ent
        .iter()
        .filter(|&&(r, c, _)| pat.nonlinear_row[r as usize] && pat.nonlinear_col[c as usize])
        .map(|&(r, c, _)| sym.slot(r, c).unwrap() as usize)
        .collect();
    let step = (iter_slots.len() / nchg.max(1)).max(1);
    let chg: Vec<usize> = iter_slots
        .iter()
        .step_by(step)
        .take(nchg)
        .copied()
        .collect();
    let mut va = vals.clone();
    for &s in &chg {
        va[s] *= 1.0 + 1e-6;
    }
    let vb = vals.clone();
    // bitwise check against T0 on the alternating sequence
    t1.factor_step(&vals, PRM).unwrap();
    t1.solve_step(rhs);
    for v in [&va, &vb, &va] {
        t1.factor_iter(v, PRM).unwrap();
        t0.factor_iter(v, PRM).unwrap();
        let (mut x0, mut x1) = (rhs.to_vec(), rhs.to_vec());
        t0.solve_iter(&mut x0);
        t1.solve_iter(&mut x1);
        assert_eq!(bits(&x0), bits(&x1), "partial != T0");
    }
    let fstep = best(reps, || {
        t1.factor_step(&vals, PRM).unwrap();
    });
    t1.factor_iter(&vals, PRM).unwrap();
    let mut b = rhs.to_vec();
    let sstep = best(reps, || {
        t1.solve_step(rhs);
    });
    let mut flip = false;
    let st0 = t1.stats();
    let fiter = best(reps, || {
        flip = !flip;
        t1.factor_iter(if flip { &va } else { &vb }, PRM).unwrap();
    });
    let st1 = t1.stats();
    let skipped =
        (st1.cols_skipped - st0.cols_skipped) as f64 / (st1.factor_iter - st0.factor_iter) as f64;
    let fsame = best(reps, || {
        t1.factor_iter(&vb, PRM).unwrap();
    });
    let siter = best(reps, || {
        b.copy_from_slice(rhs);
        t1.solve_iter(&mut b);
        std::hint::black_box(&b);
    });
    let sfull = best(reps, || {
        b.copy_from_slice(rhs);
        t1.solve(&mut b);
        std::hint::black_box(&b);
    });
    let ffull = best(reps, || {
        t1.factor(&vals, PRM).unwrap();
    });
    println!(
        "| {label} | {} | {} | {} | {nchg} | {:.0} + {:.0} | {:.0} ({:.0} of {} N cols skipped) | {:.0} | {:.0} | {:.0} + {:.0} = {:.0} | {:.0} |",
        info.p,
        info.n_block,
        info.pairs - info.pairs_l,
        fstep,
        sstep,
        fiter,
        skipped,
        info.n - info.p,
        fsame,
        siter,
        ffull,
        sfull,
        ffull + sfull,
        fiter + siter
    );
}

fn main() {
    let reps: usize = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(20000);
    let Ok(r) = std::env::var("FASTSPICE_REF") else {
        eprintln!("FASTSPICE_REF unset");
        return;
    };
    let dir = PathBuf::from(r).join("proto/newcore/kernel/data");
    {
        let c0 = cycles();
        let t = std::time::Instant::now();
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
    println!(
        "\n| matrix / order | entries | fma pairs | off-diag entries | fwd/bwd fma | T0 factor + solve | T1 factor + solve | T1 minus copy | copy | max err vs ngspice |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|");
    for m in matfile::list(&dir).iter().map(String::as_str) {
        let cap = matfile::read(&dir.join(m)).expect("captured matrix");
        let mk = |ent: &[(u32, u32, f64)], nr: Vec<bool>, nc: Vec<bool>| Pattern {
            n: cap.n,
            entries: ent.iter().map(|&(r, c, _)| (r, c)).collect(),
            nonlinear_row: nr,
            nonlinear_col: nc,
        };
        let vals_of = |sym: &Symbolic, ent: &[(u32, u32, f64)]| {
            let mut v = vec![0.0; sym.n_slots()];
            for &(r, c, x) in ent {
                v[sym.slot(r, c).unwrap() as usize] = x;
            }
            v
        };
        let nz = cap.nonzero();
        // (a) Sparse's order on Sparse's pattern: the program of gen_lu_spec.py
        let ps = mk(&cap.entries, vec![], vec![]);
        let sym_a = Symbolic::analyze_with_sequence(&ps, &cap.piv, cap.n).unwrap();
        let va = vals_of(&sym_a, &cap.entries);
        // (b) our static order on the nonzero pattern, (c) after reorder (hybrid fallback)
        let pn = mk(&nz, vec![], vec![]);
        let sym_b = Symbolic::analyze(&pn).unwrap();
        let vb = vals_of(&sym_b, &nz);
        let cases = [
            Case {
                label: format!("{m}: Sparse order + pattern"),
                sym: sym_a,
                vals: va,
                reorder: false,
            },
            Case {
                label: format!("{m}: static order, nonzero pattern"),
                sym: sym_b.clone(),
                vals: vb.clone(),
                reorder: false,
            },
            Case {
                label: format!("{m}: after reorder (static+Markowitz)"),
                sym: sym_b,
                vals: vb,
                reorder: true,
            },
        ];
        for c in &cases {
            run_case(c, &cap.rhs, &cap.sol, reps);
        }
        let _ = ReorderOptions::default();
    }
    println!(
        "\n## partial refactorization (asym partition: rows/cols of structurally unsymmetric entries = N)\n\n| matrix | p | N-block entries | N pairs | changed ITER entries | factor_step + solve_step | factor_iter (changing) | factor_iter (unchanged) | solve_iter | full factor + solve | iter total |"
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
            run_partial(m, &pat, &nz, &cap.rhs, reps, nchg);
        }
    }
}
