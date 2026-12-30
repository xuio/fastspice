use std::sync::Arc;

use fs_lu::mnagen::{self, Mna, MnaOpts, Rng};
use fs_lu::{LPhase, LuError, Numeric, OrderRules, PivotParams, Symbolic, Tier, verify};

use super::*;

const PRM: PivotParams = PivotParams::DEFAULT;

/// The four families of `fs-lu`'s `lu_fuzz` (random sparse, mixed MNA with/without gmin, all-L,
/// strong conductances with gmin-only controls).
fn family(seed: u64) -> Mna {
    let mut rng = Rng(seed);
    match seed % 4 {
        0 => mnagen::random_sparse(
            2 + rng.below(30),
            0.05 + 0.3 * rng.f(),
            0.5 + 0.5 * rng.f(),
            seed,
        ),
        1 => {
            let mut o = MnaOpts::mixed(4 + rng.below(30));
            o.gmin = if rng.chance(0.5) { 1e-12 } else { 0.0 };
            mnagen::mna(&o, seed)
        }
        2 => {
            let m = mnagen::mna(&MnaOpts::mixed(4 + rng.below(30)), seed);
            Mna {
                nonlinear_row: vec![],
                nonlinear_col: vec![],
                ..m
            }
        }
        _ => {
            let mut o = MnaOpts::mixed(4 + rng.below(25));
            o.g_hi = 1e4;
            o.gmin_ctrl = 1 + rng.below(4);
            mnagen::mna(&o, seed)
        }
    }
}

fn opts_variant(seed: u64) -> JitOptions {
    // small chunks exercise the chunk boundaries (incl. factor_iter columns) on small matrices
    JitOptions {
        chunk_ops: [16000, 7, 40, 1][(seed % 4) as usize],
        window: [48, 0, 3, 100000][((seed / 4) % 4) as usize],
        opt_level: [OptLevel::None, OptLevel::Speed, OptLevel::SpeedAndSize][(seed % 3) as usize],
        regalloc: if seed.is_multiple_of(5) {
            Regalloc::SinglePass
        } else {
            Regalloc::Backtracking
        },
        // explicit, not the default: every kernel shape these tests compile goes through the
        // Cranelift IR verifier in every build profile (release CI included)
        verifier: true,
        ..Default::default()
    }
}

/// T1 + T2 kernels vs T0 through fs-lu's full differential (reorders, forced fallbacks, Newton-like
/// step/iteration sequences with column skipping, pivot failures).
fn differential(seeds: std::ops::Range<u64>) {
    let cache = JitCache::new(8);
    let mut attached = 0;
    for seed in seeds {
        let m = family(seed);
        let mut rng = Rng(seed ^ 0x5eed);
        let force = if rng.chance(0.4) {
            Some(rng.below(m.n.max(1)) as u32)
        } else {
            None
        };
        let rules = OrderRules {
            diag_pref: rng.chance(0.5),
            singleton_exempt: rng.chance(0.5),
        };
        let opts = opts_variant(seed);
        let mut hook = |num: &mut Numeric| {
            let pr = num.export_program();
            // every third seed: only the transient kernels (factor/solve fall back to T1)
            let j = if seed.is_multiple_of(3) {
                Arc::new(LuJit::compile_kernels(&pr, &opts, &LuJit::TRANSIENT).expect("compile"))
            } else {
                cache.get_or_compile(&pr, &opts).expect("compile")
            };
            assert!(num.attach_kernels(j), "attach");
            assert!(num.kernels_active());
            attached += 1;
        };
        // odd seeds: FSSPEC-2's capped L phase (programs with a leading L run only)
        let lphase = if !seed.is_multiple_of(2) {
            LPhase::Capped(LPhase::FSSPEC2_CAP)
        } else {
            LPhase::All
        };
        if let Err(e) = verify::differential_rule(&m, force, false, rules, lphase, 3, 6, &mut hook)
        {
            panic!("seed {seed} n {} opts {opts:?}: {e}", m.n);
        }
    }
    assert!(attached > 0);
}

/// Seeds per differential test (debug Cranelift is ~10x slower; `jit_fuzz` runs thousands).
const SEEDS: u64 = if cfg!(debug_assertions) { 40 } else { 120 };

#[test]
fn differential_families_a() {
    differential(0..SEEDS);
}

#[test]
fn differential_families_b() {
    differential(1000..1000 + SEEDS);
}

