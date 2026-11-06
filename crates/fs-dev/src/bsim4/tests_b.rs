//! Part of the fastspice BSIM4 port, derived from the UC Berkeley BSIM4.6.1 model (developed
//! by the UC Berkeley BSIM Research Group). Copyright 2006 Regents of the University of
//! California; used under the BSIM4 terms of use (B4TERMS_OF_USE), reproduced in `mod.rs` and
//! `NOTICE.txt` next to this file. Not MIT-0 (THIRD_PARTY.md).
//!
//! Tests of the BSIM4 load (load.rs) and convergence test (cvtest.rs) with a mock `Host` and a
//! hand-built model/size/instance record (plausible values for card `a` of
//! tests/decks/devprobe/gen_bsim4.py at L = 100 nm, W = 1 um, 27 C; size-dependent and
//! temperature-derived fields set directly, not by temp.rs).

use super::cvtest::{lin, resid_fail};
use super::defs::{Inst, Model, NMOS, PMOS, Size};
use super::load::*;

/// Mock circuit: dense matrix over nodes 0..N (row/column 0 = ground, discarded like SPICE's
/// trash can), backward-Euler NIintegrate.
struct Mock {
    mode: u32,
    ag0: f64,
    v: Vec<f64>,
    s: [Vec<f64>; 3],
    g: Vec<Vec<f64>>,
    b: Vec<f64>,
    noncon: u32,
    nodes: Vec<(usize, usize)>,
    stamps: usize,
}

const N: usize = 13;

impl Mock {
    fn new(h: &Inst) -> Mock {
        let nodes = PTR_ALL
            .iter()
            .map(|&p| {
                let (r, c) = ptr_nodes(p, h);
                (r as usize, c as usize)
            })
            .collect();
        Mock {
            mode: 0,
            ag0: 0.0,
            v: vec![0.0; N],
            s: [vec![0.0; S_NUM], vec![0.0; S_NUM], vec![0.0; S_NUM]],
            g: vec![vec![0.0; N]; N],
            b: vec![0.0; N],
            noncon: 0,
            nodes,
            stamps: 0,
        }
    }
    fn clear(&mut self) {
        for r in self.g.iter_mut() {
            r.iter_mut().for_each(|x| *x = 0.0);
        }
        self.b.iter_mut().for_each(|x| *x = 0.0);
        self.stamps = 0;
    }
    /// Accept the time point: state1 -> state2, state0 -> state1.
    fn accept(&mut self) {
        self.s[2] = self.s[1].clone();
        self.s[1] = self.s[0].clone();
    }
}

impl Host for Mock {
    fn mode(&self) -> u32 {
        self.mode
    }
    fn gmin(&self) -> f64 {
        1e-12
    }
    fn reltol(&self) -> f64 {
        1e-3
    }
    fn abstol(&self) -> f64 {
        1e-12
    }
    fn volttol(&self) -> f64 {
        1e-6
    }
    fn temp(&self) -> f64 {
        300.15
    }
    fn delta(&self) -> f64 {
        1e-9
    }
    fn delta_old1(&self) -> f64 {
        1e-9
    }
    fn ag0(&self) -> f64 {
        self.ag0
    }
    fn bypass(&self) -> bool {
        false
    }
    fn v(&self, node: f64) -> f64 {
        self.v[node as usize]
    }
    fn s0(&mut self) -> &mut [f64] {
        &mut self.s[0]
    }
    fn s1(&self) -> &[f64] {
        &self.s[1]
    }
    fn s1_mut(&mut self) -> &mut [f64] {
        &mut self.s[1]
    }
    fn s2(&self) -> &[f64] {
        &self.s[2]
    }
    fn integrate(&mut self, q: usize, cap: f64) -> (f64, f64) {
        // backward Euler: ccap = ag0 * (q0 - q1)
        let ag1 = -self.ag0;
        let ccap = self.ag0 * self.s[0][q] + ag1 * self.s[1][q];
        self.s[0][q + 1] = ccap;
        let geq = self.ag0 * cap;
        (geq, ccap - geq * self.s[0][q])
    }
    fn stamp(&mut self, p: Ptr, v: f64) {
        let (r, c) = self.nodes[p as usize];
        assert!(v.is_finite(), "{p:?} += {v}");
        self.stamps += 1;
        if r != 0 && c != 0 {
            self.g[r][c] += v;
        }
    }
    fn rhs(&mut self, node: f64, v: f64) {
        assert!(v.is_finite(), "rhs[{node}] += {v}");
        if node != 0.0 {
            self.b[node as usize] += v;
        }
    }
    fn noncon(&mut self) {
        self.noncon += 1;
    }
}

