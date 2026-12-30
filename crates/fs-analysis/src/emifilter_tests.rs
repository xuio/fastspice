//! Against formulas worked out by hand and against the impedance of the damped circuit itself.

use super::*;

const IDEAL: Stray = Stray {
    esl: |_| 0.0,
    coil: 0.0,
    choke: 0.0,
};
const TYPICAL: Stray = Stray {
    esl: |c| if c > 22.5e-6 { 30e-9 } else { 3e-9 },
    coil: 10e-12,
    choke: 20e-12,
};

/// Both lines at every harmonic (dBuV).
fn levels(p: &Port, filter: Option<&Filter>) -> Vec<[f64; 2]> {
    (p.points.iter())
        .map(|p| Port::lines(p, filter).map(dbuv))
        .collect()
}

fn none(stray: Stray) -> Filter {
    Filter {
        stages: 1,
        x: 0.0,
        choke: 0.0,
        coil: 0.0,
        cd: 0.0,
        rd: 0.0,
        y: 0.0,
        stray,
    }
}

/// `own` between each line and a common point, `both` from there to the plane.
fn board(own: Phasor, both: Phasor) -> [[Phasor; 2]; 2] {
    let sum = own.plus(both);
    [[sum, both], [both, sum]]
}

fn omega(f: f64) -> f64 {
    2.0 * PI * f
}

fn point(f: f64, z: [[Phasor; 2]; 2], open: [f64; 2], target: f64) -> Point {
    Point {
        f,
        z,
        open: open.map(real),
        net: real(50.0),
        target,
    }
}

fn port(points: Vec<Point>) -> Port {
    Port {
        points,
        volts: 24.0,
        amps: 0.5,
        r_in: 48.0,
        c_in: 10e-6,
    }
}

fn near(a: f64, b: f64, by: f64) {
    assert!((a - b).abs() <= by, "{a} is not {b}");
}

/// Differential mode: 2 V with 2 x 0.5 ohm, a coil in the wire, X across 2 x 50 ohm.
#[test]
fn a_coil_and_an_x_capacitor_by_hand() {
    let (f, l, c) = (1e6, 4.7e-6, 1e-6);
    // nothing goes to the plane
    let p = port(vec![point(
        f,
        board(real(0.5), real(1e8)),
        [1.0, -1.0],
        0.0,
    )]);
    let filter = Filter {
        x: c,
        coil: l,
        ..none(IDEAL)
    };
    let w = omega(f);
    let zc = inv(inv(real(100.0)).plus(inv(Phasor::new(R_X, -1.0 / (w * c)))));
    let zl = across(w, Phasor::new(R_COIL, w * l), 0.0, loss(l, LOSSY_COIL));
    let all = zc.plus(zl).plus(real(1.0 + WIRE));
    let v = zc.times(inv(all)).scaled(2.0);
    // each line has half of it
    let half = dbuv(v.scaled(0.5));
    let got = levels(&p, Some(&filter))[0];
    near(got[0], half, 1e-3);
    near(got[1], half, 1e-3);
    // 40 dB per decade: 29.5 ohm of the coil against 0.16 ohm of the capacitor
    near(levels(&p, None)[0][0] - got[0], 45.3, 0.3);
}

/// Common mode: 1 V behind 100 pF, a choke, 2 x 50 ohm in parallel. The two windings are in parallel,
/// each with twice its inductance, and with the 100 pF they resonate at 503 kHz.
#[test]
fn a_choke_by_hand_also_makes_it_worse() {
    let (l, c) = (1e-3, 100e-12);
    let filter = Filter {
        choke: l,
        ..none(IDEAL)
    };
    for (f, better) in [(500e3, false), (5e6, true)] {
        let w = omega(f);
        let zc = Phasor::new(0.0, -1.0 / (w * c));
        let p = port(vec![point(f, board(real(1e-3), zc), [1.0, 1.0], 0.0)]);
        let own = Phasor::new(0.0, w * l * (2.0 - LEAK));
        let winding = across(w, own, 0.0, loss(l, LOSSY_CHOKE)).plus(real(R_COIL + WIRE));
        let all = winding.plus(real(50.0 + 1e-3)).scaled(0.5).plus(zc);
        let v = dbuv(inv(all).scaled(25.0));
        let got = levels(&p, Some(&filter))[0];
        near(got[0], v, 1e-3);
        near(got[1], v, 1e-3);
        assert_eq!(got[0] < levels(&p, None)[0][0], better, "{f}");
    }
}

/// A Y capacitor takes the current of a small source capacitance.
#[test]
fn y_capacitors_by_hand() {
    let (f, c, y) = (1e6, 100e-12, 2.2e-9);
    let w = omega(f);
    let zc = Phasor::new(0.0, -1.0 / (w * c));
    let p = port(vec![point(f, board(real(1e-3), zc), [1.0, 1.0], 0.0)]);
    let filter = Filter { y, ..none(IDEAL) };
    let zy = Phasor::new(R_Y, -1.0 / (w * y));
    let zp = inv(inv(zy).plus(inv(real(50.0)))).scaled(0.5);
    let v = zp.times(inv(zp.plus(zc)));
    near(levels(&p, Some(&filter))[0][0], dbuv(v), 1e-3);
}

