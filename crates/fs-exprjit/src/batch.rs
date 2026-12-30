//! Batch compilation (prototype): several programs (typically every shape of one
//! circuit's behavioural group) compiled into ONE Cranelift module with one ISA, finalized once.
//!
//! [`ExprJit::compile`] builds an ISA, a `JITModule` and maps/protects executable memory per
//! program; on short decks that fixed cost per shape dominates the compile time.
//! Here the ISA, the module and the memory finalization are paid once per batch.
//! Each program's function is the one `emit::build` produces for it alone (same code
//! generator, same settings), so every result bit equals the single-program T2 and the VM.
//!
//! # Invariants
//!
//! | invariant | where enforced |
//! |---|---|
//! | per program the same function as [`ExprJit::compile`] (same `emit::build`, same ISA flags) | `compile_batch` calls `emit::build` and `isa_for`; `tests::batch_equals_vm_random` |
//! | the module's memory lives as long as any of its programs | every `ExprJit` of the batch holds an `Arc` of the shared `Code` |
//! | an unsupported program never affects the others | `emit::supported` is checked before anything is declared; that entry is `Err` |
//! | any codegen error leaves nothing behind | the whole batch returns `Err` (the caller stays on the VM) |

use std::sync::Arc;
use std::time::Instant;

#[cfg(not(target_family = "wasm"))]
use cranelift_jit::{JITBuilder, JITModule};
#[cfg(not(target_family = "wasm"))]
use cranelift_module::{Linkage, Module, default_libcall_names};
use fs_expr::Program;

#[cfg(not(target_family = "wasm"))]
use crate::{Code, EntryFn, Report, emit, isa_for};
use crate::{ExprJit, JitError, Options};

/// Result of [`compile_batch`]: one entry per input program, plus the total compile time.
pub struct Batch {
    pub jits: Vec<Result<Arc<ExprJit>, JitError>>,
    pub compile_ns: u64,
}

/// Compile `ps` into one module. Unsupported programs get their own `Err`; a codegen error
/// fails the whole batch.
///
/// `fast_ra`: Cranelift's single-pass register allocator (quicker compile, more spills; the
/// allocator only places values and never changes an operation, so the bits are the same).
pub fn compile_batch(ps: &[&Program], opts: &Options, fast_ra: bool) -> Result<Batch, JitError> {
    #[cfg(target_family = "wasm")]
    {
        // one module each (`wasm.rs`)
        let _ = fast_ra;
        let t0 = Instant::now();
        Ok(Batch {
            jits: ps
                .iter()
                .map(|p| ExprJit::compile(p, opts).map(Arc::new))
                .collect(),
            compile_ns: t0.elapsed().as_nanos() as u64,
        })
    }
    #[cfg(not(target_family = "wasm"))]
    compile_native(ps, opts, fast_ra)
}

/// Options of the quick synchronous compile ([`crate::policy`]): the IR verifier only in debug
/// builds (tests), never a result bit.
pub fn quick_options() -> Options {
    Options {
        speed: false,
        verifier: cfg!(debug_assertions),
        disasm: false,
        cap: 0,
    }
}

/// Prototype switch: `FS_EXPR_JIT_RA=single_pass` (quicker compile, slower code: probe
/// measured T2 at ~0.8x the VM time instead of ~0.6x); default the backtracking allocator.
pub fn single_pass() -> bool {
    static SP: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        std::env::var("FS_EXPR_JIT_RA").is_ok_and(|v| v == "single_pass")
    });
    *SP
}

/// One program for a VM of capacity `cap`, quick settings (verifier per [`quick_options`],
/// allocator per [`single_pass`]).
pub fn compile_quick(p: &Program, cap: usize) -> Result<Arc<ExprJit>, JitError> {
    let mut b = compile_batch(&[p], &quick_options().for_cap(cap), single_pass())?;
    b.jits
        .pop()
        .unwrap_or_else(|| Err(JitError::Codegen("empty batch".into())))
}

/// [`isa_for`] plus the register allocator choice.
#[cfg(not(target_family = "wasm"))]
fn isa_batch(
    opts: &Options,
    fast_ra: bool,
) -> Result<Arc<dyn cranelift_codegen::isa::TargetIsa>, JitError> {
    use cranelift_codegen::settings::{self, Configurable};
    if !fast_ra {
        return isa_for(opts);
    }
    let mut fb = settings::builder();
    for (k, v) in [
        ("opt_level", if opts.speed { "speed" } else { "none" }),
        (
            "enable_verifier",
            if opts.verifier { "true" } else { "false" },
        ),
        ("use_colocated_libcalls", "false"),
        ("is_pic", "false"),
        ("unwind_info", "false"),
        // NaN canonicalization would change NaN payloads: must stay off (the default)
        ("enable_nan_canonicalization", "false"),
        ("regalloc_algorithm", "single_pass"),
    ] {
        fb.set(k, v)
            .map_err(|e| JitError::Unsupported(format!("setting {k}={v}: {e}")))?;
    }
    let ib = cranelift_native::builder().map_err(|e| JitError::Unsupported(e.to_string()))?;
    ib.finish(settings::Flags::new(fb))
        .map_err(|e| JitError::Unsupported(e.to_string()))
}