/// Card `a` (gen_bsim4.py) with the derived quantities temp.rs would produce, approximately.
fn card_a(ty: f64) -> (Model, Size, Inst) {
    let mut m = Model::default();
    m.type_ = ty;
    m.capmod = 2.0;
    m.mobmod = 0.0;
    m.diomod = 1.0;
    m.rdsmod = 0.0;
    m.igcmod = 1.0;
    m.igbmod = 1.0;
    m.tempmod = 0.0;
    m.mtrlmod = 0.0;
    m.cvchargemod = 0.0;
    m.xpart = 0.0;
    m.tnoimod = 0.0;
    m.tnom = 300.15;
    m.toxe = 1.4e-9;
    m.toxp = 1.1e-9;
    m.epsrox = 3.9;
    m.coxe = 3.9 * 8.85418e-12 / 1.4e-9;
    m.coxp = 3.9 * 8.85418e-12 / 1.1e-9;
    m.epsrgate = 11.7;
    m.epsrsub = 11.7;
    m.eot = 1.5e-9;
    m.easub = 4.05;
    m.eg0 = 1.16;
    m.phig = 4.05;
    m.ados = 1.0;
    m.bdos = 1.0;
    m.vtm = 0.025864;
    m.vtm0 = 0.025864;
    m.factor1 = (1.03594e-10 / (3.9 * 8.85418e-12) * 1.4e-9f64).sqrt();
    m.vcrit = 0.73;
    m.pigcd_given = true;
    m.pditsl = 2.1e6;
    m.xjbvs = 1.0;
    m.xjbvd = 1.0;
    m.bvs = 9.0;
    m.bvd = 9.5;
    m.sjcttempsatcurdensity = 1e-4;
    m.sjctsidewalltempsatcurdensity = 1.1e-11;
    m.sjctgatesidewalltempsatcurdensity = 1e-10;
    m.djcttempsatcurdensity = 1.2e-4;
    m.djctsidewalltempsatcurdensity = 1e-11;
    m.djctgatesidewalltempsatcurdensity = 1.1e-10;
    m.sjctemissioncoeff = 1.02;
    m.djctemissioncoeff = 1.0;
    m.sunitareatempjctcap = 5.2e-4;
    m.sunitlengthsidewalltempjctcap = 4.8e-10;
    m.sunitlengthgatesidewalltempjctcap = 3.1e-10;
    m.dunitareatempjctcap = 5.1e-4;
    m.dunitlengthsidewalltempjctcap = 5e-10;
    m.dunitlengthgatesidewalltempjctcap = 4.9e-10;
    m.phibs = 0.95;
    m.phibsws = 0.9;
    m.phibswgs = 0.92;
    m.phibd = 0.97;
    m.phibswd = 0.91;
    m.phibswgd = 0.93;
    m.sbulkjctbotgradingcoeff = 0.48;
    m.sbulkjctsidegradingcoeff = 0.32;
    m.sbulkjctgatesidegradingcoeff = 0.31;
    m.dbulkjctbotgradingcoeff = 0.5;
    m.dbulkjctsidegradingcoeff = 0.33;
    m.dbulkjctgatesidegradingcoeff = 0.34;
    m.njtsstemp = 20.0;
    m.njtsswstemp = 20.0;
    m.njtsswgstemp = 20.0;
    m.njtsdtemp = 20.0;
    m.njtsswdtemp = 20.0;
    m.njtsswgdtemp = 20.0;
    m.vtss = 10.0;
    m.vtssws = 10.0;
    m.vtsswgs = 10.0;
    m.vtsd = 10.0;
    m.vtsswd = 10.0;
    m.vtsswgd = 10.0;

    let mut p = Size::default();
    p.leff = 9.2e-8;
    p.weff = 9.88e-7;
    p.leffcv = 9.2e-8;
    p.weffcv = 9.88e-7;
    p.weffcj = 9.88e-7;
    p.a0 = 1.1;
    p.a1 = 0.0;
    p.a2 = 1.0;
    p.ags = 0.02;
    p.keta = 0.035;
    p.abulkcvfactor = 2.05;
    p.acde = 1.0;
    p.moin = 14.0;
    p.noff = 0.9;
    p.voffcv = 0.015;
    p.voffcbn = -0.12;
    p.voffcbncv = 0.015;
    p.mstar = 0.5127;
    p.mstarcv = 0.5;
    p.k1 = 0.42;
    p.k1ox = 0.42;
    p.k3 = 0.0;
    p.k3b = 0.0;
    p.w0 = 2.4e-6;
    p.dvt0 = 1.1;
    p.dvt1 = 1.9;
    p.dvt2 = -0.01;
    p.dvt0w = 0.0;
    p.dvt1w = 5.3e6;
    p.dvt2w = -0.032;
    p.dvtp0 = 1.2e-10;
    p.dvtp1 = 0.12;
    p.phi = 0.896;
    p.sqrtphi = 0.896f64.sqrt();
    p.xdep0 = 1.97e-8;
    p.cdep0 = 5.27e-3;
    p.litl = 7.94e-9;
    p.vbi = 1.10;
    p.theta0vb0 = 0.05;
    p.thetarout = 0.002;
    p.etab = -0.002;
    p.cdsc = 1e-4;
    p.nfactor = 2.1;
    p.pclm = 0.025;
    p.pdiblb = -0.004;
    p.pvag = 1e-20;
    p.delta = 0.012;
    p.pscbe1 = 8e8;
    p.pscbe2 = 1.1e-7;
    p.fprout = 0.18;
    p.pdits = 0.07;
    p.pditsd = 0.21;
    p.lpe0 = 1.74e-7;
    p.prwg = 0.05;
    p.prwb = 0.01;
    p.rds0 = 151.8;
    p.rd0 = 86.0;
    p.rs0 = 75.9;
    p.ua = 6.5e-10;
    p.ub = 1.1e-18;
    p.uc = -2e-11;
    p.ud = 0.0;
    p.eu = 1.67;
    p.kt1 = -0.12;
    p.kt2 = 0.02;
    p.tfactor = 0.9;
    p.vtl = 2e5;
    p.vfbcv = -1.0;
    p.cgdo = 2.0e-16;
    p.cgso = 2.2e-16;
    p.cgbo = 2.2e-18;
    p.cgdl = 2.5e-10;
    p.cgsl = 2.7e-10;
    p.ckappas = 0.03;
    p.ckappad = 0.035;
    p.agidl = 2.2e-4;
    p.bgidl = 2e9;
    p.cgidl = 2.5e-4;
    p.egidl = 0.75;
    p.agisl = 2.2e-4;
    p.bgisl = 2e9;
    p.cgisl = 2.5e-4;
    p.egisl = 0.75;
    p.alpha0 = 0.07;
    p.alpha1 = 0.004;
    p.beta0 = 28.0;
    p.aigc = 0.019;
    p.bigc = 0.0026;
    p.cigc = 0.0021;
    p.aigs = 0.021;
    p.bigs = 0.0024;
    p.cigs = 0.0019;
    p.aigd = 0.021;
    p.bigd = 0.0024;
    p.cigd = 0.0019;
    p.nigc = 1.0;
    p.pigcd = 1.0;
    p.aigbacc = 0.011;
    p.bigbacc = 0.0027;
    p.cigbacc = 0.0021;
    p.nigbacc = 1.0;
    p.aigbinv = 0.013;
    p.bigbinv = 0.0042;
    p.cigbinv = 0.0039;
    p.eigbinv = 1.1;
    p.nigbinv = 3.0;
    p.toxratio = 1.0 / (1.4e-9 * 1.4e-9);
    p.aechvb = 2.3e-2;
    p.bechvb = -6.96e3;
    p.aechvbedges = 1.0e-3;
    p.aechvbedged = 1.0e-3;
    p.bechvbedge = -6.96e3;
    p.xrcrg1 = 11.0;
    p.xrcrg2 = 4.5;
    p.xj = 1.5e-8;
    p.ngate = 1e23;
    p.ldeb = 7.9e-10;

    let mut h = Inst::default();
    // all twelve nodes distinct and non-ground, so KCL can be checked on every row/column
    h.dnode = 1.0;
    h.gnodeext = 2.0;
    h.snode = 3.0;
    h.bnode = 4.0;
    h.dnodeprime = 5.0;
    h.gnodeprime = 6.0;
    h.gnodemid = 7.0;
    h.snodeprime = 8.0;
    h.bnodeprime = 9.0;
    h.dbnode = 10.0;
    h.sbnode = 11.0;
    h.qnode = 12.0;
    h.nf = 1.0;
    h.mode = 1.0;
    h.rgatemod = 1.0;
    h.rbodymod = 1.0;
    h.aseff = 1e-13;
    h.adeff = 1e-13;
    h.pseff = 2.2e-6;
    h.pdeff = 2.2e-6;
    h.sourceconductance = 0.05;
    h.drainconductance = 0.05;
    h.grgeltd = 2.0;
    h.grbdb = 1.0 / 13.0;
    h.grbpb = 1.0 / 6.0;
    h.grbpd = 1.0 / 14.0;
    h.grbps = 1.0 / 16.0;
    h.grbsb = 1.0 / 17.0;
    h.sjcttemprevsatcur = 1e-21;
    h.sswtemprevsatcur = 1e-21;
    h.sswgtemprevsatcur = 1e-21;
    h.djcttemprevsatcur = 1e-21;
    h.dswtemprevsatcur = 1e-21;
    h.dswgtemprevsatcur = 1e-21;
    h.vjsmfwd = 0.845;
    h.ivjsmfwd = 0.01;
    h.sslpfwd = 0.379;
    h.vjsmrev = -9.1;
    h.ivjsmrev = 1e-3;
    h.sslprev = 0.04;
    h.vjdmfwd = 0.84;
    h.ivjdmfwd = 0.012;
    h.dslpfwd = 0.46;
    h.vjdmrev = -9.6;
    h.ivjdmrev = 1.1e-3;
    h.dslprev = 0.042;
    h.xexpbvs = 1e-150;
    h.xexpbvd = 1e-160;
    h.u0temp = 0.05;
    h.vsattemp = 160000.0;
    h.vth0 = 0.43 * ty;
    h.vfb = -0.55; // NMOS convention for both types (b4temp.c)
    h.k2ox = 0.01;
    h.eta0 = 0.006;
    h.vbsc = -30.0;
    h.vfbzb = -0.864;
    h.vtfbphi1 = 0.168;
    h.vtfbphi2 = 0.336;
    (m, p, h)
}

