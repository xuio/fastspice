//! BSIM3v3 MOSFET (LTspice `LEVEL=7/8/49`).
//!
//! The model equations (DC current, substrate current, junction diodes, capMod 0..3 charges,
//! overlap and junction charges, temperature and size dependence, defaults, checks) are
//! transcribed from the UC Berkeley BSIM3v3.2.4 model code (`b3ld.c`, `b3temp.c`, `b3set.c`,
//! `b3check.c`; authors J. H. Huang, M.-C. Jeng, M. Chan, W. Liu, X. Xi; as distributed with
//! ngspice, `src/spicelib/devices/bsim3v32`) and BSIM3v3.3.0 for the capMod-3 `VgDP` term,
//! changed where LTspice probes differ. The BSIM3 code carries this notice:
//!
//!   Copyright 2001 Regents of the University of California. All rights reserved.
//!   (BSIM3v3.3.0: Copyright 2004 Regents of the University of California.)
//!   The terms under which the software is provided are as the following. Software is
//!   distributed as is, completely without warranty or service support. The University of
//!   California and its employees are not liable for the condition or performance of the
//!   software. The University owns the copyright but shall not be liable for any infringement
//!   of copyright or other proprietary rights brought by third parties against the users of
//!   the software. The University of California hereby disclaims all implied warranties. The
//!   University of California grants the users the right to modify, copy, and redistribute the
//!   software and documentation, both within the user's organization and externally, subject
//!   to the following restrictions: 1. The users agree not to charge for the University of
//!   California code itself but may charge for additions, extensions, or support. 2. In any
//!   product based on the software, the users agree to acknowledge the UC Berkeley BSIM
//!   Research Group that developed the software. This acknowledgment shall appear in the
//!   product documentation. 3. The users agree to obey all U.S. Government restrictions
//!   governing redistribution or export of the software. 4. The users agree to reproduce any
//!   copyright notice which appears on the software on any copy or modification of such made
//!   available to others.
//!
//! Structure: terminals d g s b; internal d', s' when RSH·NRD/NRS are non-zero (CONST stamps);
//! the channel, substrate current, junctions and all charges (intrinsic, overlap, junction) are
//! one dense 4x4 ITER stamp over (d', g, s', b) plus 4 RHS cells, as `b3ld.c` loads them. The
//! kernel ([`core::eval`]) is lane-generic: T0 evaluates it per instance with `f64`, T1 per pair
//! of changed instances with [`lane::L2`] (bit-identical); limiting, the convergence test,
//! charge integration and stamping run per lane.

pub mod core;
pub mod lane;
pub mod params;

#[cfg(test)]
mod tests;

use fs_ir::{InstId, InstKind, UnknownId, UnknownKind};
use fs_spec::guards;
use fs_spec::limit::{fetlim, limvds, pnjlim};

use self::core::{CoreOut, CoreP, Flags};
use self::lane::L2;
#[cfg(target_arch = "x86_64")]
use self::lane::L4;
use self::params::B3Inst;
use crate::api::{
    AcCx, AcProbe, AcStamp, AcSupport, CellId, Class, DISCARD, DecisionId, Decisions, Decline,
    DeviceKind, Diagnostic, EvalError, Group, Init, IterCx, IterStatus, Phase, PhaseCx, PlanCx,
    StateId, States, Tier, integrate,
};

/// Instance default channel length and width (BSIM3 `b3set.c`: 5 µm; probe bsim3_inst).
pub const DEF_L: f64 = 5.0e-6;
pub const DEF_W: f64 = 5.0e-6;
/// capMod 3 with BSIM3v3.3's `VgDP` smoothing (probe bsim3_cv3).
pub const VGDP: bool = true;

/// No constant class / no pending lane (t1slow3b).
const NO_CLASS: u32 = u32::MAX;

/// (t1slow3b) Constant classes of a group's lanes: lanes with bitwise-equal `CoreP` share a
/// class (numbered in first-lane order, so deterministic); a lane whose constants are unique
/// gets [`NO_CLASS`]. Returns the per-lane class and, per class, one member lane `k`: the
/// class's splat (`CoreP::pack2` / `pack4` of `lanes[k]` repeated) copies each lane's values bit
/// for bit, so it equals the packing of any two (four) lanes of the class.
fn const_classes(lanes: &[Lane]) -> (Vec<u32>, Vec<usize>) {
    let mut first: std::collections::HashMap<CoreP<u64>, (usize, u32)> = Default::default();
    let mut class = vec![NO_CLASS; lanes.len()];
    let mut rep = Vec::new();
    for (k, l) in lanes.iter().enumerate() {
        let e = first.entry(l.p.core.bits()).or_insert((k, NO_CLASS));
        if e.0 == k {
            continue;
        }
        if e.1 == NO_CLASS {
            e.1 = rep.len() as u32;
            class[e.0] = e.1;
            rep.push(k);
        }
        class[k] = e.1;
    }
    (class, rep)
}

// states
const S_VBS: usize = 0;
const S_VBD: usize = 1;
const S_VGS: usize = 2;
const S_VDS: usize = 3;
const S_QB: usize = 4;
const S_CQB: usize = 5;
const S_QG: usize = 6;
const S_CQG: usize = 7;
const S_QD: usize = 8;
const S_CQD: usize = 9;
const S_CD: usize = 10;
const S_CSUB: usize = 11;
const S_CBD: usize = 12;
const S_CBS: usize = 13;
const S_GBD: usize = 14;
const S_GBS: usize = 15;
const S_GM: usize = 16;
const S_GDS: usize = 17;
const S_GMBS: usize = 18;
const S_GBBS: usize = 19;
const S_GBGS: usize = 20;
const S_GBDS: usize = 21;
const S_MODE: usize = 22;
const S_VON: usize = 23;
/// Terminal currents of the last load (into d', g, s', b; real frame, times M).
const S_ID: usize = 24;
const N_STATES: usize = 28;
/// The charge-history states (charge, then its current): the next step's integration history
/// and the LTE quantities.
const Q_STATES: [usize; 6] = [S_QB, S_CQB, S_QG, S_CQG, S_QD, S_CQD];
/// The states [`Lane::lat_refresh`] writes (the charges, their currents, the terminal currents).
const REF_STATES: [usize; 10] = [
    S_QB,
    S_CQB,
    S_QG,
    S_CQG,
    S_QD,
    S_CQD,
    S_ID,
    S_ID + 1,
    S_ID + 2,
    S_ID + 3,
];

const DP: usize = 0;
const G: usize = 1;
const SP: usize = 2;
const B: usize = 3;

/// Store lane `k` of a two- or four-lane kernel output into a lane's record `d` (in place: no
/// temporary).
#[inline(always)]
fn store_lane<T: lane::GetLane>(o: &CoreOut<T>, k: usize, d: &mut CoreOut<f64>) {
    macro_rules! up {
        ($($f:ident),* $(,)?) => {{ $(d.$f = o.$f.get_lane(k);)* }};
    }
    up!(
        mode, cdrain, gm, gds, gmbs, csub, gbbs, gbgs, gbds, von, vdsat, cbs, gbs, cbd, gbd, qgate,
        qbulk, qdrn, cggb, cgsb, cgdb, cdgb, cdsb, cddb, cbgb, cbsb, cbdb, qgdo, qgso, cgdo, cgso,
        qbs, capbs, qbd, capbd,
    )
}

/// Charge Jacobian of `b3ld.c` (NQS off) times `ag0`: (gcggb, gcgdb, gcgsb, gcdgb, gcddb, gcdsb,
/// gcsgb, gcsdb, gcssb, gcbgb, gcbdb, gcbsb) in the real (d', s') frame, intrinsic + overlap +
/// junction capacitances. `ag0 = 1` gives the AC capacitances (the same bits times 1).
fn charge_jac(o: &CoreOut<f64>, fwd: bool, cgbo: f64, ag0: f64) -> [f64; 12] {
    let (cgdo, cgso) = (o.cgdo, o.cgso);
    if fwd {
        [
            (o.cggb + cgdo + cgso + cgbo) * ag0,
            (o.cgdb - cgdo) * ag0,
            (o.cgsb - cgso) * ag0,
            (o.cdgb - cgdo) * ag0,
            (o.cddb + o.capbd + cgdo) * ag0,
            o.cdsb * ag0,
            -(o.cggb + o.cbgb + o.cdgb + cgso) * ag0,
            -(o.cgdb + o.cbdb + o.cddb) * ag0,
            (o.capbs + cgso - (o.cgsb + o.cbsb + o.cdsb)) * ag0,
            (o.cbgb - cgbo) * ag0,
            (o.cbdb - o.capbd) * ag0,
            (o.cbsb - o.capbs) * ag0,
        ]
    } else {
        [
            (o.cggb + cgdo + cgso + cgbo) * ag0,
            (o.cgsb - cgdo) * ag0,
            (o.cgdb - cgso) * ag0,
            -(o.cggb + o.cbgb + o.cdgb + cgdo) * ag0,
            (o.capbd + cgdo - (o.cgsb + o.cbsb + o.cdsb)) * ag0,
            -(o.cgdb + o.cbdb + o.cddb) * ag0,
            (o.cdgb - cgso) * ag0,
            o.cdsb * ag0,
            (o.cddb + o.capbs + cgso) * ag0,
            (o.cbgb - cgbo) * ag0,
            (o.cbsb - o.capbd) * ag0,
            (o.cbdb - o.capbs) * ag0,
        ]
    }
}

/// Lane layout (`repr(C)`, 64-byte aligned): the fields every latent load
/// touches (index, flags, the wake-test terms, `fin_gen`, `cross`) and `st_out` fill the first
/// five cache lines; the finish-cache, stamp and cell fields of a refresh or finish follow; the
/// fields of other phases (AC, the exact skip, the kernel parameters) sit at the end. Layout only:
/// the same operations on the same values.
#[repr(C, align(64))]
struct Lane {
    // -- hot header + st_out (latent loads): cache lines 0..5 --
    st: StateId,
    dec: DecisionId,
    /// d', g, s', b.
    u: [UnknownId; 4],
    /// LAT-1: the lane is latent: its last FLOAT transient load was a
    /// bypass or a latent load, and its loads reuse the record while the wake test
    /// [`Lane::lat_quiet`] holds ([`Lane::lat_load`]).
    lat: bool,
    /// The lane's ITER cells hold `stamp`: set by every T1 write, cleared by
    /// every T0 load and at a phase start. T1 never poisons the ITER cells and only this lane
    /// writes its cells, so they keep what it wrote last, across iterations and steps (the engine's
    /// ITER cell buffer lives for the run; the exact skip relies on the same). A
    /// [`Lane::repeat`] leaves `stamp` unchanged and so skips the cells; a finish from the
    /// cache ([`Lane::finish_rhs`]) leaves the matrix part unchanged and writes the RHS only.
    wr_ok: bool,
    noncon: bool,
    convfail: bool,
    /// Finish cache: the parts of the lane's last finish on its
    /// record that depend only on the record (`Bsim3Group::rec` at `byp_v`), `ag0` and the phase: charges, charge
    /// Jacobian, the DC companion terms, the matrix stamp and `A v`. A later finish on the same
    /// record with the same `ag0` bits ([`Lane::finish_rhs`]) recomputes only the charge
    /// integration and the RHS (step generations with an unchanged step size). Valid while
    /// `fc_ok`; cleared with `byp_cj_ok` (the record changes) and at a phase start.
    fc_ok: bool,
    byp_have: bool,
    byp_cj_ok: bool,
    have_last: bool,
    typ: f64,
    /// Bypass record (`RunCx::bypass`): the kernel inputs (vbs, vgs, vds) and
    /// outputs (`Bsim3Group::rec`) of the lane's last kernel evaluation in this
    /// phase. The kernel is a pure function of them (parameters, flags, gmin and the charge flag
    /// are fixed per phase).
    byp_v: [f64; 3],
    /// Wake-test terms of the record, set on entering latency: `sum|g|` and
    /// `reltol*sum|i| + abstol` of the record (the same expressions as `bypass_ok`).
    lat_gsum: f64,
    lat_itol: f64,
    /// Step generation of the lane's last finish (0: none). Every finish of a generation
    /// with bypass on ran on the record (`byp_v`, `rec`): a bypass in the same generation
    /// would repeat it bit for bit, so it restores `st_out` instead ([`Lane::repeat`]).
    fin_gen: u64,
    cross: f64,
    st_out: [f64; N_STATES],
    // -- refresh / finish --
    /// The lane's states in `st.s0` are `st_out`, bit for bit, since its last load in the
    /// group's state epoch `s0_ep` (`Bsim3Group::ep`; 0: not known):
    /// set where a record leaves `st_out == s0`, cleared where `s0` or `st_out` changes
    /// alone. A same-generation T1 latent load in that epoch skips the copy.
    s0_ep: u64,
    stamp: [f64; 20],
    m: f64,
    cgbo: f64,
    fc_ag0: u64,
    fc_v: [u64; 3],
    fc_q: [f64; 3],
    fc_ce: [f64; 3],
    fc_av: [f64; 4],
    fc_a: [f64; 16],
    fc_gc: [f64; 12],
    /// `Q_STATES` as the lane's last finish left them (at its kernel inputs).
    fin_q: [f64; 6],
    /// Terminal currents (`S_ID` rows) as the lane's last finish left them (at its kernel
    /// inputs).
    fin_i: [f64; 4],
    /// ITER: 16 matrix cells row-major over (d', g, s', b), then 4 RHS cells.
    cells: [CellId; 20],
    /// `p.off` (the latent/finish paths read it without the box).
    /// Every entry of `st_out` is finite; `false` is always allowed (it only
    /// sends [`Lane::record_ref`] to the full check). Set where `st_out` is copied from checked
    /// states ([`Lane::record`], [`Lane::record_ref`]), cleared by [`Lane::repeat`].
    out_fin: bool,
    off: bool,
    // -- cold on the latent path --
    /// `charge_jac(rec, .., 1.0)` of the lane's record (`Bsim3Group::rec`):
    /// computed at the first [`Lane::byp_charges`] on a record and reused while the record
    /// stands (`byp_cj_ok`, cleared whenever the record may change: a kernel evaluation of the
    /// lane, the T0 record update, a phase start). The same
    /// function of the same inputs, so the same bits.
    byp_cj: [f64; 12],
    /// Step generation of the record (the aged-record counts).
    byp_gen: u64,
    inst: InstId,
    /// CONST: (d,d) (d,d') (d',d) (d',d') (s,s) (s,s') (s',s) (s',s').
    rcells: [CellId; 8],
    /// AC form of Id, Ig, Ib, Is (`crate::mosprobe::ac_forms`).
    acp: [AcProbe; 4],
    /// The instance parameters (boxed with `acm`, so the per-load lane fields
    /// sit close together: a lane is ~0.9 kB instead of ~2.5 kB; the kernel reads `p.core`
    /// through the box). Hot copies of `p.typ`, `p.m`, `p.cgbo`, `p.off` for the bypass, latent and
    /// finish paths.
    p: Box<B3Inst>,
    /// Small-signal G (the DC stamp at the OP) and C over (d', g, s', b) of the last
    /// `ac_load`, for `AcProbe::Row`.
    acm: Box<[[[f64; 4]; 4]; 2]>,
    last_in: [u64; 4 + N_STATES],
}
const _: () = assert!(std::mem::offset_of!(Lane, st_out) + 8 * N_STATES <= 5 * 64);

