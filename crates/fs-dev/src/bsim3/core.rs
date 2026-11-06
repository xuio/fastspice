//! The BSIM3 evaluation kernel (DC current, conductances, substrate current, junction diodes,
//! intrinsic charges and capacitances of capMod 0..3, overlap and junction charges), generic over
//! the lane type ([`Real`]): `f64` is the scalar spec function (T0), [`super::lane::L2`] the T1
//! kernel. Transcribed from the BSIM3v3.2.4 model code (`b3ld.c`, see the notice in `mod.rs`),
//! with every data-dependent branch written as both branches plus a lane select ([`br`]) so
//! all instantiations give identical bits; a branch that no lane takes is not computed.
//!
//! Inputs are the type-frame terminal voltages after limiting (vbs, vgs, vds). Outputs are in
//! the mode frame (vds >= 0, or source and drain exchanged) exactly as `b3ld.c` leaves them
//! before its stamping section, which `mod.rs` performs per lane.

#![allow(non_snake_case)]
#![allow(clippy::too_many_arguments)]
#![allow(clippy::excessive_precision)]

use super::lane::{FromBool, Mask, Real};

pub const MAX_EXP: f64 = 5.834617425e14;
pub const MIN_EXP: f64 = 1.713908431e-15;
pub const EXP_THRESHOLD: f64 = 34.0;
pub const EPSOX: f64 = 3.453133e-11;
pub const EPSSI: f64 = 1.03594e-10;
pub const CHARGE_Q: f64 = 1.60219e-19;
pub const DELTA_1: f64 = 0.02;
pub const DELTA_3: f64 = 0.02;
pub const DELTA_4: f64 = 0.02;

/// Evaluate `a` where `m` holds and `b` elsewhere, computing only the branches some lane needs.
#[inline(always)]
pub fn br<T: Real, const N: usize>(
    m: T::M,
    a: impl FnOnce() -> [T; N],
    b: impl FnOnce() -> [T; N],
) -> [T; N] {
    if m.all() {
        a()
    } else if !m.any() {
        b()
    } else {
        let (x, y) = (a(), b());
        let mut r = x;
        for k in 0..N {
            r[k] = T::sel(m, x[k], y[k]);
        }
        r
    }
}

/// Per-instance constants of the kernel (size dependent, temperature updated), per lane.
/// Field names follow `b3ld.c` (`pParam->BSIM3...`, `model->BSIM3...`, `here->BSIM3...`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct CoreP<T> {
    // junction DC
    pub src_sat: T,
    pub drn_sat: T,
    pub nvtm: T,
    pub ijth: T,
    pub vjsm: T,
    pub is_evjsm: T,
    pub vjdm: T,
    pub is_evjdm: T,
    // Vbseff, Phis, Xdep
    pub vbsc: T,
    pub phi: T,
    pub phis3: T,
    pub sqrt_phi: T,
    pub xdep0: T,
    /// `Xdep0 / sqrtPhi`.
    pub xdep0_sqrtphi: T,
    // Vth
    /// `vbi - phi`.
    pub v0: T,
    pub factor1: T,
    pub dvt2: T,
    pub dvt2w: T,
    /// `-0.5 * dvt1 * Leff`.
    pub nd1: T,
    /// `-0.5 * dvt1w * weff * Leff`.
    pub nd1w: T,
    pub dvt0: T,
    pub dvt0w: T,
    /// `k1ox * (sqrt(1 + nlx/Leff) - 1) * sqrtPhi`.
    pub nlx_term: T,
    /// `kt1 + kt1l / Leff`.
    pub kt1_l: T,
    pub kt2: T,
    pub temp_ratio: T,
    /// `tox * phi / (weff + w0)`.
    pub k3_fac: T,
    pub eta0: T,
    pub etab: T,
    pub theta0vb0: T,
    /// `type * vth0 - k1 * sqrtPhi`.
    pub vth_a: T,
    pub k1ox: T,
    pub k2ox: T,
    pub k3: T,
    pub k3b: T,
    // n
    /// `nfactor * EPSSI`.
    pub nfe: T,
    pub cdsc: T,
    pub cdscb: T,
    pub cdscd: T,
    pub cit: T,
    pub cox: T,
    // poly depletion
    pub ngate: T,
    /// `vfb + phi` (here->vfb).
    pub vfb_phi: T,
    /// `1.0e6 * Charge_q * EPSSI * ngate / (cox * cox)`.
    pub poly_t1: T,
    // Vgsteff
    pub vtm: T,
    pub voff: T,
    /// `Vtm * cdep0 / cox`.
    pub vgsteff_sub: T,
    /// `-cox / (Vtm * cdep0)`.
    pub dt2_fac: T,
    // geometry, Rds
    pub weff: T,
    pub leff: T,
    pub dwg: T,
    pub dwb: T,
    pub prwg: T,
    pub prwb: T,
    pub rds0: T,
    // Abulk
    pub xj: T,
    pub a0: T,
    /// `b0 / (weff + b1)`.
    pub b0_term: T,
    pub ags: T,
    pub keta: T,
    // mobility
    pub ua: T,
    pub ub: T,
    pub uc: T,
    pub tox: T,
    pub u0temp: T,
    pub vsattemp: T,
    // Vdsat, Vdseff
    pub a1: T,
    pub a2: T,
    pub delta: T,
    // output resistance
    pub pclm: T,
    pub litl: T,
    pub theta_rout: T,
    pub pdiblb: T,
    pub pvag: T,
    pub pscbe1: T,
    pub pscbe2: T,
    /// `pscbe1 * litl / EXP_THRESHOLD`.
    pub scbe_thr: T,
    // substrate current
    /// `alpha0 + alpha1 * Leff`.
    pub alpha: T,
    pub beta0: T,
    // C-V
    pub vfbcv: T,
    pub abulk_cv_factor: T,
    pub cox_wl: T,
    /// capMod 3 charge-centroid oxide: `EPSOX / toxp` and `toxp = tox - dtoxcv` (LTspice's
    /// `dtoxcv`; `cox`/`tox` without it).
    pub coxp: T,
    pub toxp: T,
    /// LTspice's junction transit time `tt` (s; 0 without it).
    pub tt: T,
    pub noff: T,
    pub voffcv: T,
    pub vfbzb: T,
    pub acde: T,
    pub ldeb: T,
    pub moin: T,
    // overlap (capMod 1..3 bias dependence)
    pub cgdo: T,
    pub cgso: T,
    pub cgbo: T,
    pub weff_cv: T,
    pub cgdl: T,
    pub cgsl: T,
    pub ckappa: T,
    // junction capacitances
    pub czbd: T,
    pub czbdsw: T,
    pub czbdswg: T,
    pub czbs: T,
    pub czbssw: T,
    pub czbsswg: T,
    pub mj: T,
    pub mjsw: T,
    pub mjswg: T,
    pub phib: T,
    pub phibsw: T,
    pub phibswg: T,
    /// [`VbBlock`] at Vbs = +0 and -0 ([`CoreP::with_vb0`]).
    pub vb0: VbBlock<T>,
    pub vbm: VbBlock<T>,
}

impl CoreP<f64> {
    /// The constants with [`CoreP::vb0`] / [`CoreP::vbm`] filled in (after every other field).
    pub fn with_vb0(mut self) -> CoreP<f64> {
        self.vb0 = vb_block(&self, 0.0, false);
        self.vbm = vb_block(&self, -0.0, false);
        self
    }

    /// Two lanes of constants (T1 lane pairs).
    #[inline]
    pub fn pack2(a: &CoreP<f64>, b: &CoreP<f64>) -> CoreP<super::lane::L2> {
        CoreP::zip(a, b, super::lane::L2::new)
    }

    /// Four lanes of constants (T1 lane quadruples on x86-64): lane `k` is
    /// `p[k]`'s value, bit for bit.
    #[inline]
    pub fn pack4(p: [&CoreP<f64>; 4]) -> CoreP<super::lane::L4> {
        let ab = CoreP::zip(p[0], p[1], |x, y| [x, y]);
        let cd = CoreP::zip(p[2], p[3], |x, y| [x, y]);
        CoreP::zip(&ab, &cd, |x: [f64; 2], y: [f64; 2]| {
            super::lane::L4::from_arr([x[0], x[1], y[0], y[1]])
        })
    }

    /// The bit patterns of every constant: two lanes' constants are bitwise equal iff their
    /// `bits` are equal (`-0.0` and `+0.0` differ, a NaN equals only the same NaN).
    pub fn bits(&self) -> CoreP<u64> {
        CoreP::zip(self, self, |x, _| x.to_bits())
    }

    /// Every field of the result is `f(a.field, b.field)`.
    #[inline(always)]
    fn zip<A: Copy, B: Copy, U>(
        a: &CoreP<A>,
        b: &CoreP<B>,
        f: impl Fn(A, B) -> U + Copy,
    ) -> CoreP<U> {
        macro_rules! pk {
            ($($f:ident),* $(,)?) => {
                CoreP {
                    $($f: f(a.$f, b.$f),)*
                    vb0: VbBlock::zip(&a.vb0, &b.vb0, f),
                    vbm: VbBlock::zip(&a.vbm, &b.vbm, f),
                }
            };
        }
        pk!(
            src_sat,
            drn_sat,
            nvtm,
            ijth,
            vjsm,
            is_evjsm,
            vjdm,
            is_evjdm,
            vbsc,
            phi,
            phis3,
            sqrt_phi,
            xdep0,
            xdep0_sqrtphi,
            v0,
            factor1,
            dvt2,
            dvt2w,
            nd1,
            nd1w,
            dvt0,
            dvt0w,
            nlx_term,
            kt1_l,
            kt2,
            temp_ratio,
            k3_fac,
            eta0,
            etab,
            theta0vb0,
            vth_a,
            k1ox,
            k2ox,
            k3,
            k3b,
            nfe,
            cdsc,
            cdscb,
            cdscd,
            cit,
            cox,
            ngate,
            vfb_phi,
            poly_t1,
            vtm,
            voff,
            vgsteff_sub,
            dt2_fac,
            weff,
            leff,
            dwg,
            dwb,
            prwg,
            prwb,
            rds0,
            xj,
            a0,
            b0_term,
            ags,
            keta,
            ua,
            ub,
            uc,
            tox,
            u0temp,
            vsattemp,
            a1,
            a2,
            delta,
            pclm,
            litl,
            theta_rout,
            pdiblb,
            pvag,
            pscbe1,
            pscbe2,
            scbe_thr,
            alpha,
            beta0,
            vfbcv,
            abulk_cv_factor,
            cox_wl,
            coxp,
            toxp,
            tt,
            noff,
            voffcv,
            vfbzb,
            acde,
            ldeb,
            moin,
            cgdo,
            cgso,
            cgbo,
            weff_cv,
            cgdl,
            cgsl,
            ckappa,
            czbd,
            czbdsw,
            czbdswg,
            czbs,
            czbssw,
            czbsswg,
            mj,
            mjsw,
            mjswg,
            phib,
            phibsw,
            phibswg,
        )
    }
}

/// Group-uniform switches of the kernel (instances with different switches are planned in
/// different groups).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Flags {
    pub capmod: u8,
    pub mobmod: u8,
    /// Charge partition: 0 = 40/60 (xpart < 0.5), 1 = 50/50, 2 = 0/100 (xpart > 0.5).
    pub xpart: u8,
    /// capMod 3 with BSIM3v3.3's `VgDP` smoothing (LTspice behaviour decided by probes).
    pub vgdp: bool,
    /// SPEC option `fs_fastexp` (default on): the voltage-dependent exp/log of the kernel use
    /// [`fs_libm::exp_fast`] / [`fs_libm::log_fast`] (<= 1 ulp from the dd forms). The
    /// precomputed Vbs = +-0 blocks ([`CoreP::with_vb0`]) stay dd.
    pub fastexp: bool,
}

/// Kernel outputs (mode frame unless noted).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CoreOut<T> {
    /// +1 normal, -1 inverse mode.
    pub mode: T,
    pub cdrain: T,
    pub gm: T,
    pub gds: T,
    pub gmbs: T,
    pub csub: T,
    pub gbbs: T,
    pub gbgs: T,
    pub gbds: T,
    pub von: T,
    pub vdsat: T,
    /// Junctions (real frame, incl. gmin).
    pub cbs: T,
    pub gbs: T,
    pub cbd: T,
    pub gbd: T,
    /// Intrinsic charges (without overlap and junction charges).
    pub qgate: T,
    pub qbulk: T,
    pub qdrn: T,
    pub cggb: T,
    pub cgsb: T,
    pub cgdb: T,
    pub cdgb: T,
    pub cdsb: T,
    pub cddb: T,
    pub cbgb: T,
    pub cbsb: T,
    pub cbdb: T,
    /// Overlap charges and capacitances (real frame: vgd, vgs).
    pub qgdo: T,
    pub qgso: T,
    pub cgdo: T,
    pub cgso: T,
    /// Junction depletion charges and capacitances (real frame).
    pub qbs: T,
    pub capbs: T,
    pub qbd: T,
    pub capbd: T,
}

/// Junction DC current and conductance (`b3ld.c` "Source/drain junction diode DC model",
/// v3.2.2+ form above `vjm`).
#[inline(always)]
fn junction<T: Real>(
    sat: T,
    ijth: T,
    vjm: T,
    is_evjm: T,
    nvtm: T,
    gmin: f64,
    fx: bool,
    v: T,
) -> [T; 2] {
    br(
        sat.le(T::c(0.0)),
        || [v * gmin, T::c(gmin)],
        || {
            br(
                ijth.eq(T::c(0.0)) | v.lt(vjm),
                || {
                    let e = (v / nvtm).exp_m(fx);
                    [sat * (e - 1.0) + v * gmin, sat * e / nvtm + gmin]
                },
                || {
                    let t0 = is_evjm / nvtm;
                    [is_evjm - sat + t0 * (v - vjm) + v * gmin, t0 + gmin]
                },
            )
        },
    )
}