/// Sets the node voltages for terminal voltages (d, g, s, b) relative to ground; internal nodes
/// equal their terminals.
fn bias(cx: &mut Mock, h: &Inst, d: f64, g: f64, s: f64, b: f64) {
    let set = |cx: &mut Mock, n: f64, v: f64| cx.v[n as usize] = v;
    set(cx, h.dnode, d);
    set(cx, h.dnodeprime, d);
    set(cx, h.gnodeext, g);
    set(cx, h.gnodeprime, g);
    set(cx, h.gnodemid, g);
    set(cx, h.snode, s);
    set(cx, h.snodeprime, s);
    set(cx, h.bnode, b);
    set(cx, h.bnodeprime, b);
    set(cx, h.dbnode, b);
    set(cx, h.sbnode, b);
    set(cx, h.qnode, 0.0);
}

/// KCL of the stamped linearization: every column of the conductance matrix and the RHS sum
/// to zero over the circuit nodes (the terminal currents of the device sum to zero for any node
/// voltages). Row 12 (qNode) is the NQS charge equation, not a KCL node: excluded.
fn check_kcl(cx: &Mock, what: &str) {
    const Q: usize = 12;
    let mut sabs = 0.0;
    let mut s = 0.0;
    for r in (1..N).filter(|&r| r != Q) {
        s += cx.b[r];
        sabs += cx.b[r].abs();
    }
    assert!(
        s.abs() <= 1e-12 * sabs + 1e-30,
        "{what}: rhs sum {s:e} (|rhs| {sabs:e})"
    );
    for c in 1..N {
        let (mut s, mut sabs) = (0.0, 0.0);
        for r in (1..N).filter(|&r| r != Q) {
            s += cx.g[r][c];
            sabs += cx.g[r][c].abs();
        }
        assert!(
            s.abs() <= 1e-12 * sabs + 1e-30,
            "{what}: column {c} sum {s:e} (|G| {sabs:e})"
        );
    }
}