/// DC part of the BSIM3 load at the kernel inputs (`b3ld.c` line900, real (d', s') frame):
/// transconductances by mode, the companion currents and the substrate-current Jacobian
/// (`gb` = gbbdp, gbbsp, gbdpg, gbdpdp, gbdpb, gbdpsp, gbspg, gbspdp, gbspb, gbspsp). Shared by
/// [`Lane::finish`] and the latent refresh, so both form the same bits.
#[derive(Clone, Copy)]
struct LoadDc {
    gm_: f64,
    gmbs_: f64,
    fwd_sum: f64,
    rev_sum: f64,
    cdreq: f64,
    ceqbd: f64,
    ceqbs: f64,
    gb: [f64; 10],
}

#[inline(always)]
fn load_dc(o: &CoreOut<f64>, typ: f64, vbs: f64, vgs: f64, vds: f64) -> LoadDc {
    let vbd = vbs - vds;
    let vgd = vgs - vds;
    let (gm_, gmbs_, fwd_sum, rev_sum, cdreq, mut ceqbd, mut ceqbs);
    let (gbbdp, gbbsp, gbdpg, gbdpdp, gbdpb, gbdpsp, gbspg, gbspdp, gbspb, gbspsp);
    if o.mode > 0.0 {
        gm_ = o.gm;
        gmbs_ = o.gmbs;
        fwd_sum = gm_ + gmbs_;
        rev_sum = 0.0;
        cdreq = typ * (o.cdrain - o.gds * vds - gm_ * vgs - gmbs_ * vbs);
        ceqbd = -typ * (o.csub - o.gbds * vds - o.gbgs * vgs - o.gbbs * vbs);
        ceqbs = 0.0;
        gbbdp = -o.gbds;
        gbbsp = o.gbds + o.gbgs + o.gbbs;
        gbdpg = o.gbgs;
        gbdpdp = o.gbds;
        gbdpb = o.gbbs;
        gbdpsp = -(gbdpg + gbdpdp + gbdpb);
        gbspg = 0.0;
        gbspdp = 0.0;
        gbspb = 0.0;
        gbspsp = 0.0;
    } else {
        gm_ = -o.gm;
        gmbs_ = -o.gmbs;
        fwd_sum = 0.0;
        rev_sum = -(gm_ + gmbs_);
        cdreq = -typ * (o.cdrain + o.gds * vds + gm_ * vgd + gmbs_ * vbd);
        ceqbs = -typ * (o.csub + o.gbds * vds - o.gbgs * vgd - o.gbbs * vbd);
        ceqbd = 0.0;
        gbbsp = -o.gbds;
        gbbdp = o.gbds + o.gbgs + o.gbbs;
        gbdpg = 0.0;
        gbdpsp = 0.0;
        gbdpb = 0.0;
        gbdpdp = 0.0;
        gbspg = o.gbgs;
        gbspsp = o.gbds;
        gbspb = o.gbbs;
        gbspdp = -(gbspg + gbspsp + gbspb);
    }
    if typ > 0.0 {
        ceqbs += o.cbs - o.gbs * vbs;
        ceqbd += o.cbd - o.gbd * vbd;
    } else {
        ceqbs -= o.cbs - o.gbs * vbs;
        ceqbd -= o.cbd - o.gbd * vbd;
    }
    LoadDc {
        gm_,
        gmbs_,
        fwd_sum,
        rev_sum,
        cdreq,
        ceqbd,
        ceqbs,
        gb: [
            gbbdp, gbbsp, gbdpg, gbdpdp, gbdpb, gbdpsp, gbspg, gbspdp, gbspb, gbspsp,
        ],
    }
}

/// The 16 matrix entries of the load (rows and columns d', g, s', b) from the DC part and the
/// charge Jacobian `gc` (times `ag0`; zero outside the transient).
#[inline(always)]
fn assemble(o: &CoreOut<f64>, m: f64, gc: &[f64; 12], d: &LoadDc) -> [[f64; 4]; 4] {
    let [
        gcggb,
        gcgdb,
        gcgsb,
        gcdgb,
        gcddb,
        gcdsb,
        gcsgb,
        gcsdb,
        gcssb,
        gcbgb,
        gcbdb,
        gcbsb,
    ] = *gc;
    let [
        gbbdp,
        gbbsp,
        gbdpg,
        gbdpdp,
        gbdpb,
        gbdpsp,
        gbspg,
        gbspdp,
        gbspb,
        gbspsp,
    ] = d.gb;
    let (gm_, gmbs_, fwd_sum, rev_sum) = (d.gm_, d.gmbs_, d.fwd_sum, d.rev_sum);
    let (gbd, gbs, gds) = (o.gbd, o.gbs, o.gds);
    let mut a = [[0.0f64; 4]; 4];
    a[G][G] = m * gcggb;
    a[B][B] = m * (gbd + gbs - gcbgb - gcbdb - gcbsb - o.gbbs);
    a[DP][DP] = m * (gds + gbd + rev_sum + gcddb + gbdpdp);
    a[SP][SP] = m * (gds + gbs + fwd_sum + gcssb + gbspsp);
    a[G][B] = -m * (gcggb + gcgdb + gcgsb);
    a[G][DP] = m * gcgdb;
    a[G][SP] = m * gcgsb;
    a[B][G] = m * (gcbgb - o.gbgs);
    a[B][DP] = m * (gcbdb - gbd + gbbdp);
    a[B][SP] = m * (gcbsb - gbs + gbbsp);
    a[DP][G] = m * (gm_ + gcdgb + gbdpg);
    a[DP][B] = -m * (gbd - gmbs_ + gcdgb + gcddb + gcdsb - gbdpb);
    a[DP][SP] = -m * (gds + fwd_sum - gcdsb - gbdpsp);
    a[SP][G] = m * (gcsgb - gm_ + gbspg);
    a[SP][B] = -m * (gbs + gmbs_ + gcsgb + gcsdb + gcssb - gbspb);
    a[SP][DP] = -m * (gds + rev_sum - gcsdb - gbspdp);
    a
}

/// LAT-1: what a latent load changed in the lane's stamp ([`Lane::lat_load`]).
#[derive(Clone, Copy, PartialEq, Eq)]
enum LatW {
    None,
    Rhs,
    All,
}

/// A lane of a T1 load that is not skipped (one record per lane instead of
/// three parallel vectors, so the pre-pass pushes once and the passes index once).
#[derive(Clone, Copy)]
struct Act {
    /// The pre-pass result (the kernel inputs; a bypassed lane's become its record's).
    pre: Pre,
    /// Lane index.
    i: u32,
    /// The lane reuses its bypass record.
    byp: bool,
}

/// Result of the per-lane pre-pass: kernel inputs and flags.
#[derive(Clone, Copy, Default)]
struct Pre {
    vbs: f64,
    vgs: f64,
    vds: f64,
    limited: bool,
    /// Bypass gate only (`|g*dv|` over the previous update, bypass on); CONVFAIL is
    /// [`conv_resid`].
    convfail: bool,
}

/// CONVFAIL (FLOAT loads; FSSPEC-1 fix as the diode, MOS1 and VDMOS)
/// the linearization residual of the drain and bulk currents. SPICE3's
/// `cdhat`/`cbhat` (b3cvtest.c) from the previous load `s0` (state0 on entry, before this
/// load's states are written) at this load's limited voltages `pr`, against this load's own
/// currents `o`: `|hat - i| < reltol*max(|hat|, |i|) + abstol`. A mode change (drain/source
/// swap) between the loads fails. It was `|hat - i_prev|`, i.e. `|g*dv|` over the previous
/// Newton update (one update late), which held every device one iteration longer than its
/// residual needs.
fn conv_resid(g: &Bsim3Group, s0: &[f64], pr: &Pre, o: &CoreOut<f64>) -> bool {
    let (vbs, vgs, vds) = (pr.vbs, pr.vgs, pr.vds);
    let (vbd, vgd) = (vbs - vds, vgs - vds);
    let delvbs = vbs - s0[S_VBS];
    let delvbd = vbd - s0[S_VBD];
    let delvgs = vgs - s0[S_VGS];
    let delvds = vds - s0[S_VDS];
    let delvgd = vgd - (s0[S_VGS] - s0[S_VDS]);
    let fwd0 = s0[S_MODE] >= 0.0;
    if fwd0 != (o.mode >= 0.0) {
        return true;
    }
    let (cdhat, idtot) = if fwd0 {
        (
            s0[S_CD] + s0[S_CSUB] - s0[S_CBD] - s0[S_GBD] * delvbd
                + (s0[S_GMBS] + s0[S_GBBS]) * delvbs
                + (s0[S_GM] + s0[S_GBGS]) * delvgs
                + (s0[S_GDS] + s0[S_GBDS]) * delvds,
            o.cdrain + o.csub - o.cbd,
        )
    } else {
        (
            s0[S_CD] - s0[S_CBD] - (s0[S_GBD] - s0[S_GMBS]) * delvbd + s0[S_GM] * delvgd
                - s0[S_GDS] * delvds,
            o.cdrain - o.cbd,
        )
    };
    let tol = g.reltol * fs_spec::fmax(cdhat.abs(), idtot.abs()) + g.abstol;
    if !((cdhat - idtot).abs() < tol) {
        return true;
    }
    let ib0 = s0[S_CBS] + s0[S_CBD] - s0[S_CSUB];
    let cbhat = if fwd0 {
        ib0 + s0[S_GBD] * delvbd + (s0[S_GBS] - s0[S_GBBS]) * delvbs
            - s0[S_GBGS] * delvgs
            - s0[S_GBDS] * delvds
    } else {
        ib0 + s0[S_GBS] * delvbs + (s0[S_GBD] - s0[S_GBBS]) * delvbd - s0[S_GBGS] * delvgd
            + s0[S_GBDS] * delvds
    };
    let ibtot = o.cbs + o.cbd - o.csub;
    let tol = g.reltol * fs_spec::fmax(cbhat.abs(), ibtot.abs()) + g.abstol;
    !((cbhat - ibtot).abs() <= tol)
}

struct Bsim3Group {
    lanes: Vec<Lane>,
    /// Per lane: the kernel outputs of its bypass record (with `Lane::byp_v`); without bypass
    /// scratch of the lane's last T1 kernel evaluation. Apart from the lanes:
    /// the T1 kernel stores into it in place and finish reads it there, no copies.
    rec: Vec<CoreOut<f64>>,
    flags: Flags,
    phase: Phase,
    key: [u64; 9],
    key_valid: bool,
    gmin: f64,
    reltol: f64,
    abstol: f64,
    /// T1: kernel constants of the lane pairs (2k, 2k+1), packed at S1 (x86-64 plans with
    /// `packed4` etc. and uses these only for a remaining pair).
    packed: Vec<CoreP<L2>>,
    // T1 scratch (sized at S1)
    act: Vec<Act>,
    // bypass
    vntol: f64,
    /// Positions in `act` of the lanes the kernel evaluates (T1 scratch).
    kern: Vec<u32>,
    /// Loads' bypassed lane evaluations and kernel evaluations while bypass was on.
    n_byp: u64,
    n_eval: u64,
    /// Step generation: advanced whenever the step key changes.
    step_gen: u64,
    /// State epoch: +1 at every [`Group::eval_step`] and phase start. The
    /// core rewrites state0 only between epochs (S0 := S1, OP restore: the API's state
    /// contract), so within one epoch a lane's states change only by its own loads.
    ep: u64,
    /// Diagnostic shadow check (`FASTSPICE_BYPASS_SHADOW`, read at S1): every bypassed lane is
    /// also evaluated; `n_masked` counts those whose true terminal currents differ from the
    /// bypassed linearization at the actual voltages by more than `reltol*|i| + abstol`
    /// (a bypass that hid a non-converged device). Results are unchanged.
    shadow: bool,
    n_masked: u64,
    /// Bypasses on a record of an earlier step generation (`RunCx::bypass_iter1`)
    /// and the largest record age in step generations among them.
    n_aged: u64,
    max_age: u64,
    /// Positions in `act` of the active lanes outside a planned pair.
    rest: Vec<u32>,
    /// (t1slow3b) Constant class of each lane: lanes with bitwise-equal `CoreP` share a class;
    /// [`NO_CLASS`] for a lane whose constants no other lane of the group has.
    class: Vec<u32>,
    /// Per class: `CoreP::pack2` of two of its lanes (equal to that of any two of them).
    splat: Vec<CoreP<L2>>,
    /// Per class: the `rest` position waiting for a partner (scratch of eval step 2).
    pend: Vec<u32>,
    /// x86-64: kernel constants of the lane quadruples (4k..4k+3), packed at S1.
    #[cfg(target_arch = "x86_64")]
    packed4: Vec<CoreP<L4>>,
    /// x86-64: per class, `CoreP::pack4` of four of its lanes (equal to that of any four).
    #[cfg(target_arch = "x86_64")]
    splat4: Vec<CoreP<L4>>,
    /// x86-64: per class, the `rest` positions waiting for a quadruple (count, positions).
    #[cfg(target_arch = "x86_64")]
    pend4: Vec<(u8, [u32; 3])>,
    /// `rest` positions without a same-class partner (scratch of eval step 2).
    left: Vec<u32>,
    /// LAT-1: latent loads, wakes (a latent lane failed the wake test or the load
    /// was not eligible), refreshes (latent loads in a new step generation: finish at the
    /// record), shadow checks of latent loads and the failed ones (`masked`); `lat_off`: the
    /// masked guard switched latent lanes off for the rest of the run (at latent load
    /// `lat_trip`).
    n_lat: u64,
    n_wake: u64,
    n_ref: u64,
    n_lsamp: u64,
    n_lmask: u64,
    lat_off: bool,
    lat_trip: u64,
    /// This group is a chunk of a bigger group (MT-1,
    /// `PlanCx::group_insts`). Its latent loads are shadow-sampled at the core's chunk sync by
    /// the group's latent load index (`lat_pend`: lane, `lat_snap` index or `u32::MAX`;
    /// `lat_snap`: the `st_out` a refresh replaced), and the masked guard and the diagnostics
    /// use the group's totals (`fam`, published at every sync, [`acc`] layout); only the first chunk reports.
    chunk: bool,
    chunk_first: bool,
    fam: [u64; acc::N],
    lat_pend: Vec<(u32, u32)>,
    lat_snap: Vec<[f64; N_STATES]>,
}

