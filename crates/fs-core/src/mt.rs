//! MT-1: single-deck multi-threading of the iteration load (parallel device evaluation).
//!
//! Results are bit-identical for every thread count and chunk size by construction:
//! - the plan splits big groups into chunks of consecutive instances (`chunk_size`); chunks
//!   keep the declaration order, so cell, state and decision numbering is unchanged;
//! - the runtime groups are partitioned into contiguous member ranges by plan data only;
//! - every member evaluates its groups on its own private copies of the ITER cells, state0 and
//!   decision arrays (full length, because devices index them absolutely): it copies its own
//!   index ranges in from the shared arrays, evaluates, and copies them back. A group reads and
//!   writes only what its plan declared (plan 9.1), and those ranges are disjoint and ordered
//!   across members (checked here; otherwise MT-1 stays off), so each group sees exactly the
//!   data the serial load gives it, and the shared arrays end up exactly as after the serial
//!   load. All of this is safe Rust; the fork/join team (`mtpool`) is the only unsafe code;
//! - the per-group outcomes are reduced in group order by the caller, as in the serial loop.
//! - group-scoped device state (BSIM3's LAT-1 shadow samples, masked guard and counts) is
//!   kept chunk-invariant by the engine's chunk sync after every load (`Group::chunk_sync`,
//!   serial, in instance order), so a chunk sees the group's totals as the unsplit group would.
//!
//! `FASTSPICE_MT_THREADS=<n>|auto` (default 1: serial) sets the maximum thread count; the gate
//! (`MtLoad::new`) lowers it so that every member gets at least `MIN_WORK` of device work per
//! load, so a deck never runs slower than serial for lack of work.

use crate::mtpool::Team;
use crate::plan::Plan;
use fs_dev::api::{Decisions, EvalError, Group, IterCx, IterStatus, States, StepCx, Tier};
use std::ops::Range;

/// The process-wide thread override of [`set_max_threads`] (0: none).
static MAX_THREADS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Sets the maximum thread count for the Sims planned and created after it in this process,
/// overriding `FASTSPICE_MT_THREADS` (`0`: back to the environment). fs-cli's `--jobs` point
/// workers (one point at a time per process) set it per point from the parent's request.
/// Performance only: results are the same for every value (module doc).
pub fn set_max_threads(n: usize) {
    MAX_THREADS.store(n.min(64), std::sync::atomic::Ordering::Relaxed);
}

/// The maximum thread count: [`set_max_threads`]'s value when set, else
/// `FASTSPICE_MT_THREADS` (`auto`: the available parallelism, at most 8). Default 1.
pub(crate) fn max_threads() -> usize {
    let n = MAX_THREADS.load(std::sync::atomic::Ordering::Relaxed);
    if n > 0 {
        return n;
    }
    match std::env::var("FASTSPICE_MT_THREADS").ok().as_deref() {
        None | Some("") => 1,
        Some("auto") => std::thread::available_parallelism()
            .map(|n| n.get().min(8))
            .unwrap_or(1),
        Some(s) => s.parse::<usize>().unwrap_or(1).clamp(1, 64),
    }
}

/// The maximum thread count a Sim planned now may use ([`max_threads`]; the gate may use fewer
/// on a small deck). fs-cli uses it to tell whether a core stays idle for background compiles.
pub fn requested_threads() -> usize {
    max_threads()
}

/// The chunk size the plan splits groups to (`None`: no split). `FASTSPICE_MT_CHUNK=<n>`
/// forces it (also with one thread: identity tests); otherwise it is set only when the gate
/// lets MT-1 run on this deck's device `work` ([`gate_threads`] >= 2; a gated-off deck keeps
/// the serial plan, so it runs exactly as with one thread): about 8 chunks per thread over all
/// `n_inst` instances, at least `MIN_CHUNK`. Any value gives the same results.
pub(crate) fn chunk_size(n_inst: usize, work: u64) -> Option<usize> {
    if let Some(n) = std::env::var("FASTSPICE_MT_CHUNK")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|&n| n > 0)
    {
        return Some(n);
    }
    let t = gate_threads(max_threads(), work);
    (t > 1).then(|| n_inst.div_ceil(8 * t).max(MIN_CHUNK))
}