/// The T2 factor_iter computes every N column and leaves T1's skip state (`aprev`,
/// `changed`) stale, so the `Numeric` must make the next T1 factor_iter compute every column.
/// Attach/detach flips between iterations, with value sets that return to an earlier one
/// (T1(A), T2(B), T1(A): a stale `aprev == A` would let T1 skip and keep B's factors), bitwise
/// against T0 after every call; T1 alone still skips.
#[test]
fn t1_t2_handover_skip_state() {
    let (mut handovers, mut t1_skipped, mut t2_calls) = (0u64, 0u64, 0u64);
    for seed in 0..SEEDS {
        let m = family(seed);
        if m.nonlinear_row.is_empty() {
            continue;
        }
        let Ok(sym) = Symbolic::analyze(&m.pattern()) else {
            continue;
        };
        let vals = values_of(&m, &sym);
        let mut t0 = Numeric::new(&sym, Tier::Ref);
        let mut t2 = Numeric::new(&sym, Tier::Tape);
        if t0.reorder(&vals, PRM).is_err() || t2.reorder(&vals, PRM).is_err() {
            continue;
        }
        let j = Arc::new(LuJit::compile(&t2.export_program(), &opts_variant(seed)).unwrap());
        let ncol = {
            let pr = t2.export_program();
            (pr.n - pr.p) as u64
        };
        let nl = |r: u32, c: u32| m.nonlinear_row[r as usize] && m.nonlinear_col[c as usize];
        let mut rng = Rng(seed ^ 0x4a4d);
        let mut cur = vals.clone();
        'seed: for step in 0..3 {
            if step > 0 {
                for &(r, c, x) in &m.entries {
                    if !nl(r, c) && rng.chance(0.5) {
                        cur[sym.slot(r, c).unwrap() as usize] = x * (1.0 + 0.5 * rng.f());
                    }
                }
            }
            let e0 = t0.factor_step(&cur, PRM);
            assert_eq!(e0, t2.factor_step(&cur, PRM), "seed {seed} factor_step");
            if e0.is_err() {
                break;
            }
            // two N value sets of this step, revisited
            let mut sets = [cur.clone(), cur.clone()];
            for &(r, c, x) in &m.entries {
                if nl(r, c) && rng.chance(0.4) {
                    sets[1][sym.slot(r, c).unwrap() as usize] = x * rng.logu(0.316, 3.16);
                }
            }
            let mut last_t2 = false;
            for it in 0..12 {
                // explicit T1(A), T2(B), T1(A) at the start of each step, then random
                let (on, k) = if it < 3 {
                    (it == 1, it % 2)
                } else {
                    (rng.chance(0.5), rng.below(2))
                };
                if on {
                    assert!(t2.attach_kernels(j.clone()), "attach");
                } else {
                    t2.detach_kernels();
                }
                let s0 = t2.stats();
                let f0 = t0.factor_iter(&sets[k], PRM);
                let f2 = t2.factor_iter(&sets[k], PRM);
                assert_eq!(f0, f2, "seed {seed} step {step} it {it} t2 {on}");
                if f0.is_err() {
                    break 'seed;
                }
                assert_eq!(
                    verify::ir_entries(&t0),
                    verify::ir_entries(&t2),
                    "seed {seed} step {step} it {it} t2 {on}"
                );
                let s1 = t2.stats();
                let (dc, ds) = (
                    s1.cols_computed - s0.cols_computed,
                    s1.cols_skipped - s0.cols_skipped,
                );
                assert_eq!(dc + ds, ncol, "seed {seed}: columns accounted");
                if on {
                    t2_calls += 1;
                    assert_eq!(ds, 0, "seed {seed}: T2 computes every column");
                } else {
                    if last_t2 {
                        handovers += 1;
                        assert_eq!(ds, 0, "seed {seed}: first T1 call after T2 skipped");
                    }
                    t1_skipped += ds;
                }
                last_t2 = on;
            }
        }
    }
    assert!(handovers > 20 && t2_calls > 20, "{handovers} {t2_calls}");
    assert!(t1_skipped > 0, "T1 skipping still exercised");
}

fn values_of(m: &Mna, sym: &Symbolic) -> Vec<f64> {
    m.values(sym)
}

fn bits(v: &[f64]) -> Vec<u64> {
    v.iter().map(|x| x.to_bits()).collect()
}

