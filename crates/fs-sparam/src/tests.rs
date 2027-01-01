//! Closed forms, identities and every NaN rule.

use crate::check::{self, Verdict, clockwise_share};
use crate::convert::*;
use crate::deembed::{Fixture, deembed};
use crate::dense::{self, NAN, ONE, ZERO, abs, add, conj, div, identity, matmul, mul, scale, sub};
use crate::mixed::Pairing;
use crate::noise::*;
use crate::twoport::*;
use crate::{C64, Mode, NPort};

pub(crate) fn c(re: f64, im: f64) -> C64 {
    C64::new(re, im)
}
pub(crate) fn re(v: &[f64]) -> Vec<C64> {
    v.iter().map(|x| c(*x, 0.0)).collect()
}
pub(crate) fn cis(phi: f64) -> C64 {
    let (s, k) = fs_libm::sincos(phi);
    c(k, s)
}
#[track_caller]
pub(crate) fn near(a: &[C64], b: &[C64], tol: f64) {
    assert_eq!(a.len(), b.len());
    for (x, y) in a.iter().zip(b) {
        let e = abs(sub(*x, *y));
        assert!(e <= tol, "{x:?} != {y:?} (error {e:e})");
    }
}
#[track_caller]
pub(crate) fn close(a: f64, b: f64, rel: f64) {
    assert!((a - b).abs() <= rel * b.abs(), "{a:?} != {b:?}");
}
pub(crate) fn all_nan(m: &[C64]) -> bool {
    m.iter().all(|x| x.re.is_nan() && x.im.is_nan())
}

/// Reproducible random matrices with entries in the square of half width `w`.
pub(crate) struct Rnd(pub(crate) u64);
impl Rnd {
    pub(crate) fn u(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 11) as f64 / (1u64 << 52) as f64 - 1.0
    }
    pub(crate) fn mat(&mut self, n: usize, w: f64) -> Vec<C64> {
        (0..n * n).map(|_| c(w * self.u(), w * self.u())).collect()
    }
    pub(crate) fn res(&mut self, n: usize) -> Vec<f64> {
        (0..n).map(|_| 150.0 + 145.0 * self.u()).collect()
    }
}

/// Matched T attenuator, power loss `l`, in 50 ohm: S, Z.
pub(crate) fn pad(db: f64) -> (Vec<C64>, Vec<C64>) {
    let k = fs_libm::pow(10.0, db / 20.0);
    let r1 = 50.0 * (k - 1.0) / (k + 1.0);
    let r2 = 100.0 * k / (k * k - 1.0);
    (
        re(&[0.0, 1.0 / k, 1.0 / k, 0.0]),
        re(&[r1 + r2, r2, r2, r1 + r2]),
    )
}

/// Lossless line, impedance `z`, phase `phi`, in `r` ohm on both sides.
pub(crate) fn line(z: f64, phi: f64, r: f64) -> Vec<C64> {
    let g = (z - r) / (z + r);
    let x = cis(-phi);
    let x2 = mul(x, x);
    let d = sub(ONE, scale(x2, g * g));
    let a = div(scale(sub(ONE, x2), g), d);
    let b = div(scale(x, 1.0 - g * g), d);
    vec![a, b, b, a]
}

// ---- conversions ----

#[test]
fn closed_forms() {
    let r = [50.0, 50.0];
    for db in [3.0, 10.0, 20.0] {
        let (s, z) = pad(db);
        near(&s_to_z(&s, &r), &z, 1e-11);
        near(&to_s(Kind::Z, &z, &r).unwrap(), &s, 1e-15);
    }
    // series 100 ohm between 50 and 75 ohm: no Z
    let (r, t) = ([50.0, 75.0], 225.0);
    let q = 2.0 * 3750f64.sqrt() / t;
    let s = re(&[1.0 - 100.0 / t, q, q, 1.0 - 150.0 / t]);
    near(&s_to_y(&s, &r), &re(&[0.01, -0.01, -0.01, 0.01]), 1e-16);
    assert!(all_nan(&s_to_z(&s, &r)));
    near(&s_to_h(&s, &r), &re(&[100.0, 1.0, -1.0, 0.0]), 1e-13);
    // shunt 100 ohm: no Y
    let r = [50.0, 50.0];
    let s = re(&[-0.2, 0.8, 0.8, -0.2]);
    near(&s_to_z(&s, &r), &re(&[100.0; 4]), 1e-12);
    assert!(all_nan(&s_to_y(&s, &r)));
    near(&s_to_h(&s, &r), &re(&[0.0, 1.0, -1.0, 0.01]), 1e-14);
    // ideal transformer 3:1: neither Z nor Y, but H
    let s = re(&[0.8, 0.6, 0.6, -0.8]);
    assert!(all_nan(&s_to_z(&s, &r)) && all_nan(&s_to_y(&s, &r)));
    near(&s_to_h(&s, &r), &re(&[0.0, 3.0, -3.0, 0.0]), 1e-14);
    // gyrator 50 ohm: Z = [0 -50; 50 0]
    let s = re(&[0.0, -1.0, 1.0, 0.0]);
    near(&s_to_z(&s, &r), &re(&[0.0, -50.0, 50.0, 0.0]), 1e-13);
    // through: no Z, no Y; open: no H
    let s = re(&[0.0, 1.0, 1.0, 0.0]);
    assert!(all_nan(&s_to_z(&s, &r)) && all_nan(&s_to_y(&s, &r)));
    assert!(all_nan(&s_to_h(&re(&[1.0, 0.0, 0.0, 1.0]), &r)));
}

