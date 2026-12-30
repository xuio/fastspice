//! radiate.rs against a second program, closed forms, the energy balance and a worked example.

use crate::radiate::*;
use std::f64::consts::PI;

const C0: f64 = 299_792_458.0;

fn db(x: f64) -> f64 {
    20.0 * fs_libm::log10(x)
}

fn cable(length: f64, drop: f64, load: f64) -> Cable {
    Cable {
        board: 0.1,
        length,
        height: 0.8,
        drop,
        radius: 1e-3,
        end: if load < 0.0 {
            FarEnd::Open
        } else {
            FarEnd::Ground(load)
        },
    }
}

/// The largest field on the grid of the stored results (15 degrees, 25 cm).
fn grid(a: &Antenna, d: f64) -> f64 {
    let mut m = 0.0;
    for t in 0..=12 {
        for h in 0..=12 {
            for v in a.field_at(d, (t as f64 / 12.0, h as f64 / 12.0)) {
                m = if v > m { v } else { m };
            }
        }
    }
    m
}

/// The largest received voltage in the 13 directions of the stored results, never above the one of
/// the closer search.
fn wave(a: &Antenna) -> f64 {
    let mut m = 0.0;
    for azimuth in (0..=12).map(|k| 15.0 * k as f64) {
        for vertical in [true, false] {
            let v = a.pickup(Wave { azimuth, vertical }).abs();
            m = if v > m { v } else { m };
        }
    }
    assert!(a.worst_pickup().0 >= m);
    m
}

/// The stored results: seven cables, ten frequencies each, over a plane and in free space.
/// Own mesh lambda / 40 against 8 mm: every number within 1 dB.
#[test]
fn cables_meet_the_stored_solver_results() {
    let mut worst = [0.0f64; 5];
    let mut n = 0;
    for l in include_str!("radiate_refs.txt").lines() {
        if l.starts_with('#') {
            continue;
        }
        let v: Vec<f64> = l.split(' ').map(|x| x.parse().unwrap()).collect();
        let k = cable(v[0], v[1], v[2]);
        let a = k.solve(v[3], Site::GroundPlane).unwrap();
        // a source of 150 ohm: what a board does with the cable, and no pole at a resonance
        let zs = Cplx { re: 150.0, im: 0.0 };
        let i = |re: f64, im: f64| 1.0 / fs_libm::hypot(re + 150.0, im);
        let g = a.current_per_volt(zs);
        let mut e = vec![
            db(g / i(v[4], v[5])),
            db(g * grid(&a, 3.0) / (i(v[4], v[5]) * v[6])),
            db(g * grid(&a, 10.0) / (i(v[4], v[5]) * v[7])),
        ];
        if v[8] != 0.0 {
            let a = k.solve(v[3], Site::FreeSpace).unwrap();
            let g = a.current_per_volt(zs);
            e.push(db(g * wave(&a) / (i(v[8], v[9]) * v[10])));
            e.push(db(wave(&a) / v[10]));
        }
        for (w, e) in worst.iter_mut().zip(&e) {
            if e.abs() > *w {
                *w = e.abs();
            }
        }
        assert!(e.iter().all(|e| e.abs() < 1.0), "{l}: {e:.2?} dB");
        n += 1;
    }
    assert_eq!(n, 70);
    println!("largest deviation, dB: current, 3 m, 10 m, received current, voltage: {worst:.2?}");
}