/// The layout of the chunk accumulator (`api::ChunkAcc`) and of `Bsim3Group::fam`.
mod acc {
    /// This load's latent loads of the chunks before (sync only).
    pub const IDX: usize = 0;
    pub const LAT: usize = 1;
    pub const WAKE: usize = 2;
    pub const REF: usize = 3;
    pub const LSAMP: usize = 4;
    pub const LMASK: usize = 5;
    pub const BYP: usize = 6;
    pub const EVAL: usize = 7;
    pub const MASKED: usize = 8;
    pub const AGED: usize = 9;
    /// The maximum over the chunks.
    pub const MAX_AGE: usize = 10;
    pub const N: usize = 11;
}

/// LAT-1 shadow sample rule: the group's `n`-th latent load (from 0) is checked.
fn lat_sample(n: u64, shadow: bool) -> bool {
    shadow || n < guards::LAT_SHADOW_WARM || n % guards::LAT_SHADOW_EVERY == 0
}

impl Lane {
    /// Convergence test against the previous load (`b3ld.c`, FLOAT only) and limiting: the
    /// kernel inputs of this iteration.
    fn pre(&self, g: &Bsim3Group, cx: &IterCx, x: &[f64], st: &States) -> Pre {
        let s = self.st as usize;
        let p = &self.p;
        let typ = p.typ;
        let [udp, ug, usp, ub] = self.u;
        let xv = |u: UnknownId| x[u as usize];
        let raw_vbs = typ * (xv(ub) - xv(usp));
        let raw_vgs = typ * (xv(ug) - xv(usp));
        let raw_vds = typ * (xv(udp) - xv(usp));
        let init = cx.mode.init;
        let mut r = Pre::default();
        // the bypass gate: SPICE3's `cdhat` from the previous load at this
        // load's raw voltages against that load's currents, i.e. `|g*dv|` over the previous
        // update. Only the bypass reads it; CONVFAIL is the residual test in `finish`.
        if init == Init::Float && cx.step.run.bypass_bsim3 > 0.0 {
            let s0 = &st.s0[s..s + N_STATES];
            let vbd = raw_vbs - raw_vds;
            let vgd = raw_vgs - raw_vds;
            let vgdo = s0[S_VGS] - s0[S_VDS];
            let delvbs = raw_vbs - s0[S_VBS];
            let delvbd = vbd - s0[S_VBD];
            let delvgs = raw_vgs - s0[S_VGS];
            let delvds = raw_vds - s0[S_VDS];
            let delvgd = vgd - vgdo;
            let (idtot, cdhat, ibtot, cbhat) = if s0[S_MODE] >= 0.0 {
                let idtot = s0[S_CD] + s0[S_CSUB] - s0[S_CBD];
                let cdhat = idtot - s0[S_GBD] * delvbd
                    + (s0[S_GMBS] + s0[S_GBBS]) * delvbs
                    + (s0[S_GM] + s0[S_GBGS]) * delvgs
                    + (s0[S_GDS] + s0[S_GBDS]) * delvds;
                let ibtot = s0[S_CBS] + s0[S_CBD] - s0[S_CSUB];
                let cbhat = ibtot + s0[S_GBD] * delvbd + (s0[S_GBS] - s0[S_GBBS]) * delvbs
                    - s0[S_GBGS] * delvgs
                    - s0[S_GBDS] * delvds;
                (idtot, cdhat, ibtot, cbhat)
            } else {
                let idtot = s0[S_CD] - s0[S_CBD];
                let cdhat = idtot - (s0[S_GBD] - s0[S_GMBS]) * delvbd + s0[S_GM] * delvgd
                    - s0[S_GDS] * delvds;
                let ibtot = s0[S_CBS] + s0[S_CBD] - s0[S_CSUB];
                let cbhat = ibtot + s0[S_GBS] * delvbs + (s0[S_GBD] - s0[S_GBBS]) * delvbd
                    - s0[S_GBGS] * delvgd
                    + s0[S_GBDS] * delvds;
                (idtot, cdhat, ibtot, cbhat)
            };
            let tol = g.reltol * fs_spec::fmax(cdhat.abs(), idtot.abs()) + g.abstol;
            r.convfail = if !((cdhat - idtot).abs() < tol) {
                true
            } else {
                let tol = g.reltol * fs_spec::fmax(cbhat.abs(), ibtot.abs()) + g.abstol;
                (cbhat - ibtot).abs() > tol
            };
        }
        let (vbs, vgs, vds) = match init {
            Init::Jct if !p.off => {
                let (mut vds, mut vgs, mut vbs) = (typ * p.ic[0], typ * p.ic[1], typ * p.ic[2]);
                if vds == 0.0 && vgs == 0.0 && vbs == 0.0 {
                    vbs = 0.0;
                    vgs = typ * p.vth0 + 0.1;
                    vds = 0.1;
                }
                (vbs, vgs, vds)
            }
            Init::Jct => (0.0, 0.0, 0.0),
            Init::Fix if p.off => (0.0, 0.0, 0.0),
            _ => {
                let hist = matches!(init, Init::Pred | Init::Tran);
                let h = if hist {
                    &st.hist[0][s..s + N_STATES]
                } else {
                    &st.s0[s..s + N_STATES]
                };
                let (pvbs, pvbd, pvgs, pvds, von) =
                    (h[S_VBS], h[S_VBD], h[S_VGS], h[S_VDS], h[S_VON]);
                let (mut vbs, mut vgs, mut vds) = if init == Init::Pred {
                    let xf = cx.step.h / cx.step.delta_old[1];
                    let (h1, h2) = (&st.hist[0][s..s + N_STATES], &st.hist[1][s..s + N_STATES]);
                    (
                        (1.0 + xf) * h1[S_VBS] - xf * h2[S_VBS],
                        (1.0 + xf) * h1[S_VGS] - xf * h2[S_VGS],
                        (1.0 + xf) * h1[S_VDS] - xf * h2[S_VDS],
                    )
                } else {
                    (raw_vbs, raw_vgs, raw_vds)
                };
                let mut vgd = vgs - vds;
                let vgdo = pvgs - pvds;
                let mut lim = false;
                if pvds >= 0.0 {
                    let (v, l1) = fetlim(vgs, pvgs, von);
                    vgs = v;
                    vds = vgs - vgd;
                    let (v, l2) = limvds(vds, pvds);
                    vds = v;
                    lim |= l1 | l2;
                } else {
                    let (v, l1) = fetlim(vgd, vgdo, von);
                    vgd = v;
                    vds = vgs - vgd;
                    let (v, l2) = limvds(-vds, -pvds);
                    vds = -v;
                    vgs = vgd + vds;
                    lim |= l1 | l2;
                }
                // pnjlim protects the junction exponential; a junction without saturation
                // current (JS = JSW = 0 or no area/perimeter: gmin only, `b3ld.c`) has none,
                // and limiting it would only move vbs off its value (bulk tied to source in
                // power MOSFET cards) for no benefit: skipped (deviation 6)
                if vds >= 0.0 {
                    if p.core.src_sat > 0.0 {
                        let (v, c) = pnjlim(vbs, pvbs, p.vt0, p.vcrit);
                        vbs = v;
                        lim |= c;
                    }
                } else if p.core.drn_sat > 0.0 {
                    let (v, c) = pnjlim(vbs - vds, pvbd, p.vt0, p.vcrit);
                    vbs = v + vds;
                    lim |= c;
                }
                r.limited = lim;
                (vbs, vgs, vds)
            }
        };
        r.vbs = vbs;
        r.vgs = vgs;
        r.vds = vds;
        r
    }

    /// Bypass test (`RunCx::bypass` = `kappa` > 0, FLOAT loads only): the lane
    /// has a record, limiting did not fire, each kernel input moved by at most
    /// `kappa * (reltol * max(|v|, |v_rec|) + vntol)`, and the bound on the DC current change,
    /// `2 * max|dv| * sum|g|` (the record's conductances; vgd and vbd move by at most twice the
    /// largest input change), is within `reltol * sum|i| + abstol`.
    #[inline]
    fn bypass_ok(&self, g: &Bsim3Group, kappa: f64, pr: &Pre, o: &CoreOut<f64>) -> bool {
        if !self.byp_have || pr.limited || pr.convfail {
            return false;
        }
        let [b, gs, d] = self.byp_v;
        let tol = |v: f64, r: f64| kappa * (g.reltol * fs_spec::fmax(v.abs(), r.abs()) + g.vntol);
        let (db, dg, dd) = ((pr.vbs - b).abs(), (pr.vgs - gs).abs(), (pr.vds - d).abs());
        if !(db <= tol(pr.vbs, b) && dg <= tol(pr.vgs, gs) && dd <= tol(pr.vds, d)) {
            return false;
        }
        let gsum = o.gm.abs()
            + o.gds.abs()
            + o.gmbs.abs()
            + o.gbbs.abs()
            + o.gbgs.abs()
            + o.gbds.abs()
            + o.gbd.abs()
            + o.gbs.abs();
        let isum = o.cdrain.abs() + o.csub.abs() + o.cbs.abs() + o.cbd.abs();
        let dv = fs_spec::fmax(db, fs_spec::fmax(dg, dd));
        2.0 * dv * gsum <= g.reltol * isum + g.abstol
    }

    /// Bypass: the kernel inputs become the record's (as SPICE3's bypass reuses the stored
    /// voltages), so states, stamp and the next input change all refer to the record's point.
    #[inline]
    fn bypass_pre(&self, pr: &mut Pre) {
        [pr.vbs, pr.vgs, pr.vds] = self.byp_v;
    }

    /// A bypass that repeats the lane's last finish (same step generation, same record): its
    /// states (`st_out`) and stamp stand; only this load's flags are new.
    #[inline]
    fn repeat(&mut self, cx: &IterCx, st: &mut States, pr: &Pre, float: bool, o: &CoreOut<f64>) {
        let s = self.st as usize;
        st.s0[s..s + N_STATES].copy_from_slice(&self.st_out);
        self.byp_charges(cx, st, pr, o);
        // this load's states are what T1's exact skip restores next
        self.st_out.copy_from_slice(&st.s0[s..s + N_STATES]);
        self.out_fin = false;
        self.noncon = pr.limited;
        self.convfail = pr.convfail;
        self.have_last = float;
    }

    /// Keeps `Q_STATES` of the finish that just ran (bypass on).
    #[inline]
    fn keep_q(&mut self, st: &States) {
        let s = self.st as usize;
        for (k, &i) in Q_STATES.iter().enumerate() {
            self.fin_q[k] = st.s0[s + i];
        }
        self.fin_i.copy_from_slice(&st.s0[s + S_ID..s + S_ID + 4]);
    }

    /// Charge history of a bypassed lane: its finish ran at the record's inputs,
    /// so its charges are those at `v_rec`. Left there, the next step integrates from
    /// `q(v_rec)` instead of `q(v)` (`v_rec` is often the attempt's predictor point): a
    /// systematic capacitive current error `ag0 * C * (v - v_rec)` per step, which shifted the
    /// edges of the c6288 multiplier by 80x LTspice's error. The stored charges become
    /// first-order exact at the actual inputs, `q + C (v - v_rec)` (C = the stamp's charge
    /// Jacobian), and their currents `cq + ag0 C (v - v_rec)` (`integrate` is linear in `q0`
    /// with coefficient `ag0`). Voltages, DC currents and the stamp stay the record's (its
    /// linearization is first-order exact at `v`; the next convergence test runs against the
    /// record, as SPICE3's).
    #[inline]
    fn byp_charges(&mut self, cx: &IterCx, st: &mut States, act: &Pre, o: &CoreOut<f64>) {
        let s = self.st as usize;
        let [b, gs, d] = self.byp_v;
        let (dvbs, dvgs, dvds) = (act.vbs - b, act.vgs - gs, act.vds - d);
        let (dvbd, dvgb) = (dvbs - dvds, dvgs - dvbs);
        if !self.byp_cj_ok {
            self.byp_cj = charge_jac(o, o.mode > 0.0, self.cgbo, 1.0);
            self.byp_cj_ok = true;
        }
        let c = self.byp_cj;
        // rows of the stamp: i = ceq + gc_xg*vgb - gc_xd*vbd - gc_xs*vbs (x = b, g, d)
        let dq = |r: usize| c[r] * dvgb - c[r + 1] * dvbd - c[r + 2] * dvbs;
        let ag0 = cx.step.ag[0];
        // a zero change keeps the finish's bits (-0.0 + 0.0 would flip a sign: T1's exact skip
        // restores them unchanged)
        for (k, r) in [(0, 9), (2, 0), (4, 3)] {
            let x = dq(r);
            let (q, i) = if x != 0.0 {
                (self.fin_q[k] + x, self.fin_q[k + 1] + ag0 * x)
            } else {
                (self.fin_q[k], self.fin_q[k + 1])
            };
            st.s0[s + Q_STATES[k]] = q;
            st.s0[s + Q_STATES[k + 1]] = i;
        }
        // the terminal currents (`currents`, the Id/Ig/Ib/Is probes) are the ones the circuit
        // sees at the actual inputs: the stamp's linearization `i + A (v - v_rec)`, KCL-exact
        // against the solution (the finish's `i` at `v_rec` misses the capacitive part
        // `ag0 C (v - v_rec)`, which dominates right after an edge: 60 % of Ig at a 1 ps step
        // after the OP)
        let typ = self.typ;
        let dv = [typ * dvds, typ * dvgs, 0.0, typ * dvbs];
        for r in 0..4 {
            let mut x = 0.0;
            for (a, d) in self.stamp[r * 4..r * 4 + 4].iter().zip(dv) {
                x += a * d;
            }
            st.s0[s + S_ID + r] = if x != 0.0 {
                self.fin_i[r] + x
            } else {
                self.fin_i[r]
            };
        }
    }

