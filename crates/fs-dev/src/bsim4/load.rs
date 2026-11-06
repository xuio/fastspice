//! BSIM4 4.6.1 DC/transient load of one instance: b4ld.c `BSIM4load` + `BSIM4polyDepletion`, the state offsets, the `Host` interface and the matrix pointer table (b4set.c TSTALLOC).
//!
//! Derived from the UC Berkeley BSIM4.6.1 model code (BSIM461.zip: b4set.c, b4temp.c, b4ld.c,
//! b4check.c, b4geo.c, b4cvtest.c, bsim4def.h; authors W. Liu, X. Xi, M. Dunga, W. Yang,
//! A. Niknejad, C. Hu; Project Director Prof. Chenming Hu), transcribed to Rust.
//! Developed by the UC Berkeley BSIM Research Group. The BSIM4 code carries this notice:
//!
//!   Copyright 2006 Regents of the University of California. All rights reserved.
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
//!   available to others. (B4TERMS_OF_USE, Chenming Hu and Jane Xuemei Xi, April 2003)

#![allow(unused_parens)]

use super::defs::{Inst, Model, Size};
use super::math::{exp, fabs, log, max_, sqrt};
use crate::diode::{BOLTZ, CHARGE, CTOK};

// b4ld.c #defines
const MAX_EXP: f64 = 5.834617425e14;
const MIN_EXP: f64 = 1.713908431e-15;
/// `log(1.0 + MIN_EXP)` (1.0 + MIN_EXP rounds to 1 + 2^-49; the correctly rounded log is
/// 2^-49 - 2^-99), a constant the C evaluates on every load in six places (bsim4eval2; the test
/// `log_1p_min_exp_is_the_runtime_value` pins it to the bits of the runtime `log`).
pub(super) const LOG_1P_MIN_EXP: f64 = 1.7763568394002489e-15;
const EXP_THRESHOLD: f64 = 34.0;
const EPS0: f64 = 8.85418e-12;
const EPSSI: f64 = 1.03594e-10;
#[allow(non_upper_case_globals)]
const Charge_q: f64 = 1.60219e-19;
const DELTA_1: f64 = 0.02;
#[allow(dead_code)]
const DELTA_2: f64 = 0.02;
const DELTA_3: f64 = 0.02;
const DELTA_4: f64 = 0.02;
const MM: f64 = 3.0;

/// SPICE3 `CONSTvt0` = `CONSTboltz * (27 + CONSTCtoK) / CHARGE` (the junction-limiting thermal
/// voltage at 27 C), with the crate's CODATA 1998 constants (see `crate::diode`).
const CONSTVT0: f64 = BOLTZ * (27.0 + CTOK) / CHARGE;

/// `#ifndef NEWCONV` in b4ld.c: the current-based convergence test inside the load is compiled
/// in (SPICE3 does not define NEWCONV).
const NEWCONV: bool = false;

// State vector offsets (bsim4def.h `BSIM4<x> BSIM4states + k`).
pub const S_VBD: usize = 0;
pub const S_VBS: usize = 1;
pub const S_VGS: usize = 2;
pub const S_VDS: usize = 3;
pub const S_VDBS: usize = 4;
pub const S_VDBD: usize = 5;
pub const S_VSBS: usize = 6;
pub const S_VGES: usize = 7;
pub const S_VGMS: usize = 8;
pub const S_VSES: usize = 9;
pub const S_VDES: usize = 10;
pub const S_QB: usize = 11;
pub const S_CQB: usize = 12;
pub const S_QG: usize = 13;
pub const S_CQG: usize = 14;
pub const S_QD: usize = 15;
pub const S_CQD: usize = 16;
pub const S_QGMID: usize = 17;
pub const S_CQGMID: usize = 18;
pub const S_QBS: usize = 19;
pub const S_CQBS: usize = 20;
pub const S_QBD: usize = 21;
pub const S_CQBD: usize = 22;
pub const S_QCHEQ: usize = 23;
pub const S_CQCHEQ: usize = 24;
pub const S_QCDUMP: usize = 25;
pub const S_CQCDUMP: usize = 26;
pub const S_QDEF: usize = 27;
pub const S_QS: usize = 28;
/// `BSIM4numStates`.
pub const S_NUM: usize = 29;

// CKTmode bits (SPICE3 cktdefs.h values).
pub const MODETRAN: u32 = 0x1;
pub const MODEAC: u32 = 0x2;
pub const MODEDCOP: u32 = 0x10;
pub const MODETRANOP: u32 = 0x20;
pub const MODEDCTRANCURVE: u32 = 0x40;
pub const MODEINITFLOAT: u32 = 0x100;
pub const MODEINITJCT: u32 = 0x200;
pub const MODEINITFIX: u32 = 0x400;
pub const MODEINITSMSIG: u32 = 0x800;
pub const MODEINITTRAN: u32 = 0x1000;
pub const MODEINITPRED: u32 = 0x2000;
pub const MODEUIC: u32 = 0x10000;

/// What `BSIM4load` reads from and writes to the circuit (`CKTcircuit`), for one instance.
pub trait Host {
    /// `CKTmode` bits (`MODE*` consts above).
    fn mode(&self) -> u32;
    fn gmin(&self) -> f64;
    fn reltol(&self) -> f64;
    fn abstol(&self) -> f64;
    fn volttol(&self) -> f64;
    /// `CKTtemp` (Kelvin).
    fn temp(&self) -> f64;
    /// `CKTdelta`.
    fn delta(&self) -> f64;
    /// `CKTdeltaOld[1]`.
    fn delta_old1(&self) -> f64;
    /// `CKTag[0]`.
    fn ag0(&self) -> f64;
    /// `CKTbypass`.
    fn bypass(&self) -> bool;
    /// `*(CKTrhsOld + node)`; node 0 (ground) = 0.0.
    fn v(&self, node: f64) -> f64;
    /// This instance's `CKTstate0` block (`S_*` offsets, `S_NUM` long).
    fn s0(&mut self) -> &mut [f64];
    fn s1(&self) -> &[f64];
    /// `CKTstate1` written: the load copies charges/currents state0 -> state1 under
    /// MODEINITTRAN (as the C does).
    fn s1_mut(&mut self) -> &mut [f64];
    fn s2(&self) -> &[f64];
    /// `NIintegrate(ckt, &geq, &ceq, cap, q)`: returns (geq, ceq) and writes `s0[q + 1]`.
    fn integrate(&mut self, q: usize, cap: f64) -> (f64, f64);
    /// `*(here->BSIM4<p>Ptr) += v` (`-=` is `stamp(p, -v)`). Pointers whose row or column node
    /// is 0 are SPICE's trash can: the host discards them.
    fn stamp(&mut self, p: Ptr, v: f64);
    /// `*(CKTrhs + node) += v`; node 0 discarded.
    fn rhs(&mut self, node: f64, v: f64);
    /// `CKTnoncon++`.
    fn noncon(&mut self);
}

/// The matrix elements of one instance: `BSIM4<x>Ptr` of b4set.c / b4ld.c / b4acld.c.
/// b4set.c allocates GE*/GM*/*ge/*gm only for rgateMod != 0, DB*/SB*/B*/*db/*sb/*b only for
/// rbodyMod 1|2, D*/S* to internal nodes (Dgp, Dsp, Dbp, Sdp, Sgp, Sbp) only for rdsMod != 0;
/// Q*/*q always (qNode = 0 without trnqsMod: trash can).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ptr {
    DPbp,
    GPbp,
    SPbp,
    BPdp,
    BPgp,
    BPsp,
    BPbp,
    Dd,
    GPgp,
    Ss,
    DPdp,
    SPsp,
    Ddp,
    GPdp,
    GPsp,
    Ssp,
    DPsp,
    DPd,
    DPgp,
    SPgp,
    SPs,
    SPdp,
    Qq,
    Qbp,
    Qdp,
    Qsp,
    Qgp,
    DPq,
    SPq,
    GPq,
    GEge,
    GEgp,
    GPge,
    GEdp,
    GEsp,
    GEbp,
    GMdp,
    GMgp,
    GMgm,
    GMge,
    GMsp,
    GMbp,
    DPgm,
    GPgm,
    GEgm,
    SPgm,
    BPgm,
    DPdb,
    SPsb,
    DBdp,
    DBdb,
    DBbp,
    DBb,
    BPdb,
    BPb,
    BPsb,
    SBsp,
    SBbp,
    SBb,
    SBsb,
    Bdb,
    Bbp,
    Bsb,
    Bb,
    Dgp,
    Dsp,
    Dbp,
    Sdp,
    Sgp,
    Sbp,
}

/// Every `Ptr`, in b4set.c TSTALLOC order.
pub const PTR_ALL: &[Ptr] = &[
    Ptr::DPbp,
    Ptr::GPbp,
    Ptr::SPbp,
    Ptr::BPdp,
    Ptr::BPgp,
    Ptr::BPsp,
    Ptr::BPbp,
    Ptr::Dd,
    Ptr::GPgp,
    Ptr::Ss,
    Ptr::DPdp,
    Ptr::SPsp,
    Ptr::Ddp,
    Ptr::GPdp,
    Ptr::GPsp,
    Ptr::Ssp,
    Ptr::DPsp,
    Ptr::DPd,
    Ptr::DPgp,
    Ptr::SPgp,
    Ptr::SPs,
    Ptr::SPdp,
    Ptr::Qq,
    Ptr::Qbp,
    Ptr::Qdp,
    Ptr::Qsp,
    Ptr::Qgp,
    Ptr::DPq,
    Ptr::SPq,
    Ptr::GPq,
    Ptr::GEge,
    Ptr::GEgp,
    Ptr::GPge,
    Ptr::GEdp,
    Ptr::GEsp,
    Ptr::GEbp,
    Ptr::GMdp,
    Ptr::GMgp,
    Ptr::GMgm,
    Ptr::GMge,
    Ptr::GMsp,
    Ptr::GMbp,
    Ptr::DPgm,
    Ptr::GPgm,
    Ptr::GEgm,
    Ptr::SPgm,
    Ptr::BPgm,
    Ptr::DPdb,
    Ptr::SPsb,
    Ptr::DBdp,
    Ptr::DBdb,
    Ptr::DBbp,
    Ptr::DBb,
    Ptr::BPdb,
    Ptr::BPb,
    Ptr::BPsb,
    Ptr::SBsp,
    Ptr::SBbp,
    Ptr::SBb,
    Ptr::SBsb,
    Ptr::Bdb,
    Ptr::Bbp,
    Ptr::Bsb,
    Ptr::Bb,
    Ptr::Dgp,
    Ptr::Dsp,
    Ptr::Dbp,
    Ptr::Sdp,
    Ptr::Sgp,
    Ptr::Sbp,
];

/// (row node, column node) of a pointer (b4set.c TSTALLOC).
pub fn ptr_nodes(p: Ptr, h: &Inst) -> (f64, f64) {
    match p {
        Ptr::DPbp => (h.dnodeprime, h.bnodeprime),
        Ptr::GPbp => (h.gnodeprime, h.bnodeprime),
        Ptr::SPbp => (h.snodeprime, h.bnodeprime),
        Ptr::BPdp => (h.bnodeprime, h.dnodeprime),
        Ptr::BPgp => (h.bnodeprime, h.gnodeprime),
        Ptr::BPsp => (h.bnodeprime, h.snodeprime),
        Ptr::BPbp => (h.bnodeprime, h.bnodeprime),
        Ptr::Dd => (h.dnode, h.dnode),
        Ptr::GPgp => (h.gnodeprime, h.gnodeprime),
        Ptr::Ss => (h.snode, h.snode),
        Ptr::DPdp => (h.dnodeprime, h.dnodeprime),
        Ptr::SPsp => (h.snodeprime, h.snodeprime),
        Ptr::Ddp => (h.dnode, h.dnodeprime),
        Ptr::GPdp => (h.gnodeprime, h.dnodeprime),
        Ptr::GPsp => (h.gnodeprime, h.snodeprime),
        Ptr::Ssp => (h.snode, h.snodeprime),
        Ptr::DPsp => (h.dnodeprime, h.snodeprime),
        Ptr::DPd => (h.dnodeprime, h.dnode),
        Ptr::DPgp => (h.dnodeprime, h.gnodeprime),
        Ptr::SPgp => (h.snodeprime, h.gnodeprime),
        Ptr::SPs => (h.snodeprime, h.snode),
        Ptr::SPdp => (h.snodeprime, h.dnodeprime),
        Ptr::Qq => (h.qnode, h.qnode),
        Ptr::Qbp => (h.qnode, h.bnodeprime),
        Ptr::Qdp => (h.qnode, h.dnodeprime),
        Ptr::Qsp => (h.qnode, h.snodeprime),
        Ptr::Qgp => (h.qnode, h.gnodeprime),
        Ptr::DPq => (h.dnodeprime, h.qnode),
        Ptr::SPq => (h.snodeprime, h.qnode),
        Ptr::GPq => (h.gnodeprime, h.qnode),
        Ptr::GEge => (h.gnodeext, h.gnodeext),
        Ptr::GEgp => (h.gnodeext, h.gnodeprime),
        Ptr::GPge => (h.gnodeprime, h.gnodeext),
        Ptr::GEdp => (h.gnodeext, h.dnodeprime),
        Ptr::GEsp => (h.gnodeext, h.snodeprime),
        Ptr::GEbp => (h.gnodeext, h.bnodeprime),
        Ptr::GMdp => (h.gnodemid, h.dnodeprime),
        Ptr::GMgp => (h.gnodemid, h.gnodeprime),
        Ptr::GMgm => (h.gnodemid, h.gnodemid),
        Ptr::GMge => (h.gnodemid, h.gnodeext),
        Ptr::GMsp => (h.gnodemid, h.snodeprime),
        Ptr::GMbp => (h.gnodemid, h.bnodeprime),
        Ptr::DPgm => (h.dnodeprime, h.gnodemid),
        Ptr::GPgm => (h.gnodeprime, h.gnodemid),
        Ptr::GEgm => (h.gnodeext, h.gnodemid),
        Ptr::SPgm => (h.snodeprime, h.gnodemid),
        Ptr::BPgm => (h.bnodeprime, h.gnodemid),
        Ptr::DPdb => (h.dnodeprime, h.dbnode),
        Ptr::SPsb => (h.snodeprime, h.sbnode),
        Ptr::DBdp => (h.dbnode, h.dnodeprime),
        Ptr::DBdb => (h.dbnode, h.dbnode),
        Ptr::DBbp => (h.dbnode, h.bnodeprime),
        Ptr::DBb => (h.dbnode, h.bnode),
        Ptr::BPdb => (h.bnodeprime, h.dbnode),
        Ptr::BPb => (h.bnodeprime, h.bnode),
        Ptr::BPsb => (h.bnodeprime, h.sbnode),
        Ptr::SBsp => (h.sbnode, h.snodeprime),
        Ptr::SBbp => (h.sbnode, h.bnodeprime),
        Ptr::SBb => (h.sbnode, h.bnode),
        Ptr::SBsb => (h.sbnode, h.sbnode),
        Ptr::Bdb => (h.bnode, h.dbnode),
        Ptr::Bbp => (h.bnode, h.bnodeprime),
        Ptr::Bsb => (h.bnode, h.sbnode),
        Ptr::Bb => (h.bnode, h.bnode),
        Ptr::Dgp => (h.dnode, h.gnodeprime),
        Ptr::Dsp => (h.dnode, h.snodeprime),
        Ptr::Dbp => (h.dnode, h.bnodeprime),
        Ptr::Sdp => (h.snode, h.dnodeprime),
        Ptr::Sgp => (h.snode, h.gnodeprime),
        Ptr::Sbp => (h.snode, h.bnodeprime),
    }
}

/// b4ld.c `DEXP(A, B, C)`: limited exponential `B = exp(A)` and its derivative `C`.
#[inline(always)]
fn dexp(a: f64, b: &mut f64, c: &mut f64) {
    if a > EXP_THRESHOLD {
        *b = MAX_EXP * (1.0 + (a) - EXP_THRESHOLD);
        *c = MAX_EXP;
    } else if a < -EXP_THRESHOLD {
        *b = MIN_EXP;
        *c = 0.0;
    } else {
        *b = exp(a);
        *c = *b;
    }
}

/// TAT skip guard (see the TAT block in `load`): every vts* and Nvtmr* in [1e-6, 1e6] and
/// |vbs_jct|, |vbd_jct| <= 1e6 (NaN fails every test), so all TAT exponent arguments stay below
/// ~1e15 and all T*/dT* values below ~1e51: finite.
#[inline(always)]
fn tat_finite(vts: [f64; 6], nvtm: [f64; 6], vbs_jct: f64, vbd_jct: f64) -> bool {
    let inr = |x: f64| (1.0e-6..=1.0e6).contains(&x);
    vts.iter().all(|&x| inr(x))
        && nvtm.iter().all(|&x| inr(x))
        && vbs_jct.abs() <= 1.0e6
        && vbd_jct.abs() <= 1.0e6
}

/// `x` finite and not +-0: then `x + (+-0) == x` and `x - (+-0) == x` bitwise.
#[inline(always)]
fn nonzero_finite(x: f64) -> bool {
    x.is_finite() && x != 0.0
}

/// SPICE3 `DEVfetlim` (no check flag in SPICE3; the flag of the spec function is dropped).
#[inline(always)]
fn devfetlim(vnew: f64, vold: f64, vto: f64) -> f64 {
    fs_spec::limit::fetlim(vnew, vold, vto).0
}

/// SPICE3 `DEVlimvds` (no check flag).
#[inline(always)]
fn devlimvds(vnew: f64, vold: f64) -> f64 {
    fs_spec::limit::limvds(vnew, vold).0
}

/// SPICE3 `DEVpnjlim(vnew, vold, vt, vcrit, &icheck)`: `icheck` = 1 when limited, else 0.
/// FSSPEC-1's pnjlim (fs_spec::limit::pnjlim) with its `vold <= 0` spec change.
#[inline(always)]
fn devpnjlim(vnew: f64, vold: f64, vt: f64, vcrit: f64, icheck: &mut f64) -> f64 {
    let (v, lim) = fs_spec::limit::pnjlim(vnew, vold, vt, vcrit);
    *icheck = if lim { 1.0 } else { 0.0 };
    v
}

/// `error = NIintegrate(ckt, &geq, &ceq, cap, q)`; the host cannot fail (returns 0 = OK).
#[inline(always)]
fn niintegrate<C: Host + ?Sized>(
    cx: &mut C,
    geq: &mut f64,
    ceq: &mut f64,
    cap: f64,
    q: usize,
) -> f64 {
    let (g, c) = cx.integrate(q, cap);
    *geq = g;
    *ceq = c;
    0.0
}

/// b4ld.c `BSIM4polyDepletion`: poly gate depletion, `(Vgs_eff, dVgs_eff_dVg)` by out params.
pub fn poly_depletion(
    phi: f64,
    ngate: f64,
    epsgate: f64,
    coxe: f64,
    Vgs: f64,
    Vgs_eff: &mut f64,
    dVgs_eff_dVg: &mut f64,
) -> f64 {
    let (T1, T2, T3, T4, T5, T6, T7, T8): (f64, f64, f64, f64, f64, f64, f64, f64);

    // Poly Gate Si Depletion Effect
    if (ngate > 1.0e18) && (ngate < 1.0e25) && (Vgs > phi) && (epsgate != 0.0) {
        // const.h CHARGE: the crate's CODATA-1998 value matches LTspice (probe bsim4_ver: Id
        // 1.0e-12 rel; SPICE3f5's 1.6021918e-19 gives 2.8e-8)
        T1 = 1.0e6 * CHARGE * epsgate * ngate / (coxe * coxe);
        T8 = Vgs - phi;
        T4 = sqrt(1.0 + 2.0 * T8 / T1);
        T2 = 2.0 * T8 / (T4 + 1.0);
        T3 = 0.5 * T2 * T2 / T1; // T3 = Vpoly
        T7 = 1.12 - T3 - 0.05;
        T6 = sqrt(T7 * T7 + 0.224);
        T5 = 1.12 - 0.5 * (T7 + T6);
        *Vgs_eff = Vgs - T5;
        *dVgs_eff_dVg = 1.0 - (0.5 - 0.5 / T4) * (1.0 + T7 / T6);
    } else {
        *Vgs_eff = Vgs;
        *dVgs_eff_dVg = 1.0;
    }
    0.0
}

/// Where the C `goto`s of BSIM4load lead (labels `line755`, `line850`, `line860`, `line900`,
/// `line1000`); `Main` = the straight path from the top.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Go {
    Main,
    L755,
    L850,
    L860,
    L900,
    L1000,
}

