//! BSIM4.6.1 model and instance parameter names (`b4.c` tables, `b4mpar.c`/`b4par.c`
//! fields; generated).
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

use super::defs::{Inst, Model};

/// How the C code stores a parameter: real, integer (`iValue`) or string (VERSION).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ty {
    R,
    I,
    S,
}

/// Model parameter `name` (lower case) -> setter kind; None: not a BSIM4 4.6.1 model parameter.
pub fn set_model(m: &mut Model, name: &str, v: f64) -> Option<Ty> {
    match name {
        "cvchargemod" => {
            m.cvchargemod = v;
            m.cvchargemod_given = true;
            Some(Ty::I)
        }
        "capmod" => {
            m.capmod = v;
            m.capmod_given = true;
            Some(Ty::I)
        }
        "diomod" => {
            m.diomod = v;
            m.diomod_given = true;
            Some(Ty::I)
        }
        "rdsmod" => {
            m.rdsmod = v;
            m.rdsmod_given = true;
            Some(Ty::I)
        }
        "trnqsmod" => {
            m.trnqsmod = v;
            m.trnqsmod_given = true;
            Some(Ty::I)
        }
        "acnqsmod" => {
            m.acnqsmod = v;
            m.acnqsmod_given = true;
            Some(Ty::I)
        }
        "mobmod" => {
            m.mobmod = v;
            m.mobmod_given = true;
            Some(Ty::I)
        }
        "rbodymod" => {
            m.rbodymod = v;
            m.rbodymod_given = true;
            Some(Ty::I)
        }
        "rgatemod" => {
            m.rgatemod = v;
            m.rgatemod_given = true;
            Some(Ty::I)
        }
        "permod" => {
            m.permod = v;
            m.permod_given = true;
            Some(Ty::I)
        }
        "geomod" => {
            m.geomod = v;
            m.geomod_given = true;
            Some(Ty::I)
        }
        "fnoimod" => {
            m.fnoimod = v;
            m.fnoimod_given = true;
            Some(Ty::I)
        }
        "tnoimod" => {
            m.tnoimod = v;
            m.tnoimod_given = true;
            Some(Ty::I)
        }
        "mtrlmod" => {
            m.mtrlmod = v;
            m.mtrlmod_given = true;
            Some(Ty::I)
        }
        "igcmod" => {
            m.igcmod = v;
            m.igcmod_given = true;
            Some(Ty::I)
        }
        "igbmod" => {
            m.igbmod = v;
            m.igbmod_given = true;
            Some(Ty::I)
        }
        "tempmod" => {
            m.tempmod = v;
            m.tempmod_given = true;
            Some(Ty::I)
        }
        "paramchk" => {
            m.paramchk = v;
            m.paramchk_given = true;
            Some(Ty::I)
        }
        "binunit" => {
            m.binunit = v;
            m.binunit_given = true;
            Some(Ty::I)
        }
        "version" => Some(Ty::S),
        "eot" => {
            m.eot = v;
            m.eot_given = true;
            Some(Ty::R)
        }
        "vddeot" => {
            m.vddeot = v;
            m.vddeot_given = true;
            Some(Ty::R)
        }
        "ados" => {
            m.ados = v;
            m.ados_given = true;
            Some(Ty::R)
        }
        "bdos" => {
            m.bdos = v;
            m.bdos_given = true;
            Some(Ty::R)
        }
        "toxe" => {
            m.toxe = v;
            m.toxe_given = true;
            Some(Ty::R)
        }
        "toxp" => {
            m.toxp = v;
            m.toxp_given = true;
            Some(Ty::R)
        }
        "toxm" => {
            m.toxm = v;
            m.toxm_given = true;
            Some(Ty::R)
        }
        "toxref" => {
            m.toxref = v;
            m.toxref_given = true;
            Some(Ty::R)
        }
        "dtox" => {
            m.dtox = v;
            m.dtox_given = true;
            Some(Ty::R)
        }
        "epsrox" => {
            m.epsrox = v;
            m.epsrox_given = true;
            Some(Ty::R)
        }
        "cdsc" => {
            m.cdsc = v;
            m.cdsc_given = true;
            Some(Ty::R)
        }
        "cdscb" => {
            m.cdscb = v;
            m.cdscb_given = true;
            Some(Ty::R)
        }
        "cdscd" => {
            m.cdscd = v;
            m.cdscd_given = true;
            Some(Ty::R)
        }
        "cit" => {
            m.cit = v;
            m.cit_given = true;
            Some(Ty::R)
        }
        "nfactor" => {
            m.nfactor = v;
            m.nfactor_given = true;
            Some(Ty::R)
        }
        "xj" => {
            m.xj = v;
            m.xj_given = true;
            Some(Ty::R)
        }
        "vsat" => {
            m.vsat = v;
            m.vsat_given = true;
            Some(Ty::R)
        }
        "at" => {
            m.at = v;
            m.at_given = true;
            Some(Ty::R)
        }
        "a0" => {
            m.a0 = v;
            m.a0_given = true;
            Some(Ty::R)
        }
        "ags" => {
            m.ags = v;
            m.ags_given = true;
            Some(Ty::R)
        }
        "a1" => {
            m.a1 = v;
            m.a1_given = true;
            Some(Ty::R)
        }
        "a2" => {
            m.a2 = v;
            m.a2_given = true;
            Some(Ty::R)
        }
        "keta" => {
            m.keta = v;
            m.keta_given = true;
            Some(Ty::R)
        }
        "phig" => {
            m.phig = v;
            m.phig_given = true;
            Some(Ty::R)
        }
        "epsrgate" => {
            m.epsrgate = v;
            m.epsrgate_given = true;
            Some(Ty::R)
        }
        "easub" => {
            m.easub = v;
            m.easub_given = true;
            Some(Ty::R)
        }
        "epsrsub" => {
            m.epsrsub = v;
            m.epsrsub_given = true;
            Some(Ty::R)
        }
        "ni0sub" => {
            m.ni0sub = v;
            m.ni0sub_given = true;
            Some(Ty::R)
        }
        "bg0sub" => {
            m.bg0sub = v;
            m.bg0sub_given = true;
            Some(Ty::R)
        }
        "tbgasub" => {
            m.tbgasub = v;
            m.tbgasub_given = true;
            Some(Ty::R)
        }
        "tbgbsub" => {
            m.tbgbsub = v;
            m.tbgbsub_given = true;
            Some(Ty::R)
        }
        "nsub" => {
            m.nsub = v;
            m.nsub_given = true;
            Some(Ty::R)
        }
        "ndep" => {
            m.ndep = v;
            m.ndep_given = true;
            Some(Ty::R)
        }
        "nsd" => {
            m.nsd = v;
            m.nsd_given = true;
            Some(Ty::R)
        }
        "phin" => {
            m.phin = v;
            m.phin_given = true;
            Some(Ty::R)
        }
        "ngate" => {
            m.ngate = v;
            m.ngate_given = true;
            Some(Ty::R)
        }
        "gamma1" => {
            m.gamma1 = v;
            m.gamma1_given = true;
            Some(Ty::R)
        }
        "gamma2" => {
            m.gamma2 = v;
            m.gamma2_given = true;
            Some(Ty::R)
        }
        "vbx" => {
            m.vbx = v;
            m.vbx_given = true;
            Some(Ty::R)
        }
        "vbm" => {
            m.vbm = v;
            m.vbm_given = true;
            Some(Ty::R)
        }
        "xt" => {
            m.xt = v;
            m.xt_given = true;
            Some(Ty::R)
        }
        "k1" => {
            m.k1 = v;
            m.k1_given = true;
            Some(Ty::R)
        }
        "kt1" => {
            m.kt1 = v;
            m.kt1_given = true;
            Some(Ty::R)
        }
        "kt1l" => {
            m.kt1l = v;
            m.kt1l_given = true;
            Some(Ty::R)
        }
        "kt2" => {
            m.kt2 = v;
            m.kt2_given = true;
            Some(Ty::R)
        }
        "k2" => {
            m.k2 = v;
            m.k2_given = true;
            Some(Ty::R)
        }
        "k3" => {
            m.k3 = v;
            m.k3_given = true;
            Some(Ty::R)
        }
        "k3b" => {
            m.k3b = v;
            m.k3b_given = true;
            Some(Ty::R)
        }
        "w0" => {
            m.w0 = v;
            m.w0_given = true;
            Some(Ty::R)
        }
        "dvtp0" => {
            m.dvtp0 = v;
            m.dvtp0_given = true;
            Some(Ty::R)
        }
        "dvtp1" => {
            m.dvtp1 = v;
            m.dvtp1_given = true;
            Some(Ty::R)
        }
        "lpe0" => {
            m.lpe0 = v;
            m.lpe0_given = true;
            Some(Ty::R)
        }
        "lpeb" => {
            m.lpeb = v;
            m.lpeb_given = true;
            Some(Ty::R)
        }
        "dvt0" => {
            m.dvt0 = v;
            m.dvt0_given = true;
            Some(Ty::R)
        }
        "dvt1" => {
            m.dvt1 = v;
            m.dvt1_given = true;
            Some(Ty::R)
        }
        "dvt2" => {
            m.dvt2 = v;
            m.dvt2_given = true;
            Some(Ty::R)
        }
        "dvt0w" => {
            m.dvt0w = v;
            m.dvt0w_given = true;
            Some(Ty::R)
        }
        "dvt1w" => {
            m.dvt1w = v;
            m.dvt1w_given = true;
            Some(Ty::R)
        }
        "dvt2w" => {
            m.dvt2w = v;
            m.dvt2w_given = true;
            Some(Ty::R)
        }
        "drout" => {
            m.drout = v;
            m.drout_given = true;
            Some(Ty::R)
        }
        "dsub" => {
            m.dsub = v;
            m.dsub_given = true;
            Some(Ty::R)
        }
        "vth0" => {
            m.vth0 = v;
            m.vth0_given = true;
            Some(Ty::R)
        }
        "vtho" => {
            m.vth0 = v;
            m.vth0_given = true;
            Some(Ty::R)
        }
        "ua" => {
            m.ua = v;
            m.ua_given = true;
            Some(Ty::R)
        }
        "ua1" => {
            m.ua1 = v;
            m.ua1_given = true;
            Some(Ty::R)
        }
        "ub" => {
            m.ub = v;
            m.ub_given = true;
            Some(Ty::R)
        }
        "ub1" => {
            m.ub1 = v;
            m.ub1_given = true;
            Some(Ty::R)
        }
        "uc" => {
            m.uc = v;
            m.uc_given = true;
            Some(Ty::R)
        }
        "uc1" => {
            m.uc1 = v;
            m.uc1_given = true;
            Some(Ty::R)
        }
        "ud" => {
            m.ud = v;
            m.ud_given = true;
            Some(Ty::R)
        }
        "ud1" => {
            m.ud1 = v;
            m.ud1_given = true;
            Some(Ty::R)
        }
        "up" => {
            m.up = v;
            m.up_given = true;
            Some(Ty::R)
        }
        "lp" => {
            m.lp = v;
            m.lp_given = true;
            Some(Ty::R)
        }
        "u0" => {
            m.u0 = v;
            m.u0_given = true;
            Some(Ty::R)
        }
        "eu" => {
            m.eu = v;
            m.eu_given = true;
            Some(Ty::R)
        }
        "ute" => {
            m.ute = v;
            m.ute_given = true;
            Some(Ty::R)
        }
        "voff" => {
            m.voff = v;
            m.voff_given = true;
            Some(Ty::R)
        }
        "minv" => {
            m.minv = v;
            m.minv_given = true;
            Some(Ty::R)
        }
        "minvcv" => {
            m.minvcv = v;
            m.minvcv_given = true;
            Some(Ty::R)
        }
        "voffl" => {
            m.voffl = v;
            m.voffl_given = true;
            Some(Ty::R)
        }
        "voffcvl" => {
            m.voffcvl = v;
            m.voffcvl_given = true;
            Some(Ty::R)
        }
        "tnom" => {
            // b4mpar.c: `value->rValue + CONSTCtoK` (the card gives TNOM in Celsius)
            m.tnom = v + 273.15;
            m.tnom_given = true;
            Some(Ty::R)
        }
        "cgso" => {
            m.cgso = v;
            m.cgso_given = true;
            Some(Ty::R)
        }
        "cgdo" => {
            m.cgdo = v;
            m.cgdo_given = true;
            Some(Ty::R)
        }
        "cgbo" => {
            m.cgbo = v;
            m.cgbo_given = true;
            Some(Ty::R)
        }
        "xpart" => {
            m.xpart = v;
            m.xpart_given = true;
            Some(Ty::R)
        }
        "delta" => {
            m.delta = v;
            m.delta_given = true;
            Some(Ty::R)
        }
        "rsh" => {
            m.sheetresistance = v;
            m.sheetresistance_given = true;
            Some(Ty::R)
        }
        "rdsw" => {
            m.rdsw = v;
            m.rdsw_given = true;
            Some(Ty::R)
        }
        "rdswmin" => {
            m.rdswmin = v;
            m.rdswmin_given = true;
            Some(Ty::R)
        }
        "rsw" => {
            m.rsw = v;
            m.rsw_given = true;
            Some(Ty::R)
        }
        "rdw" => {
            m.rdw = v;
            m.rdw_given = true;
            Some(Ty::R)
        }
        "rdwmin" => {
            m.rdwmin = v;
            m.rdwmin_given = true;
            Some(Ty::R)
        }
        "rswmin" => {
            m.rswmin = v;
            m.rswmin_given = true;
            Some(Ty::R)
        }
        "prwg" => {
            m.prwg = v;
            m.prwg_given = true;
            Some(Ty::R)
        }
        "prwb" => {
            m.prwb = v;
            m.prwb_given = true;
            Some(Ty::R)
        }
        "prt" => {
            m.prt = v;
            m.prt_given = true;
            Some(Ty::R)
        }
        "eta0" => {
            m.eta0 = v;
            m.eta0_given = true;
            Some(Ty::R)
        }
        "etab" => {
            m.etab = v;
            m.etab_given = true;
            Some(Ty::R)
        }
        "pclm" => {
            m.pclm = v;
            m.pclm_given = true;
            Some(Ty::R)
        }
        "pdiblc1" => {
            m.pdibl1 = v;
            m.pdibl1_given = true;
            Some(Ty::R)
        }
        "pdiblc2" => {
            m.pdibl2 = v;
            m.pdibl2_given = true;
            Some(Ty::R)
        }
        "pdiblcb" => {
            m.pdiblb = v;
            m.pdiblb_given = true;
            Some(Ty::R)
        }
        "fprout" => {
            m.fprout = v;
            m.fprout_given = true;
            Some(Ty::R)
        }
        "pdits" => {
            m.pdits = v;
            m.pdits_given = true;
            Some(Ty::R)
        }
        "pditsl" => {
            m.pditsl = v;
            m.pditsl_given = true;
            Some(Ty::R)
        }
        "pditsd" => {
            m.pditsd = v;
            m.pditsd_given = true;
            Some(Ty::R)
        }
        "pscbe1" => {
            m.pscbe1 = v;
            m.pscbe1_given = true;
            Some(Ty::R)
        }
        "pscbe2" => {
            m.pscbe2 = v;
            m.pscbe2_given = true;
            Some(Ty::R)
        }
        "pvag" => {
            m.pvag = v;
            m.pvag_given = true;
            Some(Ty::R)
        }
        "jss" => {
            m.sjctsatcurdensity = v;
            m.sjctsatcurdensity_given = true;
            Some(Ty::R)
        }
        "jsws" => {
            m.sjctsidewallsatcurdensity = v;
            m.sjctsidewallsatcurdensity_given = true;
            Some(Ty::R)
        }
        "jswgs" => {
            m.sjctgatesidewallsatcurdensity = v;
            m.sjctgatesidewallsatcurdensity_given = true;
            Some(Ty::R)
        }
        "pbs" => {
            m.sbulkjctpotential = v;
            m.sbulkjctpotential_given = true;
            Some(Ty::R)
        }
        "njs" => {
            m.sjctemissioncoeff = v;
            m.sjctemissioncoeff_given = true;
            Some(Ty::R)
        }
        "xtis" => {
            m.sjcttempexponent = v;
            m.sjcttempexponent_given = true;
            Some(Ty::R)
        }
        "mjs" => {
            m.sbulkjctbotgradingcoeff = v;
            m.sbulkjctbotgradingcoeff_given = true;
            Some(Ty::R)
        }
        "pbsws" => {
            m.ssidewalljctpotential = v;
            m.ssidewalljctpotential_given = true;
            Some(Ty::R)
        }
        "mjsws" => {
            m.sbulkjctsidegradingcoeff = v;
            m.sbulkjctsidegradingcoeff_given = true;
            Some(Ty::R)
        }
        "pbswgs" => {
            m.sgatesidewalljctpotential = v;
            m.sgatesidewalljctpotential_given = true;
            Some(Ty::R)
        }
        "mjswgs" => {
            m.sbulkjctgatesidegradingcoeff = v;
            m.sbulkjctgatesidegradingcoeff_given = true;
            Some(Ty::R)
        }
        "cjs" => {
            m.sunitareajctcap = v;
            m.sunitareajctcap_given = true;
            Some(Ty::R)
        }
        "cjsws" => {
            m.sunitlengthsidewalljctcap = v;
            m.sunitlengthsidewalljctcap_given = true;
            Some(Ty::R)
        }
        "cjswgs" => {
            m.sunitlengthgatesidewalljctcap = v;
            m.sunitlengthgatesidewalljctcap_given = true;
            Some(Ty::R)
        }
        "jsd" => {
            m.djctsatcurdensity = v;
            m.djctsatcurdensity_given = true;
            Some(Ty::R)
        }
        "jswd" => {
            m.djctsidewallsatcurdensity = v;
            m.djctsidewallsatcurdensity_given = true;
            Some(Ty::R)
        }
        "jswgd" => {
            m.djctgatesidewallsatcurdensity = v;
            m.djctgatesidewallsatcurdensity_given = true;
            Some(Ty::R)
        }
        "pbd" => {
            m.dbulkjctpotential = v;
            m.dbulkjctpotential_given = true;
            Some(Ty::R)
        }
        "njd" => {
            m.djctemissioncoeff = v;
            m.djctemissioncoeff_given = true;
            Some(Ty::R)
        }
        "xtid" => {
            m.djcttempexponent = v;
            m.djcttempexponent_given = true;
            Some(Ty::R)
        }
        "mjd" => {
            m.dbulkjctbotgradingcoeff = v;
            m.dbulkjctbotgradingcoeff_given = true;
            Some(Ty::R)
        }
        "pbswd" => {
            m.dsidewalljctpotential = v;
            m.dsidewalljctpotential_given = true;
            Some(Ty::R)
        }
        "mjswd" => {
            m.dbulkjctsidegradingcoeff = v;
            m.dbulkjctsidegradingcoeff_given = true;
            Some(Ty::R)
        }
        "pbswgd" => {
            m.dgatesidewalljctpotential = v;
            m.dgatesidewalljctpotential_given = true;
            Some(Ty::R)
        }
        "mjswgd" => {
            m.dbulkjctgatesidegradingcoeff = v;
            m.dbulkjctgatesidegradingcoeff_given = true;
            Some(Ty::R)
        }
        "cjd" => {
            m.dunitareajctcap = v;
            m.dunitareajctcap_given = true;
            Some(Ty::R)
        }
        "cjswd" => {
            m.dunitlengthsidewalljctcap = v;
            m.dunitlengthsidewalljctcap_given = true;
            Some(Ty::R)
        }
        "cjswgd" => {
            m.dunitlengthgatesidewalljctcap = v;
            m.dunitlengthgatesidewalljctcap_given = true;
            Some(Ty::R)
        }
        "vfbcv" => {
            m.vfbcv = v;
            m.vfbcv_given = true;
            Some(Ty::R)
        }
        "vfb" => {
            m.vfb = v;
            m.vfb_given = true;
            Some(Ty::R)
        }
        "tpb" => {
            m.tpb = v;
            m.tpb_given = true;
            Some(Ty::R)
        }
        "tcj" => {
            m.tcj = v;
            m.tcj_given = true;
            Some(Ty::R)
        }
        "tpbsw" => {
            m.tpbsw = v;
            m.tpbsw_given = true;
            Some(Ty::R)
        }
        "tcjsw" => {
            m.tcjsw = v;
            m.tcjsw_given = true;
            Some(Ty::R)
        }
        "tpbswg" => {
            m.tpbswg = v;
            m.tpbswg_given = true;
            Some(Ty::R)
        }
        "tcjswg" => {
            m.tcjswg = v;
            m.tcjswg_given = true;
            Some(Ty::R)
        }
        "acde" => {
            m.acde = v;
            m.acde_given = true;
            Some(Ty::R)
        }
        "moin" => {
            m.moin = v;
            m.moin_given = true;
            Some(Ty::R)
        }
        "noff" => {
            m.noff = v;
            m.noff_given = true;
            Some(Ty::R)
        }
        "voffcv" => {
            m.voffcv = v;
            m.voffcv_given = true;
            Some(Ty::R)
        }
        "dmcg" => {
            m.dmcg = v;
            m.dmcg_given = true;
            Some(Ty::R)
        }
        "dmci" => {
            m.dmci = v;
            m.dmci_given = true;
            Some(Ty::R)
        }
        "dmdg" => {
            m.dmdg = v;
            m.dmdg_given = true;
            Some(Ty::R)
        }
        "dmcgt" => {
            m.dmcgt = v;
            m.dmcgt_given = true;
            Some(Ty::R)
        }
        "xgw" => {
            m.xgw = v;
            m.xgw_given = true;
            Some(Ty::R)
        }
        "xgl" => {
            m.xgl = v;
            m.xgl_given = true;
            Some(Ty::R)
        }
        "rshg" => {
            m.rshg = v;
            m.rshg_given = true;
            Some(Ty::R)
        }
        "ngcon" => {
            m.ngcon = v;
            m.ngcon_given = true;
            Some(Ty::R)
        }
        "xrcrg1" => {
            m.xrcrg1 = v;
            m.xrcrg1_given = true;
            Some(Ty::R)
        }
        "xrcrg2" => {
            m.xrcrg2 = v;
            m.xrcrg2_given = true;
            Some(Ty::R)
        }
        "lambda" => {
            m.lambda = v;
            m.lambda_given = true;
            Some(Ty::R)
        }
        "vtl" => {
            m.vtl = v;
            m.vtl_given = true;
            Some(Ty::R)
        }
        "lc" => {
            m.lc = v;
            m.lc_given = true;
            Some(Ty::R)
        }
        "xn" => {
            m.xn = v;
            m.xn_given = true;
            Some(Ty::R)
        }
        "vfbsdoff" => {
            m.vfbsdoff = v;
            m.vfbsdoff_given = true;
            Some(Ty::R)
        }
        "tvfbsdoff" => {
            m.tvfbsdoff = v;
            m.tvfbsdoff_given = true;
            Some(Ty::R)
        }
        "tvoff" => {
            m.tvoff = v;
            m.tvoff_given = true;
            Some(Ty::R)
        }
        "lintnoi" => {
            m.lintnoi = v;
            m.lintnoi_given = true;
            Some(Ty::R)
        }
        "lint" => {
            m.lint = v;
            m.lint_given = true;
            Some(Ty::R)
        }
        "ll" => {
            m.ll = v;
            m.ll_given = true;
            Some(Ty::R)
        }
        "llc" => {
            m.llc = v;
            m.llc_given = true;
            Some(Ty::R)
        }
        "lln" => {
            m.lln = v;
            m.lln_given = true;
            Some(Ty::R)
        }
        "lw" => {
            m.lw = v;
            m.lw_given = true;
            Some(Ty::R)
        }
        "lwc" => {
            m.lwc = v;
            m.lwc_given = true;
            Some(Ty::R)
        }
        "lwn" => {
            m.lwn = v;
            m.lwn_given = true;
            Some(Ty::R)
        }
        "lwl" => {
            m.lwl = v;
            m.lwl_given = true;
            Some(Ty::R)
        }
        "lwlc" => {
            m.lwlc = v;
            m.lwlc_given = true;
            Some(Ty::R)
        }
        "lmin" => {
            m.lmin = v;
            m.lmin_given = true;
            Some(Ty::R)
        }
        "lmax" => {
            m.lmax = v;
            m.lmax_given = true;
            Some(Ty::R)
        }
        "wr" => {
            m.wr = v;
            m.wr_given = true;
            Some(Ty::R)
        }
        "wint" => {
            m.wint = v;
            m.wint_given = true;
            Some(Ty::R)
        }
        "dwg" => {
            m.dwg = v;
            m.dwg_given = true;
            Some(Ty::R)
        }
        "dwb" => {
            m.dwb = v;
            m.dwb_given = true;
            Some(Ty::R)
        }
        "wl" => {
            m.wl = v;
            m.wl_given = true;
            Some(Ty::R)
        }
        "wlc" => {
            m.wlc = v;
            m.wlc_given = true;
            Some(Ty::R)
        }
        "wln" => {
            m.wln = v;
            m.wln_given = true;
            Some(Ty::R)
        }
        "ww" => {
            m.ww = v;
            m.ww_given = true;
            Some(Ty::R)
        }
        "wwc" => {
            m.wwc = v;
            m.wwc_given = true;
            Some(Ty::R)
        }
        "wwn" => {
            m.wwn = v;
            m.wwn_given = true;
            Some(Ty::R)
        }
        "wwl" => {
            m.wwl = v;
            m.wwl_given = true;
            Some(Ty::R)
        }
        "wwlc" => {
            m.wwlc = v;
            m.wwlc_given = true;
            Some(Ty::R)
        }
        "wmin" => {
            m.wmin = v;
            m.wmin_given = true;
            Some(Ty::R)
        }
        "wmax" => {
            m.wmax = v;
            m.wmax_given = true;
            Some(Ty::R)
        }
        "b0" => {
            m.b0 = v;
            m.b0_given = true;
            Some(Ty::R)
        }
        "b1" => {
            m.b1 = v;
            m.b1_given = true;
            Some(Ty::R)
        }
        "cgsl" => {
            m.cgsl = v;
            m.cgsl_given = true;
            Some(Ty::R)
        }
        "cgdl" => {
            m.cgdl = v;
            m.cgdl_given = true;
            Some(Ty::R)
        }
        "ckappas" => {
            m.ckappas = v;
            m.ckappas_given = true;
            Some(Ty::R)
        }
        "ckappad" => {
            m.ckappad = v;
            m.ckappad_given = true;
            Some(Ty::R)
        }
        "cf" => {
            m.cf = v;
            m.cf_given = true;
            Some(Ty::R)
        }
        "clc" => {
            m.clc = v;
            m.clc_given = true;
            Some(Ty::R)
        }
        "cle" => {
            m.cle = v;
            m.cle_given = true;
            Some(Ty::R)
        }
        "dwc" => {
            m.dwc = v;
            m.dwc_given = true;
            Some(Ty::R)
        }
        "dlc" => {
            m.dlc = v;
            m.dlc_given = true;
            Some(Ty::R)
        }
        "xw" => {
            m.xw = v;
            m.xw_given = true;
            Some(Ty::R)
        }
        "xl" => {
            m.xl = v;
            m.xl_given = true;
            Some(Ty::R)
        }
        "dlcig" => {
            m.dlcig = v;
            m.dlcig_given = true;
            Some(Ty::R)
        }
        "dlcigd" => {
            m.dlcigd = v;
            m.dlcigd_given = true;
            Some(Ty::R)
        }
        "dwj" => {
            m.dwj = v;
            m.dwj_given = true;
            Some(Ty::R)
        }
        "alpha0" => {
            m.alpha0 = v;
            m.alpha0_given = true;
            Some(Ty::R)
        }
        "alpha1" => {
            m.alpha1 = v;
            m.alpha1_given = true;
            Some(Ty::R)
        }
        "beta0" => {
            m.beta0 = v;
            m.beta0_given = true;
            Some(Ty::R)
        }
        "agidl" => {
            m.agidl = v;
            m.agidl_given = true;
            Some(Ty::R)
        }
        "bgidl" => {
            m.bgidl = v;
            m.bgidl_given = true;
            Some(Ty::R)
        }
        "cgidl" => {
            m.cgidl = v;
            m.cgidl_given = true;
            Some(Ty::R)
        }
        "egidl" => {
            m.egidl = v;
            m.egidl_given = true;
            Some(Ty::R)
        }
        "agisl" => {
            m.agisl = v;
            m.agisl_given = true;
            Some(Ty::R)
        }
        "bgisl" => {
            m.bgisl = v;
            m.bgisl_given = true;
            Some(Ty::R)
        }
        "cgisl" => {
            m.cgisl = v;
            m.cgisl_given = true;
            Some(Ty::R)
        }
        "egisl" => {
            m.egisl = v;
            m.egisl_given = true;
            Some(Ty::R)
        }
        "aigc" => {
            m.aigc = v;
            m.aigc_given = true;
            Some(Ty::R)
        }
        "bigc" => {
            m.bigc = v;
            m.bigc_given = true;
            Some(Ty::R)
        }
        "cigc" => {
            m.cigc = v;
            m.cigc_given = true;
            Some(Ty::R)
        }
        "aigsd" => {
            m.aigsd = v;
            m.aigsd_given = true;
            Some(Ty::R)
        }
        "bigsd" => {
            m.bigsd = v;
            m.bigsd_given = true;
            Some(Ty::R)
        }
        "cigsd" => {
            m.cigsd = v;
            m.cigsd_given = true;
            Some(Ty::R)
        }
        "aigs" => {
            m.aigs = v;
            m.aigs_given = true;
            Some(Ty::R)
        }
        "bigs" => {
            m.bigs = v;
            m.bigs_given = true;
            Some(Ty::R)
        }
        "cigs" => {
            m.cigs = v;
            m.cigs_given = true;
            Some(Ty::R)
        }
        "aigd" => {
            m.aigd = v;
            m.aigd_given = true;
            Some(Ty::R)
        }
        "bigd" => {
            m.bigd = v;
            m.bigd_given = true;
            Some(Ty::R)
        }
        "cigd" => {
            m.cigd = v;
            m.cigd_given = true;
            Some(Ty::R)
        }
        "aigbacc" => {
            m.aigbacc = v;
            m.aigbacc_given = true;
            Some(Ty::R)
        }
        "bigbacc" => {
            m.bigbacc = v;
            m.bigbacc_given = true;
            Some(Ty::R)
        }
        "cigbacc" => {
            m.cigbacc = v;
            m.cigbacc_given = true;
            Some(Ty::R)
        }
        "aigbinv" => {
            m.aigbinv = v;
            m.aigbinv_given = true;
            Some(Ty::R)
        }
        "bigbinv" => {
            m.bigbinv = v;
            m.bigbinv_given = true;
            Some(Ty::R)
        }
        "cigbinv" => {
            m.cigbinv = v;
            m.cigbinv_given = true;
            Some(Ty::R)
        }
        "nigc" => {
            m.nigc = v;
            m.nigc_given = true;
            Some(Ty::R)
        }
        "nigbinv" => {
            m.nigbinv = v;
            m.nigbinv_given = true;
            Some(Ty::R)
        }
        "nigbacc" => {
            m.nigbacc = v;
            m.nigbacc_given = true;
            Some(Ty::R)
        }
        "ntox" => {
            m.ntox = v;
            m.ntox_given = true;
            Some(Ty::R)
        }
        "eigbinv" => {
            m.eigbinv = v;
            m.eigbinv_given = true;
            Some(Ty::R)
        }
        "pigcd" => {
            m.pigcd = v;
            m.pigcd_given = true;
            Some(Ty::R)
        }
        "poxedge" => {
            m.poxedge = v;
            m.poxedge_given = true;
            Some(Ty::R)
        }
        "ijthdfwd" => {
            m.ijthdfwd = v;
            m.ijthdfwd_given = true;
            Some(Ty::R)
        }
        "ijthsfwd" => {
            m.ijthsfwd = v;
            m.ijthsfwd_given = true;
            Some(Ty::R)
        }
        "ijthdrev" => {
            m.ijthdrev = v;
            m.ijthdrev_given = true;
            Some(Ty::R)
        }
        "ijthsrev" => {
            m.ijthsrev = v;
            m.ijthsrev_given = true;
            Some(Ty::R)
        }
        "xjbvd" => {
            m.xjbvd = v;
            m.xjbvd_given = true;
            Some(Ty::R)
        }
        "xjbvs" => {
            m.xjbvs = v;
            m.xjbvs_given = true;
            Some(Ty::R)
        }
        "bvd" => {
            m.bvd = v;
            m.bvd_given = true;
            Some(Ty::R)
        }
        "bvs" => {
            m.bvs = v;
            m.bvs_given = true;
            Some(Ty::R)
        }
        "jtss" => {
            m.jtss = v;
            m.jtss_given = true;
            Some(Ty::R)
        }
        "jtsd" => {
            m.jtsd = v;
            m.jtsd_given = true;
            Some(Ty::R)
        }
        "jtssws" => {
            m.jtssws = v;
            m.jtssws_given = true;
            Some(Ty::R)
        }
        "jtsswd" => {
            m.jtsswd = v;
            m.jtsswd_given = true;
            Some(Ty::R)
        }
        "jtsswgs" => {
            m.jtsswgs = v;
            m.jtsswgs_given = true;
            Some(Ty::R)
        }
        "jtsswgd" => {
            m.jtsswgd = v;
            m.jtsswgd_given = true;
            Some(Ty::R)
        }
        "njts" => {
            m.njts = v;
            m.njts_given = true;
            Some(Ty::R)
        }
        "njtssw" => {
            m.njtssw = v;
            m.njtssw_given = true;
            Some(Ty::R)
        }
        "njtsswg" => {
            m.njtsswg = v;
            m.njtsswg_given = true;
            Some(Ty::R)
        }
        "njtsd" => {
            m.njtsd = v;
            m.njtsd_given = true;
            Some(Ty::R)
        }
        "njtsswd" => {
            m.njtsswd = v;
            m.njtsswd_given = true;
            Some(Ty::R)
        }
        "njtsswgd" => {
            m.njtsswgd = v;
            m.njtsswgd_given = true;
            Some(Ty::R)
        }
        "xtss" => {
            m.xtss = v;
            m.xtss_given = true;
            Some(Ty::R)
        }
        "xtsd" => {
            m.xtsd = v;
            m.xtsd_given = true;
            Some(Ty::R)
        }
        "xtssws" => {
            m.xtssws = v;
            m.xtssws_given = true;
            Some(Ty::R)
        }
        "xtsswd" => {
            m.xtsswd = v;
            m.xtsswd_given = true;
            Some(Ty::R)
        }
        "xtsswgs" => {
            m.xtsswgs = v;
            m.xtsswgs_given = true;
            Some(Ty::R)
        }
        "xtsswgd" => {
            m.xtsswgd = v;
            m.xtsswgd_given = true;
            Some(Ty::R)
        }
        "tnjts" => {
            m.tnjts = v;
            m.tnjts_given = true;
            Some(Ty::R)
        }
        "tnjtssw" => {
            m.tnjtssw = v;
            m.tnjtssw_given = true;
            Some(Ty::R)
        }
        "tnjtsswg" => {
            m.tnjtsswg = v;
            m.tnjtsswg_given = true;
            Some(Ty::R)
        }
        "tnjtsd" => {
            m.tnjtsd = v;
            m.tnjtsd_given = true;
            Some(Ty::R)
        }
        "tnjtsswd" => {
            m.tnjtsswd = v;
            m.tnjtsswd_given = true;
            Some(Ty::R)
        }
        "tnjtsswgd" => {
            m.tnjtsswgd = v;
            m.tnjtsswgd_given = true;
            Some(Ty::R)
        }
        "vtss" => {
            m.vtss = v;
            m.vtss_given = true;
            Some(Ty::R)
        }
        "vtsd" => {
            m.vtsd = v;
            m.vtsd_given = true;
            Some(Ty::R)
        }
        "vtssws" => {
            m.vtssws = v;
            m.vtssws_given = true;
            Some(Ty::R)
        }
        "vtsswd" => {
            m.vtsswd = v;
            m.vtsswd_given = true;
            Some(Ty::R)
        }
        "vtsswgs" => {
            m.vtsswgs = v;
            m.vtsswgs_given = true;
            Some(Ty::R)
        }
        "vtsswgd" => {
            m.vtsswgd = v;
            m.vtsswgd_given = true;
            Some(Ty::R)
        }
        "gbmin" => {
            m.gbmin = v;
            m.gbmin_given = true;
            Some(Ty::R)
        }
        "rbdb" => {
            m.rbdb = v;
            m.rbdb_given = true;
            Some(Ty::R)
        }
        "rbpb" => {
            m.rbpb = v;
            m.rbpb_given = true;
            Some(Ty::R)
        }
        "rbsb" => {
            m.rbsb = v;
            m.rbsb_given = true;
            Some(Ty::R)
        }
        "rbps" => {
            m.rbps = v;
            m.rbps_given = true;
            Some(Ty::R)
        }
        "rbpd" => {
            m.rbpd = v;
            m.rbpd_given = true;
            Some(Ty::R)
        }
        "rbps0" => {
            m.rbps0 = v;
            m.rbps0_given = true;
            Some(Ty::R)
        }
        "rbpsl" => {
            m.rbpsl = v;
            m.rbpsl_given = true;
            Some(Ty::R)
        }
        "rbpsw" => {
            m.rbpsw = v;
            m.rbpsw_given = true;
            Some(Ty::R)
        }
        "rbpsnf" => {
            m.rbpsnf = v;
            m.rbpsnf_given = true;
            Some(Ty::R)
        }
        "rbpd0" => {
            m.rbpd0 = v;
            m.rbpd0_given = true;
            Some(Ty::R)
        }
        "rbpdl" => {
            m.rbpdl = v;
            m.rbpdl_given = true;
            Some(Ty::R)
        }
        "rbpdw" => {
            m.rbpdw = v;
            m.rbpdw_given = true;
            Some(Ty::R)
        }
        "rbpdnf" => {
            m.rbpdnf = v;
            m.rbpdnf_given = true;
            Some(Ty::R)
        }
        "rbpbx0" => {
            m.rbpbx0 = v;
            m.rbpbx0_given = true;
            Some(Ty::R)
        }
        "rbpbxl" => {
            m.rbpbxl = v;
            m.rbpbxl_given = true;
            Some(Ty::R)
        }
        "rbpbxw" => {
            m.rbpbxw = v;
            m.rbpbxw_given = true;
            Some(Ty::R)
        }
        "rbpbxnf" => {
            m.rbpbxnf = v;
            m.rbpbxnf_given = true;
            Some(Ty::R)
        }
        "rbpby0" => {
            m.rbpby0 = v;
            m.rbpby0_given = true;
            Some(Ty::R)
        }
        "rbpbyl" => {
            m.rbpbyl = v;
            m.rbpbyl_given = true;
            Some(Ty::R)
        }
        "rbpbyw" => {
            m.rbpbyw = v;
            m.rbpbyw_given = true;
            Some(Ty::R)
        }
        "rbpbynf" => {
            m.rbpbynf = v;
            m.rbpbynf_given = true;
            Some(Ty::R)
        }
        "rbsbx0" => {
            m.rbsbx0 = v;
            m.rbsbx0_given = true;
            Some(Ty::R)
        }
        "rbsby0" => {
            m.rbsby0 = v;
            m.rbsby0_given = true;
            Some(Ty::R)
        }
        "rbdbx0" => {
            m.rbdbx0 = v;
            m.rbdbx0_given = true;
            Some(Ty::R)
        }
        "rbdby0" => {
            m.rbdby0 = v;
            m.rbdby0_given = true;
            Some(Ty::R)
        }
        "rbsdbxl" => {
            m.rbsdbxl = v;
            m.rbsdbxl_given = true;
            Some(Ty::R)
        }
        "rbsdbxw" => {
            m.rbsdbxw = v;
            m.rbsdbxw_given = true;
            Some(Ty::R)
        }
        "rbsdbxnf" => {
            m.rbsdbxnf = v;
            m.rbsdbxnf_given = true;
            Some(Ty::R)
        }
        "rbsdbyl" => {
            m.rbsdbyl = v;
            m.rbsdbyl_given = true;
            Some(Ty::R)
        }
        "rbsdbyw" => {
            m.rbsdbyw = v;
            m.rbsdbyw_given = true;
            Some(Ty::R)
        }
        "rbsdbynf" => {
            m.rbsdbynf = v;
            m.rbsdbynf_given = true;
            Some(Ty::R)
        }
        "lcdsc" => {
            m.lcdsc = v;
            m.lcdsc_given = true;
            Some(Ty::R)
        }
        "lcdscb" => {
            m.lcdscb = v;
            m.lcdscb_given = true;
            Some(Ty::R)
        }
        "lcdscd" => {
            m.lcdscd = v;
            m.lcdscd_given = true;
            Some(Ty::R)
        }
        "lcit" => {
            m.lcit = v;
            m.lcit_given = true;
            Some(Ty::R)
        }
        "lnfactor" => {
            m.lnfactor = v;
            m.lnfactor_given = true;
            Some(Ty::R)
        }
        "lxj" => {
            m.lxj = v;
            m.lxj_given = true;
            Some(Ty::R)
        }
        "lvsat" => {
            m.lvsat = v;
            m.lvsat_given = true;
            Some(Ty::R)
        }
        "lat" => {
            m.lat = v;
            m.lat_given = true;
            Some(Ty::R)
        }
        "la0" => {
            m.la0 = v;
            m.la0_given = true;
            Some(Ty::R)
        }
        "lags" => {
            m.lags = v;
            m.lags_given = true;
            Some(Ty::R)
        }
        "la1" => {
            m.la1 = v;
            m.la1_given = true;
            Some(Ty::R)
        }
        "la2" => {
            m.la2 = v;
            m.la2_given = true;
            Some(Ty::R)
        }
        "lketa" => {
            m.lketa = v;
            m.lketa_given = true;
            Some(Ty::R)
        }
        "lnsub" => {
            m.lnsub = v;
            m.lnsub_given = true;
            Some(Ty::R)
        }
        "lndep" => {
            m.lndep = v;
            m.lndep_given = true;
            Some(Ty::R)
        }
        "lnsd" => {
            m.lnsd = v;
            m.lnsd_given = true;
            Some(Ty::R)
        }
        "lphin" => {
            m.lphin = v;
            m.lphin_given = true;
            Some(Ty::R)
        }
        "lngate" => {
            m.lngate = v;
            m.lngate_given = true;
            Some(Ty::R)
        }
        "lgamma1" => {
            m.lgamma1 = v;
            m.lgamma1_given = true;
            Some(Ty::R)
        }
        "lgamma2" => {
            m.lgamma2 = v;
            m.lgamma2_given = true;
            Some(Ty::R)
        }
        "lvbx" => {
            m.lvbx = v;
            m.lvbx_given = true;
            Some(Ty::R)
        }
        "lvbm" => {
            m.lvbm = v;
            m.lvbm_given = true;
            Some(Ty::R)
        }
        "lxt" => {
            m.lxt = v;
            m.lxt_given = true;
            Some(Ty::R)
        }
        "lk1" => {
            m.lk1 = v;
            m.lk1_given = true;
            Some(Ty::R)
        }
        "lkt1" => {
            m.lkt1 = v;
            m.lkt1_given = true;
            Some(Ty::R)
        }
        "lkt1l" => {
            m.lkt1l = v;
            m.lkt1l_given = true;
            Some(Ty::R)
        }
        "lkt2" => {
            m.lkt2 = v;
            m.lkt2_given = true;
            Some(Ty::R)
        }
        "lk2" => {
            m.lk2 = v;
            m.lk2_given = true;
            Some(Ty::R)
        }
        "lk3" => {
            m.lk3 = v;
            m.lk3_given = true;
            Some(Ty::R)
        }
        "lk3b" => {
            m.lk3b = v;
            m.lk3b_given = true;
            Some(Ty::R)
        }
        "lw0" => {
            m.lw0 = v;
            m.lw0_given = true;
            Some(Ty::R)
        }
        "ldvtp0" => {
            m.ldvtp0 = v;
            m.ldvtp0_given = true;
            Some(Ty::R)
        }
        "ldvtp1" => {
            m.ldvtp1 = v;
            m.ldvtp1_given = true;
            Some(Ty::R)
        }
        "llpe0" => {
            m.llpe0 = v;
            m.llpe0_given = true;
            Some(Ty::R)
        }
        "llpeb" => {
            m.llpeb = v;
            m.llpeb_given = true;
            Some(Ty::R)
        }
        "ldvt0" => {
            m.ldvt0 = v;
            m.ldvt0_given = true;
            Some(Ty::R)
        }
        "ldvt1" => {
            m.ldvt1 = v;
            m.ldvt1_given = true;
            Some(Ty::R)
        }
        "ldvt2" => {
            m.ldvt2 = v;
            m.ldvt2_given = true;
            Some(Ty::R)
        }
        "ldvt0w" => {
            m.ldvt0w = v;
            m.ldvt0w_given = true;
            Some(Ty::R)
        }
        "ldvt1w" => {
            m.ldvt1w = v;
            m.ldvt1w_given = true;
            Some(Ty::R)
        }
        "ldvt2w" => {
            m.ldvt2w = v;
            m.ldvt2w_given = true;
            Some(Ty::R)
        }
        "ldrout" => {
            m.ldrout = v;
            m.ldrout_given = true;
            Some(Ty::R)
        }
        "ldsub" => {
            m.ldsub = v;
            m.ldsub_given = true;
            Some(Ty::R)
        }
        "lvth0" => {
            m.lvth0 = v;
            m.lvth0_given = true;
            Some(Ty::R)
        }
        "lvtho" => {
            m.lvth0 = v;
            m.lvth0_given = true;
            Some(Ty::R)
        }
        "lua" => {
            m.lua = v;
            m.lua_given = true;
            Some(Ty::R)
        }
        "lua1" => {
            m.lua1 = v;
            m.lua1_given = true;
            Some(Ty::R)
        }
        "lub" => {
            m.lub = v;
            m.lub_given = true;
            Some(Ty::R)
        }
        "lub1" => {
            m.lub1 = v;
            m.lub1_given = true;
            Some(Ty::R)
        }
        "luc" => {
            m.luc = v;
            m.luc_given = true;
            Some(Ty::R)
        }
        "luc1" => {
            m.luc1 = v;
            m.luc1_given = true;
            Some(Ty::R)
        }
        "lud" => {
            m.lud = v;
            m.lud_given = true;
            Some(Ty::R)
        }
        "lud1" => {
            m.lud1 = v;
            m.lud1_given = true;
            Some(Ty::R)
        }
        "lup" => {
            m.lup = v;
            m.lup_given = true;
            Some(Ty::R)
        }
        "llp" => {
            m.llp = v;
            m.llp_given = true;
            Some(Ty::R)
        }
        "lu0" => {
            m.lu0 = v;
            m.lu0_given = true;
            Some(Ty::R)
        }
        "lute" => {
            m.lute = v;
            m.lute_given = true;
            Some(Ty::R)
        }
        "lvoff" => {
            m.lvoff = v;
            m.lvoff_given = true;
            Some(Ty::R)
        }
        "lminv" => {
            m.lminv = v;
            m.lminv_given = true;
            Some(Ty::R)
        }
        "lminvcv" => {
            m.lminvcv = v;
            m.lminvcv_given = true;
            Some(Ty::R)
        }
        "ldelta" => {
            m.ldelta = v;
            m.ldelta_given = true;
            Some(Ty::R)
        }
        "lrdsw" => {
            m.lrdsw = v;
            m.lrdsw_given = true;
            Some(Ty::R)
        }
        "lrsw" => {
            m.lrsw = v;
            m.lrsw_given = true;
            Some(Ty::R)
        }
        "lrdw" => {
            m.lrdw = v;
            m.lrdw_given = true;
            Some(Ty::R)
        }
        "lprwg" => {
            m.lprwg = v;
            m.lprwg_given = true;
            Some(Ty::R)
        }
        "lprwb" => {
            m.lprwb = v;
            m.lprwb_given = true;
            Some(Ty::R)
        }
        "lprt" => {
            m.lprt = v;
            m.lprt_given = true;
            Some(Ty::R)
        }
        "leta0" => {
            m.leta0 = v;
            m.leta0_given = true;
            Some(Ty::R)
        }
        "letab" => {
            m.letab = v;
            m.letab_given = true;
            Some(Ty::R)
        }
        "lpclm" => {
            m.lpclm = v;
            m.lpclm_given = true;
            Some(Ty::R)
        }
        "lpdiblc1" => {
            m.lpdibl1 = v;
            m.lpdibl1_given = true;
            Some(Ty::R)
        }
        "lpdiblc2" => {
            m.lpdibl2 = v;
            m.lpdibl2_given = true;
            Some(Ty::R)
        }
        "lpdiblcb" => {
            m.lpdiblb = v;
            m.lpdiblb_given = true;
            Some(Ty::R)
        }
        "lfprout" => {
            m.lfprout = v;
            m.lfprout_given = true;
            Some(Ty::R)
        }
        "lpdits" => {
            m.lpdits = v;
            m.lpdits_given = true;
            Some(Ty::R)
        }
        "lpditsd" => {
            m.lpditsd = v;
            m.lpditsd_given = true;
            Some(Ty::R)
        }
        "lpscbe1" => {
            m.lpscbe1 = v;
            m.lpscbe1_given = true;
            Some(Ty::R)
        }
        "lpscbe2" => {
            m.lpscbe2 = v;
            m.lpscbe2_given = true;
            Some(Ty::R)
        }
        "lpvag" => {
            m.lpvag = v;
            m.lpvag_given = true;
            Some(Ty::R)
        }
        "lwr" => {
            m.lwr = v;
            m.lwr_given = true;
            Some(Ty::R)
        }
        "ldwg" => {
            m.ldwg = v;
            m.ldwg_given = true;
            Some(Ty::R)
        }
        "ldwb" => {
            m.ldwb = v;
            m.ldwb_given = true;
            Some(Ty::R)
        }
        "lb0" => {
            m.lb0 = v;
            m.lb0_given = true;
            Some(Ty::R)
        }
        "lb1" => {
            m.lb1 = v;
            m.lb1_given = true;
            Some(Ty::R)
        }
        "lcgsl" => {
            m.lcgsl = v;
            m.lcgsl_given = true;
            Some(Ty::R)
        }
        "lcgdl" => {
            m.lcgdl = v;
            m.lcgdl_given = true;
            Some(Ty::R)
        }
        "lckappas" => {
            m.lckappas = v;
            m.lckappas_given = true;
            Some(Ty::R)
        }
        "lckappad" => {
            m.lckappad = v;
            m.lckappad_given = true;
            Some(Ty::R)
        }
        "lcf" => {
            m.lcf = v;
            m.lcf_given = true;
            Some(Ty::R)
        }
        "lclc" => {
            m.lclc = v;
            m.lclc_given = true;
            Some(Ty::R)
        }
        "lcle" => {
            m.lcle = v;
            m.lcle_given = true;
            Some(Ty::R)
        }
        "lalpha0" => {
            m.lalpha0 = v;
            m.lalpha0_given = true;
            Some(Ty::R)
        }
        "lalpha1" => {
            m.lalpha1 = v;
            m.lalpha1_given = true;
            Some(Ty::R)
        }
        "lbeta0" => {
            m.lbeta0 = v;
            m.lbeta0_given = true;
            Some(Ty::R)
        }
        "lagidl" => {
            m.lagidl = v;
            m.lagidl_given = true;
            Some(Ty::R)
        }
        "lbgidl" => {
            m.lbgidl = v;
            m.lbgidl_given = true;
            Some(Ty::R)
        }
        "lcgidl" => {
            m.lcgidl = v;
            m.lcgidl_given = true;
            Some(Ty::R)
        }
        "legidl" => {
            m.legidl = v;
            m.legidl_given = true;
            Some(Ty::R)
        }
        "lagisl" => {
            m.lagisl = v;
            m.lagisl_given = true;
            Some(Ty::R)
        }
        "lbgisl" => {
            m.lbgisl = v;
            m.lbgisl_given = true;
            Some(Ty::R)
        }
        "lcgisl" => {
            m.lcgisl = v;
            m.lcgisl_given = true;
            Some(Ty::R)
        }
        "legisl" => {
            m.legisl = v;
            m.legisl_given = true;
            Some(Ty::R)
        }
        "laigc" => {
            m.laigc = v;
            m.laigc_given = true;
            Some(Ty::R)
        }
        "lbigc" => {
            m.lbigc = v;
            m.lbigc_given = true;
            Some(Ty::R)
        }
        "lcigc" => {
            m.lcigc = v;
            m.lcigc_given = true;
            Some(Ty::R)
        }
        "laigsd" => {
            m.laigsd = v;
            m.laigsd_given = true;
            Some(Ty::R)
        }
        "lbigsd" => {
            m.lbigsd = v;
            m.lbigsd_given = true;
            Some(Ty::R)
        }
        "lcigsd" => {
            m.lcigsd = v;
            m.lcigsd_given = true;
            Some(Ty::R)
        }
        "laigs" => {
            m.laigs = v;
            m.laigs_given = true;
            Some(Ty::R)
        }
        "lbigs" => {
            m.lbigs = v;
            m.lbigs_given = true;
            Some(Ty::R)
        }
        "lcigs" => {
            m.lcigs = v;
            m.lcigs_given = true;
            Some(Ty::R)
        }
        "laigd" => {
            m.laigd = v;
            m.laigd_given = true;
            Some(Ty::R)
        }
        "lbigd" => {
            m.lbigd = v;
            m.lbigd_given = true;
            Some(Ty::R)
        }
        "lcigd" => {
            m.lcigd = v;
            m.lcigd_given = true;
            Some(Ty::R)
        }
        "laigbacc" => {
            m.laigbacc = v;
            m.laigbacc_given = true;
            Some(Ty::R)
        }
        "lbigbacc" => {
            m.lbigbacc = v;
            m.lbigbacc_given = true;
            Some(Ty::R)
        }
        "lcigbacc" => {
            m.lcigbacc = v;
            m.lcigbacc_given = true;
            Some(Ty::R)
        }
        "laigbinv" => {
            m.laigbinv = v;
            m.laigbinv_given = true;
            Some(Ty::R)
        }
        "lbigbinv" => {
            m.lbigbinv = v;
            m.lbigbinv_given = true;
            Some(Ty::R)
        }
        "lcigbinv" => {
            m.lcigbinv = v;
            m.lcigbinv_given = true;
            Some(Ty::R)
        }
        "lnigc" => {
            m.lnigc = v;
            m.lnigc_given = true;
            Some(Ty::R)
        }
        "lnigbinv" => {
            m.lnigbinv = v;
            m.lnigbinv_given = true;
            Some(Ty::R)
        }
        "lnigbacc" => {
            m.lnigbacc = v;
            m.lnigbacc_given = true;
            Some(Ty::R)
        }
        "lntox" => {
            m.lntox = v;
            m.lntox_given = true;
            Some(Ty::R)
        }
        "leigbinv" => {
            m.leigbinv = v;
            m.leigbinv_given = true;
            Some(Ty::R)
        }
        "lpigcd" => {
            m.lpigcd = v;
            m.lpigcd_given = true;
            Some(Ty::R)
        }
        "lpoxedge" => {
            m.lpoxedge = v;
            m.lpoxedge_given = true;
            Some(Ty::R)
        }
        "lvfbcv" => {
            m.lvfbcv = v;
            m.lvfbcv_given = true;
            Some(Ty::R)
        }
        "lvfb" => {
            m.lvfb = v;
            m.lvfb_given = true;
            Some(Ty::R)
        }
        "lacde" => {
            m.lacde = v;
            m.lacde_given = true;
            Some(Ty::R)
        }
        "lmoin" => {
            m.lmoin = v;
            m.lmoin_given = true;
            Some(Ty::R)
        }
        "lnoff" => {
            m.lnoff = v;
            m.lnoff_given = true;
            Some(Ty::R)
        }
        "lvoffcv" => {
            m.lvoffcv = v;
            m.lvoffcv_given = true;
            Some(Ty::R)
        }
        "lxrcrg1" => {
            m.lxrcrg1 = v;
            m.lxrcrg1_given = true;
            Some(Ty::R)
        }
        "lxrcrg2" => {
            m.lxrcrg2 = v;
            m.lxrcrg2_given = true;
            Some(Ty::R)
        }
        "llambda" => {
            m.llambda = v;
            m.llambda_given = true;
            Some(Ty::R)
        }
        "lvtl" => {
            m.lvtl = v;
            m.lvtl_given = true;
            Some(Ty::R)
        }
        "lxn" => {
            m.lxn = v;
            m.lxn_given = true;
            Some(Ty::R)
        }
        "leu" => {
            m.leu = v;
            m.leu_given = true;
            Some(Ty::R)
        }
        "lvfbsdoff" => {
            m.lvfbsdoff = v;
            m.lvfbsdoff_given = true;
            Some(Ty::R)
        }
        "ltvfbsdoff" => {
            m.ltvfbsdoff = v;
            m.ltvfbsdoff_given = true;
            Some(Ty::R)
        }
        "ltvoff" => {
            m.ltvoff = v;
            m.ltvoff_given = true;
            Some(Ty::R)
        }
        "wcdsc" => {
            m.wcdsc = v;
            m.wcdsc_given = true;
            Some(Ty::R)
        }
        "wcdscb" => {
            m.wcdscb = v;
            m.wcdscb_given = true;
            Some(Ty::R)
        }
        "wcdscd" => {
            m.wcdscd = v;
            m.wcdscd_given = true;
            Some(Ty::R)
        }
        "wcit" => {
            m.wcit = v;
            m.wcit_given = true;
            Some(Ty::R)
        }
        "wnfactor" => {
            m.wnfactor = v;
            m.wnfactor_given = true;
            Some(Ty::R)
        }
        "wxj" => {
            m.wxj = v;
            m.wxj_given = true;
            Some(Ty::R)
        }
        "wvsat" => {
            m.wvsat = v;
            m.wvsat_given = true;
            Some(Ty::R)
        }
        "wat" => {
            m.wat = v;
            m.wat_given = true;
            Some(Ty::R)
        }
        "wa0" => {
            m.wa0 = v;
            m.wa0_given = true;
            Some(Ty::R)
        }
        "wags" => {
            m.wags = v;
            m.wags_given = true;
            Some(Ty::R)
        }
        "wa1" => {
            m.wa1 = v;
            m.wa1_given = true;
            Some(Ty::R)
        }
        "wa2" => {
            m.wa2 = v;
            m.wa2_given = true;
            Some(Ty::R)
        }
        "wketa" => {
            m.wketa = v;
            m.wketa_given = true;
            Some(Ty::R)
        }
        "wnsub" => {
            m.wnsub = v;
            m.wnsub_given = true;
            Some(Ty::R)
        }
        "wndep" => {
            m.wndep = v;
            m.wndep_given = true;
            Some(Ty::R)
        }
        "wnsd" => {
            m.wnsd = v;
            m.wnsd_given = true;
            Some(Ty::R)
        }
        "wphin" => {
            m.wphin = v;
            m.wphin_given = true;
            Some(Ty::R)
        }
        "wngate" => {
            m.wngate = v;
            m.wngate_given = true;
            Some(Ty::R)
        }
        "wgamma1" => {
            m.wgamma1 = v;
            m.wgamma1_given = true;
            Some(Ty::R)
        }
        "wgamma2" => {
            m.wgamma2 = v;
            m.wgamma2_given = true;
            Some(Ty::R)
        }
        "wvbx" => {
            m.wvbx = v;
            m.wvbx_given = true;
            Some(Ty::R)
        }
        "wvbm" => {
            m.wvbm = v;
            m.wvbm_given = true;
            Some(Ty::R)
        }
        "wxt" => {
            m.wxt = v;
            m.wxt_given = true;
            Some(Ty::R)
        }
        "wk1" => {
            m.wk1 = v;
            m.wk1_given = true;
            Some(Ty::R)
        }
        "wkt1" => {
            m.wkt1 = v;
            m.wkt1_given = true;
            Some(Ty::R)
        }
        "wkt1l" => {
            m.wkt1l = v;
            m.wkt1l_given = true;
            Some(Ty::R)
        }
        "wkt2" => {
            m.wkt2 = v;
            m.wkt2_given = true;
            Some(Ty::R)
        }
        "wk2" => {
            m.wk2 = v;
            m.wk2_given = true;
            Some(Ty::R)
        }
        "wk3" => {
            m.wk3 = v;
            m.wk3_given = true;
            Some(Ty::R)
        }
        "wk3b" => {
            m.wk3b = v;
            m.wk3b_given = true;
            Some(Ty::R)
        }
        "ww0" => {
            m.ww0 = v;
            m.ww0_given = true;
            Some(Ty::R)
        }
        "wdvtp0" => {
            m.wdvtp0 = v;
            m.wdvtp0_given = true;
            Some(Ty::R)
        }
        "wdvtp1" => {
            m.wdvtp1 = v;
            m.wdvtp1_given = true;
            Some(Ty::R)
        }
        "wlpe0" => {
            m.wlpe0 = v;
            m.wlpe0_given = true;
            Some(Ty::R)
        }
        "wlpeb" => {
            m.wlpeb = v;
            m.wlpeb_given = true;
            Some(Ty::R)
        }
        "wdvt0" => {
            m.wdvt0 = v;
            m.wdvt0_given = true;
            Some(Ty::R)
        }
        "wdvt1" => {
            m.wdvt1 = v;
            m.wdvt1_given = true;
            Some(Ty::R)
        }
        "wdvt2" => {
            m.wdvt2 = v;
            m.wdvt2_given = true;
            Some(Ty::R)
        }
        "wdvt0w" => {
            m.wdvt0w = v;
            m.wdvt0w_given = true;
            Some(Ty::R)
        }
        "wdvt1w" => {
            m.wdvt1w = v;
            m.wdvt1w_given = true;
            Some(Ty::R)
        }
        "wdvt2w" => {
            m.wdvt2w = v;
            m.wdvt2w_given = true;
            Some(Ty::R)
        }
        "wdrout" => {
            m.wdrout = v;
            m.wdrout_given = true;
            Some(Ty::R)
        }
        "wdsub" => {
            m.wdsub = v;
            m.wdsub_given = true;
            Some(Ty::R)
        }
        "wvth0" => {
            m.wvth0 = v;
            m.wvth0_given = true;
            Some(Ty::R)
        }
        "wvtho" => {
            m.wvth0 = v;
            m.wvth0_given = true;
            Some(Ty::R)
        }
        "wua" => {
            m.wua = v;
            m.wua_given = true;
            Some(Ty::R)
        }
        "wua1" => {
            m.wua1 = v;
            m.wua1_given = true;
            Some(Ty::R)
        }
        "wub" => {
            m.wub = v;
            m.wub_given = true;
            Some(Ty::R)
        }
        "wub1" => {
            m.wub1 = v;
            m.wub1_given = true;
            Some(Ty::R)
        }
        "wuc" => {
            m.wuc = v;
            m.wuc_given = true;
            Some(Ty::R)
        }
        "wuc1" => {
            m.wuc1 = v;
            m.wuc1_given = true;
            Some(Ty::R)
        }
        "wud" => {
            m.wud = v;
            m.wud_given = true;
            Some(Ty::R)
        }
        "wud1" => {
            m.wud1 = v;
            m.wud1_given = true;
            Some(Ty::R)
        }
        "wup" => {
            m.wup = v;
            m.wup_given = true;
            Some(Ty::R)
        }
        "wlp" => {
            m.wlp = v;
            m.wlp_given = true;
            Some(Ty::R)
        }
        "wu0" => {
            m.wu0 = v;
            m.wu0_given = true;
            Some(Ty::R)
        }
        "wute" => {
            m.wute = v;
            m.wute_given = true;
            Some(Ty::R)
        }
        "wvoff" => {
            m.wvoff = v;
            m.wvoff_given = true;
            Some(Ty::R)
        }
        "wminv" => {
            m.wminv = v;
            m.wminv_given = true;
            Some(Ty::R)
        }
        "wminvcv" => {
            m.wminvcv = v;
            m.wminvcv_given = true;
            Some(Ty::R)
        }
        "wdelta" => {
            m.wdelta = v;
            m.wdelta_given = true;
            Some(Ty::R)
        }
        "wrdsw" => {
            m.wrdsw = v;
            m.wrdsw_given = true;
            Some(Ty::R)
        }
        "wrsw" => {
            m.wrsw = v;
            m.wrsw_given = true;
            Some(Ty::R)
        }
        "wrdw" => {
            m.wrdw = v;
            m.wrdw_given = true;
            Some(Ty::R)
        }
        "wprwg" => {
            m.wprwg = v;
            m.wprwg_given = true;
            Some(Ty::R)
        }
        "wprwb" => {
            m.wprwb = v;
            m.wprwb_given = true;
            Some(Ty::R)
        }
        "wprt" => {
            m.wprt = v;
            m.wprt_given = true;
            Some(Ty::R)
        }
        "weta0" => {
            m.weta0 = v;
            m.weta0_given = true;
            Some(Ty::R)
        }
        "wetab" => {
            m.wetab = v;
            m.wetab_given = true;
            Some(Ty::R)
        }
        "wpclm" => {
            m.wpclm = v;
            m.wpclm_given = true;
            Some(Ty::R)
        }
        "wpdiblc1" => {
            m.wpdibl1 = v;
            m.wpdibl1_given = true;
            Some(Ty::R)
        }
        "wpdiblc2" => {
            m.wpdibl2 = v;
            m.wpdibl2_given = true;
            Some(Ty::R)
        }
        "wpdiblcb" => {
            m.wpdiblb = v;
            m.wpdiblb_given = true;
            Some(Ty::R)
        }
        "wfprout" => {
            m.wfprout = v;
            m.wfprout_given = true;
            Some(Ty::R)
        }
        "wpdits" => {
            m.wpdits = v;
            m.wpdits_given = true;
            Some(Ty::R)
        }
        "wpditsd" => {
            m.wpditsd = v;
            m.wpditsd_given = true;
            Some(Ty::R)
        }
        "wpscbe1" => {
            m.wpscbe1 = v;
            m.wpscbe1_given = true;
            Some(Ty::R)
        }
        "wpscbe2" => {
            m.wpscbe2 = v;
            m.wpscbe2_given = true;
            Some(Ty::R)
        }
        "wpvag" => {
            m.wpvag = v;
            m.wpvag_given = true;
            Some(Ty::R)
        }
        "wwr" => {
            m.wwr = v;
            m.wwr_given = true;
            Some(Ty::R)
        }
        "wdwg" => {
            m.wdwg = v;
            m.wdwg_given = true;
            Some(Ty::R)
        }
        "wdwb" => {
            m.wdwb = v;
            m.wdwb_given = true;
            Some(Ty::R)
        }
        "wb0" => {
            m.wb0 = v;
            m.wb0_given = true;
            Some(Ty::R)
        }
        "wb1" => {
            m.wb1 = v;
            m.wb1_given = true;
            Some(Ty::R)
        }
        "wcgsl" => {
            m.wcgsl = v;
            m.wcgsl_given = true;
            Some(Ty::R)
        }
        "wcgdl" => {
            m.wcgdl = v;
            m.wcgdl_given = true;
            Some(Ty::R)
        }
        "wckappas" => {
            m.wckappas = v;
            m.wckappas_given = true;
            Some(Ty::R)
        }
        "wckappad" => {
            m.wckappad = v;
            m.wckappad_given = true;
            Some(Ty::R)
        }
        "wcf" => {
            m.wcf = v;
            m.wcf_given = true;
            Some(Ty::R)
        }
        "wclc" => {
            m.wclc = v;
            m.wclc_given = true;
            Some(Ty::R)
        }
        "wcle" => {
            m.wcle = v;
            m.wcle_given = true;
            Some(Ty::R)
        }
        "walpha0" => {
            m.walpha0 = v;
            m.walpha0_given = true;
            Some(Ty::R)
        }
        "walpha1" => {
            m.walpha1 = v;
            m.walpha1_given = true;
            Some(Ty::R)
        }
        "wbeta0" => {
            m.wbeta0 = v;
            m.wbeta0_given = true;
            Some(Ty::R)
        }
        "wagidl" => {
            m.wagidl = v;
            m.wagidl_given = true;
            Some(Ty::R)
        }
        "wbgidl" => {
            m.wbgidl = v;
            m.wbgidl_given = true;
            Some(Ty::R)
        }
        "wcgidl" => {
            m.wcgidl = v;
            m.wcgidl_given = true;
            Some(Ty::R)
        }
        "wegidl" => {
            m.wegidl = v;
            m.wegidl_given = true;
            Some(Ty::R)
        }
        "wagisl" => {
            m.wagisl = v;
            m.wagisl_given = true;
            Some(Ty::R)
        }
        "wbgisl" => {
            m.wbgisl = v;
            m.wbgisl_given = true;
            Some(Ty::R)
        }
        "wcgisl" => {
            m.wcgisl = v;
            m.wcgisl_given = true;
            Some(Ty::R)
        }
        "wegisl" => {
            m.wegisl = v;
            m.wegisl_given = true;
            Some(Ty::R)
        }
        "waigc" => {
            m.waigc = v;
            m.waigc_given = true;
            Some(Ty::R)
        }
        "wbigc" => {
            m.wbigc = v;
            m.wbigc_given = true;
            Some(Ty::R)
        }
        "wcigc" => {
            m.wcigc = v;
            m.wcigc_given = true;
            Some(Ty::R)
        }
        "waigsd" => {
            m.waigsd = v;
            m.waigsd_given = true;
            Some(Ty::R)
        }
        "wbigsd" => {
            m.wbigsd = v;
            m.wbigsd_given = true;
            Some(Ty::R)
        }
        "wcigsd" => {
            m.wcigsd = v;
            m.wcigsd_given = true;
            Some(Ty::R)
        }
        "waigs" => {
            m.waigs = v;
            m.waigs_given = true;
            Some(Ty::R)
        }
        "wbigs" => {
            m.wbigs = v;
            m.wbigs_given = true;
            Some(Ty::R)
        }
        "wcigs" => {
            m.wcigs = v;
            m.wcigs_given = true;
            Some(Ty::R)
        }
        "waigd" => {
            m.waigd = v;
            m.waigd_given = true;
            Some(Ty::R)
        }
        "wbigd" => {
            m.wbigd = v;
            m.wbigd_given = true;
            Some(Ty::R)
        }
        "wcigd" => {
            m.wcigd = v;
            m.wcigd_given = true;
            Some(Ty::R)
        }
        "waigbacc" => {
            m.waigbacc = v;
            m.waigbacc_given = true;
            Some(Ty::R)
        }
        "wbigbacc" => {
            m.wbigbacc = v;
            m.wbigbacc_given = true;
            Some(Ty::R)
        }
        "wcigbacc" => {
            m.wcigbacc = v;
            m.wcigbacc_given = true;
            Some(Ty::R)
        }
        "waigbinv" => {
            m.waigbinv = v;
            m.waigbinv_given = true;
            Some(Ty::R)
        }
        "wbigbinv" => {
            m.wbigbinv = v;
            m.wbigbinv_given = true;
            Some(Ty::R)
        }
        "wcigbinv" => {
            m.wcigbinv = v;
            m.wcigbinv_given = true;
            Some(Ty::R)
        }
        "wnigc" => {
            m.wnigc = v;
            m.wnigc_given = true;
            Some(Ty::R)
        }
        "wnigbinv" => {
            m.wnigbinv = v;
            m.wnigbinv_given = true;
            Some(Ty::R)
        }
        "wnigbacc" => {
            m.wnigbacc = v;
            m.wnigbacc_given = true;
            Some(Ty::R)
        }
        "wntox" => {
            m.wntox = v;
            m.wntox_given = true;
            Some(Ty::R)
        }
        "weigbinv" => {
            m.weigbinv = v;
            m.weigbinv_given = true;
            Some(Ty::R)
        }
        "wpigcd" => {
            m.wpigcd = v;
            m.wpigcd_given = true;
            Some(Ty::R)
        }
        "wpoxedge" => {
            m.wpoxedge = v;
            m.wpoxedge_given = true;
            Some(Ty::R)
        }
        "wvfbcv" => {
            m.wvfbcv = v;
            m.wvfbcv_given = true;
            Some(Ty::R)
        }
        "wvfb" => {
            m.wvfb = v;
            m.wvfb_given = true;
            Some(Ty::R)
        }
        "wacde" => {
            m.wacde = v;
            m.wacde_given = true;
            Some(Ty::R)
        }
        "wmoin" => {
            m.wmoin = v;
            m.wmoin_given = true;
            Some(Ty::R)
        }
        "wnoff" => {
            m.wnoff = v;
            m.wnoff_given = true;
            Some(Ty::R)
        }
        "wvoffcv" => {
            m.wvoffcv = v;
            m.wvoffcv_given = true;
            Some(Ty::R)
        }
        "wxrcrg1" => {
            m.wxrcrg1 = v;
            m.wxrcrg1_given = true;
            Some(Ty::R)
        }
        "wxrcrg2" => {
            m.wxrcrg2 = v;
            m.wxrcrg2_given = true;
            Some(Ty::R)
        }
        "wlambda" => {
            m.wlambda = v;
            m.wlambda_given = true;
            Some(Ty::R)
        }
        "wvtl" => {
            m.wvtl = v;
            m.wvtl_given = true;
            Some(Ty::R)
        }
        "wxn" => {
            m.wxn = v;
            m.wxn_given = true;
            Some(Ty::R)
        }
        "weu" => {
            m.weu = v;
            m.weu_given = true;
            Some(Ty::R)
        }
        "wvfbsdoff" => {
            m.wvfbsdoff = v;
            m.wvfbsdoff_given = true;
            Some(Ty::R)
        }
        "wtvfbsdoff" => {
            m.wtvfbsdoff = v;
            m.wtvfbsdoff_given = true;
            Some(Ty::R)
        }
        "wtvoff" => {
            m.wtvoff = v;
            m.wtvoff_given = true;
            Some(Ty::R)
        }
        "pcdsc" => {
            m.pcdsc = v;
            m.pcdsc_given = true;
            Some(Ty::R)
        }
        "pcdscb" => {
            m.pcdscb = v;
            m.pcdscb_given = true;
            Some(Ty::R)
        }
        "pcdscd" => {
            m.pcdscd = v;
            m.pcdscd_given = true;
            Some(Ty::R)
        }
        "pcit" => {
            m.pcit = v;
            m.pcit_given = true;
            Some(Ty::R)
        }
        "pnfactor" => {
            m.pnfactor = v;
            m.pnfactor_given = true;
            Some(Ty::R)
        }
        "pxj" => {
            m.pxj = v;
            m.pxj_given = true;
            Some(Ty::R)
        }
        "pvsat" => {
            m.pvsat = v;
            m.pvsat_given = true;
            Some(Ty::R)
        }
        "pat" => {
            m.pat = v;
            m.pat_given = true;
            Some(Ty::R)
        }
        "pa0" => {
            m.pa0 = v;
            m.pa0_given = true;
            Some(Ty::R)
        }
        "pags" => {
            m.pags = v;
            m.pags_given = true;
            Some(Ty::R)
        }
        "pa1" => {
            m.pa1 = v;
            m.pa1_given = true;
            Some(Ty::R)
        }
        "pa2" => {
            m.pa2 = v;
            m.pa2_given = true;
            Some(Ty::R)
        }
        "pketa" => {
            m.pketa = v;
            m.pketa_given = true;
            Some(Ty::R)
        }
        "pnsub" => {
            m.pnsub = v;
            m.pnsub_given = true;
            Some(Ty::R)
        }
        "pndep" => {
            m.pndep = v;
            m.pndep_given = true;
            Some(Ty::R)
        }
        "pnsd" => {
            m.pnsd = v;
            m.pnsd_given = true;
            Some(Ty::R)
        }
        "pphin" => {
            m.pphin = v;
            m.pphin_given = true;
            Some(Ty::R)
        }
        "pngate" => {
            m.pngate = v;
            m.pngate_given = true;
            Some(Ty::R)
        }
        "pgamma1" => {
            m.pgamma1 = v;
            m.pgamma1_given = true;
            Some(Ty::R)
        }
        "pgamma2" => {
            m.pgamma2 = v;
            m.pgamma2_given = true;
            Some(Ty::R)
        }
        "pvbx" => {
            m.pvbx = v;
            m.pvbx_given = true;
            Some(Ty::R)
        }
        "pvbm" => {
            m.pvbm = v;
            m.pvbm_given = true;
            Some(Ty::R)
        }
        "pxt" => {
            m.pxt = v;
            m.pxt_given = true;
            Some(Ty::R)
        }
        "pk1" => {
            m.pk1 = v;
            m.pk1_given = true;
            Some(Ty::R)
        }
        "pkt1" => {
            m.pkt1 = v;
            m.pkt1_given = true;
            Some(Ty::R)
        }
        "pkt1l" => {
            m.pkt1l = v;
            m.pkt1l_given = true;
            Some(Ty::R)
        }
        "pkt2" => {
            m.pkt2 = v;
            m.pkt2_given = true;
            Some(Ty::R)
        }
        "pk2" => {
            m.pk2 = v;
            m.pk2_given = true;
            Some(Ty::R)
        }
        "pk3" => {
            m.pk3 = v;
            m.pk3_given = true;
            Some(Ty::R)
        }
        "pk3b" => {
            m.pk3b = v;
            m.pk3b_given = true;
            Some(Ty::R)
        }
        "pw0" => {
            m.pw0 = v;
            m.pw0_given = true;
            Some(Ty::R)
        }
        "pdvtp0" => {
            m.pdvtp0 = v;
            m.pdvtp0_given = true;
            Some(Ty::R)
        }
        "pdvtp1" => {
            m.pdvtp1 = v;
            m.pdvtp1_given = true;
            Some(Ty::R)
        }
        "plpe0" => {
            m.plpe0 = v;
            m.plpe0_given = true;
            Some(Ty::R)
        }
        "plpeb" => {
            m.plpeb = v;
            m.plpeb_given = true;
            Some(Ty::R)
        }
        "pdvt0" => {
            m.pdvt0 = v;
            m.pdvt0_given = true;
            Some(Ty::R)
        }
        "pdvt1" => {
            m.pdvt1 = v;
            m.pdvt1_given = true;
            Some(Ty::R)
        }
        "pdvt2" => {
            m.pdvt2 = v;
            m.pdvt2_given = true;
            Some(Ty::R)
        }
        "pdvt0w" => {
            m.pdvt0w = v;
            m.pdvt0w_given = true;
            Some(Ty::R)
        }
        "pdvt1w" => {
            m.pdvt1w = v;
            m.pdvt1w_given = true;
            Some(Ty::R)
        }
        "pdvt2w" => {
            m.pdvt2w = v;
            m.pdvt2w_given = true;
            Some(Ty::R)
        }
        "pdrout" => {
            m.pdrout = v;
            m.pdrout_given = true;
            Some(Ty::R)
        }
        "pdsub" => {
            m.pdsub = v;
            m.pdsub_given = true;
            Some(Ty::R)
        }
        "pvth0" => {
            m.pvth0 = v;
            m.pvth0_given = true;
            Some(Ty::R)
        }
        "pvtho" => {
            m.pvth0 = v;
            m.pvth0_given = true;
            Some(Ty::R)
        }
        "pua" => {
            m.pua = v;
            m.pua_given = true;
            Some(Ty::R)
        }
        "pua1" => {
            m.pua1 = v;
            m.pua1_given = true;
            Some(Ty::R)
        }
        "pub" => {
            m.pub_ = v;
            m.pub_given = true;
            Some(Ty::R)
        }
        "pub1" => {
            m.pub1 = v;
            m.pub1_given = true;
            Some(Ty::R)
        }
        "puc" => {
            m.puc = v;
            m.puc_given = true;
            Some(Ty::R)
        }
        "puc1" => {
            m.puc1 = v;
            m.puc1_given = true;
            Some(Ty::R)
        }
        "pud" => {
            m.pud = v;
            m.pud_given = true;
            Some(Ty::R)
        }
        "pud1" => {
            m.pud1 = v;
            m.pud1_given = true;
            Some(Ty::R)
        }
        "pup" => {
            m.pup = v;
            m.pup_given = true;
            Some(Ty::R)
        }
        "plp" => {
            m.plp = v;
            m.plp_given = true;
            Some(Ty::R)
        }
        "pu0" => {
            m.pu0 = v;
            m.pu0_given = true;
            Some(Ty::R)
        }
        "pute" => {
            m.pute = v;
            m.pute_given = true;
            Some(Ty::R)
        }
        "pvoff" => {
            m.pvoff = v;
            m.pvoff_given = true;
            Some(Ty::R)
        }
        "pminv" => {
            m.pminv = v;
            m.pminv_given = true;
            Some(Ty::R)
        }
        "pminvcv" => {
            m.pminvcv = v;
            m.pminvcv_given = true;
            Some(Ty::R)
        }
        "pdelta" => {
            m.pdelta = v;
            m.pdelta_given = true;
            Some(Ty::R)
        }
        "prdsw" => {
            m.prdsw = v;
            m.prdsw_given = true;
            Some(Ty::R)
        }
        "prsw" => {
            m.prsw = v;
            m.prsw_given = true;
            Some(Ty::R)
        }
        "prdw" => {
            m.prdw = v;
            m.prdw_given = true;
            Some(Ty::R)
        }
        "pprwg" => {
            m.pprwg = v;
            m.pprwg_given = true;
            Some(Ty::R)
        }
        "pprwb" => {
            m.pprwb = v;
            m.pprwb_given = true;
            Some(Ty::R)
        }
        "pprt" => {
            m.pprt = v;
            m.pprt_given = true;
            Some(Ty::R)
        }
        "peta0" => {
            m.peta0 = v;
            m.peta0_given = true;
            Some(Ty::R)
        }
        "petab" => {
            m.petab = v;
            m.petab_given = true;
            Some(Ty::R)
        }
        "ppclm" => {
            m.ppclm = v;
            m.ppclm_given = true;
            Some(Ty::R)
        }
        "ppdiblc1" => {
            m.ppdibl1 = v;
            m.ppdibl1_given = true;
            Some(Ty::R)
        }
        "ppdiblc2" => {
            m.ppdibl2 = v;
            m.ppdibl2_given = true;
            Some(Ty::R)
        }
        "ppdiblcb" => {
            m.ppdiblb = v;
            m.ppdiblb_given = true;
            Some(Ty::R)
        }
        "pfprout" => {
            m.pfprout = v;
            m.pfprout_given = true;
            Some(Ty::R)
        }
        "ppdits" => {
            m.ppdits = v;
            m.ppdits_given = true;
            Some(Ty::R)
        }
        "ppditsd" => {
            m.ppditsd = v;
            m.ppditsd_given = true;
            Some(Ty::R)
        }
        "ppscbe1" => {
            m.ppscbe1 = v;
            m.ppscbe1_given = true;
            Some(Ty::R)
        }
        "ppscbe2" => {
            m.ppscbe2 = v;
            m.ppscbe2_given = true;
            Some(Ty::R)
        }
        "ppvag" => {
            m.ppvag = v;
            m.ppvag_given = true;
            Some(Ty::R)
        }
        "pwr" => {
            m.pwr = v;
            m.pwr_given = true;
            Some(Ty::R)
        }
        "pdwg" => {
            m.pdwg = v;
            m.pdwg_given = true;
            Some(Ty::R)
        }
        "pdwb" => {
            m.pdwb = v;
            m.pdwb_given = true;
            Some(Ty::R)
        }
        "pb0" => {
            m.pb0 = v;
            m.pb0_given = true;
            Some(Ty::R)
        }
        "pb1" => {
            m.pb1 = v;
            m.pb1_given = true;
            Some(Ty::R)
        }
        "pcgsl" => {
            m.pcgsl = v;
            m.pcgsl_given = true;
            Some(Ty::R)
        }
        "pcgdl" => {
            m.pcgdl = v;
            m.pcgdl_given = true;
            Some(Ty::R)
        }
        "pckappas" => {
            m.pckappas = v;
            m.pckappas_given = true;
            Some(Ty::R)
        }
        "pckappad" => {
            m.pckappad = v;
            m.pckappad_given = true;
            Some(Ty::R)
        }
        "pcf" => {
            m.pcf = v;
            m.pcf_given = true;
            Some(Ty::R)
        }
        "pclc" => {
            m.pclc = v;
            m.pclc_given = true;
            Some(Ty::R)
        }
        "pcle" => {
            m.pcle = v;
            m.pcle_given = true;
            Some(Ty::R)
        }
        "palpha0" => {
            m.palpha0 = v;
            m.palpha0_given = true;
            Some(Ty::R)
        }
        "palpha1" => {
            m.palpha1 = v;
            m.palpha1_given = true;
            Some(Ty::R)
        }
        "pbeta0" => {
            m.pbeta0 = v;
            m.pbeta0_given = true;
            Some(Ty::R)
        }
        "pagidl" => {
            m.pagidl = v;
            m.pagidl_given = true;
            Some(Ty::R)
        }
        "pbgidl" => {
            m.pbgidl = v;
            m.pbgidl_given = true;
            Some(Ty::R)
        }
        "pcgidl" => {
            m.pcgidl = v;
            m.pcgidl_given = true;
            Some(Ty::R)
        }
        "pegidl" => {
            m.pegidl = v;
            m.pegidl_given = true;
            Some(Ty::R)
        }
        "pagisl" => {
            m.pagisl = v;
            m.pagisl_given = true;
            Some(Ty::R)
        }
        "pbgisl" => {
            m.pbgisl = v;
            m.pbgisl_given = true;
            Some(Ty::R)
        }
        "pcgisl" => {
            m.pcgisl = v;
            m.pcgisl_given = true;
            Some(Ty::R)
        }
        "pegisl" => {
            m.pegisl = v;
            m.pegisl_given = true;
            Some(Ty::R)
        }
        "paigc" => {
            m.paigc = v;
            m.paigc_given = true;
            Some(Ty::R)
        }
        "pbigc" => {
            m.pbigc = v;
            m.pbigc_given = true;
            Some(Ty::R)
        }
        "pcigc" => {
            m.pcigc = v;
            m.pcigc_given = true;
            Some(Ty::R)
        }
        "paigsd" => {
            m.paigsd = v;
            m.paigsd_given = true;
            Some(Ty::R)
        }
        "pbigsd" => {
            m.pbigsd = v;
            m.pbigsd_given = true;
            Some(Ty::R)
        }
        "pcigsd" => {
            m.pcigsd = v;
            m.pcigsd_given = true;
            Some(Ty::R)
        }
        "paigs" => {
            m.paigs = v;
            m.paigs_given = true;
            Some(Ty::R)
        }
        "pbigs" => {
            m.pbigs = v;
            m.pbigs_given = true;
            Some(Ty::R)
        }
        "pcigs" => {
            m.pcigs = v;
            m.pcigs_given = true;
            Some(Ty::R)
        }
        "paigd" => {
            m.paigd = v;
            m.paigd_given = true;
            Some(Ty::R)
        }
        "pbigd" => {
            m.pbigd = v;
            m.pbigd_given = true;
            Some(Ty::R)
        }
        "pcigd" => {
            m.pcigd = v;
            m.pcigd_given = true;
            Some(Ty::R)
        }
        "paigbacc" => {
            m.paigbacc = v;
            m.paigbacc_given = true;
            Some(Ty::R)
        }
        "pbigbacc" => {
            m.pbigbacc = v;
            m.pbigbacc_given = true;
            Some(Ty::R)
        }
        "pcigbacc" => {
            m.pcigbacc = v;
            m.pcigbacc_given = true;
            Some(Ty::R)
        }
        "paigbinv" => {
            m.paigbinv = v;
            m.paigbinv_given = true;
            Some(Ty::R)
        }
        "pbigbinv" => {
            m.pbigbinv = v;
            m.pbigbinv_given = true;
            Some(Ty::R)
        }
        "pcigbinv" => {
            m.pcigbinv = v;
            m.pcigbinv_given = true;
            Some(Ty::R)
        }
        "pnigc" => {
            m.pnigc = v;
            m.pnigc_given = true;
            Some(Ty::R)
        }
        "pnigbinv" => {
            m.pnigbinv = v;
            m.pnigbinv_given = true;
            Some(Ty::R)
        }
        "pnigbacc" => {
            m.pnigbacc = v;
            m.pnigbacc_given = true;
            Some(Ty::R)
        }
        "pntox" => {
            m.pntox = v;
            m.pntox_given = true;
            Some(Ty::R)
        }
        "peigbinv" => {
            m.peigbinv = v;
            m.peigbinv_given = true;
            Some(Ty::R)
        }
        "ppigcd" => {
            m.ppigcd = v;
            m.ppigcd_given = true;
            Some(Ty::R)
        }
        "ppoxedge" => {
            m.ppoxedge = v;
            m.ppoxedge_given = true;
            Some(Ty::R)
        }
        "pvfbcv" => {
            m.pvfbcv = v;
            m.pvfbcv_given = true;
            Some(Ty::R)
        }
        "pvfb" => {
            m.pvfb = v;
            m.pvfb_given = true;
            Some(Ty::R)
        }
        "pacde" => {
            m.pacde = v;
            m.pacde_given = true;
            Some(Ty::R)
        }
        "pmoin" => {
            m.pmoin = v;
            m.pmoin_given = true;
            Some(Ty::R)
        }
        "pnoff" => {
            m.pnoff = v;
            m.pnoff_given = true;
            Some(Ty::R)
        }
        "pvoffcv" => {
            m.pvoffcv = v;
            m.pvoffcv_given = true;
            Some(Ty::R)
        }
        "pxrcrg1" => {
            m.pxrcrg1 = v;
            m.pxrcrg1_given = true;
            Some(Ty::R)
        }
        "pxrcrg2" => {
            m.pxrcrg2 = v;
            m.pxrcrg2_given = true;
            Some(Ty::R)
        }
        "plambda" => {
            m.plambda = v;
            m.plambda_given = true;
            Some(Ty::R)
        }
        "pvtl" => {
            m.pvtl = v;
            m.pvtl_given = true;
            Some(Ty::R)
        }
        "pxn" => {
            m.pxn = v;
            m.pxn_given = true;
            Some(Ty::R)
        }
        "peu" => {
            m.peu = v;
            m.peu_given = true;
            Some(Ty::R)
        }
        "pvfbsdoff" => {
            m.pvfbsdoff = v;
            m.pvfbsdoff_given = true;
            Some(Ty::R)
        }
        "ptvfbsdoff" => {
            m.ptvfbsdoff = v;
            m.ptvfbsdoff_given = true;
            Some(Ty::R)
        }
        "ptvoff" => {
            m.ptvoff = v;
            m.ptvoff_given = true;
            Some(Ty::R)
        }
        "saref" => {
            m.saref = v;
            m.saref_given = true;
            Some(Ty::R)
        }
        "sbref" => {
            m.sbref = v;
            m.sbref_given = true;
            Some(Ty::R)
        }
        "wlod" => {
            m.wlod = v;
            m.wlod_given = true;
            Some(Ty::R)
        }
        "ku0" => {
            m.ku0 = v;
            m.ku0_given = true;
            Some(Ty::R)
        }
        "kvsat" => {
            m.kvsat = v;
            m.kvsat_given = true;
            Some(Ty::R)
        }
        "kvth0" => {
            m.kvth0 = v;
            m.kvth0_given = true;
            Some(Ty::R)
        }
        "tku0" => {
            m.tku0 = v;
            m.tku0_given = true;
            Some(Ty::R)
        }
        "llodku0" => {
            m.llodku0 = v;
            m.llodku0_given = true;
            Some(Ty::R)
        }
        "wlodku0" => {
            m.wlodku0 = v;
            m.wlodku0_given = true;
            Some(Ty::R)
        }
        "llodvth" => {
            m.llodvth = v;
            m.llodvth_given = true;
            Some(Ty::R)
        }
        "wlodvth" => {
            m.wlodvth = v;
            m.wlodvth_given = true;
            Some(Ty::R)
        }
        "lku0" => {
            m.lku0 = v;
            m.lku0_given = true;
            Some(Ty::R)
        }
        "wku0" => {
            m.wku0 = v;
            m.wku0_given = true;
            Some(Ty::R)
        }
        "pku0" => {
            m.pku0 = v;
            m.pku0_given = true;
            Some(Ty::R)
        }
        "lkvth0" => {
            m.lkvth0 = v;
            m.lkvth0_given = true;
            Some(Ty::R)
        }
        "wkvth0" => {
            m.wkvth0 = v;
            m.wkvth0_given = true;
            Some(Ty::R)
        }
        "pkvth0" => {
            m.pkvth0 = v;
            m.pkvth0_given = true;
            Some(Ty::R)
        }
        "stk2" => {
            m.stk2 = v;
            m.stk2_given = true;
            Some(Ty::R)
        }
        "lodk2" => {
            m.lodk2 = v;
            m.lodk2_given = true;
            Some(Ty::R)
        }
        "steta0" => {
            m.steta0 = v;
            m.steta0_given = true;
            Some(Ty::R)
        }
        "lodeta0" => {
            m.lodeta0 = v;
            m.lodeta0_given = true;
            Some(Ty::R)
        }
        "web" => {
            m.web = v;
            m.web_given = true;
            Some(Ty::R)
        }
        "wec" => {
            m.wec = v;
            m.wec_given = true;
            Some(Ty::R)
        }
        "kvth0we" => {
            m.kvth0we = v;
            m.kvth0we_given = true;
            Some(Ty::R)
        }
        "k2we" => {
            m.k2we = v;
            m.k2we_given = true;
            Some(Ty::R)
        }
        "ku0we" => {
            m.ku0we = v;
            m.ku0we_given = true;
            Some(Ty::R)
        }
        "scref" => {
            m.scref = v;
            m.scref_given = true;
            Some(Ty::R)
        }
        "wpemod" => {
            m.wpemod = v;
            m.wpemod_given = true;
            Some(Ty::R)
        }
        "lkvth0we" => {
            m.lkvth0we = v;
            m.lkvth0we_given = true;
            Some(Ty::R)
        }
        "lk2we" => {
            m.lk2we = v;
            m.lk2we_given = true;
            Some(Ty::R)
        }
        "lku0we" => {
            m.lku0we = v;
            m.lku0we_given = true;
            Some(Ty::R)
        }
        "wkvth0we" => {
            m.wkvth0we = v;
            m.wkvth0we_given = true;
            Some(Ty::R)
        }
        "wk2we" => {
            m.wk2we = v;
            m.wk2we_given = true;
            Some(Ty::R)
        }
        "wku0we" => {
            m.wku0we = v;
            m.wku0we_given = true;
            Some(Ty::R)
        }
        "pkvth0we" => {
            m.pkvth0we = v;
            m.pkvth0we_given = true;
            Some(Ty::R)
        }
        "pk2we" => {
            m.pk2we = v;
            m.pk2we_given = true;
            Some(Ty::R)
        }
        "pku0we" => {
            m.pku0we = v;
            m.pku0we_given = true;
            Some(Ty::R)
        }
        "noia" => {
            m.oxidetrapdensitya = v;
            m.oxidetrapdensitya_given = true;
            Some(Ty::R)
        }
        "noib" => {
            m.oxidetrapdensityb = v;
            m.oxidetrapdensityb_given = true;
            Some(Ty::R)
        }
        "noic" => {
            m.oxidetrapdensityc = v;
            m.oxidetrapdensityc_given = true;
            Some(Ty::R)
        }
        "tnoia" => {
            m.tnoia = v;
            m.tnoia_given = true;
            Some(Ty::R)
        }
        "tnoib" => {
            m.tnoib = v;
            m.tnoib_given = true;
            Some(Ty::R)
        }
        "rnoia" => {
            m.rnoia = v;
            m.rnoia_given = true;
            Some(Ty::R)
        }
        "rnoib" => {
            m.rnoib = v;
            m.rnoib_given = true;
            Some(Ty::R)
        }
        "ntnoi" => {
            m.ntnoi = v;
            m.ntnoi_given = true;
            Some(Ty::R)
        }
        "em" => {
            m.em = v;
            m.em_given = true;
            Some(Ty::R)
        }
        "ef" => {
            m.ef = v;
            m.ef_given = true;
            Some(Ty::R)
        }
        "af" => {
            m.af = v;
            m.af_given = true;
            Some(Ty::R)
        }
        "kf" => {
            m.kf = v;
            m.kf_given = true;
            Some(Ty::R)
        }
        _ => None,
    }
}

