//! OTA unit tests: the static law against LTspice rows (probes tests/decks/front/fe2/ota,
//! values copied from the fixtures), derivatives against finite differences, refusal keys,
//! T0 ≡ T1, NONCON / hold guard, Cout states. The full fixture comparison runs end to end
//! (crates/fs-cli/tests/e2e_ota.rs).

use fs_ir::{InstKind, Param, Value};

use super::law::{self, Law, Mult, Par, Sw};
use crate::api::{Init, IterCx, Mode, Phase, PhaseCx, States, Tier};
use crate::devtest::{Rng, Sim, circuit, inst, run_iter, step_cx};
use crate::testkit::default_run;

fn p(k: &str, v: f64) -> Param {
    Param {
        key: k.into(),
        value: Value::Num(v),
    }
}

fn ota(name: &str, t: &[u32], params: Vec<Param>) -> fs_ir::Instance {
    let mut i = inst(name, InstKind::LtADevice, t);
    i.params.push(Param {
        key: "type".into(),
        value: Value::Str("ota".into()),
    });
    i.params.extend(params);
    i
}

/// Resolve one OTA with the given params (pins: n1=1 n2=2 n3,n4,n5,n6,n8=0, n7=3).
fn cfg(params: Vec<Param>) -> Result<super::config::Cfg, String> {
    let i = ota("a1", &[1, 2, 0, 0, 0, 0, 3, 0], params);
    super::config::resolve(0, &i, &default_run()).map_err(|d| d.key)
}

/// I7 at `v`; a nonzero `V(n3)` means n3 is its own node (multiplier present).
fn i7(params: Vec<Param>, v: [f64; 6]) -> f64 {
    let mut c = cfg(params).unwrap().par;
    if v[2] != 0.0 {
        c.mult = Mult::Lin;
    }
    law::eval(&c, Sw::on(true, false), &v).i7
}

fn close(a: f64, b: f64, rel: f64) -> bool {
    (a - b).abs() <= rel * b.abs() + 1e-19
}

/// Rows of the LTspice probes (I7 at V(n7) = 0.5 V, com = 0, gmin 1e-12 included).
#[test]
fn law_matches_ltspice_rows() {
    let rows: &[(Vec<Param>, [f64; 6], f64)] = &[
        // default Iout 10u, tanh (s_law / p3)
        (
            vec![p("g", 1e-3)],
            [0.005, 0.0, 0.0, 0.0, 0.5, 0.0],
            4.621172072600098e-06,
        ),
        (
            vec![p("g", 1e-3)],
            [-0.005, 0.0, 0.0, 0.0, 0.5, 0.0],
            -4.621171072600098e-06,
        ),
        // linear, Ref
        (
            vec![p("g", 1e-3), p("linear", 1.0)],
            [0.123456, 0.0, 0.0, 0.0, 0.5, 0.0],
            0.0001234560005,
        ),
        (
            vec![p("g", 1e-3), p("linear", 1.0), p("ref", 0.1)],
            [0.3, 0.0, 0.0, 0.0, 0.5, 0.0],
            0.00020000000050000006,
        ),
        // non-asym limits: shifted tanh
        (
            vec![
                p("g", 1e-3),
                p("isrc", 90e-6),
                p("isink", -120e-6),
                p("ref", 0.02),
            ],
            [0.003, 0.0, 0.0, 0.0, 0.5, 0.0],
            -1.8529994474563762e-06,
        ),
        // asym
        (
            vec![
                p("g", 1e-3),
                p("isrc", 90e-6),
                p("isink", -120e-6),
                p("asym", 1.0),
                p("ref", 0.02),
            ],
            [0.003, 0.0, 0.0, 0.0, 0.5, 0.0],
            -1.6800662802067915e-05,
        ),
        // clamp above the default Vhigh = 2
        (
            vec![p("g", 1e-3), p("linear", 1.0)],
            [0.3, 0.0, 0.0, 0.0, 2.1, 0.0],
            0.10030000000210015,
        ),
        (
            vec![p("g", 1e-3), p("linear", 1.0)],
            [0.3, 0.0, 0.0, 0.0, -0.1, 0.0],
            -0.09970000000010001,
        ),
        // epsilon zone and Rclamp
        (
            vec![p("g", 1e-3), p("linear", 1.0), p("epsilon", 0.1)],
            [0.3, 0.0, 0.0, 0.0, -0.05, 0.0],
            -0.01220000000005,
        ),
        (
            vec![
                p("g", 1e-3),
                p("linear", 1.0),
                p("rclamp", 10.0),
                p("epsilon", 0.2),
            ],
            [0.3, 0.0, 0.0, 0.0, -0.1, 0.0],
            -0.002200000000100001,
        ),
        // multiplier and tanh (s_mult)
        (
            vec![p("g", 1e-3)],
            [0.003, 0.0, 2.0, 0.0, 0.5, 0.0],
            5.370496169980353e-06,
        ),
        // Rout, ioffset
        (
            vec![p("g", 1e-3), p("linear", 1.0), p("rout", 1e3)],
            [0.3, 0.0, 0.0, 0.0, 0.5, 0.0],
            0.0008,
        ),
        (
            vec![p("g", 1e-3), p("iout", 100e-6), p("ioffset", 5e-6)],
            [0.003, 0.0, 0.0, 0.0, 0.5, 0.0],
            -2.0008991761179796e-06,
        ),
    ];
    for (k, (ps, v, lt)) in rows.iter().enumerate() {
        let got = i7(ps.clone(), *v);
        assert!(close(got, *lt, 1e-12), "row {k}: {got:e} vs LTspice {lt:e}");
    }
}