/// The same program for other boards, heights and radii: board, length, drop, height, radius, f;
/// over a plane Z and field at 3 m per A; free space Z and voltage per V/m.
#[test]
fn other_boards_heights_and_radii_meet_the_solver() {
    const REFS: [[f64; 12]; 16] = [
        [
            0.05, 0.8, 0.0, 0.8, 0.0005, 4.5e+07, 0.926852, -5365.96, 2.25224, 2.29044, -5367.26,
            0.360216,
        ],
        [
            0.05, 0.8, 0.0, 0.8, 0.0005, 1.6e+08, 336.771, -977.823, 65.5129, 354.05, -888.408,
            1.30757,
        ],
        [
            0.05, 0.8, 0.0, 0.8, 0.0005, 4.3e+08, 56.4392, -618.768, 27.8192, 55.414, -617.131,
            0.246979,
        ],
        [
            0.05, 0.8, 0.0, 0.8, 0.0005, 9.5e+08, 255.939, -476.664, 69.9145, 256.572, -479.068,
            0.310498,
        ],
        [
            0.3, 1.2, 0.4, 1.0, 0.002, 4.5e+07, 4.80625, -979.699, 5.03952, 7.64863, -984.575,
            0.655223,
        ],
        [
            0.3, 1.2, 0.4, 1.0, 0.002, 1.6e+08, 39.9376, -357.841, 24.3413, 37.0482, -353.461,
            0.361364,
        ],
        [
            0.3, 1.2, 0.4, 1.0, 0.002, 4.3e+08, 707.68, -60.6902, 100.283, 746.004, -85.7305,
            0.695344,
        ],
        [
            0.3, 1.2, 0.4, 1.0, 0.002, 9.5e+08, 381.761, -304.44, 68.6595, 373.691, -303.329,
            0.231658,
        ],
        [
            0.2, 0.6, 0.0, 0.1, 0.002, 4.5e+07, 0.0170788, -1434.95, 0.301855, 2.2656, -1510.68,
            0.357956,
        ],
        [
            0.2, 0.6, 0.0, 0.1, 0.002, 1.6e+08, 6.62347, -130.579, 6.54201, 72.9678, -141.266,
            0.590426,
        ],
        [
            0.2, 0.6, 0.0, 0.1, 0.002, 4.3e+08, 411.934, 628.472, 56.005, 408.925, 245.468,
            0.574079,
        ],
        [
            0.2, 0.6, 0.0, 0.1, 0.002, 9.5e+08, 362.661, -170.383, 93.5541, 302.888, -83.0415,
            0.292072,
        ],
        [
            0.15, 1.5, 1.4, 1.5, 0.003, 4.5e+07, 12.2381, -1322.77, 8.98272, 6.88376, -1330.48,
            0.608707,
        ],
        [
            0.15, 1.5, 1.4, 1.5, 0.003, 1.6e+08, 61.7658, -277.835, 17.2881, 43.0644, -273.006,
            0.214473,
        ],
        [
            0.15, 1.5, 1.4, 1.5, 0.003, 4.3e+08, 120.1, -150.12, 34.2053, 108.637, -135.33,
            0.145859,
        ],
        [
            0.15, 1.5, 1.4, 1.5, 0.003, 9.5e+08, 158.702, -269.681, 48.5747, 164.762, -272.649,
            0.15377,
        ],
    ];
    let mut worst = 0.0;
    for v in REFS {
        let k = Cable {
            board: v[0],
            length: v[1],
            drop: v[2],
            height: v[3],
            radius: v[4],
            end: FarEnd::Open,
        };
        let zs = Cplx { re: 150.0, im: 0.0 };
        let i = |re: f64, im: f64| 1.0 / fs_libm::hypot(re + 150.0, im);
        let a = k.solve(v[5], Site::GroundPlane).unwrap();
        let e = db(a.current_per_volt(zs) * grid(&a, 3.0) / (i(v[6], v[7]) * v[8]));
        let a = k.solve(v[5], Site::FreeSpace).unwrap();
        let p = db(a.current_per_volt(zs) * wave(&a) / (i(v[9], v[10]) * v[11]));
        for e in [e, p] {
            assert!(e.abs() < 1.0, "{v:?}: {e:.2} dB");
            worst = if e.abs() > worst { e.abs() } else { worst };
        }
    }
    println!("other shapes, largest deviation {worst:.2} dB");
}

/// The radius matters little, up to the thickest that is accepted (pieces shorter than three
/// radii made 10 mm read 8 dB too low at 1 GHz).
#[test]
fn thick_cables_do_not_break_the_kernel() {
    let zs = Cplx { re: 150.0, im: 0.0 };
    for (f, most) in [(300e6, 2.0), (700e6, 1.5), (1e9, 1.5)] {
        let field = |radius: f64| {
            let k = Cable {
                radius,
                ..cable(0.5, 0.0, -1.0)
            };
            let a = k.solve(f, Site::GroundPlane).unwrap();
            a.current_per_volt(zs) * a.field(3.0)
        };
        let thin = field(1e-3);
        for r in [2e-3, 3e-3, 4e-3, 5e-3] {
            let e = db(field(r) / thin);
            println!("{f:e} Hz, {r} m: {e:.2} dB");
            assert!(e.abs() < most, "{f:e} Hz, {r} m: {e} dB");
        }
    }
}