#[cfg(not(target_family = "wasm"))]
fn compile_native(ps: &[&Program], opts: &Options, fast_ra: bool) -> Result<Batch, JitError> {
    let t0 = Instant::now();
    let isa = isa_batch(opts, fast_ra)?;
    let ptr = isa.pointer_type();
    let cc = isa.default_call_conv();
    let mut module = JITModule::new(JITBuilder::with_isa(isa, default_libcall_names()));
    let mut cctx = module.make_context();
    cctx.set_disasm(false);
    let mut fctx = cranelift_frontend::FunctionBuilderContext::new();
    // (index, function id, report) of the compiled programs
    let mut done = Vec::with_capacity(ps.len());
    let mut errs: Vec<Option<JitError>> = vec![None; ps.len()];
    for (i, p) in ps.iter().enumerate() {
        if let Err(e) = emit::supported(p) {
            errs[i] = Some(JitError::Program(e));
            continue;
        }
        if p.n_regs().saturating_mul(8) >= i64::MAX as usize / 2 {
            errs[i] = Some(JitError::Program("too many registers".into()));
            continue;
        }
        let es = emit::build(&mut cctx.func, &mut fctx, p, ptr, cc);
        let id = module
            .declare_function(&format!("expr{i}"), Linkage::Local, &cctx.func.signature)
            .map_err(|e| JitError::Codegen(e.to_string()))?;
        module
            .define_function(id, &mut cctx)
            .map_err(|e| JitError::Codegen(format!("{e:?}")))?;
        let code_bytes = cctx
            .compiled_code()
            .map_or(0, |c| c.code_info().total_size as usize);
        module.clear_context(&mut cctx);
        let report = Report {
            instructions: p.len(),
            inline_ops: es.inline_ops,
            calls: es.calls,
            stores: es.stores,
            code_bytes,
            ..Default::default()
        };
        done.push((i, id, report));
    }
    module
        .finalize_definitions()
        .map_err(|e| JitError::Codegen(e.to_string()))?;
    let entries: Vec<_> = done
        .iter()
        .map(|&(_, id, _)| module.get_finalized_function(id))
        .collect();
    let code = Arc::new(Code {
        module: Some(module),
    });
    let compile_ns = t0.elapsed().as_nanos() as u64;
    let mut jits: Vec<Result<Arc<ExprJit>, JitError>> = errs
        .into_iter()
        .map(|e| Err(e.unwrap_or_else(|| JitError::Codegen("not built".into()))))
        .collect();
    for ((i, _, mut report), f) in done.into_iter().zip(entries) {
        let p = ps[i];
        report.compile_ns = compile_ns;
        // SAFETY: `f` is the finalized entry of the function `emit::build` built for `p`, with
        // the signature (pointer) -> () in the ISA's default (C) calling convention; the memory
        // stays mapped while `code` (held by every ExprJit of the batch) lives.
        let entry = unsafe { std::mem::transmute::<*const u8, EntryFn>(f) };
        jits[i] = Ok(Arc::new(ExprJit {
            key: p.key(),
            key_hash: p.key_hash(),
            n_regs: p.n_regs(),
            has_tables: p.code().iter().any(|i| {
                matches!(
                    i,
                    fs_expr::t1::Ins::Table { .. } | fs_expr::t1::Ins::Slope { .. }
                )
            }),
            opts: *opts,
            entry,
            report,
            disasm: None,
            _code: code.clone(),
        }));
    }
    Ok(Batch { jits, compile_ns })
}

#[cfg(all(test, not(target_family = "wasm")))] // T2 is native only: no Cranelift JIT on wasm32
mod tests {
    use std::time::Instant;

    use fs_expr::t1::TableScratch;
    use fs_expr::testgen::{Rng, lane_consts, par_value, random_case, value};
    use fs_expr::{Canon, Consts, EvalOut, Program, T0, Vm};
    use fs_ir::{ExprId, ExprPool};

    use super::compile_batch;
    use crate::{ExprJit, Options};