#[test]
fn round_trips_and_inverses() {
    let mut g = Rnd(1);
    for n in 1..=6 {
        for _ in 0..40 {
            let (s, r) = (g.mat(n, 0.45), g.res(n));
            let (z, y) = (s_to_z(&s, &r), s_to_y(&s, &r));
            if all_nan(&z) || all_nan(&y) {
                continue;
            }
            near(&to_s(Kind::Z, &z, &r).unwrap(), &s, 1e-11);
            near(&to_s(Kind::Y, &y, &r).unwrap(), &s, 1e-11);
            near(&matmul(n, &z, &y), &identity(n), 1e-9);
            // renormalization: there and back, and against the way through Z
            let rn = g.res(n);
            let (sn, _) = renormalize_matrix(&s, None, &r, &rn);
            near(&sn, &to_s(Kind::Z, &z, &rn).unwrap(), 1e-11);
            near(&renormalize_matrix(&sn, None, &rn, &r).0, &s, 1e-11);
        }
    }
    // H and G = H^-1
    for _ in 0..100 {
        let (s, r) = (g.mat(2, 0.4), g.res(2));
        let h = s_to_h(&s, &r);
        near(&to_s(Kind::H, &h, &r).unwrap(), &s, 1e-12);
        let gg = dense::solve_left(2, &h, &identity(2)).unwrap();
        near(&to_s(Kind::G, &gg, &r).unwrap(), &s, 1e-10);
    }
}

#[test]
fn extreme_impedances_keep_their_s() {
    // 1e16 ohm next to 1 mOhm: the rows differ by 19 decades, S is still regular
    let r = [50.0, 50.0];
    let s = to_s(Kind::Z, &re(&[1e16, 0.0, 0.0, 1e-3]), &r).unwrap();
    near(&s, &re(&[1.0, 0.0, 0.0, -0.99996000079998]), 1e-13);
    // -50 ohm in 50 ohm: no S
    assert!(to_s(Kind::Z, &re(&[-50.0]), &[50.0]).is_none());
    assert!(to_s(Kind::H, &re(&[1.0]), &[50.0]).is_none());
}

#[test]
fn input_impedance() {
    near(&[z_in(c(0.5, 0.0), 50.0)], &[c(150.0, 0.0)], 1e-12);
    near(&[y_in(c(0.5, 0.0), 50.0)], &[c(1.0 / 150.0, 0.0)], 1e-17);
    assert!(all_nan(&[z_in(ONE, 50.0), y_in(c(-1.0, 0.0), 50.0)]));
}

#[test]
fn renormalize_line_and_noise() {
    // a 75 ohm line is matched in 75 ohm
    let p = NPort::new(vec![1e9], vec![50.0; 2], line(75.0, 0.7, 50.0)).unwrap();
    let q = p.renormalize(&[75.0, 75.0]).unwrap();
    near(q.s(), &[ZERO, cis(-0.7), cis(-0.7), ZERO], 1e-15);
    assert_eq!(p.renormalize(&[50.0, 50.0]).unwrap(), p);
    assert!(p.renormalize(&[50.0]).is_err() && p.renormalize(&[50.0, 0.0]).is_err());
    // the noise waves of a passive network follow Bosma's formula in every reference system
    let s = to_s(Kind::Z, &pad(6.0).1, &[50.0, 50.0]).unwrap();
    let w = passive_waves(2, &s, 300.0);
    let (sn, cn) = renormalize_matrix(&s, Some(&w), &[50.0, 50.0], &[20.0, 130.0]);
    near(&cn.unwrap(), &passive_waves(2, &sn, 300.0), 1e-35);
}