/// The step reported by the generated code itself is T0's first failing step (kernels are emitted
/// in T0 order), for factor, factor_step and factor_iter.
#[test]
fn pivot_failure_step_equals_t0() {
    let mut checked = 0;
    for seed in 0..200u64 {
        let m = family(seed);
        let Ok(sym) = Symbolic::analyze(&m.pattern()) else {
            continue;
        };
        let vals = values_of(&m, &sym);
        let mut t0 = Numeric::new(&sym, Tier::Ref);
        if t0.reorder(&vals, PRM).is_err() {
            continue;
        }
        let pr = t0.export_program();
        let j = LuJit::compile(&pr, &opts_variant(seed)).unwrap();
        let rp: Vec<f64> = t0
            .factor_entries()
            .iter()
            .filter(|e| e.0 == e.1)
            .map(|e| (1.0 / e.2).abs())
            .collect();
        let mut rng = Rng(seed);
        for trial in 0..4usize {
            // a pivot tolerance inside the range of |u|, or a poisoned value
            let mut v = vals.clone();
            let mut prm = PRM;
            if trial.is_multiple_of(2) && !rp.is_empty() {
                prm.pivtol = rp[rng.below(rp.len())] * (1.0 + 1e-9);
            } else if !v.is_empty() {
                let k = rng.below(v.len());
                v[k] = [f64::NAN, 0.0, f64::INFINITY, 1e-300][trial % 4];
            }
            let want = match t0.factor(&v, prm) {
                Ok(()) => None,
                Err(LuError::Pivot { step, .. }) => Some(step),
                Err(e) => panic!("{e:?}"),
            };
            let mut lu = vec![0.0; pr.nent + 1];
            let got = j.factor_raw(&v, &mut lu, prm.pivtol).err();
            assert_eq!(got, want, "factor seed {seed} trial {trial}");
            // step / iteration split: T0's factor_step, then full T0 for the iteration part
            let mut acc = vec![0.0; pr.nent - pr.nb_start];
            let ws = match t0.factor_step(&v, prm) {
                Ok(()) => None,
                Err(LuError::Pivot { step, .. }) => Some(step),
                Err(e) => panic!("{e:?}"),
            };
            let gs = j.factor_step_raw(&v, &mut lu, &mut acc, prm.pivtol).err();
            assert_eq!(gs, ws, "factor_step seed {seed} trial {trial}");
            if gs.is_none() {
                let gi = j.factor_iter_raw(&v, &mut lu, &acc, prm.pivtol).err();
                assert_eq!(gi, want, "factor_iter seed {seed} trial {trial}");
            }
            checked += 1;
        }
    }
    assert!(checked > 100);
}

/// Special values (signed zeros, subnormals, huge, NaN, inf in the matrix and the RHS): factor
/// entries and solutions bitwise equal to T0 whenever T0 factors.
#[test]
fn special_values_bitwise() {
    let specials = [
        0.0,
        -0.0,
        f64::from_bits(1),
        -f64::from_bits(3),
        1e-310,
        1e300,
        -1e300,
        f64::MAX,
        f64::NAN,
        f64::INFINITY,
    ];
    let mut factored = 0;
    for seed in 0..300u64 {
        let m = family(seed);
        let Ok(sym) = Symbolic::analyze(&m.pattern()) else {
            continue;
        };
        let vals = values_of(&m, &sym);
        let mut t0 = Numeric::new(&sym, Tier::Ref);
        let mut t2 = Numeric::new(&sym, Tier::Tape);
        if t0.reorder(&vals, PRM).is_err() || t2.reorder(&vals, PRM).is_err() {
            continue;
        }
        let j = Arc::new(LuJit::compile(&t2.export_program(), &opts_variant(seed)).unwrap());
        assert!(t2.attach_kernels(j));
        let mut rng = Rng(seed + 77);
        let mut v = vals.clone();
        for _ in 0..1 + rng.below(3) {
            if v.is_empty() {
                break;
            }
            let k = rng.below(v.len());
            let s = specials[rng.below(specials.len())];
            // keep NaN/inf rare: they mostly end in a pivot failure
            v[k] = if s.is_finite() || rng.chance(0.3) {
                s
            } else {
                -0.0
            };
        }
        let r0 = t0.factor(&v, PRM);
        let r2 = t2.factor(&v, PRM);
        assert_eq!(r0, r2, "seed {seed}");
        if r0.is_err() {
            continue;
        }
        factored += 1;
        assert_eq!(
            verify::ir_entries(&t0),
            verify::ir_entries(&t2),
            "factor seed {seed}"
        );
        let mut b0 = m.rhs.clone();
        for x in b0.iter_mut() {
            if rng.chance(0.2) {
                *x = specials[rng.below(specials.len())];
            }
        }
        let mut b2 = b0.clone();
        t0.solve(&mut b0);
        t2.solve(&mut b2);
        assert_eq!(bits(&b0), bits(&b2), "solve seed {seed}");
    }
    assert!(factored > 50, "{factored}");
}

