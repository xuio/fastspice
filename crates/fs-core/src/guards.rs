//! Guards G2, G3, G4: shared code, evaluated on a converged candidate point before
//! the accept decision (so G5 can use them); state changes that belong to an accepted point are
//! applied by the `commit_*` functions only when the point is accepted. All inputs come from
//! the engine (x, states, decision bits), so every tier decides identically.

use fs_spec::guards as gc;
use fs_spec::{fmax, fmin};

use crate::coeffs::LteStep;
use crate::plan::Plan;
use crate::sim::{G12Hit, G16Hit, GuardStats};

/// G3 first stage of one LTE state with history `q0..q3` (newest first), differences
/// `d0 = q0-q1, d1 = q1-q2, d2 = q2-q3`: nonzero with strictly alternating signs and not
/// decaying (`|d0| >= |d1|`, `|d1| >= G3_DECAY*|d2|`). The one definition used by
/// [`Guards::g3`] state by state and for its branch-free chunk filter.
#[inline(always)]
pub(crate) fn g3_open(q0: f64, q1: f64, q2: f64, q3: f64) -> bool {
    let (d0, d1, d2) = (q0 - q1, q1 - q2, q2 - q3);
    // non-short-circuit `&`/`|`: the signs of d0..d2 are data (unpredictable branches,
    // ~1.5 % of the M4 cycles on the Tier 1 slices), the result itself is rarely true
    let alt = ((d0 > 0.0) & (d1 < 0.0) & (d2 > 0.0)) | ((d0 < 0.0) & (d1 > 0.0) & (d2 < 0.0));
    // `alt` implies d0..d2 are not NaN, so `>=` here is `!(<)` (the G3 rule's "not decaying")
    alt & (d0.abs() >= d1.abs()) & (d1.abs() >= gc::G3_DECAY * d2.abs())
}

/// G18 first stage of one LTE state with flow history `i0..i2` (newest first): the flows
/// alternate in sign and the newest pair nearly cancels, `|i0 + i1| <= G18_NET*(|i0| + |i1|)`:
/// the charge moved over the step (trap: `h/2 (i0 + i1)`) is a small part of the flow, so the
/// flow is a trapezoidal companion current that no charge supports (a ghost).
#[inline(always)]
pub(crate) fn ghost_open(i0: f64, i1: f64, i2: f64) -> bool {
    // non-short-circuit `&`/`|` as in `g3_open` (the signs are data); `alt` implies no NaN
    let alt = ((i0 > 0.0) & (i1 < 0.0) & (i2 > 0.0)) | ((i0 < 0.0) & (i1 > 0.0) & (i2 < 0.0));
    alt & ((i0 + i1).abs() <= gc::G18_NET * (i0.abs() + i1.abs()))
}

// the G18 ring holds `G18_MAX_FIRE` firings
const _: () = assert!(gc::G18_MAX_FIRE == 4);

/// G18 device link (CSR `(ptr, list)` over the LTE states `lte_inst`): per state, the
/// decisions (`dec_inst` indices) of the rectifier instances (`inst(i) = (is_rectifier,
/// terminals)`; junction and ideal diodes) that share a non-ground node with the state's
/// instance, the state's own instance included; at most `G18_RECT_MAX` per state, in terminal,
/// then declaration order. `n_unk` = number of unknowns (ground = 0).
fn g18_rect_links<'a>(
    n_unk: usize,
    lte_inst: &[fs_ir::InstId],
    dec_inst: &[fs_ir::InstId],
    inst: impl Fn(fs_ir::InstId) -> Option<(bool, &'a [fs_ir::UnknownId])>,
) -> (Vec<u32>, Vec<u32>) {
    let mut at_node: Vec<Vec<u32>> = vec![Vec::new(); n_unk];
    for (d, &i) in dec_inst.iter().enumerate() {
        let Some((true, terms)) = inst(i) else {
            continue;
        };
        for &u in terms {
            let u = u as usize;
            if u != fs_ir::GROUND as usize && u < n_unk && at_node[u].last() != Some(&(d as u32)) {
                at_node[u].push(d as u32);
            }
        }
    }
    let (mut ptr, mut list) = (vec![0u32], Vec::new());
    // cost only: a state's scan ends at the cap (nothing is added after it)
    for &i in lte_inst {
        let start = list.len();
        'state: for &u in inst(i).map(|(_, t)| t).unwrap_or(&[]) {
            for &d in at_node.get(u as usize).map_or(&[][..], |v| &v[..]) {
                if list.len() - start == gc::G18_RECT_MAX {
                    break 'state;
                }
                if !list[start..].contains(&d) {
                    list.push(d);
                }
            }
        }
        ptr.push(list.len() as u32);
    }
    (ptr, list)
}

/// G18 lock-step link (CSR `(ptr, list)` over the LTE states `lte_inst`):
/// per state, the decisions (`dec_inst` indices) of every decision-bearing
/// instance with a matrix stamp `stamps = (inst, row, col)` whose row or column is a non-ground
/// terminal (`terms(i)`) of the state's instance; at most `G18_RECT_MAX` per state, in terminal,
/// then stamp, then decision order. `n_unk` = number of unknowns, `n_inst` = number of
/// instances (ground = 0).
fn g18_sync_links<'a>(
    n_unk: usize,
    n_inst: usize,
    lte_inst: &[fs_ir::InstId],
    dec_inst: &[fs_ir::InstId],
    stamps: impl Iterator<Item = (fs_ir::InstId, fs_ir::UnknownId, fs_ir::UnknownId)>,
    terms: impl Fn(fs_ir::InstId) -> &'a [fs_ir::UnknownId],
) -> (Vec<u32>, Vec<u32>) {
    // decisions per instance (CSR over instances)
    let mut dptr = vec![0u32; n_inst + 1];
    for &i in dec_inst {
        if (i as usize) < n_inst {
            dptr[i as usize + 1] += 1;
        }
    }
    for k in 0..n_inst {
        dptr[k + 1] += dptr[k];
    }
    let mut fill = dptr.clone();
    let mut decs = vec![0u32; dptr[n_inst] as usize];
    for (d, &i) in dec_inst.iter().enumerate() {
        if (i as usize) < n_inst {
            decs[fill[i as usize] as usize] = d as u32;
            fill[i as usize] += 1;
        }
    }
    // decision-bearing instances per node (by their matrix stamps), each once, in first-stamp
    // order; cost only: a set of the (node, instance) pairs seen replaces the linear
    // `contains` over the node's list (O(fan-out^2) per node on a dense net)
    let mut at_node: Vec<Vec<u32>> = vec![Vec::new(); n_unk];
    let mut seen: std::collections::HashSet<(u32, u32)> = std::collections::HashSet::new();
    for (i, r, c) in stamps {
        let iu = i as usize;
        if iu >= n_inst || dptr[iu] == dptr[iu + 1] {
            continue;
        }
        for u in [r as usize, c as usize] {
            if u != fs_ir::GROUND as usize && u < n_unk && seen.insert((u as u32, i)) {
                at_node[u].push(i);
            }
        }
    }
    // per state: a decision is taken once (`mark[d]` = the state's ordinal + 1, O(1) instead of
    // a scan of the state's list), and the scan ends at the cap (nothing is added after it)
    let mut mark = vec![0u32; dec_inst.len()];
    let (mut ptr, mut list) = (vec![0u32], Vec::new());
    for (s, &i) in lte_inst.iter().enumerate() {
        let (start, tag) = (list.len(), s as u32 + 1);
        'state: for &u in terms(i) {
            for &j in at_node.get(u as usize).map_or(&[][..], |v| &v[..]) {
                let j = j as usize;
                for &d in &decs[dptr[j] as usize..dptr[j + 1] as usize] {
                    if list.len() - start == gc::G18_RECT_MAX {
                        break 'state;
                    }
                    if mark[d as usize] != tag {
                        mark[d as usize] = tag;
                        list.push(d);
                    }
                }
            }
        }
        ptr.push(list.len() as u32);
    }
    (ptr, list)
}

/// [`Guards::commit_valt`] over one run of voltage unknowns (values `xs`, previous accepted
/// `xl`, last significant increments `dp`, alternation runs `run`; equal lengths): updates
/// `dp` and `run`, the largest run `rmax` and the runs reaching `VALT_RUN` (`new`).
/// Branch-free over zipped slices (no bounds checks).
#[inline(always)]
fn valt_kernel(
    (rel, vn): (f64, f64),
    xs: &[f64],
    xl: &[f64],
    dp: &mut [f64],
    run: &mut [u32],
    rmax: &mut u32,
    new: &mut u32,
) {
    let (mut m, mut c) = (*rmax, *new);
    for (((&x, &l), dp), run) in xs.iter().zip(xl).zip(dp.iter_mut()).zip(run.iter_mut()) {
        let d = x - l;
        let tol = 2.0 * (rel * fmax(x.abs(), l.abs()) + vn);
        // NaN fails `>` (no significant increment, run ends)
        let sig = d.abs() > tol;
        let alt = sig & (d * *dp < 0.0);
        *dp = if sig { d } else { 0.0 };
        let n = if alt { run.saturating_add(1) } else { 0 };
        *run = n;
        m = m.max(n);
        c += (n == gc::VALT_RUN) as u32;
    }
    (*rmax, *new) = (m, c);
}

/// The counters of one accepted point from [`valt_kernel`]'s `rmax` and `new`.
fn valt_count(rmax: u32, new: u32, gs: &mut GuardStats) {
    gs.valt_run_max = gs.valt_run_max.max(u64::from(rmax));
    if rmax >= gc::VALT_RUN {
        gs.valt_points += 1;
    }
    gs.valt_sustained += u64::from(new);
}

/// LTE states per branch-free G3 chunk.
const G3_CHUNK: usize = 8;

/// Runs `[k0, q0, i0, n, s]` of the LTE list: `lte[k0 + j] == (q0 + j*s, i0 + j*s)` for
/// `j < n`, `s >= 1`, covering `lte` in order (capacitors: `s = 1`; the charges of device state
/// blocks: `s = 5`). A run continues while q and i advance by its stride; a two-state run is not
/// formed when its second state starts a longer run.
pub(crate) fn strided_runs(lte: &[(u32, u32)]) -> Vec<[u32; 5]> {
    let m = lte.len();
    // the stride from state a to a + 1 (q and i advance equally)
    let step = |a: usize| -> Option<u32> {
        let ((q, i), (q1, i1)) = (lte[a], lte[a + 1]);
        (q1 > q && i1 > i && q1 - q == i1 - i).then(|| q1 - q)
    };
    let mut runs = Vec::new();
    let mut k = 0;
    while k < m {
        let (mut n, mut s) = (1, 1);
        if let Some(d) = (k + 1 < m).then(|| step(k)).flatten() {
            let mut e = k + 1;
            while e + 1 < m && step(e) == Some(d) {
                e += 1;
            }
            let len = e - k + 1;
            let steals =
                len == 2 && k + 3 < m && step(k + 1).is_some() && step(k + 1) == step(k + 2);
            if !steals {
                (n, s) = (len, d);
            }
        }
        let (q0, i0) = lte[k];
        runs.push([k as u32, q0, i0, n as u32, s]);
        k += n;
    }
    runs
}

/// The q slots of the states of the runs shorter than [`G3_CHUNK`], in list order.
fn short_slots(runs: &[(u32, u32, u32, u32)]) -> Vec<u32> {
    (runs.iter())
        .filter(|r| (r.2 as usize) < G3_CHUNK)
        .flat_map(|&(_, q0, n, s)| (0..n).map(move |j| q0 + j * s))
        .collect()
}

/// True if [`g3_open`] holds for any of the states with q slots `sq` (an OR of pure
/// verdicts: any order and grouping gives the same value). Four states at a time, each
/// lane's values gathered by index (the four verdicts vectorize).
#[inline(always)]
fn any_open(st: [&[f64]; 4], sq: &[u32]) -> bool {
    let mut open = false;
    let mut ch = sq.chunks_exact(4);
    for q4 in &mut ch {
        let ld = |s: &[f64]| -> [f64; 4] { std::array::from_fn(|j| s[q4[j] as usize]) };
        let (a, b, c, d) = (ld(st[0]), ld(st[1]), ld(st[2]), ld(st[3]));
        for j in 0..4 {
            open |= g3_open(a[j], b[j], c[j], d[j]);
        }
    }
    for &q in ch.remainder() {
        let q = q as usize;
        open |= g3_open(st[0][q], st[1][q], st[2][q], st[3][q]);
    }
    open
}

/// `strided_runs` as `(k0, q0, n, s)` (G3 reads only the q slots).
fn state_runs(lte: &[(u32, u32)]) -> Vec<(u32, u32, u32, u32)> {
    strided_runs(lte)
        .into_iter()
        .map(|[k0, q0, _, n, s]| (k0, q0, n, s))
        .collect()
}

/// Runs `[a, b)` of consecutive unknowns in the ascending list `volt`.
fn index_runs(volt: &[u32]) -> Vec<(u32, u32)> {
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for &u in volt {
        match runs.last_mut() {
            Some((_, b)) if *b == u => *b += 1,
            _ => runs.push((u, u + 1)),
        }
    }
    runs
}

// cache-line (64 B) alignment; recovers an M4 wall-time loss from layout shifts (bit-identical).
#[repr(align(64))]
pub(crate) struct Guards {
    /// G2 envelope per unknown (0 for non-voltage unknowns).
    pub venv: Vec<f64>,
    /// Per voltage unknown, the largest `|v|` at an accepted point so far (the initial point
    /// via [`Guards::note_vmax`], every accepted point in [`Guards::commit_g2_g12`]'s pass; 0
    /// elsewhere): the node-voltage LTE's signal scale (`VLte` in tran.rs, kept in this pass
    /// instead of one of its own; the same sequential `fmax` chain per unknown).
    pub vmax: Vec<f64>,
    /// G12 limit per unknown: `G12_FACTOR` times the initial envelope.
    g12_lim: Vec<f64>,
    /// Round-off jump notice limit per unknown: `G12_JUMP_FACTOR` times the initial envelope.
    jump_lim: Vec<f64>,
    /// Round-off jump notice: the pending jump `(value before it, hit, accepted points left)`
    /// until the node returns within its limit of the value before (a spike: counted) or the
    /// points run out (a lasting step: dropped).
    jump_pend: Option<(f64, G12Hit, u32)>,
    g2_count: Vec<u8>,
    /// The voltage unknowns whose firing bound the last G2 check counted (refunded when the
    /// firing is handled as a Newton failure, [`Guards::g2_cancel_retry`]).
    g2_fired_now: Vec<u32>,
    /// G2 exhaustion notice (warn only): the candidate's largest saturated G2 trigger
    /// `(unknown, value, envelope)` (a jump G2 would reject but its firing bound is spent);
    /// counted by the accept-time commit when that candidate is the accepted point.
    g2_sat_pend: Option<(u32, f64, f64)>,
    volt: Vec<u32>,
    /// `volt` as runs `[a, b)` of consecutive unknowns.
    volt_runs: Vec<(u32, u32)>,
    /// The next converged attempt is the G2 retry (confirm mode).
    pub g2_retry: bool,
    /// Voltage alternation counters (stats only): per unknown the last significant
    /// increment (0 = none) and the current run of alternating accepted points; the solution
    /// tolerance `(reltol, vntol)` ([`Guards::set_valt_tol`]).
    valt_d: Vec<f64>,
    valt_run: Vec<u32>,
    valt_tol: (f64, f64),
    /// (cost only): the voltage alternation counters run (default); off when nothing
    /// reads them (`Sim::set_stats_counters(false)`: no `--stats`), the counters then stay 0.
    pub valt_on: bool,
    /// G3: per LTE state, the accepted-point indices of its last 4 firings (u64::MAX = none).
    g3_ring: Vec<[u64; 4]>,
    g3_hits: Vec<u32>,
    /// G3 threshold in charge units (default on; `fs_g3units=0`: the legacy ampere rule).
    g3_units: bool,
    /// The run integrates with Gear (`method=gear`): G3 (charge units) does not apply
    /// set by [`Guards::set_g3_gear`].
    g3_gear: bool,
    /// LTE states `[k0, k1)` that are linear-inductor fluxes (G3 keeps the legacy
    /// threshold on them); set by [`Guards::new`], empty in `with_sizes`.
    g3_flux: (usize, usize),
    /// G18: per LTE state, the accepted-point indices of its last 4 firings (u64::MAX = none).
    g18_ring: Vec<[u64; 4]>,
    /// G18 device link (CSR over LTE states): the decisions of the junction and ideal diodes
    /// that share a non-ground node with the state's instance (`g18_rect_ptr[k]..[k + 1]`).
    g18_rect_ptr: Vec<u32>,
    g18_rect: Vec<u32>,
    /// G18 lock-step link (CSR over LTE states, [`g18_sync_links`]; empty with
    /// `.options fs_ghostb=0`), the distinct linked decisions, and per decision its flip run:
    /// the accepted-point index (`g18s_pt` at that commit) of its last flip (u64::MAX = none)
    /// and the number of consecutive accepted points ending there at which it flipped
    /// (saturating). `g18s_armed`: some linked decision flipped at each of the last
    /// `G18_SYNC` accepted points (none armed: no lock-step condition holds).
    /// Cost only: a commit visits only the decisions that flipped (found by a chunked
    /// compare of the decision bits), so a commit without any flip does no per-decision work;
    /// `g18s_is[d]`: decision `d` is linked.
    g18s_ptr: Vec<u32>,
    g18s: Vec<u32>,
    g18s_dec: Vec<u32>,
    g18s_is: Vec<bool>,
    g18s_last: Vec<u64>,
    g18s_run: Vec<u8>,
    g18s_pt: u64,
    g18s_armed: bool,
    /// G18: the LTE states with a non-empty device or lock-step link range or self-linked,
    /// ascending ([`Guards::set_g18_links`], [`Guards::set_g18_sync_links`]), and those of them
    /// with a device link or self-linked (`g18_lkm`): a state with a lock-step link only can
    /// fire only while `g18s_armed`.
    g18_lk: Vec<u32>,
    g18_lkm: Vec<u32>,
    /// G18 junction link (`.options fs_ghostj=1`): per LTE state, true
    /// for a BJT junction charge (empty = off). Such a state needs no knee crossing: a ghost on
    /// a BJT junction charge is a base current the junction carries at its forward bias (no
    /// charge change shows it), and in a regenerative pair it can flip the latch.
    g18_self: Vec<bool>,
    /// G18 chatter filter: quiet window `fs_ghostq` (0 = off), the distinct linked decisions,
    /// and per decision the accepted-point index of its last flip (u64::MAX = none).
    g18_q: u64,
    g18_dec: Vec<u32>,
    g18_flip: Vec<u64>,
    /// (output only): the decisions of the switches that close into a capacitance-free
    /// node group ([`crate::swpeak`]); their flips at accepted points are logged.
    sw_dec: Vec<u32>,
    /// (output only): the on/off crossing decisions of every hard S/W switch lane
    /// ([`Guards::swh_flipped`]) and the last two accepted step sizes (newest first), the
    /// resolution a flip's switch-spike window is measured in.
    swh_dec: Vec<u32>,
    swh_steps: [f64; 2],
    /// (output only, `fs_swloc=0`): the crossing decisions of the hard switches whose
    /// closure is a capacitive spike ([`crate::swpeak::switch_cap_loops`]).
    swc_dec: Vec<u32>,
    /// `state_runs` of the LTE list `g3` was last called with (`lte_runs_n` entries).
    lte_runs: Vec<(u32, u32, u32, u32)>,
    lte_runs_n: usize,
    /// The q slots of the states of the runs shorter than `G3_CHUNK` (`short_slots`).
    g3_sq: Vec<u32>,
    /// G4: flip history of the last 64 accepted points (bit 0 = newest).
    g4_hist: u64,
    pub g4_suspended: bool,
    /// Diagnostics (`Diag::fs2_ablation` bit 64): G4 flips never force order 1.
    pub g4_no_restart: bool,
    /// Diagnostics (`Sim::set_g4_extra`): decisions outside `g4_mask` whose flips
    /// still restart at order 1 (`rst_extra`) or count as G5 events (`ev_extra`). Empty = none.
    pub rst_extra: Vec<bool>,
    pub ev_extra: Vec<bool>,
    last_bits: Vec<bool>,
    /// Decisions whose flips count for G4 (crossing-only decisions do not).
    g4_mask: Vec<bool>,
    /// Steps still forced to order 1 (G3, G4).
    pub force_be: u32,
    /// G4 rate rule (G4; `.options fs_g4rate=K`, default `G4_RATE_K`, 0 = off)
    /// a decision whose previous `K` flips all fall within the last `G4_WINDOW` accepted points
    /// neither restarts nor counts as a G5 event (the other decisions keep G4).
    g4_rate_k: usize,
    /// Per decision (`g4_rate_k` entries each, newest first): accepted-point indices of its
    /// last flips (u64::MAX = none).
    g4_rate_ring: Vec<u64>,
    /// Probation (`.options fs_g4probe`, default on): a decision that keeps flipping while held (`K`
    /// held flips in a row: its flips are not caused by the restarts) leaves the rate rule
    /// for the rest of the run (`g4_physical`).
    g4_probe: bool,
    g4_held_run: Vec<u32>,
    g4_physical: Vec<bool>,
    /// Per decision: exempt from probation (behavioral-expression decisions unless
    /// `.options fs_g4probeb=1`): held at any rate above `K` per window.
    g4_noprobe: Vec<bool>,
    /// Per decision: an ideal diode's sharp knee (counted in `g4_knee_held`; exempt from
    /// probation unless `.options fs_g4probek=1`).
    g4_knee: Vec<bool>,
    /// Accepted points committed so far (the index of the next candidate).
    g4_points: u64,
    /// G16: the decisions of discrete-state elements (index, declaring instance), ascending.
    g16_dec: Vec<(u32, u32)>,
    /// (statistics only): the decisions of MOSFETs (region selects), ascending.
    mos_dec: Vec<u32>,
    /// `min(est, strict) / h` of the last LTE-tested transient candidate, NaN when the
    /// point about to be accepted had no LTE test (set by the step loop, read at accept).
    pub(crate) cand_lte: f64,
}

