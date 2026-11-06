//! BSIM4 4.6.1 convergence test of one instance: b4cvtest.c `BSIM4convTest`'s currents and
//! predictions, as a linearization residual.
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

use super::defs::Inst;
use super::load::{S_VBD, S_VBS, S_VDBD, S_VDES, S_VDS, S_VGS, S_VSBS, S_VSES};
use super::math::{fabs, max_};

/// One load's linearization as `BSIM4convTest` reads it: the instance's currents
/// and conductances and the load's (limited) state0 voltages.
#[derive(Clone, Copy)]
pub struct Lin {
    mode: f64,
    rbody: bool,
    // voltages of the load: vds, vgs, vbs, vbd, vdbd, vsbs, vses, vdes
    v: [f64; 8],
    // cd csub cbd igidl gbd gmbs gbbs ggidlb gm gbgs ggidlg gds gbds ggidld ggidls
    // igs igcs igd igcd igb gigsg gigcsg gigcsd gigcsb gigdg gigcdg gigcdd gigcdb
    // gigbg gigbd gigbb gstot gstotd gstotg gstotb gdtot gdtotd gdtotg gdtotb
    // cbs igisl gbs ggislg ggislb ggisls ggisld
    c: [f64; 48],
}

impl Default for Lin {
    fn default() -> Self {
        Lin {
            mode: 0.0,
            rbody: false,
            v: [0.0; 8],
            c: [0.0; 48],
        }
    }
}

/// [`Lin`] of the load that just ran (`h` after the load, `s0` its state0 slice).
pub fn lin(h: &Inst, s0: &[f64]) -> Lin {
    Lin {
        mode: h.mode,
        rbody: h.rbodymod != 0.0,
        v: [
            s0[S_VDS], s0[S_VGS], s0[S_VBS], s0[S_VBD], s0[S_VDBD], s0[S_VSBS], s0[S_VSES],
            s0[S_VDES],
        ],
        c: [
            h.cd, h.csub, h.cbd, h.igidl, h.gbd, h.gmbs, h.gbbs, h.ggidlb, h.gm, h.gbgs, h.ggidlg,
            h.gds, h.gbds, h.ggidld, h.ggidls, h.igs, h.igcs, h.igd, h.igcd, h.igb, h.gigsg,
            h.gigcsg, h.gigcsd, h.gigcsb, h.gigdg, h.gigcdg, h.gigcdd, h.gigcdb, h.gigbg, h.gigbd,
            h.gigbb, h.gstot, h.gstotd, h.gstotg, h.gstotb, h.gdtot, h.gdtotd, h.gdtotg, h.gdtotb,
            h.cbs, h.igisl, h.gbs, h.ggislg, h.ggislb, h.ggisls, h.ggisld, 0.0, 0.0,
        ],
    }
}