/// Impedance of a coil, the capacitor of the board and the damping branch, supply stiff.
fn seen(f: f64, l: f64, c: f64, d: (f64, f64)) -> f64 {
    let w = omega(f);
    let y = Phasor::new(0.0, w * c - 1.0 / (w * l));
    inv(y.plus(inv(Phasor::new(d.1, -1.0 / (w * d.0))))).size()
}

fn peak(l: f64, c: f64, d: (f64, f64)) -> f64 {
    let f0 = 1.0 / (2.0 * PI * sqrt(l * c));
    let at = |k: i32| f0 * fs_libm::pow(10.0, f64::from(k) / 2000.0);
    (-3000..3000)
        .map(|k| seen(at(k), l, c, d))
        .fold(0.0, fs_spec::fmax)
}

#[test]
fn the_damping_is_the_best_and_the_smallest() {
    for (l, c, most) in [
        (10e-6, 10e-6, 2.35),
        (22e-6, 4.7e-6, 3.0),
        (3e-6, 1e-9, 5.0),
    ] {
        let d = dampings(l, c).find(|d| d.peak <= most).expect("a branch");
        assert!(d.peak <= most);
        let own = peak(l, c, (d.c, d.r));
        // the resistor is rounded to two digits
        near(own / d.peak, 1.0, 0.03);
        near(seen(d.f, l, c, (d.c, d.r)) / own, 1.0, 0.03);
        for r in [0.6, 1.7] {
            assert!(peak(l, c, (d.c, d.r * r)) > 1.02 * own);
        }
        // the next smaller capacitor does not do, with any resistor
        let less = d.c / 1.55;
        if less >= c {
            let any = (1..60).map(|k| peak(l, c, (less, d.r * 0.1 * f64::from(k))));
            assert!(any.fold(f64::INFINITY, fs_spec::fmin) > most);
        }
    }
    assert!(!dampings(1e-3, 1e-6).any(|d| d.peak <= 1e-3));
}

/// A converter: triangle current into its capacitor, a switch node with 100 pF to the plane.
fn converter(to_plane: f64) -> Port {
    let target = |f: f64| {
        if (500e3..=5e6).contains(&f) {
            40.0
        } else {
            44.0
        }
    };
    let points = (1..=100).map(|k| {
        let f = 300e3 * f64::from(k);
        let w = omega(f);
        let own = Phasor::new(2.5e-3, w * 1e-9 - 1.0 / (w * 20e-6));
        let both = Phasor::new(0.0, -1.0 / (w * to_plane));
        let dm = 0.03 / f64::from(k);
        let cm = 2.0 / f64::from(k * k);
        point(f, board(own, both), [cm + dm, cm - dm], target(f))
    });
    port(points.collect())
}

const FREE: Bounds = Bounds {
    y: 2.2e-9,
    l_max: f64::INFINITY,
    x_max: f64::INFINITY,
};

#[test]
fn the_filter_keeps_every_harmonic_and_nothing_smaller_does() {
    let p = converter(20e-12);
    let before = p.worst(None);
    assert!(before.0 > 30.0, "{before:?}");
    let (filter, damping) = p.design(&FREE, TYPICAL, 1).expect("a filter");
    let all = levels(&p, Some(&filter));
    for (p, v) in p.points.iter().zip(&all) {
        assert!(v[0] <= p.target && v[1] <= p.target, "{}: {v:?}", p.f);
    }
    assert!(damping.expect("a branch").peak <= p.r_in / APART);
    assert!(filter.choke > 0.0 && filter.x > 0.0);
    // one step less of the choke: the common mode is over its share
    let less = Filter {
        choke: filter.choke / 1.55,
        x: 1e-6,
        coil: 1e-6,
        ..none(TYPICAL)
    };
    let less = Filter { y: FREE.y, ..less };
    assert!(p.common(&less).0 + SHARE_DB > 0.0);
    // a higher need gives a larger filter
    let mut more = p.clone();
    more.points.iter_mut().for_each(|p| p.target -= 6.0);
    let (large, _) = more.design(&FREE, TYPICAL, 1).expect("a filter");
    assert!(large.energy(24.0, 0.5) > filter.energy(24.0, 0.5));
}

#[test]
fn no_filter_says_what_is_missing() {
    let p = converter(200e-12);
    let no_y = Bounds { y: 0.0, ..FREE };
    let Err(Miss::Common(short, f)) = p.design(&no_y, TYPICAL, 1) else {
        panic!("a filter")
    };
    assert!(short > 0.0 && f > 300e3, "{short} {f}");
    let small = Bounds {
        x_max: 100e-9,
        l_max: 1e-3,
        ..FREE
    };
    let r = converter(1e-12).design(&small, TYPICAL, 1);
    assert!(
        matches!(r, Err(Miss::Differential(short, _)) if short > 0.0),
        "{r:?}"
    );
    let mut weak = converter(1e-12);
    weak.r_in = 1e-4;
    weak.points.iter_mut().for_each(|p| p.target = -300.0);
    assert!(weak.design(&FREE, TYPICAL, 1).is_err());
}

