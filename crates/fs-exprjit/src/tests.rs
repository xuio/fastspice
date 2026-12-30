use std::sync::Arc;

use fs_expr::t1::TableScratch;
use fs_expr::testgen::{Rng, lane_consts, par_value, random_case, random_lim_case, value};
use fs_expr::{Canon, Consts, EvalOut, Program, T0, Vm};
use fs_ir::{ExprId, ExprPool};

use crate::{Cache, ExprJit, Options};

fn describe(o: &EvalOut) -> String {
    format!(
        "values {:?} flags {:?} tans {:?} bits {:?} cross {:?}",
        o.values.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
        o.flags,
        o.tans.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
        o.bits,
        o.cross.iter().map(|v| v.to_bits()).collect::<Vec<_>>()
    )
}

/// `ExprJit::compile` for VMs of capacity `cap`; None for a program the generator of a
/// WebAssembly build leaves to the VM (tables; native: never).
fn compile(p: &Program, opts: &Options, cap: usize) -> Option<ExprJit> {
    #[cfg(target_family = "wasm")]
    fs_jit::wasm::reset_for_tests();
    let r = ExprJit::compile(p, &opts.for_cap(cap));
    #[cfg(target_family = "wasm")]
    if p.code().iter().any(|i| {
        matches!(
            i,
            fs_expr::t1::Ins::Table { .. } | fs_expr::t1::Ins::Slope { .. }
        )
    }) {
        assert!(matches!(r, Err(crate::JitError::Program(_))));
        return None;
    }
    Some(r.unwrap_or_else(|e| panic!("{e}")))
}

/// The next random program that is compiled.
fn random_program(r: &mut Rng, opts: &Options, cap: usize) -> Program {
    loop {
        let (pool, roots) = random_case(r);
        let p = Program::compile(&Canon::new(&pool, &roots).unwrap());
        if compile(&p, opts, cap).is_some() {
            return p;
        }
    }
}

struct Counts {
    cases: usize,
    /// Programs the generator does not take (WebAssembly: tables).
    skipped: usize,
    lanes: usize,
    flagged: usize,
    decisions: usize,
    tables: usize,
    vm_t2_payload: usize,
}

/// One differential round: T0 per instance, the VM and T2 on random lane lists.
fn differential(seed: u64, cases: usize, opts: &Options) -> Counts {
    differential_gen(seed, cases, opts, random_case)
}

/// [`differential`] over the cases of `case_gen`.
fn differential_gen(
    seed: u64,
    cases: usize,
    opts: &Options,
    case_gen: fn(&mut Rng) -> (ExprPool, Vec<ExprId>),
) -> Counts {
    let mut r = Rng::new(seed);
    let mut n = Counts {
        cases: 0,
        skipped: 0,
        lanes: 0,
        flagged: 0,
        decisions: 0,
        tables: 0,
        vm_t2_payload: 0,
    };
    let mut sc = TableScratch::default();
    for case in 0..cases {
        let (pool, roots) = case_gen(&mut r);
        let c = Canon::new(&pool, &roots).expect("supported");
        let p = Program::compile(&c);
        n.tables += p.const_tables().len();
        let nl = 1 + r.below(9);
        let Some(j) = compile(&p, opts, nl) else {
            n.skipped += 1;
            continue;
        };
        let lc = lane_consts(&mut r, &c.consts, nl);
        let canons: Vec<Canon> = lc
            .iter()
            .map(|k| {
                let mut ci = c.clone();
                ci.consts.clone_from(k);
                ci
            })
            .collect();
        let refs: Vec<&[f64]> = lc.iter().map(|v| v.as_slice()).collect();
        let consts = Consts::new(&p, &refs);
        let mut vm = Vm::with_consts(&p, nl, &consts);
        let mut vj = Vm::with_consts(&p, nl, &consts);
        let mut t0 = T0::new(&c);
        for round in 0..3 {
            let mut lanes: Vec<u32> = (0..nl as u32).filter(|_| r.below(4) != 0).collect();
            for i in (1..lanes.len()).rev() {
                lanes.swap(i, r.below(i + 1));
            }
            let mut inputs = Vec::new();
            for slot in 0..lanes.len() {
                let vars: Vec<f64> = (0..c.n_vars()).map(|_| value(&mut r)).collect();
                let t = value(&mut r);
                let pars: Vec<f64> = c.pars.iter().map(|&l| par_value(l, t, 27.0)).collect();
                for (k, &v) in vars.iter().enumerate() {
                    vm.var_col(k)[slot] = v;
                    vj.var_col(k)[slot] = v;
                }
                for (k, &v) in pars.iter().enumerate() {
                    vm.par_col(&p, k)[slot] = v;
                    vj.par_col(&p, k)[slot] = v;
                }
                inputs.push((vars, pars));
            }
            vm.run_lanes(&p, &consts, &lanes);
            j.run_lanes(&mut vj, &p, &consts, &lanes, &mut sc);
            for (slot, &l) in lanes.iter().enumerate() {
                let (vars, pars) = &inputs[slot];
                let mut a = EvalOut::default();
                t0.eval(&canons[l as usize], vars, pars, &mut a);
                let mut b = EvalOut::default();
                vm.read(&p, slot, &mut b);
                let mut d = EvalOut::default();
                vj.read(&p, slot, &mut d);
                assert!(
                    a.bit_eq_nan(&b) && b.bit_eq_nan(&d),
                    "seed {seed:#x} case {case} round {round} lane {l}\nT0 {}\nVM {}\nT2 {}\n{:?}",
                    describe(&a),
                    describe(&b),
                    describe(&d),
                    pool.nodes
                );
                n.vm_t2_payload += (!b.bit_eq(&d)) as usize;
                n.lanes += 1;
                n.flagged += a.flags.iter().filter(|&&f| f).count();
                n.decisions += a.bits.len();
            }
        }
        n.cases += 1;
    }
    n
}