/// Every option combination produces identical bits (options change speed only).
#[test]
fn options_do_not_change_bits() {
    let m = mnagen::mna(&MnaOpts::mixed(40), 4242);
    let sym = Symbolic::analyze(&m.pattern()).unwrap();
    let vals = values_of(&m, &sym);
    let mut t0 = Numeric::new(&sym, Tier::Ref);
    t0.reorder(&vals, PRM).unwrap();
    let pr = t0.export_program();
    let mut want_b = m.rhs.clone();
    t0.solve(&mut want_b);
    let want = verify::ir_entries(&t0);
    for seed in 0..24 {
        let j = Arc::new(LuJit::compile(&pr, &opts_variant(seed)).unwrap());
        let mut t2 = Numeric::new(&sym, Tier::Tape);
        t2.reorder(&vals, PRM).unwrap();
        assert!(t2.attach_kernels(j));
        t2.factor(&vals, PRM).unwrap();
        assert_eq!(verify::ir_entries(&t2), want, "options {seed}");
        let mut b = m.rhs.clone();
        t2.solve(&mut b);
        assert_eq!(bits(&b), bits(&want_b));
    }
}

/// The verifier is a pure check: with it on, every kernel shape (all six kernels of the four
/// matrix families, chunk boundaries down to one op, every forwarding window, opt level and
/// register allocator) passes it, and the machine code with it off is the same bytes.
#[test]
fn verifier_changes_no_code() {
    let mut compared = 0;
    for seed in 0..SEEDS / 2 {
        let m = family(seed);
        let Ok(sym) = Symbolic::analyze(&m.pattern()) else {
            continue;
        };
        let vals = values_of(&m, &sym);
        let mut t0 = Numeric::new(&sym, Tier::Ref);
        if t0.reorder(&vals, PRM).is_err() {
            continue;
        }
        let pr = t0.export_program();
        let on = opts_variant(seed);
        let off = JitOptions {
            verifier: false,
            ..on
        };
        let a = LuJit::compile(&pr, &on).unwrap_or_else(|e| panic!("seed {seed} {on:?}: {e}"));
        let b = LuJit::compile(&pr, &off).unwrap_or_else(|e| panic!("seed {seed} {off:?}: {e}"));
        assert_eq!(a.report().kernels.len(), Kernel::ALL.len());
        for ((ka, ra), (kb, rb)) in a.report().kernels.iter().zip(&b.report().kernels) {
            assert_eq!(ka, kb);
            assert_eq!(
                (ra.chunks, ra.code_bytes, ra.code_hash),
                (rb.chunks, rb.code_bytes, rb.code_hash),
                "seed {seed} kernel {} {on:?}",
                ka.name()
            );
            // an empty kernel (e.g. factor_step without L columns) has no chunk to compare
            if ra.chunks > 0 {
                assert!(ra.code_bytes > 0 && ra.code_hash != FNV_OFFSET);
                compared += 1;
            }
        }
    }
    assert!(compared >= 6 * 10, "only {compared} kernels compared");
}

/// The emitted code contains exactly the requested fused multiply-adds (Cranelift never fuses a
/// multiply and an add on its own).
#[test]
#[cfg_attr(target_family = "wasm", ignore = "reads machine code")]
fn no_unrequested_fusion() {
    let m = mnagen::mna(&MnaOpts::mixed(60), 99);
    let sym = Symbolic::analyze(&m.pattern()).unwrap();
    let vals = values_of(&m, &sym);
    let mut t1 = Numeric::new(&sym, Tier::Tape);
    t1.reorder(&vals, PRM).unwrap();
    for ol in [OptLevel::None, OptLevel::Speed, OptLevel::SpeedAndSize] {
        let o = JitOptions {
            disasm: true,
            opt_level: ol,
            ..Default::default()
        };
        let j = LuJit::compile(&t1.export_program(), &o).unwrap();
        for (k, r) in &j.report().kernels {
            assert!(r.fma > 0 || *k == Kernel::SolveStep || *k == Kernel::FactorStep);
            if cfg!(any(target_arch = "aarch64", target_arch = "x86_64")) {
                assert_eq!(r.fused_in_code, Some(r.fma), "{k:?} {ol:?}");
            }
            let d = j.disasm(*k).unwrap();
            // the spec has no negations: `0.0 - acc` must stay a subtraction
            assert!(!d.contains("fneg"), "{k:?}: fneg in code");
        }
    }
}