/// Threads the gate allows for this plan's device work (the fold and LTE part count: a
/// gated-off deck keeps one part, the serial layout). Public for the WebAssembly CLI, whose build
/// without threads hands a deck that would use them to the build with threads.
pub fn plan_threads(p: &Plan) -> usize {
    let work = p
        .groups
        .iter()
        .map(|r| r.insts.len() as u64 * kind_cost(r.kind.key()))
        .sum();
    gate_threads(max_threads(), work)
}

/// Threads the gate allows for `work` units of device work per load: at most `max`, and at
/// least `min_work()` per member (1: serial).
pub(crate) fn gate_threads(max: usize, work: u64) -> usize {
    max.min(work.checked_div(min_work()).unwrap_or(u64::MAX).min(64) as usize)
        .max(1)
}

const MIN_CHUNK: usize = 16;

/// Device work (in `kind_cost` units) a member needs per load to pay for its fork/join and
/// copies (calibrated on M4; performance only, never results). `FASTSPICE_MT_MIN_WORK=<n>`
/// overrides it (0: no gate; identity tests).
/// M4 calibration (infra bench/mts/cal.sh, strict timing lease;
/// speedup vs 1 thread): ro_bsim3 ring subsets (816 units per ring) gain from 2 rings on
/// (2: 1.39x at 6 threads, 3: 1.62x, 6: 1.96x) and lose only below ~400 per member (1 ring at
/// 2 threads 0.94x); MIN_WORK 800 picks 1.14x / 1.42x / 1.67x / 1.88x on 2 / 3 / 4 / 6 rings and
/// within 2 % of the best thread count on ro_bsim3_x10, adders_l1 and sram_bsim3. Gated-off
/// decks (tline_chain, pdn_mesh, ...) run the serial plan: 1.00x.
const MIN_WORK: u64 = 800;

fn min_work() -> u64 {
    std::env::var("FASTSPICE_MT_MIN_WORK")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(MIN_WORK)
}

/// Relative evaluation cost of one instance of a device kind (performance only). Linear
/// elements and independent sources cost 0: their per-load work is a few stamps, less than
/// the copies a member makes for them (M4, rlc_ladder 4.0k, pdn_mesh 7.1k and
/// pg_rc100 20.4k units of R/L gained nothing at 2-8 threads, 0.92-1.00x).
pub(crate) fn kind_cost(key: &str) -> u64 {
    match key {
        "lt:elem:R" | "lt:elem:C" | "lt:elem:L" | "lt:elem:K" | "lt:elem:E" | "lt:elem:F"
        | "lt:elem:G" | "lt:elem:H" | "lt:elem:V" | "lt:elem:I" => 0,
        _ => {
            let k = key.to_ascii_lowercase();
            if k.contains("bsim") || k.contains("mos") {
                4
            } else {
                1
            }
        }
    }
}

struct Priv {
    cells: Vec<f64>,
    s0: Vec<f64>,
    bits: Vec<bool>,
    cross: Vec<f64>,
}

/// Index ranges of member `m`: `chunk` = its part of the shared array, `own` (inside `chunk`)
/// = what its groups declared (copied in and out).
#[derive(Clone)]
struct Cut {
    chunk: [Range<usize>; 3],
    own: [Range<usize>; 3],
}

/// The team, the fixed partition and the private buffers of one engine.
pub(crate) struct MtLoad {
    team: Team,
    parts: Vec<Range<usize>>,
    cuts: Vec<Cut>,
    bufs: Vec<Priv>,
    pub res: Vec<Result<IterStatus, EvalError>>,
}

struct Work<'a> {
    groups: &'a mut [(usize, Box<dyn Group>)],
    res: &'a mut [Result<IterStatus, EvalError>],
    cells: &'a mut [f64],
    s0: &'a mut [f64],
    bits: &'a mut [bool],
    cross: &'a mut [f64],
    cut: &'a Cut,
    pv: &'a mut Priv,
}