/// One junction's depletion charge and capacitance (three components: bottom, sidewall, gate
/// sidewall), `b3ld.c`.
#[inline(always)]
fn jct_charge<T: Real>(p: &CoreP<T>, v: T, cz: T, czsw: T, czswg: T, fx: bool) -> [T; 2] {
    let zero = T::c(0.0);
    // `arg = 1 - v/pb` and `sarg = arg^-mj` of one component (they do not depend on cz)
    let sarg_of = |pb: T, mj: T| -> [T; 2] {
        let arg = (v / pb).rsub(1.0);
        let sarg = br(
            mj.eq(T::c(0.5)),
            || [arg.sqrt().rdiv(1.0)],
            || [(-mj * arg.log_m(fx)).exp_m(fx)],
        )[0];
        [arg, sarg]
    };
    let comp_with = |cz: T, pb: T, mj: T, [arg, sarg]: [T; 2]| -> [T; 2] {
        [pb * cz * (arg * sarg).rsub(1.0) / mj.rsub(1.0), cz * sarg]
    };
    let comp = |cz: T, pb: T, mj: T| -> [T; 2] {
        br(
            cz.gt(zero),
            || comp_with(cz, pb, mj, sarg_of(pb, mj)),
            || [zero, zero],
        )
    };
    // sidewall and gate sidewall with the same pb and mj (pbswg, mjswg default to pbsw, mjsw):
    // one arg/sarg for both, the same IEEE operations on the same operands as computing each
    let comp_sw = || -> [T; 4] {
        let (pb, mj) = (p.phibsw, p.mjsw);
        let (on1, on2) = (czsw.gt(zero), czswg.gt(zero));
        if !(on1 & on2).any() || !(p.phibswg.eq(pb) & p.mjswg.eq(mj)).all() {
            let [q1, c1] = comp(czsw, pb, mj);
            let [q2, c2] = comp(czswg, p.phibswg, p.mjswg);
            return [q1, c1, q2, c2];
        }
        let s = sarg_of(pb, mj);
        let [q1, c1] = comp_with(czsw, pb, mj, s);
        let [q2, c2] = comp_with(czswg, pb, mj, s);
        let (q1, c1) = (T::sel(on1, q1, zero), T::sel(on1, c1, zero));
        let (q2, c2) = (T::sel(on2, q2, zero), T::sel(on2, c2, zero));
        [q1, c1, q2, c2]
    };
    br(
        v.eq(zero),
        || [zero, cz + czsw + czswg],
        || {
            br(
                v.lt(zero),
                || {
                    // bottom, sidewall, gate sidewall (each 0 unless its cz > 0)
                    let [q0, c0] = comp(cz, p.phib, p.mj);
                    let [q1, c1, q2, c2] = comp_sw();
                    [q0 + q1 + q2, c0 + c1 + c2]
                },
                || {
                    let t0 = cz + czsw + czswg;
                    let t1 = v
                        * (cz * p.mj / p.phib
                            + czsw * p.mjsw / p.phibsw
                            + czswg * p.mjswg / p.phibswg);
                    [v * (t0 + t1 * 0.5), t0 + t1]
                },
            )
        },
    )
}

/// The kernel's quantities that depend on the mode-frame `Vbs` alone: Vbseff,
/// Phis, Xdep, the short-channel and narrow-width Vth terms (two `exp`), Vth and dVth/dVb up to
/// their Vds terms, and the Vbs parts of n, Weff and Abulk. [`eval`] computes them with
/// [`vb_block`]; for `Vbs = +0` and `-0` (bulk tied to source, most devices of digital
/// circuits) [`CoreP::vb0`] / [`CoreP::vbm`] hold the same function's values, computed once at
/// S1 (`CoreP::with_vb0`). The same IEEE operations on the same operands either way:
/// bit-identical.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct VbBlock<T> {
    pub vbseff: T,
    pub dvbseff_dvb: T,
    pub phis: T,
    pub dphis_dvb: T,
    pub sqrt_phis: T,
    pub dsqrt_phis_dvb: T,
    pub theta0: T,
    pub dtheta0_dvb: T,
    /// Vth before `- DIBL_Sft`.
    pub vth_p: T,
    /// dVth/dVb before `- etab * Vds * theta0vb0 * T4 + kt2 * TempRatio`.
    pub dvth_dvb_p: T,
    pub t4: T,
    pub ddibl_dvd: T,
    /// `nfe / Xdep`.
    pub n_tmp2: T,
    /// `-(nfe / Xdep) / Xdep * dXdep_dVb`.
    pub dn_p: T,
    /// `sqrtPhis - sqrtPhi`.
    pub t9w: T,
    pub dweff_dvb: T,
    pub a_t8: T,
    /// `dAbulk_dVg` before the keta factor.
    pub a_dvg: T,
    /// `dT1_dVb + T1 * 3 * dT2_dVb` of dAbulk/dVb.
    pub a_w: T,
    /// Abulk0 and dAbulk0/dVb before the clamp and the keta factor.
    pub abulk0_raw: T,
    pub dabulk0_raw: T,
    pub keta_t0: T,
    pub keta_dt0: T,
    /// Final Abulk0 and dAbulk0/dVb (clamped, keta factor applied).
    pub abulk0: T,
    pub dabulk0_dvb: T,
}

impl VbBlock<f64> {
    #[inline(always)]
    fn zip<A: Copy, B: Copy, U>(
        a: &VbBlock<A>,
        b: &VbBlock<B>,
        f: impl Fn(A, B) -> U + Copy,
    ) -> VbBlock<U> {
        macro_rules! pk {
            ($($f:ident),* $(,)?) => {
                VbBlock { $($f: f(a.$f, b.$f),)* }
            };
        }
        pk!(
            vbseff,
            dvbseff_dvb,
            phis,
            dphis_dvb,
            sqrt_phis,
            dsqrt_phis_dvb,
            theta0,
            dtheta0_dvb,
            vth_p,
            dvth_dvb_p,
            t4,
            ddibl_dvd,
            n_tmp2,
            dn_p,
            t9w,
            dweff_dvb,
            a_t8,
            a_dvg,
            a_w,
            abulk0_raw,
            dabulk0_raw,
            keta_t0,
            keta_dt0,
            abulk0,
            dabulk0_dvb,
        )
    }
}

impl<T: Real> VbBlock<T> {
    #[inline(always)]
    fn sel(m: T::M, a: &VbBlock<T>, b: &VbBlock<T>) -> VbBlock<T> {
        macro_rules! sl {
            ($($f:ident),* $(,)?) => {
                VbBlock { $($f: T::sel(m, a.$f, b.$f),)* }
            };
        }
        sl!(
            vbseff,
            dvbseff_dvb,
            phis,
            dphis_dvb,
            sqrt_phis,
            dsqrt_phis_dvb,
            theta0,
            dtheta0_dvb,
            vth_p,
            dvth_dvb_p,
            t4,
            ddibl_dvd,
            n_tmp2,
            dn_p,
            t9w,
            dweff_dvb,
            a_t8,
            a_dvg,
            a_w,
            abulk0_raw,
            dabulk0_raw,
            keta_t0,
            keta_dt0,
            abulk0,
            dabulk0_dvb,
        )
    }
}

/// The Vbs-only part of the kernel ([`VbBlock`]), `b3ld.c` order.
#[inline(always)]
pub fn vb_block<T: Real>(p: &CoreP<T>, Vbs: T, fx: bool) -> VbBlock<T> {
    let k = |x: f64| T::c(x);
    let zero = k(0.0);
    let one = k(1.0);
    // ---- Vbseff
    let T0 = Vbs - p.vbsc - 0.001;
    let T1 = (T0 * T0 - p.vbsc * 0.004).sqrt();
    let mut Vbseff = p.vbsc + (T0 + T1) * 0.5;
    let dVbseff_dVb = (T0 / T1 + 1.0) * 0.5;
    Vbseff = T::sel(Vbseff.lt(Vbs), Vbs, Vbseff);

    let [Phis, dPhis_dVb, sqrtPhis, dsqrtPhis_dVb] = br(
        Vbseff.gt(zero),
        || {
            let t0 = p.phi / (p.phi + Vbseff);
            let phis = p.phi * t0;
            let sq = p.phis3 / (p.phi + Vbseff * 0.5);
            [phis, -(t0 * t0), sq, -(sq * 0.5) * sq / p.phis3]
        },
        || {
            let phis = p.phi - Vbseff;
            let sq = phis.sqrt();
            [phis, -one, sq, sq.rdiv(-0.5)]
        },
    );
    let Xdep = p.xdep0 * sqrtPhis / p.sqrt_phi;
    let dXdep_dVb = p.xdep0_sqrtphi * dsqrtPhis_dVb;

    // ---- Vth
    let T3 = Xdep.sqrt();
    let V0 = p.v0;
    let dvt2_t = |dvt2: T| -> [T; 2] {
        let t0 = dvt2 * Vbseff;
        br(
            t0.ge(k(-0.5)),
            || [t0 + 1.0, dvt2],
            || {
                let t4 = (t0 * 8.0 + 3.0).rdiv(1.0);
                [(t0 * 3.0 + 1.0) * t4, dvt2 * t4 * t4]
            },
        )
    };
    let [T1, T2] = dvt2_t(p.dvt2);
    let lt1 = p.factor1 * T3 * T1;
    let dlt1_dVb = p.factor1 * (T3.rdiv(0.5) * T1 * dXdep_dVb + T3 * T2);
    let [T1, T2] = dvt2_t(p.dvt2w);
    let ltw = p.factor1 * T3 * T1;
    let dltw_dVb = p.factor1 * (T3.rdiv(0.5) * T1 * dXdep_dVb + T3 * T2);

    let T0 = p.nd1 / lt1;
    let [Theta0, dTheta0_dVb] = br(
        T0.gt(k(-EXP_THRESHOLD)),
        || {
            let t1 = T0.exp_m(fx);
            let th = t1 * (t1 * 2.0 + 1.0);
            let dt1 = -T0 / lt1 * t1 * dlt1_dVb;
            [th, (t1 * 4.0 + 1.0) * dt1]
        },
        || {
            let t1 = k(MIN_EXP);
            [t1 * (t1 * 2.0 + 1.0), zero]
        },
    );
    let thetavth = p.dvt0 * Theta0;
    let Delt_vth = thetavth * V0;
    let dDelt_vth_dVb = p.dvt0 * dTheta0_dVb * V0;

    let T0 = p.nd1w / ltw;
    let [T2, dT2_dVb] = br(
        T0.gt(k(-EXP_THRESHOLD)),
        || {
            let t1 = T0.exp_m(fx);
            let t2 = t1 * (t1 * 2.0 + 1.0);
            let dt1 = -T0 / ltw * t1 * dltw_dVb;
            [t2, (t1 * 4.0 + 1.0) * dt1]
        },
        || {
            let t1 = k(MIN_EXP);
            [t1 * (t1 * 2.0 + 1.0), zero]
        },
    );
    let T0 = p.dvt0w * T2;
    let T2 = T0 * V0;
    let dT2_dVb = p.dvt0w * dT2_dVb * V0;

    let TempRatio = p.temp_ratio;
    let T1 = p.nlx_term + (p.kt1_l + p.kt2 * Vbseff) * TempRatio;
    let tmp2 = p.k3_fac;
    let T3 = p.eta0 + p.etab * Vbseff;
    let [T3, T4] = br(
        T3.lt(k(1.0e-4)),
        || {
            let t9 = (T3 * 2.0e4).rsub(3.0).rdiv(1.0);
            [T3.rsub(2.0e-4) * t9, t9 * t9]
        },
        || [T3, one],
    );
    let dDIBL_Sft_dVd = T3 * p.theta0vb0;
    // Vth and dVth/dVb up to their Vds terms (the same left-to-right sums as the kernel's)
    let vth_p = p.vth_a + p.k1ox * sqrtPhis - p.k2ox * Vbseff - Delt_vth - T2
        + (p.k3 + p.k3b * Vbseff) * tmp2
        + T1;
    let dvth_dvb_p = p.k1ox * dsqrtPhis_dVb - p.k2ox - dDelt_vth_dVb - dT2_dVb + p.k3b * tmp2;

    // ---- n (Vbs part)
    let n_tmp2 = p.nfe / Xdep;
    let dn_p = -n_tmp2 / Xdep * dXdep_dVb;

    // ---- effective channel geometry (Vbs part)
    let t9w = sqrtPhis - p.sqrt_phi;
    let dweff_dvb = p.dwb * -2.0 * dsqrtPhis_dVb;

    // ---- Abulk (Vbs part)
    let T1 = p.k1ox * 0.5 / sqrtPhis;
    let dT1_dVb = -T1 / sqrtPhis * dsqrtPhis_dVb;
    let T9 = (p.xj * Xdep).sqrt();
    let tmp1 = p.leff + T9 * 2.0;
    let T5 = p.leff / tmp1;
    let tmp2 = p.a0 * T5;
    let tmp4 = p.b0_term;
    let T2 = tmp2 + tmp4;
    let dT2_dVb = -T9 / tmp1 / Xdep * dXdep_dVb;
    let T6 = T5 * T5;
    let T7 = T5 * T6;
    let Abulk0 = T1 * T2 + 1.0;
    let dAbulk0_dVb = T1 * tmp2 * dT2_dVb + T2 * dT1_dVb;
    let T8 = p.ags * p.a0 * T7;
    let a_dvg = -T1 * T8;
    let a_w = dT1_dVb + T1 * 3.0 * dT2_dVb;
    let (abulk0_raw, dabulk0_raw) = (Abulk0, dAbulk0_dVb);
    let [Abulk0, dAbulk0_dVb] = br(
        Abulk0.lt(k(0.1)),
        || {
            let t9 = (Abulk0 * 20.0).rsub(3.0).rdiv(1.0);
            [Abulk0.rsub(0.2) * t9, dAbulk0_dVb * (t9 * t9)]
        },
        || [Abulk0, dAbulk0_dVb],
    );
    let T2 = p.keta * Vbseff;
    let [T0, dT0_dVb] = br(
        T2.ge(k(-0.9)),
        || {
            let t0 = (T2 + 1.0).rdiv(1.0);
            [t0, -p.keta * t0 * t0]
        },
        || {
            let t1 = (T2 + 0.8).rdiv(1.0);
            [(T2 * 20.0 + 17.0) * t1, -p.keta * t1 * t1]
        },
    );
    VbBlock {
        vbseff: Vbseff,
        dvbseff_dvb: dVbseff_dVb,
        phis: Phis,
        dphis_dvb: dPhis_dVb,
        sqrt_phis: sqrtPhis,
        dsqrt_phis_dvb: dsqrtPhis_dVb,
        theta0: Theta0,
        dtheta0_dvb: dTheta0_dVb,
        vth_p,
        dvth_dvb_p,
        t4: T4,
        ddibl_dvd: dDIBL_Sft_dVd,
        n_tmp2,
        dn_p,
        t9w,
        dweff_dvb,
        a_t8: T8,
        a_dvg,
        a_w,
        abulk0_raw,
        dabulk0_raw,
        keta_t0: T0,
        keta_dt0: dT0_dVb,
        dabulk0_dvb: dAbulk0_dVb * T0 + Abulk0 * dT0_dVb,
        abulk0: Abulk0 * T0,
    }
}