#[test]
fn attach_rejects_other_programs_and_cache_checks_structure() {
    let m = mnagen::mna(&MnaOpts::mixed(20), 7);
    let sym = Symbolic::analyze(&m.pattern()).unwrap();
    let vals = values_of(&m, &sym);
    let mut t1 = Numeric::new(&sym, Tier::Tape);
    t1.reorder_with(
        &vals,
        PRM,
        fs_lu::ReorderOptions {
            force_fail_at: Some(0),
            ..Default::default()
        },
    )
    .unwrap();
    let pr_now = t1.export_program();
    let pr_static = sym.export_program();
    let cache = JitCache::new(4);
    let o = JitOptions::default();
    let j_static = cache.get_or_compile(&pr_static, &o).unwrap();
    if pr_now != pr_static {
        assert!(
            !t1.attach_kernels(j_static.clone()),
            "static code on a reordered program"
        );
    }
    let j_now = cache.get_or_compile(&pr_now, &o).unwrap();
    assert!(t1.attach_kernels(j_now.clone()));
    // same hash, different structure: a cache miss, never the other program's code
    let mut fake = pr_now.clone();
    if let Some(x) = fake.ent_src.iter_mut().find(|x| **x != ProgramExport::NONE) {
        *x = ProgramExport::NONE;
    }
    assert!(cache.get(&fake, &o).is_none());
    assert!(Arc::ptr_eq(&cache.get(&pr_now, &o).unwrap(), &j_now));
    // a T0 Numeric never takes kernels
    let mut t0 = Numeric::new(&sym, Tier::Ref);
    t0.reorder(&vals, PRM).unwrap();
    assert!(!t0.attach_kernels(j_now));
    // after a reorder to another program the kernels are ignored (T1 runs)
    t1.reorder(&vals, PRM).unwrap();
    assert_eq!(t1.kernels_active(), t1.export_program() == pr_now);
}

#[test]
fn background_compile() {
    let m = mnagen::mna(&MnaOpts::mixed(30), 3);
    let sym = Symbolic::analyze(&m.pattern()).unwrap();
    let cache = Arc::new(JitCache::new(4));
    let pr = sym.export_program();
    let mut bg = cache.compile_background(pr.clone(), JitOptions::default());
    let j = loop {
        if let Some(r) = bg.poll() {
            break r.unwrap();
        }
        std::thread::yield_now();
    };
    assert_eq!(j.program_hash(), pr.hash);
    // second request: a cache hit, completes immediately
    let mut bg2 = cache.compile_background(pr, JitOptions::default());
    assert!(Arc::ptr_eq(&bg2.poll().unwrap().unwrap(), &j));
    assert_eq!(cache.stats().0, 1);
}

/// N concurrent background requests for one program: one compile, every request gets the same
/// code (also requests for a kernel subset of the pending compile).
#[test]
#[cfg_attr(target_family = "wasm", ignore = "starts threads")]
fn background_compile_dedup() {
    let m = mnagen::mna(&MnaOpts::mixed(40), 7);
    let sym = Symbolic::analyze(&m.pattern()).unwrap();
    let cache = Arc::new(JitCache::new(4));
    let pr = sym.export_program();
    const N: usize = 8;
    let start = Arc::new(std::sync::Barrier::new(N));
    let hs: Vec<_> = (0..N)
        .map(|i| {
            let (cache, pr, start) = (cache.clone(), pr.clone(), start.clone());
            std::thread::spawn(move || {
                start.wait();
                let which: &[Kernel] = if i == 0 {
                    &Kernel::ALL
                } else {
                    &LuJit::TRANSIENT
                };
                // the first request compiles everything, so subset requests may subscribe to it
                // or hit the cache; a subset request that comes first compiles on its own
                cache
                    .compile_background_kernels(pr, JitOptions::default(), which)
                    .wait()
                    .unwrap()
            })
        })
        .collect();
    let js: Vec<_> = hs.into_iter().map(|h| h.join().unwrap()).collect();
    // every result is cached code for this program; at most two compiles (ALL, TRANSIENT)
    assert!(js.iter().all(|j| j.program_hash() == pr.hash));
    assert!(
        cache.background_compiles() <= 2,
        "{}",
        cache.background_compiles()
    );

    // same kernel set from every thread: exactly one compile, one shared result
    let cache = Arc::new(JitCache::new(4));
    let start = Arc::new(std::sync::Barrier::new(N));
    let hs: Vec<_> = (0..N)
        .map(|_| {
            let (cache, pr, start) = (cache.clone(), pr.clone(), start.clone());
            std::thread::spawn(move || {
                start.wait();
                cache.compile_background(pr, JitOptions::default()).wait()
            })
        })
        .collect();
    let js: Vec<_> = hs.into_iter().map(|h| h.join().unwrap().unwrap()).collect();
    assert_eq!(cache.background_compiles(), 1);
    assert!(js.iter().all(|j| Arc::ptr_eq(j, &js[0])));
    assert_eq!(cache.stats().0, 1);
}