impl MtLoad {
    /// The MT load for these runtime groups (`(recipe, group)` in load order), or `None` when
    /// MT-1 is off, the gate finds too little work for two members, or the groups' declared
    /// ranges are not ordered (then the serial load runs; results are the same).
    pub fn new(p: &Plan, groups: &[(usize, Box<dyn Group>)], lens: [usize; 3]) -> Option<MtLoad> {
        let max = max_threads();
        if max < 2 || groups.len() < 2 {
            return None;
        }
        let verbose = std::env::var_os("FASTSPICE_MT_VERBOSE").is_some();
        // declared ranges must be ordered and disjoint in load order (cells after the discard
        // cell 0), so contiguous member ranges own contiguous array ranges
        for (a, &len) in lens.iter().enumerate() {
            let mut end = if a == 0 { 1 } else { 0 };
            for (gi, _) in groups {
                let (lo, hi) = p.groups[*gi].span[a];
                if lo < end || hi < lo || hi as usize > len {
                    if verbose {
                        eprintln!("mt: off (group ranges not ordered)");
                    }
                    return None;
                }
                end = hi;
            }
        }
        let w: Vec<u64> = groups
            .iter()
            .map(|(gi, _)| {
                let r = &p.groups[*gi];
                r.insts.len().max(1) as u64 * kind_cost(r.kind.key())
            })
            .collect();
        let total: u64 = w.iter().sum();
        let n = gate_threads(max, total).min(groups.len());
        if verbose {
            eprintln!(
                "mt: {} runtime groups, work {total}, max {max} -> {n} threads",
                groups.len()
            );
        }
        if n < 2 {
            return None;
        }
        // contiguous group ranges balanced by work; every member gets at least one group
        let mut parts = Vec::with_capacity(n);
        let (mut k, mut acc) = (0usize, 0u64);
        for m in 0..n {
            let start = k;
            if m + 1 == n {
                k = w.len();
            } else {
                let goal = total * (m as u64 + 1) / n as u64;
                let keep = n - m - 1; // groups left for the later members
                while k < w.len() - keep && (k == start || acc + w[k] / 2 < goal) {
                    acc += w[k];
                    k += 1;
                }
            }
            parts.push(start..k);
        }
        let team = Team::new(n)?;
        let span = |k: usize, a: usize| {
            let (lo, hi) = p.groups[groups[k].0].span[a];
            (lo as usize, hi as usize)
        };
        let cuts: Vec<Cut> = parts
            .iter()
            .enumerate()
            .map(|(m, r)| {
                let f = |a: usize| {
                    let lo = if m == 0 {
                        if a == 0 { 1 } else { 0 }
                    } else {
                        span(r.start, a).0
                    };
                    let hi = if m + 1 == n {
                        lens[a]
                    } else {
                        span(parts[m + 1].start, a).0
                    };
                    let own = span(r.start, a).0..span(r.end - 1, a).1;
                    (lo..hi, own)
                };
                let (c0, o0) = f(0);
                let (c1, o1) = f(1);
                let (c2, o2) = f(2);
                Cut {
                    chunk: [c0, c1, c2],
                    own: [o0, o1, o2],
                }
            })
            .collect();
        if verbose {
            let pw: Vec<u64> = parts.iter().map(|r| w[r.clone()].iter().sum()).collect();
            eprintln!("mt: member work {pw:?}");
        }
        let bufs = (0..n)
            .map(|_| Priv {
                cells: vec![0.0; lens[0]],
                s0: vec![0.0; lens[1]],
                bits: vec![false; lens[2]],
                cross: vec![0.0; lens[2]],
            })
            .collect();
        Some(MtLoad {
            team,
            parts,
            cuts,
            bufs,
            res: vec![Ok(IterStatus::default()); groups.len()],
        })
    }

    /// The team (also used for the iteration fold and the LTE scan: `TierImpl::*_mt`).
    pub fn team(&self) -> &Team {
        &self.team
    }