/// [`VbBlock`] of `Vbs`: the S1 values when every lane's Vbs is a zero (+0 or -0, told apart by
/// the sign of `1 / Vbs`), else [`vb_block`].
#[inline(always)]
fn vb_of<T: Real>(p: &CoreP<T>, Vbs: T, fx: bool) -> VbBlock<T> {
    let zero = T::c(0.0);
    if Vbs.eq(zero).all() {
        let neg = Vbs.rdiv(1.0).lt(zero);
        return if !neg.any() {
            p.vb0
        } else if neg.all() {
            p.vbm
        } else {
            VbBlock::sel(neg, &p.vbm, &p.vb0)
        };
    }
    vb_block(p, Vbs, fx)
}

/// The kernel. `charges`: compute charges and capacitances (every phase except the DC OP).
#[inline(always)]
pub fn eval<T: Real>(
    p: &CoreP<T>,
    f: Flags,
    gmin: f64,
    charges: bool,
    vbs: T,
    vgs: T,
    vds: T,
) -> CoreOut<T>
where
    T::M: FromBool,
{
    let k = |x: f64| T::c(x);
    let zero = k(0.0);
    let one = k(1.0);
    let vbd = vbs - vds;
    let vgd = vgs - vds;

    let fx = f.fastexp;
    let mut o = CoreOut::<T>::default();

    // ---- source/drain junction diodes (real frame)
    let [cbs, gbs] = junction(p.src_sat, p.ijth, p.vjsm, p.is_evjsm, p.nvtm, gmin, fx, vbs);
    let [cbd, gbd] = junction(p.drn_sat, p.ijth, p.vjdm, p.is_evjdm, p.nvtm, gmin, fx, vbd);
    o.cbs = cbs;
    o.gbs = gbs;
    o.cbd = cbd;
    o.gbd = gbd;

    // ---- mode
    let fwd = vds.ge(zero);
    o.mode = T::sel(fwd, one, -one);
    let Vds = T::sel(fwd, vds, -vds);
    let Vgs = T::sel(fwd, vgs, vgd);
    let Vbs = T::sel(fwd, vbs, vbd);

    // ---- Vbs-only quantities ([`VbBlock`]; precomputed for Vbs = +-0)
    let b = vb_of(p, Vbs, fx);
    let (Vbseff, dVbseff_dVb) = (b.vbseff, b.dvbseff_dvb);
    let (Phis, dPhis_dVb) = (b.phis, b.dphis_dvb);
    let (sqrtPhis, dsqrtPhis_dVb) = (b.sqrt_phis, b.dsqrt_phis_dvb);
    let (Theta0, dTheta0_dVb) = (b.theta0, b.dtheta0_dvb);
    let Leff = p.leff;
    let Vtm = p.vtm;

    // ---- Vth
    let dDIBL_Sft_dVd = b.ddibl_dvd;
    let DIBL_Sft = dDIBL_Sft_dVd * Vds;
    let Vth = b.vth_p - DIBL_Sft;
    o.von = Vth;
    let dVth_dVb = b.dvth_dvb_p - p.etab * Vds * p.theta0vb0 * b.t4 + p.kt2 * p.temp_ratio;
    let dVth_dVd = -dDIBL_Sft_dVd;

    // ---- n
    let tmp2 = b.n_tmp2;
    let tmp3 = p.cdsc + p.cdscb * Vbseff + p.cdscd * Vds;
    let tmp4 = (tmp2 + tmp3 * Theta0 + p.cit) / p.cox;
    let [n, dn_dVb, dn_dVd] = br(
        tmp4.ge(k(-0.5)),
        || {
            [
                tmp4 + 1.0,
                (b.dn_p + tmp3 * dTheta0_dVb + p.cdscb * Theta0) / p.cox,
                p.cdscd * Theta0 / p.cox,
            ]
        },
        || {
            let t0 = (tmp4 * 8.0 + 3.0).rdiv(1.0);
            let n = (tmp4 * 3.0 + 1.0) * t0;
            let t0 = t0 * t0;
            [
                n,
                (b.dn_p + tmp3 * dTheta0_dVb + p.cdscb * Theta0) / p.cox * t0,
                p.cdscd * Theta0 / p.cox * t0,
            ]
        },
    );

    // ---- poly gate depletion
    let T0 = p.vfb_phi;
    let [Vgs_eff, dVgs_eff_dVg] = br(
        p.ngate.gt(k(1.0e18)) & p.ngate.lt(k(1.0e25)) & Vgs.gt(T0),
        || {
            let t1 = p.poly_t1;
            let t4 = ((Vgs - T0) * 2.0 / t1 + 1.0).sqrt();
            let t2 = t1 * (t4 - 1.0);
            let t3 = t2 * 0.5 * t2 / t1;
            let t7 = t3.rsub(1.12) - 0.05;
            let t6 = (t7 * t7 + 0.224).sqrt();
            let t5 = ((t7 + t6) * 0.5).rsub(1.12);
            [
                Vgs - t5,
                ((t4.rdiv(0.5)).rsub(0.5) * (t7 / t6 + 1.0)).rsub(1.0),
            ]
        },
        || [Vgs, one],
    );
    let Vgst = Vgs_eff - Vth;

    // ---- Vgsteff
    let T10 = n * 2.0 * Vtm;
    let VgstNVt = Vgst / T10;
    let ExpArg = (p.voff * 2.0 - Vgst) / T10;
    let [Vgsteff, dVgsteff_dVg, dVgsteff_dVd, dVgsteff_dVb] = br(
        VgstNVt.gt(k(EXP_THRESHOLD)),
        || [Vgst, dVgs_eff_dVg, -dVth_dVd, -dVth_dVb],
        || {
            br(
                ExpArg.gt(k(EXP_THRESHOLD)),
                || {
                    let t0 = (Vgst - p.voff) / (n * Vtm);
                    let e = t0.exp_m(fx);
                    let v = p.vgsteff_sub * e;
                    let dg = v / (n * Vtm);
                    [
                        v,
                        dg * dVgs_eff_dVg,
                        -dg * (dVth_dVd + t0 * Vtm * dn_dVd),
                        -dg * (dVth_dVb + t0 * Vtm * dn_dVb),
                    ]
                },
                || {
                    let e = VgstNVt.exp_m(fx);
                    let t1 = T10 * (e + 1.0).log_m(fx);
                    let dt1_dvg = e / (e + 1.0);
                    let dt1_dvb = -dt1_dvg * (dVth_dVb + Vgst / n * dn_dVb) + t1 / n * dn_dVb;
                    let dt1_dvd = -dt1_dvg * (dVth_dVd + Vgst / n * dn_dVd) + t1 / n * dn_dVd;
                    let dt2_dvg = p.dt2_fac * ExpArg.exp_m(fx);
                    let t2 = (T10 * dt2_dvg).rsub(1.0);
                    let dt2_dvd = -dt2_dvg * (dVth_dVd - Vtm * 2.0 * ExpArg * dn_dVd)
                        + (t2 - 1.0) / n * dn_dVd;
                    let dt2_dvb = -dt2_dvg * (dVth_dVb - Vtm * 2.0 * ExpArg * dn_dVb)
                        + (t2 - 1.0) / n * dn_dVb;
                    let v = t1 / t2;
                    let t3 = t2 * t2;
                    [
                        v,
                        (t2 * dt1_dvg - t1 * dt2_dvg) / t3 * dVgs_eff_dVg,
                        (t2 * dt1_dvd - t1 * dt2_dvd) / t3,
                        (t2 * dt1_dvb - t1 * dt2_dvb) / t3,
                    ]
                },
            )
        },
    );

    // ---- effective channel geometry
    let T9 = b.t9w;
    let Weff = p.weff - (p.dwg * Vgsteff + p.dwb * T9) * 2.0;
    let dWeff_dVg = p.dwg * -2.0;
    let dWeff_dVb = b.dweff_dvb;
    let [Weff, dWeff_dVg, dWeff_dVb] = br(
        Weff.lt(k(2.0e-8)),
        || {
            let t0 = (Weff * 2.0).rsub(6.0e-8).rdiv(1.0);
            let w = Weff.rsub(4.0e-8) * 2.0e-8 * t0;
            let t0 = t0 * t0 * 4.0e-16;
            [w, dWeff_dVg * t0, dWeff_dVb * t0]
        },
        || [Weff, dWeff_dVg, dWeff_dVb],
    );
    let T0 = p.prwg * Vgsteff + p.prwb * T9;
    let [Rds, dRds_dVg, dRds_dVb] = br(
        T0.ge(k(-0.9)),
        || {
            [
                p.rds0 * (T0 + 1.0),
                p.rds0 * p.prwg,
                p.rds0 * p.prwb * dsqrtPhis_dVb,
            ]
        },
        || {
            let t1 = (T0 * 20.0 + 17.0).rdiv(1.0);
            let r = p.rds0 * (T0 + 0.8) * t1;
            let t1 = t1 * t1;
            [
                r,
                p.rds0 * p.prwg * t1,
                p.rds0 * p.prwb * dsqrtPhis_dVb * t1,
            ]
        },
    );

    // ---- Abulk
    let T8 = b.a_t8;
    let dAbulk_dVg = b.a_dvg;
    let Abulk = b.abulk0_raw + dAbulk_dVg * Vgsteff;
    let dAbulk_dVb = b.dabulk0_raw - T8 * Vgsteff * b.a_w;
    let [Abulk, dAbulk_dVb, dAbulk_dVg] = br(
        Abulk.lt(k(0.1)),
        || {
            let t9 = (Abulk * 20.0).rsub(3.0).rdiv(1.0);
            let t10 = t9 * t9;
            [Abulk.rsub(0.2) * t9, dAbulk_dVb * t10, dAbulk_dVg * t10]
        },
        || [Abulk, dAbulk_dVb, dAbulk_dVg],
    );
    let (T0, dT0_dVb) = (b.keta_t0, b.keta_dt0);
    let dAbulk_dVg = dAbulk_dVg * T0;
    let dAbulk_dVb = dAbulk_dVb * T0 + Abulk * dT0_dVb;
    let (Abulk0, dAbulk0_dVb) = (b.abulk0, b.dabulk0_dvb);
    let Abulk = Abulk * T0;

    // ---- mobility
    let (T5, dDenomi_dVg, dDenomi_dVd, dDenomi_dVb) = match f.mobmod {
        1 => {
            let t0 = Vgsteff + Vth + Vth;
            let t2 = p.ua + p.uc * Vbseff;
            let t3 = t0 / p.tox;
            let t5 = t3 * (t2 + p.ub * t3);
            let dg = (t2 + p.ub * 2.0 * t3) / p.tox;
            (t5, dg, dg * 2.0 * dVth_dVd, dg * 2.0 * dVth_dVb + p.uc * t3)
        }
        2 => {
            let t5 = Vgsteff / p.tox * (p.ua + p.uc * Vbseff + p.ub * Vgsteff / p.tox);
            let dg = (p.ua + p.uc * Vbseff + p.ub * 2.0 * Vgsteff / p.tox) / p.tox;
            (t5, dg, zero, Vgsteff * p.uc / p.tox)
        }
        _ => {
            let t0 = Vgsteff + Vth + Vth;
            let t2 = p.uc * Vbseff + 1.0;
            let t3 = t0 / p.tox;
            let t4 = t3 * (p.ua + p.ub * t3);
            let t5 = t4 * t2;
            let dg = (p.ua + p.ub * 2.0 * t3) * t2 / p.tox;
            (t5, dg, dg * 2.0 * dVth_dVd, dg * 2.0 * dVth_dVb + p.uc * t4)
        }
    };
    let [Denomi, dDenomi_dVg, dDenomi_dVd, dDenomi_dVb] = br(
        T5.ge(k(-0.8)),
        || [T5 + 1.0, dDenomi_dVg, dDenomi_dVd, dDenomi_dVb],
        || {
            let t9 = (T5 * 10.0 + 7.0).rdiv(1.0);
            let d = (T5 + 0.6) * t9;
            let t9 = t9 * t9;
            [d, dDenomi_dVg * t9, dDenomi_dVd * t9, dDenomi_dVb * t9]
        },
    );
    let ueff = p.u0temp / Denomi;
    let T9 = -ueff / Denomi;
    let dueff_dVg = T9 * dDenomi_dVg;
    let dueff_dVd = T9 * dDenomi_dVd;
    let dueff_dVb = T9 * dDenomi_dVb;

    // ---- Vdsat
    let WVCox = Weff * p.vsattemp * p.cox;
    let WVCoxRds = WVCox * Rds;
    let Esat = p.vsattemp * 2.0 / ueff;
    let EsatL = Esat * Leff;
    let T0 = -EsatL / ueff;
    let dEsatL_dVg = T0 * dueff_dVg;
    let dEsatL_dVd = T0 * dueff_dVd;
    let dEsatL_dVb = T0 * dueff_dVb;
    let a1 = p.a1;
    let [Lambda, dLambda_dVg] = br(
        a1.eq(zero),
        || [p.a2, zero],
        || {
            br(
                a1.gt(zero),
                || {
                    let t0 = p.a2.rsub(1.0);
                    let t1 = t0 - p.a1 * Vgsteff - 0.0001;
                    let t2 = (t1 * t1 + t0 * 0.0004).sqrt();
                    [p.a2 + t0 - (t1 + t2) * 0.5, p.a1 * 0.5 * (t1 / t2 + 1.0)]
                },
                || {
                    let t1 = p.a2 + p.a1 * Vgsteff - 0.0001;
                    let t2 = (t1 * t1 + p.a2 * 0.0004).sqrt();
                    [(t1 + t2) * 0.5, p.a1 * 0.5 * (t1 / t2 + 1.0)]
                },
            )
        },
    );
    let Vgst2Vtm = Vgsteff + Vtm * 2.0;
    let [tmp2, tmp3] = br(
        Rds.gt(zero),
        || {
            [
                dRds_dVg / Rds + dWeff_dVg / Weff,
                dRds_dVb / Rds + dWeff_dVb / Weff,
            ]
        },
        || [dWeff_dVg / Weff, dWeff_dVb / Weff],
    );
    let [tmp1, Vdsat, dVdsat_dVg, dVdsat_dVd, dVdsat_dVb] = br(
        Rds.eq(zero) & Lambda.eq(one),
        || {
            let t0 = (Abulk * EsatL + Vgst2Vtm).rdiv(1.0);
            let t1 = t0 * t0;
            let t2 = Vgst2Vtm * t0;
            let t3 = EsatL * Vgst2Vtm;
            let vdsat = t3 * t0;
            let dt0_dvg = -(Abulk * dEsatL_dVg + EsatL * dAbulk_dVg + 1.0) * t1;
            let dt0_dvd = -(Abulk * dEsatL_dVd) * t1;
            let dt0_dvb = -(Abulk * dEsatL_dVb + dAbulk_dVb * EsatL) * t1;
            [
                zero,
                vdsat,
                t3 * dt0_dvg + t2 * dEsatL_dVg + EsatL * t0,
                t3 * dt0_dvd + t2 * dEsatL_dVd,
                t3 * dt0_dvb + t2 * dEsatL_dVb,
            ]
        },
        || {
            let tmp1 = dLambda_dVg / (Lambda * Lambda);
            let t9 = Abulk * WVCoxRds;
            let t8 = Abulk * t9;
            let t7 = Vgst2Vtm * t9;
            let t6 = Vgst2Vtm * WVCoxRds;
            let il = Lambda.rdiv(1.0);
            let t0 = Abulk * 2.0 * (t9 - 1.0 + il);
            let dt0_dvg = (t8 * tmp2 - Abulk * tmp1 + (t9 * 2.0 + il - 1.0) * dAbulk_dVg) * 2.0;
            let dt0_dvb =
                (t8 * (Abulk.rdiv(2.0) * dAbulk_dVb + tmp3) + (il - 1.0) * dAbulk_dVb) * 2.0;
            // dT0_dVd = 0
            let il2 = Lambda.rdiv(2.0);
            let t1 = Vgst2Vtm * (il2 - 1.0) + Abulk * EsatL + t7 * 3.0;
            let dt1_dvg = (il2 - 1.0) - Vgst2Vtm * 2.0 * tmp1
                + Abulk * dEsatL_dVg
                + EsatL * dAbulk_dVg
                + (t9 + t7 * tmp2 + t6 * dAbulk_dVg) * 3.0;
            let dt1_dvb =
                Abulk * dEsatL_dVb + EsatL * dAbulk_dVb + (t6 * dAbulk_dVb + t7 * tmp3) * 3.0;
            let dt1_dvd = Abulk * dEsatL_dVd;
            let t2 = Vgst2Vtm * (EsatL + t6 * 2.0);
            let dt2_dvg = EsatL + Vgst2Vtm * dEsatL_dVg + t6 * (Vgst2Vtm * 2.0 * tmp2 + 4.0);
            let dt2_dvb = Vgst2Vtm * (dEsatL_dVb + t6 * 2.0 * tmp3);
            let dt2_dvd = Vgst2Vtm * dEsatL_dVd;
            let t3 = (t1 * t1 - t0 * 2.0 * t2).sqrt();
            let vdsat = (t1 - t3) / t0;
            [
                tmp1,
                vdsat,
                (dt1_dvg - (t1 * dt1_dvg - dt0_dvg * t2 - t0 * dt2_dvg) / t3 - vdsat * dt0_dvg)
                    / t0,
                (dt1_dvd - (t1 * dt1_dvd - t0 * dt2_dvd) / t3) / t0,
                (dt1_dvb - (t1 * dt1_dvb - dt0_dvb * t2 - t0 * dt2_dvb) / t3 - vdsat * dt0_dvb)
                    / t0,
            ]
        },
    );
    o.vdsat = Vdsat;

    // ---- Vdseff
    let T1 = Vdsat - Vds - p.delta;
    let dT1_dVg = dVdsat_dVg;
    let dT1_dVd = dVdsat_dVd - 1.0;
    let dT1_dVb = dVdsat_dVb;
    let T2 = (T1 * T1 + p.delta * 4.0 * Vdsat).sqrt();
    let T0 = T1 / T2;
    let T3 = p.delta * 2.0 / T2;
    let dT2_dVg = T0 * dT1_dVg + T3 * dVdsat_dVg;
    let dT2_dVd = T0 * dT1_dVd + T3 * dVdsat_dVd;
    let dT2_dVb = T0 * dT1_dVb + T3 * dVdsat_dVb;
    let Vdseff = Vdsat - (T1 + T2) * 0.5;
    let dVdseff_dVg = dVdsat_dVg - (dT1_dVg + dT2_dVg) * 0.5;
    let dVdseff_dVd = dVdsat_dVd - (dT1_dVd + dT2_dVd) * 0.5;
    let dVdseff_dVb = dVdsat_dVb - (dT1_dVb + dT2_dVb) * 0.5;
    // v3.2.2+: no Vdseff at Vds = 0
    let vz = Vds.eq(zero);
    let Vdseff = T::sel(vz, zero, Vdseff);
    let dVdseff_dVg = T::sel(vz, zero, dVdseff_dVg);
    let dVdseff_dVb = T::sel(vz, zero, dVdseff_dVb);

    // ---- VAsat
    let tmp4 = (Abulk * 0.5 * Vdsat / Vgst2Vtm).rsub(1.0);
    let T9 = WVCoxRds * Vgsteff;
    let T8 = T9 / Vgst2Vtm;
    let T0 = EsatL + Vdsat + T9 * 2.0 * tmp4;
    let T7 = WVCoxRds * 2.0 * tmp4;
    let dT0_dVg = dEsatL_dVg + dVdsat_dVg + T7 * (tmp2 * Vgsteff + 1.0)
        - T8 * (Abulk * dVdsat_dVg - Abulk * Vdsat / Vgst2Vtm + Vdsat * dAbulk_dVg);
    let dT0_dVb = dEsatL_dVb + dVdsat_dVb + T7 * tmp3 * Vgsteff
        - T8 * (dAbulk_dVb * Vdsat + Abulk * dVdsat_dVb);
    let dT0_dVd = dEsatL_dVd + dVdsat_dVd - T8 * Abulk * dVdsat_dVd;
    let T9 = WVCoxRds * Abulk;
    let T1 = Lambda.rdiv(2.0) - 1.0 + T9;
    let dT1_dVg = tmp1 * -2.0 + WVCoxRds * (Abulk * tmp2 + dAbulk_dVg);
    let dT1_dVb = dAbulk_dVb * WVCoxRds + T9 * tmp3;
    let Vasat = T0 / T1;
    let dVasat_dVg = (dT0_dVg - Vasat * dT1_dVg) / T1;
    let dVasat_dVb = (dT0_dVb - Vasat * dT1_dVb) / T1;
    let dVasat_dVd = dT0_dVd / T1;
    let Vdseff = T::sel(Vdseff.gt(Vds), Vds, Vdseff);
    let diffVds = Vds - Vdseff;

    // ---- VACLM
    let [VACLM, dVACLM_dVg, dVACLM_dVb, dVACLM_dVd] = br(
        p.pclm.gt(zero) & diffVds.gt(k(1.0e-10)),
        || {
            let t0 = (p.pclm * Abulk * p.litl).rdiv(1.0);
            let dt0_dvb = -t0 / Abulk * dAbulk_dVb;
            let dt0_dvg = -t0 / Abulk * dAbulk_dVg;
            let t2 = Vgsteff / EsatL;
            let t1 = Leff * (Abulk + t2);
            let dt1_dvg = Leff * ((t2 * dEsatL_dVg).rsub(1.0) / EsatL + dAbulk_dVg);
            let dt1_dvb = Leff * (dAbulk_dVb - t2 * dEsatL_dVb / EsatL);
            let dt1_dvd = -t2 * dEsatL_dVd / Esat;
            let t9 = t0 * t1;
            [
                t9 * diffVds,
                t0 * dt1_dvg * diffVds - t9 * dVdseff_dVg + t1 * diffVds * dt0_dvg,
                (dt0_dvb * t1 + t0 * dt1_dvb) * diffVds - t9 * dVdseff_dVb,
                t0 * dt1_dvd * diffVds + t9 * dVdseff_dVd.rsub(1.0),
            ]
        },
        || [k(MAX_EXP), zero, zero, zero],
    );

    // ---- VADIBL
    let [VADIBL, dVADIBL_dVg, dVADIBL_dVb, dVADIBL_dVd] = br(
        p.theta_rout.gt(zero),
        || {
            let t8 = Abulk * Vdsat;
            let t0 = Vgst2Vtm * t8;
            let dt0_dvg = Vgst2Vtm * Abulk * dVdsat_dVg + t8 + Vgst2Vtm * Vdsat * dAbulk_dVg;
            let dt0_dvb = Vgst2Vtm * (dAbulk_dVb * Vdsat + Abulk * dVdsat_dVb);
            let dt0_dvd = Vgst2Vtm * Abulk * dVdsat_dVd;
            let t1 = Vgst2Vtm + t8;
            let dt1_dvg = Abulk * dVdsat_dVg + 1.0 + Vdsat * dAbulk_dVg;
            let dt1_dvb = Abulk * dVdsat_dVb + dAbulk_dVb * Vdsat;
            let dt1_dvd = Abulk * dVdsat_dVd;
            let t9 = t1 * t1;
            let t2 = p.theta_rout;
            let va = (Vgst2Vtm - t0 / t1) / t2;
            let dg = ((dt0_dvg / t1).rsub(1.0) + t0 * dt1_dvg / t9) / t2;
            let db = (-dt0_dvb / t1 + t0 * dt1_dvb / t9) / t2;
            let dd = (-dt0_dvd / t1 + t0 * dt1_dvd / t9) / t2;
            let t7 = p.pdiblb * Vbseff;
            br(
                t7.ge(k(-0.9)),
                || {
                    let t3 = (t7 + 1.0).rdiv(1.0);
                    let va = va * t3;
                    [va, dg * t3, (db - va * p.pdiblb) * t3, dd * t3]
                },
                || {
                    let t4 = (t7 + 0.8).rdiv(1.0);
                    let t3 = (t7 * 20.0 + 17.0) * t4;
                    [va * t3, dg * t3, db * t3 - va * p.pdiblb * t4 * t4, dd * t3]
                },
            )
        },
        || [k(MAX_EXP), zero, zero, zero],
    );

    // ---- VA
    let T8 = p.pvag / EsatL;
    let T9 = T8 * Vgsteff;
    let [T0, dT0_dVg, dT0_dVb, dT0_dVd] = br(
        T9.gt(k(-0.9)),
        || {
            [
                T9 + 1.0,
                T8 * (Vgsteff * dEsatL_dVg / EsatL).rsub(1.0),
                -T9 * dEsatL_dVb / EsatL,
                -T9 * dEsatL_dVd / EsatL,
            ]
        },
        || {
            let t1 = (T9 * 20.0 + 17.0).rdiv(1.0);
            let t0 = (T9 + 0.8) * t1;
            let t1 = t1 * t1;
            let dg = T8 * (Vgsteff * dEsatL_dVg / EsatL).rsub(1.0) * t1;
            let t9 = T9 * (t1 / EsatL);
            [t0, dg, -t9 * dEsatL_dVb, -t9 * dEsatL_dVd]
        },
    );
    let tmp1 = VACLM * VACLM;
    let tmp2 = VADIBL * VADIBL;
    let tmp3 = VACLM + VADIBL;
    let T1 = VACLM * VADIBL / tmp3;
    let tmp3 = tmp3 * tmp3;
    let dT1_dVg = (tmp1 * dVADIBL_dVg + tmp2 * dVACLM_dVg) / tmp3;
    let dT1_dVd = (tmp1 * dVADIBL_dVd + tmp2 * dVACLM_dVd) / tmp3;
    let dT1_dVb = (tmp1 * dVADIBL_dVb + tmp2 * dVACLM_dVb) / tmp3;
    let Va = Vasat + T0 * T1;
    let dVa_dVg = dVasat_dVg + T1 * dT0_dVg + T0 * dT1_dVg;
    let dVa_dVd = dVasat_dVd + T1 * dT0_dVd + T0 * dT1_dVd;
    let dVa_dVb = dVasat_dVb + T1 * dT0_dVb + T0 * dT1_dVb;

    // ---- VASCBE
    let [VASCBE, dVASCBE_dVg, dVASCBE_dVd, dVASCBE_dVb] = br(
        p.pscbe2.gt(zero),
        || {
            br(
                diffVds.gt(p.scbe_thr),
                || {
                    let t0 = p.pscbe1 * p.litl / diffVds;
                    let v = Leff * t0.exp_m(fx) / p.pscbe2;
                    let t1 = t0 * v / diffVds;
                    [
                        v,
                        t1 * dVdseff_dVg,
                        -t1 * dVdseff_dVd.rsub(1.0),
                        t1 * dVdseff_dVb,
                    ]
                },
                || [Leff * MAX_EXP / p.pscbe2, zero, zero, zero],
            )
        },
        || [k(MAX_EXP), zero, zero, zero],
    );

    // ---- Ids
    let CoxWovL = p.cox * Weff / Leff;
    let beta = ueff * CoxWovL;
    let dbeta_dVg = CoxWovL * dueff_dVg + beta * dWeff_dVg / Weff;
    let dbeta_dVd = CoxWovL * dueff_dVd;
    let dbeta_dVb = CoxWovL * dueff_dVb + beta * dWeff_dVb / Weff;
    let T0 = (Abulk * 0.5 * Vdseff / Vgst2Vtm).rsub(1.0);
    let dT0_dVg =
        (Abulk * dVdseff_dVg - Abulk * Vdseff / Vgst2Vtm + Vdseff * dAbulk_dVg) * -0.5 / Vgst2Vtm;
    let dT0_dVd = Abulk * -0.5 * dVdseff_dVd / Vgst2Vtm;
    let dT0_dVb = (Abulk * dVdseff_dVb + dAbulk_dVb * Vdseff) * -0.5 / Vgst2Vtm;
    let fgche1 = Vgsteff * T0;
    let dfgche1_dVg = Vgsteff * dT0_dVg + T0;
    let dfgche1_dVd = Vgsteff * dT0_dVd;
    let dfgche1_dVb = Vgsteff * dT0_dVb;
    let T9 = Vdseff / EsatL;
    let fgche2 = T9 + 1.0;
    let dfgche2_dVg = (dVdseff_dVg - T9 * dEsatL_dVg) / EsatL;
    let dfgche2_dVd = (dVdseff_dVd - T9 * dEsatL_dVd) / EsatL;
    let dfgche2_dVb = (dVdseff_dVb - T9 * dEsatL_dVb) / EsatL;
    let gche = beta * fgche1 / fgche2;
    let dgche_dVg = (beta * dfgche1_dVg + fgche1 * dbeta_dVg - gche * dfgche2_dVg) / fgche2;
    let dgche_dVd = (beta * dfgche1_dVd + fgche1 * dbeta_dVd - gche * dfgche2_dVd) / fgche2;
    let dgche_dVb = (beta * dfgche1_dVb + fgche1 * dbeta_dVb - gche * dfgche2_dVb) / fgche2;
    let T0 = gche * Rds + 1.0;
    let T9 = Vdseff / T0;
    let Idl = gche * T9;
    let dIdl_dVg = (gche * dVdseff_dVg + T9 * dgche_dVg) / T0 - Idl * gche / T0 * dRds_dVg;
    let dIdl_dVd = (gche * dVdseff_dVd + T9 * dgche_dVd) / T0;
    let dIdl_dVb = (gche * dVdseff_dVb + T9 * dgche_dVb - Idl * dRds_dVb * gche) / T0;
    let T9 = diffVds / Va;
    let T0 = T9 + 1.0;
    let Idsa = Idl * T0;
    let dIdsa_dVg = T0 * dIdl_dVg - Idl * (dVdseff_dVg + T9 * dVa_dVg) / Va;
    let dIdsa_dVd = T0 * dIdl_dVd + Idl * (dVdseff_dVd.rsub(1.0) - T9 * dVa_dVd) / Va;
    let dIdsa_dVb = T0 * dIdl_dVb - Idl * (dVdseff_dVb + T9 * dVa_dVb) / Va;
    let T9 = diffVds / VASCBE;
    let T0 = T9 + 1.0;
    let Ids = Idsa * T0;
    let Gm = T0 * dIdsa_dVg - Idsa * (dVdseff_dVg + T9 * dVASCBE_dVg) / VASCBE;
    let Gds = T0 * dIdsa_dVd + Idsa * (dVdseff_dVd.rsub(1.0) - T9 * dVASCBE_dVd) / VASCBE;
    let Gmb = T0 * dIdsa_dVb - Idsa * (dVdseff_dVb + T9 * dVASCBE_dVb) / VASCBE;
    let Gds = Gds + Gm * dVgsteff_dVd;
    let Gmb = Gmb + Gm * dVgsteff_dVb;
    let Gm = Gm * dVgsteff_dVg;
    let Gmb = Gmb * dVbseff_dVb;

    // ---- substrate current
    let tmp = p.alpha;
    let [Isub, Gbg, Gbd, Gbb] = br(
        tmp.le(zero) | p.beta0.le(zero),
        || [zero, zero, zero, zero],
        || {
            let t2 = tmp / Leff;
            let [t1, dt1_dvg, dt1_dvd, dt1_dvb] = br(
                diffVds.gt(p.beta0 / EXP_THRESHOLD),
                || {
                    let t0 = -p.beta0 / diffVds;
                    let t1 = t2 * diffVds * t0.exp_m(fx);
                    let t3 = t1 / diffVds * (t0 - 1.0);
                    [
                        t1,
                        t3 * dVdseff_dVg,
                        t3 * (dVdseff_dVd - 1.0),
                        t3 * dVdseff_dVb,
                    ]
                },
                || {
                    let t3 = t2 * MIN_EXP;
                    [
                        t3 * diffVds,
                        -t3 * dVdseff_dVg,
                        t3 * dVdseff_dVd.rsub(1.0),
                        -t3 * dVdseff_dVb,
                    ]
                },
            );
            let isub = t1 * Idsa;
            let gbg = t1 * dIdsa_dVg + Idsa * dt1_dvg;
            let gbd = t1 * dIdsa_dVd + Idsa * dt1_dvd;
            let gbb = t1 * dIdsa_dVb + Idsa * dt1_dvb;
            let gbd = gbd + gbg * dVgsteff_dVd;
            let gbb = gbb + gbg * dVgsteff_dVb;
            let gbg = gbg * dVgsteff_dVg;
            let gbb = gbb * dVbseff_dVb;
            [isub, gbg, gbd, gbb]
        },
    );
    o.cdrain = Ids;
    o.gds = Gds;
    o.gm = Gm;
    o.gmbs = Gmb;
    o.gbbs = Gbb;
    o.gbgs = Gbg;
    o.gbds = Gbd;
    o.csub = Isub;

    if !charges {
        return o;
    }

    // ---- intrinsic charges (capMod 0..3)
    let CoxWL = p.cox_wl;
    if f.capmod == 0 {
        capmod0(
            p,
            f,
            &mut o,
            Vbseff,
            Vbs,
            Phis,
            dPhis_dVb,
            sqrtPhis,
            dsqrtPhis_dVb,
            Vgs_eff,
            dVgs_eff_dVg,
            Vds,
            Abulk0,
            dAbulk0_dVb,
            CoxWL,
        );
    } else {
        let [VbseffCV, dVbseffCV_dVb] = br(
            Vbseff.lt(zero),
            || [Vbseff, one],
            || [p.phi - Phis, -dPhis_dVb],
        );
        // VgsteffCV with noff and voffcv
        let noff = n * p.noff;
        let dnoff_dVd = p.noff * dn_dVd;
        let dnoff_dVb = p.noff * dn_dVb;
        let T0 = Vtm * noff;
        let voffcv = p.voffcv;
        let VgstNVt = (Vgst - voffcv) / T0;
        let [Vgsteff, dVgsteff_dVg, dVgsteff_dVd, dVgsteff_dVb] = br(
            VgstNVt.gt(k(EXP_THRESHOLD)),
            || [Vgst - voffcv, dVgs_eff_dVg, -dVth_dVd, -dVth_dVb],
            || {
                br(
                    VgstNVt.lt(k(-EXP_THRESHOLD)),
                    || {
                        let v = T0 * (k(MIN_EXP) + 1.0).log();
                        let dd = v / noff;
                        [v, zero, dd * dnoff_dVd, dd * dnoff_dVb]
                    },
                    || {
                        let e = VgstNVt.exp_m(fx);
                        let v = T0 * (e + 1.0).log_m(fx);
                        let dg = e / (e + 1.0);
                        [
                            v,
                            dg * dVgs_eff_dVg,
                            -dg * (dVth_dVd + (Vgst - voffcv) / noff * dnoff_dVd)
                                + v / noff * dnoff_dVd,
                            -dg * (dVth_dVb + (Vgst - voffcv) / noff * dnoff_dVb)
                                + v / noff * dnoff_dVb,
                        ]
                    },
                )
            },
        );
        let cv = CvIn {
            VbseffCV,
            dVbseffCV_dVb,
            dVbseff_dVb,
            Vgs_eff,
            dVgs_eff_dVg,
            Vgsteff,
            dVgsteff_dVg,
            dVgsteff_dVd,
            dVgsteff_dVb,
            Vds,
            Abulk0,
            dAbulk0_dVb,
            CoxWL,
            Vth,
            dVth_dVd,
            dVth_dVb,
            Vtm,
        };
        match f.capmod {
            1 => capmod1(p, f, &mut o, &cv),
            2 => capmod2(p, f, &mut o, &cv),
            _ => capmod3(p, f, &mut o, &cv),
        }
    }

    // ---- overlap charges (real frame)
    let [qgdo, cgdo] = overlap(p, f.capmod, p.cgdo, p.cgdl, vgd);
    let [qgso, cgso] = overlap(p, f.capmod, p.cgso, p.cgsl, vgs);
    o.qgdo = qgdo;
    o.cgdo = cgdo;
    o.qgso = qgso;
    o.cgso = cgso;

    // ---- junction depletion charges (real frame), plus LTspice's `tt` diffusion charge
    // `tt * I` (the junction current with its gmin term; capacitance `tt * g`)
    let [qbs, capbs] = jct_charge(p, vbs, p.czbs, p.czbssw, p.czbsswg, fx);
    let [qbd, capbd] = jct_charge(p, vbd, p.czbd, p.czbdsw, p.czbdswg, fx);
    o.qbs = qbs + p.tt * o.cbs;
    o.capbs = capbs + p.tt * o.gbs;
    o.qbd = qbd + p.tt * o.cbd;
    o.capbd = capbd + p.tt * o.gbd;
    o
}