/// A failing background compile: every subscriber gets the error, nothing is cached, and the
/// pending entry is gone (a later request compiles again).
#[test]
#[cfg_attr(target_family = "wasm", ignore = "starts threads")]
fn background_compile_dedup_error() {
    let m = mnagen::mna(&MnaOpts::mixed(30), 3);
    let sym = Symbolic::analyze(&m.pattern()).unwrap();
    let mut pr = sym.export_program();
    pr.diag.pop(); // structurally invalid: check_program rejects it
    let cache = Arc::new(JitCache::new(4));
    const N: usize = 6;
    let start = Arc::new(std::sync::Barrier::new(N));
    let hs: Vec<_> = (0..N)
        .map(|_| {
            let (cache, pr, start) = (cache.clone(), pr.clone(), start.clone());
            std::thread::spawn(move || {
                start.wait();
                cache.compile_background(pr, JitOptions::default()).wait()
            })
        })
        .collect();
    let rs: Vec<_> = hs.into_iter().map(|h| h.join().unwrap()).collect();
    assert!(rs.iter().all(|r| matches!(r, Err(JitError::Program(_)))));
    let first = cache.background_compiles();
    assert!((1..=N as u64).contains(&first));
    assert_eq!(cache.stats().0, 0);
    let r = cache.compile_background(pr, JitOptions::default()).wait();
    assert!(matches!(r, Err(JitError::Program(_))));
    assert_eq!(cache.background_compiles(), first + 1);
}

/// Identical concurrent requests (background and on the calling thread, all kernels and
/// a subset) share one compile and one cache entry, whatever the interleaving; a subscriber
/// that goes away does not cancel the compile for the others.
#[test]
#[cfg_attr(target_family = "wasm", ignore = "starts threads")]
fn concurrent_identical_requests_compile_once() {
    let m = mnagen::mna(&MnaOpts::mixed(30), 5);
    let sym = Symbolic::analyze(&m.pattern()).unwrap();
    let pr = sym.export_program();
    let cache = Arc::new(JitCache::new(8));
    let o = JitOptions::default();
    // the first request is dropped at once: the compile must still finish for the others
    drop(cache.compile_background(pr.clone(), o));
    let n = 8;
    let barrier = Arc::new(std::sync::Barrier::new(n));
    let hs: Vec<_> = (0..n)
        .map(|i| {
            let (cache, pr, o, barrier) = (cache.clone(), pr.clone(), o, barrier.clone());
            std::thread::spawn(move || {
                barrier.wait();
                match i % 3 {
                    0 => cache.get_or_compile(&pr, &o).unwrap(),
                    1 => cache
                        .compile_background_kernels(pr, o, &LuJit::TRANSIENT)
                        .wait()
                        .unwrap(),
                    _ => cache.compile_background(pr, o).wait().unwrap(),
                }
            })
        })
        .collect();
    let js: Vec<_> = hs.into_iter().map(|h| h.join().unwrap()).collect();
    for j in &js {
        assert!(Arc::ptr_eq(j, &js[0]), "one shared compiled program");
    }
    let s = cache.stats_full();
    assert_eq!(s.compiles, 1, "{s:?}");
    assert_eq!(s.entries, 1, "{s:?}");
    assert_eq!(s.bytes, js[0].approx_bytes());
    assert_eq!(s.dup_inserts, 0, "{s:?}");
}

/// Inserting a program an equal-or-wider entry already covers keeps one entry; the byte
/// budget evicts oldest first and always keeps the newest entry.
#[test]
fn insert_dedup_and_byte_budget() {
    let o = JitOptions::default();
    let progs: Vec<_> = (0..3)
        .map(|seed| {
            let m = mnagen::mna(&MnaOpts::mixed(20 + 5 * seed as usize), seed);
            Symbolic::analyze(&m.pattern()).unwrap().export_program()
        })
        .collect();
    let cache = JitCache::new(8);
    let all = Arc::new(LuJit::compile(&progs[0], &o).unwrap());
    cache.insert(all.clone());
    cache.insert(all.clone());
    // a separately compiled equal program with fewer kernels: covered
    cache.insert(Arc::new(
        LuJit::compile_kernels(&progs[0], &o, &LuJit::TRANSIENT).unwrap(),
    ));
    let s = cache.stats_full();
    assert_eq!((s.entries, s.dup_inserts), (1, 2), "{s:?}");
    // a budget below one entry: only the newest stays
    let small = JitCache::with_budget(8, 1);
    let js: Vec<_> = progs
        .iter()
        .map(|p| small.get_or_compile(p, &o).unwrap())
        .collect();
    let s = small.stats_full();
    assert_eq!((s.entries, s.evicted), (1, 2), "{s:?}");
    assert_eq!(s.bytes, js[2].approx_bytes());
    assert!(Arc::ptr_eq(&small.get(&progs[2], &o).unwrap(), &js[2]));
    assert!(small.get(&progs[0], &o).is_none());
}