    /// Shadow check (diagnostic): `true` if the bypassed linearization at the actual inputs
    /// `act` misses the true terminal currents by more than `reltol*|i| + abstol`. Restores the
    /// bypassed finish (states, stamp) before returning.
    fn shadow_masked(
        &mut self,
        g: &Bsim3Group,
        cx: &IterCx,
        st: &mut States,
        byp: &Pre,
        act: &Pre,
        charges: bool,
    ) -> bool {
        let s = self.st as usize;
        let typ = self.typ;
        let ib: [f64; 4] = st.s0[s + S_ID..s + S_ID + 4].try_into().unwrap();
        let a: [f64; 16] = self.stamp[..16].try_into().unwrap();
        let dv = [
            typ * (act.vds - byp.vds),
            typ * (act.vgs - byp.vgs),
            0.0,
            typ * (act.vbs - byp.vbs),
        ];
        let o = core::eval::<f64>(
            &self.p.core,
            g.flags,
            g.gmin,
            charges,
            act.vbs,
            act.vgs,
            act.vds,
        );
        let saved = (
            st.s0[s..s + N_STATES].to_vec(),
            self.stamp,
            self.noncon,
            self.convfail,
            self.cross,
        );
        // integrate() reads state0 of the charges: start from the same states as the bypass
        let _ = self.finish(g, cx, st, act, &o, false);
        let it: [f64; 4] = st.s0[s + S_ID..s + S_ID + 4].try_into().unwrap();
        st.s0[s..s + N_STATES].copy_from_slice(&saved.0);
        (self.stamp, self.noncon, self.convfail, self.cross) = (saved.1, saved.2, saved.3, saved.4);
        (0..4).any(|r| {
            let lin = ib[r] + (0..4).map(|c| a[r * 4 + c] * dv[c]).sum::<f64>();
            (lin - it[r]).abs() > g.reltol * fs_spec::fmax(lin.abs(), it[r].abs()) + g.abstol
        })
    }

    /// Charges, integration, states and the stamp from the kernel outputs `o` at the inputs `pr`
    /// (`b3ld.c` after "finished:", NQS off). Scalar per lane in every tier. `rec`: `o` is the
    /// lane's record (`Bsim3Group::rec` at `byp_v`), so the finish cache may be used (then only
    /// the RHS part is new: returns true, see [`Lane::finish_rhs`]) and is kept.
    #[allow(clippy::needless_range_loop)]
    /// The DC terminal currents (rows d', g, s', b, as `finish` writes `S_ID` in phase
    /// DCOP: no charges) at `x`'s unlimited voltages by the T0 kernel, or `None` where they
    /// equal the last load's voltages bitwise (its `S_ID` rows are exact there). Reads only.
    fn dc_currents_at(&self, g: &Bsim3Group, x: &[f64], st: &States) -> Option<[f64; 4]> {
        let s = self.st as usize;
        let typ = self.p.typ;
        let [udp, ug, usp, ub] = self.u;
        let xv = |u: UnknownId| x[u as usize];
        let vbs = typ * (xv(ub) - xv(usp));
        let vgs = typ * (xv(ug) - xv(usp));
        let vds = typ * (xv(udp) - xv(usp));
        let s0 = &st.s0[s..s + N_STATES];
        if vbs.to_bits() == s0[S_VBS].to_bits()
            && vgs.to_bits() == s0[S_VGS].to_bits()
            && vds.to_bits() == s0[S_VDS].to_bits()
        {
            return None;
        }
        let o = core::eval::<f64>(&self.p.core, g.flags, g.gmin, false, vbs, vgs, vds);
        let d = load_dc(&o, self.typ, vbs, vgs, vds);
        let (cdreq, ceqbd, ceqbs) = (d.cdreq, d.ceqbd, d.ceqbs);
        let (ceqqg, ceqqb, ceqqd) = (0.0, 0.0, 0.0);
        let m = self.m;
        let a = assemble(&o, m, &[0.0; 12], &d);
        let rhs = [
            m * (ceqbd - cdreq - ceqqd),
            -m * ceqqg,
            m * (cdreq + ceqbs + ceqqg + ceqqb + ceqqd),
            -m * (ceqbs + ceqbd + ceqqb),
        ];
        let v = [self.typ * vds, self.typ * vgs, 0.0, self.typ * vbs];
        let mut i = [0.0; 4];
        for ((o, row), rh) in i.iter_mut().zip(&a).zip(&rhs) {
            let mut acc = 0.0;
            for (ac, vc) in row.iter().zip(&v) {
                acc += ac * vc;
            }
            *o = acc - rh;
        }
        Some(i)
    }