/// Overlap charge and capacitance of one side (`b3ld.c`): capMod 0 linear, 1 and 2/3 with the
/// bias-dependent `cgdl`/`cgsl` terms.
#[inline(always)]
fn overlap<T: Real>(p: &CoreP<T>, capmod: u8, co: T, cl: T, v: T) -> [T; 2] {
    let zero = T::c(0.0);
    match capmod {
        0 => [co * v, co],
        1 => br(
            v.lt(zero),
            || {
                let t1 = (v * 4.0 / p.ckappa).rsub(1.0).sqrt();
                [
                    co * v - p.weff_cv * 0.5 * cl * p.ckappa * (t1 - 1.0),
                    co + p.weff_cv * cl / t1,
                ]
            },
            || [(p.weff_cv * cl + co) * v, co + p.weff_cv * cl],
        ),
        _ => {
            let t0 = v + DELTA_1;
            let t1 = (t0 * t0 + 4.0 * DELTA_1).sqrt();
            let t2 = (t0 - t1) * 0.5;
            let t3 = p.weff_cv * cl;
            let t4 = (t2 * 4.0 / p.ckappa).rsub(1.0).sqrt();
            [
                (co + t3) * v - t3 * (t2 + p.ckappa * 0.5 * (t4 - 1.0)),
                co + t3 - t3 * t4.rdiv(1.0).rsub(1.0) * (t0 * 0.5 / t1).rsub(0.5),
            ]
        }
    }
}