/// T0 ≡ VM ≡ T2 bitwise (NaN payloads where two NaNs meet excepted, see
/// `EvalOut::bit_eq_nan`) on random programs over the full op set incl. domain edges, ±inf and
/// NaN inputs and constants, error flags, decisions and crossing values, constant-point tables,
/// uniform and varying constants, on random compacted lane lists.
#[test]
fn t2_equals_vm_random() {
    let mut tot = (0, 0, 0, 0, 0, 0);
    for seed in [0x7e57_0001u64, 0x7e57_0002, 0x7e57_0003] {
        let n = differential(seed, 1000, &Options::default());
        tot.0 += n.cases;
        tot.1 += n.lanes;
        tot.2 += n.flagged;
        tot.3 += n.decisions;
        tot.4 += n.tables;
        tot.5 += n.vm_t2_payload;
    }
    eprintln!(
        "cases {} lanes {} flagged {} decisions {} const tables {} VM/T2 NaN-payload-only {}",
        tot.0, tot.1, tot.2, tot.3, tot.4, tot.5
    );
    assert!(tot.1 > 20_000 && tot.2 > 1000 && tot.3 > 10_000 && tot.4 > 20);
    #[cfg(target_family = "wasm")]
    assert!(crate::wasm::ran().1 > 1000, "{:?}", crate::wasm::ran());
}

/// T0 ≡ VM ≡ T2 bitwise for `uplim`/`dnlim` (T2 calls `prim`'s own function), nested in
/// random expressions, both branches, on random compacted lane lists.
#[test]
fn t2_equals_vm_uplim_dnlim() {
    let n = differential_gen(0x7e57_0011, 1500, &Options::default(), random_lim_case);
    eprintln!("cases {} lanes {} flagged {}", n.cases, n.lanes, n.flagged);
    assert!(
        n.cases + n.skipped == 1500 && n.lanes > 10_000 && n.flagged > 100,
        "{} {}",
        n.lanes,
        n.flagged
    );
}

/// Results do not depend on the options (opt level, verifier).
#[test]
fn options_do_not_change_bits() {
    let o = Options {
        speed: true,
        verifier: false,
        disasm: false,
        cap: 0,
    };
    let n = differential(0x7e57_0004, 300, &o);
    assert!(n.lanes > 2000);
}