/// G16: elements whose decisions are discrete state (B-source `if`/comparison
/// branches, switch states, A-device inputs and outputs). Device-internal region bits
/// (diode/transistor limiting, ideal-diode knees) are linearization regions, not state.
/// `.machine` blocks are `LtMachine`; the LTspice special functions are A-devices.
/// The MOSFET kinds (their decisions are region selects).
fn is_mosfet(k: fs_ir::InstKind) -> bool {
    use fs_ir::InstKind as K;
    matches!(
        k,
        K::Vdmos | K::Mos1 | K::Mos2 | K::Mos3 | K::Bsim3 | K::Bsim4
    )
}

fn g16_discrete(k: fs_ir::InstKind) -> bool {
    use fs_ir::InstKind as K;
    matches!(
        k,
        K::BehavioralV
            | K::BehavioralI
            | K::BehavioralR
            | K::ChargeCap
            | K::LtSwitch
            | K::LtCSwitch
            | K::PSwitch
            | K::PCSwitch
            | K::LtADevice
            | K::LtMachine
            | K::SxLogic
            | K::SxDigital
    )
}

impl Guards {
    pub fn new(p: &Plan) -> Self {
        let mut g = Self::with_sizes(&p.venv0, p.lte.len(), p.n_decisions);
        g.g4_mask.copy_from_slice(&p.g4_mask);
        // built here so the time loop never allocates (`g3` rebuilds for another list)
        g.lte_runs = state_runs(&p.lte);
        g.g3_sq = short_slots(&g.lte_runs);
        g.lte_runs_n = p.lte.len();
        // the inductor fluxes follow the capacitors in `lte` as one block (plan.rs)
        let phi = p.inds.phi_base..p.inds.phi_base + p.inds.l.len() as u32;
        let k0 = p.lte.iter().position(|e| phi.contains(&e.0));
        if let Some(k0) = k0 {
            g.g3_flux = (k0, k0 + p.inds.l.len());
            debug_assert!((k0..g.g3_flux.1).all(|k| phi.contains(&p.lte[k].0)));
        }
        let inst = &p.circuit.instances;
        g.g18_link(p);
        g.g16_dec = (p.dec_inst.iter().enumerate())
            .filter(|&(_, &i)| inst.get(i as usize).is_some_and(|x| g16_discrete(x.kind)))
            .map(|(d, &i)| (d as u32, i))
            .collect();
        g.mos_dec = (p.dec_inst.iter().enumerate())
            .filter(|&(_, &i)| inst.get(i as usize).is_some_and(|x| is_mosfet(x.kind)))
            .map(|(d, _)| d as u32)
            .collect();
        g
    }

    /// G18 device link from the plan (see [`g18_rect_links`]).
    fn g18_link(&mut self, p: &Plan) {
        use fs_ir::InstKind as K;
        let inst = &p.circuit.instances;
        let (ptr, list) = g18_rect_links(p.venv0.len(), &p.lte_inst, &p.dec_inst, |i| {
            inst.get(i as usize)
                .map(|x| (matches!(x.kind, K::Diode | K::IdealDiode), &x.terminals[..]))
        });
        self.set_g18_links(ptr, list);
        let mut dec = self.g18_rect.clone();
        dec.sort_unstable();
        dec.dedup();
        self.g18_dec = dec;
        self.g18_flip = vec![u64::MAX; p.dec_inst.len()];
        let none: &[fs_ir::UnknownId] = &[];
        let (ptr, list) = g18_sync_links(
            p.venv0.len(),
            inst.len(),
            &p.lte_inst,
            &p.dec_inst,
            p.contribs.iter().filter_map(|c| match c.target {
                crate::plan::Target::Mat(r, col) => Some((c.inst, r, col)),
                crate::plan::Target::Rhs(_) => None,
            }),
            |i| inst.get(i as usize).map_or(none, |x| &x.terminals[..]),
        );
        self.set_g18_sync_links(ptr, list);
    }

    /// Sets the G18 link CSR and the linked states `g18_lk` (states with at least one linked
    /// rectifier or lock-step decision, ascending): the only states [`Guards::g18`] scans
    /// (cost only: an unlinked state neither fires nor saturates, so skipping it keeps
    /// every verdict and count).
    fn set_g18_links(&mut self, ptr: Vec<u32>, list: Vec<u32>) {
        (self.g18_rect_ptr, self.g18_rect) = (ptr, list);
        self.g18_linked();
    }

    /// Sets the G18 lock-step link CSR ([`g18_sync_links`]) and its distinct decisions.
    fn set_g18_sync_links(&mut self, ptr: Vec<u32>, list: Vec<u32>) {
        let mut dec = list.clone();
        dec.sort_unstable();
        dec.dedup();
        self.g18s_is = vec![false; self.g18s_last.len()];
        for &d in &dec {
            if let Some(b) = self.g18s_is.get_mut(d as usize) {
                *b = true;
            }
        }
        self.g18s_dec = dec;
        (self.g18s_ptr, self.g18s) = (ptr, list);
        self.g18_linked();
    }

    /// `.options fs_ghostj=1`: the junction charge states
    /// of BJTs in a complementary latch pair ([`bjt_latch_pairs`]) are G18-scanned self-linked
    /// ([`Guards::g18`] fires on their ghost without a knee). Counts the pairs in `g18_jpairs`.
    pub fn set_g18_junctions(&mut self, p: &Plan, gs: &mut GuardStats) {
        use fs_ir::InstKind as K;
        let inst = &p.circuit.instances;
        let models = &p.circuit.models;
        let bjts: Vec<(usize, i8, u64, u64)> = inst
            .iter()
            .enumerate()
            .filter(|(_, x)| matches!(x.kind, K::Bjt) && x.terminals.len() >= 3)
            .map(|(i, x)| {
                let typ = x.model.and_then(|m| models.get(m as usize));
                let pol = match typ.map(|m| m.type_name.as_str()) {
                    Some("npn") => 1,
                    Some("pnp" | "lpnp") => -1,
                    _ => 0,
                };
                (i, pol, x.terminals[0] as u64, x.terminals[1] as u64)
            })
            .collect();
        let (latch, pairs) = bjt_latch_pairs(&bjts, inst.len());
        gs.g18_jpairs = pairs;
        let s = p
            .lte_inst
            .iter()
            .map(|&i| latch.get(i as usize).copied().unwrap_or(false))
            .collect();
        self.set_g18_self(s);
    }

    /// Sets the self-linked LTE states of G18 (per state; see `g18_self`).
    fn set_g18_self(&mut self, s: Vec<bool>) {
        self.g18_self = s;
        self.g18_linked();
    }

    /// `.options fs_ghostb=0`: no lock-step links (G18 as before).
    pub fn clear_g18_sync(&mut self) {
        let n = self.g18s_ptr.len();
        self.set_g18_sync_links(vec![0; n], Vec::new());
    }

    fn g18_linked(&mut self) {
        let nonempty =
            |p: &[u32], k: usize| matches!((p.get(k), p.get(k + 1)), (Some(a), Some(b)) if a < b);
        let n = self
            .g18_rect_ptr
            .len()
            .max(self.g18s_ptr.len())
            .saturating_sub(1)
            .max(self.g18_self.len());
        let main = |k: usize| {
            nonempty(&self.g18_rect_ptr, k) || self.g18_self.get(k).copied().unwrap_or(false)
        };
        self.g18_lk = (0..n)
            .filter(|&k| main(k) || nonempty(&self.g18s_ptr, k))
            .map(|k| k as u32)
            .collect();
        self.g18_lkm = (0..n).filter(|&k| main(k)).map(|k| k as u32).collect();
    }

    /// G18 chatter filter window (`.options fs_ghostq`, 0 = off).
    pub fn set_g18_quiet(&mut self, q: u32) {
        self.g18_q = u64::from(q);
    }

    /// G18 chatter filter: decision `d` chatters, i.e. it flipped within the last `g18_q`
    /// accepted points or the G4 rate rule holds it (a knee that keeps flipping, not an
    /// isolated crossing).
    fn g18_chatter(&self, d: usize) -> bool {
        if self.g18_q == 0 {
            return false;
        }
        let recent = matches!(self.g18_flip.get(d), Some(&f) if f != u64::MAX
            && self.g4_points.saturating_sub(f) <= self.g18_q);
        recent
            || (self.g4_rate_k > 0
                && self.g4_mask.get(d).copied().unwrap_or(false)
                && self.rate_held(d))
    }

    /// G18 device condition of LTE state `k` at a candidate with decision bits `bits`: a
    /// linked rectifier (junction or ideal diode) crosses its knee in this step, i.e. its
    /// conduction bit differs from the last accepted point. A ghost current that meets a knee
    /// is rectified into a real charge or edge-time error; a ghost elsewhere (purely
    /// capacitive, an oscillator's companion ringing) stays a bounded trapezoidal artefact.
    fn g18_rectified(&self, k: usize, bits: &[bool]) -> bool {
        let (a, b) = match (self.g18_rect_ptr.get(k), self.g18_rect_ptr.get(k + 1)) {
            (Some(&a), Some(&b)) => (a as usize, b as usize),
            _ => return false,
        };
        self.g18_rect[a..b].iter().any(|&d| {
            let d = d as usize;
            matches!((bits.get(d), self.last_bits.get(d)), (Some(x), Some(y)) if x != y)
                && !self.g18_chatter(d)
        })
    }

    /// G18 lock-step condition of LTE state `k`: a
    /// lock-step-linked decision ([`g18_sync_links`]) flips at this candidate and flipped at
    /// each of the last `G18_SYNC` accepted points, i.e. it chatters in step with the
    /// alternating flow and rectifies it (a limit()/min/max clamp or switch fed by the ringing
    /// node: the clamped half-waves leave a net current). The chatter filter does not
    /// apply: chatter is the signature here.
    fn g18_synced(&self, k: usize, bits: &[bool]) -> bool {
        let (a, b) = match (self.g18s_ptr.get(k), self.g18s_ptr.get(k + 1)) {
            (Some(&a), Some(&b)) => (a as usize, b as usize),
            _ => return false,
        };
        self.g18s[a..b].iter().any(|&d| {
            let d = d as usize;
            matches!((bits.get(d), self.last_bits.get(d)), (Some(x), Some(y)) if x != y)
                && self.g18s_armed(d)
        })
    }

    /// Decision `d` flipped at each of the last `G18_SYNC` accepted points.
    fn g18s_armed(&self, d: usize) -> bool {
        matches!((self.g18s_last.get(d), self.g18s_run.get(d)),
            (Some(&l), Some(&r)) if l.wrapping_add(1) == self.g18s_pt
                && u32::from(r) >= gc::G18_SYNC)
    }

    /// G3 threshold in charge units (default; `.options fs_g3units=0` restores the legacy
    /// ampere comparison): see [`Guards::g3_state`].
    pub fn set_g3_units(&mut self, on: bool) {
        self.g3_units = on;
    }

    /// The run integrates with Gear: G3 is a trapezoidal-ringing guard, and Gear (L-stable, no
    /// companion ringing) has none to damp, so under the charge-unit rule G3 never hits there
    /// (as G18, which is off under Gear). A hit there was a physical oscillation: on
    /// `tests/decks/front/fe2/hold/hold_jf.net` (gear, a held `if()` chatter) two firings cut the
    /// points 1270 -> 1059 and moved the trajectory off a converged run (fs-wavecmp envelope 0 ->
    /// 60 windows). The legacy ampere rule (`fs_g3units=0`) is unchanged.
    pub fn set_g3_gear(&mut self, gear: bool) {
        self.g3_gear = gear;
    }

    /// Diagnostics (`Diag::fs2_ablation` bit 32): no decision counts for G4.
    pub fn disable_g4(&mut self) {
        self.g4_mask.fill(false);
    }

    /// Enable the G4 rate rule with `k` flips per `G4_WINDOW` points (0 = off).
    pub fn set_g4_rate(&mut self, k: u32, probe: bool) {
        let n = self.last_bits.len();
        self.g4_rate_k = k as usize;
        self.g4_rate_ring = vec![u64::MAX; n * k as usize];
        self.g4_probe = probe;
        self.g4_held_run = vec![0; n];
        self.g4_physical = vec![false; n];
        self.g4_noprobe = vec![false; n];
        self.g4_knee = vec![false; n];
    }

    /// The decisions in `knee` are ideal-diode sharp knees: counted in `g4_knee_held` when
    /// held and, with `noprobe` (default; `.options fs_g4probek=1` clears it), exempt from
    /// probation as behavioral decisions are (G4).
    /// Call after [`Guards::set_g4_rate`].
    pub fn set_g4_knee(&mut self, knee: &[bool], noprobe: bool) {
        for (i, &b) in knee.iter().enumerate().take(self.g4_knee.len()) {
            self.g4_knee[i] = b;
            if noprobe {
                self.g4_noprobe[i] |= b;
            }
        }
    }

    /// The decisions in `behav` are exempt from probation (default for behavioral-expression
    /// decisions; `.options fs_g4probeb=1` keeps probation). Call after
    /// [`Guards::set_g4_rate`].
    pub fn set_g4_noprobe(&mut self, behav: &[bool]) {
        for (n, &b) in self.g4_noprobe.iter_mut().zip(behav) {
            *n |= b;
        }
    }

    pub fn with_sizes(venv0: &[f64], n_lte: usize, n_decisions: usize) -> Self {
        let volt: Vec<u32> = (1..venv0.len() as u32)
            .filter(|&u| venv0[u as usize] > 0.0)
            .collect();
        let volt_runs = index_runs(&volt);
        Guards {
            venv: venv0.to_vec(),
            vmax: vec![0.0; venv0.len()],
            g12_lim: venv0.iter().map(|&v| gc::G12_FACTOR * v).collect(),
            jump_lim: venv0.iter().map(|&v| gc::G12_JUMP_FACTOR * v).collect(),
            jump_pend: None,
            g2_count: vec![0; venv0.len()],
            g2_fired_now: Vec::new(),
            g2_sat_pend: None,
            volt,
            volt_runs,
            g2_retry: false,
            valt_d: vec![0.0; venv0.len()],
            valt_run: vec![0; venv0.len()],
            valt_tol: (1e-3, 1e-6),
            valt_on: true,
            g3_ring: vec![[u64::MAX; 4]; n_lte],
            g3_units: true,
            g3_gear: false,
            g3_flux: (0, 0),
            g3_hits: Vec::with_capacity(n_lte),
            g18_ring: vec![[u64::MAX; 4]; n_lte],
            g18_rect_ptr: vec![0; n_lte + 1],
            g18_rect: Vec::new(),
            g18s_ptr: vec![0; n_lte + 1],
            g18s: Vec::new(),
            g18s_dec: Vec::new(),
            g18s_is: Vec::new(),
            g18s_last: vec![u64::MAX; n_decisions],
            g18s_run: vec![0; n_decisions],
            g18s_pt: 0,
            g18s_armed: false,
            g18_lk: Vec::new(),
            g18_lkm: Vec::new(),
            g18_self: Vec::new(),
            g18_q: u64::from(gc::G18_QUIET),
            g18_dec: Vec::new(),
            g18_flip: Vec::new(),
            sw_dec: Vec::new(),
            swh_dec: Vec::new(),
            swh_steps: [0.0; 2],
            swc_dec: Vec::new(),
            lte_runs: Vec::new(),
            lte_runs_n: usize::MAX,
            g3_sq: Vec::new(),
            g4_hist: 0,
            g4_suspended: false,
            g4_no_restart: false,
            rst_extra: Vec::new(),
            ev_extra: Vec::new(),
            last_bits: vec![false; n_decisions],
            g4_mask: vec![true; n_decisions],
            force_be: 0,
            g16_dec: Vec::new(),
            mos_dec: Vec::new(),
            cand_lte: f64::NAN,
            g4_rate_k: 0,
            g4_rate_ring: Vec::new(),
            g4_probe: false,
            g4_held_run: Vec::new(),
            g4_physical: Vec::new(),
            g4_noprobe: Vec::new(),
            g4_knee: Vec::new(),
            g4_points: 0,
        }
    }

    /// G2 at a candidate: `(fire, event)`. Trigger: `|v| > Venv` and `|v - v_last| > Venv`.
    /// On the BE retry a value with `|v_BE| > Venv` confirms the excursion
    /// (`Venv = max(Venv, 2|v_BE|)`, an event for G5); a value inside the envelope is accepted.
    /// Otherwise the trigger fires (reject, retry) until the node's firing bound, then it only
    /// counts as saturated.
    ///
    /// Cost only: outside the retry, each run of consecutive voltage unknowns is first counted
    /// branch-free (vectorized); a run with a trigger is then evaluated node by node exactly as
    /// the sequential rule (`g2_seq`), so verdicts, counts and bounds are the same.
    pub fn g2(&mut self, x: &[f64], x_last: &[f64], gs: &mut GuardStats) -> (bool, bool) {
        let retry = self.g2_retry;
        self.g2_retry = false;
        self.g2_sat_pend = None;
        if retry {
            let volt = std::mem::take(&mut self.volt);
            let r = self.g2_seq(true, &volt, x, x_last, gs);
            self.volt = volt;
            return r;
        }
        self.g2_fired_now.clear();
        let mut fire = false;
        for r in 0..self.volt_runs.len() {
            let (a, b) = self.volt_runs[r];
            let (a, b) = (a as usize, b as usize);
            let xs = &x[a..b];
            let (xl, env) = (&x_last[a..b], &self.venv[a..b]);
            let mut trig = 0u64;
            for j in 0..xs.len() {
                let (v, e) = (xs[j], env[j]);
                trig += ((v.abs() > e) & ((v - xl[j]).abs() > e)) as u64;
            }
            if trig != 0 {
                for u in a..b {
                    fire |= self.g2_trigger(u, x, x_last, gs);
                }
            }
        }
        if fire {
            gs.g2_fired += 1;
            self.g2_retry = true;
        }
        (fire, false)
    }