#[test]
fn reciprocal_and_mux() {
    let lin = || vec![p("g", 1e-3), p("linear", 1.0)];
    let with = |mut a: Vec<Param>, b: Param| {
        a.push(b);
        a
    };
    // reciprocal=-1m: f = 0.2 -> -5e-3; f in [0, 1m) -> -1; f in (-1m, 0) -> +1
    for (f, factor) in [
        (0.2, -5e-3),
        (0.0, -1.0),
        (5e-4, -1.0),
        (-5e-4, 1.0),
        (-2e-3, 0.5),
    ] {
        let c = cfg(with(lin(), p("reciprocal", -1e-3))).unwrap();
        let mut c = c.par;
        c.mult = Mult::Recip(-1e-3);
        let got = law::eval(&c, Sw::on(true, false), &[0.3, 0.0, f, 0.0, 0.5, 0.0]).i7;
        assert!(close(got, 3e-4 * factor + 5e-13, 1e-12), "{f}: {got:e}");
    }
    // the clip is 1m for any R (reciprocal=2 at f=0.5 is 4)
    let mut c = cfg(with(lin(), p("reciprocal", 2.0))).unwrap().par;
    c.mult = Mult::Recip(2.0);
    let got = law::eval(&c, Sw::on(true, false), &[0.3, 0.0, 0.5, 0.0, 0.5, 0.0]).i7;
    assert!(close(got, 1.2e-3 + 5e-13, 1e-12));
    // rmux: on at m >= 0.5 with factor 1 and the resistor; off below (Rout stays)
    let mut c = cfg(with(lin(), p("rmux", 1e3))).unwrap().par;
    c.mult = Mult::Lin;
    c.gmux = 1e-3;
    for (f, want) in [
        (0.5, 0.0008000000005),
        (0.4999999, 5e-13),
        (2.0, 0.0008000000005),
    ] {
        let got = law::eval(&c, Sw::on(true, false), &[0.3, 0.0, f, 0.0, 0.5, 0.0]).i7;
        assert!(close(got, want, 1e-12), "{f}: {got:e}");
    }
}

#[test]
fn powerup_and_ic_switches() {
    let c = cfg(vec![
        p("g", 1e-3),
        p("isrc", 90e-6),
        p("isink", -120e-6),
        p("ioffset", 1e-6),
    ])
    .unwrap();
    let v = [0.3, 0.0, 0.0, 0.0, 0.5, 0.0];
    // Powerup off: the stage input is 0 (the centre c = -15u stays), Ioffset off
    let off = law::eval(&c.par, Sw::on(false, false), &v).i7;
    assert!(close(off, 15e-6 + 5e-13, 1e-12), "{off:e}");
    // ic=0 at an OP: stage input 0, Ioffset stays
    let ic = law::eval(&c.par, Sw::on(true, true), &v).i7;
    assert!(close(ic, 15e-6 - 1e-6 + 5e-13, 1e-12), "{ic:e}");
}

#[test]
fn defaults_and_limits() {
    let law_of = |ps: Vec<Param>| cfg(ps).unwrap().par.law;
    assert_eq!(law_of(vec![]), Law::Sym { c: 0.0, w: 10e-6 });
    assert_eq!(
        law_of(vec![p("isink", -120e-6)]),
        Law::Sym {
            c: -60e-6,
            w: 60e-6
        }
    );
    assert_eq!(
        law_of(vec![p("isrc", 90e-6)]),
        Law::Sym { c: 0.0, w: 90e-6 }
    );
    match law_of(vec![p("iout", 50e-6), p("isrc", 90e-6)]) {
        Law::Sym { c, w } => assert!(close(c, 20e-6, 1e-15) && close(w, 70e-6, 1e-15)),
        l => panic!("{l:?}"),
    }
    // isource is isrc, last wins
    assert_eq!(
        law_of(vec![p("isource", 10e-6), p("isrc", 30e-6)]),
        Law::Sym { c: 0.0, w: 30e-6 }
    );
    assert_eq!(
        law_of(vec![p("isink", -120e-6), p("asym", 1.0)]),
        Law::Asym {
            src: 0.0,
            snk: 120e-6
        }
    );
    assert_eq!(
        law_of(vec![p("isrc", 90e-6), p("isink", 30e-6), p("asym", 1.0)]),
        Law::Asym {
            src: 90e-6,
            snk: 0.0
        }
    );
    let c = cfg(vec![]).unwrap().par;
    assert_eq!(
        (c.vhigh, c.vlow, c.gcl, c.eps, c.g),
        (2.0, 0.0, 1.0, 0.0, 1.0)
    );
    assert_eq!(c.gout, default_run().gmin);
}