#[test]
fn renormalized_noise_parameters_agree() {
    let mut g = Rnd(7);
    for _ in 0..50 {
        let (s, l) = (g.mat(2, 0.5), g.mat(2, 1e-10));
        let w = dense::congruence(2, &l, &identity(2));
        let p = NPort::new(vec![1e9], vec![50.0, 50.0], s).unwrap();
        let p = p.with_waves(w).unwrap().tabulate_noise().unwrap();
        // the table converted, and the table made from the converted waves
        let q = p.renormalize(&[20.0, 80.0]).unwrap();
        let t = q.clone().tabulate_noise().unwrap();
        let (a, b) = (q.noise()[0], t.noise()[0]);
        close(a.nfmin_db, b.nfmin_db, 1e-9);
        close(a.rn, b.rn, 1e-9);
        near(&[a.gopt], &[b.gopt], 1e-9);
    }
}

// ---- two-ports ----

#[test]
fn stability_special_cases() {
    // unilateral amplifier: no reverse transmission
    let s = [c(0.6, 0.3), ZERO, c(0.0, 4.0), c(0.5, -0.2)];
    let x = stability(&s);
    let (a2, e2) = (0.45, 0.29);
    assert_eq!((x.k, x.msg), (f64::INFINITY, f64::INFINITY));
    close(x.mu1, 1.0 / f64::sqrt(e2), 1e-14);
    close(x.mu2, 1.0 / f64::sqrt(a2), 1e-14);
    close(x.mag, 16.0 / ((1.0 - a2) * (1.0 - e2)), 1e-14);
    assert_eq!(x.gmax, x.mag);
    // the classic form where S12 is there
    let s = [c(0.3, 0.1), c(0.05, 0.02), c(2.0, 1.0), c(0.2, -0.4)];
    let x = stability(&s);
    assert!(x.mu1 > 1.0 && x.mu2 > 1.0 && x.k > 1.0);
    close(x.mag, x.msg * (x.k - (x.k * x.k - 1.0).sqrt()), 1e-12);
    // potentially unstable: MSG
    let x = stability(&[c(0.9, 0.1), c(0.1, 0.0), c(5.0, 0.0), c(0.7, 0.0)]);
    assert!(x.mu1 < 1.0 && x.mag.is_nan());
    assert_eq!(x.gmax, x.msg);
    // no forward transmission: no gain, but no NaN either
    let x = stability(&re(&[0.1, 0.0, 0.0, 0.1]));
    assert_eq!((x.mag, x.gmax), (0.0, 0.0));
}

#[test]
fn gains_and_vswr() {
    let s = [c(0.3, 0.1), c(0.05, 0.02), c(2.0, 1.0), c(0.2, -0.4)];
    let g = gains(&s, ZERO, ZERO);
    close(g.gt, 5.0, 1e-15);
    close(g.ga, 5.0 / (1.0 - 0.2), 1e-14);
    close(g.gp, 5.0 / (1.0 - 0.1), 1e-14);
    // GT = GA with the conjugate match at the output, = GP with the one at the input
    let (gs, gl) = (c(0.2, 0.3), c(-0.1, 0.25));
    let out = conj(gamma_out(&s, gs));
    close(gains(&s, gs, out).gt, gains(&s, gs, gl).ga, 1e-13);
    let inp = conj(gamma_in(&s, gl));
    close(gains(&s, inp, gl).gt, gains(&s, gs, gl).gp, 1e-13);
    // reflection above 1: not defined
    let g = gains(&re(&[1.2, 0.0, 2.0, 1.1]), ZERO, ZERO);
    assert!(g.ga.is_nan() && g.gp.is_nan());
    assert_eq!(vswr(ZERO), 1.0);
    close(vswr(c(0.0, 0.5)), 3.0, 1e-15);
    assert_eq!(vswr(ONE), f64::INFINITY);
}

#[test]
fn delay_of_a_line() {
    let td = 1e-9;
    let f: Vec<f64> = (0..50).map(|k| 1e7 * (k + 1) as f64).collect();
    let s = (f.iter())
        .flat_map(|f| line(50.0, 2.0 * std::f64::consts::PI * f * td, 50.0))
        .collect();
    let p = NPort::new(f, vec![50.0; 2], s).unwrap();
    let d = group_delay(&p, 1, 0);
    assert_eq!((d.f.len(), d.coarse), (49, 0));
    d.delay.iter().for_each(|x| close(*x, td, 1e-12));
    // S11 = 0: no phase
    assert!(group_delay(&p, 0, 0).delay.iter().all(|x| x.is_nan()));
    let p = NPort::new(vec![0.0, 4e8], vec![50.0], vec![ONE, cis(-2.5)]).unwrap();
    assert_eq!(group_delay(&p, 0, 0).coarse, 1);
}

// ---- noise ----

#[test]
fn attenuator_noise_figure() {
    for db in [3.0, 10.0, 20.0] {
        let (s, _) = pad(db);
        let loss = fs_libm::pow(10.0, db / 10.0);
        // at 290 K the noise figure is the loss; at 27 C a little more
        for t in [290.0, 300.15] {
            let x = noise(&s, &passive_waves(2, &s, t), 50.0);
            close(x.f, 1.0 + (loss - 1.0) * t / 290.0, 1e-13);
            close(x.fmin, x.f, 1e-13);
            near(&[x.gopt], &[ZERO], 1e-13);
        }
    }
}