#[test]
fn degenerate_programs() {
    // n = 1, all-L, and all-N (every row/col nonlinear)
    for (n, nl) in [(1usize, false), (1, true), (3, false), (3, true)] {
        let entries: Vec<(u32, u32)> = (0..n as u32)
            .flat_map(|i| (0..n as u32).map(move |j| (i, j)))
            .collect();
        let pat = fs_lu::Pattern {
            n,
            entries: entries.clone(),
            nonlinear_row: vec![nl; n],
            nonlinear_col: vec![nl; n],
        };
        let sym = Symbolic::analyze(&pat).unwrap();
        let mut v = vec![0.0; sym.n_slots()];
        for &(r, c) in &entries {
            v[sym.slot(r, c).unwrap() as usize] = if r == c { 4.0 } else { 1.0 } + r as f64;
        }
        let mut t0 = Numeric::new(&sym, Tier::Ref);
        let mut t2 = Numeric::new(&sym, Tier::Tape);
        t0.reorder(&v, PRM).unwrap();
        t2.reorder(&v, PRM).unwrap();
        let j = Arc::new(LuJit::compile(&t2.export_program(), &JitOptions::default()).unwrap());
        assert!(t2.attach_kernels(j));
        for _ in 0..2 {
            t0.factor_step(&v, PRM).unwrap();
            t2.factor_step(&v, PRM).unwrap();
            let b: Vec<f64> = (0..n).map(|i| 1.0 + i as f64).collect();
            t0.solve_step(&b);
            t2.solve_step(&b);
            t0.factor_iter(&v, PRM).unwrap();
            t2.factor_iter(&v, PRM).unwrap();
            assert_eq!(verify::ir_entries(&t0), verify::ir_entries(&t2));
            let (mut b0, mut b2) = (b.clone(), b.clone());
            t0.solve_iter(&mut b0);
            t2.solve_iter(&mut b2);
            assert_eq!(bits(&b0), bits(&b2));
        }
    }
}

#[test]
fn pivlo_equivalent_to_spec_predicate() {
    let us = [
        0.0,
        -0.0,
        f64::from_bits(1),
        1e-300,
        1e-13,
        0.5,
        1.0,
        f64::MAX,
        f64::INFINITY,
        f64::NAN,
    ];
    let tols = [
        -1.0,
        -0.0,
        0.0,
        f64::from_bits(1),
        1e-13,
        1.0,
        f64::MAX,
        f64::INFINITY,
        f64::NAN,
    ];
    for &u in &us {
        for &t in &tols {
            for u in [u, -u] {
                let a = u.abs();
                let spec = a > 0.0 && a >= t && a <= f64::MAX;
                let lo = pivlo(t);
                assert_eq!(a >= lo && a <= f64::MAX, spec, "u {u} tol {t}");
                // the emitted form: unsigned range test on the bits of |u|
                let (blo, range) = piv_bounds(t);
                let ok = a.to_bits().wrapping_sub(blo) <= range;
                assert_eq!(ok, spec, "bits form: u {u} tol {t}");
            }
        }
    }
    // boundaries: every tolerance against its neighbours, NaN payloads, both signs
    let mut tols2: Vec<f64> = tols.to_vec();
    tols2.extend([1e-300, 0.5, f64::MIN_POSITIVE, f64::from_bits(2)]);
    for &t in &tols2 {
        let mut us2 = vec![
            f64::from_bits(0x7ff8_0000_0000_0001),
            f64::from_bits(0x7ff0_0000_0000_0001),
            f64::from_bits(u64::MAX),
            f64::MIN_POSITIVE,
        ];
        if t.is_finite() && t > 0.0 {
            us2.extend([t, t.next_up(), t.next_down()]);
        }
        for &u in &us2 {
            for u in [u, -u] {
                let a = u.abs();
                let spec = a > 0.0 && a >= t && a <= f64::MAX;
                let (blo, range) = piv_bounds(t);
                assert_eq!(
                    a.to_bits().wrapping_sub(blo) <= range,
                    spec,
                    "bits form: u {u:e} ({:#x}) tol {t:e}",
                    u.to_bits()
                );
            }
        }
    }
}