/// Two chokes in a row, nothing between them: twice the impedance of the one above.
#[test]
fn two_stages_by_hand() {
    let (f, l) = (5e6, 1e-3);
    let w = omega(f);
    let zc = Phasor::new(0.0, -1.0 / (w * 100e-12));
    let p = port(vec![point(f, board(real(1e-3), zc), [1.0, 1.0], 0.0)]);
    let filter = Filter {
        stages: 2,
        choke: l,
        ..none(IDEAL)
    };
    let own = Phasor::new(0.0, w * l * (2.0 - LEAK));
    let winding = across(w, own, 0.0, loss(l, LOSSY_CHOKE)).plus(real(R_COIL + WIRE));
    let all = (winding.scaled(2.0).plus(real(50.0 + 1e-3))).scaled(0.5);
    let v = dbuv(inv(all.plus(zc)).scaled(25.0));
    near(levels(&p, Some(&filter))[0][0], v, 1e-3);
    // coil, capacitor, coil, capacitor across 2 x 50 ohm
    let p = port(vec![point(
        f,
        board(real(0.5), real(1e8)),
        [1.0, -1.0],
        0.0,
    )]);
    let filter = Filter {
        stages: 2,
        x: 10e-9,
        coil: 1e-6,
        ..none(IDEAL)
    };
    let wires = across(
        w,
        Phasor::new(R_COIL, w * 1e-6),
        0.0,
        loss(1e-6, LOSSY_COIL),
    );
    let wires = wires.plus(real(2.0 * WIRE - WIRE));
    let x = Phasor::new(R_X, -1.0 / (w * 10e-9));
    let both = |a: Phasor, b: Phasor| inv(inv(a).plus(inv(b)));
    let last = both(x, real(100.0));
    let first = both(x, wires.plus(last));
    let v = first
        .times(inv(first.plus(wires).plus(real(1.0))))
        .scaled(2.0);
    let v = v.times(last).times(inv(last.plus(wires)));
    near(levels(&p, Some(&filter))[0][0], dbuv(v.scaled(0.5)), 1e-3);
}

/// What one stage cannot hold two can, with the same Y capacitance; both damped.
#[test]
fn a_second_stage_when_one_is_not_enough() {
    let p = converter(400e-12);
    let r = p.design(&FREE, TYPICAL, 1);
    assert!(matches!(r, Err(Miss::Common(..))), "{r:?}");
    let (filter, damping) = p.design(&FREE, TYPICAL, 2).expect("a filter");
    assert_eq!((filter.stages, filter.y), (2, 1e-9));
    assert!(p.worst(Some(&filter)).0 <= 0.0);
    let d = damping.expect("a branch");
    assert!(d.peak <= p.r_in / APART);
    assert_eq!(filter.seen(p.c_in), (d.peak, d.f));
    // of one stage the formula and the look at every frequency say the same; it leaves out the wires
    let (one, d) = converter(20e-12).design(&FREE, TYPICAL, 1).expect("one");
    near(one.seen(p.c_in).0 / d.expect("a branch").peak, 1.0, 0.05);
}

#[test]
fn the_cards_name_every_part_once() {
    let f = Filter {
        stages: 1,
        x: 1.5e-6,
        choke: 470e-6,
        coil: 1e-6,
        cd: 6.8e-6,
        rd: 1.7,
        y: 2.2e-9,
        stray: TYPICAL,
    };
    let cards = f.cards("emi");
    let text = [
        ".subckt emi in1 in2 out1 out2 pe",
        "CX in1 in2 1.5e-6 Rser=5e-3 Lser=3e-9",
        "L1 in1 m1 4.7e-4 Rser=1e-2 Cpar=2e-11 Rpar=3000",
        "L2 in2 out2 4.7e-4 Rser=1e-2 Cpar=2e-11 Rpar=3000",
        "K1 L1 L2 0.99",
        "LD m1 out1 1e-6 Rser=1e-2 Cpar=1e-11 Rpar=190",
        "CD out1 d1 6.8e-6 Lser=3e-9",
        "RD d1 out2 1.7",
        "CY1 out1 pe 2.2e-9 Rser=2e-2 Lser=3e-9",
        "CY2 out2 pe 2.2e-9 Rser=2e-2 Lser=3e-9",
        ".ends",
    ];
    assert_eq!(cards, text);
    let bare = none(TYPICAL).cards("emi");
    assert_eq!(bare[1..3], ["R2 in2 out2 1e-3", "R1 in1 out1 1e-3"]);
}