fn tl(key: &str, v: &[f64]) -> Param {
    Param {
        key: key.into(),
        value: Value::List(v.iter().map(|x| Value::Num(*x)).collect()),
    }
}

/// The current table law (probes p1-p4, p9): plain PWL with flat ends,
/// the first segment in the given order with `u <= x[k+1]`, `F = s T(u)` (the multiplier
/// scales the output), `g` and the limits ignored, `s = 0` gives 0.
#[test]
fn table_law() {
    let t = [-1.0, -2e-3, 0.0, 0.5e-3, 1.0, 3e-3, 2.0, 3e-3];
    assert_eq!(law::table(&t, -3.0), (-2e-3, 0.0));
    assert_eq!(law::table(&t, -1.0), (-2e-3, 0.0));
    assert_eq!(law::table(&t, 0.0), (0.5e-3, 2.5e-3));
    assert!(close(law::table(&t, 0.3).0, 1.25e-3, 1e-15));
    assert_eq!(law::table(&t, 5.0), (3e-3, 0.0));
    assert!(law::table(&t, f64::NAN).0.is_nan());
    // unsorted and repeated x (probes p3c, p3f)
    assert_eq!(law::table(&[1.0, 1.0, 0.0, 0.0, 2.0, 1.0], 0.5).0, 1.0);
    assert_eq!(law::table(&[1.0, 1.0, 0.0, 0.0, 2.0, 1.0], 1.5).0, 0.75);
    assert_eq!(
        law::table(&[0.0, 0.0, 1.0, 1.0, 1.0, 2.0, 2.0, 2.0], 1.5).0,
        2.0
    );
    let mut ps = vec![tl("tbl", &t), p("g", 5.0), p("iout", 1e-6), p("asym", 1.0)];
    let c = cfg(ps.clone()).unwrap().par;
    let v = |u: f64, m: f64| [0.0, u, m, 0.0, 0.0, 0.0];
    let o = law::eval(&c, Sw::on(true, false), &v(0.3, 0.0));
    assert!(close(o.i7, -1.25e-3, 1e-15), "{}", o.i7);
    assert!(close(o.d[1], -2.5e-3, 1e-15) && o.d[0] == -o.d[1]);
    // multiplier n3-n4 = 2: twice the table, dI7/dV(n3) = -T(u)
    ps.truncate(1);
    let mut c = cfg(ps).unwrap().par;
    c.mult = Mult::Lin;
    let o = law::eval(&c, Sw::on(true, false), &v(0.3, 2.0));
    assert!(close(o.i7, -2.5e-3, 1e-15), "{}", o.i7);
    assert!(close(o.d[2], -1.25e-3, 1e-15), "{}", o.d[2]);
    // powerup off / ic=0 at the OP: no table current (T(0) = 0.5m is not reported)
    assert_eq!(law::eval(&c, Sw::on(false, false), &v(0.0, 2.0)).i7, 0.0);
    assert_eq!(law::eval(&c, Sw::on(true, true), &v(0.0, 2.0)).i7, 0.0);
    // small signal: gin = s T'(u), multiplier column T(u) (probe p9)
    let d = law::ac(&c, false, &v(0.3, 2.0));
    assert!(close(d[1], -5e-3, 1e-15), "{}", d[1]);
    assert!(close(d[2], -1.25e-3, 1e-15), "{}", d[2]);
}