/// What the antenna takes in (Re z / 2 for 1 A peak) leaves through a sphere around it.
#[test]
fn radiated_power_is_the_power_fed_in() {
    for f in [40e6, 150e6, 700e6] {
        let a = cable(1.5, 0.7, -1.0).solve(f, Site::FreeSpace).unwrap();
        let r = 300.0;
        // midpoint rule over the angles
        let (nt, np) = (90, 120);
        let mut p = 0.0;
        for i in 0..nt {
            let (st, ct) = fs_libm::sincos(PI * (i as f64 + 0.5) / nt as f64);
            for j in 0..np {
                let (s, c) = fs_libm::sincos(2.0 * PI * (j as f64 + 0.5) / np as f64);
                let e = a.efield_at([r * st * c, r * st * s, r * ct]);
                let e2: f64 = e.iter().map(|x| x.re * x.re + x.im * x.im).sum();
                p += e2 / (2.0 * 376.730_313)
                    * r
                    * r
                    * st
                    * (PI / nt as f64)
                    * (2.0 * PI / np as f64);
            }
        }
        let q = p / (0.5 * a.z.re);
        assert!((q - 1.0).abs() < 0.02, "{f:e} Hz: out / in = {q}");
    }
}

/// The antenna stays `distance` away from every part of the cable: around the end of the
/// board a cable of 3 m came up to it at 3 m, and the field rose by 60 to 145 dB. For the same
/// largest current three times the length sends about three times the field (9.5 dB) at most.
#[test]
fn a_long_cable_does_not_touch_the_antenna() {
    for f in [30e6, 100e6, 300e6] {
        let field = |l: f64, drop: f64| {
            let k = Cable {
                board: 0.2,
                height: 1.2,
                ..cable(l, drop, -1.0)
            };
            let a = k.solve(f, Site::GroundPlane).unwrap();
            let (x, r) = a.circle(3.0);
            assert!((x - 0.5 * (0.2 + l - drop)).abs() < 1e-9 && (r - x - 3.0).abs() < 1e-9);
            a.field(3.0) / a.largest_current()
        };
        let one = field(1.0, 0.0);
        for (l, drop) in [(2.0, 0.0), (2.5, 0.0), (3.0, 0.0), (3.0, 0.2)] {
            let e = db(field(l, drop) / one);
            println!("{f:e} Hz, {l} m: {e:.1} dB");
            assert!(e < 11.0, "{f:e} Hz, {l} m: {e} dB");
        }
    }
}

/// What a wave along the plane puts into the cable and what the cable sends along the plane are the
/// same thing (reciprocity): |E| r = eta k / (4 pi) |V| for 1 A and 1 V/m, here 100 km away.
#[test]
fn the_plane_reflects_both_ways() {
    let r = 1e5;
    for (f, drop, end) in [(30e6, 0.7, -1.0), (100e6, 0.8, 50.0), (300e6, 0.8, 50.0)] {
        let a = cable(1.5, drop, end).solve(f, Site::GroundPlane).unwrap();
        let k = 2.0 * PI * f / C0;
        for t in [0.0, 0.25, 0.5, 0.8] {
            let sent = a.field_at(r, (t, 0.0))[0] * r;
            let w = |vertical| Wave {
                azimuth: 180.0 * t,
                vertical,
            };
            let got = 376.730_313 * k / (4.0 * PI) * a.pickup(w(true)).abs();
            assert!((sent / got - 1.0).abs() < 1e-3, "{f:e} {t}: {sent} {got}");
            assert_eq!(a.pickup(w(false)).abs(), 0.0);
        }
    }
}

/// A half-wave dipole over nothing: 60 I / d broadside, about 73 + j42 ohm. The board and the
/// cable are its two halves.
#[test]
fn half_wave_dipole() {
    let f = 150e6;
    let half = C0 / f / 4.0;
    let k = Cable {
        board: half,
        length: half,
        height: 1.0,
        drop: 0.0,
        radius: 1e-4,
        end: FarEnd::Open,
    };
    let a = k.solve(f, Site::FreeSpace).unwrap();
    assert!(
        (a.z.re - 73.0).abs() < 8.0 && (a.z.im - 42.0).abs() < 8.0,
        "{:?}",
        a.z
    );
    // from the middle of the dipole
    let e = a.field(10.0) * (10.0 + half) / 60.0;
    assert!((e - 1.0).abs() < 0.05, "E d / 60 I = {e}");
}

