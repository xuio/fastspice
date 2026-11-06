//! b4temp.c: `BSIM4temp`, temperature and size (binning) dependent parameters of a model and
//! one instance; runs b4check.c.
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
#![allow(unused_parens, non_upper_case_globals, dead_code)]

use super::check::check_model;
use super::defs::{Inst, Model, NMOS, Size};
use super::geo::{pa_eff_geo, rds_eff_geo};
use super::math::{atan, exp, fmt_g, log, pow, sqrt};
use super::setup::Msg;
use crate::diode::{BOLTZ, CHARGE, CTOK};

/// b4temp.c `#define`s.
const Kb: f64 = 1.3806226e-23;
const KboQ: f64 = 8.617087e-5;
const EPS0: f64 = 8.85418e-12;
const EPSSI: f64 = 1.03594e-10;
const PI: f64 = 3.141592654;
const MAX_EXP: f64 = 5.834617425e14;
const MIN_EXP: f64 = 1.713908431e-15;
const EXP_THRESHOLD: f64 = 34.0;
const Charge_q: f64 = 1.60219e-19;
const DELTA: f64 = 1.0E-9;

/// SPICE3 `const.h` values the C uses (`CONSTvt0`, `CONSTroot2`), with the engine's
/// Boltzmann constant / charge / Celsius offset (the same as the other device models).
const CONSTvt0: f64 = BOLTZ * (27.0 + CTOK) / CHARGE;
const CONSTroot2: f64 = std::f64::consts::SQRT_2;

/// fastspice guard for the SA/SB stress loop over the fingers (not in the C).
const NF_LOOP_MAX: f64 = 1.0e6;

/// b4temp.c `ABS(A)`: `(((A) > 0) ? (A) : (-(A)))`.
#[inline(always)]
fn ABS(a: f64) -> f64 {
    if a > 0.0 { a } else { -a }
}

/// `BSIM4DioIjthVjmEval`.
pub fn dio_ijth_vjm_eval(Nvtm: f64, Ijth: f64, Isb: f64, XExpBV: f64, Vjm: &mut f64) -> i32 {
    let (Tb, Tc, EVjmovNv): (f64, f64, f64);
    Tc = XExpBV;
    Tb = 1.0 + Ijth / Isb - Tc;
    EVjmovNv = 0.5 * (Tb + sqrt(Tb * Tb + 4.0 * Tc));
    *Vjm = Nvtm * log(EVjmovNv);
    0
}

/// The locals of `BSIM4temp` that its model part leaves for the instance loop (C function
/// locals; the instance loop of the C starts with these values).
#[derive(Clone, Copy, Debug, Default)]
pub struct ModelTemp {
    pub Temp: f64,
    pub Tnom: f64,
    pub TRatio: f64,
    pub Vtm0: f64,
    pub Eg0: f64,
    pub Eg: f64,
    pub ni: f64,
    pub epssub: f64,
    pub epsrox: f64,
    pub toxe: f64,
    pub delTemp: f64,
    pub T0: f64,
    pub T1: f64,
    pub T2: f64,
    pub T3: f64,
}

/// `BSIM4temp` for one model and one instance (`temp_model` then `temp_inst`). With several
/// instances of a model the C runs the model part once and then the instance loop: callers
/// with more instances should do the same (`temp_model` once, `temp_inst` per instance).
/// Err = fatal (message pushed).
pub fn temp(
    m: &mut Model,
    h: &mut Inst,
    ckt_temp: f64,
    ckt_tnom: f64,
    inst_name: &str,
    model_name: &str,
    msgs: &mut Vec<Msg>,
) -> Result<Size, ()> {
    let mt = temp_model(m, ckt_temp, ckt_tnom, msgs);
    temp_inst(m, h, &mt, ckt_temp, inst_name, model_name, msgs)
}