/// No fused multiply-add in the emitted code (no implicit FMA), at both opt levels,
/// on programs full of `a*b + c` derivative chains.
#[test]
#[cfg_attr(target_family = "wasm", ignore = "reads machine code")]
fn no_fused_ops() {
    let mut r = Rng::new(0x7e57_0005);
    let mut muls = 0;
    for speed in [false, true] {
        for _ in 0..200 {
            let (pool, roots) = random_case(&mut r);
            let c = Canon::new(&pool, &roots).unwrap();
            let p = Program::compile(&c);
            let o = Options {
                speed,
                disasm: true,
                ..Default::default()
            };
            let j = ExprJit::compile(&p, &o).unwrap();
            let d = j.disasm().unwrap();
            muls += d
                .lines()
                .filter(|l| l.trim_start().starts_with("fmul"))
                .count();
            if cfg!(any(target_arch = "aarch64", target_arch = "x86_64")) {
                assert_eq!(j.report().fused_in_code, Some(0), "fused op in\n{d}");
            }
        }
    }
    if cfg!(target_arch = "aarch64") {
        assert!(muls > 100, "{muls}");
    }
}

/// The background worker does not keep the cache alive: dropping the last owner frees the
/// cache and its compiled code, and the worker thread ends.
#[test]
fn cache_drop_frees_worker_and_code() {
    let mut r = Rng::new(0x7e57_0007);
    let o = Options::default().for_cap(1);
    let p = random_program(&mut r, &o, 1);
    let cache = Arc::new(Cache::new(8));
    let j = cache.compile_background(&p, o).wait().unwrap();
    let (wc, wj) = (Arc::downgrade(&cache), Arc::downgrade(&j));
    drop((cache, j));
    // the worker may still hold its per-job reference for a moment after replying
    let t0 = std::time::Instant::now();
    while wc.strong_count() > 0 && t0.elapsed() < std::time::Duration::from_secs(10) {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(wc.strong_count(), 0, "cache still alive");
    assert_eq!(wj.strong_count(), 0, "compiled code still alive");
}

/// The cache hits on equal programs only (full key, not the hash) and shares the code.
#[test]
fn cache_keys_and_background() {
    let mut r = Rng::new(0x7e57_0006);
    let cache = Arc::new(Cache::new(8));
    let o = Options::default().for_cap(1);
    let progs: Vec<Program> = (0..12).map(|_| random_program(&mut r, &o, 1)).collect();
    let a = cache.get_or_compile(&progs[0], &o).unwrap();
    let b = cache.get_or_compile(&progs[0].clone(), &o).unwrap();
    assert!(Arc::ptr_eq(&a, &b));
    for p in &progs[1..] {
        if p.key() != progs[0].key() {
            assert!(!a.matches(p));
        }
    }
    // background compiles complete and land in the cache
    let pend: Vec<_> = progs[1..5]
        .iter()
        .map(|p| cache.compile_background(p, o))
        .collect();
    for (p, w) in progs[1..5].iter().zip(pend) {
        let j = w.wait().unwrap();
        assert!(j.matches(p));
        assert!(Arc::ptr_eq(&j, &cache.get(p, &o).unwrap()));
    }
    // other options: a miss
    let o2 = Options {
        verifier: false,
        ..o
    };
    assert!(cache.get(&progs[0], &o2).is_none());
    // eviction keeps at most 8 entries
    for p in &progs {
        let _ = cache.get_or_compile(p, &o2).unwrap();
    }
    assert!(cache.stats().0 <= 8);
}

/// `run_lanes` refuses a VM or program it was not compiled for.
#[test]
#[cfg_attr(target_family = "wasm", ignore = "a panic ends the program")]
#[should_panic(expected = "another program")]
fn refuses_other_program() {
    let mut r = Rng::new(0x7e57_0007);
    let (pool, roots) = random_case(&mut r);
    let c = Canon::new(&pool, &roots).unwrap();
    let p = Program::compile(&c);
    let j = ExprJit::compile(&p, &Options::default()).unwrap();
    let mut q;
    loop {
        let (pool, roots) = random_case(&mut r);
        let c2 = Canon::new(&pool, &roots).unwrap();
        q = Program::compile(&c2);
        if q.key() != p.key() {
            break;
        }
    }
    let consts = Consts::new(&q, &[&vec![0.0; q.n_consts][..]]);
    let mut vm = Vm::with_consts(&q, 1, &consts);
    j.run_lanes(&mut vm, &q, &consts, &[0], &mut TableScratch::default());
}

/// WebAssembly: whenever the generated function accepts a slot, its outputs are the VM's bits and
/// the VM raises no flag; every column stride and slot; inputs around every limit of the check.
#[cfg(target_family = "wasm")]
#[test]
fn wasm_accepted_slots_are_the_vm() {
    const EDGE: [f64; 16] = [
        0.0,
        -0.0,
        1e200,
        -1e200,
        1.000_000_1e200,
        -1.1e200,
        1.7e308,
        -1.7e308,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
        5e-324,
        1e-200,
        0.5,
        1.0,
        -1.0,
    ];
    let (mut yes, mut no, mut lost) = (0, 0, 0);
    for seed in 0..1200u64 {
        let mut r = Rng::new(0x7e57_1000 + seed);
        let (pool, roots) = random_case(&mut r);
        let c = Canon::new(&pool, &roots).unwrap();
        let p = Program::compile(&c);
        let cap = 1 + r.below(4);
        let Some(j) = compile(&p, &Options::default(), cap) else {
            continue;
        };
        let lc = lane_consts(&mut r, &c.consts, cap);
        let refs: Vec<&[f64]> = lc.iter().map(|v| v.as_slice()).collect();
        let consts = Consts::new(&p, &refs);
        let lanes: Vec<u32> = (0..cap as u32).collect();
        for round in 0..12 {
            // fresh VMs: no memory of earlier flags
            let mut vm = Vm::with_consts(&p, cap, &consts);
            let mut vj = Vm::with_consts(&p, cap, &consts);
            let input = |r: &mut Rng| match round % 3 {
                0 => EDGE[r.below(EDGE.len())],
                1 => value(r),
                _ => (r.below(4001) as f64 - 2000.0) / 512.0,
            };
            for slot in 0..cap {
                for k in 0..c.n_vars() {
                    let v = input(&mut r);
                    vm.var_col(k)[slot] = v;
                    vj.var_col(k)[slot] = v;
                }
                for k in 0..c.pars.len() {
                    let v = input(&mut r);
                    vm.par_col(&p, k)[slot] = v;
                    vj.par_col(&p, k)[slot] = v;
                }
            }
            vm.run_lanes(&p, &consts, &lanes);
            vj.gather_consts(&p, &consts, &lanes);
            for (slot, lane) in refs.iter().enumerate() {
                let (val, _, _) = vj.regs_mut();
                let mut a = EvalOut::default();
                vm.read(&p, slot, &mut a);
                let mut b = EvalOut::default();
                // the VM asks the generated function only if no constant carries a flag
                let ok = lane.iter().all(|v| v.is_finite()) && j.code.run(val, slot);
                if !ok {
                    no += 1;
                    lost += (!a.flags.contains(&true)) as usize;
                    continue;
                }
                yes += 1;
                vj.read(&p, slot, &mut b);
                assert!(
                    a.bit_eq_nan(&b),
                    "seed {seed} round {round} slot {slot} of {cap}\nVM {}\nT2 {}\n{:?}",
                    describe(&a),
                    describe(&b),
                    p.code()
                );
            }
        }
    }
    eprintln!("accepted {yes}, left to the VM {no}, of these without a flag {lost}");
    assert!(yes > 3000 && no > 1000);
}

/// WebAssembly: a host whose slot holds another function (here: another tag) is refused, and not
/// asked again; an engine without a compile file stays on the VM.
#[cfg(target_family = "wasm")]
#[test]
fn wasm_wrong_function_is_refused() {
    let mut r = Rng::new(0x7e57_0009);
    let p = random_program(&mut r, &Options::default(), 2);
    let (m, ..) = crate::wasm::emit(&p, 2, 77);
    assert!(crate::wasm::Code::install(&m, 78, p.n_regs(), 2).is_err());
    assert!(!crate::wasm::Code::can_install());
    assert!(ExprJit::compile(&p, &Options::default().for_cap(2)).is_err());
    fs_jit::wasm::reset_for_tests();
    let c = crate::wasm::Code::install(&m, 77, p.n_regs(), 2).unwrap();
    assert!(c.usable(2) && !c.usable(1));
    // half a module: the host refuses, nothing is called
    assert!(crate::wasm::Code::install(&m[..m.len() / 2], 77, p.n_regs(), 2).is_err());
    fs_jit::wasm::reset_for_tests();
}