/// Instance parameter `name` (lower case) -> setter kind.
pub fn set_inst(h: &mut Inst, name: &str, v: f64) -> Option<Ty> {
    match name {
        "l" => {
            h.l = v;
            h.l_given = true;
            Some(Ty::R)
        }
        "w" => {
            h.w = v;
            h.w_given = true;
            Some(Ty::R)
        }
        "nf" => {
            h.nf = v;
            h.nf_given = true;
            Some(Ty::R)
        }
        "sa" => {
            h.sa = v;
            h.sa_given = true;
            Some(Ty::R)
        }
        "sb" => {
            h.sb = v;
            h.sb_given = true;
            Some(Ty::R)
        }
        "sd" => {
            h.sd = v;
            h.sd_given = true;
            Some(Ty::R)
        }
        "sca" => {
            h.sca = v;
            h.sca_given = true;
            Some(Ty::R)
        }
        "scb" => {
            h.scb = v;
            h.scb_given = true;
            Some(Ty::R)
        }
        "scc" => {
            h.scc = v;
            h.scc_given = true;
            Some(Ty::R)
        }
        "sc" => {
            h.sca = v;
            h.sca_given = true;
            Some(Ty::R)
        }
        "min" => {
            h.min = v;
            h.min_given = true;
            Some(Ty::I)
        }
        "ad" => {
            h.drainarea = v;
            h.drainarea_given = true;
            Some(Ty::R)
        }
        "as" => {
            h.sourcearea = v;
            h.sourcearea_given = true;
            Some(Ty::R)
        }
        "pd" => {
            h.drainperimeter = v;
            h.drainperimeter_given = true;
            Some(Ty::R)
        }
        "ps" => {
            h.sourceperimeter = v;
            h.sourceperimeter_given = true;
            Some(Ty::R)
        }
        "nrd" => {
            h.drainsquares = v;
            h.drainsquares_given = true;
            Some(Ty::R)
        }
        "nrs" => {
            h.sourcesquares = v;
            h.sourcesquares_given = true;
            Some(Ty::R)
        }
        "off" => {
            h.off = v;
            Some(Ty::I)
        }
        "rbdb" => {
            h.rbdb = v;
            h.rbdb_given = true;
            Some(Ty::R)
        }
        "rbsb" => {
            h.rbsb = v;
            h.rbsb_given = true;
            Some(Ty::R)
        }
        "rbpb" => {
            h.rbpb = v;
            h.rbpb_given = true;
            Some(Ty::R)
        }
        "rbps" => {
            h.rbps = v;
            h.rbps_given = true;
            Some(Ty::R)
        }
        "rbpd" => {
            h.rbpd = v;
            h.rbpd_given = true;
            Some(Ty::R)
        }
        "delvto" => {
            h.delvto = v;
            h.delvto_given = true;
            Some(Ty::R)
        }
        "xgw" => {
            h.xgw = v;
            h.xgw_given = true;
            Some(Ty::R)
        }
        "ngcon" => {
            h.ngcon = v;
            h.ngcon_given = true;
            Some(Ty::R)
        }
        "trnqsmod" => {
            h.trnqsmod = v;
            h.trnqsmod_given = true;
            Some(Ty::I)
        }
        "acnqsmod" => {
            h.acnqsmod = v;
            h.acnqsmod_given = true;
            Some(Ty::I)
        }
        "rbodymod" => {
            h.rbodymod = v;
            h.rbodymod_given = true;
            Some(Ty::I)
        }
        "rgatemod" => {
            h.rgatemod = v;
            h.rgatemod_given = true;
            Some(Ty::I)
        }
        "geomod" => {
            h.geomod = v;
            h.geomod_given = true;
            Some(Ty::I)
        }
        "rgeomod" => {
            h.rgeomod = v;
            h.rgeomod_given = true;
            Some(Ty::I)
        }
        _ => None,
    }
}