fn finite_outputs(h: &Inst, what: &str) {
    for (n, x) in [
        ("cd", h.cd),
        ("gm", h.gm),
        ("gds", h.gds),
        ("gmbs", h.gmbs),
        ("cbs", h.cbs),
        ("cbd", h.cbd),
        ("csub", h.csub),
        ("igidl", h.igidl),
        ("igs", h.igs),
        ("igcs", h.igcs),
        ("igb", h.igb),
        ("von", h.von),
        ("vdsat", h.vdsat),
        ("cggb", h.cggb),
        ("cgdb", h.cgdb),
        ("cdgb", h.cdgb),
        ("cbgb", h.cbgb),
        ("qinv", h.qinv),
        ("capbs", h.capbs),
        ("capbd", h.capbd),
        ("gtau", h.gtau),
    ] {
        assert!(x.is_finite(), "{what}: h.{n} = {x}");
    }
}

/// DC operating point at one bias: MODEINITJCT, then MODEINITFLOAT loads at the node voltages.
fn dc(m: &Model, p: &Size, h: &mut Inst, d: f64, g: f64, s: f64, b: f64, what: &str) -> Mock {
    let mut cx = Mock::new(h);
    cx.mode = MODEDCOP | MODEINITJCT;
    load(m, p, h, &mut cx).unwrap();
    check_kcl(&cx, what);
    bias(&mut cx, h, d, g, s, b);
    for _ in 0..4 {
        cx.clear();
        cx.mode = MODEDCOP | MODEINITFLOAT;
        load(m, p, h, &mut cx).unwrap();
        assert!(cx.stamps > 0);
        check_kcl(&cx, what);
        finite_outputs(h, what);
    }
    cx
}

