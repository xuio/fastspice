//! BSIM4 4.6.1 small-signal (AC) load of one instance: b4acld.c `BSIM4acLoad`.
//!
//! Derived from the UC Berkeley BSIM4.6.1 model code (BSIM461.zip: b4set.c, b4temp.c, b4ld.c,
//! b4acld.c, bsim4def.h; authors W. Liu, X. Xi, M. Dunga, W. Yang,
//! A. Niknejad, C. Hu; Project Director Prof. Chenming Hu), b4acld.c transcribed to Rust.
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
use super::load::Ptr;

/// What `BSIM4acLoad` reads and writes of the SPICE3 circuit.
pub trait AcHost {
    /// `*(ckt->CKTstates[0] + here->BSIM4<k>)`: state 0 of the OP (offsets `load::S_*`).
    fn st0(&self, k: usize) -> f64;
    /// `*(here->BSIM4<p>Ptr) += v`: real part of the matrix element.
    fn re(&mut self, p: Ptr, v: f64);
    /// `*(here->BSIM4<p>Ptr + 1) += v`: imaginary part of the matrix element.
    fn im(&mut self, p: Ptr, v: f64);
}

/// `BSIM4acLoad` for one instance at angular frequency `omega` (`ckt->CKTomega`). The instance
/// fields are those of the last `load::load` (SPICE3 runs it with MODEINITSMSIG first).
/// Instance `M` is not applied here (the caller scales).
pub fn acld(m: &Model, pp: &Size, h: &Inst, omega: f64, cx: &mut dyn AcHost) {
    use super::load::{S_VGES, S_VGMS, S_VGS};
    let mut gjbd: f64 = 0.0;
    let mut gjbs: f64 = 0.0;
    let mut geltd: f64 = 0.0;
    let mut gcrg: f64 = 0.0;
    let mut gcrgg: f64 = 0.0;
    let mut gcrgd: f64 = 0.0;
    let mut gcrgs: f64 = 0.0;
    let mut gcrgb: f64 = 0.0;
    let mut xcbgb: f64 = 0.0;
    let mut xcbdb: f64 = 0.0;
    let mut xcbsb: f64 = 0.0;
    let mut xcbbb: f64 = 0.0;
    let mut xcggbr: f64 = 0.0;
    let mut xcgdbr: f64 = 0.0;
    let mut xcgsbr: f64 = 0.0;
    let mut xcgbbr: f64 = 0.0;
    let mut xcggbi: f64 = 0.0;
    let mut xcgdbi: f64 = 0.0;
    let mut xcgsbi: f64 = 0.0;
    let mut xcgbbi: f64 = 0.0;
    let mut Cggr: f64 = 0.0;
    let mut Cgdr: f64 = 0.0;
    let mut Cgsr: f64 = 0.0;
    let mut Cgbr: f64 = 0.0;
    let mut Cggi: f64 = 0.0;
    let mut Cgdi: f64 = 0.0;
    let mut Cgsi: f64 = 0.0;
    let mut Cgbi: f64 = 0.0;
    let mut xcddbr: f64 = 0.0;
    let mut xcdgbr: f64 = 0.0;
    let mut xcdsbr: f64 = 0.0;
    let mut xcdbbr: f64 = 0.0;
    let mut xcsdbr: f64 = 0.0;
    let mut xcsgbr: f64 = 0.0;
    let mut xcssbr: f64 = 0.0;
    let mut xcsbbr: f64 = 0.0;
    let mut xcddbi: f64 = 0.0;
    let mut xcdgbi: f64 = 0.0;
    let mut xcdsbi: f64 = 0.0;
    let mut xcdbbi: f64 = 0.0;
    let mut xcsdbi: f64 = 0.0;
    let mut xcsgbi: f64 = 0.0;
    let mut xcssbi: f64 = 0.0;
    let mut xcsbbi: f64 = 0.0;
    let mut xcdbdb: f64 = 0.0;
    let mut xcsbsb: f64 = 0.0;
    let mut xcgmgmb: f64 = 0.0;
    let mut xcgmdb: f64 = 0.0;
    let mut xcgmsb: f64 = 0.0;
    let mut xcdgmb: f64 = 0.0;
    let mut xcsgmb: f64 = 0.0;
    let mut xcgmbb: f64 = 0.0;
    let mut xcbgmb: f64 = 0.0;
    let mut capbd: f64 = 0.0;
    let mut capbs: f64 = 0.0;
    let mut gstot: f64 = 0.0;
    let mut gstotd: f64 = 0.0;
    let mut gstotg: f64 = 0.0;
    let mut gstots: f64 = 0.0;
    let mut gstotb: f64 = 0.0;
    let mut gspr: f64 = 0.0;
    let mut gdtot: f64 = 0.0;
    let mut gdtotd: f64 = 0.0;
    let mut gdtotg: f64 = 0.0;
    let mut gdtots: f64 = 0.0;
    let mut gdtotb: f64 = 0.0;
    let mut gdpr: f64 = 0.0;
    let mut gIstotg: f64 = 0.0;
    let mut gIstotd: f64 = 0.0;
    let mut gIstots: f64 = 0.0;
    let mut gIstotb: f64 = 0.0;
    let mut gIdtotg: f64 = 0.0;
    let mut gIdtotd: f64 = 0.0;
    let mut gIdtots: f64 = 0.0;
    let mut gIdtotb: f64 = 0.0;
    let mut gIbtotg: f64 = 0.0;
    let mut gIbtotd: f64 = 0.0;
    let mut gIbtots: f64 = 0.0;
    let mut gIbtotb: f64 = 0.0;
    let mut gIgtotg: f64 = 0.0;
    let mut gIgtotd: f64 = 0.0;
    let mut gIgtots: f64 = 0.0;
    let mut gIgtotb: f64 = 0.0;
    let mut cgso: f64 = 0.0;
    let mut cgdo: f64 = 0.0;
    let mut cgbo: f64 = 0.0;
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
    let mut T10: f64 = 0.0;
    let mut T11: f64 = 0.0;
    let mut Csg: f64 = 0.0;
    let mut Csd: f64 = 0.0;
    let mut Css: f64 = 0.0;
    let mut Csb: f64 = 0.0;
    let mut Cdgr: f64 = 0.0;
    let mut Cddr: f64 = 0.0;
    let mut Cdsr: f64 = 0.0;
    let mut Cdbr: f64 = 0.0;
    let mut Csgr: f64 = 0.0;
    let mut Csdr: f64 = 0.0;
    let mut Cssr: f64 = 0.0;
    let mut Csbr: f64 = 0.0;
    let mut Cdgi: f64 = 0.0;
    let mut Cddi: f64 = 0.0;
    let mut Cdsi: f64 = 0.0;
    let mut Cdbi: f64 = 0.0;
    let mut Csgi: f64 = 0.0;
    let mut Csdi: f64 = 0.0;
    let mut Cssi: f64 = 0.0;
    let mut Csbi: f64 = 0.0;
    let mut gmr: f64 = 0.0;
    let mut gmi: f64 = 0.0;
    let mut gmbsr: f64 = 0.0;
    let mut gmbsi: f64 = 0.0;
    let mut gdsr: f64 = 0.0;
    let mut gdsi: f64 = 0.0;
    let mut FwdSumr: f64 = 0.0;
    let mut RevSumr: f64 = 0.0;
    let mut Gmr: f64 = 0.0;
    let mut Gmbsr: f64 = 0.0;
    let mut Gdsr: f64 = 0.0;
    let mut FwdSumi: f64 = 0.0;
    let mut RevSumi: f64 = 0.0;
    let mut Gmi: f64 = 0.0;
    let mut Gmbsi: f64 = 0.0;
    let mut Gdsi: f64 = 0.0;
    let mut ggidld: f64 = 0.0;
    let mut ggidlg: f64 = 0.0;
    let mut ggidlb: f64 = 0.0;
    let mut ggisld: f64 = 0.0;
    let mut ggislg: f64 = 0.0;
    let mut ggislb: f64 = 0.0;
    let mut ggisls: f64 = 0.0;
    capbd = h.capbd;
    capbs = h.capbs;
    cgso = h.cgso;
    cgdo = h.cgdo;
    cgbo = pp.cgbo;
    Csd = -(h.cddb + h.cgdb + h.cbdb);
    Csg = -(h.cdgb + h.cggb + h.cbgb);
    Css = -(h.cdsb + h.cgsb + h.cbsb);
    if (h.acnqsmod != 0.0) {
        T0 = omega * h.taunet;
        T1 = T0 * T0;
        T2 = 1.0 / (1.0 + T1);
        T3 = T0 * T2;
        gmr = h.gm * T2;
        gmbsr = h.gmbs * T2;
        gdsr = h.gds * T2;
        gmi = -h.gm * T3;
        gmbsi = -h.gmbs * T3;
        gdsi = -h.gds * T3;
        Cddr = h.cddb * T2;
        Cdgr = h.cdgb * T2;
        Cdsr = h.cdsb * T2;
        Cdbr = -(Cddr + Cdgr + Cdsr);
        Cddi = h.cddb * T3 * omega;
        Cdgi = h.cdgb * T3 * omega;
        Cdsi = h.cdsb * T3 * omega;
        Cdbi = -(Cddi + Cdgi + Cdsi);
        Csdr = Csd * T2;
        Csgr = Csg * T2;
        Cssr = Css * T2;
        Csbr = -(Csdr + Csgr + Cssr);
        Csdi = Csd * T3 * omega;
        Csgi = Csg * T3 * omega;
        Cssi = Css * T3 * omega;
        Csbi = -(Csdi + Csgi + Cssi);
        Cgdr = -(Cddr + Csdr + h.cbdb);
        Cggr = -(Cdgr + Csgr + h.cbgb);
        Cgsr = -(Cdsr + Cssr + h.cbsb);
        Cgbr = -(Cgdr + Cggr + Cgsr);
        Cgdi = -(Cddi + Csdi);
        Cggi = -(Cdgi + Csgi);
        Cgsi = -(Cdsi + Cssi);
        Cgbi = -(Cgdi + Cggi + Cgsi);
    } else {
        gmr = h.gm;
        gmbsr = h.gmbs;
        gdsr = h.gds;
        gdsi = 0.0;
        gmbsi = gdsi;
        gmi = gmbsi;
        Cddr = h.cddb;
        Cdgr = h.cdgb;
        Cdsr = h.cdsb;
        Cdbr = -(Cddr + Cdgr + Cdsr);
        Cdbi = 0.0;
        Cdsi = Cdbi;
        Cdgi = Cdsi;
        Cddi = Cdgi;
        Csdr = Csd;
        Csgr = Csg;
        Cssr = Css;
        Csbr = -(Csdr + Csgr + Cssr);
        Csbi = 0.0;
        Cssi = Csbi;
        Csgi = Cssi;
        Csdi = Csgi;
        Cgdr = h.cgdb;
        Cggr = h.cggb;
        Cgsr = h.cgsb;
        Cgbr = -(Cgdr + Cggr + Cgsr);
        Cgbi = 0.0;
        Cgsi = Cgbi;
        Cggi = Cgsi;
        Cgdi = Cggi;
    }
    if h.mode >= 0.0 {
        Gmr = gmr;
        Gmbsr = gmbsr;
        FwdSumr = Gmr + Gmbsr;
        RevSumr = 0.0;
        Gmi = gmi;
        Gmbsi = gmbsi;
        FwdSumi = Gmi + Gmbsi;
        RevSumi = 0.0;
        gbbdp = -(h.gbds);
        gbbsp = h.gbds + h.gbgs + h.gbbs;
        gbdpg = h.gbgs;
        gbdpdp = h.gbds;
        gbdpb = h.gbbs;
        gbdpsp = -(gbdpg + gbdpdp + gbdpb);
        gbspdp = 0.0;
        gbspg = 0.0;
        gbspb = 0.0;
        gbspsp = 0.0;
        if (m.igcmod != 0.0) {
            gIstotg = h.gigsg + h.gigcsg;
            gIstotd = h.gigcsd;
            gIstots = h.gigss + h.gigcss;
            gIstotb = h.gigcsb;
            gIdtotg = h.gigdg + h.gigcdg;
            gIdtotd = h.gigdd + h.gigcdd;
            gIdtots = h.gigcds;
            gIdtotb = h.gigcdb;
        } else {
            gIstotb = 0.0;
            gIstots = gIstotb;
            gIstotd = gIstots;
            gIstotg = gIstotd;
            gIdtotb = 0.0;
            gIdtots = gIdtotb;
            gIdtotd = gIdtots;
            gIdtotg = gIdtotd;
        }
        if (m.igbmod != 0.0) {
            gIbtotg = h.gigbg;
            gIbtotd = h.gigbd;
            gIbtots = h.gigbs;
            gIbtotb = h.gigbb;
        } else {
            gIbtotb = 0.0;
            gIbtots = gIbtotb;
            gIbtotd = gIbtots;
            gIbtotg = gIbtotd;
        }
        if (m.igcmod != 0.0) || (m.igbmod != 0.0) {
            gIgtotg = gIstotg + gIdtotg + gIbtotg;
            gIgtotd = gIstotd + gIdtotd + gIbtotd;
            gIgtots = gIstots + gIdtots + gIbtots;
            gIgtotb = gIstotb + gIdtotb + gIbtotb;
        } else {
            gIgtotb = 0.0;
            gIgtots = gIgtotb;
            gIgtotd = gIgtots;
            gIgtotg = gIgtotd;
        }
        if h.rgatemod == 2.0 {
            T0 = cx.st0(S_VGES) - cx.st0(S_VGS);
        } else if h.rgatemod == 3.0 {
            T0 = cx.st0(S_VGMS) - cx.st0(S_VGS);
        }
        if h.rgatemod > 1.0 {
            gcrgd = h.gcrgd * T0;
            gcrgg = h.gcrgg * T0;
            gcrgs = h.gcrgs * T0;
            gcrgb = h.gcrgb * T0;
            gcrgg -= h.gcrg;
            gcrg = h.gcrg;
        } else {
            gcrgb = 0.0;
            gcrgs = gcrgb;
            gcrgg = gcrgs;
            gcrgd = gcrgg;
            gcrg = gcrgd;
        }
        if h.rgatemod == 3.0 {
            xcgmgmb = (cgdo + cgso + pp.cgbo) * omega;
            xcgmdb = -cgdo * omega;
            xcgmsb = -cgso * omega;
            xcgmbb = -pp.cgbo * omega;
            xcdgmb = xcgmdb;
            xcsgmb = xcgmsb;
            xcbgmb = xcgmbb;
            xcggbr = Cggr * omega;
            xcgdbr = Cgdr * omega;
            xcgsbr = Cgsr * omega;
            xcgbbr = -(xcggbr + xcgdbr + xcgsbr);
            xcdgbr = Cdgr * omega;
            xcsgbr = Csgr * omega;
            xcbgb = h.cbgb * omega;
        } else {
            xcggbr = (Cggr + cgdo + cgso + pp.cgbo) * omega;
            xcgdbr = (Cgdr - cgdo) * omega;
            xcgsbr = (Cgsr - cgso) * omega;
            xcgbbr = -(xcggbr + xcgdbr + xcgsbr);
            xcdgbr = (Cdgr - cgdo) * omega;
            xcsgbr = (Csgr - cgso) * omega;
            xcbgb = (h.cbgb - pp.cgbo) * omega;
            xcbgmb = 0.0;
            xcsgmb = xcbgmb;
            xcdgmb = xcsgmb;
        }
        xcddbr = (Cddr + h.capbd + cgdo) * omega;
        xcdsbr = Cdsr * omega;
        xcsdbr = Csdr * omega;
        xcssbr = (h.capbs + cgso + Cssr) * omega;
        if !(h.rbodymod != 0.0) {
            xcdbbr = -(xcdgbr + xcddbr + xcdsbr + xcdgmb);
            xcsbbr = -(xcsgbr + xcsdbr + xcssbr + xcsgmb);
            xcbdb = (h.cbdb - h.capbd) * omega;
            xcbsb = (h.cbsb - h.capbs) * omega;
            xcdbdb = 0.0;
        } else {
            xcdbbr = Cdbr * omega;
            xcsbbr = -(xcsgbr + xcsdbr + xcssbr + xcsgmb) + h.capbs * omega;
            xcbdb = h.cbdb * omega;
            xcbsb = h.cbsb * omega;
            xcdbdb = -h.capbd * omega;
            xcsbsb = -h.capbs * omega;
        }
        xcbbb = -(xcbdb + xcbgb + xcbsb + xcbgmb);
        xcdgbi = Cdgi;
        xcsgbi = Csgi;
        xcddbi = Cddi;
        xcdsbi = Cdsi;
        xcsdbi = Csdi;
        xcssbi = Cssi;
        xcdbbi = Cdbi;
        xcsbbi = Csbi;
        xcggbi = Cggi;
        xcgdbi = Cgdi;
        xcgsbi = Cgsi;
        xcgbbi = Cgbi;
    } else {
        Gmr = -gmr;
        Gmbsr = -gmbsr;
        FwdSumr = 0.0;
        RevSumr = -(Gmr + Gmbsr);
        Gmi = -gmi;
        Gmbsi = -gmbsi;
        FwdSumi = 0.0;
        RevSumi = -(Gmi + Gmbsi);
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
            gIdtotg = h.gigdg + h.gigcsg;
            gIdtotd = h.gigdd + h.gigcss;
            gIdtots = h.gigcsd;
            gIdtotb = h.gigcsb;
        } else {
            gIstotb = 0.0;
            gIstots = gIstotb;
            gIstotd = gIstots;
            gIstotg = gIstotd;
            gIdtotb = 0.0;
            gIdtots = gIdtotb;
            gIdtotd = gIdtots;
            gIdtotg = gIdtotd;
        }
        if (m.igbmod != 0.0) {
            gIbtotg = h.gigbg;
            gIbtotd = h.gigbs;
            gIbtots = h.gigbd;
            gIbtotb = h.gigbb;
        } else {
            gIbtotb = 0.0;
            gIbtots = gIbtotb;
            gIbtotd = gIbtots;
            gIbtotg = gIbtotd;
        }
        if (m.igcmod != 0.0) || (m.igbmod != 0.0) {
            gIgtotg = gIstotg + gIdtotg + gIbtotg;
            gIgtotd = gIstotd + gIdtotd + gIbtotd;
            gIgtots = gIstots + gIdtots + gIbtots;
            gIgtotb = gIstotb + gIdtotb + gIbtotb;
        } else {
            gIgtotb = 0.0;
            gIgtots = gIgtotb;
            gIgtotd = gIgtots;
            gIgtotg = gIgtotd;
        }
        if h.rgatemod == 2.0 {
            T0 = cx.st0(S_VGES) - cx.st0(S_VGS);
        } else if h.rgatemod == 3.0 {
            T0 = cx.st0(S_VGMS) - cx.st0(S_VGS);
        }
        if h.rgatemod > 1.0 {
            gcrgd = h.gcrgs * T0;
            gcrgg = h.gcrgg * T0;
            gcrgs = h.gcrgd * T0;
            gcrgb = h.gcrgb * T0;
            gcrgg -= h.gcrg;
            gcrg = h.gcrg;
        } else {
            gcrgb = 0.0;
            gcrgs = gcrgb;
            gcrgg = gcrgs;
            gcrgd = gcrgg;
            gcrg = gcrgd;
        }
        if h.rgatemod == 3.0 {
            xcgmgmb = (cgdo + cgso + pp.cgbo) * omega;
            xcgmdb = -cgdo * omega;
            xcgmsb = -cgso * omega;
            xcgmbb = -pp.cgbo * omega;
            xcdgmb = xcgmdb;
            xcsgmb = xcgmsb;
            xcbgmb = xcgmbb;
            xcggbr = Cggr * omega;
            xcgdbr = Cgsr * omega;
            xcgsbr = Cgdr * omega;
            xcgbbr = -(xcggbr + xcgdbr + xcgsbr);
            xcdgbr = Csgr * omega;
            xcsgbr = Cdgr * omega;
            xcbgb = h.cbgb * omega;
        } else {
            xcggbr = (Cggr + cgdo + cgso + pp.cgbo) * omega;
            xcgdbr = (Cgsr - cgdo) * omega;
            xcgsbr = (Cgdr - cgso) * omega;
            xcgbbr = -(xcggbr + xcgdbr + xcgsbr);
            xcdgbr = (Csgr - cgdo) * omega;
            xcsgbr = (Cdgr - cgso) * omega;
            xcbgb = (h.cbgb - pp.cgbo) * omega;
            xcbgmb = 0.0;
            xcsgmb = xcbgmb;
            xcdgmb = xcsgmb;
        }
        xcddbr = (h.capbd + cgdo + Cssr) * omega;
        xcdsbr = Csdr * omega;
        xcsdbr = Cdsr * omega;
        xcssbr = (Cddr + h.capbs + cgso) * omega;
        if !(h.rbodymod != 0.0) {
            xcdbbr = -(xcdgbr + xcddbr + xcdsbr + xcdgmb);
            xcsbbr = -(xcsgbr + xcsdbr + xcssbr + xcsgmb);
            xcbdb = (h.cbsb - h.capbd) * omega;
            xcbsb = (h.cbdb - h.capbs) * omega;
            xcdbdb = 0.0;
        } else {
            xcdbbr = -(xcdgbr + xcddbr + xcdsbr + xcdgmb) + h.capbd * omega;
            xcsbbr = Cdbr * omega;
            xcbdb = h.cbsb * omega;
            xcbsb = h.cbdb * omega;
            xcdbdb = -h.capbd * omega;
            xcsbsb = -h.capbs * omega;
        }
        xcbbb = -(xcbgb + xcbdb + xcbsb + xcbgmb);
        xcdgbi = Csgi;
        xcsgbi = Cdgi;
        xcddbi = Cssi;
        xcdsbi = Csdi;
        xcsdbi = Cdsi;
        xcssbi = Cddi;
        xcdbbi = Csbi;
        xcsbbi = Cdbi;
        xcggbi = Cggi;
        xcgdbi = Cgsi;
        xcgsbi = Cgdi;
        xcgbbi = Cgbi;
    }
    if m.rdsmod == 1.0 {
        gstot = h.gstot;
        gstotd = h.gstotd;
        gstotg = h.gstotg;
        gstots = h.gstots - gstot;
        gstotb = h.gstotb;
        gdtot = h.gdtot;
        gdtotd = h.gdtotd - gdtot;
        gdtotg = h.gdtotg;
        gdtots = h.gdtots;
        gdtotb = h.gdtotb;
    } else {
        gstotb = 0.0;
        gstots = gstotb;
        gstotg = gstots;
        gstotd = gstotg;
        gstot = gstotd;
        gdtotb = 0.0;
        gdtots = gdtotb;
        gdtotg = gdtots;
        gdtotd = gdtotg;
        gdtot = gdtotd;
    }
    if !(m.rdsmod != 0.0) {
        gdpr = h.drainconductance;
        gspr = h.sourceconductance;
    } else {
        gspr = 0.0;
        gdpr = gspr;
    }
    if !(h.rbodymod != 0.0) {
        gjbd = h.gbd;
        gjbs = h.gbs;
    } else {
        gjbs = 0.0;
        gjbd = gjbs;
    }
    geltd = h.grgeltd;
    if h.rgatemod == 1.0 {
        cx.re(Ptr::GEge, (geltd));
        cx.re(Ptr::GPge, -(geltd));
        cx.re(Ptr::GEgp, -(geltd));
        cx.im(Ptr::GPgp, (xcggbr));
        cx.re(Ptr::GPgp, (geltd + xcggbi + gIgtotg));
        cx.im(Ptr::GPdp, (xcgdbr));
        cx.re(Ptr::GPdp, (xcgdbi + gIgtotd));
        cx.im(Ptr::GPsp, (xcgsbr));
        cx.re(Ptr::GPsp, (xcgsbi + gIgtots));
        cx.im(Ptr::GPbp, (xcgbbr));
        cx.re(Ptr::GPbp, (xcgbbi + gIgtotb));
    } else if h.rgatemod == 2.0 {
        cx.re(Ptr::GEge, (gcrg));
        cx.re(Ptr::GEgp, (gcrgg));
        cx.re(Ptr::GEdp, (gcrgd));
        cx.re(Ptr::GEsp, (gcrgs));
        cx.re(Ptr::GEbp, (gcrgb));
        cx.re(Ptr::GPge, -(gcrg));
        cx.im(Ptr::GPgp, (xcggbr));
        cx.re(Ptr::GPgp, -(gcrgg - xcggbi - gIgtotg));
        cx.im(Ptr::GPdp, (xcgdbr));
        cx.re(Ptr::GPdp, -(gcrgd - xcgdbi - gIgtotd));
        cx.im(Ptr::GPsp, (xcgsbr));
        cx.re(Ptr::GPsp, -(gcrgs - xcgsbi - gIgtots));
        cx.im(Ptr::GPbp, (xcgbbr));
        cx.re(Ptr::GPbp, -(gcrgb - xcgbbi - gIgtotb));
    } else if h.rgatemod == 3.0 {
        cx.re(Ptr::GEge, (geltd));
        cx.re(Ptr::GEgm, -(geltd));
        cx.re(Ptr::GMge, -(geltd));
        cx.re(Ptr::GMgm, (geltd + gcrg));
        cx.im(Ptr::GMgm, (xcgmgmb));
        cx.re(Ptr::GMdp, (gcrgd));
        cx.im(Ptr::GMdp, (xcgmdb));
        cx.re(Ptr::GMgp, (gcrgg));
        cx.re(Ptr::GMsp, (gcrgs));
        cx.im(Ptr::GMsp, (xcgmsb));
        cx.re(Ptr::GMbp, (gcrgb));
        cx.im(Ptr::GMbp, (xcgmbb));
        cx.im(Ptr::DPgm, (xcdgmb));
        cx.re(Ptr::GPgm, -(gcrg));
        cx.im(Ptr::SPgm, (xcsgmb));
        cx.im(Ptr::BPgm, (xcbgmb));
        cx.re(Ptr::GPgp, -(gcrgg - xcggbi - gIgtotg));
        cx.im(Ptr::GPgp, (xcggbr));
        cx.re(Ptr::GPdp, -(gcrgd - xcgdbi - gIgtotd));
        cx.im(Ptr::GPdp, (xcgdbr));
        cx.re(Ptr::GPsp, -(gcrgs - xcgsbi - gIgtots));
        cx.im(Ptr::GPsp, (xcgsbr));
        cx.re(Ptr::GPbp, -(gcrgb - xcgbbi - gIgtotb));
        cx.im(Ptr::GPbp, (xcgbbr));
    } else {
        cx.im(Ptr::GPgp, (xcggbr));
        cx.re(Ptr::GPgp, (xcggbi + gIgtotg));
        cx.im(Ptr::GPdp, (xcgdbr));
        cx.re(Ptr::GPdp, (xcgdbi + gIgtotd));
        cx.im(Ptr::GPsp, (xcgsbr));
        cx.re(Ptr::GPsp, (xcgsbi + gIgtots));
        cx.im(Ptr::GPbp, (xcgbbr));
        cx.re(Ptr::GPbp, (xcgbbi + gIgtotb));
    }
    if (m.rdsmod != 0.0) {
        cx.re(Ptr::Dgp, (gdtotg));
        cx.re(Ptr::Dsp, (gdtots));
        cx.re(Ptr::Dbp, (gdtotb));
        cx.re(Ptr::Sdp, (gstotd));
        cx.re(Ptr::Sgp, (gstotg));
        cx.re(Ptr::Sbp, (gstotb));
    }
    cx.im(Ptr::DPdp, (xcddbr + gdsi + RevSumi));
    cx.re(
        Ptr::DPdp,
        (gdpr + xcddbi + gdsr + h.gbd - gdtotd + RevSumr + gbdpdp - gIdtotd),
    );
    cx.re(Ptr::DPd, -(gdpr + gdtot));
    cx.im(Ptr::DPgp, (xcdgbr + Gmi));
    cx.re(Ptr::DPgp, (Gmr + xcdgbi - gdtotg + gbdpg - gIdtotg));
    cx.im(Ptr::DPsp, (xcdsbr - gdsi - FwdSumi));
    cx.re(
        Ptr::DPsp,
        -(gdsr - xcdsbi + FwdSumr + gdtots - gbdpsp + gIdtots),
    );
    cx.im(Ptr::DPbp, (xcdbbr + Gmbsi));
    cx.re(
        Ptr::DPbp,
        -(gjbd + gdtotb - xcdbbi - Gmbsr - gbdpb + gIdtotb),
    );
    cx.re(Ptr::Ddp, -(gdpr - gdtotd));
    cx.re(Ptr::Dd, (gdpr + gdtot));
    cx.im(Ptr::SPdp, (xcsdbr - gdsi - RevSumi));
    cx.re(
        Ptr::SPdp,
        -(gdsr - xcsdbi + gstotd + RevSumr - gbspdp + gIstotd),
    );
    cx.im(Ptr::SPgp, (xcsgbr - Gmi));
    cx.re(Ptr::SPgp, -(Gmr - xcsgbi + gstotg - gbspg + gIstotg));
    cx.im(Ptr::SPsp, (xcssbr + gdsi + FwdSumi));
    cx.re(
        Ptr::SPsp,
        (gspr + xcssbi + gdsr + h.gbs - gstots + FwdSumr + gbspsp - gIstots),
    );
    cx.re(Ptr::SPs, -(gspr + gstot));
    cx.im(Ptr::SPbp, (xcsbbr - Gmbsi));
    cx.re(
        Ptr::SPbp,
        -(gjbs + gstotb - xcsbbi + Gmbsr - gbspb + gIstotb),
    );
    cx.re(Ptr::Ssp, -(gspr - gstots));
    cx.re(Ptr::Ss, (gspr + gstot));
    cx.im(Ptr::BPdp, (xcbdb));
    cx.re(Ptr::BPdp, -(gjbd - gbbdp + gIbtotd));
    cx.im(Ptr::BPgp, (xcbgb));
    cx.re(Ptr::BPgp, -(h.gbgs + gIbtotg));
    cx.im(Ptr::BPsp, (xcbsb));
    cx.re(Ptr::BPsp, -(gjbs - gbbsp + gIbtots));
    cx.im(Ptr::BPbp, (xcbbb));
    cx.re(Ptr::BPbp, (gjbd + gjbs - h.gbbs - gIbtotb));
    ggidld = h.ggidld;
    ggidlg = h.ggidlg;
    ggidlb = h.ggidlb;
    ggislg = h.ggislg;
    ggisls = h.ggisls;
    ggislb = h.ggislb;
    cx.re(Ptr::DPdp, (ggidld));
    cx.re(Ptr::DPgp, (ggidlg));
    cx.re(Ptr::DPsp, -((ggidlg + ggidld) + ggidlb));
    cx.re(Ptr::DPbp, (ggidlb));
    cx.re(Ptr::BPdp, -(ggidld));
    cx.re(Ptr::BPgp, -(ggidlg));
    cx.re(Ptr::BPsp, ((ggidlg + ggidld) + ggidlb));
    cx.re(Ptr::BPbp, -(ggidlb));
    cx.re(Ptr::SPdp, -((ggisls + ggislg) + ggislb));
    cx.re(Ptr::SPgp, (ggislg));
    cx.re(Ptr::SPsp, (ggisls));
    cx.re(Ptr::SPbp, (ggislb));
    cx.re(Ptr::BPdp, ((ggislg + ggisls) + ggislb));
    cx.re(Ptr::BPgp, -(ggislg));
    cx.re(Ptr::BPsp, -(ggisls));
    cx.re(Ptr::BPbp, -(ggislb));
    if (h.rbodymod != 0.0) {
        cx.im(Ptr::DPdb, (xcdbdb));
        cx.re(Ptr::DPdb, -(h.gbd));
        cx.im(Ptr::SPsb, (xcsbsb));
        cx.re(Ptr::SPsb, -(h.gbs));
        cx.im(Ptr::DBdp, (xcdbdb));
        cx.re(Ptr::DBdp, -(h.gbd));
        cx.im(Ptr::DBdb, -(xcdbdb));
        cx.re(Ptr::DBdb, (h.gbd + h.grbpd + h.grbdb));
        cx.re(Ptr::DBbp, -(h.grbpd));
        cx.re(Ptr::DBb, -(h.grbdb));
        cx.re(Ptr::BPdb, -(h.grbpd));
        cx.re(Ptr::BPb, -(h.grbpb));
        cx.re(Ptr::BPsb, -(h.grbps));
        cx.re(Ptr::BPbp, (h.grbpd + h.grbps + h.grbpb));
        cx.im(Ptr::SBsp, (xcsbsb));
        cx.re(Ptr::SBsp, -(h.gbs));
        cx.re(Ptr::SBbp, -(h.grbps));
        cx.re(Ptr::SBb, -(h.grbsb));
        cx.im(Ptr::SBsb, -(xcsbsb));
        cx.re(Ptr::SBsb, (h.gbs + h.grbps + h.grbsb));
        cx.re(Ptr::Bdb, -(h.grbdb));
        cx.re(Ptr::Bbp, -(h.grbpb));
        cx.re(Ptr::Bsb, -(h.grbsb));
        cx.re(Ptr::Bb, (h.grbsb + h.grbdb + h.grbpb));
    }
}