#[test]
fn noise_parameters_of_a_known_circuit() {
    // Amplifier (S11 = S12 = 0 in 50 ohm is not needed: any S with S21) behind a series noise
    // voltage e^2 = 4 k T0 Re at the input: F(Rs) = 1 + Re/Rs, Rn = Re, Fmin = 1, gopt = 1 (open).
    // With the input open to the noise source, V1' = V1 + e: b = S a + c with
    // c = (S - 1) q^-1 e/2 for port 1.
    let (s, re_) = (
        [c(0.4, -0.3), c(0.02, 0.01), c(3.0, 2.0), c(0.1, 0.5)],
        17.0,
    );
    let k = scale(ONE, 0.5 / 50f64.sqrt());
    let c1 = mul(sub(s[0], ONE), k);
    let c2 = mul(s[2], k);
    let e2 = 4.0 * BOLTZ * T0 * re_;
    let w = [
        scale(mul(c1, conj(c1)), e2),
        scale(mul(c1, conj(c2)), e2),
        scale(mul(c2, conj(c1)), e2),
        scale(mul(c2, conj(c2)), e2),
    ];
    let x = noise(&s, &w, 50.0);
    close(x.f, 1.0 + re_ / 50.0, 1e-12);
    close(x.rn, re_, 1e-12);
    close(x.fmin, 1.0, 1e-7);
    near(&[x.gopt], &[ONE], 1e-6);
}

#[test]
fn four_parameter_form_and_its_inverse() {
    let mut g = Rnd(3);
    for _ in 0..200 {
        let (s, l) = (g.mat(2, 0.8), g.mat(2, 1e-10));
        let w = dense::congruence(2, &l, &identity(2));
        let x = noise(&s, &w, 50.0);
        // direct evaluation of the noise factor for a source reflection
        let gs = c(0.6 * g.u(), 0.6 * g.u());
        // c1 is reflected by the source and reaches port 2 through a = gs b1
        let t = div(mul(s[2], gs), sub(ONE, mul(s[0], gs)));
        let own = add(c(w[3].re, 0.0), scale(mul(t, conj(t)), w[0].re)).re + 2.0 * mul(t, w[1]).re;
        let u = div(s[2], sub(ONE, mul(s[0], gs)));
        let src = mul(u, conj(u)).re * (1.0 - mul(gs, conj(gs)).re) * BOLTZ * T0;
        close(noise_factor(&x, 50.0, gs), 1.0 + own / src, 1e-9);
        close(noise_factor(&x, 50.0, ZERO), x.f, 1e-9);
        assert!(x.fmin <= x.f * (1.0 + 1e-12));
        near(
            &waves_from_parameters(&s, x.fmin, x.gopt, x.rn, 50.0),
            &w,
            1e-28,
        );
    }
    assert!(noise_factor(&noise(&pad(3.0).0, &[ZERO; 4], 50.0), 50.0, ONE).is_nan());
    let x = noise(
        &re(&[0.1, 0.5, 0.0, 0.1]),
        &re(&[1e-21, 0.0, 0.0, 1e-21]),
        50.0,
    );
    assert!(x.f == f64::INFINITY && x.fmin.is_nan() && x.rn.is_nan());
}

// ---- mixed mode, de-embedding, checks ----