#[test]
fn refusal_keys() {
    let cases: Vec<(Vec<Param>, &str)> = vec![
        (vec![p("isink", 30e-6), p("asym", 1.0)], "lt:adev:OTA:asym"),
        (vec![p("table", 1.0)], "lt:adev:OTA:value:tbl"),
        (vec![p("tbl", 1.0)], "lt:adev:OTA:value:tbl"),
        (
            vec![tl("tbl", &[0.0, 0.0, 1.0, 1.0]), p("linear", 1.0)],
            "lt:adev:OTA:tbl-linear",
        ),
        (
            vec![tl("tbl", &[0.0, 0.0, 1.0, 1.0, 2.0])],
            "lt:adev:OTA:tbl-pairs",
        ),
        (
            vec![
                tl("tbl", &[0.0, 0.0, 1.0, 1.0]),
                tl("table", &[0.0, 0.0, 1.0, 1.0]),
            ],
            "lt:adev:OTA:tbl-twice",
        ),
        (vec![p("frob", 1.0)], "lt:adev:OTA:param:frob"),
        (vec![p("ic", 0.3)], "lt:adev:OTA:value:ic"),
        (vec![p("rout", -1.0)], "lt:adev:OTA:value:rout"),
        (vec![p("rclamp", -1.0)], "lt:adev:OTA:value:rclamp"),
        (vec![p("epsilon", -0.1)], "lt:adev:OTA:value:epsilon"),
        (vec![p("cout", -1e-12)], "lt:adev:OTA:value:cout"),
        (
            vec![p("vhigh", 1.0), p("vlow", 2.0)],
            "lt:adev:OTA:value:vhigh",
        ),
        (vec![p("vlow", 3.0)], "lt:adev:OTA:value:vhigh"),
        (vec![p("rmux", 0.0)], "lt:adev:OTA:value:rmux"),
        (
            vec![p("g", -1e-3), p("iout", 1e-6), p("asym", 1.0)],
            "lt:adev:OTA:value:g",
        ),
        (
            vec![Param {
                key: "g".into(),
                value: Value::Str("x".into()),
            }],
            "lt:adev:OTA:value:g",
        ),
        (vec![p("g", f64::INFINITY)], "lt:adev:OTA:value:g"),
        // `G=table(0 4u)` is a current table with one pair: LTspice fatal (probe p3e)
        (vec![tl("g", &[0.0, 4e-6])], "lt:adev:OTA:tbl-pairs"),
    ];
    for (ps, key) in cases {
        assert_eq!(cfg(ps.clone()).err().as_deref(), Some(key), "{ps:?}");
    }
    // pins n5, n6 off com
    for (t, key) in [
        ([1, 2, 0, 0, 4, 0, 3, 0], "lt:adev:OTA:pin5"),
        ([1, 2, 0, 0, 0, 4, 3, 0], "lt:adev:OTA:pin6"),
    ] {
        let i = ota("a1", &t, vec![]);
        let e = super::config::resolve(0, &i, &default_run()).unwrap_err();
        assert_eq!(e.key, key);
    }
    // ic=0 with uic
    let mut run = default_run();
    run.uic = true;
    let i = ota("a1", &[1, 2, 0, 0, 0, 0, 3, 0], vec![p("ic", 0.0)]);
    assert_eq!(
        super::config::resolve(0, &i, &run).unwrap_err().key,
        "lt:adev:OTA:ic-uic"
    );
    // accepted no-op keys and forms
    let ok = vec![
        p("vt", 0.5),
        p("tau", 1e-6),
        p("ierr", 1e-3),
        Param {
            key: "eaclk".into(),
            value: Value::Str("a5".into()),
        },
        Param {
            key: "en".into(),
            value: Value::Str("table(freq,1,2)".into()),
        },
        p("ibuck", 1e-6),
        p("ic", 0.0),
    ];
    assert!(cfg(ok).is_ok());
}

fn rand_par(r: &mut Rng) -> Par {
    let law = match (r.next() * 3.0) as u32 {
        0 => Law::Linear,
        1 => Law::Sym {
            c: (r.next() - 0.5) * 1e-4,
            w: 1e-5 + r.next() * 1e-4,
        },
        _ => Law::Asym {
            src: 1e-5 + r.next() * 1e-4,
            snk: 1e-5 + r.next() * 1e-4,
        },
    };
    let mult = match (r.next() * 3.0) as u32 {
        0 => Mult::None,
        1 => Mult::Lin,
        _ => Mult::Recip((r.next() - 0.5) * 4.0),
    };
    Par {
        law,
        g: 1e-4 + r.next() * 2e-3,
        refv: (r.next() - 0.5) * 0.1,
        mult,
        gmux: 0.0,
        ioffset: (r.next() - 0.5) * 1e-5,
        gout: 1e-6 + r.next() * 1e-3,
        vhigh: 1.0 + r.next(),
        vlow: -r.next(),
        gcl: 0.5 + r.next(),
        eps: if r.next() < 0.5 {
            0.0
        } else {
            0.05 + 0.2 * r.next()
        },
    }
}