const BIASES: &[(f64, f64, f64, f64)] = &[
    (1.0, 1.0, 0.0, 0.0),  // strong inversion, saturation
    (0.05, 1.2, 0.0, 0.0), // linear
    (1.0, 0.2, 0.0, 0.0),  // subthreshold
    (0.0, 1.0, 1.0, 0.0),  // reverse mode (drain below source)
    (0.5, -1.0, 0.0, 0.0), // accumulation
    (1.0, 1.0, 0.0, -0.8), // body reverse bias
    (0.3, 0.8, 0.0, 0.5),  // body forward biased
    (0.0, 0.0, 0.0, 0.0),  // all zero
];

#[test]
fn dc_bias_points_card_a_finite_and_kcl() {
    let (m, p, h0) = card_a(NMOS);
    for &(d, g, s, b) in BIASES {
        let mut h = h0.clone();
        dc(&m, &p, &mut h, d, g, s, b, &format!("nmos {d} {g} {s} {b}"));
    }
    // strong inversion: an on-current of the order of 0.1 .. 2 mA/um, gm > 0
    let mut h = h0.clone();
    dc(&m, &p, &mut h, 1.0, 1.0, 0.0, 0.0, "on");
    assert!(h.cd > 1e-5 && h.cd < 1e-2, "cd = {}", h.cd);
    assert!(h.gm > 0.0 && h.gds > 0.0, "gm {} gds {}", h.gm, h.gds);
    assert_eq!(h.mode, 1.0);
    // subthreshold current far below the on-current
    let mut hs = h0.clone();
    dc(&m, &p, &mut hs, 1.0, 0.0, 0.0, 0.0, "off");
    assert!(hs.cd.abs() < 1e-3 * h.cd, "off {} on {}", hs.cd, h.cd);
    // reverse mode flips h.mode
    let mut hr = h0.clone();
    dc(&m, &p, &mut hr, 0.0, 1.0, 1.0, 0.0, "rev");
    assert_eq!(hr.mode, -1.0);
}