#[test]
fn mixed_mode_equals_mode_impedances() {
    let mut g = Rnd(11);
    let s = g.mat(4, 0.4);
    let z = s_to_z(&s, &[50.0; 4]);
    let p = NPort::new(vec![1.0], vec![50.0; 4], s.clone()).unwrap();
    let m = p
        .mixed(&[Pairing::Pair(0, 2), Pairing::Pair(1, 3)])
        .unwrap();
    assert_eq!(m.z0(), [100.0, 100.0, 25.0, 25.0]);
    assert_eq!(m.names(), ["d1", "d2", "c1", "c2"]);
    // V = K v, I = K^-T i from the definitions of the mode voltages and currents
    let k = re(&[
        1.0, 0.0, -1.0, 0.0, 0.0, 1.0, 0.0, -1.0, 0.5, 0.0, 0.5, 0.0, 0.0, 0.5, 0.0, 0.5,
    ]);
    let zm = matmul(4, &matmul(4, &k, &z), &dense::transpose(4, &k));
    near(m.s(), &to_s(Kind::Z, &zm, m.z0()).unwrap(), 1e-13);
    let back = m.single_ended().unwrap();
    near(back.s(), &s, 1e-15);
    assert_eq!(back.z0(), [50.0; 4]);
    // three ports, one of them single-ended
    let p3 = NPort::new(vec![1.0], vec![50.0, 75.0, 50.0], g.mat(3, 0.4)).unwrap();
    let m3 = p3
        .mixed(&[Pairing::Single(1), Pairing::Pair(2, 0)])
        .unwrap();
    assert_eq!(m3.names(), ["d2", "c2", "s1"]);
    assert_eq!(m3.z0(), [100.0, 25.0, 75.0]);
    // errors
    let e = p3
        .mixed(&[Pairing::Pair(0, 1), Pairing::Single(2)])
        .unwrap_err();
    assert!(e.msg.contains("renormalize"), "{e}");
    assert!(p.mixed(&[Pairing::Pair(0, 2)]).is_err());
    assert!(
        p.mixed(&[Pairing::Pair(0, 2), Pairing::Pair(1, 2)])
            .is_err()
    );
    assert!(m.mixed(&[Pairing::Single(0)]).is_err());
    let bad = NPort::new(
        m.f().to_vec(),
        vec![100.0, 100.0, 50.0, 25.0],
        m.s().to_vec(),
    )
    .and_then(|p| p.with_modes(m.modes().to_vec()))
    .unwrap();
    assert!(bad.single_ended().is_err());
}

/// Other references for mixed-mode data are those of the lines: the same as the change before the
/// lines are joined to pairs. Lines of 100 and 300 ohm to ground at 75 ohm: reflections 1/7 and 3/5, so
/// Sdd = Scc = (1/7 + 3/5)/2 = 0.3714 and Sdc = (1/7 - 3/5)/2 = -0.2286. (1.1.0 gave both modes 75 ohm.)
#[test]
fn mixed_mode_for_other_lines() {
    let line = |z: f64| (z - 50.0) / (z + 50.0);
    let s = [line(100.0), 0.0, 0.0, line(300.0)].map(|x| C64::new(x, 0.0));
    let p = NPort::new(vec![1e9], vec![50.0; 2], s.to_vec()).unwrap();
    let m = (p.mixed(&[Pairing::Pair(0, 1)]).unwrap())
        .renormalize(&[75.0, 75.0])
        .unwrap();
    assert_eq!(m.z0(), [150.0, 37.5]);
    let (a, b) = (13.0 / 35.0, -8.0 / 35.0);
    let right = [a, b, b, a].map(|x| C64::new(x, 0.0));
    near(m.s(), &right, 1e-15);
    for seed in 0..24 {
        let mut g = Rnd(0x5eed + seed);
        let r = [20.0 + 5.0 * seed as f64, 90.0, 33.0];
        let p = NPort::new(vec![1.0], vec![50.0, 75.0, 50.0], g.mat(3, 0.4)).unwrap();
        let pairs = [Pairing::Pair(2, 0), Pairing::Single(1)];
        // line 1 and line 3 are the pair
        let to = [r[0], r[1], r[0]];
        let first = p.renormalize(&to).and_then(|p| p.mixed(&pairs)).unwrap();
        let last = p.mixed(&pairs).and_then(|p| p.renormalize(&to)).unwrap();
        assert_eq!(first.z0(), last.z0());
        near(last.s(), first.s(), 1e-13);
        let e = (p.mixed(&pairs).unwrap()).renormalize(&r).unwrap_err();
        assert!(e.msg.contains("different reference"), "{e}");
    }
}

/// `Foo + Foi S (1 - Fii S)^-1 Fio` for a fixture with the outer ports first.
fn embed(n: usize, f: &[C64], s: &[C64]) -> Vec<C64> {
    let b = |r: usize, k: usize| -> Vec<C64> {
        (0..n * n)
            .map(|x| f[(r * n + x / n) * 2 * n + k * n + x % n])
            .collect()
    };
    let (oo, oi, io, ii) = (b(0, 0), b(0, 1), b(1, 0), b(1, 1));
    let is = matmul(n, &ii, s);
    let m: Vec<C64> = identity(n)
        .iter()
        .zip(&is)
        .map(|(a, b)| sub(*a, *b))
        .collect();
    let x = dense::solve_right(n, &matmul(n, &oi, s), &m).unwrap();
    let y = matmul(n, &x, &io);
    oo.iter().zip(&y).map(|(a, b)| add(*a, *b)).collect()
}

