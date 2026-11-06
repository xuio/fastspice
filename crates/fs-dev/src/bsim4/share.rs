//! Bitwise equality of the BSIM4 `Model` and `Size` records (generated
//! from `defs.rs`): instances whose records are bit-for-bit equal share one copy (device.rs), so
//! the load reads the same bits as with a private copy. f64 fields compare `to_bits` (0.0 != -0.0,
//! NaN payloads distinguished), bool fields compare by value.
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

impl super::defs::Model {
    /// Every field bit-for-bit equal.
    pub fn same_bits(&self, o: &Self) -> bool {
        if self.modtype.to_bits() != o.modtype.to_bits() {
            return false;
        }
        if self.type_.to_bits() != o.type_.to_bits() {
            return false;
        }
        if self.mobmod.to_bits() != o.mobmod.to_bits() {
            return false;
        }
        if self.cvchargemod.to_bits() != o.cvchargemod.to_bits() {
            return false;
        }
        if self.capmod.to_bits() != o.capmod.to_bits() {
            return false;
        }
        if self.diomod.to_bits() != o.diomod.to_bits() {
            return false;
        }
        if self.trnqsmod.to_bits() != o.trnqsmod.to_bits() {
            return false;
        }
        if self.acnqsmod.to_bits() != o.acnqsmod.to_bits() {
            return false;
        }
        if self.fnoimod.to_bits() != o.fnoimod.to_bits() {
            return false;
        }
        if self.tnoimod.to_bits() != o.tnoimod.to_bits() {
            return false;
        }
        if self.rdsmod.to_bits() != o.rdsmod.to_bits() {
            return false;
        }
        if self.rbodymod.to_bits() != o.rbodymod.to_bits() {
            return false;
        }
        if self.rgatemod.to_bits() != o.rgatemod.to_bits() {
            return false;
        }
        if self.permod.to_bits() != o.permod.to_bits() {
            return false;
        }
        if self.geomod.to_bits() != o.geomod.to_bits() {
            return false;
        }
        if self.mtrlmod.to_bits() != o.mtrlmod.to_bits() {
            return false;
        }
        if self.igcmod.to_bits() != o.igcmod.to_bits() {
            return false;
        }
        if self.igbmod.to_bits() != o.igbmod.to_bits() {
            return false;
        }
        if self.tempmod.to_bits() != o.tempmod.to_bits() {
            return false;
        }
        if self.binunit.to_bits() != o.binunit.to_bits() {
            return false;
        }
        if self.paramchk.to_bits() != o.paramchk.to_bits() {
            return false;
        }
        if self.eot.to_bits() != o.eot.to_bits() {
            return false;
        }
        if self.vddeot.to_bits() != o.vddeot.to_bits() {
            return false;
        }
        if self.ados.to_bits() != o.ados.to_bits() {
            return false;
        }
        if self.bdos.to_bits() != o.bdos.to_bits() {
            return false;
        }
        if self.toxe.to_bits() != o.toxe.to_bits() {
            return false;
        }
        if self.toxp.to_bits() != o.toxp.to_bits() {
            return false;
        }
        if self.toxm.to_bits() != o.toxm.to_bits() {
            return false;
        }
        if self.dtox.to_bits() != o.dtox.to_bits() {
            return false;
        }
        if self.epsrox.to_bits() != o.epsrox.to_bits() {
            return false;
        }
        if self.cdsc.to_bits() != o.cdsc.to_bits() {
            return false;
        }
        if self.cdscb.to_bits() != o.cdscb.to_bits() {
            return false;
        }
        if self.cdscd.to_bits() != o.cdscd.to_bits() {
            return false;
        }
        if self.cit.to_bits() != o.cit.to_bits() {
            return false;
        }
        if self.nfactor.to_bits() != o.nfactor.to_bits() {
            return false;
        }
        if self.xj.to_bits() != o.xj.to_bits() {
            return false;
        }
        if self.vsat.to_bits() != o.vsat.to_bits() {
            return false;
        }
        if self.at.to_bits() != o.at.to_bits() {
            return false;
        }
        if self.a0.to_bits() != o.a0.to_bits() {
            return false;
        }
        if self.ags.to_bits() != o.ags.to_bits() {
            return false;
        }
        if self.a1.to_bits() != o.a1.to_bits() {
            return false;
        }
        if self.a2.to_bits() != o.a2.to_bits() {
            return false;
        }
        if self.keta.to_bits() != o.keta.to_bits() {
            return false;
        }
        if self.nsub.to_bits() != o.nsub.to_bits() {
            return false;
        }
        if self.phig.to_bits() != o.phig.to_bits() {
            return false;
        }
        if self.epsrgate.to_bits() != o.epsrgate.to_bits() {
            return false;
        }
        if self.easub.to_bits() != o.easub.to_bits() {
            return false;
        }
        if self.epsrsub.to_bits() != o.epsrsub.to_bits() {
            return false;
        }
        if self.ni0sub.to_bits() != o.ni0sub.to_bits() {
            return false;
        }
        if self.bg0sub.to_bits() != o.bg0sub.to_bits() {
            return false;
        }
        if self.tbgasub.to_bits() != o.tbgasub.to_bits() {
            return false;
        }
        if self.tbgbsub.to_bits() != o.tbgbsub.to_bits() {
            return false;
        }
        if self.ndep.to_bits() != o.ndep.to_bits() {
            return false;
        }
        if self.nsd.to_bits() != o.nsd.to_bits() {
            return false;
        }
        if self.phin.to_bits() != o.phin.to_bits() {
            return false;
        }
        if self.ngate.to_bits() != o.ngate.to_bits() {
            return false;
        }
        if self.gamma1.to_bits() != o.gamma1.to_bits() {
            return false;
        }
        if self.gamma2.to_bits() != o.gamma2.to_bits() {
            return false;
        }
        if self.vbx.to_bits() != o.vbx.to_bits() {
            return false;
        }
        if self.vbm.to_bits() != o.vbm.to_bits() {
            return false;
        }
        if self.xt.to_bits() != o.xt.to_bits() {
            return false;
        }
        if self.k1.to_bits() != o.k1.to_bits() {
            return false;
        }
        if self.kt1.to_bits() != o.kt1.to_bits() {
            return false;
        }
        if self.kt1l.to_bits() != o.kt1l.to_bits() {
            return false;
        }
        if self.kt2.to_bits() != o.kt2.to_bits() {
            return false;
        }
        if self.k2.to_bits() != o.k2.to_bits() {
            return false;
        }
        if self.k3.to_bits() != o.k3.to_bits() {
            return false;
        }
        if self.k3b.to_bits() != o.k3b.to_bits() {
            return false;
        }
        if self.w0.to_bits() != o.w0.to_bits() {
            return false;
        }
        if self.dvtp0.to_bits() != o.dvtp0.to_bits() {
            return false;
        }
        if self.dvtp1.to_bits() != o.dvtp1.to_bits() {
            return false;
        }
        if self.lpe0.to_bits() != o.lpe0.to_bits() {
            return false;
        }
        if self.lpeb.to_bits() != o.lpeb.to_bits() {
            return false;
        }
        if self.dvt0.to_bits() != o.dvt0.to_bits() {
            return false;
        }
        if self.dvt1.to_bits() != o.dvt1.to_bits() {
            return false;
        }
        if self.dvt2.to_bits() != o.dvt2.to_bits() {
            return false;
        }
        if self.dvt0w.to_bits() != o.dvt0w.to_bits() {
            return false;
        }
        if self.dvt1w.to_bits() != o.dvt1w.to_bits() {
            return false;
        }
        if self.dvt2w.to_bits() != o.dvt2w.to_bits() {
            return false;
        }
        if self.drout.to_bits() != o.drout.to_bits() {
            return false;
        }
        if self.dsub.to_bits() != o.dsub.to_bits() {
            return false;
        }
        if self.vth0.to_bits() != o.vth0.to_bits() {
            return false;
        }
        if self.eu.to_bits() != o.eu.to_bits() {
            return false;
        }
        if self.ua.to_bits() != o.ua.to_bits() {
            return false;
        }
        if self.ua1.to_bits() != o.ua1.to_bits() {
            return false;
        }
        if self.ub.to_bits() != o.ub.to_bits() {
            return false;
        }
        if self.ub1.to_bits() != o.ub1.to_bits() {
            return false;
        }
        if self.uc.to_bits() != o.uc.to_bits() {
            return false;
        }
        if self.uc1.to_bits() != o.uc1.to_bits() {
            return false;
        }
        if self.ud.to_bits() != o.ud.to_bits() {
            return false;
        }
        if self.ud1.to_bits() != o.ud1.to_bits() {
            return false;
        }
        if self.up.to_bits() != o.up.to_bits() {
            return false;
        }
        if self.lp.to_bits() != o.lp.to_bits() {
            return false;
        }
        if self.u0.to_bits() != o.u0.to_bits() {
            return false;
        }
        if self.ute.to_bits() != o.ute.to_bits() {
            return false;
        }
        if self.voff.to_bits() != o.voff.to_bits() {
            return false;
        }
        if self.tvoff.to_bits() != o.tvoff.to_bits() {
            return false;
        }
        if self.minv.to_bits() != o.minv.to_bits() {
            return false;
        }
        if self.minvcv.to_bits() != o.minvcv.to_bits() {
            return false;
        }
        if self.voffl.to_bits() != o.voffl.to_bits() {
            return false;
        }
        if self.voffcvl.to_bits() != o.voffcvl.to_bits() {
            return false;
        }
        if self.delta.to_bits() != o.delta.to_bits() {
            return false;
        }
        if self.rdsw.to_bits() != o.rdsw.to_bits() {
            return false;
        }
        if self.rdswmin.to_bits() != o.rdswmin.to_bits() {
            return false;
        }
        if self.rdwmin.to_bits() != o.rdwmin.to_bits() {
            return false;
        }
        if self.rswmin.to_bits() != o.rswmin.to_bits() {
            return false;
        }
        if self.rsw.to_bits() != o.rsw.to_bits() {
            return false;
        }
        if self.rdw.to_bits() != o.rdw.to_bits() {
            return false;
        }
        if self.prwg.to_bits() != o.prwg.to_bits() {
            return false;
        }
        if self.prwb.to_bits() != o.prwb.to_bits() {
            return false;
        }
        if self.prt.to_bits() != o.prt.to_bits() {
            return false;
        }
        if self.eta0.to_bits() != o.eta0.to_bits() {
            return false;
        }
        if self.etab.to_bits() != o.etab.to_bits() {
            return false;
        }
        if self.pclm.to_bits() != o.pclm.to_bits() {
            return false;
        }
        if self.pdibl1.to_bits() != o.pdibl1.to_bits() {
            return false;
        }
        if self.pdibl2.to_bits() != o.pdibl2.to_bits() {
            return false;
        }
        if self.pdiblb.to_bits() != o.pdiblb.to_bits() {
            return false;
        }
        if self.fprout.to_bits() != o.fprout.to_bits() {
            return false;
        }
        if self.pdits.to_bits() != o.pdits.to_bits() {
            return false;
        }
        if self.pditsd.to_bits() != o.pditsd.to_bits() {
            return false;
        }
        if self.pditsl.to_bits() != o.pditsl.to_bits() {
            return false;
        }
        if self.pscbe1.to_bits() != o.pscbe1.to_bits() {
            return false;
        }
        if self.pscbe2.to_bits() != o.pscbe2.to_bits() {
            return false;
        }
        if self.pvag.to_bits() != o.pvag.to_bits() {
            return false;
        }
        if self.wr.to_bits() != o.wr.to_bits() {
            return false;
        }
        if self.dwg.to_bits() != o.dwg.to_bits() {
            return false;
        }
        if self.dwb.to_bits() != o.dwb.to_bits() {
            return false;
        }
        if self.b0.to_bits() != o.b0.to_bits() {
            return false;
        }
        if self.b1.to_bits() != o.b1.to_bits() {
            return false;
        }
        if self.alpha0.to_bits() != o.alpha0.to_bits() {
            return false;
        }
        if self.alpha1.to_bits() != o.alpha1.to_bits() {
            return false;
        }
        if self.beta0.to_bits() != o.beta0.to_bits() {
            return false;
        }
        if self.agidl.to_bits() != o.agidl.to_bits() {
            return false;
        }
        if self.bgidl.to_bits() != o.bgidl.to_bits() {
            return false;
        }
        if self.cgidl.to_bits() != o.cgidl.to_bits() {
            return false;
        }
        if self.egidl.to_bits() != o.egidl.to_bits() {
            return false;
        }
        if self.agisl.to_bits() != o.agisl.to_bits() {
            return false;
        }
        if self.bgisl.to_bits() != o.bgisl.to_bits() {
            return false;
        }
        if self.cgisl.to_bits() != o.cgisl.to_bits() {
            return false;
        }
        if self.egisl.to_bits() != o.egisl.to_bits() {
            return false;
        }
        if self.aigc.to_bits() != o.aigc.to_bits() {
            return false;
        }
        if self.bigc.to_bits() != o.bigc.to_bits() {
            return false;
        }
        if self.cigc.to_bits() != o.cigc.to_bits() {
            return false;
        }
        if self.aigsd.to_bits() != o.aigsd.to_bits() {
            return false;
        }
        if self.bigsd.to_bits() != o.bigsd.to_bits() {
            return false;
        }
        if self.cigsd.to_bits() != o.cigsd.to_bits() {
            return false;
        }
        if self.aigs.to_bits() != o.aigs.to_bits() {
            return false;
        }
        if self.bigs.to_bits() != o.bigs.to_bits() {
            return false;
        }
        if self.cigs.to_bits() != o.cigs.to_bits() {
            return false;
        }
        if self.aigd.to_bits() != o.aigd.to_bits() {
            return false;
        }
        if self.bigd.to_bits() != o.bigd.to_bits() {
            return false;
        }
        if self.cigd.to_bits() != o.cigd.to_bits() {
            return false;
        }
        if self.aigbacc.to_bits() != o.aigbacc.to_bits() {
            return false;
        }
        if self.bigbacc.to_bits() != o.bigbacc.to_bits() {
            return false;
        }
        if self.cigbacc.to_bits() != o.cigbacc.to_bits() {
            return false;
        }
        if self.aigbinv.to_bits() != o.aigbinv.to_bits() {
            return false;
        }
        if self.bigbinv.to_bits() != o.bigbinv.to_bits() {
            return false;
        }
        if self.cigbinv.to_bits() != o.cigbinv.to_bits() {
            return false;
        }
        if self.nigc.to_bits() != o.nigc.to_bits() {
            return false;
        }
        if self.nigbacc.to_bits() != o.nigbacc.to_bits() {
            return false;
        }
        if self.nigbinv.to_bits() != o.nigbinv.to_bits() {
            return false;
        }
        if self.ntox.to_bits() != o.ntox.to_bits() {
            return false;
        }
        if self.eigbinv.to_bits() != o.eigbinv.to_bits() {
            return false;
        }
        if self.pigcd.to_bits() != o.pigcd.to_bits() {
            return false;
        }
        if self.poxedge.to_bits() != o.poxedge.to_bits() {
            return false;
        }
        if self.toxref.to_bits() != o.toxref.to_bits() {
            return false;
        }
        if self.ijthdfwd.to_bits() != o.ijthdfwd.to_bits() {
            return false;
        }
        if self.ijthsfwd.to_bits() != o.ijthsfwd.to_bits() {
            return false;
        }
        if self.ijthdrev.to_bits() != o.ijthdrev.to_bits() {
            return false;
        }
        if self.ijthsrev.to_bits() != o.ijthsrev.to_bits() {
            return false;
        }
        if self.xjbvd.to_bits() != o.xjbvd.to_bits() {
            return false;
        }
        if self.xjbvs.to_bits() != o.xjbvs.to_bits() {
            return false;
        }
        if self.bvd.to_bits() != o.bvd.to_bits() {
            return false;
        }
        if self.bvs.to_bits() != o.bvs.to_bits() {
            return false;
        }
        if self.jtss.to_bits() != o.jtss.to_bits() {
            return false;
        }
        if self.jtsd.to_bits() != o.jtsd.to_bits() {
            return false;
        }
        if self.jtssws.to_bits() != o.jtssws.to_bits() {
            return false;
        }
        if self.jtsswd.to_bits() != o.jtsswd.to_bits() {
            return false;
        }
        if self.jtsswgs.to_bits() != o.jtsswgs.to_bits() {
            return false;
        }
        if self.jtsswgd.to_bits() != o.jtsswgd.to_bits() {
            return false;
        }
        if self.njts.to_bits() != o.njts.to_bits() {
            return false;
        }
        if self.njtssw.to_bits() != o.njtssw.to_bits() {
            return false;
        }
        if self.njtsswg.to_bits() != o.njtsswg.to_bits() {
            return false;
        }
        if self.njtsd.to_bits() != o.njtsd.to_bits() {
            return false;
        }
        if self.njtsswd.to_bits() != o.njtsswd.to_bits() {
            return false;
        }
        if self.njtsswgd.to_bits() != o.njtsswgd.to_bits() {
            return false;
        }
        if self.xtss.to_bits() != o.xtss.to_bits() {
            return false;
        }
        if self.xtsd.to_bits() != o.xtsd.to_bits() {
            return false;
        }
        if self.xtssws.to_bits() != o.xtssws.to_bits() {
            return false;
        }
        if self.xtsswd.to_bits() != o.xtsswd.to_bits() {
            return false;
        }
        if self.xtsswgs.to_bits() != o.xtsswgs.to_bits() {
            return false;
        }
        if self.xtsswgd.to_bits() != o.xtsswgd.to_bits() {
            return false;
        }
        if self.tnjts.to_bits() != o.tnjts.to_bits() {
            return false;
        }
        if self.tnjtssw.to_bits() != o.tnjtssw.to_bits() {
            return false;
        }
        if self.tnjtsswg.to_bits() != o.tnjtsswg.to_bits() {
            return false;
        }
        if self.tnjtsd.to_bits() != o.tnjtsd.to_bits() {
            return false;
        }
        if self.tnjtsswd.to_bits() != o.tnjtsswd.to_bits() {
            return false;
        }
        if self.tnjtsswgd.to_bits() != o.tnjtsswgd.to_bits() {
            return false;
        }
        if self.vtss.to_bits() != o.vtss.to_bits() {
            return false;
        }
        if self.vtsd.to_bits() != o.vtsd.to_bits() {
            return false;
        }
        if self.vtssws.to_bits() != o.vtssws.to_bits() {
            return false;
        }
        if self.vtsswd.to_bits() != o.vtsswd.to_bits() {
            return false;
        }
        if self.vtsswgs.to_bits() != o.vtsswgs.to_bits() {
            return false;
        }
        if self.vtsswgd.to_bits() != o.vtsswgd.to_bits() {
            return false;
        }
        if self.xrcrg1.to_bits() != o.xrcrg1.to_bits() {
            return false;
        }
        if self.xrcrg2.to_bits() != o.xrcrg2.to_bits() {
            return false;
        }
        if self.lambda.to_bits() != o.lambda.to_bits() {
            return false;
        }
        if self.vtl.to_bits() != o.vtl.to_bits() {
            return false;
        }
        if self.lc.to_bits() != o.lc.to_bits() {
            return false;
        }
        if self.xn.to_bits() != o.xn.to_bits() {
            return false;
        }
        if self.vfbsdoff.to_bits() != o.vfbsdoff.to_bits() {
            return false;
        }
        if self.lintnoi.to_bits() != o.lintnoi.to_bits() {
            return false;
        }
        if self.tvfbsdoff.to_bits() != o.tvfbsdoff.to_bits() {
            return false;
        }
        if self.vfb.to_bits() != o.vfb.to_bits() {
            return false;
        }
        if self.gbmin.to_bits() != o.gbmin.to_bits() {
            return false;
        }
        if self.rbdb.to_bits() != o.rbdb.to_bits() {
            return false;
        }
        if self.rbsb.to_bits() != o.rbsb.to_bits() {
            return false;
        }
        if self.rbpb.to_bits() != o.rbpb.to_bits() {
            return false;
        }
        if self.rbps.to_bits() != o.rbps.to_bits() {
            return false;
        }
        if self.rbpd.to_bits() != o.rbpd.to_bits() {
            return false;
        }
        if self.rbps0.to_bits() != o.rbps0.to_bits() {
            return false;
        }
        if self.rbpsl.to_bits() != o.rbpsl.to_bits() {
            return false;
        }
        if self.rbpsw.to_bits() != o.rbpsw.to_bits() {
            return false;
        }
        if self.rbpsnf.to_bits() != o.rbpsnf.to_bits() {
            return false;
        }
        if self.rbpd0.to_bits() != o.rbpd0.to_bits() {
            return false;
        }
        if self.rbpdl.to_bits() != o.rbpdl.to_bits() {
            return false;
        }
        if self.rbpdw.to_bits() != o.rbpdw.to_bits() {
            return false;
        }
        if self.rbpdnf.to_bits() != o.rbpdnf.to_bits() {
            return false;
        }
        if self.rbpbx0.to_bits() != o.rbpbx0.to_bits() {
            return false;
        }
        if self.rbpbxl.to_bits() != o.rbpbxl.to_bits() {
            return false;
        }
        if self.rbpbxw.to_bits() != o.rbpbxw.to_bits() {
            return false;
        }
        if self.rbpbxnf.to_bits() != o.rbpbxnf.to_bits() {
            return false;
        }
        if self.rbpby0.to_bits() != o.rbpby0.to_bits() {
            return false;
        }
        if self.rbpbyl.to_bits() != o.rbpbyl.to_bits() {
            return false;
        }
        if self.rbpbyw.to_bits() != o.rbpbyw.to_bits() {
            return false;
        }
        if self.rbpbynf.to_bits() != o.rbpbynf.to_bits() {
            return false;
        }
        if self.rbsbx0.to_bits() != o.rbsbx0.to_bits() {
            return false;
        }
        if self.rbsby0.to_bits() != o.rbsby0.to_bits() {
            return false;
        }
        if self.rbdbx0.to_bits() != o.rbdbx0.to_bits() {
            return false;
        }
        if self.rbdby0.to_bits() != o.rbdby0.to_bits() {
            return false;
        }
        if self.rbsdbxl.to_bits() != o.rbsdbxl.to_bits() {
            return false;
        }
        if self.rbsdbxw.to_bits() != o.rbsdbxw.to_bits() {
            return false;
        }
        if self.rbsdbxnf.to_bits() != o.rbsdbxnf.to_bits() {
            return false;
        }
        if self.rbsdbyl.to_bits() != o.rbsdbyl.to_bits() {
            return false;
        }
        if self.rbsdbyw.to_bits() != o.rbsdbyw.to_bits() {
            return false;
        }
        if self.rbsdbynf.to_bits() != o.rbsdbynf.to_bits() {
            return false;
        }
        if self.tnoia.to_bits() != o.tnoia.to_bits() {
            return false;
        }
        if self.tnoib.to_bits() != o.tnoib.to_bits() {
            return false;
        }
        if self.rnoia.to_bits() != o.rnoia.to_bits() {
            return false;
        }
        if self.rnoib.to_bits() != o.rnoib.to_bits() {
            return false;
        }
        if self.ntnoi.to_bits() != o.ntnoi.to_bits() {
            return false;
        }
        if self.cgsl.to_bits() != o.cgsl.to_bits() {
            return false;
        }
        if self.cgdl.to_bits() != o.cgdl.to_bits() {
            return false;
        }
        if self.ckappas.to_bits() != o.ckappas.to_bits() {
            return false;
        }
        if self.ckappad.to_bits() != o.ckappad.to_bits() {
            return false;
        }
        if self.cf.to_bits() != o.cf.to_bits() {
            return false;
        }
        if self.vfbcv.to_bits() != o.vfbcv.to_bits() {
            return false;
        }
        if self.clc.to_bits() != o.clc.to_bits() {
            return false;
        }
        if self.cle.to_bits() != o.cle.to_bits() {
            return false;
        }
        if self.dwc.to_bits() != o.dwc.to_bits() {
            return false;
        }
        if self.dlc.to_bits() != o.dlc.to_bits() {
            return false;
        }
        if self.xw.to_bits() != o.xw.to_bits() {
            return false;
        }
        if self.xl.to_bits() != o.xl.to_bits() {
            return false;
        }
        if self.dlcig.to_bits() != o.dlcig.to_bits() {
            return false;
        }
        if self.dlcigd.to_bits() != o.dlcigd.to_bits() {
            return false;
        }
        if self.dwj.to_bits() != o.dwj.to_bits() {
            return false;
        }
        if self.noff.to_bits() != o.noff.to_bits() {
            return false;
        }
        if self.voffcv.to_bits() != o.voffcv.to_bits() {
            return false;
        }
        if self.acde.to_bits() != o.acde.to_bits() {
            return false;
        }
        if self.moin.to_bits() != o.moin.to_bits() {
            return false;
        }
        if self.tcj.to_bits() != o.tcj.to_bits() {
            return false;
        }
        if self.tcjsw.to_bits() != o.tcjsw.to_bits() {
            return false;
        }
        if self.tcjswg.to_bits() != o.tcjswg.to_bits() {
            return false;
        }
        if self.tpb.to_bits() != o.tpb.to_bits() {
            return false;
        }
        if self.tpbsw.to_bits() != o.tpbsw.to_bits() {
            return false;
        }
        if self.tpbswg.to_bits() != o.tpbswg.to_bits() {
            return false;
        }
        if self.dmcg.to_bits() != o.dmcg.to_bits() {
            return false;
        }
        if self.dmci.to_bits() != o.dmci.to_bits() {
            return false;
        }
        if self.dmdg.to_bits() != o.dmdg.to_bits() {
            return false;
        }
        if self.dmcgt.to_bits() != o.dmcgt.to_bits() {
            return false;
        }
        if self.xgw.to_bits() != o.xgw.to_bits() {
            return false;
        }
        if self.xgl.to_bits() != o.xgl.to_bits() {
            return false;
        }
        if self.rshg.to_bits() != o.rshg.to_bits() {
            return false;
        }
        if self.ngcon.to_bits() != o.ngcon.to_bits() {
            return false;
        }
        if self.lcdsc.to_bits() != o.lcdsc.to_bits() {
            return false;
        }
        if self.lcdscb.to_bits() != o.lcdscb.to_bits() {
            return false;
        }
        if self.lcdscd.to_bits() != o.lcdscd.to_bits() {
            return false;
        }
        if self.lcit.to_bits() != o.lcit.to_bits() {
            return false;
        }
        if self.lnfactor.to_bits() != o.lnfactor.to_bits() {
            return false;
        }
        if self.lxj.to_bits() != o.lxj.to_bits() {
            return false;
        }
        if self.lvsat.to_bits() != o.lvsat.to_bits() {
            return false;
        }
        if self.lat.to_bits() != o.lat.to_bits() {
            return false;
        }
        if self.la0.to_bits() != o.la0.to_bits() {
            return false;
        }
        if self.lags.to_bits() != o.lags.to_bits() {
            return false;
        }
        if self.la1.to_bits() != o.la1.to_bits() {
            return false;
        }
        if self.la2.to_bits() != o.la2.to_bits() {
            return false;
        }
        if self.lketa.to_bits() != o.lketa.to_bits() {
            return false;
        }
        if self.lnsub.to_bits() != o.lnsub.to_bits() {
            return false;
        }
        if self.lndep.to_bits() != o.lndep.to_bits() {
            return false;
        }
        if self.lnsd.to_bits() != o.lnsd.to_bits() {
            return false;
        }
        if self.lphin.to_bits() != o.lphin.to_bits() {
            return false;
        }
        if self.lngate.to_bits() != o.lngate.to_bits() {
            return false;
        }
        if self.lgamma1.to_bits() != o.lgamma1.to_bits() {
            return false;
        }
        if self.lgamma2.to_bits() != o.lgamma2.to_bits() {
            return false;
        }
        if self.lvbx.to_bits() != o.lvbx.to_bits() {
            return false;
        }
        if self.lvbm.to_bits() != o.lvbm.to_bits() {
            return false;
        }
        if self.lxt.to_bits() != o.lxt.to_bits() {
            return false;
        }
        if self.lk1.to_bits() != o.lk1.to_bits() {
            return false;
        }
        if self.lkt1.to_bits() != o.lkt1.to_bits() {
            return false;
        }
        if self.lkt1l.to_bits() != o.lkt1l.to_bits() {
            return false;
        }
        if self.lkt2.to_bits() != o.lkt2.to_bits() {
            return false;
        }
        if self.lk2.to_bits() != o.lk2.to_bits() {
            return false;
        }
        if self.lk3.to_bits() != o.lk3.to_bits() {
            return false;
        }
        if self.lk3b.to_bits() != o.lk3b.to_bits() {
            return false;
        }
        if self.lw0.to_bits() != o.lw0.to_bits() {
            return false;
        }
        if self.ldvtp0.to_bits() != o.ldvtp0.to_bits() {
            return false;
        }
        if self.ldvtp1.to_bits() != o.ldvtp1.to_bits() {
            return false;
        }
        if self.llpe0.to_bits() != o.llpe0.to_bits() {
            return false;
        }
        if self.llpeb.to_bits() != o.llpeb.to_bits() {
            return false;
        }
        if self.ldvt0.to_bits() != o.ldvt0.to_bits() {
            return false;
        }
        if self.ldvt1.to_bits() != o.ldvt1.to_bits() {
            return false;
        }
        if self.ldvt2.to_bits() != o.ldvt2.to_bits() {
            return false;
        }
        if self.ldvt0w.to_bits() != o.ldvt0w.to_bits() {
            return false;
        }
        if self.ldvt1w.to_bits() != o.ldvt1w.to_bits() {
            return false;
        }
        if self.ldvt2w.to_bits() != o.ldvt2w.to_bits() {
            return false;
        }
        if self.ldrout.to_bits() != o.ldrout.to_bits() {
            return false;
        }
        if self.ldsub.to_bits() != o.ldsub.to_bits() {
            return false;
        }
        if self.lvth0.to_bits() != o.lvth0.to_bits() {
            return false;
        }
        if self.lua.to_bits() != o.lua.to_bits() {
            return false;
        }
        if self.lua1.to_bits() != o.lua1.to_bits() {
            return false;
        }
        if self.lub.to_bits() != o.lub.to_bits() {
            return false;
        }
        if self.lub1.to_bits() != o.lub1.to_bits() {
            return false;
        }
        if self.luc.to_bits() != o.luc.to_bits() {
            return false;
        }
        if self.luc1.to_bits() != o.luc1.to_bits() {
            return false;
        }
        if self.lud.to_bits() != o.lud.to_bits() {
            return false;
        }
        if self.lud1.to_bits() != o.lud1.to_bits() {
            return false;
        }
        if self.lup.to_bits() != o.lup.to_bits() {
            return false;
        }
        if self.llp.to_bits() != o.llp.to_bits() {
            return false;
        }
        if self.lu0.to_bits() != o.lu0.to_bits() {
            return false;
        }
        if self.leu.to_bits() != o.leu.to_bits() {
            return false;
        }
        if self.lute.to_bits() != o.lute.to_bits() {
            return false;
        }
        if self.lvoff.to_bits() != o.lvoff.to_bits() {
            return false;
        }
        if self.ltvoff.to_bits() != o.ltvoff.to_bits() {
            return false;
        }
        if self.lminv.to_bits() != o.lminv.to_bits() {
            return false;
        }
        if self.lminvcv.to_bits() != o.lminvcv.to_bits() {
            return false;
        }
        if self.ldelta.to_bits() != o.ldelta.to_bits() {
            return false;
        }
        if self.lrdsw.to_bits() != o.lrdsw.to_bits() {
            return false;
        }
        if self.lrsw.to_bits() != o.lrsw.to_bits() {
            return false;
        }
        if self.lrdw.to_bits() != o.lrdw.to_bits() {
            return false;
        }
        if self.lprwg.to_bits() != o.lprwg.to_bits() {
            return false;
        }
        if self.lprwb.to_bits() != o.lprwb.to_bits() {
            return false;
        }
        if self.lprt.to_bits() != o.lprt.to_bits() {
            return false;
        }
        if self.leta0.to_bits() != o.leta0.to_bits() {
            return false;
        }
        if self.letab.to_bits() != o.letab.to_bits() {
            return false;
        }
        if self.lpclm.to_bits() != o.lpclm.to_bits() {
            return false;
        }
        if self.lpdibl1.to_bits() != o.lpdibl1.to_bits() {
            return false;
        }
        if self.lpdibl2.to_bits() != o.lpdibl2.to_bits() {
            return false;
        }
        if self.lpdiblb.to_bits() != o.lpdiblb.to_bits() {
            return false;
        }
        if self.lfprout.to_bits() != o.lfprout.to_bits() {
            return false;
        }
        if self.lpdits.to_bits() != o.lpdits.to_bits() {
            return false;
        }
        if self.lpditsd.to_bits() != o.lpditsd.to_bits() {
            return false;
        }
        if self.lpscbe1.to_bits() != o.lpscbe1.to_bits() {
            return false;
        }
        if self.lpscbe2.to_bits() != o.lpscbe2.to_bits() {
            return false;
        }
        if self.lpvag.to_bits() != o.lpvag.to_bits() {
            return false;
        }
        if self.lwr.to_bits() != o.lwr.to_bits() {
            return false;
        }
        if self.ldwg.to_bits() != o.ldwg.to_bits() {
            return false;
        }
        if self.ldwb.to_bits() != o.ldwb.to_bits() {
            return false;
        }
        if self.lb0.to_bits() != o.lb0.to_bits() {
            return false;
        }
        if self.lb1.to_bits() != o.lb1.to_bits() {
            return false;
        }
        if self.lalpha0.to_bits() != o.lalpha0.to_bits() {
            return false;
        }
        if self.lalpha1.to_bits() != o.lalpha1.to_bits() {
            return false;
        }
        if self.lbeta0.to_bits() != o.lbeta0.to_bits() {
            return false;
        }
        if self.lvfb.to_bits() != o.lvfb.to_bits() {
            return false;
        }
        if self.lagidl.to_bits() != o.lagidl.to_bits() {
            return false;
        }
        if self.lbgidl.to_bits() != o.lbgidl.to_bits() {
            return false;
        }
        if self.lcgidl.to_bits() != o.lcgidl.to_bits() {
            return false;
        }
        if self.legidl.to_bits() != o.legidl.to_bits() {
            return false;
        }
        if self.lagisl.to_bits() != o.lagisl.to_bits() {
            return false;
        }
        if self.lbgisl.to_bits() != o.lbgisl.to_bits() {
            return false;
        }
        if self.lcgisl.to_bits() != o.lcgisl.to_bits() {
            return false;
        }
        if self.legisl.to_bits() != o.legisl.to_bits() {
            return false;
        }
        if self.laigc.to_bits() != o.laigc.to_bits() {
            return false;
        }
        if self.lbigc.to_bits() != o.lbigc.to_bits() {
            return false;
        }
        if self.lcigc.to_bits() != o.lcigc.to_bits() {
            return false;
        }
        if self.laigsd.to_bits() != o.laigsd.to_bits() {
            return false;
        }
        if self.lbigsd.to_bits() != o.lbigsd.to_bits() {
            return false;
        }
        if self.lcigsd.to_bits() != o.lcigsd.to_bits() {
            return false;
        }
        if self.laigs.to_bits() != o.laigs.to_bits() {
            return false;
        }
        if self.lbigs.to_bits() != o.lbigs.to_bits() {
            return false;
        }
        if self.lcigs.to_bits() != o.lcigs.to_bits() {
            return false;
        }
        if self.laigd.to_bits() != o.laigd.to_bits() {
            return false;
        }
        if self.lbigd.to_bits() != o.lbigd.to_bits() {
            return false;
        }
        if self.lcigd.to_bits() != o.lcigd.to_bits() {
            return false;
        }
        if self.laigbacc.to_bits() != o.laigbacc.to_bits() {
            return false;
        }
        if self.lbigbacc.to_bits() != o.lbigbacc.to_bits() {
            return false;
        }
        if self.lcigbacc.to_bits() != o.lcigbacc.to_bits() {
            return false;
        }
        if self.laigbinv.to_bits() != o.laigbinv.to_bits() {
            return false;
        }
        if self.lbigbinv.to_bits() != o.lbigbinv.to_bits() {
            return false;
        }
        if self.lcigbinv.to_bits() != o.lcigbinv.to_bits() {
            return false;
        }
        if self.lnigc.to_bits() != o.lnigc.to_bits() {
            return false;
        }
        if self.lnigbacc.to_bits() != o.lnigbacc.to_bits() {
            return false;
        }
        if self.lnigbinv.to_bits() != o.lnigbinv.to_bits() {
            return false;
        }
        if self.lntox.to_bits() != o.lntox.to_bits() {
            return false;
        }
        if self.leigbinv.to_bits() != o.leigbinv.to_bits() {
            return false;
        }
        if self.lpigcd.to_bits() != o.lpigcd.to_bits() {
            return false;
        }
        if self.lpoxedge.to_bits() != o.lpoxedge.to_bits() {
            return false;
        }
        if self.lxrcrg1.to_bits() != o.lxrcrg1.to_bits() {
            return false;
        }
        if self.lxrcrg2.to_bits() != o.lxrcrg2.to_bits() {
            return false;
        }
        if self.llambda.to_bits() != o.llambda.to_bits() {
            return false;
        }
        if self.lvtl.to_bits() != o.lvtl.to_bits() {
            return false;
        }
        if self.lxn.to_bits() != o.lxn.to_bits() {
            return false;
        }
        if self.lvfbsdoff.to_bits() != o.lvfbsdoff.to_bits() {
            return false;
        }
        if self.ltvfbsdoff.to_bits() != o.ltvfbsdoff.to_bits() {
            return false;
        }
        if self.lcgsl.to_bits() != o.lcgsl.to_bits() {
            return false;
        }
        if self.lcgdl.to_bits() != o.lcgdl.to_bits() {
            return false;
        }
        if self.lckappas.to_bits() != o.lckappas.to_bits() {
            return false;
        }
        if self.lckappad.to_bits() != o.lckappad.to_bits() {
            return false;
        }
        if self.lcf.to_bits() != o.lcf.to_bits() {
            return false;
        }
        if self.lclc.to_bits() != o.lclc.to_bits() {
            return false;
        }
        if self.lcle.to_bits() != o.lcle.to_bits() {
            return false;
        }
        if self.lvfbcv.to_bits() != o.lvfbcv.to_bits() {
            return false;
        }
        if self.lnoff.to_bits() != o.lnoff.to_bits() {
            return false;
        }
        if self.lvoffcv.to_bits() != o.lvoffcv.to_bits() {
            return false;
        }
        if self.lacde.to_bits() != o.lacde.to_bits() {
            return false;
        }
        if self.lmoin.to_bits() != o.lmoin.to_bits() {
            return false;
        }
        if self.wcdsc.to_bits() != o.wcdsc.to_bits() {
            return false;
        }
        if self.wcdscb.to_bits() != o.wcdscb.to_bits() {
            return false;
        }
        if self.wcdscd.to_bits() != o.wcdscd.to_bits() {
            return false;
        }
        if self.wcit.to_bits() != o.wcit.to_bits() {
            return false;
        }
        if self.wnfactor.to_bits() != o.wnfactor.to_bits() {
            return false;
        }
        if self.wxj.to_bits() != o.wxj.to_bits() {
            return false;
        }
        if self.wvsat.to_bits() != o.wvsat.to_bits() {
            return false;
        }
        if self.wat.to_bits() != o.wat.to_bits() {
            return false;
        }
        if self.wa0.to_bits() != o.wa0.to_bits() {
            return false;
        }
        if self.wags.to_bits() != o.wags.to_bits() {
            return false;
        }
        if self.wa1.to_bits() != o.wa1.to_bits() {
            return false;
        }
        if self.wa2.to_bits() != o.wa2.to_bits() {
            return false;
        }
        if self.wketa.to_bits() != o.wketa.to_bits() {
            return false;
        }
        if self.wnsub.to_bits() != o.wnsub.to_bits() {
            return false;
        }
        if self.wndep.to_bits() != o.wndep.to_bits() {
            return false;
        }
        if self.wnsd.to_bits() != o.wnsd.to_bits() {
            return false;
        }
        if self.wphin.to_bits() != o.wphin.to_bits() {
            return false;
        }
        if self.wngate.to_bits() != o.wngate.to_bits() {
            return false;
        }
        if self.wgamma1.to_bits() != o.wgamma1.to_bits() {
            return false;
        }
        if self.wgamma2.to_bits() != o.wgamma2.to_bits() {
            return false;
        }
        if self.wvbx.to_bits() != o.wvbx.to_bits() {
            return false;
        }
        if self.wvbm.to_bits() != o.wvbm.to_bits() {
            return false;
        }
        if self.wxt.to_bits() != o.wxt.to_bits() {
            return false;
        }
        if self.wk1.to_bits() != o.wk1.to_bits() {
            return false;
        }
        if self.wkt1.to_bits() != o.wkt1.to_bits() {
            return false;
        }
        if self.wkt1l.to_bits() != o.wkt1l.to_bits() {
            return false;
        }
        if self.wkt2.to_bits() != o.wkt2.to_bits() {
            return false;
        }
        if self.wk2.to_bits() != o.wk2.to_bits() {
            return false;
        }
        if self.wk3.to_bits() != o.wk3.to_bits() {
            return false;
        }
        if self.wk3b.to_bits() != o.wk3b.to_bits() {
            return false;
        }
        if self.ww0.to_bits() != o.ww0.to_bits() {
            return false;
        }
        if self.wdvtp0.to_bits() != o.wdvtp0.to_bits() {
            return false;
        }
        if self.wdvtp1.to_bits() != o.wdvtp1.to_bits() {
            return false;
        }
        if self.wlpe0.to_bits() != o.wlpe0.to_bits() {
            return false;
        }
        if self.wlpeb.to_bits() != o.wlpeb.to_bits() {
            return false;
        }
        if self.wdvt0.to_bits() != o.wdvt0.to_bits() {
            return false;
        }
        if self.wdvt1.to_bits() != o.wdvt1.to_bits() {
            return false;
        }
        if self.wdvt2.to_bits() != o.wdvt2.to_bits() {
            return false;
        }
        if self.wdvt0w.to_bits() != o.wdvt0w.to_bits() {
            return false;
        }
        if self.wdvt1w.to_bits() != o.wdvt1w.to_bits() {
            return false;
        }
        if self.wdvt2w.to_bits() != o.wdvt2w.to_bits() {
            return false;
        }
        if self.wdrout.to_bits() != o.wdrout.to_bits() {
            return false;
        }
        if self.wdsub.to_bits() != o.wdsub.to_bits() {
            return false;
        }
        if self.wvth0.to_bits() != o.wvth0.to_bits() {
            return false;
        }
        if self.wua.to_bits() != o.wua.to_bits() {
            return false;
        }
        if self.wua1.to_bits() != o.wua1.to_bits() {
            return false;
        }
        if self.wub.to_bits() != o.wub.to_bits() {
            return false;
        }
        if self.wub1.to_bits() != o.wub1.to_bits() {
            return false;
        }
        if self.wuc.to_bits() != o.wuc.to_bits() {
            return false;
        }
        if self.wuc1.to_bits() != o.wuc1.to_bits() {
            return false;
        }
        if self.wud.to_bits() != o.wud.to_bits() {
            return false;
        }
        if self.wud1.to_bits() != o.wud1.to_bits() {
            return false;
        }
        if self.wup.to_bits() != o.wup.to_bits() {
            return false;
        }
        if self.wlp.to_bits() != o.wlp.to_bits() {
            return false;
        }
        if self.wu0.to_bits() != o.wu0.to_bits() {
            return false;
        }
        if self.weu.to_bits() != o.weu.to_bits() {
            return false;
        }
        if self.wute.to_bits() != o.wute.to_bits() {
            return false;
        }
        if self.wvoff.to_bits() != o.wvoff.to_bits() {
            return false;
        }
        if self.wtvoff.to_bits() != o.wtvoff.to_bits() {
            return false;
        }
        if self.wminv.to_bits() != o.wminv.to_bits() {
            return false;
        }
        if self.wminvcv.to_bits() != o.wminvcv.to_bits() {
            return false;
        }
        if self.wdelta.to_bits() != o.wdelta.to_bits() {
            return false;
        }
        if self.wrdsw.to_bits() != o.wrdsw.to_bits() {
            return false;
        }
        if self.wrsw.to_bits() != o.wrsw.to_bits() {
            return false;
        }
        if self.wrdw.to_bits() != o.wrdw.to_bits() {
            return false;
        }
        if self.wprwg.to_bits() != o.wprwg.to_bits() {
            return false;
        }
        if self.wprwb.to_bits() != o.wprwb.to_bits() {
            return false;
        }
        if self.wprt.to_bits() != o.wprt.to_bits() {
            return false;
        }
        if self.weta0.to_bits() != o.weta0.to_bits() {
            return false;
        }
        if self.wetab.to_bits() != o.wetab.to_bits() {
            return false;
        }
        if self.wpclm.to_bits() != o.wpclm.to_bits() {
            return false;
        }
        if self.wpdibl1.to_bits() != o.wpdibl1.to_bits() {
            return false;
        }
        if self.wpdibl2.to_bits() != o.wpdibl2.to_bits() {
            return false;
        }
        if self.wpdiblb.to_bits() != o.wpdiblb.to_bits() {
            return false;
        }
        if self.wfprout.to_bits() != o.wfprout.to_bits() {
            return false;
        }
        if self.wpdits.to_bits() != o.wpdits.to_bits() {
            return false;
        }
        if self.wpditsd.to_bits() != o.wpditsd.to_bits() {
            return false;
        }
        if self.wpscbe1.to_bits() != o.wpscbe1.to_bits() {
            return false;
        }
        if self.wpscbe2.to_bits() != o.wpscbe2.to_bits() {
            return false;
        }
        if self.wpvag.to_bits() != o.wpvag.to_bits() {
            return false;
        }
        if self.wwr.to_bits() != o.wwr.to_bits() {
            return false;
        }
        if self.wdwg.to_bits() != o.wdwg.to_bits() {
            return false;
        }
        if self.wdwb.to_bits() != o.wdwb.to_bits() {
            return false;
        }
        if self.wb0.to_bits() != o.wb0.to_bits() {
            return false;
        }
        if self.wb1.to_bits() != o.wb1.to_bits() {
            return false;
        }
        if self.walpha0.to_bits() != o.walpha0.to_bits() {
            return false;
        }
        if self.walpha1.to_bits() != o.walpha1.to_bits() {
            return false;
        }
        if self.wbeta0.to_bits() != o.wbeta0.to_bits() {
            return false;
        }
        if self.wvfb.to_bits() != o.wvfb.to_bits() {
            return false;
        }
        if self.wagidl.to_bits() != o.wagidl.to_bits() {
            return false;
        }
        if self.wbgidl.to_bits() != o.wbgidl.to_bits() {
            return false;
        }
        if self.wcgidl.to_bits() != o.wcgidl.to_bits() {
            return false;
        }
        if self.wegidl.to_bits() != o.wegidl.to_bits() {
            return false;
        }
        if self.wagisl.to_bits() != o.wagisl.to_bits() {
            return false;
        }
        if self.wbgisl.to_bits() != o.wbgisl.to_bits() {
            return false;
        }
        if self.wcgisl.to_bits() != o.wcgisl.to_bits() {
            return false;
        }
        if self.wegisl.to_bits() != o.wegisl.to_bits() {
            return false;
        }
        if self.waigc.to_bits() != o.waigc.to_bits() {
            return false;
        }
        if self.wbigc.to_bits() != o.wbigc.to_bits() {
            return false;
        }
        if self.wcigc.to_bits() != o.wcigc.to_bits() {
            return false;
        }
        if self.waigsd.to_bits() != o.waigsd.to_bits() {
            return false;
        }
        if self.wbigsd.to_bits() != o.wbigsd.to_bits() {
            return false;
        }
        if self.wcigsd.to_bits() != o.wcigsd.to_bits() {
            return false;
        }
        if self.waigs.to_bits() != o.waigs.to_bits() {
            return false;
        }
        if self.wbigs.to_bits() != o.wbigs.to_bits() {
            return false;
        }
        if self.wcigs.to_bits() != o.wcigs.to_bits() {
            return false;
        }
        if self.waigd.to_bits() != o.waigd.to_bits() {
            return false;
        }
        if self.wbigd.to_bits() != o.wbigd.to_bits() {
            return false;
        }
        if self.wcigd.to_bits() != o.wcigd.to_bits() {
            return false;
        }
        if self.waigbacc.to_bits() != o.waigbacc.to_bits() {
            return false;
        }
        if self.wbigbacc.to_bits() != o.wbigbacc.to_bits() {
            return false;
        }
        if self.wcigbacc.to_bits() != o.wcigbacc.to_bits() {
            return false;
        }
        if self.waigbinv.to_bits() != o.waigbinv.to_bits() {
            return false;
        }
        if self.wbigbinv.to_bits() != o.wbigbinv.to_bits() {
            return false;
        }
        if self.wcigbinv.to_bits() != o.wcigbinv.to_bits() {
            return false;
        }
        if self.wnigc.to_bits() != o.wnigc.to_bits() {
            return false;
        }
        if self.wnigbacc.to_bits() != o.wnigbacc.to_bits() {
            return false;
        }
        if self.wnigbinv.to_bits() != o.wnigbinv.to_bits() {
            return false;
        }
        if self.wntox.to_bits() != o.wntox.to_bits() {
            return false;
        }
        if self.weigbinv.to_bits() != o.weigbinv.to_bits() {
            return false;
        }
        if self.wpigcd.to_bits() != o.wpigcd.to_bits() {
            return false;
        }
        if self.wpoxedge.to_bits() != o.wpoxedge.to_bits() {
            return false;
        }
        if self.wxrcrg1.to_bits() != o.wxrcrg1.to_bits() {
            return false;
        }
        if self.wxrcrg2.to_bits() != o.wxrcrg2.to_bits() {
            return false;
        }
        if self.wlambda.to_bits() != o.wlambda.to_bits() {
            return false;
        }
        if self.wvtl.to_bits() != o.wvtl.to_bits() {
            return false;
        }
        if self.wxn.to_bits() != o.wxn.to_bits() {
            return false;
        }
        if self.wvfbsdoff.to_bits() != o.wvfbsdoff.to_bits() {
            return false;
        }
        if self.wtvfbsdoff.to_bits() != o.wtvfbsdoff.to_bits() {
            return false;
        }
        if self.wcgsl.to_bits() != o.wcgsl.to_bits() {
            return false;
        }
        if self.wcgdl.to_bits() != o.wcgdl.to_bits() {
            return false;
        }
        if self.wckappas.to_bits() != o.wckappas.to_bits() {
            return false;
        }
        if self.wckappad.to_bits() != o.wckappad.to_bits() {
            return false;
        }
        if self.wcf.to_bits() != o.wcf.to_bits() {
            return false;
        }
        if self.wclc.to_bits() != o.wclc.to_bits() {
            return false;
        }
        if self.wcle.to_bits() != o.wcle.to_bits() {
            return false;
        }
        if self.wvfbcv.to_bits() != o.wvfbcv.to_bits() {
            return false;
        }
        if self.wnoff.to_bits() != o.wnoff.to_bits() {
            return false;
        }
        if self.wvoffcv.to_bits() != o.wvoffcv.to_bits() {
            return false;
        }
        if self.wacde.to_bits() != o.wacde.to_bits() {
            return false;
        }
        if self.wmoin.to_bits() != o.wmoin.to_bits() {
            return false;
        }
        if self.pcdsc.to_bits() != o.pcdsc.to_bits() {
            return false;
        }
        if self.pcdscb.to_bits() != o.pcdscb.to_bits() {
            return false;
        }
        if self.pcdscd.to_bits() != o.pcdscd.to_bits() {
            return false;
        }
        if self.pcit.to_bits() != o.pcit.to_bits() {
            return false;
        }
        if self.pnfactor.to_bits() != o.pnfactor.to_bits() {
            return false;
        }
        if self.pxj.to_bits() != o.pxj.to_bits() {
            return false;
        }
        if self.pvsat.to_bits() != o.pvsat.to_bits() {
            return false;
        }
        if self.pat.to_bits() != o.pat.to_bits() {
            return false;
        }
        if self.pa0.to_bits() != o.pa0.to_bits() {
            return false;
        }
        if self.pags.to_bits() != o.pags.to_bits() {
            return false;
        }
        if self.pa1.to_bits() != o.pa1.to_bits() {
            return false;
        }
        if self.pa2.to_bits() != o.pa2.to_bits() {
            return false;
        }
        if self.pketa.to_bits() != o.pketa.to_bits() {
            return false;
        }
        if self.pnsub.to_bits() != o.pnsub.to_bits() {
            return false;
        }
        if self.pndep.to_bits() != o.pndep.to_bits() {
            return false;
        }
        if self.pnsd.to_bits() != o.pnsd.to_bits() {
            return false;
        }
        if self.pphin.to_bits() != o.pphin.to_bits() {
            return false;
        }
        if self.pngate.to_bits() != o.pngate.to_bits() {
            return false;
        }
        if self.pgamma1.to_bits() != o.pgamma1.to_bits() {
            return false;
        }
        if self.pgamma2.to_bits() != o.pgamma2.to_bits() {
            return false;
        }
        if self.pvbx.to_bits() != o.pvbx.to_bits() {
            return false;
        }
        if self.pvbm.to_bits() != o.pvbm.to_bits() {
            return false;
        }
        if self.pxt.to_bits() != o.pxt.to_bits() {
            return false;
        }
        if self.pk1.to_bits() != o.pk1.to_bits() {
            return false;
        }
        if self.pkt1.to_bits() != o.pkt1.to_bits() {
            return false;
        }
        if self.pkt1l.to_bits() != o.pkt1l.to_bits() {
            return false;
        }
        if self.pkt2.to_bits() != o.pkt2.to_bits() {
            return false;
        }
        if self.pk2.to_bits() != o.pk2.to_bits() {
            return false;
        }
        if self.pk3.to_bits() != o.pk3.to_bits() {
            return false;
        }
        if self.pk3b.to_bits() != o.pk3b.to_bits() {
            return false;
        }
        if self.pw0.to_bits() != o.pw0.to_bits() {
            return false;
        }
        if self.pdvtp0.to_bits() != o.pdvtp0.to_bits() {
            return false;
        }
        if self.pdvtp1.to_bits() != o.pdvtp1.to_bits() {
            return false;
        }
        if self.plpe0.to_bits() != o.plpe0.to_bits() {
            return false;
        }
        if self.plpeb.to_bits() != o.plpeb.to_bits() {
            return false;
        }
        if self.pdvt0.to_bits() != o.pdvt0.to_bits() {
            return false;
        }
        if self.pdvt1.to_bits() != o.pdvt1.to_bits() {
            return false;
        }
        if self.pdvt2.to_bits() != o.pdvt2.to_bits() {
            return false;
        }
        if self.pdvt0w.to_bits() != o.pdvt0w.to_bits() {
            return false;
        }
        if self.pdvt1w.to_bits() != o.pdvt1w.to_bits() {
            return false;
        }
        if self.pdvt2w.to_bits() != o.pdvt2w.to_bits() {
            return false;
        }
        if self.pdrout.to_bits() != o.pdrout.to_bits() {
            return false;
        }
        if self.pdsub.to_bits() != o.pdsub.to_bits() {
            return false;
        }
        if self.pvth0.to_bits() != o.pvth0.to_bits() {
            return false;
        }
        if self.pua.to_bits() != o.pua.to_bits() {
            return false;
        }
        if self.pua1.to_bits() != o.pua1.to_bits() {
            return false;
        }
        if self.pub_.to_bits() != o.pub_.to_bits() {
            return false;
        }
        if self.pub1.to_bits() != o.pub1.to_bits() {
            return false;
        }
        if self.puc.to_bits() != o.puc.to_bits() {
            return false;
        }
        if self.puc1.to_bits() != o.puc1.to_bits() {
            return false;
        }
        if self.pud.to_bits() != o.pud.to_bits() {
            return false;
        }
        if self.pud1.to_bits() != o.pud1.to_bits() {
            return false;
        }
        if self.pup.to_bits() != o.pup.to_bits() {
            return false;
        }
        if self.plp.to_bits() != o.plp.to_bits() {
            return false;
        }
        if self.pu0.to_bits() != o.pu0.to_bits() {
            return false;
        }
        if self.peu.to_bits() != o.peu.to_bits() {
            return false;
        }
        if self.pute.to_bits() != o.pute.to_bits() {
            return false;
        }
        if self.pvoff.to_bits() != o.pvoff.to_bits() {
            return false;
        }
        if self.ptvoff.to_bits() != o.ptvoff.to_bits() {
            return false;
        }
        if self.pminv.to_bits() != o.pminv.to_bits() {
            return false;
        }
        if self.pminvcv.to_bits() != o.pminvcv.to_bits() {
            return false;
        }
        if self.pdelta.to_bits() != o.pdelta.to_bits() {
            return false;
        }
        if self.prdsw.to_bits() != o.prdsw.to_bits() {
            return false;
        }
        if self.prsw.to_bits() != o.prsw.to_bits() {
            return false;
        }
        if self.prdw.to_bits() != o.prdw.to_bits() {
            return false;
        }
        if self.pprwg.to_bits() != o.pprwg.to_bits() {
            return false;
        }
        if self.pprwb.to_bits() != o.pprwb.to_bits() {
            return false;
        }
        if self.pprt.to_bits() != o.pprt.to_bits() {
            return false;
        }
        if self.peta0.to_bits() != o.peta0.to_bits() {
            return false;
        }
        if self.petab.to_bits() != o.petab.to_bits() {
            return false;
        }
        if self.ppclm.to_bits() != o.ppclm.to_bits() {
            return false;
        }
        if self.ppdibl1.to_bits() != o.ppdibl1.to_bits() {
            return false;
        }
        if self.ppdibl2.to_bits() != o.ppdibl2.to_bits() {
            return false;
        }
        if self.ppdiblb.to_bits() != o.ppdiblb.to_bits() {
            return false;
        }
        if self.pfprout.to_bits() != o.pfprout.to_bits() {
            return false;
        }
        if self.ppdits.to_bits() != o.ppdits.to_bits() {
            return false;
        }
        if self.ppditsd.to_bits() != o.ppditsd.to_bits() {
            return false;
        }
        if self.ppscbe1.to_bits() != o.ppscbe1.to_bits() {
            return false;
        }
        if self.ppscbe2.to_bits() != o.ppscbe2.to_bits() {
            return false;
        }
        if self.ppvag.to_bits() != o.ppvag.to_bits() {
            return false;
        }
        if self.pwr.to_bits() != o.pwr.to_bits() {
            return false;
        }
        if self.pdwg.to_bits() != o.pdwg.to_bits() {
            return false;
        }
        if self.pdwb.to_bits() != o.pdwb.to_bits() {
            return false;
        }
        if self.pb0.to_bits() != o.pb0.to_bits() {
            return false;
        }
        if self.pb1.to_bits() != o.pb1.to_bits() {
            return false;
        }
        if self.palpha0.to_bits() != o.palpha0.to_bits() {
            return false;
        }
        if self.palpha1.to_bits() != o.palpha1.to_bits() {
            return false;
        }
        if self.pbeta0.to_bits() != o.pbeta0.to_bits() {
            return false;
        }
        if self.pvfb.to_bits() != o.pvfb.to_bits() {
            return false;
        }
        if self.pagidl.to_bits() != o.pagidl.to_bits() {
            return false;
        }
        if self.pbgidl.to_bits() != o.pbgidl.to_bits() {
            return false;
        }
        if self.pcgidl.to_bits() != o.pcgidl.to_bits() {
            return false;
        }
        if self.pegidl.to_bits() != o.pegidl.to_bits() {
            return false;
        }
        if self.pagisl.to_bits() != o.pagisl.to_bits() {
            return false;
        }
        if self.pbgisl.to_bits() != o.pbgisl.to_bits() {
            return false;
        }
        if self.pcgisl.to_bits() != o.pcgisl.to_bits() {
            return false;
        }
        if self.pegisl.to_bits() != o.pegisl.to_bits() {
            return false;
        }
        if self.paigc.to_bits() != o.paigc.to_bits() {
            return false;
        }
        if self.pbigc.to_bits() != o.pbigc.to_bits() {
            return false;
        }
        if self.pcigc.to_bits() != o.pcigc.to_bits() {
            return false;
        }
        if self.paigsd.to_bits() != o.paigsd.to_bits() {
            return false;
        }
        if self.pbigsd.to_bits() != o.pbigsd.to_bits() {
            return false;
        }
        if self.pcigsd.to_bits() != o.pcigsd.to_bits() {
            return false;
        }
        if self.paigs.to_bits() != o.paigs.to_bits() {
            return false;
        }
        if self.pbigs.to_bits() != o.pbigs.to_bits() {
            return false;
        }
        if self.pcigs.to_bits() != o.pcigs.to_bits() {
            return false;
        }
        if self.paigd.to_bits() != o.paigd.to_bits() {
            return false;
        }
        if self.pbigd.to_bits() != o.pbigd.to_bits() {
            return false;
        }
        if self.pcigd.to_bits() != o.pcigd.to_bits() {
            return false;
        }
        if self.paigbacc.to_bits() != o.paigbacc.to_bits() {
            return false;
        }
        if self.pbigbacc.to_bits() != o.pbigbacc.to_bits() {
            return false;
        }
        if self.pcigbacc.to_bits() != o.pcigbacc.to_bits() {
            return false;
        }
        if self.paigbinv.to_bits() != o.paigbinv.to_bits() {
            return false;
        }
        if self.pbigbinv.to_bits() != o.pbigbinv.to_bits() {
            return false;
        }
        if self.pcigbinv.to_bits() != o.pcigbinv.to_bits() {
            return false;
        }
        if self.pnigc.to_bits() != o.pnigc.to_bits() {
            return false;
        }
        if self.pnigbacc.to_bits() != o.pnigbacc.to_bits() {
            return false;
        }
        if self.pnigbinv.to_bits() != o.pnigbinv.to_bits() {
            return false;
        }
        if self.pntox.to_bits() != o.pntox.to_bits() {
            return false;
        }
        if self.peigbinv.to_bits() != o.peigbinv.to_bits() {
            return false;
        }
        if self.ppigcd.to_bits() != o.ppigcd.to_bits() {
            return false;
        }
        if self.ppoxedge.to_bits() != o.ppoxedge.to_bits() {
            return false;
        }
        if self.pxrcrg1.to_bits() != o.pxrcrg1.to_bits() {
            return false;
        }
        if self.pxrcrg2.to_bits() != o.pxrcrg2.to_bits() {
            return false;
        }
        if self.plambda.to_bits() != o.plambda.to_bits() {
            return false;
        }
        if self.pvtl.to_bits() != o.pvtl.to_bits() {
            return false;
        }
        if self.pxn.to_bits() != o.pxn.to_bits() {
            return false;
        }
        if self.pvfbsdoff.to_bits() != o.pvfbsdoff.to_bits() {
            return false;
        }
        if self.ptvfbsdoff.to_bits() != o.ptvfbsdoff.to_bits() {
            return false;
        }
        if self.pcgsl.to_bits() != o.pcgsl.to_bits() {
            return false;
        }
        if self.pcgdl.to_bits() != o.pcgdl.to_bits() {
            return false;
        }
        if self.pckappas.to_bits() != o.pckappas.to_bits() {
            return false;
        }
        if self.pckappad.to_bits() != o.pckappad.to_bits() {
            return false;
        }
        if self.pcf.to_bits() != o.pcf.to_bits() {
            return false;
        }
        if self.pclc.to_bits() != o.pclc.to_bits() {
            return false;
        }
        if self.pcle.to_bits() != o.pcle.to_bits() {
            return false;
        }
        if self.pvfbcv.to_bits() != o.pvfbcv.to_bits() {
            return false;
        }
        if self.pnoff.to_bits() != o.pnoff.to_bits() {
            return false;
        }
        if self.pvoffcv.to_bits() != o.pvoffcv.to_bits() {
            return false;
        }
        if self.pacde.to_bits() != o.pacde.to_bits() {
            return false;
        }
        if self.pmoin.to_bits() != o.pmoin.to_bits() {
            return false;
        }
        if self.tnom.to_bits() != o.tnom.to_bits() {
            return false;
        }
        if self.cgso.to_bits() != o.cgso.to_bits() {
            return false;
        }
        if self.cgdo.to_bits() != o.cgdo.to_bits() {
            return false;
        }
        if self.cgbo.to_bits() != o.cgbo.to_bits() {
            return false;
        }
        if self.xpart.to_bits() != o.xpart.to_bits() {
            return false;
        }
        if self.cfringout.to_bits() != o.cfringout.to_bits() {
            return false;
        }
        if self.cfringmax.to_bits() != o.cfringmax.to_bits() {
            return false;
        }
        if self.sheetresistance.to_bits() != o.sheetresistance.to_bits() {
            return false;
        }
        if self.sjctsatcurdensity.to_bits() != o.sjctsatcurdensity.to_bits() {
            return false;
        }
        if self.djctsatcurdensity.to_bits() != o.djctsatcurdensity.to_bits() {
            return false;
        }
        if self.sjctsidewallsatcurdensity.to_bits() != o.sjctsidewallsatcurdensity.to_bits() {
            return false;
        }
        if self.djctsidewallsatcurdensity.to_bits() != o.djctsidewallsatcurdensity.to_bits() {
            return false;
        }
        if self.sjctgatesidewallsatcurdensity.to_bits() != o.sjctgatesidewallsatcurdensity.to_bits()
        {
            return false;
        }
        if self.djctgatesidewallsatcurdensity.to_bits() != o.djctgatesidewallsatcurdensity.to_bits()
        {
            return false;
        }
        if self.sbulkjctpotential.to_bits() != o.sbulkjctpotential.to_bits() {
            return false;
        }
        if self.dbulkjctpotential.to_bits() != o.dbulkjctpotential.to_bits() {
            return false;
        }
        if self.sbulkjctbotgradingcoeff.to_bits() != o.sbulkjctbotgradingcoeff.to_bits() {
            return false;
        }
        if self.dbulkjctbotgradingcoeff.to_bits() != o.dbulkjctbotgradingcoeff.to_bits() {
            return false;
        }
        if self.sbulkjctsidegradingcoeff.to_bits() != o.sbulkjctsidegradingcoeff.to_bits() {
            return false;
        }
        if self.dbulkjctsidegradingcoeff.to_bits() != o.dbulkjctsidegradingcoeff.to_bits() {
            return false;
        }
        if self.sbulkjctgatesidegradingcoeff.to_bits() != o.sbulkjctgatesidegradingcoeff.to_bits() {
            return false;
        }
        if self.dbulkjctgatesidegradingcoeff.to_bits() != o.dbulkjctgatesidegradingcoeff.to_bits() {
            return false;
        }
        if self.ssidewalljctpotential.to_bits() != o.ssidewalljctpotential.to_bits() {
            return false;
        }
        if self.dsidewalljctpotential.to_bits() != o.dsidewalljctpotential.to_bits() {
            return false;
        }
        if self.sgatesidewalljctpotential.to_bits() != o.sgatesidewalljctpotential.to_bits() {
            return false;
        }
        if self.dgatesidewalljctpotential.to_bits() != o.dgatesidewalljctpotential.to_bits() {
            return false;
        }
        if self.sunitareajctcap.to_bits() != o.sunitareajctcap.to_bits() {
            return false;
        }
        if self.dunitareajctcap.to_bits() != o.dunitareajctcap.to_bits() {
            return false;
        }
        if self.sunitlengthsidewalljctcap.to_bits() != o.sunitlengthsidewalljctcap.to_bits() {
            return false;
        }
        if self.dunitlengthsidewalljctcap.to_bits() != o.dunitlengthsidewalljctcap.to_bits() {
            return false;
        }
        if self.sunitlengthgatesidewalljctcap.to_bits() != o.sunitlengthgatesidewalljctcap.to_bits()
        {
            return false;
        }
        if self.dunitlengthgatesidewalljctcap.to_bits() != o.dunitlengthgatesidewalljctcap.to_bits()
        {
            return false;
        }
        if self.sjctemissioncoeff.to_bits() != o.sjctemissioncoeff.to_bits() {
            return false;
        }
        if self.djctemissioncoeff.to_bits() != o.djctemissioncoeff.to_bits() {
            return false;
        }
        if self.sjcttempexponent.to_bits() != o.sjcttempexponent.to_bits() {
            return false;
        }
        if self.djcttempexponent.to_bits() != o.djcttempexponent.to_bits() {
            return false;
        }
        if self.njtsstemp.to_bits() != o.njtsstemp.to_bits() {
            return false;
        }
        if self.njtsswstemp.to_bits() != o.njtsswstemp.to_bits() {
            return false;
        }
        if self.njtsswgstemp.to_bits() != o.njtsswgstemp.to_bits() {
            return false;
        }
        if self.njtsdtemp.to_bits() != o.njtsdtemp.to_bits() {
            return false;
        }
        if self.njtsswdtemp.to_bits() != o.njtsswdtemp.to_bits() {
            return false;
        }
        if self.njtsswgdtemp.to_bits() != o.njtsswgdtemp.to_bits() {
            return false;
        }
        if self.lint.to_bits() != o.lint.to_bits() {
            return false;
        }
        if self.ll.to_bits() != o.ll.to_bits() {
            return false;
        }
        if self.llc.to_bits() != o.llc.to_bits() {
            return false;
        }
        if self.lln.to_bits() != o.lln.to_bits() {
            return false;
        }
        if self.lw.to_bits() != o.lw.to_bits() {
            return false;
        }
        if self.lwc.to_bits() != o.lwc.to_bits() {
            return false;
        }
        if self.lwn.to_bits() != o.lwn.to_bits() {
            return false;
        }
        if self.lwl.to_bits() != o.lwl.to_bits() {
            return false;
        }
        if self.lwlc.to_bits() != o.lwlc.to_bits() {
            return false;
        }
        if self.lmin.to_bits() != o.lmin.to_bits() {
            return false;
        }
        if self.lmax.to_bits() != o.lmax.to_bits() {
            return false;
        }
        if self.wint.to_bits() != o.wint.to_bits() {
            return false;
        }
        if self.wl.to_bits() != o.wl.to_bits() {
            return false;
        }
        if self.wlc.to_bits() != o.wlc.to_bits() {
            return false;
        }
        if self.wln.to_bits() != o.wln.to_bits() {
            return false;
        }
        if self.ww.to_bits() != o.ww.to_bits() {
            return false;
        }
        if self.wwc.to_bits() != o.wwc.to_bits() {
            return false;
        }
        if self.wwn.to_bits() != o.wwn.to_bits() {
            return false;
        }
        if self.wwl.to_bits() != o.wwl.to_bits() {
            return false;
        }
        if self.wwlc.to_bits() != o.wwlc.to_bits() {
            return false;
        }
        if self.wmin.to_bits() != o.wmin.to_bits() {
            return false;
        }
        if self.wmax.to_bits() != o.wmax.to_bits() {
            return false;
        }
        if self.saref.to_bits() != o.saref.to_bits() {
            return false;
        }
        if self.sbref.to_bits() != o.sbref.to_bits() {
            return false;
        }
        if self.wlod.to_bits() != o.wlod.to_bits() {
            return false;
        }
        if self.ku0.to_bits() != o.ku0.to_bits() {
            return false;
        }
        if self.kvsat.to_bits() != o.kvsat.to_bits() {
            return false;
        }
        if self.kvth0.to_bits() != o.kvth0.to_bits() {
            return false;
        }
        if self.tku0.to_bits() != o.tku0.to_bits() {
            return false;
        }
        if self.llodku0.to_bits() != o.llodku0.to_bits() {
            return false;
        }
        if self.wlodku0.to_bits() != o.wlodku0.to_bits() {
            return false;
        }
        if self.llodvth.to_bits() != o.llodvth.to_bits() {
            return false;
        }
        if self.wlodvth.to_bits() != o.wlodvth.to_bits() {
            return false;
        }
        if self.lku0.to_bits() != o.lku0.to_bits() {
            return false;
        }
        if self.wku0.to_bits() != o.wku0.to_bits() {
            return false;
        }
        if self.pku0.to_bits() != o.pku0.to_bits() {
            return false;
        }
        if self.lkvth0.to_bits() != o.lkvth0.to_bits() {
            return false;
        }
        if self.wkvth0.to_bits() != o.wkvth0.to_bits() {
            return false;
        }
        if self.pkvth0.to_bits() != o.pkvth0.to_bits() {
            return false;
        }
        if self.stk2.to_bits() != o.stk2.to_bits() {
            return false;
        }
        if self.lodk2.to_bits() != o.lodk2.to_bits() {
            return false;
        }
        if self.steta0.to_bits() != o.steta0.to_bits() {
            return false;
        }
        if self.lodeta0.to_bits() != o.lodeta0.to_bits() {
            return false;
        }
        if self.web.to_bits() != o.web.to_bits() {
            return false;
        }
        if self.wec.to_bits() != o.wec.to_bits() {
            return false;
        }
        if self.kvth0we.to_bits() != o.kvth0we.to_bits() {
            return false;
        }
        if self.k2we.to_bits() != o.k2we.to_bits() {
            return false;
        }
        if self.ku0we.to_bits() != o.ku0we.to_bits() {
            return false;
        }
        if self.scref.to_bits() != o.scref.to_bits() {
            return false;
        }
        if self.wpemod.to_bits() != o.wpemod.to_bits() {
            return false;
        }
        if self.lkvth0we.to_bits() != o.lkvth0we.to_bits() {
            return false;
        }
        if self.lk2we.to_bits() != o.lk2we.to_bits() {
            return false;
        }
        if self.lku0we.to_bits() != o.lku0we.to_bits() {
            return false;
        }
        if self.wkvth0we.to_bits() != o.wkvth0we.to_bits() {
            return false;
        }
        if self.wk2we.to_bits() != o.wk2we.to_bits() {
            return false;
        }
        if self.wku0we.to_bits() != o.wku0we.to_bits() {
            return false;
        }
        if self.pkvth0we.to_bits() != o.pkvth0we.to_bits() {
            return false;
        }
        if self.pk2we.to_bits() != o.pk2we.to_bits() {
            return false;
        }
        if self.pku0we.to_bits() != o.pku0we.to_bits() {
            return false;
        }
        if self.eg0.to_bits() != o.eg0.to_bits() {
            return false;
        }
        if self.vtm.to_bits() != o.vtm.to_bits() {
            return false;
        }
        if self.vtm0.to_bits() != o.vtm0.to_bits() {
            return false;
        }
        if self.coxe.to_bits() != o.coxe.to_bits() {
            return false;
        }
        if self.coxp.to_bits() != o.coxp.to_bits() {
            return false;
        }
        if self.cof1.to_bits() != o.cof1.to_bits() {
            return false;
        }
        if self.cof2.to_bits() != o.cof2.to_bits() {
            return false;
        }
        if self.cof3.to_bits() != o.cof3.to_bits() {
            return false;
        }
        if self.cof4.to_bits() != o.cof4.to_bits() {
            return false;
        }
        if self.vcrit.to_bits() != o.vcrit.to_bits() {
            return false;
        }
        if self.factor1.to_bits() != o.factor1.to_bits() {
            return false;
        }
        if self.phibs.to_bits() != o.phibs.to_bits() {
            return false;
        }
        if self.phibsws.to_bits() != o.phibsws.to_bits() {
            return false;
        }
        if self.phibswgs.to_bits() != o.phibswgs.to_bits() {
            return false;
        }
        if self.sjcttempsatcurdensity.to_bits() != o.sjcttempsatcurdensity.to_bits() {
            return false;
        }
        if self.sjctsidewalltempsatcurdensity.to_bits() != o.sjctsidewalltempsatcurdensity.to_bits()
        {
            return false;
        }
        if self.sjctgatesidewalltempsatcurdensity.to_bits()
            != o.sjctgatesidewalltempsatcurdensity.to_bits()
        {
            return false;
        }
        if self.phibd.to_bits() != o.phibd.to_bits() {
            return false;
        }
        if self.phibswd.to_bits() != o.phibswd.to_bits() {
            return false;
        }
        if self.phibswgd.to_bits() != o.phibswgd.to_bits() {
            return false;
        }
        if self.djcttempsatcurdensity.to_bits() != o.djcttempsatcurdensity.to_bits() {
            return false;
        }
        if self.djctsidewalltempsatcurdensity.to_bits() != o.djctsidewalltempsatcurdensity.to_bits()
        {
            return false;
        }
        if self.djctgatesidewalltempsatcurdensity.to_bits()
            != o.djctgatesidewalltempsatcurdensity.to_bits()
        {
            return false;
        }
        if self.sunitareatempjctcap.to_bits() != o.sunitareatempjctcap.to_bits() {
            return false;
        }
        if self.dunitareatempjctcap.to_bits() != o.dunitareatempjctcap.to_bits() {
            return false;
        }
        if self.sunitlengthsidewalltempjctcap.to_bits() != o.sunitlengthsidewalltempjctcap.to_bits()
        {
            return false;
        }
        if self.dunitlengthsidewalltempjctcap.to_bits() != o.dunitlengthsidewalltempjctcap.to_bits()
        {
            return false;
        }
        if self.sunitlengthgatesidewalltempjctcap.to_bits()
            != o.sunitlengthgatesidewalltempjctcap.to_bits()
        {
            return false;
        }
        if self.dunitlengthgatesidewalltempjctcap.to_bits()
            != o.dunitlengthgatesidewalltempjctcap.to_bits()
        {
            return false;
        }
        if self.oxidetrapdensitya.to_bits() != o.oxidetrapdensitya.to_bits() {
            return false;
        }
        if self.oxidetrapdensityb.to_bits() != o.oxidetrapdensityb.to_bits() {
            return false;
        }
        if self.oxidetrapdensityc.to_bits() != o.oxidetrapdensityc.to_bits() {
            return false;
        }
        if self.em.to_bits() != o.em.to_bits() {
            return false;
        }
        if self.ef.to_bits() != o.ef.to_bits() {
            return false;
        }
        if self.af.to_bits() != o.af.to_bits() {
            return false;
        }
        if self.kf.to_bits() != o.kf.to_bits() {
            return false;
        }
        if self.mobmod_given != o.mobmod_given {
            return false;
        }
        if self.binunit_given != o.binunit_given {
            return false;
        }
        if self.cvchargemod_given != o.cvchargemod_given {
            return false;
        }
        if self.capmod_given != o.capmod_given {
            return false;
        }
        if self.diomod_given != o.diomod_given {
            return false;
        }
        if self.rdsmod_given != o.rdsmod_given {
            return false;
        }
        if self.rbodymod_given != o.rbodymod_given {
            return false;
        }
        if self.rgatemod_given != o.rgatemod_given {
            return false;
        }
        if self.permod_given != o.permod_given {
            return false;
        }
        if self.geomod_given != o.geomod_given {
            return false;
        }
        if self.paramchk_given != o.paramchk_given {
            return false;
        }
        if self.trnqsmod_given != o.trnqsmod_given {
            return false;
        }
        if self.acnqsmod_given != o.acnqsmod_given {
            return false;
        }
        if self.fnoimod_given != o.fnoimod_given {
            return false;
        }
        if self.tnoimod_given != o.tnoimod_given {
            return false;
        }
        if self.mtrlmod_given != o.mtrlmod_given {
            return false;
        }
        if self.igcmod_given != o.igcmod_given {
            return false;
        }
        if self.igbmod_given != o.igbmod_given {
            return false;
        }
        if self.tempmod_given != o.tempmod_given {
            return false;
        }
        if self.type_given != o.type_given {
            return false;
        }
        if self.toxref_given != o.toxref_given {
            return false;
        }
        if self.eot_given != o.eot_given {
            return false;
        }
        if self.vddeot_given != o.vddeot_given {
            return false;
        }
        if self.ados_given != o.ados_given {
            return false;
        }
        if self.bdos_given != o.bdos_given {
            return false;
        }
        if self.toxe_given != o.toxe_given {
            return false;
        }
        if self.toxp_given != o.toxp_given {
            return false;
        }
        if self.toxm_given != o.toxm_given {
            return false;
        }
        if self.dtox_given != o.dtox_given {
            return false;
        }
        if self.epsrox_given != o.epsrox_given {
            return false;
        }
        if self.version_given != o.version_given {
            return false;
        }
        if self.cdsc_given != o.cdsc_given {
            return false;
        }
        if self.cdscb_given != o.cdscb_given {
            return false;
        }
        if self.cdscd_given != o.cdscd_given {
            return false;
        }
        if self.cit_given != o.cit_given {
            return false;
        }
        if self.nfactor_given != o.nfactor_given {
            return false;
        }
        if self.xj_given != o.xj_given {
            return false;
        }
        if self.vsat_given != o.vsat_given {
            return false;
        }
        if self.at_given != o.at_given {
            return false;
        }
        if self.a0_given != o.a0_given {
            return false;
        }
        if self.ags_given != o.ags_given {
            return false;
        }
        if self.a1_given != o.a1_given {
            return false;
        }
        if self.a2_given != o.a2_given {
            return false;
        }
        if self.keta_given != o.keta_given {
            return false;
        }
        if self.nsub_given != o.nsub_given {
            return false;
        }
        if self.phig_given != o.phig_given {
            return false;
        }
        if self.epsrgate_given != o.epsrgate_given {
            return false;
        }
        if self.easub_given != o.easub_given {
            return false;
        }
        if self.epsrsub_given != o.epsrsub_given {
            return false;
        }
        if self.ni0sub_given != o.ni0sub_given {
            return false;
        }
        if self.bg0sub_given != o.bg0sub_given {
            return false;
        }
        if self.tbgasub_given != o.tbgasub_given {
            return false;
        }
        if self.tbgbsub_given != o.tbgbsub_given {
            return false;
        }
        if self.ndep_given != o.ndep_given {
            return false;
        }
        if self.nsd_given != o.nsd_given {
            return false;
        }
        if self.phin_given != o.phin_given {
            return false;
        }
        if self.ngate_given != o.ngate_given {
            return false;
        }
        if self.gamma1_given != o.gamma1_given {
            return false;
        }
        if self.gamma2_given != o.gamma2_given {
            return false;
        }
        if self.vbx_given != o.vbx_given {
            return false;
        }
        if self.vbm_given != o.vbm_given {
            return false;
        }
        if self.xt_given != o.xt_given {
            return false;
        }
        if self.k1_given != o.k1_given {
            return false;
        }
        if self.kt1_given != o.kt1_given {
            return false;
        }
        if self.kt1l_given != o.kt1l_given {
            return false;
        }
        if self.kt2_given != o.kt2_given {
            return false;
        }
        if self.k2_given != o.k2_given {
            return false;
        }
        if self.k3_given != o.k3_given {
            return false;
        }
        if self.k3b_given != o.k3b_given {
            return false;
        }
        if self.w0_given != o.w0_given {
            return false;
        }
        if self.dvtp0_given != o.dvtp0_given {
            return false;
        }
        if self.dvtp1_given != o.dvtp1_given {
            return false;
        }
        if self.lpe0_given != o.lpe0_given {
            return false;
        }
        if self.lpeb_given != o.lpeb_given {
            return false;
        }
        if self.dvt0_given != o.dvt0_given {
            return false;
        }
        if self.dvt1_given != o.dvt1_given {
            return false;
        }
        if self.dvt2_given != o.dvt2_given {
            return false;
        }
        if self.dvt0w_given != o.dvt0w_given {
            return false;
        }
        if self.dvt1w_given != o.dvt1w_given {
            return false;
        }
        if self.dvt2w_given != o.dvt2w_given {
            return false;
        }
        if self.drout_given != o.drout_given {
            return false;
        }
        if self.dsub_given != o.dsub_given {
            return false;
        }
        if self.vth0_given != o.vth0_given {
            return false;
        }
        if self.eu_given != o.eu_given {
            return false;
        }
        if self.ua_given != o.ua_given {
            return false;
        }
        if self.ua1_given != o.ua1_given {
            return false;
        }
        if self.ub_given != o.ub_given {
            return false;
        }
        if self.ub1_given != o.ub1_given {
            return false;
        }
        if self.uc_given != o.uc_given {
            return false;
        }
        if self.uc1_given != o.uc1_given {
            return false;
        }
        if self.ud_given != o.ud_given {
            return false;
        }
        if self.ud1_given != o.ud1_given {
            return false;
        }
        if self.up_given != o.up_given {
            return false;
        }
        if self.lp_given != o.lp_given {
            return false;
        }
        if self.u0_given != o.u0_given {
            return false;
        }
        if self.ute_given != o.ute_given {
            return false;
        }
        if self.voff_given != o.voff_given {
            return false;
        }
        if self.tvoff_given != o.tvoff_given {
            return false;
        }
        if self.voffl_given != o.voffl_given {
            return false;
        }
        if self.voffcvl_given != o.voffcvl_given {
            return false;
        }
        if self.minv_given != o.minv_given {
            return false;
        }
        if self.minvcv_given != o.minvcv_given {
            return false;
        }
        if self.rdsw_given != o.rdsw_given {
            return false;
        }
        if self.rdswmin_given != o.rdswmin_given {
            return false;
        }
        if self.rdwmin_given != o.rdwmin_given {
            return false;
        }
        if self.rswmin_given != o.rswmin_given {
            return false;
        }
        if self.rsw_given != o.rsw_given {
            return false;
        }
        if self.rdw_given != o.rdw_given {
            return false;
        }
        if self.prwg_given != o.prwg_given {
            return false;
        }
        if self.prwb_given != o.prwb_given {
            return false;
        }
        if self.prt_given != o.prt_given {
            return false;
        }
        if self.eta0_given != o.eta0_given {
            return false;
        }
        if self.etab_given != o.etab_given {
            return false;
        }
        if self.pclm_given != o.pclm_given {
            return false;
        }
        if self.pdibl1_given != o.pdibl1_given {
            return false;
        }
        if self.pdibl2_given != o.pdibl2_given {
            return false;
        }
        if self.pdiblb_given != o.pdiblb_given {
            return false;
        }
        if self.fprout_given != o.fprout_given {
            return false;
        }
        if self.pdits_given != o.pdits_given {
            return false;
        }
        if self.pditsd_given != o.pditsd_given {
            return false;
        }
        if self.pditsl_given != o.pditsl_given {
            return false;
        }
        if self.pscbe1_given != o.pscbe1_given {
            return false;
        }
        if self.pscbe2_given != o.pscbe2_given {
            return false;
        }
        if self.pvag_given != o.pvag_given {
            return false;
        }
        if self.delta_given != o.delta_given {
            return false;
        }
        if self.wr_given != o.wr_given {
            return false;
        }
        if self.dwg_given != o.dwg_given {
            return false;
        }
        if self.dwb_given != o.dwb_given {
            return false;
        }
        if self.b0_given != o.b0_given {
            return false;
        }
        if self.b1_given != o.b1_given {
            return false;
        }
        if self.alpha0_given != o.alpha0_given {
            return false;
        }
        if self.alpha1_given != o.alpha1_given {
            return false;
        }
        if self.beta0_given != o.beta0_given {
            return false;
        }
        if self.agidl_given != o.agidl_given {
            return false;
        }
        if self.bgidl_given != o.bgidl_given {
            return false;
        }
        if self.cgidl_given != o.cgidl_given {
            return false;
        }
        if self.egidl_given != o.egidl_given {
            return false;
        }
        if self.agisl_given != o.agisl_given {
            return false;
        }
        if self.bgisl_given != o.bgisl_given {
            return false;
        }
        if self.cgisl_given != o.cgisl_given {
            return false;
        }
        if self.egisl_given != o.egisl_given {
            return false;
        }
        if self.aigc_given != o.aigc_given {
            return false;
        }
        if self.bigc_given != o.bigc_given {
            return false;
        }
        if self.cigc_given != o.cigc_given {
            return false;
        }
        if self.aigsd_given != o.aigsd_given {
            return false;
        }
        if self.bigsd_given != o.bigsd_given {
            return false;
        }
        if self.cigsd_given != o.cigsd_given {
            return false;
        }
        if self.aigs_given != o.aigs_given {
            return false;
        }
        if self.bigs_given != o.bigs_given {
            return false;
        }
        if self.cigs_given != o.cigs_given {
            return false;
        }
        if self.aigd_given != o.aigd_given {
            return false;
        }
        if self.bigd_given != o.bigd_given {
            return false;
        }
        if self.cigd_given != o.cigd_given {
            return false;
        }
        if self.aigbacc_given != o.aigbacc_given {
            return false;
        }
        if self.bigbacc_given != o.bigbacc_given {
            return false;
        }
        if self.cigbacc_given != o.cigbacc_given {
            return false;
        }
        if self.aigbinv_given != o.aigbinv_given {
            return false;
        }
        if self.bigbinv_given != o.bigbinv_given {
            return false;
        }
        if self.cigbinv_given != o.cigbinv_given {
            return false;
        }
        if self.nigc_given != o.nigc_given {
            return false;
        }
        if self.nigbinv_given != o.nigbinv_given {
            return false;
        }
        if self.nigbacc_given != o.nigbacc_given {
            return false;
        }
        if self.ntox_given != o.ntox_given {
            return false;
        }
        if self.eigbinv_given != o.eigbinv_given {
            return false;
        }
        if self.pigcd_given != o.pigcd_given {
            return false;
        }
        if self.poxedge_given != o.poxedge_given {
            return false;
        }
        if self.ijthdfwd_given != o.ijthdfwd_given {
            return false;
        }
        if self.ijthsfwd_given != o.ijthsfwd_given {
            return false;
        }
        if self.ijthdrev_given != o.ijthdrev_given {
            return false;
        }
        if self.ijthsrev_given != o.ijthsrev_given {
            return false;
        }
        if self.xjbvd_given != o.xjbvd_given {
            return false;
        }
        if self.xjbvs_given != o.xjbvs_given {
            return false;
        }
        if self.bvd_given != o.bvd_given {
            return false;
        }
        if self.bvs_given != o.bvs_given {
            return false;
        }
        if self.jtss_given != o.jtss_given {
            return false;
        }
        if self.jtsd_given != o.jtsd_given {
            return false;
        }
        if self.jtssws_given != o.jtssws_given {
            return false;
        }
        if self.jtsswd_given != o.jtsswd_given {
            return false;
        }
        if self.jtsswgs_given != o.jtsswgs_given {
            return false;
        }
        if self.jtsswgd_given != o.jtsswgd_given {
            return false;
        }
        if self.njts_given != o.njts_given {
            return false;
        }
        if self.njtssw_given != o.njtssw_given {
            return false;
        }
        if self.njtsswg_given != o.njtsswg_given {
            return false;
        }
        if self.njtsd_given != o.njtsd_given {
            return false;
        }
        if self.njtsswd_given != o.njtsswd_given {
            return false;
        }
        if self.njtsswgd_given != o.njtsswgd_given {
            return false;
        }
        if self.xtss_given != o.xtss_given {
            return false;
        }
        if self.xtsd_given != o.xtsd_given {
            return false;
        }
        if self.xtssws_given != o.xtssws_given {
            return false;
        }
        if self.xtsswd_given != o.xtsswd_given {
            return false;
        }
        if self.xtsswgs_given != o.xtsswgs_given {
            return false;
        }
        if self.xtsswgd_given != o.xtsswgd_given {
            return false;
        }
        if self.tnjts_given != o.tnjts_given {
            return false;
        }
        if self.tnjtssw_given != o.tnjtssw_given {
            return false;
        }
        if self.tnjtsswg_given != o.tnjtsswg_given {
            return false;
        }
        if self.tnjtsd_given != o.tnjtsd_given {
            return false;
        }
        if self.tnjtsswd_given != o.tnjtsswd_given {
            return false;
        }
        if self.tnjtsswgd_given != o.tnjtsswgd_given {
            return false;
        }
        if self.vtss_given != o.vtss_given {
            return false;
        }
        if self.vtsd_given != o.vtsd_given {
            return false;
        }
        if self.vtssws_given != o.vtssws_given {
            return false;
        }
        if self.vtsswd_given != o.vtsswd_given {
            return false;
        }
        if self.vtsswgs_given != o.vtsswgs_given {
            return false;
        }
        if self.vtsswgd_given != o.vtsswgd_given {
            return false;
        }
        if self.vfb_given != o.vfb_given {
            return false;
        }
        if self.gbmin_given != o.gbmin_given {
            return false;
        }
        if self.rbdb_given != o.rbdb_given {
            return false;
        }
        if self.rbsb_given != o.rbsb_given {
            return false;
        }
        if self.rbps_given != o.rbps_given {
            return false;
        }
        if self.rbpd_given != o.rbpd_given {
            return false;
        }
        if self.rbpb_given != o.rbpb_given {
            return false;
        }
        if self.rbps0_given != o.rbps0_given {
            return false;
        }
        if self.rbpsl_given != o.rbpsl_given {
            return false;
        }
        if self.rbpsw_given != o.rbpsw_given {
            return false;
        }
        if self.rbpsnf_given != o.rbpsnf_given {
            return false;
        }
        if self.rbpd0_given != o.rbpd0_given {
            return false;
        }
        if self.rbpdl_given != o.rbpdl_given {
            return false;
        }
        if self.rbpdw_given != o.rbpdw_given {
            return false;
        }
        if self.rbpdnf_given != o.rbpdnf_given {
            return false;
        }
        if self.rbpbx0_given != o.rbpbx0_given {
            return false;
        }
        if self.rbpbxl_given != o.rbpbxl_given {
            return false;
        }
        if self.rbpbxw_given != o.rbpbxw_given {
            return false;
        }
        if self.rbpbxnf_given != o.rbpbxnf_given {
            return false;
        }
        if self.rbpby0_given != o.rbpby0_given {
            return false;
        }
        if self.rbpbyl_given != o.rbpbyl_given {
            return false;
        }
        if self.rbpbyw_given != o.rbpbyw_given {
            return false;
        }
        if self.rbpbynf_given != o.rbpbynf_given {
            return false;
        }
        if self.rbsbx0_given != o.rbsbx0_given {
            return false;
        }
        if self.rbsby0_given != o.rbsby0_given {
            return false;
        }
        if self.rbdbx0_given != o.rbdbx0_given {
            return false;
        }
        if self.rbdby0_given != o.rbdby0_given {
            return false;
        }
        if self.rbsdbxl_given != o.rbsdbxl_given {
            return false;
        }
        if self.rbsdbxw_given != o.rbsdbxw_given {
            return false;
        }
        if self.rbsdbxnf_given != o.rbsdbxnf_given {
            return false;
        }
        if self.rbsdbyl_given != o.rbsdbyl_given {
            return false;
        }
        if self.rbsdbyw_given != o.rbsdbyw_given {
            return false;
        }
        if self.rbsdbynf_given != o.rbsdbynf_given {
            return false;
        }
        if self.xrcrg1_given != o.xrcrg1_given {
            return false;
        }
        if self.xrcrg2_given != o.xrcrg2_given {
            return false;
        }
        if self.tnoia_given != o.tnoia_given {
            return false;
        }
        if self.tnoib_given != o.tnoib_given {
            return false;
        }
        if self.rnoia_given != o.rnoia_given {
            return false;
        }
        if self.rnoib_given != o.rnoib_given {
            return false;
        }
        if self.ntnoi_given != o.ntnoi_given {
            return false;
        }
        if self.lambda_given != o.lambda_given {
            return false;
        }
        if self.vtl_given != o.vtl_given {
            return false;
        }
        if self.lc_given != o.lc_given {
            return false;
        }
        if self.xn_given != o.xn_given {
            return false;
        }
        if self.vfbsdoff_given != o.vfbsdoff_given {
            return false;
        }
        if self.lintnoi_given != o.lintnoi_given {
            return false;
        }
        if self.tvfbsdoff_given != o.tvfbsdoff_given {
            return false;
        }
        if self.cgsl_given != o.cgsl_given {
            return false;
        }
        if self.cgdl_given != o.cgdl_given {
            return false;
        }
        if self.ckappas_given != o.ckappas_given {
            return false;
        }
        if self.ckappad_given != o.ckappad_given {
            return false;
        }
        if self.cf_given != o.cf_given {
            return false;
        }
        if self.vfbcv_given != o.vfbcv_given {
            return false;
        }
        if self.clc_given != o.clc_given {
            return false;
        }
        if self.cle_given != o.cle_given {
            return false;
        }
        if self.dwc_given != o.dwc_given {
            return false;
        }
        if self.dlc_given != o.dlc_given {
            return false;
        }
        if self.xw_given != o.xw_given {
            return false;
        }
        if self.xl_given != o.xl_given {
            return false;
        }
        if self.dlcig_given != o.dlcig_given {
            return false;
        }
        if self.dlcigd_given != o.dlcigd_given {
            return false;
        }
        if self.dwj_given != o.dwj_given {
            return false;
        }
        if self.noff_given != o.noff_given {
            return false;
        }
        if self.voffcv_given != o.voffcv_given {
            return false;
        }
        if self.acde_given != o.acde_given {
            return false;
        }
        if self.moin_given != o.moin_given {
            return false;
        }
        if self.tcj_given != o.tcj_given {
            return false;
        }
        if self.tcjsw_given != o.tcjsw_given {
            return false;
        }
        if self.tcjswg_given != o.tcjswg_given {
            return false;
        }
        if self.tpb_given != o.tpb_given {
            return false;
        }
        if self.tpbsw_given != o.tpbsw_given {
            return false;
        }
        if self.tpbswg_given != o.tpbswg_given {
            return false;
        }
        if self.dmcg_given != o.dmcg_given {
            return false;
        }
        if self.dmci_given != o.dmci_given {
            return false;
        }
        if self.dmdg_given != o.dmdg_given {
            return false;
        }
        if self.dmcgt_given != o.dmcgt_given {
            return false;
        }
        if self.xgw_given != o.xgw_given {
            return false;
        }
        if self.xgl_given != o.xgl_given {
            return false;
        }
        if self.rshg_given != o.rshg_given {
            return false;
        }
        if self.ngcon_given != o.ngcon_given {
            return false;
        }
        if self.lcdsc_given != o.lcdsc_given {
            return false;
        }
        if self.lcdscb_given != o.lcdscb_given {
            return false;
        }
        if self.lcdscd_given != o.lcdscd_given {
            return false;
        }
        if self.lcit_given != o.lcit_given {
            return false;
        }
        if self.lnfactor_given != o.lnfactor_given {
            return false;
        }
        if self.lxj_given != o.lxj_given {
            return false;
        }
        if self.lvsat_given != o.lvsat_given {
            return false;
        }
        if self.lat_given != o.lat_given {
            return false;
        }
        if self.la0_given != o.la0_given {
            return false;
        }
        if self.lags_given != o.lags_given {
            return false;
        }
        if self.la1_given != o.la1_given {
            return false;
        }
        if self.la2_given != o.la2_given {
            return false;
        }
        if self.lketa_given != o.lketa_given {
            return false;
        }
        if self.lnsub_given != o.lnsub_given {
            return false;
        }
        if self.lndep_given != o.lndep_given {
            return false;
        }
        if self.lnsd_given != o.lnsd_given {
            return false;
        }
        if self.lphin_given != o.lphin_given {
            return false;
        }
        if self.lngate_given != o.lngate_given {
            return false;
        }
        if self.lgamma1_given != o.lgamma1_given {
            return false;
        }
        if self.lgamma2_given != o.lgamma2_given {
            return false;
        }
        if self.lvbx_given != o.lvbx_given {
            return false;
        }
        if self.lvbm_given != o.lvbm_given {
            return false;
        }
        if self.lxt_given != o.lxt_given {
            return false;
        }
        if self.lk1_given != o.lk1_given {
            return false;
        }
        if self.lkt1_given != o.lkt1_given {
            return false;
        }
        if self.lkt1l_given != o.lkt1l_given {
            return false;
        }
        if self.lkt2_given != o.lkt2_given {
            return false;
        }
        if self.lk2_given != o.lk2_given {
            return false;
        }
        if self.lk3_given != o.lk3_given {
            return false;
        }
        if self.lk3b_given != o.lk3b_given {
            return false;
        }
        if self.lw0_given != o.lw0_given {
            return false;
        }
        if self.ldvtp0_given != o.ldvtp0_given {
            return false;
        }
        if self.ldvtp1_given != o.ldvtp1_given {
            return false;
        }
        if self.llpe0_given != o.llpe0_given {
            return false;
        }
        if self.llpeb_given != o.llpeb_given {
            return false;
        }
        if self.ldvt0_given != o.ldvt0_given {
            return false;
        }
        if self.ldvt1_given != o.ldvt1_given {
            return false;
        }
        if self.ldvt2_given != o.ldvt2_given {
            return false;
        }
        if self.ldvt0w_given != o.ldvt0w_given {
            return false;
        }
        if self.ldvt1w_given != o.ldvt1w_given {
            return false;
        }
        if self.ldvt2w_given != o.ldvt2w_given {
            return false;
        }
        if self.ldrout_given != o.ldrout_given {
            return false;
        }
        if self.ldsub_given != o.ldsub_given {
            return false;
        }
        if self.lvth0_given != o.lvth0_given {
            return false;
        }
        if self.lua_given != o.lua_given {
            return false;
        }
        if self.lua1_given != o.lua1_given {
            return false;
        }
        if self.lub_given != o.lub_given {
            return false;
        }
        if self.lub1_given != o.lub1_given {
            return false;
        }
        if self.luc_given != o.luc_given {
            return false;
        }
        if self.luc1_given != o.luc1_given {
            return false;
        }
        if self.lud_given != o.lud_given {
            return false;
        }
        if self.lud1_given != o.lud1_given {
            return false;
        }
        if self.lup_given != o.lup_given {
            return false;
        }
        if self.llp_given != o.llp_given {
            return false;
        }
        if self.lu0_given != o.lu0_given {
            return false;
        }
        if self.leu_given != o.leu_given {
            return false;
        }
        if self.lute_given != o.lute_given {
            return false;
        }
        if self.lvoff_given != o.lvoff_given {
            return false;
        }
        if self.ltvoff_given != o.ltvoff_given {
            return false;
        }
        if self.lminv_given != o.lminv_given {
            return false;
        }
        if self.lminvcv_given != o.lminvcv_given {
            return false;
        }
        if self.lrdsw_given != o.lrdsw_given {
            return false;
        }
        if self.lrsw_given != o.lrsw_given {
            return false;
        }
        if self.lrdw_given != o.lrdw_given {
            return false;
        }
        if self.lprwg_given != o.lprwg_given {
            return false;
        }
        if self.lprwb_given != o.lprwb_given {
            return false;
        }
        if self.lprt_given != o.lprt_given {
            return false;
        }
        if self.leta0_given != o.leta0_given {
            return false;
        }
        if self.letab_given != o.letab_given {
            return false;
        }
        if self.lpclm_given != o.lpclm_given {
            return false;
        }
        if self.lpdibl1_given != o.lpdibl1_given {
            return false;
        }
        if self.lpdibl2_given != o.lpdibl2_given {
            return false;
        }
        if self.lpdiblb_given != o.lpdiblb_given {
            return false;
        }
        if self.lfprout_given != o.lfprout_given {
            return false;
        }
        if self.lpdits_given != o.lpdits_given {
            return false;
        }
        if self.lpditsd_given != o.lpditsd_given {
            return false;
        }
        if self.lpscbe1_given != o.lpscbe1_given {
            return false;
        }
        if self.lpscbe2_given != o.lpscbe2_given {
            return false;
        }
        if self.lpvag_given != o.lpvag_given {
            return false;
        }
        if self.ldelta_given != o.ldelta_given {
            return false;
        }
        if self.lwr_given != o.lwr_given {
            return false;
        }
        if self.ldwg_given != o.ldwg_given {
            return false;
        }
        if self.ldwb_given != o.ldwb_given {
            return false;
        }
        if self.lb0_given != o.lb0_given {
            return false;
        }
        if self.lb1_given != o.lb1_given {
            return false;
        }
        if self.lalpha0_given != o.lalpha0_given {
            return false;
        }
        if self.lalpha1_given != o.lalpha1_given {
            return false;
        }
        if self.lbeta0_given != o.lbeta0_given {
            return false;
        }
        if self.lvfb_given != o.lvfb_given {
            return false;
        }
        if self.lagidl_given != o.lagidl_given {
            return false;
        }
        if self.lbgidl_given != o.lbgidl_given {
            return false;
        }
        if self.lcgidl_given != o.lcgidl_given {
            return false;
        }
        if self.legidl_given != o.legidl_given {
            return false;
        }
        if self.lagisl_given != o.lagisl_given {
            return false;
        }
        if self.lbgisl_given != o.lbgisl_given {
            return false;
        }
        if self.lcgisl_given != o.lcgisl_given {
            return false;
        }
        if self.legisl_given != o.legisl_given {
            return false;
        }
        if self.laigc_given != o.laigc_given {
            return false;
        }
        if self.lbigc_given != o.lbigc_given {
            return false;
        }
        if self.lcigc_given != o.lcigc_given {
            return false;
        }
        if self.laigsd_given != o.laigsd_given {
            return false;
        }
        if self.lbigsd_given != o.lbigsd_given {
            return false;
        }
        if self.lcigsd_given != o.lcigsd_given {
            return false;
        }
        if self.laigs_given != o.laigs_given {
            return false;
        }
        if self.lbigs_given != o.lbigs_given {
            return false;
        }
        if self.lcigs_given != o.lcigs_given {
            return false;
        }
        if self.laigd_given != o.laigd_given {
            return false;
        }
        if self.lbigd_given != o.lbigd_given {
            return false;
        }
        if self.lcigd_given != o.lcigd_given {
            return false;
        }
        if self.laigbacc_given != o.laigbacc_given {
            return false;
        }
        if self.lbigbacc_given != o.lbigbacc_given {
            return false;
        }
        if self.lcigbacc_given != o.lcigbacc_given {
            return false;
        }
        if self.laigbinv_given != o.laigbinv_given {
            return false;
        }
        if self.lbigbinv_given != o.lbigbinv_given {
            return false;
        }
        if self.lcigbinv_given != o.lcigbinv_given {
            return false;
        }
        if self.lnigc_given != o.lnigc_given {
            return false;
        }
        if self.lnigbinv_given != o.lnigbinv_given {
            return false;
        }
        if self.lnigbacc_given != o.lnigbacc_given {
            return false;
        }
        if self.lntox_given != o.lntox_given {
            return false;
        }
        if self.leigbinv_given != o.leigbinv_given {
            return false;
        }
        if self.lpigcd_given != o.lpigcd_given {
            return false;
        }
        if self.lpoxedge_given != o.lpoxedge_given {
            return false;
        }
        if self.lxrcrg1_given != o.lxrcrg1_given {
            return false;
        }
        if self.lxrcrg2_given != o.lxrcrg2_given {
            return false;
        }
        if self.llambda_given != o.llambda_given {
            return false;
        }
        if self.lvtl_given != o.lvtl_given {
            return false;
        }
        if self.lxn_given != o.lxn_given {
            return false;
        }
        if self.lvfbsdoff_given != o.lvfbsdoff_given {
            return false;
        }
        if self.ltvfbsdoff_given != o.ltvfbsdoff_given {
            return false;
        }
        if self.lcgsl_given != o.lcgsl_given {
            return false;
        }
        if self.lcgdl_given != o.lcgdl_given {
            return false;
        }
        if self.lckappas_given != o.lckappas_given {
            return false;
        }
        if self.lckappad_given != o.lckappad_given {
            return false;
        }
        if self.lcf_given != o.lcf_given {
            return false;
        }
        if self.lclc_given != o.lclc_given {
            return false;
        }
        if self.lcle_given != o.lcle_given {
            return false;
        }
        if self.lvfbcv_given != o.lvfbcv_given {
            return false;
        }
        if self.lnoff_given != o.lnoff_given {
            return false;
        }
        if self.lvoffcv_given != o.lvoffcv_given {
            return false;
        }
        if self.lacde_given != o.lacde_given {
            return false;
        }
        if self.lmoin_given != o.lmoin_given {
            return false;
        }
        if self.wcdsc_given != o.wcdsc_given {
            return false;
        }
        if self.wcdscb_given != o.wcdscb_given {
            return false;
        }
        if self.wcdscd_given != o.wcdscd_given {
            return false;
        }
        if self.wcit_given != o.wcit_given {
            return false;
        }
        if self.wnfactor_given != o.wnfactor_given {
            return false;
        }
        if self.wxj_given != o.wxj_given {
            return false;
        }
        if self.wvsat_given != o.wvsat_given {
            return false;
        }
        if self.wat_given != o.wat_given {
            return false;
        }
        if self.wa0_given != o.wa0_given {
            return false;
        }
        if self.wags_given != o.wags_given {
            return false;
        }
        if self.wa1_given != o.wa1_given {
            return false;
        }
        if self.wa2_given != o.wa2_given {
            return false;
        }
        if self.wketa_given != o.wketa_given {
            return false;
        }
        if self.wnsub_given != o.wnsub_given {
            return false;
        }
        if self.wndep_given != o.wndep_given {
            return false;
        }
        if self.wnsd_given != o.wnsd_given {
            return false;
        }
        if self.wphin_given != o.wphin_given {
            return false;
        }
        if self.wngate_given != o.wngate_given {
            return false;
        }
        if self.wgamma1_given != o.wgamma1_given {
            return false;
        }
        if self.wgamma2_given != o.wgamma2_given {
            return false;
        }
        if self.wvbx_given != o.wvbx_given {
            return false;
        }
        if self.wvbm_given != o.wvbm_given {
            return false;
        }
        if self.wxt_given != o.wxt_given {
            return false;
        }
        if self.wk1_given != o.wk1_given {
            return false;
        }
        if self.wkt1_given != o.wkt1_given {
            return false;
        }
        if self.wkt1l_given != o.wkt1l_given {
            return false;
        }
        if self.wkt2_given != o.wkt2_given {
            return false;
        }
        if self.wk2_given != o.wk2_given {
            return false;
        }
        if self.wk3_given != o.wk3_given {
            return false;
        }
        if self.wk3b_given != o.wk3b_given {
            return false;
        }
        if self.ww0_given != o.ww0_given {
            return false;
        }
        if self.wdvtp0_given != o.wdvtp0_given {
            return false;
        }
        if self.wdvtp1_given != o.wdvtp1_given {
            return false;
        }
        if self.wlpe0_given != o.wlpe0_given {
            return false;
        }
        if self.wlpeb_given != o.wlpeb_given {
            return false;
        }
        if self.wdvt0_given != o.wdvt0_given {
            return false;
        }
        if self.wdvt1_given != o.wdvt1_given {
            return false;
        }
        if self.wdvt2_given != o.wdvt2_given {
            return false;
        }
        if self.wdvt0w_given != o.wdvt0w_given {
            return false;
        }
        if self.wdvt1w_given != o.wdvt1w_given {
            return false;
        }
        if self.wdvt2w_given != o.wdvt2w_given {
            return false;
        }
        if self.wdrout_given != o.wdrout_given {
            return false;
        }
        if self.wdsub_given != o.wdsub_given {
            return false;
        }
        if self.wvth0_given != o.wvth0_given {
            return false;
        }
        if self.wua_given != o.wua_given {
            return false;
        }
        if self.wua1_given != o.wua1_given {
            return false;
        }
        if self.wub_given != o.wub_given {
            return false;
        }
        if self.wub1_given != o.wub1_given {
            return false;
        }
        if self.wuc_given != o.wuc_given {
            return false;
        }
        if self.wuc1_given != o.wuc1_given {
            return false;
        }
        if self.wud_given != o.wud_given {
            return false;
        }
        if self.wud1_given != o.wud1_given {
            return false;
        }
        if self.wup_given != o.wup_given {
            return false;
        }
        if self.wlp_given != o.wlp_given {
            return false;
        }
        if self.wu0_given != o.wu0_given {
            return false;
        }
        if self.weu_given != o.weu_given {
            return false;
        }
        if self.wute_given != o.wute_given {
            return false;
        }
        if self.wvoff_given != o.wvoff_given {
            return false;
        }
        if self.wtvoff_given != o.wtvoff_given {
            return false;
        }
        if self.wminv_given != o.wminv_given {
            return false;
        }
        if self.wminvcv_given != o.wminvcv_given {
            return false;
        }
        if self.wrdsw_given != o.wrdsw_given {
            return false;
        }
        if self.wrsw_given != o.wrsw_given {
            return false;
        }
        if self.wrdw_given != o.wrdw_given {
            return false;
        }
        if self.wprwg_given != o.wprwg_given {
            return false;
        }
        if self.wprwb_given != o.wprwb_given {
            return false;
        }
        if self.wprt_given != o.wprt_given {
            return false;
        }
        if self.weta0_given != o.weta0_given {
            return false;
        }
        if self.wetab_given != o.wetab_given {
            return false;
        }
        if self.wpclm_given != o.wpclm_given {
            return false;
        }
        if self.wpdibl1_given != o.wpdibl1_given {
            return false;
        }
        if self.wpdibl2_given != o.wpdibl2_given {
            return false;
        }
        if self.wpdiblb_given != o.wpdiblb_given {
            return false;
        }
        if self.wfprout_given != o.wfprout_given {
            return false;
        }
        if self.wpdits_given != o.wpdits_given {
            return false;
        }
        if self.wpditsd_given != o.wpditsd_given {
            return false;
        }
        if self.wpscbe1_given != o.wpscbe1_given {
            return false;
        }
        if self.wpscbe2_given != o.wpscbe2_given {
            return false;
        }
        if self.wpvag_given != o.wpvag_given {
            return false;
        }
        if self.wdelta_given != o.wdelta_given {
            return false;
        }
        if self.wwr_given != o.wwr_given {
            return false;
        }
        if self.wdwg_given != o.wdwg_given {
            return false;
        }
        if self.wdwb_given != o.wdwb_given {
            return false;
        }
        if self.wb0_given != o.wb0_given {
            return false;
        }
        if self.wb1_given != o.wb1_given {
            return false;
        }
        if self.walpha0_given != o.walpha0_given {
            return false;
        }
        if self.walpha1_given != o.walpha1_given {
            return false;
        }
        if self.wbeta0_given != o.wbeta0_given {
            return false;
        }
        if self.wvfb_given != o.wvfb_given {
            return false;
        }
        if self.wagidl_given != o.wagidl_given {
            return false;
        }
        if self.wbgidl_given != o.wbgidl_given {
            return false;
        }
        if self.wcgidl_given != o.wcgidl_given {
            return false;
        }
        if self.wegidl_given != o.wegidl_given {
            return false;
        }
        if self.wagisl_given != o.wagisl_given {
            return false;
        }
        if self.wbgisl_given != o.wbgisl_given {
            return false;
        }
        if self.wcgisl_given != o.wcgisl_given {
            return false;
        }
        if self.wegisl_given != o.wegisl_given {
            return false;
        }
        if self.waigc_given != o.waigc_given {
            return false;
        }
        if self.wbigc_given != o.wbigc_given {
            return false;
        }
        if self.wcigc_given != o.wcigc_given {
            return false;
        }
        if self.waigsd_given != o.waigsd_given {
            return false;
        }
        if self.wbigsd_given != o.wbigsd_given {
            return false;
        }
        if self.wcigsd_given != o.wcigsd_given {
            return false;
        }
        if self.waigs_given != o.waigs_given {
            return false;
        }
        if self.wbigs_given != o.wbigs_given {
            return false;
        }
        if self.wcigs_given != o.wcigs_given {
            return false;
        }
        if self.waigd_given != o.waigd_given {
            return false;
        }
        if self.wbigd_given != o.wbigd_given {
            return false;
        }
        if self.wcigd_given != o.wcigd_given {
            return false;
        }
        if self.waigbacc_given != o.waigbacc_given {
            return false;
        }
        if self.wbigbacc_given != o.wbigbacc_given {
            return false;
        }
        if self.wcigbacc_given != o.wcigbacc_given {
            return false;
        }
        if self.waigbinv_given != o.waigbinv_given {
            return false;
        }
        if self.wbigbinv_given != o.wbigbinv_given {
            return false;
        }
        if self.wcigbinv_given != o.wcigbinv_given {
            return false;
        }
        if self.wnigc_given != o.wnigc_given {
            return false;
        }
        if self.wnigbinv_given != o.wnigbinv_given {
            return false;
        }
        if self.wnigbacc_given != o.wnigbacc_given {
            return false;
        }
        if self.wntox_given != o.wntox_given {
            return false;
        }
        if self.weigbinv_given != o.weigbinv_given {
            return false;
        }
        if self.wpigcd_given != o.wpigcd_given {
            return false;
        }
        if self.wpoxedge_given != o.wpoxedge_given {
            return false;
        }
        if self.wxrcrg1_given != o.wxrcrg1_given {
            return false;
        }
        if self.wxrcrg2_given != o.wxrcrg2_given {
            return false;
        }
        if self.wlambda_given != o.wlambda_given {
            return false;
        }
        if self.wvtl_given != o.wvtl_given {
            return false;
        }
        if self.wxn_given != o.wxn_given {
            return false;
        }
        if self.wvfbsdoff_given != o.wvfbsdoff_given {
            return false;
        }
        if self.wtvfbsdoff_given != o.wtvfbsdoff_given {
            return false;
        }
        if self.wcgsl_given != o.wcgsl_given {
            return false;
        }
        if self.wcgdl_given != o.wcgdl_given {
            return false;
        }
        if self.wckappas_given != o.wckappas_given {
            return false;
        }
        if self.wckappad_given != o.wckappad_given {
            return false;
        }
        if self.wcf_given != o.wcf_given {
            return false;
        }
        if self.wclc_given != o.wclc_given {
            return false;
        }
        if self.wcle_given != o.wcle_given {
            return false;
        }
        if self.wvfbcv_given != o.wvfbcv_given {
            return false;
        }
        if self.wnoff_given != o.wnoff_given {
            return false;
        }
        if self.wvoffcv_given != o.wvoffcv_given {
            return false;
        }
        if self.wacde_given != o.wacde_given {
            return false;
        }
        if self.wmoin_given != o.wmoin_given {
            return false;
        }
        if self.pcdsc_given != o.pcdsc_given {
            return false;
        }
        if self.pcdscb_given != o.pcdscb_given {
            return false;
        }
        if self.pcdscd_given != o.pcdscd_given {
            return false;
        }
        if self.pcit_given != o.pcit_given {
            return false;
        }
        if self.pnfactor_given != o.pnfactor_given {
            return false;
        }
        if self.pxj_given != o.pxj_given {
            return false;
        }
        if self.pvsat_given != o.pvsat_given {
            return false;
        }
        if self.pat_given != o.pat_given {
            return false;
        }
        if self.pa0_given != o.pa0_given {
            return false;
        }
        if self.pags_given != o.pags_given {
            return false;
        }
        if self.pa1_given != o.pa1_given {
            return false;
        }
        if self.pa2_given != o.pa2_given {
            return false;
        }
        if self.pketa_given != o.pketa_given {
            return false;
        }
        if self.pnsub_given != o.pnsub_given {
            return false;
        }
        if self.pndep_given != o.pndep_given {
            return false;
        }
        if self.pnsd_given != o.pnsd_given {
            return false;
        }
        if self.pphin_given != o.pphin_given {
            return false;
        }
        if self.pngate_given != o.pngate_given {
            return false;
        }
        if self.pgamma1_given != o.pgamma1_given {
            return false;
        }
        if self.pgamma2_given != o.pgamma2_given {
            return false;
        }
        if self.pvbx_given != o.pvbx_given {
            return false;
        }
        if self.pvbm_given != o.pvbm_given {
            return false;
        }
        if self.pxt_given != o.pxt_given {
            return false;
        }
        if self.pk1_given != o.pk1_given {
            return false;
        }
        if self.pkt1_given != o.pkt1_given {
            return false;
        }
        if self.pkt1l_given != o.pkt1l_given {
            return false;
        }
        if self.pkt2_given != o.pkt2_given {
            return false;
        }
        if self.pk2_given != o.pk2_given {
            return false;
        }
        if self.pk3_given != o.pk3_given {
            return false;
        }
        if self.pk3b_given != o.pk3b_given {
            return false;
        }
        if self.pw0_given != o.pw0_given {
            return false;
        }
        if self.pdvtp0_given != o.pdvtp0_given {
            return false;
        }
        if self.pdvtp1_given != o.pdvtp1_given {
            return false;
        }
        if self.plpe0_given != o.plpe0_given {
            return false;
        }
        if self.plpeb_given != o.plpeb_given {
            return false;
        }
        if self.pdvt0_given != o.pdvt0_given {
            return false;
        }
        if self.pdvt1_given != o.pdvt1_given {
            return false;
        }
        if self.pdvt2_given != o.pdvt2_given {
            return false;
        }
        if self.pdvt0w_given != o.pdvt0w_given {
            return false;
        }
        if self.pdvt1w_given != o.pdvt1w_given {
            return false;
        }
        if self.pdvt2w_given != o.pdvt2w_given {
            return false;
        }
        if self.pdrout_given != o.pdrout_given {
            return false;
        }
        if self.pdsub_given != o.pdsub_given {
            return false;
        }
        if self.pvth0_given != o.pvth0_given {
            return false;
        }
        if self.pua_given != o.pua_given {
            return false;
        }
        if self.pua1_given != o.pua1_given {
            return false;
        }
        if self.pub_given != o.pub_given {
            return false;
        }
        if self.pub1_given != o.pub1_given {
            return false;
        }
        if self.puc_given != o.puc_given {
            return false;
        }
        if self.puc1_given != o.puc1_given {
            return false;
        }
        if self.pud_given != o.pud_given {
            return false;
        }
        if self.pud1_given != o.pud1_given {
            return false;
        }
        if self.pup_given != o.pup_given {
            return false;
        }
        if self.plp_given != o.plp_given {
            return false;
        }
        if self.pu0_given != o.pu0_given {
            return false;
        }
        if self.peu_given != o.peu_given {
            return false;
        }
        if self.pute_given != o.pute_given {
            return false;
        }
        if self.pvoff_given != o.pvoff_given {
            return false;
        }
        if self.ptvoff_given != o.ptvoff_given {
            return false;
        }
        if self.pminv_given != o.pminv_given {
            return false;
        }
        if self.pminvcv_given != o.pminvcv_given {
            return false;
        }
        if self.prdsw_given != o.prdsw_given {
            return false;
        }
        if self.prsw_given != o.prsw_given {
            return false;
        }
        if self.prdw_given != o.prdw_given {
            return false;
        }
        if self.pprwg_given != o.pprwg_given {
            return false;
        }
        if self.pprwb_given != o.pprwb_given {
            return false;
        }
        if self.pprt_given != o.pprt_given {
            return false;
        }
        if self.peta0_given != o.peta0_given {
            return false;
        }
        if self.petab_given != o.petab_given {
            return false;
        }
        if self.ppclm_given != o.ppclm_given {
            return false;
        }
        if self.ppdibl1_given != o.ppdibl1_given {
            return false;
        }
        if self.ppdibl2_given != o.ppdibl2_given {
            return false;
        }
        if self.ppdiblb_given != o.ppdiblb_given {
            return false;
        }
        if self.pfprout_given != o.pfprout_given {
            return false;
        }
        if self.ppdits_given != o.ppdits_given {
            return false;
        }
        if self.ppditsd_given != o.ppditsd_given {
            return false;
        }
        if self.ppscbe1_given != o.ppscbe1_given {
            return false;
        }
        if self.ppscbe2_given != o.ppscbe2_given {
            return false;
        }
        if self.ppvag_given != o.ppvag_given {
            return false;
        }
        if self.pdelta_given != o.pdelta_given {
            return false;
        }
        if self.pwr_given != o.pwr_given {
            return false;
        }
        if self.pdwg_given != o.pdwg_given {
            return false;
        }
        if self.pdwb_given != o.pdwb_given {
            return false;
        }
        if self.pb0_given != o.pb0_given {
            return false;
        }
        if self.pb1_given != o.pb1_given {
            return false;
        }
        if self.palpha0_given != o.palpha0_given {
            return false;
        }
        if self.palpha1_given != o.palpha1_given {
            return false;
        }
        if self.pbeta0_given != o.pbeta0_given {
            return false;
        }
        if self.pvfb_given != o.pvfb_given {
            return false;
        }
        if self.pagidl_given != o.pagidl_given {
            return false;
        }
        if self.pbgidl_given != o.pbgidl_given {
            return false;
        }
        if self.pcgidl_given != o.pcgidl_given {
            return false;
        }
        if self.pegidl_given != o.pegidl_given {
            return false;
        }
        if self.pagisl_given != o.pagisl_given {
            return false;
        }
        if self.pbgisl_given != o.pbgisl_given {
            return false;
        }
        if self.pcgisl_given != o.pcgisl_given {
            return false;
        }
        if self.pegisl_given != o.pegisl_given {
            return false;
        }
        if self.paigc_given != o.paigc_given {
            return false;
        }
        if self.pbigc_given != o.pbigc_given {
            return false;
        }
        if self.pcigc_given != o.pcigc_given {
            return false;
        }
        if self.paigsd_given != o.paigsd_given {
            return false;
        }
        if self.pbigsd_given != o.pbigsd_given {
            return false;
        }
        if self.pcigsd_given != o.pcigsd_given {
            return false;
        }
        if self.paigs_given != o.paigs_given {
            return false;
        }
        if self.pbigs_given != o.pbigs_given {
            return false;
        }
        if self.pcigs_given != o.pcigs_given {
            return false;
        }
        if self.paigd_given != o.paigd_given {
            return false;
        }
        if self.pbigd_given != o.pbigd_given {
            return false;
        }
        if self.pcigd_given != o.pcigd_given {
            return false;
        }
        if self.paigbacc_given != o.paigbacc_given {
            return false;
        }
        if self.pbigbacc_given != o.pbigbacc_given {
            return false;
        }
        if self.pcigbacc_given != o.pcigbacc_given {
            return false;
        }
        if self.paigbinv_given != o.paigbinv_given {
            return false;
        }
        if self.pbigbinv_given != o.pbigbinv_given {
            return false;
        }
        if self.pcigbinv_given != o.pcigbinv_given {
            return false;
        }
        if self.pnigc_given != o.pnigc_given {
            return false;
        }
        if self.pnigbinv_given != o.pnigbinv_given {
            return false;
        }
        if self.pnigbacc_given != o.pnigbacc_given {
            return false;
        }
        if self.pntox_given != o.pntox_given {
            return false;
        }
        if self.peigbinv_given != o.peigbinv_given {
            return false;
        }
        if self.ppigcd_given != o.ppigcd_given {
            return false;
        }
        if self.ppoxedge_given != o.ppoxedge_given {
            return false;
        }
        if self.pxrcrg1_given != o.pxrcrg1_given {
            return false;
        }
        if self.pxrcrg2_given != o.pxrcrg2_given {
            return false;
        }
        if self.plambda_given != o.plambda_given {
            return false;
        }
        if self.pvtl_given != o.pvtl_given {
            return false;
        }
        if self.pxn_given != o.pxn_given {
            return false;
        }
        if self.pvfbsdoff_given != o.pvfbsdoff_given {
            return false;
        }
        if self.ptvfbsdoff_given != o.ptvfbsdoff_given {
            return false;
        }
        if self.pcgsl_given != o.pcgsl_given {
            return false;
        }
        if self.pcgdl_given != o.pcgdl_given {
            return false;
        }
        if self.pckappas_given != o.pckappas_given {
            return false;
        }
        if self.pckappad_given != o.pckappad_given {
            return false;
        }
        if self.pcf_given != o.pcf_given {
            return false;
        }
        if self.pclc_given != o.pclc_given {
            return false;
        }
        if self.pcle_given != o.pcle_given {
            return false;
        }
        if self.pvfbcv_given != o.pvfbcv_given {
            return false;
        }
        if self.pnoff_given != o.pnoff_given {
            return false;
        }
        if self.pvoffcv_given != o.pvoffcv_given {
            return false;
        }
        if self.pacde_given != o.pacde_given {
            return false;
        }
        if self.pmoin_given != o.pmoin_given {
            return false;
        }
        if self.usefringe_given != o.usefringe_given {
            return false;
        }
        if self.tnom_given != o.tnom_given {
            return false;
        }
        if self.cgso_given != o.cgso_given {
            return false;
        }
        if self.cgdo_given != o.cgdo_given {
            return false;
        }
        if self.cgbo_given != o.cgbo_given {
            return false;
        }
        if self.xpart_given != o.xpart_given {
            return false;
        }
        if self.sheetresistance_given != o.sheetresistance_given {
            return false;
        }
        if self.sjctsatcurdensity_given != o.sjctsatcurdensity_given {
            return false;
        }
        if self.sjctsidewallsatcurdensity_given != o.sjctsidewallsatcurdensity_given {
            return false;
        }
        if self.sjctgatesidewallsatcurdensity_given != o.sjctgatesidewallsatcurdensity_given {
            return false;
        }
        if self.sbulkjctpotential_given != o.sbulkjctpotential_given {
            return false;
        }
        if self.sbulkjctbotgradingcoeff_given != o.sbulkjctbotgradingcoeff_given {
            return false;
        }
        if self.ssidewalljctpotential_given != o.ssidewalljctpotential_given {
            return false;
        }
        if self.sgatesidewalljctpotential_given != o.sgatesidewalljctpotential_given {
            return false;
        }
        if self.sbulkjctsidegradingcoeff_given != o.sbulkjctsidegradingcoeff_given {
            return false;
        }
        if self.sunitareajctcap_given != o.sunitareajctcap_given {
            return false;
        }
        if self.sunitlengthsidewalljctcap_given != o.sunitlengthsidewalljctcap_given {
            return false;
        }
        if self.sbulkjctgatesidegradingcoeff_given != o.sbulkjctgatesidegradingcoeff_given {
            return false;
        }
        if self.sunitlengthgatesidewalljctcap_given != o.sunitlengthgatesidewalljctcap_given {
            return false;
        }
        if self.sjctemissioncoeff_given != o.sjctemissioncoeff_given {
            return false;
        }
        if self.sjcttempexponent_given != o.sjcttempexponent_given {
            return false;
        }
        if self.djctsatcurdensity_given != o.djctsatcurdensity_given {
            return false;
        }
        if self.djctsidewallsatcurdensity_given != o.djctsidewallsatcurdensity_given {
            return false;
        }
        if self.djctgatesidewallsatcurdensity_given != o.djctgatesidewallsatcurdensity_given {
            return false;
        }
        if self.dbulkjctpotential_given != o.dbulkjctpotential_given {
            return false;
        }
        if self.dbulkjctbotgradingcoeff_given != o.dbulkjctbotgradingcoeff_given {
            return false;
        }
        if self.dsidewalljctpotential_given != o.dsidewalljctpotential_given {
            return false;
        }
        if self.dgatesidewalljctpotential_given != o.dgatesidewalljctpotential_given {
            return false;
        }
        if self.dbulkjctsidegradingcoeff_given != o.dbulkjctsidegradingcoeff_given {
            return false;
        }
        if self.dunitareajctcap_given != o.dunitareajctcap_given {
            return false;
        }
        if self.dunitlengthsidewalljctcap_given != o.dunitlengthsidewalljctcap_given {
            return false;
        }
        if self.dbulkjctgatesidegradingcoeff_given != o.dbulkjctgatesidegradingcoeff_given {
            return false;
        }
        if self.dunitlengthgatesidewalljctcap_given != o.dunitlengthgatesidewalljctcap_given {
            return false;
        }
        if self.djctemissioncoeff_given != o.djctemissioncoeff_given {
            return false;
        }
        if self.djcttempexponent_given != o.djcttempexponent_given {
            return false;
        }
        if self.oxidetrapdensitya_given != o.oxidetrapdensitya_given {
            return false;
        }
        if self.oxidetrapdensityb_given != o.oxidetrapdensityb_given {
            return false;
        }
        if self.oxidetrapdensityc_given != o.oxidetrapdensityc_given {
            return false;
        }
        if self.em_given != o.em_given {
            return false;
        }
        if self.ef_given != o.ef_given {
            return false;
        }
        if self.af_given != o.af_given {
            return false;
        }
        if self.kf_given != o.kf_given {
            return false;
        }
        if self.lint_given != o.lint_given {
            return false;
        }
        if self.ll_given != o.ll_given {
            return false;
        }
        if self.llc_given != o.llc_given {
            return false;
        }
        if self.lln_given != o.lln_given {
            return false;
        }
        if self.lw_given != o.lw_given {
            return false;
        }
        if self.lwc_given != o.lwc_given {
            return false;
        }
        if self.lwn_given != o.lwn_given {
            return false;
        }
        if self.lwl_given != o.lwl_given {
            return false;
        }
        if self.lwlc_given != o.lwlc_given {
            return false;
        }
        if self.lmin_given != o.lmin_given {
            return false;
        }
        if self.lmax_given != o.lmax_given {
            return false;
        }
        if self.wint_given != o.wint_given {
            return false;
        }
        if self.wl_given != o.wl_given {
            return false;
        }
        if self.wlc_given != o.wlc_given {
            return false;
        }
        if self.wln_given != o.wln_given {
            return false;
        }
        if self.ww_given != o.ww_given {
            return false;
        }
        if self.wwc_given != o.wwc_given {
            return false;
        }
        if self.wwn_given != o.wwn_given {
            return false;
        }
        if self.wwl_given != o.wwl_given {
            return false;
        }
        if self.wwlc_given != o.wwlc_given {
            return false;
        }
        if self.wmin_given != o.wmin_given {
            return false;
        }
        if self.wmax_given != o.wmax_given {
            return false;
        }
        if self.saref_given != o.saref_given {
            return false;
        }
        if self.sbref_given != o.sbref_given {
            return false;
        }
        if self.wlod_given != o.wlod_given {
            return false;
        }
        if self.ku0_given != o.ku0_given {
            return false;
        }
        if self.kvsat_given != o.kvsat_given {
            return false;
        }
        if self.kvth0_given != o.kvth0_given {
            return false;
        }
        if self.tku0_given != o.tku0_given {
            return false;
        }
        if self.llodku0_given != o.llodku0_given {
            return false;
        }
        if self.wlodku0_given != o.wlodku0_given {
            return false;
        }
        if self.llodvth_given != o.llodvth_given {
            return false;
        }
        if self.wlodvth_given != o.wlodvth_given {
            return false;
        }
        if self.lku0_given != o.lku0_given {
            return false;
        }
        if self.wku0_given != o.wku0_given {
            return false;
        }
        if self.pku0_given != o.pku0_given {
            return false;
        }
        if self.lkvth0_given != o.lkvth0_given {
            return false;
        }
        if self.wkvth0_given != o.wkvth0_given {
            return false;
        }
        if self.pkvth0_given != o.pkvth0_given {
            return false;
        }
        if self.stk2_given != o.stk2_given {
            return false;
        }
        if self.lodk2_given != o.lodk2_given {
            return false;
        }
        if self.steta0_given != o.steta0_given {
            return false;
        }
        if self.lodeta0_given != o.lodeta0_given {
            return false;
        }
        if self.web_given != o.web_given {
            return false;
        }
        if self.wec_given != o.wec_given {
            return false;
        }
        if self.kvth0we_given != o.kvth0we_given {
            return false;
        }
        if self.k2we_given != o.k2we_given {
            return false;
        }
        if self.ku0we_given != o.ku0we_given {
            return false;
        }
        if self.scref_given != o.scref_given {
            return false;
        }
        if self.wpemod_given != o.wpemod_given {
            return false;
        }
        if self.lkvth0we_given != o.lkvth0we_given {
            return false;
        }
        if self.lk2we_given != o.lk2we_given {
            return false;
        }
        if self.lku0we_given != o.lku0we_given {
            return false;
        }
        if self.wkvth0we_given != o.wkvth0we_given {
            return false;
        }
        if self.wk2we_given != o.wk2we_given {
            return false;
        }
        if self.wku0we_given != o.wku0we_given {
            return false;
        }
        if self.pkvth0we_given != o.pkvth0we_given {
            return false;
        }
        if self.pk2we_given != o.pk2we_given {
            return false;
        }
        if self.pku0we_given != o.pku0we_given {
            return false;
        }
        true
    }