/// C. R. Paul, Introduction to Electromagnetic Compatibility: 1 m pair, 1.27 mm apart, 30 MHz,
/// 100 uV/m at 3 m in free space: 19.95 mA in the loop, 7.96 uA common mode in each wire.
#[test]
fn worked_example_of_paul() {
    let i = 100e-6 / loop_far_field(30e6, 1.27e-3, 3.0);
    assert!((i - 19.95e-3).abs() < 0.03e-3, "{i}");
    // both wires together; without the ground plane's factor 2
    let i = 100e-6 / (0.5 * probe_field(30e6, 1.0, 3.0).unwrap()) / 2.0;
    assert!((i - 7.96e-6).abs() < 0.01e-6, "{i}");
}

/// Loops of 48 pieces in the separate program, 3 m, source current known: the plain dipole
/// formula was 0.1, 0.5, 2.0 and 6.8 dB too low at these sizes.
#[test]
fn loops_meet_the_solver_up_to_a_third_of_the_wavelength() {
    for (turns, low) in [(0.05, 0.1), (0.1, 0.5), (0.2, 2.0), (0.33, 6.8)] {
        let b = 0.05;
        let l = Loop {
            area: PI * b * b,
            around: None,
        };
        let f = turns * C0 / (2.0 * PI * b);
        let kd = 2.0 * PI * f / C0 * 3.0;
        let plain = 2.0 * loop_far_field(f, l.area, 3.0) * (1.0 + 1.0 / (kd * kd)).sqrt();
        let e = db(l.field(f, 3.0).unwrap() / plain) - low;
        assert!(e.abs() < 1.0, "{turns}: {e} dB");
        let e = db(l.pickup(f).unwrap() / (2.0 * PI * f / C0 * l.area)) - low;
        assert!(e.abs() < 1.0, "{turns}: {e} dB");
    }
}

/// Between the points of a curve, also in the narrow resonances of an open cable.
#[test]
fn curve_between_its_points() {
    let k = cable(1.5, 0.0, -1.0);
    let zs = Cplx { re: 0.0, im: 0.0 };
    let known = Known::Voltage { zs };
    for (lo, hi) in [(40e6, 60e6), (150e6, 170e6), (600e6, 640e6)] {
        let c = emission_curve(&k, known, 3.0, lo, hi).unwrap();
        assert_eq!((c.f[0], *c.f.last().unwrap()), (lo, hi));
        for w in c.f.windows(2) {
            let f = (w[0] * w[1]).sqrt();
            let a = k.solve(f, Site::GroundPlane).unwrap();
            let e = c.at(f).unwrap() - db(a.current_per_volt(zs) * a.field(3.0));
            assert!(e.abs() < 0.3, "{f:e} Hz: {e} dB");
        }
        assert_eq!(c.at(lo), Some(c.db[0]));
        assert_eq!(c.at(hi), c.db.last().copied());
        assert_eq!((c.at(lo * 0.999), c.at(hi * 1.001)), (None, None));
    }
}

/// The search around the board and over the height misses less than 0.3 dB of a scan in steps of
/// 2 degrees and 6 cm, also in the narrow lobes of long cables.
#[test]
fn the_search_finds_the_largest_field() {
    let mut miss = 0.0;
    for (l, drop) in [(1.5, 0.7), (3.0, 0.0)] {
        for (f, d) in [(210e6, 3.0), (520e6, 10.0), (880e6, 3.0), (1e9, 10.0)] {
            let a = cable(l, drop, -1.0).solve(f, Site::GroundPlane).unwrap();
            let mut fine = 0.0;
            for t in 0..=90 {
                for h in 0..=48 {
                    for v in a.field_on(a.circle(d), (t as f64 / 90.0, h as f64 / 48.0)) {
                        fine = if v > fine { v } else { fine };
                    }
                }
            }
            let e = db(fine / a.field(d));
            miss = if e > miss { e } else { miss };
        }
    }
    println!("missed by the search: {miss:.2} dB");
    assert!(miss < 0.3);
}

/// The formula for a current without geometry stays inside the error it prints, and that error is
/// not larger than needed (fine grid: the resonances of the cable decide).
#[test]
fn probe_formula_inside_its_printed_error() {
    let mut seen = [(0.0f64, 0.0f64); 2];
    for l in [0.5, 1.0, 1.5, 2.0] {
        let mut f = F_MIN;
        while f <= F_MAX {
            let a = cable(l, 0.0, -1.0).solve(f, Site::GroundPlane).unwrap();
            for d in [3.0, 10.0] {
                let e = db(probe_field(f, l, d).unwrap() * a.largest_current() / a.field(d));
                let s = &mut seen[usize::from(f > 300e6)];
                *s = (if e < s.0 { e } else { s.0 }, if e > s.1 { e } else { s.1 });
            }
            f *= 1.025;
        }
    }
    println!("current x length formula, dB: {seen:.1?}");
    for (s, f) in seen.into_iter().zip([100e6, 500e6]) {
        let (lo, hi) = probe_error(f);
        assert!(
            s.0 >= lo && s.0 < lo + 1.0 && s.1 <= hi && s.1 > hi - 1.0,
            "{f:e}: {s:?}"
        );
    }
}