    /// The G2 trigger of one voltage unknown outside the retry (counts its firing bound).
    #[inline(always)]
    fn g2_trigger(&mut self, u: usize, x: &[f64], x_last: &[f64], gs: &mut GuardStats) -> bool {
        let (env, v) = (self.venv[u], x[u]);
        if v.abs() > env && (v - x_last[u]).abs() > env {
            if (self.g2_count[u] as u32) < gc::G2_MAX_FIRE {
                self.g2_count[u] += 1;
                self.g2_fired_now.push(u as u32);
                return true;
            }
            gs.g2_saturated += 1;
            self.g2_saturate(u as u32, v, env);
        }
        false
    }

    /// Keep the candidate's largest saturated G2 trigger (by `|v| / env`) for the exhaustion
    /// notice (output only; never read by the step control).
    #[cold]
    fn g2_saturate(&mut self, u: u32, v: f64, env: f64) {
        if self
            .g2_sat_pend
            .is_none_or(|(_, pv, pe)| v.abs() / env > pv.abs() / pe)
        {
            self.g2_sat_pend = Some((u, v, env));
        }
    }

    /// G2 exhaustion notice (G2; warn only) at an accepted point (time `t`,
    /// step `h`): when the accepted values are the candidate whose G2 trigger held on a node
    /// with its firing bound spent, the point carries a jump G2 would have rejected; count it
    /// and keep the first. Run before the envelopes take the point (`commit_g2_g12`).
    #[inline]
    fn commit_g2_unguarded(&mut self, x: &[f64], t: f64, h: f64, gs: &mut GuardStats) {
        if let Some((u, v, env)) = self.g2_sat_pend.take() {
            if x.get(u as usize).map(|y| y.to_bits()) == Some(v.to_bits()) {
                gs.g2_unguarded += 1;
                if gs.g2_unguarded_first.is_none() {
                    gs.g2_unguarded_first = Some(G12Hit {
                        t,
                        h,
                        unknown: u,
                        value: v,
                        limit: env,
                    });
                }
            }
        }
    }

    /// G2 node by node over `volt` (the rule as written; the retry path, and the reference of
    /// the run-wise evaluation in tests).
    #[cold]
    fn g2_seq(
        &mut self,
        retry: bool,
        volt: &[u32],
        x: &[f64],
        x_last: &[f64],
        gs: &mut GuardStats,
    ) -> (bool, bool) {
        let (mut fire, mut event) = (false, false);
        if !retry {
            self.g2_fired_now.clear();
        }
        for &u in volt {
            let u = u as usize;
            let (env, v) = (self.venv[u], x[u]);
            if retry {
                if v.abs() > env {
                    self.venv[u] = fmax(env, 2.0 * v.abs());
                    gs.g2_confirmed += 1;
                    event = true;
                }
                continue;
            }
            fire |= self.g2_trigger(u, x, x_last, gs);
        }
        if fire {
            gs.g2_fired += 1;
            self.g2_retry = true;
        }
        (fire, event)
    }

    /// G2 adaptivity at an accepted point: `Venv_i = max(Venv_i, 2|v_i|)`, so the envelope
    /// tracks twice the largest accepted amplitude of the node (a slowly growing resonance never
    /// fires; a jump beyond twice the node's history still does).
    /// Commit an accepted point to the G2 envelopes; returns the largest `|v|` of the voltage
    /// unknowns (the unchecked-step counter `node_abs_max`, reporting only).
    #[cfg(test)]
    pub fn commit_g2(&mut self, x: &[f64]) -> f64 {
        let mut m: f64 = 0.0;
        for &u in &self.volt {
            let u = u as usize;
            let a = x[u].abs();
            m = fmax(m, a);
            self.venv[u] = fmax(self.venv[u], 2.0 * a);
        }
        m
    }

    /// G12 at an accepted point (time `t`, step `h`): warn + flag only, never changes the
    /// integration. Fires when a node voltage exceeds `G12_FACTOR` times the node's initial
    /// G2 envelope; counts the point and keeps the first hit (the largest node of that point).
    #[cold]
    pub fn commit_g12(&self, x: &[f64], t: f64, h: f64, gs: &mut GuardStats) {
        let mut hit: Option<G12Hit> = None;
        for &u in &self.volt {
            let (v, lim) = (x[u as usize], self.g12_lim[u as usize]);
            if v.abs() > lim && hit.is_none_or(|b| v.abs() / lim > b.value.abs() / b.limit) {
                hit = Some(G12Hit {
                    t,
                    h,
                    unknown: u,
                    value: v,
                    limit: lim,
                });
            }
        }
        if hit.is_some() {
            gs.g12_points += 1;
            if gs.g12_first.is_none() {
                gs.g12_first = hit;
            }
        }
    }

    /// G12 stop, evaluated by the caller only at an
    /// accepted point that G12 flagged and whose step is below the step floor: a voltage
    /// unknown beyond its G12 limit that also moved by more than that limit within this one
    /// step (`|v_n| > lim` and `|v_n - v_{n-1}| > lim`). Returns the largest such hit (by
    /// `|v_n| / lim`), `None` if there is none (a value that was already that large, e.g. from
    /// the operating point, or reached it at a resolved step, never stops the run).
    #[cold]
    pub fn g12_stop(&self, x: &[f64], x_last: &[f64], t: f64, h: f64) -> Option<G12Hit> {
        let mut hit: Option<G12Hit> = None;
        for &u in &self.volt {
            let (v, lim) = (x[u as usize], self.g12_lim[u as usize]);
            let jump = (v - x_last[u as usize]).abs();
            if v.abs() > lim
                && jump > lim
                && hit.is_none_or(|b| v.abs() / lim > b.value.abs() / b.limit)
            {
                hit = Some(G12Hit {
                    t,
                    h,
                    unknown: u,
                    value: v,
                    limit: lim,
                });
            }
        }
        hit
    }

    /// Round-off jump notice (G12; warn only), evaluated by the caller only
    /// at an accepted point whose step is at round-off scale (the G12 stop's bound) and while no
    /// jump is pending: the largest voltage jump beyond its `jump_lim` within this one step
    /// (`|v_n - v_{n-1}| > lim`, by jump / limit) becomes pending (`value` = the accepted `v_n`,
    /// `limit` = the node's `jump_lim`); [`Guards::commit_jump_return`] decides it.
    #[cold]
    pub fn commit_roundoff_jump(&mut self, x: &[f64], x_last: &[f64], t: f64, h: f64) {
        if self.jump_pend.is_some() {
            return;
        }
        let mut hit: Option<(f64, f64, G12Hit)> = None;
        for &u in &self.volt {
            let (v, vl, lim) = (x[u as usize], x_last[u as usize], self.jump_lim[u as usize]);
            let r = (v - vl).abs() / lim;
            if r > 1.0 && hit.is_none_or(|(b, _, _)| r > b) {
                let at = G12Hit {
                    t,
                    h,
                    unknown: u,
                    value: v,
                    limit: lim,
                };
                hit = Some((r, vl, at));
            }
        }
        if let Some((_, vl, at)) = hit {
            self.jump_pend = Some((vl, at, gc::G12_JUMP_RETURN));
        }
    }

    /// G2 floor rule: drop the pending retry of a firing that is handled as a Newton
    /// failure instead (the next attempt is checked as a fresh candidate), and refund the
    /// firing to the nodes' bounds: the bound limits confirming retries, and this firing ran
    /// none (repeated floor firings would otherwise spend it, and later real jumps on the node
    /// would pass unguarded). The rule itself stays bounded: each such firing is a Newton-failure
    /// cut, at the minimum step a G6 raise (`G6_MAX_RAISES` per interval).
    pub fn g2_cancel_retry(&mut self) {
        self.g2_retry = false;
        for &u in &self.g2_fired_now {
            self.g2_count[u as usize] -= 1;
        }
        self.g2_fired_now.clear();
    }

    /// Whether a round-off jump is pending (see [`Guards::commit_jump_return`]).
    #[inline(always)]
    pub fn jump_pending(&self) -> bool {
        self.jump_pend.is_some()
    }

    /// Round-off jump notice at an accepted point after the jump: a node back within its limit
    /// of the value before the jump makes the jump a spike (counted in `g12_jump`, the first
    /// kept); otherwise one of the `G12_JUMP_RETURN` points is spent and the jump is dropped
    /// when none is left (a lasting step, e.g. an ideal inductive kick, is circuit behaviour).
    #[cold]
    pub fn commit_jump_return(&mut self, x: &[f64], gs: &mut GuardStats) {
        let Some((before, hit, left)) = self.jump_pend.as_mut() else {
            return;
        };
        if (x[hit.unknown as usize] - *before).abs() <= hit.limit {
            gs.g12_jump += 1;
            if gs.g12_jump_first.is_none() {
                gs.g12_jump_first = Some(*hit);
            }
            self.jump_pend = None;
        } else {
            *left -= 1;
            if *left == 0 {
                self.jump_pend = None;
            }
        }
    }

    /// `commit_g2` then [`Guards::commit_g12`] at an accepted point (time `t`, step `h`) in one
    /// branch-free (vectorized) pass over the runs of voltage unknowns; same envelopes,
    /// counters, first hit and return value. G12 reads only its fixed limits, so it runs (the
    /// sequential rule) only when some `|v|` exceeds its limit. The largest `|v|` is the
    /// largest bit pattern of the non-negative `|v|` (the same value as the sequential `fmax`
    /// chain); a NaN (bits above +inf) falls back to that chain.
    #[cfg(test)]
    pub fn commit_g2_g12(&mut self, x: &[f64], t: f64, h: f64, gs: &mut GuardStats) -> f64 {
        self.commit_g2_g12_valt(x, None, t, h, gs)
    }

    /// [`Guards::commit_g2_g12`], with `x_last` (the previous accepted values) also
    /// [`Guards::commit_valt`] in the same pass over the runs (same counters).
    pub fn commit_g2_g12_valt(
        &mut self,
        x: &[f64],
        x_last: Option<&[f64]>,
        t: f64,
        h: f64,
        gs: &mut GuardStats,
    ) -> f64 {
        if self.g2_sat_pend.is_some() {
            self.commit_g2_unguarded(x, t, h, gs);
        }
        let (mut mb, mut over) = (0u64, 0u64);
        let (mut rmax, mut new) = (0u32, 0u32);
        for r in 0..self.volt_runs.len() {
            let (a, b) = self.volt_runs[r];
            let (a, b) = (a as usize, b as usize);
            let xs = &x[a..b];
            if let Some(xl) = x_last {
                let (dp, run) = (&mut self.valt_d[a..b], &mut self.valt_run[a..b]);
                valt_kernel(self.valt_tol, xs, &xl[a..b], dp, run, &mut rmax, &mut new);
            }
            let (venv, lim) = (&mut self.venv[a..b], &self.g12_lim[a..b]);
            let vm = &mut self.vmax[a..b];
            for j in 0..xs.len() {
                let v = xs[j].abs();
                venv[j] = fmax(venv[j], 2.0 * v);
                vm[j] = fmax(vm[j], v);
                let vb = v.to_bits();
                mb = if vb > mb { vb } else { mb };
                over += (v > lim[j]) as u64;
            }
        }
        if x_last.is_some() {
            valt_count(rmax, new, gs);
        }
        if over != 0 {
            self.commit_g12(x, t, h, gs);
        }
        if mb <= f64::INFINITY.to_bits() {
            f64::from_bits(mb)
        } else {
            self.volt
                .iter()
                .fold(0.0, |m, &u| fmax(m, x[u as usize].abs()))
        }
    }

    /// [`Guards::vmax`] at the initial point of an analysis (its accepted points update it in
    /// [`Guards::commit_g2_g12`]).
    pub fn note_vmax(&mut self, x: &[f64]) {
        for &(a, b) in &self.volt_runs {
            let (a, b) = (a as usize, b as usize);
            for (m, v) in self.vmax[a..b].iter_mut().zip(&x[a..b]) {
                *m = fmax(*m, v.abs());
            }
        }
    }

    /// Solution tolerance of the voltage alternation counters (`.options reltol`, `vntol`).
    pub fn set_valt_tol(&mut self, reltol: f64, vntol: f64) {
        self.valt_tol = (reltol, vntol);
    }

    /// Voltage alternation counters (stats only, never read by the step
    /// control, no WARNING) at an accepted point (previous accepted values `x_last`): a voltage
    /// unknown alternates when its increment and its previous significant increment have
    /// opposite signs and the increment exceeds twice the solution tolerance
    /// ([`gc::VALT_RUN`]). Counts the accepted points with a sustained unknown
    /// (`valt_points`), the runs reaching `VALT_RUN` (`valt_sustained`) and the longest run
    /// (`valt_run_max`).
    ///
    /// Cost only: one branch-free pass over the runs of voltage unknowns; the engine runs it
    /// inside [`Guards::commit_g2_g12_valt`]'s pass.
    #[cfg(test)]
    pub fn commit_valt(&mut self, x: &[f64], x_last: &[f64], gs: &mut GuardStats) {
        let (mut rmax, mut new) = (0u32, 0u32);
        for r in 0..self.volt_runs.len() {
            let (a, b) = self.volt_runs[r];
            let (a, b) = (a as usize, b as usize);
            let (dp, run) = (&mut self.valt_d[a..b], &mut self.valt_run[a..b]);
            valt_kernel(
                self.valt_tol,
                &x[a..b],
                &x_last[a..b],
                dp,
                run,
                &mut rmax,
                &mut new,
            );
        }
        valt_count(rmax, new, gs);
    }

    /// G3 at a candidate (point index `point` = accepted points so far): true if any LTE state
    /// shows non-decaying point-to-point alternation above `10*tol*h` (charge units, default:
    /// trapezoidal candidates only, not under Gear) or `10*tol` (`fs_g3units=0`).
    ///
    /// Cost only: the states are visited in runs of equally spaced state slots, in chunks of
    /// [`G3_CHUNK`]; the first stage ([`g3_open`]) of a chunk is evaluated branch-free
    /// (vectorized), and only a chunk with an open state is evaluated state by state with the
    /// whole rule (`g3_state`). A state that is not open neither fires nor saturates, so
    /// verdict, hits (ascending) and counters are those of the sequential scan.
    pub fn g3(
        &mut self,
        st: [&[f64]; 4],
        lte: &[(u32, u32)],
        l: &LteStep,
        point: u64,
        gs: &mut GuardStats,
    ) -> bool {
        self.g3_hits.clear();
        // the charge-unit rule is a trapezoidal-ringing guard: it does not hit under
        // Gear nor on a backward-Euler candidate (the order-1 steps of G7
        // islands, G21 retries, step-floor and restart steps cannot ring trapezoidally; hits
        // there cost Newton failures on g7_island, the G6 crawl warning and G21's savings).
        // `fs_g3units=0` keeps the legacy rule unchanged
        if self.g3_units && (self.g3_gear || l.ord != 2) {
            return false;
        }
        if self.lte_runs_n != lte.len() {
            self.lte_runs = state_runs(lte);
            self.g3_sq = short_slots(&self.lte_runs);
            self.lte_runs_n = lte.len();
        }
        debug_assert!(
            self.lte_runs
                .iter()
                .all(|&(k0, q0, n, s)| { (0..n).all(|j| lte[(k0 + j) as usize].0 == q0 + j * s) })
        );
        // the runs shorter than a chunk (device charge blocks, a few capacitors) are one partial
        // chunk each: their first stage over all of them at once (`g3_sq`, four at a time,
        // branch-free); when none is open they evaluate no state and are skipped below
        let short_open = any_open(st, &self.g3_sq);
        let runs = std::mem::take(&mut self.lte_runs);
        for &(k0, q0, n, s) in &runs {
            let (k0, q0, n, s) = (k0 as usize, q0 as usize, n as usize, s as usize);
            if n < G3_CHUNK && !short_open {
                continue;
            }
            let mut j0 = 0;
            while j0 < n {
                let j1 = (j0 + G3_CHUNK).min(n);
                // one OR of the chunk's verdicts (a plain bool reduction: it vectorizes)
                let mut open = false;
                if j1 - j0 == G3_CHUNK && s == 1 {
                    let (a, b) = (&st[0][q0 + j0..q0 + j1], &st[1][q0 + j0..q0 + j1]);
                    let (c, d) = (&st[2][q0 + j0..q0 + j1], &st[3][q0 + j0..q0 + j1]);
                    for j in 0..G3_CHUNK {
                        open |= g3_open(a[j], b[j], c[j], d[j]);
                    }
                } else if j1 - j0 == G3_CHUNK {
                    // strided run: gather the chunk (same values)
                    let mut c = [[0.0f64; G3_CHUNK]; 4];
                    for (cv, sv) in c.iter_mut().zip(st) {
                        let sv = &sv[q0 + j0 * s..=q0 + (j1 - 1) * s];
                        for (j, v) in cv.iter_mut().enumerate() {
                            *v = sv[j * s];
                        }
                    }
                    let [c0, c1, c2, c3] = &c;
                    for j in 0..G3_CHUNK {
                        open |= g3_open(c0[j], c1[j], c2[j], c3[j]);
                    }
                } else {
                    for j in j0..j1 {
                        let q = q0 + j * s;
                        open |= g3_open(st[0][q], st[1][q], st[2][q], st[3][q]);
                    }
                }
                if open {
                    for k in k0 + j0..k0 + j1 {
                        self.g3_state(k, st, lte, l, point, gs);
                    }
                }
                j0 = j1;
            }
        }
        self.lte_runs = runs;
        !self.g3_hits.is_empty()
    }

    /// The whole G3 rule for LTE state `k` (pushes a hit).
    #[cold]
    fn g3_state(
        &mut self,
        k: usize,
        st: [&[f64]; 4],
        lte: &[(u32, u32)],
        l: &LteStep,
        point: u64,
        gs: &mut GuardStats,
    ) {
        let (q, i) = (lte[k].0 as usize, lte[k].1 as usize);
        let (q0, q1, q2, q3) = (st[0][q], st[1][q], st[2][q], st[3][q]);
        if !g3_open(q0, q1, q2, q3) {
            return;
        }
        let d0 = q0 - q1;
        let tol = l.tol(q0, q1, st[0][i], st[1][i]);
        // `tol` is a flow (amperes, spec 4.3) while `d0` is a charge step: the rule compares the
        // charge with the tolerance times the step `h` (a charge).
        // `fs_g3units=0` keeps the legacy comparison with the flow itself, which a small
        // capacitor's charge step never exceeds (the guard was blind there)
        // the charge-unit rule needs a ringing charge, so (a) a
        // linear inductor's flux keeps the legacy threshold: its alternation at a step past the
        // LC period is a resonance that trapezoidal integration carries at its amplitude (as
        // LTspice, which has no such guard, does), not the ringing of a stiff charge mode; and
        // (b) a charge step below the charge tolerance `chgtol` (the solver's own charge
        // resolution) is noise, not ringing. On an oscillator still below its start-up
        // threshold both are the start-up seed, which a forced order-1 step damps away
        // (no oscillation; tests/decks/core/lc_osc_startup.net). Held hits
        // are counted (`g3_flux_held`, `g3_floor_held`; per candidate and state)
        let flux = self.g3_units && (self.g3_flux.0..self.g3_flux.1).contains(&k);
        let thr = if self.g3_units && !flux {
            gc::G3_TOL_FACTOR * fmax(tol * l.h, l.chgtol)
        } else {
            gc::G3_TOL_FACTOR * tol
        };
        if d0.abs() <= thr {
            if self.g3_units && d0.abs() > gc::G3_TOL_FACTOR * tol * l.h {
                if flux {
                    gs.g3_flux_held += 1;
                } else {
                    gs.g3_floor_held += 1;
                }
            }
            return;
        }
        let ring = &self.g3_ring[k];
        let full = ring.iter().all(|&r| r != u64::MAX);
        let oldest = ring.iter().copied().min().unwrap_or(u64::MAX);
        if full && point - oldest < gc::G3_WINDOW as u64 {
            gs.g3_saturated += 1;
            return;
        }
        self.g3_hits.push(k as u32);
    }