/// `run`'s persistent context (slots refilled only when a buffer's address or length changes,
/// pivot bounds kept per tolerance) gives the same bits as the fresh stack context it falls back
/// to while another holder has the context, across moved buffers, changing tolerances and
/// concurrent callers sharing one `LuJit`.
#[test]
#[cfg_attr(target_family = "wasm", ignore = "starts threads")]
fn persistent_context_matches_fallback() {
    let mut checked = 0;
    for seed in 0..24u64 {
        let m = family(seed);
        let Ok(sym) = Symbolic::analyze(&m.pattern()) else {
            continue;
        };
        let vals = values_of(&m, &sym);
        let mut t0 = Numeric::new(&sym, Tier::Ref);
        if t0.reorder(&vals, PRM).is_err() {
            continue;
        }
        let pr = t0.export_program();
        let j = LuJit::compile(&pr, &opts_variant(seed)).unwrap();
        let fac = |v: &[f64], tol: f64| {
            let mut lu = vec![0.0; pr.nent + 1];
            let r = j.factor_raw(v, &mut lu, tol);
            (r, bits(&lu))
        };
        for tol in [PRM.pivtol, 1e-3, 1e3, PRM.pivtol] {
            // persistent context (fills on the first call), then the fallback while it is held
            let got = fac(&vals, tol);
            let held = {
                let _g = j.cache.try_take().expect("free");
                fac(&vals, tol)
            };
            assert_eq!(got, held, "seed {seed} tol {tol}");
            // moved buffers: a copy at another address while the original stays alive
            let v2 = vals.clone();
            assert_eq!(fac(&v2, tol), got, "seed {seed} tol {tol} moved");
            assert_eq!(fac(&vals, tol), got, "seed {seed} tol {tol} back");
        }
        let want = fac(&vals, PRM.pivtol);
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    for _ in 0..20 {
                        assert_eq!(fac(&vals.clone(), PRM.pivtol), want, "seed {seed} threads");
                    }
                });
            }
        });
        checked += 1;
    }
    assert!(checked > 10, "{checked}");
}

/// WebAssembly: a value kept in a local instead of read again is the value in memory, for every
/// window and chunk size (the modules differ, the bits do not), and buffers may move between calls.
#[cfg(target_family = "wasm")]
#[test]
fn wasm_windows_and_moved_buffers() {
    let mut forwarded = 0;
    for seed in 0..24u64 {
        let m = family(seed);
        let Ok(sym) = Symbolic::analyze(&m.pattern()) else {
            continue;
        };
        let vals = values_of(&m, &sym);
        let mut t0 = Numeric::new(&sym, Tier::Ref);
        if t0.reorder(&vals, PRM).is_err() {
            continue;
        }
        let pr = t0.export_program();
        let mut want = None;
        for (window, chunk_ops) in [(0, 16000), (3, 5), (48, 1000), (100_000, 16000)] {
            let o = JitOptions {
                window,
                chunk_ops,
                ..Default::default()
            };
            let j = LuJit::compile(&pr, &o).unwrap();
            for (_, r) in &j.report().kernels {
                assert!(window > 0 || r.forwarded == 0);
                forwarded += r.forwarded;
            }
            for _ in 0..2 {
                // fresh vectors: other addresses than in the call before
                let v = vals.clone();
                let mut lu = vec![0.0; pr.nent + 1];
                let r = j.factor_raw(&v, &mut lu, PRM.pivtol);
                let got = (r, bits(&lu));
                assert_eq!(
                    want.get_or_insert_with(|| got.clone()),
                    &got,
                    "seed {seed} {o:?}"
                );
            }
        }
    }
    assert!(forwarded > 0);
}

/// WebAssembly: a faulty module (one statement changed after validation) is caught by the
/// comparison every differential test and the engine's check mode make.
#[cfg(target_family = "wasm")]
#[test]
fn wasm_changed_statement_is_seen() {
    let m = mnagen::mna(&MnaOpts::mixed(20), 7);
    let sym = Symbolic::analyze(&m.pattern()).unwrap();
    let vals = values_of(&m, &sym);
    let mut t0 = Numeric::new(&sym, Tier::Ref);
    t0.reorder(&vals, PRM).unwrap();
    let mut pr = t0.export_program();
    let good = LuJit::compile(&pr, &JitOptions::default()).unwrap();
    let e = (0..pr.nent)
        .find(|&e| pr.pair_beg[e + 1] - pr.pair_beg[e] > 1)
        .unwrap();
    pr.pl[pr.pair_beg[e] as usize] = pr.diag[0];
    let bad = LuJit::compile(&pr, &JitOptions::default()).unwrap();
    let run = |j: &LuJit| {
        let mut lu = vec![0.0; pr.nent + 1];
        let r = j.factor_raw(&vals, &mut lu, 0.0);
        (r, bits(&lu))
    };
    assert_ne!(run(&good), run(&bad));
    // and such kernels are not attached to the unchanged program
    let mut t1 = Numeric::new(&sym, Tier::Tape);
    t1.reorder(&vals, PRM).unwrap();
    assert!(!t1.attach_kernels(Arc::new(bad)));
    assert!(t1.attach_kernels(Arc::new(good)));
}