    fn programs(seed: u64, n: usize) -> Vec<(Canon, Program)> {
        let mut r = Rng::new(seed);
        (0..n)
            .map(|_| {
                let (pool, roots) = random_case(&mut r);
                let c = Canon::new(&pool, &roots).expect("supported");
                let p = Program::compile(&c);
                (c, p)
            })
            .collect()
    }

    /// T0 == VM == batch T2 bitwise (NaN payloads where two NaNs meet excepted, as
    /// `tests::t2_equals_vm_random`) on 40 random programs compiled as ONE batch, random
    /// compacted lane lists, three rounds each.
    #[test]
    fn batch_equals_vm_random() {
        let mut r = Rng::new(0xde71);
        let cases: Vec<(ExprPool, Vec<ExprId>)> = (0..40).map(|_| random_case(&mut r)).collect();
        let canons: Vec<Canon> = cases
            .iter()
            .map(|(pool, roots)| Canon::new(pool, roots).expect("supported"))
            .collect();
        let progs: Vec<Program> = canons.iter().map(Program::compile).collect();
        let ps: Vec<&Program> = progs.iter().collect();
        let b = compile_batch(&ps, &Options::default(), true).expect("batch");
        let mut sc = TableScratch::default();
        let (mut lanes_checked, mut payload) = (0, 0);
        for (case, ((c, p), j)) in canons.iter().zip(&progs).zip(&b.jits).enumerate() {
            let j = j.as_ref().expect("compiled");
            assert!(j.matches(p));
            let nl = 1 + r.below(9);
            let lc = lane_consts(&mut r, &c.consts, nl);
            let lcanons: Vec<Canon> = lc
                .iter()
                .map(|k| {
                    let mut ci = c.clone();
                    ci.consts.clone_from(k);
                    ci
                })
                .collect();
            let refs: Vec<&[f64]> = lc.iter().map(|v| v.as_slice()).collect();
            let consts = Consts::new(p, &refs);
            let mut vm = Vm::with_consts(p, nl, &consts);
            let mut vj = Vm::with_consts(p, nl, &consts);
            let mut t0 = T0::new(c);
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
                        vm.par_col(p, k)[slot] = v;
                        vj.par_col(p, k)[slot] = v;
                    }
                    inputs.push((vars, pars));
                }
                vm.run_lanes(p, &consts, &lanes);
                j.run_lanes(&mut vj, p, &consts, &lanes, &mut sc);
                for (slot, &l) in lanes.iter().enumerate() {
                    let (vars, pars) = &inputs[slot];
                    let (mut a, mut bv, mut d) =
                        (EvalOut::default(), EvalOut::default(), EvalOut::default());
                    t0.eval(&lcanons[l as usize], vars, pars, &mut a);
                    vm.read(p, slot, &mut bv);
                    vj.read(p, slot, &mut d);
                    assert!(
                        a.bit_eq_nan(&bv) && bv.bit_eq_nan(&d),
                        "case {case} round {round} lane {l}: T0/VM/batch T2 differ"
                    );
                    payload += (!bv.bit_eq(&d)) as usize;
                    lanes_checked += 1;
                }
            }
        }
        assert!(lanes_checked > 200, "{lanes_checked}");
        eprintln!("batch: {lanes_checked} lanes, {payload} NaN-payload-only differences");
    }

    /// Compile-time split (run with --ignored --nocapture, release).
    #[test]
    #[ignore]
    fn compile_cost_split() {
        let cases = programs(0xc0ffee, 30);
        let ps: Vec<&Program> = cases.iter().map(|(_, p)| p).collect();
        let ins: usize = ps.iter().map(|p| p.len()).sum();
        let min_ms = |f: &dyn Fn()| {
            (0..20)
                .map(|_| {
                    let t = Instant::now();
                    f();
                    t.elapsed().as_secs_f64() * 1e3
                })
                .fold(f64::INFINITY, |a, b| if a < b { a } else { b })
        };
        for verifier in [true, false] {
            let opts = Options {
                verifier,
                ..Options::default()
            };
            let single = min_ms(&|| {
                for p in &ps {
                    ExprJit::compile(p, &opts).unwrap();
                }
            });
            let b0 = min_ms(&|| {
                compile_batch(&ps, &opts, false).unwrap();
            });
            let b1 = min_ms(&|| {
                compile_batch(&ps, &opts, true).unwrap();
            });
            eprintln!(
                "min of 20: verifier={verifier} n={} ins={ins}: single {single:.2} ms, batch {b0:.2} ms, batch+single_pass {b1:.2} ms",
                ps.len()
            );
        }
    }
}