    pub fn commit_g3(&mut self, point: u64, gs: &mut GuardStats) {
        if self.g3_hits.is_empty() {
            return;
        }
        self.g3_enter_hits(point);
        gs.g3_fired += 1;
        if self.force_be < gc::G3_BE_STEPS {
            self.force_be = gc::G3_BE_STEPS;
        }
    }

    /// G3 band veto (G3/G5): the candidate's G3 hits vetoed
    /// its band acceptance (it is rejected and retried at the LTE's own step). Counted
    /// (`g3_vetoed`) and entered into the hit states' firing windows like a firing, so a state
    /// vetoes at most `G3_MAX_FIRE` times per `G3_WINDOW` accepted points (then it saturates and
    /// no longer vetoes); the caller also bounds the vetoes per accepted point
    /// (`G3_VETO_MAX`). No forced order 1: that stays the action of an accepted firing.
    pub fn veto_g3(&mut self, point: u64, gs: &mut GuardStats) {
        if self.g3_hits.is_empty() {
            return;
        }
        self.g3_enter_hits(point);
        gs.g3_vetoed += 1;
    }

    /// Enters the current G3 hits at accepted-point index `point` into their firing windows.
    fn g3_enter_hits(&mut self, point: u64) {
        for &k in &self.g3_hits {
            let ring = &mut self.g3_ring[k as usize];
            // replace an empty slot, else the oldest firing
            let j = match ring.iter().position(|&r| r == u64::MAX) {
                Some(j) => j,
                None => (0..4).min_by_key(|&j| ring[j]).unwrap_or(0),
            };
            ring[j] = point;
        }
    }

    /// G18 trap ghost current at a trapezoidal (order-2) candidate, point index
    /// `point` (accepted points so far), decision bits `bits`: true if any LTE state's flow is a
    /// ghost ([`ghost_open`]) above `G3_TOL_FACTOR * tol` and a rectifier linked to the state
    /// crosses its knee in this step ([`Guards::g18_rectified`]). The caller rejects the
    /// candidate and retries the step at order 1, so a firing is recorded here (there is no
    /// accept commit). Bound: at most `G18_MAX_FIRE` firings per state in any window of
    /// `G18_WINDOW` accepted points, then that state only counts as saturated.
    ///
    /// Cost only: only the linked states (`g18_lk`) are scanned (an unlinked state is never
    /// rectified, so it neither fires nor saturates; decks without rectifiers
    /// paid a pass over all states per order-2 candidate); one branch-free pass first, then states are
    /// evaluated one by one only when some state is open (a state that is not open neither
    /// fires nor saturates).
    pub fn g18(
        &mut self,
        st: [&[f64]; 4],
        lte: &[(u32, u32)],
        l: &LteStep,
        point: u64,
        bits: &[bool],
        gs: &mut GuardStats,
    ) -> bool {
        // a lock-step-only state fires only while some linked decision is armed
        let lk = if self.g18s_armed {
            std::mem::take(&mut self.g18_lk)
        } else {
            std::mem::take(&mut self.g18_lkm)
        };
        let fired = self.g18_scan(&lk, st, lte, l, point, bits, gs);
        if self.g18s_armed {
            self.g18_lk = lk;
        } else {
            self.g18_lkm = lk;
        }
        fired
    }

    /// [`Guards::g18`] over the LTE states `lk` (ascending).
    #[allow(clippy::too_many_arguments)]
    fn g18_scan(
        &mut self,
        lk: &[u32],
        st: [&[f64]; 4],
        lte: &[(u32, u32)],
        l: &LteStep,
        point: u64,
        bits: &[bool],
        gs: &mut GuardStats,
    ) -> bool {
        let mut open = false;
        for &k in lk {
            if let Some(&(_, i)) = lte.get(k as usize) {
                let i = i as usize;
                open |= ghost_open(st[0][i], st[1][i], st[2][i]);
            }
        }
        if !open {
            return false;
        }
        let (mut fired, mut knee, mut junction) = (false, false, false);
        for &k in lk {
            let k = k as usize;
            let Some(&(q, i)) = lte.get(k) else {
                continue;
            };
            let (q, i) = (q as usize, i as usize);
            let (i0, i1) = (st[0][i], st[1][i]);
            if !ghost_open(i0, i1, st[2][i]) {
                continue;
            }
            let tol = l.tol(st[0][q], st[1][q], i0, i1);
            if i0.abs() <= gc::G3_TOL_FACTOR * tol {
                continue;
            }
            // a self-linked junction state (fs_ghostj) needs no knee crossing
            let by_self = self.g18_self.get(k).copied().unwrap_or(false);
            let by_knee = self.g18_rectified(k, bits);
            let by_sync = !by_knee && self.g18_synced(k, bits);
            if !(by_knee || by_self || by_sync) {
                continue;
            }
            // self-linked only (no knee crossing, no lock-step chatter behind it): the ghost
            // must be `G18_SELF_TOL_X` times stronger
            if by_self
                && !by_knee
                && !by_sync
                && i0.abs() <= gc::G18_SELF_TOL_X * gc::G3_TOL_FACTOR * tol
            {
                continue;
            }
            let Some(ring) = self.g18_ring.get_mut(k) else {
                continue;
            };
            let full = ring.iter().all(|&r| r != u64::MAX);
            let oldest = ring.iter().copied().min().unwrap_or(u64::MAX);
            if full && point.saturating_sub(oldest) < u64::from(gc::G18_WINDOW) {
                gs.g18_saturated += 1;
                continue;
            }
            // replace an empty slot, else the oldest firing
            let j = match ring.iter().position(|&r| r == u64::MAX) {
                Some(j) => j,
                None => (0..4).min_by_key(|&j| ring[j]).unwrap_or(0),
            };
            ring[j] = point;
            fired = true;
            knee |= by_knee;
            junction |= by_self && !by_knee;
        }
        if fired {
            gs.g18_fired += 1;
            gs.g18_junction += u64::from(junction && !knee);
            gs.g18_sync += u64::from(!knee && !junction);
        }
        fired
    }

    /// G4 at a candidate: any (non crossing-only) decision bit differs from the last accepted
    /// point, except a decision held by the rate rule (`g4_rate_k`).
    pub fn g4_flip(&self, bits: &[bool]) -> bool {
        self.g4_flips(bits).0
    }

    /// `fs_bloc`: the earliest crossing, as a fraction of the step,
    /// of the located decisions `loc` (`PlanCx::locate`) that flipped since the last accepted
    /// point (`last`), their crossing values linear between `c0` (there) and `c1` (the
    /// candidate). A condition-only comparison counts only when an `if` of the same source
    /// changed its branch too (else the source's value did not jump). `None` when none flipped,
    /// or when the values show no crossing.
    pub fn loc_cross(
        &self,
        last: &[bool],
        bits: &[bool],
        loc: &[u32],
        inst: &[fs_ir::InstId],
        c0: &[f64],
        c1: &[f64],
    ) -> Option<f64> {
        let mut best: Option<f64> = None;
        for &d in loc {
            let d = d as usize;
            if bits[d] == last[d] {
                continue;
            }
            let f = c0[d] / (c0[d] - c1[d]);
            // false for a NaN and for two values on one side
            if !(0.0..=1.0).contains(&f) {
                continue;
            }
            if !self.g4_mask[d] {
                // a source's decisions are declared one after the other
                let on = |k: &usize| inst[*k] == inst[d];
                let jumps = |k: usize| self.g4_mask[k] && bits[k] != last[k];
                if !((0..d).rev().take_while(on).any(jumps)
                    || (d + 1..bits.len()).take_while(on).any(jumps))
                {
                    continue;
                }
            }
            best = Some(best.map_or(f, |b| fmin(b, f)));
        }
        best
    }

    /// The jump to locate in a candidate (`fs_bloc`): [`Guards::loc_cross`], and for `gates`
    /// (`fs_bloc=2`, `Plan::dec_gate`) the earliest input crossing that switched its output.
    /// `c`: the crossing values one point before the accepted one, there and at the candidate;
    /// `r`: this step over the last. An input that jumps itself (a gate behind another one)
    /// shows no place: it counts only when nothing that moves on as before crossed.
    pub fn loc_jump(
        &self,
        p: &crate::plan::Plan,
        gates: &[[u32; 2]],
        last: Option<&[bool]>,
        bits: &[bool],
        c: [&[f64]; 3],
        r: f64,
    ) -> Option<f64> {
        let last = last.unwrap_or(&self.last_bits);
        let mut best = self.loc_cross(last, bits, &p.dec_loc, &p.dec_inst, c[1], c[2]);
        let mut jumped: Option<f64> = None;
        for &[d, o] in gates {
            let (d, o) = (d as usize, o as usize);
            if bits[d] == last[d] || bits[o] == last[o] {
                continue;
            }
            let (c0, c1) = (c[1][d], c[2][d]);
            let f = c0 / (c0 - c1);
            if !(0.0..=1.0).contains(&f) {
                continue;
            }
            let (dc, was) = (c1 - c0, (c0 - c[0][d]) * r);
            let to = if (dc - was).abs() <= 0.5 * dc.abs() {
                &mut best
            } else {
                &mut jumped
            };
            *to = Some(to.map_or(f, |b| fmin(b, f)));
        }
        best.or(jumped)
    }

    /// Diagnostics (`Sim::set_g4_extra`): a flip of an `extra` decision vs the last accepted point.
    pub fn extra_flip(&self, bits: &[bool], extra: &[bool]) -> bool {
        bits.iter()
            .zip(&self.last_bits)
            .zip(extra)
            .any(|((b, l), x)| *x && b != l)
    }

    /// Diagnostics (`RunStats::lte_trace`): the G4 decisions (rate rule ignored) that differ
    /// from the last accepted point.
    pub fn flipped<'a>(&'a self, bits: &'a [bool]) -> impl Iterator<Item = usize> + 'a {
        bits.iter()
            .zip(&self.last_bits)
            .zip(&self.g4_mask)
            .enumerate()
            .filter(|(_, ((b, l), m))| **m && b != l)
            .map(|(i, _)| i)
    }

    /// `(g4_flip(bits), any)`: `any` = some G4 decision flipped, the rate rule ignored
    /// (`g4_flips` counts these; the suspension window counts `flip` only; `flip` implies
    /// `any`).
    ///
    /// Cost only: `any` is one branch-free OR over the bits (it vectorizes; flips are rare, so
    /// the short-circuit scan read every bit anyway), and only when it is true are the flipped
    /// decisions tested against the rate rule. Same verdicts as the scans
    /// `any(m && a != b)` and `any(m && a != b && !rate_held(i))` over the common length.
    pub fn g4_flips(&self, bits: &[bool]) -> (bool, bool) {
        let n = bits.len().min(self.last_bits.len()).min(self.g4_mask.len());
        let (a, b, m) = (&bits[..n], &self.last_bits[..n], &self.g4_mask[..n]);
        let mut acc = 0u8;
        for k in 0..n {
            acc |= (u8::from(a[k]) ^ u8::from(b[k])) & u8::from(m[k]);
        }
        let any = acc != 0;
        if !any || self.g4_rate_k == 0 {
            return (any, any);
        }
        let flip = (0..n).any(|i| m[i] && a[i] != b[i] && !self.rate_held(i));
        (flip, any)
    }

    /// Rate rule: decision `i`'s previous `g4_rate_k` flips all lie within the last
    /// `G4_WINDOW - 1` accepted points (with this one, more than `k` flips per window).
    fn rate_held(&self, i: usize) -> bool {
        let k = self.g4_rate_k;
        let oldest = self.g4_rate_ring[i * k + k - 1];
        !self.g4_physical[i] && oldest != u64::MAX && self.g4_points - oldest < gc::G4_WINDOW as u64
    }

    /// `flip` = `g4_flip(bits)` (the restart/event flip, before this commit); the engine calls
    /// `commit_g4_with` with both flags of one `g4_flips` scan.
    #[cfg(test)]
    pub fn commit_g4(&mut self, bits: &[bool], flip: bool, gs: &mut GuardStats) {
        // with the rate rule off `any` == `flip` (the window counts every flip)
        let any = flip || (self.g4_rate_k > 0 && self.g4_flips(bits).1);
        self.commit_g4_with(bits, (flip, any), gs);
    }

    /// `commit_g4` with `(flip, any)` = `g4_flips(bits)` (before this commit): the
    /// restart/event flip and whether any G4 decision flipped (rate rule ignored).
    pub fn commit_g4_with(
        &mut self,
        bits: &[bool],
        (flip, any): (bool, bool),
        gs: &mut GuardStats,
    ) {
        // the suspension window counts the restart flips only
        // a flip the rate rule holds restarts nothing, so a chattering decision
        // must not suspend the restart of an isolated flip elsewhere (a comparator switch
        // stepped across at order 2 rang for seconds on a stiff node)
        self.g4_hist = (self.g4_hist << 1) | flip as u64;
        let pop = self.g4_hist.count_ones();
        let half = gc::G4_WINDOW / 2;
        let quarter = gc::G4_WINDOW / 4;
        if self.g4_suspended {
            if pop < quarter {
                self.g4_suspended = false;
            }
        } else if pop > half {
            self.g4_suspended = true;
            gs.g4_suspensions += 1;
        }
        if any {
            gs.g4_flips += 1;
            if !flip {
                gs.g4_rate_held += 1;
            } else if !self.g4_suspended {
                gs.g4_restarts += 1;
                if self.force_be < 1 && !self.g4_no_restart {
                    self.force_be = 1;
                }
            }
            let k = self.g4_rate_k;
            if k > 0 {
                let n = self.g4_points;
                for (i, &bit) in bits.iter().enumerate() {
                    if self.g4_mask[i] && bit != self.last_bits[i] {
                        if self.g4_knee[i] && self.rate_held(i) {
                            gs.g4_knee_held += 1;
                        }
                        if self.g4_probe && !self.g4_noprobe[i] {
                            if self.rate_held(i) {
                                self.g4_held_run[i] += 1;
                                if self.g4_held_run[i] >= k as u32 {
                                    self.g4_physical[i] = true;
                                    gs.g4_rate_physical += 1;
                                }
                            } else {
                                self.g4_held_run[i] = 0;
                            }
                        }
                        let r = &mut self.g4_rate_ring[i * k..(i + 1) * k];
                        r.copy_within(0..k - 1, 1);
                        r[0] = n;
                    }
                }
            }
        }
        if self.g18_q > 0 {
            for &d in &self.g18_dec {
                let d = d as usize;
                if let (Some(x), Some(y)) = (bits.get(d), self.last_bits.get(d)) {
                    if x != y {
                        self.g18_flip[d] = self.g4_points;
                    }
                }
            }
        }
        // lock-step flip runs: only a flip changes a run (a commit without one ends every run);
        // only the flipped decisions are visited: a chunk without a flip is skipped by one
        // compare (O(bits / CHUNK + flips) per commit instead of O(linked decisions))
        let pt = self.g18s_pt;
        let mut armed = false;
        if !self.g18s_dec.is_empty() {
            const CHUNK: usize = 64;
            let chunks = bits.chunks(CHUNK).zip(self.last_bits.chunks(CHUNK));
            for (c, (a, b)) in chunks.enumerate() {
                if a == b {
                    continue;
                }
                for (j, (x, y)) in a.iter().zip(b).enumerate() {
                    if x == y {
                        continue;
                    }
                    let d = c * CHUNK + j;
                    if let (Some(true), Some(l), Some(r)) = (
                        self.g18s_is.get(d).copied(),
                        self.g18s_last.get_mut(d),
                        self.g18s_run.get_mut(d),
                    ) {
                        // u64::MAX (none) wraps to 0: run 0 + 1 = a new run
                        *r = if l.wrapping_add(1) == pt {
                            r.saturating_add(1)
                        } else {
                            1
                        };
                        *l = pt;
                        armed |= u32::from(*r) >= gc::G18_SYNC;
                    }
                }
            }
        }
        self.g18s_armed = armed;
        self.g18s_pt = pt + 1;
        self.g4_points += 1;
        self.last_bits.copy_from_slice(bits);
    }

    /// G16 (warn only) at an accepted transient point, before `commit_g4`: an
    /// attempt with at least `G16_MIN_LOADS` Newton loads across which a discrete-state
    /// decision changed vs the previous accepted point is counted, the first
    /// `G16_NOTICE_MAX` are kept for the notice lines. Reads only; never changes a result.
    pub fn g16(&self, bits: &[bool], t: f64, h: f64, loads: u64, gs: &mut GuardStats) {
        if loads < gc::G16_MIN_LOADS {
            return;
        }
        let mut changed = 0u32;
        let mut first = 0u32;
        for &(d, i) in &self.g16_dec {
            if bits[d as usize] != self.last_bits[d as usize] {
                if changed == 0 {
                    first = i;
                }
                changed += 1;
            }
        }
        if changed > 0 {
            gs.g16_points += 1;
            if gs.g16_hits.len() < gc::G16_NOTICE_MAX {
                gs.g16_hits.push(G16Hit {
                    t,
                    h,
                    loads,
                    inst: first,
                    changed,
                });
            }
        }
    }

    /// Whether a discrete-state decision differs from the last accepted point's (G16's set).
    pub fn g16_changed(&self, bits: &[bool]) -> bool {
        (self.g16_dec.iter()).any(|&(d, _)| bits[d as usize] != self.last_bits[d as usize])
    }

    /// (statistics only) at an accepted transient point, before `commit_g4`:
    /// a MOSFET decision (region select) differs from the previous accepted point's
    /// (`mos_region_points`); of these, the points the LTE test accepted with an estimate of at
    /// least twice the step (`min(est, strict) >= 2 h`: the step-growth cap, the LTE did not
    /// see the region change; `mos_region_lte_blind`). Consumes [`Guards::cand_lte`].
    pub fn mos_region(&mut self, bits: &[bool], gs: &mut GuardStats) {
        let r = std::mem::replace(&mut self.cand_lte, f64::NAN);
        let changed = self
            .mos_dec
            .iter()
            .any(|&d| bits[d as usize] != self.last_bits[d as usize]);
        if changed {
            gs.mos_region_points += 1;
            gs.mos_region_lte_blind += u64::from(r >= 2.0);
        }
    }

    /// The decisions whose flips [`Guards::sw_flipped`] reports.
    pub fn set_sw_decisions(&mut self, dec: Vec<u32>) {
        self.sw_dec = dec;
    }