#[test]
fn deembedding_recovers_the_device() {
    let mut g = Rnd(5);
    for _ in 0..30 {
        // a coupled fixture for ports 1 and 3 of a three-port, its ports in a mixed order
        let (dut, f4) = (g.mat(3, 0.5), g.mat(4, 0.5));
        // as a 6-port (outer 1 2 3, inner 1 2 3) with a through at port 2
        let mut f6 = vec![ZERO; 36];
        let pos = [0, 2, 3, 5];
        for (i, a) in pos.iter().enumerate() {
            for (j, b) in pos.iter().enumerate() {
                f6[a * 6 + b] = f4[i * 4 + j];
            }
        }
        (f6[6 + 4], f6[4 * 6 + 1]) = (ONE, ONE);
        let z0 = vec![50.0, 60.0, 70.0];
        let sm = NPort::new(vec![1e9], z0.clone(), embed(3, &f6, &dut)).unwrap();
        // stored for other reference resistances and in the port order o1, i1, o3, i3
        let fix = NPort::new(vec![1e9], vec![50.0, 70.0, 50.0, 70.0], f4).unwrap();
        let fix = fix.renormalize(&[40.0, 90.0, 33.0, 75.0]).unwrap();
        let fix = fix.permute(&[0, 2, 1, 3]).unwrap();
        let x = Fixture {
            ports: &[0, 2],
            net: &fix,
            outer: &[0, 2],
            inner: &[1, 3],
        };
        let d = deembed(&sm, &[x]).unwrap();
        assert_eq!((d.lost, d.net.z0()), (0, &z0[..]));
        near(
            d.net.s(),
            &dut,
            1e-13 * d.amplification[0].max_(1.0) * 100.0,
        );
        // a second fixture at a used port, a wrong port list, another grid
        assert!(deembed(&sm, &[x, x]).is_err());
        assert!(
            deembed(
                &sm,
                &[Fixture {
                    inner: &[1, 1],
                    ..x
                }]
            )
            .is_err()
        );
        assert!(
            deembed(
                &sm,
                &[Fixture {
                    ports: &[0, 3],
                    ..x
                }]
            )
            .is_err()
        );
        assert!(deembed(&sm, &[Fixture { ports: &[0], ..x }]).is_err());
        let other = NPort::new(vec![1.1e9], fix.z0().to_vec(), fix.s().to_vec()).unwrap();
        assert!(deembed(&sm, &[Fixture { net: &other, ..x }]).is_err());
    }
}

trait MaxExt {
    fn max_(self, o: f64) -> f64;
}
impl MaxExt for f64 {
    fn max_(self, o: f64) -> f64 {
        if self > o { self } else { o }
    }
}

#[test]
fn deembedding_limits() {
    // a device without transmission; fixture loss per side; no transmission at all
    let dut = re(&[0.5, 0.0, 0.0, -0.3]);
    let f = |t: f64| {
        let mut m = vec![ZERO; 16];
        for p in 0..2 {
            (m[p * 4 + p + 2], m[(p + 2) * 4 + p]) = (c(t, 0.0), c(t, 0.0));
        }
        m
    };
    for (t, lost, amp) in [(0.1, 0, 100.0), (1e-6, 1, 1e12), (0.0, 1, f64::INFINITY)] {
        let sm = NPort::new(vec![1.0], vec![50.0; 2], embed(2, &f(t), &dut)).unwrap();
        let fix = NPort::new(vec![1.0], vec![50.0; 4], f(t)).unwrap();
        let x = Fixture {
            ports: &[0, 1],
            net: &fix,
            outer: &[0, 1],
            inner: &[2, 3],
        };
        let d = deembed(&sm, &[x]).unwrap();
        assert_eq!(d.lost, lost);
        if lost == 0 {
            near(d.net.s(), &dut, 1e-13);
            close(d.amplification[0], amp, 1e-12);
        } else {
            assert!(all_nan(d.net.s()) && d.amplification[0] >= 0.99 * amp);
        }
    }
}

#[test]
fn singular_values() {
    assert_eq!(dense::largest_singular_value(2, &[ZERO; 4]), 0.0);
    assert!(dense::largest_singular_value(1, &[NAN]).is_nan());
    close(dense::largest_singular_value(1, &[c(3.0, 4.0)]), 5.0, 1e-15);
    // [1 1; 0 1]: (1 + sqrt 5)/2; tiny and huge scales
    let gold = 0.5 * (1.0 + 5f64.sqrt());
    for k in [1.0, 1e-200, 1e200] {
        let m = re(&[k, k, 0.0, k]);
        close(dense::largest_singular_value(2, &m), gold * k, 1e-14);
    }
    // unitary matrices: products of lines
    let mut g = Rnd(9);
    for _ in 0..20 {
        let u = matmul(2, &line(75.0, g.u(), 50.0), &line(20.0, g.u(), 50.0));
        close(dense::largest_singular_value(2, &u), 1.0, 1e-14);
    }
}

fn line_net(phase: impl Fn(f64) -> f64, points: usize) -> NPort {
    let f: Vec<f64> = (0..points).map(|k| 1e7 + 2.5e7 * k as f64).collect();
    let s = f.iter().flat_map(|f| line(75.0, phase(*f), 50.0)).collect();
    NPort::new(f, vec![50.0; 2], s).unwrap()
}