#[test]
fn dc_pmos_mirror() {
    let (m, p, h0) = card_a(PMOS);
    for &(d, g, s, b) in BIASES {
        let mut h = h0.clone();
        dc(
            &m,
            &p,
            &mut h,
            -d,
            -g,
            -s,
            -b,
            &format!("pmos {d} {g} {s} {b}"),
        );
    }
    // the same card as NMOS at mirrored bias gives the mirrored state (type only flips signs)
    let (mn, pn, hn0) = card_a(NMOS);
    let mut hn = hn0.clone();
    let mut hp = h0.clone();
    dc(&mn, &pn, &mut hn, 1.0, 1.0, 0.0, 0.0, "n");
    // PMOS: vth0 of opposite sign, vfb in NMOS convention: mirrored internal quantities
    dc(&m, &p, &mut hp, -1.0, -1.0, 0.0, 0.0, "p");
    assert_eq!(hn.cd.to_bits(), hp.cd.to_bits(), "n {} p {}", hn.cd, hp.cd);
    assert_eq!(hn.gm.to_bits(), hp.gm.to_bits());
}

#[test]
fn switch_combinations_finite_and_kcl() {
    let (m0, p, h0) = card_a(NMOS);
    let mut n = 0;
    for rgate in [0.0, 1.0, 2.0, 3.0] {
        for rbody in [0.0, 1.0, 2.0] {
            for rds in [0.0, 1.0] {
                for capmod in [0.0, 1.0, 2.0] {
                    for (mob, dio, igc, trnqs) in [
                        (0.0, 1.0, 1.0, 0.0),
                        (1.0, 0.0, 0.0, 1.0),
                        (2.0, 2.0, 1.0, 0.0),
                    ] {
                        let mut m = m0.clone();
                        m.rdsmod = rds;
                        m.capmod = capmod;
                        m.mobmod = mob;
                        m.diomod = dio;
                        m.igcmod = igc;
                        m.igbmod = igc;
                        let mut h = h0.clone();
                        h.rgatemod = rgate;
                        h.rbodymod = rbody;
                        h.trnqsmod = trnqs;
                        let what = format!(
                            "rgate {rgate} rbody {rbody} rds {rds} capmod {capmod} mob {mob} dio {dio} igc {igc} nqs {trnqs}"
                        );
                        for &(d, g, s, b) in &BIASES[..4] {
                            dc(&m, &p, &mut h, d, g, s, b, &what);
                            tran(&m, &p, &mut h, d, g, s, b, &what);
                        }
                        n += 1;
                    }
                }
            }
        }
    }
    assert_eq!(n, 4 * 3 * 2 * 3 * 3);
}

/// A few transient steps (MODEINITTRAN, then MODETRAN with a gate ramp), KCL incl. the charge
/// stamps.
fn tran(m: &Model, p: &Size, h: &mut Inst, d: f64, g: f64, s: f64, b: f64, what: &str) {
    let mut cx = dc(m, p, h, d, g, s, b, what);
    cx.ag0 = 1e9;
    cx.clear();
    cx.mode = MODETRAN | MODEINITTRAN;
    load(m, p, h, &mut cx).unwrap();
    check_kcl(&cx, what);
    cx.accept();
    for k in 1..=3 {
        bias(&mut cx, h, d, g + 0.05 * k as f64, s, b);
        for _ in 0..2 {
            cx.clear();
            cx.mode = MODETRAN | MODEINITFLOAT;
            load(m, p, h, &mut cx).unwrap();
            check_kcl(&cx, what);
            finite_outputs(h, what);
        }
        cx.accept();
    }
}

#[test]
fn transient_card_a_kcl() {
    let (m, p, h0) = card_a(NMOS);
    for &(d, g, s, b) in BIASES {
        let mut h = h0.clone();
        tran(&m, &p, &mut h, d, g, s, b, &format!("tran {d} {g} {s} {b}"));
        // charges stored (capmod 2) and charge conservation of the intrinsic charges
        let q = h.qgate + h.qbulk + h.qdrn + h.qsrc;
        assert!(
            q.abs() <= 1e-12 * (h.qgate.abs() + h.qbulk.abs() + 1e-30),
            "sum q {q:e}"
        );
    }
}