    /// FNV-1a over every field's bits (a key for `same_bits` lookups).
    pub fn bits_hash(&self) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut f = |x: u64| h = (h ^ x).wrapping_mul(0x0100_0000_01b3);
        f(self.modtype.to_bits());
        f(self.type_.to_bits());
        f(self.mobmod.to_bits());
        f(self.cvchargemod.to_bits());
        f(self.capmod.to_bits());
        f(self.diomod.to_bits());
        f(self.trnqsmod.to_bits());
        f(self.acnqsmod.to_bits());
        f(self.fnoimod.to_bits());
        f(self.tnoimod.to_bits());
        f(self.rdsmod.to_bits());
        f(self.rbodymod.to_bits());
        f(self.rgatemod.to_bits());
        f(self.permod.to_bits());
        f(self.geomod.to_bits());
        f(self.mtrlmod.to_bits());
        f(self.igcmod.to_bits());
        f(self.igbmod.to_bits());
        f(self.tempmod.to_bits());
        f(self.binunit.to_bits());
        f(self.paramchk.to_bits());
        f(self.eot.to_bits());
        f(self.vddeot.to_bits());
        f(self.ados.to_bits());
        f(self.bdos.to_bits());
        f(self.toxe.to_bits());
        f(self.toxp.to_bits());
        f(self.toxm.to_bits());
        f(self.dtox.to_bits());
        f(self.epsrox.to_bits());
        f(self.cdsc.to_bits());
        f(self.cdscb.to_bits());
        f(self.cdscd.to_bits());
        f(self.cit.to_bits());
        f(self.nfactor.to_bits());
        f(self.xj.to_bits());
        f(self.vsat.to_bits());
        f(self.at.to_bits());
        f(self.a0.to_bits());
        f(self.ags.to_bits());
        f(self.a1.to_bits());
        f(self.a2.to_bits());
        f(self.keta.to_bits());
        f(self.nsub.to_bits());
        f(self.phig.to_bits());
        f(self.epsrgate.to_bits());
        f(self.easub.to_bits());
        f(self.epsrsub.to_bits());
        f(self.ni0sub.to_bits());
        f(self.bg0sub.to_bits());
        f(self.tbgasub.to_bits());
        f(self.tbgbsub.to_bits());
        f(self.ndep.to_bits());
        f(self.nsd.to_bits());
        f(self.phin.to_bits());
        f(self.ngate.to_bits());
        f(self.gamma1.to_bits());
        f(self.gamma2.to_bits());
        f(self.vbx.to_bits());
        f(self.vbm.to_bits());
        f(self.xt.to_bits());
        f(self.k1.to_bits());
        f(self.kt1.to_bits());
        f(self.kt1l.to_bits());
        f(self.kt2.to_bits());
        f(self.k2.to_bits());
        f(self.k3.to_bits());
        f(self.k3b.to_bits());
        f(self.w0.to_bits());
        f(self.dvtp0.to_bits());
        f(self.dvtp1.to_bits());
        f(self.lpe0.to_bits());
        f(self.lpeb.to_bits());
        f(self.dvt0.to_bits());
        f(self.dvt1.to_bits());
        f(self.dvt2.to_bits());
        f(self.dvt0w.to_bits());
        f(self.dvt1w.to_bits());
        f(self.dvt2w.to_bits());
        f(self.drout.to_bits());
        f(self.dsub.to_bits());
        f(self.vth0.to_bits());
        f(self.eu.to_bits());
        f(self.ua.to_bits());
        f(self.ua1.to_bits());
        f(self.ub.to_bits());
        f(self.ub1.to_bits());
        f(self.uc.to_bits());
        f(self.uc1.to_bits());
        f(self.ud.to_bits());
        f(self.ud1.to_bits());
        f(self.up.to_bits());
        f(self.lp.to_bits());
        f(self.u0.to_bits());
        f(self.ute.to_bits());
        f(self.voff.to_bits());
        f(self.tvoff.to_bits());
        f(self.minv.to_bits());
        f(self.minvcv.to_bits());
        f(self.voffl.to_bits());
        f(self.voffcvl.to_bits());
        f(self.delta.to_bits());
        f(self.rdsw.to_bits());
        f(self.rdswmin.to_bits());
        f(self.rdwmin.to_bits());
        f(self.rswmin.to_bits());
        f(self.rsw.to_bits());
        f(self.rdw.to_bits());
        f(self.prwg.to_bits());
        f(self.prwb.to_bits());
        f(self.prt.to_bits());
        f(self.eta0.to_bits());
        f(self.etab.to_bits());
        f(self.pclm.to_bits());
        f(self.pdibl1.to_bits());
        f(self.pdibl2.to_bits());
        f(self.pdiblb.to_bits());
        f(self.fprout.to_bits());
        f(self.pdits.to_bits());
        f(self.pditsd.to_bits());
        f(self.pditsl.to_bits());
        f(self.pscbe1.to_bits());
        f(self.pscbe2.to_bits());
        f(self.pvag.to_bits());
        f(self.wr.to_bits());
        f(self.dwg.to_bits());
        f(self.dwb.to_bits());
        f(self.b0.to_bits());
        f(self.b1.to_bits());
        f(self.alpha0.to_bits());
        f(self.alpha1.to_bits());
        f(self.beta0.to_bits());
        f(self.agidl.to_bits());
        f(self.bgidl.to_bits());
        f(self.cgidl.to_bits());
        f(self.egidl.to_bits());
        f(self.agisl.to_bits());
        f(self.bgisl.to_bits());
        f(self.cgisl.to_bits());
        f(self.egisl.to_bits());
        f(self.aigc.to_bits());
        f(self.bigc.to_bits());
        f(self.cigc.to_bits());
        f(self.aigsd.to_bits());
        f(self.bigsd.to_bits());
        f(self.cigsd.to_bits());
        f(self.aigs.to_bits());
        f(self.bigs.to_bits());
        f(self.cigs.to_bits());
        f(self.aigd.to_bits());
        f(self.bigd.to_bits());
        f(self.cigd.to_bits());
        f(self.aigbacc.to_bits());
        f(self.bigbacc.to_bits());
        f(self.cigbacc.to_bits());
        f(self.aigbinv.to_bits());
        f(self.bigbinv.to_bits());
        f(self.cigbinv.to_bits());
        f(self.nigc.to_bits());
        f(self.nigbacc.to_bits());
        f(self.nigbinv.to_bits());
        f(self.ntox.to_bits());
        f(self.eigbinv.to_bits());
        f(self.pigcd.to_bits());
        f(self.poxedge.to_bits());
        f(self.toxref.to_bits());
        f(self.ijthdfwd.to_bits());
        f(self.ijthsfwd.to_bits());
        f(self.ijthdrev.to_bits());
        f(self.ijthsrev.to_bits());
        f(self.xjbvd.to_bits());
        f(self.xjbvs.to_bits());
        f(self.bvd.to_bits());
        f(self.bvs.to_bits());
        f(self.jtss.to_bits());
        f(self.jtsd.to_bits());
        f(self.jtssws.to_bits());
        f(self.jtsswd.to_bits());
        f(self.jtsswgs.to_bits());
        f(self.jtsswgd.to_bits());
        f(self.njts.to_bits());
        f(self.njtssw.to_bits());
        f(self.njtsswg.to_bits());
        f(self.njtsd.to_bits());
        f(self.njtsswd.to_bits());
        f(self.njtsswgd.to_bits());
        f(self.xtss.to_bits());
        f(self.xtsd.to_bits());
        f(self.xtssws.to_bits());
        f(self.xtsswd.to_bits());
        f(self.xtsswgs.to_bits());
        f(self.xtsswgd.to_bits());
        f(self.tnjts.to_bits());
        f(self.tnjtssw.to_bits());
        f(self.tnjtsswg.to_bits());
        f(self.tnjtsd.to_bits());
        f(self.tnjtsswd.to_bits());
        f(self.tnjtsswgd.to_bits());
        f(self.vtss.to_bits());
        f(self.vtsd.to_bits());
        f(self.vtssws.to_bits());
        f(self.vtsswd.to_bits());
        f(self.vtsswgs.to_bits());
        f(self.vtsswgd.to_bits());
        f(self.xrcrg1.to_bits());
        f(self.xrcrg2.to_bits());
        f(self.lambda.to_bits());
        f(self.vtl.to_bits());
        f(self.lc.to_bits());
        f(self.xn.to_bits());
        f(self.vfbsdoff.to_bits());
        f(self.lintnoi.to_bits());
        f(self.tvfbsdoff.to_bits());
        f(self.vfb.to_bits());
        f(self.gbmin.to_bits());
        f(self.rbdb.to_bits());
        f(self.rbsb.to_bits());
        f(self.rbpb.to_bits());
        f(self.rbps.to_bits());
        f(self.rbpd.to_bits());
        f(self.rbps0.to_bits());
        f(self.rbpsl.to_bits());
        f(self.rbpsw.to_bits());
        f(self.rbpsnf.to_bits());
        f(self.rbpd0.to_bits());
        f(self.rbpdl.to_bits());
        f(self.rbpdw.to_bits());
        f(self.rbpdnf.to_bits());
        f(self.rbpbx0.to_bits());
        f(self.rbpbxl.to_bits());
        f(self.rbpbxw.to_bits());
        f(self.rbpbxnf.to_bits());
        f(self.rbpby0.to_bits());
        f(self.rbpbyl.to_bits());
        f(self.rbpbyw.to_bits());
        f(self.rbpbynf.to_bits());
        f(self.rbsbx0.to_bits());
        f(self.rbsby0.to_bits());
        f(self.rbdbx0.to_bits());
        f(self.rbdby0.to_bits());
        f(self.rbsdbxl.to_bits());
        f(self.rbsdbxw.to_bits());
        f(self.rbsdbxnf.to_bits());
        f(self.rbsdbyl.to_bits());
        f(self.rbsdbyw.to_bits());
        f(self.rbsdbynf.to_bits());
        f(self.tnoia.to_bits());
        f(self.tnoib.to_bits());
        f(self.rnoia.to_bits());
        f(self.rnoib.to_bits());
        f(self.ntnoi.to_bits());
        f(self.cgsl.to_bits());
        f(self.cgdl.to_bits());
        f(self.ckappas.to_bits());
        f(self.ckappad.to_bits());
        f(self.cf.to_bits());
        f(self.vfbcv.to_bits());
        f(self.clc.to_bits());
        f(self.cle.to_bits());
        f(self.dwc.to_bits());
        f(self.dlc.to_bits());
        f(self.xw.to_bits());
        f(self.xl.to_bits());
        f(self.dlcig.to_bits());
        f(self.dlcigd.to_bits());
        f(self.dwj.to_bits());
        f(self.noff.to_bits());
        f(self.voffcv.to_bits());
        f(self.acde.to_bits());
        f(self.moin.to_bits());
        f(self.tcj.to_bits());
        f(self.tcjsw.to_bits());
        f(self.tcjswg.to_bits());
        f(self.tpb.to_bits());
        f(self.tpbsw.to_bits());
        f(self.tpbswg.to_bits());
        f(self.dmcg.to_bits());
        f(self.dmci.to_bits());
        f(self.dmdg.to_bits());
        f(self.dmcgt.to_bits());
        f(self.xgw.to_bits());
        f(self.xgl.to_bits());
        f(self.rshg.to_bits());
        f(self.ngcon.to_bits());
        f(self.lcdsc.to_bits());
        f(self.lcdscb.to_bits());
        f(self.lcdscd.to_bits());
        f(self.lcit.to_bits());
        f(self.lnfactor.to_bits());
        f(self.lxj.to_bits());
        f(self.lvsat.to_bits());
        f(self.lat.to_bits());
        f(self.la0.to_bits());
        f(self.lags.to_bits());
        f(self.la1.to_bits());
        f(self.la2.to_bits());
        f(self.lketa.to_bits());
        f(self.lnsub.to_bits());
        f(self.lndep.to_bits());
        f(self.lnsd.to_bits());
        f(self.lphin.to_bits());
        f(self.lngate.to_bits());
        f(self.lgamma1.to_bits());
        f(self.lgamma2.to_bits());
        f(self.lvbx.to_bits());
        f(self.lvbm.to_bits());
        f(self.lxt.to_bits());
        f(self.lk1.to_bits());
        f(self.lkt1.to_bits());
        f(self.lkt1l.to_bits());
        f(self.lkt2.to_bits());
        f(self.lk2.to_bits());
        f(self.lk3.to_bits());
        f(self.lk3b.to_bits());
        f(self.lw0.to_bits());
        f(self.ldvtp0.to_bits());
        f(self.ldvtp1.to_bits());
        f(self.llpe0.to_bits());
        f(self.llpeb.to_bits());
        f(self.ldvt0.to_bits());
        f(self.ldvt1.to_bits());
        f(self.ldvt2.to_bits());
        f(self.ldvt0w.to_bits());
        f(self.ldvt1w.to_bits());
        f(self.ldvt2w.to_bits());
        f(self.ldrout.to_bits());
        f(self.ldsub.to_bits());
        f(self.lvth0.to_bits());
        f(self.lua.to_bits());
        f(self.lua1.to_bits());
        f(self.lub.to_bits());
        f(self.lub1.to_bits());
        f(self.luc.to_bits());
        f(self.luc1.to_bits());
        f(self.lud.to_bits());
        f(self.lud1.to_bits());
        f(self.lup.to_bits());
        f(self.llp.to_bits());
        f(self.lu0.to_bits());
        f(self.leu.to_bits());
        f(self.lute.to_bits());
        f(self.lvoff.to_bits());
        f(self.ltvoff.to_bits());
        f(self.lminv.to_bits());
        f(self.lminvcv.to_bits());
        f(self.ldelta.to_bits());
        f(self.lrdsw.to_bits());
        f(self.lrsw.to_bits());
        f(self.lrdw.to_bits());
        f(self.lprwg.to_bits());
        f(self.lprwb.to_bits());
        f(self.lprt.to_bits());
        f(self.leta0.to_bits());
        f(self.letab.to_bits());
        f(self.lpclm.to_bits());
        f(self.lpdibl1.to_bits());
        f(self.lpdibl2.to_bits());
        f(self.lpdiblb.to_bits());
        f(self.lfprout.to_bits());
        f(self.lpdits.to_bits());
        f(self.lpditsd.to_bits());
        f(self.lpscbe1.to_bits());
        f(self.lpscbe2.to_bits());
        f(self.lpvag.to_bits());
        f(self.lwr.to_bits());
        f(self.ldwg.to_bits());
        f(self.ldwb.to_bits());
        f(self.lb0.to_bits());
        f(self.lb1.to_bits());
        f(self.lalpha0.to_bits());
        f(self.lalpha1.to_bits());
        f(self.lbeta0.to_bits());
        f(self.lvfb.to_bits());
        f(self.lagidl.to_bits());
        f(self.lbgidl.to_bits());
        f(self.lcgidl.to_bits());
        f(self.legidl.to_bits());
        f(self.lagisl.to_bits());
        f(self.lbgisl.to_bits());
        f(self.lcgisl.to_bits());
        f(self.legisl.to_bits());
        f(self.laigc.to_bits());
        f(self.lbigc.to_bits());
        f(self.lcigc.to_bits());
        f(self.laigsd.to_bits());
        f(self.lbigsd.to_bits());
        f(self.lcigsd.to_bits());
        f(self.laigs.to_bits());
        f(self.lbigs.to_bits());
        f(self.lcigs.to_bits());
        f(self.laigd.to_bits());
        f(self.lbigd.to_bits());
        f(self.lcigd.to_bits());
        f(self.laigbacc.to_bits());
        f(self.lbigbacc.to_bits());
        f(self.lcigbacc.to_bits());
        f(self.laigbinv.to_bits());
        f(self.lbigbinv.to_bits());
        f(self.lcigbinv.to_bits());
        f(self.lnigc.to_bits());
        f(self.lnigbacc.to_bits());
        f(self.lnigbinv.to_bits());
        f(self.lntox.to_bits());
        f(self.leigbinv.to_bits());
        f(self.lpigcd.to_bits());
        f(self.lpoxedge.to_bits());
        f(self.lxrcrg1.to_bits());
        f(self.lxrcrg2.to_bits());
        f(self.llambda.to_bits());
        f(self.lvtl.to_bits());
        f(self.lxn.to_bits());
        f(self.lvfbsdoff.to_bits());
        f(self.ltvfbsdoff.to_bits());
        f(self.lcgsl.to_bits());
        f(self.lcgdl.to_bits());
        f(self.lckappas.to_bits());
        f(self.lckappad.to_bits());
        f(self.lcf.to_bits());
        f(self.lclc.to_bits());
        f(self.lcle.to_bits());
        f(self.lvfbcv.to_bits());
        f(self.lnoff.to_bits());
        f(self.lvoffcv.to_bits());
        f(self.lacde.to_bits());
        f(self.lmoin.to_bits());
        f(self.wcdsc.to_bits());
        f(self.wcdscb.to_bits());
        f(self.wcdscd.to_bits());
        f(self.wcit.to_bits());
        f(self.wnfactor.to_bits());
        f(self.wxj.to_bits());
        f(self.wvsat.to_bits());
        f(self.wat.to_bits());
        f(self.wa0.to_bits());
        f(self.wags.to_bits());
        f(self.wa1.to_bits());
        f(self.wa2.to_bits());
        f(self.wketa.to_bits());
        f(self.wnsub.to_bits());
        f(self.wndep.to_bits());
        f(self.wnsd.to_bits());
        f(self.wphin.to_bits());
        f(self.wngate.to_bits());
        f(self.wgamma1.to_bits());
        f(self.wgamma2.to_bits());
        f(self.wvbx.to_bits());
        f(self.wvbm.to_bits());
        f(self.wxt.to_bits());
        f(self.wk1.to_bits());
        f(self.wkt1.to_bits());
        f(self.wkt1l.to_bits());
        f(self.wkt2.to_bits());
        f(self.wk2.to_bits());
        f(self.wk3.to_bits());
        f(self.wk3b.to_bits());
        f(self.ww0.to_bits());
        f(self.wdvtp0.to_bits());
        f(self.wdvtp1.to_bits());
        f(self.wlpe0.to_bits());
        f(self.wlpeb.to_bits());
        f(self.wdvt0.to_bits());
        f(self.wdvt1.to_bits());
        f(self.wdvt2.to_bits());
        f(self.wdvt0w.to_bits());
        f(self.wdvt1w.to_bits());
        f(self.wdvt2w.to_bits());
        f(self.wdrout.to_bits());
        f(self.wdsub.to_bits());
        f(self.wvth0.to_bits());
        f(self.wua.to_bits());
        f(self.wua1.to_bits());
        f(self.wub.to_bits());
        f(self.wub1.to_bits());
        f(self.wuc.to_bits());
        f(self.wuc1.to_bits());
        f(self.wud.to_bits());
        f(self.wud1.to_bits());
        f(self.wup.to_bits());
        f(self.wlp.to_bits());
        f(self.wu0.to_bits());
        f(self.weu.to_bits());
        f(self.wute.to_bits());
        f(self.wvoff.to_bits());
        f(self.wtvoff.to_bits());
        f(self.wminv.to_bits());
        f(self.wminvcv.to_bits());
        f(self.wdelta.to_bits());
        f(self.wrdsw.to_bits());
        f(self.wrsw.to_bits());
        f(self.wrdw.to_bits());
        f(self.wprwg.to_bits());
        f(self.wprwb.to_bits());
        f(self.wprt.to_bits());
        f(self.weta0.to_bits());
        f(self.wetab.to_bits());
        f(self.wpclm.to_bits());
        f(self.wpdibl1.to_bits());
        f(self.wpdibl2.to_bits());
        f(self.wpdiblb.to_bits());
        f(self.wfprout.to_bits());
        f(self.wpdits.to_bits());
        f(self.wpditsd.to_bits());
        f(self.wpscbe1.to_bits());
        f(self.wpscbe2.to_bits());
        f(self.wpvag.to_bits());
        f(self.wwr.to_bits());
        f(self.wdwg.to_bits());
        f(self.wdwb.to_bits());
        f(self.wb0.to_bits());
        f(self.wb1.to_bits());
        f(self.walpha0.to_bits());
        f(self.walpha1.to_bits());
        f(self.wbeta0.to_bits());
        f(self.wvfb.to_bits());
        f(self.wagidl.to_bits());
        f(self.wbgidl.to_bits());
        f(self.wcgidl.to_bits());
        f(self.wegidl.to_bits());
        f(self.wagisl.to_bits());
        f(self.wbgisl.to_bits());
        f(self.wcgisl.to_bits());
        f(self.wegisl.to_bits());
        f(self.waigc.to_bits());
        f(self.wbigc.to_bits());
        f(self.wcigc.to_bits());
        f(self.waigsd.to_bits());
        f(self.wbigsd.to_bits());
        f(self.wcigsd.to_bits());
        f(self.waigs.to_bits());
        f(self.wbigs.to_bits());
        f(self.wcigs.to_bits());
        f(self.waigd.to_bits());
        f(self.wbigd.to_bits());
        f(self.wcigd.to_bits());
        f(self.waigbacc.to_bits());
        f(self.wbigbacc.to_bits());
        f(self.wcigbacc.to_bits());
        f(self.waigbinv.to_bits());
        f(self.wbigbinv.to_bits());
        f(self.wcigbinv.to_bits());
        f(self.wnigc.to_bits());
        f(self.wnigbacc.to_bits());
        f(self.wnigbinv.to_bits());
        f(self.wntox.to_bits());
        f(self.weigbinv.to_bits());
        f(self.wpigcd.to_bits());
        f(self.wpoxedge.to_bits());
        f(self.wxrcrg1.to_bits());
        f(self.wxrcrg2.to_bits());
        f(self.wlambda.to_bits());
        f(self.wvtl.to_bits());
        f(self.wxn.to_bits());
        f(self.wvfbsdoff.to_bits());
        f(self.wtvfbsdoff.to_bits());
        f(self.wcgsl.to_bits());
        f(self.wcgdl.to_bits());
        f(self.wckappas.to_bits());
        f(self.wckappad.to_bits());
        f(self.wcf.to_bits());
        f(self.wclc.to_bits());
        f(self.wcle.to_bits());
        f(self.wvfbcv.to_bits());
        f(self.wnoff.to_bits());
        f(self.wvoffcv.to_bits());
        f(self.wacde.to_bits());
        f(self.wmoin.to_bits());
        f(self.pcdsc.to_bits());
        f(self.pcdscb.to_bits());
        f(self.pcdscd.to_bits());
        f(self.pcit.to_bits());
        f(self.pnfactor.to_bits());
        f(self.pxj.to_bits());
        f(self.pvsat.to_bits());
        f(self.pat.to_bits());
        f(self.pa0.to_bits());
        f(self.pags.to_bits());
        f(self.pa1.to_bits());
        f(self.pa2.to_bits());
        f(self.pketa.to_bits());
        f(self.pnsub.to_bits());
        f(self.pndep.to_bits());
        f(self.pnsd.to_bits());
        f(self.pphin.to_bits());
        f(self.pngate.to_bits());
        f(self.pgamma1.to_bits());
        f(self.pgamma2.to_bits());
        f(self.pvbx.to_bits());
        f(self.pvbm.to_bits());
        f(self.pxt.to_bits());
        f(self.pk1.to_bits());
        f(self.pkt1.to_bits());
        f(self.pkt1l.to_bits());
        f(self.pkt2.to_bits());
        f(self.pk2.to_bits());
        f(self.pk3.to_bits());
        f(self.pk3b.to_bits());
        f(self.pw0.to_bits());
        f(self.pdvtp0.to_bits());
        f(self.pdvtp1.to_bits());
        f(self.plpe0.to_bits());
        f(self.plpeb.to_bits());
        f(self.pdvt0.to_bits());
        f(self.pdvt1.to_bits());
        f(self.pdvt2.to_bits());
        f(self.pdvt0w.to_bits());
        f(self.pdvt1w.to_bits());
        f(self.pdvt2w.to_bits());
        f(self.pdrout.to_bits());
        f(self.pdsub.to_bits());
        f(self.pvth0.to_bits());
        f(self.pua.to_bits());
        f(self.pua1.to_bits());
        f(self.pub_.to_bits());
        f(self.pub1.to_bits());
        f(self.puc.to_bits());
        f(self.puc1.to_bits());
        f(self.pud.to_bits());
        f(self.pud1.to_bits());
        f(self.pup.to_bits());
        f(self.plp.to_bits());
        f(self.pu0.to_bits());
        f(self.peu.to_bits());
        f(self.pute.to_bits());
        f(self.pvoff.to_bits());
        f(self.ptvoff.to_bits());
        f(self.pminv.to_bits());
        f(self.pminvcv.to_bits());
        f(self.pdelta.to_bits());
        f(self.prdsw.to_bits());
        f(self.prsw.to_bits());
        f(self.prdw.to_bits());
        f(self.pprwg.to_bits());
        f(self.pprwb.to_bits());
        f(self.pprt.to_bits());
        f(self.peta0.to_bits());
        f(self.petab.to_bits());
        f(self.ppclm.to_bits());
        f(self.ppdibl1.to_bits());
        f(self.ppdibl2.to_bits());
        f(self.ppdiblb.to_bits());
        f(self.pfprout.to_bits());
        f(self.ppdits.to_bits());
        f(self.ppditsd.to_bits());
        f(self.ppscbe1.to_bits());
        f(self.ppscbe2.to_bits());
        f(self.ppvag.to_bits());
        f(self.pwr.to_bits());
        f(self.pdwg.to_bits());
        f(self.pdwb.to_bits());
        f(self.pb0.to_bits());
        f(self.pb1.to_bits());
        f(self.palpha0.to_bits());
        f(self.palpha1.to_bits());
        f(self.pbeta0.to_bits());
        f(self.pvfb.to_bits());
        f(self.pagidl.to_bits());
        f(self.pbgidl.to_bits());
        f(self.pcgidl.to_bits());
        f(self.pegidl.to_bits());
        f(self.pagisl.to_bits());
        f(self.pbgisl.to_bits());
        f(self.pcgisl.to_bits());
        f(self.pegisl.to_bits());
        f(self.paigc.to_bits());
        f(self.pbigc.to_bits());
        f(self.pcigc.to_bits());
        f(self.paigsd.to_bits());
        f(self.pbigsd.to_bits());
        f(self.pcigsd.to_bits());
        f(self.paigs.to_bits());
        f(self.pbigs.to_bits());
        f(self.pcigs.to_bits());
        f(self.paigd.to_bits());
        f(self.pbigd.to_bits());
        f(self.pcigd.to_bits());
        f(self.paigbacc.to_bits());
        f(self.pbigbacc.to_bits());
        f(self.pcigbacc.to_bits());
        f(self.paigbinv.to_bits());
        f(self.pbigbinv.to_bits());
        f(self.pcigbinv.to_bits());
        f(self.pnigc.to_bits());
        f(self.pnigbacc.to_bits());
        f(self.pnigbinv.to_bits());
        f(self.pntox.to_bits());
        f(self.peigbinv.to_bits());
        f(self.ppigcd.to_bits());
        f(self.ppoxedge.to_bits());
        f(self.pxrcrg1.to_bits());
        f(self.pxrcrg2.to_bits());
        f(self.plambda.to_bits());
        f(self.pvtl.to_bits());
        f(self.pxn.to_bits());
        f(self.pvfbsdoff.to_bits());
        f(self.ptvfbsdoff.to_bits());
        f(self.pcgsl.to_bits());
        f(self.pcgdl.to_bits());
        f(self.pckappas.to_bits());
        f(self.pckappad.to_bits());
        f(self.pcf.to_bits());
        f(self.pclc.to_bits());
        f(self.pcle.to_bits());
        f(self.pvfbcv.to_bits());
        f(self.pnoff.to_bits());
        f(self.pvoffcv.to_bits());
        f(self.pacde.to_bits());
        f(self.pmoin.to_bits());
        f(self.tnom.to_bits());
        f(self.cgso.to_bits());
        f(self.cgdo.to_bits());
        f(self.cgbo.to_bits());
        f(self.xpart.to_bits());
        f(self.cfringout.to_bits());
        f(self.cfringmax.to_bits());
        f(self.sheetresistance.to_bits());
        f(self.sjctsatcurdensity.to_bits());
        f(self.djctsatcurdensity.to_bits());
        f(self.sjctsidewallsatcurdensity.to_bits());
        f(self.djctsidewallsatcurdensity.to_bits());
        f(self.sjctgatesidewallsatcurdensity.to_bits());
        f(self.djctgatesidewallsatcurdensity.to_bits());
        f(self.sbulkjctpotential.to_bits());
        f(self.dbulkjctpotential.to_bits());
        f(self.sbulkjctbotgradingcoeff.to_bits());
        f(self.dbulkjctbotgradingcoeff.to_bits());
        f(self.sbulkjctsidegradingcoeff.to_bits());
        f(self.dbulkjctsidegradingcoeff.to_bits());
        f(self.sbulkjctgatesidegradingcoeff.to_bits());
        f(self.dbulkjctgatesidegradingcoeff.to_bits());
        f(self.ssidewalljctpotential.to_bits());
        f(self.dsidewalljctpotential.to_bits());
        f(self.sgatesidewalljctpotential.to_bits());
        f(self.dgatesidewalljctpotential.to_bits());
        f(self.sunitareajctcap.to_bits());
        f(self.dunitareajctcap.to_bits());
        f(self.sunitlengthsidewalljctcap.to_bits());
        f(self.dunitlengthsidewalljctcap.to_bits());
        f(self.sunitlengthgatesidewalljctcap.to_bits());
        f(self.dunitlengthgatesidewalljctcap.to_bits());
        f(self.sjctemissioncoeff.to_bits());
        f(self.djctemissioncoeff.to_bits());
        f(self.sjcttempexponent.to_bits());
        f(self.djcttempexponent.to_bits());
        f(self.njtsstemp.to_bits());
        f(self.njtsswstemp.to_bits());
        f(self.njtsswgstemp.to_bits());
        f(self.njtsdtemp.to_bits());
        f(self.njtsswdtemp.to_bits());
        f(self.njtsswgdtemp.to_bits());
        f(self.lint.to_bits());
        f(self.ll.to_bits());
        f(self.llc.to_bits());
        f(self.lln.to_bits());
        f(self.lw.to_bits());
        f(self.lwc.to_bits());
        f(self.lwn.to_bits());
        f(self.lwl.to_bits());
        f(self.lwlc.to_bits());
        f(self.lmin.to_bits());
        f(self.lmax.to_bits());
        f(self.wint.to_bits());
        f(self.wl.to_bits());
        f(self.wlc.to_bits());
        f(self.wln.to_bits());
        f(self.ww.to_bits());
        f(self.wwc.to_bits());
        f(self.wwn.to_bits());
        f(self.wwl.to_bits());
        f(self.wwlc.to_bits());
        f(self.wmin.to_bits());
        f(self.wmax.to_bits());
        f(self.saref.to_bits());
        f(self.sbref.to_bits());
        f(self.wlod.to_bits());
        f(self.ku0.to_bits());
        f(self.kvsat.to_bits());
        f(self.kvth0.to_bits());
        f(self.tku0.to_bits());
        f(self.llodku0.to_bits());
        f(self.wlodku0.to_bits());
        f(self.llodvth.to_bits());
        f(self.wlodvth.to_bits());
        f(self.lku0.to_bits());
        f(self.wku0.to_bits());
        f(self.pku0.to_bits());
        f(self.lkvth0.to_bits());
        f(self.wkvth0.to_bits());
        f(self.pkvth0.to_bits());
        f(self.stk2.to_bits());
        f(self.lodk2.to_bits());
        f(self.steta0.to_bits());
        f(self.lodeta0.to_bits());
        f(self.web.to_bits());
        f(self.wec.to_bits());
        f(self.kvth0we.to_bits());
        f(self.k2we.to_bits());
        f(self.ku0we.to_bits());
        f(self.scref.to_bits());
        f(self.wpemod.to_bits());
        f(self.lkvth0we.to_bits());
        f(self.lk2we.to_bits());
        f(self.lku0we.to_bits());
        f(self.wkvth0we.to_bits());
        f(self.wk2we.to_bits());
        f(self.wku0we.to_bits());
        f(self.pkvth0we.to_bits());
        f(self.pk2we.to_bits());
        f(self.pku0we.to_bits());
        f(self.eg0.to_bits());
        f(self.vtm.to_bits());
        f(self.vtm0.to_bits());
        f(self.coxe.to_bits());
        f(self.coxp.to_bits());
        f(self.cof1.to_bits());
        f(self.cof2.to_bits());
        f(self.cof3.to_bits());
        f(self.cof4.to_bits());
        f(self.vcrit.to_bits());
        f(self.factor1.to_bits());
        f(self.phibs.to_bits());
        f(self.phibsws.to_bits());
        f(self.phibswgs.to_bits());
        f(self.sjcttempsatcurdensity.to_bits());
        f(self.sjctsidewalltempsatcurdensity.to_bits());
        f(self.sjctgatesidewalltempsatcurdensity.to_bits());
        f(self.phibd.to_bits());
        f(self.phibswd.to_bits());
        f(self.phibswgd.to_bits());
        f(self.djcttempsatcurdensity.to_bits());
        f(self.djctsidewalltempsatcurdensity.to_bits());
        f(self.djctgatesidewalltempsatcurdensity.to_bits());
        f(self.sunitareatempjctcap.to_bits());
        f(self.dunitareatempjctcap.to_bits());
        f(self.sunitlengthsidewalltempjctcap.to_bits());
        f(self.dunitlengthsidewalltempjctcap.to_bits());
        f(self.sunitlengthgatesidewalltempjctcap.to_bits());
        f(self.dunitlengthgatesidewalltempjctcap.to_bits());
        f(self.oxidetrapdensitya.to_bits());
        f(self.oxidetrapdensityb.to_bits());
        f(self.oxidetrapdensityc.to_bits());
        f(self.em.to_bits());
        f(self.ef.to_bits());
        f(self.af.to_bits());
        f(self.kf.to_bits());
        f(self.mobmod_given as u64);
        f(self.binunit_given as u64);
        f(self.cvchargemod_given as u64);
        f(self.capmod_given as u64);
        f(self.diomod_given as u64);
        f(self.rdsmod_given as u64);
        f(self.rbodymod_given as u64);
        f(self.rgatemod_given as u64);
        f(self.permod_given as u64);
        f(self.geomod_given as u64);
        f(self.paramchk_given as u64);
        f(self.trnqsmod_given as u64);
        f(self.acnqsmod_given as u64);
        f(self.fnoimod_given as u64);
        f(self.tnoimod_given as u64);
        f(self.mtrlmod_given as u64);
        f(self.igcmod_given as u64);
        f(self.igbmod_given as u64);
        f(self.tempmod_given as u64);
        f(self.type_given as u64);
        f(self.toxref_given as u64);
        f(self.eot_given as u64);
        f(self.vddeot_given as u64);
        f(self.ados_given as u64);
        f(self.bdos_given as u64);
        f(self.toxe_given as u64);
        f(self.toxp_given as u64);
        f(self.toxm_given as u64);
        f(self.dtox_given as u64);
        f(self.epsrox_given as u64);
        f(self.version_given as u64);
        f(self.cdsc_given as u64);
        f(self.cdscb_given as u64);
        f(self.cdscd_given as u64);
        f(self.cit_given as u64);
        f(self.nfactor_given as u64);
        f(self.xj_given as u64);
        f(self.vsat_given as u64);
        f(self.at_given as u64);
        f(self.a0_given as u64);
        f(self.ags_given as u64);
        f(self.a1_given as u64);
        f(self.a2_given as u64);
        f(self.keta_given as u64);
        f(self.nsub_given as u64);
        f(self.phig_given as u64);
        f(self.epsrgate_given as u64);
        f(self.easub_given as u64);
        f(self.epsrsub_given as u64);
        f(self.ni0sub_given as u64);
        f(self.bg0sub_given as u64);
        f(self.tbgasub_given as u64);
        f(self.tbgbsub_given as u64);
        f(self.ndep_given as u64);
        f(self.nsd_given as u64);
        f(self.phin_given as u64);
        f(self.ngate_given as u64);
        f(self.gamma1_given as u64);
        f(self.gamma2_given as u64);
        f(self.vbx_given as u64);
        f(self.vbm_given as u64);
        f(self.xt_given as u64);
        f(self.k1_given as u64);
        f(self.kt1_given as u64);
        f(self.kt1l_given as u64);
        f(self.kt2_given as u64);
        f(self.k2_given as u64);
        f(self.k3_given as u64);
        f(self.k3b_given as u64);
        f(self.w0_given as u64);
        f(self.dvtp0_given as u64);
        f(self.dvtp1_given as u64);
        f(self.lpe0_given as u64);
        f(self.lpeb_given as u64);
        f(self.dvt0_given as u64);
        f(self.dvt1_given as u64);
        f(self.dvt2_given as u64);
        f(self.dvt0w_given as u64);
        f(self.dvt1w_given as u64);
        f(self.dvt2w_given as u64);
        f(self.drout_given as u64);
        f(self.dsub_given as u64);
        f(self.vth0_given as u64);
        f(self.eu_given as u64);
        f(self.ua_given as u64);
        f(self.ua1_given as u64);
        f(self.ub_given as u64);
        f(self.ub1_given as u64);
        f(self.uc_given as u64);
        f(self.uc1_given as u64);
        f(self.ud_given as u64);
        f(self.ud1_given as u64);
        f(self.up_given as u64);
        f(self.lp_given as u64);
        f(self.u0_given as u64);
        f(self.ute_given as u64);
        f(self.voff_given as u64);
        f(self.tvoff_given as u64);
        f(self.voffl_given as u64);
        f(self.voffcvl_given as u64);
        f(self.minv_given as u64);
        f(self.minvcv_given as u64);
        f(self.rdsw_given as u64);
        f(self.rdswmin_given as u64);
        f(self.rdwmin_given as u64);
        f(self.rswmin_given as u64);
        f(self.rsw_given as u64);
        f(self.rdw_given as u64);
        f(self.prwg_given as u64);
        f(self.prwb_given as u64);
        f(self.prt_given as u64);
        f(self.eta0_given as u64);
        f(self.etab_given as u64);
        f(self.pclm_given as u64);
        f(self.pdibl1_given as u64);
        f(self.pdibl2_given as u64);
        f(self.pdiblb_given as u64);
        f(self.fprout_given as u64);
        f(self.pdits_given as u64);
        f(self.pditsd_given as u64);
        f(self.pditsl_given as u64);
        f(self.pscbe1_given as u64);
        f(self.pscbe2_given as u64);
        f(self.pvag_given as u64);
        f(self.delta_given as u64);
        f(self.wr_given as u64);
        f(self.dwg_given as u64);
        f(self.dwb_given as u64);
        f(self.b0_given as u64);
        f(self.b1_given as u64);
        f(self.alpha0_given as u64);
        f(self.alpha1_given as u64);
        f(self.beta0_given as u64);
        f(self.agidl_given as u64);
        f(self.bgidl_given as u64);
        f(self.cgidl_given as u64);
        f(self.egidl_given as u64);
        f(self.agisl_given as u64);
        f(self.bgisl_given as u64);
        f(self.cgisl_given as u64);
        f(self.egisl_given as u64);
        f(self.aigc_given as u64);
        f(self.bigc_given as u64);
        f(self.cigc_given as u64);
        f(self.aigsd_given as u64);
        f(self.bigsd_given as u64);
        f(self.cigsd_given as u64);
        f(self.aigs_given as u64);
        f(self.bigs_given as u64);
        f(self.cigs_given as u64);
        f(self.aigd_given as u64);
        f(self.bigd_given as u64);
        f(self.cigd_given as u64);
        f(self.aigbacc_given as u64);
        f(self.bigbacc_given as u64);
        f(self.cigbacc_given as u64);
        f(self.aigbinv_given as u64);
        f(self.bigbinv_given as u64);
        f(self.cigbinv_given as u64);
        f(self.nigc_given as u64);
        f(self.nigbinv_given as u64);
        f(self.nigbacc_given as u64);
        f(self.ntox_given as u64);
        f(self.eigbinv_given as u64);
        f(self.pigcd_given as u64);
        f(self.poxedge_given as u64);
        f(self.ijthdfwd_given as u64);
        f(self.ijthsfwd_given as u64);
        f(self.ijthdrev_given as u64);
        f(self.ijthsrev_given as u64);
        f(self.xjbvd_given as u64);
        f(self.xjbvs_given as u64);
        f(self.bvd_given as u64);
        f(self.bvs_given as u64);
        f(self.jtss_given as u64);
        f(self.jtsd_given as u64);
        f(self.jtssws_given as u64);
        f(self.jtsswd_given as u64);
        f(self.jtsswgs_given as u64);
        f(self.jtsswgd_given as u64);
        f(self.njts_given as u64);
        f(self.njtssw_given as u64);
        f(self.njtsswg_given as u64);
        f(self.njtsd_given as u64);
        f(self.njtsswd_given as u64);
        f(self.njtsswgd_given as u64);
        f(self.xtss_given as u64);
        f(self.xtsd_given as u64);
        f(self.xtssws_given as u64);
        f(self.xtsswd_given as u64);
        f(self.xtsswgs_given as u64);
        f(self.xtsswgd_given as u64);
        f(self.tnjts_given as u64);
        f(self.tnjtssw_given as u64);
        f(self.tnjtsswg_given as u64);
        f(self.tnjtsd_given as u64);
        f(self.tnjtsswd_given as u64);
        f(self.tnjtsswgd_given as u64);
        f(self.vtss_given as u64);
        f(self.vtsd_given as u64);
        f(self.vtssws_given as u64);
        f(self.vtsswd_given as u64);
        f(self.vtsswgs_given as u64);
        f(self.vtsswgd_given as u64);
        f(self.vfb_given as u64);
        f(self.gbmin_given as u64);
        f(self.rbdb_given as u64);
        f(self.rbsb_given as u64);
        f(self.rbps_given as u64);
        f(self.rbpd_given as u64);
        f(self.rbpb_given as u64);
        f(self.rbps0_given as u64);
        f(self.rbpsl_given as u64);
        f(self.rbpsw_given as u64);
        f(self.rbpsnf_given as u64);
        f(self.rbpd0_given as u64);
        f(self.rbpdl_given as u64);
        f(self.rbpdw_given as u64);
        f(self.rbpdnf_given as u64);
        f(self.rbpbx0_given as u64);
        f(self.rbpbxl_given as u64);
        f(self.rbpbxw_given as u64);
        f(self.rbpbxnf_given as u64);
        f(self.rbpby0_given as u64);
        f(self.rbpbyl_given as u64);
        f(self.rbpbyw_given as u64);
        f(self.rbpbynf_given as u64);
        f(self.rbsbx0_given as u64);
        f(self.rbsby0_given as u64);
        f(self.rbdbx0_given as u64);
        f(self.rbdby0_given as u64);
        f(self.rbsdbxl_given as u64);
        f(self.rbsdbxw_given as u64);
        f(self.rbsdbxnf_given as u64);
        f(self.rbsdbyl_given as u64);
        f(self.rbsdbyw_given as u64);
        f(self.rbsdbynf_given as u64);
        f(self.xrcrg1_given as u64);
        f(self.xrcrg2_given as u64);
        f(self.tnoia_given as u64);
        f(self.tnoib_given as u64);
        f(self.rnoia_given as u64);
        f(self.rnoib_given as u64);
        f(self.ntnoi_given as u64);
        f(self.lambda_given as u64);
        f(self.vtl_given as u64);
        f(self.lc_given as u64);
        f(self.xn_given as u64);
        f(self.vfbsdoff_given as u64);
        f(self.lintnoi_given as u64);
        f(self.tvfbsdoff_given as u64);
        f(self.cgsl_given as u64);
        f(self.cgdl_given as u64);
        f(self.ckappas_given as u64);
        f(self.ckappad_given as u64);
        f(self.cf_given as u64);
        f(self.vfbcv_given as u64);
        f(self.clc_given as u64);
        f(self.cle_given as u64);
        f(self.dwc_given as u64);
        f(self.dlc_given as u64);
        f(self.xw_given as u64);
        f(self.xl_given as u64);
        f(self.dlcig_given as u64);
        f(self.dlcigd_given as u64);
        f(self.dwj_given as u64);
        f(self.noff_given as u64);
        f(self.voffcv_given as u64);
        f(self.acde_given as u64);
        f(self.moin_given as u64);
        f(self.tcj_given as u64);
        f(self.tcjsw_given as u64);
        f(self.tcjswg_given as u64);
        f(self.tpb_given as u64);
        f(self.tpbsw_given as u64);
        f(self.tpbswg_given as u64);
        f(self.dmcg_given as u64);
        f(self.dmci_given as u64);
        f(self.dmdg_given as u64);
        f(self.dmcgt_given as u64);
        f(self.xgw_given as u64);
        f(self.xgl_given as u64);
        f(self.rshg_given as u64);
        f(self.ngcon_given as u64);
        f(self.lcdsc_given as u64);
        f(self.lcdscb_given as u64);
        f(self.lcdscd_given as u64);
        f(self.lcit_given as u64);
        f(self.lnfactor_given as u64);
        f(self.lxj_given as u64);
        f(self.lvsat_given as u64);
        f(self.lat_given as u64);
        f(self.la0_given as u64);
        f(self.lags_given as u64);
        f(self.la1_given as u64);
        f(self.la2_given as u64);
        f(self.lketa_given as u64);
        f(self.lnsub_given as u64);
        f(self.lndep_given as u64);
        f(self.lnsd_given as u64);
        f(self.lphin_given as u64);
        f(self.lngate_given as u64);
        f(self.lgamma1_given as u64);
        f(self.lgamma2_given as u64);
        f(self.lvbx_given as u64);
        f(self.lvbm_given as u64);
        f(self.lxt_given as u64);
        f(self.lk1_given as u64);
        f(self.lkt1_given as u64);
        f(self.lkt1l_given as u64);
        f(self.lkt2_given as u64);
        f(self.lk2_given as u64);
        f(self.lk3_given as u64);
        f(self.lk3b_given as u64);
        f(self.lw0_given as u64);
        f(self.ldvtp0_given as u64);
        f(self.ldvtp1_given as u64);
        f(self.llpe0_given as u64);
        f(self.llpeb_given as u64);
        f(self.ldvt0_given as u64);
        f(self.ldvt1_given as u64);
        f(self.ldvt2_given as u64);
        f(self.ldvt0w_given as u64);
        f(self.ldvt1w_given as u64);
        f(self.ldvt2w_given as u64);
        f(self.ldrout_given as u64);
        f(self.ldsub_given as u64);
        f(self.lvth0_given as u64);
        f(self.lua_given as u64);
        f(self.lua1_given as u64);
        f(self.lub_given as u64);
        f(self.lub1_given as u64);
        f(self.luc_given as u64);
        f(self.luc1_given as u64);
        f(self.lud_given as u64);
        f(self.lud1_given as u64);
        f(self.lup_given as u64);
        f(self.llp_given as u64);
        f(self.lu0_given as u64);
        f(self.leu_given as u64);
        f(self.lute_given as u64);
        f(self.lvoff_given as u64);
        f(self.ltvoff_given as u64);
        f(self.lminv_given as u64);
        f(self.lminvcv_given as u64);
        f(self.lrdsw_given as u64);
        f(self.lrsw_given as u64);
        f(self.lrdw_given as u64);
        f(self.lprwg_given as u64);
        f(self.lprwb_given as u64);
        f(self.lprt_given as u64);
        f(self.leta0_given as u64);
        f(self.letab_given as u64);
        f(self.lpclm_given as u64);
        f(self.lpdibl1_given as u64);
        f(self.lpdibl2_given as u64);
        f(self.lpdiblb_given as u64);
        f(self.lfprout_given as u64);
        f(self.lpdits_given as u64);
        f(self.lpditsd_given as u64);
        f(self.lpscbe1_given as u64);
        f(self.lpscbe2_given as u64);
        f(self.lpvag_given as u64);
        f(self.ldelta_given as u64);
        f(self.lwr_given as u64);
        f(self.ldwg_given as u64);
        f(self.ldwb_given as u64);
        f(self.lb0_given as u64);
        f(self.lb1_given as u64);
        f(self.lalpha0_given as u64);
        f(self.lalpha1_given as u64);
        f(self.lbeta0_given as u64);
        f(self.lvfb_given as u64);
        f(self.lagidl_given as u64);
        f(self.lbgidl_given as u64);
        f(self.lcgidl_given as u64);
        f(self.legidl_given as u64);
        f(self.lagisl_given as u64);
        f(self.lbgisl_given as u64);
        f(self.lcgisl_given as u64);
        f(self.legisl_given as u64);
        f(self.laigc_given as u64);
        f(self.lbigc_given as u64);
        f(self.lcigc_given as u64);
        f(self.laigsd_given as u64);
        f(self.lbigsd_given as u64);
        f(self.lcigsd_given as u64);
        f(self.laigs_given as u64);
        f(self.lbigs_given as u64);
        f(self.lcigs_given as u64);
        f(self.laigd_given as u64);
        f(self.lbigd_given as u64);
        f(self.lcigd_given as u64);
        f(self.laigbacc_given as u64);
        f(self.lbigbacc_given as u64);
        f(self.lcigbacc_given as u64);
        f(self.laigbinv_given as u64);
        f(self.lbigbinv_given as u64);
        f(self.lcigbinv_given as u64);
        f(self.lnigc_given as u64);
        f(self.lnigbinv_given as u64);
        f(self.lnigbacc_given as u64);
        f(self.lntox_given as u64);
        f(self.leigbinv_given as u64);
        f(self.lpigcd_given as u64);
        f(self.lpoxedge_given as u64);
        f(self.lxrcrg1_given as u64);
        f(self.lxrcrg2_given as u64);
        f(self.llambda_given as u64);
        f(self.lvtl_given as u64);
        f(self.lxn_given as u64);
        f(self.lvfbsdoff_given as u64);
        f(self.ltvfbsdoff_given as u64);
        f(self.lcgsl_given as u64);
        f(self.lcgdl_given as u64);
        f(self.lckappas_given as u64);
        f(self.lckappad_given as u64);
        f(self.lcf_given as u64);
        f(self.lclc_given as u64);
        f(self.lcle_given as u64);
        f(self.lvfbcv_given as u64);
        f(self.lnoff_given as u64);
        f(self.lvoffcv_given as u64);
        f(self.lacde_given as u64);
        f(self.lmoin_given as u64);
        f(self.wcdsc_given as u64);
        f(self.wcdscb_given as u64);
        f(self.wcdscd_given as u64);
        f(self.wcit_given as u64);
        f(self.wnfactor_given as u64);
        f(self.wxj_given as u64);
        f(self.wvsat_given as u64);
        f(self.wat_given as u64);
        f(self.wa0_given as u64);
        f(self.wags_given as u64);
        f(self.wa1_given as u64);
        f(self.wa2_given as u64);
        f(self.wketa_given as u64);
        f(self.wnsub_given as u64);
        f(self.wndep_given as u64);
        f(self.wnsd_given as u64);
        f(self.wphin_given as u64);
        f(self.wngate_given as u64);
        f(self.wgamma1_given as u64);
        f(self.wgamma2_given as u64);
        f(self.wvbx_given as u64);
        f(self.wvbm_given as u64);
        f(self.wxt_given as u64);
        f(self.wk1_given as u64);
        f(self.wkt1_given as u64);
        f(self.wkt1l_given as u64);
        f(self.wkt2_given as u64);
        f(self.wk2_given as u64);
        f(self.wk3_given as u64);
        f(self.wk3b_given as u64);
        f(self.ww0_given as u64);
        f(self.wdvtp0_given as u64);
        f(self.wdvtp1_given as u64);
        f(self.wlpe0_given as u64);
        f(self.wlpeb_given as u64);
        f(self.wdvt0_given as u64);
        f(self.wdvt1_given as u64);
        f(self.wdvt2_given as u64);
        f(self.wdvt0w_given as u64);
        f(self.wdvt1w_given as u64);
        f(self.wdvt2w_given as u64);
        f(self.wdrout_given as u64);
        f(self.wdsub_given as u64);
        f(self.wvth0_given as u64);
        f(self.wua_given as u64);
        f(self.wua1_given as u64);
        f(self.wub_given as u64);
        f(self.wub1_given as u64);
        f(self.wuc_given as u64);
        f(self.wuc1_given as u64);
        f(self.wud_given as u64);
        f(self.wud1_given as u64);
        f(self.wup_given as u64);
        f(self.wlp_given as u64);
        f(self.wu0_given as u64);
        f(self.weu_given as u64);
        f(self.wute_given as u64);
        f(self.wvoff_given as u64);
        f(self.wtvoff_given as u64);
        f(self.wminv_given as u64);
        f(self.wminvcv_given as u64);
        f(self.wrdsw_given as u64);
        f(self.wrsw_given as u64);
        f(self.wrdw_given as u64);
        f(self.wprwg_given as u64);
        f(self.wprwb_given as u64);
        f(self.wprt_given as u64);
        f(self.weta0_given as u64);
        f(self.wetab_given as u64);
        f(self.wpclm_given as u64);
        f(self.wpdibl1_given as u64);
        f(self.wpdibl2_given as u64);
        f(self.wpdiblb_given as u64);
        f(self.wfprout_given as u64);
        f(self.wpdits_given as u64);
        f(self.wpditsd_given as u64);
        f(self.wpscbe1_given as u64);
        f(self.wpscbe2_given as u64);
        f(self.wpvag_given as u64);
        f(self.wdelta_given as u64);
        f(self.wwr_given as u64);
        f(self.wdwg_given as u64);
        f(self.wdwb_given as u64);
        f(self.wb0_given as u64);
        f(self.wb1_given as u64);
        f(self.walpha0_given as u64);
        f(self.walpha1_given as u64);
        f(self.wbeta0_given as u64);
        f(self.wvfb_given as u64);
        f(self.wagidl_given as u64);
        f(self.wbgidl_given as u64);
        f(self.wcgidl_given as u64);
        f(self.wegidl_given as u64);
        f(self.wagisl_given as u64);
        f(self.wbgisl_given as u64);
        f(self.wcgisl_given as u64);
        f(self.wegisl_given as u64);
        f(self.waigc_given as u64);
        f(self.wbigc_given as u64);
        f(self.wcigc_given as u64);
        f(self.waigsd_given as u64);
        f(self.wbigsd_given as u64);
        f(self.wcigsd_given as u64);
        f(self.waigs_given as u64);
        f(self.wbigs_given as u64);
        f(self.wcigs_given as u64);
        f(self.waigd_given as u64);
        f(self.wbigd_given as u64);
        f(self.wcigd_given as u64);
        f(self.waigbacc_given as u64);
        f(self.wbigbacc_given as u64);
        f(self.wcigbacc_given as u64);
        f(self.waigbinv_given as u64);
        f(self.wbigbinv_given as u64);
        f(self.wcigbinv_given as u64);
        f(self.wnigc_given as u64);
        f(self.wnigbinv_given as u64);
        f(self.wnigbacc_given as u64);
        f(self.wntox_given as u64);
        f(self.weigbinv_given as u64);
        f(self.wpigcd_given as u64);
        f(self.wpoxedge_given as u64);
        f(self.wxrcrg1_given as u64);
        f(self.wxrcrg2_given as u64);
        f(self.wlambda_given as u64);
        f(self.wvtl_given as u64);
        f(self.wxn_given as u64);
        f(self.wvfbsdoff_given as u64);
        f(self.wtvfbsdoff_given as u64);
        f(self.wcgsl_given as u64);
        f(self.wcgdl_given as u64);
        f(self.wckappas_given as u64);
        f(self.wckappad_given as u64);
        f(self.wcf_given as u64);
        f(self.wclc_given as u64);
        f(self.wcle_given as u64);
        f(self.wvfbcv_given as u64);
        f(self.wnoff_given as u64);
        f(self.wvoffcv_given as u64);
        f(self.wacde_given as u64);
        f(self.wmoin_given as u64);
        f(self.pcdsc_given as u64);
        f(self.pcdscb_given as u64);
        f(self.pcdscd_given as u64);
        f(self.pcit_given as u64);
        f(self.pnfactor_given as u64);
        f(self.pxj_given as u64);
        f(self.pvsat_given as u64);
        f(self.pat_given as u64);
        f(self.pa0_given as u64);
        f(self.pags_given as u64);
        f(self.pa1_given as u64);
        f(self.pa2_given as u64);
        f(self.pketa_given as u64);
        f(self.pnsub_given as u64);
        f(self.pndep_given as u64);
        f(self.pnsd_given as u64);
        f(self.pphin_given as u64);
        f(self.pngate_given as u64);
        f(self.pgamma1_given as u64);
        f(self.pgamma2_given as u64);
        f(self.pvbx_given as u64);
        f(self.pvbm_given as u64);
        f(self.pxt_given as u64);
        f(self.pk1_given as u64);
        f(self.pkt1_given as u64);
        f(self.pkt1l_given as u64);
        f(self.pkt2_given as u64);
        f(self.pk2_given as u64);
        f(self.pk3_given as u64);
        f(self.pk3b_given as u64);
        f(self.pw0_given as u64);
        f(self.pdvtp0_given as u64);
        f(self.pdvtp1_given as u64);
        f(self.plpe0_given as u64);
        f(self.plpeb_given as u64);
        f(self.pdvt0_given as u64);
        f(self.pdvt1_given as u64);
        f(self.pdvt2_given as u64);
        f(self.pdvt0w_given as u64);
        f(self.pdvt1w_given as u64);
        f(self.pdvt2w_given as u64);
        f(self.pdrout_given as u64);
        f(self.pdsub_given as u64);
        f(self.pvth0_given as u64);
        f(self.pua_given as u64);
        f(self.pua1_given as u64);
        f(self.pub_given as u64);
        f(self.pub1_given as u64);
        f(self.puc_given as u64);
        f(self.puc1_given as u64);
        f(self.pud_given as u64);
        f(self.pud1_given as u64);
        f(self.pup_given as u64);
        f(self.plp_given as u64);
        f(self.pu0_given as u64);
        f(self.peu_given as u64);
        f(self.pute_given as u64);
        f(self.pvoff_given as u64);
        f(self.ptvoff_given as u64);
        f(self.pminv_given as u64);
        f(self.pminvcv_given as u64);
        f(self.prdsw_given as u64);
        f(self.prsw_given as u64);
        f(self.prdw_given as u64);
        f(self.pprwg_given as u64);
        f(self.pprwb_given as u64);
        f(self.pprt_given as u64);
        f(self.peta0_given as u64);
        f(self.petab_given as u64);
        f(self.ppclm_given as u64);
        f(self.ppdibl1_given as u64);
        f(self.ppdibl2_given as u64);
        f(self.ppdiblb_given as u64);
        f(self.pfprout_given as u64);
        f(self.ppdits_given as u64);
        f(self.ppditsd_given as u64);
        f(self.ppscbe1_given as u64);
        f(self.ppscbe2_given as u64);
        f(self.ppvag_given as u64);
        f(self.pdelta_given as u64);
        f(self.pwr_given as u64);
        f(self.pdwg_given as u64);
        f(self.pdwb_given as u64);
        f(self.pb0_given as u64);
        f(self.pb1_given as u64);
        f(self.palpha0_given as u64);
        f(self.palpha1_given as u64);
        f(self.pbeta0_given as u64);
        f(self.pvfb_given as u64);
        f(self.pagidl_given as u64);
        f(self.pbgidl_given as u64);
        f(self.pcgidl_given as u64);
        f(self.pegidl_given as u64);
        f(self.pagisl_given as u64);
        f(self.pbgisl_given as u64);
        f(self.pcgisl_given as u64);
        f(self.pegisl_given as u64);
        f(self.paigc_given as u64);
        f(self.pbigc_given as u64);
        f(self.pcigc_given as u64);
        f(self.paigsd_given as u64);
        f(self.pbigsd_given as u64);
        f(self.pcigsd_given as u64);
        f(self.paigs_given as u64);
        f(self.pbigs_given as u64);
        f(self.pcigs_given as u64);
        f(self.paigd_given as u64);
        f(self.pbigd_given as u64);
        f(self.pcigd_given as u64);
        f(self.paigbacc_given as u64);
        f(self.pbigbacc_given as u64);
        f(self.pcigbacc_given as u64);
        f(self.paigbinv_given as u64);
        f(self.pbigbinv_given as u64);
        f(self.pcigbinv_given as u64);
        f(self.pnigc_given as u64);
        f(self.pnigbinv_given as u64);
        f(self.pnigbacc_given as u64);
        f(self.pntox_given as u64);
        f(self.peigbinv_given as u64);
        f(self.ppigcd_given as u64);
        f(self.ppoxedge_given as u64);
        f(self.pxrcrg1_given as u64);
        f(self.pxrcrg2_given as u64);
        f(self.plambda_given as u64);
        f(self.pvtl_given as u64);
        f(self.pxn_given as u64);
        f(self.pvfbsdoff_given as u64);
        f(self.ptvfbsdoff_given as u64);
        f(self.pcgsl_given as u64);
        f(self.pcgdl_given as u64);
        f(self.pckappas_given as u64);
        f(self.pckappad_given as u64);
        f(self.pcf_given as u64);
        f(self.pclc_given as u64);
        f(self.pcle_given as u64);
        f(self.pvfbcv_given as u64);
        f(self.pnoff_given as u64);
        f(self.pvoffcv_given as u64);
        f(self.pacde_given as u64);
        f(self.pmoin_given as u64);
        f(self.usefringe_given as u64);
        f(self.tnom_given as u64);
        f(self.cgso_given as u64);
        f(self.cgdo_given as u64);
        f(self.cgbo_given as u64);
        f(self.xpart_given as u64);
        f(self.sheetresistance_given as u64);
        f(self.sjctsatcurdensity_given as u64);
        f(self.sjctsidewallsatcurdensity_given as u64);
        f(self.sjctgatesidewallsatcurdensity_given as u64);
        f(self.sbulkjctpotential_given as u64);
        f(self.sbulkjctbotgradingcoeff_given as u64);
        f(self.ssidewalljctpotential_given as u64);
        f(self.sgatesidewalljctpotential_given as u64);
        f(self.sbulkjctsidegradingcoeff_given as u64);
        f(self.sunitareajctcap_given as u64);
        f(self.sunitlengthsidewalljctcap_given as u64);
        f(self.sbulkjctgatesidegradingcoeff_given as u64);
        f(self.sunitlengthgatesidewalljctcap_given as u64);
        f(self.sjctemissioncoeff_given as u64);
        f(self.sjcttempexponent_given as u64);
        f(self.djctsatcurdensity_given as u64);
        f(self.djctsidewallsatcurdensity_given as u64);
        f(self.djctgatesidewallsatcurdensity_given as u64);
        f(self.dbulkjctpotential_given as u64);
        f(self.dbulkjctbotgradingcoeff_given as u64);
        f(self.dsidewalljctpotential_given as u64);
        f(self.dgatesidewalljctpotential_given as u64);
        f(self.dbulkjctsidegradingcoeff_given as u64);
        f(self.dunitareajctcap_given as u64);
        f(self.dunitlengthsidewalljctcap_given as u64);
        f(self.dbulkjctgatesidegradingcoeff_given as u64);
        f(self.dunitlengthgatesidewalljctcap_given as u64);
        f(self.djctemissioncoeff_given as u64);
        f(self.djcttempexponent_given as u64);
        f(self.oxidetrapdensitya_given as u64);
        f(self.oxidetrapdensityb_given as u64);
        f(self.oxidetrapdensityc_given as u64);
        f(self.em_given as u64);
        f(self.ef_given as u64);
        f(self.af_given as u64);
        f(self.kf_given as u64);
        f(self.lint_given as u64);
        f(self.ll_given as u64);
        f(self.llc_given as u64);
        f(self.lln_given as u64);
        f(self.lw_given as u64);
        f(self.lwc_given as u64);
        f(self.lwn_given as u64);
        f(self.lwl_given as u64);
        f(self.lwlc_given as u64);
        f(self.lmin_given as u64);
        f(self.lmax_given as u64);
        f(self.wint_given as u64);
        f(self.wl_given as u64);
        f(self.wlc_given as u64);
        f(self.wln_given as u64);
        f(self.ww_given as u64);
        f(self.wwc_given as u64);
        f(self.wwn_given as u64);
        f(self.wwl_given as u64);
        f(self.wwlc_given as u64);
        f(self.wmin_given as u64);
        f(self.wmax_given as u64);
        f(self.saref_given as u64);
        f(self.sbref_given as u64);
        f(self.wlod_given as u64);
        f(self.ku0_given as u64);
        f(self.kvsat_given as u64);
        f(self.kvth0_given as u64);
        f(self.tku0_given as u64);
        f(self.llodku0_given as u64);
        f(self.wlodku0_given as u64);
        f(self.llodvth_given as u64);
        f(self.wlodvth_given as u64);
        f(self.lku0_given as u64);
        f(self.wku0_given as u64);
        f(self.pku0_given as u64);
        f(self.lkvth0_given as u64);
        f(self.wkvth0_given as u64);
        f(self.pkvth0_given as u64);
        f(self.stk2_given as u64);
        f(self.lodk2_given as u64);
        f(self.steta0_given as u64);
        f(self.lodeta0_given as u64);
        f(self.web_given as u64);
        f(self.wec_given as u64);
        f(self.kvth0we_given as u64);
        f(self.k2we_given as u64);
        f(self.ku0we_given as u64);
        f(self.scref_given as u64);
        f(self.wpemod_given as u64);
        f(self.lkvth0we_given as u64);
        f(self.lk2we_given as u64);
        f(self.lku0we_given as u64);
        f(self.wkvth0we_given as u64);
        f(self.wk2we_given as u64);
        f(self.wku0we_given as u64);
        f(self.pkvth0we_given as u64);
        f(self.pk2we_given as u64);
        f(self.pku0we_given as u64);
        h
    }
}