#[test]
fn quality_checks() {
    let w = 2.0 * std::f64::consts::PI * 1e-9;
    let lim = check::Limits::default();
    let r = check::check(&line_net(|f| w * f, 400), &lim);
    assert_eq!(r.passivity.verdict, Verdict::Pass);
    assert_eq!(r.reciprocity.verdict, Verdict::Pass);
    assert_eq!(r.causality.verdict, Verdict::Pass);
    assert_eq!((r.causality.undecided, r.published.passivity), (0, 100.0));
    assert!(r.causality.value > 99.9);
    // time runs backwards
    let r = check::check(&line_net(|f| -w * f, 400), &lim);
    assert_eq!(r.causality.verdict, Verdict::Fail);
    assert!(r.causality.value < 0.1);
    // 0.4 turns of delay per step: S21 turns more than 90 degrees per point
    let r = check::check(&line_net(|f| 16.0 * w * f, 400), &lim);
    assert_eq!(
        (r.causality.verdict, r.causality.undecided),
        (Verdict::Undecided, 2)
    );
    // S11 turns twice as fast and looks reversed: its value is shown, but gives no verdict
    assert!(r.causality.value < 1.0);
    // gain and no reciprocity at the second of three points
    let mut s = re(&[0.0, 0.5, 0.5, 0.0].repeat(3));
    s[6] = c(1.5, 0.0);
    let p = NPort::new(vec![1.0, 2.0, 3.0], vec![50.0; 2], s.clone()).unwrap();
    let r = check::check(&p, &lim);
    assert_eq!((r.passivity.worst, r.passivity.first), (Some(1), Some(1)));
    assert_eq!((r.passivity.count, r.passivity.verdict), (1, Verdict::Fail));
    close(r.passivity.value, 0.5, 1e-14);
    close(r.reciprocity.value, 1.0, 1e-15);
    // the published passivity: one of three points with (1.5 - 1.00001)/0.1
    assert_eq!(r.published.passivity, 0.0);
    // NaN points are skipped; nothing left: undecided
    s[0] = NAN;
    let p = NPort::new(vec![1.0, 2.0, 3.0], vec![50.0; 2], s).unwrap();
    assert_eq!(check::check(&p, &lim).passivity.worst, Some(1));
    let p = NPort::new(vec![1.0], vec![50.0], vec![NAN]).unwrap();
    assert_eq!(check::check(&p, &lim).passivity.verdict, Verdict::Undecided);
    // a constant with rounding noise does not turn
    let h: Vec<C64> = (0..50)
        .map(|k| c(0.5 + 1e-16 * (k % 3) as f64, 0.0))
        .collect();
    assert_eq!(clockwise_share(&h), Some(100.0));
}

#[test]
fn nport_rules() {
    let ok = |f: &[f64], z: &[f64], n: usize| NPort::new(f.to_vec(), z.to_vec(), vec![ZERO; n]);
    assert!(ok(&[0.0, 1.0], &[50.0], 2).is_ok());
    for (f, z, n) in [
        (&[1.0, 1.0][..], &[50.0][..], 2),
        (&[2.0, 1.0], &[50.0], 2),
        (&[-1.0], &[50.0], 1),
        (&[f64::NAN], &[50.0], 1),
        (&[1.0], &[0.0], 1),
        (&[1.0], &[f64::INFINITY], 1),
        (&[1.0], &[], 0),
        (&[1.0], &[50.0], 2),
    ] {
        assert!(ok(f, z, n).is_err(), "{f:?} {z:?} {n}");
    }
    let p = NPort::new(vec![1.0], vec![50.0, 75.0], re(&[1.0, 2.0, 3.0, 4.0])).unwrap();
    let p = p.with_names(vec!["a".into(), "b".into()]).unwrap();
    let q = p.permute(&[1, 0]).unwrap();
    assert_eq!(q.s(), re(&[4.0, 3.0, 2.0, 1.0]));
    assert_eq!(
        (q.z0(), q.names()),
        (&[75.0, 50.0][..], &["b".to_string(), "a".into()][..])
    );
    assert!(p.permute(&[0, 0]).is_err() && p.permute(&[0]).is_err());
    let d = (Mode::Diff(0, 1), Mode::Common(1, 0));
    assert!(
        p.clone().with_modes(vec![d.0, d.1]).is_err(),
        "pairs differ"
    );
    assert!(p.clone().with_modes(vec![d.0, d.0]).is_err());
    assert!(
        p.with_modes(vec![Mode::Single(0), Mode::Single(2)])
            .is_err()
    );
}

