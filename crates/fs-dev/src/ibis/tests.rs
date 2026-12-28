//! Slopes of the load function against differences, and the current balance of its nodes.

use super::*;
use fs_ibis::edges::Guard;
use fs_ibis::selfmade::{Contents, OdtForm, Toy, file};
use fs_ibis::{Corner, Ibis, PartOptions};

fn element(t: &Toy) -> Element {
    let o = Contents {
        isso: true,
        odt: Some((OdtForm::Submodel, 50.0)),
        ..Contents::default()
    };
    let f = Ibis::read(file("M", t, &o).into_bytes()).unwrap();
    let p = f.part("M", Corner::Typ, &PartOptions::default()).unwrap();
    p.element(None).unwrap()
}

#[test]
fn slopes_of_the_load() {
    for t in [Toy::cmos(), Toy::ecl()] {
        let mut e = element(&t);
        let s = t.vdd / 1.2;
        // the first and the last pad voltage below are outside of this range
        e.drive.as_mut().unwrap().guard = Some(Guard {
            cover: [0.2, 0.1],
            low: 0.6 * s,
            high: 1.2 * s,
            width: 0.7 * s,
        });
        for driving in [false, true] {
            let act = |k| Act {
                k,
                on: if driving { 1.0 } else { 0.0 },
                holds: &[],
                pulses: &[],
            };
            for k in [(0.0, 1.0), (1.0, 0.0), (0.3, 0.4), (-0.6, 0.7), (0.8, -0.5)] {
                for v in [
                    [0.31, 1.17, 0.013],
                    [0.83, 1.09, -0.021],
                    [1.43, 1.243, 0.031],
                ] {
                    let v = v.map(|x| x * s);
                    let f = conduction(&e, &v, &act(k), 1e-12);
                    // straight lines between the points of the tables: exact for a small step
                    let h = 1e-6;
                    for c in 0..3 {
                        let mut w = [v, v];
                        w[0][c] -= h;
                        w[1][c] += h;
                        let d = w.map(|w| conduction(&e, &w, &act(k), 1e-12).i);
                        for (n, slopes) in f.g.iter().enumerate() {
                            let g = (d[1][n] - d[0][n]) / (2.0 * h);
                            let err = (g - slopes[c]).abs();
                            assert!(err < 1e-6, "{k:?} {v:?} {n} {c}: {g:e} {:e}", slopes[c]);
                        }
                    }
                }
            }
        }
    }
}

/// Only voltage differences count when all supplies move together, except for the droop factors,
/// which look at the supply voltage itself.
#[test]
fn the_file_counts_from_its_own_ground() {
    let mut e = element(&Toy::cmos());
    (e.isso_pu, e.isso_pd) = (None, None);
    let act = Act {
        k: (0.5, 0.5),
        on: 0.0,
        holds: &[],
        pulses: &[],
    };
    let at = |x: f64| conduction(&e, &[0.4 + x, 1.2 + x, x], &act, 0.0).i;
    let (a, b) = (at(0.0), at(0.25));
    for n in 0..2 {
        assert!((a[n] - b[n]).abs() < 1e-12, "{a:?} {b:?}");
    }
}