    /// (output only): one of the [`Guards::set_sw_decisions`] decisions differs from the
    /// last accepted point (call before `commit_g4_with`).
    pub fn sw_flipped(&self, bits: &[bool]) -> bool {
        self.sw_dec.iter().any(|&d| {
            matches!((bits.get(d as usize), self.last_bits.get(d as usize)), (Some(x), Some(y)) if x != y)
        })
    }

    /// The decisions whose flips [`Guards::swh_flipped`] reports.
    pub fn set_swh_decisions(&mut self, dec: Vec<u32>) {
        self.swh_dec = dec;
    }

    /// The run has hard S/W switches. Without them [`Guards::swh_flipped`] and
    /// [`Guards::swc_flipped`] (whose decisions are a subset) are not called.
    pub fn has_swh(&self) -> bool {
        !self.swh_dec.is_empty()
    }

    /// The decisions whose flips [`Guards::swc_flipped`] reports.
    pub fn set_swc_decisions(&mut self, dec: Vec<u32>) {
        self.swc_dec = dec;
    }

    /// (output only, call at an accepted point before `commit_g4_with`): whether a hard
    /// switch whose closure is a capacitive spike changed state against the last accepted
    /// point.
    pub fn swc_flipped(&self, bits: &[bool]) -> bool {
        self.swc_dec.iter().any(|&d| {
            matches!((bits.get(d as usize), self.last_bits.get(d as usize)), (Some(x), Some(y)) if x != y)
        })
    }

    /// (output only, call at an accepted point before `commit_g4_with`): whether a hard
    /// S/W switch changed state against the last accepted point, and the switch-spike
    /// resolution there: the largest of this step `h` and the two accepted steps before it
    /// (with `fs_swloc` the steps around a located crossing are short; the step before them
    /// is the resolution the run had). Records `h` for the next point either way.
    pub fn swh_flipped(&mut self, bits: &[bool], h: f64) -> Option<f64> {
        let flipped = self.swh_dec.iter().any(|&d| {
            matches!((bits.get(d as usize), self.last_bits.get(d as usize)), (Some(x), Some(y)) if x != y)
        });
        let r = fs_spec::fmax(h, fs_spec::fmax(self.swh_steps[0], self.swh_steps[1]));
        self.swh_steps = [h, self.swh_steps[0]];
        flipped.then_some(r)
    }

    /// Reset the decision reference (after the OP).
    pub fn set_bits(&mut self, bits: &[bool]) {
        self.last_bits.copy_from_slice(bits);
    }
}