/// Derivatives against central differences, away from kinks.
#[test]
fn derivatives_match_finite_differences() {
    let mut r = Rng(0x9e3779b97f4a7c15);
    let mut checked = 0;
    for _ in 0..4000 {
        let par = rand_par(&mut r);
        let v: [f64; 6] = [
            (r.next() - 0.5) * 0.2,
            (r.next() - 0.5) * 0.2,
            (r.next() - 0.5) * 3.0,
            (r.next() - 0.5) * 0.5,
            (r.next() - 0.5) * 5.0,
            (r.next() - 0.5) * 0.4,
        ];
        let sw = Sw::on(true, false);
        let o = law::eval(&par, sw, &v);
        for j in 0..6 {
            let h = 1e-7 * fs_spec::fmax(1.0, v[j].abs());
            let (mut a, mut b) = (v, v);
            a[j] += h;
            b[j] -= h;
            let (oa, ob) = (law::eval(&par, sw, &a), law::eval(&par, sw, &b));
            // skip points where a kink or a jump lies inside the stencil
            let vo = |w: &[f64; 6]| w[4] - w[5];
            let near = |x: f64, y: f64, t: f64| (x - t) * (y - t) <= 0.0;
            let (va, vb) = (vo(&a), vo(&b));
            if near(va, vb, par.vhigh)
                || near(va, vb, par.vlow)
                || near(va, vb, par.vhigh + par.eps)
                || near(va, vb, par.vlow - par.eps)
                || near(oa.x, ob.x, 0.0)
                || (a[2] - a[3]).abs() < 2e-3
                || (b[2] - b[3]).abs() < 2e-3
            {
                continue;
            }
            let fd = (oa.i7 - ob.i7) / (2.0 * h);
            // truncation (relative 1e-5) plus the rounding of the differenced currents
            let tol = 1e-5 * o.d[j].abs() + 8.0 * f64::EPSILON * o.i7.abs() / h + 1e-12;
            assert!(
                (fd - o.d[j]).abs() <= tol,
                "d{j}: analytic {:e} vs fd {fd:e}; {par:?} {v:?}",
                o.d[j]
            );
            checked += 1;
        }
    }
    assert!(checked > 15000, "{checked}");
}

/// The AC stamp equals the Newton Jacobian wherever LTspice's AC rules coincide
/// with the tangent: Powerup on, no mux, off the reciprocal clip zone and the clamp kinks.
#[test]
fn ac_equals_jacobian_away_from_the_measured_exceptions() {
    let mut r = Rng(0x2545f4914f6cdd1d);
    let mut checked = 0;
    for _ in 0..4000 {
        let par = rand_par(&mut r);
        let v: [f64; 6] = [
            (r.next() - 0.5) * 0.2,
            (r.next() - 0.5) * 0.2,
            (r.next() - 0.5) * 3.0,
            (r.next() - 0.5) * 0.5,
            (r.next() - 0.5) * 5.0,
            (r.next() - 0.5) * 0.4,
        ];
        if (v[2] - v[3]).abs() < 2e-3 {
            continue;
        }
        let o = law::eval(&par, Sw::on(true, false), &v);
        let a = law::ac(&par, false, &v);
        // 1 - t^2 against 1/cosh^2: the absolute rounding of 1 - t^2 (a few ulp of 1) times the
        // factors the slope is multiplied with (s for n1/n2, u D for n3/n4)
        let (m, _) = law::mult(par.mult, v[2] - v[3]);
        let dd = match par.mult {
            Mult::Recip(rr) => m * m / rr.abs(),
            _ => 1.0,
        };
        let scale = par.g * (1.0 + m.abs()) * (1.0 + (v[1] - v[0] + par.refv).abs()) * (1.0 + dd);
        for (j, (&aj, &dj)) in a.iter().zip(o.d.iter()).enumerate() {
            let tol = 1e-12 * dj.abs() + 16.0 * f64::EPSILON * scale;
            assert!(
                (aj - dj).abs() <= tol,
                "d{j}: ac {aj:e} vs jacobian {dj:e}; {par:?} {v:?}"
            );
            checked += 1;
        }
    }
    assert!(checked > 20000, "{checked}");
}