/// Shared inputs of the capMod 1..3 charge models.
struct CvIn<T> {
    VbseffCV: T,
    dVbseffCV_dVb: T,
    dVbseff_dVb: T,
    Vgs_eff: T,
    dVgs_eff_dVg: T,
    Vgsteff: T,
    dVgsteff_dVg: T,
    dVgsteff_dVd: T,
    dVgsteff_dVb: T,
    Vds: T,
    Abulk0: T,
    dAbulk0_dVb: T,
    CoxWL: T,
    Vth: T,
    dVth_dVd: T,
    dVth_dVb: T,
    Vtm: T,
}

/// The common tail of capMod 1..3: node capacitances from the (gate, bulk, source) partials.
#[inline(always)]
fn finish_caps<T: Real>(o: &mut CoreOut<T>, c: [T; 9]) {
    let [Cgg, Cgd, Cgb, Cbg, Cbd, Cbb, Csg, Csd, Csb] = c;
    o.cggb = Cgg;
    o.cgsb = -(Cgg + Cgd + Cgb);
    o.cgdb = Cgd;
    o.cdgb = -(Cgg + Cbg + Csg);
    o.cdsb = Cgg + Cgd + Cgb + Cbg + Cbd + Cbb + Csg + Csd + Csb;
    o.cddb = -(Cgd + Cbd + Csd);
    o.cbgb = Cbg;
    o.cbsb = -(Cbg + Cbd + Cbb);
    o.cbdb = Cbd;
}

