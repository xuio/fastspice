//! Tests of circles, embedding, chains, port selection and symmetry.

use crate::circles::{load_circle, noise_circle, source_circle};
use crate::deembed::{Fixture, deembed};
use crate::dense::{ZERO, abs, add, identity, scale};
use crate::embed::{cascade, embed};
use crate::mixed::Pairing;
use crate::noise::{Noise, noise, noise_factor};
use crate::tests::{Rnd, all_nan, c, cis, close, line, near, pad, re};
use crate::twoport::{gamma_in, gamma_out, stability};
use crate::*;

fn on(center: C64, radius: f64, phi: f64) -> C64 {
    add(center, scale(cis(phi), radius))
}

/// On the circle the other reflection has the magnitude 1, the stated side is the stable one, and
/// mu is the distance from the centre of the chart to the unstable region.
#[test]
fn stability_circles() {
    let mut g = Rnd(3);
    let mut sides = [0; 2];
    for _ in 0..300 {
        let s = g.mat(2, 1.2);
        let st = stability(&s);
        type Gamma = fn(&[C64], C64) -> C64;
        for (x, gamma, mu) in [
            (load_circle(&s), gamma_in as Gamma, st.mu1),
            (source_circle(&s), gamma_out as Gamma, st.mu2),
        ] {
            sides[usize::from(x.stable_outside)] += 1;
            for k in 0..5 {
                let phi = k as f64;
                close(abs(gamma(&s, on(x.center, x.radius, phi))), 1.0, 1e-9);
                let out = abs(gamma(&s, on(x.center, 1.001 * x.radius, phi)));
                assert_eq!(out < 1.0, x.stable_outside, "{s:?}");
            }
            let origin_out = abs(x.center) > x.radius;
            if origin_out == x.stable_outside {
                close((abs(x.center) - x.radius).abs(), mu, 1e-9);
            } else {
                assert!(mu < 0.0);
            }
        }
    }
    assert!(sides[0] > 20 && sides[1] > 20, "{sides:?}");
    // unilateral: the pole of the other reflection
    let x = load_circle(&[c(0.5, 0.0), ZERO, c(3.0, 0.0), c(0.8, 0.0)]);
    near(&[x.center], &[c(1.25, 0.0)], 1e-15);
    assert!(x.radius == 0.0 && x.stable_outside);
    // |S22| = |D|: no circle
    let x = load_circle(&re(&[0.0, 0.5, 0.5, 0.25]));
    assert!(x.center.re.is_nan() && x.radius.is_nan());
}

#[test]
fn noise_circles() {
    let mut g = Rnd(9);
    for _ in 0..100 {
        let (s, l) = (g.mat(2, 0.5), g.mat(2, 1e-10));
        let w = dense::congruence(2, &l, &identity(2));
        let p: Noise = noise(&s, &w, 50.0);
        let f = 1.3 * p.fmin;
        let (m, r) = noise_circle(p.fmin, p.gopt, p.rn, 50.0, f).unwrap();
        for k in 0..5 {
            close(noise_factor(&p, 50.0, on(m, r, k as f64)), f, 1e-9);
        }
        let (m, r) = noise_circle(p.fmin, p.gopt, p.rn, 50.0, p.fmin).unwrap();
        assert!(m == p.gopt && r == 0.0);
        assert!(noise_circle(p.fmin, p.gopt, p.rn, 50.0, 0.99 * p.fmin).is_none());
    }
    assert!(noise_circle(1.5, ZERO, 0.0, 50.0, 2.0).is_none());
}

#[test]
fn chains_in_closed_form() {
    let net = |s| NPort::new(vec![1e9], vec![50.0; 2], s).unwrap();
    // attenuators add in dB, lines of one impedance in phase, also through a 75 ohm joint
    let x = cascade(&net(pad(3.0).0), &net(pad(7.0).0)).unwrap();
    near(x.s(), &pad(10.0).0, 1e-15);
    let b = net(line(75.0, 0.4, 50.0))
        .renormalize(&[75.0, 50.0])
        .unwrap();
    let x = cascade(&net(line(75.0, 0.3, 50.0)), &b).unwrap();
    near(x.s(), &line(75.0, 0.7, 50.0), 1e-15);
    assert_eq!(x.z0(), [50.0, 50.0]);
    // names of the outer ports; not two ports; no solution (two open ends facing a pole)
    let named = |n: [&str; 2]| net(pad(3.0).0).with_names(n.map(String::from).to_vec());
    let y = cascade(&named(["a", "b"]).unwrap(), &named(["c", "d"]).unwrap()).unwrap();
    assert_eq!(y.names(), ["a", "d"]);
    let one = NPort::new(vec![1e9], vec![50.0], vec![ZERO]).unwrap();
    assert!(cascade(&one, &x).unwrap_err().msg.contains("two-ports"));
    let open = net(re(&[1.0, 0.0, 0.0, 1.0]));
    assert!(all_nan(cascade(&open, &open).unwrap().s()));
}