/// G18 junction link: the BJTs of complementary latch pairs. A pair is an
/// NPN and a PNP whose collector of each is the other's base (`c_npn = b_pnp`, `b_npn = c_pnp`,
/// both non-ground): the thyristor / DIAC structure, a regenerative loop in which a ghost base
/// current can flip the latch. `bjts`: (instance, polarity +1 npn / -1 pnp / 0 unknown,
/// collector node, base node). Returns per instance (`n` entries) whether it is in a pair, and
/// the number of pairs. Not linked (a known limit): a pair coupled through an external
/// element (e.g. a base resistor), since its collector and base nodes differ.
pub(crate) fn bjt_latch_pairs(bjts: &[(usize, i8, u64, u64)], n: usize) -> (Vec<bool>, u64) {
    use std::collections::HashMap;
    let mut npn: HashMap<(u64, u64), Vec<usize>> = HashMap::new();
    for &(i, pol, c, b) in bjts {
        if pol == 1 && c != 0 && b != 0 {
            npn.entry((c, b)).or_default().push(i);
        }
    }
    let mut latch = vec![false; n];
    let mut pairs = 0u64;
    for &(i, pol, c, b) in bjts {
        // the NPN partner of a PNP has collector = the PNP's base, base = the PNP's collector
        if pol != -1 || c == 0 || b == 0 {
            continue;
        }
        if let Some(js) = npn.get(&(b, c)) {
            pairs += js.len() as u64;
            for &j in js.iter().chain(std::iter::once(&i)) {
                if let Some(x) = latch.get_mut(j) {
                    *x = true;
                }
            }
        }
    }
    (latch, pairs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fs_ir::Method;

    fn lte() -> LteStep {
        LteStep::new(Method::Trap, 2, &[1.0; 7], 2.0, 1e-3, 1e-12, 1e-14)
    }

    /// One charge state (q at 0, i at 1) with history q0..q3.
    fn states(q: [f64; 4]) -> [Vec<f64>; 4] {
        [
            vec![q[0], 0.0],
            vec![q[1], 0.0],
            vec![q[2], 0.0],
            vec![q[3], 0.0],
        ]
    }

    fn g3_at(g: &mut Guards, q: [f64; 4], point: u64, gs: &mut GuardStats) -> bool {
        let st = states(q);
        let r = [&st[0][..], &st[1][..], &st[2][..], &st[3][..]];
        g.g3(r, &[(0, 1)], &lte(), point, gs)
    }

    /// Deterministic generator for the equivalence tests.
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            self.0 >> 33
        }
        fn pick(&mut self, v: &[f64]) -> f64 {
            v[self.next() as usize % v.len()]
        }
    }

    const VALS: [f64; 11] = [
        0.0,
        -0.0,
        1.0,
        -1.0,
        0.5,
        2.0,
        1e-300,
        1e3,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ];

    /// `strided_runs` covers the list in order with equally spaced runs; a pair does not take
    /// the first state of a longer run.
    #[test]
    fn strided_runs_cover_the_list() {
        let mut r = Lcg(3);
        for _ in 0..500 {
            let mut lte = Vec::new();
            let (mut q, mut i) = (0u32, 1000u32);
            for _ in 0..(r.next() % 60) {
                let d = [1, 1, 5, 5, 2, 7][(r.next() % 6) as usize];
                q += d;
                i += if r.next() % 9 == 0 { d + 1 } else { d };
                lte.push((q, i));
            }
            let runs = strided_runs(&lte);
            let mut back = Vec::new();
            for (j, &[k0, q0, i0, n, s]) in runs.iter().enumerate() {
                assert!(n >= 1 && s >= 1);
                assert_eq!(
                    k0 as usize,
                    back.len(),
                    "run {j} starts where the last ended"
                );
                for t in 0..n {
                    back.push((q0 + t * s, i0 + t * s));
                }
            }
            assert_eq!(back, lte);
        }
        // 3 | 8 9 10 11: not (3, 8) + (9, 10, 11)
        let lte: Vec<(u32, u32)> = [3u32, 8, 9, 10, 11].iter().map(|&q| (q, q + 1)).collect();
        let runs: Vec<[u32; 2]> = strided_runs(&lte).iter().map(|r| [r[3], r[4]]).collect();
        assert_eq!(runs, vec![[1, 1], [4, 1]]);
    }

    /// `g4_flips` gives the verdicts of the short-circuit scans (masked flips; with the rate
    /// rule, flips not held by it), with flips at any position incl. the vector tail and
    /// inputs longer than the reference.
    #[test]
    fn g4_flips_match_scans() {
        let mut r = Lcg(11);
        for case in 0..3000u64 {
            let n = (r.next() % 300) as usize;
            let mut g = Guards::with_sizes(&[0.0], 0, n);
            let k = (case % 3) as u32;
            g.set_g4_rate(k, false);
            g.g4_points = 100 + r.next() % 200;
            // past flip points (<= the current point) or empty
            let pts = g.g4_points;
            for v in g.g4_rate_ring.iter_mut() {
                *v = if r.next() % 4 == 0 {
                    u64::MAX
                } else {
                    r.next() % (pts + 1)
                };
            }
            for v in g.g4_physical.iter_mut() {
                *v = r.next() % 7 == 0;
            }
            let bits: Vec<bool> = (0..n + (case % 4) as usize)
                .map(|_| r.next() % 2 == 0)
                .collect();
            for (j, &bj) in bits.iter().enumerate().take(n) {
                g.g4_mask[j] = r.next() % 5 != 0;
                // mostly equal to `bits`, a few flips
                g.last_bits[j] = bj ^ (r.next() % 61 == 0);
            }
            let m = |i: usize| g.g4_mask[i] && bits[i] != g.last_bits[i];
            let any = (0..n).any(m);
            let flip = (0..n).any(|i| m(i) && (k == 0 || !g.rate_held(i)));
            assert_eq!(g.g4_flips(&bits), (flip, any), "case {case}");
            assert_eq!(g.g4_flip(&bits), flip, "case {case}");
        }
    }

    /// The chunked G3 equals the rule state by state over all LTE states (verdict, hits in
    /// order, rings, counters), with gaps in the state slots and partial chunks.
    #[test]
    fn g3_chunked_equals_sequential_rule() {
        // 45 LTE states: q slots with gaps (runs of 1..11), i slots after them; 30 strided
        let mut list = Vec::new();
        let mut q = 0u32;
        for k in 0..45u32 {
            q += 1 + (k % 11 == 10) as u32 * 3 + (k % 17 == 0) as u32;
            list.push((q, 200 + k));
        }
        // device charges: q slots of stride 5, flow at q + 1 (strided runs, partial chunks)
        for k in 0..30u32 {
            list.push((260 + 5 * k, 261 + 5 * k));
        }
        let (mut gp, mut gr) = (
            Guards::with_sizes(&[0.0], list.len(), 0),
            Guards::with_sizes(&[0.0], list.len(), 0),
        );
        let (mut sp, mut sr) = (GuardStats::default(), GuardStats::default());
        let mut rng = Lcg(7);
        let mut st = [
            vec![0.0; 420],
            vec![0.0; 420],
            vec![0.0; 420],
            vec![0.0; 420],
        ];
        let mut point = 0u64;
        let mut fired = 0;
        for it in 0..4000 {
            for s in st.iter_mut() {
                for v in s.iter_mut() {
                    *v = 0.0;
                }
            }
            for &(q, i) in &list {
                let (q, i) = (q as usize, i as usize);
                // every other round sparse: often no short-run state open (their skip)
                if rng.next() % if it % 2 == 0 { 4 } else { 64 } == 0 {
                    // an alternating history, sometimes decaying or tiny
                    let a = rng.pick(&VALS);
                    let s = [1.0, 0.85, 1e-9][rng.next() as usize % 3];
                    for (j, v) in st.iter_mut().enumerate() {
                        v[q] = if j % 2 == 0 { a } else { a + s * (j as f64) };
                    }
                } else {
                    for v in st.iter_mut() {
                        v[q] = rng.pick(&VALS);
                    }
                }
                st[0][i] = rng.pick(&VALS);
                st[1][i] = rng.pick(&VALS);
            }
            let r = [&st[0][..], &st[1][..], &st[2][..], &st[3][..]];
            let fp = gp.g3(r, &list, &lte(), point, &mut sp);
            gr.g3_hits.clear();
            for k in 0..list.len() {
                gr.g3_state(k, r, &list, &lte(), point, &mut sr);
            }
            let fr = !gr.g3_hits.is_empty();
            assert_eq!(fp, fr);
            assert_eq!(gp.g3_hits, gr.g3_hits);
            if fp {
                gp.commit_g3(point, &mut sp);
                gr.commit_g3(point, &mut sr);
                fired += 1;
            }
            point += 1 + rng.next() % 3;
        }
        assert!(
            fired > 10 && sr.g3_saturated > 0,
            "{fired} {}",
            sr.g3_saturated
        );
        assert_eq!(
            (sp.g3_fired, sp.g3_saturated),
            (sr.g3_fired, sr.g3_saturated)
        );
        assert_eq!(gp.g3_ring, gr.g3_ring);
    }

    /// The run-wise G2 equals the rule node by node (verdicts, envelopes, firing counts,
    /// counters), with gaps between voltage unknowns, NaN/inf values and retries.
    #[test]
    fn g2_runs_equal_sequential_rule() {
        let n = 40;
        let venv0: Vec<f64> = (0..n)
            .map(|u| {
                if u % 7 == 3 || u == 0 {
                    0.0
                } else {
                    1.0 + u as f64
                }
            })
            .collect();
        let (mut gp, mut gr) = (
            Guards::with_sizes(&venv0, 0, 0),
            Guards::with_sizes(&venv0, 0, 0),
        );
        let (mut sp, mut sr) = (GuardStats::default(), GuardStats::default());
        let mut rng = Lcg(11);
        let vals = [0.0, 1.0, -3.0, 30.0, -80.0, 500.0, f64::NAN, f64::INFINITY];
        let mut fires = 0;
        for _ in 0..3000 {
            let x: Vec<f64> = (0..n).map(|_| rng.pick(&vals)).collect();
            let xl: Vec<f64> = (0..n).map(|_| rng.pick(&vals)).collect();
            let p = gp.g2(&x, &xl, &mut sp);
            let retry = gr.g2_retry;
            gr.g2_retry = false;
            let volt = gr.volt.clone();
            let r = gr.g2_seq(retry, &volt, &x, &xl, &mut sr);
            assert_eq!(p, r);
            fires += p.0 as u32;
            let bits = |v: &[f64]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
            assert_eq!(bits(&gp.venv), bits(&gr.venv));
            assert_eq!(gp.g2_count, gr.g2_count);
            assert_eq!(gp.g2_retry, gr.g2_retry);
        }
        assert!(fires > 10 && sr.g2_saturated > 0 && sr.g2_confirmed > 0);
        assert_eq!(
            (sp.g2_fired, sp.g2_saturated, sp.g2_confirmed),
            (sr.g2_fired, sr.g2_saturated, sr.g2_confirmed)
        );
    }

    #[test]
    fn g3_alternation_decay_and_tolerance() {
        let mut g = Guards::with_sizes(&[0.0], 1, 0);
        let mut gs = GuardStats::default();
        // non-decaying point-to-point alternation, far above tol (1e-3): fires
        assert!(g3_at(&mut g, [1.0, 0.0, 1.0, 0.0], 10, &mut gs));
        // decaying alternation: no
        assert!(!g3_at(&mut g, [0.84, 0.2, 1.0, 0.0], 10, &mut gs));
        // monotone: no
        assert!(!g3_at(&mut g, [3.0, 2.0, 1.0, 0.0], 10, &mut gs));
        // alternation below 10*tol (tol = reltol*|q|/h = 1e-3): no
        assert!(!g3_at(
            &mut g,
            [1.0 + 1e-6, 1.0, 1.0 + 1e-6, 1.0],
            10,
            &mut gs
        ));
        g3_at(&mut g, [1.0, 0.0, 1.0, 0.0], 10, &mut gs);
        g.commit_g3(10, &mut gs);
        assert_eq!(g.force_be, gc::G3_BE_STEPS);
    }

    /// A 1 pF state ringing at +-1 V with h = 1 ns. Its charge step (2 pC) is far below
    /// the ampere tolerance (ctol = reltol*|q|/h = 1 uA), so the legacy rule (`fs_g3units=0`)
    /// never fires; in charge units (the default: 10*tol*h = 10 aC) it does. With h = 1 both
    /// agree.
    #[test]
    fn g3_does_not_hit_under_gear_in_charge_units() {
        // The charge-unit G3 is a trapezoidal-ringing guard; under Gear it never
        // hits (no hits left for commit_g3/veto_g3), the legacy ampere rule is unchanged
        let l = LteStep::new(Method::Trap, 2, &[1e-9; 7], 2.0, 1e-3, 1e-12, 1e-14);
        let ring = states([1.0, 0.0, 1.0, 0.0]);
        let r = [&ring[0][..], &ring[1][..], &ring[2][..], &ring[3][..]];
        let mut gs = GuardStats::default();
        let mut g = Guards::with_sizes(&[0.0], 1, 0);
        assert!(g.g3(r, &[(0, 1)], &l, 10, &mut gs), "trap: hits");
        g.set_g3_gear(true);
        assert!(!g.g3(r, &[(0, 1)], &l, 11, &mut gs), "gear: no hit");
        assert!(g.g3_hits.is_empty());
        // legacy rule (fs_g3units=0): Gear changes nothing. With this h = 1 ns step the
        // ampere threshold exceeds the charge step, so legacy is blind here with or without
        // Gear; with h = 1 (`lte()`) it fires, again with or without Gear
        g.set_g3_units(false);
        let mut plain = Guards::with_sizes(&[0.0], 1, 0);
        plain.set_g3_units(false);
        assert_eq!(
            g.g3(r, &[(0, 1)], &l, 12, &mut gs),
            plain.g3(r, &[(0, 1)], &l, 12, &mut gs),
            "legacy rule under gear: as before (h = 1 ns)"
        );
        assert!(g3_at(&mut g, [1.0, 0.0, 1.0, 0.0], 13, &mut gs));
        assert!(g3_at(&mut plain, [1.0, 0.0, 1.0, 0.0], 13, &mut gs));
    }

    /// The charge-unit G3 hits trapezoidal candidates only; on a backward-Euler
    /// candidate (order 1) the same ring does not hit; the legacy rule ignores the order
    #[test]
    fn g3_charge_units_hit_trapezoidal_candidates_only() {
        let trap = LteStep::new(Method::Trap, 2, &[1e-9; 7], 2.0, 1e-3, 1e-12, 1e-14);
        let be = LteStep::new(Method::Trap, 1, &[1e-9; 7], 2.0, 1e-3, 1e-12, 1e-14);
        let ring = states([1e-12, -1e-12, 1e-12, -1e-12]);
        let r = [&ring[0][..], &ring[1][..], &ring[2][..], &ring[3][..]];
        let mut gs = GuardStats::default();
        let mut g = Guards::with_sizes(&[0.0], 1, 0);
        assert!(!g.g3(r, &[(0, 1)], &be, 10, &mut gs), "order 1: no hit");
        assert!(g.g3_hits.is_empty());
        assert!(g.g3(r, &[(0, 1)], &trap, 11, &mut gs), "order 2: hits");
        let big = states([1.0, 0.0, 1.0, 0.0]);
        let r = [&big[0][..], &big[1][..], &big[2][..], &big[3][..]];
        let one = |ord| LteStep::new(Method::Trap, ord, &[1.0; 7], 2.0, 1e-3, 1e-12, 1e-14);
        let mut legacy = Guards::with_sizes(&[0.0], 1, 0);
        legacy.set_g3_units(false);
        assert!(
            legacy.g3(r, &[(0, 1)], &one(1), 12, &mut gs),
            "legacy: order 1 hits"
        );
        assert!(
            legacy.g3(r, &[(0, 1)], &one(2), 13, &mut gs),
            "legacy: order 2 hits"
        );
    }

    #[test]
    fn g3_units_compares_charge_with_charge() {
        let l = LteStep::new(Method::Trap, 2, &[1e-9; 7], 2.0, 1e-3, 1e-12, 1e-14);
        let ring = states([1e-12, -1e-12, 1e-12, -1e-12]);
        let r = [&ring[0][..], &ring[1][..], &ring[2][..], &ring[3][..]];
        let mut gs = GuardStats::default();
        let mut g = Guards::with_sizes(&[0.0], 1, 0);
        assert!(g.g3(r, &[(0, 1)], &l, 10, &mut gs), "default: charge");
        g.set_g3_units(false);
        assert!(
            !g.g3(r, &[(0, 1)], &l, 10, &mut gs),
            "fs_g3units=0: amperes"
        );
        g.set_g3_units(true);
        // still only non-decaying alternation, and still above the (charge) tolerance
        let dec = states([0.84e-12, 0.2e-12, 1e-12, 0.0]);
        let r = [&dec[0][..], &dec[1][..], &dec[2][..], &dec[3][..]];
        assert!(!g.g3(r, &[(0, 1)], &l, 10, &mut gs));
        let tiny = states([1e-12 + 1e-27, 1e-12, 1e-12 + 1e-27, 1e-12]);
        let r = [&tiny[0][..], &tiny[1][..], &tiny[2][..], &tiny[3][..]];
        assert!(!g.g3(r, &[(0, 1)], &l, 10, &mut gs));
        // h = 1: the variant is the default rule (the cases of g3_alternation_decay_and_tolerance)
        let mut gd = Guards::with_sizes(&[0.0], 1, 0);
        let mut gu = Guards::with_sizes(&[0.0], 1, 0);
        gd.set_g3_units(false);
        for q in [
            [1.0, 0.0, 1.0, 0.0],
            [0.84, 0.2, 1.0, 0.0],
            [1.0 + 1e-6, 1.0, 1.0 + 1e-6, 1.0],
            [1.0 + 1e-2, 1.0, 1.0 + 1e-2, 1.0],
        ] {
            assert_eq!(
                g3_at(&mut gd, q, 10, &mut gs),
                g3_at(&mut gu, q, 10, &mut gs)
            );
        }
    }

    /// The charge-unit rule holds a charge step below `chgtol` (noise, not ringing) and
    /// keeps the legacy threshold on linear-inductor fluxes; both are counted, and the
    /// legacy rule (`fs_g3units=0`) is unchanged.
    #[test]
    fn g3_units_chgtol_floor_and_flux_hold() {
        let l = LteStep::new(Method::Trap, 2, &[1e-9; 7], 2.0, 1e-3, 1e-12, 1e-14);
        let hit = |g: &mut Guards, a: f64, gs: &mut GuardStats| {
            let s = states([a, -a, a, -a]);
            g.g3(
                [&s[0][..], &s[1][..], &s[2][..], &s[3][..]],
                &[(0, 1)],
                &l,
                10,
                gs,
            )
        };
        let mut gs = GuardStats::default();
        let mut g = Guards::with_sizes(&[0.0], 1, 0);
        // |dq| = 2e-12 > 10*chgtol: rings; |dq| = 2e-15: above 10*tol*h = 1e-16 (the pre-
        // charge threshold) but below 10*chgtol = 1e-13: held
        assert!(hit(&mut g, 1e-12, &mut gs));
        assert!(!hit(&mut g, 1e-15, &mut gs));
        assert_eq!((gs.g3_floor_held, gs.g3_flux_held), (1, 0));
        // below the old threshold too: not counted
        assert!(!hit(&mut g, 1e-18, &mut gs));
        assert_eq!(gs.g3_floor_held, 1);
        // a flux state: the legacy threshold 10*tol (tol >= 1e-8 here) holds the 2e-12 step
        let mut f = Guards::with_sizes(&[0.0], 1, 0);
        f.g3_flux = (0, 1);
        assert!(!hit(&mut f, 1e-12, &mut gs));
        assert_eq!((gs.g3_floor_held, gs.g3_flux_held), (1, 1));
        // with h = 1 (`lte()`) the legacy threshold is passed: a flux still rings
        assert!(g3_at(&mut f, [1.0, 0.0, 1.0, 0.0], 11, &mut gs));
        // fs_g3units=0: neither hold applies or counts
        let mut legacy = Guards::with_sizes(&[0.0], 1, 0);
        legacy.set_g3_units(false);
        legacy.g3_flux = (0, 1);
        assert!(!hit(&mut legacy, 1e-15, &mut gs));
        assert_eq!((gs.g3_floor_held, gs.g3_flux_held), (1, 1));
    }

    #[test]
    fn g3_sliding_window_bound() {
        let mut g = Guards::with_sizes(&[0.0], 1, 0);
        let mut gs = GuardStats::default();
        for p in 0..4 {
            assert!(g3_at(&mut g, [1.0, 0.0, 1.0, 0.0], p, &mut gs));
            g.commit_g3(p, &mut gs);
        }
        // a 5th firing within 64 points of the 1st: saturated (log only)
        assert!(!g3_at(&mut g, [1.0, 0.0, 1.0, 0.0], 63, &mut gs));
        assert_eq!(gs.g3_saturated, 1);
        // the oldest firing (point 0) left the window
        assert!(g3_at(&mut g, [1.0, 0.0, 1.0, 0.0], 64, &mut gs));
        assert_eq!(gs.g3_fired, 4);
    }

    /// A band veto is counted and takes a slot of the state's firing window (no forced
    /// order 1), so repeated vetoes at one point saturate the state like firings do.
    #[test]
    fn g3_veto_counted_and_bounded() {
        let mut g = Guards::with_sizes(&[0.0], 1, 0);
        let mut gs = GuardStats::default();
        // no hit: nothing counted
        assert!(!g3_at(&mut g, [3.0, 2.0, 1.0, 0.0], 5, &mut gs));
        g.veto_g3(5, &mut gs);
        assert_eq!(gs.g3_vetoed, 0);
        for n in 1..=gc::G3_MAX_FIRE as u64 {
            assert!(g3_at(&mut g, [1.0, 0.0, 1.0, 0.0], 5, &mut gs));
            g.veto_g3(5, &mut gs);
            assert_eq!(gs.g3_vetoed, n);
        }
        assert_eq!((gs.g3_fired, g.force_be), (0, 0));
        // the window is full: the next candidate at the same point is no hit (cannot veto)
        assert!(!g3_at(&mut g, [1.0, 0.0, 1.0, 0.0], 5, &mut gs));
        assert_eq!(gs.g3_saturated, 1);
        // the vetoes leave the window like firings
        assert!(g3_at(
            &mut g,
            [1.0, 0.0, 1.0, 0.0],
            5 + gc::G3_WINDOW as u64,
            &mut gs
        ));
        g.commit_g3(5 + gc::G3_WINDOW as u64, &mut gs);
        assert_eq!((gs.g3_fired, g.force_be), (1, gc::G3_BE_STEPS));
    }

    /// One charge state (q at 0, flow at 1) with charge 1.0 and flow history `i0..i2`.
    fn g18_at(g: &mut Guards, i: [f64; 3], point: u64, gs: &mut GuardStats) -> bool {
        let st = [
            vec![1.0, i[0]],
            vec![1.0, i[1]],
            vec![1.0, i[2]],
            vec![1.0, 0.0],
        ];
        let r = [&st[0][..], &st[1][..], &st[2][..], &st[3][..]];
        // decision 0 is linked to the state and flips (last accepted: false)
        g.g18(r, &[(0, 1)], &lte(), point, &[true, false], gs)
    }

    /// A guard with one LTE state linked to decision 0 of two.
    fn g18_guard() -> Guards {
        let mut g = Guards::with_sizes(&[0.0], 1, 2);
        g.set_g18_links(vec![0, 1], vec![0]);
        g
    }

    #[test]
    fn g18_fires_only_at_a_linked_knee_crossing() {
        let st = [
            vec![1.0, 1.0],
            vec![1.0, -1.0],
            vec![1.0, 1.0],
            vec![1.0, 0.0],
        ];
        let r = [&st[0][..], &st[1][..], &st[2][..], &st[3][..]];
        let mut gs = GuardStats::default();
        let mut g = g18_guard();
        // a ghost, but no knee crosses / only an unlinked one crosses / bits missing: no
        for bits in [&[false, false][..], &[false, true], &[]] {
            assert!(!g.g18(r, &[(0, 1)], &lte(), 0, bits, &mut gs), "{bits:?}");
        }
        // a linked rectifier that conducts at both points does not cross its knee: no
        g.last_bits[0] = true;
        assert!(!g.g18(r, &[(0, 1)], &lte(), 0, &[true, false], &mut gs));
        // it turns off in this step: fires
        assert!(g.g18(r, &[(0, 1)], &lte(), 0, &[false, false], &mut gs));
        assert_eq!((gs.g18_fired, gs.g18_saturated), (1, 0));
        // no link at all (no rectifier near the state): never
        let mut g = Guards::with_sizes(&[0.0], 1, 2);
        assert!(!g.g18(r, &[(0, 1)], &lte(), 0, &[true, true], &mut gs));
    }

    /// `fs_ghostj`: a self-linked (BJT junction) state fires on its
    /// ghost without a knee crossing, counts as `g18_junction`, keeps the ring bound; without
    /// the link the same ghost never fires; a flow pair with charge behind it never fires.
    /// G18 junction link pair rule: only an NPN and a PNP whose
    /// collector of each is the other's base, both nodes non-ground, are linked.
    #[test]
    fn bjt_latch_pairs_link_only_complementary_cross_coupled_pairs() {
        // (instance, polarity, collector, base)
        let pair = [(0, 1, 5, 6), (1, -1, 6, 5)];
        assert_eq!(bjt_latch_pairs(&pair, 2), (vec![true, true], 1));
        // a lone BJT
        assert_eq!(bjt_latch_pairs(&[(0, 1, 5, 6)], 1), (vec![false], 0));
        // NPN and PNP sharing only one node (NPN collector = PNP base, PNP collector elsewhere)
        let one = [(0, 1, 5, 6), (1, -1, 7, 5)];
        assert_eq!(bjt_latch_pairs(&one, 2), (vec![false, false], 0));
        // a ground-referenced pair (the PNP collector / NPN base is ground)
        let gnd = [(0, 1, 5, 0), (1, -1, 0, 5)];
        assert_eq!(bjt_latch_pairs(&gnd, 2), (vec![false, false], 0));
        // a pair coupled through an external resistor (NPN collector 5 -R- 8 = PNP base): NOT
        // linked, a known limit: the rule matches terminal nodes only
        let res = [(0, 1, 5, 6), (1, -1, 6, 8)];
        assert_eq!(bjt_latch_pairs(&res, 2), (vec![false, false], 0));
        // same polarity cross-coupled (NPN-NPN) and unknown polarity: no complementary pair
        let nn = [(0, 1, 5, 6), (1, 1, 6, 5), (2, 0, 6, 5)];
        assert_eq!(bjt_latch_pairs(&nn, 3), (vec![false; 3], 0));
        // two NPNs on the same nodes against one PNP: two pairs, all three linked
        let two = [(0, 1, 5, 6), (1, -1, 6, 5), (2, 1, 5, 6)];
        assert_eq!(bjt_latch_pairs(&two, 3), (vec![true; 3], 2));
    }

    #[test]
    fn g18_fires_on_a_self_linked_junction_ghost() {
        let st = [
            vec![1.0, 1.0],
            vec![1.0, -1.0],
            vec![1.0, 1.0],
            vec![1.0, 0.0],
        ];
        let r = [&st[0][..], &st[1][..], &st[2][..], &st[3][..]];
        let mut gs = GuardStats::default();
        let mut g = Guards::with_sizes(&[0.0], 1, 2);
        assert!(!g.g18(r, &[(0, 1)], &lte(), 0, &[false, false], &mut gs));
        g.set_g18_self(vec![true]);
        for p in 0..4 {
            assert!(g.g18(r, &[(0, 1)], &lte(), p, &[false, false], &mut gs));
        }
        assert_eq!((gs.g18_fired, gs.g18_junction, gs.g18_sync), (4, 4, 0));
        // a 5th firing within the window: saturated
        assert!(!g.g18(r, &[(0, 1)], &lte(), 10, &[false, false], &mut gs));
        assert_eq!(gs.g18_saturated, 1);
        // a flow pair that does not cancel (charge behind it): no ghost, no firing
        let st2 = [
            vec![1.0, 1.0],
            vec![1.0, -0.2],
            vec![1.0, 1.0],
            vec![1.0, 0.0],
        ];
        let r2 = [&st2[0][..], &st2[1][..], &st2[2][..], &st2[3][..]];
        let mut g = Guards::with_sizes(&[0.0], 1, 2);
        g.set_g18_self(vec![true]);
        assert!(!g.g18(r2, &[(0, 1)], &lte(), 0, &[false, false], &mut gs));
        // G18_SELF_TOL_X: a self-only ghost between G3_TOL_FACTOR and
        // G18_SELF_TOL_X * G3_TOL_FACTOR times tol does not fire; above it, it does. The charge
        // q sets tol (ctol = reltol * |q| / h, linear in q above the flow tolerance).
        let per_q = lte().tol(1e6, 1e6, 0.0, 0.0) / 1e6;
        for (x, fires) in [
            (0.3 * gc::G18_SELF_TOL_X, false),
            (3.0 * gc::G18_SELF_TOL_X, true),
        ] {
            // |i0| = 1 is `x * G3_TOL_FACTOR` times tol
            let q = 1.0 / (x * gc::G3_TOL_FACTOR * per_q);
            let st3 = [vec![q, 1.0], vec![q, -1.0], vec![q, 1.0], vec![q, 0.0]];
            let r3 = [&st3[0][..], &st3[1][..], &st3[2][..], &st3[3][..]];
            let l = lte();
            let tol = l.tol(q, q, 1.0, -1.0);
            assert!(
                1.0 > gc::G3_TOL_FACTOR * tol,
                "above the knee-linked threshold"
            );
            let mut g = Guards::with_sizes(&[0.0], 1, 2);
            g.set_g18_self(vec![true]);
            assert_eq!(
                g.g18(r3, &[(0, 1)], &l, 0, &[false, false], &mut gs),
                fires,
                "x {x}"
            );
        }
    }

    #[test]
    fn g18_skips_a_chattering_knee() {
        let st = [
            vec![1.0, 1.0],
            vec![1.0, -1.0],
            vec![1.0, 1.0],
            vec![1.0, 0.0],
        ];
        let r = [&st[0][..], &st[1][..], &st[2][..], &st[3][..]];
        let mut gs = GuardStats::default();
        let mut g = g18_guard();
        (g.g18_dec, g.g18_flip) = (vec![0], vec![u64::MAX; 2]);
        g.set_g18_quiet(3);
        // the linked knee flips at point 0 (on), then stays on for 2 points
        for bits in [[true, false], [true, false], [true, false]] {
            g.commit_g4_with(&bits, (false, false), &mut gs);
        }
        // it turns off 3 points after its last flip: chatter, no firing
        assert!(!g.g18(r, &[(0, 1)], &lte(), 3, &[false, false], &mut gs));
        // one more quiet point: an isolated crossing, fires
        g.commit_g4_with(&[true, false], (false, false), &mut gs);
        assert!(g.g18(r, &[(0, 1)], &lte(), 4, &[false, false], &mut gs));
        // filter off (fs_ghostq=0): a recent flip still counts
        let mut g = g18_guard();
        (g.g18_dec, g.g18_flip) = (vec![0], vec![u64::MAX; 2]);
        g.set_g18_quiet(0);
        g.commit_g4_with(&[true, false], (false, false), &mut gs);
        assert!(g.g18(r, &[(0, 1)], &lte(), 1, &[false, false], &mut gs));
        // G4 rate rule holds the knee: chatter, no firing
        let mut g = g18_guard();
        (g.g18_dec, g.g18_flip) = (vec![0], vec![u64::MAX; 2]);
        g.set_g18_quiet(3);
        g.set_g4_rate(2, false);
        g.g4_mask.fill(true);
        g.g4_rate_ring[..2].copy_from_slice(&[0, 0]);
        g.g4_points = 20;
        g.last_bits[0] = true;
        assert!(!g.g18(r, &[(0, 1)], &lte(), 20, &[false, false], &mut gs));
        // the same flips outside the G4 window: fires
        g.g4_points = 20 + u64::from(gc::G4_WINDOW);
        assert!(g.g18(r, &[(0, 1)], &lte(), g.g4_points, &[false, false], &mut gs));
    }

    #[test]
    fn g18_links_rectifiers_by_non_ground_nodes() {
        // inst 0 C(1,2), 1 D(2,0), 2 D(0,3), 3 C(3,0), 4 C(4,0), 5 R(4,2) not a rectifier,
        // 6 D(5,6) with its own charge; decisions: D1 -> 0, D2 -> 1 and 2, R5 -> 3, D6 -> 4
        let terms: [&[u32]; 7] = [
            &[1, 2],
            &[2, 0],
            &[0, 3],
            &[3, 0],
            &[4, 0],
            &[4, 2],
            &[5, 6],
        ];
        let rect = [false, true, true, false, false, false, true];
        let (ptr, list) = g18_rect_links(7, &[0, 3, 4, 6, 9], &[1, 2, 2, 5, 6], |i| {
            terms.get(i as usize).map(|t| (rect[i as usize], *t))
        });
        let per: Vec<&[u32]> = (0..5)
            .map(|k| &list[ptr[k] as usize..ptr[k + 1] as usize])
            .collect();
        assert_eq!(per, [&[0][..], &[1, 2], &[], &[4], &[]]);
        // a dense node: at most gc::G18_RECT_MAX links per state
        let t2: [&[u32]; 2] = [&[1, 0], &[1, 0]];
        let (ptr, _) = g18_rect_links(2, &[0], &[1; 40], |i| Some((i == 1, t2[i as usize])));
        assert_eq!(ptr, [0, gc::G18_RECT_MAX as u32]);
    }

    #[test]
    fn g18_sync_links_by_matrix_stamps() {
        // inst 0 C(1,0) (cmp), 1 C(2,0) (nr), 2 B-source into nr sensing cmp (stamp (2,1),
        // decisions 0, 1), 3 B-source into 3 driven by time only (no stamp touching 1/2;
        // decision 2), 4 C(3,0), 5 R(1,2) (stamps, no decision)
        let terms: [&[u32]; 6] = [&[1, 0], &[2, 0], &[0, 2], &[0, 3], &[3, 0], &[1, 2]];
        let stamps = [
            (2, 2, 1),
            (3, 3, 3),
            (5, 1, 1),
            (5, 1, 2),
            (5, 2, 1),
            (5, 2, 2),
        ];
        let (ptr, list) = g18_sync_links(4, 6, &[0, 1, 4], &[2, 2, 3], stamps.into_iter(), |i| {
            terms[i as usize]
        });
        let per: Vec<&[u32]> = (0..3)
            .map(|k| &list[ptr[k] as usize..ptr[k + 1] as usize])
            .collect();
        // cmp's cap: through the B-source's column; nr's cap: its row; node 3's cap: decision 2
        assert_eq!(per, [&[0, 1][..], &[0, 1], &[2]]);
        // a dense node: at most gc::G18_RECT_MAX links per state
        let st: Vec<(u32, u32, u32)> = (1..=40).map(|i| (i, 1, 1)).collect();
        let (ptr, _) = g18_sync_links(
            2,
            41,
            &[0],
            &(1..=40).collect::<Vec<u32>>(),
            st.into_iter(),
            |_| &[1, 0],
        );
        assert_eq!(ptr, [0, gc::G18_RECT_MAX as u32]);
    }

    /// The pre- `g18_sync_links` (linear `contains`, no break at the cap).
    fn g18_sync_links_ref(
        n_unk: usize,
        n_inst: usize,
        lte_inst: &[u32],
        dec_inst: &[u32],
        stamps: &[(u32, u32, u32)],
        terms: &[Vec<u32>],
    ) -> (Vec<u32>, Vec<u32>) {
        let decs_of = |j: usize| -> Vec<u32> {
            (0..dec_inst.len() as u32)
                .filter(|&d| dec_inst[d as usize] as usize == j)
                .collect()
        };
        let mut at_node: Vec<Vec<u32>> = vec![Vec::new(); n_unk];
        for &(i, r, c) in stamps {
            if i as usize >= n_inst || decs_of(i as usize).is_empty() {
                continue;
            }
            for u in [r as usize, c as usize] {
                if u != 0 && u < n_unk && !at_node[u].contains(&i) {
                    at_node[u].push(i);
                }
            }
        }
        let (mut ptr, mut list) = (vec![0u32], Vec::new());
        for &i in lte_inst {
            let start = list.len();
            for &u in &terms[i as usize] {
                for &j in at_node.get(u as usize).map_or(&[][..], |v| &v[..]) {
                    for d in decs_of(j as usize) {
                        if list.len() - start < gc::G18_RECT_MAX && !list[start..].contains(&d) {
                            list.push(d);
                        }
                    }
                }
            }
            ptr.push(list.len() as u32);
        }
        (ptr, list)
    }

    #[test]
    fn g18_sync_links_match_the_reference() {
        // (cost only): set dedup + break at the cap give the same CSR on random nets,
        // dense ones (cap reached) and sparse ones, with interleaved stamps of one instance
        let mut r = Lcg(19);
        for case in 0..300 {
            let n_unk = 2 + (r.next() % 12) as usize;
            let n_inst = 1 + (r.next() % 60) as usize;
            let terms: Vec<Vec<u32>> = (0..n_inst)
                .map(|_| {
                    (0..1 + r.next() % 4)
                        .map(|_| (r.next() % n_unk as u64) as u32)
                        .collect()
                })
                .collect();
            let n_dec = (r.next() % 80) as usize;
            let dec_inst: Vec<u32> = (0..n_dec)
                .map(|_| (r.next() % (n_inst as u64 + 2)) as u32)
                .collect();
            let stamps: Vec<(u32, u32, u32)> = (0..r.next() % 200)
                .map(|_| {
                    (
                        (r.next() % (n_inst as u64 + 1)) as u32,
                        (r.next() % (n_unk as u64 + 1)) as u32,
                        (r.next() % (n_unk as u64 + 1)) as u32,
                    )
                })
                .collect();
            let lte_inst: Vec<u32> = (0..r.next() % 20)
                .map(|_| (r.next() % n_inst as u64) as u32)
                .collect();
            let got = g18_sync_links(
                n_unk,
                n_inst,
                &lte_inst,
                &dec_inst,
                stamps.iter().copied(),
                |i| &terms[i as usize][..],
            );
            let want = g18_sync_links_ref(n_unk, n_inst, &lte_inst, &dec_inst, &stamps, &terms);
            assert_eq!(got, want, "case {case}");
        }
    }

    #[test]
    fn g18_flip_runs_match_the_flip_history() {
        // (cost only): the flip runs (`g18s_last`, `g18s_run`) arm exactly the decisions
        // whose pre- per-point flip history `h` had its last `G18_SYNC` bits set, and
        // `g18s_armed` is their disjunction; quiet commits (no flip) mixed in
        const MASK: u8 = (1u8 << gc::G18_SYNC) - 1;
        // decisions across several compare chunks; the unlinked ones flip too and arm nothing
        let n = 150;
        let linked = [0usize, 2, 3, 5, 63, 64, 127, 149];
        let mut g = Guards::with_sizes(&[0.0], 1, n);
        g.set_g18_sync_links(vec![0, 9], vec![0, 2, 3, 5, 63, 64, 127, 149, 3]);
        let mut gs = GuardStats::default();
        let (mut hist, mut last) = (vec![0u8; n], vec![false; n]);
        let mut r = Lcg(23);
        for i in 0..4000 {
            // dense flips, then sparse ones (most chunks unchanged)
            let p = if i % 400 < 200 { 4 } else { 150 };
            let bits: Vec<bool> = if r.next() % 3 == 0 {
                last.clone()
            } else {
                (0..n)
                    .map(|d| if r.next() % p == 0 { !last[d] } else { last[d] })
                    .collect()
            };
            for d in 0..n {
                hist[d] = (hist[d] << 1) | u8::from(bits[d] != last[d]);
            }
            g.commit_g4_with(&bits, (false, false), &mut gs);
            last = bits;
            let mut any = false;
            for (d, &h) in hist.iter().enumerate() {
                let want = linked.contains(&d) && h & MASK == MASK;
                assert_eq!(g.g18s_armed(d), want);
                any |= want;
            }
            assert_eq!(g.g18s_armed, any);
        }
    }

    #[test]
    fn g18_fires_on_a_lock_step_clamp() {
        let st = [
            vec![1.0, 1.0],
            vec![1.0, -1.0],
            vec![1.0, 1.0],
            vec![1.0, 0.0],
        ];
        let r = [&st[0][..], &st[1][..], &st[2][..], &st[3][..]];
        let mut gs = GuardStats::default();
        // one state, lock-step linked to decision 0 of 2 (no device link)
        let mut g = Guards::with_sizes(&[0.0], 1, 2);
        g.set_g18_sync_links(vec![0, 1], vec![0]);
        // the clamp flips at the candidate after one flipping accepted point: not yet
        g.commit_g4_with(&[true, false], (false, false), &mut gs);
        assert!(!g.g18(r, &[(0, 1)], &lte(), 1, &[false, false], &mut gs));
        // after G18_SYNC flipping accepted points (lock-step chatter): fires
        g.commit_g4_with(&[false, false], (false, false), &mut gs);
        assert!(g.g18(r, &[(0, 1)], &lte(), 2, &[true, false], &mut gs));
        assert_eq!((gs.g18_fired, gs.g18_saturated, gs.g18_sync), (1, 0, 1));
        // a quiet accepted point breaks the lock step
        g.commit_g4_with(&[false, false], (false, false), &mut gs);
        assert!(!g.g18(r, &[(0, 1)], &lte(), 3, &[true, false], &mut gs));
        // an unlinked decision chattering in lock-step: never
        let mut g = Guards::with_sizes(&[0.0], 1, 2);
        g.set_g18_sync_links(vec![0, 1], vec![0]);
        for b in [true, false, true] {
            g.commit_g4_with(&[false, b], (false, false), &mut gs);
        }
        assert!(!g.g18(r, &[(0, 1)], &lte(), 3, &[false, false], &mut gs));
        // fs_ghostb=0: no lock-step link
        let mut g = Guards::with_sizes(&[0.0], 1, 2);
        g.set_g18_sync_links(vec![0, 1], vec![0]);
        g.clear_g18_sync();
        for b in [true, false] {
            g.commit_g4_with(&[b, false], (false, false), &mut gs);
        }
        assert!(!g.g18(r, &[(0, 1)], &lte(), 2, &[true, false], &mut gs));
        assert_eq!(gs.g18_fired, 1);
    }

    #[test]
    fn ghost_open_alternation_and_cancellation() {
        // alternating, newest pair cancels exactly / within G18_NET: open
        assert!(ghost_open(1.0, -1.0, 1.0));
        assert!(ghost_open(-1.0, 1.05, -0.3));
        // |i0 + i1| = 0.2 > 0.1 * 1.8: a real net flow, not a ghost
        assert!(!ghost_open(1.0, -0.8, 1.0));
        // no alternation over three points
        assert!(!ghost_open(1.0, -1.0, -1.0));
        assert!(!ghost_open(1.0, 1.0, 1.0));
        // zeros, NaN and infinities never open (the signs are strict)
        assert!(!ghost_open(0.0, -0.0, 0.0));
        assert!(!ghost_open(f64::NAN, -1.0, 1.0));
        assert!(!ghost_open(1.0, f64::NAN, 1.0));
        assert!(!ghost_open(f64::INFINITY, f64::NEG_INFINITY, 1.0));
        let mut r = Lcg(7);
        for _ in 0..5000 {
            let (a, b, c) = (r.pick(&VALS), r.pick(&VALS), r.pick(&VALS));
            let want = ((a > 0.0 && b < 0.0 && c > 0.0) || (a < 0.0 && b > 0.0 && c < 0.0))
                && (a + b).abs() <= gc::G18_NET * (a.abs() + b.abs());
            assert_eq!(ghost_open(a, b, c), want, "{a} {b} {c}");
        }
    }

    #[test]
    fn g18_tolerance_and_window_bound() {
        let mut g = g18_guard();
        let mut gs = GuardStats::default();
        // below 10*tol (tol >= reltol*|q|/h = 1e-3): no
        assert!(!g18_at(&mut g, [5e-3, -5e-3, 5e-3], 0, &mut gs));
        // a decaying net flow: no
        assert!(!g18_at(&mut g, [1.0, -0.5, 0.25], 0, &mut gs));
        assert_eq!((gs.g18_fired, gs.g18_saturated), (0, 0));
        for p in 0..4 {
            assert!(g18_at(&mut g, [1.0, -1.0, 1.0], p, &mut gs));
        }
        // a 5th firing within 64 points of the 1st: saturated (no reject)
        assert!(!g18_at(&mut g, [1.0, -1.0, 1.0], 63, &mut gs));
        assert_eq!((gs.g18_fired, gs.g18_saturated), (4, 1));
        // the oldest firing (point 0) left the window
        assert!(g18_at(&mut g, [1.0, -1.0, 1.0], 64, &mut gs));
        assert_eq!(gs.g18_fired, 5);
    }

    /// A decision the rate rule holds flips on every point
    /// but never suspends G4, so an isolated flip of another decision still restarts at
    /// order 1 (the held chatter used to fill the suspension window and the comparator switch
    /// of tests/decks/core/ldo_fc_ring.net was stepped across at order 2).
    #[test]
    fn g4_held_chatter_does_not_suspend() {
        let mut g = Guards::with_sizes(&[0.0], 0, 2);
        g.set_g4_rate(gc::G4_RATE_K, true);
        // decision 0 chatters (behavioral: exempt from probation), decision 1 is quiet
        g.set_g4_noprobe(&[true, false]);
        let mut gs = GuardStats::default();
        let mut bits = [false, false];
        for _ in 0..200 {
            bits[0] = !bits[0];
            let (f, any) = g.g4_flips(&bits);
            g.commit_g4_with(&bits, (f, any), &mut gs);
        }
        assert_eq!(gs.g4_rate_held, 200 - gc::G4_RATE_K as u64);
        assert!(!g.g4_suspended);
        assert_eq!(gs.g4_suspensions, 0);
        // the isolated flip of decision 1 restarts (force_be) although 0 keeps chattering
        bits[0] = !bits[0];
        bits[1] = true;
        let (f, any) = g.g4_flips(&bits);
        assert!(f && any);
        let r0 = gs.g4_restarts;
        g.commit_g4_with(&bits, (f, any), &mut gs);
        assert_eq!(gs.g4_restarts, r0 + 1);
    }

    #[test]
    fn g4_restart_and_suspension_hysteresis() {
        let mut g = Guards::with_sizes(&[0.0], 0, 1);
        let mut gs = GuardStats::default();
        let mut bit = false;
        // flip on every point: suspended once more than half of the last 64 flipped
        for _ in 0..33 {
            bit = !bit;
            let f = g.g4_flip(&[bit]);
            assert!(f);
            g.commit_g4(&[bit], f, &mut gs);
        }
        assert!(g.g4_suspended);
        assert_eq!(gs.g4_suspensions, 1);
        assert_eq!(gs.g4_restarts, 32);
        // quiet points: resumed once fewer than a quarter remain in the window
        let mut n = 0;
        while g.g4_suspended {
            let f = g.g4_flip(&[bit]);
            assert!(!f);
            g.commit_g4(&[bit], f, &mut gs);
            n += 1;
        }
        assert_eq!(n, 64 - 15, "resumes when 15 flips remain in the window");
    }

    /// G4 rate rule: a decision whose previous K flips lie within the last 63
    /// points is held (no restart, no event); the other decision keeps G4; holds end once its
    /// flips thin out.
    #[test]
    fn g4_noprobe_keeps_holding() {
        // K = 2 with probation: decision 0 (probation) leaves the rule after 2 held flips in a
        // row; decision 1 (exempt) stays held while it flips every 10th point
        let mut g = Guards::with_sizes(&[0.0], 0, 2);
        g.set_g4_rate(2, true);
        g.set_g4_noprobe(&[false, true]);
        let mut gs = GuardStats::default();
        let mut bits = [false, false];
        let (mut e0, mut e1) = (Vec::new(), Vec::new());
        for p in 0..80 {
            let d = match p % 10 {
                4 => 0,
                9 => 1,
                _ => {
                    g.commit_g4(&bits, false, &mut gs);
                    continue;
                }
            };
            bits[d] = !bits[d];
            let f = g.g4_flip(&bits);
            g.commit_g4(&bits, f, &mut gs);
            if d == 0 { e0.push(f) } else { e1.push(f) }
        }
        assert_eq!(e0, [true, true, false, false, true, true, true, true]);
        assert_eq!(e1, [true, true, false, false, false, false, false, false]);
    }

    /// An ideal-diode sharp knee is held without probation at
    /// the default `K` (counted in `g4_knee_held`), while an ordinary decision chattering at
    /// the same rate leaves the rule after `K` held flips in a row (probation).
    #[test]
    fn g4_knee_chatter_held_without_probation() {
        let k = gc::G4_RATE_K;
        let mut g = Guards::with_sizes(&[0.0], 0, 2);
        g.set_g4_rate(k, true);
        g.set_g4_knee(&[false, true], true);
        let mut gs = GuardStats::default();
        let mut bits = [false, false];
        let (mut e0, mut e1) = (Vec::new(), Vec::new());
        // both flip every 6th point (> K per 64 points), decision 0 at p%6 == 2, the knee at 5
        for p in 0..600 {
            let d = match p % 6 {
                2 => 0,
                5 => 1,
                _ => {
                    g.commit_g4(&bits, false, &mut gs);
                    continue;
                }
            };
            bits[d] = !bits[d];
            let f = g.g4_flip(&bits);
            g.commit_g4(&bits, f, &mut gs);
            if d == 0 { e0.push(f) } else { e1.push(f) }
        }
        let k = k as usize;
        // the first K flips of each restart; then the ordinary decision is held K times in a
        // row and becomes physical (restarts from then on), the knee stays held
        assert!(e0[..k].iter().chain(&e1[..k]).all(|&f| f));
        assert!(e0[k..2 * k].iter().all(|&f| !f));
        assert!(e0[2 * k..].iter().all(|&f| f));
        assert!(e1[k..].iter().all(|&f| !f));
        assert_eq!(gs.g4_knee_held, (e1.len() - k) as u64);
        assert_eq!(gs.g4_rate_physical, 1);
        // fs_g4probek=1: the knee is counted but keeps probation
        let mut g = Guards::with_sizes(&[0.0], 0, 1);
        g.set_g4_rate(k as u32, true);
        g.set_g4_knee(&[true], false);
        let mut gs = GuardStats::default();
        let mut bit = [false];
        let mut e = Vec::new();
        for p in 0..300 {
            if p % 6 == 5 {
                bit[0] = !bit[0];
                let f = g.g4_flip(&bit);
                g.commit_g4(&bit, f, &mut gs);
                e.push(f);
            } else {
                g.commit_g4(&bit, false, &mut gs);
            }
        }
        assert!(e[2 * k..].iter().all(|&f| f), "probation releases the knee");
        assert_eq!(gs.g4_knee_held, k as u64);
    }

    /// `loc_cross` (`fs_bloc`): the earliest crossing of the flipped located decisions; a
    /// condition-only one counts only with a changed branch of the same source; values without a
    /// crossing (one side, NaN) locate nothing.
    #[test]
    fn loc_cross_takes_the_earliest_jump() {
        // source 7: comparison 0 (condition only) under `if` 1; source 9: comparison 2
        let mut g = Guards::with_sizes(&[0.0], 0, 3);
        g.g4_mask = vec![false, true, true];
        g.last_bits = vec![false; 3];
        let (loc, inst) = ([0u32, 2], [7u32, 7, 9]);
        let c0 = [-1.0, -0.5, -3.0];
        let f =
            |bits: [bool; 3], c1: [f64; 3]| g.loc_cross(&g.last_bits, &bits, &loc, &inst, &c0, &c1);
        assert_eq!(f([false; 3], [1.0, 0.5, 1.0]), None);
        assert_eq!(f([true, true, false], [3.0, 0.5, -1.0]), Some(0.25));
        // the branch did not change: the source did not jump
        assert_eq!(f([true, false, false], [3.0, -0.5, -1.0]), None);
        // another source's `if` does not stand for it
        assert_eq!(f([true, false, true], [3.0, -0.5, 1.0]), Some(0.75));
        assert_eq!(f([true, true, true], [3.0, 0.5, 1.0]), Some(0.25));
        assert_eq!(f([false, false, true], [0.0, 0.0, -1.0]), None);
        assert_eq!(f([false, false, true], [0.0, 0.0, f64::NAN]), None);
    }

    /// firing bound: an isolated sharp-knee crossing (a turn-on
    /// with a few ringing re-crossings, at most `K` flips per 64 points: the knee case)
    /// restarts at order 1 on every flip and is never held.
    #[test]
    fn g4_knee_isolated_crossing_restarts_order1() {
        let k = gc::G4_RATE_K as usize;
        let mut g = Guards::with_sizes(&[0.0], 0, 1);
        g.set_g4_rate(k as u32, true);
        g.set_g4_knee(&[true], true);
        let mut gs = GuardStats::default();
        let mut bit = [false];
        // bursts of K flips 3 points apart (ringing), one burst per 70 points
        for p in 0..700usize {
            let q = p % 70;
            if q >= 10 && q < 10 + 3 * k && (q - 10) % 3 == 0 {
                bit[0] = !bit[0];
                let f = g.g4_flip(&bit);
                assert!(f, "point {p}: an isolated knee flip must restart");
                g.force_be = 0;
                g.commit_g4(&bit, f, &mut gs);
                assert_eq!(g.force_be, 1, "point {p}: order-1 restart");
                g.force_be = 0;
            } else {
                g.commit_g4(&bit, false, &mut gs);
            }
        }
        assert_eq!(gs.g4_knee_held, 0);
        assert_eq!(gs.g4_rate_held, 0);
        assert_eq!(gs.g4_restarts, (10 * k) as u64);
    }

    #[test]
    fn g4_rate_rule_holds_fast_decision_only() {
        let mut g = Guards::with_sizes(&[0.0], 0, 2);
        g.set_g4_rate(2, false);
        let mut gs = GuardStats::default();
        let mut bits = [false, false];
        // decision 0 flips every 10th point: flips 1 and 2 restart, from the 3rd on it is held
        let mut ev = Vec::new();
        for p in 0..60 {
            if p % 10 == 9 {
                bits[0] = !bits[0];
            }
            let f = g.g4_flip(&bits);
            g.commit_g4(&bits, f, &mut gs);
            if p % 10 == 9 {
                ev.push(f);
            }
        }
        assert_eq!(ev, [true, true, false, false, false, false]);
        assert_eq!((gs.g4_flips, gs.g4_restarts, gs.g4_rate_held), (6, 2, 4));
        // decision 1 flips once: G4 as usual
        bits[1] = true;
        assert!(g.g4_flip(&bits));
        g.commit_g4(&bits, true, &mut gs);
        // decision 0 after 70 quiet points: restarts again
        for _ in 0..70 {
            g.commit_g4(&bits, false, &mut gs);
        }
        bits[0] = !bits[0];
        assert!(g.g4_flip(&bits));
        // probation: decision 0 flips every 10th point for good; after K=2 held flips in a row
        // it leaves the rule (restarts again)
        let mut g = Guards::with_sizes(&[0.0], 0, 1);
        g.set_g4_rate(2, true);
        let mut gs = GuardStats::default();
        let mut bits = [false];
        let mut ev = Vec::new();
        for p in 0..80 {
            if p % 10 == 9 {
                bits[0] = !bits[0];
            }
            let f = g.g4_flip(&bits);
            g.commit_g4(&bits, f, &mut gs);
            if p % 10 == 9 {
                ev.push(f);
            }
        }
        assert_eq!(ev, [true, true, false, false, true, true, true, true]);
        assert_eq!(gs.g4_rate_physical, 1);
        // off: identical to the plain rule
        let mut h = Guards::with_sizes(&[0.0], 0, 1);
        h.set_g4_rate(0, false);
        for p in 0..30 {
            let b = [p % 2 == 1];
            assert_eq!(h.g4_flip(&b), p > 0);
            let f = h.g4_flip(&b);
            h.commit_g4(&b, f, &mut gs);
        }
    }

    #[test]
    fn g2_envelope_tracks_history() {
        // node 1: initial envelope 10 V
        let mut g = Guards::with_sizes(&[0.0, 10.0], 0, 0);
        let mut gs = GuardStats::default();
        // slow growth to 40 V: commit each accepted point, never fires
        let mut last = vec![0.0, 0.0];
        for k in 1..=40 {
            let x = vec![0.0, k as f64];
            assert_eq!(g.g2(&x, &last, &mut gs), (false, false));
            g.commit_g2(&x);
            last = x;
        }
        // a jump beyond twice the history fires; the retry inside the envelope passes
        let x = vec![0.0, -259.0];
        assert_eq!(g.g2(&x, &last, &mut gs), (true, false));
        assert!(g.g2_retry);
        assert_eq!(g.g2(&[0.0, 41.0], &last, &mut gs), (false, false));
        // a confirmed retry raises the envelope
        assert_eq!(g.g2(&x, &last, &mut gs), (true, false));
        assert_eq!(g.g2(&x, &last, &mut gs), (false, true));
        assert_eq!(g.venv[1], 518.0);
    }

    #[test]
    fn valt_counts_sustained_alternation_only() {
        // around 1 V twice the tolerance is ~2 mV: unknown 1 alternates by 20 uV (below),
        // unknown 2 by 10 mV (above, sustained), unknown 3 by 0.2 V decaying 3 % per point
        // (below the tolerance after ~150 points: not sustained)
        let mut g = Guards::with_sizes(&[0.0, 10.0, 10.0, 10.0], 0, 0);
        g.set_valt_tol(1e-3, 1e-6);
        let mut gs = GuardStats::default();
        let mut last = vec![0.0, 1.0, 1.0, 1.0];
        let n = gc::VALT_RUN as usize + 50;
        let mut a3 = 0.1;
        for k in 0..n {
            let s = if k % 2 == 0 { 1.0 } else { -1.0 };
            let x = vec![0.0, 1.0 + s * 1e-5, 1.0 + s * 5e-3, 1.0 + s * a3];
            g.commit_valt(&x, &last, &mut gs);
            last = x;
            a3 *= 0.97;
        }
        // unknown 2's first increment is significant but has no predecessor: run starts at k=1
        assert_eq!(gs.valt_sustained, 1);
        assert_eq!(gs.valt_run_max, (n - 1) as u64);
        assert_eq!(gs.valt_points, (n - gc::VALT_RUN as usize) as u64);
        assert_eq!(g.valt_run[2], (n - 1) as u32);
        // a step that does not alternate ends the run
        let x = last.clone();
        g.commit_valt(&x, &last, &mut gs);
        assert_eq!(g.valt_run[2], 0);
    }

    #[test]
    fn valt_fused_pass_matches_the_separate_passes() {
        // (cost only): `commit_g2_g12_valt` gives the counters, runs, increments and G2/G12
        // state of `commit_g2_g12` then `commit_valt`, over several voltage runs (a current
        // unknown in between), random alternations, NaN and infinite values
        let venv = [10.0, 10.0, 10.0, 0.0, 10.0, 10.0];
        let (mut a, mut b) = (
            Guards::with_sizes(&venv, 0, 0),
            Guards::with_sizes(&venv, 0, 0),
        );
        let (mut ga, mut gb) = (GuardStats::default(), GuardStats::default());
        let mut r = Lcg(29);
        let mut last = vec![0.0; venv.len()];
        for k in 0..3000 {
            let x: Vec<f64> = (0..venv.len())
                .map(|j| match r.next() % 50 {
                    0 if k > 2000 => f64::NAN,
                    1 if k > 2500 => f64::INFINITY,
                    v => {
                        let s = if (k + j) % 2 == 0 { 1.0 } else { -1.0 };
                        1.0 + s * (v as f64) * 1e-4
                    }
                })
                .collect();
            let t = k as f64 * 1e-9;
            let va = a.commit_g2_g12(&x, t, 1e-9, &mut ga);
            a.commit_valt(&x, &last, &mut ga);
            let vb = b.commit_g2_g12_valt(&x, Some(&last), t, 1e-9, &mut gb);
            assert_eq!(va.to_bits(), vb.to_bits());
            last = x;
        }
        assert_eq!(format!("{ga:?}"), format!("{gb:?}"));
        assert_eq!(a.valt_run, b.valt_run);
        let bits = |v: &[f64]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
        assert_eq!(bits(&a.valt_d), bits(&b.valt_d));
        assert_eq!(bits(&a.venv), bits(&b.venv));
        assert!(ga.valt_run_max > 0);
    }

    /// notice: once a node's `G2_MAX_FIRE` firings are spent, an accepted point that
    /// carries a jump G2 would reject is counted (with the first one); a rejected candidate
    /// with such a jump, or an accepted point without one, is not.
    #[test]
    fn g2_unguarded_jump_is_counted_after_the_bound() {
        let mut g = Guards::with_sizes(&[0.0, 10.0], 0, 0);
        let mut gs = GuardStats::default();
        let mut last = vec![0.0, 0.0];
        let mut v = 10.0;
        for k in 0..gc::G2_MAX_FIRE {
            v *= 4.0;
            let x = vec![0.0, v];
            assert_eq!(g.g2(&x, &last, &mut gs), (true, false), "firing {k}");
            assert_eq!(g.g2(&x, &last, &mut gs), (false, true), "confirmed {k}");
            g.commit_g2_g12(&x, k as f64, 1e-9, &mut gs);
            last = x;
        }
        assert_eq!((gs.g2_unguarded, gs.g2_saturated), (0, 0));
        // the bound is spent: the next jump only counts as saturated ...
        let x = vec![0.0, -3.0 * v];
        assert_eq!(g.g2(&x, &last, &mut gs), (false, false));
        assert_eq!((gs.g2_saturated, gs.g2_unguarded), (1, 0));
        // ... a rejected candidate (another candidate follows) is not counted ...
        let y = vec![0.0, 2.0 * v];
        assert_eq!(g.g2(&y, &last, &mut gs), (false, false));
        g.commit_g2_g12(&y, 10.0, 1e-9, &mut gs);
        assert_eq!(gs.g2_unguarded, 0);
        // ... an accepted one is, with its time, step, value and the envelope it passed
        let z = vec![0.0, -9.0 * v];
        assert_eq!(g.g2(&z, &y, &mut gs), (false, false));
        g.commit_g2_g12(&z, 11.0, 5e-15, &mut gs);
        assert_eq!(gs.g2_unguarded, 1);
        let h = gs.g2_unguarded_first.unwrap();
        assert_eq!((h.t, h.h, h.unknown, h.value), (11.0, 5e-15, 1, -9.0 * v));
        assert_eq!(h.limit, 4.0 * v);
        // a later accepted point without a trigger adds nothing
        g.commit_g2_g12(&z, 12.0, 1e-9, &mut gs);
        assert_eq!(gs.g2_unguarded, 1);
    }

    /// G2 floor rule: a firing handled as a Newton failure (`g2_cancel_retry`) runs no
    /// retry and gives its firing back to the node's bound, so any number of them leaves the
    /// bound for later jumps (no unguarded jump after repeated floor firings); a firing that is
    /// retried still spends it.
    #[test]
    fn g2_cancelled_firings_do_not_spend_the_bound() {
        let mut g = Guards::with_sizes(&[0.0, 10.0], 0, 0);
        let mut gs = GuardStats::default();
        let last = vec![0.0, 0.0];
        let x = vec![0.0, 40.0];
        for _ in 0..3 * gc::G2_MAX_FIRE {
            assert_eq!(g.g2(&x, &last, &mut gs), (true, false));
            g.g2_cancel_retry();
        }
        assert_eq!(g.g2_count[1], 0);
        for k in 0..gc::G2_MAX_FIRE {
            assert_eq!(g.g2(&x, &last, &mut gs), (true, false), "firing {k}");
            assert_eq!(g.g2(&x, &last, &mut gs), (false, true), "confirmed {k}");
            g.venv[1] = 10.0;
        }
        assert_eq!(g.g2_count[1] as u32, gc::G2_MAX_FIRE);
        assert_eq!(g.g2(&x, &last, &mut gs), (false, false));
        assert_eq!(gs.g2_saturated, 1);
    }

    /// round-off jump notice: a jump beyond the node's initial G2 envelope (behavioural
    /// nodes: their larger one) counts only when the node returns within the limit of its value
    /// before the jump within `G12_JUMP_RETURN` accepted points (a spike); a lasting step is
    /// dropped. Keeps the first spike's largest hit and changes no envelope or other state.
    #[test]
    fn roundoff_jump_counts_spikes_that_return() {
        // node 1 envelope 240 V, node 2 behavioural 2.4e5 V, unknown 3 a branch current
        let mut g = Guards::with_sizes(&[0.0, 240.0, 2.4e5, 0.0], 0, 0);
        let venv = g.venv.clone();
        let mut gs = GuardStats::default();
        let last = [0.0, 5.0, 10.0, 0.0];
        // within the limits (and a huge current) -> nothing pending
        g.commit_roundoff_jump(&[0.0, 200.0, 2e5, 1e9], &last, 1e-5, 1e-18);
        assert!(!g.jump_pending());
        // node 1 jumps 1.2x its limit, node 2 1.04x: node 1 is the pending hit ...
        g.commit_roundoff_jump(&[0.0, -283.0, 2.5e5, 0.0], &last, 2e-5, 2e-18);
        assert!(g.jump_pending());
        // ... a second jump while pending is ignored, a point still away spends one point ...
        g.commit_roundoff_jump(&[0.0, 5.0, 9e5, 0.0], &last, 2e-5, 2e-18);
        g.commit_jump_return(&[0.0, -250.0, 10.0, 0.0], &mut gs);
        assert_eq!((gs.g12_jump, g.jump_pending()), (0, true));
        // ... and the return within 240 V of 5 V counts the spike
        g.commit_jump_return(&[0.0, 6.0, 10.0, 0.0], &mut gs);
        assert_eq!((gs.g12_jump, g.jump_pending()), (1, false));
        let h = gs.g12_jump_first.unwrap();
        assert_eq!(
            (h.t, h.h, h.unknown, h.value, h.limit),
            (2e-5, 2e-18, 1, -283.0, 240.0)
        );
        // a lasting step never returns: dropped after G12_JUMP_RETURN points, not counted
        g.commit_roundoff_jump(&[0.0, 1e3, 10.0, 0.0], &last, 3e-5, 1e-18);
        for _ in 0..gc::G12_JUMP_RETURN {
            assert!(g.jump_pending());
            g.commit_jump_return(&[0.0, 990.0, 10.0, 0.0], &mut gs);
        }
        assert_eq!((gs.g12_jump, g.jump_pending()), (1, false));
        assert_eq!(gs.g12_jump_first.unwrap().t, 2e-5);
        assert_eq!(g.venv, venv);
        assert_eq!((gs.g2_fired, gs.g12_points), (0, 0));
    }

    /// A point counts when a MOSFET decision differs from the previous accepted one;
    /// LTE-blind only when the LTE-tested estimate was at least 2 h; the ratio is consumed.
    #[test]
    fn mos_region_counts_changes_and_lte_blind_accepts() {
        let mut g = Guards::with_sizes(&[0.0], 0, 3);
        // decision 1 is a MOSFET's, 0 and 2 are other devices'
        g.mos_dec = vec![1];
        let mut gs = GuardStats::default();
        g.cand_lte = 20.0;
        g.mos_region(&[true, false, true], &mut gs);
        assert_eq!(
            gs.mos_region_points, 0,
            "a non-MOSFET decision does not count"
        );
        assert!(g.cand_lte.is_nan(), "the ratio is consumed");
        g.cand_lte = 20.0;
        g.mos_region(&[false, true, false], &mut gs);
        assert_eq!((gs.mos_region_points, gs.mos_region_lte_blind), (1, 1));
        g.cand_lte = 1.5;
        g.mos_region(&[false, true, false], &mut gs);
        assert_eq!(
            (gs.mos_region_points, gs.mos_region_lte_blind),
            (2, 1),
            "LTE-bound step"
        );
        // no LTE test (NaN): counted, never LTE-blind
        g.mos_region(&[false, true, false], &mut gs);
        assert_eq!((gs.mos_region_points, gs.mos_region_lte_blind), (3, 1));
        g.last_bits = vec![false, true, false];
        g.cand_lte = 20.0;
        g.mos_region(&[false, true, false], &mut gs);
        assert_eq!(gs.mos_region_points, 3, "no change, no count");
    }

    /// G16 counts only long Newton paths (>= G16_MIN_LOADS) across a change of a
    /// discrete-state decision, keeps the first G16_NOTICE_MAX hits and changes no state.
    #[test]
    fn g16_long_newton_path_across_a_discrete_change() {
        let mut g = Guards::with_sizes(&[0.0, 1.0], 0, 3);
        // decisions 0 and 2 are discrete (instances 7 and 9); decision 1 is a diode region
        g.g16_dec = vec![(0, 7), (2, 9)];
        let mut gs = GuardStats::default();
        let n = gc::G16_MIN_LOADS;
        g.g16(&[false, true, false], 1e-6, 1e-9, n + 10, &mut gs);
        assert_eq!(gs.g16_points, 0, "a non-discrete decision does not count");
        g.g16(&[false, false, true], 1e-6, 1e-9, n - 1, &mut gs);
        assert_eq!(gs.g16_points, 0, "a short Newton path does not count");
        g.g16(&[false, false, false], 1e-6, 1e-9, n + 10, &mut gs);
        assert_eq!(gs.g16_points, 0, "no change, no count");
        g.g16(&[true, false, true], 2e-6, 3e-9, n, &mut gs);
        assert_eq!(gs.g16_points, 1);
        let h = gs.g16_hits[0];
        assert_eq!(
            (h.t, h.h, h.loads, h.inst, h.changed),
            (2e-6, 3e-9, n, 7, 2)
        );
        for _ in 0..2 * gc::G16_NOTICE_MAX {
            g.g16(&[false, false, true], 3e-6, 1e-9, n, &mut gs);
        }
        assert_eq!(gs.g16_points, 1 + 2 * gc::G16_NOTICE_MAX as u64);
        assert_eq!(gs.g16_hits.len(), gc::G16_NOTICE_MAX);
        assert_eq!(
            g.last_bits,
            vec![false; 3],
            "the reference is G4's commit, untouched"
        );
    }

    #[test]
    fn g12_flags_implausible_values_against_the_initial_envelope() {
        // node 1 (envelope 50 V), node 2 behavioral (5e4 V), unknown 3 a branch current
        let mut g = Guards::with_sizes(&[0.0, 50.0, 5e4, 0.0], 0, 0);
        let mut gs = GuardStats::default();
        // the adaptive G2 envelope follows a runaway; G12 keeps the initial one
        for v in [1e3, 1e5, 1e7] {
            g.commit_g2(&[0.0, v, 0.0, 0.0]);
        }
        g.commit_g12(&[0.0, 5e7, 4e10, 1e20], 1e-6, 1e-12, &mut gs);
        assert_eq!(gs.g12_points, 0); // at the limits (5e7, 5e10) and currents never fire
        g.commit_g12(&[0.0, 6e7, 1e12, 0.0], 2e-6, 1e-16, &mut gs);
        g.commit_g12(&[0.0, 1e9, 0.0, 0.0], 3e-6, 1e-15, &mut gs);
        assert_eq!(gs.g12_points, 2);
        // the first hit, at its largest ratio (node 2: 20 vs node 1: 1.2)
        let h = gs.g12_first.unwrap();
        assert_eq!(
            (h.t, h.h, h.unknown, h.value, h.limit),
            (2e-6, 1e-16, 2, 1e12, 5e10)
        );
    }

    /// G12 stop: only a node beyond its limit that also jumped by more than
    /// the limit within the step; the largest ratio wins; currents never count.
    #[test]
    fn g12_stop_needs_a_jump_beyond_the_limit_within_the_step() {
        // limits: node 1 5e7, node 2 (behavioral) 5e10, unknown 3 a branch current
        let g = Guards::with_sizes(&[0.0, 50.0, 5e4, 0.0], 0, 0);
        // already that large before the step (OP / expression decks): no stop
        assert_eq!(
            g.g12_stop(&[0.0, 9e7, 0.0, 0.0], &[0.0, 8e7, 0.0, 0.0], 1e-6, 1e-18),
            None
        );
        // a jump beyond the limit but ending inside it, and a current: no stop
        assert_eq!(
            g.g12_stop(&[0.0, -4e7, 0.0, 1e30], &[0.0, 4e7, 0.0, 0.0], 1e-6, 1e-18),
            None
        );
        // observed shape: 9.5e5 V -> 5e8 V within one step
        let h = g
            .g12_stop(
                &[0.0, 5e8, 6e11, 0.0],
                &[0.0, 9.5e5, 0.0, 0.0],
                2.6e-4,
                1e-18,
            )
            .unwrap();
        // node 2: 12 x its limit beats node 1: 10 x
        assert_eq!(
            (h.t, h.h, h.unknown, h.value, h.limit),
            (2.6e-4, 1e-18, 2, 6e11, 5e10)
        );
        // NaN never stops (G1 owns it)
        assert_eq!(
            g.g12_stop(
                &[0.0, f64::NAN, 0.0, 0.0],
                &[0.0, 0.0, 0.0, 0.0],
                1e-6,
                1e-18
            ),
            None
        );
    }
    /// The fused accept-time commit equals `commit_g2` then `commit_g12` (envelopes, return
    /// value, G12 counters and first hit), including NaN and infinite values.
    #[test]
    fn commit_g2_g12_equals_sequential() {
        let venv0 = [0.0, 50.0, 5e4, 0.0, 1.0];
        let (mut a, mut b) = (
            Guards::with_sizes(&venv0, 0, 0),
            Guards::with_sizes(&venv0, 0, 0),
        );
        let (mut sa, mut sb) = (GuardStats::default(), GuardStats::default());
        let xs = [
            [0.0, 1.0, -2.0, 1e30, 0.5],
            [0.0, 6e7, 1e12, 0.0, -0.0],
            [0.0, 1e9, -1e12, 0.0, 30.0],
            [0.0, f64::NAN, 3.0, 0.0, f64::INFINITY],
            [0.0, -7e8, 2e11, 1.0, 11.0],
        ];
        for (k, x) in xs.iter().enumerate() {
            let t = k as f64;
            let ma = a.commit_g2(x);
            a.commit_g12(x, t, 1e-9, &mut sa);
            let mb = b.commit_g2_g12(x, t, 1e-9, &mut sb);
            assert_eq!(ma.to_bits(), mb.to_bits());
            let bits = |v: &[f64]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
            assert_eq!(bits(&a.venv), bits(&b.venv));
            // vmax: the sequential fmax chain of |v| per voltage unknown (NaN included)
            for (u, &e) in venv0.iter().enumerate() {
                let want = if e > 0.0 {
                    xs[..=k].iter().fold(0.0, |m, x| fmax(m, x[u].abs()))
                } else {
                    0.0
                };
                assert_eq!(b.vmax[u].to_bits(), want.to_bits(), "unknown {u} point {k}");
            }
            assert_eq!(sa.g12_points, sb.g12_points);
            let key = |h: Option<G12Hit>| h.map(|h| (h.t, h.h, h.unknown, h.value, h.limit));
            assert_eq!(
                format!("{:?}", key(sa.g12_first)),
                format!("{:?}", key(sb.g12_first))
            );
        }
        assert!(sb.g12_points >= 2);
    }
}