/// `BSIM4temp`, model part (start of the model loop up to the instance loop). `ckt_temp` =
/// `CKTtemp` in Kelvin; `ckt_tnom` (`CKTnomTemp`) is not read here (TNOM defaulting is in
/// `setup::model_defaults`), kept for the interface.
pub fn temp_model(m: &mut Model, ckt_temp: f64, ckt_tnom: f64, msgs: &mut Vec<Msg>) -> ModelTemp {
    let mut tmp: f64 = 0.0;
    let mut Eg: f64 = 0.0;
    let mut Eg0: f64 = 0.0;
    let mut ni: f64 = 0.0;
    let mut epssub: f64 = 0.0;
    let mut T0: f64 = 0.0;
    let mut T1: f64 = 0.0;
    let mut T2: f64 = 0.0;
    let mut T3: f64 = 0.0;
    let mut delTemp: f64 = 0.0;
    let mut Temp: f64 = 0.0;
    let mut TRatio: f64 = 0.0;
    let mut Vtm0: f64 = 0.0;
    let mut Tnom: f64 = 0.0;
    let mut toxe: f64 = 0.0;
    let mut epsrox: f64 = 0.0;

    Temp = ckt_temp;
    if m.sbulkjctpotential < 0.1 {
        m.sbulkjctpotential = 0.1;
        msgs.push(Msg {
            fatal: false,
            text: "Given pbs is less than 0.1. Pbs is set to 0.1.".into(),
        });
    }
    if m.ssidewalljctpotential < 0.1 {
        m.ssidewalljctpotential = 0.1;
        msgs.push(Msg {
            fatal: false,
            text: "Given pbsws is less than 0.1. Pbsws is set to 0.1.".into(),
        });
    }
    if m.sgatesidewalljctpotential < 0.1 {
        m.sgatesidewalljctpotential = 0.1;
        msgs.push(Msg {
            fatal: false,
            text: "Given pbswgs is less than 0.1. Pbswgs is set to 0.1.".into(),
        });
    }
    if m.dbulkjctpotential < 0.1 {
        m.dbulkjctpotential = 0.1;
        msgs.push(Msg {
            fatal: false,
            text: "Given pbd is less than 0.1. Pbd is set to 0.1.".into(),
        });
    }
    if m.dsidewalljctpotential < 0.1 {
        m.dsidewalljctpotential = 0.1;
        msgs.push(Msg {
            fatal: false,
            text: "Given pbswd is less than 0.1. Pbswd is set to 0.1.".into(),
        });
    }
    if m.dgatesidewalljctpotential < 0.1 {
        m.dgatesidewalljctpotential = 0.1;
        msgs.push(Msg {
            fatal: false,
            text: "Given pbswgd is less than 0.1. Pbswgd is set to 0.1.".into(),
        });
    }
    if m.mtrlmod == 0.0 {
        if (m.toxe_given) && (m.toxp_given) && (m.dtox_given) && (m.toxe != (m.toxp + m.dtox)) {
            msgs.push(Msg {
                fatal: false,
                text:
                    "Warning: toxe, toxp and dtox all given and toxe != toxp + dtox; dtox ignored."
                        .into(),
            });
        } else if (m.toxe_given) && (!m.toxp_given) {
            m.toxp = m.toxe - m.dtox;
        } else if (!m.toxe_given) && (m.toxp_given) {
            m.toxe = m.toxp + m.dtox;
        }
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
    m.coxe = epsrox * EPS0 / toxe;
    if m.mtrlmod == 0.0 {
        m.coxp = m.epsrox * EPS0 / m.toxp;
    }
    if !m.cgdo_given {
        if m.dlc_given && (m.dlc > 0.0) {
            m.cgdo = m.dlc * m.coxe - m.cgdl;
        } else {
            m.cgdo = 0.6 * m.xj * m.coxe;
        }
    }
    if !m.cgso_given {
        if m.dlc_given && (m.dlc > 0.0) {
            m.cgso = m.dlc * m.coxe - m.cgsl;
        } else {
            m.cgso = 0.6 * m.xj * m.coxe;
        }
    }
    if !m.cgbo_given {
        m.cgbo = 2.0 * m.dwc * m.coxe;
    }
    Tnom = m.tnom;
    TRatio = Temp / Tnom;
    m.vcrit = CONSTvt0 * log(CONSTvt0 / (CONSTroot2 * 1.0e-14));
    m.factor1 = sqrt(epssub / (epsrox * EPS0) * toxe);
    m.vtm0 = KboQ * Tnom;
    Vtm0 = m.vtm0;
    if m.mtrlmod == 0.0 {
        Eg0 = 1.16 - 7.02e-4 * Tnom * Tnom / (Tnom + 1108.0);
        ni = 1.45e10 * (Tnom / 300.15) * sqrt(Tnom / 300.15) * exp(21.5565981 - Eg0 / (2.0 * Vtm0));
    } else {
        Eg0 = m.bg0sub - m.tbgasub * Tnom * Tnom / (Tnom + m.tbgbsub);
        T0 = m.bg0sub - m.tbgasub * 90090.0225 / (300.15 + m.tbgbsub);
        ni = m.ni0sub * (Tnom / 300.15) * sqrt(Tnom / 300.15) * exp((T0 - Eg0) / (2.0 * Vtm0));
    }
    m.eg0 = Eg0;
    m.vtm = KboQ * Temp;
    if m.mtrlmod == 0.0 {
        Eg = 1.16 - 7.02e-4 * Temp * Temp / (Temp + 1108.0);
    } else {
        Eg = m.bg0sub - m.tbgasub * Temp * Temp / (Temp + m.tbgbsub);
    }
    if Temp != Tnom {
        T0 = Eg0 / Vtm0 - Eg / m.vtm;
        T1 = log(Temp / Tnom);
        T2 = T0 + m.sjcttempexponent * T1;
        T3 = exp(T2 / m.sjctemissioncoeff);
        m.sjcttempsatcurdensity = m.sjctsatcurdensity * T3;
        m.sjctsidewalltempsatcurdensity = m.sjctsidewallsatcurdensity * T3;
        m.sjctgatesidewalltempsatcurdensity = m.sjctgatesidewallsatcurdensity * T3;
        T2 = T0 + m.djcttempexponent * T1;
        T3 = exp(T2 / m.djctemissioncoeff);
        m.djcttempsatcurdensity = m.djctsatcurdensity * T3;
        m.djctsidewalltempsatcurdensity = m.djctsidewallsatcurdensity * T3;
        m.djctgatesidewalltempsatcurdensity = m.djctgatesidewallsatcurdensity * T3;
    } else {
        m.sjcttempsatcurdensity = m.sjctsatcurdensity;
        m.sjctsidewalltempsatcurdensity = m.sjctsidewallsatcurdensity;
        m.sjctgatesidewalltempsatcurdensity = m.sjctgatesidewallsatcurdensity;
        m.djcttempsatcurdensity = m.djctsatcurdensity;
        m.djctsidewalltempsatcurdensity = m.djctsidewallsatcurdensity;
        m.djctgatesidewalltempsatcurdensity = m.djctgatesidewallsatcurdensity;
    }
    if m.sjcttempsatcurdensity < 0.0 {
        m.sjcttempsatcurdensity = 0.0;
    }
    if m.sjctsidewalltempsatcurdensity < 0.0 {
        m.sjctsidewalltempsatcurdensity = 0.0;
    }
    if m.sjctgatesidewalltempsatcurdensity < 0.0 {
        m.sjctgatesidewalltempsatcurdensity = 0.0;
    }
    if m.djcttempsatcurdensity < 0.0 {
        m.djcttempsatcurdensity = 0.0;
    }
    if m.djctsidewalltempsatcurdensity < 0.0 {
        m.djctsidewalltempsatcurdensity = 0.0;
    }
    if m.djctgatesidewalltempsatcurdensity < 0.0 {
        m.djctgatesidewalltempsatcurdensity = 0.0;
    }
    delTemp = ckt_temp - m.tnom;
    T0 = m.tcj * delTemp;
    if T0 >= -1.0 {
        m.sunitareatempjctcap = m.sunitareajctcap * (1.0 + T0);
        m.dunitareatempjctcap = m.dunitareajctcap * (1.0 + T0);
    } else {
        if m.sunitareajctcap > 0.0 {
            m.sunitareatempjctcap = 0.0;
            msgs.push(Msg {
                fatal: false,
                text: "Temperature effect has caused cjs to be negative. Cjs is clamped to zero."
                    .into(),
            });
        }
        if m.dunitareajctcap > 0.0 {
            m.dunitareatempjctcap = 0.0;
            msgs.push(Msg {
                fatal: false,
                text: "Temperature effect has caused cjd to be negative. Cjd is clamped to zero."
                    .into(),
            });
        }
    }
    T0 = m.tcjsw * delTemp;
    if T0 >= -1.0 {
        m.sunitlengthsidewalltempjctcap = m.sunitlengthsidewalljctcap * (1.0 + T0);
        m.dunitlengthsidewalltempjctcap = m.dunitlengthsidewalljctcap * (1.0 + T0);
    } else {
        if m.sunitlengthsidewalljctcap > 0.0 {
            m.sunitlengthsidewalltempjctcap = 0.0;
            msgs.push(Msg {
                fatal: false,
                text:
                    "Temperature effect has caused cjsws to be negative. Cjsws is clamped to zero."
                        .into(),
            });
        }
        if m.dunitlengthsidewalljctcap > 0.0 {
            m.dunitlengthsidewalltempjctcap = 0.0;
            msgs.push(Msg {
                fatal: false,
                text:
                    "Temperature effect has caused cjswd to be negative. Cjswd is clamped to zero."
                        .into(),
            });
        }
    }
    T0 = m.tcjswg * delTemp;
    if T0 >= -1.0 {
        m.sunitlengthgatesidewalltempjctcap = m.sunitlengthgatesidewalljctcap * (1.0 + T0);
        m.dunitlengthgatesidewalltempjctcap = m.dunitlengthgatesidewalljctcap * (1.0 + T0);
    } else {
        if m.sunitlengthgatesidewalljctcap > 0.0 {
            m.sunitlengthgatesidewalltempjctcap = 0.0;
            msgs.push(Msg { fatal: false, text: "Temperature effect has caused cjswgs to be negative. Cjswgs is clamped to zero.".into() });
        }
        if m.dunitlengthgatesidewalljctcap > 0.0 {
            m.dunitlengthgatesidewalltempjctcap = 0.0;
            msgs.push(Msg { fatal: false, text: "Temperature effect has caused cjswgd to be negative. Cjswgd is clamped to zero.".into() });
        }
    }
    m.phibs = m.sbulkjctpotential - m.tpb * delTemp;
    if m.phibs < 0.01 {
        m.phibs = 0.01;
        msgs.push(Msg {
            fatal: false,
            text: "Temperature effect has caused pbs to be less than 0.01. Pbs is clamped to 0.01."
                .into(),
        });
    }
    m.phibd = m.dbulkjctpotential - m.tpb * delTemp;
    if m.phibd < 0.01 {
        m.phibd = 0.01;
        msgs.push(Msg {
            fatal: false,
            text: "Temperature effect has caused pbd to be less than 0.01. Pbd is clamped to 0.01."
                .into(),
        });
    }
    m.phibsws = m.ssidewalljctpotential - m.tpbsw * delTemp;
    if m.phibsws <= 0.01 {
        m.phibsws = 0.01;
        msgs.push(Msg { fatal: false, text: "Temperature effect has caused pbsws to be less than 0.01. Pbsws is clamped to 0.01.".into() });
    }
    m.phibswd = m.dsidewalljctpotential - m.tpbsw * delTemp;
    if m.phibswd <= 0.01 {
        m.phibswd = 0.01;
        msgs.push(Msg { fatal: false, text: "Temperature effect has caused pbswd to be less than 0.01. Pbswd is clamped to 0.01.".into() });
    }
    m.phibswgs = m.sgatesidewalljctpotential - m.tpbswg * delTemp;
    if m.phibswgs <= 0.01 {
        m.phibswgs = 0.01;
        msgs.push(Msg { fatal: false, text: "Temperature effect has caused pbswgs to be less than 0.01. Pbswgs is clamped to 0.01.".into() });
    }
    m.phibswgd = m.dgatesidewalljctpotential - m.tpbswg * delTemp;
    if m.phibswgd <= 0.01 {
        m.phibswgd = 0.01;
        msgs.push(Msg { fatal: false, text: "Temperature effect has caused pbswgd to be less than 0.01. Pbswgd is clamped to 0.01.".into() });
    }
    if m.ijthdfwd <= 0.0 {
        m.ijthdfwd = 0.1;
        msgs.push(Msg {
            fatal: false,
            text: format!("Ijthdfwd reset to {}.", fmt_g(m.ijthdfwd)),
        });
    }
    if m.ijthsfwd <= 0.0 {
        m.ijthsfwd = 0.1;
        msgs.push(Msg {
            fatal: false,
            text: format!("Ijthsfwd reset to {}.", fmt_g(m.ijthsfwd)),
        });
    }
    if m.ijthdrev <= 0.0 {
        m.ijthdrev = 0.1;
        msgs.push(Msg {
            fatal: false,
            text: format!("Ijthdrev reset to {}.", fmt_g(m.ijthdrev)),
        });
    }
    if m.ijthsrev <= 0.0 {
        m.ijthsrev = 0.1;
        msgs.push(Msg {
            fatal: false,
            text: format!("Ijthsrev reset to {}.", fmt_g(m.ijthsrev)),
        });
    }
    if (m.xjbvd <= 0.0) && (m.diomod == 2.0) {
        m.xjbvd = 1.0;
        msgs.push(Msg {
            fatal: false,
            text: format!("Xjbvd reset to {}.", fmt_g(m.xjbvd)),
        });
    } else if (m.xjbvd < 0.0) && (m.diomod == 0.0) {
        m.xjbvd = 1.0;
        msgs.push(Msg {
            fatal: false,
            text: format!("Xjbvd reset to {}.", fmt_g(m.xjbvd)),
        });
    }
    if m.bvd <= 0.0 {
        m.bvd = 10.0;
        msgs.push(Msg {
            fatal: false,
            text: format!("BVD reset to {}.", fmt_g(m.bvd)),
        });
    }
    if (m.xjbvs <= 0.0) && (m.diomod == 2.0) {
        m.xjbvs = 1.0;
        msgs.push(Msg {
            fatal: false,
            text: format!("Xjbvs reset to {}.", fmt_g(m.xjbvs)),
        });
    } else if (m.xjbvs < 0.0) && (m.diomod == 0.0) {
        m.xjbvs = 1.0;
        msgs.push(Msg {
            fatal: false,
            text: format!("Xjbvs reset to {}.", fmt_g(m.xjbvs)),
        });
    }
    if m.bvs <= 0.0 {
        m.bvs = 10.0;
        msgs.push(Msg {
            fatal: false,
            text: format!("BVS reset to {}.", fmt_g(m.bvs)),
        });
    }
    ModelTemp {
        Temp,
        Tnom,
        TRatio,
        Vtm0,
        Eg0,
        Eg,
        ni,
        epssub,
        epsrox,
        toxe,
        delTemp,
        T0,
        T1,
        T2,
        T3,
    }
}

/// `BSIM4temp`, the instance loop body for one instance: computes the size-dependent record
/// (returned; the C caches it per (L, W, NF), here it is computed per instance) and the
/// instance's temperature-dependent fields, then runs `BSIM4checkModel` (the C calls it for
/// every instance; paramChk only gates its warnings). Err = fatal, message pushed.
///
/// Everything of the C is transcribed, including the features the caller may decline
/// (mtrlMod 1, WPE, SA/SB stress, rbodyMod 2). Deviations: the size record has no `Width`
/// field (cache key only); a fastspice guard rejects NF > 1e6 in the SA/SB finger loop; the
/// fatal texts name instance then model (LTspice order, see PH_CHECK).
pub fn temp_inst(
    m: &mut Model,
    h: &mut Inst,
    mt: &ModelTemp,
    ckt_temp: f64,
    inst_name: &str,
    model_name: &str,
    msgs: &mut Vec<Msg>,
) -> Result<Size, ()> {
    let mut pp = Size::default();
    let mut tmp: f64 = 0.0;
    let mut tmp1: f64 = 0.0;
    let mut tmp2: f64 = 0.0;
    let mut tmp3: f64 = 0.0;
    let mut Eg: f64 = 0.0;
    let mut Eg0: f64 = 0.0;
    let mut ni: f64 = 0.0;
    let mut epssub: f64 = 0.0;
    let mut T0: f64 = 0.0;
    let mut T1: f64 = 0.0;
    let mut T2: f64 = 0.0;
    let mut T3: f64 = 0.0;
    let mut T4: f64 = 0.0;
    let mut T5: f64 = 0.0;
    let mut T6: f64 = 0.0;
    let mut T7: f64 = 0.0;
    let mut T8: f64 = 0.0;
    let mut T9: f64 = 0.0;
    let mut Lnew: f64 = 0.0;
    let mut Wnew: f64 = 0.0;
    let mut delTemp: f64 = 0.0;
    let mut Temp: f64 = 0.0;
    let mut TRatio: f64 = 0.0;
    let mut Inv_L: f64 = 0.0;
    let mut Inv_W: f64 = 0.0;
    let mut Inv_LW: f64 = 0.0;
    let mut Dw: f64 = 0.0;
    let mut Dl: f64 = 0.0;
    let mut Vtm0: f64 = 0.0;
    let mut Tnom: f64 = 0.0;
    let mut dumPs: f64 = 0.0;
    let mut dumPd: f64 = 0.0;
    let mut dumAs: f64 = 0.0;
    let mut dumAd: f64 = 0.0;
    let mut PowWeffWr: f64 = 0.0;
    let mut DMCGeff: f64 = 0.0;
    let mut DMCIeff: f64 = 0.0;
    let mut DMDGeff: f64 = 0.0;
    let mut Nvtms: f64 = 0.0;
    let mut Nvtmd: f64 = 0.0;
    let mut SourceSatCurrent: f64 = 0.0;
    let mut DrainSatCurrent: f64 = 0.0;
    let mut T10: f64 = 0.0;
    let mut Inv_saref: f64 = 0.0;
    let mut Inv_sbref: f64 = 0.0;
    let mut Inv_sa: f64 = 0.0;
    let mut Inv_sb: f64 = 0.0;
    let mut rho: f64 = 0.0;
    let mut Ldrn: f64 = 0.0;
    let mut dvth0_lod: f64 = 0.0;
    let mut W_tmp: f64 = 0.0;
    let mut Inv_ODeff: f64 = 0.0;
    let mut OD_offset: f64 = 0.0;
    let mut dk2_lod: f64 = 0.0;
    let mut deta0_lod: f64 = 0.0;
    let mut lnl: f64 = 0.0;
    let mut lnw: f64 = 0.0;
    let mut lnnf: f64 = 0.0;
    let mut rbpbx: f64 = 0.0;
    let mut rbpby: f64 = 0.0;
    let mut rbsbx: f64 = 0.0;
    let mut rbsby: f64 = 0.0;
    let mut rbdbx: f64 = 0.0;
    let mut rbdby: f64 = 0.0;
    let mut bodymode: f64 = 0.0;
    let mut kvsat: f64 = 0.0;
    let mut wlod: f64 = 0.0;
    let mut sceff: f64 = 0.0;
    let mut Wdrn: f64 = 0.0;
    let mut V0: f64 = 0.0;
    let mut lt1: f64 = 0.0;
    let mut ltw: f64 = 0.0;
    let mut Theta0: f64 = 0.0;
    let mut Delt_vth: f64 = 0.0;
    let mut TempRatio: f64 = 0.0;
    let mut Vth_NarrowW: f64 = 0.0;
    let mut Lpe_Vb: f64 = 0.0;
    let mut Vth: f64 = 0.0;
    let mut n: f64 = 0.0;
    let mut Vtm: f64 = 0.0;
    let mut Vgsteff: f64 = 0.0;
    let mut Vgs_eff: f64 = 0.0;
    let mut niter: f64 = 0.0;
    let mut toxpf: f64 = 0.0;
    let mut toxpi: f64 = 0.0;
    let mut Tcen: f64 = 0.0;
    let mut toxe: f64 = 0.0;
    let mut epsrox: f64 = 0.0;
    let mut vddeot: f64 = 0.0;
    let mut Size_Not_Found: f64 = 0.0;
    let mut i: f64 = 0.0;
    Temp = mt.Temp;
    Tnom = mt.Tnom;
    TRatio = mt.TRatio;
    Vtm0 = mt.Vtm0;
    Eg0 = mt.Eg0;
    Eg = mt.Eg;
    ni = mt.ni;
    epssub = mt.epssub;
    epsrox = mt.epsrox;
    toxe = mt.toxe;
    delTemp = mt.delTemp;
    T0 = mt.T0;
    T1 = mt.T1;
    T2 = mt.T2;
    T3 = mt.T3;
    // C: search model->pSizeDependParamKnot for (L, W, NF); no cache here: always "not found".
    Size_Not_Found = 1.0;
    Ldrn = h.l;
    Wdrn = h.w / h.nf;
    if (Size_Not_Found != 0.0) {
        // C: malloc + link into the knot list; here the record is the returned `pp`.
        pp.length = h.l;
        // pp.Width = h.w: the Size record has no `width` field (only used by the C cache lookup)
        pp.nfinger = h.nf;
        Lnew = h.l + m.xl;
        Wnew = h.w / h.nf + m.xw;
        T0 = pow(Lnew, m.lln);
        T1 = pow(Wnew, m.lwn);
        tmp1 = m.ll / T0 + m.lw / T1 + m.lwl / (T0 * T1);
        pp.dl = m.lint + tmp1;
        tmp2 = m.llc / T0 + m.lwc / T1 + m.lwlc / (T0 * T1);
        pp.dlc = m.dlc + tmp2;
        T2 = pow(Lnew, m.wln);
        T3 = pow(Wnew, m.wwn);
        tmp1 = m.wl / T2 + m.ww / T3 + m.wwl / (T2 * T3);
        pp.dw = m.wint + tmp1;
        tmp2 = m.wlc / T2 + m.wwc / T3 + m.wwlc / (T2 * T3);
        pp.dwc = m.dwc + tmp2;
        pp.dwj = m.dwj + tmp2;
        pp.leff = Lnew - 2.0 * pp.dl;
        if pp.leff <= 0.0 {
            msgs.push(Msg { fatal: true, text: format!("Fatal Error: BSIM4: mosfet {inst_name}, model {model_name}: Effective channel length <= 0") });
            return Err(());
        }
        pp.weff = Wnew - 2.0 * pp.dw;
        if pp.weff <= 0.0 {
            msgs.push(Msg { fatal: true, text: format!("Fatal Error: BSIM4: mosfet {inst_name}, model {model_name}: Effective channel width <= 0") });
            return Err(());
        }
        pp.leffcv = Lnew - 2.0 * pp.dlc;
        if pp.leffcv <= 0.0 {
            msgs.push(Msg { fatal: true, text: format!("Fatal Error: BSIM4: mosfet {inst_name}, model {model_name}: Effective channel length for C-V <= 0") });
            return Err(());
        }
        pp.weffcv = Wnew - 2.0 * pp.dwc;
        if pp.weffcv <= 0.0 {
            msgs.push(Msg { fatal: true, text: format!("Fatal Error: BSIM4: mosfet {inst_name}, model {model_name}: Effective channel width for C-V <= 0") });
            return Err(());
        }
        pp.weffcj = Wnew - 2.0 * pp.dwj;
        if pp.weffcj <= 0.0 {
            msgs.push(Msg { fatal: true, text: format!("Fatal Error: BSIM4: mosfet {inst_name}, model {model_name}: Effective channel width for S/D junctions <= 0") });
            return Err(());
        }
        if m.binunit == 1.0 {
            Inv_L = 1.0e-6 / pp.leff;
            Inv_W = 1.0e-6 / pp.weff;
            Inv_LW = 1.0e-12 / (pp.leff * pp.weff);
        } else {
            Inv_L = 1.0 / pp.leff;
            Inv_W = 1.0 / pp.weff;
            Inv_LW = 1.0 / (pp.leff * pp.weff);
        }
        pp.cdsc = m.cdsc + m.lcdsc * Inv_L + m.wcdsc * Inv_W + m.pcdsc * Inv_LW;
        pp.cdscb = m.cdscb + m.lcdscb * Inv_L + m.wcdscb * Inv_W + m.pcdscb * Inv_LW;
        pp.cdscd = m.cdscd + m.lcdscd * Inv_L + m.wcdscd * Inv_W + m.pcdscd * Inv_LW;
        pp.cit = m.cit + m.lcit * Inv_L + m.wcit * Inv_W + m.pcit * Inv_LW;
        pp.nfactor = m.nfactor + m.lnfactor * Inv_L + m.wnfactor * Inv_W + m.pnfactor * Inv_LW;
        pp.xj = m.xj + m.lxj * Inv_L + m.wxj * Inv_W + m.pxj * Inv_LW;
        pp.vsat = m.vsat + m.lvsat * Inv_L + m.wvsat * Inv_W + m.pvsat * Inv_LW;
        pp.at = m.at + m.lat * Inv_L + m.wat * Inv_W + m.pat * Inv_LW;
        pp.a0 = m.a0 + m.la0 * Inv_L + m.wa0 * Inv_W + m.pa0 * Inv_LW;
        pp.ags = m.ags + m.lags * Inv_L + m.wags * Inv_W + m.pags * Inv_LW;
        pp.a1 = m.a1 + m.la1 * Inv_L + m.wa1 * Inv_W + m.pa1 * Inv_LW;
        pp.a2 = m.a2 + m.la2 * Inv_L + m.wa2 * Inv_W + m.pa2 * Inv_LW;
        pp.keta = m.keta + m.lketa * Inv_L + m.wketa * Inv_W + m.pketa * Inv_LW;
        pp.nsub = m.nsub + m.lnsub * Inv_L + m.wnsub * Inv_W + m.pnsub * Inv_LW;
        pp.ndep = m.ndep + m.lndep * Inv_L + m.wndep * Inv_W + m.pndep * Inv_LW;
        pp.nsd = m.nsd + m.lnsd * Inv_L + m.wnsd * Inv_W + m.pnsd * Inv_LW;
        pp.phin = m.phin + m.lphin * Inv_L + m.wphin * Inv_W + m.pphin * Inv_LW;
        pp.ngate = m.ngate + m.lngate * Inv_L + m.wngate * Inv_W + m.pngate * Inv_LW;
        pp.gamma1 = m.gamma1 + m.lgamma1 * Inv_L + m.wgamma1 * Inv_W + m.pgamma1 * Inv_LW;
        pp.gamma2 = m.gamma2 + m.lgamma2 * Inv_L + m.wgamma2 * Inv_W + m.pgamma2 * Inv_LW;
        pp.vbx = m.vbx + m.lvbx * Inv_L + m.wvbx * Inv_W + m.pvbx * Inv_LW;
        pp.vbm = m.vbm + m.lvbm * Inv_L + m.wvbm * Inv_W + m.pvbm * Inv_LW;
        pp.xt = m.xt + m.lxt * Inv_L + m.wxt * Inv_W + m.pxt * Inv_LW;
        pp.vfb = m.vfb + m.lvfb * Inv_L + m.wvfb * Inv_W + m.pvfb * Inv_LW;
        pp.k1 = m.k1 + m.lk1 * Inv_L + m.wk1 * Inv_W + m.pk1 * Inv_LW;
        pp.kt1 = m.kt1 + m.lkt1 * Inv_L + m.wkt1 * Inv_W + m.pkt1 * Inv_LW;
        pp.kt1l = m.kt1l + m.lkt1l * Inv_L + m.wkt1l * Inv_W + m.pkt1l * Inv_LW;
        pp.k2 = m.k2 + m.lk2 * Inv_L + m.wk2 * Inv_W + m.pk2 * Inv_LW;
        pp.kt2 = m.kt2 + m.lkt2 * Inv_L + m.wkt2 * Inv_W + m.pkt2 * Inv_LW;
        pp.k3 = m.k3 + m.lk3 * Inv_L + m.wk3 * Inv_W + m.pk3 * Inv_LW;
        pp.k3b = m.k3b + m.lk3b * Inv_L + m.wk3b * Inv_W + m.pk3b * Inv_LW;
        pp.w0 = m.w0 + m.lw0 * Inv_L + m.ww0 * Inv_W + m.pw0 * Inv_LW;
        pp.lpe0 = m.lpe0 + m.llpe0 * Inv_L + m.wlpe0 * Inv_W + m.plpe0 * Inv_LW;
        pp.lpeb = m.lpeb + m.llpeb * Inv_L + m.wlpeb * Inv_W + m.plpeb * Inv_LW;
        pp.dvtp0 = m.dvtp0 + m.ldvtp0 * Inv_L + m.wdvtp0 * Inv_W + m.pdvtp0 * Inv_LW;
        pp.dvtp1 = m.dvtp1 + m.ldvtp1 * Inv_L + m.wdvtp1 * Inv_W + m.pdvtp1 * Inv_LW;
        pp.dvt0 = m.dvt0 + m.ldvt0 * Inv_L + m.wdvt0 * Inv_W + m.pdvt0 * Inv_LW;
        pp.dvt1 = m.dvt1 + m.ldvt1 * Inv_L + m.wdvt1 * Inv_W + m.pdvt1 * Inv_LW;
        pp.dvt2 = m.dvt2 + m.ldvt2 * Inv_L + m.wdvt2 * Inv_W + m.pdvt2 * Inv_LW;
        pp.dvt0w = m.dvt0w + m.ldvt0w * Inv_L + m.wdvt0w * Inv_W + m.pdvt0w * Inv_LW;
        pp.dvt1w = m.dvt1w + m.ldvt1w * Inv_L + m.wdvt1w * Inv_W + m.pdvt1w * Inv_LW;
        pp.dvt2w = m.dvt2w + m.ldvt2w * Inv_L + m.wdvt2w * Inv_W + m.pdvt2w * Inv_LW;
        pp.drout = m.drout + m.ldrout * Inv_L + m.wdrout * Inv_W + m.pdrout * Inv_LW;
        pp.dsub = m.dsub + m.ldsub * Inv_L + m.wdsub * Inv_W + m.pdsub * Inv_LW;
        pp.vth0 = m.vth0 + m.lvth0 * Inv_L + m.wvth0 * Inv_W + m.pvth0 * Inv_LW;
        pp.ua = m.ua + m.lua * Inv_L + m.wua * Inv_W + m.pua * Inv_LW;
        pp.ua1 = m.ua1 + m.lua1 * Inv_L + m.wua1 * Inv_W + m.pua1 * Inv_LW;
        pp.ub = m.ub + m.lub * Inv_L + m.wub * Inv_W + m.pub_ * Inv_LW;
        pp.ub1 = m.ub1 + m.lub1 * Inv_L + m.wub1 * Inv_W + m.pub1 * Inv_LW;
        pp.uc = m.uc + m.luc * Inv_L + m.wuc * Inv_W + m.puc * Inv_LW;
        pp.uc1 = m.uc1 + m.luc1 * Inv_L + m.wuc1 * Inv_W + m.puc1 * Inv_LW;
        pp.ud = m.ud + m.lud * Inv_L + m.wud * Inv_W + m.pud * Inv_LW;
        pp.ud1 = m.ud1 + m.lud1 * Inv_L + m.wud1 * Inv_W + m.pud1 * Inv_LW;
        pp.up = m.up + m.lup * Inv_L + m.wup * Inv_W + m.pup * Inv_LW;
        pp.lp = m.lp + m.llp * Inv_L + m.wlp * Inv_W + m.plp * Inv_LW;
        pp.eu = m.eu + m.leu * Inv_L + m.weu * Inv_W + m.peu * Inv_LW;
        pp.u0 = m.u0 + m.lu0 * Inv_L + m.wu0 * Inv_W + m.pu0 * Inv_LW;
        pp.ute = m.ute + m.lute * Inv_L + m.wute * Inv_W + m.pute * Inv_LW;
        pp.voff = m.voff + m.lvoff * Inv_L + m.wvoff * Inv_W + m.pvoff * Inv_LW;
        pp.tvoff = m.tvoff + m.ltvoff * Inv_L + m.wtvoff * Inv_W + m.ptvoff * Inv_LW;
        pp.minv = m.minv + m.lminv * Inv_L + m.wminv * Inv_W + m.pminv * Inv_LW;
        pp.minvcv = m.minvcv + m.lminvcv * Inv_L + m.wminvcv * Inv_W + m.pminvcv * Inv_LW;
        pp.fprout = m.fprout + m.lfprout * Inv_L + m.wfprout * Inv_W + m.pfprout * Inv_LW;
        pp.pdits = m.pdits + m.lpdits * Inv_L + m.wpdits * Inv_W + m.ppdits * Inv_LW;
        pp.pditsd = m.pditsd + m.lpditsd * Inv_L + m.wpditsd * Inv_W + m.ppditsd * Inv_LW;
        pp.delta = m.delta + m.ldelta * Inv_L + m.wdelta * Inv_W + m.pdelta * Inv_LW;
        pp.rdsw = m.rdsw + m.lrdsw * Inv_L + m.wrdsw * Inv_W + m.prdsw * Inv_LW;
        pp.rdw = m.rdw + m.lrdw * Inv_L + m.wrdw * Inv_W + m.prdw * Inv_LW;
        pp.rsw = m.rsw + m.lrsw * Inv_L + m.wrsw * Inv_W + m.prsw * Inv_LW;
        pp.prwg = m.prwg + m.lprwg * Inv_L + m.wprwg * Inv_W + m.pprwg * Inv_LW;
        pp.prwb = m.prwb + m.lprwb * Inv_L + m.wprwb * Inv_W + m.pprwb * Inv_LW;
        pp.prt = m.prt + m.lprt * Inv_L + m.wprt * Inv_W + m.pprt * Inv_LW;
        pp.eta0 = m.eta0 + m.leta0 * Inv_L + m.weta0 * Inv_W + m.peta0 * Inv_LW;
        pp.etab = m.etab + m.letab * Inv_L + m.wetab * Inv_W + m.petab * Inv_LW;
        pp.pclm = m.pclm + m.lpclm * Inv_L + m.wpclm * Inv_W + m.ppclm * Inv_LW;
        pp.pdibl1 = m.pdibl1 + m.lpdibl1 * Inv_L + m.wpdibl1 * Inv_W + m.ppdibl1 * Inv_LW;
        pp.pdibl2 = m.pdibl2 + m.lpdibl2 * Inv_L + m.wpdibl2 * Inv_W + m.ppdibl2 * Inv_LW;
        pp.pdiblb = m.pdiblb + m.lpdiblb * Inv_L + m.wpdiblb * Inv_W + m.ppdiblb * Inv_LW;
        pp.pscbe1 = m.pscbe1 + m.lpscbe1 * Inv_L + m.wpscbe1 * Inv_W + m.ppscbe1 * Inv_LW;
        pp.pscbe2 = m.pscbe2 + m.lpscbe2 * Inv_L + m.wpscbe2 * Inv_W + m.ppscbe2 * Inv_LW;
        pp.pvag = m.pvag + m.lpvag * Inv_L + m.wpvag * Inv_W + m.ppvag * Inv_LW;
        pp.wr = m.wr + m.lwr * Inv_L + m.wwr * Inv_W + m.pwr * Inv_LW;
        pp.dwg = m.dwg + m.ldwg * Inv_L + m.wdwg * Inv_W + m.pdwg * Inv_LW;
        pp.dwb = m.dwb + m.ldwb * Inv_L + m.wdwb * Inv_W + m.pdwb * Inv_LW;
        pp.b0 = m.b0 + m.lb0 * Inv_L + m.wb0 * Inv_W + m.pb0 * Inv_LW;
        pp.b1 = m.b1 + m.lb1 * Inv_L + m.wb1 * Inv_W + m.pb1 * Inv_LW;
        pp.alpha0 = m.alpha0 + m.lalpha0 * Inv_L + m.walpha0 * Inv_W + m.palpha0 * Inv_LW;
        pp.alpha1 = m.alpha1 + m.lalpha1 * Inv_L + m.walpha1 * Inv_W + m.palpha1 * Inv_LW;
        pp.beta0 = m.beta0 + m.lbeta0 * Inv_L + m.wbeta0 * Inv_W + m.pbeta0 * Inv_LW;
        pp.agidl = m.agidl + m.lagidl * Inv_L + m.wagidl * Inv_W + m.pagidl * Inv_LW;
        pp.bgidl = m.bgidl + m.lbgidl * Inv_L + m.wbgidl * Inv_W + m.pbgidl * Inv_LW;
        pp.cgidl = m.cgidl + m.lcgidl * Inv_L + m.wcgidl * Inv_W + m.pcgidl * Inv_LW;
        pp.egidl = m.egidl + m.legidl * Inv_L + m.wegidl * Inv_W + m.pegidl * Inv_LW;
        pp.agisl = m.agisl + m.lagisl * Inv_L + m.wagisl * Inv_W + m.pagisl * Inv_LW;
        pp.bgisl = m.bgisl + m.lbgisl * Inv_L + m.wbgisl * Inv_W + m.pbgisl * Inv_LW;
        pp.cgisl = m.cgisl + m.lcgisl * Inv_L + m.wcgisl * Inv_W + m.pcgisl * Inv_LW;
        pp.egisl = m.egisl + m.legisl * Inv_L + m.wegisl * Inv_W + m.pegisl * Inv_LW;
        pp.aigc = m.aigc + m.laigc * Inv_L + m.waigc * Inv_W + m.paigc * Inv_LW;
        pp.bigc = m.bigc + m.lbigc * Inv_L + m.wbigc * Inv_W + m.pbigc * Inv_LW;
        pp.cigc = m.cigc + m.lcigc * Inv_L + m.wcigc * Inv_W + m.pcigc * Inv_LW;
        pp.aigs = m.aigs + m.laigs * Inv_L + m.waigs * Inv_W + m.paigs * Inv_LW;
        pp.bigs = m.bigs + m.lbigs * Inv_L + m.wbigs * Inv_W + m.pbigs * Inv_LW;
        pp.cigs = m.cigs + m.lcigs * Inv_L + m.wcigs * Inv_W + m.pcigs * Inv_LW;
        pp.aigd = m.aigd + m.laigd * Inv_L + m.waigd * Inv_W + m.paigd * Inv_LW;
        pp.bigd = m.bigd + m.lbigd * Inv_L + m.wbigd * Inv_W + m.pbigd * Inv_LW;
        pp.cigd = m.cigd + m.lcigd * Inv_L + m.wcigd * Inv_W + m.pcigd * Inv_LW;
        pp.aigbacc = m.aigbacc + m.laigbacc * Inv_L + m.waigbacc * Inv_W + m.paigbacc * Inv_LW;
        pp.bigbacc = m.bigbacc + m.lbigbacc * Inv_L + m.wbigbacc * Inv_W + m.pbigbacc * Inv_LW;
        pp.cigbacc = m.cigbacc + m.lcigbacc * Inv_L + m.wcigbacc * Inv_W + m.pcigbacc * Inv_LW;
        pp.aigbinv = m.aigbinv + m.laigbinv * Inv_L + m.waigbinv * Inv_W + m.paigbinv * Inv_LW;
        pp.bigbinv = m.bigbinv + m.lbigbinv * Inv_L + m.wbigbinv * Inv_W + m.pbigbinv * Inv_LW;
        pp.cigbinv = m.cigbinv + m.lcigbinv * Inv_L + m.wcigbinv * Inv_W + m.pcigbinv * Inv_LW;
        pp.nigc = m.nigc + m.lnigc * Inv_L + m.wnigc * Inv_W + m.pnigc * Inv_LW;
        pp.nigbacc = m.nigbacc + m.lnigbacc * Inv_L + m.wnigbacc * Inv_W + m.pnigbacc * Inv_LW;
        pp.nigbinv = m.nigbinv + m.lnigbinv * Inv_L + m.wnigbinv * Inv_W + m.pnigbinv * Inv_LW;
        pp.ntox = m.ntox + m.lntox * Inv_L + m.wntox * Inv_W + m.pntox * Inv_LW;
        pp.eigbinv = m.eigbinv + m.leigbinv * Inv_L + m.weigbinv * Inv_W + m.peigbinv * Inv_LW;
        pp.pigcd = m.pigcd + m.lpigcd * Inv_L + m.wpigcd * Inv_W + m.ppigcd * Inv_LW;
        pp.poxedge = m.poxedge + m.lpoxedge * Inv_L + m.wpoxedge * Inv_W + m.ppoxedge * Inv_LW;
        pp.xrcrg1 = m.xrcrg1 + m.lxrcrg1 * Inv_L + m.wxrcrg1 * Inv_W + m.pxrcrg1 * Inv_LW;
        pp.xrcrg2 = m.xrcrg2 + m.lxrcrg2 * Inv_L + m.wxrcrg2 * Inv_W + m.pxrcrg2 * Inv_LW;
        pp.lambda = m.lambda + m.llambda * Inv_L + m.wlambda * Inv_W + m.plambda * Inv_LW;
        pp.vtl = m.vtl + m.lvtl * Inv_L + m.wvtl * Inv_W + m.pvtl * Inv_LW;
        pp.xn = m.xn + m.lxn * Inv_L + m.wxn * Inv_W + m.pxn * Inv_LW;
        pp.vfbsdoff = m.vfbsdoff + m.lvfbsdoff * Inv_L + m.wvfbsdoff * Inv_W + m.pvfbsdoff * Inv_LW;
        pp.tvfbsdoff =
            m.tvfbsdoff + m.ltvfbsdoff * Inv_L + m.wtvfbsdoff * Inv_W + m.ptvfbsdoff * Inv_LW;
        pp.cgsl = m.cgsl + m.lcgsl * Inv_L + m.wcgsl * Inv_W + m.pcgsl * Inv_LW;
        pp.cgdl = m.cgdl + m.lcgdl * Inv_L + m.wcgdl * Inv_W + m.pcgdl * Inv_LW;
        pp.ckappas = m.ckappas + m.lckappas * Inv_L + m.wckappas * Inv_W + m.pckappas * Inv_LW;
        pp.ckappad = m.ckappad + m.lckappad * Inv_L + m.wckappad * Inv_W + m.pckappad * Inv_LW;
        pp.cf = m.cf + m.lcf * Inv_L + m.wcf * Inv_W + m.pcf * Inv_LW;
        pp.clc = m.clc + m.lclc * Inv_L + m.wclc * Inv_W + m.pclc * Inv_LW;
        pp.cle = m.cle + m.lcle * Inv_L + m.wcle * Inv_W + m.pcle * Inv_LW;
        pp.vfbcv = m.vfbcv + m.lvfbcv * Inv_L + m.wvfbcv * Inv_W + m.pvfbcv * Inv_LW;
        pp.acde = m.acde + m.lacde * Inv_L + m.wacde * Inv_W + m.pacde * Inv_LW;
        pp.moin = m.moin + m.lmoin * Inv_L + m.wmoin * Inv_W + m.pmoin * Inv_LW;
        pp.noff = m.noff + m.lnoff * Inv_L + m.wnoff * Inv_W + m.pnoff * Inv_LW;
        pp.voffcv = m.voffcv + m.lvoffcv * Inv_L + m.wvoffcv * Inv_W + m.pvoffcv * Inv_LW;
        pp.kvth0we = m.kvth0we + m.lkvth0we * Inv_L + m.wkvth0we * Inv_W + m.pkvth0we * Inv_LW;
        pp.k2we = m.k2we + m.lk2we * Inv_L + m.wk2we * Inv_W + m.pk2we * Inv_LW;
        pp.ku0we = m.ku0we + m.lku0we * Inv_L + m.wku0we * Inv_W + m.pku0we * Inv_LW;
        pp.abulkcvfactor = 1.0 + pow((pp.clc / pp.leffcv), pp.cle);
        T0 = (TRatio - 1.0);
        PowWeffWr = pow(pp.weffcj * 1.0e6, pp.wr) * h.nf;
        T4 = 0.0;
        T3 = T4;
        T2 = T3;
        T1 = T2;
        if m.tempmod == 0.0 {
            pp.ua = pp.ua + pp.ua1 * T0;
            pp.ub = pp.ub + pp.ub1 * T0;
            pp.uc = pp.uc + pp.uc1 * T0;
            pp.ud = pp.ud + pp.ud1 * T0;
            pp.vsattemp = pp.vsat - pp.at * T0;
            T10 = pp.prt * T0;
            if (m.rdsmod != 0.0) {
                T1 = pp.rdw + T10;
                T2 = m.rdwmin + T10;
                T3 = pp.rsw + T10;
                T4 = m.rswmin + T10;
            }
            pp.rds0 = (pp.rdsw + T10) * h.nf / PowWeffWr;
            pp.rdswmin = (m.rdswmin + T10) * h.nf / PowWeffWr;
        } else {
            pp.ua = pp.ua * (1.0 + pp.ua1 * delTemp);
            pp.ub = pp.ub * (1.0 + pp.ub1 * delTemp);
            pp.uc = pp.uc * (1.0 + pp.uc1 * delTemp);
            pp.ud = pp.ud * (1.0 + pp.ud1 * delTemp);
            pp.vsattemp = pp.vsat * (1.0 - pp.at * delTemp);
            T10 = 1.0 + pp.prt * delTemp;
            if (m.rdsmod != 0.0) {
                T1 = pp.rdw * T10;
                T2 = m.rdwmin * T10;
                T3 = pp.rsw * T10;
                T4 = m.rswmin * T10;
            }
            pp.rds0 = pp.rdsw * T10 * h.nf / PowWeffWr;
            pp.rdswmin = m.rdswmin * T10 * h.nf / PowWeffWr;
        }
        if T1 < 0.0 {
            T1 = 0.0;
            msgs.push(Msg {
                fatal: false,
                text: "Warning: Rdw at current temperature is negative; set to 0.".into(),
            });
        }
        if T2 < 0.0 {
            T2 = 0.0;
            msgs.push(Msg {
                fatal: false,
                text: "Warning: Rdwmin at current temperature is negative; set to 0.".into(),
            });
        }
        pp.rd0 = T1 / PowWeffWr;
        pp.rdwmin = T2 / PowWeffWr;
        if T3 < 0.0 {
            T3 = 0.0;
            msgs.push(Msg {
                fatal: false,
                text: "Warning: Rsw at current temperature is negative; set to 0.".into(),
            });
        }
        if T4 < 0.0 {
            T4 = 0.0;
            msgs.push(Msg {
                fatal: false,
                text: "Warning: Rswmin at current temperature is negative; set to 0.".into(),
            });
        }
        pp.rs0 = T3 / PowWeffWr;
        pp.rswmin = T4 / PowWeffWr;
        if pp.u0 > 1.0 {
            pp.u0 = pp.u0 / 1.0e4;
        }
        T5 = 1.0 - pp.up * exp(-pp.leff / pp.lp);
        pp.u0temp = pp.u0 * T5 * pow(TRatio, pp.ute);
        if pp.eu < 0.0 {
            pp.eu = 0.0;
            msgs.push(Msg {
                fatal: false,
                text: "Warning: eu has been negative; reset to 0.0.".into(),
            });
        }
        pp.vfbsdoff = pp.vfbsdoff * (1.0 + pp.tvfbsdoff * delTemp);
        pp.voff = pp.voff * (1.0 + pp.tvoff * delTemp);
        if (m.vtl_given) && (m.vtl > 0.0) {
            if m.lc < 0.0 {
                pp.lc = 0.0;
            } else {
                pp.lc = m.lc;
            }
            T0 = pp.leff / (pp.xn * pp.leff + pp.lc);
            pp.tfactor = (1.0 - T0) / (1.0 + T0);
        }
        pp.cgdo = (m.cgdo + pp.cf) * pp.weffcv;
        pp.cgso = (m.cgso + pp.cf) * pp.weffcv;
        pp.cgbo = m.cgbo * pp.leffcv * h.nf;
        if !m.ndep_given && m.gamma1_given {
            T0 = pp.gamma1 * m.coxe;
            pp.ndep = 3.01248e22 * T0 * T0;
        }
        pp.phi = Vtm0 * log(pp.ndep / ni) + pp.phin + 0.4;
        pp.sqrtphi = sqrt(pp.phi);
        pp.phis3 = pp.sqrtphi * pp.phi;
        pp.xdep0 = sqrt(2.0 * epssub / (Charge_q * pp.ndep * 1.0e6)) * pp.sqrtphi;
        pp.sqrtxdep0 = sqrt(pp.xdep0);
        if m.mtrlmod == 0.0 {
            pp.litl = sqrt(3.0 * pp.xj * toxe);
        } else {
            pp.litl = sqrt(m.epsrsub / epsrox * pp.xj * toxe);
        }
        pp.vbi = Vtm0 * log(pp.nsd * pp.ndep / (ni * ni));
        if m.mtrlmod == 0.0 {
            if pp.ngate > 0.0 {
                pp.vfbsd = Vtm0 * log(pp.ngate / pp.nsd);
            } else {
                pp.vfbsd = 0.0;
            }
        } else {
            T0 = Vtm0 * log(pp.nsd / ni);
            T1 = 0.5 * Eg0;
            if T0 > T1 {
                T0 = T1;
            }
            T2 = m.easub + T1 - m.type_ * T0;
            pp.vfbsd = m.phig - T2;
        }
        pp.cdep0 = sqrt(Charge_q * epssub * pp.ndep * 1.0e6 / 2.0 / pp.phi);
        pp.toxratio = exp(pp.ntox * log(m.toxref / toxe)) / toxe / toxe;
        pp.toxratioedge = exp(pp.ntox * log(m.toxref / (toxe * pp.poxedge)))
            / toxe
            / toxe
            / pp.poxedge
            / pp.poxedge;
        pp.aechvb = (if (m.type_ == NMOS) {
            4.97232e-7
        } else {
            3.42537e-7
        });
        pp.bechvb = (if (m.type_ == NMOS) {
            7.45669e11
        } else {
            1.16645e12
        });
        pp.aechvbedges = pp.aechvb * pp.weff * m.dlcig * pp.toxratioedge;
        pp.aechvbedged = pp.aechvb * pp.weff * m.dlcigd * pp.toxratioedge;
        pp.bechvbedge = -pp.bechvb * toxe * pp.poxedge;
        pp.aechvb *= pp.weff * pp.leff * pp.toxratio;
        pp.bechvb *= -toxe;
        pp.mstar = 0.5 + atan(pp.minv) / PI;
        pp.mstarcv = 0.5 + atan(pp.minvcv) / PI;
        pp.voffcbn = pp.voff + m.voffl / pp.leff;
        pp.voffcbncv = pp.voffcv + m.voffcvl / pp.leff;
        pp.ldeb = sqrt(epssub * Vtm0 / (Charge_q * pp.ndep * 1.0e6)) / 3.0;
        pp.acde *= pow((pp.ndep / 2.0e16), -0.25);
        if m.k1_given || m.k2_given {
            if !m.k1_given {
                msgs.push(Msg {
                    fatal: false,
                    text: "Warning: k1 should be specified with k2.".into(),
                });
                pp.k1 = 0.53;
            }
            if !m.k2_given {
                msgs.push(Msg {
                    fatal: false,
                    text: "Warning: k2 should be specified with k1.".into(),
                });
                pp.k2 = -0.0186;
            }
            if m.nsub_given {
                msgs.push(Msg {
                    fatal: false,
                    text: "Warning: nsub is ignored because k1 or k2 is given.".into(),
                });
            }
            if m.xt_given {
                msgs.push(Msg {
                    fatal: false,
                    text: "Warning: xt is ignored because k1 or k2 is given.".into(),
                });
            }
            if m.vbx_given {
                msgs.push(Msg {
                    fatal: false,
                    text: "Warning: vbx is ignored because k1 or k2 is given.".into(),
                });
            }
            if m.gamma1_given {
                msgs.push(Msg {
                    fatal: false,
                    text: "Warning: gamma1 is ignored because k1 or k2 is given.".into(),
                });
            }
            if m.gamma2_given {
                msgs.push(Msg {
                    fatal: false,
                    text: "Warning: gamma2 is ignored because k1 or k2 is given.".into(),
                });
            }
        } else {
            if !m.vbx_given {
                pp.vbx = pp.phi - 7.7348e-4 * pp.ndep * pp.xt * pp.xt;
            }
            if pp.vbx > 0.0 {
                pp.vbx = -pp.vbx;
            }
            if pp.vbm > 0.0 {
                pp.vbm = -pp.vbm;
            }
            if !m.gamma1_given {
                pp.gamma1 = 5.753e-12 * sqrt(pp.ndep) / m.coxe;
            }
            if !m.gamma2_given {
                pp.gamma2 = 5.753e-12 * sqrt(pp.nsub) / m.coxe;
            }
            T0 = pp.gamma1 - pp.gamma2;
            T1 = sqrt(pp.phi - pp.vbx) - pp.sqrtphi;
            T2 = sqrt(pp.phi * (pp.phi - pp.vbm)) - pp.phi;
            pp.k2 = T0 * T1 / (2.0 * T2 + pp.vbm);
            pp.k1 = pp.gamma2 - 2.0 * pp.k2 * sqrt(pp.phi - pp.vbm);
        }
        if !m.vfb_given {
            if m.vth0_given {
                pp.vfb = m.type_ * pp.vth0 - pp.phi - pp.k1 * pp.sqrtphi;
            } else {
                if ((m.mtrlmod) != 0.0) && (m.phig_given) && (m.nsub_given) {
                    T0 = Vtm0 * log(pp.nsub / ni);
                    T1 = 0.5 * Eg0;
                    if T0 > T1 {
                        T0 = T1;
                    }
                    T2 = m.easub + T1 + m.type_ * T0;
                    pp.vfb = m.phig - T2;
                } else {
                    pp.vfb = -1.0;
                }
            }
        }
        if !m.vth0_given {
            pp.vth0 = m.type_ * (pp.vfb + pp.phi + pp.k1 * pp.sqrtphi);
        }
        pp.k1ox = pp.k1 * toxe / m.toxm;
        tmp = sqrt(epssub / (epsrox * EPS0) * toxe * pp.xdep0);
        T0 = pp.dsub * pp.leff / tmp;
        if T0 < EXP_THRESHOLD {
            T1 = exp(T0);
            T2 = T1 - 1.0;
            T3 = T2 * T2;
            T4 = T3 + 2.0 * T1 * MIN_EXP;
            pp.theta0vb0 = T1 / T4;
        } else {
            pp.theta0vb0 = 1.0 / (MAX_EXP - 2.0);
        }
        T0 = pp.drout * pp.leff / tmp;
        if T0 < EXP_THRESHOLD {
            T1 = exp(T0);
            T2 = T1 - 1.0;
            T3 = T2 * T2;
            T4 = T3 + 2.0 * T1 * MIN_EXP;
            T5 = T1 / T4;
        } else {
            T5 = 1.0 / (MAX_EXP - 2.0);
        }
        pp.thetarout = pp.pdibl1 * T5 + pp.pdibl2;
        tmp = sqrt(pp.xdep0);
        tmp1 = pp.vbi - pp.phi;
        tmp2 = m.factor1 * tmp;
        T0 = pp.dvt1w * pp.weff * pp.leff / tmp2;
        if T0 < EXP_THRESHOLD {
            T1 = exp(T0);
            T2 = T1 - 1.0;
            T3 = T2 * T2;
            T4 = T3 + 2.0 * T1 * MIN_EXP;
            T8 = T1 / T4;
        } else {
            T8 = 1.0 / (MAX_EXP - 2.0);
        }
        T0 = pp.dvt0w * T8;
        T8 = T0 * tmp1;
        T0 = pp.dvt1 * pp.leff / tmp2;
        if T0 < EXP_THRESHOLD {
            T1 = exp(T0);
            T2 = T1 - 1.0;
            T3 = T2 * T2;
            T4 = T3 + 2.0 * T1 * MIN_EXP;
            T9 = T1 / T4;
        } else {
            T9 = 1.0 / (MAX_EXP - 2.0);
        }
        T9 = pp.dvt0 * T9 * tmp1;
        T4 = toxe * pp.phi / (pp.weff + pp.w0);
        T0 = sqrt(1.0 + pp.lpe0 / pp.leff);
        if (m.tempmod == 1.0) || (m.tempmod == 0.0) {
            T3 = (pp.kt1 + pp.kt1l / pp.leff) * (TRatio - 1.0);
        }
        if m.tempmod == 2.0 {
            T3 = -pp.kt1 * (TRatio - 1.0);
        }
        T5 = pp.k1ox * (T0 - 1.0) * pp.sqrtphi + T3;
        pp.vfbzbfactor = -T8 - T9 + pp.k3 * T4 + T5 - pp.phi - pp.k1 * pp.sqrtphi;
        wlod = m.wlod;
        if m.wlod < 0.0 {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: WLOD = {} is less than 0. 0.0 is used",
                    fmt_g(m.wlod)
                ),
            });
            wlod = 0.0;
        }
        T0 = pow(Lnew, m.llodku0);
        W_tmp = Wnew + wlod;
        T1 = pow(W_tmp, m.wlodku0);
        tmp1 = m.lku0 / T0 + m.wku0 / T1 + m.pku0 / (T0 * T1);
        pp.ku0 = 1.0 + tmp1;
        T0 = pow(Lnew, m.llodvth);
        T1 = pow(W_tmp, m.wlodvth);
        tmp1 = m.lkvth0 / T0 + m.wkvth0 / T1 + m.pkvth0 / (T0 * T1);
        pp.kvth0 = 1.0 + tmp1;
        pp.kvth0 = sqrt(pp.kvth0 * pp.kvth0 + DELTA);
        T0 = (TRatio - 1.0);
        pp.ku0temp = pp.ku0 * (1.0 + m.tku0 * T0) + DELTA;
        Inv_saref = 1.0 / (m.saref + 0.5 * Ldrn);
        Inv_sbref = 1.0 / (m.sbref + 0.5 * Ldrn);
        pp.inv_od_ref = Inv_saref + Inv_sbref;
        pp.rho_ref = m.ku0 / pp.ku0temp * pp.inv_od_ref;
    }
    if (h.sa > 0.0) && (h.sb > 0.0) && ((h.nf == 1.0) || ((h.nf > 1.0) && (h.sd > 0.0))) {
        Inv_sa = 0.0;
        Inv_sb = 0.0;
        kvsat = m.kvsat;
        if m.kvsat < -1.0 {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: KVSAT = {} is too small; -1.0 is used.",
                    fmt_g(m.kvsat)
                ),
            });
            kvsat = -1.0;
        }
        if m.kvsat > 1.0 {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: KVSAT = {} is too big; 1.0 is used.",
                    fmt_g(m.kvsat)
                ),
            });
            kvsat = 1.0;
        }
        // C: for (i = 0; i < here->BSIM4nf; i++) { ... }  (int i, promoted to double)
        // fastspice guard (not in the C): a huge NF would make this loop run "forever".
        if !(h.nf <= NF_LOOP_MAX) {
            msgs.push(Msg { fatal: true, text: format!("Fatal Error: BSIM4: mosfet {inst_name}, model {model_name}: NF = {} too large for the SA/SB stress model", fmt_g(h.nf)) });
            return Err(());
        }
        i = 0.0;
        while i < h.nf {
            T0 = 1.0 / h.nf / (h.sa + 0.5 * Ldrn + i * (h.sd + Ldrn));
            T1 = 1.0 / h.nf / (h.sb + 0.5 * Ldrn + i * (h.sd + Ldrn));
            Inv_sa += T0;
            Inv_sb += T1;
            i += 1.0;
        }
        Inv_ODeff = Inv_sa + Inv_sb;
        rho = m.ku0 / pp.ku0temp * Inv_ODeff;
        T0 = (1.0 + rho) / (1.0 + pp.rho_ref);
        h.u0temp = pp.u0temp * T0;
        T1 = (1.0 + kvsat * rho) / (1.0 + kvsat * pp.rho_ref);
        h.vsattemp = pp.vsattemp * T1;
        OD_offset = Inv_ODeff - pp.inv_od_ref;
        dvth0_lod = m.kvth0 / pp.kvth0 * OD_offset;
        dk2_lod = m.stk2 / pow(pp.kvth0, m.lodk2) * OD_offset;
        deta0_lod = m.steta0 / pow(pp.kvth0, m.lodeta0) * OD_offset;
        h.vth0 = pp.vth0 + dvth0_lod;
        h.eta0 = pp.eta0 + deta0_lod;
        h.k2 = pp.k2 + dk2_lod;
    } else {
        h.u0temp = pp.u0temp;
        h.vth0 = pp.vth0;
        h.vsattemp = pp.vsattemp;
        h.eta0 = pp.eta0;
        h.k2 = pp.k2;
    }
    if (m.wpemod != 0.0) {
        if (!h.sca_given) && (!h.scb_given) && (!h.scc_given) {
            if (h.sc_given) && (h.sc > 0.0) {
                T1 = h.sc + Wdrn;
                T2 = 1.0 / m.scref;
                h.sca = m.scref * m.scref / (h.sc * T1);
                h.scb = ((0.1 * h.sc + 0.01 * m.scref) * exp(-10.0 * h.sc * T2)
                    - (0.1 * T1 + 0.01 * m.scref) * exp(-10.0 * T1 * T2))
                    / Wdrn;
                h.scc = ((0.05 * h.sc + 0.0025 * m.scref) * exp(-20.0 * h.sc * T2)
                    - (0.05 * T1 + 0.0025 * m.scref) * exp(-20.0 * T1 * T2))
                    / Wdrn;
            } else {
                msgs.push(Msg { fatal: false, text: "Warning: No WPE as none of SCA, SCB, SCC, SC is given and/or SC not positive.".into() });
            }
        }
        sceff = h.sca + m.web * h.scb + m.wec * h.scc;
        h.vth0 += pp.kvth0we * sceff;
        h.k2 += pp.k2we * sceff;
        T3 = 1.0 + pp.ku0we * sceff;
        if T3 <= 0.0 {
            T3 = 0.0;
            msgs.push(Msg {
                fatal: false,
                text: "Warning: ku0we = %g is negatively too high. Negative mobility! ".into(),
            });
        }
        h.u0temp *= T3;
    }
    h.vth0 += h.delvto;
    h.vfb = pp.vfb + m.type_ * h.delvto;
    T3 = m.type_ * h.vth0 - h.vfb - pp.phi;
    T4 = T3 + T3;
    T5 = 2.5 * T3;
    h.vtfbphi1 = (if (m.type_ == NMOS) { T4 } else { T5 });
    if h.vtfbphi1 < 0.0 {
        h.vtfbphi1 = 0.0;
    }
    h.vtfbphi2 = 4.0 * T3;
    if h.vtfbphi2 < 0.0 {
        h.vtfbphi2 = 0.0;
    }
    if h.k2 < 0.0 {
        T0 = 0.5 * pp.k1 / h.k2;
        h.vbsc = 0.9 * (pp.phi - T0 * T0);
        if h.vbsc > -3.0 {
            h.vbsc = -3.0;
        } else if h.vbsc < -30.0 {
            h.vbsc = -30.0;
        }
    } else {
        h.vbsc = -30.0;
    }
    if h.vbsc > pp.vbm {
        h.vbsc = pp.vbm;
    }
    h.k2ox = h.k2 * toxe / m.toxm;
    h.vfbzb = pp.vfbzbfactor + m.type_ * h.vth0;
    h.cgso = pp.cgso;
    h.cgdo = pp.cgdo;
    lnl = log(pp.leff * 1.0e6);
    lnw = log(pp.weff * 1.0e6);
    lnnf = log(h.nf);
    bodymode = 5.0;
    if (!m.rbps0_given) || (!m.rbpd0_given) {
        bodymode = 1.0;
    } else if (!m.rbsbx0_given && !m.rbsby0_given) || (!m.rbdbx0_given && !m.rbdby0_given) {
        bodymode = 3.0;
    }
    if h.rbodymod == 2.0 {
        if bodymode == 5.0 {
            rbsbx = exp(log(m.rbsbx0) + m.rbsdbxl * lnl + m.rbsdbxw * lnw + m.rbsdbxnf * lnnf);
            rbsby = exp(log(m.rbsby0) + m.rbsdbyl * lnl + m.rbsdbyw * lnw + m.rbsdbynf * lnnf);
            h.rbsb = rbsbx * rbsby / (rbsbx + rbsby);
            rbdbx = exp(log(m.rbdbx0) + m.rbsdbxl * lnl + m.rbsdbxw * lnw + m.rbsdbxnf * lnnf);
            rbdby = exp(log(m.rbdby0) + m.rbsdbyl * lnl + m.rbsdbyw * lnw + m.rbsdbynf * lnnf);
            h.rbdb = rbdbx * rbdby / (rbdbx + rbdby);
        }
        if (bodymode == 3.0) || (bodymode == 5.0) {
            h.rbps = exp(log(m.rbps0) + m.rbpsl * lnl + m.rbpsw * lnw + m.rbpsnf * lnnf);
            h.rbpd = exp(log(m.rbpd0) + m.rbpdl * lnl + m.rbpdw * lnw + m.rbpdnf * lnnf);
        }
        rbpbx = exp(log(m.rbpbx0) + m.rbpbxl * lnl + m.rbpbxw * lnw + m.rbpbxnf * lnnf);
        rbpby = exp(log(m.rbpby0) + m.rbpbyl * lnl + m.rbpbyw * lnw + m.rbpbynf * lnnf);
        h.rbpb = rbpbx * rbpby / (rbpbx + rbpby);
    }
    if (h.rbodymod == 1.0) || ((h.rbodymod == 2.0) && (bodymode == 5.0)) {
        if h.rbdb < 1.0e-3 {
            h.grbdb = 1.0e3;
        } else {
            h.grbdb = m.gbmin + 1.0 / h.rbdb;
        }
        if h.rbpb < 1.0e-3 {
            h.grbpb = 1.0e3;
        } else {
            h.grbpb = m.gbmin + 1.0 / h.rbpb;
        }
        if h.rbps < 1.0e-3 {
            h.grbps = 1.0e3;
        } else {
            h.grbps = m.gbmin + 1.0 / h.rbps;
        }
        if h.rbsb < 1.0e-3 {
            h.grbsb = 1.0e3;
        } else {
            h.grbsb = m.gbmin + 1.0 / h.rbsb;
        }
        if h.rbpd < 1.0e-3 {
            h.grbpd = 1.0e3;
        } else {
            h.grbpd = m.gbmin + 1.0 / h.rbpd;
        }
    }
    if (h.rbodymod == 2.0) && (bodymode == 3.0) {
        h.grbsb = m.gbmin;
        h.grbdb = h.grbsb;
        if h.rbpb < 1.0e-3 {
            h.grbpb = 1.0e3;
        } else {
            h.grbpb = m.gbmin + 1.0 / h.rbpb;
        }
        if h.rbps < 1.0e-3 {
            h.grbps = 1.0e3;
        } else {
            h.grbps = m.gbmin + 1.0 / h.rbps;
        }
        if h.rbpd < 1.0e-3 {
            h.grbpd = 1.0e3;
        } else {
            h.grbpd = m.gbmin + 1.0 / h.rbpd;
        }
    }
    if (h.rbodymod == 2.0) && (bodymode == 1.0) {
        h.grbsb = m.gbmin;
        h.grbdb = h.grbsb;
        h.grbpd = 1.0e3;
        h.grbps = h.grbpd;
        if h.rbpb < 1.0e-3 {
            h.grbpb = 1.0e3;
        } else {
            h.grbpb = m.gbmin + 1.0 / h.rbpb;
        }
    }
    h.grgeltd = m.rshg * (h.xgw + pp.weffcj / 3.0 / h.ngcon) / (h.ngcon * h.nf * (Lnew - m.xgl));
    if h.grgeltd > 0.0 {
        h.grgeltd = 1.0 / h.grgeltd;
    } else {
        h.grgeltd = 1.0e3;
        if h.rgatemod != 0.0 {
            msgs.push(Msg {
                fatal: false,
                text: "Warning: The gate conductance reset to 1e3 mho.".into(),
            });
        }
    }
    DMCGeff = m.dmcg - m.dmcgt;
    DMCIeff = m.dmci;
    DMDGeff = m.dmdg - m.dmcgt;
    if h.sourceperimeter_given {
        if m.permod == 0.0 {
            h.pseff = h.sourceperimeter;
        } else {
            h.pseff = h.sourceperimeter - pp.weffcj * h.nf;
        }
    } else {
        pa_eff_geo(
            h.nf,
            h.geomod,
            h.min,
            pp.weffcj,
            DMCGeff,
            DMCIeff,
            DMDGeff,
            &mut (h.pseff),
            &mut dumPd,
            &mut dumAs,
            &mut dumAd,
            msgs,
        );
    }
    if h.drainperimeter_given {
        if m.permod == 0.0 {
            h.pdeff = h.drainperimeter;
        } else {
            h.pdeff = h.drainperimeter - pp.weffcj * h.nf;
        }
    } else {
        pa_eff_geo(
            h.nf,
            h.geomod,
            h.min,
            pp.weffcj,
            DMCGeff,
            DMCIeff,
            DMDGeff,
            &mut dumPs,
            &mut (h.pdeff),
            &mut dumAs,
            &mut dumAd,
            msgs,
        );
    }
    if h.sourcearea_given {
        h.aseff = h.sourcearea;
    } else {
        pa_eff_geo(
            h.nf,
            h.geomod,
            h.min,
            pp.weffcj,
            DMCGeff,
            DMCIeff,
            DMDGeff,
            &mut dumPs,
            &mut dumPd,
            &mut (h.aseff),
            &mut dumAd,
            msgs,
        );
    }
    if h.drainarea_given {
        h.adeff = h.drainarea;
    } else {
        pa_eff_geo(
            h.nf,
            h.geomod,
            h.min,
            pp.weffcj,
            DMCGeff,
            DMCIeff,
            DMDGeff,
            &mut dumPs,
            &mut dumPd,
            &mut dumAs,
            &mut (h.adeff),
            msgs,
        );
    }
    if h.snodeprime != h.snode {
        h.sourceconductance = 0.0;
        if h.sourcesquares_given {
            h.sourceconductance = m.sheetresistance * h.sourcesquares;
        } else if h.rgeomod > 0.0 {
            rds_eff_geo(
                h.nf,
                h.geomod,
                h.rgeomod,
                h.min,
                pp.weffcj,
                m.sheetresistance,
                DMCGeff,
                DMCIeff,
                DMDGeff,
                1.0,
                &mut (h.sourceconductance),
                msgs,
            );
        } else {
            h.sourceconductance = 0.0;
        }
        if h.sourceconductance > 0.0 {
            h.sourceconductance = 1.0 / h.sourceconductance;
        } else {
            h.sourceconductance = 1.0e3;
            msgs.push(Msg {
                fatal: false,
                text: "Warning: Source conductance reset to 1e3 mho.".into(),
            });
        }
    } else {
        h.sourceconductance = 0.0;
    }
    if h.dnodeprime != h.dnode {
        h.drainconductance = 0.0;
        if h.drainsquares_given {
            h.drainconductance = m.sheetresistance * h.drainsquares;
        } else if h.rgeomod > 0.0 {
            rds_eff_geo(
                h.nf,
                h.geomod,
                h.rgeomod,
                h.min,
                pp.weffcj,
                m.sheetresistance,
                DMCGeff,
                DMCIeff,
                DMDGeff,
                0.0,
                &mut (h.drainconductance),
                msgs,
            );
        } else {
            h.drainconductance = 0.0;
        }
        if h.drainconductance > 0.0 {
            h.drainconductance = 1.0 / h.drainconductance;
        } else {
            h.drainconductance = 1.0e3;
            msgs.push(Msg {
                fatal: false,
                text: "Warning: Drain conductance reset to 1e3 mho.".into(),
            });
        }
    } else {
        h.drainconductance = 0.0;
    }
    Nvtms = m.vtm * m.sjctemissioncoeff;
    if (h.aseff <= 0.0) && (h.pseff <= 0.0) {
        SourceSatCurrent = 1.0e-14;
    } else {
        SourceSatCurrent = h.aseff * m.sjcttempsatcurdensity
            + h.pseff * m.sjctsidewalltempsatcurdensity
            + pp.weffcj * h.nf * m.sjctgatesidewalltempsatcurdensity;
    }
    if SourceSatCurrent > 0.0 {
        match m.diomod as i64 {
            0 => {
                if (m.bvs / Nvtms) > EXP_THRESHOLD {
                    h.xexpbvs = m.xjbvs * MIN_EXP;
                } else {
                    h.xexpbvs = m.xjbvs * exp(-m.bvs / Nvtms);
                }
            }
            1 => {
                dio_ijth_vjm_eval(Nvtms, m.ijthsfwd, SourceSatCurrent, 0.0, &mut h.vjsmfwd);
                h.ivjsmfwd = SourceSatCurrent * exp(h.vjsmfwd / Nvtms);
            }
            2 => {
                if (m.bvs / Nvtms) > EXP_THRESHOLD {
                    h.xexpbvs = m.xjbvs * MIN_EXP;
                    tmp = MIN_EXP;
                } else {
                    h.xexpbvs = exp(-m.bvs / Nvtms);
                    tmp = h.xexpbvs;
                    h.xexpbvs *= m.xjbvs;
                }
                dio_ijth_vjm_eval(
                    Nvtms,
                    m.ijthsfwd,
                    SourceSatCurrent,
                    h.xexpbvs,
                    &mut h.vjsmfwd,
                );
                T0 = exp(h.vjsmfwd / Nvtms);
                h.ivjsmfwd = SourceSatCurrent * (T0 - h.xexpbvs / T0 + h.xexpbvs - 1.0);
                h.sslpfwd = SourceSatCurrent * (T0 + h.xexpbvs / T0) / Nvtms;
                T2 = m.ijthsrev / SourceSatCurrent;
                if T2 < 1.0 {
                    T2 = 10.0;
                    msgs.push(Msg {
                        fatal: false,
                        text: "Warning: ijthsrev too small and set to 10 times IsbSat.".into(),
                    });
                }
                h.vjsmrev = -m.bvs - Nvtms * log((T2 - 1.0) / m.xjbvs);
                T1 = m.xjbvs * exp(-(m.bvs + h.vjsmrev) / Nvtms);
                h.ivjsmrev = SourceSatCurrent * (1.0 + T1);
                h.sslprev = -SourceSatCurrent * T1 / Nvtms;
            }
            _ => msgs.push(Msg {
                fatal: false,
                text: format!("Specified dioMod = {} not matched", m.diomod as i64),
            }),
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
    if DrainSatCurrent > 0.0 {
        match m.diomod as i64 {
            0 => {
                if (m.bvd / Nvtmd) > EXP_THRESHOLD {
                    h.xexpbvd = m.xjbvd * MIN_EXP;
                } else {
                    h.xexpbvd = m.xjbvd * exp(-m.bvd / Nvtmd);
                }
            }
            1 => {
                dio_ijth_vjm_eval(Nvtmd, m.ijthdfwd, DrainSatCurrent, 0.0, &mut h.vjdmfwd);
                h.ivjdmfwd = DrainSatCurrent * exp(h.vjdmfwd / Nvtmd);
            }
            2 => {
                if (m.bvd / Nvtmd) > EXP_THRESHOLD {
                    h.xexpbvd = m.xjbvd * MIN_EXP;
                    tmp = MIN_EXP;
                } else {
                    h.xexpbvd = exp(-m.bvd / Nvtmd);
                    tmp = h.xexpbvd;
                    h.xexpbvd *= m.xjbvd;
                }
                dio_ijth_vjm_eval(
                    Nvtmd,
                    m.ijthdfwd,
                    DrainSatCurrent,
                    h.xexpbvd,
                    &mut h.vjdmfwd,
                );
                T0 = exp(h.vjdmfwd / Nvtmd);
                h.ivjdmfwd = DrainSatCurrent * (T0 - h.xexpbvd / T0 + h.xexpbvd - 1.0);
                h.dslpfwd = DrainSatCurrent * (T0 + h.xexpbvd / T0) / Nvtmd;
                T2 = m.ijthdrev / DrainSatCurrent;
                if T2 < 1.0 {
                    T2 = 10.0;
                    msgs.push(Msg {
                        fatal: false,
                        text: "Warning: ijthdrev too small and set to 10 times IdbSat.".into(),
                    });
                }
                h.vjdmrev = -m.bvd - Nvtmd * log((T2 - 1.0) / m.xjbvd); /* bugfix */
                T1 = m.xjbvd * exp(-(m.bvd + h.vjdmrev) / Nvtmd);
                h.ivjdmrev = DrainSatCurrent * (1.0 + T1);
                h.dslprev = -DrainSatCurrent * T1 / Nvtmd;
            }
            _ => msgs.push(Msg {
                fatal: false,
                text: format!("Specified dioMod = {} not matched", m.diomod as i64),
            }),
        }
    }
    T0 = (TRatio - 1.0);
    m.njtsstemp = m.njts * (1.0 + m.tnjts * T0);
    m.njtsswstemp = m.njtssw * (1.0 + m.tnjtssw * T0);
    m.njtsswgstemp = m.njtsswg * (1.0 + m.tnjtsswg * T0);
    m.njtsdtemp = m.njtsd * (1.0 + m.tnjtsd * T0);
    m.njtsswdtemp = m.njtsswd * (1.0 + m.tnjtsswd * T0);
    m.njtsswgdtemp = m.njtsswgd * (1.0 + m.tnjtsswgd * T0);
    T7 = Eg0 / m.vtm * T0;
    T9 = m.xtss * T7;
    if T9 > EXP_THRESHOLD {
        T1 = MAX_EXP * (1.0 + (T9) - EXP_THRESHOLD);
    } else if T9 < -EXP_THRESHOLD {
        T1 = MIN_EXP;
    } else {
        T1 = exp(T9);
    }
    T9 = m.xtsd * T7;
    if T9 > EXP_THRESHOLD {
        T2 = MAX_EXP * (1.0 + (T9) - EXP_THRESHOLD);
    } else if T9 < -EXP_THRESHOLD {
        T2 = MIN_EXP;
    } else {
        T2 = exp(T9);
    }
    T9 = m.xtssws * T7;
    if T9 > EXP_THRESHOLD {
        T3 = MAX_EXP * (1.0 + (T9) - EXP_THRESHOLD);
    } else if T9 < -EXP_THRESHOLD {
        T3 = MIN_EXP;
    } else {
        T3 = exp(T9);
    }
    T9 = m.xtsswd * T7;
    if T9 > EXP_THRESHOLD {
        T4 = MAX_EXP * (1.0 + (T9) - EXP_THRESHOLD);
    } else if T9 < -EXP_THRESHOLD {
        T4 = MIN_EXP;
    } else {
        T4 = exp(T9);
    }
    T9 = m.xtsswgs * T7;
    if T9 > EXP_THRESHOLD {
        T5 = MAX_EXP * (1.0 + (T9) - EXP_THRESHOLD);
    } else if T9 < -EXP_THRESHOLD {
        T5 = MIN_EXP;
    } else {
        T5 = exp(T9);
    }
    T9 = m.xtsswgd * T7;
    if T9 > EXP_THRESHOLD {
        T6 = MAX_EXP * (1.0 + (T9) - EXP_THRESHOLD);
    } else if T9 < -EXP_THRESHOLD {
        T6 = MIN_EXP;
    } else {
        T6 = exp(T9);
    }
    T10 = pp.weffcj * h.nf;
    h.sjcttemprevsatcur = T1 * h.aseff * m.jtss;
    h.djcttemprevsatcur = T2 * h.adeff * m.jtsd;
    h.sswtemprevsatcur = T3 * h.pseff * m.jtssws;
    h.dswtemprevsatcur = T4 * h.pdeff * m.jtsswd;
    h.sswgtemprevsatcur = T5 * T10 * m.jtsswgs;
    h.dswgtemprevsatcur = T6 * T10 * m.jtsswgd;
    if (m.mtrlmod != 0.0) {
        tmp2 = h.vfb + pp.phi;
        vddeot = m.type_ * m.vddeot;
        T0 = m.epsrgate * EPS0;
        if (pp.ngate > 1.0e18) && (pp.ngate < 1.0e25) && (vddeot > tmp2) && (T0 != 0.0) {
            T1 = 1.0e6 * CHARGE * T0 * pp.ngate / (m.coxe * m.coxe);
            T8 = vddeot - tmp2;
            T4 = sqrt(1.0 + 2.0 * T8 / T1);
            T2 = 2.0 * T8 / (T4 + 1.0);
            T3 = 0.5 * T2 * T2 / T1;
            T7 = 1.12 - T3 - 0.05;
            T6 = sqrt(T7 * T7 + 0.224);
            T5 = 1.12 - 0.5 * (T7 + T6);
            Vgs_eff = vddeot - T5;
        } else {
            Vgs_eff = vddeot;
        }
        V0 = pp.vbi - pp.phi;
        lt1 = m.factor1 * pp.sqrtxdep0;
        ltw = lt1;
        T0 = pp.dvt1 * pp.leff / lt1;
        if T0 < EXP_THRESHOLD {
            T1 = exp(T0);
            T2 = T1 - 1.0;
            T3 = T2 * T2;
            T4 = T3 + 2.0 * T1 * MIN_EXP;
            Theta0 = T1 / T4;
        } else {
            Theta0 = 1.0 / (MAX_EXP - 2.0);
        }
        Delt_vth = pp.dvt0 * Theta0 * V0;
        T0 = pp.dvt1w * pp.weff * pp.leff / ltw;
        if T0 < EXP_THRESHOLD {
            T1 = exp(T0);
            T2 = T1 - 1.0;
            T3 = T2 * T2;
            T4 = T3 + 2.0 * T1 * MIN_EXP;
            T5 = T1 / T4;
        } else {
            T5 = 1.0 / (MAX_EXP - 2.0);
        }
        T2 = pp.dvt0w * T5 * V0;
        TempRatio = ckt_temp / m.tnom - 1.0;
        T0 = sqrt(1.0 + pp.lpe0 / pp.leff);
        T1 = pp.k1ox * (T0 - 1.0) * pp.sqrtphi + (pp.kt1 + pp.kt1l / pp.leff) * TempRatio;
        Vth_NarrowW = toxe * pp.phi / (pp.weff + pp.w0);
        Lpe_Vb = sqrt(1.0 + pp.lpeb / pp.leff);
        Vth = m.type_ * h.vth0 + (pp.k1ox - pp.k1) * pp.sqrtphi * Lpe_Vb - Delt_vth - T2
            + pp.k3 * Vth_NarrowW
            + T1;
        tmp1 = epssub / pp.xdep0;
        h.nstar = m.vtm / Charge_q * (m.coxe + tmp1 + pp.cit);
        tmp2 = pp.nfactor * tmp1;
        tmp3 = (tmp2 + pp.cdsc * Theta0 + pp.cit) / m.coxe;
        if tmp3 >= -0.5 {
            n = 1.0 + tmp3;
        } else {
            T0 = 1.0 / (3.0 + 8.0 * tmp3);
            n = (1.0 + 3.0 * tmp3) * T0;
        }
        if pp.dvtp0 > 0.0 {
            T3 = pp.leff + pp.dvtp0 * 2.0;
            if m.tempmod < 2.0 {
                T4 = m.vtm * log(pp.leff / T3);
            } else {
                T4 = m.vtm0 * log(pp.leff / T3);
            }
            Vth -= n * T4;
        }
        Vgsteff = Vgs_eff - Vth;
        niter = 0.0;
        toxpf = toxe;
        // C: do { ... } while ((niter<=4)&&(ABS(toxpf-toxpi)>1e-12));
        loop {
            toxpi = toxpf;
            tmp2 = 2.0e8 * toxpf;
            T0 = (Vgsteff + h.vtfbphi2) / tmp2;
            T1 = 1.0 + exp(m.bdos * 0.7 * log(T0));
            Tcen = m.ados * 1.9e-9 / T1;
            toxpf = toxe - epsrox / m.epsrsub * Tcen;
            niter += 1.0;
            if !((niter <= 4.0) && (ABS(toxpf - toxpi) > 1e-12)) {
                break;
            }
        }
        m.toxp = toxpf;
        m.coxp = epsrox * EPS0 / m.toxp;
    }
    if check_model(m, h, &mut pp, ckt_temp, msgs) {
        // LTspice prints the instance first ("for m1 in model x", fixtures bsim4_chk_*) and
        // "4.6.1" where the C prints "4.6.0" with namarray = {modName, name}.
        msgs.push(Msg { fatal: true, text: format!("Fatal Error: Fatal error(s) detected during BSIM4.6.1 parameter checking for {inst_name} in model {model_name}") });
        return Err(());
    }
    Ok(pp)
}