/// Terminal-current totals and their predictions of `BSIM4convTest` (Idtot, Isestot, Idedtot,
/// Igstot, Igdtot, Igbtot, Ibtot), evaluated from `p`'s linearization at the voltages `v`
/// (`v == p.v` gives the totals of `p` itself).
fn totals(p: &Lin, v: &[f64; 8]) -> [f64; 7] {
    let [
        cd,
        csub,
        cbd,
        igidl,
        gbd,
        gmbs,
        gbbs,
        ggidlb,
        gm,
        gbgs,
        ggidlg,
        gds,
        gbds,
        ggidld,
        ggidls,
        igs,
        igcs,
        igd,
        igcd,
        igb,
        gigsg,
        gigcsg,
        gigcsd,
        gigcsb,
        gigdg,
        gigcdg,
        gigcdd,
        gigcdb,
        gigbg,
        gigbd,
        gigbb,
        gstot,
        gstotd,
        gstotg,
        gstotb,
        gdtot,
        gdtotd,
        gdtotg,
        gdtotb,
        cbs,
        igisl,
        gbs,
        ggislg,
        ggislb,
        ggisls,
        ggisld,
        _,
        _,
    ] = p.c;
    let [vds0, vgs0, vbs0, vbd0, vdbd0, vsbs0, vses0, vdes0] = p.v;
    let [vds, vgs, vbs, vbd, vdbd, vsbs, vses, vdes] = *v;
    let delvds = vds - vds0;
    let delvgs = vgs - vgs0;
    let delvbs = vbs - vbs0;
    let delvbd = vbd - vbd0;
    let delvgd = (vgs - vds) - (vgs0 - vds0);
    let delvses = vses - vses0;
    let vdedo = vdes0 - vds0;
    let delvded = vdes - vds - vdedo;
    let delvbd_jct = if p.rbody { vdbd - vdbd0 } else { delvbd };
    let delvbs_jct = if p.rbody { vsbs - vsbs0 } else { delvbs };
    let ib = cbs + cbd - igidl - igisl - csub;
    let (id, igs_t, igd_t, ib_t) = if p.mode >= 0.0 {
        (
            cd + csub - cbd + igidl - gbd * delvbd_jct
                + (gmbs + gbbs + ggidlb) * delvbs
                + (gm + gbgs + ggidlg) * delvgs
                + (gds + gbds + ggidld) * delvds,
            igs + igcs + (gigsg + gigcsg) * delvgs + gigcsd * delvds + gigcsb * delvbs,
            igd + igcd + gigdg * delvgd + gigcdg * delvgs + gigcdd * delvds + gigcdb * delvbs,
            ib + gbd * delvbd_jct + gbs * delvbs_jct
                - (gbbs + ggidlb) * delvbs
                - (gbgs + ggidlg) * delvgs
                - (gbds + ggidld) * delvds
                - ggislg * delvgd
                - ggislb * delvbd
                + ggisls * delvds,
        )
    } else {
        (
            cd + cbd - igidl + gbd * delvbd_jct + gmbs * delvbd + gm * delvgd
                - (gds + ggidls) * delvds
                - ggidlg * delvgs
                - ggidlb * delvbs,
            igs + igcd + gigsg * delvgs + gigcdg * delvgd - gigcdd * delvds + gigcdb * delvbd,
            igd + igcs + (gigdg + gigcsg) * delvgd - gigcsd * delvds + gigcsb * delvbd,
            ib + gbs * delvbs_jct + gbd * delvbd_jct
                - (gbbs + ggislb) * delvbd
                - (gbgs + ggislg) * delvgd
                + (gbds + ggisld - ggidls) * delvds
                - ggidlg * delvgs
                - ggidlb * delvbs,
        )
    };
    let igb_t = if p.mode >= 0.0 {
        igb + gigbg * delvgs + gigbd * delvds + gigbb * delvbs
    } else {
        igb + gigbg * delvgd - gigbd * delvds + gigbb * delvbd
    };
    let ises =
        gstot * vses0 + gstot * delvses + gstotd * delvds + gstotg * delvgs + gstotb * delvbs;
    let ided =
        gdtot * vdedo + gdtot * delvded + gdtotd * delvds + gdtotg * delvgs + gdtotb * delvbs;
    [id, ises, ided, igs_t, igd_t, igb_t, ib_t]
}

/// CONVFAIL (FLOAT loads; FSSPEC-1 fix as the diode, MOS1 and VDMOS)
/// `BSIM4convTest`'s predictions from the previous load `prev` at this load's
/// (limited) voltages against this load's own totals (`now`): `|hat - tot| < reltol*max(|hat|,
/// |tot|) + abstol` for every current of the C test. A mode change (drain/source swap) fails. The
/// C test compares the predictions with the previous load's totals, `|g*dv|` over the previous
/// Newton update (one update late in this engine, where the test runs at the next load).
pub fn resid_fail(prev: &Lin, now: &Lin, reltol: f64, abstol: f64) -> bool {
    if (prev.mode >= 0.0) != (now.mode >= 0.0) {
        return true;
    }
    let hat = totals(prev, &now.v);
    let tot = totals(now, &now.v);
    hat.iter()
        .zip(&tot)
        .any(|(a, b)| !(fabs(a - b) < reltol * max_(fabs(*a), fabs(*b)) + abstol))
}