/// The measured exceptions of the AC stamp (LTspice probes `tests/decks/ac/ac_ota.net`).
#[test]
fn ac_rules_match_ltspice_probes() {
    let base = Par {
        law: Law::Linear,
        g: 1e-3,
        refv: 0.0,
        mult: Mult::None,
        gmux: 0.0,
        ioffset: 0.0,
        gout: 1e-4,
        vhigh: 2.0,
        vlow: 0.0,
        gcl: 1.0,
        eps: 0.0,
    };
    // the hard clamp kink counts as inside: V(n7) exactly at Vlow (rows) and at Vhigh
    let at = |vo: f64| [0.0, 0.1, 0.0, 0.0, vo, 0.0];
    assert_eq!(law::ac(&base, false, &at(0.0))[4], 1e-4 + 1.0);
    assert_eq!(law::ac(&base, false, &at(2.0))[4], 1e-4 + 1.0);
    assert_eq!(law::ac(&base, false, &at(1.0))[4], 1e-4);
    // with epsilon the slope at the kink is 0
    let eps = Par {
        eps: 0.1,
        ..base.clone()
    };
    assert_eq!(law::ac(&eps, false, &at(0.0))[4], 1e-4);
    // ic=0 removes the input and multiplier columns (ic_* rows)
    let lin = Par {
        mult: Mult::Lin,
        ..base.clone()
    };
    let v = [0.0, 0.2, 0.5, 0.0, 1.0, 0.0];
    assert_eq!(law::ac(&lin, true, &v)[..4], [0.0; 4]);
    assert_eq!(
        law::ac(&lin, false, &v)[..4],
        [5e-4, -5e-4, -(1e-3 * 0.2), 1e-3 * 0.2]
    );
    // mux: the n3 column is g u D with D = 1 also when the mux is off (mux_neg)
    let mux = Par { gmux: 1e-3, ..lin };
    let off = [0.0, 0.2, 0.2, 0.0, 1.0, 0.0];
    let a = law::ac(&mux, false, &off);
    assert_eq!((a[1], a[3], a[4]), (0.0, 1e-3 * 0.2, 1e-4));
    // reciprocal under the mux: D = -1/R when on (mr_* rows), 0 when off (mr_1_4off)
    let rm = Par {
        mult: Mult::Recip(2.0),
        ..mux
    };
    let a = law::ac(&rm, false, &[0.0, 0.2, 0.5, 0.0, 1.0, 0.0]);
    assert_eq!((a[1], a[3], a[4]), (-1e-3, 1e-3 * 0.2 * -0.5, 1e-4 + 1e-3));
    let a = law::ac(&rm, false, &[0.0, 0.2, 8.0, 0.0, 1.0, 0.0]);
    assert_eq!((a[1], a[3]), (0.0, 0.0));
    // reciprocal clip zone: D = -s^2/R with s = R/1m (r_0.002_0.0005: -2000)
    let rc = Par {
        mult: Mult::Recip(2e-3),
        ..base.clone()
    };
    let a = law::ac(&rc, false, &[0.0, 0.2, 5e-4, 0.0, 1.0, 0.0]);
    assert!((a[3] - 1e-3 * 0.2 * -2000.0).abs() < 1e-15, "{a:?}");
    // asym at x = 0 takes the source side
    let asym = |src: f64, snk: f64| Par {
        law: Law::Asym { src, snk },
        ..base
    };
    let x0 = [0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    assert_eq!(law::ac(&asym(0.0, 1e-4), false, &x0)[1], 0.0);
    assert_eq!(law::ac(&asym(1e-4, 0.0), false, &x0)[1], -1e-3);
    // deep in the limit the slope keeps its digits (g/cosh^2(20) = 1.70e-20)
    let sym = Par {
        law: Law::Sym { c: 0.0, w: 1e-4 },
        ..base
    };
    let s = -law::ac(&sym, false, &[0.0, 2.0, 0.0, 0.0, 1.0, 0.0])[1];
    assert!(
        (s / (4e-3 * fs_libm::exp(-40.0)) - 1.0).abs() < 1e-12,
        "{s:e}"
    );
}

/// A circuit with OTAs of every feature: n1..n9 nodes.
fn mixed_circuit() -> fs_ir::Circuit {
    let mut c = circuit(9, 0);
    let fl = |k: &str| p(k, 1.0);
    c.instances.push(ota(
        "a1",
        &[1, 2, 0, 0, 0, 0, 3, 0],
        vec![
            p("g", 1e-3),
            p("iout", 1e-4),
            p("cout", 1e-9),
            p("rout", 1e4),
        ],
    ));
    c.instances.push(ota(
        "a2",
        &[1, 2, 4, 0, 0, 0, 5, 0],
        vec![
            p("g", 1e-3),
            fl("linear"),
            p("rmux", 1e3),
            p("epsilon", 0.1),
        ],
    ));
    c.instances.push(ota(
        "a3",
        &[2, 1, 4, 6, 6, 6, 7, 6],
        vec![
            p("g", 2e-3),
            p("isrc", 5e-5),
            p("isink", 0.0),
            fl("asym"),
            p("reciprocal", -1e-3),
            p("cout", 1e-12),
        ],
    ));
    c.instances.push(ota(
        "a4",
        &[1, 0, 0, 0, 0, 0, 8, 0],
        vec![
            p("g", 1e-3),
            p("ioffset", 1e-6),
            p("powerup", 1.0),
            p("ic", 0.0),
        ],
    ));
    c.instances
        .push(ota("a5", &[1, 9, 0, 0, 0, 0, 0, 0], vec![p("g", 0.0)]));
    c
}

/// T0 and T1 give identical stamps, decisions, states and statuses (shared scalar code).
#[test]
fn t0_equals_t1() {
    let c = mixed_circuit();
    let mut a = Sim::new(&c, Tier::Ref);
    let mut b = Sim::new(&c, Tier::Fast);
    let mut r = Rng(12345);
    let st = step_cx(1e-6, 1e-8);
    for it in 1..200u32 {
        let mut x = vec![0.0; c.unknowns.len()];
        for v in x.iter_mut().skip(1) {
            *v = (r.next() - 0.5) * 4.0;
        }
        let cx = IterCx {
            step: &st,
            mode: Mode {
                phase: Phase::Tran,
                init: Init::Float,
            },
            iter: 1 + it % 7,
            lin_check: false,
        };
        let ra = run_iter(&mut a, Tier::Ref, &cx, &x);
        let rb = run_iter(&mut b, Tier::Fast, &cx, &x);
        assert_eq!(ra, rb, "iteration {it}");
        if it % 5 == 0 {
            a.rotate();
            b.rotate();
        }
    }
}

/// FSSPEC-2 S1 rule: a passing `lin_check` load matches the previous load's
/// linearization at x1 (`s1_oracle`); tiny steps pass, large ones fail.
#[test]
fn s1_oracle() {
    use crate::devlanes::testutil::s1_oracle;
    let c = mixed_circuit();
    let tiny = s1_oracle(&c, default_run(), 0x07a, 200, 2.0, 1e-7, 2.0);
    let mid = s1_oracle(&c, default_run(), 0x07b, 200, 2.0, 1e-3, 2.0);
    let large = s1_oracle(&c, default_run(), 0x07c, 200, 2.0, 0.5, 2.0);
    eprintln!("ota S1 oracle: tiny {tiny:?} mid {mid:?} large {large:?}");
    assert!(tiny.0 > tiny.1, "tiny steps mostly pass");
    assert!(large.1 > 0, "large steps fail");
}

/// NONCON on a changed selection; an A B A B cycle is held from iteration 4 on.
#[test]
fn noncon_and_hold() {
    let c = mixed_circuit();
    let mut s = Sim::new(&c, Tier::Ref);
    let st = step_cx(1e-6, 1e-8);
    let mut x = vec![0.0; c.unknowns.len()];
    x[1] = 0.1;
    let mut statuses = Vec::new();
    for it in 1..=8u32 {
        // a2's select n4 alternates around the 0.5 threshold
        x[4] = if it % 2 == 0 { 0.6 } else { 0.4 };
        let cx = IterCx {
            step: &st,
            mode: Mode {
                phase: Phase::Tran,
                init: Init::Float,
            },
            iter: it,
            lin_check: false,
        };
        let (.., stat) = run_iter(&mut s, Tier::Ref, &cx, &x);
        statuses.push(stat[0].noncon);
    }
    // iterations 2, 3: flips (NONCON); 4: cycle detected -> held, consistent with itself
    assert_eq!(statuses[0], 0);
    assert!(statuses[1] >= 1 && statuses[2] >= 1, "{statuses:?}");
    assert!(statuses[4..].iter().all(|&n| n == 0), "{statuses:?}");
}

/// Cout lives in the core's state vectors (the OTA keeps no other state): an evaluation writes
/// `s0` only, so a rejected attempt (whose `s0` the core discards) never commits; operating
/// points leave Cout open (no state written).
#[test]
fn rejected_steps_never_commit_and_op_is_open() {
    let c = mixed_circuit();
    let mut s = Sim::new(&c, Tier::Ref);
    let st = step_cx(1e-6, 1e-8);
    let x: Vec<f64> = (0..c.unknowns.len()).map(|k| 0.1 * k as f64).collect();
    let cx = |phase| IterCx {
        step: &st,
        mode: Mode {
            phase,
            init: Init::Float,
        },
        iter: 1,
        lin_check: false,
    };
    for g in &mut s.groups {
        g.begin_phase(&PhaseCx {
            phase: Phase::TranOp,
            tier: Tier::Ref,
            run: default_run(),
        });
    }
    let _ = run_iter(&mut s, Tier::Ref, &cx(Phase::TranOp), &x);
    assert!(s.s[0].iter().all(|v| *v == 0.0), "OP: no Cout state");
    for g in &mut s.groups {
        g.begin_phase(&PhaseCx {
            phase: Phase::Tran,
            tier: Tier::Ref,
            run: default_run(),
        });
    }
    let hist_before = s.s[1].clone();
    let _ = run_iter(&mut s, Tier::Ref, &cx(Phase::Tran), &x);
    assert_eq!(s.s[1], hist_before, "an evaluation writes s0 only");
    assert!(
        s.s[0].iter().any(|v| *v != 0.0),
        "Cout charge written to s0"
    );
}

/// The output current that is written: with the current of Cout on a waveform (`.hb`), also after an
/// operating point whose pseudo-transient ended at its first point; at t = 0 of a
/// transient that of the operating point, here 0 by `ic=0`.
#[test]
fn output_current_after_a_new_operating_point() {
    let mk = |ic: bool| {
        let mut c = circuit(3, 0);
        let mut ps = vec![
            p("g", 1e-3),
            p("iout", 1e-4),
            p("rout", 1e4),
            p("cout", 1e-9),
        ];
        if ic {
            ps.push(p("ic", 0.0));
        }
        c.instances.push(ota("a1", &[1, 2, 0, 0, 0, 0, 3, 0], ps));
        c
    };
    let begin = |s: &mut Sim, phase| {
        s.groups[0].begin_phase(&PhaseCx {
            phase,
            tier: Tier::Ref,
            run: default_run(),
        });
    };
    let x = [0.0, 0.03, -0.01, 0.2];
    let start = |s: &mut Sim| {
        let (s0, rest) = s.s.split_first_mut().unwrap();
        let mut st = States {
            s0,
            hist: [&rest[0], &rest[1], &rest[2]],
        };
        s.groups[0].accept(&step_cx(0.0, 0.0), &x, &mut st);
    };
    let current = |s: &Sim| {
        let st = States {
            s0: &mut s.s[0].clone(),
            hist: [&s.s[1], &s.s[2], &s.s[3]],
        };
        let mut i = [0.0; 2];
        s.groups[0].currents(&x, &st, &mut i);
        i[1]
    };
    // a load on a waveform: the charge moves by Cout * 0.2 V
    let load = |s: &mut Sim| {
        let st = step_cx(1e-6, 1e-8);
        let cx = IterCx {
            step: &st,
            mode: Mode {
                phase: Phase::Tran,
                init: Init::Float,
            },
            iter: 1,
            lin_check: false,
        };
        let _ = run_iter(s, Tier::Ref, &cx, &x);
        current(s)
    };
    let c = mk(false);
    let want = load(&mut Sim::new(&c, Tier::Ref));
    let mut s = Sim::new(&c, Tier::Ref);
    begin(&mut s, Phase::DcOp);
    begin(&mut s, Phase::Tran);
    start(&mut s);
    begin(&mut s, Phase::DcOp);
    let still = current(&s);
    begin(&mut s, Phase::Tran);
    let got = load(&mut s);
    assert_eq!(got.to_bits(), want.to_bits());
    assert!((got - still).abs() > 1e-3, "{got} {still}");

    let c = mk(true);
    let mut s = Sim::new(&c, Tier::Ref);
    begin(&mut s, Phase::TranOp);
    start(&mut s);
    begin(&mut s, Phase::Tran);
    // the row t = 0 is still the operating point's: gm held off by ic=0, 0.2 V over Rout
    assert_eq!(current(&s), 2e-5);
}

/// (LTspice 17.2.4 probe `tests/decks/front/fe2/ota/d_ic.net`): `ic=0` holds
/// at an `.op` but not at a `.dc` sweep point; there the load equals the instance without
/// `ic=0`, and the hold returns once the sweep ends.
#[test]
fn ic0_is_ignored_inside_a_dc_sweep() {
    let mk = |ic: bool| {
        let mut c = circuit(3, 0);
        let mut ps = vec![p("g", 1e-3), p("iout", 1e-4), p("rout", 1e4)];
        if ic {
            ps.push(p("ic", 0.0));
        }
        c.instances.push(ota("a1", &[1, 2, 0, 0, 0, 0, 3, 0], ps));
        c
    };
    let (ci, cn) = (mk(true), mk(false));
    let (mut si, mut sn) = (Sim::new(&ci, Tier::Ref), Sim::new(&cn, Tier::Ref));
    let st = step_cx(0.0, 0.0);
    let cx = IterCx {
        step: &st,
        mode: Mode {
            phase: Phase::DcOp,
            init: Init::Float,
        },
        iter: 1,
        lin_check: false,
    };
    for s in [&mut si, &mut sn] {
        for g in &mut s.groups {
            g.begin_phase(&PhaseCx {
                phase: Phase::DcOp,
                tier: Tier::Ref,
                run: default_run(),
            });
        }
    }
    let x = [0.0, 0.03, -0.01, 0.2];
    let plain = run_iter(&mut sn, Tier::Ref, &cx, &x).0;
    let op = run_iter(&mut si, Tier::Ref, &cx, &x).0;
    assert_ne!(op, plain, ".op: the ic=0 stage changes the load");
    si.groups[0].dc_sweep_mode(true);
    let sweep = run_iter(&mut si, Tier::Ref, &cx, &x).0;
    assert_eq!(sweep, plain, ".dc point: the load without ic=0");
    si.groups[0].dc_sweep_mode(false);
    let after = run_iter(&mut si, Tier::Ref, &cx, &x).0;
    assert_eq!(after, op, "after the sweep: ic=0 again");
}
