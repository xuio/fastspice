//! b4set.c: model and instance parameter defaults and the internal-node conditions of
//! `BSIM4setup` (node creation and matrix pointers are the caller's).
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
#![allow(unused_parens, non_upper_case_globals)]

use super::defs::{Inst, Model, NMOS};
use super::geo::rds_eff_geo;
use super::math::log;

/// b4set.c `#define`s (all kept; the defaults part uses EPS0 and PI).
#[allow(dead_code)]
const MAX_EXP: f64 = 5.834617425e14;
#[allow(dead_code)]
const MIN_EXP: f64 = 1.713908431e-15;
#[allow(dead_code)]
const EXP_THRESHOLD: f64 = 34.0;
const EPS0: f64 = 8.85418e-12;
#[allow(dead_code)]
const EPSSI: f64 = 1.03594e-10;
const PI: f64 = 3.141592654;
#[allow(dead_code)]
const Charge_q: f64 = 1.60219e-19;

/// A model message, text exactly as LTspice prints it ("Fatal: ..." / "Warning: ..." where the
/// C printf has that prefix; geometry messages without a prefix are printed as in the C).
#[derive(Clone, Debug, PartialEq)]
pub struct Msg {
    pub fatal: bool,
    pub text: String,
}

/// `BSIM4setup`: the model-parameter defaulting (b4set.c, start of the model loop up to the
/// instance loop). `ckt_tnom` = `CKTnomTemp` in Kelvin.
///
/// Not ported: `model->BSIM4version = "4.6.0"` (VERSION is a string; the Model record has no
/// version field and LTspice runs 4.6.1 whatever VERSION says).
pub fn model_defaults(m: &mut Model, ckt_tnom: f64, msgs: &mut Vec<Msg>) {
    if !m.type_given {
        m.type_ = NMOS;
    }
    if !m.mobmod_given {
        m.mobmod = 0.0;
    } else if (m.mobmod != 0.0) && (m.mobmod != 1.0) && (m.mobmod != 2.0) {
        m.mobmod = 0.0;
        msgs.push(Msg {
            fatal: false,
            text: "Warning: mobMod has been set to its default value: 0.".into(),
        });
    }
    if !m.binunit_given {
        m.binunit = 1.0;
    }
    if !m.paramchk_given {
        m.paramchk = 1.0;
    }
    if !m.diomod_given {
        m.diomod = 1.0;
    } else if (m.diomod != 0.0) && (m.diomod != 1.0) && (m.diomod != 2.0) {
        m.diomod = 1.0;
        msgs.push(Msg {
            fatal: false,
            text: "Warning: dioMod has been set to its default value: 1.".into(),
        });
    }
    if !m.cvchargemod_given {
        m.cvchargemod = 0.0;
    }
    if !m.capmod_given {
        m.capmod = 2.0;
    } else if (m.capmod != 0.0) && (m.capmod != 1.0) && (m.capmod != 2.0) {
        m.capmod = 2.0;
        msgs.push(Msg {
            fatal: false,
            text: "Warning: capMod has been set to its default value: 2.".into(),
        });
    }
    if !m.rdsmod_given {
        m.rdsmod = 0.0;
    } else if (m.rdsmod != 0.0) && (m.rdsmod != 1.0) {
        m.rdsmod = 0.0;
        msgs.push(Msg {
            fatal: false,
            text: "Warning: rdsMod has been set to its default value: 0.".into(),
        });
    }
    if !m.rbodymod_given {
        m.rbodymod = 0.0;
    } else if (m.rbodymod != 0.0) && (m.rbodymod != 1.0) && (m.rbodymod != 2.0) {
        m.rbodymod = 0.0;
        msgs.push(Msg {
            fatal: false,
            text: "Warning: rbodyMod has been set to its default value: 0.".into(),
        });
    }
    if !m.rgatemod_given {
        m.rgatemod = 0.0;
    } else if (m.rgatemod != 0.0)
        && (m.rgatemod != 1.0)
        && (m.rgatemod != 2.0)
        && (m.rgatemod != 3.0)
    {
        m.rgatemod = 0.0;
        msgs.push(Msg {
            fatal: false,
            text: "Warning: rgateMod has been set to its default value: 0.".into(),
        });
    }
    if !m.permod_given {
        m.permod = 1.0;
    } else if (m.permod != 0.0) && (m.permod != 1.0) {
        m.permod = 1.0;
        msgs.push(Msg {
            fatal: false,
            text: "Warning: perMod has been set to its default value: 1.".into(),
        });
    }
    if !m.geomod_given {
        m.geomod = 0.0;
    }
    if !m.fnoimod_given {
        m.fnoimod = 1.0;
    } else if (m.fnoimod != 0.0) && (m.fnoimod != 1.0) {
        m.fnoimod = 1.0;
        msgs.push(Msg {
            fatal: false,
            text: "Warning: fnoiMod has been set to its default value: 1.".into(),
        });
    }
    if !m.tnoimod_given {
        m.tnoimod = 0.0;
    } else if (m.tnoimod != 0.0) && (m.tnoimod != 1.0) {
        m.tnoimod = 0.0;
        msgs.push(Msg {
            fatal: false,
            text: "Warning: tnoiMod has been set to its default value: 0.".into(),
        });
    }
    if !m.trnqsmod_given {
        m.trnqsmod = 0.0;
    } else if (m.trnqsmod != 0.0) && (m.trnqsmod != 1.0) {
        m.trnqsmod = 0.0;
        msgs.push(Msg {
            fatal: false,
            text: "Warning: trnqsMod has been set to its default value: 0.".into(),
        });
    }
    if !m.acnqsmod_given {
        m.acnqsmod = 0.0;
    } else if (m.acnqsmod != 0.0) && (m.acnqsmod != 1.0) {
        m.acnqsmod = 0.0;
        msgs.push(Msg {
            fatal: false,
            text: "Warning: acnqsMod has been set to its default value: 0.".into(),
        });
    }
    if !m.mtrlmod_given {
        m.mtrlmod = 0.0;
    }
    if !m.igcmod_given {
        m.igcmod = 0.0;
    } else if (m.igcmod != 0.0) && (m.igcmod != 1.0) && (m.igcmod != 2.0) {
        m.igcmod = 0.0;
        msgs.push(Msg {
            fatal: false,
            text: "Warning: igcMod has been set to its default value: 0.".into(),
        });
    }
    if !m.igbmod_given {
        m.igbmod = 0.0;
    } else if (m.igbmod != 0.0) && (m.igbmod != 1.0) {
        m.igbmod = 0.0;
        msgs.push(Msg {
            fatal: false,
            text: "Warning: igbMod has been set to its default value: 0.".into(),
        });
    }
    if !m.tempmod_given {
        m.tempmod = 0.0;
    } else if (m.tempmod != 0.0) && (m.tempmod != 1.0) && (m.tempmod != 2.0) {
        m.tempmod = 0.0;
        msgs.push(Msg {
            fatal: false,
            text: "Warning: tempMod has been set to its default value: 0.".into(),
        });
    }
    // `if (!versionGiven) version = "4.6.0";`: string parameter, not stored (see fn doc).
    if !m.toxref_given {
        m.toxref = 30.0e-10;
    }
    if !m.eot_given {
        m.eot = 15.0e-10;
    }
    if !m.vddeot_given {
        m.vddeot = (if (m.type_ == NMOS) { 1.5 } else { -1.5 });
    }
    if !m.ados_given {
        m.ados = 1.0;
    }
    if !m.bdos_given {
        m.bdos = 1.0;
    }
    if !m.toxe_given {
        m.toxe = 30.0e-10;
    }
    if !m.toxp_given {
        m.toxp = m.toxe;
    }
    if !m.toxm_given {
        m.toxm = m.toxe;
    }
    if !m.dtox_given {
        m.dtox = 0.0;
    }
    if !m.epsrox_given {
        m.epsrox = 3.9;
    }
    if !m.cdsc_given {
        m.cdsc = 2.4e-4;
    }
    if !m.cdscb_given {
        m.cdscb = 0.0;
    }
    if !m.cdscd_given {
        m.cdscd = 0.0;
    }
    if !m.cit_given {
        m.cit = 0.0;
    }
    if !m.nfactor_given {
        m.nfactor = 1.0;
    }
    if !m.xj_given {
        m.xj = 0.15e-6;
    }
    if !m.vsat_given {
        m.vsat = 8.0e4;
    }
    if !m.at_given {
        m.at = 3.3e4;
    }
    if !m.a0_given {
        m.a0 = 1.0;
    }
    if !m.ags_given {
        m.ags = 0.0;
    }
    if !m.a1_given {
        m.a1 = 0.0;
    }
    if !m.a2_given {
        m.a2 = 1.0;
    }
    if !m.keta_given {
        m.keta = -0.047;
    }
    if !m.nsub_given {
        m.nsub = 6.0e16;
    }
    if !m.phig_given {
        m.phig = 4.05;
    }
    if !m.epsrgate_given {
        m.epsrgate = 11.7;
    }
    if !m.easub_given {
        m.easub = 4.05;
    }
    if !m.epsrsub_given {
        m.epsrsub = 11.7;
    }
    if !m.ni0sub_given {
        m.ni0sub = 1.45e10;
    }
    if !m.bg0sub_given {
        m.bg0sub = 1.16;
    }
    if !m.tbgasub_given {
        m.tbgasub = 7.02e-4;
    }
    if !m.tbgbsub_given {
        m.tbgbsub = 1108.0;
    }
    if !m.ndep_given {
        m.ndep = 1.7e17;
    }
    if !m.nsd_given {
        m.nsd = 1.0e20;
    }
    if !m.phin_given {
        m.phin = 0.0;
    }
    if !m.ngate_given {
        m.ngate = 0.0;
    }
    if !m.vbm_given {
        m.vbm = -3.0;
    }
    if !m.xt_given {
        m.xt = 1.55e-7;
    }
    if !m.kt1_given {
        m.kt1 = -0.11;
    }
    if !m.kt1l_given {
        m.kt1l = 0.0;
    }
    if !m.kt2_given {
        m.kt2 = 0.022;
    }
    if !m.k3_given {
        m.k3 = 80.0;
    }
    if !m.k3b_given {
        m.k3b = 0.0;
    }
    if !m.w0_given {
        m.w0 = 2.5e-6;
    }
    if !m.lpe0_given {
        m.lpe0 = 1.74e-7;
    }
    if !m.lpeb_given {
        m.lpeb = 0.0;
    }
    if !m.dvtp0_given {
        m.dvtp0 = 0.0;
    }
    if !m.dvtp1_given {
        m.dvtp1 = 0.0;
    }
    if !m.dvt0_given {
        m.dvt0 = 2.2;
    }
    if !m.dvt1_given {
        m.dvt1 = 0.53;
    }
    if !m.dvt2_given {
        m.dvt2 = -0.032;
    }
    if !m.dvt0w_given {
        m.dvt0w = 0.0;
    }
    if !m.dvt1w_given {
        m.dvt1w = 5.3e6;
    }
    if !m.dvt2w_given {
        m.dvt2w = -0.032;
    }
    if !m.drout_given {
        m.drout = 0.56;
    }
    if !m.dsub_given {
        m.dsub = m.drout;
    }
    if !m.vth0_given {
        m.vth0 = (if (m.type_ == NMOS) { 0.7 } else { -0.7 });
    }
    if !m.vfb_given {
        m.vfb = -1.0;
    }
    if !m.eu_given {
        m.eu = (if (m.type_ == NMOS) { 1.67 } else { 1.0 });
    }
    if !m.ua_given {
        m.ua = (if (m.mobmod == 2.0) { 1.0e-15 } else { 1.0e-9 });
    }
    if !m.ua1_given {
        m.ua1 = 1.0e-9;
    }
    if !m.ub_given {
        m.ub = 1.0e-19;
    }
    if !m.ub1_given {
        m.ub1 = -(1.0e-18);
    }
    if !m.uc_given {
        m.uc = (if (m.mobmod == 1.0) {
            -0.0465
        } else {
            -(0.0465e-9)
        });
    }
    if !m.uc1_given {
        m.uc1 = (if (m.mobmod == 1.0) {
            -0.056
        } else {
            -(0.056e-9)
        });
    }
    if !m.ud_given {
        m.ud = 0.0;
    }
    if !m.ud1_given {
        m.ud1 = 0.0;
    }
    if !m.up_given {
        m.up = 0.0;
    }
    if !m.lp_given {
        m.lp = 1.0e-8;
    }
    if !m.u0_given {
        m.u0 = (if (m.type_ == NMOS) { 0.067 } else { 0.025 });
    }
    if !m.ute_given {
        m.ute = -1.5;
    }
    if !m.voff_given {
        m.voff = -0.08;
    }
    if !m.voffl_given {
        m.voffl = 0.0;
    }
    if !m.voffcvl_given {
        m.voffcvl = 0.0;
    }
    if !m.minv_given {
        m.minv = 0.0;
    }
    if !m.minvcv_given {
        m.minvcv = 0.0;
    }
    if !m.fprout_given {
        m.fprout = 0.0;
    }
    if !m.pdits_given {
        m.pdits = 0.0;
    }
    if !m.pditsd_given {
        m.pditsd = 0.0;
    }
    if !m.pditsl_given {
        m.pditsl = 0.0;
    }
    if !m.delta_given {
        m.delta = 0.01;
    }
    if !m.rdswmin_given {
        m.rdswmin = 0.0;
    }
    if !m.rdwmin_given {
        m.rdwmin = 0.0;
    }
    if !m.rswmin_given {
        m.rswmin = 0.0;
    }
    if !m.rdsw_given {
        m.rdsw = 200.0;
    }
    if !m.rdw_given {
        m.rdw = 100.0;
    }
    if !m.rsw_given {
        m.rsw = 100.0;
    }
    if !m.prwg_given {
        m.prwg = 1.0;
    }
    if !m.prwb_given {
        m.prwb = 0.0;
    }
    if !m.prt_given {
        if !m.prt_given {
            m.prt = 0.0;
        }
    }
    if !m.eta0_given {
        m.eta0 = 0.08;
    }
    if !m.etab_given {
        m.etab = -0.07;
    }
    if !m.pclm_given {
        m.pclm = 1.3;
    }
    if !m.pdibl1_given {
        m.pdibl1 = 0.39;
    }
    if !m.pdibl2_given {
        m.pdibl2 = 0.0086;
    }
    if !m.pdiblb_given {
        m.pdiblb = 0.0;
    }
    if !m.pscbe1_given {
        m.pscbe1 = 4.24e8;
    }
    if !m.pscbe2_given {
        m.pscbe2 = 1.0e-5;
    }
    if !m.pvag_given {
        m.pvag = 0.0;
    }
    if !m.wr_given {
        m.wr = 1.0;
    }
    if !m.dwg_given {
        m.dwg = 0.0;
    }
    if !m.dwb_given {
        m.dwb = 0.0;
    }
    if !m.b0_given {
        m.b0 = 0.0;
    }
    if !m.b1_given {
        m.b1 = 0.0;
    }
    if !m.alpha0_given {
        m.alpha0 = 0.0;
    }
    if !m.alpha1_given {
        m.alpha1 = 0.0;
    }
    if !m.beta0_given {
        m.beta0 = 0.0;
    }
    if !m.agidl_given {
        m.agidl = 0.0;
    }
    if !m.bgidl_given {
        m.bgidl = 2.3e9;
    }
    if !m.cgidl_given {
        m.cgidl = 0.5;
    }
    if !m.egidl_given {
        m.egidl = 0.8;
    }
    if !m.agisl_given {
        if m.agidl_given {
            m.agisl = m.agidl;
        } else {
            m.agisl = 0.0;
        }
    }
    if !m.bgisl_given {
        if m.bgidl_given {
            m.bgisl = m.bgidl;
        } else {
            m.bgisl = 2.3e9;
        }
    }
    if !m.cgisl_given {
        if m.cgidl_given {
            m.cgisl = m.cgidl;
        } else {
            m.cgisl = 0.5;
        }
    }
    if !m.egisl_given {
        if m.egidl_given {
            m.egisl = m.egidl;
        } else {
            m.egisl = 0.8;
        }
    }
    if !m.aigc_given {
        m.aigc = (if (m.type_ == NMOS) { 1.36e-2 } else { 9.80e-3 });
    }
    if !m.bigc_given {
        m.bigc = (if (m.type_ == NMOS) { 1.71e-3 } else { 7.59e-4 });
    }
    if !m.cigc_given {
        m.cigc = (if (m.type_ == NMOS) { 0.075 } else { 0.03 });
    }
    if m.aigsd_given {
        m.aigd = m.aigsd;
        m.aigs = m.aigd;
    } else {
        m.aigsd = (if (m.type_ == NMOS) { 1.36e-2 } else { 9.80e-3 });
        if !m.aigs_given {
            m.aigs = (if (m.type_ == NMOS) { 1.36e-2 } else { 9.80e-3 });
        }
        if !m.aigd_given {
            m.aigd = (if (m.type_ == NMOS) { 1.36e-2 } else { 9.80e-3 });
        }
    }
    if m.bigsd_given {
        m.bigd = m.bigsd;
        m.bigs = m.bigd;
    } else {
        m.bigsd = (if (m.type_ == NMOS) { 1.71e-3 } else { 7.59e-4 });
        if !m.bigs_given {
            m.bigs = (if (m.type_ == NMOS) { 1.71e-3 } else { 7.59e-4 });
        }
        if !m.bigd_given {
            m.bigd = (if (m.type_ == NMOS) { 1.71e-3 } else { 7.59e-4 });
        }
    }
    if m.cigsd_given {
        m.cigd = m.cigsd;
        m.cigs = m.cigd;
    } else {
        m.cigsd = (if (m.type_ == NMOS) { 0.075 } else { 0.03 });
        if !m.cigs_given {
            m.cigs = (if (m.type_ == NMOS) { 0.075 } else { 0.03 });
        }
        if !m.cigd_given {
            m.cigd = (if (m.type_ == NMOS) { 0.075 } else { 0.03 });
        }
    }
    if !m.aigbacc_given {
        m.aigbacc = 1.36e-2;
    }
    if !m.bigbacc_given {
        m.bigbacc = 1.71e-3;
    }
    if !m.cigbacc_given {
        m.cigbacc = 0.075;
    }
    if !m.aigbinv_given {
        m.aigbinv = 1.11e-2;
    }
    if !m.bigbinv_given {
        m.bigbinv = 9.49e-4;
    }
    if !m.cigbinv_given {
        m.cigbinv = 0.006;
    }
    if !m.nigc_given {
        m.nigc = 1.0;
    }
    if !m.nigbinv_given {
        m.nigbinv = 3.0;
    }
    if !m.nigbacc_given {
        m.nigbacc = 1.0;
    }
    if !m.ntox_given {
        m.ntox = 1.0;
    }
    if !m.eigbinv_given {
        m.eigbinv = 1.1;
    }
    if !m.pigcd_given {
        m.pigcd = 1.0;
    }
    if !m.poxedge_given {
        m.poxedge = 1.0;
    }
    if !m.xrcrg1_given {
        m.xrcrg1 = 12.0;
    }
    if !m.xrcrg2_given {
        m.xrcrg2 = 1.0;
    }
    if !m.ijthsfwd_given {
        m.ijthsfwd = 0.1;
    }
    if !m.ijthdfwd_given {
        m.ijthdfwd = m.ijthsfwd;
    }
    if !m.ijthsrev_given {
        m.ijthsrev = 0.1;
    }
    if !m.ijthdrev_given {
        m.ijthdrev = m.ijthsrev;
    }
    if !m.tnoia_given {
        m.tnoia = 1.5;
    }
    if !m.tnoib_given {
        m.tnoib = 3.5;
    }
    if !m.rnoia_given {
        m.rnoia = 0.577;
    }
    if !m.rnoib_given {
        m.rnoib = 0.5164;
    }
    if !m.ntnoi_given {
        m.ntnoi = 1.0;
    }
    if !m.lambda_given {
        m.lambda = 0.0;
    }
    if !m.vtl_given {
        m.vtl = 2.0e5;
    }
    if !m.xn_given {
        m.xn = 3.0;
    }
    if !m.lc_given {
        m.lc = 5.0e-9;
    }
    if !m.vfbsdoff_given {
        m.vfbsdoff = 0.0;
    }
    if !m.tvfbsdoff_given {
        m.tvfbsdoff = 0.0;
    }
    if !m.tvoff_given {
        m.tvoff = 0.0;
    }
    if !m.lintnoi_given {
        m.lintnoi = 0.0;
    }
    if !m.xjbvs_given {
        m.xjbvs = 1.0;
    }
    if !m.xjbvd_given {
        m.xjbvd = m.xjbvs;
    }
    if !m.bvs_given {
        m.bvs = 10.0;
    }
    if !m.bvd_given {
        m.bvd = m.bvs;
    }
    if !m.gbmin_given {
        m.gbmin = 1.0e-12;
    }
    if !m.rbdb_given {
        m.rbdb = 50.0;
    }
    if !m.rbpb_given {
        m.rbpb = 50.0;
    }
    if !m.rbsb_given {
        m.rbsb = 50.0;
    }
    if !m.rbps_given {
        m.rbps = 50.0;
    }
    if !m.rbpd_given {
        m.rbpd = 50.0;
    }
    if !m.rbps0_given {
        m.rbps0 = 50.0;
    }
    if !m.rbpsl_given {
        m.rbpsl = 0.0;
    }
    if !m.rbpsw_given {
        m.rbpsw = 0.0;
    }
    if !m.rbpsnf_given {
        m.rbpsnf = 0.0;
    }
    if !m.rbpd0_given {
        m.rbpd0 = 50.0;
    }
    if !m.rbpdl_given {
        m.rbpdl = 0.0;
    }
    if !m.rbpdw_given {
        m.rbpdw = 0.0;
    }
    if !m.rbpdnf_given {
        m.rbpdnf = 0.0;
    }
    if !m.rbpbx0_given {
        m.rbpbx0 = 100.0;
    }
    if !m.rbpbxl_given {
        m.rbpbxl = 0.0;
    }
    if !m.rbpbxw_given {
        m.rbpbxw = 0.0;
    }
    if !m.rbpbxnf_given {
        m.rbpbxnf = 0.0;
    }
    if !m.rbpby0_given {
        m.rbpby0 = 100.0;
    }
    if !m.rbpbyl_given {
        m.rbpbyl = 0.0;
    }
    if !m.rbpbyw_given {
        m.rbpbyw = 0.0;
    }
    if !m.rbpbynf_given {
        m.rbpbynf = 0.0;
    }
    if !m.rbsbx0_given {
        m.rbsbx0 = 100.0;
    }
    if !m.rbsby0_given {
        m.rbsby0 = 100.0;
    }
    if !m.rbdbx0_given {
        m.rbdbx0 = 100.0;
    }
    if !m.rbdby0_given {
        m.rbdby0 = 100.0;
    }
    if !m.rbsdbxl_given {
        m.rbsdbxl = 0.0;
    }
    if !m.rbsdbxw_given {
        m.rbsdbxw = 0.0;
    }
    if !m.rbsdbxnf_given {
        m.rbsdbxnf = 0.0;
    }
    if !m.rbsdbyl_given {
        m.rbsdbyl = 0.0;
    }
    if !m.rbsdbyw_given {
        m.rbsdbyw = 0.0;
    }
    if !m.rbsdbynf_given {
        m.rbsdbynf = 0.0;
    }
    if !m.cgsl_given {
        m.cgsl = 0.0;
    }
    if !m.cgdl_given {
        m.cgdl = 0.0;
    }
    if !m.ckappas_given {
        m.ckappas = 0.6;
    }
    if !m.ckappad_given {
        m.ckappad = m.ckappas;
    }
    if !m.clc_given {
        m.clc = 0.1e-6;
    }
    if !m.cle_given {
        m.cle = 0.6;
    }
    if !m.vfbcv_given {
        m.vfbcv = -1.0;
    }
    if !m.acde_given {
        m.acde = 1.0;
    }
    if !m.moin_given {
        m.moin = 15.0;
    }
    if !m.noff_given {
        m.noff = 1.0;
    }
    if !m.voffcv_given {
        m.voffcv = 0.0;
    }
    if !m.dmcg_given {
        m.dmcg = 0.0;
    }
    if !m.dmci_given {
        m.dmci = m.dmcg;
    }
    if !m.dmdg_given {
        m.dmdg = 0.0;
    }
    if !m.dmcgt_given {
        m.dmcgt = 0.0;
    }
    if !m.xgw_given {
        m.xgw = 0.0;
    }
    if !m.xgl_given {
        m.xgl = 0.0;
    }
    if !m.rshg_given {
        m.rshg = 0.1;
    }
    if !m.ngcon_given {
        m.ngcon = 1.0;
    }
    if !m.tcj_given {
        m.tcj = 0.0;
    }
    if !m.tpb_given {
        m.tpb = 0.0;
    }
    if !m.tcjsw_given {
        m.tcjsw = 0.0;
    }
    if !m.tpbsw_given {
        m.tpbsw = 0.0;
    }
    if !m.tcjswg_given {
        m.tcjswg = 0.0;
    }
    if !m.tpbswg_given {
        m.tpbswg = 0.0;
    }
    if !m.lcdsc_given {
        m.lcdsc = 0.0;
    }
    if !m.lcdscb_given {
        m.lcdscb = 0.0;
    }
    if !m.lcdscd_given {
        m.lcdscd = 0.0;
    }
    if !m.lcit_given {
        m.lcit = 0.0;
    }
    if !m.lnfactor_given {
        m.lnfactor = 0.0;
    }
    if !m.lxj_given {
        m.lxj = 0.0;
    }
    if !m.lvsat_given {
        m.lvsat = 0.0;
    }
    if !m.lat_given {
        m.lat = 0.0;
    }
    if !m.la0_given {
        m.la0 = 0.0;
    }
    if !m.lags_given {
        m.lags = 0.0;
    }
    if !m.la1_given {
        m.la1 = 0.0;
    }
    if !m.la2_given {
        m.la2 = 0.0;
    }
    if !m.lketa_given {
        m.lketa = 0.0;
    }
    if !m.lnsub_given {
        m.lnsub = 0.0;
    }
    if !m.lndep_given {
        m.lndep = 0.0;
    }
    if !m.lnsd_given {
        m.lnsd = 0.0;
    }
    if !m.lphin_given {
        m.lphin = 0.0;
    }
    if !m.lngate_given {
        m.lngate = 0.0;
    }
    if !m.lvbm_given {
        m.lvbm = 0.0;
    }
    if !m.lxt_given {
        m.lxt = 0.0;
    }
    if !m.lkt1_given {
        m.lkt1 = 0.0;
    }
    if !m.lkt1l_given {
        m.lkt1l = 0.0;
    }
    if !m.lkt2_given {
        m.lkt2 = 0.0;
    }
    if !m.lk3_given {
        m.lk3 = 0.0;
    }
    if !m.lk3b_given {
        m.lk3b = 0.0;
    }
    if !m.lw0_given {
        m.lw0 = 0.0;
    }
    if !m.llpe0_given {
        m.llpe0 = 0.0;
    }
    if !m.llpeb_given {
        m.llpeb = 0.0;
    }
    if !m.ldvtp0_given {
        m.ldvtp0 = 0.0;
    }
    if !m.ldvtp1_given {
        m.ldvtp1 = 0.0;
    }
    if !m.ldvt0_given {
        m.ldvt0 = 0.0;
    }
    if !m.ldvt1_given {
        m.ldvt1 = 0.0;
    }
    if !m.ldvt2_given {
        m.ldvt2 = 0.0;
    }
    if !m.ldvt0w_given {
        m.ldvt0w = 0.0;
    }
    if !m.ldvt1w_given {
        m.ldvt1w = 0.0;
    }
    if !m.ldvt2w_given {
        m.ldvt2w = 0.0;
    }
    if !m.ldrout_given {
        m.ldrout = 0.0;
    }
    if !m.ldsub_given {
        m.ldsub = 0.0;
    }
    if !m.lvth0_given {
        m.lvth0 = 0.0;
    }
    if !m.lua_given {
        m.lua = 0.0;
    }
    if !m.lua1_given {
        m.lua1 = 0.0;
    }
    if !m.lub_given {
        m.lub = 0.0;
    }
    if !m.lub1_given {
        m.lub1 = 0.0;
    }
    if !m.luc_given {
        m.luc = 0.0;
    }
    if !m.luc1_given {
        m.luc1 = 0.0;
    }
    if !m.lud_given {
        m.lud = 0.0;
    }
    if !m.lud1_given {
        m.lud1 = 0.0;
    }
    if !m.lup_given {
        m.lup = 0.0;
    }
    if !m.llp_given {
        m.llp = 0.0;
    }
    if !m.lu0_given {
        m.lu0 = 0.0;
    }
    if !m.lute_given {
        m.lute = 0.0;
    }
    if !m.lvoff_given {
        m.lvoff = 0.0;
    }
    if !m.lminv_given {
        m.lminv = 0.0;
    }
    if !m.lminvcv_given {
        m.lminvcv = 0.0;
    }
    if !m.lfprout_given {
        m.lfprout = 0.0;
    }
    if !m.lpdits_given {
        m.lpdits = 0.0;
    }
    if !m.lpditsd_given {
        m.lpditsd = 0.0;
    }
    if !m.ldelta_given {
        m.ldelta = 0.0;
    }
    if !m.lrdsw_given {
        m.lrdsw = 0.0;
    }
    if !m.lrdw_given {
        m.lrdw = 0.0;
    }
    if !m.lrsw_given {
        m.lrsw = 0.0;
    }
    if !m.lprwb_given {
        m.lprwb = 0.0;
    }
    if !m.lprwg_given {
        m.lprwg = 0.0;
    }
    if !m.lprt_given {
        m.lprt = 0.0;
    }
    if !m.leta0_given {
        m.leta0 = 0.0;
    }
    if !m.letab_given {
        m.letab = -0.0;
    }
    if !m.lpclm_given {
        m.lpclm = 0.0;
    }
    if !m.lpdibl1_given {
        m.lpdibl1 = 0.0;
    }
    if !m.lpdibl2_given {
        m.lpdibl2 = 0.0;
    }
    if !m.lpdiblb_given {
        m.lpdiblb = 0.0;
    }
    if !m.lpscbe1_given {
        m.lpscbe1 = 0.0;
    }
    if !m.lpscbe2_given {
        m.lpscbe2 = 0.0;
    }
    if !m.lpvag_given {
        m.lpvag = 0.0;
    }
    if !m.lwr_given {
        m.lwr = 0.0;
    }
    if !m.ldwg_given {
        m.ldwg = 0.0;
    }
    if !m.ldwb_given {
        m.ldwb = 0.0;
    }
    if !m.lb0_given {
        m.lb0 = 0.0;
    }
    if !m.lb1_given {
        m.lb1 = 0.0;
    }
    if !m.lalpha0_given {
        m.lalpha0 = 0.0;
    }
    if !m.lalpha1_given {
        m.lalpha1 = 0.0;
    }
    if !m.lbeta0_given {
        m.lbeta0 = 0.0;
    }
    if !m.lagidl_given {
        m.lagidl = 0.0;
    }
    if !m.lbgidl_given {
        m.lbgidl = 0.0;
    }
    if !m.lcgidl_given {
        m.lcgidl = 0.0;
    }
    if !m.legidl_given {
        m.legidl = 0.0;
    }
    if !m.lagisl_given {
        if m.lagidl_given {
            m.lagisl = m.lagidl;
        } else {
            m.lagisl = 0.0;
        }
    }
    if !m.lbgisl_given {
        if m.lbgidl_given {
            m.lbgisl = m.lbgidl;
        } else {
            m.lbgisl = 0.0;
        }
    }
    if !m.lcgisl_given {
        if m.lcgidl_given {
            m.lcgisl = m.lcgidl;
        } else {
            m.lcgisl = 0.0;
        }
    }
    if !m.legisl_given {
        if m.legidl_given {
            m.legisl = m.legidl;
        } else {
            m.legisl = 0.0;
        }
    }
    if !m.laigc_given {
        m.laigc = 0.0;
    }
    if !m.lbigc_given {
        m.lbigc = 0.0;
    }
    if !m.lcigc_given {
        m.lcigc = 0.0;
    }
    if !m.aigsd_given && (m.aigs_given || m.aigd_given) {
        if !m.laigs_given {
            m.laigs = 0.0;
        }
        if !m.laigd_given {
            m.laigd = 0.0;
        }
    } else {
        if !m.laigsd_given {
            m.laigsd = 0.0;
        }
        m.laigd = m.laigsd;
        m.laigs = m.laigd;
    }
    if !m.bigsd_given && (m.bigs_given || m.bigd_given) {
        if !m.lbigs_given {
            m.lbigs = 0.0;
        }
        if !m.lbigd_given {
            m.lbigd = 0.0;
        }
    } else {
        if !m.lbigsd_given {
            m.lbigsd = 0.0;
        }
        m.lbigd = m.lbigsd;
        m.lbigs = m.lbigd;
    }
    if !m.cigsd_given && (m.cigs_given || m.cigd_given) {
        if !m.lcigs_given {
            m.lcigs = 0.0;
        }
        if !m.lcigd_given {
            m.lcigd = 0.0;
        }
    } else {
        if !m.lcigsd_given {
            m.lcigsd = 0.0;
        }
        m.lcigd = m.lcigsd;
        m.lcigs = m.lcigd;
    }
    if !m.laigbacc_given {
        m.laigbacc = 0.0;
    }
    if !m.lbigbacc_given {
        m.lbigbacc = 0.0;
    }
    if !m.lcigbacc_given {
        m.lcigbacc = 0.0;
    }
    if !m.laigbinv_given {
        m.laigbinv = 0.0;
    }
    if !m.lbigbinv_given {
        m.lbigbinv = 0.0;
    }
    if !m.lcigbinv_given {
        m.lcigbinv = 0.0;
    }
    if !m.lnigc_given {
        m.lnigc = 0.0;
    }
    if !m.lnigbinv_given {
        m.lnigbinv = 0.0;
    }
    if !m.lnigbacc_given {
        m.lnigbacc = 0.0;
    }
    if !m.lntox_given {
        m.lntox = 0.0;
    }
    if !m.leigbinv_given {
        m.leigbinv = 0.0;
    }
    if !m.lpigcd_given {
        m.lpigcd = 0.0;
    }
    if !m.lpoxedge_given {
        m.lpoxedge = 0.0;
    }
    if !m.lxrcrg1_given {
        m.lxrcrg1 = 0.0;
    }
    if !m.lxrcrg2_given {
        m.lxrcrg2 = 0.0;
    }
    if !m.leu_given {
        m.leu = 0.0;
    }
    if !m.lvfb_given {
        m.lvfb = 0.0;
    }
    if !m.llambda_given {
        m.llambda = 0.0;
    }
    if !m.lvtl_given {
        m.lvtl = 0.0;
    }
    if !m.lxn_given {
        m.lxn = 0.0;
    }
    if !m.lvfbsdoff_given {
        m.lvfbsdoff = 0.0;
    }
    if !m.ltvfbsdoff_given {
        m.ltvfbsdoff = 0.0;
    }
    if !m.ltvoff_given {
        m.ltvoff = 0.0;
    }
    if !m.lcgsl_given {
        m.lcgsl = 0.0;
    }
    if !m.lcgdl_given {
        m.lcgdl = 0.0;
    }
    if !m.lckappas_given {
        m.lckappas = 0.0;
    }
    if !m.lckappad_given {
        m.lckappad = 0.0;
    }
    if !m.lclc_given {
        m.lclc = 0.0;
    }
    if !m.lcle_given {
        m.lcle = 0.0;
    }
    if !m.lcf_given {
        m.lcf = 0.0;
    }
    if !m.lvfbcv_given {
        m.lvfbcv = 0.0;
    }
    if !m.lacde_given {
        m.lacde = 0.0;
    }
    if !m.lmoin_given {
        m.lmoin = 0.0;
    }
    if !m.lnoff_given {
        m.lnoff = 0.0;
    }
    if !m.lvoffcv_given {
        m.lvoffcv = 0.0;
    }
    if !m.wcdsc_given {
        m.wcdsc = 0.0;
    }
    if !m.wcdscb_given {
        m.wcdscb = 0.0;
    }
    if !m.wcdscd_given {
        m.wcdscd = 0.0;
    }
    if !m.wcit_given {
        m.wcit = 0.0;
    }
    if !m.wnfactor_given {
        m.wnfactor = 0.0;
    }
    if !m.wxj_given {
        m.wxj = 0.0;
    }
    if !m.wvsat_given {
        m.wvsat = 0.0;
    }
    if !m.wat_given {
        m.wat = 0.0;
    }
    if !m.wa0_given {
        m.wa0 = 0.0;
    }
    if !m.wags_given {
        m.wags = 0.0;
    }
    if !m.wa1_given {
        m.wa1 = 0.0;
    }
    if !m.wa2_given {
        m.wa2 = 0.0;
    }
    if !m.wketa_given {
        m.wketa = 0.0;
    }
    if !m.wnsub_given {
        m.wnsub = 0.0;
    }
    if !m.wndep_given {
        m.wndep = 0.0;
    }
    if !m.wnsd_given {
        m.wnsd = 0.0;
    }
    if !m.wphin_given {
        m.wphin = 0.0;
    }
    if !m.wngate_given {
        m.wngate = 0.0;
    }
    if !m.wvbm_given {
        m.wvbm = 0.0;
    }
    if !m.wxt_given {
        m.wxt = 0.0;
    }
    if !m.wkt1_given {
        m.wkt1 = 0.0;
    }
    if !m.wkt1l_given {
        m.wkt1l = 0.0;
    }
    if !m.wkt2_given {
        m.wkt2 = 0.0;
    }
    if !m.wk3_given {
        m.wk3 = 0.0;
    }
    if !m.wk3b_given {
        m.wk3b = 0.0;
    }
    if !m.ww0_given {
        m.ww0 = 0.0;
    }
    if !m.wlpe0_given {
        m.wlpe0 = 0.0;
    }
    if !m.wlpeb_given {
        m.wlpeb = 0.0;
    }
    if !m.wdvtp0_given {
        m.wdvtp0 = 0.0;
    }
    if !m.wdvtp1_given {
        m.wdvtp1 = 0.0;
    }
    if !m.wdvt0_given {
        m.wdvt0 = 0.0;
    }
    if !m.wdvt1_given {
        m.wdvt1 = 0.0;
    }
    if !m.wdvt2_given {
        m.wdvt2 = 0.0;
    }
    if !m.wdvt0w_given {
        m.wdvt0w = 0.0;
    }
    if !m.wdvt1w_given {
        m.wdvt1w = 0.0;
    }
    if !m.wdvt2w_given {
        m.wdvt2w = 0.0;
    }
    if !m.wdrout_given {
        m.wdrout = 0.0;
    }
    if !m.wdsub_given {
        m.wdsub = 0.0;
    }
    if !m.wvth0_given {
        m.wvth0 = 0.0;
    }
    if !m.wua_given {
        m.wua = 0.0;
    }
    if !m.wua1_given {
        m.wua1 = 0.0;
    }
    if !m.wub_given {
        m.wub = 0.0;
    }
    if !m.wub1_given {
        m.wub1 = 0.0;
    }
    if !m.wuc_given {
        m.wuc = 0.0;
    }
    if !m.wuc1_given {
        m.wuc1 = 0.0;
    }
    if !m.wud_given {
        m.wud = 0.0;
    }
    if !m.wud1_given {
        m.wud1 = 0.0;
    }
    if !m.wup_given {
        m.wup = 0.0;
    }
    if !m.wlp_given {
        m.wlp = 0.0;
    }
    if !m.wu0_given {
        m.wu0 = 0.0;
    }
    if !m.wute_given {
        m.wute = 0.0;
    }
    if !m.wvoff_given {
        m.wvoff = 0.0;
    }
    if !m.wminv_given {
        m.wminv = 0.0;
    }
    if !m.wminvcv_given {
        m.wminvcv = 0.0;
    }
    if !m.wfprout_given {
        m.wfprout = 0.0;
    }
    if !m.wpdits_given {
        m.wpdits = 0.0;
    }
    if !m.wpditsd_given {
        m.wpditsd = 0.0;
    }
    if !m.wdelta_given {
        m.wdelta = 0.0;
    }
    if !m.wrdsw_given {
        m.wrdsw = 0.0;
    }
    if !m.wrdw_given {
        m.wrdw = 0.0;
    }
    if !m.wrsw_given {
        m.wrsw = 0.0;
    }
    if !m.wprwb_given {
        m.wprwb = 0.0;
    }
    if !m.wprwg_given {
        m.wprwg = 0.0;
    }
    if !m.wprt_given {
        m.wprt = 0.0;
    }
    if !m.weta0_given {
        m.weta0 = 0.0;
    }
    if !m.wetab_given {
        m.wetab = 0.0;
    }
    if !m.wpclm_given {
        m.wpclm = 0.0;
    }
    if !m.wpdibl1_given {
        m.wpdibl1 = 0.0;
    }
    if !m.wpdibl2_given {
        m.wpdibl2 = 0.0;
    }
    if !m.wpdiblb_given {
        m.wpdiblb = 0.0;
    }
    if !m.wpscbe1_given {
        m.wpscbe1 = 0.0;
    }
    if !m.wpscbe2_given {
        m.wpscbe2 = 0.0;
    }
    if !m.wpvag_given {
        m.wpvag = 0.0;
    }
    if !m.wwr_given {
        m.wwr = 0.0;
    }
    if !m.wdwg_given {
        m.wdwg = 0.0;
    }
    if !m.wdwb_given {
        m.wdwb = 0.0;
    }
    if !m.wb0_given {
        m.wb0 = 0.0;
    }
    if !m.wb1_given {
        m.wb1 = 0.0;
    }
    if !m.walpha0_given {
        m.walpha0 = 0.0;
    }
    if !m.walpha1_given {
        m.walpha1 = 0.0;
    }
    if !m.wbeta0_given {
        m.wbeta0 = 0.0;
    }
    if !m.wagidl_given {
        m.wagidl = 0.0;
    }
    if !m.wbgidl_given {
        m.wbgidl = 0.0;
    }
    if !m.wcgidl_given {
        m.wcgidl = 0.0;
    }
    if !m.wegidl_given {
        m.wegidl = 0.0;
    }
    if !m.wagisl_given {
        if m.wagidl_given {
            m.wagisl = m.wagidl;
        } else {
            m.wagisl = 0.0;
        }
    }
    if !m.wbgisl_given {
        if m.wbgidl_given {
            m.wbgisl = m.wbgidl;
        } else {
            m.wbgisl = 0.0;
        }
    }
    if !m.wcgisl_given {
        if m.wcgidl_given {
            m.wcgisl = m.wcgidl;
        } else {
            m.wcgisl = 0.0;
        }
    }
    if !m.wegisl_given {
        if m.wegidl_given {
            m.wegisl = m.wegidl;
        } else {
            m.wegisl = 0.0;
        }
    }
    if !m.waigc_given {
        m.waigc = 0.0;
    }
    if !m.wbigc_given {
        m.wbigc = 0.0;
    }
    if !m.wcigc_given {
        m.wcigc = 0.0;
    }
    if !m.aigsd_given && (m.aigs_given || m.aigd_given) {
        if !m.waigs_given {
            m.waigs = 0.0;
        }
        if !m.waigd_given {
            m.waigd = 0.0;
        }
    } else {
        if !m.waigsd_given {
            m.waigsd = 0.0;
        }
        m.waigd = m.waigsd;
        m.waigs = m.waigd;
    }
    if !m.bigsd_given && (m.bigs_given || m.bigd_given) {
        if !m.wbigs_given {
            m.wbigs = 0.0;
        }
        if !m.wbigd_given {
            m.wbigd = 0.0;
        }
    } else {
        if !m.wbigsd_given {
            m.wbigsd = 0.0;
        }
        m.wbigd = m.wbigsd;
        m.wbigs = m.wbigd;
    }
    if !m.cigsd_given && (m.cigs_given || m.cigd_given) {
        if !m.wcigs_given {
            m.wcigs = 0.0;
        }
        if !m.wcigd_given {
            m.wcigd = 0.0;
        }
    } else {
        if !m.wcigsd_given {
            m.wcigsd = 0.0;
        }
        m.wcigd = m.wcigsd;
        m.wcigs = m.wcigd;
    }
    if !m.waigbacc_given {
        m.waigbacc = 0.0;
    }
    if !m.wbigbacc_given {
        m.wbigbacc = 0.0;
    }
    if !m.wcigbacc_given {
        m.wcigbacc = 0.0;
    }
    if !m.waigbinv_given {
        m.waigbinv = 0.0;
    }
    if !m.wbigbinv_given {
        m.wbigbinv = 0.0;
    }
    if !m.wcigbinv_given {
        m.wcigbinv = 0.0;
    }
    if !m.wnigc_given {
        m.wnigc = 0.0;
    }
    if !m.wnigbinv_given {
        m.wnigbinv = 0.0;
    }
    if !m.wnigbacc_given {
        m.wnigbacc = 0.0;
    }
    if !m.wntox_given {
        m.wntox = 0.0;
    }
    if !m.weigbinv_given {
        m.weigbinv = 0.0;
    }
    if !m.wpigcd_given {
        m.wpigcd = 0.0;
    }
    if !m.wpoxedge_given {
        m.wpoxedge = 0.0;
    }
    if !m.wxrcrg1_given {
        m.wxrcrg1 = 0.0;
    }
    if !m.wxrcrg2_given {
        m.wxrcrg2 = 0.0;
    }
    if !m.weu_given {
        m.weu = 0.0;
    }
    if !m.wvfb_given {
        m.wvfb = 0.0;
    }
    if !m.wlambda_given {
        m.wlambda = 0.0;
    }
    if !m.wvtl_given {
        m.wvtl = 0.0;
    }
    if !m.wxn_given {
        m.wxn = 0.0;
    }
    if !m.wvfbsdoff_given {
        m.wvfbsdoff = 0.0;
    }
    if !m.wtvfbsdoff_given {
        m.wtvfbsdoff = 0.0;
    }
    if !m.wtvoff_given {
        m.wtvoff = 0.0;
    }
    if !m.wcgsl_given {
        m.wcgsl = 0.0;
    }
    if !m.wcgdl_given {
        m.wcgdl = 0.0;
    }
    if !m.wckappas_given {
        m.wckappas = 0.0;
    }
    if !m.wckappad_given {
        m.wckappad = 0.0;
    }
    if !m.wcf_given {
        m.wcf = 0.0;
    }
    if !m.wclc_given {
        m.wclc = 0.0;
    }
    if !m.wcle_given {
        m.wcle = 0.0;
    }
    if !m.wvfbcv_given {
        m.wvfbcv = 0.0;
    }
    if !m.wacde_given {
        m.wacde = 0.0;
    }
    if !m.wmoin_given {
        m.wmoin = 0.0;
    }
    if !m.wnoff_given {
        m.wnoff = 0.0;
    }
    if !m.wvoffcv_given {
        m.wvoffcv = 0.0;
    }
    if !m.pcdsc_given {
        m.pcdsc = 0.0;
    }
    if !m.pcdscb_given {
        m.pcdscb = 0.0;
    }
    if !m.pcdscd_given {
        m.pcdscd = 0.0;
    }
    if !m.pcit_given {
        m.pcit = 0.0;
    }
    if !m.pnfactor_given {
        m.pnfactor = 0.0;
    }
    if !m.pxj_given {
        m.pxj = 0.0;
    }
    if !m.pvsat_given {
        m.pvsat = 0.0;
    }
    if !m.pat_given {
        m.pat = 0.0;
    }
    if !m.pa0_given {
        m.pa0 = 0.0;
    }
    if !m.pags_given {
        m.pags = 0.0;
    }
    if !m.pa1_given {
        m.pa1 = 0.0;
    }
    if !m.pa2_given {
        m.pa2 = 0.0;
    }
    if !m.pketa_given {
        m.pketa = 0.0;
    }
    if !m.pnsub_given {
        m.pnsub = 0.0;
    }
    if !m.pndep_given {
        m.pndep = 0.0;
    }
    if !m.pnsd_given {
        m.pnsd = 0.0;
    }
    if !m.pphin_given {
        m.pphin = 0.0;
    }
    if !m.pngate_given {
        m.pngate = 0.0;
    }
    if !m.pvbm_given {
        m.pvbm = 0.0;
    }
    if !m.pxt_given {
        m.pxt = 0.0;
    }
    if !m.pkt1_given {
        m.pkt1 = 0.0;
    }
    if !m.pkt1l_given {
        m.pkt1l = 0.0;
    }
    if !m.pkt2_given {
        m.pkt2 = 0.0;
    }
    if !m.pk3_given {
        m.pk3 = 0.0;
    }
    if !m.pk3b_given {
        m.pk3b = 0.0;
    }
    if !m.pw0_given {
        m.pw0 = 0.0;
    }
    if !m.plpe0_given {
        m.plpe0 = 0.0;
    }
    if !m.plpeb_given {
        m.plpeb = 0.0;
    }
    if !m.pdvtp0_given {
        m.pdvtp0 = 0.0;
    }
    if !m.pdvtp1_given {
        m.pdvtp1 = 0.0;
    }
    if !m.pdvt0_given {
        m.pdvt0 = 0.0;
    }
    if !m.pdvt1_given {
        m.pdvt1 = 0.0;
    }
    if !m.pdvt2_given {
        m.pdvt2 = 0.0;
    }
    if !m.pdvt0w_given {
        m.pdvt0w = 0.0;
    }
    if !m.pdvt1w_given {
        m.pdvt1w = 0.0;
    }
    if !m.pdvt2w_given {
        m.pdvt2w = 0.0;
    }
    if !m.pdrout_given {
        m.pdrout = 0.0;
    }
    if !m.pdsub_given {
        m.pdsub = 0.0;
    }
    if !m.pvth0_given {
        m.pvth0 = 0.0;
    }
    if !m.pua_given {
        m.pua = 0.0;
    }
    if !m.pua1_given {
        m.pua1 = 0.0;
    }
    if !m.pub_given {
        m.pub_ = 0.0;
    }
    if !m.pub1_given {
        m.pub1 = 0.0;
    }
    if !m.puc_given {
        m.puc = 0.0;
    }
    if !m.puc1_given {
        m.puc1 = 0.0;
    }
    if !m.pud_given {
        m.pud = 0.0;
    }
    if !m.pud1_given {
        m.pud1 = 0.0;
    }
    if !m.pup_given {
        m.pup = 0.0;
    }
    if !m.plp_given {
        m.plp = 0.0;
    }
    if !m.pu0_given {
        m.pu0 = 0.0;
    }
    if !m.pute_given {
        m.pute = 0.0;
    }
    if !m.pvoff_given {
        m.pvoff = 0.0;
    }
    if !m.pminv_given {
        m.pminv = 0.0;
    }
    if !m.pminvcv_given {
        m.pminvcv = 0.0;
    }
    if !m.pfprout_given {
        m.pfprout = 0.0;
    }
    if !m.ppdits_given {
        m.ppdits = 0.0;
    }
    if !m.ppditsd_given {
        m.ppditsd = 0.0;
    }
    if !m.pdelta_given {
        m.pdelta = 0.0;
    }
    if !m.prdsw_given {
        m.prdsw = 0.0;
    }
    if !m.prdw_given {
        m.prdw = 0.0;
    }
    if !m.prsw_given {
        m.prsw = 0.0;
    }
    if !m.pprwb_given {
        m.pprwb = 0.0;
    }
    if !m.pprwg_given {
        m.pprwg = 0.0;
    }
    if !m.pprt_given {
        m.pprt = 0.0;
    }
    if !m.peta0_given {
        m.peta0 = 0.0;
    }
    if !m.petab_given {
        m.petab = 0.0;
    }
    if !m.ppclm_given {
        m.ppclm = 0.0;
    }
    if !m.ppdibl1_given {
        m.ppdibl1 = 0.0;
    }
    if !m.ppdibl2_given {
        m.ppdibl2 = 0.0;
    }
    if !m.ppdiblb_given {
        m.ppdiblb = 0.0;
    }
    if !m.ppscbe1_given {
        m.ppscbe1 = 0.0;
    }
    if !m.ppscbe2_given {
        m.ppscbe2 = 0.0;
    }
    if !m.ppvag_given {
        m.ppvag = 0.0;
    }
    if !m.pwr_given {
        m.pwr = 0.0;
    }
    if !m.pdwg_given {
        m.pdwg = 0.0;
    }
    if !m.pdwb_given {
        m.pdwb = 0.0;
    }
    if !m.pb0_given {
        m.pb0 = 0.0;
    }
    if !m.pb1_given {
        m.pb1 = 0.0;
    }
    if !m.palpha0_given {
        m.palpha0 = 0.0;
    }
    if !m.palpha1_given {
        m.palpha1 = 0.0;
    }
    if !m.pbeta0_given {
        m.pbeta0 = 0.0;
    }
    if !m.pagidl_given {
        m.pagidl = 0.0;
    }
    if !m.pbgidl_given {
        m.pbgidl = 0.0;
    }
    if !m.pcgidl_given {
        m.pcgidl = 0.0;
    }
    if !m.pegidl_given {
        m.pegidl = 0.0;
    }
    if !m.pagisl_given {
        if m.pagidl_given {
            m.pagisl = m.pagidl;
        } else {
            m.pagisl = 0.0;
        }
    }
    if !m.pbgisl_given {
        if m.pbgidl_given {
            m.pbgisl = m.pbgidl;
        } else {
            m.pbgisl = 0.0;
        }
    }
    if !m.pcgisl_given {
        if m.pcgidl_given {
            m.pcgisl = m.pcgidl;
        } else {
            m.pcgisl = 0.0;
        }
    }
    if !m.pegisl_given {
        if m.pegidl_given {
            m.pegisl = m.pegidl;
        } else {
            m.pegisl = 0.0;
        }
    }
    if !m.paigc_given {
        m.paigc = 0.0;
    }
    if !m.pbigc_given {
        m.pbigc = 0.0;
    }
    if !m.pcigc_given {
        m.pcigc = 0.0;
    }
    if !m.aigsd_given && (m.aigs_given || m.aigd_given) {
        if !m.paigs_given {
            m.paigs = 0.0;
        }
        if !m.paigd_given {
            m.paigd = 0.0;
        }
    } else {
        if !m.paigsd_given {
            m.paigsd = 0.0;
        }
        m.paigd = m.paigsd;
        m.paigs = m.paigd;
    }
    if !m.bigsd_given && (m.bigs_given || m.bigd_given) {
        if !m.pbigs_given {
            m.pbigs = 0.0;
        }
        if !m.pbigd_given {
            m.pbigd = 0.0;
        }
    } else {
        if !m.pbigsd_given {
            m.pbigsd = 0.0;
        }
        m.pbigd = m.pbigsd;
        m.pbigs = m.pbigd;
    }
    if !m.cigsd_given && (m.cigs_given || m.cigd_given) {
        if !m.pcigs_given {
            m.pcigs = 0.0;
        }
        if !m.pcigd_given {
            m.pcigd = 0.0;
        }
    } else {
        if !m.pcigsd_given {
            m.pcigsd = 0.0;
        }
        m.pcigd = m.pcigsd;
        m.pcigs = m.pcigd;
    }
    if !m.paigbacc_given {
        m.paigbacc = 0.0;
    }
    if !m.pbigbacc_given {
        m.pbigbacc = 0.0;
    }
    if !m.pcigbacc_given {
        m.pcigbacc = 0.0;
    }
    if !m.paigbinv_given {
        m.paigbinv = 0.0;
    }
    if !m.pbigbinv_given {
        m.pbigbinv = 0.0;
    }
    if !m.pcigbinv_given {
        m.pcigbinv = 0.0;
    }
    if !m.pnigc_given {
        m.pnigc = 0.0;
    }
    if !m.pnigbinv_given {
        m.pnigbinv = 0.0;
    }
    if !m.pnigbacc_given {
        m.pnigbacc = 0.0;
    }
    if !m.pntox_given {
        m.pntox = 0.0;
    }
    if !m.peigbinv_given {
        m.peigbinv = 0.0;
    }
    if !m.ppigcd_given {
        m.ppigcd = 0.0;
    }
    if !m.ppoxedge_given {
        m.ppoxedge = 0.0;
    }
    if !m.pxrcrg1_given {
        m.pxrcrg1 = 0.0;
    }
    if !m.pxrcrg2_given {
        m.pxrcrg2 = 0.0;
    }
    if !m.peu_given {
        m.peu = 0.0;
    }
    if !m.pvfb_given {
        m.pvfb = 0.0;
    }
    if !m.plambda_given {
        m.plambda = 0.0;
    }
    if !m.pvtl_given {
        m.pvtl = 0.0;
    }
    if !m.pxn_given {
        m.pxn = 0.0;
    }
    if !m.pvfbsdoff_given {
        m.pvfbsdoff = 0.0;
    }
    if !m.ptvfbsdoff_given {
        m.ptvfbsdoff = 0.0;
    }
    if !m.ptvoff_given {
        m.ptvoff = 0.0;
    }
    if !m.pcgsl_given {
        m.pcgsl = 0.0;
    }
    if !m.pcgdl_given {
        m.pcgdl = 0.0;
    }
    if !m.pckappas_given {
        m.pckappas = 0.0;
    }
    if !m.pckappad_given {
        m.pckappad = 0.0;
    }
    if !m.pcf_given {
        m.pcf = 0.0;
    }
    if !m.pclc_given {
        m.pclc = 0.0;
    }
    if !m.pcle_given {
        m.pcle = 0.0;
    }
    if !m.pvfbcv_given {
        m.pvfbcv = 0.0;
    }
    if !m.pacde_given {
        m.pacde = 0.0;
    }
    if !m.pmoin_given {
        m.pmoin = 0.0;
    }
    if !m.pnoff_given {
        m.pnoff = 0.0;
    }
    if !m.pvoffcv_given {
        m.pvoffcv = 0.0;
    }
    if !m.gamma1_given {
        m.gamma1 = 0.0;
    }
    if !m.lgamma1_given {
        m.lgamma1 = 0.0;
    }
    if !m.wgamma1_given {
        m.wgamma1 = 0.0;
    }
    if !m.pgamma1_given {
        m.pgamma1 = 0.0;
    }
    if !m.gamma2_given {
        m.gamma2 = 0.0;
    }
    if !m.lgamma2_given {
        m.lgamma2 = 0.0;
    }
    if !m.wgamma2_given {
        m.wgamma2 = 0.0;
    }
    if !m.pgamma2_given {
        m.pgamma2 = 0.0;
    }
    if !m.vbx_given {
        m.vbx = 0.0;
    }
    if !m.lvbx_given {
        m.lvbx = 0.0;
    }
    if !m.wvbx_given {
        m.wvbx = 0.0;
    }
    if !m.pvbx_given {
        m.pvbx = 0.0;
    }
    if !m.tnom_given {
        m.tnom = ckt_tnom;
    }
    if !m.lint_given {
        m.lint = 0.0;
    }
    if !m.ll_given {
        m.ll = 0.0;
    }
    if !m.llc_given {
        m.llc = m.ll;
    }
    if !m.lln_given {
        m.lln = 1.0;
    }
    if !m.lw_given {
        m.lw = 0.0;
    }
    if !m.lwc_given {
        m.lwc = m.lw;
    }
    if !m.lwn_given {
        m.lwn = 1.0;
    }
    if !m.lwl_given {
        m.lwl = 0.0;
    }
    if !m.lwlc_given {
        m.lwlc = m.lwl;
    }
    if !m.lmin_given {
        m.lmin = 0.0;
    }
    if !m.lmax_given {
        m.lmax = 1.0;
    }
    if !m.wint_given {
        m.wint = 0.0;
    }
    if !m.wl_given {
        m.wl = 0.0;
    }
    if !m.wlc_given {
        m.wlc = m.wl;
    }
    if !m.wln_given {
        m.wln = 1.0;
    }
    if !m.ww_given {
        m.ww = 0.0;
    }
    if !m.wwc_given {
        m.wwc = m.ww;
    }
    if !m.wwn_given {
        m.wwn = 1.0;
    }
    if !m.wwl_given {
        m.wwl = 0.0;
    }
    if !m.wwlc_given {
        m.wwlc = m.wwl;
    }
    if !m.wmin_given {
        m.wmin = 0.0;
    }
    if !m.wmax_given {
        m.wmax = 1.0;
    }
    if !m.dwc_given {
        m.dwc = m.wint;
    }
    if !m.dlc_given {
        m.dlc = m.lint;
    }
    if !m.xl_given {
        m.xl = 0.0;
    }
    if !m.xw_given {
        m.xw = 0.0;
    }
    if !m.dlcig_given {
        m.dlcig = m.lint;
    }
    if !m.dlcigd_given {
        if m.dlcig_given {
            m.dlcigd = m.dlcig;
        } else {
            m.dlcigd = m.lint;
        }
    }
    if !m.dwj_given {
        m.dwj = m.dwc;
    }
    if !m.cf_given {
        m.cf = 2.0 * m.epsrox * EPS0 / PI * log(1.0 + 0.4e-6 / m.toxe);
    }
    if !m.xpart_given {
        m.xpart = 0.0;
    }
    if !m.sheetresistance_given {
        m.sheetresistance = 0.0;
    }
    if !m.sunitareajctcap_given {
        m.sunitareajctcap = 5.0E-4;
    }
    if !m.dunitareajctcap_given {
        m.dunitareajctcap = m.sunitareajctcap;
    }
    if !m.sunitlengthsidewalljctcap_given {
        m.sunitlengthsidewalljctcap = 5.0E-10;
    }
    if !m.dunitlengthsidewalljctcap_given {
        m.dunitlengthsidewalljctcap = m.sunitlengthsidewalljctcap;
    }
    if !m.sunitlengthgatesidewalljctcap_given {
        m.sunitlengthgatesidewalljctcap = m.sunitlengthsidewalljctcap;
    }
    if !m.dunitlengthgatesidewalljctcap_given {
        m.dunitlengthgatesidewalljctcap = m.sunitlengthgatesidewalljctcap;
    }
    if !m.sjctsatcurdensity_given {
        m.sjctsatcurdensity = 1.0E-4;
    }
    if !m.djctsatcurdensity_given {
        m.djctsatcurdensity = m.sjctsatcurdensity;
    }
    if !m.sjctsidewallsatcurdensity_given {
        m.sjctsidewallsatcurdensity = 0.0;
    }
    if !m.djctsidewallsatcurdensity_given {
        m.djctsidewallsatcurdensity = m.sjctsidewallsatcurdensity;
    }
    if !m.sjctgatesidewallsatcurdensity_given {
        m.sjctgatesidewallsatcurdensity = 0.0;
    }
    if !m.djctgatesidewallsatcurdensity_given {
        m.djctgatesidewallsatcurdensity = m.sjctgatesidewallsatcurdensity;
    }
    if !m.sbulkjctpotential_given {
        m.sbulkjctpotential = 1.0;
    }
    if !m.dbulkjctpotential_given {
        m.dbulkjctpotential = m.sbulkjctpotential;
    }
    if !m.ssidewalljctpotential_given {
        m.ssidewalljctpotential = 1.0;
    }
    if !m.dsidewalljctpotential_given {
        m.dsidewalljctpotential = m.ssidewalljctpotential;
    }
    if !m.sgatesidewalljctpotential_given {
        m.sgatesidewalljctpotential = m.ssidewalljctpotential;
    }
    if !m.dgatesidewalljctpotential_given {
        m.dgatesidewalljctpotential = m.sgatesidewalljctpotential;
    }
    if !m.sbulkjctbotgradingcoeff_given {
        m.sbulkjctbotgradingcoeff = 0.5;
    }
    if !m.dbulkjctbotgradingcoeff_given {
        m.dbulkjctbotgradingcoeff = m.sbulkjctbotgradingcoeff;
    }
    if !m.sbulkjctsidegradingcoeff_given {
        m.sbulkjctsidegradingcoeff = 0.33;
    }
    if !m.dbulkjctsidegradingcoeff_given {
        m.dbulkjctsidegradingcoeff = m.sbulkjctsidegradingcoeff;
    }
    if !m.sbulkjctgatesidegradingcoeff_given {
        m.sbulkjctgatesidegradingcoeff = m.sbulkjctsidegradingcoeff;
    }
    if !m.dbulkjctgatesidegradingcoeff_given {
        m.dbulkjctgatesidegradingcoeff = m.sbulkjctgatesidegradingcoeff;
    }
    if !m.sjctemissioncoeff_given {
        m.sjctemissioncoeff = 1.0;
    }
    if !m.djctemissioncoeff_given {
        m.djctemissioncoeff = m.sjctemissioncoeff;
    }
    if !m.sjcttempexponent_given {
        m.sjcttempexponent = 3.0;
    }
    if !m.djcttempexponent_given {
        m.djcttempexponent = m.sjcttempexponent;
    }
    if !m.jtss_given {
        m.jtss = 0.0;
    }
    if !m.jtsd_given {
        m.jtsd = m.jtss;
    }
    if !m.jtssws_given {
        m.jtssws = 0.0;
    }
    if !m.jtsswd_given {
        m.jtsswd = m.jtssws;
    }
    if !m.jtsswgs_given {
        m.jtsswgs = 0.0;
    }
    if !m.jtsswgd_given {
        m.jtsswgd = m.jtsswgs;
    }
    if !m.njts_given {
        m.njts = 20.0;
    }
    if !m.njtssw_given {
        m.njtssw = 20.0;
    }
    if !m.njtsswg_given {
        m.njtsswg = 20.0;
    }
    if !m.njtsd_given {
        if m.njts_given {
            m.njtsd = m.njts;
        } else {
            m.njtsd = 20.0;
        }
    }
    if !m.njtsswd_given {
        if m.njtssw_given {
            m.njtsswd = m.njtssw;
        } else {
            m.njtsswd = 20.0;
        }
    }
    if !m.njtsswgd_given {
        if m.njtsswg_given {
            m.njtsswgd = m.njtsswg;
        } else {
            m.njtsswgd = 20.0;
        }
    }
    if !m.xtss_given {
        m.xtss = 0.02;
    }
    if !m.xtsd_given {
        m.xtsd = m.xtss;
    }
    if !m.xtssws_given {
        m.xtssws = 0.02;
    }
    if !m.xtsswd_given {
        m.xtsswd = m.xtssws;
    }
    if !m.xtsswgs_given {
        m.xtsswgs = 0.02;
    }
    if !m.xtsswgd_given {
        m.xtsswgd = m.xtsswgs;
    }
    if !m.tnjts_given {
        m.tnjts = 0.0;
    }
    if !m.tnjtssw_given {
        m.tnjtssw = 0.0;
    }
    if !m.tnjtsswg_given {
        m.tnjtsswg = 0.0;
    }
    if !m.tnjtsd_given {
        if m.tnjts_given {
            m.tnjtsd = m.tnjts;
        } else {
            m.tnjtsd = 0.0;
        }
    }
    if !m.tnjtsswd_given {
        if m.tnjtssw_given {
            m.tnjtsswd = m.tnjtssw;
        } else {
            m.tnjtsswd = 0.0;
        }
    }
    if !m.tnjtsswgd_given {
        if m.tnjtsswg_given {
            m.tnjtsswgd = m.tnjtsswg;
        } else {
            m.tnjtsswgd = 0.0;
        }
    }
    if !m.vtss_given {
        m.vtss = 10.0;
    }
    if !m.vtsd_given {
        m.vtsd = m.vtss;
    }
    if !m.vtssws_given {
        m.vtssws = 10.0;
    }
    if !m.vtsswd_given {
        m.vtsswd = m.vtssws;
    }
    if !m.vtsswgs_given {
        m.vtsswgs = 10.0;
    }
    if !m.vtsswgd_given {
        m.vtsswgd = m.vtsswgs;
    }
    if !m.oxidetrapdensitya_given {
        if m.type_ == NMOS {
            m.oxidetrapdensitya = 6.25e41;
        } else {
            m.oxidetrapdensitya = 6.188e40;
        }
    }
    if !m.oxidetrapdensityb_given {
        if m.type_ == NMOS {
            m.oxidetrapdensityb = 3.125e26;
        } else {
            m.oxidetrapdensityb = 1.5e25;
        }
    }
    if !m.oxidetrapdensityc_given {
        m.oxidetrapdensityc = 8.75e9;
    }
    if !m.em_given {
        m.em = 4.1e7;
    }
    if !m.ef_given {
        m.ef = 1.0;
    }
    if !m.af_given {
        m.af = 1.0;
    }
    if !m.kf_given {
        m.kf = 0.0;
    }
    if !m.saref_given {
        m.saref = 1.0e-6;
    }
    if !m.sbref_given {
        m.sbref = 1.0e-6;
    }
    if !m.wlod_given {
        m.wlod = 0.0;
    }
    if !m.ku0_given {
        m.ku0 = 0.0;
    }
    if !m.kvsat_given {
        m.kvsat = 0.0;
    }
    if !m.kvth0_given {
        m.kvth0 = 0.0;
    }
    if !m.tku0_given {
        m.tku0 = 0.0;
    }
    if !m.llodku0_given {
        m.llodku0 = 0.0;
    }
    if !m.wlodku0_given {
        m.wlodku0 = 0.0;
    }
    if !m.llodvth_given {
        m.llodvth = 0.0;
    }
    if !m.wlodvth_given {
        m.wlodvth = 0.0;
    }
    if !m.lku0_given {
        m.lku0 = 0.0;
    }
    if !m.wku0_given {
        m.wku0 = 0.0;
    }
    if !m.pku0_given {
        m.pku0 = 0.0;
    }
    if !m.lkvth0_given {
        m.lkvth0 = 0.0;
    }
    if !m.wkvth0_given {
        m.wkvth0 = 0.0;
    }
    if !m.pkvth0_given {
        m.pkvth0 = 0.0;
    }
    if !m.stk2_given {
        m.stk2 = 0.0;
    }
    if !m.lodk2_given {
        m.lodk2 = 1.0;
    }
    if !m.steta0_given {
        m.steta0 = 0.0;
    }
    if !m.lodeta0_given {
        m.lodeta0 = 1.0;
    }
    if !m.web_given {
        m.web = 0.0;
    }
    if !m.wec_given {
        m.wec = 0.0;
    }
    if !m.kvth0we_given {
        m.kvth0we = 0.0;
    }
    if !m.k2we_given {
        m.k2we = 0.0;
    }
    if !m.ku0we_given {
        m.ku0we = 0.0;
    }
    if !m.scref_given {
        m.scref = 1.0E-6;
    }
    if !m.wpemod_given {
        m.wpemod = 0.0;
    } else if (m.wpemod != 0.0) && (m.wpemod != 1.0) {
        m.wpemod = 0.0;
        msgs.push(Msg {
            fatal: false,
            text: "Warning: wpemod has been set to its default value: 0.".into(),
        });
    }
    if !m.lkvth0we_given {
        m.lkvth0we = 0.0;
    }
    if !m.lk2we_given {
        m.lk2we = 0.0;
    }
    if !m.lku0we_given {
        m.lku0we = 0.0;
    }
    if !m.wkvth0we_given {
        m.wkvth0we = 0.0;
    }
    if !m.wk2we_given {
        m.wk2we = 0.0;
    }
    if !m.wku0we_given {
        m.wku0we = 0.0;
    }
    if !m.pkvth0we_given {
        m.pkvth0we = 0.0;
    }
    if !m.pk2we_given {
        m.pk2we = 0.0;
    }
    if !m.pku0we_given {
        m.pku0we = 0.0;
    }
}