/// The same bits on every platform and in debug and release builds.
#[test]
fn golden_digest() {
    let mut digest = 0xcbf2_9ce4_8422_2325u64;
    // conversions, singular values, noise
    let mut g = Rnd(42);
    let mut put = |v: &[C64]| {
        for x in v {
            for b in [x.re, x.im] {
                // NaN payloads and signs differ between processors
                let b = if b.is_nan() { 1 } else { b.to_bits() };
                digest = (digest ^ b).wrapping_mul(0x100_0000_01b3);
            }
        }
    };
    for n in [1, 2, 3, 5, 8] {
        for _ in 0..20 {
            let (s, r, rn) = (g.mat(n, 0.4), g.res(n), g.res(n));
            put(&s_to_z(&s, &r));
            put(&s_to_y(&s, &r));
            put(&renormalize_matrix(&s, None, &r, &rn).0);
            put(&[c(dense::largest_singular_value(n, &s), 0.0)]);
            if n == 2 {
                put(&s_to_h(&s, &r));
                let x = noise(&s, &passive_waves(2, &s, 300.0), r[0]);
                let y = stability(&s);
                put(&[x.gopt, c(x.fmin, x.rn), c(y.k, y.mu1), c(y.mu2, y.msg)]);
            }
        }
    }
    assert_eq!(format!("{digest:016x}"), "6df2f42f4e997c63");
}

/// Noise of a quiet entry decides nothing, a wrong one above the noise is found.
#[test]
fn causality_of_a_quiet_entry() {
    let mut seed = 1u64;
    let mut normal = || {
        let mut sum = -6.0;
        for _ in 0..12 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            sum += (seed >> 11) as f64 / (1u64 << 53) as f64;
        }
        sum
    };
    // S11 and S22 of `size`, turning by `turn` rad from point to point, S21 a line; noise everywhere
    let mut net = |size: f64, turn: f64, noise: f64| {
        let f: Vec<f64> = (0..250).map(|k| 1e7 + 6e6 * f64::from(k)).collect();
        let mut s = Vec::new();
        for k in 0..250 {
            let at = |a: f64, x: f64| {
                let (sin, cos) = fs_libm::sincos(x * f64::from(k));
                c(a * cos, a * sin)
            };
            for (a, x) in [(size, turn), (0.9, -0.05), (0.9, -0.05), (size, turn)] {
                let z = at(a, x);
                s.push(c(z.re + noise * normal(), z.im + noise * normal()));
            }
        }
        let p = NPort::new(f, vec![50.0; 2], s).unwrap();
        check::check(&p, &check::Limits::default()).causality
    };
    for noise in [0.0, 1e-7, 1e-6, 1e-5, 1e-4] {
        let r = net(5e-4, -0.02, noise).verdict;
        let ok = r == Verdict::Pass || r == Verdict::Undecided && noise > 5e-6;
        assert!(ok, "{noise}: {r:?}");
        // the other way round
        let r = net(5e-4, 0.04, noise).verdict;
        let ok = r == Verdict::Fail || r == Verdict::Undecided && noise > 5e-6;
        assert!(ok, "{noise}: {r:?}");
    }
    // too small to matter, noise or rounding (1e-15, turning the wrong way): the line decides
    for (size, noise) in [(0.0, 1e-6), (1e-15, 0.0)] {
        let r = net(size, 0.04, noise);
        assert_eq!((r.verdict, r.quiet, r.undecided), (Verdict::Pass, 2, 0));
    }
    // steps of 100 degrees and more: not decided, whatever the noise
    for turn in [1.75, 2.3, 3.0, -1.75, -2.3, -3.0] {
        for noise in [0.0, 1e-4, 1e-2] {
            assert_eq!(
                net(0.4, turn, noise).verdict,
                Verdict::Undecided,
                "{turn} {noise}"
            );
        }
    }
}

/// 1 pF in series, S21 wrong by 3e-4 at every point: five times too large at the first one.
#[test]
fn small_capacitor_wrong_at_the_lowest_points() {
    let f: Vec<f64> = (0..250)
        .map(|k| 1e5 * fs_libm::pow(10.0, f64::from(k) / 60.0))
        .collect();
    let mut s = Vec::new();
    for f in &f {
        let x = -1.0 / (std::f64::consts::TAU * f * 1e-12);
        let d = 1e4 + x * x;
        let through = c(1e4 / d, -100.0 * x / d + 3e-4);
        let back = c(x * x / d, 100.0 * x / d);
        s.extend([back, through, through, back]);
    }
    let p = NPort::new(f, vec![50.0; 2], s).unwrap();
    let r = crate::part::part(&p, None).unwrap();
    assert_eq!(r.kind, Some(crate::part::Kind::Capacitor));
    assert!((r.value.unwrap() - 1e-12).abs() < 0.2e-12, "{r:?}");
    assert!(r.remarks[0].starts_with("C differs"), "{r:?}");
}