/// b4ld.c `BSIM4load` for one instance (`pp` = `here->pParam`). The caller declines
/// unsupported switches; this body is the complete C (NQS, rgateMod, rbodyMod, rdsMod).
pub fn load<C: Host + ?Sized>(
    m: &Model,
    pp: &Size,
    h: &mut Inst,
    cx: &mut C,
) -> Result<(), &'static str> {
    let mode = cx.mode();
    let mut ceqgstot: f64 = 0.0;
    let mut dgstot_dvd: f64 = 0.0;
    let mut dgstot_dvg: f64 = 0.0;
    let mut dgstot_dvs: f64 = 0.0;
    let mut dgstot_dvb: f64 = 0.0;
    let mut ceqgdtot: f64 = 0.0;
    let mut dgdtot_dvd: f64 = 0.0;
    let mut dgdtot_dvg: f64 = 0.0;
    let mut dgdtot_dvs: f64 = 0.0;
    let mut dgdtot_dvb: f64 = 0.0;
    let mut gstot: f64 = 0.0;
    let mut gstotd: f64 = 0.0;
    let mut gstotg: f64 = 0.0;
    let mut gstots: f64 = 0.0;
    let mut gstotb: f64 = 0.0;
    let mut gspr: f64 = 0.0;
    let mut Rs: f64 = 0.0;
    let mut Rd: f64 = 0.0;
    let mut gdtot: f64 = 0.0;
    let mut gdtotd: f64 = 0.0;
    let mut gdtotg: f64 = 0.0;
    let mut gdtots: f64 = 0.0;
    let mut gdtotb: f64 = 0.0;
    let mut gdpr: f64 = 0.0;
    let mut vgs_eff: f64 = 0.0;
    let mut vgd_eff: f64 = 0.0;
    let mut dvgs_eff_dvg: f64 = 0.0;
    let mut dvgd_eff_dvg: f64 = 0.0;
    let mut dRs_dvg: f64 = 0.0;
    let mut dRd_dvg: f64 = 0.0;
    let mut dRs_dvb: f64 = 0.0;
    let mut dRd_dvb: f64 = 0.0;
    let mut dT0_dvg: f64 = 0.0;
    let mut dT1_dvb: f64 = 0.0;
    let mut dT3_dvg: f64 = 0.0;
    let mut dT3_dvb: f64 = 0.0;
    let mut vses: f64 = 0.0;
    let mut vdes: f64 = 0.0;
    let mut vdedo: f64 = 0.0;
    let mut delvses: f64 = 0.0;
    let mut delvded: f64 = 0.0;
    let mut delvdes: f64 = 0.0;
    let mut Isestot: f64 = 0.0;
    let mut cseshat: f64 = 0.0;
    let mut Idedtot: f64 = 0.0;
    let mut cdedhat: f64 = 0.0;
    let mut tol0: f64 = 0.0;
    let mut tol1: f64 = 0.0;
    let mut tol2: f64 = 0.0;
    let mut tol3: f64 = 0.0;
    let mut tol4: f64 = 0.0;
    let mut tol5: f64 = 0.0;
    let mut tol6: f64 = 0.0;
    let mut geltd: f64 = 0.0;
    let mut gcrg: f64 = 0.0;
    let mut gcrgg: f64 = 0.0;
    let mut gcrgd: f64 = 0.0;
    let mut gcrgs: f64 = 0.0;
    let mut gcrgb: f64 = 0.0;
    let mut ceqgcrg: f64 = 0.0;
    let mut vges: f64 = 0.0;
    let mut vgms: f64 = 0.0;
    let mut vgedo: f64 = 0.0;
    let mut vgmdo: f64 = 0.0;
    let mut vged: f64 = 0.0;
    let mut vgmd: f64 = 0.0;
    let mut delvged: f64 = 0.0;
    let mut delvgmd: f64 = 0.0;
    let mut delvges: f64 = 0.0;
    let mut delvgms: f64 = 0.0;
    let mut vgmb: f64 = 0.0;
    let mut gcgmgmb: f64 = 0.0;
    let mut gcgmdb: f64 = 0.0;
    let mut gcgmsb: f64 = 0.0;
    let mut gcdgmb: f64 = 0.0;
    let mut gcsgmb: f64 = 0.0;
    let mut gcgmbb: f64 = 0.0;
    let mut gcbgmb: f64 = 0.0;
    let mut qgmb: f64 = 0.0;
    let mut qgmid: f64 = 0.0;
    let mut ceqqgmid: f64 = 0.0;
    let mut vbd: f64 = 0.0;
    let mut vbs: f64 = 0.0;
    let mut vds: f64 = 0.0;
    let mut vgb: f64 = 0.0;
    let mut vgd: f64 = 0.0;
    let mut vgs: f64 = 0.0;
    let mut vgdo: f64 = 0.0;
    let mut xfact: f64 = 0.0;
    let mut vdbs: f64 = 0.0;
    let mut vdbd: f64 = 0.0;
    let mut vsbs: f64 = 0.0;
    let mut vsbdo: f64 = 0.0;
    let mut vsbd: f64 = 0.0;
    let mut delvdbs: f64 = 0.0;
    let mut delvdbd: f64 = 0.0;
    let mut delvsbs: f64 = 0.0;
    let mut delvbd_jct: f64 = 0.0;
    let mut delvbs_jct: f64 = 0.0;
    let mut vbs_jct: f64 = 0.0;
    let mut vbd_jct: f64 = 0.0;
    let mut SourceSatCurrent: f64 = 0.0;
    let mut DrainSatCurrent: f64 = 0.0;
    let mut ag0: f64 = 0.0;
    let mut qgd: f64 = 0.0;
    let mut qgs: f64 = 0.0;
    let mut qgb: f64 = 0.0;
    let mut von: f64 = 0.0;
    let mut cbhat: f64 = 0.0;
    let mut VgstNVt: f64 = 0.0;
    let mut ExpVgst: f64 = 0.0;
    let mut ceqqb: f64 = 0.0;
    let mut ceqqd: f64 = 0.0;
    let mut ceqqg: f64 = 0.0;
    let mut ceqqjd: f64 = 0.0;
    let mut ceqqjs: f64 = 0.0;
    let mut ceq: f64 = 0.0;
    let mut geq: f64 = 0.0;
    let mut cdrain: f64 = 0.0;
    let mut cdhat: f64 = 0.0;
    let mut ceqdrn: f64 = 0.0;
    let mut ceqbd: f64 = 0.0;
    let mut ceqbs: f64 = 0.0;
    let mut ceqjd: f64 = 0.0;
    let mut ceqjs: f64 = 0.0;
    let mut gjbd: f64 = 0.0;
    let mut gjbs: f64 = 0.0;
    let mut czbd: f64 = 0.0;
    let mut czbdsw: f64 = 0.0;
    let mut czbdswg: f64 = 0.0;
    let mut czbs: f64 = 0.0;
    let mut czbssw: f64 = 0.0;
    let mut czbsswg: f64 = 0.0;
    let mut evbd: f64 = 0.0;
    let mut evbs: f64 = 0.0;
    let mut arg: f64 = 0.0;
    let mut sarg: f64 = 0.0;
    let mut delvbd: f64 = 0.0;
    let mut delvbs: f64 = 0.0;
    let mut delvds: f64 = 0.0;
    let mut delvgd: f64 = 0.0;
    let mut delvgs: f64 = 0.0;
    let mut Vfbeff: f64 = 0.0;
    let mut dVfbeff_dVg: f64 = 0.0;
    let mut dVfbeff_dVb: f64 = 0.0;
    let mut V3: f64 = 0.0;
    let mut V4: f64 = 0.0;
    let mut gcbdb: f64 = 0.0;
    let mut gcbgb: f64 = 0.0;
    let mut gcbsb: f64 = 0.0;
    let mut gcddb: f64 = 0.0;
    let mut gcdgb: f64 = 0.0;
    let mut gcdsb: f64 = 0.0;
    let mut gcgdb: f64 = 0.0;
    let mut gcggb: f64 = 0.0;
    let mut gcgsb: f64 = 0.0;
    let mut gcsdb: f64 = 0.0;
    let mut gcgbb: f64 = 0.0;
    let mut gcdbb: f64 = 0.0;
    let mut gcsbb: f64 = 0.0;
    let mut gcbbb: f64 = 0.0;
    let mut gcdbdb: f64 = 0.0;
    let mut gcsbsb: f64 = 0.0;
    let mut gcsgb: f64 = 0.0;
    let mut gcssb: f64 = 0.0;
    let mut MJD: f64 = 0.0;
    let mut MJSWD: f64 = 0.0;
    let mut MJSWGD: f64 = 0.0;
    let mut MJS: f64 = 0.0;
    let mut MJSWS: f64 = 0.0;
    let mut MJSWGS: f64 = 0.0;
    let mut qgate: f64 = 0.0;
    let mut qbulk: f64 = 0.0;
    let mut qdrn: f64 = 0.0;
    let mut qsrc: f64 = 0.0;
    let mut cqgate: f64 = 0.0;
    let mut cqbody: f64 = 0.0;
    let mut cqdrn: f64 = 0.0;
    let mut Vdb: f64 = 0.0;
    let mut Vds: f64 = 0.0;
    let mut Vgs: f64 = 0.0;
    let mut Vbs: f64 = 0.0;
    let mut Gmbs: f64 = 0.0;
    let mut FwdSum: f64 = 0.0;
    let mut RevSum: f64 = 0.0;
    let mut Igidl: f64 = 0.0;
    let mut Ggidld: f64 = 0.0;
    let mut Ggidlg: f64 = 0.0;
    let mut Ggidlb: f64 = 0.0;
    let mut Voxacc: f64 = 0.0;
    let mut dVoxacc_dVg: f64 = 0.0;
    let mut dVoxacc_dVb: f64 = 0.0;
    let mut Voxdepinv: f64 = 0.0;
    let mut dVoxdepinv_dVg: f64 = 0.0;
    let mut dVoxdepinv_dVd: f64 = 0.0;
    let mut dVoxdepinv_dVb: f64 = 0.0;
    let mut VxNVt: f64 = 0.0;
    let mut ExpVxNVt: f64 = 0.0;
    let mut Vaux: f64 = 0.0;
    let mut dVaux_dVg: f64 = 0.0;
    let mut dVaux_dVd: f64 = 0.0;
    let mut dVaux_dVb: f64 = 0.0;
    let mut Igc: f64 = 0.0;
    let mut dIgc_dVg: f64 = 0.0;
    let mut dIgc_dVd: f64 = 0.0;
    let mut dIgc_dVb: f64 = 0.0;
    let mut Igcs: f64 = 0.0;
    let mut dIgcs_dVg: f64 = 0.0;
    let mut dIgcs_dVd: f64 = 0.0;
    let mut dIgcs_dVb: f64 = 0.0;
    let mut Igcd: f64 = 0.0;
    let mut dIgcd_dVg: f64 = 0.0;
    let mut dIgcd_dVd: f64 = 0.0;
    let mut dIgcd_dVb: f64 = 0.0;
    let mut Igs: f64 = 0.0;
    let mut dIgs_dVg: f64 = 0.0;
    let mut dIgs_dVs: f64 = 0.0;
    let mut Igd: f64 = 0.0;
    let mut dIgd_dVg: f64 = 0.0;
    let mut dIgd_dVd: f64 = 0.0;
    let mut Igbacc: f64 = 0.0;
    let mut dIgbacc_dVg: f64 = 0.0;
    let mut dIgbacc_dVd: f64 = 0.0;
    let mut dIgbacc_dVb: f64 = 0.0;
    let mut Igbinv: f64 = 0.0;
    let mut dIgbinv_dVg: f64 = 0.0;
    let mut dIgbinv_dVd: f64 = 0.0;
    let mut dIgbinv_dVb: f64 = 0.0;
    let mut Igb: f64 = 0.0;
    let mut dIgb_dVg: f64 = 0.0;
    let mut dIgb_dVd: f64 = 0.0;
    let mut dIgb_dVb: f64 = 0.0;
    let mut Pigcd: f64 = 0.0;
    let mut dPigcd_dVg: f64 = 0.0;
    let mut dPigcd_dVd: f64 = 0.0;
    let mut dPigcd_dVb: f64 = 0.0;
    let mut Istoteq: f64 = 0.0;
    let mut gIstotg: f64 = 0.0;
    let mut gIstotd: f64 = 0.0;
    let mut gIstots: f64 = 0.0;
    let mut gIstotb: f64 = 0.0;
    let mut Idtoteq: f64 = 0.0;
    let mut gIdtotg: f64 = 0.0;
    let mut gIdtotd: f64 = 0.0;
    let mut gIdtots: f64 = 0.0;
    let mut gIdtotb: f64 = 0.0;
    let mut Ibtoteq: f64 = 0.0;
    let mut gIbtotg: f64 = 0.0;
    let mut gIbtotd: f64 = 0.0;
    let mut gIbtots: f64 = 0.0;
    let mut gIbtotb: f64 = 0.0;
    let mut Igtoteq: f64 = 0.0;
    let mut gIgtotg: f64 = 0.0;
    let mut gIgtotd: f64 = 0.0;
    let mut gIgtots: f64 = 0.0;
    let mut gIgtotb: f64 = 0.0;
    let mut Igstot: f64 = 0.0;
    let mut cgshat: f64 = 0.0;
    let mut Igdtot: f64 = 0.0;
    let mut cgdhat: f64 = 0.0;
    let mut Igbtot: f64 = 0.0;
    let mut cgbhat: f64 = 0.0;
    let mut Vgs_eff: f64 = 0.0;
    let mut Vfb: f64 = 0.0;
    let mut dVbs_dVb: f64 = 0.0;
    let mut Vth_NarrowW: f64 = 0.0;
    let mut Phis: f64 = 0.0;
    let mut dPhis_dVb: f64 = 0.0;
    let mut sqrtPhis: f64 = 0.0;
    let mut dsqrtPhis_dVb: f64 = 0.0;
    let mut Vth: f64 = 0.0;
    let mut dVth_dVb: f64 = 0.0;
    let mut dVth_dVd: f64 = 0.0;
    let mut Vgst: f64 = 0.0;
    let mut dVgst_dVg: f64 = 0.0;
    let mut dVgst_dVb: f64 = 0.0;
    let mut dVgs_eff_dVg: f64 = 0.0;
    let mut Nvtms: f64 = 0.0;
    let mut Nvtmd: f64 = 0.0;
    let mut Vgdt: f64 = 0.0;
    let mut Vgsaddvth: f64 = 0.0;
    let mut Vgsaddvth2: f64 = 0.0;
    let mut Vgsaddvth1o3: f64 = 0.0;
    let mut Vtm: f64 = 0.0;
    let mut Vtm0: f64 = 0.0;
    let mut n: f64 = 0.0;
    let mut dn_dVb: f64 = 0.0;
    let mut dn_dVd: f64 = 0.0;
    let mut voffcv: f64 = 0.0;
    let mut noff: f64 = 0.0;
    let mut dnoff_dVd: f64 = 0.0;
    let mut dnoff_dVb: f64 = 0.0;
    let mut ExpArg: f64 = 0.0;
    let mut ExpArg1: f64 = 0.0;
    let mut V0: f64 = 0.0;
    let mut CoxWLcen: f64 = 0.0;
    let mut QovCox: f64 = 0.0;
    let mut LINK: f64 = 0.0;
    let mut DeltaPhi: f64 = 0.0;
    let mut dDeltaPhi_dVg: f64 = 0.0;
    let mut VgDP: f64 = 0.0;
    let mut dVgDP_dVg: f64 = 0.0;
    let mut Cox: f64 = 0.0;
    let mut Tox: f64 = 0.0;
    let mut Tcen: f64 = 0.0;
    let mut dTcen_dVg: f64 = 0.0;
    let mut dTcen_dVd: f64 = 0.0;
    let mut dTcen_dVb: f64 = 0.0;
    let mut Ccen: f64 = 0.0;
    let mut Coxeff: f64 = 0.0;
    let mut dCoxeff_dVd: f64 = 0.0;
    let mut dCoxeff_dVg: f64 = 0.0;
    let mut dCoxeff_dVb: f64 = 0.0;
    let mut Denomi: f64 = 0.0;
    let mut dDenomi_dVg: f64 = 0.0;
    let mut dDenomi_dVd: f64 = 0.0;
    let mut dDenomi_dVb: f64 = 0.0;
    let mut ueff: f64 = 0.0;
    let mut dueff_dVg: f64 = 0.0;
    let mut dueff_dVd: f64 = 0.0;
    let mut dueff_dVb: f64 = 0.0;
    let mut Esat: f64 = 0.0;
    let mut dEsat_dVg: f64 = 0.0;
    let mut dEsat_dVd: f64 = 0.0;
    let mut dEsat_dVb: f64 = 0.0;
    let mut Vdsat: f64 = 0.0;
    let mut Vdsat0: f64 = 0.0;
    let mut EsatL: f64 = 0.0;
    let mut dEsatL_dVg: f64 = 0.0;
    let mut dEsatL_dVd: f64 = 0.0;
    let mut dEsatL_dVb: f64 = 0.0;
    let mut Ilimit: f64 = 0.0;
    let mut Iexp: f64 = 0.0;
    let mut dIexp_dVg: f64 = 0.0;
    let mut dIexp_dVd: f64 = 0.0;
    let mut dIexp_dVb: f64 = 0.0;
    let mut dVdsat_dVg: f64 = 0.0;
    let mut dVdsat_dVb: f64 = 0.0;
    let mut dVdsat_dVd: f64 = 0.0;
    let mut Vasat: f64 = 0.0;
    let mut dAlphaz_dVg: f64 = 0.0;
    let mut dAlphaz_dVb: f64 = 0.0;
    let mut dVasat_dVg: f64 = 0.0;
    let mut dVasat_dVb: f64 = 0.0;
    let mut dVasat_dVd: f64 = 0.0;
    let mut Va: f64 = 0.0;
    let mut Va2: f64 = 0.0;
    let mut dVa_dVd: f64 = 0.0;
    let mut dVa_dVg: f64 = 0.0;
    let mut dVa_dVb: f64 = 0.0;
    let mut Vbseff: f64 = 0.0;
    let mut dVbseff_dVb: f64 = 0.0;
    let mut VbseffCV: f64 = 0.0;
    let mut dVbseffCV_dVb: f64 = 0.0;
    let mut Arg1: f64 = 0.0;
    let mut Arg2: f64 = 0.0;
    let mut One_Third_CoxWL: f64 = 0.0;
    let mut Two_Third_CoxWL: f64 = 0.0;
    let mut Alphaz: f64 = 0.0;
    let mut CoxWL: f64 = 0.0;
    let mut T0: f64 = 0.0;
    let mut dT0_dVg: f64 = 0.0;
    let mut dT0_dVd: f64 = 0.0;
    let mut dT0_dVb: f64 = 0.0;
    let mut T1: f64 = 0.0;
    let mut dT1_dVg: f64 = 0.0;
    let mut dT1_dVd: f64 = 0.0;
    let mut dT1_dVb: f64 = 0.0;
    let mut T2: f64 = 0.0;
    let mut dT2_dVg: f64 = 0.0;
    let mut dT2_dVd: f64 = 0.0;
    let mut dT2_dVb: f64 = 0.0;
    let mut T3: f64 = 0.0;
    let mut dT3_dVg: f64 = 0.0;
    let mut dT3_dVd: f64 = 0.0;
    let mut dT3_dVb: f64 = 0.0;
    let mut T4: f64 = 0.0;
    let mut dT4_dVg: f64 = 0.0;
    let mut dT4_dVd: f64 = 0.0;
    let mut dT4_dVb: f64 = 0.0;
    let mut T5: f64 = 0.0;
    let mut dT5_dVg: f64 = 0.0;
    let mut dT5_dVd: f64 = 0.0;
    let mut dT5_dVb: f64 = 0.0;
    let mut T6: f64 = 0.0;
    let mut dT6_dVg: f64 = 0.0;
    let mut dT6_dVd: f64 = 0.0;
    let mut dT6_dVb: f64 = 0.0;
    let mut T7: f64 = 0.0;
    let mut dT7_dVg: f64 = 0.0;
    let mut dT7_dVd: f64 = 0.0;
    let mut dT7_dVb: f64 = 0.0;
    let mut T8: f64 = 0.0;
    let mut dT8_dVg: f64 = 0.0;
    let mut dT8_dVd: f64 = 0.0;
    let mut dT8_dVb: f64 = 0.0;
    let mut T9: f64 = 0.0;
    let mut dT9_dVg: f64 = 0.0;
    let mut dT9_dVd: f64 = 0.0;
    let mut dT9_dVb: f64 = 0.0;
    let mut T10: f64 = 0.0;
    let mut dT10_dVg: f64 = 0.0;
    let mut dT10_dVb: f64 = 0.0;
    let mut dT10_dVd: f64 = 0.0;
    let mut T11: f64 = 0.0;
    let mut T12: f64 = 0.0;
    let mut T13: f64 = 0.0;
    let mut T14: f64 = 0.0;
    let mut tmp: f64 = 0.0;
    let mut Abulk: f64 = 0.0;
    let mut dAbulk_dVb: f64 = 0.0;
    let mut Abulk0: f64 = 0.0;
    let mut dAbulk0_dVb: f64 = 0.0;
    let mut Cclm: f64 = 0.0;
    let mut dCclm_dVg: f64 = 0.0;
    let mut dCclm_dVd: f64 = 0.0;
    let mut dCclm_dVb: f64 = 0.0;
    let mut FP: f64 = 0.0;
    let mut dFP_dVg: f64 = 0.0;
    let mut PvagTerm: f64 = 0.0;
    let mut dPvagTerm_dVg: f64 = 0.0;
    let mut dPvagTerm_dVd: f64 = 0.0;
    let mut dPvagTerm_dVb: f64 = 0.0;
    let mut VADITS: f64 = 0.0;
    let mut dVADITS_dVg: f64 = 0.0;
    let mut dVADITS_dVd: f64 = 0.0;
    let mut Lpe_Vb: f64 = 0.0;
    let mut DITS_Sft: f64 = 0.0;
    let mut dDITS_Sft_dVb: f64 = 0.0;
    let mut dDITS_Sft_dVd: f64 = 0.0;
    let mut VACLM: f64 = 0.0;
    let mut dVACLM_dVg: f64 = 0.0;
    let mut dVACLM_dVd: f64 = 0.0;
    let mut dVACLM_dVb: f64 = 0.0;
    let mut VADIBL: f64 = 0.0;
    let mut dVADIBL_dVg: f64 = 0.0;
    let mut dVADIBL_dVd: f64 = 0.0;
    let mut dVADIBL_dVb: f64 = 0.0;
    let mut Xdep: f64 = 0.0;
    let mut dXdep_dVb: f64 = 0.0;
    let mut lt1: f64 = 0.0;
    let mut dlt1_dVb: f64 = 0.0;
    let mut ltw: f64 = 0.0;
    let mut dltw_dVb: f64 = 0.0;
    let mut Delt_vth: f64 = 0.0;
    let mut dDelt_vth_dVb: f64 = 0.0;
    let mut Theta0: f64 = 0.0;
    let mut dTheta0_dVb: f64 = 0.0;
    let mut Theta1: f64 = 0.0;
    let mut dTheta1_dVb: f64 = 0.0;
    let mut Thetarout: f64 = 0.0;
    let mut dThetarout_dVb: f64 = 0.0;
    let mut TempRatio: f64 = 0.0;
    let mut tmp1: f64 = 0.0;
    let mut tmp2: f64 = 0.0;
    let mut tmp3: f64 = 0.0;
    let mut tmp4: f64 = 0.0;
    let mut DIBL_Sft: f64 = 0.0;
    let mut dDIBL_Sft_dVd: f64 = 0.0;
    let mut DIBL_fact: f64 = 0.0;
    let mut Lambda: f64 = 0.0;
    let mut dLambda_dVg: f64 = 0.0;
    let mut Idtot: f64 = 0.0;
    let mut Ibtot: f64 = 0.0;
    let mut a1: f64 = 0.0;
    let mut ScalingFactor: f64 = 0.0;
    let mut Vgsteff: f64 = 0.0;
    let mut dVgsteff_dVg: f64 = 0.0;
    let mut dVgsteff_dVd: f64 = 0.0;
    let mut dVgsteff_dVb: f64 = 0.0;
    let mut Vdseff: f64 = 0.0;
    let mut dVdseff_dVg: f64 = 0.0;
    let mut dVdseff_dVd: f64 = 0.0;
    let mut dVdseff_dVb: f64 = 0.0;
    let mut VdseffCV: f64 = 0.0;
    let mut dVdseffCV_dVg: f64 = 0.0;
    let mut dVdseffCV_dVd: f64 = 0.0;
    let mut dVdseffCV_dVb: f64 = 0.0;
    let mut diffVds: f64 = 0.0;
    let mut diffVdsCV: f64 = 0.0;
    let mut dAbulk_dVg: f64 = 0.0;
    let mut beta: f64 = 0.0;
    let mut dbeta_dVg: f64 = 0.0;
    let mut dbeta_dVd: f64 = 0.0;
    let mut dbeta_dVb: f64 = 0.0;
    let mut gche: f64 = 0.0;
    let mut dgche_dVg: f64 = 0.0;
    let mut dgche_dVd: f64 = 0.0;
    let mut dgche_dVb: f64 = 0.0;
    let mut fgche1: f64 = 0.0;
    let mut dfgche1_dVg: f64 = 0.0;
    let mut dfgche1_dVd: f64 = 0.0;
    let mut dfgche1_dVb: f64 = 0.0;
    let mut fgche2: f64 = 0.0;
    let mut dfgche2_dVg: f64 = 0.0;
    let mut dfgche2_dVd: f64 = 0.0;
    let mut dfgche2_dVb: f64 = 0.0;
    let mut Idl: f64 = 0.0;
    let mut dIdl_dVg: f64 = 0.0;
    let mut dIdl_dVd: f64 = 0.0;
    let mut dIdl_dVb: f64 = 0.0;
    let mut Idsa: f64 = 0.0;
    let mut dIdsa_dVg: f64 = 0.0;
    let mut dIdsa_dVd: f64 = 0.0;
    let mut dIdsa_dVb: f64 = 0.0;
    let mut Ids: f64 = 0.0;
    let mut Gm: f64 = 0.0;
    let mut Gds: f64 = 0.0;
    let mut Gmb: f64 = 0.0;
    let mut devbs_dvb: f64 = 0.0;
    let mut devbd_dvb: f64 = 0.0;
    let mut Isub: f64 = 0.0;
    let mut Gbd: f64 = 0.0;
    let mut Gbg: f64 = 0.0;
    let mut Gbb: f64 = 0.0;
    let mut VASCBE: f64 = 0.0;
    let mut dVASCBE_dVg: f64 = 0.0;
    let mut dVASCBE_dVd: f64 = 0.0;
    let mut dVASCBE_dVb: f64 = 0.0;
    let mut CoxeffWovL: f64 = 0.0;
    let mut Rds: f64 = 0.0;
    let mut dRds_dVg: f64 = 0.0;
    let mut dRds_dVb: f64 = 0.0;
    let mut WVCox: f64 = 0.0;
    let mut WVCoxRds: f64 = 0.0;
    let mut Vgst2Vtm: f64 = 0.0;
    let mut VdsatCV: f64 = 0.0;
    let mut dVdsatCV_dVd: f64 = 0.0;
    let mut dVdsatCV_dVg: f64 = 0.0;
    let mut dVdsatCV_dVb: f64 = 0.0;
    let mut Leff: f64 = 0.0;
    let mut Weff: f64 = 0.0;
    let mut dWeff_dVg: f64 = 0.0;
    let mut dWeff_dVb: f64 = 0.0;
    let mut AbulkCV: f64 = 0.0;
    let mut dAbulkCV_dVb: f64 = 0.0;
    let mut qcheq: f64 = 0.0;
    let mut qdef: f64 = 0.0;
    let mut gqdef: f64 = 0.0;
    let mut cqdef: f64 = 0.0;
    let mut cqcheq: f64 = 0.0;
    let mut gcqdb: f64 = 0.0;
    let mut gcqsb: f64 = 0.0;
    let mut gcqgb: f64 = 0.0;
    let mut gcqbb: f64 = 0.0;
    let mut dxpart: f64 = 0.0;
    let mut sxpart: f64 = 0.0;
    let mut ggtg: f64 = 0.0;
    let mut ggtd: f64 = 0.0;
    let mut ggts: f64 = 0.0;
    let mut ggtb: f64 = 0.0;
    let mut ddxpart_dVd: f64 = 0.0;
    let mut ddxpart_dVg: f64 = 0.0;
    let mut ddxpart_dVb: f64 = 0.0;
    let mut ddxpart_dVs: f64 = 0.0;
    let mut dsxpart_dVd: f64 = 0.0;
    let mut dsxpart_dVg: f64 = 0.0;
    let mut dsxpart_dVb: f64 = 0.0;
    let mut dsxpart_dVs: f64 = 0.0;
    let mut gbspsp: f64 = 0.0;
    let mut gbbdp: f64 = 0.0;
    let mut gbbsp: f64 = 0.0;
    let mut gbspg: f64 = 0.0;
    let mut gbspb: f64 = 0.0;
    let mut gbspdp: f64 = 0.0;
    let mut gbdpdp: f64 = 0.0;
    let mut gbdpg: f64 = 0.0;
    let mut gbdpb: f64 = 0.0;
    let mut gbdpsp: f64 = 0.0;
    let mut qgdo: f64 = 0.0;
    let mut qgso: f64 = 0.0;
    let mut cgdo: f64 = 0.0;
    let mut cgso: f64 = 0.0;
    let mut cqbs: f64 = 0.0;
    let mut cqbd: f64 = 0.0;
    let mut Cgg: f64 = 0.0;
    let mut Cgd: f64 = 0.0;
    let mut Cgs: f64 = 0.0;
    let mut Cgb: f64 = 0.0;
    let mut Cdg: f64 = 0.0;
    let mut Cdd: f64 = 0.0;
    let mut Cds: f64 = 0.0;
    let mut Cdb: f64 = 0.0;
    let mut Qg: f64 = 0.0;
    let mut Qd: f64 = 0.0;
    let mut Csg: f64 = 0.0;
    let mut Csd: f64 = 0.0;
    let mut Css: f64 = 0.0;
    let mut Csb: f64 = 0.0;
    let mut Cbg: f64 = 0.0;
    let mut Cbd: f64 = 0.0;
    let mut Cbs: f64 = 0.0;
    let mut Cbb: f64 = 0.0;
    let mut Qs: f64 = 0.0;
    let mut Qb: f64 = 0.0;
    let mut Cgg1: f64 = 0.0;
    let mut Cgb1: f64 = 0.0;
    let mut Cgd1: f64 = 0.0;
    let mut Cbg1: f64 = 0.0;
    let mut Cbb1: f64 = 0.0;
    let mut Cbd1: f64 = 0.0;
    let mut Csg1: f64 = 0.0;
    let mut Csd1: f64 = 0.0;
    let mut Csb1: f64 = 0.0;
    let mut Qac0: f64 = 0.0;
    let mut Qsub0: f64 = 0.0;
    let mut dQac0_dVg: f64 = 0.0;
    let mut dQac0_dVb: f64 = 0.0;
    let mut dQsub0_dVg: f64 = 0.0;
    let mut dQsub0_dVd: f64 = 0.0;
    let mut dQsub0_dVb: f64 = 0.0;
    let mut ggidld: f64 = 0.0;
    let mut ggidlg: f64 = 0.0;
    let mut ggidlb: f64 = 0.0;
    let mut ggisld: f64 = 0.0;
    let mut ggislg: f64 = 0.0;
    let mut ggislb: f64 = 0.0;
    let mut ggisls: f64 = 0.0;
    let mut Igisl: f64 = 0.0;
    let mut Ggisld: f64 = 0.0;
    let mut Ggislg: f64 = 0.0;
    let mut Ggislb: f64 = 0.0;
    let mut Ggisls: f64 = 0.0;
    let mut Nvtmrss: f64 = 0.0;
    let mut Nvtmrssws: f64 = 0.0;
    let mut Nvtmrsswgs: f64 = 0.0;
    let mut Nvtmrsd: f64 = 0.0;
    let mut Nvtmrsswd: f64 = 0.0;
    let mut Nvtmrsswgd: f64 = 0.0;
    let mut vs: f64 = 0.0;
    let mut Fsevl: f64 = 0.0;
    let mut dvs_dVg: f64 = 0.0;
    let mut dvs_dVd: f64 = 0.0;
    let mut dvs_dVb: f64 = 0.0;
    let mut dFsevl_dVg: f64 = 0.0;
    let mut dFsevl_dVd: f64 = 0.0;
    let mut dFsevl_dVb: f64 = 0.0;
    let mut vgdx: f64 = 0.0;
    let mut vgsx: f64 = 0.0;
    let mut epssub: f64 = 0.0;
    let mut toxe: f64 = 0.0;
    let mut epsrox: f64 = 0.0;

    let mut ByPass: f64 = 0.0;
    let mut ChargeComputationNeeded: f64 = 0.0;
    let mut error: f64 = 0.0;
    let mut Check: f64 = 0.0;
    let mut Check1: f64 = 0.0;
    let mut Check2: f64 = 0.0;
    let mut go = Go::Main;

    ScalingFactor = 1.0e-9;
    ChargeComputationNeeded = (if ((mode & (MODEAC | MODETRAN | MODEINITSMSIG) != 0)
        || ((mode & (MODETRANOP) != 0) && (mode & (MODEUIC) != 0)))
    {
        1.0
    } else {
        0.0
    });
    // FS DEVIATION: the transient OP also computes
    // and stores the charges (state0 q*), but neither integrates nor stamps them (line850).
    // fastspice's state history is read-only to devices, so the C's MODEINITTRAN copy
    // state0 -> state1 of the charges cannot be done here; instead the OP's last load leaves
    // the charges in the state that becomes state1. MODEINITTRAN loads at the state1 voltages
    // (exactly those of that OP load), so both charges are the same number (guarded in device.rs).
    let op_charges = (mode & MODETRANOP) != 0;
    if op_charges {
        ChargeComputationNeeded = 1.0;
    }

    Check2 = 1.0;
    Check1 = Check2;
    Check = Check1;
    ByPass = 0.0;

    if (mode & (MODEINITSMSIG) != 0) {
        vds = cx.s0()[S_VDS];
        vgs = cx.s0()[S_VGS];
        vbs = cx.s0()[S_VBS];
        vges = cx.s0()[S_VGES];
        vgms = cx.s0()[S_VGMS];
        vdbs = cx.s0()[S_VDBS];
        vsbs = cx.s0()[S_VSBS];
        vses = cx.s0()[S_VSES];
        vdes = cx.s0()[S_VDES];
        qdef = cx.s0()[S_QDEF];
    } else if (mode & (MODEINITTRAN) != 0) {
        vds = cx.s1()[S_VDS];
        vgs = cx.s1()[S_VGS];
        vbs = cx.s1()[S_VBS];
        vges = cx.s1()[S_VGES];
        vgms = cx.s1()[S_VGMS];
        vdbs = cx.s1()[S_VDBS];
        vsbs = cx.s1()[S_VSBS];
        vses = cx.s1()[S_VSES];
        vdes = cx.s1()[S_VDES];
        qdef = cx.s1()[S_QDEF];
    } else if (mode & (MODEINITJCT) != 0) && !(h.off != 0.0) {
        vds = m.type_ * h.icvds;
        vgms = m.type_ * h.icvgs;
        vges = vgms;
        vgs = vges;
        vsbs = m.type_ * h.icvbs;
        vdbs = vsbs;
        vbs = vdbs;
        if vds > 0.0 {
            vdes = vds + 0.01;
            vses = -0.01;
        } else if vds < 0.0 {
            vdes = vds - 0.01;
            vses = 0.01;
        } else {
            vses = 0.0;
            vdes = vses;
        }
        qdef = 0.0;
        if (vds == 0.0)
            && (vgs == 0.0)
            && (vbs == 0.0)
            && ((mode & (MODETRAN | MODEAC | MODEDCOP | MODEDCTRANCURVE) != 0)
                || (!(mode & (MODEUIC) != 0)))
        {
            vds = 0.1;
            vdes = 0.11;
            vses = -0.01;
            vgms = m.type_ * h.vth0 + 0.1;
            vges = vgms;
            vgs = vges;
            vsbs = 0.0;
            vdbs = vsbs;
            vbs = vdbs;
        }
    } else if (mode & (MODEINITJCT | MODEINITFIX) != 0) && ((h.off) != 0.0) {
        vgms = 0.0;
        vges = vgms;
        vbs = vges;
        vgs = vbs;
        vds = vgs;
        qdef = 0.0;
        vses = qdef;
        vdes = vses;
        vsbs = vdes;
        vdbs = vsbs;
    } else {
        if (mode & (MODEINITPRED) != 0) {
            xfact = cx.delta() / cx.delta_old1();
            cx.s0()[S_VDS] = cx.s1()[S_VDS];
            vds = (1.0 + xfact) * (cx.s1()[S_VDS]) - (xfact * (cx.s2()[S_VDS]));
            cx.s0()[S_VGS] = cx.s1()[S_VGS];
            vgs = (1.0 + xfact) * (cx.s1()[S_VGS]) - (xfact * (cx.s2()[S_VGS]));
            cx.s0()[S_VGES] = cx.s1()[S_VGES];
            vges = (1.0 + xfact) * (cx.s1()[S_VGES]) - (xfact * (cx.s2()[S_VGES]));
            cx.s0()[S_VGMS] = cx.s1()[S_VGMS];
            vgms = (1.0 + xfact) * (cx.s1()[S_VGMS]) - (xfact * (cx.s2()[S_VGMS]));
            cx.s0()[S_VBS] = cx.s1()[S_VBS];
            vbs = (1.0 + xfact) * (cx.s1()[S_VBS]) - (xfact * (cx.s2()[S_VBS]));
            cx.s0()[S_VBD] = cx.s0()[S_VBS] - cx.s0()[S_VDS];
            cx.s0()[S_VDBS] = cx.s1()[S_VDBS];
            vdbs = (1.0 + xfact) * (cx.s1()[S_VDBS]) - (xfact * (cx.s2()[S_VDBS]));
            cx.s0()[S_VDBD] = cx.s0()[S_VDBS] - cx.s0()[S_VDS];
            cx.s0()[S_VSBS] = cx.s1()[S_VSBS];
            vsbs = (1.0 + xfact) * (cx.s1()[S_VSBS]) - (xfact * (cx.s2()[S_VSBS]));
            cx.s0()[S_VSES] = cx.s1()[S_VSES];
            vses = (1.0 + xfact) * (cx.s1()[S_VSES]) - (xfact * (cx.s2()[S_VSES]));
            cx.s0()[S_VDES] = cx.s1()[S_VDES];
            vdes = (1.0 + xfact) * (cx.s1()[S_VDES]) - (xfact * (cx.s2()[S_VDES]));
            cx.s0()[S_QDEF] = cx.s1()[S_QDEF];
            qdef = (1.0 + xfact) * (cx.s1()[S_QDEF]) - (xfact * (cx.s2()[S_QDEF]));
        } else {
            vds = m.type_ * (cx.v(h.dnodeprime) - cx.v(h.snodeprime));
            vgs = m.type_ * (cx.v(h.gnodeprime) - cx.v(h.snodeprime));
            vbs = m.type_ * (cx.v(h.bnodeprime) - cx.v(h.snodeprime));
            vges = m.type_ * (cx.v(h.gnodeext) - cx.v(h.snodeprime));
            vgms = m.type_ * (cx.v(h.gnodemid) - cx.v(h.snodeprime));
            vdbs = m.type_ * (cx.v(h.dbnode) - cx.v(h.snodeprime));
            vsbs = m.type_ * (cx.v(h.sbnode) - cx.v(h.snodeprime));
            vses = m.type_ * (cx.v(h.snode) - cx.v(h.snodeprime));
            vdes = m.type_ * (cx.v(h.dnode) - cx.v(h.snodeprime));
            qdef = m.type_ * (cx.v(h.qnode));
        }
        vgdo = cx.s0()[S_VGS] - cx.s0()[S_VDS];
        vgedo = cx.s0()[S_VGES] - cx.s0()[S_VDS];
        vgmdo = cx.s0()[S_VGMS] - cx.s0()[S_VDS];
        vbd = vbs - vds;
        vdbd = vdbs - vds;
        vgd = vgs - vds;
        vged = vges - vds;
        vgmd = vgms - vds;
        delvbd = vbd - cx.s0()[S_VBD];
        delvdbd = vdbd - cx.s0()[S_VDBD];
        delvgd = vgd - vgdo;
        delvged = vged - vgedo;
        delvgmd = vgmd - vgmdo;
        delvds = vds - cx.s0()[S_VDS];
        delvgs = vgs - cx.s0()[S_VGS];
        delvges = vges - cx.s0()[S_VGES];
        delvgms = vgms - cx.s0()[S_VGMS];
        delvbs = vbs - cx.s0()[S_VBS];
        delvdbs = vdbs - cx.s0()[S_VDBS];
        delvsbs = vsbs - cx.s0()[S_VSBS];
        delvses = vses - (cx.s0()[S_VSES]);
        vdedo = cx.s0()[S_VDES] - cx.s0()[S_VDS];
        delvdes = vdes - cx.s0()[S_VDES];
        delvded = vdes - vds - vdedo;
        delvbd_jct = (if (!(h.rbodymod != 0.0)) {
            delvbd
        } else {
            delvdbd
        });
        delvbs_jct = (if (!(h.rbodymod != 0.0)) {
            delvbs
        } else {
            delvsbs
        });
        if h.mode >= 0.0 {
            Idtot = h.cd + h.csub - h.cbd + h.igidl;
            cdhat = Idtot - h.gbd * delvbd_jct
                + (h.gmbs + h.gbbs + h.ggidlb) * delvbs
                + (h.gm + h.gbgs + h.ggidlg) * delvgs
                + (h.gds + h.gbds + h.ggidld) * delvds;
            Ibtot = h.cbs + h.cbd - h.igidl - h.igisl - h.csub;
            cbhat = Ibtot + h.gbd * delvbd_jct + h.gbs * delvbs_jct
                - (h.gbbs + h.ggidlb) * delvbs
                - (h.gbgs + h.ggidlg) * delvgs
                - (h.gbds + h.ggidld - h.ggisls) * delvds
                - h.ggislg * delvgd
                - h.ggislb * delvbd;
            Igstot = h.igs + h.igcs;
            cgshat = Igstot + (h.gigsg + h.gigcsg) * delvgs + h.gigcsd * delvds + h.gigcsb * delvbs;
            Igdtot = h.igd + h.igcd;
            cgdhat = Igdtot
                + h.gigdg * delvgd
                + h.gigcdg * delvgs
                + h.gigcdd * delvds
                + h.gigcdb * delvbs;
            Igbtot = h.igb;
            cgbhat = h.igb + h.gigbg * delvgs + h.gigbd * delvds + h.gigbb * delvbs;
        } else {
            Idtot = h.cd + h.cbd - h.igidl;
            cdhat = Idtot + h.gbd * delvbd_jct + h.gmbs * delvbd + h.gm * delvgd
                - (h.gds + h.ggidls) * delvds
                - h.ggidlg * delvgs
                - h.ggidlb * delvbs;
            Ibtot = h.cbs + h.cbd - h.igidl - h.igisl - h.csub;
            cbhat = Ibtot + h.gbs * delvbs_jct + h.gbd * delvbd_jct
                - (h.gbbs + h.ggislb) * delvbd
                - (h.gbgs + h.ggislg) * delvgd
                + (h.gbds + h.ggisld - h.ggidls) * delvds
                - h.ggidlg * delvgs
                - h.ggidlb * delvbs;
            Igstot = h.igs + h.igcd;
            cgshat = Igstot + h.gigsg * delvgs + h.gigcdg * delvgd - h.gigcdd * delvds
                + h.gigcdb * delvbd;
            Igdtot = h.igd + h.igcs;
            cgdhat = Igdtot + (h.gigdg + h.gigcsg) * delvgd - h.gigcsd * delvds + h.gigcsb * delvbd;
            Igbtot = h.igb;
            cgbhat = h.igb + h.gigbg * delvgd - h.gigbd * delvds + h.gigbb * delvbd;
        }
        Isestot = h.gstot * (cx.s0()[S_VSES]);
        cseshat =
            Isestot + h.gstot * delvses + h.gstotd * delvds + h.gstotg * delvgs + h.gstotb * delvbs;
        Idedtot = h.gdtot * vdedo;
        cdedhat =
            Idedtot + h.gdtot * delvded + h.gdtotd * delvds + h.gdtotg * delvgs + h.gdtotb * delvbs;
        if (!(mode & (MODEINITPRED) != 0)) && cx.bypass() {
            if (fabs(delvds) < (cx.reltol() * max_(fabs(vds), fabs(cx.s0()[S_VDS])) + cx.volttol()))
            {
                if (fabs(delvgs)
                    < (cx.reltol() * max_(fabs(vgs), fabs(cx.s0()[S_VGS])) + cx.volttol()))
                {
                    if (fabs(delvbs)
                        < (cx.reltol() * max_(fabs(vbs), fabs(cx.s0()[S_VBS])) + cx.volttol()))
                    {
                        if (fabs(delvbd)
                            < (cx.reltol() * max_(fabs(vbd), fabs(cx.s0()[S_VBD])) + cx.volttol()))
                        {
                            if (h.rgatemod == 0.0)
                                || (h.rgatemod == 1.0)
                                || (fabs(delvges)
                                    < (cx.reltol() * max_(fabs(vges), fabs(cx.s0()[S_VGES]))
                                        + cx.volttol()))
                            {
                                if (h.rgatemod != 3.0)
                                    || (fabs(delvgms)
                                        < (cx.reltol() * max_(fabs(vgms), fabs(cx.s0()[S_VGMS]))
                                            + cx.volttol()))
                                {
                                    if (!(h.rbodymod != 0.0))
                                        || (fabs(delvdbs)
                                            < (cx.reltol()
                                                * max_(fabs(vdbs), fabs(cx.s0()[S_VDBS]))
                                                + cx.volttol()))
                                    {
                                        if (!(h.rbodymod != 0.0))
                                            || (fabs(delvdbd)
                                                < (cx.reltol()
                                                    * max_(fabs(vdbd), fabs(cx.s0()[S_VDBD]))
                                                    + cx.volttol()))
                                        {
                                            if (!(h.rbodymod != 0.0))
                                                || (fabs(delvsbs)
                                                    < (cx.reltol()
                                                        * max_(fabs(vsbs), fabs(cx.s0()[S_VSBS]))
                                                        + cx.volttol()))
                                            {
                                                if (!(m.rdsmod != 0.0))
                                                    || (fabs(delvses)
                                                        < (cx.reltol()
                                                            * max_(
                                                                fabs(vses),
                                                                fabs(cx.s0()[S_VSES]),
                                                            )
                                                            + cx.volttol()))
                                                {
                                                    if (!(m.rdsmod != 0.0))
                                                        || (fabs(delvdes)
                                                            < (cx.reltol()
                                                                * max_(
                                                                    fabs(vdes),
                                                                    fabs(cx.s0()[S_VDES]),
                                                                )
                                                                + cx.volttol()))
                                                    {
                                                        if (fabs(cdhat - Idtot)
                                                            < cx.reltol()
                                                                * max_(fabs(cdhat), fabs(Idtot))
                                                                + cx.abstol())
                                                        {
                                                            if (fabs(cbhat - Ibtot)
                                                                < cx.reltol()
                                                                    * max_(
                                                                        fabs(cbhat),
                                                                        fabs(Ibtot),
                                                                    )
                                                                    + cx.abstol())
                                                            {
                                                                if (!(m.igcmod != 0.0))
                                                                    || (fabs(cgshat - Igstot)
                                                                        < cx.reltol()
                                                                            * max_(
                                                                                fabs(cgshat),
                                                                                fabs(Igstot),
                                                                            )
                                                                            + cx.abstol())
                                                                {
                                                                    if (!(m.igcmod != 0.0))
                                                                        || (fabs(cgdhat - Igdtot)
                                                                            < cx.reltol()
                                                                                * max_(
                                                                                    fabs(cgdhat),
                                                                                    fabs(Igdtot),
                                                                                )
                                                                                + cx.abstol())
                                                                    {
                                                                        if (!(m.igbmod != 0.0))
                                                                            || (fabs(
                                                                                cgbhat - Igbtot,
                                                                            ) < cx.reltol()
                                                                                * max_(
                                                                                    fabs(cgbhat),
                                                                                    fabs(Igbtot),
                                                                                )
                                                                                + cx.abstol())
                                                                        {
                                                                            if (!(m.rdsmod != 0.0))
                                                                                || (fabs(
                                                                                    cseshat
                                                                                        - Isestot,
                                                                                ) < cx.reltol()
                                                                                    * max_(
                                                                                        fabs(
                                                                                            cseshat,
                                                                                        ),
                                                                                        fabs(
                                                                                            Isestot,
                                                                                        ),
                                                                                    )
                                                                                    + cx.abstol())
                                                                            {
                                                                                if (!(m.rdsmod != 0.0)) || ((fabs(cdedhat - Idedtot) < cx.reltol() * max_(fabs(cdedhat), fabs(Idedtot)) + cx.abstol())) {
                                                                                    vds = cx.s0()[S_VDS];
                                                                                    vgs = cx.s0()[S_VGS];
                                                                                    vbs = cx.s0()[S_VBS];
                                                                                    vges = cx.s0()[S_VGES];
                                                                                    vgms = cx.s0()[S_VGMS];
                                                                                    vbd = cx.s0()[S_VBD];
                                                                                    vdbs = cx.s0()[S_VDBS];
                                                                                    vdbd = cx.s0()[S_VDBD];
                                                                                    vsbs = cx.s0()[S_VSBS];
                                                                                    vses = cx.s0()[S_VSES];
                                                                                    vdes = cx.s0()[S_VDES];
                                                                                    vgd = vgs - vds;
                                                                                    vgb = vgs - vbs;
                                                                                    vged = vges - vds;
                                                                                    vgmd = vgms - vds;
                                                                                    vgmb = vgms - vbs;
                                                                                    vbs_jct = (if (!(h.rbodymod != 0.0)) { vbs } else { vsbs });
                                                                                    vbd_jct = (if (!(h.rbodymod != 0.0)) { vbd } else { vdbd });
                                                                                    cdrain = h.cd;
                                                                                    if (mode & (MODETRAN | MODEAC) != 0) || ((mode & (MODETRANOP) != 0) && (mode & (MODEUIC) != 0)) {
                                                                                        ByPass = 1.0;
                                                                                        qgate = h.qgate;
                                                                                        qbulk = h.qbulk;
                                                                                        qdrn = h.qdrn;
                                                                                        cgdo = h.cgdo;
                                                                                        qgdo = h.qgdo;
                                                                                        cgso = h.cgso;
                                                                                        qgso = h.qgso;
go = Go::L755;
                                                                                    } else {
go = Go::L850;
                                                                                    }
                                                                                }
                                                                            }
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if go == Go::Main {
            von = h.von;
            if cx.s0()[S_VDS] >= 0.0 {
                vgs = devfetlim(vgs, cx.s0()[S_VGS], von);
                vds = vgs - vgd;
                vds = devlimvds(vds, cx.s0()[S_VDS]);
                vgd = vgs - vds;
                if h.rgatemod == 3.0 {
                    vges = devfetlim(vges, cx.s0()[S_VGES], von);
                    vgms = devfetlim(vgms, cx.s0()[S_VGMS], von);
                    vged = vges - vds;
                    vgmd = vgms - vds;
                } else if (h.rgatemod == 1.0) || (h.rgatemod == 2.0) {
                    vges = devfetlim(vges, cx.s0()[S_VGES], von);
                    vged = vges - vds;
                }
                if (m.rdsmod != 0.0) {
                    vdes = devlimvds(vdes, cx.s0()[S_VDES]);
                    vses = -(devlimvds(-vses, -(cx.s0()[S_VSES])));
                }
            } else {
                vgd = devfetlim(vgd, vgdo, von);
                vds = vgs - vgd;
                vds = -(devlimvds(-vds, -(cx.s0()[S_VDS])));
                vgs = vgd + vds;
                if h.rgatemod == 3.0 {
                    vged = devfetlim(vged, vgedo, von);
                    vges = vged + vds;
                    vgmd = devfetlim(vgmd, vgmdo, von);
                    vgms = vgmd + vds;
                }
                if (h.rgatemod == 1.0) || (h.rgatemod == 2.0) {
                    vged = devfetlim(vged, vgedo, von);
                    vges = vged + vds;
                }
                if (m.rdsmod != 0.0) {
                    vdes = -(devlimvds(-vdes, -(cx.s0()[S_VDES])));
                    vses = devlimvds(vses, cx.s0()[S_VSES]);
                }
            }
            if vds >= 0.0 {
                vbs = devpnjlim(vbs, cx.s0()[S_VBS], CONSTVT0, m.vcrit, &mut Check);
                vbd = vbs - vds;
                if (h.rbodymod != 0.0) {
                    vdbs = devpnjlim(vdbs, cx.s0()[S_VDBS], CONSTVT0, m.vcrit, &mut Check1);
                    vdbd = vdbs - vds;
                    vsbs = devpnjlim(vsbs, cx.s0()[S_VSBS], CONSTVT0, m.vcrit, &mut Check2);
                    if (Check1 == 0.0) && (Check2 == 0.0) {
                        Check = 0.0;
                    } else {
                        Check = 1.0;
                    }
                }
            } else {
                vbd = devpnjlim(vbd, cx.s0()[S_VBD], CONSTVT0, m.vcrit, &mut Check);
                vbs = vbd + vds;
                if (h.rbodymod != 0.0) {
                    vdbd = devpnjlim(vdbd, cx.s0()[S_VDBD], CONSTVT0, m.vcrit, &mut Check1);
                    vdbs = vdbd + vds;
                    vsbdo = cx.s0()[S_VSBS] - cx.s0()[S_VDS];
                    vsbd = vsbs - vds;
                    vsbd = devpnjlim(vsbd, vsbdo, CONSTVT0, m.vcrit, &mut Check2);
                    vsbs = vsbd + vds;
                    if (Check1 == 0.0) && (Check2 == 0.0) {
                        Check = 0.0;
                    } else {
                        Check = 1.0;
                    }
                }
            }
        }
    }
    if go == Go::Main {
        'main: {
            vbd = vbs - vds;
            vgd = vgs - vds;
            vgb = vgs - vbs;
            vged = vges - vds;
            vgmd = vgms - vds;
            vgmb = vgms - vbs;
            vdbd = vdbs - vds;
            vbs_jct = (if (!(h.rbodymod != 0.0)) { vbs } else { vsbs });
            vbd_jct = (if (!(h.rbodymod != 0.0)) { vbd } else { vdbd });
            Nvtms = m.vtm * m.sjctemissioncoeff;
            if (h.aseff <= 0.0) && (h.pseff <= 0.0) {
                SourceSatCurrent = 1.0e-14;
            } else {
                SourceSatCurrent = h.aseff * m.sjcttempsatcurdensity
                    + h.pseff * m.sjctsidewalltempsatcurdensity
                    + pp.weffcj * h.nf * m.sjctgatesidewalltempsatcurdensity;
            }
            if SourceSatCurrent <= 0.0 {
                h.gbs = cx.gmin();
                h.cbs = h.gbs * vbs_jct;
            } else {
                if m.diomod == 0.0 {
                    evbs = exp(vbs_jct / Nvtms);
                    T1 = m.xjbvs * exp(-(m.bvs + vbs_jct) / Nvtms);
                    h.gbs = SourceSatCurrent * (evbs + T1) / Nvtms + cx.gmin();
                    h.cbs = SourceSatCurrent * (evbs + h.xexpbvs - T1 - 1.0) + cx.gmin() * vbs_jct;
                } else if m.diomod == 1.0 {
                    T2 = vbs_jct / Nvtms;
                    if T2 < -EXP_THRESHOLD {
                        h.gbs = cx.gmin();
                        h.cbs = SourceSatCurrent * (MIN_EXP - 1.0) + cx.gmin() * vbs_jct;
                    } else if vbs_jct <= h.vjsmfwd {
                        evbs = exp(T2);
                        h.gbs = SourceSatCurrent * evbs / Nvtms + cx.gmin();
                        h.cbs = SourceSatCurrent * (evbs - 1.0) + cx.gmin() * vbs_jct;
                    } else {
                        T0 = h.ivjsmfwd / Nvtms;
                        h.gbs = T0 + cx.gmin();
                        h.cbs = h.ivjsmfwd - SourceSatCurrent
                            + T0 * (vbs_jct - h.vjsmfwd)
                            + cx.gmin() * vbs_jct;
                    }
                } else if m.diomod == 2.0 {
                    if vbs_jct < h.vjsmrev {
                        T0 = vbs_jct / Nvtms;
                        if T0 < -EXP_THRESHOLD {
                            evbs = MIN_EXP;
                            devbs_dvb = 0.0;
                        } else {
                            evbs = exp(T0);
                            devbs_dvb = evbs / Nvtms;
                        }
                        T1 = evbs - 1.0;
                        T2 = h.ivjsmrev + h.sslprev * (vbs_jct - h.vjsmrev);
                        h.gbs = devbs_dvb * T2 + T1 * h.sslprev + cx.gmin();
                        h.cbs = T1 * T2 + cx.gmin() * vbs_jct;
                    } else if vbs_jct <= h.vjsmfwd {
                        T0 = vbs_jct / Nvtms;
                        if T0 < -EXP_THRESHOLD {
                            evbs = MIN_EXP;
                            devbs_dvb = 0.0;
                        } else {
                            evbs = exp(T0);
                            devbs_dvb = evbs / Nvtms;
                        }
                        T1 = (m.bvs + vbs_jct) / Nvtms;
                        if T1 > EXP_THRESHOLD {
                            T2 = MIN_EXP;
                            T3 = 0.0;
                        } else {
                            T2 = exp(-T1);
                            T3 = -T2 / Nvtms;
                        }
                        h.gbs = SourceSatCurrent * (devbs_dvb - m.xjbvs * T3) + cx.gmin();
                        h.cbs = SourceSatCurrent * (evbs + h.xexpbvs - 1.0 - m.xjbvs * T2)
                            + cx.gmin() * vbs_jct;
                    } else {
                        h.gbs = h.sslpfwd + cx.gmin();
                        h.cbs =
                            h.ivjsmfwd + h.sslpfwd * (vbs_jct - h.vjsmfwd) + cx.gmin() * vbs_jct;
                    }
                }
            }
            Nvtmd = m.vtm * m.djctemissioncoeff;
            if (h.adeff <= 0.0) && (h.pdeff <= 0.0) {
                DrainSatCurrent = 1.0e-14;
            } else {
                DrainSatCurrent = h.adeff * m.djcttempsatcurdensity
                    + h.pdeff * m.djctsidewalltempsatcurdensity
                    + pp.weffcj * h.nf * m.djctgatesidewalltempsatcurdensity;
            }
            if DrainSatCurrent <= 0.0 {
                h.gbd = cx.gmin();
                h.cbd = h.gbd * vbd_jct;
            } else {
                if m.diomod == 0.0 {
                    evbd = exp(vbd_jct / Nvtmd);
                    T1 = m.xjbvd * exp(-(m.bvd + vbd_jct) / Nvtmd);
                    h.gbd = DrainSatCurrent * (evbd + T1) / Nvtmd + cx.gmin();
                    h.cbd = DrainSatCurrent * (evbd + h.xexpbvd - T1 - 1.0) + cx.gmin() * vbd_jct;
                } else if m.diomod == 1.0 {
                    T2 = vbd_jct / Nvtmd;
                    if T2 < -EXP_THRESHOLD {
                        h.gbd = cx.gmin();
                        h.cbd = DrainSatCurrent * (MIN_EXP - 1.0) + cx.gmin() * vbd_jct;
                    } else if vbd_jct <= h.vjdmfwd {
                        evbd = exp(T2);
                        h.gbd = DrainSatCurrent * evbd / Nvtmd + cx.gmin();
                        h.cbd = DrainSatCurrent * (evbd - 1.0) + cx.gmin() * vbd_jct;
                    } else {
                        T0 = h.ivjdmfwd / Nvtmd;
                        h.gbd = T0 + cx.gmin();
                        h.cbd = h.ivjdmfwd - DrainSatCurrent
                            + T0 * (vbd_jct - h.vjdmfwd)
                            + cx.gmin() * vbd_jct;
                    }
                } else if m.diomod == 2.0 {
                    if vbd_jct < h.vjdmrev {
                        T0 = vbd_jct / Nvtmd;
                        if T0 < -EXP_THRESHOLD {
                            evbd = MIN_EXP;
                            devbd_dvb = 0.0;
                        } else {
                            evbd = exp(T0);
                            devbd_dvb = evbd / Nvtmd;
                        }
                        T1 = evbd - 1.0;
                        T2 = h.ivjdmrev + h.dslprev * (vbd_jct - h.vjdmrev);
                        h.gbd = devbd_dvb * T2 + T1 * h.dslprev + cx.gmin();
                        h.cbd = T1 * T2 + cx.gmin() * vbd_jct;
                    } else if vbd_jct <= h.vjdmfwd {
                        T0 = vbd_jct / Nvtmd;
                        if T0 < -EXP_THRESHOLD {
                            evbd = MIN_EXP;
                            devbd_dvb = 0.0;
                        } else {
                            evbd = exp(T0);
                            devbd_dvb = evbd / Nvtmd;
                        }
                        T1 = (m.bvd + vbd_jct) / Nvtmd;
                        if T1 > EXP_THRESHOLD {
                            T2 = MIN_EXP;
                            T3 = 0.0;
                        } else {
                            T2 = exp(-T1);
                            T3 = -T2 / Nvtmd;
                        }
                        h.gbd = DrainSatCurrent * (devbd_dvb - m.xjbvd * T3) + cx.gmin();
                        h.cbd = DrainSatCurrent * (evbd + h.xexpbvd - 1.0 - m.xjbvd * T2)
                            + cx.gmin() * vbd_jct;
                    } else {
                        h.gbd = h.dslpfwd + cx.gmin();
                        h.cbd =
                            h.ivjdmfwd + h.dslpfwd * (vbd_jct - h.vjdmfwd) + cx.gmin() * vbd_jct;
                    }
                }
            }
            Nvtmrssws = m.vtm0 * m.njtsswstemp;
            Nvtmrsswgs = m.vtm0 * m.njtsswgstemp;
            Nvtmrss = m.vtm0 * m.njtsstemp;
            Nvtmrsswd = m.vtm0 * m.njtsswdtemp;
            Nvtmrsswgd = m.vtm0 * m.njtsswgdtemp;
            Nvtmrsd = m.vtm0 * m.njtsdtemp;
            // Trap-assisted tunneling (TAT) junction currents. With all six *temprevsatcur == 0
            // the block adds 0*x terms to gbs/cbs/gbd/cbd, so it is skipped when that is provably
            // a bitwise no-op (bit-identical, bsim4eval2): every x is finite (`tat_finite`: vts*
            // and Nvtmr* in [1e-6, 1e6], |vbs_jct|, |vbd_jct| <= 1e6 bound every T*/dT* far below
            // overflow), so each product is +-0 and so is their sum; and gbs/cbs/gbd/cbd are
            // finite and != 0, so `+= +-0` / `-= +-0` leaves them unchanged (only a 0.0 target
            // could flip its sign). The T0..T6/T9/T10/dT0..dT6_dVb values the block leaves behind
            // are dead after it (checked with rustc's liveness lint: probes assigned right after
            // the block are all "never read").
            let tat_skip = h.sjcttemprevsatcur == 0.0
                && h.djcttemprevsatcur == 0.0
                && h.sswtemprevsatcur == 0.0
                && h.dswtemprevsatcur == 0.0
                && h.sswgtemprevsatcur == 0.0
                && h.dswgtemprevsatcur == 0.0
                && tat_finite(
                    [m.vtss, m.vtsd, m.vtssws, m.vtsswd, m.vtsswgs, m.vtsswgd],
                    [
                        Nvtmrss, Nvtmrsd, Nvtmrssws, Nvtmrsswd, Nvtmrsswgs, Nvtmrsswgd,
                    ],
                    vbs_jct,
                    vbd_jct,
                )
                && nonzero_finite(h.gbs)
                && nonzero_finite(h.cbs)
                && nonzero_finite(h.gbd)
                && nonzero_finite(h.cbd);
            if !tat_skip {
                if (m.vtss - vbs_jct) < (m.vtss * 1.0e-3) {
                    T9 = 1.0e3;
                    T0 = -vbs_jct / Nvtmrss * T9;
                    dexp(T0, &mut T1, &mut T10);
                    dT1_dVb = T10 / Nvtmrss * T9;
                } else {
                    T9 = 1.0 / (m.vtss - vbs_jct);
                    T0 = -vbs_jct / Nvtmrss * m.vtss * T9;
                    dT0_dVb = m.vtss / Nvtmrss * (T9 + vbs_jct * T9 * T9);
                    dexp(T0, &mut T1, &mut T10);
                    dT1_dVb = T10 * dT0_dVb;
                }
                if (m.vtsd - vbd_jct) < (m.vtsd * 1.0e-3) {
                    T9 = 1.0e3;
                    T0 = -vbd_jct / Nvtmrsd * T9;
                    dexp(T0, &mut T2, &mut T10);
                    dT2_dVb = T10 / Nvtmrsd * T9;
                } else {
                    T9 = 1.0 / (m.vtsd - vbd_jct);
                    T0 = -vbd_jct / Nvtmrsd * m.vtsd * T9;
                    dT0_dVb = m.vtsd / Nvtmrsd * (T9 + vbd_jct * T9 * T9);
                    dexp(T0, &mut T2, &mut T10);
                    dT2_dVb = T10 * dT0_dVb;
                }
                if (m.vtssws - vbs_jct) < (m.vtssws * 1.0e-3) {
                    T9 = 1.0e3;
                    T0 = -vbs_jct / Nvtmrssws * T9;
                    dexp(T0, &mut T3, &mut T10);
                    dT3_dVb = T10 / Nvtmrssws * T9;
                } else {
                    T9 = 1.0 / (m.vtssws - vbs_jct);
                    T0 = -vbs_jct / Nvtmrssws * m.vtssws * T9;
                    dT0_dVb = m.vtssws / Nvtmrssws * (T9 + vbs_jct * T9 * T9);
                    dexp(T0, &mut T3, &mut T10);
                    dT3_dVb = T10 * dT0_dVb;
                }
                if (m.vtsswd - vbd_jct) < (m.vtsswd * 1.0e-3) {
                    T9 = 1.0e3;
                    T0 = -vbd_jct / Nvtmrsswd * T9;
                    dexp(T0, &mut T4, &mut T10);
                    dT4_dVb = T10 / Nvtmrsswd * T9;
                } else {
                    T9 = 1.0 / (m.vtsswd - vbd_jct);
                    T0 = -vbd_jct / Nvtmrsswd * m.vtsswd * T9;
                    dT0_dVb = m.vtsswd / Nvtmrsswd * (T9 + vbd_jct * T9 * T9);
                    dexp(T0, &mut T4, &mut T10);
                    dT4_dVb = T10 * dT0_dVb;
                }
                if (m.vtsswgs - vbs_jct) < (m.vtsswgs * 1.0e-3) {
                    T9 = 1.0e3;
                    T0 = -vbs_jct / Nvtmrsswgs * T9;
                    dexp(T0, &mut T5, &mut T10);
                    dT5_dVb = T10 / Nvtmrsswgs * T9;
                } else {
                    T9 = 1.0 / (m.vtsswgs - vbs_jct);
                    T0 = -vbs_jct / Nvtmrsswgs * m.vtsswgs * T9;
                    dT0_dVb = m.vtsswgs / Nvtmrsswgs * (T9 + vbs_jct * T9 * T9);
                    dexp(T0, &mut T5, &mut T10);
                    dT5_dVb = T10 * dT0_dVb;
                }
                if (m.vtsswgd - vbd_jct) < (m.vtsswgd * 1.0e-3) {
                    T9 = 1.0e3;
                    T0 = -vbd_jct / Nvtmrsswgd * T9;
                    dexp(T0, &mut T6, &mut T10);
                    dT6_dVb = T10 / Nvtmrsswgd * T9;
                } else {
                    T9 = 1.0 / (m.vtsswgd - vbd_jct);
                    T0 = -vbd_jct / Nvtmrsswgd * m.vtsswgd * T9;
                    dT0_dVb = m.vtsswgd / Nvtmrsswgd * (T9 + vbd_jct * T9 * T9);
                    dexp(T0, &mut T6, &mut T10);
                    dT6_dVb = T10 * dT0_dVb;
                }
                h.gbs += h.sjcttemprevsatcur * dT1_dVb
                    + h.sswtemprevsatcur * dT3_dVb
                    + h.sswgtemprevsatcur * dT5_dVb;
                h.cbs -= h.sjcttemprevsatcur * (T1 - 1.0)
                    + h.sswtemprevsatcur * (T3 - 1.0)
                    + h.sswgtemprevsatcur * (T5 - 1.0);
                h.gbd += h.djcttemprevsatcur * dT2_dVb
                    + h.dswtemprevsatcur * dT4_dVb
                    + h.dswgtemprevsatcur * dT6_dVb;
                h.cbd -= h.djcttemprevsatcur * (T2 - 1.0)
                    + h.dswtemprevsatcur * (T4 - 1.0)
                    + h.dswgtemprevsatcur * (T6 - 1.0);
            }
            if vds >= 0.0 {
                h.mode = 1.0;
                Vds = vds;
                Vgs = vgs;
                Vbs = vbs;
                Vdb = vds - vbs;
            } else {
                h.mode = -1.0;
                Vds = -vds;
                Vgs = vgd;
                Vbs = vbd;
                Vdb = -vbs;
            }
            if (m.mtrlmod != 0.0) {
                epsrox = 3.9;
                toxe = m.eot;
                epssub = EPS0 * m.epsrsub;
            } else {
                epsrox = m.epsrox;
                toxe = m.toxe;
                epssub = EPSSI;
            }
            T0 = Vbs - h.vbsc - 0.001;
            T1 = sqrt(T0 * T0 - 0.004 * h.vbsc);
            if T0 >= 0.0 {
                Vbseff = h.vbsc + 0.5 * (T0 + T1);
                dVbseff_dVb = 0.5 * (1.0 + T0 / T1);
            } else {
                T2 = -0.002 / (T1 - T0);
                Vbseff = h.vbsc * (1.0 + T2);
                dVbseff_dVb = T2 * h.vbsc / T1;
            }
            T9 = 0.95 * pp.phi;
            T0 = T9 - Vbseff - 0.001;
            T1 = sqrt(T0 * T0 + 0.004 * T9);
            Vbseff = T9 - 0.5 * (T0 + T1);
            dVbseff_dVb *= 0.5 * (1.0 + T0 / T1);
            Phis = pp.phi - Vbseff;
            dPhis_dVb = -1.0;
            sqrtPhis = sqrt(Phis);
            dsqrtPhis_dVb = -0.5 / sqrtPhis;
            Xdep = pp.xdep0 * sqrtPhis / pp.sqrtphi;
            dXdep_dVb = (pp.xdep0 / pp.sqrtphi) * dsqrtPhis_dVb;
            Leff = pp.leff;
            Vtm = m.vtm;
            Vtm0 = m.vtm0;
            T3 = sqrt(Xdep);
            V0 = pp.vbi - pp.phi;
            T0 = pp.dvt2 * Vbseff;
            if T0 >= -0.5 {
                T1 = 1.0 + T0;
                T2 = pp.dvt2;
            } else {
                T4 = 1.0 / (3.0 + 8.0 * T0);
                T1 = (1.0 + 3.0 * T0) * T4;
                T2 = pp.dvt2 * T4 * T4;
            }
            lt1 = m.factor1 * T3 * T1;
            dlt1_dVb = m.factor1 * (0.5 / T3 * T1 * dXdep_dVb + T3 * T2);
            T0 = pp.dvt2w * Vbseff;
            if T0 >= -0.5 {
                T1 = 1.0 + T0;
                T2 = pp.dvt2w;
            } else {
                T4 = 1.0 / (3.0 + 8.0 * T0);
                T1 = (1.0 + 3.0 * T0) * T4;
                T2 = pp.dvt2w * T4 * T4;
            }
            ltw = m.factor1 * T3 * T1;
            dltw_dVb = m.factor1 * (0.5 / T3 * T1 * dXdep_dVb + T3 * T2);
            T0 = pp.dvt1 * Leff / lt1;
            if T0 < EXP_THRESHOLD {
                T1 = exp(T0);
                T2 = T1 - 1.0;
                T3 = T2 * T2;
                T4 = T3 + 2.0 * T1 * MIN_EXP;
                Theta0 = T1 / T4;
                dT1_dVb = -T0 * T1 * dlt1_dVb / lt1;
                dTheta0_dVb = dT1_dVb * (T4 - 2.0 * T1 * (T2 + MIN_EXP)) / T4 / T4;
            } else {
                Theta0 = 1.0 / (MAX_EXP - 2.0);
                dTheta0_dVb = 0.0;
            }
            h.thetavth = pp.dvt0 * Theta0;
            Delt_vth = h.thetavth * V0;
            dDelt_vth_dVb = pp.dvt0 * dTheta0_dVb * V0;
            T0 = pp.dvt1w * pp.weff * Leff / ltw;
            if T0 < EXP_THRESHOLD {
                T1 = exp(T0);
                T2 = T1 - 1.0;
                T3 = T2 * T2;
                T4 = T3 + 2.0 * T1 * MIN_EXP;
                T5 = T1 / T4;
                dT1_dVb = -T0 * T1 * dltw_dVb / ltw;
                dT5_dVb = dT1_dVb * (T4 - 2.0 * T1 * (T2 + MIN_EXP)) / T4 / T4;
            } else {
                T5 = 1.0 / (MAX_EXP - 2.0);
                dT5_dVb = 0.0;
            }
            T0 = pp.dvt0w * T5;
            T2 = T0 * V0;
            dT2_dVb = pp.dvt0w * dT5_dVb * V0;
            TempRatio = cx.temp() / m.tnom - 1.0;
            T0 = sqrt(1.0 + pp.lpe0 / Leff);
            T1 = pp.k1ox * (T0 - 1.0) * pp.sqrtphi
                + (pp.kt1 + pp.kt1l / Leff + pp.kt2 * Vbseff) * TempRatio;
            Vth_NarrowW = toxe * pp.phi / (pp.weff + pp.w0);
            T3 = h.eta0 + pp.etab * Vbseff;
            if T3 < 1.0e-4 {
                T9 = 1.0 / (3.0 - 2.0e4 * T3);
                T3 = (2.0e-4 - T3) * T9;
                T4 = T9 * T9;
            } else {
                T4 = 1.0;
            }
            dDIBL_Sft_dVd = T3 * pp.theta0vb0;
            DIBL_Sft = dDIBL_Sft_dVd * Vds;
            Lpe_Vb = sqrt(1.0 + pp.lpeb / Leff);
            Vth = m.type_ * h.vth0 + (pp.k1ox * sqrtPhis - pp.k1 * pp.sqrtphi) * Lpe_Vb
                - h.k2ox * Vbseff
                - Delt_vth
                - T2
                + (pp.k3 + pp.k3b * Vbseff) * Vth_NarrowW
                + T1
                - DIBL_Sft;
            dVth_dVb = Lpe_Vb * pp.k1ox * dsqrtPhis_dVb - h.k2ox - dDelt_vth_dVb - dT2_dVb
                + pp.k3b * Vth_NarrowW
                - pp.etab * Vds * pp.theta0vb0 * T4
                + pp.kt2 * TempRatio;
            dVth_dVd = -dDIBL_Sft_dVd;
            tmp1 = epssub / Xdep;
            h.nstar = m.vtm / Charge_q * (m.coxe + tmp1 + pp.cit);
            tmp2 = pp.nfactor * tmp1;
            tmp3 = pp.cdsc + pp.cdscb * Vbseff + pp.cdscd * Vds;
            tmp4 = (tmp2 + tmp3 * Theta0 + pp.cit) / m.coxe;
            if tmp4 >= -0.5 {
                n = 1.0 + tmp4;
                dn_dVb =
                    (-tmp2 / Xdep * dXdep_dVb + tmp3 * dTheta0_dVb + pp.cdscb * Theta0) / m.coxe;
                dn_dVd = pp.cdscd * Theta0 / m.coxe;
            } else {
                T0 = 1.0 / (3.0 + 8.0 * tmp4);
                n = (1.0 + 3.0 * tmp4) * T0;
                T0 *= T0;
                dn_dVb = (-tmp2 / Xdep * dXdep_dVb + tmp3 * dTheta0_dVb + pp.cdscb * Theta0)
                    / m.coxe
                    * T0;
                dn_dVd = pp.cdscd * Theta0 / m.coxe * T0;
            }
            if pp.dvtp0 > 0.0 {
                T0 = -pp.dvtp1 * Vds;
                if T0 < -EXP_THRESHOLD {
                    T2 = MIN_EXP;
                    dT2_dVd = 0.0;
                } else {
                    T2 = exp(T0);
                    dT2_dVd = -pp.dvtp1 * T2;
                }
                T3 = Leff + pp.dvtp0 * (1.0 + T2);
                dT3_dVd = pp.dvtp0 * dT2_dVd;
                if m.tempmod < 2.0 {
                    T4 = Vtm * log(Leff / T3);
                    dT4_dVd = -Vtm * dT3_dVd / T3;
                } else {
                    T4 = m.vtm0 * log(Leff / T3);
                    dT4_dVd = -m.vtm0 * dT3_dVd / T3;
                }
                dDITS_Sft_dVd = dn_dVd * T4 + n * dT4_dVd;
                dDITS_Sft_dVb = T4 * dn_dVb;
                Vth -= n * T4;
                dVth_dVd -= dDITS_Sft_dVd;
                dVth_dVb -= dDITS_Sft_dVb;
            }
            h.von = Vth;
            T0 = h.vfb + pp.phi;
            if m.mtrlmod == 0.0 {
                T1 = EPSSI;
            } else {
                T1 = m.epsrgate * EPS0;
            }
            poly_depletion(
                T0,
                pp.ngate,
                T1,
                m.coxe,
                vgs,
                &mut vgs_eff,
                &mut dvgs_eff_dvg,
            );
            poly_depletion(
                T0,
                pp.ngate,
                T1,
                m.coxe,
                vgd,
                &mut vgd_eff,
                &mut dvgd_eff_dvg,
            );
            if h.mode > 0.0 {
                Vgs_eff = vgs_eff;
                dVgs_eff_dVg = dvgs_eff_dvg;
            } else {
                Vgs_eff = vgd_eff;
                dVgs_eff_dVg = dvgd_eff_dvg;
            }
            h.vgs_eff = vgs_eff;
            h.vgd_eff = vgd_eff;
            h.dvgs_eff_dvg = dvgs_eff_dvg;
            h.dvgd_eff_dvg = dvgd_eff_dvg;
            Vgst = Vgs_eff - Vth;
            T0 = n * Vtm;
            T1 = pp.mstar * Vgst;
            T2 = T1 / T0;
            if T2 > EXP_THRESHOLD {
                T10 = T1;
                dT10_dVg = pp.mstar * dVgs_eff_dVg;
                dT10_dVd = -dVth_dVd * pp.mstar;
                dT10_dVb = -dVth_dVb * pp.mstar;
            } else if T2 < -EXP_THRESHOLD {
                T10 = Vtm * LOG_1P_MIN_EXP;
                dT10_dVg = 0.0;
                dT10_dVd = T10 * dn_dVd;
                dT10_dVb = T10 * dn_dVb;
                T10 *= n;
            } else {
                ExpVgst = exp(T2);
                T3 = Vtm * log(1.0 + ExpVgst);
                T10 = n * T3;
                dT10_dVg = pp.mstar * ExpVgst / (1.0 + ExpVgst);
                dT10_dVb = T3 * dn_dVb - dT10_dVg * (dVth_dVb + Vgst * dn_dVb / n);
                dT10_dVd = T3 * dn_dVd - dT10_dVg * (dVth_dVd + Vgst * dn_dVd / n);
                dT10_dVg *= dVgs_eff_dVg;
            }
            T1 = pp.voffcbn - (1.0 - pp.mstar) * Vgst;
            T2 = T1 / T0;
            if T2 < -EXP_THRESHOLD {
                T3 = m.coxe * MIN_EXP / pp.cdep0;
                T9 = pp.mstar + T3 * n;
                dT9_dVg = 0.0;
                dT9_dVd = dn_dVd * T3;
                dT9_dVb = dn_dVb * T3;
            } else if T2 > EXP_THRESHOLD {
                T3 = m.coxe * MAX_EXP / pp.cdep0;
                T9 = pp.mstar + T3 * n;
                dT9_dVg = 0.0;
                dT9_dVd = dn_dVd * T3;
                dT9_dVb = dn_dVb * T3;
            } else {
                ExpVgst = exp(T2);
                T3 = m.coxe / pp.cdep0;
                T4 = T3 * ExpVgst;
                T5 = T1 * T4 / T0;
                T9 = pp.mstar + n * T4;
                dT9_dVg = T3 * (pp.mstar - 1.0) * ExpVgst / Vtm;
                dT9_dVb = T4 * dn_dVb - dT9_dVg * dVth_dVb - T5 * dn_dVb;
                dT9_dVd = T4 * dn_dVd - dT9_dVg * dVth_dVd - T5 * dn_dVd;
                dT9_dVg *= dVgs_eff_dVg;
            }
            Vgsteff = T10 / T9;
            h.vgsteff = Vgsteff;
            T11 = T9 * T9;
            dVgsteff_dVg = (T9 * dT10_dVg - T10 * dT9_dVg) / T11;
            dVgsteff_dVd = (T9 * dT10_dVd - T10 * dT9_dVd) / T11;
            dVgsteff_dVb = (T9 * dT10_dVb - T10 * dT9_dVb) / T11;
            T9 = sqrtPhis - pp.sqrtphi;
            Weff = pp.weff - 2.0 * (pp.dwg * Vgsteff + pp.dwb * T9);
            dWeff_dVg = -2.0 * pp.dwg;
            dWeff_dVb = -2.0 * pp.dwb * dsqrtPhis_dVb;
            if Weff < 2.0e-8 {
                T0 = 1.0 / (6.0e-8 - 2.0 * Weff);
                Weff = 2.0e-8 * (4.0e-8 - Weff) * T0;
                T0 *= T0 * 4.0e-16;
                dWeff_dVg *= T0;
                dWeff_dVb *= T0;
            }
            if m.rdsmod == 1.0 {
                dRds_dVb = 0.0;
                dRds_dVg = dRds_dVb;
                Rds = dRds_dVg;
            } else {
                T0 = 1.0 + pp.prwg * Vgsteff;
                dT0_dVg = -pp.prwg / T0 / T0;
                T1 = pp.prwb * T9;
                dT1_dVb = pp.prwb * dsqrtPhis_dVb;
                T2 = 1.0 / T0 + T1;
                T3 = T2 + sqrt(T2 * T2 + 0.01);
                dT3_dVg = 1.0 + T2 / (T3 - T2);
                dT3_dVb = dT3_dVg * dT1_dVb;
                dT3_dVg *= dT0_dVg;
                T4 = pp.rds0 * 0.5;
                Rds = pp.rdswmin + T3 * T4;
                dRds_dVg = T4 * dT3_dVg;
                dRds_dVb = T4 * dT3_dVb;
                if Rds > 0.0 {
                    h.grdsw = 1.0 / Rds;
                } else {
                    h.grdsw = 0.0;
                }
            }
            T9 = 0.5 * pp.k1ox * Lpe_Vb / sqrtPhis;
            T1 = T9 + h.k2ox - pp.k3b * Vth_NarrowW;
            dT1_dVb = -T9 / sqrtPhis * dsqrtPhis_dVb;
            T9 = sqrt(pp.xj * Xdep);
            tmp1 = Leff + 2.0 * T9;
            T5 = Leff / tmp1;
            tmp2 = pp.a0 * T5;
            tmp3 = pp.weff + pp.b1;
            tmp4 = pp.b0 / tmp3;
            T2 = tmp2 + tmp4;
            dT2_dVb = -T9 / tmp1 / Xdep * dXdep_dVb;
            T6 = T5 * T5;
            T7 = T5 * T6;
            Abulk0 = 1.0 + T1 * T2;
            dAbulk0_dVb = T1 * tmp2 * dT2_dVb + T2 * dT1_dVb;
            T8 = pp.ags * pp.a0 * T7;
            dAbulk_dVg = -T1 * T8;
            Abulk = Abulk0 + dAbulk_dVg * Vgsteff;
            dAbulk_dVb = dAbulk0_dVb - T8 * Vgsteff * (dT1_dVb + 3.0 * T1 * dT2_dVb);
            if Abulk0 < 0.1 {
                T9 = 1.0 / (3.0 - 20.0 * Abulk0);
                Abulk0 = (0.2 - Abulk0) * T9;
                dAbulk0_dVb *= T9 * T9;
            }
            if Abulk < 0.1 {
                T9 = 1.0 / (3.0 - 20.0 * Abulk);
                Abulk = (0.2 - Abulk) * T9;
                T10 = T9 * T9;
                dAbulk_dVb *= T10;
                dAbulk_dVg *= T10;
            }
            h.abulk = Abulk;
            T2 = pp.keta * Vbseff;
            if T2 >= -0.9 {
                T0 = 1.0 / (1.0 + T2);
                dT0_dVb = -pp.keta * T0 * T0;
            } else {
                T1 = 1.0 / (0.8 + T2);
                T0 = (17.0 + 20.0 * T2) * T1;
                dT0_dVb = -pp.keta * T1 * T1;
            }
            dAbulk_dVg *= T0;
            dAbulk_dVb = dAbulk_dVb * T0 + Abulk * dT0_dVb;
            dAbulk0_dVb = dAbulk0_dVb * T0 + Abulk0 * dT0_dVb;
            Abulk *= T0;
            Abulk0 *= T0;
            if (m.mtrlmod != 0.0) {
                T14 = 2.0 * m.type_ * (m.phig - m.easub - 0.5 * m.eg0 + 0.45);
            } else {
                T14 = 0.0;
            }
            if m.mobmod == 0.0 {
                T0 = Vgsteff + Vth + Vth - T14;
                T2 = pp.ua + pp.uc * Vbseff;
                T3 = T0 / toxe;
                T12 = sqrt(Vth * Vth + 0.0001);
                T9 = 1.0 / (Vgsteff + 2.0 * T12);
                T10 = T9 * toxe;
                T8 = pp.ud * T10 * T10 * Vth;
                T6 = T8 * Vth;
                T5 = T3 * (T2 + pp.ub * T3) + T6;
                T7 = -2.0 * T6 * T9;
                T11 = T7 * Vth / T12;
                dDenomi_dVg = (T2 + 2.0 * pp.ub * T3) / toxe;
                T13 = 2.0 * (dDenomi_dVg + T11 + T8);
                dDenomi_dVd = T13 * dVth_dVd;
                dDenomi_dVb = T13 * dVth_dVb + pp.uc * T3;
                dDenomi_dVg += T7;
            } else if m.mobmod == 1.0 {
                T0 = Vgsteff + Vth + Vth - T14;
                T2 = 1.0 + pp.uc * Vbseff;
                T3 = T0 / toxe;
                T4 = T3 * (pp.ua + pp.ub * T3);
                T12 = sqrt(Vth * Vth + 0.0001);
                T9 = 1.0 / (Vgsteff + 2.0 * T12);
                T10 = T9 * toxe;
                T8 = pp.ud * T10 * T10 * Vth;
                T6 = T8 * Vth;
                T5 = T4 * T2 + T6;
                T7 = -2.0 * T6 * T9;
                T11 = T7 * Vth / T12;
                dDenomi_dVg = (pp.ua + 2.0 * pp.ub * T3) * T2 / toxe;
                T13 = 2.0 * (dDenomi_dVg + T11 + T8);
                dDenomi_dVd = T13 * dVth_dVd;
                dDenomi_dVb = T13 * dVth_dVb + pp.uc * T4;
                dDenomi_dVg += T7;
            } else {
                T0 = (Vgsteff + h.vtfbphi1) / toxe;
                T1 = exp(pp.eu * log(T0));
                dT1_dVg = T1 * pp.eu / T0 / toxe;
                T2 = pp.ua + pp.uc * Vbseff;
                T3 = T0 / toxe;
                T12 = sqrt(Vth * Vth + 0.0001);
                T9 = 1.0 / (Vgsteff + 2.0 * T12);
                T10 = T9 * toxe;
                T8 = pp.ud * T10 * T10 * Vth;
                T6 = T8 * Vth;
                T5 = T1 * T2 + T6;
                T7 = -2.0 * T6 * T9;
                T11 = T7 * Vth / T12;
                dDenomi_dVg = T2 * dT1_dVg + T7;
                T13 = 2.0 * (T11 + T8);
                dDenomi_dVd = T13 * dVth_dVd;
                dDenomi_dVb = T13 * dVth_dVb + T1 * pp.uc;
            }
            if T5 >= -0.8 {
                Denomi = 1.0 + T5;
            } else {
                T9 = 1.0 / (7.0 + 10.0 * T5);
                Denomi = (0.6 + T5) * T9;
                T9 *= T9;
                dDenomi_dVg *= T9;
                dDenomi_dVd *= T9;
                dDenomi_dVb *= T9;
            }
            ueff = h.u0temp / Denomi;
            h.ueff = ueff;
            T9 = -ueff / Denomi;
            dueff_dVg = T9 * dDenomi_dVg;
            dueff_dVd = T9 * dDenomi_dVd;
            dueff_dVb = T9 * dDenomi_dVb;
            WVCox = Weff * h.vsattemp * m.coxe;
            WVCoxRds = WVCox * Rds;
            Esat = 2.0 * h.vsattemp / ueff;
            EsatL = Esat * Leff;
            h.esatl = EsatL;
            T0 = -EsatL / ueff;
            dEsatL_dVg = T0 * dueff_dVg;
            dEsatL_dVd = T0 * dueff_dVd;
            dEsatL_dVb = T0 * dueff_dVb;
            a1 = pp.a1;
            if a1 == 0.0 {
                Lambda = pp.a2;
                dLambda_dVg = 0.0;
            } else if a1 > 0.0 {
                T0 = 1.0 - pp.a2;
                T1 = T0 - pp.a1 * Vgsteff - 0.0001;
                T2 = sqrt(T1 * T1 + 0.0004 * T0);
                Lambda = pp.a2 + T0 - 0.5 * (T1 + T2);
                dLambda_dVg = 0.5 * pp.a1 * (1.0 + T1 / T2);
            } else {
                T1 = pp.a2 + pp.a1 * Vgsteff - 0.0001;
                T2 = sqrt(T1 * T1 + 0.0004 * pp.a2);
                Lambda = 0.5 * (T1 + T2);
                dLambda_dVg = 0.5 * pp.a1 * (1.0 + T1 / T2);
            }
            Vgst2Vtm = Vgsteff + 2.0 * Vtm;
            if Rds > 0.0 {
                tmp2 = dRds_dVg / Rds + dWeff_dVg / Weff;
                tmp3 = dRds_dVb / Rds + dWeff_dVb / Weff;
            } else {
                tmp2 = dWeff_dVg / Weff;
                tmp3 = dWeff_dVb / Weff;
            }
            if (Rds == 0.0) && (Lambda == 1.0) {
                T0 = 1.0 / (Abulk * EsatL + Vgst2Vtm);
                tmp1 = 0.0;
                T1 = T0 * T0;
                T2 = Vgst2Vtm * T0;
                T3 = EsatL * Vgst2Vtm;
                Vdsat = T3 * T0;
                dT0_dVg = -(Abulk * dEsatL_dVg + EsatL * dAbulk_dVg + 1.0) * T1;
                dT0_dVd = -(Abulk * dEsatL_dVd) * T1;
                dT0_dVb = -(Abulk * dEsatL_dVb + dAbulk_dVb * EsatL) * T1;
                dVdsat_dVg = T3 * dT0_dVg + T2 * dEsatL_dVg + EsatL * T0;
                dVdsat_dVd = T3 * dT0_dVd + T2 * dEsatL_dVd;
                dVdsat_dVb = T3 * dT0_dVb + T2 * dEsatL_dVb;
            } else {
                tmp1 = dLambda_dVg / (Lambda * Lambda);
                T9 = Abulk * WVCoxRds;
                T8 = Abulk * T9;
                T7 = Vgst2Vtm * T9;
                T6 = Vgst2Vtm * WVCoxRds;
                T0 = 2.0 * Abulk * (T9 - 1.0 + 1.0 / Lambda);
                dT0_dVg =
                    2.0 * (T8 * tmp2 - Abulk * tmp1 + (2.0 * T9 + 1.0 / Lambda - 1.0) * dAbulk_dVg);
                dT0_dVb = 2.0
                    * (T8 * (2.0 / Abulk * dAbulk_dVb + tmp3) + (1.0 / Lambda - 1.0) * dAbulk_dVb);
                dT0_dVd = 0.0;
                T1 = Vgst2Vtm * (2.0 / Lambda - 1.0) + Abulk * EsatL + 3.0 * T7;
                dT1_dVg = (2.0 / Lambda - 1.0) - 2.0 * Vgst2Vtm * tmp1
                    + Abulk * dEsatL_dVg
                    + EsatL * dAbulk_dVg
                    + 3.0 * (T9 + T7 * tmp2 + T6 * dAbulk_dVg);
                dT1_dVb =
                    Abulk * dEsatL_dVb + EsatL * dAbulk_dVb + 3.0 * (T6 * dAbulk_dVb + T7 * tmp3);
                dT1_dVd = Abulk * dEsatL_dVd;
                T2 = Vgst2Vtm * (EsatL + 2.0 * T6);
                dT2_dVg = EsatL + Vgst2Vtm * dEsatL_dVg + T6 * (4.0 + 2.0 * Vgst2Vtm * tmp2);
                dT2_dVb = Vgst2Vtm * (dEsatL_dVb + 2.0 * T6 * tmp3);
                dT2_dVd = Vgst2Vtm * dEsatL_dVd;
                T3 = sqrt(T1 * T1 - 2.0 * T0 * T2);
                Vdsat = (T1 - T3) / T0;
                dT3_dVg = (T1 * dT1_dVg - 2.0 * (T0 * dT2_dVg + T2 * dT0_dVg)) / T3;
                dT3_dVd = (T1 * dT1_dVd - 2.0 * (T0 * dT2_dVd + T2 * dT0_dVd)) / T3;
                dT3_dVb = (T1 * dT1_dVb - 2.0 * (T0 * dT2_dVb + T2 * dT0_dVb)) / T3;
                dVdsat_dVg =
                    (dT1_dVg - (T1 * dT1_dVg - dT0_dVg * T2 - T0 * dT2_dVg) / T3 - Vdsat * dT0_dVg)
                        / T0;
                dVdsat_dVb =
                    (dT1_dVb - (T1 * dT1_dVb - dT0_dVb * T2 - T0 * dT2_dVb) / T3 - Vdsat * dT0_dVb)
                        / T0;
                dVdsat_dVd = (dT1_dVd - (T1 * dT1_dVd - T0 * dT2_dVd) / T3) / T0;
            }
            h.vdsat = Vdsat;
            T1 = Vdsat - Vds - pp.delta;
            dT1_dVg = dVdsat_dVg;
            dT1_dVd = dVdsat_dVd - 1.0;
            dT1_dVb = dVdsat_dVb;
            T2 = sqrt(T1 * T1 + 4.0 * pp.delta * Vdsat);
            T0 = T1 / T2;
            T9 = 2.0 * pp.delta;
            T3 = T9 / T2;
            dT2_dVg = T0 * dT1_dVg + T3 * dVdsat_dVg;
            dT2_dVd = T0 * dT1_dVd + T3 * dVdsat_dVd;
            dT2_dVb = T0 * dT1_dVb + T3 * dVdsat_dVb;
            if T1 >= 0.0 {
                Vdseff = Vdsat - 0.5 * (T1 + T2);
                dVdseff_dVg = dVdsat_dVg - 0.5 * (dT1_dVg + dT2_dVg);
                dVdseff_dVd = dVdsat_dVd - 0.5 * (dT1_dVd + dT2_dVd);
                dVdseff_dVb = dVdsat_dVb - 0.5 * (dT1_dVb + dT2_dVb);
            } else {
                T4 = T9 / (T2 - T1);
                T5 = 1.0 - T4;
                T6 = Vdsat * T4 / (T2 - T1);
                Vdseff = Vdsat * T5;
                dVdseff_dVg = dVdsat_dVg * T5 + T6 * (dT2_dVg - dT1_dVg);
                dVdseff_dVd = dVdsat_dVd * T5 + T6 * (dT2_dVd - dT1_dVd);
                dVdseff_dVb = dVdsat_dVb * T5 + T6 * (dT2_dVb - dT1_dVb);
            }
            if Vds == 0.0 {
                Vdseff = 0.0;
                dVdseff_dVg = 0.0;
                dVdseff_dVb = 0.0;
            }
            if Vdseff > Vds {
                Vdseff = Vds;
            }
            diffVds = Vds - Vdseff;
            h.vdseff = Vdseff;
            if (m.lambda_given) && (m.lambda > 0.0) {
                T1 = Leff * ueff;
                T2 = pp.lambda / T1;
                T3 = -T2 / T1 * Leff;
                dT2_dVd = T3 * dueff_dVd;
                dT2_dVg = T3 * dueff_dVg;
                dT2_dVb = T3 * dueff_dVb;
                T5 = 1.0 / (Esat * pp.litl);
                T4 = -T5 / EsatL;
                dT5_dVg = dEsatL_dVg * T4;
                dT5_dVd = dEsatL_dVd * T4;
                dT5_dVb = dEsatL_dVb * T4;
                T6 = 1.0 + diffVds * T5;
                dT6_dVg = dT5_dVg * diffVds - dVdseff_dVg * T5;
                dT6_dVd = dT5_dVd * diffVds + (1.0 - dVdseff_dVd) * T5;
                dT6_dVb = dT5_dVb * diffVds - dVdseff_dVb * T5;
                T7 = 2.0 / (T6 * T6 + 1.0);
                T8 = 1.0 - T7;
                T9 = T6 * T7 * T7;
                dT8_dVg = T9 * dT6_dVg;
                dT8_dVd = T9 * dT6_dVd;
                dT8_dVb = T9 * dT6_dVb;
                T10 = 1.0 + T2 * T8;
                dT10_dVg = dT2_dVg * T8 + T2 * dT8_dVg;
                dT10_dVd = dT2_dVd * T8 + T2 * dT8_dVd;
                dT10_dVb = dT2_dVb * T8 + T2 * dT8_dVb;
                if T10 == 1.0 {
                    dT10_dVb = 0.0;
                    dT10_dVd = dT10_dVb;
                    dT10_dVg = dT10_dVd;
                }
                dEsatL_dVg *= T10;
                dEsatL_dVg += EsatL * dT10_dVg;
                dEsatL_dVd *= T10;
                dEsatL_dVd += EsatL * dT10_dVd;
                dEsatL_dVb *= T10;
                dEsatL_dVb += EsatL * dT10_dVb;
                EsatL *= T10;
                h.esatl = EsatL;
            }
            tmp4 = 1.0 - 0.5 * Abulk * Vdsat / Vgst2Vtm;
            T9 = WVCoxRds * Vgsteff;
            T8 = T9 / Vgst2Vtm;
            T0 = EsatL + Vdsat + 2.0 * T9 * tmp4;
            T7 = 2.0 * WVCoxRds * tmp4;
            dT0_dVg = dEsatL_dVg + dVdsat_dVg + T7 * (1.0 + tmp2 * Vgsteff)
                - T8 * (Abulk * dVdsat_dVg - Abulk * Vdsat / Vgst2Vtm + Vdsat * dAbulk_dVg);
            dT0_dVb = dEsatL_dVb + dVdsat_dVb + T7 * tmp3 * Vgsteff
                - T8 * (dAbulk_dVb * Vdsat + Abulk * dVdsat_dVb);
            dT0_dVd = dEsatL_dVd + dVdsat_dVd - T8 * Abulk * dVdsat_dVd;
            T9 = WVCoxRds * Abulk;
            T1 = 2.0 / Lambda - 1.0 + T9;
            dT1_dVg = -2.0 * tmp1 + WVCoxRds * (Abulk * tmp2 + dAbulk_dVg);
            dT1_dVb = dAbulk_dVb * WVCoxRds + T9 * tmp3;
            Vasat = T0 / T1;
            dVasat_dVg = (dT0_dVg - Vasat * dT1_dVg) / T1;
            dVasat_dVb = (dT0_dVb - Vasat * dT1_dVb) / T1;
            dVasat_dVd = dT0_dVd / T1;
            tmp1 = h.vtfbphi2;
            tmp2 = 2.0e8 * m.toxp;
            dT0_dVg = 1.0 / tmp2;
            T0 = (Vgsteff + tmp1) * dT0_dVg;
            tmp3 = exp(m.bdos * 0.7 * log(T0));
            T1 = 1.0 + tmp3;
            T2 = m.bdos * 0.7 * tmp3 / T0;
            Tcen = m.ados * 1.9e-9 / T1;
            dTcen_dVg = -Tcen * T2 * dT0_dVg / T1;
            Coxeff = epssub * m.coxp / (epssub + m.coxp * Tcen);
            dCoxeff_dVg = -Coxeff * Coxeff * dTcen_dVg / epssub;
            CoxeffWovL = Coxeff * Weff / Leff;
            beta = ueff * CoxeffWovL;
            T3 = ueff / Leff;
            dbeta_dVg = CoxeffWovL * dueff_dVg + T3 * (Weff * dCoxeff_dVg + Coxeff * dWeff_dVg);
            dbeta_dVd = CoxeffWovL * dueff_dVd;
            dbeta_dVb = CoxeffWovL * dueff_dVb + T3 * Coxeff * dWeff_dVb;
            h.abovvgst2vtm = Abulk / Vgst2Vtm;
            T0 = 1.0 - 0.5 * Vdseff * h.abovvgst2vtm;
            dT0_dVg = -0.5
                * (Abulk * dVdseff_dVg - Abulk * Vdseff / Vgst2Vtm + Vdseff * dAbulk_dVg)
                / Vgst2Vtm;
            dT0_dVd = -0.5 * Abulk * dVdseff_dVd / Vgst2Vtm;
            dT0_dVb = -0.5 * (Abulk * dVdseff_dVb + dAbulk_dVb * Vdseff) / Vgst2Vtm;
            fgche1 = Vgsteff * T0;
            dfgche1_dVg = Vgsteff * dT0_dVg + T0;
            dfgche1_dVd = Vgsteff * dT0_dVd;
            dfgche1_dVb = Vgsteff * dT0_dVb;
            T9 = Vdseff / EsatL;
            fgche2 = 1.0 + T9;
            dfgche2_dVg = (dVdseff_dVg - T9 * dEsatL_dVg) / EsatL;
            dfgche2_dVd = (dVdseff_dVd - T9 * dEsatL_dVd) / EsatL;
            dfgche2_dVb = (dVdseff_dVb - T9 * dEsatL_dVb) / EsatL;
            gche = beta * fgche1 / fgche2;
            dgche_dVg = (beta * dfgche1_dVg + fgche1 * dbeta_dVg - gche * dfgche2_dVg) / fgche2;
            dgche_dVd = (beta * dfgche1_dVd + fgche1 * dbeta_dVd - gche * dfgche2_dVd) / fgche2;
            dgche_dVb = (beta * dfgche1_dVb + fgche1 * dbeta_dVb - gche * dfgche2_dVb) / fgche2;
            T0 = 1.0 + gche * Rds;
            Idl = gche / T0;
            T1 = (1.0 - Idl * Rds) / T0;
            T2 = Idl * Idl;
            dIdl_dVg = T1 * dgche_dVg - T2 * dRds_dVg;
            dIdl_dVd = T1 * dgche_dVd;
            dIdl_dVb = T1 * dgche_dVb - T2 * dRds_dVb;
            if pp.fprout <= 0.0 {
                FP = 1.0;
                dFP_dVg = 0.0;
            } else {
                T9 = pp.fprout * sqrt(Leff) / Vgst2Vtm;
                FP = 1.0 / (1.0 + T9);
                dFP_dVg = FP * FP * T9 / Vgst2Vtm;
            }
            T8 = pp.pvag / EsatL;
            T9 = T8 * Vgsteff;
            if T9 > -0.9 {
                PvagTerm = 1.0 + T9;
                dPvagTerm_dVg = T8 * (1.0 - Vgsteff * dEsatL_dVg / EsatL);
                dPvagTerm_dVb = -T9 * dEsatL_dVb / EsatL;
                dPvagTerm_dVd = -T9 * dEsatL_dVd / EsatL;
            } else {
                T4 = 1.0 / (17.0 + 20.0 * T9);
                PvagTerm = (0.8 + T9) * T4;
                T4 *= T4;
                dPvagTerm_dVg = T8 * (1.0 - Vgsteff * dEsatL_dVg / EsatL) * T4;
                T9 *= T4 / EsatL;
                dPvagTerm_dVb = -T9 * dEsatL_dVb;
                dPvagTerm_dVd = -T9 * dEsatL_dVd;
            }
            if (pp.pclm > MIN_EXP) && (diffVds > 1.0e-10) {
                T0 = 1.0 + Rds * Idl;
                dT0_dVg = dRds_dVg * Idl + Rds * dIdl_dVg;
                dT0_dVd = Rds * dIdl_dVd;
                dT0_dVb = dRds_dVb * Idl + Rds * dIdl_dVb;
                T2 = Vdsat / Esat;
                T1 = Leff + T2;
                dT1_dVg = (dVdsat_dVg - T2 * dEsatL_dVg / Leff) / Esat;
                dT1_dVd = (dVdsat_dVd - T2 * dEsatL_dVd / Leff) / Esat;
                dT1_dVb = (dVdsat_dVb - T2 * dEsatL_dVb / Leff) / Esat;
                Cclm = FP * PvagTerm * T0 * T1 / (pp.pclm * pp.litl);
                dCclm_dVg =
                    Cclm * (dFP_dVg / FP + dPvagTerm_dVg / PvagTerm + dT0_dVg / T0 + dT1_dVg / T1);
                dCclm_dVb = Cclm * (dPvagTerm_dVb / PvagTerm + dT0_dVb / T0 + dT1_dVb / T1);
                dCclm_dVd = Cclm * (dPvagTerm_dVd / PvagTerm + dT0_dVd / T0 + dT1_dVd / T1);
                VACLM = Cclm * diffVds;
                dVACLM_dVg = dCclm_dVg * diffVds - dVdseff_dVg * Cclm;
                dVACLM_dVb = dCclm_dVb * diffVds - dVdseff_dVb * Cclm;
                dVACLM_dVd = dCclm_dVd * diffVds + (1.0 - dVdseff_dVd) * Cclm;
            } else {
                Cclm = MAX_EXP;
                VACLM = Cclm;
                dVACLM_dVb = 0.0;
                dVACLM_dVg = dVACLM_dVb;
                dVACLM_dVd = dVACLM_dVg;
                dCclm_dVb = 0.0;
                dCclm_dVg = dCclm_dVb;
                dCclm_dVd = dCclm_dVg;
            }
            if pp.thetarout > MIN_EXP {
                T8 = Abulk * Vdsat;
                T0 = Vgst2Vtm * T8;
                dT0_dVg = Vgst2Vtm * Abulk * dVdsat_dVg + T8 + Vgst2Vtm * Vdsat * dAbulk_dVg;
                dT0_dVb = Vgst2Vtm * (dAbulk_dVb * Vdsat + Abulk * dVdsat_dVb);
                dT0_dVd = Vgst2Vtm * Abulk * dVdsat_dVd;
                T1 = Vgst2Vtm + T8;
                dT1_dVg = 1.0 + Abulk * dVdsat_dVg + Vdsat * dAbulk_dVg;
                dT1_dVb = Abulk * dVdsat_dVb + dAbulk_dVb * Vdsat;
                dT1_dVd = Abulk * dVdsat_dVd;
                T9 = T1 * T1;
                T2 = pp.thetarout;
                VADIBL = (Vgst2Vtm - T0 / T1) / T2;
                dVADIBL_dVg = (1.0 - dT0_dVg / T1 + T0 * dT1_dVg / T9) / T2;
                dVADIBL_dVb = (-dT0_dVb / T1 + T0 * dT1_dVb / T9) / T2;
                dVADIBL_dVd = (-dT0_dVd / T1 + T0 * dT1_dVd / T9) / T2;
                T7 = pp.pdiblb * Vbseff;
                if T7 >= -0.9 {
                    T3 = 1.0 / (1.0 + T7);
                    VADIBL *= T3;
                    dVADIBL_dVg *= T3;
                    dVADIBL_dVb = (dVADIBL_dVb - VADIBL * pp.pdiblb) * T3;
                    dVADIBL_dVd *= T3;
                } else {
                    T4 = 1.0 / (0.8 + T7);
                    T3 = (17.0 + 20.0 * T7) * T4;
                    dVADIBL_dVg *= T3;
                    dVADIBL_dVb = dVADIBL_dVb * T3 - VADIBL * pp.pdiblb * T4 * T4;
                    dVADIBL_dVd *= T3;
                    VADIBL *= T3;
                }
                dVADIBL_dVg = dVADIBL_dVg * PvagTerm + VADIBL * dPvagTerm_dVg;
                dVADIBL_dVb = dVADIBL_dVb * PvagTerm + VADIBL * dPvagTerm_dVb;
                dVADIBL_dVd = dVADIBL_dVd * PvagTerm + VADIBL * dPvagTerm_dVd;
                VADIBL *= PvagTerm;
            } else {
                VADIBL = MAX_EXP;
                dVADIBL_dVb = 0.0;
                dVADIBL_dVg = dVADIBL_dVb;
                dVADIBL_dVd = dVADIBL_dVg;
            }
            Va = Vasat + VACLM;
            dVa_dVg = dVasat_dVg + dVACLM_dVg;
            dVa_dVb = dVasat_dVb + dVACLM_dVb;
            dVa_dVd = dVasat_dVd + dVACLM_dVd;
            T0 = pp.pditsd * Vds;
            if T0 > EXP_THRESHOLD {
                T1 = MAX_EXP;
                dT1_dVd = 0.0;
            } else {
                T1 = exp(T0);
                dT1_dVd = T1 * pp.pditsd;
            }
            if pp.pdits > MIN_EXP {
                T2 = 1.0 + m.pditsl * Leff;
                VADITS = (1.0 + T2 * T1) / pp.pdits;
                dVADITS_dVg = VADITS * dFP_dVg;
                dVADITS_dVd = FP * T2 * dT1_dVd / pp.pdits;
                VADITS *= FP;
            } else {
                VADITS = MAX_EXP;
                dVADITS_dVd = 0.0;
                dVADITS_dVg = dVADITS_dVd;
            }
            if pp.pscbe2 > 0.0 {
                if diffVds > pp.pscbe1 * pp.litl / EXP_THRESHOLD {
                    T0 = pp.pscbe1 * pp.litl / diffVds;
                    VASCBE = Leff * exp(T0) / pp.pscbe2;
                    T1 = T0 * VASCBE / diffVds;
                    dVASCBE_dVg = T1 * dVdseff_dVg;
                    dVASCBE_dVd = -T1 * (1.0 - dVdseff_dVd);
                    dVASCBE_dVb = T1 * dVdseff_dVb;
                } else {
                    VASCBE = MAX_EXP * Leff / pp.pscbe2;
                    dVASCBE_dVb = 0.0;
                    dVASCBE_dVd = dVASCBE_dVb;
                    dVASCBE_dVg = dVASCBE_dVd;
                }
            } else {
                VASCBE = MAX_EXP;
                dVASCBE_dVb = 0.0;
                dVASCBE_dVd = dVASCBE_dVb;
                dVASCBE_dVg = dVASCBE_dVd;
            }
            T9 = diffVds / VADIBL;
            T0 = 1.0 + T9;
            Idsa = Idl * T0;
            dIdsa_dVg = T0 * dIdl_dVg - Idl * (dVdseff_dVg + T9 * dVADIBL_dVg) / VADIBL;
            dIdsa_dVd = T0 * dIdl_dVd + Idl * (1.0 - dVdseff_dVd - T9 * dVADIBL_dVd) / VADIBL;
            dIdsa_dVb = T0 * dIdl_dVb - Idl * (dVdseff_dVb + T9 * dVADIBL_dVb) / VADIBL;
            T9 = diffVds / VADITS;
            T0 = 1.0 + T9;
            dIdsa_dVg = T0 * dIdsa_dVg - Idsa * (dVdseff_dVg + T9 * dVADITS_dVg) / VADITS;
            dIdsa_dVd = T0 * dIdsa_dVd + Idsa * (1.0 - dVdseff_dVd - T9 * dVADITS_dVd) / VADITS;
            dIdsa_dVb = T0 * dIdsa_dVb - Idsa * dVdseff_dVb / VADITS;
            Idsa *= T0;
            T0 = log(Va / Vasat);
            dT0_dVg = dVa_dVg / Va - dVasat_dVg / Vasat;
            dT0_dVb = dVa_dVb / Va - dVasat_dVb / Vasat;
            dT0_dVd = dVa_dVd / Va - dVasat_dVd / Vasat;
            T1 = T0 / Cclm;
            T9 = 1.0 + T1;
            dT9_dVg = (dT0_dVg - T1 * dCclm_dVg) / Cclm;
            dT9_dVb = (dT0_dVb - T1 * dCclm_dVb) / Cclm;
            dT9_dVd = (dT0_dVd - T1 * dCclm_dVd) / Cclm;
            dIdsa_dVg = dIdsa_dVg * T9 + Idsa * dT9_dVg;
            dIdsa_dVb = dIdsa_dVb * T9 + Idsa * dT9_dVb;
            dIdsa_dVd = dIdsa_dVd * T9 + Idsa * dT9_dVd;
            Idsa *= T9;
            tmp = pp.alpha0 + pp.alpha1 * Leff;
            if (tmp <= 0.0) || (pp.beta0 <= 0.0) {
                Gbg = 0.0;
                Gbb = Gbg;
                Gbd = Gbb;
                Isub = Gbd;
            } else {
                T2 = tmp / Leff;
                if diffVds > pp.beta0 / EXP_THRESHOLD {
                    T0 = -pp.beta0 / diffVds;
                    T1 = T2 * diffVds * exp(T0);
                    T3 = T1 / diffVds * (T0 - 1.0);
                    dT1_dVg = T3 * dVdseff_dVg;
                    dT1_dVd = T3 * (dVdseff_dVd - 1.0);
                    dT1_dVb = T3 * dVdseff_dVb;
                } else {
                    T3 = T2 * MIN_EXP;
                    T1 = T3 * diffVds;
                    dT1_dVg = -T3 * dVdseff_dVg;
                    dT1_dVd = T3 * (1.0 - dVdseff_dVd);
                    dT1_dVb = -T3 * dVdseff_dVb;
                }
                T4 = Idsa * Vdseff;
                Isub = T1 * T4;
                Gbg = T1 * (dIdsa_dVg * Vdseff + Idsa * dVdseff_dVg) + T4 * dT1_dVg;
                Gbd = T1 * (dIdsa_dVd * Vdseff + Idsa * dVdseff_dVd) + T4 * dT1_dVd;
                Gbb = T1 * (dIdsa_dVb * Vdseff + Idsa * dVdseff_dVb) + T4 * dT1_dVb;
                Gbd += Gbg * dVgsteff_dVd;
                Gbb += Gbg * dVgsteff_dVb;
                Gbg *= dVgsteff_dVg;
                Gbb *= dVbseff_dVb;
            }
            h.csub = Isub;
            h.gbbs = Gbb;
            h.gbgs = Gbg;
            h.gbds = Gbd;
            T9 = diffVds / VASCBE;
            T0 = 1.0 + T9;
            Ids = Idsa * T0;
            Gm = T0 * dIdsa_dVg - Idsa * (dVdseff_dVg + T9 * dVASCBE_dVg) / VASCBE;
            Gds = T0 * dIdsa_dVd + Idsa * (1.0 - dVdseff_dVd - T9 * dVASCBE_dVd) / VASCBE;
            Gmb = T0 * dIdsa_dVb - Idsa * (dVdseff_dVb + T9 * dVASCBE_dVb) / VASCBE;
            tmp1 = Gds + Gm * dVgsteff_dVd;
            tmp2 = Gmb + Gm * dVgsteff_dVb;
            tmp3 = Gm;
            Gm = (Ids * dVdseff_dVg + Vdseff * tmp3) * dVgsteff_dVg;
            Gds = Ids * (dVdseff_dVd + dVdseff_dVg * dVgsteff_dVd) + Vdseff * tmp1;
            Gmb = (Ids * (dVdseff_dVb + dVdseff_dVg * dVgsteff_dVb) + Vdseff * tmp2) * dVbseff_dVb;
            cdrain = Ids * Vdseff;
            if (m.vtl_given) && (m.vtl > 0.0) {
                T12 = 1.0 / Leff / CoxeffWovL;
                T11 = T12 / Vgsteff;
                T10 = -T11 / Vgsteff;
                vs = cdrain * T11;
                dvs_dVg = Gm * T11 + cdrain * T10 * dVgsteff_dVg;
                dvs_dVd = Gds * T11 + cdrain * T10 * dVgsteff_dVd;
                dvs_dVb = Gmb * T11 + cdrain * T10 * dVgsteff_dVb;
                T0 = 2.0 * MM;
                T1 = vs / (pp.vtl * pp.tfactor);
                if T1 > 0.0 {
                    T2 = 1.0 + exp(T0 * log(T1));
                    T3 = (T2 - 1.0) * T0 / vs;
                    Fsevl = 1.0 / exp(log(T2) / T0);
                    dT2_dVg = T3 * dvs_dVg;
                    dT2_dVd = T3 * dvs_dVd;
                    dT2_dVb = T3 * dvs_dVb;
                    T4 = -1.0 / T0 * Fsevl / T2;
                    dFsevl_dVg = T4 * dT2_dVg;
                    dFsevl_dVd = T4 * dT2_dVd;
                    dFsevl_dVb = T4 * dT2_dVb;
                } else {
                    Fsevl = 1.0;
                    dFsevl_dVg = 0.0;
                    dFsevl_dVd = 0.0;
                    dFsevl_dVb = 0.0;
                }
                Gm *= Fsevl;
                Gm += cdrain * dFsevl_dVg;
                Gmb *= Fsevl;
                Gmb += cdrain * dFsevl_dVb;
                Gds *= Fsevl;
                Gds += cdrain * dFsevl_dVd;
                cdrain *= Fsevl;
            }
            h.gds = Gds;
            h.gm = Gm;
            h.gmbs = Gmb;
            h.idovvds = Ids;
            if h.idovvds <= 1.0e-9 {
                h.idovvds = 1.0e-9;
            }
            if (h.rgatemod > 1.0) || (h.trnqsmod != 0.0) || (h.acnqsmod != 0.0) {
                T9 = pp.xrcrg2 * m.vtm;
                T0 = T9 * beta;
                dT0_dVd = (dbeta_dVd + dbeta_dVg * dVgsteff_dVd) * T9;
                dT0_dVb = (dbeta_dVb + dbeta_dVg * dVgsteff_dVb) * T9;
                dT0_dVg = dbeta_dVg * T9;
                h.gcrg = pp.xrcrg1 * (T0 + Ids);
                h.gcrgd = pp.xrcrg1 * (dT0_dVd + tmp1);
                h.gcrgb = pp.xrcrg1 * (dT0_dVb + tmp2) * dVbseff_dVb;
                h.gcrgg = pp.xrcrg1 * (dT0_dVg + tmp3) * dVgsteff_dVg;
                if h.nf != 1.0 {
                    h.gcrg *= h.nf;
                    h.gcrgg *= h.nf;
                    h.gcrgd *= h.nf;
                    h.gcrgb *= h.nf;
                }
                if h.rgatemod == 2.0 {
                    T10 = h.grgeltd * h.grgeltd;
                    T11 = h.grgeltd + h.gcrg;
                    h.gcrg = h.grgeltd * h.gcrg / T11;
                    T12 = T10 / T11 / T11;
                    h.gcrgg *= T12;
                    h.gcrgd *= T12;
                    h.gcrgb *= T12;
                }
                h.gcrgs = -(h.gcrgg + h.gcrgd + h.gcrgb);
            }
            if (m.rdsmod != 0.0) {
                T0 = vgs - pp.vfbsd;
                T1 = sqrt(T0 * T0 + 1.0e-4);
                vgs_eff = 0.5 * (T0 + T1);
                dvgs_eff_dvg = vgs_eff / T1;
                T0 = 1.0 + pp.prwg * vgs_eff;
                dT0_dvg = -pp.prwg / T0 / T0 * dvgs_eff_dvg;
                T1 = -pp.prwb * vbs;
                dT1_dvb = -pp.prwb;
                T2 = 1.0 / T0 + T1;
                T3 = T2 + sqrt(T2 * T2 + 0.01);
                dT3_dvg = T3 / (T3 - T2);
                dT3_dvb = dT3_dvg * dT1_dvb;
                dT3_dvg *= dT0_dvg;
                T4 = pp.rs0 * 0.5;
                Rs = pp.rswmin + T3 * T4;
                dRs_dvg = T4 * dT3_dvg;
                dRs_dvb = T4 * dT3_dvb;
                T0 = 1.0 + h.sourceconductance * Rs;
                h.gstot = h.sourceconductance / T0;
                T0 = -h.gstot * h.gstot;
                dgstot_dvd = 0.0;
                dgstot_dvg = T0 * dRs_dvg;
                dgstot_dvb = T0 * dRs_dvb;
                dgstot_dvs = -(dgstot_dvg + dgstot_dvb + dgstot_dvd);
                T0 = vgd - pp.vfbsd;
                T1 = sqrt(T0 * T0 + 1.0e-4);
                vgd_eff = 0.5 * (T0 + T1);
                dvgd_eff_dvg = vgd_eff / T1;
                T0 = 1.0 + pp.prwg * vgd_eff;
                dT0_dvg = -pp.prwg / T0 / T0 * dvgd_eff_dvg;
                T1 = -pp.prwb * vbd;
                dT1_dvb = -pp.prwb;
                T2 = 1.0 / T0 + T1;
                T3 = T2 + sqrt(T2 * T2 + 0.01);
                dT3_dvg = T3 / (T3 - T2);
                dT3_dvb = dT3_dvg * dT1_dvb;
                dT3_dvg *= dT0_dvg;
                T4 = pp.rd0 * 0.5;
                Rd = pp.rdwmin + T3 * T4;
                dRd_dvg = T4 * dT3_dvg;
                dRd_dvb = T4 * dT3_dvb;
                T0 = 1.0 + h.drainconductance * Rd;
                h.gdtot = h.drainconductance / T0;
                T0 = -h.gdtot * h.gdtot;
                dgdtot_dvs = 0.0;
                dgdtot_dvg = T0 * dRd_dvg;
                dgdtot_dvb = T0 * dRd_dvb;
                dgdtot_dvd = -(dgdtot_dvg + dgdtot_dvb + dgdtot_dvs);
                h.gstotd = vses * dgstot_dvd;
                h.gstotg = vses * dgstot_dvg;
                h.gstots = vses * dgstot_dvs;
                h.gstotb = vses * dgstot_dvb;
                T2 = vdes - vds;
                h.gdtotd = T2 * dgdtot_dvd;
                h.gdtotg = T2 * dgdtot_dvg;
                h.gdtots = T2 * dgdtot_dvs;
                h.gdtotb = T2 * dgdtot_dvb;
            } else {
                h.gstotg = 0.0;
                h.gstotd = h.gstotg;
                h.gstot = h.gstotd;
                h.gstotb = 0.0;
                h.gstots = h.gstotb;
                h.gdtotg = 0.0;
                h.gdtotd = h.gdtotg;
                h.gdtot = h.gdtotd;
                h.gdtotb = 0.0;
                h.gdtots = h.gdtotb;
            }
            vgs_eff = h.vgs_eff;
            dvgs_eff_dvg = h.dvgs_eff_dvg;
            if m.mtrlmod == 0.0 {
                T0 = 3.0 * toxe;
            } else {
                T0 = m.epsrsub * toxe / epsrox;
            }
            if m.mtrlmod == 0.0 {
                T1 = (vds - vgs_eff - pp.egidl) / T0;
            } else {
                T1 = (vds - vgs_eff - pp.egidl + pp.vfbsd) / T0;
            }
            if (pp.agidl <= 0.0)
                || (pp.bgidl <= 0.0)
                || (T1 <= 0.0)
                || (pp.cgidl <= 0.0)
                || (vbd > 0.0)
            {
                Ggidlb = 0.0;
                Ggidlg = Ggidlb;
                Ggidld = Ggidlg;
                Igidl = Ggidld;
            } else {
                dT1_dVd = 1.0 / T0;
                dT1_dVg = -dvgs_eff_dvg * dT1_dVd;
                T2 = pp.bgidl / T1;
                if T2 < 100.0 {
                    Igidl = pp.agidl * pp.weffcj * T1 * exp(-T2);
                    T3 = Igidl * (1.0 + T2) / T1;
                    Ggidld = T3 * dT1_dVd;
                    Ggidlg = T3 * dT1_dVg;
                } else {
                    Igidl = pp.agidl * pp.weffcj * 3.720075976e-44;
                    Ggidld = Igidl * dT1_dVd;
                    Ggidlg = Igidl * dT1_dVg;
                    Igidl *= T1;
                }
                T4 = vbd * vbd;
                T5 = -vbd * T4;
                T6 = pp.cgidl + T5;
                T7 = T5 / T6;
                T8 = 3.0 * pp.cgidl * T4 / T6 / T6;
                Ggidld = Ggidld * T7 + Igidl * T8;
                Ggidlg = Ggidlg * T7;
                Ggidlb = -Igidl * T8;
                Igidl *= T7;
            }
            h.igidl = Igidl;
            h.ggidld = Ggidld;
            h.ggidlg = Ggidlg;
            h.ggidlb = Ggidlb;
            vgd_eff = h.vgd_eff;
            dvgd_eff_dvg = h.dvgd_eff_dvg;
            if m.mtrlmod == 0.0 {
                T1 = (-vds - vgd_eff - pp.egisl) / T0;
            } else {
                T1 = (-vds - vgd_eff - pp.egisl + pp.vfbsd) / T0;
            }
            if (pp.agisl <= 0.0)
                || (pp.bgisl <= 0.0)
                || (T1 <= 0.0)
                || (pp.cgisl <= 0.0)
                || (vbs > 0.0)
            {
                Ggislb = 0.0;
                Ggislg = Ggislb;
                Ggisls = Ggislg;
                Igisl = Ggisls;
            } else {
                dT1_dVd = 1.0 / T0;
                dT1_dVg = -dvgd_eff_dvg * dT1_dVd;
                T2 = pp.bgisl / T1;
                if T2 < 100.0 {
                    Igisl = pp.agisl * pp.weffcj * T1 * exp(-T2);
                    T3 = Igisl * (1.0 + T2) / T1;
                    Ggisls = T3 * dT1_dVd;
                    Ggislg = T3 * dT1_dVg;
                } else {
                    Igisl = pp.agisl * pp.weffcj * 3.720075976e-44;
                    Ggisls = Igisl * dT1_dVd;
                    Ggislg = Igisl * dT1_dVg;
                    Igisl *= T1;
                }
                T4 = vbs * vbs;
                T5 = -vbs * T4;
                T6 = pp.cgisl + T5;
                T7 = T5 / T6;
                T8 = 3.0 * pp.cgisl * T4 / T6 / T6;
                Ggisls = Ggisls * T7 + Igisl * T8;
                Ggislg = Ggislg * T7;
                Ggislb = -Igisl * T8;
                Igisl *= T7;
            }
            h.igisl = Igisl;
            h.ggisls = Ggisls;
            h.ggislg = Ggislg;
            h.ggislb = Ggislb;
            if (m.igcmod != 0.0) || (m.igbmod != 0.0) {
                Vfb = h.vfbzb;
                V3 = Vfb - Vgs_eff + Vbseff - DELTA_3;
                if Vfb <= 0.0 {
                    T0 = sqrt(V3 * V3 - 4.0 * DELTA_3 * Vfb);
                } else {
                    T0 = sqrt(V3 * V3 + 4.0 * DELTA_3 * Vfb);
                }
                T1 = 0.5 * (1.0 + V3 / T0);
                Vfbeff = Vfb - 0.5 * (V3 + T0);
                dVfbeff_dVg = T1 * dVgs_eff_dVg;
                dVfbeff_dVb = -T1;
                Voxacc = Vfb - Vfbeff;
                dVoxacc_dVg = -dVfbeff_dVg;
                dVoxacc_dVb = -dVfbeff_dVb;
                if Voxacc < 0.0 {
                    dVoxacc_dVb = 0.0;
                    dVoxacc_dVg = dVoxacc_dVb;
                    Voxacc = dVoxacc_dVg;
                }
                T0 = 0.5 * pp.k1ox;
                T3 = Vgs_eff - Vfbeff - Vbseff - Vgsteff;
                if pp.k1ox == 0.0 {
                    dVoxdepinv_dVb = 0.0;
                    dVoxdepinv_dVd = dVoxdepinv_dVb;
                    dVoxdepinv_dVg = dVoxdepinv_dVd;
                    Voxdepinv = dVoxdepinv_dVg;
                } else if T3 < 0.0 {
                    Voxdepinv = -T3;
                    dVoxdepinv_dVg = -dVgs_eff_dVg + dVfbeff_dVg + dVgsteff_dVg;
                    dVoxdepinv_dVd = dVgsteff_dVd;
                    dVoxdepinv_dVb = dVfbeff_dVb + 1.0 + dVgsteff_dVb;
                } else {
                    T1 = sqrt(T0 * T0 + T3);
                    T2 = T0 / T1;
                    Voxdepinv = pp.k1ox * (T1 - T0);
                    dVoxdepinv_dVg = T2 * (dVgs_eff_dVg - dVfbeff_dVg - dVgsteff_dVg);
                    dVoxdepinv_dVd = -T2 * dVgsteff_dVd;
                    dVoxdepinv_dVb = -T2 * (dVfbeff_dVb + 1.0 + dVgsteff_dVb);
                }
                Voxdepinv += Vgsteff;
                dVoxdepinv_dVg += dVgsteff_dVg;
                dVoxdepinv_dVd += dVgsteff_dVd;
                dVoxdepinv_dVb += dVgsteff_dVb;
            }
            if m.tempmod < 2.0 {
                tmp = Vtm;
            } else {
                tmp = Vtm0;
            }
            if (m.igcmod != 0.0) {
                T0 = tmp * pp.nigc;
                if m.igcmod == 1.0 {
                    VxNVt = (Vgs_eff - m.type_ * h.vth0) / T0;
                    if VxNVt > EXP_THRESHOLD {
                        Vaux = Vgs_eff - m.type_ * h.vth0;
                        dVaux_dVg = dVgs_eff_dVg;
                        dVaux_dVd = 0.0;
                        dVaux_dVb = 0.0;
                    }
                } else if m.igcmod == 2.0 {
                    VxNVt = (Vgs_eff - h.von) / T0;
                    if VxNVt > EXP_THRESHOLD {
                        Vaux = Vgs_eff - h.von;
                        dVaux_dVg = dVgs_eff_dVg;
                        dVaux_dVd = -dVth_dVd;
                        dVaux_dVb = -dVth_dVb;
                    }
                }
                if VxNVt < -EXP_THRESHOLD {
                    Vaux = T0 * LOG_1P_MIN_EXP;
                    dVaux_dVb = 0.0;
                    dVaux_dVd = dVaux_dVb;
                    dVaux_dVg = dVaux_dVd;
                } else if (VxNVt >= -EXP_THRESHOLD) && (VxNVt <= EXP_THRESHOLD) {
                    ExpVxNVt = exp(VxNVt);
                    Vaux = T0 * log(1.0 + ExpVxNVt);
                    dVaux_dVg = ExpVxNVt / (1.0 + ExpVxNVt);
                    if m.igcmod == 1.0 {
                        dVaux_dVd = 0.0;
                        dVaux_dVb = 0.0;
                    } else if m.igcmod == 2.0 {
                        dVaux_dVd = -dVgs_eff_dVg * dVth_dVd;
                        dVaux_dVb = -dVgs_eff_dVg * dVth_dVb;
                    }
                    dVaux_dVg *= dVgs_eff_dVg;
                }
                T2 = Vgs_eff * Vaux;
                dT2_dVg = dVgs_eff_dVg * Vaux + Vgs_eff * dVaux_dVg;
                dT2_dVd = Vgs_eff * dVaux_dVd;
                dT2_dVb = Vgs_eff * dVaux_dVb;
                T11 = pp.aechvb;
                T12 = pp.bechvb;
                T3 = pp.aigc * pp.cigc - pp.bigc;
                T4 = pp.bigc * pp.cigc;
                T5 = T12 * (pp.aigc + T3 * Voxdepinv - T4 * Voxdepinv * Voxdepinv);
                if T5 > EXP_THRESHOLD {
                    T6 = MAX_EXP;
                    dT6_dVb = 0.0;
                    dT6_dVd = dT6_dVb;
                    dT6_dVg = dT6_dVd;
                } else if T5 < -EXP_THRESHOLD {
                    T6 = MIN_EXP;
                    dT6_dVb = 0.0;
                    dT6_dVd = dT6_dVb;
                    dT6_dVg = dT6_dVd;
                } else {
                    T6 = exp(T5);
                    dT6_dVg = T6 * T12 * (T3 - 2.0 * T4 * Voxdepinv);
                    dT6_dVd = dT6_dVg * dVoxdepinv_dVd;
                    dT6_dVb = dT6_dVg * dVoxdepinv_dVb;
                    dT6_dVg *= dVoxdepinv_dVg;
                }
                Igc = T11 * T2 * T6;
                dIgc_dVg = T11 * (T2 * dT6_dVg + T6 * dT2_dVg);
                dIgc_dVd = T11 * (T2 * dT6_dVd + T6 * dT2_dVd);
                dIgc_dVb = T11 * (T2 * dT6_dVb + T6 * dT2_dVb);
                if m.pigcd_given {
                    Pigcd = pp.pigcd;
                    dPigcd_dVb = 0.0;
                    dPigcd_dVd = dPigcd_dVb;
                    dPigcd_dVg = dPigcd_dVd;
                } else {
                    T11 = pp.bechvb * toxe;
                    T12 = Vgsteff + 1.0e-20;
                    T13 = T11 / T12 / T12;
                    T14 = -T13 / T12;
                    Pigcd = T13 * (1.0 - 0.5 * Vdseff / T12);
                    dPigcd_dVg = T14 * (2.0 + 0.5 * (dVdseff_dVg - 3.0 * Vdseff / T12));
                    dPigcd_dVd = 0.5 * T14 * dVdseff_dVd;
                    dPigcd_dVb = 0.5 * T14 * dVdseff_dVb;
                }
                T7 = -Pigcd * Vdseff;
                dT7_dVg = -Vdseff * dPigcd_dVg - Pigcd * dVdseff_dVg;
                dT7_dVd = -Vdseff * dPigcd_dVd - Pigcd * dVdseff_dVd + dT7_dVg * dVgsteff_dVd;
                dT7_dVb = -Vdseff * dPigcd_dVb - Pigcd * dVdseff_dVb + dT7_dVg * dVgsteff_dVb;
                dT7_dVg *= dVgsteff_dVg;
                dT7_dVb *= dVbseff_dVb;
                T8 = T7 * T7 + 2.0e-4;
                dT8_dVg = 2.0 * T7;
                dT8_dVd = dT8_dVg * dT7_dVd;
                dT8_dVb = dT8_dVg * dT7_dVb;
                dT8_dVg *= dT7_dVg;
                if T7 > EXP_THRESHOLD {
                    T9 = MAX_EXP;
                    dT9_dVb = 0.0;
                    dT9_dVd = dT9_dVb;
                    dT9_dVg = dT9_dVd;
                } else if T7 < -EXP_THRESHOLD {
                    T9 = MIN_EXP;
                    dT9_dVb = 0.0;
                    dT9_dVd = dT9_dVb;
                    dT9_dVg = dT9_dVd;
                } else {
                    T9 = exp(T7);
                    dT9_dVg = T9 * dT7_dVg;
                    dT9_dVd = T9 * dT7_dVd;
                    dT9_dVb = T9 * dT7_dVb;
                }
                T0 = T8 * T8;
                T1 = T9 - 1.0 + 1.0e-4;
                T10 = (T1 - T7) / T8;
                dT10_dVg = (dT9_dVg - dT7_dVg - T10 * dT8_dVg) / T8;
                dT10_dVd = (dT9_dVd - dT7_dVd - T10 * dT8_dVd) / T8;
                dT10_dVb = (dT9_dVb - dT7_dVb - T10 * dT8_dVb) / T8;
                Igcs = Igc * T10;
                dIgcs_dVg = dIgc_dVg * T10 + Igc * dT10_dVg;
                dIgcs_dVd = dIgc_dVd * T10 + Igc * dT10_dVd;
                dIgcs_dVb = dIgc_dVb * T10 + Igc * dT10_dVb;
                T1 = T9 - 1.0 - 1.0e-4;
                T10 = (T7 * T9 - T1) / T8;
                dT10_dVg = (dT7_dVg * T9 + (T7 - 1.0) * dT9_dVg - T10 * dT8_dVg) / T8;
                dT10_dVd = (dT7_dVd * T9 + (T7 - 1.0) * dT9_dVd - T10 * dT8_dVd) / T8;
                dT10_dVb = (dT7_dVb * T9 + (T7 - 1.0) * dT9_dVb - T10 * dT8_dVb) / T8;
                Igcd = Igc * T10;
                dIgcd_dVg = dIgc_dVg * T10 + Igc * dT10_dVg;
                dIgcd_dVd = dIgc_dVd * T10 + Igc * dT10_dVd;
                dIgcd_dVb = dIgc_dVb * T10 + Igc * dT10_dVb;
                h.igcs = Igcs;
                h.gigcsg = dIgcs_dVg;
                h.gigcsd = dIgcs_dVd;
                h.gigcsb = dIgcs_dVb * dVbseff_dVb;
                h.igcd = Igcd;
                h.gigcdg = dIgcd_dVg;
                h.gigcdd = dIgcd_dVd;
                h.gigcdb = dIgcd_dVb * dVbseff_dVb;
                T0 = vgs - (pp.vfbsd + pp.vfbsdoff);
                vgs_eff = sqrt(T0 * T0 + 1.0e-4);
                dvgs_eff_dvg = T0 / vgs_eff;
                T2 = vgs * vgs_eff;
                dT2_dVg = vgs * dvgs_eff_dvg + vgs_eff;
                T11 = pp.aechvbedges;
                T12 = pp.bechvbedge;
                T3 = pp.aigs * pp.cigs - pp.bigs;
                T4 = pp.bigs * pp.cigs;
                T5 = T12 * (pp.aigs + T3 * vgs_eff - T4 * vgs_eff * vgs_eff);
                if T5 > EXP_THRESHOLD {
                    T6 = MAX_EXP;
                    dT6_dVg = 0.0;
                } else if T5 < -EXP_THRESHOLD {
                    T6 = MIN_EXP;
                    dT6_dVg = 0.0;
                } else {
                    T6 = exp(T5);
                    dT6_dVg = T6 * T12 * (T3 - 2.0 * T4 * vgs_eff) * dvgs_eff_dvg;
                }
                Igs = T11 * T2 * T6;
                dIgs_dVg = T11 * (T2 * dT6_dVg + T6 * dT2_dVg);
                dIgs_dVs = -dIgs_dVg;
                T0 = vgd - (pp.vfbsd + pp.vfbsdoff);
                vgd_eff = sqrt(T0 * T0 + 1.0e-4);
                dvgd_eff_dvg = T0 / vgd_eff;
                T2 = vgd * vgd_eff;
                dT2_dVg = vgd * dvgd_eff_dvg + vgd_eff;
                T11 = pp.aechvbedged;
                T3 = pp.aigd * pp.cigd - pp.bigd;
                T4 = pp.bigd * pp.cigd;
                T5 = T12 * (pp.aigd + T3 * vgd_eff - T4 * vgd_eff * vgd_eff);
                if T5 > EXP_THRESHOLD {
                    T6 = MAX_EXP;
                    dT6_dVg = 0.0;
                } else if T5 < -EXP_THRESHOLD {
                    T6 = MIN_EXP;
                    dT6_dVg = 0.0;
                } else {
                    T6 = exp(T5);
                    dT6_dVg = T6 * T12 * (T3 - 2.0 * T4 * vgd_eff) * dvgd_eff_dvg;
                }
                Igd = T11 * T2 * T6;
                dIgd_dVg = T11 * (T2 * dT6_dVg + T6 * dT2_dVg);
                dIgd_dVd = -dIgd_dVg;
                h.igs = Igs;
                h.gigsg = dIgs_dVg;
                h.gigss = dIgs_dVs;
                h.igd = Igd;
                h.gigdg = dIgd_dVg;
                h.gigdd = dIgd_dVd;
            } else {
                h.gigcsb = 0.0;
                h.gigcsd = h.gigcsb;
                h.gigcsg = h.gigcsd;
                h.igcs = h.gigcsg;
                h.gigcdb = 0.0;
                h.gigcdd = h.gigcdb;
                h.gigcdg = h.gigcdd;
                h.igcd = h.gigcdg;
                h.gigss = 0.0;
                h.gigsg = h.gigss;
                h.igs = h.gigsg;
                h.gigdd = 0.0;
                h.gigdg = h.gigdd;
                h.igd = h.gigdg;
            }
            if (m.igbmod != 0.0) {
                T0 = tmp * pp.nigbacc;
                T1 = -Vgs_eff + Vbseff + Vfb;
                VxNVt = T1 / T0;
                if VxNVt > EXP_THRESHOLD {
                    Vaux = T1;
                    dVaux_dVg = -dVgs_eff_dVg;
                    dVaux_dVb = 1.0;
                } else if VxNVt < -EXP_THRESHOLD {
                    Vaux = T0 * LOG_1P_MIN_EXP;
                    dVaux_dVb = 0.0;
                    dVaux_dVg = dVaux_dVb;
                } else {
                    ExpVxNVt = exp(VxNVt);
                    Vaux = T0 * log(1.0 + ExpVxNVt);
                    dVaux_dVb = ExpVxNVt / (1.0 + ExpVxNVt);
                    dVaux_dVg = -dVaux_dVb * dVgs_eff_dVg;
                }
                T2 = (Vgs_eff - Vbseff) * Vaux;
                dT2_dVg = dVgs_eff_dVg * Vaux + (Vgs_eff - Vbseff) * dVaux_dVg;
                dT2_dVb = -Vaux + (Vgs_eff - Vbseff) * dVaux_dVb;
                T11 = 4.97232e-7 * pp.weff * pp.leff * pp.toxratio;
                T12 = -7.45669e11 * toxe;
                T3 = pp.aigbacc * pp.cigbacc - pp.bigbacc;
                T4 = pp.bigbacc * pp.cigbacc;
                T5 = T12 * (pp.aigbacc + T3 * Voxacc - T4 * Voxacc * Voxacc);
                if T5 > EXP_THRESHOLD {
                    T6 = MAX_EXP;
                    dT6_dVb = 0.0;
                    dT6_dVg = dT6_dVb;
                } else if T5 < -EXP_THRESHOLD {
                    T6 = MIN_EXP;
                    dT6_dVb = 0.0;
                    dT6_dVg = dT6_dVb;
                } else {
                    T6 = exp(T5);
                    dT6_dVg = T6 * T12 * (T3 - 2.0 * T4 * Voxacc);
                    dT6_dVb = dT6_dVg * dVoxacc_dVb;
                    dT6_dVg *= dVoxacc_dVg;
                }
                Igbacc = T11 * T2 * T6;
                dIgbacc_dVg = T11 * (T2 * dT6_dVg + T6 * dT2_dVg);
                dIgbacc_dVb = T11 * (T2 * dT6_dVb + T6 * dT2_dVb);
                T0 = tmp * pp.nigbinv;
                T1 = Voxdepinv - pp.eigbinv;
                VxNVt = T1 / T0;
                if VxNVt > EXP_THRESHOLD {
                    Vaux = T1;
                    dVaux_dVg = dVoxdepinv_dVg;
                    dVaux_dVd = dVoxdepinv_dVd;
                    dVaux_dVb = dVoxdepinv_dVb;
                } else if VxNVt < -EXP_THRESHOLD {
                    Vaux = T0 * LOG_1P_MIN_EXP;
                    dVaux_dVb = 0.0;
                    dVaux_dVd = dVaux_dVb;
                    dVaux_dVg = dVaux_dVd;
                } else {
                    ExpVxNVt = exp(VxNVt);
                    Vaux = T0 * log(1.0 + ExpVxNVt);
                    dVaux_dVg = ExpVxNVt / (1.0 + ExpVxNVt);
                    dVaux_dVd = dVaux_dVg * dVoxdepinv_dVd;
                    dVaux_dVb = dVaux_dVg * dVoxdepinv_dVb;
                    dVaux_dVg *= dVoxdepinv_dVg;
                }
                T2 = (Vgs_eff - Vbseff) * Vaux;
                dT2_dVg = dVgs_eff_dVg * Vaux + (Vgs_eff - Vbseff) * dVaux_dVg;
                dT2_dVd = (Vgs_eff - Vbseff) * dVaux_dVd;
                dT2_dVb = -Vaux + (Vgs_eff - Vbseff) * dVaux_dVb;
                T11 *= 0.75610;
                T12 *= 1.31724;
                T3 = pp.aigbinv * pp.cigbinv - pp.bigbinv;
                T4 = pp.bigbinv * pp.cigbinv;
                T5 = T12 * (pp.aigbinv + T3 * Voxdepinv - T4 * Voxdepinv * Voxdepinv);
                if T5 > EXP_THRESHOLD {
                    T6 = MAX_EXP;
                    dT6_dVb = 0.0;
                    dT6_dVd = dT6_dVb;
                    dT6_dVg = dT6_dVd;
                } else if T5 < -EXP_THRESHOLD {
                    T6 = MIN_EXP;
                    dT6_dVb = 0.0;
                    dT6_dVd = dT6_dVb;
                    dT6_dVg = dT6_dVd;
                } else {
                    T6 = exp(T5);
                    dT6_dVg = T6 * T12 * (T3 - 2.0 * T4 * Voxdepinv);
                    dT6_dVd = dT6_dVg * dVoxdepinv_dVd;
                    dT6_dVb = dT6_dVg * dVoxdepinv_dVb;
                    dT6_dVg *= dVoxdepinv_dVg;
                }
                Igbinv = T11 * T2 * T6;
                dIgbinv_dVg = T11 * (T2 * dT6_dVg + T6 * dT2_dVg);
                dIgbinv_dVd = T11 * (T2 * dT6_dVd + T6 * dT2_dVd);
                dIgbinv_dVb = T11 * (T2 * dT6_dVb + T6 * dT2_dVb);
                h.igb = Igbinv + Igbacc;
                h.gigbg = dIgbinv_dVg + dIgbacc_dVg;
                h.gigbd = dIgbinv_dVd;
                h.gigbb = (dIgbinv_dVb + dIgbacc_dVb) * dVbseff_dVb;
            } else {
                h.gigbb = 0.0;
                h.gigbs = h.gigbb;
                h.gigbd = h.gigbs;
                h.gigbg = h.gigbd;
                h.igb = h.gigbg;
            }
            if h.nf != 1.0 {
                cdrain *= h.nf;
                h.gds *= h.nf;
                h.gm *= h.nf;
                h.gmbs *= h.nf;
                h.idovvds *= h.nf;
                h.gbbs *= h.nf;
                h.gbgs *= h.nf;
                h.gbds *= h.nf;
                h.csub *= h.nf;
                h.igidl *= h.nf;
                h.ggidld *= h.nf;
                h.ggidlg *= h.nf;
                h.ggidlb *= h.nf;
                h.igisl *= h.nf;
                h.ggisls *= h.nf;
                h.ggislg *= h.nf;
                h.ggislb *= h.nf;
                h.igcs *= h.nf;
                h.gigcsg *= h.nf;
                h.gigcsd *= h.nf;
                h.gigcsb *= h.nf;
                h.igcd *= h.nf;
                h.gigcdg *= h.nf;
                h.gigcdd *= h.nf;
                h.gigcdb *= h.nf;
                h.igs *= h.nf;
                h.gigsg *= h.nf;
                h.gigss *= h.nf;
                h.igd *= h.nf;
                h.gigdg *= h.nf;
                h.gigdd *= h.nf;
                h.igb *= h.nf;
                h.gigbg *= h.nf;
                h.gigbd *= h.nf;
                h.gigbb *= h.nf;
            }
            h.ggidls = -(h.ggidld + h.ggidlg + h.ggidlb);
            h.ggisld = -(h.ggisls + h.ggislg + h.ggislb);
            h.gigbs = -(h.gigbg + h.gigbd + h.gigbb);
            h.gigcss = -(h.gigcsg + h.gigcsd + h.gigcsb);
            h.gigcds = -(h.gigcdg + h.gigcdd + h.gigcdb);
            h.cd = cdrain;
            if m.tnoimod == 0.0 {
                Abulk = Abulk0 * pp.abulkcvfactor;
                Vdsat = Vgsteff / Abulk;
                T0 = Vdsat - Vds - DELTA_4;
                T1 = sqrt(T0 * T0 + 4.0 * DELTA_4 * Vdsat);
                if T0 >= 0.0 {
                    Vdseff = Vdsat - 0.5 * (T0 + T1);
                } else {
                    T3 = (DELTA_4 + DELTA_4) / (T1 - T0);
                    T4 = 1.0 - T3;
                    T5 = Vdsat * T3 / (T1 - T0);
                    Vdseff = Vdsat * T4;
                }
                if Vds == 0.0 {
                    Vdseff = 0.0;
                }
                T0 = Abulk * Vdseff;
                T1 = 12.0 * (Vgsteff - 0.5 * T0 + 1.0e-20);
                T2 = Vdseff / T1;
                T3 = T0 * T2;
                h.qinv = Coxeff * pp.weffcv * h.nf * pp.leffcv * (Vgsteff - 0.5 * T0 + Abulk * T3);
            }
            'finished: {
                if (m.xpart < 0.0) || (!(ChargeComputationNeeded != 0.0)) {
                    qbulk = 0.0;
                    qsrc = qbulk;
                    qdrn = qsrc;
                    qgate = qdrn;
                    h.cgdb = 0.0;
                    h.cgsb = h.cgdb;
                    h.cggb = h.cgsb;
                    h.cddb = 0.0;
                    h.cdsb = h.cddb;
                    h.cdgb = h.cdsb;
                    h.cbdb = 0.0;
                    h.cbsb = h.cbdb;
                    h.cbgb = h.cbsb;
                    h.csdb = 0.0;
                    h.cssb = h.csdb;
                    h.csgb = h.cssb;
                    h.cbbb = 0.0;
                    h.cdbb = h.cbbb;
                    h.csbb = h.cdbb;
                    h.cgbb = h.csbb;
                    h.cqbb = 0.0;
                    h.cqgb = h.cqbb;
                    h.cqsb = h.cqgb;
                    h.cqdb = h.cqsb;
                    h.gtau = 0.0;
                    break 'finished;
                } else if m.capmod == 0.0 {
                    if Vbseff < 0.0 {
                        Vbseff = Vbs;
                        dVbseff_dVb = 1.0;
                    } else {
                        Vbseff = pp.phi - Phis;
                        dVbseff_dVb = -dPhis_dVb;
                    }
                    Vfb = pp.vfbcv;
                    Vth = Vfb + pp.phi + pp.k1ox * sqrtPhis;
                    Vgst = Vgs_eff - Vth;
                    dVth_dVb = pp.k1ox * dsqrtPhis_dVb;
                    dVgst_dVb = -dVth_dVb;
                    dVgst_dVg = dVgs_eff_dVg;
                    CoxWL = m.coxe * pp.weffcv * pp.leffcv * h.nf;
                    Arg1 = Vgs_eff - Vbseff - Vfb;
                    if Arg1 <= 0.0 {
                        qgate = CoxWL * Arg1;
                        qbulk = -qgate;
                        qdrn = 0.0;
                        h.cggb = CoxWL * dVgs_eff_dVg;
                        h.cgdb = 0.0;
                        h.cgsb = CoxWL * (dVbseff_dVb - dVgs_eff_dVg);
                        h.cdgb = 0.0;
                        h.cddb = 0.0;
                        h.cdsb = 0.0;
                        h.cbgb = -CoxWL * dVgs_eff_dVg;
                        h.cbdb = 0.0;
                        h.cbsb = -h.cgsb;
                    } else if Vgst <= 0.0 {
                        T1 = 0.5 * pp.k1ox;
                        T2 = sqrt(T1 * T1 + Arg1);
                        qgate = CoxWL * pp.k1ox * (T2 - T1);
                        qbulk = -qgate;
                        qdrn = 0.0;
                        T0 = CoxWL * T1 / T2;
                        h.cggb = T0 * dVgs_eff_dVg;
                        h.cgdb = 0.0;
                        h.cgsb = T0 * (dVbseff_dVb - dVgs_eff_dVg);
                        h.cdgb = 0.0;
                        h.cddb = 0.0;
                        h.cdsb = 0.0;
                        h.cbgb = -h.cggb;
                        h.cbdb = 0.0;
                        h.cbsb = -h.cgsb;
                    } else {
                        One_Third_CoxWL = CoxWL / 3.0;
                        Two_Third_CoxWL = 2.0 * One_Third_CoxWL;
                        AbulkCV = Abulk0 * pp.abulkcvfactor;
                        dAbulkCV_dVb = pp.abulkcvfactor * dAbulk0_dVb;
                        Vdsat = Vgst / AbulkCV;
                        dVdsat_dVg = dVgs_eff_dVg / AbulkCV;
                        dVdsat_dVb = -(Vdsat * dAbulkCV_dVb + dVth_dVb) / AbulkCV;
                        if m.xpart > 0.5 {
                            if Vdsat <= Vds {
                                T1 = Vdsat / 3.0;
                                qgate = CoxWL * (Vgs_eff - Vfb - pp.phi - T1);
                                T2 = -Two_Third_CoxWL * Vgst;
                                qbulk = -(qgate + T2);
                                qdrn = 0.0;
                                h.cggb = One_Third_CoxWL * (3.0 - dVdsat_dVg) * dVgs_eff_dVg;
                                T2 = -One_Third_CoxWL * dVdsat_dVb;
                                h.cgsb = -(h.cggb + T2);
                                h.cgdb = 0.0;
                                h.cdgb = 0.0;
                                h.cddb = 0.0;
                                h.cdsb = 0.0;
                                h.cbgb = -(h.cggb - Two_Third_CoxWL * dVgs_eff_dVg);
                                T3 = -(T2 + Two_Third_CoxWL * dVth_dVb);
                                h.cbsb = -(h.cbgb + T3);
                                h.cbdb = 0.0;
                            } else {
                                Alphaz = Vgst / Vdsat;
                                T1 = 2.0 * Vdsat - Vds;
                                T2 = Vds / (3.0 * T1);
                                T3 = T2 * Vds;
                                T9 = 0.25 * CoxWL;
                                T4 = T9 * Alphaz;
                                T7 = 2.0 * Vds - T1 - 3.0 * T3;
                                T8 = T3 - T1 - 2.0 * Vds;
                                qgate = CoxWL * (Vgs_eff - Vfb - pp.phi - 0.5 * (Vds - T3));
                                T10 = T4 * T8;
                                qdrn = T4 * T7;
                                qbulk = -(qgate + qdrn + T10);
                                T5 = T3 / T1;
                                h.cggb = CoxWL * (1.0 - T5 * dVdsat_dVg) * dVgs_eff_dVg;
                                T11 = -CoxWL * T5 * dVdsat_dVb;
                                h.cgdb = CoxWL * (T2 - 0.5 + 0.5 * T5);
                                h.cgsb = -(h.cggb + T11 + h.cgdb);
                                T6 = 1.0 / Vdsat;
                                dAlphaz_dVg = T6 * (1.0 - Alphaz * dVdsat_dVg);
                                dAlphaz_dVb = -T6 * (dVth_dVb + Alphaz * dVdsat_dVb);
                                T7 = T9 * T7;
                                T8 = T9 * T8;
                                T9 = 2.0 * T4 * (1.0 - 3.0 * T5);
                                h.cdgb = (T7 * dAlphaz_dVg - T9 * dVdsat_dVg) * dVgs_eff_dVg;
                                T12 = T7 * dAlphaz_dVb - T9 * dVdsat_dVb;
                                h.cddb = T4 * (3.0 - 6.0 * T2 - 3.0 * T5);
                                h.cdsb = -(h.cdgb + T12 + h.cddb);
                                T9 = 2.0 * T4 * (1.0 + T5);
                                T10 = (T8 * dAlphaz_dVg - T9 * dVdsat_dVg) * dVgs_eff_dVg;
                                T11 = T8 * dAlphaz_dVb - T9 * dVdsat_dVb;
                                T12 = T4 * (2.0 * T2 + T5 - 1.0);
                                T0 = -(T10 + T11 + T12);
                                h.cbgb = -(h.cggb + h.cdgb + T10);
                                h.cbdb = -(h.cgdb + h.cddb + T12);
                                h.cbsb = -(h.cgsb + h.cdsb + T0);
                            }
                        } else if m.xpart < 0.5 {
                            if Vds >= Vdsat {
                                T1 = Vdsat / 3.0;
                                qgate = CoxWL * (Vgs_eff - Vfb - pp.phi - T1);
                                T2 = -Two_Third_CoxWL * Vgst;
                                qbulk = -(qgate + T2);
                                qdrn = 0.4 * T2;
                                h.cggb = One_Third_CoxWL * (3.0 - dVdsat_dVg) * dVgs_eff_dVg;
                                T2 = -One_Third_CoxWL * dVdsat_dVb;
                                h.cgsb = -(h.cggb + T2);
                                h.cgdb = 0.0;
                                T3 = 0.4 * Two_Third_CoxWL;
                                h.cdgb = -T3 * dVgs_eff_dVg;
                                h.cddb = 0.0;
                                T4 = T3 * dVth_dVb;
                                h.cdsb = -(T4 + h.cdgb);
                                h.cbgb = -(h.cggb - Two_Third_CoxWL * dVgs_eff_dVg);
                                T3 = -(T2 + Two_Third_CoxWL * dVth_dVb);
                                h.cbsb = -(h.cbgb + T3);
                                h.cbdb = 0.0;
                            } else {
                                Alphaz = Vgst / Vdsat;
                                T1 = 2.0 * Vdsat - Vds;
                                T2 = Vds / (3.0 * T1);
                                T3 = T2 * Vds;
                                T9 = 0.25 * CoxWL;
                                T4 = T9 * Alphaz;
                                qgate = CoxWL * (Vgs_eff - Vfb - pp.phi - 0.5 * (Vds - T3));
                                T5 = T3 / T1;
                                h.cggb = CoxWL * (1.0 - T5 * dVdsat_dVg) * dVgs_eff_dVg;
                                tmp = -CoxWL * T5 * dVdsat_dVb;
                                h.cgdb = CoxWL * (T2 - 0.5 + 0.5 * T5);
                                h.cgsb = -(h.cggb + h.cgdb + tmp);
                                T6 = 1.0 / Vdsat;
                                dAlphaz_dVg = T6 * (1.0 - Alphaz * dVdsat_dVg);
                                dAlphaz_dVb = -T6 * (dVth_dVb + Alphaz * dVdsat_dVb);
                                T6 = 8.0 * Vdsat * Vdsat - 6.0 * Vdsat * Vds + 1.2 * Vds * Vds;
                                T8 = T2 / T1;
                                T7 = Vds - T1 - T8 * T6;
                                qdrn = T4 * T7;
                                T7 *= T9;
                                tmp = T8 / T1;
                                tmp1 =
                                    T4 * (2.0 - 4.0 * tmp * T6 + T8 * (16.0 * Vdsat - 6.0 * Vds));
                                h.cdgb = (T7 * dAlphaz_dVg - tmp1 * dVdsat_dVg) * dVgs_eff_dVg;
                                T10 = T7 * dAlphaz_dVb - tmp1 * dVdsat_dVb;
                                h.cddb = T4
                                    * (2.0 - (1.0 / (3.0 * T1 * T1) + 2.0 * tmp) * T6
                                        + T8 * (6.0 * Vdsat - 2.4 * Vds));
                                h.cdsb = -(h.cdgb + T10 + h.cddb);
                                T7 = 2.0 * (T1 + T3);
                                qbulk = -(qgate - T4 * T7);
                                T7 *= T9;
                                T0 = 4.0 * T4 * (1.0 - T5);
                                T12 = (-T7 * dAlphaz_dVg - h.cdgb - T0 * dVdsat_dVg) * dVgs_eff_dVg;
                                T11 = -T7 * dAlphaz_dVb - T10 - T0 * dVdsat_dVb;
                                T10 = -4.0 * T4 * (T2 - 0.5 + 0.5 * T5) - h.cddb;
                                tmp = -(T10 + T11 + T12);
                                h.cbgb = -(h.cggb + h.cdgb + T12);
                                h.cbdb = -(h.cgdb + h.cddb + T10);
                                h.cbsb = -(h.cgsb + h.cdsb + tmp);
                            }
                        } else {
                            if Vds >= Vdsat {
                                T1 = Vdsat / 3.0;
                                qgate = CoxWL * (Vgs_eff - Vfb - pp.phi - T1);
                                T2 = -Two_Third_CoxWL * Vgst;
                                qbulk = -(qgate + T2);
                                qdrn = 0.5 * T2;
                                h.cggb = One_Third_CoxWL * (3.0 - dVdsat_dVg) * dVgs_eff_dVg;
                                T2 = -One_Third_CoxWL * dVdsat_dVb;
                                h.cgsb = -(h.cggb + T2);
                                h.cgdb = 0.0;
                                h.cdgb = -One_Third_CoxWL * dVgs_eff_dVg;
                                h.cddb = 0.0;
                                T4 = One_Third_CoxWL * dVth_dVb;
                                h.cdsb = -(T4 + h.cdgb);
                                h.cbgb = -(h.cggb - Two_Third_CoxWL * dVgs_eff_dVg);
                                T3 = -(T2 + Two_Third_CoxWL * dVth_dVb);
                                h.cbsb = -(h.cbgb + T3);
                                h.cbdb = 0.0;
                            } else {
                                Alphaz = Vgst / Vdsat;
                                T1 = 2.0 * Vdsat - Vds;
                                T2 = Vds / (3.0 * T1);
                                T3 = T2 * Vds;
                                T9 = 0.25 * CoxWL;
                                T4 = T9 * Alphaz;
                                qgate = CoxWL * (Vgs_eff - Vfb - pp.phi - 0.5 * (Vds - T3));
                                T5 = T3 / T1;
                                h.cggb = CoxWL * (1.0 - T5 * dVdsat_dVg) * dVgs_eff_dVg;
                                tmp = -CoxWL * T5 * dVdsat_dVb;
                                h.cgdb = CoxWL * (T2 - 0.5 + 0.5 * T5);
                                h.cgsb = -(h.cggb + h.cgdb + tmp);
                                T6 = 1.0 / Vdsat;
                                dAlphaz_dVg = T6 * (1.0 - Alphaz * dVdsat_dVg);
                                dAlphaz_dVb = -T6 * (dVth_dVb + Alphaz * dVdsat_dVb);
                                T7 = T1 + T3;
                                qdrn = -T4 * T7;
                                qbulk = -(qgate + qdrn + qdrn);
                                T7 *= T9;
                                T0 = T4 * (2.0 * T5 - 2.0);
                                h.cdgb = (T0 * dVdsat_dVg - T7 * dAlphaz_dVg) * dVgs_eff_dVg;
                                T12 = T0 * dVdsat_dVb - T7 * dAlphaz_dVb;
                                h.cddb = T4 * (1.0 - 2.0 * T2 - T5);
                                h.cdsb = -(h.cdgb + T12 + h.cddb);
                                h.cbgb = -(h.cggb + 2.0 * h.cdgb);
                                h.cbdb = -(h.cgdb + 2.0 * h.cddb);
                                h.cbsb = -(h.cgsb + 2.0 * h.cdsb);
                            }
                        }
                    }
                } else {
                    if Vbseff < 0.0 {
                        VbseffCV = Vbseff;
                        dVbseffCV_dVb = 1.0;
                    } else {
                        VbseffCV = pp.phi - Phis;
                        dVbseffCV_dVb = -dPhis_dVb;
                    }
                    CoxWL = m.coxe * pp.weffcv * pp.leffcv * h.nf;
                    if m.cvchargemod == 0.0 {
                        noff = n * pp.noff;
                        dnoff_dVd = pp.noff * dn_dVd;
                        dnoff_dVb = pp.noff * dn_dVb;
                        T0 = Vtm * noff;
                        voffcv = pp.voffcv;
                        VgstNVt = (Vgst - voffcv) / T0;
                        if VgstNVt > EXP_THRESHOLD {
                            Vgsteff = Vgst - voffcv;
                            dVgsteff_dVg = dVgs_eff_dVg;
                            dVgsteff_dVd = -dVth_dVd;
                            dVgsteff_dVb = -dVth_dVb;
                        } else if VgstNVt < -EXP_THRESHOLD {
                            Vgsteff = T0 * LOG_1P_MIN_EXP;
                            dVgsteff_dVg = 0.0;
                            dVgsteff_dVd = Vgsteff / noff;
                            dVgsteff_dVb = dVgsteff_dVd * dnoff_dVb;
                            dVgsteff_dVd *= dnoff_dVd;
                        } else {
                            ExpVgst = exp(VgstNVt);
                            Vgsteff = T0 * log(1.0 + ExpVgst);
                            dVgsteff_dVg = ExpVgst / (1.0 + ExpVgst);
                            dVgsteff_dVd = -dVgsteff_dVg
                                * (dVth_dVd + (Vgst - voffcv) / noff * dnoff_dVd)
                                + Vgsteff / noff * dnoff_dVd;
                            dVgsteff_dVb = -dVgsteff_dVg
                                * (dVth_dVb + (Vgst - voffcv) / noff * dnoff_dVb)
                                + Vgsteff / noff * dnoff_dVb;
                            dVgsteff_dVg *= dVgs_eff_dVg;
                        }
                    } else {
                        T0 = n * Vtm;
                        T1 = pp.mstarcv * Vgst;
                        T2 = T1 / T0;
                        if T2 > EXP_THRESHOLD {
                            T10 = T1;
                            dT10_dVg = pp.mstarcv * dVgs_eff_dVg;
                            dT10_dVd = -dVth_dVd * pp.mstarcv;
                            dT10_dVb = -dVth_dVb * pp.mstarcv;
                        } else if T2 < -EXP_THRESHOLD {
                            T10 = Vtm * LOG_1P_MIN_EXP;
                            dT10_dVg = 0.0;
                            dT10_dVd = T10 * dn_dVd;
                            dT10_dVb = T10 * dn_dVb;
                            T10 *= n;
                        } else {
                            ExpVgst = exp(T2);
                            T3 = Vtm * log(1.0 + ExpVgst);
                            T10 = n * T3;
                            dT10_dVg = pp.mstarcv * ExpVgst / (1.0 + ExpVgst);
                            dT10_dVb = T3 * dn_dVb - dT10_dVg * (dVth_dVb + Vgst * dn_dVb / n);
                            dT10_dVd = T3 * dn_dVd - dT10_dVg * (dVth_dVd + Vgst * dn_dVd / n);
                            dT10_dVg *= dVgs_eff_dVg;
                        }
                        T1 = pp.voffcbncv - (1.0 - pp.mstarcv) * Vgst;
                        T2 = T1 / T0;
                        if T2 < -EXP_THRESHOLD {
                            T3 = m.coxe * MIN_EXP / pp.cdep0;
                            T9 = pp.mstarcv + T3 * n;
                            dT9_dVg = 0.0;
                            dT9_dVd = dn_dVd * T3;
                            dT9_dVb = dn_dVb * T3;
                        } else if T2 > EXP_THRESHOLD {
                            T3 = m.coxe * MAX_EXP / pp.cdep0;
                            T9 = pp.mstarcv + T3 * n;
                            dT9_dVg = 0.0;
                            dT9_dVd = dn_dVd * T3;
                            dT9_dVb = dn_dVb * T3;
                        } else {
                            ExpVgst = exp(T2);
                            T3 = m.coxe / pp.cdep0;
                            T4 = T3 * ExpVgst;
                            T5 = T1 * T4 / T0;
                            T9 = pp.mstarcv + n * T4;
                            dT9_dVg = T3 * (pp.mstarcv - 1.0) * ExpVgst / Vtm;
                            dT9_dVb = T4 * dn_dVb - dT9_dVg * dVth_dVb - T5 * dn_dVb;
                            dT9_dVd = T4 * dn_dVd - dT9_dVg * dVth_dVd - T5 * dn_dVd;
                            dT9_dVg *= dVgs_eff_dVg;
                        }
                        Vgsteff = T10 / T9;
                        T11 = T9 * T9;
                        dVgsteff_dVg = (T9 * dT10_dVg - T10 * dT9_dVg) / T11;
                        dVgsteff_dVd = (T9 * dT10_dVd - T10 * dT9_dVd) / T11;
                        dVgsteff_dVb = (T9 * dT10_dVb - T10 * dT9_dVb) / T11;
                    }
                    if m.capmod == 1.0 {
                        Vfb = h.vfbzb;
                        V3 = Vfb - Vgs_eff + VbseffCV - DELTA_3;
                        if Vfb <= 0.0 {
                            T0 = sqrt(V3 * V3 - 4.0 * DELTA_3 * Vfb);
                        } else {
                            T0 = sqrt(V3 * V3 + 4.0 * DELTA_3 * Vfb);
                        }
                        T1 = 0.5 * (1.0 + V3 / T0);
                        Vfbeff = Vfb - 0.5 * (V3 + T0);
                        dVfbeff_dVg = T1 * dVgs_eff_dVg;
                        dVfbeff_dVb = -T1 * dVbseffCV_dVb;
                        Qac0 = CoxWL * (Vfbeff - Vfb);
                        dQac0_dVg = CoxWL * dVfbeff_dVg;
                        dQac0_dVb = CoxWL * dVfbeff_dVb;
                        T0 = 0.5 * pp.k1ox;
                        T3 = Vgs_eff - Vfbeff - VbseffCV - Vgsteff;
                        if pp.k1ox == 0.0 {
                            T1 = 0.0;
                            T2 = 0.0;
                        } else if T3 < 0.0 {
                            T1 = T0 + T3 / pp.k1ox;
                            T2 = CoxWL;
                        } else {
                            T1 = sqrt(T0 * T0 + T3);
                            T2 = CoxWL * T0 / T1;
                        }
                        Qsub0 = CoxWL * pp.k1ox * (T1 - T0);
                        dQsub0_dVg = T2 * (dVgs_eff_dVg - dVfbeff_dVg - dVgsteff_dVg);
                        dQsub0_dVd = -T2 * dVgsteff_dVd;
                        dQsub0_dVb = -T2 * (dVfbeff_dVb + dVbseffCV_dVb + dVgsteff_dVb);
                        AbulkCV = Abulk0 * pp.abulkcvfactor;
                        dAbulkCV_dVb = pp.abulkcvfactor * dAbulk0_dVb;
                        VdsatCV = Vgsteff / AbulkCV;
                        T0 = VdsatCV - Vds - DELTA_4;
                        dT0_dVg = 1.0 / AbulkCV;
                        dT0_dVb = -VdsatCV * dAbulkCV_dVb / AbulkCV;
                        T1 = sqrt(T0 * T0 + 4.0 * DELTA_4 * VdsatCV);
                        dT1_dVg = (T0 + DELTA_4 + DELTA_4) / T1;
                        dT1_dVd = -T0 / T1;
                        dT1_dVb = dT1_dVg * dT0_dVb;
                        dT1_dVg *= dT0_dVg;
                        if T0 >= 0.0 {
                            VdseffCV = VdsatCV - 0.5 * (T0 + T1);
                            dVdseffCV_dVg = 0.5 * (dT0_dVg - dT1_dVg);
                            dVdseffCV_dVd = 0.5 * (1.0 - dT1_dVd);
                            dVdseffCV_dVb = 0.5 * (dT0_dVb - dT1_dVb);
                        } else {
                            T3 = (DELTA_4 + DELTA_4) / (T1 - T0);
                            T4 = 1.0 - T3;
                            T5 = VdsatCV * T3 / (T1 - T0);
                            VdseffCV = VdsatCV * T4;
                            dVdseffCV_dVg = dT0_dVg * T4 + T5 * (dT1_dVg - dT0_dVg);
                            dVdseffCV_dVd = T5 * (dT1_dVd + 1.0);
                            dVdseffCV_dVb = dT0_dVb * (T4 - T5) + T5 * dT1_dVb;
                        }
                        if Vds == 0.0 {
                            VdseffCV = 0.0;
                            dVdseffCV_dVg = 0.0;
                            dVdseffCV_dVb = 0.0;
                        }
                        T0 = AbulkCV * VdseffCV;
                        T1 = 12.0 * (Vgsteff - 0.5 * T0 + 1.0e-20);
                        T2 = VdseffCV / T1;
                        T3 = T0 * T2;
                        T4 = (1.0 - 12.0 * T2 * T2 * AbulkCV);
                        T5 = (6.0 * T0 * (4.0 * Vgsteff - T0) / (T1 * T1) - 0.5);
                        T6 = 12.0 * T2 * T2 * Vgsteff;
                        qgate = CoxWL * (Vgsteff - 0.5 * VdseffCV + T3);
                        Cgg1 = CoxWL * (T4 + T5 * dVdseffCV_dVg);
                        Cgd1 = CoxWL * T5 * dVdseffCV_dVd + Cgg1 * dVgsteff_dVd;
                        Cgb1 =
                            CoxWL * (T5 * dVdseffCV_dVb + T6 * dAbulkCV_dVb) + Cgg1 * dVgsteff_dVb;
                        Cgg1 *= dVgsteff_dVg;
                        T7 = 1.0 - AbulkCV;
                        qbulk = CoxWL * T7 * (0.5 * VdseffCV - T3);
                        T4 = -T7 * (T4 - 1.0);
                        T5 = -T7 * T5;
                        T6 = -(T7 * T6 + (0.5 * VdseffCV - T3));
                        Cbg1 = CoxWL * (T4 + T5 * dVdseffCV_dVg);
                        Cbd1 = CoxWL * T5 * dVdseffCV_dVd + Cbg1 * dVgsteff_dVd;
                        Cbb1 =
                            CoxWL * (T5 * dVdseffCV_dVb + T6 * dAbulkCV_dVb) + Cbg1 * dVgsteff_dVb;
                        Cbg1 *= dVgsteff_dVg;
                        if m.xpart > 0.5 {
                            T1 = T1 + T1;
                            qsrc = -CoxWL * (0.5 * Vgsteff + 0.25 * T0 - T0 * T0 / T1);
                            T7 = (4.0 * Vgsteff - T0) / (T1 * T1);
                            T4 = -(0.5 + 24.0 * T0 * T0 / (T1 * T1));
                            T5 = -(0.25 * AbulkCV - 12.0 * AbulkCV * T0 * T7);
                            T6 = -(0.25 * VdseffCV - 12.0 * T0 * VdseffCV * T7);
                            Csg = CoxWL * (T4 + T5 * dVdseffCV_dVg);
                            Csd = CoxWL * T5 * dVdseffCV_dVd + Csg * dVgsteff_dVd;
                            Csb = CoxWL * (T5 * dVdseffCV_dVb + T6 * dAbulkCV_dVb)
                                + Csg * dVgsteff_dVb;
                            Csg *= dVgsteff_dVg;
                        } else if m.xpart < 0.5 {
                            T1 = T1 / 12.0;
                            T2 = 0.5 * CoxWL / (T1 * T1);
                            T3 = Vgsteff
                                * (2.0 * T0 * T0 / 3.0 + Vgsteff * (Vgsteff - 4.0 * T0 / 3.0))
                                - 2.0 * T0 * T0 * T0 / 15.0;
                            qsrc = -T2 * T3;
                            T7 = 4.0 / 3.0 * Vgsteff * (Vgsteff - T0) + 0.4 * T0 * T0;
                            T4 = -2.0 * qsrc / T1
                                - T2 * (Vgsteff * (3.0 * Vgsteff - 8.0 * T0 / 3.0)
                                    + 2.0 * T0 * T0 / 3.0);
                            T5 = (qsrc / T1 + T2 * T7) * AbulkCV;
                            T6 = (qsrc / T1 * VdseffCV + T2 * T7 * VdseffCV);
                            Csg = (T4 + T5 * dVdseffCV_dVg);
                            Csd = T5 * dVdseffCV_dVd + Csg * dVgsteff_dVd;
                            Csb = (T5 * dVdseffCV_dVb + T6 * dAbulkCV_dVb) + Csg * dVgsteff_dVb;
                            Csg *= dVgsteff_dVg;
                        } else {
                            qsrc = -0.5 * (qgate + qbulk);
                            Csg = -0.5 * (Cgg1 + Cbg1);
                            Csb = -0.5 * (Cgb1 + Cbb1);
                            Csd = -0.5 * (Cgd1 + Cbd1);
                        }
                        qgate += Qac0 + Qsub0;
                        qbulk -= (Qac0 + Qsub0);
                        qdrn = -(qgate + qbulk + qsrc);
                        Cgg = dQac0_dVg + dQsub0_dVg + Cgg1;
                        Cgd = dQsub0_dVd + Cgd1;
                        Cgb = dQac0_dVb + dQsub0_dVb + Cgb1;
                        Cbg = Cbg1 - dQac0_dVg - dQsub0_dVg;
                        Cbd = Cbd1 - dQsub0_dVd;
                        Cbb = Cbb1 - dQac0_dVb - dQsub0_dVb;
                        Cgb *= dVbseff_dVb;
                        Cbb *= dVbseff_dVb;
                        Csb *= dVbseff_dVb;
                        h.cggb = Cgg;
                        h.cgsb = -(Cgg + Cgd + Cgb);
                        h.cgdb = Cgd;
                        h.cdgb = -(Cgg + Cbg + Csg);
                        h.cdsb = (Cgg + Cgd + Cgb + Cbg + Cbd + Cbb + Csg + Csd + Csb);
                        h.cddb = -(Cgd + Cbd + Csd);
                        h.cbgb = Cbg;
                        h.cbsb = -(Cbg + Cbd + Cbb);
                        h.cbdb = Cbd;
                    } else if m.capmod == 2.0 {
                        V3 = h.vfbzb - Vgs_eff + VbseffCV - DELTA_3;
                        if h.vfbzb <= 0.0 {
                            T0 = sqrt(V3 * V3 - 4.0 * DELTA_3 * h.vfbzb);
                        } else {
                            T0 = sqrt(V3 * V3 + 4.0 * DELTA_3 * h.vfbzb);
                        }
                        T1 = 0.5 * (1.0 + V3 / T0);
                        Vfbeff = h.vfbzb - 0.5 * (V3 + T0);
                        dVfbeff_dVg = T1 * dVgs_eff_dVg;
                        dVfbeff_dVb = -T1 * dVbseffCV_dVb;
                        Cox = m.coxp;
                        Tox = 1.0e8 * m.toxp;
                        T0 = (Vgs_eff - VbseffCV - h.vfbzb) / Tox;
                        dT0_dVg = dVgs_eff_dVg / Tox;
                        dT0_dVb = -dVbseffCV_dVb / Tox;
                        tmp = T0 * pp.acde;
                        if (-EXP_THRESHOLD < tmp) && (tmp < EXP_THRESHOLD) {
                            Tcen = pp.ldeb * exp(tmp);
                            dTcen_dVg = pp.acde * Tcen;
                            dTcen_dVb = dTcen_dVg * dT0_dVb;
                            dTcen_dVg *= dT0_dVg;
                        } else if tmp <= -EXP_THRESHOLD {
                            Tcen = pp.ldeb * MIN_EXP;
                            dTcen_dVb = 0.0;
                            dTcen_dVg = dTcen_dVb;
                        } else {
                            Tcen = pp.ldeb * MAX_EXP;
                            dTcen_dVb = 0.0;
                            dTcen_dVg = dTcen_dVb;
                        }
                        LINK = 1.0e-3 * m.toxp;
                        V3 = pp.ldeb - Tcen - LINK;
                        V4 = sqrt(V3 * V3 + 4.0 * LINK * pp.ldeb);
                        Tcen = pp.ldeb - 0.5 * (V3 + V4);
                        T1 = 0.5 * (1.0 + V3 / V4);
                        dTcen_dVg *= T1;
                        dTcen_dVb *= T1;
                        Ccen = epssub / Tcen;
                        T2 = Cox / (Cox + Ccen);
                        Coxeff = T2 * Ccen;
                        T3 = -Ccen / Tcen;
                        dCoxeff_dVg = T2 * T2 * T3;
                        dCoxeff_dVb = dCoxeff_dVg * dTcen_dVb;
                        dCoxeff_dVg *= dTcen_dVg;
                        CoxWLcen = CoxWL * Coxeff / m.coxe;
                        Qac0 = CoxWLcen * (Vfbeff - h.vfbzb);
                        QovCox = Qac0 / Coxeff;
                        dQac0_dVg = CoxWLcen * dVfbeff_dVg + QovCox * dCoxeff_dVg;
                        dQac0_dVb = CoxWLcen * dVfbeff_dVb + QovCox * dCoxeff_dVb;
                        T0 = 0.5 * pp.k1ox;
                        T3 = Vgs_eff - Vfbeff - VbseffCV - Vgsteff;
                        if pp.k1ox == 0.0 {
                            T1 = 0.0;
                            T2 = 0.0;
                        } else if T3 < 0.0 {
                            T1 = T0 + T3 / pp.k1ox;
                            T2 = CoxWLcen;
                        } else {
                            T1 = sqrt(T0 * T0 + T3);
                            T2 = CoxWLcen * T0 / T1;
                        }
                        Qsub0 = CoxWLcen * pp.k1ox * (T1 - T0);
                        QovCox = Qsub0 / Coxeff;
                        dQsub0_dVg =
                            T2 * (dVgs_eff_dVg - dVfbeff_dVg - dVgsteff_dVg) + QovCox * dCoxeff_dVg;
                        dQsub0_dVd = -T2 * dVgsteff_dVd;
                        dQsub0_dVb = -T2 * (dVfbeff_dVb + dVbseffCV_dVb + dVgsteff_dVb)
                            + QovCox * dCoxeff_dVb;
                        if pp.k1ox <= 0.0 {
                            Denomi = 0.25 * pp.moin * Vtm;
                            T0 = 0.5 * pp.sqrtphi;
                        } else {
                            Denomi = pp.moin * Vtm * pp.k1ox * pp.k1ox;
                            T0 = pp.k1ox * pp.sqrtphi;
                        }
                        T1 = 2.0 * T0 + Vgsteff;
                        DeltaPhi = Vtm * log(1.0 + T1 * Vgsteff / Denomi);
                        dDeltaPhi_dVg = 2.0 * Vtm * (T1 - T0) / (Denomi + T1 * Vgsteff);
                        T0 = Vgsteff - DeltaPhi - 0.001;
                        dT0_dVg = 1.0 - dDeltaPhi_dVg;
                        T1 = sqrt(T0 * T0 + Vgsteff * 0.004);
                        VgDP = 0.5 * (T0 + T1);
                        dVgDP_dVg = 0.5 * (dT0_dVg + (T0 * dT0_dVg + 0.002) / T1);
                        Tox += Tox;
                        T0 = (Vgsteff + h.vtfbphi2) / Tox;
                        tmp = exp(m.bdos * 0.7 * log(T0));
                        T1 = 1.0 + tmp;
                        T2 = m.bdos * 0.7 * tmp / (T0 * Tox);
                        Tcen = m.ados * 1.9e-9 / T1;
                        dTcen_dVg = -Tcen * T2 / T1;
                        dTcen_dVd = dTcen_dVg * dVgsteff_dVd;
                        dTcen_dVb = dTcen_dVg * dVgsteff_dVb;
                        dTcen_dVg *= dVgsteff_dVg;
                        Ccen = epssub / Tcen;
                        T0 = Cox / (Cox + Ccen);
                        Coxeff = T0 * Ccen;
                        T1 = -Ccen / Tcen;
                        dCoxeff_dVg = T0 * T0 * T1;
                        dCoxeff_dVd = dCoxeff_dVg * dTcen_dVd;
                        dCoxeff_dVb = dCoxeff_dVg * dTcen_dVb;
                        dCoxeff_dVg *= dTcen_dVg;
                        CoxWLcen = CoxWL * Coxeff / m.coxe;
                        AbulkCV = Abulk0 * pp.abulkcvfactor;
                        dAbulkCV_dVb = pp.abulkcvfactor * dAbulk0_dVb;
                        VdsatCV = VgDP / AbulkCV;
                        T0 = VdsatCV - Vds - DELTA_4;
                        dT0_dVg = dVgDP_dVg / AbulkCV;
                        dT0_dVb = -VdsatCV * dAbulkCV_dVb / AbulkCV;
                        T1 = sqrt(T0 * T0 + 4.0 * DELTA_4 * VdsatCV);
                        dT1_dVg = (T0 + DELTA_4 + DELTA_4) / T1;
                        dT1_dVd = -T0 / T1;
                        dT1_dVb = dT1_dVg * dT0_dVb;
                        dT1_dVg *= dT0_dVg;
                        if T0 >= 0.0 {
                            VdseffCV = VdsatCV - 0.5 * (T0 + T1);
                            dVdseffCV_dVg = 0.5 * (dT0_dVg - dT1_dVg);
                            dVdseffCV_dVd = 0.5 * (1.0 - dT1_dVd);
                            dVdseffCV_dVb = 0.5 * (dT0_dVb - dT1_dVb);
                        } else {
                            T3 = (DELTA_4 + DELTA_4) / (T1 - T0);
                            T4 = 1.0 - T3;
                            T5 = VdsatCV * T3 / (T1 - T0);
                            VdseffCV = VdsatCV * T4;
                            dVdseffCV_dVg = dT0_dVg * T4 + T5 * (dT1_dVg - dT0_dVg);
                            dVdseffCV_dVd = T5 * (dT1_dVd + 1.0);
                            dVdseffCV_dVb = dT0_dVb * (T4 - T5) + T5 * dT1_dVb;
                        }
                        if Vds == 0.0 {
                            VdseffCV = 0.0;
                            dVdseffCV_dVg = 0.0;
                            dVdseffCV_dVb = 0.0;
                        }
                        T0 = AbulkCV * VdseffCV;
                        T1 = VgDP;
                        T2 = 12.0 * (T1 - 0.5 * T0 + 1.0e-20);
                        T3 = T0 / T2;
                        T4 = 1.0 - 12.0 * T3 * T3;
                        T5 = AbulkCV * (6.0 * T0 * (4.0 * T1 - T0) / (T2 * T2) - 0.5);
                        T6 = T5 * VdseffCV / AbulkCV;
                        qgate = CoxWLcen * (T1 - T0 * (0.5 - T3));
                        QovCox = qgate / Coxeff;
                        Cgg1 = CoxWLcen * (T4 * dVgDP_dVg + T5 * dVdseffCV_dVg);
                        Cgd1 = CoxWLcen * T5 * dVdseffCV_dVd
                            + Cgg1 * dVgsteff_dVd
                            + QovCox * dCoxeff_dVd;
                        Cgb1 = CoxWLcen * (T5 * dVdseffCV_dVb + T6 * dAbulkCV_dVb)
                            + Cgg1 * dVgsteff_dVb
                            + QovCox * dCoxeff_dVb;
                        Cgg1 = Cgg1 * dVgsteff_dVg + QovCox * dCoxeff_dVg;
                        T7 = 1.0 - AbulkCV;
                        T8 = T2 * T2;
                        T9 = 12.0 * T7 * T0 * T0 / (T8 * AbulkCV);
                        T10 = T9 * dVgDP_dVg;
                        T11 = -T7 * T5 / AbulkCV;
                        T12 = -(T9 * T1 / AbulkCV + VdseffCV * (0.5 - T0 / T2));
                        qbulk = CoxWLcen * T7 * (0.5 * VdseffCV - T0 * VdseffCV / T2);
                        QovCox = qbulk / Coxeff;
                        Cbg1 = CoxWLcen * (T10 + T11 * dVdseffCV_dVg);
                        Cbd1 = CoxWLcen * T11 * dVdseffCV_dVd
                            + Cbg1 * dVgsteff_dVd
                            + QovCox * dCoxeff_dVd;
                        Cbb1 = CoxWLcen * (T11 * dVdseffCV_dVb + T12 * dAbulkCV_dVb)
                            + Cbg1 * dVgsteff_dVb
                            + QovCox * dCoxeff_dVb;
                        Cbg1 = Cbg1 * dVgsteff_dVg + QovCox * dCoxeff_dVg;
                        if m.xpart > 0.5 {
                            qsrc = -CoxWLcen * (T1 / 2.0 + T0 / 4.0 - 0.5 * T0 * T0 / T2);
                            QovCox = qsrc / Coxeff;
                            T2 += T2;
                            T3 = T2 * T2;
                            T7 = -(0.25 - 12.0 * T0 * (4.0 * T1 - T0) / T3);
                            T4 = -(0.5 + 24.0 * T0 * T0 / T3) * dVgDP_dVg;
                            T5 = T7 * AbulkCV;
                            T6 = T7 * VdseffCV;
                            Csg = CoxWLcen * (T4 + T5 * dVdseffCV_dVg);
                            Csd = CoxWLcen * T5 * dVdseffCV_dVd
                                + Csg * dVgsteff_dVd
                                + QovCox * dCoxeff_dVd;
                            Csb = CoxWLcen * (T5 * dVdseffCV_dVb + T6 * dAbulkCV_dVb)
                                + Csg * dVgsteff_dVb
                                + QovCox * dCoxeff_dVb;
                            Csg = Csg * dVgsteff_dVg + QovCox * dCoxeff_dVg;
                        } else if m.xpart < 0.5 {
                            T2 = T2 / 12.0;
                            T3 = 0.5 * CoxWLcen / (T2 * T2);
                            T4 = T1 * (2.0 * T0 * T0 / 3.0 + T1 * (T1 - 4.0 * T0 / 3.0))
                                - 2.0 * T0 * T0 * T0 / 15.0;
                            qsrc = -T3 * T4;
                            QovCox = qsrc / Coxeff;
                            T8 = 4.0 / 3.0 * T1 * (T1 - T0) + 0.4 * T0 * T0;
                            T5 = -2.0 * qsrc / T2
                                - T3 * (T1 * (3.0 * T1 - 8.0 * T0 / 3.0) + 2.0 * T0 * T0 / 3.0);
                            T6 = AbulkCV * (qsrc / T2 + T3 * T8);
                            T7 = T6 * VdseffCV / AbulkCV;
                            Csg = T5 * dVgDP_dVg + T6 * dVdseffCV_dVg;
                            Csd = Csg * dVgsteff_dVd + T6 * dVdseffCV_dVd + QovCox * dCoxeff_dVd;
                            Csb = Csg * dVgsteff_dVb
                                + T6 * dVdseffCV_dVb
                                + T7 * dAbulkCV_dVb
                                + QovCox * dCoxeff_dVb;
                            Csg = Csg * dVgsteff_dVg + QovCox * dCoxeff_dVg;
                        } else {
                            qsrc = -0.5 * qgate;
                            Csg = -0.5 * Cgg1;
                            Csd = -0.5 * Cgd1;
                            Csb = -0.5 * Cgb1;
                        }
                        qgate += Qac0 + Qsub0 - qbulk;
                        qbulk -= (Qac0 + Qsub0);
                        qdrn = -(qgate + qbulk + qsrc);
                        Cbg = Cbg1 - dQac0_dVg - dQsub0_dVg;
                        Cbd = Cbd1 - dQsub0_dVd;
                        Cbb = Cbb1 - dQac0_dVb - dQsub0_dVb;
                        Cgg = Cgg1 - Cbg;
                        Cgd = Cgd1 - Cbd;
                        Cgb = Cgb1 - Cbb;
                        Cgb *= dVbseff_dVb;
                        Cbb *= dVbseff_dVb;
                        Csb *= dVbseff_dVb;
                        h.cggb = Cgg;
                        h.cgsb = -(Cgg + Cgd + Cgb);
                        h.cgdb = Cgd;
                        h.cdgb = -(Cgg + Cbg + Csg);
                        h.cdsb = (Cgg + Cgd + Cgb + Cbg + Cbd + Cbb + Csg + Csd + Csb);
                        h.cddb = -(Cgd + Cbd + Csd);
                        h.cbgb = Cbg;
                        h.cbsb = -(Cbg + Cbd + Cbb);
                        h.cbdb = Cbd;
                    }
                }
                h.csgb = -h.cggb - h.cdgb - h.cbgb;
                h.csdb = -h.cgdb - h.cddb - h.cbdb;
                h.cssb = -h.cgsb - h.cdsb - h.cbsb;
                h.cgbb = -h.cgdb - h.cggb - h.cgsb;
                h.cdbb = -h.cddb - h.cdgb - h.cdsb;
                h.cbbb = -h.cbgb - h.cbdb - h.cbsb;
                h.csbb = -h.cgbb - h.cdbb - h.cbbb;
                h.qgate = qgate;
                h.qbulk = qbulk;
                h.qdrn = qdrn;
                h.qsrc = -(qgate + qbulk + qdrn);
                if ((h.trnqsmod) != 0.0) || ((h.acnqsmod) != 0.0) {
                    qcheq = -(qbulk + qgate);
                    h.qchqs = qcheq;
                    h.cqgb = -(h.cggb + h.cbgb);
                    h.cqdb = -(h.cgdb + h.cbdb);
                    h.cqsb = -(h.cgsb + h.cbsb);
                    h.cqbb = -(h.cqgb + h.cqdb + h.cqsb);
                    CoxWL = m.coxe * pp.weffcv * h.nf * pp.leffcv;
                    T1 = h.gcrg / CoxWL;
                    h.gtau = T1 * ScalingFactor;
                    if (h.acnqsmod != 0.0) {
                        h.taunet = 1.0 / T1;
                    }
                    cx.s0()[S_QCHEQ] = qcheq;
                    if (mode & (MODEINITTRAN) != 0) {
                        cx.s1_mut()[S_QCHEQ] = cx.s0()[S_QCHEQ];
                    }
                    if (h.trnqsmod != 0.0) {
                        error = niintegrate(cx, &mut geq, &mut ceq, 0.0, S_QCHEQ);
                        if (error != 0.0) {
                            return Err("BSIM4load: NIintegrate failed");
                        }
                    }
                }
            } // finished:
            if (ChargeComputationNeeded != 0.0) {
                czbd = m.dunitareatempjctcap * h.adeff;
                czbs = m.sunitareatempjctcap * h.aseff;
                czbdsw = m.dunitlengthsidewalltempjctcap * h.pdeff;
                czbdswg = m.dunitlengthgatesidewalltempjctcap * pp.weffcj * h.nf;
                czbssw = m.sunitlengthsidewalltempjctcap * h.pseff;
                czbsswg = m.sunitlengthgatesidewalltempjctcap * pp.weffcj * h.nf;
                MJS = m.sbulkjctbotgradingcoeff;
                MJSWS = m.sbulkjctsidegradingcoeff;
                MJSWGS = m.sbulkjctgatesidegradingcoeff;
                MJD = m.dbulkjctbotgradingcoeff;
                MJSWD = m.dbulkjctsidegradingcoeff;
                MJSWGD = m.dbulkjctgatesidegradingcoeff;
                if vbs_jct == 0.0 {
                    cx.s0()[S_QBS] = 0.0;
                    h.capbs = czbs + czbssw + czbsswg;
                } else if vbs_jct < 0.0 {
                    if czbs > 0.0 {
                        arg = 1.0 - vbs_jct / m.phibs;
                        if MJS == 0.5 {
                            sarg = 1.0 / sqrt(arg);
                        } else {
                            sarg = exp(-MJS * log(arg));
                        }
                        cx.s0()[S_QBS] = m.phibs * czbs * (1.0 - arg * sarg) / (1.0 - MJS);
                        h.capbs = czbs * sarg;
                    } else {
                        cx.s0()[S_QBS] = 0.0;
                        h.capbs = 0.0;
                    }
                    if czbssw > 0.0 {
                        arg = 1.0 - vbs_jct / m.phibsws;
                        if MJSWS == 0.5 {
                            sarg = 1.0 / sqrt(arg);
                        } else {
                            sarg = exp(-MJSWS * log(arg));
                        }
                        cx.s0()[S_QBS] += m.phibsws * czbssw * (1.0 - arg * sarg) / (1.0 - MJSWS);
                        h.capbs += czbssw * sarg;
                    }
                    if czbsswg > 0.0 {
                        arg = 1.0 - vbs_jct / m.phibswgs;
                        if MJSWGS == 0.5 {
                            sarg = 1.0 / sqrt(arg);
                        } else {
                            sarg = exp(-MJSWGS * log(arg));
                        }
                        cx.s0()[S_QBS] +=
                            m.phibswgs * czbsswg * (1.0 - arg * sarg) / (1.0 - MJSWGS);
                        h.capbs += czbsswg * sarg;
                    }
                } else {
                    T0 = czbs + czbssw + czbsswg;
                    T1 = vbs_jct
                        * (czbs * MJS / m.phibs
                            + czbssw * MJSWS / m.phibsws
                            + czbsswg * MJSWGS / m.phibswgs);
                    cx.s0()[S_QBS] = vbs_jct * (T0 + 0.5 * T1);
                    h.capbs = T0 + T1;
                }
                if vbd_jct == 0.0 {
                    cx.s0()[S_QBD] = 0.0;
                    h.capbd = czbd + czbdsw + czbdswg;
                } else if vbd_jct < 0.0 {
                    if czbd > 0.0 {
                        arg = 1.0 - vbd_jct / m.phibd;
                        if MJD == 0.5 {
                            sarg = 1.0 / sqrt(arg);
                        } else {
                            sarg = exp(-MJD * log(arg));
                        }
                        cx.s0()[S_QBD] = m.phibd * czbd * (1.0 - arg * sarg) / (1.0 - MJD);
                        h.capbd = czbd * sarg;
                    } else {
                        cx.s0()[S_QBD] = 0.0;
                        h.capbd = 0.0;
                    }
                    if czbdsw > 0.0 {
                        arg = 1.0 - vbd_jct / m.phibswd;
                        if MJSWD == 0.5 {
                            sarg = 1.0 / sqrt(arg);
                        } else {
                            sarg = exp(-MJSWD * log(arg));
                        }
                        cx.s0()[S_QBD] += m.phibswd * czbdsw * (1.0 - arg * sarg) / (1.0 - MJSWD);
                        h.capbd += czbdsw * sarg;
                    }
                    if czbdswg > 0.0 {
                        arg = 1.0 - vbd_jct / m.phibswgd;
                        if MJSWGD == 0.5 {
                            sarg = 1.0 / sqrt(arg);
                        } else {
                            sarg = exp(-MJSWGD * log(arg));
                        }
                        cx.s0()[S_QBD] +=
                            m.phibswgd * czbdswg * (1.0 - arg * sarg) / (1.0 - MJSWGD);
                        h.capbd += czbdswg * sarg;
                    }
                } else {
                    T0 = czbd + czbdsw + czbdswg;
                    T1 = vbd_jct
                        * (czbd * MJD / m.phibd
                            + czbdsw * MJSWD / m.phibswd
                            + czbdswg * MJSWGD / m.phibswgd);
                    cx.s0()[S_QBD] = vbd_jct * (T0 + 0.5 * T1);
                    h.capbd = T0 + T1;
                }
            }
            if (h.off == 0.0) || (!(mode & (MODEINITFIX) != 0)) {
                if Check == 1.0 {
                    cx.noncon();
                } else if !NEWCONV {
                    if h.mode >= 0.0 {
                        Idtot = h.cd + h.csub + h.igidl - h.cbd;
                    } else {
                        Idtot = h.cd + h.cbd - h.igidl;
                    }
                    tol0 = cx.reltol() * max_(fabs(cdhat), fabs(Idtot)) + cx.abstol();
                    tol1 = cx.reltol() * max_(fabs(cseshat), fabs(Isestot)) + cx.abstol();
                    tol2 = cx.reltol() * max_(fabs(cdedhat), fabs(Idedtot)) + cx.abstol();
                    tol3 = cx.reltol() * max_(fabs(cgshat), fabs(Igstot)) + cx.abstol();
                    tol4 = cx.reltol() * max_(fabs(cgdhat), fabs(Igdtot)) + cx.abstol();
                    tol5 = cx.reltol() * max_(fabs(cgbhat), fabs(Igbtot)) + cx.abstol();
                    if (fabs(cdhat - Idtot) >= tol0)
                        || (fabs(cseshat - Isestot) >= tol1)
                        || (fabs(cdedhat - Idedtot) >= tol2)
                    {
                        cx.noncon();
                    } else if (fabs(cgshat - Igstot) >= tol3)
                        || (fabs(cgdhat - Igdtot) >= tol4)
                        || (fabs(cgbhat - Igbtot) >= tol5)
                    {
                        cx.noncon();
                    } else {
                        Ibtot = h.cbs + h.cbd - h.igidl - h.igisl - h.csub;
                        tol6 = cx.reltol() * max_(fabs(cbhat), fabs(Ibtot)) + cx.abstol();
                        if fabs(cbhat - Ibtot) > tol6 {
                            cx.noncon();
                        }
                    }
                }
            }
            cx.s0()[S_VDS] = vds;
            cx.s0()[S_VGS] = vgs;
            cx.s0()[S_VBS] = vbs;
            cx.s0()[S_VBD] = vbd;
            cx.s0()[S_VGES] = vges;
            cx.s0()[S_VGMS] = vgms;
            cx.s0()[S_VDBS] = vdbs;
            cx.s0()[S_VDBD] = vdbd;
            cx.s0()[S_VSBS] = vsbs;
            cx.s0()[S_VSES] = vses;
            cx.s0()[S_VDES] = vdes;
            cx.s0()[S_QDEF] = qdef;
            if !(ChargeComputationNeeded != 0.0) {
                go = Go::L850;
                break 'main;
            }
            if h.rgatemod == 3.0 {
                vgdx = vgmd;
                vgsx = vgms;
            } else {
                vgdx = vgd;
                vgsx = vgs;
            }
            if m.capmod == 0.0 {
                cgdo = pp.cgdo;
                qgdo = pp.cgdo * vgdx;
                cgso = pp.cgso;
                qgso = pp.cgso * vgsx;
            } else {
                T0 = vgdx + DELTA_1;
                T1 = sqrt(T0 * T0 + 4.0 * DELTA_1);
                T2 = 0.5 * (T0 - T1);
                T3 = pp.weffcv * pp.cgdl;
                T4 = sqrt(1.0 - 4.0 * T2 / pp.ckappad);
                cgdo = pp.cgdo + T3 - T3 * (1.0 - 1.0 / T4) * (0.5 - 0.5 * T0 / T1);
                qgdo = (pp.cgdo + T3) * vgdx - T3 * (T2 + 0.5 * pp.ckappad * (T4 - 1.0));
                T0 = vgsx + DELTA_1;
                T1 = sqrt(T0 * T0 + 4.0 * DELTA_1);
                T2 = 0.5 * (T0 - T1);
                T3 = pp.weffcv * pp.cgsl;
                T4 = sqrt(1.0 - 4.0 * T2 / pp.ckappas);
                cgso = pp.cgso + T3 - T3 * (1.0 - 1.0 / T4) * (0.5 - 0.5 * T0 / T1);
                qgso = (pp.cgso + T3) * vgsx - T3 * (T2 + 0.5 * pp.ckappas * (T4 - 1.0));
            }
            if h.nf != 1.0 {
                cgdo *= h.nf;
                cgso *= h.nf;
                qgdo *= h.nf;
                qgso *= h.nf;
            }
            h.cgdo = cgdo;
            h.qgdo = qgdo;
            h.cgso = cgso;
            h.qgso = qgso;
            go = Go::L755;
        }
    }
    // line755:
    if go == Go::L755 {
        'l755: {
            ag0 = cx.ag0();
            if h.mode > 0.0 {
                if h.trnqsmod == 0.0 {
                    qdrn -= qgdo;
                    if h.rgatemod == 3.0 {
                        gcgmgmb = (cgdo + cgso + pp.cgbo) * ag0;
                        gcgmdb = -cgdo * ag0;
                        gcgmsb = -cgso * ag0;
                        gcgmbb = -pp.cgbo * ag0;
                        gcdgmb = gcgmdb;
                        gcsgmb = gcgmsb;
                        gcbgmb = gcgmbb;
                        gcggb = h.cggb * ag0;
                        gcgdb = h.cgdb * ag0;
                        gcgsb = h.cgsb * ag0;
                        gcgbb = -(gcggb + gcgdb + gcgsb);
                        gcdgb = h.cdgb * ag0;
                        gcsgb = -(h.cggb + h.cbgb + h.cdgb) * ag0;
                        gcbgb = h.cbgb * ag0;
                        qgmb = pp.cgbo * vgmb;
                        qgmid = qgdo + qgso + qgmb;
                        qbulk -= qgmb;
                        qsrc = -(qgate + qgmid + qbulk + qdrn);
                    } else {
                        gcggb = (h.cggb + cgdo + cgso + pp.cgbo) * ag0;
                        gcgdb = (h.cgdb - cgdo) * ag0;
                        gcgsb = (h.cgsb - cgso) * ag0;
                        gcgbb = -(gcggb + gcgdb + gcgsb);
                        gcdgb = (h.cdgb - cgdo) * ag0;
                        gcsgb = -(h.cggb + h.cbgb + h.cdgb + cgso) * ag0;
                        gcbgb = (h.cbgb - pp.cgbo) * ag0;
                        gcbgmb = 0.0;
                        gcsgmb = gcbgmb;
                        gcdgmb = gcsgmb;
                        qgb = pp.cgbo * vgb;
                        qgate += qgdo + qgso + qgb;
                        qbulk -= qgb;
                        qsrc = -(qgate + qbulk + qdrn);
                    }
                    gcddb = (h.cddb + h.capbd + cgdo) * ag0;
                    gcdsb = h.cdsb * ag0;
                    gcsdb = -(h.cgdb + h.cbdb + h.cddb) * ag0;
                    gcssb = (h.capbs + cgso - (h.cgsb + h.cbsb + h.cdsb)) * ag0;
                    if !(h.rbodymod != 0.0) {
                        gcdbb = -(gcdgb + gcddb + gcdsb + gcdgmb);
                        gcsbb = -(gcsgb + gcsdb + gcssb + gcsgmb);
                        gcbdb = (h.cbdb - h.capbd) * ag0;
                        gcbsb = (h.cbsb - h.capbs) * ag0;
                        gcdbdb = 0.0;
                        gcsbsb = 0.0;
                    } else {
                        gcdbb = -(h.cddb + h.cdgb + h.cdsb) * ag0;
                        gcsbb = -(gcsgb + gcsdb + gcssb + gcsgmb) + h.capbs * ag0;
                        gcbdb = h.cbdb * ag0;
                        gcbsb = h.cbsb * ag0;
                        gcdbdb = -h.capbd * ag0;
                        gcsbsb = -h.capbs * ag0;
                    }
                    gcbbb = -(gcbdb + gcbgb + gcbsb + gcbgmb);
                    ggts = 0.0;
                    ggtb = ggts;
                    ggtd = ggtb;
                    ggtg = ggtd;
                    sxpart = 0.6;
                    dxpart = 0.4;
                    ddxpart_dVs = 0.0;
                    ddxpart_dVb = ddxpart_dVs;
                    ddxpart_dVg = ddxpart_dVb;
                    ddxpart_dVd = ddxpart_dVg;
                    dsxpart_dVs = 0.0;
                    dsxpart_dVb = dsxpart_dVs;
                    dsxpart_dVg = dsxpart_dVb;
                    dsxpart_dVd = dsxpart_dVg;
                } else {
                    qcheq = h.qchqs;
                    CoxWL = m.coxe * pp.weffcv * h.nf * pp.leffcv;
                    T0 = qdef * ScalingFactor / CoxWL;
                    h.gtg = T0 * h.gcrgg;
                    ggtg = h.gtg;
                    h.gtd = T0 * h.gcrgd;
                    ggtd = h.gtd;
                    h.gts = T0 * h.gcrgs;
                    ggts = h.gts;
                    h.gtb = T0 * h.gcrgb;
                    ggtb = h.gtb;
                    gqdef = ScalingFactor * ag0;
                    gcqgb = h.cqgb * ag0;
                    gcqdb = h.cqdb * ag0;
                    gcqsb = h.cqsb * ag0;
                    gcqbb = h.cqbb * ag0;
                    if fabs(qcheq) <= 1.0e-5 * CoxWL {
                        if m.xpart < 0.5 {
                            dxpart = 0.4;
                        } else if m.xpart > 0.5 {
                            dxpart = 0.0;
                        } else {
                            dxpart = 0.5;
                        }
                        ddxpart_dVs = 0.0;
                        ddxpart_dVb = ddxpart_dVs;
                        ddxpart_dVg = ddxpart_dVb;
                        ddxpart_dVd = ddxpart_dVg;
                    } else {
                        dxpart = qdrn / qcheq;
                        Cdd = h.cddb;
                        Csd = -(h.cgdb + h.cddb + h.cbdb);
                        ddxpart_dVd = (Cdd - dxpart * (Cdd + Csd)) / qcheq;
                        Cdg = h.cdgb;
                        Csg = -(h.cggb + h.cdgb + h.cbgb);
                        ddxpart_dVg = (Cdg - dxpart * (Cdg + Csg)) / qcheq;
                        Cds = h.cdsb;
                        Css = -(h.cgsb + h.cdsb + h.cbsb);
                        ddxpart_dVs = (Cds - dxpart * (Cds + Css)) / qcheq;
                        ddxpart_dVb = -(ddxpart_dVd + ddxpart_dVg + ddxpart_dVs);
                    }
                    sxpart = 1.0 - dxpart;
                    dsxpart_dVd = -ddxpart_dVd;
                    dsxpart_dVg = -ddxpart_dVg;
                    dsxpart_dVs = -ddxpart_dVs;
                    dsxpart_dVb = -(dsxpart_dVd + dsxpart_dVg + dsxpart_dVs);
                    if h.rgatemod == 3.0 {
                        gcgmgmb = (cgdo + cgso + pp.cgbo) * ag0;
                        gcgmdb = -cgdo * ag0;
                        gcgmsb = -cgso * ag0;
                        gcgmbb = -pp.cgbo * ag0;
                        gcdgmb = gcgmdb;
                        gcsgmb = gcgmsb;
                        gcbgmb = gcgmbb;
                        gcbgb = 0.0;
                        gcsgb = gcbgb;
                        gcdgb = gcsgb;
                        gcgbb = 0.0;
                        gcgsb = gcgbb;
                        gcgdb = gcgsb;
                        gcggb = gcgdb;
                        qgmb = pp.cgbo * vgmb;
                        qgmid = qgdo + qgso + qgmb;
                        qgate = 0.0;
                        qbulk = -qgmb;
                        qdrn = -qgdo;
                        qsrc = -(qgmid + qbulk + qdrn);
                    } else {
                        gcggb = (cgdo + cgso + pp.cgbo) * ag0;
                        gcgdb = -cgdo * ag0;
                        gcgsb = -cgso * ag0;
                        gcgbb = -pp.cgbo * ag0;
                        gcdgb = gcgdb;
                        gcsgb = gcgsb;
                        gcbgb = gcgbb;
                        gcbgmb = 0.0;
                        gcsgmb = gcbgmb;
                        gcdgmb = gcsgmb;
                        qgb = pp.cgbo * vgb;
                        qgate = qgdo + qgso + qgb;
                        qbulk = -qgb;
                        qdrn = -qgdo;
                        qsrc = -(qgate + qbulk + qdrn);
                    }
                    gcddb = (h.capbd + cgdo) * ag0;
                    gcsdb = 0.0;
                    gcdsb = gcsdb;
                    gcssb = (h.capbs + cgso) * ag0;
                    if !(h.rbodymod != 0.0) {
                        gcdbb = -(gcdgb + gcddb + gcdgmb);
                        gcsbb = -(gcsgb + gcssb + gcsgmb);
                        gcbdb = -h.capbd * ag0;
                        gcbsb = -h.capbs * ag0;
                        gcdbdb = 0.0;
                        gcsbsb = 0.0;
                    } else {
                        gcbsb = 0.0;
                        gcbdb = gcbsb;
                        gcsbb = gcbdb;
                        gcdbb = gcsbb;
                        gcdbdb = -h.capbd * ag0;
                        gcsbsb = -h.capbs * ag0;
                    }
                    gcbbb = -(gcbdb + gcbgb + gcbsb + gcbgmb);
                }
            } else {
                if h.trnqsmod == 0.0 {
                    qsrc = qdrn - qgso;
                    if h.rgatemod == 3.0 {
                        gcgmgmb = (cgdo + cgso + pp.cgbo) * ag0;
                        gcgmdb = -cgdo * ag0;
                        gcgmsb = -cgso * ag0;
                        gcgmbb = -pp.cgbo * ag0;
                        gcdgmb = gcgmdb;
                        gcsgmb = gcgmsb;
                        gcbgmb = gcgmbb;
                        gcggb = h.cggb * ag0;
                        gcgdb = h.cgsb * ag0;
                        gcgsb = h.cgdb * ag0;
                        gcgbb = -(gcggb + gcgdb + gcgsb);
                        gcdgb = -(h.cggb + h.cbgb + h.cdgb) * ag0;
                        gcsgb = h.cdgb * ag0;
                        gcbgb = h.cbgb * ag0;
                        qgmb = pp.cgbo * vgmb;
                        qgmid = qgdo + qgso + qgmb;
                        qbulk -= qgmb;
                        qdrn = -(qgate + qgmid + qbulk + qsrc);
                    } else {
                        gcggb = (h.cggb + cgdo + cgso + pp.cgbo) * ag0;
                        gcgdb = (h.cgsb - cgdo) * ag0;
                        gcgsb = (h.cgdb - cgso) * ag0;
                        gcgbb = -(gcggb + gcgdb + gcgsb);
                        gcdgb = -(h.cggb + h.cbgb + h.cdgb + cgdo) * ag0;
                        gcsgb = (h.cdgb - cgso) * ag0;
                        gcbgb = (h.cbgb - pp.cgbo) * ag0;
                        gcbgmb = 0.0;
                        gcsgmb = gcbgmb;
                        gcdgmb = gcsgmb;
                        qgb = pp.cgbo * vgb;
                        qgate += qgdo + qgso + qgb;
                        qbulk -= qgb;
                        qdrn = -(qgate + qbulk + qsrc);
                    }
                    gcddb = (h.capbd + cgdo - (h.cgsb + h.cbsb + h.cdsb)) * ag0;
                    gcdsb = -(h.cgdb + h.cbdb + h.cddb) * ag0;
                    gcsdb = h.cdsb * ag0;
                    gcssb = (h.cddb + h.capbs + cgso) * ag0;
                    if !(h.rbodymod != 0.0) {
                        gcdbb = -(gcdgb + gcddb + gcdsb + gcdgmb);
                        gcsbb = -(gcsgb + gcsdb + gcssb + gcsgmb);
                        gcbdb = (h.cbsb - h.capbd) * ag0;
                        gcbsb = (h.cbdb - h.capbs) * ag0;
                        gcdbdb = 0.0;
                        gcsbsb = 0.0;
                    } else {
                        gcdbb = -(gcdgb + gcddb + gcdsb + gcdgmb) + h.capbd * ag0;
                        gcsbb = -(h.cddb + h.cdgb + h.cdsb) * ag0;
                        gcbdb = h.cbsb * ag0;
                        gcbsb = h.cbdb * ag0;
                        gcdbdb = -h.capbd * ag0;
                        gcsbsb = -h.capbs * ag0;
                    }
                    gcbbb = -(gcbgb + gcbdb + gcbsb + gcbgmb);
                    ggts = 0.0;
                    ggtb = ggts;
                    ggtd = ggtb;
                    ggtg = ggtd;
                    sxpart = 0.4;
                    dxpart = 0.6;
                    ddxpart_dVs = 0.0;
                    ddxpart_dVb = ddxpart_dVs;
                    ddxpart_dVg = ddxpart_dVb;
                    ddxpart_dVd = ddxpart_dVg;
                    dsxpart_dVs = 0.0;
                    dsxpart_dVb = dsxpart_dVs;
                    dsxpart_dVg = dsxpart_dVb;
                    dsxpart_dVd = dsxpart_dVg;
                } else {
                    qcheq = h.qchqs;
                    CoxWL = m.coxe * pp.weffcv * h.nf * pp.leffcv;
                    T0 = qdef * ScalingFactor / CoxWL;
                    h.gtg = T0 * h.gcrgg;
                    ggtg = h.gtg;
                    h.gts = T0 * h.gcrgd;
                    ggts = h.gts;
                    h.gtd = T0 * h.gcrgs;
                    ggtd = h.gtd;
                    h.gtb = T0 * h.gcrgb;
                    ggtb = h.gtb;
                    gqdef = ScalingFactor * ag0;
                    gcqgb = h.cqgb * ag0;
                    gcqdb = h.cqsb * ag0;
                    gcqsb = h.cqdb * ag0;
                    gcqbb = h.cqbb * ag0;
                    if fabs(qcheq) <= 1.0e-5 * CoxWL {
                        if m.xpart < 0.5 {
                            sxpart = 0.4;
                        } else if m.xpart > 0.5 {
                            sxpart = 0.0;
                        } else {
                            sxpart = 0.5;
                        }
                        dsxpart_dVs = 0.0;
                        dsxpart_dVb = dsxpart_dVs;
                        dsxpart_dVg = dsxpart_dVb;
                        dsxpart_dVd = dsxpart_dVg;
                    } else {
                        sxpart = qdrn / qcheq;
                        Css = h.cddb;
                        Cds = -(h.cgdb + h.cddb + h.cbdb);
                        dsxpart_dVs = (Css - sxpart * (Css + Cds)) / qcheq;
                        Csg = h.cdgb;
                        Cdg = -(h.cggb + h.cdgb + h.cbgb);
                        dsxpart_dVg = (Csg - sxpart * (Csg + Cdg)) / qcheq;
                        Csd = h.cdsb;
                        Cdd = -(h.cgsb + h.cdsb + h.cbsb);
                        dsxpart_dVd = (Csd - sxpart * (Csd + Cdd)) / qcheq;
                        dsxpart_dVb = -(dsxpart_dVd + dsxpart_dVg + dsxpart_dVs);
                    }
                    dxpart = 1.0 - sxpart;
                    ddxpart_dVd = -dsxpart_dVd;
                    ddxpart_dVg = -dsxpart_dVg;
                    ddxpart_dVs = -dsxpart_dVs;
                    ddxpart_dVb = -(ddxpart_dVd + ddxpart_dVg + ddxpart_dVs);
                    if h.rgatemod == 3.0 {
                        gcgmgmb = (cgdo + cgso + pp.cgbo) * ag0;
                        gcgmdb = -cgdo * ag0;
                        gcgmsb = -cgso * ag0;
                        gcgmbb = -pp.cgbo * ag0;
                        gcdgmb = gcgmdb;
                        gcsgmb = gcgmsb;
                        gcbgmb = gcgmbb;
                        gcbgb = 0.0;
                        gcsgb = gcbgb;
                        gcdgb = gcsgb;
                        gcgbb = 0.0;
                        gcgsb = gcgbb;
                        gcgdb = gcgsb;
                        gcggb = gcgdb;
                        qgmb = pp.cgbo * vgmb;
                        qgmid = qgdo + qgso + qgmb;
                        qgate = 0.0;
                        qbulk = -qgmb;
                        qdrn = -qgdo;
                        qsrc = -qgso;
                    } else {
                        gcggb = (cgdo + cgso + pp.cgbo) * ag0;
                        gcgdb = -cgdo * ag0;
                        gcgsb = -cgso * ag0;
                        gcgbb = -pp.cgbo * ag0;
                        gcdgb = gcgdb;
                        gcsgb = gcgsb;
                        gcbgb = gcgbb;
                        gcbgmb = 0.0;
                        gcsgmb = gcbgmb;
                        gcdgmb = gcsgmb;
                        qgb = pp.cgbo * vgb;
                        qgate = qgdo + qgso + qgb;
                        qbulk = -qgb;
                        qdrn = -qgdo;
                        qsrc = -qgso;
                    }
                    gcddb = (h.capbd + cgdo) * ag0;
                    gcsdb = 0.0;
                    gcdsb = gcsdb;
                    gcssb = (h.capbs + cgso) * ag0;
                    if !(h.rbodymod != 0.0) {
                        gcdbb = -(gcdgb + gcddb + gcdgmb);
                        gcsbb = -(gcsgb + gcssb + gcsgmb);
                        gcbdb = -h.capbd * ag0;
                        gcbsb = -h.capbs * ag0;
                        gcdbdb = 0.0;
                        gcsbsb = 0.0;
                    } else {
                        gcbsb = 0.0;
                        gcbdb = gcbsb;
                        gcsbb = gcbdb;
                        gcdbb = gcsbb;
                        gcdbdb = -h.capbd * ag0;
                        gcsbsb = -h.capbs * ag0;
                    }
                    gcbbb = -(gcbdb + gcbgb + gcbsb + gcbgmb);
                }
            }
            if (h.trnqsmod != 0.0) {
                cx.s0()[S_QCDUMP] = qdef * ScalingFactor;
                if (mode & (MODEINITTRAN) != 0) {
                    cx.s1_mut()[S_QCDUMP] = cx.s0()[S_QCDUMP];
                }
                error = niintegrate(cx, &mut geq, &mut ceq, 0.0, S_QCDUMP);
                if (error != 0.0) {
                    return Err("BSIM4load: NIintegrate failed");
                }
            }
            if (ByPass != 0.0) {
                go = Go::L860;
                break 'l755;
            }
            cx.s0()[S_QG] = qgate;
            cx.s0()[S_QD] = qdrn - cx.s0()[S_QBD];
            cx.s0()[S_QS] = qsrc - cx.s0()[S_QBS];
            if h.rgatemod == 3.0 {
                cx.s0()[S_QGMID] = qgmid;
            }
            if !(h.rbodymod != 0.0) {
                cx.s0()[S_QB] = qbulk + cx.s0()[S_QBD] + cx.s0()[S_QBS];
            } else {
                cx.s0()[S_QB] = qbulk;
            }
            if (mode & (MODEINITSMSIG) != 0) {
                go = Go::L1000;
                break 'l755;
            }
            if !(ChargeComputationNeeded != 0.0) || op_charges {
                go = Go::L850;
                break 'l755;
            }
            if (mode & (MODEINITTRAN) != 0) {
                cx.s1_mut()[S_QB] = cx.s0()[S_QB];
                cx.s1_mut()[S_QG] = cx.s0()[S_QG];
                cx.s1_mut()[S_QD] = cx.s0()[S_QD];
                if h.rgatemod == 3.0 {
                    cx.s1_mut()[S_QGMID] = cx.s0()[S_QGMID];
                }
                if (h.rbodymod != 0.0) {
                    cx.s1_mut()[S_QBS] = cx.s0()[S_QBS];
                    cx.s1_mut()[S_QBD] = cx.s0()[S_QBD];
                }
            }
            error = niintegrate(cx, &mut geq, &mut ceq, 0.0, S_QB);
            if (error != 0.0) {
                return Err("BSIM4load: NIintegrate failed");
            }
            error = niintegrate(cx, &mut geq, &mut ceq, 0.0, S_QG);
            if (error != 0.0) {
                return Err("BSIM4load: NIintegrate failed");
            }
            error = niintegrate(cx, &mut geq, &mut ceq, 0.0, S_QD);
            if (error != 0.0) {
                return Err("BSIM4load: NIintegrate failed");
            }
            if h.rgatemod == 3.0 {
                error = niintegrate(cx, &mut geq, &mut ceq, 0.0, S_QGMID);
                if (error != 0.0) {
                    return Err("BSIM4load: NIintegrate failed");
                }
            }
            if (h.rbodymod != 0.0) {
                error = niintegrate(cx, &mut geq, &mut ceq, 0.0, S_QBS);
                if (error != 0.0) {
                    return Err("BSIM4load: NIintegrate failed");
                }
                error = niintegrate(cx, &mut geq, &mut ceq, 0.0, S_QBD);
                if (error != 0.0) {
                    return Err("BSIM4load: NIintegrate failed");
                }
            }
            go = Go::L860;
        }
    }
    // line850:
    if go == Go::L850 {
        ceqqd = 0.0;
        ceqqb = ceqqd;
        ceqqg = ceqqb;
        ceqqjs = 0.0;
        ceqqjd = ceqqjs;
        cqdef = 0.0;
        cqcheq = cqdef;
        gcdbb = 0.0;
        gcdsb = gcdbb;
        gcddb = gcdsb;
        gcdgb = gcddb;
        gcsbb = 0.0;
        gcssb = gcsbb;
        gcsdb = gcssb;
        gcsgb = gcsdb;
        gcgbb = 0.0;
        gcgsb = gcgbb;
        gcgdb = gcgsb;
        gcggb = gcgdb;
        gcbbb = 0.0;
        gcbsb = gcbbb;
        gcbgb = gcbsb;
        gcbdb = gcbgb;
        gcgmbb = 0.0;
        gcgmsb = gcgmbb;
        gcgmdb = gcgmsb;
        gcgmgmb = gcgmdb;
        ceqqgmid = 0.0;
        gcbgmb = ceqqgmid;
        gcsgmb = gcbgmb;
        gcdgmb = gcsgmb;
        gcsbsb = 0.0;
        gcdbdb = gcsbsb;
        gcqbb = 0.0;
        gcqsb = gcqbb;
        gcqdb = gcqsb;
        gcqgb = gcqdb;
        gqdef = gcqgb;
        ggts = 0.0;
        ggtb = ggts;
        ggtd = ggtb;
        ggtg = ggtd;
        dxpart = if h.mode > 0.0 { 0.4 } else { 0.6 };
        sxpart = 1.0 - dxpart;
        ddxpart_dVs = 0.0;
        ddxpart_dVb = ddxpart_dVs;
        ddxpart_dVg = ddxpart_dVb;
        ddxpart_dVd = ddxpart_dVg;
        dsxpart_dVs = 0.0;
        dsxpart_dVb = dsxpart_dVs;
        dsxpart_dVg = dsxpart_dVb;
        dsxpart_dVd = dsxpart_dVg;
        if (h.trnqsmod != 0.0) {
            CoxWL = m.coxe * pp.weffcv * h.nf * pp.leffcv;
            T1 = h.gcrg / CoxWL;
            h.gtau = T1 * ScalingFactor;
        } else {
            h.gtau = 0.0;
        }
        go = Go::L900;
    // line860:
    } else if go == Go::L860 {
        cqgate = cx.s0()[S_CQG];
        cqbody = cx.s0()[S_CQB];
        cqdrn = cx.s0()[S_CQD];
        ceqqg = cqgate - gcggb * vgb + gcgdb * vbd + gcgsb * vbs;
        ceqqd = cqdrn - gcdgb * vgb - gcdgmb * vgmb + (gcddb + gcdbdb) * vbd - gcdbdb * vbd_jct
            + gcdsb * vbs;
        ceqqb = cqbody - gcbgb * vgb - gcbgmb * vgmb + gcbdb * vbd + gcbsb * vbs;
        if h.rgatemod == 3.0 {
            ceqqgmid = cx.s0()[S_CQGMID] + gcgmdb * vbd + gcgmsb * vbs - gcgmgmb * vgmb;
        } else {
            ceqqgmid = 0.0;
        }
        if (h.rbodymod != 0.0) {
            ceqqjs = cx.s0()[S_CQBS] + gcsbsb * vbs_jct;
            ceqqjd = cx.s0()[S_CQBD] + gcdbdb * vbd_jct;
        }
        if (h.trnqsmod != 0.0) {
            T0 = ggtg * vgb - ggtd * vbd - ggts * vbs;
            ceqqg += T0;
            T1 = qdef * h.gtau;
            ceqqd -= dxpart * T0 + T1 * (ddxpart_dVg * vgb - ddxpart_dVd * vbd - ddxpart_dVs * vbs);
            cqdef = cx.s0()[S_CQCDUMP] - gqdef * qdef;
            cqcheq = cx.s0()[S_CQCHEQ] - (gcqgb * vgb - gcqdb * vbd - gcqsb * vbs) + T0;
        }
        if (mode & (MODEINITTRAN) != 0) {
            cx.s1_mut()[S_CQB] = cx.s0()[S_CQB];
            cx.s1_mut()[S_CQG] = cx.s0()[S_CQG];
            cx.s1_mut()[S_CQD] = cx.s0()[S_CQD];
            if h.rgatemod == 3.0 {
                cx.s1_mut()[S_CQGMID] = cx.s0()[S_CQGMID];
            }
            if (h.rbodymod != 0.0) {
                cx.s1_mut()[S_CQBS] = cx.s0()[S_CQBS];
                cx.s1_mut()[S_CQBD] = cx.s0()[S_CQBD];
            }
        }
        go = Go::L900;
    }
    // line900:
    if go == Go::L900 {
        if h.mode >= 0.0 {
            Gm = h.gm;
            Gmbs = h.gmbs;
            FwdSum = Gm + Gmbs;
            RevSum = 0.0;
            ceqdrn = m.type_ * (cdrain - h.gds * vds - Gm * vgs - Gmbs * vbs);
            ceqbd = m.type_
                * (h.csub + h.igidl
                    - (h.gbds + h.ggidld) * vds
                    - (h.gbgs + h.ggidlg) * vgs
                    - (h.gbbs + h.ggidlb) * vbs);
            ceqbs = m.type_ * (h.igisl + h.ggisls * vds - h.ggislg * vgd - h.ggislb * vbd);
            gbbdp = -(h.gbds);
            gbbsp = h.gbds + h.gbgs + h.gbbs;
            gbdpg = h.gbgs;
            gbdpdp = h.gbds;
            gbdpb = h.gbbs;
            gbdpsp = -(gbdpg + gbdpdp + gbdpb);
            gbspg = 0.0;
            gbspdp = 0.0;
            gbspb = 0.0;
            gbspsp = 0.0;
            if (m.igcmod != 0.0) {
                gIstotg = h.gigsg + h.gigcsg;
                gIstotd = h.gigcsd;
                gIstots = h.gigss + h.gigcss;
                gIstotb = h.gigcsb;
                Istoteq =
                    m.type_ * (h.igs + h.igcs - gIstotg * vgs - h.gigcsd * vds - h.gigcsb * vbs);
                gIdtotg = h.gigdg + h.gigcdg;
                gIdtotd = h.gigdd + h.gigcdd;
                gIdtots = h.gigcds;
                gIdtotb = h.gigcdb;
                Idtoteq = m.type_
                    * (h.igd + h.igcd
                        - h.gigdg * vgd
                        - h.gigcdg * vgs
                        - h.gigcdd * vds
                        - h.gigcdb * vbs);
            } else {
                Istoteq = 0.0;
                gIstotb = Istoteq;
                gIstots = gIstotb;
                gIstotd = gIstots;
                gIstotg = gIstotd;
                Idtoteq = 0.0;
                gIdtotb = Idtoteq;
                gIdtots = gIdtotb;
                gIdtotd = gIdtots;
                gIdtotg = gIdtotd;
            }
            if (m.igbmod != 0.0) {
                gIbtotg = h.gigbg;
                gIbtotd = h.gigbd;
                gIbtots = h.gigbs;
                gIbtotb = h.gigbb;
                Ibtoteq = m.type_ * (h.igb - h.gigbg * vgs - h.gigbd * vds - h.gigbb * vbs);
            } else {
                Ibtoteq = 0.0;
                gIbtotb = Ibtoteq;
                gIbtots = gIbtotb;
                gIbtotd = gIbtots;
                gIbtotg = gIbtotd;
            }
            if (m.igcmod != 0.0) || (m.igbmod != 0.0) {
                gIgtotg = gIstotg + gIdtotg + gIbtotg;
                gIgtotd = gIstotd + gIdtotd + gIbtotd;
                gIgtots = gIstots + gIdtots + gIbtots;
                gIgtotb = gIstotb + gIdtotb + gIbtotb;
                Igtoteq = Istoteq + Idtoteq + Ibtoteq;
            } else {
                Igtoteq = 0.0;
                gIgtotb = Igtoteq;
                gIgtots = gIgtotb;
                gIgtotd = gIgtots;
                gIgtotg = gIgtotd;
            }
            if h.rgatemod == 2.0 {
                T0 = vges - vgs;
            } else if h.rgatemod == 3.0 {
                T0 = vgms - vgs;
            }
            if h.rgatemod > 1.0 {
                gcrgd = h.gcrgd * T0;
                gcrgg = h.gcrgg * T0;
                gcrgs = h.gcrgs * T0;
                gcrgb = h.gcrgb * T0;
                ceqgcrg = -(gcrgd * vds + gcrgg * vgs + gcrgb * vbs);
                gcrgg -= h.gcrg;
                gcrg = h.gcrg;
            } else {
                gcrgb = 0.0;
                gcrgs = gcrgb;
                gcrgg = gcrgs;
                gcrgd = gcrgg;
                gcrg = gcrgd;
                ceqgcrg = gcrg;
            }
        } else {
            Gm = -h.gm;
            Gmbs = -h.gmbs;
            FwdSum = 0.0;
            RevSum = -(Gm + Gmbs);
            ceqdrn = -m.type_ * (cdrain + h.gds * vds + Gm * vgd + Gmbs * vbd);
            ceqbs = m.type_
                * (h.csub + h.igisl + (h.gbds + h.ggisls) * vds
                    - (h.gbgs + h.ggislg) * vgd
                    - (h.gbbs + h.ggislb) * vbd);
            ceqbd = m.type_ * (h.igidl - h.ggidld * vds - h.ggidlg * vgs - h.ggidlb * vbs);
            gbbsp = -(h.gbds);
            gbbdp = h.gbds + h.gbgs + h.gbbs;
            gbdpg = 0.0;
            gbdpsp = 0.0;
            gbdpb = 0.0;
            gbdpdp = 0.0;
            gbspg = h.gbgs;
            gbspsp = h.gbds;
            gbspb = h.gbbs;
            gbspdp = -(gbspg + gbspsp + gbspb);
            if (m.igcmod != 0.0) {
                gIstotg = h.gigsg + h.gigcdg;
                gIstotd = h.gigcds;
                gIstots = h.gigss + h.gigcdd;
                gIstotb = h.gigcdb;
                Istoteq = m.type_
                    * (h.igs + h.igcd - h.gigsg * vgs - h.gigcdg * vgd + h.gigcdd * vds
                        - h.gigcdb * vbd);
                gIdtotg = h.gigdg + h.gigcsg;
                gIdtotd = h.gigdd + h.gigcss;
                gIdtots = h.gigcsd;
                gIdtotb = h.gigcsb;
                Idtoteq = m.type_
                    * (h.igd + h.igcs - (h.gigdg + h.gigcsg) * vgd + h.gigcsd * vds
                        - h.gigcsb * vbd);
            } else {
                Istoteq = 0.0;
                gIstotb = Istoteq;
                gIstots = gIstotb;
                gIstotd = gIstots;
                gIstotg = gIstotd;
                Idtoteq = 0.0;
                gIdtotb = Idtoteq;
                gIdtots = gIdtotb;
                gIdtotd = gIdtots;
                gIdtotg = gIdtotd;
            }
            if (m.igbmod != 0.0) {
                gIbtotg = h.gigbg;
                gIbtotd = h.gigbs;
                gIbtots = h.gigbd;
                gIbtotb = h.gigbb;
                Ibtoteq = m.type_ * (h.igb - h.gigbg * vgd + h.gigbd * vds - h.gigbb * vbd);
            } else {
                Ibtoteq = 0.0;
                gIbtotb = Ibtoteq;
                gIbtots = gIbtotb;
                gIbtotd = gIbtots;
                gIbtotg = gIbtotd;
            }
            if (m.igcmod != 0.0) || (m.igbmod != 0.0) {
                gIgtotg = gIstotg + gIdtotg + gIbtotg;
                gIgtotd = gIstotd + gIdtotd + gIbtotd;
                gIgtots = gIstots + gIdtots + gIbtots;
                gIgtotb = gIstotb + gIdtotb + gIbtotb;
                Igtoteq = Istoteq + Idtoteq + Ibtoteq;
            } else {
                Igtoteq = 0.0;
                gIgtotb = Igtoteq;
                gIgtots = gIgtotb;
                gIgtotd = gIgtots;
                gIgtotg = gIgtotd;
            }
            if h.rgatemod == 2.0 {
                T0 = vges - vgs;
            } else if h.rgatemod == 3.0 {
                T0 = vgms - vgs;
            }
            if h.rgatemod > 1.0 {
                gcrgd = h.gcrgs * T0;
                gcrgg = h.gcrgg * T0;
                gcrgs = h.gcrgd * T0;
                gcrgb = h.gcrgb * T0;
                ceqgcrg = -(gcrgg * vgd - gcrgs * vds + gcrgb * vbd);
                gcrgg -= h.gcrg;
                gcrg = h.gcrg;
            } else {
                gcrgb = 0.0;
                gcrgs = gcrgb;
                gcrgg = gcrgs;
                gcrgd = gcrgg;
                gcrg = gcrgd;
                ceqgcrg = gcrg;
            }
        }
        if m.rdsmod == 1.0 {
            ceqgstot = m.type_ * (h.gstotd * vds + h.gstotg * vgs + h.gstotb * vbs);
            gstot = h.gstot;
            gstotd = h.gstotd;
            gstotg = h.gstotg;
            gstots = h.gstots - gstot;
            gstotb = h.gstotb;
            ceqgdtot = -m.type_ * (h.gdtotd * vds + h.gdtotg * vgs + h.gdtotb * vbs);
            gdtot = h.gdtot;
            gdtotd = h.gdtotd - gdtot;
            gdtotg = h.gdtotg;
            gdtots = h.gdtots;
            gdtotb = h.gdtotb;
        } else {
            ceqgstot = 0.0;
            gstotb = ceqgstot;
            gstots = gstotb;
            gstotg = gstots;
            gstotd = gstotg;
            gstot = gstotd;
            ceqgdtot = 0.0;
            gdtotb = ceqgdtot;
            gdtots = gdtotb;
            gdtotg = gdtots;
            gdtotd = gdtotg;
            gdtot = gdtotd;
        }
        if m.type_ > 0.0 {
            ceqjs = (h.cbs - h.gbs * vbs_jct);
            ceqjd = (h.cbd - h.gbd * vbd_jct);
        } else {
            ceqjs = -(h.cbs - h.gbs * vbs_jct);
            ceqjd = -(h.cbd - h.gbd * vbd_jct);
            ceqqg = -ceqqg;
            ceqqd = -ceqqd;
            ceqqb = -ceqqb;
            ceqgcrg = -ceqgcrg;
            if (h.trnqsmod != 0.0) {
                cqdef = -cqdef;
                cqcheq = -cqcheq;
            }
            if (h.rbodymod != 0.0) {
                ceqqjs = -ceqqjs;
                ceqqjd = -ceqqjd;
            }
            if h.rgatemod == 3.0 {
                ceqqgmid = -ceqqgmid;
            }
        }
        cx.rhs(
            h.dnodeprime,
            (ceqjd - ceqbd + ceqgdtot - ceqdrn - ceqqd + Idtoteq),
        );
        cx.rhs(h.gnodeprime, -(ceqqg - ceqgcrg + Igtoteq));
        if h.rgatemod == 2.0 {
            cx.rhs(h.gnodeext, -(ceqgcrg));
        } else if h.rgatemod == 3.0 {
            cx.rhs(h.gnodemid, -(ceqqgmid + ceqgcrg));
        }
        if !(h.rbodymod != 0.0) {
            cx.rhs(
                h.bnodeprime,
                (ceqbd + ceqbs - ceqjd - ceqjs - ceqqb + Ibtoteq),
            );
            cx.rhs(
                h.snodeprime,
                (ceqdrn - ceqbs + ceqjs + ceqqg + ceqqb + ceqqd + ceqqgmid - ceqgstot + Istoteq),
            );
        } else {
            cx.rhs(h.dbnode, -(ceqjd + ceqqjd));
            cx.rhs(h.bnodeprime, (ceqbd + ceqbs - ceqqb + Ibtoteq));
            cx.rhs(h.sbnode, -(ceqjs + ceqqjs));
            cx.rhs(
                h.snodeprime,
                (ceqdrn - ceqbs + ceqjs + ceqqd + ceqqg + ceqqb + ceqqjd + ceqqjs + ceqqgmid
                    - ceqgstot
                    + Istoteq),
            );
        }
        if (m.rdsmod != 0.0) {
            cx.rhs(h.dnode, -(ceqgdtot));
            cx.rhs(h.snode, (ceqgstot));
        }
        if (h.trnqsmod != 0.0) {
            cx.rhs(h.qnode, (cqcheq - cqdef));
        }
        if !(h.rbodymod != 0.0) {
            gjbd = h.gbd;
            gjbs = h.gbs;
        } else {
            gjbs = 0.0;
            gjbd = gjbs;
        }
        if !(m.rdsmod != 0.0) {
            gdpr = h.drainconductance;
            gspr = h.sourceconductance;
        } else {
            gspr = 0.0;
            gdpr = gspr;
        }
        geltd = h.grgeltd;
        T1 = qdef * h.gtau;
        if h.rgatemod == 1.0 {
            cx.stamp(Ptr::GEge, (geltd));
            cx.stamp(Ptr::GPge, -(geltd));
            cx.stamp(Ptr::GEgp, -(geltd));
            cx.stamp(Ptr::GPgp, (gcggb + geltd - ggtg + gIgtotg));
            cx.stamp(Ptr::GPdp, (gcgdb - ggtd + gIgtotd));
            cx.stamp(Ptr::GPsp, (gcgsb - ggts + gIgtots));
            cx.stamp(Ptr::GPbp, (gcgbb - ggtb + gIgtotb));
        } else if h.rgatemod == 2.0 {
            cx.stamp(Ptr::GEge, (gcrg));
            cx.stamp(Ptr::GEgp, (gcrgg));
            cx.stamp(Ptr::GEdp, (gcrgd));
            cx.stamp(Ptr::GEsp, (gcrgs));
            cx.stamp(Ptr::GEbp, (gcrgb));
            cx.stamp(Ptr::GPge, -(gcrg));
            cx.stamp(Ptr::GPgp, (gcggb - gcrgg - ggtg + gIgtotg));
            cx.stamp(Ptr::GPdp, (gcgdb - gcrgd - ggtd + gIgtotd));
            cx.stamp(Ptr::GPsp, (gcgsb - gcrgs - ggts + gIgtots));
            cx.stamp(Ptr::GPbp, (gcgbb - gcrgb - ggtb + gIgtotb));
        } else if h.rgatemod == 3.0 {
            cx.stamp(Ptr::GEge, (geltd));
            cx.stamp(Ptr::GEgm, -(geltd));
            cx.stamp(Ptr::GMge, -(geltd));
            cx.stamp(Ptr::GMgm, (geltd + gcrg + gcgmgmb));
            cx.stamp(Ptr::GMdp, (gcrgd + gcgmdb));
            cx.stamp(Ptr::GMgp, (gcrgg));
            cx.stamp(Ptr::GMsp, (gcrgs + gcgmsb));
            cx.stamp(Ptr::GMbp, (gcrgb + gcgmbb));
            cx.stamp(Ptr::DPgm, (gcdgmb));
            cx.stamp(Ptr::GPgm, -(gcrg));
            cx.stamp(Ptr::SPgm, (gcsgmb));
            cx.stamp(Ptr::BPgm, (gcbgmb));
            cx.stamp(Ptr::GPgp, (gcggb - gcrgg - ggtg + gIgtotg));
            cx.stamp(Ptr::GPdp, (gcgdb - gcrgd - ggtd + gIgtotd));
            cx.stamp(Ptr::GPsp, (gcgsb - gcrgs - ggts + gIgtots));
            cx.stamp(Ptr::GPbp, (gcgbb - gcrgb - ggtb + gIgtotb));
        } else {
            cx.stamp(Ptr::GPgp, (gcggb - ggtg + gIgtotg));
            cx.stamp(Ptr::GPdp, (gcgdb - ggtd + gIgtotd));
            cx.stamp(Ptr::GPsp, (gcgsb - ggts + gIgtots));
            cx.stamp(Ptr::GPbp, (gcgbb - ggtb + gIgtotb));
        }
        if (m.rdsmod != 0.0) {
            cx.stamp(Ptr::Dgp, (gdtotg));
            cx.stamp(Ptr::Dsp, (gdtots));
            cx.stamp(Ptr::Dbp, (gdtotb));
            cx.stamp(Ptr::Sdp, (gstotd));
            cx.stamp(Ptr::Sgp, (gstotg));
            cx.stamp(Ptr::Sbp, (gstotb));
        }
        cx.stamp(
            Ptr::DPdp,
            (gdpr + h.gds + h.gbd + T1 * ddxpart_dVd - gdtotd
                + RevSum
                + gcddb
                + gbdpdp
                + dxpart * ggtd
                - gIdtotd),
        );
        cx.stamp(Ptr::DPd, -(gdpr + gdtot));
        cx.stamp(
            Ptr::DPgp,
            (Gm + gcdgb - gdtotg + gbdpg - gIdtotg + dxpart * ggtg + T1 * ddxpart_dVg),
        );
        cx.stamp(
            Ptr::DPsp,
            -(h.gds + gdtots - dxpart * ggts + gIdtots - T1 * ddxpart_dVs + FwdSum
                - gcdsb
                - gbdpsp),
        );
        cx.stamp(
            Ptr::DPbp,
            -(gjbd + gdtotb - Gmbs - gcdbb - gbdpb + gIdtotb - T1 * ddxpart_dVb - dxpart * ggtb),
        );
        cx.stamp(Ptr::Ddp, -(gdpr - gdtotd));
        cx.stamp(Ptr::Dd, (gdpr + gdtot));
        cx.stamp(
            Ptr::SPdp,
            -(h.gds + gstotd + RevSum - gcsdb - gbspdp - T1 * dsxpart_dVd - sxpart * ggtd
                + gIstotd),
        );
        cx.stamp(
            Ptr::SPgp,
            (gcsgb - Gm - gstotg + gbspg + sxpart * ggtg + T1 * dsxpart_dVg - gIstotg),
        );
        cx.stamp(
            Ptr::SPsp,
            (gspr + h.gds + h.gbs + T1 * dsxpart_dVs - gstots
                + FwdSum
                + gcssb
                + gbspsp
                + sxpart * ggts
                - gIstots),
        );
        cx.stamp(Ptr::SPs, -(gspr + gstot));
        cx.stamp(
            Ptr::SPbp,
            -(gjbs + gstotb + Gmbs - gcsbb - gbspb - sxpart * ggtb - T1 * dsxpart_dVb + gIstotb),
        );
        cx.stamp(Ptr::Ssp, -(gspr - gstots));
        cx.stamp(Ptr::Ss, (gspr + gstot));
        cx.stamp(Ptr::BPdp, (gcbdb - gjbd + gbbdp - gIbtotd));
        cx.stamp(Ptr::BPgp, (gcbgb - h.gbgs - gIbtotg));
        cx.stamp(Ptr::BPsp, (gcbsb - gjbs + gbbsp - gIbtots));
        cx.stamp(Ptr::BPbp, (gjbd + gjbs + gcbbb - h.gbbs - gIbtotb));
        ggidld = h.ggidld;
        ggidlg = h.ggidlg;
        ggidlb = h.ggidlb;
        ggislg = h.ggislg;
        ggisls = h.ggisls;
        ggislb = h.ggislb;
        cx.stamp(Ptr::DPdp, (ggidld));
        cx.stamp(Ptr::DPgp, (ggidlg));
        cx.stamp(Ptr::DPsp, -(ggidlg + ggidld + ggidlb));
        cx.stamp(Ptr::DPbp, (ggidlb));
        cx.stamp(Ptr::BPdp, -(ggidld));
        cx.stamp(Ptr::BPgp, -(ggidlg));
        cx.stamp(Ptr::BPsp, (ggidlg + ggidld + ggidlb));
        cx.stamp(Ptr::BPbp, -(ggidlb));
        cx.stamp(Ptr::SPdp, -(ggisls + ggislg + ggislb));
        cx.stamp(Ptr::SPgp, (ggislg));
        cx.stamp(Ptr::SPsp, (ggisls));
        cx.stamp(Ptr::SPbp, (ggislb));
        cx.stamp(Ptr::BPdp, (ggislg + ggisls + ggislb));
        cx.stamp(Ptr::BPgp, -(ggislg));
        cx.stamp(Ptr::BPsp, -(ggisls));
        cx.stamp(Ptr::BPbp, -(ggislb));
        if (h.rbodymod != 0.0) {
            cx.stamp(Ptr::DPdb, (gcdbdb - h.gbd));
            cx.stamp(Ptr::SPsb, -(h.gbs - gcsbsb));
            cx.stamp(Ptr::DBdp, (gcdbdb - h.gbd));
            cx.stamp(Ptr::DBdb, (h.gbd - gcdbdb + h.grbpd + h.grbdb));
            cx.stamp(Ptr::DBbp, -(h.grbpd));
            cx.stamp(Ptr::DBb, -(h.grbdb));
            cx.stamp(Ptr::BPdb, -(h.grbpd));
            cx.stamp(Ptr::BPb, -(h.grbpb));
            cx.stamp(Ptr::BPsb, -(h.grbps));
            cx.stamp(Ptr::BPbp, (h.grbpd + h.grbps + h.grbpb));
            cx.stamp(Ptr::SBsp, (gcsbsb - h.gbs));
            cx.stamp(Ptr::SBbp, -(h.grbps));
            cx.stamp(Ptr::SBb, -(h.grbsb));
            cx.stamp(Ptr::SBsb, (h.gbs - gcsbsb + h.grbps + h.grbsb));
            cx.stamp(Ptr::Bdb, -(h.grbdb));
            cx.stamp(Ptr::Bbp, -(h.grbpb));
            cx.stamp(Ptr::Bsb, -(h.grbsb));
            cx.stamp(Ptr::Bb, (h.grbsb + h.grbdb + h.grbpb));
        }
        if (h.trnqsmod != 0.0) {
            cx.stamp(Ptr::Qq, (gqdef + h.gtau));
            cx.stamp(Ptr::Qgp, (ggtg - gcqgb));
            cx.stamp(Ptr::Qdp, (ggtd - gcqdb));
            cx.stamp(Ptr::Qsp, (ggts - gcqsb));
            cx.stamp(Ptr::Qbp, (ggtb - gcqbb));
            cx.stamp(Ptr::DPq, (dxpart * h.gtau));
            cx.stamp(Ptr::SPq, (sxpart * h.gtau));
            cx.stamp(Ptr::GPq, -(h.gtau));
        }
    }
    // line1000:
    Ok(())
}