#[test]
fn conv_residual_after_load() {
    // CONVFAIL = the previous load's linearization at this load's voltages
    // against this load's currents (cvtest::resid_fail)
    let (m, p, h0) = card_a(NMOS);
    let mut h = h0.clone();
    let mut cx = dc(&m, &p, &mut h, 1.0, 1.0, 0.0, 0.0, "cv");
    let reload = |cx: &mut Mock, h: &mut Inst, d: f64, g: f64| {
        let prev = lin(h, cx.s0());
        bias(cx, h, d, g, 0.0, 0.0);
        cx.clear();
        cx.mode = MODEDCOP | MODEINITFLOAT;
        load(&m, &p, h, cx).unwrap();
        let now = lin(h, cx.s0());
        resid_fail(&prev, &now, 1e-3, 1e-12)
    };
    // the same voltages: the residual is exactly 0
    assert!(!reload(&mut cx, &mut h, 1.0, 1.0));
    // a 10 uV gate step: second order, passes
    assert!(!reload(&mut cx, &mut h, 1.0, 1.00001));
    // a 300 mV gate step: the linearization misses the current
    assert!(reload(&mut cx, &mut h, 1.0, 1.3));
    // a drain/source swap fails
    assert!(reload(&mut cx, &mut h, -0.2, 1.3));
}

#[test]
fn limiting_reports_noncon() {
    // a big step of the bulk-source junction is limited by pnjlim -> Check = 1 -> noncon
    let (m, p, h0) = card_a(NMOS);
    let mut h = h0.clone();
    let mut cx = dc(&m, &p, &mut h, 1.0, 1.0, 0.0, 0.0, "lim");
    bias(&mut cx, &h, 1.0, 1.0, 0.0, 1.5);
    cx.noncon = 0;
    cx.clear();
    cx.mode = MODEDCOP | MODEINITFLOAT;
    load(&m, &p, &mut h, &mut cx).unwrap();
    assert!(cx.noncon >= 1);
    let vbs = cx.s[0][S_VBS];
    assert!(vbs < 1.5 && vbs > 0.0, "limited vbs {vbs}");
    check_kcl(&cx, "lim");
}

#[test]
fn poly_depletion_cases() {
    let (mut ve, mut dv) = (0.0, 0.0);
    // below phi: unchanged
    poly_depletion(1.0, 1e20, 1.03594e-10, 0.0247, 0.5, &mut ve, &mut dv);
    assert_eq!((ve, dv), (0.5, 1.0));
    // ngate outside (1e18, 1e25): unchanged
    poly_depletion(0.0, 1e17, 1.03594e-10, 0.0247, 1.0, &mut ve, &mut dv);
    assert_eq!((ve, dv), (1.0, 1.0));
    // depletion: Vgs_eff < Vgs, 0 < dVgs_eff/dVg < 1
    poly_depletion(0.0, 1e20, 1.03594e-10, 0.0247, 1.0, &mut ve, &mut dv);
    assert!(ve < 1.0 && ve > 0.5 && dv > 0.0 && dv < 1.0, "{ve} {dv}");
}

#[test]
fn ptr_table() {
    assert_eq!(PTR_ALL.len(), 70);
    let (_, _, h) = card_a(NMOS);
    assert_eq!(ptr_nodes(Ptr::DPdp, &h), (h.dnodeprime, h.dnodeprime));
    assert_eq!(ptr_nodes(Ptr::GEgm, &h), (h.gnodeext, h.gnodemid));
    assert_eq!(ptr_nodes(Ptr::SBb, &h), (h.sbnode, h.bnode));
    assert_eq!(ptr_nodes(Ptr::Qbp, &h), (h.qnode, h.bnodeprime));
    for (i, &p) in PTR_ALL.iter().enumerate() {
        assert_eq!(p as usize, i);
    }
}

#[test]
fn log_1p_min_exp_is_the_runtime_value() {
    // load.rs LOG_1P_MIN_EXP replaces six runtime `log(1.0 + MIN_EXP)` calls (bsim4eval2)
    let min_exp: f64 = 1.713908431e-15;
    assert_eq!(
        super::math::log(1.0 + min_exp).to_bits(),
        super::load::LOG_1P_MIN_EXP.to_bits()
    );
}

#[test]
fn any_nonfinite_matches_is_finite() {
    let xs = [
        0.0,
        -0.0,
        1.0,
        f64::MAX,
        f64::MIN_POSITIVE,
        5e-324,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
        -f64::NAN,
    ];
    for &x in &xs {
        assert_eq!(
            super::device::any_nonfinite_for_test(&[1.0, x, 2.0]),
            !x.is_finite(),
            "{x}"
        );
    }
    assert!(!super::device::any_nonfinite_for_test(&[]));
}
