use super::cma::cholesky;
use super::*;
use crate::sha256::{Sha256, hex};

fn cont(name: &str, min: f64, max: f64, start: Option<f64>) -> Param {
    Param::range(name, min, max, start, Kind::Continuous { log: None }).unwrap()
}

fn series(name: &str, min: f64, max: f64, start: f64, s: Series) -> Param {
    Param::range(name, min, max, Some(start), Kind::Series(s)).unwrap()
}

fn options(method: Method, seed: u64) -> Options {
    Options {
        method,
        seed,
        max_designs: None,
    }
}

const MIN: Want = Want::Minimize;

fn limits(min: Option<f64>, max: Option<f64>) -> Want {
    Want::Limits {
        min,
        max,
        scale: None,
    }
}

fn goals(g: &[(&str, Want)]) -> Goals {
    let v: Vec<_> = g.iter().map(|(n, w)| (n.to_string(), *w)).collect();
    Goals::new(&v).unwrap()
}

/// Run a search to its end; the search and the hash of all designs in their order.
fn run(
    params: Vec<Param>,
    o: Options,
    g: &Goals,
    f: impl Fn(&[f64]) -> Vec<Option<f64>>,
) -> (Search, String) {
    run_at(params, o, g, |v| vec![f(v)])
}

/// The same with the values of several operating conditions.
fn run_at(
    params: Vec<Param>,
    o: Options,
    g: &Goals,
    f: impl Fn(&[f64]) -> Vec<Vec<Option<f64>>>,
) -> (Search, String) {
    let mut s = Search::new(Space::new(params).unwrap(), o, g);
    let mut h = Sha256::default();
    let mut seen = 0;
    loop {
        let batch = s.next_batch();
        if batch.is_empty() {
            break;
        }
        let mut scores = vec![];
        for d in &batch {
            seen += 1;
            assert_eq!(d.number, seen);
            for v in &d.values {
                h.update(&v.to_bits().to_be_bytes());
            }
            let rows = f(&d.values);
            scores.push((g.judge(&rows).0, rows.concat()));
        }
        s.tell(scores);
    }
    assert_eq!(s.designs().1, seen);
    assert!(s.stop().is_some());
    assert!(s.next_batch().is_empty(), "stays finished");
    (s, hex(&h.finish())[..16].to_string())
}

fn sphere(v: &[f64]) -> Vec<Option<f64>> {
    let mut s = 0.0;
    for (i, x) in v.iter().enumerate() {
        let d = x - 0.3 - 0.05 * i as f64;
        s += d * d;
    }
    vec![Some(s)]
}

fn valley(v: &[f64]) -> Vec<Option<f64>> {
    let mut s = 0.0;
    for w in v.windows(2) {
        let (a, b) = (w[1] - w[0] * w[0], 1.0 - w[0]);
        s += 100.0 * a * a + b * b;
    }
    vec![Some(s)]
}

/// A divider from 5 V: ratio and current.
fn divider(v: &[f64]) -> Vec<Option<f64>> {
    let sum = v[0] + v[1];
    vec![Some(5.0 * v[1] / sum), Some(5.0 / sum)]
}