/// `BSIM4setup`: the instance-parameter defaulting (b4set.c instance loop up to, excluding, the
/// node creation). `here->BSIM4states` allocation is the caller's (S_NUM states per instance).
pub fn inst_defaults(m: &Model, h: &mut Inst, msgs: &mut Vec<Msg>) {
    if !h.l_given {
        h.l = 5.0e-6;
    }
    if !h.w_given {
        h.w = 5.0e-6;
    }
    if !h.nf_given {
        h.nf = 1.0;
    }
    if !h.min_given {
        h.min = 0.0;
    }
    if !h.icvds_given {
        h.icvds = 0.0;
    }
    if !h.icvgs_given {
        h.icvgs = 0.0;
    }
    if !h.icvbs_given {
        h.icvbs = 0.0;
    }
    if !h.drainarea_given {
        h.drainarea = 0.0;
    }
    if !h.drainperimeter_given {
        h.drainperimeter = 0.0;
    }
    if !h.drainsquares_given {
        h.drainsquares = 1.0;
    }
    if !h.sourcearea_given {
        h.sourcearea = 0.0;
    }
    if !h.sourceperimeter_given {
        h.sourceperimeter = 0.0;
    }
    if !h.sourcesquares_given {
        h.sourcesquares = 1.0;
    }
    if !h.rbdb_given {
        h.rbdb = m.rbdb;
    }
    if !h.rbsb_given {
        h.rbsb = m.rbsb;
    }
    if !h.rbpb_given {
        h.rbpb = m.rbpb;
    }
    if !h.rbps_given {
        h.rbps = m.rbps;
    }
    if !h.rbpd_given {
        h.rbpd = m.rbpd;
    }
    if !h.delvto_given {
        h.delvto = 0.0;
    }
    if !h.xgw_given {
        h.xgw = m.xgw;
    }
    if !h.ngcon_given {
        h.ngcon = m.ngcon;
    }
    if !h.rbodymod_given {
        h.rbodymod = m.rbodymod;
    } else if (h.rbodymod != 0.0) && (h.rbodymod != 1.0) && (h.rbodymod != 2.0) {
        h.rbodymod = m.rbodymod;
        msgs.push(Msg {
            fatal: false,
            text: format!(
                "Warning: rbodyMod has been set to its global value {}.",
                (m.rbodymod) as i64
            ),
        });
    }
    if !h.rgatemod_given {
        h.rgatemod = m.rgatemod;
    } else if (h.rgatemod != 0.0)
        && (h.rgatemod != 1.0)
        && (h.rgatemod != 2.0)
        && (h.rgatemod != 3.0)
    {
        h.rgatemod = m.rgatemod;
        msgs.push(Msg {
            fatal: false,
            text: format!(
                "Warning: rgateMod has been set to its global value {}.",
                (m.rgatemod) as i64
            ),
        });
    }
    if !h.geomod_given {
        h.geomod = m.geomod;
    }
    if !h.rgeomod_given {
        h.rgeomod = 0.0;
    }
    if !h.trnqsmod_given {
        h.trnqsmod = m.trnqsmod;
    } else if (h.trnqsmod != 0.0) && (h.trnqsmod != 1.0) {
        h.trnqsmod = m.trnqsmod;
        msgs.push(Msg {
            fatal: false,
            text: format!(
                "Warning: trnqsMod has been set to its global value {}.",
                (m.trnqsmod) as i64
            ),
        });
    }
    if !h.acnqsmod_given {
        h.acnqsmod = m.acnqsmod;
    } else if (h.acnqsmod != 0.0) && (h.acnqsmod != 1.0) {
        h.acnqsmod = m.acnqsmod;
        msgs.push(Msg {
            fatal: false,
            text: format!(
                "Warning: acnqsMod has been set to its global value {}.",
                (m.acnqsmod) as i64
            ),
        });
    }
    if !h.sa_given {
        h.sa = 0.0;
    }
    if !h.sb_given {
        h.sb = 0.0;
    }
    if !h.sd_given {
        h.sd = 2.0 * m.dmcg;
    }
    if !h.sca_given {
        h.sca = 0.0;
    }
    if !h.scb_given {
        h.scb = 0.0;
    }
    if !h.scc_given {
        h.scc = 0.0;
    }
    if !h.sc_given {
        h.sc = 0.0;
    }
}