/// capMod 0 (`b3ld.c`): piecewise long-channel charges with VFBCV, three partitions.
#[inline(always)]
fn capmod0<T: Real>(
    p: &CoreP<T>,
    f: Flags,
    o: &mut CoreOut<T>,
    Vbseff: T,
    Vbs: T,
    Phis: T,
    dPhis_dVb: T,
    sqrtPhis: T,
    dsqrtPhis_dVb: T,
    Vgs_eff: T,
    dVgs_eff_dVg: T,
    Vds: T,
    Abulk0: T,
    dAbulk0_dVb: T,
    CoxWL: T,
) {
    let zero = T::c(0.0);
    let [Vbseff, dVbseff_dVb] = br(
        Vbseff.lt(zero),
        || [Vbs, T::c(1.0)],
        || [p.phi - Phis, -dPhis_dVb],
    );
    let Vfb = p.vfbcv;
    let Vth = Vfb + p.phi + p.k1ox * sqrtPhis;
    let Vgst = Vgs_eff - Vth;
    let dVth_dVb = p.k1ox * dsqrtPhis_dVb;
    let Arg1 = Vgs_eff - Vbseff - Vfb;
    // [qgate, qbulk, qdrn, cggb, cgdb, cgsb, cdgb, cddb, cdsb, cbgb, cbdb, cbsb]
    let r: [T; 12] = br(
        Arg1.le(zero),
        || {
            let qg = CoxWL * Arg1;
            let cgsb = CoxWL * (dVbseff_dVb - dVgs_eff_dVg);
            [
                qg,
                -qg,
                zero,
                CoxWL * dVgs_eff_dVg,
                zero,
                cgsb,
                zero,
                zero,
                zero,
                -CoxWL * dVgs_eff_dVg,
                zero,
                -cgsb,
            ]
        },
        || {
            br(
                Vgst.le(zero),
                || {
                    let t1 = p.k1ox * 0.5;
                    let t2 = (t1 * t1 + Arg1).sqrt();
                    let qg = CoxWL * p.k1ox * (t2 - t1);
                    let t0 = CoxWL * t1 / t2;
                    let cggb = t0 * dVgs_eff_dVg;
                    let cgsb = t0 * (dVbseff_dVb - dVgs_eff_dVg);
                    [
                        qg, -qg, zero, cggb, zero, cgsb, zero, zero, zero, -cggb, zero, -cgsb,
                    ]
                },
                || {
                    let one3 = CoxWL / 3.0;
                    let two3 = one3 * 2.0;
                    let AbulkCV = Abulk0 * p.abulk_cv_factor;
                    let dAbulkCV_dVb = p.abulk_cv_factor * dAbulk0_dVb;
                    let Vdsat = Vgst / AbulkCV;
                    let dVdsat_dVg = dVgs_eff_dVg / AbulkCV;
                    let dVdsat_dVb = -(Vdsat * dAbulkCV_dVb + dVth_dVb) / AbulkCV;
                    let sat = |qd_fac: f64| -> [T; 12] {
                        // saturation region; qd_fac: 0 (0/100), 0.4 (40/60), 0.5 (50/50)
                        let t1 = Vdsat / 3.0;
                        let qg = CoxWL * (Vgs_eff - Vfb - p.phi - t1);
                        let t2 = -two3 * Vgst;
                        let qb = -(qg + t2);
                        let cggb = one3 * (dVdsat_dVg.rsub(3.0)) * dVgs_eff_dVg;
                        let t2b = -one3 * dVdsat_dVb;
                        let cgsb = -(cggb + t2b);
                        let cbgb = -(cggb - two3 * dVgs_eff_dVg);
                        let t3 = -(t2b + two3 * dVth_dVb);
                        let cbsb = -(cbgb + t3);
                        let (qd, cdgb, cdsb) = if qd_fac == 0.0 {
                            (zero, zero, zero)
                        } else if qd_fac == 0.4 {
                            let t3 = two3 * 0.4;
                            let cdgb = -t3 * dVgs_eff_dVg;
                            let t4 = t3 * dVth_dVb;
                            (t2 * 0.4, cdgb, -(t4 + cdgb))
                        } else {
                            let cdgb = -one3 * dVgs_eff_dVg;
                            let t4 = one3 * dVth_dVb;
                            (t2 * 0.5, cdgb, -(t4 + cdgb))
                        };
                        [
                            qg, qb, qd, cggb, zero, cgsb, cdgb, zero, cdsb, cbgb, zero, cbsb,
                        ]
                    };
                    match f.xpart {
                        2 => br(
                            Vdsat.le(Vds),
                            || sat(0.0),
                            || {
                                // linear, 0/100
                                let Alphaz = Vgst / Vdsat;
                                let t1 = Vdsat * 2.0 - Vds;
                                let t2 = Vds / (t1 * 3.0);
                                let t3 = t2 * Vds;
                                let t9 = CoxWL * 0.25;
                                let t4 = t9 * Alphaz;
                                let t7 = Vds * 2.0 - t1 - t3 * 3.0;
                                let t8 = t3 - t1 - Vds * 2.0;
                                let qg = CoxWL * (Vgs_eff - Vfb - p.phi - (Vds - t3) * 0.5);
                                let t10 = t4 * t8;
                                let qd = t4 * t7;
                                let qb = -(qg + qd + t10);
                                let t5 = t3 / t1;
                                let cggb = CoxWL * (t5 * dVdsat_dVg).rsub(1.0) * dVgs_eff_dVg;
                                let t11 = -CoxWL * t5 * dVdsat_dVb;
                                let cgdb = CoxWL * (t2 - 0.5 + t5 * 0.5);
                                let cgsb = -(cggb + t11 + cgdb);
                                let t6 = Vdsat.rdiv(1.0);
                                let dAlphaz_dVg = t6 * (Alphaz * dVdsat_dVg).rsub(1.0);
                                let dAlphaz_dVb = -t6 * (dVth_dVb + Alphaz * dVdsat_dVb);
                                let t7 = t9 * t7;
                                let t8 = t9 * t8;
                                let t9 = t4 * 2.0 * (t5 * 3.0).rsub(1.0);
                                let cdgb = (t7 * dAlphaz_dVg - t9 * dVdsat_dVg) * dVgs_eff_dVg;
                                let t12 = t7 * dAlphaz_dVb - t9 * dVdsat_dVb;
                                let cddb = t4 * ((t2 * 6.0).rsub(3.0) - t5 * 3.0);
                                let cdsb = -(cdgb + t12 + cddb);
                                let t9 = t4 * 2.0 * (t5 + 1.0);
                                let t10 = (t8 * dAlphaz_dVg - t9 * dVdsat_dVg) * dVgs_eff_dVg;
                                let t11 = t8 * dAlphaz_dVb - t9 * dVdsat_dVb;
                                let t12 = t4 * (t2 * 2.0 + t5 - 1.0);
                                let t0 = -(t10 + t11 + t12);
                                let cbgb = -(cggb + cdgb + t10);
                                let cbdb = -(cgdb + cddb + t12);
                                let cbsb = -(cgsb + cdsb + t0);
                                [
                                    qg, qb, qd, cggb, cgdb, cgsb, cdgb, cddb, cdsb, cbgb, cbdb,
                                    cbsb,
                                ]
                            },
                        ),
                        0 => br(
                            Vds.ge(Vdsat),
                            || sat(0.4),
                            || {
                                // linear, 40/60
                                let Alphaz = Vgst / Vdsat;
                                let t1 = Vdsat * 2.0 - Vds;
                                let t2 = Vds / (t1 * 3.0);
                                let t3 = t2 * Vds;
                                let t9 = CoxWL * 0.25;
                                let t4 = t9 * Alphaz;
                                let qg = CoxWL * (Vgs_eff - Vfb - p.phi - (Vds - t3) * 0.5);
                                let t5 = t3 / t1;
                                let cggb = CoxWL * (t5 * dVdsat_dVg).rsub(1.0) * dVgs_eff_dVg;
                                let tmp = -CoxWL * t5 * dVdsat_dVb;
                                let cgdb = CoxWL * (t2 - 0.5 + t5 * 0.5);
                                let cgsb = -(cggb + cgdb + tmp);
                                let t6 = Vdsat.rdiv(1.0);
                                let dAlphaz_dVg = t6 * (Alphaz * dVdsat_dVg).rsub(1.0);
                                let dAlphaz_dVb = -t6 * (dVth_dVb + Alphaz * dVdsat_dVb);
                                let t6 = Vdsat * 8.0 * Vdsat - Vdsat * 6.0 * Vds + Vds * 1.2 * Vds;
                                let t8 = t2 / t1;
                                let t7 = Vds - t1 - t8 * t6;
                                let qd = t4 * t7;
                                let t7 = t7 * t9;
                                let tmp = t8 / t1;
                                let tmp1 = t4
                                    * ((tmp * 4.0 * t6).rsub(2.0)
                                        + t8 * (Vdsat * 16.0 - Vds * 6.0));
                                let cdgb = (t7 * dAlphaz_dVg - tmp1 * dVdsat_dVg) * dVgs_eff_dVg;
                                let t10 = t7 * dAlphaz_dVb - tmp1 * dVdsat_dVb;
                                let cddb = t4
                                    * ((((t1 * 3.0 * t1).rdiv(1.0) + tmp * 2.0) * t6).rsub(2.0)
                                        + t8 * (Vdsat * 6.0 - Vds * 2.4));
                                let cdsb = -(cdgb + t10 + cddb);
                                let t7 = (t1 + t3) * 2.0;
                                let qb = -(qg - t4 * t7);
                                let t7 = t7 * t9;
                                let t0 = t4 * 4.0 * t5.rsub(1.0);
                                let t12 =
                                    (-t7 * dAlphaz_dVg - cdgb - t0 * dVdsat_dVg) * dVgs_eff_dVg;
                                let t11 = -t7 * dAlphaz_dVb - t10 - t0 * dVdsat_dVb;
                                let t10 = t4 * -4.0 * (t2 - 0.5 + t5 * 0.5) - cddb;
                                let tmp = -(t10 + t11 + t12);
                                let cbgb = -(cggb + cdgb + t12);
                                let cbdb = -(cgdb + cddb + t10);
                                let cbsb = -(cgsb + cdsb + tmp);
                                [
                                    qg, qb, qd, cggb, cgdb, cgsb, cdgb, cddb, cdsb, cbgb, cbdb,
                                    cbsb,
                                ]
                            },
                        ),
                        _ => br(
                            Vds.ge(Vdsat),
                            || sat(0.5),
                            || {
                                // linear, 50/50
                                let Alphaz = Vgst / Vdsat;
                                let t1 = Vdsat * 2.0 - Vds;
                                let t2 = Vds / (t1 * 3.0);
                                let t3 = t2 * Vds;
                                let t9 = CoxWL * 0.25;
                                let t4 = t9 * Alphaz;
                                let qg = CoxWL * (Vgs_eff - Vfb - p.phi - (Vds - t3) * 0.5);
                                let t5 = t3 / t1;
                                let cggb = CoxWL * (t5 * dVdsat_dVg).rsub(1.0) * dVgs_eff_dVg;
                                let tmp = -CoxWL * t5 * dVdsat_dVb;
                                let cgdb = CoxWL * (t2 - 0.5 + t5 * 0.5);
                                let cgsb = -(cggb + cgdb + tmp);
                                let t6 = Vdsat.rdiv(1.0);
                                let dAlphaz_dVg = t6 * (Alphaz * dVdsat_dVg).rsub(1.0);
                                let dAlphaz_dVb = -t6 * (dVth_dVb + Alphaz * dVdsat_dVb);
                                let t7 = t1 + t3;
                                let qd = -t4 * t7;
                                let qb = -(qg + qd + qd);
                                let t7 = t7 * t9;
                                let t0 = t4 * (t5 * 2.0 - 2.0);
                                let cdgb = (t0 * dVdsat_dVg - t7 * dAlphaz_dVg) * dVgs_eff_dVg;
                                let t12 = t0 * dVdsat_dVb - t7 * dAlphaz_dVb;
                                let cddb = t4 * ((t2 * 2.0).rsub(1.0) - t5);
                                let cdsb = -(cdgb + t12 + cddb);
                                let cbgb = -(cggb + cdgb * 2.0);
                                let cbdb = -(cgdb + cddb * 2.0);
                                let cbsb = -(cgsb + cdsb * 2.0);
                                [
                                    qg, qb, qd, cggb, cgdb, cgsb, cdgb, cddb, cdsb, cbgb, cbdb,
                                    cbsb,
                                ]
                            },
                        ),
                    }
                },
            )
        },
    );
    let [
        qg,
        qb,
        qd,
        cggb,
        cgdb,
        cgsb,
        cdgb,
        cddb,
        cdsb,
        cbgb,
        cbdb,
        cbsb,
    ] = r;
    o.qgate = qg;
    o.qbulk = qb;
    o.qdrn = qd;
    o.cggb = cggb;
    o.cgdb = cgdb;
    o.cgsb = cgsb;
    o.cdgb = cdgb;
    o.cddb = cddb;
    o.cdsb = cdsb;
    o.cbgb = cbgb;
    o.cbdb = cbdb;
    o.cbsb = cbsb;
}

/// capMod 1 (`b3ld.c`).
#[inline(always)]
fn capmod1<T: Real>(p: &CoreP<T>, f: Flags, o: &mut CoreOut<T>, c: &CvIn<T>) {
    let zero = T::c(0.0);
    let CoxWL = c.CoxWL;
    let Vfb = p.vfbzb;
    let Arg1 = c.Vgs_eff - c.VbseffCV - Vfb - c.Vgsteff;
    let [qgate, Cgg, Cgd, Cgb] = br(
        Arg1.le(zero),
        || {
            [
                CoxWL * Arg1,
                CoxWL * (c.dVgs_eff_dVg - c.dVgsteff_dVg),
                -CoxWL * c.dVgsteff_dVd,
                -CoxWL * (c.dVbseffCV_dVb + c.dVgsteff_dVb),
            ]
        },
        || {
            let t0 = p.k1ox * 0.5;
            let t1 = (t0 * t0 + Arg1).sqrt();
            let t2 = CoxWL * t0 / t1;
            [
                CoxWL * p.k1ox * (t1 - t0),
                t2 * (c.dVgs_eff_dVg - c.dVgsteff_dVg),
                -t2 * c.dVgsteff_dVd,
                -t2 * (c.dVbseffCV_dVb + c.dVgsteff_dVb),
            ]
        },
    );
    let qbulk = -qgate;
    let (Cbg, Cbd, Cbb) = (-Cgg, -Cgd, -Cgb);
    let One_Third_CoxWL = CoxWL / 3.0;
    let Two_Third_CoxWL = One_Third_CoxWL * 2.0;
    let AbulkCV = c.Abulk0 * p.abulk_cv_factor;
    let dAbulkCV_dVb = p.abulk_cv_factor * c.dAbulk0_dVb;
    let VdsatCV = c.Vgsteff / AbulkCV;
    let Vgsteff = c.Vgsteff;
    let Vds = c.Vds;
    // [qgate, qbulk, qsrc, Cgg, Cgd, Cgb, Cbg, Cbd, Cbb, Csg, Csd, Csb]
    let r: [T; 12] = br(
        VdsatCV.lt(Vds),
        || {
            let dVdsatCV_dVg = AbulkCV.rdiv(1.0);
            let dVdsatCV_dVb = -VdsatCV * dAbulkCV_dVb / AbulkCV;
            let t0 = Vgsteff - VdsatCV / 3.0;
            let dt0_dvg = (dVdsatCV_dVg / 3.0).rsub(1.0);
            let dt0_dvb = -dVdsatCV_dVb / 3.0;
            let qg = qgate + CoxWL * t0;
            let cgg1 = CoxWL * dt0_dvg;
            let cgb1 = CoxWL * dt0_dvb + cgg1 * c.dVgsteff_dVb;
            let cgd1 = cgg1 * c.dVgsteff_dVd;
            let cgg1 = cgg1 * c.dVgsteff_dVg;
            let (cgg, cgb, cgd) = (Cgg + cgg1, Cgb + cgb1, Cgd + cgd1);
            let t0 = VdsatCV - Vgsteff;
            let dt0_dvg = dVdsatCV_dVg - 1.0;
            let dt0_dvb = dVdsatCV_dVb;
            let qb = qbulk + One_Third_CoxWL * t0;
            let cbg1 = One_Third_CoxWL * dt0_dvg;
            let cbb1 = One_Third_CoxWL * dt0_dvb + cbg1 * c.dVgsteff_dVb;
            let cbd1 = cbg1 * c.dVgsteff_dVd;
            let cbg1 = cbg1 * c.dVgsteff_dVg;
            let (cbg, cbb, cbd) = (Cbg + cbg1, Cbb + cbb1, Cbd + cbd1);
            let t0 = match f.xpart {
                2 => -Two_Third_CoxWL,
                0 => CoxWL * -0.4,
                _ => -One_Third_CoxWL,
            };
            let qs = t0 * Vgsteff;
            let csg = t0 * c.dVgsteff_dVg;
            let csb = t0 * c.dVgsteff_dVb;
            let csd = t0 * c.dVgsteff_dVd;
            [
                qg,
                qb,
                qs,
                cgg,
                cgd,
                cgb * c.dVbseff_dVb,
                cbg,
                cbd,
                cbb * c.dVbseff_dVb,
                csg,
                csd,
                csb * c.dVbseff_dVb,
            ]
        },
        || {
            let t0 = AbulkCV * Vds;
            let t1 = (Vgsteff - t0 * 0.5 + 1.0e-20) * 12.0;
            let t2 = Vds / t1;
            let t3 = t0 * t2;
            let dt3_dvg = t2 * -12.0 * t2 * AbulkCV;
            let dt3_dvd = t0 * 6.0 * (Vgsteff * 4.0 - t0) / t1 / t1 - 0.5;
            let dt3_dvb = t2 * 12.0 * t2 * dAbulkCV_dVb * Vgsteff;
            let qg = qgate + CoxWL * (Vgsteff - Vds * 0.5 + t3);
            let cgg1 = CoxWL * (dt3_dvg + 1.0);
            let cgb1 = CoxWL * dt3_dvb + cgg1 * c.dVgsteff_dVb;
            let cgd1 = CoxWL * dt3_dvd + cgg1 * c.dVgsteff_dVd;
            let cgg1 = cgg1 * c.dVgsteff_dVg;
            let (cgg, cgb, cgd) = (Cgg + cgg1, Cgb + cgb1, Cgd + cgd1);
            let qb = qbulk + CoxWL * AbulkCV.rsub(1.0) * (Vds * 0.5 - t3);
            let cbg1 = -CoxWL * (AbulkCV.rsub(1.0) * dt3_dvg);
            let cbb1 = -CoxWL * (AbulkCV.rsub(1.0) * dt3_dvb + (Vds * 0.5 - t3) * dAbulkCV_dVb)
                + cbg1 * c.dVgsteff_dVb;
            let cbd1 = -CoxWL * AbulkCV.rsub(1.0) * dt3_dvd + cbg1 * c.dVgsteff_dVd;
            let cbg1 = cbg1 * c.dVgsteff_dVg;
            let (cbg, cbb, cbd) = (Cbg + cbg1, Cbb + cbb1, Cbd + cbd1);
            let [qs, csg, csb, csd] = match f.xpart {
                2 => {
                    let t1 = t1 + t1;
                    let qs = -CoxWL * (Vgsteff * 0.5 + t0 * 0.25 - t0 * t0 / t1);
                    let csg = -CoxWL * (t0 * 24.0 * Vds / t1 / t1 * AbulkCV + 0.5);
                    let csb = -CoxWL
                        * (Vds * 0.25 * dAbulkCV_dVb
                            - t0 * 12.0 * Vds / t1 / t1 * (Vgsteff * 4.0 - t0) * dAbulkCV_dVb)
                        + csg * c.dVgsteff_dVb;
                    let csd = -CoxWL
                        * (AbulkCV * 0.25 - AbulkCV * 12.0 * t0 / t1 / t1 * (Vgsteff * 4.0 - t0))
                        + csg * c.dVgsteff_dVd;
                    [qs, csg * c.dVgsteff_dVg, csb, csd]
                }
                0 => {
                    let t1 = t1 / 12.0;
                    let t2 = CoxWL * 0.5 / (t1 * t1);
                    let t3 = Vgsteff * (t0 * 2.0 * t0 / 3.0 + Vgsteff * (Vgsteff - t0 * 4.0 / 3.0))
                        - t0 * 2.0 * t0 * t0 / 15.0;
                    let qs = -t2 * t3;
                    let t4 = Vgsteff * (4.0 / 3.0) * (Vgsteff - t0) + t0 * 0.4 * t0;
                    let csg = qs * -2.0 / t1
                        - t2 * (Vgsteff * (Vgsteff * 3.0 - t0 * 8.0 / 3.0) + t0 * 2.0 * t0 / 3.0);
                    let csb = (qs / t1 * Vds + t2 * t4 * Vds) * dAbulkCV_dVb + csg * c.dVgsteff_dVb;
                    let csd = (qs / t1 + t2 * t4) * AbulkCV + csg * c.dVgsteff_dVd;
                    [qs, csg * c.dVgsteff_dVg, csb, csd]
                }
                _ => [
                    (qg + qb) * -0.5,
                    (cgg1 + cbg1) * -0.5,
                    (cgb1 + cbb1) * -0.5,
                    (cgd1 + cbd1) * -0.5,
                ],
            };
            [
                qg,
                qb,
                qs,
                cgg,
                cgd,
                cgb * c.dVbseff_dVb,
                cbg,
                cbd,
                cbb * c.dVbseff_dVb,
                csg,
                csd,
                csb * c.dVbseff_dVb,
            ]
        },
    );
    let [qg, qb, qs, cgg, cgd, cgb, cbg, cbd, cbb, csg, csd, csb] = r;
    o.qgate = qg;
    o.qbulk = qb;
    o.qdrn = -(qg + qb + qs);
    finish_caps(o, [cgg, cgd, cgb, cbg, cbd, cbb, csg, csd, csb]);
}