    /// Evaluate every group (`eval_iter`) on the team; outcome k in `self.res[k]`. The shared
    /// arrays end exactly as after the serial loop over the same groups.
    #[allow(clippy::too_many_arguments)]
    pub fn eval(
        &mut self,
        tier: Tier,
        ic: &IterCx,
        x: &[f64],
        hist: [&[f64]; 3],
        groups: &mut [(usize, Box<dyn Group>)],
        cells: &mut [f64],
        s0: &mut [f64],
        bits: &mut [bool],
        cross: &mut [f64],
    ) {
        let n = self.parts.len();
        let mut works: Vec<Work<'_>> = Vec::with_capacity(n);
        let mut g_rest = groups;
        let mut r_rest = &mut self.res[..];
        // cells start after the discard cell 0, which stays the caller's
        let (mut c_rest, mut s_rest, mut b_rest, mut x_rest) =
            (&mut cells[1..], &mut s0[..], &mut bits[..], &mut cross[..]);
        for ((part, cut), pv) in self.parts.iter().zip(&self.cuts).zip(&mut self.bufs) {
            let (g, gr) = std::mem::take(&mut g_rest).split_at_mut(part.len());
            g_rest = gr;
            let (r, rr) = std::mem::take(&mut r_rest).split_at_mut(part.len());
            r_rest = rr;
            let (c, cr) = std::mem::take(&mut c_rest).split_at_mut(cut.chunk[0].len());
            c_rest = cr;
            let (s, sr) = std::mem::take(&mut s_rest).split_at_mut(cut.chunk[1].len());
            s_rest = sr;
            let (b, br) = std::mem::take(&mut b_rest).split_at_mut(cut.chunk[2].len());
            b_rest = br;
            let (xc, xr) = std::mem::take(&mut x_rest).split_at_mut(cut.chunk[2].len());
            x_rest = xr;
            works.push(Work {
                groups: g,
                res: r,
                cells: c,
                s0: s,
                bits: b,
                cross: xc,
                cut,
                pv,
            });
        }
        let job = |w: &mut Work<'_>| {
            let cut = w.cut;
            let own = |a: usize| {
                let o = &cut.own[a];
                let base = cut.chunk[a].start;
                (o.clone(), o.start - base..o.end - base)
            };
            let (oc, lc) = own(0);
            let (os, ls) = own(1);
            let (od, ld) = own(2);
            w.pv.cells[oc.clone()].copy_from_slice(&w.cells[lc.clone()]);
            w.pv.s0[os.clone()].copy_from_slice(&w.s0[ls.clone()]);
            w.pv.bits[od.clone()].copy_from_slice(&w.bits[ld.clone()]);
            w.pv.cross[od.clone()].copy_from_slice(&w.cross[ld.clone()]);
            {
                let pv = &mut *w.pv;
                let mut st = States {
                    s0: &mut pv.s0,
                    hist,
                };
                let mut dec = Decisions {
                    bits: &mut pv.bits,
                    cross: &mut pv.cross,
                };
                for ((_, g), r) in w.groups.iter_mut().zip(w.res.iter_mut()) {
                    *r = g.eval_iter(tier, ic, x, &mut st, &mut pv.cells, &mut dec);
                }
            }
            w.cells[lc].copy_from_slice(&w.pv.cells[oc]);
            w.s0[ls].copy_from_slice(&w.pv.s0[os]);
            w.bits[ld.clone()].copy_from_slice(&w.pv.bits[od.clone()]);
            w.cross[ld].copy_from_slice(&w.pv.cross[od]);
        };
        self.team.run_each(&mut works, &job);
    }

    /// Every group's [`Group::accept`] on the team (same partition as [`MtLoad::eval`]; a
    /// group's accept, like its evaluation, reads and writes only its own state range, `x`
    /// and the history). `s0` ends exactly as after the serial loop over the same groups.
    /// On the critical path at 8 threads before (M4, c7552:
    /// `Bsim3Group::accept` -> `Lane::byp_charges` 11.6 % of the main thread, sram 19.1 %).
    pub fn accept(
        &mut self,
        sc: &StepCx,
        x: &[f64],
        hist: [&[f64]; 3],
        groups: &mut [(usize, Box<dyn Group>)],
        s0: &mut [f64],
    ) {
        struct Acc<'a> {
            groups: &'a mut [(usize, Box<dyn Group>)],
            s0: &'a mut [f64],
            cut: &'a Cut,
            pv: &'a mut Vec<f64>,
        }
        let mut works: Vec<Acc<'_>> = Vec::with_capacity(self.parts.len());
        let (mut g_rest, mut s_rest) = (groups, s0);
        for ((part, cut), pv) in self.parts.iter().zip(&self.cuts).zip(&mut self.bufs) {
            let (g, gr) = std::mem::take(&mut g_rest).split_at_mut(part.len());
            g_rest = gr;
            let (s, sr) = std::mem::take(&mut s_rest).split_at_mut(cut.chunk[1].len());
            s_rest = sr;
            works.push(Acc {
                groups: g,
                s0: s,
                cut,
                pv: &mut pv.s0,
            });
        }
        let job = |w: &mut Acc<'_>| {
            let o = w.cut.own[1].clone();
            let base = w.cut.chunk[1].start;
            let l = o.start - base..o.end - base;
            w.pv[o.clone()].copy_from_slice(&w.s0[l.clone()]);
            {
                let mut st = States { s0: w.pv, hist };
                for (_, g) in w.groups.iter_mut() {
                    g.accept(sc, x, &mut st);
                }
            }
            w.s0[l].copy_from_slice(&w.pv[o]);
        };
        self.team.run_each(&mut works, &job);
    }
}