#[test]
fn series_tables() {
    // sums of the published tables (three digits)
    for (s, n, sum) in [
        (Series::E3, 3, 790),
        (Series::E6, 6, 1950),
        (Series::E12, 12, 4290),
        (Series::E24, 24, 9010),
        (Series::E48, 48, 18_313),
        (Series::E96, 96, 37_070),
        (Series::E192, 192, 74_599),
    ] {
        let d = s.decade();
        assert_eq!((d.len(), d.iter().sum::<u32>()), (n, sum), "{s:?}");
        assert!(d.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(Series::parse(&format!("{s:?}").to_lowercase()), Some(s));
    }
    assert_eq!(Series::parse("E7"), None);
    assert!(Series::E192.decade().contains(&920));
}

#[test]
fn grids_and_scales() {
    let p = series("R", 1e3, 1e5, 5e3, Series::E24);
    assert_eq!(p.levels(), Some(49));
    assert_eq!((p.value(0.0), p.value(1.0)), (1e3, 1e5));
    assert_eq!(p.start_moved, Some(5.1e3));
    // the limits belong to the range even when they were read one bit off
    let up = |v: f64| f64::from_bits(v.to_bits() + 1);
    let p = series("C", up(4.7e-9), 1e-7, up(4.7e-9), Series::E12);
    assert_eq!((p.value(0.0), p.value(1.0)), (4.7e-9, 1e-7));
    assert_eq!(p.start_moved, None);

    let p = cont("a", 1.0, 100.0, Some(10.0));
    assert_eq!((p.value(0.5), p.value(0.25)), (10.0, 3.1622777));
    let p = cont("a", 0.6, 1.2, Some(0.8137));
    assert_eq!((p.value(0.5), p.value(p.start)), (0.9, 0.8137));
    let p = cont("a", -0.1, 0.3, Some(0.0));
    assert_eq!(p.value(p.start).to_bits(), 0, "exactly +0");
    let log = Kind::Continuous { log: Some(false) };
    let p = Param::range("a", 1.0, 100.0, None, log).unwrap();
    assert_eq!(p.value(0.5), 50.5);
    // rounding never leaves the range
    let p = cont("a", 1.234567891, 1.234567892, None);
    for i in 0..=10 {
        let v = p.value(f64::from(i) / 10.0);
        assert!((1.234567891..=1.234567892).contains(&v));
    }

    let p = Param::range("n", 0.5, 4.0, Some(2.0), Kind::Integer).unwrap();
    assert_eq!(p.levels(), Some(4));
    assert_eq!(p.value(p.start), 2.0);
    let p = Param::list("r", &[5.0, 1.0, 2.2], Some(4.0)).unwrap();
    assert_eq!((p.value(0.0), p.value(0.5), p.value(1.0)), (1.0, 2.2, 5.0));
    assert_eq!(p.start_moved, Some(5.0));
    assert_eq!((p.at_edge(0.0), p.at_edge(0.5), p.at_edge(1.0)), (-1, 0, 1));
}

#[test]
fn parameter_errors() {
    let r = |min, max, start, kind| Param::range("Rx", min, max, start, kind).unwrap_err();
    let free = || Kind::Continuous { log: None };
    let e24 = || Kind::Series(Series::E24);
    for (e, part) in [
        (r(2.0, 1.0, None, free()), "larger than max"),
        (r(1.0, 1.0, None, free()), "nothing to search"),
        (r(f64::NAN, 1.0, None, free()), "finite"),
        (r(1.0, 2.0, Some(3.0), free()), "outside the range"),
        (r(1.0, 2.0, Some(f64::NAN), free()), "outside the range"),
        (
            r(0.0, 2.0, None, Kind::Continuous { log: Some(true) }),
            "min > 0",
        ),
        (r(0.0, 2.0, None, e24()), "min > 0"),
        (r(1.21, 1.29, None, e24()), "no allowed value"),
        (r(1.21, 1.31, None, e24()), "only 1.3 is allowed"),
        (r(0.2, 0.8, None, Kind::Integer), "no allowed value"),
        (
            Param::list("Rx", &[], None).unwrap_err(),
            "no allowed value",
        ),
        (
            Param::list("Rx", &[1.0, 2.0, 1.0], None).unwrap_err(),
            "listed twice",
        ),
        (
            Param::list("Rx", &[1.0, 2.0], Some(3.0)).unwrap_err(),
            "outside",
        ),
    ] {
        assert!(e.starts_with("Rx: ") && e.contains(part), "{e}");
    }
    assert!(Space::new(vec![]).is_err());
    let twice = vec![cont("R1", 1.0, 2.0, None), cont("r1", 1.0, 2.0, None)];
    assert!(Space::new(twice).unwrap_err().contains("twice"));
}

#[test]
fn ranking_of_designs() {
    let g = goals(&[
        ("a", limits(None, Some(2.0))),
        ("b", limits(Some(-1.0), Some(3.0))),
        ("c", Want::Maximize),
    ]);
    let j = |a: f64, b: f64, c: f64| g.judge(&[vec![Some(a), Some(b), Some(c)]]).0;
    let miss = |a: Option<f64>, b| g.judge(&[vec![a, b, None]]).0;
    // best first
    let order = [
        j(2.0, 3.0, 5.0),
        j(0.0, 0.0, 4.0),
        j(2.2, 0.0, 9.0), // 10 % over
        j(0.0, 3.4, 9.0), // 20 % of the half width
        j(2.4, 3.4, 9.0),
        miss(Some(1.0), Some(1.0)),
        miss(Some(4.0), Some(1.0)),
        miss(Some(1.0), None),
        miss(None, None),
    ];
    for w in order.windows(2) {
        assert!(w[0] < w[1], "{w:?}");
    }
    assert_eq!(j(f64::NAN, 0.0, 1.0).class, 2);
    assert_eq!(g.judge(&[]).0.class, 2);
}

#[test]
fn worst_operating_condition_counts() {
    let g = goals(&[
        ("a", limits(Some(1.0), Some(3.0))),
        ("b", limits(Some(10.0), None)),
        ("c", Want::Maximize),
    ]);
    let row = |a, b, c| vec![Some(a), Some(b), Some(c)];
    let (s, r) = g.judge(&[
        row(2.0, 12.0, 7.0),
        row(2.9, 11.0, 6.0),
        row(1.2, 15.0, 8.0),
    ]);
    assert_eq!((s.class, s.key), (0, -6.0));
    assert_eq!((r[0].value, r[0].condition), (Some(2.9), 1));
    assert!((r[0].margin.unwrap() - 0.1).abs() < 1e-12);
    assert_eq!((r[1].value, r[1].condition), (Some(11.0), 1));
    assert_eq!(
        (r[2].value, r[2].condition, r[2].margin),
        (Some(6.0), 1, None)
    );
    // one condition without a result
    let (s, r) = g.judge(&[row(2.0, 12.0, 7.0), vec![None; 3]]);
    assert_eq!((s.class, s.missing, r[0].missing), (2, 3, 1));
    assert_eq!(r[0].value, Some(2.0));
    // a missed limit at one condition
    let (s, r) = g.judge(&[row(2.0, 12.0, 7.0), row(2.0, 8.0, 7.0)]);
    assert_eq!((s.class, r[1].margin), (1, Some(-0.2)));
    assert!((s.key - 0.04).abs() < 1e-15);
}

#[test]
fn goal_errors() {
    let e = |g: &[(&str, Want)]| {
        let v: Vec<_> = g.iter().map(|(n, w)| (n.to_string(), *w)).collect();
        Goals::new(&v).unwrap_err()
    };
    let scale = |s| Want::Limits {
        min: None,
        max: Some(0.0),
        scale: Some(s),
    };
    assert!(e(&[]).contains("no goal"));
    assert!(e(&[("a", MIN), ("b", Want::Maximize)]).contains("goals a and b"));
    assert!(e(&[("a", limits(None, None))]).contains("give min, max"));
    assert!(e(&[("a", limits(Some(2.0), Some(1.0)))]).contains("larger than max"));
    assert!(e(&[("a", limits(None, Some(0.0)))]).contains("add scale"));
    assert!(e(&[("a", limits(Some(1.0), Some(1.0)))]).contains("add scale"));
    assert!(e(&[("a", limits(Some(f64::INFINITY), None))]).contains("finite"));
    assert!(e(&[("a", scale(0.0))]).contains("larger than 0"));
    assert!(Goals::new(&[("a".into(), scale(0.1))]).is_ok());
}

#[test]
fn cholesky_by_hand() {
    let c = [4.0, 12.0, -16.0, 12.0, 37.0, -43.0, -16.0, -43.0, 98.0];
    let a = [2.0, 0.0, 0.0, 6.0, 1.0, 0.0, -8.0, 5.0, 3.0];
    assert_eq!(cholesky(&c, 3).unwrap(), a);
    assert_eq!(cholesky(&[1.0, 1.0, 1.0, 1.0], 2), None);
    assert_eq!(cholesky(&[f64::NAN], 1), None);
}

/// The path of each method, as a hash over the bits of all designs: the same everywhere.
#[test]
fn stored_paths() {
    let g = goals(&[("f", MIN)]);
    let sph = |n: usize| -> Vec<Param> {
        (0..n)
            .map(|i| cont(&format!("p{i}"), -1.0, 1.0, Some(-0.5)))
            .collect()
    };
    let val = |n: usize| -> Vec<Param> {
        (0..n)
            .map(|i| cont(&format!("p{i}"), -2.0, 2.0, Some(-1.0)))
            .collect()
    };
    let grid = || {
        vec![
            series("a", 1e2, 1e6, 2e3, Series::E96),
            series("b", 1e2, 1e6, 2e3, Series::E96),
        ]
    };
    let mut got = vec![];
    for m in [Method::Simplex, Method::Cma, Method::Random] {
        got.push(run(sph(3), options(m, 1), &g, sphere).1);
        got.push(run(val(2), options(m, 1), &g, valley).1);
        let g = goals(&[("v", limits(Some(1.2399), Some(1.2401))), ("i", MIN)]);
        got.push(run(grid(), options(m, 1), &g, divider).1);
    }
    got.push(run(val(6), options(Method::Auto, 1), &g, valley).1);
    let want = [
        "f9a2199d16c2d3d6",
        "555ae51cb22a1c11",
        "0823fb95c5410cb1",
        "d769a59357a86349",
        "2e6cc1fc497417d7",
        "c0eb7df027339e54",
        "8aff51c9d9d9d2bf",
        "32939fbda3ed9a60",
        "41e3a17394aba4c5",
        "d88fd7f6f516ce3e",
    ];
    assert_eq!(got, want);
}

#[test]
fn the_seed_changes_the_path_and_nothing_else_does() {
    let g = goals(&[("f", MIN)]);
    let p = || vec![cont("a", -2.0, 2.0, None), cont("b", -2.0, 2.0, None)];
    let one = run(p(), options(Method::Cma, 1), &g, valley).1;
    assert_eq!(run(p(), options(Method::Cma, 1), &g, valley).1, one);
    assert_ne!(run(p(), options(Method::Cma, 2), &g, valley).1, one);
}

#[test]
fn methods_find_known_minima() {
    let g = goals(&[("f", MIN)]);
    for seed in 1..=5 {
        for (m, n, sphere_to, valley_to) in [
            (Method::Simplex, 2, 1e-5, 1e-3),
            (Method::Cma, 2, 1e-5, 0.1),
            (Method::Auto, 6, 1e-3, 5.0),
        ] {
            let p = |a: f64| -> Vec<Param> {
                (0..n)
                    .map(|i| cont(&format!("p{i}"), -a, a, Some(-0.5 * a)))
                    .collect()
            };
            let (s, _) = run(p(1.0), options(m, seed), &g, sphere);
            let key = s.best().unwrap().1.key;
            assert!(key < sphere_to, "{m:?} sphere {seed}: {key}");
            let (s, _) = run(p(2.0), options(m, seed), &g, valley);
            let key = s.best().unwrap().1.key;
            assert!(key < valley_to, "{m:?} valley {seed}: {key}");
        }
    }
}

#[test]
fn small_grid_is_run_completely() {
    let p = || {
        vec![
            series("a", 1e3, 9.1e3, 2e3, Series::E12),
            series("b", 1e3, 9.1e3, 2e3, Series::E12),
        ]
    };
    let g = goals(&[("v", limits(Some(1.3), Some(1.7))), ("i", MIN)]);
    let (s, _) = run(p(), options(Method::Auto, 1), &g, divider);
    assert_eq!(s.stop(), Some(Stop::AllCombinations));
    assert_eq!(s.designs(), (144, 144), "the neighbours are known already");
    // by hand: all pairs
    let v = Series::E12.decade();
    let mut best = (f64::INFINITY, 0.0, 0.0);
    for a in &v {
        for b in &v {
            let (a, b) = (f64::from(*a) * 10.0, f64::from(*b) * 10.0);
            let r = divider(&[a, b]);
            let (u, i) = (r[0].unwrap(), r[1].unwrap());
            if (1.3..=1.7).contains(&u) && i < best.0 {
                best = (i, a, b);
            }
        }
    }
    let (d, score) = s.best().unwrap();
    assert_eq!((score.class, score.key), (0, best.0));
    assert_eq!(d.values, [best.1, best.2]);
    assert!(
        s.neighbours()
            .is_some_and(|n| n.iter().all(|x| x.score > score))
    );
    // start design first
    let mut s = Search::new(Space::new(p()).unwrap(), options(Method::Auto, 1), &g);
    assert_eq!(s.next_batch()[0].values, [1.8e3, 1.8e3]);
}

#[test]
fn limits_only_stops_at_the_first_good_batch() {
    let g = goals(&[("v", limits(Some(1.2399), Some(1.2401)))]);
    let p = vec![
        cont("a", 1e2, 1e6, Some(3e3)),
        cont("b", 1e2, 1e6, Some(1e3)),
    ];
    let (s, _) = run(p, options(Method::Auto, 1), &g, |v| {
        divider(v)[..1].to_vec()
    });
    assert_eq!(s.stop(), Some(Stop::LimitsMet));
    let (n, all) = s.designs();
    assert!(n < 100, "{n}");
    assert_eq!(s.best().unwrap().1.class, 0);
    // the final check: 1 % of the range is far more than the limits allow
    let nb = s.neighbours().unwrap();
    assert_eq!((nb.len(), all - n), (4, 4));
    assert!(nb.iter().all(|x| x.score.class == 1));
}

#[test]
fn stop_rules() {
    let p = |n: usize| -> Vec<Param> {
        (0..n)
            .map(|i| cont(&format!("p{i}"), -1.0, 1.0, None))
            .collect()
    };
    // no better design in the last 100
    let (s, _) = run(
        p(2),
        options(Method::Auto, 1),
        &goals(&[("f", MIN)]),
        |_| vec![Some(1.0)],
    );
    assert_eq!(s.stop(), Some(Stop::NoBetter(100)));
    assert_eq!(s.best().unwrap().0.number, 1, "of equal designs the first");
    // limits that contradict each other: only the limit of designs ends it
    let g = goals(&[
        ("a", limits(Some(1.0), None)),
        ("b", limits(None, Some(0.5))),
    ]);
    let same = |v: &[f64]| vec![Some(v[0]), Some(v[0])];
    let (s, _) = run(p(2), options(Method::Auto, 1), &g, same);
    assert_eq!(s.stop(), Some(Stop::MaxDesigns));
    assert_eq!(s.designs().0, 400);
    assert_eq!(s.best().unwrap().1.class, 1);
    // any limit is kept exactly, whatever the batch size
    for max in 1..12 {
        for m in [Method::Simplex, Method::Cma, Method::Random] {
            let o = Options {
                max_designs: Some(max),
                ..options(m, 1)
            };
            let (s, _) = run(p(2), o, &goals(&[("f", MIN)]), sphere);
            assert_eq!((s.stop(), s.designs().0), (Some(Stop::MaxDesigns), max));
        }
    }
    // a grid that one method keeps repeating
    let small = vec![Param::list("a", &[1.0, 2.0, 3.0], None).unwrap()];
    let (s, _) = run(
        small,
        options(Method::Cma, 1),
        &goals(&[("f", MIN)]),
        sphere,
    );
    assert_eq!(s.stop(), Some(Stop::NoProgress));
    assert_eq!(s.designs(), (3, 3));
    assert!(s.repeats() > 1000);
}

#[test]
fn failing_runs() {
    let p = |n: usize| -> Vec<Param> {
        (0..n)
            .map(|i| cont(&format!("p{i}"), -1.0, 1.0, Some(-0.9)))
            .collect()
    };
    let g = goals(&[("f", MIN)]);
    for m in [Method::Auto, Method::Cma, Method::Random] {
        for n in [1, 3, 7] {
            // nothing ever works: soon over, half of the tries spread over the whole box
            let (s, _) = run(p(n), options(m, 1), &g, |_| vec![None]);
            assert_eq!(s.stop(), Some(Stop::NoResult));
            let (count, all) = s.designs();
            assert_eq!(count, all, "no final check without a result");
            assert!(count >= 5 * (n + 1) && count <= 5 * (n + 1) + 16, "{count}");
            assert!(2 * s.random >= count, "{m:?} {n}: {} of {count}", s.random);
            assert!(s.neighbours().is_none());
        }
    }
    // the start and everything around it fails, a tenth of the box works
    let far = |v: &[f64]| vec![(v[0] > 0.6 && v[1] > 0.0).then(|| sphere(v)[0].unwrap())];
    for seed in 1..=5 {
        let (s, _) = run(p(2), options(Method::Auto, seed), &g, far);
        let (d, score) = s.best().unwrap();
        assert_eq!(score.class, 0);
        assert!((d.values[0] - 0.6).abs() < 0.02, "{seed}: {:?}", d.values);
        assert!((d.values[1] - 0.35).abs() < 0.05, "{seed}: {:?}", d.values);
    }
    // one of two goals never has a value
    let g = goals(&[("f", MIN), ("x", limits(None, Some(1.0)))]);
    let (s, _) = run(p(2), options(Method::Auto, 1), &g, |v| {
        vec![sphere(v)[0], None]
    });
    assert_eq!(s.stop(), Some(Stop::NoResult));
    assert!(s.designs().0 < 40);
}

#[test]
fn a_better_neighbour_is_taken() {
    // the search is cut short, so the check still finds better designs
    let p = || {
        vec![
            series("a", 1e2, 1e6, 1e3, Series::E96),
            series("b", 1e2, 1e6, 1e3, Series::E96),
        ]
    };
    let g = goals(&[("i", MIN)]);
    let f = |v: &[f64]| vec![divider(v)[1]];
    let o = Options {
        max_designs: Some(9),
        ..options(Method::Simplex, 1)
    };
    let (s, _) = run(p(), o, &g, f);
    let (searched, all) = s.designs();
    assert_eq!(searched, 9);
    let best = s.best().unwrap().0;
    // the limit leaves no room for a second round: better design taken, not checked
    // (3 neighbours: one parameter is at its edge)
    assert!(all == 12 && best.number > 9, "{all} {best:?}");
    assert!(s.neighbours().is_none());
}

#[test]
fn edges_are_reported() {
    let p = vec![
        cont("a", 1.0, 2.0, None),
        cont("b", 1.0, 2.0, None),
        cont("c", 1.0, 2.0, None),
    ];
    let (s, _) = run(p, options(Method::Auto, 1), &goals(&[("f", MIN)]), |v| {
        vec![Some(v[0] - v[1] + (v[2] - 1.4) * (v[2] - 1.4))]
    });
    assert_eq!(s.at_edge(), [(0, false), (1, true)]);
}

/// Stopping and replaying the known scores continues with the same designs.
#[test]
fn replay_continues_the_path() {
    let window = goals(&[
        ("a", limits(Some(0.9), Some(0.91))),
        ("f", limits(None, Some(3.0))),
    ]);
    for g in [goals(&[("f", MIN)]), window] {
        let new = || {
            let p = (0..6).map(|i| cont(&format!("p{i}"), -2.0, 2.0, None));
            let space = Space::new(p.collect()).unwrap();
            Search::new(space, options(Method::Auto, 3), &g)
        };
        let score = |d: &Design| {
            let mut v = valley(&d.values);
            if g.goals().len() == 2 {
                v.insert(0, Some(d.values[0] * d.values[5]));
            }
            (g.judge(std::slice::from_ref(&v)).0, v)
        };
        let mut s = new();
        let mut log = vec![];
        loop {
            let b = s.next_batch();
            if b.is_empty() {
                break;
            }
            let sc: Vec<_> = b.iter().map(score).collect();
            s.tell(sc.clone());
            log.extend(b.into_iter().zip(sc));
        }
        let mut s = new();
        let mut at = 0;
        loop {
            let b = s.next_batch();
            if b.is_empty() {
                break;
            }
            let known = &log[at..at + b.len()];
            assert!(b.iter().zip(known).all(|(d, k)| *d == k.0));
            s.tell(known.iter().map(|k| k.1.clone()).collect());
            at += b.len();
        }
        assert_eq!(at, log.len());
    }
}

#[test]
fn a_start_set_later_acts_like_a_given_one() {
    let e24 = Kind::Series(Series::E24);
    let given = Param::range("Rx", 1e3, 1e5, Some(5e3), e24.clone()).unwrap();
    let mut p = Param::range("Rx", 1e3, 1e5, None, e24).unwrap();
    assert_eq!(p.start_value(), 1e4, "middle");
    for outside in [999.0, 1.01e5, f64::NAN] {
        assert!(!p.start_at(outside));
        assert_eq!((p.start_value(), p.start_moved), (1e4, None));
    }
    assert!(p.start_at(5e3));
    assert_eq!((p.start_value(), p.start_moved), (5.1e3, Some(5.1e3)));
    assert_eq!(p.start.to_bits(), given.start.to_bits());
    // an end that is one bit off is inside
    assert!(p.start_at(1e3f64.next_down()));
    assert_eq!((p.start_value(), p.start_moved), (1e3, None));
    let mut l = Param::list("N", &[1.0, 2.0, 5.0], None).unwrap();
    assert!(l.start_at(4.0) && l.start_value() == 5.0 && !l.start_at(6.0));
}

/// Level in dB behind two RC sections, the second one loading the first: the closed form.
fn rc2(v: &[f64], f: f64) -> f64 {
    let w = 2.0 * std::f64::consts::PI * f;
    let (a, b) = (v[0] * v[2], v[1] * v[3]);
    let re = 1.0 - w * w * a * b;
    let im = w * (a + b + v[0] * v[3]);
    -10.0 * fs_libm::log10(re * re + im * im)
}

const POINTS: [(&str, f64); 4] = [("a", 300.0), ("b", 1e3), ("c", 3e3), ("d", 1e4)];

/// The level of a known filter at four frequencies, each within 0.05 dB.
fn rc2_goals() -> Goals {
    let known = [2.2e3, 6.8e3, 4.7e-8, 1e-8];
    let near = |f: f64| limits(Some(rc2(&known, f) - 0.05), Some(rc2(&known, f) + 0.05));
    goals(&POINTS.map(|(n, f)| (n, near(f))))
}

fn rc2_params(start: [f64; 4]) -> Vec<Param> {
    let [a, b, c, d] = start;
    vec![
        cont("r1", 1e2, 1e5, Some(a)),
        cont("r2", 1e2, 1e5, Some(b)),
        cont("c1", 1e-10, 1e-6, Some(c)),
        cont("c2", 1e-10, 1e-6, Some(d)),
    ]
}

/// Smooth values with limits: a few designs, where the simplex takes many times as many.
#[test]
fn slopes_meet_limits_in_few_designs() {
    let g = rc2_goals();
    let f = |v: &[f64]| POINTS.iter().map(|p| Some(rc2(v, p.1))).collect();
    let mut sum = [0, 0];
    for start in [
        [1e3, 1e4, 1e-7, 3.3e-9],
        [1e4, 1e4, 1e-8, 1e-8],
        [4.7e3, 2.2e3, 1e-8, 4.7e-8],
        [1e3, 1e3, 1e-7, 1e-8],
    ] {
        for (m, sum) in [Method::Auto, Method::Simplex].into_iter().zip(&mut sum) {
            let (s, _) = run(rc2_params(start), options(m, 1), &g, f);
            let want = [Slopes::No, Slopes::All][usize::from(m == Method::Auto)];
            assert_eq!(s.slopes(), want, "{start:?}");
            *sum += s.designs().0;
            if m == Method::Auto {
                assert_eq!(s.stop(), Some(Stop::LimitsMet), "{start:?}");
            }
        }
    }
    assert!(sum[0] <= 100 && sum[1] > 4 * sum[0], "{sum:?}");
}

/// The worst condition changes along the way: each one has its own line.
#[test]
fn slopes_at_every_operating_condition() {
    let g = goals(&[("v", limits(Some(0.99), Some(1.01)))]);
    let p = || {
        vec![
            cont("a", 0.0, 2.0, Some(0.2)),
            cont("b", 0.0, 2.0, Some(1.8)),
        ]
    };
    let f = |v: &[f64]| vec![vec![Some(v[0] + v[1])], vec![Some(v[0] - 2.0 * v[1] + 1.0)]];
    let (s, _) = run_at(p(), options(Method::Auto, 1), &g, f);
    assert_eq!((s.stop(), s.slopes()), (Some(Stop::LimitsMet), Slopes::All));
    assert!(s.designs().0 <= 6, "straight lines: {}", s.designs().0);
}

/// Parts of a series: the forecast walks over the grid. By hand: 5 V * b / (a + b).
#[test]
fn slopes_on_a_grid_and_at_an_edge() {
    let g = goals(&[
        ("v", limits(Some(1.235), Some(1.245))),
        ("i", limits(None, Some(5e-5))),
    ]);
    let e96 = |n, start| series(n, 1e3, 1e6, start, Series::E96);
    let mut sum = [0, 0];
    for (a, b) in [(1e5, 3.3e4), (1e6, 1e6), (1e3, 1e3), (1e6, 1e3)] {
        for (m, sum) in [Method::Auto, Method::Simplex].into_iter().zip(&mut sum) {
            let (s, _) = run(vec![e96("a", a), e96("b", b)], options(m, 1), &g, divider);
            assert_eq!(s.stop(), Some(Stop::LimitsMet), "{a} {b}");
            let r = divider(&s.best().unwrap().0.values);
            let (v, i) = (r[0].unwrap(), r[1].unwrap());
            assert!((1.235..=1.245).contains(&v) && i <= 5e-5);
            *sum += s.designs().0;
        }
    }
    assert!(sum[0] < sum[1], "{sum:?}");
}

/// Where no line leads on, the other methods take over with the same limit of designs.
#[test]
fn slopes_hand_over() {
    let p = || {
        vec![
            cont("a", 0.0, 1.0, Some(0.2)),
            cont("b", 0.0, 1.0, Some(0.2)),
        ]
    };
    let go = |g: &Goals, f: &dyn Fn(&[f64]) -> Vec<Option<f64>>| {
        run(p(), options(Method::Auto, 1), g, f).0
    };
    let g = goals(&[("x", limits(Some(0.9), None))]);
    // a jump: no slope at the start
    let s = go(&g, &|v| vec![Some(f64::from(u8::from(v[0] > 0.3)))]);
    assert_eq!(
        (s.slopes(), s.stop()),
        (Slopes::Until(3), Some(Stop::LimitsMet))
    );
    // no value beside the start
    let s = go(&g, &|v| {
        vec![(v[0] <= 0.2 || v[0] > 0.3).then_some(v[0] + v[1])]
    });
    assert_eq!(
        (s.slopes(), s.stop()),
        (Slopes::Until(3), Some(Stop::LimitsMet))
    );
    // no value at the end of the first steps: shorter ones get there
    let s = go(&goals(&[("x", limits(Some(0.9), Some(0.92)))]), &|v| {
        let x = 1.5 * v[0] + v[0] * v[0];
        vec![(x < 0.94).then_some(x)]
    });
    assert_eq!((s.slopes(), s.stop()), (Slopes::All, Some(Stop::LimitsMet)));
    // nothing anywhere
    let s = go(&g, &|_| vec![None]);
    assert_eq!(
        (s.slopes(), s.stop()),
        (Slopes::Until(3), Some(Stop::NoResult))
    );
    // limits that contradict each other
    let g = goals(&[
        ("a", limits(Some(0.8), None)),
        ("b", limits(None, Some(0.5))),
    ]);
    let s = go(&g, &|v| vec![Some(v[0]), Some(v[0])]);
    assert!(
        matches!(s.slopes(), Slopes::Until(4..40)),
        "{:?}",
        s.slopes()
    );
    assert_eq!((s.designs().0, s.stop()), (400, Some(Stop::MaxDesigns)));
    // something to minimize: no slopes
    let s = go(&goals(&[("f", MIN)]), &sphere);
    assert_eq!(s.slopes(), Slopes::No);
}

/// The path along slopes, continuous and on a grid: the same bits everywhere.
#[test]
fn stored_paths_along_slopes() {
    let f = |v: &[f64]| POINTS.iter().map(|p| Some(rc2(v, p.1))).collect();
    let start = rc2_params([1e3, 1e4, 1e-7, 3.3e-9]);
    let free = run(start, options(Method::Auto, 1), &rc2_goals(), f).1;
    let g = goals(&[("v", limits(Some(1.2399), Some(1.2401)))]);
    let grid = vec![
        series("a", 1e2, 1e6, 2e3, Series::E96),
        series("b", 1e2, 1e6, 2e3, Series::E96),
    ];
    let grid = run(grid, options(Method::Auto, 1), &g, |v| {
        divider(v)[..1].to_vec()
    })
    .1;
    assert_eq!([free, grid], ["a9e8aa4ff1026f6a", "6f9e1ccbabdfd37e"]);
}

// ------------------------------------------------------------------ lists without an order

/// `n` places and a list of `m` parts, the last one empty. A part lowers eight values by its own
/// amounts and has a price; nothing about it follows from its number.
struct Lists {
    n: usize,
    price: Vec<f64>,
    acts: Vec<[f64; 8]>,
}

impl Lists {
    fn new(n: usize, m: usize, name: &str) -> Lists {
        let u = |k: usize, j: usize| crate::draw::uniform("test", &[&name, &k, &j]);
        let part = |k: usize| {
            std::array::from_fn(|j| {
                if k + 1 == m {
                    0.0
                } else {
                    fs_libm::pow(u(k, j), 4.0)
                }
            })
        };
        let price = |k: usize| {
            if k + 1 == m {
                0.0
            } else {
                (1.0 + 9.0 * u(k, 99)).round() / 10.0
            }
        };
        Lists {
            n,
            price: (0..m).map(price).collect(),
            acts: (0..m).map(part).collect(),
        }
    }

    /// The largest of the eight values; every place counts a little differently.
    fn worst(&self, v: &[f64]) -> f64 {
        let at = |j: usize| -> f64 {
            let one = |(i, k): (usize, &f64)| {
                self.acts[*k as usize][j] * (1.0 + 0.1 * ((i * j) % 5) as f64)
            };
            1.0 / (0.1 + v.iter().enumerate().map(one).sum::<f64>())
        };
        (0..8).map(at).fold(0.0, |a, b| if b > a { b } else { a })
    }

    fn total(&self, v: &[f64]) -> f64 {
        v.iter().map(|k| self.price[*k as usize]).sum()
    }

    fn params(&self) -> Vec<Param> {
        let one = |i| Param::choice(&format!("X{i}"), self.price.len(), 1).unwrap();
        (0..self.n).map(one).collect()
    }

    /// The search with goals `worst` and `total`; every design that was run.
    fn search(&self, g: &Goals, max: usize, seed: u64) -> (Search, Vec<Vec<f64>>) {
        let o = Options {
            max_designs: Some(max),
            ..options(Method::Auto, seed)
        };
        let sum = Sum {
            goal: 1,
            of: vec![self.price.clone(); self.n],
        };
        let mut s = Search::with_sums(Space::new(self.params()).unwrap(), o, g, vec![sum]);
        let mut all = vec![];
        loop {
            let batch = s.next_batch();
            if batch.is_empty() {
                return (s, all);
            }
            let one = |d: &Design| {
                let row = vec![Some(self.worst(&d.values)), Some(self.total(&d.values))];
                (g.judge(std::slice::from_ref(&row)).0, row)
            };
            s.tell(batch.iter().map(one).collect());
            all.extend(batch.into_iter().map(|d| d.values));
        }
    }

    /// The best of all combinations, counted without the search.
    fn count(&self, ok: impl Fn(f64, f64) -> bool, key: impl Fn(f64, f64) -> f64) -> f64 {
        let m = self.price.len();
        let mut best = f64::INFINITY;
        for mut k in 0..m.pow(self.n as u32) {
            let v: Vec<f64> = (0..self.n)
                .map(|_| {
                    let l = k % m;
                    k /= m;
                    l as f64
                })
                .collect();
            let (w, t) = (self.worst(&v), self.total(&v));
            if ok(w, t) {
                let x = key(w, t);
                best = if x < best { x } else { best };
            }
        }
        best
    }
}

#[test]
fn a_full_list_of_choices_finds_the_counted_best() {
    let l = Lists::new(3, 7, "small");
    let limit = 1.3 * l.count(|_, t| t < 2.0, |w, _| w);
    // least price under a limit
    let g = goals(&[("worst", limits(None, Some(limit))), ("total", MIN)]);
    let (s, all) = l.search(&g, 343, 1);
    let best = l.count(|w, _| w <= limit, |_, t| t);
    assert_eq!(s.stop(), Some(Stop::AllCombinations));
    assert!((s.best().unwrap().1.key - best).abs() < 1e-9);
    // the start design comes first; what costs more than a good one gets no run
    assert_eq!(all[0], [1.0; 3]);
    let [over, dearer] = s.skipped();
    assert!(over == 0 && dearer > 100, "{over} {dearer}");
    // least value under a limit on the price
    let g = goals(&[("worst", MIN), ("total", limits(None, Some(1.1)))]);
    let (s, all) = l.search(&g, 343, 1);
    let best = l.count(|_, t| t < 1.1 + 1e-9, |w, _| w);
    assert_eq!(s.stop(), Some(Stop::AllCombinations));
    assert_eq!(s.best().unwrap().1.key.to_bits(), best.to_bits());
    assert!(all[1..].iter().all(|v| l.total(v) < 1.1 + 1e-9));
    assert!(s.skipped()[0] > 0 && s.skipped()[1] == 0);
}

/// Searches on one made-up list: how many there were, and how many found the counted best.
fn genetic_searches(name: &str) -> (usize, usize) {
    let l = Lists::new(5, 6, name);
    let limit = 2.0 * l.count(|_, _| true, |w, _| w);
    // a limit as it is typed: one decimal
    let cheap = (10.0 * l.count(|w, _| w <= limit, |_, t| t)).round() / 10.0;
    let least = l.count(|_, t| t < cheap + 1e-9, |w, _| w);
    let price = goals(&[("worst", limits(None, Some(limit))), ("total", MIN)]);
    let value = goals(&[("worst", MIN), ("total", limits(None, Some(cheap)))]);
    let (mut n, mut hit) = (0, 0);
    for (g, best) in [(price, cheap), (value, least)] {
        for seed in 1..=2 {
            let (s, all) = l.search(&g, 1500, seed);
            assert!(matches!(
                s.stop(),
                Some(Stop::NoBetter(_) | Stop::MaxDesigns)
            ));
            let (b, score) = s.best().unwrap();
            assert_eq!(score.class, 0, "{name} {seed}");
            assert!(
                score.key > best - 1e-9 && score.key < 1.5 * best,
                "{name} {seed}"
            );
            (n, hit) = (n + 1, hit + usize::from(score.key < best + 1e-9));
            // only the start design may be over the limit of a sum
            if g.goals()[1].is_limit() {
                assert!(all[1..].iter().all(|v| l.total(v) < cheap + 1e-9));
            }
            // the other choices at every place, but for those that are ruled out
            let near = s.neighbours().unwrap();
            assert!(near.iter().all(|x| x.score >= score));
            assert!(near.iter().all(|x| all[x.design - 1] != b.values));
            assert!(s.at_edge().is_empty());
            // nothing but the seed decides the path
            if (name, seed) == ("a", 1) {
                assert_eq!(l.search(&g, 1500, seed).1, all);
                assert_ne!(l.search(&g, 1500, 9).1, all);
            }
        }
    }
    (n, hit)
}

#[test]
fn the_genetic_search_finds_good_choices() {
    let jobs = ["a", "b", "c"].map(|name| std::thread::spawn(move || genetic_searches(name)));
    let all = jobs.map(|j| j.join().unwrap());
    let (n, hit) = all.iter().fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
    assert!(4 * hit >= 3 * n, "{hit} of {n}");
}

#[test]
fn choices_without_a_result_end_the_search() {
    let l = Lists::new(5, 8, "none");
    let o = options(Method::Auto, 1);
    let g = goals(&[("worst", MIN)]);
    let (s, _) = run(l.params(), o, &g, |_| vec![None]);
    assert_eq!(s.stop(), Some(Stop::NoResult));
    assert!(s.designs().0 < 60);
}

#[test]
fn sums_are_decimal_numbers() {
    let s = Sum {
        goal: 0,
        of: vec![vec![0.0, 0.1]; 3],
    };
    assert_eq!(s.total(&[1.0; 3]), 0.3);
    assert!(Param::choice("X1", 1, 0).is_err());
}