/// capMod 2 (`b3ld.c`, v3.2.2+ derivative forms).
#[inline(always)]
fn capmod2<T: Real>(p: &CoreP<T>, f: Flags, o: &mut CoreOut<T>, c: &CvIn<T>) {
    let zero = T::c(0.0);
    let CoxWL = c.CoxWL;
    let Vfb = p.vfbzb;
    let V3 = Vfb - c.Vgs_eff + c.VbseffCV - DELTA_3;
    let [T0, T2] = br(
        Vfb.le(zero),
        || {
            let t0 = (V3 * V3 - Vfb * 4.0 * DELTA_3).sqrt();
            [t0, t0.rdiv(-DELTA_3)]
        },
        || {
            let t0 = (V3 * V3 + Vfb * 4.0 * DELTA_3).sqrt();
            [t0, t0.rdiv(DELTA_3)]
        },
    );
    let _ = T2;
    let T1 = (V3 / T0 + 1.0) * 0.5;
    let Vfbeff = Vfb - (V3 + T0) * 0.5;
    let dVfbeff_dVg = T1 * c.dVgs_eff_dVg;
    let dVfbeff_dVb = -T1 * c.dVbseffCV_dVb;
    let Qac0 = CoxWL * (Vfbeff - Vfb);
    let dQac0_dVg = CoxWL * dVfbeff_dVg;
    let dQac0_dVb = CoxWL * dVfbeff_dVb;

    let T0 = p.k1ox * 0.5;
    let T3 = c.Vgs_eff - Vfbeff - c.VbseffCV - c.Vgsteff;
    let [T1, T2] = br(
        p.k1ox.eq(zero),
        || [zero, zero],
        || {
            br(
                T3.lt(zero),
                || [T0 + T3 / p.k1ox, CoxWL],
                || {
                    let t1 = (T0 * T0 + T3).sqrt();
                    [t1, CoxWL * T0 / t1]
                },
            )
        },
    );
    let Qsub0 = CoxWL * p.k1ox * (T1 - T0);
    let dQsub0_dVg = T2 * (c.dVgs_eff_dVg - dVfbeff_dVg - c.dVgsteff_dVg);
    let dQsub0_dVd = -T2 * c.dVgsteff_dVd;
    let dQsub0_dVb = -T2 * (dVfbeff_dVb + c.dVbseffCV_dVb + c.dVgsteff_dVb);

    let AbulkCV = c.Abulk0 * p.abulk_cv_factor;
    let dAbulkCV_dVb = p.abulk_cv_factor * c.dAbulk0_dVb;
    let Vgsteff = c.Vgsteff;
    let VdsatCV = Vgsteff / AbulkCV;
    let V4 = VdsatCV - c.Vds - DELTA_4;
    let T0 = (V4 * V4 + VdsatCV * 4.0 * DELTA_4).sqrt();
    let VdseffCV = VdsatCV - (V4 + T0) * 0.5;
    let T1 = (V4 / T0 + 1.0) * 0.5;
    let T2 = T0.rdiv(DELTA_4);
    let T3 = (T1.rsub(1.0) - T2) / AbulkCV;
    let dVdseffCV_dVg = T3;
    let dVdseffCV_dVd = T1;
    let dVdseffCV_dVb = -T3 * VdsatCV * dAbulkCV_dVb;
    let vz = c.Vds.eq(zero);
    let VdseffCV = T::sel(vz, zero, VdseffCV);
    let dVdseffCV_dVg = T::sel(vz, zero, dVdseffCV_dVg);
    let dVdseffCV_dVb = T::sel(vz, zero, dVdseffCV_dVb);

    let T0 = AbulkCV * VdseffCV;
    let T1 = (Vgsteff - T0 * 0.5 + 1e-20) * 12.0;
    let T2 = VdseffCV / T1;
    let T3 = T0 * T2;
    let T4 = (T2 * 12.0 * T2 * AbulkCV).rsub(1.0);
    let T5 = T0 * 6.0 * (Vgsteff * 4.0 - T0) / (T1 * T1) - 0.5;
    let T6 = T2 * 12.0 * T2 * Vgsteff;
    let qgate = CoxWL * (Vgsteff - VdseffCV * 0.5 + T3);
    let Cgg1 = CoxWL * (T4 + T5 * dVdseffCV_dVg);
    let Cgd1 = CoxWL * T5 * dVdseffCV_dVd + Cgg1 * c.dVgsteff_dVd;
    let Cgb1 = CoxWL * (T5 * dVdseffCV_dVb + T6 * dAbulkCV_dVb) + Cgg1 * c.dVgsteff_dVb;
    let Cgg1 = Cgg1 * c.dVgsteff_dVg;
    let T7 = AbulkCV.rsub(1.0);
    let qbulk = CoxWL * T7 * (VdseffCV * 0.5 - T3);
    let T4 = -T7 * (T4 - 1.0);
    let T5 = -T7 * T5;
    let T6 = -(T7 * T6 + (VdseffCV * 0.5 - T3));
    let Cbg1 = CoxWL * (T4 + T5 * dVdseffCV_dVg);
    let Cbd1 = CoxWL * T5 * dVdseffCV_dVd + Cbg1 * c.dVgsteff_dVd;
    let Cbb1 = CoxWL * (T5 * dVdseffCV_dVb + T6 * dAbulkCV_dVb) + Cbg1 * c.dVgsteff_dVb;
    let Cbg1 = Cbg1 * c.dVgsteff_dVg;
    let [qsrc, Csg, Csd, Csb] = match f.xpart {
        2 => {
            let t1 = T1 + T1;
            let qs = -CoxWL * (Vgsteff * 0.5 + T0 * 0.25 - T0 * T0 / t1);
            let t7 = (Vgsteff * 4.0 - T0) / (t1 * t1);
            let t4 = -(T0 * 24.0 * T0 / (t1 * t1) + 0.5);
            let t5 = -(AbulkCV * 0.25 - AbulkCV * 12.0 * T0 * t7);
            let t6 = -(VdseffCV * 0.25 - T0 * 12.0 * VdseffCV * t7);
            let csg = CoxWL * (t4 + t5 * dVdseffCV_dVg);
            let csd = CoxWL * t5 * dVdseffCV_dVd + csg * c.dVgsteff_dVd;
            let csb = CoxWL * (t5 * dVdseffCV_dVb + t6 * dAbulkCV_dVb) + csg * c.dVgsteff_dVb;
            [qs, csg * c.dVgsteff_dVg, csd, csb]
        }
        0 => {
            let t1 = T1 / 12.0;
            let t2 = CoxWL * 0.5 / (t1 * t1);
            let t3 = Vgsteff * (T0 * 2.0 * T0 / 3.0 + Vgsteff * (Vgsteff - T0 * 4.0 / 3.0))
                - T0 * 2.0 * T0 * T0 / 15.0;
            let qs = -t2 * t3;
            let t7 = Vgsteff * (4.0 / 3.0) * (Vgsteff - T0) + T0 * 0.4 * T0;
            let t4 = qs * -2.0 / t1
                - t2 * (Vgsteff * (Vgsteff * 3.0 - T0 * 8.0 / 3.0) + T0 * 2.0 * T0 / 3.0);
            let t5 = (qs / t1 + t2 * t7) * AbulkCV;
            let t6 = qs / t1 * VdseffCV + t2 * t7 * VdseffCV;
            let csg = t4 + t5 * dVdseffCV_dVg;
            let csd = t5 * dVdseffCV_dVd + csg * c.dVgsteff_dVd;
            let csb = t5 * dVdseffCV_dVb + t6 * dAbulkCV_dVb + csg * c.dVgsteff_dVb;
            [qs, csg * c.dVgsteff_dVg, csd, csb]
        }
        _ => [
            (qgate + qbulk) * -0.5,
            (Cgg1 + Cbg1) * -0.5,
            (Cgd1 + Cbd1) * -0.5,
            (Cgb1 + Cbb1) * -0.5,
        ],
    };
    let qgate = qgate + (Qac0 + Qsub0);
    let qbulk = qbulk - (Qac0 + Qsub0);
    o.qgate = qgate;
    o.qbulk = qbulk;
    o.qdrn = -(qgate + qbulk + qsrc);
    let Cgg = dQac0_dVg + dQsub0_dVg + Cgg1;
    let Cgd = dQsub0_dVd + Cgd1;
    let Cgb = dQac0_dVb + dQsub0_dVb + Cgb1;
    let Cbg = Cbg1 - dQac0_dVg - dQsub0_dVg;
    let Cbd = Cbd1 - dQsub0_dVd;
    let Cbb = Cbb1 - dQac0_dVb - dQsub0_dVb;
    finish_caps(
        o,
        [
            Cgg,
            Cgd,
            Cgb * c.dVbseff_dVb,
            Cbg,
            Cbd,
            Cbb * c.dVbseff_dVb,
            Csg,
            Csd,
            Csb * c.dVbseff_dVb,
        ],
    );
}