impl super::defs::Size {
    /// Every field bit-for-bit equal.
    pub fn same_bits(&self, o: &Self) -> bool {
        if self.l_given != o.l_given {
            return false;
        }
        if self.w_given != o.w_given {
            return false;
        }
        if self.nf_given != o.nf_given {
            return false;
        }
        if self.min_given != o.min_given {
            return false;
        }
        if self.drainarea_given != o.drainarea_given {
            return false;
        }
        if self.sourcearea_given != o.sourcearea_given {
            return false;
        }
        if self.drainsquares_given != o.drainsquares_given {
            return false;
        }
        if self.sourcesquares_given != o.sourcesquares_given {
            return false;
        }
        if self.drainperimeter_given != o.drainperimeter_given {
            return false;
        }
        if self.sourceperimeter_given != o.sourceperimeter_given {
            return false;
        }
        if self.sa_given != o.sa_given {
            return false;
        }
        if self.sb_given != o.sb_given {
            return false;
        }
        if self.sd_given != o.sd_given {
            return false;
        }
        if self.sca_given != o.sca_given {
            return false;
        }
        if self.scb_given != o.scb_given {
            return false;
        }
        if self.scc_given != o.scc_given {
            return false;
        }
        if self.sc_given != o.sc_given {
            return false;
        }
        if self.rbdb_given != o.rbdb_given {
            return false;
        }
        if self.rbsb_given != o.rbsb_given {
            return false;
        }
        if self.rbpb_given != o.rbpb_given {
            return false;
        }
        if self.rbpd_given != o.rbpd_given {
            return false;
        }
        if self.rbps_given != o.rbps_given {
            return false;
        }
        if self.delvto_given != o.delvto_given {
            return false;
        }
        if self.xgw_given != o.xgw_given {
            return false;
        }
        if self.ngcon_given != o.ngcon_given {
            return false;
        }
        if self.icvds_given != o.icvds_given {
            return false;
        }
        if self.icvgs_given != o.icvgs_given {
            return false;
        }
        if self.icvbs_given != o.icvbs_given {
            return false;
        }
        if self.trnqsmod_given != o.trnqsmod_given {
            return false;
        }
        if self.acnqsmod_given != o.acnqsmod_given {
            return false;
        }
        if self.rbodymod_given != o.rbodymod_given {
            return false;
        }
        if self.rgatemod_given != o.rgatemod_given {
            return false;
        }
        if self.geomod_given != o.geomod_given {
            return false;
        }
        if self.rgeomod_given != o.rgeomod_given {
            return false;
        }
        if self.length.to_bits() != o.length.to_bits() {
            return false;
        }
        if self.nfinger.to_bits() != o.nfinger.to_bits() {
            return false;
        }
        if self.cdsc.to_bits() != o.cdsc.to_bits() {
            return false;
        }
        if self.cdscb.to_bits() != o.cdscb.to_bits() {
            return false;
        }
        if self.cdscd.to_bits() != o.cdscd.to_bits() {
            return false;
        }
        if self.cit.to_bits() != o.cit.to_bits() {
            return false;
        }
        if self.nfactor.to_bits() != o.nfactor.to_bits() {
            return false;
        }
        if self.xj.to_bits() != o.xj.to_bits() {
            return false;
        }
        if self.vsat.to_bits() != o.vsat.to_bits() {
            return false;
        }
        if self.at.to_bits() != o.at.to_bits() {
            return false;
        }
        if self.a0.to_bits() != o.a0.to_bits() {
            return false;
        }
        if self.ags.to_bits() != o.ags.to_bits() {
            return false;
        }
        if self.a1.to_bits() != o.a1.to_bits() {
            return false;
        }
        if self.a2.to_bits() != o.a2.to_bits() {
            return false;
        }
        if self.keta.to_bits() != o.keta.to_bits() {
            return false;
        }
        if self.nsub.to_bits() != o.nsub.to_bits() {
            return false;
        }
        if self.ndep.to_bits() != o.ndep.to_bits() {
            return false;
        }
        if self.nsd.to_bits() != o.nsd.to_bits() {
            return false;
        }
        if self.phin.to_bits() != o.phin.to_bits() {
            return false;
        }
        if self.ngate.to_bits() != o.ngate.to_bits() {
            return false;
        }
        if self.gamma1.to_bits() != o.gamma1.to_bits() {
            return false;
        }
        if self.gamma2.to_bits() != o.gamma2.to_bits() {
            return false;
        }
        if self.vbx.to_bits() != o.vbx.to_bits() {
            return false;
        }
        if self.vbi.to_bits() != o.vbi.to_bits() {
            return false;
        }
        if self.vbm.to_bits() != o.vbm.to_bits() {
            return false;
        }
        if self.xt.to_bits() != o.xt.to_bits() {
            return false;
        }
        if self.phi.to_bits() != o.phi.to_bits() {
            return false;
        }
        if self.litl.to_bits() != o.litl.to_bits() {
            return false;
        }
        if self.k1.to_bits() != o.k1.to_bits() {
            return false;
        }
        if self.kt1.to_bits() != o.kt1.to_bits() {
            return false;
        }
        if self.kt1l.to_bits() != o.kt1l.to_bits() {
            return false;
        }
        if self.kt2.to_bits() != o.kt2.to_bits() {
            return false;
        }
        if self.k2.to_bits() != o.k2.to_bits() {
            return false;
        }
        if self.k3.to_bits() != o.k3.to_bits() {
            return false;
        }
        if self.k3b.to_bits() != o.k3b.to_bits() {
            return false;
        }
        if self.w0.to_bits() != o.w0.to_bits() {
            return false;
        }
        if self.dvtp0.to_bits() != o.dvtp0.to_bits() {
            return false;
        }
        if self.dvtp1.to_bits() != o.dvtp1.to_bits() {
            return false;
        }
        if self.lpe0.to_bits() != o.lpe0.to_bits() {
            return false;
        }
        if self.lpeb.to_bits() != o.lpeb.to_bits() {
            return false;
        }
        if self.dvt0.to_bits() != o.dvt0.to_bits() {
            return false;
        }
        if self.dvt1.to_bits() != o.dvt1.to_bits() {
            return false;
        }
        if self.dvt2.to_bits() != o.dvt2.to_bits() {
            return false;
        }
        if self.dvt0w.to_bits() != o.dvt0w.to_bits() {
            return false;
        }
        if self.dvt1w.to_bits() != o.dvt1w.to_bits() {
            return false;
        }
        if self.dvt2w.to_bits() != o.dvt2w.to_bits() {
            return false;
        }
        if self.drout.to_bits() != o.drout.to_bits() {
            return false;
        }
        if self.dsub.to_bits() != o.dsub.to_bits() {
            return false;
        }
        if self.vth0.to_bits() != o.vth0.to_bits() {
            return false;
        }
        if self.ua.to_bits() != o.ua.to_bits() {
            return false;
        }
        if self.ua1.to_bits() != o.ua1.to_bits() {
            return false;
        }
        if self.ub.to_bits() != o.ub.to_bits() {
            return false;
        }
        if self.ub1.to_bits() != o.ub1.to_bits() {
            return false;
        }
        if self.uc.to_bits() != o.uc.to_bits() {
            return false;
        }
        if self.uc1.to_bits() != o.uc1.to_bits() {
            return false;
        }
        if self.ud.to_bits() != o.ud.to_bits() {
            return false;
        }
        if self.ud1.to_bits() != o.ud1.to_bits() {
            return false;
        }
        if self.up.to_bits() != o.up.to_bits() {
            return false;
        }
        if self.lp.to_bits() != o.lp.to_bits() {
            return false;
        }
        if self.u0.to_bits() != o.u0.to_bits() {
            return false;
        }
        if self.eu.to_bits() != o.eu.to_bits() {
            return false;
        }
        if self.ute.to_bits() != o.ute.to_bits() {
            return false;
        }
        if self.voff.to_bits() != o.voff.to_bits() {
            return false;
        }
        if self.tvoff.to_bits() != o.tvoff.to_bits() {
            return false;
        }
        if self.minv.to_bits() != o.minv.to_bits() {
            return false;
        }
        if self.minvcv.to_bits() != o.minvcv.to_bits() {
            return false;
        }
        if self.vfb.to_bits() != o.vfb.to_bits() {
            return false;
        }
        if self.delta.to_bits() != o.delta.to_bits() {
            return false;
        }
        if self.rdsw.to_bits() != o.rdsw.to_bits() {
            return false;
        }
        if self.rds0.to_bits() != o.rds0.to_bits() {
            return false;
        }
        if self.rs0.to_bits() != o.rs0.to_bits() {
            return false;
        }
        if self.rd0.to_bits() != o.rd0.to_bits() {
            return false;
        }
        if self.rsw.to_bits() != o.rsw.to_bits() {
            return false;
        }
        if self.rdw.to_bits() != o.rdw.to_bits() {
            return false;
        }
        if self.prwg.to_bits() != o.prwg.to_bits() {
            return false;
        }
        if self.prwb.to_bits() != o.prwb.to_bits() {
            return false;
        }
        if self.prt.to_bits() != o.prt.to_bits() {
            return false;
        }
        if self.eta0.to_bits() != o.eta0.to_bits() {
            return false;
        }
        if self.etab.to_bits() != o.etab.to_bits() {
            return false;
        }
        if self.pclm.to_bits() != o.pclm.to_bits() {
            return false;
        }
        if self.pdibl1.to_bits() != o.pdibl1.to_bits() {
            return false;
        }
        if self.pdibl2.to_bits() != o.pdibl2.to_bits() {
            return false;
        }
        if self.pdiblb.to_bits() != o.pdiblb.to_bits() {
            return false;
        }
        if self.fprout.to_bits() != o.fprout.to_bits() {
            return false;
        }
        if self.pdits.to_bits() != o.pdits.to_bits() {
            return false;
        }
        if self.pditsd.to_bits() != o.pditsd.to_bits() {
            return false;
        }
        if self.pscbe1.to_bits() != o.pscbe1.to_bits() {
            return false;
        }
        if self.pscbe2.to_bits() != o.pscbe2.to_bits() {
            return false;
        }
        if self.pvag.to_bits() != o.pvag.to_bits() {
            return false;
        }
        if self.wr.to_bits() != o.wr.to_bits() {
            return false;
        }
        if self.dwg.to_bits() != o.dwg.to_bits() {
            return false;
        }
        if self.dwb.to_bits() != o.dwb.to_bits() {
            return false;
        }
        if self.b0.to_bits() != o.b0.to_bits() {
            return false;
        }
        if self.b1.to_bits() != o.b1.to_bits() {
            return false;
        }
        if self.alpha0.to_bits() != o.alpha0.to_bits() {
            return false;
        }
        if self.alpha1.to_bits() != o.alpha1.to_bits() {
            return false;
        }
        if self.beta0.to_bits() != o.beta0.to_bits() {
            return false;
        }
        if self.agidl.to_bits() != o.agidl.to_bits() {
            return false;
        }
        if self.bgidl.to_bits() != o.bgidl.to_bits() {
            return false;
        }
        if self.cgidl.to_bits() != o.cgidl.to_bits() {
            return false;
        }
        if self.egidl.to_bits() != o.egidl.to_bits() {
            return false;
        }
        if self.agisl.to_bits() != o.agisl.to_bits() {
            return false;
        }
        if self.bgisl.to_bits() != o.bgisl.to_bits() {
            return false;
        }
        if self.cgisl.to_bits() != o.cgisl.to_bits() {
            return false;
        }
        if self.egisl.to_bits() != o.egisl.to_bits() {
            return false;
        }
        if self.aigc.to_bits() != o.aigc.to_bits() {
            return false;
        }
        if self.bigc.to_bits() != o.bigc.to_bits() {
            return false;
        }
        if self.cigc.to_bits() != o.cigc.to_bits() {
            return false;
        }
        if self.aigs.to_bits() != o.aigs.to_bits() {
            return false;
        }
        if self.bigs.to_bits() != o.bigs.to_bits() {
            return false;
        }
        if self.cigs.to_bits() != o.cigs.to_bits() {
            return false;
        }
        if self.aigd.to_bits() != o.aigd.to_bits() {
            return false;
        }
        if self.bigd.to_bits() != o.bigd.to_bits() {
            return false;
        }
        if self.cigd.to_bits() != o.cigd.to_bits() {
            return false;
        }
        if self.aigbacc.to_bits() != o.aigbacc.to_bits() {
            return false;
        }
        if self.bigbacc.to_bits() != o.bigbacc.to_bits() {
            return false;
        }
        if self.cigbacc.to_bits() != o.cigbacc.to_bits() {
            return false;
        }
        if self.aigbinv.to_bits() != o.aigbinv.to_bits() {
            return false;
        }
        if self.bigbinv.to_bits() != o.bigbinv.to_bits() {
            return false;
        }
        if self.cigbinv.to_bits() != o.cigbinv.to_bits() {
            return false;
        }
        if self.nigc.to_bits() != o.nigc.to_bits() {
            return false;
        }
        if self.nigbacc.to_bits() != o.nigbacc.to_bits() {
            return false;
        }
        if self.nigbinv.to_bits() != o.nigbinv.to_bits() {
            return false;
        }
        if self.ntox.to_bits() != o.ntox.to_bits() {
            return false;
        }
        if self.eigbinv.to_bits() != o.eigbinv.to_bits() {
            return false;
        }
        if self.pigcd.to_bits() != o.pigcd.to_bits() {
            return false;
        }
        if self.poxedge.to_bits() != o.poxedge.to_bits() {
            return false;
        }
        if self.xrcrg1.to_bits() != o.xrcrg1.to_bits() {
            return false;
        }
        if self.xrcrg2.to_bits() != o.xrcrg2.to_bits() {
            return false;
        }
        if self.lambda.to_bits() != o.lambda.to_bits() {
            return false;
        }
        if self.vtl.to_bits() != o.vtl.to_bits() {
            return false;
        }
        if self.xn.to_bits() != o.xn.to_bits() {
            return false;
        }
        if self.lc.to_bits() != o.lc.to_bits() {
            return false;
        }
        if self.tfactor.to_bits() != o.tfactor.to_bits() {
            return false;
        }
        if self.vfbsdoff.to_bits() != o.vfbsdoff.to_bits() {
            return false;
        }
        if self.tvfbsdoff.to_bits() != o.tvfbsdoff.to_bits() {
            return false;
        }
        if self.ku0.to_bits() != o.ku0.to_bits() {
            return false;
        }
        if self.kvth0.to_bits() != o.kvth0.to_bits() {
            return false;
        }
        if self.ku0temp.to_bits() != o.ku0temp.to_bits() {
            return false;
        }
        if self.rho_ref.to_bits() != o.rho_ref.to_bits() {
            return false;
        }
        if self.inv_od_ref.to_bits() != o.inv_od_ref.to_bits() {
            return false;
        }
        if self.kvth0we.to_bits() != o.kvth0we.to_bits() {
            return false;
        }
        if self.k2we.to_bits() != o.k2we.to_bits() {
            return false;
        }
        if self.ku0we.to_bits() != o.ku0we.to_bits() {
            return false;
        }
        if self.cgsl.to_bits() != o.cgsl.to_bits() {
            return false;
        }
        if self.cgdl.to_bits() != o.cgdl.to_bits() {
            return false;
        }
        if self.ckappas.to_bits() != o.ckappas.to_bits() {
            return false;
        }
        if self.ckappad.to_bits() != o.ckappad.to_bits() {
            return false;
        }
        if self.cf.to_bits() != o.cf.to_bits() {
            return false;
        }
        if self.clc.to_bits() != o.clc.to_bits() {
            return false;
        }
        if self.cle.to_bits() != o.cle.to_bits() {
            return false;
        }
        if self.vfbcv.to_bits() != o.vfbcv.to_bits() {
            return false;
        }
        if self.noff.to_bits() != o.noff.to_bits() {
            return false;
        }
        if self.voffcv.to_bits() != o.voffcv.to_bits() {
            return false;
        }
        if self.acde.to_bits() != o.acde.to_bits() {
            return false;
        }
        if self.moin.to_bits() != o.moin.to_bits() {
            return false;
        }
        if self.dw.to_bits() != o.dw.to_bits() {
            return false;
        }
        if self.dl.to_bits() != o.dl.to_bits() {
            return false;
        }
        if self.leff.to_bits() != o.leff.to_bits() {
            return false;
        }
        if self.weff.to_bits() != o.weff.to_bits() {
            return false;
        }
        if self.dwc.to_bits() != o.dwc.to_bits() {
            return false;
        }
        if self.dlc.to_bits() != o.dlc.to_bits() {
            return false;
        }
        if self.dwj.to_bits() != o.dwj.to_bits() {
            return false;
        }
        if self.leffcv.to_bits() != o.leffcv.to_bits() {
            return false;
        }
        if self.weffcv.to_bits() != o.weffcv.to_bits() {
            return false;
        }
        if self.weffcj.to_bits() != o.weffcj.to_bits() {
            return false;
        }
        if self.abulkcvfactor.to_bits() != o.abulkcvfactor.to_bits() {
            return false;
        }
        if self.cgso.to_bits() != o.cgso.to_bits() {
            return false;
        }
        if self.cgdo.to_bits() != o.cgdo.to_bits() {
            return false;
        }
        if self.cgbo.to_bits() != o.cgbo.to_bits() {
            return false;
        }
        if self.u0temp.to_bits() != o.u0temp.to_bits() {
            return false;
        }
        if self.vsattemp.to_bits() != o.vsattemp.to_bits() {
            return false;
        }
        if self.sqrtphi.to_bits() != o.sqrtphi.to_bits() {
            return false;
        }
        if self.phis3.to_bits() != o.phis3.to_bits() {
            return false;
        }
        if self.xdep0.to_bits() != o.xdep0.to_bits() {
            return false;
        }
        if self.sqrtxdep0.to_bits() != o.sqrtxdep0.to_bits() {
            return false;
        }
        if self.theta0vb0.to_bits() != o.theta0vb0.to_bits() {
            return false;
        }
        if self.thetarout.to_bits() != o.thetarout.to_bits() {
            return false;
        }
        if self.mstar.to_bits() != o.mstar.to_bits() {
            return false;
        }
        if self.mstarcv.to_bits() != o.mstarcv.to_bits() {
            return false;
        }
        if self.voffcbn.to_bits() != o.voffcbn.to_bits() {
            return false;
        }
        if self.voffcbncv.to_bits() != o.voffcbncv.to_bits() {
            return false;
        }
        if self.rdswmin.to_bits() != o.rdswmin.to_bits() {
            return false;
        }
        if self.rdwmin.to_bits() != o.rdwmin.to_bits() {
            return false;
        }
        if self.rswmin.to_bits() != o.rswmin.to_bits() {
            return false;
        }
        if self.vfbsd.to_bits() != o.vfbsd.to_bits() {
            return false;
        }
        if self.cof1.to_bits() != o.cof1.to_bits() {
            return false;
        }
        if self.cof2.to_bits() != o.cof2.to_bits() {
            return false;
        }
        if self.cof3.to_bits() != o.cof3.to_bits() {
            return false;
        }
        if self.cof4.to_bits() != o.cof4.to_bits() {
            return false;
        }
        if self.cdep0.to_bits() != o.cdep0.to_bits() {
            return false;
        }
        if self.toxratio.to_bits() != o.toxratio.to_bits() {
            return false;
        }
        if self.aechvb.to_bits() != o.aechvb.to_bits() {
            return false;
        }
        if self.bechvb.to_bits() != o.bechvb.to_bits() {
            return false;
        }
        if self.toxratioedge.to_bits() != o.toxratioedge.to_bits() {
            return false;
        }
        if self.aechvbedges.to_bits() != o.aechvbedges.to_bits() {
            return false;
        }
        if self.aechvbedged.to_bits() != o.aechvbedged.to_bits() {
            return false;
        }
        if self.bechvbedge.to_bits() != o.bechvbedge.to_bits() {
            return false;
        }
        if self.ldeb.to_bits() != o.ldeb.to_bits() {
            return false;
        }
        if self.k1ox.to_bits() != o.k1ox.to_bits() {
            return false;
        }
        if self.k2ox.to_bits() != o.k2ox.to_bits() {
            return false;
        }
        if self.vfbzbfactor.to_bits() != o.vfbzbfactor.to_bits() {
            return false;
        }
        true
    }