/// De-embedding is the exact inverse of a chain and of [`embed`].
#[test]
fn embed_and_deembed() {
    let mut g = Rnd(21);
    for _ in 0..50 {
        let mut net = |n: usize, w: f64| NPort::new(vec![1e9], g.res(n), g.mat(n, w)).unwrap();
        let (a, d, b) = (net(2, 0.6), net(2, 0.6), net(2, 0.6));
        let all = cascade(&cascade(&a, &d).unwrap(), &b).unwrap();
        let x = deembed(
            &all,
            &[
                Fixture {
                    ports: &[0],
                    net: &a,
                    outer: &[0],
                    inner: &[1],
                },
                Fixture {
                    ports: &[1],
                    net: &b,
                    outer: &[1],
                    inner: &[0],
                },
            ],
        )
        .unwrap();
        assert_eq!(x.lost, 0);
        let want = d.renormalize(all.z0()).unwrap();
        near(x.net.s(), want.s(), 1e-12 * (1.0 + x.amplification[0]));
        // a coupled fixture at two ports of a three-port
        let (d, f) = (net(3, 0.5), net(4, 0.5));
        let f = [Fixture {
            ports: &[2, 0],
            net: &f,
            outer: &[3, 0],
            inner: &[1, 2],
        }];
        let x = deembed(&embed(&d, &f).unwrap(), &f).unwrap();
        near(x.net.s(), d.s(), 1e-12 * (1.0 + x.amplification[0]));
    }
}

/// An uncoupled pair of lines: the differential and the common part are the line itself in 2 R
/// and R/2.
#[test]
fn part_of_a_differential_pair() {
    let l = line(60.0, 0.9, 50.0);
    let mut s = vec![ZERO; 16];
    for (i, x) in l.iter().enumerate() {
        for k in 0..2 {
            // line k from port k+1 to port k+3
            s[(i / 2 * 2 + k) * 4 + i % 2 * 2 + k] = *x;
        }
    }
    let p = NPort::new(vec![1e9], vec![50.0; 4], s).unwrap();
    let m = p
        .mixed(&[Pairing::Pair(0, 1), Pairing::Pair(2, 3)])
        .unwrap();
    assert_eq!(
        (m.entry_label(1, 0), m.entry_label(3, 0)),
        ("dd21".into(), "cd21".into())
    );
    let d = m.select(&[0, 1]).unwrap();
    assert!(d.modes().is_empty());
    assert_eq!(
        (d.z0(), d.names()),
        (&[100.0, 100.0][..], &["d1".into(), "d2".into()][..])
    );
    near(d.s(), &line(120.0, 0.9, 100.0), 1e-15);
    near(
        m.select(&[2, 3]).unwrap().s(),
        &line(30.0, 0.9, 25.0),
        1e-15,
    );
    // the labels do not need the names (a file has none)
    let bare = NPort::new(vec![1e9], m.z0().to_vec(), m.s().to_vec()).unwrap();
    let bare = bare.with_modes(m.modes().to_vec()).unwrap();
    assert_eq!(bare.mode_labels(), m.mode_labels());
    assert!(m.select(&[0, 0]).is_err() && m.select(&[4]).is_err());
}

#[test]
fn window_and_symmetry() {
    let s: Vec<C64> = [
        pad(3.0).0,
        re(&[0.1, 0.5, 0.5, 0.3]),
        re(&[0.1, 0.5, 0.4, 0.1]),
    ]
    .concat();
    let q = |f| NoisePoint {
        f,
        nfmin_db: 1.0,
        gopt: ZERO,
        rn: 5.0,
    };
    let p = NPort::new(vec![1.0, 2.0, 3.0], vec![50.0; 2], s).unwrap();
    let p = p.with_noise(vec![q(1.0), q(2.5)]).unwrap();
    let r = p.symmetry(&[1, 0], 0.15).unwrap();
    close(r.value, 0.2, 1e-14);
    assert_eq!((r.worst, r.first, r.count), (Some(1), Some(1), 1));
    let w = p.window(2.0, 3.0).unwrap();
    assert_eq!((w.f(), w.noise()), (&[2.0, 3.0][..], &[q(2.5)][..]));
    assert_eq!(w.at(0), p.at(1));
    assert!(p.window(5.0, 6.0).unwrap().f().is_empty());
    let u = p.renormalize(&[50.0, 60.0]).unwrap();
    assert!(
        u.symmetry(&[1, 0], 1.0)
            .unwrap_err()
            .msg
            .contains("renormalize")
    );
    assert!(p.symmetry(&[0, 0], 1.0).is_err());
    // ten ports: indices with a separator
    let big = NPort::new(vec![1.0], vec![50.0; 10], vec![ZERO; 100]).unwrap();
    assert_eq!(big.entry_label(9, 1), "10_2");
}