    fn finish(
        &mut self,
        g: &Bsim3Group,
        cx: &IterCx,
        st: &mut States,
        pr: &Pre,
        o: &CoreOut<f64>,
        rec: bool,
    ) -> bool {
        let ag0b = if g.phase == Phase::Tran {
            cx.step.ag[0].to_bits()
        } else {
            0
        };
        let vb = [pr.vbs.to_bits(), pr.vgs.to_bits(), pr.vds.to_bits()];
        if rec && self.fc_ok && self.fc_ag0 == ag0b && self.fc_v == vb {
            self.finish_rhs(g, cx, st, pr, o);
            return true;
        }
        let s = self.st as usize;
        let typ = self.typ;
        let (vbs, vgs, vds) = (pr.vbs, pr.vgs, pr.vds);
        let vbd = vbs - vds;
        let vgb = vgs - vbs;
        let fwd = o.mode > 0.0;
        let charged = g.phase != Phase::DcOp;
        let tran = g.phase == Phase::Tran;
        let (mut gcggb, mut gcgdb, mut gcgsb, mut gcdgb, mut gcddb, mut gcdsb) =
            (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
        let (mut gcsgb, mut gcsdb, mut gcssb, mut gcbgb, mut gcbdb, mut gcbsb) =
            (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
        let (mut ceqqg, mut ceqqb, mut ceqqd) = (0.0, 0.0, 0.0);
        let mut fc_q = [0.0; 3];
        if charged {
            let ag0 = if tran { cx.step.ag[0] } else { 0.0 };
            let cgbo = self.cgbo;
            let mut qgate = o.qgate;
            let mut qbulk = o.qbulk;
            let mut qdrn = o.qdrn;
            let qgb = cgbo * vgb;
            [
                gcggb, gcgdb, gcgsb, gcdgb, gcddb, gcdsb, gcsgb, gcsdb, gcssb, gcbgb, gcbdb, gcbsb,
            ] = charge_jac(o, fwd, cgbo, ag0);
            qgate += o.qgdo + o.qgso + qgb;
            qbulk -= qgb;
            if fwd {
                qdrn -= o.qgdo;
            } else {
                let qsrc = qdrn - o.qgso;
                qdrn = -(qgate + qbulk + qsrc);
            }
            st.s0[s + S_QG] = qgate;
            st.s0[s + S_QD] = qdrn - o.qbd;
            st.s0[s + S_QB] = qbulk + o.qbd + o.qbs;
            fc_q = [st.s0[s + S_QG], st.s0[s + S_QD], st.s0[s + S_QB]];
            if tran {
                let base = self.st;
                for (q, i) in [(S_QB, S_CQB), (S_QG, S_CQG), (S_QD, S_CQD)] {
                    let _ = integrate(cx.step, st, base + q as u32, base + i as u32, 0.0);
                }
                let (cqg, cqb, cqd) = (st.s0[s + S_CQG], st.s0[s + S_CQB], st.s0[s + S_CQD]);
                ceqqg = cqg - gcggb * vgb + gcgdb * vbd + gcgsb * vbs;
                ceqqb = cqb - gcbgb * vgb + gcbdb * vbd + gcbsb * vbs;
                ceqqd = cqd - gcdgb * vgb + gcddb * vbd + gcdsb * vbs;
            } else {
                gcggb = 0.0;
                gcgdb = 0.0;
                gcgsb = 0.0;
                gcdgb = 0.0;
                gcddb = 0.0;
                gcdsb = 0.0;
                gcsgb = 0.0;
                gcsdb = 0.0;
                gcssb = 0.0;
                gcbgb = 0.0;
                gcbdb = 0.0;
                gcbsb = 0.0;
            }
        }

        // load (b3ld.c line900)
        let d = load_dc(o, typ, vbs, vgs, vds);
        let (cdreq, ceqbd, ceqbs) = (d.cdreq, d.ceqbd, d.ceqbs);
        if typ <= 0.0 {
            ceqqg = -ceqqg;
            ceqqb = -ceqqb;
            ceqqd = -ceqqd;
        }
        let fc_ce = [cdreq, ceqbd, ceqbs];
        let fc_gc = [
            gcggb, gcgdb, gcgsb, gcdgb, gcddb, gcdsb, gcsgb, gcsdb, gcssb, gcbgb, gcbdb, gcbsb,
        ];
        let m = self.m;
        let (gbd, gbs, gds) = (o.gbd, o.gbs, o.gds);
        let a = assemble(o, m, &fc_gc, &d);
        let rhs = [
            m * (ceqbd - cdreq - ceqqd),
            -m * ceqqg,
            m * (cdreq + ceqbs + ceqqg + ceqqb + ceqqd),
            -m * (ceqbs + ceqbd + ceqqb),
        ];
        for (r, row) in a.iter().enumerate() {
            self.stamp[r * 4..r * 4 + 4].copy_from_slice(row);
        }
        self.stamp[16..20].copy_from_slice(&rhs);

        // states of the load
        let s0 = &mut st.s0[s..s + N_STATES];
        let convfail = cx.mode.init == Init::Float && conv_resid(g, s0, pr, o);
        s0[S_VBS] = vbs;
        s0[S_VBD] = vbd;
        s0[S_VGS] = vgs;
        s0[S_VDS] = vds;
        s0[S_CD] = o.cdrain;
        s0[S_CSUB] = o.csub;
        s0[S_CBD] = o.cbd;
        s0[S_CBS] = o.cbs;
        s0[S_GBD] = gbd;
        s0[S_GBS] = gbs;
        s0[S_GM] = o.gm;
        s0[S_GDS] = gds;
        s0[S_GMBS] = o.gmbs;
        s0[S_GBBS] = o.gbbs;
        s0[S_GBGS] = o.gbgs;
        s0[S_GBDS] = o.gbds;
        s0[S_MODE] = o.mode;
        s0[S_VON] = o.von;
        // terminal currents into the device at this load: A·v - rhs (real frame, v against s')
        let v = [typ * vds, typ * vgs, 0.0, typ * vbs];
        let mut av = [0.0; 4];
        for r in 0..4 {
            let mut acc = 0.0;
            for c in 0..4 {
                acc += a[r][c] * v[c];
            }
            av[r] = acc;
            s0[S_ID + r] = acc - rhs[r];
        }
        self.noncon = pr.limited && !(self.off && cx.mode.init == Init::Fix);
        self.convfail = convfail;
        self.cross = vds;
        if rec {
            self.fc_ok = true;
            self.fc_ag0 = ag0b;
            self.fc_v = vb;
            self.fc_q = fc_q;
            self.fc_gc = fc_gc;
            self.fc_ce = fc_ce;
            self.fc_a.copy_from_slice(&self.stamp[..16]);
            self.fc_av = av;
        }
        false
    }

    /// [`Lane::finish`] on the record of the cached finish with the same `ag0`: the same
    /// operations on the same values as the full finish (so the same bits), with everything
    /// that depends only on the record, `ag0` and the phase taken from the cache.
    fn finish_rhs(
        &mut self,
        g: &Bsim3Group,
        cx: &IterCx,
        st: &mut States,
        pr: &Pre,
        o: &CoreOut<f64>,
    ) {
        let s = self.st as usize;
        let typ = self.typ;
        let (vbs, vgs, vds) = (pr.vbs, pr.vgs, pr.vds);
        let vbd = vbs - vds;
        let vgb = vgs - vbs;
        let charged = g.phase != Phase::DcOp;
        let tran = g.phase == Phase::Tran;
        let [
            gcggb,
            gcgdb,
            gcgsb,
            gcdgb,
            gcddb,
            gcdsb,
            _,
            _,
            _,
            gcbgb,
            gcbdb,
            gcbsb,
        ] = self.fc_gc;
        let (mut ceqqg, mut ceqqb, mut ceqqd) = (0.0, 0.0, 0.0);
        if charged {
            st.s0[s + S_QG] = self.fc_q[0];
            st.s0[s + S_QD] = self.fc_q[1];
            st.s0[s + S_QB] = self.fc_q[2];
            if tran {
                let base = self.st;
                for (q, i) in [(S_QB, S_CQB), (S_QG, S_CQG), (S_QD, S_CQD)] {
                    let _ = integrate(cx.step, st, base + q as u32, base + i as u32, 0.0);
                }
                let (cqg, cqb, cqd) = (st.s0[s + S_CQG], st.s0[s + S_CQB], st.s0[s + S_CQD]);
                ceqqg = cqg - gcggb * vgb + gcgdb * vbd + gcgsb * vbs;
                ceqqb = cqb - gcbgb * vgb + gcbdb * vbd + gcbsb * vbs;
                ceqqd = cqd - gcdgb * vgb + gcddb * vbd + gcdsb * vbs;
            }
        }
        if typ <= 0.0 {
            ceqqg = -ceqqg;
            ceqqb = -ceqqb;
            ceqqd = -ceqqd;
        }
        let [cdreq, ceqbd, ceqbs] = self.fc_ce;
        let m = self.m;
        let rhs = [
            m * (ceqbd - cdreq - ceqqd),
            -m * ceqqg,
            m * (cdreq + ceqbs + ceqqg + ceqqb + ceqqd),
            -m * (ceqbs + ceqbd + ceqqb),
        ];
        self.stamp[..16].copy_from_slice(&self.fc_a);
        self.stamp[16..20].copy_from_slice(&rhs);
        let s0 = &mut st.s0[s..s + N_STATES];
        let convfail = cx.mode.init == Init::Float && conv_resid(g, s0, pr, o);
        s0[S_VBS] = vbs;
        s0[S_VBD] = vbd;
        s0[S_VGS] = vgs;
        s0[S_VDS] = vds;
        s0[S_CD] = o.cdrain;
        s0[S_CSUB] = o.csub;
        s0[S_CBD] = o.cbd;
        s0[S_CBS] = o.cbs;
        s0[S_GBD] = o.gbd;
        s0[S_GBS] = o.gbs;
        s0[S_GM] = o.gm;
        s0[S_GDS] = o.gds;
        s0[S_GMBS] = o.gmbs;
        s0[S_GBBS] = o.gbbs;
        s0[S_GBGS] = o.gbgs;
        s0[S_GBDS] = o.gbds;
        s0[S_MODE] = o.mode;
        s0[S_VON] = o.von;
        for r in 0..4 {
            s0[S_ID + r] = self.fc_av[r] - rhs[r];
        }
        self.noncon = pr.limited && !(self.off && cx.mode.init == Init::Fix);
        self.convfail = convfail;
        self.cross = vds;
    }

    fn write(&self, out: &mut [f64], dec: &mut Decisions) {
        for (c, v) in self.cells.iter().zip(&self.stamp) {
            out[*c as usize] = *v;
        }
        self.write_dec(dec);
    }

    /// The RHS cells and the decision (the matrix cells already hold `stamp[..16]`, see `wr_ok`).
    #[inline]
    fn write_rhs(&self, out: &mut [f64], dec: &mut Decisions) {
        for (c, v) in self.cells[16..].iter().zip(&self.stamp[16..]) {
            out[*c as usize] = *v;
        }
        self.write_dec(dec);
    }

    /// The lane's decision only (its ITER cells already hold `stamp`, see `wr_ok`).
    #[inline]
    fn write_dec(&self, dec: &mut Decisions) {
        dec.bits[self.dec as usize] = self.cross >= 0.0;
        dec.cross[self.dec as usize] = self.cross;
    }

    fn inputs(&self, x: &[f64], st: &States) -> [u64; 4 + N_STATES] {
        let s = self.st as usize;
        let mut inputs = [0u64; 4 + N_STATES];
        for (k, &u) in self.u.iter().enumerate() {
            inputs[k] = x[u as usize].to_bits();
        }
        for k in 0..N_STATES {
            inputs[4 + k] = st.s0[s + k].to_bits();
        }
        inputs
    }

    /// Record the evaluation for exact skipping and check finiteness. Only a FLOAT evaluation
    /// is reusable (`float`): the PRED/TRAN path limits against the predictor/history, so the
    /// same inputs give other outputs (as MOS1).
    /// In a FLOAT load of T1 the caller has stored the inputs of this evaluation in `last_in`
    /// before it. The states are kept in `st_out` only where they are used: by the exact skip
    /// (`float`) and by a bypass repeat (`keep`, bypass on).
    /// LAT-1: the raw kernel inputs at `x` (no limiting; the same expressions as [`Lane::pre`]).
    #[inline]
    fn raw(&self, x: &[f64]) -> Pre {
        let typ = self.typ;
        let [udp, ug, usp, ub] = self.u;
        let xs = x[usp as usize];
        Pre {
            vbs: typ * (x[ub as usize] - xs),
            vgs: typ * (x[ug as usize] - xs),
            vds: typ * (x[udp as usize] - xs),
            limited: false,
            convfail: false,
        }
    }

    /// LAT-1: enter latency on the record `o` (after a bypass that neither limited nor failed
    /// its convergence test): the wake test's record terms.
    #[inline]
    fn lat_enter(&mut self, g: &Bsim3Group, o: &CoreOut<f64>) {
        self.lat = true;
        self.lat_gsum = o.gm.abs()
            + o.gds.abs()
            + o.gmbs.abs()
            + o.gbbs.abs()
            + o.gbgs.abs()
            + o.gbds.abs()
            + o.gbd.abs()
            + o.gbs.abs();
        let isum = o.cdrain.abs() + o.csub.abs() + o.cbs.abs() + o.cbd.abs();
        self.lat_itol = g.reltol * isum + g.abstol;
    }

    /// LAT-1 wake test (the lane stays latent iff it holds): the record's mode (the sign of
    /// vds: the kernel's branch; a mode change fails the lane's convergence test), each raw
    /// input within `k*(reltol*max(|v|,|v_rec|)+vntol)` of the record and the record's DC
    /// current-change bound `2*max|dv|*sum|g| <= reltol*sum|i|+abstol` (as `bypass_ok`; no
    /// limiting, no convergence gate: a latent lane's previous load was its record's).
    #[inline]
    fn lat_quiet(&self, g: &Bsim3Group, k: f64, v: &Pre) -> bool {
        let [b, gs, d] = self.byp_v;
        if (v.vds >= 0.0) != (d >= 0.0) {
            return false;
        }
        let tol = |v: f64, r: f64| k * (g.reltol * fs_spec::fmax(v.abs(), r.abs()) + g.vntol);
        let (db, dg, dd) = ((v.vbs - b).abs(), (v.vgs - gs).abs(), (v.vds - d).abs());
        if !(db <= tol(v.vbs, b) && dg <= tol(v.vgs, gs) && dd <= tol(v.vds, d)) {
            return false;
        }
        let dv = fs_spec::fmax(db, fs_spec::fmax(dg, dd));
        2.0 * dv * self.lat_gsum <= self.lat_itol
    }

    /// LAT-1 latent load (wake test passed): in a new step generation the finish at the record
    /// (as a bypass; CONVFAIL and limiting off), in the same generation the lane's states of
    /// that finish (`st_out`; a retried attempt starts from `S0 := S1`). The charges and
    /// terminal currents stay the record's during the iterations; [`Group::accept`] moves them
    /// to first order at the accepted point ([`Lane::byp_charges`], LAT-1 stage 2).
    /// Returns what changed in the stamp: [`LatW::None`] (no refresh),
    /// [`LatW::Rhs`] (a refresh from the finish cache: the RHS only) or [`LatW::All`].
    /// `lean` (T1): the refresh from the finish cache ([`Lane::lat_refresh`]); T0 runs the finish.
    /// The flag: the refresh was [`Lane::lat_refresh`] (its record is [`Lane::record_ref`]).
    #[inline]
    fn lat_load(
        &mut self,
        g: &Bsim3Group,
        cx: &IterCx,
        st: &mut States,
        o: &CoreOut<f64>,
        sgen: u64,
        lean: bool,
    ) -> (LatW, bool) {
        let mut w = LatW::None;
        let mut fc = false;
        if self.fin_gen != sgen {
            let vb = self.byp_v.map(f64::to_bits);
            w = if lean && self.fc_ok && self.fc_v == vb && g.phase == Phase::Tran {
                fc = true;
                self.lat_refresh(cx, st, o)
            } else {
                let [vbs, vgs, vds] = self.byp_v;
                let rp = Pre {
                    vbs,
                    vgs,
                    vds,
                    limited: false,
                    convfail: false,
                };
                if self.finish(g, cx, st, &rp, o, true) {
                    LatW::Rhs
                } else {
                    LatW::All
                }
            };
            self.fin_gen = sgen;
            self.keep_q(st);
            // the record that follows sets `s0_ep` again
            self.s0_ep = 0;
        } else {
            let s = self.st as usize;
            if lean && self.s0_ep == g.ep {
                // states unchanged since this lane's last load in this epoch
                debug_assert!(
                    st.s0[s..s + N_STATES]
                        .iter()
                        .zip(&self.st_out)
                        .all(|(a, b)| a.to_bits() == b.to_bits())
                );
            } else {
                st.s0[s..s + N_STATES].copy_from_slice(&self.st_out);
                self.s0_ep = g.ep;
            }
        }
        self.noncon = false;
        self.convfail = false;
        (w, fc)
    }

    /// LAT-1 lean refresh (T1): [`Lane::finish`] at the record in a transient load from the
    /// finish cache (valid on the record, `fc_v == byp_v`): the lane's last states (the
    /// record's voltages, currents and conductances), the cached charges and their integration,
    /// the RHS; with a new `ag0` also the matrix part, from the record's charge Jacobian
    /// before `ag0` (`byp_cj`: `charge_jac(.., 1) * ag0` is `charge_jac(.., ag0)` bit for bit,
    /// every entry being one product with `ag0`) and the DC part ([`load_dc`], [`assemble`],
    /// shared with the finish). The same operations on the same values as the finish, so the
    /// same bits (T0 runs the finish: check mode and `bsim3_t0_equals_t1_latent` compare).
    /// CONVFAIL and limiting do not apply (the caller clears them).
    #[allow(clippy::needless_range_loop)]
    fn lat_refresh(&mut self, cx: &IterCx, st: &mut States, o: &CoreOut<f64>) -> LatW {
        let s = self.st as usize;
        st.s0[s..s + N_STATES].copy_from_slice(&self.st_out);
        let (typ, m) = (self.typ, self.m);
        let [vbs, vgs, vds] = self.byp_v;
        let ag0 = cx.step.ag[0];
        let w = if self.fc_ag0 == ag0.to_bits() {
            LatW::Rhs
        } else {
            if !self.byp_cj_ok {
                self.byp_cj = charge_jac(o, o.mode > 0.0, self.cgbo, 1.0);
                self.byp_cj_ok = true;
            }
            let gc = self.byp_cj.map(|c| c * ag0);
            let a = assemble(o, m, &gc, &load_dc(o, typ, vbs, vgs, vds));
            let v = [typ * vds, typ * vgs, 0.0, typ * vbs];
            for r in 0..4 {
                let mut acc = 0.0;
                for c in 0..4 {
                    acc += a[r][c] * v[c];
                }
                self.fc_av[r] = acc;
                self.fc_a[r * 4..r * 4 + 4].copy_from_slice(&a[r]);
            }
            self.fc_ag0 = ag0.to_bits();
            self.fc_gc = gc;
            LatW::All
        };
        let vbd = vbs - vds;
        let vgb = vgs - vbs;
        let [
            gcggb,
            gcgdb,
            gcgsb,
            gcdgb,
            gcddb,
            gcdsb,
            _,
            _,
            _,
            gcbgb,
            gcbdb,
            gcbsb,
        ] = self.fc_gc;
        st.s0[s + S_QG] = self.fc_q[0];
        st.s0[s + S_QD] = self.fc_q[1];
        st.s0[s + S_QB] = self.fc_q[2];
        let base = self.st;
        for (q, i) in [(S_QB, S_CQB), (S_QG, S_CQG), (S_QD, S_CQD)] {
            let _ = integrate(cx.step, st, base + q as u32, base + i as u32, 0.0);
        }
        let (cqg, cqb, cqd) = (st.s0[s + S_CQG], st.s0[s + S_CQB], st.s0[s + S_CQD]);
        let mut ceqqg = cqg - gcggb * vgb + gcgdb * vbd + gcgsb * vbs;
        let mut ceqqb = cqb - gcbgb * vgb + gcbdb * vbd + gcbsb * vbs;
        let mut ceqqd = cqd - gcdgb * vgb + gcddb * vbd + gcdsb * vbs;
        if typ <= 0.0 {
            ceqqg = -ceqqg;
            ceqqb = -ceqqb;
            ceqqd = -ceqqd;
        }
        let [cdreq, ceqbd, ceqbs] = self.fc_ce;
        let rhs = [
            m * (ceqbd - cdreq - ceqqd),
            -m * ceqqg,
            m * (cdreq + ceqbs + ceqqg + ceqqb + ceqqd),
            -m * (ceqbs + ceqbd + ceqqb),
        ];
        self.stamp[..16].copy_from_slice(&self.fc_a);
        self.stamp[16..20].copy_from_slice(&rhs);
        for r in 0..4 {
            st.s0[s + S_ID + r] = self.fc_av[r] - rhs[r];
        }
        w
    }

    /// [`Lane::record`] (`float` false) after [`Lane::lat_refresh`]: the
    /// refresh starts from `st_out` and writes only the [`REF_STATES`], so the other states are
    /// `st_out`'s: with `out_fin` they are finite and only the refreshed ones are checked (else
    /// all are), and `keep` copies only the refreshed ones. Same result, same `st_out`.
    #[inline]
    fn record_ref(&mut self, st: &States, keep: bool, ep: u64) -> bool {
        let s = self.st as usize;
        self.have_last = false;
        let s0 = &st.s0[s..s + N_STATES];
        let mut fin = true;
        for k in REF_STATES {
            fin &= s0[k].is_finite();
        }
        let fin = fin & (self.out_fin || crate::lanes::all_finite(s0));
        debug_assert_eq!(fin, crate::lanes::all_finite(s0));
        if keep {
            for k in REF_STATES {
                self.st_out[k] = s0[k];
            }
            debug_assert!(
                self.st_out
                    .iter()
                    .zip(s0)
                    .all(|(a, b)| a.to_bits() == b.to_bits())
            );
            self.out_fin = fin;
            self.s0_ep = ep;
        } else {
            self.s0_ep = 0;
        }
        crate::lanes::all_finite(&self.stamp) & fin
    }

    /// LAT-1 masked check (the guard's samples): a full evaluation at the latent load's inputs
    /// `v` would fail the lane's convergence test (CONVFAIL, [`conv_resid`]: the drain and bulk
    /// DC currents against the record's linearization, `st_out` holding the record's voltages,
    /// currents and conductances). Results are unchanged.
    fn lat_masked(&self, g: &Bsim3Group, v: &Pre) -> bool {
        self.lat_masked_at(g, &self.st_out, v)
    }

    /// [`Lane::lat_masked`] against the record states `st_out` (those a refresh replaced).
    fn lat_masked_at(&self, g: &Bsim3Group, st_out: &[f64; N_STATES], v: &Pre) -> bool {
        let o = core::eval::<f64>(&self.p.core, g.flags, g.gmin, true, v.vbs, v.vgs, v.vds);
        conv_resid(g, st_out, v, &o)
    }

    fn record(&mut self, st: &States, float: bool, keep: bool, ep: u64) -> bool {
        let s = self.st as usize;
        // no exact skip with bypass on (`keep`, see `eval_iter`)
        self.have_last = float & !keep;
        let s0 = &st.s0[s..s + N_STATES];
        let fin = crate::lanes::all_finite(s0);
        if float | keep {
            self.st_out.copy_from_slice(s0);
            self.out_fin = fin;
            self.s0_ep = ep;
        } else {
            self.s0_ep = 0;
        }
        crate::lanes::all_finite(&self.stamp) & fin
    }
}

impl Bsim3Group {
    /// Drops every evaluation record (group key, bypass, latent, finish and write caches):
    /// at a phase start and when the stamped gmin changes.
    fn invalidate(&mut self) {
        self.key_valid = false;
        for l in &mut self.lanes {
            l.have_last = false;
            l.byp_have = false;
            l.fin_gen = 0;
            l.byp_cj_ok = false;
            l.fc_ok = false;
            l.wr_ok = false;
            l.lat = false;
        }
    }

    /// This group's own counts in the [`acc`] layout.
    fn totals(&self) -> [u64; acc::N] {
        let mut t = [0; acc::N];
        t[acc::LAT] = self.n_lat;
        t[acc::WAKE] = self.n_wake;
        t[acc::REF] = self.n_ref;
        t[acc::LSAMP] = self.n_lsamp;
        t[acc::LMASK] = self.n_lmask;
        t[acc::BYP] = self.n_byp;
        t[acc::EVAL] = self.n_eval;
        t[acc::MASKED] = self.n_masked;
        t[acc::AGED] = self.n_aged;
        t[acc::MAX_AGE] = self.max_age;
        t
    }

    fn step_key(cx: &IterCx, gmin: f64) -> [u64; 9] {
        let s = cx.step;
        [
            s.t.to_bits(),
            s.h.to_bits(),
            s.ag[0].to_bits(),
            s.ag[1].to_bits(),
            s.ag[2].to_bits(),
            gmin.to_bits(),
            s.src_fact.to_bits(),
            s.order as u64,
            s.delta_old[1].to_bits(),
        ]
    }
}

impl Group for Bsim3Group {
    /// The evaluation records are no memory: they only spare work.
    fn memory(&self) -> crate::memory::Memory {
        crate::memory::Memory::States
    }
    /// LAT-1 stage 2: every latent lane's charges and terminal currents move to
    /// first order at the accepted point's raw inputs (`q + C(v - v_rec)`, `cq + ag0 C(v -
    /// v_rec)`, `i + A(v - v_rec)`: [`Lane::byp_charges`], as a bypass does at its load). The
    /// LTE, the next step's charge history and the current probes see the accepted point; the
    /// iterations, which never read them, keep the record's.
    /// A new state epoch: the core may have rewritten state0 (S0 := S1,
    /// OP restore), so no lane's `s0_ep` holds any more.
    fn eval_step(&mut self, _cx: &crate::api::StepCx, _st: &mut States, _out: &mut [f64]) {
        self.ep += 1;
    }

    fn accept(&mut self, cx: &crate::api::StepCx, x: &[f64], st: &mut States) {
        if self.phase != Phase::Tran {
            return;
        }
        let icx = IterCx {
            step: cx,
            mode: crate::api::Mode {
                phase: Phase::Tran,
                init: Init::Float,
            },
            iter: 0,
            lin_check: false,
        };
        let rec = std::mem::take(&mut self.rec);
        for (l, o) in self.lanes.iter_mut().zip(&rec) {
            if l.lat {
                let v = l.raw(x);
                l.byp_charges(&icx, st, &v, o);
                l.s0_ep = 0;
            }
        }
        self.rec = rec;
    }

    fn begin_phase(&mut self, cx: &PhaseCx) {
        self.ep += 1;
        self.phase = cx.phase;
        self.gmin = cx.run.gmin;
        self.reltol = cx.run.reltol;
        self.abstol = cx.run.abstol;
        self.vntol = cx.run.vntol;
        self.invalidate();
    }
    /// No heightened-gmin shunt estimate yet: G6 keeps the hard level cap.
    fn defcon_gmin_vmax(&self, _x: &[f64]) -> Option<f64> {
        None
    }
    /// G6 Def Con heightened gmin (LTspice probe
    /// tests/decks/g6/defcon_gmin_dev.net): the junction gmin stamps; every record (bypass,
    /// latent, finish cache) is dropped on a change, as at a phase start.
    fn defcon_gmin(&mut self, gmin: f64) {
        if gmin.to_bits() != self.gmin.to_bits() {
            self.ep += 1;
            self.gmin = gmin;
            self.invalidate();
        }
    }

    fn eval_const(&self, out: &mut [f64]) {
        for l in &self.lanes {
            let (gd, gs) = (l.p.gdrain, l.p.gsource);
            let v = [gd, -gd, -gd, gd, gs, -gs, -gs, gs];
            for (c, x) in l.rcells.iter().zip(v) {
                out[*c as usize] = x;
            }
        }
    }

    fn eval_iter(
        &mut self,
        tier: Tier,
        cx: &IterCx,
        x: &[f64],
        st: &mut States,
        out: &mut [f64],
        dec: &mut Decisions,
    ) -> Result<IterStatus, EvalError> {
        let key = Self::step_key(cx, self.gmin);
        let same = self.key_valid && self.key == key;
        let skip_ok = tier == Tier::Fast && cx.mode.init == Init::Float && same;
        if !same {
            self.step_gen += 1;
        }
        let (sgen, float) = (self.step_gen, cx.mode.init == Init::Float);
        let ep = self.ep;
        self.key = key;
        self.key_valid = true;
        let charges = self.phase != Phase::DcOp;
        // bypass: records are kept in transient loads while `RunCx::bypass`
        // is on and used only in FLOAT loads from iteration 2 (iteration 1 of every attempt
        // evaluates every lane, so a record is never older than the attempt)
        let keep = self.phase == Phase::Tran && cx.step.run.bypass_bsim3 > 0.0;
        // `bypass_iter1`: also iteration 1, on a record
        // of an earlier attempt or step (the same input and current-change tests)
        let first = if cx.step.run.bypass_iter1 { 1 } else { 2 };
        let kappa = if keep && cx.mode.init == Init::Float && cx.iter >= first {
            cx.step.run.bypass_bsim3
        } else {
            0.0
        };
        // LAT-1: latent lanes in the loads that may bypass; the masked guard
        // (shadow checks of sampled latent loads) switches them off for the run
        // (a chunk judges the group's totals of the last sync, the same in every chunk)
        let (g_lat, g_lsamp, g_lmask) = if self.chunk {
            (
                self.fam[acc::LAT],
                self.fam[acc::LSAMP],
                self.fam[acc::LMASK],
            )
        } else {
            (self.n_lat, self.n_lsamp, self.n_lmask)
        };
        if !self.lat_off
            && g_lmask >= guards::LAT_TRIP_MIN_MASKED
            && g_lmask * guards::LAT_TRIP_FRAC_INV > g_lsamp
        {
            self.lat_off = true;
            self.lat_trip = g_lat;
        }
        self.lat_pend.clear();
        self.lat_snap.clear();
        let lat_k = if kappa > 0.0 && !self.lat_off {
            cx.step.run.latent_bsim3
        } else {
            0.0
        };
        // latent loads of this load so far (`n_lat0 + nl`: the run's latent load index, which
        // picks the shadow samples identically in every tier)
        let n_lat0 = self.n_lat;
        let (mut nl, mut n_wake, mut n_ref, mut n_lsamp, mut n_lmask) =
            (0u64, 0u64, 0u64, 0u64, 0u64);
        let (mut n_byp, mut n_eval, mut n_masked) = (0u64, 0u64, 0u64);
        let (mut n_aged, mut max_age) = (0u64, 0u64);
        // a bypass on a record of an earlier step generation (only with `bypass_iter1`)
        let mut aged = |l: &Lane| {
            if l.byp_gen != sgen {
                n_aged += 1;
                max_age = max_age.max(sgen - l.byp_gen);
            }
        };
        let mut status = IterStatus::default();
        let mut lanes = std::mem::take(&mut self.lanes);
        let mut rec = std::mem::take(&mut self.rec);
        let mut err = None;
        if tier == Tier::Ref {
            // T0 never skips: no lane keeps a skip record (`have_last` stays false)
            for (i, (l, r)) in lanes.iter_mut().zip(rec.iter_mut()).enumerate() {
                l.wr_ok = false;
                if l.lat {
                    let v = l.raw(x);
                    if lat_k > 0.0 && l.lat_quiet(self, lat_k, &v) {
                        let (w, _) = l.lat_load(self, cx, st, r, sgen, false);
                        n_ref += (w != LatW::None) as u64;
                        if self.chunk {
                            // Sampled at the chunk sync by the group's index
                            let sn = if w != LatW::None {
                                self.lat_snap.push(l.st_out);
                                self.lat_snap.len() as u32 - 1
                            } else {
                                u32::MAX
                            };
                            self.lat_pend.push((i as u32, sn));
                        } else if lat_sample(n_lat0 + nl, self.shadow) {
                            n_lsamp += 1;
                            n_lmask += l.lat_masked(self, &v) as u64;
                        }
                        nl += 1;
                        // a refresh wrote new states (`st_out` := them); otherwise `st.s0` is
                        // `st_out` as restored
                        if w != LatW::None && !l.record(st, false, keep, ep) && err.is_none() {
                            err = Some(EvalError {
                                inst: l.inst,
                                what: "BSIM3 stamp not finite",
                            });
                        }
                        l.write(out, dec);
                        continue;
                    }
                    l.lat = false;
                    n_wake += 1;
                }
                let mut pr = l.pre(self, cx, x, st);
                let actual = pr;
                let byp = kappa > 0.0 && l.bypass_ok(self, kappa, &pr, r);
                if byp && l.fin_gen == sgen && !self.shadow {
                    n_byp += 1;
                    aged(l);
                    l.repeat(cx, st, &pr, false, r);
                    if lat_k > 0.0 && !l.noncon && !l.convfail {
                        l.lat_enter(self, r);
                    }
                    l.write(out, dec);
                    status.noncon += l.noncon as u32;
                    status.convfail += l.convfail as u32;
                    continue;
                }
                let o = if byp {
                    l.bypass_pre(&mut pr);
                    n_byp += 1;
                    aged(l);
                    *r
                } else {
                    let o = core::eval::<f64>(
                        &l.p.core, self.flags, self.gmin, charges, pr.vbs, pr.vgs, pr.vds,
                    );
                    if keep {
                        n_eval += 1;
                        l.byp_v = [pr.vbs, pr.vgs, pr.vds];
                        *r = o;
                        l.byp_cj_ok = false;
                        l.fc_ok = false;
                        l.byp_have = true;
                        l.byp_gen = sgen;
                    }
                    o
                };
                let _ = l.finish(self, cx, st, &pr, &o, byp || keep);
                l.fin_gen = sgen;
                if keep {
                    l.keep_q(st);
                }
                if byp && self.shadow {
                    n_masked += l.shadow_masked(self, cx, st, &pr, &actual, charges) as u64;
                }
                if byp {
                    l.byp_charges(cx, st, &actual, r);
                    if lat_k > 0.0 && !l.noncon && !l.convfail {
                        l.lat_enter(self, r);
                    }
                }
                if !l.record(st, false, keep, ep) && err.is_none() {
                    err = Some(EvalError {
                        inst: l.inst,
                        what: "BSIM3 stamp not finite",
                    });
                }
                l.write(out, dec);
                status.noncon += l.noncon as u32;
                status.convfail += l.convfail as u32;
            }
        } else {
            // (1) skip test and pre-pass of the changed lanes
            let mut act = std::mem::take(&mut self.act);
            act.clear();
            // the inputs of a lane are read once, here, into its record: (3) writes only the
            // finished lanes' own states, so an active lane's inputs are the same there
            // (only a FLOAT load is ever skipped or leaves a reusable record, so the inputs are
            // read in FLOAT loads only: `record` clears `have_last` after any other load).
            // Transient loads with bypass on (`keep`) do no exact skipping: a
            // lane at its record's inputs takes the bypass, the skip hardly ever fired there
            // (5e4 of 1.8e7 lane loads on sram_bsim3) and its bookkeeping (inputs, `last_in`)
            // streamed 0.5 kB per lane and load. Evaluating instead of skipping changes no bits
            // (the skip is exact; T0 never skips).
            for (i, l) in lanes.iter_mut().enumerate() {
                if l.lat {
                    let v = l.raw(x);
                    if lat_k > 0.0 && l.lat_quiet(self, lat_k, &v) {
                        let o = &rec[i];
                        let (w, fc) = l.lat_load(self, cx, st, o, sgen, true);
                        n_ref += (w != LatW::None) as u64;
                        if self.chunk {
                            // Sampled at the chunk sync by the group's index
                            let sn = if w != LatW::None {
                                self.lat_snap.push(l.st_out);
                                self.lat_snap.len() as u32 - 1
                            } else {
                                u32::MAX
                            };
                            self.lat_pend.push((i as u32, sn));
                        } else if lat_sample(n_lat0 + nl, self.shadow) {
                            n_lsamp += 1;
                            n_lmask += l.lat_masked(self, &v) as u64;
                        }
                        nl += 1;
                        // a refresh wrote new states (`st_out` := them); otherwise `st.s0` is
                        // `st_out` as restored
                        if w != LatW::None
                            && !(if fc {
                                l.record_ref(st, keep, ep)
                            } else {
                                l.record(st, false, keep, ep)
                            })
                            && err.is_none()
                        {
                            err = Some(EvalError {
                                inst: l.inst,
                                what: "BSIM3 stamp not finite",
                            });
                        }
                        // the stamp changes only with a refresh (see `wr_ok`)
                        match w {
                            LatW::None if l.wr_ok => l.write_dec(dec),
                            LatW::Rhs if l.wr_ok => l.write_rhs(out, dec),
                            _ => {
                                l.write(out, dec);
                                l.wr_ok = true;
                            }
                        }
                        continue;
                    }
                    l.lat = false;
                    n_wake += 1;
                }
                if float && !keep {
                    let inputs = l.inputs(x, st);
                    if skip_ok & l.have_last && crate::lanes::same_bits(&l.last_in, &inputs) {
                        let s = l.st as usize;
                        st.s0[s..s + N_STATES].copy_from_slice(&l.st_out);
                        status.noncon += l.noncon as u32;
                        status.convfail += l.convfail as u32;
                        continue;
                    }
                    l.last_in = inputs;
                }
                let pre = l.pre(self, cx, x, st);
                let byp = kappa > 0.0 && l.bypass_ok(self, kappa, &pre, &rec[i]);
                act.push(Act {
                    pre,
                    i: i as u32,
                    byp,
                });
            }
            // (2) kernel over lane pairs of the evaluated lanes (bypassed lanes take their
            // record; `kern`: positions in `act` of the evaluated lanes): first the planned
            // pairs (2k, 2k+1) with both lanes evaluated (constants packed at S1), then the
            // remaining evaluated lanes in order, paired with constants packed here, and a last
            // odd lane alone. A lane's outputs are the same bits whichever lane shares its pair
            // so the pairing only decides how many pairs need packing
            // (pairing consecutive active lanes repacked every pair behind a skipped
            // lane)
            // The kernel's outputs go into the lane's `rec` in place
            // (no output vector to clear and fill, no record copies); a bypassed lane's
            // `rec` is its record. Without bypass (`keep` off) `rec` is scratch: `byp_have` stays
            // false.
            let mut kern = std::mem::take(&mut self.kern);
            kern.clear();
            kern.extend(
                act.iter()
                    .enumerate()
                    .filter(|(_, a)| !a.byp)
                    .map(|(k, _)| k as u32),
            );
            // x86-64 plans by four only in a group of at least four lanes: a smaller group
            // takes the pair plan below, whose bookkeeping is cheaper (xtal_pierce
            // Ir +1.7 %, all of it in eval_iter's own scheduling, with the quadruple plan)
            #[cfg(target_arch = "x86_64")]
            let wide = !self.packed4.is_empty();
            #[cfg(not(target_arch = "x86_64"))]
            let wide = false;
            if !wide {
                let mut rest = std::mem::take(&mut self.rest);
                rest.clear();
                let eval2 = |cp: &CoreP<L2>, pa: &Pre, pb: &Pre| {
                    core::eval::<L2>(
                        cp,
                        self.flags,
                        self.gmin,
                        charges,
                        L2::new(pa.vbs, pb.vbs),
                        L2::new(pa.vgs, pb.vgs),
                        L2::new(pa.vds, pb.vds),
                    )
                };
                let nk = kern.len();
                let mut j = 0;
                while j < nk {
                    let ja = kern[j] as usize;
                    let ia = act[ja].i as usize;
                    if j + 1 < nk && ia % 2 == 0 && act[kern[j + 1] as usize].i as usize == ia + 1 {
                        let jb = kern[j + 1] as usize;
                        let o = eval2(&self.packed[ia / 2], &act[ja].pre, &act[jb].pre);
                        store_lane(&o, 0, &mut rec[ia]);
                        store_lane(&o, 1, &mut rec[ia + 1]);
                        j += 2;
                    } else {
                        rest.push(ja as u32);
                        j += 1;
                    }
                }
                // (t1slow3b) pair `rest` lanes of one constant class (bitwise-equal `CoreP`) first:
                // such a pair evaluates with the class's splat, which is bit for bit
                // `CoreP::pack2` of the two lanes, so no per-pair packing. The lanes left over
                // (singletons, unmatched) pair in `rest` order as before. Re-pairing changes no
                // result: a lane's outputs do not depend on its pair partner or on a lone f64
                // evaluation.
                let mut pend = std::mem::take(&mut self.pend);
                let mut left = std::mem::take(&mut self.left);
                left.clear();
                for &ja in rest.iter() {
                    let ia = act[ja as usize].i as usize;
                    let c = self.class[ia];
                    if c == NO_CLASS {
                        left.push(ja);
                        continue;
                    }
                    let c = c as usize;
                    let jb = pend[c];
                    if jb == NO_CLASS {
                        pend[c] = ja;
                        continue;
                    }
                    pend[c] = NO_CLASS;
                    let (a, b) = (&act[jb as usize], &act[ja as usize]);
                    let o = eval2(&self.splat[c], &a.pre, &b.pre);
                    store_lane(&o, 0, &mut rec[a.i as usize]);
                    store_lane(&o, 1, &mut rec[b.i as usize]);
                }
                for &ja in rest.iter() {
                    let c = self.class[act[ja as usize].i as usize];
                    if c != NO_CLASS && pend[c as usize] == ja {
                        pend[c as usize] = NO_CLASS;
                        left.push(ja);
                    }
                }
                for w in left.chunks(2) {
                    if let [ja, jb] = *w {
                        let (ja, jb) = (ja as usize, jb as usize);
                        let (a, b) = (&act[ja], &act[jb]);
                        let (ia, ib) = (a.i as usize, b.i as usize);
                        let cp = CoreP::pack2(&lanes[ia].p.core, &lanes[ib].p.core);
                        let o = eval2(&cp, &a.pre, &b.pre);
                        store_lane(&o, 0, &mut rec[ia]);
                        store_lane(&o, 1, &mut rec[ib]);
                    } else {
                        let Act { pre: pr, i, .. } = act[w[0] as usize];
                        let i = i as usize;
                        rec[i] = core::eval::<f64>(
                            &lanes[i].p.core,
                            self.flags,
                            self.gmin,
                            charges,
                            pr.vbs,
                            pr.vgs,
                            pr.vds,
                        );
                    }
                }
                self.rest = rest;
                self.pend = pend;
                self.left = left;
                self.kern = kern;
            } else {
                // x86-64: the same plan over lane quadruples on AVX2 (`L4`): planned
                // quadruples (4k..4k+3), then quadruples of one constant class (`splat4`), a class's
                // remaining pair (`splat`), then the rest packed here by four, a last pair as `L2`
                // (an S1 pair from `packed`) and a last lane alone. A lane's
                // outputs are the same bits at every width and in every group.
                #[cfg(target_arch = "x86_64")]
                {
                    let mut rest = std::mem::take(&mut self.rest);
                    rest.clear();
                    let eval4 = |cp: &CoreP<L4>, p: [&Pre; 4]| {
                        core::eval::<L4>(
                            cp,
                            self.flags,
                            self.gmin,
                            charges,
                            L4::from_arr(p.map(|q| q.vbs)),
                            L4::from_arr(p.map(|q| q.vgs)),
                            L4::from_arr(p.map(|q| q.vds)),
                        )
                    };
                    let eval2 = |cp: &CoreP<L2>, pa: &Pre, pb: &Pre| {
                        core::eval::<L2>(
                            cp,
                            self.flags,
                            self.gmin,
                            charges,
                            L2::new(pa.vbs, pb.vbs),
                            L2::new(pa.vgs, pb.vgs),
                            L2::new(pa.vds, pb.vds),
                        )
                    };
                    let nk = kern.len();
                    let mut j = 0;
                    while j < nk {
                        let ja = kern[j] as usize;
                        let ia = act[ja].i as usize;
                        if j + 3 < nk
                            && ia % 4 == 0
                            && (1..4).all(|k| act[kern[j + k] as usize].i as usize == ia + k)
                        {
                            let js: [usize; 4] = std::array::from_fn(|k| kern[j + k] as usize);
                            let o = eval4(&self.packed4[ia / 4], js.map(|q| &act[q].pre));
                            for k in 0..4 {
                                store_lane(&o, k, &mut rec[ia + k]);
                            }
                            j += 4;
                        } else {
                            rest.push(ja as u32);
                            j += 1;
                        }
                    }
                    let mut pend4 = std::mem::take(&mut self.pend4);
                    let mut left = std::mem::take(&mut self.left);
                    left.clear();
                    for &ja in rest.iter() {
                        let c = self.class[act[ja as usize].i as usize];
                        if c == NO_CLASS {
                            left.push(ja);
                            continue;
                        }
                        let pc = &mut pend4[c as usize];
                        if pc.0 < 3 {
                            pc.1[pc.0 as usize] = ja;
                            pc.0 += 1;
                            continue;
                        }
                        pc.0 = 0;
                        let js = [pc.1[0], pc.1[1], pc.1[2], ja].map(|q| q as usize);
                        let o = eval4(&self.splat4[c as usize], js.map(|q| &act[q].pre));
                        for (k, &q) in js.iter().enumerate() {
                            store_lane(&o, k, &mut rec[act[q].i as usize]);
                        }
                    }
                    // a class's unmatched lanes (1 to 3): the first two as a pair with the class's
                    // `splat`, a third or a single one joins `left`; this clears the pending (every
                    // pending class meets its first pending lane in `rest`)
                    for &ja in rest.iter() {
                        let c = self.class[act[ja as usize].i as usize];
                        if c == NO_CLASS {
                            continue;
                        }
                        let pc = &mut pend4[c as usize];
                        if pc.0 == 0 || ja != pc.1[0] {
                            continue;
                        }
                        if pc.0 >= 2 {
                            let (qa, qb) = (pc.1[0] as usize, pc.1[1] as usize);
                            let o = eval2(&self.splat[c as usize], &act[qa].pre, &act[qb].pre);
                            store_lane(&o, 0, &mut rec[act[qa].i as usize]);
                            store_lane(&o, 1, &mut rec[act[qb].i as usize]);
                            if pc.0 == 3 {
                                left.push(pc.1[2]);
                            }
                        } else {
                            left.push(ja);
                        }
                        pc.0 = 0;
                    }
                    for w in left.chunks(4) {
                        let n = w.len();
                        let js: [usize; 4] = std::array::from_fn(|k| w[k.min(n - 1)] as usize);
                        let is = js.map(|q| act[q].i as usize);
                        let k0 = if n == 4 {
                            let cp = CoreP::pack4(is.map(|i| &lanes[i].p.core));
                            let o = eval4(&cp, js.map(|q| &act[q].pre));
                            for (k, &i) in is.iter().enumerate() {
                                store_lane(&o, k, &mut rec[i]);
                            }
                            4
                        } else if n >= 2 {
                            // an S1 pair (2k, 2k+1) reuses its packed constants (small groups,
                            // packing here cost xtal_pierce +5 % Ir)
                            let packed2;
                            let cp = if is[0] % 2 == 0 && is[1] == is[0] + 1 {
                                &self.packed[is[0] / 2]
                            } else {
                                packed2 = CoreP::pack2(&lanes[is[0]].p.core, &lanes[is[1]].p.core);
                                &packed2
                            };
                            let o = eval2(cp, &act[js[0]].pre, &act[js[1]].pre);
                            store_lane(&o, 0, &mut rec[is[0]]);
                            store_lane(&o, 1, &mut rec[is[1]]);
                            2
                        } else {
                            0
                        };
                        for k in k0..n {
                            let (pr, i) = (act[js[k]].pre, is[k]);
                            rec[i] = core::eval::<f64>(
                                &lanes[i].p.core,
                                self.flags,
                                self.gmin,
                                charges,
                                pr.vbs,
                                pr.vgs,
                                pr.vds,
                            );
                        }
                    }
                    self.rest = rest;
                    self.pend4 = pend4;
                    self.left = left;
                    self.kern = kern;
                }
            }
            // (3) finish in lane order
            for a in act.iter_mut() {
                let (i, byp) = (a.i as usize, a.byp);
                let (l, o) = (&mut lanes[i], &rec[i]);
                let actual = a.pre;
                if byp && l.fin_gen == sgen && !self.shadow {
                    n_byp += 1;
                    aged(l);
                    l.repeat(cx, st, &a.pre, float & !keep, o);
                    if lat_k > 0.0 && !l.noncon && !l.convfail {
                        l.lat_enter(self, o);
                    }
                    if l.wr_ok {
                        l.write_dec(dec);
                    } else {
                        l.write(out, dec);
                        l.wr_ok = true;
                    }
                    status.noncon += l.noncon as u32;
                    status.convfail += l.convfail as u32;
                    continue;
                }
                if byp {
                    l.bypass_pre(&mut a.pre);
                    n_byp += 1;
                    aged(l);
                } else {
                    // the kernel wrote the lane's record in (2)
                    l.byp_cj_ok = false;
                    l.fc_ok = false;
                }
                if !byp && keep {
                    n_eval += 1;
                    l.byp_v = [a.pre.vbs, a.pre.vgs, a.pre.vds];
                    l.byp_have = true;
                    l.byp_gen = sgen;
                }
                let rhs_only = l.finish(self, cx, st, &a.pre, o, true);
                l.fin_gen = sgen;
                if keep {
                    l.keep_q(st);
                }
                if byp && self.shadow {
                    n_masked += l.shadow_masked(self, cx, st, &a.pre, &actual, charges) as u64;
                }
                if byp {
                    l.byp_charges(cx, st, &actual, o);
                    if lat_k > 0.0 && !l.noncon && !l.convfail {
                        l.lat_enter(self, o);
                    }
                }
                if !l.record(st, float, keep, ep) && err.is_none() {
                    err = Some(EvalError {
                        inst: l.inst,
                        what: "BSIM3 stamp not finite",
                    });
                }
                if rhs_only && l.wr_ok {
                    l.write_rhs(out, dec);
                } else {
                    l.write(out, dec);
                    l.wr_ok = true;
                }
                status.noncon += l.noncon as u32;
                status.convfail += l.convfail as u32;
            }
            self.act = act;
        }
        self.lanes = lanes;
        self.rec = rec;
        self.n_byp += n_byp;
        self.n_eval += n_eval;
        self.n_masked += n_masked;
        self.n_aged += n_aged;
        self.max_age = self.max_age.max(max_age);
        self.n_lat += nl;
        self.n_wake += n_wake;
        self.n_ref += n_ref;
        self.n_lsamp += n_lsamp;
        self.n_lmask += n_lmask;
        match err {
            Some(e) => {
                self.key_valid = false;
                for l in &mut self.lanes {
                    l.byp_have = false;
                    l.fin_gen = 0;
                    l.lat = false;
                }
                Err(e)
            }
            None => Ok(status),
        }
    }

    // FSSPEC-2 S1: no residual rule (neither `consistency` nor `lin_check`).
    // A rule must cover every nonlinearity (drain current, both junctions, substrate current
    // and the capMod charges); a drain-current-only test would accept x1 with unchecked
    // junction/charge residuals. Without a rule the core switches S1 off for the analysis
    // (`RunStats::lda_off`); S2/S3 are unaffected.

    fn ac_support(&self) -> AcSupport {
        AcSupport::Static
    }

    /// G: the DC load at the OP as prefilled (LTspice keeps the junction gmin in AC, probe
    /// bsim3_cv*: Re(Id) = 1e-12 S in cutoff). C: the charge Jacobian at the OP's last load
    /// (`charge_jac` with ag0 = 1), into the same ITER cells as the transient's `ag0*C`.
    fn ac_load(
        &mut self,
        _cx: &AcCx,
        _x: &[f64],
        st: &mut States,
        ac: &mut AcStamp,
    ) -> Result<(), EvalError> {
        for l in &mut self.lanes {
            let s = l.st as usize;
            let s0 = &st.s0[s..s + N_STATES];
            let o = core::eval::<f64>(
                &l.p.core, self.flags, self.gmin, true, s0[S_VBS], s0[S_VGS], s0[S_VDS],
            );
            let [ggg, ggd, ggs, gdg, gdd, gds, gsg, gsd, gss, gbg, gbd, gbs] =
                charge_jac(&o, o.mode > 0.0, l.p.cgbo, 1.0);
            let m = l.p.m;
            let mut c = [[0.0f64; 4]; 4];
            c[G] = [ggd, ggg, ggs, -(ggg + ggd + ggs)];
            c[DP] = [gdd, gdg, gds, -(gdg + gdd + gds)];
            c[SP] = [gsd, gsg, gss, -(gsg + gsd + gss)];
            c[B] = [gbd, gbg, gbs, -(gbg + gbd + gbs)];
            let cc = ac.c(Class::Iter);
            for r in 0..4 {
                for k in 0..4 {
                    let v = m * c[r][k];
                    if !v.is_finite() {
                        return Err(EvalError {
                            inst: l.inst,
                            what: "BSIM3 AC capacitance not finite",
                        });
                    }
                    cc[l.cells[r * 4 + k] as usize] = v;
                    l.acm[0][r][k] = l.stamp[r * 4 + k];
                    l.acm[1][r][k] = v;
                }
            }
        }
        Ok(())
    }

    /// Id, Ig, Ib, Is: the currents into terminals d, g, b, s (`crate::mosprobe`).
    fn ac_probe(&self, k: usize) -> AcProbe {
        self.lanes[k / 4].acp[k % 4]
    }

    /// A terminal that shares its node with another terminal: its row of the device's
    /// small-signal stamp (the DC stamp at the OP and the charge Jacobian).
    fn ac_probe_row(&self, k: usize, sink: &mut dyn FnMut(UnknownId, f64, f64)) {
        let l = &self.lanes[k / 4];
        crate::mosprobe::ac_row(l.u, &l.acm[0], &l.acm[1], k % 4, sink);
    }

    fn current_probes(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        for l in &self.lanes {
            for n in crate::mosprobe::NAMES {
                sink(l.inst, n);
            }
        }
    }

    /// Terminal currents (into the terminal) of the last load: channel, substrate, junction
    /// and charge currents, times M; states in row order d', g, s', b. A `.op`/`.dc` point
    /// (phase DCOP) reports them at the returned solution `x` instead where `x`'s voltages
    /// differ bitwise from the last load's ([`Lane::dc_currents_at`], as
    /// for MOS1/diodes: LTspice 17.2.4 reports the currents at the final point, probe
    /// tests/decks/core/opcur_b3_op.net KCL 1.2e-13 A with the same V(x) bits, while the last
    /// load's value was one Newton iterate stale, 4.7e-7 A of 1.1 A).
    fn currents(&self, x: &[f64], st: &States, out: &mut [f64]) {
        let dcop = self.phase == Phase::DcOp;
        for (k, l) in self.lanes.iter().enumerate() {
            let s = l.st as usize;
            let at = if dcop {
                l.dc_currents_at(self, x, st)
            } else {
                None
            };
            for (o, r) in out[4 * k..4 * k + 4].iter_mut().zip(crate::mosprobe::ROW) {
                *o = match &at {
                    Some(i) => i[r],
                    None => st.s0[s + S_ID + r],
                };
            }
        }
    }

    /// The group-scoped state of a chunk ([`Bsim3Group::chunk`]). The latent loads of
    /// this load are shadow-sampled here, in lane order from the group index of the chunks
    /// before (`IDX`) on, exactly as the unsplit group samples them in its load; then the
    /// counts are summed (`MAX_AGE`: maximum).
    fn chunk_sync(&mut self, x: &[f64], a: &mut crate::api::ChunkAcc) {
        let n0 = self.fam[acc::LAT] + a[acc::IDX];
        let (mut ns, mut nm) = (0u64, 0u64);
        for (k, &(i, sn)) in self.lat_pend.iter().enumerate() {
            if !lat_sample(n0 + k as u64, self.shadow) {
                continue;
            }
            let l = &self.lanes[i as usize];
            let v = l.raw(x);
            let st_out = match self.lat_snap.get(sn as usize) {
                Some(o) => o,
                None => &l.st_out,
            };
            ns += 1;
            nm += l.lat_masked_at(self, st_out, &v) as u64;
        }
        self.n_lsamp += ns;
        self.n_lmask += nm;
        a[acc::IDX] += self.lat_pend.len() as u64;
        self.lat_pend.clear();
        self.lat_snap.clear();
        let t = self.totals();
        for k in acc::LAT..acc::N {
            a[k] = if k == acc::MAX_AGE {
                a[k].max(t[k])
            } else {
                a[k].saturating_add(t[k])
            };
        }
    }

    fn chunk_publish(&mut self, a: &crate::api::ChunkAcc, first: bool) {
        self.fam.copy_from_slice(&a[..acc::N]);
        self.chunk_first = first;
    }

    fn diagnostics(&self, sink: &mut dyn FnMut(&Diagnostic)) {
        for l in &self.lanes {
            if l.p.warn_pd {
                sink(&Diagnostic {
                    inst: l.inst,
                    key: "lt:model:BSIM3:warn:pd",
                    count: 1,
                    message: "Pd is less than W (LTspice warning)",
                });
            }
        }
        // ignored model keys (params::IGNORED): once per model, on its first lane
        let mut seen: Vec<u32> = Vec::new();
        for l in self.lanes.iter().filter(|l| l.p.ignored > 0) {
            if !seen.contains(&l.p.model) {
                seen.push(l.p.model);
                sink(&Diagnostic {
                    inst: l.inst,
                    key: "lt:model:BSIM3:warn:ignored",
                    count: u64::from(l.p.ignored),
                    message: "BSIM3 model parameters ignored (as LTspice: \"Ignoring BSIM parameter\" / \"Unrecognized parameter\")",
                });
            }
        }
        // Dtoxcv on capMod 3 (result-neutral notice of the residual): once per model
        let mut seen: Vec<u32> = Vec::new();
        for l in self.lanes.iter().filter(|l| l.p.dtoxcv3) {
            if !seen.contains(&l.p.model) {
                seen.push(l.p.model);
                sink(&Diagnostic {
                    inst: l.inst,
                    key: "lt:model:BSIM3:warn:dtoxcv",
                    count: 1,
                    message: "BSIM3 dtoxcv with capMod 3: inversion Cgs/Cbs within ~0.4 %, Cgb within ~2.4 % of LTspice 17.2.4 (probe bsim3_cap3)",
                });
            }
        }
        // A chunk reports the group's totals, from its first chunk only
        if self.chunk && !self.chunk_first {
            return;
        }
        let t = if self.chunk { self.fam } else { self.totals() };
        // bypass counts: only when bypass was on
        if let Some(l) = self
            .lanes
            .first()
            .filter(|_| t[acc::BYP] + t[acc::EVAL] > 0)
        {
            for (key, count, message) in [
                (
                    "fs:bypass:BSIM3:bypassed",
                    t[acc::BYP],
                    "BSIM3 lane loads bypassed",
                ),
                (
                    "fs:bypass:BSIM3:evaluated",
                    t[acc::EVAL],
                    "BSIM3 lane kernel evaluations",
                ),
                (
                    "fs:bypass:BSIM3:masked",
                    t[acc::MASKED],
                    "bypassed loads off the true currents (shadow)",
                ),
                (
                    "fs:bypass:BSIM3:aged",
                    t[acc::AGED],
                    "bypassed loads on a record of an earlier step generation",
                ),
                (
                    "fs:bypass:BSIM3:max_age",
                    t[acc::MAX_AGE],
                    "largest record age of a bypass, in step generations",
                ),
            ] {
                sink(&Diagnostic {
                    inst: l.inst,
                    key,
                    count,
                    message,
                });
            }
        }
        // LAT-1 counts: only when a lane was ever latent
        if let Some(l) = self
            .lanes
            .first()
            .filter(|_| t[acc::LAT] + t[acc::WAKE] > 0)
        {
            for (key, count, message) in [
                (
                    "fs:latent:BSIM3:loads",
                    t[acc::LAT],
                    "BSIM3 latent lane loads",
                ),
                (
                    "fs:latent:BSIM3:wakes",
                    t[acc::WAKE],
                    "latent lanes woken (wake test failed or load not eligible)",
                ),
                (
                    "fs:latent:BSIM3:refreshes",
                    t[acc::REF],
                    "latent loads in a new step generation (finish at the record)",
                ),
                (
                    "fs:latent:BSIM3:samples",
                    t[acc::LSAMP],
                    "latent loads shadow-checked against the true currents",
                ),
                (
                    "fs:latent:BSIM3:masked",
                    t[acc::LMASK],
                    "shadow-checked latent loads off the true currents",
                ),
                (
                    "fs:latent:BSIM3:tripped",
                    self.lat_off as u64,
                    "masked guard: latent lanes off for the rest of the run",
                ),
                (
                    "fs:latent:BSIM3:trip_at",
                    self.lat_trip,
                    "latent loads before the masked guard tripped",
                ),
            ] {
                sink(&Diagnostic {
                    inst: l.inst,
                    key,
                    count,
                    message,
                });
            }
        }
    }
}

pub struct Bsim3;

impl DeviceKind for Bsim3 {
    fn key(&self) -> &'static str {
        "lt:model:BSIM3"
    }
    fn handles(&self, ir: &fs_ir::Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::Bsim3
    }
    fn group_key(&self, ir: &fs_ir::Circuit, inst: InstId) -> u64 {
        match params::flags_of(ir, inst) {
            Some(f) => 1 + f.capmod as u64 + 16 * f.mobmod as u64 + 256 * f.xpart as u64,
            None => 0,
        }
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let run = *cx.run();
        let mut lanes = Vec::with_capacity(insts.len());
        let mut flags = None;
        // one resolve per distinct instance key ([`params::resolve_key`]); a failing resolve
        // is never cached, so its decline names the instance it is about
        let mut memo: std::collections::HashMap<Vec<u64>, B3Inst> = Default::default();
        for &i in insts {
            let key = params::resolve_key(cx.circuit(), i);
            let p = match key.as_ref().and_then(|k| memo.get(k)) {
                Some(p) => p.clone(),
                None => {
                    let p = params::resolve(cx.circuit(), i, run.temp, run.tnom)?;
                    if let Some(k) = key {
                        memo.insert(k, p.clone());
                    }
                    p
                }
            };
            if *flags.get_or_insert(p.flags) != p.flags {
                return Err(Decline::new(
                    "core:group:BSIM3",
                    Some(i),
                    "mixed BSIM3 group",
                ));
            }
            let [d, gn, s, b] = {
                let t = &cx.circuit().instances[i as usize].terminals;
                [t[0], t[1], t[2], t[3]]
            };
            let dp = if p.gdrain != 0.0 {
                cx.internal(i, "d'", UnknownKind::Internal)
            } else {
                d
            };
            let sp = if p.gsource != 0.0 {
                cx.internal(i, "s'", UnknownKind::Internal)
            } else {
                s
            };
            let mut rcells = [DISCARD; 8];
            if p.gdrain != 0.0 {
                rcells[0] = cx.matrix(i, d, d, Class::Const);
                rcells[1] = cx.matrix(i, d, dp, Class::Const);
                rcells[2] = cx.matrix(i, dp, d, Class::Const);
                rcells[3] = cx.matrix(i, dp, dp, Class::Const);
            }
            if p.gsource != 0.0 {
                rcells[4] = cx.matrix(i, s, s, Class::Const);
                rcells[5] = cx.matrix(i, s, sp, Class::Const);
                rcells[6] = cx.matrix(i, sp, s, Class::Const);
                rcells[7] = cx.matrix(i, sp, sp, Class::Const);
            }
            let u = [dp, gn, sp, b];
            let mut cells = [DISCARD; 20];
            for r in 0..4 {
                for c in 0..4 {
                    cells[r * 4 + c] = cx.matrix(i, u[r], u[c], Class::Iter);
                }
            }
            for r in 0..4 {
                cells[16 + r] = cx.rhs(i, u[r], Class::Iter);
            }
            let acp = crate::mosprobe::ac_forms([d, gn, s, b]);
            let st = cx.states(i, N_STATES as u32);
            // LTE on the bulk, gate and drain charges (b3trunc.c)
            cx.charge(i, st + S_QB as u32, st + S_CQB as u32);
            cx.charge(i, st + S_QG as u32, st + S_CQG as u32);
            cx.charge(i, st + S_QD as u32, st + S_CQD as u32);
            // the model is smooth across the mode change: crossing-only decision on vds
            let dec = cx.crossing(i);
            lanes.push(Lane {
                inst: i,
                typ: p.typ,
                m: p.m,
                cgbo: p.cgbo,
                off: p.off,
                p: Box::new(p),
                u,
                st,
                dec,
                rcells,
                cells,
                acp,
                acm: Box::new([[[0.0; 4]; 4]; 2]),
                last_in: [0; 4 + N_STATES],
                have_last: false,
                out_fin: false,
                st_out: [0.0; N_STATES],
                s0_ep: 0,
                stamp: [0.0; 20],
                noncon: false,
                convfail: false,
                cross: 0.0,
                byp_v: [0.0; 3],
                byp_have: false,
                byp_gen: 0,
                fin_gen: 0,
                fin_q: [0.0; 6],
                fin_i: [0.0; 4],
                byp_cj: [0.0; 12],
                byp_cj_ok: false,
                fc_ok: false,
                fc_ag0: 0,
                fc_v: [0; 3],
                fc_q: [0.0; 3],
                fc_gc: [0.0; 12],
                fc_ce: [0.0; 3],
                fc_a: [0.0; 16],
                fc_av: [0.0; 4],
                wr_ok: false,
                lat: false,
                lat_gsum: 0.0,
                lat_itol: 0.0,
            });
        }
        let n = lanes.len();
        let (class, rep) = const_classes(&lanes);
        let packed = lanes
            .chunks_exact(2)
            .map(|w| CoreP::pack2(&w[0].p.core, &w[1].p.core))
            .collect();
        let splat = rep
            .iter()
            .map(|&k| CoreP::pack2(&lanes[k].p.core, &lanes[k].p.core))
            .collect();
        let pend = vec![NO_CLASS; rep.len()];
        #[cfg(target_arch = "x86_64")]
        let (packed4, splat4, pend4) = (
            lanes
                .chunks_exact(4)
                .map(|w| CoreP::pack4([&w[0].p.core, &w[1].p.core, &w[2].p.core, &w[3].p.core]))
                .collect(),
            rep.iter()
                .map(|&k| CoreP::pack4([&lanes[k].p.core; 4]))
                .collect(),
            vec![(0u8, [0u32; 3]); rep.len()],
        );
        Ok(Some(Box::new(Bsim3Group {
            class,
            splat,
            pend,
            #[cfg(target_arch = "x86_64")]
            packed4,
            #[cfg(target_arch = "x86_64")]
            splat4,
            #[cfg(target_arch = "x86_64")]
            pend4,
            left: Vec::new(),
            packed,
            rec: vec![CoreOut::default(); n],
            lanes,
            // `fs_fastexp` is a run switch: the same for every group of the run
            flags: Flags {
                fastexp: run.fastexp,
                ..flags.unwrap_or(Flags {
                    capmod: 3,
                    mobmod: 1,
                    xpart: 0,
                    vgdp: VGDP,
                    fastexp: false,
                })
            },
            phase: Phase::Tran,
            key: [0; 9],
            key_valid: false,
            gmin: run.gmin,
            reltol: run.reltol,
            abstol: run.abstol,
            act: Vec::with_capacity(n),
            vntol: run.vntol,
            kern: Vec::with_capacity(n),
            n_byp: 0,
            n_eval: 0,
            step_gen: 1,
            ep: 1,
            shadow: std::env::var_os("FASTSPICE_BYPASS_SHADOW").is_some(),
            n_aged: 0,
            max_age: 0,
            n_masked: 0,
            rest: Vec::with_capacity(n),
            n_lat: 0,
            n_wake: 0,
            n_ref: 0,
            n_lsamp: 0,
            n_lmask: 0,
            lat_off: false,
            lat_trip: 0,
            chunk: cx.group_insts().is_some_and(|g| g > insts.len()),
            chunk_first: false,
            fam: [0; acc::N],
            lat_pend: Vec::new(),
            lat_snap: Vec::new(),
        })))
    }
}

/// For tests and tools: the kernel at type-frame voltages (no limiting).
pub fn kernel(p: &B3Inst, gmin: f64, charges: bool, vgs: f64, vds: f64, vbs: f64) -> CoreOut<f64> {
    core::eval::<f64>(&p.core, p.flags, gmin, charges, vbs, vgs, vds)
}