/// Which internal nodes b4set.c creates for an instance (true = `CKTmkVolt` is called; false =
/// the C aliases the node: dNodePrime = dNode, sNodePrime = sNode, gNodePrime = gNodeMid =
/// gNodeExt, dbNode = bNodePrime = sbNode = bNode, qNode = 0).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Nodes {
    pub dprime: bool,
    pub sprime: bool,
    pub gprime: bool,
    pub gmid: bool,
    pub dbnode: bool,
    pub bnodeprime: bool,
    pub sbnode: bool,
    pub qnode: bool,
}

/// The node-creation conditions of b4set.c for one instance, after `model_defaults` and
/// `inst_defaults`. `noise_anal` = the C's `noiseAnalGiven` (a `.noise` job exists; it matters
/// only with tnoiMod != 0). The C conditions `&& here->BSIM4xNode == 0` (node already made by an
/// earlier setup pass) are always true for a fresh setup and are not modelled.
/// RdseffGeo warnings (as printed by the C during setup) go to `msgs`.
pub fn nodes(m: &Model, h: &Inst, noise_anal: bool, msgs: &mut Vec<Msg>) -> Nodes {
    let mut n = Nodes::default();
    let mut Rtot: f64 = 0.0;
    let DMCGeff: f64 = m.dmcg - m.dmcgt;
    let DMCIeff: f64 = m.dmci;
    let DMDGeff: f64 = m.dmdg - m.dmcgt;

    /* process drain series resistance */
    let mut createNode = false;
    if (m.rdsmod != 0.0) || (m.tnoimod != 0.0 && noise_anal) {
        createNode = true;
    } else if m.sheetresistance > 0.0 {
        if h.drainsquares_given && h.drainsquares > 0.0 {
            createNode = true;
        } else if !h.drainsquares_given && (h.rgeomod != 0.0) {
            rds_eff_geo(
                h.nf,
                h.geomod,
                h.rgeomod,
                h.min,
                h.w,
                m.sheetresistance,
                DMCGeff,
                DMCIeff,
                DMDGeff,
                0.0,
                &mut Rtot,
                msgs,
            );
            if Rtot > 0.0 {
                createNode = true;
            }
        }
    }
    n.dprime = createNode;

    /* process source series resistance */
    createNode = false;
    if (m.rdsmod != 0.0) || (m.tnoimod != 0.0 && noise_anal) {
        createNode = true;
    } else if m.sheetresistance > 0.0 {
        if h.sourcesquares_given && h.sourcesquares > 0.0 {
            createNode = true;
        } else if !h.sourcesquares_given && (h.rgeomod != 0.0) {
            rds_eff_geo(
                h.nf,
                h.geomod,
                h.rgeomod,
                h.min,
                h.w,
                m.sheetresistance,
                DMCGeff,
                DMCIeff,
                DMDGeff,
                1.0,
                &mut Rtot,
                msgs,
            );
            if Rtot > 0.0 {
                createNode = true;
            }
        }
    }
    n.sprime = createNode;

    n.gprime = h.rgatemod > 0.0;
    n.gmid = h.rgatemod == 3.0;

    /* internal body nodes for body resistance model */
    let rb = (h.rbodymod == 1.0) || (h.rbodymod == 2.0);
    n.dbnode = rb;
    n.bnodeprime = rb;
    n.sbnode = rb;

    /* NQS node */
    n.qnode = h.trnqsmod != 0.0;
    n
}