/// capMod 3, the charge-thickness model (`b3ld.c` "CTM"; with [`Flags::vgdp`] the BSIM3v3.3
/// `VgDP` smoothing of `Vgsteff - DeltaPhi`).
#[inline(always)]
fn capmod3<T: Real>(p: &CoreP<T>, f: Flags, o: &mut CoreOut<T>, c: &CvIn<T>) {
    let fx = f.fastexp;
    let zero = T::c(0.0);
    let CoxWL = c.CoxWL;
    let vfbzb = p.vfbzb;
    let V3 = vfbzb - c.Vgs_eff + c.VbseffCV - DELTA_3;
    let T0 = br(
        vfbzb.le(zero),
        || [(V3 * V3 - vfbzb * 4.0 * DELTA_3).sqrt()],
        || [(V3 * V3 + vfbzb * 4.0 * DELTA_3).sqrt()],
    )[0];
    let T1 = (V3 / T0 + 1.0) * 0.5;
    let Vfbeff = vfbzb - (V3 + T0) * 0.5;
    let dVfbeff_dVg = T1 * c.dVgs_eff_dVg;
    let dVfbeff_dVb = -T1 * c.dVbseffCV_dVb;
    let Cox = p.cox;
    // LTspice's dtoxcv (probes bsim3_cap3): the charge-centroid oxide toxp = tox -
    // dtoxcv takes the place of tox in both Tcen (Tox, LINK) and Coxp = EPSOX/toxp in both
    // Coxeff, as BSIM4's CTM (`toxp`, `coxp`); CoxWLcen still divides by Cox. Without dtoxcv
    // toxp = tox and coxp = cox bit for bit.
    let Coxp = p.coxp;
    let Tox = p.toxp * 1.0e8;
    let T0 = (c.Vgs_eff - c.VbseffCV - vfbzb) / Tox;
    let dT0_dVg = c.dVgs_eff_dVg / Tox;
    let dT0_dVb = -c.dVbseffCV_dVb / Tox;
    let tmp = T0 * p.acde;
    let [Tcen, dTcen_dVg, dTcen_dVb] = br(
        tmp.gt(T::c(-EXP_THRESHOLD)) & tmp.lt(T::c(EXP_THRESHOLD)),
        || {
            let tcen = p.ldeb * tmp.exp_m(fx);
            let dg = p.acde * tcen;
            [tcen, dg * dT0_dVg, dg * dT0_dVb]
        },
        || {
            br(
                tmp.le(T::c(-EXP_THRESHOLD)),
                || [p.ldeb * MIN_EXP, zero, zero],
                || [p.ldeb * MAX_EXP, zero, zero],
            )
        },
    );
    let LINK = p.toxp * 1.0e-3;
    let V3 = p.ldeb - Tcen - LINK;
    let V4 = (V3 * V3 + LINK * 4.0 * p.ldeb).sqrt();
    let Tcen = p.ldeb - (V3 + V4) * 0.5;
    let T1 = (V3 / V4 + 1.0) * 0.5;
    let dTcen_dVg = dTcen_dVg * T1;
    let dTcen_dVb = dTcen_dVb * T1;
    let Ccen = Tcen.rdiv(EPSSI);
    let T2 = Coxp / (Coxp + Ccen);
    let Coxeff = T2 * Ccen;
    let T3 = -Ccen / Tcen;
    let dCoxeff_dVg = T2 * T2 * T3;
    let dCoxeff_dVb = dCoxeff_dVg * dTcen_dVb;
    let dCoxeff_dVg = dCoxeff_dVg * dTcen_dVg;
    let CoxWLcen = CoxWL * Coxeff / Cox;
    let Qac0 = CoxWLcen * (Vfbeff - vfbzb);
    let QovCox = Qac0 / Coxeff;
    let dQac0_dVg = CoxWLcen * dVfbeff_dVg + QovCox * dCoxeff_dVg;
    let dQac0_dVb = CoxWLcen * dVfbeff_dVb + QovCox * dCoxeff_dVb;

    let T0 = p.k1ox * 0.5;
    let T3 = c.Vgs_eff - Vfbeff - c.VbseffCV - c.Vgsteff;
    let [T1, T2] = br(
        p.k1ox.eq(zero),
        || [zero, zero],
        || {
            br(
                T3.lt(zero),
                || [T0 + T3 / p.k1ox, CoxWLcen],
                || {
                    let t1 = (T0 * T0 + T3).sqrt();
                    [t1, CoxWLcen * T0 / t1]
                },
            )
        },
    );
    let Qsub0 = CoxWLcen * p.k1ox * (T1 - T0);
    let QovCox = Qsub0 / Coxeff;
    let dQsub0_dVg = T2 * (c.dVgs_eff_dVg - dVfbeff_dVg - c.dVgsteff_dVg) + QovCox * dCoxeff_dVg;
    let dQsub0_dVd = -T2 * c.dVgsteff_dVd;
    let dQsub0_dVb = -T2 * (dVfbeff_dVb + c.dVbseffCV_dVb + c.dVgsteff_dVb) + QovCox * dCoxeff_dVb;

    // gate-bias dependent delta Phis
    let Vtm = c.Vtm;
    let [Denomi, T0] = br(
        p.k1ox.le(zero),
        || [p.moin * 0.25 * Vtm, p.sqrt_phi * 0.5],
        || [p.moin * Vtm * p.k1ox * p.k1ox, p.k1ox * p.sqrt_phi],
    );
    let Vgsteff = c.Vgsteff;
    let T1 = T0 * 2.0 + Vgsteff;
    let DeltaPhi = Vtm * (T1 * Vgsteff / Denomi + 1.0).log_m(fx);
    let dDeltaPhi_dVg = Vtm * 2.0 * (T1 - T0) / (Denomi + T1 * Vgsteff);
    // VgDP = Vgsteff - DeltaPhi (v3.3 smoothing) and its gate derivative
    let (VgDP, dVgDP_dVg) = if f.vgdp {
        let t0 = Vgsteff - DeltaPhi - 0.001;
        let dt0_dvg = dDeltaPhi_dVg.rsub(1.0);
        let t1 = (t0 * t0 + Vgsteff * 0.004).sqrt();
        (
            (t0 + t1) * 0.5,
            (dt0_dvg + (t0 * dt0_dvg + 0.002) / t1) * 0.5,
        )
    } else {
        (Vgsteff - DeltaPhi, dDeltaPhi_dVg.rsub(1.0))
    };

    let T3 = (c.Vth - vfbzb - p.phi) * 4.0;
    let Tox = Tox + Tox;
    let [T0, dT0_dVd, dT0_dVb] = br(
        T3.ge(zero),
        || {
            [
                (Vgsteff + T3) / Tox,
                (c.dVgsteff_dVd + c.dVth_dVd * 4.0) / Tox,
                (c.dVgsteff_dVb + c.dVth_dVb * 4.0) / Tox,
            ]
        },
        || {
            [
                (Vgsteff + 1.0e-20) / Tox,
                c.dVgsteff_dVd / Tox,
                c.dVgsteff_dVb / Tox,
            ]
        },
    );
    let tmp = (T0.log_m(fx) * 0.7).exp_m(fx);
    let T1 = tmp + 1.0;
    let T2 = tmp * 0.7 / (T0 * Tox);
    let Tcen = T1.rdiv(1.9e-9);
    let dTcen_dVg = T2 * -1.9e-9 / T1 / T1;
    let dTcen_dVd = Tox * dTcen_dVg;
    let dTcen_dVb = dTcen_dVd * dT0_dVb;
    let dTcen_dVd = dTcen_dVd * dT0_dVd;
    let dTcen_dVg = dTcen_dVg * c.dVgsteff_dVg;
    let Ccen = Tcen.rdiv(EPSSI);
    let T0 = Coxp / (Coxp + Ccen);
    let Coxeff = T0 * Ccen;
    let T1 = -Ccen / Tcen;
    let dCoxeff_dVg = T0 * T0 * T1;
    let dCoxeff_dVd = dCoxeff_dVg * dTcen_dVd;
    let dCoxeff_dVb = dCoxeff_dVg * dTcen_dVb;
    let dCoxeff_dVg = dCoxeff_dVg * dTcen_dVg;
    let CoxWLcen = CoxWL * Coxeff / Cox;

    let AbulkCV = c.Abulk0 * p.abulk_cv_factor;
    let dAbulkCV_dVb = p.abulk_cv_factor * c.dAbulk0_dVb;
    let (VdseffCV, dVdseffCV_dVg, dVdseffCV_dVd, dVdseffCV_dVb) = if f.vgdp {
        // v3.3
        let VdsatCV = VgDP / AbulkCV;
        let t0 = VdsatCV - c.Vds - DELTA_4;
        let dt0_dvg = dVgDP_dVg / AbulkCV;
        let dt0_dvb = -VdsatCV * dAbulkCV_dVb / AbulkCV;
        let t1 = (t0 * t0 + VdsatCV * 4.0 * DELTA_4).sqrt();
        let dt1_dvg = (t0 + DELTA_4 + DELTA_4) / t1;
        let dt1_dvd = -t0 / t1;
        let dt1_dvb = dt1_dvg * dt0_dvb;
        let dt1_dvg = dt1_dvg * dt0_dvg;
        let [v, dg, dd, db] = br(
            t0.ge(zero),
            || {
                [
                    VdsatCV - (t0 + t1) * 0.5,
                    (dt0_dvg - dt1_dvg) * 0.5,
                    dt1_dvd.rsub(1.0) * 0.5,
                    (dt0_dvb - dt1_dvb) * 0.5,
                ]
            },
            || {
                let t3 = (t1 - t0).rdiv(DELTA_4 + DELTA_4);
                let t4 = t3.rsub(1.0);
                let t5 = VdsatCV * t3 / (t1 - t0);
                [
                    VdsatCV * t4,
                    dt0_dvg * t4 + t5 * (dt1_dvg - dt0_dvg),
                    t5 * (dt1_dvd + 1.0),
                    dt0_dvb * t5.rsub(1.0) + t5 * dt1_dvb,
                ]
            },
        );
        (v, dg, dd, db)
    } else {
        let VdsatCV = (Vgsteff - DeltaPhi) / AbulkCV;
        let V4 = VdsatCV - c.Vds - DELTA_4;
        let t0 = (V4 * V4 + VdsatCV * 4.0 * DELTA_4).sqrt();
        let v = VdsatCV - (V4 + t0) * 0.5;
        let t1 = (V4 / t0 + 1.0) * 0.5;
        let t2 = t0.rdiv(DELTA_4);
        let t3 = (t1.rsub(1.0) - t2) / AbulkCV;
        let t4 = t3 * dDeltaPhi_dVg.rsub(1.0);
        (v, t4, t1, -t3 * VdsatCV * dAbulkCV_dVb)
    };
    let vz = c.Vds.eq(zero);
    let VdseffCV = T::sel(vz, zero, VdseffCV);
    let dVdseffCV_dVg = T::sel(vz, zero, dVdseffCV_dVg);
    let dVdseffCV_dVb = T::sel(vz, zero, dVdseffCV_dVb);

    let T0 = AbulkCV * VdseffCV;
    let T1 = VgDP;
    let T2 = (T1 - T0 * 0.5 + 1.0e-20) * 12.0;
    let T3 = T0 / T2;
    let T4 = (T3 * 12.0 * T3).rsub(1.0);
    let T5 = AbulkCV * (T0 * 6.0 * (T1 * 4.0 - T0) / (T2 * T2) - 0.5);
    let T6 = T5 * VdseffCV / AbulkCV;
    let qgate = CoxWLcen * (T1 - T0 * T3.rsub(0.5));
    let qinoi = qgate;
    let _ = qinoi;
    let QovCox = qgate / Coxeff;
    let Cgg1 = CoxWLcen * (T4 * dVgDP_dVg + T5 * dVdseffCV_dVg);
    let Cgd1 = CoxWLcen * T5 * dVdseffCV_dVd + Cgg1 * c.dVgsteff_dVd + QovCox * dCoxeff_dVd;
    let Cgb1 = CoxWLcen * (T5 * dVdseffCV_dVb + T6 * dAbulkCV_dVb)
        + Cgg1 * c.dVgsteff_dVb
        + QovCox * dCoxeff_dVb;
    let Cgg1 = Cgg1 * c.dVgsteff_dVg + QovCox * dCoxeff_dVg;
    let T7 = AbulkCV.rsub(1.0);
    let T8 = T2 * T2;
    let T9 = T7 * 12.0 * T0 * T0 / (T8 * AbulkCV);
    let T10 = T9 * dVgDP_dVg;
    let T11 = -T7 * T5 / AbulkCV;
    let T12 = -(T9 * T1 / AbulkCV + VdseffCV * (T0 / T2).rsub(0.5));
    let qbulk = CoxWLcen * T7 * (VdseffCV * 0.5 - T0 * VdseffCV / T2);
    let QovCox = qbulk / Coxeff;
    let Cbg1 = CoxWLcen * (T10 + T11 * dVdseffCV_dVg);
    let Cbd1 = CoxWLcen * T11 * dVdseffCV_dVd + Cbg1 * c.dVgsteff_dVd + QovCox * dCoxeff_dVd;
    let Cbb1 = CoxWLcen * (T11 * dVdseffCV_dVb + T12 * dAbulkCV_dVb)
        + Cbg1 * c.dVgsteff_dVb
        + QovCox * dCoxeff_dVb;
    let Cbg1 = Cbg1 * c.dVgsteff_dVg + QovCox * dCoxeff_dVg;
    let [qsrc, Csg, Csd, Csb] = match f.xpart {
        2 => {
            let qs = -CoxWLcen * (T1 / 2.0 + T0 / 4.0 - T0 * 0.5 * T0 / T2);
            let QovCox = qs / Coxeff;
            let t2 = T2 + T2;
            let t3 = t2 * t2;
            let t7 = -((T0 * 12.0 * (T1 * 4.0 - T0) / t3).rsub(0.25));
            let t4 = -(T0 * 24.0 * T0 / t3 + 0.5) * dVgDP_dVg;
            let t5 = t7 * AbulkCV;
            let t6 = t7 * VdseffCV;
            let csg = CoxWLcen * (t4 + t5 * dVdseffCV_dVg);
            let csd = CoxWLcen * t5 * dVdseffCV_dVd + csg * c.dVgsteff_dVd + QovCox * dCoxeff_dVd;
            let csb = CoxWLcen * (t5 * dVdseffCV_dVb + t6 * dAbulkCV_dVb)
                + csg * c.dVgsteff_dVb
                + QovCox * dCoxeff_dVb;
            [qs, csg * c.dVgsteff_dVg + QovCox * dCoxeff_dVg, csd, csb]
        }
        0 => {
            let t2 = T2 / 12.0;
            let t3 = CoxWLcen * 0.5 / (t2 * t2);
            let t4 =
                T1 * (T0 * 2.0 * T0 / 3.0 + T1 * (T1 - T0 * 4.0 / 3.0)) - T0 * 2.0 * T0 * T0 / 15.0;
            let qs = -t3 * t4;
            let QovCox = qs / Coxeff;
            let t8 = T1 * (4.0 / 3.0) * (T1 - T0) + T0 * 0.4 * T0;
            let t5 = qs * -2.0 / t2 - t3 * (T1 * (T1 * 3.0 - T0 * 8.0 / 3.0) + T0 * 2.0 * T0 / 3.0);
            let t6 = AbulkCV * (qs / t2 + t3 * t8);
            let t7 = t6 * VdseffCV / AbulkCV;
            let csg = t5 * dVgDP_dVg + t6 * dVdseffCV_dVg;
            let csd = csg * c.dVgsteff_dVd + t6 * dVdseffCV_dVd + QovCox * dCoxeff_dVd;
            let csb = csg * c.dVgsteff_dVb
                + t6 * dVdseffCV_dVb
                + t7 * dAbulkCV_dVb
                + QovCox * dCoxeff_dVb;
            [qs, csg * c.dVgsteff_dVg + QovCox * dCoxeff_dVg, csd, csb]
        }
        _ => [qgate * -0.5, Cgg1 * -0.5, Cgd1 * -0.5, Cgb1 * -0.5],
    };
    let qgate = qgate + (Qac0 + Qsub0 - qbulk);
    let qbulk = qbulk - (Qac0 + Qsub0);
    o.qgate = qgate;
    o.qbulk = qbulk;
    o.qdrn = -(qgate + qbulk + qsrc);
    let Cbg = Cbg1 - dQac0_dVg - dQsub0_dVg;
    let Cbd = Cbd1 - dQsub0_dVd;
    let Cbb = Cbb1 - dQac0_dVb - dQsub0_dVb;
    let Cgg = Cgg1 - Cbg;
    let Cgd = Cgd1 - Cbd;
    let Cgb = Cgb1 - Cbb;
    finish_caps(
        o,
        [
            Cgg,
            Cgd,
            Cgb * c.dVbseff_dVb,
            Cbg,
            Cbd,
            Cbb * c.dVbseff_dVb,
            Csg,
            Csd,
            Csb * c.dVbseff_dVb,
        ],
    );
}