#[test]
fn common_mode_is_the_sum_and_never_silently_zero() {
    let (a, b) = ([1.0, -2.0], [-0.999_99, 2.0]);
    let s = common_mode(&[&a, &b]).unwrap();
    assert!((s[0] - 1e-5).abs() < 1e-15 && s[1] == 0.0);
    let e = common_mode(&[&[1.0, 2.0], &[-1.0, -2.0]]).unwrap_err();
    assert!(e.contains("no common-mode path"), "{e}");
    // rounding of large currents is no common mode
    assert!(common_mode(&[&[0.3], &[-0.1], &[-0.2]]).is_err());
    assert!(common_mode(&[&[0.0]]).is_err());
    assert!(common_mode(&[&[1.0, f64::NAN]]).is_err());
    assert!(common_mode(&[]).is_err());
    assert!(common_mode(&[&[1.0], &[1.0, 2.0]]).is_err());
}

#[test]
fn what_was_not_checked_is_refused() {
    let k = cable(1.0, 0.0, -1.0);
    for (k, site, word) in [
        (Cable { board: 0.0, ..k }, Site::GroundPlane, "board length"),
        (
            Cable { length: 3.5, ..k },
            Site::GroundPlane,
            "cable length",
        ),
        (
            Cable {
                height: f64::NAN,
                ..k
            },
            Site::GroundPlane,
            "height",
        ),
        (Cable { radius: 0.0, ..k }, Site::GroundPlane, "radius"),
        (Cable { radius: 0.006, ..k }, Site::GroundPlane, "radius"),
        (
            Cable {
                radius: 0.004,
                board: 0.03,
                ..k
            },
            Site::GroundPlane,
            "too short",
        ),
        (Cable { drop: 0.9, ..k }, Site::GroundPlane, "vertical part"),
        (
            Cable { drop: 0.8, ..k },
            Site::GroundPlane,
            "open cable end",
        ),
        (
            Cable {
                end: FarEnd::Ground(0.0),
                ..k
            },
            Site::GroundPlane,
            "must reach",
        ),
        (
            cable(1.0, 0.8, 0.0),
            Site::FreeSpace,
            "needs a ground plane",
        ),
        (cable(1.0, 0.8, f64::INFINITY), Site::GroundPlane, "far end"),
    ] {
        let e = k.solve(100e6, site).err().unwrap();
        assert!(e.contains(word), "{word}: {e}");
    }
    for f in [29e6, 1.01e9, f64::NAN] {
        assert!(k.solve(f, Site::GroundPlane).is_err());
        assert!(probe_field(f, 1.0, 3.0).is_err());
    }
    let zs = Cplx { re: 50.0, im: 0.0 };
    assert!(emission_curve(&k, Known::Voltage { zs }, 0.3, 30e6, 31e6).is_err());
    let l = Loop {
        area: 1e-3,
        around: None,
    };
    assert!(l.field(900e6, 3.0).unwrap_err().contains("third"));
    assert!(
        Loop {
            around: Some(0.05),
            ..l
        }
        .field(50e6, 3.0)
        .unwrap_err()
        .contains("at least")
    );
    assert!(Loop { area: -1.0, ..l }.pickup(50e6).is_err());
    assert!(notes().iter().any(|n| n.contains("NOT included")));
}

/// Board and cable of the same length are a short dipole: its reactance is that of the two halves
/// in series.
#[test]
fn the_capacitance_of_a_board() {
    for (b, radius) in [(0.1, 1e-3), (0.2, 1e-3), (0.2, 4e-3)] {
        let c = Cable {
            board: b,
            length: b,
            height: 1.5,
            drop: 0.0,
            radius,
            end: FarEnd::Open,
        };
        let x = -c.solve(30e6, Site::GroundPlane).unwrap().z.im;
        let want = 2.0 / (2.0 * PI * 30e6 * c.board_capacitance());
        assert!((x / want - 1.0).abs() < 0.12, "{b} {radius}: {x} {want}");
    }
}