    /// FNV-1a over every field's bits (a key for `same_bits` lookups).
    pub fn bits_hash(&self) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut f = |x: u64| h = (h ^ x).wrapping_mul(0x0100_0000_01b3);
        f(self.l_given as u64);
        f(self.w_given as u64);
        f(self.nf_given as u64);
        f(self.min_given as u64);
        f(self.drainarea_given as u64);
        f(self.sourcearea_given as u64);
        f(self.drainsquares_given as u64);
        f(self.sourcesquares_given as u64);
        f(self.drainperimeter_given as u64);
        f(self.sourceperimeter_given as u64);
        f(self.sa_given as u64);
        f(self.sb_given as u64);
        f(self.sd_given as u64);
        f(self.sca_given as u64);
        f(self.scb_given as u64);
        f(self.scc_given as u64);
        f(self.sc_given as u64);
        f(self.rbdb_given as u64);
        f(self.rbsb_given as u64);
        f(self.rbpb_given as u64);
        f(self.rbpd_given as u64);
        f(self.rbps_given as u64);
        f(self.delvto_given as u64);
        f(self.xgw_given as u64);
        f(self.ngcon_given as u64);
        f(self.icvds_given as u64);
        f(self.icvgs_given as u64);
        f(self.icvbs_given as u64);
        f(self.trnqsmod_given as u64);
        f(self.acnqsmod_given as u64);
        f(self.rbodymod_given as u64);
        f(self.rgatemod_given as u64);
        f(self.geomod_given as u64);
        f(self.rgeomod_given as u64);
        f(self.length.to_bits());
        f(self.nfinger.to_bits());
        f(self.cdsc.to_bits());
        f(self.cdscb.to_bits());
        f(self.cdscd.to_bits());
        f(self.cit.to_bits());
        f(self.nfactor.to_bits());
        f(self.xj.to_bits());
        f(self.vsat.to_bits());
        f(self.at.to_bits());
        f(self.a0.to_bits());
        f(self.ags.to_bits());
        f(self.a1.to_bits());
        f(self.a2.to_bits());
        f(self.keta.to_bits());
        f(self.nsub.to_bits());
        f(self.ndep.to_bits());
        f(self.nsd.to_bits());
        f(self.phin.to_bits());
        f(self.ngate.to_bits());
        f(self.gamma1.to_bits());
        f(self.gamma2.to_bits());
        f(self.vbx.to_bits());
        f(self.vbi.to_bits());
        f(self.vbm.to_bits());
        f(self.xt.to_bits());
        f(self.phi.to_bits());
        f(self.litl.to_bits());
        f(self.k1.to_bits());
        f(self.kt1.to_bits());
        f(self.kt1l.to_bits());
        f(self.kt2.to_bits());
        f(self.k2.to_bits());
        f(self.k3.to_bits());
        f(self.k3b.to_bits());
        f(self.w0.to_bits());
        f(self.dvtp0.to_bits());
        f(self.dvtp1.to_bits());
        f(self.lpe0.to_bits());
        f(self.lpeb.to_bits());
        f(self.dvt0.to_bits());
        f(self.dvt1.to_bits());
        f(self.dvt2.to_bits());
        f(self.dvt0w.to_bits());
        f(self.dvt1w.to_bits());
        f(self.dvt2w.to_bits());
        f(self.drout.to_bits());
        f(self.dsub.to_bits());
        f(self.vth0.to_bits());
        f(self.ua.to_bits());
        f(self.ua1.to_bits());
        f(self.ub.to_bits());
        f(self.ub1.to_bits());
        f(self.uc.to_bits());
        f(self.uc1.to_bits());
        f(self.ud.to_bits());
        f(self.ud1.to_bits());
        f(self.up.to_bits());
        f(self.lp.to_bits());
        f(self.u0.to_bits());
        f(self.eu.to_bits());
        f(self.ute.to_bits());
        f(self.voff.to_bits());
        f(self.tvoff.to_bits());
        f(self.minv.to_bits());
        f(self.minvcv.to_bits());
        f(self.vfb.to_bits());
        f(self.delta.to_bits());
        f(self.rdsw.to_bits());
        f(self.rds0.to_bits());
        f(self.rs0.to_bits());
        f(self.rd0.to_bits());
        f(self.rsw.to_bits());
        f(self.rdw.to_bits());
        f(self.prwg.to_bits());
        f(self.prwb.to_bits());
        f(self.prt.to_bits());
        f(self.eta0.to_bits());
        f(self.etab.to_bits());
        f(self.pclm.to_bits());
        f(self.pdibl1.to_bits());
        f(self.pdibl2.to_bits());
        f(self.pdiblb.to_bits());
        f(self.fprout.to_bits());
        f(self.pdits.to_bits());
        f(self.pditsd.to_bits());
        f(self.pscbe1.to_bits());
        f(self.pscbe2.to_bits());
        f(self.pvag.to_bits());
        f(self.wr.to_bits());
        f(self.dwg.to_bits());
        f(self.dwb.to_bits());
        f(self.b0.to_bits());
        f(self.b1.to_bits());
        f(self.alpha0.to_bits());
        f(self.alpha1.to_bits());
        f(self.beta0.to_bits());
        f(self.agidl.to_bits());
        f(self.bgidl.to_bits());
        f(self.cgidl.to_bits());
        f(self.egidl.to_bits());
        f(self.agisl.to_bits());
        f(self.bgisl.to_bits());
        f(self.cgisl.to_bits());
        f(self.egisl.to_bits());
        f(self.aigc.to_bits());
        f(self.bigc.to_bits());
        f(self.cigc.to_bits());
        f(self.aigs.to_bits());
        f(self.bigs.to_bits());
        f(self.cigs.to_bits());
        f(self.aigd.to_bits());
        f(self.bigd.to_bits());
        f(self.cigd.to_bits());
        f(self.aigbacc.to_bits());
        f(self.bigbacc.to_bits());
        f(self.cigbacc.to_bits());
        f(self.aigbinv.to_bits());
        f(self.bigbinv.to_bits());
        f(self.cigbinv.to_bits());
        f(self.nigc.to_bits());
        f(self.nigbacc.to_bits());
        f(self.nigbinv.to_bits());
        f(self.ntox.to_bits());
        f(self.eigbinv.to_bits());
        f(self.pigcd.to_bits());
        f(self.poxedge.to_bits());
        f(self.xrcrg1.to_bits());
        f(self.xrcrg2.to_bits());
        f(self.lambda.to_bits());
        f(self.vtl.to_bits());
        f(self.xn.to_bits());
        f(self.lc.to_bits());
        f(self.tfactor.to_bits());
        f(self.vfbsdoff.to_bits());
        f(self.tvfbsdoff.to_bits());
        f(self.ku0.to_bits());
        f(self.kvth0.to_bits());
        f(self.ku0temp.to_bits());
        f(self.rho_ref.to_bits());
        f(self.inv_od_ref.to_bits());
        f(self.kvth0we.to_bits());
        f(self.k2we.to_bits());
        f(self.ku0we.to_bits());
        f(self.cgsl.to_bits());
        f(self.cgdl.to_bits());
        f(self.ckappas.to_bits());
        f(self.ckappad.to_bits());
        f(self.cf.to_bits());
        f(self.clc.to_bits());
        f(self.cle.to_bits());
        f(self.vfbcv.to_bits());
        f(self.noff.to_bits());
        f(self.voffcv.to_bits());
        f(self.acde.to_bits());
        f(self.moin.to_bits());
        f(self.dw.to_bits());
        f(self.dl.to_bits());
        f(self.leff.to_bits());
        f(self.weff.to_bits());
        f(self.dwc.to_bits());
        f(self.dlc.to_bits());
        f(self.dwj.to_bits());
        f(self.leffcv.to_bits());
        f(self.weffcv.to_bits());
        f(self.weffcj.to_bits());
        f(self.abulkcvfactor.to_bits());
        f(self.cgso.to_bits());
        f(self.cgdo.to_bits());
        f(self.cgbo.to_bits());
        f(self.u0temp.to_bits());
        f(self.vsattemp.to_bits());
        f(self.sqrtphi.to_bits());
        f(self.phis3.to_bits());
        f(self.xdep0.to_bits());
        f(self.sqrtxdep0.to_bits());
        f(self.theta0vb0.to_bits());
        f(self.thetarout.to_bits());
        f(self.mstar.to_bits());
        f(self.mstarcv.to_bits());
        f(self.voffcbn.to_bits());
        f(self.voffcbncv.to_bits());
        f(self.rdswmin.to_bits());
        f(self.rdwmin.to_bits());
        f(self.rswmin.to_bits());
        f(self.vfbsd.to_bits());
        f(self.cof1.to_bits());
        f(self.cof2.to_bits());
        f(self.cof3.to_bits());
        f(self.cof4.to_bits());
        f(self.cdep0.to_bits());
        f(self.toxratio.to_bits());
        f(self.aechvb.to_bits());
        f(self.bechvb.to_bits());
        f(self.toxratioedge.to_bits());
        f(self.aechvbedges.to_bits());
        f(self.aechvbedged.to_bits());
        f(self.bechvbedge.to_bits());
        f(self.ldeb.to_bits());
        f(self.k1ox.to_bits());
        f(self.k2ox.to_bits());
        f(self.vfbzbfactor.to_bits());
        h
    }
}
